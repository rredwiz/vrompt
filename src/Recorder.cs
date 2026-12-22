using System.Diagnostics;
using System.Runtime.InteropServices;
using System.Threading.Channels;
using SharpGen.Runtime;
using Vortice;
using Vortice.Direct2D1;
using Vortice.Direct3D;
using Vortice.Direct3D11;
using Vortice.DXGI;
using Vortice.Mathematics;
using Vortice.MediaFoundation;

namespace QuickRecord;

/// <summary>
/// One recording: the picture comes from desktop duplication, stays on the graphics card, and goes into its own
/// h.264 encoder (NVENC here) through Media Foundation, which also writes the mp4.
/// </summary>
sealed class Recorder : IDisposable
{
    public const int Fps = 30;
    readonly nint monitor;
    readonly RECT? crop;            // tests only: a piece of the screen
    readonly (int w, int h)? size;   // tests only: blow that piece up to this
    readonly bool made;              // tests only: a made-up picture, the screen is never opened
    readonly string file;
    readonly long born = Stopwatch.GetTimestamp();
    readonly Track mic = new(), computer = new();
    readonly List<ISoundSource> sources = new();
    readonly ISoundSource micSource;
    readonly object writeGate = new();
    readonly Thread video;
    Thread? sound;
    long t0, stopAt = long.MaxValue;
    readonly ManualResetEventSlim running = new();
    Exception? failure;

    IMFSinkWriter? writer;
    int videoStream, soundStream;

    public event Action<float>? Level;          // loudness of the voice, 0..1, about 20 times a second
    public event Action<short[]>? Voice;        // 16 kHz mono, from the first picture on
    public bool MicAlive => micSource.Alive;
    public float LoudestVoice { get; private set; }
    public int Frames { get; private set; }
    public int Late { get; private set; }
    public string Encoder { get; private set; } = "";
    public double Seconds => t0 == 0 ? 0 : (Math.Min(Stopwatch.GetTimestamp(), Volatile.Read(ref stopAt)) - t0) / (double)Stopwatch.Frequency;

    public struct RECT { public int X, Y, W, H; }

    public Recorder(nint monitor, string file, bool computerSound, string? testWav = null, string? testMic = null, RECT? crop = null, (int w, int h)? size = null, bool made = false)
    {
        this.monitor = monitor; this.file = file; this.crop = crop; this.size = size; this.made = made;
        // Microphone first: opening it takes longest and the first word should not be lost.
        micSource = testWav != null ? new WavSource(mic, born, testWav) : new WasapiSource(mic, born, false, testMic);
        sources.Add(micSource);
        if (computerSound) sources.Add(new WasapiSource(computer, born, true));
        video = new Thread(Video) { IsBackground = true, Name = "picture", Priority = ThreadPriority.AboveNormal };
        video.Start();
    }

    public void WaitUntilRunning()
    {
        running.Wait(8000);
        if (failure != null) throw failure;
        if (t0 == 0) throw new Exception("the screen did not start");
    }

    public Exception? Failure => failure;

    /// <summary>Ends the recording and closes the file. Returns its length.</summary>
    public double Stop()
    {
        Volatile.Write(ref stopAt, Stopwatch.GetTimestamp());
        double length = Seconds;
        video.Join(5000);
        sound?.Join(3000);
        foreach (var s in sources) s.Dispose();
        lock (writeGate) { writer?.Finalize(); writer?.Dispose(); writer = null; }
        if (failure != null && Frames == 0) throw failure;
        return length;
    }

    public void Dispose() { foreach (var s in sources) s.Dispose(); }

    // ---------------------------------------------------------------- picture

    sealed class Slot
    {
        public required ID3D11Texture2D Texture; public required ID3D11VideoProcessorOutputView View; public required IMFMediaBuffer Buffer;
        public int BufferRefs, TextureRefs;
        static int Refs(nint p) { Marshal.AddRef(p); return Marshal.Release(p); }
        public void Baseline() { BufferRefs = Refs(Buffer.NativePointer); TextureRefs = Refs(Texture.NativePointer); }
        public bool Free => Refs(Buffer.NativePointer) <= BufferRefs && Refs(Texture.NativePointer) <= TextureRefs;
    }

    void Video()
    {
        nint timer = 0;
        var trash = new List<IDisposable>();
        T Keep<T>(T o) where T : IDisposable { trash.Add(o); return o; }
        IDXGIOutputDuplication? dup = null;
        var slots = new List<Slot>();
        try
        {
            MediaFactory.MFStartup(true).CheckError();
            // The card and output this screen hangs on.
            var factory = Keep(DXGI.CreateDXGIFactory1<IDXGIFactory1>());
            IDXGIAdapter1? adapter = null; IDXGIOutput1? output = null;
            for (uint a = 0; output == null && factory.EnumAdapters1(a, out var ad).Success; a++)
            {
                Keep(ad);
                for (uint o = 0; ad.EnumOutputs(o, out var ou).Success; o++)
                {
                    if (ou.Description.Monitor == monitor) { adapter = ad; output = Keep(ou.QueryInterface<IDXGIOutput1>()); }
                    ou.Dispose();
                    if (output != null) break;
                }
            }
            if (output == null) throw new Exception("screen not found");
            var od = output.Description;
            int sw = od.DesktopCoordinates.Right - od.DesktopCoordinates.Left, sh = od.DesktopCoordinates.Bottom - od.DesktopCoordinates.Top;

            D3D11.D3D11CreateDevice(adapter!, DriverType.Unknown, DeviceCreationFlags.BgraSupport | DeviceCreationFlags.VideoSupport,
                new[] { Vortice.Direct3D.FeatureLevel.Level_11_1, Vortice.Direct3D.FeatureLevel.Level_11_0 }, out ID3D11Device device, out ID3D11DeviceContext ctx).CheckError();
            Keep(device); Keep(ctx);
            using (var mt = device.QueryInterface<ID3D11Multithread>()) mt.SetMultithreadProtected(true);
            var vdev = Keep(device.QueryInterface<ID3D11VideoDevice>());
            var vctx = Keep(ctx.QueryInterface<ID3D11VideoContext1>());

            var rc = crop ?? new RECT { X = 0, Y = 0, W = sw, H = sh };
            float shrink = Math.Min(1f, Math.Min(1440f / rc.H, 4096f / rc.W));
            uint w = (uint)(rc.W * shrink) & ~1u, h = (uint)(rc.H * shrink) & ~1u;
            if (size is { } big) (w, h) = ((uint)big.w, (uint)big.h);

            // Not rotated (the usual case) the two are the same.
            bool turned = od.Rotation is ModeRotation.Rotate90 or ModeRotation.Rotate270;
            uint tw = (uint)(turned ? sh : sw), th = (uint)(turned ? sw : sh);
            ID3D11Texture2D Bgra(BindFlags f) => Keep(device.CreateTexture2D(new Texture2DDescription(Format.B8G8R8A8_UNorm, tw, th, 1, 1, f)));
            var desk = Bgra(BindFlags.RenderTarget | BindFlags.ShaderResource);
            var work = Bgra(BindFlags.RenderTarget | BindFlags.ShaderResource);

            var content = new VideoProcessorContentDescription
            {
                InputFrameFormat = VideoFrameFormat.Progressive, InputFrameRate = new Rational(Fps, 1), OutputFrameRate = new Rational(Fps, 1),
                InputWidth = tw, InputHeight = th, OutputWidth = w, OutputHeight = h, Usage = VideoUsage.PlaybackNormal,
            };
            var en = Keep(vdev.CreateVideoProcessorEnumerator(content));
            var vp = Keep(vdev.CreateVideoProcessor(en, 0));
            vctx.VideoProcessorSetStreamFrameFormat(vp, 0, VideoFrameFormat.Progressive);
            vctx.VideoProcessorSetStreamAutoProcessingMode(vp, 0, false);
            vctx.VideoProcessorSetStreamColorSpace1(vp, 0, ColorSpaceType.RgbFullG22NoneP709);
            vctx.VideoProcessorSetOutputColorSpace1(vp, ColorSpaceType.YcbcrStudioG22LeftP709);
            if (od.Rotation is not (ModeRotation.Identity or ModeRotation.Unspecified))
                vctx.VideoProcessorSetStreamRotation(vp, 0, true, (Vortice.Direct3D11.VideoProcessorRotation)((int)od.Rotation - 1));
            if (crop != null) vctx.VideoProcessorSetStreamSourceRect(vp, 0, true, new RawRect(rc.X, rc.Y, rc.X + rc.W, rc.Y + rc.H));
            ID3D11VideoProcessorInputView In(ID3D11Texture2D t) => Keep(vdev.CreateVideoProcessorInputView(t, en, new VideoProcessorInputViewDescription { ViewDimension = VideoProcessorInputViewDimension.Texture2D }));
            var deskIn = In(desk); var workIn = In(work);

            Slot Next()
            {
                foreach (var s in slots) if (s.Free) return s;
                if (slots.Count > 40) throw new Exception("the encoder is stuck");
                var t = device.CreateTexture2D(new Texture2DDescription(Format.NV12, w, h, 1, 1, BindFlags.RenderTarget | BindFlags.ShaderResource));
                var n = new Slot
                {
                    Texture = t,
                    View = vdev.CreateVideoProcessorOutputView(t, en, new VideoProcessorOutputViewDescription { ViewDimension = VideoProcessorOutputViewDimension.Texture2D }),
                    Buffer = MediaFactory.MFCreateDXGISurfaceBuffer(typeof(ID3D11Texture2D).GUID, t, 0, false),
                };
                n.Buffer.CurrentLength = (int)(w * h * 3 / 2);
                n.Baseline();
                slots.Add(n);
                return n;
            }

            Log.Step("card ready");
            using var cursor = new Cursor(device, work);
            // A screen that stands on its side is recorded turned; the time would lie on its side there, so it is left out.
            using var stamp = od.Rotation is ModeRotation.Identity or ModeRotation.Unspecified ? new Stamp(device, ctx, desk, rc.X, rc.Y, rc.W, rc.H) : null;
            using var paint = made ? device.CreateRenderTargetView(desk) : null;
            Log.Step("mouse pointer ready");
            OpenWriter(device, w, h);
            Log.Step("encoder ready");

            timer = Native.CreateWaitableTimerEx(0, null, 2, 0x1F0003);
            if (timer == 0) timer = Native.CreateWaitableTimerEx(0, null, 0, 0x1F0003);
            long f = Stopwatch.Frequency, index = -1;
            Slot? current = null;
            bool held = false, seen = false, changed = false;
            var opening = Stopwatch.StartNew();
            while (true)
            {
                if (made)
                {
                    // Three seconds that change all the time, three that stand still, and so on.
                    double at = t0 == 0 ? 0 : (Stopwatch.GetTimestamp() - t0) / (double)f;
                    if (!seen || at % 6 < 3)
                    {
                        float g = (float)(at % 3 / 3);
                        ctx.ClearRenderTargetView(paint!, new Color4(g, 0.3f, 1 - g, 1));
                        changed = seen = true;
                    }
                }
                else if (dup == null)
                {
                    try { dup = output.DuplicateOutput(device); held = false; }
                    catch (SharpGenException) when (t0 != 0 || opening.ElapsedMilliseconds < 3000) { Thread.Sleep(20); }
                }
                if (dup != null)
                {
                    if (held) { dup.ReleaseFrame(); held = false; }
                    var r = dup.AcquireNextFrame(seen ? 0u : 200u, out var info, out var res);
                    if (r.Success)
                    {
                        held = true;
                        // LastPresentTime 0 means only the mouse moved.
                        if (info.LastPresentTime != 0 || !seen)
                        {
                            using var t = res.QueryInterface<ID3D11Texture2D>();
                            ctx.CopyResource(desk, t);
                            changed = true; seen = true;
                        }
                        res.Dispose();
                    }
                    else if (r.Code != unchecked((int)0x887A0027)) { dup.Dispose(); dup = null; } // anything but "nothing new": open again
                }
                if (!seen) { if (opening.ElapsedMilliseconds > 4000) throw new Exception("the screen gave no picture"); continue; }

                long now = Stopwatch.GetTimestamp();
                if (t0 == 0)
                {
                    // The clock began with the key: what was said while the encoder opened belongs to the recording too.
                    // The first picture simply stands for that half second.
                    t0 = born;
                    Log.Step("first picture");
                    sound = new Thread(Sound) { IsBackground = true, Name = "sound", Priority = ThreadPriority.AboveNormal };
                    sound.Start();
                    running.Set();
                }
                if (now >= Volatile.Read(ref stopAt)) break;
                long i = (now - t0) * Fps / f;
                if (index < 0) i = 0;
                if (i > index)
                {
                    if (index > 0 && i > index + 1) Late += (int)(i - index - 1);
                    bool moved = cursor.Look(od.DesktopCoordinates.Left, od.DesktopCoordinates.Top, turned ? 0 : sw, turned ? 0 : sh);
                    double shown = i / (double)Fps;
                    if (changed || moved || current == null || stamp?.Due(shown) == true)
                    {
                        if (changed || stamp?.Due(shown) == true) stamp?.Draw(shown, changed);
                        changed = false;
                        var view = deskIn;
                        if (cursor.Visible) { ctx.CopyResource(work, desk); cursor.Draw(); view = workIn; }
                        current = Next();
                        vctx.VideoProcessorBlt(vp, current.View, 0, 1, new[] { new VideoProcessorStream { Enable = true, InputSurface = view } }).CheckError();
                    }
                    using var sample = MediaFactory.MFCreateSample();
                    sample.AddBuffer(current.Buffer);
                    sample.SampleTime = i * 10_000_000 / Fps;
                    sample.SampleDuration = 10_000_000 / Fps;
                    lock (writeGate) writer!.WriteSample(videoStream, sample);
                    index = i;
                    Frames++;
                }
                // Sleep until the next picture is due.
                long due = t0 + (index + 1) * f / Fps - Stopwatch.GetTimestamp();
                if (due > 0)
                {
                    long rel = -Math.Max(1, due * 10_000_000 / f);
                    Native.SetWaitableTimer(timer, ref rel, 0, 0, 0, false);
                    Native.WaitForSingleObject(timer, 100);
                }
            }
        }
        catch (Exception e)
        {
            failure = e;
            Log.Write("picture: " + e);
            Volatile.Write(ref stopAt, Math.Min(Volatile.Read(ref stopAt), Stopwatch.GetTimestamp()));
            running.Set();
        }
        finally
        {
            dup?.Dispose();
            if (timer != 0) Native.CloseHandle(timer);
            // The textures are left to the end of the process: the encoder may still hold some of them.
        }
    }

    static ulong Pair(uint a, uint b) => ((ulong)a << 32) | b;

    void OpenWriter(ID3D11Device device, uint w, uint h)
    {
        try { OpenWriter(device, w, h, true); Encoder = "graphics card"; }
        catch (Exception e) { Log.Write("hardware encoder: " + e.Message); OpenWriter(device, w, h, false); Encoder = "processor"; }
    }

    void OpenWriter(ID3D11Device device, uint w, uint h, bool hardware)
    {
        var manager = MediaFactory.MFCreateDXGIDeviceManager();
        manager.ResetDevice(device);
        using var a = MediaFactory.MFCreateAttributes(4);
        a.Set(SinkWriterAttributeKeys.ReadwriteEnableHardwareTransforms, hardware ? 1u : 0u);
        a.Set(SinkWriterAttributeKeys.D3DManager, (IUnknown)manager);
        a.Set(SinkWriterAttributeKeys.DisableThrottling, 1u);
        var wr = MediaFactory.MFCreateSinkWriterFromURL(file, null, a);

        // About 20 MB a minute at 1080p; a bit more for more pixels.
        uint rate = (uint)Math.Clamp(2_500_000.0 * Math.Pow(w * h / (1920.0 * 1080.0), 0.5), 1_200_000, 3_400_000);
        IMFMediaType Pic(Guid sub)
        {
            var t = MediaFactory.MFCreateMediaType();
            t.Set(MediaTypeAttributeKeys.MajorType, MediaTypeGuids.Video);
            t.Set(MediaTypeAttributeKeys.Subtype, sub);
            t.Set(MediaTypeAttributeKeys.InterlaceMode, 2u);
            t.Set(MediaTypeAttributeKeys.FrameSize, Pair(w, h));
            t.Set(MediaTypeAttributeKeys.FrameRate, Pair(Fps, 1));
            t.Set(MediaTypeAttributeKeys.PixelAspectRatio, Pair(1, 1));
            t.Set(MediaTypeAttributeKeys.VideoNominalRange, 2u);
            t.Set(MediaTypeAttributeKeys.YuvMatrix, 1u);
            t.Set(MediaTypeAttributeKeys.VideoPrimaries, 2u);
            t.Set(MediaTypeAttributeKeys.TransferFunction, 5u);
            return t;
        }
        using var vOut = Pic(VideoFormatGuids.H264);
        vOut.Set(MediaTypeAttributeKeys.AvgBitrate, rate);
        vOut.Set(MediaTypeAttributeKeys.Mpeg2Profile, 100u); // high
        videoStream = wr.AddStream(vOut);
        using var vIn = Pic(VideoFormatGuids.NV12);
        using var enc = MediaFactory.MFCreateAttributes(6);
        enc.Set(new Guid("1c0608e9-370c-4710-8a58-cb6181c42423"), 1u);          // rate control: varying, with a ceiling
        enc.Set(new Guid("f7222374-2144-4815-b550-a37f8e12ee52"), rate);        // on average
        enc.Set(new Guid("9651eae4-39b9-4ebf-85ef-d7f444ec7465"), rate * 4);    // at most
        enc.Set(new Guid("95f31b26-95a4-41aa-9303-246a7fc6eef1"), (uint)Fps * 2); // a full picture every 2 s
        try { wr.SetInputMediaType(videoStream, vIn, enc); }
        catch { wr.SetInputMediaType(videoStream, vIn, null); }

        IMFMediaType Snd(Guid sub)
        {
            var t = MediaFactory.MFCreateMediaType();
            t.Set(MediaTypeAttributeKeys.MajorType, MediaTypeGuids.Audio);
            t.Set(MediaTypeAttributeKeys.Subtype, sub);
            t.Set(MediaTypeAttributeKeys.AudioSamplesPerSecond, 48000u);
            t.Set(MediaTypeAttributeKeys.AudioNumChannels, 2u);
            t.Set(MediaTypeAttributeKeys.AudioBitsPerSample, 16u);
            return t;
        }
        using var sOut = Snd(AudioFormatGuids.Aac);
        sOut.Set(MediaTypeAttributeKeys.AudioAvgBytesPerSecond, 16000u);
        soundStream = wr.AddStream(sOut);
        using var sIn = Snd(AudioFormatGuids.Pcm);
        sIn.Set(MediaTypeAttributeKeys.AudioBlockAlignment, 4u);
        sIn.Set(MediaTypeAttributeKeys.AudioAvgBytesPerSecond, 192000u);
        wr.SetInputMediaType(soundStream, sIn, null);
        wr.BeginWriting();
        writer = wr;
    }

    // ---------------------------------------------------------------- sound

    void Sound()
    {
        try
        {
            long f = Stopwatch.Frequency;
            long origin = (t0 - born) * 48000 / f;   // this sample is the first picture
            const int Chunk = 960;                   // 20 ms
            const int Behind = 48000 * 80 / 1000;    // packets come in 10 to 30 ms late
            long at = 0;
            var both = new float[Chunk * 2];
            var voice = new float[Chunk * 2];
            var thin = new Thinner();
            float loud = 0; int n = 0;
            while (true)
            {
                long stopped = Volatile.Read(ref stopAt);
                long now = Stopwatch.GetTimestamp();
                long until = (Math.Min(now - f * Behind / 48000, stopped) - t0) * 48000 / f;
                bool last = stopped != long.MaxValue && now - f * Behind / 48000 >= stopped;
                while (at + Chunk <= until || (last && at < until))
                {
                    Array.Clear(voice);
                    mic.Add(origin + at, voice);
                    Array.Copy(voice, both, both.Length);
                    computer.Add(origin + at, both);
                    WriteSound(both, at);
                    double sum = 0;
                    for (int i = 0; i < voice.Length; i += 2) { float v = (voice[i] + voice[i + 1]) * 0.5f; sum += v * v; float av = Math.Abs(v); if (av > LoudestVoice) LoudestVoice = av; }
                    loud = Math.Max(loud, (float)Math.Sqrt(sum / Chunk));
                    if (++n % 3 == 0)
                    {
                        // -55 dB is an empty bar, -15 dB a full one.
                        float db = 20 * MathF.Log10(loud + 1e-6f);
                        Level?.Invoke(Math.Clamp((db + 55) / 40, 0, 1));
                        loud = 0;
                    }
                    Voice?.Invoke(thin.Do(voice));
                    at += Chunk;
                }
                if (last) break;
                Thread.Sleep(10);
            }
        }
        catch (Exception e) { Log.Write("sound: " + e); failure ??= e; }
    }

    void WriteSound(float[] mix, long at)
    {
        using var buffer = MediaFactory.MFCreateMemoryBuffer(mix.Length * 2);
        buffer.Lock(out nint p, out _, out _);
        unsafe
        {
            short* d = (short*)p;
            for (int i = 0; i < mix.Length; i++)
            {
                float v = mix[i];
                // Soft ceiling, so a loud game and a loud voice together don't crackle.
                if (v > 0.8f) v = 0.8f + 0.2f * MathF.Tanh((v - 0.8f) / 0.2f); else if (v < -0.8f) v = -0.8f + 0.2f * MathF.Tanh((v + 0.8f) / 0.2f);
                d[i] = (short)(v * 32767);
            }
        }
        buffer.Unlock();
        buffer.CurrentLength = mix.Length * 2;
        using var sample = MediaFactory.MFCreateSample();
        sample.AddBuffer(buffer);
        sample.SampleTime = at * 10_000_000 / 48000;
        sample.SampleDuration = (long)(mix.Length / 2) * 10_000_000 / 48000;
        lock (writeGate) writer!.WriteSample(soundStream, sample);
    }

    /// <summary>48 kHz stereo to 16 kHz mono, with a proper low pass.</summary>
    sealed class Thinner
    {
        const int Taps = 63;
        static readonly float[] h = Make();
        readonly float[] past = new float[Taps - 1];
        static float[] Make()
        {
            var c = new float[Taps]; float sum = 0;
            for (int i = 0; i < Taps; i++)
            {
                double x = i - (Taps - 1) / 2.0, fc = 7000.0 / 48000;
                double s = x == 0 ? 2 * fc : Math.Sin(2 * Math.PI * fc * x) / (Math.PI * x);
                c[i] = (float)(s * (0.54 - 0.46 * Math.Cos(2 * Math.PI * i / (Taps - 1)))); sum += c[i];
            }
            for (int i = 0; i < Taps; i++) c[i] /= sum;
            return c;
        }
        public short[] Do(float[] stereo)
        {
            int n = stereo.Length / 2;
            var x = new float[past.Length + n];
            past.CopyTo(x, 0);
            for (int i = 0; i < n; i++) x[past.Length + i] = (stereo[i * 2] + stereo[i * 2 + 1]) * 0.5f;
            var o = new short[n / 3];
            for (int k = 0; k < o.Length; k++)
            {
                float s = 0;
                for (int j = 0; j < Taps; j++) s += h[j] * x[k * 3 + j];
                o[k] = (short)(Math.Clamp(s, -1f, 1f) * 32767);
            }
            Array.Copy(x, n, past, 0, past.Length);
            return o;
        }
    }

    // ---------------------------------------------------------------- mouse pointer

    /// <summary>Desktop duplication leaves the mouse pointer out; this draws it back in. Games that hide it stay without.</summary>
    sealed class Cursor : IDisposable
    {
        readonly ID2D1DeviceContext d2d;
        readonly ID2D1Bitmap1 target;
        readonly Dictionary<nint, (ID2D1Bitmap1? map, int x, int y)> known = new();
        nint shape; int px, py;
        public bool Visible { get; private set; }

        public Cursor(ID3D11Device device, ID3D11Texture2D work)
        {
            using var dxgi = device.QueryInterface<IDXGIDevice>();
            using var d = D2D1.D2D1CreateDevice(dxgi, null);
            d2d = d.CreateDeviceContext(DeviceContextOptions.None);
            using var s = work.QueryInterface<IDXGISurface>();
            target = d2d.CreateBitmapFromDxgiSurface(s, new BitmapProperties1(new Vortice.DCommon.PixelFormat(Format.B8G8R8A8_UNorm, Vortice.DCommon.AlphaMode.Ignore), 96, 96, BitmapOptions.Target | BitmapOptions.CannotDraw));
            d2d.Target = target;
        }

        public bool Look(int left, int top, int w, int h)
        {
            var c = new Native.CURSORINFO { cbSize = Marshal.SizeOf<Native.CURSORINFO>() };
            bool was = Visible; nint s0 = shape; int x0 = px, y0 = py;
            Visible = Native.GetCursorInfo(ref c) && (c.flags & 1) != 0 && c.hCursor != 0;
            px = c.pt.X - left; py = c.pt.Y - top; shape = c.hCursor;
            if (px < -64 || py < -64 || px >= w + 64 || py >= h + 64) Visible = false;
            return was != Visible || (Visible && (s0 != shape || x0 != px || y0 != py));
        }

        public void Draw()
        {
            if (!known.TryGetValue(shape, out var c)) known[shape] = c = Load(shape);
            if (c.map == null) return;
            d2d.BeginDraw();
            var size = c.map.PixelSize;
            float x = px - c.x, y = py - c.y;
            d2d.DrawBitmap(c.map, new RawRectF(x, y, x + size.Width, y + size.Height), 1f, Vortice.Direct2D1.InterpolationMode.NearestNeighbor, null, null);
            d2d.EndDraw();
        }

        unsafe (ID2D1Bitmap1?, int, int) Load(nint icon)
        {
            if (!Native.GetIconInfo(icon, out var ii)) return default;
            Native.GetObject(ii.color != 0 ? ii.color : ii.mask, Marshal.SizeOf<Native.BITMAP>(), out var b);
            int w = b.w, h = ii.color != 0 ? b.h : b.h / 2;
            if (ii.color != 0) Native.DeleteObject(ii.color);
            Native.DeleteObject(ii.mask);
            if (w <= 0 || h <= 0 || w > 512) return default;
            // Drawn once on black and once on white: the difference is how see-through each point is.
            nint dc = Native.CreateCompatibleDC(0);
            nint onBlack = Native.MakeDib(w, h, out nint pb), onWhite = Native.MakeDib(w, h, out nint pw);
            new Span<uint>((void*)pb, w * h).Fill(0xFF000000); new Span<uint>((void*)pw, w * h).Fill(0xFFFFFFFF);
            nint old = Native.SelectObject(dc, onBlack); Native.DrawIconEx(dc, 0, 0, icon, w, h, 0, 0, 3);
            Native.SelectObject(dc, onWhite); Native.DrawIconEx(dc, 0, 0, icon, w, h, 0, 0, 3);
            Native.SelectObject(dc, old); Native.GdiFlush();
            var px = new byte[w * h * 4]; byte* k = (byte*)pb, q = (byte*)pw;
            for (int i = 0; i < px.Length; i += 4)
            {
                int a = 255 - Math.Max(Math.Max(q[i] - k[i], q[i + 1] - k[i + 1]), q[i + 2] - k[i + 2]);
                a = Math.Clamp(a, 0, 255);
                for (int j = 0; j < 3; j++) px[i + j] = (byte)Math.Min((int)k[i + j], a);
                px[i + 3] = (byte)a;
            }
            Native.DeleteObject(onBlack); Native.DeleteObject(onWhite); Native.DeleteDC(dc);
            fixed (byte* p = px)
                return (d2d.CreateBitmap(new SizeI(w, h), (nint)p, (uint)w * 4, new BitmapProperties1(new Vortice.DCommon.PixelFormat(Format.B8G8R8A8_UNorm, Vortice.DCommon.AlphaMode.Premultiplied), 96, 96)), ii.x, ii.y);
        }

        public void Dispose() { d2d.Target = null; target.Dispose(); d2d.Dispose(); }
    }
}
