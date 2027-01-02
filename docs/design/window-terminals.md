# Terminals in the window

In short:

- Terminals look and behave as in the user's Ghostty, whose settings are read and never written.
- The daemon keeps the screen. The window draws it.
- Input methods such as Korean ones write at the cursor.

## Terminals

- Terminals get the snapshot and then the bytes, and keep their own libghostty state for drawing.
- Only the terminals in front and the eight seen last have one; the others are opened again when somebody looks. <!-- sync: crates/kw-gui/src/shell.rs::MOST_HIDDEN=8 -->
- A view that is only for reading has no program behind it. It takes no keys, pasted text, or dropped files, and the arrows, Page Up, Page Down, Home, and End move through it. What uses it: [what a subagent does](window.md#what-a-subagent-does). <!-- sync: crates/kw-gui/src/terminal.rs::read_only -->
- Output is taken in portions, so a flood does not keep the window from answering keys.
- Lines that did not change are not shaped again.
- The terminal decides in which cell a letter is, never the font: some fonts call Korean letters one cell wide. <!-- sync: crates/kw-gui/src/terminal.rs::is_in_cells -->
- The text of files has no cells. There such a font gives way to the same one without " Mono" in its name, or to the next one, because its letters would lie on top of each other. Fonts whose letters are of different widths stay: theirs have their room. <!-- sync: crates/kw-gui/src/terminal.rs::for_files -->

## Several terminals side by side

- The buttons at the right end of the tabs, the menu of a tab, and keys open a terminal beside or below.
- A tab for the whole project is named "Agents", "All changes", or "Merge order"; a tab of changes is named by its scope, and that of a subagent by its kind.
- A tab that is dropped near an edge of a terminal goes there, and one dropped in the middle becomes a tab of that group. <!-- sync: crates/kw-gui/src/panes.rs::edge_at -->
- The border between two follows the mouse, as far from it as when it was taken hold of, up to where the mouse lets go. It does so however often the mouse tells its place before the window draws again, and leaves each side some room. Until then only the window knows where it is; the layout gets that once, at the end. The end is also when another workspace or application comes to the front, and when the next move or press shows that the button is no longer held. Showing one part alone and quitting end it as well. When the split gets another size meanwhile, the border stays below the mouse. When the terminals change their places, it goes back. The programs beside it are told their new size once, at the end, or they would draw themselves anew all the time. <!-- sync: crates/kw-gui/src/panes.rs::let_go_of_border -->

## What a tab is called

- An agent tab shows the user's name, otherwise the summary the harness put in its terminal title after the agent's process started, written at least 100 ms after that start unless it starts with the agent's own activity mark, names one of the agent's folders, or repeats the last title that had the mark, and without its activity mark, otherwise the task of the agent or its kind; only the agent in front of the terminal when the title was written uses it. A tab with several agents takes its icon and state from the agent in front, preferring the title owner and then the newest when several are in front, otherwise the title owner, otherwise the newest living one. A plain terminal tab shows the user's name, otherwise its title as written, then the program or folder; only a tab whose agent has ended loses the activity mark. <!-- sync: crates/kw-gui/src/store.rs::tab_title -->

## Tabs that were closed

- `cmd+shift+t`, on Linux `ctrl+alt+shift+t`, brings back the tab closed last, up to 30 of them, one after the other. They are remembered until the application quits. <!-- sync: crates/kw-core/src/closed.rs::ClosedTabs -->
- Each comes back to its workspace and to its place among the tabs, as far as that is still there. <!-- sync: crates/kw-core/src/layout.rs::put_back -->
- A file comes back with the cursor where it was. When it was closed before its text was there, that is the line it was to be opened at, if one was given.
- A terminal starts anew in the same folder, because closing it has ended its program. With an agent in it, the conversation goes on. When that cannot be, the window says why, and a shell opens in the folder. It opens in the workspace when the folder is gone or not in it, because nobody would see a terminal that belongs to no workspace. <!-- sync: crates/kw-gui/src/closed.rs::successors -->
- A shell that somebody has left with `exit` is not remembered. Closing a tab or a terminal session counts as moving on, so a finished agent's late answer does not open a tab afterwards.

## An agent that does not start

An agent that does not start gives its prompt back: the question about it opens again with the text and the same agent. <!-- sync: crates/kw-gui/src/dialogs.rs::offer_again -->

## Typing Korean

- The input method of macOS marks a syllable while it is written, or replaces the letter it has just written, or, right after a switch from English, hands over single letters.
- All three give whole syllables: it can read back what was typed last, a letter it replaces is erased in the program when that has it already, and single letters are put together here. <!-- sync: crates/kw-gui/src/hangul.rs::add -->
- The last syllable is shown at the cursor and sent with the next key, a click, a paste, or when the terminal loses the keyboard. It goes along when the view of a terminal is made anew, but not into a program that was started again.
- Places in the text are counted from the first letter ever written, so those that the input method remembers stay right. <!-- sync: crates/kw-gui/src/terminal.rs::Writing --> Such letters go through the input method also when a program wants every key for itself.

## Input methods on X11

- GPUI 0.3.0 gives up an input method for good when a window gets the focus before both have greeted each other, and nobody could type Korean then. So the window opens 300 ms later when `XMODIFIERS` names one. <!-- sync: crates/kw-gui/src/app.rs::GREETING -->
- A terminal tells it where the cursor is each time that changes.

## Colors and fonts

- Colors and fonts of terminals come from the user's Ghostty settings, which are only read.
- Everything around them is ours: warm graphite or paper, and one orange that means "this needs you" and nothing else.
- Every state has its own shape, too. <!-- sync: crates/kw-gui/src/theme.rs::Palette -->
- The content is a sheet with round corners that lies a step higher than the sidebar and the bars around it, so few lines are needed. There are three sizes of text, 15 for titles, 13, and 11 for what comes second, and digits of one width.
- Code has 12.5, and the class diagram grows and shrinks with its zoom. <!-- sync: crates/kw-gui/src/theme.rs::SMALL -->
- Rows of the sidebar, buttons and fields have corners of 6 px, dialogs of 10; rows of files and lists go to the edges.
- Small text has a contrast of at least 4.5 on every ground.

## Look of terminals

- In the same dialog, or in the settings, the user chooses a background, a theme of Ghostty, and the size of the letters for this window. The dialog leaves the terminals in sight, so that it is seen at once. <!-- sync: crates/kw-gui/src/look.rs::look_question --> That is kept in `settings.toml` and counts before the files of Ghostty, which are never written.
- Choosing a theme, also the same one again, takes a background away that was chosen before, because it would hide that of the theme. <!-- sync: crates/kw-gui/src/look.rs::wear_theme -->
- A light background after a dark one, or the other way round, also changes the other colors, because they could not be read any more. <!-- sync: crates/kw-gui/src/ghostty.rs::changed -->

## Drawing as in Ghostty

- Lines, blocks, braille, and the signs of Powerline are drawn by us, so nothing is open between two cells in any font. <!-- sync: crates/kw-gui/src/boxes.rs::shapes -->
- Every kind of line below text, lines above it, `font-feature`, `adjust-cell-height`, `minimum-contrast`, `bold-color`, and `copy-on-select` are followed.
- A cursor blinks every 600 ms, and only where the keyboard is.

## Bell and clipboard

- The tab of a terminal that rang behind others has a bell until somebody looks. <!-- sync: crates/kw-gui/src/shell.rs::ring --> There is no sound.
- Programs may put text into the clipboard (OSC 52), as agents do when the user copies in them, unless `clipboard-write` of Ghostty is `deny` or `ask`; there is no question for `ask`.
- Settings that cannot be read in full count as a no, and a theme can say no, too.
- The text has at most 4 MiB, and control characters are left out.
- Nothing answers a program that wants to read it. <!-- sync: crates/kw-gui/src/emulator.rs::Witness -->

## Finding

- Cmd+F, or Ctrl+Shift+F on Linux, looks through all output with the search of libghostty, for about 4 ms in each frame; the library cannot be stopped within a step, which takes longer when a text is found very often.
- It gives up at 50,000 matches, because each takes memory, and tries again when there is less output, or as many new lines as there were rows. <!-- sync: crates/kw-gui/src/emulator.rs::look -->
- Enter goes to older matches and Shift+Enter to newer ones.
- While a terminal has the keyboard on Linux, Ctrl+Alt+F searches the files of the project instead.

## Links

- While Cmd is held, or Ctrl on Linux, an address or a file below the pointer can be opened, and its target is shown before.
- A click opens only what the last picture has named: when the program has replaced the link meanwhile, or nothing was shown yet, it shows the target.
- The host, or all of a mail address, is always shown in full; addresses without a host, with a user before the host, or with other letters in it than a host can have, are no links.
- Only addresses for a browser or a mail program are handed to the system, whatever a program marks as a link. <!-- sync: crates/kw-gui/src/links.rs::read -->
- Files are looked for from the folder of the terminal and from the root, those of a diff (`a/`, `b/`) from the root first, and open in our editor when they are inside the workspace.

## Keys and mouse of terminals

- Keys and mouse of terminals are those of Ghostty: the beginning and end of a line, words, screens, and prompts, when the shell tells where they are. <!-- sync: crates/kw-gui/src/keys.rs::shortcut -->
- A bar shows the place in the output and can be pulled, lines go by while somebody selects beyond the edge, and dropped files are typed as a shell reads them, after a question when a name has a control character.
- A right click opens a menu unless the program follows the mouse.
