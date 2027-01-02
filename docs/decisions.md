# Open decisions

What was decided while building, without asking first. Each one works today and can be changed. The decisions of the user are in the [architecture](architecture.md#decisions).

A new entry gets one row: what was chosen, and the reason, in at most three sentences.

## Terminals and daemon

| Decision | What it is now, and why |
| --- | --- |
| Terminal library | Only `libghostty-vt`, the public C API for terminal state. Drawing and input are ours. The full `ghostty.h` is internal to the Ghostty macOS app and changes without notice |
| Rust binding for libghostty | `libghostty-rs` pinned to a git commit, because its published release cannot build the library from source. Move to a release when one can |
| Data folder | `~/.killerwhale` on both systems, like the agents' own folders. One place to look at, back up, or delete |
| Settings in a file | `settings.toml` has what the user chooses, the database what the window remembers by itself, such as tabs and widths. What is done around agents (watching for conflicts, going on after a limit, staying awake) is in `[agents]` of the file. Whether checkpoints are kept is not, because turning that off deletes them, which a slip in a text file should not do; nor are the checks of projects, because a check is a command the user has to agree to |
| Starting the daemon | Any client starts it on demand. No login item or system service is installed |
| Stopping the daemon | Refused while terminals run, because agents would end. `--force` ends them |
| Terminals that were cut off | Shells and agents with a conversation start again when their tab is shown, as Orca does for its panes. Not all at once, because many agents would start that nobody needs now. Commands such as `make deploy` wait for the user, because running them twice may do harm |
| Ending a terminal | Everything of its session ends, servers in the background included. They would keep ports and the folder otherwise |
| Environment of terminals | Clean, as after a login, and not that of whoever started the daemon. Otherwise a terminal would depend on where the first `kw` ran |
| Staying awake | On while agents work, and off in Orca until the user turns it on. Work that stands still because the computer slept is the worse surprise. An agent silent for more than two hours stops keeping the computer awake even if its state still says that it works or may still have background work, unless its unchanged title still shows work |
| Older formats | What 0.1.0 and later versions have stored is read by every newer one, archives and settings included; what was stored before 0.1.0 is not. The protocol number stays the same as long as only requests and optional fields are added, and what an older daemon does not know yet asks for its restart. It gets another number when an older side would misunderstand a newer one; it became 2 when waiting for background work became a state of its own, and 3 when pull request answers in the news carry a state revision and the look keeps the reminder |
| Going back to an older version | Not supported: 0.1.2 and older cannot read an agent stored while it waited for background work and drop that record. Review notes and agents started with notes use their own requests, so a daemon that predates their safeguards refuses them instead of ignoring them |

## Workspaces

| Decision | What it is now, and why |
| --- | --- |
| Removing a worktree | Archive by default, so it can be brought back. Orca deletes. Permanent deletion needs a confirmation per kind of loss |
| Archived places | The path and ports of an archived worktree stay reserved, so restoring does not collide |
| Ports | Ten ports per worktree from 41000, so dev servers of parallel worktrees do not collide |
| Ignored files of archived worktrees | Kept on disk next to the original place, because git cannot store them. Only build and test folders with the tag of a cache are deleted. `node_modules` stays, because nothing tells whether somebody has patched a package, and a restored worktree works at once |
| Restoring without the checkout hook | The hook ran when the worktree was created, and could overwrite what the archive brings back |
| Commits of a worktree without a branch | Permanent deletion puts them on a new branch, `detached-<name>-<commit>`, as Orca does. When that fails nothing is deleted; Orca deletes and shows the command that recovers them. Commits the user has reset away before are only in the reflog of the worktree and go with it, as with `git worktree remove` and in Orca. git may delete them at its next cleanup |
| Branch of a deleted worktree | Deleted with it when it is merged, as Orca does, and kept otherwise |
| Private files in an archive | `.env` and other ignored files stay on disk next to the old place, and are never written into git |
| `--lose running` | Ends the terminals of the worktree. Programs outside of killerwhale are never ended, and block the removal |
| Programs started with `sudo` | A terminal with one counts in every workspace, because the system does not tell the folder of another user's program |
| Shells in other terminals | They block a removal unless their terminal shows a waiting prompt. `dash` always counts, because it does not show that it waits |
| Identity of a workspace | Its folder (file number and creation time), and not its path, so it survives `git worktree move` |
| Order of new projects | User decision: at the bottom, also below the groups. What is new is told from what was there by a list of all places in the look of the window, which a window before 0.1.1 ignores and a daemon before 0.1.1 does not keep: until that is restarted, the panel is as before after each start of the window |
| Groups of projects | Names the user gives, on one level. Orca also has groups in groups and makes them from the folders it scans |

## Agents

| Decision | What it is now, and why |
| --- | --- |
| Hooks in the user's settings | User decision: added by themselves to every installed agent, as Orca does, because nobody should have to install something before they are told that an agent is done. What the user takes out stays out, and `add_hooks` in `settings.toml` turns it off. What they changed in our entries stays, too, so those do not follow when killerwhale moves. The user is told before the first one is written, in the first questions, above the terminals, or by the first `kw` command they read, and can say no there. An agent that runs `kw` in a terminal of another application counts as the user then, because nothing tells the two apart. Who used a version that said nothing is told once what was added, and can have it taken out (#45). Only for the usual data folder, so that a try with another one changes nothing. Nothing is written when the shell of the user does not tell where the settings are |
| Codex trust | Left to the user. Orca writes the trust hashes itself |
| Limits of agents that do not run | Asked only when the user asks. Grok and OpenCode start a service of their own for the answer, which may go on; at first they were asked only while they ran, and so the user never saw theirs |
| Agents that run as `cursor-agent` | They are shown as Grok, so that none of them is overlooked, also the older program of Cursor, which was another one. We start, resume, and ask them only as `grok`, so somebody who has only `cursor-agent` sees no limits and cannot start one from the window |
| Limits in the status bar | A limit that is used up is not shown there when none of its agents works in the project, because it stops nobody there; the panel has it. The limit of a single model comes into the bar from 90% on |
| Limits without tokens | Orca reads the agents' tokens and calls the providers. We only use what the agents tell. So those of Gemini CLI and of OpenCode before 2.2 stay unknown. Google's terms forbid other programs to ask its service |
| Subagents of other agents | From their hooks, or a plugin of ours. OpenCode 1, and OpenCode's `run` and `mini` do not tell. Only OpenCode was tried with the real program, against a model of our own; the others follow their published source |
| Subagents after a restart | Not stored. They end with their agent, and a restarted agent tells about new ones |
| Several conversations in one OpenCode | A terminal counts as doing what it shows. One that goes on in the background of the server is not seen until it is shown again |
| Agents in other terminals | All that have a terminal are shown, those outside every workspace as unregistered. Removing a workspace cannot pull the folder away from them |
| Agents of other applications | Known to the daemon and to `kw`, but not shown in the window (user request) |
| Prompts to silent agents | Refused unless `--unsure` is given. Without hooks nobody can say whether Enter would allow something |
| Titles that end a question | A title that rested and shows work again counts as an answer, because hooks tell about it only after the work. A program that prints two such titles while a question is open could fake that |
| Interrupting background work | After Ctrl-C an agent that still has work in the background waits for it, because the interrupt ends only the turn, while Ctrl-C at an idle background wait finishes it with background doubt after three seconds; an unconfirmed Claude wait after a cancelled turn becomes interrupted with background doubt after three seconds unless child work proves it continues, while a turn ending without a task list after a started background task keeps its outcome and background doubt; when a subagent question is open during a waited turn, Escape closes that question and returns to waiting |
| Changing the agent | The next one starts in the same terminal, so that the tab, the task and the mail stay, and the old output is above it. It gets the talk as text in its first prompt. A summary by the old agent would be better, but costs usage and is not possible after a limit |
| Agents after a usage limit | They go on by themselves only when the user has said so, because it spends their usage, also a week later when they may have forgotten the agent. The window asks once, when a limit has stopped an agent for the first time; `kw limits --resume on\|off`, a command of the window, and the settings change the answer. Agents cannot ask for it through `kw`. This is no wall, because their programs can write the file as the user can |
| Costs and scores | At the prices of the API, also with a subscription, because a plan has no price for one task. Prices are in the program and get old with it, so their date is shown; asking for them would be a request to the network. Scores are only shown, and nothing chooses an agent by them. A review is what the user says is one, because nobody can tell that from the words of a prompt |
| Waiting for background work | A state of its own, with a ring and square in the sidebar and diagram. It does not become unknown after 30 minutes of silence, but after four hours without a report, because the end can be lost. A begun tool keeps a working agent for the same four hours, and our OpenCode and Pi extensions repeat a report every three minutes while a turn runs |

## Orchestration

| Decision | What it is now, and why |
| --- | --- |
| Coordinators | A terminal coordinates one open run at a time, and coordinating another releases the first. Mail then always has one reader |
| A worker that cannot start | Its task has failed and is tried again only with `--retry`, as in Orca, because the reason rarely goes away by itself |
| Mail | Agents are only told that there is mail, and fetch it with `kw mail check` |
| Who may decide | Workers only about what is below their own task, and nobody in a run answers a question for the user. Names of terminals are believed, because programs of the same user can do everything the user can |
| Graph of agents and subagents | A tab with one tree for each agent the user started, for the whole project. A line means that one was told to have started the other |

## Source control and merging

| Decision | What it is now, and why |
| --- | --- |
| Discarded changes | Gone after a confirmation, as in Orca. A copy would have to be kept and cleaned up somewhere |
| Rewriting commits | No button amends, rebases, or pushes by force. The terminal is there for that |
| Merging the base | A merge, and not a rebase as in Orca: nothing here rewrites commits an agent or a pull request may already use |
| Asking GitHub about pull requests | By itself, in the background, with the user's `gh`, because Orca does and the list would be old otherwise. Only while the window is in front, at most one question every ten seconds after the first round, except right after the user has done something with the branch. Who does not want it signs `gh` out or does not install it; a switch can follow |
| Conflicts between worktrees | Agents are told, not only the user. They are the ones who can keep a change small while it is made. `kw conflicts --watch show` or the tab "Merge order" turns that off, and `off` also the looking |
| Solving a conflict | By an agent in the worktree that comes later, and only when the user starts it. Its task is shown before, because it asks the agent to merge into the branch of that worktree. Not while another agent may be at work there |
| Checks of worktrees | Never without a command from the user, and by themselves only when they want that, because tests can take long and cost battery. The window asks about it once for each project that is added there: right after the first one, and later in a line above the terminals, which is in nobody's way (#44). The command the files of the project tell is only a suggestion, and none is made when they tell more than one. The swap check is off at first, because most projects need a command to prepare a fresh copy |
| Checkpoints of files | Kept without being asked, because nobody knows beforehand which turn goes wrong, and only in our own folder. Files that git does not ignore are copied there, which can include secrets that somebody forgot to ignore; the folder is readable only by the user, and `kw rewind --keep off` deletes it |
| Class diagram | Relations of declarations only, for twelve languages, with rules after `draftsman` but parsers of our own. Read anew for each question in a short process, without a cache: a few seconds for the largest repositories, and no memory in between |
| Changes of all worktrees: conflicts | Looked for by the tab itself, also while the watch is on, because the watch does not say which changes it has looked at. When several have changed the same file, or a capped list leaves files out while another worktree has changes, once for each state of the changes |
| Changes of all worktrees: main worktree | Counts like the others, because agents work there, too. It has no changes, and is not shown, while nobody does |
| Class diagram: JavaScript, Swift, PHP, and Ruby | All four are in, although `kw` grows by 7.9 MB, from 37.6 to 45.5 MB. Swift is about half of that, Ruby and PHP a quarter each, and JavaScript has 0.4 MB. Leaving Swift out would be the way to win most of it back |

## Files and editor

| Decision | What it is now, and why |
| --- | --- |
| Editor | The one of `gpui-component`: tree-sitter colors, folding, find and replace, several cursors, and wrapping. An own one would take much longer without being better at first |
| Saving files | In place, as Orca and VSCode do. A new file in the place of the old one would survive a power failure, but lose links and some attributes |
| Files with other encodings | Read only. Orca saves them as UTF-8 after a question, which loses the bytes it could not read |
| Unsaved text | Kept by the daemon in the document of the window, as Orca does in its session. A deletion of the worktree, or taking its project off the list, has to be confirmed with `--lose unsaved-files`, and an archive keeps it. A worktree that somebody else removed stays in the list as missing while it has unsaved text or collected notes, also when another one is in its place by now; giving the text up touches nothing there, and collected notes count with unsaved text in the removal warning |
| Watching files | Visible folders, open files, and preview pictures are watched without following folders: kqueue on macOS and one shared inotify instance on Linux through `rustix`, where events only say when to look and `FileAsk::Look` marks decide what changed. kqueue is used instead of FSEvents because FSEvents always follows subfolders, the daemon watches at most 64 paths in at most 8 connections without raising the descriptor limit, and anything that cannot be watched falls back to polling as before; details are in [the editor design](design/editor.md#looking) |
| Languages with colors | 30 that `gpui-component` has a grammar for and that are common. The seven added in 0.1.2 (Svelte, Astro, GraphQL, Protocol Buffers, CMake, Lua, diffs) make the program 383 KB larger, 83.6 MB in all, so none was left out. Scala, Elixir, and Zig can follow when somebody asks, while Vue and Dart would need a grammar from elsewhere |
| Language servers | On at first, with a command that turns them off. Like in every editor, some run code of the project, such as build scripts and lint rules. The agents beside them do that anyway |
| Markdown | Opens with its preview, as most files with it are read and not written here. A setting opens the source first |
| Mermaid diagrams | `mermaid-rs-renderer` (MIT), which adds about 4 MB to the program. `merman` keeps closer to Mermaid, but adds 20 to 26 MB. Mermaid itself needs a browser |
| Pictures from the web in Markdown | Loaded after a click for one text, or always with a setting that is off at first. Orca loads them without asking. Text in a worktree is often written by an agent, and an address can carry away what it has read |
| HTML in Markdown | Prepared for the library that draws the text, instead of a web view or a renderer of our own. A web view would cost the memory this project is about, and run what is in the file |
| SVG files in Markdown | Drawn by a process of their own with limits for memory and time. Rules that judge a file before were tried first, and every review found another way around them. It takes about 0.1 seconds for each file |
| Which languages are checked | 14 tools for the languages that are common in projects with agents. The user installs them, as for Zed or Neovim. VSCode downloads them, which would run programs nobody has chosen |
| Notes with no agent, or none that can take text | The main button is "Collect", with "Start an agent…" beside it, and Send is off with the reason when agents exist but cannot take text now. A note can always be kept, while starting an agent needs its kind and folder chosen first |
| A note changed while on its way | The earlier text reaches the agent and the edited note stays, because sending removes only the version it took. A new agent holds the notes it takes by identity and version, so a like note collected meanwhile stays |
| A note that cannot be saved | It is not sent until the daemon has stored the look with it, and a failed save leaves it as a note with the reason |
| Notes with several agents | Send asks which agent each time and does not remember the last one. A remembered agent could be the wrong one to edit files on the next note |
| Choosing several lines with the keyboard | After the note shortcut, Shift+Up and Shift+Down extend the range while the field is empty. The field has no text selection to conflict with then, and the shortcut starts at the line the user stepped to |
| Enter while editing a collected note | Saves instead of sending. A collected note might be sent by accident while it is being polished |
| An editor opened on a saved note | It remembers the version it began with. Closing it unchanged writes nothing, and a changed text whose note was saved meanwhile becomes a separate note, so no edit is lost |
| An open note when its file changes | Its lines follow the one refresh between common first and last lines, as Orca remaps a draft, keeping the direction of a reversed selection while clamping ordered bounds; when no line is left, the file leaves the list, or its line is no longer shown, its text becomes a note. While a capped staged row is rechecked, its open note field, even empty, and the notes of its last verified answer stay visible, while new actions are held until a lookup succeeds; a review with a held note is not evicted and the body reload starts even while hidden or folded, and closing its tab, window, or the application, or leaving or replacing a conflict comparison, saves a still-held note marked unverified instead of blocking or losing it, and a held note whose file becomes empty or row disappears keeps that mark |
| A review note sent to an agent | Only when the agent's live folder resolves to the note's worktree by the same git-aware rule as a scan (including plain-folder projects and unregistered nested repositories as part of the surrounding workspace, while an unlisted worktree of a known project belongs to that worktree or none), its worktree folder identity is verifiable, it is the foreground process, may not be asking something at paste and Enter, and its input line holds no text; the folder is resolved before the lock and the same folder and process are rechecked under the lock that queues paste and Enter; a recorded harness whose process or start time cannot be verified is refused, the terminal writer rechecks the harness process and start time, recipient, live workspace ownership against the cached workspace list and folder identity without running git, and bracketed paste mode before each written chunk, checks cancellation and expiry again after the guard and before writing, drops expired or cancelled queued writes, keeps running after recoverable timeouts, and returns whether the complete paste was written; a partial bracketed paste reports its result and writes its missing closing marker before any later input, refusing direct keys meanwhile, a prompt outside a worktree check releases the user's permit while its paste waits for the writer, the paste is reserved in the input draft while in flight so user typing stays after it and a rejected paste rolls back, a partial paste or unknown writer result leaves the line unknown until the user clears the line with Enter, Ctrl-U or Ctrl-C (also in its kitty encoding, which clears the draft too) or restarts the terminal, while a clearing key sent during the paste keeps the line clear once the closing marker is written, a timeout before any byte keeps it clear, and the program must take bracketed paste. CLI review sends bind the agent's current workspace or refuse, and old payloads with the review flag or without a worktree are refused |
| Starting an unavailable agent | With notes, refused before a terminal starts when there are no notes, the launch folder is in no workspace, the harness is not installed in that folder, or it cannot report when it is ready (only harnesses with injected or installed hooks; OpenCode cannot on its home screen), and launched without the notes as an argument. The window asks for the terminal first and shows it as soon as it exists, then asks for the notes to be delivered there; the single `StartAgentWithNotes` request does both for callers that do not show a terminal first. After up to ten seconds a live harness of the requested kind in the expected worktree gets the notes through the guarded review path, retrying within that window while its workspace or live folder cannot be told yet; while the harness is alive but has not reported what it is doing, as at a first-run dialog, it waits until it reports or ends, and once it reports and another startup retry is needed the ten seconds start again. The window offers Cancel on notes on their way to a new agent, and taking them back, closing the window, quitting, or losing the connection stops a delivery before it types and clears its hold. Another worktree, another agent, or an unverifiable process look keeps the notes and the terminal; only a verified absence ends an idle terminal nobody typed in and keeps the notes, while a busy terminal or one with typed input stays; the final check and termination are serialized with input and unknown process membership is not treated as idle. A failure after the terminal started normally returns that session with the error, so the window keeps its terminal, keeps the notes and keeps any typed task for the next dialog instead of offering a duplicate launch; only a failure saying the daemon ended the idle terminal closes its tab and offers the start dialog again, and a terminal that ended at once is kept with its last output |
| Choosing an agent for a worktree | The picker checks which agents the login shell finds when it starts in that worktree's start folder, as the launch itself does |
| Shortcut for the outline | `cmd+shift+o`, on Linux `ctrl+shift+o`, as in Orca. It is used by no other command or editor key, and "Go to symbol in file…" is in the `Go` menu |
| Outline code and list | Nested data, search, and cursor lookup are pure in `kw-core::outline`; reading is in `kw-gui::outline` and the window state in `editor.rs`. It opens as the same search dialog as "Open file…" and there is no side panel for it |
| What the outline lists | Types, functions, methods, fields, and top-level variables and constants, without local variables (including function-valued local bindings), up to 500 declarations. Python tuple and chained assignments list every target. Fields fill the room left after other declarations first, and the number left out is shown |
| Reading an outline | In the background from the guarded grammars the colors use, so no grammar is linked twice. A newer edit cancels the reading and resets its parser, incremental edits revisit the tree, the C++ macro scan checks cancellation, and closing lets a helper join the worker instead of holding the window. After five seconds the window says it stopped. No size cutoff keeps out large files the editor opens. A fixed name row above the text uses no orange and keeps the text still |
| Finding a declaration again | By its exact name byte while unchanged, or after a change only when one declaration matches kind, surrounding names, and signature without body or initializer (literal contents kept, whitespace between tokens made one, C++ template constraints included); no match, several identical matches, or a changed signature says it is gone instead of jumping elsewhere, and a row click keeps the declaration identity the row drew. An open list keeps a chosen declaration across a refresh only when it was distinguishable before (counting omitted twins behind the row limit) and unique after, keeps waiting after a lost choice until the user chooses again, refuses stale choices while a reload is pending, and follows a reloaded file by its generation; Ruby qualified class and module names keep their full scope |

## Window

| Decision | What it is now, and why |
| --- | --- |
| Window toolkit | GPUI with `gpui-component`, as Zed uses it. It draws on the GPU in Rust, and a web view would cost the memory and speed this project is about |
| Look of the window | An instrument panel: warm graphite or paper white, one raised sheet for the content, three sizes of text, and one orange that only means "needs you" (after a review by the user). The layout follows Orca, so that its users find their way |
| Names of tabs and agent rows | The user's name wins, then the harness summary from the terminal title after the agent's process started, written at least 100 ms after that start, unless it starts with its activity mark, names one of the agent's folders, or repeats the last title that had the mark, and without its activity mark, then the task, program, folder, or kind; only the agent in front of the terminal when the title was written uses it, and a title that only names the agent, its state, a folder, a path, a shell prompt, or an agent launch command counts as no summary. Pi titles strip their brand and folder suffix, OpenCode's native header is stripped, and a title the shell wrote before the agent's process began is ignored and changes no status; folders outside every workspace reach up to their repository root when it has one. The title is what the harness itself says, so it names an idle agent better than a prompt preview; the front-group and time checks, and a folder match for early titles, keep a shell's title from naming the agent |
| New versions | Asked GitHub at a start when the last answer is a few hours old, and once a day while it runs, with a failed try retried after an hour and then less and less often; many starts in a row do not ask each time because an address shares 60 requests an hour. The user can ask by hand at any time, even with `new_versions` off or after dismissing a version, and is told when GitHub's limit of requests allows another try. The notice is in the status bar, on from the beginning, with a switch, and nothing is downloaded. |
| Size of the text of the window | In steps for the whole window, apart from that of terminals, because Ghostty already says how large letters in terminals are |
| Title bar views | Three views "Agents", "All changes", and "Merges", because all three are about the whole project; classes are a way to look at changes inside "All changes" and "Changes". The names give way to their signs in a window below 974 points with the current labels, keeping 638 points beside them as before |
| One worktree of all changes | A click on a worktree name shows only that worktree's changes, and a second click shows all again, because picking one of five by hiding the others took four clicks |
| Changes as classes first | "Show changes as a class diagram first" is shared by "All changes" and "Changes", so the switch in either tab counts for both; going to a member or file shows lines in that review without changing the setting |
| One kind of split | Splits of tab groups, as in VSCode and Zed. Orca has tab groups and, within a tab, panes that are split again, which are two ways to do the same |
| First questions | A welcome with the logo, then agent, look, and project. Orca also asks about GitHub and notifications, which need nothing from the user here |
| Sidebar spacing | Worktree rows grow from 26 or 40 to 30 or 44 and agent rows from 24 to 28, inside the whole clickable row. The room above each project and group grows from 10 to 16, above "No project" from 8 to 16, above "Archived" from 14 to 16, and below the name of each project from 3 to 4. Each project reads as one group with room around it, at the cost of a list about a sixth taller |
| Tour of the window | One card after the other beside the real buttons, once, after the first project. The window below takes no clicks until it ends, so that each part is still there when the card points at it |
| Notifications | All on, with a switch for each kind and none for all of them: both systems have that one for each app. Orca has one switch for permission and questions together, and none for work that failed. Not sent while the window is in front, as in Orca |
| Screen for the settings | One dialog with all parts below each other and one search, and the shortcuts are a part of it. Orca has a page with more than forty parts. A list that is short enough to scroll needs no pages |
| What counts as news after an absence | What needs the user or is finished: questions, agents that are done or failed, checks, conflicts, and pull requests. Checks that have passed count, too, because a result was waited for |
| The worktree on the screen after an absence | Its news stays in the line until the worktree is opened again, although it is on the screen. Otherwise the first key would take away what somebody with one worktree came back for |
| The card over the terminal | A line alone was easy to miss, so the card lies over the upper right of the terminal for a short time without taking keyboard or changing terminal size. It leaves by "Later" or by typing ten seconds or more after the return, and the first key that brings the user back never folds it. Put-off entries, saved put-off entries and walk progress are kept with the look of the window; another return in the same window starts a new card and keeps them |
| Putting the return off | "Later" clears what the window knows about the return so GitHub asks in its usual rests, while entries told on return, including unknown pull requests, stay for "To look at: N" and the list. N drops only as entries are looked at or their worktree goes, even when the daemon replaces or drops an event; new events are not added, and over checks, replaced completions, or answered requests are handled, including on a card restored or promoted from a saved list and as states arrive on a shown card or line without a walk, with a moved completion counted in the worktree it is in now and a still-waiting question kept even when its event left the list through a worktree opening. Opening an entry from that list moves the reminder to the walk line, and saved entries survive restart and another return |
| Answers about unknown pull requests | A GitHub answer about a saved unknown pull request is matched to a daemon state at least as new as the reply's revision, so an answer arriving before the daemon's news neither drops the entry nor hides the news, and news from the answer returns the card of a reopened window; a reply without a revision asks for a fresh state after the answer, and losing the daemon forgets awaited revisions because its counter starts again, with a loss processed before any later state |
| One after the other | Going through the entries keeps the list from the start, marks each entry as opened also out of order, and advances only on a click, the next shortcut, or the line. Opening a worktree still marks all its news as looked at, but the snapshot keeps its next entry in the walk. Nothing advances by itself, and an entry that was over when opened says so and can be left behind |
| Late news during a walk | News that arrives during a walk or after the return joins the walk and its list as the daemon tells it, so opening from the list or a later replacement cannot drop or hide it. Late entries are saved with the walk, so a replacement of a check or other subject the daemon replaces shows the earlier step as over; a newer agent or decision event replaces an unopened step in place. A new or restored walk keeps at most 1000 steps, and each late step drops the oldest handled non-skipped step and refuses to grow when only unhandled or skipped steps remain, so one left open does not grow without bound. |
| Later during a walk | Clicking "Later" during a walk keeps its outstanding entries and the late news it showed in the put-off list |
| Identities of entries | List rows and walk steps identify a result by its exact event, so two checks with the same subject stay separate, while a completion moved to another worktree stays the same step and resolves to the worktree it is in now. Each opened entry is recorded once |
| Saved walks and marking all as seen | A walk started with no return shown becomes the line and is saved like one, and a saved walk keeps its progress and joins events from while the window was closed. "Mark all as seen" covers entries shown during a walk. An entry whose agent is gone still asks git about its present worktree for changes to review, and is over and handled when there is no destination so closing the walk does not put it back |
| What a finished agent opens | Uncommitted changes first, then the whole branch when it has commits, then its terminal; a plain-folder project goes straight to the terminal, a finished agent without a worktree uses its registered terminal, and a finished step stays reviewable while its agent works on a next turn unless a newer live result replaced it. Git is asked fresh for the agent's current worktree without blocking the window; a failed question leaves the entry unopened, and an answer is ignored after the user moved on, lost presence, returned after idle, or the agent's worktree changed or cleared. The entry opens and becomes looked at only when a review or its registered terminal opens, once, without opening the whole worktree's news; a clean completion without a registered terminal is over |
| Failed base lookup | A digest still reports uncommitted and conflict counts when naming or looking up its base fails, marked as a failed base so a finished agent leaves the entry unopened while an uncommitted review can still open. Showing no sidebar numbers for a broken base would hide changes that are there |
| Where the count stands when the sidebar is hidden | On the sidebar button in the title bar, because the top of the sidebar is not on the screen then |
| Whether somebody is at the computer | Only what the window sees itself. The system could tell when the mouse was moved last in any application, but somebody who works elsewhere has not seen the window either |
| Sound of notifications | The one of the system, as in Orca at first, without a choice of others. A choice can follow when somebody misses it |
| Notifications the system does not show | One line above the terminals, once, with a way to the settings. Whoever refused them on purpose does not want to be asked again |
| Daemon of an earlier version | Goes on until the user restarts it from the window, after a list of what would end. Restarting an idle one without a word, as Orca does, would also end shells somebody still wants |
| Closed window | On macOS the application stays with its icon in the menu bar, and tells what happens. User decision, because the agents go on. On Linux closing the window ends it as before: GNOME shows such icons only with an extension, and an application nobody can see or end would be worse. An icon where the desktop has a place for one can follow |
| Icon in the menu bar | The logo, a mark, and one number, on from the beginning. A second number would make it wider than most icons, and the menu has them all |
| Closing a terminal | Asks first while its program runs, and an ended one stays until it is closed, so that its output can be read. One that is brought back starts anew, with the conversation of its agent, because a program that goes on unseen would surprise people |
| Tabs that were closed | One list for the whole window, in memory only. The shortcut on Linux is Ctrl+Alt+Shift+T, because Ctrl+Shift+T opens a terminal there |
| Files dropped into the explorer | Copied without a question, under another name where theirs is taken. Asking whether to replace would be one more way to lose work of an agent |
| Closing the dialog of a new worktree while it is made | Goes on: the worktree is made and its agent starts there with the prompt, and the dialog says so. Stopping halfway would leave a worktree nobody knows of |
| Look of terminals | One for the window, over the settings of Ghostty. Nothing is written into the files of Ghostty, because its own terminals would change, too |
| Cursor of terminals | Blinks when the program or the settings of the user want that, only in the terminal with the keyboard, and stays while somebody types |
| Clipboard | A program in a terminal may write the clipboard (OSC 52), as in Ghostty, but not read it. `clipboard-write = ask` counts as `deny` |
| Option key on macOS | `macos-option-as-alt = left` or `right` are not told apart, because the toolkit does not say which Option key it was. Both count as the left one |
| Shortcuts on Linux | Ctrl+Shift and Ctrl+Alt, because the terminal needs Ctrl alone |
| Shortcuts of the user | In `settings.toml` with the other choices, and not in a file of their own as in Orca. Keys that would take letters from whoever types are refused: a shortcut needs cmd, ctrl, or alt, except F keys in files, reviews, and the search, and the keys for editing stay with the fields. Orca only does the last for its chat |
| Pictures of owners | Fetched from github.com, as in Orca, which tells GitHub that this computer has a repository of that owner. There is no switch for it yet |
| Icons of harnesses | Shapes of the brands in the color of the text. That of Gemini is drawn by us after theirs, because Orca has only pixels for it |
| Icons of files | Those of Material Icon Theme (MIT), one for each language and tool, in the color of quiet text. Their own colors were too loud beside the rest of the window. Orca has one drawing for each kind of file, which says little about a list of sources |

## Computer use

| Decision | What it is now, and why |
| --- | --- |
| Computer use without private calls | Orca reaches windows in the background with private functions of macOS. We refuse the pointer there, and the agent asks the user for `--restore-window` |
| Permission for computer use | Given to `kw-computer` alone. macOS ties it to the signature, so an app that somebody builds themselves loses it with every update. Releases keep it, because they are signed with the same certificate |
| Who may ask the helper for computer use | Whoever starts it. It speaks only with its parent, through pipes, and has no socket. Orca checks the program at the other end, which on macOS keeps other programs of the user from borrowing the permission. That needs a stable signing identity, so it can come with the releases |
| Computer use for every agent | Any agent in a terminal can use it once the user has allowed the helper. There is no list of allowed applications, only of refused ones, as in Orca |

## Packages

| Decision | What it is now, and why |
| --- | --- |
| Identity of the app | `dev.killerwhale`. Notifications and permissions of the system are tied to it, so it should not change after the first release |
| Oldest systems | macOS 15, which is the oldest one Apple still repairs and GitHub has computers with; taking pictures of windows would work from 14 on. Linux with glibc 2.35 (Ubuntu 22.04, Debian 12) |
| Packages | A disk image for macOS and an archive for Linux, both for arm64 and x86_64. An app that updates itself can follow |
| Packages for apt, dnf, and zypper | From a repository of our own, so that they are there on the day of a release. Those of the systems themselves take packages only slowly, and build them without a network |
| Where that repository is | Its lists on our site, the packages with the release on GitHub. The lists go online in one step after the release, so nobody sees a half new one, and there is nothing else to run or pay for |
| Key of the repository | One key for packages and lists of both kinds, without an end, kept by the maintainer. A key that ends would stop updates for everybody who did not fetch the new one |
| AUR and Homebrew | A package that takes the finished archive, and a cask in a tap of our own. Building from source would need Zig and the source of Ghostty on every computer, and the list of Homebrew itself takes only projects that are known well enough. `--zap` leaves the worktrees, because work in them may be nowhere else |
| No AUR in 0.1.1 | Its registration was closed because of malicious packages, and we have no account, so a release leaves the AUR out until there is a key. Its code and tests stay. `README.md` does not name a package that somebody else could put there first, and neither does the window, which only links to the release |
| Korean documents | `README.md` and `CONTRIBUTING.md` are translated as `*.ko.md` next to them, and English stays the source. The pages in `docs/` stay English, because they are for those who work on the code and change with it, so a second copy would soon be wrong |
| License | MIT, in the name of "The killerwhale authors" |
| Where the site runs | A Worker of Cloudflare named `killerwhale` that only serves files. The domain is there already, and it needs no program of ours |
| When the site changes | With a release, and not with one to try such as `v0.2.0-rc.1`. It then describes the version that people download |
| Branches of versions | The work for a version is collected on `release/v<version>`, and gets to `develop` when it is finished, so that `develop` is always a whole version |
| Checks before a merge | GitHub does not insist on them: the maintainer waits for them, and the release runs all of them again. With a required check, a pull request on which it does not run could never be merged |

## Backup of the settings

| Decision | What it is now, and why |
| --- | --- |
| Another password | It counts from the next backup on, and older ones in the branch stay readable with the old one. Taking them away needs a forced push, which could lose the backup of another computer. The dialog says so |
| Message of the commit | Always "Back up the settings of killerwhale [skip ci]", from "killerwhale" and not from the user. Everybody who sees the repository can read it, and what changed is nobody else's business |
| Who made a backup and when | Inside of what is encrypted. The time of the commit can still be seen, because git needs one |
| Weak passwords | Refused below three of four points of `zxcvbn`, instead of asking for capitals and digits, which people satisfy with passwords that are easy to guess |
| Libraries for it | `aes-gcm` and `argon2` of RustCrypto, `zxcvbn`, `zeroize`, and the keychains with `security-framework` and `secret-service`. Encryption written by ourselves would be a risk without a benefit |
| Dates of backups | In UTC, because `kw` and the daemon do not know the time zone without another library |

## Languages

| Decision | What it is now, and why |
| --- | --- |
| Which languages | English and Korean. Orca has eleven. The others wait for somebody who reads them over; adding one is a file and an entry |
| Who reads the Korean texts over | Nobody has yet: an agent has written them |
| What is the key of a text | The English text itself. One sees in the program what is shown, and a text that is missing somewhere is still right |
| Reasons from the daemon, git, and GitHub | Stay English, because `kw` and agents get the same ones. A translation would need a number for each |
| Particles after names in Korean | Both forms in brackets, because the names are mostly English and nobody can tell how they are read. Texts about agents say "agent" behind the name and need none |

## Ideas from other tools

These are no decisions, but where some of the above comes from. The layout follows Orca. These came from other tools for working with agents, which were compared on 22 December 2026 from their documentation, without running them.

| Idea | From | Here |
| --- | --- | --- |
| Finished work that nobody has looked at is told apart from rest, and what is not known is said to be unknown | [herdr](https://herdr.dev/tui/docs/concepts/) | Status of agents |
| One key goes to the agent that needs the user, another one back | [cmux](https://github.com/manaflow-ai/cmux) | Shortcuts of the window |
| A removed worktree can be brought back, with its uncommitted work | [Zed](https://zed.dev/docs/ai/parallel-agents), Codex app | Archive |
| Ports of its own for each worktree | [Conductor](https://www.conductor.build/docs) | Ten for each |
| Worktrees that would conflict are known before they are merged | [Clash](https://github.com/clash-sh/clash), [Grove](https://github.com/NathanDrake2406/grove) | Conflicts before a merge, here also between changes that are not committed |
| The tool runs the tests again, and what it saw is out of date after the next change | [Loom](https://github.com/nickthelegend/loom/pull/227) | Checks, here with a trial of the new tests on the old code |
| Agents that stand still are reported | [Gas Town](https://github.com/gastownhall/gastown) | Workers of a run |
| Terminals look as in the user's Ghostty | cmux | Colors, fonts, and keys |
| Strong color only for what needs the user | A rule of our own, drawn from comparing all of them | One orange, and a shape for every state |

Not taken over so far: the changes since the last prompt (Conductor), one worktree shown in the main checkout for testing (Conductor), and one task given to several agents whose results are compared in a table (Cursor). Runs with several workers cover a part of the last one.
