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
use kw_core::settings::NoticeKind;

use crate::glance::Errand;
use crate::shell::Shell;
use crate::store::{Store, state_of};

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
    kind: NoticeKind,
    since: Millis,
    title: String,
    body: String,
}

impl News {
    /// Its texts may be in another language now.
    fn is_same(&self, other: &Self) -> bool {
        (self.kind, self.since) == (other.kind, other.since)
    }
}

/// By the id of the agent or the question.
type Waiting = HashMap<String, News>;

#[derive(Default)]
pub(crate) struct Told {
    /// The user looks at the window, and needs nobody to tell them.
    is_watched: bool,
    /// None before the first state: what has happened before is no news.
    waiting: Option<Waiting>,
    shown: HashMap<String, Millis>,
    /// What the user is told unless it is over in a moment.
    pending: Waiting,
}

pub(crate) fn place(state: &State, workspace: Option<&WorkspaceId>) -> String {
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
        let (kind, title) = match (state_of(agent), agent.status.activity) {
            (NodeState::NeedsYou, Activity::NeedsYou(Need::Permission)) => {
                (NoticeKind::Permission, t!("{agent} asks for permission", agent = agent.kind.label()))
            }
            (NodeState::NeedsYou, _) => {
                (NoticeKind::Question, t!("{agent} asks you something", agent = agent.kind.label()))
            }
            (NodeState::Failed, _) => (NoticeKind::Failed, t!("{agent} has failed", agent = agent.kind.label())),
            (NodeState::Done, _) if !is_worker(session) => {
                (NoticeKind::Done, t!("{agent} is done", agent = agent.kind.label()))
            }
            _ => return None,
        };
        let news = News { kind, since: agent.status.since, title, body: place(state, agent.workspace.as_ref()) };
        Some((agent.id.to_string(), news))
    });
    let questions = state.teams.decisions.iter().map(|decision| {
        let title = t!("Your agents need a decision").to_owned();
        let worker = state.teams.workers.iter().rfind(|worker| worker.task == decision.task);
        let body = place(state, worker.and_then(|worker| worker.workspace.as_ref()));
        (decision.id.to_string(), News { kind: NoticeKind::Decision, since: decision.asked_at, title, body })
    });
    agents.chain(questions).collect()
}

fn announce(notice: Notice, cx: &mut App) {
    let herald = cx.try_global::<Herald>().cloned().unwrap_or_default();
    (herald.0)(notice, cx);
}

/// They come from the store and not from the window, because agents go on while the window is closed.
impl Store {
    /// Compares what waits now with what waited before.
    pub(crate) fn tell_news(&mut self, cx: &mut Context<Self>) {
        let (now, is_watched) = (waiting(&self.state), self.told.is_watched);
        self.take_back(|tag, since| is_watched || now.get(tag).is_none_or(|n| n.since != since), cx);
        let Some(before) = self.told.waiting.replace(now.clone()) else { return };
        let is_new = |(tag, news): &(String, News)| before.get(tag).is_none_or(|old| old.since != news.since);
        for (tag, news) in now.into_iter().filter(is_new) {
            // One that is turned on in the meantime counts only for what comes then.
            if is_watched || !self.settings.notifications.has(news.kind) {
                continue;
            }
            self.told.pending.insert(tag.clone(), news.clone());
            cx.spawn(async move |store, cx| {
                cx.background_executor().timer(SETTLES).await;
                // The application may have ended.
                let _ = store.update(cx, |store, cx| store.tell(tag, news, cx));
            })
            .detach();
        }
    }

    fn tell(&mut self, tag: String, news: News, cx: &mut Context<Self>) {
        // It is gone when its kind was turned off meanwhile, or another one when something new has happened.
        if !self.told.pending.get(&tag).is_some_and(|other| other.is_same(&news)) {
            return;
        }
        self.told.pending.remove(&tag);
        let now = self.told.waiting.as_ref().and_then(|all| all.get(&tag)).filter(|other| other.is_same(&news));
        let still_waits = now.is_some();
        if self.told.is_watched || !still_waits {
            return;
        }
        self.told.shown.insert(tag.clone(), news.since);
        let (title, body) = (news.title.into(), news.body.into());
        announce(Notice::Show(SystemNotification { tag: tag.into(), title, body, actions: Vec::new() }), cx);
    }

    /// A kind that is turned off and on again counts only for what comes then.
    pub(crate) fn drop_unwanted_news(&mut self) {
        let wanted = &self.settings.notifications;
        self.told.pending.retain(|_, news| wanted.has(news.kind));
    }

    /// The window is in front now, or no longer. Whoever comes back to it sees there what they were told.
    pub(crate) fn watch(&mut self, is_watched: bool, cx: &mut Context<Self>) {
        self.told.is_watched = is_watched;
        if is_watched {
            self.take_back(|_, _| true, cx);
        }
    }

    fn take_back(&mut self, is_over: impl Fn(&str, Millis) -> bool, cx: &mut Context<Self>) {
        let over: Vec<_> = self.told.shown.extract_if(|tag, since| is_over(tag, *since)).map(|(tag, _)| tag).collect();
        for tag in over {
            announce(Notice::TakeBack(tag.into()), cx);
        }
    }
}

/// What a notification is about.
pub(crate) fn errand(tag: &str, state: &State) -> Errand {
    if state.agents.iter().any(|agent| agent.id.as_str() == tag) {
        Errand::Agent(AgentId::new(tag))
    } else if state.teams.decisions.iter().any(|decision| decision.id.as_str() == tag) {
        Errand::Decision(DecisionId::new(tag))
    } else {
        // It is over. The window is what is left of it.
        Errand::Show
    }
}

impl Shell {
    /// The user has clicked on a notification.
    pub fn answer_news(&mut self, tag: &str, window: &mut Window, cx: &mut Context<Self>) {
        let errand = errand(tag, &self.store.read(cx).state);
        self.run_errand(&errand, window, cx);
    }

    /// Comes to the front, and to what the user has clicked on somewhere else.
    pub(crate) fn run_errand(&mut self, errand: &Errand, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        if *errand == Errand::Quit {
            return self.leave(window, cx);
        }
        // What it is about is still in the sidebar when the dialog is gone.
        if self.modal.is_some() {
            return;
        }
        match errand {
            Errand::Show | Errand::Quit => {}
            Errand::Agent(id) => self.show_agent(id, window, cx),
            Errand::Decision(id) => self.ask_decision(id, window, cx),
        }
    }
}
