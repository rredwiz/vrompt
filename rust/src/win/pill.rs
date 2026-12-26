//! The pill at the top of the screen, drawn with the same Windows composition the taskbar flyouts use: real acrylic, animations
//! that run in the desktop's own process. It takes no focus, no clicks, and is left out of screen capture.
use super::paint::{colour, rect};
use super::window::{make, personal};
use crate::settings::log;
use crate::words::clock;
use windows::Foundation::{Size, TimeSpan};
use windows::Graphics::DirectX::{DirectXAlphaMode, DirectXPixelFormat};
use windows::System::DispatcherQueueController;
use windows::UI::Color;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::System::WinRT::Composition::*;
use windows::Win32::System::WinRT::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, Interface, PCWSTR, Result, h, w};
use windows_numerics::{Matrix3x2, Vector2, Vector3};

const H: f32 = 40.0;
const MARGIN: f32 = 28.0;
const MAX_TEXT: f32 = 420.0;
const MAX_WIDTH: f32 = 640.0;
const TOP: f32 = 56.0;

pub struct Pill {
    pub hwnd: HWND,
    scale: f32,
    comp: Compositor,
    _queue: DispatcherQueueController,
    _target: DesktopWindowTarget,
    graphics: CompositionGraphicsDevice,
    write: IDWriteFactory,
    fonts: [IDWriteTextFormat; 3], // body, strong, icons
    root: ContainerVisual,
    recording: ContainerVisual,
    status: ContainerVisual,
    text_box: ContainerVisual,
    p: CompositionPropertySet,
    time_v: SpriteVisual,
    text_v: SpriteVisual,
    status_v: SpriteVisual,
    warn_v: SpriteVisual,
    bars: Vec<SpriteVisual>,
    ease: [CompositionEasingFunction; 3], // out, in, both
    ink: Color,
    soft: Color,
    accent: Color,
    caution: Color,
    win_w: i32,
    width: i32,
    text_w: f32,
    drawn: f32,
    time_w: f32,
    time: String,
    words: String,
    warning: String,
    jitter: u32,
    /// A status has the pill; words that still come in must not widen it.
    busy: bool,
}

fn argb(c: u32) -> Color { Color { A: (c >> 24) as u8, R: (c >> 16) as u8, G: (c >> 8) as u8, B: c as u8 } }
fn d2(c: Color) -> D2D1_COLOR_F { colour(c.R as f32 / 255.0, c.G as f32 / 255.0, c.B as f32 / 255.0, c.A as f32 / 255.0) }
fn ms(n: i64) -> TimeSpan { TimeSpan { Duration: n * 10_000 } }
fn v2(x: f32, y: f32) -> Vector2 { Vector2 { X: x, Y: y } }
fn v3(x: f32, y: f32) -> Vector3 { Vector3 { X: x, Y: y, Z: 0.0 } }

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match m {
        WM_NCHITTEST => LRESULT(-1), // not here
        WM_MOUSEACTIVATE => LRESULT(3), // no
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}

impl Pill {
    /// `seen`: tests and pictures for the readme; else screen capture leaves it out.
    pub fn new(screen: RECT, scale: f32, seen: bool, dark: Option<bool>) -> Result<Pill> {
        unsafe {
            let px = |d: f32| (d * scale).round();
            let dark = dark.unwrap_or(personal("SystemUsesLightTheme", 1) == 0);
            let solid = personal("EnableTransparency", 1) == 0;
            let win_w = px(MAX_WIDTH) as i32 & !1;
            let win_h = px(H + MARGIN * 2.0) as i32;
            let (x, y) = (screen.left + (screen.right - screen.left - win_w) / 2, screen.top + px(TOP - MARGIN) as i32);
            let style = WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = make(w!("VromptPill"), proc, style, WS_POPUP, RECT { left: x, top: y, right: x + win_w, bottom: y + win_h }, None)?;
            SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
            if !seen && SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).is_err() { log("pill: could not leave it out of the picture") }
            let on = windows::core::BOOL(1);
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as _, 4);

            let queue = CreateDispatcherQueueController(DispatcherQueueOptions { dwSize: size_of::<DispatcherQueueOptions>() as u32, threadType: DQTYPE_THREAD_CURRENT, apartmentType: DQTAT_COM_NONE })?;
            let comp = Compositor::new()?;
            let target = comp.cast::<ICompositorDesktopInterop>()?.CreateDesktopWindowTarget(hwnd, true)?;
            let mut d3d = None;
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut d3d), None, None)?;
            let d2d = D2D1CreateDevice(&d3d.unwrap().cast::<IDXGIDevice>()?, None)?;
            let graphics = comp.cast::<ICompositorInterop>()?.CreateGraphicsDevice(&d2d)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let font = |family: PCWSTR, weight, size: f32| -> Result<IDWriteTextFormat> {
                let f = write.CreateTextFormat(family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!(""))?;
                f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                Ok(f)
            };
            let fonts = [font(w!("Segoe UI Variable Text"), DWRITE_FONT_WEIGHT_NORMAL, 14.0)?, font(w!("Segoe UI Variable Text"), DWRITE_FONT_WEIGHT_SEMI_BOLD, 14.0)?, font(w!("Segoe Fluent Icons"), DWRITE_FONT_WEIGHT_NORMAL, 16.0)?];
            let pick = |d: u32, l: u32| argb(if dark { d } else { l });
            let red = pick(0xFFFF5F57, 0xFFD13438);
            use windows::UI::ViewManagement::{UIColorType, UISettings};
            let accent = UISettings::new()?.GetColorValue(if dark { UIColorType::AccentLight2 } else { UIColorType::AccentDark1 })?;
            let curve = |a: (f32, f32), b: (f32, f32)| -> Result<CompositionEasingFunction> { comp.CreateCubicBezierEasingFunction(v2(a.0, a.1), v2(b.0, b.1))?.cast() };
            let ease = [curve((0.1, 0.9), (0.2, 1.0))?, curve((0.7, 0.0), (1.0, 0.5))?, curve((0.45, 0.0), (0.55, 1.0))?];

            let root = comp.CreateContainerVisual()?;
            root.SetSize(v2(win_w as f32, win_h as f32))?;
            root.SetOpacity(0.0)?;
            target.SetRoot(&root)?;
            let p = comp.CreatePropertySet()?;
            p.InsertScalar(h!("W"), px(120.0))?;
            let mut me = Pill {
                hwnd, scale, graphics, write, fonts, p, ease, win_w, accent,
                recording: comp.CreateContainerVisual()?, status: comp.CreateContainerVisual()?, text_box: comp.CreateContainerVisual()?,
                time_v: comp.CreateSpriteVisual()?, text_v: comp.CreateSpriteVisual()?, status_v: comp.CreateSpriteVisual()?, warn_v: comp.CreateSpriteVisual()?,
                bars: vec![], ink: pick(0xFFFFFFFF, 0xE4000000), soft: pick(0xC8FFFFFF, 0x9E000000), caution: pick(0xFFFCE100, 0xFF9D5D00),
                width: 0, text_w: 0.0, drawn: 0.0, time_w: 0.0, time: String::new(), words: String::new(), warning: String::new(), jitter: 7, busy: false,
                root, comp, _queue: queue, _target: target,
            };
            me.build(dark, solid, red)?;
            me.set_time(0.0)?;
            me.resize(false)?;
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            me.raise();
            Ok(me)
        }
    }

    fn px(&self, d: f32) -> f32 { (d * self.scale).round() }

    fn build(&mut self, dark: bool, solid: bool, red: Color) -> Result<()> {
        let c = self.comp.clone();
        let (h, m, w) = (self.px(H), self.px(MARGIN), self.win_w);
        let full = v2(1.0, 1.0);
        let body_at = format!("Vector3(({w} - p.W) / 2, {m}, 0)");

        // shadow
        let shadow = c.CreateSpriteVisual()?;
        let side = h + m * 2.0;
        let nine = c.CreateNineGridBrush()?;
        let scale = self.scale;
        nine.SetSource(&self.paint(side + 2.0, side, true, |dc| unsafe {
            // Rings of falling strength: soft enough at this size and needs no effect.
            let (strength, steps, mut before) = (if dark { 0.34f32 } else { 0.20 }, m as i32, 0f32);
            for i in (1..=steps).rev() {
                let (i, k) = (i as f32, 1.0 - i as f32 / (steps + 1) as f32);
                let a = strength * k * k * k; // the darkness wanted here
                let b = dc.CreateSolidColorBrush(&colour(0.0, 0.0, 0.0, ((a - before) / (1.0 - before)).max(0.0)), None)?;
                before = a;
                let (o, r) = (m - i * 0.8, h / 2.0 + i * 0.8);
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect(o, o + 3.0 * scale * (1.0 - k * 0.5), h + 2.0 + i * 1.6, h + i * 1.6), radiusX: r, radiusY: r }, &b);
            }
            Ok(())
        })?)?;
        nine.SetInsetsWithValues(m + h / 2.0, 0.0, m + h / 2.0, 0.0)?;
        shadow.SetBrush(&nine)?;
        self.bind(&shadow.cast()?, h!("Size"), &format!("Vector2(p.W + {}, {side})", m * 2.0))?;
        self.bind(&shadow.cast()?, h!("Offset"), &format!("Vector3(({w} - p.W) / 2 - {m}, 0, 0)"))?;
        self.root.Children()?.InsertAtTop(&shadow)?;

        // body
        let body = c.CreateContainerVisual()?;
        self.bind(&body.cast()?, h!("Size"), &format!("Vector2(p.W, {h})"))?;
        self.bind(&body.cast()?, h!("Offset"), &body_at)?;
        let round = c.CreateRoundedRectangleGeometry()?;
        round.SetCornerRadius(v2(h / 2.0, h / 2.0))?;
        self.bind(&round.cast()?, h!("Size"), &format!("Vector2(p.W, {h})"))?;
        body.SetClip(&c.CreateGeometricClipWithGeometry(&round)?)?;
        self.root.Children()?.InsertAtTop(&body)?;
        if !solid {
            let glass = c.CreateSpriteVisual()?;
            glass.SetRelativeSizeAdjustment(full)?;
            glass.SetBrush(&c.CreateHostBackdropBrush()?)?;
            body.Children()?.InsertAtTop(&glass)?;
        }
        let tint = c.CreateSpriteVisual()?;
        tint.SetRelativeSizeAdjustment(full)?;
        let shade = match (dark, solid) { (true, true) => 0xFF2C2C2C, (true, false) => 0xC82C2C2C, (false, true) => 0xFFF9F9F9, (false, false) => 0xC8F6F6F6u32 };
        tint.SetBrush(&c.CreateColorBrushWithColor(argb(shade))?)?;
        body.Children()?.InsertAtTop(&tint)?;

        // hairline
        let line = c.CreateShapeVisual()?;
        let edge = c.CreateRoundedRectangleGeometry()?;
        let t = self.scale.floor().max(1.0);
        edge.SetCornerRadius(v2((h - t) / 2.0, (h - t) / 2.0))?;
        edge.SetOffset(v2(t / 2.0, t / 2.0))?;
        self.bind(&edge.cast()?, h!("Size"), &format!("Vector2(p.W - {t}, {})", h - t))?;
        let shape = c.CreateSpriteShapeWithGeometry(&edge)?;
        shape.SetStrokeThickness(t)?;
        shape.SetStrokeBrush(&c.CreateColorBrushWithColor(argb(if dark { 0x1FFFFFFF } else { 0x16000000 }))?)?;
        line.Shapes()?.Append(&shape)?;
        self.bind(&line.cast()?, h!("Size"), &format!("Vector2(p.W, {h})"))?;
        self.bind(&line.cast()?, h!("Offset"), &body_at)?;
        self.root.Children()?.InsertAtTop(&line)?;

        // recording: dot, time, voice, words
        self.recording.SetRelativeSizeAdjustment(full)?;
        body.Children()?.InsertAtTop(&self.recording)?;
        let odd = |x: f32| (x as i32 | 1) as f32;
        let (d, halo) = (odd(self.px(9.0)), odd(self.px(19.0)));
        let dot = c.CreateContainerVisual()?;
        dot.SetSize(v2(halo, halo))?;
        dot.SetOffset(v3(self.px(18.0) + d / 2.0 - halo / 2.0, (h - halo) / 2.0))?;
        let glow = self.round(halo, Color { A: if dark { 70 } else { 56 }, ..red })?;
        glow.SetCenterPoint(v3(halo / 2.0, halo / 2.0))?;
        let core = self.round(d, red)?;
        core.SetOffset(v3((halo - d) / 2.0, (halo - d) / 2.0))?;
        dot.Children()?.InsertAtTop(&glow)?;
        dot.Children()?.InsertAtTop(&core)?;
        let both = &self.ease[2];
        let one = |s: f32| Vector3 { X: s, Y: s, Z: 1.0 };
        let s = c.CreateVector3KeyFrameAnimation()?;
        s.InsertKeyFrame(0.0, one(0.6))?;
        s.InsertKeyFrameWithEasingFunction(0.5, one(1.0), both)?;
        s.InsertKeyFrameWithEasingFunction(1.0, one(0.6), both)?;
        s.SetDuration(ms(2400))?;
        s.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
        glow.StartAnimation(h!("Scale"), &s)?;
        let o = c.CreateScalarKeyFrameAnimation()?;
        o.InsertKeyFrame(0.0, 1.0)?;
        o.InsertKeyFrameWithEasingFunction(0.5, 0.72, both)?;
        o.InsertKeyFrameWithEasingFunction(1.0, 1.0, both)?;
        o.SetDuration(ms(2400))?;
        o.SetIterationBehavior(AnimationIterationBehavior::Forever)?;
        core.StartAnimation(h!("Opacity"), &o)?;
        self.recording.Children()?.InsertAtTop(&dot)?;
        self.recording.Children()?.InsertAtTop(&self.time_v)?;
        let (bw, bh, accent) = (self.px(3.0).max(2.0), self.px(16.0), self.accent);
        for _ in 0..4 {
            let b = c.CreateSpriteVisual()?;
            b.SetSize(v2(bw, bh))?;
            b.SetBrush(&self.paint(bw, bh, true, |dc| unsafe {
                dc.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect(0.0, 0.0, bw, bh), radiusX: bw / 2.0, radiusY: bw / 2.0 }, &dc.CreateSolidColorBrush(&d2(accent), None)?);
                Ok(())
            })?)?;
            b.SetCenterPoint(v3(bw / 2.0, bh / 2.0))?;
            b.SetScale(Vector3 { X: 1.0, Y: 0.2, Z: 1.0 })?;
            self.recording.Children()?.InsertAtTop(&b)?;
            self.bars.push(b);
        }
        let room = v2(self.px(MAX_TEXT), h);
        self.text_box.SetSize(room)?;
        self.text_box.SetClip(&c.CreateInsetClip()?)?;
        self.warn_v.SetOpacity(0.0)?;
        for v in [&self.text_v, &self.warn_v] { v.SetSize(room)?; self.text_box.Children()?.InsertAtTop(v)? }
        self.recording.Children()?.InsertAtTop(&self.text_box)?;

        // instead of it: a sign and a few words
        self.status.SetRelativeSizeAdjustment(full)?;
        self.status.SetOpacity(0.0)?;
        self.status_v.SetSize(room)?;
        self.status.Children()?.InsertAtTop(&self.status_v)?;
        body.Children()?.InsertAtTop(&self.status)
    }

    // ---------------------------------------------------------------- what it can show

    pub fn appear(&self) -> Result<()> {
        self.fade(&self.root.cast()?, 1.0, 180, 0)?;
        self.slide(&self.root.cast()?, h!("Offset.Y"), Some(-self.px(10.0)), 0.0, 200, 0)
    }
    pub fn vanish(&self) -> Result<()> {
        self.fade(&self.root.cast()?, 0.0, 160, 1)?;
        self.slide(&self.root.cast()?, h!("Offset.Y"), None, -self.px(8.0), 160, 1)
    }
    /// Stay above whatever came up in the meantime.
    pub fn raise(&self) { let _ = unsafe { SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE) }; }

    pub fn set_time(&mut self, seconds: f64) -> Result<()> {
        let s = clock(seconds);
        if s == self.time { return Ok(()) }
        let grew = s.len() != self.time.len();
        let (l, wide) = self.layout(&s, 1)?;
        self.time = s;
        if grew { self.time_w = wide.ceil() }
        let (w, h, ink) = (self.px(self.time_w + 2.0), self.px(H), self.ink);
        self.time_v.SetSize(v2(w, h))?;
        self.time_v.SetBrush(&self.paint(w, h, false, |dc| text(dc, &l, 0.0, ink))?)?;
        if grew { self.resize(true)? }
        Ok(())
    }

    pub fn set_level(&mut self, v: f32) -> Result<()> {
        for (i, b) in self.bars.iter().enumerate() {
            self.jitter = self.jitter.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let shape = if i == 1 || i == 2 { 1.0 } else { 0.62 };
            let to = (0.2 + v * shape * (0.8 + 0.4 * (self.jitter >> 16) as f32 / 65536.0)).clamp(0.2, 1.0);
            self.slide(&b.cast()?, h!("Scale.Y"), None, to, 90, 2)?;
        }
        Ok(())
    }

    pub fn set_words(&mut self, s: &str) -> Result<()> {
        if s == self.words { return Ok(()) }
        self.words = s.into();
        if self.warning.is_empty() { self.draw_words() } else { Ok(()) }
    }

    /// A few words in place of what was said: no microphone, "Marked". Empty takes them away.
    pub fn warn(&mut self, s: &str, good: bool) -> Result<()> {
        if s == self.warning { return Ok(()) }
        self.warning = s.into();
        let on = !s.is_empty();
        if on {
            let (l, w) = self.layout(s, 0)?;
            let c = if good { self.accent } else { self.caution };
            self.warn_v.SetBrush(&self.paint(self.px(MAX_TEXT), self.px(H), false, |dc| text(dc, &l, 0.0, c))?)?;
            self.text_w = self.text_w.max(w.ceil() + 1.0);
            self.resize(true)?;
        } else { self.draw_words()? }
        self.fade(&self.warn_v.cast()?, on as i32 as f32, 150, 0)?;
        self.fade(&self.text_v.cast()?, !on as i32 as f32, 150, 0)?;
        for b in &self.bars { self.fade(&b.cast()?, if on && !good { 0.35 } else { 1.0 }, 150, 0)? }
        Ok(())
    }

    fn draw_words(&mut self) -> Result<()> {
        if self.words.is_empty() { return Ok(()) }
        let (l, w) = self.layout(&self.words, 0)?;
        let over = w > MAX_TEXT;
        let want = MAX_TEXT.min(w.ceil() + 1.0);
        if want > self.text_w { self.text_w = want; self.resize(true)? }
        let soft = self.soft;
        self.text_v.SetBrush(&self.paint(self.px(MAX_TEXT), self.px(H), false, |dc| unsafe {
            if !over { return text(dc, &l, 0.0, soft) }
            // The oldest words melt away on the left.
            let stops = dc.CreateGradientStopCollection(&[D2D1_GRADIENT_STOP { position: 0.0, color: colour(0.0, 0.0, 0.0, 0.0) }, D2D1_GRADIENT_STOP { position: 1.0, color: colour(0.0, 0.0, 0.0, 1.0) }], D2D1_COLOR_SPACE_SRGB, D2D1_COLOR_SPACE_SRGB, D2D1_BUFFER_PRECISION_8BPC_UNORM, D2D1_EXTEND_MODE_CLAMP, D2D1_COLOR_INTERPOLATION_MODE_PREMULTIPLIED)?;
            let fade = dc.CreateLinearGradientBrush(&D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: v2(0.0, 0.0), endPoint: v2(48.0, 0.0) }, None, &stops)?;
            let p = D2D1_LAYER_PARAMETERS1 { contentBounds: rect(-1e6, -1e6, 2e6, 2e6), maskTransform: Matrix3x2::identity(), opacity: 1.0, opacityBrush: std::mem::ManuallyDrop::new(Some(fade.cast()?)), ..Default::default() };
            dc.PushLayer(&p, None);
            let r = text(dc, &l, MAX_TEXT - w, soft);
            dc.PopLayer();
            std::mem::ManuallyDrop::into_inner(p.opacityBrush);
            r
        })?)?;
        // New words slide in instead of jumping.
        let moved = if over { (w - self.drawn.max(MAX_TEXT)).min(160.0) } else { 0.0 };
        self.drawn = w;
        if moved > 1.0 { self.slide(&self.text_v.cast()?, h!("Offset.X"), Some(self.px(moved)), 0.0, 200, 0)? }
        Ok(())
    }

    /// "Saving…", "Paused", "Copied, press Ctrl+V", or what went wrong.
    pub fn status(&mut self, glyph: &str, s: &str, sign: Sign) -> Result<()> {
        let (l, w) = self.layout(s, 1)?;
        let (icon, _) = self.layout(glyph, 2)?;
        let x = if glyph.is_empty() { 0.0 } else { 26.0 };
        let (c, ink) = (match sign { Sign::Good => self.accent, Sign::Bad => self.caution, Sign::Plain => self.soft }, self.ink);
        self.status_v.SetBrush(&self.paint(self.px(MAX_TEXT), self.px(H), false, |dc| {
            if x > 0.0 { text(dc, &icon, 0.0, c)? }
            text(dc, &l, x, ink)
        })?)?;
        self.status_v.SetOffset(v3(self.px(18.0), 0.0))?;
        self.busy = true;
        self.set_width(18.0 + x + w + 20.0, true)?;
        self.fade(&self.recording.cast()?, 0.0, 110, 0)?;
        self.fade(&self.status.cast()?, 1.0, 180, 0)
    }
    /// Back from a status to the running recording.
    pub fn go_on(&mut self) -> Result<()> {
        self.busy = false;
        self.fade(&self.status.cast()?, 0.0, 110, 0)?;
        self.fade(&self.recording.cast()?, 1.0, 180, 0)?;
        self.resize(true)
    }

    fn resize(&mut self, animate: bool) -> Result<()> {
        let mut x = 18.0 + 9.0 + 10.0;
        self.time_v.SetOffset(v3(self.px(x), 0.0))?;
        x += self.time_w + 12.0;
        for (i, b) in self.bars.iter().enumerate() {
            b.SetOffset(v3(self.px(x) + i as f32 * (self.px(3.0).max(2.0) + self.px(2.0).max(1.0)), (self.px(H) - self.px(16.0)) / 2.0))?;
        }
        x += 4.0 * 3.0 + 3.0 * 2.0;
        self.text_box.SetOffset(v3(self.px(x + 12.0), 0.0))?;
        if self.busy { return Ok(()) }
        self.set_width(if self.text_w > 0.0 { x + 12.0 + self.text_w + 20.0 } else { x + 18.0 }, animate)
    }

    fn set_width(&mut self, dip: f32, animate: bool) -> Result<()> {
        let w = ((self.px(dip) as i32 + 1) & !1).min((self.win_w - self.px(MARGIN) as i32 * 2) & !1);
        if w == self.width { return Ok(()) }
        self.width = w;
        if !animate { return self.p.InsertScalar(h!("W"), w as f32) }
        let a = self.comp.CreateScalarKeyFrameAnimation()?;
        a.InsertKeyFrameWithEasingFunction(1.0, w as f32, &self.ease[0])?;
        a.SetDuration(ms(200))?;
        self.p.StartAnimation(h!("W"), &a)
    }

    // ---------------------------------------------------------------- pieces

    fn slide(&self, v: &Visual, what: &HSTRING, from: Option<f32>, to: f32, time: i64, ease: usize) -> Result<()> {
        let a = self.comp.CreateScalarKeyFrameAnimation()?;
        if let Some(f) = from { a.InsertKeyFrame(0.0, f)? }
        a.InsertKeyFrameWithEasingFunction(1.0, to, &self.ease[ease])?;
        a.SetDuration(ms(time))?;
        v.StartAnimation(what, &a)
    }
    fn fade(&self, v: &Visual, to: f32, time: i64, ease: usize) -> Result<()> { self.slide(v, h!("Opacity"), None, to, time, ease) }

    fn round(&self, size: f32, c: Color) -> Result<SpriteVisual> {
        let v = self.comp.CreateSpriteVisual()?;
        v.SetSize(v2(size, size))?;
        v.SetBrush(&self.paint(size, size, true, |dc| unsafe {
            dc.FillEllipse(&D2D1_ELLIPSE { point: v2(size / 2.0, size / 2.0), radiusX: size / 2.0, radiusY: size / 2.0 }, &dc.CreateSolidColorBrush(&d2(c), None)?);
            Ok(())
        })?)?;
        Ok(v)
    }

    fn bind(&self, o: &CompositionObject, what: &HSTRING, expression: &str) -> Result<()> {
        let e = self.comp.CreateExpressionAnimationWithExpression(&HSTRING::from(expression))?;
        e.SetReferenceParameter(h!("p"), &self.p)?;
        o.StartAnimation(what, &e)
    }

    /// The text ready to draw, and its width.
    fn layout(&self, s: &str, font: usize) -> Result<(IDWriteTextLayout, f32)> {
        unsafe {
            let s: Vec<u16> = s.encode_utf16().collect();
            let l = self.write.CreateTextLayout(&s, &self.fonts[font], 4000.0, H)?;
            if font == 1 {
                let t = self.write.CreateTypography()?;
                t.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 })?;
                l.SetTypography(&t, DWRITE_TEXT_RANGE { startPosition: 0, length: s.len() as u32 })?;
            }
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            Ok((l, m.widthIncludingTrailingWhitespace))
        }
    }

    /// Draws into a composition surface: in dips, unless `raw` asks for real pixels.
    fn paint(&self, w: f32, h: f32, raw: bool, draw: impl FnOnce(&ID2D1DeviceContext) -> Result<()>) -> Result<CompositionSurfaceBrush> {
        unsafe {
            let s = self.graphics.CreateDrawingSurface(Size { Width: w, Height: h }, DirectXPixelFormat::B8G8R8A8UIntNormalized, DirectXAlphaMode::Premultiplied)?;
            let i: ICompositionDrawingSurfaceInterop = s.cast()?;
            let mut o = POINT::default();
            let dc: ID2D1DeviceContext = i.BeginDraw(None, &mut o)?;
            dc.SetDpi(96.0, 96.0);
            dc.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            dc.SetTransform(&Matrix3x2::identity());
            dc.Clear(Some(&colour(0.0, 0.0, 0.0, 0.0)));
            let k = if raw { 1.0 } else { self.scale };
            dc.SetTransform(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: o.x as f32, M32: o.y as f32 });
            let r = draw(&dc);
            i.EndDraw()?;
            r?;
            let b = self.comp.CreateSurfaceBrushWithSurface(&s)?;
            b.SetStretch(CompositionStretch::Fill)?;
            Ok(b)
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Sign { Plain, Good, Bad }

fn text(dc: &ID2D1DeviceContext, l: &IDWriteTextLayout, x: f32, c: Color) -> Result<()> {
    unsafe {
        dc.DrawTextLayout(v2(x, -0.5), l, &dc.CreateSolidColorBrush(&d2(c), None)?, D2D1_DRAW_TEXT_OPTIONS_NONE);
        Ok(())
    }
}
