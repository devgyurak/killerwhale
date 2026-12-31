# All changes

In short:

- One view shows what every worktree of a project has changed, file by file or class by class, with the names of the worktrees.
- The changes are laid over each other, not merged, so it stays visible who has changed what.
- Only worktrees whose files have changed are read again, and one that cannot be read hides none of the others.

## Where it is

- "All changes" in the title bar, as the title of its tab, and in the list of commands opens the tab. <!-- sync: crates/kw-gui/src/overlay.rs::Overlay --> It shows the project of the selected worktree.
- The "Class diagram of the changes" command and its keys stay; they open the diagram of the selected worktree in its review, also when the settings cannot be read, without saving the preference then.
- `kw changes --all` and `kw classes --all` tell the same in the terminal, for the project of the current folder.

## What counts

- The changes of each worktree since it left the default branch, with what is not committed. What the default branch has got since then is nobody's change here. <!-- sync: crates/kw/src/overlay.rs::default_branch -->
- The default branch is the one that conflicts are looked for with: [Conflicts](conflicts.md).
- That is the one of the server when there is one. Commits of the local default branch that are not pushed count as changes of each worktree that was made from it.
- The main worktree counts like the others, because an agent can work there, too.
- A worktree without changes is not shown. One that cannot be read is named with the reason, and the lists say so when they are older than the last try.

## Files

- Those that conflict come first, then those that several have changed, then the others, ranked by the distinct listed worktrees even when a capped peer makes a single-owner row unknown. <!-- sync: crates/kw-core/src/overlay.rs::lay_files -->
- A file that one worktree has renamed is the same file as under its old name in the others, and also the same as one that got this name in another worktree.
- A file of several worktrees says whether they conflict, from [merges that were tried out](conflicts.md), in a stable order of worktrees. It says "not known" when nobody has tried, or when not all of the conflicts are named.
- The switch at the left of the tab is "Files | Classes", in the same place and with the same look as "Lines | Classes" in the review of the selected worktree. Both follow "Show changes as a class diagram first" in the settings, so switching either changes that setting and both tabs; when the settings cannot be read the switch changes this tab locally and says why the setting was not written, so a later review still opens the saved choice, and clicking the local switch again after the settings are repaired saves it; a change to the saved class choice overrides that local mode, while a wrap or whitespace change does not. Going to a member or file shows its lines in that review without changing the setting, so the diagram in "All changes" stays until its switch is used, and a file list that arrives later does not switch the display mode back.
- Showing one worktree alone groups its own files without the names of hidden worktrees, while their conflicts and conflict notes still include them, and each row keeps the conflict status of its own name and changes, counting only conflicts and unknown comparisons with the shown worktree for the file it names, including a hidden rename's new path when it came from the same old name and a conflict the daemon named even when a hidden capped file list omits that row, and each hidden worktree appears at most once on a row. The project-wide list and conflict lookup are kept until changes or findings arrive, so choosing a worktree rebuilds only its rows and compares each visible file directly with its matching hidden shares. Removing the worktree that is shown alone rebuilds the view at once, also when the tab was hidden.
- The tab looks for conflicts itself, once for each state of the changes, when several have changed the same file or a capped list leaves files out while another worktree has changes, because omitted files may still overlap; a capped worktree alongside only clean worktrees does not. A conflict the daemon names is shown on its row in both the full and isolated views even when the other capped list omits that file, an unnamed conflict matters when the other worktree touches the row or its list is capped, a truncated conflict between two capped worktrees also makes the rows of a third one unknown in the full view, but not when that third one is shown alone, because the conflict is not one of its own, a complete named conflict whose file a capped list omits also leaves the rows of the other worktree of that conflict unknown, because an omitted rename source cannot be ruled out, while the listed rows of the capped one stay as they are, because the file of the conflict is not among them, and an unverified capped worktree other than a row's sole owner, an unverified sole owner beside a capped peer, or a conflict whose files are not all named, can make the row unknown in both views, while a verified trial merge with no truncated conflict shows fits when another capped worktree might own the row and alone only when none can, and a blind conflict check names every changed worktree that a capped list might have hidden. In the full view conflict pairs are looked up by worktree and by file name, so a row only checks clashes involving one of its worktrees and names a clash in its file list through the index; the isolated view scans the project's clashes for its adjacent hidden shares. A worktree that got another name while the tab was hidden has it in the diagram when the tab returns. An isolated worktree keeps its chip even while its changes cannot be loaded, so showing all worktrees again stays one click away, and the chip reports zero files. What was found about a worktree does not count any more when its changes are other ones. When one could not be read for that, the tab says why and looks again, less and less often. <!-- sync: crates/kw-core/src/radar.rs::forget --> A failed comparison does not take away the one worktree that is shown alone, and while one is shown alone the conflict look and its notes still include the hidden worktrees.
- It does not take over what the watch of the daemon has found, because that may be from before the last change.
- 300 files are shown at first, and more when asked. <!-- sync: crates/kw-gui/src/overlay.rs::MOST_SHOWN=300 -->

## Classes

- A class of several worktrees is one box. It is known by the file and the package or module that it was in before the change, also when one of them has moved it. New ones are the same when they are in the same file. When the worktrees began at different commits, the name decides, unless one of them has another class of that name where the other one has this. So two classes with one name in different files are two. <!-- sync: crates/kw-core/src/overlay.rs::lay_classes -->
- The names of the worktrees stand below the class and beside each member that they have changed. Two that changed a member in different ways have a line each, also when only what it does is different.
- Classes next to a change are drawn as in the [diagram of one worktree](classes.md), without a name, when the Classes switch is chosen.
- When there are too many classes, those that only one worktree has changed are left out before those of several. The number is told.

## Choosing and going there

- A click on the name of a worktree above shows only that worktree's changes in one step; hidden worktrees are struck through. A click on the same name again shows all of them, and a click on another name shows only that one.
- Worktrees are told apart by name and never by color: green and red are for new and gone, and orange is for an agent that waits.
- A click on a file, a member, or a name beside it selects that worktree and opens the lines there. <!-- sync: crates/kw-gui/src/overlay.rs::OpenChange --> A note at a line goes to the agent of that worktree.
- When several have made the same change, a click on the member opens the first of them, and a click on a name opens that one.

## Reading

- One worktree is read after the other, and each is shown as soon as it is there.
- Classes are only read while they are shown, and again only for a worktree whose changes are other ones than before.
- Nobody looks while the tab is hidden. The rest between two looks grows with how long one takes, and it is longer while the window is in the background.
- `kw` reads everything anew each time.

## What is not there

- The structure as it would be after a merge.
- Changes that break each other although git sees no conflict.
