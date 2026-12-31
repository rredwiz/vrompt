//! One recording. The picture comes from the screen or from one window, stays on the graphics card, and goes into its encoder.
//! A picture that did not change is not sent again: the last one simply stays, which costs neither work nor bytes.
use super::audio::Source;
use super::encode::{File, Pictures, Sounds, Wish};
use super::now;
use super::paint::{Pointer, Stamp, canvas, colour, rect};
use crate::mp4::{Codec, Writer};
use crate::settings::log;
use crate::sound::{self, Thinner, Track};
use crate::still::{Image, Keeper};
use crate::time::Clock;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::time::{Duration, Instant};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::*;
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::WinRT::Direct3D11::*;
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
use windows::core::{IInspectable, Interface, Result, w};

pub struct Plan {
    pub file: PathBuf,
    pub monitor: isize,
    /// Only this window.
    pub window: Option<isize>,
    pub computer_sound: bool,
    pub microphone: Option<String>,
    pub codec: Codec,
    pub fps: u32,
    /// Tests: this instead of the microphone.
    pub voice: Option<Vec<i16>>,
    /// Tests: a made-up picture, the screen is never opened.
    pub made: bool,
}

pub enum Want {
    /// Into this file.
    Still(PathBuf),
    /// The bare picture, for drawing on it.
    Raw(mpsc::Sender<Image>),
}

#[derive(Default)]
pub struct State {
    pub frames: AtomicU32,
    pub late: AtomicU32,
    /// 1000 is full.
    pub level: AtomicU32,
    pub loudest: AtomicU32,
    pub encoder: Mutex<String>,
    pub failure: Mutex<Option<String>>,
    pub window_gone: AtomicBool,
    /// Counts the pictures that differed, so a still is only taken when there is something new.
    pub changes: AtomicU32,
    wants: Mutex<Vec<Want>>,
    /// While this is set it is the picture, whatever the screen shows.
    frozen: Mutex<(Option<Arc<Image>>, bool)>,
    begun: (Mutex<bool>, Condvar),
    stop_at: AtomicI64,
}

impl State {
    fn begin(&self) {
        *self.begun.0.lock().unwrap() = true;
        self.begun.1.notify_all();
    }
    fn fail(&self, what: &str, e: impl std::fmt::Display) {
        log(&format!("{what}: {e}"));
        self.failure.lock().unwrap().get_or_insert(format!("{what}: {e}"));
        self.stop_at.fetch_min(now(), SeqCst);
        self.begin();
    }
}

pub struct Recorder {
    pub state: Arc<State>,
    pub clock: Arc<Clock>,
    mic: Source,
    computer: Option<Source>,
    video: Option<std::thread::JoinHandle<()>>,
    sound: Option<std::thread::JoinHandle<()>>,
    file: File,
}

impl Recorder {
    /// `hear` gets the voice, 16 kHz mono float32.
    pub fn start(plan: Plan, hear: impl Fn(Vec<f32>) + Send + 'static) -> std::result::Result<Recorder, String> {
        // The clock begins with the key: what is said while the encoder opens belongs to the recording too.
        let born = now();
        let state = Arc::new(State { stop_at: AtomicI64::new(i64::MAX), ..Default::default() });
        let clock = Arc::new(Clock::new(born));
        let (mic_track, computer_track) = (Arc::new(Track::default()), Arc::new(Track::default()));
        // Microphone first: opening it takes longest and the first word should not be lost.
        let mic = match &plan.voice {
            Some(v) => Source::wav(mic_track.clone(), born, v.clone()),
            None => Source::device(mic_track.clone(), born, false, plan.microphone.clone()),
        };
        let computer = plan.computer_sound.then(|| Source::device(computer_track.clone(), born, true, None));
        let file: File = Arc::default();
        let (s, c, f) = (state.clone(), clock.clone(), file.clone());
        let video = std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
            if let Err(e) = MFStartup(MF_VERSION, MFSTARTUP_LITE).and_then(|_| picture(&plan, &s, &c, &f)) { s.fail("picture", e) }
        });
        {
            let g = state.begun.0.lock().unwrap();
            let _ = state.begun.1.wait_timeout_while(g, Duration::from_secs(8), |b| !*b).unwrap();
        }
        if let Some(e) = state.failure.lock().unwrap().clone() { return Err(e) }
        if file.lock().unwrap().is_none() { return Err("the screen did not start".into()) }
        let (s, c, f) = (state.clone(), clock.clone(), file.clone());
        let sound = std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_ABOVE_NORMAL);
            if let Err(e) = sounds(&s, &c, f, &mic_track, &computer_track, hear) { s.fail("sound", e) }
        });
        Ok(Recorder { state, clock, mic, computer, video: Some(video), sound: Some(sound), file })
    }

    pub fn mic_alive(&self) -> bool { self.mic.alive() }
    pub fn failed(&self) -> Option<String> { self.state.failure.lock().unwrap().clone() }
    pub fn seconds(&self) -> f64 { self.clock.at(now().min(self.state.stop_at.load(SeqCst))) as f64 / 1e7 }
    pub fn want(&self, w: Want) { self.state.wants.lock().unwrap().push(w) }
    pub fn freeze(&self, i: Option<Arc<Image>>) { *self.state.frozen.lock().unwrap() = (i, true) }

    /// Ends the recording and closes the file. Returns its length.
    pub fn stop(&mut self) -> std::result::Result<f64, String> {
        self.state.stop_at.fetch_min(now(), SeqCst);
        let length = self.seconds();
        for t in [self.video.take(), self.sound.take()].into_iter().flatten() { let _ = t.join(); }
        self.computer.take();
        if let Some(f) = self.file.lock().unwrap().take() { f.finish((length * crate::mp4::VIDEO as f64) as u64).map_err(|e| e.to_string())? }
        if self.state.frames.load(SeqCst) == 0 { return Err(self.failed().unwrap_or("no picture".into())) }
        Ok(length)
    }
}

// ---------------------------------------------------------------- where the picture comes from

enum Eye {
    Screen { output: IDXGIOutput1, dup: Option<IDXGIOutputDuplication> },
    Window { pool: Direct3D11CaptureFramePool, session: GraphicsCaptureSession, device: IDirect3DDevice, size: windows::Graphics::SizeInt32 },
    Made { page: ID3D11Texture2D, d2d: ID2D1DeviceContext, brush: ID2D1SolidColorBrush, font: IDWriteTextFormat, step: i64 },
}

struct Stage<'a> { device: &'a ID3D11Device, ctx: &'a ID3D11DeviceContext }

impl Stage<'_> {
    unsafe fn texture(&self, w: u32, h: u32, read: bool) -> Result<ID3D11Texture2D> {
        unsafe {
            let mut d = D3D11_TEXTURE2D_DESC { Width: w, Height: h, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, ..Default::default() };
            if read { d.Usage = D3D11_USAGE_STAGING; d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32 } else { d.BindFlags = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32 }
            let mut t = None;
            self.device.CreateTexture2D(&d, None, Some(&mut t))?;
            Ok(t.unwrap())
        }
    }
}

fn part(w: u32, h: u32) -> D3D11_BOX { D3D11_BOX { left: 0, top: 0, front: 0, right: w, bottom: h, back: 1 } }

unsafe fn find_output(monitor: isize) -> Result<(IDXGIAdapter1, IDXGIOutput1, RECT)> {
    unsafe {
        let f: IDXGIFactory1 = CreateDXGIFactory1()?;
        for a in (0..).map_while(|i| f.EnumAdapters1(i).ok()) {
            for o in (0..).map_while(|i| a.EnumOutputs(i).ok()) {
                let d = o.GetDesc()?;
                if d.Monitor.0 as isize == monitor { return Ok((a, o.cast()?, d.DesktopCoordinates)) }
            }
        }
        Err(windows::core::Error::new(E_FAIL, "screen not found"))
    }
}

impl Eye {
    unsafe fn window(hwnd: HWND, device: &ID3D11Device, state: &Arc<State>) -> Result<(Eye, u32, u32)> {
        unsafe {
            let d: IDirect3DDevice = CreateDirect3D11DeviceFromDXGIDevice(&device.cast::<IDXGIDevice>()?)?.cast()?;
            let item: GraphicsCaptureItem = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?.CreateForWindow(hwnd)?;
            let size = item.Size()?;
            let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, size)?;
            let session = pool.CreateCaptureSession(&item)?;
            let _ = session.SetIsBorderRequired(false); // Windows 11; Windows 10 shows a yellow edge
            let s = state.clone();
            item.Closed(&TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| { s.window_gone.store(true, SeqCst); Ok(()) }))?;
            session.StartCapture()?;
            Ok((Eye::Window { pool, session, device: d, size }, size.Width.max(2) as u32, size.Height.max(2) as u32))
        }
    }

    unsafe fn made(s: &Stage, w: u32, h: u32) -> Result<Eye> {
        unsafe {
            let page = s.texture(w, h, false)?;
            let d2d = canvas(s.device, &page)?;
            let f: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            Ok(Eye::Made { brush: d2d.CreateSolidColorBrush(&colour(0.8, 0.85, 0.9, 1.0), None)?, font: f.CreateTextFormat(w!("Consolas"), None, DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, 17.0, w!(""))?, d2d, page, step: -1 })
        }
    }

    /// Puts the newest picture on `desk`; true if there was one, and the size of what is on it now.
    unsafe fn look(&mut self, s: &Stage, desk: &ID3D11Texture2D, seen: bool, wait_ms: u32, at: i64, size_now: &mut (u32, u32)) -> Result<bool> {
        unsafe {
            match self {
                Eye::Screen { output, dup } => {
                    if dup.is_none() {
                        // Not possible while Windows asks for the password, or in the moment a game changes the screen.
                        *dup = output.DuplicateOutput(s.device).ok();
                        if dup.is_none() { std::thread::sleep(Duration::from_millis(20)); return Ok(false) }
                    }
                    let d = dup.as_ref().unwrap();
                    let mut got = false;
                    let mut timeout = if seen { wait_ms } else { 200 };
                    // Always release immediately after CopyResource so DXGI is never held locked across the frame sleep,
                    // and drain any pointer-only updates (LastPresentTime == 0) so they never cost a 60 fps tick.
                    for _ in 0..8 {
                        let (mut info, mut res) = (DXGI_OUTDUPL_FRAME_INFO::default(), None);
                        match d.AcquireNextFrame(timeout, &mut info, &mut res) {
                            Ok(()) => {
                                if info.LastPresentTime != 0 || !seen {
                                    if let Some(r) = res {
                                        s.ctx.CopyResource(desk, &r.cast::<ID3D11Texture2D>()?);
                                        got = true;
                                    }
                                }
                                let _ = d.ReleaseFrame();
                                timeout = 0;
                            }
                            Err(e) => {
                                if e.code() != DXGI_ERROR_WAIT_TIMEOUT { *dup = None } // open again
                                break;
                            }
                        }
                    }
                    Ok(got)
                }
                Eye::Window { pool, device, size, .. } => {
                    let mut got = None;
                    while let Ok(f) = pool.TryGetNextFrame() { got = Some(f) }
                    let Some(f) = got else { return Ok(false) };
                    let c = f.ContentSize()?;
                    let t: ID3D11Texture2D = f.Surface()?.cast::<IDirect3DDxgiInterfaceAccess>()?.GetInterface()?;
                    let mut d = D3D11_TEXTURE2D_DESC::default();
                    desk.GetDesc(&mut d);
                    let (w, h) = (size.Width.min(c.Width).clamp(2, d.Width as i32) as u32, size.Height.min(c.Height).clamp(2, d.Height as i32) as u32);
                    s.ctx.CopySubresourceRegion(desk, 0, 0, 0, 0, &t, 0, Some(&part(w, h)));
                    *size_now = (w, h);
                    if (c.Width, c.Height) != (size.Width, size.Height) && c.Width > 0 && c.Height > 0 {
                        *size = c;
                        pool.Recreate(&*device, DirectXPixelFormat::B8G8R8A8UIntNormalized, 2, c)?;
                    }
                    Ok(true)
                }
                Eye::Made { page, d2d, brush, font, step } => {
                    // A page of code that scrolls for three seconds, stands still for three, and so on.
                    let ms = at / 10_000;
                    let now = ms / 6000 * 90 + (ms % 6000).min(3000) * 30 / 1000;
                    if now == *step { return Ok(false) }
                    *step = now;
                    d2d.BeginDraw();
                    d2d.Clear(Some(&colour(0.08, 0.09, 0.12, 1.0)));
                    for i in 0..70i64 {
                        let n = i + now / 6;
                        let text: Vec<u16> = format!("{n:5}  {}let value_{} = compute({}, \"{}\"); // {}", "    ".repeat((n * 7 % 4) as usize), n * 31 % 97, n * n % 1000, ["menu", "water", "shadow", "door"][(n % 4) as usize], n * 7919 % 100_003).encode_utf16().collect();
                        let c = [(0.8, 0.85, 0.9), (0.5, 0.8, 0.6), (0.9, 0.7, 0.4), (0.6, 0.7, 1.0)][(n % 4) as usize];
                        brush.SetColor(&colour(c.0, c.1, c.2, 1.0));
                        d2d.DrawText(&text, &*font, &rect(30.0, i as f32 * 22.0 - (now % 6) as f32 * 3.6, 1600.0, 22.0), &*brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
                    }
                    d2d.EndDraw(None, None)?;
                    s.ctx.CopyResource(desk, &*page);
                    Ok(true)
                }
            }
        }
    }
}

unsafe fn picture(plan: &Plan, state: &Arc<State>, clock: &Clock, file: &File) -> Result<()> {
    unsafe {
        let (adapter, output, area) = find_output(plan.monitor)?;
        let (sw, sh) = ((area.right - area.left) as u32, (area.bottom - area.top) as u32);
        let rotation = output.GetDesc()?.Rotation;
        let turned = matches!(rotation, DXGI_MODE_ROTATION_ROTATE90 | DXGI_MODE_ROTATION_ROTATE270);
        let upright = matches!(rotation, DXGI_MODE_ROTATION_IDENTITY | DXGI_MODE_ROTATION_UNSPECIFIED);
        let (mut device, mut ctx) = (None, None);
        D3D11CreateDevice(&adapter, D3D_DRIVER_TYPE_UNKNOWN, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT, Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]), D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut ctx))?;
        let (device, ctx) = (device.unwrap(), ctx.unwrap());
        let _ = device.cast::<ID3D11Multithread>()?.SetMultithreadProtected(true);
        let s = Stage { device: &device, ctx: &ctx };

        // What the picture is drawn on, and how much of it is used now.
        let (mut eye, mut used) = match plan.window {
            Some(h) if !plan.made => { let (e, w, h) = Eye::window(HWND(h as _), &device, state)?; (Some(e), (w, h)) }
            _ => (None, if turned { (sh, sw) } else { (sw, sh) }),
        };
        let whole = (used.0.max(sw).max(if turned { sh } else { 0 }), used.1.max(sh).max(if turned { sw } else { 0 }));
        let whole = if eye.is_none() { used } else { whole };
        let desk = s.texture(whole.0, whole.1, false)?;
        let work = s.texture(whole.0, whole.1, false)?;
        // The live picture waits here while the shown one is frozen.
        let behind = s.texture(whole.0, whole.1, false)?;
        let mut eye = match eye.take() {
            Some(e) => e,
            None if plan.made => Eye::made(&s, whole.0, whole.1)?,
            None => Eye::Screen { output, dup: None },
        };
        let shown = if turned && plan.window.is_none() { (used.1, used.0) } else { used };
        let shrink = (1440.0 / shown.1 as f64).min(4096.0 / shown.0 as f64).min(1.0);
        let (w, h) = (((shown.0 as f64 * shrink) as u32 & !1).max(128), ((shown.1 as f64 * shrink) as u32 & !1).max(128));

        // To the colours of video, on the graphics card.
        let vdev: ID3D11VideoDevice = device.cast()?;
        let vctx: ID3D11VideoContext1 = ctx.cast()?;
        let one = DXGI_RATIONAL { Numerator: plan.fps, Denominator: 1 };
        let content = D3D11_VIDEO_PROCESSOR_CONTENT_DESC { InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE, InputFrameRate: one, InputWidth: whole.0, InputHeight: whole.1, OutputFrameRate: one, OutputWidth: w, OutputHeight: h, Usage: D3D11_VIDEO_USAGE_PLAYBACK_NORMAL };
        let en = vdev.CreateVideoProcessorEnumerator(&content)?;
        let vp = vdev.CreateVideoProcessor(&en, 0)?;
        vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
        vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false);
        vctx.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
        vctx.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
        if !upright && plan.window.is_none() { vctx.VideoProcessorSetStreamRotation(&vp, 0, true, D3D11_VIDEO_PROCESSOR_ROTATION(rotation.0 - 1)) }
        let input = |t: &ID3D11Texture2D| -> Result<ID3D11VideoProcessorInputView> {
            let mut v = None;
            let d = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC { ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D, ..Default::default() };
            vdev.CreateVideoProcessorInputView(t, &en, &d, Some(&mut v))?;
            Ok(v.unwrap())
        };
        let (desk_in, work_in) = (input(&desk)?, input(&work)?);
        // The window may change its size: it is fitted into the picture as it was at the start.
        let fit = |used: (u32, u32)| {
            vctx.VideoProcessorSetStreamSourceRect(&vp, 0, true, Some(&RECT { left: 0, top: 0, right: used.0 as i32, bottom: used.1 as i32 }));
            let k = (w as f64 / used.0 as f64).min(h as f64 / used.1 as f64);
            let (fw, fh) = ((used.0 as f64 * k).round() as i32, (used.1 as f64 * k).round() as i32);
            let (x, y) = ((w as i32 - fw) / 2, (h as i32 - fh) / 2);
            vctx.VideoProcessorSetStreamDestRect(&vp, 0, true, Some(&RECT { left: x, top: y, right: x + fw, bottom: y + fh }));
        };
        if plan.window.is_some() { fit(used) }

        // A screen that stands on its side is recorded turned; pointer and time would lie on their side there.
        let own = upright || plan.window.is_some();
        let mut pointer = Pointer::new(&device, &work)?;
        let mut stamp = if own { Some(Stamp::new(&device, &ctx, &desk, used.0, used.1)?) } else { None };
        *file.lock().unwrap() = Some(Writer::create(&plan.file, plan.codec, w, h)?);
        let mut wish = Wish { w, h, fps: plan.fps, codec: plan.codec, hardware: std::env::var_os("VROMPT_PROCESSOR").is_none() };
        let enc = match Pictures::open(&device, &ctx, file.clone(), &wish) {
            Err(e) if wish.hardware && wish.codec == Codec::Hevc => {
                log(&format!("hardware HEVC unavailable ({e}), trying hardware H.264"));
                *file.lock().unwrap() = None;
                let _ = std::fs::remove_file(&plan.file);
                *file.lock().unwrap() = Some(Writer::create(&plan.file, Codec::H264, w, h)?);
                wish.codec = Codec::H264;
                match Pictures::open(&device, &ctx, file.clone(), &wish) {
                    Ok(enc) => enc,
                    Err(e2) => {
                        log(&format!("hardware H.264 unavailable ({e2}), using software H.264"));
                        wish.hardware = false;
                        Pictures::open(&device, &ctx, file.clone(), &wish)?
                    }
                }
            }
            Err(e) if wish.hardware => {
                log(&format!("the graphics card can't encode this ({e}), the processor does it"));
                *file.lock().unwrap() = None;
                let _ = std::fs::remove_file(&plan.file);
                *file.lock().unwrap() = Some(Writer::create(&plan.file, Codec::H264, w, h)?);
                (wish.codec, wish.hardware) = (Codec::H264, false);
                Pictures::open(&device, &ctx, file.clone(), &wish)?
            }
            r => r?,
        };
        *state.encoder.lock().unwrap() = format!("{} {w}x{h} {:?}", enc.name, enc.codec);

        let timer = CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS.0)?;
        let keeper = Keeper::new();
        let mut waiting: Option<(ID3D11Texture2D, (u32, u32), Want)> = None;
        let opening = Instant::now();
        let (mut seen, mut changed, mut index, mut full_at, mut frozen) = (false, false, -1i64, -1i64, false);
        let fps = plan.fps as i64;
        let frame_at = |k: i64| (k * 10_000_000 + fps / 2) / fps;
        let mut views: Vec<(isize, u32, ID3D11VideoProcessorOutputView)> = Vec::new();
        loop {
            let t = now();
            if t >= state.stop_at.load(SeqCst) { break }
            if clock.paused() { std::thread::sleep(Duration::from_millis(20)); continue }
            let at = if seen { clock.at(t) } else { 0 };
            let was = used;
            let live = if frozen { &behind } else { &desk };
            // Allow up to 4 ms for monitor VSync to land on our 60 Hz tick so we never drop to 30 fps from phase jitter.
            let wait_ms = if seen && !changed && !frozen && at * fps / 10_000_000 > index { 4 } else { 0 };
            let fresh = eye.look(&s, live, seen, wait_ms, at, &mut used)?;
            if used != was {
                fit(used);
                if own { stamp = Some(Stamp::new(&device, &ctx, &desk, used.0, used.1)?) }
            }
            if fresh { if !seen { seen = true; state.begin() } if !frozen { changed = true } }
            if !seen {
                if opening.elapsed() > Duration::from_secs(4) { return Err(windows::core::Error::new(E_FAIL, "the screen gave no picture")) }
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            {
                let mut f = state.frozen.lock().unwrap();
                if std::mem::take(&mut f.1) {
                    if let Some(i) = &f.0 {
                        if !frozen { if let Some(s) = &stamp { s.wipe() } ctx.CopyResource(&behind, &desk) }
                        let (iw, ih) = ((i.w as u32).min(whole.0), (i.h as u32).min(whole.1));
                        ctx.UpdateSubresource(&desk, 0, Some(&part(iw, ih)), i.data.as_ptr().cast(), i.w as u32 * 4, 0);
                        frozen = true;
                    } else if frozen {
                        ctx.CopyResource(&desk, &behind);
                        frozen = false;
                    }
                    changed = true;
                }
            }
            let i = at * fps / 10_000_000;
            if i > index {
                if index > 0 && i > index + 1 { state.late.fetch_add((i - index - 1) as u32, SeqCst); }
                let moved = plan.window.is_none() && !plan.made && own && pointer.look(&area);
                let second = at as f64 / 1e7;
                if changed || moved || index < 0 || stamp.as_ref().is_some_and(|s| s.due(second)) {
                    // The bare picture for drawing is taken before the time is written on it.
                    let mut wants = state.wants.lock().unwrap();
                    if waiting.is_none() && let Some(p) = wants.iter().position(|x| matches!(x, Want::Raw(_))) {
                        if !changed && let Some(s) = &stamp { s.wipe() }
                        let t = s.texture(used.0, used.1, true)?;
                        ctx.CopySubresourceRegion(&t, 0, 0, 0, 0, &desk, 0, Some(&part(used.0, used.1)));
                        waiting = Some((t, used, wants.remove(p)));
                    }
                    drop(wants);
                    if changed || moved { state.changes.fetch_add(1, SeqCst); }
                    if let Some(s) = &mut stamp { if changed || s.due(second) { s.draw(second, changed)? } }
                    changed = false;
                    let mut from = &desk_in;
                    if pointer.visible() { ctx.CopyResource(&work, &desk); pointer.draw()?; from = &work_in }
                    match enc.blank() {
                        None => { state.late.fetch_add(1, SeqCst); changed = true }
                        Some((sample, tex, sub)) => {
                            let key = tex.as_raw() as isize;
                            if !views.iter().any(|v| (v.0, v.1) == (key, sub)) {
                                let mut d = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC { ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D, ..Default::default() };
                                let mut td = D3D11_TEXTURE2D_DESC::default();
                                tex.GetDesc(&mut td);
                                if td.ArraySize > 1 { d.ViewDimension = D3D11_VPOV_DIMENSION_TEXTURE2DARRAY; d.Anonymous.Texture2DArray = D3D11_TEX2D_ARRAY_VPOV { MipSlice: 0, FirstArraySlice: sub, ArraySize: 1 } }
                                let mut v = None;
                                vdev.CreateVideoProcessorOutputView(&tex, &en, &d, Some(&mut v))?;
                                views.push((key, sub, v.unwrap()));
                            }
                            let view = &views.iter().find(|v| (v.0, v.1) == (key, sub)).unwrap().2;
                            let mut st = [D3D11_VIDEO_PROCESSOR_STREAM { Enable: true.into(), pInputSurface: std::mem::ManuallyDrop::new(Some(from.clone())), ..Default::default() }];
                            let r = vctx.VideoProcessorBlt(&vp, view, 0, &st);
                            std::mem::ManuallyDrop::drop(&mut st[0].pInputSurface);
                            r?;
                            // A full picture every 10 seconds, so that jumping around in the video is quick.
                            let full = full_at < 0 || at - full_at >= 100_000_000;
                            if full { full_at = at }
                            enc.add(sample, frame_at(i), full)?;
                            state.frames.fetch_add(1, SeqCst);
                        }
                    }
                }
                index = i;
                if waiting.is_none() {
                    let next = { let mut w = state.wants.lock().unwrap(); if w.is_empty() { None } else { Some(w.remove(0)) } };
                    match next {
                        Some(Want::Raw(x)) => { state.wants.lock().unwrap().push(Want::Raw(x)); if let Some(s) = &stamp { s.wipe() } changed = true }
                        Some(want) => {
                            let t = s.texture(used.0, used.1, true)?;
                            let from = if pointer.visible() && !frozen { &work } else { &desk };
                            ctx.CopySubresourceRegion(&t, 0, 0, 0, 0, from, 0, Some(&part(used.0, used.1)));
                            waiting = Some((t, used, want));
                        }
                        None => {}
                    }
                }
            }
            // The graphics card has copied it by now; if not, next time.
            if let Some((t, (tw, th), _)) = &waiting {
                let mut m = D3D11_MAPPED_SUBRESOURCE::default();
                if ctx.Map(t, 0, D3D11_MAP_READ, D3D11_MAP_FLAG_DO_NOT_WAIT.0 as u32, Some(&mut m)).is_ok() {
                    let (tw, th) = (*tw as usize, *th as usize);
                    let mut data = Vec::with_capacity(tw * th * 4);
                    for y in 0..th { data.extend_from_slice(std::slice::from_raw_parts((m.pData as *const u8).add(y * m.RowPitch as usize), tw * 4)) }
                    ctx.Unmap(t, 0);
                    let i = Image { w: tw, h: th, data };
                    match waiting.take().unwrap().2 { Want::Still(f) => keeper.keep(i, f), Want::Raw(x) => { let _ = x.send(i); } }
                }
            }
            // Sleep until the next picture is due.
            let due = frame_at(index + 1) - clock.at(now());
            if due > 0 {
                let _ = SetWaitableTimer(timer, &-due, 0, None, None, false);
                WaitForSingleObject(timer, 100);
            }
        }
        let _ = CloseHandle(timer);
        if let Eye::Window { session, pool, .. } = &eye { let _ = session.Close(); let _ = pool.Close(); }
        enc.finish();
        Ok(())
    }
}

fn sounds(state: &State, clock: &Clock, file: File, mic: &Track, computer: &Track, hear: impl Fn(Vec<f32>)) -> Result<()> {
    const CHUNK: usize = 960; // 20 ms
    const BEHIND: i64 = 2_000_000; // 200 ms headroom so USB/Bluetooth/interface mic packets never drop
    let mut out = Sounds::open(file)?;
    let mut thin = Thinner::default();
    let (mut at, mut loud, mut n) = (0i64, 0f32, 0);
    loop {
        let stop = state.stop_at.load(SeqCst);
        let t = now() - BEHIND;
        let until = clock.at(t.min(stop)) * 48 / 10_000;
        let last = t >= stop;
        while at + CHUNK as i64 <= until || (last && at < until) {
            let time = at * 10_000 / 48;
            let place = at + (clock.when(time) - clock.born - time) * 48 / 10_000; // pauses are jumped over
            let mut voice = [[0f32; 2]; CHUNK];
            mic.add(place, &mut voice);
            let mut both = voice;
            computer.add(place, &mut both);
            out.add(&both)?;
            loud = loud.max(sound::loudness(&voice));
            state.loudest.fetch_max((voice.iter().fold(0f32, |m, s| m.max(s[0].abs())) * 100_000.0) as u32, SeqCst);
            n += 1;
            if n % 3 == 0 { state.level.store((std::mem::take(&mut loud) * 1000.0) as u32, SeqCst) }
            hear(thin.take(&voice));
            at += CHUNK as i64;
        }
        if last { break }
        std::thread::sleep(Duration::from_millis(10));
    }
    out.finish();
    Ok(())
}
