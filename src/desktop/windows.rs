//! Explorer opens and shows files. The rest is a value in the registry.

use std::{
    ffi::OsString,
    os::windows::process::CommandExt as _,
    path::{Path, PathBuf},
    process::Command,
};

fn explorer(argument: OsString) {
    // Explorer reads its command line in its own way, so the quotes are put in by hand. A file
    // name can't hold a quote.
    let explorer = std::env::var_os("SystemRoot")
        .map_or_else(|| PathBuf::from(r"C:\Windows"), PathBuf::from)
        .join("explorer.exe");
    let _ = Command::new(explorer).raw_arg(argument).spawn();
}

fn quoted(before: &str, path: &Path) -> OsString {
    let mut argument = OsString::from(before);
    argument.push("\"");
    argument.push(path);
    argument.push("\"");
    argument
}

/// Opens a folder in the file manager.
pub fn open(path: PathBuf) {
    // Without the slash a folder called `x.exe` could start as a program.
    let mut folder = path.into_os_string();
    folder.push(r"\.");
    explorer(quoted("", Path::new(&folder)));
}

/// Shows a file selected in its folder.
pub fn reveal(path: PathBuf) {
    explorer(quoted("/select,", &path));
}

pub fn prefers_dark() -> bool {
    windows_registry::CURRENT_USER
        .open(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|key| key.get_u32("AppsUseLightTheme"))
        .is_ok_and(|light| light == 0)
}
