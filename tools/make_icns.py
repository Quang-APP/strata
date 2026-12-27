"""Writes packaging/macos/strata.icns from assets/icons/strata.svg. Needs rsvg-convert or ImageMagick.

usage: make_icns.py
"""
import pathlib
import shutil
import struct
import subprocess

root = pathlib.Path(__file__).resolve().parent.parent
svg = root / "assets/icons/strata.svg"


def png(size):
    # The plate of a Mac icon leaves a tenth of the square free on each side.
    inner = round(size * 0.82)
    if shutil.which("rsvg-convert"):
        picture = subprocess.check_output(["rsvg-convert", "-w", str(inner), "-h", str(inner), str(svg)])
        source = ["png:-"]
    else:
        picture = None
        source = ["-background", "none", "-density", "600", str(svg), "-resize", f"{inner}x{inner}"]
    return subprocess.run(
        ["convert", *source, "-background", "none", "-gravity", "center", "-extent", f"{size}x{size}", "png32:-"],
        input=picture, stdout=subprocess.PIPE, check=True,
    ).stdout


kinds = [("ic11", 32), ("ic12", 64), ("ic07", 128), ("ic13", 256), ("ic08", 256), ("ic14", 512), ("ic09", 512), ("ic10", 1024)]
made = {size: png(size) for size in {size for _, size in kinds}}
body = b"".join(kind.encode() + struct.pack(">I", len(made[size]) + 8) + made[size] for kind, size in kinds)
(root / "packaging/macos/strata.icns").write_bytes(b"icns" + struct.pack(">I", len(body) + 8) + body)
