//! Who works for whom, drawn as trees that grow to the right.

use std::collections::HashSet;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Bounds, ClickEvent, Context, InteractiveElement, IntoElement, ParentElement, PathBuilder, Pixels,
    Point, SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, point, px, size,
};
use gpui_component::tooltip::Tooltip;
use kw_core::graph::{Node, NodeKind, NodeState, forest};
use kw_core::project::Millis;

use crate::assets::{icon, icon_of};
use crate::ground::Magnified;
use crate::shell::Shell;
use crate::sidebar::ago;
use crate::store::now;
use crate::theme::{self, Palette, dp};

const WIDTH: f32 = 236.0;
const HEIGHT: f32 = 44.0;
const ACROSS: f32 = 44.0;
const BETWEEN: f32 = 10.0;
const MARGIN: f32 = 24.0;
/// A hand that clicks is not quite still.
const STILL: Pixels = px(4.0);

/// A node and where it is, counted in columns and rows.
#[derive(Debug, Clone, Copy)]
pub struct Placed<'a> {
    pub node: &'a Node,
    pub column: usize,
    pub row: usize,
    /// Position of the node it belongs to.
    pub parent: Option<usize>,
}

/// Every node gets a row of its own or shares the one of its parent when it is the first below it, so nothing overlaps
/// and a tree keeps its shape while others change.
pub fn place(trees: &[Node]) -> Vec<Placed<'_>> {
    fn add<'a>(node: &'a Node, column: usize, parent: Option<usize>, row: &mut usize, all: &mut Vec<Placed<'a>>) {
        let own = all.len();
        all.push(Placed { node, column, row: *row, parent });
        for (at, child) in node.children.iter().enumerate() {
            if at > 0 {
                *row += 1;
            }
            add(child, column + 1, Some(own), row, all);
        }
    }
    let (mut all, mut row) = (Vec::new(), 0);
    for tree in trees {
        add(tree, 0, None, &mut row, &mut all);
        row += 1;
    }
    all
}

#[expect(clippy::cast_precision_loss, reason = "nobody has millions of agents")]
fn corner(placed: &Placed<'_>, scale: f32) -> Point<Pixels> {
    let left = MARGIN + placed.column as f32 * (WIDTH + ACROSS);
    let top = MARGIN + placed.row as f32 * (HEIGHT + BETWEEN);
    point(px(left), px(top)) * scale
}

/// A line from one node to the next. Dashed when it is not known who started whom.
struct Edge {
    from: Point<Pixels>,
    to: Point<Pixels>,
    is_known: bool,
}

fn draw(edges: &[Edge], origin: Point<Pixels>, palette: Palette, window: &mut Window) {
    for edge in edges {
        let (from, to) = (origin + edge.from, origin + edge.to);
        let middle = from.x + (to.x - from.x) / 2.0;
        let mut path = PathBuilder::stroke(px(1.0));
        if !edge.is_known {
            path = path.dash_array(&[px(3.0), px(3.0)]);
        }
        path.move_to(from);
        path.line_to(point(middle, from.y));
        path.line_to(point(middle, to.y));
        path.line_to(to);
        if let Ok(path) = path.build() {
            window.paint_path(path, palette.faint);
        }
    }
}

/// All of its time. The sidebar shows for how long an agent has been as it is now.
fn took(node: &Node, now: Millis) -> String {
    match node.ended_at {
        Some(end) if end.saturating_sub(node.started_at) < 60_000 => t!("took less than 1m").to_owned(),
        Some(end) => t!("took {ago}", ago = ago(node.started_at, end)),
        None => match ago(node.started_at, now) {
            new if new == t!("now") => t!("just started").to_owned(),
            time => t!("up {time}", time = time),
        },
    }
}

/// The box comes along when somebody pulls the diagram, so the button is let go of above it all the same.
fn was_pulled(click: &ClickEvent) -> bool {
    let ClickEvent::Mouse(click) = click else { return false };
    let way = click.up.position - click.down.position;
    way.x.abs().max(way.y.abs()) > STILL
}

impl Shell {
    pub(crate) fn agents(&self, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let project = store.selected().map(|workspace| workspace.project.clone());
        let own = store.state.workspaces.iter().filter(|w| Some(&w.project) == project.as_ref());
        let own: HashSet<_> = own.map(|workspace| &workspace.id).collect();
        let mut trees = forest(&store.state.agents, &store.state.teams);
        trees.retain(|tree| tree.is_in(&own));
        if trees.is_empty() {
            let text = t!("No agent works in this project. Start one here, or in any terminal below its folder.");
            let text = div().w(dp(420.0)).text_color(palette.dim).child(text);
            return div().size_full().flex().items_center().justify_center().child(text).into_any_element();
        }
        let placed = place(&trees);
        let zoom = self.agents_ground.zoom();
        let scale = theme::scale(cx) * zoom;
        let far = placed.iter().fold(point(px(0.0), px(0.0)), |far, placed| far.max(&corner(placed, scale)));
        let edges: Vec<_> = placed
            .iter()
            .filter_map(|child| {
                let middle = |placed: &Placed<'_>| corner(placed, scale) + point(px(0.0), px(HEIGHT / 2.0) * scale);
                let from = middle(&placed[child.parent?]) + point(px(WIDTH) * scale, px(0.0));
                Some(Edge { from, to: middle(child), is_known: child.node.has_known_parent })
            })
            .collect();
        let lines = move |bounds: Bounds<Pixels>, (): (), window: &mut Window, _: &mut gpui::App| {
            draw(&edges, bounds.origin, palette, window);
        };
        let now = now();
        let nodes: Vec<_> = placed.iter().map(|placed| self.graph_node(placed, now, cx)).collect();
        let whole = size(far.x + px(WIDTH + MARGIN) * scale, far.y + px(HEIGHT + MARGIN) * scale);
        let sheet = div()
            .relative()
            .w(whole.width)
            .h(whole.height)
            .child(canvas(|_, _, _| (), lines).absolute().size_full())
            .children(nodes);
        let sheet = Magnified { zoom, picture: sheet.into_any_element() };
        self.agents_ground.under("agents-graph", whole.map(|side| side / zoom), sheet, palette)
    }

    fn graph_node(&self, placed: &Placed<'_>, now: Millis, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let node = placed.node;
        let at = corner(placed, theme::scale(cx) * self.agents_ground.zoom());
        let is_over = node.ended_at.is_some();
        let workspace = node.workspace.as_ref().and_then(|id| {
            let store = self.store.read(cx);
            store.state.workspaces.iter().find(|w| w.id == *id).map(|w| w.name.clone())
        });
        let state = &self.store.read(cx).state;
        let worker = state.teams.workers.iter().find(|worker| worker.id.as_str() == node.id);
        let cost = worker.and_then(|worker| state.task_costs.iter().find(|cost| cost.task == worker.task));
        let cost = cost.map(|cost| div().flex_none().child(cost.bill.label()));
        let detail = node.task.clone().or(workspace).unwrap_or_default();
        let (session, member) = (node.session.clone(), node.member.clone());
        let hint = theme::name(node.state);
        let border = if node.state == NodeState::NeedsYou { palette.signal } else { palette.line };
        // It can be pulled like the ground it stands on, so it does not say that it stands there.
        div()
            .id(SharedString::from(format!("node-{}", node.id)))
            .cursor_default()
            .absolute()
            .left(at.x)
            .top(at.y)
            .w(dp(WIDTH))
            .h(dp(HEIGHT))
            .flex()
            .flex_col()
            .justify_center()
            .gap(dp(2.0))
            .px(dp(10.0))
            .bg(if node.kind == NodeKind::Subagent { palette.ground } else { palette.panel })
            .border_1()
            .rounded(theme::ROUND * self.agents_ground.zoom())
            .border_color(border)
            // A run is a goal and not somebody.
            .when(node.kind == NodeKind::Run, |node| node.border_l_4())
            .when(is_over, |node| node.opacity(0.6))
            .tooltip(move |window, cx| Tooltip::new(hint).build(window, cx))
            .when(session.is_some() || member.is_some(), |node| {
                node.cursor_pointer().hover(|style| style.bg(palette.hover)).on_click(cx.listener(
                    move |shell, click: &ClickEvent, window, cx| {
                        if !was_pulled(click) {
                            shell.open_node(session.as_ref(), member.as_ref(), window, cx);
                        }
                    },
                ))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(dp(7.0))
                    .text_size(theme::BODY)
                    .child(palette.mark(node.state))
                    .children(node.agent.map(|kind| icon(icon_of(kind), dp(12.0), palette.text)))
                    .child(div().flex_1().min_w_0().truncate().child(node.label.clone()))
                    .child(div().flex_none().text_size(theme::SMALL).text_color(palette.faint).child(took(node, now))),
            )
            .child(
                div()
                    .flex()
                    .gap(dp(8.0))
                    .text_size(theme::SMALL)
                    .text_color(palette.dim)
                    .child(div().flex_1().min_w_0().truncate().child(detail))
                    .children(cost),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, children: Vec<Node>) -> Node {
        Node {
            id: id.to_owned(),
            kind: NodeKind::Agent,
            label: id.to_owned(),
            agent: None,
            task: None,
            state: NodeState::Working,
            workspace: None,
            session: None,
            member: None,
            started_at: 0,
            ended_at: None,
            has_known_parent: true,
            children,
        }
    }

    #[test]
    fn given_nested_agents_when_placing_then_each_has_its_own_place_right_of_its_parent() {
        // Given
        let trees = [
            node("a", vec![node("b", vec![node("c", vec![]), node("d", vec![])]), node("e", vec![])]),
            node("f", vec![]),
        ];

        // When
        let placed = place(&trees);

        // Then
        let places: Vec<_> = placed.iter().map(|p| (p.node.id.as_str(), p.column, p.row, p.parent)).collect();
        let expected = [
            ("a", 0, 0, None),
            ("b", 1, 0, Some(0)),
            ("c", 2, 0, Some(1)),
            ("d", 2, 1, Some(1)),
            ("e", 1, 2, Some(0)),
            ("f", 0, 3, None),
        ];
        assert_eq!(places, expected);
    }
}
