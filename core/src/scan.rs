//! Finds reclaimable space. Read-only: nothing in this file changes the disk.
//!
//! The walk stays inside the home folder, on one filesystem, and never follows a symlink.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering::Relaxed},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use crate::{
    crew::{self, Crew},
    sys::{self, Entry, Meta},
};

/// What the desktop calls the place deleted files wait in.
pub const BIN: &str = if cfg!(windows) { "Recycle Bin" } else { "Trash" };

pub const LAYER_COUNT: usize = 7;
pub const DAY: i64 = 86_400;
/// Files at least this big are listed one by one in the deepest layer.
const LARGE_FILE: u64 = 100 << 20;
/// Build folders and caches smaller than this aren't worth a row.
const MIN_ITEM: u64 = 256 << 10;
const OLD_DOWNLOAD_DAYS: i64 = 60;
const IDLE_PROJECT_DAYS: i64 = 30;
const OLD_TRASH_DAYS: i64 = 30;
/// Anything newer in the temp folder may belong to something still running.
pub const TEMP_REST: i64 = DAY;

/// Shallow layers come back by themselves. Deep layers are the user's own files.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[repr(usize)]
pub enum Layer {
    Trash,
    AppCaches,
    Packages,
    Builds,
    System,
    Downloads,
    Large,
}

impl Layer {
    pub const ALL: [Layer; LAYER_COUNT] = [
        Layer::Trash,
        Layer::AppCaches,
        Layer::Packages,
        Layer::Builds,
        Layer::System,
        Layer::Downloads,
        Layer::Large,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Layer::Trash => BIN,
            Layer::AppCaches => "App caches",
            Layer::Packages => "Package caches",
            Layer::Builds => "Build output",
            Layer::System => "System caches",
            Layer::Downloads => "Old downloads",
            Layer::Large => "Large files",
        }
    }

    /// What happens when it goes, in one sentence.
    pub fn about(self) -> &'static str {
        match self {
            Layer::Trash => {
                "Files you already threw away. Emptying them is permanent. \
                 Anything deleted over 30 days ago is ticked."
            }
            Layer::AppCaches => {
                "Copies apps keep to load faster. Selected caches move to the Trash; empty it to reclaim space. Each app rebuilds its own, so its next start may be \
                 slower. Close the apps that are open first."
            }
            Layer::Packages => {
                "Downloads kept by npm, Cargo, Composer, pip and friends. They move to the Trash. \
                 They are fetched again the next time a project needs them."
            }
            Layer::Builds => {
                "Folders a build or install command recreates. They move to the Trash. \
                 Projects you haven't touched for 30 days are ticked."
            }
            Layer::System => {
                "Owned by the system, so Strata only measures it. \
                 Copy a command to clear it from your terminal."
            }
            Layer::Downloads if cfg!(windows) => {
                "In your Downloads folder, with no sign of use for 60 days. Windows doesn't always \
                 note when a file is opened, so look before you tick. These go to the Recycle Bin."
            }
            Layer::Large if cfg!(windows) => {
                "Single files over 100 MB in your folders. \
                 These go to the Recycle Bin, so you can still get them back."
            }
            Layer::Downloads => {
                "In your Downloads folder and not opened for 60 days. \
                 These go to the Trash, so you can still get them back."
            }
            Layer::Large => {
                "Single files over 100 MB in your folders. \
                 These go to the Trash, so you can still get them back."
            }
        }
    }

    pub fn fate(self) -> Fate {
        match self {
            Layer::Trash => Fate::Delete,
            Layer::AppCaches | Layer::Packages | Layer::Builds => Fate::Trash,
            Layer::System => Fate::Locked,
            Layer::Downloads | Layer::Large => Fate::Trash,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Fate {
    /// Removed for good: it is a copy, or it is in the Trash already.
    Delete,
    /// Moved to the desktop's Trash or Recycle Bin.
    Trash,
    /// Strata never touches it.
    Locked,
}

#[derive(Clone, Debug)]
pub struct Item {
    pub layer: Layer,
    pub path: PathBuf,
    pub name: String,
    pub note: String,
    pub size: u64,
    pub modified: i64,
    pub dev: u64,
    pub ino: u64,
    pub is_dir: bool,
    pub selected: bool,
    /// Shell command to copy, for locked items.
    pub command: Option<String>,
    /// When not empty, only these go, and `path` itself stays. The temp folder works this way.
    pub parts: Vec<Part>,
    pub snapshot: Option<crate::snapshot::Snapshot>,
}

#[derive(Clone, Debug)]
pub struct Part {
    pub snapshot: Option<crate::snapshot::Snapshot>,
    pub path: PathBuf,
    pub modified: i64,
    pub dev: u64,
    pub ino: u64,
    pub is_dir: bool,
}

pub struct Folder {
    pub path: PathBuf,
    pub size: u64,
}

#[derive(Default)]
pub struct Report {
    pub items: Vec<Item>,
    /// What fills the home folder, biggest first.
    pub folders: Vec<Folder>,
    pub home_bytes: u64,
    pub unreadable: u64,
}

/// Live counters the window reads while the walk runs.
#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub layer_bytes: [AtomicU64; LAYER_COUNT],
    pub cancel: AtomicBool,
    /// Take it slowly: nobody waits for this one.
    pub unhurried: bool,
}

#[derive(Clone, Debug)]
pub struct Env {
    pub home: PathBuf,
    pub cache: PathBuf,
    pub downloads: PathBuf,
    /// The folder whose children, by any name, were deleted by the user.
    pub trash: PathBuf,
    /// Where programs leave files they forget about, if that is inside the home folder.
    pub temp: Option<PathBuf>,
    /// Folders synced with a cloud. Nothing in them is offered, since it would go there too.
    pub cloud: Vec<PathBuf>,
    pub system: bool,
}

impl Env {
    /// The folder that holds the deleted files themselves.
    pub fn trash_files(&self) -> PathBuf {
        if cfg!(any(windows, target_os = "macos")) {
            self.trash.clone()
        } else {
            self.trash.join("files")
        }
    }

    #[cfg(windows)]
    pub fn detect() -> Option<Env> {
        crate::places::detect()
    }

    #[cfg(target_os = "macos")]
    pub fn detect() -> Option<Env> {
        let home = fs::canonicalize(std::env::var_os("HOME")?).ok()?;
        if home == Path::new("/") {
            return None;
        }
        let library = home.join("Library");
        let mut cloud = vec![library.join("Mobile Documents"), library.join("CloudStorage")];
        // With "Desktop & Documents Folders" on in iCloud, both are synced where they are.
        let drive = library.join("Mobile Documents/com~apple~CloudDocs");
        for folder in ["Desktop", "Documents"] {
            if fs::symlink_metadata(drive.join(folder)).is_ok() {
                cloud.push(home.join(folder));
            }
        }
        Some(Env {
            cache: library.join("Caches"),
            downloads: home.join("Downloads"),
            trash: home.join(".Trash"),
            temp: None,
            cloud,
            system: true,
            home,
        })
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    pub fn detect() -> Option<Env> {
        let home = fs::canonicalize(std::env::var_os("HOME")?).ok()?;
        if home == Path::new("/") {
            return None;
        }
        let dir = |key: &str, default: &str| {
            std::env::var_os(key)
                .map(PathBuf::from)
                .and_then(|path| fs::canonicalize(path).ok())
                .filter(|path| path.starts_with(&home) && *path != home)
                .unwrap_or_else(|| home.join(default))
        };
        Some(Env {
            cache: dir("XDG_CACHE_HOME", ".cache"),
            trash: dir("XDG_DATA_HOME", ".local/share").join("Trash"),
            downloads: downloads_dir(&home),
            temp: None,
            cloud: Vec::new(),
            system: true,
            home,
        })
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn downloads_dir(home: &Path) -> PathBuf {
    let fallback = home.join("Downloads");
    let Ok(text) = fs::read_to_string(home.join(".config/user-dirs.dirs")) else {
        return fallback;
    };
    text.lines()
        .filter_map(|line| line.trim().strip_prefix("XDG_DOWNLOAD_DIR="))
        .map(|value| value.trim_matches('"'))
        .filter_map(|value| value.strip_prefix("$HOME/"))
        .map(|relative| home.join(relative.trim_end_matches('/')))
        .find(|path| path != home && path.is_dir())
        .unwrap_or(fallback)
}

pub fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs() as i64)
}

/// `(relative path, label, ticked by default)`
const PACKAGE_CACHES: &[(&str, &str, bool)] = &[
    (".npm/_cacache", "npm", true),
    (".npm/_npx", "npx", true),
    (".yarn/berry/cache", "Yarn Berry", true),
    (".local/share/pnpm/store", "pnpm store", true),
    (".bun/install/cache", "Bun", true),
    (".composer/cache", "Composer", true),
    (".cargo/registry/cache", "Cargo crates", true),
    (".cargo/registry/src", "Cargo sources", true),
    (".cargo/git/checkouts", "Cargo git checkouts", true),
    (".cargo/git/db", "Cargo git", true),
    ("go/pkg/mod", "Go modules", true),
    (".gradle/caches", "Gradle", true),
    (".gradle/wrapper/dists", "Gradle wrappers", true),
    (".m2/repository", "Maven", false),
    (".nuget/packages", "NuGet", true),
    (".pub-cache/hosted", "Dart pub", true),
    (".android/cache", "Android", true),
    (".ccache", "ccache", true),
    (".conda/pkgs", "Conda", true),
    ("miniconda3/pkgs", "Miniconda", false),
];

/// Children of the cache folder that belong to developer tools.
const CACHE_PACKAGES: &[(&str, &str, bool)] = &[
    ("yarn", "Yarn", true),
    ("pnpm", "pnpm", true),
    ("deno", "Deno", true),
    ("composer", "Composer", true),
    ("pip", "pip", true),
    ("uv", "uv", true),
    ("pypoetry", "Poetry and its environments", false),
    ("go-build", "Go build", true),
    ("node-gyp", "node-gyp", true),
    ("node", "Node", true),
    ("typescript", "TypeScript", true),
    ("electron", "Electron", true),
    ("electron-builder", "electron-builder", true),
    ("ms-playwright", "Playwright browsers", true),
    ("puppeteer", "Puppeteer browsers", true),
    ("Cypress", "Cypress", true),
    ("ccache", "ccache", true),
    ("sccache", "sccache", true),
    ("bazel", "Bazel", true),
    ("CocoaPods", "CocoaPods", true),
    ("org.swift.swiftpm", "Swift packages", true),
    ("Yarn", "Yarn", true),
    ("Mozilla.sccache", "sccache", true),
    ("Homebrew", "Homebrew", true),
    ("huggingface", "Hugging Face models", false),
    ("torch", "PyTorch models", false),
    ("whisper", "Whisper models", false),
];

/// Where the same tools keep their downloads on Windows.
const WINDOWS_PACKAGES: &[(&str, &str, bool)] = &[
    ("AppData/Local/npm-cache", "npm", true),
    ("AppData/Local/pnpm/store", "pnpm store", true),
    ("AppData/Local/pnpm-cache", "pnpm", true),
    ("AppData/Local/Yarn/Cache", "Yarn", true),
    ("AppData/Local/Yarn/Berry/cache", "Yarn Berry", true),
    ("AppData/Local/deno", "Deno", true),
    ("AppData/Local/Composer", "Composer", true),
    ("AppData/Local/pip/cache", "pip", true),
    ("AppData/Local/uv/cache", "uv", true),
    ("AppData/Local/pypoetry/Cache/cache", "Poetry", true),
    ("AppData/Local/pypoetry/Cache/artifacts", "Poetry packages", true),
    ("AppData/Local/go-build", "Go build", true),
    ("AppData/Local/node-gyp/Cache", "node-gyp", true),
    ("AppData/Local/Microsoft/TypeScript", "TypeScript", true),
    ("AppData/Local/electron/Cache", "Electron", true),
    ("AppData/Local/electron-builder/Cache", "electron-builder", true),
    ("AppData/Local/ms-playwright", "Playwright browsers", true),
    ("AppData/Local/Cypress/Cache", "Cypress", true),
    ("AppData/Local/ccache", "ccache", true),
    ("AppData/Local/Mozilla/sccache", "sccache", true),
    ("AppData/Local/NuGet/v3-cache", "NuGet web cache", true),
    ("AppData/Local/Pub/Cache/hosted", "Dart pub", true),
    ("AppData/Local/vcpkg/archives", "vcpkg", true),
    ("scoop/cache", "Scoop", true),
    ("anaconda3/pkgs", "Anaconda", false),
];

/// App caches on Windows that don't follow the pattern of the browsers.
const WINDOWS_APPS: &[(&str, &str, &str)] = &[
    ("AppData/Local/CrashDumps", "Crash dumps", "Left by apps that crashed"),
    (
        "AppData/Local/Microsoft/Windows/WER/ReportArchive",
        "Error reports",
        "Reports Windows already handled",
    ),
    ("AppData/Local/D3DSCache", "DirectX shaders", "Rebuilt by games and apps"),
    ("AppData/Local/NVIDIA/DXCache", "NVIDIA DirectX shaders", "Rebuilt by games and apps"),
    ("AppData/Local/NVIDIA/GLCache", "NVIDIA OpenGL shaders", "Rebuilt by games and apps"),
    (
        "AppData/LocalLow/NVIDIA/PerDriverVersion/DXCache",
        "NVIDIA DirectX shaders",
        "Rebuilt by games and apps",
    ),
    ("AppData/Local/AMD/DxCache", "AMD DirectX shaders", "Rebuilt by games and apps"),
    ("AppData/Local/AMD/DxcCache", "AMD DirectX 12 shaders", "Rebuilt by games and apps"),
    ("AppData/Local/AMD/VkCache", "AMD Vulkan shaders", "Rebuilt by games and apps"),
    ("AppData/LocalLow/Intel/ShaderCache", "Intel shaders", "Rebuilt by games and apps"),
    ("AppData/Local/Steam/htmlcache", "Steam web cache", "Rebuilt when you use it"),
    ("AppData/Local/Godot", "Godot", "Rebuilt when you use it"),
    ("AppData/Local/Unity/cache", "Unity packages", "Downloaded again when needed"),
    (
        "AppData/Local/UnrealEngine/Common/DerivedDataCache",
        "Unreal Engine",
        "Slow to build again",
    ),
    (
        "AppData/Local/Microsoft/vscode-cpptools",
        "C++ tools for VS Code",
        "Rebuilt when you use it",
    ),
];

/// Where the same tools keep their downloads on a Mac. Most are in `~/Library/Caches`.
const MAC_PACKAGES: &[(&str, &str, bool)] = &[
    ("Library/pnpm/store", "pnpm store", true),
    (".cocoapods/repos", "CocoaPods specs", true),
    ("Library/Developer/Xcode/DerivedData", "Xcode build data", true),
    ("Library/Developer/CoreSimulator/Caches", "Simulator caches", true),
    ("Library/Developer/Xcode/iOS DeviceSupport", "iOS device support", false),
    ("Library/Developer/Xcode/watchOS DeviceSupport", "watchOS device support", false),
    (".swiftpm/cache", "Swift packages", true),
    ("anaconda3/pkgs", "Anaconda", false),
];

/// Other apps' data, which macOS guards. Looking inside would only make it ask for permission.
const MAC_PRIVATE: &[&str] = &[
    "Library/Containers",
    "Library/Group Containers",
    "Library/Daemon Containers",
    "Library/Mail",
    "Library/Messages",
    "Library/Safari",
    "Library/Calendars",
    "Library/Reminders",
    "Library/HomeKit",
    "Library/Biome",
    "Library/Suggestions",
    "Library/Metadata",
    "Library/Mobile Documents",
    "Library/CloudStorage",
    "Library/Application Support/AddressBook",
    "Library/Application Support/MobileSync",
    "Library/Application Support/CallHistoryDB",
    "Library/Application Support/com.apple.TCC",
];

/// Kept although they sit in the cache folder: they hold live state, not copies.
const CACHE_KEEP: &[&str] = &["dconf", "doc", "ibus", "gnome-session", "strata"];

/// Cache folders that Chromium and Electron apps keep beside their settings.
const APP_CACHE_NAMES: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "DawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
    "GrShaderCache",
    "GraphiteDawnCache",
    "ShaderCache",
    "CachedData",
    "CachedExtensionVSIXs",
    "CacheStorage",
];

#[derive(Clone)]
struct Claim {
    layer: Layer,
    name: String,
    note: String,
    ticked: bool,
}

struct Owner {
    claim: Claim,
    path: PathBuf,
    dev: u64,
    ino: u64,
    is_dir: bool,
    modified: i64,
    /// One of many in the temp folder. They share a row.
    is_temp: bool,
    bytes: AtomicU64,
    /// Latest read or write of any file inside.
    last_used: AtomicI64,
}

#[derive(Clone, Default)]
struct Context {
    owner: Option<Arc<Owner>>,
    folder: Option<Arc<(PathBuf, AtomicU64)>>,
    hidden: bool,
    /// In a synced folder: count it, offer nothing.
    hands_off: bool,
    /// Not in the home folder.
    outside: bool,
}

struct Task {
    path: PathBuf,
    context: Context,
}

struct Walk<'a> {
    env: &'a Env,
    progress: &'a Progress,
    dev: u64,
    now: i64,
    known: HashMap<PathBuf, Claim>,
    trash_files: PathBuf,
    crew: Crew<Task>,
    owners: Mutex<Vec<Arc<Owner>>>,
    folders: Mutex<Vec<Arc<(PathBuf, AtomicU64)>>>,
    hard_links: Mutex<HashSet<u64>>,
    home_bytes: AtomicU64,
    unreadable: AtomicU64,
}

pub fn scan(env: &Env, progress: &Progress) -> Report {
    let Ok(home) = sys::identify(&env.home) else {
        return Report::default();
    };
    let mut known = HashMap::new();
    for (path, name, ticked) in PACKAGE_CACHES {
        known.insert(key(&env.home.join(path)), package_claim(name, *ticked));
    }
    for (path, name, ticked) in CACHE_PACKAGES {
        known.insert(key(&env.cache.join(path)), package_claim(name, *ticked));
    }
    let steam = env.home.join(".local/share/Steam");
    for (path, name) in [
        ("steamapps/shadercache", "Steam shaders"),
        ("appcache/httpcache", "Steam web cache"),
    ] {
        known.insert(steam.join(path), app_claim(name.into(), "Steam"));
    }
    known.insert(
        env.home.join(".thumbnails"),
        app_claim("Thumbnails".into(), "Old location"),
    );
    if cfg!(target_os = "macos") {
        for (path, name, ticked) in MAC_PACKAGES {
            known.insert(key(&env.home.join(path)), package_claim(name, *ticked));
        }
        known.insert(
            key(&env.home.join("Library/Logs/DiagnosticReports")),
            app_claim("Crash reports".into(), "Left by apps that crashed"),
        );
    }
    if cfg!(windows) {
        for (path, name, ticked) in WINDOWS_PACKAGES {
            known.insert(key(&env.home.join(path)), package_claim(name, *ticked));
        }
        for (path, name, note) in WINDOWS_APPS {
            let mut claim = app_claim(name.to_string(), note);
            claim.ticked = !note.starts_with("Slow");
            known.insert(key(&env.home.join(path)), claim);
        }
    }

    let walk = Walk {
        env,
        progress,
        dev: home.dev,
        now: now(),
        known,
        trash_files: env.trash_files(),
        crew: Crew::new(vec![Task { path: env.home.clone(), context: Context::default() }]),
        owners: Mutex::default(),
        folders: Mutex::default(),
        hard_links: Mutex::default(),
        home_bytes: AtomicU64::new(0),
        unreadable: AtomicU64::new(0),
    };

    let workers = if progress.unhurried { 2 } else { crew::hands() };
    walk.crew.expect();
    let system = std::thread::scope(|scope| {
        let system = env.system.then(|| {
            scope.spawn(|| {
                let items = crate::system_junk::collect(progress);
                let bytes = items.iter().map(|item| item.size).sum();
                progress.layer_bytes[Layer::System as usize].store(bytes, Relaxed);
                items
            })
        });
        scope.spawn(|| {
            crew::step_back();
            walk.crew.bring(walk.visit_bin());
        });
        for _ in 0..workers {
            // The walk recurses through the queue, not the stack.
            let _ = std::thread::Builder::new()
                .stack_size(256 << 10)
                .spawn_scoped(scope, || {
                    crew::step_back();
                    walk.crew.work(&progress.cancel, |task, found| walk.visit(task, found));
                });
        }
        system
            .and_then(|system| system.join().ok())
            .unwrap_or_default()
    });

    walk.finish(system)
}

fn package_claim(name: &str, ticked: bool) -> Claim {
    Claim {
        layer: Layer::Packages,
        name: name.to_string(),
        note: if ticked {
            "Downloaded again when needed".into()
        } else {
            "Slow to download again".into()
        },
        ticked,
    }
}

fn app_claim(name: String, note: &str) -> Claim {
    Claim {
        layer: Layer::AppCaches,
        name,
        note: note.to_string(),
        ticked: true,
    }
}

/// Windows and macOS don't tell upper and lower case apart, so neither may the lookup.
fn key(path: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from(path.to_string_lossy().to_lowercase())
    } else if cfg!(windows) {
        PathBuf::from(path.to_string_lossy().to_lowercase().replace('/', "\\"))
    } else {
        path.to_path_buf()
    }
}

impl Walk<'_> {
    fn visit(&self, task: Task, found: &mut Vec<Task>) {
        let Ok(entries) = sys::read_dir(&task.path) else {
            self.unreadable.fetch_add(1, Relaxed);
            return;
        };

        let mut bytes = 0;
        let mut last_used = 0;
        for entry in &entries {
            if entry.is_dir {
                self.visit_dir(&task, entry, &entries, found);
            } else if entry.is_file {
                let Some(meta) = entry.meta() else {
                    continue;
                };
                let size = self.size_on_disk(&meta, task.context.owner.is_some());
                bytes += size;
                last_used = last_used.max(meta.used);
                if task.context.owner.is_none() {
                    self.visit_file(&task, entry, &meta, size);
                }
            }
        }

        self.progress.files.fetch_add(entries.len() as u64, Relaxed);
        if !task.context.outside {
            self.home_bytes.fetch_add(bytes, Relaxed);
        }
        if let Some(folder) = &task.context.folder {
            folder.1.fetch_add(bytes, Relaxed);
        }
        if let Some(owner) = &task.context.owner {
            owner.bytes.fetch_add(bytes, Relaxed);
            owner.last_used.fetch_max(last_used, Relaxed);
            if owner.claim.layer != Layer::Downloads && !owner.is_temp {
                self.progress.layer_bytes[owner.claim.layer as usize].fetch_add(bytes, Relaxed);
            }
        }
    }

    /// Counts a file with several hard links once. Where the link count isn't known, that is
    /// checked for the sizeable files of package stores and build folders, which use links.
    fn size_on_disk(&self, meta: &Meta, owned: bool) -> u64 {
        let maybe_linked = match meta.links {
            0 => owned && meta.bytes >= 32 << 10,
            links => links > 1,
        };
        if maybe_linked && !self.hard_links.lock().unwrap().insert(meta.ino) {
            return 0;
        }
        meta.bytes
    }

    /// The Recycle Bin of Windows is outside the home folder and renames what it holds.
    fn visit_bin(&self) -> Vec<Task> {
        let mut folders = Vec::new();
        for deleted in sys::recycled(&self.env.trash) {
            if self.progress.cancel.load(Relaxed) {
                break;
            }
            let Ok(meta) = sys::identify(&deleted.path) else {
                continue;
            };
            let claim = self.trash_claim(&deleted.name, Some(deleted.deleted));
            let owner = self.own(claim, deleted.path.clone(), &meta);
            if meta.is_dir {
                folders.push(Task {
                    path: deleted.path,
                    context: Context {
                        owner: Some(owner),
                        outside: true,
                        ..Context::default()
                    },
                });
            } else {
                self.progress.layer_bytes[Layer::Trash as usize].fetch_add(meta.bytes, Relaxed);
                owner.bytes.store(meta.bytes, Relaxed);
            }
        }
        folders
    }

    fn visit_dir(&self, parent: &Task, entry: &Entry, siblings: &[Entry], found: &mut Vec<Task>) {
        let path = parent.path.join(&entry.name);
        let Some(meta) = entry.meta() else {
            return;
        };
        // 0 where the listing already leaves out what is mounted from elsewhere.
        if meta.dev != 0 && meta.dev != self.dev {
            return;
        }
        if cfg!(windows) && path == self.env.trash {
            return;
        }
        if cfg!(target_os = "macos")
            && path
                .strip_prefix(&self.env.home)
                .is_ok_and(|rest| MAC_PRIVATE.iter().any(|private| rest == Path::new(private)))
        {
            return;
        }
        // Even listing a photo library makes macOS ask whether the app may see the photos.
        if cfg!(target_os = "macos") && path.extension().is_some_and(|kind| kind == "photoslibrary")
        {
            return;
        }
        let mut context = parent.context.clone();
        if context.owner.is_none() {
            context.hidden |=
                entry.hidden || entry.name.as_encoded_bytes().first() == Some(&b'.')
                    || (cfg!(windows) && sys::same_name(&entry.name, OsStr::new("AppData")))
                    || (cfg!(target_os = "macos") && path == self.env.home.join("Library"));
            context.hands_off |= entry.cloud || self.env.cloud.contains(&path);
            if context.hands_off {
                // Nothing to look for.
            } else if let Some(claim) = self.claim_dir(parent, &path, &entry.name, siblings) {
                context.owner = self
                    .settled(&path, meta)
                    .map(|meta| self.own(claim, path.clone(), &meta));
            }
        }
        if self.is_folder_root(&parent.path) {
            let folder = Arc::new((path.clone(), AtomicU64::new(0)));
            self.folders.lock().unwrap().push(folder.clone());
            context.folder = Some(folder);
        }
        found.push(Task { path, context });
    }

    /// A listing may lack what the cleanup compares later, so ask about this one file.
    fn settled(&self, path: &Path, meta: Meta) -> Option<Meta> {
        if meta.dev != 0 {
            return Some(meta);
        }
        sys::identify(path).ok()
    }

    /// Folders are totalled one level below home, and deeper where apps keep their data.
    fn is_folder_root(&self, parent: &Path) -> bool {
        parent == self.env.home
            || parent
                .strip_prefix(&self.env.home)
                .is_ok_and(|rest| {
                    let deeper: &[&str] = if cfg!(windows) {
                        &["AppData", "AppData/Local", "AppData/Roaming"]
                    } else if cfg!(target_os = "macos") {
                        &["Library", "Library/Application Support"]
                    } else {
                        &[".local/share", ".config"]
                    };
                    deeper.iter().any(|folder| rest == Path::new(folder))
                })
    }

    fn visit_file(&self, parent: &Task, entry: &Entry, meta: &Meta, size: u64) {
        if parent.context.hands_off {
            return;
        }
        let path = parent.path.join(&entry.name);
        let name = entry.name.to_string_lossy().into_owned();
        let last_used = meta.used;
        let claim = if self.is_temp(&parent.path) {
            Some(app_claim(name, ""))
        } else if parent.path == self.trash_files {
            // Finder keeps its notes about the Trash in there too.
            if name == ".DS_Store" {
                return;
            }
            Some(self.trash_claim(&entry.name, None))
        } else if parent.path == self.env.cache {
            Some(app_claim(name, "Single file"))
        } else if parent.path == self.env.downloads
            && self.now - last_used > OLD_DOWNLOAD_DAYS * DAY
        {
            Some(Claim {
                layer: Layer::Downloads,
                name,
                note: String::new(),
                ticked: false,
            })
        } else if size >= LARGE_FILE && !parent.context.hidden {
            Some(Claim {
                layer: Layer::Large,
                name,
                note: display_path(&parent.path, &self.env.home),
                ticked: false,
            })
        } else {
            None
        };
        if let Some(claim) = claim
            && let Some(meta) = self.settled(&path, *meta)
        {
            let owner = self.own(claim, path, &meta);
            if !owner.is_temp {
                self.progress.layer_bytes[owner.claim.layer as usize].fetch_add(size, Relaxed);
            }
            owner.bytes.store(size, Relaxed);
            owner.last_used.store(last_used, Relaxed);
        }
    }

    fn is_temp(&self, folder: &Path) -> bool {
        self.env.temp.as_deref() == Some(folder)
    }

    fn own(&self, claim: Claim, path: PathBuf, meta: &Meta) -> Arc<Owner> {
        let is_temp = path.parent().is_some_and(|parent| self.is_temp(parent));
        let owner = Arc::new(Owner {
            claim,
            path,
            dev: meta.dev,
            ino: meta.ino,
            is_dir: meta.is_dir,
            modified: meta.modified,
            is_temp,
            bytes: AtomicU64::new(0),
            // An empty folder has no files to tell its age.
            last_used: AtomicI64::new(if is_temp { meta.used } else { 0 }),
        });
        self.owners.lock().unwrap().push(owner.clone());
        owner
    }

    fn claim_dir(
        &self,
        parent: &Task,
        path: &Path,
        name: &OsStr,
        siblings: &[Entry],
    ) -> Option<Claim> {
        if let Some(claim) = self.known.get(&*key(path)) {
            return Some(claim.clone());
        }
        let text = name.to_string_lossy();
        if self.is_temp(&parent.path) {
            return Some(app_claim(text.into_owned(), ""));
        }
        if parent.path == self.trash_files {
            return Some(self.trash_claim(name, None));
        }
        if parent.path == self.env.cache {
            // Parts of macOS keep their state in the caches folder, and guard it.
            let kept = CACHE_KEEP.contains(&&*text)
                || (cfg!(target_os = "macos")
                    && (text.starts_with("com.apple.") || text == "CloudKit" || text == "FamilyCircle"));
            return (!kept).then(|| {
                app_claim(
                    pretty_app(&text),
                    if text == "thumbnails" {
                        "Previews made by your file manager"
                    } else {
                        "Rebuilt when you use it"
                    },
                )
            });
        }
        if parent.path == self.env.downloads {
            return Some(Claim {
                layer: Layer::Downloads,
                name: text.into_owned(),
                note: String::new(),
                ticked: false,
            });
        }
        let inside_home = path.strip_prefix(&self.env.home).ok()?;
        let parts: Vec<_> = inside_home
            .iter()
            .map(|part| part.to_string_lossy())
            .collect();
        let parts: Vec<&str> = parts.iter().map(|part| &**part).collect();
        match parts.as_slice() {
            [".var", "app", app, "cache"] => {
                return Some(app_claim(pretty_app(app), "Flatpak app"));
            }
            ["snap", app, "common", ".cache"] => {
                return Some(app_claim(pretty_app(app), "Snap app"));
            }
            [".config", app, .., last]
                if parts.len() >= 3 && APP_CACHE_NAMES.contains(last) && *app != *last =>
            {
                return Some(app_claim(pretty_app(app), last));
            }
            ["Library", "Application Support", app, .., last]
                if parts.len() >= 4 && APP_CACHE_NAMES.contains(last) =>
            {
                let app = if *app == "Google" || *app == "Microsoft" { parts[3] } else { app };
                return Some(app_claim(pretty_app(app), last));
            }
            ["AppData", rest @ ..] if cfg!(windows) => return windows_cache(rest, siblings),
            _ => {}
        }
        if parent.context.hidden {
            return None;
        }
        self.claim_build(parent, path, &text, siblings)
    }

    /// A build folder counts only beside the file that recreates it, and only when git
    /// doesn't track anything inside.
    fn claim_build(
        &self,
        parent: &Task,
        path: &Path,
        name: &str,
        siblings: &[Entry],
    ) -> Option<Claim> {
        let command = build_marker(path, name, |marker| {
            siblings.iter().any(|entry| entry.name == marker)
        })?;
        if tracked_by_git(path, &self.env.home) {
            return None;
        }
        let touched = siblings
            .iter()
            .filter(|entry| entry.name != name)
            .filter_map(|entry| entry.meta())
            .map(|meta| meta.modified)
            .max()
            .unwrap_or(self.now);
        let idle = (self.now - touched) / DAY;
        let project = parent
            .path
            .file_name()
            .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
        Some(Claim {
            layer: Layer::Builds,
            name: format!("{project} / {name}"),
            note: if idle >= 1 {
                format!("{command}, idle {}", days(idle))
            } else {
                format!("{command}, active today")
            },
            ticked: idle >= IDLE_PROJECT_DAYS,
        })
    }

    fn trash_claim(&self, name: &OsStr, deleted: Option<i64>) -> Claim {
        let deleted = deleted.unwrap_or_else(|| {
            if cfg!(target_os = "macos") {
                return sys::placed(&self.trash_files.join(name)).unwrap_or(self.now);
            }
            let mut info = name.to_os_string();
            info.push(".trashinfo");
            sys::identify(&self.env.trash.join("info").join(info))
                .map_or(self.now, |meta| meta.modified)
        });
        let age = (self.now - deleted).max(0) / DAY;
        Claim {
            layer: Layer::Trash,
            name: name.to_string_lossy().into_owned(),
            note: if age == 0 {
                "Deleted today".into()
            } else {
                format!("Deleted {} ago", days(age))
            },
            ticked: age >= OLD_TRASH_DAYS,
        }
    }

    fn finish(self, system: Vec<Item>) -> Report {
        let (temp, owners): (Vec<_>, Vec<_>) = self
            .owners
            .into_inner()
            .unwrap()
            .into_iter()
            .partition(|owner| owner.is_temp);
        // One global metadata inventory budget per report, charging long path names. Large/uncertain
        // candidates remain visible but cannot be cleaned without a new review.
        let mut budget=250_000usize;
        let temp = temp_item(self.env, self.now, &temp, &mut budget);
        let mut items: Vec<Item> = owners
            .into_iter()
            .filter_map(|owner| {
                let size = owner.bytes.load(Relaxed);
                let layer = owner.claim.layer;
                let last_used = owner.last_used.load(Relaxed);
                let unused = (self.now - last_used) / DAY;
                if size < MIN_ITEM && layer != Layer::Trash {
                    return None;
                }
                let mut note = owner.claim.note.clone();
                match layer {
                    // A folder's age is only known once all of it has been seen.
                    Layer::Downloads if unused <= OLD_DOWNLOAD_DAYS => return None,
                    Layer::Downloads if cfg!(windows) => {
                        note = format!("No sign of use for {}", days(unused))
                    }
                    Layer::Downloads => note = format!("Not opened for {}", days(unused)),
                    _ => {}
                }
                Some(Item {
                    layer,
                    name: owner.claim.name.clone(),
                    note,
                    size,
                    modified: owner.modified,
                    dev: owner.dev,
                    ino: owner.ino,
                    is_dir: owner.is_dir,
                    selected: owner.claim.ticked,
                    command: None,
                    parts: Vec::new(),
                    snapshot: reviewed_snapshot(&owner.path,owner.dev,&mut budget),
                    path: owner.path.clone(),
                })
            })
            .chain(temp)
            .chain(system)
            .collect();
        for item in &mut items { if item.layer != Layer::System && ((item.parts.is_empty() && item.snapshot.is_none()) || item.parts.iter().any(|part|part.snapshot.is_none())) { item.selected=false;item.note.push_str(" · Cannot verify all contents; stays until a safe rescan"); } }
        items.sort_by(|a, b| b.size.cmp(&a.size).then_with(|| a.path.cmp(&b.path)));

        let mut totals = [0; LAYER_COUNT];
        for item in &items {
            totals[item.layer as usize] += item.size;
        }
        for (live, total) in self.progress.layer_bytes.iter().zip(totals) {
            live.store(total, Relaxed);
        }

        let mut folders: Vec<Folder> = self
            .folders
            .into_inner()
            .unwrap()
            .into_iter()
            .map(|folder| Folder {
                size: folder.1.load(Relaxed),
                path: folder.0.clone(),
            })
            .filter(|folder| folder.size > 0)
            .collect();
        folders.sort_by(|a, b| b.size.cmp(&a.size));
        folders.truncate(60);

        Report {
            items,
            folders,
            home_bytes: self.home_bytes.into_inner(),
            unreadable: self.unreadable.into_inner(),
        }
    }
}

fn reviewed_snapshot(path:&Path,dev:u64,budget:&mut usize)->Option<crate::snapshot::Snapshot>{
    if *budget==0{return None}
    match crate::snapshot::Snapshot::capture_limited(path,dev,*budget){
        Ok(snapshot)=>{*budget=budget.saturating_sub(snapshot.len());Some(snapshot)}
        Err(_)=>{*budget=budget.saturating_sub(150_000);None}
    }
}

/// One row for everything in the temp folder that has rested for a day.
fn temp_item(env: &Env, now: i64, owners: &[Arc<Owner>], budget:&mut usize) -> Option<Item> {
    let rested: Vec<_> = owners
        .iter()
        .filter(|owner| now - owner.last_used.load(Relaxed) > TEMP_REST)
        .collect();
    let size = rested
        .iter()
        .map(|owner| owner.bytes.load(Relaxed))
        .sum::<u64>();
    if size < MIN_ITEM {
        return None;
    }
    Some(Item {
        layer: Layer::AppCaches,
        path: env.temp.clone()?,
        name: "Temporary files".into(),
        note: format!("{} left for over a day", rested.len()),
        size,
        modified: 0,
        dev: 0,
        ino: 0,
        is_dir: true,
        selected: true,
        command: None,
        snapshot: None,
        parts: rested
            .iter()
            .map(|owner| Part {
                snapshot: reviewed_snapshot(&owner.path,owner.dev,budget),
                path: owner.path.clone(),
                modified: owner.modified,
                dev: owner.dev,
                ino: owner.ino,
                is_dir: owner.is_dir,
            })
            .collect(),
    })
}

/// Recognizes a cache by its place under `AppData`.
fn windows_cache(parts: &[&str], siblings: &[Entry]) -> Option<Claim> {
    let has = |names: &[&str]| {
        siblings
            .iter()
            .any(|entry| names.iter().any(|name| entry.name.eq_ignore_ascii_case(name)))
    };
    match parts {
        ["Local", "Mozilla" | "Thunderbird", .., "Profiles", _, "cache2" | "startupCache"] => {
            let app = parts[parts.len() - 4];
            Some(app_claim(pretty_app(app), "Web cache"))
        }
        ["Local", "JetBrains" | "Google", product, folder @ ("caches" | "index")]
            if parts[1] == "JetBrains" || product.starts_with("AndroidStudio") =>
        {
            Some(app_claim(product.to_string(), folder))
        }
        // `Cache` alone could be anything. Beside these it is a browser's, or an Electron app's.
        ["Local" | "Roaming", app, .., last]
            if parts.len() >= 3
                && APP_CACHE_NAMES.contains(last)
                && has(&[
                    "Code Cache",
                    "GPUCache",
                    "Local Storage",
                    "Preferences",
                    "Local State",
                    "Network",
                ]) =>
        {
            let name = match parts {
                [_, "Google", "Chrome", ..] => "Google Chrome".into(),
                [_, "Microsoft", "Edge", ..] => "Microsoft Edge".into(),
                [_, "Microsoft", product, ..] => pretty_app(product),
                [_, "BraveSoftware", ..] => "Brave".into(),
                // `MSTeams_8wekyb3d8bbwe`
                [_, "Packages", package, ..] => {
                    pretty_app(package.split('_').next().unwrap_or(package))
                }
                _ => pretty_app(app),
            };
            Some(app_claim(name, last))
        }
        _ => None,
    }
}

/// The command that recreates `path`, if `path` is a folder that a tool generates.
/// `beside` tells whether a file sits next to it.
pub fn build_marker(
    path: &Path,
    name: &str,
    beside: impl Fn(&str) -> bool,
) -> Option<&'static str> {
    let has = |file: &str| path.join(file).is_file();
    match name {
        "node_modules" if beside("package.json") => Some("npm install"),
        ".next" | ".nuxt" | ".svelte-kit" | ".turbo" | ".parcel-cache" | ".angular"
            if beside("package.json") =>
        {
            Some("npm run build")
        }
        "target" if beside("Cargo.toml") => Some("cargo build"),
        "target" if beside("pom.xml") => Some("mvn package"),
        "vendor" if beside("composer.json") => Some("composer install"),
        ".godot" if beside("project.godot") => Some("Reimported by Godot"),
        "build" if beside("build.gradle") || beside("build.gradle.kts") => Some("gradle build"),
        "build" | ".dart_tool" if beside("pubspec.yaml") => Some("flutter build"),
        "Library" if beside("Assets") && beside("ProjectSettings") => Some("Reimported by Unity"),
        ".venv" | "venv" if has("pyvenv.cfg") && has_requirements(&beside) => Some("pip install"),
        _ if (name == "build" || name.starts_with("cmake-build-"))
            && beside("CMakeLists.txt")
            && has("CMakeCache.txt") =>
        {
            Some("cmake --build")
        }
        _ => None,
    }
}

fn has_requirements(beside: &impl Fn(&str) -> bool) -> bool {
    ["requirements.txt", "pyproject.toml", "Pipfile"]
        .into_iter()
        .any(beside)
}

/// Whether the index of the enclosing repository names a file under `path`.
pub fn tracked_by_git(path: &Path, home: &Path) -> bool {
    let mut root = path.parent();
    while let Some(dir) = root.filter(|dir| dir.starts_with(home)) {
        if let Ok(mut file) = fs::File::open(dir.join(".git/index")) {
            let mut index = Vec::new();
            if file.read_to_end(&mut index).is_err() {
                return true;
            }
            let Ok(relative) = path.strip_prefix(dir) else {
                return true;
            };
            let mut needle = relative.as_os_str().as_encoded_bytes().to_vec();
            if cfg!(windows) {
                // Git writes forward slashes everywhere.
                for byte in &mut needle {
                    *byte = if *byte == b'\\' { b'/' } else { *byte };
                }
            }
            needle.push(b'/');
            return index_tracks(&index, &needle).unwrap_or(true);
        }
        root = dir.parent();
    }
    false
}

/// Walks the entries of a git index. `None` when the format isn't understood.
fn index_tracks(index: &[u8], prefix: &[u8]) -> Option<bool> {
    let word = |at: usize| Some(u32::from_be_bytes(index.get(at..at + 4)?.try_into().ok()?));
    if index.get(..4)? != b"DIRC" {
        return None;
    }
    let version = word(4)?;
    if version == 4 {
        // Version 4 shortens names against the entry before, so look for the last part alone.
        let last = prefix[..prefix.len() - 1]
            .rsplit(|&byte| byte == b'/')
            .next()?;
        let needle = [last, b"/"].concat();
        return Some(index.windows(needle.len()).any(|window| window == needle));
    }
    let mut at = 12;
    for _ in 0..word(8)? {
        let flags = u16::from_be_bytes(index.get(at + 60..at + 62)?.try_into().ok()?);
        let name_at = at + if flags & 0x4000 != 0 { 64 } else { 62 };
        let length = index.get(name_at..)?.iter().position(|&byte| byte == 0)?;
        let name = &index[name_at..name_at + length];
        let tracked = if cfg!(windows) {
            name.len() >= prefix.len() && name[..prefix.len()].eq_ignore_ascii_case(prefix)
        } else {
            name.starts_with(prefix)
        };
        if tracked {
            return Some(true);
        }
        // Entries are padded with 1 to 8 NULs up to a multiple of eight.
        at += (name_at - at + length + 8) & !7;
    }
    Some(false)
}

pub fn days(count: i64) -> String {
    match count {
        1 => "1 day".into(),
        0..60 => format!("{count} days"),
        60..730 => format!("{} months", count / 30),
        _ => format!("{} years", count / 365),
    }
}

/// `org.mozilla.firefox` reads as `Firefox`.
fn pretty_app(raw: &str) -> String {
    let known = match raw {
        "google-chrome" => "Google Chrome",
        "BraveSoftware" => "Brave",
        "thumbnails" => "Thumbnails",
        "mesa_shader_cache" | "mesa_shader_cache_db" => "Mesa shaders",
        "nvidia" => "NVIDIA shaders",
        "vscode-cpptools" => "C++ tools for VS Code",
        "Code" => "VS Code",
        "JetBrains" => "JetBrains",
        _ => "",
    };
    if !known.is_empty() {
        return known.into();
    }
    let mut segments: Vec<&str> = raw.split('.').collect();
    // `com.spotify.client` says more in the middle.
    while segments.len() >= 3
        && ["client", "app", "desktop", "mac", "macos", "ShipIt", "helper"]
            .iter()
            .any(|vague| segments[segments.len() - 1].eq_ignore_ascii_case(vague))
    {
        segments.pop();
    }
    let last = if segments.len() >= 3 || (segments.len() == 2 && raw.split('.').count() >= 3) {
        segments[segments.len() - 1]
    } else {
        raw
    };
    let mut chars = last.chars();
    match chars.next() {
        Some(first) if !last.contains(' ') => first.to_uppercase().chain(chars).collect(),
        _ => last.to_string(),
    }
}

pub fn display_path(path: &Path, home: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if rest.as_os_str().is_empty() => "~".into(),
        Ok(rest) if cfg!(windows) => rest.display().to_string(),
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => path.display().to_string(),
    }
}
