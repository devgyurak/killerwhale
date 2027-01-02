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

- Each starts with a greeting that carries the protocol version, <!-- sync: crates/kw-app/src/api.rs::PROTOCOL=3 --> so a client of another version is told what to do.
- The greeting and the request to end never change, so every version of `kw` can end every daemon. A newer client speaks protocol 1, 2, or 3 to an older daemon, which only sends answers and states it knows, while a newer daemon still refuses older clients that would not know its new answer or state. Against protocol 1, work in the background is shown as working, because that protocol has no separate state for it; path-filtered look requests and fixed-set class queries fail with the restart message because protocol 1 does not have them, and protocol 1 and 2 pull request answers have no state revision so the client asks for a fresh state after them. Protocol 1 and 2 daemons do not store the reminder and walk progress with the look, so a walk or put-off list survives a restart only with a protocol 3 daemon.
- A daemon of the same protocol version that is older all the same answers a request it does not know with fixed words, by which the client knows that it has to be restarted. <!-- sync: crates/kw-ipc/src/lib.rs::UNREADABLE --> After that it carries requests one at a time, or one stream: a terminal, the state after every change, or the watched files that changed. A review note through `ReviewAgent` must name its worktree and is refused without one, and the old review flag on a plain prompt is refused instead of skipping the worktree check. <!-- sync: crates/kw-app/src/api.rs::Request -->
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
- The reader looks up which process group is in front right before and right after each read. Every title or program report from that read carries both groups, and a title also carries the time of the read. <!-- sync: crates/kw-app/src/ports.rs::TerminalNotice -->
- When both groups are the same, the title or report goes to the agent in front with that group. When the terminal cannot name a group, a report goes to the newest agent of the terminal. A title changes the state of the agent that the last look saw in front, or else of the newest one, but its words are not shown as a name, because nobody knows who wrote them.
- When the group changed during the read, a report goes to the agent in the first of both groups that has one, and otherwise waits. A title with the agent's own mark tries both groups. One without a mark is kept only for an agent in the second group, and only when the first group is unknown or belongs to that agent, too.
- A program that an agent starts can write a title and end before the terminal is read. The group of the agent is in front again by then, so a title without a mark counts as that of an agent that rests without one, until it writes the next. Nothing tells the two apart.
- A title that belongs to no agent, or that a program clears, takes away the work that only an earlier title had shown: the agent is unknown after [30 minutes of silence](agents.md#long-silence).
- The time and the group of the last title are saved with the terminal, so that the scan that finds an agent later can still give it a title it wrote before. A terminal that is started again begins without all three. <!-- sync: crates/kw-core/src/session.rs::Session -->
- The group in front is also read before a key is sent, because the program may end from that key: Escape and Ctrl-C then still reach the agent that had them.
- Behind a relay such as `script`, an agent runs on another terminal. Which group is in front there is read before the tables of terminals and agents are locked, and kept for that terminal. It is read when any group around a read was that of the relay. Only terminals that a relay made itself count: agents in terminals of other applications are not attached, also when the application was started behind a relay.
- On macOS that comes from the process information of the kernel for programs of our user, and from `ps` only for those of others. A program that has ended is not looked up with `ps`.
- Which agent a title belongs to, and what is read from it: [agents.md](agents.md#names-from-the-title).
- A client gets a snapshot of that state and then the same bytes, with no gap between them.
- A client that falls too far behind is cut off and attaches again.
- Ending a terminal sends a hangup to every process group of its session, which includes jobs in the background such as a server an agent started, and kills what remains after 3 seconds, including jobs that were started while the session was ending.
- When the system does not list the programs, it is asked again, for up to 30 seconds. <!-- sync: crates/kw-term/src/lib.rs::LONGEST_UNKNOWN -->
- Programs that left the session (`setsid`) and jobs in the background of a shell that ended by itself are not touched. They count as running in their folder.
- What a client types goes only to the run of the terminal it is attached to; bare Escape and Ctrl-C are told apart so Ctrl-C settles an idle background wait while Escape only closes what is open. For a review note the live folder is resolved to the expected worktree by the same git-aware ownership rule as a scan, including plain folders, unregistered nested repositories, and unlisted worktrees, and the worktree folder identity must be verifiable, before the lock. Under the same lock that queues the paste, the same live folder and process, the agent still in front, not asking something, the empty input line, and nobody having typed meanwhile are checked, and before Enter the folder, process, front, cached ownership and folder identity, and line are checked under the lock, with ownership also resolved before it. The paste bytes carry the same guard into the terminal writer, which checks the harness process and start time, recipient, live workspace ownership against the cached workspace list and folder identity without running git, and bracketed paste mode again before each write chunk, checks cancellation and expiry after the guard and before every write, drops an expired or cancelled queued write before writing its first byte, returns whether the complete paste was written, was rejected, or failed partway, writes a partial bracketed paste's missing closing marker before any later input and keeps running for later input after a recoverable write timeout, reporting the partial result and releasing the pending count before the marker is written while direct keys are refused until it is out. The prompt sends Enter or clears the note only on a complete paste; the paste bytes are reserved in the input draft while in flight so user typing stays after them, a rejected paste rolls that reservation back, and a partial paste or one whose writer result is not known in time leaves the input line unknown until the user clears it with Enter, Ctrl-U or Ctrl-C (also in its kitty encoding, which clears the draft too) or restarts the terminal, refusing automated sends and reporting that text may have partly reached the terminal; a clearing key queued during the paste leaves the line clear once the closing marker and key arrive. A writer timeout before any byte is a rejection and keeps the line clear. Ordinary prompts do not need a readable process start time; only a review note binds its harness process and start time. A prompt outside a worktree check releases the user's permit while its paste waits for the writer, so a cancellation or a setting changed meanwhile is not blocked. The window starts an agent with notes in two requests: one creates and returns the terminal, which it shows at once, and one delivers the notes to that terminal, waiting while the harness is alive but has not reported yet and starting the ten-second retry time again once activity becomes known. CancelStartNotes, the window's Cancel, closing the window, quitting, or the client connection dropping takes back notes that have not been typed yet and wakes the delivery; the server watches the connection while it waits and drops a reply nobody can receive. A start with notes that failed after its terminal started normally returns the session together with the failure so the window keeps the running terminal and the notes; only a failure saying the daemon ended a verified-idle untouched terminal closes its tab and offers the start dialog again. The sessions lock is released while waiting for that result, and a bounded wait cancels the write when the program does not read. The program must have bracketed paste enabled, so newlines in the note do not submit lines before Enter. So a note is never joined with a half-written prompt, sent to another process that came in front, or sent after the agent moved elsewhere.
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
