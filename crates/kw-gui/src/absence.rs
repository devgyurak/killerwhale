//! What has happened while the user was away: the line above the terminals, and the list behind it.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, DispatchPhase, InteractiveElement, IntoElement, MouseDownEvent, ParentElement, Pixels,
    ScrollEvent, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, canvas, div,
};
use kw_app::api::Request;
use kw_core::absence::{Event, Group, LookedAt, Sign, Subject, summary, time_away};
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, WorkspaceId};
use kw_core::layout::Content;
use kw_core::path::one_line;
use kw_core::project::Millis;

use crate::dialogs::Modal;
use crate::news::place;
use crate::shell::Shell;
use crate::store::{Store, now};
use crate::theme::{self, Palette, dp};

/// How exact the time of the last input is after a crash.
const EXACT: Millis = 60_000;

/// A line of the list. The list changes by itself while the user reads it.
type RowId = (WorkspaceId, Option<Subject>);

#[derive(Default)]
pub(crate) struct NewsList {
    chosen: Option<RowId>,
    scroll: ScrollHandle,
}

enum Row {
    Event(Event),
    /// Nobody knows what has become of the pull request of this worktree.
    Unknown(WorkspaceId),
}

impl Row {
    fn id(&self) -> RowId {
        match self {
            Self::Event(event) => (event.workspace.clone(), Some(event.subject.clone())),
            Self::Unknown(workspace) => (workspace.clone(), None),
        }
    }
}

fn state_of(group: Group) -> NodeState {
    match group {
        Group::Waits => NodeState::NeedsYou,
        Group::Failed | Group::CheckFailed | Group::Conflict => NodeState::Failed,
        Group::Pull => NodeState::Idle,
        Group::CheckPassed | Group::Done => NodeState::Done,
    }
}

/// The store stays while the window is closed.
impl Store {
    /// The window has learned something about the user.
    pub fn note(&mut self, sign: Sign, now: Millis, cx: &mut Context<Self>) {
        // Before the last look is there, nobody knows when the user was here the last time.
        let returned = self.attendance.note(sign, now);
        let folded = sign == Sign::Input && self.attendance.touch(now);
        if returned || folded {
            cx.notify();
        }
        if folded {
            self.save(cx);
        }
        if !self.is_ready() {
            return;
        }
        if sign == Sign::Input
            && let Some(selected) = self.ui.selected.clone()
            && let Some(seen) = self.attendance.look(&selected, &self.state.news.events, now)
        {
            self.tell_seen(seen, cx);
        }
        let (last, saved) = (self.attendance.last_input(), self.ui.last_input);
        let is_old = last.is_some_and(|last| last.saturating_sub(saved.unwrap_or(0)) >= EXACT);
        if is_old || (sign == Sign::Closed && last != saved) {
            self.ui.last_input = last;
            self.save(cx);
        }
    }

    /// The user has opened a worktree. What happens there later is told again.
    pub(crate) fn open_news(&mut self, workspace: &WorkspaceId, cx: &mut Context<Self>) {
        let now = now();
        self.attendance.open(workspace, now);
        // Also without any news here: some may be on their way, and the window may be closed before they arrive.
        self.tell_seen(LookedAt::Worktree { workspace: workspace.clone(), until: now }, cx);
    }

    /// The daemon still has something that has happened before the user has looked there.
    pub(crate) fn tell_late_news(&mut self, cx: &Context<Self>) {
        self.attendance.late(&self.state.news.events, now()).into_iter().for_each(|seen| self.tell_seen(seen, cx));
    }

    /// When the daemon does not hear of it, it tells these again. That is no trouble for anybody who opens a worktree.
    fn tell_seen(&self, seen: LookedAt, cx: &Context<Self>) {
        self.request(Request::SeeNews { seen }, cx).detach();
    }

    /// The user has gone to what this is about.
    pub(crate) fn look_at_news(&mut self, subject: &Subject, cx: &Context<Self>) {
        if let Some(seen) = self.attendance.look_at(subject, &self.state.news.events) {
            self.tell_seen(seen, cx);
        }
    }

    pub fn see_all_news(&mut self, cx: &mut Context<Self>) {
        if let Some(seen) = self.attendance.see_all(&self.state.news.events) {
            self.ask(Request::SeeNews { seen }, cx);
        }
        cx.notify();
    }

    fn unseen_news(&self) -> Vec<Event> {
        self.attendance.news(&self.state.news.events)
    }
}

impl Shell {
    pub(crate) fn listen_to_keys(window: &Window, cx: &mut Context<Self>) -> Subscription {
        let (shell, own) = (cx.weak_entity(), window.window_handle());
        cx.intercept_keystrokes(move |_, window, cx| {
            if window.window_handle() == own {
                // It is gone when the window is being closed.
                let _ = shell.update(cx, |shell, cx| shell.hear_input(window, cx));
            }
        })
    }

    /// Clicks and scrolling anywhere in the window. The mouse also moves when somebody bumps into the desk.
    pub(crate) fn listen_to_input(cx: &Context<Self>) -> impl IntoElement + use<> {
        let shell = cx.weak_entity();
        let hear = move |phase: DispatchPhase, window: &mut Window, cx: &mut App| {
            if phase == DispatchPhase::Capture {
                // It is gone when the window is being closed.
                let _ = shell.update(cx, |shell, cx| shell.hear_input(window, cx));
            }
        };
        let paint = move |_, (), window: &mut Window, _: &mut App| {
            let own = hear.clone();
            window.on_mouse_event(move |_: &MouseDownEvent, phase, window, cx| own(phase, window, cx));
            window.on_mouse_event(move |_: &ScrollEvent, phase, window, cx| hear(phase, window, cx));
        };
        canvas(|_, _, _| (), paint).absolute().size_0()
    }

    fn hear_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let now = now();
        let was_there = self.store.read(cx).attendance.is_there(now);
        self.store.update(cx, |store, cx| store.note(Sign::Input, now, cx));
        if !was_there {
            self.notice(window, cx);
        }
    }

    fn news_rows(&self, cx: &App) -> Vec<Row> {
        let store = self.store.read(cx);
        let outcomes = self.outcomes.read(cx);
        let pulls = outcomes.pulls_to_hear_of(store);
        let unknown = store.attendance.unheard(&pulls).into_iter();
        let unknown = unknown.filter(|id| outcomes.trouble_with(id).is_some()).cloned().map(Row::Unknown);
        store.unseen_news().into_iter().map(Row::Event).chain(unknown).collect()
    }

    /// The line, and what is the most urgent in it.
    fn news_told(&self, cx: &App) -> Option<(String, NodeState)> {
        let time = self.store.read(cx).attendance.time_away()?;
        let rows = self.news_rows(cx);
        let events = rows.iter().filter_map(|row| if let Row::Event(event) = row { Some(event.clone()) } else { None });
        let events: Vec<_> = events.collect();
        let text = summary(time, &events, rows.len() - events.len())?;
        Some((text, events.first().map_or(NodeState::Unknown, |event| state_of(event.what.group()))))
    }

    /// What the line above the terminals says.
    pub fn news_words(&self, cx: &App) -> Option<String> {
        self.news_told(cx).map(|(text, _)| text)
    }

    /// What the list says, from the top, and where that is.
    pub fn news_listed(&self, cx: &App) -> Vec<(String, String)> {
        let state = &self.store.read(cx).state;
        self.news_rows(cx).iter().map(|row| (self.told(row, cx).1, place(state, Some(&row.id().0)))).collect()
    }

    /// One line, as long as there is something to tell. It takes no keyboard from anybody.
    pub(crate) fn news_line(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let (text, state) = self.news_told(cx)?;
        let palette = Palette::get(cx);
        let hide = Self::answer("hide-news", t!("Not now"), cx, |shell, _, cx| {
            shell.store.update(cx, |store, cx| {
                let events = store.state.news.events.clone();
                store.attendance.put_off(&events);
                store.save(cx);
            });
            // Otherwise the line would open the list.
            cx.stop_propagation();
        });
        let line = Self::strip(state, text.into(), cx).id("news").cursor_pointer().child(hide);
        let line = line.hover(|style| style.bg(palette.hover));
        Some(line.on_click(cx.listener(|shell, _, window, cx| shell.show_news(window, cx))).into_any_element())
    }

    pub(crate) fn show_news(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = self.news_rows(cx).first().map(Row::id);
        self.ask_plain(Modal::News(NewsList { chosen, ..NewsList::default() }), window, cx);
    }

    pub(crate) fn step_news(&mut self, step: isize, cx: &mut Context<Self>) {
        let ids: Vec<_> = self.news_rows(cx).iter().map(Row::id).collect();
        let Some(Modal::News(list)) = &mut self.modal else { return };
        let at = ids.iter().position(|id| list.chosen.as_ref() == Some(id));
        let next = at.map_or(0, |at| at.saturating_add_signed(step).min(ids.len().saturating_sub(1)));
        list.chosen = ids.get(next).cloned();
        list.scroll.scroll_to_item(next);
        cx.notify();
    }

    pub(crate) fn accept_news(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::News(list)) = &self.modal else { return };
        let Some(chosen) = list.chosen.clone() else { return };
        // It may be over by now.
        if self.news_rows(cx).iter().any(|row| row.id() == chosen) {
            self.go_to_news(&chosen, window, cx);
        }
    }

    fn go_to_news(&mut self, (workspace, subject): &RowId, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss(window, cx);
        if let Some(Subject::Agent(id)) = subject
            && self.has_terminal(id, cx)
        {
            // It can be in another worktree than the one this is about, of which the user then sees nothing else.
            return self.show_agent(id, window, cx);
        }
        self.store.update(cx, |store, cx| store.select(workspace, cx));
        self.is_sidebar_over = false;
        self.focus_tab(window, cx);
        match subject {
            Some(Subject::Decision(id)) => self.ask_decision(id, window, cx),
            Some(Subject::Conflict(_)) => self.open_tab(Content::Merges, window, cx),
            Some(Subject::Check) => {
                let output = self.output_of_check(workspace, cx).map(Content::Terminal);
                self.open_tab(output.unwrap_or(Content::Merges), window, cx);
            }
            Some(Subject::Agent(_) | Subject::Pull(_)) | None => {}
        }
    }

    fn has_terminal(&self, id: &AgentId, cx: &App) -> bool {
        let state = &self.store.read(cx).state;
        let session = state.agents.iter().find(|agent| agent.id == *id).and_then(|agent| agent.session.as_ref());
        session.is_some_and(|session| state.sessions.iter().any(|one| one.id == *session && one.workspace.is_some()))
    }

    fn told(&self, row: &Row, cx: &App) -> (NodeState, String, Option<Millis>) {
        match row {
            Row::Event(event) => {
                let text = event.what.text();
                let text = match &event.subject {
                    Subject::Conflict(None) => t!("{text} with the branch it goes into", text = text),
                    Subject::Conflict(Some(other)) => {
                        t!("{text} with {name}", text = text, name = self.worktree_name(other, cx))
                    }
                    Subject::Pull(number) => format!("{text}: #{number}"),
                    _ => text,
                };
                (state_of(event.what.group()), text, Some(event.at))
            }
            Row::Unknown(workspace) => {
                let why = self.outcomes.read(cx).trouble_with(workspace).as_deref().map(one_line).unwrap_or_default();
                (NodeState::Unknown, t!("Pull request not known: {why}", why = why), None)
            }
        }
    }

    pub(crate) fn news_sheet(&self, list: &NewsList, high: Pixels, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let news = self.news_rows(cx);
        let is_empty = news.is_empty();
        let title = store.attendance.time_away().map_or_else(
            || t!("What you have not looked at").to_owned(),
            |time| t!("While you were away for {time}", time = time_away(time)),
        );
        let rows = news.iter().enumerate().map(|(at, row)| {
            let id = row.id();
            let (state, text, since) = self.told(row, cx);
            let place: SharedString = place(&store.state, Some(&id.0)).into();
            div()
                .id(("news", at))
                .flex()
                .items_center()
                .gap(dp(10.0))
                .px(dp(8.0))
                .py(dp(5.0))
                .rounded(theme::ROUND)
                .cursor_pointer()
                .map(|line| {
                    let is_chosen = list.chosen.as_ref() == Some(&id);
                    if is_chosen { line.bg(palette.selected) } else { line.hover(|style| style.bg(palette.hover)) }
                })
                .child(palette.mark(state))
                .child(div().flex_1().min_w_0().truncate().child(text))
                .child(div().max_w(dp(220.0)).min_w_0().truncate().text_color(palette.dim).child(place))
                .child(
                    div()
                        .min_w(dp(32.0))
                        .flex_none()
                        .whitespace_nowrap()
                        .text_right()
                        .text_color(palette.dim)
                        .children(since.map(|since| crate::sidebar::ago(since, now()))),
                )
                .on_click(cx.listener(move |shell, _, window, cx| shell.go_to_news(&id, window, cx)))
        });
        let rows = div()
            .id("news-list")
            .flex()
            .flex_col()
            .max_h(high)
            .overflow_y_scroll()
            .track_scroll(&list.scroll)
            .children(rows);
        let seen = self.button("seen", t!("Mark all as seen"), false, cx);
        let seen = seen.on_click(cx.listener(|shell, _, window, cx| {
            shell.store.update(cx, Store::see_all_news);
            shell.dismiss(window, cx);
        }));
        let close = self.button("close", t!("Close"), is_empty, cx);
        let close = close.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx)));
        let open = self.button("open", t!("Open"), true, cx);
        let open = open.on_click(cx.listener(|shell, _, window, cx| shell.accept_news(window, cx)));
        let buttons = div().flex().justify_end().gap(dp(8.0)).pt(dp(6.0));
        let buttons = match is_empty {
            true => buttons.child(close),
            false => buttons.child(seen).child(div().flex_1()).child(close).child(open),
        };
        Self::sheet(title)
            .map(|sheet| match is_empty {
                true => sheet.child(div().text_color(palette.dim).child(t!("Nothing that you have not looked at."))),
                false => sheet.child(rows),
            })
            .child(buttons)
            .into_any_element()
    }
}
