//! The agents at one glance: the numbers in the status bar, and the icon in the menu bar of macOS.

use kw_core::agent::{Activity, Agent, Need};
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, DecisionId};
use kw_core::orchestration::Decision;

use crate::news::place;
use crate::store::{Connection, Store, state_of};

/// Agents that have something in common.
pub(crate) struct Standing {
    pub one: &'static str,
    pub several: &'static str,
    /// Ends "the next one that".
    pub about: &'static str,
    pub state: NodeState,
    pub is_like: fn(&Agent) -> bool,
}

/// What stops somebody's work comes first.
pub(crate) const STANDINGS: [Standing; 5] = [
    Standing {
        one: "permission",
        several: "permissions",
        about: "asks for permission",
        state: NodeState::NeedsYou,
        is_like: |agent| agent.status.activity == Activity::NeedsYou(Need::Permission),
    },
    Standing {
        one: "question",
        several: "questions",
        about: "asks you something",
        state: NodeState::NeedsYou,
        is_like: |agent| agent.status.activity == Activity::NeedsYou(Need::Question),
    },
    Standing {
        one: "failed",
        several: "failed",
        about: "has failed",
        state: NodeState::Failed,
        is_like: |agent| state_of(agent) == NodeState::Failed,
    },
    Standing {
        one: "done",
        several: "done",
        about: "is done, which you have not seen yet",
        state: NodeState::Done,
        is_like: |agent| state_of(agent) == NodeState::Done,
    },
    Standing {
        one: "working",
        several: "working",
        about: "works",
        state: NodeState::Working,
        is_like: |agent| state_of(agent) == NodeState::Working,
    },
];

pub(crate) fn counted(count: usize, one: &str, several: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { several })
}

/// What the user wants after a click outside of the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Errand {
    Show,
    Agent(AgentId),
    Decision(DecisionId),
    Quit,
}

/// Agents of one kind, below a line that counts them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    pub title: String,
    pub rows: Vec<(String, Errand)>,
}

/// Changes only when there is something else to see, so that nothing is drawn for the rest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glance {
    /// The one thing that matters most, and how often.
    pub sign: Option<(NodeState, usize)>,
    pub parts: Vec<Part>,
    /// Instead of the agents, when nobody knows about them.
    pub trouble: Option<String>,
}

/// Agents of one kind in the menu. It says how many more there are.
const MOST_ROWS: usize = 10;
/// Letters of a task in the menu.
const MOST_LETTERS: usize = 48;

fn short(text: &str) -> String {
    // A line break or a control character would tear the menu apart.
    let mut letters = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().collect::<Vec<_>>();
    letters.retain(|letter| !letter.is_control());
    if letters.len() > MOST_LETTERS {
        letters.truncate(MOST_LETTERS - 1);
        letters.push('\u{2026}');
    }
    letters.into_iter().collect()
}

fn part(title: String, mut rows: Vec<(String, Errand)>) -> Option<Part> {
    let more = rows.len().saturating_sub(MOST_ROWS);
    rows.truncate(MOST_ROWS);
    if more > 0 {
        rows.push((format!("{more} more\u{2026}"), Errand::Show));
    }
    (!rows.is_empty()).then_some(Part { title, rows })
}

impl Glance {
    pub fn of(store: &Store) -> Self {
        let trouble = match &store.connection {
            Connection::Live => None,
            Connection::Opening => Some("Connecting\u{2026}".to_owned()),
            Connection::Lost(_) => Some("The daemon does not answer".to_owned()),
        };
        if trouble.is_some() {
            return Self { sign: None, parts: Vec::new(), trouble };
        }
        let at = |label: String, place: String| match place.is_empty() {
            true => short(&label),
            false => format!("{} \u{2014} {}", short(&label), short(&place)),
        };
        let agent = |agent: &Agent| {
            let label = store.label(agent);
            (at(label, place(&store.state, agent.workspace.as_ref())), Errand::Agent(agent.id.clone()))
        };
        let decision = |decision: &Decision| (short(&decision.question), Errand::Decision(decision.id.clone()));
        let kinds = STANDINGS.iter().map(|standing| (standing, store.agents_like(standing.is_like)));
        let kinds: Vec<_> = kinds.collect();
        let decisions = &store.state.teams.decisions;
        let count = |wanted: NodeState| {
            let agents = kinds.iter().filter(|(standing, _)| standing.state == wanted).map(|(_, agents)| agents.len());
            agents.sum::<usize>() + if wanted == NodeState::NeedsYou { decisions.len() } else { 0 }
        };
        let signs = [NodeState::NeedsYou, NodeState::Working, NodeState::Failed, NodeState::Done];
        let sign = signs.map(|state| (state, count(state))).into_iter().find(|(_, count)| *count > 0);
        let asked = counted(decisions.len(), "decision", "decisions");
        let asked = part(asked, decisions.iter().map(decision).collect());
        let agents = kinds.iter().filter_map(|(standing, agents)| {
            let title = counted(agents.len(), standing.one, standing.several);
            part(title, agents.iter().map(|one| agent(one)).collect())
        });
        Self { sign, parts: asked.into_iter().chain(agents).collect(), trouble: None }
    }

    /// The same as in the status bar of the window.
    pub fn summary(&self) -> String {
        if let Some(trouble) = &self.trouble {
            return trouble.clone();
        }
        let titles: Vec<_> = self.parts.iter().map(|part| part.title.as_str()).collect();
        if titles.is_empty() { "No agent works or waits".to_owned() } else { titles.join(", ") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_long_task_of_several_lines_when_it_is_shortened_then_it_is_one_line_with_an_end() {
        // Given
        let task = format!("Port\n the\t\u{7}checkout {}", "x".repeat(60));

        // When
        let text = short(&task);

        // Then
        assert_eq!(text, format!("Port the checkout {}\u{2026}", "x".repeat(29)));
    }

    #[test]
    fn given_more_agents_than_there_is_room_for_when_making_a_part_then_it_says_how_many_are_missing() {
        // Given
        let rows = vec![("one".to_owned(), Errand::Quit); 13];

        // When
        let part = part("13 working".to_owned(), rows).unwrap();

        // Then
        assert_eq!((part.rows.len(), &part.rows[10]), (11, &("3 more\u{2026}".to_owned(), Errand::Show)));
    }
}
