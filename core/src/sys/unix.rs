use std::{
    ffi::{OsStr, OsString},
    fs, io,
    os::unix::fs::MetadataExt as _,
    path::{Path, PathBuf},
};

use super::{Meta, Recycled};

pub struct Entry {
    pub name: OsString,
    pub is_dir: bool,
    pub is_file: bool,
    /// Kept out of the way by the system. Names with a dot are the caller's business.
    pub hidden: bool,
    /// Synced with a cloud, so removing it here removes it there.
    pub cloud: bool,
    entry: fs::DirEntry,
}

impl Entry {
    pub fn meta(&self) -> Option<Meta> {
        self.entry.metadata().ok().map(|meta| convert(&meta))
    }
}

/// Folders that macOS shows as one file, like an app or a photo library. What is inside is
/// theirs, so nothing in them is offered on its own.
fn is_bundle(name: &OsStr) -> bool {
    std::path::Path::new(name).extension().is_some_and(|kind| {
        [
            "app",
            "bundle",
            "framework",
            "photoslibrary",
            "photolibrary",
            "musiclibrary",
            "tvlibrary",
            "imovielibrary",
            "theater",
            "fcpbundle",
            "logicx",
            "band",
            "sparsebundle",
            "backupbundle",
            "xcarchive",
            "utm",
            "pvm",
            "vmwarevm",
        ]
        .iter()
        .any(|bundle| kind.eq_ignore_ascii_case(bundle))
    })
}

fn convert(meta: &fs::Metadata) -> Meta {
    Meta {
        dev: meta.dev(),
        ino: meta.ino(),
        links: meta.nlink(),
        bytes: meta.blocks() * 512,
        len: meta.len(),
        modified: meta.mtime(),
        // Listing a folder counts as reading it, so for folders that time says nothing.
        used: if meta.is_dir() {
            meta.mtime()
        } else {
            meta.mtime().max(meta.atime())
        },
        is_dir: meta.is_dir(),
    }
}

pub fn read_dir(path: &Path) -> io::Result<Vec<Entry>> {
    Ok(fs::read_dir(path)?
        .flatten()
        .filter_map(|entry| {
            let kind = entry.file_type().ok()?;
            let name = entry.file_name();
            Some(Entry {
                is_dir: kind.is_dir(),
                is_file: kind.is_file(),
                hidden: cfg!(target_os = "macos") && kind.is_dir() && is_bundle(&name),
                name,
                cloud: false,
                entry,
            })
        })
        .collect())
}

/// Looks at `path` itself. A link is an error.
pub fn identify(path: &Path) -> io::Result<Meta> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_symlink() {
        return Err(io::Error::other("It is now a link"));
    }
    Ok(convert(&meta))
}

pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    fs::canonicalize(path)
}

/// Whether two names are the same file name here. A Mac's disk ignores case by default.
pub fn same_name(a: &OsStr, b: &OsStr) -> bool {
    a == b
        || (cfg!(target_os = "macos")
            && a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase())
}

/// When the entry last got its name or place. In the Trash of a Mac, that is when it was deleted.
pub fn placed(path: &Path) -> Option<i64> {
    fs::symlink_metadata(path).ok().map(|meta| meta.ctime())
}

pub fn recycled(_bin: &Path) -> Vec<Recycled> {
    Vec::new()
}

/// Looks at `path` itself, unless a program would be in the way of its removal. Here none is.
pub fn identify_at_rest(path: &Path) -> io::Result<Meta> {
    identify(path)
}
