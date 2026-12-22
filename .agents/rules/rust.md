---
paths:
  - "crates/**/*.rs"
  - "**/Cargo.toml"
---

# Rust rules (structure: docs/architecture.md)

- Decide the layer first for new code. Rules and state transitions → core, flows and ports (traits) → app, actual I/O → adapter, assembly and CLI → bin. `lint_crates.py` checks the dependency direction.
- core does not call time, randomness, files, or processes directly. Take them as values or move them behind ports in app.
- Express state as an `enum`, not several `bool`s. Distinguish identifiers (session, pane, worktree) with newtypes.
- Errors: library crates define enums with situation-specific names using `thiserror`. Use `anyhow` only in bin. When discarding an error with `let _ =` or `.ok()`, comment why it is safe to discard.
- `unwrap`, `expect`, `todo!`, and `dbg!` are forbidden outside tests (clippy `deny`). Eliminate impossible states with types.
- Async: do not `.await` while holding a lock guard. Send blocking calls to a dedicated thread or `spawn_blocking`. Decide who ends every spawned task. Bound channels and define what happens when they are full.
- Parse external input (hook payloads, socket messages, config files) into types once at the boundary. Set size limits. Put a version in disk and socket formats.
- Add dependencies to `[workspace.dependencies]` only when needed, and report why.
- Comment only the reasons the code does not show.
- Write comments, doc comments, and log and error messages in English (`docs.md`).
