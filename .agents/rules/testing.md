---
paths:
  - "crates/**/*.rs"
---

# Test rules (examples: gwt-test skill, machine check: scripts/agentic/lint_tests.py)

- Names are `given_<situation>_when_<action>_then_<result>`, bodies are `// Given` → `// When` → `// Then`. Failure assertions may combine into `// When / Then`.
- Do not use `if`, `for`, `while`, `loop`, or `match` inside test functions. For multiple inputs, split the test or use `rstest`'s `#[case]`.
- Do not wait with `sleep`. Use a helper that waits for a condition (with a time limit) or a fake clock.
- `#[ignore]` is forbidden. Put tests that need real Ghostty, agent CLIs, or windows of other applications behind the `live-ghostty`, `live-agents`, and `live-desktop` cargo features (the last one through `scripts/live_desktop.sh`), and report whether you ran them.
- Write expected values as literals. Do not compute expected values with product code. The test must fail if the fix is reverted.
- core unit tests go in `#[cfg(test)]` inside the module; adapters are verified in `crates/<name>/tests/` with temporary git repositories, real PTYs, and temporary sockets. Do not mock git or the file system.
- Pass `HOME`, `XDG_*`, `GIT_CONFIG_GLOBAL`, and `GIT_CONFIG_SYSTEM` to child processes as temporary values. Do not change the test process's environment variables.
- Code that deals with cwd or workspaces is tested at the root, in a deep subfolder, and in a subfolder of a linked worktree (`docs/orca-parity.md#subfolder-recognition`).
- Where tests are most valuable: parsers and format round trips, state transitions, concurrency, save and recovery, data loss, path and argument injection. Simple pass-through code need not be tested.
- When porting Orca tests or fixtures, leave the source path in a comment.
