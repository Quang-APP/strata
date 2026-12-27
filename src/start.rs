//! What happens before the window, and how the start is timed.

#[cfg(target_os = "linux")]
pub use linux::*;
#[cfg(target_os = "macos")]
pub use macos::*;
#[cfg(windows)]
pub use windows::*;

struct Tracer;

impl log::Log for Tracer {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            report(&format!("{}: {}", record.level(), record.args()));
        }
    }

    fn flush(&self) {}
}

/// With `STRATA_TRACE=1`, warnings of GPUI are printed too.
pub fn trace_warnings() {
    if std::env::var_os("STRATA_TRACE").is_some() && log::set_logger(&Tracer).is_ok() {
        log::set_max_level(log::LevelFilter::Warn);
    }
}

/// With `STRATA_TRACE=1`, prints how long after its launch the app reached a point.
pub fn trace(point: &str) {
    if std::env::var_os("STRATA_TRACE").is_some()
        && let Some(seconds) = since_launch()
    {
        report(&format!("{:6.0} ms  {point}", seconds * 1000.0));
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use crate::desktop;

    pub fn prepare() {
        pick_vulkan_drivers();
        // One arena keeps freed memory reusable instead of scattering it over a pool per thread.
        // SAFETY: called before any other thread starts.
        unsafe {
            libc::mallopt(libc::M_ARENA_MAX, 2);
            libc::mallopt(libc::M_TRIM_THRESHOLD, 256 << 10);
            libc::mallopt(libc::M_MMAP_THRESHOLD, 128 << 10);
        }
    }

    pub fn report(line: &str) {
        eprintln!("{line}");
    }

    pub fn could_not_open(error: &str) {
        try_again_with_all_drivers();
        eprintln!("strata: could not open a window: {error}");
    }

    /// Asks the Vulkan loader for the drivers of the graphics cards that are present, and no others.
    ///
    /// Left alone, it loads every driver installed. On a desktop with an NVIDIA card that includes
    /// Mesa's software renderer, which brings all of LLVM along.
    fn pick_vulkan_drivers() {
        let untouched = [
            desktop::DRIVER_FILTER,
            "VK_ICD_FILENAMES",
            "VK_DRIVER_FILES",
            ALL_DRIVERS,
        ]
        .iter()
        .all(|key| std::env::var_os(key).is_none());
        if !untouched {
            return;
        }
        let mut wanted = Vec::new();
        for entry in std::fs::read_dir("/sys/class/drm")
            .into_iter()
            .flatten()
            .flatten()
        {
            if !entry.file_name().as_encoded_bytes().starts_with(b"renderD") {
                continue;
            }
            let vendor = std::fs::read_to_string(entry.path().join("device/vendor"));
            wanted.push(match vendor.as_deref().map(str::trim) {
                Ok("0x10de") if std::path::Path::new("/proc/driver/nvidia/version").exists() => {
                    "*nvidia*"
                }
                Ok("0x10de") => "*nouveau*",
                Ok("0x8086") => "*intel*",
                Ok("0x1002") => "*radeon*,*amd*",
                // Something else, such as a virtual machine: let the loader look at everything.
                _ => return,
            });
        }
        if !wanted.is_empty() {
            // SAFETY: called before any other thread starts.
            unsafe { std::env::set_var(desktop::DRIVER_FILTER, wanted.join(",")) };
        }
    }

    /// Set for a second attempt with every driver, when none of the picked ones could draw.
    const ALL_DRIVERS: &str = "STRATA_ALL_DRIVERS";

    fn try_again_with_all_drivers() {
        use std::os::unix::process::CommandExt as _;
        if std::env::var_os(ALL_DRIVERS).is_none()
            && let Ok(program) = std::env::current_exe()
        {
            // Replaces this process, and returns only if that fails.
            let _ = std::process::Command::new(program)
                .env_remove(desktop::DRIVER_FILTER)
                .env(ALL_DRIVERS, "1")
                .exec();
        }
    }

    pub fn since_launch() -> Option<f64> {
        // Field 22 of `stat` is the moment the kernel started this process, in ticks since boot.
        let stat = std::fs::read_to_string("/proc/self/stat").ok()?;
        let started: f64 = stat
            .rsplit_once(')')?
            .1
            .split(' ')
            .nth(20)?
            .parse()
            .ok()?;
        // SAFETY: `timespec` is plain data and the call fills it in.
        unsafe {
            let mut now: libc::timespec = std::mem::zeroed();
            libc::clock_gettime(libc::CLOCK_BOOTTIME, &mut now);
            let ticks = libc::sysconf(libc::_SC_CLK_TCK) as f64;
            Some(now.tv_sec as f64 + now.tv_nsec as f64 / 1e9 - started / ticks)
        }
    }
}

#[cfg(target_os = "macos")]
mod macos {
    pub fn prepare() {}

    pub fn report(line: &str) {
        eprintln!("{line}");
    }

    pub fn could_not_open(error: &str) {
        eprintln!("strata: could not open a window: {error}");
    }

    pub fn since_launch() -> Option<f64> {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = size_of::<libc::proc_bsdinfo>() as i32;
        // SAFETY: the buffer is as large as the call is told.
        let got = unsafe {
            libc::proc_pidinfo(
                libc::getpid(),
                libc::PROC_PIDTBSDINFO,
                0,
                (&raw mut info).cast(),
                size,
            )
        };
        let started = info.pbi_start_tvsec as f64 + info.pbi_start_tvusec as f64 / 1e6;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .ok()?;
        (got == size).then(|| now.as_secs_f64() - started)
    }
}

#[cfg(windows)]
mod windows {
    use windows::{
        Win32::{
            Foundation::FILETIME,
            System::{
                Console::{ATTACH_PARENT_PROCESS, AttachConsole},
                SystemInformation::GetSystemTimePreciseAsFileTime,
                Threading::{GetCurrentProcess, GetProcessTimes},
            },
            UI::WindowsAndMessaging::{MB_ICONERROR, MB_OK, MessageBoxW},
        },
        core::{HSTRING, w},
    };

    pub fn prepare() {
        if std::env::var_os("STRATA_TRACE").is_some() {
            // A program with windows gets no console, so borrow the one it was started from.
            // SAFETY: the call has no preconditions, and may fail.
            let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
        }
    }

    pub fn report(line: &str) {
        // Not `eprintln!`, which panics when there is nowhere to print.
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), "{line}");
    }

    pub fn could_not_open(error: &str) {
        report(error);
        let text = HSTRING::from(format!(
            "Strata could not open its window.\n\n{error}\n\nIt needs a graphics driver with DirectX 11."
        ));
        // SAFETY: both texts are NUL-terminated.
        unsafe { MessageBoxW(None, &text, w!("Strata"), MB_OK | MB_ICONERROR) };
    }

    pub fn since_launch() -> Option<f64> {
        let mut times = [FILETIME::default(); 4];
        let [created, exited, kernel, user] = &mut times;
        // SAFETY: the calls fill in plain data.
        let now = unsafe {
            GetProcessTimes(GetCurrentProcess(), created, exited, kernel, user).ok()?;
            GetSystemTimePreciseAsFileTime()
        };
        let ticks =
            |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
        Some(ticks(now).saturating_sub(ticks(times[0])) as f64 / 1e7)
    }
}
