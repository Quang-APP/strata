//! App bundles, moved to the Trash like in Finder.

use std::path::{Path, PathBuf};

use core_foundation::{base::CFType, bundle::CFBundle, string::CFString, url::CFURL};

use super::{App, Plan};
use crate::{clean, sys, vitals};

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Source {
    pub bundle: PathBuf,
}

pub struct Place {
    pub path: &'static str,
    pub what: &'static str,
    pub endings: &'static [&'static str],
}

const WHOLE: &[&str] = &[""];

pub const PLACES: &[Place] = &[
    Place { path: "Library/Application Support", what: "Data", endings: WHOLE },
    Place { path: "Library/Caches", what: "Cache", endings: WHOLE },
    Place { path: "Library/Preferences", what: "Settings", endings: &[".plist"] },
    Place { path: "Library/Containers", what: "Settings and data", endings: WHOLE },
    Place { path: "Library/Logs", what: "Logs", endings: WHOLE },
    Place { path: "Library/Saved Application State", what: "Open windows", endings: &[".savedState"] },
    Place { path: "Library/HTTPStorages", what: "Web data", endings: &["", ".binarycookies"] },
    Place { path: "Library/WebKit", what: "Web data", endings: WHOLE },
    Place { path: "Library/Application Scripts", what: "Scripts", endings: WHOLE },
    Place { path: "Library/LaunchAgents", what: "Starts at login", endings: &[".plist"] },
];

pub fn list() -> Vec<App> {
    let mut folders = vec![PathBuf::from("/Applications")];
    if let Some(home) = std::env::var_os("HOME") {
        folders.push(PathBuf::from(home).join("Applications"));
    }
    let mut bundles = Vec::new();
    for folder in folders {
        for entry in sys::read_dir(&folder).unwrap_or_default() {
            let path = folder.join(&entry.name);
            if !entry.is_dir {
                continue;
            }
            if path.extension().is_some_and(|end| end == "app") {
                bundles.push(path);
            } else {
                // One folder deep, such as a suite of apps.
                bundles.extend(
                    sys::read_dir(&path)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|entry| entry.is_dir)
                        .map(|entry| path.join(entry.name))
                        .filter(|path| path.extension().is_some_and(|end| end == "app")),
                );
            }
        }
    }
    bundles.into_iter().filter_map(read).collect()
}

fn read(bundle: PathBuf) -> Option<App> {
    let url = CFURL::from_path(&bundle, true)?;
    let info = CFBundle::new(url)?.info_dictionary();
    let text = |key: &str| {
        info.find(CFString::new(key))
            .and_then(|value: core_foundation::base::ItemRef<CFType>| value.downcast::<CFString>())
            .map(|text| text.to_string())
    };
    let id = text("CFBundleIdentifier")?;
    // Part of macOS, which puts them back.
    if id == "com.apple.Safari" || id == "app.strata.Strata" {
        return None;
    }
    let name = bundle.file_stem()?.to_string_lossy().into_owned();
    let version = text("CFBundleShortVersionString").unwrap_or_default();
    let mut keys = vec![id.clone()];
    keys.extend(text("CFBundleName"));
    Some(App {
        name,
        note: format!("Version {version}").trim_end_matches("Version ").to_string(),
        size: Some(super::size_of(&bundle)),
        keys,
        publisher: None,
        icons: Vec::new(),
        source: Source { bundle },
    })
}

fn is_open(bundle: &Path) -> bool {
    vitals::process_ids()
        .into_iter()
        .filter_map(vitals::process_path)
        .any(|path| Path::new(&path).starts_with(bundle))
}

pub fn plan(app: &App) -> Plan {
    Plan {
        refused: is_open(&app.source.bundle).then(|| "It is open. Quit it first".into()),
        ..Default::default()
    }
}

pub fn uninstall(app: &App) -> Result<(), String> {
    let bundle = &app.source.bundle;
    if is_open(bundle) {
        return Err("It is open. Quit it first".into());
    }
    if bundle.extension().is_none_or(|end| end != "app") || sys::identify(bundle).is_err() {
        return Err("It is already gone".into());
    }
    clean::trash_app(bundle)
}
