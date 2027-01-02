//! Перехват сочетаний, которые Windows уже забрала себе (Win + Ctrl + T в новых сборках).
//! Живёт в своём потоке: через него проходит каждое нажатие, и ждать отрисовку оно не должно.

use std::sync::atomic::{AtomicIsize, Ordering};
use windows::Win32::{
    Foundation::*,
    System::Threading::GetCurrentThreadId,
    UI::{Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

/// Окно, которому сообщаем о нажатии, и номер сочетания для WM_HOTKEY.
static TARGET: AtomicIsize = AtomicIsize::new(0);
static HOTKEY: AtomicIsize = AtomicIsize::new(0);

pub struct Hook {
    thread: u32,
}

impl Hook {
    /// Ловит Win + Ctrl + T. `None` — перехват поставить не удалось.
    pub fn new(hwnd: HWND, id: usize) -> Option<Self> {
        TARGET.store(hwnd.0 as isize, Ordering::Relaxed);
        HOTKEY.store(id as isize, Ordering::Relaxed);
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
        rx.recv().ok().flatten().map(|thread| Self { thread })
    }
}

impl Drop for Hook {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0));
        }
    }
}

fn down(key: VIRTUAL_KEY) -> bool {
    unsafe { GetAsyncKeyState(key.0 as i32) < 0 }
}

unsafe extern "system" fn callback(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let info = &*(lp.0 as *const KBDLLHOOKSTRUCT);
    if code == HC_ACTION as i32 && info.vkCode == VK_T.0 as u32 && wp.0 as u32 == WM_KEYDOWN {
        let win = down(VK_LWIN) || down(VK_RWIN);
        if win && down(VK_CONTROL) && !down(VK_MENU) && !down(VK_SHIFT) {
            let target = HWND(TARGET.load(Ordering::Relaxed) as _);
            let _ = PostMessageW(Some(target), WM_HOTKEY, WPARAM(HOTKEY.load(Ordering::Relaxed) as usize), LPARAM(0));
            // Windows не увидела букву и решила бы, что нажали один Win: пустая клавиша
            // не даёт открыться «Пуску».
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
