//! Direct2D drawing: devices, window and off-screen targets, text, shapes and images.
//! All coordinates are device-independent pixels; the target's scale turns them into real ones.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;

use windows::core::{w, Interface, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::{GENERIC_WRITE, HMODULE, HWND};
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice2, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows_numerics::Vector2;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub const fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect { x, y, w, h }
}

impl Rect {
    pub fn right(&self) -> f32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> f32 {
        self.y + self.h
    }
    pub fn cx(&self) -> f32 {
        self.x + self.w / 2.0
    }
    pub fn cy(&self) -> f32 {
        self.y + self.h / 2.0
    }
    pub fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.right() && p.1 >= self.y && p.1 < self.bottom()
    }
    pub fn inset(&self, dx: f32, dy: f32) -> Rect {
        rect(self.x + dx, self.y + dy, (self.w - 2.0 * dx).max(0.0), (self.h - 2.0 * dy).max(0.0))
    }
    pub fn intersect(&self, o: Rect) -> Rect {
        let (x, y) = (self.x.max(o.x), self.y.max(o.y));
        rect(x, y, (self.right().min(o.right()) - x).max(0.0), (self.bottom().min(o.bottom()) - y).max(0.0))
    }
    /// The part right of `dx`.
    pub fn from_left(&self, dx: f32) -> Rect {
        rect(self.x + dx, self.y, (self.w - dx).max(0.0), self.h)
    }
    pub fn from_top(&self, dy: f32) -> Rect {
        rect(self.x, self.y + dy, self.w, (self.h - dy).max(0.0))
    }
    pub fn less_right(&self, dx: f32) -> Rect {
        rect(self.x, self.y, (self.w - dx).max(0.0), self.h)
    }
    fn d2d(&self) -> D2D_RECT_F {
        D2D_RECT_F { left: self.x, top: self.y, right: self.right(), bottom: self.bottom() }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

pub const fn rgb(v: u32) -> Color {
    Color { r: ((v >> 16) & 255) as f32 / 255.0, g: ((v >> 8) & 255) as f32 / 255.0, b: (v & 255) as f32 / 255.0, a: 1.0 }
}

pub const fn argb(v: u32) -> Color {
    let c = rgb(v);
    Color { a: (v >> 24) as f32 / 255.0, ..c }
}

impl Color {
    pub const fn alpha(self, a: f32) -> Color {
        Color { a: self.a * a, ..self }
    }
    /// This colour drawn over an opaque background.
    pub fn over(self, bg: Color) -> Color {
        let m = |f: f32, b: f32| b + (f - b) * self.a;
        Color { r: m(self.r, bg.r), g: m(self.g, bg.g), b: m(self.b, bg.b), a: 1.0 }
    }
    pub fn mix(self, o: Color, t: f32) -> Color {
        let m = |a: f32, b: f32| a + (b - a) * t;
        Color { r: m(self.r, o.r), g: m(self.g, o.g), b: m(self.b, o.b), a: m(self.a, o.a) }
    }
    fn d2d(self) -> D2D1_COLOR_F {
        D2D1_COLOR_F { r: self.r, g: self.g, b: self.b, a: self.a }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    /// Segoe UI with GDI metrics, which is what Task Manager's lists use.
    List,
    /// Segoe UI Variable, the Windows 11 interface font.
    Body,
    BodySemi,
    Icon,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Font {
    pub face: Face,
    pub size: f32,
}

pub const fn font(face: Face, size: f32) -> Font {
    Font { face, size }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Align {
    Left,
    Center,
    Right,
}

pub struct Gfx {
    d3d: ID3D11Device,
    d2d: ID2D1Device,
    factory: ID2D1Factory1,
    dwrite: IDWriteFactory,
    /// For fonts with an optical size; missing only on versions before Windows 10 1809.
    dwrite6: Option<IDWriteFactory6>,
    wic: IWICImagingFactory,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct FormatKey(Face, u32, Align, bool);

impl Gfx {
    pub fn new() -> Result<Rc<Self>> {
        unsafe {
            let mut dev = None;
            for kind in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
                let r = D3D11CreateDevice(
                    None,
                    kind,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    None,
                    D3D11_SDK_VERSION,
                    Some(&mut dev),
                    None,
                    None,
                );
                if r.is_ok() {
                    break;
                }
                // Without a usable graphics card Windows' software renderer takes over.
                if kind == D3D_DRIVER_TYPE_WARP {
                    r?;
                }
            }
            let d3d = dev.ok_or_else(windows::core::Error::from_thread)?;
            let factory: ID2D1Factory1 = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dxgi: IDXGIDevice1 = d3d.cast()?;
            // One queued frame keeps input latency low.
            let _ = dxgi.SetMaximumFrameLatency(1);
            let d2d = factory.CreateDevice(&dxgi)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            Ok(Rc::new(Self { d3d, d2d, factory, dwrite6: dwrite.cast().ok(), dwrite, wic }))
        }
    }
}

/// Drawing surface: a window's swap chain or an off-screen bitmap.
pub struct Canvas {
    pub gfx: Rc<Gfx>,
    ctx: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    formats: RefCell<HashMap<FormatKey, IDWriteTextFormat>>,
    widths: RefCell<HashMap<(Face, u32, String), f32>>,
    classic: IDWriteRenderingParams,
    natural: IDWriteRenderingParams,
    pub scale: f32,
    target: Target,
    size: (u32, u32),
    clips: Cell<u32>,
    /// False while a pass only works out layout and input.
    pub draw: bool,
    /// True while drawing on an opaque area, where subpixel text is correct.
    opaque: Cell<bool>,
}

enum Target {
    Window { swap: IDXGISwapChain1, dcomp: IDCompositionDevice, _target: IDCompositionTarget, _visual: IDCompositionVisual, bitmap: Option<ID2D1Bitmap1> },
    Bitmap(ID2D1Bitmap1),
}

fn target_props(options: D2D1_BITMAP_OPTIONS, scale: f32) -> D2D1_BITMAP_PROPERTIES1 {
    D2D1_BITMAP_PROPERTIES1 {
        pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
        dpiX: 96.0 * scale,
        dpiY: 96.0 * scale,
        bitmapOptions: options,
        ..Default::default()
    }
}

impl Canvas {
    fn with(gfx: Rc<Gfx>, target: Target, size: (u32, u32), scale: f32) -> Result<Self> {
        unsafe {
            let ctx = gfx.d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            ctx.SetDpi(96.0 * scale, 96.0 * scale);
            ctx.SetAntialiasMode(D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            let brush = ctx.CreateSolidColorBrush(&D2D1_COLOR_F::default(), None)?;
            let def = gfx.dwrite.CreateRenderingParams()?;
            let params = |mode| {
                gfx.dwrite.CreateCustomRenderingParams(def.GetGamma(), def.GetEnhancedContrast(), def.GetClearTypeLevel(), def.GetPixelGeometry(), mode)
            };
            let classic = params(DWRITE_RENDERING_MODE_GDI_CLASSIC)?;
            let natural = params(DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC)?;
            Ok(Self {
                gfx,
                ctx,
                brush,
                formats: Default::default(),
                widths: Default::default(),
                classic,
                natural,
                scale,
                target,
                size,
                clips: Cell::new(0),
                draw: true,
                opaque: Cell::new(true),
            })
        }
    }

    pub fn for_window(gfx: Rc<Gfx>, hwnd: HWND, w: u32, h: u32, scale: f32) -> Result<Self> {
        unsafe {
            let (w, h) = (w.max(1), h.max(1));
            let dxgi: IDXGIDevice = gfx.d3d.cast()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter()?.GetParent()?;
            let desc = DXGI_SWAP_CHAIN_DESC1 {
                Width: w,
                Height: h,
                Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                BufferCount: 2,
                Scaling: DXGI_SCALING_STRETCH,
                SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                ..Default::default()
            };
            let swap = factory.CreateSwapChainForComposition(&gfx.d3d, &desc, None)?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice2(&dxgi)?;
            let target = dcomp.CreateTargetForHwnd(hwnd, true)?;
            let visual = dcomp.CreateVisual()?;
            visual.SetContent(&swap)?;
            target.SetRoot(&visual)?;
            dcomp.Commit()?;
            Self::with(gfx, Target::Window { swap, dcomp, _target: target, _visual: visual, bitmap: None }, (w, h), scale)
        }
    }

    /// `w` and `h` are real pixels.
    pub fn offscreen(gfx: Rc<Gfx>, w: u32, h: u32, scale: f32) -> Result<Self> {
        unsafe {
            let ctx = gfx.d2d.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
            let bmp = ctx.CreateBitmap(D2D_SIZE_U { width: w, height: h }, None, 0, &target_props(D2D1_BITMAP_OPTIONS_TARGET, scale))?;
            Self::with(gfx, Target::Bitmap(bmp), (w, h), scale)
        }
    }

    pub fn resize(&mut self, w: u32, h: u32, scale: f32) -> Result<()> {
        let (w, h) = (w.max(1), h.max(1));
        unsafe {
            if self.scale != scale {
                self.scale = scale;
                self.ctx.SetDpi(96.0 * scale, 96.0 * scale);
                self.widths.borrow_mut().clear();
            }
            if (w, h) == self.size {
                return Ok(());
            }
            self.size = (w, h);
            if let Target::Window { swap, bitmap, .. } = &mut self.target {
                self.ctx.SetTarget(None);
                *bitmap = None;
                swap.ResizeBuffers(0, w, h, DXGI_FORMAT_UNKNOWN, DXGI_SWAP_CHAIN_FLAG(0))?;
            }
        }
        Ok(())
    }

    /// Size in device-independent pixels.
    pub fn bounds(&self) -> Rect {
        rect(0.0, 0.0, self.size.0 as f32 / self.scale, self.size.1 as f32 / self.scale)
    }

    pub fn begin(&mut self) -> Result<()> {
        unsafe {
            let bmp = match &mut self.target {
                Target::Bitmap(b) => b.clone(),
                Target::Window { swap, bitmap, .. } => match bitmap {
                    Some(b) => b.clone(),
                    None => {
                        let surface: IDXGISurface = swap.GetBuffer(0)?;
                        let props = target_props(D2D1_BITMAP_OPTIONS_TARGET | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, self.scale);
                        let b = self.ctx.CreateBitmapFromDxgiSurface(&surface, Some(&props))?;
                        *bitmap = Some(b.clone());
                        b
                    }
                },
            };
            self.ctx.SetTarget(&bmp);
            self.ctx.BeginDraw();
            self.ctx.Clear(Some(&D2D1_COLOR_F::default()));
        }
        Ok(())
    }

    pub fn end(&mut self) -> Result<()> {
        unsafe {
            debug_assert_eq!(self.clips.get(), 0, "unbalanced clips");
            self.ctx.EndDraw(None, None)?;
            if let Target::Window { swap, dcomp, .. } = &self.target {
                swap.Present(1, DXGI_PRESENT(0)).ok()?;
                dcomp.Commit()?;
            }
        }
        Ok(())
    }

    /// Reads an off-screen canvas back as BGRA rows.
    pub fn pixels(&self) -> Result<Vec<u8>> {
        let Target::Bitmap(b) = &self.target else { return Ok(Vec::new()) };
        let (w, h) = self.size;
        unsafe {
            let read = self.ctx.CreateBitmap(
                D2D_SIZE_U { width: w, height: h },
                None,
                0,
                &target_props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW, self.scale),
            )?;
            read.CopyFromBitmap(None, b, None)?;
            let m = read.Map(D2D1_MAP_OPTIONS_READ)?;
            let mut out = Vec::with_capacity((w * h * 4) as usize);
            for y in 0..h as usize {
                out.extend_from_slice(std::slice::from_raw_parts(m.bits.add(y * m.pitch as usize), w as usize * 4));
            }
            read.Unmap()?;
            Ok(out)
        }
    }

    pub fn save_png(&self, path: &Path) -> Result<()> {
        let (w, h) = self.size;
        let px = self.pixels()?;
        unsafe {
            let wic = &self.gfx.wic;
            let stream = wic.CreateStream()?;
            stream.InitializeFromFilename(&HSTRING::from(path), GENERIC_WRITE.0)?;
            let enc = wic.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
            enc.Initialize(&stream, WICBitmapEncoderNoCache)?;
            let mut frame = None;
            enc.CreateNewFrame(&mut frame, std::ptr::null_mut())?;
            let frame = frame.ok_or_else(windows::core::Error::from_thread)?;
            frame.Initialize(None)?;
            frame.SetSize(w, h)?;
            let mut fmt = GUID_WICPixelFormat32bppBGRA;
            frame.SetPixelFormat(&mut fmt)?;
            frame.WritePixels(h, w * 4, &px)?;
            frame.Commit()?;
            enc.Commit()
        }
    }

    // ------------------------------------------------------------- shapes

    /// Moves a coordinate to the nearest real pixel edge.
    pub fn snap(&self, v: f32) -> f32 {
        (v * self.scale).round() / self.scale
    }

    /// The thinnest line that is still a whole number of pixels.
    pub fn hair(&self) -> f32 {
        self.scale.floor().max(1.0) / self.scale
    }

    fn snapped(&self, r: Rect) -> Rect {
        let (x, y) = (self.snap(r.x), self.snap(r.y));
        rect(x, y, self.snap(r.right()) - x, self.snap(r.bottom()) - y)
    }

    fn paint(&self, c: Color) -> &ID2D1SolidColorBrush {
        unsafe { self.brush.SetColor(&c.d2d()) };
        &self.brush
    }

    pub fn fill(&self, r: Rect, c: Color) {
        if self.draw && c.a > 0.0 && r.w > 0.0 && r.h > 0.0 {
            unsafe { self.ctx.FillRectangle(&self.snapped(r).d2d(), self.paint(c)) }
        }
    }

    /// Like `fill`, but not moved to whole pixels, for thin shapes that belong between them.
    pub fn fill_exact(&self, r: Rect, c: Color) {
        if self.draw && c.a > 0.0 {
            unsafe { self.ctx.FillRectangle(&r.d2d(), self.paint(c)) }
        }
    }

    pub fn fill_round(&self, r: Rect, radius: f32, c: Color) {
        if self.draw && c.a > 0.0 {
            let rr = D2D1_ROUNDED_RECT { rect: self.snapped(r).d2d(), radiusX: radius, radiusY: radius };
            unsafe { self.ctx.FillRoundedRectangle(&rr, self.paint(c)) }
        }
    }

    pub fn stroke_round(&self, r: Rect, radius: f32, c: Color, width: f32) {
        if self.draw && c.a > 0.0 {
            let r = self.snapped(r).inset(width / 2.0, width / 2.0);
            let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
            unsafe { self.ctx.DrawRoundedRectangle(&rr, self.paint(c), width, None) }
        }
    }

    /// Outline drawn inside `r`, sharp at every scale.
    pub fn frame(&self, r: Rect, c: Color) {
        let (r, t) = (self.snapped(r), self.hair());
        self.fill(rect(r.x, r.y, r.w, t), c);
        self.fill(rect(r.x, r.bottom() - t, r.w, t), c);
        self.fill(rect(r.x, r.y + t, t, r.h - 2.0 * t), c);
        self.fill(rect(r.right() - t, r.y + t, t, r.h - 2.0 * t), c);
    }

    pub fn hline(&self, x: f32, y: f32, w: f32, c: Color) {
        self.fill(rect(x, self.snap(y), w, self.hair()), c);
    }

    pub fn vline(&self, x: f32, y: f32, h: f32, c: Color) {
        self.fill(rect(self.snap(x), y, self.hair(), h), c);
    }

    pub fn circle(&self, x: f32, y: f32, r: f32, c: Color) {
        if self.draw {
            let e = D2D1_ELLIPSE { point: Vector2 { x, y }, radiusX: r, radiusY: r };
            unsafe { self.ctx.FillEllipse(&e, self.paint(c)) }
        }
    }

    /// An open line through `pts`; `fill` colours the area down to `base`.
    pub fn plot(&self, pts: &[(f32, f32)], base: f32, line: Color, width: f32, fill: Option<Color>, dashed: bool) {
        if !self.draw || pts.len() < 2 {
            return;
        }
        let v = |p: &(f32, f32)| Vector2 { x: p.0, y: p.1 };
        let build = |closed: bool| -> Result<ID2D1PathGeometry> {
            unsafe {
                let g: ID2D1PathGeometry = self.gfx.factory.CreatePathGeometry()?.cast()?;
                let s = g.Open()?;
                let rest: Vec<Vector2> = pts[1..].iter().map(v).collect();
                s.BeginFigure(v(&pts[0]), if closed { D2D1_FIGURE_BEGIN_FILLED } else { D2D1_FIGURE_BEGIN_HOLLOW });
                s.AddLines(&rest);
                if closed {
                    s.AddLines(&[Vector2 { x: pts[pts.len() - 1].0, y: base }, Vector2 { x: pts[0].0, y: base }]);
                }
                s.EndFigure(if closed { D2D1_FIGURE_END_CLOSED } else { D2D1_FIGURE_END_OPEN });
                s.Close()?;
                Ok(g)
            }
        };
        unsafe {
            if let (Some(c), Ok(g)) = (fill, build(true)) {
                self.ctx.FillGeometry(&g, self.paint(c), None);
            }
            if let Ok(g) = build(false) {
                let props = D2D1_STROKE_STYLE_PROPERTIES {
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    dashStyle: if dashed { D2D1_DASH_STYLE_DASH } else { D2D1_DASH_STYLE_SOLID },
                    ..Default::default()
                };
                let f: Result<ID2D1Factory> = self.gfx.factory.cast();
                let style = f.and_then(|f| f.CreateStrokeStyle(&props, None)).ok();
                self.ctx.DrawGeometry(&g, self.paint(line), width, style.as_ref());
            }
        }
    }

    /// The area between `pts` and `base`, from `from` at its top to `to` at its bottom.
    pub fn gradient_area(&self, pts: &[(f32, f32)], base: f32, from: Color, to: Color) {
        if !self.draw || pts.len() < 2 {
            return;
        }
        let top = pts.iter().map(|p| p.1).fold(base, f32::min);
        let make = || -> Result<()> {
            unsafe {
                let g: ID2D1PathGeometry = self.gfx.factory.CreatePathGeometry()?.cast()?;
                let s = g.Open()?;
                s.BeginFigure(Vector2 { x: pts[0].0, y: base }, D2D1_FIGURE_BEGIN_FILLED);
                s.AddLines(&pts.iter().map(|p| Vector2 { x: p.0, y: p.1 }).collect::<Vec<_>>());
                s.AddLines(&[Vector2 { x: pts[pts.len() - 1].0, y: base }]);
                s.EndFigure(D2D1_FIGURE_END_CLOSED);
                s.Close()?;
                let p = D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { x: 0.0, y: top }, endPoint: Vector2 { x: 0.0, y: base } };
                let b = self.ctx.CreateLinearGradientBrush(&p, None, &self.stops(from, to)?)?;
                self.ctx.FillGeometry(&g, &b, None);
                Ok(())
            }
        };
        let _ = make();
    }

    pub fn polygon(&self, pts: &[(f32, f32)], c: Color) {
        if !self.draw || pts.len() < 3 {
            return;
        }
        let make = || -> Result<()> {
            unsafe {
                let g: ID2D1PathGeometry = self.gfx.factory.CreatePathGeometry()?.cast()?;
                let s = g.Open()?;
                s.BeginFigure(Vector2 { x: pts[0].0, y: pts[0].1 }, D2D1_FIGURE_BEGIN_FILLED);
                s.AddLines(&pts[1..].iter().map(|p| Vector2 { x: p.0, y: p.1 }).collect::<Vec<_>>());
                s.EndFigure(D2D1_FIGURE_END_CLOSED);
                s.Close()?;
                self.ctx.FillGeometry(&g, self.paint(c), None);
                Ok(())
            }
        };
        let _ = make();
    }

    /// Light that fades out towards `radius`.
    pub fn glow(&self, at: (f32, f32), radius: f32, c: Color) {
        if !self.draw || radius <= 0.0 {
            return;
        }
        let center = Vector2 { x: at.0, y: at.1 };
        let p = D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center, gradientOriginOffset: Vector2::default(), radiusX: radius, radiusY: radius };
        unsafe {
            if let Ok(b) = self.stops(c, c.alpha(0.0)).and_then(|s| self.ctx.CreateRadialGradientBrush(&p, None, &s)) {
                self.ctx.FillEllipse(&D2D1_ELLIPSE { point: center, radiusX: radius, radiusY: radius }, &b);
            }
        }
    }

    fn stops(&self, from: Color, to: Color) -> Result<ID2D1GradientStopCollection> {
        let l = [D2D1_GRADIENT_STOP { position: 0.0, color: from.d2d() }, D2D1_GRADIENT_STOP { position: 1.0, color: to.d2d() }];
        let target: &ID2D1RenderTarget = &self.ctx;
        unsafe { target.CreateGradientStopCollection(&l, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP) }
    }

    /// Part of a circle with round ends. Angles in radians, clockwise from the right.
    pub fn arc(&self, at: (f32, f32), radius: f32, from: f32, to: f32, width: f32, c: Color) {
        let n = ((to - from).abs() * radius / 3.0).ceil().clamp(2.0, 160.0) as usize;
        let pts: Vec<_> = (0..=n).map(|k| from + (to - from) * k as f32 / n as f32).map(|a| (at.0 + radius * a.cos(), at.1 + radius * a.sin())).collect();
        self.stroke(&pts, c, width);
    }

    fn stroke(&self, pts: &[(f32, f32)], c: Color, width: f32) {
        if !self.draw || pts.len() < 2 {
            return;
        }
        let make = || -> Result<()> {
            unsafe {
                let g: ID2D1PathGeometry = self.gfx.factory.CreatePathGeometry()?.cast()?;
                let s = g.Open()?;
                s.BeginFigure(Vector2 { x: pts[0].0, y: pts[0].1 }, D2D1_FIGURE_BEGIN_HOLLOW);
                s.AddLines(&pts[1..].iter().map(|p| Vector2 { x: p.0, y: p.1 }).collect::<Vec<_>>());
                s.EndFigure(D2D1_FIGURE_END_OPEN);
                s.Close()?;
                let props = D2D1_STROKE_STYLE_PROPERTIES { startCap: D2D1_CAP_STYLE_ROUND, endCap: D2D1_CAP_STYLE_ROUND, lineJoin: D2D1_LINE_JOIN_ROUND, ..Default::default() };
                let f: ID2D1Factory = self.gfx.factory.cast()?;
                self.ctx.DrawGeometry(&g, self.paint(c), width, &f.CreateStrokeStyle(&props, None)?);
                Ok(())
            }
        };
        let _ = make();
    }

    /// Everything until `unclip_round` stays inside a rounded rectangle.
    pub fn clip_round(&self, r: Rect, radius: f32) {
        if !self.draw {
            return;
        }
        unsafe {
            let rr = D2D1_ROUNDED_RECT { rect: r.d2d(), radiusX: radius, radiusY: radius };
            let mask: Option<ID2D1Geometry> = self.gfx.factory.cast::<ID2D1Factory>().and_then(|f| f.CreateRoundedRectangleGeometry(&rr)).and_then(|g| g.cast()).ok();
            let p = D2D1_LAYER_PARAMETERS1 {
                contentBounds: r.d2d(),
                geometricMask: std::mem::ManuallyDrop::new(mask),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: windows_numerics::Matrix3x2::identity(),
                opacity: 1.0,
                ..Default::default()
            };
            self.ctx.PushLayer(&p, None);
            drop(std::mem::ManuallyDrop::into_inner(p.geometricMask));
        }
        self.clips.set(self.clips.get() + 1);
    }

    pub fn unclip_round(&self) {
        if self.draw {
            unsafe { self.ctx.PopLayer() };
            self.clips.set(self.clips.get() - 1);
        }
    }

    pub fn clip(&self, r: Rect) {
        if self.draw {
            unsafe { self.ctx.PushAxisAlignedClip(&self.snapped(r).d2d(), D2D1_ANTIALIAS_MODE_ALIASED) };
            self.clips.set(self.clips.get() + 1);
        }
    }

    pub fn unclip(&self) {
        if self.draw {
            unsafe { self.ctx.PopAxisAlignedClip() };
            self.clips.set(self.clips.get() - 1);
        }
    }

    // --------------------------------------------------------------- text

    /// Says whether what follows is drawn on an opaque area. Text over the window's translucent
    /// backdrop must use greyscale smoothing.
    pub fn set_opaque(&self, on: bool) {
        self.opaque.set(on);
    }

    fn format(&self, f: Font, align: Align, wrap: bool) -> Option<IDWriteTextFormat> {
        let key = FormatKey(f.face, (f.size * 100.0) as u32, align, wrap);
        if let Some(t) = self.formats.borrow().get(&key) {
            return Some(t.clone());
        }
        let (family, weight) = match f.face {
            Face::List => (w!("Segoe UI"), DWRITE_FONT_WEIGHT_NORMAL),
            Face::Icon => (w!("Segoe Fluent Icons"), DWRITE_FONT_WEIGHT_NORMAL),
            Face::Body | Face::BodySemi => {
                let family = if f.size < 20.0 { w!("Segoe UI Variable Text") } else { w!("Segoe UI Variable Display") };
                (family, if f.face == Face::Body { DWRITE_FONT_WEIGHT_NORMAL } else { DWRITE_FONT_WEIGHT_SEMI_BOLD })
            }
        };
        unsafe {
            let dw = &self.gfx.dwrite;
            let make = |fam: PCWSTR| dw.CreateTextFormat(fam, None, weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, f.size, w!("en-us"));
            let t = self.interface_font(f, weight).or_else(|| make(family).or_else(|_| make(w!("Segoe UI"))).ok())?;
            let _ = t.SetTextAlignment(match align {
                Align::Left => DWRITE_TEXT_ALIGNMENT_LEADING,
                Align::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                Align::Right => DWRITE_TEXT_ALIGNMENT_TRAILING,
            });
            if wrap {
                let _ = t.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP);
            } else {
                let _ = t.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER);
                let _ = t.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP);
                if f.face != Face::Icon {
                    if let Ok(sign) = dw.CreateEllipsisTrimmingSign(&t) {
                        let trim = DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                        let _ = t.SetTrimming(&trim, &sign);
                    }
                }
            }
            self.formats.borrow_mut().insert(key, t.clone());
            Some(t)
        }
    }

    /// Segoe UI Variable drawn for its size in points, as Windows' own interface does it.
    fn interface_font(&self, f: Font, weight: DWRITE_FONT_WEIGHT) -> Option<IDWriteTextFormat> {
        if !matches!(f.face, Face::Body | Face::BodySemi) {
            return None;
        }
        let axes = [
            DWRITE_FONT_AXIS_VALUE { axisTag: DWRITE_FONT_AXIS_TAG_WEIGHT, value: weight.0 as f32 },
            DWRITE_FONT_AXIS_VALUE { axisTag: DWRITE_FONT_AXIS_TAG_OPTICAL_SIZE, value: f.size * 0.75 },
        ];
        let made = unsafe { self.gfx.dwrite6.as_ref()?.CreateTextFormat(w!("Segoe UI Variable"), None, &axes, f.size, w!("en-us")) };
        made.ok()?.cast().ok()
    }

    fn classic_metrics(f: Font) -> bool {
        f.face == Face::List && f.size < 20.0
    }

    fn prepare(&self, f: Font) -> DWRITE_MEASURING_MODE {
        unsafe {
            let classic = Self::classic_metrics(f);
            self.ctx.SetTextRenderingParams(if classic { &self.classic } else { &self.natural });
            let subpixel = self.opaque.get() && f.face == Face::List;
            self.ctx.SetTextAntialiasMode(if subpixel { D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE } else { D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE });
            if classic { DWRITE_MEASURING_MODE_GDI_CLASSIC } else { DWRITE_MEASURING_MODE_NATURAL }
        }
    }

    /// One line, centred vertically in `r`, cut with an ellipsis when it does not fit.
    pub fn text(&self, s: &str, r: Rect, f: Font, c: Color, align: Align) {
        if !self.draw || s.is_empty() || r.w <= 0.0 || r.h <= 0.0 || c.a <= 0.0 {
            return;
        }
        let Some(fmt) = self.format(f, align, false) else { return };
        let u: Vec<u16> = s.encode_utf16().take(1024).collect();
        let mode = self.prepare(f);
        unsafe {
            self.ctx.DrawText(&u, &fmt, &r.d2d(), self.paint(c), D2D1_DRAW_TEXT_OPTIONS_CLIP, mode);
        }
    }

    pub fn glyph(&self, g: char, r: Rect, size: f32, c: Color) {
        self.text(g.encode_utf8(&mut [0; 4]), r, font(Face::Icon, size), c, Align::Center);
    }

    fn layout(&self, s: &str, f: Font, w: f32, wrap: bool) -> Option<IDWriteTextLayout> {
        let fmt = self.format(f, Align::Left, wrap)?;
        let u: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            if Self::classic_metrics(f) {
                self.gfx.dwrite.CreateGdiCompatibleTextLayout(&u, &fmt, w, 10_000.0, self.scale, None, false).ok()
            } else {
                self.gfx.dwrite.CreateTextLayout(&u, &fmt, w, 10_000.0).ok()
            }
        }
    }

    pub fn text_width(&self, s: &str, f: Font) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        let key = (f.face, (f.size * 100.0) as u32, s.to_string());
        if let Some(w) = self.widths.borrow().get(&key) {
            return *w;
        }
        let mut m = DWRITE_TEXT_METRICS::default();
        if let Some(l) = self.layout(s, f, 100_000.0, false) {
            unsafe {
                let _ = l.GetMetrics(&mut m);
            }
        }
        let mut cache = self.widths.borrow_mut();
        if cache.len() > 4000 {
            cache.clear();
        }
        cache.insert(key, m.widthIncludingTrailingWhitespace);
        m.widthIncludingTrailingWhitespace
    }

    /// Wrapped text from the top of `r`. Returns its height; nothing is drawn when `c` is fully transparent.
    pub fn paragraph(&self, s: &str, r: Rect, f: Font, c: Color) -> f32 {
        let Some(l) = self.layout(s, f, r.w, true) else { return 0.0 };
        let mut m = DWRITE_TEXT_METRICS::default();
        unsafe {
            let _ = l.GetMetrics(&mut m);
            if self.draw && c.a > 0.0 {
                self.prepare(f);
                self.ctx.DrawTextLayout(Vector2 { x: r.x, y: r.y }, &l, self.paint(c), D2D1_DRAW_TEXT_OPTIONS_NONE);
            }
        }
        m.height
    }

    // ------------------------------------------------------------- images

    /// Premultiplied BGRA pixels to a drawable image.
    pub fn image(&self, px: &[u8], w: u32, h: u32) -> Option<ID2D1Bitmap1> {
        if px.len() < (w * h * 4) as usize || w == 0 || h == 0 {
            return None;
        }
        unsafe {
            self.ctx
                .CreateBitmap(D2D_SIZE_U { width: w, height: h }, Some(px.as_ptr().cast()), w * 4, &target_props(D2D1_BITMAP_OPTIONS_NONE, 1.0))
                .ok()
        }
    }

    pub fn draw_image(&self, b: &ID2D1Bitmap1, r: Rect, opacity: f32) {
        if !self.draw {
            return;
        }
        unsafe {
            let r = rect(self.snap(r.x), self.snap(r.y), r.w, r.h);
            let px = b.GetPixelSize();
            let exact = (px.width as f32 - r.w * self.scale).abs() < 0.51;
            let mode = if exact { D2D1_INTERPOLATION_MODE_NEAREST_NEIGHBOR } else { D2D1_INTERPOLATION_MODE_HIGH_QUALITY_CUBIC };
            self.ctx.DrawBitmap(b, Some(&r.d2d()), opacity, mode, None, None);
        }
    }
}
