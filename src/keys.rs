//! Сочетания клавиш: хранение, названия, проверка.

pub const ALT: u8 = 1;
pub const CTRL: u8 = 2;
pub const SHIFT: u8 = 4;
pub const WIN: u8 = 8;

/// Биты модификаторов совпадают с MOD_* из WinAPI.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Combo {
    pub mods: u8,
    pub key: u16,
}

const SPACE: u16 = 0x20;
const PRINT: u16 = 0x2C;
const TILDE: u16 = 0xC0;

/// По умолчанию: поиск, закрепление окна, терминал, скриншот.
pub const DEFAULTS: [Combo; 4] = [
    Combo { mods: ALT, key: SPACE },
    Combo { mods: WIN | CTRL, key: b'T' as u16 },
    Combo { mods: ALT, key: TILDE },
    Combo { mods: CTRL, key: PRINT },
];
/// Сочетания «Ножниц».
pub const SNIPPING: [Combo; 2] = [Combo { mods: 0, key: PRINT }, Combo { mods: WIN | SHIFT, key: b'S' as u16 }];

impl Combo {
    pub fn pack(self) -> u32 {
        (self.mods as u32) << 16 | self.key as u32
    }

    pub fn unpack(v: u32) -> Self {
        Self { mods: (v >> 16) as u8 & 15, key: v as u16 }
    }

    /// Клавиша, которую не жалко забрать у всех программ: с модификатором либо из служебных.
    pub fn is_allowed(self) -> bool {
        let function = (0x70..=0x87).contains(&self.key) || matches!(self.key, PRINT | 0x13 | 0x91);
        let system = self.mods == WIN && self.key == b'L' as u16 || self.mods == ALT && matches!(self.key, 0x09 | 0x73);
        self.key != 0 && !system && (function || self.mods & !SHIFT != 0)
    }

    pub fn name(self) -> String {
        let mut out = String::new();
        for (bit, name) in [(WIN, "Win"), (CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, "Shift")] {
            if self.mods & bit != 0 {
                out += name;
                out += " + ";
            }
        }
        out + &key_name(self.key)
    }
}

fn key_name(key: u16) -> String {
    let s = match key {
        0x08 => "Backspace",
        0x09 => "Tab",
        0x0D => "Enter",
        0x13 => "Pause",
        0x14 => "Caps Lock",
        SPACE => "Пробел",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "←",
        0x26 => "↑",
        0x27 => "→",
        0x28 => "↓",
        PRINT => "PrtSc",
        0x2D => "Ins",
        0x2E => "Del",
        0x91 => "Scroll Lock",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        TILDE => "~",
        0xDB => "[",
        0xDC | 0xE2 => "\\",
        0xDD => "]",
        0xDE => "'",
        0x6A => "Num *",
        0x6B => "Num +",
        0x6D => "Num -",
        0x6E => "Num .",
        0x6F => "Num /",
        0x30..=0x39 | 0x41..=0x5A => return (key as u8 as char).to_string(),
        0x60..=0x69 => return format!("Num {}", key - 0x60),
        0x70..=0x87 => return format!("F{}", key - 0x6F),
        _ => return format!("клавиша {key}"),
    };
    s.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_and_storage() {
        let names = DEFAULTS.map(Combo::name);
        assert_eq!(names, ["Alt + Пробел", "Win + Ctrl + T", "Alt + ~", "Ctrl + PrtSc"]);
        assert_eq!(SNIPPING.map(Combo::name), ["PrtSc", "Win + Shift + S"]);
        for c in DEFAULTS {
            assert_eq!(Combo::unpack(c.pack()), c);
            assert!(c.is_allowed());
        }
    }

    #[test]
    fn refuses_keys_needed_for_typing() {
        let c = |mods, key: u8| Combo { mods, key: key as u16 }.is_allowed();
        assert!(!c(0, b'A') && !c(SHIFT, b'A') && !c(0, 0x20));
        assert!(!c(ALT, 0x09) && !c(ALT, 0x73) && !c(WIN, b'L'), "Alt+Tab, Alt+F4 и Win+L остаются системе");
        assert!(c(0, 0x78) && c(CTRL, b'A') && c(SHIFT, 0x2C));
    }
}
