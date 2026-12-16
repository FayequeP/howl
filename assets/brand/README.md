# Brand assets

The wolf mascot, its companion states, the Windows icons, the target cursor
and the wordmark lockup. Everything here is drawn as SVG in `svg/`; the PNG and
ICO files are exported from those masters by `export.py` and must not be edited
by hand. File names never contain the product name, so nothing needs renaming
if the name changes.

The overlay draws the companion states from `windows/companion/`, and the
installer uses `windows/installer/` for its wizard images, the app icon and the
tray icons. The tray app loads `tray-light.ico` or `tray-dark.ico` from its own
folder to match the taskbar theme, and shows `app-icon.ico` in the first-run
wizard.

## Files

| File | Use |
| --- | --- |
| `svg/wolf-mark.svg` | Master wolf head for light backgrounds (512 × 512). |
| `svg/wolf-mark-on-dark.svg` | The same head with a cream keyline, for dark or busy backgrounds. The app icon uses this art from 48 px up. |
| `svg/companion/companion-<state>.svg` | On-screen companion: `idle`, `listening`, `working`, `targeting`, `asking`, `done`, `not-confirmed`, `stopped`, `error`. Keyline included so it reads over any wallpaper. |
| `svg/icon/wolf-16px.svg`, `wolf-20px.svg`, `wolf-24px.svg` | Hand-placed pixel masters (one square per pixel), slate fur. Export at exactly their own size. |
| `svg/icon/wolf-16px-ink.svg`, `wolf-20px-ink.svg`, `wolf-24px-ink.svg` | The same pixel masters with ink fur, for light taskbars. |
| `svg/icon/wolf-small.svg`, `wolf-small-ink.svg` | Simplified head for 32 and 40 px: plain inner ears, heavier mouth, bigger eye highlights, no keyline. |
| `svg/cursor.svg` | Target marker shown at the control the assistant is about to use (64-unit grid). |
| `svg/wolf-profile.svg`, `wolf-profile-on-dark.svg` | Side-profile wolf with speed stripes, the mark used in the lockup. |
| `svg/wordmark.svg`, `wordmark-on-dark.svg` | The product name, outlined from the typeface. |
| `svg/lockup.svg`, `lockup-on-dark.svg` | Profile mark plus wordmark, for the installer, README and website. |
| `windows/app-icon.ico` | App, Start menu and taskbar icon: 16, 20, 24, 32, 40, 48, 64 and 256 px. |
| `windows/tray-light.ico`, `windows/tray-dark.ico` | Notification area icon for light and dark taskbars: 16, 20, 24 and 32 px (100, 125, 150 and 200% scaling). |
| `windows/cursor-32.png`, `cursor-48.png`, `cursor-64.png` | Target cursor rasters. |
| `windows/cursor-64.rgba` | The 64 px cursor as raw straight RGBA rows, which the overlay embeds and scales to the monitor's DPI. |
| `windows/app-icon/`, `windows/tray/` | Each ICO frame as a PNG, for review and for code that loads PNGs. |
| `png/companion/companion-<state>-<size>.png` | Companion states at 48, 72 and 96 px (100, 150 and 200% scaling). |
| `windows/companion/companion-<state>-96.rgba` | The companion states at 96 px as raw straight RGBA rows, top row first, which the overlay embeds so it needs no image decoder and scales down to the monitor's DPI (48 px at 100%, 72 px at 150%). |
| `windows/installer/wizard-image-<w>x<h>.bmp`, `wizard-small-image-<w>x<h>.bmp` | Inno Setup 6.7 wizard images in four sizes; Inno picks the one closest to the display's scaling. The side panel (202 × 386 to 430 × 824, Inno's 164:314 shape) has the head with keyline on ink; the square header (58 to 124 px) has the plain head on white. 24-bit BMP. |
| `png/` | Large PNG copies of the marks, wordmark and lockups. |

## Palette

| Name | Hex | Role |
| --- | --- | --- |
| Ink | `#1F1E22` | Fur, outlines, eyes, text |
| Cream | `#F0EBE4` | Face, fills, keyline on dark backgrounds |
| Signal Orange | `#CC5120` | The one accent: forehead blaze, cheek stripes, speed stripes, wordmark dot, listening badge |
| Slate | `#77737F` | Fur in icons below 48 px, so they read on a dark taskbar |
| Amber | `#F2B33D` | Companion badge: asking for approval |
| Green | `#2F8A57` | Companion badge: done |
| Red | `#C8374A` | Companion badge: error |

Ink, cream and orange are sampled from the original references. Amber, green
and red only appear in companion badges, and each badge also has its own glyph,
so a state never depends on colour alone.

## Outline weights

One system for every piece, measured against the art box:

- Outline band: 3/64 of the box. That is 24 units on the 512-unit head and
  3 units on the 64-unit cursor, so both draw the same 2.25 px line at 48 px.
- Detail lines (mouth, closed eyes): 14 units on the head, about 0.6 of the band.
- Keyline on dark backgrounds: 12 units of cream outside the outline.
- Pixel masters: a 1 px ink outline.

## Companion states

Each state is the idle head with a small expression change and a badge in the
lower right. The badge glyph alone tells the states apart at 48 px.

| State | Expression | Badge |
| --- | --- | --- |
| `idle` | Default smirk | None |
| `listening` | Brows raised, larger eye highlights | Orange, three sound bars |
| `working` | Brows lowered and focused, flat mouth | Ink, open ring |
| `targeting` | As `working` | Cream, ink crosshair with an orange centre |
| `asking` | One brow raised, small open mouth | Amber, question mark |
| `done` | Closed happy eyes, wide smile | Green, check mark |
| `not-confirmed` | Default brows, flat mouth | Slate, cross |
| `stopped` | As `working` | Ink, square |
| `error` | Worried brows, wavy mouth | Red, exclamation mark |

At 100% scaling the companion is 48 px and sits about 8 px below the top edge
of the screen, centred, above a 28 px tall status pill. That matches the size
and position of the Skydive companion in the reference screenshot. The
`asking` badge is a hint, not an approval control.

In the overlay the wolf head sits centred 2 px above a frosted status pill,
the same shape as the Skydive reference. On Windows 11 22H2 and later the pill
sits on the system's acrylic backdrop for transient windows under a 72% light
tint (`#FCFBF9`); elsewhere, or if Windows refuses the backdrop, it is the same
light surface at 94%. Either way ink text keeps at least 8:1 contrast, even
over black. The pill has a faint ink keyline and a soft shadow, and holds a
status dot and the hint in ink, Segoe UI Semibold 13 px; at 100% scaling it is
28 px tall for one line and 46 px for two, and grows with its text up to 340 px
wide. Longer text wraps between words onto a second line and then ends with an
ellipsis after a whole word. The dot is orange while listening or working,
amber while it needs the user, green only for a confirmed success, red for an
error, slate for a neutral or unconfirmed result and ink once stopped; the text
always names the state too.

The companion sits 8 px below the top of the work area, centred, on the monitor
of the control it is about to use. The user can drag it by the head to another
spot, which it keeps on that monitor for the session, clamped back into the
work area; if it would cover the control, it moves just beside it. The control
gets a 2 px rounded outline in the dot's colour just outside its edges, with a
1 px light halo so it shows on dark controls; while targeting, the target
cursor points at the control's centre. A result's outline flashes for a quarter
of a second and fades out. Every size scales with the monitor's DPI. The
overlay uses per-pixel alpha, so edges are smooth; only the head takes the
mouse, everything else is click-through, and nothing takes focus.

## Cursor hotspot

The hotspot is the arrow tip. In `svg/cursor.svg` the tip of the outline sits
at (4.5, 4.5) on the 64-unit grid, inside pixel (4, 4) at 64 px.

| File | Hotspot (x, y) in pixels from the top-left |
| --- | --- |
| `windows/cursor-32.png` | (2, 2) |
| `windows/cursor-48.png` | (3, 3) |
| `windows/cursor-64.png` | (4, 4) |

## Wordmark and lockup

The name is not final, so the wordmark is set from a typeface rather than
drawn by hand, and the mark never changes with it.

- Typeface: Poppins Bold Italic (SIL Open Font License 1.1), converted to
  outlines, tracking −10/1000 em.
- Accent: the word ends with a round full stop in Signal Orange. Its diameter
  is the height of the typeface's own full stop, and it sits on the baseline.
- Lockup: the profile mark is 2 cap heights tall and centred on the cap height
  of the word. The gap between the mark and the first letter is 0.4 cap
  heights. Keep 0.5 cap heights of clear space on every side.

To set a different name, install `fonttools` and `uharfbuzz`, download
`Poppins-BoldItalic.ttf` from
[google/fonts](https://github.com/google/fonts/tree/main/ofl/poppins), and run:

```sh
python3 assets/brand/wordmark.py --word Howl --font Poppins-BoldItalic.ttf
python3 assets/brand/export.py
```

`wordmark.py` sizes the wordmark and lockup boxes from the measured bounds of
every glyph, so ascenders, descenders and i dots fit. Both scripts stop with an
error if any ink would touch the edge of a wordmark or lockup.

## Regenerating the rasters

`export.py` renders every PNG and ICO from the SVG masters with
[librsvg](https://gitlab.gnome.org/GNOME/librsvg) (`rsvg-convert`) and packs
the ICO files with Pillow. Sizes below 256 px are stored as 32-bit bitmaps with
an AND mask, and 256 px as PNG, which is what Windows expects.

```sh
sudo apt install librsvg2-bin      # or: brew install librsvg
python3 -m pip install pillow
python3 assets/brand/export.py
```

The mapping from icon size to master is at the top of `export.py`: pixel
masters for 16 to 24 px, the simplified head for 32 and 40 px, and the full
mark with keyline from 48 px up. The files in this folder were exported with
librsvg 2.58 and Pillow 10.2.
