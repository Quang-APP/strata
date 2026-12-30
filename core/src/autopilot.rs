//! Cleaning without being asked each time.
//!
//! Only verified old Trash explicitly enabled by the user is eligible for
//! automatic removal. Other candidates stay for manual review.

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

/// Automatic cleaning cannot prove a cache or build is idle: a process can
/// open/map it after a successful check. Keep such files for explicit review.
fn eligible_for_automatic_removal(item:&Item)->bool {
    item.layer == Layer::Trash && item.snapshot.is_some()
}
/// On Linux, get a fresh conservative view of this user's open paths and
/// memory maps. An unreadable live process is uncertainty, not an empty set.
#[cfg(target_os="linux")]
fn open_files()->std::io::Result<HashSet<PathBuf>> {
    use std::{fs,os::unix::fs::MetadataExt};
    let mut paths=HashSet::new();
    let uid=unsafe { libc::geteuid() };
    for entry in fs::read_dir("/proc")? {
        let entry=entry?;
        if !entry.file_name().as_encoded_bytes().iter().all(u8::is_ascii_digit){continue}
        let path=entry.path();
        let meta=match fs::metadata(&path){Ok(m)=>m,Err(e) if e.kind()==std::io::ErrorKind::NotFound=>continue,Err(e)=>return Err(e)};
        if meta.uid()!=uid{continue}
        let inspect=(|| -> std::io::Result<()> {
            for fd in fs::read_dir(path.join("fd"))? {
                match fs::read_link(fd?.path()) {
                    Ok(p)=>{if p.is_absolute(){paths.insert(p);}},
                    Err(e) if e.kind()==std::io::ErrorKind::NotFound=>{},
                    Err(e)=>return Err(e),
                }
            }
            let maps=fs::read_to_string(path.join("maps"))?;
            for line in maps.lines(){
                if let Some((_,name))=line.split_once('/') {
                    let name=name.strip_suffix(" (deleted)").unwrap_or(name);
                    // /proc/maps encodes line breaks. Never assume escaped paths
                    // are safely identifiable.
                    if name.contains("\\"){return Err(std::io::Error::other("Uncertain mapped path"));}
                    paths.insert(PathBuf::from(format!("/{name}")));
                }
            }
            Ok(())
        })();
        if inspect.is_err() && path.exists(){return inspect.map(|_|paths);}
    }
    Ok(paths)
}
#[cfg(not(target_os="linux"))]
fn open_files()->std::io::Result<HashSet<PathBuf>> {
    Err(std::io::Error::other("Open-file safety cannot be verified on this platform"))
}

/// Cleans if it is due. Returns what went into the history.
/// Scheduled deletion requires a reliable open-file and mmap safety check.
pub const fn supports_scheduling()->bool{cfg!(target_os="linux")}

pub fn tidy() -> Option<Entry> {
    if !supports_scheduling(){return None;}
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
    let items=choose(report.items, settings);
    let progress=clean::Progress::default();
    let mut gone=Vec::new();
    for item in &items {
        if !eligible_for_automatic_removal(item) || !open_files().is_ok_and(|open| !open.iter().any(|file| file.starts_with(&item.path))) {
            progress.skipped.lock().unwrap().push(clean::Skipped{name:item.name.clone(),reason:"Needs manual review; active use cannot be ruled out".into()});
            continue;
        }
        gone.extend(clean::run(env,std::slice::from_ref(item),&progress));
    }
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
            snapshot: None,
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
