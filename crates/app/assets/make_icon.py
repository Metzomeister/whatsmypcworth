"""Draws the application icon: a chip with a price-tag corner on the accent-blue tile.

Run from anywhere:  py crates/app/assets/make_icon.py
Writes, next to this script:
  app.ico       16, 24, 32, 48, 64 and 256 px (PNG-compressed entries, embedded into the exe)
  icon-128.png  the window / taskbar icon (eframe ViewportBuilder::with_icon)
  icon-preview.png  all sizes side by side on light and dark backgrounds (for checking only)

Pure Python (no Pillow): every pixel is supersampled against a few analytic shapes.
"""

import os
import struct
import zlib

HERE = os.path.dirname(os.path.abspath(__file__))

# Accent colours of the UI (theme.rs): light-mode accent and dark-mode accent.
TOP = (0x4A, 0x80, 0xF5)
BOTTOM = (0x24, 0x55, 0xD0)
WHITE = (0xFF, 0xFF, 0xFF)
DIE = (0xDC, 0xE7, 0xFF)


def rounded_rect(x, y, x0, y0, x1, y1, r):
    """True when (x, y) lies inside the rounded rectangle."""
    if x < x0 or x > x1 or y < y0 or y > y1:
        return False
    cx = min(max(x, x0 + r), x1 - r)
    cy = min(max(y, y0 + r), y1 - r)
    return (x - cx) ** 2 + (y - cy) ** 2 <= r * r


def capsule(x, y, ax, ay, bx, by, r):
    """True when (x, y) lies within r of the segment a-b."""
    dx, dy = bx - ax, by - ay
    t = ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy)
    t = min(max(t, 0.0), 1.0)
    px, py = ax + t * dx, ay + t * dy
    return (x - px) ** 2 + (y - py) ** 2 <= r * r


def geometry(size):
    """Shape parameters; small icons get fewer, thicker pins so they stay readable."""
    small = size <= 24
    body = (0.25, 0.25, 0.75, 0.75)
    cut = 0.15  # the price-tag corner (top right): x - y offset of the 45 degree cut line
    if small:
        pins = [0.40, 0.60]
        pin_r = 0.045
    else:
        pins = [0.36, 0.50, 0.64]
        pin_r = 0.032
    return {
        "small": small,
        "body": body,
        "cut": cut,
        "pins": pins,
        "pin_r": pin_r,
        "pin_len": 0.11,
        "hole": (0.623, 0.377, 0.045 if small else 0.035),
        "die": None if small else (0.34, 0.43, 0.60, 0.66),
    }


def in_body(x, y, g):
    x0, y0, x1, y1 = g["body"]
    if not rounded_rect(x, y, x0, y0, x1, y1, 0.05):
        return False
    # Cut off the top-right corner along a 45 degree line, like a price tag.
    return (x - x1) - (y - y0) < -g["cut"]


def in_pins(x, y, g):
    x0, y0, x1, y1 = g["body"]
    r, length = g["pin_r"], g["pin_len"]
    top_end = x1 - g["cut"]  # where the cut meets the top edge
    right_start = y0 + g["cut"]  # where the cut meets the right edge
    for p in g["pins"]:
        # bottom and left: all pins
        if capsule(x, y, p, y1, p, y1 + length, r) or capsule(x, y, x0 - length, p, x0, p, r):
            return True
        # top and right: only pins clear of the cut corner
        if p + r < top_end - 0.02 and capsule(x, y, p, y0 - length, p, y0, r):
            return True
        if p - r > right_start + 0.02 and capsule(x, y, x1, p, x1 + length, p, r):
            return True
    return False


def sample(x, y, g):
    """Colour (r, g, b, a) of one sub-sample at normalised coordinates."""
    if not rounded_rect(x, y, 0.03, 0.03, 0.97, 0.97, 0.21):
        return None
    t = min(max((y - 0.03) / 0.94, 0.0), 1.0)
    bg = tuple(round(a + (b - a) * t) for a, b in zip(TOP, BOTTOM))
    hx, hy, hr = g["hole"]
    if in_body(x, y, g):
        if (x - hx) ** 2 + (y - hy) ** 2 <= hr * hr:
            return bg
        die = g["die"]
        if die and rounded_rect(x, y, die[0], die[1], die[2], die[3], 0.03):
            return DIE
        return WHITE
    if in_pins(x, y, g):
        return WHITE
    return bg


def render(size):
    g = geometry(size)
    n = 8 if size <= 64 else 4  # sub-samples per axis
    rows = bytearray()
    for py in range(size):
        rows.append(0)  # PNG filter: none
        for px in range(size):
            acc = [0, 0, 0, 0]
            for sy in range(n):
                for sx in range(n):
                    c = sample((px + (sx + 0.5) / n) / size, (py + (sy + 0.5) / n) / size, g)
                    if c is not None:
                        acc[0] += c[0]
                        acc[1] += c[1]
                        acc[2] += c[2]
                        acc[3] += 1
            cover = acc[3]
            if cover == 0:
                rows += b"\0\0\0\0"
            else:
                rows += bytes((round(acc[0] / cover), round(acc[1] / cover), round(acc[2] / cover),
                               round(255 * cover / (n * n))))
    return size, bytes(rows)


def png(size, rows):
    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    header = struct.pack(">IIBBBBB", size, size, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows, 9)) + chunk(b"IEND", b"")


def ico(entries):
    out = struct.pack("<HHH", 0, 1, len(entries))
    offset = 6 + 16 * len(entries)
    for size, data in entries:
        out += struct.pack("<BBBBHHII", size % 256, size % 256, 0, 0, 1, 32, len(data), offset)
        offset += len(data)
    return out + b"".join(data for _, data in entries)


def preview(images):
    """All sizes side by side, once on white and once on a dark background."""
    width = sum(s for s, _ in images) + 16 * (len(images) + 1)
    height = 2 * (256 + 32)
    canvas = [[(255, 255, 255) if y < height // 2 else (0x1E, 0x1F, 0x22) for _ in range(width)] for y in range(height)]
    for band in range(2):
        x = 16
        for size, rows in images:
            y0 = band * (height // 2) + 16
            stride = 1 + 4 * size
            for y in range(size):
                for xx in range(size):
                    i = y * stride + 1 + 4 * xx
                    r, gg, b, a = rows[i : i + 4]
                    br, bgc, bb = canvas[y0 + y][x + xx]
                    canvas[y0 + y][x + xx] = (
                        (r * a + br * (255 - a)) // 255,
                        (gg * a + bgc * (255 - a)) // 255,
                        (b * a + bb * (255 - a)) // 255,
                    )
            x += size + 16
    raw = bytearray()
    for row in canvas:
        raw.append(0)
        for r, gg, b in row:
            raw += bytes((r, gg, b))

    def chunk(tag, data):
        return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data) & 0xFFFFFFFF)

    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(b"IEND", b"")


def main():
    sizes = [16, 24, 32, 48, 64, 256]
    images = [render(s) for s in sizes]
    entries = [(s, png(s, rows)) for s, rows in images]
    with open(os.path.join(HERE, "app.ico"), "wb") as f:
        f.write(ico(entries))
    size, rows = render(128)
    with open(os.path.join(HERE, "icon-128.png"), "wb") as f:
        f.write(png(size, rows))
    with open(os.path.join(HERE, "icon-preview.png"), "wb") as f:
        f.write(preview(images))
    print("wrote app.ico, icon-128.png, icon-preview.png")


if __name__ == "__main__":
    main()
