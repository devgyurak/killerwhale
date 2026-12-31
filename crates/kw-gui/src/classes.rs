//! Changes class by class: a diagram of the classes that changed and the ones next to them.

use std::collections::{BTreeSet, HashSet};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    App, AppContext, Context, Div, Entity, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_component::input::{Input, InputEvent, InputState};
use kw_app::api::{Failure, Look, Reply, Request};
use kw_core::classes::layout::Size;
use kw_core::classes::{
    Change, ClassAnswer, ClassChange, ClassChanges, ClassName, ClassQuery, ClassReport, MOST_CLASSES, Place, Relation,
    RelationChange,
};
use kw_core::id::WorkspaceId;
use kw_core::source_control::Scope;

use crate::diagram::{Card, Clicked, Drawing, Line, Row, is_changed};
use crate::ground::Ground;
use crate::link::{Shared, off_thread};
use crate::palette::search;
use crate::theme::{self, Palette};
use crate::words::Hinted;

/// Members of a class before somebody asks for the others.
const MOST_ROWS: usize = 14;
const MOST_FOUND: usize = 12;
/// Shortest time between two looks. After a slow one it is longer.
const PAUSE: Duration = Duration::from_secs(2);

pub enum ClassSignal {
    /// Somebody wants to see the lines of this. They count from zero.
    Open { path: PathBuf, line: u32, is_gone: bool },
}

impl gpui::EventEmitter<ClassSignal> for ClassView {}

struct Finder {
    input: Entity<InputState>,
    _typing: Subscription,
}

pub struct ClassView {
    workspace: WorkspaceId,
    scope: Scope,
    /// Only changes in these files, such as the conflict comparison's fixed file set.
    only: Option<BTreeSet<PathBuf>>,
    backend: Shared,
    report: Option<ClassReport>,
    /// Classes somebody picked, to see what is next to them.
    chosen: BTreeSet<String>,
    nearby: Option<ClassReport>,
    /// Classes that show all members.
    opened: HashSet<String>,
    drawing: Drawing,
    names: Vec<ClassName>,
    finder: Option<Finder>,
    ground: Ground,
    is_asking: bool,
    /// The answer arrived and the view rests before asking again.
    is_resting: bool,
    /// Invalidates a rest that a newer fixed file set bypassed.
    rest_token: u64,
    /// A newer fixed file set supersedes an answer still on its way.
    generation: u64,
    /// Something changed after the question.
    is_outdated: bool,
    error: Option<String>,
}

/// Changed members first. The others are only counted until somebody asks.
fn card(class: &ClassChange, shows_all: bool) -> Card {
    let own = &class.class;
    let row = |member: &kw_core::classes::MemberChange| Row {
        text: member.member.signature(),
        change: member.change,
        place: member.member.places.first().cloned(),
        by: Vec::new(),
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
    let (id, name, change) = (own.id.clone(), own.name.clone(), class.change);
    Card { id, name, about, change, place, by: Vec::new(), rows, more, size: Size::default() }.sized()
}

/// What a picture of these reports leaves out. `hidden` classes are too many for it.
pub(crate) fn gaps_of(reports: &[&ClassReport], hidden: usize) -> Vec<String> {
    let mut notes = Vec::new();
    notes.extend((hidden > 0).then(|| t!("{count} more classes are not shown.", count = hidden)));
    let unread = reports.iter().map(|report| report.unread).max().unwrap_or(0);
    notes.extend(
        (unread > 0).then(|| t!("{count} files were not read, so lines to their classes are missing.", count = unread)),
    );
    let list = |names: BTreeSet<&str>| {
        let more = names.len().saturating_sub(4);
        let list = names.into_iter().take(4).collect::<Vec<_>>().join(", ");
        if more > 0 { t!("{list} and {count} more", list = list, count = more) } else { list }
    };
    let broken: BTreeSet<_> = reports.iter().flat_map(|report| report.broken.iter().map(String::as_str)).collect();
    notes.extend((!broken.is_empty()).then(|| t!("Could not be read completely: {list}.", list = list(broken))));
    let open = reports.iter().flat_map(|report| report.changes.unresolved.iter().map(|it| it.name.as_str()));
    let open: BTreeSet<_> = open.collect();
    notes.extend(
        (!open.is_empty()).then(|| t!("No line is drawn for names that are not clear: {list}.", list = list(open))),
    );
    notes
}

fn draw_up(changes: &ClassChanges, opened: &HashSet<String>) -> Drawing {
    let cards = changes.classes.iter().map(|class| card(class, opened.contains(&class.class.id))).collect();
    let line = |it: &RelationChange| {
        let Relation { from, to, kind, amount, .. } = it.relation.clone();
        Line { from, to, kind, change: it.change, amount }
    };
    Drawing::new(cards, &changes.relations.iter().map(line).collect::<Vec<_>>())
}

impl ClassView {
    pub fn new(
        workspace: WorkspaceId,
        scope: Scope,
        only: Option<BTreeSet<PathBuf>>,
        backend: Shared,
        ground: Ground,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self {
            workspace,
            scope,
            only,
            backend,
            report: None,
            chosen: BTreeSet::new(),
            nearby: None,
            opened: HashSet::new(),
            drawing: Drawing::default(),
            names: Vec::new(),
            finder: None,
            ground,
            is_asking: false,
            is_resting: false,
            rest_token: 0,
            generation: 0,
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

    /// A conflict comparison's fixed file set gained another name.
    pub fn set_only(&mut self, paths: BTreeSet<PathBuf>, cx: &mut Context<Self>) {
        if self.only.as_ref() == Some(&paths) {
            return;
        }
        self.only = Some(paths);
        self.generation = self.generation.wrapping_add(1);
        self.nearby = None;
        self.arrange();
        cx.notify();
        self.refresh_now(cx);
    }

    /// The files are others now.
    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        self.refresh_after_rest(false, cx);
    }

    /// A widened fixed set is asked for at once, even during the rest after an answer.
    fn refresh_now(&mut self, cx: &mut Context<Self>) {
        self.refresh_after_rest(true, cx);
    }

    fn refresh_after_rest(&mut self, now: bool, cx: &mut Context<Self>) {
        if self.is_asking {
            if now && self.is_resting {
                self.rest_token = self.rest_token.wrapping_add(1);
                self.is_asking = false;
                self.is_resting = false;
                self.is_outdated = false;
            } else {
                self.is_outdated = true;
                return;
            }
        }
        self.is_asking = true;
        self.is_resting = false;
        let asked = Instant::now();
        let generation = self.generation;
        let query = match &self.only {
            Some(paths) => ClassQuery::ChangesIn { scope: self.scope.clone(), paths: paths.iter().cloned().collect() },
            None => ClassQuery::Changes(self.scope.clone()),
        };
        self.ask(query, cx, move |view, answer, cx| {
            if view.generation != generation {
                view.is_asking = false;
                view.is_resting = false;
                view.is_outdated = false;
                view.refresh(cx);
                cx.notify();
                return;
            }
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
            let token = view.rest_token.wrapping_add(1);
            view.rest_token = token;
            view.is_resting = true;
            cx.spawn(async move |view, cx| {
                cx.background_executor().timer(pause).await;
                let _ = view.update(cx, |view, cx| {
                    if view.rest_token != token {
                        return;
                    }
                    view.is_asking = false;
                    view.is_resting = false;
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
        let generation = self.generation;
        self.ask(ClassQuery::Around(chosen.iter().cloned().collect()), cx, move |view, answer, cx| {
            // Somebody may have picked another one since.
            if view.chosen != chosen || view.generation != generation {
                return;
            }
            match answer {
                Ok(ClassAnswer::Report(mut report)) => {
                    if let Some(only) = &view.only {
                        report.changes.keep_places(only);
                    }
                    view.nearby = Some(*report);
                }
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
        self.drawing = draw_up(&changes, &self.opened);
    }

    fn find(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.only.is_some() {
            return;
        }
        if self.finder.take().is_some() {
            cx.notify();
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).hinted(later!("Find a class"), window, cx));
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
        let changed = self.drawing.cards.iter().filter(|card| is_changed(card.change)).count();
        let count = match (changed, self.report.is_some()) {
            (_, false) => String::new(),
            (count, _) => tn!(count, "{count} class changed", "{count} classes changed"),
        };
        let button = |id: &'static str, label: &'static str| {
            let button = div().id(id).flex_none().px(px(7.0)).py(px(2.0)).rounded(theme::ROUND).cursor_pointer();
            let button = button.text_color(palette.dim);
            button.hover(|style| style.text_color(palette.text)).child(label)
        };
        let bar = div().flex().flex_1().items_center().gap(px(6.0)).child(div().flex_none().child(count));
        bar.child(div().flex_1())
            .when(!self.chosen.is_empty(), |bar| {
                bar.child(button("classes-only-changes", t!("Only changes")).on_click(cx.listener(|view, _, _, cx| {
                    view.chosen.clear();
                    view.look_around(cx);
                })))
            })
            .when(self.only.is_none(), |bar| {
                bar.child(
                    button("classes-find", t!("Find class"))
                        .on_click(cx.listener(|view, _, window, cx| view.find(window, cx))),
                )
            })
    }

    /// What the picture does not show, so that nobody takes it for everything.
    fn gaps(&self) -> Vec<String> {
        let reports: Vec<_> = [self.report.as_ref(), self.nearby.as_ref()].into_iter().flatten().collect();
        let mut notes: Vec<_> = self.error.iter().map(|why| t!("This may be out of date: {why}", why = why)).collect();
        let hidden = reports.iter().map(|report| report.hidden as usize).max().unwrap_or(0);
        notes.extend(gaps_of(&reports, hidden));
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

impl Clicked for ClassView {
    const HAS_LINKS: bool = true;

    fn open(&mut self, _: Option<&WorkspaceId>, place: Option<&Place>, change: Change, cx: &mut Context<Self>) {
        if let Some(place) = place {
            let (path, line) = (place.path.clone(), place.first.saturating_sub(1));
            cx.emit(ClassSignal::Open { path, line, is_gone: change == Change::Removed });
        }
    }

    fn choose(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.chosen.remove(id) {
            self.chosen.insert(id.to_owned());
        }
        self.look_around(cx);
    }

    fn show_all_members(&mut self, id: &str, cx: &mut Context<Self>) {
        self.opened.insert(id.to_owned());
        self.arrange();
        cx.notify();
    }
}

impl Render for ClassView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let notes = self.gaps().into_iter().map(|note| {
            let strip = div().flex_none().px(px(12.0)).py(px(4.0)).text_size(theme::SMALL).text_color(palette.dim);
            strip.border_b_1().border_color(palette.line).child(note)
        });
        let empty = match (&self.report, &self.error) {
            (None, None) => Some(t!("Reading the classes\u{2026}")),
            (None, Some(_)) => Some(t!("The classes could not be read")),
            (Some(_), _) if self.drawing.cards.is_empty() && self.only.is_some() => {
                Some(t!("No class changed in the conflicting files."))
            }
            (Some(_), _) if self.drawing.cards.is_empty() => {
                Some(t!("No class changed. Pick one with \u{201c}Find class\u{201d} to see what is around it."))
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
            debug_assert!(self.drawing.cards.len() <= MOST_CLASSES * 2, "both reports are limited");
            self.drawing.show(&self.ground, |id| self.chosen.contains(id), cx)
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
    use super::*;
    use kw_core::classes::{Class, ClassKind, Member, MemberChange, MemberKind, Visibility};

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
        ClassChange { class, change, origin: None, moved_from: None, members, has_other_outline: false }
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
        assert!(all.size.height > 36.0);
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
