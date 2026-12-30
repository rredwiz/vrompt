//! What runs all the time: an icon in the menu bar and the global keys. It starts a session per recording.
use super::allowed;
use super::audio::{MicInfo, default_microphone_name, microphones};
use super::window::{app, front_window, shown};
use crate::settings::{APP, Settings, data, log, words_from};
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::*;
use std::cell::RefCell;
use std::ffi::c_void;
use std::io::{BufRead, Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::ptr::null_mut;

pub const ID: &str = "io.github.rredwiz.vrompt";

const MAIN: u32 = 1;
const WINDOW: u32 = 2;
const PAUSE: u32 = 3;
const MARK: u32 = 4;
const DRAW: u32 = 5;

#[derive(PartialEq, Clone, Copy, Debug)]
enum Phase { Idle, Starting, Recording, Paused, Saving, Done }

struct Session { to: Option<ChildStdin>, child: Child }

struct Tray {
    m: MainThreadMarker,
    target: Retained<Target>,
    item: Option<Retained<NSStatusItem>>,
    set: Settings,
    key: String,
    keys: Vec<(u32, keys::Taken)>,
    session: Option<Session>,
    ready: Option<Child>,
    phase: Phase,
    number: usize,
    quitting: bool,
    names: Option<(Retained<NSWindow>, Retained<NSTextView>)>,
    mics: Vec<MicInfo>,
}

thread_local! { static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) } }

/// Does something with the tray on the main thread, as soon as that is free.
fn later(f: impl FnOnce(&mut Tray) + Send + 'static) {
    DispatchQueue::main().exec_async(move || TRAY.with(|t| if let Ok(mut t) = t.try_borrow_mut() && let Some(t) = t.as_mut() { f(t) }));
}

/// A tray under test lives next to the real one: another lock, no icon, no keys.
fn test() -> Option<String> { std::env::var("VROMPT_TEST").ok() }

// ---------------------------------------------------------------- keys

mod keys {
    //! Carbon's global keys. Old, but the only ones that need no permission to watch the keyboard.
    use std::ffi::c_void;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Id { pub signature: u32, pub id: u32 }
    #[repr(C)]
    pub struct Kind { pub class: u32, pub kind: u32 }
    pub type Handler = unsafe extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

    #[link(name = "Carbon", kind = "framework")]
    unsafe extern "C" {
        fn RegisterEventHotKey(code: u32, modifiers: u32, id: Id, target: *mut c_void, options: u32, out: *mut *mut c_void) -> i32;
        fn UnregisterEventHotKey(key: *mut c_void) -> i32;
        fn GetApplicationEventTarget() -> *mut c_void;
        fn InstallEventHandler(target: *mut c_void, handler: Handler, count: usize, kinds: *const Kind, data: *mut c_void, out: *mut *mut c_void) -> i32;
        fn GetEventParameter(event: *mut c_void, name: u32, kind: u32, actual: *mut u32, size: usize, actual_size: *mut usize, data: *mut c_void) -> i32;
    }
    const fn four(s: &[u8; 4]) -> u32 { u32::from_be_bytes(*s) }

    pub struct Taken(*mut c_void);
    impl Drop for Taken {
        fn drop(&mut self) { unsafe { UnregisterEventHotKey(self.0) }; }
    }

    pub fn take(id: u32, key: &str) -> Option<Taken> {
        let (code, modifiers) = parse(key)?;
        let mut out = std::ptr::null_mut();
        let r = unsafe { RegisterEventHotKey(code, modifiers, Id { signature: four(b"vrmp"), id }, GetApplicationEventTarget(), 0, &mut out) };
        (r == 0 && !out.is_null()).then_some(Taken(out))
    }

    pub fn listen(f: Handler) -> bool {
        let kind = Kind { class: four(b"keyb"), kind: 5 }; // pressed
        unsafe { InstallEventHandler(GetApplicationEventTarget(), f, 1, &kind, std::ptr::null_mut(), std::ptr::null_mut()) == 0 }
    }
    pub unsafe fn which(event: *mut c_void) -> u32 {
        let mut id = Id { signature: 0, id: 0 };
        unsafe { GetEventParameter(event, four(b"----"), four(b"hkid"), std::ptr::null_mut(), size_of::<Id>(), std::ptr::null_mut(), (&raw mut id).cast()) };
        id.id
    }

    pub const COMMAND: u32 = 0x100;
    pub const SHIFT: u32 = 0x200;
    pub const OPTION: u32 = 0x800;
    pub const CONTROL: u32 = 0x1000;

    /// "Ctrl+Cmd+V" to the key's place on the keyboard and what is held with it.
    pub fn parse(key: &str) -> Option<(u32, u32)> {
        // The places of A to Z, of 0 to 9 and of F1 to F20.
        const LETTERS: [u32; 26] = [0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6];
        const FIGURES: [u32; 10] = [29, 18, 19, 20, 21, 23, 22, 26, 28, 25];
        const FS: [u32; 20] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111, 105, 107, 113, 106, 64, 79, 80, 90];
        let (mut m, mut code) = (0, None);
        for p in key.split('+').map(|p| p.trim().to_uppercase()) {
            match p.as_str() {
                "CMD" | "COMMAND" => m |= COMMAND,
                "CTRL" | "CONTROL" => m |= CONTROL,
                "ALT" | "OPTION" => m |= OPTION,
                "SHIFT" => m |= SHIFT,
                x if x.len() == 1 && x.as_bytes()[0].is_ascii_uppercase() => code = Some(LETTERS[(x.as_bytes()[0] - b'A') as usize]),
                x if x.len() == 1 && x.as_bytes()[0].is_ascii_digit() => code = Some(FIGURES[(x.as_bytes()[0] - b'0') as usize]),
                x => code = Some(x.strip_prefix('F').and_then(|n| n.parse::<usize>().ok()).and_then(|n| FS.get(n.checked_sub(1)?).copied())?),
            }
        }
        code.map(|c| (c, m))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn keys() {
            assert_eq!(parse("Ctrl+Cmd+V"), Some((9, CONTROL | COMMAND)));
            assert_eq!(parse("shift + f9"), Some((101, SHIFT)));
            assert_eq!((parse("Ctrl+"), parse("Ctrl+Banana"), parse(""), parse("F0")), (None, None, None, None));
        }

        static HEARD: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        unsafe extern "C" fn heard(_: *mut c_void, event: *mut c_void, _: *mut c_void) -> i32 {
            HEARD.store(unsafe { which(event) }, std::sync::atomic::Ordering::SeqCst);
            0
        }
        /// A key nobody has, and the message macOS would send for it.
        #[test]
        fn a_key_is_taken_heard_and_given_back() {
            #[link(name = "Carbon", kind = "framework")]
            unsafe extern "C" {
                fn CreateEvent(a: *const c_void, class: u32, kind: u32, at: f64, attributes: u32, out: *mut *mut c_void) -> i32;
                fn SetEventParameter(event: *mut c_void, name: u32, kind: u32, size: usize, data: *const c_void) -> i32;
                fn SendEventToEventTarget(event: *mut c_void, target: *mut c_void) -> i32;
            }
            let key = take(42, "Ctrl+Alt+Shift+Cmd+F19");
            assert!(key.is_some() && listen(heard));
            let mut e = std::ptr::null_mut();
            let id = Id { signature: four(b"vrmp"), id: 42 };
            unsafe {
                assert_eq!(CreateEvent(std::ptr::null(), four(b"keyb"), 5, 0.0, 0, &mut e), 0);
                assert_eq!(SetEventParameter(e, four(b"----"), four(b"hkid"), size_of::<Id>(), (&raw const id).cast()), 0);
                assert_eq!(SendEventToEventTarget(e, GetApplicationEventTarget()), 0);
            }
            assert_eq!(HEARD.load(std::sync::atomic::Ordering::SeqCst), 42);
            drop(key);
            assert!(take(43, "Ctrl+Alt+Shift+Cmd+F19").is_some());
        }
    }
}

unsafe extern "C" fn pressed(_: *mut c_void, event: *mut c_void, _: *mut c_void) -> i32 {
    let id = unsafe { keys::which(event) };
    later(move |t| match id {
        MAIN => t.toggle(false),
        WINDOW => t.toggle(true),
        PAUSE => t.send("pause"),
        MARK => t.send("mark"),
        DRAW => t.send("draw"),
        _ => {}
    });
    0
}

// ---------------------------------------------------------------- what the system tells

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "VromptTarget"]
    struct Target;

    unsafe impl NSObjectProtocol for Target {}

    unsafe impl NSApplicationDelegate for Target {
        /// Opened once more: just another way to press the key.
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn again(&self, _: &NSApplication, _: bool) -> bool { later(|t| t.toggle(false)); false }
        /// The computer is shutting down, or somebody quits it: a running recording is saved first.
        #[unsafe(method(applicationShouldTerminate:))]
        fn terminate(&self, _: &NSApplication) -> NSApplicationTerminateReply { later(|t| t.quit()); NSApplicationTerminateReply::TerminateLater }
    }

    unsafe impl NSWindowDelegate for Target {
        #[unsafe(method(windowWillClose:))]
        fn closed(&self, _: &NSNotification) { later(|t| t.names = None) }
    }

    impl Target {
        #[unsafe(method(icon:))]
        fn icon(&self, _: Option<&AnyObject>) {
            let e = NSApplication::sharedApplication(self.mtm()).currentEvent();
            let menu = e.is_some_and(|e| e.r#type() == NSEventType::RightMouseUp || e.modifierFlags().contains(NSEventModifierFlags::Control));
            if menu { open_menu() } else { later(|t| t.toggle(false)) }
        }
        #[unsafe(method(pick:))]
        fn pick(&self, i: &NSMenuItem) { let n = i.tag(); later(move |t| t.pick(n)) }
        #[unsafe(method(save:))]
        fn save(&self, _: Option<&AnyObject>) { later(|t| t.save_names()) }
    }
);

/// The lock of the one that is running, with its number in it. Gives back the file, and that number if somebody else has it.
fn lock() -> std::io::Result<(std::fs::File, Option<i32>)> {
    std::fs::create_dir_all(data())?;
    let mut f = std::fs::File::options().create(true).truncate(false).read(true).write(true).open(data().join(if test().is_some() { "test.lock" } else { "running.lock" }))?;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 { return Ok((f, None)) }
    let mut s = String::new();
    f.read_to_string(&mut s)?;
    Ok((f, Some(s.trim().parse().unwrap_or(0))))
}

/// "The key was pressed" and "quit" for the one that is running.
const TOGGLE: i32 = libc::SIGUSR1;
const QUIT: i32 = libc::SIGTERM;

fn tell_running(what: i32) {
    if let Ok((_, Some(who))) = lock() && who > 1 { unsafe { libc::kill(who, what) }; }
}
pub fn quit_running() { tell_running(QUIT) }

/// Hears what a second `vrompt` says. Has to come before any other thread, which would be hit by it instead.
fn listen() {
    let set = unsafe {
        let mut set = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [TOGGLE, QUIT] { libc::sigaddset(&mut set, s); }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, null_mut());
        set
    };
    std::thread::spawn(move || loop {
        let mut s = 0;
        if unsafe { libc::sigwait(&set, &mut s) } != 0 { return }
        later(move |t| if s == TOGGLE { t.toggle(false) } else { t.quit() });
    });
}

pub fn run(record_now: bool) -> i32 {
    let mut lock = match lock() {
        Ok((f, None)) => f,
        Ok(_) => { if record_now { tell_running(TOGGLE) } return 0 }
        Err(e) => { log(&format!("lock: {e}")); return 1 }
    };
    listen();
    let _ = lock.set_len(0).and_then(|_| write!(lock, "{}", std::process::id()));
    let (m, a) = app();
    let target: Retained<Target> = unsafe { msg_send![Target::alloc(m), init] };
    a.setDelegate(Some(ProtocolObject::from_ref(&*target)));
    edit_keys(m, &a);
    let mut t = Tray { m, target, item: None, set: Settings::load(), key: String::new(), keys: vec![], session: None, ready: None, phase: Phase::Idle, number: 0, quitting: false, names: None, mics: vec![] };
    if test().is_none() {
        if t.set.start_at_login.is_none() {
            let _ = login::set(true);
            t.set.start_at_login = Some(true);
            t.keep();
        }
        t.add_icon();
        if !keys::listen(pressed) { log("the keys can't be heard") }
        t.take_keys();
    }
    t.show();
    log(&format!("tray started, key: {}", if t.key.is_empty() { "none free" } else { &t.key }));
    if record_now { t.toggle(false) } else { t.prepare() }
    TRAY.set(Some(t));
    a.run();
    drop(lock);
    0
}

impl Tray {
    fn recording(&self) -> bool { matches!(self.phase, Phase::Starting | Phase::Recording | Phase::Paused) }

    fn take_keys(&mut self) {
        for k in [self.set.key.as_str(), "Ctrl+Cmd+V", "Ctrl+Cmd+Shift+R"] {
            if let Some(t) = keys::take(MAIN, k) { self.key = k.into(); self.keys.push((MAIN, t)); break }
            log(&format!("key {k} is taken"));
        }
        self.take_key(WINDOW, self.set.window_key.clone());
    }
    fn take_key(&mut self, id: u32, k: String) {
        match keys::take(id, &k) { Some(t) => self.keys.push((id, t)), None => log(&format!("key {k} is taken")) }
    }
    /// The other keys belong to other programs while nothing is recorded.
    fn more_keys(&mut self, on: bool) {
        self.keys.retain(|k| k.0 < PAUSE);
        if on && test().is_none() { for (id, k) in [(PAUSE, self.set.pause_key.clone()), (MARK, self.set.mark_key.clone()), (DRAW, self.set.draw_key.clone())] { self.take_key(id, k) } }
    }

    fn toggle(&mut self, window: bool) {
        if self.quitting { return }
        if self.recording() {
            self.send("stop");
            self.phase = Phase::Saving;
            return self.show();
        }
        // Pressed again while the last one is still saving or saying "Copied": that one finishes by itself.
        if self.session.is_some() { self.send("hide") }
        // "Only this window" never turns into the whole screen by itself.
        let only = window || self.set.only_window;
        let front = if only { front_window() } else { None };
        if only && front.is_none() { log("no window to record"); return }
        let ready = self.ready.take().and_then(|mut p| matches!(p.try_wait(), Ok(None)).then_some(p));
        let Some(mut p) = ready.or_else(|| launch(&["session", "--standby"])) else { return };
        if let Some(i) = &mut p.stdin { let _ = writeln!(i, "go {}", front.map_or(String::new(), |h| h.to_string())).and_then(|_| i.flush()); }
        self.phase = Phase::Starting;
        self.more_keys(true);
        self.watch(p);
        self.show();
    }

    fn watch(&mut self, mut p: Child) {
        self.number += 1;
        let (n, out) = (self.number, p.stdout.take());
        self.session = Some(Session { to: p.stdin.take(), child: p });
        std::thread::spawn(move || {
            for s in out.into_iter().flat_map(|o| std::io::BufReader::new(o).lines().map_while(Result::ok)) {
                let phase = match s.split(' ').next() { Some("recording") => Phase::Recording, Some("saving") => Phase::Saving, Some("paused") => Phase::Paused, _ => Phase::Done };
                later(move |t| t.news(n, phase));
            }
            later(move |t| t.news(n, Phase::Idle));
        });
    }

    fn prepare(&mut self) {
        // One session waits ready, so that a recording starts at once.
        if !self.quitting && self.ready.is_none() { self.ready = launch(&["session", "--standby"]) }
    }

    fn news(&mut self, who: usize, what: Phase) {
        if who != self.number { return }
        if !(what == Phase::Recording && self.phase == Phase::Saving) { self.phase = what }
        if !self.recording() { self.more_keys(false) }
        if what == Phase::Idle {
            if let Some(mut s) = self.session.take() { let _ = s.child.wait(); }
            if self.quitting { return self.leave() }
            self.prepare();
        }
        self.show();
    }

    fn send(&mut self, s: &str) {
        if let Some(i) = self.session.as_mut().and_then(|s| s.to.as_mut()) { let _ = writeln!(i, "{s}").and_then(|_| i.flush()); }
    }

    fn quit(&mut self) {
        if std::mem::replace(&mut self.quitting, true) { return }
        // A running recording is saved first, never thrown away.
        if self.recording() { self.send("stop"); self.phase = Phase::Saving }
        if self.session.is_none() { self.leave() }
    }
    fn leave(&mut self) {
        self.ready.take(); // its stdin ends, and so does it
        log("tray ended");
        std::process::exit(0)
    }

    // ---------------------------------------------------------------- icon

    fn add_icon(&mut self) {
        let i = NSStatusBar::systemStatusBar().statusItemWithLength(NSSquareStatusItemLength);
        if let Some(b) = i.button(self.m) {
            unsafe { b.setTarget(Some(&self.target)); b.setAction(Some(sel!(icon:))) };
            b.sendActionOn(NSEventMask::LeftMouseUp | NSEventMask::RightMouseUp);
        }
        self.item = Some(i);
    }

    fn show(&self) {
        let Some(b) = self.item.as_ref().and_then(|i| i.button(self.m)) else { return };
        b.setImage(Some(&icon(self.phase)));
        let tip = match self.phase { Phase::Paused => format!("Paused, {} goes on", shown(&self.set.pause_key)), _ if self.recording() => format!("Recording, {} stops", shown(&self.key)), _ if self.key.is_empty() => APP.into(), _ => format!("{APP}, {}", shown(&self.key)) };
        b.setToolTip(Some(&NSString::from_str(&tip)));
    }

    // ---------------------------------------------------------------- menu

    fn menu(&mut self) -> Retained<NSMenu> {
        let m = NSMenu::new(self.m);
        m.setAutoenablesItems(false);
        let add = |menu: &NSMenu, tag: isize, s: &str, key: &str, on: bool| {
            let i = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(self.m), &NSString::from_str(s), Some(sel!(pick:)), ns_string!("")) };
            unsafe { i.setTarget(Some(&self.target)) };
            i.setTag(tag);
            i.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
            if let (Some((_, held)), Some(last)) = (keys::parse(key), key.rsplit('+').next().map(|k| k.trim().to_lowercase()).filter(|k| k.len() == 1)) {
                let mut f = NSEventModifierFlags::empty();
                for (bit, flag) in [(keys::COMMAND, NSEventModifierFlags::Command), (keys::SHIFT, NSEventModifierFlags::Shift), (keys::OPTION, NSEventModifierFlags::Option), (keys::CONTROL, NSEventModifierFlags::Control)] {
                    if held & bit != 0 { f |= flag }
                }
                i.setKeyEquivalent(&NSString::from_str(&last));
                i.setKeyEquivalentModifierMask(f);
            }
            menu.addItem(&i);
        };
        let sub = |parent: &NSMenu, title: &str, child: &NSMenu| {
            let i = unsafe { NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(self.m), &NSString::from_str(title), None, ns_string!("")) };
            i.setSubmenu(Some(child));
            parent.addItem(&i);
        };
        let line = |menu: &NSMenu| menu.addItem(&NSMenuItem::separatorItem(self.m));
        let (screen, microphone) = may();
        if !screen { add(&m, 14, "Allow screen recording…", "", false) }
        if !microphone { add(&m, 15, "Allow microphone…", "", false) }
        if !screen || !microphone { line(&m) }

        if self.recording() {
            add(&m, 1, "Stop Recording", &self.key, false);
            add(&m, 13, "Freeze & Draw", &self.set.draw_key, false);
            add(&m, 11, if self.phase == Phase::Paused { "Resume" } else { "Pause" }, &self.set.pause_key, false);
        } else {
            add(&m, 1, "Record Screen", &self.key, false);
            add(&m, 2, "Record Window", &self.set.window_key, false);
            line(&m);
            add(&m, 3, "Open Recordings", "", false);
            add(&m, 4, "Copy Last Recording", "", false);
            line(&m);

            // Microphone submenu
            self.mics = microphones();
            let mic_menu = NSMenu::new(self.m);
            mic_menu.setAutoenablesItems(false);
            let def_label = match default_microphone_name() {
                Some(n) => format!("System default ({n})"),
                None => "System default".into(),
            };
            let selected_present = self.set.microphone.as_deref().is_some_and(|id| self.mics.iter().any(|d| d.id == id));
            add(&mic_menu, 100, &def_label, "", self.set.microphone.is_none() || !selected_present);
            if !self.mics.is_empty() {
                line(&mic_menu);
                for (idx, d) in self.mics.iter().enumerate() {
                    let on = self.set.microphone.as_deref() == Some(d.id.as_str());
                    add(&mic_menu, 101 + idx as isize, &d.name, "", on);
                }
            }
            sub(&m, "Microphone", &mic_menu);

            // Settings submenu
            let set_menu = NSMenu::new(self.m);
            set_menu.setAutoenablesItems(false);
            add(&set_menu, 6, "Computer sound", "", self.set.computer_sound);
            add(&set_menu, 7, "60 fps", "", self.set.fps == 60);
            add(&set_menu, 8, "Smaller files (HEVC)", "", self.set.smaller);
            add(&set_menu, 10, "Start at login", "", login::on());
            line(&set_menu);
            add(&set_menu, 9, "Custom vocabulary…", "", false);
            sub(&m, "Settings", &set_menu);
        }
        line(&m);
        add(&m, 20, "Quit", "", false);
        m
    }

    fn pick(&mut self, n: isize) {
        match n {
            1 => self.toggle(false),
            2 => self.toggle(true),
            3 => { let _ = std::fs::create_dir_all(&self.set.folder); let _ = Command::new("open").arg(&self.set.folder).spawn(); }
            4 => if self.session.is_none() && let Some(p) = launch(&["copylast"]) { self.watch(p) },
            6..=8 => {
                match n { 6 => self.set.computer_sound ^= true, 7 => self.set.fps = if self.set.fps == 60 { 30 } else { 60 }, _ => self.set.smaller ^= true }
                self.keep();
            }
            9 => self.open_names(),
            10 => {
                let next = !login::on();
                if let Err(e) = login::set(next) { log(&format!("start at login: {e}")) }
                self.set.start_at_login = Some(next);
                self.keep();
            }
            11 => self.send("pause"),
            13 => self.send("draw"),
            14 => { allowed::ask_screen(); settings_page("Privacy_ScreenCapture") }
            15 => settings_page("Privacy_Microphone"),
            20 => self.quit(),
            100 => {
                self.set.microphone = None;
                self.keep();
            }
            n if n >= 101 => {
                if let Some(d) = self.mics.get((n - 101) as usize) {
                    self.set.microphone = Some(d.id.clone());
                    self.keep();
                }
            }
            _ => {}
        }
    }

    fn keep(&self) { if let Err(e) = self.set.save() { log(&format!("settings: {e}")) } }

    // ---------------------------------------------------------------- names and jargon

    /// A small window with one name a line.
    fn open_names(&mut self) {
        let a = NSApplication::sharedApplication(self.m);
        #[allow(deprecated)]
        a.activateIgnoringOtherApps(true);
        if let Some((w, _)) = &self.names { return w.makeKeyAndOrderFront(None) }
        let (w, text) = names_window(self.m, &self.set.words, &self.target);
        w.center();
        w.makeKeyAndOrderFront(None);
        w.makeFirstResponder(Some(&text));
        self.names = Some((w, text));
    }

    fn save_names(&mut self) {
        let Some((w, text)) = self.names.take() else { return };
        self.set.words = words_from(&text.string().to_string());
        self.keep();
        w.setDelegate(None);
        w.close();
    }
}

fn names_window(m: MainThreadMarker, words: &[String], target: &Retained<Target>) -> (Retained<NSWindow>, Retained<NSTextView>) {
    let rect = |x: f64, y: f64, w: f64, h: f64| CGRect::new(CGPoint::new(x, y), CGSize::new(w, h));
    let w = NSPanel::initWithContentRect_styleMask_backing_defer(NSPanel::alloc(m), rect(0.0, 0.0, 380.0, 400.0), NSWindowStyleMask::Titled | NSWindowStyleMask::Closable, NSBackingStoreType::Buffered, false);
    unsafe { w.setReleasedWhenClosed(false) };
    w.setHidesOnDeactivate(false);
    w.setLevel(NSFloatingWindowLevel);
    w.setTitle(ns_string!("Custom vocabulary"));
    w.setDelegate(Some(ProtocolObject::from_ref(&**target)));
    let c = w.contentView().expect("a window has one");
    let label = NSTextField::wrappingLabelWithString(ns_string!("Optional: add names, code terms, or jargon (one per line) to help voice recognition spell them right."), m);
    label.setFrame(rect(16.0, 348.0, 348.0, 36.0));
    c.addSubview(&label);
    let scroll = NSTextView::scrollablePlainDocumentContentTextView(m);
    scroll.setFrame(rect(16.0, 60.0, 348.0, 280.0));
    scroll.setBorderType(NSBorderType::BezelBorder);
    let text = scroll.documentView().and_then(|d| d.downcast::<NSTextView>().ok()).expect("a text view");
    text.setFont(Some(&NSFont::systemFontOfSize(14.0)));
    text.setString(&NSString::from_str(&words.join("\n")));
    text.setAllowsUndo(true);
    // Names stay as they are typed.
    text.setAutomaticSpellingCorrectionEnabled(false);
    text.setAutomaticTextReplacementEnabled(false);
    text.setAutomaticQuoteSubstitutionEnabled(false);
    text.setAutomaticDashSubstitutionEnabled(false);
    c.addSubview(&scroll);
    let b = unsafe { NSButton::buttonWithTitle_target_action(ns_string!("Save"), Some(target), Some(sel!(save:)), m) };
    b.setFrame(rect(264.0, 14.0, 100.0, 32.0));
    // Return writes a new line, so Cmd+Return saves.
    b.setKeyEquivalent(ns_string!("\r"));
    b.setKeyEquivalentModifierMask(NSEventModifierFlags::Command);
    c.addSubview(&b);
    (Retained::into_super(w), text)
}

/// Without a menu of its own a program gets no Cmd+C and Cmd+V, although nobody ever sees this one.
fn edit_keys(m: MainThreadMarker, a: &NSApplication) {
    let (bar, holder, edit) = (NSMenu::new(m), NSMenuItem::new(m), NSMenu::new(m));
    for (name, what, key) in [("Undo", sel!(undo:), "z"), ("Cut", sel!(cut:), "x"), ("Copy", sel!(copy:), "c"), ("Paste", sel!(paste:), "v"), ("Select all", sel!(selectAll:), "a"), ("Close", sel!(performClose:), "w")] {
        unsafe { edit.addItemWithTitle_action_keyEquivalent(&NSString::from_str(name), Some(what), &NSString::from_str(key)) };
    }
    holder.setSubmenu(Some(&edit));
    bar.addItem(&holder);
    a.setMainMenu(Some(&bar));
}

/// The menu holds everything up while it is open, so nothing of the tray may be borrowed then.
fn open_menu() {
    let Some((m, i, menu)) = TRAY.with(|t| t.try_borrow_mut().ok().and_then(|mut t| t.as_mut().and_then(|t| Some((t.m, t.item.clone()?, t.menu()))))) else { return };
    i.setMenu(Some(&menu));
    if let Some(b) = i.button(m) { unsafe { b.performClick(None) } }
    i.setMenu(None);
}

/// Screen and microphone. A program that has run for a while is not told about changes, a new one is.
fn may() -> (bool, bool) {
    let r = std::env::current_exe().and_then(|e| Command::new(e).arg("allowed").output()).map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string());
    match r.as_deref().unwrap_or("").split_once(' ') { Some((s, m)) => (s == "1", m == "1"), None => (allowed::screen(), allowed::microphone()) }
}

fn settings_page(which: &str) {
    let _ = Command::new("open").arg(format!("x-apple.systempreferences:com.apple.preference.security?{which}")).spawn();
}

/// A ring with a dot in the menu bar's own ink; red and filled while recording, two bars while paused.
fn icon(phase: Phase) -> Retained<NSImage> {
    let red = matches!(phase, Phase::Starting | Phase::Recording);
    let draw = block2::RcBlock::new(move |r: CGRect| {
        let s = r.size.width;
        let round = |radius: f64| CGRect::new(CGPoint::new(s / 2.0 - radius, s / 2.0 - radius), CGSize::new(radius * 2.0, radius * 2.0));
        let ink = if red { NSColor::systemRedColor() } else if phase == Phase::Paused { NSColor::systemOrangeColor() } else { NSColor::blackColor() };
        ink.set();
        let ring = NSBezierPath::bezierPathWithOvalInRect(round(s * 0.38));
        ring.setLineWidth(s * 0.075);
        ring.stroke();
        if phase == Phase::Paused {
            for x in [0.36, 0.53] { NSBezierPath::fillRect(CGRect::new(CGPoint::new(s * x, s * 0.34), CGSize::new(s * 0.11, s * 0.32))) }
        } else { NSBezierPath::bezierPathWithOvalInRect(round(if red { s * 0.27 } else { s * 0.19 })).fill() }
        objc2::runtime::Bool::YES
    });
    let i = NSImage::imageWithSize_flipped_drawingHandler(CGSize::new(18.0, 18.0), false, &draw);
    i.setTemplate(!red && phase != Phase::Paused);
    i
}

fn launch(how: &[&str]) -> Option<Child> {
    let mut c = Command::new(std::env::current_exe().ok()?);
    c.args(how).args(test().unwrap_or_default().split('|').filter(|s| !s.is_empty())).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    c.spawn().inspect_err(|e| log(&format!("session: {e}"))).ok()
}

mod login {
    //! Starts the program with the Mac: a small file in the user's own LaunchAgents folder.
    use std::io::Result;
    use std::path::{Path, PathBuf};

    fn file() -> PathBuf {
        std::env::home_dir().unwrap_or_default().join("Library/LaunchAgents").join(format!("{}.plist", super::ID))
    }
    pub fn on() -> bool { file().exists() }
    pub fn set(on: bool) -> Result<()> { if on { write(&file(), &std::env::current_exe()?) } else { std::fs::remove_file(file()) } }

    fn write(file: &Path, program: &Path) -> Result<()> {
        if let Some(d) = file.parent() { std::fs::create_dir_all(d)? }
        let program = program.to_string_lossy().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
        std::fs::write(file, format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict>\n<key>Label</key><string>{}</string>\n<key>ProgramArguments</key><array><string>{program}</string><string>--tray</string></array>\n<key>RunAtLoad</key><true/>\n<key>LimitLoadToSessionType</key><string>Aqua</string>\n<key>ProcessType</key><string>Interactive</string>\n</dict></plist>\n", super::ID))
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_file_is_one_launchd_understands() {
            let f = std::env::temp_dir().join(format!("vrompt-login-{}.plist", std::process::id()));
            super::write(&f, std::path::Path::new("/Applications/A & B/vrompt")).unwrap();
            let o = std::process::Command::new("plutil").args(["-extract", "ProgramArguments", "json", "-o", "-"]).arg(&f).output().unwrap();
            std::fs::remove_file(&f).unwrap();
            assert_eq!(String::from_utf8_lossy(&o.stdout).trim().replace("\\/", "/"), r#"["/Applications/A & B/vrompt","--tray"]"#);
        }
    }
}
