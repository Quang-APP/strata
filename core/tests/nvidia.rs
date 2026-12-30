#![cfg(target_os = "linux")]
//! Talks to a stand-in for NVIDIA's library, built from `fake_nvml.c`. Needs a C compiler.

use std::process::Command;

use strata_core::vitals::{GpuReader,Sampler};
use std::{sync::atomic::{AtomicU64,Ordering},time::Duration};

#[test]
fn reads_an_nvidia_card() {
    let library = std::env::temp_dir().join(format!("strata-nvml-{}.so", std::process::id()));
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_nvml.c");
    let built = Command::new("cc")
        .args(["-shared", "-fPIC", "-o"])
        .args([library.as_os_str(), source.as_ref()])
        .status();
    if !built.is_ok_and(|status| status.success()) {
        eprintln!("skipped: no C compiler");
        return;
    }
    // SAFETY: this is the only test in this binary, so no other thread reads the environment.
    unsafe { std::env::set_var("STRATA_NVML", &library) };
    let mut sampler=Sampler::new();
    let gpu = sampler.sample().gpu.unwrap();
    assert_eq!(gpu.name, "GeForce RTX 3050");
    assert_eq!(gpu.busy, Some(0.42));
    assert_eq!(gpu.memory_used, Some(3 << 30));
    assert_eq!(gpu.memory_total, Some(8 << 30));
    assert_eq!(gpu.temp, Some(57.0));
    assert_eq!(gpu.watts, None);
    assert_eq!(gpu.mhz, Some(1740));
    struct Child(std::process::Child);
    impl Drop for Child{fn drop(&mut self){let _=self.0.kill();let _=self.0.wait();}}
    let child=Child(Command::new("sleep").arg("30").spawn().unwrap());
    let pid=child.0.id();
    std::thread::sleep(Duration::from_millis(100));
    // Same single test binary, controlled fixture process only.
    unsafe{std::env::set_var("STRATA_FAKE_GRAPHICS_PID",pid.to_string());}
    let groups=sampler.sample().processes;
    assert!(groups.iter().any(|p|p.members.iter().any(|m|m.pid==pid)));
    let selected=AtomicU64::new(1);
    let mut reader=GpuReader::new(1);
    let first=reader.read_if_due(&groups,&selected).unwrap();
    let own=first.rows.iter().find(|r|r.process.members.iter().any(|m|m.pid==std::process::id())).unwrap();
    assert_eq!(own.memory,Some(96<<20));assert_eq!(own.busy,None);
    let graphics=first.rows.iter().find(|r|r.process.members.iter().any(|m|m.pid==pid)).unwrap();
    assert_eq!(graphics.memory,Some(16<<20));
    assert_eq!(graphics.busy,None);
    assert!(reader.read_if_due(&groups,&selected).is_none());
    std::thread::sleep(Duration::from_millis(2100));
    let groups=sampler.sample().processes;
    let second=reader.read_if_due(&groups,&selected).unwrap();
    let own=second.rows.iter().find(|r|r.process.members.iter().any(|m|m.pid==std::process::id())).unwrap();
    assert_eq!(own.memory,Some(96<<20)); assert_eq!(own.busy,Some(0.75));
    let graphics=second.rows.iter().find(|r|r.process.members.iter().any(|m|m.pid==pid)).unwrap();
    assert_eq!(graphics.busy,Some(0.20));assert_eq!(graphics.memory,Some(16<<20));
    selected.store(0,Ordering::Release);
    assert!(reader.read_if_due(&groups,&selected).is_none());drop(reader);
    selected.store(2,Ordering::Release);
    let mut reopened=GpuReader::new(2);let after=reopened.read_if_due(&groups,&selected).unwrap();
    assert_eq!(after.rows.iter().find(|r|r.process.members.iter().any(|m|m.pid==pid)).unwrap().busy,None);
    drop(reopened);
    std::fs::remove_file(library).unwrap();
}
