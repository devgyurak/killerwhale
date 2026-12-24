# Architecture

killerwhale is a daemon that owns terminals and data, and clients that talk to it: the `kw` command and the window, `killerwhale`. Closing a client never ends an agent. The daemon is the only writer of stored data.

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
| `kw-store` | adapter | JSON documents in SQLite, written in one transaction per change |
| `kw-classes` | adapter | Reads classes, their members, and their relations out of source code with tree-sitter |
| `kw-host` | adapter | File system, the files of a worktree with search and trash, running processes, saved screens, clock, random ids, keeping the computer awake |
| `kw-term` | adapter | A program on a pseudo-terminal, with its screen kept by libghostty |
| `kw-agents` | adapter | The agent programs: which run and where, starting them through the login shell, their hooks, and their plan limits |
| `kw-lsp` | adapter | Speaks with language servers, and starts and ends them |
| `kw-ipc` | adapter | Unix socket between the daemon and its clients: server, client, framing, and where the socket is |
| `kw` | bin | The `kw` command and the daemon in one program |
| `kw-gui` | bin | The window, `killerwhale`: projects and agents beside the terminals they run in |

## Daemon

- **One per data folder.** The folder is `KILLERWHALE_HOME`, or `~/.killerwhale`. A file lock decides which daemon owns it, and only its holder replaces the socket. The kernel releases the lock however the daemon ends.
- **Start.** Clients start it when it is not running. It leaves the session of whoever started it, runs in `/` with a clean environment, and writes errors to `daemon.log`. It never writes terminal output or prompts there.
- **End.** `kw daemon stop` is refused while terminals run, unless forced. A forced stop or a signal, as when the computer shuts down, saves every screen and ends every program first. They are marked like after a crash, so that they can go on.
- **Crash.** Screens that changed are saved every 30 seconds. After a crash, sessions that were running are marked `Interrupted` and can be restarted in their last folder, with the old output above. <!-- sync: crates/kw-core/src/session.rs::SessionState -->
- **Connections.** Each starts with a greeting that carries the protocol version, <!-- sync: crates/kw-app/src/api.rs::PROTOCOL=1 --> so a client of another version is told what to do. The greeting and the request to end never change, so every version of `kw` can end every daemon. After that it carries requests one at a time, or one stream: a terminal, or the state after every change.
- **Access.** The folder is `0700` and the socket `0600`. On Linux the user of the peer is checked too. A path too long for a socket moves it to `/tmp/killerwhale-<uid>/`.
- **Reads never wait for git.** Changes to workspaces happen one at a time; readers see the state as of the last one.
- **Staying awake.** While an agent in one of our terminals works, and for a minute after, the computer does not fall asleep. <!-- sync: crates/kw-app/src/awake.rs::LINGER --> `kw awake off|agents|always` and the right end of the status bar change that. One that worked when it was heard last counts for two more hours, because a tool can run that long without a word, and one that has never told what it does keeps nothing awake. <!-- sync: crates/kw-app/src/awake.rs::SILENT --> The daemon runs `caffeinate` on macOS and `systemd-inhibit` on Linux, which end with it however it ends, and tries again later, less and less often, when they fail. <!-- sync: crates/kw-host/src/power.rs::SystemPower --> It says that the computer is kept awake only once that program was still there at a second look, since a refused one ends at once. `KILLERWHALE_AWAKE_WITH` names another program that does it. The screen may turn off. On Linux a closed lid does not put it to sleep either. A Mac still sleeps then, which only a setting of the whole system could prevent.

A terminal gets `KILLERWHALE_SESSION`, `KILLERWHALE_CLI`, `KILLERWHALE_HOME`, and inside a workspace `KILLERWHALE_WORKSPACE`, `KILLERWHALE_WORKSPACE_PATH`, and `KILLERWHALE_PORT`.

## Workspaces

- **Ownership.** `kw_core::project::owner` is the only rule that maps a folder to a workspace: the innermost registered workspace whose canonical path contains it. A worktree whose folder was deleted counts only when nothing else contains the folder. A folder whose spelling has changed only in letter case since the last look is matched by asking the system. <!-- sync: crates/kw-app/src/engine.rs::owner_in --> See [subfolder recognition](orca-parity.md#subfolder-recognition).
- **Creating.** git makes a worktree while nothing is locked, because a checkout hook may start a terminal in it or ask `kw` something. Its place is reserved until then. <!-- sync: crates/kw-app/src/workspaces.rs::Reserved -->
- **One owner.** A folder that is a worktree of a known repository belongs to that repository, also when it was added as a folder project before or after.
- **Freshness.** Agents create worktrees themselves. When git says that a folder belongs to a worktree of a known project that is not listed, the project is read again before the folder gets an owner. The same happens when the folder of a deleted worktree was made again as an ordinary part of the repository around it, also when the worktree belonged to another project. A worktree that has the place of one that was moved is told apart by its folder, so it does not get the id of the other.
- **Removal.** Facts are gathered right before removing, and when something could not be checked, removal is refused and no confirmation helps. A terminal counts in the workspace it was started in and in every one its programs are in. What a program prints about its folder does not count, because any program can print that. Programs outside our terminals count, too, except `kw` with one of its commands and shells that wait at their prompt. A shell runs loops and `source` itself, so only its terminal tells: at the prompt it takes single keys. One that does not edit lines, such as `dash`, always counts. <!-- sync: crates/kw-app/src/ports.rs::TerminalUse --> The folder of a program of another user (`sudo`) is secret. In one of our terminals it may be anywhere, so that terminal counts in every workspace and removing any of them needs a confirmation. It is not ended with a workspace that nothing else of it is in, because it probably does something unrelated. Outside our terminals the folder of the nearest readable parent counts. One without such a parent is not seen: nearly every service of the system is like that, and nothing could be removed if all of them counted. Confirming the loss of running programs ends the terminals of the workspace first, and those with a program in its folder. One that comes after that is not ended and stops the removal, and a terminal cannot remove the worktree it is in. Programs outside our terminals are never ended: while one still runs there, removal is refused, names its process id, and cannot be confirmed. A folder that no longer holds the worktree it was registered as, such as another repository created in its place, is refused as well. That is checked before the move and again at the new place. Before anything is deleted the worktree is moved aside, and programs are looked for there once more, because one may have started since the first look. It is also compared with what the user confirmed, down to size and times of every changed, untracked, and kept ignored file, so a file saved meanwhile stops the removal. A program that has a file open can still save into it after that look; what it changed then stays on disk and is reported, and an archive brings it back. <!-- sync: crates/kw-git/src/ignored.rs::Seen --> With submodules the comparison comes just before the move, because git cannot read them elsewhere. After a permanent removal the branch is deleted, too, if the default branch has all of it and nothing uses it. A folder that is not there (deleted, or on a disk that is not mounted) needs a confirmation of its own. Then only the entry in git goes: when the folder is back by then, nothing in it is touched. git keeps the repositories of its submodules with that entry, so their loss is confirmed on its own. A folder that another repository, or a link to another worktree, has taken over by now counts as not there, although git goes on listing it. <!-- sync: crates/kw-core/src/removal.rs::Blocker -->
- **Moved worktrees.** A workspace is the folder and not its path. After `git worktree move` it keeps its id, and with it its terminals, layout, and ports; ended terminals start again in the new place, also when their shell went to its folder through a link. Terminals that run take the folder their shell is in along, also when something new was made in the old place. A worktree whose folder is gone is still meant by its old path, and by every path below it. A removal says where the user saw the worktree, and nothing is removed when it is somewhere else by now: they may mean what took its place. <!-- sync: crates/kw-core/src/project.rs::reconcile --> A folder is recognized by its number and the time it was made. Where a file system does not tell that time, a moved worktree is a new workspace.
- **Bare repositories.** All their checkouts are linked worktrees, so each of them can be archived and restored, the last one too. <!-- sync: crates/kw-app/src/workspaces.rs::project_of -->
- **Paths of worktrees** are compared as the file system spells them, because git lists a macOS folder such as `café` or one in Hangul in the other Unicode form. A folder that is gone cannot be asked for its spelling, so on macOS its name counts in any Unicode form, and in any letter case when its volume makes no difference between them, with `ß` and `ss` as the same name like on the volume. The same comparison tells whether another worktree or project is inside of a folder that is to be removed: another project may still know it by an older spelling. What the volume said while the folder was there counts, because its disk may be gone, too. <!-- sync: crates/kw-git/src/lib.rs::listed_as -->
- **Archive.** The default way to remove. `kw-git` stores the index and the working tree as two commits under `refs/killerwhale/archive/<id>` without touching the user's index, then moves the worktree aside, compares it with the snapshot once more, and deletes it. Ignored files such as `.env` stay on disk in that folder, `.<name>.archived-<hash>` next to the original place. So do files git may not bring back as they were, because a filter, an encoding, or a line end rule changes their bytes, or because they are closed to others (`converted.rs`). New content of a file that others cannot open never gets into git, whose objects everybody can read who can read the repository; in a worktree that is itself closed to others that is every new content, while folders above it do not count; restoring puts them in the place of what git checked out. If somebody has deleted that folder, the rest is restored and the user is told. One that somebody else made at that place is told apart by its inode and time of creation, <!-- sync: crates/kw-core/src/archive.rs::Folder --> and a copy of the right one, as from a backup, by a file in it: discarding the archive leaves it alone, and restoring asks to move it away. A sparse checkout comes back with its patterns, <!-- sync: crates/kw-core/src/archive.rs::Sparse --> and changed files outside of them are part of the archive. One that was staged there and also on disk comes back staged only; `git show :<file>` prints it. The archive is dropped only after everything in it was found in the restored worktree. Ignored folders that can be rebuilt are deleted and reported, <!-- sync: crates/kw-git/src/ignored.rs::REBUILDABLE --> unless somebody cloned a repository into them, bare ones included. They need the tag of a cache in them, which Cargo and Python tools write. Files that cannot be deleted are reported. A failed removal keeps the archive unless the worktree is back in its place. When a crash cut the removal off before git forgot the worktree, restoring moves the whole worktree back. Restoring recreates both without running the checkout hook, which could write over them, and can be repeated if it was interrupted. Until everything is in place only the user can open the folder, because git writes private files with the usual permissions first. A note in the common git folder says that a restore has begun. An interrupted restore goes on only with that note, and as long as every file there comes from the commit or the snapshot. A file that already exists again with other content gets the kept one next to it as `name.archived`. Nested repositories that are not ignored, submodules, hidden changes, and operations in progress cannot be stored, so they block archiving.

## Terminals

- `kw-term` runs four threads per terminal: reader, screen, writer, waiter. Queues are bounded, so output that arrives faster than it is processed slows the program instead of filling memory.
- The daemon's libghostty state is authoritative and answers the queries programs send. A client gets a snapshot of that state and then the same bytes, with no gap between them. A client that falls too far behind is cut off and attaches again.
- Ending a terminal sends a hangup to every process group of its session, which includes jobs in the background such as a server an agent started, and kills what remains after 3 seconds, including jobs that were started while the session was ending. When the system does not list the programs, it is asked again, for up to 30 seconds. <!-- sync: crates/kw-term/src/lib.rs::LONGEST_UNKNOWN --> Programs that left the session (`setsid`) and jobs in the background of a shell that ended by itself are not touched. They count as running in their folder.
- What a client types goes only to the run of the terminal it is attached to. After a restart the new program does not get it.
- `kw terminal attach` removes the questions programs ask from what it shows (`kw_term::WithoutQueries`). The terminal around it would answer them a second time. Folders a program reports are dropped when they contain control characters. When it is told to end, it puts the terminal back first, after two seconds also while that terminal takes no more output. <!-- sync: crates/kw/src/attach.rs::PATIENCE -->
- Children start with the variables a desktop gives every application (`kw_core::environment`), and the login shell adds the rest. What the terminal or agent that happened to start the daemon had set, Orca included, does not reach them.
- A session belongs to the workspace that contains the folder it was started in. Links in that folder are resolved once, at the start, so a link that changes later, or takes the place of the folder, does not move the session. A folder that is moved while the terminal runs takes it along when a workspace has the new place. The workspace is worked out again after every change, so a terminal started before its project was added is not lost.
- No terminal can start in a workspace that is being removed, and one that is starting already blocks the removal.

## Agents

Supported: Claude Code, Codex, Grok, Pi, Gemini, OpenCode, Cursor, and Copilot. <!-- sync: crates/kw-core/src/agent/catalog.rs::AgentKind -->

- **An agent is a process.** `Agents` looks at the running processes every two seconds, or once a minute while no terminal of ours runs and no client watches, and recognizes agents by program or package name, from the arguments as the program got them. A prompt that is called like a service (`codex -- serve`) or a folder with a space in its name does not hide one. A process is known by its number and the time it began, so a later process with the same number is another agent. What cannot be found out right now is asked again at the next look. The terminal follows from the terminal session of the process, the workspace from the folder it was in when we first saw it, which is where it was started: no system tells an earlier one. It changes only when that folder is moved, with its worktree or alone; then the process tells where it is now. A script that starts the agent is followed to it, so the folder is the one of the agent and not of the script, also when the script becomes the agent (`exec`) or starts another one later. Between two of them it is the folder of the script. A shell script may also start it through programs nobody knows, as in `caffeinate -i claude`: what is in the process group of the script is still the agent, and what has a group of its own was started for a task. Once a process has reported something through a hook we know which one is the agent, and what it starts is not followed. A `claude -p`, which only prints an answer, is never taken for it, and neither is a shell script around one until it starts an agent to talk to. An agent with a name we do not know shows itself by its first hook, because shells have none. An agent that an interpreter runs looks like a script until it has reported itself: until then it is taken for being where another agent of its kind is that it has started, while that one runs. When such a process gets another command line, its folder is read again. When git cannot tell right now, the last known workspace stays and it is asked again, less and less often. An agent that has none yet, below a folder with a `.git` file of its own, as worktrees have, stays without one until git has answered: the workspace around it may be the wrong one. Neither comes from an environment variable or from comparing the folder with the root, so it does not matter who started the agent, from which shell, or how deep in a repository.
- **Which ones are shown.** Every agent in our terminals, also outside every workspace, except runs that only print an answer (`claude -p`). What such a run reports does not change the agent that has started it. In other terminals all agents that have a terminal; those outside every workspace are shown as unregistered. Background runs of other tools are left out. An agent started by another agent is part of that one, until that ends.
- **Status.** Four sources, best first: hooks, reports through the terminal (OSC 7501), the terminal title, and the fact that it runs. <!-- sync: crates/kw-core/src/agent/status.rs::Source --> A lesser source is believed after two minutes of silence of the better one. A question that hooks reported stays open until the tool call or dialog that asked goes on, the turn ends, or the title shows work again after it rested. Other tools and subagents work on meanwhile, and several may ask at once. A prompt the user writes ends all of them, because no dialog can be open then. Prompts agents write themselves do not: they are told apart by how they begin, with the list of Orca. One that begins with an element that is not on it is taken for the user's, but ends no question. <!-- sync: crates/kw-core/src/agent/hook.rs::OWN_ELEMENTS --> The end of a turn ends the questions of subagents, too, unless it lists work that goes on. Codex never lists any, and would otherwise look busy forever. <!-- sync: crates/kw-core/src/agent/status.rs::Call --> Connections to artifacts that Claude Code keeps open all session are not work, and neither are the members of a team, which are listed as running for as long as the team exists. <!-- sync: crates/kw-core/src/agent/hook.rs::AMBIENT --> What nobody has told us is shown as unknown, never as idle. Not every end is reported, so a question also ends when the title shows work again or when the user pressed Escape or Ctrl-C and nothing followed, and work ends when the title rests. Work nobody has reported on for 30 minutes becomes unknown, and so does a question in another application. A question in our terminals stays.
- **Starting.** `kw agent start` runs the agent from the login shell, so it is found the way the user finds it, and leaves a shell behind when it ends. The prompt is an argument and never part of a script. The shell gets the command with `-lic`, so a startup file that replaces the shell (`exec tmux`) loses the agent. `kw` waits up to 10 seconds for the agent and warns when none appears.
- **Reporting.** Claude Code gets its hooks and status line with `--settings`, Pi an extension with `-e`. This lasts for one run and touches no file of the user. The other agents have no such option.
- **Hooks for all runs.** `kw hooks install` adds entries to the user's own settings of Claude Code, Codex, Grok, Gemini, and Pi, and `kw hooks remove` takes exactly those out again. A file nobody has touched since gets its old content back to the letter. In one that was changed, only the hooks are written anew, without lists that are empty then. Links are followed and never deleted: a file of ours behind one is emptied, files that cannot be parsed and a Pi extension of somebody else are refused, and `backups/` keeps the file as it was without our entries, one copy for each place, because an agent can have several folders (`CLAUDE_CONFIG_DIR`, `PI_CODING_AGENT_DIR`). Two changes at the same time wait for each other. A file that changes while it is edited is left alone, except in the moment between the last look and the replacement, which no system can close. Codex runs them only after the user trusts them with `/hooks`; we do not write that trust ourselves.
- **What a hook does.** It runs `kw hook <agent>`, which passes short fields of the event to the daemon and always succeeds. It gives up after a second when the daemon does not answer, which applies the events of one process in the order they came all the same. It never starts a daemon. When `kw` is gone, the installed command does nothing.
- **Resuming.** The daemon stores the conversation id. A terminal that was cut off with the daemon continues its agent's conversation when it is restarted. An agent that never told which one it had, as those without hooks, starts anew. `kw agent resume` does the same in a new terminal.
- **Prompts.** The first line of the latest prompt is kept in memory only. What is typed goes to whatever is in front, so a prompt is typed only while the process group of the agent is in front in its terminal, and never while it waits for an answer, because Enter would answer it. Both are checked again between the paste and Enter, and both go to the same run of the terminal: when it was restarted in between, Enter is not pressed. An agent that has not told what it is doing may be asking something, so that needs `--unsure`. So does one known only by a title that looks the same while it asks, as those of Claude Code and Pi do, unless its hooks have reported before, its title shows work, and that title would also show rest, and one known only by OSC 7501, which any output can contain. Codex, OpenCode, and Pi can lose an Enter. They get a second one if nothing happens. Neither Enter is pressed when somebody has typed since the paste: it would submit their text, too. The second one is also left out after a command such as `/model`, which may have opened a list. An editor the agent itself has opened cannot be told from the agent. <!-- sync: crates/kw-app/src/prompts.rs::Prompts -->
- **Limits.** Claude Code tells its limits through the status line, which then shows the one in the user's own settings. A status line in the settings of a project is not run in agents we start, because only Claude Code knows whether the user trusts that project. Codex is asked through `codex app-server` every five minutes while it runs. We never read or send tokens, so limits of the other agents are not known.

## Orchestration

A coordinator splits an objective into tasks, and workers do them and report. Both are ordinary agents in terminals. `kw guide` prints what they need to know, and nothing schedules by itself: the coordinator starts every worker.

- **The board** holds runs, tasks, workers, mail, and decisions. <!-- sync: crates/kw-core/src/orchestration/board.rs::Board --> All rules are in `kw-core`, and `Teams` stores a change before anybody sees it. A change happens completely or not at all.
- **Tasks** wait until the tasks they come after are completed, and wait again when one of those is reopened. <!-- sync: crates/kw-core/src/orchestration.rs::TaskState --> One task has one worker, and one terminal one task, also when two ask at the same moment.
- **Workers** get their task as their first prompt. <!-- sync: crates/kw-core/src/orchestration.rs::WorkerState --> Each works in a new worktree, a given one, or the folder of the caller, or it is an agent that ran already. Workers can start workers, four levels deep. <!-- sync: crates/kw-core/src/orchestration/board.rs::MAX_DEPTH=4 --> One that is stopped before its terminal exists gets that terminal ended as soon as it opens.
- **Who may do what.** The coordinator and the user may do everything. A worker decides only about tasks split off below its own and about workers started below it. <!-- sync: crates/kw-core/src/orchestration/board.rs::Charge --> It cannot close the run, or settle, stop, or answer what others do. That also holds for its terminal after its report, unless the user or somebody in that terminal makes it the coordinator with `kw run use`. The terminal that led the run before is not told. A worker reports and asks to the one that started it, and when that one has ended, to the next one above. A decision can be made by nobody in a terminal of its run. This prevents mistakes and is no security boundary: every program of the same user can claim to be any terminal.
- **Reports** count only from the terminal of the worker. The first one stays. The brief contains the id of the worker, so repeating an old report cannot finish a newer task. A worker that seemed to be gone can still report. When somebody else has tried since, or the task was settled, the coordinator gets the report as a message.
- **Silence proves nothing.** A worker that shows no sign for a minute after its terminal opened becomes unconfirmed, and one that rests for 15 seconds without a report or a question is reported as stalled. Both keep their task. Only an agent that is really gone frees it. After three workers in a row vanished the task has failed. <!-- sync: crates/kw-core/src/orchestration/board.rs::MAX_LOSSES=3 -->
- **After a restart of the daemon,** a crash or not, workers are cut off and keep their task. Restarting their terminal continues the conversation.
- **Mail** stays unread until the program that fetched it says that it was printed. What a worker had not read when it ended is reported to the coordinator. A mailbox takes 1000 unread messages, and reports always. <!-- sync: crates/kw-core/src/orchestration/mail.rs::MAX_UNREAD=1_000 --> An agent that rests is told that it has mail, by a prompt of one line, never while it works, asks the user something, or somebody is typing in its terminal. That is checked again together with Enter: nothing can be typed in between. It is told again after ten minutes, or when more arrives. Bodies are not typed, so mail cannot be cut in half or look like the words of the user.
- **Decisions** are questions only the user can answer. Their task waits, and the first answer stays.
- **Ending.** `kw worker stop` ends only terminals that were started for the task. Worktrees and branches of workers stay.

### Who works for whom

`kw_core::graph` builds one tree per run and per agent: coordinator, workers, the workers they started, and the subagents each agent started itself. <!-- sync: crates/kw-core/src/graph.rs::Node --> `kw agent tree` prints it for a project, and the Agents tab of the window draws it.

Subagents are known from the hooks of Claude Code and Codex. <!-- sync: crates/kw-core/src/agent/crew.rs::CrewEvent --> No event names the parent of a subagent, so it is matched with the tool call of the same kind that came before it. When more than one of them could have made that call, the parent is shown as unknown instead of guessed. A subagent that was stopped is known only when the next list of its main agent no longer has it. Agents that an agent starts as programs are found by their processes; one of the same kind counts as a program of its own when it leads another process group. Such a program belongs to the workspace of its own folder, which can be another project. The subagents are kept in memory only: they end with the daemon.

## Source control

`Look` requests show the changes of one worktree and change nothing; `Edit` requests work with them. <!-- sync: crates/kw-app/src/working_trees.rs::WorkingTrees -->

- **Reading.** Every look asks git again, nothing is cached in the daemon. Reading never writes the index, so it does not get in the way of an agent that uses git at the same time. A version that could not be read is an error and never shown as an empty file.
- **What is compared.** Staged with the last commit, the working tree with what is staged, or both with a commit. `Since` compares with the commit where the branch left its base, and includes what is not committed. Submodules appear as the commit they are at, links as where they lead. Clean filters and text conversions of git are not applied to the file on disk.
- **Limits.** 1000 files per area, files up to 10 MiB, and comparisons up to 6,000,000 bytes and 120,000 lines per side. What is left out is counted or named. <!-- sync: crates/kw-core/src/source_control.rs::MOST_FILES --> <!-- sync: crates/kw-core/src/diff.rs::compare -->
- **One change at a time.** Changes to the same worktree wait for each other. Fetch and push do not, because they touch neither files nor index. A worktree is not removed while one runs, and a daemon that ends waits for them. While another program holds the index we try again for three seconds.
- **Discarding.** Checked for all files before the first one is touched: each must be as the user saw it, no link may lead out of the worktree, nothing else may be in the place of a deleted file, and repositories inside are never deleted. What is staged stays. <!-- sync: crates/kw-git/src/source_control.rs::SystemGit::check_discard -->
- **Conflicts.** git takes a staged file for a solved one, so staging refuses files with conflicts, and marking them as solved is a request of its own.
- **Commit, pull, push.** With the user's hooks and settings, and without a terminal: git cannot ask for a password there. Pull merges when the user has not chosen another way, because a merge changes no commit. The first push makes the branch follow the remote one. Nothing here rewrites commits or pushes by force.

A plain folder has no source control here, also when it lies in a repository.

## Classes

A diff class by class: which classes, members, and relations are new, gone, or different. <!-- sync: crates/kw-core/src/classes.rs::compare --> `kw classes` prints it, and the review of changes draws it instead of the lines when the user switches to it. "Classes" at the top of the window goes there directly.

- **Languages.** Java, Kotlin, C#, TypeScript and JavaScript, Python, C++, Rust, and Go. <!-- sync: crates/kw-classes/src/lib.rs::Language --> Each has its own rules for names, packages, and imports. Code of a file outside of every class stands in a class for the file.
- **Only what the source says.** Relations come from declarations: supertypes, fields, parameters, and results. A name that cannot be traced to one class is listed as unresolved, and no line is drawn for it. Calls inside of a body are not followed. Files that cannot be parsed completely are named.
- **A process of its own.** The daemon starts `kw read-classes` for each question. <!-- sync: crates/kw/src/classes.rs::ClassProcess --> The memory is given back with its end, and a parser that crashes on some file takes no terminal with it. It runs with less priority and at most four threads, one question at a time, and is ended after 60 seconds. Nothing is kept between two questions.
- **Both sides.** Before and after are read from git and from the disk, each file that stayed the same only once. <!-- sync: crates/kw-git/src/sources.rs::SourceFile -->
- **Limits.** 30,000 files, those nearest to the changes first, files up to 1 MiB, and 300 classes, changed ones first. What is left out is counted, except for files that are too large. <!-- sync: crates/kw-core/src/classes.rs::MOST_CLASSES=300 -->
- **Picture.** Supertypes stand above, wide rows are divided, and lines from one class share their way. <!-- sync: crates/kw-core/src/classes/layout.rs::arrange --> A changed class lists its changed members and counts the others. A click on a class or a member goes to its lines. Any class can be found by name and shown with what is around it, also when nothing has changed. What the picture leaves out is said above it. <!-- sync: crates/kw-gui/src/classes.rs::ClassView -->
- **When it is read.** Only while somebody looks at it, again when the working tree changes, and then with a pause of at least two seconds, or five times as long as the last answer took. <!-- sync: crates/kw-gui/src/classes.rs::PAUSE -->

## Files

`Files` requests list, read, find, and change the files of a workspace, with or without git. <!-- sync: crates/kw-app/src/files.rs::WorkFiles --> Paths begin at the root of the workspace.

- **Looking.** The client names the folders and files it shows, with the marks they had, and gets only what is different. A mark comes from the size, times, and number of a file, so nothing is read for one that stayed the same. No file system watcher runs: it would follow whole repositories for the few files that are visible. <!-- sync: crates/kw-app/src/api.rs::FileAsk -->
- **Saving** compares the file on disk with the one the text began with, and writes nothing when somebody else has changed it. A deleted file comes back only when the user saves it, not by itself, and never in a worktree that is gone. The file is written in place, so its mode, links, and watchers stay; when that fails, the old content is put back. <!-- sync: crates/kw-host/src/tree.rs::DiskTree -->
- **Text** is UTF-8 up to 10 MiB, with its mark at the beginning and its line breaks kept. <!-- sync: crates/kw-core/src/text.rs::LARGEST_FILE --> A file with other bytes can be read but not changed, because saving would lose them.
- **Nothing outside.** Links are followed for reading only. Whatever they lead to outside of the workspace is never written, moved, or deleted. The same holds for the data of git, and for folders with another workspace in them.
- **Finding.** Names and text are looked for in the files that git does not ignore, with four threads. <!-- sync: crates/kw-host/src/search.rs::THREADS=4 --> Worktrees of the same project inside of the workspace are left out: they are other copies of the same files. A search ends after 2000 matches, after 15 seconds, or when the next one begins. In a copy of the sources of Orca (27,916 files) the names take 0.1 s, a search 0.6 s, and both 17 MB. `cargo run --release -p kw-host --example measure -- <folder> <text>` measures it.

## Window

- **Layout.** Each workspace has its own tabs, in groups that share the window as splits within splits. <!-- sync: crates/kw-core/src/layout.rs::Node --> A tab is shown once. Every terminal of the workspace has a tab, also one an agent or `kw` has started, which does not come to the front by itself.
- **Kept by the daemon.** How the window looked is one document. <!-- sync: crates/kw-core/src/ui.rs::Ui --> The layout, the commit message, the notes, and the unsaved text of an archived workspace stay until the archive is discarded. A document nobody can read any more is replaced by an empty one, because the window has to open. A damaged layout is repaired.
- **A client like any other.** The window has no data of its own. One thread follows the state of the daemon and keeps only the newest one, each terminal has a reader and a writer, and every request has a thread, so the window never waits. <!-- sync: crates/kw-gui/src/link.rs::Backend --> It starts the daemon once. When the daemon is stopped later, the window says so, keeps what it knew, and starts it only when the user wants that.
- **Terminals** get the snapshot and then the bytes, and keep their own libghostty state for drawing. Only the terminals in front and the eight seen last have one; the others are opened again when somebody looks. <!-- sync: crates/kw-gui/src/shell.rs::MOST_HIDDEN=8 --> Output is taken in portions, so a flood does not keep the window from answering keys. Lines that did not change are not shaped again. The terminal decides in which cell a letter is, never the font: some fonts call Korean letters one cell wide. <!-- sync: crates/kw-gui/src/terminal.rs::is_in_cells -->
- **Typing Korean.** The input method of macOS marks a syllable while it is written, or replaces the letter it has just written, or, right after a switch from English, hands over single letters. All three give whole syllables: it can read back what was typed last, a letter it replaces is erased in the program when that has it already, and single letters are put together here. <!-- sync: crates/kw-gui/src/hangul.rs::add --> The last syllable is shown at the cursor and sent with the next key, a click, a paste, or when the terminal loses the keyboard. It goes along when the view of a terminal is made anew, but not into a program that was started again. Places in the text are counted from the first letter ever written, so those that the input method remembers stay right. <!-- sync: crates/kw-gui/src/terminal.rs::Writing --> Such letters go through the input method also when a program wants every key for itself.
- **Several terminals side by side.** The buttons at the right end of the tabs, the menu of a tab, and keys open a terminal beside or below. A tab that is dropped near an edge of a terminal goes there, and one dropped in the middle becomes a tab of that group. <!-- sync: crates/kw-gui/src/panes.rs::edge_at -->
- **Colors and fonts** of terminals come from the user's Ghostty settings, which are only read. Everything around them is ours: warm graphite or paper, hairlines, and one orange that means "this needs you" and nothing else. Every state has its own shape, too. <!-- sync: crates/kw-gui/src/theme.rs::Palette -->
- **Sidebar.** Projects, their worktrees, and the agents in our terminals, each with the icon of its harness beside its state. <!-- sync: crates/kw-gui/src/assets.rs::icon_of --> The icons have the color of the text, because a color of a brand could be taken for a signal. A right click renames a session, on its row or on its tab; the name the user gives counts before what the agent or the program tells. Agents in terminals of other applications are not shown in the window; `kw agent list` and the checks before a removal know them. One that works outside of all projects is shown where its terminal belongs, and below all projects when that belongs to none.
- **Status bar.** On the left the plan limits of each harness, then how many agents wait, are done, or work, and on the right whether the computer stays awake.
- **Groups.** A group is a name such as "Work", made with a right click in the sidebar. Projects are dragged onto it, or put there with their menu or `kw project group <project> <name>`. The daemon keeps the name with the project. <!-- sync: crates/kw-core/src/project.rs::group_name --> Projects without a group come first. Projects and groups stand in the order the user has dragged them into, which belongs to the look of the window, as do groups that are empty; new ones come last. The keys for the next workspace follow the order on the screen and leave out what is closed.
- **Pictures of owners.** The daemon reads from the remotes of a repository who owns it, without passwords that an address may contain; a fork with the name of its `upstream` counts as that one. <!-- sync: crates/kw-core/src/forge.rs::Forge --> For repositories on github.com the window asks `https://github.com/<owner>.png` with `curl`, which is the only thing it takes from the network, and keeps the picture for a week in `avatars` in the data folder. <!-- sync: crates/kw-gui/src/faces.rs::from_github --> Everybody else has the first letter of the owner or project, and a plain folder has the sign of a folder.
- **Agents tab.** Trees of who works for whom in the project, with subagents below who started them. A dashed line means that nobody has told who did. <!-- sync: crates/kw-gui/src/graph.rs::place -->
- **Files** stand in a panel on the right, which also has the search and the changes. The window looks at the folders that are open and at the files in tabs, about every two seconds and only in the selected workspace. <!-- sync: crates/kw-gui/src/files.rs::Files --> Folders with nothing but one folder in them share a row. <!-- sync: crates/kw-core/src/explorer.rs::rows --> Deleting puts something in the trash without a question; when there is none, it is deleted for good only after one. Files below it that are not saved are saved before, and nothing is deleted when that fails.
- **Editing.** A file has one text, also when it is in several places of the window. What was typed is given to the daemon half a second later, with the version it began with, so it is there again after a restart, and what an agent wrote meanwhile is noticed. <!-- sync: crates/kw-core/src/buffer.rs::Buffer --> New content on disk is shown at once when nothing is unsaved. Otherwise both stay, and the user compares, reloads, overwrites, or goes on. Saving without being asked is off at first. While a file is moved or deleted, nothing writes it. <!-- sync: crates/kw-gui/src/editor.rs::FileView --> Files with unsaved text and the sixteen seen last stay in memory. <!-- sync: crates/kw-gui/src/open_files.rs::MOST_CLEAN=16 --> The window does not close without the daemon while text is unsaved, unless the user gives it up.
- **Language servers.** Files are checked, completed, explained, and formatted by programs that speak the language server protocol. <!-- sync: crates/kw-lsp/src/client.rs::Client --> The list is chosen: <!-- sync: crates/kw-core/src/languages.rs::TOOLS --> rust-analyzer, typescript-language-server, Biome, ESLint, basedpyright or pyright, Ruff, gopls, clangd, sourcekit-lsp, and the servers for shell, JSON, YAML, CSS, and HTML. Biome and ESLint only run in projects that have set them up.
  - *Which program.* Only what the user has installed and finds in their terminal. Nothing is downloaded, and no program is taken from the project itself. The line below the text says what is missing or what has failed. <!-- sync: crates/kw-gui/src/languages.rs::Installed -->
  - *How many.* They are children of the window with a process group of their own, because some take gigabytes. One works for a whole monorepo where it can. Six run at most, the one used least lately makes room, and one that no open file needs ends after five minutes. <!-- sync: crates/kw-gui/src/languages.rs::MOST_SERVERS=6 --> One that crashes starts again when the user goes on after a rest, three times at most.
  - *What agents write.* Servers hear which files have changed, from the same looks at git that the changes use, so a file is asked about again when an agent has changed what it depends on. <!-- sync: crates/kw-gui/src/languages.rs::touched -->
  - *Places.* The editor counts letters and most servers UTF-16 units. <!-- sync: crates/kw-lsp/src/positions.rs::convert --> Problems found in an older text move along with what was typed since then.
  - *Trying one.* `cargo run -p kw-lsp --example ask -- <folder> <file> <language> <program>` shows what a real server answers and how long it takes.
- **Changes** stand in the same panel, and in a view that compares all of them in one list. git is asked only for the selected workspace and only while one of the two is visible: every two seconds, every fifteen when the window is in the background, and less often where git is slow. <!-- sync: crates/kw-gui/src/trees.rs::pause --> A file is compared when somebody scrolls to it, on another thread, and again when its stamp changes. The stamp comes from the blob ids and from the size and times of the file on disk, so nothing is read for it. <!-- sync: crates/kw-core/src/source_control.rs::stamp --> A look that failed is said and never shown as a tree without changes. The three views opened last stay ready while they have a tab. <!-- sync: crates/kw-gui/src/shell.rs::MOST_REVIEWS=3 -->
- **Notes** about lines are written below them: with a click or a drag on the line numbers, or for the change the user stepped to. They belong to the version in the working tree, so commits take none, and neither does a staged version with newer changes. All notes of a worktree go to one of its agents, or to a new one, as text in Orca's form. <!-- sync: crates/kw-core/src/notes.rs::describe --> They are gone once the agent has them, and stay when it refused. A note that is still being written is kept when its view is closed or the application quits. Line numbers do not follow later changes of the file, as in Orca. <!-- sync: crates/kw-gui/src/notes.rs::Notes -->
- **Colors of code** come from tree-sitter for a chosen set of languages. Other files are shown without colors. <!-- sync: crates/kw-gui/src/syntax.rs::language -->
- **Questions of a run** that only the user can answer are counted in the status bar and answered in a dialog. Nothing is chosen at first, so Enter alone never answers. <!-- sync: crates/kw-gui/src/questions.rs::Question -->
- **Notifications** of the system tell about agents in our terminals that ask, failed, or are done, and about questions of a run, but only while the window is in the background and what waits has lasted two seconds. <!-- sync: crates/kw-gui/src/news.rs::SETTLES --> A worker that is done is no news, because its coordinator hears of it. They name the agent and the workspace and never contain a prompt or output, and they go away when nothing waits there any more. macOS shows them only for an app in a bundle.
- **Ending.** A shell the user leaves with success closes its tab. Everything else stays with its last screen, to be restarted or closed, and so does a shell nobody has typed into in the window, because a script may still read it. Closing the tab of a shell that waits at its prompt with nothing in the background ends it at once. When something runs, or the system does not tell, the user is asked first. <!-- sync: crates/kw-app/src/sessions.rs::close_terminal --> `kw terminal close` does the same and wants `--force` instead.
- **After the daemon has ended,** by a crash, a stop, or a restart of the computer, tabs, folders, and the old output are still there. A shell, and an agent that has told its conversation, starts again below its old output as soon as its tab is shown. An agent that has not told it would start anew, so it waits. When several agents ran side by side in a terminal, the one started last goes on. <!-- sync: crates/kw-core/src/agent.rs::cut_off_in --> It is tried once; after that, and for every other command, there is a button. <!-- sync: crates/kw-gui/src/shell.rs::bring_back -->
- **Dialogs** have the keyboard for themselves. Shortcuts of the window do nothing meanwhile, and nothing that happens behind them takes the keyboard away. An answer that arrives after its dialog was closed never touches the next one; a failure is then told above the terminals. In those that can appear while the user types, Enter does nothing before they have chosen the button with Tab, which works half a second after the dialog has appeared. Arrows choose nothing there, because programs in terminals use them. <!-- sync: crates/kw-gui/src/dialogs.rs::needs_choice -->
- **One window** for each data folder, because two would undo what the other one has changed. <!-- sync: crates/kw-ipc/src/endpoint.rs::lock_window -->
- **Tests** draw into a picture without a screen, so they never open a window. With `KW_GUI_SHOTS=<folder>` they leave the pictures there, and with `KW_GUI_DARK=1` also those of the dark theme. Tests that count requests fail then, because new colors make the window ask again.
- **Trying it out.** `cargo run -p kw-gui --example hidden` opens a real window that is never shown and takes no focus. `cargo run --release -p kw-gui --example measure` measures time and memory against a real daemon in a temporary home, without a screen; build `kw` with `--release` before.

### Measurements

`measure 40` on an Apple computer with 15 cores that had other work to do, 2026-12-24. The window draws without a screen, so what the graphics driver needs for a real one comes on top.

| What | Result |
| --- | --- |
| Daemon started and window ready | 75 ms |
| Memory after the start | Window 76 MiB, of which about 60 MiB were given back during the rounds below (by whom was not looked into); daemon 4 MiB |
| 64 MiB of output into a terminal that is shown | 0.5 s. The window did not answer for 45 ms at most |
| 20 terminals with full history | Window 31 MiB, daemon 153 MiB, which is less than 8 MiB for each |
| The same opened and closed 40 times | Memory after closing stays level: window 24 to 26 MiB, daemon 10 to 28 MiB |
| Longest time the window did not answer while showing terminals with full history | 71 ms, and below 2 ms in half of the turns |
| One quiet terminal | The daemon uses 0.2 % of one core |

## Workspace settings

Create these together with the first crate. `lint_crates.py` requires the lints below. The toolchain is 1.100.1 from `rust-toolchain.toml`.

`libghostty-vt` is built from source with Zig. `scripts/setup_zig.sh` downloads the pinned version, checks its hash, and links it at `.tools/zig`. Run it once per checkout.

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

Agents implement the recommended option first and record it here. Report them to the user all at once when the project is complete.

| Decision | Recommended option implemented now, and why |
| --- | --- |
| Terminal library | Only `libghostty-vt`, the public C API for terminal state. Drawing and input are ours. The full `ghostty.h` is internal to the Ghostty macOS app and changes without notice |
| Rust binding for libghostty | `libghostty-rs` pinned to a git commit, because its published release cannot build the library from source. Move to a release when one can |
| Removing a worktree | Archive by default, so it can be brought back. Orca deletes. Permanent deletion needs a confirmation per kind of loss |
| Archived places | The path and ports of an archived worktree stay reserved, so restoring does not collide |
| Ports | Ten ports per worktree from 41000, so dev servers of parallel worktrees do not collide |
| Ignored files of archived worktrees | Kept on disk next to the original place, because git cannot store them. Only build and test folders with the tag of a cache are deleted. `node_modules` stays, because nothing tells whether somebody has patched a package, and a restored worktree works at once |
| Restoring without the checkout hook | The hook ran when the worktree was created, and could overwrite what the archive brings back |
| Commits of a worktree without a branch | Permanent deletion puts them on a new branch, `detached-<name>-<commit>`, as Orca does. When that fails nothing is deleted; Orca deletes and shows the command that recovers them. Commits the user has reset away before are only in the reflog of the worktree and go with it, as with `git worktree remove` and in Orca. git may delete them at its next cleanup |
| Data folder | `~/.killerwhale` on both systems, like the agents' own folders. One place to look at, back up, or delete |
| Starting the daemon | Any client starts it on demand. No login item or system service is installed |
| Hooks in the user's settings | Only with `kw hooks install`. Orca installs them by itself. Agents started from killerwhale report without it |
| Limits without tokens | Orca reads the agents' tokens and calls the providers. We only use what the agents tell, so some limits stay unknown |
| Agents in other terminals | All that have a terminal are shown, those outside every workspace as unregistered. Removing a workspace cannot pull the folder away from them |
| Prompts to silent agents | Refused unless `--unsure` is given. Without hooks nobody can say whether Enter would allow something |
| Titles that end a question | A title that rested and shows work again counts as an answer, because hooks tell about it only after the work. A program that prints two such titles while a question is open could fake that |
| Interrupting background work | After Ctrl-C an agent that still has work in the background stays "working", because the interrupt ends only the turn |
| Codex trust | Left to the user. Orca writes the trust hashes itself |
| One kind of split | Splits of tab groups, as in VSCode and Zed. Orca has tab groups and, within a tab, panes that are split again, which are two ways to do the same |
| Coordinators | A terminal coordinates one open run at a time, and coordinating another releases the first. Mail then always has one reader |
| A worker that cannot start | Its task has failed and is tried again only with `--retry`, as in Orca, because the reason rarely goes away by itself |
| Mail | Agents are only told that there is mail, and fetch it with `kw mail check` |
| Who may decide | Workers only about what is below their own task, and nobody in a run answers a question for the user. Names of terminals are believed, because programs of the same user can do everything the user can |
| Subagents after a restart | Not stored. They end with their agent, and a restarted agent tells about new ones |
| Notifications | On, without a setting of our own: both systems have a switch for each app. Not sent while the window is in front, as in Orca |
| Terminals that were cut off | Shells and agents with a conversation start again when their tab is shown, as Orca does for its panes. Not all at once, because many agents would start that nobody needs now. Commands such as `make deploy` wait for the user, because running them twice may do harm |
| Ending a terminal | Everything of its session ends, servers in the background included. They would keep ports and the folder otherwise |
| Clipboard | A program in an attached terminal may write the clipboard (OSC 52), as in Ghostty, but not read it |
| Discarded changes | Gone after a confirmation, as in Orca. A copy would have to be kept and cleaned up somewhere |
| Rewriting commits | No button amends, rebases, or pushes by force. The terminal is there for that |
| Class diagram | Relations of declarations only, for eight languages, with rules after `draftsman` but parsers of our own. Read anew for each question in a short process, without a cache: a few seconds for the largest repositories, and no memory in between |
| Saving files | In place, as Orca and VSCode do. A new file in the place of the old one would survive a power failure, but lose links and some attributes |
| Files with other encodings | Read only. Orca saves them as UTF-8 after a question, which loses the bytes it could not read |
| Editor | The one of `gpui-component`: tree-sitter colors, folding, find and replace, several cursors, and wrapping. An own one would take much longer without being better at first |
| Languages with colors | 23 that `gpui-component` has a grammar for and that are common. Each one makes the program larger |
| Language servers | On at first, with a command that turns them off. Like in every editor, some run code of the project, such as build scripts and lint rules. The agents beside them do that anyway |
| Which languages are checked | 14 tools for the languages that are common in projects with agents. The user installs them, as for Zed or Neovim. VSCode downloads them, which would run programs nobody has chosen |
| Unsaved text | Kept by the daemon in the document of the window, as Orca does in its session. A deletion of the worktree has to be confirmed with `--lose unsaved-files`, and an archive keeps it |
| Watching files | None. What is visible is read again from time to time, more rarely in repositories where that is slow |
| Groups of projects | Names the user gives, on one level. Orca also has groups in groups and makes them from the folders it scans |
| Staying awake | On while agents work, and off in Orca until the user turns it on. Work that stands still because the computer slept is the worse surprise |
| Agents of other applications | Known to the daemon and to `kw`, but not shown in the window (user request) |
| Pictures of owners | Fetched from github.com, as in Orca, which tells GitHub that this computer has a repository of that owner. There is no switch for it yet |
| Icons of harnesses | Shapes of the brands in the color of the text. Those of Gemini and Cursor are drawn by us after theirs, because Orca has only pixels for them |
| Look of the window | An instrument panel: warm graphite or paper white, thin rules, no cards, and one orange that only means "needs you". The layout follows Orca, so that its users find their way |
| Window toolkit | GPUI with `gpui-component`, as Zed uses it. It draws on the GPU in Rust, and a web view would cost the memory and speed this project is about |
| Graph of agents and subagents | A tab with one tree for each agent the user started, for the whole project. A line means that one was told to have started the other |
| Cursor of terminals | Drawn in the shape the user has chosen, but it does not blink. Blinking draws the window all the time |
| Option key on macOS | `macos-option-as-alt = left` or `right` are not told apart, because the toolkit does not say which Option key it was. Both count as the left one |
| Identity of the app | `dev.killerwhale`. Notifications and permissions of the system are tied to it, so it should not change after the first release |
| Closing a terminal | Asks first while its program runs, and an ended one stays until it is closed, so that its output can be read. Bringing a closed one back, as Orca does with a shortcut, is not implemented |
| Shortcuts on Linux | Ctrl+Shift and Ctrl+Alt, because the terminal needs Ctrl alone |
| Programs started with `sudo` | A terminal with one counts in every workspace, because the system does not tell the folder of another user's program |
| Shells in other terminals | They block a removal unless their terminal shows a waiting prompt. `dash` always counts, because it does not show that it waits |
| Identity of a workspace | Its folder (file number and creation time), and not its path, so it survives `git worktree move` |
| Environment of terminals | Clean, as after a login, and not that of whoever started the daemon. Otherwise a terminal would depend on where the first `kw` ran |
| Branch of a deleted worktree | Deleted with it when it is merged, as Orca does, and kept otherwise |
| `--lose running` | Ends the terminals of the worktree. Programs outside of killerwhale are never ended, and block the removal |
| Private files in an archive | `.env` and other ignored files stay on disk next to the old place, and are never written into git |
| Older formats | Archives and stored state of unreleased versions are not read. The protocol stays at 1 until the first release |
| Stopping the daemon | Refused while terminals run, because agents would end. `--force` ends them |
