#!/usr/bin/env python3
"""Regenerate the raster icons from assets/logo.svg.

Outputs (committed, so a normal build needs neither Edge nor Pillow):
  assets/icon.ico           multi-size Windows icon (exe, installer, shortcuts)
  assets/tray-logo-32.rgba  raw 32x32 RGBA base of the tray icon (status dots are drawn in code)

Needs Microsoft Edge or Chrome (to rasterise the SVG) and Pillow.
"""
import io
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent.parent
ASSETS = ROOT / "assets"
ICO_SIZES = [16, 20, 24, 32, 40, 48, 64, 128, 256]
TRAY_SIZE = 32
MASTER = 1024
PAD = 0.04  # fraction of the edge kept empty around the logo

BROWSERS = [
    r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe",
    r"C:\Program Files\Microsoft\Edge\Application\msedge.exe",
    r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
]


def find_browser() -> str:
    for path in BROWSERS:
        if Path(path).exists():
            return path
    sys.exit("Edge or Chrome not found (needed to rasterise the SVG)")


def render_master() -> Image.Image:
    """The logo centred on a transparent square, MASTER px wide."""
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        (tmp / "logo.svg").write_bytes((ASSETS / "logo.svg").read_bytes())
        pad = round(MASTER * PAD)
        (tmp / "page.html").write_text(
            "<!doctype html><html><body style='margin:0;background:transparent'>"
            f"<div style='width:{MASTER}px;height:{MASTER}px;padding:{pad}px;box-sizing:border-box'>"
            "<img src='logo.svg' style='width:100%;height:100%;object-fit:contain;display:block'>"
            "</div></body></html>",
            encoding="utf-8",
        )
        out = tmp / "master.png"
        subprocess.run(
            [
                find_browser(),
                "--headless=new",
                "--disable-gpu",
                "--hide-scrollbars",
                "--force-device-scale-factor=1",
                "--default-background-color=00000000",
                f"--window-size={MASTER},{MASTER + 200}",
                f"--screenshot={out}",
                (tmp / "page.html").as_uri(),
            ],
            check=True,
            timeout=120,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        img = Image.open(out).convert("RGBA")
        img.load()
    img = img.crop((0, 0, MASTER, MASTER))
    if img.getchannel("A").getextrema()[0] != 0:
        sys.exit("screenshot has no transparent pixels; the browser ignored the transparent background")
    return img


def png_bytes(img: Image.Image) -> bytes:
    buf = io.BytesIO()
    img.save(buf, format="PNG", optimize=True)
    return buf.getvalue()


def write_ico(path: Path, frames: list[tuple[int, bytes]]) -> None:
    header = struct.pack("<HHH", 0, 1, len(frames))
    offset = 6 + 16 * len(frames)
    entries, blobs = b"", b""
    for size, data in frames:
        dim = 0 if size >= 256 else size
        entries += struct.pack("<BBBBHHII", dim, dim, 0, 0, 1, 32, len(data), offset)
        blobs += data
        offset += len(data)
    path.write_bytes(header + entries + blobs)


def main() -> None:
    master = render_master()
    frames = [
        (s, png_bytes(master.resize((s, s), Image.LANCZOS))) for s in ICO_SIZES
    ]
    write_ico(ASSETS / "icon.ico", frames)
    tray = master.resize((TRAY_SIZE, TRAY_SIZE), Image.LANCZOS)
    (ASSETS / "tray-logo-32.rgba").write_bytes(tray.tobytes())
    print("icon.ico:", (ASSETS / "icon.ico").stat().st_size, "bytes;",
          "tray-logo-32.rgba:", TRAY_SIZE * TRAY_SIZE * 4, "bytes")


if __name__ == "__main__":
    main()
