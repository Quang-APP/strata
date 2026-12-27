//! The disk map and the duplicate finder, on throwaway folders.

use std::{fs, path::{Path, PathBuf}, sync::atomic::{AtomicUsize, Ordering::Relaxed}};

use strata_core::{clean, copies, map, scan::Env};

struct Home(PathBuf);

impl Home {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let name = format!("strata-find-{}-{}", std::process::id(), NEXT.fetch_add(1, Relaxed));
        let path = std::env::temp_dir().join(name);
        fs::create_dir_all(&path).unwrap();
        let path = fs::canonicalize(path).unwrap();
        // Windows puts `\\?\` in front, which no home folder has.
        let plain = path.to_str().unwrap().trim_start_matches(r"\\?\").to_string();
        Home(plain.into())
    }

    fn put(&self, name: &str, bytes: usize, fill: u8) -> PathBuf {
        let path = self.0.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, vec![fill; bytes]).unwrap();
        path
    }

    fn env(&self) -> Env {
        Env {
            home: self.0.clone(),
            cache: self.0.join(".cache"),
            downloads: self.0.join("Downloads"),
            trash: self.0.join(".local/share/Trash"),
            temp: None,
            cloud: vec![self.0.join("Cloud")],
            system: false,
        }
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const MB: usize = 1 << 20;

#[test]
fn maps_every_folder() {
    let home = Home::new();
    home.put("a/deep/big.bin", 30 * MB, 1);
    home.put("a/small.txt", 5000, 1);
    home.put("b/one.bin", 10 * MB, 2);
    home.put("b/two.bin", 20 * MB, 3);
    #[cfg(unix)]
    {
        fs::hard_link(home.0.join("b/two.bin"), home.0.join("b/two-again.bin")).unwrap();
        std::os::unix::fs::symlink(&home.0, home.0.join("b/loop")).unwrap();
    }
    let map = map::build(&home.0, &Default::default()).unwrap();
    let total = map.nodes[0].size as usize;
    assert!((60 * MB..61 * MB).contains(&total), "{total}");
    assert_eq!(map.nodes[0].files, 4);
    let names: Vec<_> = map.children(0).iter().map(|node| node.name.as_str()).collect();
    assert!(names == ["a", "b"] || names == ["b", "a"], "{names:?}");
    let a = map.nodes.iter().position(|node| node.name == "a").unwrap();
    assert!(map.nodes[a].rest >= 4096);
    let big = map.nodes.iter().position(|node| node.name == "big.bin").unwrap();
    assert_eq!(map.path(big), home.0.join("a").join("deep").join("big.bin"));
    assert_eq!(map.trail(big).len(), 4);
    for node in &map.nodes {
        let inside: u64 = (node.first..node.first + node.count)
            .map(|ix| map.nodes[ix as usize].size)
            .sum();
        assert_eq!(inside + node.rest, node.size, "{}", node.name);
    }
    let stop = map::Progress::default();
    stop.cancel.store(true, Relaxed);
    assert!(map::build(&home.0, &stop).is_none());
}

fn names(group: &copies::Group) -> Vec<String> {
    group
        .copies
        .iter()
        .map(|copy| copy.path.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

#[test]
fn finds_real_copies_only() {
    let home = Home::new();
    home.put("Documents/film.mkv", 3 * MB, 1);
    home.put("Downloads/film (1).mkv", 3 * MB, 1);
    home.put("Pictures/film.mkv", 3 * MB, 1);
    // The same length, one byte apart in the middle.
    let mut other = vec![1u8; 3 * MB];
    other[MB + 17] = 9;
    fs::write(home.0.join("Documents/other.mkv"), other).unwrap();
    home.put("Documents/tiny.txt", 100, 5);
    home.put("Documents/tiny2.txt", 100, 5);
    for private in [".config/film.mkv", "Cloud/film.mkv", "work/.git/x", "work/film.mkv"] {
        home.put(private, 3 * MB, 1);
    }
    #[cfg(unix)]
    fs::hard_link(home.0.join("Pictures/film.mkv"), home.0.join("Pictures/same.mkv")).unwrap();

    let progress = copies::Progress::default();
    let groups = copies::find(&home.env(), &progress);
    assert_eq!(groups.len(), 1, "{groups:?}");
    assert_eq!(groups[0].copies.len(), 3);
    assert_eq!(names(&groups[0])[2], "film (1).mkv", "the copy comes last");
    assert_eq!(groups[0].ticked(), 0, "nothing is ticked for you");
}

/// Moving to the Trash isn't possible in Wine, and is the same for every cleanup.
#[cfg(target_os = "linux")]
#[test]
fn removes_a_copy_only_while_the_other_is_there() {
    let home = Home::new();
    let kept = home.put("Documents/film.mkv", 2 * MB, 1);
    let copy = home.put("Downloads/film (1).mkv", 2 * MB, 1);
    let mut groups = copies::find(&home.env(), &Default::default());
    assert!(groups[0].flip(1));

    // The one that stays changed, so its copy is the last of its kind.
    let time = fs::metadata(&kept).unwrap().modified().unwrap();
    let mut bytes = fs::read(&kept).unwrap();
    bytes[MB] = 2;
    fs::write(&kept, &bytes).unwrap();
    fs::File::options().write(true).open(&kept).unwrap().set_modified(time).unwrap();
    let progress = clean::Progress::default();
    assert_eq!(copies::remove(&home.env(), &groups, &progress), Vec::<PathBuf>::new());
    assert!(copy.exists());
    assert_eq!(progress.skipped.lock().unwrap().len(), 1);

    bytes[MB] = 1;
    fs::write(&kept, &bytes).unwrap();
    let gone = copies::remove(&home.env(), &groups, &clean::Progress::default());
    assert_eq!(gone, [copy.clone()]);
    assert!(kept.exists() && !copy.exists());
    assert!(home.0.join(".local/share/Trash/files/film (1).mkv").exists());

    fs::remove_file(Path::new(&kept)).unwrap();
}
