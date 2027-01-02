//! What the main window does with files: their tabs, what is not saved yet, and moving or deleting them while they are
//! open.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, AppContext, AsyncWindowContext, Context, Entity, Focusable, SharedString, Subscription, WeakEntity, Window,
};
use kw_app::api::{FileAnswer, FileAsk, NewSession, Request};
use kw_core::buffer::SaveBy;
use kw_core::files::{Names, Target, moved};
use kw_core::id::{SessionId, WorkspaceId};
use kw_core::layout::{Content, TabId};
use kw_core::markdown::FileLink;
use kw_core::path::{FileName, one_line};
use kw_core::ui::Side;

use crate::dialogs::Modal;
use crate::editor::{EditorSignal, FileView, Goal, Sources, title};
use crate::explorer::{Explorer, ExplorerSignal};
use crate::files::{Files, Watched};
use crate::finder::Finder;
use crate::household;
use crate::link::off_thread;
use crate::shell::Shell;
use crate::store::Connection;
use crate::{links, terminal};

/// Files without unsaved text that stay ready while nobody sees them, with their history and where the cursor was.
const MOST_CLEAN: usize = 16;

pub(crate) struct OpenFile {
    pub view: Entity<FileView>,
    _signals: Subscription,
}

/// The names of the files in a workspace, from the last time somebody wanted to open one.
pub(crate) type KnownNames = Option<(WorkspaceId, Arc<Names>)>;

/// How something is taken away.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Away {
    Trash,
    Forever,
}

/// Where a file may be that a program has named: from the folder of the terminal, or from the root. `git diff` writes
/// `a/` and `b/` before names.
fn candidates(path: &Path, folder: Option<&Path>, root: Option<&Path>, home: Option<&Path>) -> Vec<PathBuf> {
    if let Ok(rest) = path.strip_prefix("~") {
        return home.map(|home| home.join(rest)).into_iter().collect();
    }
    if path.is_absolute() {
        return vec![path.to_path_buf()];
    }
    // These begin at the root, wherever git runs, unless it was told otherwise.
    let bare = ["a", "b"].into_iter().find_map(|side| path.strip_prefix(side).ok());
    let places = [(folder, Some(path)), (root, Some(path)), (root, bare), (folder, bare)];
    places.into_iter().filter_map(|(at, name)| Some(at?.join(name?))).collect()
}

impl Shell {
    fn is_view_of(open: &OpenFile, workspace: &WorkspaceId, path: &Path, cx: &App) -> bool {
        let view = open.view.read(cx);
        view.workspace == *workspace && view.path == path
    }

    /// The view of a file, when it is in memory.
    pub(crate) fn view_ready(&self, workspace: &WorkspaceId, path: &Path, cx: &App) -> Option<&Entity<FileView>> {
        self.files_open.iter().find(|open| Self::is_view_of(open, workspace, path, cx)).map(|open| &open.view)
    }

    /// The view of a file. Reads it when nobody has looked at it for a while.
    pub(crate) fn file_view(
        &mut self,
        workspace: &WorkspaceId,
        path: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<FileView> {
        if let Some(at) = self.files_open.iter().position(|open| Self::is_view_of(open, workspace, path, cx)) {
            let open = self.files_open.remove(at);
            let view = open.view.clone();
            self.files_open.push(open);
            return view;
        }
        let (sources, font) = (self.sources(), terminal::font(&self.settings, cx));
        let store = self.store.read(cx);
        let own = store.state.workspaces.iter().find(|own| own.id == *workspace);
        // One that is not there has no files, and nothing is asked about them.
        let root = own.map(|own| own.path.as_path().to_path_buf()).unwrap_or_default();
        let place = (workspace.clone(), root, path.to_path_buf());
        let view = cx.new(|cx| FileView::new(place, sources, font, window, cx));
        let signals = cx.subscribe_in(&view, window, |shell, view, signal, window, cx| {
            match signal {
                EditorSignal::Edited => {}
                EditorSignal::Go { path, goal } => {
                    return shell.go_to(&view.read(cx).workspace.clone(), path, *goal, window, cx);
                }
                EditorSignal::Follow(link) => {
                    return shell.follow_link(view.read(cx).workspace.clone(), link.clone(), window, cx);
                }
                EditorSignal::Trouble(trouble) => {
                    shell.trouble = Some(trouble.clone());
                    return cx.notify();
                }
                EditorSignal::Watched => {
                    cx.defer_in(window, |shell, _, cx| shell.watch_files(cx));
                    return;
                }
            }
            let (workspace, content) = {
                let view = view.read(cx);
                (view.workspace.clone(), Content::File(FileName(view.path.clone())))
            };
            shell.store.update(cx, |store, cx| {
                if let Some(layout) = store.ui.layouts.get_mut(&workspace)
                    && let Some(tab) = layout.find(&content)
                {
                    layout.pin(tab);
                    store.save(cx);
                }
            });
        });
        self.files_open.push(OpenFile { view: view.clone(), _signals: signals });
        self.files.update(cx, |files, cx| files.forget(workspace, path, cx));
        self.watch_files(cx);
        view
    }

    fn sources(&self) -> Sources {
        Sources { files: self.files.clone(), store: self.store.clone(), languages: self.languages.clone() }
    }

    /// Shows a place that is told by a whole path.
    fn go_to(&mut self, workspace: &WorkspaceId, path: &Path, goal: Goal, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.store.read(cx).selected().filter(|selected| selected.id == *workspace);
        let Some(root) = selected.map(|selected| selected.path.clone()) else { return };
        if let Ok(inside) = path.strip_prefix(root.as_path()) {
            return self.open_file(inside.to_path_buf(), false, Some(goal), window, cx);
        }
        self.trouble = Some(t!("This is defined outside of the workspace: {path}", path = path.display()).into());
        cx.notify();
    }

    /// Opens what a link in a terminal leads to.
    pub fn open_target(
        &mut self,
        session: &SessionId,
        target: &links::Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (path, goal) = match target {
            links::Target::Web(address) => return cx.open_url(address),
            links::Target::File { path, line, column } => {
                let part = column.map(|column| (column.saturating_sub(1), column.saturating_sub(1)));
                (path.clone(), line.map(|line| Goal { line, part }))
            }
        };
        let store = self.store.read(cx);
        let Some(workspace) = store.selected().map(|workspace| workspace.id.clone()) else { return };
        let session = store.state.sessions.iter().find(|own| own.id == *session);
        let folder = session.map(|session| session.cwd.clone());
        let root = store.selected().map(|workspace| workspace.path.as_path().to_path_buf());
        let places = candidates(&path, folder.as_deref(), root.as_deref(), std::env::home_dir().as_deref());
        // A folder in a network can keep us waiting.
        let found = off_thread(move || {
            places.into_iter().find_map(|place| place.canonicalize().ok().filter(|place| place.is_file()))
        });
        cx.spawn_in(window, async move |shell, cx| {
            let Ok(found) = found.recv().await else { return };
            // The window is gone.
            let _ = shell.update_in(cx, |shell, window, cx| match found {
                Some(file) => shell.show_found(&workspace, &file, goal, window, cx),
                None => {
                    shell.trouble = Some(t!("There is no such file: {path}", path = path.display()).into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Opens what a link in a file leads to.
    fn follow_link(&mut self, workspace: WorkspaceId, link: FileLink, window: &mut Window, cx: &mut Context<Self>) {
        let FileLink { path, line, column, place } = link;
        let wanted = path.clone();
        // A folder in a network can keep us waiting.
        let found = off_thread(move || path.canonicalize().ok().map(|path| (path.is_file(), path)));
        cx.spawn_in(window, async move |shell, cx| {
            let Ok(found) = found.recv().await else { return };
            // The window is gone.
            let _ = shell.update_in(cx, |shell, window, cx| {
                let refused = match found {
                    Some((true, file)) => {
                        let part = column.map(|column| (column - 1, column - 1));
                        shell.show_found(&workspace, &file, line.map(|line| Goal { line, part }), window, cx);
                        let view = place.and_then(|place| Some((place, shell.file_shown(window, cx)?)));
                        if let Some((place, view)) = view
                            && view.read(cx).is_at(&file)
                        {
                            view.update(cx, |view, cx| view.show_place(place, cx));
                        }
                        return;
                    }
                    Some((false, _)) => t!("This is a folder"),
                    None => t!("There is no such file"),
                };
                shell.trouble = Some(format!("{refused}: {}", one_line(&wanted.to_string_lossy())).into());
                cx.notify();
            });
        })
        .detach();
    }

    fn show_found(
        &mut self,
        workspace: &WorkspaceId,
        file: &Path,
        goal: Option<Goal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let selected = self.store.read(cx).selected().filter(|selected| selected.id == *workspace);
        let Some(root) = selected.map(|selected| selected.path.clone()) else { return };
        if let Ok(inside) = file.strip_prefix(root.as_path()) {
            return self.open_file(inside.to_path_buf(), true, goal, window, cx);
        }
        self.trouble = Some(t!("This file is outside of the workspace: {file}", file = file.display()).into());
        cx.notify();
    }

    /// Brings back the tools of the file in front. They may have ended while nobody looked at it.
    pub(crate) fn consult_shown(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let content = store.layout().and_then(|layout| layout.current()).map(|tab| &tab.content);
        let shown = match (content, &store.ui.selected) {
            (Some(Content::File(file)), Some(workspace)) => {
                self.files_open.iter().find(|open| Self::is_view_of(open, workspace, &file.0, cx))
            }
            _ => None,
        };
        let shown = shown.map(|open| open.view.clone());
        let id = shown.as_ref().map(Entity::entity_id);
        if self.consulted != id {
            self.consulted = id;
            if let Some(view) = shown {
                view.update(cx, FileView::consult);
            }
        }
    }

    /// Lets go of files that have no tab any more, and of those nobody has looked at for long.
    pub(crate) fn forget_files(&mut self, cx: &mut Context<Self>) {
        let layouts = &self.store.read(cx).ui.layouts;
        let has_tab = |open: &OpenFile| {
            let view = open.view.read(cx);
            let layout = layouts.get(&view.workspace);
            layout.is_some_and(|layout| {
                layout.tabs().any(|tab| matches!(&tab.content, Content::File(file) if file.0 == view.path))
            })
        };
        self.files_open.retain(has_tab);
        let clean: Vec<_> = self.files_open.iter().filter(|open| !open.view.read(cx).is_busy()).collect();
        if clean.len() > MOST_CLEAN {
            let oldest = clean[0].view.entity_id();
            self.files_open.retain(|open| open.view.entity_id() != oldest);
        }
    }

    /// The disk is only asked about what somebody sees.
    pub(crate) fn watch_files(&self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let selected = store.selected().filter(|_| store.connection == Connection::Live);
        let workspace = selected.map(|w| w.id.clone());
        let root = selected.map(|w| w.path.as_path().to_path_buf());
        let folders = if store.ui.side == Some(Side::Files) { self.explorer.read(cx).folders() } else { Vec::new() };
        let mut files = Vec::new();
        let mut pictures = Vec::new();
        for open in &self.files_open {
            let view = open.view.read(cx);
            if Some(&view.workspace) != workspace.as_ref() {
                continue;
            }
            files.push(view.path.clone());
            pictures.extend(view.picture_paths(cx));
        }
        files.sort();
        let mut unique = Vec::with_capacity(pictures.len());
        for picture in pictures {
            if !unique.contains(&picture) {
                unique.push(picture);
            }
        }
        self.files.update(cx, |files_seen, cx| {
            files_seen.watch(Watched { workspace, root, folders, files, pictures: unique }, cx)
        });
    }

    /// Whether a file was deleted, and whether something in it is not saved.
    pub(crate) fn look_of(&self, file: &FileName, cx: &App) -> (bool, bool) {
        let store = self.store.read(cx);
        let Some(workspace) = &store.ui.selected else { return (false, false) };
        match self.files_open.iter().find(|open| Self::is_view_of(open, workspace, &file.0, cx)) {
            Some(open) => (open.view.read(cx).is_gone(), open.view.read(cx).is_dirty()),
            None => (false, store.ui.files.get(workspace).is_some_and(|files| files.draft(&file.0).is_some())),
        }
    }

    pub fn file_shown(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<Entity<FileView>> {
        let store = self.store.read(cx);
        let content = store.layout()?.current()?.content.clone();
        let workspace = store.selected()?.id.clone();
        if let Content::File(file) = content { Some(self.file_view(&workspace, &file.0, window, cx)) } else { None }
    }

    /// Shows a file of the selected workspace, to keep it or only for a look.
    pub fn open_file(
        &mut self,
        path: PathBuf,
        keeps: bool,
        goal: Option<Goal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.store.read(cx).selected().map(|workspace| workspace.id.clone()) else { return };
        let file = FileName(path);
        let content = Content::File(file.clone());
        self.store.update(cx, |store, cx| {
            store.ui.files.entry(workspace.clone()).or_default().opened(&file);
            let change = |layout: &mut kw_core::layout::Layout| {
                if keeps {
                    let tab = layout.open(content);
                    layout.pin(tab);
                } else {
                    layout.peek(content);
                }
            };
            store.change_layout(change, cx);
        });
        let view = self.file_view(&workspace, &file.0, window, cx);
        if let Some(goal) = goal {
            view.update(cx, |view, cx| view.go(goal, window, cx));
        }
        if keeps || goal.is_some() {
            self.focus_tab(window, cx);
        }
        cx.notify();
    }

    /// Files below this folder with text that is not saved.
    pub fn unsaved(&self, workspace: &WorkspaceId, below: &Path, cx: &App) -> Vec<PathBuf> {
        let is_below = |path: &Path| below.as_os_str().is_empty() || path.starts_with(below);
        let views =
            || self.files_open.iter().map(|open| open.view.read(cx)).filter(|view| view.workspace == *workspace);
        let mut unsaved: Vec<_> = views().filter(|view| view.is_dirty()).map(|view| view.path.clone()).collect();
        let drafts = self.store.read(cx).ui.files.get(workspace).into_iter().flat_map(|files| &files.drafts);
        // A view knows better than what was kept a moment ago.
        let is_open = |path: &Path| views().any(|view| view.path == path);
        unsaved.extend(drafts.map(|draft| draft.path.0.clone()).filter(|path| !is_open(path)));
        unsaved.retain(|path| is_below(path));
        unsaved
    }

    pub(crate) fn has_unsaved(&self, cx: &App) -> bool {
        let store = self.store.read(cx);
        let mut places = store.ui.layouts.keys().chain(store.ui.files.keys());
        places.any(|workspace| !self.unsaved(workspace, Path::new(""), cx).is_empty())
    }

    /// Makes notes of what is open in ordinary reviews and both sides of a conflict comparison.
    pub(crate) fn keep_review_drafts(&mut self, cx: &mut Context<Self>) {
        self.keep_review_drafts_of(|_| true, cx);
    }

    /// The same for some worktrees only, before one of them goes away: the daemon counts what the window has saved.
    pub(crate) fn keep_review_drafts_of(&mut self, is_of: impl Fn(&WorkspaceId) -> bool, cx: &mut Context<Self>) {
        for open in self.reviews.iter().filter(|open| is_of(&open.workspace)) {
            open.view.update(cx, |review, cx| review.keep_draft(cx));
        }
        if let Some(clash) = &self.clash {
            for review in clash.reviews_of(is_of) {
                review.update(cx, |review, cx| review.keep_draft(cx));
            }
        }
    }

    /// May only the window go? The application that stays has what was typed, and gives it to the next window.
    pub fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if household::stays(cx) {
            self.keep_review_drafts(cx);
            self.files_open.iter().for_each(|open| open.view.update(cx, FileView::keep_draft));
            return true;
        }
        self.may_leave(window, cx)
    }

    /// May the application end? What was typed is kept by the daemon, so without one, or when it does not take it, it would be
    /// lost.
    pub fn may_leave(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.keep_review_drafts(cx);
        if !self.has_unsaved(cx) && !self.store.read(cx).has_unkept_remarks() {
            return true;
        }
        self.files_open.iter().for_each(|open| open.view.update(cx, FileView::keep_draft));
        let is_live = self.store.read(cx).connection == Connection::Live;
        if is_live && self.store.update(cx, |store, _| store.has_kept_all()) {
            return true;
        }
        self.ask_plain(Modal::Leave, window, cx);
        false
    }

    /// Ends the application, unless something would be lost.
    pub(crate) fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_leave(window, cx) {
            household::quit(cx);
        }
    }

    /// Closes the tab of a file, after a question when something in it is not saved.
    pub(crate) fn close_file(&mut self, tab: TabId, file: FileName, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.store.read(cx).selected().map(|workspace| workspace.id.clone()) else { return };
        if self.unsaved(&workspace, &file.0, cx).contains(&file.0) {
            let modal = Modal::Unsaved { workspace, tab, path: file.0, is_busy: false, error: None };
            self.ask_plain(modal, window, cx);
            return;
        }
        self.end_page(&workspace, tab, cx);
        self.focus_tab(window, cx);
    }

    /// The answer to the question before closing: save, or throw away.
    pub(crate) fn finish_closing(&mut self, saves: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Unsaved { workspace, tab, path, is_busy, error }) = &mut self.modal else { return };
        if *is_busy {
            return;
        }
        (*is_busy, *error) = (saves, None);
        let (workspace, tab, path, asked) = (workspace.clone(), *tab, path.clone(), self.asked);
        let view = self.file_view(&workspace, &path, window, cx);
        if !saves {
            view.update(cx, FileView::discard);
            return self.close_tab_of(&workspace, tab, window, cx);
        }
        let saved = view.update(cx, |view, cx| view.save(SaveBy::User, cx));
        cx.spawn_in(window, async move |shell, cx| {
            let saved = saved.await;
            let _ = shell.update_in(cx, |shell, window, cx| {
                // The user has changed their mind. What is asked by now may be the same question about newer text.
                if !shell.is_open(asked) {
                    return;
                }
                let why = match saved {
                    Ok(()) if !shell.unsaved(&workspace, &path, cx).contains(&path) => {
                        return shell.close_tab_of(&workspace, tab, window, cx);
                    }
                    // Somebody has changed it since.
                    Ok(()) => None,
                    Err(why) => Some(why),
                };
                if let Some(Modal::Unsaved { is_busy, error, .. }) = &mut shell.modal {
                    (*is_busy, *error) = (false, why);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn close_tab_of(&mut self, workspace: &WorkspaceId, tab: TabId, window: &mut Window, cx: &mut Context<Self>) {
        self.end_page(workspace, tab, cx);
        self.dismiss(window, cx);
    }

    fn views_below(&self, workspace: &WorkspaceId, below: &Path, cx: &App) -> Vec<Entity<FileView>> {
        let is_below = |view: &FileView| view.workspace == *workspace && view.path.starts_with(below);
        self.files_open.iter().filter(|open| is_below(open.view.read(cx))).map(|open| open.view.clone()).collect()
    }

    pub(crate) fn explored(&mut self, signal: &ExplorerSignal, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.store.read(cx).selected().cloned() else { return };
        match signal {
            ExplorerSignal::Open { path, keeps } => self.open_file(path.clone(), *keeps, None, window, cx),
            ExplorerSignal::Move { from, to } => self.move_file(workspace.id, from.clone(), to.clone(), window, cx),
            ExplorerSignal::Trash(path) => self.take_away(workspace.id, path.clone(), Away::Trash, window, cx),
            ExplorerSignal::FindIn(folder) => {
                self.show_side(Side::Search, cx);
                self.finder.update(cx, |finder, cx| finder.look_in(folder, window, cx));
            }
            ExplorerSignal::Terminal(folder) => {
                let dir = Some(workspace.path.as_path().join(folder));
                let new = NewSession { dir, workspace: None, command: Vec::new(), name: None, size: None };
                self.open_new(Request::CreateSession(new), None, None, None, window, cx);
            }
            ExplorerSignal::Leave => self.focus_tab(window, cx),
            ExplorerSignal::Failed(why) => {
                self.trouble = Some(why.clone().into());
                cx.notify();
            }
        }
    }

    pub fn explorer(&self) -> &Entity<Explorer> {
        &self.explorer
    }

    pub fn finder(&self) -> &Entity<Finder> {
        &self.finder
    }

    /// The last thing that went wrong.
    pub fn trouble(&self) -> Option<&SharedString> {
        self.trouble.as_ref()
    }

    /// Asks the disk at once and not only at the next turn.
    pub fn look_at_files(&self, cx: &mut App) {
        self.files.update(cx, Files::look);
    }

    /// Renames or moves something in the selected workspace.
    pub fn rename_file(&mut self, from: PathBuf, to: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.explored(&ExplorerSignal::Move { from, to }, window, cx);
    }

    /// Puts something of the selected workspace in the trash.
    pub fn trash_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.explored(&ExplorerSignal::Trash(path), window, cx);
    }

    /// Tabs, unsaved text, and everything else about a file go along.
    pub(crate) fn move_file(
        &mut self,
        workspace: WorkspaceId,
        from: PathBuf,
        to: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let views = self.views_below(&workspace, &from, cx);
        cx.spawn_in(window, async move |shell, cx| {
            hold(&views, cx).await;
            let ask = FileAsk::Move { from: from.clone(), to: to.clone() };
            let answer = ask_files(&shell, &workspace, ask, cx).await;
            let _ = shell.update_in(cx, |shell, window, cx| match answer {
                Ok(_) => shell.followed_move(&workspace, &from, &to, &views, window, cx),
                Err(why) => {
                    shell.stayed(&workspace, &views, cx);
                    shell.trouble =
                        Some(t!("\"{title}\" was not moved: {why}", title = title(&from), why = why).into());
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// These files are still where they were. What was written into them meanwhile has gone unheard.
    fn stayed(&mut self, workspace: &WorkspaceId, views: &[Entity<FileView>], cx: &mut Context<Self>) {
        for view in views {
            view.update(cx, |view, cx| view.let_go(None, cx));
            let path = view.read(cx).path.clone();
            self.files.update(cx, |files, cx| files.forget(workspace, &path, cx));
        }
    }

    fn followed_move(
        &mut self,
        workspace: &WorkspaceId,
        from: &Path,
        to: &Path,
        views: &[Entity<FileView>],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for view in views {
            view.update(cx, |view, cx| {
                let path = moved(&view.path, from, to);
                view.let_go(path, cx);
            });
        }
        self.store.update(cx, |store, cx| {
            if let Some(layout) = store.ui.layouts.get_mut(workspace) {
                layout.follow_move(from, to);
            }
            if let Some(files) = store.ui.files.get_mut(workspace) {
                files.follow_move(from, to);
            }
            store.save(cx);
        });
        for view in views {
            let path = view.read(cx).path.clone();
            self.files.update(cx, |files, cx| files.forget(workspace, &path, cx));
        }
        if self.store.read(cx).ui.selected.as_ref() == Some(workspace) {
            self.explorer.update(cx, |explorer, cx| explorer.reveal(to, cx));
        }
        let _ = window;
        cx.notify();
    }

    /// Puts something in the trash, or deletes it for good. What is not saved in it is saved before, so that the trash has
    /// all of it.
    pub(crate) fn take_away(
        &mut self,
        workspace: WorkspaceId,
        path: PathBuf,
        how: Away,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let unsaved = self.unsaved(&workspace, &path, cx);
        let unsaved: Vec<_> =
            unsaved.into_iter().map(|unsaved| self.file_view(&workspace, &unsaved, window, cx)).collect();
        let views = self.views_below(&workspace, &path, cx);
        cx.spawn_in(window, async move |shell, cx| {
            for view in unsaved {
                if let Err(why) = view.update(cx, |view, cx| view.save(SaveBy::User, cx)).await {
                    let _ = shell.update(cx, |shell, cx| {
                        shell.trouble =
                            Some(t!("\"{title}\" was not deleted: {why}", title = title(&path), why = why).into());
                        cx.notify();
                    });
                    return;
                }
            }
            hold(&views, cx).await;
            let ask = match how {
                Away::Trash => FileAsk::Trash { path: path.clone() },
                Away::Forever => FileAsk::Delete { path: path.clone() },
            };
            let answer = ask_files(&shell, &workspace, ask, cx).await;
            let _ = shell.update_in(cx, |shell, window, cx| {
                shell.stayed(&workspace, &views, cx);
                match answer {
                    // The user is busy with another dialog by now, and can delete it again after that.
                    Ok(FileAnswer::NoTrash { why }) if shell.modal.is_some() => {
                        shell.trouble =
                            Some(t!("\"{title}\" was not deleted: {why}", title = title(&path), why = why).into());
                    }
                    Ok(FileAnswer::NoTrash { why }) => {
                        shell.ask_plain(Modal::Delete { workspace, path, why }, window, cx);
                    }
                    Ok(_) => shell.taken_away(&workspace, &path, cx),
                    Err(why) => {
                        shell.trouble =
                            Some(t!("\"{title}\" was not deleted: {why}", title = title(&path), why = why).into())
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Closes the tabs of files that are gone. One in which somebody went on typing stays.
    fn taken_away(&mut self, workspace: &WorkspaceId, path: &Path, cx: &mut Context<Self>) {
        let unsaved = self.unsaved(workspace, path, cx);
        self.store.update(cx, |store, cx| {
            let Some(layout) = store.ui.layouts.get_mut(workspace) else { return };
            let is_gone = |content: &Content| match content {
                Content::File(file) => file.0.starts_with(path) && !unsaved.contains(&file.0),
                _ => false,
            };
            let gone: Vec<_> = layout.tabs().filter(|tab| is_gone(&tab.content)).map(|tab| tab.id).collect();
            gone.into_iter().for_each(|tab| layout.close(tab));
            store.save(cx);
        });
    }

    /// Saves the file that is shown, or every one that has something to save.
    pub(crate) fn save_files(&mut self, all: bool, window: &mut Window, cx: &mut Context<Self>) {
        let mut views = Vec::new();
        if all {
            let places: Vec<_> = self.store.read(cx).ui.layouts.keys().cloned().collect();
            for workspace in places {
                for path in self.unsaved(&workspace, Path::new(""), cx) {
                    views.push(self.file_view(&workspace, &path, window, cx));
                }
            }
        } else {
            views.extend(self.file_shown(window, cx));
        }
        for view in views {
            // The view shows what went wrong.
            view.update(cx, |view, cx| view.save(SaveBy::User, cx)).detach();
        }
    }

    /// What the text in the field for file names leads to.
    pub fn find_names(names: &Names, query: &str, recent: &[PathBuf]) -> (Vec<PathBuf>, Option<Goal>) {
        const MOST: usize = 50;
        let query = query.trim();
        let owned = |found: Vec<&Path>| found.into_iter().map(Path::to_path_buf).collect::<Vec<_>>();
        let target = Target::parse(query);
        let literal = owned(names.find(query, recent, MOST));
        // A file whose name looks like a place in another one.
        let Some(line) = target.line.filter(|_| !literal.iter().any(|path| *path == *Path::new(query))) else {
            return (literal, None);
        };
        let at = target.column.map(|column| (column.max(1) - 1, column.max(1) - 1));
        (owned(names.find(target.name, recent, MOST)), Some(Goal { line, part: at }))
    }

    pub(crate) fn recent_files(&self, cx: &App) -> Vec<PathBuf> {
        let store = self.store.read(cx);
        let files = store.selected().and_then(|workspace| store.ui.files.get(&workspace.id));
        files.into_iter().flat_map(|files| &files.recent).map(|file| file.0.clone()).collect()
    }

    /// Shows the file in the tab that is in front in the explorer, once.
    pub(crate) fn reveal_shown(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let content = store.layout().and_then(|layout| layout.current()).map(|tab| &tab.content);
        let shown = match (content, &store.ui.selected) {
            (Some(Content::File(file)), Some(workspace)) => Some((workspace.clone(), file.0.clone())),
            _ => None,
        };
        if store.ui.side == Some(Side::Files) && self.revealed != shown {
            if let Some((_, path)) = &shown {
                self.explorer.update(cx, |explorer, cx| explorer.reveal(path, cx));
            }
            self.revealed = shown;
        }
    }

    pub(crate) fn show_side(&mut self, side: Side, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| {
            store.ui.side = Some(side);
            store.save(cx);
        });
        self.reveal_shown(cx);
    }

    /// A key for a panel shows it, goes to it, and hides it when the keyboard is there already.
    pub(crate) fn toggle_side(&mut self, side: Side, window: &mut Window, cx: &mut Context<Self>) {
        let handle = match side {
            Side::Files => Some(self.explorer.focus_handle(cx)),
            Side::Search => Some(self.finder.focus_handle(cx)),
            Side::Changes => None,
        };
        let is_shown = self.store.read(cx).ui.side == Some(side);
        if is_shown && handle.as_ref().is_none_or(|handle| handle.contains_focused(window, cx)) {
            self.store.update(cx, |store, cx| {
                store.ui.hide_side();
                store.save(cx);
            });
            return self.focus_tab(window, cx);
        }
        self.show_side(side, cx);
        if let Some(handle) = handle {
            window.focus(&handle, cx);
        }
    }
}

/// Waits until none of them is being saved, and keeps it that way.
async fn hold(views: &[Entity<FileView>], cx: &mut AsyncWindowContext) {
    for view in views {
        view.update(cx, |view, cx| view.hold(cx)).await;
    }
}

async fn ask_files(
    shell: &WeakEntity<Shell>,
    workspace: &WorkspaceId,
    ask: FileAsk,
    cx: &mut AsyncWindowContext,
) -> Result<FileAnswer, String> {
    let files =
        shell.read_with(cx, |shell, _| shell.files.clone()).map_err(|_| t!("the window was closed").to_owned())?;
    files.update(cx, |files, cx| files.ask(workspace.clone(), ask, cx)).await
}
