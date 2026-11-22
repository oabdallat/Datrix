"""Builds the Datrix 'Join' logo kit (SVG masters, lockups, app icon) into the kit folder."""
import os, sys
from fontTools.ttLib import TTFont
from fontTools.pens.svgPathPen import SVGPathPen
from fontTools.pens.transformPen import TransformPen

REPO = os.path.abspath(os.path.join(os.path.dirname(__file__), *[".."] * 6))
KIT = os.path.join(REPO, "crates", "datrix-app", "assets", "brand", "kit")
FONT = os.path.join(REPO, "crates", "datrix-app", "assets", "fonts", "Geist-SemiBold.ttf")

INK = "#12161c"       # Graphite: the mark on light backgrounds
CYAN = "#1b9cc6"      # Datrix Cyan: the joined cell on light backgrounds (3.2:1 on white)
CYAN_DK = "#4cb3d4"   # the app's Graphite accent: the cell on dark backgrounds
MIST = "#e6e7e9"      # the app's ink token on Graphite: the tables on dark backgrounds
TILE = "#14181d"      # app icon background

# --- symbol geometry (256 grid) -------------------------------------------------------------
# Master: two tables, a 12-unit gap round the joined cell.
L1 = "M44 24H134A20 20 0 0 1 154 44V82A8 8 0 0 1 146 90H98A8 8 0 0 0 90 98V146A8 8 0 0 1 82 154H44A20 20 0 0 1 24 134V44A20 20 0 0 1 44 24Z"
L2 = "M212 232H122A20 20 0 0 1 102 212V174A8 8 0 0 1 110 166H158A8 8 0 0 0 166 158V110A8 8 0 0 1 174 102H212A20 20 0 0 1 232 122V212A20 20 0 0 1 212 232Z"
CELL = '<rect x="102" y="102" width="52" height="52" rx="9" fill="{c}"/>'
# Small cut (<= 32 px): no gap, the cell sits flush in the overlap so nothing closes up at 16 px.
S1 = "M44 24H134A20 20 0 0 1 154 44V102H102V154H44A20 20 0 0 1 24 134V44A20 20 0 0 1 44 24Z"
S2 = "M212 232H122A20 20 0 0 1 102 212V154H154V102H212A20 20 0 0 1 232 122V212A20 20 0 0 1 212 232Z"
SCELL = '<rect x="101" y="101" width="54" height="54" fill="{c}"/>'


def svg(w, h, body, title, vb=None):
    vb = vb or f"0 0 {w} {h}"
    return f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="{vb}" role="img"><title>{title}</title>{body}</svg>\n'


def symbol(ink, cell, small=False):
    a, b, c = (S1, S2, SCELL) if small else (L1, L2, CELL)
    return f'<path fill="{ink}" d="{a}"/><path fill="{ink}" d="{b}"/>' + c.format(c=cell)


def write(name, text):
    with open(os.path.join(KIT, name), "w", encoding="utf-8", newline="\n") as f:
        f.write(text)


# --- wordmark: Geist SemiBold outlines ---------------------------------------------------------
font = TTFont(FONT)
gs, cmap, hmtx = font.getGlyphSet(), font.getBestCmap(), font["hmtx"]
upm = font["head"].unitsPerEm
cap = font["OS/2"].sCapHeight


def wordmark(text, cap_h, x0, baseline, tracking=0.0):
    """Path data for `text` set in Geist SemiBold, cap height `cap_h`, as outlines."""
    s = cap_h / cap
    x, out = x0, []
    for ch in text:
        g = cmap[ord(ch)]
        pen = SVGPathPen(gs, ntos=lambda v: f"{v:.2f}".rstrip("0").rstrip("."))
        gs[g].draw(TransformPen(pen, (s, 0, 0, -s, x, baseline)))
        out.append(pen.getCommands())
        x += hmtx[g][0] * s + tracking * upm * s
    return " ".join(out), x


# Horizontal lockup: symbol keeps its 256 grid; word cap height = 96, centred on the symbol.
CAP = 98
GAP = 44
wm_d, end_x = wordmark("Datrix", CAP, 232 + GAP, 128 + CAP / 2, tracking=-0.012)
W = int(end_x + 24)


def horizontal(ink, cell, word):
    return svg(W, 256, symbol(ink, cell) + f'<path fill="{word}" d="{wm_d}"/>', "Datrix")


# Stacked lockup: symbol above, word centred below.
SC = 70
wm_s, end_s = wordmark("Datrix", SC, 0, 0, tracking=-0.012)
wm_w = end_s
SW = int(max(256, wm_w + 48))
sx = (SW - wm_w) / 2
wm_s2, _ = wordmark("Datrix", SC, sx, 256 + 40 + SC, tracking=-0.012)
SH = 256 + 40 + SC + 28
sym_off = (SW - 256) / 2


def stacked(ink, cell, word):
    body = f'<g transform="translate({sym_off:g} 0)">' + symbol(ink, cell) + "</g>" + f'<path fill="{word}" d="{wm_s2}"/>'
    return svg(SW, SH, body, "Datrix")


# --- files ---------------------------------------------------------------------------------------
os.makedirs(KIT, exist_ok=True)
write("symbol.svg", svg(256, 256, symbol(INK, CYAN), "Datrix"))
write("symbol-black.svg", svg(256, 256, symbol("#000000", "#000000"), "Datrix"))
write("symbol-white.svg", svg(256, 256, symbol("#ffffff", "#ffffff"), "Datrix"))
write("symbol-reversed.svg", svg(256, 256, symbol(MIST, CYAN_DK), "Datrix"))
write("symbol-small.svg", svg(256, 256, symbol(INK, CYAN, small=True), "Datrix"))
write("symbol-small-reversed.svg", svg(256, 256, symbol(MIST, CYAN_DK, small=True), "Datrix"))
# One-colour versions keep the cell as an outline-free knock-out so the join still reads without colour.
write("symbol-mono.svg", svg(256, 256, f'<path fill="{INK}" d="{L1}"/><path fill="{INK}" d="{L2}"/>' + CELL.format(c=INK), "Datrix"))

write("lockup-horizontal.svg", horizontal(INK, CYAN, INK))
write("lockup-horizontal-reversed.svg", horizontal(MIST, CYAN_DK, MIST))
write("lockup-horizontal-black.svg", horizontal("#000000", "#000000", "#000000"))
write("lockup-horizontal-white.svg", horizontal("#ffffff", "#ffffff", "#ffffff"))
write("lockup-stacked.svg", stacked(INK, CYAN, INK))
write("lockup-stacked-reversed.svg", stacked(MIST, CYAN_DK, MIST))
write("wordmark.svg", svg(int(end_x - 232 - GAP + 48), 256, f'<path fill="{INK}" d="{wordmark("Datrix", CAP, 24, 128 + CAP / 2, -0.012)[0]}"/>', "Datrix"))


def tile(small):
    """App icon: Graphite tile, the mark at 70 %, in the dark-background colours."""
    k = 0.70
    t = f"translate({128 - 128 * k:g} {128 - 128 * k:g}) scale({k})"
    body = f'<rect width="256" height="256" rx="58" fill="{TILE}"/><g transform="{t}">' + symbol(MIST, CYAN_DK, small) + "</g>"
    return svg(256, 256, body, "Datrix app icon")


write("icon.svg", tile(False))
write("icon-small.svg", tile(True))

# Layers for the in-app title-bar mark (small cut, tinted from the theme at runtime).
APP = os.path.join(REPO, "crates", "datrix-app", "assets", "brand")
os.makedirs(APP, exist_ok=True)
for name, body in (("mark-tables.svg", f'<path d="{S1}"/><path d="{S2}"/>'), ("mark-cell.svg", SCELL.format(c="#000").replace(' fill="#000"', ""))):
    with open(os.path.join(APP, name), "w", encoding="utf-8", newline="\n") as f:
        f.write(f'<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 256 256" fill="#000">{body}</svg>\n')
print("wrote kit,", W, "x 256 horizontal;", SW, "x", SH, "stacked")
