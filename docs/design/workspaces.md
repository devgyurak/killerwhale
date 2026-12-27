# Workspaces

In short:

- A workspace is a git worktree or a plain folder. The innermost one that contains a folder owns it, however deep the folder is.
- Nothing is removed before uncommitted work, ignored files, and running programs were looked for. What cannot be checked blocks the removal.
- Removing archives by default, so a worktree can be brought back.

## Ownership

- `kw_core::project::owner` is the only rule that maps a folder to a workspace: the innermost registered workspace whose canonical path contains it.
- A worktree whose folder was deleted counts only when nothing else contains the folder.
- A folder whose spelling has changed only in letter case since the last look is matched by asking the system. <!-- sync: crates/kw-app/src/engine.rs::owner_in -->
- See [subfolder recognition](../orca-parity.md#subfolder-recognition).

## Creating

git makes a worktree while nothing is locked, because a checkout hook may start a terminal in it or ask `kw` something. Its place is reserved until then. <!-- sync: crates/kw-app/src/workspaces.rs::Reserved -->

Everything else goes on while git makes a worktree, also one for a worker of a run: the hook of the user that git runs in it can take minutes. <!-- sync: crates/kw-app/src/engine.rs::make_worktree -->

## One owner

A folder that is a worktree of a known repository belongs to that repository, also when it was added as a folder project before or after. It keeps its id then, and with it its terminals, tabs, and unsaved text.

## Freshness

- Agents create worktrees themselves.
- When git says that a folder belongs to a worktree of a known project that is not listed, the project is read again before the folder gets an owner. The same happens when the folder of a deleted worktree was made again as an ordinary part of the repository around it, also when the worktree belonged to another project.
- A worktree that has the place of one that was moved is told apart by its folder, so it does not get the id of the other.
- While a window is open, the daemon also reads the few files of each repository that name its worktrees and their branches every two seconds, without running git, and lists the worktrees again when one of them has changed. <!-- sync: crates/kw-git/src/stamp.rs::stamp -->
- When those files change while the worktrees are listed, they are listed again, three times in all at the most: a worktree could have been moved meanwhile, and what took its place would get its id. <!-- sync: crates/kw-app/src/workspaces.rs::LOOKS -->
- "Refresh" in the menu of a project does that at once.

## Removal

Facts are gathered right before removing, and when something could not be checked, removal is refused and no confirmation helps.

### What counts as running

- A terminal counts in the workspace it was started in and in every one its programs are in.
- What a program prints about its folder does not count, because any program can print that.
- Programs outside our terminals count, too, except `kw` with one of its commands, `git` that the daemon asks (also when it is a script), what the window has started, and shells that wait at their prompt.
- The window ends its language servers in the folder before it asks for the removal. <!-- sync: crates/kw-core/src/session.rs::is_helper -->
- A shell runs loops and `source` itself, so only its terminal tells: at the prompt it takes single keys. One that does not edit lines, such as `dash`, always counts. <!-- sync: crates/kw-app/src/ports.rs::TerminalUse -->

### Programs of other users

- The folder of a program of another user (`sudo`) is secret.
- In one of our terminals it may be anywhere, so that terminal counts in every workspace and removing any of them needs a confirmation. It is not ended with a workspace that nothing else of it is in, because it probably does something unrelated.
- Outside our terminals the folder of the nearest readable parent counts. One without such a parent is not seen: nearly every service of the system is like that, and nothing could be removed if all of them counted.

### What is ended, and what never

- Confirming the loss of running programs ends the terminals of the workspace first, and those with a program in its folder. One that comes after that is not ended and stops the removal, and a terminal cannot remove the worktree it is in.
- Programs outside our terminals are never ended: while one still runs there, removal is refused, names its process id, and cannot be confirmed.

### Whether it is still the right folder

A folder that no longer holds the worktree it was registered as, such as another repository created in its place, is refused as well. That is checked before the move and again at the new place.

### The last look

- Before anything is deleted the worktree is moved aside, and programs are looked for there once more, because one may have started since the first look. It is also compared with what the user confirmed, down to size and times of every changed, untracked, and kept ignored file, so a file saved meanwhile stops the removal.
- A program that has a file open can still save into it after that look; what it changed then stays on disk and is reported, and an archive brings it back. <!-- sync: crates/kw-git/src/ignored.rs::Seen -->
- With submodules the comparison comes just before the move, because git cannot read them elsewhere.

### The branch

After a permanent removal the branch is deleted, too, if the default branch has all of it and nothing uses it.

### A folder that is gone

- A folder that is not there (deleted, or on a disk that is not mounted) needs a confirmation of its own. Then only the entry in git goes: when the folder is back by then, nothing in it is touched. git keeps the repositories of its submodules with that entry, so their loss is confirmed on its own.
- A folder that another repository, or a link to another worktree, has taken over by now counts as not there, although git goes on listing it. <!-- sync: crates/kw-core/src/removal.rs::Blocker -->

## Moved worktrees

- A workspace is the folder and not its path.
- After `git worktree move` it keeps its id, and with it its terminals, layout, and ports; ended terminals start again in the new place, also when their shell went to its folder through a link.
- Terminals that run take the folder their shell is in along, also when something new was made in the old place.
- A worktree whose folder is gone is still meant by its old path, and by every path below it.
- A removal says where the user saw the worktree, and nothing is removed when it is somewhere else by now: they may mean what took its place. <!-- sync: crates/kw-core/src/project.rs::reconcile -->
- A folder is recognized by its number and the time it was made.
- Where a file system does not tell that time, a moved worktree is a new workspace.

## Bare repositories

All their checkouts are linked worktrees, so each of them can be archived and restored, the last one too. <!-- sync: crates/kw-app/src/workspaces.rs::project_of -->

## Starting git

- git 2.34, the one of Ubuntu 22.04, is enough. Before 2.36 its list of worktrees is read by lines, as in Orca, and trying out merges needs 2.38. <!-- sync: crates/kw-git/src/lib.rs::listed -->
- On macOS `/usr/bin/git` only looks for the git of the developer tools, which takes longer than most questions to it.
- What only reads starts that git directly, and everything that may run a hook goes through the command the user has.
- A git that comes earlier in the `PATH` is always used as it is. <!-- sync: crates/kw-git/src/program.rs::behind_go_between -->

## Paths of worktrees

- Paths of worktrees are compared as the file system spells them, because git lists a macOS folder such as `café` or one in Hangul in the other Unicode form.
- A folder that is gone cannot be asked for its spelling, so on macOS its name counts in any Unicode form, and in any letter case when its volume makes no difference between them, with `ß` and `ss` as the same name like on the volume.
- The same comparison tells whether another worktree or project is inside of a folder that is to be removed: another project may still know it by an older spelling.
- What the volume said while the folder was there counts, because its disk may be gone, too. <!-- sync: crates/kw-git/src/lib.rs::listed_as -->

## Archive

- The default way to remove.
- `kw-git` stores the index and the working tree as two commits under `refs/killerwhale/archive/<id>` without touching the user's index, then moves the worktree aside, compares it with the snapshot once more, and deletes it.

### What stays on disk

- Ignored files such as `.env` stay on disk in that folder, `.<name>.archived-<hash>` next to the original place. So do files git may not bring back as they were, because a filter, an encoding, or a line end rule changes their bytes, or because they are closed to others (`converted.rs`).
- New content of a file that others cannot open never gets into git, whose objects everybody can read who can read the repository; in a worktree that is itself closed to others that is every new content, while folders above it do not count; restoring puts them in the place of what git checked out.

### When the kept folder is missing or changed

- If somebody has deleted that folder, the rest is restored and the user is told.
- One that somebody else made at that place is told apart by its inode and time of creation, <!-- sync: crates/kw-core/src/archive.rs::Folder --> and a copy of the right one, as from a backup, by a file in it: discarding the archive leaves it alone, and restoring asks to move it away.

### Sparse checkouts

A sparse checkout comes back with its patterns, <!-- sync: crates/kw-core/src/archive.rs::Sparse --> and changed files outside of them are part of the archive. One that was staged there and also on disk comes back staged only; `git show :<file>` prints it.

### When the archive is dropped

- The archive is dropped only after everything in it was found in the restored worktree.
- Ignored folders that can be rebuilt are deleted and reported, <!-- sync: crates/kw-git/src/ignored.rs::REBUILDABLE --> unless somebody cloned a repository into them, bare ones included. They need the tag of a cache in them, which Cargo and Python tools write.
- Files that cannot be deleted are reported.
- A failed removal keeps the archive unless the worktree is back in its place.
- When a crash cut the removal off before git forgot the worktree, restoring moves the whole worktree back.

### Restoring

- Restoring recreates both without running the checkout hook, which could write over them, and can be repeated if it was interrupted. Until everything is in place only the user can open the folder, because git writes private files with the usual permissions first.
- A note in the common git folder says that a restore has begun.
- An interrupted restore goes on only with that note, and as long as every file there comes from the commit or the snapshot.
- A file that already exists again with other content gets the kept one next to it as `name.archived`.

### What cannot be archived

Nested repositories that are not ignored, submodules, hidden changes, and operations in progress cannot be stored, so they block archiving.
