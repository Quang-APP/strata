"""Builds a throwaway home folder full of believable clutter, for screenshots and trying Strata.

usage: demo_home_windows.py <new folder> [scale]
Space is reserved with fallocate, so 30 GB takes a second and writes nothing.
Laid out like a home folder on Windows. Run the app on it with STRATA_HOME set to the folder.
"""
import os
import struct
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


def recycled(code, name, size, days):
    ending = os.path.splitext(name)[1]
    put(f"$Recycle.Bin/$R{code}{ending}", size, days)
    path = f"C:\\Users\\demo\\Desktop\\{name}\0"
    deleted = int((now - days * 86400 + 11644473600) * 10**7)
    note = struct.pack("<qqqI", 2, int(size), deleted, len(path)) + path.encode("utf-16-le")
    with open(os.path.join(root, f"$Recycle.Bin/$I{code}{ending}"), "wb") as file:
        file.write(note)


recycled("A1B2C3", "capture-raw-0912.mkv", 1.34 * GB, 41)
recycled("D4E5F6", "old-build.zip", 412 * MB, 63)
recycled("G7H8J9", "Kế hoạch cũ.docx", 96 * MB, 12)

LOCAL, ROAMING = "AppData/Local", "AppData/Roaming"
for path, size in [
    (f"{LOCAL}/Google/Chrome/User Data/Default/Cache/Cache_Data/a", 1.92 * GB),
    (f"{LOCAL}/Google/Chrome/User Data/Default/Code Cache/js/a", 344 * MB),
    (f"{LOCAL}/Google/Chrome/User Data/Default/Preferences", 1 * MB),
    (f"{LOCAL}/Microsoft/Edge/User Data/Default/Cache/Cache_Data/a", 268 * MB),
    (f"{LOCAL}/Microsoft/Edge/User Data/Default/Preferences", 1 * MB),
    (f"{LOCAL}/NVIDIA/DXCache/a", 610 * MB), (f"{LOCAL}/D3DSCache/a", 180 * MB),
    (f"{LOCAL}/CrashDumps/game.exe.4242.dmp", 740 * MB),
    (f"{LOCAL}/JetBrains/PhpStorm2026.2/caches/a", 905 * MB),
    (f"{LOCAL}/Godot/a", 88 * MB),
    (f"{ROAMING}/Slack/Cache/a", 388 * MB), (f"{ROAMING}/Slack/Local Storage/a", 1 * MB),
    (f"{ROAMING}/discord/Cache/a", 471 * MB), (f"{ROAMING}/discord/Local Storage/a", 1 * MB),
    (f"{ROAMING}/Code/CachedData/a", 262 * MB), (f"{ROAMING}/Code/Network/a", 1 * MB),
    (f"{LOCAL}/npm-cache/_cacache/a", 2.86 * GB), (".cargo/registry/src/a", 1.74 * GB),
    (".cargo/registry/cache/a", 402 * MB), (f"{LOCAL}/pip/cache/a", 610 * MB),
    (f"{LOCAL}/Composer/files/a", 733 * MB), (f"{LOCAL}/ms-playwright/a", 1.26 * GB),
    (f"{LOCAL}/pnpm/store/a", 1.05 * GB), (".nuget/packages/a", 518 * MB),
]:
    put(path, size)
for ix in range(40):
    put(f"{LOCAL}/Temp/leftover-{ix}/data", 31 * MB, 9)
    os.utime(os.path.join(root, f"{LOCAL}/Temp/leftover-{ix}"), (now - 9 * 86400,) * 2)
put(f"{LOCAL}/Temp/just-now.tmp", 12 * MB, 0)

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
    ("Win11_25H2_English_x64.iso", 6.2 * GB, 130), ("591.44-desktop-win11.exe", 398 * MB, 96),
    ("báo cáo tháng 9.pdf", 18 * MB, 88), ("領収書 2026-08.pdf", 6 * MB, 120),
    ("sound-pack-ocean.zip", 1.15 * GB, 71), ("invoice-draft.docx", 3 * MB, 5),
    ("Godot_v4.5-stable_win64.zip", 92 * MB, 104),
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
for folder in ["lab", "work", "games"]:
    for base, _, _ in os.walk(os.path.join(root, folder), topdown=False):
        newest = max((os.stat(os.path.join(base, n)).st_mtime for n in os.listdir(base)), default=now)
        os.utime(base, (newest, newest))
