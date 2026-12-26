//! The frozen picture on the screen, to draw on. What is drawn goes into the recording as well.
use crate::draw::{Sheet, Tool};
use crate::still::Image;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::*;
use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect};
use objc2_core_graphics::*;
use objc2_foundation::*;
use std::cell::RefCell;

/// Above everything, also the menu bar and full screen programs. The pill is one higher.
pub const LEVEL: isize = 1000;

struct Now { sheet: Sheet, dirty: bool, drawing: bool, done: bool }
thread_local! { static NOW: RefCell<Option<Now>> = const { RefCell::new(None) } }

define_class!(
    /// Takes the keys without taking the focus from the program in front.
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "VromptSheet"]
    struct Panel;
    impl Panel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool { true }
    }
);

struct Ivars { /** Pixels of the picture for one point on the screen. */ scale: f64 }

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
        #[unsafe(method(resetCursorRects))]
        fn cursors(&self) { self.addCursorRect_cursor(self.bounds(), &NSCursor::crosshairCursor()) }
        #[unsafe(method(mouseDown:))]
        fn down(&self, e: &NSEvent) {
            let (keys, (x, y)) = (e.modifierFlags(), self.point(e));
            let tool = if keys.contains(NSEventModifierFlags::Shift) { Tool::Arrow } else if keys.contains(NSEventModifierFlags::Control) { Tool::Box } else { Tool::Pen };
            with(|n| { n.sheet.begin(tool, x, y); n.drawing = true });
        }
        #[unsafe(method(mouseDragged:))]
        fn moved(&self, e: &NSEvent) {
            let (x, y) = self.point(e);
            with(|n| if n.drawing { n.sheet.to(x, y); n.dirty = true });
        }
        #[unsafe(method(mouseUp:))]
        fn up(&self, _: &NSEvent) { with(|n| if n.drawing { n.sheet.end(); (n.drawing, n.dirty) = (false, true) }) }
        #[unsafe(method(rightMouseDown:))]
        fn right(&self, _: &NSEvent) { with(|n| if !n.drawing { n.sheet.undo(); n.dirty = true }) }
        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) { self.pressed(e) }
        /// Cmd with a key arrives here first.
        #[unsafe(method(performKeyEquivalent:))]
        fn command(&self, e: &NSEvent) -> bool { self.pressed(e); true }
    }
);

fn with(f: impl FnOnce(&mut Now)) { NOW.with_borrow_mut(|n| if let Some(n) = n { f(n) }) }

impl Paper {
    fn pressed(&self, e: &NSEvent) {
        let command = e.modifierFlags().intersects(NSEventModifierFlags::Command | NSEventModifierFlags::Control);
        match e.keyCode() {
            53 | 36 | 76 => with(|n| n.done = true), // Esc, Return
            _ if command && e.charactersIgnoringModifiers().is_some_and(|c| c.to_string().eq_ignore_ascii_case("z")) => with(|n| { n.sheet.undo(); n.dirty = true }),
            _ => {}
        }
    }
    fn point(&self, e: &NSEvent) -> (f32, f32) {
        let (p, k) = (self.convertPoint_fromView(e.locationInWindow(), None), self.ivars().scale);
        ((p.x * k) as f32, (p.y * k) as f32)
    }
    fn show(&self, i: &Image) {
        let Some(l) = self.layer() else { return };
        let map = picture(i);
        unsafe { l.setContents(map.as_deref().map(|m| { let o: &AnyObject = m.as_ref(); o })) };
    }
}

pub fn picture(i: &Image) -> Option<CFRetained<CGImage>> {
    let data = CFData::from_bytes(&i.data);
    let from = CGDataProvider::with_cf_data(Some(&data));
    #[allow(deprecated)]
    let how = CGBitmapInfo(CGImageAlphaInfo::NoneSkipFirst.0 | CGBitmapInfo::ByteOrder32Little.0);
    unsafe { CGImage::new(i.w, i.h, 8, 32, i.w * 4, CGColorSpace::with_name(Some(kCGColorSpaceSRGB)).as_deref(), how, from.as_deref(), std::ptr::null(), false, CGColorRenderingIntent::RenderingIntentDefault) }
}

pub struct Overlay { panel: Retained<Panel>, paper: Retained<Paper> }

impl Overlay {
    /// `place`: where that picture was taken on the screen, counted from the bottom. `hidden`: tests.
    pub fn open(m: MainThreadMarker, picture: Image, mut place: CGRect, hidden: bool) -> Overlay {
        if hidden { place.origin = CGPoint::new(-9000.0, 0.0) }
        let scale = picture.w as f64 / place.size.width;
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel: Retained<Panel> = unsafe { msg_send![Panel::alloc(m), initWithContentRect: place, styleMask: style, backing: NSBackingStoreType::Buffered, defer: false] };
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setLevel(LEVEL);
        panel.setHidesOnDeactivate(false);
        panel.setAnimationBehavior(NSWindowAnimationBehavior::None);
        panel.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::Stationary | NSWindowCollectionBehavior::FullScreenAuxiliary);
        let paper = Paper::alloc(m).set_ivars(Ivars { scale });
        let paper: Retained<Paper> = unsafe { msg_send![super(paper), initWithFrame: CGRect::new(CGPoint::ZERO, place.size)] };
        paper.setWantsLayer(true);
        paper.show(&picture);
        panel.setContentView(Some(&paper));
        panel.makeFirstResponder(Some(&paper));
        NOW.set(Some(Now { sheet: Sheet::new(picture), dirty: false, drawing: false, done: false }));
        panel.orderFrontRegardless();
        if !hidden { panel.makeKeyWindow() }
        Overlay { panel, paper }
    }

    /// The new picture if something was drawn since the last time.
    pub fn news(&self) -> Option<Image> {
        let i = NOW.with_borrow_mut(|n| n.as_mut().and_then(|n| std::mem::take(&mut n.dirty).then(|| n.sheet.picture())))?;
        self.paper.show(&i);
        Some(i)
    }
    pub fn done(&self) -> bool { NOW.with_borrow(|n| n.as_ref().is_none_or(|n| n.done)) }

    /// The finished picture, and whether there is anything on it.
    pub fn close(self) -> Option<(Image, bool)> {
        self.panel.orderOut(None);
        self.panel.close();
        NOW.take().map(|n| (n.sheet.picture(), !n.sheet.shapes.is_empty()))
    }

    /// Tests: draws as the mouse would, a box around one line and an arrow to it.
    pub fn pretend(&self) {
        let high = self.paper.bounds().size.height;
        let drag = |keys: NSEventModifierFlags, a: (f64, f64), z: (f64, f64)| for (kind, (x, y)) in [(NSEventType::LeftMouseDown, a), (NSEventType::LeftMouseDragged, z), (NSEventType::LeftMouseUp, z)] {
            let e = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(kind, CGPoint::new(x, high - y), keys, 0.0, self.panel.windowNumber(), None, 0, 1, 1.0);
            if let Some(e) = e { self.panel.sendEvent(&e) }
        };
        drag(NSEventModifierFlags::Control, (24.0, 215.0), (700.0, 246.0));
        drag(NSEventModifierFlags::Shift, (980.0, 440.0), (712.0, 256.0));
    }

    /// Tests: a key, as the keyboard would send it.
    pub fn press(&self, code: u16) {
        let e = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(NSEventType::KeyDown, CGPoint::ZERO, NSEventModifierFlags::empty(), 0.0, self.panel.windowNumber(), None, ns_string!("\u{1b}"), ns_string!("\u{1b}"), false, code);
        if let Some(e) = e { self.panel.sendEvent(&e) }
    }
}
