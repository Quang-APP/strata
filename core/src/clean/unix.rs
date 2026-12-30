//! Folders are emptied through directory handles opened with `O_NOFOLLOW`, so a symlink swapped
//! in halfway is unlinked, not followed.

use std::{
    ffi::{CStr, CString, OsStr},
    fs,
    io,
    os::{
        fd::{AsRawFd as _, FromRawFd as _, OwnedFd, RawFd},
        unix::{
            ffi::OsStrExt as _,
            fs::MetadataExt as _,
        },
    },
    path::{Path, PathBuf},
    sync::atomic::Ordering::Relaxed,
};

use super::Progress;
use crate::{scan::Env,snapshot::Snapshot};

/// Folders on the way to the data of apps, or with files of the user.
/// Programs live here, and each is removed by what installed it.
pub const PROGRAMS: &[&str] = &["snap", ".local/share/flatpak", "Applications"];

pub const PROTECTED: &[&str] = &[
    // macOS
    "Movies",
    "Applications",
    "Library",
    "Library/Application Support",
    "Library/Caches",
    "Library/Containers",
    "Library/Group Containers",
    "Library/Keychains",
    "Library/Logs",
    "Library/Mobile Documents",
    "Library/CloudStorage",
    "Library/Preferences",
    "Library/Developer",
    "Library/Developer/Xcode",
    "Library/Developer/Xcode/Archives",
    "Library/Developer/Xcode/UserData",
    ".Trash",
];

pub fn belongs_to_user(path: &Path) -> bool {
    // SAFETY: geteuid has no preconditions.
    fs::symlink_metadata(path).is_ok_and(|meta| meta.uid() == unsafe { libc::geteuid() })
}

/// Removes `path` for good, and everything in it if it is a folder on the disk `dev`.
pub fn delete(path: &Path, dev: u64, snapshot:&Snapshot, progress: &Progress) -> io::Result<()> {
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(io::Error::other("It has no name"));
    };
    // Traverse every component relative to an already-open directory. Never
    // follow a symlink in an ancestor swapped in after the external check.
    let mut anchored=open_dir(None,OsStr::new("/"))?;
    for component in parent.components(){
        match component {
            std::path::Component::RootDir=>{},
            std::path::Component::Normal(name)=>anchored=open_dir(Some(anchored.as_raw_fd()),name)?,
            _=>return Err(io::Error::other("Non-canonical path")),
        }
    }
    let parent=anchored;
    remove_entry(&parent, &c_string(name)?, dev, snapshot, Path::new(""), progress, 0)
}

/// Removes the record of where a file in the Trash came from. On a Mac, Finder keeps those.
pub fn forget(env: &Env, path: &Path) {
    if cfg!(target_os = "macos") {
        return;
    }
    let mut info = path.file_name().unwrap_or_default().to_os_string();
    info.push(".trashinfo");
    let _ = fs::remove_file(env.trash.join("info").join(info));
}

/// The desktops here look for themselves.
pub fn show_trash() {}

pub fn move_to_trash(env: &Env, files: &[(PathBuf, u64)]) -> Vec<io::Result<()>> {
    files.iter().map(|(path, _)| move_one(env, path)).collect()
}

pub fn explain(error: io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "It is already gone".into(),
        io::ErrorKind::PermissionDenied => "Permission denied".into(),
        io::ErrorKind::Interrupted => "Stopped".into(),
        _ => match error.raw_os_error() {
            Some(libc::EXDEV) => "The Trash is on another disk".into(),
            Some(libc::EBUSY) => "Another program is using it".into(),
            Some(libc::EROFS) => "The disk is read-only".into(),
            _ => error.to_string(),
        },
    }
}

fn c_string(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(io::Error::other)
}

fn check_call(result: libc::c_int) -> io::Result<libc::c_int> {
    if result < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(result)
    }
}

fn open_dir(parent: Option<RawFd>, name: &OsStr) -> io::Result<OwnedFd> {
    let name = c_string(name)?;
    let flags = libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: `name` is NUL-terminated, and a non-negative result is a new descriptor we own.
    unsafe {
        let fd = check_call(libc::openat(
            parent.unwrap_or(libc::AT_FDCWD),
            name.as_ptr(),
            flags,
        ))?;
        Ok(OwnedFd::from_raw_fd(fd))
    }
}

fn stat_at(parent: &OwnedFd, name: &CStr) -> io::Result<libc::stat> {
    // SAFETY: `stat` is plain data, and the call fills it in or fails.
    unsafe {
        let mut stat = std::mem::zeroed();
        check_call(libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            &mut stat,
            libc::AT_SYMLINK_NOFOLLOW,
        ))?;
        Ok(stat)
    }
}

fn unlink(parent: &OwnedFd, name: &CStr, flags: libc::c_int) -> io::Result<()> {
    let attempt = || {
        // SAFETY: `name` is NUL-terminated and the descriptor is open.
        check_call(unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) }).map(drop)
    };
    attempt()
}

fn remove_entry(
    parent: &OwnedFd,
    name: &CStr,
    dev: u64,
    snapshot: &Snapshot,
    relative: &Path,
    progress: &Progress,
    depth: usize,
) -> io::Result<()> {
    if progress.cancel.load(Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let stat = stat_at(parent, name)?;
    let expected=snapshot.get(relative).ok_or_else(||io::Error::other("New entry appeared after approval"))?;
    let matches=|stat:&libc::stat,full:bool| {
        stat.st_dev as u64==expected.dev&&stat.st_ino as u64==expected.ino
        &&(stat.st_mode&libc::S_IFMT==libc::S_IFDIR)==expected.is_dir
        &&(stat.st_mode&libc::S_IFMT==libc::S_IFLNK)==expected.link
        &&(!full||(stat.st_mtime as i64==expected.modified&&stat.st_mtime_nsec as i64==expected.modified_sub
           &&stat.st_ctime as i64==expected.changed&&stat.st_ctime_nsec as i64==expected.changed_sub&&stat.st_size as u64==expected.length))
    };
    if !matches(&stat,true){return Err(io::Error::other("Entry changed since approval"));}
    if stat.st_mode & libc::S_IFMT != libc::S_IFDIR {
        if !matches(&stat_at(parent,name)?,true){return Err(io::Error::other("Entry changed while it was being removed"));}
        unlink(parent, name, 0)?;
        if stat.st_nlink <= 1 {
            progress
                .freed
                .fetch_add(stat.st_blocks as u64 * 512, Relaxed);
        }
        return Ok(());
    }
    if stat.st_dev as u64 != dev {
        return Err(io::Error::other("Another disk is mounted inside it"));
    }
    if depth > 256 {
        return Err(io::Error::other("Its folders are nested too deeply"));
    }
    let name_os = OsStr::from_bytes(name.to_bytes());
    let dir = open_dir(Some(parent.as_raw_fd()), name_os)?;
    // The folder we opened must be the one we looked at.
    // SAFETY: `stat` is plain data.
    unsafe {
        let mut opened: libc::stat = std::mem::zeroed();
        check_call(libc::fstat(dir.as_raw_fd(), &mut opened))?;
        if !matches(&opened,true) {
            return Err(io::Error::other("It was replaced while being removed"));
        }
    }
    let children=list(&dir)?;
    for child in &children {
        let child_relative=relative.join(OsStr::from_bytes(child.to_bytes()));
        if snapshot.get(&child_relative).is_none(){return Err(io::Error::other("New entry appeared after approval"));}
    }
    for child in children {
        let child_relative=relative.join(OsStr::from_bytes(child.to_bytes()));
        remove_entry(&dir, &child, dev, snapshot, &child_relative, progress, depth + 1)?;
    }
    // New contents are never followed; rmdir refuses a nonempty directory.
    if !matches(&stat_at(parent,name)?,false){return Err(io::Error::other("Directory changed while being removed"));}
    drop(dir);
    unlink(parent, name, libc::AT_REMOVEDIR)
}

fn list(dir: &OwnedFd) -> io::Result<Vec<CString>> {
    // SAFETY: `fdopendir` takes over the duplicate, and `closedir` releases it. Each entry is
    // copied before the next `readdir`.
    unsafe {
        let copy = check_call(libc::fcntl(dir.as_raw_fd(), libc::F_DUPFD_CLOEXEC, 0))?;
        let stream = libc::fdopendir(copy);
        if stream.is_null() {
            let error = io::Error::last_os_error();
            libc::close(copy);
            return Err(error);
        }
        let mut names = Vec::new();
        loop {
            #[cfg(target_os = "macos")]
            let entry = libc::readdir(stream);
            #[cfg(not(target_os = "macos"))]
            let entry = libc::readdir64(stream);
            if entry.is_null() {
                break;
            }
            let name = CStr::from_ptr((*entry).d_name.as_ptr());
            if name.to_bytes() != b"." && name.to_bytes() != b".." {
                names.push(name.to_owned());
            }
        }
        libc::closedir(stream);
        Ok(names)
    }
}

/// Hands the file to macOS, so Finder's "Put Back" works.
#[cfg(target_os = "macos")]
fn move_one(_env: &Env, path: &Path) -> io::Result<()> {
    use objc2_foundation::{NSFileManager, NSString, NSURL};
    let text = path
        .to_str()
        .ok_or_else(|| io::Error::other("Its name isn't readable text"))?;
    objc2::rc::autoreleasepool(|_| {
        let url = NSURL::fileURLWithPath(&NSString::from_str(text));
        NSFileManager::defaultManager()
            .trashItemAtURL_resultingItemURL_error(&url, None)
            .map_err(|error| io::Error::other(error.localizedDescription().to_string()))
    })
}

/// Follows the freedesktop.org Trash specification, so the file manager can restore the file.
#[cfg(not(target_os = "macos"))]
fn move_one(env: &Env, path: &Path) -> io::Result<()> {
    use std::{io::Write as _, os::unix::fs::OpenOptionsExt as _};
    let files = env.trash.join("files");
    let info = env.trash.join("info");
    fs::create_dir_all(&files)?;
    fs::create_dir_all(&info)?;
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::other("It has no name"))?;

    for attempt in 1..10_000 {
        let mut unique = name.to_os_string();
        if attempt > 1 {
            unique = Path::new(name).file_stem().unwrap_or(name).to_os_string();
            unique.push(format!(".{attempt}"));
            if let Some(extension) = Path::new(name).extension() {
                unique.push(".");
                unique.push(extension);
            }
        }
        let mut info_name = unique.clone();
        info_name.push(".trashinfo");
        let info_path = info.join(info_name);
        // Creating the info file claims the name.
        let mut file = match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&info_path)
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let moved = write!(
            file,
            "[Trash Info]\nPath={}\nDeletionDate={}\n",
            percent_encode(path),
            local_time()
        )
        .and_then(|()| rename_new(path, &files.join(&unique)));
        match moved {
            Ok(()) => return Ok(()),
            Err(error) => {
                let _ = fs::remove_file(&info_path);
                if error.kind() != io::ErrorKind::AlreadyExists {
                    return Err(error);
                }
            }
        }
    }
    Err(io::Error::other(
        "The Trash has too many files with this name",
    ))
}

/// Renames without ever replacing a file that is already there.
#[cfg(not(target_os = "macos"))]
fn rename_new(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (c_string(from.as_os_str())?, c_string(to.as_os_str())?);
    // SAFETY: both paths are NUL-terminated.
    check_call(unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    })
    .map(drop)
}

#[cfg(not(target_os = "macos"))]
fn percent_encode(path: &Path) -> String {
    let mut encoded = String::new();
    for &byte in path.as_os_str().as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' => {
                encoded.push(byte as char)
            }
            _ => encoded.push_str(&format!("%{byte:02X}")),
        }
    }
    encoded
}

#[cfg(not(target_os = "macos"))]
fn local_time() -> String {
    // SAFETY: `tm` is plain data and both pointers are valid for the call.
    let tm = unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut tm);
        tm
    };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        tm.tm_year + 1900,
        tm.tm_mon + 1,
        tm.tm_mday,
        tm.tm_hour,
        tm.tm_min,
        tm.tm_sec
    )
}
