//! The frozen picture on macOS with the Lightshot-style floating toolbar.
//! The overlay displays the toolbar and live annotations; the video receives live annotations + moving cursor (no toolbar);
//! and closing returns the pristine annotated screenshot + summary metadata.
use crate::draw::{Sheet, Tool};
use crate::still::Image;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::*;
use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect};
use objc2_core_graphics::*;
use objc2_foundation::*;
use std::cell::RefCell;

/// Above everything, also the menu bar and full screen programs. The pill is one higher.
pub const LEVEL: isize = 1000;

thread_local! { static SHEET: RefCell<Option<Sheet>> = const { RefCell::new(None) } }

define_class!(
    /// Takes keyboard & mouse events without pulling focus away from the underlying app's state.
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "VromptSheet"]
    struct Panel;
    impl Panel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool { true }
    }
);

struct Ivars {
    /// Pixels of the picture for one point on the screen.
    scale: f64,
}

define_class!(
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "VromptPaper"]
    #[ivars = Ivars]
    struct Paper;
    impl Paper {
        #[unsafe(method(isFlipped))]
        fn flipped(&self) -> bool { true }
        #[unsafe(method(acceptsFirstResponder))]
        fn first(&self) -> bool { true }
        #[unsafe(method(acceptsFirstMouse:))]
        fn first_mouse(&self, _: Option<&NSEvent>) -> bool { true }
        #[unsafe(method(mouseDown:))]
        fn down(&self, e: &NSEvent) {
            let (keys, (x, y)) = (e.modifierFlags(), self.point(e));
            let shift = keys.contains(NSEventModifierFlags::Shift);
            let ctrl = keys.contains(NSEventModifierFlags::Control);
            with(|s| s.mouse_down(x, y, shift, ctrl));
            self.refresh_now();
            self.update_cursor(x, y);
        }
        #[unsafe(method(mouseDragged:))]
        fn dragged(&self, e: &NSEvent) {
            let (keys, (x, y)) = (e.modifierFlags(), self.point(e));
            let shift = keys.contains(NSEventModifierFlags::Shift);
            with(|s| s.mouse_move(x, y, shift));
            self.refresh_now();
        }
        #[unsafe(method(mouseMoved:))]
        fn moved(&self, e: &NSEvent) {
            let (x, y) = self.point(e);
            with(|s| s.mouse_move(x, y, false));
            self.refresh_now();
            self.update_cursor(x, y);
        }
        #[unsafe(method(mouseUp:))]
        fn up(&self, e: &NSEvent) {
            let (x, y) = self.point(e);
            with(|s| s.mouse_up());
            self.refresh_now();
            self.update_cursor(x, y);
        }
        #[unsafe(method(rightMouseDown:))]
        fn right(&self, _: &NSEvent) {
            with(|s| s.undo());
            self.refresh_now();
        }
        #[unsafe(method(scrollWheel:))]
        fn scroll(&self, e: &NSEvent) {
            let dy = e.scrollingDeltaY() as f32;
            if dy.abs() > 0.01 {
                with(|s| s.scroll(dy));
                self.refresh_now();
            }
        }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) { self.pressed(e) }
        /// Cmd with a key arrives here first.
        #[unsafe(method(performKeyEquivalent:))]
        fn command(&self, e: &NSEvent) -> bool {
            let cmd = e.modifierFlags().intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control);
            if cmd && e.charactersIgnoringModifiers().is_some_and(|c| c.to_string().eq_ignore_ascii_case("z")) {
                with(|s| s.undo());
                self.refresh_now();
                true
            } else {
                false
            }
        }
    }
);

fn with<R>(f: impl FnOnce(&mut Sheet) -> R) -> Option<R> {
    SHEET.with_borrow_mut(|s| s.as_mut().map(f))
}

impl Paper {
    fn pressed(&self, e: &NSEvent) {
        let flags = e.modifierFlags();
        let command = flags.intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control);
        match e.keyCode() {
            53 => { with(|s| s.escape()); }       // Esc
            36 | 76 => { with(|s| s.enter()); }   // Return / Numpad Enter
            51 => { with(|s| s.backspace()); }    // Backspace
            _ if command && e.charactersIgnoringModifiers().is_some_and(|c| c.to_string().eq_ignore_ascii_case("z")) => {
                with(|s| s.undo());
            }
            _ => {
                if !command && let Some(chars) = e.characters() {
                    let text = chars.to_string();
                    with(|s| {
                        if s.is_typing() {
                            s.type_text(&text);
                        } else if let Some(ch) = text.chars().next() {
                            s.select_shortcut(ch);
                        }
                    });
                } else {
                    return;
                }
            }
        }
        self.refresh_now();
    }

    fn point(&self, e: &NSEvent) -> (f32, f32) {
        let (p, k) = (self.convertPoint_fromView(e.locationInWindow(), None), self.ivars().scale);
        ((p.x * k) as f32, (p.y * k) as f32)
    }

    fn update_cursor(&self, x: f32, y: f32) {
        let (over_bar, tool) = with(|s| (s.over_toolbar(x, y), s.tool)).unwrap_or((false, Tool::Pen));
        let cursor = if over_bar {
            NSCursor::arrowCursor()
        } else if tool == Tool::Text {
            NSCursor::IBeamCursor()
        } else {
            NSCursor::crosshairCursor()
        };
        cursor.set();
    }

    fn refresh_now(&self) {
        let img = with(|s| std::mem::take(&mut s.dirty_overlay).then(|| s.overlay_frame())).flatten();
        if let Some(i) = img {
            self.show(&i);
        }
    }

    fn show(&self, i: &Image) {
        let Some(l) = self.layer() else { return };
        let map = picture(i);
        unsafe {
            l.setContents(map.as_deref().map(|m| {
                let o: &AnyObject = m.as_ref();
                o
            }))
        };
    }
}

pub fn picture(i: &Image) -> Option<CFRetained<CGImage>> {
    let data = CFData::from_bytes(&i.data);
    let from = CGDataProvider::with_cf_data(Some(&data));
    #[allow(deprecated)]
    let how = CGBitmapInfo(CGImageAlphaInfo::NoneSkipFirst.0 | CGBitmapInfo::ByteOrder32Little.0);
    unsafe {
        CGImage::new(
            i.w,
            i.h,
            8,
            32,
            i.w * 4,
            CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).as_deref(),
            how,
            from.as_deref(),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

pub struct Overlay {
    panel: Retained<Panel>,
    paper: Retained<Paper>,
}

impl Overlay {
    /// `place`: where that picture was taken on the screen, counted from the bottom. `hidden`: tests.
    pub fn open(m: MainThreadMarker, picture: Image, mut place: CGRect, hidden: bool) -> Overlay {
        if hidden {
            place.origin = CGPoint::new(-9000.0, 0.0);
        }
        let scale = picture.w as f64 / place.size.width;
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel: Retained<Panel> = unsafe {
            msg_send![Panel::alloc(m), initWithContentRect: place, styleMask: style, backing: NSBackingStoreType::Buffered, defer: false]
        };
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setLevel(LEVEL);
        panel.setHidesOnDeactivate(false);
        panel.setAcceptsMouseMovedEvents(true);
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        panel.setCollectionBehavior(
            NSWindowCollectionBehavior::CanJoinAllSpaces
                | NSWindowCollectionBehavior::Stationary
                | NSWindowCollectionBehavior::FullScreenAuxiliary,
        );
        let paper = Paper::alloc(m).set_ivars(Ivars { scale });
        let paper: Retained<Paper> = unsafe { msg_send![super(paper), initWithFrame: CGRect::new(CGPoint::ZERO, place.size)] };
        paper.setWantsLayer(true);
        let tracking = unsafe {
            NSTrackingArea::initWithRect_options_owner_userInfo(
                NSTrackingArea::alloc(),
                CGRect::ZERO,
                NSTrackingAreaOptions::MouseMoved | NSTrackingAreaOptions::ActiveAlways | NSTrackingAreaOptions::InVisibleRect,
                Some(&paper),
                None,
            )
        };
        paper.addTrackingArea(&tracking);
        let sheet = Sheet::new(picture);
        let first_overlay = sheet.overlay_frame();
        SHEET.set(Some(sheet));
        paper.show(&first_overlay);
        panel.setContentView(Some(&paper));
        panel.makeFirstResponder(Some(&paper));
        panel.orderFrontRegardless();
        if !hidden {
            panel.makeKeyWindow();
            NSCursor::crosshairCursor().set();
        }
        Overlay { panel, paper }
    }

    /// Returns a fresh video frame (annotations + live cursor, NO toolbar) whenever drawing or cursor moved.
    pub fn news(&self) -> Option<Image> {
        self.paper.refresh_now();
        with(|s| {
            let changed = std::mem::take(&mut s.dirty_canvas) | std::mem::take(&mut s.dirty_cursor);
            changed.then(|| s.video_frame(true))
        })
        .flatten()
    }

    pub fn done(&self) -> bool {
        SHEET.with_borrow(|s| s.as_ref().is_none_or(|s| s.done))
    }

    /// Closes the overlay and returns `(clean_annotated_image, had_annotations, annotation_summary)`.
    pub fn close(self) -> Option<(Image, bool, Vec<String>)> {
        self.panel.orderOut(None);
        self.panel.close();
        NSCursor::arrowCursor().set();
        SHEET.take().map(|mut s| {
            s.commit_text();
            let drawn = s.has_annotations();
            let summary = s.summary();
            (s.picture(), drawn, summary)
        })
    }

    /// Tests: draws as the mouse would, a box around one line and an arrow to it.
    pub fn pretend(&self) {
        let high = self.paper.bounds().size.height;
        let drag = |keys: NSEventModifierFlags, a: (f64, f64), z: (f64, f64)| {
            for (kind, (x, y)) in [(NSEventType::LeftMouseDown, a), (NSEventType::LeftMouseDragged, z), (NSEventType::LeftMouseUp, z)] {
                let e = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
                    kind,
                    CGPoint::new(x, high - y),
                    keys,
                    0.0,
                    self.panel.windowNumber(),
                    None,
                    0,
                    1,
                    1.0,
                );
                if let Some(e) = e {
                    self.panel.sendEvent(&e);
                }
            }
        };
        drag(NSEventModifierFlags::Control, (24.0, 215.0), (700.0, 246.0));
        drag(NSEventModifierFlags::Shift, (980.0, 440.0), (712.0, 256.0));
    }

    /// Tests: a key, as the keyboard would send it.
    pub fn press(&self, code: u16) {
        let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
            NSEventType::KeyDown,
            CGPoint::ZERO,
            NSEventModifierFlags::empty(),
            0.0,
            self.panel.windowNumber(),
            None,
            ns_string!("\u{1b}"),
            ns_string!("\u{1b}"),
            false,
            code,
        );
        if let Some(e) = e {
            self.panel.sendEvent(&e);
        }
    }
}
