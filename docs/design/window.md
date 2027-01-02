# Window

In short:

- The window is a client like any other. What is open in it is kept by the daemon.
- What the user has chosen is in `settings.toml`, shortcuts included.
- Tests draw into a picture and never open a window.

## Layout

- Each workspace has its own tabs, in groups that share the window as splits within splits. <!-- sync: crates/kw-core/src/layout.rs::Node -->
- A tab is shown once.
- Every terminal of the workspace has a tab, also one an agent or `kw` has started, which does not come to the front by itself.

## Kept by the daemon

- How the window looked is one document. <!-- sync: crates/kw-core/src/ui.rs::Ui -->
- The layout, the commit message, the notes, and the unsaved text of an archived workspace stay until the archive is discarded.
- A document nobody can read any more is replaced by an empty one, because the window has to open.
- A damaged layout is repaired.

## A client like any other

- The window has no data of its own. One thread follows the state of the daemon and keeps only the newest one, each terminal has a reader and a writer, and every request has a thread, so the window never waits. <!-- sync: crates/kw-gui/src/link.rs::Backend --> It starts the daemon once.
- When a return was put off, or going through its entries had started, what it told, how far the walk got, and saved put-off entries from an earlier return are kept with the look of the window, so they survive closing and opening it. <!-- sync: crates/kw-core/src/ui.rs::Ui -->
- When the daemon is stopped later, the window says so, keeps what it knew, and starts it only when the user wants that.

## One window

One window for each data folder, because two would undo what the other one has changed. <!-- sync: crates/kw-ipc/src/endpoint.rs::lock_window -->

## Ending

- A shell the user leaves with success closes its tab.
- Everything else stays with its last screen, to be restarted or closed, and so does a shell nobody has typed into in the window, because a script may still read it.
- Closing the tab of a shell that waits at its prompt with nothing in the background ends it at once.
- When something runs, or the system does not tell, the user is asked first. <!-- sync: crates/kw-app/src/sessions.rs::close_terminal -->
- `kw terminal close` does the same and wants `--force` instead.

## After the daemon has ended

- After the daemon has ended, by a crash, a stop, or a restart of the computer, tabs, folders, and the old output are still there.
- A shell, and an agent that has told its conversation, starts again below its old output as soon as its tab is shown. That is below the last line with anything in it and not below the old cursor: an agent takes the cells there for empty and would leave the old letters between its own. <!-- sync: crates/kw-term/src/screen.rs::used_rows -->
- An agent that has not told it would start anew, so it waits.
- When several agents ran side by side in a terminal, the one started last goes on. <!-- sync: crates/kw-core/src/agent.rs::cut_off_in --> It is tried once for each connection to a daemon; after that, and for every other command, there is a button.
- What had ended before the daemon was stopped, or was told to end, is not started again: a daemon that somebody stops looks once more before.
- A daemon that ends with the computer does not look again, because its agents end at the same moment. So these do go on. <!-- sync: crates/kw-app/src/engine.rs::LAST_LOOK=10 --> <!-- sync: crates/kw-gui/src/shell.rs::bring_back -->

## Settings and shortcuts

### Settings

What the user has chosen is in `~/.killerwhale/settings.toml`: the [language](languages.md), size of the text, look of terminals, how files and changes are shown, the first agent, what is done around agents, and which notifications are sent. <!-- sync: crates/kw-core/src/settings.rs::with_changes -->

- The daemon reads the file every few seconds and tells the window, so a change made with an editor counts at once.
- The window changes only the entries the user has changed there. Remarks and entries that nobody knows stay, also what stands above an entry that is taken out, and how lines end. A read-only file is left alone, and so is one that somebody saves meanwhile, except in the moment between the last look and the replacement. <!-- sync: crates/kw-core/src/settings.rs::edited -->
- An entry that cannot be read is named with its line, and the others count. Only the first 20 are named. <!-- sync: crates/kw-core/src/settings.rs::MOST_PROBLEMS=20 --> A file that is no TOML is never written, and the last settings go on. <!-- sync: crates/kw-app/src/settings.rs::change -->
- `[agents]` has `watch_conflicts` (`"off"`, `"show"`, `"tell"`), `go_on_after_limit`, `stay_awake` (`"off"`, `"agents"`, `"always"`), and `add_hooks`. <!-- sync: crates/kw-core/src/settings.rs::AgentCare -->
- `[window]` has `menu_bar`, for the icon in the menu bar of macOS, and `new_versions`, for the question to GitHub: at a start when the last answer is a few hours old, then once a day while it runs. <!-- sync: crates/kw-core/src/settings.rs::Presence -->
- `[notifications]` has `permission`, `question`, `done`, `failed`, and `decision`, all on at first. <!-- sync: crates/kw-core/src/settings.rs::Notices -->
- What an older version kept with the window is taken over once, when there is no file yet. <!-- sync: crates/kw-core/src/settings.rs::of_window --> What it kept in the database about agents is written into the file, and stays in the database until it was read and written. <!-- sync: crates/kw-app/src/settings.rs::take_over -->

### The screen

- "Settings…" has every setting in eight parts: look, terminals, agents, files and changes, notifications, network, [backup](backup.md), and keyboard shortcuts. It opens with Cmd+, (Ctrl+, on Linux), from the list of commands, and from the menu beside "Agent". <!-- sync: crates/kw-gui/src/settings.rs::Part -->
- It writes nothing but the entry that was changed, and shows a change made in the file as soon as the daemon has read it. A setting that is missing on the screen fails a test. <!-- sync: crates/kw-gui/src/settings.rs::LINES -->
- The search finds settings by their words and by their names in the file, commands by name, and shortcuts by keys. Parts without a hit are pale.
- Nothing is chosen when it opens, except by "Keyboard shortcuts…", which begins with the first of these. The arrows go up and down and change a value, and Enter switches or chooses. Whether agents go on after a limit is "Ask me" until the user has said it, and "No" comes before "Yes", because that spends usage. Tab goes down as well, also out of a field of the look. In the row of a command the arrows to the sides choose one of its shortcuts, one more, or the usual ones, and Backspace takes away those that wait for keys. <!-- sync: crates/kw-gui/src/shortcuts.rs::Piece --> "As in Ghostty", typed as a theme or a color, takes away the one that was chosen at once. <!-- sync: crates/kw-gui/src/look.rs::PLAIN --> Everything on the screen can be done so; the file has a command of its own, "Open the file with the settings".
- Entries that cannot be read are listed above it with their lines, with a button that opens the file. A file that is no TOML is told in the same place, and nothing can be changed until it is right again. <!-- sync: crates/kw-gui/src/settings.rs::settings_trouble -->

### Shortcuts

- Every command has a name, a place where its keys count, and usual keys for macOS and Linux, all in one table. <!-- sync: crates/kw-gui/src/commands.rs::COMMANDS -->
- The palette, the menus, and "Keyboard shortcuts" in the settings are made from it.
- Other keys are in `[keys]` of `settings.toml`: `split_right = "cmd+shift+r"`, a list for several, an empty list for none. A command with numbers, such as `tab_by_number`, is written with 1 and counts for 1 to 9. <!-- sync: crates/kw-core/src/keys.rs::effective -->
- "Go to the next thing that happened while you were away" has Cmd+Option+N on macOS and Ctrl+Alt+N elsewhere. It goes on to the next entry of what the return told, one at a time. <!-- sync: crates/kw-gui/src/commands.rs::COMMANDS -->
- The screen refuses keys another command has in the same place, and names it. <!-- sync: crates/kw-core/src/keys.rs::conflicts --> Keys in the file that conflict do not count, and the window says so. A command that came with a later version leaves its usual keys to whom the user has given them, including the shortcut for the next news. <!-- sync: crates/kw-gui/src/shortcuts.rs::LATE -->
- Keys that write or edit text, such as Cmd+Z or on macOS Option with a letter, cannot be chosen, except those that a command has from the beginning. <!-- sync: crates/kw-core/src/keys.rs::allowed -->
- Tab, the arrows, Enter, and Escape in dialogs are fixed, and the menu beside "Agent" in the title bar opens the palette and the settings, so nobody is locked in.

### Commands

- Everything that can be done has one entry with its name and keys, which the palette, the tooltips, and the menu bar of macOS share. <!-- sync: crates/kw-gui/src/commands.rs::COMMANDS -->
- The ones that switch something say whether it is on.

### Size of the text

- The text of the window has six sizes from 85 to 175 %, chosen in the dialog for the look or with Cmd and `=`, `-`, or `0` where no terminal has the keyboard. <!-- sync: crates/kw-core/src/settings.rs::text_size -->
- Rows, signs, buttons, and panels grow with it. In a window that is narrow for its text, a panel that lies over the content leaves some of it free, and the status bar has numbers without words. <!-- sync: crates/kw-gui/src/theme.rs::dp -->
- In a terminal the same keys change only the letters of terminals, which have a size of their own.

### First questions

- Who opens the window for the first time is welcomed with the logo and a sentence about what killerwhale is. <!-- sync: crates/kw-gui/src/welcome.rs::Welcome -->
- Who has no project yet is asked which agent they use most, how terminals look, and for the first project. Below the agents they read that hooks are added to them, and can leave them off: [agents.md](agents.md#hooks-in-the-window). <!-- sync: crates/kw-gui/src/welcome.rs::welcome_new_user -->
- After the first project they are asked whether its tests run whenever an agent is done: [conflicts.md](conflicts.md#consent). A folder without git is not asked about.
- Every answer counts at once, and who closes the window in between is asked the rest the next time.
- New worktrees and the first project then start with that agent, or with a terminal. <!-- sync: crates/kw-core/src/ui.rs::StartsWith -->
- "Set up killerwhale" in the list of commands asks again.

### Tour

- When the first project has its first terminal, a card points at the parts of the window one after the other, and says what each does: the projects, the button for an agent, the menu beside it, the views, the button of the panel, what happened while away, those of the tabs, and the limits. The rest of the window is darker meanwhile. <!-- sync: crates/kw-gui/src/tour.rs::Stop -->
- Enter and the arrows go on and back, and Escape ends it. A part that is not in the window, such as a closed sidebar, is left out. Without git, the views card says that All changes and Merges are about changes and need a git repository, and nothing is said about worktrees and commits. A sidebar that lies over the content closes when the next part comes. <!-- sync: crates/kw-gui/src/tour.rs::tour_key -->
- It comes once, to whoever has no project yet when they open the window or has taken the last one away. A dialog that is open comes first, and so does a command that is chosen in it. "Show me around" in the list of commands brings it back. <!-- sync: crates/kw-gui/src/tour.rs::show_around_new_user -->

## Around the tabs

### Title bar

- What stands on its right has three forms, because it does three things: a button that starts an agent, with a menu for a terminal, a split, or a worktree, and for the palette and the shortcuts; three in one frame for the views that open in a tab, agents, [all changes](overlay.md), and merges, which keep a usual width across fonts and are only signs in a narrow window below 974 points with the current labels, keeping 638 points beside them; and the sign of a panel that hides the one on the right, or shows what it had last. <!-- sync: crates/kw-gui/src/title_bar.rs::maker -->
- The top is for the whole project. The class diagram is not a view of its own there: its command and the switch inside "Changes" and "All changes" open it, so nothing at the top is marked as chosen by that switch. The command opens the diagram even when the settings cannot be read, and reopening "All changes" drops worktrees that have disappeared before they can be chosen. <!-- sync: crates/kw-gui/src/title_bar.rs::views -->
- Opening a file from the changes panel shows its lines in that review without changing the saved class-first choice, so the next review starts with the setting. A class member beyond the capped change list adds its own compared section by path and keeps it across later lists; only a visible review with pinned files polls its paths, polls coalesce behind one request that waits longer after slow answers, immutable commit and incoming scopes do not poll, and an unchanged poll wakes only the visible reviews of that worktree rather than redrawing the changes panel. A local Files or Classes choice in All changes made while settings cannot be read stays through unrelated style changes until the saved class choice itself changes. Every worktree of an open conflict comparison is watched in a stable order, and only visible sides while Merge order is in view follow working-tree updates and unchanged-poll pinned refreshes, while ordinary review tabs follow updates and report look failures too, including unexpected working-tree answers, and a failed capped base-side lookup retries on its own unchanged poll; hidden sides issue no list requests, catching up with the latest known tree and its failure, asking for an already old list when its first tree arrives, and applying rename aliases when they become visible again; a comparison only controls the project whose Merge order is in front and takes focus again when Merge order returns to the front.
- What it had last is kept with the look of the window, as in Orca. <!-- sync: crates/kw-core/src/ui.rs::flip_side -->
- Files, search, and changes are chosen in the panel itself, or with their keys.

### Sidebar

- Projects, their worktrees, and the agents in our terminals, each with the icon of its harness beside its state. <!-- sync: crates/kw-gui/src/assets.rs::icon_of -->
- The icons have the color of the text, because a color of a brand could be taken for a signal.
- Worktree and agent rows are taller than their content, so they have room while the whole row stays clickable, and rows inside one project sit closer together than one project and the next: <!-- sync: crates/kw-gui/src/sidebar.rs::ROW_GAP --> the room above a project or group is larger than the added room inside it, so each project reads as one group. <!-- sync: crates/kw-gui/src/sidebar.rs::ABOVE_PROJECT --> That room belongs to the name below it, so a click there folds or unfolds the project or group.
- A right click renames a session, on its row or on its tab; the name the user gives counts before what the agent or the program tells.
- An unnamed agent row and the tab of a living agent show the summary the harness put in the terminal title after its process started, written at least 100 ms after that start unless it starts with the agent's own activity mark, names one of the agent's folders, or repeats the last title that had the mark, and without its activity mark, and only for the agent in front of the terminal when the title was written; a marked title of the agent's own kind that arrives while the agent is known and in front owns its name even when its timestamp is older than the process start, as does one for an agent with an unknown start time; a title that only names the agent, its state, a folder, a path, a shell prompt, or an agent launch command keeps the fallback of task, then kind. Codex state segments are dropped from the name; each folder reaches up to the agent's assigned workspace root or, outside every workspace, its repository root when it has one, looked up in the background and forgotten when folders leave or a missing root ages, and a path counts as outside a workspace by the daemon's assigned workspace rather than a prefix comparison, so a terminal folder written through a link or in other letters reaches up to the outermost folder with the name of the workspace root, which is a guess and can take in a folder too many when one further out has that name, too; a title the shell wrote changes no status, except that once an agent is known in front and past its start window its title changes its status. Among agents in front, the tab prefers the title owner and then the newest. A plain terminal tab shows its title as written, then its program or folder; a tab whose agent has ended removes the mark. <!-- sync: crates/kw-core/src/agent/title.rs::summary -->
- Agents in terminals of other applications are not shown in the window; `kw agent list` and the checks before a removal know them. One that works outside of all projects is shown where its terminal belongs, and below all projects when that belongs to none.
- A worktree whose folder was deleted is not shown unless a terminal, unsaved text, or notes are left in it; collected notes count like unsaved text so an external removal keeps it until the notes are gone.
- The notes of a worktree, their identities and versions, and whether one is on its way to an agent or a new agent live in one place of the window, so two reviews of the same worktree or a new agent do not send the same note twice. Sending waits until the daemon has saved the note, and a note edited while it is on its way keeps the edit after the earlier text reaches the agent. A draft still open in an ordinary review or either side of a conflict comparison becomes a note before the window closes or the application quits, and without a live daemon the application asks first; a note held with text while its capped staged row is verified again is not evicted while other reviews open and keeps its workspace layout while it holds text; closing its review tab, window, or the application, or leaving or replacing a conflict comparison, saves it as a note marked "Not checked" on the note card instead of blocking or losing it; a draft on a staged file that gains an unstaged section waits for the new body and follows its line, loading it even while the review is hidden or folded. Starting an agent from a note uses that note's worktree, even when a conflict comparison shows another one selected, and its picker lists the agents the login shell finds in that worktree's start folder. Its terminal tab is shown as soon as the daemon has created it, while the notes are still being delivered; those notes offer Cancel until delivery finishes, and closing the window, quitting, or losing the daemon connection takes back notes that have not been typed yet. When the agent started but the notes could not be delivered, the terminal stays and the notes and any typed task stay instead of offering a second launch; only a failure that says the daemon ended an idle terminal closes its tab and offers the start dialog again. Review notes go only to an agent whose own folder is in that worktree; an agent outside every workspace that is shown under its terminal's worktree is not offered for notes.
- The daemon still knows it, because its disk may only be gone for a while, and it comes back with its folder. <!-- sync: crates/kw-gui/src/store.rs::is_shown -->
- Names that do not fit are cut in the middle, because names of branches differ at the end, and the whole name is in the tooltip.
- An agent whose turn is over while work in the background goes on has its own mark and says that it is waiting for background work in its tooltip and in the agents diagram. It stays that way while silent, and becomes unknown after four hours without a report. <!-- sync: crates/kw-core/src/agent/status.rs::LONG_SILENCE -->
- An agent that waits for a permission or an answer says for what in its tooltip, and its row has an orange ground. One that is done and was not looked at is bold.
- When the user put off what they were told on return, "To look at: N" stands at the top of the sidebar, counting only what was told on return and is still not looked at. While the sidebar is hidden, the same count stands on its button in the title bar. <!-- sync: crates/kw-gui/src/sidebar.rs::news_top -->
- The sidebar has the ground of the panel on the right, and its names the color of the text there. On the darker ground of the frame, and with most names dimmed, it looked paler than everything beside it.
- The thin line below the name of an agent is its last half hour: grey is work, orange is waiting, and the tooltip says so.

### What came of a worktree

- What came of a worktree stands below its name: lines, commits to push and to pull, files that are not committed, conflicts, and its pull request with the state of the checks. <!-- sync: crates/kw-gui/src/outcomes.rs::Outcomes --> git is asked for one worktree after the other, first for those where an agent has started or stopped working or a commit has changed.
- GitHub is asked for one pull request at a time, about the selected worktree every minute, the others every two minutes or, when nothing is expected to change, every 15, and not at all while the window is in the background.
- After a failure the pauses grow up to 15 minutes.
- A worktree that git cannot read rests in the same way and does not keep the others from being read.
- When a question about a pull request fails, the answer from before stays in the list, and the reason is told with it. A worktree whose own answer arrived for the current return is not said to be not asked yet because another question failed; an answer from before does not stand in for it. <!-- sync: crates/kw-gui/src/outcomes.rs::trouble_with -->
- A question under way is waited for, whatever is selected meanwhile, so that none is asked twice.

### Groups

- A group is a name such as "Work", made with a right click in the sidebar.
- Projects are dragged onto it, or put there with their menu or `kw project group <project> <name>`. "Add project" in the menu of a group adds one there right away, and moves one that is there already. The group opens once that has worked.
- The daemon keeps the name with the project. <!-- sync: crates/kw-core/src/project.rs::group_name -->
- Projects without a group stand anywhere between the groups. <!-- sync: crates/kw-core/src/order.rs::Place --> They are dropped above the name of a group, onto each other, or below everything.
- The order is the one the user has dragged them into. It belongs to the look of the window, as do groups that are empty. <!-- sync: crates/kw-core/src/order.rs::follow_projects -->
  - What is new comes last, and the list scrolls to a project that was just added.
  - A project that leaves its group stands right below it.
  - In a look that was stored before 0.1.1, projects without a group come first, as they did then.
  - A daemon before 0.1.1 does not keep places between groups. Until it is restarted, each start of the window begins as with such a look, and a project that is added to a group is seen outside of it for a moment.
- Folders of other applications are dropped on a group, which takes them, or anywhere else in the sidebar. The dialog takes several as well. They are added one after the other; one that fails does not keep back the others, and the window says which ones failed and why. <!-- sync: crates/kw-gui/src/shell.rs::add_folders -->
- The keys for the next workspace follow the order on the screen and leave out what is closed.

### Pictures of owners

- The daemon reads from the remotes of a repository who owns it, without passwords that an address may contain; a fork with the name of its `upstream` counts as that one. <!-- sync: crates/kw-core/src/forge.rs::Forge -->
- For repositories on github.com the window asks `https://github.com/<owner>.png` with `curl`, without being asked to, and keeps the picture for a week in `avatars` in the data folder. <!-- sync: crates/kw-gui/src/faces.rs::from_github -->
- Everybody else has the first letter of the owner or project, and a plain folder has the sign of a folder.

### Status bar

- On the left how many agents wait, are done, or work. A click on a number goes from one of them to the next.
- In a narrow window the sidebar lies over the content when it is opened.
- "Version X is out" when there is a newer one. A click opens its page, and the cross next to it is for not hearing of that version again.
- On the right the usage limits, and whether the computer stays awake.

### Usage limits

- The status bar has those of the agents that work in the selected project, in any of its worktrees. When none does, it has the one that ended last there, and otherwise the one that starts in new worktrees. <!-- sync: crates/kw-gui/src/store.rs::kinds_here -->
- Of each agent it shows the fullest limit for all models, and one for a single model only from 90% on. <!-- sync: crates/kw-core/src/limits.rs::URGENT=90 --> From there on it is red, with the time until it is empty again.
- An agent that does not tell its limits has a dash. In a narrow window only the numbers are left, and agents at the end are left out when there is no room for all of them. Those with a limit from 90% on come first, the fullest before the others.
- A click opens a panel above the bar with all limits of all agents, those of the project first: the plan, how much is used, and when each limit is empty again, such as `2d 1h`, in whole hours. <!-- sync: crates/kw-core/src/limits.rs::left --> It also says why a limit is not known, and has the button that asks again.
- "Usage limits of the agents" in the list of commands opens it, too. Escape, a click elsewhere, a dialog, and going to another place close it. <!-- sync: crates/kw-gui/src/usage.rs::usage -->

### Agents tab

- Trees of who works for whom in the project, with subagents below who started them.
- A dashed line means that nobody has told who did. <!-- sync: crates/kw-gui/src/graph.rs::place -->
- The trees and the diagram of classes are moved and magnified in the same way. <!-- sync: crates/kw-gui/src/ground.rs::Ground -->
  - A picture that is larger than its place is pulled by the ground between its boxes, scrolled in both directions, or moved with the bars at its edges.
  - Holding Control and dragging magnifies, on boxes as well: up or to the right makes it larger, and what was below the mouse stays there. The wheel with Control or Cmd, and two fingers on a trackpad, do the same.
  - The magnifiers below the picture go from 25% to 200% in steps, and a click on the number between them goes back to 100%.
  - The size of the trees is forgotten when the window is closed, and that of a diagram when its tab is.

### Questions of a run

- Questions of a run that only the user can answer are counted in the status bar and answered in a dialog.
- Nothing is chosen at first, so Enter alone never answers. <!-- sync: crates/kw-gui/src/questions.rs::Question -->

### Notifications

- Notifications of the system tell about agents in our terminals that ask, failed, or are done, and about questions of a run, but only while the window is in the background or closed, and what waits has lasted two seconds; a done notice is withheld while background doubt remains. <!-- sync: crates/kw-gui/src/news.rs::SETTLES -->
- They come with the sound of the system, also when the application is in front without its window. macOS plays its own; on Linux we name one, and the desktop decides whether it plays it. <!-- sync: crates/kw-gui/src/notifier.rs::install -->
- There is no choice of sounds. Whoever wants none turns it off for killerwhale in the settings of the system.
- A worker that is done is no news, because its coordinator hears of it. They name the agent and the workspace and never contain a prompt or output, and on macOS they go away when nothing waits there any more; on Linux we cannot take one back, and the desktop puts it away in its own time. macOS shows them only for an app in a bundle.
- The connection to the daemon tells them and not the window, so nothing is told twice when the window comes back. A click opens the window again when it is closed. <!-- sync: crates/kw-gui/src/news.rs::tell_news -->
- An agent that waits for a permission and for an answer at once is told once for each, also when only one of the two kinds is on. The sidebar shows the permission. <!-- sync: crates/kw-core/src/agent/status.rs::needs -->
- A kind that is being turned off counts as off when the file has it. Until then what happens is held back, and it is told when the file cannot be written. <!-- sync: crates/kw-gui/src/news.rs::tell_held -->
- Each kind can be turned off in the settings: permission, a question of an agent, done, failed, and a decision that a run needs. What is off is not sent, what was sent of it is taken back on macOS, and the sidebar and the status bar still show it. Turned on again, it counts for what happens once that is saved, and not for what waited for its two seconds. While one is being turned off nothing of that kind is sent, until it is known whether that was saved. <!-- sync: crates/kw-gui/src/news.rs::drop_unwanted_news --> <!-- sync: crates/kw-core/src/settings.rs::NoticeKind -->
- A click can also start the application. It is kept for up to half a minute, until the daemon has told what runs and how the window looked last, and then leads to the agent. <!-- sync: crates/kw-gui/src/household.rs::LONGEST_CLICK -->
- macOS asks the user with the first notification whether it may show any. What comes before the answer is shown after it, if it still waits. Whoever puts the question away and allows them in the settings later sees them a few seconds after that. <!-- sync: crates/kw-gui/src/notifier.rs::Permit -->
- When the system shows none, a line above the terminals says so once, with a button to its settings on macOS. The system is asked without bringing up its own question, at the start and each time the window comes to the front, so the line goes away by itself. Whoever has not been asked yet, or where the system does not tell, sees nothing. <!-- sync: crates/kw-gui/src/notices.rs::Permission -->
- "Leave it" is remembered until notifications are allowed again. <!-- sync: crates/kw-gui/src/notices.rs::lacks_notices -->

### After an absence

A card over the terminal, then a line above the terminals or a count in the sidebar, tells what has happened while the user was away: [While you were away](absence.md). New results join a saved walk as the daemon reports them, a pull request answer that brings news while a reopened put-off list is shown returns the card with both, and a put-off entry whose worktree leaves the daemon's list is dropped. A completion whose agent now belongs to the worktree of its registered terminal is shown and opened there, and the same reconciliation runs when a closed window returns. A saved walk continues when the window first comes to the front after loading, every later absence starts a new card, and once a walk is finished new agent or decision events in the worktree on screen are left to typing there. Before the daemon is told that a worktree was seen, a walk that still has handled, unopened, or skipped steps there is saved with retries after a failed save, late news of that worktree waits for that save, an opened, restored, or reconnected handled step the daemon still lists is told again and retried until accepted, a closed return with nothing left stays idle until unseen news gives it a card, while an unheard open pull keeps it waiting without an empty card, and a told entry on a shown card or line without a walk is dropped once it is answered or replaced. When GitHub answers about an unknown pull request step, the step is done and saved with the look; on a put-off unknown pull request the answer becomes the news it brought or drops the unknown entry when a daemon state at least as new as the reply arrives, even if the reply comes first; a reply without a revision asks for a fresh state after the answer, losing the daemon forgets revisions it was waiting for, a loss is processed before any state after it, and answers from the lost connection are ignored. <!-- sync: crates/kw-gui/src/store.rs::receive -->

### New versions

- The window asks GitHub for the releases of killerwhale, through all of its pages. At a start, a few hours since the last answer are enough; while it runs, it asks once a day. <!-- sync: crates/kw-core/src/release.rs::Versions --> The question says nothing about the user, and nothing is downloaded.
- Versions that are not for everybody are only told to who runs such a one. <!-- sync: crates/kw-core/src/release.rs::newest -->
- Without an answer nothing is shown. While it runs, it is tried again after an hour, then after twice as long each time, up to a day. A start soon after a failed try waits until a few hours after that try. <!-- sync: crates/kw-gui/src/versions.rs::follow_versions -->
- When GitHub reaches its limit of requests, it says when it can be tried again, and nobody asks before then, for at most an hour, so a clock that was wrong does not hold it back for longer. <!-- sync: crates/kw-gui/src/versions.rs::rate_limit_until --> The deadline is also kept in `release-limit` in the data folder, so a daemon of an older version that forgets the new fields does not lose it.
- The command "Look for a new version now", and "Check for a new version" beside the switch in the settings as its own row, ask whenever the user wants, also with `new_versions = false` and for a version dismissed before. They always tell the newest version, that this one is the newest, that GitHub did not answer, or when the limit of requests allows another try. A request already underway answers them, too, a check within a minute reuses a successful last answer, and a newer automatic answer or the end of a limit takes the old result away. A check asked before the stored look arrives waits for it. <!-- sync: crates/kw-gui/src/versions.rs::check_versions_now -->
- Where a package manager has put killerwhale here, the notice names it, and its command when the pointer is on it. <!-- sync: crates/kw-gui/src/versions.rs::source --> The AUR is not named as long as our package is not there. <!-- sync: crates/kw-gui/src/versions.rs::IN_THE_AUR -->
- `new_versions = false`, or the command "Tell about new versions of killerwhale", turns the question off by itself.
- Nobody is asked automatically while the settings cannot be read, while something in them does not count, which could be this switch, or while the daemon is of another version: one before 0.1.1 does not know the switch. A check asked by hand still asks GitHub, but needs the stored look to know a limit; while it is not loaded, it waits for it and then says that the daemon does not answer when it cannot load. <!-- sync: crates/kw-gui/src/versions.rs::may_ask -->

### A daemon of another version

- The daemon goes on after an update, because it has the terminals. When its version is not that of the window, or it cannot tell, a line above the terminals says so. <!-- sync: crates/kw-gui/src/versions.rs::other_daemon -->
- "Later" hides the line until killerwhale starts again.
- A daemon that is newer than the window is not offered a restart, which would change nothing. The line says to open killerwhale again. A `kw` that an update has replaced meanwhile is not used for a restart either, for the same reason. <!-- sync: crates/kw-gui/src/link.rs::restart_daemon -->
- "Restart it…" opens a dialog that names what runs in the terminals, at most eight of them. <!-- sync: crates/kw-gui/src/versions.rs::MOST_NAMED=8 --> When the daemon does not answer, it says that nobody can tell. Enter alone does not restart it.
- When a terminal or an agent begins or ends while the dialog is open, the choice is taken back, and the user has to choose again. <!-- sync: crates/kw-gui/src/versions.rs::follow_ends -->
- Only a daemon in which the dialog has shown something running, or could not tell, is made to end it. Otherwise the daemon looks itself, and refuses when something has begun meanwhile. <!-- sync: crates/kw-gui/src/versions.rs::renew_daemon -->
- What comes back afterwards is in [After the daemon has ended](#after-the-daemon-has-ended).

### Menu bar of macOS

An icon at the right of the menu bar tells about the agents without the window. <!-- sync: crates/kw-gui/src/glance.rs::Glance -->

- It is the logo in the color of the menu bar, followed by one mark of the window and how many there are: who needs the user, else who works, else who failed, else who is done. With none of them it is only the logo. <!-- sync: crates/kw-gui/src/menu_bar.rs::show -->
- Its menu lists the agents below the numbers of the status bar, which are counted at the same place in the code. Choosing one brings the window to it. At most ten of a kind are listed. <!-- sync: crates/kw-gui/src/glance.rs::MOST_ROWS=10 -->
- While there is an icon, closing the window does not end the application. The icon, the Dock, and a notification bring the window back where it was. "Quit killerwhale" ends the application, and the agents still go on in the daemon. <!-- sync: crates/kw-gui/src/household.rs::run_errand -->
- `menu_bar = false`, or the command "Show the agents in the menu bar of macOS", takes it away. Then closing the window ends the application, as on Linux, and so does taking the icon away while the window is closed. <!-- sync: crates/kw-gui/src/household.rs::stays -->
- There is no icon before the daemon has told once what the user has chosen. One from before 0.1.1 does not know the setting, so the icon stays then. The command says that the daemon has to be restarted, and for the entry in the file that daemon only says that it does not know it. <!-- sync: crates/kw-gui/src/store.rs::send_settings -->
- Text the daemon has not taken yet stays in the application when the window closes. Only "Quit killerwhale" asks whether it may be lost, and opens the window for that. The end of the session, or "Quit" in the Dock, does not wait for an answer: the daemon gets one more chance to take it. <!-- sync: crates/kw-gui/src/store.rs::would_lose -->
- It is drawn only when something in it has changed, and never comes to the front by itself.

## Dialogs

### The keyboard

- Dialogs have the keyboard for themselves.
- Shortcuts of the window do nothing meanwhile, and nothing that happens behind them takes the keyboard away.
- An answer that arrives after its dialog was closed never touches the next one; a failure is then told above the terminals.
- A finished agent's late answer does not open a tab or a dialog after the user has moved to another worktree, tab, or dialog, marked all as seen, or typed a key since asking. Daemon-driven changes to terminals in the current workspace do not count as moving on. <!-- sync: crates/kw-gui/src/dialogs.rs::show -->
- In those that can appear while the user types, Enter does nothing before they have chosen the button with Tab, which works half a second after the dialog has appeared.
- Arrows choose nothing there, because programs in terminals use them. <!-- sync: crates/kw-gui/src/dialogs.rs::needs_choice -->

### Forms

- A new worktree gets its name, base, agent, and first prompt in one dialog, and the base is chosen from the branches there are. <!-- sync: crates/kw-gui/src/forms.rs::NewTree -->
- Prompts can have several lines: Enter starts, Shift+Enter begins a line.
- A pull request begins with a title and a text made from the commits, or with the template of the project. <!-- sync: crates/kw-core/src/pull_request.rs::draft -->
- What was written into a form that is closed is there again when it is opened the next time for the same project or worktree. <!-- sync: crates/kw-gui/src/forms.rs::Kept -->
- Who closes the one of a new worktree while it is made stays where they are, and the agent starts there all the same.
- The outline of a file opens as the same search dialog as "Open file…", one declaration per row with its nesting and kind, and Enter or a click goes there; a click goes to the declaration that row showed even if the list refreshed before the click. The arrows move the choice, Escape closes it, and the keyboard returns to the file. It says when the language has no outline, the file has no declarations, nothing matches, or the reading took too long or cannot be done, and a pending reading over an old empty list says it is looking rather than that there are none; the list follows edits and a reloaded file, including one that changed from a read-only non-UTF-8 file, keeps a uniquely chosen declaration across a refresh and a temporary timeout, waits for a new choice when that declaration vanished, lost its uniqueness, or became indistinguishable from another (including a twin left out by the row limit), keeps waiting after a lost choice even when a later edit adds a match, and refuses a stale row when a reload or edit makes its source uniqueness unknown, clears a list whose file left the text view or was renamed to a language without an outline, follows a renamed file while open, closes on Enter when a timeout leaves no list, and says so and returns the keyboard to the file when a chosen declaration is gone.

## Look

### Icons

- Icons of buttons are one set of lines with the same weight, drawn for this window. <!-- sync: crates/kw-gui/src/tool.rs::tool -->
- Before the name of a file stands the icon of its language or tool, wherever files are listed: in the panel, in tabs, reviews, quick open, and conflicts. Only the name decides. <!-- sync: crates/kw-gui/src/file_icons.rs::file_icon -->
- These pictures are from Material Icon Theme, but all in the color of quiet text, and fainter for what git ignores. Color is kept for what calls the user. A few that differed only in color look the same now, such as Markdown and MDX, or C and Objective-C.
- Within a line of text, such as the one below a worktree, signs stay letters. Those of the harnesses are the shapes of their brands.

### Motion

- The mark of a working agent breathes, about once in three seconds, and besides the cursor nothing else moves by itself. <!-- sync: crates/kw-gui/src/motion.rs::breath --> It is drawn ten times a second, only while an agent works and the window is in front.
- When the system asks for less motion, which is looked up each time the window comes to the front, it stands still: on macOS "Reduce motion", on Linux `enable-animations` of GNOME.

### Errors of the libraries that draw

- Errors of the libraries that draw go to the standard error of `killerwhale`.
- A window that stays black would tell nothing otherwise.

## Working on the window

### Tests

- Tests draw into a picture without a screen, so they never open a window.
- With `KW_GUI_SHOTS=<folder>` they leave the pictures there, and with `KW_GUI_DARK=1` also those of the dark theme. [Other languages](languages.md#longer-texts) have variables, too.
- Tests that count requests fail then, because new colors make the window ask again.

### Trying it out

- `cargo run -p kw-gui --example hidden` opens a real window that is never shown and takes no focus.
- `cargo run --release -p kw-gui --example measure` measures time and memory against a real daemon in a temporary home, without a screen; build `kw` with `--release` before.

## Measurements

`measure 40` on an Apple computer with 15 cores that had other work to do, 2026-12-24. The window draws without a screen, so what the graphics driver needs for a real one comes on top.

| What | Result |
| --- | --- |
| Daemon started and window ready | 63 to 105 ms |
| Memory after the start | Window 79 MiB, of which about 60 MiB were given back during the rounds below (by whom was not looked into); daemon 5 MiB |
| 64 MiB of output into a terminal that is shown | 0.6 to 0.8 s, and 2.8 s once while other programs were busy. The window did not answer for 4 ms at most |
| 20 terminals with full history | Window 34 MiB, daemon 171 MiB, which is less than 9 MiB for each |
| The same opened and closed 40 times | Memory after closing stays level after the first ten rounds: window 27 MiB, daemon 36 MiB |
| Longest time the window did not answer while showing terminals with full history | 7 ms, and below 2 ms in half of the turns |
| One quiet terminal, with 670 programs on the computer | The daemon uses 0.6 % of one core. It starts no other program for that, except `ps` once a minute for programs of other users |
