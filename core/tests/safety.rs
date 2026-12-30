//! Every test builds its own throwaway home folder under the system's temp folder.
#![cfg(unix)]

use std::{
    fs::{self, File, FileTimes},
    io::Write as _,
    os::unix::fs::{MetadataExt as _, PermissionsExt as _, symlink},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU32, Ordering},
    time::{Duration, SystemTime},
};

use strata_core::{
    clean,
    scan::{self, Env, Fate, Item, Layer, Report},
};

struct Home {
    env: Env,
}

static NEXT: AtomicU32 = AtomicU32::new(0);

impl Home {
    fn new() -> Self {
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let base = std::env::temp_dir().join(format!("strata-test-{}-{id}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let home = fs::canonicalize(&base).unwrap();
        for dir in [
            "Documents",
            "Downloads",
            ".cache",
            ".local/share/Trash/files",
        ] {
            fs::create_dir_all(home.join(dir)).unwrap();
        }
        fs::create_dir_all(home.join(".local/share/Trash/info")).unwrap();
        Home {
            env: Env {
                cache: home.join(".cache"),
                downloads: home.join("Downloads"),
                trash: home.join(".local/share/Trash"),
                temp: None,
                cloud: Vec::new(),
                system: false,
                home,
            },
        }
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.env.home.join(relative)
    }

    fn file(&self, relative: &str, kib: usize, age_days: u64) -> PathBuf {
        let path = self.path(relative);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = File::create(&path).unwrap();
        file.write_all(&vec![7; kib * 1024]).unwrap();
        file.sync_all().unwrap();
        age(&path, age_days);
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

    /// An item the scan would never produce, to test that the cleanup refuses it by itself.
    fn forged(&self, layer: Layer, path: &Path) -> Item {
        let meta = fs::symlink_metadata(path).unwrap();
        Item {
            layer,
            path: path.to_path_buf(),
            name: "forged".into(),
            note: String::new(),
            size: 1 << 30,
            modified: meta.mtime(),
            dev: meta.dev(),
            ino: meta.ino(),
            is_dir: meta.is_dir(),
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
    }
}

fn age(path: &Path, days: u64) {
    let then = SystemTime::now() - Duration::from_secs(days * 86_400);
    File::open(path)
        .unwrap()
        .set_times(FileTimes::new().set_modified(then).set_accessed(then))
        .unwrap();
}

fn find<'a>(report: &'a Report, path: &Path) -> Option<&'a Item> {
    report.items.iter().find(|item| item.path == path)
}

#[test]
fn sorts_clutter_into_layers() {
    let home = Home::new();
    home.file(".cache/thumbnails/large/a.png", 600, 1);
    home.file(".cache/pip/http/a", 600, 1);
    home.file(".npm/_cacache/content/a", 600, 1);
    home.file(".config/Slack/Code Cache/js/a", 600, 1);
    home.file(".config/Slack/settings.json", 600, 1);
    home.file("Downloads/old.iso", 600, 90);
    home.file("Downloads/new.iso", 600, 3);
    home.file("Downloads/old-folder/x.bin", 600, 200);
    home.file("Downloads/mixed-folder/old.bin", 600, 200);
    home.file("Downloads/mixed-folder/new.bin", 600, 2);
    home.file("Documents/thesis.odt", 600, 900);
    let report = home.scan();
    let layer = |path: &str| find(&report, &home.path(path)).map(|item| item.layer);

    assert_eq!(layer(".cache/thumbnails"), Some(Layer::AppCaches));
    assert_eq!(layer(".cache/pip"), Some(Layer::Packages));
    assert_eq!(layer(".npm/_cacache"), Some(Layer::Packages));
    assert_eq!(layer(".config/Slack/Code Cache"), Some(Layer::AppCaches));
    assert_eq!(layer("Downloads/old.iso"), Some(Layer::Downloads));
    assert_eq!(layer("Downloads/old-folder"), Some(Layer::Downloads));
    assert_eq!(layer("Downloads/new.iso"), None);
    assert_eq!(layer("Downloads/mixed-folder"), None);
    assert_eq!(report.items.len(), 6);
    assert!(report.home_bytes >= 11 * 600 * 1024);
}

#[test]
fn never_ticks_personal_files() {
    let home = Home::new();
    home.file("Downloads/old.iso", 600, 400);
    home.file("Videos/talk.mkv", 101 * 1024, 400);
    let report = home.scan();
    assert_eq!(report.items.len(), 2);
    for item in &report.items {
        assert!(!item.selected, "{item:?}");
        assert_eq!(item.layer.fate(), Fate::Trash);
    }
}

#[test]
fn build_folders_need_their_project_file() {
    let home = Home::new();
    home.file("code/shop/package.json", 1, 90);
    home.file("code/shop/node_modules/left-pad/index.js", 600, 90);
    home.file("code/api/composer.json", 1, 90);
    home.file("code/api/vendor/laravel/a.php", 600, 90);
    home.file("code/active/Cargo.toml", 1, 0);
    home.file("code/active/target/debug/app", 600, 0);
    home.file("photos/target/holiday.jpg", 600, 90);
    home.file("photos/vendor/invoice.pdf", 600, 90);
    home.file("notes/build/plan.txt", 600, 90);
    let report = home.scan();
    let builds: Vec<_> = report
        .items
        .iter()
        .filter(|item| item.layer == Layer::Builds)
        .collect();
    assert_eq!(builds.len(), 3, "{builds:#?}");
    assert!(find(&report, &home.path("photos/target")).is_none());
    assert!(
        !find(&report, &home.path("code/active/target"))
            .unwrap()
            .selected
    );
    // Making the folders just now counts as a change, so age the projects themselves.
    age(&home.path("code/shop/package.json"), 90);
    assert!(
        find(&home.scan(), &home.path("code/shop/node_modules"))
            .unwrap()
            .selected
    );
}

fn git_index(names: &[&str]) -> Vec<u8> {
    let mut index = b"DIRC\0\0\0\x02".to_vec();
    index.extend((names.len() as u32).to_be_bytes());
    for name in names {
        let start = index.len();
        index.extend([0; 60]);
        index.extend((name.len() as u16).to_be_bytes());
        index.extend(name.as_bytes());
        let padded = (index.len() - start + 8) & !7;
        index.resize(start + padded, 0);
    }
    index
}

#[test]
fn keeps_build_folders_that_git_tracks() {
    let home = Home::new();
    for project in ["kept", "ignored"] {
        home.file(&format!("{project}/composer.json"), 1, 90);
        home.file(&format!("{project}/vendor/acme/a.php"), 600, 90);
        fs::create_dir_all(home.path(project).join(".git")).unwrap();
    }
    fs::write(
        home.path("kept/.git/index"),
        git_index(&["composer.json", "src/a.php", "vendor/acme/a.php"]),
    )
    .unwrap();
    // A nested folder of the same name must not count.
    fs::write(
        home.path("ignored/.git/index"),
        git_index(&["composer.json", "docs/vendor/a.md", "vendor.txt"]),
    )
    .unwrap();
    let report = home.scan();
    assert!(find(&report, &home.path("kept/vendor")).is_none());
    let item = find(&report, &home.path("ignored/vendor")).unwrap().clone();

    // Tracked after the scan: the cleanup looks again.
    fs::write(
        home.path("ignored/.git/index"),
        git_index(&["vendor/acme/a.php"]),
    )
    .unwrap();
    let (gone, _) = home.clean(&[item]);
    assert!(gone.is_empty());
    assert!(home.path("ignored/vendor/acme/a.php").exists());
}

#[test]
fn never_follows_links() {
    let home = Home::new();
    let precious = home.file("Documents/precious.txt", 600, 1);
    let outside = Home::new();
    let far = outside.file("Documents/far.txt", 600, 1);

    home.file(".cache/app/data", 600, 1);
    symlink(home.path("Documents"), home.path(".cache/app/docs")).unwrap();
    symlink(&precious, home.path(".cache/app/file")).unwrap();
    symlink(outside.path("Documents"), home.path(".cache/linked")).unwrap();

    let report = home.scan();
    assert_eq!(report.items.len(), 1);
    let (gone, progress) = home.clean(&report.items);
    assert_eq!(gone, [home.path(".cache/app")]);
    assert_eq!(progress.freed.load(Ordering::Relaxed), 0);
    assert!(progress.trashed.load(Ordering::Relaxed) >= 600 * 1024);
    assert!(!home.path(".cache/app").exists());
    assert!(precious.exists());
    assert!(far.exists());
}

#[test]
fn refuses_an_item_replaced_by_a_link() {
    let home = Home::new();
    home.file(".cache/app/data", 600, 1);
    home.file("Documents/precious.txt", 600, 1);
    let report = home.scan();
    fs::remove_dir_all(home.path(".cache/app")).unwrap();
    symlink(home.path("Documents"), home.path(".cache/app")).unwrap();
    let (gone, progress) = home.clean(&report.items);
    assert!(gone.is_empty());
    assert_eq!(progress.skipped.lock().unwrap().len(), 1);
    assert!(home.path("Documents/precious.txt").exists());
}

#[test]
fn refuses_when_a_parent_became_a_link() {
    let home = Home::new();
    home.file("code/shop/package.json", 1, 90);
    home.file("code/shop/node_modules/a.js", 600, 90);
    let report = home.scan();
    fs::rename(home.path("code"), home.path("moved")).unwrap();
    symlink(home.path("moved"), home.path("code")).unwrap();
    let (gone, _) = home.clean(&report.items);
    assert!(gone.is_empty());
    assert!(home.path("moved/shop/node_modules/a.js").exists());
}

#[test]
fn refuses_forged_items() {
    let home = Home::new();
    home.file(".ssh/id_ed25519", 1, 1);
    home.file(".local/share/keyrings/login.keyring", 1, 1);
    home.file("code/repo/.git/objects/pack/a.pack", 1, 1);
    home.file("Documents/a.txt", 1, 1);
    let refused = [
        "",
        ".ssh",
        ".ssh/id_ed25519",
        "Documents",
        "Downloads",
        ".cache",
        ".local",
        ".local/share",
        ".local/share/Trash",
        ".local/share/keyrings",
        ".local/share/keyrings/login.keyring",
        "code/repo/.git",
        "code/repo/.git/objects",
    ];
    for relative in refused {
        for layer in [Layer::AppCaches, Layer::Packages, Layer::Large] {
            let item = home.forged(layer, &home.path(relative));
            assert!(clean::check(&home.env, &item).is_err(), "{relative}");
        }
    }
    // Outside home, with and without a detour.
    let etc = home.forged(Layer::AppCaches, Path::new("/etc/hostname"));
    assert!(clean::check(&home.env, &etc).is_err());
    let detour = home.env.home.join("../").join("x");
    let mut item = home.forged(Layer::AppCaches, &home.path("Documents/a.txt"));
    item.path = detour;
    assert!(clean::check(&home.env, &item).is_err());
    // The right place, but not what its layer says.
    for layer in [Layer::Trash, Layer::Builds, Layer::System] {
        let item = home.forged(layer, &home.path("Documents/a.txt"));
        assert!(clean::check(&home.env, &item).is_err(), "{layer:?}");
    }
    assert!(home.path("Documents/a.txt").exists());
}

#[test]
fn refuses_a_file_that_changed() {
    let home = Home::new();
    let path = home.file("Downloads/old.iso", 600, 90);
    let report = home.scan();
    age(&path, 10);
    let (gone, _) = home.clean(&report.items);
    assert!(gone.is_empty());
    assert!(path.exists());
}

#[test]
fn refuses_files_of_another_user() {
    // Only root can hand a file to someone else.
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    let home = Home::new();
    home.file(".cache/app/data", 600, 1);
    std::os::unix::fs::chown(home.path(".cache/app"), Some(4242), None).unwrap();
    let report = home.scan();
    let (gone, _) = home.clean(&report.items);
    assert!(gone.is_empty());
    assert!(home.path(".cache/app/data").exists());
}

#[test]
fn personal_files_move_to_the_trash_and_can_come_back() {
    let home = Home::new();
    let first = home.file("Downloads/báo cáo 1.iso", 600, 90);
    let report = home.scan();
    let (gone, progress) = home.clean(&report.items);
    assert_eq!(gone, [first.clone()]);
    assert_eq!(progress.freed.load(Ordering::Relaxed), 0);
    assert!(progress.trashed.load(Ordering::Relaxed) >= 600 * 1024);
    let trashed = home.path(".local/share/Trash/files/báo cáo 1.iso");
    assert_eq!(fs::metadata(&trashed).unwrap().len(), 600 * 1024);
    let info =
        fs::read_to_string(home.path(".local/share/Trash/info/báo cáo 1.iso.trashinfo")).unwrap();
    assert!(info.starts_with("[Trash Info]\nPath=/"));
    assert!(info.contains("/Downloads/b%C3%A1o%20c%C3%A1o%201.iso\nDeletionDate=20"));

    // A second file of the same name never replaces the first.
    home.file("Downloads/báo cáo 1.iso", 300, 90);
    let report = home.scan();
    let again: Vec<Item> = report
        .items
        .into_iter()
        .filter(|item| item.layer == Layer::Downloads)
        .collect();
    assert_eq!(home.clean(&again).0.len(), 1);
    assert_eq!(fs::metadata(&trashed).unwrap().len(), 600 * 1024);
    assert!(
        home.path(".local/share/Trash/files/báo cáo 1.2.iso")
            .exists()
    );
}

#[test]
fn emptying_the_trash_removes_the_record_too() {
    let home = Home::new();
    home.file(".local/share/Trash/files/a.txt", 1, 40);
    home.file(".local/share/Trash/info/a.txt.trashinfo", 1, 40);
    home.file(".local/share/Trash/files/b.txt", 1, 2);
    home.file(".local/share/Trash/info/b.txt.trashinfo", 1, 2);
    let report = home.scan();
    let ticked: Vec<Item> = report
        .items
        .into_iter()
        .filter(|item| item.selected)
        .collect();
    assert_eq!(ticked.len(), 1);
    home.clean(&ticked);
    assert!(!home.path(".local/share/Trash/files/a.txt").exists());
    assert!(
        !home
            .path(".local/share/Trash/info/a.txt.trashinfo")
            .exists()
    );
    assert!(home.path(".local/share/Trash/files/b.txt").exists());
    assert!(home.path(".local/share/Trash/info").is_dir());
}

#[test]
fn removes_read_only_module_caches() {
    let home = Home::new();
    home.file("go/pkg/mod/golang.org/x/text/a.go", 600, 1);
    for dir in ["go/pkg/mod/golang.org/x/text", "go/pkg/mod/golang.org/x"] {
        fs::set_permissions(home.path(dir), fs::Permissions::from_mode(0o555)).unwrap();
    }
    let report = home.scan();
    assert_eq!(home.clean(&report.items).0.len(), 1);
    assert!(!home.path("go/pkg/mod").exists());
    assert!(home.path("go/pkg").exists());
}

#[test]
fn counts_hard_links_once() {
    let home = Home::new();
    let store = home.file(".local/share/pnpm/store/a", 1024, 1);
    home.file("code/shop/package.json", 1, 1);
    fs::create_dir_all(home.path("code/shop/node_modules")).unwrap();
    fs::hard_link(&store, home.path("code/shop/node_modules/a")).unwrap();
    let report = home.scan();
    let total: u64 = report.items.iter().map(|item| item.size).sum();
    assert_eq!(total, 1024 * 1024);
}

#[test]
fn stops_when_asked() {
    let home = Home::new();
    home.file(".cache/one/data", 600, 1);
    home.file(".cache/two/data", 600, 1);
    let report = home.scan();
    let progress = clean::Progress::default();
    progress.cancel.store(true, Ordering::Relaxed);
    assert!(clean::run(&home.env, &report.items, &progress).is_empty());
    assert!(home.path(".cache/one/data").exists());
    assert!(home.path(".cache/two/data").exists());
}

#[test]
fn removes_only_what_was_picked_in_the_map() {
    let home = Home::new();
    let video = home.file("Videos/raw/one.mkv", 40, 1);
    let project = home.file("lab/thing/src/main.rs", 4, 1).parent().unwrap().parent().unwrap().to_path_buf();
    let kept = home.file("lab/other/file", 4, 1);
    let outside = home.file("Documents/deep/letter.txt", 4, 1);
    symlink(&kept, project.join("link")).unwrap();
    symlink(home.path("lab/other"), project.join("folder")).unwrap();

    // To the Trash, with the record that brings it back.
    let pick = clean::pick(&home.env, &video, 40 << 10).unwrap();
    let progress = clean::Progress::default();
    assert_eq!(clean::run_picks(&home.env, &[pick], false, &progress), [video.clone()]);
    assert!(home.path(".local/share/Trash/files/one.mkv").exists());
    assert!(home.path(".local/share/Trash/info/one.mkv.trashinfo").exists());
    assert_eq!((progress.trashed.load(Ordering::Relaxed), progress.freed.load(Ordering::Relaxed)), (40 << 10, 0));

    // For good, and without following the links in it.
    let pick = clean::pick(&home.env, &project, 4 << 10).unwrap();
    let progress = clean::Progress::default();
    assert_eq!(clean::run_picks(&home.env, &[pick], true, &progress), [project.clone()]);
    assert!(!project.exists() && kept.exists() && outside.exists());
    assert!(!home.path(".local/share/Trash/files/thing").exists());
    assert!(progress.freed.load(Ordering::Relaxed) > 0);

    // What has to stay, whichever way is asked for.
    home.file(".ssh/id", 1, 1);
    home.file("snap/thing/data", 1, 1);
    home.file("lab/other/.git/objects/one", 1, 1);
    symlink(home.path("lab"), home.path("way")).unwrap();
    let trashed = home.path(".local/share/Trash/files/one.mkv");
    for path in [
        home.env.home.clone(),
        home.path("Documents"),
        home.path("Downloads"),
        home.path(".local"),
        home.path(".ssh"),
        home.path(".ssh/id"),
        home.path("snap/thing"),
        home.path("lab/other/.git"),
        home.path("way/other/file"),
        home.path("lab/other/../../Documents/deep"),
        home.path("gone"),
        trashed,
        "/etc/hostname".into(),
        "/".into(),
    ] {
        assert!(clean::pick(&home.env, &path, 1).is_err(), "{}", path.display());
    }

    // Replaced between the question and the answer.
    let pick = clean::pick(&home.env, &kept, 4 << 10).unwrap();
    home.file("lab/other/new", 4, 1);
    fs::rename(home.path("lab/other/new"), &kept).unwrap();
    let progress = clean::Progress::default();
    assert!(clean::run_picks(&home.env, &[pick], true, &progress).is_empty());
    assert!(kept.exists());
    assert_eq!(progress.skipped.lock().unwrap().len(), 1);
}


#[test]
fn refuses_new_or_changed_nested_entries_after_scan_even_if_root_time_is_unchanged() {
    let home=Home::new();
    let old=home.file(".cache/app/sub/old",600,30);
    let report=home.scan();
    let new=home.file(".cache/app/sub/new",32,1);
    assert!(home.clean(&report.items).0.is_empty());
    assert!(old.exists() && new.exists());
}
#[test]
fn refuses_new_trash_contents_and_keeps_reviewed_files() {
    let home=Home::new();
    let old=home.file(".local/share/Trash/files/dir/sub/old",600,50);
    age(&home.path(".local/share/Trash/files/dir"),50);
    let report=home.scan();
    assert!(report.items.iter().any(|i|i.layer==Layer::Trash));
    let new=home.file(".local/share/Trash/files/dir/sub/new",32,1);
    assert!(home.clean(&report.items).0.is_empty());
    assert!(old.exists() && new.exists());
}
