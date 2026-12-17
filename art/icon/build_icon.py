#!/usr/bin/env python3
"""Rebuild the QuackTail app icon from the SVG sources.

  quacktail.svg        -> 48, 64, 128, 256 px (and the 1024 px preview PNG)
  quacktail-small.svg  -> 16, 24, 32 px (simplified so it stays readable)

Writes art/icon/png/quacktail-<size>.png and src/Icons/QuackTail.ico.
Needs Python 3 with Pillow, and Google Chrome (or Chromium) for SVG rendering.
Set CHROME=/path/to/chrome if it is not found automatically.
"""
import io
import os
import shutil
import struct
import subprocess
import sys
import tempfile

from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
REPO = os.path.dirname(os.path.dirname(HERE))
RENDER = 1024
SMALL_SIZES = (16, 24, 32)
LARGE_SIZES = (48, 64, 128, 256)


def find_chrome():
    candidates = [
        os.environ.get("CHROME"),
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"C:\Program Files (x86)\Google\Chrome\Application\chrome.exe",
        shutil.which("google-chrome"),
        shutil.which("chromium"),
        shutil.which("chrome"),
    ]
    for c in candidates:
        if c and os.path.exists(c):
            return c
    sys.exit("Chrome not found; set CHROME=/path/to/chrome")


def render_svg(chrome, svg_path, out_png, tmp):
    with open(svg_path, encoding="utf-8") as f:
        svg = f.read()
    html = os.path.join(tmp, "render.html")
    with open(html, "w", encoding="utf-8") as f:
        f.write(
            "<!DOCTYPE html><html><head><style>html,body{margin:0;background:transparent}"
            f"svg{{display:block;width:{RENDER}px;height:{RENDER}px}}</style></head><body>{svg}</body></html>"
        )
    subprocess.run(
        [chrome, "--headless=new", "--disable-gpu", "--hide-scrollbars",
         "--default-background-color=00000000", "--force-device-scale-factor=1",
         f"--window-size={RENDER},{RENDER}", f"--screenshot={out_png}", "file://" + html],
        check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    return Image.open(out_png).convert("RGBA").crop((0, 0, RENDER, RENDER))


def main():
    chrome = find_chrome()
    png_dir = os.path.join(HERE, "png")
    os.makedirs(png_dir, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        large = render_svg(chrome, os.path.join(HERE, "quacktail.svg"), os.path.join(tmp, "large.png"), tmp)
        small = render_svg(chrome, os.path.join(HERE, "quacktail-small.svg"), os.path.join(tmp, "small.png"), tmp)

    large.save(os.path.join(png_dir, f"quacktail-{RENDER}.png"))
    frames = []
    for size in SMALL_SIZES + LARGE_SIZES:
        source = small if size in SMALL_SIZES else large
        frame = source.resize((size, size), Image.LANCZOS)
        frame.save(os.path.join(png_dir, f"quacktail-{size}.png"))
        frames.append(frame)

    ico = os.path.join(REPO, "src", "Icons", "QuackTail.ico")
    write_ico(ico, frames)
    print("wrote", ico)


def bmp_entry(img):
    """32-bit BMP icon entry (BITMAPINFOHEADER + bottom-up BGRA rows + AND mask)."""
    w, h = img.size
    header = struct.pack("<IiiHHIIiiII", 40, w, h * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    px = img.load()
    rows = bytearray()
    for y in range(h - 1, -1, -1):
        for x in range(w):
            r, g, b, a = px[x, y]
            rows += bytes((b, g, r, a))
    mask_stride = ((w + 31) // 32) * 4
    mask = bytearray()
    for y in range(h - 1, -1, -1):
        row = bytearray(mask_stride)
        for x in range(w):
            if px[x, y][3] == 0:
                row[x // 8] |= 0x80 >> (x % 8)
        mask += row
    return header + bytes(rows) + bytes(mask)


def write_ico(path, frames):
    """Classic layout: BMP entries for the small sizes (works everywhere), PNG for 256 px."""
    blobs = []
    for img in frames:
        if img.width >= 256:
            buf = io.BytesIO()
            img.save(buf, format="PNG", optimize=True)
            blobs.append(buf.getvalue())
        else:
            blobs.append(bmp_entry(img))
    out = bytearray(struct.pack("<HHH", 0, 1, len(frames)))
    offset = 6 + 16 * len(frames)
    for img, blob in zip(frames, blobs):
        dim = lambda v: 0 if v >= 256 else v
        out += struct.pack("<BBBBHHII", dim(img.width), dim(img.height), 0, 0, 1, 32, len(blob), offset)
        offset += len(blob)
    for blob in blobs:
        out += blob
    with open(path, "wb") as f:
        f.write(out)


if __name__ == "__main__":
    main()
