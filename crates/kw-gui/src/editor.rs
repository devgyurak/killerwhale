//! A file in a tab: read, edited, and saved without losing what others write into it.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, Font, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString, Stateful, StatefulInteractiveElement, Styled,
    StyledText, Subscription, Task, UniformListScrollHandle, Window, actions, div, px, uniform_list,
};
use gpui_component::input::{Editor, EditorState, InputEvent, TabSize};
use gpui_component::{Rope, RopeExt};
use kw_app::api::{FileAnswer, FileAsk, FileState};
use kw_core::buffer::{Buffer, News, Next, OnDisk, SaveBy};
use kw_core::diff::{Row, Text, Whitespace, compare, rows};
use kw_core::id::WorkspaceId;
use kw_core::path::FileName;
use kw_core::text::Indent;
use kw_core::ui::Draft;

use crate::files::{FileNews, Files};
use crate::store::Store;
use crate::syntax::{draw, language, usual_indent};
use crate::theme::Palette;

pub const CONTEXT: &str = "File";
/// How soon unsaved text is kept for the next start.
const KEEP_AFTER: Duration = Duration::from_millis(500);
const SAVE_ALONE_AFTER: Duration = Duration::from_secs(1);
const TEXT: f32 = 12.5;
const LINE: f32 = 19.0;

const STALE: &str = "This file changed on disk since your edits. Compare, reload, or overwrite it.";
const NOT_UTF8: &str = "This file is not UTF-8 text. It can only be read, because saving it would lose bytes.";

actions!(killerwhale, [Save, ToggleFileWrap]);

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
}

struct Open {
    editor: Entity<EditorState>,
    buffer: Buffer,
    is_dirty: bool,
    _events: [Subscription; 2],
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
    files: Entity<Files>,
    store: Entity<Store>,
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
    keeping: Option<Task<()>>,
    saving_alone: Option<Task<()>>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _news: Subscription,
}

impl EventEmitter<EditorSignal> for FileView {}

impl Focusable for FileView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        match &self.shown {
            Shown::Text(open) if self.compared.is_none() => open.editor.focus_handle(cx),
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
        (workspace, path): (WorkspaceId, PathBuf),
        files: Entity<Files>,
        store: Entity<Store>,
        font: Font,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let news = cx.subscribe_in(&files, window, |view, _, news: &FileNews, window, cx| {
            if news.workspace == view.workspace && news.path == view.path {
                view.hear(&news.state, window, cx);
            }
        });
        let draft = store.read(cx).ui.files.get(&workspace).and_then(|files| files.draft(&path)).cloned();
        let mut view = Self {
            workspace,
            path,
            files,
            store,
            font,
            shown: Shown::Loading,
            is_gone: false,
            compared: None,
            is_saving: false,
            is_held: false,
            waiting: Vec::new(),
            error: None,
            goal: None,
            keeping: None,
            saving_alone: None,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _news: news,
        };
        if let Some(draft) = draft {
            view.open(Buffer::restored(&draft), draft.text, window, cx);
        }
        view
    }

    pub fn is_dirty(&self) -> bool {
        matches!(&self.shown, Shown::Text(open) if open.is_dirty)
    }

    /// Would something be lost or cut off without the view?
    pub fn is_busy(&self) -> bool {
        self.is_dirty() || self.is_saving || self.is_held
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

    fn open(&mut self, buffer: Buffer, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let language = language(&self.path).unwrap_or("plaintext");
        let indent = Indent::of(&text).unwrap_or_else(|| usual_indent(language));
        let wraps = self.store.read(cx).ui.edit.wraps;
        let editor = cx.new(|cx| {
            EditorState::new(window, cx)
                .language(language)
                .tab_size(TabSize { tab_size: indent.width, hard_tabs: indent.has_tabs })
                .soft_wrap(wraps)
                .default_value(text)
        });
        let events = [
            cx.subscribe_in(&editor, window, |view, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    view.edited(cx);
                }
            }),
            // The line that tells where the cursor is.
            cx.observe(&editor, |_, _, cx| cx.notify()),
        ];
        let had_focus = self.focus.is_focused(window);
        self.shown = Shown::Text(Open { editor, buffer, is_dirty: false, _events: events });
        self.measure(cx);
        if had_focus {
            window.focus(&self.focus_handle(cx), cx);
        }
        if let Some(goal) = self.goal.take() {
            self.go(goal, window, cx);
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
        self.keeping = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(KEEP_AFTER).await;
            // Without a view there is nothing to keep: whoever closed it has decided that.
            let _ = view.update(cx, Self::keep_draft);
        }));
        if self.is_dirty() && self.store.read(cx).ui.edit.saves_alone {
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
        self.keeping = None;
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
        (self.keeping, self.saving_alone) = (None, None);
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
            FileState::Binary { .. } => OnDisk::Unreadable("Binary file, cannot be displayed"),
            FileState::TooLarge { .. } => OnDisk::Unreadable("This file is too large to be edited here"),
            FileState::Missing => OnDisk::Missing,
            FileState::Failed(why) => {
                if !matches!(self.shown, Shown::Text(_)) {
                    self.shown = Shown::Remark(format!("The file could not be read: {why}").into());
                    cx.notify();
                }
                return;
            }
        };
        self.is_gone = matches!(found, OnDisk::Missing);
        let is_dirty = self.is_dirty();
        match (&mut self.shown, found) {
            (Shown::Text(_), OnDisk::Unreadable(why)) if !is_dirty => self.shown = Shown::Remark(why.into()),
            (Shown::Text(open), found) => {
                let rope = open.editor.read(cx).text().clone();
                let next = open.buffer.hear(found, |text| is_text(&rope, text));
                self.follow(next, window, cx);
            }
            (_, OnDisk::Text(document)) => {
                let text = document.text.clone();
                self.open(Buffer::new(*document), text, window, cx);
            }
            (_, OnDisk::Unreadable(why)) => self.shown = Shown::Remark(why.into()),
            (_, OnDisk::Missing) => self.shown = Shown::Remark("This file is not there any more".into()),
        }
        if !matches!(self.news(), Some(News::Changed(_))) {
            self.compared = None;
        }
        cx.notify();
    }

    /// Shows the text of the file when there is a new one.
    fn follow(&mut self, next: Next, window: &mut Window, cx: &mut Context<Self>) {
        if let (Shown::Text(open), Next::Show) = (&self.shown, next) {
            let text = open.buffer.text().unwrap_or_default().to_owned();
            replace(&open.editor, &text, window, cx);
        }
        self.measure(cx);
        self.keep_draft(cx);
    }

    /// Shows a place, now or as soon as the text is there.
    pub fn go(&mut self, goal: Goal, window: &mut Window, cx: &mut Context<Self>) {
        let Shown::Text(open) = &self.shown else {
            self.goal = Some(goal);
            return;
        };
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
            editor.focus(window, cx);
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
            self.path = path;
            let language = language(&self.path).unwrap_or("plaintext");
            if let Shown::Text(open) = &self.shown {
                open.editor.update(cx, |editor, cx| editor.set_highlighter(language, cx));
            }
        }
        self.release();
        cx.notify();
    }

    /// Writes the text into the file, after a save that is still running. Says why it did not.
    pub fn save(&mut self, by: SaveBy, cx: &mut Context<Self>) -> Task<Result<(), String>> {
        self.saving_alone = None;
        cx.spawn(async move |view, cx| {
            let gone = || "the file was closed".to_owned();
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
                _ => self.fail(NOT_UTF8, cx),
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
                self.keep_draft(cx);
                cx.notify();
                Ok(())
            }
            // The next look brings the newer version, and the question what to do with it.
            Ok(FileAnswer::ChangedMeanwhile) => self.fail(STALE, cx),
            Ok(FileAnswer::GoneMeanwhile) => {
                self.is_gone = true;
                if by == SaveBy::Itself { Ok(()) } else { self.fail("The file is not there any more.", cx) }
            }
            Ok(_) => self.fail("the daemon gave an answer to something else", cx),
            Err(why) => self.fail(format!("The file was not saved: {why}"), cx),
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
            self.error = Some("These versions are too long to be compared.".into());
            return cx.notify();
        };
        let hunks = compare(&disk, &mine, Whitespace::Shown);
        let rows = rows(&disk, &hunks, Some(3), |_| false);
        self.compared = Some(Rc::new(Compared { disk, mine, rows }));
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// Long lines go on in the next row, or do not.
    pub fn set_wraps(&mut self, wraps: bool, window: &mut Window, cx: &mut Context<Self>) {
        if let Shown::Text(open) = &self.shown {
            open.editor.update(cx, |editor, cx| editor.set_soft_wrap(wraps, window, cx));
        }
    }

    fn small(id: &'static str, label: &'static str, palette: Palette) -> Stateful<Div> {
        let button = div().id(id).flex_none().px(px(8.0)).py(px(2.0)).border_1().border_color(palette.line);
        button.cursor_pointer().hover(|style| style.bg(palette.hover)).child(label)
    }

    /// What the user has to decide or to know, above the text.
    fn banner(&self, cx: &Context<Self>) -> Option<Div> {
        let palette = Palette::get(cx);
        let Shown::Text(open) = &self.shown else { return None };
        let row = |text: SharedString| {
            let row = div().flex().flex_none().flex_wrap().items_center().gap(px(8.0)).px(px(12.0)).py(px(6.0));
            let row = row.bg(palette.panel).border_b_1().border_color(palette.line).text_size(px(12.0));
            row.child(palette.mark(kw_core::graph::NodeState::Failed))
                .child(div().flex_1().min_w(px(200.0)).child(text))
        };
        let overwrite =
            Self::small("overwrite", "Overwrite", palette).on_click(cx.listener(|view, _, _, cx| view.overwrite(cx)));
        match &open.buffer.news {
            News::Changed(_) => {
                let text = "This file changed on disk while you have unsaved edits. Overwrite replaces the newer disk content.";
                let compare = if self.compared.is_none() {
                    Self::small("compare", "Compare", palette)
                        .on_click(cx.listener(|view, _, window, cx| view.compare(window, cx)))
                } else {
                    Self::small("compare", "Back to the text", palette).on_click(cx.listener(|view, _, window, cx| {
                        view.compared = None;
                        window.focus(&view.focus_handle(cx), cx);
                        cx.notify();
                    }))
                };
                let reload = Self::small("reload", "Reload from Disk", palette);
                let reload = reload.on_click(cx.listener(|view, _, window, cx| view.reload(window, cx)));
                let keep = Self::small("keep", "Keep My Edits", palette);
                let keep = keep.on_click(cx.listener(|view, _, window, cx| view.keep_mine(window, cx)));
                Some(row(text.into()).child(compare).child(reload).child(overwrite).child(keep))
            }
            News::Unreadable(why) => {
                Some(row(format!("The file on disk is another one now: {why}.").into()).child(overwrite))
            }
            News::Gone if open.is_dirty => Some(row("This file was deleted. Saving creates it again.".into())),
            News::Gone | News::None => match &self.error {
                Some(why) => {
                    let close = Self::small("dismiss", "Dismiss", palette).on_click(cx.listener(|view, _, _, cx| {
                        view.error = None;
                        cx.notify();
                    }));
                    Some(row(why.clone()).child(close))
                }
                None if open.buffer.is_lossy => Some(row(NOT_UTF8.into())),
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
                    let row = div().h(px(LINE)).pl(px(60.0)).bg(palette.panel).text_color(palette.faint);
                    return row.child(format!("\u{22ef}  {lines} unchanged lines")).into_any_element();
                }
            };
            let drawn = draw(text.line(line), text.start(line), &[], &[], palette.hover);
            let number = div().w(px(44.0)).flex_none().pr(px(6.0)).text_right().text_color(palette.faint);
            div()
                .flex()
                .h(px(LINE))
                .w_full()
                .whitespace_nowrap()
                .when_some(ground, |row, ground| row.bg(ground))
                .child(number.child((line + 1).to_string()))
                .child(div().w(px(16.0)).flex_none().text_color(color).child(sign))
                .child(div().flex_1().min_w_0().overflow_hidden().child(StyledText::new(drawn.text)))
                .into_any_element()
        };
        let own = compared.clone();
        let list = uniform_list("comparison", compared.rows.len(), move |range, _, _| {
            own.rows[range].iter().map(&line).collect::<Vec<_>>()
        });
        let list = list.track_scroll(&self.scroll).size_full();
        let title = div().flex_none().px(px(12.0)).py(px(4.0)).text_size(px(11.0)).text_color(palette.dim);
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(title.child("\u{2212} on disk   + your unsaved edits"))
            .child(div().flex_1().min_h_0().font(font).text_size(px(TEXT)).line_height(px(LINE)).child(list))
            .into_any_element()
    }

    fn footer(&self, open: &Open, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let editor = open.editor.read(cx);
        let at = editor.cursor_position();
        let selected = editor.selected_range().len();
        let indent = editor.indent_tab_size();
        let indent = if indent.hard_tabs { "Tabs".to_owned() } else { format!("{} spaces", indent.tab_size) };
        let mut form = vec![if open.buffer.form.crlf { "CRLF" } else { "LF" }];
        form.extend(open.buffer.form.bom.then_some("BOM"));
        let part = |text: String| div().flex_none().child(text);
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(14.0))
            .h(px(22.0))
            .px(px(12.0))
            .bg(palette.panel)
            .border_t_1()
            .border_color(palette.line)
            .text_size(px(11.0))
            .text_color(palette.dim)
            .child(div().flex_1().min_w_0().truncate().child(self.path.display().to_string()))
            .children(self.is_saving.then(|| part("Saving\u{2026}".to_owned())))
            .children((selected > 0).then(|| part(format!("{selected} selected"))))
            .child(part(format!("Ln {}, Col {}", at.line + 1, at.character + 1)))
            .child(part(indent))
            .child(part(form.join(" ")))
            .child(part(editor.language_name().to_string()))
    }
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let content = match (&self.shown, &self.compared) {
            (Shown::Text(_), Some(compared)) => self.comparison(compared, cx),
            (Shown::Text(open), None) => Editor::new(&open.editor)
                .appearance(false)
                .bordered(false)
                .readonly(open.buffer.is_lossy)
                .font_family(self.font.family.clone())
                .text_size(px(TEXT))
                .size_full()
                .into_any_element(),
            (Shown::Loading, _) => div().into_any_element(),
            (Shown::Remark(text), _) => {
                let name = self.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
                let remark = div().flex().flex_col().gap(px(6.0)).items_center();
                let remark = remark.child(div().font_weight(FontWeight::SEMIBOLD).child(name));
                let remark = remark.child(div().text_color(palette.dim).child(text.clone()));
                div().size_full().flex().items_center().justify_center().child(remark).into_any_element()
            }
        };
        let footer = match &self.shown {
            Shown::Text(open) => Some(self.footer(open, cx)),
            _ => None,
        };
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.ground)
            .children(self.banner(cx))
            .child(div().flex_1().min_h_0().child(content))
            .children(footer)
    }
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
}
