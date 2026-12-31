# Daemon

In short:

- One daemon per data folder owns all terminals and data. The command `sr` and the window are its clients.
- Closing a client never ends an agent. After a crash the terminals can go on where they were.
- `kw-term` runs the programs, and libghostty in the daemon keeps their screens.

## One per data folder

- The folder is `SEIREN_HOME`, or `~/.seiren`. `KILLERWHALE_HOME`, the name of before 0.2.0, counts when the first is not set. Two that name different folders are refused. <!-- sync: crates/kw-ipc/src/folder.rs::DataFolder -->
- A file lock decides which daemon owns it, and only its holder replaces the socket.
- The kernel releases the lock however the daemon ends.

## The old folder

Before 0.2.0 it was `~/.killerwhale`. The first start with no daemon and no window on it moves it, with the worktrees in it. <!-- sync: crates/kw/src/moving.rs::settle -->

1. Both locks are taken, so nobody uses it meanwhile. When a daemon or a window runs, the old folder stays in use until a later start. `sr hook` never moves anything.
2. A mark is written into the folder. Then the folder and a link to it change places in one step of the system, so at no time is there nothing under the old name: `git worktree prune` never finds a worktree missing, and nobody can begin a new folder there. A disk that cannot do that keeps the old name. When something stops the move, the next start sees the mark and does the rest. A file of the user with the name of the mark is never touched; then nothing is moved. <!-- sync: crates/kw-ipc/src/folder.rs::rename -->
3. The link stays at `~/.killerwhale`. Terminals and agents that outlived their daemon, build folders, and repositories still know that name.
4. Paths in the database change, in one transaction. On a disk that ignores letter case, the folder counts in every spelling, and so does a home that has another name by a link. Only fields that have a path do, never what somebody has written. <!-- sync: crates/kw-core/src/moving.rs::FIELDS -->
5. git is told the new place of each worktree, of others of the same repository that are deeper in the folder, and of the submodules in them. `git worktree repair` is not used: it leaves the submodules out, and empties a file in place, at which moment a `git gc` would forget the worktree. A folder whose entry in the repository belongs to another worktree is left alone. On a disk that cannot exchange two files in one step nothing is written, because git may change the same file: it goes on with the link, and this is tried again at each start. A repository that is not there may be on a disk that is away, or gone for good. That does not hold up the move: the note `worktrees-to-follow` stays, `daemon.log` says once which they are, and it is tried again at every start until git knows them all. Until then they need the link. Git has no lock for its own `git worktree move`, so the new link and the old one change places in one step, and when what comes out is not what we have read, it goes back. Only a kill between these two steps, while somebody moves the same worktree with git, leaves a wrong link; `git worktree repair` in the worktree mends it. Worktrees that somebody has made inside a submodule or a clone in a worktree of ours are not followed, and need the link for good. <!-- sync: crates/kw-git/src/moved.rs::follow_worktree -->

6. The mark becomes the record `moved-from-killerwhale`, which stays. This is done before step 5, and both locks are given back then, because git may take long. A folder that was never moved gets the note `usual` with its first daemon or window. Only these tell our folder from one that somebody has made under that name: when both folders have data and the new one has neither, the old one is used, and otherwise an older version that runs once more changes nothing. <!-- sync: crates/kw-ipc/src/folder.rs::now -->

The key of automatic backups is found under the old name until another one is kept, in a folder that was moved. The window lets its own `sr` move the folder first, however long that takes, and then waits up to 30 seconds for that of somebody else, after which it says so. <!-- sync: crates/kw-ipc/src/folder.rs::lock_window -->

There is no way back to a version before 0.2.0: it says that the link is not its own folder, and changes nothing.

A step that fails is written to `daemon.log` and tried again at the next start, and the daemon starts all the same. A `~/.seiren` without our data does not hide the old folder. An empty one is in nobody's way. When something else is in it, also when that is only a `settings.toml`, the old folder stays in use and `daemon.log` says so. Without an old folder, one with something in it that is not from us belongs to another program: every command and the window say so, and nothing is written there. It is ours with one of the notes, when `daemon.lock` names a process, or when it has only what `sr hooks`, a window, or a daemon on a full disk leave, or the settings that the user has put there. This goes by the names, so a folder of another program with nothing but one of these names is taken for ours. <!-- sync: crates/kw-ipc/src/folder.rs::is_foreign --> A link in place of the folder is refused as well, and one that `SEIREN_HOME` names is never moved.

## Start

Clients start it when it is not running. It leaves the session of whoever started it, runs in `/` with a clean environment, and writes errors to `daemon.log`. It never writes terminal output or prompts there.

## End

- `sr daemon stop` is refused while terminals run, unless forced.
- A forced stop or a signal, as when the computer shuts down, saves every screen and ends every program first. They are marked like after a crash, so that they can go on.

## Crash

- Screens that changed are saved every 30 seconds.
- After a crash, sessions that were running are marked `Interrupted` and can be restarted in their last folder, with the old output above.
- A terminal whose agent ignored the end of the daemon and still runs is not restarted, and the error names the process: two agents would work on the same files. The same goes for its conversation in a new terminal, also when its own one is closed since. The daemon forgets that when it ends. <!-- sync: crates/kw-core/src/session.rs::SessionState -->

## Connections

- Each starts with a greeting that carries the protocol version, <!-- sync: crates/kw-app/src/api.rs::PROTOCOL=2 --> so a client of another version is told what to do.
- The greeting and the request to end never change, so every version of `sr` can end every daemon. A newer client speaks protocol 1 to an older daemon, which only sends states it knows, while a newer daemon still refuses older clients that would not know its new state. Against protocol 1, work in the background is shown as working, because that protocol has no separate state for it.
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
- `sr awake off|agents|always`, the right end of the status bar, and `stay_awake` in `[agents]` of `settings.toml` change that. An agent whose last report is more than two hours old stops keeping the computer awake even if its state still says it works, waits for background work or has background doubt, unless an unchanged title still shows work. One that worked when it was heard last counts for two more hours, and one that has never told what it does keeps nothing awake. <!-- sync: crates/kw-app/src/awake.rs::SILENT -->
- The daemon runs `caffeinate` on macOS and `systemd-inhibit` on Linux, which end with it however it ends, and tries again later, less and less often, when they fail. <!-- sync: crates/kw-host/src/power.rs::SystemPower --> It says that the computer is kept awake only once that program was still there at a second look, since a refused one ends at once.
- `SEIREN_AWAKE_WITH` names another program that does it, and so does `KILLERWHALE_AWAKE_WITH` during 0.2.x.
- The screen may turn off.
- On Linux a closed lid does not put it to sleep either.
- A Mac still sleeps then, which only a setting of the whole system could prevent.

A terminal gets `SEIREN_SESSION`, `SEIREN_CLI`, `SEIREN_HOME`, and inside a workspace `SEIREN_WORKSPACE`, `SEIREN_WORKSPACE_PATH`, and `SEIREN_PORT`. During 0.2.x it gets each of them, except the folder, with `KILLERWHALE_` as well. The folder is left out, because somebody who sets the old name in a terminal means another one, and that has to be noticed.

## Terminals

- `kw-term` runs four threads per terminal: reader, screen, writer, waiter.
- Queues are bounded, so output that arrives faster than it is processed slows the program instead of filling memory.
- The daemon's libghostty state is authoritative and answers the queries programs send.
- A client gets a snapshot of that state and then the same bytes, with no gap between them.
- A client that falls too far behind is cut off and attaches again.
- Ending a terminal sends a hangup to every process group of its session, which includes jobs in the background such as a server an agent started, and kills what remains after 3 seconds, including jobs that were started while the session was ending.
- When the system does not list the programs, it is asked again, for up to 30 seconds. <!-- sync: crates/kw-term/src/lib.rs::LONGEST_UNKNOWN -->
- Programs that left the session (`setsid`) and jobs in the background of a shell that ended by itself are not touched. They count as running in their folder.
- What a client types goes only to the run of the terminal it is attached to; bare Escape and Ctrl-C are told apart so Ctrl-C settles an idle background wait while Escape only closes what is open.
- After a restart the new program does not get it.
- `sr terminal attach` removes the questions programs ask from what it shows (`kw_term::WithoutQueries`).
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
