using System.Collections.Concurrent;
using System.Numerics;
using System.Runtime.InteropServices;
using Microsoft.Win32;
using Vortice.Direct2D1;
using Vortice.Direct3D11;
using Vortice.DirectWrite;
using Vortice.DXGI;
using Windows.Graphics.DirectX;
using Windows.UI.Composition;
using Windows.UI.Composition.Desktop;
using Color = Windows.UI.Color;

namespace QuickRecord;

/// <summary>
/// The pill at the top of the screen, drawn with the same Windows composition the taskbar flyouts use: real acrylic,
/// animations that run in the desktop's own process. It takes no focus, no clicks, and is left out of screen capture.
/// All of it lives on one thread; other threads use Post.
/// </summary>
sealed unsafe class Pill
{
    const uint WM_POST = 0x8001;
    const int H = 40, Margin = 28, MaxText = 420, MaxWidth = 640, Top = 56;

    readonly nint hwnd;
    readonly float scale;
    readonly bool dark, solid;
    readonly ConcurrentQueue<Action> posted = new();

    readonly Compositor comp;
    readonly DesktopWindowTarget target;
    readonly CompositionGraphicsDevice graphics;
    readonly IDWriteFactory dwrite;
    readonly IDWriteTextFormat bodyFont, strongFont, iconFont;

    readonly ContainerVisual root, recording, status, textBox;
    readonly CompositionPropertySet p;
    readonly SpriteVisual timeV, textV, statusV, warnV;
    readonly ContainerVisual dot;
    readonly SpriteVisual[] bars = new SpriteVisual[4];
    readonly CompositionEasingFunction easeOut, easeIn, easeBoth;
    readonly Color ink, soft, red, accent, caution;
    readonly int winW;
    float width, textW, textDrawn;
    string timeText = "", words = "", warning = "";
    float timeW;
    readonly Random jitter = new(3);

    int Px(float dip) => (int)MathF.Round(dip * scale);

    public nint Window => hwnd;
    public Native.RECT Bounds { get; }

    public Pill(Native.RECT screen, float scale, bool visibleToCapture = false, bool? darkForTests = null)
    {
        this.scale = scale;
        dark = darkForTests ?? Personal("SystemUsesLightTheme", 1) == 0;
        solid = Personal("EnableTransparency", 1) == 0;
        winW = Px(MaxWidth) & ~1;
        int winH = Px(H + Margin * 2);
        int x = screen.L + (screen.W - winW) / 2, y = screen.T + Px(Top - Margin);
        Bounds = new Native.RECT { L = x, T = y, R = x + winW, B = y + winH };

        // no redirection bitmap, topmost, click-through, no taskbar button, never active
        hwnd = Native.MakeWindow("QuickRecordPill", Proc, 0x00200000 | 0x8 | 0x20 | 0x80000 | 0x80 | 0x08000000, 0x80000000, x, y, winW, winH);
        Native.SetLayeredWindowAttributes(hwnd, 0, 255, 2);
        if (!visibleToCapture && !Native.SetWindowDisplayAffinity(hwnd, 0x11)) Log.Write("pill: could not leave it out of the picture");
        int on = 1;
        Native.DwmSetWindowAttribute(hwnd, 17, ref on, 4); // host backdrop allowed

        Log.Step("window");
        var opt = new Native.DispatcherQueueOptions { size = 12, threadType = 2, apartment = 0 };
        Marshal.ThrowExceptionForHR(Native.CreateDispatcherQueueController(opt, out _));
        comp = new Compositor();
        target = MakeTarget();
        graphics = MakeGraphics();
        Log.Step("composition ready");
        dwrite = DWrite.DWriteCreateFactory<IDWriteFactory>(Vortice.DirectWrite.FactoryType.Shared);
        bodyFont = Font("Segoe UI Variable Text", FontWeight.Normal, 14);
        strongFont = Font("Segoe UI Variable Text", FontWeight.SemiBold, 14);
        iconFont = Font("Segoe Fluent Icons", FontWeight.Normal, 16);

        ink = dark ? Rgb(0xFFFFFFFF) : Rgb(0xE4000000);
        soft = dark ? Rgb(0xC8FFFFFF) : Rgb(0x9E000000);
        red = dark ? Rgb(0xFFFF5F57) : Rgb(0xFFD13438);
        caution = dark ? Rgb(0xFFFCE100) : Rgb(0xFF9D5D00);
        var ui = new Windows.UI.ViewManagement.UISettings();
        accent = ui.GetColorValue(dark ? Windows.UI.ViewManagement.UIColorType.AccentLight2 : Windows.UI.ViewManagement.UIColorType.AccentDark1);

        easeOut = comp.CreateCubicBezierEasingFunction(new(0.1f, 0.9f), new(0.2f, 1f));
        easeIn = comp.CreateCubicBezierEasingFunction(new(0.7f, 0f), new(1f, 0.5f));
        easeBoth = comp.CreateCubicBezierEasingFunction(new(0.45f, 0f), new(0.55f, 1f));

        Log.Step("fonts and colours");
        root = comp.CreateContainerVisual();
        root.Size = new(winW, winH);
        root.Opacity = 0;
        target.Root = root;
        p = comp.CreatePropertySet();
        int h = Px(H), m = Px(Margin);
        width = 0;
        p.InsertScalar("W", Px(120) & ~1);

        // shadow
        var shadow = comp.CreateSpriteVisual();
        int blur = m, sw = h + blur * 2, sh = h + blur * 2;
        var nine = comp.CreateNineGridBrush();
        nine.Source = Paint(sw + 2, sh, dc => Shadow(dc, blur, h, sw + 2, sh), true);
        nine.SetInsets(blur + h / 2, blur, blur + h / 2, blur);
        nine.TopInset = 0; nine.BottomInset = 0;
        shadow.Brush = nine;
        Bind(shadow, "Size", $"Vector2(p.W + {blur * 2}, {sh})");
        Bind(shadow, "Offset", $"Vector3(({winW} - p.W) / 2 - {blur}, {m - blur}, 0)");
        root.Children.InsertAtTop(shadow);

        // body
        var body = comp.CreateContainerVisual();
        Bind(body, "Size", $"Vector2(p.W, {h})");
        Bind(body, "Offset", $"Vector3(({winW} - p.W) / 2, {m}, 0)");
        var round = comp.CreateRoundedRectangleGeometry();
        round.CornerRadius = new(h / 2f);
        Bind(round, "Size", $"Vector2(p.W, {h})");
        body.Clip = comp.CreateGeometricClip(round);
        root.Children.InsertAtTop(body);
        if (!solid)
        {
            var glass = comp.CreateSpriteVisual();
            glass.RelativeSizeAdjustment = Vector2.One;
            glass.Brush = comp.CreateHostBackdropBrush();
            body.Children.InsertAtTop(glass);
        }
        var tint = comp.CreateSpriteVisual();
        tint.RelativeSizeAdjustment = Vector2.One;
        tint.Brush = comp.CreateColorBrush(dark ? Rgb(solid ? 0xFF2C2C2C : 0xC82C2C2C) : Rgb(solid ? 0xFFF9F9F9 : 0xC8F6F6F6));
        body.Children.InsertAtTop(tint);

        // hairline
        var line = comp.CreateShapeVisual();
        var edge = comp.CreateRoundedRectangleGeometry();
        float t = Math.Max(1, MathF.Floor(scale));
        edge.CornerRadius = new((h - t) / 2f);
        edge.Offset = new(t / 2);
        Bind(edge, "Size", $"Vector2(p.W - {t}, {h - t})");
        var shape = comp.CreateSpriteShape(edge);
        shape.StrokeThickness = t;
        shape.StrokeBrush = comp.CreateColorBrush(dark ? Rgb(0x1FFFFFFF) : Rgb(0x16000000));
        line.Shapes.Add(shape);
        Bind(line, "Size", $"Vector2(p.W, {h})");
        Bind(line, "Offset", $"Vector3(({winW} - p.W) / 2, {m}, 0)");
        root.Children.InsertAtTop(line);

        // recording: dot, time, voice, words
        recording = comp.CreateContainerVisual(); recording.RelativeSizeAdjustment = Vector2.One;
        body.Children.InsertAtTop(recording);
        dot = comp.CreateContainerVisual();
        int d = Px(9) | 1, halo = Px(19) | 1;
        dot.Size = new(halo); dot.Offset = new(Px(18) + d / 2f - halo / 2f, (h - halo) / 2f, 0);
        var glow = Round(halo, With(red, dark ? (byte)70 : (byte)56)); glow.CenterPoint = new(halo / 2f, halo / 2f, 0);
        var core = Round(d, red); core.Offset = new((halo - d) / 2f, (halo - d) / 2f, 0);
        dot.Children.InsertAtTop(glow); dot.Children.InsertAtTop(core);
        Breathe(glow, core);
        recording.Children.InsertAtTop(dot);
        timeV = comp.CreateSpriteVisual(); recording.Children.InsertAtTop(timeV);
        for (int i = 0; i < bars.Length; i++)
        {
            var b = bars[i] = comp.CreateSpriteVisual();
            int bw = Math.Max(2, Px(3)), bh = Px(16);
            b.Size = new(bw, bh);
            b.Brush = Paint(bw, bh, dc => { using var br = dc.CreateSolidColorBrush(C(accent)); dc.FillRoundedRectangle(new RoundedRectangle(new System.Drawing.RectangleF(0, 0, bw, bh), bw / 2f, bw / 2f), br); }, true);
            b.CenterPoint = new(bw / 2f, bh / 2f, 0);
            b.Scale = new(1, 0.2f, 1);
            recording.Children.InsertAtTop(b);
        }
        textBox = comp.CreateContainerVisual();
        textBox.Size = new(Px(MaxText), h);
        textBox.Clip = comp.CreateInsetClip();
        textV = comp.CreateSpriteVisual(); textV.Size = new(Px(MaxText), h);
        warnV = comp.CreateSpriteVisual(); warnV.Size = new(Px(MaxText), h); warnV.Opacity = 0;
        textBox.Children.InsertAtTop(textV); textBox.Children.InsertAtTop(warnV);
        recording.Children.InsertAtTop(textBox);

        // after it: a sign and a few words
        status = comp.CreateContainerVisual(); status.RelativeSizeAdjustment = Vector2.One; status.Opacity = 0;
        statusV = comp.CreateSpriteVisual(); statusV.Size = new(Px(MaxText), h);
        status.Children.InsertAtTop(statusV);
        body.Children.InsertAtTop(status);

        SetTime(0);
        Resize(false);
        Native.ShowWindow(hwnd, 4);
        Native.SetWindowPos(hwnd, -1, 0, 0, 0, 0, 0x13);
    }

    public void Post(Action a) { posted.Enqueue(a); Native.PostMessage(hwnd, WM_POST, 0, 0); }

    nint Proc(nint h, uint msg, nint w, nint l)
    {
        switch (msg)
        {
            case WM_POST: while (posted.TryDequeue(out var a)) a(); return 0;
            case 0x84: return -1;          // WM_NCHITTEST: not here
            case 0x21: return 3;           // WM_MOUSEACTIVATE: no
        }
        return Native.DefWindowProc(h, msg, w, l);
    }

    // ---------------------------------------------------------------- what it can show

    public void In()
    {
        Fade(root, 1, 180, easeOut);
        var s = comp.CreateScalarKeyFrameAnimation();
        s.InsertKeyFrame(0, -Px(10)); s.InsertKeyFrame(1, 0, easeOut); s.Duration = TimeSpan.FromMilliseconds(200);
        root.StartAnimation("Offset.Y", s);
    }

    public void Out(Action then)
    {
        Fade(root, 0, 160, easeIn);
        var s = comp.CreateScalarKeyFrameAnimation();
        s.InsertKeyFrame(1, -Px(8), easeIn); s.Duration = TimeSpan.FromMilliseconds(160);
        root.StartAnimation("Offset.Y", s);
        After(200, then);
    }

    /// <summary>Stay above whatever came up in the meantime.</summary>
    public void Raise() => Native.SetWindowPos(hwnd, -1, 0, 0, 0, 0, 0x13);

    public void SetTime(double seconds)
    {
        string s = Clock(seconds);
        if (s == timeText) return;
        bool grew = s.Length != timeText.Length;
        timeText = s;
        using var layout = Layout(s, strongFont, true);
        if (grew) timeW = MathF.Ceiling(layout.Metrics.WidthIncludingTrailingWhitespace);
        int w = Px(timeW + 2), h = Px(H);
        timeV.Size = new(w, h);
        timeV.Brush = Paint(w, h, dc => Text(dc, layout, 0, ink));
        if (grew) Resize(true);
    }

    public void SetLevel(float v)
    {
        for (int i = 0; i < bars.Length; i++)
        {
            float shape = i is 1 or 2 ? 1f : 0.62f;
            float to = Math.Clamp(0.2f + v * shape * (0.8f + 0.4f * jitter.NextSingle()), 0.2f, 1f);
            var a = comp.CreateScalarKeyFrameAnimation();
            a.InsertKeyFrame(1, to, easeBoth); a.Duration = TimeSpan.FromMilliseconds(90);
            bars[i].StartAnimation("Scale.Y", a);
        }
    }

    public void SetWords(string s)
    {
        if (s == words) return;
        words = s;
        if (warning.Length == 0) DrawWords();
    }

    /// <summary>Two or three words when the microphone isn't there or hears nothing; empty takes them away.</summary>
    public void Warn(string s)
    {
        if (s == warning) return;
        warning = s;
        if (s.Length > 0)
        {
            using var layout = Layout(s, bodyFont, false);
            float w = layout.Metrics.WidthIncludingTrailingWhitespace;
            warnV.Brush = Paint(Px(MaxText), Px(H), dc => Text(dc, layout, 0, caution));
            textW = Math.Max(textW, MathF.Ceiling(w) + 1);
            Resize(true);
        }
        else DrawWords();
        Fade(warnV, s.Length > 0 ? 1 : 0, 150, easeOut);
        Fade(textV, s.Length > 0 ? 0 : 1, 150, easeOut);
        foreach (var b in bars) Fade(b, s.Length > 0 ? 0.35f : 1, 150, easeOut);
    }

    void DrawWords()
    {
        if (words.Length == 0) return;
        using var layout = Layout(words, bodyFont, false);
        float w = layout.Metrics.WidthIncludingTrailingWhitespace;
        bool over = w > MaxText;
        float want = Math.Min(MaxText, MathF.Ceiling(w) + 1);
        if (want > textW) { textW = want; Resize(true); }
        float x = over ? MaxText - w : 0;
        textV.Brush = Paint(Px(MaxText), Px(H), dc =>
        {
            if (!over) { Text(dc, layout, 0, soft); return; }
            // The oldest words melt away on the left.
            using var stops = dc.CreateGradientStopCollection(new[] { new GradientStop(0, new(0, 0, 0, 0)), new GradientStop(1, new(0, 0, 0, 1)) });
            using var fade = dc.CreateLinearGradientBrush(new LinearGradientBrushProperties(new(0, 0), new(48, 0)), stops);
            dc.PushLayer(new LayerParameters { ContentBounds = new(-1e6f, -1e6f, 1e6f, 1e6f), MaskTransform = Matrix3x2.Identity, Opacity = 1, OpacityBrush = fade }, null);
            Text(dc, layout, x, soft);
            dc.PopLayer();
        });
        // New words slide in instead of jumping.
        float moved = over ? Math.Min(w - Math.Max(textDrawn, MaxText), 160) : 0;
        textDrawn = w;
        if (moved > 1)
        {
            var a = comp.CreateScalarKeyFrameAnimation();
            a.InsertKeyFrame(0, Px(moved)); a.InsertKeyFrame(1, 0, easeOut); a.Duration = TimeSpan.FromMilliseconds(200);
            textV.StartAnimation("Offset.X", a);
        }
    }

    /// <summary>"Saving…", "Copied, press Ctrl+V", or what went wrong.</summary>
    public void Status(string glyph, string text, bool good, bool bad = false)
    {
        using var layout = Layout(text, strongFont, false);
        using var icon = Layout(glyph, iconFont, false);
        float x = glyph.Length > 0 ? 26 : 0, w = layout.Metrics.WidthIncludingTrailingWhitespace;
        statusV.Brush = Paint(Px(MaxText), Px(H), dc =>
        {
            if (glyph.Length > 0) Text(dc, icon, 0, bad ? caution : good ? accent : soft);
            Text(dc, layout, x, ink);
        });
        statusV.Offset = new(Px(18), 0, 0);
        SetWidth(18 + x + w + 20, true);
        Fade(recording, 0, 110, easeOut);
        Fade(status, 1, 180, easeOut);
    }

    void Resize(bool animate)
    {
        float x = 18 + 9 + 10;
        timeV.Offset = new(Px(x), 0, 0);
        x += timeW + 12;
        for (int i = 0; i < bars.Length; i++) bars[i].Offset = new(Px(x) + i * (Math.Max(2, Px(3)) + Math.Max(1, Px(2))), (Px(H) - Px(16)) / 2f, 0);
        x += 4 * 3 + 3 * 2;
        textBox.Offset = new(Px(x + 12), 0, 0);
        SetWidth(textW > 0 ? x + 12 + textW + 20 : x + 18, animate);
    }

    void SetWidth(float dip, bool animate)
    {
        int w = Math.Min(Px(dip) + 1 & ~1, winW - Px(Margin) * 2 & ~1);
        if (w == width) return;
        width = w;
        if (!animate) { p.InsertScalar("W", w); return; }
        var a = comp.CreateScalarKeyFrameAnimation();
        a.InsertKeyFrame(1, w, easeOut); a.Duration = TimeSpan.FromMilliseconds(200);
        p.StartAnimation("W", a);
    }

    // ---------------------------------------------------------------- pieces

    void After(int ms, Action a)
    {
        var t = Windows.System.DispatcherQueue.GetForCurrentThread().CreateTimer();
        t.Interval = TimeSpan.FromMilliseconds(ms); t.IsRepeating = false;
        t.Tick += (_, _) => a();
        t.Start();
        timers.Add(t);
    }
    readonly List<object> timers = new();
    public void Every(int ms, Action a)
    {
        var t = Windows.System.DispatcherQueue.GetForCurrentThread().CreateTimer();
        t.Interval = TimeSpan.FromMilliseconds(ms); t.IsRepeating = true;
        t.Tick += (_, _) => a();
        t.Start();
        timers.Add(t);
    }
    public void Later(int ms, Action a) => After(ms, a);

    void Fade(Visual v, float to, int ms, CompositionEasingFunction e)
    {
        var a = comp.CreateScalarKeyFrameAnimation();
        a.InsertKeyFrame(1, to, e); a.Duration = TimeSpan.FromMilliseconds(ms);
        v.StartAnimation("Opacity", a);
    }

    void Breathe(Visual glow, Visual core)
    {
        var s = comp.CreateVector3KeyFrameAnimation();
        s.InsertKeyFrame(0, new(0.6f, 0.6f, 1)); s.InsertKeyFrame(0.5f, new(1, 1, 1), easeBoth); s.InsertKeyFrame(1, new(0.6f, 0.6f, 1), easeBoth);
        s.Duration = TimeSpan.FromSeconds(2.4); s.IterationBehavior = AnimationIterationBehavior.Forever;
        glow.StartAnimation("Scale", s);
        var o = comp.CreateScalarKeyFrameAnimation();
        o.InsertKeyFrame(0, 1); o.InsertKeyFrame(0.5f, 0.72f, easeBoth); o.InsertKeyFrame(1, 1, easeBoth);
        o.Duration = s.Duration; o.IterationBehavior = AnimationIterationBehavior.Forever;
        core.StartAnimation("Opacity", o);
    }

    SpriteVisual Round(int size, Color c)
    {
        var v = comp.CreateSpriteVisual();
        v.Size = new(size);
        v.Brush = Paint(size, size, dc => { using var b = dc.CreateSolidColorBrush(C(c)); dc.FillEllipse(new Ellipse(new(size / 2f, size / 2f), size / 2f, size / 2f), b); }, true);
        return v;
    }

    void Bind(CompositionObject o, string what, string expression)
    {
        var e = comp.CreateExpressionAnimation(expression);
        e.SetReferenceParameter("p", p);
        o.StartAnimation(what, e);
    }

    void Shadow(ID2D1DeviceContext dc, int blur, int h, int w, int hh)
    {
        // Rings of falling strength: soft enough at this size and needs no effect.
        float strength = dark ? 0.34f : 0.20f;
        int steps = blur;
        float prev = 0;
        for (int i = steps; i >= 1; i--)
        {
            float k = 1 - i / (float)(steps + 1);
            float a = strength * k * k * k;                   // the darkness wanted here
            float add = Math.Max(0, (a - prev) / (1 - prev)); prev = a;
            using var b = dc.CreateSolidColorBrush(new Vortice.Mathematics.Color4(0, 0, 0, add));
            float dy = 3 * scale * (1 - k * 0.5f);
            float r = h / 2f + i * 0.8f;
            dc.FillRoundedRectangle(new RoundedRectangle(new System.Drawing.RectangleF(blur - i * 0.8f, blur - i * 0.8f + dy, w - 2 * blur + i * 1.6f, h + i * 1.6f), r, r), b);
        }
    }

    IDWriteTextFormat Font(string family, FontWeight weight, float size)
    {
        var f = dwrite.CreateTextFormat(family, weight, FontStyle.Normal, size);
        f.WordWrapping = WordWrapping.NoWrap;
        f.ParagraphAlignment = ParagraphAlignment.Center;
        return f;
    }

    IDWriteTextLayout Layout(string s, IDWriteTextFormat f, bool figures)
    {
        var l = dwrite.CreateTextLayout(s, f, 4000, H);
        if (figures)
        {
            using var ty = dwrite.CreateTypography();
            ty.AddFontFeature(new FontFeature { NameTag = FontFeatureTag.TabularFigures, Parameter = 1 });
            l.SetTypography(ty, new TextRange { StartPosition = 0, Length = (uint)s.Length });
        }
        return l;
    }

    void Text(ID2D1DeviceContext dc, IDWriteTextLayout l, float x, Color c)
    {
        using var b = dc.CreateSolidColorBrush(C(c));
        dc.DrawTextLayout(new(x, -0.5f), l, b, DrawTextOptions.None);
    }

    static Color Rgb(uint argb) => Color.FromArgb((byte)(argb >> 24), (byte)(argb >> 16), (byte)(argb >> 8), (byte)argb);
    static Color With(Color c, byte a) => Color.FromArgb(a, c.R, c.G, c.B);
    static Vortice.Mathematics.Color4 C(Color c) => new(c.R / 255f, c.G / 255f, c.B / 255f, c.A / 255f);
    public static string Clock(double s) { int t = (int)s; return t >= 3600 ? $"{t / 3600}:{t / 60 % 60:00}:{t % 60:00}" : $"{t / 60}:{t % 60:00}"; }
    static int Personal(string name, int other) => Registry.GetValue(@"HKEY_CURRENT_USER\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize", name, other) as int? ?? other;

    // ---------------------------------------------------------------- composition by hand (the parts without a .NET face)

    static nint Query(object winrt, string iid)
    {
        nint u = ((WinRT.IWinRTObject)winrt).NativeObject.ThisPtr;
        var g = new Guid(iid);
        Marshal.ThrowExceptionForHR(Marshal.QueryInterface(u, in g, out nint r));
        return r;
    }

    DesktopWindowTarget MakeTarget()
    {
        nint i = Query(comp, "29E691FA-4567-4DCA-B319-D0F207EB6807");
        nint t;
        Marshal.ThrowExceptionForHR(((delegate* unmanaged[Stdcall]<nint, nint, int, nint*, int>)(*(void***)i)[3])(i, hwnd, 1, &t));
        Marshal.Release(i);
        try { return DesktopWindowTarget.FromAbi(t); } finally { Marshal.Release(t); }
    }

    CompositionGraphicsDevice MakeGraphics()
    {
        D3D11.D3D11CreateDevice((IDXGIAdapter?)null, Vortice.Direct3D.DriverType.Hardware, DeviceCreationFlags.BgraSupport, null!, out ID3D11Device d3d).CheckError();
        using var dxgi = d3d.QueryInterface<IDXGIDevice>();
        var d2d = D2D1.D2D1CreateDevice(dxgi, null);
        nint i = Query(comp, "25297D5C-3AD4-4C9C-B5CF-E36A38512330");
        nint g;
        Marshal.ThrowExceptionForHR(((delegate* unmanaged[Stdcall]<nint, nint, nint*, int>)(*(void***)i)[5])(i, d2d.NativePointer, &g));
        Marshal.Release(i);
        try { return CompositionGraphicsDevice.FromAbi(g); } finally { Marshal.Release(g); }
    }

    /// <summary>Draws into a composition surface: dips, unless `raw` asks for real pixels.</summary>
    CompositionSurfaceBrush Paint(int w, int h, Action<ID2D1DeviceContext> draw, bool raw = false)
    {
        var surface = graphics.CreateDrawingSurface(new(w, h), DirectXPixelFormat.B8G8R8A8UIntNormalized, DirectXAlphaMode.Premultiplied);
        nint i = Query(surface, "FD04E6E3-FE0C-4C3C-AB19-A07601A576EE");
        var iid = typeof(ID2D1DeviceContext).GUID;
        nint c; Native.POINT o;
        Marshal.ThrowExceptionForHR(((delegate* unmanaged[Stdcall]<nint, void*, Guid*, nint*, Native.POINT*, int>)(*(void***)i)[3])(i, null, &iid, &c, &o));
        using (var dc = new ID2D1DeviceContext(c))
        {
            dc.SetDpi(96, 96);
            dc.TextAntialiasMode = Vortice.Direct2D1.TextAntialiasMode.Grayscale;
            dc.Transform = Matrix3x2.Identity;
            dc.Clear(new Vortice.Mathematics.Color4(0, 0, 0, 0));
            dc.Transform = Matrix3x2.CreateScale(raw ? 1 : scale) * Matrix3x2.CreateTranslation(o.X, o.Y);
            draw(dc);
        }
        Marshal.ThrowExceptionForHR(((delegate* unmanaged[Stdcall]<nint, int>)(*(void***)i)[4])(i));
        Marshal.Release(i);
        var brush = comp.CreateSurfaceBrush(surface);
        brush.Stretch = CompositionStretch.Fill;
        return brush;
    }
}
