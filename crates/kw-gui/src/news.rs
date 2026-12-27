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
    /// Those whose moment is over while their kind is being turned on or off. That may still fail.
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
        let kinds = match state_of(agent) {
            NodeState::NeedsYou => {
                let needs = agent.status.needs().into_iter().map(|(need, since)| match need {
                    Need::Permission => (NoticeKind::Permission, "asks for permission", since),
                    Need::Question => (NoticeKind::Question, "asks you something", since),
                });
                needs.collect()
            }
            NodeState::Failed => vec![(NoticeKind::Failed, "has failed", since)],
            NodeState::Done if !is_worker(session) => vec![(NoticeKind::Done, "is done", since)],
            _ => Vec::new(),
        };
        let news = kinds.into_iter().map(|(kind, says, since)| {
            let title = format!("{} {says}", agent.kind.label());
            ((agent.id.to_string(), kind), News { since, title, body: place(state, agent.workspace.as_ref()) })
        });
        news.collect()
    });
    let questions = state.teams.decisions.iter().map(|decision| {
        let title = "Your agents need a decision".to_owned();
        let worker = state.teams.workers.iter().rfind(|worker| worker.task == decision.task);
        let body = place(state, worker.and_then(|worker| worker.workspace.as_ref()));
        ((decision.id.to_string(), NoticeKind::Decision), News { since: decision.asked_at, title, body })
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
        self.take_back(|key, since| is_watched || now.get(key).is_none_or(|n| n.since != since), cx);
        let Some(before) = self.told.waiting.replace(now.clone()) else { return };
        let is_new = |(key, news): &(Key, News)| before.get(key).is_none_or(|old| old.since != news.since);
        for (key, news) in now.into_iter().filter(is_new) {
            // One that is turned on in the meantime counts only for what comes then.
            let is_wanted = [&self.settings, &self.settled].iter().any(|all| all.notifications.has(key.1));
            if is_watched || !is_wanted {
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
        if self.told.pending.get(&key) != Some(&news) {
            return;
        }
        let chosen = [&self.settings, &self.settled].map(|all| all.notifications.has(key.1));
        // Until the daemon has answered, nobody knows whether a kind is on that is being turned on or off.
        if chosen[0] != chosen[1] {
            self.told.held.insert(key, news);
            return;
        }
        self.told.pending.remove(&key);
        if !chosen[0] {
            return;
        }
        let still_waits = self.told.waiting.as_ref().and_then(|all| all.get(&key)) == Some(&news);
        if self.told.is_watched || !still_waits {
            return;
        }
        let (tag, title, body) = (tag_of(&key).into(), news.title.into(), news.body.into());
        self.told.shown.insert(key, news.since);
        announce(Notice::Show(SystemNotification { tag, title, body, actions: Vec::new() }), cx);
    }

    /// A kind that is turned off and on again counts only for what comes then. What the file says decides, because a change
    /// that cannot be saved is none.
    pub(crate) fn drop_unwanted_news(&mut self) {
        let wanted = &self.settled.notifications;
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
