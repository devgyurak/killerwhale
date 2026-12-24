//! What agents are told.

use super::{Task, Worker};

/// Longest text of a task. It is one argument of the agent's command line, and Linux allows 128 KiB for one.
pub const MAX_SPEC: usize = 64 * 1024;

/// First prompt of a worker. It names itself by its terminal, so it needs no ids and cannot mix them up.
pub fn brief(task: &Task, worker: &Worker) -> String {
    let (title, spec, id) = (&task.title, &task.spec, &worker.id);
    format!(
        "You are a worker in killerwhale. A coordinator gave you one task, and works on while you do it.

Rules:
- Do only this task. Your worker id is {id}. A text of several lines can be passed on standard input with `-`.
- When you are finished, always report, with what you did and how you checked it:
  \"$KILLERWHALE_CLI\" worker done --worker {id} \"<report>\"
- If you cannot finish, report that:
  \"$KILLERWHALE_CLI\" worker done --worker {id} --failed \"<reason>\"
- If a decision is not yours to make, ask, and then end your turn. You are told when the answer is there:
  \"$KILLERWHALE_CLI\" ask \"<question>\"
- During long work, say in one line where you are:
  \"$KILLERWHALE_CLI\" worker note \"<progress>\"

=== TASK: {title} ===
{spec}"
    )
}

/// Wakes an agent that has mail. The mail itself is not typed: it stays until the agent has fetched it.
pub fn pointer(unread: usize) -> String {
    let messages = if unread == 1 { "1 new message".into() } else { format!("{unread} new messages") };
    format!("You have {messages} in killerwhale. Read with: \"$KILLERWHALE_CLI\" mail check")
}
