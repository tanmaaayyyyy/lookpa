"""Draws the app icon: Buddy's face on deep purple, the same shapes and colours
as clients/windows/src/buddy.rs (a 90 x 90 grid).

    python clients/windows/packaging/make-icon.py            # writes lookpa.ico
    python clients/windows/packaging/make-icon.py big.png    # one 1024 px picture

Needs Pillow. Run it only to change the icon: lookpa.ico is committed.
"""

import io
import struct
import sys
from pathlib import Path

from PIL import Image, ImageDraw

SIZES = (16, 20, 24, 32, 40, 48, 64, 128, 256)
SMALL = 24  # up to here only the body and larger eyes: the rest would smudge
OVERSAMPLE = 8
LAVENDER, INK, WHITE, PINK = "#CDBBFF", "#2C2150", "#FFFFFF", "#FF8FA8"
BACK_TOP, BACK_BOTTOM = (0x6D, 0x4B, 0xD1), (0x3A, 0x22, 0x86)
CORNER = 0.22
BODY_START = (45.0, 24.0)
BODY = (
    ((64.0, 24.0), (73.0, 39.0), (73.0, 54.0)),
    ((73.0, 69.0), (62.0, 75.0), (45.0, 75.0)),
    ((28.0, 75.0), (17.0, 69.0), (17.0, 54.0)),
    ((17.0, 39.0), (26.0, 24.0), (45.0, 24.0)),
)


def cubic(a, b, c, d, n=48):
    for i in range(1, n + 1):
        t, u = i / n, 1 - i / n
        yield tuple(u**3 * a[j] + 3 * u * u * t * b[j] + 3 * u * t * t * c[j] + t**3 * d[j] for j in (0, 1))


def quad(a, b, c, n=32):
    for i in range(n + 1):
        t, u = i / n, 1 - i / n
        yield tuple(u * u * a[j] + 2 * u * t * b[j] + t * t * c[j] for j in (0, 1))


def body():
    points, at = [BODY_START], BODY_START
    for b, c, d in BODY:
        points += cubic(at, b, c, d)
        at = d
    return points


def background(n):
    column = Image.new("RGB", (1, n))
    for y in range(n):
        f = y / (n - 1)
        column.putpixel((0, y), tuple(round(a + (b - a) * f) for a, b in zip(BACK_TOP, BACK_BOTTOM, strict=True)))
    mask = Image.new("L", (n, n))
    ImageDraw.Draw(mask).rounded_rectangle((0, 0, n - 1, n - 1), CORNER * n, fill=255)
    out = column.resize((n, n)).convert("RGBA")
    out.putalpha(mask)
    return out


def icon(size):
    n = size * OVERSAMPLE
    img = background(n)
    d = ImageDraw.Draw(img)
    small = size <= SMALL
    shape = body()
    xs, ys = [p[0] for p in shape], [p[1] for p in shape]
    k = n * (0.84 if small else 0.76) / max(max(xs) - min(xs), max(ys) - min(ys))
    mx, my = (max(xs) + min(xs)) / 2, (max(ys) + min(ys)) / 2

    def at(p):
        return (n / 2 + (p[0] - mx) * k, n / 2 + (p[1] - my) * k)

    def dot(cx, cy, rx, ry, color):
        x, y = at((cx, cy))
        d.ellipse((x - rx * k, y - ry * k, x + rx * k, y + ry * k), fill=color)

    d.polygon([at(p) for p in shape], fill=LAVENDER)
    if small:
        for cx in (33.0, 57.0):
            dot(cx, 51.0, 7.6, 9.2, INK)
            dot(cx + 2.6, 47.2, 3.2, 3.2, WHITE)
    else:
        for cx in (27.0, 63.0):
            dot(cx, 58.0, 5.5, 3.2, PINK)
        for cx in (35.0, 55.0):
            dot(cx, 50.0, 6.8, 6.8, INK)
            dot(cx + 2.3, 47.6, 2.7, 2.7, WHITE)
            dot(cx - 2.2, 52.6, 1.2, 1.2, WHITE)
        for a, b, c in (((40, 60), (42.5, 64), (45, 60)), ((45, 60), (47.5, 64), (50, 60))):
            for p in quad(a, b, c):
                dot(*p, 1.1, 1.1, INK)
    return img.resize((size, size), Image.LANCZOS)


def write_ico(path):
    """Every size drawn for itself, stored as PNG (Windows Vista and later)."""
    pictures = []
    for size in SIZES:
        data = io.BytesIO()
        icon(size).save(data, "PNG", optimize=True)
        pictures.append(data.getvalue())
    offset = 6 + 16 * len(SIZES)
    head = struct.pack("<HHH", 0, 1, len(SIZES))
    for size, data in zip(SIZES, pictures, strict=True):
        head += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    Path(path).write_bytes(head + b"".join(pictures))


if __name__ == "__main__":
    if len(sys.argv) > 1:
        icon(1024).save(sys.argv[1])
    else:
        write_ico(Path(__file__).with_name("lookpa.ico"))
