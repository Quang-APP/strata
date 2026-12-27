use std::{fs, path::Path};

use super::{Battery, Totals};

pub fn totals() -> Totals {
    let mut totals = Totals::default();
    let network = fs::read_to_string("/proc/net/dev").unwrap_or_default();
    (totals.down, totals.up) = sum_network(&network, |name| {
        // Real adapters have a device behind them. Bridges, tunnels and Docker repeat the same bytes.
        Path::new("/sys/class/net").join(name).join("device").exists()
    });
    let disks = fs::read_to_string("/proc/diskstats").unwrap_or_default();
    (totals.read, totals.write) = sum_disks(&disks, |name| {
        // Whole disks, not the partitions on them or the volumes made from them.
        Path::new("/sys/block").join(name).join("device").exists()
    });
    totals
}

pub fn sum_network(text: &str, real: impl Fn(&str) -> bool) -> (u64, u64) {
    text.lines()
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| real(name.trim()))
        .fold((0, 0), |(down, up), (_, numbers)| {
            let numbers: Vec<u64> =
                numbers.split_ascii_whitespace().filter_map(|n| n.parse().ok()).collect();
            let at = |ix: usize| numbers.get(ix).copied().unwrap_or(0);
            (down + at(0), up + at(8))
        })
}

pub fn sum_disks(text: &str, real: impl Fn(&str) -> bool) -> (u64, u64) {
    text.lines().fold((0, 0), |(read, write), line| {
        let fields: Vec<&str> = line.split_ascii_whitespace().collect();
        if fields.len() < 10 || !real(fields[2]) {
            return (read, write);
        }
        // Always 512 here, whatever the disk uses.
        let bytes = |ix: usize| fields[ix].parse::<u64>().unwrap_or(0) * 512;
        (read + bytes(5), write + bytes(9))
    })
}

pub fn battery() -> Option<Battery> {
    battery_in(Path::new("/sys/class/power_supply"))
}

pub fn battery_in(folder: &Path) -> Option<Battery> {
    fs::read_dir(folder).ok()?.flatten().find_map(|entry| {
        let path = entry.path();
        let text = |name: &str| {
            Some(fs::read_to_string(path.join(name)).ok()?.trim().to_string())
        };
        // A mouse or a headset has a battery too, with the scope "Device".
        if text("type")? != "Battery" || text("scope").as_deref() == Some("Device") {
            return None;
        }
        let number = |name: &str| text(name)?.parse::<f64>().ok();
        // Laptops count either energy or charge.
        let pair = |energy: &str, charge: &str| number(energy).or_else(|| number(charge));
        let now = pair("energy_now", "charge_now");
        let full = pair("energy_full", "charge_full");
        let new = pair("energy_full_design", "charge_full_design");
        let speed = pair("power_now", "current_now").map(f64::abs).filter(|speed| *speed > 0.0);
        let status = text("status").unwrap_or_default();
        let charging = status == "Charging";
        let left = match status.as_str() {
            "Charging" => full.zip(now).map(|(full, now)| full - now),
            "Discharging" => now,
            _ => None,
        };
        Some(Battery {
            charge: (number("capacity")
                .or_else(|| Some(now? / full? * 100.0))? as f32
                / 100.0)
                .clamp(0.0, 1.0),
            charging,
            minutes: left
                .zip(speed)
                .map(|(left, speed)| (left / speed * 60.0) as u32)
                .filter(|minutes| (1..6000).contains(minutes)),
            health: full
                .zip(new)
                .filter(|(_, new)| *new > 0.0)
                .map(|(full, new)| (full / new).clamp(0.0, 1.0) as f32),
        })
    })
}
