//! Cleaning without being asked each time.
//!
//! Only caches go, and what else was switched on: old Trash and old build output. Personal files
//! are never touched here. A cache that a running app has open is left for the next time.

use std::{
    collections::{BTreeMap, HashSet},
    path::PathBuf,
    sync::atomic::Ordering::Relaxed,
};

use crate::{
    clean,
    scan::{self, Env, Item, Layer, now},
    state::{self, Entry, Every, How, Settings},
    vitals::{self, Disk},
};

const DAY: i64 = 24 * 60 * 60;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Reason {
    Time,
    NearlyFull,
}

/// When the schedule was switched on, and when it last cleaned.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
pub struct Clock {
    pub since: i64,
    pub last: i64,
}

impl Clock {
    pub fn load() -> Self {
        let text = state::folder()
            .and_then(|folder| std::fs::read_to_string(folder.join("clock")).ok())
            .unwrap_or_default();
        let mut numbers = text.split_ascii_whitespace().map(|n| n.parse().unwrap_or(0));
        Clock { since: numbers.next().unwrap_or(0), last: numbers.next().unwrap_or(0) }
    }

    pub fn save(self) -> std::io::Result<()> {
        state::save("clock", &format!("{} {}\n", self.since, self.last))
    }

    /// The next cleanup by the calendar.
    pub fn next(self, every: Every) -> i64 {
        let days = match every {
            Every::Week => 7,
            Every::Month => 30,
        };
        self.since.max(self.last) + days * DAY
    }
}

/// Whether to clean now. A nearly full disk counts once a day, since caches may not be the cause.
pub fn due(settings: &Settings, clock: Clock, disk: Disk, now: i64) -> Option<Reason> {
    if settings.every.is_some_and(|every| now >= clock.next(every)) {
        return Some(Reason::Time);
    }
    let below = settings.below?;
    let nearly_full = disk.total > 0 && disk.free < disk.total / 100 * u64::from(below);
    // A clock set back must not stop this for good.
    let rested = now >= clock.last + DAY || now < clock.last;
    (nearly_full && rested).then_some(Reason::NearlyFull)
}

/// What a scheduled cleanup takes from a scan: only things that were ticked by themselves.
pub fn choose(items: Vec<Item>, settings: &Settings) -> Vec<Item> {
    items
        .into_iter()
        .filter(|item| item.selected && item.command.is_none())
        .filter(|item| match item.layer {
            Layer::AppCaches | Layer::Packages => true,
            Layer::Trash => settings.old_trash,
            Layer::Builds => settings.idle_builds,
            Layer::System | Layer::Downloads | Layer::Large => false,
        })
        .collect()
}

/// Files that programs of this user have open. Windows refuses to remove such files by itself.
fn open_files() -> HashSet<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_dir("/proc")
            .into_iter()
            .flatten()
            .flatten()
            .filter(|entry| entry.file_name().as_encoded_bytes().iter().all(u8::is_ascii_digit))
            .filter_map(|entry| std::fs::read_dir(entry.path().join("fd")).ok())
            .flat_map(|files| files.flatten())
            .filter_map(|file| std::fs::read_link(file.path()).ok())
            .collect()
    }
    #[cfg(target_os = "macos")]
    {
        vitals::process_ids().into_iter().flat_map(vitals::open_files).collect()
    }
    #[cfg(windows)]
    HashSet::new()
}

/// Cleans if it is due. Returns what went into the history.
pub fn tidy() -> Option<Entry> {
    let settings = Settings::load();
    let env = Env::detect()?;
    let clock = Clock::load();
    due(&settings, clock, vitals::disk(&env.home), now())?;
    // Written first, so a cleanup that fails doesn't start over every hour.
    Clock { last: now(), ..clock }.save().ok()?;
    let entry = clean_now(&env, &settings);
    let _ = state::remember(&entry);
    Some(entry)
}

pub fn clean_now(env: &Env, settings: &Settings) -> Entry {
    let report = scan::scan(env, &Default::default());
    let open = open_files();
    let items: Vec<Item> = choose(report.items, settings)
        .into_iter()
        .filter(|item| !open.iter().any(|file| file.starts_with(&item.path)))
        .collect();
    let progress = clean::Progress::default();
    let gone = clean::run(env, &items, &progress);
    entry(How::Schedule, &items, &gone, &progress)
}

/// Sums a cleanup up for the history.
pub fn entry(how: How, items: &[Item], gone: &[PathBuf], progress: &clean::Progress) -> Entry {
    let gone: HashSet<&PathBuf> = gone.iter().collect();
    let mut what = BTreeMap::new();
    for item in items.iter().filter(|item| gone.contains(&item.path)) {
        *what.entry(item.layer.title().to_string()).or_insert(0) += item.size;
    }
    Entry {
        when: now(),
        how,
        freed: progress.freed.load(Relaxed),
        trashed: progress.trashed.load(Relaxed),
        kept: progress.skipped.lock().unwrap().len() as u32,
        what,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleans_when_due_and_not_before() {
        let roomy = Disk { total: 1000, free: 500 };
        let full = Disk { total: 1000, free: 50 };
        let clock = Clock { since: 100 * DAY, last: 0 };
        let off = Settings::default();
        assert_eq!(due(&off, Clock::default(), full, 9999 * DAY), None);

        let weekly = Settings { every: Some(Every::Week), ..off.clone() };
        assert_eq!(due(&weekly, clock, roomy, 100 * DAY), None, "not on the day it is switched on");
        assert_eq!(due(&weekly, clock, roomy, 107 * DAY - 1), None);
        assert_eq!(due(&weekly, clock, roomy, 107 * DAY), Some(Reason::Time));
        let clock = Clock { last: 107 * DAY, ..clock };
        assert_eq!(due(&weekly, clock, full, 108 * DAY), None);

        let when_full = Settings { below: Some(10), ..off };
        assert_eq!(due(&when_full, clock, roomy, 200 * DAY), None);
        assert_eq!(due(&when_full, clock, full, 200 * DAY), Some(Reason::NearlyFull));
        assert_eq!(due(&when_full, clock, full, 107 * DAY + 5), None, "once a day at most");
        assert_eq!(due(&when_full, clock, Disk::default(), 200 * DAY), None, "unknown is not full");
    }

    #[test]
    fn personal_files_are_never_chosen() {
        let item = |layer, selected| Item {
            layer,
            path: "/home/q/x".into(),
            name: String::new(),
            note: String::new(),
            size: 1,
            modified: 0,
            dev: 0,
            ino: 0,
            is_dir: false,
            selected,
            command: None,
            parts: Vec::new(),
        };
        let all = || Layer::ALL.iter().flat_map(|&layer| [item(layer, true), item(layer, false)]).collect();
        let layers = |settings: &Settings| -> Vec<Layer> {
            choose(all(), settings).iter().map(|item| item.layer).collect()
        };
        assert_eq!(layers(&Settings::default()), [Layer::AppCaches, Layer::Packages]);
        let most = Settings { old_trash: true, idle_builds: true, ..Settings::default() };
        assert_eq!(layers(&most), [Layer::Trash, Layer::AppCaches, Layer::Packages, Layer::Builds]);
    }
}
