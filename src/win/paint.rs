//! What is drawn into the recorded picture: the mouse pointer and the running time.
use crate::words::clock;
use std::collections::HashMap;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{Interface, Result, w};
use windows_numerics::Vector2;

pub fn colour(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F { D2D1_COLOR_F { r, g, b, a } }
pub fn rect(left: f32, top: f32, w: f32, h: f32) -> D2D_RECT_F { D2D_RECT_F { left, top, right: left + w, bottom: top + h } }

/// A 32-bit picture that GDI can draw on.
pub unsafe fn dib(w: i32, h: i32) -> Result<(HBITMAP, *mut u8)> {
    unsafe {
        let mut i = BITMAPINFO::default();
        i.bmiHeader = BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() };
        let mut p = std::ptr::null_mut();
        let b = CreateDIBSection(None, &i, DIB_RGB_COLORS, &mut p, None, 0)?;
        Ok((b, p.cast()))
    }
}

/// Direct2D on a Direct3D texture.
pub unsafe fn canvas(device: &ID3D11Device, on: &ID3D11Texture2D) -> Result<ID2D1DeviceContext> {
    unsafe {
        let d = D2D1CreateDevice(&device.cast::<IDXGIDevice>()?, None)?;
        let c = d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        let p = D2D1_BITMAP_PROPERTIES1 { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_IGNORE }, dpiX: 96.0, dpiY: 96.0, bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, ..Default::default() };
        let b = c.CreateBitmapFromDxgiSurface(&on.cast::<IDXGISurface>()?, Some(&p))?;
        c.SetTarget(&b);
        c.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        Ok(c)
    }
}

/// Screen capture leaves the mouse pointer out; this draws it back in. Games that hide it stay without.
pub struct Pointer {
    d2d: ID2D1DeviceContext,
    known: HashMap<isize, Option<(ID2D1Bitmap1, i32, i32)>>,
    now: (bool, isize, i32, i32),
}

impl Pointer {
    pub fn new(device: &ID3D11Device, on: &ID3D11Texture2D) -> Result<Self> {
        Ok(Pointer { d2d: unsafe { canvas(device, on)? }, known: HashMap::new(), now: (false, 0, 0, 0) })
    }
    pub fn visible(&self) -> bool { self.now.0 }

    /// Did it move? `screen`: the part of the desktop that is recorded.
    pub fn look(&mut self, screen: &RECT) -> bool {
        let mut c = CURSORINFO { cbSize: size_of::<CURSORINFO>() as u32, ..Default::default() };
        let ok = unsafe { GetCursorInfo(&mut c) }.is_ok() && c.flags.0 & 1 != 0 && !c.hCursor.is_invalid();
        let p = c.ptScreenPos;
        let near = p.x > screen.left - 64 && p.y > screen.top - 64 && p.x < screen.right + 64 && p.y < screen.bottom + 64;
        let was = std::mem::replace(&mut self.now, if ok && near { (true, c.hCursor.0 as isize, p.x - screen.left, p.y - screen.top) } else { (false, 0, 0, 0) });
        was != self.now
    }

    pub fn draw(&mut self) -> Result<()> {
        let (_, shape, x, y) = self.now;
        if !self.known.contains_key(&shape) {
            let l = unsafe { self.load(HICON(shape as _)) }.ok();
            self.known.insert(shape, l);
        }
        let Some(Some((map, hx, hy))) = self.known.get(&shape) else { return Ok(()) };
        unsafe {
            let s = map.GetPixelSize();
            self.d2d.BeginDraw();
            self.d2d.DrawBitmap(map, Some(&rect((x - hx) as f32, (y - hy) as f32, s.width as f32, s.height as f32)), 1.0, D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR, None, None);
            self.d2d.EndDraw(None, None)
        }
    }

    unsafe fn load(&self, icon: HICON) -> Result<(ID2D1Bitmap1, i32, i32)> {
        unsafe {
            let mut ii = ICONINFO::default();
            GetIconInfo(icon, &mut ii)?;
            let colour = !ii.hbmColor.is_invalid();
            let mut b = BITMAP::default();
            GetObjectW(if colour { ii.hbmColor } else { ii.hbmMask }.into(), size_of::<BITMAP>() as i32, Some(&mut b as *mut _ as _));
            let _ = DeleteObject(ii.hbmColor.into());
            let _ = DeleteObject(ii.hbmMask.into());
            let (w, h) = (b.bmWidth, if colour { b.bmHeight } else { b.bmHeight / 2 });
            if !(1..=512).contains(&w) || !(1..=512).contains(&h) { return Err(E_FAIL.into()) }
            // Drawn once on black and once on white: the difference is how see-through each point is.
            let n = (w * h * 4) as usize;
            let dc = CreateCompatibleDC(None);
            let mut on = Vec::new();
            for shade in [0u8, 255] {
                let (map, p) = dib(w, h)?;
                std::slice::from_raw_parts_mut(p, n).fill(shade);
                let old = SelectObject(dc, map.into());
                let _ = DrawIconEx(dc, 0, 0, icon, w, h, 0, None, DI_NORMAL);
                let _ = GdiFlush();
                on.push(std::slice::from_raw_parts(p, n).to_vec());
                SelectObject(dc, old);
                let _ = DeleteObject(map.into());
            }
            let _ = DeleteDC(dc);
            let mut px = vec![0u8; n];
            for i in (0..n).step_by(4) {
                let a = 255 - (0..3).map(|j| on[1][i + j].saturating_sub(on[0][i + j])).max().unwrap();
                for j in 0..3 { px[i + j] = on[0][i + j].min(a) }
                px[i + 3] = a;
            }
            let p = D2D1_BITMAP_PROPERTIES1 { pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0, ..Default::default() };
            Ok((self.d2d.CreateBitmap(D2D_SIZE_U { width: w as u32, height: h as u32 }, Some(px.as_ptr().cast()), w as u32 * 4, &p)?, ii.xHotspot as i32, ii.yHotspot as i32))
        }
    }
}

/// The running time in the bottom left corner of the video, the same clock as in the text. Only that corner is ever touched: a
/// clean copy of it is kept, so a new second can be written although nothing else on the screen changed.
pub struct Stamp {
    ctx: ID3D11DeviceContext,
    desk: ID3D11Texture2D,
    clean: ID3D11Texture2D,
    corner: D3D11_BOX,
    d2d: ID2D1DeviceContext,
    back: ID2D1SolidColorBrush,
    front: ID2D1SolidColorBrush,
    write: IDWriteFactory,
    font: IDWriteTextFormat,
    em: f32,
    second: i64,
}

impl Stamp {
    /// `w`, `h`: the part of the picture that is recorded, from its top left corner.
    pub fn new(device: &ID3D11Device, ctx: &ID3D11DeviceContext, desk: &ID3D11Texture2D, w: u32, h: u32) -> Result<Self> {
        unsafe {
            let em = (h as f32 * 0.02).max(10.0); // 22 at 1080
            let corner = D3D11_BOX { left: 0, top: (h as f32 - em * 3.0).max(0.0) as u32, front: 0, right: w.min((em * 8.0) as u32), bottom: h, back: 1 };
            let d = D3D11_TEXTURE2D_DESC { Width: corner.right, Height: corner.bottom - corner.top, MipLevels: 1, ArraySize: 1, Format: DXGI_FORMAT_B8G8R8A8_UNORM, SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 }, BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32, ..Default::default() };
            let mut clean = None;
            device.CreateTexture2D(&d, None, Some(&mut clean))?;
            let d2d = canvas(device, desk)?;
            let write: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            Ok(Stamp {
                ctx: ctx.clone(), desk: desk.clone(), clean: clean.unwrap(), corner,
                back: d2d.CreateSolidColorBrush(&colour(0.0, 0.0, 0.0, 0.55), None)?,
                front: d2d.CreateSolidColorBrush(&colour(1.0, 1.0, 1.0, 0.95), None)?,
                font: write.CreateTextFormat(w!("Segoe UI Variable Text"), None, DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, em, w!(""))?,
                d2d, write, em, second: -1,
            })
        }
    }

    pub fn due(&self, seconds: f64) -> bool { seconds as i64 != self.second }

    /// `fresh`: the desktop picture was just replaced and has no time on it yet.
    pub fn draw(&mut self, seconds: f64, fresh: bool) -> Result<()> {
        unsafe {
            if fresh { self.ctx.CopySubresourceRegion(&self.clean, 0, 0, 0, 0, &self.desk, 0, Some(&self.corner)) }
            else { self.wipe() }
            self.second = seconds as i64;
            let s: Vec<u16> = clock(seconds).encode_utf16().collect();
            let l = self.write.CreateTextLayout(&s, &self.font, 1000.0, 1000.0)?;
            // Figures of one width, so the box stands still.
            let t = self.write.CreateTypography()?;
            t.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 })?;
            l.SetTypography(&t, DWRITE_TEXT_RANGE { startPosition: 0, length: s.len() as u32 })?;
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            let (gap, pad, high) = ((self.em * 0.6).round(), (self.em * 0.35).round(), m.height.ceil());
            let top = self.corner.bottom as f32 - gap - high;
            self.d2d.BeginDraw();
            self.d2d.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: rect(gap, top, m.widthIncludingTrailingWhitespace.ceil() + 2.0 * pad, high), radiusX: self.em * 0.3, radiusY: self.em * 0.3 }, &self.back);
            self.d2d.DrawTextLayout(Vector2 { X: gap + pad, Y: top }, &l, &self.front, D2D1_DRAW_TEXT_OPTIONS_NONE);
            self.d2d.EndDraw(None, None)
        }
    }

    /// Takes the time off the picture again.
    pub fn wipe(&self) {
        unsafe { self.ctx.CopySubresourceRegion(&self.desk, 0, 0, self.corner.top, 0, &self.clean, 0, None) }
    }
}

/// Rasterizes a single line of text at `px` pixels into an anti-aliased alpha mask `(width, height, alpha)`.
pub fn rasterize_text(text: &str, px: f32) -> Option<(usize, usize, Vec<u8>)> {
    if text.is_empty() {
        return None;
    }
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return None;
        }
        let h_px = -(px.round().max(10.0) as i32);
        let font = CreateFontW(h_px, 0, 0, 0, 600, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, ANTIALIASED_QUALITY, 0, w!("Segoe UI"));
        let old_font = SelectObject(dc, font.into());
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &wide, &mut sz);
        let (w, h) = ((sz.cx + 4).max(1), (sz.cy + 4).max(1));
        let Ok((bmp, bits)) = dib(w, h) else {
            SelectObject(dc, old_font);
            let _ = DeleteObject(font.into());
            let _ = DeleteDC(dc);
            return None;
        };
        let old_bmp = SelectObject(dc, bmp.into());
        std::slice::from_raw_parts_mut(bits, (w * h * 4) as usize).fill(0);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, COLORREF(0x00FF_FFFF));
        let mut r = RECT { left: 2, top: 2, right: w, bottom: h };
        let _ = DrawTextW(dc, &mut wide.clone(), &mut r, DT_LEFT | DT_TOP | DT_SINGLELINE | DT_NOPREFIX);
        let _ = GdiFlush();
        let src = std::slice::from_raw_parts(bits, (w * h * 4) as usize);
        let alpha: Vec<u8> = src.chunks_exact(4).map(|p| p[0].max(p[1]).max(p[2])).collect();
        SelectObject(dc, old_bmp);
        SelectObject(dc, old_font);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteObject(font.into());
        let _ = DeleteDC(dc);
        Some((w as usize, h as usize, alpha))
    }
}
