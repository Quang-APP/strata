//! Made-up readings of a busy desktop. Only built with the `demo` feature.

use std::sync::atomic::{AtomicU32, Ordering::Relaxed};

use crate::vitals::{Gpu, Memory, Process, Sample};

static STEP: AtomicU32 = AtomicU32::new(0);

fn noise(seed: u32) -> f32 {
    let mut value = seed.wrapping_mul(0x9E37_79B9) ^ 0x1234_5678;
    value ^= value >> 15;
    value = value.wrapping_mul(0x85eb_ca6b);
    value ^= value >> 13;
    (value & 0xffff) as f32 / 65535.0
}

pub fn sample(cpu_name: &mut String) -> Sample {
    *cpu_name = "Simulated 16-thread CPU".into();
    let step = STEP.fetch_add(1, Relaxed);
    let t = step as f32;
    let cores: Vec<f32> = (0..16u32)
        .map(|core| {
            let slow = 0.5 + 0.5 * (t * (0.11 + 0.013 * core as f32) + core as f32 * 1.7).sin();
            let burst = if noise(core * 977 + step / 5) > 0.74 {
                0.45
            } else {
                0.0
            };
            (0.04 + slow * slow * 0.34 + burst + noise(core * 31 + step) * 0.16).min(1.0)
        })
        .collect();
    let cpu = cores.iter().sum::<f32>() / 16.0;
    let gib = |value: f32| (value * (1u64 << 30) as f32) as u64;
    let process = |name: &str, count, cpu: f32, memory: f32| Process {
                    identity: None,
        name: name.into(),
        count,
        members: Vec::new(),
        cpu: cpu * (0.7 + 0.6 * noise(step ^ (memory * 1000.0) as u32)),
        memory: gib(memory),
    };
    Sample {
        cpu,
        cores,
        cpu_mhz: 3900 + (noise(step) * 500.0) as u32,
        cpu_temp: Some(58.0 + 9.0 * cpu),
        load: (!cfg!(windows)).then_some(4.31),
        memory: Memory {
            total: gib(15.5),
            used: gib(9.3 + 0.9 * (t * 0.09).sin()),
            cached: gib(3.6),
            swap_total: gib(4.0),
            swap_used: gib(0.41),
        },
        gpu: Some(Gpu {
            name: "Simulated GPU".into(),
            busy: Some((0.42 + 0.27 * (t * 0.16).sin() + 0.16 * noise(step + 9)).clamp(0.0, 1.0)),
            memory_used: Some(gib(2.7)),
            memory_total: Some(gib(4.0)),
            temp: Some(61.0),
            watts: Some(47.0),
            mhz: Some(1740),
        }),
        processes: vec![
            process("godot", 1, 0.118, 1.42),
            process("cargo", 6, 0.094, 1.1),
            process("chrome", 38, 0.061, 3.9),
            process("code", 14, 0.032, 1.6),
            process("gnome-shell", 1, 0.021, 0.42),
            process("php-fpm", 9, 0.012, 0.61),
            process("mysqld", 1, 0.008, 0.52),
            process("Xorg", 1, 0.007, 0.18),
            process("node", 3, 0.005, 0.71),
            process("pipewire", 2, 0.003, 0.03),
            process("strata", 1, 0.002, 0.07),
            process("Slack", 7, 0.001, 0.68),
        ],
        process_count: 412,
        flow: crate::flow::Flow {
            down: 4.2e6 * f64::from(0.3 + noise(step / 3)),
            up: 0.4e6 * f64::from(noise(step / 2 + 5)),
            read: 38e6 * f64::from(noise(step / 4 + 9)).powi(3),
            write: 12e6 * f64::from(noise(step / 2 + 13)),
        },
        battery: Some(crate::flow::Battery {
            charge: 0.82,
            charging: false,
            minutes: Some(214),
            health: Some(0.93),
        }),
    }
}

pub fn drives() -> Vec<crate::health::Drive> {
    use crate::health::{Drive, Kind};
    vec![
        Drive {
            name: "Simulated NVMe 1TB".into(),
            size: 1_000_204_886_016,
            kind: Kind::Ssd,
            failing: Some(false),
            worn: Some(0.07),
            spare: Some((1.0, 0.1)),
            errors: Some(0),
            celsius: Some(41.0),
            hours: Some(4321),
            written: Some(18_400_000_000_000),
            ..Drive::default()
        },
        Drive {
            name: "Simulated hard disk 2TB".into(),
            size: 2_000_398_934_016,
            kind: Kind::HardDisk,
            failing: Some(false),
            bad_sectors: Some(8),
            celsius: Some(36.0),
            hours: Some(26_110),
            ..Drive::default()
        },
    ]
}
