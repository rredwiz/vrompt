use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub fn now() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{}-{:02}-{:02} {:02}:{:02}:{:02}.{:03}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds)
}

pub fn set_low_priority(low: bool) {
    let _ = unsafe { SetPriorityClass(GetCurrentProcess(), if low { BELOW_NORMAL_PRIORITY_CLASS } else { NORMAL_PRIORITY_CLASS }) };
}

pub fn leave_now() -> ! {
    let _ = unsafe { TerminateProcess(GetCurrentProcess(), 0) };
    std::process::exit(0)
}

pub fn no_window(c: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    c.creation_flags(CREATE_NO_WINDOW.0);
}

/// Something fills a whole screen and has the focus: a game, or a film. Not the desktop itself.
pub fn game_on_screen() -> bool {
    unsafe {
        if SHQueryUserNotificationState() == Ok(QUNS_RUNNING_D3D_FULL_SCREEN) {
            return true;
        }
        let w = GetForegroundWindow();
        if w.is_invalid() || w == GetShellWindow() || w == GetDesktopWindow() {
            return false;
        }
        let mut name = [0u16; 32];
        let n = GetClassNameW(w, &mut name) as usize;
        if ["WorkerW", "Progman"].contains(&String::from_utf16_lossy(&name[..n]).as_str()) {
            return false;
        }
        let (mut r, mut m) = (RECT::default(), MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() });
        let _ = GetWindowRect(w, &mut r);
        // A maximised window reaches over the edges too, but it has a title bar.
        GetWindowLongW(w, GWL_STYLE) as u32 & WS_CAPTION.0 != WS_CAPTION.0
            && GetMonitorInfoW(MonitorFromWindow(w, MONITOR_DEFAULTTONEAREST), &mut m).as_bool()
            && r.left <= m.rcMonitor.left && r.top <= m.rcMonitor.top && r.right >= m.rcMonitor.right && r.bottom >= m.rcMonitor.bottom
    }
}
