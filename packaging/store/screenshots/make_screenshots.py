"""Builds the Microsoft Store screenshots: real captures of the tray menu and tooltip, each on a plain background in
the page's colours, 1920 x 1080 PNG.

Learn's rules for desktop screenshots ("App screenshots, images, and trailers for MSIX app", read 2026-11-21): PNG,
1366 x 768 or larger, at most 50 MB, up to 10; "Don't add additional logos, icons, or marketing messages"; "Keep
critical visuals and text in the top two-thirds". So the pictures carry no text of their own (the captions are
listing fields, in packaging/store/listing/), and each group sits a little above the middle.

The captures are the README's and the video's, taken at 200% display scale, and are placed pixel for pixel, never
scaled, so the menu text stays sharp. The background is the page's hero (site/style.css, docs/brand.md): the page
colour, the faint moss haze along the top and the cream glow, here behind the captures, with an ordered dither so the
glow shows no bands.

| File | Theme | Captures (media/public/shots/) |
|---|---|---|
| 1-tooltip-and-menu-light.png | light | readme-holding-tooltip-light.png, readme-menu-light.png |
| 2-keep-awake-dark.png | dark | menu-S5c-dark.png |
| 3-not-holding-then-holding-light.png | light | readme-idle-tooltip-light.png, readme-holding-tooltip-light.png |
| 4-tooltip-and-menu-dark.png | dark | readme-holding-tooltip-dark.png, readme-menu-dark.png |
| 5-not-holding-then-holding-dark.png | dark | readme-idle-tooltip-dark.png, readme-holding-tooltip-dark.png |

Run from anywhere: python packaging/store/screenshots/make_screenshots.py [--check]
--check builds every picture in memory and fails if a file here differs from it, so a rerun is shown to give the same
bytes. Python 3.8 or later, standard library only (Pillow is not on the laptop, and the files must rebuild anywhere).
"""

import math
import struct
import sys
import zlib
from pathlib import Path

HERE = Path(__file__).resolve().parent
SHOTS = HERE.parent.parent.parent / "media" / "public" / "shots"
WIDTH, HEIGHT = 1920, 1080

# docs/brand.md, "Page, light" and "Page, dark"; the glows are site/style.css's --glow and --glow-core.
THEMES = {
    "light": {
        "bg": (0xFB, 0xFC, 0xF7),
        "line": (0xD8, 0xE0, 0xCC),
        "haze": (98, 140, 43, 0.08),
        "glow": (255, 234, 156, 0.45),
        "shadow": 0.16,
    },
    "dark": {
        "bg": (0x12, 0x16, 0x10),
        "line": (0x2E, 0x38, 0x29),
        "haze": (62, 124, 59, 0.26),
        "glow": (255, 234, 156, 0.10),
        "shadow": 0.45,
    },
}

# Each picture: its theme and its captures from left to right, bottoms aligned, since every capture ends in the
# taskbar.
PICTURES = [
    ("1-tooltip-and-menu-light.png", "light", ["readme-holding-tooltip-light.png", "readme-menu-light.png"]),
    ("2-keep-awake-dark.png", "dark", ["menu-S5c-dark.png"]),
    ("3-not-holding-then-holding-light.png", "light",
     ["readme-idle-tooltip-light.png", "readme-holding-tooltip-light.png"]),
    ("4-tooltip-and-menu-dark.png", "dark", ["readme-holding-tooltip-dark.png", "readme-menu-dark.png"]),
    ("5-not-holding-then-holding-dark.png", "dark",
     ["readme-idle-tooltip-dark.png", "readme-holding-tooltip-dark.png"]),
]

GAP = 96
RADIUS = 16
BORDER = 2
# The page's own values doubled, as the captures are at 200%: the haze is a 60rem by 22rem ellipse at the top centre
# that fades out at 70%.
HAZE_RX, HAZE_RY, HAZE_STOP = 1920.0, 704.0, 0.7
SHADOW_DY, SHADOW_SIGMA = 12.0, 18.0
# Learn keeps text overlays to the bottom third, so a group is centred in the top 90% of the height instead of the
# whole of it.
CENTRE_SPAN = 0.9
BAYER = [[0, 8, 2, 10], [12, 4, 14, 6], [3, 11, 1, 9], [15, 7, 13, 5]]


def read_png(path):
    """(width, height, rows of RGBA bytes) for an 8-bit RGB or RGBA PNG with no interlace."""
    data = path.read_bytes()
    if data[:8] != b"\x89PNG\r\n\x1a\n":
        raise ValueError(f"{path.name}: not a PNG")
    pos, idat, head = 8, [], None
    while pos < len(data):
        length, kind = struct.unpack(">I4s", data[pos:pos + 8])
        body = data[pos + 8:pos + 8 + length]
        if kind == b"IHDR":
            head = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            idat.append(body)
        pos += 12 + length
    width, height, depth, colour, _, _, interlace = head
    if depth != 8 or colour not in (2, 6) or interlace:
        raise ValueError(f"{path.name}: only 8-bit RGB or RGBA without interlace is read")
    bpp = 4 if colour == 6 else 3
    raw = zlib.decompress(b"".join(idat))
    stride = width * bpp
    rows, prev = [], bytearray(stride)
    for y in range(height):
        start = y * (stride + 1)
        kind, line = raw[start], bytearray(raw[start + 1:start + 1 + stride])
        unfilter(kind, line, prev, bpp)
        rows.append(line if bpp == 4 else add_alpha(line))
        prev = line
    return width, height, rows


def unfilter(kind, line, prev, bpp):
    if kind == 0:
        return
    for i in range(len(line)):
        a = line[i - bpp] if i >= bpp else 0
        b = prev[i]
        if kind == 1:
            line[i] = (line[i] + a) & 0xFF
        elif kind == 2:
            line[i] = (line[i] + b) & 0xFF
        elif kind == 3:
            line[i] = (line[i] + ((a + b) >> 1)) & 0xFF
        elif kind == 4:
            c = prev[i - bpp] if i >= bpp else 0
            p = a + b - c
            pa, pb, pc = abs(p - a), abs(p - b), abs(p - c)
            line[i] = (line[i] + (a if pa <= pb and pa <= pc else b if pb <= pc else c)) & 0xFF
        else:
            raise ValueError(f"unknown PNG filter {kind}")


def add_alpha(line):
    out = bytearray()
    for i in range(0, len(line), 3):
        out += line[i:i + 3] + b"\xff"
    return out


def write_png(width, height, rows):
    """PNG bytes of RGB rows. Filter Up on every row and zlib level 9: the same input always gives the same bytes."""
    raw, prev = bytearray(), bytearray(width * 3)
    for row in rows:
        raw.append(2)
        raw += bytes((row[i] - prev[i]) & 0xFF for i in range(len(row)))
        prev = row

    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body) & 0xFFFFFFFF)

    head = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", head) + chunk(b"IDAT", zlib.compress(bytes(raw), 9)) + chunk(
        b"IEND", b"")


def layout(sizes):
    """The top left corner of each capture: side by side, GAP apart, bottoms aligned, the group centred across and
    in the top CENTRE_SPAN of the height."""
    total = sum(w for w, _ in sizes) + GAP * (len(sizes) - 1)
    tallest = max(h for _, h in sizes)
    x = (WIDTH - total) // 2
    top = max(48, (round(HEIGHT * CENTRE_SPAN) - tallest) // 2)
    corners = []
    for w, h in sizes:
        corners.append((x, top + tallest - h))
        x += w + GAP
    return corners, (WIDTH - total) // 2, top, total, tallest


def gauss_edge(t):
    """How much of a Gaussian-blurred edge lies before t (in sigmas times sqrt 2)."""
    return 0.5 * (1.0 + math.erf(t))


def background(theme, boxes, group):
    """Float RGB rows: the page colour, the moss haze, the cream glow round the group and a soft shadow under each
    capture."""
    bg, haze, glow = theme["bg"], theme["haze"], theme["glow"]
    gx, gy, gw, gh = group
    cx, cy = gx + gw / 2.0, gy + gh / 2.0
    glow_r = max(gw, gh) * 0.75 + 120.0
    s2 = SHADOW_SIGMA * math.sqrt(2.0)
    # A blurred rectangle is the product of two blurred edges, one per axis, so each axis is worked out once.
    shadows = []
    for x0, y0, w, h in boxes:
        sx = [gauss_edge((x - x0) / s2) - gauss_edge((x - x0 - w) / s2) for x in range(WIDTH)]
        sy = [gauss_edge((y - y0 - SHADOW_DY) / s2) - gauss_edge((y - y0 - SHADOW_DY - h) / s2) for y in range(HEIGHT)]
        shadows.append((sx, sy))
    rows = []
    for y in range(HEIGHT):
        row = []
        dy_haze = (y / HAZE_RY) ** 2
        dy_glow = (y - cy) ** 2
        for x in range(WIDTH):
            r, g, b = bg
            d = math.sqrt(((x - WIDTH / 2.0) / HAZE_RX) ** 2 + dy_haze)
            if d < HAZE_STOP:
                a = haze[3] * (1.0 - d / HAZE_STOP)
                r, g, b = r + (haze[0] - r) * a, g + (haze[1] - g) * a, b + (haze[2] - b) * a
            d = math.sqrt((x - cx) ** 2 + dy_glow) / glow_r
            if d < 1.0:
                a = glow[3] * (1.0 - d)
                r, g, b = r + (glow[0] - r) * a, g + (glow[1] - g) * a, b + (glow[2] - b) * a
            for sx, sy in shadows:
                a = theme["shadow"] * sx[x] * sy[y]
                if a > 0.0005:
                    r, g, b = r * (1.0 - a), g * (1.0 - a), b * (1.0 - a)
            row.append((r, g, b))
        rows.append(row)
    return rows


def dither(rows):
    out = []
    for y, row in enumerate(rows):
        line = bytearray()
        bayer = BAYER[y % 4]
        for x, (r, g, b) in enumerate(row):
            t = (bayer[x % 4] + 0.5) / 16.0 - 0.5
            line += bytes(max(0, min(255, int(math.floor(c + t + 0.5)))) for c in (r, g, b))
        out.append(line)
    return out


def corner_cover(px, py, x0, y0, w, h, radius):
    """How much of pixel (px, py) lies inside the rounded rectangle, 0 to 1, with a smooth edge at the corners."""
    fx, fy = px + 0.5, py + 0.5
    cx = min(max(fx, x0 + radius), x0 + w - radius)
    cy = min(max(fy, y0 + radius), y0 + h - radius)
    if cx == fx or cy == fy:
        return 1.0
    d = math.hypot(fx - cx, fy - cy)
    return min(1.0, max(0.0, radius + 0.5 - d))


def paint_card(canvas, line, capture, x0, y0):
    """The capture with round corners inside a thin border in the page's line colour, as the page shows its
    pictures."""
    w, h, rows = capture
    bx, by, bw, bh = x0 - BORDER, y0 - BORDER, w + 2 * BORDER, h + 2 * BORDER
    for py in range(by, by + bh):
        out = canvas[py]
        for px in range(bx, bx + bw):
            inside = px >= x0 and px < x0 + w and py >= y0 and py < y0 + h
            near_corner = (px < bx + RADIUS + BORDER or px >= bx + bw - RADIUS - BORDER) and (
                py < by + RADIUS + BORDER or py >= by + bh - RADIUS - BORDER)
            outer = corner_cover(px, py, bx, by, bw, bh, RADIUS + BORDER) if near_corner else 1.0
            if outer <= 0.0:
                continue
            if inside:
                inner = corner_cover(px, py, x0, y0, w, h, RADIUS) if near_corner else 1.0
                src = rows[py - y0]
                i = (px - x0) * 4
                a = src[i + 3] / 255.0
                colour = [line[k] + (src[i + k] - line[k]) * a * inner for k in range(3)]
            else:
                colour = list(line)
            j = px * 3
            for k in range(3):
                out[j + k] = int(math.floor(out[j + k] + (colour[k] - out[j + k]) * outer + 0.5))


def build(name, theme_name, files):
    theme = THEMES[theme_name]
    captures = [read_png(SHOTS / f) for f in files]
    corners, gx, gy, gw, gh = layout([(w, h) for w, h, _ in captures])
    boxes = [(x, y, c[0], c[1]) for (x, y), c in zip(corners, captures)]
    canvas = dither(background(theme, boxes, (gx, gy, gw, gh)))
    for (x, y), capture in zip(corners, captures):
        paint_card(canvas, theme["line"], capture, x, y)
    return write_png(WIDTH, HEIGHT, canvas)


def main(argv):
    check = "--check" in argv
    bad = 0
    for name, theme, files in PICTURES:
        data = build(name, theme, files)
        target = HERE / name
        if check:
            same = target.is_file() and target.read_bytes() == data
            print(f"{name}: {'same' if same else 'DIFFERS'}")
            bad += not same
        else:
            target.write_bytes(data)
            print(f"{name}: {len(data)} bytes, from {', '.join(files)}")
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
