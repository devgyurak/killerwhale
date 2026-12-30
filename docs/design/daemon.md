# Daemon

In short:

- One daemon per data folder owns all terminals and data. The command `kw` and the window are its clients.
- Closing a client never ends an agent. After a crash the terminals can go on where they were.
- `kw-term` runs the programs, and libghostty in the daemon keeps their screens.

## One per data folder

- The folder is `KILLERWHALE_HOME`, or `~/.killerwhale`.
- A file lock decides which daemon owns it, and only its holder replaces the socket.
- The kernel releases the lock however the daemon ends.

## Start

Clients start it when it is not running. It leaves the session of whoever started it, runs in `/` with a clean environment, and writes errors to `daemon.log`. It never writes terminal output or prompts there.

## End

- `kw daemon stop` is refused while terminals run, unless forced.
- A forced stop or a signal, as when the computer shuts down, saves every screen and ends every program first. They are marked like after a crash, so that they can go on.

## Crash

- Screens that changed are saved every 30 seconds.
- After a crash, sessions that were running are marked `Interrupted` and can be restarted in their last folder, with the old output above.
- A terminal whose agent ignored the end of the daemon and still runs is not restarted, and the error names the process: two agents would work on the same files. The same goes for its conversation in a new terminal, also when its own one is closed since. The daemon forgets that when it ends. <!-- sync: crates/kw-core/src/session.rs::SessionState -->

## Connections

- Each starts with a greeting that carries the protocol version, <!-- sync: crates/kw-app/src/api.rs::PROTOCOL=2 --> so a client of another version is told what to do.
- The greeting and the request to end never change, so every version of `kw` can end every daemon. A newer client speaks protocol 1 to an older daemon, which only sends states it knows, while a newer daemon still refuses older clients that would not know its new state. Against protocol 1, work in the background is shown as working, because that protocol has no separate state for it.
- A daemon of the same protocol version that is older all the same answers a request it does not know with fixed words, by which the client knows that it has to be restarted. <!-- sync: crates/kw-ipc/src/lib.rs::UNREADABLE --> After that it carries requests one at a time, or one stream: a terminal, the state after every change, or the watched files that changed. <!-- sync: crates/kw-app/src/api.rs::Request -->
- A watch stream belongs to its connection and ends with it, and the daemon notices a client that leaves also while nothing changes: the input thread wakes a quiet watch without waiting for a tick. The watch answer names paths that were left out, so the client can poll those while the rest stay watched. The watch itself resolves its paths again about every 30 seconds, and every two seconds while a path is unreadable or to check that the descriptor reserve still holds; on Linux a queue overflow wakes its receivers at once.

## Access

- The folder is `0700` and the socket `0600`.
- On Linux the user of the peer is checked too.
- A path too long for a socket moves it to `/tmp/killerwhale-<uid>/`.

## Hooks of agents

At its start the daemon adds our hooks to the settings of installed agents, on a thread of its own because the login shell can be slow: [agents.md](agents.md#hooks-that-are-added-by-themselves).

## Reads never wait for git

Changes to workspaces happen one at a time; readers see the state as of the last one.

## Staying awake

- While an agent in one of our terminals works, and for a minute after, the computer does not fall asleep. <!-- sync: crates/kw-app/src/awake.rs::LINGER -->
- An agent waiting for background work counts as working for this.
- `kw awake off|agents|always`, the right end of the status bar, and `stay_awake` in `[agents]` of `settings.toml` change that. An agent whose last report is more than two hours old stops keeping the computer awake even if its state still says it works, waits for background work or has background doubt, unless an unchanged title still shows work. One that worked when it was heard last counts for two more hours, and one that has never told what it does keeps nothing awake. <!-- sync: crates/kw-app/src/awake.rs::SILENT -->
- The daemon runs `caffeinate` on macOS and `systemd-inhibit` on Linux, which end with it however it ends, and tries again later, less and less often, when they fail. <!-- sync: crates/kw-host/src/power.rs::SystemPower --> It says that the computer is kept awake only once that program was still there at a second look, since a refused one ends at once.
- `KILLERWHALE_AWAKE_WITH` names another program that does it.
- The screen may turn off.
- On Linux a closed lid does not put it to sleep either.
- A Mac still sleeps then, which only a setting of the whole system could prevent.

A terminal gets `KILLERWHALE_SESSION`, `KILLERWHALE_CLI`, `KILLERWHALE_HOME`, and inside a workspace `KILLERWHALE_WORKSPACE`, `KILLERWHALE_WORKSPACE_PATH`, and `KILLERWHALE_PORT`.

## Terminals

- `kw-term` runs four threads per terminal: reader, screen, writer, waiter.
- Queues are bounded, so output that arrives faster than it is processed slows the program instead of filling memory.
- The daemon's libghostty state is authoritative and answers the queries programs send.
- A title or program report carries the foreground group and time sampled by the reader around the terminal read, and the terminal tests check that the title time lies between starting the program and receiving the notice; when the group changed, an unmarked title is held only from the after group for a later scan when the before group is unknown or the agent's, while a marked title tries both groups, a title belonging to no agent clears title-only working evidence, while a marked title of the agent's own kind tries both sampled groups, the reader only passes sampled notices on, and an unstable report reaches only an agent in front through either sampled group, including a dead leader's living members, with a fallback to the already in-front agent when an unreadable leader has no seen members, or waits; a title applies only to the agent whose own group, or a same-kind descendant's group under a wrapper, is in front except when the terminal cannot name a group, while a title through a transparent relay applies when its inner terminal's foreground group is the agent's, prefetched per session before the terminal and agent locks are taken when a relay is in the front group, from the process information without a subprocess for our own user and from ps for another user, and skips ps for a process that has ended, with an unknown start time kept in the cache so locked paths never fall back to a live lookup, and agents in other applications' terminals are not attached; an unmarked title after a return is held only for the agent's own group by its own timestamp and claimed by a later scan while its group stays in front, unless a newer title or leaving the foreground drops it, and a shell-like title that matches a folder is allowed as resting, and a marked title arriving from an agent already known in front applies even if its timestamp is older than the process start, as does one for an agent with an unknown start time.
- A client gets a snapshot of that state and then the same bytes, with no gap between them.
- A client that falls too far behind is cut off and attaches again.
- Ending a terminal sends a hangup to every process group of its session, which includes jobs in the background such as a server an agent started, and kills what remains after 3 seconds, including jobs that were started while the session was ending.
- When the system does not list the programs, it is asked again, for up to 30 seconds. <!-- sync: crates/kw-term/src/lib.rs::LONGEST_UNKNOWN -->
- Programs that left the session (`setsid`) and jobs in the background of a shell that ended by itself are not touched. They count as running in their folder.
- What a client types goes only to the run of the terminal it is attached to; bare Escape and Ctrl-C are told apart so Ctrl-C settles an idle background wait while Escape only closes what is open.
- After a restart the new program does not get it.
- `kw terminal attach` removes the questions programs ask from what it shows (`kw_term::WithoutQueries`).
- The terminal around it would answer them a second time.
- Folders a program reports are dropped when they contain control characters. When it is told to end, it puts the terminal back first, after two seconds also while that terminal takes no more output. <!-- sync: crates/kw/src/attach.rs::PATIENCE -->
- Children start with the variables a desktop gives every application (`kw_core::environment`), and the login shell adds the rest. macOS gives applications no `LANG`, so the daemon starts with the language of the user, or with `en_US.UTF-8`.
- On Linux it is `C.UTF-8` when the desktop sets none. <!-- sync: crates/kw-host/src/language.rs::missing_language -->
- What the terminal or agent that happened to start the daemon had set, Orca included, does not reach them.
- A session belongs to the workspace that contains the folder it was started in.
- Links in that folder are resolved once, at the start, so a link that changes later, or takes the place of the folder, does not move the session.
- A folder that is moved while the terminal runs takes it along when a workspace has the new place.
- The workspace is worked out again after every change, so a terminal started before its project was added is not lost.
- No terminal can start in a workspace that is being removed, and one that is starting already blocks the removal.
