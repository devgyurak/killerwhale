//! Subagents: what an agent starts to work for it, and what those start in turn.
//!
//! Grok, OpenCode, and Pi say who started a subagent. Others do not. But the call that starts one is an event of whoever
//! makes it, and the start follows, so the two are matched by the kind of the subagent and their order. Where that fails,
//! the parent is unknown.
//! Behavior: Orca src/shared/agent-hook-listener/providers/claude/lifecycle/claude-subagent-roster.ts

use std::collections::VecDeque;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::id::WorkspaceId;
use crate::path::any_path;
use crate::project::Millis;

/// Most subagents remembered for one agent.
const MOST: usize = 200;
/// Calls that were refused never lead to a start.
const MOST_AWAITED: usize = 64;
/// Longest id taken for one. Source: Orca, same file.
const ID_CHARS: usize = 64;
/// Events of a subagent that arrive so soon after its end were sent before it.
const LATE: Millis = 2_000;
/// After this time, one whose end may have been missed is not shown in later turns any more.
const LOST: Millis = 30 * 60 * 1000;
/// Marks subagents that are programs of their own.
pub(crate) const PROGRAM: &str = "pid:";
/// Marks subagents that their agent gives no id. A number follows.
pub(crate) const UNNAMED: &str = "nr:";
/// What Claude Code starts when no kind is given.
const DEFAULT_KIND: &str = "general-purpose";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Parent {
    /// The agent itself.
    Agent,
    /// Another subagent.
    Subagent(String),
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subagent {
    /// The agent's own id for it.
    pub id: String,
    pub parent: Parent,
    /// `Explore`, `code-reviewer`, or the name of the program.
    pub kind: Option<String>,
    /// What it was asked to do, in a few words.
    pub task: Option<String>,
    /// The one of its agent when it began. What it does is written down beside that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation: Option<String>,
    /// Folder of a program, when it is known. All others work where their agent does.
    #[serde(default, with = "any_path::option")]
    pub cwd: Option<PathBuf>,
    /// Owner of that folder.
    #[serde(default)]
    pub workspace: Option<WorkspaceId>,
    pub started_at: Millis,
    pub ended_at: Option<Millis>,
}

impl Subagent {
    pub fn is_alive(&self) -> bool {
        self.ended_at.is_none()
    }
}

/// A subagent as a list of running work names it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: String,
    pub kind: Option<String>,
    pub task: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrewEvent {
    /// The agent, or the subagent `by`, is about to start one.
    Called {
        by: Option<String>,
        kind: Option<String>,
        task: Option<String>,
    },
    Started {
        id: String,
        kind: Option<String>,
        /// Who started it, when the event says so.
        by: Option<Parent>,
        task: Option<String>,
    },
    /// The start of one that its agent gives no id.
    StartedUnnamed {
        kind: Option<String>,
        by: Option<Parent>,
        task: Option<String>,
    },
    /// The end of one like that. Without the task, it can be any of the same kind.
    EndedUnnamed {
        /// Some have an id only now. They end again after each message they get, without a new start.
        id: Option<String>,
        kind: Option<String>,
        task: Option<String>,
    },
    /// It did something.
    Seen {
        id: String,
        kind: Option<String>,
    },
    Ended {
        id: String,
    },
    /// The agent finished its turn. `running` is everything that goes on, or None when it did not say.
    TurnEnded {
        running: Option<Vec<Listed>>,
        teammates: bool,
    },
    NewTurn,
    /// A new turn of an agent that does not tell every end.
    NewTurnUnsure,
    /// A new turn of an agent whose subagents never outlive one.
    NewTurnAlone,
}

impl CrewEvent {
    /// Some agents name the conversation somebody acts in. The one of the agent itself means the agent.
    pub fn within(mut self, own: Option<&str>) -> Self {
        match &mut self {
            Self::Called { by, .. } if by.as_deref() == own => *by = None,
            Self::Started { by: Some(by), .. } | Self::StartedUnnamed { by: Some(by), .. } => {
                if matches!(&*by, Parent::Subagent(id) if Some(id.as_str()) == own) {
                    *by = Parent::Agent;
                }
            }
            _ => {}
        }
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Call {
    /// Unknown when it could as well be the call of somebody else.
    by: Parent,
    kind: Option<String>,
    task: Option<String>,
}

/// A program that an agent started and that is an agent itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub pid: u32,
    /// When it began, because numbers of processes are used again.
    pub started: Option<u64>,
    /// The program that started it, when that is one of these, too.
    pub parent: Option<(u32, Option<u64>)>,
    pub kind: &'static str,
}

impl Program {
    fn id_of((pid, started): (u32, Option<u64>)) -> String {
        format!("{PROGRAM}{pid}@{}", started.unwrap_or_default())
    }

    /// Its id among the subagents.
    pub fn id(&self) -> String {
        Self::id_of((self.pid, self.started))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Crew {
    members: Vec<Subagent>,
    /// Calls whose subagent has not started yet.
    #[serde(skip)]
    calls: Vec<Call>,
    /// Ids of unnamed ones that have ended.
    #[serde(skip)]
    ended: VecDeque<String>,
}

/// Teammates of Claude Code rest between messages and are listed under another id. Source: Orca, same file.
fn is_teammate(id: &str) -> bool {
    let hex = |rest: &str| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_hexdigit());
    id.starts_with('a') && id.rsplit_once('-').is_some_and(|(name, rest)| name.len() > 1 && hex(rest))
}

impl Crew {
    pub fn members(&self) -> &[Subagent] {
        &self.members
    }

    pub fn alive(&self) -> usize {
        self.members.iter().filter(|member| member.is_alive()).count()
    }

    /// Whether any member was reported as a subagent, not found as another agent program.
    pub fn has_subagents(&self) -> bool {
        self.members.iter().any(|member| !member.id.starts_with(PROGRAM))
    }

    /// Living hook-reported subagents, without separate agent programs.
    pub fn alive_subagents(&self) -> usize {
        self.members.iter().filter(|member| member.is_alive() && !member.id.starts_with(PROGRAM)).count()
    }

    fn find(&mut self, id: &str) -> Option<&mut Subagent> {
        self.members.iter_mut().find(|member| member.id == id)
    }

    /// The call that led to a start.
    fn take_call(&mut self, kind: Option<&str>) -> Option<Call> {
        let is_same = |call: &Call| Some(call.kind.as_deref().unwrap_or(DEFAULT_KIND)) == kind;
        let mut callers = self.calls.iter().filter(|call| is_same(call)).map(|call| &call.by);
        let first = callers.next();
        if callers.any(|by| Some(by) != first) {
            // Whichever starts now, nobody can say who called it, nor who called the ones that follow.
            for call in self.calls.iter_mut().filter(|call| is_same(call)) {
                (call.by, call.task) = (Parent::Unknown, None);
            }
        }
        // Names can differ, as with subagents of plugins. A single call leaves no doubt.
        let at = self.calls.iter().position(is_same).or((self.calls.len() == 1).then_some(0))?;
        Some(self.calls.remove(at))
    }

    fn add(&mut self, id: &str, parent: Parent, kind: Option<String>, task: Option<String>, now: Millis) -> bool {
        if id.is_empty() || id.chars().count() > ID_CHARS {
            return false;
        }
        while self.members.len() >= MOST {
            let ended = self.members.iter().position(|member| !member.is_alive());
            self.members.remove(ended.unwrap_or(0));
        }
        self.members.push(Subagent {
            id: id.to_owned(),
            parent,
            kind,
            task,
            conversation: None,
            cwd: None,
            workspace: None,
            started_at: now,
            ended_at: None,
        });
        true
    }

    fn start(&mut self, id: &str, kind: Option<String>, by: Option<Parent>, task: Option<String>, now: Millis) -> bool {
        if let Some(member) = self.find(id) {
            let was_over = member.ended_at.take().is_some();
            return was_over;
        }
        let call = self.take_call(kind.as_deref());
        let (caller, asked) = call.map_or((Parent::Unknown, None), |call| (call.by, call.task));
        let parent = match by.unwrap_or(caller) {
            // Its own start was missed.
            Parent::Subagent(id) if self.find(&id).is_none() => Parent::Unknown,
            parent => parent,
        };
        self.add(id, parent, kind, task.or(asked), now)
    }

    /// Notes in which conversation those began of whom that is not known yet. Tells whether there were any.
    pub fn began_in(&mut self, conversation: Option<&str>) -> bool {
        let Some(conversation) = conversation else { return false };
        let mut has_noted = false;
        for member in self.members.iter_mut().filter(|member| member.conversation.is_none()) {
            member.conversation = Some(conversation.to_owned());
            has_noted = true;
        }
        has_noted
    }

    /// An id for one that has none.
    fn next_unnamed(&self) -> String {
        let numbers = self.members.iter().filter_map(|member| member.id.strip_prefix(UNNAMED)?.parse::<u64>().ok());
        format!("{UNNAMED}{}", numbers.max().unwrap_or_default().saturating_add(1))
    }

    /// Is it, or somebody it works for, among these?
    fn belongs_to(&self, member: &Subagent, ids: &[&str]) -> bool {
        let mut next = Some(member);
        for _ in 0..self.members.len() {
            let Some(member) = next else { return false };
            if ids.contains(&member.id.as_str()) {
                return true;
            }
            next = match &member.parent {
                Parent::Subagent(id) => self.members.iter().find(|other| other.id == *id),
                Parent::Agent | Parent::Unknown => None,
            };
        }
        false
    }

    /// Ends all but the ones that go on. Being stopped is no event, so this is the only way to know.
    fn turn_ended(&mut self, running: &[Listed], teammates: bool, now: Millis) -> bool {
        let ids: Vec<_> = running.iter().map(|listed| listed.id.as_str()).collect();
        let goes_on = |member: &Subagent| {
            member.id.starts_with(PROGRAM) || (teammates && is_teammate(&member.id)) || self.belongs_to(member, &ids)
        };
        let over: Vec<_> = self.members.iter().map(|member| member.is_alive() && !goes_on(member)).collect();
        let mut changed = false;
        for (member, over) in self.members.iter_mut().zip(over) {
            if over {
                member.ended_at = Some(now);
                changed = true;
            }
        }
        for listed in running {
            changed |= match self.find(&listed.id) {
                Some(member) => {
                    // Several calls of one agent are matched by their order. The list knows better.
                    let is_other = listed.task.is_some() && listed.task != member.task;
                    if is_other {
                        member.task.clone_from(&listed.task);
                    }
                    member.ended_at.take().is_some() || is_other
                }
                None => self.add(&listed.id, Parent::Unknown, listed.kind.clone(), listed.task.clone(), now),
            };
        }
        changed
    }

    /// True when something visible changed.
    pub fn apply(&mut self, event: CrewEvent, now: Millis) -> bool {
        match event {
            CrewEvent::Called { by, kind, task } => {
                if self.calls.len() >= MOST_AWAITED {
                    self.calls.remove(0);
                }
                let by = by.map_or(Parent::Agent, Parent::Subagent);
                self.calls.push(Call { by, kind, task });
                false
            }
            CrewEvent::Started { id, kind, by, task } => self.start(&id, kind, by, task, now),
            CrewEvent::StartedUnnamed { kind, by, task } => self.start(&self.next_unnamed(), kind, by, task, now),
            CrewEvent::EndedUnnamed { id, kind, task } => {
                if let Some(id) = id {
                    if self.ended.contains(&id) {
                        return false;
                    }
                    self.ended.truncate(MOST - 1);
                    self.ended.push_front(id);
                }
                let is_it = |member: &&mut Subagent| {
                    let is_same = member.kind == kind && (task.is_none() || member.task == task);
                    is_same && member.is_alive() && member.id.starts_with(UNNAMED)
                };
                let member = self.members.iter_mut().find(is_it);
                member.is_some_and(|member| member.ended_at.replace(now).is_none())
            }
            CrewEvent::Seen { id, kind } => match self.find(&id) {
                Some(member) if member.ended_at.is_some_and(|end| now.saturating_sub(end) > LATE) => {
                    member.ended_at = None;
                    true
                }
                Some(_) => false,
                // Its start was missed, so nobody knows who called it.
                None => self.add(&id, Parent::Unknown, kind, None, now),
            },
            CrewEvent::Ended { id } => match self.find(&id) {
                Some(member) if member.is_alive() => {
                    member.ended_at = Some(now);
                    true
                }
                _ => false,
            },
            CrewEvent::TurnEnded { running, teammates } => {
                self.calls.clear();
                running.is_some_and(|running| self.turn_ended(&running, teammates, now))
            }
            CrewEvent::NewTurn => self.forget_ended(),
            CrewEvent::NewTurnUnsure => {
                let is_lost = |member: &&mut Subagent| {
                    let is_old = now.saturating_sub(member.started_at) > LOST;
                    member.is_alive() && is_old && !member.id.starts_with(PROGRAM)
                };
                let lost = self.members.iter_mut().filter(is_lost).map(|member| member.ended_at = Some(now)).count();
                self.forget_ended() || lost > 0
            }
            CrewEvent::NewTurnAlone => {
                self.calls.clear();
                let changed = self.turn_ended(&[], false, now);
                self.forget_ended() || changed
            }
        }
    }

    /// Drops the ones of earlier turns, unless somebody they started goes on.
    fn forget_ended(&mut self) -> bool {
        let before = self.members.len();
        let alive: Vec<_> = self.members.iter().filter(|member| member.is_alive()).cloned().collect();
        let is_needed = |id: &str| alive.iter().any(|member| self.belongs_to(member, &[id]));
        let needed: Vec<_> = self.members.iter().map(|member| member.is_alive() || is_needed(&member.id)).collect();
        let mut needed = needed.into_iter();
        self.members.retain(|_| needed.next().unwrap_or(true));
        self.members.len() != before
    }

    /// The agent is gone, and everybody who worked for it.
    pub fn close(&mut self, now: Millis) {
        self.calls.clear();
        for member in &mut self.members {
            member.ended_at = member.ended_at.or(Some(now));
        }
    }

    /// Applies which programs run now. True when something changed.
    pub fn programs(&mut self, running: &[Program], now: Millis) -> bool {
        let mut changed = false;
        for member in self.members.iter_mut().filter(|member| member.is_alive()) {
            let is_gone = member.id.starts_with(PROGRAM) && !running.iter().any(|program| program.id() == member.id);
            if is_gone {
                member.ended_at = Some(now);
                changed = true;
            }
        }
        for program in running {
            let own = program.id();
            let parent = program.parent.map_or(Parent::Agent, |parent| Parent::Subagent(Program::id_of(parent)));
            changed |= match self.find(&own) {
                Some(member) if member.is_alive() => false,
                // It was not seen for a moment.
                Some(member) => member.ended_at.take().is_some(),
                None => self.add(&own, parent, Some(program.kind.to_owned()), None, now),
            };
        }
        changed
    }

    /// Notes in which folder a subagent works, and whose folder that is, or None when that cannot be told. True when that
    /// is new.
    pub fn place(&mut self, id: &str, cwd: PathBuf, workspace: Option<Option<WorkspaceId>>) -> bool {
        let Some(member) = self.find(id) else { return false };
        // What was found out about the same folder before is still the best guess.
        let is_same_place = member.cwd.as_ref() == Some(&cwd);
        let workspace = workspace.unwrap_or_else(|| member.workspace.clone().filter(|_| is_same_place));
        let changed = member.cwd.as_ref() != Some(&cwd) || member.workspace != workspace;
        (member.cwd, member.workspace) = (Some(cwd), workspace);
        changed
    }

    /// Workspaces were moved. `rebased` tells the new place of a folder in one of them.
    pub fn follow(&mut self, rebased: impl Fn(&WorkspaceId, &Path) -> Option<PathBuf>) {
        for member in &mut self.members {
            let (Some(workspace), Some(cwd)) = (&member.workspace, &member.cwd) else { continue };
            member.cwd = rebased(workspace, cwd).or_else(|| member.cwd.take());
        }
    }

    /// Applies the current owners of those folders. `owner` gets the subagent and its folder, and returns None when it
    /// cannot tell.
    pub fn assign(&mut self, owner: impl Fn(&str, &Path) -> Option<Option<WorkspaceId>>) {
        for member in &mut self.members {
            if let Some(workspace) = member.cwd.as_deref().and_then(|cwd| owner(&member.id, cwd)) {
                member.workspace = workspace;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Option<String> {
        Some(value.to_owned())
    }

    fn called(by: Option<&str>, kind: &str, task: &str) -> CrewEvent {
        CrewEvent::Called { by: by.map(str::to_owned), kind: text(kind), task: text(task) }
    }

    fn started(id: &str, kind: &str) -> CrewEvent {
        CrewEvent::Started { id: id.into(), kind: text(kind), by: None, task: None }
    }

    fn turn_ended(running: &[&str], teammates: bool) -> CrewEvent {
        let listed = |id: &&str| Listed { id: (*id).to_owned(), kind: None, task: None };
        CrewEvent::TurnEnded { running: Some(running.iter().map(listed).collect()), teammates }
    }

    fn after(events: impl IntoIterator<Item = CrewEvent>) -> Crew {
        let mut crew = Crew::default();
        for (at, event) in (0..).zip(events) {
            crew.apply(event, at);
        }
        crew
    }

    fn alive(crew: &Crew) -> Vec<&str> {
        crew.members().iter().filter(|member| member.is_alive()).map(|member| member.id.as_str()).collect()
    }

    fn parents(crew: &Crew) -> Vec<(&str, Parent, Option<&str>)> {
        crew.members().iter().map(|m| (m.id.as_str(), m.parent.clone(), m.task.as_deref())).collect()
    }

    #[test]
    fn given_subagents_that_start_others_when_started_then_each_is_below_the_one_that_called_it() {
        // Given
        let calls = [called(None, "Explore", "look"), called(None, "Plan", "think")];
        let nested = [called(Some("a2"), "Explore", "look deeper"), started("a3", "Explore")];

        // When
        let crew = after(calls.into_iter().chain([started("a2", "Plan"), started("a1", "Explore")]).chain(nested));

        // Then
        assert_eq!(
            parents(&crew),
            [
                ("a2", Parent::Agent, Some("think")),
                ("a1", Parent::Agent, Some("look")),
                ("a3", Parent::Subagent("a2".into()), Some("look deeper")),
            ]
        );
    }

    #[test]
    fn given_starts_that_name_a_conversation_when_applied_then_only_known_ones_become_the_parent() {
        // Given
        let by = |id: &str, by: &str| {
            let by = Some(Parent::Subagent(by.into()));
            CrewEvent::Started { id: id.into(), kind: None, by, task: text(id) }.within(Some("main"))
        };

        // When
        let crew = after([by("a1", "main"), by("a2", "a1"), by("a3", "missed")]);

        // Then
        assert_eq!(
            parents(&crew),
            [
                ("a1", Parent::Agent, Some("a1")),
                ("a2", Parent::Subagent("a1".into()), Some("a2")),
                ("a3", Parent::Unknown, Some("a3")),
            ]
        );
    }

    #[test]
    fn given_call_from_another_conversation_when_one_starts_then_the_agent_is_not_taken_for_its_parent() {
        // Given
        let own = called(Some("main"), "Explore", "look").within(Some("main"));
        let other = called(Some("child"), "Plan", "think").within(Some("main"));

        // When
        let crew = after([own, started("a1", "Explore"), other, started("a2", "Plan")]);

        // Then
        assert_eq!(parents(&crew), [("a1", Parent::Agent, Some("look")), ("a2", Parent::Unknown, Some("think"))]);
    }

    /// Whoever looks has to hear of it once, and can read what the subagent does only then.
    #[test]
    fn given_subagent_that_began_early_when_the_conversation_gets_known_then_that_is_news_once() {
        // Given
        let mut crew = after([started("a1", "Explore")]);

        // When
        let news = [crew.began_in(None), crew.began_in(Some("main")), crew.began_in(Some("other"))];

        // Then
        assert_eq!(news, [false, true, false]);
        assert_eq!(crew.members()[0].conversation.as_deref(), Some("main"));
    }

    #[test]
    fn given_subagents_without_ids_when_some_end_then_the_same_number_goes_on() {
        // Given
        let start = |kind: &str, task: &str| CrewEvent::StartedUnnamed { kind: text(kind), by: None, task: text(task) };
        let end = |kind: &str, task: Option<&str>| CrewEvent::EndedUnnamed {
            id: None,
            kind: text(kind),
            task: task.map(str::to_owned),
        };
        let starts = [start("x", "1"), start("x", "2"), start("x", "2"), start("y", "3")];

        // When
        let mut crew = after(starts.into_iter().chain([end("x", Some("2")), end("y", None)]));
        let ended_twice = crew.apply(end("y", None), 9);

        // Then
        let going_on = crew.members().iter().filter(|member| member.is_alive());
        assert_eq!(going_on.map(|member| member.task.as_deref()).collect::<Vec<_>>(), [Some("1"), Some("2")]);
        assert_eq!((crew.members().len(), ended_twice), (4, false));
    }

    #[test]
    fn given_two_of_a_kind_when_one_ends_again_after_another_message_then_the_other_goes_on() {
        // Given
        let start = || CrewEvent::StartedUnnamed { kind: text("x"), by: None, task: None };
        let end = |id: &str| CrewEvent::EndedUnnamed { id: text(id), kind: text("x"), task: None };
        let mut crew = after([start(), start(), end("a1")]);

        // When
        let again = (crew.apply(end("a1"), 5), alive(&crew).len());
        let other = (crew.apply(end("a2"), 6), alive(&crew).len());

        // Then
        assert_eq!((again, other), ((false, 1), (true, 0)));
    }

    #[test]
    fn given_subagents_whose_end_was_missed_when_a_turn_begins_long_after_then_only_they_are_gone() {
        // Given
        let mut crew = after([started("lost", "x")]);
        crew.programs(&[Program { pid: 7, started: Some(1), parent: None, kind: "codex" }], 1);
        crew.apply(started("new", "x"), 20 * 60 * 1000);

        // When
        crew.apply(CrewEvent::NewTurnUnsure, 40 * 60 * 1000);

        // Then
        assert_eq!(alive(&crew), ["pid:7@1", "new"]);
        assert_eq!(crew.members().len(), 2);
    }

    #[test]
    fn given_agent_that_waits_for_its_subagents_when_a_turn_begins_then_none_is_left() {
        // Given
        let start = CrewEvent::StartedUnnamed { kind: text("x"), by: Some(Parent::Agent), task: None };

        // When
        let crew = after([start, CrewEvent::NewTurnAlone]);

        // Then
        assert_eq!(crew.members(), []);
    }

    #[test]
    fn given_subagents_in_two_workspaces_when_one_is_moved_then_only_those_in_it_follow() {
        // Given
        let mut crew = after([started("a1", "Explore"), started("a2", "Explore"), started("a3", "Explore")]);
        crew.place("a1", "/w/fix/web".into(), Some(Some(WorkspaceId::new("ws_fix"))));
        crew.place("a2", "/w/app/web".into(), Some(Some(WorkspaceId::new("ws_app"))));
        let rebased = |workspace: &WorkspaceId, dir: &Path| {
            let rest = dir.strip_prefix("/w/fix").ok().filter(|_| *workspace == WorkspaceId::new("ws_fix"))?;
            Some(Path::new("/w/moved").join(rest))
        };

        // When
        crew.follow(rebased);

        // Then
        let folders: Vec<_> = crew.members().iter().map(|member| member.cwd.as_deref()).collect();
        assert_eq!(folders, [Some(Path::new("/w/moved/web")), Some(Path::new("/w/app/web")), None]);
    }

    #[test]
    fn given_start_without_a_matching_call_when_started_then_the_parent_is_unknown() {
        // Given
        let calls = [called(None, "Plan", "a"), called(None, "Plan", "b")];

        // When
        let crew = after(calls.into_iter().chain([started("a1", "Explore")]));

        // Then
        assert_eq!(parents(&crew), [("a1", Parent::Unknown, None)]);
    }

    #[test]
    fn given_two_agents_that_call_the_same_kind_when_both_start_then_no_parent_is_guessed() {
        // Given
        let first = [called(None, "Plan", "think"), started("a1", "Plan")];
        let both = [called(None, "Explore", "look"), called(Some("a1"), "Explore", "look deeper")];

        // When
        let starts = [started("a2", "Explore"), started("a3", "Explore")];
        let crew = after(first.into_iter().chain(both).chain(starts));

        // Then
        assert_eq!(
            parents(&crew),
            [("a1", Parent::Agent, Some("think")), ("a2", Parent::Unknown, None), ("a3", Parent::Unknown, None)]
        );
    }

    #[test]
    fn given_calls_that_started_in_another_order_when_the_turn_ends_then_the_list_corrects_their_tasks() {
        // Given
        let calls = [called(None, "x", "first"), called(None, "x", "second"), started("a2", "x"), started("a1", "x")];
        let listed = |id: &str, task: &str| Listed { id: id.into(), kind: None, task: text(task) };
        let running = Some(vec![listed("a1", "first"), listed("a2", "second")]);

        // When
        let crew = after(calls.into_iter().chain([CrewEvent::TurnEnded { running, teammates: false }]));

        // Then
        assert_eq!(parents(&crew), [("a2", Parent::Agent, Some("second")), ("a1", Parent::Agent, Some("first"))]);
    }

    #[test]
    fn given_refused_call_when_the_turn_ends_then_it_does_not_name_a_later_subagent() {
        // Given
        let refused = [called(None, "Explore", "refused"), turn_ended(&[], false)];

        // When
        let crew = after(refused.into_iter().chain([started("a1", "Explore")]));

        // Then
        assert_eq!(parents(&crew), [("a1", Parent::Unknown, None)]);
    }

    #[test]
    fn given_subagent_that_was_stopped_when_the_turn_ends_then_only_the_listed_and_their_own_go_on() {
        // Given
        let calls = [called(None, "x", "1"), started("a1", "x"), called(None, "x", "2"), started("a2", "x")];
        let nested = [called(Some("a2"), "x", "3"), started("a3", "x")];

        // When
        let crew = after(calls.into_iter().chain(nested).chain([turn_ended(&["a2"], false)]));

        // Then
        assert_eq!(alive(&crew), ["a2", "a3"]);
    }

    #[test]
    fn given_agent_that_lists_nothing_when_the_turn_ends_then_nothing_is_assumed() {
        // Given
        let silent = CrewEvent::TurnEnded { running: None, teammates: false };

        // When
        let crew = after([started("a1", "x"), silent]);

        // Then
        assert_eq!(alive(&crew), ["a1"]);
    }

    #[test]
    fn given_teammate_when_the_turn_ends_then_it_stays_while_teammates_are_listed() {
        // Given
        let mut crew = after([started("areviewer-0f3c", "x"), started("a17", "x")]);

        // When
        crew.apply(turn_ended(&["other-id"], true), 9);

        // Then
        assert_eq!(alive(&crew), ["areviewer-0f3c", "other-id"]);
    }

    #[test]
    fn given_ended_subagent_when_an_event_comes_late_then_it_stays_ended_and_later_ones_revive_it() {
        // Given
        let mut crew = after([started("a1", "x"), CrewEvent::Ended { id: "a1".into() }]);
        let seen = || CrewEvent::Seen { id: "a1".into(), kind: None };

        // When
        let late = crew.apply(seen(), 1_000);
        let revived = crew.apply(seen(), 10_000);

        // Then
        assert_eq!((late, revived, alive(&crew)), (false, true, vec!["a1"]));
    }

    #[test]
    fn given_new_turn_when_applied_then_ended_ones_go_unless_they_lead_to_a_living_one() {
        // Given
        let first = [called(None, "x", "1"), started("a1", "x"), called(Some("a1"), "x", "2"), started("a2", "x")];
        let ends = [started("a3", "x"), CrewEvent::Ended { id: "a1".into() }, CrewEvent::Ended { id: "a3".into() }];

        // When
        let crew = after(first.into_iter().chain(ends).chain([CrewEvent::NewTurn]));

        // Then
        assert_eq!(crew.members().iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["a1", "a2"]);
    }

    #[test]
    fn given_programs_when_one_ends_and_its_number_returns_then_it_is_a_new_subagent() {
        // Given
        let mut crew = Crew::default();
        let program = |pid, started, parent, kind| Program { pid, started: Some(started), parent, kind };
        let codex = program(7, 1, None, "codex");
        let below = program(8, 1, Some((7, Some(1))), "claude");
        crew.programs(&[codex.clone(), below.clone()], 1);

        // When
        crew.programs(std::slice::from_ref(&codex), 2);
        let after_end = alive(&crew).len();
        crew.programs(&[codex, below], 3);
        let seen_again = alive(&crew).len();
        crew.programs(&[program(8, 3, None, "grok")], 4);

        // Then
        assert_eq!((after_end, seen_again, alive(&crew)), (1, 2, vec!["pid:8@3"]));
        assert_eq!(
            crew.members().iter().map(|m| m.kind.as_deref().unwrap()).collect::<Vec<_>>(),
            ["codex", "claude", "grok"]
        );
        assert_eq!(crew.members()[1].parent, Parent::Subagent("pid:7@1".into()));
    }

    #[test]
    fn given_more_subagents_than_are_kept_when_started_then_ended_ones_make_room() {
        // Given
        let mut crew = after([started("old", "x"), CrewEvent::Ended { id: "old".into() }]);

        // When
        (0..200).for_each(|at| {
            crew.apply(started(&format!("a{at}"), "x"), 5);
        });

        // Then
        assert_eq!((crew.members().len(), crew.members()[0].id.as_str()), (200, "a0"));
    }
}
