//! Tabs, and how they share the window.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, AppContext, ClickEvent, Context, DragMoveEvent, Empty, InteractiveElement, IntoElement, MouseButton,
    ParentElement, SharedString, StatefulInteractiveElement, Styled, Window, div, px, relative,
};
use kw_app::api::{FailureKind, Request};
use kw_core::graph::NodeState;
use kw_core::id::SessionId;
use kw_core::layout::{Axis, Content, Group, GroupId, Layout, Node, Tab, TabId};
use kw_core::session::Session;

use crate::editor;
use crate::pane::Link;
use crate::review::name_of;
use crate::shell::Shell;
use crate::store::state_of;
use crate::theme::Palette;

/// The border after part `at` of the split that `path` leads to, while it is dragged.
struct Border {
    path: Vec<usize>,
    at: usize,
}

/// A tab while it is dragged.
struct MovedTab {
    tab: TabId,
    label: SharedString,
}

struct TabGhost(SharedString);

impl gpui::Render for TabGhost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let ghost = div().px(px(10.0)).py(px(5.0)).bg(palette.selected).text_color(palette.text);
        ghost.text_size(px(12.0)).border_1().border_color(palette.line).child(self.0.clone())
    }
}

/// What a terminal is called: by the user, by its program, or by what it runs.
pub fn title(session: &Session) -> String {
    let program = session.command.first().and_then(|program| program.rsplit('/').next());
    let own = session.name.as_deref().or(Some(session.title.trim())).filter(|name| !name.is_empty());
    let folder = session.cwd.file_name().map(|name| name.to_string_lossy().into_owned());
    own.or(program).map(str::to_owned).or(folder).unwrap_or_else(|| "shell".to_owned())
}

impl Shell {
    /// Everything right of the sidebar.
    pub(crate) fn content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let store = self.store.read(cx);
        if store.selected().is_none() {
            return self.welcome(cx);
        }
        let layout = store.layout().cloned().unwrap_or_default();
        let is_empty = layout.tabs().next().is_none();
        if is_empty {
            return self.no_tabs(cx);
        }
        let several = layout.groups().len() > 1;
        match layout.focused().filter(|_| self.is_zoomed) {
            Some(group) => self.group(group, true, several, window, cx),
            None => self.node(&layout.root, &[], layout.focus, several, window, cx),
        }
    }

    fn message(&self, title: &'static str, lines: Vec<AnyElement>, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let text = div().flex().flex_col().gap(px(10.0)).w(px(420.0));
        let text = text.child(div().text_size(px(18.0)).child(title)).text_color(palette.dim).children(lines);
        div().size_full().flex().items_center().justify_center().child(text).into_any_element()
    }

    fn welcome(&self, cx: &Context<Self>) -> AnyElement {
        if !self.store.read(cx).is_ready() {
            return div().into_any_element();
        }
        let add = self.button("welcome-add", "Add project\u{2026}", true, cx);
        let add = add.on_click(cx.listener(|shell, _, window, cx| shell.add_project(window, cx)));
        let line = "Choose a folder in a git repository. Agents you start anywhere below it show up here, also from other terminals.";
        self.message("No projects yet", vec![line.into_any_element(), div().flex().child(add).into_any_element()], cx)
    }

    fn no_tabs(&self, cx: &Context<Self>) -> AnyElement {
        let terminal = self.button("empty-terminal", "New terminal", true, cx);
        let terminal = terminal.on_click(cx.listener(|shell, _, window, cx| shell.new_terminal(None, window, cx)));
        let agent = self.button("empty-agent", "Start agent\u{2026}", false, cx);
        let agent = agent.on_click(cx.listener(|shell, _, window, cx| shell.ask_agent(Vec::new(), window, cx)));
        let buttons = div().flex().gap(px(8.0)).child(terminal).child(agent).into_any_element();
        self.message("Nothing runs here", vec![buttons], cx)
    }

    fn node(
        &mut self,
        node: &Node,
        path: &[usize],
        focus: GroupId,
        several: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let (axis, parts) = match node {
            Node::Group(group) => return self.group(group, group.id == focus, several, window, cx),
            Node::Split { axis, parts } => (*axis, parts),
        };
        let is_row = axis == Axis::Row;
        #[expect(clippy::cast_precision_loss, reason = "shares are at most a few thousand")]
        let shares: Vec<_> = parts.iter().map(|part| part.share as f32).collect();
        let whole = shares.iter().sum::<f32>().max(1.0);
        let mut children = Vec::new();
        for (at, part) in parts.iter().enumerate() {
            let inner = [path, &[at]].concat();
            let content = self.node(&part.node, &inner, focus, several, window, cx);
            let share = relative(shares[at] / whole);
            let border = (at + 1 < parts.len()).then(|| {
                let handle = div().id(SharedString::from(format!("border-{path:?}-{at}"))).absolute();
                let handle = if is_row {
                    handle.top_0().right(px(-3.0)).w(px(6.0)).h_full().cursor_col_resize()
                } else {
                    handle.left_0().bottom(px(-3.0)).h(px(6.0)).w_full().cursor_row_resize()
                };
                handle.on_drag(Border { path: path.to_vec(), at }, |_, _, _, cx| cx.new(|_| Empty))
            });
            children.push(
                div()
                    .relative()
                    .flex_none()
                    .map(|part| if is_row { part.w(share).h_full() } else { part.h(share).w_full() })
                    .when(at + 1 < parts.len(), |part| {
                        let part = part.border_color(palette.line);
                        if is_row { part.border_r_1() } else { part.border_b_1() }
                    })
                    .child(content)
                    .children(border),
            );
        }
        let own = path.to_vec();
        let moved = cx.listener(move |shell, event: &DragMoveEvent<Border>, _, cx| {
            let border = event.drag(cx);
            if border.path != own {
                return;
            }
            let at = border.at;
            let (from, size, mouse) = if is_row {
                (event.bounds.origin.x, event.bounds.size.width, event.event.position.x)
            } else {
                (event.bounds.origin.y, event.bounds.size.height, event.event.position.y)
            };
            let now = shares[..=at].iter().sum::<f32>() / whole;
            #[expect(clippy::cast_possible_truncation, reason = "a part of a thousand")]
            let by = (((mouse - from) / size - now) * 1000.0) as i32;
            let path = own.clone();
            shell.store.update(cx, |store, cx| store.change_layout(|layout| layout.drag(&path, at, by), cx));
        });
        let split = div().flex().size_full().on_drag_move(moved);
        (if is_row { split } else { split.flex_col() }).children(children).into_any_element()
    }

    fn group(
        &mut self,
        group: &Group,
        is_focused: bool,
        several: bool,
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
            .flex_none()
            .h(px(30.0))
            .bg(palette.panel)
            .border_b_1()
            .border_color(palette.line)
            .overflow_x_scroll()
            .on_drop(cx.listener(move |shell, moved: &MovedTab, window, cx| {
                let tab = moved.tab;
                shell.store.update(cx, |store, cx| {
                    store.change_layout(|layout| layout.move_to(tab, id, usize::MAX), cx);
                });
                shell.focus_tab(window, cx);
            }))
            .children(tabs);
        let visible = group.visible().map(|tab| tab.content.clone());
        let is_terminal = matches!(visible, Some(Content::Terminal(_)));
        let content = match visible {
            Some(Content::Terminal(session)) => {
                let pane = self.pane(&session, window, cx);
                let ending = self.ending(&session, &pane.read(cx).link.clone(), cx);
                div().size_full().flex().flex_col().child(div().flex_1().min_h_0().child(pane)).children(ending)
            }
            Some(Content::Agents) => div().size_full().child(self.agents(cx)),
            Some(Content::Review(scope)) => div().size_full().children(self.review_of(&scope, cx)),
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
                    .child(
                        div().size_full().when(several && !is_focused, |content| content.opacity(0.7)).child(content),
                    ),
            )
            .into_any_element()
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
        let (label, state) = match content {
            Content::Agents => ("Agents".to_owned(), None),
            Content::Review(scope) => (name_of(scope), None),
            Content::File(file) => (editor::title(&file.0), None),
            Content::Terminal(session) => {
                let own = store.state.agents.iter().filter(|agent| agent.session.as_ref() == Some(session));
                let agent = own.filter(|agent| agent.is_alive()).max_by_key(|agent| agent.started_at);
                let session = store.state.sessions.iter().find(|s| s.id == *session);
                let name = session.map(title).unwrap_or_default();
                let label = agent.map_or(name.clone(), |agent| match &agent.task {
                    Some(task) => format!("{} \u{b7} {task}", agent.kind.label()),
                    None => agent.kind.label().to_owned(),
                });
                (label, agent.map(state_of))
            }
        };
        let (is_gone, is_unsaved) = match content {
            Content::File(file) => self.look_of(file, cx),
            _ => (false, false),
        };
        let label: SharedString = label.into();
        let group_id = group.id;
        let close = div()
            .id(SharedString::from(format!("close-{id:?}")))
            .px(px(4.0))
            .text_color(palette.faint)
            .hover(|style| style.text_color(palette.text))
            .on_click(cx.listener(move |shell, _, window, cx| {
                cx.stop_propagation();
                shell.close_tab(id, window, cx);
            }))
            .child("\u{d7}");
        div()
            .id(SharedString::from(format!("tab-{id:?}")))
            .relative()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(7.0))
            .max_w(px(260.0))
            .h_full()
            .pl(px(12.0))
            .pr(px(6.0))
            .text_size(px(12.0))
            .border_r_1()
            .border_color(palette.line)
            .cursor_pointer()
            .text_color(if is_shown { palette.text } else { palette.dim })
            .when(is_shown, |tab| tab.bg(palette.ground))
            .when(is_shown && is_focused, |tab| {
                tab.child(div().absolute().top_0().left_0().w_full().h(px(2.0)).bg(palette.text))
            })
            .hover(|style| style.text_color(palette.text))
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
                cx.new(|_| TabGhost(moved.label.clone()))
            })
            .on_drop(cx.listener(move |shell, moved: &MovedTab, window, cx| {
                cx.stop_propagation();
                let tab = moved.tab;
                shell.store.update(cx, |store, cx| {
                    store.change_layout(|layout| layout.move_to(tab, group_id, at), cx);
                });
                shell.focus_tab(window, cx);
            }))
            .children(state.map(|state| palette.mark(state)))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .when(is_preview, |label| label.italic())
                    .when(is_gone, |label| label.line_through().text_color(palette.faint))
                    .child(label),
            )
            .children(is_unsaved.then(|| div().flex_none().size(px(7.0)).rounded_full().bg(palette.text)))
            .child(close)
    }

    /// Below a terminal whose program has ended.
    fn ending(&self, session: &SessionId, link: &Link, cx: &Context<Self>) -> Option<impl IntoElement + use<>> {
        let palette = Palette::get(cx);
        let is_cut_off = self.store.read(cx).state.sessions.iter().any(|s| s.id == *session && s.is_cut_off());
        let (text, can_restart) = match link {
            Link::Ended(_) if is_cut_off => ("Cut off when the daemon ended".to_owned(), true),
            Link::Ended(Some(code)) => (format!("Ended with code {code}"), true),
            Link::Ended(None) => ("Ended by a signal".to_owned(), true),
            Link::Broken(why) => (why.clone(), false),
            Link::Connecting | Link::Live => return None,
        };
        let (again, gone) = (session.clone(), session.clone());
        let restart = self.button("restart", "Restart", true, cx).on_click(cx.listener(move |shell, _, _, cx| {
            shell.ask(Request::RestartSession { session: again.clone(), size: None }, cx);
        }));
        let forget = self.button("forget", "Close", false, cx).on_click(cx.listener(move |shell, _, _, cx| {
            shell.ask(Request::ForgetSession { session: gone.clone() }, cx);
        }));
        let bar = div().flex().flex_none().items_center().gap(px(8.0)).px(px(12.0)).py(px(6.0));
        let bar = bar.bg(palette.panel).border_t_1().border_color(palette.line).text_size(px(12.0));
        let failed = matches!(link, Link::Ended(Some(1..)) | Link::Broken(_));
        let mark = palette.mark(if failed { NodeState::Failed } else { NodeState::Stopped });
        let bar = bar.child(mark).child(div().flex_1().text_color(palette.dim).child(text));
        Some(if can_restart { bar.child(restart).child(forget) } else { bar })
    }

    /// Ends what runs in the tab, after a question when that could lose something.
    pub(crate) fn close_tab(&mut self, tab: TabId, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let content = store.layout().and_then(|l| l.tabs().find(|t| t.id == tab)).map(|tab| tab.content.clone());
        let session = match content {
            Some(Content::Terminal(session)) => session,
            Some(Content::File(file)) => return self.close_file(tab, file, window, cx),
            Some(Content::Agents | Content::Review(_)) => {
                self.store.update(cx, |store, cx| store.change_layout(|layout| layout.close(tab), cx));
                self.focus_tab(window, cx);
                return;
            }
            None => return,
        };
        if store.state.sessions.iter().any(|s| s.id == session && s.is_running()) {
            // The daemon knows whether something would be lost. Only then the user is asked.
            let close = store.request(Request::CloseSession { session: session.clone(), force: false }, cx);
            cx.spawn_in(window, async move |shell, cx| {
                let answer = close.await;
                // The window may be gone.
                let _ = shell.update_in(cx, |shell, window, cx| match answer {
                    Ok(_) => {}
                    Err(failure) if failure.kind == FailureKind::Conflict => shell.ask_stop(session, window, cx),
                    Err(failure) => {
                        shell.trouble = Some(failure.message.into());
                        cx.notify();
                    }
                });
            })
            .detach();
        } else {
            self.ask(Request::ForgetSession { session }, cx);
        }
    }
}
