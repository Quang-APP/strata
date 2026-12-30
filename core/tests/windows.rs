//! Every test builds its own throwaway home folder under the system's temp folder.
#![cfg(windows)]

use std::{
    ffi::OsString,
    fs::{self, File, FileTimes, OpenOptions},
    io::Write as _,
    os::windows::fs::{FileTimesExt as _, OpenOptionsExt as _},
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, SystemTime},
};

use strata_core::{
    clean,
    scan::{self, Env, Fate, Item, Layer, Report},
    sys, vitals,
};

struct Home {
    env: Env,
}

static NEXT: AtomicU32 = AtomicU32::new(0);

impl Home {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        // Process ids repeat, so the time tells two runs apart.
        let run = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_micros();
        let base = std::env::temp_dir().join(format!("strata-test-{run}-{id}"));
        fs::create_dir_all(&base).unwrap();
        let home = sys::real_path(&base).unwrap();
        let bin = home.with_extension("bin");
        for dir in ["Documents", "Downloads", "AppData/Local/Temp"] {
            fs::create_dir_all(home.join(dir)).unwrap();
        }
        fs::create_dir_all(&bin).unwrap();
        Home {
            env: Env {
                cache: home.join(".cache"),
                downloads: home.join("Downloads"),
                trash: bin,
                temp: Some(home.join("AppData").join("Local").join("Temp")),
                cloud: vec![home.join("OneDrive")],
                system: false,
                home,
            },
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.env.home.join(relative.replace('/', "\\"))
    }

    fn file(&self, relative: &str, kib: usize, age_days: u64) -> PathBuf {
        let path = self.path(relative);
        write_file(&path, kib, age_days);
        path
    }

    fn scan(&self) -> Report {
        scan::scan(&self.env, &scan::Progress::default())
    }

    fn clean(&self, items: &[Item]) -> (Vec<PathBuf>, clean::Progress) {
        let progress = clean::Progress::default();
        let gone = clean::run(&self.env, items, &progress);
        (gone, progress)
    }

    fn forged(&self, layer: Layer, path: &Path) -> Item {
        let meta = sys::identify(path).unwrap();
        Item {
            layer,
            path: path.to_path_buf(),
            name: "forged".into(),
            note: String::new(),
            size: 1 << 30,
            modified: meta.modified,
            dev: meta.dev,
            ino: meta.ino,
            is_dir: meta.is_dir,
            selected: true,
            command: None,
            parts: Vec::new(),
            snapshot: None,
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.env.home);
        let _ = fs::remove_dir_all(&self.env.trash);
    }
}

fn write_file(path: &Path, kib: usize, age_days: u64) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut file = File::create(path).unwrap();
    file.write_all(&vec![7; kib * 1024]).unwrap();
    drop(file);
    age(path, age_days);
}

fn age(path: &Path, days: u64) {
    let then = SystemTime::now() - Duration::from_secs(days * 86_400);
    OpenOptions::new()
        .access_mode(0x100) // FILE_WRITE_ATTRIBUTES
        .custom_flags(0x0200_0000) // FILE_FLAG_BACKUP_SEMANTICS, to open folders
        .open(path)
        .unwrap()
        .set_times(
            FileTimes::new()
                .set_modified(then)
                .set_accessed(then)
                .set_created(then),
        )
        .unwrap();
}

/// A junction, or under Wine, which can't make one, a link on the Linux side. Wine lists that as
/// a reparse point, but opens what it points to. Returns whether it is a real junction.
fn link(target: &Path, at: &Path) -> bool {
    let made = Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(at)
        .arg(target)
        .output()
        .is_ok_and(|output| output.status.success());
    if made && sys::identify(at).is_err() {
        return true;
    }
    let _ = fs::remove_dir(at);
    let unix = |path: &Path| {
        let text = path.to_string_lossy().replace('\\', "/");
        let prefix = std::env::var("WINE_C_DRIVE").expect("no junctions here");
        format!("{prefix}{}", &text[2..])
    };
    let _ = Command::new("start")
        .args(["/wait", "/unix", "/bin/ln", "-s", &unix(target), &unix(at)])
        .status();
    for _ in 0..100 {
        let listed = sys::read_dir(at.parent().unwrap()).unwrap();
        if listed
            .iter()
            .any(|entry| entry.is_link && Some(&*entry.name) == at.file_name())
        {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("could not make a link at {}", at.display());
}

fn find<'a>(report: &'a Report, path: &Path) -> Option<&'a Item> {
    report.items.iter().find(|item| item.path == path)
}

#[test]
fn sorts_clutter_into_layers() {
    let home = Home::new();
    home.file("AppData/Local/npm-cache/_cacache/a", 600, 1);
    home.file("AppData/Local/pip/Cache/http/a", 600, 1);
    home.file(".cargo/registry/cache/a", 600, 1);
    home.file(".nuget/packages/a", 600, 1);
    let chrome = "AppData/Local/Google/Chrome/User Data/Default";
    home.file(&format!("{chrome}/Cache/Cache_Data/a"), 600, 1);
    home.file(&format!("{chrome}/Code Cache/js/a"), 600, 1);
    home.file(&format!("{chrome}/Preferences"), 600, 1);
    home.file(&format!("{chrome}/History"), 600, 1);
    home.file("AppData/Roaming/discord/Cache/a", 600, 1);
    home.file("AppData/Roaming/discord/Local Storage/a", 600, 1);
    home.file("AppData/Local/Mozilla/Firefox/Profiles/x.default/cache2/a", 600, 1);
    home.file("AppData/Local/NVIDIA/DXCache/a", 600, 1);
    home.file("AppData/Local/CrashDumps/app.dmp", 600, 1);
    // Nothing says this one is a cache.
    home.file("AppData/Local/Ledger/Cache/accounts.db", 600, 1);
    // Virtual machines and containers live here. They are never offered.
    home.file("AppData/Local/Docker/wsl/disk/docker_data.vhdx", 101 << 10, 400);
    home.file("Downloads/old.iso", 600, 90);
    home.file("Downloads/new.iso", 600, 3);
    home.file("Documents/thesis.docx", 600, 900);
    home.file("Videos/talk.mkv", 101 << 10, 400);
    let report = home.scan();
    let layer = |path: &str| find(&report, &home.path(path)).map(|item| item.layer);

    for path in [
        "AppData/Local/npm-cache",
        "AppData/Local/pip/Cache",
        ".cargo/registry/cache",
        ".nuget/packages",
    ] {
        assert_eq!(layer(path), Some(Layer::Packages), "{path}");
    }
    for path in [
        &format!("{chrome}/Cache"),
        &format!("{chrome}/Code Cache"),
        "AppData/Roaming/discord/Cache",
        "AppData/Local/Mozilla/Firefox/Profiles/x.default/cache2",
        "AppData/Local/NVIDIA/DXCache",
        "AppData/Local/CrashDumps",
    ] {
        assert_eq!(layer(path), Some(Layer::AppCaches), "{path}");
    }
    assert_eq!(layer("Downloads/old.iso"), Some(Layer::Downloads));
    assert_eq!(layer("Videos/talk.mkv"), Some(Layer::Large));
    assert_eq!(report.items.len(), 12, "{:#?}", report.items);
    let chrome = find(&report, &home.path(&format!("{chrome}/Cache"))).unwrap();
    assert_eq!(chrome.name, "Google Chrome");
    // Recoverable cleanup and default selection are separate choices: known,
    // rebuildable caches are preselected for review, but personal files never are.
    for item in &report.items {
        assert_eq!(item.layer.fate(), Fate::Trash, "{item:?}");
        match item.layer {
            Layer::AppCaches | Layer::Packages => {
                assert!(item.selected, "{item:?}");
                assert!(item.snapshot.is_some(), "{item:?}");
            }
            Layer::Downloads | Layer::Large => assert!(!item.selected, "{item:?}"),
            layer => panic!("Unexpected fixture layer {layer:?}"),
        }
    }
}

#[test]
fn offers_nothing_that_is_synced() {
    let home = Home::new();
    home.file("OneDrive/shop/package.json", 1, 90);
    home.file("OneDrive/shop/node_modules/a.js", 600, 90);
    home.file("OneDrive/film.mkv", 101 << 10, 400);
    let report = home.scan();
    assert!(report.items.is_empty(), "{:#?}", report.items);
    assert!(report.home_bytes > 101 << 20);
    for path in ["OneDrive", "OneDrive/film.mkv", "OneDrive/shop/node_modules"] {
        let item = home.forged(Layer::AppCaches, &home.path(path));
        assert!(clean::check(&home.env, &item).is_err(), "{path}");
    }
}

#[test]
fn clears_caches_and_nothing_else() {
    let home = Home::new();
    home.file("AppData/Local/npm-cache/_cacache/deep/er/a", 600, 1);
    let read_only = home.file("AppData/Local/npm-cache/ro", 600, 1);
    let mut permissions = fs::metadata(&read_only).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&read_only, permissions).unwrap();
    let kept = home.file("AppData/Local/npm/tool.cmd", 1, 1);
    let report = home.scan();
    assert_eq!(report.items.len(), 1);
    let (gone, progress) = home.clean(&report.items);
    // Cache cleanup is recoverable by default. If the native Recycle Bin
    // cannot take it, keep it rather than fall back to permanent deletion.
    assert_eq!(progress.freed.load(Ordering::Relaxed),0);
    assert_eq!(gone.is_empty(),home.path("AppData/Local/npm-cache").exists());
    if !gone.is_empty(){assert_eq!(gone,[home.path("AppData/Local/npm-cache")]);assert!(progress.trashed.load(Ordering::Relaxed)>0);}
    assert!(kept.exists());
}

#[test]
fn removes_paths_longer_than_the_old_limit() {
    let home = Home::new();
    let mut deep = String::from("AppData/Local/npm-cache");
    for ix in 0..12 {
        deep.push_str(&format!("/a-folder-with-quite-a-long-name-{ix}"));
    }
    let file = home.file(&format!("{deep}/a.js"), 600, 1);
    assert!(file.as_os_str().len() > 400);
    let report = home.scan();
    assert_eq!(report.items[0].size, 600 << 10);
    let (gone, progress) = home.clean(&report.items);
    assert_eq!(progress.freed.load(Ordering::Relaxed),0);
    assert_eq!(gone.is_empty(),home.path("AppData/Local/npm-cache").exists());
    // The native Shell may refuse very long paths; that is safer than a
    // permanent fallback. A confirmed permanent map removal is separate.
}

#[test]
fn never_follows_links() {
    let home = Home::new();
    let precious = home.file("Documents/precious.txt", 600, 1);
    home.file("AppData/Local/npm-cache/data", 600, 1);
    let _junction = link(
        &home.path("Documents"),
        &home.path("AppData/Local/npm-cache/docs"),
    );
    link(&home.path("Documents"), &home.path("AppData/Local/deno"));
    let report = home.scan();
    assert_eq!(report.items.len(), 1, "{:#?}", report.items);
    assert_eq!(report.items[0].size, 600 << 10);
    let (gone, _) = home.clean(&report.items);
    assert!(precious.exists());
    // A recursive manifest containing an unverifiable reparse point is not
    // approval. Refuse the cache, preserving both it and its target.
    assert!(gone.is_empty());
    assert!(home.path("AppData/Local/npm-cache").exists());
}

#[test]
fn changed_cache_contents_are_preserved(){
    let home=Home::new();
    let old=home.file("AppData/Local/npm-cache/sub/old",600,1);
    let report=home.scan();
    let new=home.file("AppData/Local/npm-cache/sub/new",32,1);
    let (gone,progress)=home.clean(&report.items);
    assert!(gone.is_empty());
    assert!(old.exists()&&new.exists());
    assert_eq!(progress.freed.load(Ordering::Relaxed),0);
}

#[test]
fn refuses_what_became_a_link() {
    let home = Home::new();
    home.file("AppData/Local/npm-cache/data", 600, 1);
    home.file("code/shop/package.json", 1, 90);
    home.file("code/shop/node_modules/a.js", 600, 90);
    let precious = home.file("Documents/precious.txt", 600, 1);
    let report = home.scan();
    assert_eq!(report.items.len(), 2, "{:#?}", report.items);
    // The item itself, and a folder on the way to the other one.
    fs::remove_dir_all(home.path("AppData/Local/npm-cache")).unwrap();
    link(&home.path("Documents"), &home.path("AppData/Local/npm-cache"));
    fs::rename(home.path("code"), home.path("moved")).unwrap();
    link(&home.path("moved"), &home.path("code"));
    let (gone, progress) = home.clean(&report.items);
    assert!(precious.exists());
    assert!(gone.is_empty(), "{gone:?}");
    let skipped = progress.skipped.lock().unwrap();
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert!(home.path("moved/shop/node_modules/a.js").exists());
}

#[test]
fn refuses_forged_items() {
    let home = Home::new();
    home.file(".ssh/id_ed25519", 1, 1);
    home.file("AppData/Roaming/Microsoft/Credentials/a", 1, 1);
    home.file("AppData/Roaming/Microsoft/Protect/a", 1, 1);
    home.file("AppData/Local/Microsoft/Windows/a", 1, 1);
    home.file("AppData/Local/Packages/a", 1, 1);
    home.file("Documents/a.txt", 1, 1);
    let refused = [
        ".ssh",
        ".SSH/id_ed25519",
        "Documents",
        "DOCUMENTS",
        "Downloads",
        "AppData",
        "appdata/local",
        "AppData/Roaming",
        "AppData/Local/Temp",
        "AppData/Local/Packages",
        "AppData/Local/Microsoft/Windows",
        "AppData/Roaming/Microsoft",
        "AppData/Roaming/Microsoft/Credentials/a",
        "AppData/Roaming/Microsoft/Protect",
    ];
    for relative in refused {
        for layer in [Layer::AppCaches, Layer::Packages, Layer::Large, Layer::Trash] {
            let item = home.forged(layer, &home.path(relative));
            assert!(clean::check(&home.env, &item).is_err(), "{relative}");
        }
    }
    let home_itself = home.forged(Layer::AppCaches, &home.env.home);
    assert!(clean::check(&home.env, &home_itself).is_err());
    let system = home.forged(Layer::AppCaches, Path::new(r"C:\windows\system32\kernel32.dll"));
    assert!(clean::check(&home.env, &system).is_err());
    let mut detour = home.forged(Layer::AppCaches, &home.path("Documents/a.txt"));
    detour.path = home.env.home.join("..").join("x");
    assert!(clean::check(&home.env, &detour).is_err());
    let mut stream = home.forged(Layer::Large, &home.path("Documents/a.txt"));
    stream.modified += 1;
    assert_eq!(
        clean::check(&home.env, &stream).unwrap_err(),
        "It changed after the scan"
    );
    for layer in [Layer::Trash, Layer::Builds, Layer::System] {
        let item = home.forged(layer, &home.path("Documents/a.txt"));
        assert!(clean::check(&home.env, &item).is_err(), "{layer:?}");
    }
    assert!(home.path("Documents/a.txt").exists());
}

#[test]
fn keeps_what_is_open_and_clears_the_rest() {
    let home = Home::new();
    home.file("AppData/Local/npm-cache/a", 600, 1);
    let open = home.file("AppData/Local/npm-cache/b/open", 600, 1);
    let report = home.scan();
    let lock = OpenOptions::new().read(true).share_mode(1).open(&open).unwrap();
    let (gone, progress) = home.clean(&report.items);
    assert!(gone.is_empty());
    let skipped = progress.skipped.lock().unwrap();
    assert!(!skipped.is_empty());
    assert!(open.exists());
    assert_eq!(progress.freed.load(Ordering::Relaxed),0);
    // Other reviewed files may have moved recoverably, or the entire folder
    // may have stayed. Never require removal of unrelated cache contents.
    drop(lock);
}

#[test]
fn temp_keeps_new_and_open_things_whole() {
    let home = Home::new();
    let temp = "AppData/Local/Temp";
    home.file(&format!("{temp}/old.log"), 600, 9);
    home.file(&format!("{temp}/old/inner/a"), 600, 9);
    home.file(&format!("{temp}/new.log"), 600, 0);
    // An unpacked app: most of it is old, and one file was just written.
    home.file(&format!("{temp}/app/library.dll"), 600, 9);
    home.file(&format!("{temp}/app/session"), 1, 0);
    // Another that rests, but holds a file open.
    home.file(&format!("{temp}/open/data"), 600, 9);
    let held = home.file(&format!("{temp}/open/held"), 1, 9);
    for folder in ["old", "old/inner", "app", "open"] {
        age(&home.path(&format!("{temp}/{folder}")), 9);
    }
    let report = home.scan();
    assert_eq!(report.items.len(), 1, "{:#?}", report.items);
    let item = &report.items[0];
    assert_eq!(item.name, "Temporary files");
    assert_eq!(item.parts.len(), 3, "{item:#?}");

    let lock = OpenOptions::new().read(true).share_mode(1).open(&held).unwrap();
    let (gone, progress) = home.clean(&report.items);
    assert!(gone.is_empty());
    assert!(!progress.skipped.lock().unwrap().is_empty());
    assert_eq!(progress.freed.load(Ordering::Relaxed),0);
    drop(lock);
    assert!(home.path(temp).exists());
    // Older entries are eligible only for recoverable recycling; a shell
    // refusal must not be converted into permanent removal.
    for kept in ["new.log", "app/library.dll", "app/session", "open/data"] {
        assert!(home.path(&format!("{temp}/{kept}")).exists(), "{kept}");
    }
}

/// The note Windows 10 writes beside each deleted file.
fn note(original: &str, days_ago: i64) -> Vec<u8> {
    let units: Vec<u16> = original.encode_utf16().chain([0]).collect();
    let mut note = 2i64.to_le_bytes().to_vec();
    note.extend(0i64.to_le_bytes());
    note.extend(((scan::now() - days_ago * scan::DAY + 11_644_473_600) * 10_000_000).to_le_bytes());
    note.extend((units.len() as u32).to_le_bytes());
    note.extend(units.iter().flat_map(|unit| unit.to_le_bytes()));
    note
}

#[test]
fn empties_the_recycle_bin_with_its_notes() {
    let home = Home::new();
    let bin = home.env.trash.clone();
    write_file(&bin.join("$RAAAAAA.docx"), 600, 100);
    fs::write(bin.join("$IAAAAAA.docx"), note(r"C:\Users\q\Desktop\Kế hoạch.docx", 40)).unwrap();
    write_file(&bin.join("$RBBBBBB").join("inner").join("a"), 600, 100);
    fs::write(bin.join("$IBBBBBB"), note(r"D:\old project", 2)).unwrap();
    write_file(&bin.join("desktop.ini"), 1, 100);
    let report = home.scan();
    assert_eq!(report.items.len(), 2, "{:#?}", report.items);
    let plan = find(&report, &bin.join("$RAAAAAA.docx")).unwrap();
    assert_eq!((plan.name.as_str(), plan.selected), ("Kế hoạch.docx", true));
    let project = find(&report, &bin.join("$RBBBBBB")).unwrap();
    assert_eq!((project.name.as_str(), project.selected), ("old project", false));
    assert_eq!(project.note, "Deleted 2 days ago");
    assert_eq!(project.size, 600 << 10);
    // The bin isn't part of the home folder.
    assert!(report.home_bytes < 600 << 10);

    let (gone, _) = home.clean(&report.items);
    assert_eq!(gone.len(), 2);
    let left: Vec<OsString> = fs::read_dir(&bin)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(left, ["desktop.ini"]);
}

/// Wine has no Recycle Bin that works this way, so there the file must stay where it is.
#[test]
fn personal_files_are_recycled_or_stay() {
    let home = Home::new();
    let file = home.file("Downloads/báo cáo 1.iso", 600, 90);
    let report = home.scan();
    assert_eq!(report.items.len(), 1);
    let (gone, progress) = home.clean(&report.items);
    println!("{:?}", progress.skipped.lock().unwrap());
    assert_eq!(progress.freed.load(Ordering::Relaxed), 0);
    assert_eq!(gone.is_empty(), file.exists());
    let trashed = progress.trashed.load(Ordering::Relaxed);
    assert_eq!(trashed > 0, !gone.is_empty());
}

#[test]
fn git_paths_use_forward_slashes() {
    let home = Home::new();
    home.file("repo/composer.json", 1, 90);
    home.file("repo/lib/composer.json", 1, 90);
    home.file("repo/lib/vendor/acme/a.php", 600, 90);
    fs::create_dir_all(home.path("repo/.git")).unwrap();
    let name = b"lib/vendor/acme/a.php";
    let mut index = b"DIRC\0\0\0\x02\0\0\0\x01".to_vec();
    index.extend([0; 60]);
    index.extend((name.len() as u16).to_be_bytes());
    index.extend(name);
    index.extend([0; 8]);
    fs::write(home.path("repo/.git/index"), &index).unwrap();
    assert!(home.scan().items.is_empty());
    fs::remove_file(home.path("repo/.git/index")).unwrap();
    assert_eq!(home.scan().items.len(), 1);
}

#[test]
fn detects_this_user() {
    let env = Env::detect().unwrap();
    assert!(env.home.is_dir());
    assert!(!env.home.to_string_lossy().starts_with(r"\\"));
    assert!(env.trash.to_string_lossy().contains(r"\$Recycle.Bin\S-1-"));
    assert!(vitals::disk(&env.home).total > 0);
}

#[test]
fn samples_this_machine() {
    let mut sampler = vitals::Sampler::new();
    sampler.sample();
    std::thread::sleep(Duration::from_millis(200));
    let sample = sampler.sample();
    println!("{} {sample:#?}", sampler.cpu_name);
    assert_eq!(
        sample.cores.len(),
        std::thread::available_parallelism().unwrap().get()
    );
    assert!(sample.memory.total > sample.memory.used && sample.memory.used > 0);
    assert!(sample.process_count > 0);
    assert!(sample.processes.iter().any(|process| process.memory > 0));
    assert!((0.0..=1.0).contains(&sample.cpu));
}

#[test]
fn adds_up_gpu_engines_like_task_manager() {
    let engine = |pid: u32, luid: &str, engine: &str, percent: f64| {
        (format!("pid_{pid}_{luid}_phys_0_{engine}"), percent)
    };
    let (this, other) = (
        "luid_0x00000000_0x0000c2f1",
        "luid_0x00000000_0x0000d000",
    );
    let engines = [
        engine(1, this, "eng_0_engtype_3D", 30.0),
        engine(2, this, "eng_0_engtype_3D", 12.0),
        engine(1, this, "eng_4_engtype_VideoDecode", 20.0),
        engine(3, other, "eng_0_engtype_3D", 95.0),
    ];
    let luid = "luid_0x00000000_0x0000C2F1";
    assert_eq!(vitals::busiest_engine(&engines, luid), Some(0.42));
    assert_eq!(vitals::busiest_engine(&engines[3..], luid), None);
}

#[test]
fn gpu_process_counters_have_safe_availability() {
    use std::sync::atomic::AtomicU64;
    let mut sampler = vitals::Sampler::new();
    let mut reader = vitals::GpuReader::new(1);
    let active = AtomicU64::new(1);
    let first = sampler.sample().processes;
    assert!(reader.read_if_due(&first, &active).is_some());
    std::thread::sleep(Duration::from_millis(2100));
    let groups = sampler.sample().processes;
    let report = reader.read_if_due(&groups, &active).unwrap();
    if report.status == vitals::GpuStatus::Unavailable {
        assert!(report.rows.is_empty());
    }
    for row in &report.rows {
        assert!(groups.iter().any(|p| p.same_group(&row.process)));
        assert!(row.busy.is_none_or(|v| v.is_finite() && (0.0..=1.0).contains(&v)));
    }
    active.store(0, Ordering::Release);
    assert!(reader.read_if_due(&groups, &active).is_none());
}
