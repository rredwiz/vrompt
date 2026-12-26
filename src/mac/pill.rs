//! The pill at the top of the screen: the system's own frosted glass in a panel that takes no focus and no clicks. The recorder
//! leaves it out of the picture.
use crate::words::clock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::*;
use objc2_quartz_core::*;

const H: f64 = 40.0;
const MAX_TEXT: f64 = 420.0;
const MAX_WIDTH: f64 = 640.0;
const TOP: f64 = 56.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Sign { Plain, Good, Bad }

pub struct Pill {
    pub panel: Retained<NSPanel>,
    screen: CGRect,
    recording: Retained<NSView>,
    status: Retained<NSView>,
    text_box: Retained<NSView>,
    fade: Retained<CAGradientLayer>,
    time_v: Retained<NSTextField>,
    text_v: Retained<NSTextField>,
    warn_v: Retained<NSTextField>,
    status_v: Retained<NSTextField>,
    sign_v: Retained<NSImageView>,
    bars: Vec<Retained<CALayer>>,
    accent: Retained<NSColor>,
    caution: Retained<NSColor>,
    width: f64,
    text_w: f64,
    drawn: f64,
    time: String,
    words: String,
    warning: String,
    jitter: u32,
    /// A status has the pill; words that still come in must not widen it.
    busy: bool,
}

fn rect(x: f64, y: f64, w: f64, h: f64) -> CGRect { CGRect::new(CGPoint::new(x, y), CGSize::new(w, h)) }
fn rgb(c: u32) -> Retained<NSColor> { let p = |s: u32| (c >> s & 255) as f64 / 255.0; NSColor::colorWithSRGBRed_green_blue_alpha(p(16), p(8), p(0), 1.0) }

/// Everything `f` changes on an animator happens in this time.
fn smoothly(ms: u32, f: impl FnOnce()) {
    NSAnimationContext::beginGrouping();
    let c = NSAnimationContext::currentContext();
    c.setDuration(ms as f64 / 1000.0);
    c.setTimingFunction(Some(&CAMediaTimingFunction::functionWithControlPoints(0.1, 0.9, 0.2, 1.0)));
    f();
    NSAnimationContext::endGrouping();
}

impl Pill {
    /// `screen`: counted from the bottom.
    pub fn new(m: MainThreadMarker, screen: CGRect, dark: Option<bool>) -> Pill {
        let style = NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel;
        let panel = NSPanel::initWithContentRect_styleMask_backing_defer(NSPanel::alloc(m), rect(0.0, 0.0, 120.0, H), style, NSBackingStoreType::Buffered, false);
        unsafe { panel.setReleasedWhenClosed(false) };
        panel.setOpaque(false);
        panel.setBackgroundColor(Some(&NSColor::clearColor()));
        panel.setHasShadow(true);
        panel.setIgnoresMouseEvents(true);
        panel.setHidesOnDeactivate(false);
        panel.setLevel(super::sheet::LEVEL + 1);
        panel.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::Stationary | NSWindowCollectionBehavior::FullScreenAuxiliary | NSWindowCollectionBehavior::IgnoresCycle);
        panel.setAlphaValue(0.0);
        if let Some(d) = dark { panel.setAppearance(NSAppearance::appearanceNamed(unsafe { if d { NSAppearanceNameDarkAqua } else { NSAppearanceNameAqua } }).as_deref()) }
        let names = unsafe { NSArray::from_slice(&[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]) };
        let dark = panel.effectiveAppearance().bestMatchFromAppearancesWithNames(&names).is_some_and(|n| &*n == unsafe { NSAppearanceNameDarkAqua });

        let glass = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(m), rect(0.0, 0.0, 120.0, H));
        glass.setMaterial(NSVisualEffectMaterial::Popover);
        glass.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
        glass.setState(NSVisualEffectState::Active);
        glass.setMaskImage(Some(&capsule()));
        glass.setWantsLayer(true);
        let grow = NSAutoresizingMaskOptions::ViewWidthSizable;
        let inside = || { let v = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, 120.0, H)); v.setAutoresizingMask(grow); v.setWantsLayer(true); v };
        let (tint, recording, status, edge) = (inside(), inside(), inside(), inside());
        if let Some(l) = tint.layer() { l.setBackgroundColor(Some(&NSColor::colorWithWhite_alpha(if dark { 0.17 } else { 0.965 }, if dark { 0.7 } else { 0.6 }).CGColor())) }
        status.setAlphaValue(0.0);
        if let Some(l) = edge.layer() {
            l.setCornerRadius(H / 2.0);
            l.setBorderWidth(0.5);
            l.setBorderColor(Some(&NSColor::colorWithWhite_alpha(if dark { 1.0 } else { 0.0 }, if dark { 0.2 } else { 0.12 }).CGColor()));
        }

        // recording: dot, time, voice, words
        let layer = recording.layer().expect("a layer");
        let block = |x: f64, y: f64, w: f64, h: f64, c: &NSColor| {
            let l = CALayer::new();
            l.setFrame(rect(x, y, w, h));
            l.setCornerRadius(w / 2.0);
            l.setBackgroundColor(Some(&c.CGColor()));
            layer.addSublayer(&l);
            l
        };
        block(18.0, (H - 9.0) / 2.0, 9.0, 9.0, &rgb(if dark { 0xFF5F57 } else { 0xD13438 }));
        let toward = if dark { NSColor::whiteColor() } else { NSColor::blackColor() };
        let accent = NSColor::controlAccentColor().blendedColorWithFraction_ofColor(if dark { 0.35 } else { 0.25 }, &toward).unwrap_or_else(NSColor::controlAccentColor);
        // The same ink on every background; the system's own label colours shine through.
        let ink = |strength: f64| NSColor::colorWithSRGBRed_green_blue_alpha(dark as u8 as f64, dark as u8 as f64, dark as u8 as f64, strength);
        let bars: Vec<_> = (0..4).map(|_| { let b = block(0.0, (H - 16.0) / 2.0, 3.0, 16.0, &accent); b.setTransform(CATransform3D::new_scale(1.0, 0.2, 1.0)); b }).collect();
        let label = |font: &NSFont, ink: &NSColor| { let t = NSTextField::labelWithString(ns_string!(""), m); t.setFont(Some(font)); t.setTextColor(Some(ink)); t };
        let (plain, strong) = (NSFont::systemFontOfSize(14.0), NSFont::monospacedDigitSystemFontOfSize_weight(14.0, unsafe { NSFontWeightSemibold }));
        let (time_v, status_v) = (label(&strong, &ink(if dark { 1.0 } else { 0.9 })), label(&strong, &ink(if dark { 1.0 } else { 0.9 })));
        let (text_v, warn_v) = (label(&plain, &ink(if dark { 0.78 } else { 0.62 })), label(&plain, &accent));
        warn_v.setAlphaValue(0.0);
        let text_box = NSView::initWithFrame(NSView::alloc(m), rect(0.0, 0.0, MAX_TEXT, H));
        text_box.setWantsLayer(true);
        if let Some(l) = text_box.layer() { l.setMasksToBounds(true) }
        text_box.addSubview(&text_v);
        text_box.addSubview(&warn_v);
        // The oldest words melt away on the left.
        let fade = CAGradientLayer::new();
        fade.setFrame(rect(0.0, 0.0, MAX_TEXT, H));
        fade.setStartPoint(CGPoint::new(0.0, 0.5));
        fade.setEndPoint(CGPoint::new(48.0 / MAX_TEXT, 0.5));
        let ends = [NSColor::clearColor().CGColor(), NSColor::blackColor().CGColor()];
        let ends: Vec<&AnyObject> = ends.iter().map(|c| { let c: &objc2_core_graphics::CGColor = c; c.as_ref() }).collect();
        unsafe { fade.setColors(Some(&NSArray::from_slice(&ends))) };
        recording.addSubview(&time_v);
        recording.addSubview(&text_box);

        // instead of it: a sign and a few words
        let sign_v = NSImageView::initWithFrame(NSImageView::alloc(m), rect(17.0, (H - 20.0) / 2.0, 20.0, 20.0));
        status.addSubview(&sign_v);
        status.addSubview(&status_v);
        for v in [&tint, &recording, &status, &edge] { glass.addSubview(v) }
        panel.setContentView(Some(&glass));

        let mut me = Pill { panel, screen, recording, status, text_box, fade, time_v, text_v, warn_v, status_v, sign_v, bars, accent, caution: rgb(if dark { 0xFCE100 } else { 0x9D5D00 }), width: 0.0, text_w: 0.0, drawn: 0.0, time: String::new(), words: String::new(), warning: String::new(), jitter: 7, busy: false };
        me.set_time(0.0);
        me.resize(false);
        me
    }

    fn frame(&self, w: f64, up: f64) -> CGRect {
        let s = self.screen;
        rect((s.origin.x + (s.size.width - w) / 2.0).round(), s.origin.y + s.size.height - TOP - H + up, w, H)
    }

    /// Puts a text into its label, in the middle of the pill's height, and returns its width.
    fn say(&self, v: &NSTextField, s: &str, x: f64) -> f64 {
        v.setStringValue(&NSString::from_str(s));
        v.sizeToFit();
        let f = v.frame().size;
        v.setFrame(rect(x, ((H - f.height) / 2.0).round(), f.width, f.height));
        f.width
    }

    // ---------------------------------------------------------------- what it can show

    pub fn appear(&self) {
        self.panel.setFrame_display(self.frame(self.width, 10.0), true);
        self.raise();
        smoothly(200, || {
            let a = self.panel.animator();
            a.setAlphaValue(1.0);
            a.setFrame_display(self.frame(self.width, 0.0), true);
        });
    }
    pub fn vanish(&self) { smoothly(160, || self.panel.animator().setAlphaValue(0.0)) }
    /// Stay above whatever came up in the meantime.
    pub fn raise(&self) { self.panel.orderFrontRegardless() }

    pub fn set_time(&mut self, seconds: f64) {
        let s = clock(seconds);
        if s == self.time { return }
        let grew = s.len() != self.time.len();
        self.say(&self.time_v, &s, 35.0);
        self.time = s;
        if grew { self.resize(true) }
    }

    pub fn set_level(&mut self, v: f32) {
        CATransaction::begin();
        CATransaction::setAnimationDuration(0.09);
        for (i, b) in self.bars.iter().enumerate() {
            self.jitter = self.jitter.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let shape = if i == 1 || i == 2 { 1.0 } else { 0.62 };
            let to = (0.2 + v * shape * (0.8 + 0.4 * (self.jitter >> 16) as f32 / 65536.0)).clamp(0.2, 1.0);
            b.setTransform(CATransform3D::new_scale(1.0, to as f64, 1.0));
        }
        CATransaction::commit();
    }

    pub fn set_words(&mut self, s: &str) {
        if s == self.words { return }
        self.words = s.into();
        if self.warning.is_empty() { self.draw_words() }
    }

    /// A few words in place of what was said: no microphone, "Marked". Empty takes them away.
    pub fn warn(&mut self, s: &str, good: bool) {
        if s == self.warning { return }
        self.warning = s.into();
        let on = !s.is_empty();
        if on {
            self.warn_v.setTextColor(Some(if good { &self.accent } else { &self.caution }));
            let w = self.say(&self.warn_v, s, 0.0);
            self.text_w = self.text_w.max(w.ceil().min(MAX_TEXT));
            self.melt(false);
            self.resize(true);
        } else { self.draw_words() }
        smoothly(150, || {
            self.warn_v.animator().setAlphaValue(on as u8 as f64);
            self.text_v.animator().setAlphaValue(!on as u8 as f64);
        });
        for b in &self.bars { b.setOpacity(if on && !good { 0.35 } else { 1.0 }) }
    }

    fn melt(&self, on: bool) { if let Some(l) = self.text_box.layer() { unsafe { l.setMask(on.then_some(&**self.fade)) } } }

    fn draw_words(&mut self) {
        if self.words.is_empty() { return }
        let w = self.say(&self.text_v, &self.words, 0.0);
        let over = w > MAX_TEXT;
        let want = MAX_TEXT.min(w.ceil());
        if want > self.text_w { self.text_w = want; self.resize(true) }
        self.melt(over);
        // New words slide in instead of jumping.
        let moved = if over { (w - self.drawn.max(MAX_TEXT)).clamp(0.0, 160.0) } else { 0.0 };
        self.drawn = w;
        if over {
            let y = self.text_v.frame().origin.y;
            self.text_v.setFrameOrigin(CGPoint::new(MAX_TEXT - w + moved, y));
            if moved > 1.0 { smoothly(200, || self.text_v.animator().setFrameOrigin(CGPoint::new(MAX_TEXT - w, y))) }
        }
    }

    /// "Saving…", "Paused", "Copied, press ⌘V", or what went wrong. `symbol`: a name from Apple's SF Symbols, or nothing.
    pub fn status(&mut self, symbol: &str, s: &str, sign: Sign) {
        let x = if symbol.is_empty() { 0.0 } else { 26.0 };
        let i = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(symbol), None);
        self.sign_v.setImage(i.as_deref());
        self.sign_v.setContentTintColor(Some(match sign { Sign::Good => &self.accent, Sign::Bad => &self.caution, Sign::Plain => &self.accent }));
        let w = self.say(&self.status_v, s, 16.0 + x);
        self.busy = true;
        self.set_width(16.0 + x + w + 18.0, true);
        self.swap(true);
    }
    /// Back from a status to the running recording.
    pub fn go_on(&mut self) {
        self.busy = false;
        self.swap(false);
        self.resize(true);
    }
    fn swap(&self, status: bool) {
        smoothly(150, || {
            self.recording.animator().setAlphaValue(!status as u8 as f64);
            self.status.animator().setAlphaValue(status as u8 as f64);
        });
    }

    fn resize(&mut self, animate: bool) {
        let mut x = 35.0 + self.time_v.frame().size.width + 10.0;
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        for (i, b) in self.bars.iter().enumerate() { b.setPosition(CGPoint::new(x + 1.5 + i as f64 * 5.0, H / 2.0)) }
        CATransaction::commit();
        x += 4.0 * 3.0 + 3.0 * 2.0;
        self.text_box.setFrameOrigin(CGPoint::new(x + 10.0, 0.0));
        if self.busy { return }
        self.set_width(if self.text_w > 0.0 { x + 10.0 + self.text_w + 20.0 } else { x + 18.0 }, animate);
    }

    fn set_width(&mut self, w: f64, animate: bool) {
        let w = (w / 2.0).ceil() * 2.0;
        let w = w.min(MAX_WIDTH);
        if w == self.width { return }
        self.width = w;
        let f = self.frame(w, 0.0);
        if animate { smoothly(200, || self.panel.animator().setFrame_display(f, true)) } else { self.panel.setFrame_display(f, true) }
    }
}

/// The pill's outline, to be stretched in the middle. The glass and the shadow follow it.
fn capsule() -> Retained<NSImage> {
    let size = CGSize::new(H + 1.0, H + 1.0);
    let draw = block2::RcBlock::new(|r: CGRect| {
        NSColor::blackColor().set();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(r, H / 2.0, H / 2.0).fill();
        objc2::runtime::Bool::YES
    });
    let i = NSImage::imageWithSize_flipped_drawingHandler(size, false, &draw);
    i.setCapInsets(NSEdgeInsets { top: H / 2.0, left: H / 2.0, bottom: H / 2.0, right: H / 2.0 });
    // "Stretch"; the bindings have the Intel value for both kinds of Mac.
    i.setResizingMode(NSImageResizingMode(cfg!(target_arch = "aarch64") as isize));
    i
}
