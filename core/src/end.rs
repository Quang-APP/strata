//! Ends an app from the process list.
//!
//! First it is asked to close, so it can save. Only if it doesn't, and only when told to, is it
//! forced. Parts of the desktop, and what belongs to someone else, are left alone.

#[cfg(unix)]
#[path = "end/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "end/windows.rs"]
mod platform;

use crate::vitals::Process;

/// One process of a row, with when it started, so that a number used again isn't mistaken for it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Member {
    pub pid: u32,
    pub started: u64,
}

#[cfg(windows)]
pub(crate) fn member_alive(member:Member)->bool { platform::is_running(member) }

/// Without these there is no desktop to go back to.
const NEEDED: &[&str] = &[
    // Linux
    "systemd",
    "gnome-shell",
    "gnome-session-b",
    "gdm-x-session",
    "gdm-wayland-ses",
    "Xorg",
    "Xwayland",
    "dbus-daemon",
    "dbus-broker",
    "dbus-broker-lau",
    "kwin_x11",
    "kwin_wayland",
    "plasmashell",
    "ksmserver",
    "cinnamon",
    "xfce4-session",
    "sway",
    "Hyprland",
    "pipewire",
    "wireplumber",
    // Windows
    "System",
    "Registry",
    "Memory Compression",
    "Secure System",
    "smss",
    "csrss",
    "wininit",
    "winlogon",
    "services",
    "lsass",
    "lsaiso",
    "svchost",
    "dwm",
    "fontdrvhost",
    "sihost",
    "explorer",
    "RuntimeBroker",
    "MsMpEng",
    // macOS
    "launchd",
    "kernel_task",
    "WindowServer",
    "loginwindow",
    "Finder",
    "Dock",
    "SystemUIServer",
    "ControlCenter",
    "cfprefsd",
    "tccd",
];

/// Cheap reviewability check, suitable for rendering rows. Actual authority is
/// rechecked at the native end entry point.
pub fn review_refusal(process: &Process) -> Option<&'static str> {
    if process.members.iter().any(|member| member.pid == std::process::id()) {
        return Some("This is Strata");
    }
    if NEEDED.iter().any(|name| name.eq_ignore_ascii_case(&process.name)) {
        return Some("The desktop needs it");
    }
    #[cfg(windows)]
    if process.members.len()!=1{return Some("Review one Windows process at a time");}
    #[cfg(target_os="linux")]
    if process.identity.is_none(){return Some("Its executable identity cannot be verified");}
    #[cfg(target_os="linux")]
    if process.identity.as_ref().is_some_and(|id|id.uid!=unsafe{libc::geteuid()}){return Some("It belongs to another user");}
    None
}
/// Recheck current ownership before issuing any signal.
pub fn refusal(process: &Process) -> Option<&'static str>{
    if let Some(reason)=review_refusal(process){return Some(reason);}
    if process.members.iter().all(|&member| !platform::is_ours(member)) {
        return Some("It belongs to the system");
    }
    None
}

/// Asks every process of a row to close, or forces them. Returns how many were told.
pub fn end(process: &Process, force: bool) -> Result<usize, String> {
    if let Some(reason) = refusal(process) {
        return Err(reason.into());
    }
    // The oldest is the app itself, and takes its helpers along.
    let mut members = process.members.clone();
    members.sort_by_key(|member| member.started);
    let mut told = 0;
    let mut last = String::from("It has already closed");
    for member in members {
        if !platform::is_ours(member) {
            continue;
        }
        #[cfg(target_os="linux")]
        let result=platform::end_verified(member, process.identity.as_ref().expect("checked"), force);
        #[cfg(not(target_os="linux"))]
        let result=platform::end(member, force);
        match result {
            Ok(()) => told += 1,
            Err(error) => last = error.to_string(),
        }
    }
    if told > 0 { Ok(told) } else { Err(last) }
}

/// How many of the row's processes are still there.
pub fn still_running(process: &Process) -> usize {
    process.members.iter().filter(|&&member| platform::is_running(member)).count()
}
