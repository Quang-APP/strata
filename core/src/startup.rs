//! What starts by itself at login, and a switch for each.
//!
//! The switches are the ones the system has, so what is turned off here shows as off there too.
//! Nothing is removed.

#[cfg(target_os = "linux")]
#[path = "startup/linux.rs"]
mod platform;
#[cfg(target_os = "macos")]
#[path = "startup/macos.rs"]
mod platform;
#[cfg(windows)]
#[path = "startup/windows.rs"]
mod platform;

pub use platform::Source;

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub note: String,
    pub on: bool,
    /// Why it can't be switched here.
    pub locked: Option<&'static str>,
    pub source: Source,
}

/// What is on comes first, then by name.
pub fn list() -> Vec<Entry> {
    let mut entries = platform::list();
    entries.sort_by_key(|entry| (!entry.on, entry.name.to_lowercase()));
    entries
}

pub fn set(entry: &Entry, on: bool) -> Result<(), String> {
    if let Some(reason) = entry.locked {
        return Err(reason.into());
    }
    platform::set(&entry.source, on)
}
