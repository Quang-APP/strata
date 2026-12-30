//! Everything in Strata that isn't drawing: the scan, the cleanup and the hardware readings.

pub mod apps;
pub mod autopilot;
pub mod background;
pub mod clean;
pub mod copies;
mod crew;
#[cfg(target_os = "linux")]
pub mod dbus;
#[cfg(feature = "demo")]
mod demo;
pub mod end;
pub mod flow;
pub mod health;
pub mod icons;
pub mod map;
#[cfg(windows)]
mod places;
#[cfg(target_os = "macos")]
mod plist;
pub mod scan;
pub mod startup;
pub mod state;
pub mod sys;
pub mod system_junk;
pub mod tray;
pub mod vitals;
pub mod when;

pub mod snapshot;
