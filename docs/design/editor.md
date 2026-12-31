# Files, editor, and review

In short:

- Files are read and saved by the daemon, never outside of the workspace.
- The editor checks code with the language servers the user has installed.
- Markdown opens as its readers see it, with the source beside it or in its place.
- Unsaved text is kept by the daemon and blocks the removal of a worktree.

`Files` requests list, read, find, and change the files of a workspace, with or without git. <!-- sync: crates/kw-app/src/files.rs::WorkFiles --> Paths begin at the root of the workspace.

## Looking

- The client names the folders and files it shows, with the marks they had, and gets only what is different.
- A mark comes from the size, times, and number of a file, so nothing is read for one that stayed the same. <!-- sync: crates/kw-app/src/api.rs::FileAsk -->
- Visible folders, files in tabs, and preview pictures are watched without following folders, and a change only says when to look again.
- The daemon uses kqueue on macOS and one shared inotify instance on Linux through `rustix`. It watches at most 64 paths in at most 8 connections, counting each file, folder, and needed parent folder, leaves the system descriptor limit unchanged (256 by default on macOS), wraps events briefly, and resolves watched paths again after events and about every 30 seconds. <!-- sync: crates/kw-host/src/watch.rs::MOST_WATCHES=64 --> <!-- sync: crates/kw-host/src/watch.rs::MOST_CONNECTIONS=8 -->
- A path on a network file system (on macOS including `/Volumes` and any volume the system does not call local), a watch that cannot open, or more than 64 watched paths without pictures leaves the window polling as before. Request-shape errors such as parent traversal or `.git` names stop retries until the targets change when every requested path is refused; otherwise such a path is left out like any other target the daemon refuses. When pictures would push past the limit the window asks again without them, and disk-dependent failures are retried with backoff while polling continues; the backoff resets after a watch stays open for 30 seconds. A target that currently leads outside the workspace or into git data is left out on its own: the daemon names it when the watch opens and the window looks at only the left-out paths every couple of seconds while the window is active, while the rest stay watched; when the set of left-out paths changes, the watch opens again. Unusable or unreadable picture paths are left out on their own off the UI thread and filtered again when a watch ends, and picture news waits for the event gap up to two seconds and only wakes previews when it concerns a watched picture. A watch claims its connection slot and one registration for its workspace folder before touching the disk, refuses to open while fewer than 64 descriptors would remain and ends when fewer remain later, allows up to four looks to wait on one workspace, one for each set of paths: the same paths wait briefly for the first to end and are refused as busy if it does not, which the window retries after the usual pause and shows as a reason only after it happens twice, triggers a full look once it opens, ends with its client or when the workspace folder changes, watches missing paths, paths below a non-folder or a link loop, links from their nearest existing folder and folders along the way to a link's target, retries an unreadable path every two seconds, watches ancestor folders so a renamed folder is noticed, resolves paths again only after events that can change bindings, resolves a path that disappeared while it was being bound again, binds them again when they change, and opens a new connection before the old one closes. The input thread wakes a quiet watch when its client leaves without waiting for a tick, and the watch resolves its paths again about every 30 seconds and every two seconds while a path is unreadable or to check the descriptor reserve. On macOS an attributes-only event is ignored when the file's size and times did not change, because a read-only mapping raises one. Where both connections together would exceed 64 slots, the old one closes first and the window retries. A Linux queue overflow asks for all watched paths again; on macOS an ancestor event reports only paths whose identity or existence changed.

## Saving

- Saving compares the file on disk with the one the text began with, and writes nothing when somebody else has changed it.
- A deleted file comes back only when the user saves it, not by itself, and never in a worktree that is gone.
- The file is written in place, so its mode, links, and watchers stay; when that fails, the old content is put back. <!-- sync: crates/kw-host/src/tree.rs::DiskTree -->

## Text

- Text is UTF-8 up to 10 MiB, with its mark at the beginning and its line breaks kept.
- In a file with both kinds, all become the one that most lines have when it is saved, as in VSCode. <!-- sync: crates/kw-core/src/text.rs::LARGEST_FILE -->
- A file with other bytes can be read but not changed, because saving would lose them.

## Nothing outside

- Links are followed for reading only.
- Whatever they lead to outside of the workspace is never written, moved, or deleted. The same holds for the data of git, and for folders with another workspace in them, also when a link leads there under another name. <!-- sync: crates/kw-host/src/tree.rs::check_git -->

## Finding

- Names and text are looked for in the files that git does not ignore, with four threads. <!-- sync: crates/kw-host/src/search.rs::THREADS=4 -->
- Worktrees of the same project inside of the workspace are left out: they are other copies of the same files.
- A search ends after 2000 matches, after 15 seconds, or when the next one begins.
- In a copy of the sources of Orca (27,916 files) the names take 0.1 s, a search 0.6 s, and both 17 MB.
- `cargo run --release -p kw-host --example measure -- <folder> <text>` measures it.

## In the window

### Files

- Files stand in a panel on the right, which also has the search and the changes.
- The window watches the folders that are open and the files in tabs in the selected workspace, and looks at them every 30 seconds as a slow sweep. <!-- sync: crates/kw-gui/src/files.rs::Files --> <!-- sync: crates/kw-gui/src/files.rs::WATCH_SWEEP=30 -->
- Where watching fails or the daemon is older, it looks about every two seconds, and less often where the disk is slow. The window keeps one look in flight for its workspace, runs another when its answer arrives, and asks another workspace at once.
- A look that runs past its time limit says why for paths that have no content yet; a lost connection leaves them as they were and has its own message.
- Folders with nothing but one folder in them share a row. <!-- sync: crates/kw-core/src/explorer.rs::rows -->
- Files and folders of other applications are dropped into the explorer, up to 256 at once. <!-- sync: crates/kw-gui/src/bring.rs::MOST=256 --> They are copied, never moved.
  - The folder that gets them is marked, and a closed one opens after half a second. Below all rows it is the workspace itself.
  - Where a name is taken, the copy gets another one, such as `notes copy.md`. Nothing is replaced.
  - A copy gets its name only once it is whole. Until then it is called `.killerwhale-copy-…`, which the window does not show, but git and agents can see. When it fails, nothing of it stays, the window says which one and why, and the others are still copied. When the user stops it, nothing of it stays either, the rest is left out, and nothing is said. It goes on when the window is closed. <!-- sync: crates/kw-host/src/bring.rs::copy_whole -->
  - Links are left out, and the window says how many: they would lead out of the workspace.
  - When the daemon is killed halfway, a folder or file `.killerwhale-copy-…` stays, which can be deleted.
- Deleting puts something in the trash without a question; when there is none, it is deleted for good only after one.
- Files below it that are not saved are saved before, and nothing is deleted when that fails.

### Editing

- A file has one text, also when it is in several places of the window.
- What was typed is given to the daemon in the first pause of a second, or after three to four seconds without one, with the version it began with, so it is there again after a restart, and what an agent wrote meanwhile is noticed. <!-- sync: crates/kw-gui/src/store.rs::LONGEST_UNSAVED -->
- When the daemon does not take it, the window tries again every second, and asks before it goes while the text, a commit message, or a remark is still not kept. <!-- sync: crates/kw-core/src/buffer.rs::Buffer -->
- New content on disk is shown at once when nothing is unsaved. Otherwise both stay, and the user compares, reloads, overwrites, or goes on.
- Saving without being asked is off at first.
- While a file is moved or deleted, nothing writes it. <!-- sync: crates/kw-gui/src/editor.rs::FileView -->
- Files with unsaved text and the sixteen seen last stay in memory. <!-- sync: crates/kw-gui/src/open_files.rs::MOST_CLEAN=16 -->
- The application does not end without the daemon while text is unsaved, unless the user gives it up.

### Markdown

- A tab of a Markdown file has three views: Source, Side by side, and Preview. <!-- sync: crates/kw-gui/src/editor.rs::Reading --> It opens with the preview, and with the source when it is empty, has unsaved text from before, or is opened at a line.
- `cmd+shift+v`, on Linux `ctrl+shift+v`, changes between the source and the preview. `markdown_preview = false` below `[editor]` opens the source first.
- The preview shows front matter, tables, task lists, footnotes, code in colors with a button to copy it, HTML, and the notes of GitHub such as `[!NOTE]`. It can only be read; text in it can be selected and copied.
- **HTML as on GitHub.** The library draws HTML, but nothing that begins in one block and ends in another one. So the text is prepared first, and what needs no change stays as it is: <!-- sync: crates/kw-core/src/markdown/github.rs::show -->
  - `<details>` opens and closes with a click on its summary. A link to a heading in a closed one opens it. Footnotes and addresses of links that have one line stay in the text when they are in a closed one, because the rest of it may name them. <!-- sync: crates/kw-core/src/markdown/github.rs::Fold -->
  - `<picture>`, `#gh-dark-mode-only`, and `#gh-light-mode-only` show the picture for a light or a dark window.
  - Tables, lists, and quotes in HTML may have Markdown and empty lines in them. With a line of text right behind them in the same quote or item, or an empty line in a comment, they are left to the library, which shows all of the text.
  - Tables in HTML have cells over several columns and rows, each on its side. Those with more than 400 cells, a title, or words outside of their cells are drawn by the library, without that. <!-- sync: crates/kw-core/src/markdown/github.rs::table -->
  - Columns and pictures with a width such as `50%` get this part of the table or of the text. <!-- sync: crates/kw-core/src/markdown/github.rs::COLUMN=820.0 -->
  - Pictures beside each other, such as badges, stay in one line with a gap between them.
  - `:rocket:` and the like are emoji, but not in code.
  - Text does not flow around a picture with `align`. It stands on its side above the text.
- It follows what is typed or written by an agent after the first pause, and stays where the reader is. The library would read only the end of a text that has grown, and could see something else in it than in the whole text, so it always gets all of it. Beside the source the preview goes along with the cursor. <!-- sync: crates/kw-gui/src/preview.rs::Preview -->
- **Links.** A heading in this or another file goes on top, `file.rs#L10` and `file.rs:10:5` open at the line, and a web page opens in the browser. The address is shown before the click. Anything else, such as another scheme, does nothing. <!-- sync: crates/kw-core/src/markdown.rs::link -->
- **Pictures.** Those in the text itself, and files of the workspace up to 20 MiB, never behind a link that leads out of it. The window reads them one after the other on another thread, and looks again when the watch reports a change, when a preview brings a picture back into view, every two seconds while a visible local picture is outside the watch, and every 30 seconds while all of them are watched. The first 32 local pictures of a text are watched in text order, so scrolling does not keep replacing the watch, and a link that passes through git data is left out like one that leads out of the workspace. Pictures are added only while they fit in a reserve under the 64-path limit, so open files and folders come first and pictures left out stay on the two-second check, and picture news waits at most two seconds even in the background. <!-- sync: crates/kw-gui/src/pictures.rs::stamp_of --> <!-- sync: crates/kw-gui/src/pictures.rs::PICTURE_SWEEP=30 --> <!-- sync: crates/kw-gui/src/pictures.rs::MOST_WATCHED_PICTURES=32 --> Their description is shown when there is none.
- **Pictures from the web.** They are only loaded when the user wants them: with "Load" above the text, for the pictures that are in this text now, or always with `web_pictures = true` below `[editor]`. A request tells whoever wrote the text who reads it, and an agent could put what it has read into the address. `curl` asks for them, only with `https`, up to 10 MiB and 10 seconds each, four at the same time, and each again when the preview comes back. <!-- sync: crates/kw-gui/src/web.rs::fetch -->
- **Pictures that use up the memory.** An animation stands still, more than 64 million pixels are not decoded, and as many are kept for one text. Those that nobody has seen for the longest time go first.
- **Drawings (SVG).** A few letters of one can ask for any amount of time and memory, in more ways than can be counted before. So a process of its own draws each of them, `killerwhale --draw`, and the window only gets the pixels. <!-- sync: crates/kw-gui/src/drawings.rs::draw --> That process ends itself after 512 MiB, 5 seconds of the processor, or 30 seconds in all, and the description is shown instead. <!-- sync: crates/kw-gui/src/drawings.rs::watch --> After 20 seconds for files that turned out to be no picture, a text gets no more drawings until it changes or is opened again. It opens no files that a drawing names. Pictures in the drawing itself, such as the logo in a badge, are shown.
- **Contents.** "Contents" above a preview, which is there when the text has headings, shows its headings beside it, each a little further in than the one above it in rank. A click goes there, also into a closed part, which opens. <!-- sync: crates/kw-gui/src/reading.rs::contents -->
- **Search.** `cmd+f`, on Linux `ctrl+f`, or "Find" looks for words in what the reader sees, whatever the case of their letters. All places are marked, at most 1000 of them; in a table of HTML, and in the summary of a closed part, the whole cell or line is. What a diagram was written as is not searched. <!-- sync: crates/kw-gui/src/preview.rs::MOST_FOUND=1000 --> Enter goes to the next one and `shift+enter` to the one before, round at both ends; Escape ends it, and gives the keyboard back to whoever had it. When the text changes, it is searched again and the reader stays where they are. Beside the source the keys go to the half that has the keyboard.
- **Diagrams.** A block of code in the language `mermaid` is drawn, by the same process as a drawing and within the same limits, in light or dark colors as the window. <!-- sync: crates/kw-gui/src/drawings.rs::draw_diagram --> One with a mistake, or of more than 100000 letters, shows its source and why it is not drawn. <!-- sync: crates/kw-core/src/markdown/diagram.rs::LONGEST_DIAGRAM=100_000 --> All diagrams and drawings of a text together have 20 seconds for those that fail, and four times as much for diagrams that are drawn; the time begins anew when the text changes, so somebody who writes one is not stopped. <!-- sync: crates/kw-gui/src/pictures.rs::MOST_WASTED --> Tags for the look of a word are left out. The library draws the usual kinds of Mermaid, not in every detail as Mermaid itself does. Its links and scripts do nothing.
- **Texts that would end the window.** Whoever draws Markdown goes down with every level, so a hostile file could use up the stack, and again with every start that opens it. A thread with a large stack reads each text first, with the options of the library that draws it: with others it would see another text. Front matter is read as a plain text as well, because that library does so at first. <!-- sync: crates/kw-core/src/markdown.rs::examine --> There is no preview, and the window says why, for more than 1 MiB, 20,000 lines, or 64 levels, and for a part with more than 128 KiB of text or 20,000 pieces. Code may be longer, except for one line of it.

### Language servers

- Files are checked, completed, explained, and formatted by programs that speak the language server protocol. <!-- sync: crates/kw-lsp/src/client.rs::Client -->
- The list is chosen: <!-- sync: crates/kw-core/src/languages.rs::TOOLS --> rust-analyzer, typescript-language-server, Biome, ESLint, basedpyright or pyright, Ruff, gopls, clangd, sourcekit-lsp, and the servers for shell, JSON, YAML, CSS, and HTML.
- Biome and ESLint only run in projects that have set them up.
- **Which program.** Only what the user has installed and finds in their terminal. Nothing is downloaded, and no program is taken from the project itself. The line below the text says what is missing or what has failed. <!-- sync: crates/kw-gui/src/languages.rs::Installed -->
- **How many.** They are children of the window with a process group of their own, because some take gigabytes. One works for a whole monorepo where it can. Six run at most, the one used least lately makes room, and one that no open file needs ends after five minutes. <!-- sync: crates/kw-gui/src/languages.rs::MOST_SERVERS=6 --> One that crashes starts again when the user goes on after a rest, three times at most.
- **What agents write.** Servers hear which files have changed, from the same looks at git that the changes use, so a file is asked about again when an agent has changed what it depends on. <!-- sync: crates/kw-gui/src/languages.rs::touched -->
- **Places.** The editor counts letters and most servers UTF-16 units. <!-- sync: crates/kw-lsp/src/positions.rs::convert --> Problems found in an older text move along with what was typed since then.
- **Trying one.** `cargo run -p kw-lsp --example ask -- <folder> <file> <language> <program>` shows what a real server answers and how long it takes.

## Reviewing changes

### Changes

- Changes stand in the same panel, and in a view that compares all of them in one list. git is asked only for the selected workspace, and for the worktrees of an open conflict comparison while Merge order is visible, and only while one of the views is visible: every two seconds, every fifteen when the window is in the background, and less often where git is slow. <!-- sync: crates/kw-gui/src/trees.rs::pause -->
- A file is compared when somebody scrolls to it, on another thread, and again when its stamp changes.
- The stamp comes from the blob ids and from the size and times of the file on disk, so nothing is read for it. <!-- sync: crates/kw-core/src/source_control.rs::stamp -->
- A look that failed is said and never shown as a tree without changes.
- Lines that are too long are scrolled sideways, all of them together, with the wheel or the bar below them, unless they are wrapped. <!-- sync: crates/kw-gui/src/sideways.rs::Sideways -->
- The three views opened last stay ready while they have a tab. <!-- sync: crates/kw-gui/src/shell.rs::MOST_REVIEWS=3 -->

### Notes

- A review opens with the lines or the class diagram according to "Show changes as a class diagram first"; going to a file or a member shows its lines in that review without changing the setting, and changing Wrap, Side by side, or Whitespace there keeps both those lines and the setting, while an explicit switch changes the setting and a file list that arrives after it does not switch the display mode back. When the settings cannot be read, an explicit switch changes this review locally and says why the setting was not written, including from a local diagram or a lines preview, while the dedicated class diagram command still shows the diagram locally without saving it, and a later style change does not save that local diagram either. A member clicked before the file list arrives opens its line when the list comes, an outdated branch reply, an older uncommitted snapshot without the file, or a failed non-uncommitted direct lookup keeps the pending destination for the next list while an uncommitted direct lookup failure clears it, and a later file or member selection replaces an earlier pending destination so the reply does not jump back. A member beyond the file-list cap opens directly by path from the uncapped change set, keeping its rename source, area, and comparison, and pinned rows missing from the capped list lower the count of files not shown; an uncommitted one uses a single-path lookup for both staged and unstaged entries, including when only a staged row was listed and the unstaged side may be capped. Conflicts are left out of pinned rows, a destination that no longer belongs to the comparison or cannot be resolved restores the mode the user was in before the pending preview and keeps an error, while a completed jump or a file opened in lines makes its lines preview the mode to restore next time, stepping or scrolling settles the current mode as the next restore point and cancels a pending lookup and clears an open-file error, a newer list clears an older open-file error, an immutable commit or incoming scope ignores working-tree look failures, a list that has not arrived yet says it is looking rather than reporting a working-tree failure, a fresh lookup that finds no changes clears a pending jump, and a daemon failure is shown with its own reason. Pinned paths refresh in one bounded request whenever the list refreshes or the working-tree poll finds it unchanged; only visible reviews with pinned files poll, polls coalesce behind one delayed request whose wait grows with its own duration after every answer, immutable commit and incoming scopes skip polls and same-tree follows, an unchanged poll wakes only those reviews, unchanged rows keep their lines and chosen compare state and a failed refresh marks the review as possibly out of date apart from list-read failures, changed rows are read again, and rows that no longer belong disappear, and a deferred lookup that finishes after the user chose Classes or after a newer snapshot satisfied the jump is ignored. A conflict comparison that shows only some files also includes a rename's old and new names across both sides before filtering lines or classes, prefers the clicked path over its rename alias, keeps a clicked target pending until its alias appears unless a newer choice replaces it, and a capped conflict list fetches its fixed paths only into the file list, lowering the not-shown count, keeping old rows while a new lookup is on its way, and saying why instead of showing an empty list when the lookup fails, without touching an open-file error or a newer destination, switches all its sides together between lines and classes locally from the Classes shortcut, but keeps both modes out of the shared setting, its diagram, its pinned refreshes, and its member jumps within the files it opened with, and a hidden side waits for visibility before applying widened rename aliases, a failed working-tree look marks a visible side as possibly out of date until a newer tree arrives; selecting the mode already shown, in a conflict comparison or while settings cannot be read, does nothing and keeps a pending jump.
- Notes about lines are written below them: with a click or a drag on the line numbers, or for the change the user stepped to. They belong to the version in the working tree, so commits take none, and neither does a staged version with newer changes.
- All notes of a worktree go to one of its agents, or to a new one, as text in Orca's form. <!-- sync: crates/kw-core/src/notes.rs::describe --> They are gone once the agent has them, and stay when it refused.
- A note that is still being written is kept when its view is closed or the application quits.
- Line numbers do not follow later changes of the file, as in Orca. <!-- sync: crates/kw-gui/src/notes.rs::Notes -->

### Colors of code

- Colors of code come from tree-sitter for a chosen set of languages, in the editor, in the review of changes, and in code in Markdown, where the name of the language may be written as `Rust` or `RUST`, too. Another mix of capitals, such as `rUST`, stays plain, because the library knows each spelling by itself. <!-- sync: crates/kw-gui/src/syntax.rs::NAMES -->
- Script and style parts inside of HTML, Svelte, and Astro have the colors of their own language, and so have expressions. The library reads up to 512 such parts when it gets a text, and up to 128 more each time that it is asked for colors. One of more than 512 KB stays plain.
  - Styles in SCSS or Less have the colors of CSS, as files in them do, because the library has no others. Scripts of Svelte and Astro are read as TypeScript, which JavaScript is part of.
  - The review asks piece by piece. Of more than about 16,000 parts in one file the last ones stay plain there, and so do those that are not found within three seconds. A part that was begun is read to its end, and the last question, for the colors of the whole file, may begin up to 128 more. The first reading has no such end, so a text made to be slow, such as one of thousands of open brackets, takes long, and the review shows its changes only then. The window stays free meanwhile. <!-- sync: crates/kw-gui/src/syntax.rs::LONGEST -->
  - The preview of Markdown colors its code while it draws, as the library does it, and the window waits for that. So a block of more than 32 KB stays plain there, also one in HTML. So does one that takes longer than a quarter of a second to read, which only happens when it was made to be slow. The library does not always look at the time, so there are texts, such as thousands of `%Q(` in Java, for which the window waits much longer. <!-- sync: crates/kw-gui/src/syntax.rs::LONGEST_READING -->
  - The libraries for YAML, Bash, Kotlin, and Ruby end the whole program when more is open at once than fits into 1024 bytes, such as parts of YAML inside of each other, and Ruby also when a text such as `<<END` has an end of more than 255 bytes. So the application stands between them and tree-sitter: when what is open does not fit, the library forgets it and reads on. For Bash a new scanner takes over each time that it is told what is open, because the old one keeps some of what it had before. The rest of such a text can have wrong colors or none. <!-- sync: crates/kw-gui/src/grammar.rs::guarded -->
  - That was compared with the scanners of the versions that `Cargo.lock` names. Whoever takes a new version of one of the four compares its `serialize` and `deserialize` again, and that it keeps nothing outside of its scanner. One that is laid out in another way as a whole is not used, and its files stay plain.
  - The editor asks for what is in view whenever it draws. With more than 128 parts in view that are not read yet, the last ones get their colors when it draws the next time.
  - The preview of Markdown asks once for each block of code, so in one block those after the first 640 stay plain.
- Where the source of Markdown is shown, a block of code has the colors of its language. Parts of it in yet another language, such as a script inside of HTML, stay plain there and have their colors in the preview.
- The rules of the library for GraphQL, Lua, Protocol Buffers, CMake, Svelte, Astro, and diffs miss colors or give wrong ones. They are corrected when the window starts. <!-- sync: crates/kw-gui/src/syntax.rs::prepare -->
- A file without an ending that begins with `#!` has the language of the program named there. <!-- sync: crates/kw-gui/src/syntax.rs::language_of -->
- Other files are shown without colors. <!-- sync: crates/kw-gui/src/syntax.rs::language -->
