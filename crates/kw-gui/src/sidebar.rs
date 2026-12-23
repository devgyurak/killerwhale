//! Projects, their worktrees, and the agents in them.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Bounds, Context, InteractiveElement, IntoElement, MouseButton, ParentElement, Pixels, SharedString,
    StatefulInteractiveElement, Styled, Window, canvas, div, fill, point, px, size,
};
use kw_app::api::Request;
use kw_core::agent::Agent;
use kw_core::graph::NodeState;
use kw_core::project::{Millis, Project, ProjectKind, Workspace};

use crate::shell::Shell;
use crate::store::{HISTORY, now, state_of};
use crate::theme::{Palette, name};

const STRIP: Pixels = px(40.0);

/// How long ago, in as few characters as possible.
pub fn ago(since: Millis, now: Millis) -> String {
    let seconds = now.saturating_sub(since) / 1000;
    match seconds {
        0..60 => "now".to_owned(),
        60..3600 => format!("{}m", seconds / 60),
        3600..86_400 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// The first word is enough where there is little room.
fn short(label: &'static str) -> &'static str {
    label.split(' ').next().unwrap_or(label)
}

/// The states of several agents in one: whatever needs the user first.
pub fn roll_up(states: impl IntoIterator<Item = NodeState>) -> Option<NodeState> {
    let order = |state: &NodeState| match state {
        NodeState::NeedsYou => 6,
        NodeState::Failed => 5,
        NodeState::Done => 4,
        NodeState::Working => 3,
        NodeState::Unknown => 2,
        NodeState::Stopped => 1,
        NodeState::Idle => 0,
    };
    states.into_iter().max_by_key(order)
}

/// Parts of the time shown, from 0 to 1, in which something was going on.
pub fn spans(changes: &[(Millis, NodeState)], now: Millis) -> Vec<(f32, f32, NodeState)> {
    let begin = now.saturating_sub(HISTORY);
    // Half an hour in milliseconds is exact enough as a fraction.
    #[expect(clippy::cast_precision_loss)]
    let place = |at: Millis| at.clamp(begin, now).saturating_sub(begin) as f32 / HISTORY as f32;
    let ends = changes.iter().skip(1).map(|(at, _)| *at).chain([now]);
    let all = changes.iter().zip(ends).map(|((at, state), end)| (place(*at), place(end), *state));
    all.filter(|(from, to, _)| to > from).collect()
}

/// What an agent did in the last half hour: a low line at rest, a high one at work.
fn strip(changes: Vec<(Millis, NodeState)>, palette: Palette) -> impl IntoElement {
    let spans = spans(&changes, now());
    let draw = move |bounds: Bounds<Pixels>, (): (), window: &mut Window, _: &mut gpui::App| {
        for (from, to, state) in spans {
            let height = match state {
                NodeState::NeedsYou | NodeState::Failed => bounds.size.height,
                NodeState::Working => bounds.size.height * 0.6,
                _ => px(1.0),
            };
            let left = bounds.origin.x + bounds.size.width * from;
            let top = bounds.origin.y + bounds.size.height - height;
            let width = (bounds.size.width * (to - from)).max(px(1.0));
            let mut color = palette.state(state);
            if state == NodeState::Working {
                color = palette.dim;
            }
            window.paint_quad(fill(Bounds::new(point(left, top), size(width, height)), color));
        }
    };
    canvas(|_, _, _| (), draw).w(STRIP).h(px(9.0)).flex_none()
}

impl Shell {
    pub(crate) fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let mut rows: Vec<AnyElement> = Vec::new();
        for project in &store.state.projects {
            rows.push(self.project_row(project, cx).into_any_element());
            if store.ui.collapsed.contains(&project.id) {
                continue;
            }
            for workspace in store.state.workspaces.iter().filter(|w| w.project == project.id) {
                rows.push(self.workspace_row(workspace, cx).into_any_element());
                for agent in store.agents_in(&workspace.id) {
                    rows.push(self.agent_row(agent, cx).into_any_element());
                }
            }
        }
        let elsewhere: Vec<_> =
            store.state.agents.iter().filter(|agent| agent.is_alive() && agent.workspace.is_none()).collect();
        if !elsewhere.is_empty() {
            rows.push(self.heading("Elsewhere", palette).into_any_element());
            rows.extend(elsewhere.into_iter().map(|agent| self.agent_row(agent, cx).into_any_element()));
        }
        if !store.state.archives.is_empty() {
            rows.push(self.archives_row(store.state.archives.len(), cx).into_any_element());
        }
        let add = div()
            .id("add-project")
            .px(px(12.0))
            .py(px(7.0))
            .text_color(palette.dim)
            .hover(|style| style.text_color(palette.text))
            .cursor_pointer()
            .on_click(cx.listener(|shell, _, window, cx| shell.add_project(window, cx)))
            .child("+ Add project");
        div()
            .flex()
            .flex_col()
            .size_full()
            .child(div().id("projects").flex_1().min_h_0().overflow_y_scroll().pb(px(8.0)).children(rows))
            .child(div().flex_none().border_t_1().border_color(palette.line).child(add))
    }

    fn heading(&self, text: &'static str, palette: Palette) -> impl IntoElement + use<> {
        div().px(px(12.0)).pt(px(14.0)).pb(px(4.0)).text_size(px(11.0)).text_color(palette.faint).child(text)
    }

    fn project_row(&self, project: &Project, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let is_open = !store.ui.collapsed.contains(&project.id);
        let (id, name): (_, SharedString) = (project.id.clone(), project.name.clone().into());
        // What a closed project hides must still be seen.
        let hidden = (!is_open)
            .then(|| {
                let own = store.state.workspaces.iter().filter(|w| w.project == project.id);
                roll_up(own.flat_map(|w| store.agents_in(&w.id)).map(state_of))
            })
            .flatten();
        let group: SharedString = format!("project-{id}").into();
        let new = {
            let id = id.clone();
            div()
                .id(SharedString::from(format!("new-{id}")))
                .invisible()
                .group_hover(group.clone(), gpui::Styled::visible)
                .px(px(5.0))
                .text_color(palette.dim)
                .hover(|style| style.text_color(palette.text))
                .on_click(cx.listener(move |shell, _, window, cx| {
                    cx.stop_propagation();
                    shell.new_worktree(Some(id.clone()), window, cx);
                }))
                .child("+")
        };
        div()
            .id(SharedString::from(format!("row-{id}")))
            .group(group)
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(12.0))
            .pt(px(12.0))
            .pb(px(4.0))
            .cursor_pointer()
            .on_click(cx.listener(move |shell, _, _, cx| {
                let id = id.clone();
                shell.store.update(cx, |store, cx| {
                    if !store.ui.collapsed.remove(&id) {
                        store.ui.collapsed.insert(id);
                    }
                    store.save(cx);
                });
            }))
            .child(div().w(px(9.0)).text_size(px(9.0)).text_color(palette.faint).child(if is_open {
                "\u{25be}"
            } else {
                "\u{25b8}"
            }))
            .child(div().flex_1().min_w_0().truncate().font_weight(gpui::FontWeight::SEMIBOLD).child(name))
            .children(hidden.map(|state| palette.mark(state)))
            .when(project.kind == ProjectKind::Git, |row| row.child(new))
    }

    fn workspace_row(&self, workspace: &Workspace, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let is_selected = store.ui.selected.as_ref() == Some(&workspace.id);
        let id = workspace.id.clone();
        let (select, menu) = (id.clone(), id.clone());
        let branch =
            workspace.branch.clone().or_else(|| workspace.head.as_ref().map(|head| head.chars().take(7).collect()));
        let branch = branch.filter(|branch| *branch != workspace.name);
        let text = if workspace.present { palette.text } else { palette.faint };
        div()
            .id(SharedString::from(format!("workspace-{id}")))
            .relative()
            .flex()
            .items_center()
            .gap(px(8.0))
            .h(px(26.0))
            .pl(px(27.0))
            .pr(px(12.0))
            .cursor_pointer()
            .map(|row| if is_selected { row.bg(palette.selected) } else { row.hover(|style| style.bg(palette.hover)) })
            .on_click(cx.listener(move |shell, _, window, cx| {
                shell.store.update(cx, |store, cx| store.select(&select, cx));
                shell.focus_tab(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |shell, _, window, cx| shell.ask_removal(menu.clone(), window, cx)),
            )
            .child(div().flex_none().max_w(px(150.0)).truncate().text_color(text).child(workspace.name.clone()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(11.0))
                    .text_color(palette.faint)
                    .children(if workspace.present { branch } else { Some("folder is missing".to_owned()) }),
            )
    }

    fn agent_row(&self, agent: &Agent, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let state = state_of(agent);
        let changes: Vec<_> = store.history(&agent.id).collect();
        let crew = agent.crew.alive();
        let task = agent.task.clone().unwrap_or_default();
        let id = agent.id.clone();
        let source = format!("{} \u{b7} {}", name(state), agent.cwd.display());
        div()
            .id(SharedString::from(format!("agent-{id}")))
            .flex()
            .items_center()
            .gap(px(7.0))
            .h(px(24.0))
            .pl(px(37.0))
            .pr(px(12.0))
            .text_size(px(12.0))
            .cursor_pointer()
            .hover(|style| style.bg(palette.hover))
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(source.clone()).build(window, cx))
            .on_click(cx.listener(move |shell, _, window, cx| shell.show_agent(&id, window, cx)))
            .child(palette.mark(state))
            .child(div().flex_none().child(short(agent.kind.label())))
            .child(div().flex_1().min_w_0().truncate().text_color(palette.dim).child(task))
            .when(crew > 0, |row| {
                row.child(
                    div().flex_none().text_size(px(11.0)).text_color(palette.dim).child(format!("\u{2443}{crew}")),
                )
            })
            .child(strip(changes, palette))
            .child(
                div()
                    .w(px(24.0))
                    .flex_none()
                    .text_right()
                    .text_size(px(11.0))
                    .text_color(if state == NodeState::NeedsYou { palette.signal } else { palette.faint })
                    .child(ago(agent.status.since, now())),
            )
    }

    fn archives_row(&self, count: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        div()
            .id("archives")
            .px(px(12.0))
            .pt(px(14.0))
            .pb(px(4.0))
            .text_size(px(11.0))
            .text_color(palette.faint)
            .cursor_pointer()
            .hover(|style| style.text_color(palette.text))
            .on_click(cx.listener(|shell, _, window, cx| shell.show_archives(window, cx)))
            .child(format!("Archived ({count})"))
    }

    /// The user has looked at what an agent did.
    pub(crate) fn see(&self, agent: &Agent, cx: &mut Context<Self>) {
        if agent.status.is_unseen() {
            let request = Request::SeeAgent { agent: agent.id.clone() };
            self.store.update(cx, |store, cx| store.ask(request, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::just_now(59_000, "now")]
    #[case::minutes(61_000, "1m")]
    #[case::hours(7_200_000, "2h")]
    #[case::days(200_000_000, "2d")]
    fn given_time_that_passed_when_writing_then_it_is_short(#[case] passed: Millis, #[case] expected: &str) {
        // Given
        let since = 1_000;

        // When
        let text = ago(since, since + passed);

        // Then
        assert_eq!(text, expected);
    }

    #[test]
    fn given_agents_of_a_workspace_when_rolling_up_then_what_needs_the_user_wins() {
        // Given
        let states = [NodeState::Working, NodeState::NeedsYou, NodeState::Done];

        // When
        let all = roll_up(states);

        // Then
        assert_eq!((all, roll_up([])), (Some(NodeState::NeedsYou), None));
    }

    #[test]
    fn given_changes_older_than_what_is_shown_when_placing_then_they_begin_at_the_edge() {
        // Given
        let now = HISTORY * 2;
        let changes = [(0, NodeState::Idle), (now - HISTORY / 2, NodeState::Working)];

        // When
        let spans = spans(&changes, now);

        // Then
        assert_eq!(spans, [(0.0, 0.5, NodeState::Idle), (0.5, 1.0, NodeState::Working)]);
    }
}
