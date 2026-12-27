//! UDisks, which every common desktop runs, reads the disks with the rights it has. Without it
//! there is still a name and a temperature in `/sys`.

use std::{collections::HashMap, fs, path::Path};

use super::{Drive, Kind};
use crate::dbus::{Bus, Value};

const UDISKS: &str = "org.freedesktop.UDisks2";
const NVME: &str = "org.freedesktop.UDisks2.NVMe.Controller";
const ATA: &str = "org.freedesktop.UDisks2.Drive.Ata";

pub fn drives() -> Vec<Drive> {
    match from_udisks() {
        Some(drives) if !drives.is_empty() => drives,
        _ => from_sys(),
    }
}

fn from_udisks() -> Option<Vec<Drive>> {
    let mut bus = Bus::system().ok()?;
    let objects = bus
        .call(
            UDISKS,
            "/org/freedesktop/UDisks2",
            "org.freedesktop.DBus.ObjectManager",
            "GetManagedObjects",
            &[],
        )
        .ok()?;
    let mut drives = Vec::new();
    for (path, interfaces) in objects.first()?.entries() {
        let Some(mut drive) = interfaces.get("org.freedesktop.UDisks2.Drive").and_then(read_drive) else {
            continue;
        };
        let path = path.as_str().unwrap_or_default();
        let none = [Value::table([])];
        if let Some(nvme) = interfaces.get(NVME) {
            read_nvme(nvme, &mut drive);
            if let Ok(answer) = bus.call(UDISKS, path, NVME, "SmartGetAttributes", &none) {
                answer.iter().for_each(|log| read_nvme_log(log, &mut drive));
            }
        }
        if let Some(ata) = interfaces.get(ATA) {
            read_ata(ata, &mut drive);
            if drive.failing.is_some()
                && let Ok(answer) = bus.call(UDISKS, path, ATA, "SmartGetAttributes", &none)
            {
                answer.iter().for_each(|list| read_attributes(list, &mut drive));
            }
        }
        drives.push(drive);
    }
    drives.sort_by(|a, b| b.size.cmp(&a.size));
    Some(drives)
}

fn read_drive(drive: &Value) -> Option<Drive> {
    let size = drive.get("Size")?.as_f64()? as u64;
    let is = |key: &str| drive.get(key).and_then(Value::as_bool) == Some(true);
    // Card readers without a card, and DVD drives.
    if size == 0 || is("Optical") || drive.get("Media").and_then(Value::as_str).is_some_and(|m| m.starts_with("optical")) {
        return None;
    }
    let name = drive.get("Model").and_then(Value::as_str).unwrap_or_default().trim();
    Some(Drive {
        name: if name.is_empty() { "Disk".into() } else { name.into() },
        size,
        kind: match drive.get("RotationRate").and_then(Value::as_f64) {
            Some(0.0) => Kind::Ssd,
            Some(speed) if speed > 0.0 => Kind::HardDisk,
            _ => Kind::Unknown,
        },
        ..Drive::default()
    })
}

fn read_nvme(nvme: &Value, drive: &mut Drive) {
    drive.kind = Kind::Ssd;
    // 0 means UDisks hasn't read it yet.
    if nvme.get("SmartUpdated").and_then(Value::as_f64).unwrap_or(0.0) == 0.0 {
        return;
    }
    let get = |key: &str| nvme.get(key).and_then(Value::as_f64);
    drive.failing = nvme
        .get("SmartCriticalWarning")
        .map(|list| list.items().iter().any(|warning| warning.as_str() != Some("temperature")));
    drive.celsius = get("SmartTemperature").filter(|k| *k > 0.0).map(|kelvin| (kelvin - 273.15) as f32);
    drive.hours = get("SmartPowerOnHours").map(|hours| hours as u64);
}

fn read_nvme_log(log: &Value, drive: &mut Drive) {
    let get = |key: &str| log.get(key).and_then(Value::as_f64);
    let share = |key: &str| get(key).map(|percent| percent as f32 / 100.0);
    drive.worn = share("percent_used").or(drive.worn);
    drive.spare = share("avail_spare").zip(share("spare_thresh")).or(drive.spare);
    drive.written = get("total_data_written").map(|bytes| bytes as u64).filter(|bytes| *bytes > 0);
    drive.errors = get("media_errors").map(|errors| errors as u64);
}

fn read_ata(ata: &Value, drive: &mut Drive) {
    let is = |key: &str| ata.get(key).and_then(Value::as_bool) == Some(true);
    let get = |key: &str| ata.get(key).and_then(Value::as_f64);
    if !is("SmartSupported") || !is("SmartEnabled") || get("SmartUpdated").unwrap_or(0.0) == 0.0 {
        return;
    }
    drive.failing = Some(is("SmartFailing"));
    drive.celsius = get("SmartTemperature").filter(|k| *k > 0.0).map(|kelvin| (kelvin - 273.15) as f32);
    drive.hours = get("SmartPowerOnSeconds").filter(|s| *s > 0.0).map(|seconds| (seconds / 3600.0) as u64);
    drive.bad_sectors = get("SmartNumBadSectors").filter(|n| *n >= 0.0).map(|sectors| sectors as u64);
}

/// Each is `(id, name, flags, value, worst, threshold, plain value, unit, more)`.
fn read_attributes(list: &Value, drive: &mut Drive) {
    for attribute in list.items() {
        let fields = attribute.items();
        let number = |ix: usize| fields.get(ix).and_then(Value::as_f64);
        let (Some(id), Some(value)) = (number(0), number(3)) else {
            continue;
        };
        // Makers count life in different ones of these. All go from 100 down to 0.
        if drive.kind != Kind::HardDisk && [177.0, 202.0, 231.0, 233.0].contains(&id) && (1.0..=100.0).contains(&value) {
            let worn = 1.0 - value as f32 / 100.0;
            drive.worn = Some(drive.worn.map_or(worn, |known| known.max(worn)));
        }
    }
}

fn from_sys() -> Vec<Drive> {
    let text = |path: &Path| fs::read_to_string(path).ok().map(|text| text.trim().to_string());
    let mut temperatures = HashMap::new();
    for sensor in fs::read_dir("/sys/class/hwmon").into_iter().flatten().flatten() {
        // The sensor and the disk hang off the same device.
        let device = fs::canonicalize(sensor.path().join("device")).ok();
        let millis = text(&sensor.path().join("temp1_input")).and_then(|text| text.parse::<f32>().ok());
        temperatures.extend(device.zip(millis));
    }
    let mut drives: Vec<Drive> = fs::read_dir("/sys/block")
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let device = fs::canonicalize(path.join("device")).ok()?;
            let size = text(&path.join("size"))?.parse::<u64>().ok()? * 512;
            let name = text(&path.join("device/model")).filter(|name| !name.is_empty());
            (size > 0).then(|| Drive {
                name: name.unwrap_or_else(|| entry.file_name().to_string_lossy().into_owned()),
                size,
                kind: match text(&path.join("queue/rotational")).as_deref() {
                    Some("0") => Kind::Ssd,
                    Some("1") => Kind::HardDisk,
                    _ => Kind::Unknown,
                },
                celsius: temperatures.get(&device).map(|millis| millis / 1000.0),
                ..Drive::default()
            })
        })
        .collect();
    drives.sort_by(|a, b| b.size.cmp(&a.size));
    drives
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::health::Verdict;

    #[test]
    fn reads_what_udisks_answers() {
        let drive = Value::table([
            ("Model", Value::text("Samsung SSD 980 1TB")),
            ("Size", Value::U64(1_000_204_886_016)),
            ("RotationRate", Value::I32(0)),
        ]);
        let mut drive = read_drive(&drive).unwrap();
        read_nvme(
            &Value::table([
                ("SmartUpdated", Value::U64(1_766_570_000)),
                ("SmartCriticalWarning", Value::Array("s".into(), vec![])),
                ("SmartTemperature", Value::U16(312)),
                ("SmartPowerOnHours", Value::U64(9000)),
            ]),
            &mut drive,
        );
        read_nvme_log(
            &Value::table([
                ("percent_used", Value::Byte(95)),
                ("avail_spare", Value::Byte(100)),
                ("spare_thresh", Value::Byte(10)),
                ("media_errors", Value::U64(0)),
            ]),
            &mut drive,
        );
        assert_eq!((drive.kind, drive.hours, drive.failing), (Kind::Ssd, Some(9000), Some(false)));
        assert_eq!(drive.verdict().0, Verdict::Watch);

        let mut old = Drive { kind: Kind::Ssd, ..Drive::default() };
        read_ata(
            &Value::table([
                ("SmartSupported", Value::Bool(true)),
                ("SmartEnabled", Value::Bool(true)),
                ("SmartUpdated", Value::U64(1)),
                ("SmartFailing", Value::Bool(false)),
                ("SmartNumBadSectors", Value::I64(-1)),
            ]),
            &mut old,
        );
        let attribute = |id: u8, value: i32| {
            Value::Struct(vec![Value::Byte(id), Value::text(""), Value::U16(0), Value::I32(value)])
        };
        let list = Value::Array("(ysqi)".into(), vec![attribute(9, 50), attribute(231, 88)]);
        read_attributes(&list, &mut old);
        assert_eq!((old.life().unwrap() * 100.0).round(), 88.0);
        assert_eq!((old.verdict().0, old.bad_sectors), (Verdict::Good, None));
        assert!(read_drive(&Value::table([("Size", Value::U64(0))])).is_none());
    }
}
