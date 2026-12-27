//! The `Run` keys, the Startup folders and the tasks of Store apps, with the same switches that
//! Task Manager uses.

use std::{fs, path::PathBuf, time::{SystemTime, UNIX_EPOCH}};

use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE, Type};

use super::Entry;

#[derive(Clone, PartialEq, Debug)]
pub enum Source {
    /// A value in this list of `StartupApproved`.
    Approved { list: &'static str, name: String },
    /// A task of a Store app.
    Task { path: String },
}

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_32: &str = r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Run";
const APPROVED: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved";
const STORE: &str =
    r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\AppModel\SystemAppData";
const ADMIN: &str = "For every user, so Task Manager has the switch";

pub fn list() -> Vec<Entry> {
    let mut entries = Vec::new();
    for (root, path, list, locked) in [
        (CURRENT_USER, RUN, "Run", None),
        (LOCAL_MACHINE, RUN, "Run", Some(ADMIN)),
        (LOCAL_MACHINE, RUN_32, "Run32", Some(ADMIN)),
    ] {
        let Ok(values) = root.open(path).and_then(|key| Ok(key.values()?.collect::<Vec<_>>())) else {
            continue;
        };
        for (name, value) in values {
            // Strata's own icon has its switch elsewhere.
            if name.is_empty() || (name == "Strata" && locked.is_none()) {
                continue;
            }
            entries.push(Entry {
                note: String::try_from(value).unwrap_or_default(),
                on: is_on(root, list, &name),
                locked,
                name: name.clone(),
                source: Source::Approved { list, name },
            });
        }
    }
    for (root, base, locked) in [
        (CURRENT_USER, "APPDATA", None),
        (LOCAL_MACHINE, "ProgramData", Some(ADMIN)),
    ] {
        let Some(base) = std::env::var_os(base) else {
            continue;
        };
        let folder = PathBuf::from(base).join(r"Microsoft\Windows\Start Menu\Programs\Startup");
        for file in fs::read_dir(&folder).into_iter().flatten().flatten() {
            let name = file.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case("desktop.ini") {
                continue;
            }
            entries.push(Entry {
                name: name.trim_end_matches(".lnk").to_string(),
                note: "In the Startup folder".into(),
                on: is_on(root, "StartupFolder", &name),
                locked,
                source: Source::Approved { list: "StartupFolder", name },
            });
        }
    }
    entries.extend(store_apps());
    entries
}

/// The first byte is even while it is on. With no entry it is on.
fn is_on(root: &Key, list: &str, name: &str) -> bool {
    root.open(format!(r"{APPROVED}\{list}"))
        .and_then(|key| key.get_value(name))
        .is_ok_and(|value| value.first().is_some_and(|byte| byte & 1 == 1))
        .eq(&false)
}

fn store_apps() -> Vec<Entry> {
    let mut entries = Vec::new();
    let Ok(packages) = CURRENT_USER.open(STORE).and_then(|key| Ok(key.keys()?.collect::<Vec<_>>())) else {
        return entries;
    };
    for package in packages {
        let Ok(tasks) = CURRENT_USER
            .open(format!(r"{STORE}\{package}"))
            .and_then(|key| Ok(key.keys()?.collect::<Vec<_>>()))
        else {
            continue;
        };
        for task in tasks {
            let path = format!(r"{STORE}\{package}\{task}");
            let Ok(state) = CURRENT_USER.open(&path).and_then(|key| key.get_u32("State")) else {
                continue;
            };
            // `Microsoft.Todos_8wekyb3d8bbwe` holds the maker and the name of the app.
            let full = package.split('_').next().unwrap_or(&package);
            entries.push(Entry {
                name: full.rsplit('.').next().unwrap_or(full).to_string(),
                note: "Store app".into(),
                on: state == 2 || state == 4,
                // 3 and 4 are set by whoever manages the computer.
                locked: (state == 3 || state == 4).then_some("Set by whoever manages this computer"),
                source: Source::Task { path },
            });
        }
    }
    entries
}

pub fn set(source: &Source, on: bool) -> Result<(), String> {
    let result = match source {
        Source::Approved { list, name } => {
            // Off has the time it was switched off behind it, in 100 ns steps since 1601.
            let mut value = [0u8; 12];
            value[0] = if on { 2 } else { 3 };
            if !on {
                let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
                let ticks = since.as_nanos() as u64 / 100 + 116_444_736_000_000_000;
                value[4..].copy_from_slice(&ticks.to_le_bytes());
            }
            CURRENT_USER
                .create(format!(r"{APPROVED}\{list}"))
                .and_then(|key| key.set_bytes(name, Type::Bytes, &value))
        }
        Source::Task { path } => {
            CURRENT_USER.create(path).and_then(|key| key.set_u32("State", if on { 2 } else { 1 }))
        }
    };
    result.map_err(|error| error.message())
}
