#!/usr/bin/env python3
"""Generate Hotline's app icon and DMG installer background.

    python3 -m venv .venv && .venv/bin/pip install pillow
    .venv/bin/python scripts/make_art.py

Writes assets/Hotline.icns, assets/icon.png and assets/dmg-background{,@2x}.png.
"""
import math
import os
import subprocess
import tempfile

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ASSETS = os.path.join(ROOT, "assets")
BLUE_TOP, BLUE_BOTTOM = (96, 168, 255), (30, 104, 236)


def superellipse_mask(size, inset, n=5.0):
    """macOS-style rounded square (a superellipse), antialiased."""
    scale = 4
    big = size * scale
    mask = Image.new("L", (big, big), 0)
    half = big / 2 - inset * scale
    points = []
    for step in range(720):
        t = 2 * math.pi * step / 720
        c, s = math.cos(t), math.sin(t)
        x = half * (abs(c) ** (2 / n)) * (1 if c >= 0 else -1)
        y = half * (abs(s) ** (2 / n)) * (1 if s >= 0 else -1)
        points.append((big / 2 + x, big / 2 + y))
    ImageDraw.Draw(mask).polygon(points, fill=255)
    return mask.resize((size, size), Image.LANCZOS)


def vertical_gradient(size, top, bottom):
    image = Image.new("RGB", (size, size))
    draw = ImageDraw.Draw(image)
    for y in range(size):
        k = y / (size - 1)
        draw.line([(0, y), (size, y)], fill=tuple(round(top[i] + (bottom[i] - top[i]) * k) for i in range(3)))
    return image


def bolt_points(cx, cy, h):
    """A lightning bolt centred on (cx, cy) with height h."""
    shape = [(0.16, -0.50), (-0.30, 0.07), (-0.02, 0.07), (-0.14, 0.50), (0.32, -0.10), (0.04, -0.10)]
    return [(cx + x * h, cy + y * h) for x, y in shape]


def make_icon(size=1024):
    scale = 2
    big = size * scale
    canvas = Image.new("RGBA", (big, big), (0, 0, 0, 0))

    # Body: near-black tile with a faint top-to-bottom lift.
    body = vertical_gradient(big, (30, 30, 34), (4, 4, 6)).convert("RGBA")
    mask = superellipse_mask(big, inset=100 * scale // 2)
    canvas.paste(body, (0, 0), mask)

    # Hairline rim so the tile reads on dark wallpapers.
    rim = ImageChops.subtract(mask, superellipse_mask(big, inset=100 * scale // 2 + 5 * scale))
    canvas.paste(Image.new("RGBA", (big, big), (255, 255, 255, 18)), (0, 0), rim)

    # Soft blue glow behind the bolt.
    glow = Image.new("RGBA", (big, big), (0, 0, 0, 0))
    ImageDraw.Draw(glow).polygon(bolt_points(big / 2, big / 2, big * 0.52), fill=(46, 124, 255, 150))
    glow = glow.filter(ImageFilter.GaussianBlur(big * 0.06))
    glow.putalpha(ImageChops.multiply(glow.getchannel("A"), mask))
    canvas = Image.alpha_composite(canvas, glow)

    # The bolt, with rounded joins, filled with the brand gradient.
    bolt_mask = Image.new("L", (big, big), 0)
    draw = ImageDraw.Draw(bolt_mask)
    points = bolt_points(big / 2, big / 2, big * 0.50)
    draw.polygon(points, fill=255)
    # Round every corner: thicken each edge and cap the vertices with discs.
    radius = big * 0.011
    for a, b in zip(points, points[1:] + points[:1]):
        draw.line([a, b], fill=255, width=int(radius * 2))
    for x, y in points:
        draw.ellipse([x - radius, y - radius, x + radius, y + radius], fill=255)
    canvas.paste(vertical_gradient(big, BLUE_TOP, BLUE_BOTTOM).convert("RGBA"), (0, 0), bolt_mask)

    return canvas.resize((size, size), Image.LANCZOS)


def make_icns(icon):
    icon.save(os.path.join(ASSETS, "icon.png"))
    with tempfile.TemporaryDirectory() as tmp:
        iconset = os.path.join(tmp, "Hotline.iconset")
        os.mkdir(iconset)
        for points in (16, 32, 128, 256, 512):
            for factor in (1, 2):
                name = f"icon_{points}x{points}{'@2x' if factor == 2 else ''}.png"
                icon.resize((points * factor,) * 2, Image.LANCZOS).save(os.path.join(iconset, name))
        subprocess.run(["iconutil", "-c", "icns", iconset, "-o", os.path.join(ASSETS, "Hotline.icns")], check=True)


def font(size, bold=False):
    for path in ("/System/Library/Fonts/SFNS.ttf", "/System/Library/Fonts/Helvetica.ttc"):
        try:
            face = ImageFont.truetype(path, size)
            if bold and hasattr(face, "set_variation_by_name"):
                try:
                    face.set_variation_by_name("Bold")
                except Exception:
                    pass
            return face
        except OSError:
            continue
    return ImageFont.load_default()


def make_dmg_background(width=660, height=420, scale=1):
    w, h = width * scale, height * scale
    image = Image.new("RGB", (w, h), (0, 0, 0))

    # Two soft pools of light where the icons sit.
    light = Image.new("RGB", (w, h), (0, 0, 0))
    draw = ImageDraw.Draw(light)
    for cx, color in ((170, (22, 60, 130)), (490, (38, 38, 44))):
        r = 150 * scale
        draw.ellipse([cx * scale - r, 205 * scale - r, cx * scale + r, 205 * scale + r], fill=color)
    image = ImageChops.add(image, light.filter(ImageFilter.GaussianBlur(70 * scale)))
    draw = ImageDraw.Draw(image)

    def centered(text, y, face, fill):
        box = draw.textbbox((0, 0), text, font=face)
        draw.text(((w - (box[2] - box[0])) / 2, y * scale), text, font=face, fill=fill)

    centered("Hotline", 34, font(30 * scale, bold=True), (245, 245, 247))
    centered("Drag the app into Applications to install", 356, font(14 * scale), (141, 141, 147))

    # Arrow from the app to the Applications folder.
    y, x0, x1 = 205 * scale, 270 * scale, 390 * scale
    for i in range(x0, x1 - 22 * scale, 14 * scale):
        k = (i - x0) / (x1 - x0)
        shade = tuple(round(70 + (BLUE_TOP[c] - 70) * k) for c in range(3))
        draw.rounded_rectangle([i, y - 2 * scale, i + 8 * scale, y + 2 * scale], radius=2 * scale, fill=shade)
    head = 13 * scale
    draw.line([(x1 - head, y - head), (x1 + 2 * scale, y), (x1 - head, y + head)], fill=BLUE_TOP, width=4 * scale, joint="curve")

    # Mid-grey chips under the Finder labels, so the file names stay readable
    # whether Finder draws them in black (light mode) or white (dark mode).
    for cx in (170, 490):
        draw.rounded_rectangle(
            [(cx - 66) * scale, 272 * scale, (cx + 66) * scale, 296 * scale],
            radius=12 * scale,
            fill=(112, 112, 120),
        )

    suffix = "@2x" if scale == 2 else ""
    image.save(os.path.join(ASSETS, f"dmg-background{suffix}.png"), dpi=(72 * scale, 72 * scale))


if __name__ == "__main__":
    os.makedirs(ASSETS, exist_ok=True)
    make_icns(make_icon())
    make_dmg_background(scale=1)
    make_dmg_background(scale=2)
    print("Wrote icon and DMG artwork to", ASSETS)
