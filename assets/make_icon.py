"""Draw the disktree icon at every size and write disktree.ico + icon_256.png.

A dark rounded square holding a four-tile treemap in the app's own colours.
Each size is laid out on its own pixel grid (then drawn 8x and reduced), so
edges stay crisp at 16 px. Run: python assets/make_icon.py
"""
import io
import struct
from pathlib import Path
from PIL import Image, ImageDraw

HERE = Path(__file__).parent
SS = 8  # supersampling
BG = (0x1B, 0x20, 0x28, 255)
EDGE = (0x34, 0x3B, 0x46, 255)
CYAN = (0x56, 0xE1, 0xCE, 255)
AMBER = (0xE4, 0xA1, 0x4E, 255)
BLUE = (0x55, 0x9A, 0xE8, 255)
PURPLE = (0xAB, 0x87, 0xDC, 255)


def draw(size: int) -> Image.Image:
    s = size
    pad = max(2, round(s * 0.14)) if s >= 20 else 2
    gap = max(1, round(s * 0.04))
    r_bg = max(2, round(s * 0.2))
    r_tile = 0 if s < 32 else max(1, round(s * 0.035))
    x0, y0, x1, y1 = pad, pad, s - pad, s - pad
    w = x1 - x0
    h = y1 - y0
    lw = round(w * 0.54)
    th = round(h * 0.5)
    rx = x0 + lw + gap
    rw = x1 - rx
    bw = round((rw - gap) * 0.55)
    tiles = [
        ((x0, y0, x0 + lw, y1), CYAN),
        ((rx, y0, x1, y0 + th), AMBER),
        ((rx, y0 + th + gap, rx + bw, y1), BLUE),
        ((rx + bw + gap, y0 + th + gap, x1, y1), PURPLE),
    ]
    img = Image.new("RGBA", (s * SS, s * SS), (0, 0, 0, 0))
    d = ImageDraw.Draw(img)
    d.rounded_rectangle((0, 0, s * SS - 1, s * SS - 1), radius=r_bg * SS, fill=BG,
                        outline=EDGE if s >= 32 else None, width=max(1, SS * s // 128))
    for (a, b, c, e), col in tiles:
        d.rounded_rectangle((a * SS, b * SS, c * SS - 1, e * SS - 1), radius=r_tile * SS, fill=col)
    return img.resize((s, s), Image.LANCZOS)


def write_ico(path: Path, images: list[Image.Image]) -> None:
    """ICO with PNG-compressed entries (Windows Vista and later)."""
    blobs = []
    for im in images:
        b = io.BytesIO()
        im.save(b, "PNG")
        blobs.append(b.getvalue())
    head = struct.pack("<HHH", 0, 1, len(images))
    off = 6 + 16 * len(images)
    dirs = b""
    for im, data in zip(images, blobs):
        w, h = im.size
        dirs += struct.pack("<BBBBHHII", w % 256, h % 256, 0, 0, 1, 32, len(data), off)
        off += len(data)
    path.write_bytes(head + dirs + b"".join(blobs))


if __name__ == "__main__":
    sizes = [16, 20, 24, 32, 40, 48, 64, 96, 128, 256]
    imgs = [draw(s) for s in sizes]
    write_ico(HERE / "disktree.ico", imgs)
    imgs[-1].save(HERE / "icon_256.png")
    # Preview sheet (not shipped).
    sheet = Image.new("RGBA", (sum(sizes) + 12 * len(sizes) + 12, 256 + 24), (0xEE, 0xEE, 0xEE, 255))
    x = 12
    for im in imgs:
        sheet.alpha_composite(im, (x, 12))
        x += im.width + 12
    sheet.save(HERE.parent / "target" / "icon_preview.png")
    print("ok", [im.size for im in imgs])
