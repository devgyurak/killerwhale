# Architecture

killerwhale is a daemon that owns terminals and data, and clients that talk to it: the `kw` command and the GUI (planned). Closing a client never ends an agent. The daemon is the only writer of stored data.

## Layers

Inner layers do not know outer ones. Each crate declares its layer with `[package.metadata.killerwhale] layer`, and `scripts/agentic/lint_crates.py` checks the dependency direction.

| Layer | Contains | May depend on |
| --- | --- | --- |
| `core` | Rules, state transitions, format parsing. No I/O or runtime crates | core |
| `app` | Flows, ports (traits) | core, app |
| `adapter` | git, PTY, Ghostty, storage, agent CLI connections. Adapters may not depend on each other | core, app |
| `bin` | CLI, daemon, assembly | all |

## Crates

| Crate | Layer | Responsibility |
| --- | --- | --- |
| `kw-core` | core | Which workspace a folder belongs to, names, removal rules, git output parsing, session records |
| `kw-app` | app | `Workspaces` and `Sessions` services, the `Engine` that answers requests, the request and reply types, and the ports the adapters implement |
| `kw-git` | adapter | Runs the user's `git`: worktrees, inspection before removal, snapshots |
| `kw-store` | adapter | JSON documents in SQLite, written in one transaction per change |
| `kw-host` | adapter | File system, running processes, saved screens, clock, random ids |
| `kw-term` | adapter | A program on a pseudo-terminal, with its screen kept by libghostty |
| `kw-ipc` | adapter | Unix socket between the daemon and its clients: server, client, framing, and where the socket is |
| `kw` | bin | The `kw` command and the daemon in one program |

## Daemon

- **One per data folder.** The folder is `KILLERWHALE_HOME`, or `~/.killerwhale`. A file lock decides which daemon owns it, and only its holder replaces the socket. The kernel releases the lock however the daemon ends.
- **Start.** Clients start it when it is not running. It leaves the session of whoever started it, runs in `/` with a clean environment, and writes errors to `daemon.log`. It never writes terminal output or prompts there.
- **End.** `kw daemon stop` is refused while terminals run, unless forced. A forced stop or a signal saves every screen and ends every program first.
- **Crash.** Screens that changed are saved every 30 seconds. After a crash, sessions that were running are marked `Interrupted` and can be restarted in their last folder, with the old output above. <!-- sync: crates/kw-core/src/session.rs::SessionState -->
- **Connections.** Each starts with a greeting that carries the protocol version, <!-- sync: crates/kw-app/src/api.rs::PROTOCOL=1 --> so a client of another version is told what to do. The greeting and the request to end never change, so every version of `kw` can end every daemon. After that it carries requests one at a time, or one stream: a terminal, or the state after every change.
- **Access.** The folder is `0700` and the socket `0600`. On Linux the user of the peer is checked too. A path too long for a socket moves it to `/tmp/killerwhale-<uid>/`.
- **Reads never wait for git.** Changes to workspaces happen one at a time; readers see the state as of the last one.

A terminal gets `KILLERWHALE_SESSION`, `KILLERWHALE_CLI`, `KILLERWHALE_HOME`, and inside a workspace `KILLERWHALE_WORKSPACE`, `KILLERWHALE_WORKSPACE_PATH`, and `KILLERWHALE_PORT`.

## Workspaces

- **Ownership.** `kw_core::project::owner` is the only rule that maps a folder to a workspace: the innermost registered workspace whose canonical path contains it. A worktree whose folder was deleted counts only when nothing else contains the folder. A folder whose spelling has changed only in letter case since the last look is matched by asking the system. <!-- sync: crates/kw-app/src/engine.rs::owner_in --> See [subfolder recognition](orca-parity.md#subfolder-recognition).
- **Creating.** git makes a worktree while nothing is locked, because a checkout hook may start a terminal in it or ask `kw` something. Its place is reserved until then. <!-- sync: crates/kw-app/src/workspaces.rs::Reserved -->
- **One owner.** A folder that is a worktree of a known repository belongs to that repository, also when it was added as a folder project before or after.
- **Freshness.** Agents create worktrees themselves. When git says that a folder belongs to a worktree of a known project that is not listed, the project is read again before the folder gets an owner. The same happens when the folder of a deleted worktree was made again as an ordinary part of the repository around it, also when the worktree belonged to another project. A worktree that has the place of one that was moved is told apart by its folder, so it does not get the id of the other.
- **Removal.** Facts are gathered right before removing, and when something could not be checked, removal is refused and no confirmation helps. A terminal counts in the workspace it was started in and in every one its programs are in. What a program prints about its folder does not count, because any program can print that. Programs outside our terminals count, too, except `kw` with one of its commands and shells that wait at their prompt. A shell runs loops and `source` itself, so only its terminal tells: at the prompt it takes single keys. One that does not edit lines, such as `dash`, always counts. <!-- sync: crates/kw-app/src/ports.rs::TerminalUse --> The folder of a program of another user (`sudo`) is secret. In one of our terminals it may be anywhere, so that terminal counts in every workspace and removing any of them needs a confirmation. It is not ended with a workspace that nothing else of it is in, because it probably does something unrelated. Outside our terminals the folder of the nearest readable parent counts. One without such a parent is not seen: nearly every service of the system is like that, and nothing could be removed if all of them counted. Confirming the loss of running programs ends the terminals of the workspace first, and those with a program in its folder. One that comes after that is not ended and stops the removal, and a terminal cannot remove the worktree it is in. Programs outside our terminals are never ended: while one still runs there, removal is refused, names its process id, and cannot be confirmed. A folder that no longer holds the worktree it was registered as, such as another repository created in its place, is refused as well. That is checked before the move and again at the new place. Before anything is deleted the worktree is moved aside, and programs are looked for there once more, because one may have started since the first look. It is also compared with what the user confirmed, down to size and times of every changed, untracked, and kept ignored file, so a file saved meanwhile stops the removal. A program that has a file open can still save into it after that look; what it changed then stays on disk and is reported, and an archive brings it back. <!-- sync: crates/kw-git/src/ignored.rs::Seen --> With submodules the comparison comes just before the move, because git cannot read them elsewhere. After a permanent removal the branch is deleted, too, if the default branch has all of it and nothing uses it. A folder that is not there (deleted, or on a disk that is not mounted) needs a confirmation of its own. Then only the entry in git goes: when the folder is back by then, nothing in it is touched. git keeps the repositories of its submodules with that entry, so their loss is confirmed on its own. A folder that another repository, or a link to another worktree, has taken over by now counts as not there, although git goes on listing it. <!-- sync: crates/kw-core/src/removal.rs::Blocker -->
- **Moved worktrees.** A workspace is the folder and not its path. After `git worktree move` it keeps its id, and with it its terminals, layout, and ports; ended terminals start again in the new place, also when their shell went to its folder through a link. Terminals that run take the folder their shell is in along, also when something new was made in the old place. A worktree whose folder is gone is still meant by its old path, and by every path below it. A removal says where the user saw the worktree, and nothing is removed when it is somewhere else by now: they may mean what took its place. <!-- sync: crates/kw-core/src/project.rs::reconcile --> A folder is recognized by its number and the time it was made. Where a file system does not tell that time, a moved worktree is a new workspace.
- **Bare repositories.** All their checkouts are linked worktrees, so each of them can be archived and restored, the last one too. <!-- sync: crates/kw-app/src/workspaces.rs::project_of -->
- **Paths of worktrees** are compared as the file system spells them, because git lists a macOS folder such as `café` or one in Hangul in the other Unicode form. A folder that is gone cannot be asked for its spelling, so on macOS its name counts in any Unicode form, and in any letter case when its volume makes no difference between them, with `ß` and `ss` as the same name like on the volume. The same comparison tells whether another worktree or project is inside of a folder that is to be removed: another project may still know it by an older spelling. What the volume said while the folder was there counts, because its disk may be gone, too. <!-- sync: crates/kw-git/src/lib.rs::listed_as -->
- **Archive.** The default way to remove. `kw-git` stores the index and the working tree as two commits under `refs/killerwhale/archive/<id>` without touching the user's index, then moves the worktree aside, compares it with the snapshot once more, and deletes it. Ignored files such as `.env` stay on disk in that folder, `.<name>.archived-<hash>` next to the original place. So do files git may not bring back as they were, because a filter, an encoding, or a line end rule changes their bytes, or because they are closed to others (`converted.rs`). New content of a file that others cannot open never gets into git, whose objects everybody can read who can read the repository; in a worktree that is itself closed to others that is every new content, while folders above it do not count; restoring puts them in the place of what git checked out. If somebody has deleted that folder, the rest is restored and the user is told. One that somebody else made at that place is told apart by its inode and time of creation, <!-- sync: crates/kw-core/src/archive.rs::Folder --> and a copy of the right one, as from a backup, by a file in it: discarding the archive leaves it alone, and restoring asks to move it away. A sparse checkout comes back with its patterns, <!-- sync: crates/kw-core/src/archive.rs::Sparse --> and changed files outside of them are part of the archive. One that was staged there and also on disk comes back staged only; `git show :<file>` prints it. The archive is dropped only after everything in it was found in the restored worktree. Ignored folders that can be rebuilt are deleted and reported, <!-- sync: crates/kw-git/src/ignored.rs::REBUILDABLE --> unless somebody cloned a repository into them, bare ones included. They need the tag of a cache in them, which Cargo and Python tools write. Files that cannot be deleted are reported. A failed removal keeps the archive unless the worktree is back in its place. When a crash cut the removal off before git forgot the worktree, restoring moves the whole worktree back. Restoring recreates both without running the checkout hook, which could write over them, and can be repeated if it was interrupted. Until everything is in place only the user can open the folder, because git writes private files with the usual permissions first. A note in the common git folder says that a restore has begun. An interrupted restore goes on only with that note, and as long as every file there comes from the commit or the snapshot. A file that already exists again with other content gets the kept one next to it as `name.archived`. Nested repositories that are not ignored, submodules, hidden changes, and operations in progress cannot be stored, so they block archiving.

## Terminals

- `kw-term` runs four threads per terminal: reader, screen, writer, waiter. Queues are bounded, so output that arrives faster than it is processed slows the program instead of filling memory.
- The daemon's libghostty state is authoritative and answers the queries programs send. A client gets a snapshot of that state and then the same bytes, with no gap between them. A client that falls too far behind is cut off and attaches again.
- Ending a terminal sends a hangup to every process group of its session, which includes jobs in the background such as a server an agent started, and kills what remains after 3 seconds, including jobs that were started while the session was ending. When the system does not list the programs, it is asked again, for up to 30 seconds. <!-- sync: crates/kw-term/src/lib.rs::LONGEST_UNKNOWN --> Programs that left the session (`setsid`) and jobs in the background of a shell that ended by itself are not touched. They count as running in their folder.
- What a client types goes only to the run of the terminal it is attached to. After a restart the new program does not get it.
- `kw terminal attach` removes the questions programs ask from what it shows (`kw_term::WithoutQueries`). The terminal around it would answer them a second time. Folders a program reports are dropped when they contain control characters. When it is told to end, it puts the terminal back first, after two seconds also while that terminal takes no more output. <!-- sync: crates/kw/src/attach.rs::PATIENCE -->
- Children start with the variables a desktop gives every application (`kw_core::environment`), and the login shell adds the rest. What the terminal or agent that happened to start the daemon had set, Orca included, does not reach them.
- A session belongs to the workspace that contains the folder it was started in. Links in that folder are resolved once, at the start, so a link that changes later, or takes the place of the folder, does not move the session. A folder that is moved while the terminal runs takes it along when a workspace has the new place. The workspace is worked out again after every change, so a terminal started before its project was added is not lost.
- No terminal can start in a workspace that is being removed, and one that is starting already blocks the removal.

## Workspace settings

Create these together with the first crate. `lint_crates.py` requires the lints below. The toolchain is 1.100.1 from `rust-toolchain.toml`.

`libghostty-vt` is built from source with Zig. `scripts/setup_zig.sh` downloads the pinned version, checks its hash, and links it at `.tools/zig`. Run it once per checkout.

```toml
# Cargo.toml
[workspace]
resolver = "3"
members = ["crates/*"]

[workspace.package]
edition = "2024"
publish = false

[workspace.lints.rust]
unsafe_code = "deny"            # only FFI modules open it with #![allow(unsafe_code)]

[workspace.lints.clippy]
undocumented_unsafe_blocks = "deny"
unwrap_used = "deny"
expect_used = "deny"
todo = "deny"
dbg_macro = "deny"
await_holding_lock = "deny"
```

```toml
# clippy.toml
allow-unwrap-in-tests = true
allow-expect-in-tests = true
allow-dbg-in-tests = false
```

```toml
# crates/<name>/Cargo.toml
[package.metadata.killerwhale]
layer = "core"

[lints]
workspace = true
```

## Decisions

Decided by the user (2026-12-22). Ask the user before changing them.

| Decision | Detail |
| --- | --- |
| Terminal | Embed `libghostty`. Do not drive the installed Ghostty.app |
| UI | A layout as close to Orca's as possible, with an original design informed by other ADEs |
| Scope | Orchestration, project and session management, agent (harness) support, session limit display. Also include good features of other ADEs |
| Code editor | A VSCode-style editor is mandatory. For linting, pick the supported languages and connect a tool per language |
| Platforms | macOS and Linux |
| Relationship to Orca | Completely separate. Do not read or write Orca's settings, data, sockets, environment variables, or hooks, and there must be no effect on either when Orca changes or runs alongside |

## Open decisions

Agents implement the recommended option first and record it here. Report them to the user all at once when the project is complete.

| Decision | Recommended option implemented now, and why |
| --- | --- |
| Terminal library | Only `libghostty-vt`, the public C API for terminal state. Drawing and input are ours. The full `ghostty.h` is internal to the Ghostty macOS app and changes without notice |
| Rust binding for libghostty | `libghostty-rs` pinned to a git commit, because its published release cannot build the library from source. Move to a release when one can |
| Removing a worktree | Archive by default, so it can be brought back. Orca deletes. Permanent deletion needs a confirmation per kind of loss |
| Archived places | The path and ports of an archived worktree stay reserved, so restoring does not collide |
| Ports | Ten ports per worktree from 41000, so dev servers of parallel worktrees do not collide |
| Ignored files of archived worktrees | Kept on disk next to the original place, because git cannot store them. Only build and test folders with the tag of a cache are deleted. `node_modules` stays, because nothing tells whether somebody has patched a package, and a restored worktree works at once |
| Restoring without the checkout hook | The hook ran when the worktree was created, and could overwrite what the archive brings back |
| Commits of a worktree without a branch | Permanent deletion puts them on a new branch, `detached-<name>-<commit>`, as Orca does. When that fails nothing is deleted; Orca deletes and shows the command that recovers them. Commits the user has reset away before are only in the reflog of the worktree and go with it, as with `git worktree remove` and in Orca. git may delete them at its next cleanup |
| Data folder | `~/.killerwhale` on both systems, like the agents' own folders. One place to look at, back up, or delete |
| Starting the daemon | Any client starts it on demand. No login item or system service is installed |
| Stopping the daemon | Refused while terminals run, because agents would end. `--force` ends them |
