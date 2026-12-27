//! The icon in the tray, with alerts: `strata --tray`, a process of its own.
//!
//! It draws no window, so it stays at a few megabytes while the big window is closed.

#[cfg(target_os = "linux")]
#[path = "tray/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "tray/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "tray/windows.rs"]
mod platform;

use std::{fs::File, path::PathBuf, process::Command, time::Duration};

use crate::{
    background, health,
    scan::now,
    state::{self, How, Settings},
    vitals::{self, Disk, Memory, Sampler},
};

/// How often the figures change.
pub const STEP: Duration = Duration::from_secs(2);

const HOUR: i64 = 60 * 60;

/// Runs until the switch in Strata is turned off, or "Quit" is chosen.
pub fn run() -> Result<(), String> {
    let folder = state::folder().ok_or("There is no home folder")?;
    std::fs::create_dir_all(&folder).map_err(|error| error.to_string())?;
    let lock = File::create(folder.join("tray.lock")).map_err(|error| error.to_string())?;
    if lock.try_lock().is_err() {
        // One icon is enough.
        return Ok(());
    }
    platform::run(Watch::new()).map_err(|error| error.to_string())
}

/// Whether a tray process holds the lock now.
pub fn is_running() -> bool {
    state::folder().is_some_and(|folder| {
        File::open(folder.join("tray.lock")).is_ok_and(|lock| lock.try_lock_shared().is_err())
    })
}

/// Opens the window, as its own process.
fn open_window() {
    #[cfg(target_os = "macos")]
    {
        // Through the bundle, so a window that is already open comes to the front.
        let bundle = std::env::current_exe().ok().and_then(|program| {
            program.ancestors().find(|path| path.extension().is_some_and(|end| end == "app")).map(PathBuf::from)
        });
        if let Some(bundle) = bundle {
            let mut command = Command::new("/usr/bin/open");
            command.arg(bundle);
            background::detach(&mut command);
            if let Ok(mut child) = command.spawn() {
                std::thread::spawn(move || child.wait());
            }
            return;
        }
    }
    let Ok(program) = std::env::current_exe() else {
        return;
    };
    let mut command = Command::new(program);
    background::detach(&mut command);
    if let Ok(mut child) = command.spawn() {
        std::thread::spawn(move || child.wait());
    }
}

/// "Quit" also turns the switch in Strata off, or the icon would be back at the next login.
fn switch_off() {
    let mut settings = Settings::load();
    settings.tray = false;
    let _ = settings.save();
    let _ = background::set(background::Job::Tray, false);
}

#[derive(Clone, PartialEq, Debug)]
pub struct Alert {
    pub title: String,
    pub text: String,
}

/// What the icon shows now.
#[derive(Clone, Default, Debug)]
pub struct Reading {
    pub cpu: f32,
    pub memory: Memory,
    pub disk: Disk,
}

impl Reading {
    pub fn memory_share(&self) -> f32 {
        self.memory.used as f32 / self.memory.total.max(1) as f32
    }

    pub fn lines(&self) -> [String; 3] {
        let gib = |bytes: u64| bytes as f64 / f64::from(1 << 30);
        [
            format!("CPU  {:.0}%", self.cpu * 100.0),
            format!(
                "Memory  {:.0}%, {:.1} of {:.1} GiB",
                self.memory_share() * 100.0,
                gib(self.memory.used),
                gib(self.memory.total)
            ),
            format!("Disk  {:.0} GB free", self.disk.free as f64 / 1e9),
        ]
    }
}

pub struct Watch {
    sampler: Sampler,
    home: PathBuf,
    settings: Settings,
    alarms: Alarms,
    seen: i64,
    steps: u64,
    pub now: Reading,
}

impl Watch {
    pub fn new() -> Self {
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        Watch {
            sampler: Sampler::new(),
            home: home.map(PathBuf::from).unwrap_or_default(),
            settings: Settings::load(),
            alarms: Alarms::default(),
            seen: now(),
            steps: 0,
            now: Reading::default(),
        }
    }

    /// Takes new readings. `None` means the switch was turned off, so it is time to go.
    pub fn step(&mut self) -> Option<Vec<Alert>> {
        let (cpu, memory) = self.sampler.quick();
        (self.now.cpu, self.now.memory) = (cpu, memory);
        let mut alerts = Vec::new();
        // The rest changes slowly.
        if self.steps.is_multiple_of(5) {
            self.settings = Settings::load();
            self.now.disk = vitals::disk(&self.home);
        }
        if !self.settings.tray {
            return None;
        }
        if self.settings.alerts {
            let level = self.settings.below.unwrap_or(10);
            alerts.extend(self.alarms.check(&self.now, level, now(), &mut || self.sampler.busiest()));
            // Half a day, starting a minute after login.
            if self.steps % 21_600 == 30 {
                alerts.extend(failing_disks());
            }
            if self.steps.is_multiple_of(30) {
                alerts.extend(self.cleaned());
            }
        }
        self.steps += 1;
        Some(alerts)
    }

    /// Tells of a cleanup by schedule since the last look.
    fn cleaned(&mut self) -> Option<Alert> {
        let entry = state::history().into_iter().find(|entry| entry.how == How::Schedule)?;
        if entry.when <= self.seen {
            return None;
        }
        self.seen = entry.when;
        Some(Alert {
            title: format!("{:.1} GB cleared", entry.freed as f64 / 1e9),
            text: "Strata cleaned on schedule. The list is under Tools, History.".into(),
        })
    }
}

impl Default for Watch {
    fn default() -> Self {
        Self::new()
    }
}

fn failing_disks() -> Vec<Alert> {
    health::drives()
        .into_iter()
        .filter(|drive| drive.verdict().0 == health::Verdict::Failing)
        .map(|drive| Alert { title: format!("{} is failing", drive.name), text: drive.verdict().1.into() })
        .collect()
}

/// When something has gone on long enough to say so, and not again right after.
#[derive(Default, Debug)]
pub struct Alarms {
    cpu: Alarm,
    memory: Alarm,
    disk: Alarm,
}

#[derive(Default, Debug)]
struct Alarm {
    since: Option<i64>,
    said: Option<i64>,
}

impl Alarm {
    /// True once, when `on` has held for `long` seconds and the last time is `rest` seconds ago.
    fn rings(&mut self, on: bool, now: i64, long: i64, rest: i64) -> bool {
        if !on {
            self.since = None;
            return false;
        }
        let since = *self.since.get_or_insert(now);
        let rested = self.said.is_none_or(|said| now >= said + rest);
        let rings = now >= since + long && rested;
        if rings {
            self.said = Some(now);
        }
        rings
    }
}

impl Alarms {
    /// `busiest` gives the names of what uses the most processor and the most memory.
    pub fn check(
        &mut self,
        reading: &Reading,
        level: u8,
        now: i64,
        busiest: &mut dyn FnMut() -> (String, String),
    ) -> Vec<Alert> {
        let mut alerts = Vec::new();
        if self.cpu.rings(reading.cpu >= 0.95, now, 90, HOUR) {
            alerts.push(Alert {
                title: "The processor is fully busy".into(),
                text: format!("{} uses the most of it.", busiest().0),
            });
        }
        if self.memory.rings(reading.memory_share() >= 0.92, now, 30, HOUR) {
            alerts.push(Alert {
                title: "Memory is nearly full".into(),
                text: format!("{} uses the most of it.", busiest().1),
            });
        }
        let disk = reading.disk;
        let low = disk.total > 0 && disk.free < disk.total / 100 * u64::from(level);
        if self.disk.rings(low, now, 0, 24 * HOUR) {
            alerts.push(Alert {
                title: format!("{:.1} GB left on the disk", disk.free as f64 / 1e9),
                text: "Open Strata to see what can go.".into(),
            });
        }
        alerts
    }
}

/// Two bars, for the processor and the memory, as rows of `[alpha, red, green, blue]`.
/// The colors are those of the layers, and are seen on a light and on a dark panel.
pub fn icon(size: usize, cpu: f32, memory: f32) -> Vec<[u8; 4]> {
    let mut pixels = vec![[0; 4]; size * size];
    let unit = size as f32 / 16.0;
    let (top, bottom) = ((1.0 * unit).round(), size as f32 - (1.0 * unit).round());
    for (left, right, level, color) in [
        (2.0, 7.0, cpu, [0xff, 0xf0, 0x7d, 0x34]),
        (9.0, 14.0, memory, [0xff, 0x55, 0xa8, 0x32]),
    ] {
        let (left, right) = ((left * unit).round() as usize, (right * unit).round() as usize);
        // A sliver stays, so an idle computer doesn't look like a broken icon.
        let level = level.clamp(0.06, 1.0);
        for y in top as usize..bottom as usize {
            let above = bottom - (bottom - top) * level;
            // How much of this row is filled, for a level between two pixels.
            let filled = (y as f32 + 1.0 - above).clamp(0.0, 1.0);
            let track = 0x4c as f32;
            for pixel in &mut pixels[y * size + left..y * size + right] {
                let alpha = track + (255.0 - track) * filled;
                let mix = |full: u8| (128.0 + (f32::from(full) - 128.0) * filled) as u8;
                *pixel = [alpha as u8, mix(color[1]), mix(color[2]), mix(color[3])];
            }
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alarms_wait_and_rest() {
        let mut alarms = Alarms::default();
        let mut reading = Reading {
            cpu: 1.0,
            memory: Memory { total: 100, used: 50, ..Default::default() },
            disk: Disk { total: 1000, free: 900 },
        };
        let mut check = |reading: &Reading, now| alarms.check(reading, 10, now, &mut || ("a".into(), "b".into()));
        assert!(check(&reading, 0).is_empty());
        assert!(check(&reading, 80).is_empty());
        assert_eq!(check(&reading, 90).len(), 1);
        assert!(check(&reading, 200).is_empty(), "said once");
        assert_eq!(check(&reading, 90 + HOUR).len(), 1);
        reading.cpu = 0.2;
        check(&reading, 9000);
        reading.cpu = 1.0;
        assert!(check(&reading, 9002).is_empty(), "a short peak is no news");
        reading.disk.free = 99;
        assert_eq!(check(&reading, 9004)[0].title, "0.0 GB left on the disk");
        assert!(check(&reading, 9006).is_empty());
        reading.disk = Disk::default();
        assert!(check(&reading, 9_999_999).iter().all(|alert| !alert.title.contains("disk")));
    }

    #[test]
    fn the_icon_fills_up() {
        let solid = |level: f32| {
            icon(32, level, 0.0).iter().filter(|pixel| pixel[0] == 255 && pixel[1] == 0xf0).count()
        };
        assert!(solid(0.0) < solid(0.5) && solid(0.5) < solid(1.0));
        for size in [16, 20, 22, 24, 32, 48] {
            assert_eq!(icon(size, 2.0, f32::NAN).len(), size * size);
        }
    }
}
