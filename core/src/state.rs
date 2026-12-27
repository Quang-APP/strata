//! What Strata remembers between runs: a few settings, and the list of past cleanups.
//!
//! Both are plain text in one small folder, so they can be read and edited by hand.

use std::{
    collections::BTreeMap,
    fs, io,
    io::Write as _,
    path::PathBuf,
};

/// Strata's own folder, made when something is first saved.
pub fn folder() -> Option<PathBuf> {
    if let Some(folder) = std::env::var_os("STRATA_STATE") {
        return Some(folder.into());
    }
    if cfg!(windows) {
        return Some(PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("Strata"));
    }
    let home = PathBuf::from(std::env::var_os("HOME")?);
    if cfg!(target_os = "macos") {
        return Some(home.join("Library/Application Support/Strata"));
    }
    Some(
        std::env::var_os("XDG_STATE_HOME")
            .map_or_else(|| home.join(".local/state"), PathBuf::from)
            .join("strata"),
    )
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Every {
    Week,
    Month,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    /// `None` follows the desktop.
    pub night: Option<bool>,
    /// Clean on a schedule.
    pub every: Option<Every>,
    /// Clean when less than this share of the disk is free, in percent.
    pub below: Option<u8>,
    /// Scheduled cleaning also takes what has been in the Trash for over 30 days.
    pub old_trash: bool,
    /// Scheduled cleaning also takes build output of projects left alone for 30 days.
    pub idle_builds: bool,
    pub tray: bool,
    pub alerts: bool,
    /// How wide the panel at the side is.
    pub panel: u16,
    /// Whether the list of processes shows.
    pub processes: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            night: None,
            every: None,
            below: None,
            old_trash: false,
            idle_builds: false,
            tray: false,
            alerts: true,
            panel: 380,
            processes: true,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        let Some(folder) = folder() else {
            return Self::default();
        };
        let mut settings = Self::parse(&fs::read_to_string(folder.join("settings")).unwrap_or_default());
        if settings.night.is_none() {
            // Where 0.1 kept it.
            settings.night = match fs::read_to_string(folder.join("sky")).unwrap_or_default().trim() {
                "night" => Some(true),
                "day" => Some(false),
                _ => None,
            };
        }
        settings
    }

    /// Unknown lines and values are left out, so a damaged file means the defaults.
    pub fn parse(text: &str) -> Self {
        let mut settings = Self::default();
        for (key, value) in text.lines().filter_map(|line| line.split_once('=')) {
            let value = value.trim();
            let on = value == "on";
            match key.trim() {
                "sky" if value == "night" => settings.night = Some(true),
                "sky" if value == "day" => settings.night = Some(false),
                "clean-every" if value == "week" => settings.every = Some(Every::Week),
                "clean-every" if value == "month" => settings.every = Some(Every::Month),
                "clean-below" => {
                    settings.below = value.parse().ok().filter(|share| (1..=50).contains(share));
                }
                "clean-old-trash" => settings.old_trash = on,
                "clean-idle-builds" => settings.idle_builds = on,
                "tray" => settings.tray = on,
                "alerts" => settings.alerts = on,
                "panel" => settings.panel = value.parse().ok().filter(|width| (200..=2000).contains(width)).unwrap_or(380),
                "processes" => settings.processes = value != "off",
                _ => {}
            }
        }
        settings
    }

    pub fn write(&self) -> String {
        let flag = |on: bool| if on { "on" } else { "off" };
        let mut text = String::new();
        if let Some(night) = self.night {
            text += if night { "sky=night\n" } else { "sky=day\n" };
        }
        match self.every {
            Some(Every::Week) => text += "clean-every=week\n",
            Some(Every::Month) => text += "clean-every=month\n",
            None => {}
        }
        if let Some(below) = self.below {
            text += &format!("clean-below={below}\n");
        }
        text += &format!(
            "clean-old-trash={}\nclean-idle-builds={}\ntray={}\nalerts={}\npanel={}\nprocesses={}\n",
            flag(self.old_trash),
            flag(self.idle_builds),
            flag(self.tray),
            flag(self.alerts),
            self.panel,
            flag(self.processes)
        );
        text
    }

    pub fn save(&self) -> io::Result<()> {
        save("settings", &self.write())
    }

    /// Whether anything is to be cleaned without being asked each time.
    pub fn cleans_alone(&self) -> bool {
        self.every.is_some() || self.below.is_some()
    }
}

/// Replaces a file of Strata's own in one step, so a crash can't leave half of it.
pub fn save(name: &str, text: &str) -> io::Result<()> {
    let folder = folder().ok_or_else(|| io::Error::other("There is no home folder"))?;
    fs::create_dir_all(&folder)?;
    let draft = folder.join(format!("{name}.{}.new", std::process::id()));
    fs::write(&draft, text)?;
    fs::rename(&draft, folder.join(name)).inspect_err(|_| {
        let _ = fs::remove_file(&draft);
    })
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum How {
    Hand,
    /// Every week or month, or because the disk was nearly full.
    Schedule,
    Copies,
    Uninstall,
    /// Picked in the map.
    Map,
}

impl How {
    const ALL: [(How, &'static str); 5] = [
        (How::Hand, "hand"),
        (How::Schedule, "schedule"),
        (How::Copies, "copies"),
        (How::Uninstall, "uninstall"),
        (How::Map, "map"),
    ];

    pub fn title(self) -> &'static str {
        match self {
            How::Hand => "Cleaned by you",
            How::Schedule => "Cleaned on schedule",
            How::Copies => "Duplicates removed",
            How::Uninstall => "App uninstalled",
            How::Map => "Removed in the map",
        }
    }
}

/// One cleanup, as the history shows it.
#[derive(Clone, PartialEq, Debug)]
pub struct Entry {
    /// Seconds since 1970.
    pub when: i64,
    pub how: How,
    /// Bytes gone for good, and bytes that moved to the Trash.
    pub freed: u64,
    pub trashed: u64,
    pub kept: u32,
    /// What it was, biggest first: a name and its size.
    pub what: BTreeMap<String, u64>,
}

impl Entry {
    /// One line, with tabs between the fields. No name can hold a tab or a line break.
    pub fn write(&self) -> String {
        let how = How::ALL.iter().find(|(how, _)| *how == self.how).map_or("", |(_, name)| name);
        let mut line = format!(
            "{}\t{how}\t{}\t{}\t{}",
            self.when, self.freed, self.trashed, self.kept
        );
        for (name, size) in &self.what {
            let name: String = name.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
            line += &format!("\t{size}\t{name}");
        }
        line.push('\n');
        line
    }

    pub fn parse(line: &str) -> Option<Self> {
        let mut fields = line.split('\t');
        let when = fields.next()?.parse().ok()?;
        let how = fields.next()?;
        let how = How::ALL.iter().find(|(_, name)| *name == how)?.0;
        let freed = fields.next()?.parse().ok()?;
        let trashed = fields.next()?.parse().ok()?;
        let kept = fields.next()?.parse().ok()?;
        let mut what = BTreeMap::new();
        while let (Some(size), Some(name)) = (fields.next(), fields.next()) {
            what.insert(name.to_string(), size.parse().ok()?);
        }
        Some(Entry { when, how, freed, trashed, kept, what })
    }
}

/// Adds a cleanup to the history. One that did nothing is left out.
pub fn remember(entry: &Entry) -> io::Result<()> {
    if entry.freed + entry.trashed == 0 {
        return Ok(());
    }
    let folder = folder().ok_or_else(|| io::Error::other("There is no home folder"))?;
    fs::create_dir_all(&folder)?;
    // One short write in append mode, so the window and a scheduled run can't mix their lines.
    fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(folder.join("history"))?
        .write_all(entry.write().as_bytes())
}

/// Every cleanup so far, the latest first.
pub fn history() -> Vec<Entry> {
    let text = folder()
        .and_then(|folder| fs::read(folder.join("history")).ok())
        .unwrap_or_default();
    let mut entries: Vec<Entry> =
        String::from_utf8_lossy(&text).lines().filter_map(Entry::parse).collect();
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.when));
    entries
}

/// Takes away everything Strata keeps on this computer besides the program itself. A running tray
/// icon notices and leaves. Returns what went wrong.
pub fn forget() -> Vec<io::Error> {
    use crate::background::{Job, set};
    let mut errors: Vec<io::Error> =
        [Job::Tidy, Job::Tray].into_iter().filter_map(|job| set(job, false).err()).collect();
    if let Some(folder) = folder() {
        for name in ["settings", "sky", "clock", "history", "scheduled", "tray.lock"] {
            match fs::remove_file(folder.join(name)) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => errors.push(error),
                _ => {}
            }
        }
        // Only if nothing else is in it.
        let _ = fs::remove_dir(folder);
    }
    errors
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_a_round_trip() {
        let settings = Settings {
            night: Some(true),
            every: Some(Every::Month),
            below: Some(10),
            old_trash: true,
            idle_builds: false,
            tray: true,
            alerts: false,
            panel: 512,
            processes: false,
        };
        assert_eq!(Settings::parse(&settings.write()), settings);
        assert_eq!(Settings::parse(&Settings::default().write()), Settings::default());
    }

    #[test]
    fn a_damaged_file_never_turns_cleaning_on() {
        let settings = Settings::parse("clean-every=always\nclean-below=100\n\0\u{fffd}=\nclean");
        assert_eq!(settings, Settings::default());
        assert!(!settings.cleans_alone());
    }

    #[test]
    fn history_survives_a_round_trip() {
        let entry = Entry {
            when: 1_766_570_000,
            how: How::Schedule,
            freed: 5_000_000_000,
            trashed: 0,
            kept: 2,
            what: [("App caches".into(), 3), ("a\tb\nc".into(), 4)].into(),
        };
        let read = Entry::parse(entry.write().trim_end_matches('\n')).unwrap();
        assert_eq!(read.what["a b c"], 4);
        assert_eq!((read.when, read.how, read.freed, read.kept), (entry.when, entry.how, entry.freed, 2));
        assert!(Entry::parse("1766570000\tby magic\t1\t2\t3").is_none());
        assert!(Entry::parse("").is_none());
    }
}
