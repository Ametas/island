//! Рисование: программный Direct2D в обычный DIB. Без D3D-устройства драйвер видеокарты
//! не загружается в процесс, а это главная статья расхода памяти у таких виджетов.

use crate::{
    metrics::{of, size, uptime},
    model::*,
    search::Act,
    proxy::{self, Country, Delay, Proxy},
};
use std::cell::{Cell, RefCell};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::{
            Direct2D::{Common::*, *},
            DirectWrite::*,
            Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM,
            Gdi::*,
        },
        UI::WindowsAndMessaging::*,
    },
};
use windows_numerics::{Matrix3x2, Vector2};

const FONT: PCWSTR = w!("Segoe UI");
const WHITE: D2D1_COLOR_F = rgba(1.0, 1.0, 1.0, 1.0);
const DIM: D2D1_COLOR_F = rgba(1.0, 1.0, 1.0, 0.58);
const BLUE: D2D1_COLOR_F = rgba(0.16, 0.64, 0.93, 1.0);
const LIGHT_BLUE: D2D1_COLOR_F = rgba(0.42, 0.78, 1.0, 1.0);

const GREEN: D2D1_COLOR_F = rgba(0.36, 0.86, 0.56, 1.0);
const VIOLET: D2D1_COLOR_F = rgba(0.69, 0.58, 1.0, 1.0);
const ORANGE: D2D1_COLOR_F = rgba(1.0, 0.68, 0.34, 1.0);
const CYAN: D2D1_COLOR_F = rgba(0.38, 0.82, 0.90, 1.0);
const YELLOW: D2D1_COLOR_F = rgba(0.98, 0.82, 0.36, 1.0);
const RED: D2D1_COLOR_F = rgba(1.0, 0.36, 0.34, 1.0);

const SYMBOLS: PCWSTR = w!("Segoe MDL2 Assets");
const SYMBOL_SEARCH: &str = "\u{E721}";
const SYMBOL_CALC: &str = "\u{E8EF}";
const SYMBOL_GLOBE: &str = "\u{E774}";
const SYMBOL_PIN: &str = "\u{E718}";
const SYMBOL_DOWNLOAD: &str = "\u{E896}";
const SYMBOL_WARNING: &str = "\u{E7BA}";

const FIELD_FONT: f32 = 17.0;
const PILL_FONT: f32 = 12.5;
const NET_FONT: f32 = 10.0;

const NOTE_TEXT_X: f32 = 68.0;
const NOTE_TEXT_W: f32 = NOTE_W - NOTE_TEXT_X - 20.0;
const BODY_LINE: f32 = 18.0;
/// Где начинаются данные в строках раскрытого вида.
const TEXT_X: f32 = 77.0;

const fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}
fn rect(x: f32, y: f32, w: f32, h: f32) -> D2D_RECT_F {
    D2D_RECT_F { left: x, top: y, right: x + w, bottom: y + h }
}
fn vec2(x: f32, y: f32) -> Vector2 {
    Vector2 { X: x, Y: y }
}
fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}
/// Масштаб `s` вокруг точки (cx, cy) и сдвиг по вертикали.
fn zoom(s: f32, cx: f32, cy: f32, dy: f32) -> Matrix3x2 {
    Matrix3x2 { M11: s, M12: 0.0, M21: 0.0, M22: s, M31: cx * (1.0 - s), M32: cy * (1.0 - s) + dy }
}

fn text_width(dwrite: &IDWriteFactory, font: &IDWriteTextFormat, s: &str) -> f32 {
    unsafe {
        let mut m = DWRITE_TEXT_METRICS::default();
        let layout = dwrite.CreateTextLayout(&wide(s), font, 1000.0, 100.0);
        let _ = layout.and_then(|l| l.GetMetrics(&mut m));
        m.widthIncludingTrailingWhitespace
    }
}

struct Fonts {
    clock: IDWriteTextFormat,
    big: IDWriteTextFormat,
    strong: IDWriteTextFormat,
    small: IDWriteTextFormat,
    /// Всё в свёрнутом виде, кроме сети: один размер и начертание.
    pill: IDWriteTextFormat,
    body: IDWriteTextFormat,
    /// Цифры загрузки и пояснения к показателям.
    tiny: IDWriteTextFormat,
    /// Две строчки скорости сети в свёрнутом виде.
    net: IDWriteTextFormat,
    net_value: IDWriteTextFormat,
    /// Строка поиска.
    field: IDWriteTextFormat,
    /// Значки из системного шрифта Windows: обычные и крупные.
    symbol: IDWriteTextFormat,
    symbol_big: IDWriteTextFormat,
    /// Надписи на кнопках и сочетания клавиш.
    label: IDWriteTextFormat,
    key: IDWriteTextFormat,
    /// Проценты, прижатые вправо.
    percent: IDWriteTextFormat,
}

/// Поверхность под текущий DPI.
struct Surface {
    rt: ID2D1DCRenderTarget,
    brush: ID2D1SolidColorBrush,
    /// Последний нарисованный флаг.
    flag: RefCell<Option<(Country, ID2D1BitmapBrush)>>,
    /// Иконки полоски ярлыков и номер их версии.
    icons: RefCell<(u32, Vec<Option<ID2D1Bitmap>>)>,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u8,
    size: SIZE,
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct Renderer {
    d2d: ID2D1Factory,
    dwrite: IDWriteFactory,
    fonts: Fonts,
    /// Ширина цифры и двоеточия в долях размера шрифта.
    advances: (f32, f32),
    plane: ID2D1PathGeometry,
    dpi: u32,
    surface: Option<Surface>,
}

impl Renderer {
    pub fn new(dpi: u32) -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dwrite: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            let make = |family: PCWSTR, size: f32, weight, center: bool, wrap: bool| -> Result<IDWriteTextFormat> {
                let f = dwrite.CreateTextFormat(
                    family,
                    None,
                    weight,
                    DWRITE_FONT_STYLE_NORMAL,
                    DWRITE_FONT_STRETCH_NORMAL,
                    size,
                    w!(""),
                )?;
                if center {
                    f.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_CENTER)?;
                }
                if wrap {
                    f.SetLineSpacing(DWRITE_LINE_SPACING_METHOD_UNIFORM, BODY_LINE, BODY_LINE * 0.78)?;
                } else {
                    f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
                    f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
                }
                let dots = dwrite.CreateEllipsisTrimmingSign(&f)?;
                let trim =
                    DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, ..Default::default() };
                f.SetTrimming(&trim, &dots)?;
                Ok(f)
            };
            let font = |size, weight, center, wrap| make(FONT, size, weight, center, wrap);
            let semi = DWRITE_FONT_WEIGHT_SEMI_BOLD;
            let normal = DWRITE_FONT_WEIGHT_NORMAL;
            let fonts = Fonts {
                clock: font(PILL_FONT, semi, true, false)?,
                big: font(34.0, semi, true, false)?,
                strong: font(14.0, semi, false, false)?,
                small: font(13.0, normal, false, false)?,
                pill: font(PILL_FONT, semi, false, false)?,
                body: font(13.0, normal, false, true)?,
                tiny: font(11.5, normal, false, false)?,
                net: font(NET_FONT, semi, false, false)?,
                net_value: font(NET_FONT, semi, false, false)?,
                field: font(FIELD_FONT, normal, false, false)?,
                symbol: make(SYMBOLS, 15.0, normal, true, false)?,
                symbol_big: make(SYMBOLS, 18.0, normal, true, false)?,
                label: font(13.0, semi, true, false)?,
                key: font(11.5, semi, true, false)?,
                percent: font(13.0, semi, false, false)?,
            };
            fonts.percent.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
            fonts.net_value.SetTextAlignment(DWRITE_TEXT_ALIGNMENT_TRAILING)?;
            let advance = |s: &str| text_width(&dwrite, &fonts.pill, s) / PILL_FONT;
            let advances = (advance("0"), advance(":"));
            let plane = plane(&d2d)?;
            Ok(Self { d2d, dwrite, fonts, advances, plane, dpi, surface: None })
        }
    }

    pub fn set_dpi(&mut self, dpi: u32) {
        if dpi != self.dpi {
            self.dpi = dpi;
            self.surface = None;
        }
    }

    /// Измеряет текст свёрнутого вида настоящим шрифтом.
    pub fn measure(&self) -> Measure {
        let (dwrite, pill, net) = (self.dwrite.clone(), self.fonts.pill.clone(), self.fonts.net.clone());
        Box::new(move |s, small| text_width(&dwrite, if small { &net } else { &pill }, s))
    }

    pub fn dpi(&self) -> u32 {
        self.dpi
    }

    pub fn size(&self) -> SIZE {
        let px = |v: f32| (v * self.dpi as f32 / 96.0).ceil() as i32;
        SIZE { cx: px(CANVAS_W), cy: px(CANVAS_H) }
    }

    /// Укладывает текст уведомления в две строки: возвращает текст (с многоточием) и число строк.
    pub fn fit(&self, body: &str) -> (String, u8) {
        let text = wide(body);
        if text.is_empty() {
            return (String::new(), 0);
        }
        let mut lines = [DWRITE_LINE_METRICS::default(); 2];
        let mut count = 0;
        unsafe {
            let Ok(layout) = self.dwrite.CreateTextLayout(&text, &self.fonts.body, NOTE_TEXT_W, 1000.0) else {
                return (body.into(), 1);
            };
            // Если строк больше двух, вернётся ошибка, но `count` будет верным; тогда спросим ещё раз.
            if layout.GetLineMetrics(Some(&mut lines), &mut count).is_ok() {
                return (body.into(), count.clamp(1, 2) as u8);
            }
            let mut all = vec![DWRITE_LINE_METRICS::default(); count as usize];
            if all.len() < 2 || layout.GetLineMetrics(Some(&mut all), &mut count).is_err() {
                return (body.into(), 1);
            }
            lines.copy_from_slice(&all[..2]);
        }
        let end = (lines[0].length + lines[1].length) as usize;
        // Пара символов в запас, чтобы многоточие не перенеслось на третью строку.
        let mut cut = String::from_utf16_lossy(&text[..end.min(text.len())]);
        cut.truncate(cut.trim_end().len());
        for _ in 0..2 {
            cut.pop();
        }
        let cut = cut.trim_end_matches(|c: char| c.is_whitespace() || ",.;:-\u{200d}\u{fffd}".contains(c));
        (format!("{cut}…"), 2)
    }

    fn create_surface(&self) -> Result<Surface> {
        unsafe {
            let size = self.size();
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: size.cx,
                    biHeight: -size.cy,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let props = D2D1_RENDER_TARGET_PROPERTIES {
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: self.dpi as f32,
                dpiY: self.dpi as f32,
                ..Default::default()
            };
            let rt = self.d2d.CreateDCRenderTarget(&props)?;
            // Под прозрачным окном ClearType даёт цветную кайму.
            rt.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
            let brush = rt.CreateSolidColorBrush(&WHITE, None)?;
            let mut bits = std::ptr::null_mut();
            let bmp = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let dc = CreateCompatibleDC(None);
            let old = SelectObject(dc, bmp.into());
            let s = Surface { rt, brush, flag: RefCell::new(None), icons: RefCell::default(), dc, bmp, old, bits: bits.cast(), size };
            s.rt.BindDC(dc, &RECT { left: 0, top: 0, right: size.cx, bottom: size.cy })?;
            Ok(s)
        }
    }

    pub fn paint(&mut self, m: &Model) -> Result<()> {
        if self.surface.is_none() {
            self.surface = Some(self.create_surface()?);
        }
        let s = self.surface.as_ref().unwrap();
        let p = Painter { s, r: self, opacity: Cell::new(1.0) };
        let done = unsafe {
            s.rt.BeginDraw();
            p.island(m);
            s.rt.EndDraw(None, None)
        };
        if done.is_err() {
            // Например, D2DERR_RECREATE_TARGET: следующий кадр начнём с чистого листа.
            self.surface = None;
        }
        done
    }

    pub fn present(&self, hwnd: HWND, pos: POINT, alpha: f32) -> Result<()> {
        let Some(s) = &self.surface else { return Ok(()) };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: (alpha.clamp(0.0, 1.0) * 255.0).round() as u8,
            AlphaFormat: AC_SRC_ALPHA as u8,
            ..Default::default()
        };
        unsafe {
            let _ = GdiFlush();
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&pos),
                Some(&s.size),
                Some(s.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }

    /// Пиксели последнего кадра (BGRA, premultiplied) — для проверки картинки в тестах.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn pixels(&self) -> &[u8] {
        let s = self.surface.as_ref().expect("сначала paint()");
        unsafe {
            let _ = GdiFlush();
            std::slice::from_raw_parts(s.bits, (s.size.cx * s.size.cy * 4) as usize)
        }
    }
}

/// Задержка и её цвет.
fn delay(d: Delay) -> (String, D2D1_COLOR_F) {
    let color = match d {
        Delay::Unknown => DIM,
        Delay::Ms(ms) if ms < 200 => GREEN,
        Delay::Ms(ms) if ms < 500 => YELLOW,
        _ => RED,
    };
    (d.short(), color)
}

struct Painter<'a> {
    s: &'a Surface,
    r: &'a Renderer,
    /// Общая прозрачность текущего вида: дешевле слоёв Direct2D, не нужен второй буфер.
    opacity: Cell<f32>,
}

impl Painter<'_> {
    unsafe fn color(&self, c: D2D1_COLOR_F) {
        self.s.brush.SetColor(&D2D1_COLOR_F { a: c.a * self.opacity.get(), ..c });
    }

    unsafe fn text(&self, s: &str, font: &IDWriteTextFormat, r: D2D_RECT_F, color: D2D1_COLOR_F) {
        self.color(color);
        self.s.rt.DrawText(
            &wide(s),
            font,
            &r,
            &self.s.brush,
            D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT,
            DWRITE_MEASURING_MODE_NATURAL,
        );
    }

    /// Рисует `f` с общей прозрачностью и небольшим масштабом: так появляются и исчезают виды.
    unsafe fn faded(&self, presence: f32, cx: f32, cy: f32, f: impl FnOnce()) {
        // Старый вид гаснет раньше, чем проявится новый, поэтому тексты не накладываются.
        let opacity = ((presence - 0.4) / 0.6).clamp(0.0, 1.0);
        if opacity == 0.0 {
            return;
        }
        let mut base = Matrix3x2::default();
        self.s.rt.GetTransform(&mut base);
        self.s.rt.SetTransform(&(zoom(0.9 + 0.1 * presence, cx, cy, 0.0) * base));
        self.opacity.set(opacity);
        f();
        self.opacity.set(1.0);
        self.s.rt.SetTransform(&base);
    }

    unsafe fn bar(&self, r: D2D_RECT_F, color: D2D1_COLOR_F) {
        let radius = (r.right - r.left).min(r.bottom - r.top) / 2.0;
        self.color(color);
        let shape = D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius };
        self.s.rt.FillRoundedRectangle(&shape, &self.s.brush);
    }

    unsafe fn pill_text(&self, s: &str, x: f32, cy: f32, color: D2D1_COLOR_F) {
        self.text(s, &self.r.fonts.pill, rect(x, cy - 10.0, 60.0, 20.0), color);
    }

    /// Столбик загрузки с числом для свёрнутого вида.
    unsafe fn gauge(&self, x: f32, cy: f32, load: u32, color: D2D1_COLOR_F, alpha: f32) {
        const H: f32 = 14.0;
        let color = if load >= 90 { RED } else { color };
        let fill = (H * load.min(100) as f32 / 100.0).max(3.5);
        self.bar(rect(x, cy - H / 2.0, 3.5, H), rgba(1.0, 1.0, 1.0, 0.16 * alpha));
        self.bar(rect(x, cy + H / 2.0 - fill, 3.5, fill), D2D1_COLOR_F { a: alpha, ..color });
        self.pill_text(&format!("{load}%"), x + GAUGE_W, cy, rgba(1.0, 1.0, 1.0, alpha));
    }

    /// Свёрнутый вид: слева ЦП и память, потом время, справа сеть, прокси и новые сообщения.
    unsafe fn pill_view(&self, m: &Model, left: f32, cy: f32) {
        // Содержимое гаснет раньше, чем схлопнется место, и соседи на него не наезжают.
        let p = |i: usize| (m.parts[i].x * 2.0 - 1.0).clamp(0.0, 1.0);
        // Каждая часть занимает место пропорционально тому, насколько она уже появилась.
        let w = |i: usize| (m.sizes[i].x + GAP) * m.parts[i].x;
        let cpu = left + PILL_PAD;
        let ram = cpu + w(CPU);
        let time = ram + w(RAM);
        // Просвет у частей справа от времени стоит перед ними.
        let net = time + m.time_w.x + GAP * m.parts[NET].x;
        let proxy = time + m.time_w.x + w(NET) + GAP * m.parts[PROXY].x;
        let chat = time + m.time_w.x + w(NET) + w(PROXY) + GAP * m.parts[CHAT].x;

        if p(CPU) > 0.01 {
            self.gauge(cpu, cy, m.compact.cpu, GREEN, p(CPU));
        }
        if p(RAM) > 0.01 {
            self.gauge(ram, cy, m.compact.ram, VIOLET, p(RAM));
        }
        self.time(m, time + m.time_w.x / 2.0, cy, PILL_FONT, &self.r.fonts.clock);
        if p(NET) > 0.01 {
            for (arrow, value, y) in [("↓", &m.compact.down, cy - 6.0), ("↑", &m.compact.up, cy + 6.0)] {
                let r = rect(net, y - 7.0, m.sizes[NET].x, 14.0);
                let color = rgba(1.0, 1.0, 1.0, p(NET));
                self.text(arrow, &self.r.fonts.net, r, color);
                self.text(value, &self.r.fonts.net_value, r, color);
            }
        }
        if p(PROXY) > 0.01 {
            self.flag(m.compact.country, proxy + 7.5, cy, 7.5, p(PROXY));
            let (text, color) = delay(m.compact.delay.unwrap_or(Delay::Unknown));
            self.pill_text(&text, proxy + FLAG_W, cy, D2D1_COLOR_F { a: color.a * p(PROXY), ..color });
        }
        if p(CHAT) > 0.01 {
            self.telegram(chat + 9.0, cy, 9.0, p(CHAT));
            let color = D2D1_COLOR_F { a: p(CHAT), ..LIGHT_BLUE };
            self.pill_text(&count(m.shown_unread.max(1)), chat + CHAT_W, cy, color);
        }
    }

    unsafe fn circle(&self, cx: f32, cy: f32, r: f32, color: D2D1_COLOR_F) {
        self.color(color);
        let e = D2D1_ELLIPSE { point: vec2(cx, cy), radiusX: r, radiusY: r };
        self.s.rt.FillEllipse(&e, &self.s.brush);
    }

    unsafe fn line(&self, a: (f32, f32), b: (f32, f32), width: f32) {
        self.s.rt.DrawLine(vec2(a.0, a.1), vec2(b.0, b.1), &self.s.brush, width, None);
    }

    /// Круглый флаг, а если страна неизвестна — серый кружок с меридианом.
    unsafe fn flag(&self, country: Option<Country>, cx: f32, cy: f32, r: f32, alpha: f32) {
        let brush = country.and_then(|c| self.flag_brush(c));
        let Some((brush, size)) = brush else {
            self.circle(cx, cy, r, rgba(1.0, 1.0, 1.0, 0.25 * alpha));
            self.color(rgba(1.0, 1.0, 1.0, 0.8 * alpha));
            let e = D2D1_ELLIPSE { point: vec2(cx, cy), radiusX: r * 0.35, radiusY: r * 0.7 };
            self.s.rt.DrawEllipse(&e, &self.s.brush, 1.0, None);
            return self.line((cx - r * 0.7, cy), (cx + r * 0.7, cy), 1.0);
        };
        // Картинка чуть больше круга, чтобы её сглаженный край остался за обрезом.
        let k = r * 2.1 / size;
        let m = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: cx - r * 1.05, M32: cy - r * 1.05 };
        brush.SetTransform(&m);
        brush.SetOpacity(alpha * self.opacity.get());
        let e = D2D1_ELLIPSE { point: vec2(cx, cy), radiusX: r, radiusY: r };
        self.s.rt.FillEllipse(&e, &brush);
    }

    /// Кисть с флагом, заранее уменьшенным под экран: так он остаётся чётким.
    unsafe fn flag_brush(&self, country: Country) -> Option<(ID2D1BitmapBrush, f32)> {
        const SRC: usize = proxy::FLAG_SIZE;
        let n = ((18.0 * self.r.dpi as f32 / 96.0) as usize).clamp(8, SRC);
        let mut cache = self.s.flag.borrow_mut();
        if cache.as_ref().is_none_or(|(c, _)| *c != country) {
            let src = proxy::flag(country)?;
            let mut px = Vec::with_capacity(n * n * 4);
            for y in 0..n {
                for x in 0..n {
                    // Среднее по площади исходных пикселей.
                    let span = |i: usize| i * SRC / n..((i + 1) * SRC).div_ceil(n);
                    let (mut sum, mut k) = ([0u32; 3], 0);
                    for sy in span(y) {
                        for sx in span(x) {
                            let p = src[sy * SRC + sx];
                            (0..3).for_each(|c| sum[c] += p[c] as u32);
                            k += 1;
                        }
                    }
                    px.extend([(sum[2] / k) as u8, (sum[1] / k) as u8, (sum[0] / k) as u8, 255]);
                }
            }
            let bitmap = self.bitmap(&px, n as u32)?;
            let brush = self.s.rt.CreateBitmapBrush(&bitmap, None, None).ok()?;
            *cache = Some((country, brush));
        }
        cache.as_ref().map(|(_, b)| (b.clone(), n as f32))
    }

    /// Круглая кнопка, под курсором проступает подложка.
    unsafe fn button(&self, m: &Model, hit: Hit, cx: f32, cy: f32) {
        let a = if m.hit == Some(hit) { 0.18 } else { 0.07 };
        self.circle(cx, cy, 14.0, rgba(1.0, 1.0, 1.0, a));
        self.color(rgba(1.0, 1.0, 1.0, if m.hit == Some(hit) { 1.0 } else { 0.75 }));
    }

    unsafe fn gear(&self, m: &Model, cx: f32, cy: f32) {
        self.button(m, Hit::Gear, cx, cy);
        let e = D2D1_ELLIPSE { point: vec2(cx, cy), radiusX: 4.0, radiusY: 4.0 };
        self.s.rt.DrawEllipse(&e, &self.s.brush, 2.0, None);
        for i in 0..8 {
            // Страница уезжает, и шестерёнка прокручивается вместе с ней.
            let (sin, cos) = (std::f32::consts::FRAC_PI_4 * i as f32 - m.page.x * 2.4).sin_cos();
            self.line((cx + cos * 4.6, cy + sin * 4.6), (cx + cos * 7.0, cy + sin * 7.0), 2.2);
        }
    }

    unsafe fn symbol(&self, s: &str, cx: f32, cy: f32, color: D2D1_COLOR_F) {
        self.text(s, &self.r.fonts.symbol, rect(cx - 14.0, cy - 14.0, 28.0, 28.0), color);
    }

    unsafe fn rounded(&self, r: D2D_RECT_F, radius: f32, color: D2D1_COLOR_F) {
        self.color(color);
        let shape = D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius };
        self.s.rt.FillRoundedRectangle(&shape, &self.s.brush);
    }

    /// Прямоугольная кнопка. Главная — голубая.
    unsafe fn label_button(&self, s: &str, r: D2D_RECT_F, main: bool, hot: bool) {
        let color = match (main, hot) {
            (true, false) => BLUE,
            (true, true) => LIGHT_BLUE,
            (false, _) => rgba(1.0, 1.0, 1.0, if hot { 0.2 } else { 0.1 }),
        };
        self.rounded(r, 10.0, color);
        self.text(s, &self.r.fonts.label, r, WHITE);
    }

    unsafe fn search(&self, m: &Model, l: f32) {
        let fonts = &self.r.fonts;
        let s = &m.search;
        let cy = TOP + FIELD_H / 2.0;
        self.symbol(SYMBOL_SEARCH, l + 29.0, cy + 1.0, DIM);

        let (x, w) = (l + 52.0, NOTE_W - 76.0);
        let text = s.text();
        if text.is_empty() {
            self.text("Поиск или пример: 200+10%", &fonts.field, rect(x, cy - 16.0, w, 32.0), rgba(1.0, 1.0, 1.0, 0.32));
        }
        let width = |s: &str| text_width(&self.r.dwrite, &fonts.field, s);
        let caret = width(&s.before_caret());
        // Длинный запрос уезжает влево ровно настолько, чтобы каретка была видна.
        let shift = (caret - w + 2.0).max(0.0);
        self.s.rt.PushAxisAlignedClip(&rect(x - 1.0, TOP, w + 2.0, FIELD_H), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        let full = width(&text);
        if s.all {
            self.rounded(rect(x - shift, cy - 12.0, full, 24.0), 3.0, D2D1_COLOR_F { a: 0.5, ..BLUE });
        }
        self.text(&text, &fonts.field, rect(x - shift, cy - 16.0, full + 20.0, 32.0), WHITE);
        if m.caret && !s.all {
            self.bar(rect(x - shift + caret, cy - 10.0, 1.5, 20.0), LIGHT_BLUE);
        }
        self.s.rt.PopAxisAlignedClip();

        for (i, item) in s.items.iter().enumerate() {
            let y = TOP + FIELD_H + ITEM_H * i as f32;
            let chosen = i == s.selected;
            if chosen {
                self.rounded(rect(l + 10.0, y, NOTE_W - 20.0, ITEM_H), 12.0, rgba(1.0, 1.0, 1.0, 0.10));
            }
            let calc = matches!(item.act, Act::Copy(_));
            let symbol = match item.act {
                Act::Copy(_) => SYMBOL_CALC,
                Act::Open(_) => SYMBOL_GLOBE,
                Act::Search(_) => SYMBOL_SEARCH,
            };
            let mid = y + ITEM_H / 2.0;
            self.symbol(symbol, l + 29.0, mid + 1.0, if calc { GREEN } else { DIM });
            let hint = text_width(&self.r.dwrite, &fonts.tiny, item.hint);
            let (font, title) = if calc { (&fonts.field, format!("= {}", item.title)) } else { (&fonts.small, item.title.clone()) };
            self.text(&title, font, rect(x, y, w - hint - 10.0, ITEM_H - 1.0), WHITE);
            let color = rgba(1.0, 1.0, 1.0, if chosen { 0.6 } else { 0.35 });
            self.text(item.hint, &fonts.tiny, rect(x + w - hint, y, hint + 4.0, ITEM_H), color);
        }
    }

    /// Длинный путь сокращаем в середине: важны диск и последние папки.
    fn short_path(&self, path: &str, width: f32) -> String {
        let fits = |s: &str| text_width(&self.r.dwrite, &self.r.fonts.small, s) <= width;
        let mut line = format!("В папку {path}");
        let parts: Vec<&str> = path.split('\\').collect();
        let mut skip = 2;
        while !fits(&line) && skip < parts.len() {
            line = format!("В папку {}\\…\\{}", parts[0], parts[skip..].join("\\"));
            skip += 1;
        }
        line
    }

    unsafe fn setup(&self, m: &Model, setup: &Setup, l: f32) {
        let fonts = &self.r.fonts;
        self.text("Установить Островок", &fonts.strong, rect(l + 22.0, TOP + 16.0, 320.0, 22.0), WHITE);
        let (line, color) = match &setup.error {
            Some(e) => (format!("Не получилось: {e}"), RED),
            None => (self.short_path(&setup.dir, NOTE_W - 44.0), DIM),
        };
        self.text(&line, &fonts.small, rect(l + 22.0, TOP + 40.0, NOTE_W - 44.0, 20.0), color);
        self.text("Без прав администратора", &fonts.tiny, rect(l + 22.0, TOP + 62.0, 320.0, 18.0), DIM);
        for (hit, name, x, w) in SETUP_BUTTONS {
            let r = rect(l + x, TOP + SETUP_BUTTON_Y, w, 34.0);
            self.label_button(name, r, hit == Hit::Install, m.hit == Some(hit));
        }
    }

    unsafe fn row(&self, m: &Model, hit: Hit, name: &str, active: bool, on: f32, l: f32, y: f32) {
        if m.hit == Some(hit) {
            self.rounded(rect(l + 12.0, y, HOVER_W - 24.0, TOGGLE_H), 10.0, rgba(1.0, 1.0, 1.0, 0.06));
        }
        let color = if active { WHITE } else { DIM };
        self.text(name, &self.r.fonts.small, rect(l + 24.0, y, 240.0, TOGGLE_H), color);
        self.toggle(on, l + HOVER_W - 24.0 - 36.0, y + TOGGLE_H / 2.0);
    }

    unsafe fn features(&self, m: &Model, l: f32) {
        for (row, i) in FEATURE_ROWS.into_iter().enumerate() {
            let y = TOP + FEATURES_Y + TOGGLE_H * row as f32;
            self.row(m, Hit::Feature(i), FEATURES[i], true, m.feature_toggles[i].x, l, y);
            let Some(k) = key_of(i) else { continue };
            let (x, w) = KEY_BOX;
            let r = rect(l + x, y + 5.0, w, TOGGLE_H - 10.0);
            let (text, color) = if m.recording == Some(k) {
                ("Нажми сочетание".to_string(), LIGHT_BLUE)
            } else if m.busy[k] && m.feature(i) {
                (m.keys[k].name(), ORANGE)
            } else {
                (m.keys[k].name(), rgba(1.0, 1.0, 1.0, if m.feature(i) { 0.85 } else { 0.4 }))
            };
            self.rounded(r, 8.0, rgba(1.0, 1.0, 1.0, if m.hit == Some(Hit::Key(k)) { 0.18 } else { 0.09 }));
            self.text(&text, &self.r.fonts.key, r, color);
        }
        let y = TOP + VERSION_Y;
        let (status, button, main) = match &m.update {
            Update::Idle => (String::new(), "Проверить", false),
            Update::Checking => ("проверяю…".into(), "Проверить", false),
            Update::Latest => ("последняя".into(), "Проверить", false),
            Update::Available(v) => (format!("есть {v}"), "Обновить", true),
            Update::Downloading => ("скачиваю…".into(), "Обновить", false),
            Update::Failed(_) => ("нет связи с GitHub".into(), "Повторить", false),
        };
        let fonts = &self.r.fonts;
        let version = format!("Версия {}", crate::update::VERSION);
        let middle = if status.is_empty() { 15.0 } else { 7.0 };
        self.text(&version, &fonts.small, rect(l + 24.0, y + middle - 9.0, 160.0, 18.0), WHITE);
        self.text(&status, &fonts.tiny, rect(l + 24.0, y + 16.0, 160.0, 15.0), if main { LIGHT_BLUE } else { DIM });
        let (w, h) = VERSION_BUTTON;
        self.label_button(button, rect(l + HOVER_W - 24.0 - w, y, w, h), main, m.hit == Some(Hit::Version));
    }

    /// Общая шапка страниц настроек: «назад» и вкладки с переезжающей подложкой.
    unsafe fn settings_header(&self, m: &Model, l: f32) {
        let (bx, by) = (l + BUTTON, TOP + BUTTON);
        self.button(m, Hit::Back, bx, by);
        self.line((bx + 2.0, by - 5.0), (bx - 3.0, by + 0.5), 1.8);
        self.line((bx - 3.0, by - 0.5), (bx + 2.0, by + 5.0), 1.8);
        let (x, step, w) = TABS;
        let tab = (m.page.x - 1.0).clamp(0.0, 1.0);
        self.rounded(rect(l + x + step * tab, by - 14.0, w, 28.0), 14.0, rgba(1.0, 1.0, 1.0, 0.14));
        for (i, name) in ["Вид", "Функции"].into_iter().enumerate() {
            let near = 1.0 - (tab - i as f32).abs();
            let hot = m.hit == Some(Hit::Tab(i as u8 + 1));
            let color = rgba(1.0, 1.0, 1.0, if hot { 1.0 } else { 0.55 + 0.45 * near });
            self.text(name, &self.r.fonts.label, rect(l + x + step * i as f32, by - 14.0, w, 28.0), color);
        }
    }

    unsafe fn settings(&self, m: &Model, l: f32) {
        let (w, cy) = (m.pill_w(), TOP + PREVIEW_Y);
        let mut base = Matrix3x2::default();
        self.s.rt.GetTransform(&mut base);
        // С длинными числами островок шире страницы: тогда предпросмотр чуть уменьшаем.
        let fit = ((HOVER_W - 24.0) / w).min(1.0);
        self.s.rt.SetTransform(&(zoom(fit, l + HOVER_W / 2.0, cy, 0.0) * base));
        let left = l + (HOVER_W - w) / 2.0;
        let pill = D2D1_ROUNDED_RECT { rect: rect(left, cy - 16.0, w, 32.0), radiusX: 16.0, radiusY: 16.0 };
        self.color(rgba(1.0, 1.0, 1.0, 0.06));
        self.s.rt.FillRoundedRectangle(&pill, &self.s.brush);
        self.color(rgba(1.0, 1.0, 1.0, 0.16));
        self.s.rt.DrawRoundedRectangle(&pill, &self.s.brush, 1.0, None);
        self.pill_view(m, left, cy);
        self.s.rt.SetTransform(&base);

        for (i, name) in PARTS.iter().enumerate() {
            let y = TOP + TOGGLES_Y + TOGGLE_H * i as f32;
            let missing = i == PROXY && m.proxy.is_none();
            let name = if missing { "Прокси: Clash Verge не запущен" } else { name };
            self.row(m, Hit::Toggle(i), name, !missing, m.toggles[i].x, l, y);
        }
    }

    unsafe fn toggle(&self, on: f32, x: f32, cy: f32) {
        let t = on.clamp(0.0, 1.0);
        let mix = |a: f32, b: f32| a + (b - a) * t;
        let track = rgba(mix(0.24, GREEN.r * 0.85), mix(0.24, GREEN.g * 0.85), mix(0.26, GREEN.b * 0.85), 1.0);
        self.bar(rect(x, cy - 10.0, 36.0, 20.0), track);
        // В движении ручка чуть вытягивается, `on` с отскоком даёт ей пружинить.
        let stretch = 4.0 * (1.0 - (2.0 * t - 1.0).abs());
        let left = x + 2.0 + 16.0 * on.clamp(-0.08, 1.08) - stretch / 2.0;
        self.bar(rect(left, cy - 8.0, 16.0 + stretch, 16.0), WHITE);
    }

    unsafe fn proxy(&self, p: &Proxy, l: f32, y: f32) {
        let fonts = &self.r.fonts;
        let right = HOVER_W - 22.0;
        self.text("Прокси", &fonts.small, rect(l + 22.0, y, TEXT_X - 24.0, 18.0), WHITE);
        self.flag(p.country, l + TEXT_X + 8.0, y + 9.5, 7.5, 1.0);
        self.text(&p.name, &fonts.small, rect(l + TEXT_X + 22.0, y, right - TEXT_X - 84.0, 18.0), WHITE);
        let (text, color) = delay(p.delay);
        let text = if matches!(p.delay, Delay::Ms(_)) { format!("{text} мс") } else { text };
        self.text(&text, &fonts.percent, rect(l + right - 60.0, y, 60.0, 18.0), color);

        let mode = match p.mode.as_str() {
            "global" => "глобальный",
            "direct" => "без прокси",
            _ => "по правилам",
        };
        let group = if p.group.is_empty() { String::new() } else { format!("группа {}", p.group) };
        let about = [p.kind.as_str(), group.as_str(), mode].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(", ");
        let about = if p.tun { format!("{about}, TUN") } else { about };
        let traffic = format!("Соединений {}, ↓ {}, ↑ {}", p.connections, size(p.received as f64), size(p.sent as f64));
        let others = p.others.iter().map(|(group, server)| format!("{group}: {server}"));
        for (i, line) in [about, traffic].into_iter().chain(others).enumerate() {
            let r = rect(l + TEXT_X, y + 18.0 + 15.0 * i as f32, right - TEXT_X, 15.0);
            self.text(&line, &fonts.tiny, r, DIM);
        }
    }

    /// Показатели в раскрытом виде.
    unsafe fn metrics(&self, m: &Model, l: f32, mut y: f32) {
        let right = HOVER_W - 22.0;
        let fonts = &self.r.fonts;
        let Some(x) = &m.metrics else { return };
        let none = || if x.detail.is_some() { "Нет данных" } else { "…" }.to_string();
        let gpu = x.detail.as_ref().and_then(|d| d.gpu);
        let detail = |f: &dyn Fn(&crate::metrics::Detail) -> String| x.detail.as_ref().map_or_else(none, f);
        let rows: [(&str, D2D1_COLOR_F, Vec<String>); 5] = [
            ("ЦП", GREEN, vec![format!("Процессов {}, работает {}", x.processes, uptime(x.uptime))]),
            (
                "Память",
                VIOLET,
                vec![
                    format!("{}, свободно {}", of(x.ram_used, x.ram_total), size((x.ram_total - x.ram_used) as f64)),
                    format!("Кэш {}, выделено {}", size(x.cache as f64), of(x.commit, x.commit_limit)),
                ],
            ),
            (
                "ГП",
                ORANGE,
                vec![gpu.map_or_else(none, |g| {
                    format!("{} {}", if g.shared { "Общая память" } else { "Видеопамять" }, of(g.used, g.total))
                })],
            ),
            (
                "Диск",
                CYAN,
                vec![
                    detail(&|d| format!("Чтение {}/с, запись {}/с", size(d.read), size(d.write))),
                    detail(&|d| format!("На C: свободно {}", of(d.free, d.size))),
                ],
            ),
            ("Сеть", WHITE, vec![format!("Принято {}, отдано {}", size(x.received as f64), size(x.sent as f64))]),
        ];
        for (i, (name, color, lines)) in rows.iter().enumerate() {
            self.text(name, &fonts.small, rect(l + 22.0, y, TEXT_X - 24.0, 18.0), WHITE);
            if let Some(bar) = m.bars.get(i) {
                let load = bar.x.clamp(0.0, 100.0);
                let color = if load >= 90.0 { RED } else { *color };
                let w = right - TEXT_X - 48.0;
                self.bar(rect(l + TEXT_X, y + 7.0, w, 5.0), rgba(1.0, 1.0, 1.0, 0.14));
                self.bar(rect(l + TEXT_X, y + 7.0, (w * load / 100.0).max(5.0), 5.0), color);
                let r = rect(l + right - 44.0, y, 44.0, 18.0);
                self.text(&format!("{:.0}%", bar.target), &fonts.percent, r, WHITE);
            } else {
                let half = (right - TEXT_X) / 2.0;
                let speed = |s: String, x: f32| self.text(&s, &fonts.small, rect(l + x, y, half, 18.0), WHITE);
                speed(format!("↓ {}/с", size(x.down)), TEXT_X);
                speed(format!("↑ {}/с", size(x.up)), TEXT_X + half);
            }
            y += 18.0;
            for line in lines {
                self.text(line, &fonts.tiny, rect(l + TEXT_X, y, right - TEXT_X, 15.0), DIM);
                y += 15.0;
            }
            y += 4.0;
        }
    }

    unsafe fn telegram(&self, cx: f32, cy: f32, radius: f32, scale: f32) {
        let r = radius * scale;
        if r < 0.5 {
            return;
        }
        let rt = &self.s.rt;
        self.color(BLUE);
        rt.FillEllipse(&D2D1_ELLIPSE { point: vec2(cx, cy), radiusX: r, radiusY: r }, &self.s.brush);
        let mut base = Matrix3x2::default();
        rt.GetTransform(&mut base);
        // Контур самолётика задан в сетке 24×24; центр чуть смещён, чтобы стоял ровно на глаз.
        let k = r / 19.0;
        let m = Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: cx - 12.8 * k, M32: cy - 11.9 * k };
        rt.SetTransform(&(m * base));
        self.color(WHITE);
        rt.FillGeometry(&self.r.plane, &self.s.brush, None);
        rt.SetTransform(&base);
    }

    /// Время посимвольно: сменившиеся цифры прокручиваются снизу вверх.
    unsafe fn time(&self, m: &Model, cx: f32, cy: f32, size: f32, font: &IDWriteTextFormat) {
        let cell = |c: char| size * if c == ':' { self.r.advances.1 } else { self.r.advances.0 };
        let new: Vec<char> = m.clock.time.chars().collect();
        let old: Vec<char> = m.prev_time.chars().collect();
        let mut x = cx - new.iter().map(|&c| cell(c)).sum::<f32>() / 2.0;
        let roll = m.roll.x;
        let mut buf = [0u8; 4];
        for (i, &c) in new.iter().enumerate() {
            let w = cell(c);
            // Рамка шире символа, чтобы CLIP не подрезал края.
            let mut glyph = |c: char, dy: f32, alpha: f32| {
                let r = rect(x - size / 2.0, cy - size + dy, w + size, size * 2.0);
                self.text(c.encode_utf8(&mut buf), font, r, rgba(1.0, 1.0, 1.0, alpha.clamp(0.0, 1.0)));
            };
            let before = if old.len() == new.len() { old[i] } else { c };
            if before == c || roll == 1.0 {
                glyph(c, 0.0, 1.0);
            } else {
                glyph(before, -roll * size * 0.8, 1.0 - roll * 1.6);
                glyph(c, (1.0 - roll) * size * 0.8, roll * 1.4 - 0.4);
            }
            x += w;
        }
    }

    /// Полоска ярлыков. Рисуется раньше островка и выезжает из-под него.
    unsafe fn dock(&self, m: &Model, left: f32) {
        let p = m.dock_shown.x;
        if p < 0.01 {
            return;
        }
        let bottom = TOP + m.h.x;
        // Почти невидимый мостик: без него курсор по пути к полоске покидал бы окно и всё сворачивалось.
        self.color(rgba(0.0, 0.0, 0.0, 0.01));
        self.s.rt.FillRectangle(&rect(left, bottom - 2.0, m.w.x, DOCK_GAP + 4.0), &self.s.brush);

        self.opacity.set(p.clamp(0.0, 1.0));
        let y = bottom + DOCK_GAP - (1.0 - p) * 40.0;
        let (l, w) = (left, m.w.x);
        self.rounded(rect(l, y, w, DOCK_H), 24.0, rgba(0.02, 0.02, 0.025, 1.0));
        self.color(rgba(1.0, 1.0, 1.0, 0.10));
        let edge = D2D1_ROUNDED_RECT { rect: rect(l + 0.5, y + 0.5, w - 1.0, DOCK_H - 1.0), radiusX: 23.5, radiusY: 23.5 };
        self.s.rt.DrawRoundedRectangle(&edge, &self.s.brush, 1.0, None);

        let mut icons = self.s.icons.borrow_mut();
        if icons.0 != m.icons_version {
            *icons = (m.icons_version, m.icons.images.iter().map(|i| self.bitmap(i.as_ref()?, m.icons.px)).collect());
        }
        let cells = m.dock_cells();
        let first = l + (w - cells as f32 * DOCK_CELL) / 2.0 + DOCK_CELL / 2.0;
        let cy = y + DOCK_H / 2.0;
        for i in 0..cells {
            let cx = first + i as f32 * DOCK_CELL;
            let zoom = m.dock_zoom[i].x;
            if i == m.dock.len() {
                self.circle(cx, cy, 14.0 + 1.5 * zoom, rgba(1.0, 1.0, 1.0, 0.08 + 0.1 * zoom.clamp(0.0, 1.0)));
                self.color(rgba(1.0, 1.0, 1.0, 0.8));
                self.line((cx - 5.5, cy), (cx + 5.5, cy), 1.8);
                self.line((cx, cy - 5.5), (cx, cy + 5.5), 1.8);
                continue;
            }
            let side = DOCK_ICON * (1.0 + 0.2 * zoom);
            let r = rect(cx - side / 2.0, cy - side / 2.0, side, side);
            if let Some(Some(icon)) = icons.1.get(i) {
                let linear = D2D1_BITMAP_INTERPOLATION_MODE_LINEAR;
                self.s.rt.DrawBitmap(icon, Some(&r), self.opacity.get(), linear, None);
            } else {
                // Иконки ещё нет или файл пропал: первая буква названия.
                self.rounded(r, 8.0, rgba(1.0, 1.0, 1.0, 0.14));
                let letter: String = crate::dock::title(&m.dock[i]).chars().take(1).flat_map(char::to_uppercase).collect();
                self.text(&letter, &self.r.fonts.label, r, WHITE);
            }
        }
        self.opacity.set(1.0);
    }

    unsafe fn bitmap(&self, pixels: &[u8], px: u32) -> Option<ID2D1Bitmap> {
        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        let size = D2D_SIZE_U { width: px, height: px };
        self.s.rt.CreateBitmap(size, Some(pixels.as_ptr().cast()), px * 4, &props).ok()
    }

    unsafe fn island(&self, m: &Model) {
        let rt = &self.s.rt;
        rt.Clear(Some(&rgba(0.0, 0.0, 0.0, 0.0)));
        rt.SetTransform(&zoom(1.0, 0.0, 0.0, m.y.x));

        let (w, h) = (m.w.x, m.h.x);
        let (left, cx) = ((CANVAS_W - w) / 2.0, CANVAS_W / 2.0);
        let cy = TOP + h / 2.0;
        let radius = (h / 2.0).min(28.0);
        let pill = |inset: f32| D2D1_ROUNDED_RECT {
            rect: rect(left + inset, TOP + inset, w - inset * 2.0, h - inset * 2.0),
            radiusX: radius - inset,
            radiusY: radius - inset,
        };
        self.dock(m, left);
        // Спрятанный островок светлеет под курсором, а при новых сообщениях становится голубым.
        let glow = m.glow.x.clamp(0.0, 1.0);
        let tint = m.badge.x.clamp(0.0, 1.0);
        let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
        let fill = |base: f32, blue: f32| mix(base, mix(0.34, blue, tint), glow * mix(0.8, 1.0, tint));
        self.color(rgba(fill(0.02, BLUE.r), fill(0.02, BLUE.g), fill(0.025, BLUE.b), 1.0));
        rt.FillRoundedRectangle(&pill(0.0), &self.s.brush);
        // Тонкая светлая кромка: на тёмных обоях островок не сливается с фоном.
        self.color(rgba(1.0, 1.0, 1.0, 0.10 + 0.45 * glow));
        rt.DrawRoundedRectangle(&pill(0.5), &self.s.brush, 1.0, None);

        rt.PushAxisAlignedClip(&rect(left, TOP, w, h), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);

        self.faded(m.views[View::Clock as usize].x, cx, cy, || {
            self.pill_view(m, cx - m.pill_w() / 2.0, cy);
        });

        self.faded(m.views[View::Hover as usize].x, cx, cy, || {
            // Страницы стоят бок о бок и ездят вместе, обрезает их край островка.
            let page = m.page.x;
            if page < 0.999 {
                let l = left - page * HOVER_W;
                self.time(m, l + 67.0, TOP + 36.0, 34.0, &self.r.fonts.big);
                self.text(&m.clock.weekday, &self.r.fonts.strong, rect(l + 132.0, TOP + 17.0, 118.0, 20.0), WHITE);
                self.text(&m.clock.date, &self.r.fonts.small, rect(l + 132.0, TOP + 36.0, 118.0, 20.0), DIM);
                self.gear(m, l + HOVER_W - BUTTON, TOP + BUTTON);
                self.metrics(m, l, TOP + HEADER_H - 4.0);
                if let Some(p) = &m.proxy {
                    self.proxy(p, l, TOP + HEADER_H + METRICS_H - 2.0);
                }
                let b = m.badge.x.clamp(0.0, 1.0);
                if b > 0.01 {
                    let y = TOP + m.h.x - 25.0;
                    self.telegram(l + 31.0, y, 10.0, b);
                    let color = D2D1_COLOR_F { a: b, ..WHITE };
                    let line = format!("Новых сообщений: {}", count(m.shown_unread));
                    self.text(&line, &self.r.fonts.small, rect(l + 50.0, y - 11.0, 190.0, 22.0), color);
                }
            }
            if page > 0.001 && page < 1.999 {
                self.settings(m, left + (1.0 - page) * HOVER_W);
            }
            if page > 1.001 {
                self.features(m, left + (2.0 - page) * HOVER_W);
            }
            if page > 0.001 {
                self.settings_header(m, left + (1.0 - page).max(0.0) * HOVER_W);
            }
        });

        if let Some(n) = &m.note {
            self.faded(m.views[View::Note as usize].x, cx, cy, || {
                let l = left;
                let own = match n.icon {
                    Icon::Telegram => None,
                    Icon::Pin => Some((SYMBOL_PIN, BLUE)),
                    Icon::Update => Some((SYMBOL_DOWNLOAD, GREEN)),
                    Icon::Warning => Some((SYMBOL_WARNING, ORANGE)),
                };
                if let Some((symbol, color)) = own {
                    self.circle(l + 37.0, cy, 20.0 * m.icon.x.max(0.0), color);
                    let r = rect(l + 17.0, cy - 19.0, 40.0, 40.0);
                    self.text(symbol, &self.r.fonts.symbol_big, r, rgba(0.0, 0.0, 0.0, 0.85));
                } else {
                    self.telegram(l + 37.0, cy, 20.0, m.icon.x);
                }
                let block = 20.0 + n.lines as f32 * BODY_LINE;
                let y = cy - block / 2.0 - 1.0;
                self.text(&n.title, &self.r.fonts.strong, rect(l + NOTE_TEXT_X, y, NOTE_TEXT_W, 20.0), WHITE);
                if n.lines > 0 {
                    let r = rect(l + NOTE_TEXT_X, y + 21.0, NOTE_TEXT_W, n.lines as f32 * BODY_LINE);
                    self.text(&n.body, &self.r.fonts.body, r, rgba(1.0, 1.0, 1.0, 0.78));
                }
            });
        }
        self.faded(m.views[View::Search as usize].x, cx, cy, || self.search(m, left));
        if let Some(setup) = &m.setup {
            self.faded(m.views[View::Setup as usize].x, cx, cy, || self.setup(m, setup, left));
        }
        rt.PopAxisAlignedClip();
        rt.SetTransform(&Matrix3x2::identity());
    }
}

/// Бумажный самолётик в сетке 24×24: смещения относительно текущей точки, как `l`/`c` в SVG.
fn plane(d2d: &ID2D1Factory) -> Result<ID2D1PathGeometry> {
    const OPS: &[&[f32]] = &[
        &[0.28, -4.23],
        &[7.68, -6.92],
        &[0.34, -0.31, -0.07, -0.46, -0.52, -0.19],
        &[-9.48, 5.99],
        &[-4.1, -1.3],
        &[-0.88, -0.25, -0.89, -0.86, 0.2, -1.3],
        &[15.97, -6.16],
        &[0.73, -0.33, 1.43, 0.18, 1.15, 1.3],
        &[-2.72, 12.81],
        &[-0.19, 0.91, -0.74, 1.13, -1.5, 0.71],
        &[-4.14, -3.06],
        &[-1.99, 1.93],
        &[-0.23, 0.23, -0.42, 0.42, -0.83, 0.42],
    ];
    unsafe {
        let geometry = d2d.CreatePathGeometry()?;
        let sink = geometry.Open()?;
        let (mut x, mut y) = (9.78, 18.65);
        sink.BeginFigure(vec2(x, y), D2D1_FIGURE_BEGIN_FILLED);
        for op in OPS {
            let at = |i: usize| vec2(x + op[i], y + op[i + 1]);
            let end = at(op.len() - 2);
            if op.len() == 2 {
                sink.AddLine(end);
            } else {
                sink.AddBezier(&D2D1_BEZIER_SEGMENT { point1: at(0), point2: at(2), point3: end });
            }
            (x, y) = (end.X, end.Y);
        }
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()?;
        Ok(geometry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metrics::{Detail, Gpu, Metrics};

    /// Рендерит основные состояния. С OSTROV_SHOTS=<папка> складывает туда сырые BGRA-кадры.
    #[test]
    fn renders_every_state() {
        let mut r = Renderer::new(192).unwrap();
        let clock = |t: &str| Clock { time: t.into(), weekday: "Четверг".into(), date: "31 декабря".into() };
        let note = |r: &Renderer, body: &str| {
            let (body, lines) = r.fit(body);
            Note { title: "Аня".into(), body, action: Action::OpenTelegram, app: Default::default(), icon: Icon::Telegram, lines }
        };
        let mut shots: Vec<(&str, Model)> = Vec::new();
        let mut add = |name, f: &dyn Fn(&mut Model), frames: Option<u32>| {
            let mut m = Model::new(clock("14:39"));
            m.set_measure(r.measure());
            m.snap();
            f(&mut m);
            match frames {
                Some(n) => (0..n).for_each(|_| {
                    m.animate(1.0 / 60.0);
                }),
                None => m.snap(),
            }
            shots.push((name, m));
        };
        let short = note(&r, "Го в кино вечером? 🍿");
        let long = note(&r, "Смотри, я посчитала билеты и отель на все даты, выходит дешевле, если поехать в среду, а вернуться уже в понедельник утром, как думаешь?");
        assert_eq!((short.lines, long.lines), (1, 2));
        assert!(long.body.ends_with('…') && r.fit(&long.body).1 == 2);
        assert_eq!(r.fit(&long.body).0, long.body, "обрезанный текст должен влезать в две строки");
        assert_eq!(r.fit("").1, 0);
        let hover = |m: &mut Model| {
            m.set_pointer(true, 0.0);
            m.tick(1.0);
        };
        add("1-clock", &|_| (), None);
        add("2-unread", &|m| m.set_unread(3), None);
        add("3-roll", &|m| m.set_clock(clock("14:40")), Some(9));
        add("4-hover", &hover, None);
        add("5-hover-unread", &|m| { m.set_unread(3); hover(m) }, None);
        add("6-note", &|m| m.push(short.clone(), 0.0), None);
        add("7-note-long", &|m| m.push(long.clone(), 0.0), None);
        add("8-note-mid1", &|m| m.push(short.clone(), 0.0), Some(5));
        add("9-note-mid2", &|m| m.push(short.clone(), 0.0), Some(11));

        let tuck = |m: &mut Model| m.set_tucked(true);
        let peek = |m: &mut Model| {
            m.set_tucked(true);
            m.set_pointer(true, 0.0);
        };
        add("a-tucked", &tuck, None);
        let metrics = || Metrics {
            cpu: 23.0,
            ram: 61.0,
            ram_used: 20_900_000_000,
            ram_total: 34_200_000_000,
            cache: 9_800_000_000,
            commit: 27_000_000_000,
            commit_limit: 39_500_000_000,
            processes: 248,
            uptime: 273_000,
            down: 3_400_000.0,
            up: 180_000.0,
            received: 48_000_000_000,
            sent: 2_100_000_000,
            detail: Some(Detail {
                gpu: Some(Gpu { load: 94.0, used: 3_100_000_000, total: 8_500_000_000, shared: false }),
                disk: 7.0,
                read: 12_600_000.0,
                write: 850_000.0,
                free: 181_000_000_000,
                size: 511_000_000_000,
            }),
        };
        let server = |name: &str, ms: u32| Proxy {
            name: name.trim_start_matches(|c: char| !c.is_alphabetic()).into(),
            country: proxy::country(name),
            kind: "VLESS".into(),
            group: "PROXY".into(),
            mode: "rule".into(),
            delay: Delay::Ms(ms),
            tun: true,
            connections: 84,
            received: 6_200_000_000,
            sent: 410_000_000,
            others: vec![("YouTube".into(), "Амстердам 1".into()), ("Игры".into(), "Хельсинки 3".into())],
        };
        let gear = |m: &mut Model| {
            m.set_pointer(true, 0.0);
            m.tick(1.0);
            m.snap();
            m.click((CANVAS_W + HOVER_W) / 2.0 - BUTTON, TOP + BUTTON, 1.0);
        };
        let dense = |m: &mut Model| {
            m.set_parts(ALL_PARTS);
            m.set_metrics(metrics());
            m.set_proxy(Some(server("🇩🇪 Берлин 2", 42)));
        };
        add("e-dense", &dense, None);
        add("f-dense-unread", &|m| { dense(m); m.set_unread(12) }, None);
        add("g-metrics", &|m| { dense(m); hover(m) }, None);
        add("h-metrics-unread", &|m| { dense(m); m.set_unread(3); hover(m) }, None);
        add("i-settings", &|m| { dense(m); gear(m); m.hit = Some(Hit::Toggle(2)) }, None);
        add("j-settings-mid1", &|m| { dense(m); gear(m) }, Some(8));
        add("k-settings-mid2", &|m| { dense(m); gear(m); m.snap(); m.set_parts(0b10110) }, Some(7));
        add("n-like-screenshot", &|m| {
            dense(m);
            m.set_clock(clock("0:53"));
            m.set_parts(ALL_PARTS & !(1 << NET));
            m.set_proxy(Some(server("Эстония", 44)));
        }, None);
        let features = |m: &mut Model| {
            dense(m);
            m.set_features(DEFAULT_FEATURES);
            gear(m);
            m.click((CANVAS_W - HOVER_W) / 2.0 + TABS.0 + TABS.1 + 20.0, TOP + BUTTON, 1.0);
        };
        add("o-features", &|m| { features(m); m.update = Update::Available("0.6.0".into()) }, None);
        // Две цветные плитки вместо иконок, у третьего ярлыка иконки нет.
        let docked = |m: &mut Model| {
            m.set_features(DEFAULT_FEATURES);
            m.add_shortcuts(["Brave", "Figma", "Код"].map(|n| format!(r"C:\x\{n}.lnk")).to_vec());
            let tile = |c: [u8; 4]| Some(c.repeat(60 * 60));
            m.set_icons(crate::dock::Icons { px: 60, images: vec![tile([40, 90, 250, 255]), tile([200, 90, 120, 255])] });
            dense(m);
            hover(m);
        };
        add("y-dock", &|m| { docked(m); m.hit = Some(Hit::Dock(1)); m.tick(1.0) }, None);
        add("z-dock-mid", &docked, Some(9));
        add("p-features-mid", &|m| { features(m); m.busy = [true, false, false, false]; m.recording = Some(1) }, Some(8));
        add("q-search-empty", &|m| m.set_search(true, 0.0), None);
        add("r-search-calc", &|m| { m.set_search(true, 0.0); m.insert("1299*12-10%", 0.0) }, None);
        add("s-search-url", &|m| { m.set_search(true, 0.0); m.insert("github.com/Ametas", 0.0) }, None);
        add("t-search-long", &|m| {
            m.set_search(true, 0.0);
            m.insert("как сделать динамический остров для винды на расте без электрона", 0.0);
        }, None);
        add("u-setup", &|m| {
            m.set_setup(Some(Setup { dir: r"C:\Users\Аня\AppData\Local\Programs\Ostrov".into(), error: None }));
        }, None);
        add("v-pin", &|m| m.push(Note::own(Icon::Pin, "Закреплено поверх окон", "Figma — Островок", Action::None), 0.0), None);
        add("w-update", &|m| m.push(Note::own(Icon::Update, "Вышла версия 0.6.0", "Нажми, чтобы обновить", Action::None), 0.0), None);
        add("x-warning", &|m| m.push(Note::own(Icon::Warning, "Alt + Пробел занят", "Закрой PowerToys", Action::None), 0.0), None);
        add("l-slow", &|m| { dense(m); m.set_proxy(Some(server("Токио", 612))); }, None);
        add("m-unknown", &|m| { dense(m); m.set_proxy(Some(server("Сервер", 240))); }, None);
        add("b-tucked-hover", &peek, None);
        add("c-tucked-unread", &|m| { m.set_unread(3); tuck(m) }, None);
        add("d-tucked-unread-hover", &|m| { m.set_unread(3); peek(m) }, None);

        let size = r.size();
        let save = |name: &str, px: &[u8], alpha: f32| {
            if let Ok(dir) = std::env::var("OSTROV_SHOTS") {
                let px: Vec<u8> = px.iter().map(|&b| (b as f32 * alpha) as u8).collect();
                std::fs::write(format!("{dir}/{name}.{}x{}.bgra", size.cx, size.cy), px).unwrap();
            }
        };
        for (name, m) in &shots {
            r.paint(m).unwrap();
            let px = r.pixels();
            let alpha = |x: f32, y: f32| px[((y * 2.0) as i32 * size.cx + (x * 2.0) as i32) as usize * 4 + 3];
            assert_eq!(alpha(1.0, 1.0), 0, "{name}: угол должен быть прозрачным");
            if m.tucked() {
                assert_eq!(alpha(CANVAS_W / 2.0, 1.0), 255, "{name}: полоска не видна");
                assert_eq!(alpha(CANVAS_W / 2.0, 16.0), 0, "{name}: торчит слишком сильно");
                save(name, px, m.alpha.x);
                continue;
            }
            assert_eq!(alpha(CANVAS_W / 2.0, TOP + 4.0), 255, "{name}: островок не нарисован");
            // Посреди перехода тексты полупрозрачны, яркими они обязаны быть только в конечных кадрах.
            let bright = if name.contains("mid") || name.contains("empty") { 40 } else { 200 };
            assert!(px.chunks(4).any(|p| p[0] > bright && p[1] > bright && p[2] > bright), "{name}: нет текста");
            if name.starts_with("n-") || name.starts_with("e-") || name.starts_with("f-") || name.starts_with("1-") {
                // Отступы от содержимого до краёв островка: считаем по яркости средних строк.
                let lit = |x: i32| (40..56).any(|y| px[((y * size.cx + x) * 4) as usize..][..3].iter().any(|&c| c > 70));
                let (l, r) = ((size.cx - (m.w.x * 2.0) as i32) / 2 + 6, (size.cx + (m.w.x * 2.0) as i32) / 2 - 6);
                let first = (l..r).find(|&x| lit(x)).unwrap() - l;
                let last = r - (l..r).rev().find(|&x| lit(x)).unwrap();
                println!("{name}: слева {first}, справа {last}");
                assert!((first - last).abs() <= 5, "{name}: содержимое не по центру");
            }
            save(name, px, 1.0);
        }
    }
}
