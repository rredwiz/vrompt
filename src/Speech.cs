using System.Diagnostics;
using System.Text;
using System.Text.Json;
using SherpaOnnx;

namespace QuickRecord;

/// <summary>
/// Turns the voice into text, in a process of its own (`QuickRecord asr`): 16 kHz mono 16-bit sound comes in on
/// stdin, one json line per change goes out on stdout. When stdin ends it finishes the text and exits, so the
/// models never sit in memory while nothing is recorded.
/// </summary>
static class SpeechProcess
{
    public static int Run(string models)
    {
        // Below the game and everything else, whatever happens.
        Process.GetCurrentProcess().PriorityClass = ProcessPriorityClass.BelowNormal;
        var output = new StreamWriter(Console.OpenStandardOutput(), new UTF8Encoding(false)) { AutoFlush = true };
        void Send(object o) { lock (output) { try { output.WriteLine(JsonSerializer.Serialize(o)); } catch (IOException) { } } }

        var input = Console.OpenStandardInput();
        var clock = Stopwatch.StartNew();

        // The sound is read on a thread of its own: loading the models takes a second and nothing may be lost.
        var queue = new System.Collections.Concurrent.BlockingCollection<float[]>();
        new Thread(() =>
        {
            var buf = new byte[3200];
            int have = 0;
            while (true)
            {
                int n;
                try { n = input.Read(buf, have, buf.Length - have); } catch (IOException) { n = 0; }
                if (n <= 0) break;
                have += n;
                int whole = have / 2;
                var f = new float[whole];
                for (int i = 0; i < whole; i++) f[i] = BitConverter.ToInt16(buf, i * 2) / 32768f;
                if ((have & 1) == 1) buf[0] = buf[have - 1];
                have &= 1;
                if (whole > 0) queue.Add(f);
            }
            queue.CompleteAdding();
        }) { IsBackground = true }.Start();

        // A draft runs next to the live words, a phrase at a time, on the processor.
        var segments = new System.Collections.Concurrent.BlockingCollection<Phrase>();
        var phrases = new List<Phrase>();
        var drafting = new Thread(() =>
        {
            // Without the draft there is still the good text, so nothing here may end the program.
            OfflineRecognizer? offline = null;
            try { offline = Offline(models); } catch (Exception e) { Send(new { t = "note", text = "no draft: " + Careful.Where(e) }); }
            foreach (var p in segments.GetConsumingEnumerable())
            {
                try
                {
                    if (offline == null) continue;
                    using var s = offline.CreateStream();
                    s.AcceptWaveform(16000, p.Sound);
                    offline.Decode(s);
                    var r = s.Result;
                    p.Words = Careful.OnTime(Sentences.FromTokens(p.From / 16000.0, r.Tokens, r.Timestamps), new() { p }, 0.1);
                    foreach (var l in Sentences.Lines(p.Words)) Send(new { t = "draft", l.at, l.text });
                }
                catch (Exception e) { Send(new { t = "note", text = $"draft at {p.From / 16000.0:0.0} s: {Careful.Where(e)}" }); }
                finally { p.Sound = Array.Empty<float>(); }
            }
            offline?.Dispose();
        }) { IsBackground = true };
        drafting.Start();
        using var online = Online(models);
        using var stream = online.CreateStream();
        using var vad = Vad(models);
        Send(new { t = "live-ready", ms = clock.ElapsedMilliseconds });
        // The good model goes to the graphics card now and warms up on a second of silence. Then it only lies there, and does
        // nothing until the stop: about 0.7 GB of the card's memory, none of its time.
        var ready = Task.Factory.StartNew(() =>
        {
            var p = new Parakeet(Path.GetFullPath(Path.Combine(models, "..", "engine")), Gguf(models), true, Vocabulary());
            p.Run(new float[16000]);
            return p;
        }, TaskCreationOptions.LongRunning);

        string done = "", last = "";
        long fed = 0;
        var whole = new List<float[]>();
        double live = 0;
        var window = new List<float>();
        void DrainVad()
        {
            while (!vad.IsEmpty())
            {
                var seg = vad.Front();
                var p = new Phrase { From = seg.Start, To = seg.Start + seg.Samples.Length, Sound = seg.Samples };
                phrases.Add(p); segments.Add(p);
                vad.Pop();
            }
        }
        foreach (var chunk in queue.GetConsumingEnumerable())
        {
            var w = Stopwatch.StartNew();
            fed += chunk.Length;
            whole.Add(chunk);
            // After the stop nobody reads live words any more: on a busy computer that saves the wait.
            if (!queue.IsAddingCompleted)
            {
                stream.AcceptWaveform(16000, chunk);
                while (online.IsReady(stream)) online.Decode(stream);
                string now = Tidy(online.GetResult(stream).Text);
                string all = (done + " " + now).Trim();
                if (all != last) { last = all; Send(new { t = "live", text = Tail(all) }); }
                if (online.IsEndpoint(stream))
                {
                    if (now.Length > 0) done = Tail(all);
                    online.Reset(stream);
                }
            }
            window.AddRange(chunk);
            int used = 0;
            while (window.Count - used >= 512)
            {
                vad.AcceptWaveform(window.GetRange(used, 512).ToArray());
                used += 512;
            }
            window.RemoveRange(0, used);
            DrainVad();
            live += w.Elapsed.TotalSeconds;
        }
        var end = Stopwatch.StartNew();
        // Now somebody waits for the text: behind a game or a busy computer it would take ten times as long.
        Process.GetCurrentProcess().PriorityClass = ProcessPriorityClass.Normal;
        int limit = 120_000 + (int)(fed / 16 / 5);
        new Thread(() => { Thread.Sleep(limit); Process.GetCurrentProcess().Kill(); }) { IsBackground = true }.Start(); // never stay behind
        vad.Flush();
        DrainVad();
        segments.CompleteAdding();
        string by;
        List<Word> words;
        try { words = Good(ready, whole, phrases, drafting, s => Send(new { t = "note", text = s }), out by); }
        catch (Exception e)
        {
            by = "the draft";
            Send(new { t = "note", text = "no good text, draft used: " + Careful.Where(e) });
            drafting.Join();
            words = phrases.SelectMany(p => p.Words).ToList();
        }
        foreach (var l in Sentences.Lines(words)) Send(new { t = "line", l.at, l.text });
        Send(new { t = "final", seconds = fed / 16000.0, liveCpu = Math.Round(live, 2), by, endMs = end.ElapsedMilliseconds });
        output.Flush();
        // The graphics driver takes its time to unload; nobody has to wait for that.
        Process.GetCurrentProcess().Kill();
        return 0;
    }

    /// <summary>The whole recording again with Parakeet Unified.</summary>
    static List<Word> Good(Task<Parakeet> ready, List<float[]> whole, List<Phrase> phrases, Thread drafting, Action<string> note, out string by)
    {
        by = "nothing said";
        if (phrases.Count == 0) return new();
        var w = Stopwatch.StartNew();
        var parakeet = ready.GetAwaiter().GetResult();
        long loaded = w.ElapsedMilliseconds;
        var pcm = new float[whole.Sum(x => x.Length)];
        int o = 0;
        foreach (var c in whole) { c.CopyTo(pcm, o); o += c.Length; }
        var (all, pieces, filled, failed) = Careful.Text(phrases, pcm.Length,
            (from, to) => parakeet.Run(pcm.AsSpan(from, to - from)).Select(x => new Word(x.at, x.end, x.text)).ToList(), drafting.Join, note);
        by = $"parakeet unified on {parakeet.Backend}, waited {loaded} ms for it, done in {w.ElapsedMilliseconds} ms, {pieces} pieces, {filled} from the draft, {failed} failed";
        return all;
    }

    /// <summary>T3 Code's own file if it is there, else the copy of this program.</summary>
    static string Gguf(string models)
    {
        const string name = "parakeet-unified-en-0.6b-Q8_0.gguf";
        var t3 = new FileInfo(Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.UserProfile), ".t3", "userdata", "speech", "models", name));
        return t3.Exists && t3.Length == 731357568 ? t3.FullName : Path.Combine(models, "parakeet", name);
    }

    static string[] Vocabulary() => Settings.Load().Words;

    static string Tail(string s)
    {
        if (s.Length <= 160) return s;
        int cut = s.IndexOf(' ', s.Length - 160);
        return cut < 0 ? s[^160..] : s[(cut + 1)..];
    }

    /// <summary>The small live model writes in capitals.</summary>
    static string Tidy(string s)
    {
        s = s.Trim().ToLowerInvariant();
        return System.Text.RegularExpressions.Regex.Replace(s, @"\bi\b", "I");
    }

    static string File(string dir, string stem)
    {
        string a = Path.Combine(dir, stem + ".int8.onnx");
        return System.IO.File.Exists(a) ? a : Path.Combine(dir, stem + ".onnx");
    }

    static OnlineRecognizer Online(string models)
    {
        string d = Path.Combine(models, "live-480ms");
        var c = new OnlineRecognizerConfig();
        c.FeatConfig.SampleRate = 16000;
        c.FeatConfig.FeatureDim = 80;
        c.ModelConfig.Transducer.Encoder = File(d, "encoder");
        c.ModelConfig.Transducer.Decoder = File(d, "decoder");
        c.ModelConfig.Transducer.Joiner = File(d, "joiner");
        c.ModelConfig.Tokens = Path.Combine(d, "tokens.txt");
        c.ModelConfig.NumThreads = 1;
        c.ModelConfig.Provider = "cpu";
        c.DecodingMethod = "greedy_search";
        c.EnableEndpoint = 1;
        c.Rule1MinTrailingSilence = 2.4f;
        c.Rule2MinTrailingSilence = 1.0f;
        c.Rule3MinUtteranceLength = 20f;
        return new OnlineRecognizer(c);
    }

    static OfflineRecognizer Offline(string models)
    {
        string d = Path.Combine(models, "final");
        var c = new OfflineRecognizerConfig();
        c.ModelConfig.Transducer.Encoder = File(d, "encoder");
        c.ModelConfig.Transducer.Decoder = File(d, "decoder");
        c.ModelConfig.Transducer.Joiner = File(d, "joiner");
        c.ModelConfig.Tokens = Path.Combine(d, "tokens.txt");
        c.ModelConfig.ModelType = "nemo_transducer";
        c.ModelConfig.NumThreads = 2;
        c.ModelConfig.Provider = "cpu";
        c.DecodingMethod = "greedy_search";
        return new OfflineRecognizer(c);
    }

    static VoiceActivityDetector Vad(string models)
    {
        var c = new VadModelConfig();
        c.SileroVad.Model = Path.Combine(models, "silero_vad.onnx");
        c.SileroVad.Threshold = 0.35f;
        c.SileroVad.MinSilenceDuration = 0.5f;
        c.SileroVad.MinSpeechDuration = 0.2f;
        c.SileroVad.MaxSpeechDuration = 14f;
        c.SileroVad.WindowSize = 512;
        c.SampleRate = 16000;
        c.NumThreads = 1;
        c.Provider = "cpu";
        return new VoiceActivityDetector(c, 60);
    }
}
