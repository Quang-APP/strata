//! Installed apps, and what they leave behind.
//!
//! An app is removed by whatever installed it: the package manager, its own uninstaller, or on a
//! Mac by moving it to the Trash. Strata removes no part of a program itself. What stays in the
//! home folder afterwards is listed, and what you tick moves to the Trash.

#[cfg(target_os = "linux")]
#[path = "apps/linux.rs"]
pub mod platform;
#[cfg(target_os = "macos")]
#[path = "apps/macos.rs"]
pub mod platform;
#[cfg(windows)]
#[path = "apps/windows.rs"]
pub mod platform;

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use crate::{
    scan::{Env, Item, Layer},
    sys,
};

#[derive(Clone, Debug)]
pub struct App {
    pub name: String,
    /// Where it comes from, and its version.
    pub note: String,
    pub size: Option<u64>,
    /// Names its folders may have, besides the name shown.
    pub keys: Vec<String>,
    pub publisher: Option<String>,
    /// Where its icon may be, best first. What a place looks like is up to the system.
    pub icons: Vec<String>,
    pub source: platform::Source,
}

/// What removing an app would do, found out before anything happens.
#[derive(Clone, Default, Debug)]
pub struct Plan {
    /// Other packages that go with it.
    pub also: Vec<String>,
    /// Why Strata won't do it.
    pub refused: Option<String>,
    /// Whether the operating system may ask for administrator authentication.
    pub needs_admin: bool,
    pub leftovers: Vec<Item>,
}

/// Every app a person would recognize, biggest first.
pub fn list() -> Vec<App> {
    let mut apps = platform::list();
    apps.sort_by(|a, b| {
        b.size.cmp(&a.size).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    apps
}

pub fn plan(env: &Env, app: &App, all: &[App]) -> Plan {
    let mut plan = platform::plan(app);
    plan.leftovers = leftovers(env, app, all);
    plan
}

/// Removes the app and waits until it is gone. What is in the home folder stays for now.
pub fn uninstall(app: &App) -> Result<(), String> {
    platform::uninstall(app)
}

/// Uninstall errors that the desktop can explain without handling passwords.
#[derive(Debug)]
pub enum UninstallError {
    Cancelled,
    Authentication { reason: String, terminal: String },
    /// The package manager's plan changed after the person first reviewed it.
    PlanChanged(Plan),
    Failed(String),
}
impl std::fmt::Display for UninstallError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Cancelled => f.write_str("Uninstall cancelled."),
            Self::Authentication { reason, terminal } => write!(f,
                "{reason}. Use your desktop’s authentication agent, or review the package manager’s prompt in a terminal: {terminal}"),
            Self::PlanChanged(_) => f.write_str("The package removal plan changed. Review it again."),
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

/// Uses the plan the person actually reviewed, rather than silently accepting new dependencies.
pub fn uninstall_checked(app: &App, approved: &Plan) -> Result<(), UninstallError> {
    if let Some(reason) = &approved.refused {
        return Err(UninstallError::Failed(reason.clone()));
    }
    #[cfg(target_os = "linux")]
    { platform::uninstall_checked(app, approved) }
    #[cfg(not(target_os = "linux"))]
    { platform::uninstall(app).map_err(UninstallError::Failed) }
}

/// Folders with one of these names belong to the desktop or to many programs at once.
const SHARED: &[&str] = &[
    "app", "apps", "applications", "autostart", "backgrounds", "cache", "common", "config", "data",
    "dconf", "default", "desktop", "electron", "flatpak", "fontconfig", "fonts", "gnome",
    "gnome-shell", "google", "gtk", "gtk-3.0", "gtk-4.0", "gvfs", "icons", "java", "kde", "keyrings",
    "launcher", "local", "logs", "microsoft", "mime", "mozilla", "node", "npm", "packages", "plasma",
    "programs", "publisher", "pulse", "python", "python3", "recent", "roaming", "setup", "snap",
    "sounds", "strata", "system", "systemd", "temp", "themes", "tracker3", "trash", "update",
    "updater", "user", "windows", "wine",
];

fn plain(name: &str) -> String {
    name.trim().to_lowercase()
}

/// The names to look for, without any that another installed app has too.
pub fn keys(app: &App, all: &[App]) -> Vec<String> {
    let names = |app: &App| -> HashSet<String> {
        app.keys
            .iter()
            .chain([&app.name])
            .flat_map(|key| [plain(key), plain(key).replace(' ', ""), plain(key).replace(' ', "-")])
            .filter(|key| key.chars().count() >= 3 && !SHARED.contains(&key.as_str()))
            .filter(|key| !key.contains(['/', '\\']) && !key.starts_with('.'))
            .collect()
    };
    let mut own = names(app);
    for other in all.iter().filter(|other| other.source != app.source) {
        for name in names(other) {
            own.remove(&name);
        }
    }
    let mut own: Vec<String> = own.into_iter().collect();
    own.sort();
    own
}

/// What the app keeps in the home folder. Only a folder or file with exactly one of its names
/// counts, and only where apps are meant to put them.
fn leftovers(env: &Env, app: &App, all: &[App]) -> Vec<Item> {
    let keys = keys(app, all);
    let publisher = app.publisher.as_deref().map(plain);
    let mut found = Vec::new();
    let mut take = |place: &platform::Place, folder: &Path, name: &std::ffi::OsStr| {
        let text = name.to_string_lossy();
        let stem = place.endings.iter().find_map(|end| {
            let cut = text.len().checked_sub(end.len())?;
            text.get(cut..)?.eq_ignore_ascii_case(end).then(|| plain(&text[..cut]))
        });
        if stem.is_some_and(|stem| keys.contains(&stem)) {
            found.extend(item(&folder.join(name), place.what));
        }
    };
    for place in platform::PLACES {
        let base = env.home.join(place.path);
        for entry in sys::read_dir(&base).unwrap_or_default() {
            if entry.cloud || !(entry.is_dir || entry.is_file) {
                continue;
            }
            take(place, &base, &entry.name);
            // Windows apps often sit in a folder named after their maker.
            if entry.is_dir && publisher.as_deref() == Some(&plain(&entry.name.to_string_lossy())) {
                let maker = base.join(&entry.name);
                for entry in sys::read_dir(&maker).unwrap_or_default() {
                    if entry.is_dir {
                        take(place, &maker, &entry.name);
                    }
                }
            }
        }
    }
    found.sort_by_key(|item| std::cmp::Reverse(item.size));
    found.dedup_by(|a, b| a.path == b.path);
    found
}

fn item(path: &Path, what: &str) -> Option<Item> {
    let meta = sys::identify(path).ok()?;
    let snapshot=crate::snapshot::Snapshot::capture(path,meta.dev).ok();
    Some(Item {
        // Moved to the Trash, never deleted, and checked like every other cleanup.
        layer: Layer::Large,
        path: path.to_path_buf(),
        name: path.file_name()?.to_string_lossy().into_owned(),
        note: what.into(),
        size: if meta.is_dir { size_of(path) } else { meta.bytes },
        modified: meta.modified,
        dev: meta.dev,
        ino: meta.ino,
        is_dir: meta.is_dir,
        selected: snapshot.is_some() && what.eq_ignore_ascii_case("Cache"),
        command: None,
        parts: Vec::new(),
        snapshot,
    })
}

/// Space a folder takes, without following links.
pub fn size_of(folder: &Path) -> u64 {
    let mut total = 0;
    let mut folders: Vec<PathBuf> = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in sys::read_dir(&folder).unwrap_or_default() {
            if entry.is_dir {
                folders.push(folder.join(&entry.name));
            } else if entry.is_file {
                total += entry.meta().map_or(0, |meta| meta.bytes);
            }
        }
    }
    total
}
