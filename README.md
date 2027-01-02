<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/svg/horizontal-reversed.svg" />
    <img src="assets/logo/svg/horizontal.svg" alt="killerwhale" width="440" />
  </picture>
</h1>

<p align="center">
  <strong>Step away. Catch up fast.</strong>
</p>

<p align="center">
  Run several coding agents, each in its own git worktree. While they work, killerwhale keeps their turns recoverable, spots conflicts early, and can run your tests itself. When you're back, a card and a line say what happened and who needs you first.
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
  English · <a href="README.ko.md">한국어</a> <!-- lang-ok -->
</p>

<p align="center">
  <a href="assets/readme/film.mp4">
    <picture>
      <source media="(prefers-reduced-motion: reduce)" srcset="assets/readme/film.jpg" />
      <img src="assets/readme/film.webp" alt="Three agents get work and the window is closed. Meanwhile two of them conflict and a test fails. Back again, a card and a line say what happened, the agent in orange gets its answer, and a class diagram of all changes, a note at a line, and the order to merge follow." width="960" />
    </picture>
  </a>
</p>

killerwhale is a development environment for working with several coding agents at once. It is written in Rust, and its terminals are built on the library of [Ghostty](https://ghostty.org). It follows the features of [Orca](https://github.com/stablyai/orca), but it is a separate program, and both can run on one computer. It is built with coding agents itself: [these checks](docs/agentic-workflow.md) guard its changes.

> [!NOTE]
> killerwhale is young and under development. When something does not work, please [open an issue](https://github.com/devgyurak/killerwhale/issues).

## While you're away

- **Agents keep working.** They run in the background, not in the window. Close it, or let it crash, and the work goes on.
- **You can go back.** When an agent reports its turns, the files are kept before and after them, and going back can be undone. [Its limits](docs/design/conflicts.md#going-back).
- **Conflicts show up early.** Worktrees are tried against each other before you merge, with what is not committed, too.
- **"Tests pass" gets checked.** Set a test command once, and killerwhale runs it without the agent when you ask. The window asks whether it should also do so by itself when the agents of a worktree are done, and it can check that new tests fail on the old code.

You have to agree to a check for each project, because it runs the code of the repository.

## When you're back

- **See it at once.** When you come back, a card over the terminal says how long you were gone and what happened. Typing ten seconds or more after the return moves it to a line above the terminals (the first key never folds it), and "Later" leaves "To look at: N" at the top of the sidebar, or on its button while the sidebar is hidden.
- **Go through it one by one.** "Go through them", or <kbd>⌘ ⌥ N</kbd> / <kbd>Ctrl Alt N</kbd>, opens one entry after the other, also two in the same worktree. A line shows "2 of 5 · The check has failed · fix-login" with Next and List; nothing advances by itself. At the end it says everything was looked at, or how many skipped steps are left to look at again, and offers the order of merges when there is some.
- **See what to do.** The list has three groups: needs an answer, needs a look, and done. Each entry names its task and has a button that says what it does: answer, show the output, show the merge order, or review the changes. A finished agent goes to its changes, or to its terminal when there are none.
- **See who needs you.** Orange at an agent means that it waits for you. An agent you start yourself in one of its terminals is found, too, however deep in a monorepo, and shown under the right worktree.
- **See the shape of a change first.** A class diagram shows which classes, members, and relations are new or gone.
- **See all agents' work at once.** One view lays the changes of all worktrees over each other, by file or by class, and says who has changed what.
- **Answer in the diff.** Leave notes at lines, and send them straight to the agent.
- **Know what to merge first.** killerwhale tries out what is ready first, then what is in the way of the fewest others, and puts conflicts last.

## Get started

### Download

[The latest release](https://github.com/devgyurak/killerwhale/releases/latest) has packages for these systems:

| System | At least | Packages |
| --- | --- | --- |
| macOS | 15 (Sequoia) | `arm64` for Apple silicon, `x86_64` for Intel |
| Linux | glibc 2.35: Ubuntu 22.04, Debian 12, Fedora, openSUSE Tumbleweed or Leap 16, or later | `x86_64` and `aarch64` |

- **macOS**: open the disk image and drag killerwhale into Applications. Start it from there. It is signed and notarized by Apple. Or with [Homebrew](https://brew.sh), which also puts `kw` on your path:

  ```bash
  brew install --cask devgyurak/tap/killerwhale
  ```

- **Linux**: let the package manager of your system install it. It gets new versions together with everything else.

  Debian and Ubuntu:

  ```bash
  sudo wget -qO /etc/apt/sources.list.d/killerwhale.sources https://killerwhale.devgyurak.com/apt/killerwhale.sources
  sudo apt update && sudo apt install killerwhale
  ```

  Fedora:

  ```bash
  sudo curl -fsSLo /etc/yum.repos.d/killerwhale.repo https://killerwhale.devgyurak.com/rpm/killerwhale.repo
  sudo dnf install killerwhale
  ```

  openSUSE:

  ```bash
  sudo zypper addrepo https://killerwhale.devgyurak.com/rpm/killerwhale.repo
  sudo zypper install killerwhale
  ```

  Terminals and agents that run go on during an update, and after killerwhale is removed. Your projects and settings stay in `~/.killerwhale`.

  On Arch Linux and other systems, or without being an administrator, unpack the archive over `~/.local`. The command expects one archive in the folder; with several, write the name of the one you want. The window needs Vulkan, `libxkbcommon-x11`, and `fontconfig`:

  ```bash
  mkdir -p ~/.local && tar -xzf killerwhale-*-linux-$(uname -m).tar.gz -C ~/.local
  ```

  Start it with `~/.local/bin/killerwhale`. After you have logged in again, it is in the menu of your desktop, too, when `~/.local/bin` is in your `PATH`. Debian and Ubuntu see to that.

  On Arch Linux, install what it needs first, with the Vulkan driver of your graphics card. For the menu, also add `~/.local/bin` to your `PATH` where your desktop reads it, for example in `~/.bash_profile`:

  ```bash
  sudo pacman -S --needed git fontconfig libxkbcommon-x11 vulkan-icd-loader
  ```

  We have no package in the AUR yet. One that is there is not from us.

  Without a graphics card the window stayed black with the drivers of Debian 12 (Mesa 22.3) and worked with those of Debian 13 (Mesa 25.0).

You also need git 2.34 or later (2.38 to see conflicts before the merge) and at least one coding agent.

### Build it yourself

You need git, [Rust](https://rustup.rs) (the version comes from `rust-toolchain.toml`), Python 3.11 or later, and at least one coding agent.

On macOS, install the command line tools of Xcode with `xcode-select --install`. The Python that comes with them is too old. On Debian and Ubuntu:

```bash
sudo apt-get install build-essential pkg-config libxkbcommon-x11-dev libfontconfig-dev mesa-vulkan-drivers
```

Then build the package:

```bash
git clone https://github.com/devgyurak/killerwhale.git
cd killerwhale
scripts/setup_zig.sh          # once: fetches Zig, which builds the terminal library
python3 scripts/package.py    # prints where the package is
```

- **macOS**: move `target/package/killerwhale.app` to your applications and open it. It is signed only for the computer that built it, so macOS stops it on others.
- **Linux**: unpack the archive with `tar -xzf <archive> -C ~/.local`. It needs Vulkan, `libxkbcommon-x11`, and `fontconfig`.

### First start

The window asks which agent you use most and whether it may add its hooks to the settings of your agents, how terminals should look, and for your first project. If that is a Git repository, it then asks whether tests should run by themselves. After that, a short tour points at the buttons and says what they do; "Show me around" in the list of commands brings it back. **Agent** at the top starts an agent in the selected worktree.

## Features

<table>
<tr>
<td width="45%" valign="middle">

### A card and a line when you are back

Away is when the window is closed, the screen is locked, or the window was not touched for ten minutes: no key, no click, no scrolling. Somebody who comes back sees a card over the terminal, then a line, and then a count at the top of the sidebar. The list has three groups: needs an answer, needs a look, and done.

Each entry names its task and says what its button does. Going through them works one after the other, without opening the list again. What you have not looked at is still there the next time, also after a restart.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/news-dark.png" />
  <img src="assets/readme/news.png" alt="The list of what happened in 42 minutes, in three groups with task names and buttons: Codex asks for permission, a check has failed, there is a new conflict, and two agents are done" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Conflicts before the merge

killerwhale tries every merge out before you do it. Click a file to see what both sides changed, or let an agent put them together. You read its task first.

Agents at work there can be told, too: Claude Code, Codex, Gemini, OpenCode, and Pi.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/conflict-dark.png" />
  <img src="assets/readme/conflict.png" alt="A file that two worktrees have changed, with both changes next to each other" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Agents and their subagents

See who works, who is done, and who waits for you, on macOS also in the menu bar while the window is closed. The Agents tab draws who started whom, down to the subagents.

An agent can also coordinate others: it splits a goal into tasks and gives each one to a worker in a worktree of its own.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/agents-dark.png" />
  <img src="assets/readme/agents.png" alt="A tree of agents: Claude Code with the subagents it started, and Codex waiting for the user" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### All changes in one view

The view "All changes" lays the changes of all worktrees over each other, by file or by class. Each change has the name of the worktree it comes from, and files that conflict come first.

A click opens the lines there, and a note goes to the agent of that worktree.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/worktrees-dark.png" />
  <img src="assets/readme/worktrees.png" alt="A class diagram with the changes of two worktrees. Both have changed the method redirect of the class Login" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### Changes, class by class

Start with a class diagram that shows which classes, members, and relations are new or gone. Then read the lines, and leave notes that go back to the agent.

The diagram reads Java, Kotlin, C#, TypeScript, JavaScript, Python, C++, Rust, Go, Swift, PHP, and Ruby.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/classes-dark.png" />
  <img src="assets/readme/classes.png" alt="A class diagram of a change, with new members in green and removed ones in red" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### The order to merge

The view "Merges" tries out what is ready first, then what is in the way of the fewest others, and puts conflicts last. It is a proposal: nothing is merged for you.

Each worktree also shows whether its tests have passed with exactly these files.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/merges-dark.png" />
  <img src="assets/readme/merges.png" alt="The order to merge two worktrees, the tests that passed in the first one, and the files in which the second one conflicts" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### From worktree to pull request

Below each worktree stands what came of it: changed lines, commits to push, conflicts, and its pull request with the state of the checks.

Commit, push, and open the pull request from the window. It uses your own `gh`, and a pull request is only made once you have confirmed its text.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/pull-request-dark.png" />
  <img src="assets/readme/pull-request.png" alt="The dialog for a new pull request with a title, a description, and the branch to merge into" width="100%" />
</picture>
</td>
</tr>
<tr>
<td width="45%" valign="middle">

### An editor with language servers

Open, search, and edit files beside your terminals. Files are checked, completed, and formatted by the language servers you have installed. Nothing is downloaded. Markdown opens as a preview with its contents, search, and Mermaid diagrams, and its source is one key away. The outline lists a file's classes, functions, and other declarations nested as written, and <kbd>⌘ ⇧ O</kbd> (<kbd>Ctrl Shift O</kbd> on Linux) jumps to one by name; the names around the cursor stand above the text.

</td>
<td width="55%">
<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/readme/editor-dark.png" />
  <img src="assets/readme/editor.png" alt="The editor with a Rust file and an error from rust-analyzer below it" width="100%" />
</picture>
</td>
</tr>
</table>

And also:

- **Worktrees** with ten ports of their own each, so dev servers do not collide. Removing one archives it with what is not committed, except for caches that git ignores.
- **Terminals** in tabs and splits, with the colors, fonts, and keys of your Ghostty.
- **Restoring** tabs, folders, and old output after a crash or a restart. Agents that told their conversation go on with it.
- **Agents in other terminals, too:** `kw agent list` shows them and the folders they run in.
- **Computer use.** Agents can read and operate the windows of other applications, once you allow it.
- **Going back** to the files as they were before a turn of an agent.
- **Another agent in the middle.** Codex can go on with what Claude Code has begun, with the conversation so far.
- **Plan limits** in the status bar: how much the agents of a project have used of your plans. A click shows all limits, and when each starts anew. Claude Code can go on by itself once it does, if you allow it.
- **Costs and scores.** What each task has cost, how often the first check passed, and how much was changed after a review, for each agent.
- **Your keys and settings** on one screen with a search, and in one file, `~/.killerwhale/settings.toml`. You choose which notifications you get, and whether the window is in English or Korean.
- **A backup of your settings**, encrypted, in a git repository of yours. Any computer that can reach the repository can restore it with your password.
- **Staying awake** while an agent works, so the computer does not fall asleep in the middle of it.

## Supported agents

Claude Code, Codex, Grok, Pi, Gemini, OpenCode, and GitHub Copilot. <!-- sync: crates/kw-core/src/agent/catalog.rs::AgentKind -->

They run with your own accounts, in real terminals. Every other command line program runs in a terminal too, but is not shown as an agent.

So that agents can tell when they work, need you, or are done, killerwhale adds hooks to the settings of those that are installed: Claude Code, Codex, Grok, Gemini, Copilot, Pi, and OpenCode. It tells you before it does, and you can say no. Everything else in these files stays. You can also decide it later:

```bash
kw hooks status           # where hooks are
kw hooks remove codex     # takes exactly those entries out, and they stay out
kw hooks install codex    # puts them back
kw hooks off              # adds none by itself, and takes out those it has added
```

With `add_hooks = false` under `[agents]` in `~/.killerwhale/settings.toml`, or with "Hooks of agents" in the command palette, none are added by themselves.

Codex runs them once you trust them with `/hooks`.

## Command line

`kw` controls the same projects, worktrees, terminals, and agents as the window. Agents use it too. On macOS it is inside the app, at `killerwhale.app/Contents/MacOS/kw`. On Linux it is in `/usr/bin`, or in `~/.local/bin` when you have unpacked the archive.

```bash
kw project add .                          # the repository that contains this folder
kw worktree create fix-login              # a worktree with its own branch
kw agent start claude "Fix the login" --worktree fix-login
kw status                                 # projects, worktrees, and terminals
kw agent tree                             # who works for whom
kw changes fix-login                      # what has changed
kw changes --all                          # what all worktrees have changed, and who
kw conflicts --all                        # which worktrees would conflict, and in which files
kw merge-order                            # what to merge first
kw check set "cargo test"                 # how this project is tested
kw check run fix-login                    # runs it, whatever the agent says
kw rewind                                 # the files before and after each turn of an agent
kw settings backup --to <repository>      # the settings, encrypted, to a git repository of yours
kw worktree rm fix-login                  # archives it, once nothing runs in it any more
```

`kw --help` lists everything, and `--json` prints JSON for scripts. `kw guide` tells agents how to work together, and `kw computer guide` how to operate other applications.

## Keyboard shortcuts

| Action | macOS | Linux |
| --- | --- | --- |
| Command palette | <kbd>⌘ K</kbd> | <kbd>Ctrl Shift K</kbd> |
| Go to the next agent that waits for you | <kbd>⌘ ⇧ U</kbd> | <kbd>Ctrl Shift U</kbd> |
| Go to the next thing that happened while you were away | <kbd>⌘ ⌥ N</kbd> | <kbd>Ctrl Alt N</kbd> |
| New worktree | <kbd>⌘ N</kbd> | <kbd>Ctrl Shift N</kbd> |
| Start an agent | <kbd>⌘ ⌥ T</kbd> | <kbd>Ctrl Alt T</kbd> |
| New terminal | <kbd>⌘ T</kbd> | <kbd>Ctrl Shift T</kbd> |
| Open the closed tab again | <kbd>⌘ ⇧ T</kbd> | <kbd>Ctrl Alt Shift T</kbd> |
| Split right, split down | <kbd>⌘ D</kbd>, <kbd>⌘ ⇧ D</kbd> | <kbd>Ctrl Shift D</kbd>, <kbd>Ctrl Alt D</kbd> |
| Review changes | <kbd>⌘ ⌥ G</kbd> | <kbd>Ctrl Alt G</kbd> |
| Open a file by name | <kbd>⌘ P</kbd> | <kbd>Ctrl Shift P</kbd> |
| Go to a declaration in the file | <kbd>⌘ ⇧ O</kbd> | <kbd>Ctrl Shift O</kbd> |

The settings (<kbd>⌘ ,</kbd> or <kbd>Ctrl ,</kbd>) list all of them and change them. What you choose is in `~/.killerwhale/settings.toml`, together with the other settings. You can edit that file, too: a change counts as soon as you save it.

## Your data

Everything is on your computer, in `~/.killerwhale` or in the folder that `KILLERWHALE_HOME` names. killerwhale never reads or sends the tokens of your agents, and it does not log terminal output or prompts.

By itself, killerwhale uses the network for four things, and for a fifth one when you turn it on:

- the list of its own releases on GitHub, once a day, and at a start when the last answer is a few hours old, or when you ask it to, to tell you about a new version. Nothing about you is sent and nothing is downloaded. `new_versions = false` below `[window]` in the settings turns this automatic question off
- pictures of repository owners from GitHub
- the state of your pull requests, asked with your own `gh` while the window is in front
- your plan limits, which the programs of the agents ask their providers for
- backups of your settings, encrypted with a password that only you know, to a git repository that you choose

Pictures from the web in a Markdown file are loaded only when you click "Load" or turn them on in the settings.

Computer use needs your permission. On macOS the window asks for it under "Permissions for computer use" in the command palette. Password managers are refused, and password fields are never read.

## Development

```bash
cargo build -p kw && cargo run -p kw-gui    # the window with a debug build
cargo nextest run --workspace               # all tests
cargo clippy --workspace --all-targets -- -D warnings
```

- [Architecture](docs/architecture.md): how it is built, on one page, and where to read more
- [Open decisions](docs/decisions.md): what was chosen while building, and why
- [Orca parity](docs/orca-parity.md): what is ported, what differs, and why
- [Agentic workflow](docs/agentic-workflow.md): the checks that run on every change
- [Contributing](CONTRIBUTING.md): issues are welcome, pull requests from outside are not accepted
- [Releases](docs/releasing.md): how to publish one
- [AGENTS.md](AGENTS.md): the rules for everybody who changes code here, people and agents

## License

[MIT](LICENSE). Work of others is listed in [NOTICE.md](NOTICE.md).
