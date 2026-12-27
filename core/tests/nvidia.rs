#![cfg(target_os = "linux")]
//! Talks to a stand-in for NVIDIA's library, built from `fake_nvml.c`. Needs a C compiler.

use std::process::Command;

use strata_core::vitals::Sampler;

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
    let gpu = Sampler::new().sample().gpu.unwrap();
    std::fs::remove_file(library).unwrap();
    assert_eq!(gpu.name, "GeForce RTX 3050");
    assert_eq!(gpu.busy, Some(0.42));
    assert_eq!(gpu.memory_used, Some(3 << 30));
    assert_eq!(gpu.memory_total, Some(8 << 30));
    assert_eq!(gpu.temp, Some(57.0));
    assert_eq!(gpu.watts, None);
    assert_eq!(gpu.mhz, Some(1740));
}
