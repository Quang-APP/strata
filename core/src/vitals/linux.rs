//! `/proc`, `/sys` and NVML.

use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_void},
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

use crate::{end::Member, flow};

use super::{Disk, Gpu, Memory, Process, ProcessIdentity, Sample, nvml::Nvml, tidy_cpu_name};

pub struct Sampler {
    pub cpu_name: String,
    cpu_before: Vec<(u64, u64)>,
    process_before: HashMap<(u32,u64), u64>,
    sampled_at: Option<Instant>,
    cpu_sensor: Option<PathBuf>,
    gpu: GpuSource,
    flow: flow::Meter,
    page_size: u64,
    ticks_per_second: f64,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        // SAFETY: sysconf has no preconditions.
        let (page_size, ticks) = unsafe {
            (
                libc::sysconf(libc::_SC_PAGESIZE),
                libc::sysconf(libc::_SC_CLK_TCK),
            )
        };
        Sampler {
            cpu_name: cpu_name(),
            cpu_before: Vec::new(),
            process_before: HashMap::new(),
            sampled_at: None,
            cpu_sensor: cpu_sensor(),
            gpu: GpuSource::detect(),
            flow: Default::default(),
            page_size: page_size.max(1) as u64,
            ticks_per_second: ticks.max(1) as f64,
        }
    }

    pub fn sample(&mut self) -> Sample {
        #[cfg(feature = "demo")]
        if std::env::var_os("STRATA_DEMO").is_some() {
            return crate::demo::sample(&mut self.cpu_name);
        }
        let (cpu, cores) = self.cpu();
        let elapsed = self
            .sampled_at
            .replace(Instant::now())
            .map_or(0.0, |before| before.elapsed().as_secs_f64());
        let (processes, process_count) = self.processes(elapsed, cores.len());
        Sample {
            cpu,
            cores,
            cpu_mhz: cpu_mhz(),
            cpu_temp: self.cpu_sensor.as_deref().and_then(read_millis),
            load: fs::read_to_string("/proc/loadavg")
                .ok()
                .and_then(|text| text.split(' ').next()?.parse().ok()),
            memory: fs::read_to_string("/proc/meminfo")
                .map(|text| parse_memory(&text))
                .unwrap_or_default(),
            gpu: self.gpu.read(),
            processes,
            process_count,
            flow: self.flow.read(),
            battery: flow::battery(),
        }
    }

    /// Only what the tray icon shows, which costs next to nothing.
    pub fn quick(&mut self) -> (f32, Memory) {
        let (cpu, _) = self.cpu();
        let memory = fs::read_to_string("/proc/meminfo")
            .map(|text| parse_memory(&text))
            .unwrap_or_default();
        (cpu, memory)
    }

    /// Names of what uses the most processor and the most memory, measured over a second.
    pub fn busiest(&mut self) -> (String, String) {
        let cores = self.cpu_before.len();
        self.processes(0.0, cores);
        std::thread::sleep(std::time::Duration::from_secs(1));
        let (processes, _) = self.processes(1.0, cores);
        let top = |a: &Process, b: &Process| a.cpu.total_cmp(&b.cpu);
        let name = |process: Option<&Process>| process.map_or("Something".into(), |p| p.name.clone());
        (
            name(processes.iter().max_by(|a, b| top(a, b))),
            name(processes.iter().max_by_key(|process| process.memory)),
        )
    }

    fn cpu(&mut self) -> (f32, Vec<f32>) {
        let now = parse_stat(&fs::read_to_string("/proc/stat").unwrap_or_default());
        let mut shares = now.iter().enumerate().map(|(ix, (busy, total))| {
            let (busy_before, total_before) = self.cpu_before.get(ix).copied().unwrap_or((0, 0));
            let total = total.saturating_sub(total_before);
            if total == 0 || self.cpu_before.is_empty() {
                0.0
            } else {
                (busy.saturating_sub(busy_before) as f32 / total as f32).clamp(0.0, 1.0)
            }
        });
        let all = shares.next().unwrap_or(0.0);
        let cores = shares.collect();
        self.cpu_before = now;
        (all, cores)
    }

    /// Groups only verified executable/UID/dedicated application scope; unidentified or unscoped processes stay separate.
    fn processes(&mut self, elapsed: f64, cores: usize) -> (Vec<Process>, usize) {
        let mut before = std::mem::take(&mut self.process_before);
        let mut after = HashMap::with_capacity(before.len());
        let mut groups: HashMap<(Option<ProcessIdentity>,u32), Process> = HashMap::new();
        let mut buffer = String::new();
        let mut path = String::new();
        let capacity = (elapsed * self.ticks_per_second * cores.max(1) as f64).max(1.0);
        let Ok(entries) = fs::read_dir("/proc") else {
            return Default::default();
        };
        for pid in entries
            .flatten()
            .filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok())
        {
            use std::{fmt::Write as _, io::Read as _};
            path.clear();
            let _ = write!(path, "/proc/{pid}/stat");
            buffer.clear();
            let read = fs::File::open(&path).and_then(|mut file| file.read_to_string(&mut buffer));
            let Some((name, ticks, pages, started)) = read.ok().and_then(|_| parse_process(&buffer)) else {
                continue;
            };
            let spent = before
                .remove(&(pid,started))
                .map_or(0, |earlier| ticks.saturating_sub(earlier));
            after.insert((pid,started), ticks);
            // Kernel threads have no memory of their own.
            if pages == 0 {
                continue;
            }
            let identity=identity(pid,started);
            let shown=identity.as_ref().and_then(|i|i.exe.file_name()).map(|f|f.to_string_lossy().into_owned()).unwrap_or_else(||name.to_string());
            let key=(identity.clone(),if identity.is_none(){pid}else{0});
            let group = groups.entry(key).or_insert_with(|| Process {
                identity,
                name: shown,
                count: 0,
                members: Vec::new(),
                cpu: 0.0,
                memory: 0,
            });
            group.count += 1;
            group.members.push(Member { pid, started });
            group.memory += pages * self.page_size;
            if elapsed > 0.0 {
                group.cpu += (spent as f64 / capacity) as f32;
            }
        }
        self.process_before = after;
        let count = self.process_before.len();
        (groups.into_values().collect(), count)
    }
}

/// `(busy, total)` ticks for the whole machine, then for each logical CPU.
pub fn parse_stat(text: &str) -> Vec<(u64, u64)> {
    text.lines()
        .take_while(|line| line.starts_with("cpu"))
        .map(|line| {
            let mut total = 0;
            let mut idle = 0;
            // Guest time is already part of user time, so only the first eight columns count.
            for (ix, value) in line.split_ascii_whitespace().skip(1).take(8).enumerate() {
                let value: u64 = value.parse().unwrap_or(0);
                total += value;
                if ix == 3 || ix == 4 {
                    idle += value;
                }
            }
            (total - idle, total)
        })
        .collect()
}

pub fn parse_memory(text: &str) -> Memory {
    let mut fields = HashMap::new();
    for line in text.lines() {
        if let Some((key, rest)) = line.split_once(':') {
            let kib: u64 = rest
                .split_ascii_whitespace()
                .next()
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            fields.insert(key, kib * 1024);
        }
    }
    let get = |key: &str| fields.get(key).copied().unwrap_or(0);
    let total = get("MemTotal");
    let used = total.saturating_sub(get("MemAvailable"));
    Memory {
        total,
        used,
        cached: total.saturating_sub(used).saturating_sub(get("MemFree")),
        swap_total: get("SwapTotal"),
        swap_used: get("SwapTotal").saturating_sub(get("SwapFree")),
    }
}

/// `(name, cpu ticks, resident pages, when it started)`. The name can hold spaces and brackets.
pub fn parse_process(stat: &str) -> Option<(&str, u64, u64, u64)> {
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let name = stat.get(open + 1..close)?;
    let fields: Vec<&str> = stat.get(close + 2..)?.split(' ').collect();
    let field = |ix: usize| fields.get(ix).and_then(|value| value.trim().parse().ok());
    let ticks: u64 = field(11).unwrap_or(0) + field(12).unwrap_or(0);
    Some((name, ticks, field(21)?, field(19)?))
}

/// When a process started, in ticks since the computer did. `None` once it is gone.
pub(crate) fn started(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // A zombie has ended, and only waits for its parent to notice.
    if stat.rsplit_once(')')?.1.trim_start().starts_with('Z') {
        return None;
    }
    parse_process(&stat).map(|(.., started)| started)
}

pub(crate) fn owner(pid: u32) -> Option<u32> {
    use std::os::unix::fs::MetadataExt as _;
    fs::metadata(format!("/proc/{pid}")).ok().map(|meta| meta.uid())
}


/// Read identity after reading start time and repeat it after the reads. A
/// truncated comm is display information only. Shared sessions/cgroups without
/// explicit app scope are deliberately single-PID rows.
fn scoped(cgroup:&str)->bool {
    cgroup.lines().filter_map(|l|l.rsplit_once(':').map(|x|x.1))
        .flat_map(|p|p.split('/'))
        .any(|p|p.starts_with("app-")&&(p.ends_with(".scope")||p.ends_with(".service")))
}
pub(crate) fn identity(pid:u32,observed_start:u64)->Option<ProcessIdentity>{
    use std::os::unix::fs::MetadataExt;
    if started(pid)?!=observed_start||observed_start==0{return None}
    let base=PathBuf::from(format!("/proc/{pid}"));
    let uid=fs::metadata(&base).ok()?.uid();
    let exe=fs::read_link(base.join("exe")).ok()?;
    let meta=fs::metadata(base.join("exe")).ok()?;
    let cgroup=fs::read_to_string(base.join("cgroup")).ok()?;
    let final_meta=fs::metadata(base.join("exe")).ok()?;
    if started(pid)?!=observed_start||fs::metadata(&base).ok()?.uid()!=uid
        ||fs::read_link(base.join("exe")).ok()?!=exe
        ||final_meta.dev()!=meta.dev()||final_meta.ino()!=meta.ino()
        ||fs::read_to_string(base.join("cgroup")).ok()?!=cgroup{return None}
    let single_pid=if scoped(&cgroup){None}else{Some(pid)};
    Some(ProcessIdentity{exe,dev:meta.dev(),ino:meta.ino(),uid,cgroup,single_pid})
}

fn cpu_name() -> String {
    let text = fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let raw = text
        .lines()
        .find_map(|line| line.strip_prefix("model name")?.split_once(':'))
        .map_or("", |(_, name)| name.trim());
    tidy_cpu_name(raw)
}

/// The fastest core right now.
fn cpu_mhz() -> u32 {
    (0..)
        .map_while(|ix| {
            fs::read_to_string(format!(
                "/sys/devices/system/cpu/cpu{ix}/cpufreq/scaling_cur_freq"
            ))
            .ok()
        })
        .filter_map(|text| text.trim().parse::<u32>().ok())
        .max()
        .map_or(0, |khz| khz / 1000)
}

fn hwmon_dirs() -> impl Iterator<Item = PathBuf> {
    fs::read_dir("/sys/class/hwmon")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
}

fn cpu_sensor() -> Option<PathBuf> {
    let sensors: Vec<(String, PathBuf)> = hwmon_dirs()
        .filter_map(|dir| Some((read_trimmed(&dir.join("name"))?, dir)))
        .collect();
    ["k10temp", "zenpower", "coretemp", "cpu_thermal", "acpitz"]
        .iter()
        .find_map(|wanted| sensors.iter().find(|(name, _)| name == wanted))
        .map(|(_, dir)| dir.join("temp1_input"))
        .filter(|path| path.exists())
}

fn read_trimmed(path: &Path) -> Option<String> {
    Some(fs::read_to_string(path).ok()?.trim().to_string())
}

fn read_number(path: &Path) -> Option<u64> {
    read_trimmed(path)?.parse().ok()
}

fn read_millis(path: &Path) -> Option<f32> {
    Some(read_number(path)? as f32 / 1000.0)
}

enum GpuSource {
    Nvidia(Nvml),
    Sysfs(SysfsGpu),
    None,
}

impl GpuSource {
    fn detect() -> Self {
        // Asking NVML wakes a sleeping laptop GPU, so skip it when there is no such device.
        let has_nvidia = Path::new("/proc/driver/nvidia/version").exists()
            || std::env::var_os("STRATA_NVML").is_some();
        if has_nvidia && let Some(nvml) = Nvml::load() {
            return GpuSource::Nvidia(nvml);
        }
        SysfsGpu::detect("/sys/class/drm").map_or(GpuSource::None, GpuSource::Sysfs)
    }

    fn read(&self) -> Option<Gpu> {
        match self {
            GpuSource::Nvidia(nvml) => Some(nvml.read()),
            GpuSource::Sysfs(gpu) => Some(gpu.read()),
            GpuSource::None => None,
        }
    }
}

/// AMD (`amdgpu`) and Intel (`i915`, `xe`) publish their readings as files.
pub struct SysfsGpu {
    name: String,
    device: PathBuf,
    card: PathBuf,
    hwmon: Option<PathBuf>,
}

impl SysfsGpu {
    pub fn detect(root: &str) -> Option<Self> {
        let mut cards: Vec<PathBuf> = fs::read_dir(root)
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str()?.strip_prefix("card"))
                    .is_some_and(|rest| rest.bytes().all(|byte| byte.is_ascii_digit()))
            })
            .collect();
        cards.sort();
        cards.into_iter().find_map(|card| {
            let device = card.join("device");
            let name = match read_trimmed(&device.join("vendor"))?.as_str() {
                "0x1002" => "AMD Radeon",
                "0x8086" => "Intel Graphics",
                _ => return None,
            };
            let hwmon = fs::read_dir(device.join("hwmon"))
                .ok()
                .and_then(|mut entries| entries.next()?.ok())
                .map(|entry| entry.path());
            Some(SysfsGpu {
                name: name.into(),
                device,
                card,
                hwmon,
            })
        })
    }

    pub fn read(&self) -> Gpu {
        let sensor = |file: &str| read_number(&self.hwmon.as_ref()?.join(file));
        Gpu {
            name: self.name.clone(),
            busy: read_number(&self.device.join("gpu_busy_percent"))
                .map(|percent| percent as f32 / 100.0),
            memory_used: read_number(&self.device.join("mem_info_vram_used")),
            memory_total: read_number(&self.device.join("mem_info_vram_total")),
            temp: sensor("temp1_input").map(|millis| millis as f32 / 1000.0),
            watts: sensor("power1_average")
                .or_else(|| sensor("power1_input"))
                .map(|micros| micros as f32 / 1e6),
            mhz: sensor("freq1_input")
                .map(|hertz| (hertz / 1_000_000) as u32)
                .or_else(|| read_number(&self.card.join("gt_act_freq_mhz")).map(|mhz| mhz as u32)),
        }
    }
}

pub fn disk(path: &Path) -> Disk {
    use std::os::unix::ffi::OsStrExt as _;
    let Ok(path) = std::ffi::CString::new(path.as_os_str().as_bytes()) else {
        return Disk::default();
    };
    // SAFETY: `statvfs` is plain data and the path is NUL-terminated.
    unsafe {
        let mut stat: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(path.as_ptr(), &mut stat) != 0 {
            return Disk::default();
        }
        let block = stat.f_frsize as u64;
        let used = (stat.f_blocks as u64 - stat.f_bfree as u64) * block;
        let free = stat.f_bavail as u64 * block;
        // Blocks reserved for root are neither used nor free to the user.
        Disk {
            total: used + free,
            free,
        }
    }
}

/// A library that `dlopen` loaded. It stays loaded for the life of the process.
pub(super) fn open_nvml() -> Option<*mut c_void> {
    let library = std::env::var("STRATA_NVML")
        .ok()
        .and_then(|path| CString::new(path).ok());
    let library = library.as_deref().unwrap_or(c"libnvidia-ml.so.1");
    // SAFETY: the name is NUL-terminated.
    let handle = unsafe { libc::dlopen(library.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
    (!handle.is_null()).then_some(handle)
}

pub(super) fn find_symbol(library: *mut c_void, name: &CStr) -> Option<*mut c_void> {
    // SAFETY: the handle came from `dlopen`, and the name is NUL-terminated.
    let address = unsafe { libc::dlsym(library, name.as_ptr()) };
    (!address.is_null()).then_some(address)
}

/// Proportional and private resident bytes for the reviewed group, or error if
/// any member denies access or changed. Never substitute RSS for PSS.
pub fn proportional_memory(process:&Process)->std::io::Result<(u64,u64)>{
    let expected=process.identity.as_ref().ok_or_else(||std::io::Error::other("Unknown identity"))?;
    let mut pss=0u64;let mut uss=0u64;
    for member in &process.members{
        if identity(member.pid,member.started).as_ref()!=Some(expected){return Err(std::io::Error::other("Process changed"));}
        let text=fs::read_to_string(format!("/proc/{}/smaps_rollup",member.pid))?;
        let (p,u)=parse_proportional_memory(&text).ok_or_else(||std::io::Error::other("Unknown counters"))?;
        if identity(member.pid,member.started).as_ref()!=Some(expected){return Err(std::io::Error::other("Process changed"));}
        pss=pss.saturating_add(p);uss=uss.saturating_add(u);
    }
    Ok((pss,uss))
}
fn parse_proportional_memory(text:&str)->Option<(u64,u64)>{
    let read=|name:&str| text.lines().find_map(|l|{
        let mut fields=l.strip_prefix(name)?.split_whitespace();
        let kib=fields.next()?.parse::<u64>().ok()?;
        (fields.next()==Some("kB")).then_some(kib.saturating_mul(1024))
    });
    Some((read("Pss:")?,read("Private_Clean:")?.saturating_add(read("Private_Dirty:")?)))
}
#[test]
fn pss_is_not_rss(){
    assert_eq!(parse_proportional_memory("Rss:  900 kB\nPss: 400 kB\nPrivate_Clean: 100 kB\nPrivate_Dirty: 30 kB"),Some((400*1024,130*1024)));
    assert!(parse_proportional_memory("Rss: 900 kB").is_none());
}
