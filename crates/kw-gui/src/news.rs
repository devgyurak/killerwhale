//! What the user is told through the system while they look at something else.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use gpui::{App, Context, Global, SharedString, SystemNotification, Window};
use kw_app::api::State;
use kw_core::agent::Need;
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

/// Hands a notice to the system. Tests put something else here, and without one nobody is told.
#[derive(Clone)]
pub struct Herald(pub Rc<Teller>);

impl Global for Herald {}

/// Something that waits for the user, and since when.
#[derive(Debug, Clone, PartialEq, Eq)]
struct News {
    since: Millis,
    title: String,
    body: String,
}

impl News {
    /// Its texts may be in another language now.
    fn is_same(&self, other: &Self) -> bool {
        self.since == other.since
    }
}

/// The id of the agent or the question, and what it is. An agent can wait for a permission and for an answer at once.
type Key = (String, NoticeKind);
type Waiting = HashMap<Key, News>;

#[derive(Default)]
pub(crate) struct Told {
    /// The user looks at the window, and needs nobody to tell them.
    is_watched: bool,
    /// None before the first state: what has happened before is no news.
    waiting: Option<Waiting>,
    shown: HashMap<Key, Millis>,
    /// What the user is told unless it is over in a moment.
    pending: Waiting,
    /// Those whose moment is over while their kind is being turned off. That may still fail.
    held: Waiting,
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
    let agents = state.agents.iter().flat_map(|agent| {
        // Nobody can go to one in another application from here.
        let Some(session) = agent.session.clone() else { return Vec::new() };
        let since = agent.status.since;
        let name = agent.kind.label();
        let kinds = match state_of(agent) {
            NodeState::NeedsYou => {
                let needs = agent.status.needs().into_iter().map(|(need, since)| match need {
                    Need::Permission => {
                        (NoticeKind::Permission, t!("{agent} asks for permission", agent = name), since)
                    }
                    Need::Question => (NoticeKind::Question, t!("{agent} asks you something", agent = name), since),
                });
                needs.collect()
            }
            NodeState::Failed => vec![(NoticeKind::Failed, t!("{agent} has failed", agent = name), since)],
            NodeState::Done if !is_worker(session) && !agent.status.might_have_background() => {
                vec![(NoticeKind::Done, t!("{agent} is done", agent = name), since)]
            }
            _ => Vec::new(),
        };
        let news = kinds.into_iter().map(|(kind, title, since)| {
            ((agent.id.to_string(), kind), News { since, title, body: place(state, agent.workspace.as_ref()) })
        });
        news.collect()
    });
    let questions = state.teams.decisions.iter().map(|decision| {
        let title = t!("Your agents need a decision").to_owned();
        let worker = state.teams.workers.iter().rfind(|worker| worker.task == decision.task);
        let body = place(state, worker.and_then(|worker| worker.workspace.as_ref()));
        ((decision.id.to_string(), NoticeKind::Decision), News { since: decision.asked_at, title, body })
    });
    agents.chain(questions).collect()
}

fn announce(notice: Notice, cx: &mut App) {
    if let Some(herald) = cx.try_global::<Herald>().cloned() {
        (herald.0)(notice, cx);
    }
}

/// They come from the store and not from the window, because agents go on while the window is closed.
impl Store {
    /// Compares what waits now with what waited before.
    pub(crate) fn tell_news(&mut self, cx: &mut Context<Self>) {
        let (now, is_watched) = (waiting(&self.state), self.told.is_watched);
        self.take_back(|key, since| is_watched || now.get(key).is_none_or(|n| n.since != since), cx);
        let Some(before) = self.told.waiting.replace(now.clone()) else { return };
        let is_new = |(key, news): &(Key, News)| before.get(key).is_none_or(|old| old.since != news.since);
        for (key, news) in now.into_iter().filter(is_new) {
            // One that is being turned on counts only for what comes once that is saved.
            if is_watched || !self.settled.notifications.has(key.1) {
                continue;
            }
            self.told.pending.insert(key.clone(), news.clone());
            cx.spawn(async move |store, cx| {
                cx.background_executor().timer(SETTLES).await;
                // The application may have ended.
                let _ = store.update(cx, |store, cx| store.tell(key, news, cx));
            })
            .detach();
        }
    }

    fn tell(&mut self, key: Key, news: News, cx: &mut Context<Self>) {
        // It is gone when its kind was turned off meanwhile, or another one when something new has happened.
        if !self.told.pending.get(&key).is_some_and(|other| other.is_same(&news)) {
            return;
        }
        // Until the daemon has answered, nobody knows whether the kind is still on.
        let is_sent_as_off = self.sent_settings.as_ref().is_some_and(|(_, to)| !to.notifications.has(key.1));
        if is_sent_as_off || !self.settings.notifications.has(key.1) {
            self.told.held.insert(key, news);
            return;
        }
        self.told.pending.remove(&key);
        // Written anew, because the user may have chosen another language since.
        let now = waiting(&self.state).remove(&key).filter(|other| other.is_same(&news));
        let Some(news) = now.filter(|_| !self.told.is_watched) else { return };
        let (tag, title, body) = (tag_of(&key).into(), news.title.into(), news.body.into());
        self.told.shown.insert(key, news.since);
        announce(Notice::Show(SystemNotification { tag, title, body, actions: Vec::new() }), cx);
    }

    /// A kind that is turned off and on again counts only for what comes then. What the file says decides, because a change
    /// that cannot be saved is none.
    pub(crate) fn drop_unwanted_news(&mut self, cx: &mut Context<Self>) {
        let wanted = self.settled.notifications;
        // One that is already sent may still wait until the user has allowed notifications in macOS.
        self.take_back(|(_, kind), _| !wanted.has(*kind), cx);
        self.told.pending.retain(|(_, kind), _| wanted.has(*kind));
        self.told.held.retain(|(_, kind), _| wanted.has(*kind));
    }

    /// The daemon has answered a change.
    pub(crate) fn tell_held(&mut self, cx: &mut Context<Self>) {
        for (key, news) in std::mem::take(&mut self.told.held) {
            self.tell(key, news, cx);
        }
    }

    /// The window is in front now, or no longer. Whoever comes back to it sees there what they were told.
    pub(crate) fn watch(&mut self, is_watched: bool, cx: &mut Context<Self>) {
        self.told.is_watched = is_watched;
        if is_watched {
            self.take_back(|_, _| true, cx);
        }
    }

    fn take_back(&mut self, is_over: impl Fn(&Key, Millis) -> bool, cx: &mut Context<Self>) {
        let over: Vec<_> = self.told.shown.extract_if(|key, since| is_over(key, *since)).map(|(key, _)| key).collect();
        for key in over {
            announce(Notice::TakeBack(tag_of(&key).into()), cx);
        }
    }
}

/// At the end of the tag, because the system shows one notification for each and an agent can also wait for a permission.
const QUESTION: &str = "?";

fn tag_of((id, kind): &Key) -> String {
    if *kind == NoticeKind::Question { format!("{id}{QUESTION}") } else { id.clone() }
}

/// What a notification is about.
pub(crate) fn errand(tag: &str, state: &State) -> Errand {
    let tag = tag.strip_suffix(QUESTION).unwrap_or(tag);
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
