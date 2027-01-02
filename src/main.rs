#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg(not(windows))]
compile_error!("Островок собирается только под Windows, например: --target x86_64-pc-windows-gnu");

mod anim;
mod banners;
mod calc;
mod client;
mod dock;
mod hook;
mod install;
mod keys;
mod metrics;
mod model;
mod proxy;
mod render;
mod search;
mod shot;
mod telegram;
mod tools;
mod update;

use banners::Banners;
use metrics::Sampler;
use model::{Action, Clock, Icon, Model, Note, Setup, Update};
use render::Renderer;
use search::{Act, Key};
use std::{cell::RefCell, path::PathBuf, sync::mpsc, time::Instant};
use telegram::Event;
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Globalization::*,
        Graphics::{Dwm::DwmFlush, Gdi::*},
        System::{
            LibraryLoader::GetModuleHandleW,
            Registry::*,
            SystemInformation::GetLocalTime,
            Threading::{CreateMutexW, GetCurrentThreadId},
            WinRT::{RoInitialize, RO_INIT_SINGLETHREADED},
        },
        UI::{
            Controls::WM_MOUSELEAVE, HiDpi::*, Input::KeyboardAndMouse::*, Shell::{DragAcceptFiles, HDROP},
            WindowsAndMessaging::*,
        },
    },
    UI::Notifications::Management::UserNotificationListener,
};

pub const WM_WAKE: u32 = WM_APP + 1;
const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_NAME: PCWSTR = w!("Ostrov");
const OWN: &str = r"Software\Ostrov";
/// Первая проверка обновлений после запуска и дальнейшие, в секундах.
const UPDATE_FIRST: f64 = 60.0;
const UPDATE_EVERY: f64 = 24.0 * 3600.0;
/// Как часто обновляем показатели и как скоро делаем второй замер после паузы, в секундах.
const SAMPLE: f64 = 1.0;
const SAMPLE_FIRST: f64 = 0.25;

enum Input {
    /// Курсор внутри окна, координаты в пикселях.
    Pointer(i32, i32),
    Leave,
    Click(i32, i32),
    MiddleClick,
    Menu,
    Moved,
    Char(u16),
    Key(VIRTUAL_KEY),
    Hotkey(usize),
    /// Окно потеряло фокус.
    Blur,
    /// Сочетание, нажатое при записи.
    Recorded(u32),
    /// На островок перетащили файлы (HDROP).
    Drop(usize),
}

thread_local! {
    /// wndproc только складывает события сюда, а разбирает их главный цикл: никакой реентерабельности.
    static INPUT: RefCell<Vec<Input>> = const { RefCell::new(Vec::new()) };
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let at = || ((lp.0 & 0xffff) as i16 as i32, (lp.0 >> 16 & 0xffff) as i16 as i32);
    let push = |i| INPUT.with_borrow_mut(|q| q.push(i));
    match msg {
        WM_MOUSEMOVE => {
            let mut t = TRACKMOUSEEVENT {
                cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                dwFlags: TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = unsafe { TrackMouseEvent(&mut t) };
            let (x, y) = at();
            push(Input::Pointer(x, y));
        }
        WM_MOUSELEAVE => push(Input::Leave),
        WM_LBUTTONUP => {
            let (x, y) = at();
            push(Input::Click(x, y));
        }
        WM_MBUTTONUP => push(Input::MiddleClick),
        WM_RBUTTONUP => push(Input::Menu),
        WM_DISPLAYCHANGE | WM_DPICHANGED | WM_SETTINGCHANGE => push(Input::Moved),
        WM_CHAR => push(Input::Char(wp.0 as u16)),
        WM_KEYDOWN => push(Input::Key(VIRTUAL_KEY(wp.0 as u16))),
        // Alt+F4 закрывает строку поиска, а не весь островок.
        WM_SYSKEYDOWN if wp.0 == VK_F4.0 as usize => push(Input::Key(VK_ESCAPE)),
        // Отпущенный Alt иначе уводит фокус в несуществующее меню окна и съедает следующую букву.
        WM_SYSCOMMAND if wp.0 & 0xfff0 == SC_KEYMENU as usize => {}
        WM_DROPFILES => push(Input::Drop(wp.0)),
        hook::WM_RECORDED => push(Input::Recorded(wp.0 as u32)),
        WM_HOTKEY => push(Input::Hotkey(wp.0)),
        WM_ACTIVATE if wp.0 & 0xffff == 0 => push(Input::Blur),
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_DESTROY => unsafe { PostQuitMessage(0) },
        _ => return unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
    LRESULT(0)
}

fn read_clock() -> (Clock, f64) {
    unsafe {
        let t = GetLocalTime();
        let text = |f: &dyn Fn(&mut [u16]) -> i32| {
            let mut buf = [0u16; 80];
            let n = f(&mut buf).max(1) as usize - 1;
            String::from_utf16_lossy(&buf[..n])
        };
        let date = |fmt: PCWSTR| {
            let s = text(&|b| GetDateFormatEx(None, ENUM_DATE_FORMATS_FLAGS(0), Some(&t), fmt, Some(b), None));
            let mut c = s.chars();
            c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or(s)
        };
        let clock = Clock {
            time: text(&|b| GetTimeFormatEx(None, TIME_NOSECONDS | TIME_NOTIMEMARKER, Some(&t), None, Some(b))),
            weekday: date(w!("dddd")),
            date: date(w!("d MMMM")),
        };
        (clock, 60.02 - t.wSecond as f64 - t.wMilliseconds as f64 / 1000.0)
    }
}

/// Левый верхний угол окна и DPI основного монитора.
fn placement() -> (RECT, u32) {
    unsafe {
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(monitor, &mut mi);
        let (mut x, mut y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        (mi.rcWork, x)
    }
}

fn animations_enabled() -> bool {
    let mut on = BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&raw mut on).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    on.as_bool()
}

/// Число из настроек островка.
fn setting(name: &str, default: u32) -> u32 {
    banners::get(OWN, name).unwrap_or(default)
}

fn autostart() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, RRF_RT_REG_SZ, None, None, None).is_ok() }
}

fn set_autostart(on: bool) {
    unsafe {
        if !on {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME);
        } else if let Ok(exe) = std::env::current_exe() {
            let cmd: Vec<u16> = format!("\"{}\"\0", exe.display()).encode_utf16().collect();
            let bytes = (cmd.len() * 2) as u32;
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN_KEY, RUN_NAME, REG_SZ.0, Some(cmd.as_ptr().cast()), bytes);
        }
    }
}

/// Меню ярлыка на полоске.
fn shortcut_menu(hwnd: HWND, title: &str) -> Result<i32> {
    unsafe {
        let menu = CreatePopupMenu()?;
        // «&» в названии меню приняло бы за подчёркивание буквы.
        let remove = HSTRING::from(format!("Убрать «{}»", title.replace('&', "&&")));
        AppendMenuW(menu, MF_STRING, 1, w!("Открыть"))?;
        AppendMenuW(menu, MF_STRING, 2, &remove)?;
        show_menu(hwnd, menu)
    }
}

fn menu(hwnd: HWND) -> Result<i32> {
    unsafe {
        let menu = CreatePopupMenu()?;
        let check = |on| if on { MF_CHECKED } else { MF_UNCHECKED };
        AppendMenuW(menu, MF_STRING, 1, w!("Тестовое уведомление"))?;
        AppendMenuW(menu, MF_STRING | check(Banners::default().hidden()), 4, w!("Скрывать баннеры Telegram в Windows"))?;
        AppendMenuW(menu, MF_STRING | check(autostart()), 2, w!("Запускать вместе с Windows"))?;
        if !install::is_installed() {
            AppendMenuW(menu, MF_STRING, 5, w!("Установить в папку…"))?;
        }
        AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
        AppendMenuW(menu, MF_STRING, 3, w!("Выход"))?;
        show_menu(hwnd, menu)
    }
}

fn show_menu(hwnd: HWND, menu: HMENU) -> Result<i32> {
    unsafe {
        let mut p = POINT::default();
        GetCursorPos(&mut p)?;
        // Иначе меню не закроется по клику мимо него.
        let _ = SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, None, hwnd, None);
        DestroyMenu(menu)?;
        Ok(id.0)
    }
}

/// Новому процессу Windows рисует курсор с колёсиком, пока он не спросит первое сообщение.
/// Служебным процессам это ни к чему: спрашиваем сразу.
fn quiet_start() {
    unsafe {
        let mut msg = MSG::default();
        let _ = PeekMessageW(&mut msg, None, 0, 0, PM_NOREMOVE);
        if PostThreadMessageW(GetCurrentThreadId(), WM_NULL, WPARAM(0), LPARAM(0)).is_ok() {
            let _ = GetMessageW(&mut msg, None, 0, 0);
        }
    }
}

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if !args.is_empty() {
        quiet_start();
    }
    if shot::child(&args) || update::child(&args) || dock::child(&args) {
        return Ok(());
    }
    if args == ["--uninstall"] {
        install::uninstall();
        return Ok(());
    }
    // ostrov-setup.exe — тот же файл под другим именем.
    let name = std::env::current_exe().ok().and_then(|e| Some(e.file_stem()?.to_string_lossy().to_lowercase()));
    let setup = args == ["--install"] || name.is_some_and(|n| n.contains("setup"));
    unsafe {
        let _mutex;
        if !setup {
            update::finish(&args);
            _mutex = CreateMutexW(None, false, w!("Local\\OstrovSingleInstance"))?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                return Ok(());
            }
            install::refresh_version();
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = RoInitialize(RO_INIT_SINGLETHREADED);

        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: if setup { w!("OstrovSetup") } else { w!("OstrovWindow") },
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_NOACTIVATE,
            class.lpszClassName,
            w!("Островок"),
            WS_POPUP,
            0,
            0,
            1,
            1,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        let (tx, rx) = mpsc::channel();
        if setup {
            return Island::new(hwnd, tx, None)?.run(rx);
        }
        // Запрос доступа обязан идти из UI-потока; результат увидит фоновый поток.
        let _request = UserNotificationListener::Current().and_then(|l| l.RequestAccessAsync());
        let proxy_tx = tx.clone();
        let watcher = proxy::spawn(hwnd, move |p| proxy_tx.send(Event::Proxy(p)).is_ok());
        telegram::spawn(hwnd, tx.clone());
        Island::new(hwnd, tx, Some(watcher))?.run(rx)
    }
}

/// Запускает `job` в коротком потоке и присылает его результат главному циклу.
fn background(hwnd: HWND, tx: &mpsc::Sender<Event>, job: impl FnOnce() -> Event + Send + 'static) {
    let (hwnd, tx) = (hwnd.0 as isize, tx.clone());
    std::thread::spawn(move || {
        if tx.send(job()).is_ok() {
            unsafe {
                let _ = PostMessageW(Some(HWND(hwnd as _)), WM_WAKE, WPARAM(0), LPARAM(0));
            }
        }
    });
}

struct Island {
    hwnd: HWND,
    tx: mpsc::Sender<Event>,
    /// `None` — это установщик: никаких фоновых дел.
    watcher: Option<proxy::Watcher>,
    renderer: Renderer,
    model: Model,
    area: RECT,
    animations: bool,
    hotkeys: tools::Hotkeys,
    /// Идёт запись сочетания: обычные горячие клавиши на это время отпущены.
    recording: bool,
    /// Скриншотер уже открыт.
    shooting: bool,
    start: Instant,
    /// Окно, которому вернём фокус после поиска.
    previous: HWND,
    /// Первая половина символа, не влезшего в одно сообщение (эмодзи).
    surrogate: Option<u16>,
    next_update: f64,
    /// О какой версии уже сообщили уведомлением.
    announced: Option<String>,
    /// Проверку попросил человек, а не расписание.
    asked: bool,
    setup_dir: PathBuf,
}

impl Island {
    unsafe fn new(hwnd: HWND, tx: mpsc::Sender<Event>, watcher: Option<proxy::Watcher>) -> Result<Self> {
        let (area, dpi) = placement();
        let renderer = Renderer::new(dpi)?;
        let mut model = Model::new(read_clock().0);
        model.set_measure(renderer.measure());
        let setup_dir = install::default_dir();
        if watcher.is_some() {
            model.set_parts(setting("Compact", model::ALL_PARTS));
            // Функции, которых не было при прошлом сохранении, включаем как по умолчанию.
            let known = setting("KnownFeatures", 0b1111);
            let saved = setting("Features", model::DEFAULT_FEATURES);
            model.set_features(saved | model::DEFAULT_FEATURES & !known);
            for (i, key) in model.keys.iter_mut().enumerate() {
                *key = keys::Combo::unpack(setting(&format!("Key{i}"), key.pack()));
            }
            model.dock = dock::load();
            DragAcceptFiles(hwnd, true);
        } else {
            model.set_setup(Some(Setup { dir: setup_dir.display().to_string(), error: None }));
        }
        let mut island = Self {
            hwnd,
            tx,
            watcher,
            renderer,
            model,
            area,
            animations: animations_enabled(),
            hotkeys: Default::default(),
            recording: false,
            shooting: false,
            start: Instant::now(),
            previous: HWND::default(),
            surrogate: None,
            next_update: UPDATE_FIRST,
            announced: None,
            asked: false,
            setup_dir,
        };
        island.place_search();
        island.apply_features();
        island.fetch_icons();
        Ok(island)
    }

    fn place_search(&mut self) {
        let height = (self.area.bottom - self.area.top) as f32 * 96.0 / placement().1 as f32;
        self.model.search_y = (height * model::SEARCH_DROP).round();
    }

    fn now(&self) -> f64 {
        self.start.elapsed().as_secs_f64()
    }

    fn raise(&self) {
        // Поверх скриншотера не лезем.
        if self.shooting {
            return;
        }
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        unsafe {
            let _ = SetWindowPos(self.hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
        }
    }

    fn notify(&mut self, mut note: Note) {
        (note.body, note.lines) = self.renderer.fit(&note.body);
        self.model.push(note, self.now());
        self.raise();
    }

    fn fetch_icons(&self) {
        if self.watcher.is_some() && !self.model.dock.is_empty() {
            // Запас на увеличение под курсором.
            let px = (model::DOCK_ICON * 1.2 * self.renderer.dpi() as f32 / 96.0).ceil() as u32;
            background(self.hwnd, &self.tx, move || Event::Icons(dock::fetch_icons(px)));
        }
    }

    fn add_shortcuts(&mut self, paths: Vec<String>) {
        if self.model.add_shortcuts(paths) {
            dock::save(&self.model.dock);
            self.model.redraw = true;
            self.fetch_icons();
        }
    }

    fn launch_shortcut(&mut self, i: usize) {
        if let Some(path) = self.model.dock.get(i).cloned() {
            if !client::launch(&path) {
                let body = format!("«{}» не открывается. Убрать: правый клик по ярлыку", dock::title(&path));
                self.notify(Note::own(Icon::Warning, "Ярлык не работает", &body, Action::None));
            }
        }
    }

    fn apply_features(&mut self) {
        if self.watcher.is_some() {
            tools::keep_awake(self.model.feature(model::AWAKE));
            self.sync_hotkeys();
        }
    }

    /// Занятую клавишу пробуем снова раз в минуту: вдруг PowerToys закрыли.
    fn sync_hotkeys(&mut self) {
        let model = &self.model;
        let mut want = [None; 4];
        for (i, feature) in model::KEY_FEATURES.into_iter().enumerate() {
            want[i] = Some(model.keys[i]).filter(|_| model.feature(feature));
        }
        let snipping = model.feature(model::SHOT) && model.feature(model::SNIPPING);
        let busy = self.hotkeys.sync(self.hwnd, want, snipping, self.recording);
        if busy != self.model.busy {
            let new = (0..4).find(|&i| busy[i] && !self.model.busy[i]);
            self.model.busy = busy;
            self.model.redraw = true;
            if let Some(i) = new {
                let key = self.model.keys[i].name();
                let body = "Её держит другая программа. Закрой её или выбери в настройках другую";
                self.notify(Note::own(Icon::Warning, &format!("{key}: занято"), body, Action::None));
            }
        }
    }

    fn recorded(&mut self, combo: keys::Combo) {
        let i = self.model.recording;
        match self.model.record(combo) {
            Ok(true) => {
                if let Some(i) = i {
                    banners::set(OWN, &format!("Key{i}"), combo.pack());
                }
            }
            Ok(false) => {}
            Err(why) => self.notify(Note::own(Icon::Warning, "Сочетание не подойдёт", &why, Action::None)),
        }
    }

    fn screenshot(&mut self) {
        if std::mem::replace(&mut self.shooting, true) {
            return;
        }
        let k = self.renderer.dpi() as f32 / 96.0;
        let left = self.area.left + (self.area.right - self.area.left - self.renderer.size().cx) / 2;
        let (x, mut y, w, mut h) = self.model.pill();
        if self.model.concealed() {
            // Спрятан за полноэкранной программой: затемнение вытечет из верхнего края экрана.
            (y, h) = (0.0, 2.0);
        }
        let px = |v: f32| (v * k).round() as i32;
        let (l, t) = (left + px(x), self.area.top + px(y));
        let from = RECT { left: l, top: t, right: l + px(w), bottom: t + px(h) };
        let hwnd = self.hwnd.0 as isize;
        background(self.hwnd, &self.tx, move || {
            tools::screenshot(hwnd, from);
            Event::ShotDone
        });
    }

    fn check_update(&mut self, asked: bool) {
        self.asked = asked;
        self.next_update = self.now() + UPDATE_EVERY;
        self.set_update(Update::Checking);
        background(self.hwnd, &self.tx, || {
            Event::Update(match update::check() {
                Ok(v) if update::is_newer(&v) => Update::Available(v),
                Ok(_) => Update::Latest,
                Err(e) => Update::Failed(e),
            })
        });
    }

    fn set_update(&mut self, update: Update) {
        if let Update::Available(v) = &update {
            if !self.asked && self.announced.as_ref() != Some(v) {
                self.announced = Some(v.clone());
                let action = Action::InstallUpdate(v.clone());
                self.notify(Note::own(Icon::Update, &format!("Вышла версия {v}"), "Нажми, чтобы обновить", action));
            }
        }
        if let (Update::Failed(e), Update::Downloading) = (&update, &self.model.update) {
            self.notify(Note::own(Icon::Warning, "Обновить не получилось", e, Action::None));
        }
        self.model.update = update;
        self.model.redraw = true;
    }

    unsafe fn open_search(&mut self) {
        if self.model.search_open() {
            return self.close_search(true);
        }
        self.previous = GetForegroundWindow();
        self.surrogate = None;
        self.model.set_search(true, self.now());
        let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
        self.raise();
        let _ = SetForegroundWindow(self.hwnd);
        let _ = SetFocus(Some(self.hwnd));
    }

    unsafe fn close_search(&mut self, back: bool) {
        self.model.set_search(false, self.now());
        if back && GetForegroundWindow() == self.hwnd && !self.previous.is_invalid() {
            let _ = SetForegroundWindow(self.previous);
        }
    }

    unsafe fn key(&mut self, key: VIRTUAL_KEY) {
        if !self.model.search_open() {
            return;
        }
        let now = self.now();
        let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
        let edit = match key {
            VK_ESCAPE => return self.close_search(true),
            VK_RETURN => {
                if let Some(act) = self.model.search.chosen() {
                    self.act(Action::Search(act));
                }
                return;
            }
            VK_V if ctrl => {
                if let Some(text) = tools::paste(self.hwnd) {
                    self.model.insert(&text, now);
                }
                return;
            }
            VK_C | VK_X if ctrl => {
                let text = self.model.search.text();
                if !text.is_empty() {
                    let _ = tools::copy(self.hwnd, &text);
                }
                if key == VK_C {
                    return;
                }
                self.model.key(Key::SelectAll, now);
                Key::Backspace
            }
            VK_A if ctrl => Key::SelectAll,
            VK_BACK if ctrl => Key::BackspaceWord,
            VK_BACK => Key::Backspace,
            VK_DELETE => Key::Delete,
            VK_LEFT => Key::Left,
            VK_RIGHT => Key::Right,
            VK_HOME => Key::Home,
            VK_END => Key::End,
            VK_UP => Key::Up,
            VK_DOWN | VK_TAB => Key::Down,
            _ => return,
        };
        self.model.key(edit, now);
    }

    fn typed(&mut self, unit: u16) {
        if !self.model.search_open() {
            return;
        }
        let pair: Vec<u16> = self.surrogate.take().into_iter().chain([unit]).collect();
        match String::from_utf16(&pair) {
            // Управляющие символы (Enter, Esc, Ctrl+A) уже обработаны как клавиши.
            Ok(s) if !s.chars().any(char::is_control) => self.model.insert(&s, self.now()),
            Err(_) if pair.len() == 1 => self.surrogate = Some(unit),
            _ => {}
        }
    }

    fn pin(&mut self) {
        let named = |title: String| if title.is_empty() { "Окно без названия".into() } else { title };
        let (title, body) = match tools::toggle_pin(self.hwnd) {
            None => return,
            Some(tools::Pin::On(t)) => ("Закреплено поверх окон", named(t)),
            Some(tools::Pin::Off(t)) => ("Откреплено", named(t)),
            Some(tools::Pin::Denied(t)) => {
                let body = format!("«{}» запущено от администратора", named(t));
                return self.notify(Note::own(Icon::Warning, "Закрепить не получилось", &body, Action::None));
            }
        };
        self.notify(Note::own(Icon::Pin, title, &body, Action::None));
    }

    unsafe fn act(&mut self, action: Action) {
        match action {
            Action::None => {}
            Action::OpenTelegram => self.model.app.open(),
            Action::OpenPrivacySettings => {
                client::launch("ms-settings:privacy-notifications");
            }
            Action::SaveParts => {
                banners::set(OWN, "Compact", self.model.parts_enabled());
            }
            Action::SaveFeatures => {
                banners::set(OWN, "Features", self.model.features());
                banners::set(OWN, "KnownFeatures", (1 << model::FEATURES.len()) - 1);
                self.apply_features();
            }
            Action::CheckUpdate => self.check_update(true),
            Action::InstallUpdate(v) => {
                self.set_update(Update::Downloading);
                background(self.hwnd, &self.tx, move || match update::install(&v) {
                    Ok(exe) => Event::Restart(exe),
                    Err(e) => Event::Update(Update::Failed(e)),
                });
            }
            Action::Search(act) => {
                match &act {
                    Act::Copy(s) => {
                        let _ = tools::copy(self.hwnd, s);
                    }
                    Act::Open(url) => {
                        client::launch(url);
                    }
                    Act::Search(q) => tools::search(q),
                }
                // После копирования возвращаем фокус: дальше обычно Ctrl+V.
                self.close_search(matches!(act, Act::Copy(_)));
            }
            Action::Launch(i) => self.launch_shortcut(i),
            Action::AddShortcut => {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                background(self.hwnd, &self.tx, || Event::Picked(dock::pick()));
            }
            Action::PickFolder => {
                if let Some(dir) = install::pick_folder(self.hwnd) {
                    self.model.set_setup(Some(Setup { dir: dir.display().to_string(), error: None }));
                    self.setup_dir = dir;
                }
            }
            Action::Install => match install::install(&self.setup_dir) {
                Ok(exe) => self.restart(&exe),
                Err(e) => {
                    let dir = self.setup_dir.display().to_string();
                    self.model.set_setup(Some(Setup { dir, error: Some(e.message()) }));
                }
            },
            Action::Cancel => {
                let _ = DestroyWindow(self.hwnd);
            }
        }
    }

    unsafe fn restart(&self, exe: &std::path::Path) {
        if update::start_after_us(exe) {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    unsafe fn input(&mut self, input: Input) -> Result<()> {
        let now = self.now();
        let k = 96.0 / self.renderer.dpi() as f32;
        match input {
            Input::Pointer(x, y) => {
                self.model.set_pointer(true, now);
                self.model.redraw |= self.model.point(x as f32 * k, y as f32 * k);
            }
            Input::Leave => {
                self.model.hit = None;
                self.model.redraw = true;
                self.model.set_pointer(false, now);
            }
            Input::Click(x, y) => {
                if let Some(action) = self.model.click(x as f32 * k, y as f32 * k, now) {
                    self.act(action);
                }
                self.model.redraw = true;
            }
            Input::MiddleClick if self.watcher.is_some() => self.model.toggle_tucked(now),
            Input::Moved => {
                let (area, dpi) = placement();
                self.area = area;
                self.place_search();
                if dpi != self.renderer.dpi() {
                    self.renderer.set_dpi(dpi);
                    self.fetch_icons();
                }
                self.animations = animations_enabled();
                self.model.redraw = true;
            }
            Input::Char(c) => self.typed(c),
            Input::Key(key) => self.key(key),
            Input::Hotkey(tools::SEARCH_KEY) => self.open_search(),
            Input::Hotkey(tools::PIN_KEY) => self.pin(),
            Input::Recorded(combo) => self.recorded(keys::Combo::unpack(combo)),
            // 4 — это PrtSc, см. Hotkeys::sync.
            Input::Hotkey(tools::SHOT_KEY | 4) => self.screenshot(),
            Input::Hotkey(tools::TERMINAL_KEY) => {
                if !tools::terminal() {
                    let body = "Поставь Windows Terminal из Microsoft Store";
                    self.notify(Note::own(Icon::Warning, "Терминал не найден", body, Action::None));
                }
            }
            Input::Blur if self.model.search_open() => self.close_search(false),
            Input::Drop(h) => self.add_shortcuts(dock::dropped(HDROP(h as _))),
            Input::Menu if matches!(self.model.hit, Some(model::Hit::Dock(_))) => {
                let Some(model::Hit::Dock(i)) = self.model.hit else { return Ok(()) };
                let title = self.model.dock.get(i).map(|p| dock::title(p)).unwrap_or_default();
                match shortcut_menu(self.hwnd, &title)? {
                    1 => self.launch_shortcut(i),
                    2 => {
                        self.model.remove_shortcut(i);
                        dock::save(&self.model.dock);
                    }
                    _ => {}
                }
            }
            Input::Menu if self.watcher.is_some() => match menu(self.hwnd)? {
                1 => {
                    self.model.set_tucked(false);
                    let body = "Так будут выглядеть сообщения из Telegram 👋";
                    self.notify(Note::own(Icon::Telegram, "Островок", body, Action::OpenTelegram));
                }
                2 => set_autostart(!autostart()),
                3 => DestroyWindow(self.hwnd)?,
                4 => {
                    let banners = Banners::default();
                    banners.set_hidden(!banners.hidden());
                }
                5 => {
                    if let Ok(exe) = std::env::current_exe() {
                        let _ = std::process::Command::new(exe).arg("--install").spawn();
                    }
                }
                _ => {}
            },
            _ => {}
        }
        Ok(())
    }

    unsafe fn event(&mut self, event: Event) {
        match event {
            Event::Note(n) => self.notify(n),
            Event::Unread(n, app) => {
                self.model.set_unread(n);
                if let Some(app) = app {
                    self.model.app = app;
                }
            }
            Event::Proxy(p) => self.model.redraw |= self.model.set_proxy(p),
            Event::Fullscreen(on) => {
                self.model.set_hidden(on);
                // Полноэкранная программа могла встать поверх полоски.
                self.raise();
            }
            Event::Update(u) => self.set_update(u),
            Event::ShotDone => self.shooting = false,
            Event::Icons(icons) => self.model.set_icons(icons),
            Event::Picked(path) => self.add_shortcuts(path.into_iter().collect()),
            Event::Restart(exe) => self.restart(&exe),
        }
    }

    unsafe fn run(mut self, rx: mpsc::Receiver<Event>) -> Result<()> {
        let mut sampler = Sampler::default();
        let mut next_sample = 0.0;
        let mut sampled = None;
        let mut last_frame: Option<Instant> = None;
        let mut dirty = true;
        let mut visible = false;
        loop {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            for input in INPUT.take() {
                self.input(input)?;
            }
            // Полоска уезжает из-под неподвижного курсора, и WM_MOUSELEAVE может не прийти.
            let now = self.now();
            let mut cursor = POINT::default();
            if self.model.tucked() && GetCursorPos(&mut cursor).is_ok() {
                let y = (cursor.y - self.area.top) as f32 * 96.0 / self.renderer.dpi() as f32;
                if self.model.slipped_away(y) {
                    self.model.set_pointer(false, now);
                }
            }
            for event in rx.try_iter() {
                self.event(event);
            }

            let (clock, next_minute) = read_clock();
            if clock.time != self.model.clock.time && self.watcher.is_some() {
                self.sync_hotkeys();
            }
            self.model.set_clock(clock);
            self.model.tick(now);
            let idle = !matches!(self.model.update, Update::Checking | Update::Downloading);
            if self.watcher.is_some() && self.model.feature(model::UPDATES) && idle && now >= self.next_update {
                self.check_update(false);
            }

            if self.recording != self.model.recording.is_some() {
                self.recording = !self.recording;
                self.sync_hotkeys();
            }

            if let Some(watcher) = &self.watcher {
                watcher.want(self.model.wants_proxy());
            }
            let wants = self.model.wants_metrics();
            if let Some(detail) = wants {
                if now >= next_sample || wants != sampled {
                    next_sample = match sampler.sample(detail) {
                        Some(m) => {
                            dirty |= self.model.set_metrics(m);
                            now + SAMPLE
                        }
                        None => now + SAMPLE_FIRST,
                    };
                }
            }
            sampled = wants;

            dirty |= std::mem::take(&mut self.model.redraw);
            if self.model.moving() || dirty {
                // После простоя первый кадр не должен «проглотить» всё время ожидания.
                let dt = last_frame.map_or(1.0 / 120.0, |t| t.elapsed().as_secs_f32().min(0.05));
                let frame = Instant::now();
                last_frame = Some(frame);
                if self.animations {
                    self.model.animate(dt);
                } else {
                    self.model.snap();
                }
                let size = self.renderer.size();
                let area = self.area;
                let pos = POINT { x: area.left + (area.right - area.left - size.cx) / 2, y: area.top + self.model.drop_px(self.renderer.dpi()) };
                let painted = self.renderer.paint(&self.model);
                // Сорвавшийся кадр не повод падать: повторим его на следующем проходе.
                dirty = painted.and_then(|_| self.renderer.present(self.hwnd, pos, self.model.alpha.x)).is_err();
                let show = !self.model.concealed() || self.model.moving();
                if show != visible {
                    visible = show;
                    let _ = ShowWindow(self.hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
                    if show {
                        self.raise();
                    }
                }
                // Ждём кадр композитора: анимация идёт с частотой монитора.
                if DwmFlush().is_err() || frame.elapsed().as_micros() < 2000 {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
            } else {
                // Полный покой: поток спит до ввода, события или смены минуты.
                last_frame = None;
                let mut wait = self.model.deadline().map_or(next_minute, |d| (d - now).min(next_minute));
                if wants.is_some() {
                    wait = wait.min(next_sample - now);
                }
                let ms = (wait.max(0.0) * 1000.0).ceil() as u32;
                MsgWaitForMultipleObjectsEx(None, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            }
        }
    }
}
