//! What Strata remembers between runs: a few settings, and the list of past cleanups.
//!
//! Both are plain text in one small folder, so they can be read and edited by hand.

use std::{
    collections::BTreeMap,
    fs, io,
    ffi::OsString,
    io::Write as _,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64,Ordering},
};

/// Strata's own folder, made when something is first saved. The XDG spec
/// requires an absolute path: an empty/relative environment value must not
/// silently put preferences beside the executable or inside the working dir.
pub fn folder() -> Option<PathBuf> {
    resolve_folder(|name|std::env::var_os(name))
}

fn resolve_folder(mut env: impl FnMut(&str)->Option<OsString>)->Option<PathBuf>{
    let mut absolute=|name:&str| env(name).map(PathBuf::from).filter(|p|p.is_absolute());
    if let Some(folder)=absolute("STRATA_STATE") {return Some(folder)}
    if cfg!(windows){
        return absolute("LOCALAPPDATA").or_else(||absolute("USERPROFILE").map(|p|p.join("AppData/Local"))).map(|p|p.join("Strata"));
    }
    if !cfg!(target_os="macos"){if let Some(xdg)=absolute("XDG_STATE_HOME"){return Some(xdg.join("strata"));}}
    let home=absolute("HOME")?;
    if cfg!(target_os="macos"){return Some(home.join("Library/Application Support/Strata"))}
    Some(home.join(".local/state/strata"))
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
        Self::load_checked().unwrap_or_default()
    }

    pub fn load_checked()->io::Result<Self>{
        let folder=folder().ok_or_else(||io::Error::other("No absolute user state directory"))?;
        Self::load_from(&folder)
    }

    fn load_from(folder:&Path)->io::Result<Self>{
        fn read_optional(path:&Path)->io::Result<Option<String>>{
            match fs::read_to_string(path){
                Ok(text)=>Ok(Some(text)),
                Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(None),
                Err(e)=>Err(e),
            }
        }
        let saved=read_optional(&folder.join("settings"))?.unwrap_or_default();
        let mut settings=Self::parse(&saved);
        // Only migrate the old sky file when the new file has no sky key.
        // An explicit "auto" must never revive an obsolete day/night override.
        if !saved.lines().any(|line|line.split_once('=').is_some_and(|(key,_)|key.trim()=="sky")){
            settings.night=match read_optional(&folder.join("sky"))?.as_deref().map(str::trim){
                Some("night")=>Some(true),Some("day")=>Some(false),_=>None,
            };
        }
        Ok(settings)
    }

    /// Serialize read/modify/write across desktop and tray processes. Mutate
    /// only the intended preference, never overwrite a stale full snapshot.
    pub fn update(change:impl FnOnce(&mut Self)->io::Result<()>)->io::Result<Self>{
        let folder=folder().ok_or_else(||io::Error::other("No absolute user state directory"))?;
        Self::update_at(&folder,change)
    }

    fn update_at(folder:&Path,change:impl FnOnce(&mut Self)->io::Result<()>)->io::Result<Self>{
        fs::create_dir_all(folder)?;
        let lock=fs::OpenOptions::new().read(true).write(true).create(true).truncate(false).open(folder.join("settings.lock"))?;
        lock.lock()?;
        let mut settings=Self::load_from(folder)?;
        change(&mut settings)?;
        save_at(folder,"settings",&settings.write())?;
        // Closing the lock handle releases the platform file lock.
        Ok(settings)
    }

    /// Merge only the controls that changed in a UI transaction.
    pub fn apply_diff(&mut self,before:&Self,after:&Self){
        macro_rules! changed {($($field:ident),*)=>{$(if before.$field!=after.$field {self.$field=after.$field;})*}}
        changed!(night,every,below,old_trash,idle_builds,tray,alerts,panel,processes);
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
                "sky" if value == "auto" => settings.night = None,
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
        text += match self.night{Some(true)=>"sky=night\n",Some(false)=>"sky=day\n",None=>"sky=auto\n"};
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

    /// Whether anything is to be cleaned without being asked each time.
    pub fn cleans_alone(&self) -> bool {
        self.every.is_some() || self.below.is_some()
    }
}

/// Replaces a file of Strata's own in one step; flush data before publishing.
pub fn save(name: &str, text: &str) -> io::Result<()> {
    let folder=folder().ok_or_else(||io::Error::other("No absolute user state directory"))?;
    save_at(&folder,name,text)
}

fn save_at(folder:&Path,name:&str,text:&str)->io::Result<()>{
    static NEXT:AtomicU64=AtomicU64::new(0);
    fs::create_dir_all(folder)?;
    // create_new avoids trampling a stale draft or another writer.
    let (draft,mut file)=loop{
        let id=NEXT.fetch_add(1,Ordering::Relaxed);
        let draft=folder.join(format!("{name}.{}.{id}.new",std::process::id()));
        match fs::OpenOptions::new().write(true).create_new(true).open(&draft){
            Ok(file)=>break (draft,file),
            Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>continue,
            Err(e)=>return Err(e),
        }
    };
    let result=(||{
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        drop(file);
        fs::rename(&draft,folder.join(name))?;
        // Directory sync keeps a committed rename durable on Unix.
        #[cfg(unix)]
        fs::File::open(folder)?.sync_all()?;
        Ok(())
    })();
    if result.is_err(){let _=fs::remove_file(&draft);}
    result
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

/// Installer uninstall: preserve user settings/history and disable only
/// background registrations belonging to this installed executable.
#[cfg(windows)]
pub fn prepare_windows_uninstall()->io::Result<()>{
    use crate::background::{self,Job};
    let scheduled=background::stop_owned_windows_job(Job::Tidy);
    let tray=background::stop_owned_windows_job(Job::Tray);
    let stop_tidy=scheduled.as_ref().is_ok_and(|removed|*removed);
    let stop_tray=tray.as_ref().is_ok_and(|removed|*removed);
    if stop_tidy||stop_tray{
        Settings::update(|current|{
            if stop_tray{current.tray=false;}
            if stop_tidy{current.every=None;current.below=None;}
            Ok(())
        })?;
    }
    // The tray watches the persisted flag and exits on its own. Never force
    // a process termination or touch a different user's running process.
    let wait=std::time::Instant::now();
    while stop_tray&&crate::tray::is_running()&&wait.elapsed()<std::time::Duration::from_secs(5){
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    scheduled.and(tray).map(drop)
}

/// Takes away everything Strata keeps on this computer besides the program itself. A running tray
/// icon notices and leaves. Returns what went wrong.
pub fn forget() -> Vec<io::Error> {
    use crate::background::{Job, set};
    let mut errors: Vec<io::Error> =
        [Job::Tidy, Job::Tray].into_iter().filter_map(|job| set(job, false).err()).collect();
    if let Some(folder) = folder() {
        for name in ["settings", "settings.lock", "sky", "clock", "history", "scheduled", "tray.lock"] {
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

    struct Fixture(PathBuf);
    impl Fixture{
        fn new()->Self{
            static NEXT:AtomicU64=AtomicU64::new(0);
            let path=std::env::temp_dir().join(format!("strata-prefs-test-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

    #[cfg(target_os="linux")]
    #[test]
    fn empty_relative_xdg_and_override_never_follow_working_directory(){
        for invalid in ["","relative","./relative"]{
            let f=resolve_folder(|name|match name{
                "HOME"=>Some("/test/home".into()),
                "XDG_STATE_HOME"|"STRATA_STATE"=>Some(invalid.into()),
                _=>None,
            });
            assert_eq!(f,Some(PathBuf::from("/test/home/.local/state/strata")));
        }
        assert_eq!(resolve_folder(|name|match name{"XDG_STATE_HOME"=>Some("/test/state".into()),_=>None}),Some(PathBuf::from("/test/state/strata")));
        assert_eq!(resolve_folder(|name|match name{"STRATA_STATE"=>Some("/test/override".into()),"XDG_STATE_HOME"=>Some("/test/state".into()),_=>None}),Some(PathBuf::from("/test/override")));
        assert!(resolve_folder(|_|Some("relative".into())).is_none());
    }

    #[test]
    fn changing_distinct_preferences_concurrently_keeps_both(){
        let f=Fixture::new();
        let (started,ready)=std::sync::mpsc::channel();
        std::thread::scope(|scope|{
            let path=&f.0;
            let first=scope.spawn(move||Settings::update_at(path,|s|{
                s.night=Some(true);
                started.send(()).unwrap();
                std::thread::sleep(std::time::Duration::from_millis(60));
                Ok(())
            }).unwrap());
            ready.recv().unwrap();
            let second=scope.spawn(||Settings::update_at(&f.0,|s|{
                s.panel=512;s.processes=false;Ok(())
            }).unwrap());
            first.join().unwrap();second.join().unwrap();
        });
        let s=Settings::load_from(&f.0).unwrap();
        assert_eq!(s.night,Some(true));assert_eq!(s.panel,512);assert!(!s.processes);
        assert!(!fs::read_dir(&f.0).unwrap().flatten().any(|e|e.file_name().to_string_lossy().ends_with(".new")));
    }

    #[test]
    fn applying_only_changed_settings_never_reverts_newer_theme(){
        let before=Settings::default();
        let after=Settings{panel:512,..before.clone()};
        let mut current=Settings{night:Some(true),tray:true,..before.clone()};
        current.apply_diff(&before,&after);
        assert_eq!(current.night,Some(true));
        assert!(current.tray);
        assert_eq!(current.panel,512);
    }

    #[test]
    fn explicit_auto_does_not_resurrect_legacy_sky(){
        let f=Fixture::new();
        fs::write(f.0.join("sky"),"night").unwrap();
        assert_eq!(Settings::load_from(&f.0).unwrap().night,Some(true));
        Settings::update_at(&f.0,|s|{s.night=None;Ok(())}).unwrap();
        assert_eq!(Settings::load_from(&f.0).unwrap().night,None);
        assert!(fs::read_to_string(f.0.join("settings")).unwrap().contains("sky=auto"));
    }

    #[test]
    fn unreadable_preferences_are_not_silently_replaced(){
        let f=Fixture::new();
        let file=f.0.join("settings");
        let original=[0xff,0xfe,0x01];
        fs::write(&file,original).unwrap();
        assert!(Settings::load_from(&f.0).is_err());
        assert!(Settings::update_at(&f.0,|s|{s.night=Some(true);Ok(())}).is_err());
        assert_eq!(fs::read(file).unwrap(),original);
    }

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
