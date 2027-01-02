//! Скриншот области с рисованием. Это отдельный короткий процесс: снимок экрана весит десятки
//! мегабайт, и жить они должны, только пока человек выделяет и рисует. На диск ничего не пишем.
//! Порядок как в ShareX: рисуем по всему экрану, выделяем область, отпустили мышь — она в буфере.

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
        System::{
            DataExchange::*,
            LibraryLoader::GetModuleHandleW,
            Memory::*,
            Threading::{CreateMutexW, INFINITE},
        },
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

/// Полосы вдоль краёв, сместившихся при переходе от `a` к `b`: перерисовать достаточно их,
/// а не весь экран.
fn changed_edges(a: &Area, b: &Area, by: i32) -> [Area; 4] {
    let whole = a.union(b).grow(by);
    let vertical = |x: i32, y: i32| Area { l: x.min(y) - by, r: x.max(y) + by, ..whole };
    let horizontal = |x: i32, y: i32| Area { t: x.min(y) - by, b: x.max(y) + by, ..whole };
    [vertical(a.l, b.l), vertical(a.r, b.r), horizontal(a.t, b.t), horizontal(a.b, b.b)]
}

/// Часть `d` вне окошка `hole`, четырьмя полосами.
fn around(d: &Area, hole: &Area) -> [Area; 4] {
    let p = hole.cut(d);
    let p = if p.is_empty() { Area { l: d.l, t: d.t, r: d.l, b: d.t } } else { p };
    [
        Area { b: p.t, ..*d },
        Area { t: p.b, ..*d },
        Area { r: p.l, t: p.t, b: p.b, ..*d },
        Area { l: p.r, t: p.t, b: p.b, ..*d },
    ]
}

/// Откуда течёт затемнение на этом мониторе: из пилюли, а если она на другом — из верхнего края.
fn source(pill: &Area, monitor: &Area) -> Area {
    if monitor.has((pill.l + pill.r) / 2, (pill.t + pill.b) / 2) {
        return *pill;
    }
    let (middle, half) = ((monitor.l + monitor.r) / 2, pill.w() / 2);
    Area { l: middle - half, t: monitor.t, r: middle + half, b: monitor.t + 2 }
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
    /// Выделение области: отпустил — скопировалось.
    Region,
    Tool(usize),
    Width,
    Color(usize),
    Undo,
    Cancel,
}

const BUTTONS: [Button; 15] = [
    Button::Region,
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
];
const BAR_H: f32 = 44.0;
const BAR_PAD: f32 = 8.0;

fn button_w(b: Button) -> f32 {
    if matches!(b, Button::Color(_)) { 26.0 } else { 36.0 }
}

/// Панель висит вверху монитора по центру, там же, где был островок.
fn bar_place(monitor: &Area, k: f32) -> Area {
    let w = ((BUTTONS.iter().map(|b| button_w(*b)).sum::<f32>() + BAR_PAD * 2.0) * k) as i32;
    let (l, t) = ((monitor.l + monitor.r - w) / 2, monitor.t + (10.0 * k) as i32);
    Area { l, t, r: l + w, b: t + (BAR_H * k) as i32 }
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
    Right,
    /// Нажали на колёсико.
    Middle,
    Wheel(i32),
    Key(VIRTUAL_KEY),
    Paint,
}

impl Ev {
    /// Человек уже взялся за дело, и анимацию пора обрывать. Клавиши от самого сочетания, которые
    /// ещё не отпустили, не в счёт: Windows повторяет их, пока они зажаты.
    fn is_hurry(&self) -> bool {
        match self {
            Ev::Down(..) | Ev::Middle => true,
            Ev::Key(k) => matches!(*k, VK_ESCAPE | VK_RETURN | VK_SPACE | VK_TAB) || (VK_1.0..=VK_5.0).contains(&k.0),
            _ => false,
        }
    }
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
        WM_RBUTTONUP => push(Ev::Right),
        WM_MBUTTONDOWN => push(Ev::Middle),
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
        // Окно островка намного больше самой пилюли и почти всё прозрачное.
        let mut class = [0u16; 32];
        let n = GetClassNameW(w, &mut class) as usize;
        let through = through || String::from_utf16_lossy(&class[..n]).starts_with("Ostrov");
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
    Draw,
}

/// Затемнение одного монитора: плавно появляется под курсором и уходит вслед за ним.
struct Veil {
    monitor: Area,
    /// Окошко, которое было на мониторе, когда курсор его покинул.
    hole: Area,
    /// 0 — светло, 1 — затемнено.
    level: Spring,
    /// Какая непрозрачность уже нарисована.
    drawn: u8,
}

impl Veil {
    fn new(monitor: Area, level: f32) -> Self {
        let level = Spring::new(level, 0.34, 1.0, 0.01);
        Self { monitor, hole: Area::default(), drawn: (level.x * SHADE as f32) as u8, level }
    }

    fn alpha(&self) -> u8 {
        (self.level.x.clamp(0.0, 1.0) * SHADE as f32).round() as u8
    }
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
    /// Незатемнённое окошко: края едут к цели пружинами.
    hole: [Spring; 4],
    /// Каким мы его уже нарисовали.
    drawn: Area,
    animations: bool,
    cursor: (i32, i32),
    drag: Drag,
    shapes: Vec<Shape>,
    undone: Vec<Shape>,
    /// `None` — выделяем область.
    tool: Option<usize>,
    last_tool: usize,
    color: usize,
    width: usize,
    hot: Option<Button>,
    /// Масштаб и границы монитора под курсором.
    k: f32,
    monitor: Area,
    /// Затемнение монитора под курсором и тех, что ещё светлеют после него.
    veil: Veil,
    leaving: Vec<Veil>,
    dirty: Vec<Area>,
}

impl Shot {
    fn new(hwnd: HWND, gfx: Gfx, screen: Canvas, origin: (i32, i32), windows: Vec<Area>, animations: bool) -> Result<Self> {
        let all = Area { l: 0, t: 0, r: screen.w, b: screen.h };
        Ok(Self {
            hwnd,
            gfx,
            frame: unsafe { Canvas::new(screen.w, screen.h)? },
            screen,
            all,
            origin,
            windows,
            hole: [Spring::new(0.0, 0.26, 0.86, 0.3); 4],
            drawn: Area::default(),
            animations,
            cursor: (0, 0),
            drag: Drag::None,
            shapes: Vec::new(),
            undone: Vec::new(),
            tool: None,
            last_tool: 0,
            color: 0,
            width: 1,
            hot: None,
            k: 1.0,
            monitor: Area::default(),
            veil: Veil::new(Area::default(), 1.0),
            leaving: Vec::new(),
            dirty: Vec::new(),
        })
    }

    fn bar(&self) -> Area {
        bar_place(&self.monitor, self.k)
    }

    fn mark(&mut self, a: Area) {
        self.dirty.push(a);
    }

    fn mark_bar(&mut self) {
        self.mark(self.bar().grow(4));
    }

    /// Плашка с размером области: над ней, а если сверху нет места — внутри.
    fn label(&self, hole: &Area) -> Option<(Area, String)> {
        if self.tool.is_some() && !matches!(self.drag, Drag::Select(..)) {
            return None;
        }
        let k = self.k;
        let size = format!("{} × {}", hole.w(), hole.h());
        let w = ((24.0 + size.chars().count() as f32 * 7.0) * k) as i32;
        let gap = (32.0 * k) as i32;
        let t = if hole.t - gap > self.monitor.t { hole.t - gap } else { hole.t + (8.0 * k) as i32 };
        Some((Area { l: hole.l, t, r: hole.l + w, b: t + (24.0 * k) as i32 }, size))
    }

    fn hole(&self) -> Area {
        let [l, t, r, b] = self.hole.map(|s| s.x.round() as i32);
        Area::new((l, t), (r, b)).cut(&self.all)
    }

    /// Что захватит щелчок или Enter.
    fn target(&self) -> Area {
        let [l, t, r, b] = self.hole.map(|s| s.target as i32);
        Area { l, t, r, b }
    }

    fn aim(&mut self, a: Area, jump: bool) {
        for (s, v) in self.hole.iter_mut().zip([a.l, a.t, a.r, a.b]) {
            s.target = v as f32;
            if jump || !self.animations {
                s.snap();
            }
        }
        self.redraw_hole();
    }

    /// Помечает то, что изменилось с прошлого положения окошка.
    fn redraw_hole(&mut self) {
        let new = self.hole();
        if new == self.drawn {
            return;
        }
        let by = (3.0 * self.k).ceil() as i32;
        for a in changed_edges(&self.drawn, &new, by) {
            self.mark(a);
        }
        for a in [self.drawn, new] {
            if let Some((label, _)) = self.label(&a) {
                self.mark(label.grow(2));
            }
        }
        self.drawn = new;
    }

    /// Один шаг анимации. `false` — окошко на месте.
    fn animate(&mut self, dt: f32) -> bool {
        self.hole.iter_mut().for_each(|s| s.step(dt));
        self.redraw_hole();
        let (animations, hole) = (self.animations, self.drawn);
        let mut moving = self.hole.iter().any(|s| !s.settled());
        for (i, v) in std::iter::once(&mut self.veil).chain(&mut self.leaving).enumerate() {
            if animations {
                v.level.step(dt);
            } else {
                v.level.snap();
            }
            moving |= !v.level.settled();
            if v.alpha() != v.drawn {
                v.drawn = v.alpha();
                // Окошко не темнеет, перерисовывать его незачем.
                self.dirty.extend(around(&v.monitor, if i == 0 { &hole } else { &v.hole }));
            }
        }
        self.leaving.retain(|v| v.drawn > 0);
        moving
    }

    unsafe fn find_monitor(&mut self) {
        let point = POINT { x: self.cursor.0 + self.origin.0, y: self.cursor.1 + self.origin.1 };
        let m = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(m, &mut info);
        let (r, o) = (info.rcMonitor, self.origin);
        let monitor = Area { l: r.left - o.0, t: r.top - o.1, r: r.right - o.0, b: r.bottom - o.1 };
        let (mut dx, mut dy) = (96, 96);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        self.enter(monitor, dx as f32 / 96.0);
    }

    /// Курсор перешёл на монитор: панель, окошко и затемнение переезжают туда.
    fn enter(&mut self, monitor: Area, k: f32) {
        if monitor == self.monitor {
            return;
        }
        let first = self.monitor.is_empty();
        if !first {
            self.mark_bar();
            self.mark_hole();
        }
        // Если этот монитор ещё не успел посветлеть, продолжаем с того же места.
        let back = self.leaving.iter().position(|v| v.monitor == monitor).map(|i| self.leaving.swap_remove(i));
        let mut veil = back.unwrap_or_else(|| Veil::new(monitor, if first { 1.0 } else { 0.0 }));
        veil.level.target = 1.0;
        let mut old = std::mem::replace(&mut self.veil, veil);
        if !first {
            old.hole = self.drawn;
            old.level.target = 0.0;
            self.leaving.push(old);
        }
        (self.monitor, self.k) = (monitor, k);
        // Окошко появляется сразу на месте: летело бы оно с соседнего экрана, этот успел бы потемнеть.
        let target = self.target_at_cursor();
        for (s, v) in self.hole.iter_mut().zip([target.l, target.t, target.r, target.b]) {
            s.target = v as f32;
            s.snap();
        }
        let before = std::mem::replace(&mut self.drawn, target);
        if let Some(v) = self.leaving.last().filter(|_| !first) {
            debug_assert_eq!(v.hole, before);
        }
        // Окошко могло быть на этом мониторе в другом месте: прежнее надо затемнить как всё вокруг.
        self.mark(self.veil.hole);
        self.mark(target);
        self.mark_hole();
        self.mark_bar();
    }

    /// Рамка окошка и плашка с размером.
    fn mark_hole(&mut self) {
        let by = (3.0 * self.k).ceil() as i32;
        for a in changed_edges(&self.drawn, &self.drawn, by) {
            self.mark(a);
        }
        if let Some((label, _)) = self.label(&self.drawn) {
            self.mark(label.grow(2));
        }
    }

    /// Окошко наводится на окно под курсором, а при рисовании открыт весь монитор.
    fn aim_at_cursor(&mut self) {
        self.aim(self.target_at_cursor(), false);
    }

    fn target_at_cursor(&self) -> Area {
        let (x, y) = self.cursor;
        let window = self.windows.iter().find(|w| self.tool.is_none() && w.has(x, y));
        window.copied().unwrap_or(self.monitor).cut(&self.all)
    }

    unsafe fn set_cursor(&self) {
        let id = if self.hot.is_some() { IDC_HAND } else { IDC_CROSS };
        if let Ok(c) = LoadCursorW(None, id) {
            SetCursor(Some(c));
        }
    }

    unsafe fn moved(&mut self, x: i32, y: i32) {
        self.cursor = (x, y);
        match self.drag {
            Drag::Select(sx, sy) => {
                let end = (x.clamp(0, self.all.r), y.clamp(0, self.all.b));
                self.aim(Area::new((sx, sy), end), true);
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
            Drag::None => {
                self.find_monitor();
                let hot = button_at(&self.bar(), self.k, x, y);
                if hot != self.hot {
                    self.hot = hot;
                    self.mark_bar();
                }
                // Над панелью окошко не дёргаем.
                if !self.bar().has(x, y) {
                    self.aim_at_cursor();
                }
            }
        }
        self.set_cursor();
    }

    unsafe fn down(&mut self, x: i32, y: i32) -> Option<bool> {
        self.moved(x, y);
        if self.bar().has(x, y) {
            return self.press(self.hot?);
        }
        SetCapture(self.hwnd);
        let region = GetKeyState(VK_CONTROL.0 as i32) < 0;
        match self.tool.filter(|_| !region) {
            Some(tool) => {
                self.undone.clear();
                let width = WIDTHS[self.width] * self.k;
                let points = vec![(x as f32, y as f32)];
                self.shapes.push(Shape { tool: TOOLS[tool], points, color: self.color, width });
                self.drag = Drag::Draw;
            }
            None => {
                self.drag = Drag::Select(x, y);
                // На время выделения панель прячется, чтобы не мешать.
                self.mark_bar();
            }
        }
        None
    }

    /// `Some(true)` — область выбрана, пора копировать.
    unsafe fn up(&mut self, x: i32, y: i32) -> Option<bool> {
        // Последнее движение могло прийти вместе с отпусканием кнопки.
        if self.drag != Drag::None {
            self.moved(x, y);
        }
        let _ = ReleaseCapture();
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::Select(sx, sy) => {
                // Щелчок без протяжки берёт окно под курсором целиком.
                if (x - sx).abs() < 5 && (y - sy).abs() < 5 {
                    self.aim_at_cursor();
                }
                let good = self.target().w() > 2 && self.target().h() > 2;
                if !good {
                    self.mark_bar();
                    self.aim_at_cursor();
                }
                good.then_some(true)
            }
            Drag::Draw => {
                if let Some(s) = self.shapes.pop_if(|s| s.is_tiny()) {
                    self.mark(s.touched());
                }
                self.mark_bar();
                None
            }
            Drag::None => None,
        }
    }

    /// Бросает незаконченное выделение или штрих. `false` — бросать было нечего.
    unsafe fn abandon(&mut self) -> bool {
        let label = self.label(&self.drawn);
        match std::mem::replace(&mut self.drag, Drag::None) {
            Drag::None => return false,
            Drag::Draw => {
                if let Some(s) = self.shapes.pop() {
                    self.mark(s.touched());
                }
            }
            Drag::Select(..) => {
                if let Some((label, _)) = label {
                    self.mark(label.grow(2));
                }
                self.aim_at_cursor();
            }
        }
        let _ = ReleaseCapture();
        self.mark_bar();
        true
    }

    fn undo(&mut self) {
        if let Some(s) = self.shapes.pop() {
            self.mark(s.touched());
            self.undone.push(s);
            self.mark_bar();
        }
    }

    fn set_tool(&mut self, tool: Option<usize>) {
        // Плашка размера есть только при выделении: стираем или рисуем её заново.
        let before = self.label(&self.drawn);
        self.tool = tool;
        self.last_tool = tool.unwrap_or(self.last_tool);
        for (label, _) in before.into_iter().chain(self.label(&self.drawn)) {
            self.mark(label.grow(2));
        }
        self.mark_bar();
        self.aim_at_cursor();
    }

    /// Между выделением и последним инструментом.
    fn switch(&mut self) {
        if self.drag == Drag::None {
            self.set_tool(if self.tool.is_some() { None } else { Some(self.last_tool) });
        }
    }

    fn set_width(&mut self, width: usize) {
        self.width = width;
        self.mark_bar();
    }

    /// `Some(false)` — отмена.
    fn press(&mut self, b: Button) -> Option<bool> {
        match b {
            Button::Region => self.set_tool(None),
            Button::Tool(i) => self.set_tool(Some(i)),
            Button::Color(i) => {
                self.color = i;
                self.mark_bar();
            }
            Button::Width => self.set_width((self.width + 1) % WIDTHS.len()),
            Button::Undo => self.undo(),
            Button::Cancel => return Some(false),
        }
        None
    }

    unsafe fn key(&mut self, key: VIRTUAL_KEY) -> Option<bool> {
        let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
        match key {
            VK_ESCAPE => return Some(false),
            _ if self.drag != Drag::None => {}
            VK_RETURN | VK_SPACE => return Some(true),
            VK_C if ctrl => return Some(true),
            VK_A if ctrl => {
                self.aim(self.all, true);
                return Some(true);
            }
            VK_TAB => self.switch(),
            VK_Z if ctrl => self.undo(),
            VK_Y if ctrl => {
                if let Some(s) = self.undone.pop() {
                    self.mark(s.touched());
                    self.shapes.push(s);
                }
            }
            _ if (VK_1.0..=VK_5.0).contains(&key.0) => self.set_tool(Some((key.0 - VK_1.0) as usize)),
            _ => {}
        }
        None
    }

    unsafe fn copy(&self) -> Result<()> {
        let image = compose(&self.gfx, &self.screen, &self.target().cut(&self.all), &self.shapes)?;
        to_clipboard(self.hwnd, &dib(&image))
    }

    /// Перерисовывает испорченные части кадра и показывает их.
    unsafe fn paint(&mut self) -> Result<()> {
        for d in std::mem::take(&mut self.dirty) {
            self.paint_area(d.cut(&self.all))?;
        }
        Ok(())
    }

    unsafe fn paint_area(&self, d: Area) -> Result<()> {
        if d.is_empty() {
            return Ok(());
        }
        let f = &self.frame;
        BitBlt(f.dc, d.l, d.t, d.w(), d.h(), Some(self.screen.dc), d.l, d.t, SRCCOPY)?;
        // Соседние мониторы не затемняем: там сейчас ничего не происходит.
        for (i, v) in std::iter::once(&self.veil).chain(&self.leaving).enumerate() {
            let part = d.cut(&v.monitor);
            if part.is_empty() {
                continue;
            }
            for a in around(&part, if i == 0 { &self.drawn } else { &v.hole }) {
                if !a.is_empty() {
                    let blend = BLENDFUNCTION { SourceConstantAlpha: v.drawn, ..Default::default() };
                    let _ = AlphaBlend(f.dc, a.l, a.t, a.w(), a.h(), self.black(), 0, 0, 1, 1, blend);
                }
            }
        }
        self.gfx.on(f.dc, &d, |band| self.overlay(band))?;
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
        if self.hwnd.is_invalid() {
            // В тестах окна нет, смотрим сразу на кадр.
            return;
        }
        let dc = GetDC(Some(self.hwnd));
        let _ = BitBlt(dc, d.l, d.t, d.w(), d.h(), Some(self.frame.dc), d.l, d.t, SRCCOPY);
        ReleaseDC(Some(self.hwnd), dc);
    }

    unsafe fn overlay(&self, band: &Area) -> Result<()> {
        let (g, k, hole) = (&self.gfx, self.k, self.drawn);
        let base = (-band.l as f32, -band.t as f32);
        let near = |a: Area| !a.cut(band).is_empty();
        self.shapes.iter().filter(|s| near(s.touched())).try_for_each(|s| g.shape(s))?;

        g.brush.SetColor(&BLUE);
        let inset = 0.75 * k;
        let edge = D2D_RECT_F {
            left: hole.l as f32 + inset,
            top: hole.t as f32 + inset,
            right: hole.r as f32 - inset,
            bottom: hole.b as f32 - inset,
        };
        g.rt.DrawRectangle(&edge, &g.brush, 1.5 * k, None);

        if let Some((area, size)) = self.label(&hole).filter(|(a, _)| near(*a)) {
            let w = area.w() as f32 / k;
            g.move_to(base.0 + area.l as f32, base.1 + area.t as f32, k);
            g.rounded(box_at(0.0, 0.0, w, 24.0), 12.0, rgba(0.02, 0.02, 0.025, 0.92));
            g.text(&size, &g.label, box_at(0.0, 0.0, w, 24.0), WHITE);
        }
        if !matches!(self.drag, Drag::Select(..)) && near(self.bar()) {
            self.toolbar(&self.bar(), base);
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
            let chosen = b == self.tool.map_or(Button::Region, Button::Tool);
            let hot = self.hot == Some(b);
            if chosen || (hot && !matches!(b, Button::Color(_))) {
                let c = if chosen { BLUE } else { rgba(1.0, 1.0, 1.0, 0.14) };
                g.rounded(box_at(cx - 15.0, cy - 15.0, 30.0, 30.0), 10.0, c);
            }
            g.brush.SetColor(&WHITE);
            let symbol = box_at(cx - 15.0, cy - 14.0, 30.0, 30.0);
            match b {
                Button::Region => {
                    // Четыре уголка рамки.
                    for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                        let (x, y) = (cx + 7.5 * sx, cy + 6.0 * sy);
                        g.line((x, y), (x - 4.0 * sx, y), 2.0);
                        g.line((x, y), (x, y - 3.5 * sy), 2.0);
                    }
                }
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
    /// Окошко без затемнения: раскрывается тем же движением, из середины пилюли.
    hole: Option<Area>,
    /// 0 — пилюля, 1 — весь экран.
    t: Spring,
}

extern "system" fn flow_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, wp, lp) }
}

/// Окошко отстаёт от края тени: сначала она разливается, потом из-под неё проступает окно.
/// Если бы они росли вровень, над окном во весь экран от волны остался бы тонкий ободок.
fn hole_progress(t: f32) -> f32 {
    let s = ((t - 0.3) / 0.7).clamp(0.0, 1.0);
    s * s
}

/// Непрозрачность затемнения.
const SHADE: u8 = 120;

impl Flow {
    unsafe fn new(pill: Area, full: Area, hole: Area) -> Result<Self> {
        let (pill, hole) = (source(&pill, &full), Some(hole));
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
        Ok(Self { hwnd, pill, full, hole, t: Spring::new(0.0, 0.46, 0.95, 0.004) })
    }

    unsafe fn place(&self) {
        let t = self.t.x.clamp(0.0, 1.0);
        let mix = |a: i32, b: i32| (a as f32 + (b - a) as f32 * t).round() as i32;
        let (p, f) = (self.pill, self.full);
        let a = Area { l: mix(p.l, f.l), t: mix(p.t, f.t), r: mix(p.r, f.r), b: mix(p.b, f.b) };
        // У пилюли скруглены края, у полного экрана скругления нет.
        let round = mix(p.h(), 0).max(0) + (160.0 * t * (1.0 - t)) as i32;
        // Окно всегда размером с монитор, меняется только его вырез: форма не отстаёт от размера.
        let region = CreateRoundRectRgn(a.l - f.l, a.t - f.t, a.r - f.l + 1, a.b - f.t + 1, round, round);
        let (cx, cy) = ((p.l + p.r) / 2, (p.t + p.b) / 2);
        // Обратно стекает сплошная тень: окошка уже нет, снимок сделан.
        let o = self.hole.unwrap_or(Area { l: cx, t: cy, r: cx, b: cy });
        let lag = hole_progress(t);
        let mix = |a: i32, b: i32| (a as f32 + (b - a) as f32 * lag).round() as i32;
        let hole = CreateRectRgn(mix(cx, o.l) - f.l, mix(cy, o.t) - f.t, mix(cx, o.r) - f.l, mix(cy, o.b) - f.t);
        CombineRgn(Some(region), Some(region), Some(hole), RGN_DIFF);
        let _ = DeleteObject(hole.into());
        // Чернота тает раньше, чем тень дошла до краёв: экран видно почти сразу.
        // А на обратном пути сгущается постепенно, пока стекает.
        let (fade, end) = if self.hole.is_some() { ((t * 1.5).min(1.0), SHADE as f32) } else { (t, 0.0) };
        let alpha = 255.0 + (end - 255.0) * fade;
        let _ = SetLayeredWindowAttributes(self.hwnd, COLORREF(0), alpha as u8, LWA_ALPHA);
        SetWindowRgn(self.hwnd, Some(region), true);
        let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), f.l, f.t, f.w(), f.h(), SWP_NOACTIVATE | SWP_SHOWWINDOW);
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
    let mut shot = Shot::new(hwnd, Gfx::new(w)?, screen, origin, windows, animations_enabled())?;
    let mut p = POINT::default();
    let _ = GetCursorPos(&mut p);
    shot.cursor = (p.x - origin.0, p.y - origin.1);
    shot.find_monitor();
    shot.set_cursor();
    shot.aim_at_cursor();
    shot.aim(shot.target(), true);
    let on_screen = |a: Area| Area { l: a.l + origin.0, t: a.t + origin.1, r: a.r + origin.0, b: a.b + origin.1 };
    let full = on_screen(shot.monitor);
    let mut flow = pill.filter(|_| animations_enabled()).and_then(|p| Flow::new(p, full, on_screen(shot.drawn)).ok());
    // Пока затемнение растёт, под ним неподвижный снимок: окна и видео уже замерли.
    BitBlt(shot.frame.dc, 0, 0, w, h, Some(shot.screen.dc), 0, 0, SRCCOPY)?;
    let _ = ShowWindow(hwnd, SW_SHOW);
    crate::tools::focus(hwnd);
    shot.show(&all);
    if let Some(flow) = &mut flow {
        flow.place();
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        // Кто торопится, может выделять сразу.
        flow.run(1.0, || EVENTS.with_borrow(|q| q.iter().any(|e| e.is_hurry())));
    }
    shot.dirty = vec![all];
    shot.paint()?;
    let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
    if let Some(flow) = &flow {
        flow.hide();
    }
    shot.set_cursor();
    let result = work(&mut shot);
    if let Some(flow) = &mut flow {
        // Обратный путь: снимок убираем, затемнение стекает в островок.
        flow.hole = None;
        flow.full = on_screen(shot.monitor);
        flow.pill = pill.map_or(flow.pill, |p| source(&p, &flow.full));
        flow.place();
        // Прозрачное, а не скрытое: смена активного окна посреди анимации её подтормозила бы.
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 0, LWA_ALPHA);
        flow.t = Spring::new(1.0, 0.34, 0.95, 0.004);
        flow.run(0.0, || false);
    }
    result
}

/// Рисование и выделение до копирования или отмены.
unsafe fn work(shot: &mut Shot) -> Result<()> {
    let all = shot.all;
    let mut last = Instant::now();
    let mut moving = true;
    loop {
        if !moving {
            MsgWaitForMultipleObjectsEx(None, INFINITE, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            last = Instant::now();
        }
        // Разбираем всё, что накопилось, и рисуем один раз.
        let mut msg = MSG::default();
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
                Ev::Up(x, y) => shot.up(x, y),
                // Шаг назад: бросаем начатое, иначе убираем последний штрих, а когда их нет — выходим.
                Ev::Right if shot.abandon() => None,
                Ev::Right if shot.shapes.is_empty() => Some(false),
                Ev::Right => {
                    shot.undo();
                    None
                }
                Ev::Middle => {
                    shot.switch();
                    None
                }
                Ev::Wheel(d) => {
                    let wider = (shot.width + 1).min(WIDTHS.len() - 1);
                    shot.set_width(if d > 0 { wider } else { shot.width.saturating_sub(1) });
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
                Some(true) => shot.mark_bar(),
                None => {}
            }
        }
        moving = shot.animate(last.elapsed().as_secs_f32().clamp(0.002, 0.04));
        last = Instant::now();
        shot.paint()?;
        if moving {
            let _ = DwmFlush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Area = Area { l: 100, t: 100, r: 300, b: 200 };

    /// Полосы покрывают всё, что отличается между старым и новым окошком.
    #[test]
    fn changed_strips_cover_difference() {
        let covers = |a: Area, b: Area| {
            let strips = changed_edges(&a, &b, 2);
            for x in (0..400).step_by(7) {
                for y in (0..300).step_by(7) {
                    if a.has(x, y) != b.has(x, y) {
                        assert!(strips.iter().any(|s| s.has(x, y)), "{a:?} → {b:?}: пропущена точка {x},{y}");
                    }
                }
            }
        };
        covers(A, Area { l: 120, t: 90, r: 310, b: 180 });
        covers(A, Area { l: 320, t: 10, r: 390, b: 60 });
        covers(Area { l: 50, t: 50, r: 50, b: 50 }, A);
        // Сдвиг на точку перерисовывает узкие полосы, а не всю область.
        let small = changed_edges(&A, &Area { r: 301, ..A }, 2);
        assert!(small.iter().all(|s| s.w() <= 5 || s.h() <= 5), "{small:?}");
    }

    #[test]
    fn toolbar_hits() {
        for (monitor, k) in [(Area { l: 0, t: 0, r: 1920, b: 1080 }, 1.0), (Area { l: 1920, t: -200, r: 4480, b: 1240 }, 1.5)] {
            let bar = bar_place(&monitor, k);
            assert!(bar.l >= monitor.l && bar.r <= monitor.r && bar.t > monitor.t);
            let hits: Vec<Button> = buttons(&bar, k)
                .map(|(_, x, w)| button_at(&bar, k, (x + w / 2.0) as i32, bar.t + 20).unwrap())
                .collect();
            assert_eq!(hits, BUTTONS);
            assert_eq!(button_at(&bar, k, bar.l + 100, bar.b + 5), None);
        }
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
    fn two_monitors() {
        let (main, second) = (Area { l: 0, t: 0, r: 1920, b: 1080 }, Area { l: 1920, t: -200, r: 4480, b: 1240 });
        let pill = Area { l: 860, t: 8, r: 1060, b: 40 };
        assert_eq!(source(&pill, &main), pill);
        let from = source(&pill, &second);
        assert!(second.cut(&from) == from && from.t == -200, "на втором мониторе волна не выходит за его край");
        // Окно во весь основной монитор: затемнять нечего нигде, а не «только второй».
        let all = main.union(&second);
        assert!(around(&all.cut(&main), &main).iter().all(Area::is_empty));
        // Окно поменьше: затемнение вокруг него и только на его мониторе.
        let window = Area { l: 100, t: 100, r: 500, b: 400 };
        let dark: i32 = around(&all.cut(&main), &window).iter().filter(|a| !a.is_empty()).map(|a| a.w() * a.h()).sum();
        assert_eq!(dark, 1920 * 1080 - 400 * 300);
    }

    /// Волна заметна, даже если под курсором окно на весь экран.
    #[test]
    fn wave_is_visible_over_maximized_window() {
        assert_eq!((hole_progress(0.0), hole_progress(1.0)), (0.0, 1.0));
        let widest = (0..=100).map(|i| i as f32 / 100.0).map(|t| t - hole_progress(t)).fold(0.0, f32::max);
        assert!(widest > 0.25, "тень должна занимать заметную часть экрана, а не {widest}");
        assert!((0..100).all(|i| hole_progress(i as f32 / 100.0) <= i as f32 / 100.0 + 0.02), "окошко не обгоняет тень");
    }

    #[test]
    fn held_hotkey_does_not_cut_animation() {
        for key in [VK_CONTROL, VK_SHIFT, VK_LWIN, VK_MENU, VK_SNAPSHOT, VK_S, VK_Q] {
            assert!(!Ev::Key(key).is_hurry(), "{key:?}");
        }
        assert!(Ev::Key(VK_ESCAPE).is_hurry() && Ev::Key(VK_1).is_hurry() && Ev::Down(0, 0).is_hurry());
    }

    /// Два монитора рядом, второй ниже. На каждом по окну.
    unsafe fn two_screens() -> (Shot, [Area; 2], [Area; 2]) {
        let screen = Canvas::new(1000, 400).unwrap();
        std::slice::from_raw_parts_mut(screen.bits, 1000 * 400 * 4).fill(200);
        let monitors = [Area { l: 0, t: 0, r: 500, b: 300 }, Area { l: 500, t: 100, r: 1000, b: 400 }];
        let windows = [Area { l: 50, t: 80, r: 400, b: 280 }, Area { l: 560, t: 180, r: 900, b: 380 }];
        let shot = Shot::new(HWND::default(), Gfx::new(1000).unwrap(), screen, (0, 0), windows.to_vec(), true).unwrap();
        (shot, monitors, windows)
    }

    #[test]
    fn crossing_monitors_does_not_flicker() {
        unsafe {
            let (mut shot, monitors, windows) = two_screens();
            let light = |s: &Shot, x: i32, y: i32| s.frame.pixels()[((y * 1000 + x) * 4) as usize] as i32;
            // Кадр, нарисованный по частям, обязан совпасть с нарисованным целиком.
            let same_as_full = |s: &mut Shot, when: &str| {
                let partial = s.frame.pixels().to_vec();
                s.dirty = vec![s.all];
                s.paint().unwrap();
                let wrong = partial.chunks(4).zip(s.frame.pixels().chunks(4)).position(|(a, b)| (0..3).any(|c| a[c].abs_diff(b[c]) > 1));
                assert!(wrong.is_none(), "{when}: забыли перерисовать точку {:?}", wrong.map(|i| (i % 1000, i / 1000)));
            };
            shot.cursor = (200, 200);
            shot.enter(monitors[0], 1.0);
            shot.dirty = vec![shot.all];
            shot.paint().unwrap();
            let dark = light(&shot, 20, 200);
            assert!(dark < 120 && light(&shot, 200, 200) == 200 && light(&shot, 950, 250) == 200);

            // Туда и обратно, в том числе на полпути анимации.
            let mut rest = true;
            for (to, frames) in [(1usize, 60), (0, 60), (1, 4), (0, 3), (1, 60)] {
                let from = 1 - to;
                let (x, y) = [(200, 200), (700, 280)][to];
                let (inside, near) = ((x, y), [(20, 200), (950, 250)]);
                shot.cursor = (x, y);
                shot.enter(monitors[to], 1.0);
                let mut before = near.map(|(x, y)| light(&shot, x, y));
                for frame in 0..frames {
                    shot.animate(1.0 / 60.0);
                    shot.paint().unwrap();
                    assert_eq!(light(&shot, inside.0, inside.1), 200, "окно под курсором потемнело, кадр {frame}");
                    let now = near.map(|(x, y)| light(&shot, x, y));
                    for (b, n) in before.iter().zip(now) {
                        assert!((b - n).abs() < 25, "скачок яркости {b} → {n}, кадр {frame}");
                    }
                    // На полпути пружину разворачивает не сразу, это инерция, а не мерцание.
                    let right_way = now[to] <= before[to] + 1 && now[from] + 1 >= before[from];
                    assert!(right_way || !rest, "яркость идёт не в ту сторону");
                    before = now;
                }
                same_as_full(&mut shot, &format!("монитор {to}, {frames} кадров"));
                rest = frames == 60;
                if frames == 60 {
                    assert_eq!((before[to], before[from]), (dark, 200));
                }
            }
            assert_eq!(shot.target(), windows[1]);

            // При рисовании открыт весь монитор, переход его не затемняет.
            shot.set_tool(Some(0));
            for to in [0usize, 1] {
                shot.cursor = [(200, 200), (700, 280)][to];
                shot.enter(monitors[to], 1.0);
                for _ in 0..60 {
                    shot.animate(1.0 / 60.0);
                    shot.paint().unwrap();
                }
                assert_eq!([light(&shot, 20, 200), light(&shot, 950, 250)], [200, 200]);
                same_as_full(&mut shot, "рисование");
            }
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
