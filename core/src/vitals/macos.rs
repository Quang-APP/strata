//! Mach counters, `sysctl`, the process list, and the graphics driver's own statistics.

use std::{
    collections::HashMap,
    ffi::{CStr, CString, c_char, c_int, c_void},
    mem::{MaybeUninit, size_of, zeroed},
    path::Path,
    time::Instant,
};

use core_foundation::{
    base::{CFType, TCFType as _},
    dictionary::{CFDictionary, CFMutableDictionaryRef},
    number::CFNumber,
    string::CFString,
};

use crate::{end::Member, flow};

use super::{Disk, Gpu, Memory, Process, Sample, tidy_cpu_name};

pub struct Sampler {
    pub cpu_name: String,
    cpu_before: Vec<(u64, u64)>,
    process_before: HashMap<i32, u64>,
    sampled_at: Option<Instant>,
    names: HashMap<i32, String>,
    flow: flow::Meter,
    memory_total: u64,
    /// Nanoseconds in one step of the clock that counts processor time.
    tick: f64,
}

impl Default for Sampler {
    fn default() -> Self {
        Self::new()
    }
}

/// Reads a value whose type has no pointers and is valid for any bytes.
fn sysctl<T: Copy>(name: &CStr) -> Option<T> {
    let mut value = MaybeUninit::<T>::zeroed();
    let mut length = size_of::<T>();
    // SAFETY: the buffer is as long as said, and the caller picks a plain type.
    unsafe {
        let status = libc::sysctlbyname(
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        );
        (status == 0 && length == size_of::<T>()).then(|| value.assume_init())
    }
}

fn sysctl_text(name: &CStr) -> Option<String> {
    let mut text = [0u8; 256];
    let mut length = text.len();
    // SAFETY: the buffer is as long as said.
    let status = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            text.as_mut_ptr().cast(),
            &mut length,
            std::ptr::null_mut(),
            0,
        )
    };
    (status == 0).then(|| {
        CStr::from_bytes_until_nul(&text)
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    })
}

#[allow(deprecated, reason = "libc suggests another crate for these few calls")]
fn host() -> libc::mach_port_t {
    // SAFETY: the call has no preconditions.
    unsafe { libc::mach_host_self() }
}

impl Sampler {
    #[allow(deprecated)]
    pub fn new() -> Self {
        let mut base = libc::mach_timebase_info { numer: 0, denom: 0 };
        // SAFETY: the call fills in plain data.
        unsafe { libc::mach_timebase_info(&mut base) };
        Sampler {
            cpu_name: tidy_cpu_name(&sysctl_text(c"machdep.cpu.brand_string").unwrap_or_default()),
            cpu_before: Vec::new(),
            process_before: HashMap::new(),
            sampled_at: None,
            names: HashMap::new(),
            flow: Default::default(),
            memory_total: sysctl::<u64>(c"hw.memsize").unwrap_or(0),
            tick: f64::from(base.numer.max(1)) / f64::from(base.denom.max(1)),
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
        let mut load = [0.0; 3];
        // SAFETY: the array has room for the three numbers asked for.
        let loads = unsafe { libc::getloadavg(load.as_mut_ptr(), 3) };
        Sample {
            cpu,
            cores,
            // Apple's own chips don't say.
            cpu_mhz: sysctl::<u64>(c"hw.cpufrequency").map_or(0, |hertz| (hertz / 1_000_000) as u32),
            cpu_temp: None,
            load: (loads > 0).then_some(load[0] as f32),
            memory: self.memory(),
            gpu: gpu(self.memory_total),
            processes,
            process_count,
            flow: self.flow.read(),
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
        let now = processor_ticks();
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

    /// "Used" and "cached" as Activity Monitor counts them.
    fn memory(&self) -> Memory {
        let mut stats: libc::vm_statistics64 = unsafe { zeroed() };
        let mut count = (size_of::<libc::vm_statistics64>() / size_of::<c_int>()) as u32;
        // SAFETY: the struct is plain data, and `count` says how long it is.
        let status = unsafe {
            libc::host_statistics64(
                host(),
                libc::HOST_VM_INFO64,
                (&raw mut stats).cast(),
                &mut count,
            )
        };
        if status != 0 {
            return Memory::default();
        }
        // SAFETY: sysconf has no preconditions.
        let page = unsafe { libc::sysconf(libc::_SC_PAGESIZE) }.max(1) as u64;
        let pages = |count: u32| u64::from(count) * page;
        let swap = sysctl::<libc::xsw_usage>(c"vm.swapusage");
        Memory {
            total: self.memory_total,
            used: pages(stats.internal_page_count).saturating_sub(pages(stats.purgeable_count))
                + pages(stats.wire_count)
                + pages(stats.compressor_page_count),
            cached: pages(stats.external_page_count) + pages(stats.purgeable_count),
            swap_total: swap.map_or(0, |swap| swap.xsu_total),
            swap_used: swap.map_or(0, |swap| swap.xsu_used),
        }
    }

    /// Groups processes by app, so a browser is one row and not forty. macOS shows a normal user
    /// only the figures of their own processes.
    fn processes(&mut self, elapsed: f64, cores: usize) -> (Vec<Process>, usize) {
        let pids = process_ids();
        let mut before = std::mem::take(&mut self.process_before);
        let mut names = std::mem::take(&mut self.names);
        let mut groups: HashMap<String, Process> = HashMap::new();
        let capacity = (elapsed * 1e9 * cores.max(1) as f64).max(1.0);
        for &pid in &pids {
            let Some((ticks, memory, started)) = usage(pid) else {
                continue;
            };
            let spent = before
                .remove(&pid)
                .map_or(0, |earlier| ticks.saturating_sub(earlier));
            self.process_before.insert(pid, ticks);
            let name = names.remove(&pid).or_else(|| process_name(pid));
            let Some(name) = name else {
                continue;
            };
            self.names.insert(pid, name.clone());
            let group = groups.entry(name.clone()).or_insert_with(|| Process {
                    identity: None,
                name,
                count: 0,
                members: Vec::new(),
                cpu: 0.0,
                memory: 0,
            });
            group.count += 1;
            group.members.push(Member { pid: pid as u32, started });
            group.memory += memory;
            if elapsed > 0.0 {
                group.cpu += (spent as f64 * self.tick / capacity) as f32;
            }
        }
        (groups.into_values().collect(), pids.len())
    }
}

/// `(busy, total)` ticks for each logical CPU.
#[allow(deprecated)]
fn processor_ticks() -> Vec<(u64, u64)> {
    let mut count = 0;
    let mut info: libc::processor_info_array_t = std::ptr::null_mut();
    let mut length = 0;
    // SAFETY: on success `info` holds `count` structs, which are ours to hand back.
    unsafe {
        let status = libc::host_processor_info(
            host(),
            libc::PROCESSOR_CPU_LOAD_INFO,
            &mut count,
            &mut info,
            &mut length,
        );
        if status != 0 || info.is_null() {
            return Vec::new();
        }
        let loads = std::slice::from_raw_parts(
            info.cast::<libc::processor_cpu_load_info>(),
            count as usize,
        );
        let ticks = loads
            .iter()
            .map(|load| {
                let total: u64 = load.cpu_ticks.iter().map(|&ticks| u64::from(ticks)).sum();
                let idle = u64::from(load.cpu_ticks[libc::CPU_STATE_IDLE as usize]);
                (total - idle, total)
            })
            .collect();
        libc::vm_deallocate(
            libc::mach_task_self(),
            info as libc::vm_address_t,
            length as usize * size_of::<c_int>(),
        );
        ticks
    }
}

pub(crate) fn process_ids() -> Vec<i32> {
    // SAFETY: with no buffer the call returns how many there are. Then the buffer is as long as
    // said, with room for a few that start in between.
    unsafe {
        let count = libc::proc_listallpids(std::ptr::null_mut(), 0).max(0) as usize + 64;
        let mut pids = vec![0i32; count];
        let filled = libc::proc_listallpids(
            pids.as_mut_ptr().cast(),
            (pids.len() * size_of::<i32>()) as c_int,
        );
        pids.truncate(filled.max(0) as usize);
        pids.retain(|&pid| pid > 0);
        pids
    }
}

/// `(processor time in clock steps, memory as Activity Monitor shows it, when it started)`.
fn usage(pid: i32) -> Option<(u64, u64, u64)> {
    // SAFETY: the struct is plain data of the version asked for.
    unsafe {
        let mut usage: libc::rusage_info_v4 = zeroed();
        let status = libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V4, (&raw mut usage).cast());
        (status == 0).then_some((
            usage.ri_user_time + usage.ri_system_time,
            usage.ri_phys_footprint,
            usage.ri_proc_start_abstime,
        ))
    }
}

/// When a process started, by the computer's own clock. `None` once it is gone.
pub(crate) fn started(pid: u32) -> Option<u64> {
    usage(pid as i32).map(|(.., started)| started)
}

pub(crate) fn owner(pid: u32) -> Option<u32> {
    let size = size_of::<libc::proc_bsdinfo>() as c_int;
    // SAFETY: the struct is plain data, and as long as said.
    unsafe {
        let mut info: libc::proc_bsdinfo = zeroed();
        let got = libc::proc_pidinfo(
            pid as i32,
            libc::PROC_PIDTBSDINFO,
            0,
            (&raw mut info).cast(),
            size,
        );
        (got == size).then_some(info.pbi_uid)
    }
}

pub(crate) fn process_path(pid: i32) -> Option<String> {
    let mut path = [0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: the buffer is as long as said.
    let length =
        unsafe { libc::proc_pidpath(pid, path.as_mut_ptr().cast(), path.len() as u32) };
    (length > 0).then(|| String::from_utf8_lossy(&path[..length as usize]).into_owned())
}

/// `vnode_fdinfowithpath` of `sys/proc_info.h`.
#[repr(C)]
#[derive(Clone, Copy)]
struct OpenFile {
    flags: u32,
    status: u32,
    offset: i64,
    kind: i32,
    guard: u32,
    vnode: libc::vnode_info_path,
}

/// Files that a process of this user has open.
pub(crate) fn open_files(pid: i32) -> Vec<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    const VNODE: u32 = 1;
    const PATH_INFO: c_int = 2;
    let step = size_of::<libc::proc_fdinfo>();
    // SAFETY: with no buffer the call says how much room it needs. After that every buffer is as
    // long as said, and holds plain data.
    unsafe {
        let needed = libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, std::ptr::null_mut(), 0);
        if needed <= 0 {
            return Vec::new();
        }
        let mut files: Vec<libc::proc_fdinfo> = Vec::with_capacity(needed as usize / step + 8);
        let got = libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            files.as_mut_ptr().cast(),
            (files.capacity() * step) as c_int,
        );
        files.set_len(got.max(0) as usize / step);
        files
            .iter()
            .filter(|file| file.proc_fdtype == VNODE)
            .filter_map(|file| {
                let mut info: OpenFile = zeroed();
                let size = size_of::<OpenFile>() as c_int;
                let got = libc::proc_pidfdinfo(
                    pid,
                    file.proc_fd,
                    PATH_INFO,
                    (&raw mut info).cast(),
                    size,
                );
                let path = CStr::from_ptr((&raw const info.vnode.vip_path).cast::<c_char>());
                (got == size && !path.is_empty())
                    .then(|| std::ffi::OsStr::from_bytes(path.to_bytes()).into())
            })
            .collect()
    }
}

fn process_name(pid: i32) -> Option<String> {
    Some(app_of(&process_path(pid)?))
}

/// Helpers sit inside the app they belong to, so the outermost app gives the name.
pub fn app_of(path: &str) -> String {
    let bundle = path
        .split('/')
        .find_map(|part| part.strip_suffix(".app"))
        .filter(|name| !name.is_empty());
    bundle
        .or_else(|| path.rsplit('/').next())
        .unwrap_or(path)
        .to_string()
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOServiceMatching(name: *const c_char) -> CFMutableDictionaryRef;
    fn IOServiceGetMatchingServices(port: u32, matching: *const c_void, iterator: *mut u32) -> c_int;
    fn IOIteratorNext(iterator: u32) -> u32;
    fn IORegistryEntryCreateCFProperties(
        entry: u32,
        properties: *mut CFMutableDictionaryRef,
        allocator: *const c_void,
        options: u32,
    ) -> c_int;
    fn IOObjectRelease(object: u32) -> c_int;
}

/// The properties of every service of a class, as the registry has them now.
pub(crate) fn io_services(class: &CStr) -> Vec<CFDictionary<CFString, CFType>> {
    let mut found = Vec::new();
    // SAFETY: matching takes over the dictionary, every object is released once, and the
    // properties are ours by the create rule.
    unsafe {
        let mut iterator = 0;
        let matching = IOServiceMatching(class.as_ptr());
        if matching.is_null()
            || IOServiceGetMatchingServices(0, matching.cast_const().cast(), &mut iterator) != 0
        {
            return found;
        }
        loop {
            let service = IOIteratorNext(iterator);
            if service == 0 {
                break;
            }
            let mut properties: CFMutableDictionaryRef = std::ptr::null_mut();
            if IORegistryEntryCreateCFProperties(service, &mut properties, std::ptr::null(), 0) == 0
                && !properties.is_null()
            {
                found.push(CFDictionary::wrap_under_create_rule(properties.cast_const()));
            }
            IOObjectRelease(service);
        }
        IOObjectRelease(iterator);
    }
    found
}

pub(crate) fn number(properties: &CFDictionary<CFString, CFType>, key: &str) -> Option<i64> {
    properties
        .find(CFString::new(key))?
        .downcast::<CFNumber>()?
        .to_i64()
}

fn gpu(memory_total: u64) -> Option<Gpu> {
    let cards = io_services(c"IOAccelerator");
    let card = cards
        .iter()
        .find(|card| card.contains_key(&CFString::new("PerformanceStatistics")))?;
    let name = card
        .find(CFString::new("model"))
        .and_then(|model| {
            // Text on Apple's chips, bytes on older Macs.
            model
                .downcast::<CFString>()
                .map(|text| text.to_string())
                .or_else(|| {
                    let bytes = model.downcast::<core_foundation::data::CFData>()?;
                    Some(
                        String::from_utf8_lossy(bytes.bytes())
                            .trim_end_matches('\0')
                            .to_string(),
                    )
                })
        })
        .unwrap_or_else(|| "GPU".into());
    let statistics = card
        .find(CFString::new("PerformanceStatistics"))?
        .downcast::<CFDictionary>()?;
    // SAFETY: the keys of this dictionary are text, and any value is a CFType.
    let statistics: CFDictionary<CFString, CFType> =
        unsafe { CFDictionary::wrap_under_get_rule(statistics.as_concrete_TypeRef()) };
    let used = number(&statistics, "In use system memory")
        .or_else(|| number(&statistics, "vramUsedBytes"));
    let own = number(card, "VRAM,totalMB").map(|mib| (mib as u64) << 20);
    Some(Gpu {
        name,
        busy: number(&statistics, "Device Utilization %")
            .or_else(|| number(&statistics, "GPU Activity(%)"))
            .map(|percent| (percent as f32 / 100.0).clamp(0.0, 1.0)),
        memory_used: used.map(|bytes| bytes.max(0) as u64),
        // The chips share one memory.
        memory_total: Some(own.unwrap_or(memory_total)),
        temp: number(&statistics, "Temperature(C)").map(|degrees| degrees as f32),
        watts: number(&statistics, "Total Power(W)").map(|watts| watts as f32),
        mhz: number(&statistics, "Core Clock(MHz)").map(|mhz| mhz as u32),
    })
}

pub fn disk(path: &Path) -> Disk {
    use std::os::unix::ffi::OsStrExt as _;
    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return Disk::default();
    };
    // SAFETY: `statfs` is plain data and the path is NUL-terminated.
    unsafe {
        let mut stat: libc::statfs = zeroed();
        if libc::statfs(path.as_ptr(), &mut stat) != 0 {
            return Disk::default();
        }
        let block = u64::from(stat.f_bsize);
        Disk {
            total: stat.f_blocks * block,
            free: stat.f_bavail * block,
        }
    }
}
