//! `diskutil`. macOS says only whether a disk passes its own check, not how worn it is.

use std::process::Command;

use super::{Drive, Kind};
use crate::{background::run, plist};

pub fn drives() -> Vec<Drive> {
    let ask = |arguments: &[&str]| {
        let text = run(Command::new("/usr/sbin/diskutil").args(arguments)).ok()?;
        plist::read(text.as_bytes())
    };
    let Some(list) = ask(&["list", "-plist", "physical"]) else {
        return Vec::new();
    };
    plist::texts(&list, "WholeDisks")
        .iter()
        .filter_map(|disk| {
            let info = ask(&["info", "-plist", disk])?;
            Some(Drive {
                name: plist::text(&info, "MediaName").unwrap_or_else(|| disk.clone()),
                size: plist::number(&info, "Size").or_else(|| plist::number(&info, "TotalSize"))?.max(0) as u64,
                kind: match plist::flag(&info, "SolidState") {
                    Some(true) => Kind::Ssd,
                    Some(false) => Kind::HardDisk,
                    None => Kind::Unknown,
                },
                failing: match plist::text(&info, "SMARTStatus").as_deref() {
                    Some("Verified") => Some(false),
                    Some("Failing") => Some(true),
                    _ => None,
                },
                ..Drive::default()
            })
        })
        .collect()
}
