//! Состояние островка без единого вызова WinAPI: что показываем, какого размера и когда проснуться.

use crate::{
    anim::Spring,
    client::App,
    metrics::{self, Metrics},
    proxy::{Country, Delay, Proxy},
};
use std::collections::VecDeque;

pub const CANVAS_W: f32 = 410.0;
pub const CANVAS_H: f32 = 456.0;
pub const TOP: f32 = 8.0;
pub const NOTE_W: f32 = 372.0;
pub const HOVER_W: f32 = 330.0;
/// Высота часов и блока показателей в раскрытом виде.
pub const HEADER_H: f32 = 74.0;
pub const METRICS_H: f32 = 218.0;

const HOVER_DELAY: f64 = 0.18;
const NOTE_TIME: f64 = 5.5;
const NOTE_TIME_QUEUED: f64 = 2.0;
const QUEUE_MAX: usize = 5;
const HIDDEN_Y: f32 = -456.0;
const PILL_H: f32 = 32.0;
/// Сколько спрятанного островка торчит из-под края экрана: в покое и под курсором.
const PEEK: f32 = 4.0;
const PEEK_HOVER: f32 = 13.0;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum View {
    Clock = 0,
    Hover = 1,
    Note = 2,
    /// Спрятан за край экрана: содержимого нет, видна только полоска.
    Tucked = 3,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    OpenTelegram,
    OpenPrivacySettings,
    /// Настройки свёрнутого вида изменились, пора их сохранить.
    SaveParts,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub title: String,
    pub body: String,
    pub action: Action,
    pub app: App,
    /// Сколько строк занимает текст (0–2), считает рендер.
    pub lines: u8,
}

#[derive(Clone, Default, PartialEq, Debug)]
pub struct Clock {
    pub time: String,
    pub weekday: String,
    pub date: String,
}

/// То, что видно в свёрнутом островке. Не изменилось — не перерисовываем.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct Compact {
    pub country: Option<Country>,
    pub delay: Option<Delay>,
    pub cpu: u32,
    pub ram: u32,
    pub down: String,
    pub up: String,
}

/// Части свёрнутого островка, которые можно включать и выключать. Время видно всегда.
pub const PARTS: [&str; 5] =
    ["Загрузка ЦП", "Память", "Скорость сети", "Прокси: флаг и задержка", "Новые сообщения"];
pub const CPU: usize = 0;
pub const RAM: usize = 1;
pub const NET: usize = 2;
pub const PROXY: usize = 3;
pub const CHAT: usize = 4;
pub const ALL_PARTS: u32 = 0b11111;
pub const PILL_PAD: f32 = 14.0;
/// Одинаковый просвет между частями свёрнутого вида.
pub const GAP: f32 = 11.0;
/// Место под столбик, флаг и значок Telegram вместе с отступом до числа.
pub const GAUGE_W: f32 = 8.0;
pub const FLAG_W: f32 = 20.0;
pub const CHAT_W: f32 = 23.0;

/// Ширина текста в свёрнутом виде. `true` — мелкий шрифт скорости сети.
pub type Measure = Box<dyn Fn(&str, bool) -> f32>;

/// Раскладка страницы настроек, отсчёт от верха островка.
pub const PREVIEW_Y: f32 = 72.0;
pub const TOGGLES_Y: f32 = 102.0;
pub const TOGGLE_H: f32 = 34.0;
const SETTINGS_H: f32 = TOGGLES_Y + TOGGLE_H * PARTS.len() as f32 + 12.0;
/// Центры круглых кнопок от краёв островка.
pub const BUTTON: f32 = 28.0;
const BUTTON_HIT: f32 = 20.0;

/// На что наведён курсор в раскрытом виде.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    Gear,
    Back,
    Toggle(usize),
    Chat,
}

pub struct Model {
    /// Клиент, который откроет клик.
    pub app: App,
    pub clock: Clock,
    pub prev_time: String,
    pub roll: Spring,
    pub unread: usize,
    /// Последнее ненулевое число, чтобы оно не превращалось в 0, пока значок исчезает.
    pub shown_unread: usize,
    pub badge: Spring,
    pub note: Option<Note>,
    pub w: Spring,
    pub h: Spring,
    pub y: Spring,
    pub views: [Spring; 3],
    pub icon: Spring,
    /// Прозрачность всего окна.
    pub alpha: Spring,
    /// Подсветка спрятанного островка.
    pub glow: Spring,
    pub metrics: Option<Metrics>,
    pub compact: Compact,
    pub proxy: Option<Proxy>,
    /// Включённые части свёрнутого вида, битовая маска.
    enabled: u32,
    /// Насколько каждая часть видна в свёрнутом виде.
    pub parts: [Spring; 5],
    /// Ширина содержимого каждой части и времени, без просветов.
    pub sizes: [Spring; 5],
    pub time_w: Spring,
    measure: Measure,
    /// Положение тогглеров.
    pub toggles: [Spring; 5],
    settings: bool,
    /// 0 — главная страница, 1 — настройки.
    pub page: Spring,
    pub hit: Option<Hit>,
    /// Полоски загрузки: ЦП, память, ГП, диск.
    pub bars: [Spring; 4],
    queue: VecDeque<Note>,
    note_shown: f64,
    /// Уведомление на экране; `note` живёт дольше, чтобы успеть красиво исчезнуть.
    note_live: bool,
    pointer: bool,
    hover_at: Option<f64>,
    hover: bool,
    pub hidden: bool,
    tucked: bool,
}

pub fn count(unread: usize) -> String {
    if unread > 99 { "99+".into() } else { unread.to_string() }
}

impl Model {
    pub fn new(clock: Clock) -> Self {
        let presence = |x| Spring::new(x, 0.34, 1.0, 0.004);
        let mut m = Self {
            app: App::default(),
            prev_time: clock.time.clone(),
            clock,
            roll: Spring::new(1.0, 0.5, 0.8, 0.004),
            unread: 0,
            shown_unread: 0,
            badge: Spring::new(0.0, 0.4, 0.75, 0.004),
            note: None,
            w: Spring::new(32.0, 0.46, 0.72, 0.1),
            h: Spring::new(32.0, 0.42, 0.76, 0.1),
            y: Spring::new(-50.0, 0.44, 0.58, 0.1),
            views: [presence(0.0), presence(0.0), presence(0.0)],
            icon: Spring::new(1.0, 0.45, 0.55, 0.004),
            alpha: Spring::new(1.0, 0.3, 1.0, 0.004),
            glow: Spring::new(0.0, 0.3, 1.0, 0.004),
            metrics: None,
            compact: Compact::default(),
            proxy: None,
            enabled: 1 << CHAT,
            parts: [Spring::new(0.0, 0.4, 1.0, 0.004); 5],
            sizes: [Spring::new(0.0, 0.3, 1.0, 0.05); 5],
            time_w: Spring::new(0.0, 0.3, 1.0, 0.05),
            measure: Box::new(|s, small| s.chars().count() as f32 * if small { 5.5 } else { 7.0 }),
            toggles: [Spring::new(0.0, 0.32, 0.72, 0.004); 5],
            settings: false,
            page: Spring::new(0.0, 0.42, 0.9, 0.002),
            hit: None,
            bars: [Spring::new(0.0, 0.5, 1.0, 0.1); 4],
            queue: VecDeque::new(),
            note_shown: 0.0,
            note_live: false,
            pointer: false,
            hover_at: None,
            hover: false,
            hidden: false,
            tucked: false,
        };
        m.resize();
        m.retarget();
        m
    }

    pub fn view(&self) -> View {
        if self.tucked {
            View::Tucked
        } else if self.note_live {
            View::Note
        } else if self.hover {
            View::Hover
        } else {
            View::Clock
        }
    }

    pub fn set_clock(&mut self, clock: Clock) {
        if clock == self.clock {
            return;
        }
        if clock.time != self.clock.time {
            self.prev_time = std::mem::take(&mut self.clock.time);
            self.roll.x = 0.0;
            self.roll.v = 0.0;
        }
        self.clock = clock;
        self.resize();
        self.retarget();
    }

    pub fn set_measure(&mut self, measure: Measure) {
        self.measure = measure;
        self.resize();
        self.retarget();
    }

    /// Пересчитывает ширину частей по настоящему тексту.
    fn resize(&mut self) {
        let text = |s: &str| (self.measure)(s, false);
        let widths = [
            GAUGE_W + text(&format!("{}%", self.compact.cpu)),
            GAUGE_W + text(&format!("{}%", self.compact.ram)),
            // Скорость меняется каждую секунду: место постоянное, числа прижаты вправо.
            (self.measure)("↓ 888М", true),
            FLAG_W + text(&self.compact.delay.unwrap_or(Delay::Unknown).short()),
            CHAT_W + text(&count(self.shown_unread.max(1))),
        ];
        let time = text(&self.clock.time);
        for (size, width) in self.sizes.iter_mut().zip(widths).chain([(&mut self.time_w, time)]) {
            // Первую ширину берём сразу: расти ей не от чего.
            if size.target == 0.0 {
                size.x = width;
            }
            size.target = width;
        }
    }

    pub fn set_parts(&mut self, enabled: u32) {
        self.enabled = enabled & ALL_PARTS;
        self.retarget();
    }

    pub fn parts_enabled(&self) -> u32 {
        self.enabled
    }

    fn on(&self, part: usize) -> bool {
        self.enabled & 1 << part != 0
    }

    /// Нужны ли сейчас показатели: `Some(true)` — вместе с диском и видеокартой.
    pub fn wants_metrics(&self) -> Option<bool> {
        match self.view() {
            _ if self.hidden => None,
            View::Hover => Some(true),
            View::Clock if self.on(CPU) || self.on(RAM) || self.on(NET) => Some(false),
            _ => None,
        }
    }

    /// Насколько подробно следить за прокси, см. `proxy::Watcher`.
    pub fn wants_proxy(&self) -> u8 {
        match self.view() {
            _ if self.hidden => 0,
            View::Hover => 2,
            View::Clock if self.on(PROXY) => 1,
            _ => 0,
        }
    }

    /// Возвращает `true`, если картинка изменилась.
    pub fn set_proxy(&mut self, proxy: Option<Proxy>) -> bool {
        let (country, delay) = (proxy.as_ref().and_then(|p| p.country), proxy.as_ref().map(|p| p.delay));
        let changed = self.view() == View::Hover || (country, delay) != (self.compact.country, self.compact.delay);
        if proxy.is_some() {
            // Когда mihomo пропал, блок ещё исчезает: прежние данные нужны до конца анимации.
            (self.compact.country, self.compact.delay) = (country, delay);
        } else {
            self.compact.delay = None;
        }
        self.proxy = proxy;
        self.resize();
        self.retarget();
        changed
    }

    /// Строки под названием сервера в раскрытом виде.
    fn proxy_h(&self) -> f32 {
        self.proxy.as_ref().map_or(0.0, |p| 26.0 + 15.0 * (2 + p.others.len()) as f32)
    }

    /// Ширина свёрнутого островка при текущем положении частей.
    pub fn pill_w(&self) -> f32 {
        let parts = self.parts.iter().zip(&self.sizes).map(|(p, s)| p.x * (s.x + GAP));
        PILL_PAD * 2.0 + self.time_w.x + parts.sum::<f32>()
    }

    fn hit_test(&self, x: f32, y: f32) -> Option<Hit> {
        if self.view() != View::Hover {
            return None;
        }
        let (x, y) = (x - (CANVAS_W - HOVER_W) / 2.0, y - TOP);
        let near = |cx: f32| (x - cx).abs() < BUTTON_HIT && (y - BUTTON).abs() < BUTTON_HIT;
        if self.settings {
            if near(BUTTON) {
                return Some(Hit::Back);
            }
            let row = (y - TOGGLES_Y) / TOGGLE_H;
            return (row >= 0.0 && (row as usize) < PARTS.len()).then_some(Hit::Toggle(row as usize));
        }
        if near(HOVER_W - BUTTON) {
            return Some(Hit::Gear);
        }
        (self.unread > 0 && y > self.h.target - 42.0 && y < self.h.target).then_some(Hit::Chat)
    }

    /// Курсор сдвинулся. `true` — подсветка изменилась, нужен новый кадр.
    pub fn point(&mut self, x: f32, y: f32) -> bool {
        let hit = self.hit_test(x, y);
        std::mem::replace(&mut self.hit, hit) != hit
    }

    /// Возвращает `true`, если картинка изменилась.
    pub fn set_metrics(&mut self, m: Metrics) -> bool {
        let compact = Compact {
            country: self.compact.country,
            delay: self.compact.delay,
            cpu: m.cpu.round() as u32,
            ram: m.ram.round() as u32,
            down: metrics::tiny(m.down),
            up: metrics::tiny(m.up),
        };
        let d = m.detail.as_ref();
        let loads = [m.cpu, m.ram, d.and_then(|d| d.gpu).map_or(0.0, |g| g.load), d.map_or(0.0, |d| d.disk)];
        let open = self.view() == View::Hover;
        for (bar, load) in self.bars.iter_mut().zip(loads) {
            bar.target = load;
            // В свёрнутом виде полосок не видно: незачем ради них крутить кадры каждую секунду.
            if !open {
                bar.snap();
            }
        }
        let changed = open || compact != self.compact;
        self.compact = compact;
        self.metrics = Some(m);
        self.resize();
        self.retarget();
        changed
    }

    pub fn set_unread(&mut self, n: usize) {
        self.unread = n;
        if n > 0 {
            self.shown_unread = n;
        }
        self.resize();
        self.retarget();
    }

    pub fn push(&mut self, note: Note, now: f64) {
        // Поверх полноэкранного приложения и из спрятанного островка не лезем: останется только счётчик.
        if self.hidden || self.tucked {
            return;
        }
        if self.queue.len() == QUEUE_MAX {
            self.queue.pop_front();
        }
        self.queue.push_back(note);
        self.tick(now);
    }

    pub fn set_pointer(&mut self, inside: bool, now: f64) {
        if inside == self.pointer {
            return;
        }
        self.pointer = inside;
        // Полоска отзывается сразу: случайно задеть её не страшно.
        self.hover = inside && self.tucked;
        self.hover_at = (inside && !self.tucked).then_some(now + HOVER_DELAY);
        if !inside {
            // Увёл курсор: оставляем уведомление хотя бы на секунду, а не гасим сразу.
            if self.note_live {
                self.note_shown = self.note_shown.max(now - NOTE_TIME + 1.0);
            }
        }
        self.tick(now);
    }

    pub fn set_hidden(&mut self, hidden: bool) {
        self.hidden = hidden;
        if hidden {
            self.queue.clear();
            self.note_live = false;
        }
        self.retarget();
    }

    pub fn tucked(&self) -> bool {
        self.tucked
    }

    /// Прячет островок за верхний край экрана или возвращает обратно.
    pub fn set_tucked(&mut self, tucked: bool) {
        self.tucked = tucked;
        self.queue.clear();
        self.note_live = false;
        // Островок уезжает из-под курсора, поэтому наведение отсчитываем заново.
        self.pointer = false;
        self.hover = false;
        self.hover_at = None;
        self.retarget();
    }

    /// Курсор считался над спрятанным островком, но на деле он уже ниже полоски.
    /// `y` — расстояние от верха окна. Сравниваем с целью, а не с текущим положением,
    /// иначе отскок пружины сам сбрасывал бы наведение.
    pub fn slipped_away(&self, y: f32) -> bool {
        self.tucked && self.pointer && y >= PEEK_HOVER
    }

    pub fn click(&mut self, x: f32, y: f32, now: f64) -> Option<Action> {
        if self.tucked {
            self.set_tucked(false);
            return None;
        }
        if self.note_live {
            let action = self.note.as_ref().map(|n| n.action);
            self.note_live = false;
            // Курсор ещё над островком, но раскрывать часы сразу после клика ни к чему.
            self.hover = false;
            self.hover_at = None;
            self.tick(now);
            return action;
        }
        if self.view() == View::Hover {
            let hit = self.hit_test(x, y)?;
            match hit {
                Hit::Gear => self.settings = true,
                Hit::Back => self.settings = false,
                Hit::Toggle(i) => self.enabled ^= 1 << i,
                Hit::Chat => return Some(Action::OpenTelegram),
            }
            self.retarget();
            self.point(x, y);
            return matches!(hit, Hit::Toggle(_)).then_some(Action::SaveParts);
        }
        (self.unread > 0).then_some(Action::OpenTelegram)
    }

    fn note_deadline(&self) -> Option<f64> {
        if !self.note_live {
            return None;
        }
        if !self.queue.is_empty() {
            return Some(self.note_shown + NOTE_TIME_QUEUED);
        }
        // Пока курсор сверху, уведомление не пропадает.
        (!self.pointer).then_some(self.note_shown + NOTE_TIME)
    }

    pub fn tick(&mut self, now: f64) {
        if self.hover_at.is_some_and(|t| now >= t) {
            self.hover_at = None;
            self.hover = true;
            self.settings = false;
            self.page.target = 0.0;
            self.page.snap();
        }
        if self.note_deadline().is_some_and(|t| now >= t) {
            self.note_live = false;
        }
        if !self.note_live {
            if let Some(next) = self.queue.pop_front() {
                if next.app.client.is_some() {
                    self.app = next.app.clone();
                }
                self.note = Some(next);
                self.note_shown = now;
                self.note_live = true;
                self.views[View::Note as usize].x = 0.0;
                self.icon.x = 0.4;
                self.icon.v = 0.0;
                self.w.v += 260.0;
            }
        }
        self.retarget();
    }

    /// Когда проснуться, даже если ничего не произойдёт (кроме смены минуты).
    pub fn deadline(&self) -> Option<f64> {
        match (self.hover_at, self.note_deadline()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn retarget(&mut self) {
        let unread = self.unread > 0;
        let preview = self.view() == View::Hover && self.settings;
        let shown = [
            self.metrics.is_some(),
            self.metrics.is_some(),
            self.metrics.is_some(),
            self.proxy.is_some(),
            // В предпросмотре счётчик виден и без новых сообщений, иначе тогглер будто не работает.
            unread || preview,
        ];
        let mut pill = PILL_PAD * 2.0 + self.time_w.target;
        for i in 0..PARTS.len() {
            let on = self.on(i);
            self.toggles[i].target = on as u8 as f32;
            self.parts[i].target = (on && shown[i]) as u8 as f32;
            pill += (self.sizes[i].target + GAP) * self.parts[i].target;
        }
        self.page.target = self.settings as u8 as f32;
        let (w, h) = match self.view() {
            View::Clock => (pill, PILL_H),
            View::Tucked => (if self.hover { 112.0 } else { 88.0 }, PILL_H),
            View::Hover if self.settings => (HOVER_W, SETTINGS_H),
            View::Hover => {
                (HOVER_W, HEADER_H + METRICS_H + self.proxy_h() + if unread { 34.0 } else { 0.0 })
            }
            View::Note => {
                let lines = self.note.as_ref().map_or(1, |n| n.lines);
                (NOTE_W, [60.0, 70.0, 88.0][lines.min(2) as usize])
            }
        };
        self.w.target = w;
        self.h.target = h;
        self.badge.target = unread as u8 as f32;
        let peek = |visible: f32| visible - TOP - PILL_H;
        (self.y.target, self.alpha.target, self.glow.target) = match (self.tucked, self.hover) {
            (false, _) => (0.0, 1.0, 0.0),
            (true, false) if unread => (peek(PEEK), 0.75, 0.85),
            (true, false) => (peek(PEEK), 0.5, 0.4),
            (true, true) => (peek(PEEK_HOVER), 0.95, 1.0),
        };
        if self.hidden {
            self.y.target = HIDDEN_Y;
        }
        self.roll.target = 1.0;
        self.icon.target = 1.0;
        let view = self.view() as usize;
        for (i, s) in self.views.iter_mut().enumerate() {
            s.target = (i == view) as u8 as f32;
        }
    }

    fn springs(&mut self) -> impl Iterator<Item = &mut Spring> {
        [&mut self.w, &mut self.h, &mut self.y, &mut self.roll, &mut self.badge, &mut self.icon]
            .into_iter()
            .chain([&mut self.alpha, &mut self.glow, &mut self.page])
            .chain(self.bars.iter_mut())
            .chain(self.parts.iter_mut())
            .chain(self.toggles.iter_mut())
            .chain(self.sizes.iter_mut())
            .chain([&mut self.time_w])
            .chain(self.views.iter_mut())
    }

    /// Двигает анимации. `false` — всё встало, кадры больше не нужны.
    pub fn animate(&mut self, dt: f32) -> bool {
        let mut moving = false;
        for s in self.springs() {
            s.step(dt);
            moving |= !s.settled();
        }
        moving
    }

    pub fn snap(&mut self) {
        self.springs().for_each(Spring::snap);
    }

    pub fn moving(&mut self) -> bool {
        self.springs().any(|s| s.x != s.target || s.v != 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock(t: &str) -> Clock {
        Clock { time: t.into(), ..Default::default() }
    }
    fn note(t: &str) -> Note {
        Note { title: t.into(), body: "текст".into(), action: Action::OpenTelegram, app: App::default(), lines: 1 }
    }
    fn title(m: &Model) -> &str {
        &m.note.as_ref().unwrap().title
    }

    #[test]
    fn animations_settle_and_stay_on_canvas() {
        let mut m = Model::new(clock("10:00"));
        for (i, dt) in [1.0 / 240.0, 1.0 / 60.0, 1.0 / 20.0].into_iter().enumerate() {
            m.set_unread(1);
            m.push(note("a"), i as f64 * 100.0);
            for phase in 0..2 {
                let mut t = 0.0;
                while m.animate(dt) {
                    t += dt;
                    assert!(t < 3.0, "анимация не останавливается");
                    assert!(m.w.x > 0.0 && m.w.x < CANVAS_W - 4.0, "w={}", m.w.x);
                    assert!(m.h.x > 0.0 && m.h.x + TOP < CANVAS_H, "h={}", m.h.x);
                }
                assert!(!m.moving());
                if phase == 0 {
                    m.tick(i as f64 * 100.0 + 50.0);
                }
            }
            assert_eq!(m.view(), View::Clock);
        }
    }

    #[test]
    fn note_expires_and_queue_advances() {
        let mut m = Model::new(clock("10:00"));
        m.push(note("a"), 0.0);
        m.push(note("b"), 0.5);
        assert_eq!(title(&m), "a");
        assert_eq!(m.deadline(), Some(NOTE_TIME_QUEUED));
        m.tick(2.0);
        assert_eq!(title(&m), "b");
        m.tick(7.4);
        assert_eq!(m.view(), View::Note);
        m.tick(7.5);
        assert_eq!(m.view(), View::Clock);
        assert_eq!(m.deadline(), None);
    }

    #[test]
    fn pointer_holds_note() {
        let mut m = Model::new(clock("10:00"));
        m.push(note("a"), 0.0);
        m.set_pointer(true, 1.0);
        m.tick(60.0);
        assert_eq!(m.view(), View::Note);
        assert_eq!(m.deadline(), None);
        m.set_pointer(false, 60.0);
        assert_eq!(m.view(), View::Note);
        m.tick(61.1);
        assert_eq!(m.view(), View::Clock);
    }

    #[test]
    fn hover_needs_delay() {
        let mut m = Model::new(clock("10:00"));
        m.set_pointer(true, 0.0);
        assert_eq!(m.view(), View::Clock);
        m.set_pointer(false, 0.05);
        m.tick(1.0);
        assert_eq!(m.view(), View::Clock);
        m.set_pointer(true, 2.0);
        m.tick(2.2);
        assert_eq!(m.view(), View::Hover);
    }

    #[test]
    fn metrics_only_when_visible_and_changed() {
        let mut m = Model::new(clock("10:00"));
        assert_eq!(m.wants_metrics(), None);
        m.set_parts(ALL_PARTS);
        assert_eq!((m.wants_metrics(), m.wants_proxy()), (Some(false), 1));
        let load = |cpu| Metrics { cpu, ..Default::default() };
        assert!(m.set_metrics(load(10.0)));
        assert!(!m.set_metrics(load(10.3)), "на экране те же 10%");
        assert!(m.set_metrics(load(11.0)));
        while m.animate(1.0 / 60.0) {}
        m.set_metrics(load(50.0));
        assert!(!m.moving(), "в свёрнутом виде обновление не запускает анимацию");

        m.set_unread(1);
        m.set_pointer(true, 0.0);
        m.tick(1.0);
        assert_eq!(m.wants_metrics(), Some(true));
        while m.animate(1.0 / 20.0) {
            assert!(m.h.x + TOP < CANVAS_H && m.w.x < CANVAS_W);
        }
        m.set_tucked(true);
        assert_eq!(m.wants_metrics(), None);
        m.set_tucked(false);
        m.set_hidden(true);
        assert_eq!(m.wants_metrics(), None);
    }

    fn proxy(others: usize) -> Proxy {
        Proxy {
            name: "Berlin".into(),
            country: Some(*b"DE"),
            kind: "VLESS".into(),
            group: "PROXY".into(),
            mode: "rule".into(),
            delay: Delay::Ms(42),
            tun: false,
            connections: 0,
            received: 0,
            sent: 0,
            others: vec![("a".into(), "b".into()); others],
        }
    }

    #[test]
    fn settings_page_and_toggles() {
        let left = (CANVAS_W - HOVER_W) / 2.0;
        let (gear, back) = ((left + HOVER_W - BUTTON, TOP + BUTTON), (left + BUTTON, TOP + BUTTON));
        let toggle = |i: usize| (left + 200.0, TOP + TOGGLES_Y + TOGGLE_H * (i as f32 + 0.5));
        let mut m = Model::new(clock("10:00"));
        m.set_parts(ALL_PARTS);
        m.set_metrics(Metrics::default());
        assert!(m.set_proxy(Some(proxy(3))));
        assert!(!m.set_proxy(Some(proxy(1))), "в свёрнутом виде других групп не видно");
        m.set_proxy(Some(proxy(3)));
        m.set_unread(5);
        m.set_pointer(true, 0.0);
        m.tick(1.0);
        while m.animate(1.0 / 20.0) {
            assert!(m.h.x + TOP < CANVAS_H, "самый высокий вид должен влезать: {}", m.h.x);
        }

        assert!(m.point(gear.0, gear.1));
        assert_eq!(m.click(left + 150.0, TOP + 150.0, 1.0), None, "клик по показателям ничего не открывает");
        assert_eq!(m.click(left + 60.0, TOP + m.h.x - 15.0, 1.0), Some(Action::OpenTelegram));
        assert_eq!(m.click(gear.0, gear.1, 1.0), None);
        while m.animate(1.0 / 60.0) {}
        assert_eq!((m.page.x, m.h.x), (1.0, SETTINGS_H));

        let full = m.pill_w();
        let (x, y) = toggle(PROXY);
        assert_eq!(m.click(x, y, 2.0), Some(Action::SaveParts));
        while m.animate(1.0 / 60.0) {}
        assert_eq!(m.parts_enabled(), ALL_PARTS & !(1 << PROXY));
        assert!((m.pill_w() - (full - m.sizes[PROXY].x - GAP)).abs() < 0.01);

        assert_eq!(m.click(back.0, back.1, 3.0), None);
        while m.animate(1.0 / 60.0) {}
        assert_eq!(m.page.x, 0.0);

        // Уводим курсор со страницы настроек: в следующий раз откроется главная.
        m.click(gear.0, gear.1, 3.0);
        m.set_pointer(false, 4.0);
        assert_eq!((m.view(), m.wants_proxy()), (View::Clock, 0));
        m.set_pointer(true, 5.0);
        m.tick(6.0);
        assert_eq!(m.page.target, 0.0);
    }

    /// Свободного места справа и слева поровну при любых числах.
    #[test]
    fn pill_hugs_content() {
        let mut m = Model::new(clock("0:53"));
        m.set_parts(1 << PROXY);
        for (ms, text) in [(7, "7"), (44, "44"), (1240, "1240")] {
            m.set_proxy(Some(Proxy { delay: Delay::Ms(ms), ..proxy(0) }));
            while m.animate(1.0 / 60.0) {}
            let content = 7.0 * 4.0 + GAP + FLAG_W + 7.0 * text.len() as f32;
            assert_eq!(m.w.x, content + PILL_PAD * 2.0);
            assert_eq!(m.w.x, m.pill_w());
        }
    }

    #[test]
    fn click_actions() {
        let mut m = Model::new(clock("10:00"));
        assert_eq!(m.click(205.0, 20.0, 0.0), None);
        m.set_unread(2);
        assert_eq!(m.click(205.0, 20.0, 0.0), Some(Action::OpenTelegram));
        m.push(Note { action: Action::OpenPrivacySettings, ..note("a") }, 0.0);
        assert_eq!(m.click(205.0, 20.0, 1.0), Some(Action::OpenPrivacySettings));
        assert_eq!(m.view(), View::Clock);
    }

    #[test]
    fn tuck_peek_and_return() {
        let mut m = Model::new(clock("10:00"));
        let settle = |m: &mut Model| while m.animate(1.0 / 60.0) {};
        let visible = |m: &Model| TOP + m.h.x + m.y.x;
        m.push(note("a"), 0.0);
        m.set_pointer(true, 0.1);
        m.set_tucked(true);
        settle(&mut m);
        // Курсор остался там же, но это не наведение на полоску.
        assert_eq!((m.view(), visible(&m)), (View::Tucked, PEEK));
        assert!(m.alpha.x < 0.6);

        m.push(note("b"), 1.0);
        m.tick(1.0);
        assert_eq!(m.view(), View::Tucked, "спрятанный островок не всплывает сам");

        m.set_pointer(true, 2.0);
        let mut peak = 0.0f32;
        while m.animate(1.0 / 60.0) {
            peak = peak.max(visible(&m));
        }
        assert_eq!(visible(&m), PEEK_HOVER);
        assert!(peak > PEEK_HOVER + 0.5, "должен быть отскок пружины, а не {peak}");
        assert!(!m.slipped_away(3.0) && m.slipped_away(20.0));
        m.set_pointer(false, 3.0);
        settle(&mut m);
        assert_eq!(visible(&m), PEEK);

        m.set_unread(2);
        assert_eq!(m.click(205.0, 20.0, 4.0), None, "клик возвращает островок, а не открывает Telegram");
        settle(&mut m);
        assert_eq!((m.view(), m.y.x, m.alpha.x, m.glow.x), (View::Clock, 0.0, 1.0, 0.0));
    }

    #[test]
    fn fullscreen_suppresses_notes() {
        let mut m = Model::new(clock("10:00"));
        m.set_hidden(true);
        m.push(note("a"), 0.0);
        m.set_hidden(false);
        m.tick(1.0);
        assert_eq!(m.view(), View::Clock);
    }
}
