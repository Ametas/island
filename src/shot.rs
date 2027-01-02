//! Скриншот области с рисованием. Это отдельный короткий процесс: снимок экрана весит десятки
//! мегабайт, и жить они должны, только пока человек выделяет и рисует. На диск ничего не пишем.

use crate::anim::Spring;
use std::{cell::RefCell, time::Instant};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dwm::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::*,
        },
        System::{DataExchange::*, LibraryLoader::GetModuleHandleW, Memory::*, Threading::CreateMutexW},
        UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
    },
};
use windows_numerics::{Matrix3x2, Vector2};

// ---- Геометрия ------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Area {
    l: i32,
    t: i32,
    r: i32,
    b: i32,
}

impl Area {
    fn new(a: (i32, i32), b: (i32, i32)) -> Self {
        Self { l: a.0.min(b.0), t: a.1.min(b.1), r: a.0.max(b.0), b: a.1.max(b.1) }
    }
    fn w(&self) -> i32 {
        self.r - self.l
    }
    fn h(&self) -> i32 {
        self.b - self.t
    }
    fn is_empty(&self) -> bool {
        self.w() <= 0 || self.h() <= 0
    }
    fn has(&self, x: i32, y: i32) -> bool {
        (self.l..self.r).contains(&x) && (self.t..self.b).contains(&y)
    }
    fn grow(&self, by: i32) -> Self {
        Self { l: self.l - by, t: self.t - by, r: self.r + by, b: self.b + by }
    }
    fn union(&self, o: &Self) -> Self {
        if self.is_empty() {
            return *o;
        }
        if o.is_empty() {
            return *self;
        }
        Self { l: self.l.min(o.l), t: self.t.min(o.t), r: self.r.max(o.r), b: self.b.max(o.b) }
    }
    fn cut(&self, o: &Self) -> Self {
        Self { l: self.l.max(o.l), t: self.t.max(o.t), r: self.r.min(o.r), b: self.b.min(o.b) }
    }
}

const LEFT: u8 = 1;
const UP: u8 = 2;
const RIGHT: u8 = 4;
const DOWN: u8 = 8;

/// Какие края области под курсором: 0 — никакие.
fn edges(a: &Area, x: i32, y: i32, reach: i32) -> u8 {
    if !a.grow(reach).has(x, y) {
        return 0;
    }
    let near = |v: i32, edge: i32, bit: u8| if (v - edge).abs() <= reach { bit } else { 0 };
    near(x, a.l, LEFT) | near(y, a.t, UP) | near(x, a.r, RIGHT) | near(y, a.b, DOWN)
}

fn resize(a: &Area, edges: u8, x: i32, y: i32) -> Area {
    let pick = |bit: u8, new: i32, old: i32| if edges & bit != 0 { new } else { old };
    Area::new((pick(LEFT, x, a.l), pick(UP, y, a.t)), (pick(RIGHT, x, a.r), pick(DOWN, y, a.b)))
}

// ---- Рисунок --------------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Tool {
    Pen,
    Line,
    Arrow,
    Rect,
    Ellipse,
}

const TOOLS: [Tool; 5] = [Tool::Pen, Tool::Line, Tool::Arrow, Tool::Rect, Tool::Ellipse];
const COLORS: [(f32, f32, f32); 6] =
    [(0.96, 0.22, 0.22), (1.0, 0.80, 0.16), (0.24, 0.80, 0.42), (0.16, 0.56, 1.0), (1.0, 1.0, 1.0), (0.05, 0.05, 0.06)];
const WIDTHS: [f32; 4] = [2.0, 4.0, 8.0, 14.0];

#[derive(Clone, PartialEq, Debug)]
struct Shape {
    tool: Tool,
    points: Vec<(f32, f32)>,
    color: usize,
    width: f32,
}

impl Shape {
    fn add(&mut self, x: f32, y: f32, straight: bool) {
        if self.tool == Tool::Pen {
            let (px, py) = *self.points.last().unwrap();
            if (x - px).hypot(y - py) >= 2.0 {
                self.points.push((x, y));
            }
            return;
        }
        let start = self.points[0];
        self.points.truncate(1);
        self.points.push(if straight { straighten(self.tool, start, (x, y)) } else { (x, y) });
    }

    /// Случайный щелчок фигурой не считаем.
    fn is_tiny(&self) -> bool {
        let b = self.bounds(0.0);
        b.w().max(b.h()) < 4
    }

    fn bounds(&self, extra: f32) -> Area {
        let mut a = Area { l: i32::MAX, t: i32::MAX, r: i32::MIN, b: i32::MIN };
        for (x, y) in &self.points {
            let e = extra;
            a = Area {
                l: a.l.min((x - e).floor() as i32),
                t: a.t.min((y - e).floor() as i32),
                r: a.r.max((x + e).ceil() as i32),
                b: a.b.max((y + e).ceil() as i32),
            };
        }
        a
    }

    fn touched(&self) -> Area {
        self.bounds(self.width * 5.0 + 12.0)
    }
}

/// С Shift: квадрат, круг и линия под углом, кратным 45°.
fn straighten(tool: Tool, a: (f32, f32), b: (f32, f32)) -> (f32, f32) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    if matches!(tool, Tool::Rect | Tool::Ellipse) {
        let side = dx.abs().max(dy.abs());
        return (a.0 + side.copysign(dx), a.1 + side.copysign(dy));
    }
    let step = std::f32::consts::FRAC_PI_4;
    let (sin, cos) = ((dy.atan2(dx) / step).round() * step).sin_cos();
    let len = dx.hypot(dy);
    (a.0 + cos * len, a.1 + sin * len)
}

/// Конец черты и наконечник стрелки.
fn arrow(a: (f32, f32), b: (f32, f32), width: f32) -> ((f32, f32), [(f32, f32); 3]) {
    let len = (b.0 - a.0).hypot(b.1 - a.1).max(0.01);
    let (ux, uy) = ((b.0 - a.0) / len, (b.1 - a.1) / len);
    let head = (width * 3.2 + 8.0).min(len);
    let half = head * 0.5;
    let base = (b.0 - ux * head, b.1 - uy * head);
    // Черта кончается внутри наконечника, чтобы не торчать из острия.
    let end = (b.0 - ux * head * 0.8, b.1 - uy * head * 0.8);
    (end, [b, (base.0 - uy * half, base.1 + ux * half), (base.0 + uy * half, base.1 - ux * half)])
}

// ---- Панель инструментов --------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Debug)]
enum Button {
    Tool(usize),
    Width,
    Color(usize),
    Undo,
    Cancel,
    Done,
}

const BUTTONS: [Button; 15] = [
    Button::Tool(0),
    Button::Tool(1),
    Button::Tool(2),
    Button::Tool(3),
    Button::Tool(4),
    Button::Width,
    Button::Color(0),
    Button::Color(1),
    Button::Color(2),
    Button::Color(3),
    Button::Color(4),
    Button::Color(5),
    Button::Undo,
    Button::Cancel,
    Button::Done,
];
const BAR_H: f32 = 44.0;
const BAR_PAD: f32 = 8.0;

fn button_w(b: Button) -> f32 {
    if matches!(b, Button::Color(_)) { 26.0 } else { 36.0 }
}

/// Место панели: под областью, над ней, а если негде — внутри у нижнего края.
fn bar_place(sel: &Area, screen: &Area, k: f32) -> Area {
    let w = ((BUTTONS.iter().map(|b| button_w(*b)).sum::<f32>() + BAR_PAD * 2.0) * k) as i32;
    let (h, gap) = ((BAR_H * k) as i32, (10.0 * k) as i32);
    let x = ((sel.l + sel.r - w) / 2).min(screen.r - w - gap).max(screen.l + gap);
    let y = if sel.b + gap + h <= screen.b {
        sel.b + gap
    } else if sel.t - gap - h >= screen.t {
        sel.t - gap - h
    } else {
        sel.b.min(screen.b) - h - gap
    };
    Area { l: x, t: y, r: x + w, b: y + h }
}

/// Кнопки с их левым краем и шириной.
fn buttons(bar: &Area, k: f32) -> impl Iterator<Item = (Button, f32, f32)> {
    let mut x = bar.l as f32 + BAR_PAD * k;
    BUTTONS.iter().map(move |&b| {
        let w = button_w(b) * k;
        x += w;
        (b, x - w, w)
    })
}

fn button_at(bar: &Area, k: f32, x: i32, y: i32) -> Option<Button> {
    let x_f = x as f32;
    buttons(bar, k).find(|(_, l, w)| bar.has(x, y) && x_f >= *l && x_f < l + w).map(|b| b.0)
}

// ---- Картинки и рисование -------------------------------------------------------------------

/// Картинка в памяти, 32 бита на точку, строки сверху вниз.
struct Canvas {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Canvas {
    unsafe fn new(w: i32, h: i32) -> Result<Self> {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let dc = CreateCompatibleDC(None);
        let old = SelectObject(dc, bmp.into());
        Ok(Self { dc, bmp, old, bits: bits.cast(), w, h })
    }

    fn pixels(&self) -> &[u8] {
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(self.bits, (self.w * self.h * 4) as usize)
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

const fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}
const WHITE: D2D1_COLOR_F = rgba(1.0, 1.0, 1.0, 1.0);
const BLUE: D2D1_COLOR_F = rgba(0.16, 0.64, 0.93, 1.0);
const GREEN: D2D1_COLOR_F = rgba(0.36, 0.86, 0.56, 1.0);

fn v(p: (f32, f32)) -> Vector2 {
    Vector2 { X: p.0, Y: p.1 }
}
fn color(i: usize) -> D2D1_COLOR_F {
    let (r, g, b) = COLORS[i];
    rgba(r, g, b, 1.0)
}

/// Высота листа в точках.
const SHEET_H: i32 = 256;

struct Gfx {
    d2d: ID2D1Factory,
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    round: ID2D1StrokeStyle,
    label: IDWriteTextFormat,
    symbol: IDWriteTextFormat,
    /// Прозрачный лист, на котором рисуем перед наложением на снимок.
    sheet: Canvas,
}

impl Gfx {
    unsafe fn new(width: i32) -> Result<Self> {
        let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
        let props = D2D1_RENDER_TARGET_PROPERTIES {
            r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            ..Default::default()
        };
        let rt = d2d.CreateDCRenderTarget(&props)?;
        rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
        let brush = rt.CreateSolidColorBrush(&WHITE, None)?;
        let style = D2D1_STROKE_STYLE_PROPERTIES {
            startCap: D2D1_CAP_STYLE_ROUND,
            endCap: D2D1_CAP_STYLE_ROUND,
            lineJoin: D2D1_LINE_JOIN_ROUND,
            miterLimit: 10.0,
            ..Default::default()
        };
        let round = d2d.CreateStrokeStyle(&style, None)?;
        let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let font = |family: PCWSTR, size: f32, weight| -> Result<IDWriteTextFormat> {
            let (style, stretch) = (DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL);
            let f = dwrite.CreateTextFormat(family, None, weight, style, stretch, size, w!(""))?;
            f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
            f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
            Ok(f)
        };
        let label = font(w!("Segoe UI"), 12.5, DWRITE_FONT_WEIGHT_SEMI_BOLD)?;
        let symbol = font(w!("Segoe MDL2 Assets"), 15.0, DWRITE_FONT_WEIGHT_NORMAL)?;
        Ok(Self { d2d, rt, brush, round, label, symbol, sheet: Canvas::new(width, SHEET_H)? })
    }

    /// Рисует поверх части `area` картинки в её собственных координатах. Идём полосами: один
    /// невысокий лист вместо ещё одного кадра во весь экран. `f` получает текущую полосу.
    unsafe fn on(&self, dc: HDC, area: &Area, f: impl Fn(&Area) -> Result<()>) -> Result<()> {
        let mut t = area.t;
        while t < area.b {
            let band = Area { t, b: (t + SHEET_H).min(area.b), ..*area };
            let (w, h) = (band.w(), band.h());
            self.rt.BindDC(self.sheet.dc, &RECT { left: 0, top: 0, right: w, bottom: h })?;
            self.rt.BeginDraw();
            self.rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
            self.move_to(-band.l as f32, -band.t as f32, 1.0);
            let done = f(&band);
            self.rt.EndDraw(None, None)?;
            done?;
            let blend =
                BLENDFUNCTION { SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8, ..Default::default() };
            AlphaBlend(dc, band.l, band.t, w, h, self.sheet.dc, 0, 0, w, h, blend).ok()?;
            t = band.b;
        }
        Ok(())
    }

    unsafe fn move_to(&self, x: f32, y: f32, k: f32) {
        self.rt.SetTransform(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: x, M32: y });
    }

    unsafe fn line(&self, a: (f32, f32), b: (f32, f32), width: f32) {
        self.rt.DrawLine(v(a), v(b), &self.brush, width, &self.round);
    }

    unsafe fn polygon(&self, points: &[(f32, f32)]) -> Result<()> {
        let g = self.d2d.CreatePathGeometry()?;
        let sink = g.Open()?;
        sink.BeginFigure(v(points[0]), D2D1_FIGURE_BEGIN_FILLED);
        points[1..].iter().for_each(|p| sink.AddLine(v(*p)));
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        self.rt.FillGeometry(&g, &self.brush, None);
        self.rt.DrawGeometry(&g, &self.brush, 1.5, &self.round);
        Ok(())
    }

    /// Свободная линия: кривые через середины отрезков скругляют ломаную от мыши.
    unsafe fn stroke(&self, points: &[(f32, f32)], width: f32) -> Result<()> {
        let g = self.d2d.CreatePathGeometry()?;
        let sink = g.Open()?;
        sink.BeginFigure(v(points[0]), D2D1_FIGURE_BEGIN_HOLLOW);
        for p in points.windows(2).skip(1) {
            let middle = ((p[0].0 + p[1].0) / 2.0, (p[0].1 + p[1].1) / 2.0);
            sink.AddQuadraticBezier(&D2D1_QUADRATIC_BEZIER_SEGMENT { point1: v(p[0]), point2: v(middle) });
        }
        sink.AddLine(v(*points.last().unwrap()));
        sink.EndFigure(D2D1_FIGURE_END_OPEN);
        sink.Close()?;
        self.rt.DrawGeometry(&g, &self.brush, width, &self.round);
        Ok(())
    }

    unsafe fn shape(&self, s: &Shape) -> Result<()> {
        self.brush.SetColor(&color(s.color));
        if s.points.len() < 2 {
            return Ok(());
        }
        let (a, b) = (s.points[0], s.points[1]);
        match s.tool {
            Tool::Pen => self.stroke(&s.points, s.width)?,
            Tool::Line => self.line(a, b, s.width),
            Tool::Arrow => {
                let (end, head) = arrow(a, b, s.width);
                self.line(a, end, s.width);
                self.polygon(&head)?;
            }
            Tool::Rect => {
                let r = D2D_RECT_F { left: a.0.min(b.0), top: a.1.min(b.1), right: a.0.max(b.0), bottom: a.1.max(b.1) };
                self.rt.DrawRectangle(&r, &self.brush, s.width, &self.round);
            }
            Tool::Ellipse => {
                let point = v(((a.0 + b.0) / 2.0, (a.1 + b.1) / 2.0));
                let e = D2D1_ELLIPSE { point, radiusX: (b.0 - a.0).abs() / 2.0, radiusY: (b.1 - a.1).abs() / 2.0 };
                self.rt.DrawEllipse(&e, &self.brush, s.width, &self.round);
            }
        }
        Ok(())
    }

    unsafe fn rounded(&self, r: D2D_RECT_F, radius: f32, c: D2D1_COLOR_F) {
        self.brush.SetColor(&c);
        self.rt.FillRoundedRectangle(&D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }, &self.brush);
    }

    unsafe fn dot(&self, x: f32, y: f32, r: f32, c: D2D1_COLOR_F) {
        self.brush.SetColor(&c);
        self.rt.FillEllipse(&D2D1_ELLIPSE { point: v((x, y)), radiusX: r, radiusY: r }, &self.brush);
    }

    unsafe fn text(&self, s: &str, f: &IDWriteTextFormat, r: D2D_RECT_F, c: D2D1_COLOR_F) {
        self.brush.SetColor(&c);
        let s: Vec<u16> = s.encode_utf16().collect();
        self.rt.DrawText(&s, f, &r, &self.brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
    }
}

fn box_at(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}

/// Готовая картинка: вырезанная область вместе с рисунком.
unsafe fn compose(gfx: &Gfx, screen: &Canvas, sel: &Area, shapes: &[Shape]) -> Result<Canvas> {
    let out = Canvas::new(sel.w(), sel.h())?;
    BitBlt(out.dc, 0, 0, out.w, out.h, Some(screen.dc), sel.l, sel.t, SRCCOPY)?;
    gfx.on(out.dc, &Area { l: 0, t: 0, r: out.w, b: out.h }, |band| {
        gfx.move_to((-sel.l - band.l) as f32, (-sel.t - band.t) as f32, 1.0);
        shapes.iter().try_for_each(|s| gfx.shape(s))
    })?;
    Ok(out)
}

/// CF_DIB, 24 бита: без канала прозрачности его одинаково понимают все программы.
fn dib(c: &Canvas) -> Vec<u8> {
    let stride = (c.w as usize * 3 + 3) & !3;
    let header = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: c.w,
        biHeight: c.h,
        biPlanes: 1,
        biBitCount: 24,
        biSizeImage: (stride * c.h as usize) as u32,
        ..Default::default()
    };
    let head = size_of_val(&header);
    let mut out = vec![0u8; head + stride * c.h as usize];
    unsafe { out.as_mut_ptr().copy_from_nonoverlapping((&raw const header).cast(), head) };
    let rows = c.pixels().chunks_exact(c.w as usize * 4).rev();
    for (to, from) in out[head..].chunks_exact_mut(stride).zip(rows) {
        for (t, f) in to.chunks_exact_mut(3).zip(from.chunks_exact(4)) {
            t.copy_from_slice(&f[..3]);
        }
    }
    out
}

unsafe fn to_clipboard(hwnd: HWND, data: &[u8]) -> Result<()> {
    const CF_DIB: u32 = 8;
    // Буфер может на миг держать другая программа, например его история.
    let mut tries = 0;
    while let Err(e) = OpenClipboard(Some(hwnd)) {
        tries += 1;
        if tries == 20 {
            return Err(e);
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    let put = || -> Result<()> {
        EmptyClipboard()?;
        let h = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
        let p = GlobalLock(h).cast::<u8>();
        if p.is_null() {
            return Err(Error::from_thread());
        }
        p.copy_from_nonoverlapping(data.as_ptr(), data.len());
        let _ = GlobalUnlock(h);
        // Дальше память принадлежит системе и переживёт наш процесс.
        SetClipboardData(CF_DIB, Some(HANDLE(h.0)))?;
        Ok(())
    };
    let done = put();
    let _ = CloseClipboard();
    done
}

// ---- Окно -----------------------------------------------------------------------------------

enum Ev {
    Move(i32, i32),
    Down(i32, i32),
    Up(i32, i32),
    Double,
    Right,
    Wheel(i32),
    Key(VIRTUAL_KEY),
    Paint,
}

thread_local! {
    static EVENTS: RefCell<Vec<Ev>> = const { RefCell::new(Vec::new()) };
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let (x, y) = ((lp.0 & 0xffff) as i16 as i32, (lp.0 >> 16 & 0xffff) as i16 as i32);
    let push = |e| EVENTS.with_borrow_mut(|q| q.push(e));
    match msg {
        WM_MOUSEMOVE => push(Ev::Move(x, y)),
        WM_LBUTTONDOWN => push(Ev::Down(x, y)),
        WM_LBUTTONUP => push(Ev::Up(x, y)),
        WM_LBUTTONDBLCLK => push(Ev::Double),
        WM_RBUTTONUP => push(Ev::Right),
        WM_MOUSEWHEEL => push(Ev::Wheel((wp.0 >> 16) as i16 as i32)),
        WM_KEYDOWN => push(Ev::Key(VIRTUAL_KEY(wp.0 as u16))),
        WM_SETCURSOR | WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => {
            let _ = unsafe { ValidateRect(Some(hwnd), None) };
            push(Ev::Paint);
        }
        WM_CLOSE | WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

/// Окна под курсором для захвата одним щелчком, сверху вниз, в координатах снимка.
unsafe fn windows_below(origin: (i32, i32)) -> Vec<Area> {
    unsafe extern "system" fn each(w: HWND, out: LPARAM) -> BOOL {
        let out = &mut *(out.0 as *mut Vec<RECT>);
        let mut cloaked = 0u32;
        let _ = DwmGetWindowAttribute(w, DWMWA_CLOAKED, (&raw mut cloaked).cast(), 4);
        let through = GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0;
        if IsWindowVisible(w).as_bool() && !IsIconic(w).as_bool() && cloaked == 0 && !through {
            let mut r = RECT::default();
            // Рамка без невидимых полей, которые Windows добавляет для захвата мышью.
            let size = size_of::<RECT>() as u32;
            if DwmGetWindowAttribute(w, DWMWA_EXTENDED_FRAME_BOUNDS, (&raw mut r).cast(), size).is_ok() {
                out.push(r);
            }
        }
        true.into()
    }
    let mut rects: Vec<RECT> = Vec::new();
    let _ = EnumWindows(Some(each), LPARAM(&raw mut rects as isize));
    let area = |r: RECT| Area { l: r.left - origin.0, t: r.top - origin.1, r: r.right - origin.0, b: r.bottom - origin.1 };
    rects.into_iter().map(area).filter(|a| a.w() > 20 && a.h() > 20).collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    /// Выделяем область от этой точки.
    Select(i32, i32),
    Resize(u8),
    Draw,
}

struct Shot {
    hwnd: HWND,
    gfx: Gfx,
    /// Снимок экрана и кадр, который показываем.
    screen: Canvas,
    frame: Canvas,
    all: Area,
    origin: (i32, i32),
    windows: Vec<Area>,
    /// Область под курсором до выделения.
    hover: Area,
    sel: Option<Area>,
    drag: Drag,
    shapes: Vec<Shape>,
    undone: Vec<Shape>,
    tool: usize,
    color: usize,
    width: usize,
    hot: Option<Button>,
    /// Масштаб и границы монитора, на котором выделена область.
    k: f32,
    monitor: Area,
    dirty: Area,
}

impl Shot {
    fn bar(&self) -> Option<Area> {
        let busy = matches!(self.drag, Drag::Select(..) | Drag::Resize(_));
        (!busy).then(|| self.sel.map(|s| bar_place(&s, &self.monitor, self.k))).flatten()
    }

    fn mark(&mut self, a: Area) {
        self.dirty = self.dirty.union(&a);
    }

    /// Всё, что нарисовано вокруг выделения: рамка, размер, панель.
    fn mark_selection(&mut self) {
        let edge = (40.0 * self.k) as i32;
        if let Some(s) = self.sel {
            self.mark(s.grow(edge));
        }
        if let Some(b) = self.bar() {
            self.mark(b.grow(4));
        }
        let hover = self.hover.grow(edge);
        self.mark(hover);
    }

    unsafe fn find_monitor(&mut self, x: i32, y: i32) {
        let point = POINT { x: x + self.origin.0, y: y + self.origin.1 };
        let m = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut info);
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        self.k = dx as f32 / 96.0;
        let (r, o) = (info.rcMonitor, self.origin);
        self.monitor = Area { l: r.left - o.0, t: r.top - o.1, r: r.right - o.0, b: r.bottom - o.1 };
    }

    unsafe fn hover_at(&mut self, x: i32, y: i32) {
        self.find_monitor(x, y);
        let found = self.windows.iter().find(|w| w.has(x, y)).copied().unwrap_or(self.monitor);
        let found = found.cut(&self.all);
        if found != self.hover {
            self.mark_selection();
            self.hover = found;
            self.mark_selection();
        }
    }

    unsafe fn set_cursor(&self, x: i32, y: i32) {
        let id = match (self.sel, self.drag) {
            (Some(_), _) if self.hot.is_some() => IDC_HAND,
            (Some(s), Drag::None) => match edges(&s, x, y, self.reach()) {
                0 => IDC_CROSS,
                e if e == LEFT || e == RIGHT => IDC_SIZEWE,
                e if e == UP || e == DOWN => IDC_SIZENS,
                e if e == LEFT | UP || e == RIGHT | DOWN => IDC_SIZENWSE,
                _ => IDC_SIZENESW,
            },
            _ => IDC_CROSS,
        };
        if let Ok(c) = LoadCursorW(None, id) {
            SetCursor(Some(c));
        }
    }

    fn reach(&self) -> i32 {
        (6.0 * self.k) as i32
    }

    unsafe fn moved(&mut self, x: i32, y: i32) {
        let (cx, cy) = (x.clamp(0, self.all.r), y.clamp(0, self.all.b));
        match self.drag {
            Drag::Select(sx, sy) => {
                self.mark_selection();
                self.sel = Some(Area::new((sx, sy), (cx, cy)));
                self.mark_selection();
            }
            Drag::Resize(e) => {
                self.mark_selection();
                if let Some(s) = self.sel {
                    let new = resize(&s, e, cx, cy);
                    // Край перетащили через противоположный: дальше тянем уже его.
                    let flip = |bit: u8, other: u8, crossed: bool| if crossed && e & bit != 0 { bit | other } else { 0 };
                    let crossed = flip(LEFT, RIGHT, cx > s.r) | flip(RIGHT, LEFT, cx < s.l)
                        | flip(UP, DOWN, cy > s.b) | flip(DOWN, UP, cy < s.t);
                    self.drag = Drag::Resize(e ^ crossed);
                    self.sel = Some(new);
                }
                self.mark_selection();
            }
            Drag::Draw => {
                let straight = GetKeyState(VK_SHIFT.0 as i32) < 0;
                if let Some(s) = self.shapes.last_mut() {
                    let before = s.touched();
                    s.add(x as f32, y as f32, straight);
                    let after = s.touched();
                    self.mark(before.union(&after));
                }
            }
            Drag::None if self.sel.is_none() => self.hover_at(x, y),
            Drag::None => {
                let hot = self.bar().and_then(|b| button_at(&b, self.k, x, y));
                if hot != self.hot {
                    self.hot = hot;
                    if let Some(b) = self.bar() {
                        self.mark(b.grow(4));
                    }
                }
            }
        }
        self.set_cursor(x, y);
    }

    unsafe fn down(&mut self, x: i32, y: i32) -> Option<bool> {
        SetCapture(self.hwnd);
        let Some(sel) = self.sel else {
            self.drag = Drag::Select(x, y);
            return None;
        };
        if let Some(bar) = self.bar().filter(|b| b.has(x, y)) {
            return self.press(button_at(&bar, self.k, x, y)?);
        }
        let e = edges(&sel, x, y, self.reach());
        if e != 0 {
            self.mark_selection();
            self.drag = Drag::Resize(e);
        } else if sel.has(x, y) {
            self.undone.clear();
            let width = WIDTHS[self.width] * self.k;
            let points = vec![(x as f32, y as f32)];
            self.shapes.push(Shape { tool: TOOLS[self.tool], points, color: self.color, width });
            self.drag = Drag::Draw;
        } else if self.shapes.is_empty() {
            // Ещё ничего не нарисовано: можно просто выделить заново.
            self.mark_selection();
            self.sel = None;
            self.drag = Drag::Select(x, y);
        }
        None
    }

    unsafe fn up(&mut self, x: i32, y: i32) {
        // Последнее движение могло прийти вместе с отпусканием кнопки.
        self.moved(x, y);
        let _ = ReleaseCapture();
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        match drag {
            Drag::Select(sx, sy) => {
                self.mark_selection();
                // Щелчок без протяжки берёт окно под курсором целиком.
                if (x - sx).abs() < 5 && (y - sy).abs() < 5 {
                    self.sel = None;
                    self.hover_at(x, y);
                    self.sel = Some(self.hover).filter(|a| !a.is_empty());
                }
                self.sel = self.sel.filter(|a| a.w() > 2 && a.h() > 2);
                if let Some(s) = self.sel {
                    self.find_monitor((s.l + s.r) / 2, (s.t + s.b) / 2);
                }
                self.mark_selection();
            }
            Drag::Resize(_) => self.mark_selection(),
            Drag::Draw => {
                if let Some(s) = self.shapes.pop_if(|s| s.is_tiny()) {
                    self.mark(s.touched());
                }
            }
            Drag::None => {}
        }
        self.moved(x, y);
    }

    fn undo(&mut self) {
        if let Some(s) = self.shapes.pop() {
            self.mark(s.touched());
            self.undone.push(s);
            self.mark_selection();
        }
    }

    /// `Some(true)` — готово, `Some(false)` — отмена.
    fn press(&mut self, b: Button) -> Option<bool> {
        match b {
            Button::Tool(i) => self.tool = i,
            Button::Color(i) => self.color = i,
            Button::Width => self.width = (self.width + 1) % WIDTHS.len(),
            Button::Undo => self.undo(),
            Button::Cancel => return Some(false),
            Button::Done => return Some(true),
        }
        if let Some(bar) = self.bar() {
            self.mark(bar.grow(4));
        }
        None
    }

    unsafe fn key(&mut self, key: VIRTUAL_KEY) -> Option<bool> {
        let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
        match key {
            VK_ESCAPE => return Some(false),
            VK_RETURN | VK_SPACE => return self.finish(),
            VK_C if ctrl => return self.finish(),
            _ if self.drag != Drag::None => {}
            VK_A if ctrl => {
                self.mark(self.all);
                self.sel = Some(self.all);
            }
            VK_Z if ctrl => self.undo(),
            VK_Y if ctrl => {
                if let Some(s) = self.undone.pop() {
                    self.mark(s.touched());
                    self.shapes.push(s);
                }
            }
            _ if (VK_1.0..=VK_5.0).contains(&key.0) => return self.press(Button::Tool((key.0 - VK_1.0) as usize)),
            _ => {}
        }
        None
    }

    /// Enter без выделения берёт то, что подсвечено.
    fn finish(&mut self) -> Option<bool> {
        if self.sel.is_none() {
            self.sel = Some(self.hover).filter(|a| !a.is_empty());
        }
        self.sel.map(|_| true)
    }

    unsafe fn copy(&self) -> Result<()> {
        let Some(sel) = self.sel else { return Err(E_FAIL.into()) };
        let image = compose(&self.gfx, &self.screen, &sel.cut(&self.all), &self.shapes)?;
        to_clipboard(self.hwnd, &dib(&image))
    }

    /// Перерисовывает испорченную часть кадра и показывает её.
    unsafe fn paint(&mut self) -> Result<()> {
        let d = self.dirty.cut(&self.all);
        self.dirty = Area::default();
        if d.is_empty() {
            return Ok(());
        }
        let f = &self.frame;
        let picked = self.sel.unwrap_or(self.hover).cut(&self.all);
        BitBlt(f.dc, d.l, d.t, d.w(), d.h(), Some(self.screen.dc), d.l, d.t, SRCCOPY)?;
        // Затемняем всё вокруг выделения четырьмя полосами.
        let p = picked.cut(&d);
        let p = if p.is_empty() { Area { l: d.l, t: d.t, r: d.l, b: d.t } } else { p };
        for a in [
            Area { b: p.t, ..d },
            Area { t: p.b, ..d },
            Area { r: p.l, t: p.t, b: p.b, ..d },
            Area { l: p.r, t: p.t, b: p.b, ..d },
        ] {
            if !a.is_empty() {
                let blend = BLENDFUNCTION { SourceConstantAlpha: SHADE, ..Default::default() };
                let _ = AlphaBlend(f.dc, a.l, a.t, a.w(), a.h(), self.black(), 0, 0, 1, 1, blend);
            }
        }
        self.gfx.on(f.dc, &d, |band| self.overlay(band, &picked))?;
        self.show(&d);
        Ok(())
    }

    /// Чёрная точка, которую AlphaBlend растягивает на затемнение.
    unsafe fn black(&self) -> HDC {
        thread_local! {
            static DOT: Option<Canvas> = unsafe { Canvas::new(1, 1).ok() };
        }
        DOT.with(|d| d.as_ref().map_or(HDC::default(), |d| d.dc))
    }

    unsafe fn show(&self, d: &Area) {
        let dc = GetDC(Some(self.hwnd));
        let _ = BitBlt(dc, d.l, d.t, d.w(), d.h(), Some(self.frame.dc), d.l, d.t, SRCCOPY);
        ReleaseDC(Some(self.hwnd), dc);
    }

    unsafe fn overlay(&self, band: &Area, picked: &Area) -> Result<()> {
        let (g, k) = (&self.gfx, self.k);
        let base = (-band.l as f32, -band.t as f32);
        let edge = |a: &Area, by: f32| D2D_RECT_F {
            left: a.l as f32 - by,
            top: a.t as f32 - by,
            right: a.r as f32 + by,
            bottom: a.b as f32 + by,
        };
        g.rt.PushAxisAlignedClip(&edge(picked, 0.0), D2D1_ANTIALIAS_MODE_ALIASED);
        let drawn = self.shapes.iter().try_for_each(|s| g.shape(s));
        g.rt.PopAxisAlignedClip();
        drawn?;

        g.brush.SetColor(&BLUE);
        g.rt.DrawRectangle(&edge(picked, 0.75 * k), &g.brush, 1.5 * k, None);
        if self.sel.is_some() && self.drag != Drag::Draw {
            let (mx, my) = ((picked.l + picked.r) / 2, (picked.t + picked.b) / 2);
            for (x, y) in [
                (picked.l, picked.t), (mx, picked.t), (picked.r, picked.t), (picked.l, my),
                (picked.r, my), (picked.l, picked.b), (mx, picked.b), (picked.r, picked.b),
            ] {
                g.dot(x as f32, y as f32, 4.5 * k, WHITE);
                g.dot(x as f32, y as f32, 3.3 * k, BLUE);
            }
        }

        // Размер области: над ней, а если она упёрлась в верх — внутри.
        let size = format!("{} × {}", picked.w(), picked.h());
        let w = 24.0 + size.chars().count() as f32 * 7.0;
        let y = if picked.t as f32 > 34.0 * k { picked.t as f32 - 32.0 * k } else { picked.t as f32 + 8.0 * k };
        g.move_to(base.0 + picked.l as f32, base.1 + y, k);
        g.rounded(box_at(0.0, 0.0, w, 24.0), 12.0, rgba(0.02, 0.02, 0.025, 0.92));
        g.text(&size, &g.label, box_at(0.0, 0.0, w, 24.0), WHITE);

        if let Some(bar) = self.bar() {
            self.toolbar(&bar, base);
        }
        g.move_to(base.0, base.1, 1.0);
        Ok(())
    }

    unsafe fn toolbar(&self, bar: &Area, base: (f32, f32)) {
        let (g, k) = (&self.gfx, self.k);
        g.move_to(base.0 + bar.l as f32, base.1 + bar.t as f32, k);
        let w = bar.w() as f32 / k;
        g.rounded(box_at(0.0, 0.0, w, BAR_H), BAR_H / 2.0, rgba(0.02, 0.02, 0.025, 1.0));
        g.brush.SetColor(&rgba(1.0, 1.0, 1.0, 0.14));
        let edge = D2D1_ROUNDED_RECT { rect: box_at(0.5, 0.5, w - 1.0, BAR_H - 1.0), radiusX: 21.5, radiusY: 21.5 };
        g.rt.DrawRoundedRectangle(&edge, &g.brush, 1.0, None);
        for (b, x, bw) in buttons(&Area { l: 0, ..*bar }, 1.0) {
            let (cx, cy) = (x + bw / 2.0, BAR_H / 2.0);
            let chosen = b == Button::Tool(self.tool);
            let hot = self.hot == Some(b);
            if chosen || (hot && !matches!(b, Button::Color(_))) {
                let c = if chosen { BLUE } else { rgba(1.0, 1.0, 1.0, 0.14) };
                g.rounded(box_at(cx - 15.0, cy - 15.0, 30.0, 30.0), 10.0, c);
            }
            g.brush.SetColor(&WHITE);
            let symbol = box_at(cx - 15.0, cy - 14.0, 30.0, 30.0);
            match b {
                Button::Tool(i) => match TOOLS[i] {
                    Tool::Pen => {
                        let wave: Vec<_> = (0..=8).map(|i| (cx - 8.0 + 2.0 * i as f32, cy - 5.0 * (i as f32 * 0.8).sin())).collect();
                        let _ = g.stroke(&wave, 2.0);
                    }
                    Tool::Line => g.line((cx - 7.0, cy + 6.0), (cx + 7.0, cy - 6.0), 2.0),
                    Tool::Arrow => {
                        g.line((cx - 7.0, cy + 6.0), (cx + 6.0, cy - 5.0), 2.0);
                        g.line((cx + 7.0, cy - 6.0), (cx - 0.5, cy - 6.0), 2.0);
                        g.line((cx + 7.0, cy - 6.0), (cx + 6.0, cy + 1.5), 2.0);
                    }
                    Tool::Rect => g.rt.DrawRectangle(&box_at(cx - 7.5, cy - 6.0, 15.0, 12.0), &g.brush, 2.0, &g.round),
                    Tool::Ellipse => {
                        let e = D2D1_ELLIPSE { point: v((cx, cy)), radiusX: 8.0, radiusY: 6.5 };
                        g.rt.DrawEllipse(&e, &g.brush, 2.0, None);
                    }
                },
                Button::Width => g.dot(cx, cy, 1.5 + WIDTHS[self.width] / 2.0, WHITE),
                Button::Color(i) => {
                    if i == self.color {
                        g.dot(cx, cy, 10.5, WHITE);
                        g.dot(cx, cy, 8.8, rgba(0.02, 0.02, 0.025, 1.0));
                    }
                    g.dot(cx, cy, if hot { 8.0 } else { 7.0 }, rgba(1.0, 1.0, 1.0, 0.35));
                    g.dot(cx, cy, if hot { 7.2 } else { 6.2 }, color(i));
                }
                Button::Undo => {
                    let c = rgba(1.0, 1.0, 1.0, if self.shapes.is_empty() { 0.35 } else { 1.0 });
                    g.text("\u{E7A7}", &g.symbol, symbol, c);
                }
                Button::Cancel => g.text("\u{E711}", &g.symbol, symbol, WHITE),
                Button::Done => g.text("\u{E8FB}", &g.symbol, symbol, GREEN),
            }
        }
    }
}

/// Затемнение между пилюлей и всем экраном: чёрное полупрозрачное окно, которое растёт и тает.
/// Смешивает его видеокарта, поэтому плавно и на больших экранах.
struct Flow {
    hwnd: HWND,
    pill: Area,
    full: Area,
    /// 0 — пилюля, 1 — весь экран.
    t: Spring,
}

extern "system" fn flow_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Непрозрачность затемнения.
const SHADE: u8 = 120;

impl Flow {
    unsafe fn new(pill: Area, full: Area) -> Result<Self> {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(flow_proc),
            hInstance: instance.into(),
            hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
            lpszClassName: w!("OstrovFlow"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE;
        let hwnd = CreateWindowExW(ex, class.lpszClassName, None, WS_POPUP, 0, 0, 1, 1, None, None, Some(instance.into()), None)?;
        Ok(Self { hwnd, pill, full, t: Spring::new(0.0, 0.42, 0.9, 0.004) })
    }

    unsafe fn place(&self) {
        let t = self.t.x.clamp(0.0, 1.0);
        let mix = |a: i32, b: i32| (a as f32 + (b - a) as f32 * t).round() as i32;
        let (p, f) = (self.pill, self.full);
        let a = Area { l: mix(p.l, f.l), t: mix(p.t, f.t), r: mix(p.r, f.r), b: mix(p.b, f.b) };
        // У пилюли скруглены края, у полного экрана скругления нет.
        let round = mix(p.h(), 0).max(0) + (160.0 * t * (1.0 - t)) as i32;
        let region = CreateRoundRectRgn(0, 0, a.w() + 1, a.h() + 1, round, round);
        SetWindowRgn(self.hwnd, Some(region), false);
        // Чернота тает раньше, чем окно доросло: экран видно почти сразу.
        let fade = (t * 1.5).min(1.0);
        let alpha = 255.0 + (SHADE as f32 - 255.0) * fade;
        let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha as u8, LWA_ALPHA);
        let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), a.l, a.t, a.w(), a.h(), SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }

    /// Ведёт затемнение к `target`. Прерывается, как только `stop` вернёт `true`.
    unsafe fn run(&mut self, target: f32, mut stop: impl FnMut() -> bool) {
        self.t.target = target;
        let mut last = Instant::now();
        loop {
            self.place();
            let _ = DwmFlush();
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            self.t.step(last.elapsed().as_secs_f32().clamp(0.002, 0.04));
            last = Instant::now();
            if self.t.settled() || stop() {
                self.t.snap();
                return self.place();
            }
        }
    }

    unsafe fn hide(&self) {
        let _ = ShowWindow(self.hwnd, SW_HIDE);
    }
}

fn parse_area(s: &str) -> Option<Area> {
    let n: Vec<i32> = s.split(',').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    let [l, t, r, b] = n[..] else { return None };
    Some(Area { l, t, r, b }).filter(|a| !a.is_empty())
}

fn animations_enabled() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let flags = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut on).cast()), flags);
    }
    on.as_bool()
}

/// `true` — процесс запускали ради скриншота.
pub fn child(args: &[String]) -> bool {
    let pill = match args {
        [a] if a == "--shot" => None,
        [a, pill] if a == "--shot" => parse_area(pill),
        _ => return false,
    };
    unsafe {
        let _mutex = CreateMutexW(None, false, w!("Local\\OstrovShot"));
        if GetLastError() != ERROR_ALREADY_EXISTS {
            let _ = run(pill);
        }
    }
    true
}

unsafe fn run(pill: Option<Area>) -> Result<()> {
    let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    let m = |i| GetSystemMetrics(i);
    let origin = (m(SM_XVIRTUALSCREEN), m(SM_YVIRTUALSCREEN));
    let (w, h) = (m(SM_CXVIRTUALSCREEN), m(SM_CYVIRTUALSCREEN));
    // Снимок — самое первое: меню и подсказки не успеют закрыться.
    let screen = Canvas::new(w, h)?;
    let desktop = GetDC(None);
    BitBlt(screen.dc, 0, 0, w, h, Some(desktop), origin.0, origin.1, SRCCOPY | CAPTUREBLT)?;
    ReleaseDC(None, desktop);
    let windows = windows_below(origin);

    let instance = GetModuleHandleW(None)?;
    let class = WNDCLASSW {
        style: CS_DBLCLKS,
        lpfnWndProc: Some(wndproc),
        hInstance: instance.into(),
        lpszClassName: w!("OstrovShot"),
        ..Default::default()
    };
    RegisterClassW(&class);
    let ex = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_LAYERED;
    let name = w!("Скриншот");
    let hwnd =
        CreateWindowExW(ex, class.lpszClassName, name, WS_POPUP, origin.0, origin.1, w, h, None, None, Some(instance.into()), None)?;
    // Сначала окно прозрачное: пустой кадр не мигнёт.
    SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA)?;
    let all = Area { l: 0, t: 0, r: w, b: h };
    let mut shot = Shot {
        hwnd,
        gfx: Gfx::new(w)?,
        screen,
        frame: Canvas::new(w, h)?,
        all,
        origin,
        windows,
        hover: Area::default(),
        sel: None,
        drag: Drag::None,
        shapes: Vec::new(),
        undone: Vec::new(),
        tool: 0,
        color: 0,
        width: 1,
        hot: None,
        k: 1.0,
        monitor: all,
        dirty: all,
    };
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    shot.hover_at(p.x - origin.0, p.y - origin.1);
    let full = Area { l: origin.0, t: origin.1, r: origin.0 + w, b: origin.1 + h };
    let mut flow = pill.filter(|_| animations_enabled()).and_then(|p| Flow::new(p, full).ok());
    // Пока затемнение растёт, под ним неподвижный снимок: окна и видео уже замерли.
    BitBlt(shot.frame.dc, 0, 0, w, h, Some(shot.screen.dc), 0, 0, SRCCOPY)?;
    let _ = ShowWindow(hwnd, SW_SHOW);
    let _ = SetForegroundWindow(hwnd);
    shot.show(&all);
    if let Some(flow) = &mut flow {
        flow.place();
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        // Кто торопится, может выделять сразу.
        flow.run(1.0, || EVENTS.with_borrow(|q| q.iter().any(|e| matches!(e, Ev::Down(..) | Ev::Key(_)))));
    }
    shot.paint()?;
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
    if let Some(flow) = &flow {
        flow.hide();
    }
    shot.set_cursor(0, 0);
    let result = work(&mut shot);
    if let Some(flow) = &mut flow {
        // Обратный путь: снимок убираем, затемнение стекает в островок.
        flow.place();
        // Прозрачное, а не скрытое: смена активного окна посреди анимации её подтормозила бы.
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        flow.t = Spring::new(1.0, 0.34, 0.95, 0.004);
        flow.run(0.0, || false);
    }
    result
}

/// Выделение и рисование до копирования или отмены.
unsafe fn work(shot: &mut Shot) -> Result<()> {
    let all = shot.all;
    let mut msg = MSG::default();
    while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
        DispatchMessageW(&msg);
        // Разбираем всё, что накопилось, и рисуем один раз.
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return Ok(());
            }
            DispatchMessageW(&msg);
        }
        for e in EVENTS.take() {
            let end = match e {
                Ev::Move(x, y) => {
                    shot.moved(x, y);
                    None
                }
                Ev::Down(x, y) => shot.down(x, y),
                Ev::Up(x, y) => {
                    shot.up(x, y);
                    None
                }
                Ev::Double => shot.finish(),
                Ev::Right => {
                    // Шаг назад: снимаем выделение вместе с рисунком, а без него выходим.
                    if shot.sel.is_none() {
                        Some(false)
                    } else {
                        shot.mark(all);
                        shot.sel = None;
                        shot.shapes.clear();
                        shot.hot = None;
                        None
                    }
                }
                Ev::Wheel(d) => {
                    let last = WIDTHS.len() - 1;
                    shot.width = if d > 0 { (shot.width + 1).min(last) } else { shot.width.saturating_sub(1) };
                    shot.mark_selection();
                    None
                }
                Ev::Key(key) => shot.key(key),
                Ev::Paint => {
                    shot.show(&all);
                    None
                }
            };
            match end {
                Some(false) => return Ok(()),
                // Буфер занят намертво: остаёмся, чтобы рисунок не пропал.
                Some(true) if shot.copy().is_ok() => return Ok(()),
                Some(true) => shot.mark(all),
                None => {}
            }
        }
        shot.paint()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Area = Area { l: 100, t: 100, r: 300, b: 200 };

    #[test]
    fn edges_and_resizing() {
        assert_eq!(edges(&A, 200, 150, 6), 0);
        assert_eq!(edges(&A, 97, 103, 6), LEFT | UP);
        assert_eq!(edges(&A, 300, 150, 6), RIGHT);
        assert_eq!(edges(&A, 300, 400, 6), 0);
        assert_eq!(resize(&A, RIGHT | DOWN, 250, 180), Area { r: 250, b: 180, ..A });
        // Край перетащили за противоположный: область вывернулась, а не стала отрицательной.
        assert_eq!(resize(&A, LEFT, 400, 0), Area { l: 300, r: 400, ..A });
    }

    #[test]
    fn toolbar_stays_on_screen() {
        let screen = Area { l: 0, t: 0, r: 1920, b: 1080 };
        for sel in [A, Area { b: 1070, ..A }, screen, Area { l: 1900, t: 500, r: 1919, b: 520 }] {
            let bar = bar_place(&sel, &screen, 1.0);
            assert!(bar.l >= 0 && bar.r <= 1920 && bar.t >= 0 && bar.b <= 1080, "{sel:?} → {bar:?}");
        }
        let bar = bar_place(&A, &screen, 1.5);
        let hits: Vec<Button> = buttons(&bar, 1.5)
            .map(|(_, x, w)| button_at(&bar, 1.5, (x + w / 2.0) as i32, bar.t + 20).unwrap())
            .collect();
        assert_eq!(hits, BUTTONS);
        assert_eq!(button_at(&bar, 1.5, bar.l + 100, bar.b + 5), None);
    }

    #[test]
    fn shift_straightens() {
        assert_eq!(straighten(Tool::Rect, (10.0, 10.0), (50.0, 0.0)), (50.0, -30.0));
        let (x, y) = straighten(Tool::Line, (0.0, 0.0), (100.0, 8.0));
        assert!(y.abs() < 0.01 && x > 99.0);
    }

    /// Вырезает, рисует и отдаёт картинку в формате буфера обмена.
    #[test]
    fn composes_image() {
        unsafe {
            let gfx = Gfx::new(400).unwrap();
            let screen = Canvas::new(400, 300).unwrap();
            let px = std::slice::from_raw_parts_mut(screen.bits, 400 * 300 * 4);
            px.chunks_exact_mut(4).enumerate().for_each(|(i, p)| p.copy_from_slice(&[(i % 400 / 2) as u8, 90, 40, 255]));
            let shape = |tool, points: &[(f32, f32)]| Shape { tool, points: points.to_vec(), color: 0, width: 4.0 };
            let shapes = [
                shape(Tool::Rect, &[(120.0, 120.0), (200.0, 180.0)]),
                shape(Tool::Arrow, &[(220.0, 180.0), (280.0, 120.0)]),
                shape(Tool::Pen, &[(110.0, 110.0), (130.0, 105.0), (150.0, 112.0)]),
                shape(Tool::Ellipse, &[(210.0, 110.0), (250.0, 140.0)]),
                shape(Tool::Line, &[(105.0, 190.0), (290.0, 190.0)]),
            ];
            let sel = Area { r: 301, ..A };
            let out = compose(&gfx, &screen, &sel, &shapes).unwrap();
            let at = |x: i32, y: i32| out.pixels()[((y - 100) * out.w + x - 100) as usize * 4..][..3].to_vec();
            assert_eq!(at(160, 150), [80, 90, 40], "фон внутри фигуры не тронут");
            for (x, y) in [(120, 150), (200, 150), (160, 120), (200, 190), (277, 124), (130, 107)] {
                assert!(at(x, y)[2] > 200, "в точке {x},{y} должна быть красная линия: {:?}", at(x, y));
            }
            let data = dib(&out);
            // 201 точка по 3 байта, строки выровнены до 604 байт.
            assert_eq!(data.len(), 40 + 604 * 100);
            let last_row = &data[40..];
            assert_eq!(last_row[..3], [50, 90, 40], "первая строка в файле — нижняя");
        }
    }

    #[test]
    fn parses_pill() {
        assert_eq!(parse_area("-10,8,90,40"), Some(Area { l: -10, t: 8, r: 90, b: 40 }));
        for bad in ["", "1,2,3", "1,2,3,x", "5,5,5,9"] {
            assert_eq!(parse_area(bad), None, "{bad}");
        }
    }

    #[test]
    fn clicks_are_not_shapes() {
        let mut s = Shape { tool: Tool::Pen, points: vec![(5.0, 5.0)], color: 0, width: 4.0 };
        s.add(6.0, 5.0, false);
        assert!(s.is_tiny() && s.points.len() == 1);
        s.add(30.0, 5.0, false);
        assert!(!s.is_tiny());
    }
}
