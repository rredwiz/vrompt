using System.Diagnostics;
using System.Text;
using System.Text.Json;

namespace QuickRecord;

/// <summary>
/// One recording from start to "Copied", in a process of its own, so the little program in the tray stays tiny and
/// nothing can pile up. The tray says "stop" on stdin; if the tray dies, stdin ends and the recording is still saved.
/// </summary>
static class Session
{
    public static string Models => Environment.GetEnvironmentVariable("QR_MODELS") ?? Path.GetFullPath(Path.Combine(AppContext.BaseDirectory, "..", "models"));

    static void Tell(string s) { try { Console.Out.WriteLine(s); Console.Out.Flush(); } catch { } }

    public static int Run(Options opt)
    {
        if (opt.Standby)
        {
            // Started ahead of time by the tray: everything heavy is loaded, nothing is opened, until the key is pressed.
            Warm();
            if (Console.In.ReadLine() != "go") return 0;
        }
        Log.Restart();
        var clock = Stopwatch.StartNew();
        var set = Settings.Load();
        string folder = opt.Folder ?? set.Folder;
        try { Directory.CreateDirectory(folder); }
        catch (Exception e)
        {
            Log.Write(e.Message);
            folder = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.MyVideos), "Recordings");
            Directory.CreateDirectory(folder);
        }
        string file = Path.Combine(folder, DateTime.Now.ToString("yyyy-MM-dd_HH-mm-ss") + ".mp4");
        for (int i = 2; File.Exists(file); i++) file = Path.Combine(folder, $"{DateTime.Now:yyyy-MM-dd_HH-mm-ss}_{i}.mp4");

        var (monitor, rect, scale) = Native.MonitorUnderMouse();
        scale = opt.Scale ?? scale;
        if (opt.PillAt is { } at) rect = at;

        // Sound and picture start on their own threads while the pill is being drawn.
        Recorder? rec = null; Exception? startError = null;
        var speech = new SpeechClient(Models);
        var starting = Task.Run(() =>
        {
            try
            {
                rec = new Recorder(monitor, file, opt.ComputerSound ?? set.ComputerSound, opt.Wav, opt.Mic, opt.Crop, opt.Size);
                rec.Voice += speech.Feed;
                rec.WaitUntilRunning();
                Log.Write($"recording after {clock.ElapsedMilliseconds} ms, encoder: {rec.Encoder}");
                Tell("recording");
            }
            catch (Exception e) { startError = e; Log.Write("start: " + e); }
        });

        var pill = new Pill(rect, scale, opt.VisiblePill, opt.Dark);
        pill.In();
        Log.Write($"pill after {clock.ElapsedMilliseconds} ms");
        speech.Live += s => pill.Post(() => pill.SetWords(s));

        bool stopping = false;
        int ticks = 0; double quietSince = -1;
        void Level(float v) => pill.Post(() => { if (!stopping) pill.SetLevel(v); });
        starting.ContinueWith(_ => { if (rec != null) rec.Level += Level; });
        pill.Every(100, () =>
        {
            if (stopping) return;
            if (startError != null) { Fail(startError); return; }
            if (rec == null) return;
            if (rec.Failure != null) { Stop(); return; }
            pill.SetTime(rec.Seconds);
            if (++ticks % 20 == 0) pill.Raise();
            // The microphone: gone, or connected but dead silent since the start.
            string warn = "";
            if (!rec.MicAlive) { if (quietSince < 0) quietSince = clock.Elapsed.TotalSeconds; if (clock.Elapsed.TotalSeconds - quietSince > 1.2) warn = "No microphone"; }
            else { quietSince = -1; if (rec.Seconds > 3 && rec.LoudestVoice < 0.001f) warn = "Microphone is silent"; }
            pill.Warn(warn);
        });

        void Fail(Exception e)
        {
            if (stopping) return;
            stopping = true;
            Tell("failed " + e.Message);
            speech.Drop();
            pill.Status("\uE7BA", "Recording didn't start", false, true);
            pill.Later(3000, () => pill.Out(() => Native.PostQuitMessage(1)));
        }

        void Stop()
        {
            if (stopping) return;
            stopping = true;
            Tell("saving");
            pill.Status("", "Saving…", false);
            Task.Run(() =>
            {
                var w = Stopwatch.StartNew();
                try
                {
                    starting.Wait();
                    if (startError != null) throw startError;
                    double length = rec!.Stop();
                    long saved = w.ElapsedMilliseconds;
                    var lines = speech.Finish(length);
                    string text = Clip.TextFor(file, length, lines);
                    File.WriteAllText(Clip.TextFileOf(file), text.Replace("\n", "\r\n") + "\r\n", new UTF8Encoding(false));
                    Log.Write($"saved: {length:0.0} s, {rec.Frames} pictures, {rec.Late} late, {new FileInfo(file).Length / 1e6:0.0} MB; file {saved} ms, words {w.ElapsedMilliseconds - saved} ms");
                    if (w.ElapsedMilliseconds < 350) Thread.Sleep(350 - (int)w.ElapsedMilliseconds);
                    pill.Post(() =>
                    {
                        bool ok = opt.NoClipboard || Clip.Copy(pill.Window, file, text);
                        Tell((ok ? "copied " : "saved ") + file);
                        if (ok) pill.Status("\uE73E", "Copied, press Ctrl+V", true);
                        else pill.Status("\uE7BA", "Saved, but the clipboard was busy", false, true);
                        pill.Later(2200, () => pill.Out(() => Native.PostQuitMessage(0)));
                    });
                }
                catch (Exception e)
                {
                    Log.Write("stop: " + e);
                    Tell("failed " + e.Message);
                    pill.Post(() => { pill.Status("\uE7BA", "Couldn't save the recording", false, true); pill.Later(3500, () => pill.Out(() => Native.PostQuitMessage(1))); });
                }
            });
        }

        new Thread(() =>
        {
            string? s;
            while ((s = Console.In.ReadLine()) != null)
            {
                if (s == "stop") pill.Post(Stop);
                else if (s == "hide") pill.Post(() => pill.Out(() => { }));
            }
            pill.Post(Stop);
        }) { IsBackground = true }.Start();

        Native.Pump();
        speech.Drop();
        return 0;
    }

    /// <summary>Test: a made-up picture and a wav instead of screen and microphone. No window, no sound, no clipboard.</summary>
    public static int TryPicture(string mp4, string wav, double seconds)
    {
        var (monitor, _, _) = Native.MonitorUnderMouse();
        var rec = new Recorder(monitor, mp4, false, wav, made: true);
        rec.WaitUntilRunning();
        Thread.Sleep((int)(seconds * 1000));
        var cpu = Process.GetCurrentProcess().TotalProcessorTime;
        double length = rec.Stop();
        using var o = new StreamWriter(Console.OpenStandardOutput());
        o.WriteLine($"{length:0.00} s, {rec.Frames} pictures, {rec.Late} late, {cpu.TotalSeconds:0.00} s processor, {rec.Encoder} {rec.Failure}");
        return 0;
    }

    static void Warm()
    {
        foreach (var t in new[] { typeof(Pill), typeof(Recorder), typeof(WasapiSource), typeof(SpeechClient), typeof(Clip), typeof(Windows.UI.Composition.Compositor), typeof(Windows.UI.ViewManagement.UISettings), typeof(Vortice.Direct2D1.D2D1), typeof(Vortice.DirectWrite.DWrite), typeof(Vortice.Direct3D11.D3D11), typeof(Vortice.MediaFoundation.MediaFactory), typeof(JsonDocument) })
            System.Runtime.CompilerServices.RuntimeHelpers.RunClassConstructor(t.TypeHandle);
        foreach (var d in new[] { "d3d11", "d2d1", "dwrite", "dxgi", "dcomp", "mfplat", "mfreadwrite", "coremessaging", "windows.ui.composition.dll", "avrt", "mmdevapi", "audioses", "mfh264enc" })
            System.Runtime.InteropServices.NativeLibrary.TryLoad(d, out _);
    }

    /// <summary>Tray menu, "Copy the last one again".</summary>
    public static int CopyLast(Options opt)
    {
        var last = new DirectoryInfo(opt.Folder ?? Settings.Load().Folder);
        var f = last.Exists ? last.GetFiles("*.mp4").OrderByDescending(x => x.LastWriteTimeUtc).FirstOrDefault() : null;
        var (_, rect, scale) = Native.MonitorUnderMouse();
        if (opt.PillAt is { } at) rect = at;
        var pill = new Pill(rect, scale, opt.VisiblePill, opt.Dark);
        if (f == null) pill.Status("", "No recordings yet", false);
        else
        {
            string t = Clip.TextFileOf(f.FullName);
            string text = File.Exists(t) ? File.ReadAllText(t).TrimEnd().Replace("\r\n", "\n") : "Screen recording: " + f.FullName;
            bool ok = Clip.Copy(pill.Window, f.FullName, text);
            pill.Status(ok ? "\uE73E" : "\uE7BA", ok ? "Copied, press Ctrl+V" : "The clipboard was busy", ok, !ok);
        }
        pill.In();
        pill.Later(2200, () => pill.Out(() => Native.PostQuitMessage(0)));
        Native.Pump();
        return 0;
    }
}

/// <summary>Switches for tests; the tray uses none of them.</summary>
class Options
{
    public string? Folder, Wav, Mic; public float? Scale; public bool? Dark, ComputerSound; public bool VisiblePill, NoClipboard, Standby; public Recorder.RECT? Crop; public (int w, int h)? Size; public Native.RECT? PillAt;
    public static Options From(string[] a)
    {
        var o = new Options();
        for (int i = 1; i < a.Length; i++)
            switch (a[i])
            {
                case "--standby": o.Standby = true; break;
                case "--folder": o.Folder = a[++i]; break;
                case "--wav": o.Wav = a[++i]; break;
                case "--mic": o.Mic = a[++i]; break;
                case "--scale": o.Scale = float.Parse(a[++i]); break;
                case "--theme": o.Dark = a[++i] == "dark"; break;
                case "--computer-sound": o.ComputerSound = a[++i] == "on"; break;
                case "--visible-pill": o.VisiblePill = true; break;
                case "--no-clipboard": o.NoClipboard = true; break;
                case "--size": var z = a[++i].Split('x').Select(int.Parse).ToArray(); o.Size = (z[0], z[1]); break;
                case "--pill-at": var q = a[++i].Split(',').Select(int.Parse).ToArray(); o.PillAt = new() { L = q[0], T = q[1], R = q[2], B = q[3] }; break;
                case "--crop": var c = a[++i].Split(',').Select(int.Parse).ToArray(); o.Crop = new() { X = c[0], Y = c[1], W = c[2], H = c[3] }; break;
            }
        return o;
    }
}

/// <summary>The other end of SpeechProcess.</summary>
class SpeechClient
{
    readonly Process? process;
    readonly BlockingWriter? to;
    readonly ManualResetEventSlim finished = new();
    readonly List<(double at, string text)> lines = new(), drafts = new();
    string live = "";
    public event Action<string>? Live;

    public SpeechClient(string models)
    {
        try
        {
            if (!Directory.Exists(models)) throw new Exception("no models in " + models);
            var i = new ProcessStartInfo(Environment.ProcessPath!) { RedirectStandardInput = true, RedirectStandardOutput = true, UseShellExecute = false, StandardOutputEncoding = Encoding.UTF8 };
            i.ArgumentList.Add("asr"); i.ArgumentList.Add(models);
            process = Process.Start(i)!;
            to = new BlockingWriter(process.StandardInput.BaseStream);
            new Thread(Read) { IsBackground = true }.Start();
        }
        catch (Exception e) { Log.Write("speech: " + e.Message); finished.Set(); }
    }

    void Read()
    {
        try
        {
            string? s;
            while ((s = process!.StandardOutput.ReadLine()) != null)
            {
                var j = JsonDocument.Parse(s).RootElement;
                switch (j.GetProperty("t").GetString())
                {
                    case "live": live = j.GetProperty("text").GetString()!; Live?.Invoke(live); break;
                    case "draft": lock (drafts) drafts.Add((j.GetProperty("at").GetDouble(), j.GetProperty("text").GetString()!)); break;
                    case "note": Log.Write("speech: " + j.GetProperty("text").GetString()); break;
                    case "line": lock (lines) lines.Add((j.GetProperty("at").GetDouble(), j.GetProperty("text").GetString()!)); break;
                    case "final": Log.Write("speech: " + s); finished.Set(); break;
                }
            }
        }
        catch (Exception e) { Log.Write("speech: " + e.Message); }
        finished.Set();
    }

    public void Feed(short[] voice)
    {
        var b = new byte[voice.Length * 2];
        Buffer.BlockCopy(voice, 0, b, 0, b.Length);
        to?.Add(b);
    }

    /// <summary>No more sound: wait for the careful text. Longer recordings take longer; after 15 s plus an eighth of the length the draft has to do.</summary>
    public IReadOnlyList<(double, string)> Finish(double length)
    {
        to?.End();
        bool all = finished.Wait(15000 + (int)(length * 120));
        lock (lines) lock (drafts)
        {
            var l = (all ? lines : drafts).OrderBy(x => x.at).Select(x => (Math.Min(x.at, length), x.text)).ToList();
            if (!all) { Log.Write("speech: too slow, draft used"); if (l.Count == 0 && live.Length > 0) l.Add((0, live)); }
            return l;
        }
    }

    /// <summary>It ends by itself. It isn't killed: after a driver update the graphics card needs half a minute once, and that must get finished.</summary>
    public void Drop() => to?.End();

    /// <summary>Test: a 16 kHz mono wav instead of a recording, in real time or faster; prints the text the clipboard would get.</summary>
    public static int Try(string wav, double speed)
    {
        var b = File.ReadAllBytes(wav);
        var voice = new short[(b.Length - 44) / 2];
        Buffer.BlockCopy(b, 44, voice, 0, voice.Length * 2);
        var c = new SpeechClient(Session.Models);
        var w = Stopwatch.StartNew();
        for (int i = 0; i < voice.Length; i += 1600)
        {
            c.Feed(voice[i..Math.Min(voice.Length, i + 1600)]);
            int early = (int)(i / 16.0 / speed - w.ElapsedMilliseconds);
            if (early > 0) Thread.Sleep(early);
        }
        w.Restart();
        double length = voice.Length / 16000.0;
        string text = Clip.TextFor(wav, length, c.Finish(length));
        using var o = new StreamWriter(Console.OpenStandardOutput(), new UTF8Encoding(false));
        o.WriteLine(text); o.WriteLine($"({w.ElapsedMilliseconds} ms after the stop)");
        return 0;
    }

    /// <summary>Sound must never wait for the recogniser, so writing has its own thread and queue.</summary>
    class BlockingWriter
    {
        readonly System.Collections.Concurrent.BlockingCollection<byte[]> q = new();
        public BlockingWriter(Stream s) => new Thread(() =>
        {
            try { foreach (var b in q.GetConsumingEnumerable()) { s.Write(b); s.Flush(); } s.Close(); } catch { }
        }) { IsBackground = true }.Start();
        public void Add(byte[] b) { try { if (!q.IsAddingCompleted) q.Add(b); } catch (InvalidOperationException) { } }
        public void End() { if (!q.IsAddingCompleted) q.CompleteAdding(); }
    }
}
