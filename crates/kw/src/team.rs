//! Agents that work together: runs, tasks, workers, mail, and decisions of the user.

use std::collections::HashSet;
use std::process::ExitCode;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

use clap::Subcommand;
use kw_app::api::{Candidate, NewWorker, Recipient, Reply, Request, RunDetails, State, WorkPlace};
use kw_core::graph::{Node, NodeKind, NodeState, forest};
use kw_core::id::{AgentId, DecisionId, MailId, RunId, TaskId, WorkerId};
use kw_core::orchestration::{Decision, Mail, MailKind, NewTask, Run, Task, TaskState, Worker, WorkerState};
use kw_ipc::Client;

use crate::agents::{Kind, ago, piped};
use crate::{App, Result, TIMED_OUT, absolute, caller, print, show_for_sure};

/// What an agent needs to know to work with others.
const GUIDE: &str = include_str!("guide.md");

/// Longest time anybody waits, in seconds. A larger number would not fit into a point in time.
const MAX_WAIT: u64 = 365 * 24 * 3600;

#[derive(Subcommand)]
pub enum RunCommand {
    /// Start a run and coordinate it from this terminal.
    Create {
        /// What shall be reached. `-` reads it from standard input.
        #[arg(allow_hyphen_values = true)]
        objective: String,
    },
    List,
    /// Tasks, workers and decisions of a run. Defaults to the run of this terminal.
    Show {
        run: Option<String>,
    },
    /// Coordinate a run from this terminal from now on.
    Use {
        run: String,
    },
    /// End a run. Its tasks and mail can still be read.
    Close {
        run: String,
    },
    /// Delete a run with everything in it.
    Forget {
        run: String,
    },
}

#[derive(Subcommand)]
pub enum TaskCommand {
    /// Add a task. Its text is all a worker gets, so it has to say everything.
    Add {
        /// `-` reads it from standard input.
        #[arg(allow_hyphen_values = true)]
        spec: String,
        #[arg(long, allow_hyphen_values = true)]
        title: Option<String>,
        /// Tasks that have to be completed first.
        #[arg(long)]
        after: Vec<String>,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        run: Option<String>,
    },
    List {
        #[arg(long)]
        run: Option<String>,
    },
    Show {
        task: String,
    },
    /// Finish a task without a worker.
    Done {
        task: String,
        #[arg(allow_hyphen_values = true)]
        result: Option<String>,
        /// Give it up instead.
        #[arg(long)]
        failed: bool,
    },
    /// Let a finished or failed task be done again.
    Reopen {
        task: String,
    },
}

#[derive(Subcommand)]
pub enum WorkerCommand {
    /// Give a task to an agent: a new one, or one that runs already (--to).
    Start {
        task: String,
        /// Kind of the new agent.
        #[arg(long, required_unless_present = "to")]
        agent: Option<Kind>,
        #[arg(long)]
        model: Option<String>,
        /// Let it work in a new worktree of the current project with this name.
        #[arg(long, value_name = "NAME")]
        new_worktree: Option<String>,
        /// Branch or commit the new worktree starts from.
        #[arg(long, requires = "new_worktree")]
        base: Option<String>,
        /// Let it work in this worktree. Without any of these it works in the current folder.
        #[arg(long, conflicts_with = "new_worktree")]
        worktree: Option<String>,
        #[arg(long, conflicts_with_all = ["new_worktree", "worktree"])]
        dir: Option<std::path::PathBuf>,
        /// An agent that runs already.
        #[arg(long, conflicts_with_all = ["agent", "model", "new_worktree", "worktree", "dir"])]
        to: Option<String>,
        /// Also when that agent has not told what it is doing.
        #[arg(long, requires = "to")]
        unsure: bool,
        /// Try a failed task again.
        #[arg(long)]
        retry: bool,
    },
    List {
        #[arg(long)]
        run: Option<String>,
    },
    Show {
        worker: String,
    },
    /// End the terminal of a worker. Its task is free again.
    Stop {
        worker: String,
    },
    /// Take the task away from a worker, but let its agent run.
    Abandon {
        worker: String,
    },
    /// For workers: report that the task is finished.
    Done {
        /// What was done and how it was checked. `-` reads it from standard input.
        #[arg(allow_hyphen_values = true)]
        report: String,
        /// Your worker id. Without it, the task this terminal has now or had last.
        #[arg(long)]
        worker: Option<String>,
        /// The task could not be finished.
        #[arg(long)]
        failed: bool,
    },
    /// For workers: say in one line where you are.
    Note {
        #[arg(allow_hyphen_values = true)]
        note: String,
    },
}

#[derive(Subcommand)]
pub enum MailCommand {
    /// Send a message. A worker writes to its coordinator, unless told otherwise.
    Send {
        /// `-` reads it from standard input.
        #[arg(allow_hyphen_values = true)]
        text: String,
        /// `coordinator`, `all` workers, or the id of a worker.
        #[arg(long, default_value = "coordinator")]
        to: String,
        #[arg(long)]
        run: Option<String>,
    },
    /// Read new messages of this terminal.
    Check {
        /// Wait for one, at most this many seconds. Exits with 75 when the time is up.
        #[arg(long, num_args = 0..=1, default_missing_value = "120")]
        wait: Option<u64>,
    },
    /// All messages of a run, also the ones that were read.
    List {
        #[arg(long)]
        run: Option<String>,
    },
    /// Answer a question.
    Answer {
        mail: String,
        #[arg(allow_hyphen_values = true)]
        text: String,
    },
}

#[derive(Subcommand)]
pub enum DecisionCommand {
    /// Ask the user. The task waits until they have decided.
    Ask {
        task: String,
        #[arg(allow_hyphen_values = true)]
        question: String,
        #[arg(long = "option")]
        options: Vec<String>,
    },
    /// Decide.
    Answer {
        decision: String,
        #[arg(allow_hyphen_values = true)]
        answer: String,
    },
    List {
        #[arg(long)]
        run: Option<String>,
    },
}

fn task_state(state: TaskState) -> &'static str {
    match state {
        TaskState::Pending => "waits",
        TaskState::Ready => "ready",
        TaskState::Running => "running",
        TaskState::Blocked => "undecided",
        TaskState::Completed => "completed",
        TaskState::Failed => "failed",
    }
}

fn worker_state(worker: &Worker) -> &'static str {
    match worker.state {
        WorkerState::Starting => "starting",
        WorkerState::Unconfirmed => "unconfirmed",
        WorkerState::Working if worker.stalled => "rests",
        WorkerState::Working => "working",
        WorkerState::Stopping => "stopping",
        WorkerState::CutOff => "cut off",
        WorkerState::Succeeded => "succeeded",
        WorkerState::Failed => "failed",
        WorkerState::Stopped => "stopped",
        WorkerState::Abandoned => "abandoned",
    }
}

fn first_line(text: &str) -> &str {
    text.trim().lines().next().unwrap_or_default()
}

fn run_line(run: &Run) -> String {
    let state = if run.is_open() { "open" } else { "closed" };
    format!("{}  {state:<6}  {}", run.id, first_line(&run.objective))
}

fn task_line(task: &Task) -> String {
    format!("{}  {:<9}  {}", task.id, task_state(task.state), task.title)
}

fn worker_line(worker: &Worker) -> String {
    let note = worker.note.as_deref().or(worker.outcome.as_deref()).map(first_line).unwrap_or_default();
    let (id, task, session) = (&worker.id, &worker.task, &worker.session);
    format!("{id}  {:<11}  {:<8}  {task}  {session}  {note}", worker_state(worker), worker.kind.id())
}

fn decision_line(decision: &Decision) -> String {
    let answer = decision.answer.as_deref().map_or_else(|| "open".into(), |answer| format!("decided: {answer}"));
    let options =
        if decision.options.is_empty() { String::new() } else { format!("  [{}]", decision.options.join(" | ")) };
    format!("{}  {}  {answer}  {}{options}", decision.id, decision.task, decision.question)
}

fn mail_text(mail: &Mail) -> String {
    let kind = match mail.kind {
        MailKind::Note => "message",
        MailKind::Question => "question",
        MailKind::Answer => "answer",
        MailKind::Report => "report",
        MailKind::Alert => "alert",
    };
    let hint = if mail.kind == MailKind::Question && mail.answer.is_none() {
        format!("\n(answer with: sr mail answer {} \"<text>\")", mail.id)
    } else {
        String::new()
    };
    format!("{}  {kind} from {} to {}\n{}{hint}", mail.id, mail.from, mail.to, mail.body.trim_end())
}

fn details_text(details: &RunDetails) -> String {
    let mut lines = vec![run_line(&details.run)];
    let mut section = |title: &str, own: Vec<String>| {
        if !own.is_empty() {
            lines.push(format!("\n{title}"));
            lines.extend(own);
        }
    };
    section("tasks", details.tasks.iter().map(task_line).collect());
    section("workers", details.workers.iter().map(worker_line).collect());
    section("decisions", details.decisions.iter().map(decision_line).collect());
    lines.join("\n")
}

fn mark(state: NodeState) -> &'static str {
    match state {
        NodeState::Unknown => "?",
        NodeState::Idle => "○",
        NodeState::Working => "●",
        NodeState::Background => "◐",
        NodeState::NeedsYou => "!",
        NodeState::Done => "✓",
        NodeState::Failed => "✗",
        NodeState::Stopped => "■",
    }
}

fn draw(node: &Node, before: &str, below: &str, lines: &mut Vec<String>) {
    let time = ago(node.ended_at.unwrap_or(node.started_at));
    let task = node.task.as_deref().map(|task| format!("  {}", first_line(task))).unwrap_or_default();
    let place = node.session.as_ref().filter(|_| node.kind != NodeKind::Subagent && node.kind != NodeKind::Run);
    let place = place.map(|session| format!("  {session}")).unwrap_or_default();
    let doubt = if node.has_known_parent { "" } else { "  (parent unknown)" };
    lines.push(format!("{before}{} {}{task}  {time}{place}{doubt}", mark(node.state), first_line(&node.label)));
    let last = node.children.len().saturating_sub(1);
    for (at, child) in node.children.iter().enumerate() {
        let (branch, rest) = if at == last { ("└─ ", "   ") } else { ("├─ ", "│  ") };
        draw(child, &format!("{below}{branch}"), &format!("{below}{rest}"), lines);
    }
}

/// The one id that begins with `wanted`. Otherwise the daemon tells what is wrong with it.
fn full(wanted: &str, ids: impl Iterator<Item = String>) -> String {
    let mut found = ids.filter(|id| wanted.len() > 4 && id.starts_with(wanted));
    found.next().filter(|_| found.next().is_none()).unwrap_or_else(|| wanted.to_owned())
}

fn run_id(state: &State, wanted: &str) -> RunId {
    RunId::new(full(wanted, state.teams.runs.iter().map(|run| run.id.to_string())))
}

fn task_id(state: &State, wanted: &str) -> TaskId {
    TaskId::new(full(wanted, state.teams.tasks.iter().map(|task| task.id.to_string())))
}

fn worker_id(state: &State, wanted: &str) -> WorkerId {
    WorkerId::new(full(wanted, state.teams.workers.iter().map(|worker| worker.id.to_string())))
}

fn text_of(text: String) -> Result<String> {
    let text = piped(Some(text))?.unwrap_or_default();
    if text.trim().is_empty() { Err("the text is empty".into()) } else { Ok(text) }
}

impl App {
    fn details(&mut self, run: Option<&str>) -> Result<RunDetails> {
        let state = self.state()?;
        match self.ask(&Request::ShowRun { run: run.map(|run| run_id(&state, run)) })? {
            Reply::RunDetails(details) => Ok(*details),
            other => Err(format!("unexpected answer: {other:?}").into()),
        }
    }

    /// Prints what the daemon answers to an orchestration request.
    fn tell(&mut self, request: &Request) -> Result<()> {
        let reply = self.ask(request)?;
        self.show(&reply, || match &reply {
            Reply::Run(run) => run_line(run),
            Reply::Task(task) => task_line(task),
            Reply::Worker(worker) => worker_line(worker),
            Reply::Reported { worker, late: false } => worker_line(worker),
            Reply::Reported { worker, late: true } => {
                format!(
                    "{}\nThe task had moved on, so the coordinator got the report as a message.",
                    worker_line(worker)
                )
            }
            Reply::Decision(decision) => decision_line(decision),
            Reply::Mail(mail) => mail.iter().map(mail_text).collect::<Vec<_>>().join("\n\n"),
            _ => "done".into(),
        })
    }

    pub fn run_command(&mut self, command: RunCommand) -> Result<()> {
        let state = self.state()?;
        let request = match command {
            RunCommand::Create { objective } => Request::CreateRun { objective: text_of(objective)? },
            RunCommand::List => {
                let Reply::Runs(runs) = self.ask(&Request::ListRuns)? else { return Err("unexpected answer".into()) };
                return self.show(&runs, || runs.iter().map(run_line).collect::<Vec<_>>().join("\n"));
            }
            RunCommand::Show { run } => {
                let details = self.details(run.as_deref())?;
                return self.show(&details, || details_text(&details));
            }
            RunCommand::Use { run } => Request::UseRun { run: run_id(&state, &run) },
            RunCommand::Close { run } => Request::CloseRun { run: run_id(&state, &run) },
            RunCommand::Forget { run } => Request::ForgetRun { run: run_id(&state, &run) },
        };
        self.tell(&request)
    }

    pub fn task_command(&mut self, command: TaskCommand) -> Result<()> {
        let state = self.state()?;
        let request = match command {
            TaskCommand::Add { spec, title, after, parent, run } => {
                let after = after.iter().map(|task| task_id(&state, task)).collect();
                let parent = parent.map(|task| task_id(&state, &task));
                let task = NewTask { title, spec: text_of(spec)?, after, parent };
                Request::AddTask { run: run.map(|run| run_id(&state, &run)), task }
            }
            TaskCommand::List { run } => {
                let tasks = self.details(run.as_deref())?.tasks;
                return self.show(&tasks, || tasks.iter().map(task_line).collect::<Vec<_>>().join("\n"));
            }
            TaskCommand::Show { task } => {
                let id = task_id(&state, &task);
                let run = state.teams.tasks.iter().find(|task| task.id == id).map(|task| task.run.to_string());
                let tasks = self.details(run.as_deref())?.tasks;
                let task = tasks.iter().find(|task| task.id == id).ok_or_else(|| format!("no task `{task}`"))?;
                return self.show(task, || {
                    let result = task.result.as_ref().map(|result| format!("\n\nresult:\n{result}"));
                    format!("{}\n\n{}{}", task_line(task), task.spec, result.unwrap_or_default())
                });
            }
            TaskCommand::Done { task, result, failed } => {
                Request::SettleTask { task: task_id(&state, &task), succeeded: !failed, result: piped(result)? }
            }
            TaskCommand::Reopen { task } => Request::ReopenTask { task: task_id(&state, &task) },
        };
        self.tell(&request)
    }

    fn new_worker(&mut self, command: WorkerCommand) -> Result<Request> {
        let WorkerCommand::Start { task, agent, model, new_worktree, base, worktree, dir, to, unsure, retry } = command
        else {
            return Err("not a new worker".into());
        };
        let who = if let Some(wanted) = to {
            let agent: AgentId = self.agent_named(&wanted)?.id;
            Candidate::Running { agent, unsure }
        } else {
            let kind = agent.ok_or("name the kind of agent with --agent, or a running one with --to")?.0;
            let place = match (new_worktree, worktree, dir) {
                (Some(name), ..) => WorkPlace::NewWorktree { project: self.workspace(None)?.project, name, base },
                (_, Some(wanted), _) => WorkPlace::Workspace(self.workspace(Some(&wanted))?.id),
                (.., Some(dir)) => WorkPlace::Folder(absolute(dir)?),
                _ => WorkPlace::Folder(std::env::current_dir()?),
            };
            Candidate::New { kind, model, place }
        };
        Ok(Request::StartWorker(NewWorker { task: task_id(&self.state()?, &task), who, retry }))
    }

    pub fn worker_command(&mut self, command: WorkerCommand) -> Result<()> {
        let state = self.state()?;
        let request = match command {
            start @ WorkerCommand::Start { .. } => self.new_worker(start)?,
            WorkerCommand::List { run } => {
                let workers = self.details(run.as_deref())?.workers;
                return self.show(&workers, || workers.iter().map(worker_line).collect::<Vec<_>>().join("\n"));
            }
            WorkerCommand::Show { worker } => {
                let id = worker_id(&state, &worker);
                let run =
                    state.teams.workers.iter().find(|worker| worker.id == id).map(|worker| worker.run.to_string());
                let workers = self.details(run.as_deref())?.workers;
                let worker = workers.iter().find(|worker| worker.id == id);
                let worker = worker.ok_or_else(|| format!("no worker `{id}`"))?;
                return self.show(worker, || {
                    let outcome = worker.outcome.as_ref().map(|outcome| format!("\n\n{outcome}")).unwrap_or_default();
                    format!("{}{outcome}", worker_line(worker))
                });
            }
            WorkerCommand::Stop { worker } => Request::StopWorker { worker: worker_id(&state, &worker) },
            WorkerCommand::Abandon { worker } => Request::AbandonWorker { worker: worker_id(&state, &worker) },
            WorkerCommand::Done { report, worker, failed } => {
                Request::ReportWork { worker: worker.map(WorkerId::new), succeeded: !failed, report: text_of(report)? }
            }
            WorkerCommand::Note { note } => Request::NoteWork { note },
        };
        self.tell(&request)
    }

    pub fn mail_command(mut self, command: MailCommand) -> Result<ExitCode> {
        let state = self.state()?;
        match command {
            MailCommand::Send { text, to, run } => {
                let to = match to.as_str() {
                    "coordinator" => Recipient::Coordinator,
                    "all" => Recipient::Workers,
                    worker => Recipient::Worker(worker_id(&state, worker)),
                };
                let run = run.map(|run| run_id(&state, &run));
                self.tell(&Request::SendMail { run, to, body: text_of(text)? })?;
            }
            MailCommand::Check { wait } => {
                let request = Request::NextMail;
                let found = self.until(wait, &request, |reply| match reply {
                    Reply::Mail(mail) if !mail.is_empty() => Some(mail),
                    _ => None,
                })?;
                if let (None, Some(seconds)) = (&found, wait) {
                    eprintln!("no mail after {seconds} seconds");
                    return Ok(ExitCode::from(TIMED_OUT));
                }
                let mail = found.unwrap_or_default();
                show_for_sure(self.json, &mail, || {
                    let texts: Vec<_> = mail.iter().map(mail_text).collect();
                    if texts.is_empty() { "no new mail".into() } else { texts.join("\n\n") }
                })?;
                self.has_read(&mail)?;
            }
            MailCommand::List { run } => {
                let mail = self.details(run.as_deref())?.mail;
                self.show(&mail, || mail.iter().map(mail_text).collect::<Vec<_>>().join("\n\n"))?;
            }
            MailCommand::Answer { mail, text } => {
                self.tell(&Request::Answer { mail: MailId::new(mail), text: text_of(text)? })?;
            }
        }
        Ok(ExitCode::SUCCESS)
    }

    /// Asks the daemon until it has something, once when there is nothing to wait for. It is asked again only after
    /// something has changed.
    fn until<T>(
        &mut self,
        wait: Option<u64>,
        request: &Request,
        found: impl Fn(Reply) -> Option<T>,
    ) -> Result<Option<T>> {
        let Some(seconds) = wait else { return Ok(found(self.ask(request)?)) };
        let until = Instant::now() + Duration::from_secs(seconds.min(MAX_WAIT));
        let endpoint = kw_ipc::Endpoint::new(crate::daemon::home()?);
        // Listens before it asks, so nothing that happens in between is missed.
        let mut states = Client::connect(&endpoint, caller())?.subscribe()?;
        let (sender, changed) = std::sync::mpsc::sync_channel(1);
        std::thread::spawn(move || {
            while states.recv().is_ok() {
                // A full channel tells the same: something has changed.
                if let Err(std::sync::mpsc::TrySendError::Disconnected(())) = sender.try_send(()) {
                    return;
                }
            }
        });
        loop {
            if let Some(result) = found(self.ask(request)?) {
                return Ok(Some(result));
            }
            match changed.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(()) => {}
                Err(RecvTimeoutError::Timeout) => return Ok(None),
                Err(RecvTimeoutError::Disconnected) => return Err("the connection was lost".into()),
            }
        }
    }

    pub fn ask_coordinator(mut self, question: String, wait: Option<u64>) -> Result<ExitCode> {
        let Reply::Mail(asked) = self.ask(&Request::Ask { question: text_of(question)? })? else {
            return Err("unexpected answer".into());
        };
        let question = asked.first().ok_or("unexpected answer")?;
        if wait.is_none() {
            self.show(question, || {
                format!("{}  asked. End your turn now; you are told when the answer is there.", question.id)
            })?;
            return Ok(ExitCode::SUCCESS);
        }
        let request = Request::AnswerTo { mail: question.id.clone() };
        let answer = self.until(wait, &request, |reply| match reply {
            Reply::Mail(mail) => mail.into_iter().next(),
            _ => None,
        })?;
        let Some(answer) = answer else {
            eprintln!("no answer yet; end your turn, and you are told when it is there");
            return Ok(ExitCode::from(TIMED_OUT));
        };
        show_for_sure(self.json, &answer, || answer.body.clone())?;
        self.has_read(&[answer])?;
        Ok(ExitCode::SUCCESS)
    }

    /// Mail counts as read only after it was printed.
    fn has_read(&mut self, mail: &[Mail]) -> Result<()> {
        if !mail.is_empty() {
            self.ask(&Request::ReadMail { mail: mail.iter().map(|mail| mail.id.clone()).collect() })?;
        }
        Ok(())
    }

    pub fn decision_command(&mut self, command: DecisionCommand) -> Result<()> {
        let state = self.state()?;
        let request = match command {
            DecisionCommand::Ask { task, question, options } => {
                Request::AskUser { task: task_id(&state, &task), question: text_of(question)?, options }
            }
            DecisionCommand::Answer { decision, answer } => {
                let ids = state.teams.decisions.iter().map(|decision| decision.id.to_string());
                Request::Decide { decision: DecisionId::new(full(&decision, ids)), answer: text_of(answer)? }
            }
            DecisionCommand::List { run } => {
                let decisions = self.details(run.as_deref())?.decisions;
                return self.show(&decisions, || decisions.iter().map(decision_line).collect::<Vec<_>>().join("\n"));
            }
        };
        self.tell(&request)
    }

    /// Agents, the workers they started, and their subagents.
    pub fn tree(&mut self, project: Option<&str>) -> Result<()> {
        self.ask(&Request::FindAgents)?;
        let state = self.state()?;
        let mut trees = forest(&state.agents, &state.teams);
        if let Some(wanted) = project {
            let project = self.project_named(wanted)?;
            let own = state.workspaces.iter().filter(|workspace| workspace.project == project);
            let own: HashSet<_> = own.map(|workspace| &workspace.id).collect();
            trees.retain(|tree| tree.is_in(&own));
        }
        self.show(&trees, || {
            let mut lines = Vec::new();
            for tree in &trees {
                draw(tree, "", "", &mut lines);
            }
            if lines.is_empty() { "no agents".into() } else { lines.join("\n") }
        })
    }
}

pub fn guide() {
    print(GUIDE.trim_end());
}
