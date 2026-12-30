//! Debian packages, Flatpak and Snap.

use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};

use super::{App, Plan, UninstallError};
use crate::background::run_query as run;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Source {
    Apt { package: String },
    Flatpak { id: String, arch: String, branch: String, installation: String },
    Snap { name: String },
    Manual { desktop:PathBuf, executable:PathBuf },
    Rpm { package:String, desktop:PathBuf },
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
    let mut installed=[packages,flatpaks,snaps].concat();
    let mut known:HashSet<String>=installed.iter().flat_map(|app|app.keys.iter().cloned()).collect();
    for app in manual_entries().into_iter().chain(rpm_entries()) {
        if app.keys.iter().any(|key|known.contains(key)){continue}
        known.extend(app.keys.iter().cloned());
        installed.push(app);
    }
    installed
}

/// Read launcher metadata only. Never execute its Exec field, and never
/// assume an arbitrary directory belongs exclusively to an application.
fn manual_entries()->Vec<App>{
    let mut dirs=vec![PathBuf::from("/usr/local/share/applications")];
    if let Some(home)=std::env::var_os("HOME"){
        dirs.push(std::env::var_os("XDG_DATA_HOME").map(PathBuf::from)
            .unwrap_or_else(||PathBuf::from(home).join(".local/share")).join("applications"));
    }
    dirs.into_iter().flat_map(|dir| fs::read_dir(dir).into_iter().flatten().flatten())
        .filter_map(|entry| {
            let path=entry.path();
            let text=desktop_text(&path)?;
            let data=read_entry(&text);
            let exec=literal_executable(data.get("Exec")?)?;
            if !exec.is_file() || !(exec.starts_with("/opt") || exec.starts_with("/usr/local") || std::env::var_os("HOME").is_some_and(|h|exec.starts_with(h))) {return None}
            launcher_app(&path,Source::Manual{desktop:path.clone(),executable:exec.clone()},
                if exec.extension().is_some_and(|x|x.eq_ignore_ascii_case("AppImage")){"AppImage · manual removal"}else{"Manual install · original uninstaller"})
        }).collect()
}
fn literal_executable(exec:&str)->Option<PathBuf>{
    let input=exec.trim_start();
    let word=if let Some(rest)=input.strip_prefix('"'){rest.split_once('"')?.0}
        else{input.split_ascii_whitespace().next()?};
    if !word.starts_with('/') || word.contains(['\\','%',';','|','&','`','$']){return None}
    Some(PathBuf::from(word))
}
fn desktop_text(path:&Path)->Option<String>{
    use std::{io::Read,os::unix::fs::OpenOptionsExt};
    if path.extension()?.to_str()? != "desktop"{return None}
    // O_NONBLOCK prevents a FIFO swapped in between inspection and open;
    // O_NOFOLLOW prevents symlink substitution.
    let file=fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK|libc::O_NOFOLLOW).open(path).ok()?;
    let meta=file.metadata().ok()?;
    if !meta.is_file() || meta.len()>256*1024{return None}
    let mut bytes=Vec::new();
    file.take(256*1024+1).read_to_end(&mut bytes).ok()?;
    if bytes.len()>256*1024{return None}
    String::from_utf8(bytes).ok()
}
fn launcher_app(path:&Path,source:Source,note:&str)->Option<App>{
    if path.extension()?.to_str()? != "desktop" { return None; }
    let text=desktop_text(path)?;
    let entry=read_entry(&text);
    if entry.get("Type")!=Some(&"Application") || entry.get("Hidden")==Some(&"true")||entry.get("NoDisplay")==Some(&"true"){return None}
    let name=entry.get("Name")?.to_string();
    let mut keys=vec![path.file_stem()?.to_string_lossy().into_owned()];
    keys.extend(entry.get("StartupWMClass").map(|s|s.to_string()));
    let icons=entry.get("Icon").map(|s|s.to_string()).into_iter().collect();
    Some(App{name,keys,icons,source,note:note.into(),size:None,publisher:None})
}
fn rpm_entries()->Vec<App>{
    if !Path::new("/usr/bin/rpm").is_file(){return Vec::new()}
    let mut command=Command::new("/usr/bin/rpm");
    command.args(["-qa","--qf","[%{=NAME}\t%{FILENAMES}\n]"]);
    let text=run(&mut command).unwrap_or_default();
    let mut seen=HashSet::new();
    text.lines().filter_map(|l| {
        let (package,file)=l.split_once('\t')?;
        if !is_plain(package)||!file.starts_with("/usr/share/applications/")||!file.ends_with(".desktop")||!seen.insert(package){return None}
        let desktop=PathBuf::from(file);
        launcher_app(&desktop,Source::Rpm{package:package.to_string(),desktop:desktop.clone()},"RPM package · native manager")
    }).collect()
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
        let was_needed = packages.get(name).is_some_and(|previous: &Status| previous.needed);
        packages.insert(
            name,
            Status {
                size: field("Installed-Size").and_then(|kib| kib.parse::<u64>().ok()).unwrap_or(0) * 1024,
                version: field("Version").unwrap_or_default().to_string(),
                needed: was_needed || field("Essential") == Some("yes")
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

const APT: &str = "/usr/bin/apt-get";
const PKEXEC: &str = "/usr/bin/pkexec";
const FLATPAK: &str = "/usr/bin/flatpak";
const SNAP: &str = "/usr/bin/snap";

fn flatpaks() -> Vec<App> {
    let mut command = Command::new(FLATPAK);
    command.env("LC_ALL", "C").args(["list", "--app", "--columns=application,name,version,installation,arch,branch"]);
    let text = run(&mut command).unwrap_or_default();
    text.lines()
        .filter_map(|line| {
            let mut fields = line.split('\t').map(str::trim);
            let id = fields.next()?.to_string();
            let name = fields.next().filter(|name| !name.is_empty()).unwrap_or(&id).to_string();
            let version = fields.next().unwrap_or_default();
            let installation = fields.next()?.to_string();
            let arch = fields.next()?.to_string();
            let branch = fields.next()?.to_string();
            let source = Source::Flatpak { id: id.clone(), arch, branch, installation };
            if !valid_source(&source) {
                return None;
            }
            let Source::Flatpak { arch, branch, installation, .. } = &source else { unreachable!() };
            let base = match installation.as_str() {
                "user" => std::env::var_os("XDG_DATA_HOME").map(PathBuf::from)
                    .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
                    .map(|data| data.join("flatpak")),
                "system" => Some(PathBuf::from("/var/lib/flatpak")),
                // Named installations may be at arbitrary configured locations.
                _ => None,
            };
            let place = if installation == "user" { "user" } else { installation };
            Some(App {
                note: format!("Flatpak ({place}), {version}").trim_end_matches([',', ' ']).to_string(),
                size: base.map(|base| super::size_of(&base.join("app").join(&id).join(arch).join(branch))).filter(|size| *size > 0),
                keys: vec![id.clone()],
                publisher: None,
                icons: vec![id],
                name,
                source,
            })
        })
        .collect()
}

fn snaps() -> Vec<App> {
    let mut command = Command::new(SNAP);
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
    if !is_plain(name) || system_snap(name, notes) {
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

fn system_snap(name: &str, notes: &str) -> bool {
    let system = ["base", "snapd", "core", "gadget", "kernel", "os"];
    notes.split(',').any(|note| system.contains(&note))
        || matches!(name, "snapd" | "core")
        || name.starts_with("gnome-") || name.starts_with("gtk-")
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

fn valid_source(source: &Source) -> bool {
    match source {
        Source::Manual { .. } => true,
        Source::Rpm { package, .. } => is_plain(package),
        Source::Apt { package } => is_plain(package) && package.len() >= 2
            && package.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"+.-".contains(&c)),
        Source::Flatpak { id, arch, branch, installation } => id.contains('.') && id.split('.').all(is_plain)
            && is_plain(arch) && is_plain(branch) && is_plain(installation),
        Source::Snap { name } => is_plain(name) && name.bytes().all(|c| c.is_ascii_lowercase()
            || c.is_ascii_digit() || b"-_".contains(&c)),
    }
}

fn flatpak_place(installation: &str) -> String {
    match installation {
        "user" => "--user".into(),
        "system" => "--system".into(),
        other => format!("--installation={other}"),
    }
}

fn flatpak_ref(id: &str, arch: &str, branch: &str) -> String {
    format!("app/{id}/{arch}/{branch}")
}

fn admin_required(source: &Source) -> bool {
    !matches!(source, Source::Manual {..}) && !matches!(source, Source::Flatpak { installation, .. } if installation == "user")
}

fn apt_simulate(package: &str) -> Command {
    let mut command = Command::new(APT);
    command.env("LC_ALL", "C").env_remove("APT_CONFIG").env_remove("DPKG_ROOT")
        .env_remove("DPKG_ADMINDIR").args(["-s", "-q", "-o", "APT::Get::AutomaticRemove=false", "purge", "--", package]);
    command
}

fn package_base(name: &str) -> &str { name.split(':').next().unwrap_or_default() }

fn apt_plan(package: &str, status: &str, simulation: &str, plan: &mut Plan) {
    let packages = read_status(status);
    let critical = protected_packages(status);
    let needed = |name: &str| NEEDED.contains(&name) || critical.contains(name);
    if needed(package) {
        plan.refused = Some(format!("The system needs {package}"));
        return;
    }
    if !packages.contains_key(package) {
        plan.refused = Some("The package is no longer installed. Refresh the list".into());
        return;
    }
    let gone = read_rehearsal(simulation);
    // A removal must not silently install or configure unrelated packages, nor
    // interpret a stale package name as an apt pattern.
    if !gone.iter().any(|name| package_base(name) == package)
        || simulation.lines().any(|line| line.starts_with("Inst ") || line.starts_with("Conf "))
    {
        plan.refused = Some("APT did not report an unambiguous removal-only plan".into());
        return;
    }
    if let Some(critical) = gone.iter().find(|name| needed(package_base(name))) {
        plan.refused = Some(format!("The system needs it: {critical} would go too"));
        return;
    }
    let mut removed_target = false;
    plan.also = gone.into_iter().filter(|name| {
        if !removed_target && package_base(name) == package {
            removed_target = true;
            false
        } else { true }
    }).map(str::to_string).collect();
    plan.also.sort_unstable();
    plan.also.dedup();
}

pub fn plan(app: &App) -> Plan {
    let mut plan = Plan { needs_admin: admin_required(&app.source), ..Default::default() };
    if !valid_source(&app.source) {
        plan.refused = Some("Its package has an odd name".into());
        return plan;
    }
    match &app.source {
        Source::Apt { package } => {
            // No rights, no locks, and no changes. Repeated immediately before authorization.
            let status = fs::read_to_string("/var/lib/dpkg/status");
            match status {
                Ok(status) => match run(&mut apt_simulate(package)) {
                    Ok(text) => apt_plan(package, &status, &text, &mut plan),
                    Err(error) => plan.refused = Some(format!("APT can't remove it: {error}")),
                },
                Err(error) => plan.refused = Some(format!("Cannot read installed packages: {error}")),
            }
        }
        Source::Snap { name } => {
            match snap_notes(name) {
                Ok(Some(notes)) if system_snap(name, &notes) => plan.refused = Some(format!("The system needs {name}")),
                Ok(Some(_)) => {}
                Ok(None) => plan.refused = Some("The snap is no longer installed. Refresh the list".into()),
                Err(error) => plan.refused = Some(format!("Cannot read installed snaps: {error}")),
            }
        }
        Source::Flatpak { .. } => {}
        Source::Manual { .. } => {plan.refused=Some("Manual install: use its original uninstaller. Strata does not guess which files to delete.".into());}
        Source::Rpm { .. } => {plan.refused=Some("Use your native RPM package manager to review dependencies and remove this app.".into());}
    }
    plan
}

fn protected_packages(status: &str) -> HashSet<&str> {
    status.split("\n\n").filter_map(|part| {
        let field = |name: &str| part.lines().find_map(|line|
            Some(line.strip_prefix(name)?.strip_prefix(": ")?.trim()));
        (field("Essential") == Some("yes") || field("Protected") == Some("yes")
            || matches!(field("Priority"), Some("required" | "important")))
            .then(|| field("Package")).flatten()
    }).collect()
}

fn dpkg_has_files(status: &str, package: &str) -> bool {
    status.split("\n\n").any(|part| {
        let field = |name: &str| part.lines().find_map(|line|
            Some(line.strip_prefix(name)?.strip_prefix(": ")?.trim()));
        field("Package") == Some(package) && field("Status").is_some_and(|value|
            !matches!(value.split_ascii_whitespace().last(), Some("not-installed" | "config-files")))
    })
}

fn read_rehearsal(text: &str) -> Vec<&str> {
    text.lines()
        .filter_map(|line| line.strip_prefix("Purg ").or_else(|| line.strip_prefix("Remv ")))
        .filter_map(|line| line.split_ascii_whitespace().next())
        .collect()
}

/// No shell and no editable elevated helper. Only the known package-manager
/// executable is ever elevated. Polkit collects any required password itself.
fn removal_command(source: &Source) -> (Command, bool) {
    match source {
        Source::Manual { .. } | Source::Rpm { .. } => unreachable!("Read-only discovery"),
        Source::Apt { package } => {
            let mut command = Command::new(PKEXEC);
            command.args(["--disable-internal-agent", APT, "-o", "APT::Get::Assume-Yes=false", "-o", "APT::Get::Assume-No=false", "-o", "APT::Get::AutomaticRemove=false",
                "-o", "APT::Get::Allow-Remove-Essential=false", "purge", "--", package]);
            (command, true)
        }
        Source::Flatpak { id, arch, branch, installation } => {
            let mut command = Command::new(FLATPAK);
            command.args(["uninstall", "--app", "-y"]);
            command.arg(flatpak_place(installation));
            if installation == "user" {
                command.arg("--noninteractive");
            }
            command.arg(flatpak_ref(id, arch, branch));
            // System Flatpak handles its own Polkit authentication through its system helper.
            (command, false)
        }
        Source::Snap { name } => {
            let mut command = Command::new(PKEXEC);
            command.args(["--disable-internal-agent", SNAP, "remove", name]);
            (command, true)
        }
    }
}

fn terminal_command(source: &Source) -> String {
    // Called only after strict validation. No -y: show the native confirmation again.
    match source {
        Source::Manual { .. } | Source::Rpm { .. } => String::new(),
        Source::Apt { package } => format!("sudo /usr/bin/apt-get -o APT::Get::Assume-Yes=false -o APT::Get::Assume-No=false -o APT::Get::AutomaticRemove=false -o APT::Get::Allow-Remove-Essential=false purge -- {package}"),
        Source::Snap { name } => format!("sudo /usr/bin/snap remove {name}"),
        Source::Flatpak { id, arch, branch, installation } =>
            format!("sudo /usr/bin/flatpak uninstall --app {} {}", flatpak_place(installation), flatpak_ref(id, arch, branch)),
    }
}

fn auth_error(source: &Source, reason: String) -> UninstallError {
    UninstallError::Authentication { reason, terminal: terminal_command(source) }
}

fn removal_result(source: &Source, elevated: bool, output: io::Result<Output>) -> Result<(), UninstallError> {
    let output = match output {
        Ok(output) => output,
        Err(error) if elevated && error.kind() == io::ErrorKind::NotFound =>
            return Err(auth_error(source, "Polkit (pkexec) is not installed".into())),
        Err(error) => return Err(UninstallError::Failed(error.to_string())),
    };
    if output.status.success() {
        return Ok(());
    }
    let full = String::from_utf8_lossy(&output.stderr);
    let detail = full.lines().map(str::trim).rfind(|line| !line.is_empty())
        .unwrap_or("The package manager returned an error");
    let complaint = full.to_ascii_lowercase();
    if elevated {
        // pkexec's specified exit status: 126 = user dismissed, 127 = not
        // authorized/authentication could not be obtained or program error.
        match output.status.code() {
            Some(126) => return Err(UninstallError::Cancelled),
            Some(127) => return Err(auth_error(source, format!("Authentication unavailable, denied, or the package manager could not start ({detail})"))),
            _ => {}
        }
    } else if admin_required(source) {
        if complaint.contains("cancelled") || complaint.contains("canceled") || complaint.contains("dismissed") {
            return Err(UninstallError::Cancelled);
        }
        if ["not authorized", "not authorised", "not allowed", "authorization", "authentication",
            "permission denied", "access denied", "polkit"].iter().any(|word| complaint.contains(word)) {
            return Err(auth_error(source, format!("Authentication unavailable or denied ({detail})")));
        }
    }
    Err(UninstallError::Failed(detail.to_string()))
}

pub fn uninstall(app: &App) -> Result<(), String> {
    let approved = plan(app);
    if let Some(reason) = &approved.refused {
        return Err(reason.clone());
    }
    uninstall_checked(app, &approved).map_err(|error| error.to_string())
}

pub fn uninstall_checked(app: &App, approved: &Plan) -> Result<(), UninstallError> {
    uninstall_with(app, approved, plan, |command| command.output(), is_installed)
}

fn uninstall_with(
    app: &App,
    approved: &Plan,
    read_plan: impl FnOnce(&App) -> Plan,
    execute: impl FnOnce(&mut Command) -> io::Result<Output>,
    verify: impl FnOnce(&Source) -> io::Result<bool>,
) -> Result<(), UninstallError> {
    if let Some(reason) = &approved.refused {
        return Err(UninstallError::Failed(reason.clone()));
    }
    if matches!(app.source,Source::Manual{..}|Source::Rpm{..}) {return Err(UninstallError::Failed("Use the original/native uninstaller".into()));}
    if !valid_source(&app.source) {
        return Err(UninstallError::Failed("Its package has an odd name".into()));
    }
    // Do not authorize a changed dependency plan. Apt still owns transaction
    // locking and refuses essential removals; do not claim the rehearsal is atomic.
    let current = read_plan(app);
    if current.refused.is_some() || current.also != approved.also {
        return Err(UninstallError::PlanChanged(current));
    }
    // Apt can change its transaction after simulation. Require the actual native
    // transaction prompt under its package-manager lock; do not launch pkexec
    // with non-interactive approval of a potentially different transaction.
    if matches!(app.source, Source::Apt { .. }) {
        return Err(auth_error(&app.source, "Native APT review required. No removal has started; review the actual package list in your terminal.".into()));
    }
    let (mut command, elevated) = removal_command(&app.source);
    command.env("LC_ALL", "C").stdin(Stdio::null());
    removal_result(&app.source, elevated, execute(&mut command))?;
    match verify(&app.source) {
        Ok(false) => Ok(()),
        Ok(true) => Err(UninstallError::Failed("It is still installed".into())),
        Err(error) => Err(UninstallError::Failed(format!("Could not verify removal: {error}"))),
    }
}

/// Query only the relevant package manager; never rescan all app icons or their file sizes.
fn is_installed(source: &Source) -> io::Result<bool> {
    match source {
        Source::Manual { .. } | Source::Rpm { .. } => Err(io::Error::other("Read-only discovery")),
        Source::Apt { package } => {
            let text = fs::read_to_string("/var/lib/dpkg/status")?;
            Ok(dpkg_has_files(&text, package))
        }
        Source::Flatpak { id, arch, branch, installation } => {
            let mut command = Command::new(FLATPAK);
            command.env("LC_ALL", "C").args(["list", "--app", "--columns=application,arch,branch"])
                .arg(flatpak_place(installation));
            let text = run(&mut command)?;
            Ok(text.lines().any(|line| {
                let mut fields = line.split('\t').map(str::trim);
                fields.next() == Some(id.as_str()) && fields.next() == Some(arch.as_str())
                    && fields.next() == Some(branch.as_str())
            }))
        }
        Source::Snap { name } => Ok(snap_notes(name)?.is_some()),
    }
}

fn snap_notes(name: &str) -> io::Result<Option<String>> {
    let mut command = Command::new(SNAP);
    command.env("LC_ALL", "C").arg("list");
    let text = run(&mut command)?;
    Ok(text.lines().skip(1).find_map(|line| {
        let mut fields = line.split_ascii_whitespace();
        (fields.next() == Some(name)).then(|| fields.last().unwrap_or_default().to_string())
    }))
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
    fn read_only_manual_exec_parsing() {
        assert_eq!(literal_executable("\"/home/test/My App.AppImage\" %F"),Some(PathBuf::from("/home/test/My App.AppImage")));
        assert!(literal_executable("env /bin/x").is_none());
        assert!(literal_executable("/opt/x;touch").is_none());
    }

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
        assert_eq!(read_rehearsal(rehearsal), ["gimp", "libgimp2.0t64:amd64"]);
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
    fn app(source: Source) -> App {
        App { name: "Example".into(), note: String::new(), size: None,
            keys: vec![], icons: vec![], publisher: None, source }
    }

    fn apt(package: &str) -> Source {
        Source::Apt { package: package.into() }
    }

    fn flatpak(installation: &str) -> Source {
        Source::Flatpak { id: "org.example.App".into(), arch: "x86_64".into(),
            branch: "stable".into(), installation: installation.into() }
    }

    fn snap(name: &str) -> Source { Source::Snap { name: name.into() } }

    fn args(command: &Command) -> Vec<&str> {
        command.get_args().map(|arg| arg.to_str().unwrap()).collect()
    }

    fn output(code: i32, reason: &str) -> io::Result<Output> {
        use std::os::unix::process::ExitStatusExt;
        Ok(Output { status: std::process::ExitStatus::from_raw(code << 8),
            stdout: vec![], stderr: reason.as_bytes().to_vec() })
    }

    #[test]
    fn package_manager_scope_and_elevation_are_exact() {
        let (command, elevated) = removal_command(&apt("g++"));
        assert!(elevated);
        assert_eq!(command.get_program(), PKEXEC);
        assert_eq!(args(&command), ["--disable-internal-agent", APT, "-o", "APT::Get::Assume-Yes=false", "-o", "APT::Get::Assume-No=false", "-o",
            "APT::Get::AutomaticRemove=false", "-o", "APT::Get::Allow-Remove-Essential=false",
            "purge", "--", "g++"]);
        let (command, elevated) = removal_command(&snap("spotify"));
        assert!(elevated);
        assert_eq!(command.get_program(), PKEXEC);
        assert_eq!(args(&command), ["--disable-internal-agent", SNAP, "remove", "spotify"]);
        for (installation, place, interactive) in [
            ("user", "--user", false), ("system", "--system", true),
            ("work", "--installation=work", true)
        ] {
            let source = flatpak(installation);
            let (command, elevated) = removal_command(&source);
            assert!(!elevated);
            assert_eq!(command.get_program(), FLATPAK);
            let mut expected = vec!["uninstall", "--app", "-y", place];
            if !interactive { expected.push("--noninteractive"); }
            expected.push("app/org.example.App/x86_64/stable");
            assert_eq!(args(&command), expected);
            assert_eq!(admin_required(&source), interactive);
        }
        assert!(admin_required(&apt("gimp")) && admin_required(&snap("spotify")));
        assert!(!terminal_command(&apt("gimp")).contains("-y"));
        assert!(terminal_command(&flatpak("work")).contains("--installation=work app/org.example.App/x86_64/stable"));
        for odd in ["", "Apt", "--help", "foo;bar", "../foo", "foo:amd64", "foo_bar", "foo bar"] {
            assert!(!valid_source(&apt(odd)), "{odd}");
        }
        assert!(valid_source(&apt("g++")));
        assert!(!valid_source(&flatpak("--user")));
        assert!(!valid_source(&snap("foo;bar")));
    }

    #[test]
    fn apt_rehearsal_protects_all_system_packages_and_exact_targets() {
        let status = concat!(
            "Package: paint\nStatus: install ok installed\nPriority: optional\n\n",
            "Package: plugin\nStatus: install ok installed\nPriority: optional\n\n",
            "Package: needed\nStatus: install ok installed\nEssential: yes\n\n",
            "Package: guard\nStatus: install ok installed\nProtected: yes\n\n",
            "Package: important\nStatus: install ok installed\nPriority: important\n\n",
            "Package: partial\nStatus: install reinstreq half-installed\nPriority: required\n\n",
            "Package: g++\nStatus: install ok installed\nPriority: optional\n"
        );
        let mut plan = Plan::default();
        apt_plan("paint", status, "Purg paint [1]\nRemv plugin:amd64 [1]\n", &mut plan);
        assert_eq!(plan.also, ["plugin:amd64"]);
        assert!(plan.refused.is_none());
        for victim in ["needed", "guard", "important", "partial", "systemd", "guard:arm64"] {
            let mut plan = Plan::default();
            apt_plan("paint", status, &format!("Purg paint [1]\nRemv {victim} [2]\n"), &mut plan);
            assert!(plan.refused.is_some(), "{victim}");
        }
        for simulation in ["", "Purg plugin [1]", "Purg paint [1]\nInst plugin [1]", "Purg paint [1]\nConf plugin [1]"] {
            let mut plan = Plan::default();
            apt_plan("paint", status, simulation, &mut plan);
            assert!(plan.refused.is_some(), "{simulation}");
        }
        let mut plan = Plan::default();
        apt_plan("paint+", status, "Purg paint [1]", &mut plan);
        assert!(plan.refused.is_some());
        let mut plan = Plan::default();
        apt_plan("g++", status, "Purg g++ [14]", &mut plan);
        assert!(plan.refused.is_none());
        let mut plan = Plan::default();
        apt_plan("important", status, "Purg important [1]", &mut plan);
        assert!(plan.refused.is_some());
        assert!(dpkg_has_files(status, "partial"));
        assert!(!dpkg_has_files("Package: paint\nStatus: deinstall ok config-files", "paint"));
        assert!(!dpkg_has_files(status, "gone"));
    }

    #[test]
    fn authorization_results_are_not_password_prompts_or_retries() {
        let source = apt("gimp");
        assert!(removal_result(&source, true, output(0, "")).is_ok());
        assert!(matches!(removal_result(&source, true, output(126, "Abgebrochen")),
            Err(UninstallError::Cancelled)));
        assert!(matches!(removal_result(&source, true, output(127, "No authentication agent found")),
            Err(UninstallError::Authentication { .. })));
        assert!(matches!(removal_result(&source, true, Err(io::ErrorKind::NotFound.into())),
            Err(UninstallError::Authentication { .. })));
        assert!(matches!(removal_result(&source, true, output(100, "E: dpkg is locked")),
            Err(UninstallError::Failed(_))));
        assert!(matches!(removal_result(&flatpak("system"), false, output(1, "Operation was cancelled")),
            Err(UninstallError::Cancelled)));
        assert!(matches!(removal_result(&flatpak("system"), false, output(1, "Not authorized")),
            Err(UninstallError::Authentication { .. })));
        assert!(matches!(removal_result(&flatpak("user"), false, output(1, "Permission denied")),
            Err(UninstallError::Failed(_))));
        assert!(matches!(removal_result(&snap("spotify"), true, output(126, "")),
            Err(UninstallError::Cancelled)));
    }

    #[test]
    fn checked_uninstall_never_runs_a_changed_or_refused_plan_and_verifies_success() {
        let app = app(apt("paint"));
        let approved = Plan { also: vec!["plugin".into()], needs_admin: true, ..Default::default() };
        let changed = Plan { also: vec!["extra".into()], ..approved.clone() };
        assert!(matches!(uninstall_with(&app, &approved, |_| changed,
            |_| panic!("must not elevate a changed plan"), |_| panic!("must not verify")),
            Err(UninstallError::PlanChanged(_))));
        let blocked = Plan { refused: Some("Protected".into()), ..approved.clone() };
        assert!(matches!(uninstall_with(&app, &approved, |_| blocked,
            |_| panic!("must not elevate a refused plan"), |_| panic!("must not verify")),
            Err(UninstallError::PlanChanged(_))));
        assert!(matches!(uninstall_with(&app, &approved, |_| approved.clone(),
            |_| panic!("must never launch APT"), |_| panic!("no removal yet")),
            Err(UninstallError::Authentication { .. })));
        let app = self::app(snap("paint"));
        assert!(matches!(uninstall_with(&app, &approved, |_| approved.clone(),
            |_| output(126, ""), |_| panic!("must not verify cancelled")),
            Err(UninstallError::Cancelled)));
        assert!(matches!(uninstall_with(&app, &approved, |_| approved.clone(),
            |_| output(0, ""), |_| Ok(true)), Err(UninstallError::Failed(_))));
        assert!(matches!(uninstall_with(&app, &approved, |_| approved.clone(),
            |_| output(0, ""), |_| Err(io::ErrorKind::PermissionDenied.into())), Err(UninstallError::Failed(_))));
        assert!(uninstall_with(&app, &approved, |_| approved.clone(),
            |command| { assert_eq!(command.get_program(), PKEXEC); output(0, "") },
            |_| Ok(false)).is_ok());
    }

}
