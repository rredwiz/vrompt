//! One recording from start to "Copied", in a process of its own, so the little program in the menu bar stays tiny and nothing
//! can pile up. The menu bar speaks to it on stdin; if that program dies, stdin ends and the recording is still saved.
use super::pill::{Pill, Sign};
use super::record::{Plan, Recorder, Want};
use super::sheet::Overlay;
use super::window::{app, bounds, clipboard, copy, screen, screen_of, shown, turned};
use super::{allowed, now};
use crate::mp4::Codec;
use crate::note::{Mark, Note, folder, saved_marks, still, text_file};
use crate::settings::{Settings, log};
use crate::speech::{Client, Said, wav};
use crate::still::{Image, save};
use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::*;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

const PAUSE: &str = "pause.fill";
const DONE: &str = "checkmark";
const WRONG: &str = "exclamationmark.triangle";

/// Switches for tests; the menu bar uses only the first.
#[derive(Default, Clone)]
struct Options { standby: bool, folder: Option<PathBuf>, wav: Option<String>, made: bool, no_clipboard: bool, pill_at: Option<CGRect>, dark: Option<bool>, silent: bool, own_window: bool, not_allowed: bool }

/// Where nobody sees it.
const OFFSCREEN: CGRect = CGRect::new(CGPoint::new(-9000.0, 0.0), CGSize::new(1000.0, 600.0));

impl Options {
    fn from(a: &[&str]) -> Options {
        let mut o = Options::default();
        let mut a = a.iter();
        while let Some(x) = a.next() {
            match *x {
                "--standby" => o.standby = true,
                "--folder" => o.folder = a.next().map(PathBuf::from),
                "--wav" => o.wav = a.next().map(|s| s.to_string()),
                "--made" => o.made = true,
                "--no-clipboard" => o.no_clipboard = true,
                "--no-computer-sound" => o.silent = true,
                "--theme" => o.dark = a.next().map(|s| *s == "dark"),
                // left,top,right,bottom as on Windows, or "offscreen"
                "--pill-at" => o.pill_at = a.next().map(|s| {
                    let v: Vec<f64> = s.split(',').filter_map(|x| x.parse().ok()).collect();
                    if let [l, t, r, b] = v[..] { turned(CGRect::new(CGPoint::new(l, t), CGSize::new(r - l, b - t))) } else { OFFSCREEN }
                }),
                "--own-window" => o.own_window = true,
                "--not-allowed" => o.not_allowed = true,
                _ => {}
            }
        }
        o
    }
    /// No pill where somebody could see it, unless the test says where.
    fn test(&self) -> bool { self.made || self.own_window || self.not_allowed }
}

fn tell(s: &str) {
    use std::io::Write;
    let mut o = std::io::stdout().lock();
    let _ = writeln!(o, "{s}").and_then(|_| o.flush());
}

enum Event {
    Command(String),
    Started(Result<Recorder, String>),
    Said(Said),
    Frozen(Image),
    Saved(Result<(Note, f64), String>),
}

/// Wakes the main thread whenever something is put in.
#[derive(Clone)]
struct Post(mpsc::Sender<Event>);
impl Post {
    fn send(&self, e: Event) {
        let _ = self.0.send(e);
        DispatchQueue::main().exec_async(work);
    }
}

struct App {
    m: MainThreadMarker,
    o: Options,
    set: Settings,
    events: mpsc::Receiver<Event>,
    post: Post,
    pill: Pill,
    file: PathBuf,
    window: Option<isize>,
    place: CGRect,
    speech: Option<Arc<Client>>,
    rec: Option<Recorder>,
    begun: Instant,
    note: Note,
    speaking: bool,
    seen_change: u32,
    stopping: bool,
    paused: bool,
    no_mic: Option<Instant>,
    flash: Option<Instant>,
    sheet: Option<(Overlay, f64)>,
    wants_sheet: bool,
    leave: Option<Instant>,
    ticks: u32,
    own: Option<TestWindow>,
}

thread_local! { static APP: RefCell<Option<App>> = const { RefCell::new(None) } }

/// Everything that has come in, on the main thread. If that is busy with it already, the next tick takes the rest.
fn work() {
    APP.with(|a| if let Ok(mut a) = a.try_borrow_mut() && let Some(a) = a.as_mut() {
        while let Ok(e) = a.events.try_recv() { a.event(e) }
        if a.leave.is_some_and(|t| Instant::now() >= t) { std::process::exit(0) }
    });
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "VromptSession"]
    struct Delegate;
    unsafe impl NSObjectProtocol for Delegate {}
    unsafe impl NSApplicationDelegate for Delegate {
        /// The computer is shutting down: save first. This process ends by itself.
        #[unsafe(method(applicationShouldTerminate:))]
        fn terminate(&self, _: &NSApplication) -> NSApplicationTerminateReply {
            APP.with(|a| if let Ok(a) = a.try_borrow() && let Some(a) = a.as_ref() { a.post.send(Event::Command("stop".into())) });
            NSApplicationTerminateReply::TerminateLater
        }
    }
);

/// Runs until the process ends itself.
fn run_app(a: &NSApplication, every: f64, f: impl Fn() + 'static) -> i32 {
    let b = RcBlock::new(move |_: std::ptr::NonNull<NSTimer>| f());
    let t = unsafe { NSTimer::timerWithTimeInterval_repeats_block(every, true, &b) };
    t.setTolerance(every / 10.0);
    unsafe { NSRunLoop::currentRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes) };
    a.run();
    0
}

pub fn run(args: &[&str]) -> i32 {
    let o = Options::from(args);
    let mut window = None;
    if o.standby {
        // Started ahead of time by the menu bar: everything heavy is loaded, nothing is opened, until the key is pressed.
        warm();
        let mut s = String::new();
        let _ = std::io::stdin().read_line(&mut s);
        let mut w = s.split_whitespace();
        if w.next() != Some("go") { return 0 }
        window = w.next().and_then(|w| w.parse::<isize>().ok());
    }
    let begun = Instant::now();
    let (m, a) = app();
    let d: Retained<Delegate> = unsafe { msg_send![Delegate::alloc(m), init] };
    a.setDelegate(Some(ProtocolObject::from_ref(&*d)));
    // Without this macOS slows a program down that has no window in front.
    let _awake = NSProcessInfo::processInfo().beginActivityWithOptions_reason(NSActivityOptions::UserInitiatedAllowingIdleSystemSleep | NSActivityOptions::LatencyCritical, ns_string!("recording"));
    a.finishLaunching();
    match App::start(m, o, window, begun) {
        Ok(app) => APP.set(Some(app)),
        Err(e) => { log(&format!("start: {e}")); tell(&format!("failed {e}")); return 1 }
    }
    run_app(&a, 0.033, || {
        APP.with(|a| if let Ok(mut a) = a.try_borrow_mut() && let Some(a) = a.as_mut() { a.tick() });
        work();
    })
}

/// The encoder's first start in a process takes longest.
fn warm() {
    std::thread::spawn(|| {
        let _ = super::encode::Pictures::open(Arc::default(), 1280, 720, 30, Codec::H264);
        let _ = super::encode::Sounds::open(Arc::default());
    });
}

impl App {
    fn start(m: MainThreadMarker, o: Options, mut window: Option<isize>, begun: Instant) -> Result<App, String> {
        let set = Settings::load();
        let mut dir = o.folder.clone().unwrap_or(set.folder.clone());
        if let Err(e) = std::fs::create_dir_all(&dir) {
            log(&format!("{}: {e}", dir.display()));
            dir = Settings::default().folder;
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        let name = crate::os::now()[..19].replace(' ', "_").replace(':', "-");
        let file = (1..).map(|i| dir.join(if i == 1 { format!("{name}.mp4") } else { format!("{name}_{i}.mp4") })).find(|f| !f.exists()).unwrap();
        let own = o.own_window.then(|| TestWindow::open(m));
        if let Some(w) = &own { window = Some(w.0.windowNumber()) }
        let around = window.and_then(bounds);
        let monitor = around.map_or_else(crate::os::monitor_under_mouse, screen_of);
        let place = around.map_or_else(|| screen(monitor), turned);

        let (tx, events) = mpsc::channel();
        let post = Post(tx);
        let pill = Pill::new(m, o.pill_at.unwrap_or(if o.test() { OFFSCREEN } else { screen(monitor) }), o.dark);
        pill.appear();
        log(&format!("pill after {} ms", begun.elapsed().as_millis()));
        let p = post.clone();
        std::thread::spawn(move || {
            for s in std::io::stdin().lines().map_while(Result::ok) { p.send(Event::Command(s.trim().into())) }
            p.send(Event::Command("stop".into()));
        });

        let may = !o.not_allowed && (o.test() || allowed::screen());
        let speech = may.then(|| {
            let p = post.clone();
            Arc::new(Client::start(move |s| match s {
                Said::Live { text } => p.send(Event::Said(Said::Live { text: text.clone() })),
                Said::Voice { on } => p.send(Event::Said(Said::Voice { on: *on })),
                Said::Lines { lines } => p.send(Event::Said(Said::Lines { lines: lines.clone() })),
                _ => {}
            }))
        });
        if let Some(s) = speech.clone() {
            // Sound and picture start on their own threads.
            let plan = Plan {
                file: file.clone(), monitor, window, computer_sound: set.computer_sound && !o.silent && !o.test(),
                microphone: set.microphone.clone(),
                codec: if set.smaller { Codec::Hevc } else { Codec::H264 }, fps: set.fps.clamp(5, 60),
                own: o.own_window, voice: match &o.wav { Some(w) => Some(wav(w)?.0), None if o.test() => Some(vec![]), None => None }, made: o.made,
            };
            let p = post.clone();
            std::thread::spawn(move || p.send(Event::Started(Recorder::start(plan, move |v| s.feed(v)))));
        } else if !o.not_allowed { allowed::ask_screen() }
        let mut me = App { m, o, set, events, post, pill, file, window, place, speech, rec: None, begun, note: Note::default(), speaking: false, seen_change: 0, stopping: !may, paused: false, no_mic: None, flash: None, sheet: None, wants_sheet: false, leave: None, ticks: 0, own };
        if !may {
            log("screen recording is not allowed");
            me.end("failed screen recording is not allowed", WRONG, "Allow screen recording in System Settings, then try again", Sign::Bad, 6000);
        }
        Ok(me)
    }

    fn at(&self) -> f64 { self.rec.as_ref().map_or(0.0, |r| r.seconds()) }

    fn event(&mut self, e: Event) {
        match e {
            Event::Command(c) => match c.as_str() {
                "stop" => self.stop(),
                "hide" => self.pill.vanish(),
                "pause" => self.pause(),
                "mark" => self.mark(),
                "draw" => self.draw(),
                "test-draw" => if let Some((s, _)) = &self.sheet { s.pretend() },
                "test-esc" => if let Some((s, _)) = &self.sheet { s.press(53) },
                "test-close" => { self.own.take(); }
                c => if let Some(f) = c.strip_prefix("test-look ") { self.look(f) },
            },
            Event::Started(Ok(r)) => {
                log(&format!("recording after {} ms, {}", self.begun.elapsed().as_millis(), r.state.encoder.lock().unwrap()));
                self.rec = Some(r);
                tell("recording");
                if self.stopping { self.save() }
            }
            Event::Started(Err(e)) => {
                self.stopping = true;
                self.end(&format!("failed {e}"), WRONG, "Recording didn't start", Sign::Bad, 3000);
            }
            Event::Said(Said::Live { text }) => self.pill.set_words(&text),
            Event::Said(Said::Voice { on }) => self.speaking = on,
            Event::Said(Said::Lines { lines }) => {
                self.note.lines = lines;
                if !self.stopping { let _ = self.note.write(&self.file, self.at()); }
            }
            Event::Said(_) => {}
            Event::Frozen(i) => self.frozen(i),
            Event::Saved(r) => self.saved(r),
        }
    }

    fn tick(&mut self) {
        if self.stopping { return }
        let Some(rec) = &self.rec else { return };
        self.ticks += 1;
        if let Some(e) = rec.failed() { log(&format!("stopped by itself: {e}")); return self.stop() }
        let sec = rec.seconds();
        if let Some(w) = &self.own { w.step(self.ticks) }
        if self.sheet.as_ref().is_some_and(|s| s.0.done()) { self.draw() } else if let Some((s, _)) = &self.sheet && let Some(i) = s.news() {
            if let Some(r) = &self.rec { r.freeze(Some(Arc::new(i))) }
        }
        let Some(rec) = &self.rec else { return };
        if self.ticks % 3 == 0 && !self.paused {
            self.pill.set_time(sec);
            self.pill.set_level(rec.state.level.load(SeqCst) as f32 / 1000.0);
            // One still for every second somebody speaks, if the picture is another one than before. The first one always: the
            // speech process needs a moment to load, and until then the loudness has to tell.
            let changes = rec.state.changes.load(SeqCst);
            let talks = self.speaking || self.note.stills.is_empty() || rec.state.level.load(SeqCst) > 350;
            if talks && self.sheet.is_none() && changes != self.seen_change && self.note.stills.last() != Some(&(sec as u64)) {
                self.seen_change = changes;
                self.note.stills.push(sec as u64);
                rec.want(Want::Still(folder(&self.file).join(still(sec))));
            }
            if self.ticks % 60 == 0 { self.pill.raise() }
        }
        // The microphone: forbidden, gone, or connected but dead silent since the start.
        let mut warn = "";
        if rec.mic_alive() { self.no_mic = None } else if self.no_mic.get_or_insert(Instant::now()).elapsed() > Duration::from_millis(1200) {
            warn = if allowed::microphone() { "No microphone" } else { "Allow the microphone in System Settings" }
        }
        if warn.is_empty() && sec > 3.0 && rec.state.loudest.load(SeqCst) < 100 { warn = "Microphone is silent" }
        if warn.is_empty() && self.speech.as_ref().is_some_and(|s| s.gone()) { warn = "No speech model — run vrompt setup" }
        if rec.state.window_gone.load(SeqCst) { warn = "The window was closed" }
        if self.flash.is_none_or(|t| Instant::now() > t) {
            self.flash = None;
            self.pill.warn(warn, false);
        }
    }

    fn flash(&mut self, s: &str) {
        self.flash = Some(Instant::now() + Duration::from_millis(1500));
        self.pill.warn(s, true);
    }

    fn pause(&mut self) {
        if self.stopping || self.sheet.is_some() { return }
        let Some(rec) = &self.rec else { return };
        if self.paused {
            rec.clock.go_on(now());
            self.pill.go_on();
            tell("recording");
        } else {
            rec.clock.pause(now());
            self.pill.status(PAUSE, &format!("Paused, {} goes on", shown(&self.set.pause_key)), Sign::Bad);
            tell("paused");
        }
        self.paused = !self.paused;
        log(if self.paused { "paused" } else { "goes on" });
    }

    fn name(&self, at: f64, what: &str) -> String {
        let base = still(at).replace(".jpg", "");
        (1..).map(|i| if i == 1 { format!("{base}-{what}.jpg") } else { format!("{base}-{what}-{i}.jpg") }).find(|n| self.note.marks.iter().all(|m| m.still != *n)).unwrap()
    }

    fn mark(&mut self) {
        if self.stopping || self.paused || self.sheet.is_some() { return }
        let Some(rec) = &self.rec else { return };
        let at = rec.seconds();
        let name = self.name(at, "star");
        rec.want(Want::Still(folder(&self.file).join(&name)));
        self.note.marks.push(Mark { at, until: None, still: name, drawn: false, size: None, annotations: vec![] });
        self.flash(&format!("★ Marked at {}", crate::words::clock(at)));
    }

    /// Freezes the picture for Lightshot-style drawing, or resumes live screen recording.
    fn draw(&mut self) {
        if self.stopping || self.paused { return }
        if let Some((sheet, from)) = self.sheet.take() {
            let until = self.at();
            if let Some((image, drawn, annotations)) = sheet.close() {
                let name = self.name(from, if drawn { "drawn" } else { "frozen" });
                let file = folder(&self.file).join(&name);
                let _ = std::fs::create_dir_all(folder(&self.file));
                let size = Some((image.w, image.h));
                match save(&image, &file) {
                    Ok(()) => self.note.marks.push(Mark { at: from, until: Some(until), still: name, drawn, size, annotations }),
                    Err(e) => log(&format!("drawing: {e}")),
                }
            }
            if let Some(r) = &self.rec { r.freeze(None) }
            self.pill.warn("", true);
            self.flash = None;
            return;
        }
        let Some(rec) = &self.rec else { return };
        if std::mem::replace(&mut self.wants_sheet, true) { return }
        let (tx, rx) = mpsc::channel();
        rec.want(Want::Raw(tx));
        let post = self.post.clone();
        std::thread::spawn(move || if let Ok(i) = rx.recv_timeout(Duration::from_secs(2)) { post.send(Event::Frozen(i)) });
    }

    fn frozen(&mut self, i: Image) {
        self.wants_sheet = false;
        if self.stopping || self.paused { return }
        let Some(rec) = &self.rec else { return };
        // Re-query window bounds in case the user moved the window before freezing.
        let place = self.window.and_then(bounds).map(turned).unwrap_or(self.place);
        rec.freeze(Some(Arc::new(i.clone())));
        let at = rec.seconds();
        self.sheet = Some((Overlay::open(self.m, i, place, self.o.test()), at));
        self.pill.raise();
        self.flash = Some(Instant::now() + Duration::from_secs(3600));
        self.pill.warn("Frozen — draw using the toolbar, Esc to resume", true);
    }

    fn stop(&mut self) {
        if self.stopping { return }
        if self.sheet.is_some() { self.draw() }
        self.stopping = true;
        tell("saving");
        self.pill.status("", "Saving…", Sign::Plain);
        if self.rec.is_some() { self.save() }
    }

    fn save(&mut self) {
        let (Some(mut rec), Some(speech)) = (self.rec.take(), self.speech.clone()) else { return };
        let (post, file, mut note) = (self.post.clone(), self.file.clone(), self.note.clone());
        std::thread::spawn(move || {
            super::brisk_thread();
            let t = Instant::now();
            let r = rec.stop().and_then(|length| {
                let saved = t.elapsed().as_millis();
                note.lines = speech.finish(length);
                // Stills no line needs are taken away again; they were made a moment ago by this recording.
                let spare = note.spare();
                for s in &spare { let _ = std::fs::remove_file(folder(&file).join(still(*s as f64))); }
                note.stills.retain(|s| !spare.contains(s));
                let _ = std::fs::remove_dir(folder(&file)); // only if it is empty
                note.write(&file, length).map_err(|e| e.to_string())?;
                let s = &rec.state;
                log(&format!("saved: {length:.1} s, {} pictures, {} late, {:.1} MB, {} stills, {} stars; file {saved} ms, words {} ms", s.frames.load(SeqCst), s.late.load(SeqCst), std::fs::metadata(&file).map_or(0, |m| m.len()) as f64 / 1e6, note.stills.len(), note.marks.len(), t.elapsed().as_millis() - saved));
                Ok((note, length))
            });
            post.send(Event::Saved(r));
        });
    }

    fn saved(&mut self, r: Result<(Note, f64), String>) {
        match r {
            Ok((note, length)) => {
                let dir = folder(&self.file);
                let txt = text_file(&self.file);
                let stars: Vec<PathBuf> = note.marks.iter().map(|m| dir.join(&m.still)).filter(|p| p.exists()).take(8).collect();
                let files: Vec<&Path> = [self.file.as_path(), txt.as_path()].into_iter().chain(stars.iter().map(|p| p.as_path())).collect();
                let ok = self.o.no_clipboard || copy(&clipboard(), &files, &note.text(&self.file, length));
                let f = self.file.display().to_string();
                if ok { self.end(&format!("copied {f}"), DONE, "Copied, press ⌘V", Sign::Good, 2200) }
                else { self.end(&format!("saved {f}"), WRONG, "Saved, but the clipboard was busy", Sign::Bad, 2200) }
            }
            Err(e) => {
                log(&format!("stop: {e}"));
                self.end(&format!("failed {e}"), WRONG, "Couldn't save the recording", Sign::Bad, 3500);
            }
        }
    }

    fn end(&mut self, say: &str, symbol: &str, s: &str, sign: Sign, stay: u64) {
        tell(say);
        self.pill.status(symbol, s, sign);
        self.leave = Some(Instant::now() + Duration::from_millis(stay));
    }

    /// Tests: how the pill looks now, taken from its own window.
    fn look(&self, file: &str) { super::eye::portrait(self.pill.panel.windowNumber(), file.into()) }
}

/// Menu, "Copy the last one again".
pub fn copy_last(args: &[&str]) -> i32 {
    let o = Options::from(args);
    let (m, a) = app();
    a.finishLaunching();
    let dir = o.folder.clone().unwrap_or(Settings::load().folder);
    let last = std::fs::read_dir(dir).ok().and_then(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "mp4")).max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok()));
    let mut pill = Pill::new(m, o.pill_at.unwrap_or_else(|| screen(crate::os::monitor_under_mouse())), o.dark);
    match last {
        None => pill.status("", "No recordings yet", Sign::Plain),
        Some(f) => {
            let t = text_file(&f);
            let text = std::fs::read_to_string(&t).map(|s| s.trim_end().into()).unwrap_or_else(|_| format!("Screen recording: {}", f.display()));
            let stars = saved_marks(&f);
            let files: Vec<&Path> = [f.as_path(), t.as_path()].into_iter().filter(|p| p.exists()).chain(stars.iter().map(|p| p.as_path())).collect();
            if o.no_clipboard || copy(&clipboard(), &files, &text) { pill.status(DONE, "Copied, press ⌘V", Sign::Good); tell(&format!("copied {}", f.display())) }
            else { pill.status(WRONG, "The clipboard was busy", Sign::Bad) }
        }
    }
    pill.appear();
    let end = Instant::now() + Duration::from_millis(2200);
    run_app(&a, 0.1, move || if Instant::now() >= end { std::process::exit(0) })
}

/// Tests: a window of our own, out of sight, to be recorded. It counts, and grows after 6 s.
struct TestWindow(Retained<NSWindow>, Retained<NSTextField>);

impl TestWindow {
    fn open(m: MainThreadMarker) -> TestWindow {
        let w = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(m), CGRect::new(CGPoint::new(-9000.0, 200.0), CGSize::new(800.0, 500.0)), NSWindowStyleMask::Borderless, NSBackingStoreType::Buffered, false) };
        unsafe { w.setReleasedWhenClosed(false) };
        w.setBackgroundColor(Some(&NSColor::colorWithSRGBRed_green_blue_alpha(0.125, 0.25, 0.375, 1.0)));
        let t = NSTextField::labelWithString(ns_string!("only me 0.0"), m);
        t.setFont(Some(&NSFont::systemFontOfSize(60.0)));
        t.setTextColor(Some(&NSColor::whiteColor()));
        t.setFrame(CGRect::new(CGPoint::new(100.0, 200.0), CGSize::new(600.0, 90.0)));
        w.contentView().unwrap().addSubview(&t);
        w.orderFrontRegardless();
        TestWindow(w, t)
    }
    fn step(&self, ticks: u32) {
        if ticks % 3 == 0 { self.1.setStringValue(&NSString::from_str(&format!("only me {:.1}", ticks as f64 / 30.0))) }
        if ticks == 180 { self.0.setFrame_display(CGRect::new(CGPoint::new(-9000.0, 200.0), CGSize::new(1100.0, 500.0)), true) }
    }
}
impl Drop for TestWindow {
    fn drop(&mut self) { self.0.close() }
}
