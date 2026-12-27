//! Finder opens and shows files, through the command line tool made for it.

use std::{
    path::PathBuf,
    process::{Command, Stdio},
};

fn finder(arguments: &[&str], path: PathBuf) {
    let mut command = Command::new("/usr/bin/open");
    command
        .args(arguments)
        .arg(path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    std::thread::spawn(move || command.status());
}

/// Opens a folder in the file manager.
pub fn open(path: PathBuf) {
    // Shown and not opened, since a folder called `x.app` would start as a program.
    let program = path.extension().is_some_and(|end| end == "app");
    finder(if program { &["-R"] } else { &["-a", "Finder"] }, path);
}

/// Shows a file selected in its folder.
pub fn reveal(path: PathBuf) {
    finder(&["-R"], path);
}

pub fn prefers_dark() -> bool {
    Command::new("/usr/bin/defaults")
        .args(["read", "-g", "AppleInterfaceStyle"])
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|output| output.stdout.starts_with(b"Dark"))
}
