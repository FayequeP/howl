#!/usr/bin/env python3
"""Set the wordmark and the lockup for a product name without redrawing the mark.

    pip install fonttools uharfbuzz
    python3 assets/brand/wordmark.py --word Howl --font Poppins-BoldItalic.ttf

Writes svg/wordmark.svg, svg/wordmark-on-dark.svg, svg/lockup.svg and
svg/lockup-on-dark.svg. Run export.py afterwards to refresh the PNG copies.
Poppins is licensed under the SIL Open Font License 1.1 and is available from
https://github.com/google/fonts/tree/main/ofl/poppins.
"""
import argparse
import re
from xml.sax.saxutils import escape
from pathlib import Path

import uharfbuzz as hb
from fontTools.pens.boundsPen import BoundsPen
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen
from fontTools.ttLib import TTFont

SVG = Path(__file__).resolve().parent / "svg"
INK, CREAM, ORANGE = "#1F1E22", "#F0EBE4", "#CC5120"
CAP = 100           # cap height in SVG units; everything below is relative to it
TRACKING = -10      # thousandths of an em
MARK_HEIGHT = 2.0   # mark height in cap heights
GAP = 0.4           # space between mark and word, in cap heights
CLEAR = 0.5         # clear space around the lockup, in cap heights


def fmt(value):
    return f"{round(value, 1):g}"


def set_word(word, font_path, color):
    """Outline WORD followed by an orange round full stop.

    Returns (svg, ink) where ink is the measured (xmin, ymin, xmax, ymax) of every
    glyph and the dot, so boxes fit ascenders, descenders and i dots.
    """
    font_file = TTFont(font_path)
    glyphs = font_file.getGlyphSet()
    order = font_file.getGlyphOrder()
    upm = font_file["head"].unitsPerEm
    scale = CAP / font_file["OS/2"].sCapHeight

    face = hb.Face(hb.Blob.from_file_path(str(font_path)))
    buffer = hb.Buffer()
    buffer.add_str(word + ".")
    buffer.guess_segment_properties()
    hb.shape(hb.Font(face), buffer, {"kern": True, "liga": True})

    letters, dot = [], ""
    x = 0.0
    xmin = ymin = float("inf")
    xmax = ymax = float("-inf")
    last = len(buffer.glyph_infos) - 1
    for index, (info, pos) in enumerate(zip(buffer.glyph_infos, buffer.glyph_positions)):
        name = order[info.codepoint]
        transform = (scale, 0, 0, -scale, (x + pos.x_offset) * scale, CAP - pos.y_offset * scale)
        bounds = BoundsPen(glyphs)
        glyphs[name].draw(TransformPen(bounds, transform))
        if bounds.bounds:
            x0, y0, x1, y1 = bounds.bounds
            if index == last:
                radius = (y1 - y0) / 2
                cx = (x0 + x1) / 2
                dot = (f'<circle id="accent-dot" cx="{fmt(cx)}" cy="{fmt(CAP - radius)}" '
                       f'r="{fmt(radius)}" fill="{ORANGE}"/>')
                x0, x1 = cx - radius, cx + radius
                y0, y1 = CAP - 2 * radius, CAP
            else:
                pen = SVGPathPen(glyphs, ntos=fmt)
                glyphs[name].draw(TransformPen(pen, transform))
                letters.append(f'<path d="{pen.getCommands()}"/>')
            xmin, ymin = min(xmin, x0), min(ymin, y0)
            xmax, ymax = max(xmax, x1), max(ymax, y1)
        x += pos.x_advance + TRACKING * upm / 1000
    svg = f'<g id="word" fill="{color}">{"".join(letters)}</g>{dot}'
    return svg, (xmin, ymin, xmax, ymax)


def read_mark(name):
    text = (SVG / name).read_text()
    box = [float(v) for v in re.search(r'viewBox="([^"]+)"', text).group(1).split()]
    body = re.search(r"<svg[^>]*>(.*)</svg>", text, re.S).group(1)
    body = re.sub(r"<title>.*?</title>", "", body, flags=re.S).strip()
    return body, box


def check_inside(name, ink, box, margin):
    """Fail loudly if any ink would touch or cross the edge of the viewBox."""
    x, y, w, h = box
    xmin, ymin, xmax, ymax = ink
    gaps = (xmin - x, ymin - y, x + w - xmax, y + h - ymax)
    if min(gaps) < margin - 1e-6:
        raise SystemExit(f"{name}: ink comes within {min(gaps):.2f} units of the edge "
                         f"(needs {margin}); box {box}, ink {ink}")


def write(name, body, box, title, width=None):
    x, y, w, h = box
    width = width or w
    height = width * h / w
    (SVG / name).write_text(
        f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{fmt(x)} {fmt(y)} {fmt(w)} {fmt(h)}" '
        f'width="{fmt(width)}" height="{fmt(height)}">\n<title>{escape(title)}</title>\n{body}\n</svg>\n')


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    parser.add_argument("--word", required=True)
    parser.add_argument("--font", required=True, type=Path, help="Poppins-BoldItalic.ttf")
    args = parser.parse_args()

    for suffix, color in (("", INK), ("-on-dark", CREAM)):
        word, (x0, y0, x1, y1) = set_word(args.word, args.font, color)
        pad = 0.08 * CAP
        box = (x0 - pad, y0 - pad, x1 - x0 + 2 * pad, y1 - y0 + 2 * pad)
        check_inside(f"wordmark{suffix}.svg", (x0, y0, x1, y1), box, pad)
        write(f"wordmark{suffix}.svg", word, box, f"{args.word} wordmark")

        mark, (mx, my, mw, mh) = read_mark(f"wolf-profile{suffix}.svg")
        scale = MARK_HEIGHT * CAP / mh
        mark_w = mw * scale
        top = CAP / 2 - MARK_HEIGHT * CAP / 2
        word_x = mark_w + GAP * CAP - x0
        body = (f'<g id="mark" transform="translate({fmt(-mx * scale)} {fmt(top - my * scale)}) '
                f'scale({scale:.5f})">\n{mark}\n</g>\n'
                f'<g id="wordmark" transform="translate({fmt(word_x)} 0)">{word}</g>')
        clear = CLEAR * CAP
        ink = (0, min(top, y0), mark_w + GAP * CAP + (x1 - x0), max(top + MARK_HEIGHT * CAP, y1))
        box = (ink[0] - clear, ink[1] - clear, ink[2] - ink[0] + 2 * clear, ink[3] - ink[1] + 2 * clear)
        check_inside(f"lockup{suffix}.svg", ink, box, clear)
        write(f"lockup{suffix}.svg", body, box, f"{args.word} lockup", width=640)


if __name__ == "__main__":
    main()
