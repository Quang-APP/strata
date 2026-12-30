//! The only file that removes anything.
//!
//! Every item is checked again right before it goes, against what is on disk now:
//!
//! 1. it is strictly inside the home folder, or the user's own Recycle Bin on Windows, and no
//!    part of the way there is a link;
//! 2. it isn't a folder that holds personal files, settings or keys, or one that contains such;
//! 3. it is the same file or folder the scan saw (disk, file number, and for files the time it
//!    was last changed);
//! 4. the user owns it, and it is on the home folder's filesystem;
//! 5. its layer allows it: caches are deleted, personal files only ever move to the Trash. The one
//!    exception is what someone picks by name in the map and then, asked twice, deletes for good.
//!
//! How a file is then removed without following a link is in `clean/unix.rs` and
//! `clean/windows.rs`.

#[cfg(unix)]
#[path = "clean/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "clean/windows.rs"]
mod platform;

use std::{
    collections::HashSet,
    ffi::OsStr,
    io,
    path::{Component, Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
};

use crate::{
    crew,
    scan::{Env, Fate, Item, Layer, TEMP_REST, build_marker, now, tracked_by_git},
    sys,
};
use platform::explain;

/// Never removed, and nothing that contains one of them is removed either.
const PROTECTED: &[&str] = &[
    "Desktop",
    "Documents",
    "Downloads",
    "Pictures",
    "Music",
    "Videos",
    "Public",
    "Templates",
    ".ssh",
    ".gnupg",
    ".pki",
    ".aws",
    ".kube",
    ".docker",
    ".config",
    ".cache",
    ".local",
    ".local/bin",
    ".local/share",
    ".local/state",
    ".local/share/keyrings",
    ".local/share/Trash",
    ".local/share/Trash/files",
    ".local/share/Trash/info",
    ".mozilla",
    ".var",
    ".var/app",
    "snap",
    ".cargo",
    ".cargo/bin",
    ".rustup",
    ".npm",
    ".nvm",
];

/// Nothing below a folder with one of these names is removed.
const SEALED: &[&str] = &[
    ".ssh",
    ".gnupg",
    ".git",
    "keyrings",
    "Keychains",
    ".password-store",
    // Where Windows keeps passwords and the keys to them.
    "Credentials",
    "Protect",
    "Vault",
];

#[derive(Default)]
pub struct Progress {
    pub freed: AtomicU64,
    /// Bytes that moved to the Trash. They free up once it is emptied.
    pub trashed: AtomicU64,
    pub items_done: AtomicU64,
    pub cancel: AtomicBool,
    pub finished: AtomicBool,
    pub skipped: Mutex<Vec<Skipped>>,
}

#[derive(Clone, Debug)]
pub struct Skipped {
    pub name: String,
    pub reason: String,
}

/// Removes `items` one after the other. An item that fails a check is skipped and reported.
/// Returns the paths that are gone.
pub fn run(env: &Env, items: &[Item], progress: &Progress) -> Vec<PathBuf> {
    remove_all(env, items, |item| item.layer.fate(), check, progress)
}

fn remove_all(
    env: &Env,
    items: &[Item],
    fate: impl Fn(&Item) -> Fate + Sync,
    check: impl Fn(&Env, &Item) -> Result<(), String> + Sync,
    progress: &Progress,
) -> Vec<PathBuf> {
    let gone = Mutex::new(HashSet::new());
    let ended = |item: &Item, result: Result<(), String>| {
        match result {
            Ok(()) => drop(gone.lock().unwrap().insert(item.path.clone())),
            Err(reason) => progress.skipped.lock().unwrap().push(Skipped {
                name: item.name.clone(),
                reason,
            }),
        }
        progress.items_done.fetch_add(1, Relaxed);
    };
    let to_trash = |item: &Item| item.parts.is_empty() && fate(item) == Fate::Trash;
    let mut rest = items;
    while let Some(item) = rest.first()
        && !progress.cancel.load(Relaxed)
    {
        if !to_trash(item) {
            let count = rest.iter().take_while(|item| !to_trash(item)).count();
            let (now, later) = rest.split_at(count);
            rest = later;
            together(now, &progress.cancel, |item| {
                let result = if item.parts.is_empty() {
                    check(env, item).and_then(|()| remove_as(env, item, fate(item), progress))
                } else {
                    remove_parts(env, item, progress)
                };
                ended(item, result);
            });
            continue;
        }
        let count = rest.iter().take(1).take_while(|item| to_trash(item)).count();
        let (now, later) = rest.split_at(count);
        rest = later;
        let mut ready = Vec::new();
        for item in now {
            match check(env, item) {
                Ok(()) => ready.push(item),
                Err(reason) => ended(item, Err(reason)),
            }
        }
        let files: Vec<_> = ready.iter().map(|item| (item.path.clone(), item.size)).collect();
        for (item, result) in ready.into_iter().zip(platform::move_to_trash(env, &files)) {
            if result.is_ok() {
                progress.trashed.fetch_add(item.size, Relaxed);
            }
            ended(item, result.map_err(explain));
        }
    }
    if items.iter().any(|item| item.layer == Layer::Trash) {
        platform::show_trash();
    }
    progress.finished.store(true, Relaxed);
    let gone = gone.into_inner().unwrap();
    items.iter().map(|item| &item.path).filter(|path| gone.contains(*path)).cloned().collect()
}

/// Goes through a list with a few threads, in order. Nearly all of the time goes into waiting for
/// the disk, one thing after the other.
fn together<T: Sync>(list: &[T], stop: &AtomicBool, each: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    let work = || {
        while let Some(one) = list.get(next.fetch_add(1, Relaxed)) {
            if stop.load(Relaxed) {
                return;
            }
            each(one);
        }
    };
    std::thread::scope(|scope| {
        for _ in 1..crew::hands().min(6).min(list.len()) {
            scope.spawn(|| {
                crew::step_back();
                work();
            });
        }
        work();
    });
}

/// Each part passes the same checks as an item of its own, and one more: nothing in it is new
/// or in use, so a program that is still running keeps all of its files.
fn remove_parts(env: &Env, item: &Item, progress: &Progress) -> Result<(), String> {
    if env.temp.as_ref() != Some(&item.path) {
        return Err("It is not the temp folder".into());
    }
    let kept = AtomicUsize::new(0);
    together(&item.parts, &progress.cancel, |part| {
        let alone = Item {
            path: part.path.clone(),
            modified: part.modified,
            dev: part.dev,
            ino: part.ino,
            is_dir: part.is_dir,
            parts: Vec::new(),
            snapshot: part.snapshot.clone(),
            layer: item.layer,
            name: String::new(),
            note: String::new(),
            size: 0,
            selected: true,
            command: None,
        };
        let ready = part.path.parent() == Some(&item.path) && is_at_rest(&part.path, 0);
        if !ready || remove(env, &alone, progress).is_err() {
            kept.fetch_add(1, Relaxed);
        }
    });
    if progress.cancel.load(Relaxed) {
        return Err("Stopped".into());
    }
    match kept.into_inner() {
        0 => Ok(()),
        1 => Err("1 thing in it is new or in use".into()),
        kept => Err(format!("{kept} things in it are new or in use")),
    }
}

fn is_at_rest(path: &Path, depth: usize) -> bool {
    let Ok(meta) = sys::identify_at_rest(path) else {
        return false;
    };
    if meta.used > now() - TEMP_REST && !(meta.is_dir && depth > 0) {
        return false;
    }
    !meta.is_dir
        || depth < 64
            && sys::read_dir(path).is_ok_and(|entries| {
                entries
                    .iter()
                    .filter(|entry| entry.is_dir || entry.is_file)
                    .all(|entry| is_at_rest(&path.join(&entry.name), depth + 1))
            })
}

/// Something that a person picked in the map, as it is now. An error says why it has to stay.
pub fn pick(env: &Env, path: &Path, size: u64) -> Result<Item, String> {
    let meta = sys::identify(path).map_err(explain)?;
    let item = Item {
        layer: Layer::Large,
        path: path.to_path_buf(),
        name: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        note: String::new(),
        size,
        modified: meta.modified,
        dev: meta.dev,
        ino: meta.ino,
        is_dir: meta.is_dir,
        selected: true,
        command: None,
        parts: Vec::new(),
        snapshot: crate::snapshot::Snapshot::capture(path,meta.dev).ok(),
    };
    check_pick(env, &item)?;
    Ok(item)
}

fn check_pick(env: &Env, item: &Item) -> Result<(), String> {
    if is_within(&item.path, &env.trash) {
        return Err(format!("It is in the {} already. Empty that on the Disk screen", crate::scan::BIN));
    }
    if platform::PROGRAMS.iter().any(|folder| is_within(&item.path, &env.home.join(folder))) {
        return Err("It belongs to an installed app. Uninstall that under Tools, Apps".into());
    }
    check(env, item)
}

/// Removes what was picked in the map: to the Trash, or for good. Returns the paths that are gone.
pub fn run_picks(env: &Env, items: &[Item], for_good: bool, progress: &Progress) -> Vec<PathBuf> {
    let fate = if for_good { Fate::Delete } else { Fate::Trash };
    remove_all(env, items, |_| fate, check_pick, progress)
}

fn remove(env: &Env, item: &Item, progress: &Progress) -> Result<(), String> {
    check(env, item)?;
    remove_as(env, item, item.layer.fate(), progress)
}

/// The caller has checked the item just now.
fn remove_as(env: &Env, item: &Item, fate: Fate, progress: &Progress) -> Result<(), String> {
    match fate {
        Fate::Locked => Err("Strata doesn't remove this".into()),
        Fate::Trash => {
            let files = [(item.path.clone(), item.size)];
            platform::move_to_trash(env, &files).into_iter().collect::<io::Result<()>>().map_err(explain)?;
            progress.trashed.fetch_add(item.size, Relaxed);
            Ok(())
        }
        Fate::Delete => {
            let snapshot=item.snapshot.as_ref().ok_or("Missing reviewed inventory")?;
            platform::delete(&item.path, item.dev, snapshot, progress).map_err(explain)?;
            if item.layer == Layer::Trash {
                platform::forget(env, &item.path);
            }
            Ok(())
        }
    }
}

/// Whether `path` is `folder` or inside it, by the rules this system has for names.
fn is_within(path: &Path, folder: &Path) -> bool {
    let mut parts = path.components();
    folder.components().all(|part| {
        parts
            .next()
            .is_some_and(|other| sys::same_name(part.as_os_str(), other.as_os_str()))
    })
}

/// The checks listed at the top of this file. An error says why the item stays.
pub fn check(env: &Env, item: &Item) -> Result<(), String> {
    let path = &item.path;
    let plain = path.is_absolute()
        && path.components().all(|part| {
            matches!(
                part,
                Component::Prefix(_) | Component::RootDir | Component::Normal(_)
            )
        });
    // On Windows the Recycle Bin sits at the top of the disk.
    let in_bin = cfg!(windows) && item.layer == Layer::Trash;
    let root = if in_bin { &env.trash } else { &env.home };
    if !plain || !is_within(path, root) || is_within(root, path) {
        return Err(if in_bin {
            "It is outside your Recycle Bin".into()
        } else {
            "It is outside your home folder".into()
        });
    }
    if path
        .iter()
        .skip(root.iter().count())
        .any(|part| SEALED.iter().any(|sealed| sys::same_name(part, OsStr::new(sealed))))
    {
        return Err("It is inside a protected folder".into());
    }
    let protected = PROTECTED
        .iter()
        .chain(platform::PROTECTED)
        .map(|protected| env.home.join(protected))
        .chain([env.cache.clone(), env.downloads.clone(), env.trash.clone()])
        .chain(env.temp.clone())
        .chain(env.cloud.iter().cloned());
    for protected in protected {
        if is_within(&protected, path) {
            return Err("It is a protected folder".into());
        }
    }
    if env.cloud.iter().any(|cloud| is_within(path, cloud)) {
        return Err("It is synced, so it would be removed from the cloud too".into());
    }

    let parent = path.parent().ok_or("It has no parent folder")?;
    let real = sys::real_path(parent).map_err(explain)?;
    if !is_within(&real, parent) || !is_within(parent, &real) {
        return Err("A folder on the way there is now a link".into());
    }
    let meta = sys::identify(path).map_err(explain)?;
    if (meta.dev, meta.ino) != (item.dev, item.ino) || meta.is_dir != item.is_dir {
        return Err("It was replaced after the scan".into());
    }
    if meta.modified != item.modified {
        return Err("It changed after the scan".into());
    }
    if !item.snapshot.as_ref().is_some_and(|s| s.verifies(path,item.dev)) { return Err("Contents changed or could not be verified after the scan; please refresh".into()); }
    let home = sys::identify(&env.home).map_err(explain)?;
    if meta.dev != home.dev {
        return Err("It is on another disk".into());
    }
    if !platform::belongs_to_user(path) {
        return Err("It belongs to another user".into());
    }

    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match item.layer {
        Layer::System => return Err("Only an administrator can remove it".into()),
        Layer::Trash
            if parent != env.trash_files() || (cfg!(windows) && !name.starts_with("$R")) =>
        {
            return Err(format!("It is no longer in the {}", crate::scan::BIN));
        }
        Layer::Builds => {
            if build_marker(path, &name, |file| parent.join(file).exists()).is_none() {
                return Err("The project file beside it is gone".into());
            }
            if tracked_by_git(path, &env.home) {
                return Err("Git tracks files inside it".into());
            }
        }
        _ => {}
    }
    Ok(())
}

/// Moves an app of this Mac to the Trash. The caller has checked that it is one.
#[cfg(target_os = "macos")]
pub(crate) fn trash_app(bundle: &Path) -> Result<(), String> {
    let env = Env::detect().ok_or("There is no home folder")?;
    platform::move_to_trash(&env, &[(bundle.to_path_buf(), 0)]).into_iter().collect::<io::Result<()>>().map_err(explain)
}
