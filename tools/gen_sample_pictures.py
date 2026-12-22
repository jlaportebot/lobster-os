#!/usr/bin/env python3
"""Generate deterministic sample pictures for W-Y1 wallpaper testing.

Writes three original images (fixed seeds, no network), each <= 400 KB:

  lobster-landscape.jpg  1920x1080 baseline JPEG quality 85
      procedural sky gradient, sun, layered hills
  lobster-abstract.png   1600x900 opaque PNG
      soft gradient + translucent shapes
  lobster-glass.png      1200x800 RGBA PNG
      transparent background + translucent shapes

Usage: gen_sample_pictures.py <outdir>
"""
import os
import sys

from PIL import Image, ImageDraw


def landscape(path, w=1920, h=1080):
    """Sky gradient, sun, layered hills."""
    img = Image.new("RGB", (w, h))
    d = ImageDraw.Draw(img)
    # Sky gradient: lighter at horizon, deeper at top.
    for y in range(h):
        t = y / h
        r = int(135 * (1 - t) + 25 * t)
        g = int(206 * (1 - t) + 25 * t)
        b = int(235 * (1 - t) + 60 * t)
        d.line([(0, y), (w, y)], fill=(r, g, b))
    # Sun.
    d.ellipse([(w * 0.72, h * 0.18), (w * 0.80, h * 0.26)], fill=(255, 204, 0))
    # Layered hills (deterministic, fixed seed).
    import random

    rng = random.Random(7)
    for layer, color, scale in [
        (0.92, (60, 90, 60), 0.02),
        (0.82, (90, 130, 70), 0.03),
        (0.72, (110, 160, 90), 0.04),
    ]:
        base = int(h * layer)
        pts = [(0, h)]
        for x in range(0, w + 40, 40):
            noise = rng.random() * 40 * scale
            pts.append((x, base + int(noise)))
        pts.append((w, h))
        d.polygon(pts, fill=color)
    img.save(path, quality=85)


def abstract(path, w=1600, h=900):
    """Soft gradient + translucent shapes, opaque."""
    img = Image.new("RGBA", (w, h), (240, 240, 245, 255))
    d = ImageDraw.Draw(img)
    import random

    rng = random.Random(11)
    for _ in range(12):
        x0 = rng.randint(0, w)
        y0 = rng.randint(0, h)
        x1 = x0 + rng.randint(60, 300)
        y1 = y0 + rng.randint(60, 300)
        col = (
            rng.randint(100, 220),
            rng.randint(100, 220),
            rng.randint(150, 240),
            rng.randint(60, 160),
        )
        d.ellipse([(x0, y0), (x1, y1)], fill=col)
    img = img.convert("RGB")
    img.save(path)


def glass(path, w=1200, h=800):
    """Transparent background + translucent shapes, RGBA."""
    img = Image.new("RGBA", (w, h), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    import random

    rng = random.Random(13)
    for _ in range(10):
        x0 = rng.randint(0, w)
        y0 = rng.randint(0, h)
        x1 = x0 + rng.randint(50, 250)
        y1 = y0 + rng.randint(50, 250)
        col = (
            rng.randint(0, 255),
            rng.randint(100, 255),
            rng.randint(150, 255),
            rng.randint(40, 140),
        )
        d.ellipse([(x0, y0), (x1, y1)], fill=col)
    img.save(path)


def main():
    if len(sys.argv) != 2:
        print("Usage: gen_sample_pictures.py <outdir>", file=sys.stderr)
        return 2
    outdir = sys.argv[1]
    os.makedirs(outdir, exist_ok=True)
    landscape(os.path.join(outdir, "lobster-landscape.jpg"))
    abstract(os.path.join(outdir, "lobster-abstract.png"))
    glass(os.path.join(outdir, "lobster-glass.png"))
    for name in ("lobster-landscape.jpg", "lobster-abstract.png", "lobster-glass.png"):
        size = os.path.getsize(os.path.join(outdir, name))
        print(f"{name}: {size} bytes")
    return 0


if __name__ == "__main__":
    sys.exit(main())
