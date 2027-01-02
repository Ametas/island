//! Обновления с GitHub. Сеть живёт в отдельном коротком процессе: он загрузил свои библиотеки,
//! сделал дело и отдал всю память.

use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};
use windows::{
    core::*,
    Win32::{Foundation::*, Networking::WinHttp::*, Security::Cryptography::*, System::Threading::*},
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
const HOST: PCWSTR = w!("github.com");
const REPO: &str = "/Ametas/island/releases";
const MAX_SIZE: usize = 64 << 20;

fn parse(v: &str) -> Option<[u32; 3]> {
    let mut parts = v.split('.').map(|p| p.parse().ok());
    let v = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(v)
}

pub fn is_newer(v: &str) -> bool {
    parse(v).is_some_and(|new| parse(VERSION).is_some_and(|own| new > own))
}

// ---- Дочерний процесс -----------------------------------------------------------------------

struct Handle(*mut std::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

fn handle(h: *mut std::ffi::c_void) -> Result<Handle> {
    if h.is_null() { Err(Error::from_thread()) } else { Ok(Handle(h)) }
}

struct Answer {
    location: String,
    body: Vec<u8>,
}

fn get(path: &str, follow: bool) -> Result<Answer> {
    unsafe {
        let proxy = WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY;
        let session = handle(WinHttpOpen(w!("ostrov"), proxy, None, None, 0))?;
        WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 30_000)?;
        let connect = handle(WinHttpConnect(session.0, HOST, INTERNET_DEFAULT_HTTPS_PORT, 0))?;
        let path = HSTRING::from(path);
        let flags = WINHTTP_FLAG_SECURE;
        let request = handle(WinHttpOpenRequest(connect.0, w!("GET"), &path, None, None, std::ptr::null(), flags))?;
        if !follow {
            let off = WINHTTP_DISABLE_REDIRECTS.to_ne_bytes();
            WinHttpSetOption(Some(request.0), WINHTTP_OPTION_DISABLE_FEATURE, Some(&off))?;
        }
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;

        let (mut status, mut size) = (0u32, 4u32);
        let query = WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER;
        let out = Some((&raw mut status).cast());
        WinHttpQueryHeaders(request.0, query, None, out, &mut size, std::ptr::null_mut())?;
        let mut location = [0u16; 1024];
        let mut size = size_of_val(&location) as u32;
        let out = Some(location.as_mut_ptr().cast());
        let found = WinHttpQueryHeaders(request.0, WINHTTP_QUERY_LOCATION, None, out, &mut size, std::ptr::null_mut());
        let location = if found.is_ok() { String::from_utf16_lossy(&location[..size as usize / 2]) } else { String::new() };
        if status != if follow { 200 } else { 302 } {
            return Err(Error::new(E_FAIL, format!("GitHub ответил {status}")));
        }

        let mut body = Vec::new();
        let mut buf = vec![0u8; 64 << 10];
        while follow {
            let mut n = 0;
            WinHttpReadData(request.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n)?;
            if n == 0 {
                break;
            }
            body.extend_from_slice(&buf[..n as usize]);
            if body.len() > MAX_SIZE {
                return Err(Error::new(E_FAIL, "Файл слишком большой"));
            }
        }
        Ok(Answer { location, body })
    }
}

/// Последняя версия: страница релиза отвечает перенаправлением на её номер.
fn latest() -> Result<String> {
    let location = get(&format!("{REPO}/latest"), false)?.location;
    let tag = location.rsplit('/').next().unwrap_or("").trim_start_matches('v');
    parse(tag).map(|_| tag.into()).ok_or_else(|| Error::new(E_FAIL, "Непонятный номер версии"))
}

fn sha256(data: &[u8]) -> Result<String> {
    let mut hash = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut hash).ok()? };
    Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
}

fn download(version: &str, to: &Path) -> Result<()> {
    parse(version).ok_or_else(|| Error::new(E_INVALIDARG, "Непонятный номер версии"))?;
    let base = format!("{REPO}/download/v{version}/ostrov.exe");
    let sum = get(&format!("{base}.sha256"), true)?.body;
    let exe = get(&base, true)?.body;
    let want = String::from_utf8_lossy(&sum).split_whitespace().next().unwrap_or("").to_lowercase();
    if !exe.starts_with(b"MZ") || sha256(&exe)? != want {
        return Err(Error::new(E_FAIL, "Файл скачался с ошибкой"));
    }
    std::fs::write(to, exe).map_err(Error::from)
}

/// Режимы командной строки дочернего процесса. `true` — это был он.
pub fn child(args: &[String]) -> bool {
    let result = match args {
        [a] if a == "--check" => latest(),
        [a, version] if a == "--download" => {
            sibling("new").and_then(|to| download(version, &to)).map(|_| version.clone())
        }
        _ => return false,
    };
    match result {
        Ok(s) => println!("ok {s}"),
        Err(e) => println!("err {}", e.message()),
    }
    true
}

// ---- Сам островок ---------------------------------------------------------------------------

/// Запускает свой же exe в одном из служебных режимов и возвращает его вывод.
pub fn run_child(args: &[&str]) -> std::result::Result<Vec<u8>, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let out = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW.0)
        .output()
        .map_err(|e| e.to_string())?;
    Ok(out.stdout)
}

fn ask(args: &[&str]) -> std::result::Result<String, String> {
    let out = run_child(args)?;
    let text = String::from_utf8_lossy(&out);
    match text.trim().split_once(' ') {
        Some(("ok", s)) => Ok(s.into()),
        Some(("err", s)) => Err(s.into()),
        _ => Err("Проверка не запустилась".into()),
    }
}

pub fn check() -> std::result::Result<String, String> {
    ask(&["--check"])
}

/// Скачивает версию и ставит её на место текущего exe. Запустить её должен вызывающий.
pub fn install(version: &str) -> std::result::Result<PathBuf, String> {
    ask(&["--download", version])?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let new = sibling("new").map_err(|e| e.message())?;
    swap(&new, &exe).map_err(|e| e.to_string())?;
    Ok(exe)
}

/// `ostrov.exe` → `ostrov.<tag>.exe` рядом с ним.
fn sibling(tag: &str) -> Result<PathBuf> {
    Ok(std::env::current_exe().map_err(Error::from)?.with_extension(format!("{tag}.exe")))
}

/// Ставит `new` на место `target`. Работающий exe нельзя перезаписать, но можно переименовать.
pub fn swap(new: &Path, target: &Path) -> std::io::Result<()> {
    let old = target.with_extension("old.exe");
    let _ = std::fs::remove_file(&old);
    let had = target.exists();
    if had {
        std::fs::rename(target, &old)?;
    }
    std::fs::rename(new, target).inspect_err(|_| {
        // Не вышло: возвращаем как было.
        if had {
            let _ = std::fs::rename(&old, target);
        }
    })
}

/// Запускает `exe`, который дождётся нашего завершения.
pub fn start_after_us(exe: &Path) -> bool {
    Command::new(exe).args(["--after", &std::process::id().to_string()]).spawn().is_ok()
}

/// Ждёт завершения прежнего процесса и убирает его файл.
pub fn finish(args: &[String]) {
    if let [flag, pid] = args {
        if let (true, Ok(pid)) = (flag == "--after", pid.parse()) {
            wait_exit(pid, 10_000);
        }
    }
    if let Ok(old) = sibling("old") {
        let _ = std::fs::remove_file(old);
    }
}

pub fn wait_exit(pid: u32, ms: u32) {
    unsafe {
        if let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            WaitForSingleObject(h, ms);
            let _ = CloseHandle(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions() {
        assert!(is_newer("99.0.0"));
        assert!(!is_newer(VERSION) && !is_newer("0.0.9") && !is_newer("x") && !is_newer("99.0"));
        assert!(parse("0.10.0") > parse("0.9.9"));
        assert_eq!(parse("1.2.3/../x"), None);
    }

    #[test]
    fn swap_keeps_old_and_rolls_back() {
        let dir = std::env::temp_dir().join(format!("ostrov-swap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (new, exe) = (dir.join("a.new.exe"), dir.join("a.exe"));
        let read = |p: &Path| std::fs::read_to_string(p).unwrap();
        std::fs::write(&exe, "1").unwrap();
        std::fs::write(&new, "2").unwrap();
        swap(&new, &exe).unwrap();
        assert_eq!((read(&exe), read(&dir.join("a.old.exe"))), ("2".into(), "1".into()));
        assert!(swap(&new, &exe).is_err(), "нового файла уже нет");
        assert_eq!(read(&exe), "2");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn hashes() {
        assert_eq!(sha256(b"abc").unwrap(), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    /// Ходит в интернет, поэтому только в CI: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn github_answers() {
        let v = latest().unwrap();
        println!("последняя версия: {v}");
        let exe = get(&format!("{REPO}/download/v{v}/ostrov.exe"), true).unwrap().body;
        assert!(exe.starts_with(b"MZ") && exe.len() > 100_000);
        assert!(get(&format!("{REPO}/download/v0.0.0/ostrov.exe"), true).is_err());
    }
}
