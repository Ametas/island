//! Показатели системы. Только прямые системные вызовы: счётчики PDH удобнее, но тянут в процесс
//! мегабайты. Диск и видеокарту опрашиваем, лишь пока островок раскрыт.

use std::time::Instant;
use windows::{
    core::*,
    Wdk::Graphics::Direct3D::*,
    Win32::{
        Foundation::*,
        NetworkManagement::{IpHelper::*, Ndis::IfOperStatusUp},
        Storage::FileSystem::*,
        System::{
            Ioctl::{DISK_PERFORMANCE, IOCTL_DISK_PERFORMANCE},
            ProcessStatus::{GetPerformanceInfo, PERFORMANCE_INFORMATION},
            SystemInformation::{GetTickCount64, GlobalMemoryStatusEx, MEMORYSTATUSEX},
            Threading::GetSystemTimes,
            IO::DeviceIoControl,
        },
    },
};

/// Через сколько секунд прошлый замер слишком стар, чтобы считать по нему текущую скорость.
const STALE: f64 = 3.0;
const MAX_DISKS: usize = 8;

#[derive(Clone, Default, Debug)]
pub struct Metrics {
    /// Загрузка в процентах.
    pub cpu: f32,
    pub ram: f32,
    pub ram_used: u64,
    pub ram_total: u64,
    pub cache: u64,
    pub commit: u64,
    pub commit_limit: u64,
    pub processes: u32,
    pub uptime: u64,
    /// Байты в секунду.
    pub down: f64,
    pub up: f64,
    pub received: u64,
    pub sent: u64,
    pub detail: Option<Detail>,
}

#[derive(Clone, Default, Debug)]
pub struct Detail {
    pub gpu: Option<Gpu>,
    pub disk: f32,
    pub read: f64,
    pub write: f64,
    pub free: u64,
    pub size: u64,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Gpu {
    pub load: f32,
    pub used: u64,
    pub total: u64,
    /// Своей памяти почти нет (встроенная графика), показываем общую.
    pub shared: bool,
}

/// Накопительные счётчики: скорость считается как разница двух замеров.
#[derive(Default)]
struct Counters {
    idle: u64,
    busy: u64,
    received: u64,
    sent: u64,
    detail: Option<DetailCounters>,
}

#[derive(Default)]
struct DetailCounters {
    disks: Vec<DISK_PERFORMANCE>,
    gpus: Vec<GpuCounters>,
}

struct GpuCounters {
    luid: LUID,
    nodes: Vec<i64>,
    memory: Gpu,
}

#[derive(Default)]
pub struct Sampler {
    last: Option<(Instant, Counters)>,
}

impl Sampler {
    /// `None` — это первый замер после паузы, сравнивать пока не с чем: нужен ещё один.
    pub fn sample(&mut self, detail: bool) -> Option<Metrics> {
        let now = Instant::now();
        let new = Counters::read(detail);
        let old = self.last.replace((now, new));
        let new = &self.last.as_ref().unwrap().1;
        let (at, old) = old?;
        let dt = (now - at).as_secs_f64();
        if !(0.15..STALE).contains(&dt) || (detail && old.detail.is_none()) {
            return None;
        }
        let rate = |new: u64, old: u64| new.saturating_sub(old) as f64 / dt;
        let (idle, busy) = (new.idle.saturating_sub(old.idle), new.busy.saturating_sub(old.busy));
        let mut m = Metrics {
            cpu: 100.0 * busy as f32 / (busy + idle).max(1) as f32,
            down: rate(new.received, old.received),
            up: rate(new.sent, old.sent),
            received: new.received,
            sent: new.sent,
            uptime: unsafe { GetTickCount64() / 1000 },
            ..Default::default()
        };
        memory(&mut m);
        if let (Some(new), Some(old)) = (&new.detail, &old.detail) {
            m.detail = Some(new.since(old, dt));
        }
        Some(m)
    }
}

fn memory(m: &mut Metrics) {
    unsafe {
        let mut s = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        if GlobalMemoryStatusEx(&mut s).is_ok() {
            m.ram_total = s.ullTotalPhys;
            m.ram_used = s.ullTotalPhys.saturating_sub(s.ullAvailPhys);
            m.ram = 100.0 * m.ram_used as f32 / m.ram_total.max(1) as f32;
        }
        let mut p = PERFORMANCE_INFORMATION::default();
        if GetPerformanceInfo(&mut p, size_of_val(&p) as u32).is_ok() {
            let bytes = |pages: usize| (pages * p.PageSize) as u64;
            m.cache = bytes(p.SystemCache);
            m.commit = bytes(p.CommitTotal);
            m.commit_limit = bytes(p.CommitLimit);
            m.processes = p.ProcessCount;
        }
    }
}

impl Counters {
    fn read(detail: bool) -> Self {
        let mut c = Self::default();
        unsafe {
            let (mut idle, mut kernel, mut user) = <(FILETIME, FILETIME, FILETIME)>::default();
            if GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)).is_ok() {
                let t = |f: FILETIME| (f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64;
                // Время ядра включает простой.
                c.idle = t(idle);
                c.busy = (t(kernel) + t(user)).saturating_sub(t(idle));
            }
            let mut table = std::ptr::null_mut();
            if GetIfTable2(&mut table).is_ok() {
                let rows = std::slice::from_raw_parts((*table).Table.as_ptr(), (*table).NumEntries as usize);
                for r in rows {
                    // Только физические адаптеры: иначе трафик VPN и виртуальных сетей посчитается дважды.
                    let flags = r.InterfaceAndOperStatusFlags._bitfield;
                    if flags & 0b11 == 0b01 && r.OperStatus == IfOperStatusUp {
                        c.received += r.InOctets;
                        c.sent += r.OutOctets;
                    }
                }
                FreeMibTable(table.cast());
            }
            c.detail = detail.then(|| DetailCounters { disks: disks(), gpus: gpus() });
        }
        c
    }
}

impl DetailCounters {
    fn since(&self, old: &Self, dt: f64) -> Detail {
        let mut d = Detail::default();
        for new in &self.disks {
            let same = |o: &&DISK_PERFORMANCE| o.StorageDeviceNumber == new.StorageDeviceNumber;
            let Some(old) = old.disks.iter().find(same) else { continue };
            let total = (new.QueryTime - old.QueryTime).max(1) as f32;
            let idle = (new.IdleTime - old.IdleTime) as f32;
            // Простой Windows учитывает только при следующем обращении к диску, и тихий диск казался бы
            // занятым. Поэтому верим и времени самих операций: больше него диск занят быть не мог.
            let work = (new.ReadTime - old.ReadTime + new.WriteTime - old.WriteTime) as f32;
            let busy = (1.0 - idle / total).min(work / total);
            d.disk = d.disk.max((100.0 * busy).clamp(0.0, 100.0));
            d.read += (new.BytesRead - old.BytesRead).max(0) as f64 / dt;
            d.write += (new.BytesWritten - old.BytesWritten).max(0) as f64 / dt;
        }
        unsafe {
            let _ = GetDiskFreeSpaceExW(w!(r"C:\"), None, Some(&mut d.size), Some(&mut d.free));
        }
        // Если видеокарт несколько, показываем самую занятую, а при равенстве ту, где больше памяти.
        for new in &self.gpus {
            let Some(old) = old.gpus.iter().find(|o| o.luid == new.luid) else { continue };
            // Как в диспетчере задач: загрузка карты равна загрузке самого занятого движка.
            let busy = new.nodes.iter().zip(&old.nodes).map(|(n, o)| n - o).max().unwrap_or(0);
            let load = (busy as f64 / (dt * 1e7) * 100.0).clamp(0.0, 100.0) as f32;
            let gpu = Gpu { load, ..new.memory };
            let rank = |g: &Gpu| (g.load.round() as u32, !g.shared, g.total);
            if d.gpu.as_ref().is_none_or(|best| rank(&gpu) > rank(best)) {
                d.gpu = Some(gpu);
            }
        }
        d
    }
}

unsafe fn disks() -> Vec<DISK_PERFORMANCE> {
    let mut out = Vec::new();
    for i in 0..MAX_DISKS {
        let path = HSTRING::from(format!(r"\\.\PhysicalDrive{i}"));
        // Нулевой доступ: счётчики читаются без прав администратора.
        let share = FILE_SHARE_READ | FILE_SHARE_WRITE;
        let Ok(h) = CreateFileW(&path, 0, share, None, OPEN_EXISTING, FILE_FLAGS_AND_ATTRIBUTES(0), None) else {
            continue;
        };
        let mut p = DISK_PERFORMANCE::default();
        let (size, mut got) = (size_of_val(&p) as u32, 0);
        let ptr = Some((&raw mut p).cast());
        if DeviceIoControl(h, IOCTL_DISK_PERFORMANCE, None, 0, ptr, size, Some(&mut got), None).is_ok() {
            p.StorageDeviceNumber = i as u32;
            out.push(p);
        }
        let _ = CloseHandle(h);
    }
    out
}

unsafe fn gpus() -> Vec<GpuCounters> {
    let mut list = [D3DKMT_ADAPTERINFO::default(); 16];
    let mut e = D3DKMT_ENUMADAPTERS2 { NumAdapters: list.len() as u32, pAdapters: list.as_mut_ptr() };
    if D3DKMTEnumAdapters2(&mut e).is_err() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for a in &list[..(e.NumAdapters as usize).min(list.len())] {
        let _ = D3DKMTCloseAdapter(&D3DKMT_CLOSEADAPTER { hAdapter: a.hAdapter });
        out.extend(gpu(a.AdapterLuid));
    }
    out
}

unsafe fn gpu(luid: LUID) -> Option<GpuCounters> {
    let query = |kind, set: &dyn Fn(&mut D3DKMT_QUERYSTATISTICS_0)| {
        let mut q: D3DKMT_QUERYSTATISTICS = std::mem::zeroed();
        q.Type = kind;
        q.AdapterLuid = luid;
        set(&mut q.Anonymous);
        // Ядро пишет ответ в ту же структуру, хотя в сигнатуре указатель константный.
        D3DKMTQueryStatistics(&raw mut q).is_ok().then_some(q.QueryResult)
    };
    let info = query(D3DKMT_QUERYSTATISTICS_ADAPTER, &|_| ())?.AdapterInformation;
    let nodes: Vec<i64> = (0..info.NodeCount.min(64))
        .map(|i| {
            query(D3DKMT_QUERYSTATISTICS_NODE, &|u| u.QueryNode.NodeId = i)
                .map_or(0, |r| r.NodeInformation.GlobalInformation.RunningTime)
        })
        .collect();
    let (mut own, mut shared) = (Gpu::default(), Gpu { shared: true, ..Default::default() });
    for i in 0..info.NbSegments.min(32) {
        let Some(r) = query(D3DKMT_QUERYSTATISTICS_SEGMENT, &|u| u.QuerySegment.SegmentId = i) else { continue };
        let s = r.SegmentInformation;
        // У программных адаптеров лимит бывает «бесконечным», такие сегменты ничего не значат.
        if s.CommitLimit > 1 << 44 {
            continue;
        }
        if s.Aperture != 0 {
            shared.used += s.BytesResident;
            // Сегменты общей памяти делят одну и ту же оперативку, складывать их лимиты нельзя.
            shared.total = shared.total.max(s.CommitLimit);
        } else {
            own.used += s.BytesResident;
            own.total += s.CommitLimit;
        }
    }
    let memory = if own.total >= 1 << 29 { own } else { shared };
    // Программный адаптер Windows без движков нам не интересен.
    (!nodes.is_empty()).then_some(GpuCounters { luid, nodes, memory })
}

// ---- Форматирование -------------------------------------------------------------------------

/// Одна цифра после запятой, пока число короткое.
fn short(v: f64) -> String {
    if v < 9.95 {
        format!("{v:.1}").replace('.', ",")
    } else {
        format!("{v:.0}")
    }
}

pub fn size(bytes: f64) -> String {
    const K: f64 = 1024.0;
    let (v, unit) = match bytes {
        b if b < K * 999.5 => (b / K, "КБ"),
        b if b < K * K * 999.5 => (b / K / K, "МБ"),
        b if b < K * K * K * 999.5 => (b / K / K / K, "ГБ"),
        b => (b / K / K / K / K, "ТБ"),
    };
    if unit == "КБ" { format!("{v:.0} {unit}") } else { format!("{} {unit}", short(v)) }
}

/// «12,4 из 31,8 ГБ»: для памяти десятые важны и у больших чисел.
pub fn of(used: u64, total: u64) -> String {
    let gb = |b: u64| b as f64 / (1u64 << 30) as f64;
    if gb(total) >= 1000.0 {
        return format!("{} из {}", size(used as f64), size(total as f64));
    }
    format!("{:.1} из {:.1} ГБ", gb(used), gb(total)).replace('.', ",")
}

/// Скорость для свёрнутого вида: «340К», «1,2М».
pub fn tiny(bytes: f64) -> String {
    size(bytes).replace(" КБ", "К").replace(" МБ", "М").replace(" ГБ", "Г").replace(" ТБ", "Т")
}

pub fn uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86400, secs / 3600 % 24, secs / 60 % 60);
    match (d, h) {
        (0, 0) => format!("{m} мин"),
        (0, _) => format!("{h} ч {m} мин"),
        _ => format!("{d} д {h} ч"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn samples_are_sane() {
        let mut s = Sampler::default();
        assert!(s.sample(false).is_none(), "первый замер сравнивать не с чем");
        std::thread::sleep(Duration::from_millis(200));
        assert!(s.sample(false).unwrap().detail.is_none());
        assert!(s.sample(true).is_none(), "для диска и видеокарты нужна своя точка отсчёта");
        std::thread::sleep(Duration::from_millis(300));
        let start = Instant::now();
        let m = s.sample(true).unwrap();
        println!("замер занял {:?}: {m:#?}", start.elapsed());
        let d = m.detail.unwrap();
        assert!((0.0..=100.0).contains(&m.cpu) && (1.0..=100.0).contains(&m.ram));
        assert!(m.ram_used < m.ram_total && m.processes > 0 && m.uptime > 0);
        assert!((0.0..=100.0).contains(&d.disk) && d.free <= d.size && d.size > 0);
        assert!(d.gpu.is_none_or(|g| (0.0..=100.0).contains(&g.load)));
    }

    #[test]
    fn formatting() {
        const M: f64 = 1048576.0;
        assert_eq!(size(0.0), "0 КБ");
        assert_eq!(size(1000.0 * 1024.0), "1,0 МБ");
        assert_eq!(size(12.34 * M), "12 МБ");
        assert_eq!(size(1023.0 * M), "1,0 ГБ");
        assert_eq!(tiny(1.25 * M), "1,2М");
        assert_eq!(of(13 << 29, 32 << 30), "6,5 из 32,0 ГБ");
        assert_eq!(uptime(59), "0 мин");
        assert_eq!(uptime(3 * 86400 + 4 * 3600), "3 д 4 ч");
    }
}
