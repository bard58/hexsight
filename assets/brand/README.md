# Hexsight brand files

The Hexsight logo: a hexagon with an eye and a gold star. The app does not compile these files in.
They are here for the project page, store listings and later use.

| File | What it is |
| --- | --- |
| `mark-*.svg`, `mark-*.png` | The mark only, no text |
| `horizontal-*.svg`, `horizontal-*.png` | The mark and the name in one row (window title, wide areas) |
| `vertical-*.svg`, `vertical-*.png` | The mark over the name (promo images) |
| `app-icon.svg`, `app-icon-512.png` | The Windows app icon: the mark with a dark eye |

`dark` is for dark backgrounds, `light` for light backgrounds, `white` and `black` are one-color
versions. The backgrounds are transparent. The letters of the SVG files are paths, so no font is
needed.

The app uses these files from `assets`:

- `icon.ico`: the exe icon (Explorer, taskbar, Start menu). It has 17 sizes from 16 to 256 px. At
  32 px and less, the center of the star is filled.
- `icon-64.png`, `icon-128.png`, `icon-256.png`: frames of `icon.ico`. The window uses `icon-64.png`.
- `logo-mark.png`: the dark mark at 64 px, in the title bar and the overlay header.

## Rules

- Scale a PNG down with its aspect ratio. Do not redraw, recolor or add effects to the logo.
- Keep free space around the logo of half the height of the star.

## Palette

| Role | Dark theme | Light theme |
| --- | --- | --- |
| Background | `#080B17` | `#F7F8FC` |
| Text | `#FBF9F1` | `#111328` |
| Purple | `#605BFA` | `#5348E4` |
| Light purple | `#A588FF` | `#8A66EF` |
| Gold (star) | `#FFC765` | `#CF7600` |

The palette is for the logo and brand images. The app keeps its own colors (`src/theme.rs`).
