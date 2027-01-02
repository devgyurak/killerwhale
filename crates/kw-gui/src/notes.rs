//! Remarks about changed lines: chosen like on GitHub, written in a framed card, listed above the changes, and sent to
//! an agent.

use std::collections::HashMap;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, ClipboardItem, Context, Div, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement, IntoElement, KeyDownEvent, MouseButton, ParentElement, SharedString, Stateful,
    StatefulInteractiveElement, Styled, Subscription, Window, div, px,
};
use gpui_base::actions::{SelectDown, SelectUp};
use gpui_component::input::{Enter, Escape, IndentInline, InputEvent, OutdentInline, Textarea, TextareaState};
use kw_core::agent::{Activity, may_be_asking};
use kw_core::diff::Text;
use kw_core::id::{AgentId, WorkspaceId};
use kw_core::notes::{Commentable, Note, clamp_focus_line, describe, order_lines, remap_lines, step_line};

use crate::assets::arrow;
use crate::shell::StartWithNotes;
use crate::store::{NoteId, Store};
use crate::theme::{self, Palette, dp};
use crate::words::Hinted;

/// Letters of a task that fit on a button.
const TASK: usize = 28;
/// One frame of dragging at the edge of the view.
pub(crate) const FRAME: Duration = Duration::from_millis(16);
const SCROLL_EDGE: f32 = 24.0;
const SCROLL_MIN: f32 = 4.0;
const SCROLL_MAX: f32 = 32.0;
const SCROLL_ACCELERATION: f32 = 0.6;
const SCROLL_REFERENCE_MS: f32 = 1000.0 / 60.0;
const SCROLL_LONGEST_FRAME_MS: f32 = 50.0;

pub enum NotesSignal {
    /// The lines have other heights now.
    Resized,
    /// The field closed without a window, so the review takes the keyboard again.
    Refocus,
    /// Show this line of a file.
    Go(PathBuf, u32),
}

/// How far a drag at the edge of the view scrolls in one frame, with Orca's `getDragAutoScrollStepPx`.
pub fn drag_scroll_step(top: f32, bottom: f32, pointer: f32, frame_ms: f32) -> f32 {
    let top_edge = top + SCROLL_EDGE;
    let bottom_edge = bottom - SCROLL_EDGE;
    let overshoot = if pointer < top_edge {
        pointer - top_edge
    } else if pointer > bottom_edge {
        pointer - bottom_edge
    } else {
        0.0
    };
    if overshoot == 0.0 {
        return 0.0;
    }
    let speed = (SCROLL_MIN + overshoot.abs() * SCROLL_ACCELERATION).min(SCROLL_MAX);
    overshoot.signum() * speed * (frame_ms.min(SCROLL_LONGEST_FRAME_MS) / SCROLL_REFERENCE_MS)
}

/// Lines of the version in the working tree, counted from 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Lines {
    pub(crate) path: PathBuf,
    /// Where the user began, which may be below where they are.
    pub(crate) from: u32,
    pub(crate) to: u32,
}

impl Lines {
    fn range(&self) -> RangeInclusive<u32> {
        self.from.min(self.to)..=self.from.max(self.to)
    }

    fn ordered(&self) -> (u32, u32) {
        order_lines(self.from, self.to)
    }
}

#[derive(Clone, PartialEq, Eq)]
enum DraftButton {
    Cancel,
    Collect,
    Send,
    StartAgent,
    KeepWriting,
    Discard,
    Agent(AgentId),
    Back,
}

struct Draft {
    lines: Lines,
    available: Commentable,
    /// The note that is rewritten, and its id.
    replaces: Option<(NoteId, Note)>,
    input: Entity<TextareaState>,
    initial: String,
    /// The user has to say it twice.
    confirm: bool,
    /// The version of the note being edited when the field opened.
    start_revision: Option<u64>,
    /// Which action the keyboard is on.
    button: Option<DraftButton>,
    /// With several agents, which one is being chosen.
    choosing_agent: bool,
    _typing: Subscription,
}

impl Draft {
    fn is_dirty(&self, cx: &App) -> bool {
        let text = self.input.read(cx).value().trim() != self.initial.trim();
        let lines = self.replaces.as_ref().is_some_and(|(_, note)| {
            let (first, last) = self.lines.ordered();
            note.path != self.lines.path || note.first != first || note.last != last
        });
        text || lines
    }

    fn text(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }
}

struct Target {
    id: AgentId,
    /// The kind of agent, for buttons.
    short: String,
    /// The kind and task, where several must be told apart.
    name: String,
    reason: Option<String>,
}

pub struct Notes {
    store: Entity<Store>,
    workspace: WorkspaceId,
    /// Has the focus again when the field is closed.
    home: FocusHandle,
    /// Lines the mouse is dragged over.
    picking: Option<Lines>,
    /// Which lines can take notes in the file being dragged over.
    picking_available: Commentable,
    /// The field was extended by Shift and takes the keyboard back when the button goes up.
    refocus: bool,
    draft: Option<Draft>,
    /// What the list of lines was drawn with.
    known: Vec<Note>,
    known_ids: Vec<NoteId>,
    /// Notes whose last line is this one, for drawing them below it.
    ending: HashMap<PathBuf, HashMap<u32, Vec<usize>>>,
    /// The note under the mouse, whose lines stand out.
    hovered: Option<(NoteId, PathBuf, u32, u32)>,
    is_folded: bool,
    /// The user has to say it twice.
    is_clearing: bool,
    /// With several agents, which one the shelf is choosing.
    shelf_choosing: bool,
    /// The open note waits for its row to be verified again; its text stays, but it cannot be saved or sent yet.
    draft_held: bool,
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

/// Where a note belongs, or that it is on its way, and whether its lines could not be looked at again.
fn state_of(note: &Note, is_sending: bool) -> String {
    let state = if is_sending { t!("Sending\u{2026}").to_owned() } else { place(note) };
    if note.unverified { format!("{state} · {}", t!("Not checked")) } else { state }
}

fn lines_label(lines: &Lines) -> String {
    let (first, last) = lines.ordered();
    if first == last {
        t!("Line {last}", last = last)
    } else {
        t!("Lines {first}\u{2013}{last}", first = first, last = last)
    }
}

fn ending_of(notes: &[Note]) -> HashMap<PathBuf, HashMap<u32, Vec<usize>>> {
    let mut ending: HashMap<PathBuf, HashMap<u32, Vec<usize>>> = HashMap::new();
    for (at, note) in notes.iter().enumerate() {
        ending.entry(note.path.clone()).or_default().entry(note.last).or_default().push(at);
    }
    ending
}

impl Notes {
    pub fn new(workspace: WorkspaceId, store: Entity<Store>, home: FocusHandle, cx: &mut Context<Self>) -> Self {
        store.update(cx, |store, _| store.sync_notes());
        let subscriptions = vec![
            cx.observe(&store, |notes, _, cx| notes.follow(cx)),
            // A view can be closed with something in its field.
            cx.on_release(|notes, cx| notes.keep_draft(cx)),
        ];
        let (known, known_ids) = {
            let store = store.read(cx);
            (store.notes(&workspace).to_vec(), store.note_ids(&workspace).to_vec())
        };
        let ending = ending_of(&known);
        Self {
            store,
            workspace,
            home,
            picking: None,
            picking_available: Commentable::default(),
            refocus: false,
            draft: None,
            known,
            known_ids,
            ending,
            hovered: None,
            is_folded: false,
            is_clearing: false,
            shelf_choosing: false,
            draft_held: false,
            _subscriptions: subscriptions,
        }
    }

    fn follow(&mut self, cx: &mut Context<Self>) {
        let (now, ids) = {
            let store = self.store.read(cx);
            (store.notes(&self.workspace).to_vec(), store.note_ids(&self.workspace).to_vec())
        };
        let changed = now != self.known || ids != self.known_ids;
        if changed {
            self.known = now;
            self.known_ids = ids;
            self.ending = ending_of(&self.known);
            if let Some((id, ..)) = self.hovered
                && !self.known_ids.contains(&id)
            {
                self.hovered = None;
            }
            self.is_clearing = false;
            if self.known.is_empty() {
                self.shelf_choosing = false;
            }
        }
        let pruned = self.prune_choice(cx);
        let mut shelf_cleared = false;
        if self.shelf_choosing {
            let targets = self.targets(cx);
            if targets.len() <= 1 || targets.iter().all(|target| target.reason.is_some()) {
                self.shelf_choosing = false;
                shelf_cleared = true;
            }
        }
        if changed || pruned || shelf_cleared {
            cx.emit(NotesSignal::Resized);
        }
        cx.notify();
    }

    fn targets(&self, cx: &App) -> Vec<Target> {
        self.store
            .read(cx)
            .agents_in(&self.workspace)
            .filter(|agent| agent.session.is_some() && agent.workspace.as_ref() == Some(&self.workspace))
            .map(|agent| {
                let task = agent.task.as_deref().unwrap_or_default();
                let short: String = task.chars().take(TASK).collect();
                let more = if short.len() < task.len() { "\u{2026}" } else { "" };
                let of = if short.is_empty() { String::new() } else { format!(" \u{b7} {short}{more}") };
                let short = agent.kind.label().to_owned();
                let name = format!("{short}{of}");
                let reason = match agent.status.activity {
                    Activity::NeedsYou(_) => Some(t!("{name} needs an answer first", name = short)),
                    _ if may_be_asking(agent) => Some(t!("{name} has not told what it does", name = short)),
                    _ => None,
                };
                Target { id: agent.id.clone(), short, name, reason }
            })
            .collect()
    }

    fn send_reason(targets: &[Target]) -> Option<String> {
        if targets.iter().any(|target| target.reason.is_none()) {
            return None;
        }
        if targets.is_empty() {
            return Some(t!("No agent here").to_owned());
        }
        Some(targets.iter().filter_map(|target| target.reason.clone()).collect::<Vec<_>>().join(" "))
    }

    fn send_label(targets: &[Target]) -> String {
        match targets {
            [one] => t!("Send to {name}", name = one.short).to_owned(),
            _ => t!("Send\u{2026}").to_owned(),
        }
    }

    pub fn has_drag(&self) -> bool {
        self.picking.is_some()
    }

    /// The open field, for the window to type into it, also while a test composes letters.
    pub fn draft_input(&self) -> Option<Entity<TextareaState>> {
        self.draft.as_ref().map(|draft| draft.input.clone())
    }

    /// What is written in the open field now.
    pub fn draft_text(&self, cx: &App) -> Option<String> {
        self.draft.as_ref().map(|draft| draft.text(cx))
    }

    /// Does the user type into the open field?
    pub fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        self.draft.as_ref().is_some_and(|draft| draft.input.read(cx).focus_handle(cx).is_focused(window))
    }

    /// Holds or releases the open note while its row is looked up again.
    pub fn hold_draft(&mut self, held: bool, cx: &mut Context<Self>) {
        if self.draft_held != held {
            self.draft_held = held;
            cx.notify();
        }
    }

    /// Is an open note with text waiting for its staged row to be verified again?
    pub fn has_held_draft(&self, cx: &App) -> bool {
        self.draft_held && self.draft.as_ref().is_some_and(|draft| !draft.text(cx).trim().is_empty())
    }

    /// Is an open held field hosted below this path and line? Its text may still be empty.
    pub fn has_held_draft_at(&self, path: &Path, line: u32) -> bool {
        self.draft_held
            && self.draft.as_ref().is_some_and(|draft| draft.lines.path == path && *draft.lines.range().end() == line)
    }

    /// Is any draft open and held while its staged row is looked up? Its text may still be empty.
    pub fn is_holding_draft(&self) -> bool {
        self.draft_held && self.draft.is_some()
    }

    /// Starts a selection or extends the open field with Shift.
    pub fn pick(
        &mut self,
        path: &Path,
        line: u32,
        shift: bool,
        available: &Commentable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.draft_held {
            return false;
        }
        if shift && self.draft.as_ref().is_some_and(|draft| draft.lines.path == path) {
            if let Some(draft) = self.draft.as_mut() {
                draft.available = available.clone();
                let focus = clamp_focus_line(draft.lines.from, line, available);
                if draft.lines.to != focus {
                    draft.lines.to = focus;
                    draft.confirm = false;
                    draft.button = None;
                    cx.emit(NotesSignal::Resized);
                    cx.notify();
                }
            }
            self.refocus = true;
            let _ = window;
            return false;
        }
        self.picking = Some(Lines { path: path.to_owned(), from: line, to: line });
        self.picking_available = available.clone();
        cx.notify();
        true
    }

    /// The mouse is over this line with its button down.
    pub fn extend(&mut self, path: &Path, line: u32, available: &Commentable, cx: &mut Context<Self>) {
        if let Some(lines) = self.picking.as_mut().filter(|lines| lines.path == path) {
            if !available.contains(lines.from) {
                self.cancel_pick(cx);
                return;
            }
            self.picking_available = available.clone();
            let focus = clamp_focus_line(lines.from, line, available);
            if lines.to != focus {
                lines.to = focus;
                cx.notify();
            }
        }
    }

    /// Updates an active drag to the lines shown now, cancelling it when its anchor or end vanished.
    pub fn refresh_pick(&mut self, path: &Path, available: &Commentable, cx: &mut Context<Self>) {
        if let Some(lines) = self.picking.as_mut().filter(|lines| lines.path == path) {
            if !available.contains_range(lines.from.min(lines.to), lines.from.max(lines.to)) {
                self.cancel_pick(cx);
                return;
            }
            if self.picking_available != *available {
                self.picking_available = available.clone();
                cx.notify();
            }
        }
    }

    /// The mouse went up somewhere.
    pub fn picked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(lines) = self.picking.take() {
            let available = std::mem::take(&mut self.picking_available);
            self.write(lines, None, available, window, cx);
        } else if std::mem::take(&mut self.refocus)
            && let Some(input) = self.draft.as_ref().map(|draft| draft.input.clone())
        {
            input.update(cx, |input, cx| input.focus(window, cx));
        }
    }

    pub fn cancel_pick(&mut self, cx: &mut Context<Self>) {
        self.refocus = false;
        if self.picking.take().is_some() {
            self.picking_available.clear();
            cx.notify();
        }
    }

    /// Starts a field on one line, as the keyboard shortcut does.
    pub fn write_at(
        &mut self,
        path: &Path,
        line: u32,
        available: Commentable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.write(Lines { path: path.to_owned(), from: line, to: line }, None, available, window, cx);
    }

    fn write(
        &mut self,
        lines: Lines,
        replaces: Option<(NoteId, Note)>,
        available: Commentable,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.draft_held {
            return;
        }
        // What is in the field was not cancelled.
        self.keep_draft(cx);
        if self.hovered.take().is_some() {
            cx.notify();
        }
        let initial = replaces.as_ref().map(|(_, note)| note.text.clone()).unwrap_or_default();
        let text = initial.clone();
        let editing = replaces.is_some();
        self.draft_held = false;
        let start_revision =
            replaces.as_ref().and_then(|(id, _)| self.store.read(cx).note_revision(&self.workspace, *id));
        let input = cx.new(|cx| {
            let input = TextareaState::new(window, cx).auto_grow(2, 12);
            input.default_value(text).hinted(later!("What should change here?"), window, cx)
        });
        input.update(cx, |input, cx| {
            if editing {
                let end = input.value().len();
                input.set_selected_range(end..end, cx);
            }
            input.focus(window, cx);
        });
        let typing = cx.subscribe(&input, |view, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                if let Some(draft) = view.draft.as_mut() {
                    draft.confirm = false;
                    draft.button = None;
                }
                cx.emit(NotesSignal::Resized);
                cx.notify();
            }
        });
        self.draft = Some(Draft {
            lines,
            available,
            replaces,
            input,
            initial,
            start_revision,
            confirm: false,
            button: None,
            choosing_agent: false,
            _typing: typing,
        });
        cx.emit(NotesSignal::Resized);
        cx.notify();
    }

    /// Makes a note of what is in the field, if there is something. A held note is saved marked unverified so leaving
    /// never drops its text.
    pub fn keep_draft(&mut self, cx: &mut App) {
        self.keep_draft_as(self.draft_held, cx);
    }

    /// Keeps the field as a note with the given checked state, also when it was held.
    pub fn keep_draft_as(&mut self, unverified: bool, cx: &mut App) {
        self.save_draft(unverified, cx);
        self.draft_held = false;
    }

    fn save_draft(&mut self, unverified: bool, cx: &mut App) {
        let Some(draft) = self.draft.take() else { return };
        let text = draft.text(cx).trim().to_owned();
        if text.is_empty() {
            return;
        }
        // An editor that was not changed does not write over what another view has saved since.
        if draft.replaces.is_some() && !draft.is_dirty(cx) {
            return;
        }
        let (first, last) = draft.lines.ordered();
        let replaces = draft.replaces.clone();
        let start_revision = draft.start_revision;
        let note = Note { path: draft.lines.path, first, last, text, unverified };
        let workspace = self.workspace.clone();
        let store = self.store.clone();
        store.update(cx, |store, cx| {
            if let Some((id, _)) = &replaces
                && let Some(expected) = start_revision
                && store.replace_note(&workspace, *id, expected, note.clone(), cx)
            {
                return;
            }
            store.add_note(&workspace, note, cx);
        });
    }

    /// Saves the field as a note and closes it. The id is for sending it at once.
    fn commit_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<NoteId> {
        self.draft_held = false;
        let draft = self.draft.take()?;
        self.close_draft(window, cx);
        let text = draft.text(cx).trim().to_owned();
        if text.is_empty() {
            return None;
        }
        let (first, last) = draft.lines.ordered();
        let replaces = draft.replaces.clone();
        let dirty = draft.is_dirty(cx);
        let start_revision = draft.start_revision;
        let note = Note { path: draft.lines.path, first, last, text, unverified: false };
        let workspace = self.workspace.clone();
        let mut id = None;
        self.store.update(cx, |store, cx| {
            if let Some((own, _)) = &replaces {
                let saved = !dirty
                    || start_revision
                        .is_some_and(|expected| store.replace_note(&workspace, *own, expected, note.clone(), cx));
                id = Some(if saved { *own } else { store.add_note(&workspace, note, cx) });
            } else {
                id = Some(store.add_note(&workspace, note, cx));
            }
        });
        id
    }

    fn discard_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = None;
        self.draft_held = false;
        self.close_draft(window, cx);
    }

    fn close_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.draft = None;
        self.draft_held = false;
        self.home.focus(window, cx);
        cx.emit(NotesSignal::Resized);
        cx.notify();
    }

    fn request_cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.draft.as_mut() else { return };
        if draft.choosing_agent {
            draft.choosing_agent = false;
            draft.button = None;
            cx.emit(NotesSignal::Resized);
            cx.notify();
            return;
        }
        if draft.confirm {
            draft.confirm = false;
            draft.button = None;
            cx.emit(NotesSignal::Resized);
            cx.notify();
            return;
        }
        if draft.is_dirty(cx) {
            draft.confirm = true;
            draft.button = None;
            cx.emit(NotesSignal::Resized);
            cx.notify();
        } else {
            self.discard_draft(window, cx);
        }
    }

    fn keep_writing(&mut self, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft.as_mut() {
            draft.confirm = false;
            draft.button = None;
            cx.emit(NotesSignal::Resized);
            cx.notify();
        }
    }

    fn send_current(&mut self, agent: AgentId, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft_held || self.draft.as_ref().is_none_or(|draft| draft.text(cx).trim().is_empty()) {
            return;
        }
        let Some(id) = self.commit_draft(window, cx) else { return };
        let workspace = self.workspace.clone();
        self.store.update(cx, |store, cx| {
            store.send_notes(&workspace, &[id], agent, cx);
        });
    }

    /// A new agent would get the notes that are on their way to another one, and would miss one that is held back.
    pub fn offers_start(&self, cx: &App) -> bool {
        !self.draft_held && !self.store.read(cx).any_note_sending(&self.workspace)
    }

    fn start_agent(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.draft_held {
            return;
        }
        if self.draft.is_some() {
            let _ = self.commit_draft(window, cx);
        }
        window.dispatch_action(Box::new(StartWithNotes(self.workspace.clone())), cx);
    }

    fn button_enabled(&self, button: &DraftButton, cx: &App) -> bool {
        let Some(draft) = self.draft.as_ref() else { return false };
        match button {
            DraftButton::Cancel => true,
            DraftButton::StartAgent => !self.draft_held,
            DraftButton::Collect => !self.draft_held && !draft.text(cx).trim().is_empty(),
            DraftButton::Send => {
                !self.draft_held && !draft.text(cx).trim().is_empty() && Self::send_reason(&self.targets(cx)).is_none()
            }
            DraftButton::KeepWriting | DraftButton::Discard | DraftButton::Back => true,
            DraftButton::Agent(id) => {
                !self.draft_held && self.targets(cx).iter().any(|target| target.id == *id && target.reason.is_none())
            }
        }
    }

    /// Drops a chosen action that the agents or the text have taken away since.
    fn prune_choice(&mut self, cx: &App) -> bool {
        let targets = self.targets(cx);
        let Some(draft) = self.draft.as_mut() else { return false };
        let before = (draft.choosing_agent, draft.button.clone());
        if draft.choosing_agent && (targets.len() <= 1 || targets.iter().all(|target| target.reason.is_some())) {
            draft.choosing_agent = false;
            draft.button = None;
        } else if draft.choosing_agent
            && let Some(DraftButton::Agent(id)) = draft.button.clone()
            && !targets.iter().any(|target| target.id == id && target.reason.is_none())
        {
            draft.button = None;
        }
        if let Some(button) = draft.button.clone() {
            let enabled = match &button {
                DraftButton::Agent(id) => {
                    !self.draft_held
                        && targets.len() > 1
                        && targets.iter().any(|target| target.id == *id && target.reason.is_none())
                }
                DraftButton::Send => {
                    !self.draft_held && !draft.text(cx).trim().is_empty() && Self::send_reason(&targets).is_none()
                }
                DraftButton::Collect => !self.draft_held && !draft.text(cx).trim().is_empty(),
                DraftButton::StartAgent => !self.draft_held,
                _ => true,
            };
            if !enabled {
                draft.button = None;
            }
        }
        (draft.choosing_agent, draft.button.clone()) != before
    }

    fn buttons(&self, cx: &App) -> Vec<DraftButton> {
        let Some(draft) = self.draft.as_ref() else { return Vec::new() };
        if draft.confirm {
            return vec![DraftButton::KeepWriting, DraftButton::Discard];
        }
        let targets = self.targets(cx);
        if draft.choosing_agent && targets.len() > 1 {
            let mut buttons: Vec<_> = targets
                .iter()
                .filter(|target| target.reason.is_none())
                .map(|target| DraftButton::Agent(target.id.clone()))
                .collect();
            buttons.push(DraftButton::Back);
            return buttons;
        }
        let mut buttons = vec![DraftButton::Cancel, DraftButton::Collect];
        if !targets.is_empty() {
            buttons.push(DraftButton::Send);
            if !targets.iter().any(|target| target.reason.is_none()) {
                buttons.push(DraftButton::StartAgent);
            }
        } else {
            buttons.push(DraftButton::StartAgent);
        }
        buttons
    }

    fn cycle_button(&mut self, forward: bool, cx: &mut Context<Self>) {
        if self.prune_choice(cx) {
            cx.emit(NotesSignal::Resized);
        }
        let mut list: Vec<Option<DraftButton>> = vec![None];
        list.extend(self.buttons(cx).into_iter().filter(|button| self.button_enabled(button, cx)).map(Some));
        let Some(draft) = self.draft.as_mut() else { return };
        let current = list.iter().position(|entry| *entry == draft.button).unwrap_or(0);
        let next = if forward { (current + 1) % list.len() } else { (current + list.len() - 1) % list.len() };
        draft.button = list[next].clone();
        cx.notify();
    }

    fn activate_button(&mut self, button: DraftButton, window: &mut Window, cx: &mut Context<Self>) {
        if !self.button_enabled(&button, cx) {
            return;
        }
        match button {
            DraftButton::Cancel => self.request_cancel(window, cx),
            DraftButton::Collect => {
                let _ = self.commit_draft(window, cx);
            }
            DraftButton::Send => {
                let targets = self.targets(cx);
                if let [one] = targets.as_slice() {
                    let id = one.id.clone();
                    self.send_current(id, window, cx);
                } else {
                    self.open_send_choice(cx);
                }
            }
            DraftButton::StartAgent => self.start_agent(window, cx),
            DraftButton::KeepWriting => self.keep_writing(cx),
            DraftButton::Discard => self.discard_draft(window, cx),
            DraftButton::Back => {
                if let Some(draft) = self.draft.as_mut() {
                    draft.choosing_agent = false;
                    draft.button = None;
                    cx.emit(NotesSignal::Resized);
                    cx.notify();
                }
            }
            DraftButton::Agent(id) => self.send_current(id, window, cx),
        }
    }

    fn open_send_choice(&mut self, cx: &mut Context<Self>) {
        let targets = self.targets(cx);
        let Some(first) = targets.iter().find(|target| target.reason.is_none()) else { return };
        let Some(draft) = self.draft.as_mut() else { return };
        draft.choosing_agent = true;
        draft.button = Some(DraftButton::Agent(first.id.clone()));
        cx.emit(NotesSignal::Resized);
        cx.notify();
    }

    fn primary_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pruned = self.prune_choice(cx);
        if pruned {
            cx.emit(NotesSignal::Resized);
        }
        let Some(draft) = self.draft.as_ref() else { return };
        if let Some(button) = draft.button.clone() {
            self.activate_button(button, window, cx);
            return;
        }
        if draft.confirm {
            self.keep_writing(cx);
            return;
        }
        if self.draft_held || draft.text(cx).trim().is_empty() {
            return;
        }
        if draft.replaces.is_some() {
            let _ = self.commit_draft(window, cx);
            return;
        }
        let targets = self.targets(cx);
        if targets.iter().any(|target| target.reason.is_none()) {
            if let [one] = targets.as_slice() {
                let id = one.id.clone();
                self.send_current(id, window, cx);
            } else {
                self.open_send_choice(cx);
            }
        } else {
            let _ = self.commit_draft(window, cx);
        }
    }

    fn extend_keyboard(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        if self.draft_held {
            return true;
        }
        let Some(draft) = self.draft.as_mut() else { return false };
        if !draft.text(cx).is_empty() || draft.input.read(cx).is_composing() {
            return false;
        }
        let focus = draft.lines.to;
        let Some(next) = step_line(focus, down, &draft.available) else { return true };
        draft.lines.to = next;
        draft.button = None;
        cx.emit(NotesSignal::Resized);
        cx.notify();
        true
    }

    fn handle_enter(&mut self, enter: &Enter, window: &mut Window, cx: &mut Context<Self>) {
        if enter.shift && !enter.secondary {
            return;
        }
        let composing = self.draft.as_ref().is_some_and(|draft| draft.input.read(cx).is_composing());
        if composing {
            cx.stop_propagation();
            return;
        }
        cx.stop_propagation();
        self.primary_action(window, cx);
    }

    /// Where the open note ends, while there is one.
    pub fn draft_end(&self) -> Option<(PathBuf, u32)> {
        let draft = self.draft.as_ref()?;
        Some((draft.lines.path.clone(), *draft.lines.range().end()))
    }

    /// The open note's path and ordered range, while there is one.
    pub fn draft_span(&self) -> Option<(PathBuf, u32, u32)> {
        let draft = self.draft.as_ref()?;
        let (first, last) = draft.lines.ordered();
        Some((draft.lines.path.clone(), first, last))
    }

    /// Moves an open note through a refreshed file, as Orca remaps a draft. When no line is left, the text becomes a note.
    pub fn remap_draft(&mut self, path: &Path, old: &Text, new: &Text, unverified: bool, cx: &mut Context<Self>) {
        let matches = self.draft.as_ref().is_some_and(|draft| draft.lines.path == path);
        if !matches {
            return;
        }
        if new.is_empty() {
            self.draft_held = false;
            self.save_draft(unverified, cx);
            cx.emit(NotesSignal::Resized);
            cx.emit(NotesSignal::Refocus);
            cx.notify();
            return;
        }
        let Some(draft) = self.draft.as_mut() else { return };
        let (from, to) = remap_lines(draft.lines.from, draft.lines.to, old, new);
        if (from, to) != (draft.lines.from, draft.lines.to) {
            draft.lines.from = from;
            draft.lines.to = to;
            draft.button = None;
            cx.emit(NotesSignal::Resized);
            cx.notify();
        }
    }

    /// Whether the shelf is asking which agent gets the notes, for tests.
    pub fn is_choosing_shelf(&self) -> bool {
        self.shelf_choosing
    }

    /// Gives the open note the lines that can take one now, after a refresh, fold, or layout change.
    pub fn set_draft_available(&mut self, available: Commentable, cx: &mut Context<Self>) {
        if let Some(draft) = self.draft.as_mut()
            && draft.available != available
        {
            draft.available = available;
            cx.notify();
        }
    }

    /// Is something said about this line, or about to be?
    pub fn marks(&self, path: &Path, line: u32) -> bool {
        let picked = self.picking.as_ref().is_some_and(|lines| lines.path == path && lines.range().contains(&line));
        let drafted =
            self.draft.as_ref().is_some_and(|draft| draft.lines.path == path && draft.lines.range().contains(&line));
        let hovered =
            self.hovered.as_ref().is_some_and(|(_, own, first, last)| own == path && (*first..=*last).contains(&line));
        picked || drafted || hovered
    }

    fn hovered(&mut self, id: NoteId, path: &Path, first: u32, last: u32, cx: &mut Context<Self>) {
        let next = (id, path.to_owned(), first, last);
        if self.hovered.as_ref() != Some(&next) {
            self.hovered = Some(next);
            cx.notify();
        }
    }

    fn unhovered(&mut self, id: NoteId, cx: &mut Context<Self>) {
        if self.hovered.as_ref().is_some_and(|(own, ..)| *own == id) {
            self.hovered = None;
            cx.notify();
        }
    }

    fn chrome_button(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
        kind: ButtonKind,
        enabled: bool,
        selected: bool,
        palette: Palette,
    ) -> Stateful<Div> {
        let button = div()
            .id(id.into())
            .flex_none()
            .px(dp(10.0))
            .py(dp(3.0))
            .border_1()
            .rounded(theme::ROUND)
            .text_size(theme::BODY);
        let button = match kind {
            ButtonKind::Quiet => button.border_color(palette.line).text_color(palette.text),
            ButtonKind::Primary => button
                .border_color(palette.text)
                .bg(if selected { palette.dim } else { palette.text })
                .text_color(palette.ground),
            ButtonKind::Danger => button.border_color(palette.line).text_color(palette.danger),
        };
        if !enabled {
            return button.border_color(palette.line).text_color(palette.faint).child(label.into());
        }
        let button = match kind {
            ButtonKind::Primary => button,
            _ => button.hover(|style| style.bg(palette.hover)),
        };
        let button = if selected { button.border_color(palette.text) } else { button };
        button.cursor_pointer().child(label.into())
    }

    fn text_button(id: impl Into<SharedString>, label: impl Into<SharedString>, palette: Palette) -> Stateful<Div> {
        div()
            .id(id.into())
            .flex_none()
            .px(dp(5.0))
            .py(px(1.0))
            .rounded(theme::ROUND)
            .cursor_pointer()
            .text_size(theme::SMALL)
            .text_color(palette.dim)
            .hover(|style| style.bg(palette.hover).text_color(palette.text))
            .child(label.into())
    }

    /// Whether anything stands below this line.
    pub fn has_below(&self, path: &Path, line: u32) -> bool {
        self.ending.get(path).is_some_and(|by_line| by_line.contains_key(&line))
            || self.draft.as_ref().is_some_and(|draft| draft.lines.path == path && *draft.lines.range().end() == line)
    }

    /// What stands below a line.
    #[expect(
        clippy::too_many_arguments,
        reason = "path, line, window, available lines, visibility, locked actions and context"
    )]
    pub fn below(
        &self,
        path: &Path,
        line: u32,
        window: &Window,
        available: Rc<Commentable>,
        only_draft: bool,
        actions_locked: bool,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let palette = Palette::get(cx);
        let row =
            |card: AnyElement| div().w_full().pl(dp(56.0)).pr(dp(12.0)).py(dp(3.0)).child(card).into_any_element();
        let replaced = self.draft.as_ref().and_then(|draft| draft.replaces.as_ref().map(|(id, _)| *id));
        let shown: Vec<usize> = if only_draft {
            Vec::new()
        } else {
            self.ending
                .get(path)
                .and_then(|by_line| by_line.get(&line))
                .map(|found| found.iter().copied().filter(|at| Some(self.known_ids[*at]) != replaced).collect())
                .unwrap_or_default()
        };
        let mut cards: Vec<AnyElement> = Vec::new();
        for at in shown {
            let note = &self.known[at];
            let id = self.known_ids[at];
            let is_sending = self.store.read(cx).is_note_sending(&self.workspace, id);
            let waits_for = self.store.read(cx).start_delivery_of(&self.workspace, id).filter(|_| is_sending).cloned();
            let state = state_of(note, is_sending);
            let edit_lines = Lines { path: note.path.clone(), from: note.first, to: note.last };
            let edit_note = note.clone();
            let edit_available = available.clone();
            let edit = cx.listener(move |view, _, window, cx| {
                view.write(edit_lines.clone(), Some((id, edit_note.clone())), (*edit_available).clone(), window, cx);
            });
            let foot = div().flex().items_center().gap(dp(6.0)).text_size(theme::SMALL).text_color(palette.faint);
            let foot =
                foot.child(div().flex_1().min_w_0().truncate().child(state))
                    .when_some(waits_for, |foot, session| {
                        foot.child(Self::text_button(format!("note-cancel-{at}"), t!("Cancel"), palette).on_click(
                            cx.listener(move |view, _, _, cx| {
                                view.store.read(cx).cancel_start_delivery(session.clone());
                            }),
                        ))
                    })
                    .when(!is_sending && !actions_locked, |foot| {
                        foot.child(Self::text_button(format!("note-edit-{at}"), t!("Edit"), palette).on_click(edit))
                            .child(Self::text_button(format!("note-remove-{at}"), t!("Remove"), palette).on_click(
                                cx.listener(move |view, _, _, cx| {
                                    view.store.update(cx, |store, cx| {
                                        store.remove_note(&view.workspace, id, cx);
                                    });
                                }),
                            ))
                    });
            let hovered = self.hovered.as_ref().is_some_and(|(own, ..)| *own == id);
            let (hover_path, hover_first, hover_last) = (note.path.clone(), note.first, note.last);
            let card = div()
                .id(SharedString::from(format!("note-card-{at}")))
                .w_full()
                .max_w(dp(640.0))
                .flex()
                .flex_col()
                .gap(dp(2.0))
                .px(dp(2.0))
                .py(dp(4.0))
                .rounded(theme::ROUND)
                .when(hovered, |card| card.bg(palette.hover))
                .hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent)
                .on_hover(cx.listener(move |view, is_hovered, _, cx| {
                    if *is_hovered {
                        view.hovered(id, &hover_path, hover_first.min(hover_last), hover_first.max(hover_last), cx);
                    } else {
                        view.unhovered(id, cx);
                    }
                }))
                .child(div().min_w_0().text_color(palette.text).child(note.text.clone()))
                .child(foot);
            cards.push(row(card.into_any_element()));
        }
        if let Some(draft) =
            self.draft.as_ref().filter(|draft| draft.lines.path == path && *draft.lines.range().end() == line)
        {
            let label = lines_label(&draft.lines);
            let targets = self.targets(cx);
            let send_reason = Self::send_reason(&targets);
            let editing = draft.replaces.is_some();
            let can_send = send_reason.is_none();
            let focused = draft.input.read(cx).focus_handle(cx).is_focused(window);
            let field = div()
                .border_1()
                .rounded(theme::ROUND)
                .border_color(if focused { palette.text } else { palette.line })
                .bg(palette.ground)
                .px(dp(6.0))
                .py(dp(3.0))
                .child(Textarea::new(&draft.input).appearance(false).bordered(false));
            let header = div().text_size(theme::SMALL).text_color(palette.dim).child(label);
            let hint = if draft.confirm {
                String::new()
            } else if editing {
                t!("Enter saves \u{b7} Shift+Enter new line").to_owned()
            } else if can_send {
                t!("Enter sends \u{b7} Shift+Enter new line").to_owned()
            } else {
                t!("Enter collects \u{b7} Shift+Enter new line").to_owned()
            };
            let hint = (!hint.is_empty()).then(|| div().text_size(theme::SMALL).text_color(palette.faint).child(hint));
            let reason = send_reason
                .filter(|_| !draft.confirm && !draft.choosing_agent)
                .map(|reason| div().text_size(theme::SMALL).text_color(palette.dim).child(reason));
            let chooser = (draft.choosing_agent && targets.len() > 1 && !draft.confirm).then(|| {
                let rows = targets.iter().map(|target| {
                    let enabled = !self.draft_held && target.reason.is_none();
                    let selected = draft.button == Some(DraftButton::Agent(target.id.clone()));
                    let label = match &target.reason {
                        Some(reason) => format!("{} \u{2014} {reason}", target.name),
                        None => target.name.clone(),
                    };
                    let button = Self::chrome_button(
                        format!("note-agent-{}", target.id),
                        label,
                        ButtonKind::Quiet,
                        enabled,
                        selected,
                        palette,
                    );
                    if enabled {
                        let id = target.id.clone();
                        button
                            .on_click(cx.listener(move |view, _, window, cx| view.send_current(id.clone(), window, cx)))
                    } else {
                        button
                    }
                });
                div().flex().flex_col().gap(dp(3.0)).children(rows)
            });
            let buttons = self.buttons(cx);
            let mut footer_buttons: Vec<AnyElement> = Vec::new();
            let selected = draft.button.clone();
            let button_kind = |button: &DraftButton| -> ButtonKind {
                match button {
                    DraftButton::Collect => {
                        if editing || !can_send {
                            ButtonKind::Primary
                        } else {
                            ButtonKind::Quiet
                        }
                    }
                    DraftButton::Send => {
                        if !editing && can_send {
                            ButtonKind::Primary
                        } else {
                            ButtonKind::Quiet
                        }
                    }
                    DraftButton::KeepWriting => ButtonKind::Primary,
                    DraftButton::Discard => ButtonKind::Danger,
                    DraftButton::Cancel | DraftButton::Back => ButtonKind::Quiet,
                    DraftButton::StartAgent => ButtonKind::Quiet,
                    DraftButton::Agent(_) => ButtonKind::Quiet,
                }
            };
            let label_of = |button: &DraftButton| -> String {
                match button {
                    DraftButton::Cancel => t!("Cancel").to_owned(),
                    DraftButton::Collect => {
                        if editing {
                            t!("Save").to_owned()
                        } else {
                            t!("Collect").to_owned()
                        }
                    }
                    DraftButton::Send => Self::send_label(&targets),
                    DraftButton::StartAgent => t!("Start an agent\u{2026}").to_owned(),
                    DraftButton::KeepWriting => t!("Keep writing").to_owned(),
                    DraftButton::Discard => t!("Discard").to_owned(),
                    DraftButton::Agent(id) => targets
                        .iter()
                        .find(|target| target.id == *id)
                        .map_or_else(String::new, |target| target.name.clone()),
                    DraftButton::Back => t!("Back").to_owned(),
                }
            };
            let id_of = |button: &DraftButton| -> SharedString {
                match button {
                    DraftButton::Cancel => "note-cancel".into(),
                    DraftButton::Collect => "note-collect".into(),
                    DraftButton::Send => "note-send".into(),
                    DraftButton::StartAgent => "note-start".into(),
                    DraftButton::KeepWriting => "note-keep".into(),
                    DraftButton::Discard => "note-discard".into(),
                    DraftButton::Agent(id) => format!("note-agent-{id}").into(),
                    DraftButton::Back => "note-back".into(),
                }
            };
            for button in buttons {
                if matches!(button, DraftButton::Agent(_)) {
                    continue;
                }
                let enabled = self.button_enabled(&button, cx);
                let is_selected = selected.as_ref() == Some(&button);
                let mut rendered = Self::chrome_button(
                    id_of(&button),
                    label_of(&button),
                    button_kind(&button),
                    enabled,
                    is_selected,
                    palette,
                );
                if enabled {
                    let own = button.clone();
                    rendered = rendered.on_click(
                        cx.listener(move |view, _, window, cx| view.activate_button(own.clone(), window, cx)),
                    );
                }
                footer_buttons.push(rendered.into_any_element());
            }
            let mut footer = div().flex().items_center().gap(dp(6.0));
            if let Some(reason) = reason {
                footer = footer
                    .child(div().flex_1().min_w_0().text_size(theme::SMALL).text_color(palette.dim).child(reason));
            } else if draft.confirm {
                footer = footer.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(theme::SMALL)
                        .text_color(palette.dim)
                        .child(t!("Discard this note?")),
                );
            } else {
                footer = footer.child(div().flex_1());
            }
            footer = footer.children(footer_buttons);
            let card = div()
                .w_full()
                .max_w(dp(640.0))
                .flex()
                .flex_col()
                .gap(dp(6.0))
                .p(dp(10.0))
                .border_1()
                .rounded(theme::ROUND_LARGE)
                .border_color(palette.line)
                .bg(palette.panel)
                .text_size(theme::BODY)
                .text_color(palette.text)
                .capture_action(cx.listener(|view, enter: &Enter, window, cx| view.handle_enter(enter, window, cx)))
                .capture_action(cx.listener(|view, _: &Escape, window, cx| {
                    cx.stop_propagation();
                    view.request_cancel(window, cx);
                }))
                .capture_action(cx.listener(|view, _: &SelectUp, _, cx| {
                    if view.extend_keyboard(false, cx) {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(|view, _: &SelectDown, _, cx| {
                    if view.extend_keyboard(true, cx) {
                        cx.stop_propagation();
                    }
                }))
                .capture_action(cx.listener(|view, _: &IndentInline, _, cx| {
                    cx.stop_propagation();
                    view.cycle_button(true, cx);
                }))
                .capture_action(cx.listener(|view, _: &OutdentInline, _, cx| {
                    cx.stop_propagation();
                    view.cycle_button(false, cx);
                }))
                .capture_key_down(cx.listener(|view, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "enter"
                        && view.draft.as_ref().is_some_and(|draft| draft.input.read(cx).is_composing())
                    {
                        cx.stop_propagation();
                    }
                }))
                // Selecting text in the field is not picking lines.
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(header)
                .child(field)
                .children(hint)
                .children(chooser)
                .child(footer);
            cards.push(row(card.into_any_element()));
        }
        cards
    }

    fn shelf_send(&mut self, agent: AgentId, cx: &mut Context<Self>) {
        let ids: Vec<NoteId> = {
            let store = self.store.read(cx);
            store
                .note_ids(&self.workspace)
                .iter()
                .copied()
                .filter(|id| !store.is_note_sending(&self.workspace, *id))
                .collect()
        };
        if ids.is_empty() {
            return;
        }
        let workspace = self.workspace.clone();
        self.store.update(cx, |store, cx| {
            store.send_notes(&workspace, &ids, agent, cx);
        });
        cx.notify();
    }

    /// All notes and what can be done with them. None when there are none.
    pub fn shelf(&self, cx: &mut Context<Self>) -> Option<Div> {
        if self.known.is_empty() {
            return None;
        }
        let palette = Palette::get(cx);
        let count = tn!(self.known.len(), "{count} note", "{count} notes");
        let targets = self.targets(cx);
        let send_reason = Self::send_reason(&targets);
        let has_unsent = self.known_ids.iter().any(|id| !self.store.read(cx).is_note_sending(&self.workspace, *id));
        let fold = Self::text_button("notes-fold", "", palette)
            .px(dp(0.0))
            .flex()
            .items_center()
            .gap(dp(6.0))
            .text_size(theme::BODY)
            .text_color(palette.dim);
        let fold = fold.child(arrow(!self.is_folded, dp(12.0), palette.dim)).child(count.clone());
        let fold = fold.on_click(cx.listener(|view, _, _, cx| {
            view.is_folded = !view.is_folded;
            cx.notify();
        }));
        let mut controls: Vec<AnyElement> = vec![fold.into_any_element()];
        let send_enabled = has_unsent && send_reason.is_none();
        let send_label = if targets.is_empty() {
            t!("Send").to_owned()
        } else if targets.len() == 1 {
            Self::send_label(&targets)
        } else {
            t!("Send\u{2026}").to_owned()
        };
        let send_kind = if send_enabled { ButtonKind::Primary } else { ButtonKind::Quiet };
        let send = Self::chrome_button("notes-send", send_label, send_kind, send_enabled, false, palette);
        let send = if send_enabled {
            send.on_click(cx.listener(|view, _, _, cx| {
                let targets = view.targets(cx);
                if targets.len() == 1 {
                    view.shelf_send(targets[0].id.clone(), cx);
                } else {
                    view.shelf_choosing = !view.shelf_choosing;
                    cx.notify();
                }
            }))
        } else {
            send
        };
        controls.push(send.into_any_element());
        if self.offers_start(cx) {
            let start = Self::chrome_button(
                "notes-start",
                t!("Start an agent\u{2026}"),
                ButtonKind::Quiet,
                true,
                false,
                palette,
            );
            let start = start.on_click(cx.listener(|view, _, window, cx| view.start_agent(window, cx)));
            controls.push(start.into_any_element());
        }
        let copy = Self::text_button("notes-copy", t!("Copy"), palette).on_click(cx.listener(|view, _, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(describe(&view.known)));
        }));
        let clear = if self.is_clearing { t!("Remove {notes}?", notes = count) } else { t!("Clear").to_owned() };
        let clear = Self::text_button("notes-clear", clear, palette);
        let clear = clear.when(self.is_clearing, |button| button.text_color(palette.danger));
        let clear = clear.on_click(cx.listener(|view, _, _, cx| {
            if !std::mem::replace(&mut view.is_clearing, true) {
                cx.notify();
                return;
            }
            view.is_clearing = false;
            let workspace = view.workspace.clone();
            view.store.update(cx, |store, cx| store.clear_notes_except_sending(&workspace, cx));
        }));
        let mut bar = div().flex().flex_wrap().items_center().gap(dp(6.0)).text_size(theme::SMALL);
        bar = bar.children(controls).child(div().flex_1()).child(copy).child(clear);
        let chooser = (self.shelf_choosing && targets.len() > 1 && has_unsent).then(|| {
            let rows = targets.iter().map(|target| {
                let enabled = target.reason.is_none();
                let label = match &target.reason {
                    Some(reason) => format!("{} \u{2014} {reason}", target.name),
                    None => target.name.clone(),
                };
                let button = Self::chrome_button(
                    format!("notes-agent-{}", target.id),
                    label,
                    ButtonKind::Quiet,
                    enabled,
                    false,
                    palette,
                );
                if enabled {
                    let id = target.id.clone();
                    button.on_click(cx.listener(move |view, _, _, cx| view.shelf_send(id.clone(), cx)))
                } else {
                    button
                }
            });
            div().flex().flex_col().gap(dp(3.0)).children(rows)
        });
        let reason = send_reason
            .filter(|_| !self.shelf_choosing)
            .map(|reason| div().text_size(theme::SMALL).text_color(palette.dim).child(reason));
        let rows = self.known.iter().enumerate().filter(|_| !self.is_folded).map(|(at, note)| {
            let (path, line) = (note.path.clone(), note.last);
            let text = note.text.lines().next().unwrap_or_default().to_owned();
            let is_sending = self.store.read(cx).is_note_sending(&self.workspace, self.known_ids[at]);
            let state = state_of(note, is_sending);
            div()
                .id(("note", at))
                .flex()
                .gap(dp(10.0))
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(NotesSignal::Go(path.clone(), line))))
                .child(div().flex_none().text_color(palette.dim).child(state))
                .child(div().min_w_0().truncate().child(text))
        });
        let rows = div().id("notes").max_h(dp(110.0)).overflow_y_scroll().children(rows);
        let error = self
            .store
            .read(cx)
            .note_error(&self.workspace)
            .map(|why| div().text_color(palette.danger).child(t!("Not sent: {why}", why = why)));
        let shelf = div().flex_none().flex().flex_col().gap(dp(4.0)).px(dp(12.0)).py(dp(6.0)).text_size(theme::BODY);
        Some(
            shelf
                .border_b_1()
                .border_color(palette.line)
                .child(bar)
                .children(chooser)
                .children(reason)
                .children(error)
                .child(rows),
        )
    }
}

#[derive(Clone, Copy)]
enum ButtonKind {
    Quiet,
    Primary,
    Danger,
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::waiting(false, false, "a.rs:3")]
    #[case::not_checked(true, false, "a.rs:3 · Not checked")]
    #[case::not_checked_and_on_its_way(true, true, "Sending\u{2026} · Not checked")]
    fn given_note_when_telling_its_state_then_it_says_whether_its_lines_were_looked_at(
        #[case] unverified: bool,
        #[case] is_sending: bool,
        #[case] expected: &str,
    ) {
        // Given
        let note = Note { path: "src/a.rs".into(), first: 3, last: 3, text: "Once".into(), unverified };

        // When
        let state = state_of(&note, is_sending);

        // Then
        assert_eq!(state, expected);
    }

    #[rstest]
    #[case::inside(100.0, 400.0, 200.0, 16.0, 0.0)]
    #[case::below(100.0, 400.0, 380.0, 16.0, (SCROLL_MIN + 4.0 * SCROLL_ACCELERATION) * 16.0 / SCROLL_REFERENCE_MS)]
    #[case::above(100.0, 400.0, 110.0, 16.0, -(SCROLL_MIN + 14.0 * SCROLL_ACCELERATION) * 16.0 / SCROLL_REFERENCE_MS)]
    #[case::far_below(100.0, 400.0, 900.0, 16.0, SCROLL_MAX * 16.0 / SCROLL_REFERENCE_MS)]
    #[case::long_frame(100.0, 400.0, 900.0, 50.0, SCROLL_MAX * 50.0 / SCROLL_REFERENCE_MS)]
    #[case::capped_frame(100.0, 400.0, 900.0, 500.0, SCROLL_MAX * 50.0 / SCROLL_REFERENCE_MS)]
    fn given_pointer_at_edge_when_dragging_then_it_scrolls_like_orca(
        #[case] top: f32,
        #[case] bottom: f32,
        #[case] pointer: f32,
        #[case] frame_ms: f32,
        #[case] expected: f32,
    ) {
        // Given

        // When
        let step = drag_scroll_step(top, bottom, pointer, frame_ms);

        // Then
        assert!((step - expected).abs() < 0.001, "{step} != {expected}");
    }
}
