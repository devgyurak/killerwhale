---
paths:
  - "crates/**/*.rs"
---

# User host rules — git, processes, agent settings

**Processes**
- Execute with argv; do not build shell strings. Values supplied by the user or an agent (branch names, paths, prompts) must not be read as options: use `--` or reject values starting with `-`.
- Define timeouts, output limits, and cleanup on cancellation.
- Do not decide a process is "ours" from the PID alone. Check the start time and argv too. `EPERM` or a timeout means "unknown".

**git and worktrees**
- Use the user's `git` binary and parse output in `--porcelain -z` format.
- Before deleting a worktree or branch, check for uncommitted changes, untracked files, unpushed commits, and sessions running inside it. Force-delete only on the user's explicit choice.
- Do not automatically clean up worktrees killerwhale did not create. Normalize paths, then verify they are inside the managed directory.
- When invoking git, remove inherited `GIT_DIR`, `GIT_INDEX_FILE`, `GIT_WORK_TREE`, and the like. Leaving them can modify another repository.
- Do not assume every workspace is a git worktree.
- **cwd may not be the repository root.** Find the workspace with the shared function and do not compare cwd to the root directly. Mandatory requirement: `docs/orca-parity.md#subfolder-recognition`.

**Agent settings and hooks**
- When installing hooks into `~/.claude`, `~/.codex`, `~/.grok`, or `~/.pi`, merge while preserving existing content, write to a temporary file, then `rename`. It must be possible to remove only the entries we added. Do not modify files that cannot be parsed.
- Installed hooks must not block or slow the agent even when killerwhale is off or unresponsive.
- Local sockets are `0600`, directories `0700`. If TCP loopback is used, check a token on every request.
- Only a new daemon that has proven by connecting that the owner is dead may delete or replace a socket path. Reference: Orca `src/main/daemon/AGENTS.md`.

**Logs**: do not record prompts, terminal output, environment variable values, or tokens. Record only identifiers, lengths, and error kinds.
