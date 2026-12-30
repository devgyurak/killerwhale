# Architecture

killerwhale is a daemon that owns terminals and data, and clients that talk to it: the `kw` command and the window, `killerwhale`. Closing a client never ends an agent. The daemon is the only writer of stored data.

```text
 window                    kw command      agents, through hooks and kw
          \                    |                    /
           +-------- Unix socket (kw-ipc) ---------+
                               |
                            daemon
                               |
     +-----------+-------------+-------------+--------------+
     |           |             |             |              |
 terminals      git         storage     processes      agent programs
 (kw-term)   (kw-git)     (kw-store)    (kw-host)       (kw-agents)
```

## Where to read what

Begin with this page, then read the one about what you change. Each begins with its points in short.

| Page | Tells |
| --- | --- |
| [Daemon](design/daemon.md) | Start, end, crash, the socket, and how terminals run |
| [Workspaces](design/workspaces.md) | Which workspace a folder belongs to, how worktrees are made, removed, and brought back |
| [Agents](design/agents.md) | How agents are recognized, started, asked, resumed, and exchanged, and their limits |
| [Orchestration](design/orchestration.md) | Coordinators, workers, tasks, mail, and subagents |
| [Source control](design/source-control.md) | Changes, commits, and pull requests |
| [Conflicts, checks, and going back](design/conflicts.md) | Merges that are tried out, tests the daemon runs, and files as they were before a turn |
| [Costs and scores](design/costs.md) | What agents have used, and how good their work was |
| [Classes](design/classes.md) | The class diagram |
| [All worktrees](design/overlay.md) | What all worktrees have changed, in one view |
| [Window](design/window.md) | Layout, settings, shortcuts, sidebar, dialogs, and measurements |
| [Languages of the window](design/languages.md) | Which language it has, what stays English, and how texts are added |
| [While you were away](design/absence.md) | What has happened while the user was away, and how they are told |
| [Terminals in the window](design/window-terminals.md) | Drawing, input methods, keys, search, and links |
| [Files, editor, and review](design/editor.md) | Files, language servers, unsaved text, and notes about changes |
| [Backup of the settings](design/backup.md) | Encrypted copies in a git repository |
| [Computer use](design/computer-use.md) | Reading and operating other applications |
| [Packages](design/packages.md) | What users get, and how releases are made |
| [Open decisions](decisions.md) | What was chosen while building, and why |

Two more: [what was taken over from Orca](orca-parity.md), and [how changes are checked](agentic-workflow.md).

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
| `kw-core` | core | Which workspace a folder belongs to, names, removal rules, git output parsing, session records, what is known about agents (command lines, events, titles, limits, subagents), the board of agents that work together, and what the window looks like |
| `kw-app` | app | `Workspaces`, `Sessions`, `Agents` and `Teams` services, the `Engine` that answers requests, the request and reply types, and the ports the adapters implement |
| `kw-git` | adapter | Runs the user's `git`: worktrees, inspection before removal, snapshots, source control |
| `kw-store` | adapter | JSON documents in SQLite, written in one transaction per change, and the file with the settings |
| `kw-classes` | adapter | Reads classes, their members, and their relations out of source code with tree-sitter |
| `kw-host` | adapter | File system, the files of a worktree with search and trash, running processes, saved screens, clock, random ids, keeping the computer awake |
| `kw-term` | adapter | A program on a pseudo-terminal, with its screen kept by libghostty |
| `kw-agents` | adapter | The agent programs: which run and where, starting them through the login shell, their hooks, and their plan limits |
| `kw-desktop` | adapter | Reads and operates the windows of other applications, in a program of its own |
| `kw-lsp` | adapter | Speaks with language servers, and starts and ends them |
| `kw-vault` | adapter | Encrypts the settings with a password, and keeps the key of automatic backups in the keychain of the system |
| `kw-ipc` | adapter | Unix socket between the daemon and its clients: server, client, framing, and where the socket is |
| `kw` | bin | The `kw` command and the daemon in one program, and `kw-computer`, the helper for computer use |
| `kw-gui` | bin | The window, `killerwhale`: projects and agents beside the terminals they run in. `killerwhale --draw` draws one SVG file without a window |

## Site

`site/` is the landing page and the documentation as a web page, built with Astro. It is not a crate, and nothing in the product depends on it.

- `npm run sync` in `site/` copies its documentation from `README.md`, `docs/`, and `crates/kw/src/guide.md`, so every page has one source. Do not edit the copies: git ignores them. `dev`, `build`, and `check` run it first.
- `site/scripts/sync-docs.mjs` finds the sections of `README.md` by their headings. When one is renamed there, rename it here too. It stops at pictures and links it cannot take along.
- The window on the landing page is a demo written by hand in `site/src/components/Window.astro` and `site/src/scripts/window.ts`. It runs nothing, and does not follow the real window by itself.
- The site and `README.md` call the product Seiren, while the program, its packages, `kw`, and the pages in `docs/` still say `killerwhale`. Both say so beside the download. `npm run sync` puts the new name into the pages that it copies from there, except in code and addresses. The demos show the new name as well, also in the message about a conflict, which the program still begins with the old one. Commands, addresses, and folders keep the old name everywhere, because only that works. The one exception is the command for Homebrew, which names the cask `seiren`: `scripts/listings.py` still writes `killerwhale`, and has to write the new one before a release puts this site online.
- The buttons for the download lead straight to the packages of the version in `Cargo.toml` (`site/src/release.ts`). The names of the files stand in `Landing.astro`, and the release puts the site online only when all of them are there. Older versions are on the page of the releases on GitHub.
- The logo on the site is the one in `assets/logo/seiren`, black and white. `Logo.astro` and the documentation read it from there, and `npm run sync` copies the icons for browsers, so there is no second drawing to change.
- The board of issues (`Board.astro`, #112) and the preview of what agents publish (`Preview.astro`, #48) are not in the program. Each is marked as planned on the page. Take the mark away only when the feature is in a release.
- The waves are drawn by `site/src/scripts/voices.ts`. They only accompany the text, stand still with reduced motion, and make no sound. The scripts of the page share one document, so a new `data-` name must not be one that `window.ts` looks for.
- The address of the site is `https://killerwhale.devgyurak.com`. All links begin at the root of the domain, so it cannot live in a folder of another site.
- The site is dark until the reader chooses otherwise. The landing page and the documentation keep that choice in one place.
- The film in `README.md` and on the site is the window itself with a made-up project, drawn without a screen. `cargo run -p kw-gui --example film -- <folder>` draws its pictures, and `node scripts/film.mjs <folder>` in `site/` makes `film.mp4`, `film.webm` for browsers without H.264, `film.webp` for GitHub, and `film.jpg` from them. It needs ffmpeg, `img2webp`, and `playwright-core` with its Chromium, which is no dependency of the site (the script says how to install both). Make it anew when the window looks different.
- The four files of the film belong together, and `assets/readme/.film.json` has the checksum of each. When `film.mjs` is interrupted while it puts them in place, or only some of them are taken back from git, `npm run sync` says so and stops. The next run of `film.mjs` puts it right. Runs that end at the same time leave the film of one of them.
- A browser that has neither format gets the picture and a sentence, and no button.
- `news`, `worktrees`, `merges`, `waiting`, `conflict`, and `rewind-dark` in `assets/readme/` are cut from the pictures of the same example. All of them follow one made-up change, so what one shows has to fit the others.
- `agents`, `classes`, `editor`, `pull-request`, and `review` are cut from what tests of `kw-gui` leave with `KW_GUI_SHOTS` and `KW_GUI_DARK`: `graph`, `classes`, `problems`, `pull-request`, and `note`.
- A shared link shows `site/public/share.png`, or `share-ko.png` for the Korean page. Both are pictures of `site/scripts/share.html` in a browser window of 1200 × 630, the second with `#ko`. The page draws its waves by itself, with one in orange as at the top of the landing page. Take them again when the logo, the colors or the first line of the landing page, or the picture of the merge order changes.
- The stop gate does not build the site. Run `npm test`, `npm run check`, and `npm run build` in `site/` after changing it. The build fails when a link of the site to itself leads nowhere, also after a heading of `README.md` got another name. CI does all three.
- A release puts the site online, as built by its CI: the Worker of Cloudflare in `site/wrangler.jsonc` serves the files at `killerwhale.devgyurak.com`. Nothing else does by itself, so the site always describes a version that people can download. The way by hand in [Releasing](releasing.md) is only for when that job fails.

## Workspace settings

Create these together with the first crate. `lint_crates.py` requires the lints below. The toolchain is 1.100.1 from `rust-toolchain.toml`.

`libghostty-vt` is built from source with Zig. `scripts/setup_zig.sh` downloads the pinned version, checks its hash, and links it at `.tools/zig`. Run it once per checkout. Git is kept from finding our repository while the library is built (`.cargo/config.toml`), because the library would take a tag of ours for its own and stop.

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

What was chosen while building, with the reasons, is in [open decisions](decisions.md). New ones go there, in the table of their subject.
