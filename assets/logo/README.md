# Logo

A killer whale curls around the block cursor and keeps it safe, as the daemon keeps terminals alive after the window closes. The SVG files are the masters. Everything else is made from them.

That is the logo of killerwhale, which the program and its packages still have. `seiren/` has the logo of the new name, which `README.md`, the site, and the film use: [Seiren](#seiren). Its folders are the same, so the table below holds for both.

## Which file to use

| Need | File |
| --- | --- |
| Name and symbol side by side | `svg/horizontal.svg` |
| Name below the symbol | `svg/stacked.svg` |
| Symbol alone, 32 px and larger | `svg/symbol.svg` |
| Symbol alone, below 32 px | `svg/symbol-small.svg`, with a larger cursor and eye patch and a thicker tail |
| Name alone | `svg/wordmark.svg` |
| App icon | `app/app-icon.svg`; for macOS `app/killerwhale.icns` |
| Website | everything in `web/` |
| Menu bar of macOS | `png/menu-bar-36.png`, made from `svg/symbol-small-black.svg` with 36 px. The system gives it its color |
| A program that takes no SVG | everything else in `png/` |

Each file in `svg/` also comes as `-reversed` for dark backgrounds, and as pure `-black` and `-white`. The reversed and white shapes are slightly thinner, because light shapes look heavier on dark.

`scripts/package.py` puts the app icon into the packages. When `app/app-icon-macos.svg` or its small drawing changes, `app/killerwhale.icns` has to be made anew from them.

`board/` shows the logo in use. Those pictures are mockups.

## Colors

Ink, Graphite, and Cream are colors of the window. <!-- sync: crates/kw-gui/src/theme.rs::Palette -->

| Name | HEX | RGB | CMYK | Used for |
| --- | --- | --- | --- | --- |
| Ink | `#23201B` | 35 32 27 | 0 9 23 86 | The logo on light backgrounds |
| Paper | `#F2EEE5` | 242 238 229 | 0 2 5 5 | Tile of the app icon |
| Graphite | `#171614` | 23 22 20 | 0 4 13 91 | Dark backgrounds |
| Cream | `#EAE5DB` | 234 229 219 | 0 2 6 8 | The logo on dark backgrounds |

CMYK is converted by formula and needs a proof before printing. No Pantone color has been matched.

## Rules

- **One color.** The whale and the cursor always have the same color: dark on light, light on dark.
- **Prefer the paper tile on dark backgrounds.** Reversed, the black and white of the animal are swapped and it looks less like a killer whale. Use `-reversed` where a tile does not fit.
- **Clear space:** the width of the cursor square on every side.
- **Smallest size:** symbol 16 px with the small drawing, horizontal 120 px wide, stacked 80 px wide.
- Do not stretch, rotate, outline, or recolor the logo, and do not type the name in a font. The letters are drawn.
- The symbol must stay clearly different from the icon of Orca: no side view cut out of a black tile.

## Seiren

Three voices rise as waves and roll on as one line. The name beside them is Hanken Grotesk (SIL Open Font License), drawn as shapes, with a round dot on the i that fits the round ends of the waves.

- **Black and white only.** Ink on light backgrounds, Cream on dark ones, or pure `-black` and `-white`. The logo has no accent: orange belongs to the program, where it means that an agent needs the user.
- **Below 32 px** use `symbol-small`, which has two voices, because three run into one another there.
- **Clear space:** the height of the "e" on every side.
- **Smallest size:** symbol 16 px with the small drawing, horizontal 90 px wide, stacked 60 px wide.
- Do not stretch, rotate, outline, or recolor it, and do not type the name in a font next to the symbol.
- `web/favicon.svg` has no tile and turns light in a dark browser. The other files in `web/` and `app/` have the paper tile.
- `app/seiren.icns` and `png/menu-bar-36.png` are ready for the day the program gets the new name. Nothing uses them yet.

## Open points

- No trademark search has been done for either logo or for the name Seiren. Do one before a public release.
