//! The autostart folders of the XDG specification. A system entry is switched off by a file of
//! the same name in the user's folder, and needs no administrator.

use std::{
    collections::{BTreeMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

use super::Entry;
use crate::apps::platform::{desktops, read_entry};

#[derive(Clone, PartialEq, Debug)]
pub struct Source {
    /// The user's folder.
    folder: PathBuf,
    file: String,
    /// The file that counts now.
    from: PathBuf,
}

fn user_folder() -> Option<PathBuf> {
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")))?;
    Some(config.join("autostart"))
}

pub fn list() -> Vec<Entry> {
    let Some(user) = user_folder() else {
        return Vec::new();
    };
    let system = std::env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".into());
    let system: Vec<PathBuf> =
        system.split(':').filter(|dir| !dir.is_empty()).map(|dir| Path::new(dir).join("autostart")).collect();
    list_in(&user, &system, &desktops())
}

pub fn list_in(user: &Path, system: &[PathBuf], desktops: &HashSet<String>) -> Vec<Entry> {
    // The first folder that has a name wins, and the user's comes first.
    let mut files: BTreeMap<String, PathBuf> = BTreeMap::new();
    for folder in std::iter::once(user).chain(system.iter().map(PathBuf::as_path)) {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".desktop") && name != "strata-tray.desktop" {
                files.entry(name).or_insert_with(|| entry.path());
            }
        }
    }
    files
        .into_iter()
        .filter_map(|(file, from)| {
            let text = fs::read_to_string(&from).ok()?;
            let own = from.starts_with(user);
            // A file that only switches another one off may hold nothing else.
            let original = own
                .then(|| system.iter().find_map(|dir| fs::read_to_string(dir.join(&file)).ok()))
                .flatten()
                .unwrap_or_default();
            let (entry, original) = (read_entry(&text), read_entry(&original));
            let get = |key: &str| entry.get(key).or_else(|| original.get(key)).copied();
            // Parts of the desktop hide themselves from such lists.
            if get("NoDisplay") == Some("true") {
                return None;
            }
            let lists_us = |key: &str| {
                get(key).map(|names| names.split(';').any(|name| desktops.contains(name)))
            };
            if lists_us("OnlyShowIn") == Some(false) || lists_us("NotShowIn") == Some(true) {
                return None;
            }
            let on = entry.get("Hidden") != Some(&"true")
                && entry.get("X-GNOME-Autostart-enabled") != Some(&"false");
            Some(Entry {
                name: get("Name").unwrap_or(file.trim_end_matches(".desktop")).to_string(),
                note: get("Comment").or(get("Exec")).unwrap_or_default().to_string(),
                on,
                locked: None,
                source: Source { folder: user.to_path_buf(), file, from },
            })
        })
        .collect()
}

pub fn set(source: &Source, on: bool) -> Result<(), String> {
    let switch = || -> io::Result<()> {
        let text = fs::read_to_string(&source.from)?;
        fs::create_dir_all(&source.folder)?;
        let draft = source.folder.join(format!("{}.{}.new", source.file, std::process::id()));
        fs::write(&draft, switched(&text, on))?;
        // Replaces a link with a file of its own, and leaves what the link led to alone.
        fs::rename(&draft, source.folder.join(&source.file)).inspect_err(|_| {
            let _ = fs::remove_file(&draft);
        })
    };
    switch().map_err(|error| error.to_string())
}

/// The same file with only the switch changed.
fn switched(text: &str, on: bool) -> String {
    let mut out = String::new();
    let (mut inside, mut done) = (false, false);
    let add = |out: &mut String| {
        // Every desktop knows the first. GNOME's own tools use the second.
        out.push_str(if on {
            "Hidden=false\nX-GNOME-Autostart-enabled=true\n"
        } else {
            "Hidden=true\nX-GNOME-Autostart-enabled=false\n"
        });
    };
    for line in text.lines() {
        let plain = line.trim();
        if plain.starts_with('[') {
            inside = plain == "[Desktop Entry]";
        }
        let key = plain.split('=').next().unwrap_or_default().trim_end();
        if inside && (key == "Hidden" || key == "X-GNOME-Autostart-enabled") {
            continue;
        }
        out.push_str(line);
        out.push('\n');
        if inside && plain == "[Desktop Entry]" && !done {
            done = true;
            add(&mut out);
        }
    }
    if !done {
        out.push_str("[Desktop Entry]\n");
        add(&mut out);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_and_leaves_the_rest() {
        let base = std::env::temp_dir().join(format!("strata-startup-{}", std::process::id()));
        let (user, system) = (base.join("user"), base.join("system"));
        fs::create_dir_all(&system).unwrap();
        fs::create_dir_all(&user).unwrap();
        let text = "[Desktop Entry]\nName=Sync\nExec=sync --start\nX-GNOME-Autostart-enabled=true\n\n[Other]\nHidden=true\n";
        fs::write(system.join("sync.desktop"), text).unwrap();
        fs::write(system.join("part.desktop"), "[Desktop Entry]\nName=Part\nNoDisplay=true\n").unwrap();
        fs::write(system.join("kde.desktop"), "[Desktop Entry]\nName=K\nOnlyShowIn=KDE;\n").unwrap();
        // Many apps link their entry to a file elsewhere.
        let elsewhere = base.join("chat.desktop");
        fs::write(&elsewhere, "[Desktop Entry]\nName=Chat\nExec=chat\n").unwrap();
        std::os::unix::fs::symlink(&elsewhere, user.join("chat.desktop")).unwrap();

        let desktops = HashSet::from(["GNOME".to_string()]);
        let list = || {
            let mut list = list_in(&user, std::slice::from_ref(&system), &desktops);
            list.sort_by(|a, b| a.name.cmp(&b.name));
            list
        };
        let entries = list();
        assert_eq!(entries.iter().map(|e| (e.name.as_str(), e.on)).collect::<Vec<_>>(), [("Chat", true), ("Sync", true)]);
        for entry in &entries {
            set(&entry.source, false).unwrap();
        }
        assert!(list().iter().all(|entry| !entry.on));
        assert_eq!(fs::read_to_string(system.join("sync.desktop")).unwrap(), text, "the system's file is untouched");
        assert!(!fs::read_to_string(&elsewhere).unwrap().contains("Hidden"), "and so is a linked one");
        for entry in list() {
            set(&entry.source, true).unwrap();
        }
        assert!(list().iter().all(|entry| entry.on));
        let sync = fs::read_to_string(user.join("sync.desktop")).unwrap();
        assert!(sync.contains("Exec=sync --start") && sync.contains("[Other]\nHidden=true"));
        fs::remove_dir_all(&base).unwrap();
    }
}
