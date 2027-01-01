#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg(not(windows))]
compile_error!("Островок собирается только под Windows, например: --target x86_64-pc-windows-gnu");

mod anim;
mod banners;
mod client;
mod metrics;
mod model;
mod proxy;
mod render;
mod telegram;

use banners::Banners;
use client::App;
use metrics::Sampler;
use model::{Action, Clock, Model, Note};
use render::Renderer;
use std::{cell::RefCell, sync::mpsc, time::Instant};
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
            Threading::CreateMutexW,
            WinRT::{RoInitialize, RO_INIT_SINGLETHREADED},
        },
        UI::{
            Controls::WM_MOUSELEAVE, HiDpi::*, Input::KeyboardAndMouse::*,
            WindowsAndMessaging::*,
        },
    },
    UI::Notifications::Management::UserNotificationListener,
};

pub const WM_WAKE: u32 = WM_APP + 1;
const RUN_KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const RUN_NAME: PCWSTR = w!("Ostrov");
const OWN_KEY: PCWSTR = w!(r"Software\Ostrov");
const PARTS: PCWSTR = w!("Compact");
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

fn open(action: Action, app: &App) {
    match action {
        Action::OpenTelegram => app.open(),
        Action::SaveParts => {}
        Action::OpenPrivacySettings => {
            client::launch("ms-settings:privacy-notifications");
        }
    }
}

/// Что показывать в свёрнутом виде; пока не настроено — всё.
fn load_parts() -> u32 {
    let (mut value, mut size) = (0u32, 4u32);
    let found = unsafe {
        let data = Some((&raw mut value).cast());
        RegGetValueW(HKEY_CURRENT_USER, OWN_KEY, PARTS, RRF_RT_REG_DWORD, None, data, Some(&mut size)).is_ok()
    };
    if found { value } else { model::ALL_PARTS }
}

fn save_parts(parts: u32) {
    unsafe {
        let value = Some((&raw const parts).cast());
        let _ = RegSetKeyValueW(HKEY_CURRENT_USER, OWN_KEY, PARTS, REG_DWORD.0, value, 4);
    }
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

fn menu(hwnd: HWND) -> Result<i32> {
    unsafe {
        let menu = CreatePopupMenu()?;
        let check = |on| if on { MF_CHECKED } else { MF_UNCHECKED };
        AppendMenuW(menu, MF_STRING, 1, w!("Тестовое уведомление"))?;
        AppendMenuW(menu, MF_STRING | check(Banners::default().hidden()), 4, w!("Скрывать баннеры Telegram в Windows"))?;
        AppendMenuW(menu, MF_STRING | check(autostart()), 2, w!("Запускать вместе с Windows"))?;
        AppendMenuW(menu, MF_SEPARATOR, 0, None)?;
        AppendMenuW(menu, MF_STRING, 3, w!("Выход"))?;
        let mut p = POINT::default();
        GetCursorPos(&mut p)?;
        // Иначе меню не закроется по клику мимо него.
        let _ = SetForegroundWindow(hwnd);
        let id = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY, p.x, p.y, None, hwnd, None);
        DestroyMenu(menu)?;
        Ok(id.0)
    }
}

fn main() -> Result<()> {
    unsafe {
        let _mutex = CreateMutexW(None, false, w!("Local\\OstrovSingleInstance"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = RoInitialize(RO_INIT_SINGLETHREADED);

        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: w!("OstrovWindow"),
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

        // Запрос доступа обязан идти из UI-потока; результат увидит фоновый поток.
        let _request = UserNotificationListener::Current().and_then(|l| l.RequestAccessAsync());
        let (tx, rx) = mpsc::channel();
        let proxy_tx = tx.clone();
        let watcher = proxy::spawn(hwnd, move |p| proxy_tx.send(Event::Proxy(p)).is_ok());
        telegram::spawn(hwnd, tx);
        run(hwnd, rx, watcher)
    }
}

unsafe fn run(hwnd: HWND, rx: mpsc::Receiver<Event>, watcher: proxy::Watcher) -> Result<()> {
    let (mut area, dpi) = placement();
    let mut renderer = Renderer::new(dpi)?;
    let mut model = Model::new(read_clock().0);
    model.set_measure(renderer.measure());
    model.set_parts(load_parts());
    let mut sampler = Sampler::default();
    let mut next_sample = 0.0;
    let mut sampled = None;
    let start = Instant::now();
    let mut animations = animations_enabled();
    let mut last_frame: Option<Instant> = None;
    let mut dirty = true;
    let mut visible = false;
    let raise = || {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), 0, 0, 0, 0, flags);
    };

    loop {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            if msg.message == WM_QUIT {
                return Ok(());
            }
            DispatchMessageW(&msg);
        }

        let now = start.elapsed().as_secs_f64();
        for input in INPUT.take() {
            match input {
                Input::Pointer(x, y) => {
                    model.set_pointer(true, now);
                    let k = 96.0 / renderer.dpi() as f32;
                    dirty |= model.point(x as f32 * k, y as f32 * k);
                }
                Input::Leave => {
                    model.hit = None;
                    model.set_pointer(false, now);
                }
                Input::Click(x, y) => {
                    let k = 96.0 / renderer.dpi() as f32;
                    match model.click(x as f32 * k, y as f32 * k, now) {
                        Some(Action::SaveParts) => save_parts(model.parts_enabled()),
                        Some(action) => open(action, &model.app),
                        None => {}
                    }
                    dirty = true;
                }
                Input::MiddleClick => model.set_tucked(!model.tucked()),
                Input::Moved => {
                    let (a, dpi) = placement();
                    area = a;
                    renderer.set_dpi(dpi);
                    animations = animations_enabled();
                    dirty = true;
                }
                Input::Menu => match menu(hwnd)? {
                    1 => {
                        let (body, lines) = renderer.fit("Так будут выглядеть сообщения из Telegram 👋");
                        let note = Note { title: "Островок".into(), body, action: Action::OpenTelegram, app: App::default(), lines };
                        model.set_tucked(false);
                        model.push(note, start.elapsed().as_secs_f64());
                    }
                    2 => set_autostart(!autostart()),
                    4 => {
                        let banners = Banners::default();
                        banners.set_hidden(!banners.hidden());
                    }
                    3 => DestroyWindow(hwnd)?,
                    _ => {}
                },
            }
        }
        // Полоска уезжает из-под неподвижного курсора, и WM_MOUSELEAVE может не прийти.
        let mut cursor = POINT::default();
        if model.tucked() && GetCursorPos(&mut cursor).is_ok() {
            let y = (cursor.y - area.top) as f32 * 96.0 / renderer.dpi() as f32;
            if model.slipped_away(y) {
                model.set_pointer(false, now);
            }
        }
        for event in rx.try_iter() {
            match event {
                Event::Note(mut n) => {
                    (n.body, n.lines) = renderer.fit(&n.body);
                    model.push(n, now);
                    raise();
                }
                Event::Unread(n, app) => {
                    model.set_unread(n);
                    if let Some(app) = app {
                        model.app = app;
                    }
                }
                Event::Proxy(p) => dirty |= model.set_proxy(p),
                Event::Fullscreen(on) => model.set_hidden(on),
            }
        }

        let (clock, next_minute) = read_clock();
        model.set_clock(clock);
        model.tick(now);

        watcher.want(model.wants_proxy());
        let wants = model.wants_metrics();
        if let Some(detail) = wants {
            if now >= next_sample || wants != sampled {
                next_sample = match sampler.sample(detail) {
                    Some(m) => {
                        dirty |= model.set_metrics(m);
                        now + SAMPLE
                    }
                    None => now + SAMPLE_FIRST,
                };
            }
        }
        sampled = wants;

        if model.moving() || dirty {
            // После простоя первый кадр не должен «проглотить» всё время ожидания.
            let dt = last_frame.map_or(1.0 / 120.0, |t| t.elapsed().as_secs_f32().min(0.05));
            let frame = Instant::now();
            last_frame = Some(frame);
            if animations {
                model.animate(dt);
            } else {
                model.snap();
            }
            let size = renderer.size();
            let pos = POINT { x: area.left + (area.right - area.left - size.cx) / 2, y: area.top };
            // Сорвавшийся кадр не повод падать: повторим его на следующем проходе.
            dirty = renderer.paint(&model).and_then(|_| renderer.present(hwnd, pos, model.alpha.x)).is_err();
            let show = !(model.hidden && !model.moving());
            if show != visible {
                visible = show;
                let _ = ShowWindow(hwnd, if show { SW_SHOWNOACTIVATE } else { SW_HIDE });
                if show {
                    raise();
                }
            }
            // Ждём кадр композитора: анимация идёт с частотой монитора.
            if DwmFlush().is_err() || frame.elapsed().as_micros() < 2000 {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        } else {
            // Полный покой: поток спит до ввода, события или смены минуты.
            last_frame = None;
            let mut wait = model.deadline().map_or(next_minute, |d| (d - now).min(next_minute));
            if wants.is_some() {
                wait = wait.min(next_sample - now);
            }
            let ms = (wait.max(0.0) * 1000.0).ceil() as u32;
            MsgWaitForMultipleObjectsEx(None, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
        }
    }
}
