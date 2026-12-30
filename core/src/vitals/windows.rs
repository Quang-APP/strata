//! The kernel's own counters, Windows performance counters, and NVML.

use std::{
    collections::HashMap,
    ffi::{CStr, c_void},
    os::windows::ffi::OsStrExt as _,
    path::Path,
    time::Instant,
};

use windows::{
    Win32::{
        Foundation::{HMODULE, LUID},
        Graphics::Dxgi::{CreateDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE, IDXGIFactory1},
        Storage::FileSystem::GetDiskFreeSpaceExW,
        System::{
            LibraryLoader::{GetProcAddress, LOAD_LIBRARY_SEARCH_SYSTEM32, LoadLibraryExW},
            Performance::{
                PDH_CSTATUS_NEW_DATA, PDH_FMT, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE,
                PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE, PDH_FMT_LARGE,
                PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW, PdhCloseQuery,
                PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhGetFormattedCounterValue,
                PdhOpenQueryW,
            },
            ProcessStatus::{ENUM_PAGE_FILE_INFORMATION, K32EnumPageFilesW},
            SystemInformation::{GetSystemInfo, GlobalMemoryStatusEx, MEMORYSTATUSEX, SYSTEM_INFO},
        },
    },
    core::{BOOL, HSTRING, PCWSTR, w},
};

use crate::{end::Member, flow};

use super::{Disk, Gpu, Memory, Process, Sample, nvml::Nvml, tidy_cpu_name};

#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtQuerySystemInformation(
        class: u32,
        buffer: *mut c_void,
        length: u32,
        needed: *mut u32,
    ) -> i32;
}

/// Fractions, and not capped at 100 percent, since a boosted clock goes over.
const UNCAPPED: PDH_FMT = PDH_FMT(PDH_FMT_DOUBLE.0 | 0x8000);
const PROCESSOR_TIMES: u32 = 8;
const PROCESSES: u32 = 5;
const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004_u32 as i32;

/// Times count 100 ns steps, and kernel time includes idle time.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct ProcessorTimes {
    idle: i64,
    kernel: i64,
    user: i64,
    dpc: i64,
    interrupt: i64,
    interrupts: u32,
}

/// The start of `SYSTEM_PROCESS_INFORMATION` on 64-bit Windows. Threads follow each one.
#[repr(C)]
#[derive(Clone, Copy)]
struct ProcessInfo {
    next: u32,
    threads: u32,
    /// What Task Manager shows as memory.
    private_working_set: i64,
    hard_faults: u32,
    peak_threads: u32,
    cycles: u64,
    created: i64,
    user: i64,
    kernel: i64,
    name_bytes: u16,
    name_capacity: u16,
    name: *const u16,
    priority: i32,
    pid: usize,
    parent: usize,
    handles: u32,
    session: u32,
    key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_faults: u32,
    peak_working_set: usize,
    working_set: usize,
}

const _: () = assert!(std::mem::offset_of!(ProcessInfo, working_set) == 144);

pub struct Sampler {
    pub cpu_name: String,
    base_mhz: u32,
    cpu_before: Vec<(u64, u64)>,
    process_before: HashMap<usize, u64>,
    sampled_at: Option<Instant>,
    counters: Option<Counters>,
    flow: flow::Meter,
    gpu: GpuSource,
    page_size: u64,
    /// Holds the process list, so it isn't allocated anew every second.
    buffer: Vec<u64>,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

impl Sampler {
    pub fn new() -> Self {
        let cpu = windows_registry::LOCAL_MACHINE
            .open(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0")
            .ok();
        let name = cpu
            .as_ref()
            .and_then(|key| key.get_string("ProcessorNameString").ok())
            .unwrap_or_default();
        let gpu = GpuSource::detect();
        let mut info = SYSTEM_INFO::default();
        // SAFETY: the call fills in plain data.
        unsafe { GetSystemInfo(&mut info) };
        Sampler {
            cpu_name: tidy_cpu_name(&name),
            base_mhz: cpu.and_then(|key| key.get_u32("~MHz").ok()).unwrap_or(0),
            cpu_before: Vec::new(),
            process_before: HashMap::new(),
            sampled_at: None,
            counters: Counters::open(&gpu),
            flow: Default::default(),
            gpu,
            page_size: u64::from(info.dwPageSize.max(1)),
            buffer: Vec::new(),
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
        if let Some(counters) = &self.counters {
            counters.collect();
        }
        // Task Manager works out the speed the same way: the rated speed times the performance.
        let boost = self
            .counters
            .as_ref()
            .and_then(|counters| counters.number(counters.performance))
            .unwrap_or(100.0);
        let mut flow = self.flow.read();
        if let Some(counters) = &self.counters {
            flow.read = counters.number(counters.disk_read).unwrap_or(0.0);
            flow.write = counters.number(counters.disk_write).unwrap_or(0.0);
        }
        Sample {
            cpu,
            cores,
            cpu_mhz: (f64::from(self.base_mhz) * boost / 100.0) as u32,
            // Windows only gives this to drivers and administrators.
            cpu_temp: None,
            load: None,
            memory: self.memory(),
            gpu: self.gpu.read(self.counters.as_ref()),
            processes,
            process_count,
            flow,
            battery: flow::battery(),
        }
    }

    /// Only what the tray icon shows, which costs next to nothing.
    pub fn quick(&mut self) -> (f32, Memory) {
        let (cpu, _) = self.cpu();
        let memory = self.memory();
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
        let mut times = [ProcessorTimes::default(); 256];
        let mut length = 0;
        // SAFETY: the buffer is writable for the length given.
        let status = unsafe {
            NtQuerySystemInformation(
                PROCESSOR_TIMES,
                times.as_mut_ptr().cast(),
                size_of_val(&times) as u32,
                &mut length,
            )
        };
        let count = if status >= 0 {
            length as usize / size_of::<ProcessorTimes>()
        } else {
            0
        };
        let now: Vec<(u64, u64)> = times[..count.min(times.len())]
            .iter()
            .map(|core| {
                let total = (core.kernel + core.user).max(0) as u64;
                (total.saturating_sub(core.idle.max(0) as u64), total)
            })
            .collect();
        let known = self.cpu_before.len() == now.len();
        let (mut busy_all, mut total_all) = (0, 0);
        let cores = now
            .iter()
            .enumerate()
            .map(|(ix, (busy, total))| {
                let (busy_before, total_before) = if known {
                    self.cpu_before[ix]
                } else {
                    (*busy, *total)
                };
                let busy = busy.saturating_sub(busy_before);
                let total = total.saturating_sub(total_before);
                busy_all += busy;
                total_all += total;
                (busy as f32 / total.max(1) as f32).clamp(0.0, 1.0)
            })
            .collect();
        self.cpu_before = now;
        (
            (busy_all as f32 / total_all.max(1) as f32).clamp(0.0, 1.0),
            cores,
        )
    }

    fn memory(&self) -> Memory {
        let mut status = MEMORYSTATUSEX {
            dwLength: size_of::<MEMORYSTATUSEX>() as u32,
            ..Default::default()
        };
        // SAFETY: the struct says how long it is.
        if unsafe { GlobalMemoryStatusEx(&mut status) }.is_err() {
            return Memory::default();
        }
        let cached = self.counters.as_ref().map_or(0, |counters| {
            counters
                .cached
                .iter()
                .filter_map(|&counter| counters.number(counter))
                .sum::<f64>() as u64
        });
        let (swap_total, swap_used) = page_files();
        Memory {
            total: status.ullTotalPhys,
            used: status.ullTotalPhys.saturating_sub(status.ullAvailPhys),
            cached: cached.min(status.ullAvailPhys),
            swap_total: swap_total * self.page_size,
            swap_used: swap_used * self.page_size,
        }
    }

    /// Groups processes by name, so a browser is one row and not forty.
    fn processes(&mut self, elapsed: f64, cores: usize) -> (Vec<Process>, usize) {
        if self.buffer.is_empty() {
            self.buffer = vec![0; (512 << 10) / 8];
        }
        loop {
            let mut needed = 0;
            // SAFETY: the buffer is writable for the length given.
            let status = unsafe {
                NtQuerySystemInformation(
                    PROCESSES,
                    self.buffer.as_mut_ptr().cast(),
                    (self.buffer.len() * 8) as u32,
                    &mut needed,
                )
            };
            if status == STATUS_INFO_LENGTH_MISMATCH && self.buffer.len() < (64 << 20) / 8 {
                let wanted = (needed as usize / 8 + (64 << 10) / 8).max(self.buffer.len() * 2);
                self.buffer = vec![0; wanted];
                continue;
            }
            if status < 0 {
                return Default::default();
            }
            break;
        }

        let mut before = std::mem::take(&mut self.process_before);
        let mut after = HashMap::with_capacity(before.len());
        let mut groups: HashMap<String, Process> = HashMap::new();
        let capacity = (elapsed * 1e7 * cores.max(1) as f64).max(1.0);
        let mut at = self.buffer.as_ptr().cast::<u8>();
        loop {
            // SAFETY: Windows filled the buffer with a chain of entries, and the names they
            // point to are inside the same buffer. Wine doesn't align the entries.
            let (info, name) = unsafe {
                let info = at.cast::<ProcessInfo>().read_unaligned();
                let name = if info.name.is_null() {
                    String::new()
                } else {
                    String::from_utf16_lossy(std::slice::from_raw_parts(
                        info.name,
                        info.name_bytes as usize / 2,
                    ))
                };
                (info, name)
            };
            // Process 0 stands for idle time.
            if info.pid != 0 {
                let ticks = (info.user + info.kernel).max(0) as u64;
                let spent = before
                    .remove(&info.pid)
                    .map_or(0, |earlier| ticks.saturating_sub(earlier));
                after.insert(info.pid, ticks);
                let name = tidy_process_name(&name);
                let group = groups.entry(name.clone()).or_insert_with(|| Process {
                    identity: None,
                    name,
                    count: 0,
                    members: Vec::new(),
                    cpu: 0.0,
                    memory: 0,
                });
                group.count += 1;
                group.members.push(Member {
                    pid: info.pid as u32,
                    started: info.created as u64,
                });
                group.memory += match info.private_working_set {
                    0 => info.working_set as u64,
                    private => private as u64,
                };
                if elapsed > 0.0 {
                    group.cpu += (spent as f64 / capacity) as f32;
                }
            }
            if info.next == 0 {
                break;
            }
            // SAFETY: `next` leads to the following entry in the same buffer.
            at = unsafe { at.add(info.next as usize) };
        }
        self.process_before = after;
        let count = self.process_before.len();
        (groups.into_values().collect(), count)
    }
}

fn tidy_process_name(name: &str) -> String {
    let stem = name.len().saturating_sub(4);
    match name.get(stem..) {
        Some(ending) if stem > 0 && ending.eq_ignore_ascii_case(".exe") => name[..stem].into(),
        _ if name.is_empty() => "System".into(),
        _ => name.into(),
    }
}

/// `(size, in use)` of all page files, in pages.
fn page_files() -> (u64, u64) {
    unsafe extern "system" fn add(
        context: *mut c_void,
        info: *mut ENUM_PAGE_FILE_INFORMATION,
        _name: PCWSTR,
    ) -> BOOL {
        // SAFETY: Windows passes the context given below, and a valid struct.
        unsafe {
            let sum = &mut *context.cast::<(u64, u64)>();
            sum.0 += (*info).TotalSize as u64;
            sum.1 += (*info).TotalInUse as u64;
        }
        true.into()
    }
    let mut sum = (0u64, 0u64);
    // SAFETY: the callback has the right signature, and the context outlives the call.
    let _ = unsafe { K32EnumPageFilesW(Some(add), (&raw mut sum).cast()) };
    sum
}

/// Performance counters, by their English names on every Windows.
struct Counters {
    query: PDH_HQUERY,
    performance: PDH_HCOUNTER,
    disk_read: PDH_HCOUNTER,
    disk_write: PDH_HCOUNTER,
    cached: Vec<PDH_HCOUNTER>,
    gpu_engines: PDH_HCOUNTER,
    gpu_memory: PDH_HCOUNTER,
}

// SAFETY: a query may move between threads, as long as one at a time uses it.
unsafe impl Send for Counters {}

impl Drop for Counters {
    fn drop(&mut self) {
        // SAFETY: the query is open. This closes its counters too.
        unsafe { PdhCloseQuery(self.query) };
    }
}

impl Counters {
    fn open(gpu: &GpuSource) -> Option<Self> {
        let mut query = PDH_HQUERY::default();
        // SAFETY: the query handle is written on success.
        if unsafe { PdhOpenQueryW(PCWSTR::null(), 0, &mut query) } != 0 {
            return None;
        }
        // A counter this machine doesn't have stays empty, and reads as nothing.
        let add = |path: &str| {
            let mut counter = PDH_HCOUNTER::default();
            // SAFETY: the query is open and the path is NUL-terminated.
            unsafe { PdhAddEnglishCounterW(query, &HSTRING::from(path), 0, &mut counter) };
            counter
        };
        let (mut gpu_engines, mut gpu_memory) = Default::default();
        if let GpuSource::Counters(card) = gpu {
            gpu_engines = add(r"\GPU Engine(*)\Utilization Percentage");
            gpu_memory = add(if card.shares_memory {
                r"\GPU Adapter Memory(*)\Shared Usage"
            } else {
                r"\GPU Adapter Memory(*)\Dedicated Usage"
            });
        }
        Some(Counters {
            query,
            performance: add(r"\Processor Information(_Total)\% Processor Performance"),
            disk_read: add(r"\PhysicalDisk(_Total)\Disk Read Bytes/sec"),
            disk_write: add(r"\PhysicalDisk(_Total)\Disk Write Bytes/sec"),
            // Together these are the "Cached" of Task Manager.
            cached: [
                r"\Memory\Modified Page List Bytes",
                r"\Memory\Standby Cache Core Bytes",
                r"\Memory\Standby Cache Normal Priority Bytes",
                r"\Memory\Standby Cache Reserve Bytes",
            ]
            .map(add)
            .to_vec(),
            gpu_engines,
            gpu_memory,
        })
    }

    fn collect(&self) {
        // SAFETY: the query is open.
        unsafe { PdhCollectQueryData(self.query) };
    }

    fn number(&self, counter: PDH_HCOUNTER) -> Option<f64> {
        if counter.is_invalid() {
            return None;
        }
        let mut value = PDH_FMT_COUNTERVALUE::default();
        // SAFETY: the counter belongs to an open query, and the format says which field is set.
        unsafe {
            let status = PdhGetFormattedCounterValue(
                counter,
                UNCAPPED,
                None,
                &mut value,
            );
            let valid = value.CStatus == PDH_CSTATUS_VALID_DATA
                || value.CStatus == PDH_CSTATUS_NEW_DATA;
            (status == 0 && valid).then(|| value.Anonymous.doubleValue)
        }
    }

    /// Every instance of a wildcard counter with its value.
    fn each(&self, counter: PDH_HCOUNTER, whole: bool) -> Vec<(String, f64)> {
        if counter.is_invalid() {
            return Vec::new();
        }
        let format = if whole { PDH_FMT_LARGE } else { PDH_FMT_DOUBLE };
        let (mut bytes, mut count) = (0, 0);
        // SAFETY: the first call asks for the length, and the second fills a buffer that long.
        // The names point into the same buffer and are NUL-terminated.
        unsafe {
            if PdhGetFormattedCounterArrayW(counter, format, &mut bytes, &mut count, None)
                != PDH_MORE_DATA
            {
                return Vec::new();
            }
            let mut buffer = vec![0u64; bytes as usize / 8 + 1];
            let items = buffer.as_mut_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>();
            if PdhGetFormattedCounterArrayW(counter, format, &mut bytes, &mut count, Some(items))
                != 0
            {
                return Vec::new();
            }
            std::slice::from_raw_parts(items, count as usize)
                .iter()
                .filter(|item| {
                    item.FmtValue.CStatus == PDH_CSTATUS_VALID_DATA
                        || item.FmtValue.CStatus == PDH_CSTATUS_NEW_DATA
                })
                .filter_map(|item| {
                    let value = if whole {
                        item.FmtValue.Anonymous.largeValue as f64
                    } else {
                        item.FmtValue.Anonymous.doubleValue
                    };
                    Some((item.szName.to_string().ok()?, value))
                })
                .collect()
        }
    }
}

enum GpuSource {
    Nvidia(Nvml),
    Counters(Card),
    None,
}

struct Card {
    name: String,
    /// How counters name this card: `luid_0x00000000_0x0000C2F1`.
    luid: String,
    memory: u64,
    /// Built into the processor, so it borrows ordinary memory.
    shares_memory: bool,
}

impl GpuSource {
    fn detect() -> Self {
        if let Some(nvml) = Nvml::load() {
            return GpuSource::Nvidia(nvml);
        }
        strongest_card().map_or(GpuSource::None, GpuSource::Counters)
    }

    fn read(&self, counters: Option<&Counters>) -> Option<Gpu> {
        match self {
            GpuSource::Nvidia(nvml) => Some(nvml.read()),
            GpuSource::Counters(card) => {
                let counters = counters?;
                let used: f64 = counters
                    .each(counters.gpu_memory, true)
                    .iter()
                    .filter(|(name, _)| belongs_to(name, &card.luid))
                    .map(|(_, bytes)| bytes)
                    .sum();
                let engines = counters.each(counters.gpu_engines, false);
                Some(Gpu {
                    name: card.name.clone(),
                    busy: busiest_engine(&engines, &card.luid),
                    memory_used: (used > 0.0).then_some(used as u64),
                    memory_total: Some(card.memory),
                    ..Gpu::default()
                })
            }
            GpuSource::None => None,
        }
    }
}

fn belongs_to(instance: &str, luid: &str) -> bool {
    instance
        .to_ascii_lowercase()
        .contains(&luid.to_ascii_lowercase())
}

/// Each process counts for each engine of the card. Like Task Manager, this adds up the processes
/// and shows the busiest engine. `None` when the card has no counters at all.
///
/// Instances look like `pid_4242_luid_0x00000000_0x0000C2F1_phys_0_eng_3_engtype_VideoDecode`.
pub fn busiest_engine(engines: &[(String, f64)], luid: &str) -> Option<f32> {
    let mut sums: HashMap<&str, f64> = HashMap::new();
    for (name, percent) in engines {
        if belongs_to(name, luid)
            && let Some(engine) = name.find("phys_")
        {
            *sums.entry(&name[engine..]).or_default() += percent;
        }
    }
    sums.into_values()
        .reduce(f64::max)
        .map(|percent| (percent / 100.0).clamp(0.0, 1.0) as f32)
}

pub fn luid_name(luid: LUID) -> String {
    format!("luid_0x{:08X}_0x{:08X}", luid.HighPart, luid.LowPart)
}

/// The card with the most memory of its own.
fn strongest_card() -> Option<Card> {
    // SAFETY: COM objects are released when they go out of scope.
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        (0..)
            .map_while(|ix| factory.EnumAdapters1(ix).ok())
            .filter_map(|adapter| adapter.GetDesc1().ok())
            .filter(|card| card.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 == 0)
            .max_by_key(|card| card.DedicatedVideoMemory)
            .map(|card| {
                let length = card
                    .Description
                    .iter()
                    .position(|&unit| unit == 0)
                    .unwrap_or(card.Description.len());
                let own = card.DedicatedVideoMemory as u64;
                let shares_memory = own < 1 << 30;
                Card {
                    name: String::from_utf16_lossy(&card.Description[..length])
                        .replace("(R)", "")
                        .replace("(TM)", ""),
                    luid: luid_name(card.AdapterLuid),
                    memory: if shares_memory {
                        card.SharedSystemMemory as u64
                    } else {
                        own
                    },
                    shares_memory,
                }
            })
    }
}

pub fn disk(path: &Path) -> Disk {
    let mut name: Vec<u16> = path.as_os_str().encode_wide().collect();
    name.push(0);
    let mut disk = Disk::default();
    // SAFETY: the path is NUL-terminated, and the numbers are written on success.
    let _ = unsafe {
        GetDiskFreeSpaceExW(
            PCWSTR(name.as_ptr()),
            Some(&mut disk.free),
            Some(&mut disk.total),
            None,
        )
    };
    disk
}

/// NVIDIA's driver puts NVML in System32. No other folder is searched, so nothing can pose as it.
pub(super) fn open_nvml() -> Option<HMODULE> {
    // SAFETY: the name is NUL-terminated. The library stays loaded for the life of the process.
    unsafe { LoadLibraryExW(w!("nvml.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) }.ok()
}

pub(super) fn find_symbol(library: HMODULE, name: &CStr) -> Option<*mut c_void> {
    // SAFETY: the library is loaded, and the name is NUL-terminated.
    unsafe { GetProcAddress(library, windows::core::PCSTR(name.as_ptr().cast())) }
        .map(|address| address as *mut c_void)
}
