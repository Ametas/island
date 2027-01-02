//! Перехват сочетаний, которые Windows уже забрала себе, и запись нового сочетания в настройках.
//! Живёт в своём потоке: через него проходит каждое нажатие, и ждать отрисовку оно не должно.

use crate::keys::{Combo, ALT, CTRL, SHIFT, WIN};
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering::Relaxed};
use windows::Win32::{
    Foundation::*,
    System::Threading::GetCurrentThreadId,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// Нажали сочетание во время записи: в wParam оно само, см. `Combo::pack`.
pub const WM_RECORDED: u32 = WM_APP + 2;
const SLOTS: usize = 6;

/// Окно, которому сообщаем о нажатиях.
static TARGET: AtomicIsize = AtomicIsize::new(0);
/// Что ловим (0 — ничего) и какой номер отдать в WM_HOTKEY.
static WATCHED: [(AtomicU32, AtomicU32); SLOTS] = [const { (AtomicU32::new(0), AtomicU32::new(0)) }; SLOTS];
static RECORDING: AtomicBool = AtomicBool::new(false);

#[derive(Default)]
pub struct Hook {
    thread: Option<u32>,
}

impl Hook {
    /// Ставит или снимает перехват. Возвращает `false`, если поставить не удалось.
    pub fn set(&mut self, hwnd: HWND, watched: &[(Combo, usize)], recording: bool) -> bool {
        TARGET.store(hwnd.0 as isize, Relaxed);
        for (i, (combo, id)) in WATCHED.iter().enumerate() {
            let new = watched.get(i);
            id.store(new.map_or(0, |n| n.1 as u32), Relaxed);
            combo.store(new.map_or(0, |n| n.0.pack()), Relaxed);
        }
        RECORDING.store(recording, Relaxed);
        if watched.is_empty() && !recording {
            self.stop();
        } else if self.thread.is_none() {
            self.thread = start();
        }
        self.thread.is_some() || watched.is_empty()
    }

    fn stop(&mut self) {
        if let Some(thread) = self.thread.take() {
            unsafe {
                let _ = PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0));
            }
        }
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        self.stop();
    }
}

fn start() -> Option<u32> {
    let (tx, rx) = std::sync::mpsc::channel();
    let run = move || unsafe {
        let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(callback), None, 0);
        let _ = tx.send(hook.is_ok().then(|| GetCurrentThreadId()));
        let Ok(hook) = hook else { return };
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {}
        let _ = UnhookWindowsHookEx(hook);
    };
    std::thread::Builder::new().name("keys".into()).stack_size(128 * 1024).spawn(run).ok()?;
    rx.recv().ok().flatten()
}

fn mods() -> u8 {
    let down = |key: VIRTUAL_KEY| unsafe { GetAsyncKeyState(key.0 as i32) < 0 };
    [(ALT, down(VK_MENU)), (CTRL, down(VK_CONTROL)), (SHIFT, down(VK_SHIFT)), (WIN, down(VK_LWIN) || down(VK_RWIN))]
        .into_iter()
        .fold(0, |m, (bit, on)| if on { m | bit } else { m })
}

unsafe extern "system" fn callback(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let info = &*(lp.0 as *const KBDLLHOOKSTRUCT);
    let pressed = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
    // Сами модификаторы: Shift, Ctrl, Alt с их левыми и правыми вариантами и Win.
    let modifier = matches!(info.vkCode, 0x10..=0x12 | 0x5B | 0x5C | 0xA0..=0xA5) || info.vkCode == 0xFF;
    if code == HC_ACTION as i32 && pressed && !modifier {
        let combo = Combo { mods: mods(), key: info.vkCode as u16 };
        let found = if RECORDING.load(Relaxed) {
            Some((WM_RECORDED, combo.pack()))
        } else {
            let hit = WATCHED.iter().find(|(c, _)| c.load(Relaxed) == combo.pack());
            hit.map(|(_, id)| (WM_HOTKEY, id.load(Relaxed)))
        };
        if let Some((msg, value)) = found {
            let target = HWND(TARGET.load(Relaxed) as _);
            let _ = PostMessageW(Some(target), msg, WPARAM(value as usize), LPARAM(0));
            // Windows не увидела клавишу и решила бы, что нажали один Win или Alt: пустое нажатие
            // не даёт открыться «Пуску» и меню.
            let input = INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT { wVk: VIRTUAL_KEY(0xFF), dwFlags: KEYEVENTF_KEYUP, ..Default::default() },
                },
            };
            SendInput(&[input], size_of::<INPUT>() as i32);
            return LRESULT(1);
        }
    }
    CallNextHookEx(None, code, wp, lp)
}
