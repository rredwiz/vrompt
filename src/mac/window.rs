//! Small helpers around windows, screens and the clipboard.
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::*;
use objc2_core_foundation::*;
use objc2_core_graphics::*;
use objc2_foundation::*;
use std::path::Path;

pub fn screen_under_mouse() -> isize {
    let at = CGEvent::location(CGEvent::new(None).as_deref());
    let (mut id, mut n) = (0, 0);
    let r = unsafe { CGGetDisplaysWithPoint(at, 1, &mut id, &mut n) };
    (if r == CGError::Success && n > 0 { id } else { CGMainDisplayID() }) as isize
}

/// A screen's size in real pixels.
pub fn pixels(display: u32) -> (usize, usize) {
    let m = CGDisplayCopyDisplayMode(display);
    (CGDisplayMode::pixel_width(m.as_deref()).max(2), CGDisplayMode::pixel_height(m.as_deref()).max(2))
}

/// AppKit counts from the bottom of the first screen, everything else from its top.
pub fn turned(r: CGRect) -> CGRect {
    let all = CGDisplayBounds(CGMainDisplayID()).size.height;
    CGRect::new(CGPoint::new(r.origin.x, all - r.origin.y - r.size.height), r.size)
}

/// Where a screen is, counted from the bottom.
pub fn screen(display: isize) -> CGRect { turned(CGDisplayBounds(display as u32)) }

struct Seen { id: isize, owner: i32, layer: i32, alpha: f64, place: CGRect }

fn list(how: CGWindowListOption, id: u32) -> Vec<Seen> {
    let Some(a) = CGWindowListCopyWindowInfo(how, id) else { return vec![] };
    let a: &NSArray<NSDictionary<NSString, NSObject>> = unsafe { &*(CFRetained::as_ptr(&a).as_ptr() as *const _) };
    a.iter().filter_map(|w| unsafe {
        let get = |k: &CFString| w.objectForKey(&*(k as *const CFString).cast::<NSString>());
        let number = |k: &CFString| get(k).and_then(|v| v.downcast::<NSNumber>().ok());
        let mut place = CGRect::ZERO;
        CGRectMakeWithDictionaryRepresentation(Some(&*Retained::as_ptr(&get(kCGWindowBounds)?).cast()), &mut place);
        Some(Seen { id: number(kCGWindowNumber)?.integerValue(), owner: number(kCGWindowOwnerPID)?.intValue(), layer: number(kCGWindowLayer)?.intValue(), alpha: number(kCGWindowAlpha)?.doubleValue(), place })
    }).collect()
}

fn one(id: isize) -> Option<Seen> { list(CGWindowListOption::OptionIncludingWindow, id as u32).into_iter().find(|w| w.id == id) }

/// The program a window belongs to; none if it is gone.
pub fn owner(id: isize) -> Option<i32> { one(id).map(|w| w.owner) }

/// Where a window is, counted from the top.
pub fn bounds(id: isize) -> Option<CGRect> { one(id).map(|w| w.place) }

/// The screen most of it is on.
pub fn screen_of(r: CGRect) -> isize {
    let (mut id, mut n) = (0, 0);
    let mid = CGPoint::new(r.origin.x + r.size.width / 2.0, r.origin.y + r.size.height / 2.0);
    let ok = unsafe { CGGetDisplaysWithPoint(mid, 1, &mut id, &mut n) } == CGError::Success;
    (if ok && n > 0 { id } else { CGMainDisplayID() }) as isize
}

/// The window somebody works in: the topmost ordinary one.
pub fn front_window() -> Option<isize> {
    let me = std::process::id() as i32;
    list(CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements, 0).iter()
        .find(|w| w.layer == 0 && w.owner != me && w.alpha > 0.0 && w.place.size.width >= 100.0 && w.place.size.height >= 60.0).map(|w| w.id)
}

/// "Ctrl+Cmd+V" the way the Mac writes it.
pub fn shown(key: &str) -> String {
    key.split('+').map(|p| match p.trim().to_uppercase().as_str() {
        "CTRL" | "CONTROL" => "⌃".into(), "ALT" | "OPTION" => "⌥".into(), "SHIFT" => "⇧".into(), "CMD" | "COMMAND" => "⌘".into(), x => x.to_string(),
    }).collect()
}

/// What one Cmd+V gives. Browsers and Electron programs take the files; a terminal or a text field takes the text, which lies
/// beside the first file.
pub fn copy(to: &NSPasteboard, files: &[&Path], text: &str) -> bool {
    // What was said stays on this computer, also when the clipboard is shared with an iPhone.
    to.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    let all: Vec<Retained<ProtocolObject<dyn NSPasteboardWriting>>> = files.iter().enumerate().map(|(i, f)| {
        let item = NSPasteboardItem::init(NSPasteboardItem::alloc());
        unsafe {
            if i == 0 { item.setString_forType(&NSString::from_str(text), NSPasteboardTypeString); }
            if let Some(u) = NSURL::fileURLWithPath(&NSString::from_str(&f.to_string_lossy())).absoluteString() { item.setString_forType(&u, NSPasteboardTypeFileURL); }
        }
        ProtocolObject::from_retained(item)
    }).collect();
    to.writeObjects(&NSArray::from_retained_slice(&all))
}

pub fn clipboard() -> Retained<NSPasteboard> { NSPasteboard::generalPasteboard() }

/// This program as one without a place in the Dock.
pub fn app() -> (MainThreadMarker, Retained<NSApplication>) {
    let m = MainThreadMarker::new().expect("the main thread");
    let a = NSApplication::sharedApplication(m);
    a.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    (m, a)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn keys_as_the_mac_writes_them() {
        assert_eq!(shown("Ctrl+Cmd+V"), "⌃⌘V");
        assert_eq!(shown("shift + F9"), "⇧F9");
    }
    /// On a clipboard of its own; the real one is never touched.
    #[test]
    fn files_and_text_together() {
        let p = NSPasteboard::pasteboardWithUniqueName();
        assert!(copy(&p, &[Path::new("/tmp/a b.mp4"), Path::new("/tmp/a b.txt")], "0:01 Hello."));
        let items = p.pasteboardItems().unwrap();
        let url = |i: usize| items.objectAtIndex(i).stringForType(unsafe { NSPasteboardTypeFileURL }).unwrap().to_string();
        assert_eq!((items.count(), url(0), url(1)), (2, "file:///tmp/a%20b.mp4".into(), "file:///tmp/a%20b.txt".into()));
        assert_eq!(p.stringForType(unsafe { NSPasteboardTypeString }).unwrap().to_string(), "0:01 Hello.");
        p.clearContents();
    }
}
