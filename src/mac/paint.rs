//! What is drawn into the recorded picture: the running time, and for tests the whole picture.
use super::eye::{Picture, blank, bytes};
use crate::words::clock;
use objc2_core_foundation::*;
use objc2_core_graphics::*;
use objc2_core_text::*;
use std::ffi::c_void;

/// Core Graphics on memory in the order blue, green, red, unused. The first line in memory is the top one.
unsafe fn canvas(mem: *mut c_void, w: usize, h: usize, stride: usize) -> CFRetained<CGContext> {
    #[allow(deprecated)]
    let order = CGBitmapInfo::ByteOrder32Little.0;
    unsafe {
        let space = CGColorSpace::with_name(Some(kCGColorSpaceSRGB));
        CGBitmapContextCreate(mem, w, h, 8, stride, space.as_deref(), CGImageAlphaInfo::PremultipliedFirst.0 | order).expect("a canvas")
    }
}

fn line(s: &str, font: &CTFont, c: [f64; 4]) -> CFRetained<CTLine> {
    unsafe {
        let ink = CGColor::new_srgb(c[0], c[1], c[2], c[3]);
        let look = super::encode::dict(&[(kCTFontAttributeName, font), (kCTForegroundColorAttributeName, &ink)]);
        let s = CFAttributedString::new(None, Some(&CFString::from_str(s)), Some(&look)).expect("a text");
        CTLine::with_attributed_string(&s)
    }
}

/// The running time in the bottom left corner of the video, the same clock as in the text.
#[derive(Default)]
pub struct Stamp { made: Option<(i64, usize)>, w: usize, h: usize, gap: usize, data: Vec<u8> }

impl Stamp {
    pub fn due(&self, seconds: f64) -> bool { self.made.is_none_or(|m| m.0 != seconds as i64) }

    /// `mem`: a picture of `w` times `h`, `stride` bytes a line.
    pub unsafe fn draw(&mut self, mem: *mut u8, w: usize, h: usize, stride: usize, seconds: f64) {
        let key = (seconds as i64, h);
        if self.made != Some(key) { self.make(seconds, h); self.made = Some(key) }
        if self.gap + self.w > w || self.gap + self.h > h { return }
        for y in 0..self.h {
            let to = unsafe { std::slice::from_raw_parts_mut(mem.add((h - self.gap - self.h + y) * stride + self.gap * 4), self.w * 4) };
            for (t, s) in to.as_chunks_mut::<4>().0.iter_mut().zip(self.data[y * self.w * 4..].as_chunks::<4>().0) {
                for i in 0..3 { t[i] = s[i] + (t[i] as u32 * (255 - s[3] as u32) / 255) as u8 }
            }
        }
    }

    fn make(&mut self, seconds: f64, h: usize) {
        let em = (h as f64 * 0.02).max(10.0); // 22 at 1080
        let font = objc2_app_kit::NSFont::monospacedDigitSystemFontOfSize_weight(em, unsafe { objc2_app_kit::NSFontWeightSemibold });
        let font: &CTFont = unsafe { &*objc2::rc::Retained::as_ptr(&font).cast() };
        let l = line(&clock(seconds), font, [1.0, 1.0, 1.0, 0.95]);
        let (mut up, mut down) = (0.0, 0.0);
        let wide = unsafe { l.typographic_bounds(&mut up, &mut down, std::ptr::null_mut()) };
        let pad = (em * 0.35).round();
        (self.w, self.h, self.gap) = ((wide.ceil() + 2.0 * pad) as usize, (em * 1.33).ceil() as usize, (em * 0.6).round() as usize);
        self.data = vec![0; self.w * self.h * 4];
        unsafe {
            let c = canvas(self.data.as_mut_ptr().cast(), self.w, self.h, self.w * 4);
            let r = CGRect::new(CGPoint::ZERO, CGSize::new(self.w as f64, self.h as f64));
            let round = CGPath::with_rounded_rect(r, em * 0.3, em * 0.3, std::ptr::null());
            CGContext::add_path(Some(&c), Some(&round));
            CGContext::set_rgb_fill_color(Some(&c), 0.0, 0.0, 0.0, 0.55);
            CGContext::fill_path(Some(&c));
            CGContext::set_text_position(Some(&c), pad, ((self.h as f64 - up - down) / 2.0 + down).round());
            l.draw(&c);
        }
    }
}

/// Rasterizes a single line of text at `px` pixels into an anti-aliased alpha mask `(width, height, alpha)`.
pub fn rasterize_text(text: &str, px: f32) -> Option<(usize, usize, Vec<u8>)> {
    if text.is_empty() {
        return None;
    }
    let em = (px as f64).max(10.0);
    let font = objc2_app_kit::NSFont::systemFontOfSize_weight(em, unsafe { objc2_app_kit::NSFontWeightSemibold });
    let font: &CTFont = unsafe { &*objc2::rc::Retained::as_ptr(&font).cast() };
    let l = line(text, font, [1.0, 1.0, 1.0, 1.0]);
    let (mut up, mut down) = (0.0, 0.0);
    let wide = unsafe { l.typographic_bounds(&mut up, &mut down, std::ptr::null_mut()) };
    let w = (wide.ceil() as usize + 4).max(1);
    let h = ((up + down).ceil() as usize + 4).max(1);
    let mut bgra = vec![0u8; w * h * 4];
    unsafe {
        let c = canvas(bgra.as_mut_ptr().cast(), w, h, w * 4);
        CGContext::set_text_position(Some(&c), 2.0, down.ceil() + 2.0);
        l.draw(&c);
    }
    let alpha = bgra.chunks_exact(4).map(|p| p[3]).collect();
    Some((w, h, alpha))
}

/// Tests: a page of code instead of the screen. It is drawn once; scrolling only moves it, so that the measured work is the recorder's.
pub struct Page { w: usize, h: usize, row: usize, all: Vec<u8> }

const ROWS: usize = 240;

impl Page {
    /// As large as that screen, or what VROMPT_MADE says ("1920x1080").
    pub fn new(display: u32) -> Page {
        let (w, h) = std::env::var("VROMPT_MADE").ok().and_then(|s| s.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)))).unwrap_or_else(|| super::window::pixels(display));
        let k = (h as f64 / 1080.0).max(0.25);
        let (row, stride) = ((22.0 * k).round() as usize, w * 4);
        let mut all = vec![0u8; stride * row * ROWS];
        unsafe {
            let c = canvas(all.as_mut_ptr().cast(), w, row * ROWS, stride);
            CGContext::set_rgb_fill_color(Some(&c), 0.08, 0.09, 0.12, 1.0);
            CGContext::fill_rect(Some(&c), CGRect::new(CGPoint::ZERO, CGSize::new(w as f64, (row * ROWS) as f64)));
            let font = CTFont::with_name(&CFString::from_static_str("Menlo"), 16.0 * k, std::ptr::null());
            for n in 0..ROWS {
                let text = format!("{n:5}  {}let value_{} = compute({}, \"{}\"); // {}", "    ".repeat(n * 7 % 4), n * 31 % 97, n * n % 1000, ["menu", "water", "shadow", "door"][n % 4], n * 7919 % 100_003);
                let ink = [[0.8, 0.85, 0.9, 1.0], [0.5, 0.8, 0.6, 1.0], [0.9, 0.7, 0.4, 1.0], [0.6, 0.7, 1.0, 1.0]][n % 4];
                CGContext::set_text_position(Some(&c), 30.0 * k, ((ROWS - 1 - n) * row) as f64 + 6.0 * k);
                line(&text, &font, ink).draw(&c);
            }
        }
        Page { w, h, row, all }
    }
    pub fn size(&self) -> (usize, usize) { (self.w, self.h) }

    pub fn picture(&self, step: i64) -> Result<Picture, String> {
        let p = blank(self.w, self.h)?;
        let from = step as usize * self.row / 6;
        bytes(&p.0, true, |mem, stride| for y in 0..self.h {
            let at = (from + y) % (self.row * ROWS) * self.w * 4;
            unsafe { std::ptr::copy_nonoverlapping(self.all[at..].as_ptr(), mem.add(y * stride), self.w * 4) }
        })?;
        Ok(p)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_time_stands_in_the_corner_and_nowhere_else() {
        let (w, h) = (640, 360);
        let mut b = vec![100u8; w * h * 4];
        let mut s = Stamp::default();
        assert!(s.due(0.0));
        unsafe { s.draw(b.as_mut_ptr(), w, h, w * 4, 7.9) };
        assert!(!s.due(7.0) && s.due(8.0));
        let touched: Vec<(usize, usize)> = (0..w * h).filter(|i| b[i * 4] != 100).map(|i| (i % w, i / w)).collect();
        assert!(touched.len() > 200 && touched.iter().all(|&(x, y)| x < 80 && y > h - 30));
        assert!(b.iter().any(|&v| v > 230), "white figures");
    }
}
