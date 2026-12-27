//! Remarks about changed lines: written below the line, listed above the changes, and sent to an agent.

use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, InteractiveElement,
    IntoElement, MouseButton, ParentElement, SharedString, Stateful, StatefulInteractiveElement, Styled, Subscription,
    Window, div, px,
};
use gpui_component::input::{Enter, Escape, InputEvent, Textarea, TextareaState};
use kw_app::api::{Failure, FailureKind, Request};
use kw_core::agent::Activity;
use kw_core::id::{AgentId, WorkspaceId};
use kw_core::notes::{Note, describe};

use crate::assets::arrow;
use crate::link::off_thread;
use crate::shell::StartWithNotes;
use crate::store::Store;
use crate::theme::{self, Palette, dp};
use crate::words::Hinted;

/// Letters of a task that fit on a button.
const TASK: usize = 28;

pub enum NotesSignal {
    /// The lines have other heights now.
    Resized,
    /// Show this line of a file.
    Go(PathBuf, u32),
}

/// Lines of the version in the working tree, counted from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Lines {
    path: PathBuf,
    /// Where the user began, which may be below where they are.
    from: u32,
    to: u32,
}

impl Lines {
    fn range(&self) -> RangeInclusive<u32> {
        self.from.min(self.to)..=self.from.max(self.to)
    }
}

struct Draft {
    lines: Lines,
    /// The note that is rewritten.
    replaces: Option<Note>,
    input: Entity<TextareaState>,
    _typing: Subscription,
}

pub struct Notes {
    store: Entity<Store>,
    workspace: WorkspaceId,
    /// Has the focus again when the field is closed.
    home: FocusHandle,
    /// Lines the mouse is dragged over.
    picking: Option<Lines>,
    draft: Option<Draft>,
    /// What the list of lines was drawn with.
    known: Vec<Note>,
    /// Not sent a second time while the first is on its way.
    sending: Vec<Note>,
    is_folded: bool,
    /// The user has to say it twice.
    is_clearing: bool,
    error: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<NotesSignal> for Notes {}

fn place(note: &Note) -> String {
    let name = note.path.file_name().unwrap_or_default().to_string_lossy();
    if note.first == note.last {
        format!("{name}:{}", note.last)
    } else {
        format!("{name}:{}\u{2013}{}", note.first, note.last)
    }
}

impl Notes {
    pub fn new(workspace: WorkspaceId, store: Entity<Store>, home: FocusHandle, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&store, |notes, _, cx| notes.follow(cx)),
            // A view can be closed with something in its field.
            cx.on_release(|notes, cx| notes.keep_draft(cx)),
        ];
        let known = store.read(cx).notes(&workspace).to_vec();
        Self {
            store,
            workspace,
            home,
            picking: None,
            draft: None,
            known,
            sending: Vec::new(),
            is_folded: false,
            is_clearing: false,
            error: None,
            _subscriptions: subscriptions,
        }
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let now = self.store.read(cx).notes(&self.workspace);
        if now != self.known {
            self.known = now.to_vec();
            self.is_clearing = false;
            cx.emit(NotesSignal::Resized);
        }
        cx.notify();
    }

    fn change(&self, cx: &mut App, change: impl FnOnce(&mut Vec<Note>)) {
        self.store.update(cx, |store, cx| store.change_notes(&self.workspace, change, cx));
    }

    /// The mouse went down beside a line.
    pub fn pick(&mut self, path: &Path, line: u32, cx: &mut Context<Self>) {
        self.picking = Some(Lines { path: path.to_owned(), from: line, to: line });
        cx.notify();
    }

    /// The mouse is over this line, with its button down.
    pub fn extend(&mut self, path: &Path, line: u32, cx: &mut Context<Self>) {
        if let Some(lines) = self.picking.as_mut().filter(|lines| lines.path == path && lines.to != line) {
            lines.to = line;
            cx.notify();
        }
    }

    /// The mouse went up somewhere.
    pub fn picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(lines) = self.picking.take() {
            self.write(lines, None, window, cx);
        }
    }

    pub fn write_at(&mut self, path: &Path, line: u32, window: &mut Window, cx: &mut Context<Self>) {
        self.write(Lines { path: path.to_owned(), from: line, to: line }, None, window, cx);
    }

    fn write(&mut self, lines: Lines, replaces: Option<Note>, window: &mut Window, cx: &mut Context<Self>) {
        // What is in the field was not cancelled.
        self.keep_draft(cx);
        let text = replaces.as_ref().map(|note| note.text.clone()).unwrap_or_default();
        let input = cx.new(|cx| {
            let input = TextareaState::new(window, cx).auto_grow(2, 12);
            input.default_value(text).hinted(later!("What should change here?"), window, cx)
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        // The field grows with its text.
        let typing = cx.subscribe(&input, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.emit(NotesSignal::Resized);
            }
        });
        self.draft = Some(Draft { lines, replaces, input, _typing: typing });
        cx.emit(NotesSignal::Resized);
        cx.notify();
    }

    /// Makes a note of what is in the field, if there is something.
    pub fn keep_draft(&mut self, cx: &mut App) {
        let Some(draft) = self.draft.take() else { return };
        let text = draft.input.read(cx).value().trim().to_owned();
        if text.is_empty() {
            return;
        }
        let (first, last) = draft.lines.range().into_inner();
        let note = Note { path: draft.lines.path, first, last, text };
        self.change(cx, |notes| match notes.iter_mut().find(|old| Some(&**old) == draft.replaces.as_ref()) {
            Some(old) => *old = note,
            None => notes.push(note),
        });
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keep_draft(cx);
        self.cancel(window, cx);
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = None;
        self.home.focus(window, cx);
        cx.emit(NotesSignal::Resized);
        cx.notify();
    }

    fn unsent(&self) -> Vec<Note> {
        self.known.iter().filter(|note| !self.sending.contains(note)).cloned().collect()
    }

    fn send(&mut self, agent: AgentId, cx: &mut Context<Self>) {
        let notes = self.unsent();
        if notes.is_empty() {
            return;
        }
        self.error = None;
        self.sending.extend(notes.iter().cloned());
        let backend = self.store.read(cx).backend().clone();
        let request = Request::PromptAgent { agent, text: describe(&notes), unsure: false, is_review: true };
        let reply = off_thread(move || backend.request(request));
        cx.spawn(async move |view, cx| {
            let gone = || Err(Failure::new(FailureKind::Unavailable, t!("the request was cut off")));
            let reply = reply.recv().await.unwrap_or_else(|_| gone());
            let _ = view.update(cx, |view, cx| {
                view.sending.retain(|note| !notes.contains(note));
                match reply {
                    // One that was rewritten meanwhile is another note.
                    Ok(_) => view.change(cx, |all| all.retain(|note| !notes.contains(note))),
                    Err(failure) => view.error = Some(failure.message),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Is something said about this line, or about to be?
    pub fn marks(&self, path: &Path, line: u32) -> bool {
        let has = |lines: &Lines| lines.path == path && lines.range().contains(&line);
        self.picking.as_ref().is_some_and(has)
            || self.draft.as_ref().is_some_and(|draft| has(&draft.lines))
            || self.known.iter().any(|note| note.path == path && (note.first..=note.last).contains(&line))
    }

    fn button(id: impl Into<SharedString>, label: impl Into<SharedString>, palette: Palette) -> Stateful<Div> {
        div()
            .id(id.into())
            .flex_none()
            .px(dp(7.0))
            .py(px(1.0))
            .cursor_pointer()
            .text_color(palette.dim)
            .hover(|style| style.text_color(palette.text))
            .child(label.into())
    }

    fn remove(note: Note, cx: &Context<Self>) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
        cx.listener(move |view, _, _, cx| {
            view.change(cx, |all| {
                if let Some(at) = all.iter().position(|own| *own == note) {
                    all.remove(at);
                }
            });
        })
    }

    /// What stands below a line.
    pub fn below(&self, path: &Path, line: u32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let palette = Palette::get(cx);
        let frame = || {
            let card = div().w_full().max_w(dp(640.0)).border_l_2().border_color(palette.text).bg(palette.panel);
            card.px(dp(10.0)).py(dp(6.0)).text_size(theme::BODY).text_color(palette.text)
        };
        let row =
            |card: AnyElement| div().w_full().pl(dp(56.0)).pr(dp(12.0)).py(dp(3.0)).child(card).into_any_element();
        let is_here = |note: &&Note| note.path == path && note.last == line;
        let replaced = self.draft.as_ref().and_then(|draft| draft.replaces.as_ref());
        let shown = self.known.iter().enumerate().filter(|(_, note)| is_here(note) && Some(*note) != replaced);
        let mut cards: Vec<_> = shown
            .map(|(at, note)| {
                let is_sending = self.sending.contains(note);
                let own = note.clone();
                let edit = cx.listener(move |view, _, window, cx| {
                    let lines = Lines { path: own.path.clone(), from: own.first, to: own.last };
                    view.write(lines, Some(own.clone()), window, cx);
                });
                let state = if is_sending { t!("Sending\u{2026}").to_owned() } else { place(note) };
                let foot = div().flex().items_center().text_size(theme::SMALL).text_color(palette.faint);
                let foot = foot.child(div().flex_1().child(state)).when(!is_sending, |foot| {
                    let remove = Self::button(format!("note-remove-{at}"), t!("Remove"), palette);
                    foot.child(Self::button(format!("note-edit-{at}"), t!("Edit"), palette).on_click(edit))
                        .child(remove.on_click(Self::remove(note.clone(), cx)))
                });
                row(frame().child(div().child(note.text.clone())).child(foot).into_any_element())
            })
            .collect();
        if let Some(draft) =
            self.draft.as_ref().filter(|draft| draft.lines.path == path && *draft.lines.range().end() == line)
        {
            let (first, last) = draft.lines.range().into_inner();
            let lines = if first == last {
                t!("Line {last}", last = last)
            } else {
                t!("Lines {first}\u{2013}{last}", first = first, last = last)
            };
            let foot = div().flex().items_center().text_size(theme::SMALL).text_color(palette.faint);
            let foot = foot
                .child(div().flex_1().child(lines))
                .child(
                    Self::button("note-cancel", t!("Cancel"), palette)
                        .on_click(cx.listener(|view, _, window, cx| view.cancel(window, cx))),
                )
                .child(
                    Self::button("note-save", t!("Save"), palette)
                        .on_click(cx.listener(|view, _, window, cx| view.save(window, cx))),
                );
            let field = frame()
                .capture_action(cx.listener(|view, enter: &Enter, window, cx| {
                    if !enter.shift {
                        cx.stop_propagation();
                        view.save(window, cx);
                    }
                }))
                .capture_action(cx.listener(|view, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    view.cancel(window, cx);
                }))
                // Selecting text in the field is not picking lines.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(Textarea::new(&draft.input).appearance(false).bordered(false));
            cards.push(row(field.child(foot).into_any_element()));
        }
        cards
    }

    /// All notes and what can be done with them. None when there are none.
    pub fn shelf(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.known.is_empty() {
            return None;
        }
        let palette = Palette::get(cx);
        let count = tn!(self.known.len(), "{count} note", "{count} notes");
        let has_unsent = self.known.iter().any(|note| !self.sending.contains(note));
        let agents = self.store.read(cx).agents_in(&self.workspace).filter(|agent| agent.session.is_some());
        let targets: Vec<_> = agents
            .map(|agent| {
                let is_waiting = matches!(agent.status.activity, Activity::NeedsYou(_));
                let task = agent.task.as_deref().unwrap_or_default();
                let short: String = task.chars().take(TASK).collect();
                let more = if short.len() < task.len() { "\u{2026}" } else { "" };
                let of = if short.is_empty() { String::new() } else { format!(" \u{b7} {short}{more}") };
                (agent.id.clone(), format!("{}{of}", agent.kind.label()), is_waiting)
            })
            .collect();
        let targets = targets.into_iter().map(|(id, name, is_waiting)| {
            let button = div().id(SharedString::from(format!("send-{id}"))).flex_none().px(dp(8.0)).py(px(1.0));
            let button = button.border_1().rounded(theme::ROUND).border_color(palette.line);
            // It would be taken for the answer to its question.
            if is_waiting || !has_unsent {
                let text = if is_waiting { t!("{name} needs an answer first", name = name) } else { name };
                return button.text_color(palette.faint).child(text);
            }
            button
                .text_color(palette.text)
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .on_click(cx.listener(move |view, _, _, cx| view.send(id.clone(), cx)))
                .child(t!("Send to {name}", name = name))
        });
        let fold = Self::button("notes-fold", "", palette).px_0().flex().items_center().gap(dp(6.0));
        let fold = fold.child(arrow(!self.is_folded, dp(12.0), palette.dim)).child(count.clone());
        let fold = fold.on_click(cx.listener(|view, _, _, cx| {
            view.is_folded = !view.is_folded;
            cx.notify();
        }));
        let start = Self::button("notes-start", t!("Start an agent\u{2026}"), palette);
        let start = start.on_click(|_, window, cx| window.dispatch_action(Box::new(StartWithNotes), cx));
        // It would get those that are on their way to another one as well.
        let start = self.sending.is_empty().then_some(start);
        let copy = Self::button("notes-copy", t!("Copy"), palette).on_click(cx.listener(|view, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(describe(&view.known)));
        }));
        let clear = if self.is_clearing { t!("Remove {notes}?", notes = count) } else { t!("Clear").to_owned() };
        let clear = Self::button("notes-clear", clear, palette);
        let clear = clear.when(self.is_clearing, |button| button.text_color(palette.danger));
        let clear = clear.on_click(cx.listener(|view, _, _, cx| {
            if !std::mem::replace(&mut view.is_clearing, true) {
                cx.notify();
                return;
            }
            view.is_clearing = false;
            let sending = view.sending.clone();
            view.change(cx, |all| all.retain(|note| sending.contains(note)));
        }));
        let bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(dp(6.0))
            .text_size(theme::SMALL)
            .child(fold)
            .children(targets)
            .children(start);
        let bar = bar.child(div().flex_1()).child(copy).child(clear);
        let rows = self.known.iter().enumerate().filter(|_| !self.is_folded).map(|(at, note)| {
            let (path, line) = (note.path.clone(), note.last);
            let text = note.text.lines().next().unwrap_or_default().to_owned();
            div()
                .id(("note", at))
                .flex()
                .gap(dp(10.0))
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(NotesSignal::Go(path.clone(), line))))
                .child(div().flex_none().text_color(palette.dim).child(place(note)))
                .child(div().min_w_0().truncate().child(text))
        });
        let rows = div().id("notes").max_h(dp(110.0)).overflow_y_scroll().children(rows);
        let error =
            self.error.as_ref().map(|why| div().text_color(palette.danger).child(t!("Not sent: {why}", why = why)));
        let shelf = div().flex_none().flex().flex_col().gap(dp(4.0)).px(dp(12.0)).py(dp(6.0)).text_size(theme::BODY);
        Some(shelf.border_b_1().border_color(palette.line).child(bar).children(error).child(rows))
    }
}
