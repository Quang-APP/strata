//! Debian packages, Flatpak and Snap.

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use super::{App, Plan};
use crate::background::run;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Source {
    Apt { package: String },
    Flatpak { id: String, user: bool },
    Snap { name: String },
}

pub struct Place {
    pub path: &'static str,
    pub what: &'static str,
    pub endings: &'static [&'static str],
}

const WHOLE: &[&str] = &[""];

pub const PLACES: &[Place] = &[
    Place { path: ".config", what: "Settings", endings: WHOLE },
    Place { path: ".cache", what: "Cache", endings: WHOLE },
    Place { path: ".local/share", what: "Data", endings: WHOLE },
    Place { path: ".local/state", what: "Data", endings: WHOLE },
    Place { path: ".var/app", what: "Settings and data", endings: WHOLE },
    Place { path: "snap", what: "Settings and data", endings: WHOLE },
];

/// Removing one of these takes the desktop along.
const NEEDED: &[&str] = &[
    "gnome-shell",
    "gdm3",
    "gnome-session",
    "xserver-xorg",
    "xorg",
    "network-manager",
    "systemd",
    "sudo",
    "apt",
    "snapd",
    "lightdm",
    "sddm",
    "plasma-desktop",
    "cinnamon",
    "xfce4-session",
    "policykit-1",
    "pkexec",
    "polkitd",
];

pub fn list() -> Vec<App> {
    let (packages, (flatpaks, snaps)) = std::thread::scope(|scope| {
        let flatpaks = scope.spawn(flatpaks);
        let snaps = scope.spawn(snaps);
        (packages(), (flatpaks.join().unwrap_or_default(), snaps.join().unwrap_or_default()))
    });
    [packages, flatpaks, snaps].concat()
}

/// The `[Desktop Entry]` part of a `.desktop` file.
pub fn read_entry(text: &str) -> HashMap<&str, &str> {
    text.lines()
        .map(str::trim)
        .skip_while(|line| *line != "[Desktop Entry]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| line.split_once('='))
        .map(|(key, value)| (key.trim_end(), value.trim_start()))
        .collect()
}

/// The program an `Exec` line starts, without its folder.
fn program(exec: &str) -> Option<&str> {
    exec.split_ascii_whitespace()
        .map(|word| word.trim_matches('"'))
        .find(|word| *word != "env" && !word.contains('=') && !word.starts_with('-'))
        .and_then(|word| word.rsplit('/').next())
}

struct Status {
    size: u64,
    version: String,
    needed: bool,
}

/// `/var/lib/dpkg/status`, for the packages that are installed.
fn read_status(text: &str) -> HashMap<&str, Status> {
    let mut packages = HashMap::new();
    for part in text.split("\n\n") {
        let field = |name: &str| {
            part.lines().find_map(|line| Some(line.strip_prefix(name)?.strip_prefix(": ")?.trim()))
        };
        let (Some(name), Some("install ok installed" | "hold ok installed")) = (field("Package"), field("Status"))
        else {
            continue;
        };
        packages.insert(
            name,
            Status {
                size: field("Installed-Size").and_then(|kib| kib.parse::<u64>().ok()).unwrap_or(0) * 1024,
                version: field("Version").unwrap_or_default().to_string(),
                needed: field("Essential") == Some("yes")
                    || field("Protected") == Some("yes")
                    || matches!(field("Priority"), Some("required" | "important")),
            },
        );
    }
    packages
}

/// `1:2.10.36-3ubuntu0.1` reads as `2.10.36`.
fn short_version(version: &str) -> &str {
    let version = version.split_once(':').map_or(version, |(_, rest)| rest);
    version.split(['-', '+', '~']).next().unwrap_or(version)
}

fn packages() -> Vec<App> {
    let text = fs::read_to_string("/var/lib/dpkg/status").unwrap_or_default();
    let packages = read_status(&text);
    // Which package brought each menu entry.
    let mut owners: HashMap<PathBuf, String> = HashMap::new();
    for list in fs::read_dir("/var/lib/dpkg/info").into_iter().flatten().flatten() {
        let name = list.file_name().to_string_lossy().into_owned();
        let Some(package) = name.strip_suffix(".list") else {
            continue;
        };
        let package = package.split(':').next().unwrap_or(package);
        let text = fs::read(list.path()).unwrap_or_default();
        for line in String::from_utf8_lossy(&text).lines() {
            if line.starts_with("/usr/share/applications/") && line.ends_with(".desktop") {
                owners.insert(line.into(), package.to_string());
            }
        }
    }
    let mut apps: HashMap<String, App> = HashMap::new();
    let mut entries: Vec<(PathBuf, String)> = owners.into_iter().collect();
    entries.sort();
    for (path, package) in entries {
        let Some(status) = packages.get(package.as_str()).filter(|status| !status.needed) else {
            continue;
        };
        if NEEDED.contains(&package.as_str()) {
            continue;
        }
        let text = fs::read_to_string(&path).unwrap_or_default();
        let entry = read_entry(&text);
        let is = |key: &str| entry.get(key) == Some(&"true");
        let Some(name) = entry.get("Name").filter(|_| !is("NoDisplay") && !is("Hidden")) else {
            continue;
        };
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let mut keys = vec![stem];
        keys.extend(entry.get("StartupWMClass").map(|class| class.to_string()));
        keys.extend(entry.get("Exec").and_then(|exec| program(exec)).map(str::to_string));
        let icon = entry.get("Icon").filter(|icon| !icon.is_empty()).map(|icon| icon.to_string());
        match apps.get_mut(&package) {
            Some(app) => {
                app.keys.extend(keys);
                app.icons.extend(icon);
            }
            None => {
                keys.push(package.clone());
                apps.insert(
                    package.clone(),
                    App {
                        name: name.to_string(),
                        note: format!("System package, {}", short_version(&status.version)),
                        size: Some(status.size),
                        keys,
                        publisher: None,
                        icons: icon.into_iter().collect(),
                        source: Source::Apt { package },
                    },
                );
            }
        }
    }
    apps.into_values().collect()
}

fn flatpaks() -> Vec<App> {
    let mut command = Command::new("flatpak");
    command.env("LC_ALL", "C").args(["list", "--app", "--columns=application,name,version,installation"]);
    let text = run(&mut command).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t').map(str::trim);
            let id = fields.next().filter(|id| id.contains('.'))?.to_string();
            let name = fields.next().filter(|name| !name.is_empty()).unwrap_or(&id).to_string();
            let version = fields.next().unwrap_or_default();
            let user = fields.next() == Some("user");
            let base = if user {
                PathBuf::from(std::env::var_os("HOME")?).join(".local/share/flatpak")
            } else {
                "/var/lib/flatpak".into()
            };
            Some(App {
                note: format!("Flatpak {version}").trim_end().to_string(),
                size: Some(super::size_of(&base.join("app").join(&id))).filter(|size| *size > 0),
                keys: vec![id.clone()],
                publisher: None,
                icons: vec![id.clone()],
                name,
                source: Source::Flatpak { id, user },
            })
        })
        .collect()
}

fn snaps() -> Vec<App> {
    let mut command = Command::new("snap");
    command.env("LC_ALL", "C").arg("list");
    let text = run(&mut command).unwrap_or_default();
    text.lines().skip(1).filter_map(read_snap).collect()
}

/// `Name  Version  Rev  Tracking  Publisher  Notes`
fn read_snap(line: &str) -> Option<App> {
    let fields: Vec<&str> = line.split_ascii_whitespace().collect();
    let &[name, version, revision, .., notes] = fields.as_slice() else {
        return None;
    };
    let system = ["base", "snapd", "core", "gadget", "kernel", "os"];
    let part = |note: &str| system.contains(&note);
    if notes.split(',').any(part) || name.starts_with("gnome-") || name.starts_with("gtk-") {
        return None;
    }
    let file = format!("/var/lib/snapd/snaps/{name}_{revision}.snap");
    let entry = fs::read_to_string(format!("/snap/{name}/current/meta/snap.yaml")).unwrap_or_default();
    let title = entry.lines().find_map(|line| line.strip_prefix("title: "));
    Some(App {
        name: title.map_or(name, |title| title.trim_matches(['"', '\''])).to_string(),
        note: format!("Snap {version}"),
        size: fs::metadata(file).ok().map(|meta| meta.len()),
        keys: vec![name.to_string()],
        publisher: None,
        icons: snap_icons(name),
        source: Source::Snap { name: name.to_string() },
    })
}

/// The icon of a snap is in the snap itself. Its menu entry says where, or it has the usual name.
fn snap_icons(name: &str) -> Vec<String> {
    let folder = Path::new("/snap").join(name).join("current/meta/gui");
    let mut icons = Vec::new();
    for entry in fs::read_dir(&folder).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|end| end == "desktop") {
            let text = fs::read_to_string(&path).unwrap_or_default();
            let icon = read_entry(&text).get("Icon").map(|icon| icon.to_string());
            icons.extend(icon.map(|icon| icon.replace("${SNAP}", &format!("/snap/{name}/current"))));
        }
    }
    icons.extend(["icon.svg", "icon.png"].map(|file| folder.join(file).display().to_string()));
    icons
}

/// Letters that names of packages may have. Nothing here goes through a shell, and this also
/// keeps a name from reading as an option.
fn is_plain(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "+-._".contains(c))
}

pub fn plan(app: &App) -> Plan {
    let mut plan = Plan::default();
    if let Source::Apt { package } = &app.source {
        if !is_plain(package) {
            plan.refused = Some("Its package has an odd name".into());
            return plan;
        }
        // A rehearsal, which needs no rights and changes nothing.
        let mut command = Command::new("apt-get");
        command.env("LC_ALL", "C").args(["-s", "-q", "purge", package]);
        match run(&mut command) {
            Ok(text) => {
                let gone = read_rehearsal(&text);
                if let Some(needed) = gone.iter().find(|name| NEEDED.contains(name)) {
                    plan.refused = Some(format!("The desktop needs it: {needed} would go too"));
                }
                plan.also = gone.into_iter().filter(|name| name != package).map(str::to_string).collect();
            }
            Err(error) => plan.refused = Some(format!("apt can't remove it: {error}")),
        }
    }
    plan
}

fn read_rehearsal(text: &str) -> Vec<&str> {
    text.lines()
        .filter_map(|line| line.strip_prefix("Purg ").or_else(|| line.strip_prefix("Remv ")))
        .filter_map(|line| line.split([' ', ':']).next())
        .collect()
}

pub fn uninstall(app: &App) -> Result<(), String> {
    let name = match &app.source {
        Source::Apt { package } => package,
        Source::Flatpak { id, .. } => id,
        Source::Snap { name } => name,
    };
    if !is_plain(name) {
        return Err("Its package has an odd name".into());
    }
    let mut command = match &app.source {
        Source::Apt { package } => {
            // `pkexec` shows the desktop's own password window.
            let mut command = Command::new("pkexec");
            command.args(["/usr/bin/apt-get", "-y", "-q", "purge", package]);
            command
        }
        Source::Flatpak { id, user } => {
            let mut command = Command::new("flatpak");
            let place = if *user { "--user" } else { "--system" };
            command.args(["uninstall", "-y", "--noninteractive", place, id]);
            command
        }
        Source::Snap { name } => {
            let mut command = Command::new("snap");
            command.args(["remove", name]);
            command
        }
    };
    match run(&mut command) {
        Ok(_) => Ok(()),
        // What pkexec says when the password window was closed.
        Err(error) if error.to_string().contains("dismissed") => Err("You cancelled it".into()),
        Err(error) => Err(error.to_string()),
    }?;
    if is_installed(&app.source) {
        return Err("It is still installed".into());
    }
    Ok(())
}

fn is_installed(source: &Source) -> bool {
    match source {
        Source::Apt { package } => {
            let text = fs::read_to_string("/var/lib/dpkg/status").unwrap_or_default();
            read_status(&text).contains_key(package.as_str())
        }
        Source::Flatpak { .. } => flatpaks().iter().any(|app| app.source == *source),
        Source::Snap { name } => Path::new("/snap").join(name).join("current").exists(),
    }
}

/// Used by the startup list too.
pub fn desktops() -> HashSet<String> {
    std::env::var("XDG_CURRENT_DESKTOP")
        .unwrap_or_default()
        .split(':')
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_package_lists() {
        let status = "Package: gimp\nStatus: install ok installed\nPriority: optional\n\
            Installed-Size: 100\nVersion: 1:2.10.36-3ubuntu0.1\n\n\
            Package: bash\nEssential: yes\nStatus: install ok installed\nVersion: 5\n\n\
            Package: gone\nStatus: deinstall ok config-files\nVersion: 1\n";
        let packages = read_status(status);
        assert_eq!(packages["gimp"].size, 102_400);
        assert_eq!(short_version(&packages["gimp"].version), "2.10.36");
        assert!(packages["bash"].needed && !packages["gimp"].needed);
        assert!(!packages.contains_key("gone"));

        let rehearsal = "Reading package lists...\nPurg gimp [2.10.36]\nRemv libgimp2.0t64:amd64 [2]\n";
        assert_eq!(read_rehearsal(rehearsal), ["gimp", "libgimp2.0t64"]);
    }

    #[test]
    fn reads_snaps_and_entries() {
        assert!(read_snap("core22  20240111  1122  latest/stable  canonical**  base").is_none());
        let app = read_snap("spotify  1.2.31  75  latest/stable  spotify**  -").unwrap();
        assert_eq!(app.source, Source::Snap { name: "spotify".into() });
        assert_eq!(program("env FOO=1 /opt/google/chrome/google-chrome %U"), Some("google-chrome"));
        let entry = read_entry("# x\n[Desktop Entry]\nName=A\nName[vi]=B\n[Desktop Action new]\nName=C\n");
        assert_eq!(entry["Name"], "A");
    }

    #[test]
    fn odd_names_go_nowhere() {
        for name in ["", "-y", "a b", "a;b", "../x", "a/b", "$(x)"] {
            assert!(!is_plain(name), "{name}");
        }
        assert!(is_plain("libreoffice-writer") && is_plain("org.gimp.GIMP") && is_plain("g++-13"));
    }
}
