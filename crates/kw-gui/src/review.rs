//! All changes of a workspace in one view.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, DispatchPhase, Div, Entity, FocusHandle, Focusable, Font, Hsla,
    InteractiveElement, IntoElement, KeyDownEvent, ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, ScrollEvent, SharedString, Stateful,
    StatefulInteractiveElement, Styled, StyledText, Subscription, Window, actions, canvas, div, list, px,
};
use gpui_component::input::Escape;
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use kw_app::api::{Failure, Look, Reply, Request};
use kw_core::diff::{Pair, Row, Text, Whitespace, side_by_side};
use kw_core::git::ChangeKind;
use kw_core::id::WorkspaceId;
use kw_core::notes::Commentable;
use kw_core::source_control::{Area, ChangedFile, Comparison, LineCount, Scope, WorkingTree, short_ref};
use kw_core::ui::ReviewStyle;

use crate::assets::{DOWN, UP, arrow};
use crate::classes::{ClassSignal, ClassView};
use crate::file_icons::file_icon;
use crate::ground::Ground;
use crate::link::{Shared, off_thread};
use crate::notes::{FRAME, Notes, NotesSignal, drag_scroll_step};
use crate::sheet::{Body, Item, Key, Line, Load, Sheet, load};
use crate::sideways::Sideways;
use crate::store::Store;
use crate::syntax::draw;
use crate::theme::{self, Palette, dp};
use crate::tool::{toggle, tool};
use crate::trees::pause;

pub const CONTEXT: &str = "Review";
const LINE: f32 = 19.0;
const HEADING: f32 = 30.0;
const TEXT: f32 = 12.5;
/// Files that are compared at once.
const MOST_AT_ONCE: usize = 3;
static NEXT_HOLD_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
/// Items that are drawn beyond what is visible.
const BEYOND: f32 = 300.0;
/// Room for what stands before a line: its number, its sign, and some air.
const BEFORE_LINE: f32 = 84.0;

actions!(killerwhale, [NextChange, PreviousChange, ToggleWrap, ToggleSplit, ToggleWhitespace, ToggleClasses, AddNote]);

/// The files a conflict comparison may show, plus rename aliases found on any side.
#[derive(Default)]
pub(crate) struct OnlySet {
    pub(crate) paths: BTreeSet<PathBuf>,
    pairs: Vec<(PathBuf, PathBuf)>,
}

impl OnlySet {
    pub(crate) fn new(paths: BTreeSet<PathBuf>) -> Self {
        Self { paths, pairs: Vec::new() }
    }

    fn alias(&mut self, path: &Path, original: &Path) -> bool {
        let mut grew = self.paths.insert(path.to_path_buf()) | self.paths.insert(original.to_path_buf());
        if !self.pairs.iter().any(|(a, b)| {
            (a.as_path() == path && b.as_path() == original) || (a.as_path() == original && b.as_path() == path)
        }) {
            self.pairs.push((path.to_path_buf(), original.to_path_buf()));
            grew = true;
        }
        grew
    }

    fn matches(&self, file: &ChangedFile) -> bool {
        self.paths.contains(&file.path) || file.original.as_ref().is_some_and(|before| self.paths.contains(before))
    }

    fn targets(&self, first: &Path) -> BTreeSet<PathBuf> {
        let mut targets = BTreeSet::from([first.to_path_buf()]);
        loop {
            let mut grew = false;
            for (path, original) in &self.pairs {
                if targets.contains(path) {
                    grew |= targets.insert(original.clone());
                }
                if targets.contains(original) {
                    grew |= targets.insert(path.clone());
                }
            }
            if !grew {
                return targets;
            }
        }
    }
}

/// What another part of the window has to do.
pub enum ReviewSignal {
    Styled(ReviewStyle),
    Classes { shows: bool },
    OnlyChanged,
}

impl gpui::EventEmitter<ReviewSignal> for Review {}

pub struct Review {
    workspace: WorkspaceId,
    scope: Scope,
    store: Entity<Store>,
    backend: Shared,
    pub sheet: Sheet,
    list: ListState,
    style: ReviewStyle,
    /// A file or member was opened, so this view shows lines while the saved preference stays as it is.
    preview_lines: bool,
    /// The preview state before the latest destination lookup, to restore if it fails.
    preview_before: bool,
    /// The dedicated class diagram command opened classes locally while the saved preference stays as it is.
    local_classes: bool,
    font: Font,
    /// Files whose versions are on their way.
    loading: HashSet<Key>,
    /// Where long lines are.
    sideways: Sideways,
    /// The change the user stepped to last.
    cursor: Option<usize>,
    /// Shown as soon as it is in the list.
    goal: Option<Key>,
    /// The conflict comparison's first file has not been selected yet.
    pending_target: bool,
    /// A line to show as soon as its file is compared, and whether it is one of the old version. Without a line it is the
    /// file itself: before the files are compared the list is too short to go there.
    wanted: Option<(Key, Option<u32>, bool)>,
    /// A file to show as soon as the list has it: its path, the line, and whether that is one of the old version.
    awaited: Option<(PathBuf, Option<u32>, bool)>,
    /// Made when somebody looks at it for the first time.
    classes: Option<(Entity<ClassView>, Subscription)>,
    /// Of the diagram, which is made anew when something has changed while the lines were shown.
    ground: Ground,
    notes: Entity<Notes>,
    _noted: Subscription,
    _notes_seen: Subscription,
    /// Dragging to choose lines.
    drag: Option<Drag>,
    drag_serial: u64,
    /// Lines that can take notes, by file, while the sheet stays as it is.
    commentable: HashMap<PathBuf, Rc<Commentable>>,
    /// Staged paths whose hidden unstaged entry was looked up exactly.
    capped_checked: HashSet<PathBuf>,
    /// Staged paths known to have an unstaged entry outside the capped list.
    capped_newer: HashSet<PathBuf>,
    /// Staged paths whose exact entry is being looked up again; new notes wait, an open note stays until the answer.
    capped_pending: HashSet<PathBuf>,
    /// Staged paths whose last verified answer had no newer unstaged entry, kept for showing their notes during a recheck.
    capped_shown: HashSet<PathBuf>,
    /// Generation of the newest exact-entry lookup; replies from older rounds are ignored.
    capped_generation: u64,
    /// An exact-entry lookup is on its way.
    capped_in_flight: bool,
    /// The loaded working-tree text the open draft's lines belong to, kept across section changes for remapping.
    draft_base: Option<(PathBuf, Text)>,
    /// The open note waits on this staged row whose last check was not clean, so saving it marks it unverified.
    hold_unverified: Option<PathBuf>,
    /// Identifies this review when counting held drafts per workspace in the store.
    hold_token: u64,
    /// Releases the workspace hold if the review goes away.
    _released: Subscription,
    /// The focus goes back to the review after its note field closed without a window.
    refocus_home: bool,
    /// Rows came or went, which can push the open note out of sight.
    draft_moves: bool,
    /// The field that the user types into, how many rows below the first one in sight it is, and which one that was.
    draft_place: Option<(gpui::EntityId, usize, usize)>,
    /// The line under the mouse, whose number shows the button for a new note.
    hover_line: Option<(PathBuf, u32)>,
    /// False until the files are known.
    is_listed: bool,
    error: Option<String>,
    /// The latest working-tree look failed; the list may be out of date.
    follow_error: Option<String>,
    /// A pinned row could not be refreshed while the list was fine.
    pinned_error: Option<String>,
    left_out: u32,
    conflicts: usize,
    /// The tree the list belongs to.
    tree: Option<Arc<WorkingTree>>,
    /// Files opened beyond the list, kept while the review is open.
    extra: Vec<(ChangedFile, Comparison)>,
    /// The latest list without pinned files.
    listed: Vec<(ChangedFile, Comparison)>,
    /// Which pinned refresh round is newest.
    refresh_id: u64,
    /// Whether this review is in the visible tab.
    in_view: bool,
    /// Rename aliases widened while hidden and still need applying.
    only_stale: bool,
    /// Whether a pinned refresh is already running, and whether another one was asked for.
    refresh_in_flight: bool,
    refresh_again: bool,
    refresh_ready: Option<Instant>,
    /// When the capped fixed-path lookup may run again after the last answer.
    only_ready: Option<Instant>,
    /// A selected destination could not be opened.
    open_error: Option<String>,
    /// A queued member destination should switch to lines once it resolves.
    awaited_lines: bool,
    /// Changes whenever a newer destination supersedes an asynchronous lookup.
    navigation: u64,
    /// None is all.
    only: Option<(Arc<Mutex<OnlySet>>, PathBuf)>,
    /// Rows fetched by path for a capped conflict list.
    only_fetched: Vec<(ChangedFile, Comparison)>,
    /// Which capped-list path lookup for a conflict comparison is newest.
    only_lookup: u64,
    /// A capped fixed-path request is running.
    only_in_flight: bool,
    /// A newer list arrived while the capped fixed-path request was running.
    only_again: bool,
    /// The capped fixed-path lookup is waiting or on its way.
    only_pending: bool,
    /// Why the capped fixed-path lookup failed, if it did.
    only_error: Option<String>,
    is_listing: bool,
    /// Something changed while the list was on its way.
    is_outdated: bool,
    is_dark: bool,
    focus: FocusHandle,
}

/// Whether a file in this comparison takes notes: only the working tree does, and not an older staged version beside
/// newer changes.
fn takes_notes_for(scope: &Scope, area: Area, has_newer: bool) -> bool {
    !matches!(scope, Scope::Commit(_) | Scope::Incoming(_)) && (area != Area::Staged || !has_newer)
}

/// A line of one version.
struct Half {
    line: Option<u32>,
    is_after: bool,
    is_change: bool,
}

/// Dragging over lines, with the scroll continuing while the pointer waits at the edge.
struct Drag {
    path: PathBuf,
    pointer: Point<Pixels>,
    serial: u64,
    /// When the last frame at the edge was drawn.
    last: Instant,
    /// Whether frames are running at the edge.
    scrolling: bool,
}

fn exact_target<'a>(files: &'a [(ChangedFile, Comparison)], first: &Path) -> Option<&'a (ChangedFile, Comparison)> {
    files.iter().find(|(file, _)| file.path.as_path() == first)
}

fn chosen_target<'a>(
    files: &'a [(ChangedFile, Comparison)],
    first: &Path,
    targets: &BTreeSet<PathBuf>,
) -> Option<&'a (ChangedFile, Comparison)> {
    files
        .iter()
        .find(|(file, _)| file.path.as_path() == first)
        .or_else(|| files.iter().find(|(file, _)| file.original.as_deref() == Some(first)))
        .or_else(|| {
            files.iter().find(|(file, _)| {
                targets.contains(&file.path) || file.original.as_ref().is_some_and(|before| targets.contains(before))
            })
        })
}

pub fn name_of(scope: &Scope) -> String {
    match scope {
        Scope::Uncommitted => t!("Changes").to_owned(),
        Scope::Since(None) => t!("Branch").to_owned(),
        Scope::Since(Some(base)) => t!("Since {base}", base = short_ref(base)),
        Scope::Incoming(base) => t!("New in {base}", base = short_ref(base)),
        Scope::Commit(id) => t!("Commit {commit}", commit = id.get(..7).unwrap_or(id)),
    }
}

/// The letter of a kind of change, as in git.
pub fn letter(kind: ChangeKind) -> &'static str {
    match kind {
        ChangeKind::Added => "A",
        ChangeKind::Modified => "M",
        ChangeKind::Deleted => "D",
        ChangeKind::Renamed => "R",
        ChangeKind::TypeChanged => "T",
        ChangeKind::Conflicted => "!",
        ChangeKind::Untracked => "U",
        ChangeKind::Ignored => "I",
    }
}

pub fn color_of(kind: ChangeKind, palette: &Palette) -> Hsla {
    match kind {
        ChangeKind::Added | ChangeKind::Untracked => palette.added,
        ChangeKind::Deleted => palette.removed,
        ChangeKind::Conflicted => palette.signal,
        _ => palette.dim,
    }
}

pub fn counts(lines: Option<LineCount>, palette: &Palette) -> Option<Div> {
    let lines = lines.filter(|lines| lines.added + lines.removed > 0)?;
    let part =
        |count: u32, sign: &str, color| (count > 0).then(|| div().text_color(color).child(format!("{sign}{count}")));
    let counts = div().flex().flex_none().gap(dp(5.0)).text_size(theme::SMALL);
    Some(counts.children(part(lines.added, "+", palette.added)).children(part(
        lines.removed,
        "\u{2212}",
        palette.removed,
    )))
}

impl Focusable for Review {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Review {
    pub fn new(
        workspace: WorkspaceId,
        scope: Scope,
        store: Entity<Store>,
        style: ReviewStyle,
        font: Font,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut sheet = Sheet::default();
        sheet.split(style.is_split);
        let backend = store.read(cx).backend().clone();
        let focus = cx.focus_handle();
        let notes = cx.new(|cx| Notes::new(workspace.clone(), store.clone(), focus.clone(), cx));
        let noted = cx.subscribe(&notes, |review, _, signal, cx| match signal {
            NotesSignal::Resized => {
                let draft_path = review.notes.read(cx).draft_span().map(|(path, ..)| path);
                if review.hold_unverified.as_ref().is_some_and(|held| draft_path.as_ref() != Some(held)) {
                    review.hold_unverified = None;
                }
                review.list.remeasure();
                review.reveal_draft(cx);
                review.sync_held_draft(cx);
                cx.notify();
            }
            NotesSignal::Refocus => review.refocus_home = true,
            NotesSignal::Go(path, line) => review.show_line(path, line.saturating_sub(1), false, cx),
        });
        let notes_seen = cx.observe(&notes, |_, _, cx| cx.notify());
        let mut review = Self {
            workspace,
            scope,
            store,
            backend,
            sheet,
            list: ListState::new(0, ListAlignment::Top, px(BEYOND)),
            style,
            preview_lines: false,
            preview_before: false,
            local_classes: false,
            font,
            loading: HashSet::new(),
            sideways: Sideways::default(),
            cursor: None,
            goal: None,
            pending_target: false,
            wanted: None,
            awaited: None,
            classes: None,
            ground: Ground::default(),
            notes,
            _noted: noted,
            _notes_seen: notes_seen,
            drag: None,
            drag_serial: 0,
            commentable: HashMap::new(),
            capped_checked: HashSet::new(),
            capped_newer: HashSet::new(),
            capped_pending: HashSet::new(),
            capped_shown: HashSet::new(),
            capped_generation: 0,
            capped_in_flight: false,
            draft_base: None,
            hold_unverified: None,
            hold_token: NEXT_HOLD_TOKEN.fetch_add(1, Ordering::Relaxed),
            _released: cx.on_release(|review, cx| {
                let (store, workspace, token) = (review.store.clone(), review.workspace.clone(), review.hold_token);
                store.update(cx, |store, _| store.hold_review(&workspace, token, false));
            }),
            refocus_home: false,
            draft_moves: false,
            draft_place: None,
            hover_line: None,
            is_listed: false,
            error: None,
            follow_error: None,
            pinned_error: None,
            left_out: 0,
            conflicts: 0,
            tree: None,
            extra: Vec::new(),
            listed: Vec::new(),
            refresh_id: 0,
            in_view: true,
            only_stale: false,
            refresh_in_flight: false,
            refresh_again: false,
            refresh_ready: None,
            only_ready: None,
            open_error: None,
            awaited_lines: false,
            navigation: 0,
            only: None,
            only_fetched: Vec::new(),
            only_lookup: 0,
            only_in_flight: false,
            only_again: false,
            only_pending: false,
            only_error: None,
            is_listing: false,
            is_outdated: false,
            is_dark: Palette::get(cx).is_dark,
            focus,
        };
        if review.scope != Scope::Uncommitted {
            review.ask_files(cx);
        }
        review
    }

    /// Shows only these files, and one of them first. There is no room for more than the lines.
    pub fn only(self, files: BTreeSet<PathBuf>, first: PathBuf) -> Self {
        self.only_shared(Arc::new(Mutex::new(OnlySet::new(files))), first)
    }

    /// Shows only these files, sharing rename aliases found by any side of a conflict comparison.
    pub(crate) fn only_shared(mut self, files: Arc<Mutex<OnlySet>>, first: PathBuf) -> Self {
        self.only = Some((files, first));
        self.pending_target = true;
        self
    }

    /// Whether this review is in the visible tab.
    pub fn is_in_view(&self) -> bool {
        self.in_view
    }

    /// Tells whether this review is in the visible tab, so hidden ones do not poll pinned files.
    pub fn set_in_view(&mut self, is_in_view: bool, cx: &mut Context<Self>) {
        if self.in_view != is_in_view {
            self.in_view = is_in_view;
            if !is_in_view {
                self.cancel_drag(cx);
            }
            if is_in_view {
                if std::mem::take(&mut self.only_stale) {
                    let paths = self
                        .only
                        .as_ref()
                        .map(|(only, _)| only.lock().unwrap_or_else(std::sync::PoisonError::into_inner).paths.clone());
                    if let (Some((view, _)), Some(paths)) = (&self.classes, paths) {
                        view.update(cx, |view, cx| view.set_only(paths, cx));
                    }
                    self.ask_files(cx);
                }
                if !self.extra.is_empty() && !matches!(self.scope, Scope::Commit(_) | Scope::Incoming(_)) {
                    self.refresh_pinned(cx);
                }
                self.verify_capped_staged(cx);
            }
        }
    }

    /// A working-tree look failed and the list may be out of date.
    pub fn follow_failed(&mut self, why: String, cx: &mut Context<Self>) {
        if matches!(self.scope, Scope::Commit(_) | Scope::Incoming(_)) {
            return;
        }
        if self.follow_error.as_deref() != Some(why.as_str()) {
            self.follow_error = Some(why);
            cx.notify();
        }
    }

    /// A working-tree poll finished without a new snapshot.
    pub fn poll_pinned(&mut self, cx: &mut Context<Self>) {
        if !self.in_view {
            return;
        }
        let immutable = matches!(self.scope, Scope::Commit(_) | Scope::Incoming(_));
        let needs_lookup = self.only.is_some() && self.left_out > 0 && (!immutable || self.only_error.is_some());
        if needs_lookup {
            self.schedule_only_lookup(cx);
        }
        if !immutable && !self.extra.is_empty() {
            self.refresh_pinned(cx);
        }
        self.verify_capped_staged(cx);
    }

    /// Forgets what was verified about hidden unstaged entries, and ignores any lookup on its way.
    fn reset_capped(&mut self) {
        self.capped_generation = self.capped_generation.wrapping_add(1);
        self.capped_in_flight = false;
        self.capped_checked.clear();
        self.capped_newer.clear();
        self.capped_pending.clear();
        self.commentable.clear();
    }

    /// The working tree is like this now.
    pub fn follow(&mut self, tree: &Arc<WorkingTree>, cx: &mut Context<Self>) {
        if self.follow_error.take().is_some() {
            cx.notify();
        }
        if self.tree.as_ref().is_some_and(|known| Arc::ptr_eq(known, tree)) {
            if !self.extra.is_empty() && self.in_view && !matches!(self.scope, Scope::Commit(_) | Scope::Incoming(_)) {
                self.refresh_pinned(cx);
            }
            return;
        }
        let is_first = self.tree.replace(tree.clone()).is_none();
        if !is_first {
            self.reset_capped();
        }
        // What nobody looks at is read again when somebody does.
        if !is_first && !matches!(self.scope, Scope::Commit(_) | Scope::Incoming(_)) {
            match &self.classes {
                Some((view, _)) if self.shows_classes() => view.update(cx, ClassView::refresh),
                _ => self.classes = None,
            }
        }
        match self.scope {
            Scope::Uncommitted => {
                let comparison = |area| if area == Area::Staged { Comparison::Staged } else { Comparison::Unstaged };
                let own = tree.files.iter().filter(|file| file.area != Area::Conflicts);
                let files = own.map(|file| (file.clone(), comparison(file.area))).collect();
                self.conflicts = tree.of(Area::Conflicts).count();
                self.left_out = tree.left_out;
                self.receive(files, cx);
            }
            // The first tree arrives together with the list that `new` asked for, unless a comparison side's list is already old.
            Scope::Since(_) if !is_first || (self.is_listed && self.only.is_some()) => self.ask_files(cx),
            Scope::Since(_) | Scope::Incoming(_) | Scope::Commit(_) => {}
        }
    }

    fn ask_files(&mut self, cx: &mut Context<Self>) {
        // One that is under way may have missed the last change, so it is followed by another.
        if std::mem::replace(&mut self.is_listing, true) {
            self.is_outdated = true;
            return;
        }
        let look = match &self.scope {
            Scope::Commit(id) => Look::Commit { id: id.clone() },
            Scope::Since(base) => Look::Since { base: base.clone() },
            Scope::Incoming(base) => Look::Incoming { base: base.clone() },
            Scope::Uncommitted => return,
        };
        self.ask(look, cx, |review, reply, cx| {
            review.is_listing = false;
            match reply {
                Ok(Reply::ChangeSet(set)) => {
                    let set = *set;
                    review.left_out = set.left_out;
                    let files = set.files.into_iter().map(|file| (file, set.comparison.clone())).collect();
                    review.receive(files, cx);
                }
                Ok(_) => {}
                Err(failure) => {
                    review.error = Some(failure.message);
                    cx.notify();
                }
            }
            if std::mem::take(&mut review.is_outdated) {
                review.ask_files(cx);
            }
        });
    }

    fn ask(
        &self,
        look: Look,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<Reply, Failure>, &mut Context<Self>) + 'static,
    ) {
        let (backend, workspace) = (self.backend.clone(), self.workspace.clone());
        let reply = off_thread(move || backend.request(Request::Look { workspace, look }));
        cx.spawn(async move |review, cx| {
            let Ok(reply) = reply.recv().await else { return };
            let _ = review.update(cx, |review, cx| then(review, reply, cx));
        })
        .detach();
    }

    fn schedule_only_lookup(&mut self, cx: &mut Context<Self>) {
        if self.only.is_none() || self.left_out == 0 || matches!(self.scope, Scope::Uncommitted) {
            return;
        }
        if !self.in_view {
            self.only_stale = true;
            return;
        }
        if self.only_in_flight {
            self.only_again = true;
            return;
        }
        if self.only_pending {
            return;
        }
        if let Some(ready) = self.only_ready
            && Instant::now() < ready
        {
            self.only_pending = true;
            let token = self.only_lookup;
            let wait = ready.saturating_duration_since(Instant::now());
            cx.spawn(async move |review, cx| {
                cx.background_executor().timer(wait).await;
                let _ = review.update(cx, |review, cx| {
                    if review.only_lookup != token || !review.only_pending {
                        return;
                    }
                    review.only_pending = false;
                    if !review.in_view {
                        review.only_stale = true;
                        cx.notify();
                        return;
                    }
                    if review.only.is_none() || review.left_out == 0 {
                        return;
                    }
                    review.request_only_lookup(cx);
                });
            })
            .detach();
            return;
        }
        self.request_only_lookup(cx);
    }

    fn fallback_pending_target(&mut self, cx: &mut Context<Self>) {
        if !self.pending_target || !self.in_view {
            return;
        }
        let Some((only, first)) = self.only.clone() else { return };
        let mut files = self.listed.clone();
        for (file, comparison) in &self.only_fetched {
            let key = (file.area, file.path.clone());
            if !files.iter().any(|(own, _)| (own.area, own.path.clone()) == key) {
                files.push((file.clone(), comparison.clone()));
            }
        }
        let targets = only.lock().unwrap_or_else(std::sync::PoisonError::into_inner).targets(&first);
        if let Some((file, _)) = chosen_target(&files, &first, &targets) {
            let goal = (file.area, file.path.clone());
            self.pending_target = false;
            self.place_file(goal, cx);
        }
    }

    fn request_only_lookup(&mut self, cx: &mut Context<Self>) {
        if self.only.is_none() || self.only_in_flight {
            return;
        }
        if !self.in_view {
            self.only_stale = true;
            self.only_pending = false;
            return;
        }
        self.only_lookup = self.only_lookup.wrapping_add(1);
        let token = self.only_lookup;
        self.only_in_flight = true;
        self.only_pending = true;
        self.only_again = false;
        let started = Instant::now();
        let paths: Vec<PathBuf> = self
            .only
            .as_ref()
            .map(|(only, _)| {
                only.lock().unwrap_or_else(std::sync::PoisonError::into_inner).paths.iter().cloned().collect()
            })
            .unwrap_or_default();
        let (backend, workspace, scope) = (self.backend.clone(), self.workspace.clone(), self.scope.clone());
        let look = Look::ChangeAtMany { scope, paths };
        let reply = off_thread(move || backend.request(Request::Look { workspace, look }));
        cx.spawn(async move |review, cx| {
            let Ok(reply) = reply.recv().await else {
                let _ = review.update(cx, |review, cx| {
                    if review.only_lookup != token {
                        return;
                    }
                    review.only_in_flight = false;
                    review.only_pending = false;
                    review.only_ready = Some(Instant::now() + pause(started.elapsed(), true));
                    review.only_error = Some(t!("the daemon did not answer").to_owned());
                    review.fallback_pending_target(cx);
                    let again = std::mem::take(&mut review.only_again);
                    cx.notify();
                    if again {
                        review.schedule_only_lookup(cx);
                    }
                });
                return;
            };
            let _ = review.update(cx, |review, cx| {
                if review.only_lookup != token {
                    return;
                }
                review.only_in_flight = false;
                review.only_pending = false;
                review.only_ready = Some(Instant::now() + pause(started.elapsed(), true));
                let again = std::mem::take(&mut review.only_again);
                match reply {
                    Ok(Reply::ChangeSet(set)) => {
                        if !review.in_view {
                            review.only_stale = true;
                            review.only_again = false;
                            cx.notify();
                            return;
                        }
                        let set = *set;
                        review.apply_only_extra(set.files, set.comparison, cx);
                        if again {
                            review.schedule_only_lookup(cx);
                        }
                    }
                    Err(failure) => {
                        review.only_error = Some(failure.message);
                        review.fallback_pending_target(cx);
                        cx.notify();
                        if again {
                            review.schedule_only_lookup(cx);
                        }
                    }
                    Ok(_) => {
                        review.only_error = Some(t!("the daemon gave another answer").to_owned());
                        review.fallback_pending_target(cx);
                        cx.notify();
                        if again {
                            review.schedule_only_lookup(cx);
                        }
                    }
                }
            });
        })
        .detach();
    }

    fn receive(&mut self, files: Vec<(ChangedFile, Comparison)>, cx: &mut Context<Self>) {
        self.error = None;
        if let Some((path, _)) = self.notes.read(cx).draft_end() {
            self.capture_draft_base(&path);
        }
        self.reset_capped();
        // A jump that leads out of the comparison goes on waiting, and so does the reason why nothing opens.
        let leads_out = self.awaited.as_ref().is_some_and(|(path, ..)| !self.is_allowed(path));
        if !leads_out {
            self.open_error = None;
        }
        let looking_for_only = self.only.is_some() && self.left_out > 0 && !matches!(self.scope, Scope::Uncommitted);
        if self.only.is_some() && !looking_for_only {
            self.only_fetched.clear();
            self.only_pending = false;
            self.only_in_flight = false;
            self.only_lookup = self.only_lookup.wrapping_add(1);
            self.only_again = false;
            self.only_error = None;
            self.only_ready = None;
        } else if looking_for_only {
            if !self.in_view {
                self.only_stale = true;
            } else {
                self.schedule_only_lookup(cx);
            }
        }
        let _ = std::mem::replace(&mut self.is_listed, true);
        let mut files = files;
        let mut expanded = false;
        if let Some((only, first)) = self.only.clone() {
            let mut allowed = only.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for (file, _) in &files {
                if let Some(before) = &file.original
                    && allowed.matches(file)
                {
                    expanded |= allowed.alias(&file.path, before);
                }
            }
            let targets = allowed.targets(&first);
            let shown = if self.pending_target {
                if looking_for_only {
                    exact_target(&files, &first).map(|(file, _)| (file.area, file.path.clone()))
                } else {
                    chosen_target(&files, &first, &targets).map(|(file, _)| (file.area, file.path.clone()))
                }
            } else {
                None
            };
            if self.pending_target && shown.is_some() {
                self.goal = shown;
                self.pending_target = false;
            }
            files.retain(|(file, _)| allowed.matches(file));
        }
        if expanded {
            cx.emit(ReviewSignal::OnlyChanged);
        }
        self.listed = files.clone();
        let before_extra = self.extra.len();
        self.extra.retain(|(file, _)| !files.iter().any(|(own, _)| own.area == file.area && own.path == file.path));
        if self.extra.len() != before_extra || self.extra.is_empty() {
            self.pinned_error = None;
            self.refresh_ready = None;
        }
        let mut display = files;
        for (file, comparison) in &self.only_fetched {
            let key = (file.area, file.path.clone());
            if !display.iter().any(|(own, _)| (own.area, own.path.clone()) == key) {
                display.push((file.clone(), comparison.clone()));
            }
        }
        for (file, comparison) in &self.extra {
            let key = (file.area, file.path.clone());
            if !display.iter().any(|(own, _)| (own.area, own.path.clone()) == key) {
                display.push((file.clone(), comparison.clone()));
            }
        }
        self.keep_place(|sheet| {
            sheet.update(display);
        });
        self.refresh_pinned(cx);
        if let Some(goal) = self.goal.take() {
            self.place_file(goal, cx);
        }
        if let Some((path, line, is_gone)) = self.awaited.take() {
            let is_shown = self.show_place(&path, line, is_gone, cx);
            let staged_only = is_shown && self.shows_only_staged(&path);
            if is_shown && !staged_only {
                self.navigation = self.navigation.wrapping_add(1);
                self.open_error = None;
                if std::mem::take(&mut self.awaited_lines) {
                    self.show_lines(cx);
                }
                self.preview_before = self.preview_lines;
            } else if is_shown && staged_only {
                // The staged row is there already, so its lines stay when the lookup of a newer one fails.
                if self.awaited_lines {
                    self.show_lines(cx);
                }
                self.preview_before = self.preview_lines;
                self.awaited = Some((path.clone(), line, is_gone));
                self.resolve_uncommitted(path, line, is_gone, cx);
            } else if self.is_outdated {
                self.awaited = Some((path, line, is_gone));
            } else if self.scope == Scope::Uncommitted {
                self.awaited = Some((path.clone(), line, is_gone));
                self.resolve_uncommitted(path, line, is_gone, cx);
            } else {
                if self.only.is_some() && !self.is_allowed(&path) {
                    self.awaited = Some((path.clone(), line, is_gone));
                }
                self.resolve_change(path, line, is_gone, cx);
            }
        }
        if let Some((path, _)) = self.notes.read(cx).draft_end()
            && self.capped_staged_only_paths().contains(&path)
        {
            self.capped_pending.insert(path);
        }
        self.reconcile_draft(cx);
        self.verify_capped_staged(cx);
        cx.notify();
    }

    /// Staged rows shown without a newer unstaged row of the same path, when the list is capped.
    fn capped_staged_only_paths(&self) -> HashSet<PathBuf> {
        if !self.tree.as_ref().is_some_and(|tree| tree.left_out > 0) {
            return HashSet::new();
        }
        let sections = self.sheet.sections();
        sections
            .iter()
            .filter(|section| {
                section.file.area == Area::Staged
                    && !sections
                        .iter()
                        .any(|other| other.file.area == Area::Changes && other.file.path == section.file.path)
            })
            .map(|section| section.file.path.clone())
            .collect()
    }

    /// Asks for the exact entries of staged rows when the capped list may hide a newer unstaged one.
    fn verify_capped_staged(&mut self, cx: &mut Context<Self>) {
        let paths: Vec<PathBuf> = self.capped_staged_only_paths().into_iter().collect();
        if paths.is_empty() {
            self.capped_shown.clear();
            if !self.capped_checked.is_empty()
                || !self.capped_newer.is_empty()
                || !self.capped_pending.is_empty()
                || self.capped_in_flight
            {
                self.reset_capped();
                self.reconcile_draft(cx);
                cx.notify();
            }
            return;
        }
        self.capped_shown.retain(|path| paths.contains(path));
        if self.capped_in_flight {
            return;
        }
        let mut changed = false;
        for path in &paths {
            changed |= self.capped_pending.insert(path.clone());
            changed |= self.capped_checked.remove(path);
            changed |= self.capped_newer.remove(path);
        }
        if changed {
            self.commentable.clear();
            self.reconcile_draft(cx);
        }
        self.capped_generation = self.capped_generation.wrapping_add(1);
        let generation = self.capped_generation;
        self.capped_in_flight = true;
        let (backend, workspace) = (self.backend.clone(), self.workspace.clone());
        let look = Look::ChangesAtMany { paths: paths.clone() };
        let reply = off_thread(move || backend.request(Request::Look { workspace, look }));
        cx.spawn(async move |review, cx| {
            let reply = reply.recv().await;
            let _ = review.update(cx, |review, cx| {
                if review.capped_generation != generation {
                    return;
                }
                review.capped_in_flight = false;
                let Ok(Ok(Reply::WorkingTree(tree))) = reply else {
                    // The rows stay pending and unchecked; only an already open note stays alive, and the next poll retries.
                    cx.notify();
                    return;
                };
                let newer: HashSet<PathBuf> =
                    tree.files.into_iter().filter(|file| file.area == Area::Changes).map(|file| file.path).collect();
                for path in paths {
                    review.capped_pending.remove(&path);
                    review.capped_checked.insert(path.clone());
                    if newer.contains(&path) {
                        review.capped_newer.insert(path.clone());
                        review.capped_shown.remove(&path);
                    } else {
                        review.capped_newer.remove(&path);
                        review.capped_shown.insert(path);
                    }
                }
                review.commentable.clear();
                review.reconcile_draft(cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Adds files fetched by path for a capped conflict list without touching a newer destination's error or state.
    fn apply_only_extra(&mut self, extra: Vec<ChangedFile>, comparison: Comparison, cx: &mut Context<Self>) {
        if !self.in_view {
            self.only_pending = false;
            self.only_stale = true;
            cx.notify();
            return;
        }
        let Some((only, first)) = self.only.clone() else { return };
        let mut expanded = false;
        let mut fetched: Vec<(ChangedFile, Comparison)> =
            extra.into_iter().map(|file| (file, comparison.clone())).collect();
        let old = std::mem::take(&mut self.only_fetched);
        let mut files = self.listed.clone();
        let changed: bool;
        {
            let mut allowed = only.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for (file, _) in &fetched {
                if let Some(before) = &file.original
                    && allowed.matches(file)
                {
                    expanded |= allowed.alias(&file.path, before);
                }
            }
            fetched.retain(|(file, _)| allowed.matches(file));
            let mut seen = HashSet::new();
            fetched.retain(|(file, _)| seen.insert((file.area, file.path.clone())));
            changed = old.len() != fetched.len()
                || old.iter().any(|item| !fetched.iter().any(|other| other.0 == item.0 && other.1 == item.1));
            self.only_fetched = fetched;
            self.only_pending = false;
            self.only_error = None;
            for (file, comparison) in &self.only_fetched {
                let key = (file.area, file.path.clone());
                if !files.iter().any(|(own, _)| (own.area, own.path.clone()) == key) {
                    files.push((file.clone(), comparison.clone()));
                }
            }
            let targets = allowed.targets(&first);
            let shown = if self.pending_target {
                chosen_target(&files, &first, &targets).map(|(file, _)| (file.area, file.path.clone()))
            } else {
                None
            };
            if self.pending_target && shown.is_some() {
                self.goal = shown;
                self.pending_target = false;
            }
        }
        if expanded {
            cx.emit(ReviewSignal::OnlyChanged);
        }
        for (file, comparison) in &self.extra {
            let key = (file.area, file.path.clone());
            if !files.iter().any(|(own, _)| (own.area, own.path.clone()) == key) {
                files.push((file.clone(), comparison.clone()));
            }
        }
        self.keep_place(|sheet| {
            sheet.update(files);
        });
        self.reconcile_draft(cx);
        if let Some(goal) = self.goal.take() {
            self.place_file(goal, cx);
        }
        if expanded && let Some((view, _)) = &self.classes {
            let paths = only.lock().unwrap_or_else(std::sync::PoisonError::into_inner).paths.clone();
            view.update(cx, |view, cx| view.set_only(paths, cx));
        } else if changed {
            match &self.classes {
                Some((view, _)) if self.shows_classes() => view.update(cx, ClassView::refresh),
                _ => self.classes = None,
            }
        }
        self.reset_capped();
        self.verify_capped_staged(cx);
        cx.notify();
    }

    /// The pinned files could not be read again.
    fn failed_pinned(&mut self, why: String, started: Instant, cx: &mut Context<Self>) {
        self.refresh_again = false;
        // The normal list has them all by now, so nothing on the screen is older because of this.
        if self.extra.is_empty() {
            return;
        }
        self.refresh_ready = Some(Instant::now() + pause(started.elapsed(), true));
        self.pinned_error = Some(why);
        cx.notify();
    }

    /// Tells the other side of a conflict comparison about a rename that was found for a single path.
    fn widen_only(&mut self, file: &ChangedFile, cx: &mut Context<Self>) {
        let (Some((only, _)), Some(before)) = (&self.only, &file.original) else { return };
        let mut allowed = only.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if allowed.matches(file) && allowed.alias(&file.path, before) {
            cx.emit(ReviewSignal::OnlyChanged);
        }
    }

    fn refresh_pinned(&mut self, cx: &mut Context<Self>) {
        if self.extra.is_empty() || !self.in_view {
            return;
        }
        if let Some(ready) = self.refresh_ready
            && Instant::now() < ready
        {
            if !self.refresh_in_flight {
                self.refresh_in_flight = true;
                let wait = ready.saturating_duration_since(Instant::now());
                cx.spawn(async move |review, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = review.update(cx, |review, cx| {
                        review.refresh_in_flight = false;
                        review.refresh_ready = None;
                        if review.in_view && !review.extra.is_empty() {
                            review.refresh_pinned(cx);
                        }
                    });
                })
                .detach();
            } else {
                self.refresh_again = true;
            }
            return;
        }
        self.refresh_ready = None;
        if self.refresh_in_flight {
            self.refresh_again = true;
            return;
        }
        self.refresh_in_flight = true;
        self.refresh_again = false;
        let started = Instant::now();
        self.refresh_id = self.refresh_id.wrapping_add(1);
        let token = self.refresh_id;
        let mut paths: Vec<PathBuf> = Vec::new();
        for (file, _) in &self.extra {
            if !paths.contains(&file.path) {
                paths.push(file.path.clone());
            }
        }
        let (backend, workspace, scope) = (self.backend.clone(), self.workspace.clone(), self.scope.clone());
        let is_uncommitted = scope == Scope::Uncommitted;
        let look = if is_uncommitted {
            Look::ChangesAtMany { paths: paths.clone() }
        } else {
            Look::ChangeAtMany { scope, paths: paths.clone() }
        };
        let reply = off_thread(move || backend.request(Request::Look { workspace, look }));
        cx.spawn(async move |review, cx| {
            let Ok(reply) = reply.recv().await else {
                let _ = review.update(cx, |review, cx| {
                    review.refresh_in_flight = false;
                    review.failed_pinned(t!("The file could not be read").to_owned(), started, cx);
                });
                return;
            };
            let _ = review.update(cx, |review, cx| {
                review.refresh_in_flight = false;
                if review.refresh_id != token {
                    return;
                }
                let matches = |file: &ChangedFile| {
                    paths.iter().any(|path| file.path == *path || file.original.as_deref() == Some(path.as_path()))
                };
                let only = review
                    .only
                    .as_ref()
                    .map(|(only, _)| only.lock().unwrap_or_else(std::sync::PoisonError::into_inner).paths.clone());
                let is_allowed = |file: &ChangedFile| match &only {
                    None => true,
                    Some(only) => {
                        only.contains(&file.path) || file.original.as_ref().is_some_and(|before| only.contains(before))
                    }
                };
                let replacements: Vec<(ChangedFile, Comparison)> = match (is_uncommitted, reply) {
                    (true, Ok(Reply::WorkingTree(tree))) => tree
                        .files
                        .into_iter()
                        .filter(|file| file.area != Area::Conflicts && matches(file) && is_allowed(file))
                        .map(|file| {
                            let comparison =
                                if file.area == Area::Staged { Comparison::Staged } else { Comparison::Unstaged };
                            (file, comparison)
                        })
                        .collect(),
                    (false, Ok(Reply::ChangeSet(set))) => set
                        .files
                        .into_iter()
                        .filter(|file| file.area != Area::Conflicts && matches(file) && is_allowed(file))
                        .map(|file| (file, set.comparison.clone()))
                        .collect(),
                    (_, Err(failure)) => {
                        review.failed_pinned(failure.message, started, cx);
                        return;
                    }
                    (_, Ok(_)) => {
                        review.failed_pinned(t!("the daemon gave another answer").to_owned(), started, cx);
                        return;
                    }
                };
                let replacements: Vec<_> = replacements
                    .into_iter()
                    .filter(|(file, _)| {
                        !review.listed.iter().any(|(own, _)| own.area == file.area && own.path == file.path)
                    })
                    .collect();
                review.pinned_error = None;
                for (file, _) in &replacements {
                    review.widen_only(file, cx);
                }
                let old = review.extra.clone();
                let changed_keys: Vec<Key> = replacements
                    .iter()
                    .filter(|(file, comparison)| {
                        !old.iter().any(|(old_file, old_comparison)| {
                            old_file.area == file.area
                                && old_file.path == file.path
                                && old_file == file
                                && old_comparison == comparison
                        })
                    })
                    .map(|(file, _)| (file.area, file.path.clone()))
                    .collect();
                review.extra.retain(|(file, _)| !matches(file) && is_allowed(file));
                review.extra.extend(replacements);
                let mut files: Vec<_> = review.listed.iter().filter(|(file, _)| is_allowed(file)).cloned().collect();
                for (file, comparison) in &review.only_fetched {
                    let key = (file.area, file.path.clone());
                    if !files.iter().any(|(own, _)| (own.area, own.path.clone()) == key) {
                        files.push((file.clone(), comparison.clone()));
                    }
                }
                for (file, comparison) in &review.extra {
                    let key = (file.area, file.path.clone());
                    if !files.iter().any(|(own, _)| (own.area, own.path.clone()) == key) {
                        files.push((file.clone(), comparison.clone()));
                    }
                }
                review.keep_place(|sheet| {
                    sheet.update(files);
                });
                for key in changed_keys {
                    if let Some(section) = review.sheet.find(&key)
                        && !matches!(
                            review.sheet.sections()[section].load,
                            Load::Waiting | Load::Loading | Load::OnDemand(_) | Load::Failed(_)
                        )
                    {
                        review.splice(|sheet| sheet.change(section, |section| section.is_stale = true));
                    }
                }
                review.reconcile_draft(cx);
                review.refresh_ready = Some(Instant::now() + pause(started.elapsed(), true));
                let again = std::mem::take(&mut review.refresh_again);
                if again && !review.extra.is_empty() && review.in_view {
                    review.refresh_pinned(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Changes the list without moving what the user looks at, or the line they have stepped to.
    fn keep_place(&mut self, change: impl FnOnce(&mut Sheet)) {
        self.commentable.clear();
        let top = self.list.logical_scroll_top();
        let place = self.sheet.place_of(top.item_ix);
        let own = self.cursor.and_then(|at| self.sheet.place_of(at));
        self.follow_scroll();
        change(&mut self.sheet);
        self.cursor = own.and_then(|own| self.sheet.at_place(&own));
        self.list.reset(self.sheet.len());
        if let Some(at) = place.and_then(|place| self.sheet.at_place(&place)) {
            self.list.scroll_to(ListOffset { item_ix: at, offset_in_item: top.offset_in_item });
        }
        self.rows_changed();
    }

    /// Shows lines in this view while the setting for how changes open stays as it is.
    pub fn show_lines(&mut self, cx: &mut Context<Self>) {
        if self.shows_classes() {
            self.preview_before = false;
            self.preview_lines = true;
            cx.notify();
        }
    }

    fn clear_destination(&mut self) {
        if !self.preview_lines {
            self.preview_before = self.preview_lines;
        }
        self.awaited = None;
        self.wanted = None;
        self.goal = None;
        self.awaited_lines = false;
        self.open_error = None;
        self.navigation = self.navigation.wrapping_add(1);
    }

    /// Whether a file belongs to this view: a conflict comparison keeps only the files it opened with.
    fn is_allowed_file(&self, file: &ChangedFile) -> bool {
        let Some((only, _)) = &self.only else { return true };
        only.lock().unwrap_or_else(std::sync::PoisonError::into_inner).matches(file)
    }

    /// Whether this view may show a path: a conflict comparison keeps only the files it opened with.
    fn is_allowed(&self, path: &Path) -> bool {
        let Some((only, _)) = &self.only else { return true };
        let only = only.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        only.paths.contains(path)
            || self
                .listed
                .iter()
                .chain(self.only_fetched.iter())
                .chain(self.extra.iter())
                .any(|(file, _)| only.matches(file) && (file.path == path || file.original.as_deref() == Some(path)))
    }

    /// Rename aliases widened on the other sides, or a sibling asked to apply the new set.
    pub fn only_changed(&mut self, cx: &mut Context<Self>) {
        if self.only.is_none() {
            return;
        }
        if !self.in_view {
            self.only_stale = true;
            return;
        }
        let paths = self
            .only
            .as_ref()
            .map(|(only, _)| only.lock().unwrap_or_else(std::sync::PoisonError::into_inner).paths.clone());
        if let (Some((view, _)), Some(paths)) = (&self.classes, paths) {
            view.update(cx, |view, cx| view.set_only(paths, cx));
        }
        self.ask_files(cx);
    }

    /// Goes to a file, now or when it is listed, without changing the display mode again.
    pub fn show(&mut self, file: Key, cx: &mut Context<Self>) {
        self.pending_target = false;
        self.clear_destination();
        self.open_error = None;
        self.preview_before = self.preview_lines;
        self.place_file(file, cx);
    }

    fn place_file(&mut self, file: Key, cx: &mut Context<Self>) {
        match self.sheet.find(&file) {
            Some(section) => {
                if self.sheet.sections()[section].is_folded {
                    self.splice(|sheet| sheet.change(section, |section| section.is_folded = false));
                }
                let at = self.sheet.items(section).start;
                self.cursor = Some(at);
                self.list.scroll_to(ListOffset { item_ix: at, offset_in_item: px(0.0) });
            }
            None => self.goal = Some(file),
        }
        self.reconcile_draft(cx);
        cx.notify();
    }

    fn class_view(&mut self, cx: &mut Context<Self>) -> Entity<ClassView> {
        if let Some((view, _)) = &self.classes {
            return view.clone();
        }
        let (workspace, scope, backend) = (self.workspace.clone(), self.scope.clone(), self.backend.clone());
        let ground = self.ground.clone();
        let only = self
            .only
            .as_ref()
            .map(|(only, _)| only.lock().unwrap_or_else(std::sync::PoisonError::into_inner).paths.clone());
        let view = cx.new(|cx| ClassView::new(workspace, scope, only, backend, ground, cx));
        let signals = cx.subscribe(&view, |review, _, ClassSignal::Open { path, line, is_gone }, cx| {
            review.show_line(path, *line, *is_gone, cx);
        });
        self.classes = Some((view.clone(), signals));
        view
    }

    /// Goes to a file or a line of it that somebody has seen elsewhere, now or when the list has it.
    pub fn go_to(&mut self, path: PathBuf, line: Option<u32>, is_gone: bool, cx: &mut Context<Self>) {
        self.pending_target = false;
        self.clear_destination();
        self.open_error = None;
        let is_shown = self.show_place(&path, line, is_gone, cx);
        if is_shown {
            if self.shows_only_staged(&path) {
                self.awaited_lines = true;
                self.resolve_uncommitted(path.clone(), line, is_gone, cx);
            }
            self.show_lines(cx);
            self.preview_before = self.preview_lines;
        } else if !self.is_listed || self.scope == Scope::Uncommitted {
            self.show_lines(cx);
            if self.scope == Scope::Uncommitted {
                self.resolve_uncommitted(path.clone(), line, is_gone, cx);
            }
        } else {
            self.awaited_lines = true;
            self.resolve_change(path.clone(), line, is_gone, cx);
        }
        // Nobody asks for the list of what is not committed, because it comes by itself.
        self.awaited = (self.scope != Scope::Uncommitted || !is_shown).then_some((path, line, is_gone));
        // This list may be older than what was seen, and so may be the lines of the file.
        if self.is_listed {
            self.ask_files(cx);
        }
        cx.notify();
    }

    /// Whether a capped list has only the staged version of a file, which may have a newer one that is not listed.
    fn shows_only_staged(&self, path: &Path) -> bool {
        let mut files = self.sheet.sections().iter().map(|section| &section.file);
        self.scope == Scope::Uncommitted
            && self.tree.as_ref().is_some_and(|tree| tree.left_out > 0)
            && !files.any(|file| file.area == Area::Changes && file.path == path)
    }

    fn show_line(&mut self, path: &Path, line: u32, is_gone: bool, cx: &mut Context<Self>) {
        let pending_alias = self.only.is_some() && !self.is_allowed(path);
        self.pending_target = false;
        self.clear_destination();
        self.open_error = None;
        let is_shown = self.show_place(path, Some(line), is_gone, cx);
        if is_shown {
            if self.shows_only_staged(path) {
                self.awaited_lines = true;
                self.resolve_uncommitted(path.to_path_buf(), Some(line), is_gone, cx);
            }
            self.show_lines(cx);
            self.preview_before = self.preview_lines;
        } else if !self.is_listed {
            self.show_lines(cx);
            self.awaited = Some((path.to_path_buf(), Some(line), is_gone));
        } else if self.scope == Scope::Uncommitted {
            self.awaited = Some((path.to_path_buf(), Some(line), is_gone));
            self.awaited_lines = true;
            self.resolve_uncommitted(path.to_path_buf(), Some(line), is_gone, cx);
            cx.notify();
        } else {
            if pending_alias {
                self.awaited = Some((path.to_path_buf(), Some(line), is_gone));
                if self.is_listed {
                    self.ask_files(cx);
                }
            }
            self.awaited_lines = true;
            self.resolve_change(path.to_path_buf(), Some(line), is_gone, cx);
            cx.notify();
        }
    }

    fn resolve_change(&mut self, path: PathBuf, line: Option<u32>, is_gone: bool, cx: &mut Context<Self>) {
        let token = self.navigation.wrapping_add(1);
        self.navigation = token;
        let (backend, workspace, scope) = (self.backend.clone(), self.workspace.clone(), self.scope.clone());
        let look = Look::ChangeAt { scope, path: path.clone() };
        let reply = off_thread(move || backend.request(Request::Look { workspace, look }));
        cx.spawn(async move |review, cx| {
            let Ok(reply) = reply.recv().await else {
                let _ = review.update(cx, |review, cx| {
                    if review.navigation != token {
                        return;
                    }
                    if review.awaited.is_none() {
                        review.open_error = Some(t!("The file could not be read").to_owned());
                        review.preview_lines = review.preview_before;
                        cx.notify();
                    }
                });
                return;
            };
            let _ = review.update(cx, |review, cx| {
                if review.navigation != token {
                    return;
                }
                let set = match reply {
                    Ok(Reply::ChangeSet(set)) => *set,
                    Err(failure) => {
                        if review.awaited.is_none() {
                            review.open_error = Some(failure.message);
                            review.preview_lines = review.preview_before;
                            cx.notify();
                        }
                        return;
                    }
                    Ok(_) => {
                        if review.awaited.is_none() {
                            review.open_error = Some(t!("the daemon gave another answer").to_owned());
                            review.preview_lines = review.preview_before;
                            cx.notify();
                        }
                        return;
                    }
                };
                let file = set
                    .files
                    .into_iter()
                    .filter(|file| {
                        file.area != Area::Conflicts
                            && review.is_allowed_file(file)
                            && (file.path == path || is_gone && file.original.as_deref() == Some(path.as_path()))
                    })
                    .min_by_key(|file| file.area == Area::Staged);
                let Some(file) = file else {
                    if !review.is_allowed(&path) {
                        // The other side may still find a rename that brings the file in, so the jump goes on waiting.
                        review.open_error = Some(t!("This comparison shows only the files that conflict").to_owned());
                        review.preview_lines = review.preview_before;
                        cx.notify();
                    } else if review.awaited.is_none() {
                        review.open_error = Some(t!("The file could not be read").to_owned());
                        review.preview_lines = review.preview_before;
                        review.awaited_lines = false;
                        cx.notify();
                    }
                    return;
                };
                if review.add_pinned(file, set.comparison, cx) && review.show_place(&path, line, is_gone, cx) {
                    review.open_error = None;
                    review.awaited = None;
                    if std::mem::take(&mut review.awaited_lines) {
                        review.show_lines(cx);
                    }
                    review.preview_before = review.preview_lines;
                } else if review.awaited.is_none() {
                    review.open_error = Some(t!("The file could not be read").to_owned());
                    review.preview_lines = review.preview_before;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn failed_uncommitted(&mut self, why: String, cx: &mut Context<Self>) {
        self.open_error = Some(why);
        self.preview_lines = self.preview_before;
        self.awaited = None;
        self.awaited_lines = false;
        // A file that is listed keeps the line it goes to, also while its lines are still on their way.
        if self.wanted.as_ref().is_some_and(|(key, ..)| self.sheet.find(key).is_none()) {
            self.wanted = None;
        }
        cx.notify();
    }

    fn resolve_uncommitted(&mut self, path: PathBuf, line: Option<u32>, is_gone: bool, cx: &mut Context<Self>) {
        let token = self.navigation.wrapping_add(1);
        self.navigation = token;
        let (backend, workspace) = (self.backend.clone(), self.workspace.clone());
        let look = Look::ChangesAt { path: path.clone() };
        let reply = off_thread(move || backend.request(Request::Look { workspace, look }));
        cx.spawn(async move |review, cx| {
            let Ok(reply) = reply.recv().await else {
                let _ = review.update(cx, |review, cx| {
                    if review.navigation != token {
                        return;
                    }
                    review.failed_uncommitted(t!("The file could not be read").to_owned(), cx);
                });
                return;
            };
            let _ = review.update(cx, |review, cx| {
                if review.navigation != token {
                    return;
                }
                let tree = match reply {
                    Ok(Reply::WorkingTree(tree)) => *tree,
                    Err(failure) => {
                        review.failed_uncommitted(failure.message, cx);
                        return;
                    }
                    Ok(_) => {
                        review.failed_uncommitted(t!("the daemon gave another answer").to_owned(), cx);
                        return;
                    }
                };
                let files: Vec<_> = tree
                    .files
                    .into_iter()
                    .filter(|file| {
                        file.area != Area::Conflicts
                            && review.is_allowed_file(file)
                            && (file.path == path || is_gone && file.original.as_deref() == Some(path.as_path()))
                    })
                    .collect();
                if files.is_empty() {
                    review.failed_uncommitted(t!("The file could not be read").to_owned(), cx);
                    return;
                }
                let mut added = true;
                for file in files {
                    let comparison = if file.area == Area::Staged { Comparison::Staged } else { Comparison::Unstaged };
                    added &= review.add_pinned(file, comparison, cx);
                }
                if added && review.show_place(&path, line, is_gone, cx) {
                    review.open_error = None;
                    review.awaited = None;
                    if std::mem::take(&mut review.awaited_lines) {
                        review.show_lines(cx);
                    }
                    review.preview_before = review.preview_lines;
                } else {
                    review.failed_uncommitted(t!("The file could not be read").to_owned(), cx);
                    return;
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn add_pinned(&mut self, file: ChangedFile, comparison: Comparison, cx: &mut Context<Self>) -> bool {
        if file.area == Area::Conflicts || !self.is_allowed_file(&file) {
            return false;
        }
        self.widen_only(&file, cx);
        let key = (file.area, file.path.clone());
        if self.sheet.find(&key).is_some() {
            return true;
        }
        self.extra.push((file.clone(), comparison.clone()));
        self.commentable.clear();
        if !self.sheet.add(file, comparison) {
            return false;
        }
        self.list.reset(self.sheet.len());
        cx.notify();
        true
    }

    /// Leaves the classes for the lines of a file. False when the file is not in the list.
    fn show_place(&mut self, path: &Path, line: Option<u32>, is_gone: bool, cx: &mut Context<Self>) -> bool {
        let is_it = |file: &ChangedFile| file.path == path || is_gone && file.original.as_deref() == Some(path);
        let files = self.sheet.sections().iter().map(|section| &section.file).filter(|file| is_it(file));
        // What is not staged is newer.
        let Some(file) = files.min_by_key(|file| file.area == Area::Staged) else { return false };
        let key = (file.area, file.path.clone());
        self.place_file(key.clone(), cx);
        self.wanted = Some((key, line, is_gone));
        self.show_wanted();
        true
    }

    /// Notes are about the files as they are now, so an older version of one takes none.
    fn takes_notes(&self, section: usize) -> bool {
        let file = &self.sheet.sections()[section].file;
        let listed = self.sheet.find(&(Area::Changes, file.path.clone())).is_some();
        let has_newer = listed || self.capped_newer.contains(&file.path);
        if file.area == Area::Staged && self.capped_pending.contains(&file.path) {
            return false;
        }
        if file.area == Area::Staged
            && !has_newer
            && self.tree.as_ref().is_some_and(|tree| tree.left_out > 0)
            && !self.capped_checked.contains(&file.path)
        {
            return false;
        }
        takes_notes_for(&self.scope, file.area, has_newer)
    }

    /// The window is about to close.
    pub fn keep_draft(&mut self, cx: &mut Context<Self>) {
        self.notes.update(cx, |notes, cx| notes.keep_draft(cx));
        self.sync_held_draft(cx);
    }

    /// Does an open note with text wait for its staged row to be verified again?
    pub fn has_held_draft(&self, cx: &App) -> bool {
        self.notes.read(cx).has_held_draft(cx)
    }

    /// Where a line of the new version is in the window, inside its number, for a test that points at it.
    pub fn line_place(&self, path: &Path, line: u32) -> Option<(f32, f32)> {
        self.line_place_in(path, line, None)
    }

    /// The same for one side of the comparison that takes no notes, such as an older staged version.
    pub fn line_place_in(&self, path: &Path, line: u32, area: Option<Area>) -> Option<(f32, f32)> {
        let sections = self.sheet.sections().len();
        for section in 0..sections {
            let file = &self.sheet.sections()[section].file;
            let right_file = file.path == path && area.is_none_or(|area| file.area == area);
            if !right_file || (area.is_none() && !self.takes_notes(section)) {
                continue;
            }
            for at in self.sheet.items(section) {
                if let Some(Item::Line(_, row)) = self.sheet.item(at)
                    && row.after().map(|after| after + 1) == Some(line)
                    && let Some(bounds) = self.list.bounds_for_item(at)
                {
                    let half = if self.style.is_split && matches!(row, Line::Sides(_)) {
                        bounds.size.width / 2.0
                    } else {
                        px(0.0)
                    };
                    let x = bounds.left() + half + px(10.0);
                    let y = bounds.top() + px(9.5);
                    return Some((f32::from(x), f32::from(y)));
                }
            }
        }
        None
    }

    /// The open note field, for a test that composes a letter in it.
    pub fn note_input(&self, cx: &App) -> Option<Entity<gpui_component::input::TextareaState>> {
        self.notes.read(cx).draft_input()
    }

    /// What is in the open note field now.
    pub fn note_draft_text(&self, cx: &App) -> Option<String> {
        self.notes.read(cx).draft_text(cx)
    }

    /// Is a file still on its way?
    pub fn is_loading(&self) -> bool {
        !self.is_listed
            || self.sheet.sections().iter().any(|section| matches!(section.load, Load::Waiting | Load::Loading))
    }

    /// The file and the row in it that the user is at.
    pub fn place(&self) -> Option<(&Path, usize)> {
        let cursor = self.cursor?;
        let section = (0..self.sheet.sections().len()).find(|at| self.sheet.items(*at).contains(&cursor))?;
        Some((&self.sheet.sections()[section].file.path, cursor - self.sheet.items(section).start))
    }

    /// Why a selected file could not be opened, while it stays open.
    pub fn open_error(&self) -> Option<&str> {
        self.open_error.as_deref()
    }

    /// Why the capped fixed-path lookup of a conflict comparison failed.
    pub fn only_error(&self) -> Option<&str> {
        self.only_error.as_deref()
    }

    /// Why files beyond the cap that stay open could not be read again.
    pub fn pinned_error(&self) -> Option<&str> {
        self.pinned_error.as_deref()
    }

    /// Whether the capped fixed-path lookup of a conflict comparison is on its way.
    pub fn only_pending(&self) -> bool {
        self.only_pending
    }

    /// How many changed files are not shown, after displayed pinned and fetched rows.
    pub fn hidden_count(&self) -> u32 {
        let pinned_not_listed = self
            .extra
            .iter()
            .filter(|(file, _)| {
                !self
                    .listed
                    .iter()
                    .chain(self.only_fetched.iter())
                    .any(|(own, _)| own.area == file.area && own.path == file.path)
            })
            .count() as u32;
        let fetched_not_listed = self
            .only_fetched
            .iter()
            .filter(|(file, _)| !self.listed.iter().any(|(own, _)| own.area == file.area && own.path == file.path))
            .count() as u32;
        self.left_out.saturating_sub(pinned_not_listed + fetched_not_listed)
    }

    /// Paths in the rows shown now.
    pub fn shown_paths(&self) -> Vec<PathBuf> {
        self.sheet.sections().iter().map(|section| section.file.path.clone()).collect()
    }

    fn picked(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.finish_drag_at(Some(event.position), window, cx);
    }

    /// Whether a drag for choosing lines is running.
    pub fn has_drag(&self) -> bool {
        self.drag.is_some()
    }

    fn set_hover_line(&mut self, next: Option<(PathBuf, u32)>, cx: &mut Context<Self>) {
        if self.hover_line != next {
            self.hover_line = next;
            cx.notify();
        }
    }

    /// Lines that can take notes in one file, while the sheet stays as it is.
    fn commentable_lines(&mut self, path: &Path) -> Rc<Commentable> {
        if let Some(found) = self.commentable.get(path) {
            return found.clone();
        }
        let mut lines = Commentable::default();
        let sections = self.sheet.sections().len();
        for section in 0..sections {
            if !self.takes_notes(section) || self.sheet.sections()[section].is_folded {
                continue;
            }
            if self.sheet.sections()[section].file.path != path {
                continue;
            }
            let mut rows = Vec::new();
            let mut pairs = Vec::new();
            let mut is_sides = false;
            for at in self.sheet.items(section) {
                let Some(Item::Line(_, line)) = self.sheet.item(at) else { continue };
                match line {
                    Line::Inline(row) => rows.push(row),
                    Line::Sides(pair) => {
                        is_sides = true;
                        pairs.push(pair);
                    }
                }
            }
            // Both renderings use the logical pairs, so a deletion-only row stops the same lines inline and side by side.
            let pairs = if is_sides { pairs } else { side_by_side(&rows) };
            let mut previous: Option<u32> = None;
            let mut removed = false;
            for pair in pairs {
                let after = match pair {
                    Pair::Same { after, .. } => Some(after),
                    Pair::Changed { after, .. } => after,
                    Pair::Folded { .. } => None,
                };
                if let Some(after) = after {
                    let number = after + 1;
                    if let Some(prev) = previous
                        && number == prev.saturating_add(1)
                        && removed
                    {
                        lines.stop_after(prev);
                    }
                    lines.insert(number);
                    previous = Some(number);
                    removed = false;
                } else if matches!(pair, Pair::Changed { after: None, .. }) {
                    removed = true;
                }
            }
        }
        let lines = Rc::new(lines);
        self.commentable.insert(path.to_path_buf(), lines.clone());
        lines
    }

    fn pick_line(
        &mut self,
        path: &Path,
        line: u32,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let available = self.commentable_lines(path);
        if !available.contains(line) {
            return;
        }
        let starts =
            self.notes.update(cx, |notes, cx| notes.pick(path, line, event.modifiers.shift, &available, window, cx));
        if starts {
            window.focus(&self.focus, cx);
            self.start_drag(path.to_path_buf(), event.position, cx);
        }
    }

    fn start_drag(&mut self, path: PathBuf, pointer: Point<Pixels>, _cx: &mut Context<Self>) {
        // An older drag keeps the lines that were just picked, and its frames stop at the next tick.
        self.drag = None;
        self.drag_serial = self.drag_serial.wrapping_add(1);
        let serial = self.drag_serial;
        self.drag = Some(Drag { path, pointer, serial, last: Instant::now(), scrolling: false });
    }

    fn finish_drag_at(&mut self, pointer: Option<Point<Pixels>>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pointer) = pointer
            && let Some(path) = self.drag.as_ref().map(|drag| drag.path.clone())
        {
            let viewport = self.list.viewport_bounds();
            let y = pointer.y.max(viewport.top() + px(1.0)).min(viewport.bottom() - px(1.0));
            let available = self.commentable_lines(&path);
            if let Some((found, line)) = self.line_at_y(y)
                && found == path
            {
                self.notes.update(cx, |notes, cx| notes.extend(&path, line, &available, cx));
            } else {
                self.notes.update(cx, |notes, cx| notes.refresh_pick(&path, &available, cx));
            }
        }
        // Frames at the edge end when they no longer belong to a drag.
        self.drag = None;
        self.notes.update(cx, |notes, cx| notes.picked(window, cx));
        self.reconcile_draft(cx);
        cx.notify();
    }

    /// Starts frames at the edge of the view while the pointer rests there.
    fn ensure_scroll_frames(&mut self, cx: &mut Context<Self>) {
        let Some(drag) = self.drag.as_mut().filter(|drag| !drag.scrolling) else { return };
        drag.scrolling = true;
        drag.last = Instant::now();
        let serial = drag.serial;
        cx.spawn(async move |review, cx| {
            loop {
                cx.background_executor().timer(FRAME).await;
                let keep = review.update(cx, |review, cx| review.scroll_tick(serial, cx)).unwrap_or(false);
                if !keep {
                    break;
                }
            }
        })
        .detach();
    }

    fn cancel_drag(&mut self, cx: &mut Context<Self>) {
        let had = self.drag.take().is_some();
        self.notes.update(cx, |notes, cx| notes.cancel_pick(cx));
        if had {
            cx.notify();
        }
    }

    fn line_at_y(&self, y: Pixels) -> Option<(PathBuf, u32)> {
        let viewport = self.list.viewport_bounds();
        let from = self.list.logical_scroll_top().item_ix;
        for at in from..self.sheet.len() {
            let Some(bounds) = self.list.bounds_for_item(at) else { break };
            if bounds.top() > viewport.bottom() {
                break;
            }
            if y < bounds.top() || y > bounds.bottom() {
                continue;
            }
            let Some(Item::Line(section, line)) = self.sheet.item(at) else { continue };
            if !self.takes_notes(section) {
                continue;
            }
            let Some(after) = line.after() else { continue };
            return Some((self.sheet.sections()[section].file.path.clone(), after + 1));
        }
        None
    }

    fn scroll_tick(&mut self, serial: u64, cx: &mut Context<Self>) -> bool {
        if self.drag.as_ref().is_none_or(|drag| drag.serial != serial) || !self.notes.read(cx).has_drag() {
            return false;
        }
        let Some(drag) = self.drag.as_mut() else { return false };
        let frame_ms = drag.last.elapsed().as_secs_f32() * 1000.0;
        drag.last = Instant::now();
        let (path, pointer) = (drag.path.clone(), drag.pointer);
        let viewport = self.list.viewport_bounds();
        let step =
            drag_scroll_step(f32::from(viewport.top()), f32::from(viewport.bottom()), f32::from(pointer.y), frame_ms);
        let moved = if step != 0.0 {
            let before = self.list.logical_scroll_top();
            self.list.scroll_by(px(step));
            if self.list.logical_scroll_top() != before {
                cx.notify();
                true
            } else {
                false
            }
        } else {
            false
        };
        let y = pointer.y.max(viewport.top() + px(1.0)).min(viewport.bottom() - px(1.0));
        if let Some((found, line)) = self.line_at_y(y)
            && found == path
        {
            let available = self.commentable_lines(&path);
            self.notes.update(cx, |notes, cx| notes.extend(&path, line, &available, cx));
        }
        if !moved && let Some(drag) = self.drag.as_mut().filter(|drag| drag.serial == serial) {
            drag.scrolling = false;
        }
        moved
    }

    fn mouse_moved(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.drag.is_none() {
            return;
        }
        if event.pressed_button != Some(MouseButton::Left) {
            // The release came too far away to be seen.
            self.finish_drag_at(None, window, cx);
            return;
        }
        let Some(drag) = self.drag.as_mut() else { return };
        drag.pointer = event.position;
        let path = drag.path.clone();
        let pointer_y = event.position.y;
        if let Some((found, line)) = self.line_at_y(pointer_y)
            && found == path
        {
            let available = self.commentable_lines(&path);
            self.notes.update(cx, |notes, cx| notes.extend(&path, line, &available, cx));
        }
        let viewport = self.list.viewport_bounds();
        let step =
            drag_scroll_step(f32::from(viewport.top()), f32::from(viewport.bottom()), f32::from(pointer_y), 16.0);
        if step != 0.0 {
            self.ensure_scroll_frames(cx);
        }
    }

    /// Writes a note about the line the user stepped to, or the first one below it.
    fn add_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let from = self.cursor.unwrap_or_else(|| self.list.logical_scroll_top().item_ix);
        let mut lines = (from..self.sheet.len()).filter_map(|at| match self.sheet.item(at)? {
            Item::Line(section, line) if self.takes_notes(section) => Some((at, section, line.after()?)),
            _ => None,
        });
        let Some((at, section, line)) = lines.next() else { return };
        drop(lines);
        let path = self.sheet.sections()[section].file.path.clone();
        self.cursor = Some(at);
        let available = self.commentable_lines(&path);
        self.notes.update(cx, |notes, cx| notes.write_at(&path, line + 1, (*available).clone(), window, cx));
    }

    fn show_wanted(&mut self) {
        let Some((key, line, is_gone)) = &self.wanted else { return };
        let section = self.sheet.find(key).map(|at| &self.sheet.sections()[at]);
        // What is there may be older than the line that is wanted.
        if section.is_some_and(|section| section.is_stale) || self.loading.contains(key) {
            return;
        }
        match section.map(|section| &section.load) {
            Some(Load::Ready(_)) => {}
            Some(Load::Waiting | Load::Loading) => return,
            _ => {
                self.wanted = None;
                return;
            }
        }
        let place = match line {
            Some(line) => self.sheet.at_line(key, *line, *is_gone).map(|at| (at, at.saturating_sub(4))),
            None => self.sheet.find(key).map(|section| self.sheet.items(section).start).map(|at| (at, at)),
        };
        if let Some((at, top)) = place {
            self.cursor = Some(at);
            self.list.scroll_to(ListOffset { item_ix: top, offset_in_item: px(0.0) });
        }
        self.wanted = None;
    }

    /// Everything is as high as its text, which has another size now.
    pub fn measure_again(&mut self) {
        self.list.remeasure();
    }

    /// Is an open field that waits below this line drawn in a version that takes no notes? Only when no
    /// lines of a version that does are shown, because it would be there twice otherwise.
    fn holds_draft_at(&self, path: &Path, line: u32, cx: &App) -> bool {
        let sections = self.sheet.sections();
        let takes = |section: usize| {
            let own = &sections[section];
            own.file.path == path && matches!(own.load, Load::Ready(_)) && self.takes_notes(section)
        };
        self.notes.read(cx).has_held_draft_at(path, line) && !(0..sections.len()).any(takes)
    }

    /// Whether this version of a file is the staged one of a list that was cut off, and is known to take its notes.
    fn is_known_staged(&self, section: usize) -> bool {
        let file = &self.sheet.sections()[section].file;
        file.area == Area::Staged && self.capped_shown.contains(&file.path)
    }

    /// Are notes, or the open field, drawn below this line of this version?
    fn has_notes_below(&self, section: usize, line: u32, cx: &App) -> bool {
        let path = &self.sheet.sections()[section].file.path;
        let is_host = self.takes_notes(section) || self.is_known_staged(section) || self.holds_draft_at(path, line, cx);
        is_host && self.notes.read(cx).has_below(path, line)
    }

    /// The row below which a note about this line is drawn, also for a held draft on a pending staged row.
    fn note_item(&self, path: &Path, line: u32, cx: &App) -> Option<usize> {
        let held = self.holds_draft_at(path, line, cx);
        let section = (0..self.sheet.sections().len()).find(|section| {
            (self.takes_notes(*section) || held) && self.sheet.sections()[*section].file.path == path
        })?;
        let key = (self.sheet.sections()[section].file.area, path.to_path_buf());
        self.sheet.at_line(&key, line, false)
    }

    /// Keeps the field that the user types into where it is on the screen when other rows come before it. What is not
    /// drawn loses the keyboard. The new rows have no height yet, so they are counted.
    fn keep_draft_in_place(&mut self, window: &Window, cx: &App) {
        let moves = std::mem::take(&mut self.draft_moves);
        let notes = self.notes.read(cx);
        let Some(field) = notes.draft_input().filter(|_| notes.has_keyboard(window, cx)) else {
            self.draft_place = None;
            return;
        };
        let Some(at) = notes.draft_end().and_then(|(path, line)| self.note_item(&path, line, cx)) else { return };
        let top = self.list.logical_scroll_top();
        // The user has scrolled past it.
        let Some(below) = at.checked_sub(top.item_ix) else {
            self.draft_place = None;
            return;
        };
        if moves {
            self.follow_scroll();
        }
        let known = self.draft_place.filter(|(known, ..)| moves && *known == field.entity_id());
        let before = known.map_or(below, |(_, before, _)| before);
        let first = at.saturating_sub(before);
        if before != below {
            self.list.scroll_to(ListOffset { item_ix: first, ..top });
        }
        self.draft_place = Some((field.entity_id(), before, first));
    }

    /// What the user has scrolled since the place was noted stays.
    fn follow_scroll(&mut self) {
        let first = self.list.logical_scroll_top().item_ix;
        let now = |(field, below, known): (_, usize, usize)| Some((field, (known + below).checked_sub(first)?, first));
        self.draft_place = self.draft_place.and_then(now);
    }

    /// After rows came or went. That is no scroll of the user.
    fn rows_changed(&mut self) {
        self.draft_moves = true;
        let first = self.list.logical_scroll_top().item_ix;
        self.draft_place = self.draft_place.map(|(field, below, _)| (field, below, first));
    }

    /// Keeps the open note's last line and its card in view while it grows or the keyboard moves it.
    fn reveal_draft(&mut self, cx: &App) {
        let Some((path, line)) = self.notes.read(cx).draft_end() else { return };
        if let Some(at) = self.note_item(&path, line, cx) {
            self.list.scroll_to_reveal_item(at);
        }
    }

    /// The loaded working-tree text of a section that takes notes for `path`.
    fn loaded_note_text(&self, path: &Path) -> Option<Text> {
        (0..self.sheet.sections().len()).find_map(|section| {
            let own = &self.sheet.sections()[section];
            if own.file.path != path || !self.takes_notes(section) {
                return None;
            }
            match &own.load {
                Load::Ready(body) => Some(body.after.clone()),
                _ => None,
            }
        })
    }

    fn capture_draft_base(&mut self, path: &Path) {
        if let Some(text) = self.loaded_note_text(path) {
            self.draft_base = Some((path.to_path_buf(), text));
        }
    }

    /// Is a note-taking section for `path` being loaded again, so the draft's current lines may still remap to the new
    /// text? On-demand or failed sections do not hold it.
    fn awaiting_note_body(&self, path: &Path) -> bool {
        (0..self.sheet.sections().len()).any(|section| {
            let own = &self.sheet.sections()[section];
            own.file.path == path
                && self.takes_notes(section)
                && (own.is_stale
                    || matches!(own.load, Load::Waiting | Load::Loading)
                    || self.loading.contains(&(own.file.area, own.file.path.clone())))
        })
    }

    /// Could the lines of `path` that take notes not be read?
    fn has_failed(&self, path: &Path) -> bool {
        (0..self.sheet.sections().len()).any(|section| {
            let own = &self.sheet.sections()[section];
            own.file.path == path && self.takes_notes(section) && matches!(own.load, Load::Failed(_))
        })
    }

    /// Starts loading the note-taking body of `path` even when the review is hidden or the section folded.
    fn start_note_body_load(&mut self, path: &Path, cx: &mut Context<Self>) {
        let section = (0..self.sheet.sections().len()).find(|section| {
            let own = &self.sheet.sections()[*section];
            own.file.path == path && self.takes_notes(*section) && (own.is_stale || matches!(own.load, Load::Waiting))
        });
        if let Some(section) = section {
            self.load(section, cx);
        }
    }

    /// Tells the store whether this review holds a draft that must keep its workspace and tab.
    fn sync_held_draft(&mut self, cx: &mut Context<Self>) {
        let held = self.notes.read(cx).has_held_draft(cx);
        let (workspace, token) = (self.workspace.clone(), self.hold_token);
        self.store.update(cx, |store, _| store.hold_review(&workspace, token, held));
    }

    /// Keeps an open note hosted on its line, or saves its text as a note when its row or line is gone.
    fn reconcile_draft(&mut self, cx: &mut Context<Self>) {
        let Some((path, first, last)) = self.notes.read(cx).draft_span() else {
            self.draft_base = None;
            self.hold_unverified = None;
            return;
        };
        let pending = self.capped_pending.contains(&path) && self.capped_staged_only_paths().contains(&path);
        if pending {
            self.hold_unverified = Some(path.clone());
            self.notes.update(cx, |notes, cx| notes.hold_draft(true, cx));
            self.sync_held_draft(cx);
            return;
        }
        if self.awaiting_note_body(&path) && self.draft_base.as_ref().is_some_and(|(own, _)| *own == path) {
            self.start_note_body_load(&path, cx);
            self.notes.update(cx, |notes, cx| notes.hold_draft(true, cx));
            self.sync_held_draft(cx);
            return;
        }
        let available = self.commentable_lines(&path);
        if !available.contains_range(first, last) {
            let was_waiting = self.notes.read(cx).is_holding_draft() && self.has_failed(&path);
            let unverified = was_waiting || self.hold_unverified.as_ref() == Some(&path);
            self.draft_base = None;
            self.notes.update(cx, |notes, cx| notes.keep_draft_as(unverified, cx));
            self.hold_unverified = None;
            self.sync_held_draft(cx);
            self.list.remeasure();
            self.refocus_home = true;
            return;
        }
        self.hold_unverified = None;
        self.notes.update(cx, |notes, cx| notes.hold_draft(false, cx));
        self.sync_held_draft(cx);
        self.notes.update(cx, |notes, cx| notes.set_draft_available((*available).clone(), cx));
        self.capture_draft_base(&path);
    }

    /// Whether the shelf offers to start an agent with the notes, for tests.
    pub fn offers_start(&self, cx: &App) -> bool {
        self.notes.read(cx).offers_start(cx)
    }

    /// Whether the shelf asks which agent gets the notes, for tests.
    pub fn shelf_chooser_open(&self, cx: &App) -> bool {
        self.notes.read(cx).is_choosing_shelf()
    }

    /// Whether a note field or notes of this row are shown, also while its staged row is checked again, for tests.
    pub fn note_field_shown(&self, path: &Path, line: u32, cx: &App) -> bool {
        self.note_fields_shown(path, line, cx) > 0
    }

    /// In how many versions of the file they are shown, for tests.
    pub fn note_fields_shown(&self, path: &Path, line: u32, cx: &App) -> usize {
        let sections = self.sheet.sections();
        let has = |section: &usize| {
            let own = &sections[*section];
            let is_drawn = own.file.path == path && matches!(own.load, Load::Ready(_));
            is_drawn && self.has_notes_below(*section, line, cx)
        };
        (0..sections.len()).filter(has).count()
    }

    /// Whether the open note's row and card fit in the list, for tests.
    pub fn note_end_visible(&self, cx: &App) -> bool {
        let Some((path, line)) = self.notes.read(cx).draft_end() else { return false };
        let Some(at) = self.note_item(&path, line, cx) else { return false };
        let viewport = self.list.viewport_bounds();
        self.list.bounds_for_item(at).is_some_and(|bounds| {
            bounds.top() >= viewport.top() - px(1.0) && bounds.bottom() <= viewport.bottom() + px(1.0)
        })
    }

    fn splice(&mut self, change: impl FnOnce(&mut Sheet) -> (Range<usize>, usize)) {
        self.commentable.clear();
        self.follow_scroll();
        let (before, now) = change(&mut self.sheet);
        // The line it is at may have moved with what is above.
        self.cursor = self.cursor.and_then(|at| match at {
            at if at < before.start => Some(at),
            at if at >= before.end => Some(at - before.len() + now),
            _ => None,
        });
        self.list.splice(before, now);
        self.rows_changed();
    }

    fn load(&mut self, section: usize, cx: &mut Context<Self>) {
        let file = &self.sheet.sections()[section];
        let (key, comparison) = ((file.file.area, file.file.path.clone()), file.comparison.clone());
        if self.loading.len() >= MOST_AT_ONCE || !self.loading.insert(key.clone()) {
            return;
        }
        let original = file.file.original.clone();
        let paths = [original.clone().unwrap_or_else(|| key.1.clone()), key.1.clone()];
        let look = Look::Versions { path: key.1.clone(), original, comparison };
        self.commentable.clear();
        let _ = self.sheet.change(section, |section| {
            section.is_stale = false;
            if matches!(section.load, Load::Waiting | Load::OnDemand(_)) {
                section.load = Load::Loading;
            }
        });
        let (backend, workspace) = (self.backend.clone(), self.workspace.clone());
        let whitespace = if self.style.shows_whitespace { Whitespace::Shown } else { Whitespace::Ignored };
        let is_dark = self.is_dark;
        let loaded = off_thread(move || match backend.request(Request::Look { workspace, look }) {
            Ok(Reply::Versions(versions)) => {
                load(*versions, paths.each_ref().map(PathBuf::as_path), whitespace, is_dark)
            }
            Ok(_) => Load::Failed(t!("the daemon gave another answer").to_owned()),
            Err(failure) => Load::Failed(failure.message),
        });
        cx.spawn(async move |review, cx| {
            let gone = || Load::Failed(t!("the comparison was cut off").to_owned());
            let loaded = loaded.recv().await.unwrap_or_else(|_| gone());
            let _ = review.update(cx, |review, cx| {
                review.loading.remove(&key);
                if let Some(section) = review.sheet.find(&key) {
                    let old_after = review
                        .takes_notes(section)
                        .then(|| match &review.sheet.sections()[section].load {
                            Load::Ready(body) => Some(body.after.clone()),
                            _ => None,
                        })
                        .flatten();
                    let new_after = match &loaded {
                        Load::Ready(body) => Some(body.after.clone()),
                        _ => None,
                    };
                    review.splice(|sheet| sheet.change(section, |section| section.load = loaded));
                    let takes = review.takes_notes(section);
                    let path = key.1.clone();
                    let base = review.draft_base.as_ref().filter(|(own, _)| *own == path).map(|(_, text)| text.clone());
                    // Another file says nothing about the lines of the open note.
                    let is_noted = review.notes.read(cx).draft_span().is_some_and(|(own, ..)| own == path);
                    if let (Some(old), Some(new)) = (old_after.or(base), new_after.clone())
                        && takes
                        && is_noted
                    {
                        let unverified = review.hold_unverified.as_ref() == Some(&path);
                        review.notes.update(cx, |notes, cx| notes.remap_draft(&path, &old, &new, unverified, cx));
                        review.draft_base = Some((path.clone(), new));
                        if review.notes.read(cx).draft_span().is_none() {
                            review.hold_unverified = None;
                        }
                    }
                    review.reconcile_draft(cx);
                    review.show_wanted();
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Other colors, or another way to compare.
    fn reload(&mut self, cx: &mut Context<Self>) {
        self.commentable.clear();
        self.sheet.reload();
        cx.notify();
    }

    pub fn shows_classes(&self) -> bool {
        !self.preview_lines && (self.local_classes || self.style.shows_classes)
    }

    /// A switch or the command for classes: conflict comparisons ask the shell to switch every side together.
    pub fn ask_classes(&mut self, shows: bool, cx: &mut Context<Self>) {
        if self.only.is_some() {
            cx.emit(ReviewSignal::Classes { shows });
        } else {
            self.choose_classes(shows, cx);
        }
    }

    /// A switch or the command for classes, which changes the saved preference.
    pub fn choose_classes(&mut self, shows: bool, cx: &mut Context<Self>) {
        if self.only.is_some() {
            if self.shows_classes() == shows {
                return;
            }
            self.pending_target = false;
            self.clear_destination();
            let before = self.shows_classes();
            self.preview_lines = !shows && self.style.shows_classes;
            self.local_classes = shows && !self.style.shows_classes;
            if before != self.shows_classes() {
                cx.notify();
            }
            return;
        }
        let may_change = self.store.read(cx).may_change_settings();
        if !may_change && self.shows_classes() == shows {
            return;
        }
        self.clear_destination();
        if !may_change {
            let before = self.shows_classes();
            self.awaited_lines = false;
            if shows {
                self.preview_lines = false;
                self.preview_before = false;
                self.local_classes = !self.style.shows_classes;
            } else {
                self.local_classes = false;
                self.preview_lines = self.style.shows_classes;
                self.preview_before = self.preview_lines;
            }
            self.store.update(cx, |store, cx| store.change_settings(|_| {}, cx));
            if before != self.shows_classes() {
                cx.notify();
            }
            return;
        }
        if self.store.read(cx).settings.review.shows_classes != shows {
            self.store.update(cx, |store, cx| {
                store.change_settings(|settings| settings.review.shows_classes = shows, cx);
            });
        }
        if self.store.read(cx).settings.review.shows_classes != shows {
            return;
        }
        self.preview_lines = false;
        self.awaited_lines = false;
        self.local_classes = false;
        self.style.shows_classes = shows;
        // Also when the mode was shown already, because the reason why a jump had failed is gone.
        cx.notify();
    }

    /// The command that opens the diagram keeps working when the settings cannot be saved.
    pub(crate) fn show_classes_command(&mut self, cx: &mut Context<Self>) {
        if self.only.is_some() {
            return;
        }
        if self.store.read(cx).may_change_settings() {
            self.choose_classes(true, cx);
            return;
        }
        self.clear_destination();
        let before = self.shows_classes();
        self.preview_lines = false;
        self.local_classes = !self.style.shows_classes;
        if before != self.shows_classes() {
            cx.notify();
        }
    }

    pub fn style(&mut self, change: impl FnOnce(&mut ReviewStyle), cx: &mut Context<Self>) {
        let before = self.style;
        change(&mut self.style);
        if self.style.shows_classes != before.shows_classes {
            self.clear_destination();
            self.pending_target = false;
            self.preview_before = false;
            self.preview_lines = false;
            self.local_classes = false;
        }
        if self.style.is_split != before.is_split {
            let is_split = self.style.is_split;
            self.keep_place(|sheet| sheet.split(is_split));
        }
        if self.style.wraps != before.wraps {
            self.sideways.go(px(0.0));
            self.list.remeasure();
        }
        if self.style.shows_whitespace != before.shows_whitespace {
            self.reload(cx);
        }
        if self.style != before {
            cx.emit(ReviewSignal::Styled(self.style));
        }
        self.reconcile_draft(cx);
        cx.notify();
    }

    fn step(&mut self, is_forward: bool, cx: &mut Context<Self>) {
        self.pending_target = false;
        self.clear_destination();
        self.preview_before = self.preview_lines;
        let from = self.cursor.unwrap_or_else(|| self.list.logical_scroll_top().item_ix);
        let next = if is_forward { self.sheet.next_change(Some(from)) } else { self.sheet.previous_change(from) };
        if let Some(at) = next {
            self.cursor = Some(at);
            // With some lines above it, which tell where it is.
            self.list.scroll_to(ListOffset { item_ix: at.saturating_sub(4), offset_in_item: px(0.0) });
            cx.notify();
        }
    }

    fn scroll_sideways(&mut self, event: &ScrollEvent, cx: &mut Context<Self>) {
        let delta = event.delta.pixel_delta(theme::pixels(LINE, cx));
        if delta.x == px(0.0) && delta.y == px(0.0) {
            return;
        }
        self.pending_target = false;
        self.clear_destination();
        self.preview_before = self.preview_lines;
        if self.style.wraps || delta.x.abs() <= delta.y.abs() {
            return;
        }
        self.sideways.go(self.sideways.left() - delta.x);
        cx.notify();
    }

    fn measure_sideways(&self, window: &Window, cx: &Context<Self>) {
        #[expect(clippy::cast_precision_loss, reason = "lines are far shorter")]
        let widest = self.letter(window) * self.sheet.widest() as f32 + theme::pixels(BEFORE_LINE, cx);
        self.sideways.holds(if self.style.wraps { px(0.0) } else { widest }, 1 + u16::from(self.style.is_split));
    }

    fn letter(&self, window: &Window) -> Pixels {
        let text = window.text_system();
        let font = text.resolve_font(&self.font);
        let size = dp(TEXT).to_pixels(window.rem_size());
        text.advance(font, size, '0').map_or(size * 0.6, |advance| advance.width)
    }

    fn item(&mut self, at: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(item) = self.sheet.item(at) else { return div().into_any_element() };
        let section = item.section();
        if !self.sheet.sections()[section].is_folded && self.sheet.sections()[section].wants_loading() {
            self.load(section, cx);
        }
        match item {
            Item::Heading(section) => self.heading(section, "heading", cx).into_any_element(),
            Item::Notice(section) => self.notice(section, cx),
            Item::Line(section, line) => {
                let Load::Ready(body) = &self.sheet.sections()[section].load else { return div().into_any_element() };
                let is_current = self.cursor == Some(at);
                let row = self.line(at, section, &body.clone(), line, is_current, window, cx);
                let Some(after) = line.after() else { return row };
                let path = self.sheet.sections()[section].file.path.clone();
                if !self.has_notes_below(section, after + 1, cx) {
                    return row;
                }
                let (takes, known) = (self.takes_notes(section), self.is_known_staged(section));
                let available = self.commentable_lines(&path);
                let below = self.notes.update(cx, |notes, cx| {
                    notes.below(&path, after + 1, window, available, !takes && !known, !takes, cx)
                });
                if below.is_empty() { row } else { div().w_full().child(row).children(below).into_any_element() }
            }
        }
    }

    fn heading(&self, at: usize, id: &str, cx: &Context<Self>) -> Stateful<Div> {
        let palette = Palette::get(cx);
        let section = &self.sheet.sections()[at];
        let (file, path) = (&section.file, &section.file.path);
        let name = path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let folder = path.parent().map(|folder| folder.display().to_string()).unwrap_or_default();
        let original = file.original.as_ref().map(|original| t!("from {path}", path = original.display()));
        let copied = path.display().to_string();
        div()
            .id(SharedString::from(format!("{id}-{at}")))
            .flex()
            .items_center()
            .gap(dp(8.0))
            .h(dp(HEADING))
            .w_full()
            .px(dp(12.0))
            .bg(palette.panel)
            .border_b_1()
            .border_t_1()
            .border_color(palette.line)
            .text_size(theme::BODY)
            .cursor_pointer()
            .on_click(cx.listener(move |review, _, _, cx| {
                review.splice(|sheet| sheet.change(at, |section| section.is_folded = !section.is_folded));
                review.reconcile_draft(cx);
                cx.notify();
            }))
            .child(arrow(!section.is_folded, dp(12.0), palette.dim))
            .child(div().w(dp(10.0)).text_color(color_of(file.kind, &palette)).child(letter(file.kind)))
            .child(file_icon(path, palette.dim))
            .child(div().flex_none().font_weight(gpui::FontWeight::SEMIBOLD).child(name))
            .child(div().min_w_0().truncate().text_color(palette.faint).child(original.unwrap_or(folder)))
            .when(file.area == Area::Staged, |row| {
                row.child(div().flex_none().text_size(theme::SMALL).text_color(palette.dim).child(t!("staged")))
            })
            .child(div().flex_1())
            .child(
                div()
                    .id(SharedString::from(format!("{id}-copy-{at}")))
                    .flex_none()
                    .text_size(theme::SMALL)
                    .text_color(palette.faint)
                    .hover(|style| style.text_color(palette.text))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(copied.clone()));
                    })
                    .child(t!("copy path")),
            )
            .children(counts(file.lines, &palette))
    }

    fn notice(&self, at: usize, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let section = &self.sheet.sections()[at];
        // About as high as what will be there, so that the list does not jump.
        #[expect(clippy::cast_precision_loss, reason = "at most a few hundred")]
        let height = section.file.lines.map_or(1, |lines| (lines.added + lines.removed + 6).min(40)) as f32 * LINE;
        let (text, action) = match &section.load {
            Load::Waiting | Load::Loading | Load::Ready(_) => {
                return div()
                    .h(dp(height))
                    .p(dp(12.0))
                    .text_color(palette.faint)
                    .child(t!("Comparing\u{2026}"))
                    .into_any_element();
            }
            Load::Nothing(why) => ((*why).to_owned(), None),
            Load::Failed(why) => (t!("This file could not be compared: {why}", why = why), Some(t!("Try again"))),
            Load::OnDemand(why) => (why.clone(), Some(t!("Compare"))),
        };
        let action = action.map(|label| {
            div()
                .id(SharedString::from(format!("load-{at}")))
                .px(dp(8.0))
                .border_1()
                .rounded(theme::ROUND)
                .border_color(palette.line)
                .text_color(palette.text)
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .on_click(cx.listener(move |review, _, _, cx| {
                    review.splice(|sheet| sheet.change(at, |section| section.load = Load::Waiting));
                    cx.notify();
                }))
                .child(label)
        });
        let row = div().flex().items_center().gap(dp(10.0)).p(dp(12.0)).text_color(palette.dim);
        row.child(div().min_w_0().child(text)).children(action).into_any_element()
    }

    #[expect(clippy::too_many_arguments, reason = "the row, the comparison, and the line it shows")]
    fn line(
        &self,
        at: usize,
        section: usize,
        body: &Body,
        line: Line,
        is_current: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let digits = (body.before.len().max(body.after.len()) + 1).ilog10() + 1;
        #[expect(clippy::cast_precision_loss, reason = "at most ten digits")]
        let gutter = self.letter(window) * (digits.max(3) as f32 + 1.0);
        let row = div().id(("line", at)).flex().w_full().min_h(dp(LINE)).font(self.font.clone()).text_size(dp(TEXT));
        let row = row.line_height(dp(LINE)).when(is_current, |row| row.border_l_2().border_color(palette.text));
        let path = self.takes_notes(section).then_some(self.sheet.sections()[section].file.path.as_path());
        let hover = path.and_then(|path| line.after().map(|after| (path.to_owned(), after + 1)));
        let row = if let Some((hover_path, hover_line)) = hover {
            row.hover_listener_mode(gpui::HoverListenerMode::InputModalityIndependent).on_hover(cx.listener(
                move |review, is_hovered, _, cx| {
                    if *is_hovered {
                        review.set_hover_line(Some((hover_path.clone(), hover_line)), cx);
                    } else if review.hover_line.as_ref() == Some(&(hover_path.clone(), hover_line)) {
                        review.set_hover_line(None, cx);
                    }
                },
            ))
        } else {
            row
        };
        let half = |line: Option<u32>, is_after: bool, is_change: bool| {
            self.half(body, Half { line, is_after, is_change }, gutter, path.filter(|_| is_after), cx)
        };
        match line {
            Line::Inline(Row::Folded { after, lines, .. }) | Line::Sides(Pair::Folded { after, lines, .. }) => {
                let text = t!("\u{22ef}  {lines} unchanged lines", lines = lines);
                div()
                    .id(SharedString::from(format!("fold-{section}-{after}")))
                    .h(dp(LINE + 5.0))
                    .w_full()
                    .flex()
                    .items_center()
                    .pl(gutter + theme::pixels(12.0, cx))
                    .bg(palette.panel)
                    .text_size(theme::SMALL)
                    .text_color(palette.faint)
                    .cursor_pointer()
                    .hover(|style| style.text_color(palette.text))
                    .on_click(cx.listener(move |review, _, _, cx| {
                        review.splice(|sheet| sheet.unfold(section, after));
                        review.reconcile_draft(cx);
                        cx.notify();
                    }))
                    .child(text)
                    .into_any_element()
            }
            Line::Inline(Row::Same { after, .. }) => row.child(half(Some(after), true, false)).into_any_element(),
            Line::Inline(Row::Added(line)) => row.child(half(Some(line), true, true)).into_any_element(),
            Line::Inline(Row::Removed(line)) => row.child(half(Some(line), false, true)).into_any_element(),
            Line::Sides(pair) => {
                let (before, after, is_change) = match pair {
                    Pair::Same { before, after } => (Some(before), Some(after), false),
                    Pair::Changed { before, after } => (before, after, true),
                    Pair::Folded { .. } => (None, None, false),
                };
                let left = half(before, false, is_change).border_r_1().border_color(palette.line);
                row.child(left).child(half(after, true, is_change)).into_any_element()
            }
        }
    }

    /// One side of a line, or the whole line when both versions are in one column.
    fn half(
        &self,
        body: &Body,
        Half { line, is_after, is_change }: Half,
        gutter: Pixels,
        // The file, when notes can be made about this side.
        path: Option<&Path>,
        cx: &Context<Self>,
    ) -> Div {
        let palette = Palette::get(cx);
        let half = div().relative().flex().flex_1().min_w_0().min_h(dp(LINE)).overflow_hidden();
        let Some(line) = line else { return half.bg(palette.panel) };
        let (text, inks) = if is_after { (&body.after, &body.after_inks) } else { (&body.before, &body.before_inks) };
        let (ground, word, sign, color) = match (is_change, is_after) {
            (false, _) => (None, palette.hover, " ", palette.faint),
            (true, true) => (Some(palette.added_ground), palette.added_word, "+", palette.added),
            (true, false) => (Some(palette.removed_ground), palette.removed_word, "\u{2212}", palette.removed),
        };
        let marks = if is_change { body.marked(line, is_after) } else { &[] };
        let drawn = draw(text.line(line), text.start(line), inks, marks, word);
        let content = StyledText::new(drawn.text).with_highlights(drawn.styles);
        let content = div().text_color(palette.text).child(content);
        let content = if self.style.wraps {
            content.w_full()
        } else {
            content.flex_none().whitespace_nowrap().ml(-self.sideways.left())
        };
        let number = div().w(gutter).flex_none().pr(dp(6.0)).text_right().text_color(palette.faint);
        let number = number.child((line + 1).to_string());
        let number = match path {
            Some(path) => self.pickable(number, path, line + 1, cx),
            None => number.into_any_element(),
        };
        let is_marked = path.is_some_and(|path| self.notes.read(cx).marks(path, line + 1));
        let overlay = is_marked.then(|| {
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .bg(palette.chosen.opacity(0.55))
                .border_l_2()
                .border_color(palette.chosen_bar)
        });
        half.when_some(ground, |half, ground| half.bg(ground))
            .children(overlay)
            .child(number)
            .child(div().w(dp(16.0)).flex_none().text_color(color).child(sign))
            .child(div().flex_1().min_w_0().overflow_hidden().child(content))
    }

    /// The number of a line, where a note begins with a click or a drag.
    fn pickable(&self, number: Div, path: &Path, line: u32, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let is_marked = self.notes.read(cx).marks(path, line);
        let show_plus = self.hover_line.as_ref().is_some_and(|(own, at)| own == path && *at == line);
        let path = path.to_owned();
        let plus = div()
            .absolute()
            .left(dp(0.0))
            .top(px(3.0))
            .size(dp(12.0))
            .rounded(dp(3.0))
            .flex()
            .items_center()
            .justify_center()
            .bg(palette.text)
            .text_color(palette.ground)
            .text_size(theme::SMALL)
            .child("+");
        number
            .relative()
            .group("line")
            .cursor_pointer()
            .when(is_marked, |number| number.text_color(palette.text))
            .hover(|style| style.text_color(palette.text))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |review, event: &MouseDownEvent, window, cx| {
                    review.pick_line(&path, line, event, window, cx);
                }),
            )
            .when(show_plus, |number| number.child(plus))
            .into_any_element()
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let files = self.sheet.sections().len();
        let sum = |count: fn(LineCount) -> u32| {
            let lines = self.sheet.sections().iter().filter_map(|section| section.file.lines);
            lines.map(count).fold(0, u32::saturating_add)
        };
        let lines = LineCount { added: sum(|lines| lines.added), removed: sum(|lines| lines.removed) };
        let toggle = |id, label, is_on| toggle(id, label, is_on, palette);
        let shows_classes = self.shows_classes();
        let ReviewStyle { is_split, wraps, shows_whitespace, .. } = self.style;
        let is_part = self.only.is_some();
        let is_folded = self.sheet.sections().iter().all(|section| section.is_folded);
        let switch = |shows: bool| cx.listener(move |review, _, _, cx| review.ask_classes(shows, cx));
        let bar = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_x(dp(6.0))
            .min_h(dp(30.0))
            .px(dp(12.0))
            .text_size(theme::SMALL)
            .border_b_1()
            .border_color(palette.line)
            .when(!is_part, |bar| {
                bar.child(toggle("lines", t!("Lines"), !shows_classes).on_click(switch(false)))
                    .child(toggle("classes", t!("Classes"), shows_classes).on_click(switch(true)))
            });
        if let Some((view, _)) = self.classes.as_ref().filter(|_| shows_classes) {
            return bar.child(view.update(cx, |view, cx| view.controls(cx)));
        }
        bar.child(div().flex_none().child(tn!(files, "{count} file", "{count} files")))
            .children(counts(Some(lines), &palette))
            .child(div().flex_1())
            .child(
                tool("previous", UP, t!("Previous change"), palette)
                    .on_click(cx.listener(|review, _, _, cx| review.step(false, cx))),
            )
            .child(
                tool("next", DOWN, t!("Next change"), palette)
                    .on_click(cx.listener(|review, _, _, cx| review.step(true, cx))),
            )
            .child(toggle("fold", if is_folded { t!("Unfold all") } else { t!("Fold all") }, false).on_click(
                cx.listener(move |review, _, _, cx| {
                    review.keep_place(|sheet| sheet.fold_all(!is_folded));
                    review.reconcile_draft(cx);
                    cx.notify();
                }),
            ))
            .when(!is_part, |bar| {
                bar.child(toggle("split", t!("Side by side"), is_split).on_click(cx.listener(|review, _, _, cx| {
                    review.style(|style| style.is_split = !style.is_split, cx);
                })))
            })
            .child(toggle("wrap", t!("Wrap"), wraps).on_click(cx.listener(|review, _, _, cx| {
                review.style(|style| style.wraps = !style.wraps, cx);
            })))
            .child(toggle("whitespace", t!("Whitespace"), shows_whitespace).on_click(cx.listener(
                |review, _, _, cx| {
                    review.style(|style| style.shows_whitespace = !style.shows_whitespace, cx);
                },
            )))
    }

    fn strip(text: String, palette: Palette) -> Div {
        let strip = div().flex_none().px(dp(12.0)).py(dp(5.0)).text_size(theme::BODY).text_color(palette.dim);
        strip.border_b_1().border_color(palette.line).child(text)
    }
}

impl Render for Review {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.refocus_home) {
            window.focus(&self.focus, cx);
        }
        self.keep_draft_in_place(window, cx);
        let palette = Palette::get(cx);
        if self.is_dark != palette.is_dark {
            self.is_dark = palette.is_dark;
            self.reload(cx);
        }
        let centered = |text: String| {
            div().flex_1().flex().items_center().justify_center().text_color(palette.dim).child(text).into_any_element()
        };
        let classes = self.shows_classes().then(|| self.class_view(cx));
        let classes_shown = classes.is_some();
        let unlisted_error = self
            .error
            .as_ref()
            .or_else(|| (self.scope == Scope::Uncommitted).then_some(self.follow_error.as_ref()).flatten());
        let content = match (unlisted_error, self.is_listed) {
            _ if classes.is_some() => div().flex_1().min_h_0().children(classes).into_any_element(),
            (Some(why), false) => centered(t!("The changes could not be read: {why}", why = why)),
            (None, false) => centered(t!("Looking for changes\u{2026}").to_owned()),
            (_, true) if self.sheet.is_empty() && self.conflicts == 0 && self.only_error.is_some() => {
                let why = self.only_error.as_deref().unwrap_or_default();
                centered(t!("The changes could not be read: {why}", why = why))
            }
            (_, true) if self.sheet.is_empty() && self.conflicts == 0 && self.only_pending => {
                centered(t!("Looking for changes\u{2026}").to_owned())
            }
            (_, true) if self.sheet.is_empty() && self.conflicts == 0 => centered(t!("Nothing changed").to_owned()),
            _ => {
                let review = cx.entity();
                let list_review = review.clone();
                let items = list(self.list.clone(), move |at, window, cx| {
                    list_review.update(cx, |review, cx| review.item(at, window, cx))
                });
                let top = self.list.logical_scroll_top();
                // The heading of the file on top stays while its lines go by.
                let at = self
                    .sheet
                    .item(top.item_ix)
                    .filter(|item| !matches!(item, Item::Heading(_)) || top.offset_in_item > px(0.0));
                let pinned = at.map(|item| {
                    div().absolute().top_0().left_0().w_full().child(self.heading(item.section(), "pinned", cx))
                });
                self.measure_sideways(window, cx);
                // The scrollbar lies over the end of the list.
                let items = items.size_full().when(!self.style.wraps, |items| items.pb(dp(16.0)));
                let watch = {
                    let view = review.downgrade();
                    canvas(
                        |_, _, _| (),
                        move |_, (), window, _cx| {
                            let moves = view.clone();
                            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                                if phase != DispatchPhase::Bubble {
                                    return;
                                }
                                let Some(view) = moves.upgrade() else { return };
                                if !view.read(cx).has_drag() {
                                    return;
                                }
                                view.update(cx, |review, cx| review.mouse_moved(event, window, cx));
                            });
                            let ups = view;
                            window.on_mouse_event(move |event: &gpui::MouseUpEvent, phase, window, cx| {
                                if phase != DispatchPhase::Bubble {
                                    return;
                                }
                                let Some(view) = ups.upgrade() else { return };
                                view.update(cx, |review, cx| review.picked(event, window, cx));
                            });
                        },
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                };
                let content =
                    div().relative().flex_1().min_h_0().child(watch).child(self.sideways.place()).child(items);
                content
                    .children(pinned)
                    .child(Scrollbar::horizontal(&self.sideways).mode(ScrollbarMode::Always))
                    .on_scroll(cx.listener(|review, event, _, cx| review.scroll_sideways(event, cx)))
                    .into_any_element()
            }
        };
        let shelf = if classes_shown { None } else { self.notes.update(cx, |notes, cx| notes.shelf(cx)) };
        let stale = self.error.as_ref().or(self.follow_error.as_ref()).filter(|_| self.is_listed);
        let stale = stale.map(|why| Self::strip(t!("This may be out of date: {why}", why = why), palette));
        let stale_pinned = self.pinned_error.as_ref().filter(|_| self.is_listed);
        let stale_pinned =
            stale_pinned.map(|why| Self::strip(t!("This may be out of date: {why}", why = why), palette));
        let only_error = self.only_error.as_ref().filter(|_| self.is_listed);
        let only_error = only_error.map(|why| Self::strip(t!("This may be out of date: {why}", why = why), palette));
        let open_error = self.open_error.as_ref().map(|why| Self::strip(why.clone(), palette));
        let conflicts = (self.conflicts > 0).then(|| {
            let text = tn!(
                self.conflicts,
                "{count} file with conflicts is not shown here. Resolve it first.",
                "{count} files with conflicts are not shown here. Resolve them first."
            );
            Self::strip(text, palette)
        });
        let left_out = self.hidden_count();
        let left_out = (left_out > 0)
            .then(|| Self::strip(t!("{count} more files changed and are not shown.", count = left_out), palette));
        div()
            .key_context(CONTEXT)
            .track_focus(&self.focus)
            .on_action(cx.listener(|review, _: &NextChange, _, cx| review.step(true, cx)))
            .on_action(cx.listener(|review, _: &PreviousChange, _, cx| review.step(false, cx)))
            .on_action(
                cx.listener(|review, _: &ToggleWrap, _, cx| review.style(|style| style.wraps = !style.wraps, cx)),
            )
            .on_action(cx.listener(|review, _: &AddNote, window, cx| review.add_note(window, cx)))
            .capture_action(cx.listener(|review, _: &Escape, _, cx| {
                if review.has_drag() {
                    cx.stop_propagation();
                    review.cancel_drag(cx);
                }
            }))
            .on_key_down(cx.listener(|review, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" && review.has_drag() {
                    cx.stop_propagation();
                    review.cancel_drag(cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(|review, event, window, cx| review.picked(event, window, cx)))
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|review, event, window, cx| review.picked(event, window, cx)),
            )
            .on_action(cx.listener(|review, _: &ToggleSplit, _, cx| {
                review.style(|style| style.is_split = !style.is_split, cx);
            }))
            .on_action(cx.listener(|review, _: &ToggleWhitespace, _, cx| {
                review.style(|style| style.shows_whitespace = !style.shows_whitespace, cx);
            }))
            .on_action(cx.listener(|review, _: &ToggleClasses, _, cx| {
                let shows = !review.shows_classes();
                review.ask_classes(shows, cx);
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.ground)
            .child(self.toolbar(cx))
            .children(stale)
            .children(stale_pinned)
            .children(only_error)
            .children(open_error)
            .children(conflicts)
            .children(left_out)
            .children(shelf)
            .child(content)
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::uncommitted_change(Scope::Uncommitted, Area::Changes, false, true)]
    #[case::staged_without_newer(Scope::Uncommitted, Area::Staged, false, true)]
    #[case::staged_with_newer(Scope::Uncommitted, Area::Staged, true, false)]
    #[case::commit(Scope::Commit("a".repeat(40)), Area::Changes, false, false)]
    #[case::incoming(Scope::Incoming("main".to_owned()), Area::Changes, false, false)]
    fn given_comparison_when_asking_if_a_file_takes_notes_then_only_the_working_tree_does(
        #[case] scope: Scope,
        #[case] area: Area,
        #[case] has_newer: bool,
        #[case] expected: bool,
    ) {
        // Given

        // When
        let takes = takes_notes_for(&scope, area, has_newer);

        // Then
        assert_eq!(takes, expected);
    }

    #[test]
    fn given_a_rename_alias_when_resolving_the_first_target_then_both_names_match() {
        // Given
        let mut set = OnlySet::new(BTreeSet::from([PathBuf::from("old.ts")]));
        let file = ChangedFile {
            path: "new.ts".into(),
            original: Some("old.ts".into()),
            area: Area::Changes,
            kind: ChangeKind::Renamed,
            conflict: None,
            submodule: None,
            lines: None,
            stamp: 0,
            on_disk: 0,
        };

        // When
        let grew = set.matches(&file) && set.alias(&file.path, Path::new("old.ts"));

        // Then
        assert!(grew);
        assert_eq!(
            set.targets(Path::new("old.ts")),
            BTreeSet::from([PathBuf::from("old.ts"), PathBuf::from("new.ts")])
        );
        assert!(set.matches(&file));
    }

    #[test]
    fn given_clicked_file_and_its_alias_when_choosing_target_then_the_clicked_file_wins() {
        // Given
        let renamed = (
            ChangedFile {
                path: "a.rs".into(),
                original: Some("z.rs".into()),
                area: Area::Changes,
                kind: ChangeKind::Renamed,
                conflict: None,
                submodule: None,
                lines: None,
                stamp: 0,
                on_disk: 0,
            },
            Comparison::Since("a".repeat(40)),
        );
        let modified = (
            ChangedFile {
                path: "z.rs".into(),
                original: None,
                area: Area::Changes,
                kind: ChangeKind::Modified,
                conflict: None,
                submodule: None,
                lines: None,
                stamp: 0,
                on_disk: 0,
            },
            Comparison::Since("a".repeat(40)),
        );
        let files = vec![renamed, modified];
        let targets = BTreeSet::from([PathBuf::from("a.rs"), PathBuf::from("z.rs")]);

        // When
        let chosen = chosen_target(&files, Path::new("z.rs"), &targets).map(|(file, _)| file.path.clone());

        // Then
        assert_eq!(chosen, Some(PathBuf::from("z.rs")));
    }
}
