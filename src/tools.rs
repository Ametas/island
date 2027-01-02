//! Мелкие инструменты: горячие клавиши, закрепление окон, запрет сна, буфер обмена, браузер.

use crate::{client::launch, hook::Hook};
use std::{os::windows::process::CommandExt, process::Command};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::Dwm::*,
        System::{DataExchange::*, Memory::*, Power::*},
        UI::{Input::KeyboardAndMouse::*, Shell::*, WindowsAndMessaging::*},
    },
};

pub const SEARCH_KEY: usize = 0;
pub const PIN_KEY: usize = 1;
pub const TERMINAL_KEY: usize = 2;
pub const SHOT_KEY: usize = 3;

#[derive(Default)]
pub struct Hotkeys {
    have: [bool; 4],
    /// Запасной путь для Win + Ctrl + T, если обычная регистрация не удалась.
    hook: Option<Hook>,
}

impl Hotkeys {
    /// Приводит регистрацию к желаемой. Возвращает клавиши, которые заняты другой программой.
    pub fn sync(&mut self, hwnd: HWND, want: [bool; 4]) -> [bool; 4] {
        let keys = [
            (MOD_ALT, VK_SPACE),
            (MOD_WIN | MOD_CONTROL, VK_T),
            (MOD_ALT, VK_OEM_3),
            (MOD_CONTROL, VK_SNAPSHOT),
        ];
        let mut busy = [false; 4];
        for (i, (mods, key)) in keys.into_iter().enumerate() {
            unsafe {
                let hooked = i == PIN_KEY && self.hook.is_some();
                if want[i] && !self.have[i] && !hooked {
                    self.have[i] = RegisterHotKey(Some(hwnd), i as i32, mods | MOD_NOREPEAT, key.0 as u32).is_ok();
                    if !self.have[i] && i == PIN_KEY {
                        self.hook = Hook::new(hwnd, PIN_KEY);
                    }
                    busy[i] = !self.have[i] && !(i == PIN_KEY && self.hook.is_some());
                } else if !want[i] && hooked {
                    self.hook = None;
                } else if !want[i] && self.have[i] {
                    let _ = UnregisterHotKey(Some(hwnd), i as i32);
                    self.have[i] = false;
                }
            }
        }
        busy
    }
}

/// Скриншот делает отдельный процесс, см. `shot`.
pub fn screenshot() {
    if let Ok(exe) = std::env::current_exe() {
        unsafe {
            let _ = AllowSetForegroundWindow(ASFW_ANY);
        }
        let _ = Command::new(exe).arg("--shot").spawn();
    }
}

/// Новое окно Windows Terminal. `false` — его нет в системе.
pub fn terminal() -> bool {
    launch("wt.exe")
}

/// Не даёт уснуть компьютеру и погаснуть экрану, пока включено. Снимается само при выходе.
pub fn keep_awake(on: bool) {
    let extra = if on { ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED } else { EXECUTION_STATE(0) };
    unsafe {
        SetThreadExecutionState(ES_CONTINUOUS | extra);
    }
}

pub enum Pin {
    On(String),
    Off(String),
    /// Окно запущено от администратора: Windows не даёт им управлять.
    Denied(String),
}

fn is_topmost(w: HWND) -> bool {
    unsafe { GetWindowLongPtrW(w, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0 }
}

/// Закрепляет активное окно поверх остальных или открепляет.
pub fn toggle_pin(own: HWND) -> Option<Pin> {
    unsafe {
        let w = GetAncestor(GetForegroundWindow(), GA_ROOT);
        if w.is_invalid() || w == own || w == GetDesktopWindow() || w == GetShellWindow() {
            return None;
        }
        let mut class = [0u16; 64];
        let n = GetClassNameW(w, &mut class) as usize;
        if ["WorkerW", "Shell_TrayWnd", "Windows.UI.Core.CoreWindow"].contains(&&*String::from_utf16_lossy(&class[..n])) {
            return None;
        }
        let mut title = [0u16; 256];
        let n = GetWindowTextW(w, &mut title) as usize;
        let title = String::from_utf16_lossy(&title[..n]);
        let on = !is_topmost(w);
        let after = if on { HWND_TOPMOST } else { HWND_NOTOPMOST };
        let _ = SetWindowPos(w, Some(after), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        if is_topmost(w) != on {
            return Some(Pin::Denied(title));
        }
        // Цветная рамка закреплённого окна. Windows 10 её не умеет, тогда останется без неё.
        let color: u32 = if on { 0x00ED_A329 } else { DWMWA_COLOR_DEFAULT };
        let _ = DwmSetWindowAttribute(w, DWMWA_BORDER_COLOR, (&raw const color).cast(), 4);
        Some(if on { Pin::On(title) } else { Pin::Off(title) })
    }
}

const CF_TEXT: u32 = 13; // CF_UNICODETEXT

pub fn copy(hwnd: HWND, s: &str) -> Result<()> {
    unsafe {
        OpenClipboard(Some(hwnd))?;
        let put = || -> Result<()> {
            EmptyClipboard()?;
            let text: Vec<u16> = s.encode_utf16().chain([0]).collect();
            let h = GlobalAlloc(GMEM_MOVEABLE, text.len() * 2)?;
            let p = GlobalLock(h).cast::<u16>();
            if p.is_null() {
                return Err(Error::from_thread());
            }
            p.copy_from_nonoverlapping(text.as_ptr(), text.len());
            let _ = GlobalUnlock(h);
            // После успеха память принадлежит системе.
            SetClipboardData(CF_TEXT, Some(HANDLE(h.0)))?;
            Ok(())
        };
        let done = put();
        let _ = CloseClipboard();
        done
    }
}

pub fn paste(hwnd: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let read = || {
            let h = HGLOBAL(GetClipboardData(CF_TEXT).ok()?.0);
            let p = GlobalLock(h).cast::<u16>();
            if p.is_null() {
                return None;
            }
            let max = (GlobalSize(h) / 2).min(4096);
            let text = std::slice::from_raw_parts(p, max);
            let len = text.iter().position(|&c| c == 0).unwrap_or(max);
            let s = String::from_utf16_lossy(&text[..len]);
            let _ = GlobalUnlock(h);
            Some(s)
        };
        let s = read();
        let _ = CloseClipboard();
        s
    }
}

/// Путь к браузеру по умолчанию.
fn browser() -> Option<String> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe {
        let out = Some(PWSTR(buf.as_mut_ptr()));
        AssocQueryStringW(ASSOCF_NONE, ASSOCSTR_EXECUTABLE, w!("https"), w!("open"), out, &mut len).ok().ok()?;
    }
    Some(String::from_utf16_lossy(&buf[..len.saturating_sub(1) as usize]))
}

/// Аргументы, с которыми браузер ищет своей поисковой системой. `None` — так не умеет.
fn search_args(exe: &str, query: &str) -> Option<Vec<String>> {
    let name = exe.rsplit(['\\', '/']).next()?.to_lowercase();
    match name.as_str() {
        // Chromium понимает «? запрос» как поиск из адресной строки.
        "brave.exe" | "chrome.exe" | "msedge.exe" | "vivaldi.exe" | "chromium.exe" | "opera.exe" | "browser.exe"
        | "thorium.exe" => Some(vec![format!("? {query}")]),
        "firefox.exe" | "librewolf.exe" | "waterfox.exe" | "zen.exe" | "floorp.exe" => {
            Some(vec!["-search".into(), query.into()])
        }
        _ => None,
    }
}

/// Ищет в браузере по умолчанию его же поисковиком.
pub fn search(query: &str) {
    let started = browser().is_some_and(|exe| {
        search_args(&exe, query).is_some_and(|args| {
            unsafe {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
            }
            // CREATE_BREAKAWAY не нужен: браузер живёт сам по себе.
            Command::new(exe).args(args).creation_flags(0).spawn().is_ok()
        })
    });
    if !started {
        launch(&format!("https://www.google.com/search?q={}", crate::proxy::escape(query)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browser_arguments() {
        let brave = r"C:\Program Files\BraveSoftware\Brave-Browser\Application\brave.exe";
        // Запрос не превратится в ключ командной строки: перед ним всегда «? ».
        assert_eq!(search_args(brave, "--help").unwrap(), ["? --help"]);
        assert_eq!(search_args(r"C:\x\Firefox.exe", "a b").unwrap(), ["-search", "a b"]);
        assert!(search_args(r"C:\x\other.exe", "a").is_none());
    }
}
