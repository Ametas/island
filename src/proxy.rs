//! Активный сервер mihomo (Clash Verge Rev и другие оболочки): только чтение.
//! Ходим в его API через локальный канал Windows, поэтому пароль и порт не нужны.

use crate::{telegram::user_present, WM_WAKE};
use serde::{de::DeserializeOwned, de::IgnoredAny, Deserialize};
use std::{
    fs::OpenOptions,
    io::{Read, Write},
    os::windows::fs::OpenOptionsExt,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc,
    },
    thread::Thread,
    time::{Duration, Instant},
};
use windows::{
    core::*,
    Win32::{Foundation::*, Storage::FileSystem::*, UI::WindowsAndMessaging::PostMessageW},
};

/// Как часто обновляем данные и замеряем задержку: свёрнутый вид и раскрытый.
const REFRESH: [Duration; 2] = [Duration::from_secs(5), Duration::from_millis(1500)];
const TEST: [Duration; 2] = [Duration::from_secs(60), Duration::from_secs(10)];
const TEST_URL: &str = "http://www.gstatic.com/generate_204";
const OTHER_GROUPS: usize = 3;

pub type Country = [u8; 2];

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Delay {
    Unknown,
    Ms(u32),
    /// Сервер не ответил.
    Failed,
}

impl Delay {
    pub fn short(self) -> String {
        match self {
            Self::Unknown => "…".into(),
            Self::Ms(ms) => ms.to_string(),
            Self::Failed => "нет".into(),
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Proxy {
    pub name: String,
    pub country: Option<Country>,
    /// Протокол: VLESS, Hysteria2… Пусто, если mihomo его не сообщил.
    pub kind: String,
    pub group: String,
    pub mode: String,
    pub delay: Delay,
    pub tun: bool,
    pub connections: usize,
    pub received: u64,
    pub sent: u64,
    /// Остальные группы с ручным выбором: название и текущий сервер.
    pub others: Vec<(String, String)>,
}

// ---- API mihomo -----------------------------------------------------------------------------

#[derive(Deserialize)]
struct Config {
    #[serde(default)]
    mode: String,
    tun: Option<Tun>,
}

#[derive(Deserialize)]
struct Tun {
    #[serde(default)]
    enable: bool,
}

#[derive(Deserialize)]
struct Groups {
    proxies: Option<Vec<Group>>,
}

#[derive(Deserialize, Default)]
struct Group {
    name: String,
    #[serde(rename = "type", default)]
    kind: String,
    #[serde(default)]
    now: String,
    #[serde(default)]
    all: Vec<String>,
    #[serde(default)]
    hidden: bool,
    #[serde(rename = "testUrl", default)]
    test_url: String,
}

#[derive(Deserialize)]
struct Node {
    #[serde(rename = "type", default)]
    kind: String,
}

#[derive(Deserialize)]
struct Connections {
    #[serde(rename = "downloadTotal", default)]
    received: u64,
    #[serde(rename = "uploadTotal", default)]
    sent: u64,
    connections: Option<Vec<IgnoredAny>>,
}

#[derive(Deserialize)]
struct DelayAnswer {
    delay: u32,
}

/// Каналы mihomo. Имя зависит от версии и режима Clash Verge, поэтому ищем, а не угадываем.
fn pipes() -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let mut data = WIN32_FIND_DATAW::default();
        let Ok(find) = FindFirstFileW(w!(r"\\.\pipe\*"), &mut data) else { return out };
        loop {
            let len = data.cFileName.iter().position(|&c| c == 0).unwrap_or(0);
            let name = String::from_utf16_lossy(&data.cFileName[..len]);
            if name.to_lowercase().contains("mihomo") {
                out.push(format!(r"\\.\pipe\{name}"));
            }
            if FindNextFileW(find, &mut data).is_err() {
                break;
            }
        }
        let _ = FindClose(find);
    }
    out
}

fn get<T: DeserializeOwned>(pipe: &str, path: &str) -> Option<T> {
    // SECURITY_IDENTIFICATION: тот, кто слушает канал, не сможет действовать от нашего имени.
    let mut options = OpenOptions::new();
    options.read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION.0);
    let mut tries = 0;
    let mut pipe = loop {
        match options.open(pipe) {
            Ok(pipe) => break pipe,
            // Сервер ещё не успел открыть канал для следующего клиента.
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) && tries < 20 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(10));
            }
            Err(_) => return None,
        }
    };
    // HTTP/1.0: ответ придёт целиком, без chunked, и сервер сам закроет соединение.
    pipe.write_all(format!("GET {path} HTTP/1.0\r\nHost: mihomo\r\n\r\n").as_bytes()).ok()?;
    let mut answer = Vec::new();
    // Закрытый канал Windows считает ошибкой, хотя ответ уже прочитан полностью.
    let _ = pipe.read_to_end(&mut answer);
    parse(&answer)
}

fn parse<T: DeserializeOwned>(answer: &[u8]) -> Option<T> {
    let body = answer.windows(4).position(|w| w == b"\r\n\r\n")? + 4;
    let ok = answer.split(|&b| b == b' ').nth(1)? == b"200";
    ok.then(|| serde_json::from_slice(&answer[body..]).ok())?
}

pub fn escape(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_' | b'.' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// Сервер, через который группа ходит на самом деле: группы бывают вложенными.
fn leaf<'a>(groups: &'a [Group], name: &'a str) -> &'a str {
    let mut name = name;
    for _ in 0..8 {
        match groups.iter().find(|g| g.name == name) {
            Some(g) if !g.now.is_empty() => name = &g.now,
            _ => break,
        }
    }
    name
}

fn is_builtin(name: &str) -> bool {
    matches!(name, "DIRECT" | "REJECT" | "REJECT-DROP" | "PASS" | "COMPATIBLE")
}

/// Группы с ручным выбором в порядке конфига. Первая, что ведёт на настоящий сервер, — главная.
fn visible(groups: &[Group]) -> Vec<&Group> {
    let order = groups.iter().find(|g| g.name == "GLOBAL").map(|g| g.all.as_slice()).unwrap_or_default();
    order
        .iter()
        .filter_map(|name| groups.iter().find(|g| g.name == *name))
        .filter(|g| !g.hidden && g.kind == "Selector")
        .collect()
}

fn choose(groups: &[Group], mode: &str) -> (Option<String>, Vec<(String, String)>) {
    if mode == "global" {
        return (Some("GLOBAL".into()), Vec::new());
    }
    let list = visible(groups);
    let main = list
        .iter()
        .find(|g| !is_builtin(leaf(groups, &g.name)))
        .copied()
        .or_else(|| groups.iter().find(|g| g.name != "GLOBAL" && !g.hidden && !is_builtin(leaf(groups, &g.name))));
    let others = list
        .iter()
        .filter(|g| main.is_none_or(|m| m.name != g.name))
        .take(OTHER_GROUPS)
        .map(|g| (title(&g.name), title(leaf(groups, &g.name))))
        .collect();
    (main.map(|g| g.name.clone()), others)
}

/// Что и через какую группу замерять.
struct Target {
    group: String,
    leaf: String,
    url: String,
}

fn read(pipe: &str, open: bool) -> Option<(Proxy, Option<Target>)> {
    let config: Config = get(pipe, "/configs")?;
    let groups = get::<Groups>(pipe, "/group")?.proxies.unwrap_or_default();
    let mode = config.mode.to_lowercase();
    let mut p = Proxy {
        name: "Напрямую".into(),
        country: None,
        kind: String::new(),
        group: String::new(),
        mode: mode.clone(),
        delay: Delay::Unknown,
        tun: config.tun.is_some_and(|t| t.enable),
        connections: 0,
        received: 0,
        sent: 0,
        others: Vec::new(),
    };
    let mut target = None;
    if mode != "direct" {
        let (main, others) = choose(&groups, &mode);
        p.others = others;
        if let Some(group) = main {
            let server = leaf(&groups, &group).to_string();
            p.group = title(&group);
            if !is_builtin(&server) {
                p.name = title(&server);
                p.country = country(&server);
                let url = groups.iter().find(|g| g.name == group).map(|g| g.test_url.clone());
                let url = url.filter(|u| !u.is_empty()).unwrap_or_else(|| TEST_URL.into());
                target = Some(Target { group, leaf: server, url });
            }
        }
    }
    if open {
        if let Some(t) = &target {
            // Серверы из подписок-провайдеров mihomo тут не находит: останемся без названия протокола.
            let node = get::<Node>(pipe, &format!("/proxies/{}", escape(&t.leaf)));
            p.kind = node.map(|n| protocol(&n.kind)).unwrap_or_default();
        }
        if let Some(c) = get::<Connections>(pipe, "/connections") {
            p.connections = c.connections.map_or(0, |c| c.len());
            p.received = c.received;
            p.sent = c.sent;
        }
    }
    Some((p, target))
}

fn protocol(kind: &str) -> String {
    match kind {
        "Vless" | "Vmess" | "Tuic" | "Ssh" | "Http" => kind.to_uppercase(),
        _ => kind.into(),
    }
}

/// Замер через группу: так работает и для серверов из провайдеров.
fn test(pipe: &str, t: &Target) -> Delay {
    let path = format!("/proxies/{}/delay?timeout=5000&url={}", escape(&t.group), escape(&t.url));
    get::<DelayAnswer>(pipe, &path).map_or(Delay::Failed, |d| Delay::Ms(d.delay))
}

// ---- Фоновый поток --------------------------------------------------------------------------

/// Управляет потоком: 0 — ничего не нужно, 1 — свёрнутый вид, 2 — раскрытый.
pub struct Watcher {
    level: Arc<AtomicU8>,
    thread: Thread,
}

impl Watcher {
    pub fn want(&self, level: u8) {
        if self.level.swap(level, Ordering::Relaxed) != level {
            self.thread.unpark();
        }
    }
}

pub fn spawn(hwnd: HWND, send: impl Fn(Option<Proxy>) -> bool + Send + 'static) -> Watcher {
    let hwnd = hwnd.0 as isize;
    let level = Arc::new(AtomicU8::new(0));
    let shared = level.clone();
    let run = move || {
        let mut last: Option<Proxy> = None;
        let mut publish = |p: &Option<Proxy>| {
            if *p != last {
                last.clone_from(p);
                if send(p.clone()) {
                    unsafe {
                        let _ = PostMessageW(Some(HWND(hwnd as _)), WM_WAKE, WPARAM(0), LPARAM(0));
                    }
                }
            }
        };
        let mut pipe: Option<String> = None;
        // Последний замер: чей он, когда сделан и что показал.
        let mut tested: Option<(String, Instant, Delay)> = None;
        loop {
            let level = shared.load(Ordering::Relaxed) as usize;
            if level == 0 {
                std::thread::park();
                continue;
            }
            let pace = level.min(2) - 1;
            // Пока человека нет, серверы не дёргаем. Но первый раз прочитать надо: островок мог
            // запуститься вместе с Windows раньше, чем кто-то тронет мышь.
            if pipe.is_none() || user_present() {
                let open = level == 2;
                let mut state = pipe.as_deref().and_then(|p| read(p, open));
                if state.is_none() {
                    pipe = None;
                    for name in pipes() {
                        state = read(&name, open);
                        if state.is_some() {
                            pipe = Some(name);
                            break;
                        }
                    }
                }
                match (state, &pipe) {
                    (Some((mut p, target)), Some(pipe)) => {
                        let old = tested.as_ref().filter(|(l, ..)| target.as_ref().is_some_and(|t| t.leaf == *l));
                        p.delay = old.map_or(Delay::Unknown, |(.., d)| *d);
                        let due = old.is_none_or(|(_, at, _)| at.elapsed() >= TEST[pace]);
                        let mut p = Some(p);
                        publish(&p);
                        if let (true, Some(t)) = (due, target) {
                            let delay = test(pipe, &t);
                            tested = Some((t.leaf, Instant::now(), delay));
                            if let Some(p) = &mut p {
                                p.delay = delay;
                            }
                            publish(&p);
                        }
                    }
                    _ => publish(&None),
                }
            }
            std::thread::park_timeout(REFRESH[pace]);
        }
    };
    let handle = std::thread::Builder::new()
        .name("proxy".into())
        .stack_size(256 * 1024)
        .spawn(run)
        .expect("не удалось запустить поток");
    Watcher { level, thread: handle.thread().clone() }
}

// ---- Страны и флаги -------------------------------------------------------------------------

fn regional(c: char) -> Option<u8> {
    ('\u{1F1E6}'..='\u{1F1FF}').contains(&c).then(|| b'A' + (c as u32 - 0x1F1E6) as u8)
}

/// Название без эмодзи-флага: Windows показывает вместо него две буквы, а флаг мы рисуем сами.
fn title(name: &str) -> String {
    let clean: String = name.chars().filter(|&c| regional(c).is_none()).collect();
    let clean = clean.trim_matches(|c: char| c.is_whitespace() || "|-_·•".contains(c));
    if clean.is_empty() { name.into() } else { clean.into() }
}

const COUNTRIES: &[(&str, &[&str])] = &[
    ("AE", &["emirates", "dubai", "оаэ", "эмират", "дубай"]),
    ("AM", &["armenia", "армени"]),
    ("AR", &["argentin", "аргентин"]),
    ("AT", &["austria", "vienna", "австри"]),
    ("AU", &["australia", "sydney", "австрали"]),
    ("BE", &["belgium", "бельги"]),
    ("BG", &["bulgaria", "болгари"]),
    ("BR", &["brazil", "бразили"]),
    ("BY", &["belarus", "беларус", "белорус"]),
    ("CA", &["canada", "toronto", "канад"]),
    ("CH", &["switzerland", "zurich", "швейцари"]),
    ("CY", &["cyprus", "кипр"]),
    ("CZ", &["czech", "prague", "чехи"]),
    ("DE", &["germany", "frankfurt", "berlin", "германи", "франкфурт", "берлин"]),
    ("DK", &["denmark", "дани"]),
    ("EE", &["estonia", "tallinn", "эстони"]),
    ("ES", &["spain", "madrid", "испани"]),
    ("FI", &["finland", "helsinki", "финлянд", "хельсинки"]),
    ("FR", &["france", "paris", "франци", "париж"]),
    ("GB", &["united kingdom", "britain", "england", "london", "британи", "англи", "лондон"]),
    ("GE", &["georgia", "tbilisi", "грузи"]),
    ("GR", &["greece", "греци"]),
    ("HK", &["hong kong", "hongkong", "гонконг", "香港"]),
    ("HU", &["hungary", "венгри"]),
    ("IE", &["ireland", "dublin", "ирланди"]),
    ("IL", &["israel", "израил"]),
    ("IN", &["india", "mumbai", "инди"]),
    ("IS", &["iceland", "исланди"]),
    ("IT", &["italy", "milan", "итали"]),
    ("JP", &["japan", "tokyo", "япони", "токио", "日本"]),
    ("KR", &["korea", "seoul", "коре", "韩国"]),
    ("KZ", &["kazakhstan", "almaty", "казахстан"]),
    ("LT", &["lithuania", "литв"]),
    ("LU", &["luxembourg", "люксембург"]),
    ("LV", &["latvia", "riga", "латви"]),
    ("MD", &["moldova", "молдов"]),
    ("NL", &["netherlands", "amsterdam", "holland", "нидерланд", "голланди", "амстердам"]),
    ("NO", &["norway", "oslo", "норвеги"]),
    ("PL", &["poland", "warsaw", "польш", "варшав"]),
    ("PT", &["portugal", "португали"]),
    ("RO", &["romania", "румыни"]),
    ("RS", &["serbia", "belgrade", "серби"]),
    ("RU", &["russia", "moscow", "росси", "москва"]),
    ("SE", &["sweden", "stockholm", "швеци", "стокгольм"]),
    ("SG", &["singapore", "сингапур", "新加坡"]),
    ("TR", &["turkey", "türkiye", "istanbul", "турци", "стамбул"]),
    ("TW", &["taiwan", "тайван", "台湾"]),
    ("UA", &["ukraine", "kyiv", "украин"]),
    ("US", &["united states", "america", "new york", "los angeles", "usa", "сша", "америк", "美国"]),
];

/// Страна по флагу в названии, а если его нет — по названию страны, города или коду.
pub fn country(name: &str) -> Option<Country> {
    let chars: Vec<char> = name.chars().collect();
    for pair in chars.windows(2) {
        if let (Some(a), Some(b)) = (regional(pair[0]), regional(pair[1])) {
            return Some([a, b]);
        }
    }
    let lower = name.to_lowercase();
    let code = |c: &str| [c.as_bytes()[0], c.as_bytes()[1]];
    if let Some((c, _)) = COUNTRIES.iter().find(|(_, words)| words.iter().any(|w| lower.contains(w))) {
        return Some(code(c));
    }
    name.split(|c: char| !c.is_alphabetic())
        .map(|word| if word == "UK" { "GB" } else { word })
        .find_map(|word| COUNTRIES.iter().find(|(c, _)| *c == word))
        .map(|(c, _)| code(c))
}

/// Флаги circle-flags (MIT, см. assets/flags-LICENSE): 40×40, 16 цветов, RLE.
static FLAGS: &[u8] = include_bytes!("../assets/flags.bin");
pub const FLAG_SIZE: usize = 40;

/// Пиксели флага в RGB.
pub fn flag(country: Country) -> Option<Vec<[u8; 3]>> {
    let count = u16::from_le_bytes([FLAGS[0], FLAGS[1]]) as usize;
    let (index, data) = FLAGS[2..].split_at(count * 6);
    let entry = index.chunks_exact(6).find(|e| e[..2] == country)?;
    let data = &data[u32::from_le_bytes([entry[2], entry[3], entry[4], entry[5]]) as usize..];
    let (palette, runs) = data.split_at(48);
    let mut out = Vec::with_capacity(FLAG_SIZE * FLAG_SIZE);
    for &run in runs {
        if out.len() >= FLAG_SIZE * FLAG_SIZE {
            break;
        }
        let c = (run & 15) as usize * 3;
        out.extend(std::iter::repeat_n([palette[c], palette[c + 1], palette[c + 2]], (run >> 4) as usize + 1));
    }
    (out.len() == FLAG_SIZE * FLAG_SIZE).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::System::Pipes::*;

    fn group(name: &str, now: &str) -> Group {
        Group { name: name.into(), kind: "Selector".into(), now: now.into(), ..Default::default() }
    }

    #[test]
    fn finds_country() {
        let c = |s| country(s).map(|c| String::from_utf8(c.to_vec()).unwrap());
        assert_eq!(c("🇩🇪 Сервер 1").as_deref(), Some("DE"));
        assert_eq!(c("Нидерланды | 2").as_deref(), Some("NL"));
        assert_eq!(c("[US] premium").as_deref(), Some("US"));
        assert_eq!(c("UK-04").as_deref(), Some("GB"));
        assert_eq!(c("it works"), None, "обычные слова — не коды стран");
        assert_eq!(title("🇩🇪 | Сервер 1"), "Сервер 1");
        assert_eq!(title("🇩🇪"), "🇩🇪");
    }

    #[test]
    fn every_known_country_has_a_flag() {
        for (c, _) in COUNTRIES {
            assert!(flag([c.as_bytes()[0], c.as_bytes()[1]]).is_some(), "{c}");
        }
        let de = flag(*b"DE").unwrap();
        let center = |y: usize| de[y * FLAG_SIZE + 20];
        assert!(center(20)[0] > 150 && center(20)[1] < 60, "середина флага Германии красная");
        assert!(flag(*b"??").is_none());
    }

    #[test]
    fn picks_main_group_and_follows_nesting() {
        let mut groups = vec![
            group("Auto", "🇫🇮 Helsinki"),
            group("Реклама", "REJECT"),
            group("Прокси", "Auto"),
            group("YouTube", "🇳🇱 Amsterdam"),
            group("GLOBAL", "DIRECT"),
        ];
        groups[0].kind = "URLTest".into();
        groups[4].all = ["DIRECT", "Реклама", "Прокси", "Auto", "YouTube"].map(String::from).to_vec();
        let (main, others) = choose(&groups, "rule");
        assert_eq!(main.as_deref(), Some("Прокси"));
        assert_eq!(leaf(&groups, "Прокси"), "🇫🇮 Helsinki");
        assert_eq!(others, [("Реклама".into(), "REJECT".into()), ("YouTube".into(), "Amsterdam".into())]);
        assert_eq!(choose(&groups, "global").0.as_deref(), Some("GLOBAL"));
        // Группа, указывающая сама на себя, не должна подвесить поток.
        leaf(&[group("x", "x")], "x");
    }

    /// Поддельный mihomo на настоящем канале Windows.
    fn serve(name: &str, answers: &'static [(&'static str, &'static str)]) {
        let name = HSTRING::from(name);
        let create = move || unsafe {
            let mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT;
            CreateNamedPipeW(&name, PIPE_ACCESS_DUPLEX, mode, 8, 65536, 65536, 0, None).0 as isize
        };
        let mut next = create();
        std::thread::spawn(move || loop {
            unsafe {
                let h = HANDLE(next as _);
                let _ = ConnectNamedPipe(h, None);
                // Как и настоящий сервер: канал для следующего клиента открыт заранее.
                next = create();
                let (mut buf, mut n) = ([0u8; 1024], 0);
                let _ = ReadFile(h, Some(&mut buf), Some(&mut n), None);
                let request = String::from_utf8_lossy(&buf[..n as usize]).into_owned();
                let path = request.split(' ').nth(1).unwrap_or("");
                let answer = match answers.iter().find(|(p, _)| path.starts_with(p)) {
                    Some((_, body)) => format!("HTTP/1.0 200 OK\r\nContent-Type: application/json\r\n\r\n{body}"),
                    None => "HTTP/1.0 404 Not Found\r\n\r\n{}".into(),
                };
                let _ = WriteFile(h, Some(answer.as_bytes()), None, None);
                let _ = FlushFileBuffers(h);
                let _ = DisconnectNamedPipe(h);
                let _ = CloseHandle(h);
            }
        });
    }

    /// Запускается в CI рядом с настоящим mihomo: `cargo test -- --ignored`.
    #[test]
    #[ignore]
    fn reads_real_mihomo() {
        let pipes = pipes();
        println!("каналы: {pipes:?}");
        let (p, target) = pipes.iter().find_map(|p| read(p, true)).expect("mihomo не ответил");
        let delay = test(&pipes[0], &target.unwrap());
        println!("{p:#?}, задержка {delay:?}");
        assert_eq!((p.name.as_str(), p.country), ("Берлин 2", Some(*b"DE")));
        assert_eq!(p.others, [("YouTube".into(), "Амстердам 1".into())]);
        assert!(matches!(delay, Delay::Ms(_)));
    }

    #[test]
    fn talks_to_mihomo_over_pipe() {
        let name = format!(r"\\.\pipe\ostrov-test-{}", std::process::id());
        serve(
            &name,
            &[
                ("/configs", r#"{"mode":"rule","tun":{"enable":true}}"#),
                (
                    "/group",
                    r#"{"proxies":[{"name":"PROXY","type":"Selector","now":"🇩🇪 Berlin","all":["🇩🇪 Berlin"]},
                       {"name":"GLOBAL","type":"Selector","now":"DIRECT","all":["DIRECT","PROXY"]}]}"#,
                ),
                ("/proxies/PROXY/delay", r#"{"delay":42}"#),
                ("/proxies/%F0%9F%87%A9", r#"{"name":"🇩🇪 Berlin","type":"Vless"}"#),
                ("/connections", r#"{"downloadTotal":100,"uploadTotal":5,"connections":[{"id":"1"},{"id":"2"}]}"#),
            ],
        );
        let (p, target) = read(&name, true).unwrap();
        assert_eq!((p.name.as_str(), p.country, p.kind.as_str()), ("Berlin", Some(*b"DE"), "VLESS"));
        assert_eq!((p.tun, p.connections, p.received), (true, 2, 100));
        assert_eq!(test(&name, &target.unwrap()), Delay::Ms(42));
        assert!(get::<DelayAnswer>(&name, "/nope").is_none());
    }
}
