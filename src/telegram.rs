//! Фоновый поток: читает уведомления Telegram из центра уведомлений Windows и следит
//! за полноэкранными приложениями. Логин в Telegram не нужен, в сеть ничего не ходит.

use crate::{
    banners::Banners,
    client::App,
    dock::Icons,
    model::{Action, Icon, Note, Update},
    proxy::Proxy,
};
use std::{collections::HashMap, sync::mpsc::Sender, time::Duration};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::{
            SystemInformation::GetTickCount,
            WinRT::{RoInitialize, RO_INIT_MULTITHREADED},
        },
        UI::{
            Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO},
            WindowsAndMessaging::*,
        },
    },
    UI::Notifications::{
        KnownNotificationBindings,
        Management::{UserNotificationListener, UserNotificationListenerAccessStatus},
        NotificationKinds, UserNotification,
    },
};

/// Опрос, а не событие: NotificationChanged без package identity не подписывается.
const POLL: Duration = Duration::from_millis(900);
/// Когда доступа нет, проверяем реже: вдруг его включили в настройках.
const RETRY_TICKS: u32 = 5;
/// Через сколько опросов (около 10 минут) уведомление без реакции уходит само.
const TTL_TICKS: u32 = 10 * 60 * 1000 / 900;
/// Столько без мыши и клавиатуры — и считаем, что пользователь отошёл.
const AWAY_MS: u32 = 60_000;

pub enum Event {
    Note(Note),
    /// Число новых и клиент, от которого последнее.
    Unread(usize, Option<App>),
    Fullscreen(bool),
    /// Активный сервер mihomo; `None` — он не запущен.
    Proxy(Option<Proxy>),
    Update(Update),
    Icons(Icons),
    /// В окне выбора указали файл для полоски ярлыков.
    Picked(Option<String>),
    ShotDone,
    /// Новая версия уже на месте, осталось перезапуститься.
    Restart(std::path::PathBuf),
}

pub fn spawn(hwnd: HWND, tx: Sender<Event>) {
    let hwnd = hwnd.0 as isize;
    let run = move || {
        let hwnd = HWND(hwnd as _);
        unsafe {
            let _ = RoInitialize(RO_INIT_MULTITHREADED);
        }
        let send = |e: Event| {
            if tx.send(e).is_ok() {
                unsafe {
                    let _ = PostMessageW(Some(hwnd), crate::WM_WAKE, WPARAM(0), LPARAM(0));
                }
            }
        };
        let mut inbox = Inbox::default();
        let banners = Banners::default();
        let mut fullscreen = false;
        let mut skip = 0;
        let mut warned = false;
        loop {
            let now = is_fullscreen(hwnd, fullscreen);
            if now != fullscreen {
                fullscreen = now;
                send(Event::Fullscreen(now));
            }
            if skip > 0 {
                skip -= 1;
            } else {
                match listener().and_then(|l| Ok((read(&l)?, l))) {
                    Ok((list, listener)) => {
                        warned = false;
                        let (events, expired) = inbox.update(list, user_present());
                        for event in events {
                            if let Event::Note(n) = &event {
                                banners.seen(&n.app.id);
                            }
                            send(event);
                        }
                        for id in expired {
                            let _ = listener.RemoveNotification(id);
                        }
                    }
                    Err(_) => {
                        skip = RETRY_TICKS;
                        if !warned {
                            warned = true;
                            send(Event::Note(no_access()));
                        }
                    }
                }
            }
            std::thread::sleep(POLL);
        }
    };
    std::thread::Builder::new()
        .name("telegram".into())
        .stack_size(256 * 1024)
        .spawn(run)
        .expect("не удалось запустить поток");
}

fn no_access() -> Note {
    Note::own(
        Icon::Warning,
        "Нет доступа к уведомлениям",
        "Нажми и разреши доступ приложениям",
        Action::OpenPrivacySettings,
    )
}

#[derive(Clone)]
struct Item {
    id: u32,
    time: i64,
    title: String,
    body: String,
    app: App,
}

/// Отличает новые уведомления от уже виденных и забывает те, на которые не отреагировали.
#[derive(Default)]
struct Inbox {
    /// Уведомление → сколько опросов оно провисело при живом пользователе.
    seen: Option<HashMap<u32, u32>>,
    unread: usize,
}

impl Inbox {
    /// Возвращает события и уведомления, которым пора уйти из центра уведомлений.
    fn update(&mut self, mut list: Vec<Item>, present: bool) -> (Vec<Event>, Vec<u32>) {
        list.sort_by_key(|i| (i.time, i.id));
        let first = self.seen.is_none();
        let old = self.seen.take().unwrap_or_default();
        let (mut events, mut expired) = (Vec::new(), Vec::new());
        let mut seen = HashMap::new();
        let mut last = None;
        for item in list {
            let age = old.get(&item.id).map_or(0, |age| age.saturating_add(present as u32));
            seen.insert(item.id, age);
            if age == TTL_TICKS {
                expired.push(item.id);
            }
            if age < TTL_TICKS {
                last = Some(item.app.clone());
            }
            // То, что накопилось до запуска, попадает только в счётчик.
            if !first && !old.contains_key(&item.id) {
                events.push(Event::Note(Note {
                    title: item.title,
                    body: item.body,
                    action: Action::OpenTelegram,
                    app: item.app,
                    icon: Icon::Telegram,
                    lines: 0,
                }));
            }
        }
        // Даже если Windows не даст удалить уведомление, в счётчике оно больше не участвует.
        let unread = seen.values().filter(|&&age| age < TTL_TICKS).count();
        if unread != self.unread {
            self.unread = unread;
            events.insert(0, Event::Unread(unread, last));
        }
        self.seen = Some(seen);
        (events, expired)
    }
}

/// За компьютером ли пользователь. Пока его нет, уведомления не устаревают.
pub fn user_present() -> bool {
    let mut info = LASTINPUTINFO { cbSize: size_of::<LASTINPUTINFO>() as u32, dwTime: 0 };
    unsafe { !GetLastInputInfo(&mut info).as_bool() || GetTickCount().wrapping_sub(info.dwTime) < AWAY_MS }
}

fn listener() -> Result<UserNotificationListener> {
    let listener = UserNotificationListener::Current()?;
    if listener.GetAccessStatus()? != UserNotificationListenerAccessStatus::Allowed {
        return Err(E_ACCESSDENIED.into());
    }
    Ok(listener)
}

fn read(listener: &UserNotificationListener) -> Result<Vec<Item>> {
    let list = listener.GetNotificationsAsync(NotificationKinds::Toast)?.join()?;
    Ok(list.into_iter().filter_map(|n| parse(&n).ok().flatten()).collect())
}

fn parse(n: &UserNotification) -> Result<Option<Item>> {
    let app = n.AppInfo()?;
    let id = app.AppUserModelId().unwrap_or_default().to_string();
    let name = app.DisplayInfo().and_then(|d| d.DisplayName()).unwrap_or_default().to_string();
    let Some(app) = App::new(id, &name) else { return Ok(None) };
    let binding = n.Notification()?.Visual()?.GetBinding(&KnownNotificationBindings::ToastGeneric()?)?;
    let mut texts = binding.GetTextElements()?.into_iter().filter_map(|t| t.Text().ok()).map(|t| t.to_string());
    let title = texts.next().unwrap_or_else(|| "Telegram".into());
    // Переносы строк в двух строчках островка только съедают место.
    let body = texts.collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
    Ok(Some(Item { id: n.Id()?, time: n.CreationTime()?.UniversalTime, title, body, app }))
}

/// Активное окно занимает весь основной монитор (игра, видео, презентация).
/// `before` — прежний ответ: он остаётся в силе, пока впереди окна самого островка.
fn is_fullscreen(own: HWND, before: bool) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg == own {
            return before;
        }
        if fg.is_invalid() || fg == GetDesktopWindow() || fg == GetShellWindow() {
            return false;
        }
        // У развёрнутого окна при автоскрытии панели задач тот же размер, но есть заголовок.
        let style = GetWindowLongPtrW(fg, GWL_STYLE) as u32;
        if style & WS_CAPTION.0 == WS_CAPTION.0 {
            return false;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(fg, &mut class) as usize;
        let class = String::from_utf16_lossy(&class[..n]);
        if class.starts_with("Ostrov") {
            return before;
        }
        // Рабочий стол, «Пуск», поиск и Alt+Tab тоже бывают во весь экран.
        const SHELL: &[&str] = &[
            "Progman",
            "WorkerW",
            "Windows.UI.Core.CoreWindow",
            "XamlExplorerHostIslandWindow",
            "MultitaskingViewFrame",
            "ForegroundStaging",
        ];
        if SHELL.contains(&class.as_str()) {
            return false;
        }
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let mut r = RECT::default();
        let primary = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        if !GetMonitorInfoW(primary, &mut mi).as_bool() || GetWindowRect(fg, &mut r).is_err() {
            return false;
        }
        let m = mi.rcMonitor;
        r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: u32, time: i64) -> Item {
        let app = App::new("AyuGram.Desktop".into(), "AyuGram").unwrap();
        Item { id, time, title: format!("{id}"), body: String::new(), app }
    }
    fn show((events, _): (Vec<Event>, Vec<u32>)) -> Vec<String> {
        events
            .into_iter()
            .map(|e| match e {
                Event::Note(n) => n.title,
                Event::Unread(n, _) => format!("unread={n}"),
                _ => unreachable!(),
            })
            .collect()
    }

    #[test]
    fn only_new_items_pop_up_in_order() {
        let mut i = Inbox::default();
        assert_eq!(show(i.update(vec![item(1, 1)], true)), ["unread=1"]);
        assert!(show(i.update(vec![item(1, 1)], true)).is_empty());
        assert_eq!(show(i.update(vec![item(3, 9), item(1, 1), item(2, 5)], true)), ["unread=3", "2", "3"]);
        // Одно прочитали, другое пришло: число то же, уведомление новое.
        assert_eq!(show(i.update(vec![item(3, 9), item(2, 5), item(4, 10)], true)), ["4"]);
        assert_eq!(show(i.update(vec![], true)), ["unread=0"]);
    }

    #[test]
    fn ignored_items_expire_once_and_only_while_user_is_here() {
        let mut i = Inbox::default();
        i.update(vec![item(1, 1)], true);
        for _ in 0..TTL_TICKS * 2 {
            assert!(i.update(vec![item(1, 1)], false).1.is_empty());
        }
        for _ in 1..TTL_TICKS {
            assert!(i.update(vec![item(1, 1)], true).1.is_empty());
        }
        let (events, expired) = i.update(vec![item(1, 1)], true);
        assert_eq!(expired, [1]);
        assert!(matches!(events[..], [Event::Unread(0, None)]));
        // Windows не удалила: второй раз не просим и не показываем заново.
        let (events, expired) = i.update(vec![item(1, 1)], true);
        assert!(events.is_empty() && expired.is_empty());
    }
}
