//! Space that only an administrator, or another tool, may free.
//!
//! Strata measures these and offers the command to copy. It never runs one.

#[cfg(not(target_os = "macos"))]
use std::fs;
use std::{
    io::{Read as _, Write as _},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
};
#[cfg(all(unix, not(target_os = "macos")))]
use std::path::Path;
#[cfg(unix)]
use std::{os::unix::net::UnixStream, time::Duration};

use crate::{
    crew::{self, Crew},
    scan::{Item, Layer, Progress},
    sys,
};

const MOST_DEPTH: usize = 12;

/// Only what a normal user may look at. The commands open tools that ask for the rest.
#[cfg(windows)]
pub fn collect(progress: &Progress) -> Vec<Item> {
    let mut items = Vec::new();
    let windows = PathBuf::from(
        std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()),
    );
    for (path, name, note, command) in [
        (
            windows.join(r"SoftwareDistribution\Download"),
            "Windows Update",
            "In Disk Cleanup, choose Clean up system files",
            "cleanmgr",
        ),
        (
            windows.with_file_name("Windows.old"),
            "Previous Windows",
            "In Disk Cleanup, choose Clean up system files",
            "cleanmgr",
        ),
        (
            windows.join("LiveKernelReports"),
            "Kernel reports",
            "In Disk Cleanup, choose Clean up system files",
            "cleanmgr",
        ),
    ] {
        let size = tree_size(path.clone(), progress);
        push(&mut items, path, name.into(), note, size, command.into());
    }
    // The dump itself can't be opened, but its folder says how big it is.
    let dump = sys::read_dir(&windows).ok().and_then(|entries| {
        entries
            .iter()
            .find(|entry| sys::same_name(&entry.name, "MEMORY.DMP".as_ref()))
            .and_then(sys::Entry::meta)
    });
    if let Some(dump) = dump {
        push(
            &mut items,
            windows.join("MEMORY.DMP"),
            "Crash dump".into(),
            "Memory saved when Windows crashed",
            dump.bytes,
            "cleanmgr".into(),
        );
    }
    if let Some((size, pipe)) = docker_reclaimable() {
        push(
            &mut items,
            pipe,
            "Docker".into(),
            "Build cache and untagged images",
            size,
            "docker system prune".into(),
        );
    }
    items
}

/// Docker Desktop listens on a pipe. A pipe has no time limit, so a thread waits for the answer.
#[cfg(windows)]
fn docker_reclaimable() -> Option<(u64, PathBuf)> {
    const PIPE: &str = r"\\.\pipe\docker_engine";
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let answer = || {
            let mut pipe = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(PIPE)
                .ok()?;
            pipe.write_all(b"GET /system/df HTTP/1.0\r\nHost: docker\r\n\r\n")
                .ok()?;
            let mut reply = Vec::new();
            // The other end closing the pipe reads as an error, after everything has arrived.
            let _ = pipe.take(32 << 20).read_to_end(&mut reply);
            parse_docker(&reply)
        };
        let _ = sender.send(answer());
    });
    let size = receiver
        .recv_timeout(std::time::Duration::from_secs(20))
        .ok()??;
    Some((size, PathBuf::from(PIPE)))
}

#[cfg(target_os = "macos")]
pub fn collect(progress: &Progress) -> Vec<Item> {
    let mut items = Vec::new();
    for (path, name, note, command) in [
        (
            "/Library/Developer/CoreSimulator/Volumes",
            "Simulator runtimes",
            "Those Xcode no longer uses",
            "xcrun simctl runtime delete unavailable",
        ),
        (
            "/Library/Developer/CoreSimulator/Caches",
            "Simulator caches",
            "Rebuilt when a simulator starts",
            "xcrun simctl delete unavailable",
        ),
    ] {
        let size = tree_size(path.into(), progress);
        push(&mut items, path.into(), name.into(), note, size, command.into());
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
    let own = home.join(".docker/run/docker.sock");
    let sockets = [own.to_str().unwrap_or_default(), "/var/run/docker.sock"];
    if let Some((size, socket)) = docker_reclaimable(&sockets) {
        push(
            &mut items,
            socket,
            "Docker".into(),
            "Build cache and untagged images",
            size,
            "docker system prune".into(),
        );
    }
    items
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn collect(progress: &Progress) -> Vec<Item> {
    let mut items = Vec::new();
    for (path, name, note, command) in [
        (
            "/var/cache/apt/archives",
            "apt packages",
            "Installers apt already used",
            "sudo apt clean",
        ),
        (
            "/var/log/journal",
            "System journal",
            "Keeps the latest 200 MB",
            "sudo journalctl --vacuum-size=200M",
        ),
        (
            "/var/crash",
            "Crash reports",
            "Dumps from apps that crashed",
            "sudo sh -c 'rm -f /var/crash/*'",
        ),
    ] {
        let size = tree_size(path.into(), progress);
        push(
            &mut items,
            path.into(),
            name.into(),
            note,
            size,
            command.into(),
        );
    }
    old_snaps(&mut items);
    if let Some((size, socket)) = docker_reclaimable(&["/var/run/docker.sock"]) {
        push(
            &mut items,
            socket,
            "Docker".into(),
            "Build cache and untagged images",
            size,
            "docker system prune".into(),
        );
    }
    items
}

fn push(
    items: &mut Vec<Item>,
    path: PathBuf,
    name: String,
    note: &str,
    size: u64,
    command: String,
) {
    if size < 1 << 20 {
        return;
    }
    items.push(Item {
        layer: Layer::System,
        path,
        name,
        note: note.to_string(),
        size,
        modified: 0,
        dev: 0,
        ino: 0,
        is_dir: true,
        selected: false,
        command: Some(command),
        parts: Vec::new(),
            snapshot: None,
    });
}

fn tree_size(path: PathBuf, progress: &Progress) -> u64 {
    let total = AtomicU64::new(0);
    // The previous Windows alone holds hundreds of thousands of files.
    let crew = Crew::new(vec![(path, 0)]);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                crew::step_back();
                crew.work(&progress.cancel, |(path, depth), found| {
                    for entry in sys::read_dir(&path).unwrap_or_default() {
                        if entry.is_dir && depth < MOST_DEPTH {
                            found.push((path.join(&entry.name), depth + 1));
                        } else if let Some(meta) = entry.meta().filter(|meta| !meta.is_dir) {
                            total.fetch_add(meta.bytes, Relaxed);
                        }
                    }
                });
            });
        }
    });
    total.into_inner()
}

/// Snap keeps the revision before the current one. Only `/snap/<name>/current` is in use.
#[cfg(all(unix, not(target_os = "macos")))]
fn old_snaps(items: &mut Vec<Item>) {
    let Ok(entries) = fs::read_dir("/var/lib/snapd/snaps") else {
        return;
    };
    for entry in entries.flatten() {
        let file = entry.file_name().to_string_lossy().into_owned();
        let Some((name, revision)) = file
            .strip_suffix(".snap")
            .and_then(|stem| stem.rsplit_once('_'))
        else {
            continue;
        };
        let plain = |text: &str| {
            !text.is_empty()
                && text
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        };
        let Ok(current) = fs::read_link(Path::new("/snap").join(name).join("current")) else {
            continue;
        };
        // The name ends up in a command, so it must not hold anything a shell reads.
        if !plain(name) || !plain(revision) || current == Path::new(revision) {
            continue;
        }
        let size = sys::identify(&entry.path()).map_or(0, |meta| meta.bytes);
        push(
            items,
            entry.path(),
            format!("Snap {name}"),
            "Revision that is no longer used",
            size,
            format!("sudo snap remove {name} --revision={revision}"),
        );
    }
}

#[cfg(unix)]
fn docker_reclaimable(sockets: &[&str]) -> Option<(u64, PathBuf)> {
    sockets.iter().find_map(|socket| {
        let mut stream = UnixStream::connect(socket).ok()?;
        stream
            .set_read_timeout(Some(Duration::from_secs(20)))
            .ok()?;
        stream
            .write_all(b"GET /system/df HTTP/1.0\r\nHost: docker\r\n\r\n")
            .ok()?;
        let mut reply = Vec::new();
        stream.take(32 << 20).read_to_end(&mut reply).ok()?;
        Some((parse_docker(&reply)?, PathBuf::from(socket)))
    })
}

/// What `docker system prune` frees: unused build cache and untagged, unused images.
pub fn parse_docker(reply: &[u8]) -> Option<u64> {
    let body = reply.windows(4).position(|window| window == b"\r\n\r\n")? + 4;
    let json: serde_json::Value = serde_json::from_slice(&reply[body..]).ok()?;
    let list = |key: &str| json[key].as_array().cloned().unwrap_or_default();
    let cache: u64 = list("BuildCache")
        .iter()
        .filter(|entry| entry["InUse"] != true && entry["Shared"] != true)
        .filter_map(|entry| entry["Size"].as_u64())
        .sum();
    let images: u64 = list("Images")
        .iter()
        .filter(|image| {
            image["Containers"].as_i64().unwrap_or(0) <= 0
                && image["RepoTags"]
                    .as_array()
                    .is_none_or(|tags| tags.iter().all(|tag| tag == "<none>:<none>"))
        })
        .filter_map(|image| {
            let shared = image["SharedSize"].as_i64().unwrap_or(0).max(0) as u64;
            Some(image["Size"].as_u64()?.saturating_sub(shared))
        })
        .sum();
    Some(cache + images)
}
