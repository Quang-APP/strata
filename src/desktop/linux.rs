//! Each goes through the command line tool made for it.
//! That keeps a D-Bus client out of the app.

use std::{
    fmt::Write as _,
    os::unix::ffi::OsStrExt as _,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

/// Meant for this process only, so the apps it opens must not inherit it.
pub const DRIVER_FILTER: &str = "VK_LOADER_DRIVERS_SELECT";

fn run(command: &mut Command) -> bool {
    command
        .env_remove(DRIVER_FILTER)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Opens a folder in the file manager.
pub fn open(path: PathBuf) {
    std::thread::spawn(move || run(Command::new("xdg-open").arg(path)));
}

/// Shows a file selected in its folder, or just the folder if the file manager can't.
pub fn reveal(path: PathBuf) {
    std::thread::spawn(move || {
        let shown = run(Command::new("dbus-send")
            .args([
                "--session",
                "--print-reply",
                "--dest=org.freedesktop.FileManager1",
                "/org/freedesktop/FileManager1",
                "org.freedesktop.FileManager1.ShowItems",
            ])
            .arg(format!("array:string:{}", file_uri(&path)))
            .arg("string:"));
        if !shown && let Some(folder) = path.parent() {
            run(Command::new("xdg-open").arg(folder));
        }
    });
}

pub fn prefers_dark() -> bool {
    Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .stderr(Stdio::null())
        .output()
        .is_ok_and(|output| output.stdout.windows(4).any(|window| window == b"dark"))
}

/// Commas are encoded too, since `dbus-send` splits arrays on them.
fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || b"/-_.~".contains(&byte) {
            uri.push(byte as char);
        } else {
            let _ = write!(uri, "%{byte:02X}");
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_paths() {
        assert_eq!(
            file_uri(Path::new("/home/q/a b,c/\u{1ebf}.txt")),
            "file:///home/q/a%20b%2Cc/%E1%BA%BF.txt"
        );
    }
}
