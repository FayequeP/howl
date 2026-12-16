#!/usr/bin/env python3
"""Regenerate every raster file in assets/brand from the SVG masters in svg/.

Requires rsvg-convert (librsvg 2.50 or later) on PATH and Pillow.
Run from any directory:  python3 assets/brand/export.py
"""
import io
import shutil
import struct
import subprocess
import sys
from pathlib import Path

from PIL import Image

ROOT = Path(__file__).resolve().parent
SVG = ROOT / "svg"
PNG = ROOT / "png"
WIN = ROOT / "windows"

# Which master draws each pixel size. Sizes up to 24 px use the hand-placed
# pixel masters, 32 and 40 px use the simplified vector, 48 px and up use the
# full mark with its cream keyline. Below 48 px there is no room for the
# keyline, so the fur turns slate inside an ink outline and the icon still
# reads on a dark taskbar; the "-ink" masters keep ink fur for light taskbars.
APP_ICON = {
    16: "icon/wolf-16px.svg",
    20: "icon/wolf-20px.svg",
    24: "icon/wolf-24px.svg",
    32: "icon/wolf-small.svg",
    40: "icon/wolf-small.svg",
    48: "wolf-mark-on-dark.svg",
    64: "wolf-mark-on-dark.svg",
    256: "wolf-mark-on-dark.svg",
}
TRAY = {
    "light": {16: "icon/wolf-16px-ink.svg", 20: "icon/wolf-20px-ink.svg",
              24: "icon/wolf-24px-ink.svg", 32: "icon/wolf-small-ink.svg"},
    "dark": {16: "icon/wolf-16px.svg", 20: "icon/wolf-20px.svg",
             24: "icon/wolf-24px.svg", 32: "icon/wolf-small.svg"},
}
STATES = ["idle", "listening", "working", "targeting", "asking", "done", "not-confirmed",
          "stopped", "error"]
# The overlay draws the companion at this size from raw RGBA files, so it needs
# no image decoder.
OVERLAY_COMPANION = 96
OVERLAY_CURSOR = 64
# Inno Setup 6.7 wizard images, (width, height), smallest first. The side image
# keeps Inno's 164:314 shape and the header image is square; Inno picks the size
# closest to what the display needs.
WIZARD_IMAGE = [(202, 386), (269, 515), (336, 643), (430, 824)]
WIZARD_SMALL_IMAGE = [(58, 58), (77, 77), (97, 97), (124, 124)]
INK = (0x1F, 0x1E, 0x22)
WHITE = (0xFF, 0xFF, 0xFF)
# Cursor hotspot (x, y) in pixels from the top-left, per exported size.
CURSOR_HOTSPOT = {32: (2, 2), 48: (3, 3), 64: (4, 4)}


def render(svg, width, height=None):
    out = subprocess.run(
        ["rsvg-convert", "--width", str(width), "--height", str(height or width),
         "--keep-aspect-ratio", str(SVG / svg)],
        check=True, capture_output=True).stdout
    image = Image.open(io.BytesIO(out)).convert("RGBA")
    if height is None and image.size != (width, width):
        canvas = Image.new("RGBA", (width, width))
        canvas.alpha_composite(image, ((width - image.width) // 2, (width - image.height) // 2))
        image = canvas
    return image


def check_clear_edges(image, name):
    """Fail if any opaque pixel touches the image edge, which means the box clips the art."""
    alpha = image.getchannel("A")
    w, h = image.size
    edges = [alpha.crop(box) for box in ((0, 0, w, 1), (0, h - 1, w, h), (0, 0, 1, h), (w - 1, 0, w, h))]
    if any(edge.getextrema()[1] > 0 for edge in edges):
        sys.exit(f"{name}: art touches the edge of the exported image; widen its viewBox")


def save_png(image, path):
    path.parent.mkdir(parents=True, exist_ok=True)
    image.save(path, optimize=True)


def dib(image):
    """32-bit BGRA bitmap entry with an AND mask, as classic ICO readers expect."""
    w, h = image.size
    header = struct.pack("<IiiHHIIiiII", 40, w, h * 2, 1, 32, 0, 0, 0, 0, 0, 0)
    rows = []
    for y in range(h - 1, -1, -1):
        row = bytearray()
        for x in range(w):
            r, g, b, a = image.getpixel((x, y))
            row += bytes((b, g, r, a))
        rows.append(bytes(row))
    stride = ((w + 31) // 32) * 4
    mask = b"".join(
        bytes(_mask_row(image, y, w, stride)) for y in range(h - 1, -1, -1))
    return header + b"".join(rows) + mask


def _mask_row(image, y, w, stride):
    row = bytearray(stride)
    for x in range(w):
        if image.getpixel((x, y))[3] == 0:
            row[x // 8] |= 0x80 >> (x % 8)
    return row


def write_ico(frames, path):
    """frames: {size: RGBA image}. 256 px is stored as PNG, smaller sizes as DIB."""
    blobs = []
    for size in sorted(frames):
        image = frames[size]
        if size >= 256:
            buffer = io.BytesIO()
            image.save(buffer, format="PNG", optimize=True)
            blobs.append((size, buffer.getvalue()))
        else:
            blobs.append((size, dib(image)))
    offset = 6 + 16 * len(blobs)
    data = struct.pack("<HHH", 0, 1, len(blobs))
    for size, blob in blobs:
        edge = 0 if size >= 256 else size
        data += struct.pack("<BBBBHHII", edge, edge, 0, 0, 1, 32, len(blob), offset)
        offset += len(blob)
    data += b"".join(blob for _, blob in blobs)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)


def save_rgba(image, path):
    """Straight (not premultiplied) RGBA rows, top row first, for the overlay."""
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(image.tobytes())


def wizard_bitmap(svg, size, background, art_width):
    """A 24-bit BMP of the master centred on a solid background, as Inno Setup expects."""
    width, height = size
    art = render(svg, round(width * art_width))
    canvas = Image.new("RGBA", size, background + (255,))
    canvas.alpha_composite(art, ((width - art.width) // 2, (height - art.height) // 2))
    return canvas.convert("RGB")


def main():
    if shutil.which("rsvg-convert") is None:
        sys.exit("rsvg-convert not found: install librsvg (apt install librsvg2-bin, brew install librsvg)")

    app = {size: render(svg, size) for size, svg in APP_ICON.items()}
    write_ico(app, WIN / "app-icon.ico")
    for size, image in app.items():
        save_png(image, WIN / "app-icon" / f"app-icon-{size}.png")

    for theme, sizes in TRAY.items():
        frames = {size: render(svg, size) for size, svg in sizes.items()}
        write_ico(frames, WIN / f"tray-{theme}.ico")
        for size, image in frames.items():
            save_png(image, WIN / "tray" / f"tray-{theme}-{size}.png")

    for size in CURSOR_HOTSPOT:
        save_png(render("cursor.svg", size), WIN / f"cursor-{size}.png")
    save_rgba(render("cursor.svg", OVERLAY_CURSOR), WIN / f"cursor-{OVERLAY_CURSOR}.rgba")

    for state in STATES:
        for size in (48, 72, 96):
            save_png(render(f"companion/companion-{state}.svg", size),
                     PNG / "companion" / f"companion-{state}-{size}.png")
        save_rgba(render(f"companion/companion-{state}.svg", OVERLAY_COMPANION),
                  WIN / "companion" / f"companion-{state}-{OVERLAY_COMPANION}.rgba")

    installer = WIN / "installer"
    installer.mkdir(exist_ok=True)
    for width, height in WIZARD_IMAGE:
        wizard_bitmap("wolf-mark-on-dark.svg", (width, height), INK, 0.72).save(
            installer / f"wizard-image-{width}x{height}.bmp")
    for width, height in WIZARD_SMALL_IMAGE:
        wizard_bitmap("wolf-mark.svg", (width, height), WHITE, 0.9).save(
            installer / f"wizard-small-image-{width}x{height}.bmp")

    save_png(render("wolf-mark.svg", 512), PNG / "wolf-mark-512.png")
    save_png(render("wolf-mark-on-dark.svg", 512), PNG / "wolf-mark-on-dark-512.png")
    for name in ("wolf-profile", "wolf-profile-on-dark", "wordmark", "wordmark-on-dark",
                 "lockup", "lockup-on-dark"):
        image = render(f"{name}.svg", 1200, 1200)
        if name.startswith(("wordmark", "lockup")):
            check_clear_edges(image, f"{name}.svg")
        save_png(image, PNG / f"{name}.png")


if __name__ == "__main__":
    main()
