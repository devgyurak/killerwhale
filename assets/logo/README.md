# Logo

A killer whale curls around the block cursor and keeps it safe, as the daemon keeps terminals alive after the window closes. The SVG files are the masters. Everything else is made from them.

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
| A program that takes no SVG | `png/` |

Each file in `svg/` also comes as `-reversed` for dark backgrounds, and as pure `-black` and `-white`. The reversed and white shapes are slightly thinner, because light shapes look heavier on dark.

`board/` shows the logo in use. Those pictures are mockups.

## Colors

The colors are those of the window. <!-- sync: crates/kw-gui/src/theme.rs::Palette -->

| Name | HEX | RGB | CMYK | Used for |
| --- | --- | --- | --- | --- |
| Ink | `#23201B` | 35 32 27 | 0 9 23 86 | The logo on light backgrounds |
| Paper | `#F2EEE5` | 242 238 229 | 0 2 5 5 | Tile of the app icon |
| Graphite | `#171614` | 23 22 20 | 0 4 13 91 | Dark backgrounds |
| Cream | `#EAE5DB` | 234 229 219 | 0 2 6 8 | The logo on dark backgrounds |
| Signal | `#D95300` | 217 83 0 | 0 62 100 15 | The cursor on paper, only when an agent needs the user |

CMYK is converted by formula and needs a proof before printing. No Pantone color has been matched.

## Rules

- **Orange is a state, not a decoration.** `app/app-icon-needs-you.svg` is for the moment an agent waits for the user. The logo is otherwise one color. The app does not switch its icon yet (planned).
- **Prefer the paper tile on dark backgrounds.** Reversed, the black and white of the animal are swapped and it looks less like a killer whale. Use `-reversed` where a tile does not fit.
- **Clear space:** the width of the cursor square on every side.
- **Smallest size:** symbol 16 px with the small drawing, horizontal 120 px wide, stacked 80 px wide.
- Do not stretch, rotate, outline, or recolor the logo, and do not type the name in a font. The letters are drawn.
- The symbol must stay clearly different from the icon of Orca: no side view cut out of a black tile.

## Open points

- No trademark search has been done. Do one before a public release.
