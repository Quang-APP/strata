"""Builds a throwaway home folder full of believable clutter, for screenshots and trying Strata.

usage: demo_home.py <new folder> [scale]
Space is reserved with fallocate, so 30 GB takes a second and writes nothing.
Run the app on it with: HOME=<new folder> strata
"""
import os
import sys
import time

root = os.path.abspath(sys.argv[1])
os.makedirs(root)
MB = 10**6
GB = 10**9
SCALE = float(sys.argv[2]) if len(sys.argv) > 2 else 0.5
now = time.time()


def put(path, size, days=1):
    full = os.path.join(root, path)
    os.makedirs(os.path.dirname(full), exist_ok=True)
    fd = os.open(full, os.O_CREAT | os.O_WRONLY, 0o644)
    if size:
        os.posix_fallocate(fd, 0, max(1, int(size * SCALE)))
    os.close(fd)
    then = now - days * 86400
    os.utime(full, (then, then))


def trash(name, size, days):
    put(f".local/share/Trash/files/{name}", size, days)
    put(f".local/share/Trash/info/{name}.trashinfo", 120, days)


trash("capture-raw-0912.mkv", 1.34 * GB, 41)
trash("old-build.zip", 412 * MB, 63)
trash("Screenshots 2025", 96 * MB, 12)

for app, size in [
    ("google-chrome", 1.92 * GB), ("thumbnails", 344 * MB), ("mesa_shader_cache_db", 210 * MB),
    ("mozilla", 268 * MB), ("spotify", 1.1 * GB), ("JetBrains", 905 * MB), ("nvidia", 180 * MB),
    ("tracker3", 74 * MB), ("fontconfig", 4 * MB),
]:
    put(f".cache/{app}/data", size)
for app, size in [("Slack", 388 * MB), ("discord", 471 * MB), ("Code", 262 * MB)]:
    put(f".config/{app}/Cache/data", size)
    put(f".config/{app}/settings.json", 20000)
put(".var/app/com.obsproject.Studio/cache/data", 58 * MB)

for path, size in [
    (".npm/_cacache/a", 2.86 * GB), (".cargo/registry/src/a", 1.74 * GB),
    (".cargo/registry/cache/a", 402 * MB), (".cache/pip/a", 610 * MB),
    (".cache/composer/a", 733 * MB), (".cache/ms-playwright/a", 1.26 * GB),
    ("go/pkg/mod/a", 518 * MB), (".cache/huggingface/a", 4.1 * GB),
    (".local/share/pnpm/store/a", 1.05 * GB),
]:
    put(path, size)

for project, marker, build, size, days in [
    ("work/roster-api", "composer.json", "vendor", 312 * MB, 1),
    ("work/roster-api", "package.json", "node_modules", 644 * MB, 1),
    ("work/billing-legacy", "composer.json", "vendor", 288 * MB, 210),
    ("work/billing-legacy", "package.json", "node_modules", 1.02 * GB, 210),
    ("games/spellgame", "project.godot", ".godot", 1.48 * GB, 3),
    ("games/jam-2025", "project.godot", ".godot", 742 * MB, 160),
    ("lab/ray-tracer", "Cargo.toml", "target", 3.31 * GB, 95),
    ("lab/tiny-shell", "Cargo.toml", "target", 1.17 * GB, 44),
    ("lab/landing-page", "package.json", "node_modules", 498 * MB, 77),
    ("lab/landing-page", "package.json", ".next", 204 * MB, 77),
]:
    put(f"{project}/{build}/data", size, days)
    put(f"{project}/{marker}", 900, days)
    put(f"{project}/src/main", 14 * MB, days)

for name, size, days in [
    ("ubuntu-24.04-desktop-amd64.iso", 6.2 * GB, 130), ("nvidia-driver-580.run", 398 * MB, 96),
    ("báo cáo tháng 9.pdf", 18 * MB, 88), ("領収書 2026-08.pdf", 6 * MB, 120),
    ("sound-pack-ocean.zip", 1.15 * GB, 71), ("invoice-draft.docx", 3 * MB, 5),
    ("godot-4.5-linux.zip", 92 * MB, 104),
]:
    put(f"Downloads/{name}", size, days)
for name, size, days in [
    ("Videos/devlog-07-raw.mkv", 3.9 * GB, 34), ("Videos/devlog-06-raw.mkv", 3.2 * GB, 62),
    ("Videos/trailer-master.mov", 1.7 * GB, 118), ("backups/phone-2025.tar", 2.8 * GB, 380),
    ("lab/datasets/ocean-tiles.bin", 860 * MB, 200),
]:
    put(name, size, days)
put("Pictures/2025/album", 2.3 * GB, 60)
put("Documents/notes", 210 * MB, 9)
put(".local/share/Steam/steamapps/common/game/data", 2.6 * GB, 20)
for folder in ["lab", "work", "games"]:
    for base, _, _ in os.walk(os.path.join(root, folder), topdown=False):
        newest = max((os.stat(os.path.join(base, n)).st_mtime for n in os.listdir(base)), default=now)
        os.utime(base, (newest, newest))
