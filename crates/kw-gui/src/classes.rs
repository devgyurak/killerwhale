//! Changes class by class: a diagram of the classes that changed and the ones next to them.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Bounds, Context, Div, Entity, Hsla, InteractiveElement, IntoElement, ParentElement,
    PathBuilder, Pixels, Render, ScrollHandle, SharedString, StatefulInteractiveElement, Styled, Subscription, Window,
    canvas, div, point, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use kw_app::api::{Failure, Look, Reply, Request};
use kw_core::classes::layout::{self, Gaps, Link, Picture, Size};
use kw_core::classes::{
    Change, ClassAnswer, ClassChange, ClassChanges, ClassName, ClassQuery, ClassReport, MOST_CLASSES, Place,
    RelationChange, RelationKind,
};
use kw_core::id::WorkspaceId;
use kw_core::source_control::Scope;

use crate::assets::{MINUS, PLUS};
use crate::link::{Shared, off_thread};
use crate::palette::search;
use crate::theme::{self, Palette};
use crate::tool::tool;

const MARGIN: f32 = 28.0;
const GAPS: Gaps = Gaps { boxes: 34.0, rows: 58.0, widest: 2400.0 };
const HEAD: f32 = 36.0;
const ROW: f32 = 17.0;
const NARROWEST: f32 = 130.0;
const BROADEST: f32 = 340.0;
/// About the width of a letter in the size of a member.
const LETTER: f32 = 6.3;
/// How far a line goes straight from its box.
const STUB: f32 = 16.0;
/// Members of a class before somebody asks for the others.
const MOST_ROWS: usize = 14;
const MOST_FOUND: usize = 12;
const ZOOMS: [f32; 6] = [0.4, 0.55, 0.7, 0.85, 1.0, 1.2];
/// Shortest time between two looks. After a slow one it is longer.
const PAUSE: Duration = Duration::from_secs(2);

pub enum ClassSignal {
    /// Somebody wants to see the lines of this. They count from zero.
    Open { path: PathBuf, line: u32, is_gone: bool },
}

impl gpui::EventEmitter<ClassSignal> for ClassView {}

/// A line of a box.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    text: String,
    change: Change,
    place: Option<Place>,
}

/// A class as it is drawn.
#[derive(Debug, Clone, PartialEq)]
struct Card {
    id: String,
    name: String,
    /// What kind of class it is, and where.
    about: String,
    change: Change,
    place: Option<Place>,
    rows: Vec<Row>,
    /// Members that are not in `rows`.
    more: usize,
    size: Size,
}

#[derive(Debug, Clone, PartialEq)]
struct Edge {
    points: Vec<layout::Point>,
    kind: RelationKind,
    change: Change,
    amount: Option<&'static str>,
}

struct Finder {
    input: Entity<InputState>,
    _typing: Subscription,
}

pub struct ClassView {
    workspace: WorkspaceId,
    scope: Scope,
    backend: Shared,
    report: Option<ClassReport>,
    /// Classes somebody picked, to see what is next to them.
    chosen: BTreeSet<String>,
    nearby: Option<ClassReport>,
    /// Classes that show all members.
    opened: HashSet<String>,
    cards: Vec<Card>,
    /// Their upper left corners.
    boxes: Vec<layout::Point>,
    edges: Rc<Vec<Edge>>,
    size: Size,
    names: Vec<ClassName>,
    finder: Option<Finder>,
    zoom: usize,
    scroll: ScrollHandle,
    is_asking: bool,
    /// Something changed after the question.
    is_outdated: bool,
    error: Option<String>,
}

fn is_changed(change: Change) -> bool {
    change != Change::Same
}

/// Changed members first. The others are only counted until somebody asks.
fn card(class: &ClassChange, shows_all: bool) -> Card {
    let own = &class.class;
    let row = |member: &kw_core::classes::MemberChange| Row {
        text: member.member.signature(),
        change: member.change,
        place: member.member.places.first().cloned(),
    };
    let is_shown = |change: Change| shows_all || is_changed(change) || class.change == Change::Same;
    let mut members: Vec<_> = class.members.iter().filter(|member| is_shown(member.change)).collect();
    if !shows_all {
        members.sort_by_key(|member| !is_changed(member.change));
        members.truncate(MOST_ROWS);
    }
    let rows: Vec<_> = members.into_iter().map(row).collect();
    let more = class.members.len() - rows.len();
    let place = own.places.first().cloned();
    let kind = own.kind.label();
    let space =
        class.moved_from.as_ref().map_or_else(|| own.space.clone(), |from| format!("{} \u{2190} {from}", own.space));
    let about =
        [kind.unwrap_or_default(), &space].into_iter().filter(|it| !it.is_empty()).collect::<Vec<_>>().join(" \u{b7} ");
    let letters = rows.iter().map(|row| row.text.chars().count() + 3).chain([own.name.chars().count() + 6]).max();
    #[expect(clippy::cast_precision_loss, reason = "names and members are few")]
    let (letters, lines) = (letters.unwrap_or(0) as f32, (rows.len() + usize::from(more > 0)) as f32);
    let body = if lines > 0.0 { lines * ROW + 8.0 } else { 0.0 };
    let size = Size { width: (letters * LETTER + 22.0).clamp(NARROWEST, BROADEST), height: HEAD + body };
    Card { id: own.id.clone(), name: own.name.clone(), about, change: class.change, place, rows, more, size }
}

/// The boxes and lines, and how large all of it is.
fn draw_up(changes: &ClassChanges, opened: &HashSet<String>) -> (Vec<Card>, Vec<layout::Point>, Vec<Edge>, Size) {
    let cards: Vec<_> = changes.classes.iter().map(|class| card(class, opened.contains(&class.class.id))).collect();
    let numbers: HashMap<_, _> = cards.iter().enumerate().map(|(at, card)| (card.id.as_str(), at)).collect();
    let ends =
        |it: &RelationChange| Some((*numbers.get(it.relation.from.as_str())?, *numbers.get(it.relation.to.as_str())?));
    let mut related: Vec<_> = changes.relations.iter().filter_map(|it| Some((it, ends(it)?))).collect();
    // What changed is drawn over the rest.
    related.sort_by_key(|(it, _)| is_changed(it.change));
    let is_upward = |kind| matches!(kind, RelationKind::Extends | RelationKind::Implements);
    let link = |(it, (from, to)): &(&RelationChange, (usize, usize))| Link {
        from: *from,
        to: *to,
        is_upward: is_upward(it.relation.kind),
    };
    let links: Vec<_> = related.iter().map(link).collect();
    let sizes: Vec<_> = cards.iter().map(|card| card.size).collect();
    let Picture { boxes, lines, size } = layout::arrange(&sizes, &links, GAPS);
    let edge = |((it, _), points): (&(&RelationChange, _), Vec<layout::Point>)| Edge {
        points: upright(points),
        kind: it.relation.kind,
        change: it.change,
        amount: it.relation.amount.map(kw_core::classes::Amount::label),
    };
    let edges = related.iter().zip(lines).map(edge).collect();
    (cards, boxes, edges, size)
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

fn color(change: Change, palette: &Palette) -> Hsla {
    match change {
        Change::Added => palette.added,
        Change::Removed => palette.removed,
        Change::Changed => palette.text,
        Change::Same => palette.faint,
    }
}

/// Each change has a sign, so that nobody needs to tell colors apart.
fn sign(change: Change) -> &'static str {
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

impl ClassView {
    pub fn new(workspace: WorkspaceId, scope: Scope, backend: Shared, cx: &mut Context<Self>) -> Self {
        let mut view = Self {
            workspace,
            scope,
            backend,
            report: None,
            chosen: BTreeSet::new(),
            nearby: None,
            opened: HashSet::new(),
            cards: Vec::new(),
            boxes: Vec::new(),
            edges: Rc::default(),
            size: Size::default(),
            names: Vec::new(),
            finder: None,
            zoom: 4,
            scroll: ScrollHandle::new(),
            is_asking: false,
            is_outdated: false,
            error: None,
        };
        view.refresh(cx);
        view
    }

    fn ask(
        &self,
        query: ClassQuery,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<ClassAnswer, Failure>, &mut Context<Self>) + 'static,
    ) {
        let (backend, workspace) = (self.backend.clone(), self.workspace.clone());
        let reply = off_thread(move || backend.request(Request::Look { workspace, look: Look::Classes { query } }));
        cx.spawn(async move |view, cx| {
            let Ok(reply) = reply.recv().await else { return };
            let _ = view.update(cx, |view, cx| match reply {
                Ok(Reply::Classes(answer)) => then(view, Ok(answer), cx),
                Ok(_) => {}
                Err(failure) => then(view, Err(failure), cx),
            });
        })
        .detach();
    }

    /// The files are others now.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        // One that is under way may have missed the last change, so it is followed by another.
        if std::mem::replace(&mut self.is_asking, true) {
            self.is_outdated = true;
            return;
        }
        let asked = Instant::now();
        self.ask(ClassQuery::Changes(self.scope.clone()), cx, move |view, answer, cx| {
            match answer {
                Ok(ClassAnswer::Report(report)) => {
                    view.error = None;
                    view.report = Some(*report);
                    view.arrange();
                    view.look_around(cx);
                }
                Ok(ClassAnswer::Names(_)) => {}
                Err(failure) => view.error = Some(failure.message),
            }
            cx.notify();
            // Reading takes several cores for a moment, so it rests while an agent keeps writing.
            let pause = PAUSE.max(asked.elapsed() * 5);
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(pause).await;
                let _ = view.update(cx, |view, cx| {
                    view.is_asking = false;
                    if std::mem::take(&mut view.is_outdated) {
                        view.refresh(cx);
                    }
                });
            })
            .detach();
        });
    }

    fn look_around(&mut self, cx: &mut Context<Self>) {
        if self.chosen.is_empty() {
            self.nearby = None;
            self.arrange();
            cx.notify();
            return;
        }
        let chosen = self.chosen.clone();
        self.ask(ClassQuery::Around(chosen.iter().cloned().collect()), cx, move |view, answer, cx| {
            // Somebody may have picked another one since.
            if view.chosen != chosen {
                return;
            }
            match answer {
                Ok(ClassAnswer::Report(report)) => view.nearby = Some(*report),
                Ok(ClassAnswer::Names(_)) => {}
                Err(failure) => view.error = Some(failure.message),
            }
            view.arrange();
            cx.notify();
        });
    }

    fn arrange(&mut self) {
        let mut changes = self.report.as_ref().map(|report| report.changes.clone()).unwrap_or_default();
        if let Some(nearby) = &self.nearby {
            changes.join(&nearby.changes);
        }
        let (cards, boxes, edges, size) = draw_up(&changes, &self.opened);
        self.cards = cards;
        self.boxes = boxes;
        self.edges = Rc::new(edges);
        self.size = size;
    }

    /// Shows what is next to a class, or no longer.
    pub fn choose(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.chosen.remove(id) {
            self.chosen.insert(id.to_owned());
        }
        self.look_around(cx);
    }

    fn open(place: Option<&Place>, change: Change, cx: &mut Context<Self>) {
        if let Some(place) = place {
            let (path, line) = (place.path.clone(), place.first.saturating_sub(1));
            cx.emit(ClassSignal::Open { path, line, is_gone: change == Change::Removed });
        }
    }

    fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.finder.take().is_some() {
            cx.notify();
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Find a class"));
        let typing = cx.subscribe_in(&input, window, |view, _, event, _, cx| match event {
            InputEvent::PressEnter { .. } => {
                if let Some(id) = view.found(cx).first().map(|name| name.id.clone()) {
                    view.pick(&id, cx);
                }
            }
            InputEvent::Change => cx.notify(),
            InputEvent::Focus | InputEvent::Blur => {}
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.finder = Some(Finder { input, _typing: typing });
        self.ask(ClassQuery::Names, cx, |view, answer, cx| {
            match answer {
                Ok(ClassAnswer::Names(names)) => view.names = names,
                Ok(ClassAnswer::Report(_)) => {}
                Err(failure) => view.error = Some(failure.message),
            }
            cx.notify();
        });
        cx.notify();
    }

    fn found(&self, cx: &App) -> Vec<&ClassName> {
        let Some(finder) = &self.finder else { return Vec::new() };
        let query = finder.input.read(cx).value();
        let found = search(&query, self.names.iter().map(|name| name.name.as_str()));
        found.into_iter().take(MOST_FOUND).map(|at| &self.names[at]).collect()
    }

    fn pick(&mut self, id: &str, cx: &mut Context<Self>) {
        self.finder = None;
        if self.chosen.insert(id.to_owned()) {
            self.look_around(cx);
        }
        cx.notify();
    }

    /// What stands in the toolbar of the view around it.
    pub fn controls(&self, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let changed = self.cards.iter().filter(|card| is_changed(card.change)).count();
        let count = match (changed, self.report.is_some()) {
            (_, false) => String::new(),
            (1, _) => "1 class changed".to_owned(),
            (count, _) => format!("{count} classes changed"),
        };
        let button = |id: &'static str, label: &'static str| {
            let button = div().id(id).flex_none().px(px(7.0)).py(px(2.0)).rounded(theme::ROUND).cursor_pointer();
            let button = button.text_color(palette.dim);
            button.hover(|style| style.text_color(palette.text)).child(label)
        };
        let zoom = |view: &mut Self, zoom: usize, cx: &mut Context<Self>| {
            view.zoom = zoom.min(ZOOMS.len() - 1);
            cx.notify();
        };
        let bar = div().flex().flex_1().items_center().gap(px(6.0)).child(div().flex_none().child(count));
        bar.child(div().flex_1())
            .when(!self.chosen.is_empty(), |bar| {
                bar.child(button("classes-only-changes", "Only changes").on_click(cx.listener(|view, _, _, cx| {
                    view.chosen.clear();
                    view.look_around(cx);
                })))
            })
            .child(
                button("classes-find", "Find class").on_click(cx.listener(|view, _, window, cx| view.find(window, cx))),
            )
            .child(tool("classes-smaller", MINUS, "Smaller", palette).on_click(cx.listener(move |view, _, _, cx| {
                zoom(view, view.zoom.saturating_sub(1), cx);
            })))
            .child(div().flex_none().text_color(palette.faint).child(format!("{:.0}%", ZOOMS[self.zoom] * 100.0)))
            .child(
                tool("classes-larger", PLUS, "Larger", palette)
                    .on_click(cx.listener(move |view, _, _, cx| zoom(view, view.zoom + 1, cx))),
            )
    }

    fn card(&self, at: usize, cx: &Context<Self>) -> AnyElement {
        let (card, corner, zoom) = (&self.cards[at], self.boxes[at], ZOOMS[self.zoom]);
        let palette = Palette::get(cx);
        let (id, change) = (card.id.clone(), card.change);
        let is_chosen = self.chosen.contains(&id);
        let ground = match change {
            Change::Added => palette.added_ground,
            Change::Removed => palette.removed_ground,
            Change::Changed => palette.selected,
            Change::Same => palette.panel,
        };
        let border = if is_changed(change) { color(change, &palette) } else { palette.line };
        let place = card.place.clone();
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
                .child("links")
        };
        let header = div()
            .id(SharedString::from(format!("class-{at}")))
            .h(px(HEAD * zoom))
            .flex()
            .flex_col()
            .justify_center()
            .px(px(8.0 * zoom))
            .bg(ground)
            .cursor_pointer()
            .hover(|style| style.bg(palette.hover))
            .on_click(cx.listener(move |view, _, _, cx| {
                // One that stayed the same has no lines to show.
                if is_changed(change) { Self::open(place.as_ref(), change, cx) } else { view.choose(&id, cx) }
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
                    .children((change != Change::Removed).then_some(links)),
            )
            .child(
                div()
                    .truncate()
                    .text_size(px(10.0 * zoom))
                    .line_height(px(12.0 * zoom))
                    .text_color(palette.dim)
                    .child(card.about.clone()),
            );
        let rows = card.rows.iter().enumerate().map(|(number, row)| {
            let (place, change) = (row.place.clone(), row.change);
            let ground = match change {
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
                .when_some(ground, |row, ground| row.bg(ground))
                .when(is_changed(change), |row| {
                    row.cursor_pointer()
                        .hover(|style| style.bg(palette.hover))
                        .on_click(cx.listener(move |_, _, _, cx| Self::open(place.as_ref(), change, cx)))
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
                .on_click(cx.listener(move |view, _, _, cx| {
                    view.opened.insert(id.clone());
                    view.arrange();
                    cx.notify();
                }))
                .child(format!("{} more", card.more))
        });
        div()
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
    fn is_near(&self, at: usize) -> bool {
        let (bounds, offset, zoom) = (self.scroll.bounds(), self.scroll.offset(), ZOOMS[self.zoom]);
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

    fn amounts(&self, palette: Palette) -> Vec<Div> {
        let zoom = ZOOMS[self.zoom];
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

    /// What the picture does not show, so that nobody takes it for everything.
    fn gaps(&self) -> Vec<String> {
        let reports = || [self.report.as_ref(), self.nearby.as_ref()].into_iter().flatten();
        let mut notes: Vec<_> = self.error.iter().map(|why| format!("This may be out of date: {why}")).collect();
        let hidden = reports().map(|report| report.hidden).max().unwrap_or(0);
        notes.extend((hidden > 0).then(|| format!("{hidden} more classes are not shown.")));
        let unread = reports().map(|report| report.unread).max().unwrap_or(0);
        notes.extend(
            (unread > 0).then(|| format!("{unread} files were not read, so lines to their classes are missing.")),
        );
        let list = |names: BTreeSet<&str>| {
            let more = names.len().saturating_sub(4);
            let list = names.into_iter().take(4).collect::<Vec<_>>().join(", ");
            if more > 0 { format!("{list} and {more} more") } else { list }
        };
        let broken: BTreeSet<_> = reports().flat_map(|report| report.broken.iter().map(String::as_str)).collect();
        notes.extend((!broken.is_empty()).then(|| format!("Could not be read completely: {}.", list(broken))));
        let open: BTreeSet<_> =
            reports().flat_map(|report| report.changes.unresolved.iter().map(|it| it.name.as_str())).collect();
        notes.extend(
            (!open.is_empty()).then(|| format!("No line is drawn for names that are not clear: {}.", list(open))),
        );
        notes
    }

    fn finder(&self, cx: &Context<Self>) -> Option<Div> {
        let (finder, palette) = (self.finder.as_ref()?, Palette::get(cx));
        let rows = self.found(cx).into_iter().enumerate().map(|(at, name)| {
            let id = name.id.clone();
            div()
                .id(SharedString::from(format!("found-{at}")))
                .flex()
                .gap(px(8.0))
                .px(px(10.0))
                .py(px(3.0))
                .cursor_pointer()
                .when(at == 0, |row| row.bg(palette.selected))
                .hover(|style| style.bg(palette.hover))
                .on_click(cx.listener(move |view, _, _, cx| view.pick(&id, cx)))
                .child(div().flex_none().child(name.name.clone()))
                .child(div().min_w_0().truncate().text_color(palette.faint).child(name.space.clone()))
        });
        let field = div().px(px(6.0)).py(px(3.0)).border_b_1().border_color(palette.line);
        let field = field.child(Input::new(&finder.input).appearance(false).bordered(false));
        let list = div().absolute().top(px(6.0)).right(px(12.0)).w(px(380.0)).occlude().text_size(theme::BODY);
        let list = list.bg(palette.panel).border_1().border_color(palette.line).rounded(theme::ROUND).overflow_hidden();
        Some(list.shadow_lg().child(field).children(rows))
    }
}

impl Render for ClassView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (palette, zoom) = (Palette::get(cx), ZOOMS[self.zoom]);
        let notes = self.gaps().into_iter().map(|note| {
            let strip = div().flex_none().px(px(12.0)).py(px(4.0)).text_size(theme::SMALL).text_color(palette.dim);
            strip.border_b_1().border_color(palette.line).child(note)
        });
        let empty = match (&self.report, &self.error) {
            (None, None) => Some("Reading the classes\u{2026}"),
            (None, Some(_)) => Some("The classes could not be read"),
            (Some(_), _) if self.cards.is_empty() => {
                Some("No class changed. Pick one with \u{201c}Find class\u{201d} to see what is around it.")
            }
            _ => None,
        };
        let content = if let Some(empty) = empty {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_color(palette.dim)
                .child(empty)
                .into_any_element()
        } else {
            let edges = self.edges.clone();
            let lines = move |bounds: Bounds<Pixels>, (): (), window: &mut Window, _: &mut App| {
                edges.iter().for_each(|edge| draw(edge, bounds.origin, zoom, &palette, window));
            };
            let near: Vec<_> = (0..self.cards.len()).filter(|at| self.is_near(*at)).collect();
            debug_assert!(near.len() <= MOST_CLASSES * 2, "both reports are limited");
            let sheet = div()
                .relative()
                .flex_none()
                .w(px((self.size.width + MARGIN * 2.0) * zoom))
                .h(px((self.size.height + MARGIN * 2.0) * zoom))
                .child(canvas(|_, _, _| (), lines).absolute().size_full())
                .children(near.into_iter().map(|at| self.card(at, cx)))
                .children(self.amounts(palette));
            let sheet = div().id("classes").size_full().overflow_scroll().track_scroll(&self.scroll).child(sheet);
            sheet.into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .children(notes)
            .child(div().relative().flex_1().min_h_0().child(content).children(self.finder(cx)))
    }
}

#[cfg(test)]
mod tests {
    use kw_core::classes::{Class, ClassKind, Member, MemberChange, MemberKind, Visibility};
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

    fn member(name: &str, change: Change) -> MemberChange {
        let member = Member {
            name: name.into(),
            kind: MemberKind::Field,
            of: Some("int".into()),
            parameters: None,
            from: None,
            visibility: Visibility::Public,
            is_static: false,
            is_abstract: false,
            places: vec![],
            text: 1,
        };
        MemberChange { member, change, before: None }
    }

    fn class(change: Change, members: Vec<MemberChange>) -> ClassChange {
        let class = Class {
            id: "shop/Order".into(),
            name: "Order".into(),
            space: "shop".into(),
            kind: ClassKind::Class,
            places: vec![],
            members: vec![],
            outside: vec![],
            outline: 1,
        };
        ClassChange { class, change, moved_from: None, members, has_other_outline: false }
    }

    #[test]
    fn given_changed_class_when_drawing_it_then_only_its_changes_are_listed_until_somebody_asks() {
        // Given
        let members = vec![member("id", Change::Same), member("total", Change::Added), member("old", Change::Removed)];
        let class = class(Change::Changed, members);

        // When
        let (few, all) = (card(&class, false), card(&class, true));

        // Then
        let texts = |card: &Card| card.rows.iter().map(|row| row.text.clone()).collect::<Vec<_>>();
        assert_eq!((texts(&few), few.more), (vec!["total: int".to_owned(), "old: int".to_owned()], 1));
        assert_eq!((texts(&all), all.more), (vec!["id: int".into(), "total: int".into(), "old: int".into()], 0));
        assert!(all.size.height > HEAD);
    }

    #[test]
    fn given_class_with_very_many_members_when_drawing_it_then_the_rest_is_counted() {
        // Given
        let members = (0..100).map(|at| member(&format!("field_{at}"), Change::Added)).collect();

        // When
        let card = card(&class(Change::Added, members), false);

        // Then
        assert_eq!((card.rows.len(), card.more), (MOST_ROWS, 100 - MOST_ROWS));
    }
}
