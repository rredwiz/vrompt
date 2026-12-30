//! One recording from start to "Copied", in a process of its own, so the little program in the tray stays tiny and nothing can
//! pile up. The tray speaks to it on stdin; if the tray dies, stdin ends and the recording is still saved.
use super::now;
use super::pill::{Pill, Sign};
use super::record::{Plan, Recorder, Want};
use super::sheet::Overlay;
use super::window::{bounds, copy, screen};
use crate::mp4::Codec;
use crate::note::{Mark, Note, folder, saved_marks, still, text_file};
use crate::settings::{Settings, log};
use crate::speech::{Client, Said, wav};
use crate::still::{Image, save};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::SeqCst;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Switches for tests; the tray uses none of them.
#[derive(Default, Clone)]
struct Options { folder: Option<PathBuf>, wav: Option<String>, made: bool, no_clipboard: bool, seen: bool, standby: bool, pill_at: Option<RECT>, dark: Option<bool>, scale: Option<f32>, silent: bool }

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
                "--visible-pill" => o.seen = true,
                "--no-computer-sound" => o.silent = true,
                "--theme" => o.dark = a.next().map(|s| *s == "dark"),
                "--scale" => o.scale = a.next().and_then(|s| s.parse().ok()),
                "--pill-at" => o.pill_at = a.next().map(|s| { let v: Vec<i32> = s.split(',').filter_map(|x| x.parse().ok()).collect(); RECT { left: v[0], top: v[1], right: v[2], bottom: v[3] } }),
                _ => {}
            }
        }
        o
    }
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
struct Post(mpsc::Sender<Event>, u32);
impl Post {
    fn send(&self, e: Event) {
        let _ = self.0.send(e);
        let _ = unsafe { PostThreadMessageW(self.1, WM_APP, WPARAM(0), LPARAM(0)) };
    }
}

fn warm() {
    use windows::Win32::System::LibraryLoader::LoadLibraryW;
    for d in ["d3d11", "d2d1", "dwrite", "dxgi", "dcomp", "mfplat", "mf", "coremessaging", "windows.ui.composition.dll", "windows.ui.dll", "avrt", "mmdevapi", "audioses", "mfh264enc", "msmpeg2vdec", "mfaacenc", "nvEncMFTH264x", "graphicscapture.dll"] {
        let _ = unsafe { LoadLibraryW(&windows::core::HSTRING::from(d)) };
    }
}

struct App {
    o: Options,
    set: Settings,
    post: Post,
    pill: Pill,
    file: PathBuf,
    window: Option<isize>,
    place: RECT,
    speech: Arc<Client>,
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
}

pub fn run(args: &[&str]) -> i32 {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let mut m = MSG::default();
        let _ = PeekMessageW(&mut m, None, 0, 0, PM_NOREMOVE); // makes the queue, so nothing posted is lost
    }
    let o = Options::from(args);
    let mut window = None;
    if o.standby {
        // Started ahead of time by the tray: everything heavy is loaded, nothing is opened, until the key is pressed.
        warm();
        let mut s = String::new();
        let _ = std::io::stdin().read_line(&mut s);
        let mut w = s.split_whitespace();
        if w.next() != Some("go") { return 0 }
        window = w.next().and_then(|w| w.parse::<isize>().ok());
    }
    match App::start(o, window) {
        Ok(app) => app.run(),
        Err(e) => { log(&format!("start: {e}")); tell(&format!("failed {e}")); 1 }
    }
}

impl App {
    fn start(o: Options, window: Option<isize>) -> Result<App, String> {
        let begun = Instant::now();
        let set = Settings::load();
        let mut dir = o.folder.clone().unwrap_or(set.folder.clone());
        if let Err(e) = std::fs::create_dir_all(&dir) {
            log(&format!("{}: {e}", dir.display()));
            dir = Settings::default().folder;
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        }
        let name = crate::os::now()[..19].replace(' ', "_").replace(':', "-");
        let file = (1..).map(|i| dir.join(if i == 1 { format!("{name}.mp4") } else { format!("{name}_{i}.mp4") })).find(|f| !f.exists()).unwrap();
        let monitor = match window {
            Some(h) => unsafe { windows::Win32::Graphics::Gdi::MonitorFromWindow(HWND(h as _), windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST).0 as isize },
            None => crate::os::monitor_under_mouse(),
        };
        let (rect, scale) = screen(monitor);
        let place = window.map_or(rect, |h| bounds(HWND(h as _)));

        let (tx, events) = mpsc::channel();
        EVENTS.set(Some(events));
        let post = Post(tx, unsafe { GetCurrentThreadId() });
        // Sound and picture start on their own threads while the pill is being drawn.
        let p = post.clone();
        let speech = Arc::new(Client::start(move |s| match s {
            Said::Live { text } => p.send(Event::Said(Said::Live { text: text.clone() })),
            Said::Voice { on } => p.send(Event::Said(Said::Voice { on: *on })),
            Said::Lines { lines } => p.send(Event::Said(Said::Lines { lines: lines.clone() })),
            _ => {}
        }));
        let plan = Plan {
            file: file.clone(), monitor, window, computer_sound: set.computer_sound && !o.silent && !o.made,
            microphone: set.microphone.clone(),
            codec: if set.smaller { Codec::Hevc } else { Codec::H264 }, fps: set.fps.clamp(5, 60),
            voice: match &o.wav { Some(w) => Some(wav(w)?.0), None => None }, made: o.made,
        };
        let (p, s) = (post.clone(), speech.clone());
        std::thread::spawn(move || p.send(Event::Started(Recorder::start(plan, move |v| s.feed(v)))));

        let pill = Pill::new(o.pill_at.unwrap_or(rect), o.scale.unwrap_or(scale), o.seen, o.dark).map_err(|e| e.to_string())?;
        let _ = pill.appear();
        log(&format!("pill after {} ms", begun.elapsed().as_millis()));
        let p = post.clone();
        std::thread::spawn(move || {
            for s in std::io::stdin().lines().map_while(Result::ok) { p.send(Event::Command(s.trim().into())) }
            p.send(Event::Command("stop".into()));
        });
        Ok(App { o, set, post, pill, file, window, place, speech, rec: None, begun, note: Note::default(), speaking: false, seen_change: 0, stopping: false, paused: false, no_mic: None, flash: None, sheet: None, wants_sheet: false, leave: None, ticks: 0 })
    }

    fn run(mut self) -> i32 {
        let events = EVENTS.take().unwrap();
        unsafe {
            SetTimer(None, 0, 33, None);
            let mut m = MSG::default();
            while GetMessageW(&mut m, None, 0, 0).as_bool() {
                if m.hwnd.is_invalid() && m.message == WM_TIMER { self.tick() }
                while let Ok(e) = events.try_recv() { self.event(e) }
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
                if self.leave.is_some_and(|t| Instant::now() >= t) { break }
            }
        }
        0
    }

    fn at(&self) -> f64 { self.rec.as_ref().map_or(0.0, |r| r.seconds()) }

    fn event(&mut self, e: Event) {
        match e {
            Event::Command(c) => match c.as_str() {
                "stop" => self.stop(),
                "hide" => { let _ = self.pill.vanish(); }
                "pause" => self.pause(),
                "mark" => self.mark(),
                "draw" => self.draw(),
                "test-draw" => if let Some((s, _)) = &self.sheet { s.pretend() },
                _ => {}
            },
            Event::Started(Ok(r)) => {
                log(&format!("recording after {} ms, {}", self.begun.elapsed().as_millis(), r.state.encoder.lock().unwrap()));
                self.rec = Some(r);
                tell("recording");
                if self.stopping { self.save() }
            }
            Event::Started(Err(e)) => {
                self.stopping = true;
                self.end(&format!("failed {e}"), "\u{E7BA}", "Recording didn't start", Sign::Bad, 3000);
            }
            Event::Said(Said::Live { text }) => { let _ = self.pill.set_words(&text); }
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
        if self.sheet.as_ref().is_some_and(|s| s.0.done()) { self.draw() } else if let Some((s, _)) = &self.sheet && let Some(i) = s.news() {
            if let Some(r) = &self.rec { r.freeze(Some(Arc::new(i))) }
        }
        let Some(rec) = &self.rec else { return };
        if self.ticks % 3 == 0 && !self.paused {
            let _ = self.pill.set_time(sec);
            let _ = self.pill.set_level(rec.state.level.load(SeqCst) as f32 / 1000.0);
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
        // The microphone: gone, or connected but dead silent since the start.
        let mut warn = "";
        if rec.mic_alive() { self.no_mic = None } else if self.no_mic.get_or_insert(Instant::now()).elapsed() > Duration::from_millis(1200) { warn = "No microphone" }
        if warn.is_empty() && sec > 3.0 && rec.state.loudest.load(SeqCst) < 100 { warn = "Microphone is silent" }
        if warn.is_empty() && self.speech.gone() { warn = "No speech model — run vrompt setup" }
        if rec.state.window_gone.load(SeqCst) { warn = "The window was closed" }
        if self.flash.is_none_or(|t| Instant::now() > t) {
            self.flash = None;
            let _ = self.pill.warn(warn, false);
        }
    }

    fn flash(&mut self, s: &str) {
        self.flash = Some(Instant::now() + Duration::from_millis(1500));
        let _ = self.pill.warn("", true);
        let _ = self.pill.warn(s, true);
    }

    fn pause(&mut self) {
        if self.stopping || self.sheet.is_some() { return }
        let Some(rec) = &self.rec else { return };
        if self.paused {
            rec.clock.go_on(now());
            let _ = self.pill.go_on();
            tell("recording");
        } else {
            rec.clock.pause(now());
            let s = format!("Paused, {} goes on", self.set.pause_key);
            let _ = self.pill.status("\u{E769}", &s, Sign::Bad);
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
            let _ = self.pill.warn("", true);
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
        let p = self.window.map_or(self.place, |h| bounds(HWND(h as _)));
        // On a screen that stands on its side the picture lies: there it is only marked.
        if (i.w > i.h) != (p.right - p.left > p.bottom - p.top) { return self.mark() }
        let place = RECT { left: p.left, top: p.top, right: p.left + i.w as i32, bottom: p.top + i.h as i32 };
        rec.freeze(Some(Arc::new(i.clone())));
        let at = rec.seconds();
        match Overlay::open(i, place, self.o.made) {
            Ok(s) => self.sheet = Some((s, at)),
            Err(e) => { log(&format!("drawing: {e}")); rec.freeze(None); return }
        }
        self.pill.raise();
        self.flash = Some(Instant::now() + Duration::from_secs(3600));
        let _ = self.pill.warn("Frozen — draw using the toolbar, Esc to resume", true);
    }

    fn stop(&mut self) {
        if self.stopping { return }
        if self.sheet.is_some() { self.draw() }
        self.stopping = true;
        tell("saving");
        let _ = self.pill.status("", "Saving…", Sign::Plain);
        if self.rec.is_some() { self.save() }
    }

    fn save(&mut self) {
        let Some(mut rec) = self.rec.take() else { return };
        let (post, speech, file, mut note) = (self.post.clone(), self.speech.clone(), self.file.clone(), self.note.clone());
        std::thread::spawn(move || {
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
                let ok = self.o.no_clipboard || copy(self.pill.hwnd, &files, &note.text(&self.file, length));
                let f = self.file.display().to_string();
                if ok { self.end(&format!("copied {f}"), "\u{E73E}", "Copied, press Ctrl+V", Sign::Good, 2200) }
                else { self.end(&format!("saved {f}"), "\u{E7BA}", "Saved, but the clipboard was busy", Sign::Bad, 2200) }
            }
            Err(e) => {
                log(&format!("stop: {e}"));
                self.end(&format!("failed {e}"), "\u{E7BA}", "Couldn't save the recording", Sign::Bad, 3500);
            }
        }
    }

    fn end(&mut self, say: &str, glyph: &str, s: &str, sign: Sign, stay: u64) {
        tell(say);
        let _ = self.pill.status(glyph, s, sign);
        self.leave = Some(Instant::now() + Duration::from_millis(stay));
    }
}

thread_local! { static EVENTS: std::cell::RefCell<Option<mpsc::Receiver<Event>>> = const { std::cell::RefCell::new(None) } }

/// Tray menu, "Copy the last one again".
pub fn copy_last(args: &[&str]) -> i32 {
    let _ = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    let o = Options::from(args);
    let dir = o.folder.clone().unwrap_or(Settings::load().folder);
    let last = std::fs::read_dir(dir).ok().and_then(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "mp4")).max_by_key(|p| p.metadata().and_then(|m| m.modified()).ok()));
    let (rect, scale) = screen(crate::os::monitor_under_mouse());
    let Ok(mut pill) = Pill::new(o.pill_at.unwrap_or(rect), scale, o.seen, o.dark) else { return 1 };
    let _ = match last {
        None => pill.status("", "No recordings yet", Sign::Plain),
        Some(f) => {
            let t = text_file(&f);
            let text = std::fs::read_to_string(&t).map(|s| s.trim_end().replace("\r\n", "\n")).unwrap_or_else(|_| format!("Screen recording: {}", f.display()));
            let stars = saved_marks(&f);
            let files: Vec<&Path> = [f.as_path(), t.as_path()].into_iter().filter(|p| p.exists()).chain(stars.iter().map(|p| p.as_path())).collect();
            if o.no_clipboard || copy(pill.hwnd, &files, &text) { pill.status("\u{E73E}", "Copied, press Ctrl+V", Sign::Good) } else { pill.status("\u{E7BA}", "The clipboard was busy", Sign::Bad) }
        }
    };
    let _ = pill.appear();
    let end = Instant::now() + Duration::from_millis(2200);
    unsafe {
        SetTimer(None, 0, 100, None);
        let mut m = MSG::default();
        while Instant::now() < end && GetMessageW(&mut m, None, 0, 0).as_bool() { DispatchMessageW(&m); }
    }
    0
}
