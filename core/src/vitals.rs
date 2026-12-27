//! Live CPU, memory, GPU and process readings, straight from the system and NVIDIA's NVML.

#[cfg(target_os = "macos")]
#[path = "vitals/macos.rs"]
mod platform;
#[cfg(all(unix, not(target_os = "macos")))]
#[path = "vitals/linux.rs"]
mod platform;
#[cfg(windows)]
#[path = "vitals/windows.rs"]
mod platform;

#[cfg(not(target_os = "macos"))]
mod nvml;

pub use platform::*;

use crate::{end::Member, flow::{Battery, Flow}};

#[derive(Clone, Default, Debug)]
pub struct Sample {
    /// Busy share of each logical CPU, 0 to 1.
    pub cores: Vec<f32>,
    pub cpu: f32,
    pub cpu_mhz: u32,
    pub cpu_temp: Option<f32>,
    /// Threads running or waiting to, averaged over a minute. Windows has no such figure.
    pub load: Option<f32>,
    pub memory: Memory,
    pub gpu: Option<Gpu>,
    pub processes: Vec<Process>,
    pub process_count: usize,
    pub flow: Flow,
    pub battery: Option<Battery>,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Memory {
    pub total: u64,
    pub used: u64,
    /// File cache the kernel gives back on demand.
    pub cached: u64,
    pub swap_total: u64,
    pub swap_used: u64,
}

#[derive(Clone, Default, Debug)]
pub struct Gpu {
    pub name: String,
    pub busy: Option<f32>,
    pub memory_used: Option<u64>,
    pub memory_total: Option<u64>,
    pub temp: Option<f32>,
    pub watts: Option<f32>,
    pub mhz: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Process {
    pub name: String,
    pub count: u32,
    pub members: Vec<Member>,
    /// Share of the whole machine, 0 to 1.
    pub cpu: f32,
    pub memory: u64,
}

/// Size and free space of the filesystem that holds `path`.
#[derive(Clone, Copy, Default, Debug)]
pub struct Disk {
    pub total: u64,
    /// What a normal user can still write.
    pub free: u64,
}

/// `Intel(R) Core(TM) i7-1165G7 CPU @ 2.80GHz` reads as `Intel Core i7-1165G7`.
fn tidy_cpu_name(raw: &str) -> String {
    let mut name = raw.split('@').next().unwrap_or(raw).to_string();
    for noise in [
        "(R)",
        "(TM)",
        "(tm)",
        " CPU",
        " Processor",
        " with Radeon Graphics",
    ] {
        name = name.replace(noise, "");
    }
    name.split_whitespace().collect::<Vec<_>>().join(" ")
}
