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
| `kw-app` | app | `Workspaces` service, and the ports the adapters implement |
| `kw-git` | adapter | Runs the user's `git`: worktrees, inspection before removal, snapshots |
| `kw-store` | adapter | JSON documents in SQLite, written in one transaction per change |
| `kw-host` | adapter | File system, clock, random ids |
| `kw-term` | adapter | A program on a pseudo-terminal, with its screen kept by libghostty |

## Workspaces

- **Ownership.** `kw_core::path::innermost` is the only rule that maps a folder to a workspace: the innermost registered workspace whose canonical path contains it. See [subfolder recognition](orca-parity.md#subfolder-recognition).
- **Removal.** Facts are gathered right before removing, and anything that could not be checked counts as present. <!-- sync: crates/kw-core/src/removal.rs::Blocker -->
- **Archive.** The default way to remove. `kw-git` stores the index and the working tree as two commits under `refs/killerwhale/archive/<id>` without touching the user's index, then removes the worktree. Restoring recreates both. Ignored files are not kept, and the caller is told how many there are. Nested repositories, submodules, hidden changes, and operations in progress cannot be stored, so they block archiving.

## Terminals

- `kw-term` runs four threads per terminal: reader, screen, writer, waiter. Queues are bounded, so output that arrives faster than it is processed slows the program instead of filling memory.
- The daemon's libghostty state is authoritative and answers the queries programs send. A client gets a snapshot of that state and then the same bytes, with no gap between them. A client that falls too far behind is cut off and attaches again.
- Ending a terminal sends a hangup to the program and to the foreground job, and kills what remains after 3 seconds.
- Children do not inherit variables of other terminals or of Orca.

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
