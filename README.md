# killerwhale

A development environment for working with coding agents: worktrees, terminals, agents, and their changes in one window. Written in Rust, with the terminal of Ghostty inside. It runs on macOS and Linux.

killerwhale follows the features of [Orca](https://github.com/stablyai/orca), but is a separate program. Both can run on one computer without noticing each other.

## What it does

- **Projects and worktrees.** Create a worktree for each task and clean it up again. A removed worktree is kept as an archive that can be brought back, unless you delete it for good.
- **Terminals that stay.** A background process keeps them, so they go on when the window is closed. After a crash or a restart of the computer, tabs, folders, and old output are there again.
- **Agents.** Claude Code, Codex, Grok, Pi, and others are recognized wherever they start inside a repository, also deep in a monorepo. You see who works, who is done, and who needs you.
- **Teams of agents.** A coordinator gives tasks to workers in their own worktrees. A graph shows which agent has started which, subagents included.
- **Changes.** Side by side or in one column, with notes that go back to an agent. A class diagram shows a change class by class.
- **An editor** with colors, search, and language servers for the languages you have tools for.
- **Computer use.** Agents can read and operate windows of other applications, if you allow it.
- **Limits.** How much of your plans is used.

## Build and start

You need Rust, which `rust-toolchain.toml` selects, git, and Python 3.11 or later. On macOS also the command line tools of Xcode. On Debian and Ubuntu:

```bash
sudo apt-get install build-essential pkg-config libxkbcommon-x11-dev libfontconfig-dev mesa-vulkan-drivers
```

The window needs Vulkan. On a computer without a graphics card it stayed black with the drivers of Debian 12 (Mesa 22.3)
and worked with those of Debian 13 (Mesa 25.0).

Then:

```bash
scripts/setup_zig.sh          # once: downloads the compiler of the terminal into this repository
python3 scripts/package.py    # makes target/package/killerwhale.app, or an archive on Linux
```

Move the app to where you keep yours, or unpack the archive with `tar -xzf <archive> -C ~/.local`. While developing, `cargo run -p kw-gui` opens the window after `cargo build -p kw`.

The app is signed only for the computer that built it. macOS stops it on others until somebody signs it with a certificate of Apple.

## Command line

`kw` does everything the window does, and agents use it too. In the app it is at `killerwhale.app/Contents/MacOS/kw`.

```bash
kw project add .                # the repository that contains this folder
kw worktree create fix-login    # a worktree with its own branch
kw agent start claude           # an agent in the current folder
kw status                       # projects, worktrees, terminals
kw hooks --help                 # let agents you start yourself report as well
```

## Your data

Everything is in `~/.killerwhale`, or in the folder `KILLERWHALE_HOME` names. Settings of agents are changed only when you install the hooks, and `kw hooks` takes them out again. Your Ghostty settings are only read.

Computer use needs your permission. On macOS the window asks for it under "Permissions for computer use" in the command palette.

## More

- [Structure and decisions](docs/architecture.md)
- [What is ported from Orca, and what differs](docs/orca-parity.md)
- [How agents work on this repository](docs/agentic-workflow.md)

[MIT](LICENSE). Work of others: [NOTICE.md](NOTICE.md).
