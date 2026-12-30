//! What runs all the time: a tray icon and the global keys. It starts a session per recording.
use super::audio::{default_microphone_name, microphones};
use super::window::{front_window, make, personal};
use crate::settings::{APP, Settings, log};
use std::cell::RefCell;
use std::io::{BufRead, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::HiDpi::GetSystemMetricsForDpi;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

const TOGGLE: u32 = WM_APP + 1;
const QUIT: u32 = WM_APP + 2;
const ICON: u32 = WM_APP + 3;
const SESSION: u32 = WM_APP + 4;
const MAIN: i32 = 1;
const WINDOW: i32 = 2;
const PAUSE: i32 = 3;
const MARK: i32 = 4;
const DRAW: i32 = 5;

#[derive(PartialEq, Clone, Copy, Debug)]
enum Phase { Idle, Starting, Recording, Paused, Saving, Done }

struct Session { to: Option<ChildStdin>, child: Child }

struct Tray {
    hwnd: HWND,
    created: u32,
    set: Settings,
    key: String,
    session: Option<Session>,
    ready: Option<Child>,
    phase: Phase,
    number: usize,
    quitting: bool,
    icon: HICON,
    names: Option<(HWND, HWND)>,
}

thread_local! { static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) } }

/// A tray under test lives next to the real one.
fn test() -> Option<String> { std::env::var("VROMPT_TEST").ok() }
fn class() -> HSTRING { HSTRING::from(if test().is_some() { "VromptTrayTest" } else { "VromptTray" }) }

/// "Ctrl+Alt+V" to what Windows wants.
pub fn parse(key: &str) -> Option<(HOT_KEY_MODIFIERS, u32)> {
    let (mut m, mut vk) = (MOD_NOREPEAT, 0);
    for p in key.split('+').map(|p| p.trim().to_uppercase()) {
        match p.as_str() {
            "ALT" => m |= MOD_ALT,
            "CTRL" => m |= MOD_CONTROL,
            "SHIFT" => m |= MOD_SHIFT,
            "WIN" => m |= MOD_WIN,
            "PAUSE" => vk = VK_PAUSE.0 as u32,
            x if x.len() == 1 && x.as_bytes()[0].is_ascii_alphanumeric() => vk = x.as_bytes()[0] as u32,
            x => vk = x.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()).filter(|n| (1..=24).contains(n)).map(|n| 0x6F + n)?,
        }
    }
    (vk != 0).then_some((m, vk))
}

pub fn run(record_now: bool) -> i32 {
    unsafe {
        let one = CreateMutexW(None, true, &class());
        if one.is_err() || GetLastError() == ERROR_ALREADY_EXISTS {
            // Already running: the shortcut is just another way to press the key.
            if record_now { tell_running(TOGGLE) }
            return 0;
        }
        dark_menus();
        let Ok(hwnd) = make(PCWSTR(class().as_ptr()), proc, WS_EX_TOOLWINDOW, WS_POPUP, RECT::default(), None) else { return 1 };
        let mut t = Tray { hwnd, created: RegisterWindowMessageW(w!("TaskbarCreated")), set: Settings::load(), key: String::new(), session: None, ready: None, phase: Phase::Idle, number: 0, quitting: false, icon: HICON::default(), names: None };
        if test().is_none() && t.set.start_at_login.is_none() {
            start_with_windows(true);
            t.set.start_at_login = Some(true);
            if let Err(e) = t.set.save() { log(&format!("settings: {e}")) }
        }
        t.take_keys();
        t.show(NIM_ADD);
        log(&format!("tray started, key: {}", if t.key.is_empty() { "none free" } else { &t.key }));
        if record_now { t.toggle(false) } else { t.prepare() }
        TRAY.set(Some(t));
        let mut m = MSG::default();
        while GetMessageW(&mut m, None, 0, 0).as_bool() {
            let names = TRAY.with_borrow(|t| t.as_ref().and_then(|t| t.names));
            if let Some((h, _)) = names && IsDialogMessageW(h, &m).as_bool() { continue }
            let _ = TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        drop(one);
    }
    0
}

fn tell_running(what: u32) {
    unsafe { if let Ok(h) = FindWindowW(&class(), None) { let _ = PostMessageW(Some(h), what, WPARAM(0), LPARAM(0)); } }
}
pub fn quit_running() { tell_running(QUIT) }

/// The menu follows the dark mode; Windows has no official way to say so.
unsafe fn dark_menus() {
    use windows::Win32::System::LibraryLoader::*;
    unsafe {
        let Ok(u) = LoadLibraryW(w!("uxtheme")) else { return };
        if let Some(f) = GetProcAddress(u, windows::core::PCSTR(135 as _)) { std::mem::transmute::<_, extern "system" fn(i32) -> i32>(f)(1); }
        if let Some(f) = GetProcAddress(u, windows::core::PCSTR(136 as _)) { std::mem::transmute::<_, extern "system" fn()>(f)() }
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if m == ICON && l.0 as u32 & 0xFFFF == WM_CONTEXTMENU {
            menu(h, w.0 as i16 as i32, (w.0 >> 16) as i16 as i32);
            return LRESULT(0);
        }
        let done = TRAY.with(|t| {
            let Ok(mut t) = t.try_borrow_mut() else { return false };
            let Some(t) = t.as_mut() else { return false };
            if m == t.created { t.show(NIM_ADD); return true }
            match m {
                WM_HOTKEY => match w.0 as i32 {
                    MAIN => t.toggle(false),
                    WINDOW => t.toggle(true),
                    PAUSE => t.send("pause"),
                    MARK => t.send("mark"),
                    DRAW => t.send("draw"),
                    _ => {}
                },
                TOGGLE => t.toggle(false),
                QUIT => t.quit(),
                SESSION => t.news(w.0, l.0),
                ICON if matches!(l.0 as u32 & 0xFFFF, 0x400 | 0x401) => t.toggle(false), // click, or Enter on the icon
                WM_SETTINGCHANGE => { t.show(NIM_MODIFY); return false }
                WM_ENDSESSION if w.0 != 0 => t.quit(), // Windows is shutting down
                _ => return false,
            }
            true
        });
        if done { LRESULT(0) } else { DefWindowProcW(h, m, w, l) }
    }
}

impl Tray {
    fn recording(&self) -> bool { matches!(self.phase, Phase::Starting | Phase::Recording | Phase::Paused) }

    fn take_keys(&mut self) {
        let take = |id, k: &str| parse(k).is_some_and(|(m, vk)| unsafe { RegisterHotKey(Some(self.hwnd), id, m, vk) }.is_ok());
        self.key = [self.set.key.as_str(), "Ctrl+Alt+V", "Ctrl+Alt+Shift+R", "Pause"].into_iter().find(|k| take(MAIN, k) || { log(&format!("key {k} is taken")); false }).unwrap_or("").into();
        if !take(WINDOW, &self.set.window_key) { log(&format!("key {} is taken", self.set.window_key)) }
    }
    /// The other keys belong to other programs while nothing is recorded.
    fn more_keys(&self, on: bool) {
        for (id, k) in [(PAUSE, &self.set.pause_key), (MARK, &self.set.mark_key), (DRAW, &self.set.draw_key)] {
            unsafe {
                if !on { let _ = UnregisterHotKey(Some(self.hwnd), id); }
                else if parse(k).is_none_or(|(m, vk)| RegisterHotKey(Some(self.hwnd), id, m, vk).is_err()) { log(&format!("key {k} is taken")) }
            }
        }
    }

    fn toggle(&mut self, window: bool) {
        if self.quitting { return }
        if self.recording() {
            self.send("stop");
            self.phase = Phase::Saving;
            return self.show(NIM_MODIFY);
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
        self.show(NIM_MODIFY);
    }

    fn watch(&mut self, mut p: Child) {
        self.number += 1;
        let (n, h, out) = (self.number, self.hwnd.0 as isize, p.stdout.take());
        self.session = Some(Session { to: p.stdin.take(), child: p });
        std::thread::spawn(move || {
            let say = |what| unsafe { let _ = PostMessageW(Some(HWND(h as _)), SESSION, WPARAM(n), LPARAM(what)); };
            for s in out.into_iter().flat_map(|o| std::io::BufReader::new(o).lines().map_while(Result::ok)) {
                say(match s.split(' ').next() { Some("recording") => 1, Some("saving") => 2, Some("paused") => 5, _ => 3 });
            }
            say(4);
        });
    }

    fn prepare(&mut self) {
        // One session waits ready, so that a recording starts at once.
        if !self.quitting && self.ready.is_none() { self.ready = launch(&["session", "--standby"]) }
    }

    fn news(&mut self, who: usize, what: isize) {
        if who != self.number { return }
        self.phase = match what { 1 if self.phase != Phase::Saving => Phase::Recording, 5 => Phase::Paused, 2 => Phase::Saving, 3 => Phase::Done, 4 => Phase::Idle, _ => self.phase };
        if !self.recording() { self.more_keys(false) }
        if what == 4 {
            if let Some(mut s) = self.session.take() { let _ = s.child.wait(); }
            if self.quitting { return self.leave() }
            self.prepare();
        }
        self.show(NIM_MODIFY);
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
        unsafe { let _ = Shell_NotifyIconW(NIM_DELETE, &self.data()); }
        self.ready.take(); // its stdin ends, and so does it
        log("tray ended");
        unsafe { PostQuitMessage(0) }
    }

    // ---------------------------------------------------------------- icon

    fn data(&self) -> NOTIFYICONDATAW { NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, ..Default::default() } }

    fn show(&mut self, how: NOTIFY_ICON_MESSAGE) {
        unsafe {
            let size = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem());
            let Some(fresh) = icon(size, personal("SystemUsesLightTheme", 0) == 1, self.phase) else { return };
            let mut d = self.data();
            d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
            d.uCallbackMessage = ICON;
            d.hIcon = fresh;
            let tip = match self.phase { Phase::Paused => format!("Paused, {} goes on", self.set.pause_key), _ if self.recording() => format!("Recording, {} stops", self.key), _ if self.key.is_empty() => APP.into(), _ => format!("{APP}, {}", self.key) };
            for (a, b) in d.szTip.iter_mut().take(127).zip(tip.encode_utf16()) { *a = b }
            let _ = Shell_NotifyIconW(how, &d);
            if how == NIM_ADD { d.Anonymous.uVersion = NOTIFYICON_VERSION_4; let _ = Shell_NotifyIconW(NIM_SETVERSION, &d); }
            if !self.icon.is_invalid() { let _ = DestroyIcon(self.icon); }
            self.icon = fresh;
        }
    }
}

/// A ring with a dot in the taskbar's own ink; red and filled while recording, two bars while paused.
unsafe fn icon(size: i32, light: bool, phase: Phase) -> Option<HICON> {
    unsafe {
        let (map, bits) = super::paint::dib(size, size).ok()?;
        let s = size as f64;
        let (c, outer) = (s / 2.0, s * 0.44);
        let red = matches!(phase, Phase::Starting | Phase::Recording);
        let ink = match phase { _ if red => 0xFF5F57u32, Phase::Paused => 0xF5B400, _ if light => 0x1A1A1A, _ => 0xFFFFFF };
        for i in 0..size * size {
            let (x, y) = ((i % size) as f64 + 0.5 - c, (i / size) as f64 + 0.5 - c);
            let r = x.hypot(y);
            let ring = (outer - r + 0.5).clamp(0.0, 1.0) * (r - (outer - (s * 0.075).max(1.2)) + 0.5).clamp(0.0, 1.0);
            let mid = if phase == Phase::Paused { (s * 0.17 - y.abs() + 0.5).clamp(0.0, 1.0) * (s * 0.055 - (x.abs() - s * 0.11).abs() + 0.5).clamp(0.0, 1.0) } else { ((if red { outer * 0.66 } else { s * 0.22 }) - r + 0.5).clamp(0.0, 1.0) };
            let a = (ring.max(mid) * 255.0) as u32;
            let part = |shift: u32| (ink >> shift & 255) * a / 255;
            (bits as *mut u32).add(i as usize).write(a << 24 | part(16) << 16 | part(8) << 8 | part(0));
        }
        let mask = CreateBitmap(size, size, 1, 1, None);
        let i = CreateIconIndirect(&ICONINFO { fIcon: true.into(), hbmMask: mask, hbmColor: map, ..Default::default() }).ok();
        let _ = DeleteObject(map.into());
        let _ = DeleteObject(mask.into());
        i
    }
}

fn launch(how: &[&str]) -> Option<Child> {
    let mut c = Command::new(std::env::current_exe().ok()?);
    c.args(how).args(test().unwrap_or_default().split('|').filter(|s| !s.is_empty())).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    crate::os::no_window(&mut c);
    c.spawn().inspect_err(|e| log(&format!("session: {e}"))).ok()
}

// ---------------------------------------------------------------- menu

const RUN: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");

fn starts_with_windows() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, &HSTRING::from(APP), RRF_RT_REG_SZ, None, None, None).is_ok() }
}
fn start_with_windows(on: bool) {
    unsafe {
        if on {
            let v: Vec<u8> = format!("\"{}\" --tray\0", std::env::current_exe().unwrap_or_default().display()).encode_utf16().flat_map(u16::to_le_bytes).collect();
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN, &HSTRING::from(APP), REG_SZ.0, Some(v.as_ptr().cast()), v.len() as u32);
        } else { let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, &HSTRING::from(APP)); }
    }
}

unsafe fn menu(h: HWND, x: i32, y: i32) {
    unsafe {
        let Some((set, phase, key)) = TRAY.with_borrow(|t| t.as_ref().map(|t| (t.set.clone(), t.phase, t.key.clone()))) else { return };
        let Ok(m) = CreatePopupMenu() else { return };
        let busy = matches!(phase, Phase::Starting | Phase::Recording | Phase::Paused);
        let add = |menu: HMENU, id: usize, s: String, on: bool| {
            let _ = AppendMenuW(menu, if on { MF_CHECKED } else { MF_STRING }, id, &HSTRING::from(s));
        };
        let line = |menu: HMENU| { let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None); };
        let mics = if busy { Vec::new() } else { microphones() };
        if busy {
            add(m, 1, format!("Stop Recording\t{key}"), false);
            add(m, 13, format!("Freeze && Draw\t{}", set.draw_key), false);
            add(m, 11, format!("{}\t{}", if phase == Phase::Paused { "Resume" } else { "Pause" }, set.pause_key), false);
        } else {
            add(m, 1, format!("Record Screen\t{key}"), false);
            add(m, 2, format!("Record Window\t{}", set.window_key), false);
            line(m);
            add(m, 3, "Open Recordings".into(), false);
            add(m, 4, "Copy Last Recording".into(), false);
            line(m);

            if let Ok(mic_menu) = CreatePopupMenu() {
                let def_label = match default_microphone_name() {
                    Some(n) => format!("System default ({n})"),
                    None => "System default".into(),
                };
                let selected_present = set.microphone.as_deref().is_some_and(|id| mics.iter().any(|d| d.id == id));
                add(mic_menu, 100, def_label, set.microphone.is_none() || !selected_present);
                if !mics.is_empty() {
                    line(mic_menu);
                    for (idx, d) in mics.iter().enumerate() {
                        let on = set.microphone.as_deref() == Some(d.id.as_str());
                        add(mic_menu, 101 + idx, d.name.clone(), on);
                    }
                }
                let _ = AppendMenuW(m, MF_POPUP, mic_menu.0 as usize, &HSTRING::from("Microphone"));
            }

            if let Ok(set_menu) = CreatePopupMenu() {
                add(set_menu, 6, "Computer sound".into(), set.computer_sound);
                add(set_menu, 7, "60 fps".into(), set.fps == 60);
                add(set_menu, 8, "Smaller files (HEVC)".into(), set.smaller);
                add(set_menu, 10, "Start with Windows".into(), starts_with_windows());
                line(set_menu);
                add(set_menu, 9, "Custom vocabulary…".into(), false);
                let _ = AppendMenuW(m, MF_POPUP, set_menu.0 as usize, &HSTRING::from("Settings"));
            }
        }
        line(m);
        add(m, 20, "Quit".into(), false);
        let _ = SetForegroundWindow(h);
        let c = TrackPopupMenuEx(m, (TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON).0, x, y, h, None).0;
        let _ = DestroyMenu(m);
        let _ = PostMessageW(Some(h), WM_NULL, WPARAM(0), LPARAM(0));
        TRAY.with_borrow_mut(|t| {
            let Some(t) = t.as_mut() else { return };
            match c {
                1 => t.toggle(false),
                2 => t.toggle(true),
                3 => { let _ = std::fs::create_dir_all(&t.set.folder); let _ = Command::new("explorer.exe").arg(&t.set.folder).spawn(); }
                4 => if t.session.is_none() && let Some(p) = launch(&["copylast"]) { t.watch(p) },
                6..=8 => {
                    match c { 6 => t.set.computer_sound ^= true, 7 => t.set.fps = if t.set.fps == 60 { 30 } else { 60 }, _ => t.set.smaller ^= true }
                    if let Err(e) = t.set.save() { log(&format!("settings: {e}")) }
                }
                9 => names(t),
                10 => {
                    let next = !starts_with_windows();
                    start_with_windows(next);
                    t.set.start_at_login = Some(next);
                    if let Err(e) = t.set.save() { log(&format!("settings: {e}")) }
                }
                11 => t.send("pause"),
                13 => t.send("draw"),
                20 => t.quit(),
                100 => {
                    t.set.microphone = None;
                    if let Err(e) = t.set.save() { log(&format!("settings: {e}")) }
                }
                c if c >= 101 => {
                    if let Some(d) = mics.get((c - 101) as usize) {
                        t.set.microphone = Some(d.id.clone());
                        if let Err(e) = t.set.save() { log(&format!("settings: {e}")) }
                    }
                }
                _ => {}
            }
        });
    }
}

// ---------------------------------------------------------------- names and jargon

/// A small window with one name a line.
fn names(t: &mut Tray) {
    unsafe {
        if let Some((h, _)) = t.names { let _ = SetForegroundWindow(h); return }
        let k = GetDpiForSystem() as i32;
        let px = |d: i32| d * k / 96;
        let (w, h) = (px(380), px(420));
        let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
        let r = RECT { left: (sw - w) / 2, top: (sh - h) / 2, right: (sw + w) / 2, bottom: (sh + h) / 2 };
        let Ok(win) = make(w!("VromptNames"), names_proc, WS_EX_TOPMOST, WS_CAPTION | WS_SYSMENU, r, None) else { return };
        let _ = SetWindowTextW(win, w!("Custom vocabulary"));
        let mut c = RECT::default();
        let _ = GetClientRect(win, &mut c);
        let font = CreateFontW(-px(15), 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
        let child = |class: PCWSTR, text: &str, style: u32, id: isize, x: i32, y: i32, w: i32, h: i32| {
            let c = CreateWindowExW(if id == 100 { WS_EX_CLIENTEDGE } else { WINDOW_EX_STYLE(0) }, class, &HSTRING::from(text), WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style), x, y, w, h, Some(win), Some(HMENU(id as _)), None, None).unwrap_or_default();
            SendMessageW(c, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
            c
        };
        let m = px(14);
        child(w!("STATIC"), "Optional: add names, code terms, or jargon (one per line) to help voice recognition spell them right.", 0, 0, m, m, c.right - 2 * m, px(44));
        let edit = child(w!("EDIT"), &t.set.words.join("\r\n"), (ES_MULTILINE | ES_WANTRETURN | ES_AUTOVSCROLL) as u32 | WS_VSCROLL.0 | WS_TABSTOP.0, 100, m, m + px(44), c.right - 2 * m, c.bottom - px(120));
        child(w!("BUTTON"), "Save", WS_TABSTOP.0, 1, c.right - m - px(100), c.bottom - px(46), px(100), px(32));
        let _ = ShowWindow(win, SW_SHOW);
        let _ = SetForegroundWindow(win);
        let _ = SetFocus(Some(edit));
        t.names = Some((win, edit));
    }
}

unsafe extern "system" fn names_proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        match m {
            WM_COMMAND if w.0 & 0xFFFF == 1 => {
                let edit = TRAY.with_borrow(|t| t.as_ref().and_then(|t| t.names)).map_or(HWND::default(), |n| n.1);
                let mut b = vec![0u16; GetWindowTextLengthW(edit) as usize + 1];
                let n = GetWindowTextW(edit, &mut b) as usize;
                let words = crate::settings::words_from(&String::from_utf16_lossy(&b[..n]));
                TRAY.with_borrow_mut(|t| if let Some(t) = t {
                    t.set.words = words;
                    if let Err(e) = t.set.save() { log(&format!("settings: {e}")) }
                });
                let _ = DestroyWindow(h);
            }
            WM_COMMAND if w.0 & 0xFFFF == 2 => { let _ = DestroyWindow(h); } // Esc
            WM_CLOSE => { let _ = DestroyWindow(h); }
            WM_DESTROY => TRAY.with(|t| if let Ok(mut t) = t.try_borrow_mut() && let Some(t) = t.as_mut() { t.names = None }),
            _ => return DefWindowProcW(h, m, w, l),
        }
        LRESULT(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys() {
        assert_eq!(parse("Ctrl+Alt+V"), Some((MOD_NOREPEAT | MOD_CONTROL | MOD_ALT, b'V' as u32)));
        assert_eq!(parse("shift + f9").map(|k| k.1), Some(0x78));
        assert_eq!(parse("Pause").map(|k| k.1), Some(0x13));
        assert_eq!((parse("Ctrl+"), parse("Ctrl+Banana"), parse("")), (None, None, None));
    }
}
