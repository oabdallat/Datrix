"""Renders the app icon to PNG sizes, packs favicon/app .ico and the raw RGBA used for the window icon."""
import os, struct, subprocess, sys, shutil
from PIL import Image

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), *[".."] * 6))
KIT = os.path.join(REPO, "crates", "datrix-app", "assets", "brand", "kit")
APP = os.path.join(REPO, "crates", "datrix-app", "assets", "brand")
RENDER = os.path.expanduser("~/.claude/skills/logo-design/scripts/render_png.py")
PNG = os.path.join(KIT, "png")
os.makedirs(PNG, exist_ok=True)

# multi-size ICO with PNG-compressed entries (Vista+ and every modern shell read these)
ico_sizes = [16, 24, 32, 48, 64, 128, 256]
blobs = [(px, open(os.path.join(PNG, f"icon-{px}.png"), "rb").read()) for px in ico_sizes]
head = struct.pack("<HHH", 0, 1, len(blobs))
off = 6 + 16 * len(blobs)
entries, data = b"", b""
for px, b in blobs:
    entries += struct.pack("<BBBBHHII", px % 256, px % 256, 0, 0, 1, 32, len(b), off + len(data))
    data += b
ico = head + entries + data
for d in (KIT, APP):
    with open(os.path.join(d, "icon.ico"), "wb") as f:
        f.write(ico)

# raw RGBA (64x64) for iced's window::icon::from_rgba: no image-decoding dependency in the app
im = Image.open(os.path.join(PNG, "icon-64.png")).convert("RGBA")
assert im.size == (64, 64)
with open(os.path.join(APP, "icon-64.rgba"), "wb") as f:
    f.write(im.tobytes())
shutil.copy(os.path.join(PNG, "icon-256.png"), os.path.join(APP, "icon-256.png"))
print("ico", len(ico), "bytes;", sorted(os.listdir(PNG)))
