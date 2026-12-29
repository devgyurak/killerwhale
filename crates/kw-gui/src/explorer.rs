//! The files of the selected workspace, as a tree.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, ClickEvent, ClipboardItem, Context, Div, DragMoveEvent, Entity, EventEmitter,
    ExternalPaths, FocusHandle, Focusable, InteractiveElement, IntoElement, KeyDownEvent, ParentElement, Render,
    ScrollStrategy, SharedString, StatefulInteractiveElement, Styled, Subscription, UniformListScrollHandle,
    WeakEntity, Window, div, uniform_list,
};
use gpui_component::input::{Escape, Input, InputEvent, InputState};
use gpui_component::menu::{ContextMenuExt, PopupMenu, PopupMenuItem};
use kw_app::api::{FileAnswer, FileAsk};
use kw_core::explorer::{Row, RowKind, above, decorate, only_folder, rows};
use kw_core::files::check_name;
use kw_core::git::ChangeKind;
use kw_core::id::WorkspaceId;
use kw_core::path::FileName;
use kw_core::source_control::WorkingTree;

use crate::assets::{CLOSE, COLLAPSE, NEW_FOLDER, OUTSIDE, PLUS, arrow, icon};
use crate::bring::Bringing;
use crate::file_icons::{file_icon, folder_icon};
use crate::files::Files;
use crate::review::{color_of, letter};
use crate::store::Store;
use crate::theme::{self, Palette, dp};
use crate::tool::tool;
use crate::trees::Trees;

const ROW: f32 = 23.0;
const STEP: f32 = 12.0;
/// Rows a page is long, for the keys that move by one.
const PAGE: usize = 10;

/// What another part of the window has to do.
pub enum ExplorerSignal {
    Open {
        path: PathBuf,
        keeps: bool,
    },
    Move {
        from: PathBuf,
        to: PathBuf,
    },
    Trash(PathBuf),
    FindIn(PathBuf),
    Terminal(PathBuf),
    /// The keyboard goes back to the tabs.
    Leave,
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Naming {
    New { folder: PathBuf, is_folder: bool },
    Rename(PathBuf),
}

struct Field {
    naming: Naming,
    input: Entity<InputState>,
    error: Option<&'static str>,
    _events: Subscription,
}

/// A file that is dragged to another folder.
struct Dragged {
    path: PathBuf,
}

struct Ghost(SharedString);

impl Render for Ghost {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let ghost =
            div().px(dp(8.0)).py(dp(3.0)).bg(palette.panel).border_1().rounded(theme::ROUND).border_color(palette.line);
        ghost.text_size(theme::BODY).text_color(palette.text).child(self.0.clone())
    }
}

pub struct Explorer {
    store: Entity<Store>,
    files: Entity<Files>,
    trees: Entity<Trees>,
    shown: Option<WorkspaceId>,
    expanded: BTreeSet<FileName>,
    rows: Rc<Vec<Row>>,
    marks: HashMap<PathBuf, ChangeKind>,
    /// The tree that the marks belong to.
    tree: Option<Arc<WorkingTree>>,
    selected: Option<PathBuf>,
    field: Option<Field>,
    /// Shown as soon as it has a row.
    goal: Option<PathBuf>,
    /// Opened by the user. Folders with nothing but this one folder in them are opened as well.
    opening: Option<PathBuf>,
    pub(crate) bringing: Bringing,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subscriptions: [Subscription; 3],
}

impl EventEmitter<ExplorerSignal> for Explorer {}

impl Focusable for Explorer {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Explorer {
    pub fn new(store: Entity<Store>, files: Entity<Files>, trees: Entity<Trees>, cx: &mut Context<Self>) -> Self {
        let subscriptions = [
            cx.observe(&store, |explorer, _, cx| explorer.follow(cx)),
            cx.observe(&files, |explorer, _, cx| explorer.arrange(cx)),
            cx.observe(&trees, |explorer, _, cx| explorer.decorate(cx)),
        ];
        let mut explorer = Self {
            store,
            files,
            trees,
            shown: None,
            expanded: BTreeSet::new(),
            rows: Rc::default(),
            marks: HashMap::new(),
            tree: None,
            selected: None,
            field: None,
            goal: None,
            opening: None,
            bringing: Bringing::default(),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        explorer.follow(cx);
        explorer
    }

    /// Fits the workspace and the open folders that the store knows.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let shown = store.selected().map(|workspace| workspace.id.clone());
        let expanded = shown.as_ref().and_then(|id| store.ui.files.get(id)).map(|files| &files.expanded);
        let is_same = expanded.map_or(self.expanded.is_empty(), |expanded| *expanded == self.expanded);
        if shown == self.shown && is_same {
            return;
        }
        self.expanded = expanded.cloned().unwrap_or_default();
        if shown != self.shown {
            self.shown = shown;
            (self.selected, self.field, self.goal, self.opening) = (None, None, None, None);
            self.decorate(cx);
        }
        self.arrange(cx);
    }

    fn decorate(&mut self, cx: &mut Context<Self>) {
        let tree = self.shown.as_ref().and_then(|id| self.trees.read(cx).of(id)).and_then(|known| known.tree.clone());
        let is_same = match (&tree, &self.tree) {
            (Some(new), Some(old)) => Arc::ptr_eq(new, old),
            (None, None) => true,
            _ => false,
        };
        if !is_same {
            self.marks = tree.as_ref().map(|tree| decorate(&tree.files)).unwrap_or_default();
            self.tree = tree;
            cx.notify();
        }
    }

    fn arrange(&mut self, cx: &mut Context<Self>) {
        let listings = self.shown.as_ref().and_then(|id| self.files.read(cx).listings(id));
        let named = match &self.field {
            Some(Field { naming: Naming::Rename(path), .. }) => Some(path.as_path()),
            _ => None,
        };
        self.rows = Rc::new(listings.map(|listings| rows(listings, &self.expanded, named)).unwrap_or_default());
        // A folder with nothing but a folder in it is not worth a click of its own.
        if let (Some(folder), Some(listings)) = (self.opening.take(), listings) {
            match only_folder(listings, &folder) {
                Some(only) => {
                    let next = folder.join(&only.name);
                    self.opening = Some(next.clone());
                    self.set_open(&next, true, cx);
                }
                None if !listings.contains_key(&folder) => self.opening = Some(folder),
                None => {}
            }
        }
        if let Some(at) = self.goal.as_ref().and_then(|goal| self.rows.iter().position(|row| row.path == *goal)) {
            self.selected = self.goal.take();
            self.scroll.scroll_to_item(at, ScrollStrategy::Center);
        }
        cx.notify();
    }

    /// Folders whose content somebody sees.
    pub fn folders(&self) -> Vec<PathBuf> {
        let is_seen = |folder: &Path| above(folder).iter().all(|above| self.expanded.contains(above.as_path()));
        let seen = self.expanded.iter().map(|folder| folder.0.clone()).filter(|folder| is_seen(folder));
        std::iter::once(PathBuf::new()).chain(seen).collect()
    }

    pub fn labels(&self) -> Vec<String> {
        self.rows.iter().map(|row| format!("{}{}", "  ".repeat(row.depth), row.label)).collect()
    }

    pub(crate) fn shown(&self) -> Option<&WorkspaceId> {
        self.shown.as_ref()
    }

    pub(crate) fn files(&self) -> Entity<Files> {
        self.files.clone()
    }

    pub(crate) fn is_closed(&self, folder: &Path) -> bool {
        !folder.as_os_str().is_empty() && !self.expanded.contains(folder)
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    fn change_expanded(&mut self, change: impl FnOnce(&mut BTreeSet<FileName>), cx: &mut Context<Self>) {
        let Some(workspace) = self.shown.clone() else { return };
        change(&mut self.expanded);
        let expanded = self.expanded.clone();
        self.store.update(cx, |store, cx| {
            store.ui.files.entry(workspace).or_default().expanded = expanded;
            store.save(cx);
        });
        self.arrange(cx);
    }

    fn set_open(&mut self, folder: &Path, is_open: bool, cx: &mut Context<Self>) {
        let name = FileName(folder.to_path_buf());
        self.change_expanded(
            |expanded| {
                if is_open {
                    expanded.insert(name);
                } else {
                    expanded.remove(&name);
                }
            },
            cx,
        );
    }

    pub(crate) fn open(&mut self, folder: &Path, cx: &mut Context<Self>) {
        self.opening = Some(folder.to_path_buf());
        self.set_open(folder, true, cx);
    }

    fn toggle(&mut self, folder: &Path, cx: &mut Context<Self>) {
        if self.expanded.contains(folder) {
            self.set_open(folder, false, cx);
        } else {
            self.open(folder, cx);
        }
    }

    pub fn collapse_all(&mut self, cx: &mut Context<Self>) {
        self.opening = None;
        self.change_expanded(BTreeSet::clear, cx);
    }

    /// Opens the folders above a file and scrolls to it.
    pub fn reveal(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.selected.as_deref() == Some(path) || self.field.is_some() {
            return;
        }
        self.goal = Some(path.to_path_buf());
        self.opening = None;
        self.change_expanded(|expanded| expanded.extend(above(path).into_iter().map(FileName)), cx);
    }

    fn at(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.rows.iter().position(|row| row.path == *selected && !row.is_remark())
    }

    fn select(&mut self, at: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.rows.get(at) {
            self.selected = Some(row.path.clone());
            self.scroll.scroll_to_item(at, ScrollStrategy::Top);
            cx.notify();
        }
    }

    /// Goes this many rows on, over those that are only remarks.
    fn step(&mut self, by: isize, cx: &mut Context<Self>) {
        let places: Vec<_> = (0..self.rows.len()).filter(|at| !self.rows[*at].is_remark()).collect();
        let Some(last) = places.len().checked_sub(1) else { return };
        let now = self.at().and_then(|at| places.iter().position(|place| *place == at));
        let next = match now {
            Some(now) => now.saturating_add_signed(by).min(last),
            None if by < 0 => last,
            None => 0,
        };
        self.select(places[next], cx);
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // The keys of the text field are its own.
        if !self.focus.is_focused(window) {
            return;
        }
        let stroke = &event.keystroke;
        let (mods, key) = (stroke.modifiers, stroke.key.as_str());
        let row = self.at().map(|at| (at, self.rows[at].clone()));
        let is_plain = !mods.platform && !mods.control && !mods.alt;
        match (key, row) {
            ("up", _) if is_plain => self.step(-1, cx),
            ("down", _) if is_plain => self.step(1, cx),
            ("pageup", _) => self.step(-PAGE.cast_signed(), cx),
            ("pagedown", _) => self.step(PAGE.cast_signed(), cx),
            ("home", _) => self.step(isize::MIN, cx),
            ("end", _) => self.step(isize::MAX, cx),
            ("escape", _) => cx.emit(ExplorerSignal::Leave),
            ("left", Some((_, row))) if is_plain => match row.kind {
                RowKind::Folder { is_open: true, .. } => self.set_open(&row.path, false, cx),
                _ => {
                    let folder = self.rows.iter().enumerate().rev();
                    let is_above =
                        |other: &Row| other.is_folder() && other.path != row.path && row.path.starts_with(&other.path);
                    if let Some((at, _)) = folder.into_iter().find(|(_, other)| is_above(other)) {
                        self.select(at, cx);
                    }
                }
            },
            ("right", Some((_, row))) if is_plain => match row.kind {
                RowKind::Folder { is_open: false, .. } => self.toggle(&row.path, cx),
                RowKind::Folder { .. } => self.step(1, cx),
                _ => {}
            },
            ("space", Some((_, row))) if is_plain => self.activate(&row, false, cx),
            ("enter", Some((_, row))) if is_plain => self.name(Naming::Rename(row.path), window, cx),
            ("delete", Some((_, row))) => cx.emit(ExplorerSignal::Trash(row.path)),
            ("backspace", Some((_, row))) if mods.platform => cx.emit(ExplorerSignal::Trash(row.path)),
            ("c", Some((_, row))) if mods.alt && (mods.platform || mods.shift) => {
                self.copy_path(&row.path, mods.platform && mods.shift, cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn activate(&mut self, row: &Row, keeps: bool, cx: &mut Context<Self>) {
        self.selected = Some(row.path.clone());
        if row.is_folder() {
            self.toggle(&row.path, cx);
        } else {
            cx.emit(ExplorerSignal::Open { path: row.path.clone(), keeps });
        }
        cx.notify();
    }

    fn copy_path(&self, path: &Path, is_relative: bool, cx: &mut Context<Self>) {
        let root = self.store.read(cx).selected().map(|workspace| workspace.path.as_path().to_path_buf());
        let path = if is_relative { path.to_path_buf() } else { root.unwrap_or_default().join(path) };
        cx.write_to_clipboard(ClipboardItem::new_string(path.display().to_string()));
    }

    /// Asks for a name where the file is, or is going to be.
    fn name(&mut self, naming: Naming, window: &mut Window, cx: &mut Context<Self>) {
        let old = match &naming {
            Naming::Rename(path) => path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            Naming::New { folder, .. } => {
                if !folder.as_os_str().is_empty() && !self.expanded.contains(folder.as_path()) {
                    self.set_open(folder, true, cx);
                }
                String::new()
            }
        };
        // The name without its end is what people change.
        let stem = old.rfind('.').filter(|at| *at > 0).unwrap_or(old.len());
        let input = cx.new(|cx| InputState::new(window, cx).default_value(old));
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.set_selected_range(0..stem, cx);
        });
        let events = cx.subscribe_in(&input, window, |explorer, _, event, window, cx| match event {
            InputEvent::PressEnter { .. } => explorer.finish(window, cx),
            InputEvent::Change => {
                if let Some(field) = &mut explorer.field {
                    field.error = None;
                    cx.notify();
                }
            }
            // Clicking elsewhere is no yes.
            InputEvent::Blur => explorer.stop_naming(cx),
            InputEvent::Focus => {}
        });
        self.field = Some(Field { naming, input, error: None, _events: events });
        self.arrange(cx);
    }

    fn stop_naming(&mut self, cx: &mut Context<Self>) {
        self.field = None;
        self.arrange(cx);
    }

    fn finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = &mut self.field else { return };
        let text = field.input.read(cx).value().trim().to_owned();
        let is_unchanged = match &field.naming {
            Naming::Rename(path) => path.file_name().is_some_and(|name| *name == *text),
            Naming::New { .. } => false,
        };
        if text.is_empty() || is_unchanged {
            window.focus(&self.focus, cx);
            return self.stop_naming(cx);
        }
        let name = match check_name(&text) {
            Ok(name) => name,
            Err(why) => {
                field.error = Some(why);
                return cx.notify();
            }
        };
        let naming = field.naming.clone();
        window.focus(&self.focus, cx);
        self.stop_naming(cx);
        match naming {
            Naming::Rename(from) => {
                let to = from.with_file_name(name);
                cx.emit(ExplorerSignal::Move { from, to });
            }
            Naming::New { folder, is_folder } => self.create(folder.join(name), is_folder, cx),
        }
    }

    fn create(&mut self, path: PathBuf, is_folder: bool, cx: &mut Context<Self>) {
        let Some(workspace) = self.shown.clone() else { return };
        let ask = FileAsk::Create { path: path.clone(), is_folder };
        let done = self.files.update(cx, |files, cx| files.ask(workspace.clone(), ask, cx));
        self.then(workspace, done, cx, move |explorer, _, cx| {
            explorer.reveal(&path, cx);
            if !is_folder {
                cx.emit(ExplorerSignal::Open { path, keeps: true });
            }
        });
    }

    fn duplicate(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(workspace) = self.shown.clone() else { return };
        let done = self.files.update(cx, |files, cx| files.ask(workspace.clone(), FileAsk::Copy { path }, cx));
        self.then(workspace, done, cx, |explorer, answer, cx| {
            if let FileAnswer::Copied(FileName(copy)) = answer {
                explorer.reveal(&copy, cx);
            }
        });
    }

    /// Goes on when it is done, as long as the same workspace is shown.
    fn then(
        &self,
        workspace: WorkspaceId,
        done: gpui::Task<Result<FileAnswer, String>>,
        cx: &Context<Self>,
        go_on: impl FnOnce(&mut Self, FileAnswer, &mut Context<Self>) + 'static,
    ) {
        cx.spawn(async move |explorer, cx| {
            let answer = done.await;
            explorer.update(cx, |explorer, cx| match answer {
                Ok(answer) if explorer.shown.as_ref() == Some(&workspace) => go_on(explorer, answer, cx),
                Ok(_) => {}
                Err(why) => cx.emit(ExplorerSignal::Failed(why)),
            })
        })
        .detach();
    }

    /// The folder in which something new belongs, for a click on this row.
    fn folder_of(row: Option<&Row>) -> PathBuf {
        match row {
            Some(row) if row.is_folder() || row.is_remark() => row.path.clone(),
            Some(row) => row.path.parent().map(Path::to_path_buf).unwrap_or_default(),
            None => PathBuf::new(),
        }
    }

    fn menu(explorer: &WeakEntity<Self>, row: Option<&Row>, menu: PopupMenu) -> PopupMenu {
        type Act = Rc<dyn Fn(&mut Explorer, &mut Window, &mut Context<Explorer>)>;
        let item = |label: &'static str, act: Act| {
            let explorer = explorer.clone();
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                // The window with the panel may be closing.
                let _ = explorer.update(cx, |explorer, cx| act(explorer, window, cx));
            })
        };
        let folder = Self::folder_of(row);
        let new = |is_folder| -> Act {
            let naming = Naming::New { folder: folder.clone(), is_folder };
            Rc::new(move |explorer, window, cx| explorer.name(naming.clone(), window, cx))
        };
        let mut menu =
            menu.item(item(t!("New File\u{2026}"), new(false))).item(item(t!("New Folder\u{2026}"), new(true)));
        let find = folder.clone();
        menu = menu.item(item(
            t!("Find in Folder\u{2026}"),
            Rc::new(move |_, _, cx| cx.emit(ExplorerSignal::FindIn(find.clone()))),
        ));
        let terminal = folder.clone();
        menu = menu.item(item(
            t!("Open in Terminal"),
            Rc::new(move |_, _, cx| cx.emit(ExplorerSignal::Terminal(terminal.clone()))),
        ));
        let Some(row) = row.filter(|row| !row.is_remark()) else {
            return menu
                .separator()
                .item(item(t!("Collapse All"), Rc::new(|explorer, _, cx| explorer.collapse_all(cx))));
        };
        let path = &row.path;
        let with = |act: fn(&mut Explorer, &Path, &mut Window, &mut Context<Explorer>)| -> Act {
            let path = path.clone();
            Rc::new(move |explorer, window, cx| act(explorer, &path, window, cx))
        };
        menu = menu
            .separator()
            .item(item(t!("Copy Path"), with(|explorer, path, _, cx| explorer.copy_path(path, false, cx))))
            .item(item(t!("Copy Relative Path"), with(|explorer, path, _, cx| explorer.copy_path(path, true, cx))))
            .separator()
            .item(item(
                t!("Rename\u{2026}"),
                with(|explorer, path, window, cx| {
                    explorer.name(Naming::Rename(path.to_path_buf()), window, cx);
                }),
            ));
        if !row.is_folder() {
            menu = menu.item(item(t!("Duplicate"), with(|explorer, path, _, cx| explorer.duplicate(path.into(), cx))));
        }
        menu.item(item(t!("Delete"), with(|_, path, _, cx| cx.emit(ExplorerSignal::Trash(path.to_path_buf())))))
    }

    fn row(&self, at: usize, row: &Row, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        #[expect(clippy::cast_precision_loss, reason = "folders are not nested that deep")]
        let left = dp(10.0 + STEP * row.depth as f32);
        let base = div().id(("row", at)).w_full().flex().items_center().gap(dp(5.0)).h(dp(ROW)).pl(left).pr(dp(10.0));
        let base = base.rounded(theme::ROUND);
        let base = base.text_size(theme::BODY);
        let is_ignored = match row.kind {
            RowKind::Remark { is_error } => {
                let color = if is_error { palette.danger } else { palette.faint };
                return base.text_color(color).child(div().truncate().child(row.label.clone())).into_any_element();
            }
            RowKind::Folder { is_ignored, .. } | RowKind::File { is_ignored, .. } => is_ignored,
        };
        let mark = self.marks.get(&row.path).copied();
        let color = match mark {
            Some(kind) => color_of(kind, &palette),
            None if is_ignored => palette.faint,
            None => palette.text,
        };
        let sign = match row.kind {
            RowKind::Folder { is_open, .. } => Some(arrow(is_open, dp(12.0), palette.dim).into_any_element()),
            RowKind::File { is_link: true, .. } => Some(icon(OUTSIDE, dp(12.0), palette.dim).into_any_element()),
            _ => None,
        };
        let quiet = if is_ignored { palette.faint } else { palette.dim };
        let picture = match row.kind {
            RowKind::Folder { is_open, .. } => folder_icon(is_open, quiet).into_any_element(),
            _ => file_icon(&row.path, quiet).into_any_element(),
        };
        let is_selected = self.selected.as_ref() == Some(&row.path);
        let (own, folder) = (row.clone(), Self::folder_of(Some(row)));
        let is_target = self.target(cx).is_some_and(|target| row.path == target);
        let (under, into) = (folder.clone(), folder.clone());
        let (explorer, shown) = (cx.weak_entity(), row.clone());
        base.cursor_pointer()
            .text_color(color)
            .when(is_ignored, |row| row.italic())
            .when(is_selected, |row| row.bg(palette.selected))
            .when(!is_selected, |row| row.hover(|style| style.bg(palette.hover)))
            .when(is_target, |row| row.bg(palette.selected))
            .child(div().w(dp(12.0)).flex_none().text_color(palette.dim).children(sign))
            .child(picture)
            .child(div().flex_1().min_w_0().truncate().child(row.label.clone()))
            // A folder only has the color: it did not change itself.
            .children(mark.filter(|_| !row.is_folder()).map(|kind| div().flex_none().child(letter(kind))))
            .on_click(cx.listener(move |explorer, event: &ClickEvent, window, cx| {
                window.focus(&explorer.focus, cx);
                match event.click_count() {
                    0 | 1 => explorer.activate(&own, false, cx),
                    // The first click has opened it only for a look.
                    2 if !own.is_folder() => explorer.activate(&own, true, cx),
                    _ => {}
                }
            }))
            .on_drag(Dragged { path: row.path.clone() }, |dragged, _, _, cx| {
                let name = dragged.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
                cx.new(|_| Ghost(name.into()))
            })
            .on_drop(cx.listener(move |explorer, dragged: &Dragged, _, cx| {
                cx.stop_propagation();
                explorer.dropped(dragged, &folder, cx);
            }))
            .on_drag_move(cx.listener(move |explorer, event: &DragMoveEvent<ExternalPaths>, _, cx| {
                explorer.dragged_over_row(at, &under, event, cx);
            }))
            .on_drop(cx.listener(move |explorer, files: &ExternalPaths, _, cx| {
                cx.stop_propagation();
                explorer.bring(files, &into, cx);
            }))
            .context_menu(move |menu, _, _| Self::menu(&explorer, Some(&shown), menu))
            .into_any_element()
    }

    fn dropped(&self, dragged: &Dragged, folder: &Path, cx: &mut Context<Self>) {
        let Some(name) = dragged.path.file_name() else { return };
        // Into the folder where it is, or a folder into itself: nothing to do.
        if dragged.path.parent() != Some(folder) && !folder.starts_with(&dragged.path) {
            cx.emit(ExplorerSignal::Move { from: dragged.path.clone(), to: folder.join(name) });
        }
    }

    fn field_row(&self, field: &Field, depth: usize, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        #[expect(clippy::cast_precision_loss, reason = "folders are not nested that deep")]
        let left = dp(10.0 + STEP * depth as f32);
        let border = if field.error.is_some() { palette.danger } else { palette.dim };
        let input = div()
            .flex_1()
            .min_w_0()
            .h(dp(ROW))
            .flex()
            .items_center()
            .border_1()
            .rounded(theme::ROUND)
            .border_color(border);
        let input = input.bg(palette.ground).child(Input::new(&field.input).appearance(false).bordered(false));
        div()
            .w_full()
            .h(dp(ROW))
            .flex()
            .items_center()
            .pl(left)
            .pr(dp(6.0))
            .capture_action(cx.listener(|explorer, _: &Escape, window, cx| {
                window.focus(&explorer.focus, cx);
                explorer.stop_naming(cx);
            }))
            .child(input)
            .into_any_element()
    }

    /// What can be done with all files, for the bar above the panel.
    pub fn tools(explorer: &Entity<Self>, cx: &App) -> Div {
        let palette = Palette::get(cx);
        let small = |id: &'static str, sign, hint, act: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let explorer = explorer.clone();
            tool(id, sign, hint, palette).on_click(move |_, window, cx| {
                explorer.update(cx, |explorer, cx| act(explorer, window, cx));
            })
        };
        div()
            .flex()
            .gap(dp(4.0))
            .child(small("new-file", PLUS, t!("New file"), |explorer, window, cx| explorer.new_here(false, window, cx)))
            .child(small("new-folder", NEW_FOLDER, t!("New folder"), |explorer, window, cx| {
                explorer.new_here(true, window, cx);
            }))
            .child(small("collapse", COLLAPSE, t!("Collapse all folders"), |explorer, _, cx| explorer.collapse_all(cx)))
    }

    /// Something new beside the selected file, or in the selected folder.
    pub fn new_here(&mut self, is_folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let folder = Self::folder_of(self.at().map(|at| &self.rows[at]));
        self.name(Naming::New { folder, is_folder }, window, cx);
    }

    /// Rows, with the field for a name among them. The number is how deep the field stands.
    fn lines(&self) -> Vec<Result<usize, usize>> {
        let mut lines: Vec<_> = (0..self.rows.len()).map(Ok).collect();
        match self.field.as_ref().map(|field| &field.naming) {
            Some(Naming::Rename(path)) => {
                if let Some(at) = self.rows.iter().position(|row| row.path == *path && !row.is_remark()) {
                    lines[at] = Err(self.rows[at].depth);
                }
            }
            Some(Naming::New { folder, .. }) => {
                let row = self.rows.iter().position(|row| row.path == *folder && row.is_folder());
                match row {
                    Some(at) => lines.insert(at + 1, Err(self.rows[at].depth + 1)),
                    None => lines.insert(0, Err(0)),
                }
            }
            None => {}
        }
        lines
    }
}

impl Render for Explorer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let explorer = cx.entity();
        let lines = self.lines();
        let list = uniform_list("files", lines.len(), move |range, _, cx| {
            explorer.update(cx, |explorer, cx| {
                let rows = explorer.rows.clone();
                let line = |line: &Result<usize, usize>| match (*line, &explorer.field) {
                    (Ok(at), _) => rows.get(at).map(|row| explorer.row(at, row, cx)),
                    (Err(depth), Some(field)) => Some(explorer.field_row(field, depth, cx)),
                    (Err(_), None) => None,
                };
                lines[range].iter().filter_map(line).collect::<Vec<_>>()
            })
        });
        let error = self.field.as_ref().and_then(|field| field.error).map(|why| {
            let row = div().flex_none().px(dp(12.0)).py(dp(6.0)).text_size(theme::SMALL);
            row.text_color(palette.danger).child(why)
        });
        let own = cx.weak_entity();
        let ground = div().id("files-ground").flex_1().min_h_0();
        let ground = ground.on_drop(cx.listener(|explorer, dragged: &Dragged, _, cx| {
            explorer.dropped(dragged, Path::new(""), cx);
        }));
        let ground = ground.on_drag_move(cx.listener(|explorer, event: &DragMoveEvent<ExternalPaths>, _, cx| {
            explorer.dragged_over_ground(event, cx);
        }));
        let ground = ground.on_drop(cx.listener(|explorer, files: &ExternalPaths, _, cx| {
            explorer.bring(files, Path::new(""), cx);
        }));
        let is_target = self.target(cx).is_some_and(|target| target.as_os_str().is_empty());
        let ground = ground.when(is_target, |ground| ground.bg(palette.hover));
        let ground = ground.child(list.track_scroll(&self.scroll).size_full());
        div()
            .key_context("Explorer")
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::key))
            .size_full()
            .flex()
            .flex_col()
            .child(ground.context_menu(move |menu, _, _| Self::menu(&own, None, menu)))
            .children(error)
            .children(self.progress().map(|(text, can_stop)| {
                let row = div().flex_none().flex().items_center().px(dp(12.0)).py(dp(6.0)).text_size(theme::SMALL);
                let stop = tool("stop-copying", CLOSE, t!("Stop copying"), palette);
                let stop =
                    can_stop.then(|| stop.on_click(cx.listener(|explorer, _, _, cx| explorer.stop_bringing(cx))));
                row.text_color(palette.dim).child(div().flex_1().child(text)).children(stop)
            }))
    }
}
