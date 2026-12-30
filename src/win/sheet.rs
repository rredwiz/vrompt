//! The frozen picture on Windows with the Lightshot-style floating toolbar.
//! The overlay displays the toolbar and live annotations (excluded from capture via WDA_EXCLUDEFROMCAPTURE);
//! the video receives live annotations (while `pointer.draw()` renders the real live cursor on GPU);
//! and closing returns the pristine annotated screenshot + summary metadata.
use super::window::make;
use crate::draw::{Sheet, Tool};
use crate::still::Image;
use std::cell::RefCell;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Result, w};

struct Now {
    sheet: Sheet,
    seen: Image,
}
thread_local! { static NOW: RefCell<Option<Now>> = const { RefCell::new(None) } }

pub struct Overlay {
    hwnd: HWND,
    before: HWND,
}

fn point(l: LPARAM) -> (f32, f32) {
    (l.0 as i16 as f32 + 0.5, (l.0 >> 16) as i16 as f32 + 0.5)
}

unsafe fn repaint_if_dirty(h: HWND, n: &mut Now) {
    if std::mem::take(&mut n.sheet.dirty_overlay) {
        n.seen = n.sheet.overlay_frame();
        let _ = unsafe { InvalidateRect(Some(h), None, false) };
    }
}

unsafe extern "system" fn proc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe {
        if m == WM_SETCURSOR {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = ScreenToClient(h, &mut pt);
            let (over_bar, tool) = NOW
                .with_borrow(|n| n.as_ref().map(|n| (n.sheet.over_toolbar(pt.x as f32, pt.y as f32), n.sheet.tool)))
                .unwrap_or((false, Tool::Pen));
            let id = if over_bar {
                IDC_ARROW
            } else if tool == Tool::Text {
                IDC_IBEAM
            } else {
                IDC_CROSS
            };
            if let Ok(cur) = LoadCursorW(None, id) {
                SetCursor(Some(cur));
                return LRESULT(1);
            }
        }
        let done = NOW.with(|n| {
            let Ok(mut n) = n.try_borrow_mut() else { return false };
            let Some(n) = n.as_mut() else { return false };
            let (x, y) = point(l);
            match m {
                WM_LBUTTONDOWN => {
                    SetCapture(h);
                    let shift = w.0 & 4 != 0;
                    let ctrl = w.0 & 8 != 0;
                    n.sheet.mouse_down(x, y, shift, ctrl);
                    repaint_if_dirty(h, n);
                }
                WM_MOUSEMOVE => {
                    let shift = w.0 & 4 != 0;
                    n.sheet.mouse_move(x, y, shift);
                    repaint_if_dirty(h, n);
                }
                WM_LBUTTONUP => {
                    let _ = ReleaseCapture();
                    n.sheet.mouse_up();
                    repaint_if_dirty(h, n);
                }
                WM_RBUTTONDOWN => {
                    n.sheet.undo();
                    repaint_if_dirty(h, n);
                }
                WM_MOUSEWHEEL => {
                    let delta = ((w.0 >> 16) as i16) as f32 / 120.0;
                    n.sheet.scroll(delta);
                    repaint_if_dirty(h, n);
                }
                WM_KEYDOWN => {
                    let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
                    if w.0 == VK_ESCAPE.0 as usize {
                        n.sheet.escape();
                    } else if w.0 == VK_RETURN.0 as usize {
                        n.sheet.enter();
                    } else if w.0 == VK_BACK.0 as usize {
                        n.sheet.backspace();
                    } else if ctrl && w.0 == b'Z' as usize {
                        n.sheet.undo();
                    } else {
                        return false;
                    }
                    repaint_if_dirty(h, n);
                }
                WM_CHAR => {
                    if let Some(ch) = char::from_u32(w.0 as u32) && !ch.is_control() {
                        if n.sheet.is_typing() {
                            let mut buf = [0u8; 4];
                            n.sheet.type_text(ch.encode_utf8(&mut buf));
                        } else {
                            n.sheet.select_shortcut(ch);
                        }
                        repaint_if_dirty(h, n);
                    }
                }
                WM_CLOSE => n.sheet.done = true,
                WM_ERASEBKGND => {}
                WM_PAINT => {
                    let mut p = PAINTSTRUCT::default();
                    let dc = BeginPaint(h, &mut p);
                    let i = &n.seen;
                    let mut b = BITMAPINFO::default();
                    b.bmiHeader = BITMAPINFOHEADER {
                        biSize: size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: i.w as i32,
                        biHeight: -(i.h as i32),
                        biPlanes: 1,
                        biBitCount: 32,
                        ..Default::default()
                    };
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
            let mut sheet = Sheet::new(picture);
            sheet.dirty_overlay = false;
            let seen = sheet.overlay_frame();
            NOW.set(Some(Now { sheet, seen }));
            let before = GetForegroundWindow();
            let hwnd = make(w!("VromptSheet"), proc, WS_EX_TOPMOST | WS_EX_TOOLWINDOW, WS_POPUP, place, Some(IDC_CROSS))?;
            // The recording gets the clean drawing directly; the overlay (including toolbar) stays out of capture.
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            if !hidden {
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                let _ = SetFocus(Some(hwnd));
            }
            Ok(Overlay { hwnd, before })
        }
    }

    /// Returns a fresh video frame (live annotations, NO toolbar; Windows draws the live cursor on GPU) when drawing changed.
    pub fn news(&self) -> Option<Image> {
        NOW.with_borrow_mut(|n| {
            let n = n.as_mut()?;
            unsafe { repaint_if_dirty(self.hwnd, n) };
            n.sheet.dirty_cursor = false;
            if !std::mem::take(&mut n.sheet.dirty_canvas) {
                return None;
            }
            Some(n.sheet.video_frame(false))
        })
    }

    pub fn done(&self) -> bool {
        NOW.with_borrow(|n| n.as_ref().is_none_or(|n| n.sheet.done))
    }

    /// Closes the overlay and returns `(clean_annotated_image, had_annotations, annotation_summary)`.
    pub fn close(self) -> Option<(Image, bool, Vec<String>)> {
        unsafe {
            let _ = ReleaseCapture();
            let _ = SetForegroundWindow(self.before);
            let _ = DestroyWindow(self.hwnd);
        }
        NOW.take().map(|mut n| {
            n.sheet.commit_text();
            let drawn = n.sheet.has_annotations();
            let summary = n.sheet.summary();
            (n.sheet.picture(), drawn, summary)
        })
    }

    /// Tests: draws as the mouse would.
    pub fn pretend(&self) {
        let at = |x: isize, y: isize| LPARAM(y << 16 | x);
        let drag = |keys: usize, a, z| [(WM_LBUTTONDOWN, 1 | keys, a), (WM_MOUSEMOVE, 1 | keys, z), (WM_LBUTTONUP, keys, z)];
        for (m, w, l) in drag(8, at(24, 215), at(700, 246)).into_iter().chain(drag(4, at(980, 440), at(712, 256))) {
            unsafe { SendMessageW(self.hwnd, m, Some(WPARAM(w)), Some(l)) };
        }
    }
}
