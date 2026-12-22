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
    record Line(double at, string text);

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

        // The careful pass runs next to the live one, a sentence at a time, so that little is left to do at the end.
        var segments = new System.Collections.Concurrent.BlockingCollection<(double at, float[] sound)>();
        double careful = 0;
        var second = new Thread(() =>
        {
            using var offline = Offline(models);
            Send(new { t = "ready", ms = clock.ElapsedMilliseconds });
            foreach (var (at, sound) in segments.GetConsumingEnumerable())
            {
                var w = Stopwatch.StartNew();
                using var s = offline.CreateStream();
                s.AcceptWaveform(16000, sound);
                offline.Decode(s);
                var r = s.Result;
                foreach (var l in Split(at, r.Text, r.Tokens, r.Timestamps)) Send(new { t = "line", l.at, l.text });
                careful += w.Elapsed.TotalSeconds;
            }
        }) { IsBackground = true };
        second.Start();

        using var online = Online(models);
        using var stream = online.CreateStream();
        using var vad = Vad(models);
        Send(new { t = "live-ready", ms = clock.ElapsedMilliseconds });

        string done = "", last = "";
        long fed = 0;
        double live = 0;
        var window = new List<float>();
        void DrainVad()
        {
            while (!vad.IsEmpty())
            {
                var seg = vad.Front();
                segments.Add((seg.Start / 16000.0, seg.Samples));
                vad.Pop();
            }
        }
        foreach (var chunk in queue.GetConsumingEnumerable())
        {
            var w = Stopwatch.StartNew();
            fed += chunk.Length;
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
        vad.Flush();
        DrainVad();
        segments.CompleteAdding();
        second.Join();
        Send(new { t = "final", seconds = fed / 16000.0, liveCpu = Math.Round(live, 2), careful = Math.Round(careful, 2), endMs = end.ElapsedMilliseconds });
        return 0;
    }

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

    /// <summary>One line per sentence, with the time its first word was said.</summary>
    static IEnumerable<Line> Split(double at, string text, string[]? tokens, float[]? times)
    {
        text = text.Trim();
        if (text.Length == 0) yield break;
        if (tokens == null || times == null || tokens.Length != times.Length || tokens.Length == 0) { yield return new Line(at, text); yield break; }
        var sb = new StringBuilder();
        double start = at + times[0];
        for (int i = 0; i < tokens.Length; i++)
        {
            string tok = tokens[i].Replace('▁', ' ');
            if (sb.Length == 0) start = at + times[i];
            sb.Append(tok);
            bool stop = tok.EndsWith('.') || tok.EndsWith('?') || tok.EndsWith('!');
            bool wordNext = i + 1 >= tokens.Length || tokens[i + 1].StartsWith(' ') || tokens[i + 1].StartsWith('▁');
            if (stop && wordNext && sb.ToString().Trim().Length >= 24) { yield return new Line(start, sb.ToString().Trim()); sb.Clear(); }
        }
        if (sb.ToString().Trim().Length > 0) yield return new Line(start, sb.ToString().Trim());
    }

    static string File(string dir, string stem)
    {
        string a = Path.Combine(dir, stem + ".int8.onnx");
        return System.IO.File.Exists(a) ? a : Path.Combine(dir, stem + ".onnx");
    }

    static OnlineRecognizer Online(string models)
    {
        string d = Path.Combine(models, "live");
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
        c.SileroVad.Threshold = 0.4f;
        c.SileroVad.MinSilenceDuration = 0.45f;
        c.SileroVad.MinSpeechDuration = 0.2f;
        c.SileroVad.MaxSpeechDuration = 14f;
        c.SileroVad.WindowSize = 512;
        c.SampleRate = 16000;
        c.NumThreads = 1;
        c.Provider = "cpu";
        return new VoiceActivityDetector(c, 60);
    }
}
