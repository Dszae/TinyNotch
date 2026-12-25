// Draws with Direct2D into a bitmap the layered window is made of. Units are 1/96 inch, like the layout.
// Everything drawn also goes into a list, which mouse clicks, screen readers and the self-test use.
use crate::native::Image;
use std::mem::ManuallyDrop;
use std::ptr;
use windows::core::*;
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::{Common::*, *};
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Gdi::*;

pub const WHITE: u32 = 0xFFFFFF;
pub const GREEN: u32 = 0x30D158;
pub const RED: u32 = 0xFF453A;
pub const BLUE: u32 = 0x4DA3FF;
pub const ORANGE: u32 = 0xFF9F0A;
pub const GRAY: u32 = 0xA1A1A6;
pub const TRACK: u32 = 0x38383A;
pub const CARD: u32 = 0x1C1C1E;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Id { Text(usize), Prev, Play, Next, Seek, Volume, Brightness, TimerLess, TimerMore, TimerStart, TimerCancel, ActivityClose, Chip(usize), Remove(usize) }

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }

pub fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect { Rect { x, y, w, h } }

impl Rect {
    pub fn has(&self, x: f32, y: f32) -> bool { x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h }
    fn within(&self, o: Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        rect(x, y, (self.x + self.w).min(o.x + o.w) - x, (self.y + self.h).min(o.y + o.h) - y)
    }
    fn d2d(&self) -> D2D_RECT_F { D2D_RECT_F { left: self.x, top: self.y, right: self.x + self.w, bottom: self.y + self.h } }
}

#[derive(Clone)]
pub struct Item { pub id: Id, pub name: String, pub rect: Rect, pub enabled: bool, pub value: Option<(f64, f64)> } // value and maximum of a slider

#[derive(Clone, Copy, PartialEq)]
pub enum Align { Left, Center, Right }

#[derive(Clone, Copy)]
pub struct Font { size: f32, color: u32, bold: bool, digits: bool, icon: bool }

pub fn font(size: f32, color: u32) -> Font { Font { size, color, bold: false, digits: false, icon: false } }
pub fn icon(size: f32, color: u32) -> Font { Font { icon: true, ..font(size, color) } }

impl Font {
    pub fn bold(self) -> Font { Font { bold: true, ..self } }
    pub fn digits(self) -> Font { Font { digits: true, ..self } } // all digits equally wide, so a countdown doesn't wobble
}

pub struct Canvas {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    target: ID2D1DCRenderTarget,
    text_family: HSTRING,
    icon_family: HSTRING,
    tabular: IDWriteTypography,
    pub dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
    size: (i32, i32),
}

impl Canvas {
    pub fn new() -> Result<Canvas> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            // Drawn by the CPU: the picture is small, and a graphics device would cost far more memory.
            let target = d2d.CreateDCRenderTarget(&D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
                ..Default::default()
            })?;
            target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let mut fonts = None;
            dwrite.GetSystemFontCollection(&mut fonts, false)?;
            let fonts = fonts.unwrap();
            let pick = |first: &str, second: &str| {
                let (mut i, mut found) = (0, BOOL(0));
                _ = fonts.FindFamilyName(&HSTRING::from(first), &mut i, &mut found);
                HSTRING::from(if found.as_bool() { first } else { second })
            };
            let tabular = dwrite.CreateTypography()?;
            tabular.AddFontFeature(DWRITE_FONT_FEATURE { nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, parameter: 1 })?;
            Ok(Canvas {
                text_family: pick("Segoe UI Variable Text", "Segoe UI"),
                icon_family: pick("Segoe Fluent Icons", "Segoe MDL2 Assets"),
                d2d, dwrite, target, tabular,
                dc: CreateCompatibleDC(None), bitmap: HBITMAP::default(), bits: ptr::null_mut(), size: (0, 0),
            })
        }
    }

    fn resize(&mut self, w: i32, h: i32) -> Result<()> {
        if self.size == (w, h) { return Ok(()) }
        unsafe {
            let info = BITMAPINFO { bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() }, ..Default::default() };
            let mut bits = ptr::null_mut();
            let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            SelectObject(self.dc, bitmap.into());
            _ = DeleteObject(self.bitmap.into());
            (self.bitmap, self.bits, self.size) = (bitmap, bits as _, (w, h));
        }
        Ok(())
    }

    pub fn frame(&mut self, w: i32, h: i32, scale: f32, hot: Option<Id>, down: bool, draw: impl FnOnce(&mut Ui)) -> Result<Vec<Item>> {
        self.resize(w, h)?;
        let mut ui = Ui { c: self, alpha: 1.0, hot, down, live: false, clip: rect(0.0, 0.0, w as f32, h as f32), items: vec![] };
        unsafe {
            self.target.BindDC(self.dc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
            self.target.SetDpi(96.0 * scale, 96.0 * scale);
            self.target.BeginDraw();
            self.target.Clear(Some(&D2D1_COLOR_F::default()));
            draw(&mut ui);
            let items = ui.items;
            self.target.EndDraw(None, None)?;
            _ = GdiFlush();
            Ok(items)
        }
    }

    // The last frame over a solid color.
    pub fn picture(&self, back: [u8; 3]) -> Image {
        let (w, h) = self.size;
        // SAFETY: `bits` points at the w * h * 4 bytes of the current bitmap.
        let mut pixels = unsafe { std::slice::from_raw_parts(self.bits, (w * h * 4) as usize) }.to_vec();
        for p in pixels.chunks_exact_mut(4) {
            for i in 0..3 { p[i] = (p[i] as u32 + back[i] as u32 * (255 - p[3] as u32) / 255).min(255) as u8 }
            p[3] = 255;
        }
        Image { w: w as u32, h: h as u32, pixels }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) { unsafe { _ = DeleteDC(self.dc); _ = DeleteObject(self.bitmap.into()); } }
}

pub struct Ui<'a> {
    c: &'a Canvas,
    alpha: f32,
    hot: Option<Id>, // what the mouse is on
    down: bool,      // and whether it's being pressed
    pub live: bool,  // whether things drawn now can be clicked and read
    clip: Rect,
    pub items: Vec<Item>,
}

impl Ui<'_> {
    fn add(&mut self, id: Id, name: &str, r: Rect, enabled: bool, value: Option<(f64, f64)>) {
        let rect = r.within(self.clip);
        if self.live && rect.w > 0.0 && rect.h > 0.0 { self.items.push(Item { id, name: name.into(), rect, enabled, value }) }
    }

    // Drawing calls only fail when memory runs out, and then this part of the frame is skipped.
    fn brush(&self, color: u32) -> Option<ID2D1SolidColorBrush> {
        let part = |shift: u32| (color >> shift & 255) as f32 / 255.0;
        unsafe { self.c.target.CreateSolidColorBrush(&D2D1_COLOR_F { r: part(16), g: part(8), b: part(0), a: self.alpha }, None).ok() }
    }

    pub fn fill(&self, r: Rect, radius: f32, color: u32) {
        let Some(b) = self.brush(color) else { return };
        let radius = radius.min(r.w / 2.0).min(r.h / 2.0);
        unsafe {
            if radius <= 0.0 { self.c.target.FillRectangle(&r.d2d(), &b) }
            else { self.c.target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }, &b) }
        }
    }

    // The concave corner where the notch meets the screen edge. `x` is the notch's side, `dir` -1 for left, 1 for right.
    pub fn ear(&self, x: f32, dir: f32) {
        let p = |a: f32, y: f32| D2D_POINT_2F { x: x + a * dir, y };
        _ = (|| unsafe {
            let shape = self.c.d2d.CreatePathGeometry()?;
            let s = shape.Open()?;
            s.BeginFigure(p(8.0, 0.0), D2D1_FIGURE_BEGIN_FILLED);
            s.AddLine(p(-1.0, 0.0));
            s.AddLine(p(-1.0, 8.0));
            s.AddLine(p(0.0, 8.0));
            s.AddArc(&D2D1_ARC_SEGMENT {
                point: p(8.0, 0.0), size: D2D_SIZE_F { width: 8.0, height: 8.0 }, rotationAngle: 0.0,
                sweepDirection: if dir < 0.0 { D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE } else { D2D1_SWEEP_DIRECTION_CLOCKWISE }, arcSize: D2D1_ARC_SIZE_SMALL,
            });
            s.EndFigure(D2D1_FIGURE_END_CLOSED);
            s.Close()?;
            if let Some(b) = self.brush(0) { self.c.target.FillGeometry(&shape, &b, None) }
            Ok::<_, Error>(())
        })();
    }

    // Fills the box with the picture, cropping what sticks out, or fits all of it inside.
    pub fn image(&self, image: &Image, r: Rect, radius: f32, crop: bool) {
        let (iw, ih) = (image.w as f32, image.h as f32);
        let (a, b) = (r.w / iw, r.h / ih);
        let s = if crop { a.max(b) } else { a.min(b) };
        let (x, y) = (r.x + (r.w - iw * s) / 2.0, r.y + (r.h - ih * s) / 2.0);
        _ = (|| unsafe {
            let bitmap = self.c.target.CreateBitmap(D2D_SIZE_U { width: image.w, height: image.h }, Some(image.pixels.as_ptr() as _), image.w * 4, &D2D1_BITMAP_PROPERTIES {
                pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED }, dpiX: 96.0, dpiY: 96.0,
            })?;
            if !crop {
                self.c.target.DrawBitmap(&bitmap, Some(&rect(x, y, iw * s, ih * s).d2d()), self.alpha, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
                return Ok(());
            }
            let place = D2D1_BRUSH_PROPERTIES { opacity: self.alpha, transform: Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: x, M32: y } };
            let brush = self.c.target.CreateBitmapBrush(&bitmap, None, Some(&place))?;
            self.c.target.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius }, &brush);
            Ok::<_, Error>(())
        })();
    }

    fn layout(&self, s: &str, f: Font, max: f32) -> Result<(IDWriteTextLayout, f32, f32)> {
        unsafe {
            let family = if f.icon { &self.c.icon_family } else { &self.c.text_family };
            let weight = if f.bold { DWRITE_FONT_WEIGHT_SEMI_BOLD } else { DWRITE_FONT_WEIGHT_NORMAL };
            let format = self.c.dwrite.CreateTextFormat(family, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, f.size, w!(""))?;
            format.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            format.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() }, &self.c.dwrite.CreateEllipsisTrimmingSign(&format)?)?;
            let wide: Vec<u16> = s.encode_utf16().collect();
            let l = self.c.dwrite.CreateTextLayout(&wide, &format, max, 1000.0)?;
            if f.digits { l.SetTypography(&self.c.tabular, DWRITE_TEXT_RANGE { startPosition: 0, length: wide.len() as u32 })? }
            let mut m = DWRITE_TEXT_METRICS::default();
            l.GetMetrics(&mut m)?;
            Ok((l, m.width.min(max), m.height))
        }
    }

    pub fn width(&self, s: &str, f: Font) -> f32 { self.layout(s, f, 1000.0).map_or(0.0, |l| l.1) }

    // One line, vertically centered in the box and cut with "…" if it's too wide. Returns its width.
    pub fn text(&mut self, s: &str, f: Font, r: Rect, align: Align) -> f32 {
        let (Ok((layout, w, h)), Some(brush)) = (self.layout(s, f, r.w.max(0.0)), self.brush(f.color)) else { return 0.0 };
        let x = r.x + match align { Align::Left => 0.0, Align::Center => (r.w - w) / 2.0, Align::Right => r.w - w };
        let y = r.y + (r.h - h) / 2.0;
        unsafe { self.c.target.DrawTextLayout(D2D_POINT_2F { x, y }, &layout, &brush, D2D1_DRAW_TEXT_OPTIONS_NONE) };
        if !f.icon && !s.is_empty() { self.add(Id::Text(self.items.len()), s, rect(x, y, w, h), true, None) }
        w
    }

    pub fn button(&mut self, id: Id, name: &str, glyph: &str, f: Font, r: Rect, enabled: bool) {
        let alpha = self.alpha;
        if !enabled { self.alpha *= 0.35 }
        else if self.hot == Some(id) { self.fill(r, 16.0, if self.down { 0x545456 } else { TRACK }) }
        self.text(glyph, f, r, Align::Center);
        self.alpha = alpha;
        self.add(id, name, r, enabled, None);
    }

    pub fn slider(&mut self, id: Id, name: &str, r: Rect, value: f64, max: f64, enabled: bool) {
        let x = (value / max).clamp(0.0, 1.0) as f32 * (r.w - 10.0);
        let y = r.y + r.h / 2.0;
        self.fill(rect(r.x, y - 2.0, x + 5.0, 4.0), 0.0, WHITE);
        self.fill(rect(r.x + x + 5.0, y - 2.0, r.w - x - 5.0, 4.0), 0.0, 0x48484A);
        self.fill(rect(r.x + x, y - 5.0, 10.0, 10.0), 5.0, WHITE);
        self.add(id, name, r, enabled, Some((value, max)));
    }

    pub fn bar(&self, r: Rect, part: f64, color: u32) {
        self.fill(r, 2.5, TRACK);
        self.fill(Rect { w: r.w * part.clamp(0.0, 1.0) as f32, ..r }, 2.5, color);
    }

    pub fn chip(&mut self, i: usize, tip: &str, r: Rect) -> bool {
        self.add(Id::Chip(i), tip, r, true, None);
        let hot = matches!(self.hot, Some(Id::Chip(n) | Id::Remove(n)) if n == i);
        if hot { self.fill(r, 10.0, 0x2C2C2E) }
        hot
    }

    pub fn faded(&mut self, alpha: f32, draw: impl FnOnce(&mut Self)) {
        let old = self.alpha;
        self.alpha *= alpha;
        draw(self);
        self.alpha = old;
    }

    pub fn clipped(&mut self, r: Rect, draw: impl FnOnce(&mut Self)) {
        let old = self.clip;
        self.clip = r.within(old);
        unsafe { self.c.target.PushAxisAlignedClip(&r.d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE) };
        draw(self);
        unsafe { self.c.target.PopAxisAlignedClip() };
        self.clip = old;
    }

    // Fades a whole view as one picture, so overlapping parts don't show through each other.
    pub fn layer(&mut self, opacity: f32, draw: impl FnOnce(&mut Self)) {
        if opacity <= 0.0 { return }
        if opacity >= 1.0 { return draw(self) }
        let p = D2D1_LAYER_PARAMETERS {
            contentBounds: rect(-1e6, -1e6, 2e6, 2e6).d2d(), geometricMask: ManuallyDrop::new(None), maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
            maskTransform: Matrix3x2::identity(), opacity, opacityBrush: ManuallyDrop::new(None), layerOptions: D2D1_LAYER_OPTIONS_NONE,
        };
        unsafe { self.c.target.PushLayer(&p, None) };
        draw(self);
        unsafe { self.c.target.PopLayer() };
    }
}
