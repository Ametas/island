//! Отключение баннеров Windows для клиентов Telegram. Перехватить чужой баннер нельзя, поэтому
//! меняем ту же настройку, что и переключатель «Показывать баннеры» в Параметрах: уведомление
//! тихо ложится в центр уведомлений, откуда его и читает островок.

use crate::client::client_of;
use windows::{core::*, Win32::System::Registry::*};

const SETTINGS: &str = r"Software\Microsoft\Windows\CurrentVersion\Notifications\Settings";
/// Здесь включённость режима (значение по умолчанию) и список того, что поменяли мы сами.
const OWN: &str = r"Software\Ostrov\HiddenBanners";
const SHOW: &str = "ShowBanner";

pub struct Banners {
    settings: String,
    own: String,
}

impl Default for Banners {
    fn default() -> Self {
        Self { settings: SETTINGS.into(), own: OWN.into() }
    }
}

pub fn get(key: &str, name: &str) -> Option<u32> {
    let (mut value, mut size) = (0u32, 4u32);
    unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            RRF_RT_REG_DWORD,
            None,
            Some((&raw mut value).cast()),
            Some(&mut size),
        )
        .is_ok()
        .then_some(value)
    }
}

pub fn set(key: &str, name: &str, value: u32) -> bool {
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    unsafe {
        RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, REG_DWORD.0, Some((&raw const value).cast()), 4).is_ok()
    }
}

pub fn delete(key: &str, name: &str) {
    unsafe {
        let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(key), &HSTRING::from(name));
    }
}

fn subkeys(key: &str) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(key), None, KEY_READ, &mut h).is_err() {
            return out;
        }
        let mut buf = [0u16; 256];
        loop {
            let mut len = buf.len() as u32;
            let name = Some(PWSTR(buf.as_mut_ptr()));
            if RegEnumKeyExW(h, out.len() as u32, name, &mut len, None, None, None, None).is_err() {
                break;
            }
            out.push(String::from_utf16_lossy(&buf[..len as usize]));
        }
        let _ = RegCloseKey(h);
    }
    out
}

impl Banners {
    pub fn hidden(&self) -> bool {
        get(&self.own, "") == Some(1)
    }

    /// Включает или выключает режим для всех клиентов, о которых знает Windows.
    pub fn set_hidden(&self, on: bool) {
        set(&self.own, "", on as u32);
        for id in subkeys(&self.settings) {
            if on && client_of(&id).is_some() {
                self.hide(&id);
            } else if !on && get(&self.own, &id).is_some() {
                // Возвращаем только своё: отключённое самим пользователем не трогаем.
                delete(&format!(r"{}\{id}", self.settings), SHOW);
                delete(&self.own, &id);
            }
        }
    }

    /// Пришло уведомление от `id`: если режим включён, дальше оно будет без баннера.
    pub fn seen(&self, id: &str) {
        if self.hidden() && !id.is_empty() {
            self.hide(id);
        }
    }

    fn hide(&self, id: &str) {
        let key = format!(r"{}\{id}", self.settings);
        if get(&key, SHOW) != Some(0) && set(&key, SHOW, 0) {
            set(&self.own, id, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hides_and_restores_only_own_changes() {
        let root = format!(r"Software\OstrovTest{}", std::process::id());
        let b = Banners { settings: format!(r"{root}\Settings"), own: format!(r"{root}\Own") };
        let key = |id: &str| format!(r"{}\{id}", b.settings);
        set(&key("AyuGram.Desktop"), "Other", 7);
        set(&key("Telegram.TelegramDesktop"), SHOW, 0);
        set(&key("Slack"), "Other", 7);

        b.seen("AyuGram.Desktop");
        assert_eq!(get(&key("AyuGram.Desktop"), SHOW), None, "режим выключен");

        b.set_hidden(true);
        b.seen("64Gram");
        assert!(b.hidden());
        assert_eq!(get(&key("AyuGram.Desktop"), SHOW), Some(0));
        assert_eq!(get(&key("64Gram"), SHOW), Some(0));
        assert_eq!(get(&key("Slack"), SHOW), None);

        b.set_hidden(false);
        assert!(!b.hidden());
        assert_eq!(get(&key("AyuGram.Desktop"), SHOW), None);
        assert_eq!(get(&key("AyuGram.Desktop"), "Other"), Some(7));
        assert_eq!(get(&key("64Gram"), SHOW), None);
        assert_eq!(get(&key("Telegram.TelegramDesktop"), SHOW), Some(0), "было выключено до нас");
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(root));
        }
    }
}
