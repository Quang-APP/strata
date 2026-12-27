//! The list that Windows Settings shows, and each program's own uninstaller.

use std::{
    ffi::{OsStr, OsString},
    os::windows::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, ERROR_CANCELLED, HWND},
        System::Threading::{INFINITE, WaitForSingleObject},
        UI::{
            Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::PCWSTR,
};
use windows_registry::{CURRENT_USER, Key, LOCAL_MACHINE};

use super::{App, Plan};

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Source {
    /// For everyone on this computer, or only for this user.
    pub machine: bool,
    pub key: String,
    pub command: String,
}

pub struct Place {
    pub path: &'static str,
    pub what: &'static str,
    pub endings: &'static [&'static str],
}

const WHOLE: &[&str] = &[""];

pub const PLACES: &[Place] = &[
    Place { path: r"AppData\Roaming", what: "Settings", endings: WHOLE },
    Place { path: r"AppData\Local", what: "Data and cache", endings: WHOLE },
    Place { path: r"AppData\LocalLow", what: "Data", endings: WHOLE },
];

const LISTS: &[(bool, &str)] = &[
    (true, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
    (true, r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall"),
    (false, r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall"),
];

fn root(machine: bool) -> &'static Key {
    if machine { LOCAL_MACHINE } else { CURRENT_USER }
}

pub fn list() -> Vec<App> {
    let mut apps: Vec<App> = Vec::new();
    for &(machine, list) in LISTS {
        let Ok(names) = root(machine).open(list).and_then(|key| Ok(key.keys()?.collect::<Vec<_>>())) else {
            continue;
        };
        for name in names {
            let path = format!("{list}\\{name}");
            let app = root(machine).open(&path).ok().and_then(|key| read(&key, machine, &name, path));
            // A 32-bit program can show up in two lists.
            apps.extend(app.filter(|app| !apps.iter().any(|known| known.name == app.name && known.note == app.note)));
        }
    }
    apps
}

fn read(key: &Key, machine: bool, id: &str, path: String) -> Option<App> {
    let text = |name: &str| {
        key.get_string(name).ok().map(|text| text.trim().to_string()).filter(|text| !text.is_empty())
    };
    let flag = |name: &str| key.get_u32(name).is_ok_and(|value| value == 1);
    let name = text("DisplayName")?;
    // The same ones that Settings leaves out: parts of other programs, and updates.
    if flag("SystemComponent") || text("ParentKeyName").is_some() || text("ReleaseType").is_some() {
        return None;
    }
    let command = if flag("WindowsInstaller") && id.starts_with('{') {
        // Many list "/I", which would open the installer to repair it.
        format!("msiexec.exe /X{id}")
    } else {
        text("UninstallString")?
    };
    let version = text("DisplayVersion").unwrap_or_default();
    let publisher = text("Publisher");
    let plain = without_version(&name).to_string();
    let mut keys = vec![plain];
    if !id.starts_with('{') {
        keys.push(id.trim_end_matches("_is1").to_string());
    }
    // `C:\Users\q\AppData\Local\Programs\Thing` tells the name of its folder too.
    let folder = text("InstallLocation").map(|path| path.trim_matches('"').to_string());
    let mut icons: Vec<String> = text("DisplayIcon").map(|icon| expand(&icon)).into_iter().collect();
    icons.extend(installer_icon(id).map(|icon| expand(&icon)));
    keys.extend(folder.as_ref().and_then(|path| {
        Some(Path::new(path).file_name()?.to_string_lossy().into_owned())
    }));
    // Without either, the program that has the name of the app.
    icons.extend(folder.iter().flat_map(|folder| {
        keys.iter().map(move |key| Path::new(folder).join(format!("{key}.exe")).display().to_string())
    }));
    let note = match &publisher {
        Some(publisher) => format!("{publisher}, {version}"),
        None => version,
    };
    Some(App {
        name,
        note: note.trim_end_matches([',', ' ']).to_string(),
        size: key.get_u32("EstimatedSize").ok().filter(|kib| *kib > 0).map(|kib| u64::from(kib) * 1024),
        keys,
        publisher,
        icons,
        source: Source { machine, key: path, command },
    })
}

/// Where Windows Installer keeps the icon of a program that it installed.
fn installer_icon(id: &str) -> Option<String> {
    let id = packed(id)?;
    [
        (LOCAL_MACHINE, r"SOFTWARE\Classes\Installer\Products"),
        (CURRENT_USER, r"Software\Microsoft\Installer\Products"),
    ]
    .iter()
    .find_map(|(root, list)| root.open(format!("{list}\\{id}")).ok()?.get_string("ProductIcon").ok())
    .filter(|icon| !icon.trim().is_empty())
}

/// The way Windows Installer writes `{01234567-89AB-CDEF-0123-456789ABCDEF}` there: each of the
/// first three parts backwards, and then every two digits swapped.
fn packed(id: &str) -> Option<String> {
    let digits = id.strip_prefix('{')?.strip_suffix('}')?.replace('-', "");
    if digits.len() != 32 || !digits.bytes().all(|digit| digit.is_ascii_hexdigit()) {
        return None;
    }
    let mut out = String::new();
    let mut at = 0;
    for part in [8, 4, 4].into_iter().chain([2; 8]) {
        out.extend(digits[at..at + part].chars().rev());
        at += part;
    }
    Some(out)
}

/// `7-Zip 24.08 (x64)` reads as `7-Zip`.
fn without_version(name: &str) -> &str {
    let name = name.split(" (").next().unwrap_or(name);
    let mut end = name.len();
    while let Some((before, last)) = name[..end].rsplit_once(' ') {
        let number = last.trim_start_matches(['v', 'V']);
        if last != "version" && !number.starts_with(|c: char| c.is_ascii_digit()) {
            break;
        }
        end = before.len();
    }
    name[..end].trim()
}

pub fn plan(app: &App) -> Plan {
    let mut plan = Plan::default();
    if split(&app.source.command, |path| path.is_file()).is_none() {
        plan.refused = Some("Its uninstaller is missing".into());
    }
    plan
}

/// Splits a command into the program and the rest. Many leave out the quotes around a path with
/// spaces, so then the shortest beginning that is a file wins, as in Windows itself.
pub fn split(command: &str, exists: impl Fn(&Path) -> bool) -> Option<(PathBuf, String)> {
    let command = expand(command.trim());
    if let Some(rest) = command.strip_prefix('"') {
        let (program, arguments) = rest.split_once('"')?;
        let program = PathBuf::from(program);
        return exists(&program).then(|| (program, arguments.trim().to_string()));
    }
    let word = command.split(' ').next()?;
    if ["msiexec", "msiexec.exe"].iter().any(|name| word.eq_ignore_ascii_case(name)) {
        let system = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        let program = Path::new(&system).join(r"System32\msiexec.exe");
        return Some((program, command[word.len()..].trim().to_string()));
    }
    let ends = command.match_indices(' ').map(|(at, _)| at).chain([command.len()]);
    for end in ends {
        let program = Path::new(&command[..end]);
        if program.is_absolute() && exists(program) {
            return Some((program.into(), command[end..].trim().to_string()));
        }
    }
    None
}

/// `%ProgramFiles%\Thing` with the real folder in it.
fn expand(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        out.push_str(before);
        let value = after.split_once('%').and_then(|(name, after)| Some((std::env::var(name).ok()?, after)));
        match value {
            Some((value, after)) => {
                out.push_str(&value);
                rest = after;
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out + rest
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// Opens the uninstaller, which may ask for an administrator and has its own window, and waits
/// until the program is gone from the list.
pub fn uninstall(app: &App) -> Result<(), String> {
    let (program, arguments) =
        split(&app.source.command, |path| path.is_file()).ok_or("Its uninstaller is missing")?;
    let file = wide(program.as_os_str());
    let arguments = wide(&OsString::from(arguments));
    let folder = wide(program.parent().unwrap_or(Path::new(r"C:\")).as_os_str());
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        hwnd: HWND::default(),
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(arguments.as_ptr()),
        lpDirectory: PCWSTR(folder.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: every text is NUL-terminated and outlives the call, and the process handle is
    // closed once.
    unsafe {
        if let Err(error) = ShellExecuteExW(&mut info) {
            return Err(if error.code() == ERROR_CANCELLED.to_hresult() {
                "You cancelled it".into()
            } else {
                error.message()
            });
        }
        if !info.hProcess.is_invalid() {
            WaitForSingleObject(info.hProcess, INFINITE);
            let _ = CloseHandle(info.hProcess);
        }
    }
    // Many uninstallers start a copy of themselves and end at once, so the list has the last word.
    let until = Instant::now() + Duration::from_secs(600);
    loop {
        if !is_installed(&app.source) {
            return Ok(());
        }
        if Instant::now() > until || !uninstaller_runs() {
            break;
        }
        std::thread::sleep(Duration::from_millis(700));
    }
    if is_installed(&app.source) { Err("It is still installed".into()) } else { Ok(()) }
}

/// The copies that common uninstallers make of themselves.
fn uninstaller_runs() -> bool {
    use crate::vitals::Sampler;
    // One that just started may not be listed yet.
    std::thread::sleep(Duration::from_millis(900));
    Sampler::new().sample().processes.iter().any(|process| {
        let name = process.name.to_lowercase();
        // NSIS uses Au_ or Un_A, Inno Setup _iu14D2N.tmp.
        name.starts_with("au_") || name.starts_with("un_") || name.starts_with("_iu") || name.contains("uninst")
            || name == "msiexec"
    })
}

fn is_installed(source: &Source) -> bool {
    root(source.machine)
        .open(&source.key)
        .is_ok_and(|key| key.get_string("DisplayName").is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_commands_and_names() {
        let there = |path: &Path| path == Path::new(r"C:\Program Files\A B\unins000.exe");
        for command in [r#""C:\Program Files\A B\unins000.exe" /S"#, r"C:\Program Files\A B\unins000.exe /S"] {
            let (program, arguments) = split(command, there).unwrap();
            assert_eq!(program, Path::new(r"C:\Program Files\A B\unins000.exe"));
            assert_eq!(arguments, "/S");
        }
        assert!(split(r"C:\gone.exe /S", |_| false).is_none());
        assert!(split(r"relative.exe", |_| true).is_none());
        let (program, arguments) = split("MsiExec.exe /X{ABC}", there).unwrap();
        assert!(program.ends_with("msiexec.exe") && arguments == "/X{ABC}");
        assert_eq!(
            packed("{01234567-89AB-CDEF-0123-456789ABCDEF}").unwrap(),
            "76543210BA98FEDC1032547698BADCFE"
        );
        assert_eq!(packed("7-Zip"), None);
        assert_eq!(without_version("7-Zip 24.08 (x64)"), "7-Zip");
        assert_eq!(without_version("Git version 2.44.0"), "Git");
        assert_eq!(without_version("Visual Studio Code"), "Visual Studio Code");
    }
}
