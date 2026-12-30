//! Finds files that are byte for byte the same, among the user's own files.
//!
//! Sizes first, then a fingerprint of both ends, then of the whole file. A fingerprint is only a
//! hint: before a copy goes to the Trash, it is compared byte by byte with one that stays.

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{self, Read as _, Seek as _, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
    },
};

use crate::{
    clean,
    scan::{Env, Item, Layer},
    sys,
};

/// Smaller files hardly matter, and are often the same on purpose.
const SMALLEST: u64 = 1 << 20;
const BLOCK: usize = 64 << 10;

/// Folders with one of these are projects or app data, where a second copy has a reason.
const PROJECTS: &[&str] = &[
    ".git",
    ".hg",
    ".svn",
    "Cargo.toml",
    "package.json",
    "composer.json",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "pubspec.yaml",
    "project.godot",
    "pyproject.toml",
    "pyvenv.cfg",
    "CMakeLists.txt",
];

/// Folders in the home folder that belong to apps.
const APP_FOLDERS: &[&str] = if cfg!(target_os = "macos") {
    &["Library", "Applications", "go"]
} else if cfg!(windows) {
    &["AppData", "go"]
} else {
    &["snap", "go"]
};

#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub read: AtomicU64,
    pub to_read: AtomicU64,
    pub cancel: AtomicBool,
}

#[derive(Clone, Debug)]
pub struct Copy {
    pub path: PathBuf,
    pub modified: i64,
    pub dev: u64,
    pub ino: u64,
    pub ticked: bool,
}

/// Files with the same content. At least one always stays.
#[derive(Clone, Debug)]
pub struct Group {
    pub size: u64,
    /// The one to keep comes first.
    pub copies: Vec<Copy>,
}

impl Group {
    pub fn ticked(&self) -> usize {
        self.copies.iter().filter(|copy| copy.ticked).count()
    }

    /// Ticks or unticks a copy. The last one that stays can't be ticked.
    pub fn flip(&mut self, ix: usize) -> bool {
        let last = self.ticked() + 1 == self.copies.len();
        let Some(copy) = self.copies.get_mut(ix) else {
            return false;
        };
        if !copy.ticked && last {
            return false;
        }
        copy.ticked = !copy.ticked;
        true
    }
}

struct Candidate {
    path: PathBuf,
    len: u64,
    modified: i64,
    dev: u64,
    ino: u64,
}

/// Biggest waste first.
pub fn find(env: &Env, progress: &Progress) -> Vec<Group> {
    let mut found = Vec::new();
    if let Ok(home) = sys::identify(&env.home) {
        walk(env, home.dev, progress, &mut found);
    }
    // Two names of one file aren't two copies.
    let mut seen = HashSet::new();
    let mut by_size: HashMap<u64, Vec<Candidate>> = HashMap::new();
    for file in found {
        if seen.insert((file.dev, file.ino)) {
            by_size.entry(file.len).or_default().push(file);
        }
    }
    let same: Vec<Vec<Candidate>> = by_size.into_values().filter(|group| group.len() > 1).collect();
    let same = split(same, progress, |file| ends(&file.path, file.len));
    let long: u64 = same.iter().flatten().map(|file| file.len).sum();
    progress.to_read.store(long, Relaxed);
    let same = split(same, progress, |file| whole(&file.path, progress));

    let mut groups: Vec<Group> = same
        .into_iter()
        .map(|files| {
            let size = files[0].len;
            let mut files = files;
            files.sort_by_cached_key(|file| {
                let name = file.path.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
                (
                    looks_like_a_copy(&name),
                    file.path.starts_with(&env.downloads),
                    file.modified,
                    file.path.as_os_str().len(),
                )
            });
            let copies = files
                .into_iter()
                .map(|file| Copy {
                    path: file.path,
                    modified: file.modified,
                    dev: file.dev,
                    ino: file.ino,
                    ticked: false,
                })
                .collect();
            Group { size, copies }
        })
        .collect();
    groups.sort_by_key(|group| std::cmp::Reverse(group.size * (group.copies.len() as u64 - 1)));
    groups
}

/// `report (1).pdf`, `report - Copy.pdf`, `report copy.pdf`
fn looks_like_a_copy(name: &str) -> bool {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let numbered = stem
        .strip_suffix(')')
        .and_then(|stem| stem.rsplit_once('('))
        .is_some_and(|(_, number)| !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()));
    numbered || stem.ends_with(" copy") || stem.ends_with("- copy") || stem.ends_with("(copy)")
}

fn walk(env: &Env, dev: u64, progress: &Progress, found: &mut Vec<Candidate>) {
    let trash = env.trash_files();
    let mut folders = vec![env.home.clone()];
    while let Some(folder) = folders.pop() {
        if progress.cancel.load(Relaxed) {
            return;
        }
        let Ok(entries) = sys::read_dir(&folder) else {
            continue;
        };
        let at_home = folder == env.home;
        if !at_home && entries.iter().any(|entry| PROJECTS.iter().any(|name| entry.name == *name)) {
            continue;
        }
        for entry in entries {
            let hidden = entry.hidden || entry.cloud || entry.name.as_encoded_bytes().starts_with(b".");
            let theirs = at_home && APP_FOLDERS.iter().any(|name| entry.name == *name);
            if hidden || theirs || entry.name == "node_modules" {
                continue;
            }
            let path = folder.join(&entry.name);
            if env.cloud.contains(&path) || path == trash {
                continue;
            }
            if entry.is_dir {
                if entry.meta().is_some_and(|meta| on_disk(meta.dev, dev)) {
                    folders.push(path);
                }
            } else if entry.is_file {
                progress.files.fetch_add(1, Relaxed);
                if let Some(meta) = entry.meta()
                    && meta.len >= SMALLEST
                    && on_disk(meta.dev, dev)
                {
                    found.push(Candidate {
                        path,
                        len: meta.len,
                        modified: meta.modified,
                        dev,
                        ino: meta.ino,
                    });
                }
            }
        }
    }
}

/// Windows says 0 in a listing, which never leaves the disk.
fn on_disk(listed: u64, dev: u64) -> bool {
    listed == 0 || listed == dev
}

/// Splits groups by a fingerprint of each file, on a few threads. Single files drop out.
fn split(
    groups: Vec<Vec<Candidate>>,
    progress: &Progress,
    print: impl Fn(&Candidate) -> io::Result<u128> + Sync,
) -> Vec<Vec<Candidate>> {
    let next = AtomicUsize::new(0);
    let groups: Vec<Mutex<Vec<Candidate>>> = groups.into_iter().map(Mutex::new).collect();
    let done = Mutex::new(Vec::new());
    // More readers than this slow a disk down.
    let workers = std::thread::available_parallelism().map_or(2, |count| count.get()).clamp(1, 4);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(group) = groups.get(next.fetch_add(1, Relaxed)) {
                    let mut parts: HashMap<u128, Vec<Candidate>> = HashMap::new();
                    for file in std::mem::take(&mut *group.lock().unwrap()) {
                        if progress.cancel.load(Relaxed) {
                            return;
                        }
                        // One that can't be read, or changed meanwhile, is left out.
                        if let Ok(print) = print(&file) {
                            parts.entry(print).or_default().push(file);
                        }
                    }
                    let mut done = done.lock().unwrap();
                    done.extend(parts.into_values().filter(|part| part.len() > 1));
                }
            });
        }
    });
    if progress.cancel.load(Relaxed) {
        return Vec::new();
    }
    done.into_inner().unwrap()
}

/// A quick 128-bit fingerprint, made of two lanes that multiply and fold.
struct Print {
    lanes: [u64; 2],
    len: u64,
}

const ODD: [u64; 3] = [0x9e37_79b9_7f4a_7c15, 0xc2b2_ae3d_27d4_eb4f, 0x1656_67b1_9e37_79f9];

fn fold(a: u64, b: u64) -> u64 {
    let wide = u128::from(a) * u128::from(b);
    wide as u64 ^ (wide >> 64) as u64
}

impl Print {
    fn new() -> Self {
        Print { lanes: [ODD[0], ODD[1]], len: 0 }
    }

    /// Every call but the last must bring a multiple of 16 bytes.
    fn add(&mut self, bytes: &[u8]) {
        self.len += bytes.len() as u64;
        for chunk in bytes.chunks(16) {
            let mut block = [0; 16];
            block[..chunk.len()].copy_from_slice(chunk);
            let block = u128::from_le_bytes(block);
            let (low, high) = (block as u64, (block >> 64) as u64);
            self.lanes[0] = fold(self.lanes[0] ^ low, ODD[1] ^ high).wrapping_add(ODD[2]);
            self.lanes[1] = fold(self.lanes[1].rotate_left(23) ^ high, ODD[0] ^ low) ^ low;
        }
    }

    fn finish(self) -> u128 {
        let a = fold(self.lanes[0] ^ self.len, ODD[2]);
        let b = fold(self.lanes[1] ^ ODD[2], ODD[0] ^ self.len);
        u128::from(a) << 64 | u128::from(b ^ a.rotate_left(31))
    }
}

fn fill(file: &mut File, buffer: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match file.read(&mut buffer[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(filled)
}

fn ends(path: &Path, len: u64) -> io::Result<u128> {
    let mut file = File::open(path)?;
    let mut buffer = vec![0; BLOCK];
    let mut print = Print::new();
    let read = fill(&mut file, &mut buffer)?;
    print.add(&buffer[..read]);
    file.seek(SeekFrom::Start(len.saturating_sub(BLOCK as u64)))?;
    let read = fill(&mut file, &mut buffer)?;
    print.add(&buffer[..read]);
    Ok(print.finish())
}

fn whole(path: &Path, progress: &Progress) -> io::Result<u128> {
    let mut file = File::open(path)?;
    let mut buffer = vec![0; BLOCK * 4];
    let mut print = Print::new();
    loop {
        let read = fill(&mut file, &mut buffer)?;
        if progress.cancel.load(Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        print.add(&buffer[..read]);
        progress.read.fetch_add(read as u64, Relaxed);
        if read < buffer.len() {
            return Ok(print.finish());
        }
    }
}

/// Whether two files hold the same bytes right now.
pub fn same_content(a: &Path, b: &Path, cancel: &AtomicBool) -> io::Result<bool> {
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut left, mut right) = (vec![0; BLOCK * 2], vec![0; BLOCK * 2]);
    loop {
        if cancel.load(Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let (read_a, read_b) = (fill(&mut a, &mut left)?, fill(&mut b, &mut right)?);
        if left[..read_a] != right[..read_b] {
            return Ok(false);
        }
        if read_a < left.len() {
            return Ok(true);
        }
    }
}

fn item(copy: &Copy, size: u64) -> Item {
    Item {
        // Personal files: moved to the Trash, never deleted.
        layer: Layer::Large,
        path: copy.path.clone(),
        name: copy.path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
        note: String::new(),
        size,
        modified: copy.modified,
        dev: copy.dev,
        ino: copy.ino,
        is_dir: false,
        selected: true,
        command: None,
        parts: Vec::new(),
        snapshot: crate::snapshot::Snapshot::capture(&copy.path,copy.dev).ok(),
    }
}

/// Moves the ticked copies to the Trash. Each goes only if one that stays has the same bytes, and
/// passes the checks of every other cleanup. Returns the paths that are gone.
pub fn remove(env: &Env, groups: &[Group], progress: &clean::Progress) -> Vec<PathBuf> {
    let mut gone = Vec::new();
    for group in groups {
        let mut staying = group.copies.iter().filter(|copy| !copy.ticked);
        // The one that stays has to be a real file still, and not another name for the copy.
        let stays = staying.find(|copy| {
            sys::identify(&copy.path).is_ok_and(|meta| {
                !meta.is_dir && (meta.dev, meta.ino) == (copy.dev, copy.ino) && meta.len == group.size
            })
        });
        for copy in group.copies.iter().filter(|copy| copy.ticked) {
            if progress.cancel.load(Relaxed) {
                progress.finished.store(true,Relaxed);
                return gone;
            }
            let item = item(copy, group.size);
            let same = stays.is_some_and(|stays| {
                (stays.dev, stays.ino) != (copy.dev, copy.ino)
                    && same_content(&stays.path, &copy.path, &progress.cancel).unwrap_or(false)
            });
            if same {
                gone.extend(clean::run(env, &[item], progress));
                progress.finished.store(false,Relaxed);
            } else {
                progress.items_done.fetch_add(1, Relaxed);
                progress.skipped.lock().unwrap().push(clean::Skipped {
                    name: item.name,
                    reason: "The file it was a copy of is gone or changed".into(),
                });
            }
        }
    }
    progress.finished.store(true,Relaxed);
    gone
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprints_tell_files_apart() {
        let print = |bytes: &[u8]| {
            let mut print = Print::new();
            print.add(bytes);
            print.finish()
        };
        let base = vec![7u8; 4096];
        let mut seen = HashSet::from([print(&base)]);
        for ix in 0..4096 {
            let mut other = base.clone();
            other[ix] ^= 1;
            assert!(seen.insert(print(&other)), "byte {ix}");
        }
        // Zeros at the end count too.
        assert!(seen.insert(print(&base[..4095])));
        assert_ne!(print(&[0; 16]), print(&[0; 17]));
    }

    #[test]
    fn knows_the_names_of_copies() {
        for name in ["report (1).pdf", "a copy.txt", "photo - copy.png", "x (copy).zip", "b (23)"] {
            assert!(looks_like_a_copy(name), "{name}");
        }
        for name in ["report.pdf", "copyright.pdf", "song (live).mp3", "f().txt"] {
            assert!(!looks_like_a_copy(name), "{name}");
        }
    }

    #[test]
    fn one_copy_always_stays() {
        let copy = Copy { path: "/a".into(), modified: 0, dev: 1, ino: 1, ticked: false };
        let mut group = Group { size: 1, copies: vec![copy.clone(), copy.clone(), copy] };
        assert!(group.flip(0) && group.flip(2));
        assert!(!group.flip(1));
        assert!(group.flip(0) && group.flip(1));
    }
}
