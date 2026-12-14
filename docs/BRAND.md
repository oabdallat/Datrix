# Datrix brand

## The mark: Join

Two tables overlap and the cell where they meet lights up: a join. It says "database" with tables and
the relationship between them instead of the usual cylinder. Three shapes and one accent colour, so it
holds up from a 16 px favicon to a poster.

The wordmark is **Datrix** set in Geist SemiBold (the app's UI font, SIL OFL), converted to outlines.

## Colours

| Name | Hex | RGB | Use |
|---|---|---|---|
| Graphite | `#12161c` | 18 22 28 | The tables on light backgrounds; wordmark on light |
| Datrix Cyan | `#1b9cc6` | 27 156 198 | The joined cell on light backgrounds |
| Cyan (dark) | `#4cb3d4` | 76 179 212 | The joined cell on dark backgrounds. This is the app's default Graphite accent |
| Mist | `#e6e7e9` | 230 231 233 | The tables and wordmark on dark backgrounds. This is the app's ink token |
| Tile | `#14181d` | 20 24 29 | App icon background |

Contrast: Graphite on white 18.2:1. Datrix Cyan on white 3.2:1, fine for a graphic but not for body text.
Cyan (dark) on Tile 7.4:1, Mist on Tile 14.4:1. Datrix is a screen product, so no CMYK/Pantone values are
defined; add them if it is ever printed.

In the app the mark is tinted from the theme: the tables use the theme's ink and the cell uses the chosen
accent (`icons::brand_mark`), so changing the accent in Settings recolours the logo. Outside the app, use
the fixed colours above.

## Files

Masters live in `crates/datrix-app/assets/brand/kit/` (committed); the files the app embeds are one level up in
`crates/datrix-app/assets/brand/`. The presentation board and slides stay in the untracked `.local/` scratch area.

| File | Use |
|---|---|
| `symbol.svg` | The mark on light backgrounds |
| `symbol-reversed.svg` | The mark on dark backgrounds |
| `symbol-mono.svg`, `symbol-black.svg`, `symbol-white.svg` | One colour: print, stamps, embroidery, watermarks |
| `symbol-small.svg`, `symbol-small-reversed.svg` | **Small cut, 32 px and below** |
| `lockup-horizontal*.svg` | Mark + wordmark: website header, README, docs |
| `lockup-stacked*.svg` | Mark above wordmark: splash, social, posters |
| `wordmark.svg` | Wordmark alone, when the mark is already nearby |
| `icon.svg`, `icon-small.svg` | App icon (Graphite rounded tile) |
| `png/icon-{16..512}.png`, `icon.ico` | Raster app icons; the `.ico` holds 16, 24, 32, 48, 64, 128, 256 px |

### Small cut

Below 32 px the 12-unit gap around the cell would close into a smudge, so the small cut drops it: the
cell sits flush in the overlap. Use it for the favicon, taskbar, title bar and anything under 32 px. The
app icon uses it up to 32 px and the full mark from 48 px.

## Clear space and minimum size

- Clear space on every side: the width of the accent cell (about one quarter of the mark's width).
- Minimum size: mark 16 px (small cut), horizontal lockup 96 px wide, stacked lockup 64 px wide.

## Do and don't

- Do keep the cell the only colour accent. Do use the reversed version on any dark background.
- Don't recolour the tables, swap the colours, add outlines, shadows or gradients, rotate or stretch
  the mark, or set the wordmark in another font.
- Don't put Datrix Cyan on a mid-tone background where it falls under 3:1; use the one-colour version.
- Don't use the full mark below 32 px or the small cut large; it loses the gap that makes the join.

## In the codebase

- The window uses the OS title bar. `mark-tables.svg` and `mark-cell.svg` remain as the two-layer source of the mark.
- Title-bar icon: `assets/brand/icon-64.rgba` (raw RGBA, no image-decoding dependency), set in `main.rs`.
- Executable, taskbar and Alt-Tab icon: `build.rs` embeds `assets/brand/icon.ico` on Windows through
  `winresource`, and `set_big_icon` in `platform.rs` hands it to the window as its big icon (winit sets only
  the small one). It needs `windres` (MinGW) or `rc.exe` on PATH; without one the build still succeeds
  and warns.
- `icon.ico` keeps PNG compression for 256 px only; smaller entries are 32-bit DIBs, the format every
  Windows icon path reads.
- To regenerate the kit and the embedded files from the geometry, run the two scripts in
  `assets/brand/kit/tools/`: `build_kit.py`, then render the PNG sizes and run `export_icons.py`.
