#!/usr/bin/env python3
"""Generate Hotline's app icon and DMG installer background.

    python3 -m venv .venv && .venv/bin/pip install pillow
    .venv/bin/python scripts/make_art.py

Reads assets/logo-source.png (the logo artwork).
Writes assets/Hotline.icns, assets/icon.png, assets/logo.png and assets/dmg-background{,@2x}.png.
"""
import math
import os
import subprocess
import tempfile

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageFont

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ASSETS = os.path.join(ROOT, "assets")
# Accents taken from the logo: white line work and its one red dot.
INK, RED = (245, 245, 247), (214, 40, 40)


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


def make_icon(size=1024):
    """The logo artwork (assets/logo-source.png, white on black) on a black tile."""
    scale = 2
    big = size * scale
    inset = 100 * scale // 2
    canvas = Image.new("RGBA", (big, big), (0, 0, 0, 0))

    # Body: a true black tile; the artwork brings its own black ground.
    mask = superellipse_mask(big, inset=inset)
    tile = Image.new("RGBA", (big, big), (0, 0, 0, 255))
    art = Image.open(os.path.join(ASSETS, "logo-source.png")).convert("RGB")
    # A little air around the artwork so nothing touches the tile's edge.
    side = round((big - 2 * inset) * 0.92)
    art = art.resize((side, side), Image.LANCZOS)
    tile.paste(art, ((big - side) // 2, (big - side) // 2))
    canvas.paste(tile, (0, 0), mask)

    # Hairline rim so the tile reads on dark wallpapers.
    rim = ImageChops.subtract(mask, superellipse_mask(big, inset=inset + 5 * scale))
    canvas.paste(Image.new("RGBA", (big, big), (255, 255, 255, 34)), (0, 0), rim)

    return canvas.resize((size, size), Image.LANCZOS)


def make_app_logo(size=256):
    """The square logo shown inside the app (sign-in and empty states)."""
    art = Image.open(os.path.join(ASSETS, "logo-source.png")).convert("RGB")
    art.resize((size, size), Image.LANCZOS).save(os.path.join(ASSETS, "logo.png"), optimize=True)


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
    for cx, color in ((170, (44, 44, 50)), (490, (38, 38, 44))):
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
        shade = tuple(round(70 + (INK[c] - 70) * k) for c in range(3))
        draw.rounded_rectangle([i, y - 2 * scale, i + 8 * scale, y + 2 * scale], radius=2 * scale, fill=shade)
    head = 13 * scale
    draw.line([(x1 - head, y - head), (x1 + 2 * scale, y), (x1 - head, y + head)], fill=RED, width=4 * scale, joint="curve")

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
    make_app_logo()
    make_dmg_background(scale=1)
    make_dmg_background(scale=2)
    print("Wrote icon and DMG artwork to", ASSETS)
