//! Boxes for classes with lines between them, on a ground that can be moved and magnified.

use std::collections::HashMap;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Bounds, Context, Div, Hsla, InteractiveElement, IntoElement, ParentElement, PathBuilder, Pixels,
    SharedString, StatefulInteractiveElement, Styled, Window, canvas, div, point, px, size,
};
use kw_core::classes::layout::{self, Gaps, Picture, Size};
use kw_core::classes::{Amount, Change, Place, RelationKind};
use kw_core::id::WorkspaceId;

use crate::ground::Ground;
use crate::theme::Palette;

const MARGIN: f32 = 28.0;
const GAPS: Gaps = Gaps { boxes: 34.0, rows: 58.0, widest: 2400.0 };
const HEAD: f32 = 36.0;
/// The line with the names of worktrees.
const NAMES: f32 = 14.0;
const ROW: f32 = 17.0;
const NARROWEST: f32 = 130.0;
const BROADEST: f32 = 340.0;
/// With the names of worktrees behind the members.
const BROADEST_SHARED: f32 = 480.0;
/// About the width of a letter in the size of a member.
const LETTER: f32 = 6.3;
/// How far a line goes straight from its box.
const STUB: f32 = 16.0;
/// Letters of the name of a worktree. The tooltip has all of them.
const LONGEST_NAME: usize = 18;

/// A worktree that has made a change, and where it is there.
#[derive(Debug, Clone, PartialEq)]
pub struct By {
    pub workspace: WorkspaceId,
    pub name: String,
    pub change: Change,
    pub place: Option<Place>,
}

/// A line of a box.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub text: String,
    pub change: Change,
    pub place: Option<Place>,
    /// Empty when there is only one worktree that is meant.
    pub by: Vec<By>,
}

/// A class as it is drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub id: String,
    pub name: String,
    /// What kind of class it is, and where.
    pub about: String,
    pub change: Change,
    pub place: Option<Place>,
    pub by: Vec<By>,
    pub rows: Vec<Row>,
    /// Members that are not in `rows`.
    pub more: usize,
    /// Set by `sized`.
    pub size: Size,
}

/// A line between two classes, by their ids.
#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    pub from: String,
    pub to: String,
    pub kind: RelationKind,
    pub change: Change,
    pub amount: Option<Amount>,
}

#[derive(Debug, Clone, PartialEq)]
struct Edge {
    points: Vec<layout::Point>,
    kind: RelationKind,
    change: Change,
    amount: Option<&'static str>,
}

/// What happens in a view when somebody clicks into its picture.
pub trait Clicked: Sized + 'static {
    /// Do its classes have a button for what is next to them?
    const HAS_LINKS: bool;

    /// Somebody wants to see the lines of a change, with several worktrees those of this one.
    fn open(&mut self, by: Option<&WorkspaceId>, place: Option<&Place>, change: Change, cx: &mut Context<Self>);

    /// Shows what is next to a class, or no longer.
    fn choose(&mut self, id: &str, cx: &mut Context<Self>);

    fn show_all_members(&mut self, id: &str, cx: &mut Context<Self>);
}

/// What a click on a class or a member opens: with several worktrees what the first of them did.
struct Target {
    by: Option<WorkspaceId>,
    place: Option<Place>,
    change: Change,
}

impl Target {
    fn of(by: &[By], place: Option<&Place>, change: Change) -> Self {
        match by.first() {
            Some(by) => Self { by: Some(by.workspace.clone()), place: by.place.clone(), change: by.change },
            None => Self { by: None, place: place.cloned(), change },
        }
    }
}

#[derive(Default)]
pub struct Drawing {
    pub cards: Vec<Card>,
    /// Their upper left corners.
    boxes: Vec<layout::Point>,
    edges: Rc<Vec<Edge>>,
    size: Size,
}

pub fn is_changed(change: Change) -> bool {
    change != Change::Same
}

/// As a worktree is called in the picture.
fn short(name: &str) -> String {
    let is_long = name.chars().count() > LONGEST_NAME;
    if is_long { name.chars().take(LONGEST_NAME - 1).chain(['\u{2026}']).collect() } else { name.to_owned() }
}

/// So many letters the names take, each with a gap before it.
fn letters_of(by: &[By]) -> usize {
    by.iter().map(|by| short(&by.name).chars().count() + 2).sum()
}

impl Card {
    /// Measures it for what it has.
    pub fn sized(self) -> Self {
        let rows = self.rows.iter().map(|row| row.text.chars().count() + 3 + letters_of(&row.by));
        let letters = rows.chain([self.name.chars().count() + 6, letters_of(&self.by)]).max();
        #[expect(clippy::cast_precision_loss, reason = "names and members are few")]
        let (letters, lines) = (letters.unwrap_or(0) as f32, (self.rows.len() + usize::from(self.more > 0)) as f32);
        let body = if lines > 0.0 { lines * ROW + 8.0 } else { 0.0 };
        let broadest = if self.by.is_empty() { BROADEST } else { BROADEST_SHARED };
        let width = (letters * LETTER + 22.0).clamp(NARROWEST, broadest);
        Self { size: Size { width, height: self.head() + body }, ..self }
    }

    fn head(&self) -> f32 {
        if self.by.is_empty() { HEAD } else { HEAD + NAMES }
    }
}

/// Lines leave and enter their boxes upright, so that the marks at their ends can be told apart.
fn upright(mut points: Vec<layout::Point>) -> Vec<layout::Point> {
    let ([first, second, ..], [.., before, last]) = (&points[..], &points[..]) else { return points };
    let beside = |spot: &layout::Point, other: &layout::Point| layout::Point {
        x: spot.x,
        y: spot.y + (other.y - spot.y).clamp(-STUB, STUB),
    };
    let (start, end) = (beside(first, second), beside(last, before));
    points.insert(1, start);
    points.insert(points.len() - 1, end);
    points
}

pub fn color(change: Change, palette: &Palette) -> Hsla {
    match change {
        Change::Added => palette.added,
        Change::Removed => palette.removed,
        Change::Changed => palette.text,
        Change::Same => palette.faint,
    }
}

/// Each change has a sign, so that nobody needs to tell colors apart.
pub fn sign(change: Change) -> &'static str {
    match change {
        Change::Added => "+",
        Change::Removed => "\u{2212}",
        Change::Changed => "~",
        Change::Same => "",
    }
}

type Spot = gpui::Point<Pixels>;

/// Points at `tip`, coming from `from`: the two corners behind it, and the point behind those.
fn head(from: Spot, tip: Spot, long: Pixels, wide: Pixels) -> [Spot; 3] {
    let (x, y) = (f32::from(tip.x - from.x), f32::from(tip.y - from.y));
    let length = x.hypot(y).max(0.01);
    let (x, y) = (x / length, y / length);
    let back = point(tip.x - long * x, tip.y - long * y);
    [
        point(back.x - wide * y, back.y + wide * x),
        point(back.x + wide * y, back.y - wide * x),
        point(tip.x - long * 2.0 * x, tip.y - long * 2.0 * y),
    ]
}

/// The path along these points, painted when it can be.
fn paint(mut path: PathBuilder, points: &[Spot], is_closed: bool, color: Hsla, window: &mut Window) {
    let [first, rest @ ..] = points else { return };
    path.move_to(*first);
    rest.iter().for_each(|point| path.line_to(*point));
    if is_closed {
        path.close();
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

/// Can any part of the line be seen?
fn is_within(points: &[Spot], area: Bounds<Pixels>) -> bool {
    let is_apart = points.iter().all(|point| point.x < area.left())
        || points.iter().all(|point| point.x > area.right())
        || points.iter().all(|point| point.y < area.top())
        || points.iter().all(|point| point.y > area.bottom());
    !is_apart
}

fn draw(edge: &Edge, origin: Spot, zoom: f32, palette: &Palette, window: &mut Window) {
    let at = |spot: &layout::Point| origin + point(px((spot.x + MARGIN) * zoom), px((spot.y + MARGIN) * zoom));
    let points: Vec<_> = edge.points.iter().map(at).collect();
    let ([first, second, ..], [.., before, last]) = (&points[..], &points[..]) else { return };
    // Room for the arrow. With hundreds of classes most lines are somewhere else.
    if !is_within(&points, window.content_mask().bounds.dilate(px(16.0 * zoom))) {
        return;
    }
    let color = color(edge.change, palette);
    let pen = || PathBuilder::stroke(if is_changed(edge.change) { px(1.6) } else { px(1.0) });
    let is_dashed = matches!(edge.kind, RelationKind::Implements | RelationKind::Uses);
    let line = if is_dashed { pen().dash_array(&[px(4.0), px(3.0)]) } else { pen() };
    paint(line, &points, false, color, window);
    let [left, right, _] = head(*before, *last, px(9.0 * zoom), px(5.0 * zoom));
    let arrow = [left, *last, right];
    if matches!(edge.kind, RelationKind::Holds | RelationKind::Uses) {
        paint(pen(), &arrow, false, color, window);
    } else {
        paint(PathBuilder::fill(), &arrow, true, palette.ground, window);
        paint(pen(), &arrow, true, color, window);
    }
    if edge.kind == RelationKind::Holds {
        let [left, right, end] = head(*second, *first, px(7.0 * zoom), px(4.0 * zoom));
        paint(PathBuilder::fill(), &[*first, left, end, right], true, color, window);
    }
}

impl Drawing {
    /// The boxes and lines, and how large all of it is.
    pub fn new(cards: Vec<Card>, lines: &[Line]) -> Self {
        let numbers: HashMap<_, _> = cards.iter().enumerate().map(|(at, card)| (card.id.as_str(), at)).collect();
        let ends = |it: &Line| Some((*numbers.get(it.from.as_str())?, *numbers.get(it.to.as_str())?));
        let mut related: Vec<_> = lines.iter().filter_map(|it| Some((it, ends(it)?))).collect();
        // What changed is drawn over the rest.
        related.sort_by_key(|(it, _)| is_changed(it.change));
        let is_upward = |kind| matches!(kind, RelationKind::Extends | RelationKind::Implements);
        let link = |(it, (from, to)): &(&Line, (usize, usize))| layout::Link {
            from: *from,
            to: *to,
            is_upward: is_upward(it.kind),
        };
        let links: Vec<_> = related.iter().map(link).collect();
        let sizes: Vec<_> = cards.iter().map(|card| card.size).collect();
        let Picture { boxes, lines, size } = layout::arrange(&sizes, &links, GAPS);
        let edge = |((it, _), points): (&(&Line, _), Vec<layout::Point>)| Edge {
            points: upright(points),
            kind: it.kind,
            change: it.change,
            amount: it.amount.map(Amount::label),
        };
        let edges = Rc::new(related.iter().zip(lines).map(edge).collect());
        Self { cards, boxes, edges, size }
    }

    /// The picture on its ground. `is_chosen` tells whether a class shows what is next to it.
    pub fn show<V: Clicked>(&self, ground: &Ground, is_chosen: impl Fn(&str) -> bool, cx: &Context<V>) -> AnyElement {
        let (palette, zoom, edges) = (Palette::get(cx), ground.zoom(), self.edges.clone());
        let lines = move |bounds: Bounds<Pixels>, (): (), window: &mut Window, _: &mut App| {
            edges.iter().for_each(|edge| draw(edge, bounds.origin, zoom, &palette, window));
        };
        let whole = size(px(self.size.width + MARGIN * 2.0), px(self.size.height + MARGIN * 2.0));
        ground.holds(whole);
        let near = (0..self.cards.len()).filter(|at| self.is_near(*at, ground));
        let sheet = div()
            .relative()
            .flex_none()
            .w(px((self.size.width + MARGIN * 2.0) * zoom))
            .h(px((self.size.height + MARGIN * 2.0) * zoom))
            .child(canvas(|_, _, _| (), lines).absolute().size_full())
            .children(near.map(|at| self.card(at, ground, is_chosen(&self.cards[at].id), cx)))
            .children(self.amounts(zoom, palette));
        ground.under("classes", whole, sheet, palette)
    }

    /// The worktrees behind a change. Each opens its own lines.
    fn names<V: Clicked>(id: &str, by: &[By], change: Change, zoom: f32, cx: &Context<V>) -> Vec<AnyElement> {
        let palette = Palette::get(cx);
        let name = |(at, by): (usize, &By)| {
            // One that did something else than the others together.
            let sign = if by.change == change { "" } else { sign(by.change) };
            let (all, own) = (SharedString::from(by.name.clone()), by.clone());
            div()
                .id(SharedString::from(format!("{id}-by-{at}")))
                .flex_none()
                .pl(px(LETTER * 2.0 * zoom))
                .text_color(palette.dim)
                .cursor_pointer()
                .hover(|style| style.text_color(palette.text).underline())
                .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(all.clone()).build(window, cx))
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.open(Some(&own.workspace), own.place.as_ref(), own.change, cx);
                }))
                .child(format!("{sign}{}", short(&by.name)))
                .into_any_element()
        };
        by.iter().enumerate().map(name).collect()
    }

    fn card<V: Clicked>(&self, at: usize, ground: &Ground, is_chosen: bool, cx: &Context<V>) -> AnyElement {
        let (card, corner, zoom) = (&self.cards[at], self.boxes[at], ground.zoom());
        let palette = Palette::get(cx);
        let (id, change) = (card.id.clone(), card.change);
        let back = match change {
            Change::Added => palette.added_ground,
            Change::Removed => palette.removed_ground,
            Change::Changed => palette.selected,
            Change::Same => palette.panel,
        };
        let border = if is_changed(change) { color(change, &palette) } else { palette.line };
        let target = Target::of(&card.by, card.place.as_ref(), change);
        let links = {
            let id = id.clone();
            div()
                .id(SharedString::from(format!("class-links-{at}")))
                .flex_none()
                .text_size(px(10.0 * zoom))
                .text_color(if is_chosen { palette.text } else { palette.faint })
                .hover(|style| style.text_color(palette.text))
                .on_click(cx.listener(move |view, _, _, cx| {
                    cx.stop_propagation();
                    view.choose(&id, cx);
                }))
                .child(t!("links"))
        };
        let header = div()
            .id(SharedString::from(format!("class-{at}")))
            .h(px(card.head() * zoom))
            .flex()
            .flex_col()
            .justify_center()
            .px(px(8.0 * zoom))
            .bg(back)
            .cursor_pointer()
            .hover(|style| style.bg(palette.hover))
            .on_click(cx.listener(move |view, _, _, cx| {
                // One that stayed the same has no lines to show.
                if is_changed(change) {
                    view.open(target.by.as_ref(), target.place.as_ref(), target.change, cx);
                } else {
                    view.choose(&id, cx);
                }
            }))
            .child(
                div()
                    .flex()
                    .gap(px(5.0 * zoom))
                    .text_size(px(12.0 * zoom))
                    .line_height(px(15.0 * zoom))
                    .children(is_changed(change).then(|| div().text_color(color(change, &palette)).child(sign(change))))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .when(change == Change::Removed, Styled::line_through)
                            .child(card.name.clone()),
                    )
                    .children((V::HAS_LINKS && change != Change::Removed).then_some(links)),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(10.0 * zoom))
                    .line_height(px(12.0 * zoom))
                    .text_color(palette.dim)
                    .child(card.about.clone()),
            )
            .when(!card.by.is_empty(), |header| {
                let names = Self::names(&format!("class-{at}"), &card.by, change, zoom, cx);
                let line = div().flex().ml(px(-LETTER * 2.0 * zoom)).overflow_hidden().text_size(px(10.0 * zoom));
                header.child(line.line_height(px(NAMES * zoom)).children(names))
            });
        let rows = card.rows.iter().enumerate().map(|(number, row)| {
            let (change, target) = (row.change, Target::of(&row.by, row.place.as_ref(), row.change));
            let back = match change {
                Change::Added => Some(palette.added_ground),
                Change::Removed => Some(palette.removed_ground),
                Change::Changed | Change::Same => None,
            };
            div()
                .id(SharedString::from(format!("class-{at}-{number}")))
                .flex()
                .h(px(ROW * zoom))
                .px(px(8.0 * zoom))
                .line_height(px(ROW * zoom))
                .when_some(back, |row, back| row.bg(back))
                .when(is_changed(change), |row| {
                    row.cursor_pointer().hover(|style| style.bg(palette.hover)).on_click(cx.listener(
                        move |view, _, _, cx| {
                            view.open(target.by.as_ref(), target.place.as_ref(), target.change, cx);
                        },
                    ))
                })
                .child(div().w(px(12.0 * zoom)).flex_none().text_color(color(change, &palette)).child(sign(change)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(if is_changed(change) { palette.text } else { palette.dim })
                        .child(row.text.clone()),
                )
                .children(Self::names(&format!("class-{at}-{number}"), &row.by, change, zoom, cx))
        });
        let id = card.id.clone();
        let more = (card.more > 0).then(|| {
            div()
                .id(SharedString::from(format!("class-more-{at}")))
                .h(px(ROW * zoom))
                .px(px(8.0 * zoom))
                .line_height(px(ROW * zoom))
                .text_color(palette.faint)
                .cursor_pointer()
                .hover(|style| style.text_color(palette.text))
                .on_click(cx.listener(move |view, _, _, cx| view.show_all_members(&id, cx)))
                .child(t!("{count} more", count = card.more))
        });
        ground
            .stands(div())
            .absolute()
            .left(px((corner.x + MARGIN) * zoom))
            .top(px((corner.y + MARGIN) * zoom))
            .w(px(card.size.width * zoom))
            .h(px(card.size.height * zoom))
            .overflow_hidden()
            .flex()
            .flex_col()
            .bg(palette.ground)
            .border_1()
            .border_color(border)
            .text_size(px(11.0 * zoom))
            .child(header)
            .when(!card.rows.is_empty() || card.more > 0, |card| {
                card.child(
                    div().py(px(3.0 * zoom)).border_t_1().border_color(palette.line).children(rows).children(more),
                )
            })
            .into_any_element()
    }

    /// Is any of this box on the screen, or near it?
    fn is_near(&self, at: usize, ground: &Ground) -> bool {
        let (bounds, offset, zoom) = (ground.scroll.bounds(), ground.scroll.offset(), ground.zoom());
        // Before the first time it is drawn nobody knows.
        if bounds.size.width <= px(0.0) {
            return true;
        }
        let (corner, size) = (self.boxes[at], self.cards[at].size);
        let left = px((corner.x + MARGIN) * zoom) + offset.x;
        let top = px((corner.y + MARGIN) * zoom) + offset.y;
        left < bounds.size.width * 1.5
            && top < bounds.size.height * 1.5
            && left + px(size.width * zoom) > -bounds.size.width * 0.5
            && top + px(size.height * zoom) > -bounds.size.height * 0.5
    }

    fn amounts(&self, zoom: f32, palette: Palette) -> Vec<Div> {
        let label = |edge: &Edge| {
            let (last, amount) = (edge.points.last()?, edge.amount.filter(|amount| *amount != "1")?);
            let label = div()
                .absolute()
                .left(px((last.x + MARGIN + 6.0) * zoom))
                .top(px((last.y + MARGIN - 22.0) * zoom))
                .text_size(px(10.0 * zoom));
            Some(label.text_color(color(edge.change, &palette)).child(amount))
        };
        self.edges.iter().filter_map(label).collect()
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::through_all_of_it(&[(-50.0, 40.0), (500.0, 60.0)], true)]
    #[case::only_a_corner(&[(-50.0, -50.0), (-50.0, 10.0), (5.0, 10.0)], true)]
    #[case::beside(&[(150.0, 10.0), (190.0, 90.0)], false)]
    #[case::before(&[(-10.0, 10.0), (-90.0, 90.0)], false)]
    #[case::above(&[(10.0, -10.0), (90.0, -40.0)], false)]
    #[case::below(&[(10.0, 110.0), (90.0, 140.0)], false)]
    fn given_line_when_looking_at_a_part_of_the_picture_then_it_is_drawn_unless_it_is_elsewhere(
        #[case] points: &[(f32, f32)],
        #[case] expected: bool,
    ) {
        // Given
        let area = Bounds::new(point(px(0.0), px(0.0)), gpui::size(px(100.0), px(100.0)));
        let points: Vec<_> = points.iter().map(|(x, y)| point(px(*x), px(*y))).collect();

        // When
        let is_drawn = is_within(&points, area);

        // Then
        assert_eq!(is_drawn, expected);
    }

    #[rstest]
    #[case::short("card", "card")]
    #[case::long("fix-login-redirect-on-mobile", "fix-login-redirec\u{2026}")]
    fn given_name_of_a_worktree_when_it_stands_in_the_picture_then_it_leaves_room(
        #[case] name: &str,
        #[case] expected: &str,
    ) {
        // Given
        let name = name.to_owned();

        // When
        let shown = short(&name);

        // Then
        assert_eq!(shown, expected);
    }
}
