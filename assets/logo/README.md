# Logo

A killer whale curls around the block cursor and keeps it safe, as the daemon keeps terminals alive after the window closes. The SVG files are the masters. Everything else is made from them.

`seiren/` has the logo of the new name: several voices that join into one line, beside the name in Hanken Grotesk (SIL Open Font License), drawn as shapes. `README.md`, the site, and the film use it. Everything below is about the logo of killerwhale, which the program and its packages still have.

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

## Open points

- No trademark search has been done. Do one before a public release.
