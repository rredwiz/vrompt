//! Small helpers around windows, screens and the clipboard.
use std::path::Path;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, HSTRING, PCWSTR, Result, w};

pub type Proc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

pub fn make(class: PCWSTR, proc: Proc, ex: WINDOW_EX_STYLE, style: WINDOW_STYLE, r: RECT, cursor: Option<PCWSTR>) -> Result<HWND> {
    unsafe {
        let me = GetModuleHandleW(None)?;
        let c = WNDCLASSW { lpfnWndProc: Some(proc), hInstance: me.into(), lpszClassName: class, hCursor: LoadCursorW(None, cursor.unwrap_or(IDC_ARROW))?, hbrBackground: HBRUSH(6 as _), hIcon: LoadIconW(Some(me.into()), PCWSTR(1 as _)).unwrap_or_default(), ..Default::default() };
        RegisterClassW(&c); // a second time it is there already
        CreateWindowExW(ex, class, w!("Vrompt"), style, r.left, r.top, r.right - r.left, r.bottom - r.top, None, None, Some(me.into()), None)
    }
}

pub fn personal(name: &str, other: u32) -> u32 {
    let (mut v, mut n) = (other, 4u32);
    let ok = unsafe { RegGetValueW(HKEY_CURRENT_USER, w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), &HSTRING::from(name), RRF_RT_REG_DWORD, None, Some(&mut v as *mut _ as _), Some(&mut n)) };
    if ok.is_ok() { v } else { other }
}

/// The free part of a screen, and how much bigger things are drawn there.
pub fn screen(monitor: isize) -> (RECT, f32) {
    unsafe {
        let m = HMONITOR(monitor as _);
        let mut i = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut i);
        let (mut x, mut y) = (96, 96);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (i.rcMonitor, x as f32 / 96.0)
    }
}

/// Where a window is seen, without its shadow.
pub fn bounds(h: HWND) -> RECT {
    let mut r = RECT::default();
    unsafe {
        if DwmGetWindowAttribute(h, DWMWA_EXTENDED_FRAME_BOUNDS, &mut r as *mut _ as _, size_of::<RECT>() as u32).is_err() { let _ = GetWindowRect(h, &mut r); }
    }
    r
}

/// The window somebody works in: the topmost ordinary one. Also right after a click on the tray.
pub fn front_window() -> Option<isize> {
    unsafe extern "system" fn each(h: HWND, out: LPARAM) -> BOOL {
        unsafe {
            let mut cloaked = 0u32;
            let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as _, 4);
            let ex = WINDOW_EX_STYLE(GetWindowLongW(h, GWL_EXSTYLE) as u32);
            let mut name = [0u16; 64];
            let n = GetClassNameW(h, &mut name) as usize;
            let name = String::from_utf16_lossy(&name[..n]);
            let shell = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd", "NotifyIconOverflowWindow", "TopLevelWindowForOverflowXamlIsland", "XamlExplorerHostIslandWindow"];
            let r = bounds(h);
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() || cloaked != 0 || ex.contains(WS_EX_TOOLWINDOW) || ex.contains(WS_EX_NOACTIVATE) || ex.contains(WS_EX_TRANSPARENT) || shell.contains(&name.as_str()) || r.right - r.left < 100 || r.bottom - r.top < 60 {
                return true.into();
            }
            *(out.0 as *mut isize) = h.0 as isize;
            false.into()
        }
    }
    let mut found = 0isize;
    let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut found as *mut _ as isize)) };
    (found != 0).then_some(found)
}

// ---------------------------------------------------------------- clipboard

unsafe fn put(format: u32, data: &[u8]) -> Result<()> {
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), GlobalLock(h).cast(), data.len());
        let _ = GlobalUnlock(h);
        SetClipboardData(format, Some(HANDLE(h.0))).map(|_| ())
    }
}

/// What one Ctrl+V gives. Browsers and Electron programs only see the files when there are any, so the text goes along twice:
/// as a file, and as plain text for everything that pastes text.
pub fn copy(owner: HWND, files: &[&Path], text: &str) -> bool {
    unsafe {
        // Another program may hold the clipboard for a moment.
        let open = (0..60).any(|i| { if i > 0 { std::thread::sleep(std::time::Duration::from_millis(25)) } OpenClipboard(Some(owner)).is_ok() });
        if !open { return false }
        let wide = |s: &str| s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
        let mut drop = vec![0u8; 20];
        drop[0] = 20; // where the names begin
        drop[16] = 1; // unicode
        for f in files { drop.extend(wide(&f.to_string_lossy())) }
        drop.extend([0, 0]);
        let r = EmptyClipboard().and_then(|_| put(13, &wide(&text.replace('\n', "\r\n")))).and_then(|_| put(15, &drop))
            .and_then(|_| put(RegisterClipboardFormatW(w!("Preferred DropEffect")), &1u32.to_le_bytes())) // copy, never move
            // What was said stays on this computer, also when Windows syncs its clipboard.
            .and_then(|_| put(RegisterClipboardFormatW(w!("CanUploadToCloudClipboard")), &0u32.to_le_bytes()));
        let _ = CloseClipboard();
        r.is_ok()
    }
}
