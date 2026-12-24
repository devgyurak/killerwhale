//! What the user is told through the system while they look at something else.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, Context, Global, SharedString, SystemNotification, Window};
use kw_app::api::State;
use kw_core::agent::{Activity, Need};
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, DecisionId, WorkspaceId};
use kw_core::project::Millis;

use crate::shell::Shell;
use crate::store::{Connection, state_of};

/// Much of what stops an agent goes on by itself a moment later.
const SETTLES: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Notice {
    Show(SystemNotification),
    /// Nothing waits there any more.
    TakeBack(SharedString),
}

type Teller = dyn Fn(Notice, &mut App);

/// Hands a notice to the system. Tests put something else here.
#[derive(Clone)]
pub struct Herald(pub Rc<Teller>);

impl Global for Herald {}

impl Default for Herald {
    fn default() -> Self {
        Self(Rc::new(|notice, cx| match notice {
            Notice::Show(notification) => cx.show_system_notification(notification),
            Notice::TakeBack(tag) => cx.dismiss_system_notification(&tag).detach(),
        }))
    }
}

/// Something that waits for the user, and since when.
#[derive(Debug, Clone, PartialEq, Eq)]
struct News {
    since: Millis,
    title: String,
    body: String,
}

/// By the id of the agent or the question.
type Waiting = HashMap<String, News>;

#[derive(Default)]
pub(crate) struct Told {
    /// None before the first state: what has happened before is no news.
    waiting: Option<Waiting>,
    shown: HashMap<String, Millis>,
}

fn place(state: &State, workspace: Option<&WorkspaceId>) -> String {
    let workspace = workspace.and_then(|id| state.workspaces.iter().find(|w| w.id == *id));
    let project = workspace.and_then(|w| state.projects.iter().find(|p| p.id == w.project));
    [project.map(|p| p.name.as_str()), workspace.map(|w| w.name.as_str())]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" / ")
}

/// Never a prompt or what an agent wrote: the system keeps notifications, and shows them on a locked screen.
fn waiting(state: &State) -> Waiting {
    // They report to their coordinator, which tells the user when all of it is done.
    let is_worker = |session| state.teams.workers.iter().any(|worker| worker.session == session);
    let agents = state.agents.iter().filter_map(|agent| {
        // Nobody can go to one in another application from here.
        let session = agent.session.clone()?;
        let says = match (state_of(agent), agent.status.activity) {
            (NodeState::NeedsYou, Activity::NeedsYou(Need::Permission)) => "asks for permission",
            (NodeState::NeedsYou, _) => "asks you something",
            (NodeState::Failed, _) => "has failed",
            (NodeState::Done, _) if !is_worker(session) => "is done",
            _ => return None,
        };
        let title = format!("{} {says}", agent.kind.label());
        let news = News { since: agent.status.since, title, body: place(state, agent.workspace.as_ref()) };
        Some((agent.id.to_string(), news))
    });
    let questions = state.teams.decisions.iter().map(|decision| {
        let title = "Your agents need a decision".to_owned();
        let worker = state.teams.workers.iter().rfind(|worker| worker.task == decision.task);
        let body = place(state, worker.and_then(|worker| worker.workspace.as_ref()));
        (decision.id.to_string(), News { since: decision.asked_at, title, body })
    });
    agents.chain(questions).collect()
}

fn announce(notice: Notice, cx: &mut App) {
    let herald = cx.try_global::<Herald>().cloned().unwrap_or_default();
    (herald.0)(notice, cx);
}

impl Shell {
    /// Compares what waits now with what waited before.
    pub(crate) fn tell_news(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        if store.connection != Connection::Live {
            return;
        }
        let now = waiting(&store.state);
        self.take_back(|tag, since| window.is_window_active() || now.get(tag).is_none_or(|n| n.since != since), cx);
        let Some(before) = self.told.waiting.replace(now.clone()) else { return };
        let is_new = |(tag, news): &(String, News)| before.get(tag).is_none_or(|old| old.since != news.since);
        for (tag, news) in now.into_iter().filter(is_new) {
            if window.is_window_active() {
                continue;
            }
            cx.spawn_in(window, async move |shell, cx| {
                cx.background_executor().timer(SETTLES).await;
                // The window may be gone.
                let _ = shell.update_in(cx, |shell, window, cx| shell.tell(tag, news, window, cx));
            })
            .detach();
        }
    }

    fn tell(&mut self, tag: String, news: News, window: &Window, cx: &mut Context<Self>) {
        let still_waits = self.told.waiting.as_ref().and_then(|all| all.get(&tag)) == Some(&news);
        if window.is_window_active() || !still_waits {
            return;
        }
        self.told.shown.insert(tag.clone(), news.since);
        let (title, body) = (news.title.into(), news.body.into());
        announce(Notice::Show(SystemNotification { tag: tag.into(), title, body, actions: Vec::new() }), cx);
    }

    /// Whoever comes back to the window sees it there.
    pub(crate) fn take_back(&mut self, is_over: impl Fn(&str, Millis) -> bool, cx: &mut Context<Self>) {
        let over: Vec<_> = self.told.shown.extract_if(|tag, since| is_over(tag, *since)).map(|(tag, _)| tag).collect();
        for tag in over {
            announce(Notice::TakeBack(tag.into()), cx);
        }
    }

    /// The user has clicked on a notification.
    pub fn answer_news(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        // What it is about is still in the sidebar when the dialog is gone.
        if self.modal.is_some() {
            return;
        }
        let state = &self.store.read(cx).state;
        if state.agents.iter().any(|agent| agent.id.as_str() == tag) {
            self.show_agent(&AgentId::new(tag), window, cx);
        } else if state.teams.decisions.iter().any(|decision| decision.id.as_str() == tag) {
            self.ask_decision(&DecisionId::new(tag), window, cx);
        }
    }
}
