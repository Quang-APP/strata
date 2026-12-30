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

mod gpu;
pub use gpu::{GpuProcess, GpuProcesses, GpuReader, GpuStatus};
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
    /// Verified identity of the Linux executable and app scope. An unidentified
    /// process is shown individually and cannot be ended by Strata.
    pub identity: Option<ProcessIdentity>,
    pub name: String,
    pub count: u32,
    pub members: Vec<Member>,
    /// Share of the whole machine, 0 to 1.
    pub cpu: f32,
    pub memory: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ProcessIdentity {
    pub exe: std::path::PathBuf,
    pub dev:u64,
    pub ino:u64,
    pub uid:u32,
    pub cgroup:String,
    /// Without a dedicated app scope, never group unrelated instances.
    pub single_pid:Option<u32>,
}

impl Process {
    pub fn same_group(&self,other:&Self)->bool{
        (self.identity.as_ref().zip(other.identity.as_ref()).is_some_and(|(x,y)|x==y)
            &&self.members.iter().any(|m|other.members.contains(m)))
        || (self.identity.is_none()&&other.identity.is_none()&&self.name==other.name
           &&self.members.iter().any(|m|other.members.contains(m)))
    }
    pub fn description(&self)->String{
        self.identity.as_ref().map_or_else(||self.name.clone(),|i|i.exe.display().to_string())
    }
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

#[cfg(test)]
mod process_identity_tests {
    use super::*;
    #[test]
    fn identical_comm_different_executables_and_reused_pid_never_match() {
        let id=ProcessIdentity{exe:"/a/same-truncated-name-one".into(),dev:1,ino:7,uid:1000,cgroup:"/app-example.scope".into(),single_pid:None};
        let a=Process{identity:Some(id.clone()),name:"same-truncated".into(),count:1,members:vec![Member{pid:43,started:123}],cpu:0.0,memory:0};
        let mut b=a.clone();
        b.identity.as_mut().unwrap().ino=8;
        assert!(!a.same_group(&b));
        b.identity=Some(id);
        b.members[0].started=124;
        assert!(!a.same_group(&b));
        b.members[0].started=123;
        assert!(a.same_group(&b));
    }
}
