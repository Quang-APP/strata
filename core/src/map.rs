//! Where all the space went: every folder with its size, and how to lay them out as a map.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
};

use crate::{
    crew::{self, Crew},
    sys,
};

/// Files smaller than this are counted with their folder, not listed.
const SMALL: u64 = 1 << 20;

#[derive(Default)]
pub struct Progress {
    pub files: AtomicU64,
    pub bytes: AtomicU64,
    pub cancel: AtomicBool,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub name: String,
    pub parent: u32,
    pub size: u64,
    pub files: u32,
    pub is_dir: bool,
    /// Where its children are, biggest first.
    pub first: u32,
    pub count: u32,
    /// Bytes in it that are too small to list one by one.
    pub rest: u64,
}

/// Everything below one folder. The folder itself is node 0.
#[derive(Clone, Default, Debug)]
pub struct Map {
    pub root: PathBuf,
    pub nodes: Vec<Node>,
    /// Folders this user may not look into.
    pub unreadable: u64,
}

impl Map {
    pub fn children(&self, ix: usize) -> &[Node] {
        let node = &self.nodes[ix];
        &self.nodes[node.first as usize..(node.first + node.count) as usize]
    }

    pub fn path(&self, ix: usize) -> PathBuf {
        let mut names = Vec::new();
        let mut at = ix;
        while at != 0 {
            names.push(self.nodes[at].name.as_str());
            at = self.nodes[at].parent as usize;
        }
        let mut path = self.root.clone();
        path.extend(names.into_iter().rev());
        path
    }

    /// The map without some of its parts, and where each node is in it now. A part that is gone,
    /// or in one that is, has no place.
    pub fn without(&self, gone: &[usize]) -> (Map, Vec<Option<usize>>) {
        let mut sizes: Vec<(u64, u32)> = self.nodes.iter().map(|node| (node.size, node.files)).collect();
        let mut dropped = vec![false; self.nodes.len()];
        for &ix in gone {
            // One inside another is counted with that one.
            if ix == 0 || self.trail(ix).iter().any(|&at| dropped[at]) {
                continue;
            }
            dropped[ix] = true;
            let (size, files) = sizes[ix];
            let mut at = ix;
            while at != 0 {
                at = self.nodes[at].parent as usize;
                sizes[at] = (sizes[at].0.saturating_sub(size), sizes[at].1.saturating_sub(files));
            }
        }
        let mut places = vec![None; self.nodes.len()];
        let mut from = vec![0];
        let mut nodes = vec![Node { size: sizes[0].0, files: sizes[0].1, ..self.nodes[0].clone() }];
        places[0] = Some(0);
        let mut at = 0;
        while at < nodes.len() {
            let old = &self.nodes[from[at]];
            let mut kids: Vec<usize> = (old.first as usize..(old.first + old.count) as usize).filter(|&ix| !dropped[ix]).collect();
            kids.sort_by_key(|&ix| std::cmp::Reverse(sizes[ix].0));
            nodes[at].first = nodes.len() as u32;
            nodes[at].count = kids.len() as u32;
            for ix in kids {
                places[ix] = Some(nodes.len());
                nodes.push(Node { size: sizes[ix].0, files: sizes[ix].1, parent: at as u32, ..self.nodes[ix].clone() });
                from.push(ix);
            }
            at += 1;
        }
        nodes.shrink_to_fit();
        (Map { root: self.root.clone(), nodes, unreadable: self.unreadable }, places)
    }

    /// From the root down to `ix`.
    pub fn trail(&self, ix: usize) -> Vec<usize> {
        let mut trail = vec![ix];
        while let Some(&at) = trail.last()
            && at != 0
        {
            trail.push(self.nodes[at].parent as usize);
        }
        trail.reverse();
        trail
    }
}

struct Raw {
    name: std::ffi::OsString,
    parent: u32,
    size: u64,
    files: u32,
    is_dir: bool,
}

struct Walk<'a> {
    progress: &'a Progress,
    bounds: Bounds,
    nodes: Mutex<Vec<Raw>>,
    hard_links: Mutex<HashSet<(u64, u64)>>,
    unreadable: AtomicU64,
}

/// How far a walk goes: it stays on one disk, and counts nothing twice.
struct Bounds {
    devs: Vec<u64>,
    /// Folders shown in a second place. They are counted where they really are.
    twice: HashSet<PathBuf>,
}

impl Bounds {
    fn of(root: &Path, dev: u64) -> Self {
        let mut bounds = Bounds { devs: vec![dev], twice: HashSet::new() };
        if !cfg!(target_os = "linux") {
            return bounds;
        }
        let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let mounts: Vec<(PathBuf, &str)> = mounts.lines().filter_map(parse_mount).collect();
        let source = mounts
            .iter()
            .filter(|(at, _)| root.starts_with(at))
            .max_by_key(|(at, _)| at.as_os_str().len())
            .map(|(_, source)| *source);
        for (at, from) in &mounts {
            if Some(*from) != source || !at.starts_with(root) || at == root {
                continue;
            }
            // Btrfs gives each subvolume a number of its own, on the same disk.
            match sys::identify(at) {
                Ok(meta) if meta.dev == dev => drop(bounds.twice.insert(at.clone())),
                Ok(meta) if !bounds.devs.contains(&meta.dev) => bounds.devs.push(meta.dev),
                Ok(_) => drop(bounds.twice.insert(at.clone())),
                Err(_) => {}
            }
        }
        bounds
    }
}

/// `(where it is mounted, the disk behind it)`
fn parse_mount(line: &str) -> Option<(PathBuf, &str)> {
    let at = line.split(' ').nth(4)?;
    let source = line.split_once(" - ")?.1.split(' ').nth(1)?;
    // Spaces and backslashes are written as octal numbers.
    let mut plain = String::new();
    let mut rest = at;
    while let Some((before, after)) = rest.split_once('\\') {
        plain.push_str(before);
        let code = u8::from_str_radix(after.get(..3)?, 8).ok()?;
        plain.push(code as char);
        rest = &after[3..];
    }
    plain.push_str(rest);
    Some((plain.into(), source))
}

/// The top of the disk that holds the home folder.
pub fn disk_root(home: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        // `/` is a sealed copy of macOS, and shows the rest through links into this one.
        return "/System/Volumes/Data".into();
    }
    if cfg!(windows) {
        return home.ancestors().last().unwrap_or(home).to_path_buf();
    }
    let source = |path: &Path| {
        let mounts = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        mounts
            .lines()
            .filter_map(parse_mount)
            .filter(|(at, _)| path.starts_with(at))
            .max_by_key(|(at, _)| at.as_os_str().len())
            .map(|(at, source)| (at, source.to_string()))
    };
    match (source(Path::new("/")), source(home)) {
        (Some((_, system)), Some((at, disk))) if system != disk => at,
        _ => "/".into(),
    }
}

pub fn build(root: &Path, progress: &Progress) -> Option<Map> {
    let meta = sys::identify(root).ok()?;
    let walk = Walk {
        progress,
        bounds: Bounds::of(root, meta.dev),
        nodes: Mutex::new(vec![Raw {
            name: root.file_name().unwrap_or(root.as_os_str()).to_os_string(),
            parent: 0,
            size: meta.bytes,
            files: 0,
            is_dir: true,
        }]),
        hard_links: Mutex::default(),
        unreadable: AtomicU64::new(0),
    };
    let crew = Crew::new(vec![(root.to_path_buf(), 0)]);
    std::thread::scope(|scope| {
        for _ in 0..crew::hands() {
            let _ = std::thread::Builder::new()
                .stack_size(256 << 10)
                .spawn_scoped(scope, || {
                    crew::step_back();
                    crew.work(&progress.cancel, |(folder, ix), found| walk.visit(&folder, ix, found));
                });
        }
    });
    if progress.cancel.load(Relaxed) {
        return None;
    }
    let nodes = walk.nodes.into_inner().unwrap();
    Some(Map {
        root: root.to_path_buf(),
        nodes: gather(nodes),
        unreadable: walk.unreadable.into_inner(),
    })
}

impl Walk<'_> {
    fn visit(&self, folder: &Path, ix: u32, found: &mut Vec<(PathBuf, u32)>) {
        let Ok(entries) = sys::read_dir(folder) else {
            self.unreadable.fetch_add(1, Relaxed);
            return;
        };
        // Windows doesn't list how many names a file has. Its own folder is full of such files.
        let many_names = cfg!(windows)
            && folder.components().nth(2).is_some_and(|top| {
                sys::same_name(top.as_os_str(), std::ffi::OsStr::new("Windows"))
            });
        let (mut bytes, mut files) = (0, 0u32);
        let mut listed = Vec::new();
        for entry in entries {
            if !entry.is_dir && !entry.is_file {
                continue;
            }
            let Some(meta) = entry.meta() else { continue };
            if entry.is_dir {
                let at = folder.join(&entry.name);
                // Windows says 0 here: its listing never leaves the disk.
                let near = meta.dev == 0 || self.bounds.devs.contains(&meta.dev);
                if near && !self.bounds.twice.contains(&at) {
                    listed.push((entry.name, meta.bytes, 0, true));
                }
                continue;
            }
            // A file with several names takes its space once.
            let shared = meta.links > 1 || (meta.links == 0 && many_names);
            if shared && !self.hard_links.lock().unwrap().insert((meta.dev, meta.ino)) {
                continue;
            }
            files += 1;
            if meta.bytes < SMALL {
                bytes += meta.bytes;
            } else {
                listed.push((entry.name, meta.bytes, 1, false));
            }
            self.progress.bytes.fetch_add(meta.bytes, Relaxed);
        }
        self.progress.files.fetch_add(u64::from(files), Relaxed);

        let mut nodes = self.nodes.lock().unwrap();
        nodes[ix as usize].size += bytes;
        nodes[ix as usize].files += files - listed.iter().filter(|(.., is_dir)| !is_dir).count() as u32;
        for (name, size, files, is_dir) in listed {
            if is_dir {
                found.push((folder.join(&name), nodes.len() as u32));
            }
            nodes.push(Raw { name, parent: ix, size, files, is_dir });
        }
    }
}

/// Adds sizes up to the root, then puts siblings next to each other and folds what can't be seen.
fn gather(mut raw: Vec<Raw>) -> Vec<Node> {
    // A child always comes after its parent.
    for ix in (1..raw.len()).rev() {
        let (parent, size, files) = (raw[ix].parent as usize, raw[ix].size, raw[ix].files);
        raw[parent].size += size;
        raw[parent].files += files;
    }
    let smallest = SMALL.max(raw[0].size / 40_000);
    let mut kids: Vec<Vec<u32>> = vec![Vec::new(); raw.len()];
    let mut listed = vec![0u64; raw.len()];
    for ix in 1..raw.len() {
        if raw[ix].size >= smallest {
            kids[raw[ix].parent as usize].push(ix as u32);
            listed[raw[ix].parent as usize] += raw[ix].size;
        }
    }
    let node = |ix: usize, parent: u32| Node {
        name: raw[ix].name.to_string_lossy().into_owned(),
        parent,
        size: raw[ix].size,
        files: raw[ix].files,
        is_dir: raw[ix].is_dir,
        first: 0,
        count: 0,
        rest: raw[ix].size - listed[ix],
    };
    let mut nodes = vec![node(0, 0)];
    let mut from = vec![0usize];
    let mut at = 0;
    while at < nodes.len() {
        let mut children = std::mem::take(&mut kids[from[at]]);
        children.sort_by_key(|&ix| std::cmp::Reverse(raw[ix as usize].size));
        nodes[at].first = nodes.len() as u32;
        nodes[at].count = children.len() as u32;
        for ix in children {
            nodes.push(node(ix as usize, at as u32));
            from.push(ix as usize);
        }
        at += 1;
    }
    nodes.shrink_to_fit();
    nodes
}

#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Area {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Area {
    pub fn holds(&self, x: f32, y: f32) -> bool {
        x >= self.x && x < self.x + self.w && y >= self.y && y < self.y + self.h
    }
}

/// Fills `area` with one block for each size, biggest first, keeping them close to square.
/// This is the squarified treemap of Bruls, Huizing and van Wijk.
pub fn lay_out(sizes: &[u64], area: Area) -> Vec<Area> {
    let total: f64 = sizes.iter().map(|&size| size as f64).sum();
    let mut areas = Vec::with_capacity(sizes.len());
    if total <= 0.0 || area.w <= 0.0 || area.h <= 0.0 {
        areas.resize(sizes.len(), Area { w: 0.0, h: 0.0, ..area });
        return areas;
    }
    let scale = f64::from(area.w) * f64::from(area.h) / total;
    let sizes: Vec<f64> = sizes.iter().map(|&size| size as f64 * scale).collect();
    let (mut x, mut y) = (f64::from(area.x), f64::from(area.y));
    let (mut w, mut h) = (f64::from(area.w), f64::from(area.h));
    let mut start = 0;
    while start < sizes.len() {
        let side = w.min(h).max(1e-6);
        // How far from square the worst block of a row is, if the row holds `sum`.
        let worst = |largest: f64, smallest: f64, sum: f64| {
            let square = side * side;
            (square * largest / (sum * sum)).max(sum * sum / (square * smallest.max(1e-9)))
        };
        let (mut end, mut sum) = (start + 1, sizes[start]);
        while end < sizes.len()
            && worst(sizes[start], sizes[end], sum + sizes[end])
                <= worst(sizes[start], sizes[end - 1], sum)
        {
            sum += sizes[end];
            end += 1;
        }
        let deep = sum / side;
        let mut along = 0.0;
        for &size in &sizes[start..end] {
            let long = if sum > 0.0 { size / sum * side } else { 0.0 };
            areas.push(if w >= h {
                Area { x: x as f32, y: (y + along) as f32, w: deep as f32, h: long as f32 }
            } else {
                Area { x: (x + along) as f32, y: y as f32, w: long as f32, h: deep as f32 }
            });
            along += long;
        }
        if w >= h {
            x += deep;
            w = (w - deep).max(0.0);
        } else {
            y += deep;
            h = (h - deep).max(0.0);
        }
        start = end;
    }
    areas
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_can_go() {
        let raw = |name: &str, parent, size, is_dir: bool| Raw { name: name.into(), parent, size, files: u32::from(!is_dir), is_dir };
        let nodes = gather(vec![
            raw("root", 0, 0, true),
            raw("a", 0, 0, true),
            raw("b", 0, 30 << 20, false),
            raw("a1", 1, 25 << 20, false),
            raw("a2", 1, 20 << 20, false),
        ]);
        let map = Map { root: "/r".into(), nodes, unreadable: 0 };
        let find = |map: &Map, name: &str| map.nodes.iter().position(|node| node.name == name);
        let (a, a1, b) = (find(&map, "a").unwrap(), find(&map, "a1").unwrap(), find(&map, "b").unwrap());
        assert_eq!(map.children(0)[0].name, "a");
        let (less, places) = map.without(&[a1]);
        assert_eq!((less.nodes[0].size, less.nodes[0].files), (50 << 20, 2));
        // The smaller one moves back, and each still knows where it is.
        assert_eq!(less.children(0).iter().map(|node| node.name.as_str()).collect::<Vec<_>>(), ["b", "a"]);
        assert_eq!(places[a1], None);
        assert_eq!(less.nodes[places[b].unwrap()].name, "b");
        assert_eq!(less.path(find(&less, "a2").unwrap()), Path::new("/r").join("a").join("a2"));
        // One inside another counts once.
        let (none, places) = map.without(&[a, a1, b]);
        assert_eq!((none.nodes.len(), none.nodes[0].size, places[a1]), (1, 0, None));
    }

    #[test]
    fn blocks_fill_the_area_in_proportion() {
        let area = Area { x: 10.0, y: 20.0, w: 600.0, h: 400.0 };
        let sizes = [600, 600, 400, 300, 200, 200, 100, 0];
        let blocks = lay_out(&sizes, area);
        assert_eq!(blocks.len(), sizes.len());
        for (block, size) in blocks.iter().zip(sizes) {
            assert!((block.w * block.h - size as f32 * 100.0).abs() < 5.0, "{block:?} for {size}");
            assert!(block.x >= 9.99 && block.y >= 19.99);
            assert!(block.x + block.w <= 610.1 && block.y + block.h <= 420.1);
        }
        for (ix, a) in blocks.iter().enumerate() {
            for b in &blocks[ix + 1..] {
                let apart = a.x + a.w <= b.x + 0.1
                    || b.x + b.w <= a.x + 0.1
                    || a.y + a.h <= b.y + 0.1
                    || b.y + b.h <= a.y + 0.1;
                assert!(apart, "{a:?} overlaps {b:?}");
            }
            if sizes[ix] > 0 {
                assert!((a.w / a.h).max(a.h / a.w) < 4.0, "{a:?} is a sliver");
            }
        }
        assert_eq!(lay_out(&[], area), []);
        assert_eq!(lay_out(&[0, 0], area).len(), 2);
    }

    #[test]
    fn reads_mounts() {
        let line = r"36 35 98:0 /mnt1 /mnt/my\040disk rw,noatime master:1 - ext3 /dev/root rw";
        assert_eq!(parse_mount(line), Some(("/mnt/my disk".into(), "/dev/root")));
        assert_eq!(parse_mount("nonsense"), None);
    }
}
