//! Tabs, and how they share the window.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Bounds, ClickEvent, Context, CursorStyle, DispatchPhase, Div, DragMoveEvent,
    InteractiveElement, IntoElement, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels,
    Point, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, px, relative,
};
use gpui_component::menu::ContextMenuExt;
use gpui_component::tooltip::Tooltip;
use kw_app::api::{FailureKind, Request};
use kw_core::graph::NodeState;
use kw_core::id::{SessionId, WorkspaceId};
use kw_core::layout::{Axis, Border, Content, Edge, Group, GroupId, Layout, Node, Part, Tab, TabId};
use kw_core::session::Session;
use kw_core::story::Member;

use crate::assets::{BELL, CLOSE, PLUS, SPLIT_DOWN, SPLIT_RIGHT, icon, icon_of};
use crate::editor;
use crate::file_icons::file_icon;
use crate::pane::Link;
use crate::review::name_of;
use crate::shell::{Shell, Zoom};
use crate::store::state_of;
use crate::theme::{self, Palette, dp};
use crate::tool::tool;
use crate::tour::Stop;

/// A border that the mouse holds. The window shows where it is, and the layout gets that when it is over.
///
/// It is no drag of gpui: that would begin with the next move when nobody has told that the mouse let go.
pub(crate) struct HeldBorder {
    pub(crate) workspace: WorkspaceId,
    border: Border,
    /// How far from the border it was pressed.
    grip: Pixels,
    /// The place where it was pressed, and the room of the split at that time.
    pressed: (Pixels, (Pixels, Pixels)),
    /// In thousandths of the split. None while it is where it was.
    to: Option<i32>,
}

/// A split as the window has drawn it.
struct DrawnSplit {
    workspace: Option<WorkspaceId>,
    path: Vec<usize>,
    is_row: bool,
    /// Where each part ends, as a part of the whole.
    ends: Vec<f32>,
    bounds: Cell<Bounds<Pixels>>,
}

impl DrawnSplit {
    fn along(&self, place: Point<Pixels>) -> Pixels {
        if self.is_row { place.x } else { place.y }
    }

    /// Where it begins, and how long it is.
    fn room(&self) -> (Pixels, Pixels) {
        let bounds = self.bounds.get();
        (self.along(bounds.origin), if self.is_row { bounds.size.width } else { bounds.size.height })
    }
}

/// Other parts of the window beside one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Beside {
    Nothing,
    Shown,
    /// So many, while this one has all the room.
    Hidden(usize),
}

/// A tab while it is dragged.
struct MovedTab {
    tab: TabId,
    label: SharedString,
}

/// What the mouse carries while something is dragged.
pub(crate) struct Ghost(pub SharedString);

impl gpui::Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let ghost = div().px(dp(10.0)).py(dp(5.0)).bg(palette.selected).text_color(palette.text);
        ghost.text_size(theme::BODY).border_1().rounded(theme::ROUND).border_color(palette.line).child(self.0.clone())
    }
}

/// Where a tab goes that is dropped here: beside what is there, or, in the middle, to its tabs.
pub fn edge_at(bounds: Bounds<Pixels>, position: Point<Pixels>) -> Option<Edge> {
    /// This much of the width and height belongs to each edge.
    const PART: f32 = 0.3;
    let inside = position - bounds.origin;
    let (x, y) = (inside.x / bounds.size.width, inside.y / bounds.size.height);
    let edges = [(Edge::Left, x), (Edge::Right, 1.0 - x), (Edge::Up, y), (Edge::Down, 1.0 - y)];
    let (edge, distance) = edges.into_iter().min_by(|(_, a), (_, b)| a.total_cmp(b))?;
    (distance < PART).then_some(edge)
}

/// What a terminal is called: by the user, by its program, or by what it runs.
pub fn title(session: &Session) -> String {
    let own = session.name.as_deref().or(Some(session.title.trim())).filter(|name| !name.is_empty());
    fallback_title(session, own.map(str::to_owned))
}

/// The tab of an agent that has ended, without the mark the agent put in its title.
pub fn title_without_marks(session: &Session) -> String {
    let plain = kw_core::agent::plain_title(&session.title);
    let own = session.name.as_deref().filter(|name| !name.is_empty()).map(str::to_owned);
    fallback_title(session, own.or_else(|| (!plain.is_empty()).then_some(plain)))
}

fn fallback_title(session: &Session, own: Option<String>) -> String {
    let program = session.command.first().and_then(|program| program.rsplit('/').next());
    let folder = session.cwd.file_name().map(|name| name.to_string_lossy().into_owned());
    own.or_else(|| program.map(str::to_owned)).or(folder).unwrap_or_else(|| t!("shell").to_owned())
}

impl Shell {
    /// Everything right of the sidebar.
    pub(crate) fn content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.store.read(cx).selected().is_none() {
            return self.welcome(cx);
        }
        let layout = self.shown_layout(cx).unwrap_or_default();
        let is_empty = layout.tabs().next().is_none();
        if is_empty {
            return self.no_tabs(cx);
        }
        let count = layout.groups().len();
        match layout.focused().filter(|_| self.is_zoomed) {
            Some(group) => self.group(group, true, Beside::Hidden(count - 1), window, cx),
            None => {
                let beside = if count > 1 { Beside::Shown } else { Beside::Nothing };
                self.node(&layout.root, &[], layout.focus, beside, window, cx)
            }
        }
    }

    fn message(&self, title: &'static str, lines: Vec<AnyElement>, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let text = div().flex().flex_col().gap(dp(10.0)).w(dp(420.0));
        let text = text
            .child(
                div()
                    .text_size(theme::TITLE)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(palette.text)
                    .child(title),
            )
            .text_color(palette.dim)
            .children(lines);
        div().size_full().flex().items_center().justify_center().child(text).into_any_element()
    }

    fn welcome(&self, cx: &Context<Self>) -> AnyElement {
        if !self.store.read(cx).is_ready() {
            return div().into_any_element();
        }
        let add = self.button("welcome-add", t!("Add project\u{2026}"), true, cx);
        let add = add.on_click(cx.listener(|shell, _, window, cx| shell.add_project(None, window, cx)));
        let line = t!(
            "Choose a folder in a git repository. Agents you start in its terminals show up here, in whatever folder below it."
        );
        self.message(
            t!("No projects yet"),
            vec![line.into_any_element(), div().flex().child(add).into_any_element()],
            cx,
        )
    }

    /// The layout of the selected workspace, with the border that is held where the mouse has it.
    pub fn shown_layout(&self, cx: &App) -> Option<Layout> {
        let store = self.store.read(cx);
        let mut layout = store.layout().cloned()?;
        let held = self.held_border.as_ref().filter(|held| store.ui.selected.as_ref() == Some(&held.workspace));
        if let Some((held, to)) = held.and_then(|held| Some((held, held.to?))) {
            layout.drag(&held.border, to);
        }
        Some(layout)
    }

    fn no_tabs(&self, cx: &Context<Self>) -> AnyElement {
        let terminal = self.button("empty-terminal", t!("New terminal"), false, cx);
        let terminal = terminal.on_click(cx.listener(|shell, _, window, cx| shell.new_terminal(None, window, cx)));
        let agent = self.button("empty-agent", t!("Start agent\u{2026}"), true, cx);
        let agent = agent.on_click(cx.listener(|shell, _, window, cx| shell.ask_agent(Vec::new(), window, cx)));
        let buttons = div().flex().gap(dp(8.0)).child(agent).child(terminal).into_any_element();
        self.message(t!("Nothing runs here"), vec![buttons], cx)
    }

    fn node(
        &mut self,
        node: &Node,
        path: &[usize],
        focus: GroupId,
        beside: Beside,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let (axis, parts) = match node {
            Node::Group(group) => return self.group(group, group.id == focus, beside, window, cx),
            Node::Split { axis, parts } => (*axis, parts),
        };
        let is_row = axis == Axis::Row;
        #[expect(clippy::cast_precision_loss, reason = "shares are at most a few thousand")]
        let shares: Vec<_> = parts.iter().map(|part| part.share as f32).collect();
        let whole = shares.iter().sum::<f32>().max(1.0);
        let split = Rc::new(DrawnSplit {
            workspace: self.store.read(cx).ui.selected.clone(),
            path: path.to_vec(),
            is_row,
            ends: (0..parts.len()).map(|at| shares[..=at].iter().sum::<f32>() / whole).collect(),
            bounds: Cell::default(),
        });
        let mut children = Vec::new();
        for (at, part) in parts.iter().enumerate() {
            let inner = [path, &[at]].concat();
            let content = self.node(&part.node, &inner, focus, beside, window, cx);
            let share = relative(shares[at] / whole);
            children.push(
                div()
                    .relative()
                    .flex_none()
                    .map(|part| if is_row { part.w(share).h_full() } else { part.h(share).w_full() })
                    .when(at + 1 < parts.len(), |part| {
                        let part = part.border_color(palette.line);
                        if is_row { part.border_r_1() } else { part.border_b_1() }
                    })
                    .child(content),
            );
        }
        // Above all parts, or what is in the next one would be held as well.
        let borders: Vec<_> = (0..parts.len() - 1).map(|at| self.border(&split, parts, at, cx)).collect();
        let watch = canvas(|_, _, _| (), Self::watch_border(split, cx)).absolute().size_full();
        let whole = div().relative().flex().size_full();
        let whole = if is_row { whole } else { whole.flex_col() };
        whole.children(children).children(borders).child(watch).into_any_element()
    }

    /// What the mouse can take hold of between part `at` and the next one.
    fn border(&self, split: &Rc<DrawnSplit>, parts: &[Part], at: usize, cx: &Context<Self>) -> AnyElement {
        let (own, end) = (split.clone(), split.ends[at]);
        let border = Border::new(&split.path, parts, at).zip(split.workspace.clone());
        let pressed = cx.listener(move |shell, event: &MouseDownEvent, _, cx| {
            let (place, room) = (own.along(event.position), own.room());
            let grip = place - room.0 - room.1 * end;
            let Some((border, workspace)) = border.clone() else { return };
            shell.held_border = Some(HeldBorder { workspace, border, grip, pressed: (place, room), to: None });
            shell.keep_terminal_sizes(true, cx);
            // The window may still show one that is gone.
            shell.check_held_border(cx);
        });
        let handle = div().id(SharedString::from(format!("border-{:?}-{at}", split.path))).absolute();
        let handle = if split.is_row {
            handle.top_0().left(relative(end)).ml(dp(-3.0)).w(dp(6.0)).h_full().cursor_col_resize()
        } else {
            handle.left_0().top(relative(end)).mt(dp(-3.0)).h(dp(6.0)).w_full().cursor_row_resize()
        };
        // Or a scrollbar below it would be taken as well.
        handle.occlude().on_mouse_down(MouseButton::Left, pressed).into_any_element()
    }

    /// Follows the mouse wherever it is in the window while it holds a border of this split.
    fn watch_border(
        split: Rc<DrawnSplit>,
        cx: &Context<Self>,
    ) -> impl FnOnce(Bounds<Pixels>, (), &mut Window, &mut App) + 'static {
        let shell = cx.entity();
        move |bounds, (), window, cx| {
            split.bounds.set(bounds);
            if shell.read(cx).holds_border_of(&split) {
                let style = if split.is_row { CursorStyle::ResizeColumn } else { CursorStyle::ResizeRow };
                window.set_window_cursor_style(style);
                // The split may have got another size while the mouse stays where it is.
                let (own, holder, mouse) = (split.clone(), shell.clone(), window.mouse_position());
                cx.defer(move |cx| {
                    holder.update(cx, |shell, cx| {
                        if shell.holds_border_of(&own) {
                            shell.move_border(&own, mouse, cx);
                        }
                    });
                });
            }
            let (own, holder) = (split.clone(), shell.clone());
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                if phase != DispatchPhase::Capture || !holder.read(cx).holds_border_of(&own) {
                    return;
                }
                if event.pressed_button == Some(MouseButton::Left) {
                    holder.update(cx, |shell, cx| shell.move_border(&own, event.position, cx));
                    // It is nothing to what lies below the mouse.
                    cx.stop_propagation();
                } else {
                    // Nobody has told that it let go.
                    holder.update(cx, |shell, cx| shell.let_go_of_border(cx));
                }
            });
            let holder = shell.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                // Nobody has told that it let go before. A border below the mouse is told about this press later.
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                    holder.update(cx, |shell, cx| shell.let_go_of_border(cx));
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                let is_it = phase == DispatchPhase::Capture && event.button == MouseButton::Left;
                if is_it && shell.read(cx).holds_border_of(&split) {
                    shell.update(cx, |shell, cx| {
                        // It may have moved once more before.
                        shell.move_border(&split, event.position, cx);
                        shell.let_go_of_border(cx);
                    });
                }
            });
        }
    }

    fn holds_border_of(&self, split: &DrawnSplit) -> bool {
        self.held_border
            .as_ref()
            .is_some_and(|held| split.workspace.as_ref() == Some(&held.workspace) && held.border.is_in(&split.path))
    }

    fn move_border(&mut self, split: &DrawnSplit, mouse: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(held) = &mut self.held_border else { return };
        let (place, room) = (split.along(mouse), split.room());
        #[expect(clippy::cast_possible_truncation, reason = "a part of a thousand")]
        let to = ((place - held.grip - room.0) / room.1 * 1000.0).round() as i32;
        let to = (held.pressed != (place, room)).then_some(to);
        // The system repeats where the mouse is.
        if held.to != to {
            held.to = to;
            // Again each time, because a terminal may have been connected anew meanwhile.
            self.keep_terminal_sizes(true, cx);
            cx.notify();
        }
    }

    fn keep_terminal_sizes(&self, keeps_size: bool, cx: &mut App) {
        for view in self.panes.values().filter_map(|pane| pane.view.read(cx).view().cloned()).collect::<Vec<_>>() {
            view.update(cx, |view, cx| view.keep_size(keeps_size, cx));
        }
    }

    /// Lets go of the border when another workspace is shown, and forgets it when it is no longer in its place, also when
    /// it is again later.
    pub(crate) fn check_held_border(&mut self, cx: &mut Context<Self>) {
        let Some(held) = &self.held_border else { return };
        let ui = &self.store.read(cx).ui;
        if ui.selected.as_ref() != Some(&held.workspace) {
            self.let_go_of_border(cx);
        } else if !ui.layouts.get(&held.workspace).is_some_and(|layout| layout.has(&held.border)) {
            self.held_border = None;
            self.keep_terminal_sizes(false, cx);
            cx.notify();
        }
    }

    /// Keeps the border where the window shows it.
    pub(crate) fn let_go_of_border(&mut self, cx: &mut Context<Self>) {
        if self.held_border.is_some() {
            self.keep_held_border(cx);
            cx.notify();
        }
    }

    /// Also when the window goes away.
    pub(crate) fn keep_held_border(&mut self, cx: &mut App) {
        let Some(held) = self.held_border.take() else { return };
        self.keep_terminal_sizes(false, cx);
        if let Some(to) = held.to {
            self.store.update(cx, |store, cx| store.move_border(&held.workspace, &held.border, to, cx));
        }
    }

    fn group(
        &mut self,
        group: &Group,
        is_focused: bool,
        beside: Beside,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let id = group.id;
        let tabs: Vec<_> =
            group.tabs.iter().enumerate().map(|(at, tab)| self.tab(group, at, tab, is_focused, cx)).collect();
        let bar = div()
            .id(SharedString::from(format!("tabs-{id:?}")))
            .flex()
            .items_center()
            .pl(dp(2.0))
            .h_full()
            .flex_1()
            .min_w_0()
            .overflow_x_scroll()
            .on_drop(cx.listener(move |shell, moved: &MovedTab, window, cx| {
                let tab = moved.tab;
                shell.store.update(cx, |store, cx| {
                    store.change_layout(|layout| layout.move_to(tab, id, usize::MAX), cx);
                });
                shell.focus_tab(window, cx);
            }))
            .children(tabs);
        let bar = div()
            .flex()
            .flex_none()
            .items_center()
            .h(dp(30.0))
            .bg(palette.panel)
            .child(bar)
            .children(self.zoomed(beside, cx))
            .child(self.tab_buttons(id, cx));
        let visible = group.visible().map(|tab| tab.content.clone());
        let is_terminal = matches!(visible, Some(Content::Terminal(_) | Content::Subagent(_)));
        let content = match visible {
            Some(Content::Terminal(session)) => {
                let pane = self.pane(&session, window, cx);
                let ending = self.ending(&session, &pane.read(cx).link.clone(), cx);
                div().size_full().flex().flex_col().child(div().flex_1().min_h_0().child(pane)).children(ending)
            }
            Some(Content::Agents) => div().size_full().child(self.agents(cx)),
            Some(Content::Merges) => div().size_full().child(self.merges_view(cx)),
            Some(Content::Overlay) => div().size_full().child(self.overlay.clone()),
            Some(Content::Review(scope)) => div().size_full().children(self.review_of(&scope, cx)),
            Some(Content::Subagent(member)) => self.subagent_view(&member, cx),
            Some(Content::File(file)) => {
                let workspace = self.store.read(cx).selected().map(|workspace| workspace.id.clone());
                let view = workspace.map(|workspace| self.file_view(&workspace, &file.0, window, cx));
                div().size_full().children(view)
            }
            None => div(),
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, _, _, cx| {
                    if shell.store.read(cx).layout().is_some_and(|layout| layout.focus != id) {
                        shell.store.update(cx, |store, cx| store.change_layout(|layout| layout.focus(id), cx));
                    }
                }),
            )
            .child(bar)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    // The part without the keyboard steps back a little, into its own color.
                    .when(is_terminal, |part| part.bg(self.terminal_ground()))
                    .relative()
                    .child(
                        div()
                            .size_full()
                            .when(beside == Beside::Shown && !is_focused, |content| content.opacity(0.7))
                            .child(content),
                    )
                    .children(cx.has_active_drag().then(|| self.drop_place(id, cx))),
            )
            .into_any_element()
    }

    /// Tells that there is more than what is shown. A click brings it back.
    fn zoomed(&self, beside: Beside, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let Beside::Hidden(count @ 1..) = beside else { return None };
        let palette = Palette::get(cx);
        let sign = div().id("zoomed").flex().flex_none().items_center().h(dp(22.0)).px(dp(8.0)).cursor_pointer();
        let sign = sign.rounded(theme::ROUND).bg(palette.selected).text_size(theme::SMALL);
        let about = t!("Show all parts of the window again");
        Some(
            sign.hover(|style| style.bg(palette.hover))
                .tooltip(move |window, cx| Tooltip::new(about).action(&Zoom, None).build(window, cx))
                .on_click(cx.listener(|shell, _, _, cx| {
                    shell.is_zoomed = false;
                    cx.notify();
                }))
                .child(t!("Zoomed \u{b7} {count} hidden", count = count)),
        )
    }

    /// Opens something new in this part of the window, or beside it.
    fn tab_buttons(&self, group: GroupId, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let button = |name: &'static str, about: &'static str, edge: Option<Edge>, sign: &'static str| {
            let button = tool(format!("{name}-{group:?}"), sign, about, palette).w(dp(26.0));
            button.on_click(cx.listener(move |shell, _, window, cx| {
                shell.store.update(cx, |store, cx| store.change_layout(|layout| layout.focus(group), cx));
                shell.new_terminal(edge, window, cx);
            }))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .h_full()
            .relative()
            .child(self.spots.mark(Stop::Tabs))
            .child(button("tab", t!("New terminal"), None, PLUS))
            .child(button("right", t!("New terminal on the right"), Some(Edge::Right), SPLIT_RIGHT))
            .child(button("down", t!("New terminal below"), Some(Edge::Down), SPLIT_DOWN))
    }

    /// Lies over the content of a group while something is dragged, and shows where a tab would go.
    fn drop_place(&self, group: GroupId, cx: &Context<Self>) -> impl IntoElement + use<> {
        // Terminals can be dark while the window is light, and the other way round.
        let color = gpui::hsla(0.0, 0.0, 0.55, 0.35);
        let shown = self.drop_at.filter(|(own, _)| *own == group).map(|(_, edge)| {
            let place = div().absolute().bg(color);
            match edge {
                None => place.size_full(),
                Some(Edge::Left) => place.left_0().top_0().h_full().w(relative(0.5)),
                Some(Edge::Right) => place.right_0().top_0().h_full().w(relative(0.5)),
                Some(Edge::Up) => place.left_0().top_0().w_full().h(relative(0.5)),
                Some(Edge::Down) => place.left_0().bottom_0().w_full().h(relative(0.5)),
            }
        });
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .on_drag_move(cx.listener(move |shell, event: &DragMoveEvent<MovedTab>, _, cx| {
                let position = event.event.position;
                let new = if event.bounds.contains(&position) {
                    Some((group, edge_at(event.bounds, position)))
                } else {
                    // Another group may have said already that it is there.
                    shell.drop_at.filter(|(own, _)| *own != group)
                };
                if new != shell.drop_at {
                    shell.drop_at = new;
                    cx.notify();
                }
            }))
            .on_drop(cx.listener(move |shell, moved: &MovedTab, window, cx| {
                let tab = moved.tab;
                let edge = shell.drop_at.take().filter(|(own, _)| *own == group).and_then(|(_, edge)| edge);
                let change = |layout: &mut Layout| match edge {
                    Some(edge) => layout.move_beside(tab, group, edge),
                    None => layout.move_to(tab, group, usize::MAX),
                };
                shell.store.update(cx, |store, cx| store.change_layout(change, cx));
                shell.focus_tab(window, cx);
            }))
            .children(shown)
    }

    fn tab(
        &self,
        group: &Group,
        at: usize,
        &Tab { id, ref content, is_preview }: &Tab,
        is_focused: bool,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let is_shown = at == group.active;
        let mut kind = None;
        let (label, state) = match content {
            Content::Agents => (t!("Agents").to_owned(), None),
            Content::Merges => (t!("Merge order").to_owned(), None),
            Content::Overlay => (t!("All changes").to_owned(), None),
            Content::Review(scope) => (name_of(scope), None),
            Content::Subagent(member) => {
                let view = self.watched.iter().find(|(own, _)| own == member);
                (store.subagent_name(member), view.map(|(_, view)| view.read(cx).state(cx)))
            }
            Content::File(file) => (editor::title(&file.0), None),
            Content::Terminal(session) => {
                let known = store.state.sessions.iter().find(|known| known.id == *session);
                let agent = known.and_then(|known| store.tab_agent(known));
                let label = known.map(|session| store.tab_title(session)).unwrap_or_default();
                kind = agent.map(|agent| agent.kind);
                (label, agent.map(state_of))
            }
        };
        let (is_gone, is_unsaved) = match content {
            Content::File(file) => self.look_of(file, cx),
            _ => (false, false),
        };
        let picture = match content {
            Content::File(file) => Some(file_icon(&file.0, palette.dim)),
            _ => None,
        };
        let has_rung = matches!(content, Content::Terminal(session) if self.rang.contains(session));
        let label: SharedString = label.into();
        let group_id = group.id;
        let shell = cx.weak_entity();
        let renamed = match content {
            Content::Terminal(session) => Some(session.clone()),
            _ => None,
        };
        let close = div()
            .id(SharedString::from(format!("close-{id:?}")))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(dp(17.0))
            .rounded(dp(4.0))
            .hover(|style| style.bg(palette.line))
            .on_click(cx.listener(move |shell, _, window, cx| {
                cx.stop_propagation();
                shell.close_tab(id, window, cx);
            }))
            .child(icon(CLOSE, dp(11.0), palette.dim));
        let name = SharedString::from(format!("tab-{id:?}"));
        let ground = div()
            .flex()
            .flex_1()
            .min_w_0()
            .items_center()
            .gap(dp(7.0))
            .h(dp(24.0))
            .pl(dp(10.0))
            .pr(dp(4.0))
            .rounded(theme::ROUND)
            .text_color(if is_shown { palette.text } else { palette.dim })
            // The one with the keyboard stands out more than those in the other parts of the window.
            .map(|ground| match (is_shown, is_focused) {
                (true, true) => ground.bg(palette.selected).font_weight(gpui::FontWeight::SEMIBOLD),
                (true, false) => ground.bg(palette.hover),
                (false, _) => {
                    ground.group_hover(name.clone(), |style| style.text_color(palette.text).bg(palette.hover))
                }
            })
            .children(state.map(|state| palette.mark(state)))
            .children(kind.map(|kind| icon(icon_of(kind), dp(13.0), palette.text)))
            .children(picture)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .when(is_preview, |label| label.italic())
                    .when(is_gone, |label| label.line_through().text_color(palette.faint))
                    .child(label.clone()),
            )
            .children(has_rung.then(|| icon(BELL, dp(12.0), palette.text)))
            .children(is_unsaved.then(|| div().flex_none().size(dp(7.0)).rounded_full().bg(palette.text)))
            .child(close);
        // Around the ground it can be clicked and dropped on, too, so that nothing goes past it.
        div()
            .id(name.clone())
            .group(name)
            .relative()
            .flex()
            // With little room they get narrower first. The button that closes them stays in sight.
            .flex_shrink(1.0)
            .min_w(dp(98.0))
            .items_center()
            .max_w(dp(262.0))
            .h_full()
            .px(px(1.0))
            .text_size(theme::BODY)
            .cursor_pointer()
            .on_click(cx.listener(move |shell, event: &ClickEvent, window, cx| {
                let is_kept = event.click_count() > 1;
                let show = |layout: &mut Layout| {
                    layout.show(id);
                    if is_kept {
                        layout.pin(id);
                    }
                };
                shell.store.update(cx, |store, cx| store.change_layout(show, cx));
                shell.focus_tab(window, cx);
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |shell, _, window, cx| shell.close_tab(id, window, cx)),
            )
            .on_drag(MovedTab { tab: id, label: label.clone() }, |moved, _, _, cx| {
                cx.new(|_| Ghost(moved.label.clone()))
            })
            .on_drop(cx.listener(move |shell, moved: &MovedTab, window, cx| {
                cx.stop_propagation();
                let tab = moved.tab;
                shell.store.update(cx, |store, cx| {
                    store.change_layout(|layout| layout.move_to(tab, group_id, at), cx);
                });
                shell.focus_tab(window, cx);
            }))
            .child(ground)
            .context_menu(move |menu, _, _| {
                let split = |label, edge| {
                    Self::does(&shell, label, move |shell, window, cx| {
                        shell.store.update(cx, |store, cx| store.change_layout(|layout| layout.focus(group_id), cx));
                        shell.new_terminal(Some(edge), window, cx);
                    })
                };
                let menu = match &renamed {
                    Some(session) => Self::session_menu(&shell, session, menu).separator(),
                    None => menu,
                };
                menu.item(split(t!("Split right"), Edge::Right)).item(split(t!("Split down"), Edge::Down))
            })
    }

    /// Below a terminal whose program has ended.
    fn ending(&self, session: &SessionId, link: &Link, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let palette = Palette::get(cx);
        let is_cut_off = self.store.read(cx).state.sessions.iter().any(|s| s.id == *session && s.is_cut_off());
        let (text, can_restart) = match link {
            Link::Ended(_) if is_cut_off => (t!("Cut off when the daemon ended").to_owned(), true),
            Link::Ended(Some(code)) => (t!("Ended with code {code}", code = code), true),
            Link::Ended(None) => (t!("Ended by a signal").to_owned(), true),
            Link::Broken(why) => (why.clone(), false),
            Link::Connecting | Link::Live => return None,
        };
        let (again, gone) = (session.clone(), session.clone());
        let restart = self.button("restart", t!("Restart"), true, cx).on_click(cx.listener(move |shell, _, _, cx| {
            shell.ask(Request::RestartSession { session: again.clone(), size: None }, cx);
        }));
        let forget = self.button("forget", t!("Close"), false, cx).on_click(cx.listener(move |shell, _, _, cx| {
            shell.end_session(&gone, Request::ForgetSession { session: gone.clone() }, cx);
        }));
        let bar = div().flex().flex_none().items_center().gap(dp(8.0)).px(dp(12.0)).py(dp(6.0));
        let bar = bar.bg(palette.panel).border_t_1().border_color(palette.line).text_size(theme::BODY);
        let failed = matches!(link, Link::Ended(Some(1..)) | Link::Broken(_));
        let mark = palette.mark(if failed { NodeState::Failed } else { NodeState::Stopped });
        let bar = bar.child(mark).child(div().flex_1().text_color(palette.dim).child(text));
        Some(if can_restart { bar.child(restart).child(forget) } else { bar })
    }

    /// What it was asked and how it went, around what it has written down.
    fn subagent_view(&mut self, member: &Member, cx: &mut Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let view = self.watching(member, cx);
        let (watching, store) = (view.read(cx), self.store.read(cx));
        let (state, name) = (watching.state(cx), store.subagent_name(member));
        let task = store.last_known(member).and_then(|known| known.task.clone()).unwrap_or_default();
        let agent = store.state.agents.iter().find(|agent| agent.id == member.agent);
        let to = agent.filter(|agent| agent.session.is_some()).map(|agent| {
            let id = agent.id.clone();
            let label = t!("Terminal of {agent}", agent = agent.kind.label());
            div()
                .id("to-agent")
                .flex_none()
                .flex()
                .items_center()
                .gap(dp(6.0))
                .px(dp(8.0))
                .py(dp(3.0))
                .rounded(theme::ROUND)
                .cursor_pointer()
                .text_color(palette.dim)
                .hover(|style| style.bg(palette.hover).text_color(palette.text))
                .child(icon(icon_of(agent.kind), dp(12.0), palette.dim))
                .child(label)
                .on_click(cx.listener(move |shell, _, window, cx| shell.show_agent(&id, window, cx)))
        });
        let bar = || div().flex().flex_none().items_center().gap(dp(8.0)).px(dp(12.0)).bg(palette.panel);
        let top = bar().h(dp(30.0)).border_b_1().border_color(palette.line).text_size(theme::BODY);
        let top = top.child(palette.mark(state)).child(div().flex_none().child(name));
        let top = top.child(div().flex_1().min_w_0().truncate().text_color(palette.dim).child(task)).children(to);
        let end = watching.end(cx).map(|end| {
            let end = div().flex_1().min_w_0().text_color(palette.dim).child(end);
            let end = bar().py(dp(6.0)).border_t_1().border_color(palette.line).text_size(theme::BODY).child(end);
            end.id("subagent-end")
        });
        div().size_full().flex().flex_col().child(top).child(div().flex_1().min_h_0().child(view)).children(end)
    }

    /// Ends what runs in the tab, after a question when that could lose something.
    pub(crate) fn close_tab(&mut self, tab: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let content = store.layout().and_then(|l| l.tabs().find(|t| t.id == tab)).map(|tab| tab.content.clone());
        let session = match content {
            Some(Content::Terminal(session)) => session,
            Some(Content::File(file)) => return self.close_file(tab, file, window, cx),
            Some(Content::Agents | Content::Merges | Content::Overlay | Content::Review(_) | Content::Subagent(_)) => {
                let Some(workspace) = store.ui.selected.clone() else { return };
                self.end_page(&workspace, tab, cx);
                self.focus_tab(window, cx);
                return;
            }
            None => return,
        };
        self.close_session(session, window, cx);
    }

    pub(crate) fn close_session(&mut self, session: SessionId, window: &mut Window, cx: &mut Context<Self>) {
        self.store.update(cx, |store, _| store.view_turn = store.view_turn.wrapping_add(1));
        let store = self.store.read(cx);
        if store.state.sessions.iter().any(|s| s.id == session && s.is_running()) {
            // The daemon knows whether something would be lost. Only then the user is asked.
            let close = store.request(Request::CloseSession { session: session.clone(), force: false }, cx);
            let closed = self.terminal_to_close(&session, cx);
            cx.spawn_in(window, async move |shell, cx| {
                let answer = close.await;
                // The window may be gone.
                let _ = shell.update_in(cx, |shell, window, cx| match answer {
                    Ok(_) => shell.store.update(cx, |store, _| store.closed.extend(closed)),
                    Err(failure) if failure.kind == FailureKind::Conflict && shell.modal.is_none() => {
                        shell.ask_stop(session, window, cx);
                    }
                    Err(failure) => {
                        shell.trouble = Some(failure.message.into());
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.end_session(&session, Request::ForgetSession { session: session.clone() }, cx);
        }
    }
}
