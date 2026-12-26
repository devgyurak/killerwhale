# Working with other agents in killerwhale

`kw` is `"$KILLERWHALE_CLI"` inside a killerwhale terminal. Every command takes `--json`. For a text of several lines,
pass `-` and write it to standard input.

## Coordinate

1. `kw run create "<goal>"` makes this terminal the coordinator of a new run.
2. `kw task add "<text>"` for every piece of work. The text is all the worker gets: goal, files, limits, and how to
   check the result. `--after <task>` lets a task wait for another one.
3. `kw worker start <task> --agent claude --new-worktree <name>` starts an agent in a worktree of its own.
   - `--dir <folder>` or `--worktree <name>` uses an existing place. Two workers that write need two worktrees.
   - `--to <agent>` gives the task to an agent that runs already.
4. End your turn, or `kw mail check --wait`. You are woken up when a worker reports, asks, or is gone.
5. `kw mail answer <question> "<text>"` answers. `kw mail send --to <worker> "<text>"` tells a worker something.
6. Check what a worker reports before you rely on it. Its worktree and branch stay until somebody removes them.
7. `kw run close <run>` when everything is done.

Questions only the user can answer: `kw decision ask <task> "<question>" --option a --option b`. The task waits.
The user answers outside of the terminals of the run; do not answer for them.

## Look

- `kw run show`, `kw task show <task>`, `kw worker list`
- `kw agent tree` shows who works for whom, subagents included.
- `kw terminal read <terminal>` shows the screen of a worker.

## Applications of the desktop

`kw computer guide` tells how to read and operate the windows of other applications.

## When something goes wrong

- *unconfirmed*: nothing shows that the worker took its task. Look at its terminal.
- *rests*: it ended its turn without a report. Send it a message.
- *cut off*: killerwhale was restarted. `kw terminal restart <terminal>` continues the conversation, then send it a
  message.
- `kw worker stop <worker>` ends its terminal, `kw worker abandon <worker>` leaves the agent alone. Both free the task.
- `kw worker start <task> --retry …` tries a failed task again.

## As a worker

- `kw worker done --worker <your id> "<report>"` when finished, `--failed` when you cannot finish. Always do one of them.
- `kw ask "<question>"` asks the coordinator. End your turn; you are told when the answer is there, and
  `kw mail check` shows it.
- `kw worker note "<where you are>"` during long work.
- You may split your task with `kw task add` and start workers for the parts. They report and ask to you, as you do to
  the coordinator: end your turn, and answer with `kw mail answer`. Other tasks and workers are not yours to
  stop, settle, or answer for.
