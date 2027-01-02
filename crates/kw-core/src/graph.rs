//! Who works for whom: runs, their coordinators and workers, and the subagents each of them started.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::agent::{Activity, Agent, AgentKind, Outcome, Parent, Subagent};
use crate::id::{RunId, SessionId, WorkerId, WorkspaceId};
use crate::orchestration::{Overview, Run, Task, Worker, WorkerState};
use crate::project::Millis;
use crate::story::Member;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind {
    /// Several agents that work towards one goal.
    Run,
    Agent,
    /// An agent, or one that is gone, with a task of a run.
    Worker,
    Subagent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeState {
    Unknown,
    Idle,
    Working,
    /// Waiting for work in the background after the turn is over.
    Background,
    NeedsYou,
    Done,
    Failed,
    /// It ended before it was done, or was ended.
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    /// Stays the same for as long as the node exists.
    pub id: String,
    pub kind: NodeKind,
    /// Name of the agent, kind of the subagent, or the goal.
    pub label: String,
    /// None for subagents and runs.
    pub agent: Option<AgentKind>,
    /// What it works on.
    pub task: Option<String>,
    pub state: NodeState,
    pub workspace: Option<WorkspaceId>,
    pub session: Option<SessionId>,
    /// The subagent, for those who want to see what it does.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<Member>,
    pub started_at: Millis,
    pub ended_at: Option<Millis>,
    /// False when it is not known who started it. It is shown below its agent then.
    pub has_known_parent: bool,
    pub children: Vec<Node>,
}

impl Node {
    /// This one and all below it.
    pub fn count(&self) -> usize {
        1 + self.children.iter().map(Self::count).sum::<usize>()
    }

    /// Does anybody in this tree work in one of these workspaces?
    pub fn is_in(&self, workspaces: &HashSet<&WorkspaceId>) -> bool {
        self.workspace.as_ref().is_some_and(|own| workspaces.contains(own))
            || self.children.iter().any(|child| child.is_in(workspaces))
    }
}

fn state_of(agent: &Agent) -> NodeState {
    if !agent.is_alive() {
        return NodeState::Stopped;
    }
    match agent.status.activity {
        Activity::Unknown => NodeState::Unknown,
        Activity::Idle => NodeState::Idle,
        Activity::Working => NodeState::Working,
        Activity::Background => NodeState::Background,
        Activity::NeedsYou(_) => NodeState::NeedsYou,
        Activity::Done(Outcome::Completed) => NodeState::Done,
        Activity::Done(Outcome::Failed) => NodeState::Failed,
        Activity::Done(Outcome::Interrupted) => NodeState::Stopped,
    }
}

fn crew_node(agent: &Agent, member: &Subagent, below: &HashMap<&str, Vec<&Subagent>>) -> Node {
    let children = below.get(member.id.as_str()).into_iter().flatten();
    Node {
        id: format!("{}/{}", agent.id, member.id),
        kind: NodeKind::Subagent,
        label: member.kind.clone().unwrap_or_else(|| "subagent".into()),
        agent: None,
        task: member.task.clone(),
        state: if member.is_alive() { NodeState::Working } else { NodeState::Done },
        workspace: if member.cwd.is_some() { &member.workspace } else { &agent.workspace }.clone(),
        session: agent.session.clone(),
        member: Some(Member {
            agent: agent.id.clone(),
            kind: agent.kind,
            conversation: member.conversation.clone(),
            id: member.id.clone(),
        }),
        started_at: member.started_at,
        ended_at: member.ended_at,
        has_known_parent: member.parent != Parent::Unknown,
        children: children.map(|child| crew_node(agent, child, below)).collect(),
    }
}

/// The subagents of an agent as they started each other.
fn crew(agent: &Agent) -> Vec<Node> {
    let members = agent.crew.members();
    // A subagent starts only what is newer than itself, so a parent further down the list would close a circle.
    let place: HashMap<_, _> = members.iter().enumerate().map(|(at, member)| (member.id.as_str(), at)).collect();
    let mut below: HashMap<&str, Vec<&Subagent>> = HashMap::new();
    let mut top = Vec::new();
    for (at, member) in members.iter().enumerate() {
        match &member.parent {
            Parent::Subagent(id) if place.get(id.as_str()).is_some_and(|parent| *parent < at) => {
                below.entry(id).or_default().push(member);
            }
            _ => top.push(member),
        }
    }
    top.into_iter().map(|member| crew_node(agent, member, &below)).collect()
}

fn agent_node(agent: &Agent) -> Node {
    Node {
        id: agent.id.to_string(),
        kind: NodeKind::Agent,
        label: agent.kind.label().to_owned(),
        agent: Some(agent.kind),
        task: agent.task.clone(),
        state: state_of(agent),
        workspace: agent.workspace.clone(),
        session: agent.session.clone(),
        member: None,
        started_at: agent.started_at,
        ended_at: agent.ended_at,
        has_known_parent: true,
        children: crew(agent),
    }
}

struct Forest<'a> {
    agents: &'a [Agent],
    overview: &'a Overview,
    tasks: HashMap<&'a str, &'a Task>,
    /// Runs and agents that have a place already.
    placed: HashSet<&'a str>,
}

impl<'a> Forest<'a> {
    /// The agent a terminal shows.
    fn agent_in(&self, session: &SessionId) -> Option<&'a Agent> {
        let own = self.agents.iter().filter(|agent| agent.session.as_ref() == Some(session));
        own.max_by_key(|agent| (agent.is_alive(), agent.started_at))
    }

    fn worker(&mut self, worker: &'a Worker) -> Node {
        // Later users of the terminal are not this worker.
        let agent = self.agent_in(&worker.session).filter(|_| worker.state.is_active());
        let task = self.tasks.get(worker.task.as_str()).copied();
        let state = match worker.state {
            WorkerState::Starting | WorkerState::Unconfirmed => NodeState::Unknown,
            WorkerState::Working | WorkerState::Stopping => agent.map_or(NodeState::Unknown, state_of),
            WorkerState::Succeeded => NodeState::Done,
            WorkerState::Failed => NodeState::Failed,
            WorkerState::CutOff | WorkerState::Stopped | WorkerState::Abandoned => NodeState::Stopped,
        };
        let mut children = Vec::new();
        if let Some(agent) = agent {
            self.placed.insert(agent.id.as_str());
            children.extend(crew(agent));
            // It may coordinate a run of its own.
            let own = self.overview.runs.iter().filter(|run| run.coordinator.as_ref() == Some(&worker.session));
            let own: Vec<_> = own.filter(|run| !self.placed.contains(run.id.as_str())).collect();
            children.extend(own.into_iter().map(|run| self.run(run)));
        }
        children.extend(self.workers(&worker.run, Some(&worker.id)));
        Node {
            id: worker.id.to_string(),
            kind: NodeKind::Worker,
            label: worker.kind.label().to_owned(),
            agent: Some(worker.kind),
            task: worker.note.clone().or_else(|| task.map(|task| task.title.clone())),
            state,
            workspace: worker.workspace.clone(),
            session: Some(worker.session.clone()),
            member: None,
            started_at: worker.started_at,
            ended_at: worker.ended_at,
            has_known_parent: true,
            children,
        }
    }

    fn workers(&mut self, run: &RunId, parent: Option<&WorkerId>) -> Vec<Node> {
        let all = self.overview.workers.iter();
        let own: Vec<_> = all.filter(|worker| worker.run == *run && worker.parent.as_ref() == parent).collect();
        own.into_iter().map(|worker| self.worker(worker)).collect()
    }

    fn run(&mut self, run: &'a Run) -> Node {
        self.placed.insert(run.id.as_str());
        let coordinator = run.coordinator.as_ref().and_then(|session| self.agent_in(session));
        let coordinator = coordinator.filter(|agent| self.placed.insert(agent.id.as_str())).map(agent_node);
        let workers = self.workers(&run.id, None);
        let active: Vec<_> = coordinator.iter().chain(&workers).collect();
        let state = if active.iter().any(|node| node.state == NodeState::Working) {
            NodeState::Working
        } else if active.iter().any(|node| node.state == NodeState::Background) {
            NodeState::Background
        } else {
            NodeState::Idle
        };
        let children = match coordinator {
            Some(mut coordinator) => {
                coordinator.children.extend(workers);
                vec![coordinator]
            }
            None => workers,
        };
        Node {
            id: run.id.to_string(),
            kind: NodeKind::Run,
            label: run.objective.clone(),
            agent: None,
            task: None,
            state,
            workspace: run.workspace.clone(),
            session: run.coordinator.clone(),
            member: None,
            started_at: run.created_at,
            ended_at: run.closed_at,
            has_known_parent: true,
            children,
        }
    }
}

/// Everybody who works, below whoever they work for.
pub fn forest(agents: &[Agent], overview: &Overview) -> Vec<Node> {
    let tasks = overview.tasks.iter().map(|task| (task.id.as_str(), task)).collect();
    let mut forest = Forest { agents, overview, tasks, placed: HashSet::new() };
    let is_worker = |session: &SessionId| {
        overview.workers.iter().any(|worker| worker.state.is_active() && worker.session == *session)
    };
    let (below, top): (Vec<_>, Vec<_>) =
        overview.runs.iter().partition(|run| run.coordinator.as_ref().is_some_and(is_worker));
    let mut trees: Vec<_> = top.into_iter().map(|run| forest.run(run)).collect();
    // Two agents that work for each other are below nobody.
    for run in below {
        if !forest.placed.contains(run.id.as_str()) {
            trees.push(forest.run(run));
        }
    }
    let alone = agents.iter().filter(|agent| agent.is_alive() && !forest.placed.contains(agent.id.as_str()));
    trees.extend(alone.map(agent_node));
    trees
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::agent::{AgentKind, Crew, CrewEvent, Outcome, Signal, Source, Status};
    use crate::id::{AgentId, TaskId};
    use crate::orchestration::{Board, Hired, NewTask, Now};

    fn ses(name: &str) -> SessionId {
        SessionId::new(name)
    }

    fn agent(name: &str, crew: Crew) -> Agent {
        Agent {
            id: AgentId::new(format!("agent {name}")),
            kind: AgentKind::Claude,
            session: Some(ses(name)),
            workspace: Some(WorkspaceId::new(format!("ws {name}"))),
            cwd: "/w".into(),
            conversation: None,
            pid: Some(1),
            pid_since: None,
            task: None,
            status: Status::found(0),
            started_at: 0,
            began_at: 0,
            title_owner: false,
            in_front: false,
            title_applied_at: 0,
            folders: Vec::new(),
            title_seen: false,
            ended_at: None,
            cut_off: false,
            limited: None,
            crew,
        }
    }

    fn started(crew: &mut Crew, by: Option<&str>, id: &str) {
        let kind = Some(format!("kind {id}"));
        crew.apply(CrewEvent::Called { by: by.map(str::to_owned), kind: kind.clone(), task: None }, 0);
        crew.apply(CrewEvent::Started { id: id.into(), kind, by: None, task: None }, 0);
    }

    fn fresh() -> String {
        static LAST: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        format!("{:06}", LAST.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }

    const NOW: Now<'static> = Now { time: 1, fresh: &fresh };

    fn hire(board: &mut Board, run: &RunId, by: &str, terminal: &str) -> TaskId {
        let new = NewTask { spec: format!("task {terminal}"), ..NewTask::default() };
        let task = board.add_task(run, new, NOW).unwrap();
        let hired = Hired {
            kind: AgentKind::Codex,
            session: ses(terminal),
            own_terminal: true,
            by: Some(ses(by)),
            workspace: Some(WorkspaceId::new("ws app")),
            retry: false,
        };
        let worker = board.hire(&task, hired, NOW).unwrap();
        board.confirmed(&worker);
        task
    }

    /// `label(child child(grandchild))`
    fn draw(nodes: &[Node]) -> String {
        let one = |node: &Node| {
            let name = node.task.as_ref().unwrap_or(&node.label);
            if node.children.is_empty() { name.clone() } else { format!("{name}({})", draw(&node.children)) }
        };
        nodes.iter().map(one).collect::<Vec<_>>().join(", ")
    }

    #[test]
    fn given_subagents_that_start_subagents_when_drawing_then_each_is_below_the_one_that_started_it() {
        // Given
        let mut crew = Crew::default();
        started(&mut crew, None, "a");
        started(&mut crew, Some("a"), "b");
        started(&mut crew, Some("b"), "c");
        crew.apply(CrewEvent::Started { id: "stray".into(), kind: None, by: None, task: None }, 0);

        // When
        let trees = forest(&[agent("boss", crew)], &Overview::default());

        // Then
        assert_eq!(draw(&trees), "Claude Code(kind a(kind b(kind c)), subagent)");
        assert_eq!(trees[0].children.iter().map(|node| node.has_known_parent).collect::<Vec<_>>(), [true, false]);
        assert_eq!(trees[0].count(), 5);
    }

    #[test]
    fn given_run_with_nested_workers_when_drawing_then_they_are_below_their_coordinator_with_their_subagents() {
        // Given
        let mut board = Board::default();
        let run = board.create_run("ship it".into(), Some(ses("boss")), None, NOW).unwrap();
        hire(&mut board, &run, "boss", "one");
        hire(&mut board, &run, "one", "two");
        let mut crew = Crew::default();
        started(&mut crew, None, "a");
        let agents = [agent("boss", Crew::default()), agent("one", crew), agent("two", Crew::default())];

        // When
        let trees = forest(&agents, &board.overview());

        // Then
        assert_eq!(draw(&trees), "ship it(Claude Code(task one(kind a, task two)))");
        assert!(trees[0].is_in(&HashSet::from([&WorkspaceId::new("ws app")])));
        assert!(!trees[0].is_in(&HashSet::from([&WorkspaceId::new("ws other")])));
    }

    #[test]
    fn given_worker_that_coordinates_a_run_of_its_own_when_drawing_then_that_run_is_below_it() {
        // Given
        let mut board = Board::default();
        let outer = board.create_run("outer".into(), Some(ses("boss")), None, NOW).unwrap();
        hire(&mut board, &outer, "boss", "one");
        let inner = board.create_run("inner".into(), Some(ses("one")), None, NOW).unwrap();
        hire(&mut board, &inner, "one", "two");

        // When
        let trees = forest(&["boss", "one", "two"].map(|name| agent(name, Crew::default())), &board.overview());

        // Then
        assert_eq!(draw(&trees), "outer(Claude Code(task one(inner(task two))))");
    }

    #[test]
    fn given_two_agents_that_work_for_each_other_when_drawing_then_both_runs_are_there_once() {
        // Given
        let mut board = Board::default();
        let first = board.create_run("first".into(), Some(ses("a")), None, NOW).unwrap();
        let second = board.create_run("second".into(), Some(ses("b")), None, NOW).unwrap();
        hire(&mut board, &first, "a", "b");
        hire(&mut board, &second, "b", "a");

        // When
        let trees = forest(&["a", "b"].map(|name| agent(name, Crew::default())), &board.overview());

        // Then
        assert_eq!(draw(&trees), "first(Claude Code(task b(second(task a))))");
    }

    #[test]
    fn given_run_whose_members_wait_for_background_work_when_drawn_then_the_run_waits_for_background_work_too() {
        // Given
        let mut board = Board::default();
        let run = board.create_run("ship it".into(), Some(ses("boss")), None, NOW).unwrap();
        hire(&mut board, &run, "boss", "one");
        let mut boss = agent("boss", Crew::default());
        let mut worker = agent("one", Crew::default());
        boss.status.apply(Signal::NewTurn, Source::Hook, 0);
        boss.status.apply(Signal::Finished { outcome: Outcome::Completed, background: true }, Source::Hook, 1);
        worker.status.apply(Signal::NewTurn, Source::Hook, 0);
        worker.status.apply(Signal::Finished { outcome: Outcome::Completed, background: true }, Source::Hook, 1);

        // When
        let trees = forest(&[boss, worker], &board.overview());

        // Then
        assert_eq!(trees[0].state, NodeState::Background);
        assert!(trees[0].children.iter().all(|child| child.state == NodeState::Background));
    }

    #[test]
    fn given_worker_that_is_done_when_its_agent_goes_on_then_the_agent_stands_alone_again() {
        // Given
        let mut board = Board::default();
        let run = board.create_run("ship it".into(), None, None, NOW).unwrap();
        hire(&mut board, &run, "nobody", "one");
        board.report(&ses("one"), None, true, "done".into(), NOW).unwrap();

        // When
        let trees = forest(&[agent("one", Crew::default())], &board.overview());

        // Then
        assert_eq!(draw(&trees), "ship it(task one), Claude Code");
        assert_eq!(trees[0].children[0].state, NodeState::Done);
    }
}
