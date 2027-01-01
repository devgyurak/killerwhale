# Agents

In short:

- An agent is a process. It is recognized whoever started it, from which shell, and in which folder.
- What it is doing comes from hooks first, then from what its terminal shows. What nobody has told is unknown, never idle.
- Prompts are typed only when they cannot answer a question by mistake.

Supported: Claude Code, Codex, Grok, Pi, Gemini, OpenCode, and Copilot. <!-- sync: crates/kw-core/src/agent/catalog.rs::AgentKind -->

`cursor-agent`, the program of Cursor, is Grok under another name and counts as Grok. So does what earlier versions stored as `cursor`. <!-- sync: crates/kw-core/src/agent/catalog.rs::recognize -->

## An agent is a process

- `Agents` looks at the running processes every two seconds, or once a minute while no terminal of ours runs and no client watches, and recognizes agents by program or package name, from the arguments as the program got them.
- On macOS that takes 9 ms for 670 programs and starts nothing; only the arguments of another user's program in a terminal, such as `sudo`, are asked from `ps`, and again after thirty looks. <!-- sync: crates/kw-host/src/processes.rs::Known -->
- A prompt that is called like a service (`codex -- serve`) or a folder with a space in its name does not hide one.

### Which terminal and workspace

- A process is known by its number and the time it began, so a later process with the same number is another agent.
- What cannot be found out right now is asked again at the next look.
- The terminal follows from the terminal session of the process, the workspace from the folder it was in when we first saw it, which is where it was started: no system tells an earlier one. It changes only when that folder is moved, with its worktree or alone; then the process tells where it is now.

### Started by a script

- A script that starts the agent is followed to it, so the folder is the one of the agent and not of the script, also when the script becomes the agent (`exec`) or starts another one later.
- Between two of them it is the folder of the script.
- A shell script may also start it through programs nobody knows, as in `caffeinate -i claude`: what is in the process group of the script is still the agent, and what has a group of its own was started for a task.

### Which program is the agent

- Once a process has reported something through a hook, we know which one is the agent, and what it starts is not followed.
- A `claude -p`, which only prints an answer, is never taken for it, and neither is a shell script around one until it starts an agent to talk to.
- An agent with a name we do not know shows itself by its first hook, because shells have none.
- An agent that an interpreter runs looks like a script until it has reported itself: until then it is taken for being where another agent of its kind is that it has started, while that one runs.

### When git cannot tell

- When such a process gets another command line, its folder is read again.
- When git cannot tell right now, the last known workspace stays and it is asked again, less and less often.
- An agent that has none yet, below a folder with a `.git` file of its own, as worktrees have, stays without one until git has answered: the workspace around it may be the wrong one. Neither comes from an environment variable or from comparing the folder with the root, so it does not matter who started the agent, from which shell, or how deep in a repository.

## Which ones are shown

- Every agent in our terminals, also outside every workspace, except runs that only print an answer (`claude -p`).
- What such a run reports does not change the agent that has started it.
- In other terminals all agents that have a terminal; those outside every workspace are shown as unregistered.
- Background runs of other tools are left out.
- An agent started by another agent is part of that one, until that ends.

## Status

- Four sources, best first: hooks, reports through the terminal (OSC 7501), the terminal title, and the fact that it runs. <!-- sync: crates/kw-core/src/agent/status.rs::Source --> Reports and interrupts apply to the agent in the terminal's foreground group, including a child group in front of the agent that started it, a group whose leader ended or cannot be read while its members live, a fallback to the agent already marked in front when such a group has no seen members for reports, interrupts and keys, and when the terminal cannot name a group, for interrupts and keys, and an agent below a transparent foreground relay such as script on another terminal only while that relay's own terminal has the agent's group in front; an interpreter relay counts only when its script operand is an absolute script, asciinema or unbuffer path; agents in other applications' terminals are not attached; a report whose group is not known waits briefly for that group to be seen in front, an unstable report or marked title tries both sampled groups, and one from a child reaches the agent before its discovery too.
- A lesser source is believed after two minutes of silence of the better one.

### Long silence

- A report only keeps a state that was told. A sign of life never begins a turn, answers a question, or makes a finished turn look at work.
- A tool that has begun and not ended keeps the working state for up to four hours after it was heard of, also when its end was lost; after that four hours it becomes unknown. <!-- sync: crates/kw-core/src/agent/status.rs::LONG_SILENCE -->
- Work in the background after a turn ends is its own state, waiting for background work. Silence does not turn it into unknown after 30 minutes, and after four hours without a report it becomes unknown because its end may have been lost. <!-- sync: crates/kw-core/src/agent/status.rs::LONG_SILENCE --> A hook reporting main-agent work leaves waiting for background work, while a title or terminal report showing work shows working and returns to waiting when it rests, or finishes when a child has reported that the background work ended; a new prompt or a prompt the agent writes itself keeps the wait aside, and an interruption restores it only while its work remains, including when the main agent's own question is closed with Escape, or while a subagent question keeps a newer turn working; a failed turn drops the saved wait. An unconfirmed Claude wait after a cancelled newer turn, including a saved wait that still holds task ids unless a task started in the newer turn confirms it, finishes as interrupted with background doubt after three seconds or on a completion report unless child work proves it continues, while a turn that ends without a task list after a started background task finishes with its outcome and keeps background doubt; both ask before rewind. A resting title with started Grok shells waits for them, while one after Escape keeps started background work as an unconfirmed wait, a terminal report showing a question followed by rest on a background wait returns to waiting rather than finishing it, Ctrl-C during a background wait finishes it with background doubt after three seconds while Escape keeps waiting, and after Ctrl-C the tracked Grok shells, subagents and unknown-task flag remain so a later completion or end can clear the doubt, a wait that expires after four hours keeps that doubt until a listed report clears it, a session start in the same process keeps it too, idle reports after a session start keep it, and a guessed interruption is replaced only by a real end. Claude's started and turn-end listed background task ids are remembered, a finished subagent removes its own id and, when that id was tracked, leaves an owed notification that the next empty Stop turns into the grace wait, a subagent stop that lists running tasks keeps them waiting, also during a working turn, an open question or a finished turn with doubt, a subagent stop before its launch report is remembered so the later launch owes a notification instead of counting as running, and a subagent start clears that memory, and a report with no background work clears started ids, an unlisted end or title rest after a new task merges any saved task ids and saved Grok work into the active wait, ids from an unlisted turn end stay through background doubt and a title rest until their notification names them, a session start keeps identified task ids and Grok work while unknown doubt remains only for work whose id was lost, task notifications read every top-level block from the full prompt, count result tags so quoted blocks stay ignored, continue past unrelated trailing text or blocks, and treat a system-notification frame as the agent's own turn with no user task, a task notification with a status before its summary clears only the task it names and ends the wait when the last listed task ends, a successful task stop or a task output with a final status clears its task, an empty listed stop after a started or earlier tracked task waits three seconds for its notification and then finishes without lasting doubt, carrying that bounded wait through new prompts and session starts unless a task started in the newer turn makes it a confirmed wait, keeping any earlier saved wait and doubt when another id remains or none matches, so an interruption before the next Stop waits as unconfirmed instead of finishing; interrupting with a key or title merges started Grok shells with the saved wait. A working title during a wait does not begin a new turn. Main-agent tool reports during a child question save the wait without dropping a failed Grok turn's live subagents, and closing a subagent question while work waits returns to waiting, while answering the main agent's own question returns to work. A finished report without a task list keeps it waiting unless it failed, it was interrupted without known Grok tasks left, or it is Grok resting after its subagents ended. A failed turn with background work still asks before rewind, keeps known Grok shells and hook-reported subagents, including through a new prompt and main-agent tools, until their end clears the doubt unless a listed empty failure clears them, a Grok completion or subagent end does not clear unknown doubt from older work, a subagent stop that explicitly lists no work clears finished doubt, a Grok completion that arrives before its start message is remembered so that the later start is ignored, and later successful hook turns clear it once no wait or tracked task remains and the doubt's source is not unknown; a withdrawn terminal report that turns a working agent unknown keeps unknown doubt when background work was tracked, checks, conflicts and rewind treat background doubt as possibly working, absence and desktop notifications do not announce a completed turn while that doubt remains, a team worker with background doubt is not counted as stalled, `kw agent list` and `kw agent wait` show a live completed agent with background doubt as done with background unknown, and a heartbeat restores a working turn lost to silence while still within four hours of the last real report.
- OpenCode: our plugin repeats a report every three minutes while the turn runs. In a working turn those signs of life keep it known for at most four hours from the last real report; then 30 minutes of silence make it unknown. They do not extend waiting for background work.
- Pi: our extension repeats a report every three minutes while an agent runs. In a working turn those signs of life keep it known for at most four hours from the last real report; then 30 minutes of silence make it unknown. They do not extend waiting for background work.
- Claude Code: hooks tell every tool that begins and ends, and whether background work goes on after a turn. An open tool keeps it working; a turn without tools and without a working title becomes unknown after 30 minutes.
- Codex: hooks tell tool begins and ends and the end of a turn, and never list background work. Open tools and a working title keep it known; otherwise 30 minutes of silence make it unknown.
- Grok: hooks tell tool begins and ends and the end of a turn. Open tools and a working title keep it known; otherwise 30 minutes of silence make it unknown. Monitors are not background work; a wait ends when its last listed shell or hook-reported subagent stops, not counting separate agent programs, tracked by the ids Grok reports, names in `task_complete`, and background shells started in `post_tool_use` kept through other tools and prompts until a new list, their completion, or a session boundary. A task of an unknown or missing type keeps an unknown wait open until a new list. A completed Grok wait ends three seconds after its last task ended without another report, and an idle report leaves an interrupted or failed verdict. A completion that names no tracked id changes nothing. After a normal turn `task_complete` or the last subagent leaves the next Grok report, such as `stop` or `idle_prompt`, to end it, while after a cancel the last task ends it as interrupted. Claude plugin tools whose ids start `toolu_plugin_` are ignored for activity unless they answer their own question or the turn already works, and plugin-only tool batches are ignored too.
- Gemini: hooks tell before and after tools and agents, and a working title `✦` also keeps it known. Otherwise 30 minutes without a report make it unknown.
- Copilot: hooks tell tool begins and ends and the end of a turn, and its title does not tell rest. Open tools keep it known; otherwise 30 minutes of silence make it unknown.

### Names from the title

- An agent row and the tab of a living agent show the user's name for the session when there is one, otherwise the summary the harness put in the terminal title after the agent's process started, written at least 100 ms after that start unless it starts with the agent's own activity mark, and without its activity mark, otherwise the agent's task or its kind. Only the agent in front of the terminal when the title was written uses it, and a title that only names the agent, its state, a folder, a path, a shell prompt, a job command such as fg with a path, or a shell launch command such as exec with a script path is not a summary, though a title that starts with the agent's own activity mark keeps words that would otherwise look like a shell prompt or launch command; a later title never replaces a name the user gave. Codex pipe segments that are only state, identity or folder are dropped, a folder-matching segment is ignored unless a non-state segment matches a folder and another state word is present, only folder names from the agent's cwd up to its workspace root count, and without a known workspace root only the agent's own folder counts, and a bare folder title named like a state word or permission word rests, an Action Required segment wins over other state segments, otherwise the first state segment wins, and a leading spinner wins over a state word. Pi state markers, including a spinner after the brand, count only after the first brand in the title, also behind the name of a host, or directly after a wrapper separator with or without spaces, while the name of the session is only taken out of a title that begins with the brand, and one behind a host is shown whole, as in Orca, "Pi - action required" and "OMP - action required" ask for permission, a spinner anywhere in a title means work unless Claude rests with its own mark, which counts only at the start, as in Orca, a blank braille mark is decoration, and a marked title keeps a name with a slash, and Gemini state and identity titles with context are no summary while work content after the glyph is kept; Pi and OpenCode native titles decide status before generic glyphs, Pi's maintenance title gives no signal, a bare Codex state word maps like a pipe state segment but is no mark of Codex, because other programs write such words, too, and OpenCode's optional wrapper and OC header are parsed together for status and summary while an empty session gives no summary. A folder shortened with an ellipsis still counts as a folder. For the name in the window, folders outside every workspace reach up to their repository root when it has one, and the folders of the terminal and the names of the workspace and its project count as folders, too, because the sidebar already shows them; for an agent outside every workspace they are those of the workspace that has its terminal. A title the shell wrote does not change an agent's status, and a shell-like title after exec waits for the agent's own title, and an unmarked title already present when exec is first seen is the agent's only when it names one of the agent's folders, or begins with the `π` of Pi, and is newer than and different from the last title of the shell, and is otherwise treated as the shell's until a later title arrives, and because the system only tells when the shell began, the first 100 ms are counted from the look that found the agent, so an unmarked title written in them does not count and the next one does, unless it names one of the agent's folders or repeats its last marked title; a title that looks like one of a shell tells nothing about an agent that was never seen as a shell either; once an agent is known in front and past its start window, its title still changes its status. Titles and program reports carry the foreground groups sampled around the terminal read, and titles its time. Prompts are typed only while the agent's own process group is in front, while reports, interrupts and keys reach a proxied agent too. A title names or changes the status only of the agent whose own process group is in front, including the foreground group of a same-kind descendant under a wrapper script, a title with a mark that kind alone writes while a child group of that agent is in front, also one whose leader has ended while its members live, while a shared spinner alone does not count there and an unmarked title sampled with a separate child group in front is dropped and only an unmarked title from the agent's own group is held for its owner, a title that belongs to no agent takes away what the title told about work, also from an agent with hooks, so silence can make the agent unknown, while a title that rests, before or after it, still ends the turn, and an agent below a transparent relay counts when its inner terminal's foreground group is its own, so both marked working titles and unmarked resting titles apply; a child program that edits in the agent's own process group can still give an unmarked title to a Codex, Pi, or OpenCode agent that can rest without its own mark, while Claude needs its mark or a name it already used with one; an unmarked title after an agent returns to the foreground is held timed from its own timestamp and claimed by a later scan once 100 ms have passed while its group stays in front, counted from the title that is there when a scan was the first to notice the return, so that a title written just before the scan is not lost, and an unstable unmarked title is held for the after sample's group for a later scan only when the before group is unknown or the agent's, and a shell-like title matching one of the agent's folders is allowed as a resting title, and an unmarked title written after the process started is applied by a later scan when its group was in front at the title's time and it was written after the first 100 ms and does not look like one of a shell, while the last marked title or the name of a folder counts also in those first 100 ms and when it looks like one of a shell, a newer title or leaving the foreground replaces or drops a held one, a held title also needs to be past the initial delay, first discovery is not a return, a marked title with an unknown process start time is accepted while its group is in front, a claimed title already applied stays owned, and behind a relay, where the group of the terminal is that of the relay all the time, an agent that was suspended while another program wrote a title with a spinner shows that title after it is resumed until it writes its next one, and when the terminal cannot name a group, a title applies as before to the last agent in front or the newest. <!-- sync: crates/kw-core/src/agent/title.rs::summary -->

### Open questions

- A question that hooks reported stays open until the tool call or dialog that asked goes on, the turn ends, or the title shows work again after it rested.
- One that names no tool call, as those of Grok, counts as answered with the next report of any other tool: what follows an answer looks the same. With tools that run beside it, it can look answered too early. The other way around the agent would look as if it waited until the end of its turn, each time.
- Copilot tells that it needs a permission, but not for which tool, so that question is open until every tool that had begun by then is done, or the turn is over.
- It can look open for longer than it is when Copilot refuses a tool and does not say so, but never shorter, because a prompt that is written into an open dialog would answer it. Its dialogs of servers have no end that it tells, so they last until the turn ends.
- Other tools and subagents work on meanwhile, and several may ask at once. A question that names no tool counts as one more beside an open permission, and the other way around. When that tool is done, the question stays open until something else is. <!-- sync: crates/kw-core/src/agent/status.rs::note -->
- A prompt the user writes ends all of them, because no dialog can be open then.
- Prompts agents write themselves do not: they are told apart by how they begin, with the list of Orca. One that begins with an element that is not on it is taken for the user's, but ends no question. <!-- sync: crates/kw-core/src/agent/hook.rs::OWN_ELEMENTS -->

### The end of a turn

- The end of a turn ends the questions of subagents, too, unless it lists work that goes on.
- Codex never lists any, and would otherwise look busy forever. <!-- sync: crates/kw-core/src/agent/status.rs::Call -->
- Connections to artifacts that Claude Code keeps open all session are not work, and neither are the members of a team, which are listed as running for as long as the team exists. <!-- sync: crates/kw-core/src/agent/hook.rs::AMBIENT -->

### What nobody has told

- What nobody has told us is shown as unknown, never as idle.
- Not every end is reported, so a question also ends when the title shows work again or when the user pressed Escape or Ctrl-C and nothing followed, and work ends when the title rests. A key alone ends nothing for a program that reports through the terminal, because it reports only changes. <!-- sync: crates/kw-core/src/agent/status.rs::settle -->
  - A question that an agent tells twice, once as a permission without a name, counts as two when Escape closes it, as Grok does it. The permission stays then until the next prompt or report: nobody can say that it is not another one, and a prompt would answer it with Enter.
- When such a program rests within 1.5 seconds after the key, also with a moment of work in between, the turn was interrupted, and later it was done. When it withdraws its report, what it had told becomes unknown. <!-- sync: crates/kw-core/src/agent/status.rs::apply_call -->
- Work nobody has reported on for 30 minutes becomes unknown, and so does a question in another application.
- A question in our terminals stays.

## Starting

- `kw agent start` runs the agent from the login shell, so it is found the way the user finds it, and leaves a shell behind when it ends.
- An agent that is to carry notes is refused before a terminal starts when there are no notes, when its folder is in no workspace, when it is not installed or the login shell cannot find it in the folder it would start in, or when it cannot report that it is ready for notes (a harness without injected or installed hooks such as OpenCode on its home screen cannot, and is told to start without notes). It starts without the notes as its launch argument. The window creates the terminal first and shows its tab at once, then asks the daemon to deliver the notes to it. After it starts, the daemon waits up to ten seconds for a live instance of the requested harness in the expected worktree and then sends the notes through the guarded review-note path, retrying within that time while its workspace is still unknown or its live folder cannot be told yet; while the harness is alive but has not reported what it is doing, as at a first-run dialog, it keeps waiting until the agent reports or ends, and the ten seconds start again once activity becomes known if another startup retry is needed. The window offers Cancel on notes on their way to a new agent, and taking them back, closing the window, quitting the application, or losing the connection stops delivery before any note is typed and clears its hold. A harness in another worktree, another agent in its place, an agent that may be asking something, or a look that cannot be verified keeps both the notes and the terminal; only a verified absence ends an idle terminal that nobody typed in, keeping the notes, while a terminal with live work or typed input stays; the final idle and untouched check and termination are serialized with input, and unknown process membership is not treated as idle. When notes could not be delivered to a harness that did start, the failure carries that terminal so the window keeps it and the notes and any typed task for another try; a terminal that ended at once is kept with its last output, and only a failure that the daemon ended an idle terminal closes its tab and offers the start dialog again. Temporary startup refusals, such as an agent still not in front or not yet taking bracketed paste, are marked to be retried within the ten seconds.
- The prompt is an argument and never part of a script.
- The shell gets the command with `-lic`, so a startup file that replaces the shell (`exec tmux`) loses the agent.
- `kw` waits up to 10 seconds for the agent and warns when none appears.

## Reporting

Claude Code gets its hooks and status line with `--settings`, Pi an extension with `-e`. This lasts for one run and touches no file of the user. The other agents have no such option.

## Hooks for all runs

- `kw hooks install` adds entries to the user's own settings of Claude Code, Codex, Grok, Gemini, Copilot, Pi, and OpenCode, and `kw hooks remove` takes exactly those out again.
- A file nobody has touched since gets its old content back to the letter.
- In one that was changed, only the hooks are written anew, without lists that are empty then.
- Links are followed and never deleted: a file of ours behind one is emptied, files that cannot be parsed and a file of somebody else in the place of ours are refused, and `backups/` keeps the file as it was without our entries, one copy for each place, because an agent can have several folders (`CLAUDE_CONFIG_DIR`, `PI_CODING_AGENT_DIR`).

### Hooks that are added by themselves

- Nothing is written before the user has been told. Until then the daemon waits, and `state` says so. <!-- sync: crates/kw-core/src/agent/hook.rs::HookWord -->
- They are told in the first questions, where a switch leaves the hooks off, and in a line above the terminals when they have left those questions. `kw` tells it once when somebody types and reads in a terminal, and counts that as told; in a terminal of ours the window does it. <!-- sync: crates/kw-app/src/hook_word.rs::Word -->
- Whoever used a version that said nothing, which is known from what is stored and from the notes about hooks in `backups/`, is told which agents have hooks, and can keep them or have them taken out.
- `kw hooks off`, and "no" in the window, set `add_hooks = false` and take out what the daemon has added. Hooks the user has installed themselves stay, however often they say it: `backups/` has a note about that, too. Versions before 0.1.1 made none, so what was installed with them counts as added. <!-- sync: crates/kw-agents/src/hooks.rs::withdraw -->
- The daemon adds them to every installed agent when it starts, and to one that runs for the first time later. Those that name a `kw` in another place, or come from another version, are brought up to date as long as they are as we wrote them. When `backups/` is gone, that is told from their form: they, or the whole file for Pi and OpenCode, have to be what we write for the `kw` they name. <!-- sync: crates/kw-app/src/engine.rs::follow_hooks -->
- What the user has taken out or changed stays so, with `kw hooks remove`, in the window, or by hand, until they install it again. `backups/` has a note about that for each place, also for when the file becomes a link later. An installation ends that as soon as the entries are in the file, even when `backups/` cannot be written then. <!-- sync: crates/kw-agents/src/hooks.rs::add -->
- `add_hooks = false` in `[agents]` of `settings.toml`, or the button in "Hooks of agents", turns it off. Hooks that are there stay. While something in the file cannot be read, none are added.
- Only the daemon of the usual data folder, `~/.killerwhale`, does it. With another `KILLERWHALE_HOME` somebody tries something, and would change the settings for everything else. <!-- sync: crates/kw-agents/src/programs.rs::add_hooks -->
- A folder outside of the home that is in the environment of the daemon already, such as with `XDG_CONFIG_HOME`, is left alone: it may belong to another home. The dialog installs there.
- When the shell does not answer or a file cannot be written, it is tried again after two minutes, and then less and less often. The dialog tells why. <!-- sync: crates/kw-app/src/hook_turns.rs::HookTurns -->

### Files that change meanwhile

- Two changes at the same time wait for each other.
- A file that changes while it is edited is left alone, except in the moment between the last look and the replacement, which no system can close.
- Codex runs them only after the user trusts them with `/hooks`; we do not write that trust ourselves.

## Hooks in the window

- The dialog "Hooks of agents" shows for each agent whether it has them and in which file, installs them, and takes them out. <!-- sync: crates/kw-gui/src/hooks.rs::hooks_sheet -->
- The daemon does it, and looks where the shell of the user says the agents have their settings. When that shell does not answer, nothing is written, because hooks in the wrong file would look as if they worked. <!-- sync: crates/kw-agents/src/programs.rs::set_hooks -->
- Enter installs only for an agent the user has gone to in the list.
- Only the user can ask for it, not an agent. <!-- sync: crates/kw-app/src/engine/checks.rs::check_user -->
- Somebody new reads about the hooks where they choose their agent, with the files they go into, and can leave them off. An agent that needs hooks is offered them there when the daemon does not add any. <!-- sync: crates/kw-gui/src/hooks.rs::hooks_choice -->
- The line above the terminals has a button that shows the files. <!-- sync: crates/kw-gui/src/hooks.rs::hooks_question -->

## What a hook does

- It runs `kw hook <agent>`, for Copilot also with the event and the process of the agent, which passes short fields of the event to the daemon and always succeeds. It gives up after a second when the daemon does not answer, which applies the events of one process in the order they came all the same. It never starts a daemon.
- When `kw` is gone, the installed command does nothing.
- Copilot takes a hook that fails for a refusal of the tool, so there the command itself answers, before it runs `kw`, and succeeds also when `kw` does not.

## Resuming

- The daemon stores the conversation id.
- A terminal that was cut off with the daemon continues its agent's conversation when it is restarted.
- Claude Code also writes it down in `~/.claude/sessions` while it runs, so it goes on when the user has started it without our hooks, too. We look in the folder the environment of the daemon says, and then in the one from the profile of the user.
- A note that is older than the process with its number was left behind by another one and does not count. <!-- sync: crates/kw-agents/src/claude.rs::conversation --> Another agent that never told which one it had starts anew.
- `kw agent resume` does the same in a new terminal.

## Prompts

- The first line of the latest prompt is kept in memory only.
- What is typed goes to whatever is in front, so a prompt is typed only while the process group of the agent is in front in its terminal, and never while it waits for an answer, because Enter would answer it.
- A review note is typed only into an agent whose live folder still resolves to the worktree the note belongs to by the same git-aware rule as a scan, and whose worktree folder identity can still be verified, and on whose input line nothing is written, so it is never joined with somebody's unfinished prompt or sent after the agent moved elsewhere. The program in front must take bracketed paste, so line breaks in the note cannot submit it before Enter; the guarded delivery is checked again by the terminal writer right before the paste bytes reach the terminal, so a changed process or folder rejects it even after the check that queues it. A plain-folder workspace inside a repository and an unregistered nested repository or submodule inside a listed worktree stay with their listed workspace as a scan assigns them; an unlisted worktree of a known project belongs to that worktree after the scan rule refreshes it, or to none when that cannot be verified, so a note for the surrounding worktree is refused. The live folder is resolved before the lock and the same live folder and process, the agent's foreground process group, whether it may be asking something, and the empty line are checked under the lock that queues the paste and, before Enter, again; a recorded harness whose process or start time cannot be verified is refused rather than falling back to a wrapper's folder (ordinary prompts need no readable start time), and the terminal writer binds the queued paste to that harness process and start time, its live workspace ownership rechecked against the cached workspace list and folder identity without running git, and bracketed paste mode again before each chunk, and checks cancellation and expiry again after that guard and before writing; a partial bracketed paste reports its result and writes its missing closing marker before any later input, refusing direct keys meanwhile; a prompt outside a worktree check releases the user's permit while its paste waits for the writer, a paste with only part written, or one whose writer result is not known in time, leaves the line unknown and refuses automated sends until the user clears the line with Enter, Ctrl-U or Ctrl-C (also in its kitty encoding, which clears the draft too) or restarts the terminal, while a clearing key queued during the paste keeps the line clear and a writer timeout before any byte keeps the line clear; `--unsure` still allows an agent whose question cannot be ruled out while keeping the empty line, live worktree, foreground, and same-folder checks. `kw agent send --review` binds the request to the agent's current workspace or refuses when it has none, and the old review flag on a plain prompt is refused. The agent picker for a worktree checks which agents the login shell finds when it starts in that worktree's start folder, as the launch itself does.
- Both are checked again between the paste and Enter, and both go to the same run of the terminal and the same foreground process: when it was restarted or another process came in front in between, Enter is not pressed and the later keys are not typed.
- Enter does not wait behind text that the terminal has not taken yet. What the system holds for the program, such as one short line, counts as taken, because nobody is told when that was read. It is tried again for up to half a minute, and the user can still say no to a continuation until it has arrived. <!-- sync: crates/kw-app/src/ports.rs::press -->

### Agents that may be asking something

An agent that has not told what it is doing may be asking something, so that needs `--unsure`. So does one known only by a title that looks the same while it asks, as those of Claude Code and Pi do, unless its hooks have reported before, its title shows work, and that title would also show rest, and one known only by OSC 7501, which any output can contain. The rule is in core so the window uses the same one to disable Send with its reason; the daemon still decides whether a prompt is typed. <!-- sync: crates/kw-core/src/agent.rs::may_be_asking -->

### A second Enter

- Codex, OpenCode, and Pi can lose an Enter. They get a second one if nothing happens. Neither Enter is pressed when somebody has typed since the paste: it would submit their text, too.
- The second one is also left out after a command such as `/model`, which may have opened a list.
- An editor the agent itself has opened cannot be told from the agent. <!-- sync: crates/kw-app/src/prompts.rs::Prompts -->

## Limits

- Claude Code tells its limits through the status line, which then shows the one in the user's own settings.
- A status line in the settings of a project is not run in agents we start, because only Claude Code knows whether the user trusts that project. That has only the windows for all models, and only while it works. So it is also asked `get_usage`, a question the SDK of Anthropic declares as an experiment, which also has the models with a limit of their own, such as Fable.
- It is started for that without hooks, servers, and tools, also when the user has a shell function with its name. It never gets a prompt, and has a few seconds to end by itself. <!-- sync: crates/kw-agents/src/usage.rs::claude -->
- The [status bar](window.md#usage-limits) shows only what stops an agent next, and a click on it shows every window and the plan.

### Other agents

- The others are asked with commands of their own, too: Codex through `codex app-server`, Grok with `grok usage --json`, OpenCode since 2.2 with `opencode api get`, and Copilot through its headless mode. <!-- sync: crates/kw-agents/src/usage.rs::copilot -->
- The program asks its provider with its own account, and we never read or send a token.

### How often

- An agent that runs is asked every five minutes. <!-- sync: crates/kw-core/src/limits.rs::INTERVAL=300_000 -->
- The user can ask at any time with the button in the panel of the limits or `kw limits --refresh`; then nobody asks for 30 seconds, no window and no timer, so that no provider takes us for a flood. <!-- sync: crates/kw-core/src/limits.rs::HOLD=30_000 -->
- An agent that has not answered yet is not asked a second time.

### Several accounts

- An answer replaces what was known, because the account may be another one. But an agent at work can have another account than a program that is started anew.
- When the same window ends at another time in the two, the agent counts as long as it has told something new in the last 15 minutes, and never are windows of two accounts shown together. The same is seen when the provider ends a window early.
- What was shown before is remembered then, because an idle session goes on telling it, and it counts again only when more of it is used. <!-- sync: crates/kw-core/src/limits.rs::HEARD -->
- An answer of Claude Code that leaves out the single models, as when it answers from what it had stored, leaves theirs as they were until they end or the plan is another one.
- What Claude Code tells by itself is still taken in then, and combined, because an idle session repeats old numbers. <!-- sync: crates/kw-core/src/limits.rs::Turns -->

### Agents that do not run

- Without the user only agents that run are asked. The user's own question goes to every agent that is installed, and the answer stays until the next one.
- Grok and OpenCode start a service of their own for the answer, which may go on after it. We do not end it, because we cannot tell whether something else of the user has begun to use it.
- Gemini CLI does not let other programs ask, and Pi has no plan of its own.
- The status bar shows such an agent with a dash when it works in the project, and the panel above it says why.

## Changing the agent

`kw agent replace <agent> <kind>` and "Continue with another agent" in the window end an agent and start the next one in the same terminal and folder. Mail and a task of a run go to it, because both belong to the terminal. <!-- sync: crates/kw-app/src/engine/handover.rs::hand_over -->

### Another model of the same agent

Another model of the same agent continues the conversation itself, with the option of that agent for it.

### Another agent

- Another agent gets one prompt with the request the conversation began with, the latest messages, and what the user adds. It has 24,000 characters at most, and long messages are cut in the middle. <!-- sync: crates/kw-core/src/handover.rs::MOST=24_000 -->
- The words come from what the agents write down about their conversations. <!-- sync: crates/kw-agents/src/transcripts.rs::read --> When that cannot be read, the end of the terminal takes its place.
- The provider of the next agent gets all this, which the dialog says.

### Nothing is lost unasked

- While the agent works, asks something, has subagents at work or something on its input line, when another program runs in its terminal, or when nobody knows what it does, the user has to confirm. <!-- sync: crates/kw-app/src/api.rs::Accepted -->
- The window confirms only what it has shown: something new asks again.
- All in the terminal ends, also a shell of the user in which the agent was started.
- Everything the next one needs is read before the old one ends, and a request that is too long for the system is refused before, too. Its conversation stays and can be resumed with `kw agent resume`.

### Who

Only the user: it ends an agent, and tells another provider what was said.

### What agents write down

- `transcript.rs` in core knows the records of each agent, and `kw-agents` finds the files: JSON lines for Claude Code, Codex, Pi, Copilot, Grok and Gemini, a database for OpenCode. They are only read.
- Compressed rollouts of Codex are not read.
- The forms were taken from Orca and are checked with written examples, not with files of real agents. <!-- sync: crates/kw-core/src/transcript.rs::Reader -->

## After a usage limit

An agent whose turn has ended because a usage limit was reached is told to go on when the limit is over, if the user wants that. The sidebar and `kw limits` show when that will be.

### Consent

- It uses the plan of the user, so nobody goes on before they have said so. The first time a limit stops an agent the window asks, and `kw limits` names the command. <!-- sync: crates/kw-app/src/comebacks.rs::unasked -->
- The answer is `go_on_after_limit` in `[agents]` of `settings.toml`, and counts for all agents from then on. One that already waits goes on, too, also when its limit is over by the time of the answer, or when the answer was no before. After a no nobody else is told, also not when the text is typed already: then it stays on the line, and the agent waits for another yes and an empty line. A no counts as soon as the daemon has it, before it is written to the file. The window shows it at once, and sends it after the answer to a change from right before. <!-- sync: crates/kw-app/src/prompts.rs::send_while -->
- An agent in one of our terminals cannot give it. <!-- sync: crates/kw-app/src/engine/settings.rs::change_settings -->

### Who

- Agents that report such an end with their hook `StopFailure`: Claude Code, and by the same form Grok, which nobody has tried with a real limit yet.
- Codex and the others report no reason for the end of a turn, so they are not told. <!-- sync: crates/kw-core/src/agent/hook.rs::HookReport -->

### When it is told

- One minute after the end of the last window that is used up. <!-- sync: crates/kw-core/src/comeback.rs::time_of -->
- A provider that is only busy says the same as one with a limit, so without a window at 99 percent or more nothing is done.
- The limit of a single model counts only when no other one is used up.

### How

- It gets one line, only while it rests, nothing is written on its input line, and no list to choose from is on its screen: Claude Code asks in such a list whether to buy more usage, and Enter could do that. The screen is looked at once more before each Enter, again whenever something new was written on it meanwhile, and when such a list has opened since, the text stays without one, and it is tried again once the line is empty. Nothing is typed either when it has begun to ask something while its screen was read, or when another limit has stopped it since. What the program writes in the very moment of the Enter cannot be seen before. <!-- sync: crates/kw-core/src/comeback.rs::shows_choice --> When it cannot be told, the reason is shown and it is tried again. That is so as well when its program has not read the line for half a minute: then the text stands there, and it is tried again once the line is empty. Several are told at the same time, and nobody waits for one whose program does not read. <!-- sync: crates/kw-app/src/comebacks.rs::begin -->
- When it goes on in another way, for example because the user writes something or Claude Code continues by itself, the matter is over.

### Asleep

- For the next six hours such an agent counts as one that works, so that the computer stays awake for it. <!-- sync: crates/kw-core/src/comeback.rs::SOON --> When it cannot go on then, because it asks something or has a draft on its line, that ends after ten minutes. <!-- sync: crates/kw-core/src/comeback.rs::LATE -->
- The daemon keeps no list: an agent that was started again after the end of the daemon waits for the user.
