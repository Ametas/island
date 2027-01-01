//! Фоновый поток: читает уведомления Telegram из центра уведомлений Windows и следит
//! за полноэкранными приложениями. Логин в Telegram не нужен, в сеть ничего не ходит.

use crate::model::{Action, Note};
use std::{collections::HashSet, sync::mpsc::Sender, time::Duration};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED},
        UI::WindowsAndMessaging::*,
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
const CLIENTS: &[&str] = &["telegram", "unigram", "ayugram", "64gram", "kotatogram"];

pub enum Event {
    Note(Note),
    Unread(usize),
    Fullscreen(bool),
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
        let mut fullscreen = false;
        let mut skip = 0;
        let mut warned = false;
        loop {
            let now = is_fullscreen(hwnd);
            if now != fullscreen {
                fullscreen = now;
                send(Event::Fullscreen(now));
            }
            if skip > 0 {
                skip -= 1;
            } else {
                match read() {
                    Ok(list) => {
                        warned = false;
                        inbox.update(list).into_iter().for_each(&send);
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
    Note {
        title: "Нет доступа к уведомлениям".into(),
        body: "Нажми и разреши доступ приложениям".into(),
        action: Action::OpenPrivacySettings,
        lines: 1,
    }
}

struct Item {
    id: u32,
    time: i64,
    title: String,
    body: String,
}

/// Отличает новые уведомления от уже виденных.
#[derive(Default)]
struct Inbox {
    seen: Option<HashSet<u32>>,
}

impl Inbox {
    fn update(&mut self, mut list: Vec<Item>) -> Vec<Event> {
        list.sort_by_key(|i| (i.time, i.id));
        let ids: HashSet<u32> = list.iter().map(|i| i.id).collect();
        let mut out = Vec::new();
        if self.seen.as_ref().map_or(0, |s| s.len()) != ids.len() {
            out.push(Event::Unread(ids.len()));
        }
        // То, что накопилось до запуска, попадает только в счётчик.
        if let Some(seen) = &self.seen {
            out.extend(list.into_iter().filter(|i| !seen.contains(&i.id)).map(|i| {
                Event::Note(Note { title: i.title, body: i.body, action: Action::OpenTelegram, lines: 0 })
            }));
        }
        self.seen = Some(ids);
        out
    }
}

fn read() -> Result<Vec<Item>> {
    let listener = UserNotificationListener::Current()?;
    if listener.GetAccessStatus()? != UserNotificationListenerAccessStatus::Allowed {
        return Err(E_ACCESSDENIED.into());
    }
    let list = listener.GetNotificationsAsync(NotificationKinds::Toast)?.join()?;
    Ok(list.into_iter().filter_map(|n| parse(&n).ok().flatten()).collect())
}

fn parse(n: &UserNotification) -> Result<Option<Item>> {
    let app = n.AppInfo()?;
    let id = app.AppUserModelId().unwrap_or_default().to_string();
    let name = app.DisplayInfo().and_then(|d| d.DisplayName()).unwrap_or_default().to_string();
    if !is_telegram(&id) && !is_telegram(&name) {
        return Ok(None);
    }
    let binding = n.Notification()?.Visual()?.GetBinding(&KnownNotificationBindings::ToastGeneric()?)?;
    let mut texts = binding.GetTextElements()?.into_iter().filter_map(|t| t.Text().ok()).map(|t| t.to_string());
    let title = texts.next().unwrap_or_else(|| "Telegram".into());
    // Переносы строк в двух строчках островка только съедают место.
    let body = texts.collect::<Vec<_>>().join(" ").split_whitespace().collect::<Vec<_>>().join(" ");
    Ok(Some(Item { id: n.Id()?, time: n.CreationTime()?.UniversalTime, title, body }))
}

fn is_telegram(s: &str) -> bool {
    let s = s.to_lowercase();
    CLIENTS.iter().any(|c| s.contains(c))
}

/// Активное окно занимает весь основной монитор (игра, видео, презентация).
fn is_fullscreen(own: HWND) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_invalid() || fg == own || fg == GetDesktopWindow() || fg == GetShellWindow() {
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
        Item { id, time, title: format!("{id}"), body: String::new() }
    }
    fn show(events: Vec<Event>) -> Vec<String> {
        events
            .into_iter()
            .map(|e| match e {
                Event::Note(n) => n.title,
                Event::Unread(n) => format!("unread={n}"),
                Event::Fullscreen(_) => unreachable!(),
            })
            .collect()
    }

    #[test]
    fn only_new_items_pop_up_in_order() {
        let mut i = Inbox::default();
        assert_eq!(show(i.update(vec![item(1, 1)])), ["unread=1"]);
        assert!(i.update(vec![item(1, 1)]).is_empty());
        assert_eq!(show(i.update(vec![item(3, 9), item(1, 1), item(2, 5)])), ["unread=3", "2", "3"]);
        // Одно прочитали, другое пришло: число то же, уведомление новое.
        assert_eq!(show(i.update(vec![item(3, 9), item(2, 5), item(4, 10)])), ["4"]);
        assert_eq!(show(i.update(vec![])), ["unread=0"]);
    }

    #[test]
    fn recognises_clients() {
        assert!(is_telegram("Telegram.TelegramDesktop"));
        assert!(is_telegram("38833FF26BA1D.UnigramPreview_g9c9v27vpyspw!App"));
        assert!(!is_telegram("com.squirrel.slack.slack"));
    }
}
