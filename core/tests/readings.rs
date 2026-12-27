#![cfg(target_os = "linux")]
use std::fs;

use strata_core::{system_junk::parse_docker, vitals::*};

#[test]
fn reads_cpu_ticks() {
    let text = "cpu  10 0 10 70 10 0 0 0 5 0\ncpu0 5 0 5 35 5 0 0 0 0 0\nintr 1\ncpu9 1 1 1 1\n";
    assert_eq!(parse_stat(text), [(20, 100), (10, 50)]);
}

#[test]
fn reads_memory() {
    let memory = parse_memory(
        "MemTotal: 1000 kB\nMemFree: 200 kB\nMemAvailable: 600 kB\nSwapTotal: 50 kB\nSwapFree: 40 kB\n",
    );
    assert_eq!(memory.total, 1000 * 1024);
    assert_eq!(memory.used, 400 * 1024);
    assert_eq!(memory.cached, 400 * 1024);
    assert_eq!(memory.swap_used, 10 * 1024);
}

#[test]
fn reads_process_names_with_brackets() {
    let stat =
        "42 (Web (Content) x) S 1 42 42 0 -1 4194304 1 0 0 0 30 12 0 0 20 0 9 0 100 5000 77 0";
    assert_eq!(parse_process(stat), Some(("Web (Content) x", 42, 77, 100)));
}

#[test]
fn samples_this_machine() {
    let mut sampler = Sampler::new();
    sampler.sample();
    std::thread::sleep(std::time::Duration::from_millis(120));
    let sample = sampler.sample();
    assert!(!sample.cores.is_empty());
    assert!(sample.memory.used > 0 && sample.memory.used < sample.memory.total);
    assert!(sample.processes.iter().any(|process| process.memory > 0));
    assert!(sample.processes.iter().all(|process| process.cpu <= 1.05));
}

#[test]
fn reads_amd_cards_from_sysfs() {
    let root = std::env::temp_dir().join(format!("strata-drm-{}", std::process::id()));
    let device = root.join("card1/device");
    fs::create_dir_all(device.join("hwmon/hwmon3")).unwrap();
    fs::create_dir_all(root.join("card1-DP-1")).unwrap();
    for (file, value) in [
        ("vendor", "0x1002"),
        ("gpu_busy_percent", "37"),
        ("mem_info_vram_used", "1073741824"),
        ("mem_info_vram_total", "8589934592"),
        ("hwmon/hwmon3/temp1_input", "51000"),
        ("hwmon/hwmon3/power1_average", "42000000"),
    ] {
        fs::write(device.join(file), format!("{value}\n")).unwrap();
    }
    let gpu = SysfsGpu::detect(root.to_str().unwrap()).unwrap().read();
    fs::remove_dir_all(&root).unwrap();
    assert_eq!(gpu.busy, Some(0.37));
    assert_eq!(gpu.memory_used, Some(1 << 30));
    assert_eq!(gpu.temp, Some(51.0));
    assert_eq!(gpu.watts, Some(42.0));
}

#[test]
fn adds_up_what_docker_can_prune() {
    let reply = br#"HTTP/1.0 200 OK
Content-Type: application/json

{"Images":[{"RepoTags":["app:1"],"Size":500,"SharedSize":0,"Containers":0},
{"RepoTags":["<none>:<none>"],"Size":300,"SharedSize":100,"Containers":0},
{"RepoTags":null,"Size":900,"SharedSize":0,"Containers":2}],
"BuildCache":[{"Size":40,"InUse":false,"Shared":false},{"Size":80,"InUse":true,"Shared":false}]}"#;
    let reply = String::from_utf8_lossy(reply)
        .replacen("OK\n", "OK\r\n", 1)
        .replacen("json\n\n", "json\r\n\r\n", 1);
    assert_eq!(parse_docker(reply.as_bytes()), Some(240));
}
