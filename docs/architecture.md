# Architecture

There are no crates yet. This document holds the layers to follow when the first code goes in, and the decisions people have to make.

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
| (planned) | | Decided when the first feature is ported |

## Workspace settings

Create these together with the first crate. `lint_crates.py` requires the lints below. The toolchain is 1.99.1 from `rust-toolchain.toml`.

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
