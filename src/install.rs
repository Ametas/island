//! Установка в папку, ярлык в «Пуске», запись в «Приложениях» и удаление. Без прав администратора.

use crate::{banners::Banners, update};
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        System::{Com::*, Registry::*, Threading::CREATE_NO_WINDOW},
        UI::{Shell::*, WindowsAndMessaging::*},
    },
};

const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Ostrov";
const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const OWN: &str = r"Software\Ostrov";
const EXE: &str = "ostrov.exe";

pub fn default_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA").map_or_else(std::env::temp_dir, PathBuf::from);
    base.join("Programs").join("Ostrov")
}

fn link() -> Option<PathBuf> {
    let base = PathBuf::from(std::env::var_os("APPDATA")?);
    Some(base.join(r"Microsoft\Windows\Start Menu\Programs").join("Островок.lnk"))
}

pub fn set_str(key: &str, name: &str, value: &str) -> Result<()> {
    let value: Vec<u16> = value.encode_utf16().chain([0]).collect();
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let (data, size) = (Some(value.as_ptr().cast()), value.len() as u32 * 2);
    unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, &key, &name, REG_SZ.0, data, size).ok() }
}

pub fn get_str(key: &str, name: &str) -> Option<String> {
    let mut buf = vec![0u16; 8192];
    let mut size = buf.len() as u32 * 2;
    let (key, name) = (HSTRING::from(key), HSTRING::from(name));
    let out = Some(buf.as_mut_ptr().cast());
    unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, &name, RRF_RT_REG_SZ, None, out, Some(&mut size)).ok().ok()? };
    Some(String::from_utf16_lossy(&buf[..(size as usize / 2).saturating_sub(1)]))
}

/// Установлена ли именно эта копия.
pub fn is_installed() -> bool {
    let dir = get_str(UNINSTALL, "InstallLocation").map(PathBuf::from);
    let own = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    dir.is_some() && dir == own
}

/// После обновления в «Приложениях» должен быть новый номер версии.
pub fn refresh_version() {
    if is_installed() {
        let _ = set_str(UNINSTALL, "DisplayVersion", update::VERSION);
    }
}

/// Закрывает работающий островок и ждёт, пока он отпустит свой файл.
fn close_running() {
    unsafe {
        if let Ok(w) = FindWindowW(w!("OstrovWindow"), None) {
            let mut pid = 0;
            GetWindowThreadProcessId(w, Some(&mut pid));
            let _ = PostMessageW(Some(w), WM_CLOSE, WPARAM(0), LPARAM(0));
            update::wait_exit(pid, 5_000);
        }
    }
}

fn shortcut(exe: &Path, link: &Path) -> Result<()> {
    unsafe {
        let s: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        s.SetPath(&HSTRING::from(exe))?;
        s.SetDescription(w!("Островок"))?;
        s.cast::<IPersistFile>()?.Save(&HSTRING::from(link), true)
    }
}

pub fn install(dir: &Path) -> Result<PathBuf> {
    let io = |e: std::io::Error| Error::from(e);
    std::fs::create_dir_all(dir).map_err(io)?;
    let target = dir.join(EXE);
    let new = dir.join("ostrov.new.exe");
    std::fs::copy(std::env::current_exe().map_err(io)?, &new).map_err(io)?;
    close_running();
    update::swap(&new, &target).map_err(io)?;
    let _ = std::fs::remove_file(target.with_extension("old.exe"));

    let exe = target.display().to_string();
    for (name, value) in [
        ("DisplayName", "Островок"),
        ("DisplayVersion", update::VERSION),
        ("Publisher", "Ametas"),
        ("InstallLocation", &dir.display().to_string()),
        ("DisplayIcon", &exe),
        ("UninstallString", &format!("\"{exe}\" --uninstall")),
    ] {
        set_str(UNINSTALL, name, value)?;
    }
    for name in ["NoModify", "NoRepair"] {
        crate::banners::set(UNINSTALL, name, 1);
    }
    if let Some(link) = link() {
        shortcut(&target, &link)?;
    }
    // Автозапуск, настроенный для копии из «Загрузок», переводим на установленную.
    if get_str(RUN, "Ostrov").is_some() {
        set_str(RUN, "Ostrov", &format!("\"{exe}\""))?;
    }
    Ok(target)
}

pub fn pick_folder(hwnd: HWND) -> Option<PathBuf> {
    unsafe {
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        d.SetOptions(FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        d.SetTitle(w!("Куда установить Островок")).ok()?;
        d.Show(Some(hwnd)).ok()?;
        let name = d.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let dir = PathBuf::from(name.to_string().ok()?);
        CoTaskMemFree(Some(name.0.cast()));
        // Своя подпапка: при удалении не придётся гадать, где чьи файлы.
        let own = dir.file_name().is_some_and(|n| n.eq_ignore_ascii_case("ostrov"));
        Some(if own { dir } else { dir.join("Ostrov") })
    }
}

/// Удаляет всё, что установили. Файлы трогаем только свои, папку — только если она опустела.
pub fn uninstall() {
    let text = w!("Удалить Островок вместе с настройками?");
    unsafe {
        if MessageBoxW(None, text, w!("Островок"), MB_YESNO | MB_ICONQUESTION) != IDYES {
            return;
        }
    }
    close_running();
    // Возвращаем баннеры Telegram, если их выключали мы.
    Banners::default().set_hidden(false);
    crate::banners::delete(RUN, "Ostrov");
    for key in [UNINSTALL, OWN] {
        unsafe {
            let _ = RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(key));
        }
    }
    if let Some(link) = link() {
        let _ = std::fs::remove_file(link);
    }
    if let Ok(exe) = std::env::current_exe() {
        remove_later(&exe);
    }
}

/// Работающий exe не может удалить себя сам, это сделает cmd через пару секунд.
fn remove_later(exe: &Path) {
    let Some(dir) = exe.parent() else { return };
    // Путь передаём переменными окружения: символы вроде & и % в нём не станут командами.
    let _ = Command::new("cmd.exe")
        .raw_arg(r#"/v:on /d /c "ping -n 3 127.0.0.1 >nul & del /q "!OSTROV_EXE!" & rmdir "!OSTROV_DIR!"""#)
        .env("OSTROV_EXE", exe)
        .env("OSTROV_DIR", dir)
        .current_dir(std::env::temp_dir())
        .creation_flags(CREATE_NO_WINDOW.0)
        .spawn();
}
