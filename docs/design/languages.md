# Languages of the window

In short:

- The window is in English or Korean. It follows the system unless the settings name a language.
- `kw`, the logs, and everything that agents read stay English.
- A text that a language does not have is shown in English.

## Which language

- `language` in `settings.toml` is `"en"` or `"ko"`. Without it, and with one that nobody knows, the language of the system counts. <!-- sync: crates/kw-core/src/words.rs::Language -->
- Of the languages that the system lists, only the first one counts, as in Orca: whoever has Japanese before Korean gets English. <!-- sync: crates/kw-core/src/words.rs::preferred -->
- "Language" is the first line on the screen for the settings. Each language has its own name there, so that whoever cannot read the others finds it.
- A change counts at once, also for the hints of fields that are open. <!-- sync: crates/kw-gui/src/words.rs::follow --> The library that draws the fields gets the same language.

## What stays English

- `kw` and the logs, because agents and scripts read them. Only the window chooses a language, so the same function of the core gives English in the daemon. <!-- sync: crates/kw-core/src/words.rs::speak -->
- What the window writes for agents: notes about changes, the briefing of another agent, and the task to solve a conflict.
- What it gets from elsewhere: reasons from the daemon, git, and GitHub, and problems in `settings.toml`.
- Names of products, commands, and entries of the settings. The list of commands and the settings are found by their English names, too. <!-- sync: crates/kw-gui/src/commands.rs::words -->

## Where the texts are

- The English text stands in the program and is the key: `t!("Close")`, or with values `t!("Merge {branch}", branch = name)`.
- `tn!(count, "{count} file", "{count} files")` has a form for one and one for more. Korean needs only `other`.
- `later!("…")` marks a text in a constant, which is translated when it is drawn.
- Behind a `|` stands what tells apart words that are the same only in English: `"open|pull request"`.
- Each language has one file, `crates/kw-core/locales/en.json` and `ko.json`. A text that is missing there, or empty, is shown in English. <!-- sync: crates/kw-core/src/words.rs::find --> A conflict comparison's empty class diagram has its own sentence in both files. The texts of a note card, its buttons, hints and "Not checked" mark, the reasons a note cannot be sent or kept open, and the removal warning that names unsaved text or collected notes together also live there. The texts of the card, the line, the list, the sidebar count, and the unknown pull request state are there in the same way; a text that no longer appears in the program is taken out of both files. A walk entry that is gone says that it is no longer there, not that it has already finished, and a failed check whose output terminal was restarted for a running later check says that the check is not finished yet. Both files use the English text as the key. A finished agent whose base cannot be compared says that its branch has no base to compare its commits with, while one whose base lookup failed says that its branch could not be compared with its base, a finished walk with skipped steps says how many are left to look at again, and the tour says where put-off entries stay without pointing at another part of the window, with the English value matching its key.
- A sentence is one text. Parts that are put together have another order in other languages.

## A new text

1. Write it with `t!` in the window.
2. `KW_WRITE_TEXTS=1 cargo nextest run -p kw-gui words::tests` writes it into `en.json`.
3. Translate it in `ko.json`.

Tests fail when a text is not in the English file, when that file has one nobody uses, when a translation is missing or has other values in braces, and when a text of the window is not marked. They read the source for that. <!-- sync: crates/kw-gui/src/words.rs::unmarked -->

## Longer texts

- A place for text grows or wraps. The three views in the title bar are all as wide as the longest name needs, and never narrower than the usual width that keeps the same labels steady across fonts; they show only their signs when the window has no room for that. <!-- sync: crates/kw-gui/src/title_bar.rs::widths -->
- A test opens the dialogs with texts that are half as long again, and short ones twice as long, and looks whether anything reaches their edge. In the smallest window with the largest text, "Close" on the screen for the settings may still be cut off, because a second line of buttons would hide the settings; Esc closes it. <!-- sync: crates/kw-gui/tests/words.rs::holds_its_content -->
- `KW_GUI_LANGUAGE=ko` and `KW_GUI_LONG=1` give the pictures of all tests in Korean or with longer texts, together with `KW_GUI_SHOTS`. Tests that read texts fail then.

## Another language

Add it to `Language` with its own name, make its file, and let somebody read it over who speaks it. `form` says which forms its numbers have. <!-- sync: crates/kw-core/src/words.rs::form -->
