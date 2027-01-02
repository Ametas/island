//! Клиенты Telegram: как их узнать и как открыть именно тот, что прислал сообщение.

use windows::{
    core::*,
    Win32::{
        Foundation::CloseHandle,
        System::{Diagnostics::ToolHelp::*, Threading::*},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

/// Форки идут раньше: в их идентификаторах может встречаться и слово telegram.
const CLIENTS: &[&str] = &["ayugram", "64gram", "kotatogram", "unigram", "telegram"];

pub fn client_of(s: &str) -> Option<&'static str> {
    let s = s.to_lowercase();
    CLIENTS.iter().copied().find(|c| s.contains(c))
}

/// Приложение, от которого пришло уведомление.
#[derive(Clone, Default, Debug, PartialEq)]
pub struct App {
    /// AppUserModelID.
    pub id: String,
    pub client: Option<&'static str>,
}

impl App {
    pub fn new(id: String, name: &str) -> Option<Self> {
        // Имя точнее: форк может не поменять идентификатор.
        let client = client_of(name).or_else(|| client_of(&id))?;
        Some(Self { id, client: Some(client) })
    }

    pub fn open(&self) {
        let from_shell = || !self.id.is_empty() && launch(&format!(r"shell:AppsFolder\{}", self.id));
        // Повторный запуск того же exe не создаёт копию, а показывает окно уже работающего
        // клиента, даже если он в трее. Приложения из Store («!» в id) так запускать нельзя.
        let packaged = self.id.contains('!');
        let _ = (packaged && from_shell())
            || running(self.client).is_some_and(|exe| launch(&exe))
            || (!packaged && from_shell())
            || launch("tg://");
    }
}

/// Путь к exe работающего клиента: лучше `want`, но сойдёт и любой другой.
fn running(want: Option<&str>) -> Option<String> {
    let mut any = None;
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut more = Process32FirstW(snapshot, &mut e).is_ok();
        while more {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&e.szExeFile[..len]).to_lowercase();
            let stem = name.trim_end_matches(".exe");
            if CLIENTS.contains(&stem) {
                if let Some(path) = image_path(e.th32ProcessID) {
                    if want == Some(stem) {
                        any = Some(path);
                        break;
                    }
                    any.get_or_insert(path);
                }
            }
            more = Process32NextW(snapshot, &mut e).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    any
}

unsafe fn image_path(pid: u32) -> Option<String> {
    let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len).is_ok();
    let _ = CloseHandle(process);
    ok.then(|| String::from_utf16_lossy(&buf[..len as usize]))
}

/// Открывает файл или ссылку без системных окон с ошибками.
pub fn launch(target: &str) -> bool {
    let target = HSTRING::from(target);
    // Иначе программа унаследовала бы папку островка, например System32 при автозапуске.
    let home = HSTRING::from(std::env::var_os("USERPROFILE").unwrap_or_default());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_FLAG_NO_UI,
        lpVerb: w!("open"),
        lpFile: PCWSTR(target.as_ptr()),
        lpDirectory: PCWSTR(home.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    unsafe {
        // Клик пришёл нам, поэтому право вывести окно вперёд передаём сами.
        let _ = AllowSetForegroundWindow(ASFW_ANY);
        ShellExecuteExW(&mut info).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_clients() {
        let client = |id: &str, name| App::new(id.into(), name).and_then(|a| a.client);
        assert_eq!(client("Telegram.TelegramDesktop", "Telegram"), Some("telegram"));
        assert_eq!(client("Telegram.TelegramDesktop", "AyuGram"), Some("ayugram"));
        assert_eq!(client("AyuGram.AyuGramDesktop", ""), Some("ayugram"));
        assert_eq!(client("38833FF26BA1D.UnigramPreview_g9c9v27vpyspw!App", "Unigram"), Some("unigram"));
        assert_eq!(client("com.squirrel.slack.slack", "Slack"), None);
    }
}
