# Orchestration

In short:

- A coordinator splits work into tasks, and workers do them. Both are ordinary agents in terminals.
- Nothing schedules by itself: the coordinator starts every worker.
- A worker counts as gone only when its process is.

A coordinator splits an objective into tasks, and workers do them and report. Both are ordinary agents in terminals. `kw guide` prints what they need to know, and nothing schedules by itself: the coordinator starts every worker.

## The board

- The board holds runs, tasks, workers, mail, and decisions. <!-- sync: crates/kw-core/src/orchestration/board.rs::Board -->
- All rules are in `kw-core`, and `Teams` stores a change before anybody sees it.
- A change happens completely or not at all.

## Tasks

Tasks wait until the tasks they come after are completed, and wait again when one of those is reopened. <!-- sync: crates/kw-core/src/orchestration.rs::TaskState --> One task has one worker, and one terminal one task, also when two ask at the same moment.

## Workers

- Workers get their task as their first prompt. <!-- sync: crates/kw-core/src/orchestration.rs::WorkerState --> Each works in a new worktree, a given one, or the folder of the caller, or it is an agent that ran already.
- Workers can start workers, four levels deep. <!-- sync: crates/kw-core/src/orchestration/board.rs::MAX_DEPTH=4 --> One that is stopped before its terminal exists gets that terminal ended as soon as it opens.

## Who may do what

- The coordinator and the user may do everything.
- A worker decides only about tasks split off below its own and about workers started below it. <!-- sync: crates/kw-core/src/orchestration/board.rs::Charge --> It cannot close the run, or settle, stop, or answer what others do. That also holds for its terminal after its report, unless the user or somebody in that terminal makes it the coordinator with `kw run use`.
- The terminal that led the run before is not told.
- A worker reports and asks to the one that started it, and when that one has ended, to the next one above.
- A decision can be made by nobody in a terminal of its run. This prevents mistakes and is no security boundary: every program of the same user can claim to be any terminal.

## Reports

- Reports count only from the terminal of the worker.
- The first one stays.
- The brief contains the id of the worker, so repeating an old report cannot finish a newer task.
- A worker that seemed to be gone can still report.
- When somebody else has tried since, or the task was settled, the coordinator gets the report as a message.

## Silence proves nothing

- A worker that shows no sign for a minute after its terminal opened becomes unconfirmed, and one that rests for 15 seconds without a report or a question is reported as stalled. Both keep their task. A worker waiting for background work counts as resting for mail and does not count as stalled, and a wait that began before the worker was hired is not proof that it took its task; one whose completed turn still has background doubt is neither proof that it works nor a stall, so the start timeout still applies to it, while a failed or interrupted worker can still be reported as stalled.
- Only an agent that is really gone frees it.
- After three workers in a row vanished the task has failed. <!-- sync: crates/kw-core/src/orchestration/board.rs::MAX_LOSSES=3 -->

## After a restart of the daemon

- After a restart of the daemon, a crash or not, workers are cut off and keep their task.
- Restarting their terminal continues the conversation.

## Mail

- Mail stays unread until the program that fetched it says that it was printed.
- What a worker had not read when it ended is reported to the coordinator.
- A mailbox takes 1000 unread messages, and reports always. <!-- sync: crates/kw-core/src/orchestration/mail.rs::MAX_UNREAD=1_000 -->
- An agent that rests, including one waiting for background work, is told that it has mail, by a prompt of one line, never while it works, asks the user something, or somebody is typing in its terminal. That is checked again together with Enter: nothing can be typed in between. It is told again after ten minutes, or when more arrives.
- Bodies are not typed, so mail cannot be cut in half or look like the words of the user.

## Decisions

Decisions are questions only the user can answer. Their task waits, and the first answer stays.

## Ending

- `kw worker stop` ends only terminals that were started for the task.
- Worktrees and branches of workers stay.

## Who works for whom

`kw_core::graph` builds one tree per run and per agent: coordinator, workers, the workers they started, and the subagents each agent started itself. Each agent also carries the names of folders from its folder up to its workspace root and whether its last title matched a previously marked title, runtime only, so title state words are not confused with folder names and a resting title keeps its name. <!-- sync: crates/kw-core/src/graph.rs::Node --> `kw agent tree` prints it for a project, and the Agents tab of the window draws it.
- An agent whose turn is over while background work goes on has the state waiting for background work; its node has its own mark and says so in its tooltip. <!-- sync: crates/kw-core/src/graph.rs::NodeState -->

Subagents are known from the hooks of all agents that have hooks. <!-- sync: crates/kw-core/src/agent/crew.rs::CrewEvent --> They differ in what they tell:

| Agent | Start, end, and parent of a subagent |
| --- | --- |
| Claude Code, Codex | Both are told with an id, but not the parent |
| Grok | Told with an id by the session that starts it. A subagent has a session of its own, whose events are not those of the agent, also where they do not say that they are from a subagent |
| Copilot | The start is told with the kind only, so of several of one kind the oldest counts as the one that has ended. It tells an end after each message a subagent gets, with an id: only the first one of an id counts. No list tells which ones go on, so one whose end was missed is shown until the first turn that begins more than half an hour after its start |
| Gemini | The call of its tool `invoke_agent` is the subagent. It waits for them, and they cannot start others |
| Pi | It has none. Told by extensions that run them inside of Pi and send `subagents:started`, `:completed`, and `:failed`. One whose end was missed is handled as with Copilot. Those that start another Pi are found as programs |
| OpenCode 2 | A plugin in the program of the terminal looks at the conversation that is shown, and at the ones below it. The server cannot tell, because several terminals share it <!-- sync: crates/kw-agents/src/opencode.js --> |

Where no event names the parent, it is matched with the tool call of the same kind that came before it.

- When more than one of them could have made that call, the parent is shown as unknown instead of guessed.
- A subagent that was stopped is known only when the next list of its main agent no longer has it.
- Agents that an agent starts as programs are found by their processes; one of the same kind counts as a program of its own when it leads another process group. Such a program belongs to the workspace of its own folder, which can be another project.
- The subagents are kept in memory only: they end with the daemon.

### What a subagent has done

The daemon reads it from what the agent writes down by itself, and stores nothing of it. <!-- sync: crates/kw-agents/src/stories.rs::read -->

| Agent | Where, and what is missing |
| --- | --- |
| Claude Code | A file for each subagent below the conversation in which it began, so that conversation is kept with the subagent. How it ended stands in the conversation of the agent, or in the file of the subagent that started it, when its own file does not tell |
| Codex | The conversation of the thread with its id |
| Grok | A file below the conversation of the agent. It has no answers of tools so far, and the tab says so as long as there are none |
| OpenCode 2 | The session with its id in the database, which is opened for reading only |
| Gemini, Copilot, Pi | Nothing that could be told apart for one subagent |
| Programs | It is not known which conversation is theirs |

- An agent can tell later in which conversation a subagent began. It is still the same subagent then, so an open tab reads on with that. <!-- sync: crates/kw-core/src/story.rs::Member -->
- A place in the record is given back with each part, and the next question goes on from there. A file that was replaced, shortened, or changed in place since is told from the start. One that also grew is not noticed when what stands right before the place is the same. <!-- sync: crates/kw-core/src/story.rs::Place -->
- Only whole lines are read, 512 KiB at a time. Of a longer file than 4 MiB only the task and the end are shown, and that something is left out, unless the end begins before the task is over. The task is looked for in the first 2 MiB, and that of a fork in all of the file. <!-- sync: crates/kw-agents/src/stories.rs::PAGE -->
- A long answer keeps its beginning and its end. <!-- sync: crates/kw-core/src/story.rs::Entry -->
- Only a file is read, and neither a pipe nor a link that stands in its place. The database of OpenCode can be a link, because the user may keep it elsewhere. <!-- sync: crates/kw-agents/src/stories.rs::is_record -->
- The task in a file of Claude Code is shown however it begins, because another agent has written it. Before the task of a fork stands the last turn of its agent, which is left out.
- What an agent keeps for its model only, such as instructions of OpenCode, or what Claude Code writes to close a turn that nobody has answered, is not told.
- A message of OpenCode is over when it says so, or when a later one of the subagent shows it. Then also a command counts as over that OpenCode was ended in, and what follows is told. When its last message that was told has changed, the session is told from the start; a change of an older message is not noticed. Of one message 16 MiB are read, and no more messages at once than that. <!-- sync: crates/kw-core/src/story.rs::told -->
- What the agent has noted about an end is looked for in its whole conversation, and then in the files of its other subagents. A note from before the last thing the subagent did is about an earlier end, and does not count. It is looked for five times, and again when the agent begins or ends something, because it can note an end late. When the subagent ended with a line of more than 2 MiB no note counts, because nobody knows which was first. <!-- sync: crates/kw-agents/src/stories.rs::noted -->
- Only the user can ask for it. An agent does not get to read what the subagents of others were told. <!-- sync: crates/kw-app/src/engine/ledger.rs::read_subagent -->
