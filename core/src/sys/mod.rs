//! What the scan and the cleanup ask of the operating system's file system.

#[cfg(unix)]
mod unix;
#[cfg(windows)]
pub mod windows;

#[cfg(unix)]
pub use unix::*;
#[cfg(windows)]
pub use windows::*;

use std::{ffi::OsString, path::PathBuf};

/// One file or folder, as it is on disk now. Times are seconds since 1970.
#[derive(Clone, Copy, Debug)]
pub struct Meta {
    pub dev: u64,
    pub ino: u64,
    /// Names this file has. 0 when finding out would mean opening it.
    pub links: u64,
    /// Space it takes on disk, which for a compressed or cloud file isn't its length.
    pub bytes: u64,
    /// How long its content is.
    pub len: u64,
    pub modified: i64,
    /// The latest sign of use the file system recorded.
    pub used: i64,
    pub is_dir: bool,
}

/// Something in the Recycle Bin. The Linux Trash is an ordinary folder and doesn't need this.
pub struct Recycled {
    pub path: PathBuf,
    /// What it was called before.
    pub name: OsString,
    pub deleted: i64,
}
