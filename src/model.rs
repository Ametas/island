//! Состояние островка без единого вызова WinAPI: что показываем, какого размера и когда проснуться.

use crate::{
    anim::Spring,
    client::App,
    dock::Icons,
    keys::{Combo, DEFAULTS},
    metrics::{self, Metrics},
    proxy::{Country, Delay, Proxy},
    search::{Act, Key, Search},
};
use std::collections::VecDeque;

pub const CANVAS_W: f32 = 410.0;
pub const CANVAS_H: f32 = 510.0;
pub const TOP: f32 = 8.0;
pub const NOTE_W: f32 = 372.0;
pub const HOVER_W: f32 = 330.0;
/// Высота часов и блока показателей в раскрытом виде.
pub const HEADER_H: f32 = 74.0;
pub const METRICS_H: f32 = 218.0;

const HOVER_DELAY: f64 = 0.18;
const BLINK: f64 = 0.53;
/// Сколько островок, раскрытый поверх полноэкранной программы, ждёт курсор и сколько живёт без него.
const PEEK_WAIT: f64 = 3.0;
const PEEK_LEFT: f64 = 1.0;
pub const SEARCH_DROP: f32 = 0.3;
const NOTE_TIME: f64 = 5.5;
const NOTE_TIME_QUEUED: f64 = 2.0;
const QUEUE_MAX: usize = 5;
const HIDDEN_Y: f32 = -510.0;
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
    Search = 4,
    /// Установщик.
    Setup = 5,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Action {
    /// Просто закрыть уведомление.
    None,
    OpenTelegram,
    OpenPrivacySettings,
    /// Настройки свёрнутого вида изменились, пора их сохранить.
    SaveParts,
    /// Переключили функцию: сохранить и применить.
    SaveFeatures,
    CheckUpdate,
    InstallUpdate(String),
    Search(Act),
    /// Запустить ярлык с полоски.
    Launch(usize),
    AddShortcut,
    Install,
    PickFolder,
    Cancel,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Icon {
    #[default]
    Telegram,
    Pin,
    Update,
    Warning,
}

#[derive(Clone, Debug)]
pub struct Note {
    pub title: String,
    pub body: String,
    pub action: Action,
    pub app: App,
    pub icon: Icon,
    /// Сколько строк занимает текст (0–2), считает рендер.
    pub lines: u8,
}

impl Note {
    /// Сообщение от самого островка.
    pub fn own(icon: Icon, title: &str, body: &str, action: Action) -> Self {
        Self { title: title.into(), body: body.into(), action, app: App::default(), icon, lines: 1 }
    }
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

/// Функции на второй вкладке настроек.
/// Номер функции — это её бит в сохранённых настройках, поэтому новые добавляем в конец.
pub const FEATURES: [&str; 9] = [
    "Поиск",
    "Закрепить окно",
    "Не давать компьютеру уснуть",
    "Проверять обновления",
    "Терминал",
    "Полоска ярлыков",
    "Скриншот",
    "Открывать вместо «Ножниц»",
    "Полоска поверх игр и видео",
];
/// Порядок на экране.
pub const FEATURE_ROWS: [usize; 9] = [SEARCH, PIN, TERMINAL, SHOT, SNIPPING, DOCK, STRIP, AWAKE, UPDATES];
/// Функция → номер её сочетания клавиш.
pub fn key_of(feature: usize) -> Option<usize> {
    KEY_FEATURES.iter().position(|f| *f == feature)
}
/// Номер сочетания → функция.
pub const KEY_FEATURES: [usize; 4] = [SEARCH, PIN, TERMINAL, SHOT];
/// Поле с сочетанием: левый край и ширина.
pub const KEY_BOX: (f32, f32) = (128.0, 134.0);
pub const SEARCH: usize = 0;
pub const PIN: usize = 1;
pub const AWAKE: usize = 2;
pub const UPDATES: usize = 3;
pub const TERMINAL: usize = 4;
pub const DOCK: usize = 5;
pub const SHOT: usize = 6;
pub const SNIPPING: usize = 7;
/// В полноэкранной программе остаётся полоска у края, а не пустое место.
pub const STRIP: usize = 8;
pub const DEFAULT_FEATURES: u32 = 1 << SEARCH | 1 << PIN | 1 << UPDATES | 1 << TERMINAL | 1 << DOCK | 1 << SHOT | 1 << SNIPPING | 1 << STRIP;
pub const FEATURES_Y: f32 = 58.0;
pub const VERSION_Y: f32 = FEATURES_Y + TOGGLE_H * FEATURES.len() as f32 + 8.0;
pub const VERSION_BUTTON: (f32, f32) = (116.0, 30.0);
const FEATURES_H: f32 = VERSION_Y + 46.0;
/// Вкладки настроек: левый край первой, шаг, ширина.
pub const TABS: (f32, f32, f32) = (56.0, 104.0, 100.0);

/// Строка поиска: высота поля и каждого варианта под ним.
pub const FIELD_H: f32 = 54.0;
pub const ITEM_H: f32 = 42.0;

/// Полоска ярлыков: просвет над ней, высота, шаг и сторона иконок. Последняя ячейка — «+».
pub const DOCK_GAP: f32 = 8.0;
pub const DOCK_H: f32 = 52.0;
pub const DOCK_CELL: f32 = 40.0;
pub const DOCK_ICON: f32 = 30.0;
pub const DOCK_MAX: usize = 7;

pub const SETUP_H: f32 = 146.0;
/// Кнопки установщика: что делает, левый край, ширина.
pub const SETUP_BUTTONS: [(Hit, &str, f32, f32); 3] = [
    (Hit::Install, "Установить", 20.0, 126.0),
    (Hit::Folder, "Другая папка", 154.0, 110.0),
    (Hit::Cancel, "Отмена", 272.0, 80.0),
];
pub const SETUP_BUTTON_Y: f32 = 94.0;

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
    Tab(u8),
    Feature(usize),
    /// Поле с сочетанием клавиш.
    Key(usize),
    Version,
    Item(usize),
    Dock(usize),
    DockAdd,
    Install,
    Folder,
    Cancel,
}

#[derive(Clone, PartialEq, Debug)]
pub enum Update {
    Idle,
    Checking,
    Latest,
    Available(String),
    Downloading,
    Failed(String),
}

pub struct Setup {
    pub dir: String,
    pub error: Option<String>,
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
    /// Насколько всё окно опущено от верха экрана: строка поиска открывается ниже.
    pub drop: Spring,
    /// Куда опускать поиск: доля `SEARCH_DROP` от высоты экрана.
    pub search_y: f32,
    pub views: [Spring; 6],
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
    /// Открытая страница: 0 — главная, 1 — свёрнутый вид, 2 — функции.
    settings: u8,
    pub page: Spring,
    pub hit: Option<Hit>,
    features: u32,
    pub feature_toggles: [Spring; 9],
    /// Горячие клавиши, которые занял кто-то другой.
    pub busy: [bool; 4],
    pub keys: [Combo; 4],
    /// Какое сочетание сейчас записываем.
    pub recording: Option<usize>,
    pub update: Update,
    /// Пути ярлыков и их иконки. Номер растёт с каждой заменой иконок.
    pub dock: Vec<String>,
    pub icons: Icons,
    pub icons_version: u32,
    /// Насколько полоска выехала.
    pub dock_shown: Spring,
    /// Увеличение ячейки под курсором.
    pub dock_zoom: [Spring; DOCK_MAX],
    pub search: Search,
    search_open: bool,
    pub caret: bool,
    blink_at: f64,
    pub setup: Option<Setup>,
    /// Картинка изменилась без анимации.
    pub redraw: bool,
    /// Полоски загрузки: ЦП, память, ГП, диск.
    pub bars: [Spring; 4],
    queue: VecDeque<Note>,
    note_shown: f64,
    /// Уведомление на экране; `note` живёт дольше, чтобы успеть красиво исчезнуть.
    note_live: bool,
    pointer: bool,
    hover_at: Option<f64>,
    hover: bool,
    /// Впереди полноэкранная программа.
    pub hidden: bool,
    /// До какого времени островок раскрыт поверх неё; под курсором время не идёт.
    peek: Option<f64>,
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
            drop: Spring::new(0.0, 0.5, 0.8, 0.1),
            search_y: 0.0,
            views: [presence(0.0); 6],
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
            settings: 0,
            page: Spring::new(0.0, 0.42, 0.9, 0.002),
            hit: None,
            features: 0,
            feature_toggles: [Spring::new(0.0, 0.32, 0.72, 0.004); 9],
            busy: [false; 4],
            keys: DEFAULTS,
            recording: None,
            update: Update::Idle,
            dock: Vec::new(),
            icons: Icons::default(),
            icons_version: 0,
            dock_shown: Spring::new(0.0, 0.42, 0.72, 0.004),
            dock_zoom: [Spring::new(0.0, 0.28, 0.6, 0.006); DOCK_MAX],
            search: Search::default(),
            search_open: false,
            caret: true,
            blink_at: 0.0,
            setup: None,
            redraw: false,
            bars: [Spring::new(0.0, 0.5, 1.0, 0.1); 4],
            queue: VecDeque::new(),
            note_shown: 0.0,
            note_live: false,
            pointer: false,
            hover_at: None,
            hover: false,
            hidden: false,
            peek: None,
            tucked: false,
        };
        m.resize();
        m.retarget();
        m
    }

    pub fn view(&self) -> View {
        if self.setup.is_some() {
            View::Setup
        } else if self.search_open {
            View::Search
        } else if self.tucked || (self.hidden && self.feature(STRIP) && self.peek.is_none()) {
            View::Tucked
        } else if self.note_live {
            View::Note
        } else if self.hover {
            View::Hover
        } else {
            View::Clock
        }
    }

    /// Поиск и установщик показываем даже поверх полноэкранного приложения: их открыл сам человек.
    fn asked(&self) -> bool {
        matches!(self.view(), View::Search | View::Setup)
    }

    pub fn concealed(&self) -> bool {
        self.hidden && !self.feature(STRIP) && !self.asked()
    }

    pub fn set_features(&mut self, features: u32) {
        self.features = features;
        self.retarget();
    }

    pub fn features(&self) -> u32 {
        self.features
    }

    pub fn feature(&self, i: usize) -> bool {
        self.features & 1 << i != 0
    }

    /// Записывает нажатое сочетание. `Err` — чем оно не подошло.
    pub fn record(&mut self, combo: Combo) -> Result<bool, String> {
        const ESCAPE: u16 = 0x1B;
        let Some(i) = self.recording.take() else { return Ok(false) };
        self.redraw = true;
        if combo == (Combo { mods: 0, key: ESCAPE }) || combo == self.keys[i] {
            return Ok(false);
        }
        if !combo.is_allowed() {
            return Err(format!("«{}» нужно самой Windows или для набора текста", combo.name()));
        }
        if let Some(n) = self.keys.iter().position(|k| *k == combo) {
            return Err(format!("«{}» уже занято: {}", combo.name(), FEATURES[KEY_FEATURES[n]].to_lowercase()));
        }
        self.keys[i] = combo;
        Ok(true)
    }

    pub fn drop_px(&self, dpi: u32) -> i32 {
        (self.drop.x * dpi as f32 / 96.0).round() as i32
    }

    /// Пилюля в координатах холста: левый край, верх, ширина, высота.
    pub fn pill(&self) -> (f32, f32, f32, f32) {
        ((CANVAS_W - self.w.x) / 2.0, TOP + self.y.x + self.drop.x, self.w.x, self.h.x)
    }

    pub fn set_icons(&mut self, icons: Icons) {
        self.icons = icons;
        self.icons_version += 1;
        self.redraw = true;
    }

    /// Добавляет ярлыки, пропуская повторы. `true` — полоска изменилась.
    pub fn add_shortcuts(&mut self, paths: Vec<String>) -> bool {
        let before = self.dock.len();
        for p in paths {
            let known = self.dock.iter().any(|d| d.eq_ignore_ascii_case(&p));
            if !known && !p.contains('|') && self.dock.len() < DOCK_MAX {
                self.dock.push(p);
            }
        }
        self.dock.len() != before
    }

    pub fn remove_shortcut(&mut self, i: usize) {
        if i < self.dock.len() {
            self.dock.remove(i);
            if i < self.icons.images.len() {
                self.icons.images.remove(i);
            }
            self.icons_version += 1;
            self.redraw = true;
        }
    }

    /// Ячейки полоски вместе с «+», если для него есть место.
    pub fn dock_cells(&self) -> usize {
        (self.dock.len() + 1).min(DOCK_MAX)
    }

    pub fn set_setup(&mut self, setup: Option<Setup>) {
        self.setup = setup;
        self.redraw = true;
        self.retarget();
    }

    pub fn search_open(&self) -> bool {
        self.search_open
    }

    pub fn set_search(&mut self, open: bool, now: f64) {
        if open && !self.search_open {
            self.search = Search::default();
            self.note_live = false;
        }
        self.search_open = open;
        // Окно уезжает из-под курсора, о чём мышь может и не сообщить.
        self.pointer = false;
        self.hover = false;
        self.hover_at = None;
        self.hit = None;
        self.typed(now);
    }

    pub fn insert(&mut self, s: &str, now: f64) {
        self.search.insert(s);
        self.typed(now);
    }

    pub fn key(&mut self, key: Key, now: f64) {
        self.search.key(key);
        self.typed(now);
    }

    /// После любого ввода каретка видна и начинает мигать заново.
    fn typed(&mut self, now: f64) {
        self.caret = true;
        self.blink_at = now + BLINK;
        self.redraw = true;
        self.tick(now);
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
            _ if self.concealed() => None,
            View::Hover => Some(true),
            View::Clock if self.on(CPU) || self.on(RAM) || self.on(NET) => Some(false),
            _ => None,
        }
    }

    /// Насколько подробно следить за прокси, см. `proxy::Watcher`.
    pub fn wants_proxy(&self) -> u8 {
        match self.view() {
            _ if self.concealed() => 0,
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
        let y = y - TOP;
        match self.view() {
            View::Hover => {}
            View::Search => {
                let row = (y - FIELD_H) / ITEM_H;
                return (row >= 0.0 && (row as usize) < self.search.items.len()).then_some(Hit::Item(row as usize));
            }
            View::Setup => {
                let x = x - (CANVAS_W - NOTE_W) / 2.0;
                let inside = (SETUP_BUTTON_Y..SETUP_BUTTON_Y + 34.0).contains(&y);
                let button = SETUP_BUTTONS.iter().find(|(_, _, left, w)| inside && (*left..left + w).contains(&x));
                return button.map(|b| b.0);
            }
            _ => return None,
        }
        let x = x - (CANVAS_W - HOVER_W) / 2.0;
        let near = |cx: f32| (x - cx).abs() < BUTTON_HIT && (y - BUTTON).abs() < BUTTON_HIT;
        if self.settings > 0 {
            if near(BUTTON) {
                return Some(Hit::Back);
            }
            if y < FEATURES_Y - 8.0 {
                let tab = (x - TABS.0) / TABS.1;
                return (0.0..2.0).contains(&tab).then_some(Hit::Tab(tab as u8 + 1));
            }
            if self.settings == 2 {
                let row = (y - FEATURES_Y) / TOGGLE_H;
                if let (true, Some(i)) = (row >= 0.0, FEATURE_ROWS.get(row as usize)) {
                    let on_key = (KEY_BOX.0..KEY_BOX.0 + KEY_BOX.1).contains(&x);
                    return Some(key_of(*i).filter(|_| on_key).map_or(Hit::Feature(*i), Hit::Key));
                }
                return (y > VERSION_Y && x > HOVER_W - VERSION_BUTTON.0 - 24.0).then_some(Hit::Version);
            }
            let row = (y - TOGGLES_Y) / TOGGLE_H;
            return (row >= 0.0 && (row as usize) < PARTS.len()).then_some(Hit::Toggle(row as usize));
        }
        if near(HOVER_W - BUTTON) {
            return Some(Hit::Gear);
        }
        if self.feature(DOCK) && y > self.h.target {
            let cells = self.dock_cells();
            let cell = (x - (HOVER_W - cells as f32 * DOCK_CELL) / 2.0) / DOCK_CELL;
            let inside = y > self.h.target + DOCK_GAP && cell >= 0.0 && (cell as usize) < cells;
            return inside.then_some(if (cell as usize) < self.dock.len() { Hit::Dock(cell as usize) } else { Hit::DockAdd });
        }
        (self.unread > 0 && y > self.h.target - 42.0 && y < self.h.target).then_some(Hit::Chat)
    }

    /// Курсор сдвинулся. `true` — подсветка изменилась, нужен новый кадр.
    pub fn point(&mut self, x: f32, y: f32) -> bool {
        let hit = self.hit_test(x, y);
        let changed = std::mem::replace(&mut self.hit, hit) != hit;
        if let (true, Some(Hit::Item(i))) = (changed, hit) {
            self.search.selected = i;
        }
        self.retarget();
        changed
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
        let strip = self.view() == View::Tucked;
        self.hover = inside && strip;
        self.hover_at = (inside && !strip).then_some(now + HOVER_DELAY);
        if !inside && self.peek.is_some() {
            self.peek = Some(now + PEEK_LEFT);
        }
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
        self.peek = None;
        // Островок уезжает или возвращается: раскрытым его никто не держит.
        self.pointer = false;
        self.hover = false;
        self.hover_at = None;
        if hidden {
            self.queue.clear();
            self.note_live = false;
        }
        self.retarget();
    }

    /// Видна только полоска у края.
    pub fn tucked(&self) -> bool {
        self.view() == View::Tucked
    }

    /// Средняя кнопка: прячет островок в полоску или достаёт из неё.
    pub fn toggle_tucked(&mut self, now: f64) {
        if self.tucked() {
            self.reveal(now);
        } else if self.peek.is_some() {
            self.set_hidden(true);
        } else {
            self.set_tucked(true);
        }
    }

    /// Достаёт островок из полоски. Поверх полноэкранной программы сразу раскрывает целиком.
    fn reveal(&mut self, now: f64) {
        self.set_tucked(false);
        if self.hidden {
            self.peek = Some(now + PEEK_WAIT);
            self.open_page(0);
            self.retarget();
        }
    }

    fn open_page(&mut self, page: u8) {
        self.hover = true;
        self.settings = page;
        self.page.target = page as f32;
        self.page.snap();
    }

    /// Прячет островок за верхний край экрана или возвращает обратно.
    pub fn set_tucked(&mut self, tucked: bool) {
        self.tucked = tucked;
        self.search_open = false;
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
        self.tucked() && self.pointer && y >= PEEK_HOVER
    }

    pub fn click(&mut self, x: f32, y: f32, now: f64) -> Option<Action> {
        if self.asked() {
            return match self.hit_test(x, y)? {
                Hit::Item(i) => self.search.items.get(i).map(|i| Action::Search(i.act.clone())),
                Hit::Install => Some(Action::Install),
                Hit::Folder => Some(Action::PickFolder),
                Hit::Cancel => Some(Action::Cancel),
                _ => None,
            };
        }
        if self.tucked() {
            self.reveal(now);
            return None;
        }
        if self.note_live {
            let action = self.note.as_ref().map(|n| n.action.clone());
            self.note_live = false;
            // Курсор ещё над островком, но раскрывать часы сразу после клика ни к чему.
            self.hover = false;
            self.hover_at = None;
            self.tick(now);
            return action;
        }
        if self.view() == View::Hover {
            // Любой щелчок прекращает запись сочетания.
            let recording = self.recording.take();
            self.redraw = true;
            let hit = self.hit_test(x, y)?;
            match hit {
                Hit::Gear => self.settings = 1,
                Hit::Back => self.settings = 0,
                Hit::Tab(i) => self.settings = i,
                Hit::Toggle(i) => self.enabled ^= 1 << i,
                Hit::Feature(i) => self.features ^= 1 << i,
                Hit::Key(i) => self.recording = Some(i).filter(|_| recording != Some(i)),
                Hit::Chat => return Some(Action::OpenTelegram),
                Hit::DockAdd => return Some(Action::AddShortcut),
                Hit::Dock(i) => {
                    // Запустили — островок больше не нужен, сворачиваемся сразу.
                    self.hover = false;
                    self.hit = None;
                    self.retarget();
                    return Some(Action::Launch(i));
                }
                Hit::Version => {
                    return match &self.update {
                        Update::Checking | Update::Downloading => None,
                        Update::Available(v) => Some(Action::InstallUpdate(v.clone())),
                        _ => Some(Action::CheckUpdate),
                    }
                }
                _ => return None,
            }
            self.retarget();
            self.point(x, y);
            return match hit {
                Hit::Toggle(_) => Some(Action::SaveParts),
                Hit::Feature(_) => Some(Action::SaveFeatures),
                _ => None,
            };
        }
        (self.unread > 0).then_some(Action::OpenTelegram)
    }

    fn peek_deadline(&self) -> Option<f64> {
        self.peek.filter(|_| !self.pointer && !self.asked())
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
            self.open_page(0);
        }
        if self.peek_deadline().is_some_and(|t| now >= t) {
            self.peek = None;
            self.hover = false;
            self.hover_at = None;
        }
        if self.note_deadline().is_some_and(|t| now >= t) {
            self.note_live = false;
        }
        if self.search_open && now >= self.blink_at {
            self.caret = !self.caret;
            self.blink_at = now + BLINK;
            self.redraw = true;
        }
        if !self.note_live && !self.asked() {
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
        let blink = self.search_open.then_some(self.blink_at);
        [self.hover_at, self.note_deadline(), self.peek_deadline(), blink].into_iter().flatten().reduce(f64::min)
    }

    fn retarget(&mut self) {
        if self.view() != View::Hover || self.settings != 2 {
            self.recording = None;
        }
        let unread = self.unread > 0;
        let preview = self.view() == View::Hover && self.settings > 0;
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
        for (i, t) in self.feature_toggles.iter_mut().enumerate() {
            t.target = (self.features >> i & 1) as f32;
        }
        self.page.target = self.settings as f32;
        let dock = self.view() == View::Hover && self.settings == 0 && self.feature(DOCK);
        self.dock_shown.target = dock as u8 as f32;
        for (i, z) in self.dock_zoom.iter_mut().enumerate() {
            let hot = match self.hit {
                Some(Hit::Dock(n)) => n == i,
                Some(Hit::DockAdd) => i == self.dock.len(),
                _ => false,
            };
            z.target = (dock && hot) as u8 as f32;
        }
        let (w, h) = match self.view() {
            View::Clock => (pill, PILL_H),
            View::Tucked => (if self.hover { 112.0 } else { 88.0 }, PILL_H),
            View::Hover if self.settings == 1 => (HOVER_W, SETTINGS_H),
            View::Hover if self.settings == 2 => (HOVER_W, FEATURES_H),
            View::Search => {
                let n = self.search.items.len();
                (NOTE_W, FIELD_H + ITEM_H * n as f32 + if n > 0 { 8.0 } else { 0.0 })
            }
            View::Setup => (NOTE_W, SETUP_H),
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
        self.drop.target = if self.view() == View::Search { self.search_y } else { 0.0 };
        let peek = |visible: f32| visible - TOP - PILL_H;
        (self.y.target, self.alpha.target, self.glow.target) = match (self.view() == View::Tucked, self.hover) {
            (false, _) => (0.0, 1.0, 0.0),
            (true, false) if unread => (peek(PEEK), 0.75, 0.85),
            (true, false) => (peek(PEEK), 0.5, 0.4),
            (true, true) => (peek(PEEK_HOVER), 0.95, 1.0),
        };
        if self.concealed() {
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
        [&mut self.w, &mut self.h, &mut self.y, &mut self.drop, &mut self.roll, &mut self.badge, &mut self.icon]
            .into_iter()
            .chain([&mut self.alpha, &mut self.glow, &mut self.page])
            .chain(self.bars.iter_mut())
            .chain(self.parts.iter_mut())
            .chain(self.toggles.iter_mut())
            .chain(self.feature_toggles.iter_mut())
            .chain(self.dock_zoom.iter_mut())
            .chain([&mut self.dock_shown])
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
        Note { title: t.into(), body: "текст".into(), action: Action::OpenTelegram, app: App::default(), icon: Icon::Telegram, lines: 1 }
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
    fn features_page() {
        let left = (CANVAS_W - HOVER_W) / 2.0;
        let mut m = Model::new(clock("10:00"));
        m.set_features(DEFAULT_FEATURES);
        m.set_pointer(true, 0.0);
        m.tick(1.0);
        m.click(left + HOVER_W - BUTTON, TOP + BUTTON, 1.0);
        m.click(left + TABS.0 + TABS.1 + 20.0, TOP + BUTTON, 1.0);
        assert_eq!((m.page.target, m.h.target), (2.0, FEATURES_H));
        let y = TOP + FEATURES_Y + TOGGLE_H * (FEATURE_ROWS.iter().position(|f| *f == AWAKE).unwrap() as f32 + 0.5);
        assert_eq!(m.click(left + 200.0, y, 1.0), Some(Action::SaveFeatures));
        assert!(m.feature(AWAKE) && m.feature(SEARCH));

        let version = (left + HOVER_W - 60.0, TOP + VERSION_Y + 15.0);
        assert_eq!(m.click(version.0, version.1, 1.0), Some(Action::CheckUpdate));
        m.update = Update::Checking;
        assert_eq!(m.click(version.0, version.1, 1.0), None);
        m.update = Update::Available("9.0.0".into());
        assert_eq!(m.click(version.0, version.1, 1.0), Some(Action::InstallUpdate("9.0.0".into())));
    }

    #[test]
    fn strip_over_fullscreen() {
        let mut m = Model::new(clock("10:00"));
        m.set_features(DEFAULT_FEATURES);
        m.set_hidden(true);
        assert_eq!((m.view(), m.concealed(), m.wants_metrics()), (View::Tucked, false, None));
        m.push(note("a"), 0.0);
        assert_eq!(m.view(), View::Tucked, "в игре сообщения не всплывают");

        m.set_pointer(true, 1.0);
        assert_eq!(m.click(205.0, 3.0, 1.0), None);
        assert_eq!((m.view(), m.wants_metrics()), (View::Hover, Some(true)), "щелчок раскрывает сразу целиком");
        m.tick(3.9);
        assert_eq!(m.view(), View::Hover);
        // Навёл курсор: ждём сколько угодно. Увёл: через секунду снова полоска.
        m.set_pointer(true, 3.9);
        m.tick(60.0);
        assert_eq!(m.view(), View::Hover);
        m.set_pointer(false, 60.0);
        assert!(m.deadline().is_some_and(|d| d <= 61.0));
        m.tick(61.0);
        assert_eq!(m.view(), View::Tucked);
        m.click(205.0, 3.0, 70.0);
        m.tick(73.1);
        assert_eq!(m.view(), View::Tucked, "раскрыл и не тронул — спрятался сам");

        m.toggle_tucked(80.0);
        assert_eq!(m.view(), View::Hover);
        m.toggle_tucked(81.0);
        assert_eq!(m.view(), View::Tucked);
        m.set_hidden(false);
        assert_eq!(m.view(), View::Clock, "программа закрылась — островок на месте");

        m.set_features(0);
        m.set_hidden(true);
        assert!(m.concealed(), "без полоски прячется полностью, как раньше");
    }

    #[test]
    fn recording_keys() {
        use crate::keys::{ALT, CTRL};
        let left = (CANVAS_W - HOVER_W) / 2.0;
        let mut m = Model::new(clock("10:00"));
        m.set_features(DEFAULT_FEATURES);
        m.set_pointer(true, 0.0);
        m.tick(1.0);
        m.click(left + HOVER_W - BUTTON, TOP + BUTTON, 1.0);
        m.click(left + TABS.0 + TABS.1 + 20.0, TOP + BUTTON, 1.0);
        let field = |row: f32| (left + KEY_BOX.0 + 20.0, TOP + FEATURES_Y + TOGGLE_H * (row + 0.5));
        let (x, y) = field(3.0);
        m.click(x, y, 1.0);
        assert_eq!(m.recording, Some(3), "четвёртая строка — скриншот");
        let combo = Combo { mods: ALT | CTRL, key: b'Q' as u16 };
        assert_eq!(m.record(combo), Ok(true));
        assert_eq!((m.keys[3], m.recording), (combo, None));
        m.click(x, y, 1.0);
        assert!(m.record(DEFAULTS[0]).unwrap_err().contains("поиск"));
        m.click(x, y, 1.0);
        assert!(m.record(Combo { mods: 0, key: b'Q' as u16 }).is_err());
        m.click(x, y, 1.0);
        assert_eq!(m.record(Combo { mods: 0, key: 0x1B }), Ok(false));
        assert_eq!(m.keys[3], combo);
        // Строка без сочетания переключается в любом месте.
        let (x, y) = field(5.0);
        assert_eq!(m.click(x, y, 1.0), Some(Action::SaveFeatures));
        let (x, y) = field(0.0);
        m.click(x, y, 1.0);
        m.set_pointer(false, 2.0);
        assert_eq!(m.recording, None, "островок свернулся — запись прекращена");
    }

    #[test]
    fn dock_shortcuts() {
        let mut m = Model::new(clock("10:00"));
        m.set_features(DEFAULT_FEATURES);
        m.set_unread(2);
        m.set_proxy(Some(proxy(3)));
        assert!(m.add_shortcuts(vec!["C:\\a.lnk".into(), "c:\\A.lnk".into(), "C:\\b.exe".into()]));
        assert_eq!(m.dock.len(), 2, "повтор пропущен");
        assert!(!m.add_shortcuts(vec!["C:\\b.exe".into(), "x|y".into()]));
        m.set_pointer(true, 0.0);
        m.tick(1.0);
        while m.animate(1.0 / 60.0) {
            assert!(TOP + m.h.x + (DOCK_GAP + DOCK_H) * m.dock_shown.x < CANVAS_H);
        }
        // Три ячейки по центру: два ярлыка и «+».
        let y = TOP + m.h.x + DOCK_GAP + DOCK_H / 2.0;
        let cell = |i: f32| CANVAS_W / 2.0 + (i - 1.0) * DOCK_CELL;
        assert_eq!(m.click(cell(2.0), y, 1.0), Some(Action::AddShortcut));
        assert_eq!(m.click(cell(4.0), y, 1.0), None);
        assert_eq!(m.click(cell(0.0), TOP + m.h.x + DOCK_GAP / 2.0, 1.0), None, "просвет ничего не нажимает");
        m.point(cell(1.0), y);
        assert_eq!((m.hit, m.dock_zoom[1].target), (Some(Hit::Dock(1)), 1.0));
        assert_eq!(m.click(cell(1.0), y, 1.0), Some(Action::Launch(1)));
        assert_eq!((m.view(), m.dock_shown.target), (View::Clock, 0.0));
        m.add_shortcuts((0..20).map(|i| format!("{i}")).collect());
        assert_eq!((m.dock.len(), m.dock_cells()), (DOCK_MAX, DOCK_MAX));
        m.remove_shortcut(0);
        assert_eq!(m.dock[0], "C:\\b.exe");
        m.remove_shortcut(99);
    }

    #[test]
    fn search_over_everything() {
        let mut m = Model::new(clock("10:00"));
        m.set_tucked(true);
        m.set_hidden(true);
        m.search_y = 300.0;
        m.set_search(true, 0.0);
        assert_eq!(m.drop.target, 300.0);
        assert_eq!((m.view(), m.concealed(), m.y.target), (View::Search, false, 0.0));
        assert_eq!(m.h.target, FIELD_H);
        m.insert("2+2", 0.1);
        assert_eq!(m.h.target, FIELD_H + 2.0 * ITEM_H + 8.0);
        assert!(m.caret && m.deadline().is_some_and(|d| d < 1.0), "каретка мигает");
        m.tick(0.7);
        assert!(!m.caret);
        let row = |i: usize| TOP + FIELD_H + ITEM_H * (i as f32 + 0.5);
        m.point(205.0, row(1));
        assert_eq!(m.search.selected, 1);
        assert_eq!(m.click(205.0, row(0), 0.8), Some(Action::Search(Act::Copy("4".into()))));
        m.set_search(false, 1.0);
        assert_eq!(m.drop.target, 0.0, "после поиска островок возвращается наверх");
        assert_eq!((m.view(), m.concealed(), m.deadline()), (View::Tucked, true, None));

        // Сообщение, пришедшее во время поиска, дождётся его конца.
        m.set_tucked(false);
        m.set_hidden(false);
        m.set_search(true, 2.0);
        m.push(note("a"), 2.1);
        assert_eq!(m.view(), View::Search);
        m.set_search(false, 3.0);
        assert_eq!(m.view(), View::Note);
    }

    #[test]
    fn setup_buttons() {
        let mut m = Model::new(clock("10:00"));
        m.set_setup(Some(Setup { dir: "C:\\x".into(), error: None }));
        let left = (CANVAS_W - NOTE_W) / 2.0;
        let clicks = SETUP_BUTTONS.map(|(_, _, x, w)| m.click(left + x + w / 2.0, TOP + SETUP_BUTTON_Y + 10.0, 0.0));
        assert_eq!(clicks, [Some(Action::Install), Some(Action::PickFolder), Some(Action::Cancel)]);
        assert_eq!(m.click(left + 20.0, TOP + 20.0, 0.0), None);
    }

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
