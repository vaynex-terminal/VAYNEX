"""Render the VAYNEX mark (same geometry as src/screen/topbar.rs LogoMark) into the app icons.

Writes assets/app-icon/vaynex.ico (16-256 px), windows-window.rgba (64x64 raw RGBA) and
windows.png (256 px). Run:  python scripts/make_icon.py
"""
from pathlib import Path

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parents[1] / "assets" / "app-icon"
SS = 8  # supersampling for smooth edges


def lerp(a, b, t):
    return tuple(round(a[i] + (b[i] - a[i]) * t) for i in range(len(a)))


def mark(size: int) -> Image.Image:
    n = size * SS
    s = n / 64.0
    img = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle([0, 0, n - 1, n - 1], radius=14 * s, fill=(0x16, 0x18, 0x1D, 255))

    # left stroke with a diagonal red gradient: draw the polygon as a mask, fill with the gradient
    grad = Image.new("RGBA", (n, n))
    g = ImageDraw.Draw(grad)
    c0, c1 = (0xFF, 0x4A, 0x3D, 255), (0xA5, 0x0F, 0x2B, 255)
    for i in range(2 * n):
        t = min(max((i - 10 * s * 2) / (88 * s), 0.0), 1.0)
        g.line([(i, 0), (0, i)], fill=lerp(c0, c1, t), width=2)
    mask = Image.new("L", (n, n), 0)
    ImageDraw.Draw(mask).polygon(
        [(14 * s, 16 * s), (29 * s, 50 * s), (35 * s, 50 * s), (20 * s, 16 * s)], fill=255
    )
    img.paste(grad, (0, 0), mask)

    right = Image.new("RGBA", (n, n), (0, 0, 0, 0))
    ImageDraw.Draw(right).polygon(
        [(50 * s, 16 * s), (35 * s, 50 * s), (29 * s, 50 * s), (44 * s, 16 * s)],
        fill=(0xD8, 0x22, 0x33, 140),
    )
    img = Image.alpha_composite(img, right)
    ImageDraw.Draw(img).rounded_rectangle(
        [30.5 * s, 8 * s, 33.5 * s, 19 * s], radius=1.5 * s, fill=(0xFF, 0x5A, 0x4A, 255)
    )
    return img.resize((size, size), Image.LANCZOS)


def main():
    big = mark(256)
    big.save(ROOT / "windows.png")
    big.save(ROOT / "vaynex.ico", sizes=[(16, 16), (24, 24), (32, 32), (48, 48), (64, 64), (128, 128), (256, 256)])
    (ROOT / "windows-window.rgba").write_bytes(mark(64).tobytes())
    print("icons written to", ROOT)


if __name__ == "__main__":
    main()
