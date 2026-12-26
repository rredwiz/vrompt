//! The frozen picture on the screen, to draw on. What is drawn goes into the recording as well.
use super::window::make;
use crate::draw::{Sheet, Tool};
use crate::still::Image;
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

struct Now { sheet: Sheet, seen: Image, dirty: bool, drawing: bool, done: bool }
thread_local! { static NOW: RefCell<Option<Now>> = const { RefCell::new(None) } }

pub struct Overlay { hwnd: HWND, before: HWND }

fn point(l: LPARAM) -> (f32, f32) { (l.0 as i16 as f32 + 0.5, (l.0 >> 16) as i16 as f32 + 0.5) }

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        let done = NOW.with(|n| {
            let Ok(mut n) = n.try_borrow_mut() else { return false };
            let Some(n) = n.as_mut() else { return false };
            let (x, y) = point(l);
            match m {
                WM_LBUTTONDOWN => {
                    SetCapture(h);
                    let tool = if w.0 & 4 != 0 { Tool::Arrow } else if w.0 & 8 != 0 { Tool::Box } else { Tool::Pen }; // Shift, Ctrl
                    n.sheet.begin(tool, x, y);
                    n.drawing = true;
                }
                WM_MOUSEMOVE if n.drawing => { n.sheet.to(x, y); n.dirty = true }
                WM_LBUTTONUP if n.drawing => { let _ = ReleaseCapture(); n.sheet.end(); (n.drawing, n.dirty) = (false, true) }
                WM_RBUTTONDOWN if !n.drawing => { n.sheet.undo(); n.dirty = true }
                WM_KEYDOWN if w.0 == VK_ESCAPE.0 as usize || w.0 == VK_RETURN.0 as usize => n.done = true,
                WM_KEYDOWN if w.0 == b'Z' as usize && GetKeyState(VK_CONTROL.0 as i32) < 0 => { n.sheet.undo(); n.dirty = true }
                WM_CLOSE => n.done = true,
                WM_ERASEBKGND => {}
                WM_PAINT => {
                    let mut p = PAINTSTRUCT::default();
                    let dc = BeginPaint(h, &mut p);
                    let i = &n.seen;
                    let mut b = BITMAPINFO::default();
                    b.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: i.w as i32, biHeight: -(i.h as i32), biPlanes: 1, biBitCount: 32, ..Default::default() };
                    SetDIBitsToDevice(dc, 0, 0, i.w as u32, i.h as u32, 0, 0, 0, i.h as u32, i.data.as_ptr().cast(), &b, DIB_RGB_COLORS);
                    let _ = EndPaint(h, &p);
                }
                _ => return false,
            }
            true
        });
        if done { LRESULT((m == WM_ERASEBKGND) as isize) } else { DefWindowProcW(h, m, w, l) }
    }
}

impl Overlay {
    /// `place`: where that picture was taken on the screen. `hidden`: tests.
    pub fn open(picture: Image, place: RECT, hidden: bool) -> Result<Overlay> {
        unsafe {
            NOW.set(Some(Now { sheet: Sheet::new(picture.clone()), seen: picture, dirty: false, drawing: false, done: false }));
            let before = GetForegroundWindow();
            let hwnd = make(w!("VromptSheet"), proc, WS_EX_TOPMOST | WS_EX_TOOLWINDOW, WS_POPUP, place, Some(IDC_CROSS))?;
            // The recording gets the drawing directly; the screen behind it stays bare.
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            if !hidden {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                let _ = SetFocus(Some(hwnd));
            }
            Ok(Overlay { hwnd, before })
        }
    }

    /// The new picture if something was drawn since the last time.
    pub fn news(&self) -> Option<Image> {
        NOW.with_borrow_mut(|n| {
            let n = n.as_mut()?;
            if !std::mem::take(&mut n.dirty) { return None }
            n.seen = n.sheet.picture();
            let _ = unsafe { InvalidateRect(Some(self.hwnd), None, false) };
            Some(n.seen.clone())
        })
    }
    pub fn done(&self) -> bool { NOW.with_borrow(|n| n.as_ref().is_none_or(|n| n.done)) }

    /// The finished picture, and whether there is anything on it.
    pub fn close(self) -> Option<(Image, bool)> {
        unsafe {
            let _ = ReleaseCapture();
            let _ = SetForegroundWindow(self.before);
            let _ = DestroyWindow(self.hwnd);
        }
        NOW.take().map(|n| (n.sheet.picture(), !n.sheet.shapes.is_empty()))
    }

    /// Tests: draws as the mouse would.
    pub fn pretend(&self) {
        let at = |x: isize, y: isize| LPARAM(y << 16 | x);
        let drag = |keys: usize, a, z| [(WM_LBUTTONDOWN, 1 | keys, a), (WM_MOUSEMOVE, 1 | keys, z), (WM_LBUTTONUP, keys, z)];
        // A box around one line, and an arrow to it.
        for (m, w, l) in drag(8, at(24, 215), at(700, 246)).into_iter().chain(drag(4, at(980, 440), at(712, 256))) {
            unsafe { SendMessageW(self.hwnd, m, Some(WPARAM(w)), Some(l)) };
        }
    }
}
