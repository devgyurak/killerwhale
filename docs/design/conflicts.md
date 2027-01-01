# Conflicts, checks, and going back

In short:

- Worktrees are merged with each other out of sight, with what is not committed, so conflicts are known before the merge.
- The daemon runs the tests itself and calls the result out of date once a file changes.
- The files before and after each turn of an agent are kept, so a turn can be taken back.

## Conflicts before a merge

Which worktrees of a project would not go together, also with what nobody has committed yet. <!-- sync: crates/kw-app/src/radar.rs::Radar -->

- `kw conflicts`, a line below the worktree in the sidebar, and the tab "Merge order" show it.
- `kw conflicts` is about the worktree it runs in, and also says how many there are elsewhere in the project; `--all` shows them.

### Trying a merge out

- Every worktree is taken as it is now: its last commit and, on top of it, one with all its files that git does not ignore. Then `git merge-tree` merges each two of them, and each with the base.
- The index is a copy, and all new objects go into a folder below ours, `bench/`, that is gone after the look, and at the latest when the daemon starts the next time. <!-- sync: crates/kw-git/src/rehearsal.rs::Bench --> So nothing in the repository changes. git-lfs is told to keep its files there, too, and the filter of git-annex is left out, because both store what they are given. <!-- sync: crates/kw-git/src/rehearsal.rs::ALOOF -->
- Other filters run as for `git status`.
- Merges run in an empty folder with the attributes of the commits, so a program that the user has set to merge lock files finds only the versions of that file; one that needs more fails, and that counts as a conflict. It needs git 2.38, and 2.41 for these attributes.

### What does not count

- A worktree without work of its own, new files above 5 MiB, repositories inside, and what git ignores. <!-- sync: crates/kw-git/src/rehearsal.rs::LARGEST_NEW -->
- Of changed files above 32 MiB only the size and the time are taken, which is enough to see that two have changed the same one. One that was only touched counts as changed, too, because reading it each time would take too long. <!-- sync: crates/kw-git/src/rehearsal.rs::LARGEST_CHANGED -->
- A worktree that could not be looked at, or whose folder is gone, never counts as one without conflicts. The sidebar, the tab, and `kw conflicts --all` name it with the reason; for one worktree `kw conflicts` counts those elsewhere.
- When one merge cannot be tried, only its two worktrees are unknown.

### When it looks

- Whoever asks gets an answer about the worktrees there are now: git is asked for them again when somebody has made or removed one. <!-- sync: crates/kw-app/src/engine/conflicts.rs::field -->
- A thread of its own looks at projects in which an agent runs, and at all while a client follows the daemon, one after the other and each at most every 15 seconds.
- After a look it rests 20 times as long as that took. <!-- sync: crates/kw-app/src/pace.rs::REST=20 -->
- Two worktrees that have not changed are not merged again.

### Telling agents

- An agent that works gets one line, in which the worktree is named and the files are only counted: names of files come from others and could look like words of the user.
- An agent waiting for background work, or finished with background doubt, counts as working for checks, conflicts, the window's solve button and the merge order until that doubt is cleared, but conflict lines are not typed to it because they would begin a new turn; it hears of them once it works again. A failed turn that may still have background work, including hook-reported subagents that may be working in that worktree from any parent agent, also asks before going back; living subagents count too, including a foreground subagent after Escape until the next report ends it. Going back asks first with every forceable reason together, and can be forced, because the background work may still use the files.
- It is typed only into an empty input line of an agent that keeps prompts for later: Claude Code, Codex, Gemini, OpenCode, and Pi. <!-- sync: crates/kw-core/src/agent/catalog.rs::keeps_prompts -->
- A conflict is told when two looks have seen it with at least three seconds between, and again only when more files conflict and ten minutes have passed. <!-- sync: crates/kw-core/src/radar.rs::Tidings -->
- An agent that rests is not woken up for it.
- Conflicts with the base are only shown.
- `kw conflicts --watch off|show|tell`, the tab "Merge order", and `watch_conflicts` in `[agents]` of `settings.toml` choose whether worktrees are only marked, or not even compared by themselves. <!-- sync: crates/kw-core/src/radar.rs::RadarMode -->

### Merge order

- `kw merge-order` puts the worktrees in the order with the least to solve: first those that are committed, at rest, and have passed the check of the project if it has one, of these the one that conflicts with the fewest others, then the smaller one. A worktree is not at rest while nobody can tell what an agent in it does.
- Every merge is tried out on top of the ones before it. One that conflicts goes behind those that do not, and is tried again after them. <!-- sync: crates/kw-core/src/radar.rs::order --> It is a proposal.
- Nothing is merged.

### Looking at a conflict

- A click on a file in the tab "Merge order" shows what each side has changed in it, next to each other, uncommitted work included. <!-- sync: crates/kw-gui/src/clash.rs::Clash -->
- When the other side is the base, it shows what the base has got since the worktree left it.
- Which files there are is as it was at the click, with rename sources and destinations from both sides included, including in the class diagram and for member jumps, and a clicked file or class member waits for its rename alias to arrive before it is selected, unless the user chooses something newer first by stepping, scrolling, or switching between lines and classes; a capped list asks for the comparison's fixed paths by path before choosing that target and collecting aliases; switching between lines and classes with the Classes shortcut after opening the comparison changes every side together, and every worktree of the comparison is watched and its pinned files refresh only while Merge order is shown. When the two conflict in other files by now, or not any more, the comparison says so. Leaving or replacing the comparison saves the notes of its reviews, marking one still held for a capped staged row that is checked again as "Not checked".

### Letting an agent solve it

- The button starts an agent in the worktree that comes later in the order, with a task the user can read and change first: the files, the worktrees they conflict with, and that nothing may be changed there. <!-- sync: crates/kw-core/src/radar.rs::task -->
- There is no button while an agent works in that worktree, or while nobody can tell whether one does. This is looked at again when the task is sent. <!-- sync: crates/kw-gui/src/clash.rs::hindrance -->
- Names of files, folders, and branches stand in quotes and on one line, because others have chosen them. At most ten files are named. <!-- sync: crates/kw-core/src/radar.rs::MOST_NAMED=10 -->
- A task that was not sent does not take the place of a prompt the user has begun there.

## Checks

The daemon runs the tests of a worktree itself, so that nobody has to believe an agent that says they pass. `kw check`, a line below the worktree in the sidebar, and the tab "Merge order" show what came of it.

### Consent

- A check runs code of the repository in the account of the user. So nothing is run before the user has set a command for the project, with `kw check set` or in the window, and an agent in one of our terminals cannot set it. <!-- sync: crates/kw-app/src/engine/checks.rs::check_user -->
- The window asks once for each project that is added in it whether the tests run whenever an agent is done, in the first questions or in a line above the terminals. "Not now" sets nothing and is not asked again. Projects that were there before, that came from `kw`, or that have a command are not asked about. <!-- sync: crates/kw-gui/src/checks.rs::tests_question -->
- The field for the command has a suggestion when the files at the top of the project tell exactly one: the target `test` of a makefile, or else the usual command of the one tool that is used there. Nothing is run to find out, and what the user has typed stays. <!-- sync: crates/kw-core/src/toolchain.rs::test_command -->
- Agents may start the check that is set. This keeps agents from doing it by themselves and is no wall, because their programs can do all that the user can.

### Running

- One line for the login shell, at the top of the worktree, in a terminal called "Check" that each worktree has once. One that the user has renamed is kept when the command changes. <!-- sync: crates/kw-app/src/engine/checks.rs::start_check -->
- One check runs at a time, the others wait, and one that takes longer than its limit (30 minutes, unless set otherwise) is stopped. <!-- sync: crates/kw-core/src/evidence.rs::USUAL_MINUTES=30 --> One that somebody stops counts as cut off and not as failed or passed, whatever code it ends with. <!-- sync: crates/kw-core/src/evidence.rs::Ending -->

### The card

- It has the command, the end, the time it took, and the content of the worktree: the tree of all files that git does not ignore, taken as for conflicts. <!-- sync: crates/kw-core/src/evidence.rs::Evidence --> It is out of date as soon as these files are others, also when they changed while the check ran.
- A commit of the same files changes nothing.
- While a client follows the daemon, cards are compared with the files one after the other, with the same rests as looks for conflicts; `kw check show` compares at once.
- When the files cannot be read, the card says that this is not known.
- What git ignores, new files above 5 MiB, and everything outside of the worktree is not seen.

### By itself

- With `--auto` a worktree is checked when an agent has finished in it, none is at work there, and the files are not the ones checked last.
- An end from before the start of the daemon does not count, nor does that of an agent which is itself a part of the check.

### Swap check

- New tests should fail without the change they are for.
- With `--swap` the code from where the branch began is put into a repository of its own in a temporary folder.
- The command has to pass there with the old tests first. Then the changed tests are put in, and it has to fail.
- At last the rest of the change follows, and it has to pass again: otherwise something else is missing in the copy, such as a new file above 5 MiB, and nothing is claimed. <!-- sync: crates/kw-core/src/evidence.rs::judged -->
- `--setup` prepares that folder before the first and the last run, for example with `npm ci`, because it has only files of git, and no submodules.
- Tests are told by their names and folders, as test runners do, and the card names the first three files it took for tests. <!-- sync: crates/kw-core/src/evidence.rs::is_test -->
- Tests within a file with code, as in Rust, cannot be exchanged without the code.
- A test that does not even compile with the old code counts as one that fails.

## Going back

The daemon keeps the files of a worktree before and after each turn of an agent. `kw rewind` lists these checkpoints, and `kw rewind <number>` or "Go back to earlier files" in the window makes the files as they were in one.

### What goes back

- Only files. Those that were not there then are deleted, also ones the user has made since. The preview, the answer of `kw rewind`, and the dialog count and name them apart from the ones that are restored, and first. <!-- sync: crates/kw-core/src/checkpoint.rs::Effect -->
- `HEAD`, the branch, what is staged, and the conversation of the agent stay as they are, and a file that git ignores is never touched. <!-- sync: crates/kw-app/src/ports.rs::Checkpoints -->
- When something that git ignores is where a file has to come back, or on the way to it, nothing is done.

### Nothing is lost

- The files as they are at that moment become a checkpoint first, so going back can be undone and deleted files come back. <!-- sync: crates/kw-app/src/rewinds.rs::go_back --> It is refused while an agent works in the worktree or a check runs there, when files change in the meantime, and to agents in our terminals.
- When nobody can tell what an agent there does, the user has to say it once more (`--force`).

### When it looks

- The daemon looks every 300 ms whether a turn has begun or ended.
- An agent that writes a file sooner than that has it in the checkpoint "before". <!-- sync: crates/kw-core/src/checkpoint.rs::Glance --> When a turn ends and another begins between two looks, a "before" checkpoint is kept for the new turn.
- Files that are the same as in the last checkpoint make no new one.
- An agent whose turns nobody reports gets none.

### Where

- In `checkpoints/` of the data folder, outside of the repository: git shows no new refs, and its clean-up is not held up.
- What is committed or staged is not copied, so a checkpoint can become useless when git has cleaned that up; this is noticed before a file is touched. <!-- sync: crates/kw-git/src/checkpoint.rs::Aside -->
- 50 to 75 checkpoints are kept for each worktree, in batches of 25 that go together, and all go with the worktree. <!-- sync: crates/kw-core/src/checkpoint.rs::BATCH=25 -->
- `kw rewind --keep off` keeps none and deletes those there are.

### Left out

- New files above 5 MiB and changed ones above 32 MiB stay as they are, and are named when somebody goes back. So is a folder that has the name of such a file by now. <!-- sync: crates/kw-core/src/checkpoint.rs::Saved -->
- With more than 256 MiB of new files nothing is kept.
- The list of checkpoints says why the last turn is missing.
- Other repositories inside of the worktree and submodules stay as they are, too. Nothing is done when a file would have to go into a folder that has become one.
- A file that is closed to others comes back closed; when more than 200 are, all do. <!-- sync: crates/kw-core/src/checkpoint.rs::MOST_CLOSED=200 -->
- Sparse checkouts have no checkpoints.
- Files of git-lfs and git-annex are kept as they are on the disk, and nothing is put into the stores of these programs.
