//! What moves: bytes through the network and the disks, and the charge of the battery.

#[cfg(target_os = "linux")]
#[path = "flow/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "flow/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "flow/windows.rs"]
mod platform;

use std::time::Instant;

pub use platform::battery;

/// Bytes per second.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Flow {
    pub down: f64,
    pub up: f64,
    pub read: f64,
    pub write: f64,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Battery {
    /// 0 to 1.
    pub charge: f32,
    pub charging: bool,
    /// Until empty, or until full while charging. Unknown right after plugging in or out.
    pub minutes: Option<u32>,
    /// What it can still hold, as a share of when it was new.
    pub health: Option<f32>,
}

/// Bytes since the computer started.
#[derive(Clone, Copy, Default, Debug)]
pub struct Totals {
    pub down: u64,
    pub up: u64,
    pub read: u64,
    pub write: u64,
}

#[derive(Default)]
pub struct Meter {
    before: Option<(Instant, Totals)>,
}

impl Meter {
    pub fn read(&mut self) -> Flow {
        let (now, totals) = (Instant::now(), platform::totals());
        let Some((then, before)) = self.before.replace((now, totals)) else {
            return Flow::default();
        };
        rate(before, totals, (now - then).as_secs_f64())
    }
}

/// A counter that went back, like when a USB disk was pulled out, reads as nothing.
pub fn rate(before: Totals, after: Totals, seconds: f64) -> Flow {
    let per_second = |before: u64, after: u64| {
        if seconds > 0.0 { after.saturating_sub(before) as f64 / seconds } else { 0.0 }
    };
    Flow {
        down: per_second(before.down, after.down),
        up: per_second(before.up, after.up),
        read: per_second(before.read, after.read),
        write: per_second(before.write, after.write),
    }
}
