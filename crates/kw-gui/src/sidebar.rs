//! Projects, their worktrees, and the agents in them.

use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, Bounds, ClipboardItem, Context, Div, ExternalPaths, InteractiveElement, IntoElement,
    ParentElement, Pixels, Rems, SharedString, StatefulInteractiveElement, Styled, WeakEntity, Window, canvas, div,
    fill, img, point, px, size,
};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use gpui_component::tooltip::Tooltip;
use kw_app::api::Request;
use kw_core::agent::{Activity, Agent, Need};
use kw_core::graph::NodeState;
use kw_core::id::{ProjectId, SessionId, WorkspaceId};
use kw_core::limits::{HOLD, Limits, Untold};
use kw_core::order::Place;
use kw_core::project::{Millis, Project, ProjectKind, Workspace};
use kw_core::pull_request::{PullAnswer, PullRequest};
use kw_core::source_control::Digest;

use crate::assets::{CREW, FOLDER, PLUS, REFRESH, arrow, icon, icon_of};
use crate::checks::{in_words, part};
use crate::dialogs::Naming;
use crate::faces::owner_of;
use crate::merges::conflicts;
use crate::outcomes::{Tone, describe, open_pull, parts, pull_part, tone_of};
use crate::panes::Ghost;
use crate::shell::{Shell, gives_way};
use crate::store::{HISTORY, Shelf, now, state_of};
use crate::theme::{self, Palette, doing, dp};
use crate::tool::tool;

/// From here on there is room for how long an agent has waited, beside what it waits for.
const WIDE: f32 = 340.0;
/// Below this, only the name of an agent that waits is left in its row.
const ROOMY: f32 = 240.0;

/// A project while it is dragged.
struct MovedProject {
    id: ProjectId,
    group: Option<String>,
    name: SharedString,
}

struct MovedGroup(String);

/// How long ago, in as few characters as possible.
pub fn ago(since: Millis, now: Millis) -> String {
    let seconds = now.saturating_sub(since) / 1000;
    match seconds {
        0..60 => t!("now").to_owned(),
        60..3600 => t!("{minutes}m", minutes = seconds / 60),
        3600..86_400 => t!("{hours}h", hours = seconds / 3600),
        _ => t!("{days}d", days = seconds / 86_400),
    }
}

/// The time until then, such as `2h`.
pub(crate) fn left(at: Millis, now: Millis) -> String {
    match at.saturating_sub(now).div_ceil(60_000) {
        minutes @ 0..60 => t!("{minutes}m", minutes = minutes.max(1)),
        minutes @ 60..1440 => t!("{hours}h {minutes}m", hours = minutes / 60, minutes = minutes % 60),
        minutes => t!("{days}d {hours}h", days = minutes / 1440, hours = minutes % 1440 / 60),
    }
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

/// The room above the name of a group.
const ABOVE_GROUP: Rems = dp(10.0);

/// Rows end this far from the edge, so that one sees which is chosen without a band across the sidebar.
const MARGIN: Pixels = px(6.0);

/// What an agent did in the last half hour, as a thin line below its name. Hardly to be seen where it rested.
fn strip(changes: Vec<(Millis, NodeState)>, palette: Palette) -> impl IntoElement {
    let spans = spans(&changes, now());
    let draw = move |bounds: Bounds<Pixels>, (): (), window: &mut Window, _: &mut gpui::App| {
        for (from, to, state) in spans {
            let color = match state {
                NodeState::NeedsYou | NodeState::Failed => palette.state(state),
                NodeState::Working => palette.faint.opacity(0.55),
                NodeState::Done | NodeState::Idle | NodeState::Stopped | NodeState::Unknown => palette.line,
            };
            let left = bounds.origin.x + bounds.size.width * from;
            let width = (bounds.size.width * (to - from)).max(px(2.0));
            let part = Bounds::new(point(left, bounds.origin.y), size(width, bounds.size.height));
            window.paint_quad(fill(part, color).corner_radii(px(1.0)));
        }
    };
    canvas(|_, _, _| (), draw).w_full().h(dp(2.0))
}

impl Shell {
    pub(crate) fn sidebar(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let mut rows: Vec<AnyElement> = Vec::new();
        for shelf in store.shelves() {
            if let Some(name) = shelf.name {
                rows.push(self.group_row(name, &shelf, cx).into_any_element());
            }
            if !shelf.is_open {
                continue;
            }
            for project in shelf.projects {
                let mut own = vec![self.project_row(project, cx).into_any_element()];
                if !store.ui.collapsed.contains(&project.id) {
                    for workspace in store.workspaces_of(&project.id) {
                        own.push(self.workspace_row(workspace, cx).into_any_element());
                        own.extend(
                            store.agents_in(&workspace.id).map(|agent| self.agent_row(agent, cx).into_any_element()),
                        );
                    }
                }
                rows.push(self.project_block(project, own, cx).into_any_element());
            }
        }
        let mut homeless = store.homeless().peekable();
        if homeless.peek().is_some() {
            let about = t!("These agents run in terminals of killerwhale, in folders of no project.");
            let head = div().id("no-project").mx(MARGIN).px(MARGIN).pt(dp(8.0)).pb(dp(3.0));
            let head = head.tooltip(move |window, cx| Tooltip::new(about).build(window, cx));
            rows.push(head.child(t!("No project")).into_any_element());
            rows.extend(homeless.map(|agent| self.agent_row(agent, cx).into_any_element()));
        }
        if !store.state.archives.is_empty() {
            rows.push(self.archives_row(store.state.archives.len(), cx).into_any_element());
        }
        let add = div()
            .id("add-project")
            .flex()
            .items_center()
            .gap(dp(6.0))
            .m(MARGIN)
            .px(MARGIN)
            .h(dp(26.0))
            .rounded(theme::ROUND)
            .hover(|style| style.bg(palette.hover))
            .cursor_pointer()
            .on_click(cx.listener(|shell, _, window, cx| shell.add_project(None, window, cx)))
            .child(icon(PLUS, dp(13.0), palette.text))
            .child(t!("Add project"));
        div()
            .id("left-panel")
            .flex()
            .flex_col()
            .size_full()
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(palette.hover))
            .on_drop(cx.listener(|shell, files: &ExternalPaths, _, cx| {
                shell.add_folders(files.paths().to_vec(), None, cx);
            }))
            .child(
                div()
                    .id("projects")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.projects_scroll)
                    .children(rows.into_iter().map(|row| div().flex_none().child(row)))
                    .child(Self::empty_space(cx)),
            )
            .child(add.flex_none())
    }

    /// The row of a project among those of the list.
    pub(crate) fn row_of(&self, project: &ProjectId, cx: &Context<Self>) -> Option<usize> {
        let mut row = 0;
        for shelf in self.store.read(cx).shelves() {
            row += usize::from(shelf.name.is_some());
            if shelf.is_open {
                if let Some(at) = shelf.projects.iter().position(|own| own.id == *project) {
                    return Some(row + at);
                }
                row += shelf.projects.len();
            }
        }
        None
    }

    /// How much of their plans the agents have used, beside each other. Without room only what matters most.
    pub(crate) fn limits(&self, has_room: bool, cx: &Context<Self>) -> Vec<AnyElement> {
        let palette = Palette::get(cx);
        let state = &self.store.read(cx).state;
        let (all, untold) = (&state.limits, &state.untold_limits);
        let fullest = |limits: &Limits| limits.current(now()).into_iter().max_by_key(|window| window.used_percent);
        let most = all.iter().filter_map(fullest).map(|window| window.used_percent).max().unwrap_or_default();
        let rows = all.iter().map(|limits| {
            let (now, known) = (now(), limits.current(now()));
            // The tooltip has all of them.
            let gauges = if has_room { known.clone() } else { limits.shown(now) };
            let gauges = gauges.into_iter().map(|window| {
                let used = f32::from(window.used_percent) / 100.0;
                let is_urgent = window.used_percent >= 90 && window.used_percent == most;
                let color = if is_urgent { palette.danger } else { palette.dim };
                let gauge = div().w(dp(26.0)).h(dp(3.0)).rounded_full().bg(palette.line);
                let gauge = gauge.child(div().h_full().w(gpui::relative(used)).rounded_full().bg(color));
                let left = window.left(now).filter(|_| is_urgent).map(|left| t!("{left} left", left = left));
                div()
                    .flex()
                    .items_center()
                    .gap(dp(5.0))
                    .child(window.label())
                    .child(gauge)
                    .child(div().text_color(color).child(format!("{}%", window.used_percent)))
                    .children(left.map(|left| div().text_color(palette.faint).child(left)))
            });
            let about = known.iter().map(|window| {
                let reset = window
                    .left(now)
                    .map(|left| format!(", {}", t!("resets in {left}", left = left)))
                    .unwrap_or_default();
                format!("{} {}%{reset}", window.label(), window.used_percent)
            });
            let about = about.collect::<Vec<_>>().join(" \u{b7} ");
            let why = untold.iter().find(|untold| untold.kind == limits.kind);
            let why =
                why.map(|untold| format!(" ({})", t!("not asked anew: {why}", why = untold.why))).unwrap_or_default();
            let plan = limits.plan.as_ref().map(|plan| format!(" ({plan})")).unwrap_or_default();
            let about = format!("{}{plan}: {about}{why}", limits.kind.label());
            div()
                .id(limits.kind.label())
                .flex()
                .flex_none()
                .items_center()
                .gap(dp(8.0))
                .tooltip(move |window, cx| Tooltip::new(about.clone()).build(window, cx))
                .child(icon(icon_of(limits.kind), dp(13.0), palette.text))
                .children(gauges)
                .into_any_element()
        });
        let is_unknown = |untold: &&Untold| all.iter().all(|limits| limits.kind != untold.kind);
        let unknown = untold.iter().filter(is_unknown).map(|untold| {
            let about = t!("{agent}: the limits are not known, {why}", agent = untold.kind.label(), why = untold.why);
            div()
                .id(untold.kind.label())
                .flex()
                .flex_none()
                .items_center()
                .gap(dp(5.0))
                .text_color(palette.faint)
                .tooltip(move |window, cx| Tooltip::new(about.clone()).build(window, cx))
                .child(icon(icon_of(untold.kind), dp(13.0), palette.faint))
                .child("\u{2013}")
                .into_any_element()
        });
        rows.chain(unknown).collect()
    }

    /// Asks the agents for their limits. Nobody may for a while after that, in no window.
    pub(crate) fn refresh_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let is_held = self.is_limits_held();
        let about = if is_held {
            t!("The agents were asked for their limits just now.")
        } else {
            t!("Ask the agents for their limits")
        };
        let button = div()
            .id("refresh-limits")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(dp(18.0))
            .rounded(theme::ROUND)
            .tooltip(move |window, cx| Tooltip::new(about).build(window, cx))
            .child(icon(REFRESH, dp(12.0), if is_held { palette.line } else { palette.dim }));
        if is_held {
            return button;
        }
        button.cursor_pointer().hover(|style| style.bg(palette.hover)).on_click(cx.listener(|shell, _, _, cx| {
            // A second click may come before the daemon tells that nobody may ask.
            if !shell.is_limits_held() {
                shell.hold_limits(now() + HOLD, cx);
                shell.ask(Request::RefreshLimits, cx);
            }
        }))
    }

    /// May nobody ask for the limits now?
    fn is_limits_held(&self) -> bool {
        // The clock may have been set back since.
        self.limits_held_until.is_some_and(|until| (1..=HOLD).contains(&until.saturating_sub(now())))
    }

    /// Nobody may ask for the limits until then. Draws the button anew when it can be used again.
    pub(crate) fn hold_limits(&mut self, until: Millis, cx: &mut Context<Self>) {
        let left = until.saturating_sub(now());
        // The clock may have been set back, and then the time is far away.
        if !(1..=HOLD).contains(&left) || self.limits_held_until == Some(until) {
            return;
        }
        self.limits_held_until = Some(until);
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(Duration::from_millis(left + 50)).await;
            // Fails when the window is closed.
            let _ = shell.update(cx, |_, cx| cx.notify());
        })
        .detach();
        cx.notify();
    }

    /// Below all projects. A right click here is about none of them.
    fn empty_space(cx: &Context<Self>) -> impl IntoElement + use<> {
        let (shell, palette) = (cx.weak_entity(), Palette::get(cx));
        let space = div().id("below-projects").flex_1().min_h(dp(40.0)).border_t_2();
        let space = space
            .border_color(gpui::transparent_black())
            .drag_over::<MovedProject>(move |style, _, _, _| style.border_color(palette.text))
            .drag_over::<MovedGroup>(move |style, _, _, _| style.border_color(palette.text))
            .on_drop(cx.listener(|shell, moved: &MovedProject, _, cx| {
                shell.store.update(cx, |store, cx| store.stand(&moved.id, None, cx));
            }))
            .on_drop(cx.listener(|shell, moved: &MovedGroup, _, cx| {
                shell.store.update(cx, |store, cx| store.move_group_down(&moved.0, cx));
            }));
        space.context_menu(move |menu, _, _| {
            menu.item(Self::does(&shell, t!("New group\u{2026}"), |shell, window, cx| {
                shell.ask_name(Naming::NewGroup(None), window, cx);
            }))
            .item(Self::does(&shell, t!("Add project\u{2026}"), |shell, window, cx| {
                shell.add_project(None, window, cx)
            }))
        })
    }

    /// A project with everything below it. Another project can be dropped anywhere on it.
    fn project_block(&self, project: &Project, rows: Vec<AnyElement>, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let (id, group, over) = (project.id.clone(), project.group.clone(), project.id.clone());
        let order: Vec<_> =
            self.store.read(cx).shelves().iter().flat_map(|shelf| &shelf.projects).map(|p| p.id.clone()).collect();
        let place = move |id: &ProjectId| order.iter().position(|own| own == id);
        let block = div().id(SharedString::from(format!("block-{id}")));
        let block = match project.group.clone() {
            Some(group) => block.drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(palette.selected)).on_drop(
                cx.listener(move |shell, files: &ExternalPaths, _, cx| {
                    shell.add_folders(files.paths().to_vec(), Some(group.clone()), cx);
                }),
            ),
            None => {
                let onto = Place::Project(id.clone());
                block.drag_over::<MovedGroup>(move |style, _, _, _| style.bg(palette.selected)).on_drop(cx.listener(
                    move |shell, moved: &MovedGroup, _, cx| {
                        shell.store.update(cx, |store, cx| store.move_group(&moved.0, &onto, cx));
                    },
                ))
            }
        };
        block
            .border_y_2()
            .border_color(gpui::transparent_black())
            .drag_over::<MovedProject>(move |style, moved, _, _| {
                // Shows on which side of this one it will be.
                let is_below = moved.group == group && place(&moved.id) < place(&over);
                let style = style.border_color(palette.text);
                if moved.id == over {
                    style.border_color(gpui::transparent_black())
                } else if is_below {
                    style.border_t_0().pt(dp(2.0))
                } else {
                    style.border_b_0().pb(dp(2.0))
                }
            })
            .on_drop(cx.listener(move |shell, moved: &MovedProject, _, cx| {
                shell.store.update(cx, |store, cx| store.move_project(&moved.id, &id, cx));
            }))
            .children(rows)
    }

    /// The name projects stand under. A click hides them.
    fn group_row(&self, name: &str, shelf: &Shelf<'_>, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let own = |workspace: &&Workspace| shelf.projects.iter().any(|project| project.id == workspace.project);
        let hidden = (!shelf.is_open)
            .then(|| {
                let own = store.state.workspaces.iter().filter(own);
                roll_up(own.flat_map(|w| store.agents_in(&w.id)).map(state_of))
            })
            .flatten();
        let key = name.to_owned();
        let (shell, own, into, place) =
            (cx.weak_entity(), name.to_owned(), name.to_owned(), Place::Group(name.to_owned()));
        let (onto, files_into) = (place.clone(), name.to_owned());
        // Between two groups there is nothing else a project could be dropped on.
        let above = div()
            .id(SharedString::from(format!("above-{name}")))
            .h(ABOVE_GROUP)
            .border_t_2()
            .border_color(gpui::transparent_black())
            .drag_over::<MovedProject>(move |style, _, _, _| style.border_color(palette.text))
            .on_drop(cx.listener(move |shell, moved: &MovedProject, _, cx| {
                shell.store.update(cx, |store, cx| store.stand(&moved.id, Some(&place), cx));
            }));
        let head = div()
            .id(SharedString::from(format!("into-{name}")))
            .drag_over::<MovedProject>(move |style, _, _, _| style.bg(palette.selected))
            .on_drop(cx.listener(move |shell, moved: &MovedProject, _, cx| {
                shell.store.update(cx, |store, cx| store.move_into(&moved.id, Some(&into), cx));
            }))
            .rounded(theme::ROUND)
            .hover(|style| style.bg(palette.hover))
            .flex()
            .items_center()
            .gap(dp(6.0))
            .mx(MARGIN)
            .pl(dp(2.0))
            .pr(MARGIN)
            .pt(dp(4.0))
            .pb(dp(2.0))
            .text_size(theme::SMALL)
            .child(arrow(shelf.is_open, dp(13.0), palette.dim))
            .child(div().min_w_0().truncate().font_weight(gpui::FontWeight::MEDIUM).child(name.to_owned()))
            .child(div().flex_1())
            .children(hidden.map(|state| palette.mark(state)))
            .child(div().text_color(palette.dim).child(shelf.projects.len().to_string()));
        div()
            .id(SharedString::from(format!("group-{name}")))
            .on_drag(MovedGroup(name.to_owned()), |moved, _, _, cx| cx.new(|_| Ghost(moved.0.clone().into())))
            .drag_over::<MovedGroup>(move |style, _, _, _| style.bg(palette.selected))
            .on_drop(cx.listener(move |shell, moved: &MovedGroup, _, cx| {
                shell.store.update(cx, |store, cx| store.move_group(&moved.0, &onto, cx));
            }))
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.bg(palette.selected))
            .on_drop(cx.listener(move |shell, files: &ExternalPaths, _, cx| {
                shell.add_folders(files.paths().to_vec(), Some(files_into.clone()), cx);
            }))
            .cursor_pointer()
            .on_click(cx.listener(move |shell, _, _, cx| {
                shell.store.update(cx, |store, cx| {
                    if !store.ui.collapsed_groups.remove(&key) {
                        store.ui.collapsed_groups.insert(key.clone());
                    }
                    store.save(cx);
                });
            }))
            .child(above)
            .child(head)
            .context_menu(move |menu, _, _| {
                let (add, rename, remove) = (own.clone(), own.clone(), own.clone());
                menu.item(Self::does(&shell, t!("Add project\u{2026}"), move |shell, window, cx| {
                    shell.add_project(Some(add.clone()), window, cx);
                }))
                .separator()
                .item(Self::does(&shell, t!("Rename group\u{2026}"), move |shell, window, cx| {
                    shell.ask_name(Naming::RenamedGroup(rename.clone()), window, cx);
                }))
                .item(Self::does(&shell, t!("Remove group"), move |shell, _, cx| {
                    shell.remove_group(remove.clone(), cx)
                }))
                .separator()
                .item(Self::does(&shell, t!("New group\u{2026}"), |shell, window, cx| {
                    shell.ask_name(Naming::NewGroup(None), window, cx);
                }))
            })
    }

    /// Its projects stay, in no group.
    fn remove_group(&self, name: String, cx: &mut Context<Self>) {
        let request = Request::RenameGroup { from: name.clone(), to: None };
        self.store.update(cx, |store, cx| {
            store.ask_then(request, cx, move |store, _, cx| store.group_renamed(&name, None, cx));
        });
    }

    /// Who owns the repository, or that it is a plain folder.
    fn face(&self, project: &Project, palette: Palette) -> AnyElement {
        const SIDE: Rems = dp(16.0);
        if project.kind == ProjectKind::Folder {
            return div().flex_none().child(icon(FOLDER, SIDE, palette.text)).into_any_element();
        }
        let owner = project.forge.as_ref().and_then(owner_of);
        if let Some(face) = owner.and_then(|owner| self.faces.get(&owner)?.clone()) {
            return img(face).size(SIDE).flex_none().rounded(dp(3.0)).into_any_element();
        }
        let name = project.forge.as_ref().map_or(&project.name, |forge| &forge.owner);
        let letter = name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string());
        let tile = div().size(SIDE).flex_none().flex().items_center().justify_center().rounded(dp(3.0));
        let tile = tile.bg(palette.selected).text_color(palette.text).text_size(theme::SMALL);
        tile.child(letter.unwrap_or_default()).into_any_element()
    }

    pub(crate) fn session_menu(shell: &WeakEntity<Self>, session: &SessionId, menu: PopupMenu) -> PopupMenu {
        let (rename, next, close) = (session.clone(), session.clone(), session.clone());
        menu.item(Self::does(shell, t!("Rename\u{2026}"), move |shell, window, cx| {
            shell.ask_name(Naming::Terminal(rename.clone()), window, cx);
        }))
        .item(Self::does(shell, t!("Continue with another agent\u{2026}"), move |shell, window, cx| {
            shell.ask_handover(Some(next.clone()), window, cx);
        }))
        .item(Self::does(shell, t!("Close"), move |shell, window, cx| shell.close_session(close.clone(), window, cx)))
    }

    /// An entry of a menu. The menu gives the keyboard back when it closes, so what it opens has to come after that.
    pub(crate) fn does(
        shell: &WeakEntity<Self>,
        label: &'static str,
        does: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> PopupMenuItem {
        let (shell, does) = (shell.clone(), Rc::new(does));
        PopupMenuItem::new(label).on_click(move |_, window, cx| {
            let does = does.clone();
            // The window may be gone.
            let _ = shell.update(cx, |_, cx| cx.defer_in(window, move |shell, window, cx| does(shell, window, cx)));
        })
    }

    fn project_row(&self, project: &Project, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let is_open = !store.ui.collapsed.contains(&project.id);
        let (id, name): (_, SharedString) = (project.id.clone(), project.name.clone().into());
        let (shell, menu_id, is_git) = (cx.weak_entity(), id.clone(), project.kind == ProjectKind::Git);
        let (is_grouped, has_groups) = (project.group.is_some(), !store.groups().is_empty());
        let moved = MovedProject { id: id.clone(), group: project.group.clone(), name: name.clone() };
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
            tool(format!("new-{id}"), PLUS, t!("New worktree"), palette)
                .size(dp(20.0))
                .invisible()
                .group_hover(group.clone(), gpui::Styled::visible)
                .on_click(cx.listener(move |shell, _, window, cx| {
                    cx.stop_propagation();
                    shell.new_worktree(Some(id.clone()), window, cx);
                }))
        };
        div()
            .id(SharedString::from(format!("row-{id}")))
            .group(group)
            .flex()
            .items_center()
            .gap(dp(6.0))
            .mx(MARGIN)
            .pl(dp(2.0))
            .pr(MARGIN)
            .pt(dp(10.0))
            .pb(dp(3.0))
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
            .child(arrow(is_open, dp(13.0), palette.dim))
            .child(self.face(project, palette))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(theme::TITLE)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(name),
            )
            .children(hidden.map(|state| palette.mark(state)))
            .when(is_git, |row| row.child(new))
            .on_drag(moved, |moved, _, _, cx| cx.new(|_| Ghost(moved.name.clone())))
            .context_menu(move |menu, _, _| {
                let id = || menu_id.clone();
                let (worktree, new, other, none, again, gone) = (id(), id(), id(), id(), id(), id());
                let menu = menu.when(is_git, |menu| {
                    let new = Self::does(&shell, t!("New worktree\u{2026}"), move |shell, window, cx| {
                        shell.new_worktree(Some(worktree.clone()), window, cx);
                    });
                    menu.item(new)
                });
                let menu = menu.item(Self::does(&shell, t!("Refresh"), move |shell, _, cx| {
                    shell.ask(Request::RefreshProject { project: again.clone() }, cx);
                }));
                let menu = menu.separator();
                let menu = menu.item(Self::does(&shell, t!("New group\u{2026}"), move |shell, window, cx| {
                    shell.ask_name(Naming::NewGroup(Some(new.clone())), window, cx);
                }));
                let menu = menu.when(has_groups, |menu| {
                    menu.item(Self::does(&shell, t!("Move to group\u{2026}"), move |shell, window, cx| {
                        shell.ask_name(Naming::Group(other.clone()), window, cx);
                    }))
                });
                let menu = menu.when(is_grouped, |menu| {
                    menu.item(Self::does(&shell, t!("Take out of group"), move |shell, _, cx| {
                        shell.store.update(cx, |store, cx| store.move_into(&none, None, cx));
                    }))
                });
                menu.separator().item(Self::does(&shell, t!("Remove project\u{2026}"), move |shell, window, cx| {
                    shell.ask_forget(gone.clone(), window, cx);
                }))
            })
    }

    fn workspace_row(&self, workspace: &Workspace, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let is_selected = store.ui.selected.as_ref() == Some(&workspace.id);
        let (id, branch_name) = (workspace.id.clone(), workspace.branch.clone());
        let (select, own, shell) = (id.clone(), workspace.clone(), cx.weak_entity());
        let is_git = store.state.projects.iter().any(|p| p.id == workspace.project && p.kind == ProjectKind::Git);
        let path = workspace.path.as_path().display();
        let outcomes = self.outcomes.read(cx);
        let digest = outcomes.digest(&id).filter(|_| workspace.present);
        let pull = match outcomes.pull(&id).filter(|_| workspace.present) {
            Some(PullAnswer::Found(pull)) => Some(pull),
            _ => None,
        };
        let mut about = vec![workspace.name.clone()];
        about.extend(branch_name.as_ref().map(|branch| t!("Branch {branch}", branch = branch)));
        about.push(path.to_string());
        about.extend(describe(digest, pull));
        let findings = store.state.conflicts.iter().find(|findings| findings.project == workspace.project);
        let name = |id: &WorkspaceId| {
            let other = store.state.workspaces.iter().find(|other| other.id == *id);
            other.map_or_else(|| id.to_string(), |other| other.name.clone())
        };
        let conflict = findings.filter(|_| workspace.present).and_then(|findings| conflicts(findings, &id, name));
        let conflict = conflict.map(|(short, in_words)| {
            about.extend(in_words);
            (short, Tone::Danger)
        });
        // Nothing to see there would mean that it goes together with all the others.
        let blind = findings.filter(|_| workspace.present).and_then(|findings| findings.blind_to(&id));
        about.extend(blind.map(|why| t!("Not compared with the other worktrees: {why}", why = why)));
        let conflict = conflict.or_else(|| blind.map(|_| (t!("not compared").to_owned(), Tone::Plain)));
        let card = store.state.checks.iter().find(|card| card.workspace == id && workspace.present);
        about.extend(card.into_iter().flat_map(in_words));
        let cost = store.state.costs.iter().find(|cost| cost.workspace == id);
        about.extend(cost.map(|cost| t!("Agents have used {bill} here", bill = cost.bill.label())));
        let about: SharedString = about.join("\n").into();
        let outcome = Self::outcome_line(digest, pull, conflict, card.and_then(part), palette);
        let branch = branch_name.or_else(|| workspace.head.as_ref().map(|head| head.chars().take(7).collect()));
        let branch = branch.filter(|branch| *branch != workspace.name);
        let text = if workspace.present { palette.text } else { palette.faint };
        div()
            .id(SharedString::from(format!("workspace-{id}")))
            .relative()
            .flex()
            .flex_col()
            .justify_center()
            .h(dp(if outcome.is_some() { 40.0 } else { 26.0 }))
            .mx(MARGIN)
            .pl(dp(21.0))
            .pr(MARGIN)
            .rounded(theme::ROUND)
            .cursor_pointer()
            .map(|row| if is_selected { row.bg(palette.selected) } else { row.hover(|style| style.bg(palette.hover)) })
            .on_click(cx.listener(move |shell, _, window, cx| {
                shell.store.update(cx, |store, cx| store.select(&select, cx));
                shell.is_sidebar_over = false;
                shell.focus_tab(window, cx);
            }))
            .tooltip(move |window, cx| Tooltip::new(about.clone()).build(window, cx))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(dp(8.0))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            // Names that begin alike differ at the end.
                            .text_ellipsis_middle()
                            .text_color(text)
                            .child(workspace.name.clone()),
                    )
                    .child(
                        gives_way(div())
                            .flex_1()
                            .truncate()
                            .text_ellipsis_middle()
                            .text_size(theme::SMALL)
                            .text_color(palette.dim)
                            .children(if workspace.present {
                                branch
                            } else {
                                Some(t!("folder is missing").to_owned())
                            }),
                    ),
            )
            .children(outcome)
            .context_menu(move |context, _, _| Self::workspace_menu(&shell, &own, is_git, context))
    }

    /// None when the worktree is as it was made.
    fn outcome_line(
        digest: Option<&Digest>,
        pull: Option<&PullRequest>,
        conflict: Option<(String, Tone)>,
        check: Option<(&'static str, Tone)>,
        palette: Palette,
    ) -> Option<Div> {
        let mut parts: Vec<_> = digest.map(parts).unwrap_or_default();
        parts.extend(conflict);
        parts.extend(check.map(|(check, tone)| (check.to_owned(), tone)));
        let link = pull.map(|pull| {
            let ((text, tone), url) = (pull_part(pull), pull.url.clone());
            let link = div().id("pull-request").flex_none().text_color(tone_of(tone, &palette)).child(text);
            link.hover(|style| style.underline()).on_click(move |_, _, cx| {
                cx.stop_propagation();
                open_pull(&url, cx);
            })
        });
        let is_empty = parts.is_empty() && link.is_none();
        let parts = parts.into_iter().map(|(text, tone)| {
            let is_state = tone == Tone::Danger || tone == Tone::Plain && !text.starts_with(['\u{2191}', '\u{2193}']);
            let part = div().text_color(tone_of(tone, &palette)).child(text);
            if is_state { part.min_w_0().truncate() } else { part.flex_none() }
        });
        let line = div().flex().gap(dp(7.0)).overflow_hidden().text_size(theme::SMALL).children(parts).children(link);
        (!is_empty).then_some(line)
    }

    fn workspace_menu(shell: &WeakEntity<Self>, workspace: &Workspace, is_git: bool, menu: PopupMenu) -> PopupMenu {
        /// Something that is done with a worktree, after going there.
        fn there(
            shell: &WeakEntity<Shell>,
            label: &'static str,
            id: &WorkspaceId,
            does: fn(&mut Shell, &mut Window, &mut Context<Shell>),
        ) -> PopupMenuItem {
            let id = id.clone();
            Shell::does(shell, label, move |shell, window, cx| {
                shell.store.update(cx, |store, cx| store.select(&id, cx));
                shell.is_sidebar_over = false;
                does(shell, window, cx);
            })
        }
        let id = &workspace.id;
        let menu = menu.when(workspace.present, |menu| {
            menu.item(there(shell, t!("Start agent\u{2026}"), id, |shell, window, cx| {
                shell.ask_agent(Vec::new(), window, cx);
            }))
            .item(there(shell, t!("New terminal"), id, |shell, window, cx| shell.new_terminal(None, window, cx)))
            .when(is_git, |menu| {
                menu.item(there(shell, t!("Review the whole branch"), id, Self::review_branch))
                    .item(there(shell, t!("Check"), id, Self::check_selected))
                    .item(there(shell, t!("Go back to earlier files\u{2026}"), id, Self::show_turns))
            })
            .separator()
        });
        let copy = |label, text: String| {
            Self::does(shell, label, move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
        };
        let folder = workspace.path.as_path().to_path_buf();
        let label = if cfg!(target_os = "macos") { t!("Reveal in Finder") } else { t!("Show in the file manager") };
        let menu = menu.when(workspace.present, |menu| {
            menu.item(Self::does(shell, label, move |_, _, cx| cx.reveal_path(&folder)))
        });
        let menu = menu.item(copy(t!("Copy path"), workspace.path.as_path().display().to_string()));
        let menu = match &workspace.branch {
            Some(branch) => menu.item(copy(t!("Copy name of the branch"), branch.clone())),
            None => menu,
        };
        let removed = id.clone();
        menu.when(is_git && !workspace.is_main, |menu| {
            menu.separator().item(Self::does(shell, t!("Remove worktree\u{2026}"), move |shell, window, cx| {
                shell.ask_removal(removed.clone(), window, cx);
            }))
        })
    }

    fn agent_row(&self, agent: &Agent, cx: &Context<Self>) -> impl IntoElement + use<> {
        /// Where the name begins, after two marks.
        const NAME: f32 = 67.0;
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let state = state_of(agent);
        let changes: Vec<_> = store.history(&agent.id).collect();
        let crew = agent.crew.alive();
        let is_wide = self.sidebar_width(cx) >= theme::pixels(WIDE, cx);
        let has_room = self.sidebar_width(cx) >= theme::pixels(ROOMY, cx);
        let given = store.given_name(agent.session.as_ref());
        // What nobody has looked at yet stands out like a letter that was not opened.
        let is_news = agent.status.is_unseen();
        let label = given.or_else(|| agent.task.clone()).unwrap_or_else(|| agent.kind.label().to_owned());
        let (shell, session) = (cx.weak_entity(), agent.session.clone());
        let id = agent.id.clone();
        let since = match ago(agent.status.since, now()) {
            new if new == t!("now") => t!("since just now").to_owned(),
            time => t!("for {time}", time = time),
        };
        let (kind, folder) = (agent.kind.label(), agent.cwd.display());
        let line = t!("The line below: the last half hour. Grey is work, orange is waiting for you.");
        let comeback = store.state.comebacks.iter().find(|comeback| comeback.agent == agent.id);
        let goes_on = comeback.map(|comeback| match &comeback.trouble {
            Some(why) => (t!("should go on").to_owned(), t!("The usage limit is over, but {why}.", why = why) + "\n"),
            None => {
                let left = left(comeback.at, now());
                (
                    t!("resumes in {left}", left = left),
                    t!("A usage limit was reached. It goes on by itself in {left}.", left = left) + "\n",
                )
            }
        });
        let (goes_on, reason) = goes_on.unzip();
        let reason = reason.unwrap_or_default();
        let about = format!("{label}\n{kind} \u{b7} {} {since}\n{reason}{folder}\n{line}", doing(agent));
        let waits_for = match agent.status.activity {
            Activity::NeedsYou(Need::Permission) => Some(t!("permission")),
            Activity::NeedsYou(Need::Question) => Some(t!("question")),
            _ => None,
        };
        div()
            .id(SharedString::from(format!("agent-{id}")))
            .flex()
            .items_center()
            .gap(dp(7.0))
            .h(dp(24.0))
            .mx(MARGIN)
            .pl(dp(NAME - 36.0))
            .pr(MARGIN)
            .rounded(theme::ROUND)
            .relative()
            .text_size(theme::BODY)
            .cursor_pointer()
            .map(|row| match waits_for {
                Some(_) => row.bg(palette.waiting).hover(|style| style.bg(palette.waiting_hover)),
                None => row.hover(|style| style.bg(palette.hover)),
            })
            .tooltip(move |window, cx| Tooltip::new(about.clone()).build(window, cx))
            .on_click(cx.listener(move |shell, _, window, cx| shell.show_agent(&id, window, cx)))
            .child(palette.mark(state))
            .child(icon(icon_of(agent.kind), dp(13.0), palette.text))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_ellipsis_middle()
                    .when(is_news, |label| label.font_weight(gpui::FontWeight::BOLD))
                    .child(label),
            )
            // In a narrow sidebar the name needs the room more. The ground already says that it waits.
            .when(crew > 0 && (has_room || waits_for.is_none()), |row| {
                let sign = div().flex().flex_none().items_center().gap(dp(2.0)).text_size(theme::SMALL);
                let sign = sign.text_color(palette.dim).child(icon(CREW, dp(11.0), palette.dim));
                row.child(sign.child(crew.to_string()))
            })
            .children(
                waits_for
                    .filter(|_| has_room)
                    .map(|what| div().flex_none().text_size(theme::SMALL).text_color(palette.signal).child(what)),
            )
            .children(
                goes_on
                    .filter(|_| has_room)
                    .map(|when| div().flex_none().text_size(theme::SMALL).text_color(palette.dim).child(when)),
            )
            .when(is_wide || waits_for.is_none(), |row| {
                row.child(
                    div()
                        .min_w(dp(24.0))
                        .flex_none()
                        .whitespace_nowrap()
                        .text_right()
                        .text_size(theme::SMALL)
                        .text_color(if state == NodeState::NeedsYou { palette.signal } else { palette.dim })
                        .child(ago(agent.status.since, now())),
                )
            })
            .child(div().absolute().left(dp(NAME)).right(MARGIN).bottom(px(1.0)).child(strip(changes, palette)))
            .context_menu(move |menu, _, _| match &session {
                Some(session) => Self::session_menu(&shell, session, menu),
                None => menu,
            })
    }

    fn archives_row(&self, count: usize, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        div()
            .id("archives")
            .mx(MARGIN)
            .px(MARGIN)
            .pt(dp(14.0))
            .pb(dp(4.0))
            .text_size(theme::SMALL)
            .text_color(palette.dim)
            .cursor_pointer()
            .hover(|style| style.text_color(palette.text))
            .on_click(cx.listener(|shell, _, window, cx| shell.show_archives(window, cx)))
            .child(t!("Archived ({count})", count = count))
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
