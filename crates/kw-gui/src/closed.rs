//! Brings back tabs the user has closed.

use std::collections::VecDeque;

use gpui::{App, Context, Window};
use kw_app::api::{Failure, FailureKind, NewAgent, NewSession, Reply, Request};
use kw_core::agent::Agent;
use kw_core::closed::{Closed, Cursor, Ended, Talk, Was};
use kw_core::id::{SessionId, WorkspaceId};
use kw_core::layout::{Content, Spot, TabId};
use kw_core::session::Session;

use crate::editor::Goal;
use crate::shell::Shell;
use crate::store::{Connection, Store, Trouble};

/// What starts in place of an ended terminal, the best first. A folder may be gone by now, or be outside the workspace,
/// where nobody would see what starts.
fn successors(workspace: &WorkspaceId, ended: Ended) -> VecDeque<Request> {
    let Ended { folder, name, talk, .. } = ended;
    let agent = talk.map(|Talk { kind, conversation, folder }| {
        Request::StartAgent(NewAgent {
            kind,
            dir: Some(folder),
            workspace: Some(workspace.clone()),
            prompt: None,
            model: None,
            resume: Some(conversation),
            name: name.clone(),
            size: None,
        })
    });
    let shell = |dir| {
        let workspace = Some(workspace.clone());
        Request::CreateSession(NewSession { dir, workspace, command: Vec::new(), name: name.clone(), size: None })
    };
    agent.into_iter().chain([shell(Some(folder)), shell(None)]).collect()
}

/// A shell opens instead.
fn silent(why: &str) -> Trouble {
    Trouble(Failure::new(FailureKind::Conflict, t!("The conversation does not go on: {why}", why = why)))
}

impl Store {
    /// Does an agent hold this conversation? The user may have continued it elsewhere.
    fn is_held(&self, talk: &Talk, closed: &SessionId) -> bool {
        let holds = |agent: &Agent| {
            agent.is_alive()
                && agent.kind == talk.kind
                && agent.conversation.as_ref() == Some(&talk.conversation)
                // The state without the closed one may come later than the answer.
                && agent.session.as_ref() != Some(closed)
        };
        self.state.agents.iter().any(holds)
    }

    /// The conversation that goes on when this terminal comes back: that of an agent that ends with it, or for which it
    /// was made. When the user has ended one in a shell, they are done with it.
    fn talk_in(&self, session: &Session) -> Option<Talk> {
        let is_its_own = |agent: &&Agent| {
            let was_made_for_it = !session.command.is_empty() && !session.is_running();
            agent.session.as_ref() == Some(&session.id) && (agent.is_alive() || agent.cut_off || was_made_for_it)
        };
        let agent = self.state.agents.iter().filter(is_its_own).max_by_key(|agent| agent.started_at)?;
        let conversation = agent.conversation.clone()?;
        Some(Talk { kind: agent.kind, conversation, folder: agent.cwd.clone() })
    }

    /// What is needed to bring a terminal back. Nobody can tell once it is closed.
    fn terminal_to_close(&self, session: &SessionId) -> Option<Closed> {
        let session = self.state.sessions.iter().find(|known| known.id == *session)?;
        let workspace = session.workspace.clone()?;
        let layout = self.ui.layouts.get(&workspace)?;
        let spot = layout.spot(layout.find(&Content::Terminal(session.id.clone()))?)?;
        let ended = Ended {
            session: session.id.clone(),
            folder: session.cwd.clone(),
            name: session.name.clone(),
            talk: self.talk_in(session),
        };
        Some(Closed { workspace, was: Was::Terminal(ended), spot })
    }

    /// Asks the first of these that can be done, and gives the new terminal its place.
    fn start_again(
        &mut self,
        mut requests: VecDeque<Request>,
        spot: Spot,
        then: impl FnOnce(&mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = requests.pop_front() else { return };
        let (is_last, is_talk) = (requests.is_empty(), matches!(request, Request::StartAgent(_)));
        let reply = self.request(request, cx);
        cx.spawn(async move |store, cx| {
            let reply = reply.await;
            // An error means that the application ends.
            let _ = store.update(cx, |store, cx| match reply {
                Ok(Reply::Session(session)) => {
                    let Some(workspace) = session.workspace.clone() else { return };
                    let content = Content::Terminal(session.id.clone());
                    // The state with the new terminal may arrive after this answer.
                    if !store.state.sessions.iter().any(|known| known.id == session.id) {
                        store.state.sessions.push(session);
                    }
                    store.select(&workspace, cx);
                    store.change_layout(|layout| layout.put_back(content, &spot), cx);
                    then(cx);
                }
                Ok(_) => {}
                Err(failure) if !is_last => {
                    if is_talk {
                        cx.emit(silent(&failure.message));
                    }
                    store.start_again(requests, spot, then, cx);
                }
                Err(failure) => cx.emit(Trouble(failure)),
            });
        })
        .detach();
    }
}

impl Shell {
    /// Closes a terminal, and remembers it once it is closed.
    pub(crate) fn end_session(&mut self, session: &SessionId, request: Request, cx: &mut Context<Self>) {
        let closed = self.store.read(cx).terminal_to_close(session);
        self.store.update(cx, |store, cx| {
            store.view_turn = store.view_turn.wrapping_add(1);
            store.ask_or(request, cx, |store, _, _| store.closed.extend(closed), |_| {});
        });
    }

    pub(crate) fn terminal_to_close(&self, session: &SessionId, cx: &App) -> Option<Closed> {
        self.store.read(cx).terminal_to_close(session)
    }

    /// Closes any other tab, and remembers it.
    pub(crate) fn end_page(&mut self, workspace: &WorkspaceId, tab: TabId, cx: &mut Context<Self>) {
        let cursor = |content: &Content| match content {
            Content::File(file) => self.view_ready(workspace, &file.0, cx).and_then(|view| view.read(cx).cursor(cx)),
            _ => None,
        };
        let store = self.store.read(cx);
        let Some(layout) = store.ui.layouts.get(workspace) else { return };
        let content = layout.tabs().find(|own| own.id == tab).map(|own| own.content.clone());
        let closed = content.zip(layout.spot(tab)).map(|(content, spot)| {
            let cursor = cursor(&content);
            Closed { workspace: workspace.clone(), was: Was::Page(content, cursor), spot }
        });
        self.store.update(cx, |store, cx| {
            store.closed.extend(closed);
            if let Some(layout) = store.ui.layouts.get_mut(workspace) {
                layout.close(tab);
                store.view_turn = store.view_turn.wrapping_add(1);
                store.save(cx);
            }
        });
    }

    /// Shows the tab again that was closed last.
    pub(crate) fn reopen_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // It would be forgotten, although a moment later it could come back.
        if self.store.read(cx).connection != Connection::Live {
            return;
        }
        let closed = self.store.update(cx, |store, _| {
            let (state, layouts) = (&store.state, &store.ui.layouts);
            store.closed.pop(|closed| {
                let is_there = state.workspaces.iter().any(|workspace| workspace.id == closed.workspace);
                let is_open = |content| layouts.get(&closed.workspace).is_some_and(|own| own.find(content).is_some());
                is_there && !matches!(&closed.was, Was::Page(content, _) if is_open(content))
            })
        });
        let Some(Closed { workspace, was, spot }) = closed else { return };
        match was {
            Was::Terminal(mut ended) => {
                let (window, shell) = (window.window_handle(), cx.weak_entity());
                let focus = move |cx: &mut Context<Store>| {
                    cx.defer(move |cx| {
                        // The window may be gone.
                        let _ = window
                            .update(cx, |_, window, cx| shell.update(cx, |shell, cx| shell.focus_tab(window, cx)));
                    });
                };
                self.store.update(cx, |store, cx| {
                    if ended.talk.take_if(|talk| store.is_held(talk, &ended.session)).is_some() {
                        cx.emit(silent(t!("it is open in another terminal")));
                    }
                    store.start_again(successors(&workspace, ended), spot, focus, cx);
                });
            }
            Was::Page(content, cursor) => {
                self.store.update(cx, |store, cx| {
                    store.select(&workspace, cx);
                    if let Content::File(file) = &content {
                        store.ui.files.entry(workspace.clone()).or_default().opened(file);
                    }
                    store.change_layout(|layout| layout.put_back(content.clone(), &spot), cx);
                });
                // One that is still in memory knows more than this, such as what can be undone.
                if let (Content::File(file), Some(Cursor { line, letters })) = (&content, cursor)
                    && self.view_ready(&workspace, &file.0, cx).is_none()
                {
                    let goal = Goal { line, part: Some((letters, letters)) };
                    self.file_view(&workspace, &file.0, window, cx).update(cx, |view, cx| view.go(goal, window, cx));
                }
                self.focus_tab(window, cx);
            }
        }
        cx.notify();
    }
}
