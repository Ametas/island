//! Полоска ярлыков под раскрытым островком. Иконки и окно выбора файла берёт на себя отдельный
//! короткий процесс: вместе с ними грузится пол-оболочки Windows, островку она ни к чему.

use crate::{install, model::DOCK_MAX, update};
use std::{io::Write, path::Path};
use windows::{
    core::*,
    Win32::{
        Foundation::*,
        Graphics::Gdi::*,
        System::Com::*,
        UI::{HiDpi::*, Shell::*},
    },
};

const KEY: &str = r"Software\Ostrov";
const NAME: &str = "Dock";

/// Иконки всех ярлыков: BGRA с умноженной прозрачностью, сторона `px`.
#[derive(Clone, Default)]
pub struct Icons {
    pub px: u32,
    pub images: Vec<Option<Vec<u8>>>,
}

pub fn load() -> Vec<String> {
    // «|» в путях Windows не бывает.
    let saved = install::get_str(KEY, NAME).unwrap_or_default();
    saved.split('|').filter(|p| !p.is_empty()).take(DOCK_MAX).map(Into::into).collect()
}

pub fn save(items: &[String]) {
    let _ = install::set_str(KEY, NAME, &items.join("|"));
}

/// Имя для меню: файл без папки и расширения.
pub fn title(path: &str) -> String {
    let p = Path::new(path);
    p.file_stem().or(p.file_name()).map_or_else(|| path.into(), |n| n.to_string_lossy().into_owned())
}

/// Пути из перетаскивания.
pub fn dropped(h: HDROP) -> Vec<String> {
    unsafe {
        let count = DragQueryFileW(h, u32::MAX, None).min(DOCK_MAX as u32);
        let paths = (0..count).map(|i| {
            let mut buf = vec![0u16; DragQueryFileW(h, i, None) as usize + 1];
            let n = DragQueryFileW(h, i, Some(&mut buf)) as usize;
            String::from_utf16_lossy(&buf[..n])
        });
        let paths = paths.collect();
        DragFinish(h);
        paths
    }
}

// ---- Сторона островка -----------------------------------------------------------------------

pub fn fetch_icons(px: u32) -> Icons {
    let bytes = update::run_child(&["--icons", &px.to_string()]).unwrap_or_default();
    Icons { px, images: split(&bytes, px) }
}

fn split(bytes: &[u8], px: u32) -> Vec<Option<Vec<u8>>> {
    let size = (px * px * 4) as usize;
    let mut out = Vec::new();
    let mut rest = bytes;
    while let Some((&ok, tail)) = rest.split_first() {
        if ok == 0 {
            out.push(None);
            rest = tail;
        } else if tail.len() >= size {
            out.push(Some(tail[..size].to_vec()));
            rest = &tail[size..];
        } else {
            break;
        }
    }
    out
}

pub fn pick() -> Option<String> {
    let out = update::run_child(&["--pick"]).ok()?;
    Some(String::from_utf8(out).ok()?.trim().to_string()).filter(|p| !p.is_empty())
}

// ---- Дочерний процесс -----------------------------------------------------------------------

/// `true` — это был один из наших режимов.
pub fn child(args: &[String]) -> bool {
    unsafe {
        match args {
            [a, px] if a == "--icons" => {
                let px = px.parse().unwrap_or(32u32).clamp(16, 256);
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                let mut out = std::io::stdout().lock();
                for path in load() {
                    let _ = match icon(&path, px) {
                        Ok(image) => out.write_all(&[1]).and_then(|_| out.write_all(&image)),
                        Err(_) => out.write_all(&[0]),
                    };
                }
                let _ = out.flush();
            }
            [a] if a == "--pick" => {
                let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
                if let Ok(path) = dialog() {
                    println!("{path}");
                }
            }
            _ => return false,
        }
    }
    true
}

unsafe fn icon(path: &str, px: u32) -> Result<Vec<u8>> {
    let factory: IShellItemImageFactory = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
    let bitmap = factory.GetImage(SIZE { cx: px as i32, cy: px as i32 }, SIIGBF_ICONONLY)?;
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: px as i32,
            biHeight: -(px as i32),
            biPlanes: 1,
            biBitCount: 32,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut out = vec![0u8; (px * px * 4) as usize];
    let dc = CreateCompatibleDC(None);
    let lines = GetDIBits(dc, bitmap, 0, px, Some(out.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);
    let _ = DeleteDC(dc);
    let _ = DeleteObject(bitmap.into());
    if lines == 0 {
        return Err(E_FAIL.into());
    }
    // У старых иконок прозрачности нет вовсе: нули значат «непрозрачно».
    if out.chunks_exact(4).all(|p| p[3] == 0) {
        out.chunks_exact_mut(4).for_each(|p| p[3] = 255);
    }
    Ok(out)
}

unsafe fn dialog() -> Result<String> {
    let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
    // Сам ярлык, а не программа за ним: в ярлыке могут быть параметры запуска.
    d.SetOptions(FOS_FORCEFILESYSTEM | FOS_NODEREFERENCELINKS | FOS_FILEMUSTEXIST)?;
    d.SetTitle(w!("Добавить ярлык в Островок"))?;
    if let Some(data) = std::env::var_os("ProgramData") {
        let menu = Path::new(&data).join(r"Microsoft\Windows\Start Menu\Programs");
        if let Ok(folder) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(menu.as_path()), None) {
            let _ = d.SetDefaultFolder(&folder);
        }
    }
    d.Show(None)?;
    let name = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
    let path = name.to_string().map_err(|_| Error::from(E_FAIL));
    CoTaskMemFree(Some(name.0.cast()));
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titles() {
        assert_eq!(title(r"C:\ProgramData\x\Visual Studio Code.lnk"), "Visual Studio Code");
        assert_eq!(title(r"D:\"), r"D:\");
    }

    #[test]
    fn icon_stream() {
        let image = vec![7u8; 16];
        let mut bytes = vec![1];
        bytes.extend(&image);
        bytes.push(0);
        bytes.push(1);
        bytes.extend(&image[..5]);
        // Оборванный конец не превращается в битую иконку.
        assert_eq!(split(&bytes, 2), [Some(image), None]);
    }

    #[test]
    fn reads_real_icon() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let exe = std::env::var("WINDIR").unwrap() + r"\System32\notepad.exe";
            let image = icon(&exe, 48).unwrap();
            assert_eq!(image.len(), 48 * 48 * 4);
            assert!(image.chunks(4).any(|p| p[3] > 200), "иконка не пустая");
            assert!(icon(r"C:\нет такого файла.exe", 48).is_err());
        }
    }
}
