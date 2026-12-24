# Orca porting status

The baseline is commit `4ae7b321` of 2026-12-21, pinned in `docs/orca-upstream.toml`. Orca releases daily, so compare against this commit, not `main`.

Status: `candidate` (scope not settled) → `planned` → `in progress` → `done`. `excluded` if decided not to port.

## Features

| Feature | Orca location | Status | Crate |
| --- | --- | --- | --- |
| Worktree creation, listing, cleanup | `src/main/git/worktrees`, `src/shared/worktree` | in progress | `kw-core`, `kw-app`, `kw-git` |
| PTY sessions and a surviving daemon | `src/main/daemon`, `src/main/pty`, `native/orca-terminal-host` (Rust) | in progress | `kw-term`, `kw-ipc`, `kw` |
| Agent launch | `src/main/agent-launch` | candidate | |
| Agent status tracking (hooks, OSC 7501) | `src/main/agent-hooks`, `src/shared/program-status` | candidate | |
| Session save and restore | `src/shared/workspace-session`, `src/main/persistence` | in progress | `kw-app`, `kw-host` |
| Agent orchestration | `src/shared/orchestration`, `src/main/runtime/orchestration` | candidate | |
| CLI | `src/cli` | in progress | `kw` |
| Ghostty settings import | `src/main/ghostty` | candidate | |
| File watching | `native/orca-sidecar` (Rust) | candidate | |

Bots, the mobile app, the built-in browser, the emulator, voice, and external issue tracker integrations are not in the table. The user decides if they are needed.

Orca's terminal view is xterm.js, and `src/main/ghostty` only imports settings. So there is no original to port for Ghostty integration; it must be designed new.

## Intentional differences

If porting introduces a difference, record it here with the reason. Features Orca does not have go in [Added features](#added-features).

| Difference | Reason |
| --- | --- |
| [Subfolder recognition](#subfolder-recognition) | User decision. Orca has a bug here |
| After a permanent removal a merged branch is deleted without asking the remote, and a squashed or rebased branch stays; Orca fetches and compares changes | Deleting must work offline. A branch that stays loses nothing |
| Removing a worktree archives it by default; Orca deletes it | Uncommitted work survives a mistake. Deleting is still possible after confirming each kind of loss |
| Commits of a detached worktree are put on a branch before it is deleted, and nothing is deleted when that fails; Orca does it afterwards and warns | Rule 2 in `AGENTS.md` |
| Unknown state (git failed, sessions cannot be counted) blocks removal | Rule 2 in `AGENTS.md` |
| Programs that work in a worktree block its removal wherever they were started, and a missing folder needs a confirmation of its own | The same rule: a shell does not report every `cd`, and a disk may only be unmounted |
| A terminal cannot end itself by removing its own worktree; Orca answers the command first and then ends the terminal | The command would never hear that the removal failed |
| A permanent removal of a worktree with submodules always needs a confirmation; Orca does without when they are clean and pushed | Their stashes, branches, and reflogs are in the git data of the worktree, which no check of files and pushes covers |
| Scrollback is kept by libghostty in the daemon, 10,000 lines instead of 1,000 | One terminal state serves restore, attach, and `kw` reads |
| Emoji in worktree names are dropped; Orca turns them into words | A name table of thousands of entries for a rare case |
| Without a remote or a `main` branch, Orca's fallbacks apply; with a remote but no known default branch both ask for a base | Same behavior, noted because the message differs |
| `kw` starts the daemon itself; the `orca` command needs the running app | Agents and scripts work without a window |

### Subfolder recognition

Orca fails to recognize an agent started in a subfolder of a git repository (such as `packages/app` in a monorepo) (user report, 2026-12-22). killerwhale must not have this problem. Which Orca code causes it has not been confirmed yet. Start by reproducing it when porting this path.

| Situation | Result |
| --- | --- |
| An agent is started at the repository root, a direct child folder, or a deep folder | All show as agents of the same workspace |
| Started in a subfolder of a linked worktree | Belongs to that worktree, not the main repository |
| The agent `cd`s into a subfolder while running | Keeps being tracked as the same agent |
| Entered through a symbolic link or a path with different letter case | Same workspace if the real path is the same. On macOS also when the folder was deleted, made again with its name written differently, or it or a folder above it was renamed that way, as far as the volume ignores letter case |
| Another registered workspace (submodule, nested repository) is inside the workspace | Belongs to the innermost workspace |
| The folder of a deleted worktree, also a locked one, was made again as an ordinary folder of the repository around it | Belongs to the repository around it |
| A link to another worktree is in the place of a deleted one, also a locked one | Belongs to the worktree the link leads to |
| Names share only a prefix, like `/w/app` and `/w/app-old` | Different workspaces |
| A project is named on the command line by a folder, as in `kw project refresh .` or `--project packages/web` | Any folder of the project will do, also one of a linked worktree. One that does not exist names nothing |
| A subfolder is added as a project | Find and register the repository, and remember the chosen folder as the start location |
| Started in a linked worktree of a repository made with `--separate-git-dir`, where git cannot tell the main folder | Belongs to that worktree, if the repository is a project. If not, `project add` asks for the main folder |
| A linked worktree is added as a plain folder, before or after its repository | The repository owns it; there is no second project for the same folder |
| Belongs to no workspace | Not discarded; shown as "unregistered" |

Implementation constraints:

- Do not compare cwd and workspace paths with `==`. Keep exactly one function in core that compares normalized paths component by component and picks the innermost workspace, and have launch, hook reception, session restore, usage aggregation, and the CLI all use it.
- Keep the agent's actual cwd in a field separate from the workspace. Do not replace it with the repository root when launching.
- Do not stop at installing hooks in the project folder. Some agents do not read them when started in a subfolder (table below). Install them where they run regardless of the start folder, and keep a test that starts each supported agent in a subfolder.
- The function is `kw_core::project::owner`. `crates/kw-git/tests/subfolder.rs` covers the rows about folders with real repositories. The row about a running agent that moves is still to be covered with agent detection.
- A feature that uses this path can be changed to `done` only when there is a regression test for every row of the first table.

We checked in a temporary repository whether an agent started in `packages/app` reads project hooks placed at the repository root (2026-12-22).

| Agent | Started at root | Started in subfolder |
| --- | --- | --- |
| Claude Code (`.claude/settings.json`) | reads | **does not read** |
| Pi 0.85.1 (`.pi/extensions/`) | reads | **does not read** |
| Grok 2.0.21 (`.claude/settings.json`) | reads | reads (per `grok inspect`) |
| Codex (`.codex/hooks.json`) | not checked | not checked |

## Added features

| Feature | Reason | Status |
| --- | --- | --- |
| `libghostty` terminal | User decision | in progress |
| Archive and restore of worktrees | A mistake can be undone | in progress |
| Ten reserved ports per worktree | Dev servers of parallel worktrees do not collide | in progress |
| VSCode-style code editor and per-language linting | User decision | planned |

## Moving the pinned commit

1. Check the difference between the two commits in the original directories of ported features.
2. Report to the user the changes to follow and not to follow.
3. Change the date and commit in both `docs/orca-upstream.toml` and this document.
