<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/svg/horizontal-reversed.svg" />
    <img src="assets/logo/svg/horizontal.svg" alt="killerwhale" width="440" />
  </picture>
</h1>

<p align="center">
  Run coding agents side by side, each in its own git worktree.<br />
  Close the window and they keep working.
</p>

<p align="center">
  <img src="https://img.shields.io/badge/license-MIT-23201B?style=flat" alt="License: MIT" />
  <img src="https://img.shields.io/badge/macOS%20%7C%20Linux-23201B?style=flat" alt="Platforms: macOS and Linux" />
  <img src="https://img.shields.io/badge/built%20with-Rust-23201B?style=flat" alt="Built with Rust" />
</p>

<p align="center">
  <a href="#get-started">Get started</a> · <a href="#features">Features</a> · <a href="#command-line">Command line</a> · <a href="docs/architecture.md">Architecture</a>
</p>

<p align="center">
  <img src="assets/readme/review.png" alt="The window: projects, worktrees, and agents on the left, changed lines with a note for the agent in the middle, and the changed files with a commit message on the right" width="960" />
</p>

killerwhale is a development environment for working with several coding agents at once. It is written in Rust, and its terminals are built on the library of [Ghostty](https://ghostty.org). It follows the features of [Orca](https://github.com/stablyai/orca), but it is a separate program, and both can run on one computer.

> [!NOTE]
> This is version 0.1.0 and under development. There are no releases to download yet, so you build it yourself.

## Why killerwhale

- **Agents outlive the window.** A background process owns the terminals. Close the window, or let it crash, and the work goes on.
- **You see who needs you.** Orange means that an agent waits for you, and nothing else in the window has that color.
- **Agents are found wherever they start.** Deep in a monorepo, or in a terminal of another program, they belong to the right worktree.
- **Work is hard to lose.** Removing a worktree archives it with everything that is not committed. When something cannot be checked, nothing is removed.
- **Your settings stay yours.** Your Ghostty settings are only read. The settings of your agents change only when you install the hooks.

## Get started

You need git, [Rust](https://rustup.rs) (the version comes from `rust-toolchain.toml`), and at least one coding agent.

On macOS, install the command line tools of Xcode with `xcode-select --install`. On Debian and Ubuntu:

```bash
sudo apt-get install build-essential pkg-config libxkbcommon-x11-dev libfontconfig-dev mesa-vulkan-drivers
```

Then build it and open the window:

```bash
git clone https://github.com/devgyurak/killerwhale.git
cd killerwhale
scripts/setup_zig.sh    # once: fetches Zig, which builds the terminal library
cargo build --release --locked -p kw -p kw-gui
target/release/killerwhale
```

The window asks which agent you use most, how terminals should look, and for your first project. After that, **+ Agent** starts an agent in the selected worktree.

## Features

<table>
<tr>
<td width="45%" valign="middle">

### Agents and their subagents

See who works, who is done, and who waits for you. The Agents tab draws who started whom, down to the subagents.

An agent can also coordinate others: it splits a goal into tasks and gives each one to a worker in a worktree of its own.

</td>
<td width="55%">
<img src="assets/readme/agents.png" alt="A tree of agents: Claude Code with the subagents it started, and Codex waiting for the user" width="100%" />
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Changes, class by class

Review changes line by line and leave notes that go back to the agent. Or switch to a class diagram that shows which classes, members, and relations are new or gone.

The diagram reads Java, Kotlin, C#, TypeScript and JavaScript, Python, C++, Rust, and Go.

</td>
<td width="55%">
<img src="assets/readme/classes.png" alt="A class diagram of a change, with new members in green and removed ones in red" width="100%" />
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### An editor with language servers

Open, search, and edit files beside your terminals. Files are checked, completed, and formatted by the language servers you have installed. Nothing is downloaded.

</td>
<td width="55%">
<img src="assets/readme/editor.png" alt="The editor with a Rust file and an error from rust-analyzer below it" width="100%" />
</td>
</tr>
</table>

And also:

- **Worktrees** with ten ports of their own each, so dev servers do not collide.
- **Terminals** in tabs and splits, with the colors, fonts, and keys of your Ghostty.
- **Restoring** tabs, folders, and old output after a crash or a restart. Agents that told their conversation go on with it.
- **Plan limits** of Claude Code and Codex in the status bar.
- **Staying awake** while an agent works, so the computer does not fall asleep in the middle of it.

## Supported agents

Claude Code, Codex, Grok, Pi, Gemini, OpenCode, Cursor, and GitHub Copilot. <!-- sync: crates/kw-core/src/agent/catalog.rs::AgentKind -->

They run with your own accounts, in real terminals. Every other command line program runs in a terminal too, but is not shown as an agent.

Claude Code and Pi report what they do when you start them from killerwhale. For Codex, Grok, and Gemini, and for agents you start in other terminals, install the hooks:

```bash
kw hooks install    # Claude Code, Codex, Grok, Gemini, and Pi
kw hooks remove     # takes exactly those entries out again
```

OpenCode, Cursor, and GitHub Copilot have no hooks yet, so less is known about what they do.

## Command line

`kw` controls the same projects, worktrees, terminals, and agents as the window. Agents use it too. Put it on your path with `export PATH="$PWD/target/release:$PATH"`.

```bash
kw project add .                          # the repository that contains this folder
kw worktree create fix-login              # a worktree with its own branch
kw agent start claude "Fix the login" --worktree fix-login
kw status                                 # projects, worktrees, and terminals
kw agent tree                             # who works for whom
kw changes fix-login                      # what has changed
kw worktree rm fix-login                  # archives it, once nothing runs in it any more
```

`kw --help` lists everything, and `--json` prints JSON for scripts. `kw guide` tells agents how to work together.

## Keyboard shortcuts

| Action | macOS | Linux |
| --- | --- | --- |
| Command palette | <kbd>⌘ K</kbd> | <kbd>Ctrl Shift K</kbd> |
| Go to the next agent that waits for you | <kbd>⌘ ⇧ U</kbd> | <kbd>Ctrl Shift U</kbd> |
| New worktree | <kbd>⌘ N</kbd> | <kbd>Ctrl Shift N</kbd> |
| Start an agent | <kbd>⌘ ⌥ T</kbd> | <kbd>Ctrl Alt T</kbd> |
| New terminal | <kbd>⌘ T</kbd> | <kbd>Ctrl Shift T</kbd> |
| Split right, split down | <kbd>⌘ D</kbd>, <kbd>⌘ ⇧ D</kbd> | <kbd>Ctrl Shift D</kbd>, <kbd>Ctrl Alt D</kbd> |
| Review changes | <kbd>⌘ ⌥ G</kbd> | <kbd>Ctrl Alt G</kbd> |
| Open a file by name | <kbd>⌘ P</kbd> | <kbd>Ctrl Shift P</kbd> |

## Your data

Everything is on your computer, in `~/.killerwhale` or in the folder that `KILLERWHALE_HOME` names. killerwhale never reads or sends the tokens of your agents, and it does not log terminal output or prompts.

On its own, the window takes one thing from the network: pictures of repository owners from GitHub. Your agents talk to their own providers.

## Development

```bash
cargo build -p kw && cargo run -p kw-gui    # the window with a debug build
cargo nextest run --workspace               # all tests
cargo clippy --workspace --all-targets -- -D warnings
```

- [Architecture](docs/architecture.md): how it is built, and which decisions are open
- [Orca parity](docs/orca-parity.md): what is ported, what differs, and why
- [Agentic workflow](docs/agentic-workflow.md): the checks that run on every change
- [AGENTS.md](AGENTS.md): the rules for everybody who changes code here, people and agents

## License

MIT, as declared in `Cargo.toml`.
