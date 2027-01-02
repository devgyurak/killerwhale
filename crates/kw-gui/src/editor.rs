//! A file in a tab: read, edited, and saved without losing what others write into it.

use std::cell::RefCell;
use std::cmp::Reverse;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Font, FontWeight,
    InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledText, Subscription, Task, UniformListScrollHandle, Window, actions, div,
    px, uniform_list,
};
use gpui_component::highlighter::{Diagnostic, DiagnosticSeverity};
use gpui_component::input::{
    Editor, EditorState, InputEditsEvent, InputEvent, ShowDocumentHandler, TabSize, highlight_characters,
};
use gpui_component::{Rope, RopeExt};
use kw_app::api::{FileAnswer, FileAsk, FileState};
use kw_core::buffer::{Buffer, News, Next, OnDisk, SaveBy};
use kw_core::closed::Cursor;
use kw_core::diff::{Row, Text, Whitespace, compare, rows};
use kw_core::id::WorkspaceId;
use kw_core::markdown::{FileLink, Link, is_markdown, link};
use kw_core::outline::{Identity, Language, Outline};
use kw_core::path::{FileName, one_line};
use kw_core::text::Indent;
use kw_core::ui::Draft;
use kw_core::words::text;
use kw_lsp::{Ability, path_of};
use lsp_types::{ShowDocumentParams, TextEdit};

use crate::assets::{CLOSE, MINUS, WARNING, icon};
use crate::files::{FileNews, Files};
use crate::languages::{Helper, LanguageNews, Languages};
use crate::links;
use crate::outline::{Answer, Edit, OutlineReader, Stuck};
use crate::preview::{self, Checked, Preview, ReaderSignal, Way};
use crate::reading::Finding;
use crate::store::{Store, moment};
use crate::syntax::{draw, language_of, usual_indent};
use crate::theme::{self, Palette, dp};
use crate::tool::toggle;

pub const CONTEXT: &str = "File";
/// How soon unsaved text is kept for the next start.
const KEEP_AFTER: Duration = Duration::from_millis(500);
const SAVE_ALONE_AFTER: Duration = Duration::from_secs(1);
/// How soon language servers get a new text.
const CONSULT_AFTER: Duration = Duration::from_millis(150);
const TEXT: f32 = 12.5;
const LINE: f32 = 19.0;

const STALE: &str = later!("This file changed on disk since your edits. Compare, reload, or overwrite it.");
const NOT_UTF8: &str = later!("This file is not UTF-8 text. It can only be read, because saving it would lose bytes.");

actions!(killerwhale, [Save, ToggleFileWrap, FormatFile, NextProblem, PreviousProblem, TogglePreview]);

/// A place in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Goal {
    /// Counted from 1.
    pub line: u32,
    /// Letters from the beginning of the line that are selected.
    pub part: Option<(u32, u32)>,
}

pub enum EditorSignal {
    /// Something was typed, so the tab is no longer only for a look.
    Edited,
    /// The user wants to see a place in another file. The path is absolute.
    Go { path: PathBuf, goal: Goal },
    /// The user follows a link.
    Follow(FileLink),
    /// Something that the user should know, but not in the way of the text.
    Trouble(SharedString),
    /// What this view shows may have changed the files watched for previews.
    Watched,
}

/// Where a reader wants to go in the preview.
enum Goto {
    /// The place with this name.
    Name(String),
    /// The heading that begins here.
    Heading(usize),
}

/// How a file with Markdown is shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    Source,
    /// The source, and beside it what readers see.
    Both,
    Preview,
}

/// Where a view gets everything from.
#[derive(Clone)]
pub struct Sources {
    pub files: Entity<Files>,
    pub store: Entity<Store>,
    pub languages: Entity<Languages>,
}

struct Open {
    editor: Entity<EditorState>,
    buffer: Buffer,
    is_dirty: bool,
    /// The letters in the editor are not those of the file, because it was not UTF-8.
    shows_lossy: bool,
    _events: [Subscription; 3],
}

/// How far the outline of a file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutlineStatus {
    Unsupported,
    Pending,
    Ready,
    Timeout,
    Unavailable,
}

struct OutlineState {
    language: Option<Language>,
    reader: Option<OutlineReader>,
    /// Tells answers of an older file or an older reading from the current one.
    generation: u64,
    /// The version of the text, counted from zero.
    version: u64,
    latest: Option<Arc<Outline>>,
    latest_version: u64,
    status: OutlineStatus,
    /// The declaration that waits for the text to be read before the view goes there.
    pending: Option<Identity>,
}

impl Default for OutlineState {
    fn default() -> Self {
        Self {
            language: None,
            reader: None,
            generation: 0,
            version: 0,
            latest: None,
            latest_version: 0,
            status: OutlineStatus::Unsupported,
            pending: None,
        }
    }
}

enum Shown {
    Loading,
    Text(Open),
    Remark(SharedString),
}

/// Both versions of a file that somebody else has changed.
struct Compared {
    disk: Text,
    mine: Text,
    rows: Vec<Row>,
}

pub struct FileView {
    pub workspace: WorkspaceId,
    pub path: PathBuf,
    /// The folder of the workspace.
    root: PathBuf,
    /// The whole path, for those who answer questions about the text.
    place: Rc<RefCell<PathBuf>>,
    files: Entity<Files>,
    store: Entity<Store>,
    languages: Entity<Languages>,
    font: Font,
    shown: Shown,
    /// The file was deleted, or something else is in its place.
    is_gone: bool,
    compared: Option<Rc<Compared>>,
    is_saving: bool,
    /// Moved or deleted right now. Writing it would bring the old name back.
    is_held: bool,
    /// Who waits for the end of either.
    waiting: Vec<async_channel::Sender<()>>,
    error: Option<SharedString>,
    goal: Option<Goal>,
    /// What the tools say, at its place in the text as it is now.
    problems: Vec<(Range<usize>, Diagnostic)>,
    consulting: Option<Task<()>>,
    keeping: Option<Task<()>>,
    /// Since when typed text waits to be kept.
    typed_since: Option<Instant>,
    saving_alone: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    /// What the user has chosen for this file, or what it needed.
    reading: Option<Reading>,
    preview: Option<Preview>,
    pub(crate) finding: Option<Finding>,
    /// Are the headings beside the preview?
    pub(crate) has_contents: bool,
    /// Why there is no preview.
    obstacle: Option<SharedString>,
    /// Reads the text for the preview, and whether that is an old one by now.
    checking: Option<Task<()>>,
    is_outdated: bool,
    /// The name of a place that is shown as soon as the text is there.
    wanted: Option<Goto>,
    /// The cursor the preview has followed.
    followed: usize,
    outline: OutlineState,
    /// How many of the view's own replacements still owe an input edit event, so a waiting outline jump is kept.
    replacing: usize,
    _events: [Subscription; 3],
}

impl EventEmitter<EditorSignal> for FileView {}

impl Focusable for FileView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.shown {
            Shown::Text(open) if self.compared.is_none() && self.reading(cx) != Reading::Preview => {
                open.editor.focus_handle(cx)
            }
            _ => self.focus.clone(),
        }
    }
}

fn is_text(rope: &Rope, text: &str) -> bool {
    let mut rest = text;
    rope.len() == text.len() && rope.chunks().all(|part| rest.strip_prefix(part).map(|left| rest = left).is_some())
}

/// The part that differs, so that the cursor, the folds, and the history of an editor survive a new version of its file.
fn difference(old: &str, new: &str) -> (Range<usize>, Range<usize>) {
    let same = |pairs: &mut dyn Iterator<Item = (char, char)>| {
        pairs.take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum::<usize>()
    };
    let start = same(&mut old.chars().zip(new.chars()));
    let end = same(&mut old[start..].chars().rev().zip(new[start..].chars().rev()));
    (start..old.len() - end, start..new.len() - end)
}

/// Where a place in the text is after a part of it was replaced.
fn shifted(at: usize, old: &Range<usize>, new: &Range<usize>) -> usize {
    if at <= old.start {
        at
    } else if at >= old.end {
        at - old.end + new.end
    } else {
        at.min(new.end)
    }
}

impl FileView {
    pub fn new(
        (workspace, root, path): (WorkspaceId, PathBuf, PathBuf),
        Sources { files, store, languages }: Sources,
        font: Font,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let news = cx.subscribe_in(&files, window, |view, _, news: &FileNews, window, cx| {
            if news.workspace == view.workspace && news.path == view.path {
                view.hear(&news.state, window, cx);
            }
        });
        let advice = cx.subscribe(&languages, |view, _, news: &LanguageNews, cx| {
            if news.path.as_ref().is_none_or(|path| *path == *view.place.borrow()) {
                view.check(cx);
            }
        });
        let end = cx.on_release(|view, cx| {
            view.languages.update(cx, |languages, _| languages.close(&view.place.borrow()));
        });
        let draft = store.read(cx).ui.files.get(&workspace).and_then(|files| files.draft(&path)).cloned();
        let mut view = Self {
            workspace,
            place: Rc::new(RefCell::new(root.join(&path))),
            path,
            root,
            files,
            store,
            languages,
            font,
            shown: Shown::Loading,
            is_gone: false,
            compared: None,
            is_saving: false,
            is_held: false,
            waiting: Vec::new(),
            error: None,
            goal: None,
            problems: Vec::new(),
            consulting: None,
            keeping: None,
            typed_since: None,
            saving_alone: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            reading: None,
            preview: None,
            finding: None,
            has_contents: false,
            obstacle: None,
            checking: None,
            is_outdated: false,
            wanted: None,
            followed: 0,
            outline: OutlineState::default(),
            replacing: 0,
            _events: [news, advice, end],
        };
        if let Some(draft) = draft {
            // Whoever typed it goes on.
            view.reading = Some(Reading::Source);
            view.open(Buffer::restored(&draft), draft.text, window, cx);
        }
        view
    }

    /// Is this the file with this whole path?
    pub fn is_at(&self, path: &Path) -> bool {
        *self.place.borrow() == path
    }

    pub fn is_dirty(&self) -> bool {
        matches!(&self.shown, Shown::Text(open) if open.is_dirty)
    }

    /// Would something be lost or cut off without the view?
    pub fn is_busy(&self) -> bool {
        self.is_dirty() || self.is_saving || self.is_held
    }

    pub fn is_saving(&self) -> bool {
        self.is_saving
    }

    pub fn is_gone(&self) -> bool {
        self.is_gone
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.shown, Shown::Loading)
    }

    pub fn editor(&self) -> Option<&Entity<EditorState>> {
        match &self.shown {
            Shown::Text(open) => Some(&open.editor),
            _ => None,
        }
    }

    pub fn news(&self) -> Option<&News> {
        match &self.shown {
            Shown::Text(open) => Some(&open.buffer.news),
            _ => None,
        }
    }

    /// The declarations that are known for the text as it is now.
    pub fn outline(&self) -> Option<&Outline> {
        if self.outline.latest_version == self.outline.version { self.outline.latest.as_deref() } else { None }
    }

    /// The last outline that was read, with the generation of the file and the version of the text it belongs to.
    pub fn outline_snapshot(&self) -> Option<(u64, u64, Arc<Outline>)> {
        self.outline
            .latest
            .as_ref()
            .map(|outline| (self.outline.generation, self.outline.latest_version, outline.clone()))
    }

    pub fn outline_status(&self) -> OutlineStatus {
        if self.is_loading() {
            return outline_status_while_loading(&self.path);
        }
        self.outline.status
    }

    pub fn outline_language(&self) -> Option<Language> {
        if self.is_loading() { Language::of(&self.path) } else { self.outline.language }
    }

    fn forget_outline(&mut self) {
        let generation = self.outline.generation.wrapping_add(1);
        self.outline = OutlineState { generation, status: OutlineStatus::Unavailable, ..OutlineState::default() };
    }

    fn start_outline(&mut self, text: Rope, cx: &mut Context<Self>) {
        let generation = self.outline.generation.wrapping_add(1);
        let pending = self.outline.pending.take();
        let language = Language::of(&self.path);
        self.outline = OutlineState {
            language,
            reader: None,
            generation,
            version: 0,
            latest: None,
            latest_version: 0,
            status: if language.is_some() { OutlineStatus::Pending } else { OutlineStatus::Unsupported },
            pending,
        };
        let Some(language) = language else { return };
        let reader = OutlineReader::start(language, text);
        let answers = reader.answers();
        self.outline.reader = Some(reader);
        cx.spawn(async move |view, cx| {
            while let Ok(answer) = answers.recv().await {
                if view.update(cx, |view, cx| view.outline_answer(generation, answer, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn outline_edited(&mut self, event: &InputEditsEvent, cx: &mut Context<Self>) {
        let Some((_, text)) = event.edits().last() else { return };
        keep_pending_on_edit(&mut self.replacing, &mut self.outline.pending);
        let Some(reader) = &self.outline.reader else { return };
        let edits: Vec<Edit> = event.edits().iter().map(|(edit, _)| Edit::from_input(edit)).collect();
        self.outline.version = self.outline.version.saturating_add(1);
        self.outline.status = OutlineStatus::Pending;
        reader.changed(edits, text.clone());
        cx.notify();
    }

    fn outline_answer(&mut self, generation: u64, answer: Answer, cx: &mut Context<Self>) {
        if generation != self.outline.generation {
            return;
        }
        match answer {
            Answer::Done { version, outline } => {
                if version != self.outline.version {
                    return;
                }
                self.outline.latest = Some(Arc::new(outline));
                self.outline.latest_version = version;
                self.outline.status = OutlineStatus::Ready;
            }
            Answer::Stopped { version, why } => {
                if why == Stuck::Unavailable {
                    // The worker cannot answer again, so later edits must not wait for it.
                    self.outline.reader = None;
                    self.outline.latest = None;
                    self.outline.status = OutlineStatus::Unavailable;
                } else {
                    if version != self.outline.version {
                        return;
                    }
                    self.outline.latest = None;
                    self.outline.status = match why {
                        Stuck::Timeout => OutlineStatus::Timeout,
                        Stuck::Cancelled => return,
                        Stuck::Unavailable => OutlineStatus::Unavailable,
                    };
                }
            }
        }
        self.land_pending(cx);
        cx.notify();
    }

    /// Goes to the declaration with this identity, or waits until the text that changed meanwhile has been read.
    pub fn go_to_outline_identity(&mut self, identity: Identity, window: &mut Window, cx: &mut Context<Self>) {
        let source_unique =
            self.outline_snapshot().is_some_and(|(_, _, outline)| outline.find_after_change(&identity).is_some());
        self.go_to_outline_identity_from(identity, None, source_unique, window, cx);
    }

    /// Goes to a declaration captured from the outline of `from`, or from an older outline when it is not given.
    pub(crate) fn go_to_outline_identity_from(
        &mut self,
        identity: Identity,
        from: Option<(u64, u64)>,
        source_unique: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_source(cx);
        self.compared = None;
        let unchanged =
            from.is_some() && from == self.outline_snapshot().map(|(generation, version, _)| (generation, version));
        let goal = outline_goal_for(self.outline(), &identity, unchanged, source_unique);
        if let Some(goal) = goal {
            self.outline.pending = None;
            self.select(goal, cx);
            window.focus(&self.focus_handle(cx), cx);
            return;
        }
        if self.outline().is_some() {
            self.outline.pending = None;
            cx.emit(EditorSignal::Trouble(t!("That declaration is not there any more").into()));
            window.focus(&self.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        if !source_unique {
            self.outline.pending = None;
            cx.emit(EditorSignal::Trouble(t!("That declaration is not there any more").into()));
            window.focus(&self.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        if self.outline.language.is_none() {
            window.focus(&self.focus_handle(cx), cx);
            cx.notify();
            return;
        }
        if self.outline.status != OutlineStatus::Pending {
            if let Shown::Text(open) = &self.shown {
                let text = open.editor.read(cx).text().clone();
                self.outline.pending = Some(identity);
                self.start_outline(text, cx);
            }
        } else {
            self.outline.pending = Some(identity);
        }
        window.focus(&self.focus_handle(cx), cx);
        cx.notify();
    }

    fn outline_goal_after_change(&self, identity: &Identity) -> Option<Goal> {
        let outline = self.outline()?;
        goal_in(outline, identity, true)
    }

    fn land_pending(&mut self, cx: &mut Context<Self>) {
        let Some(identity) = self.outline.pending.clone() else { return };
        match self.outline.status {
            OutlineStatus::Ready => {
                self.outline.pending = None;
                match self.outline_goal_after_change(&identity) {
                    Some(goal) => self.select(goal, cx),
                    None => cx.emit(EditorSignal::Trouble(t!("That declaration is not there any more").into())),
                }
            }
            OutlineStatus::Timeout => {
                self.outline.pending = None;
                cx.emit(EditorSignal::Trouble(t!("The outline took too long to read, so it is not shown.").into()));
            }
            OutlineStatus::Unavailable => {
                self.outline.pending = None;
                cx.emit(EditorSignal::Trouble(t!("The outline of this file cannot be read.").into()));
            }
            OutlineStatus::Unsupported | OutlineStatus::Pending => {}
        }
    }

    fn open(&mut self, buffer: Buffer, text: String, window: &mut Window, cx: &mut Context<Self>) {
        if text.is_empty() {
            // There is nothing to read yet.
            self.reading.get_or_insert(Reading::Source);
        }
        let language = language_of(&self.path, &text).unwrap_or("plaintext");
        let indent = Indent::of(&text).unwrap_or_else(|| usual_indent(language));
        let wraps = self.store.read(cx).settings.edit.wraps;
        let helper = Rc::new(Helper { languages: self.languages.clone(), path: self.place.clone() });
        let go = self.going(cx);
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx)
                .language(language)
                .tab_size(TabSize { tab_size: indent.width, hard_tabs: indent.has_tabs })
                .soft_wrap(wraps)
                .default_value(text);
            let lsp = editor.lsp_mut();
            lsp.completion_provider = Some(helper.clone());
            lsp.hover_provider = Some(helper.clone());
            lsp.definition_provider = Some(helper);
            lsp.show_document = Some(go);
            lsp.set_completion_highlighter(Rc::new(highlight_characters));
            editor
        });
        let events = [
            cx.subscribe_in(&editor, window, |view, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    view.edited(cx);
                }
            }),
            // The line that tells where the cursor is.
            cx.observe(&editor, |view, _, cx| {
                view.follow_cursor(cx);
                cx.notify();
            }),
            cx.subscribe_in(&editor, window, |view, _, event: &InputEditsEvent, _, cx| {
                view.outline_edited(event, cx);
            }),
        ];
        let had_focus = self.focus.is_focused(window);
        let shows_lossy = buffer.is_lossy;
        let text = editor.read(cx).text().clone();
        self.shown = Shown::Text(Open { editor, buffer, is_dirty: false, shows_lossy, _events: events });
        self.start_outline(text, cx);
        self.measure(cx);
        self.consult(cx);
        if had_focus {
            window.focus(&self.focus_handle(cx), cx);
        }
        if let Some(goal) = self.goal.take() {
            self.select(goal, cx);
        }
        match self.wanted.take() {
            Some(Goto::Name(name)) => self.show_place(name, cx),
            Some(Goto::Heading(at)) => self.show_heading(at, cx),
            None => self.refresh_preview(cx),
        }
        cx.notify();
    }

    /// Finds out again whether there is something to save.
    fn measure(&mut self, cx: &mut Context<Self>) {
        if let Shown::Text(open) = &mut self.shown {
            let rope = open.editor.read(cx).text();
            open.is_dirty = open.buffer.is_dirty(|text| is_text(rope, text));
        }
    }

    fn edited(&mut self, cx: &mut Context<Self>) {
        let was_dirty = self.is_dirty();
        self.measure(cx);
        if self.is_dirty() && !was_dirty {
            cx.emit(EditorSignal::Edited);
        }
        self.check(cx);
        self.consulting = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(CONSULT_AFTER).await;
            // Without a view nobody wants to know.
            let _ = view.update(cx, |view, cx| {
                view.refresh_preview(cx);
                view.consult(cx);
            });
        }));
        let wait = moment(&mut self.typed_since, KEEP_AFTER, cx);
        self.keeping = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(wait).await;
            // Without a view there is nothing to keep: whoever closed it has decided that.
            let _ = view.update(cx, Self::keep_draft);
        }));
        if self.is_dirty() && self.store.read(cx).settings.edit.saves_alone {
            self.saving_alone = Some(cx.spawn(async move |view, cx| {
                cx.background_executor().timer(SAVE_ALONE_AFTER).await;
                // A save ends this task, so it must not depend on it. The view shows what goes wrong.
                let _ = view.update(cx, |view, cx| view.save(SaveBy::Itself, cx).detach());
            }));
        }
        cx.notify();
    }

    /// Stores what is not saved, for the next start.
    pub fn keep_draft(&mut self, cx: &mut Context<Self>) {
        (self.keeping, self.typed_since) = (None, None);
        let Shown::Text(open) = &self.shown else { return };
        let draft = open.is_dirty.then(|| Draft {
            path: FileName(self.path.clone()),
            text: open.editor.read(cx).text().to_string(),
            form: open.buffer.form,
            over: open.buffer.stamp(),
        });
        let (workspace, path) = (&self.workspace, &self.path);
        self.store.update(cx, |store, cx| {
            let known = store.ui.files.get(workspace).and_then(|files| files.draft(path));
            if known == draft.as_ref() {
                return;
            }
            let files = store.ui.files.entry(workspace.clone()).or_default();
            match draft {
                Some(draft) => files.keep_draft(draft),
                None => files.drop_draft(path),
            }
            store.save(cx);
        });
    }

    /// The user does not want what they typed.
    pub fn discard(&mut self, cx: &mut Context<Self>) {
        (self.keeping, self.typed_since, self.saving_alone) = (None, None, None);
        self.outline = OutlineState { generation: self.outline.generation.wrapping_add(1), ..OutlineState::default() };
        // Whoever waits to save finds nothing to save.
        self.shown = Shown::Loading;
        let (workspace, path) = (&self.workspace, &self.path);
        self.store.update(cx, |store, cx| {
            if let Some(files) = store.ui.files.get_mut(workspace) {
                files.drop_draft(path);
                store.save(cx);
            }
        });
    }

    fn hear(&mut self, state: &FileState, window: &mut Window, cx: &mut Context<Self>) {
        // What it says is about a moment before the end of the save.
        if self.is_saving || self.is_held {
            return;
        }
        let found = match state {
            FileState::Same => return,
            FileState::Text { document, .. } => OnDisk::Text(document.clone()),
            FileState::Binary { .. } => OnDisk::Unreadable(t!("Binary file, cannot be displayed")),
            FileState::TooLarge { .. } => OnDisk::Unreadable(t!("This file is too large to be edited here")),
            FileState::Missing => OnDisk::Missing,
            FileState::Failed(why) => {
                if !matches!(self.shown, Shown::Text(_)) {
                    self.shown = Shown::Remark(t!("The file could not be read: {why}", why = why).into());
                    self.forget_outline();
                    cx.notify();
                }
                return;
            }
        };
        self.is_gone = matches!(found, OnDisk::Missing);
        let is_dirty = self.is_dirty();
        match (&mut self.shown, found) {
            (Shown::Text(_), OnDisk::Unreadable(why)) if !is_dirty => {
                self.shown = Shown::Remark(why.into());
                self.forget_outline();
            }
            (Shown::Text(open), found) => {
                let rope = open.editor.read(cx).text().clone();
                let next = open.buffer.hear(found, |text| is_text(&rope, text));
                self.follow(next, window, cx);
            }
            (_, OnDisk::Text(document)) => {
                let text = document.text.clone();
                self.open(Buffer::new(*document), text, window, cx);
            }
            (_, OnDisk::Unreadable(why)) => {
                self.shown = Shown::Remark(why.into());
                self.forget_outline();
            }
            (_, OnDisk::Missing) => {
                self.shown = Shown::Remark(t!("This file is not there any more").into());
                self.forget_outline();
            }
        }
        if !matches!(self.news(), Some(News::Changed(_))) {
            self.compared = None;
        }
        cx.notify();
    }

    /// Shows the text of the file when there is a new one.
    fn follow(&mut self, next: Next, window: &mut Window, cx: &mut Context<Self>) {
        if let (Shown::Text(open), Next::Show) = (&mut self.shown, next) {
            let text = open.buffer.text().unwrap_or_default().to_owned();
            if open.shows_lossy && !open.buffer.is_lossy {
                // With a new history: undoing would bring back letters that were never in the file, and they could be saved.
                let buffer = open.buffer.clone();
                self.open(buffer, text, window, cx);
                self.languages.update(cx, |languages, _| languages.saved(&self.place.borrow()));
                return self.keep_draft(cx);
            }
            open.shows_lossy = open.buffer.is_lossy;
            // The editor takes no text while it is only for reading, not even ours.
            open.editor.update(cx, |editor, cx| editor.set_readonly(false, cx));
            if !is_text(open.editor.read(cx).text(), &text) {
                self.replacing += 1;
                replace(&open.editor, &text, window, cx);
            }
            open.editor.update(cx, |editor, cx| editor.set_readonly(open.buffer.is_lossy, cx));
            self.refresh_preview(cx);
            self.consult(cx);
            self.languages.update(cx, |languages, _| languages.saved(&self.place.borrow()));
        }
        self.measure(cx);
        self.keep_draft(cx);
    }

    /// Shows a place, now or as soon as the text is there.
    pub fn go(&mut self, goal: Goal, window: &mut Window, cx: &mut Context<Self>) {
        self.show_source(cx);
        let Shown::Text(open) = &self.shown else {
            self.goal = Some(goal);
            return;
        };
        let editor = open.editor.clone();
        self.select(goal, cx);
        editor.update(cx, |editor, cx| editor.focus(window, cx));
    }

    /// Where the user is, or wants to go as soon as the text is there. None at the beginning.
    pub fn cursor(&self, cx: &App) -> Option<Cursor> {
        if let Some(Goal { line, part }) = self.goal {
            return Some(Cursor { line, letters: part.unwrap_or_default().0 });
        }
        let editor = self.editor()?.read(cx);
        let (text, at) = (editor.text(), editor.selected_range().start);
        let line = text.offset_to_position(at).line;
        let letters = text.slice(text.line_start_offset(line as usize)..at).chars().count();
        (at > 0).then(|| Cursor { line: line + 1, letters: u32::try_from(letters).unwrap_or(u32::MAX) })
    }

    /// Leaves the keyboard where it is. The user may do something else by the time a file is read.
    fn select(&mut self, goal: Goal, cx: &mut Context<Self>) {
        let Shown::Text(open) = &self.shown else { return };
        open.editor.update(cx, |editor, cx| {
            let text = editor.text();
            let line = (goal.line.max(1) as usize - 1).min(text.lines_len().saturating_sub(1));
            let (start, end) = (text.line_start_offset(line), text.line_end_offset(line));
            let (from, to) = goal.part.unwrap_or_default();
            let place = |letters: u32| {
                let line = text.slice(start..end);
                start + line.chars().take(letters as usize).map(char::len_utf8).sum::<usize>()
            };
            editor.set_selected_range(place(from)..place(to), cx);
        });
    }

    /// Resolves when nobody saves or moves the file any more.
    fn free(&mut self) -> Option<async_channel::Receiver<()>> {
        (self.is_saving || self.is_held).then(|| {
            let (sender, free) = async_channel::bounded(1);
            self.waiting.push(sender);
            free
        })
    }

    fn release(&mut self) {
        // They wake up because their channel ends.
        self.waiting.clear();
    }

    /// Keeps the file from being written until [`Self::let_go`]. Resolves when the last save has ended.
    pub fn hold(&mut self, cx: &Context<Self>) -> Task<()> {
        cx.spawn(async move |view, cx| {
            while let Ok(Some(free)) = view.update(cx, |view, _| {
                let free = view.free();
                view.is_held |= free.is_none();
                free
            }) {
                // An error means that it is free.
                let _ = free.recv().await;
            }
        })
    }

    /// The file has another name now, or still the same.
    pub fn let_go(&mut self, path: Option<PathBuf>, cx: &mut Context<Self>) {
        self.is_held = false;
        if let Some(path) = path {
            self.languages.update(cx, |languages, _| languages.close(&self.place.borrow()));
            self.place.replace(self.root.join(&path));
            self.path = path;
            // Its pictures and links are looked for from the new folder. It may even be no Markdown any more.
            self.preview = None;
            self.consult(cx);
            if let Shown::Text(open) = &self.shown {
                let language = language_of(&self.path, &open.editor.read(cx).value()).unwrap_or("plaintext");
                open.editor.update(cx, |editor, cx| editor.set_highlighter(language, cx));
                let text = open.editor.read(cx).text().clone();
                self.start_outline(text, cx);
            }
        }
        self.release();
        cx.notify();
    }

    /// Writes the text into the file, after a save that is still running. Says why it did not.
    pub fn save(&mut self, by: SaveBy, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        self.saving_alone = None;
        cx.spawn(async move |view, cx| {
            let gone = || t!("the file was closed").to_owned();
            while let Some(free) = view.update(cx, |view, _| view.free()).map_err(|_| gone())? {
                // An error means that it is free.
                let _ = free.recv().await;
            }
            let Some((text, answer)) = view.update(cx, |view, cx| view.write(by, cx)).map_err(|_| gone())?? else {
                return Ok(());
            };
            let answer = answer.await;
            view.update(cx, |view, cx| view.written(by, text, answer, cx)).map_err(|_| gone())?
        })
    }

    #[expect(clippy::type_complexity, reason = "the text that is on its way, and how that ends")]
    fn write(
        &mut self,
        by: SaveBy,
        cx: &mut Context<Self>,
    ) -> Result<Option<(String, Task<Result<FileAnswer, String>>)>, String> {
        let Shown::Text(open) = &self.shown else { return Ok(None) };
        let is_back = matches!(open.buffer.news, News::Gone) && by == SaveBy::User;
        if !open.is_dirty && by != SaveBy::Force && !is_back {
            return Ok(None);
        }
        let Some(permit) = open.buffer.permit(by) else {
            return match by {
                SaveBy::Itself => Ok(None),
                _ => self.fail(text(NOT_UTF8), cx),
            };
        };
        let text = open.editor.read(cx).text().to_string();
        let ask = FileAsk::Save {
            path: self.path.clone(),
            text: text.clone(),
            form: open.buffer.form,
            over: permit.over,
            may_create: permit.may_create,
        };
        self.is_saving = true;
        self.files.update(cx, |files, cx| {
            files.wrote(&self.workspace, &self.path, None);
            Ok(Some((text, files.ask(self.workspace.clone(), ask, cx))))
        })
    }

    fn fail<T>(&mut self, why: impl Into<SharedString>, cx: &mut Context<Self>) -> Result<T, String> {
        let why = why.into();
        self.error = Some(why.clone());
        cx.notify();
        Err(why.into())
    }

    fn written(
        &mut self,
        by: SaveBy,
        text: String,
        answer: Result<FileAnswer, String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.is_saving = false;
        self.release();
        let mark = match &answer {
            Ok(FileAnswer::Saved { mark, .. }) => Some(*mark),
            _ => None,
        };
        // Looks that began before this moment may have seen the old file.
        self.files.update(cx, |files, cx| {
            files.wrote(&self.workspace, &self.path, mark);
            files.look(cx);
        });
        match answer {
            Ok(FileAnswer::Saved { stamp, .. }) => {
                if let Shown::Text(open) = &mut self.shown {
                    open.buffer.saved(text, stamp);
                }
                (self.error, self.compared, self.is_gone) = (None, None, false);
                self.measure(cx);
                self.consult(cx);
                // With letters typed meanwhile it is not the text on the disk. Tools read that one themselves.
                self.languages.update(cx, |languages, _| languages.saved(&self.place.borrow()));
                self.keep_draft(cx);
                cx.notify();
                Ok(())
            }
            // The next look brings the newer version, and the question what to do with it.
            Ok(FileAnswer::ChangedMeanwhile) => self.fail(kw_core::words::text(STALE), cx),
            Ok(FileAnswer::GoneMeanwhile) => {
                self.is_gone = true;
                if by == SaveBy::Itself { Ok(()) } else { self.fail(t!("The file is not there any more."), cx) }
            }
            Ok(_) => self.fail(t!("the daemon gave an answer to something else"), cx),
            Err(why) => self.fail(t!("The file was not saved: {why}", why = why), cx),
        }
    }

    fn overwrite(&mut self, cx: &mut Context<Self>) {
        self.save(SaveBy::Force, cx).detach();
    }

    fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Shown::Text(open) = &mut self.shown else { return };
        let next = open.buffer.take_theirs();
        (self.compared, self.error) = (None, None);
        self.follow(next, window, cx);
        window.focus(&self.focus_handle(cx), cx);
        cx.notify();
    }

    fn keep_mine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Shown::Text(open) = &mut self.shown else { return };
        open.buffer.keep_mine();
        (self.compared, self.error) = (None, None);
        self.measure(cx);
        self.keep_draft(cx);
        window.focus(&self.focus_handle(cx), cx);
        cx.notify();
    }

    fn compare(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Shown::Text(open) = &self.shown else { return };
        let News::Changed(document) = &open.buffer.news else { return };
        let texts = (Text::new(document.text.clone()), Text::new(open.editor.read(cx).text().to_string()));
        let (Some(disk), Some(mine)) = texts else {
            self.error = Some(t!("These versions are too long to be compared.").into());
            return cx.notify();
        };
        let hunks = compare(&disk, &mine, Whitespace::Shown);
        let rows = rows(&disk, &hunks, Some(3), |_| false);
        self.compared = Some(Rc::new(Compared { disk, mine, rows }));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Hands the text to the tools of its language, and starts those that do not run.
    pub fn consult(&mut self, cx: &mut Context<Self>) {
        self.consulting = None;
        let Shown::Text(open) = &self.shown else { return };
        let text = open.editor.read(cx).text().to_string();
        self.languages.update(cx, |languages, cx| languages.show(&self.root, &self.place.borrow(), &text, cx));
    }

    /// Shows what the tools have found. They were asked about an older text while somebody types, so everything after
    /// the change moves along.
    fn check(&mut self, cx: &mut Context<Self>) {
        let Shown::Text(open) = &self.shown else { return };
        cx.notify();
        let now = open.editor.read(cx).text().clone();
        let mut problems = Vec::new();
        for found in self.languages.read(cx).found(&self.place.borrow()) {
            if found.problems.is_empty() {
                continue;
            }
            let change = (!is_text(&now, &found.text)).then(|| difference(&found.text, &now.to_string()));
            let asked = Rope::from(&*found.text);
            let place = |at| {
                let at = asked.position_to_offset(&at);
                change.as_ref().map_or(at, |(old, new)| shifted(at, old, new)).min(now.len())
            };
            problems.extend(found.problems.iter().map(|item| {
                let range = place(item.range.start)..place(item.range.end);
                let mut item = Diagnostic::from(item.clone());
                item.range = now.offset_to_position(range.start)..now.offset_to_position(range.end);
                (range, item)
            }));
        }
        if problems.is_empty() && self.problems.is_empty() {
            return;
        }
        // The editor looks for them in this order.
        problems.sort_by_key(|(range, _)| (range.start, Reverse(range.end)));
        self.problems = problems;
        open.editor.update(cx, |editor, cx| {
            if let Some(shown) = editor.diagnostics_mut() {
                shown.reset(&now);
                shown.extend(self.problems.iter().map(|(_, item)| item.clone()));
            }
            cx.notify();
        });
    }

    pub fn problems(&self) -> impl Iterator<Item = &Diagnostic> {
        self.problems.iter().map(|(_, item)| item)
    }

    /// What the tools of this file do.
    pub fn status(&self, cx: &App) -> Option<SharedString> {
        self.languages.read(cx).status(&self.place.borrow())
    }

    /// What is wrong where the cursor is.
    fn problem_here(&self, cx: &App) -> Option<&Diagnostic> {
        let at = self.editor()?.read(cx).selected_range().start;
        let mut here = self.problems.iter().filter(|(range, _)| range.start <= at && at <= range.end);
        here.next_back().map(|(_, item)| item)
    }

    /// Goes to the next problem or the one before, and begins again at the other end.
    pub fn go_to_problem(&mut self, is_forward: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Shown::Text(open) = &self.shown else { return };
        let at = open.editor.read(cx).selected_range().start;
        let mut starts = self.problems.iter().map(|(range, _)| range.start);
        let next = if is_forward {
            starts.clone().find(|start| *start > at).or_else(|| starts.next())
        } else {
            starts.clone().rfind(|start| *start < at).or_else(|| starts.next_back())
        };
        if let Some(next) = next {
            open.editor.update(cx, |editor, cx| {
                editor.set_selected_range(next..next, cx);
                editor.focus(window, cx);
            });
            self.show_source(cx);
            cx.notify();
        }
    }

    /// Lets the formatter of the language write the text anew. Nothing changes when somebody types meanwhile.
    pub fn format(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Shown::Text(open) = &self.shown else { return };
        if open.buffer.is_lossy {
            return;
        }
        let (text, indent) = (open.editor.read(cx).text().clone(), open.editor.read(cx).indent_tab_size());
        let path = self.place.borrow().clone();
        let able = self.languages.update(cx, |languages, _| languages.able(Ability::Format, &path, &text));
        let Some(client) = able.into_iter().next() else {
            self.error = Some(t!("No program that formats this file is running.").into());
            return cx.notify();
        };
        let answer = client.format(&path, indent.tab_size, indent.hard_tabs);
        cx.spawn_in(window, async move |view, cx| {
            let answer = answer.recv().await;
            // Without a view there is nothing to format.
            let _ = view.update_in(cx, |view, window, cx| match (&view.shown, answer) {
                (Shown::Text(open), Ok(Ok(edits))) => {
                    let editor = open.editor.clone();
                    if *editor.read(cx).text() == text && !edits.is_empty() {
                        let formatted = formatted(&text, edits);
                        if !is_text(editor.read(cx).text(), &formatted) {
                            view.replacing += 1;
                            replace(&editor, &formatted, window, cx);
                        }
                        view.edited(cx);
                    }
                }
                (_, Ok(Err(kw_lsp::Fault::Refused(why)))) => {
                    view.error = Some(t!("The file was not formatted: {why}", why = why).into());
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
    }

    /// Follows a definition into another file. The editor goes to one in its own text by itself.
    fn going(&self, cx: &Context<Self>) -> ShowDocumentHandler {
        let view = cx.weak_entity();
        Rc::new(move |document: &ShowDocumentParams, _, cx| {
            let Some(path) = path_of(document.uri.as_str()) else { return false };
            let at = document.selection.unwrap_or_default().start;
            let goal = Goal { line: at.line + 1, part: Some((at.character, at.character)) };
            // A view that is gone has nobody who follows.
            view.update(cx, |view, cx| {
                let is_other = path != *view.place.borrow();
                if is_other {
                    cx.emit(EditorSignal::Go { path, goal });
                }
                is_other
            })
            .unwrap_or(false)
        })
    }

    /// Long lines go on in the next row, or do not.
    pub fn set_wraps(&mut self, wraps: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Shown::Text(open) = &self.shown {
            open.editor.update(cx, |editor, cx| editor.set_soft_wrap(wraps, window, cx));
        }
    }

    fn small(id: &'static str, label: &'static str, palette: Palette) -> Stateful<Div> {
        let button = div()
            .id(id)
            .flex_none()
            .px(dp(8.0))
            .py(dp(2.0))
            .border_1()
            .rounded(theme::ROUND)
            .border_color(palette.line);
        button.cursor_pointer().hover(|style| style.bg(palette.hover)).child(label)
    }

    pub fn reading(&self, cx: &App) -> Reading {
        if !is_markdown(&self.path) {
            return Reading::Source;
        }
        let usual = if self.store.read(cx).settings.edit.previews { Reading::Preview } else { Reading::Source };
        self.reading.unwrap_or(usual)
    }

    pub fn preview(&self) -> Option<&Preview> {
        self.preview.as_ref()
    }

    /// Pictures that the preview shows, relative to the workspace root.
    pub(crate) fn picture_paths(&self, cx: &App) -> Vec<PathBuf> {
        if self.reading(cx) == Reading::Source {
            return Vec::new();
        }
        self.preview.as_ref().map(|preview| preview.picture_paths(cx)).unwrap_or_default()
    }

    pub(crate) fn preview_mut(&mut self) -> Option<&mut Preview> {
        self.preview.as_mut()
    }

    /// Why the preview shows nothing of the file.
    pub fn obstacle(&self) -> Option<&SharedString> {
        self.obstacle.as_ref()
    }

    pub fn read_as(&mut self, reading: Reading, window: &mut Window, cx: &mut Context<Self>) {
        let had_focus = self.focus.contains_focused(window, cx);
        self.reading = Some(reading);
        if reading == Reading::Source {
            self.stop_finding(window, cx);
        }
        self.refresh_preview(cx);
        if had_focus {
            window.focus(&self.focus_handle(cx), cx);
        }
        cx.emit(EditorSignal::Watched);
        cx.notify();
    }

    /// Before something in the source is shown.
    fn show_source(&mut self, cx: &mut Context<Self>) {
        if self.reading(cx) == Reading::Preview {
            self.reading = Some(Reading::Source);
            cx.emit(EditorSignal::Watched);
            cx.notify();
        }
    }

    /// Draws what is typed or written by others, as far as somebody sees it.
    fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        let Shown::Text(open) = &self.shown else { return };
        if self.reading(cx) == Reading::Source {
            // The setting may bring the preview back.
            self.is_outdated = true;
            return;
        }
        if self.checking.is_some() {
            // One after the other, however fast somebody types.
            self.is_outdated = true;
            return;
        }
        self.is_outdated = false;
        let look = self.preview.as_ref().map(|preview| preview.look(cx)).unwrap_or_else(|| preview::first_look(cx));
        let checked = preview::check(open.editor.read(cx).text().to_string(), look);
        self.checking = Some(cx.spawn(async move |view, cx| {
            let checked = checked.await;
            // Without a view nobody reads it.
            let _ = view.update(cx, |view, cx| view.show_preview(checked, cx));
        }));
    }

    fn show_preview(&mut self, checked: Result<Checked, SharedString>, cx: &mut Context<Self>) {
        self.checking = None;
        match checked {
            Ok(checked) => {
                self.obstacle = None;
                match &mut self.preview {
                    Some(preview) => preview.show(checked, cx),
                    None => {
                        let view = cx.weak_entity();
                        let tell = move |signal, cx: &mut App| {
                            // Without a view nobody has clicked.
                            let _ = view.update(cx, |view, cx| view.hear_reader(signal, cx));
                        };
                        self.preview = Some(Preview::new(checked, tell, self.files.clone(), cx));
                        self.find_again(cx);
                    }
                }
            }
            Err(obstacle) => (self.preview, self.obstacle) = (None, Some(obstacle)),
        }
        if self.is_outdated {
            self.refresh_preview(cx);
        } else if let Some(wanted) = self.wanted.take()
            && let Some(preview) = &mut self.preview
        {
            let way = match &wanted {
                Goto::Name(name) => preview.go(name),
                Goto::Heading(at) => preview.go_to(*at),
            };
            match way {
                Way::There => {}
                Way::Hidden => {
                    // What hides it opens first.
                    self.wanted = Some(wanted);
                    self.refresh_preview(cx);
                }
                Way::Nowhere => {
                    if let Goto::Name(name) = wanted {
                        let trouble =
                            t!("There is no heading \u{201c}{heading}\u{201d} in this file", heading = one_line(&name));
                        cx.emit(EditorSignal::Trouble(trouble.into()));
                    }
                }
            }
        }
        cx.notify();
    }

    fn follow_cursor(&mut self, cx: &App) {
        let Shown::Text(open) = &self.shown else { return };
        let at = open.editor.read(cx).selected_range().start;
        if std::mem::replace(&mut self.followed, at) != at
            && self.reading(cx) == Reading::Both
            && let Some(preview) = &mut self.preview
        {
            preview.follow(at);
        }
    }

    /// Shows the place with this name, now or as soon as the text is there.
    pub fn show_place(&mut self, name: String, cx: &mut Context<Self>) {
        if !is_markdown(&self.path) {
            return;
        }
        self.wanted = Some(Goto::Name(name));
        if !matches!(self.shown, Shown::Text(_)) {
            return;
        }
        if self.reading(cx) == Reading::Source {
            self.reading = Some(Reading::Preview);
        }
        self.refresh_preview(cx);
        cx.notify();
    }

    /// Goes to a heading of the preview that begins here.
    pub(crate) fn show_heading(&mut self, at: usize, cx: &mut Context<Self>) {
        self.wanted = Some(Goto::Heading(at));
        self.refresh_preview(cx);
        cx.notify();
    }

    fn hear_reader(&mut self, signal: ReaderSignal, cx: &mut Context<Self>) {
        match signal {
            ReaderSignal::Follow(address) => self.follow_link(&address, cx),
            ReaderSignal::Turn(fold) => {
                if self.preview.as_mut().is_some_and(|preview| preview.turn(fold)) {
                    self.refresh_preview(cx);
                }
            }
            ReaderSignal::LoadPictures => {
                self.preview.iter_mut().for_each(Preview::load_pictures);
                cx.notify();
            }
            ReaderSignal::Pictures => cx.emit(EditorSignal::Watched),
        }
    }

    fn follow_link(&mut self, address: &str, cx: &mut Context<Self>) {
        let place = self.place.borrow().clone();
        match link(address, place.parent().unwrap_or(&self.root)) {
            Some(Link::Place(name)) => self.show_place(name, cx),
            Some(Link::File(link)) => cx.emit(EditorSignal::Follow(link)),
            Some(Link::Web(address)) => match links::Target::read(&address) {
                Some(links::Target::Web(address)) => cx.open_url(&address),
                _ => {
                    let trouble = t!("This address was not opened: it has letters that hide where it leads");
                    cx.emit(EditorSignal::Trouble(trouble.into()));
                }
            },
            None => {}
        }
    }

    fn readings(&self, reading: Reading, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let button = |id, label, own| {
            toggle(id, label, reading == own, palette)
                .on_click(cx.listener(move |view, _, window, cx| view.read_as(own, window, cx)))
        };
        let bar = div().flex().flex_none().items_center().gap(dp(6.0)).h(dp(30.0)).px(dp(12.0));
        bar.text_size(theme::SMALL)
            .border_b_1()
            .border_color(palette.line)
            .child(button("source", t!("Source"), Reading::Source))
            .child(button("both", t!("Side by side"), Reading::Both))
            .child(button("preview", t!("Preview"), Reading::Preview))
            .when(reading != Reading::Source, |bar| {
                let contents = toggle("contents", t!("Contents"), self.has_contents, palette);
                let has_headings = self.preview().is_some_and(|preview| !preview.headings().is_empty());
                let find = toggle("find-in-preview", t!("Find"), self.finding.is_some(), palette);
                bar.child(div().flex_1())
                    .child(find.on_click(cx.listener(|view, _, window, cx| view.find_in_preview(window, cx))))
                    .children(has_headings.then(|| {
                        contents.on_click(cx.listener(|view, _, _, cx| {
                            view.has_contents = !view.has_contents;
                            cx.notify();
                        }))
                    }))
            })
    }

    fn draw_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        // The setting may have been changed since the text came.
        let is_ready = self.preview.is_some() || self.obstacle.is_some();
        let is_for_others = self.preview.as_ref().is_some_and(|preview| preview.look(cx) != *preview.shown_look());
        if (self.is_outdated || is_for_others || !is_ready) && self.checking.is_none() {
            self.refresh_preview(cx);
        }
        if self.obstacle.is_some() {
            // There is nothing to look in, and nobody would see where they type.
            self.lose_finding(window, cx);
        }
        if let Some(obstacle) = &self.obstacle {
            return Self::remark(t!("There is no preview of this file"), obstacle.clone(), cx);
        }
        let place = self.place.borrow().clone();
        let mono = self.font.family.clone();
        let has_web = self.store.read(cx).settings.edit.web_pictures;
        let folder = place.parent().unwrap_or(&self.root);
        let Some(preview) = &mut self.preview else { return div().into_any_element() };
        let text = preview.draw(folder, &self.root, has_web, mono, window, cx);
        // It takes the keys when somebody has clicked into it, also beside the source.
        let text = div().flex_1().min_w_0().h_full().relative().child(text).children(self.finding_bar(cx));
        let text = text.on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
            if event.keystroke.modifiers.secondary(cx) && event.keystroke.key == "f" {
                cx.stop_propagation();
                view.find_in_preview(window, cx);
            } else if event.keystroke.key == "escape" && view.has_finding() {
                cx.stop_propagation();
                view.stop_finding(window, cx);
            }
        }));
        div().size_full().flex().child(text).children(self.contents(cx)).into_any_element()
    }

    /// Stands where a text would.
    fn remark(title: impl Into<SharedString>, text: SharedString, cx: &App) -> AnyElement {
        let palette = Palette::get(cx);
        let remark = div().flex().flex_col().gap(dp(6.0)).items_center().px(dp(24.0)).text_center();
        let remark = remark.child(div().font_weight(FontWeight::SEMIBOLD).child(title.into()));
        let remark = remark.child(div().text_color(palette.dim).child(text));
        div().size_full().flex().items_center().justify_center().child(remark).into_any_element()
    }

    fn draw_editor(&self, open: &Open) -> AnyElement {
        Editor::new(&open.editor)
            .appearance(false)
            .bordered(false)
            .readonly(open.buffer.is_lossy)
            .font_family(self.font.family.clone())
            .text_size(dp(TEXT))
            .size_full()
            .into_any_element()
    }

    /// What the user has to decide or to know, above the text.
    fn banner(&self, cx: &Context<Self>) -> Option<Div> {
        let palette = Palette::get(cx);
        let Shown::Text(open) = &self.shown else { return None };
        let row = |text: SharedString| {
            let row = div().flex().flex_none().flex_wrap().items_center().gap(dp(8.0)).px(dp(12.0)).py(dp(6.0));
            let row = row.bg(palette.panel).border_b_1().border_color(palette.line).text_size(theme::BODY);
            row.child(palette.mark(kw_core::graph::NodeState::Failed))
                .child(div().flex_1().min_w(dp(200.0)).child(text))
        };
        let overwrite = Self::small("overwrite", t!("Overwrite"), palette)
            .on_click(cx.listener(|view, _, _, cx| view.overwrite(cx)));
        match &open.buffer.news {
            News::Changed(_) => {
                let text = t!(
                    "This file changed on disk while you have unsaved edits. Overwrite replaces the newer disk content."
                );
                let compare = if self.compared.is_none() {
                    Self::small("compare", t!("Compare"), palette)
                        .on_click(cx.listener(|view, _, window, cx| view.compare(window, cx)))
                } else {
                    Self::small("compare", t!("Back to the text"), palette).on_click(cx.listener(
                        |view, _, window, cx| {
                            view.compared = None;
                            window.focus(&view.focus_handle(cx), cx);
                            cx.notify();
                        },
                    ))
                };
                let reload = Self::small("reload", t!("Reload from Disk"), palette);
                let reload = reload.on_click(cx.listener(|view, _, window, cx| view.reload(window, cx)));
                let keep = Self::small("keep", t!("Keep My Edits"), palette);
                let keep = keep.on_click(cx.listener(|view, _, window, cx| view.keep_mine(window, cx)));
                Some(row(text.into()).child(compare).child(reload).child(overwrite).child(keep))
            }
            News::Unreadable(why) => {
                Some(row(t!("The file on disk is another one now: {why}.", why = why).into()).child(overwrite))
            }
            News::Gone if open.is_dirty => Some(row(t!("This file was deleted. Saving creates it again.").into())),
            News::Gone | News::None => match &self.error {
                Some(why) => {
                    let close =
                        Self::small("dismiss", t!("Dismiss"), palette).on_click(cx.listener(|view, _, _, cx| {
                            view.error = None;
                            cx.notify();
                        }));
                    Some(row(why.clone()).child(close))
                }
                None if open.buffer.is_lossy => Some(row(text(NOT_UTF8).into())),
                None => None,
            },
        }
    }

    fn comparison(&self, compared: &Rc<Compared>, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let (own, font) = (compared.clone(), self.font.clone());
        let line = move |row: &Row| {
            let (text, line, sign, ground, color) = match *row {
                Row::Same { after, .. } => (&own.mine, after, " ", None, palette.faint),
                Row::Added(line) => (&own.mine, line, "+", Some(palette.added_ground), palette.added),
                Row::Removed(line) => (&own.disk, line, "\u{2212}", Some(palette.removed_ground), palette.removed),
                Row::Folded { lines, .. } => {
                    let row = div().h(dp(LINE)).pl(dp(60.0)).bg(palette.panel).text_color(palette.faint);
                    return row.child(t!("\u{22ef}  {lines} unchanged lines", lines = lines)).into_any_element();
                }
            };
            let drawn = draw(text.line(line), text.start(line), &[], &[], palette.hover);
            let number = div().w(dp(44.0)).flex_none().pr(dp(6.0)).text_right().text_color(palette.faint);
            div()
                .flex()
                .h(dp(LINE))
                .w_full()
                .whitespace_nowrap()
                .when_some(ground, |row, ground| row.bg(ground))
                .child(number.child((line + 1).to_string()))
                .child(div().w(dp(16.0)).flex_none().text_color(color).child(sign))
                .child(div().flex_1().min_w_0().overflow_hidden().child(StyledText::new(drawn.text)))
                .into_any_element()
        };
        let own = compared.clone();
        let list = uniform_list("comparison", compared.rows.len(), move |range, _, _| {
            own.rows[range].iter().map(&line).collect::<Vec<_>>()
        });
        let list = list.track_scroll(&self.scroll).size_full();
        let title = div().flex_none().px(dp(12.0)).py(dp(4.0)).text_size(theme::SMALL).text_color(palette.dim);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(title.child(t!("\u{2212} on disk   + your unsaved edits")))
            .child(div().flex_1().min_h_0().font(font).text_size(dp(TEXT)).line_height(dp(LINE)).child(list))
            .into_any_element()
    }

    fn drawn(sign: &'static str, color: gpui::Hsla) -> Div {
        div().flex().flex_none().items_center().child(icon(sign, dp(12.0), color))
    }

    /// The mark of a problem. Each has its own shape, like the states of agents.
    fn sign(severity: DiagnosticSeverity, palette: Palette) -> Div {
        match severity {
            DiagnosticSeverity::Error => Self::drawn(CLOSE, palette.danger),
            DiagnosticSeverity::Warning => Self::drawn(WARNING, palette.text),
            DiagnosticSeverity::Info | DiagnosticSeverity::Hint => Self::drawn(MINUS, palette.dim),
        }
    }

    /// Says what is wrong at the cursor, so that nobody needs the mouse for that.
    fn advice(&self, cx: &Context<Self>) -> Option<Div> {
        let palette = Palette::get(cx);
        let problem = self.problem_here(cx)?;
        let row = div().flex().flex_none().gap(dp(8.0)).px(dp(12.0)).py(dp(4.0)).bg(palette.panel);
        let row = row.border_t_1().border_color(palette.line).text_size(theme::BODY).max_h(dp(120.0)).overflow_hidden();
        let source = [problem.source.clone(), problem.code.clone()].into_iter().flatten();
        let source = source.map(String::from).collect::<Vec<_>>().join(" ");
        Some(
            row.child(Self::sign(problem.severity, palette))
                .child(div().flex_1().min_w_0().child(problem.message.clone()))
                .child(div().flex_none().text_color(palette.dim).child(source)),
        )
    }

    fn counts(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let palette = Palette::get(cx);
        let count = |wanted| self.problems().filter(|problem| problem.severity == wanted).count();
        let kinds = [DiagnosticSeverity::Error, DiagnosticSeverity::Warning];
        let kinds = kinds.map(|kind| (kind, count(kind))).into_iter().filter(|(_, count)| *count > 0);
        let parts = kinds
            .map(|(kind, count)| div().flex().gap(dp(3.0)).child(Self::sign(kind, palette)).child(count.to_string()));
        let parts: Vec<_> = parts.collect();
        let row = div().id("problems").flex().flex_none().gap(dp(8.0)).cursor_pointer().children(parts);
        let go = cx.listener(|view, _, window, cx| view.go_to_problem(true, window, cx));
        (!self.problems.is_empty()).then(|| row.on_click(go))
    }

    fn footer(&self, open: &Open, reading: Reading, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let editor = open.editor.read(cx);
        let at = editor.cursor_position();
        let selected = editor.selected_range().len();
        let indent = editor.indent_tab_size();
        let indent =
            if indent.hard_tabs { t!("Tabs").to_owned() } else { t!("{count} spaces", count = indent.tab_size) };
        let mut form = vec![if open.buffer.form.crlf { "CRLF" } else { "LF" }];
        form.extend(open.buffer.form.bom.then_some("BOM"));
        let part = |text: String| div().flex_none().child(text);
        div()
            .flex()
            .flex_none()
            .items_center()
            .overflow_hidden()
            .gap(dp(14.0))
            .h(dp(22.0))
            .px(dp(12.0))
            .bg(palette.panel)
            .border_t_1()
            .border_color(palette.line)
            .text_size(theme::SMALL)
            .text_color(palette.dim)
            // In a narrow place the state of the language server gives way first.
            .child(div().flex_1().min_w(dp(72.0)).truncate().child(self.path.display().to_string()))
            .children(self.counts(cx))
            .children(self.status(cx).map(|status| {
                div().flex_initial().min_w_0().max_w(dp(260.0)).truncate().text_color(palette.faint).child(status)
            }))
            .children(self.is_saving.then(|| part(t!("Saving\u{2026}").to_owned())))
            .children(
                (selected > 0 && reading != Reading::Preview)
                    .then(|| part(t!("{selected} selected", selected = selected))),
            )
            .children(
                (reading != Reading::Preview)
                    .then(|| part(t!("Ln {line}, Col {column}", line = at.line + 1, column = at.character + 1))),
            )
            .child(part(indent))
            .child(part(form.join(" ")))
            .child(part(editor.language_name().to_string()))
    }
}

impl FileView {
    /// The names of the declarations around the cursor, above the text.
    fn breadcrumb(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        self.outline.language?;
        let palette = Palette::get(cx);
        let row = |cx: &App| {
            div()
                .id("outline-breadcrumb")
                .flex()
                .flex_none()
                .items_center()
                .h(dp(22.0))
                .w_full()
                .overflow_hidden()
                .px(dp(12.0))
                .text_size(theme::SMALL)
                .border_b_1()
                .border_color(Palette::get(cx).line)
        };
        let reason = match self.outline.status {
            OutlineStatus::Timeout => Some(t!("The outline took too long to read, so it is not shown.")),
            OutlineStatus::Unavailable => Some(t!("The outline of this file cannot be read.")),
            _ => None,
        };
        if let Some(reason) = reason {
            return Some(row(cx).text_color(palette.dim).child(reason).into_any_element());
        }
        let Some(outline) = self.outline() else {
            return Some(row(cx).into_any_element());
        };
        let offset = match &self.shown {
            Shown::Text(open) => open.editor.read(cx).cursor(),
            _ => 0,
        };
        let from = self.outline_snapshot().map(|(generation, version, _)| (generation, version));
        let chain = outline.breadcrumb(offset);
        let reversed = chain.iter().enumerate().rev();
        let mut row = row(cx).flex_row_reverse().gap(dp(4.0));
        let last = chain.len().saturating_sub(1);
        for (position, &index) in reversed {
            let Some(symbol) = outline.symbols.get(index) else { continue };
            let identity = outline.identity(index);
            let mut segment = div()
                .id(("crumb", position))
                .flex_none()
                .px(dp(2.0))
                .rounded(theme::ROUND)
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .text_color(if position == last { palette.text } else { palette.dim })
                .child(symbol.name.clone());
            if let Some(identity) = identity {
                let source_unique = outline.find_after_change(&identity).is_some();
                segment = segment.on_click(cx.listener(move |view, _, window, cx| {
                    view.go_to_outline_identity_from(identity.clone(), from, source_unique, window, cx);
                }));
            }
            row = row.child(segment);
            if position > 0 {
                row = row.child(div().flex_none().text_color(palette.faint).child("\u{203a}"));
            }
        }
        Some(row.into_any_element())
    }
}

fn outline_status_while_loading(path: &Path) -> OutlineStatus {
    if Language::of(path).is_some() { OutlineStatus::Pending } else { OutlineStatus::Unsupported }
}

/// Takes one of the view's own replacements, which keep a waiting outline jump; a user's edit lets the jump go.
fn keep_pending_on_edit(replacing: &mut usize, pending: &mut Option<Identity>) {
    if *replacing > 0 {
        *replacing -= 1;
    } else {
        *pending = None;
    }
}

/// The text with these edits, whose places are all those of the old text.
fn formatted(text: &Rope, mut edits: Vec<TextEdit>) -> String {
    // Two at the same place keep their order.
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    let (whole, mut new, mut done) = (text.to_string(), String::new(), 0);
    for edit in edits {
        let range = text.position_to_offset(&edit.range.start)..text.position_to_offset(&edit.range.end);
        // They must not overlap. One that does is left out.
        if range.start < done || range.end < range.start {
            continue;
        }
        new.push_str(&whole[done..range.start]);
        new.push_str(&edit.new_text);
        done = range.end;
    }
    new + &whole[done..]
}

/// Changes only what differs.
fn replace(editor: &Entity<EditorState>, text: &str, window: &mut Window, cx: &mut App) {
    editor.update(cx, |editor, cx| {
        let old = editor.text().to_string();
        let (before, after) = difference(&old, text);
        let (selection, scroll) = (editor.selected_range(), editor.scroll_offset());
        let edit = lsp_types::TextEdit {
            range: lsp_types::Range {
                start: editor.text().offset_to_position(before.start),
                end: editor.text().offset_to_position(before.end),
            },
            new_text: text[after.clone()].to_owned(),
        };
        editor.apply_lsp_edits(&vec![edit], window, cx);
        let shift = |at| shifted(at, &before, &after);
        editor.set_selected_range(shift(selection.start)..shift(selection.end), cx);
        editor.set_scroll_offset(scroll, cx);
    });
}

impl Render for FileView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let reading = self.reading(cx);
        let shows_text = matches!(self.shown, Shown::Text(_)) && self.compared.is_none();
        let preview = (shows_text && reading != Reading::Source).then(|| self.draw_preview(window, cx));
        let readings = (shows_text && is_markdown(&self.path)).then(|| self.readings(reading, cx));
        let content = match (&self.shown, &self.compared) {
            (Shown::Text(_), Some(compared)) => self.comparison(compared, cx),
            (Shown::Text(open), None) => match preview {
                None => self.draw_editor(open),
                Some(preview) if reading == Reading::Preview => preview,
                Some(preview) => {
                    let half = || div().flex_1().flex_basis(px(0.0)).min_w_0().h_full();
                    let right = half().border_l_1().border_color(palette.line).child(preview);
                    div().size_full().flex().child(half().child(self.draw_editor(open))).child(right).into_any_element()
                }
            },
            (Shown::Loading, _) => div().into_any_element(),
            (Shown::Remark(text), _) => Self::remark(title(&self.path), text.clone(), cx),
        };
        let (advice, footer) = match &self.shown {
            Shown::Text(open) => {
                // There is no cursor in a preview.
                let advice = (reading != Reading::Preview).then(|| self.advice(cx)).flatten();
                (advice, Some(self.footer(open, reading, cx)))
            }
            _ => (None, None),
        };
        let breadcrumb =
            (matches!(self.shown, Shown::Text(_)) && self.compared.is_none()).then(|| self.breadcrumb(cx)).flatten();
        div()
            .key_context(CONTEXT)
            .on_action(cx.listener(|view, _: &FormatFile, window, cx| view.format(window, cx)))
            .on_action(cx.listener(|view, _: &NextProblem, window, cx| view.go_to_problem(true, window, cx)))
            .on_action(cx.listener(|view, _: &PreviousProblem, window, cx| view.go_to_problem(false, window, cx)))
            .on_action(cx.listener(|view, _: &TogglePreview, window, cx| {
                let is_shown = view.reading(cx) == Reading::Preview;
                view.read_as(if is_shown { Reading::Source } else { Reading::Preview }, window, cx);
            }))
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                let is_find = event.keystroke.modifiers.secondary(cx) && event.keystroke.key == "f";
                if is_find && view.reading(cx) == Reading::Preview {
                    cx.stop_propagation();
                    view.find_in_preview(window, cx);
                } else if view.reading(cx) == Reading::Preview
                    && !view.is_finding(window, cx)
                    && view.preview.as_ref().is_some_and(|preview| preview.press(event, window, cx))
                {
                    cx.stop_propagation();
                }
            }))
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.ground)
            .children(self.banner(cx))
            .children(readings)
            .children(breadcrumb)
            .child(div().flex_1().min_h_0().child(content))
            .children(advice)
            .children(footer)
    }
}

fn outline_goal_for(
    outline: Option<&Outline>,
    identity: &Identity,
    unchanged: bool,
    source_unique: bool,
) -> Option<Goal> {
    let outline = outline?;
    if unchanged {
        goal_in(outline, identity, false)
    } else if source_unique {
        goal_in(outline, identity, true)
    } else {
        None
    }
}

fn goal_in(outline: &Outline, identity: &Identity, after_change: bool) -> Option<Goal> {
    let index = if after_change { outline.find_after_change(identity) } else { outline.find(identity) }?;
    let symbol = outline.symbols.get(index)?;
    Some(Goal { line: symbol.line, part: Some((symbol.letter, symbol.letter)) })
}

/// What the tab of a file is called.
pub fn title(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::in_the_middle("a one b", "a two b", (2..5, 2..5))]
    #[case::longer("ab", "axxb", (1..1, 1..3))]
    #[case::repeated("aaa", "aa", (2..3, 2..2))]
    #[case::letters_of_several_bytes("x\u{e9}y", "x\u{e8}y", (1..3, 1..3))]
    #[case::same("abc", "abc", (3..3, 3..3))]
    fn given_new_version_of_a_text_when_comparing_then_only_the_part_that_differs_is_replaced(
        #[case] old: &str,
        #[case] new: &str,
        #[case] expected: (Range<usize>, Range<usize>),
    ) {
        // Given
        let (old, new) = (old.to_owned(), new.to_owned());

        // When
        let (before, after) = difference(&old, &new);

        // Then
        assert_eq!(format!("{}{}{}", &old[..before.start], &new[after.clone()], &old[before.end..]), new);
        assert_eq!((before, after), expected);
    }

    #[test]
    fn given_edits_of_a_formatter_when_applying_them_then_all_places_are_those_of_the_old_text() {
        // Given
        let edit = |start: (u32, u32), end: (u32, u32), text: &str| TextEdit {
            range: lsp_types::Range {
                start: lsp_types::Position::new(start.0, start.1),
                end: lsp_types::Position::new(end.0, end.1),
            },
            new_text: text.to_owned(),
        };
        let edits = vec![
            edit((1, 0), (1, 2), "    "),
            edit((0, 1), (0, 1), "b"),
            edit((0, 1), (0, 1), "c"),
            edit((1, 1), (1, 3), "overlaps"),
        ];

        // When
        let text = formatted(&Rope::from("ad\n  x\n"), edits);

        // Then
        assert_eq!(text, "abcd\n    x\n");
    }

    #[rstest]
    #[case::before(1, 1)]
    #[case::inside(4, 3)]
    #[case::after(8, 6)]
    fn given_cursor_when_a_part_of_the_text_is_replaced_then_it_stays_at_its_letter(
        #[case] cursor: usize,
        #[case] expected: usize,
    ) {
        // Given
        let (old, new) = (2..5, 2..3);

        // When
        let cursor = shifted(cursor, &old, &new);

        // Then
        assert_eq!(cursor, expected);
    }

    #[test]
    fn given_two_indistinguishable_declarations_after_change_when_planning_a_pending_jump_then_none_is_chosen() {
        // Given
        let outline = kw_core::outline::Outline {
            symbols: [(1, 0), (2, 10)]
                .into_iter()
                .map(|(line, at)| kw_core::outline::Symbol {
                    name: "run".to_owned(),
                    signature: "same".to_owned(),
                    kind: kw_core::outline::Kind::Function,
                    line,
                    letter: 0,
                    letters: 3,
                    span: at..at + 10,
                    at,
                    depth: 0,
                    parent: None,
                })
                .collect(),
            ..kw_core::outline::Outline::default()
        };
        let wanted = outline.identity(0).unwrap();

        // When
        let after_change = goal_in(&outline, &wanted, true);
        let current = goal_in(&outline, &wanted, false);

        // Then
        assert!(after_change.is_none());
        assert!(current.is_some());
    }

    #[test]
    fn given_supported_and_unsupported_paths_when_loading_then_the_outline_status_is_pending_or_unsupported() {
        // Given
        let (supported, unsupported) = (Path::new("src/lib.rs"), Path::new("notes.md"));

        // When
        let statuses = (outline_status_while_loading(supported), outline_status_while_loading(unsupported));

        // Then
        assert_eq!(statuses, (OutlineStatus::Pending, OutlineStatus::Unsupported));
    }

    #[test]
    fn given_own_replacement_whose_edit_arrives_later_when_a_jump_waits_then_it_stays_until_the_user_types() {
        // Given
        let mut replacing = 0;
        let mut pending = Some(kw_core::outline::Identity {
            name: "run".to_owned(),
            kind: kw_core::outline::Kind::Function,
            signature: "same".to_owned(),
            path: Vec::new(),
            at: 0,
            line: 1,
        });

        // When the replacement call has ended before its queued edit event arrives, and the user types next.
        replacing += 1;
        keep_pending_on_edit(&mut replacing, &mut pending);
        let after_own = pending.is_some();
        keep_pending_on_edit(&mut replacing, &mut pending);

        // Then
        assert!(after_own);
        assert!(pending.is_none());
        assert_eq!(replacing, 0);
    }

    #[test]
    fn given_stale_choice_without_source_uniqueness_when_new_outline_has_one_match_then_no_goal() {
        // Given
        let outline = Outline {
            symbols: [kw_core::outline::Symbol {
                name: "run".to_owned(),
                signature: "same".to_owned(),
                kind: kw_core::outline::Kind::Function,
                line: 2,
                letter: 0,
                letters: 3,
                span: 10..20,
                at: 10,
                depth: 0,
                parent: None,
            }]
            .into_iter()
            .collect(),
            ..Outline::default()
        };
        let identity = outline.identity(0).unwrap();

        // When
        let stale = outline_goal_for(Some(&outline), &identity, false, false);
        let unique = outline_goal_for(Some(&outline), &identity, false, true);

        // Then
        assert!(stale.is_none());
        assert!(unique.is_some());
    }
}
