//! What all worktrees of the project have changed, laid over each other: file by file, or in one picture of classes.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AsyncApp, Context, Div, Entity, EventEmitter, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window, div,
};
use gpui_component::tooltip::Tooltip;
use kw_app::api::{Failure, Look, Reply, Request};
use kw_core::classes::layout::Size;
use kw_core::classes::{Change, ClassAnswer, ClassQuery, ClassReport, MOST_CLASSES, Place};
use kw_core::git::ChangeKind;
use kw_core::id::{ProjectId, WorkspaceId};
use kw_core::overlay::{
    FileShare, Fit, Share, SharedClass, SharedFile, SharedRelation, lay_classes, lay_files_isolated,
    lay_files_with_caps,
};
use kw_core::path::FileName;
use kw_core::radar::Findings;
use kw_core::source_control::{ChangeSet, Scope, short_ref};

use crate::classes::gaps_of;
use crate::diagram::{By, Card, Clicked, Drawing, Line, Row};
use crate::file_icons::file_icon;
use crate::ground::Ground;
use crate::store::{Connection, Store};
use crate::theme::{self, Palette, dp};
use crate::tool::toggle;
use crate::trees::pause;

/// Files before somebody asks for more.
const MOST_SHOWN: usize = 300;
/// Changed members of a class before somebody asks for the others.
const MOST_ROWS: usize = 20;

/// Somebody wants to see what a worktree did to a file, or to one of its lines. They count from zero.
pub struct OpenChange {
    pub workspace: WorkspaceId,
    pub base: String,
    pub path: PathBuf,
    pub line: Option<u32>,
    pub is_gone: bool,
}

/// What is known about one worktree.
#[derive(Default)]
struct Layer {
    set: Option<Arc<ChangeSet>>,
    /// Why the last look failed. `set` is older then.
    error: Option<String>,
    /// The changes that the classes were read for.
    read_for: Option<Arc<ChangeSet>>,
    classes: Option<ClassReport>,
    classes_error: Option<String>,
}

impl Layer {
    fn wants_classes(&self) -> bool {
        let is_read = |set: &Arc<ChangeSet>| self.read_for.as_ref().is_some_and(|read| Arc::ptr_eq(read, set));
        self.set.as_ref().is_some_and(|set| !is_read(set))
    }

    fn has_changes(&self) -> bool {
        self.set.as_ref().is_some_and(|set| !set.files.is_empty())
    }
}

/// The names of the worktrees.
type Names = Vec<(WorkspaceId, String)>;

pub struct Overlay {
    store: Entity<Store>,
    ground: Ground,
    /// Nobody asks while no tab shows it.
    is_shown: bool,
    is_window_active: bool,
    shows_classes: bool,
    saved_classes: bool,
    project: Option<ProjectId>,
    /// What each is compared with, from where it left this.
    base: Option<String>,
    error: Option<String>,
    /// In the order in which they are read.
    layers: Vec<(WorkspaceId, Layer)>,
    /// The one worktree whose changes are shown, or all of them.
    isolated: Option<WorkspaceId>,
    /// What the last look for conflicts has found, without the worktrees that have changed since. Those of the watch in the
    /// daemon do not say which changes they were made for.
    findings: Option<Findings>,
    /// Was that look for the changes as they are now?
    is_tried: bool,
    /// How often in a row that look could not say all, and how many rounds it still rests because of that.
    blind_looks: u32,
    rests: u32,
    files: Arc<Vec<SharedFile>>,
    /// All files of all worktrees, kept until a change set or findings change.
    shared_files: Option<Arc<Vec<SharedFile>>>,
    /// The files of one isolated worktree, with conflicts against hidden worktrees.
    isolated_files: HashMap<WorkspaceId, Arc<Vec<SharedFile>>>,
    /// Whether any worktrees have changed the same file, even if hidden by isolation.
    has_shared_files: bool,
    /// The worktrees that share a changed file with another one, including hidden ones.
    shared_workspaces: HashSet<WorkspaceId>,
    /// What the files and the picture were put together with, besides the changes.
    arranged_for: Option<Names>,
    most: usize,
    drawing: Drawing,
    left_out: usize,
    /// Classes that show all of their changed members.
    opened: HashSet<String>,
    looking: Option<Task<()>>,
    /// Between two rounds. Only then may the next one begin at once: a question that is left alone still takes its time.
    is_resting: bool,
    is_outdated: bool,
    _store: Subscription,
}

impl EventEmitter<OpenChange> for Overlay {}

type Answer = Result<Reply, Failure>;

/// None when nobody waits for the answer any more.
async fn asked(all: &WeakEntity<Overlay>, request: Request, cx: &mut AsyncApp) -> Option<Answer> {
    let is_wanted = |all: &mut Overlay, cx: &mut Context<Overlay>| {
        let reply = all.is_wanted(cx).then(|| all.store.read(cx).request(request, cx));
        if reply.is_none() {
            all.looking = None;
        }
        reply
    };
    let reply = all.update(cx, is_wanted).ok()??;
    Some(reply.await)
}

/// Rounds between two looks for conflicts when one worktree cannot be read again and again.
const MOST_RESTS: u32 = 64;

impl Overlay {
    pub fn new(store: Entity<Store>, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&store, |all, _, cx| all.follow(cx));
        let shows_classes = store.read(cx).settings.review.shows_classes;
        Self {
            store,
            ground: Ground::default(),
            is_shown: false,
            is_window_active: true,
            shows_classes,
            saved_classes: shows_classes,
            project: None,
            base: None,
            error: None,
            layers: Vec::new(),
            isolated: None,
            findings: None,
            is_tried: false,
            blind_looks: 0,
            rests: 0,
            files: Arc::new(Vec::new()),
            shared_files: None,
            isolated_files: HashMap::new(),
            has_shared_files: false,
            shared_workspaces: HashSet::new(),
            arranged_for: None,
            most: MOST_SHOWN,
            drawing: Drawing::default(),
            left_out: 0,
            opened: HashSet::new(),
            looking: None,
            is_resting: false,
            is_outdated: false,
            _store: subscription,
        }
    }

    pub fn show(&mut self, is_shown: bool, cx: &mut Context<Self>) {
        if self.is_shown != is_shown {
            self.is_shown = is_shown;
            if is_shown {
                self.keep_known(cx);
            }
            self.wake(cx);
        }
    }

    fn keep_known(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<_> = self.store.read(cx).state.workspaces.iter().map(|workspace| workspace.id.clone()).collect();
        let before = self.layers.len();
        self.layers.retain(|(id, _)| ids.contains(id));
        let isolated_gone = self.isolated.as_ref().is_some_and(|only| !ids.contains(only));
        if isolated_gone {
            self.isolated = None;
        }
        // The names of the worktrees stand in the diagram, too.
        let is_renamed = self.arranged_for.is_some() && self.arranged_for.as_ref() != Some(&self.names(cx));
        if self.layers.len() != before || isolated_gone || is_renamed {
            if self.layers.len() != before {
                self.invalidate_files();
            }
            self.arrange(cx);
        }
    }

    fn invalidate_files(&mut self) {
        self.shared_files = None;
        self.isolated_files.clear();
    }

    pub fn set_active(&mut self, is_window_active: bool, cx: &mut Context<Self>) {
        if self.is_window_active != is_window_active {
            self.is_window_active = is_window_active;
            if is_window_active {
                self.wake(cx);
            }
        }
    }

    fn is_wanted(&self, cx: &Context<Self>) -> bool {
        let store = self.store.read(cx);
        let own = store.selected().map(|workspace| &workspace.project);
        self.is_shown && store.connection == Connection::Live && own.is_some() && own == self.project.as_ref()
    }

    /// The state of the daemon is another one.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let project = store.selected().map(|workspace| workspace.project.clone());
        if project.is_some() && project != self.project {
            self.project = project;
            self.forget();
            // An answer that is on its way is about the other project.
            (self.looking, self.is_resting, self.is_outdated) = (None, false, false);
            self.wake(cx);
            return;
        }
        if self.is_shown {
            let ids: Vec<_> = store.state.workspaces.iter().map(|workspace| &workspace.id).collect();
            let before = self.layers.len();
            self.layers.retain(|(id, _)| ids.contains(&id));
            let removed = self.layers.len() != before;
            if self.isolated.as_ref().is_some_and(|only| !ids.contains(&only)) {
                self.isolated = None;
            }
            if removed {
                self.invalidate_files();
            }
            if removed || self.arranged_for.as_ref() != Some(&self.names(cx)) {
                self.arrange(cx);
            }
            if self.looking.is_none() {
                self.wake(cx);
            }
        }
    }

    fn forget(&mut self) {
        (self.base, self.error, self.findings, self.is_tried) = (None, None, None, false);
        (self.blind_looks, self.rests) = (0, 0);
        self.layers.clear();
        self.isolated = None;
        self.files = Arc::new(Vec::new());
        self.shared_files = None;
        self.isolated_files.clear();
        self.has_shared_files = false;
        self.shared_workspaces.clear();
        self.opened.clear();
        (self.drawing, self.left_out, self.most) = (Drawing::default(), 0, MOST_SHOWN);
    }

    /// Looks now, and then again and again.
    fn wake(&mut self, cx: &mut Context<Self>) {
        if !self.is_wanted(cx) {
            if self.is_resting {
                (self.looking, self.is_resting) = (None, false);
            }
            return;
        }
        if self.looking.is_some() && !self.is_resting {
            self.is_outdated = true;
            return;
        }
        self.is_resting = false;
        self.looking = Some(cx.spawn(async move |all, cx| {
            loop {
                let started = Instant::now();
                if Self::look(&all, cx).await.is_none() {
                    return;
                }
                let rest = all.update(cx, |all, _| {
                    if std::mem::take(&mut all.is_outdated) {
                        return None;
                    }
                    all.is_resting = true;
                    Some(pause(started.elapsed(), all.is_window_active))
                });
                match rest {
                    Ok(Some(rest)) => cx.background_executor().timer(rest).await,
                    Ok(None) => {}
                    Err(_) => return,
                }
                // The window may be gone, and then the next question ends it.
                let _ = all.update(cx, |all, _| all.is_resting = false);
            }
        }));
    }

    /// Looks at all worktrees once. None when nobody wants to know any more.
    async fn look(all: &WeakEntity<Self>, cx: &mut AsyncApp) -> Option<()> {
        let project = all.read_with(cx, |all, _| all.project.clone()).ok()?;
        let Some(project) = project else {
            all.update(cx, |all, _| all.looking = None).ok()?;
            return None;
        };
        let base = match asked(all, Request::DefaultBranch { project: project.clone() }, cx).await? {
            Ok(Reply::DefaultBranch(base)) => Ok(base),
            Ok(_) => Err(t!("the daemon gave an unexpected answer").to_owned()),
            Err(failure) => Err(failure.message),
        };
        let is_known = base.is_ok();
        let ids = all.update(cx, |all, cx| all.begin(base, cx)).ok()?;
        if !is_known {
            return Some(());
        }
        let base = all.read_with(cx, |all, _| all.base.clone()).ok()?;
        for id in &ids {
            let look = Look::Since { base: base.clone() };
            let reply = asked(all, Request::Look { workspace: id.clone(), look }, cx).await?;
            all.update(cx, |all, cx| all.receive(id, reply, cx)).ok()?;
        }
        for id in &ids {
            let wants = |all: &Self| {
                let layer = all.layers.iter().find(|(own, _)| own == id).map(|(_, layer)| layer);
                layer.filter(|layer| all.shows_classes && layer.wants_classes()).and_then(|layer| layer.set.clone())
            };
            let Some(set) = all.read_with(cx, |all, _| wants(all)).ok()? else { continue };
            let query = ClassQuery::Changes(Scope::Since(base.clone()));
            let reply = asked(all, Request::Look { workspace: id.clone(), look: Look::Classes { query } }, cx).await?;
            all.update(cx, |all, cx| all.receive_classes(id, set, reply, cx)).ok()?;
        }
        if all.update(cx, |all, _| all.wants_findings()).ok()? {
            let reply = asked(all, Request::FindConflicts { project }, cx).await?;
            all.update(cx, |all, cx| {
                // Without an answer it stays unknown, and is said to be.
                if let Ok(Reply::Conflicts(findings)) = reply {
                    all.receive_findings(findings, cx);
                }
            })
            .ok()?;
        }
        Some(())
    }

    fn wants_findings(&mut self) -> bool {
        if self.is_tried && self.blind_looks > 0 {
            self.rests = self.rests.saturating_sub(1);
            self.is_tried = self.rests > 0;
        }
        !self.is_tried && self.has_shared_files
    }

    fn receive_findings(&mut self, findings: Findings, cx: &mut Context<Self>) {
        // What could not be read once may be there the next time. It is looked for less and less often. A worktree that is
        // hidden now can be shown again.
        let has_files = |layer: &Layer| layer.set.as_ref().is_some_and(|set| !set.files.is_empty());
        let mut changed = self.layers.iter().filter(|(_, layer)| has_files(layer));
        let is_blind = changed.any(|(id, _)| findings.blind_to(id).is_some());
        self.blind_looks = if is_blind { self.blind_looks + 1 } else { 0 };
        self.rests = 2_u32.saturating_pow(self.blind_looks).min(MOST_RESTS);
        (self.findings, self.is_tried) = (Some(findings), true);
        self.invalidate_files();
        self.arrange(cx);
    }

    /// The worktrees to look at, in their order.
    fn begin(&mut self, base: Result<String, String>, cx: &mut Context<Self>) -> Vec<WorkspaceId> {
        match base {
            Ok(base) if self.base.as_ref() != Some(&base) => {
                let isolated = self.isolated.take();
                self.forget();
                (self.base, self.isolated) = (Some(base), isolated);
            }
            Ok(_) => self.error = None,
            Err(why) => self.error = Some(why),
        }
        let state = &self.store.read(cx).state;
        let own = state.workspaces.iter().filter(|workspace| Some(&workspace.project) == self.project.as_ref());
        let ids: Vec<_> = own.map(|workspace| workspace.id.clone()).collect();
        let before = self.layers.len();
        self.layers.retain(|(id, _)| ids.contains(id));
        let removed = self.layers.len() != before;
        let isolated_gone = self.isolated.as_ref().is_some_and(|only| !ids.contains(only));
        if isolated_gone {
            self.isolated = None;
        }
        for id in &ids {
            if !self.layers.iter().any(|(own, _)| own == id) {
                self.layers.push((id.clone(), Layer::default()));
            }
        }
        self.layers.sort_by_key(|(own, _)| ids.iter().position(|id| id == own));
        if removed {
            self.invalidate_files();
        }
        if removed || isolated_gone {
            self.arrange(cx);
        } else {
            cx.notify();
        }
        ids
    }

    pub fn files(&self) -> &[SharedFile] {
        &self.files
    }

    pub fn shows_classes(&self) -> bool {
        self.shows_classes
    }

    pub fn cards(&self) -> &[Card] {
        &self.drawing.cards
    }

    fn layer(&mut self, id: &WorkspaceId) -> Option<&mut Layer> {
        self.layers.iter_mut().find(|(own, _)| own == id).map(|(_, layer)| layer)
    }

    fn receive(&mut self, id: &WorkspaceId, reply: Answer, cx: &mut Context<Self>) {
        let Some(layer) = self.layer(id) else { return };
        let (set, error) = match reply {
            Ok(Reply::ChangeSet(set)) => (Some(set), None),
            Ok(_) => (None, Some(t!("the daemon gave an unexpected answer").to_owned())),
            Err(failure) => (None, Some(failure.message)),
        };
        let is_new = set.as_deref().is_some_and(|set| layer.set.as_deref() != Some(set));
        if !is_new && layer.error == error {
            return;
        }
        layer.error = error;
        if let Some(set) = set.filter(|_| is_new) {
            if set.files.is_empty() {
                (layer.classes, layer.classes_error) = (None, None);
            }
            layer.set = Some(Arc::new(*set));
            // One without changes has no classes to read.
            if !layer.has_changes() {
                layer.read_for.clone_from(&layer.set);
            }
            self.invalidate_files();
            (self.is_tried, self.blind_looks) = (false, 0);
            if let Some(findings) = &mut self.findings {
                findings.forget(id);
            }
        }
        let is_empty = self
            .layers
            .iter()
            .any(|(own, layer)| own == id && layer.set.as_ref().is_some_and(|set| set.files.is_empty()));
        if self.isolated.as_ref() == Some(id) && is_empty {
            self.isolated = None;
        }
        self.arrange(cx);
    }

    fn receive_classes(&mut self, id: &WorkspaceId, set: Arc<ChangeSet>, reply: Answer, cx: &mut Context<Self>) {
        let Some(layer) = self.layer(id) else { return };
        match reply {
            Ok(Reply::Classes(ClassAnswer::Report(report))) => {
                (layer.classes, layer.classes_error, layer.read_for) = (Some(*report), None, Some(set));
            }
            Ok(_) => layer.classes_error = Some(t!("the daemon gave an unexpected answer").to_owned()),
            // It is asked again in the next round.
            Err(failure) => layer.classes_error = Some(failure.message),
        }
        self.arrange(cx);
    }

    fn name(&self, id: &WorkspaceId, cx: &App) -> String {
        let workspaces = &self.store.read(cx).state.workspaces;
        workspaces.iter().find(|w| w.id == *id).map_or_else(|| id.to_string(), |w| w.name.clone())
    }

    fn names(&self, cx: &App) -> Names {
        self.layers.iter().map(|(id, _)| (id.clone(), self.name(id, cx))).collect()
    }

    /// Puts together what is known of the worktrees that are not taken out.
    fn arrange(&mut self, cx: &mut Context<Self>) {
        let findings = self.findings.as_ref();
        let capped_ids: HashSet<WorkspaceId> = self
            .layers
            .iter()
            .filter_map(|(id, layer)| layer.set.as_ref().filter(|set| set.left_out > 0).map(|_| id.clone()))
            .collect();
        if self.shared_files.is_none() {
            let built = {
                let every = || self.layers.iter().filter_map(|(id, layer)| Some((id, &layer.set.as_ref()?.files[..])));
                lay_files_with_caps(every(), findings, &capped_ids)
            };
            let capped = !capped_ids.is_empty();
            let changed_layers = self.layers.iter().filter(|(_, layer)| layer.has_changes()).count();
            self.has_shared_files = built.iter().any(SharedFile::is_shared) || capped && changed_layers > 1;
            let mut shared_workspaces: HashSet<WorkspaceId> = built
                .iter()
                .filter(|file| file.is_shared())
                .flat_map(|file| file.by.iter().map(|share| share.workspace.clone()))
                .collect();
            if capped && changed_layers > 1 {
                shared_workspaces
                    .extend(self.layers.iter().filter(|(_, layer)| layer.has_changes()).map(|(id, _)| id.clone()));
            }
            self.shared_workspaces = shared_workspaces;
            self.shared_files = Some(Arc::new(built));
        }
        let files = if let Some(only) = self.isolated.clone() {
            if let Some(rows) = self.isolated_files.get(&only) {
                Arc::clone(rows)
            } else {
                let rows = {
                    let every =
                        || self.layers.iter().filter_map(|(id, layer)| Some((id, &layer.set.as_ref()?.files[..])));
                    lay_files_isolated(every(), findings, &only, &capped_ids)
                };
                let rows = Arc::new(rows);
                self.isolated_files.insert(only, Arc::clone(&rows));
                rows
            }
        } else if let Some(all) = &self.shared_files {
            Arc::clone(all)
        } else {
            Arc::new(Vec::new())
        };
        let seen = || self.layers.iter().filter(|(id, _)| self.is_shown(id));
        let mut all = lay_classes(seen().filter_map(|(id, layer)| Some((id, &layer.classes.as_ref()?.changes))));
        let left_out = all.limit(MOST_CLASSES);
        let cards = all.classes.iter().map(|class| self.card(class, cx)).collect();
        let line = |it: &SharedRelation| Line {
            from: it.relation.from.clone(),
            to: it.relation.to.clone(),
            kind: it.relation.kind,
            change: it.change,
            amount: it.relation.amount,
        };
        let drawing = Drawing::new(cards, &all.relations.iter().map(line).collect::<Vec<_>>());
        (self.files, self.drawing, self.left_out) = (files, drawing, left_out);
        self.arranged_for = Some(self.names(cx));
        cx.notify();
    }

    fn card(&self, class: &SharedClass, cx: &Context<Self>) -> Card {
        let by = |share: &Share| By {
            workspace: share.workspace.clone(),
            name: self.name(&share.workspace, cx),
            change: share.change,
            place: share.place.clone(),
        };
        let most = if self.opened.contains(&class.id) { usize::MAX } else { MOST_ROWS };
        let rows = class.members.iter().take(most).map(|row| Row {
            text: row.member.signature(),
            change: row.change,
            place: row.by.first().and_then(|share| share.place.clone()),
            by: row.by.iter().map(by).collect(),
        });
        let rows: Vec<_> = rows.collect();
        let from = class.moved_from.as_ref().map(|from| format!("{} \u{2190} {from}", class.space));
        let space = from.unwrap_or_else(|| class.space.clone());
        let about = [class.kind.label().unwrap_or_default(), &space].into_iter().filter(|it| !it.is_empty());
        Card {
            id: class.id.clone(),
            name: class.name.clone(),
            about: about.collect::<Vec<_>>().join(" \u{b7} "),
            change: class.change,
            place: class.by.first().and_then(|share| share.place.clone()),
            by: class.by.iter().map(by).collect(),
            more: class.members.len() - rows.len(),
            rows,
            size: Size::default(),
        }
        .sized()
    }

    fn is_shown(&self, id: &WorkspaceId) -> bool {
        self.isolated.as_ref().is_none_or(|only| only == id)
    }

    pub fn set_shows_classes(&mut self, shows_classes: bool, cx: &mut Context<Self>) {
        if self.shows_classes == shows_classes {
            return;
        }
        self.shows_classes = shows_classes;
        self.wake(cx);
        cx.notify();
    }

    /// Applies a saved preference change without discarding a local choice made while it was unreadable.
    pub fn sync_shows_classes(&mut self, shows_classes: bool, cx: &mut Context<Self>) {
        if self.saved_classes == shows_classes {
            return;
        }
        self.saved_classes = shows_classes;
        self.set_shows_classes(shows_classes, cx);
    }

    fn switch_classes(&mut self, shows_classes: bool, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        if !store.may_change_settings() {
            if self.shows_classes != shows_classes {
                self.set_shows_classes(shows_classes, cx);
                self.store.update(cx, |store, cx| store.change_settings(|_| {}, cx));
            }
            return;
        }
        let saved = store.settings.review.shows_classes;
        if self.shows_classes == shows_classes && saved == shows_classes {
            return;
        }
        if saved == shows_classes {
            self.set_shows_classes(shows_classes, cx);
            return;
        }
        self.store.update(cx, |store, cx| {
            store.change_settings(|settings| settings.review.shows_classes = shows_classes, cx);
        });
    }

    fn isolate(&mut self, id: &WorkspaceId, cx: &mut Context<Self>) {
        self.isolated = if self.isolated.as_ref() == Some(id) { None } else { Some(id.clone()) };
        self.arrange(cx);
    }

    fn go(&self, workspace: &WorkspaceId, path: PathBuf, line: Option<u32>, is_gone: bool, cx: &mut Context<Self>) {
        let exists = self.store.read(cx).state.workspaces.iter().any(|own| own.id == *workspace);
        if exists && let Some(base) = self.base.clone() {
            cx.emit(OpenChange { workspace: workspace.clone(), base, path, line, is_gone });
        }
    }

    /// Everything that is not in the lists below, so that nobody takes them for all of it.
    pub fn gaps(&self, cx: &App) -> Vec<String> {
        let mut notes: Vec<_> = self.error.iter().map(|why| t!("This may be out of date: {why}", why = why)).collect();
        for (id, layer) in &self.layers {
            let name = self.name(id, cx);
            match (&layer.error, &layer.set) {
                (Some(why), None) => notes.push(t!("{name} could not be looked at: {why}", name = name, why = why)),
                (Some(why), Some(_)) => notes.push(t!("{name} may be out of date: {why}", name = name, why = why)),
                (None, _) => {}
            }
            let blind = self.findings.as_ref().and_then(|findings| findings.blind_to(id));
            if let Some(why) = blind.filter(|_| layer.error.is_none() && self.shared_workspaces.contains(id)) {
                notes.push(t!("Nobody knows whether {name} conflicts: {why}", name = name, why = why));
            }
            if let Some(why) = layer.classes_error.as_ref().filter(|_| self.shows_classes) {
                notes.push(t!("The classes of {name} could not be read: {why}", name = name, why = why));
            }
        }
        let seen = || self.layers.iter().filter(|(id, _)| self.is_shown(id)).map(|(_, layer)| layer);
        if self.shows_classes {
            let reports: Vec<_> = seen().filter_map(|layer| layer.classes.as_ref()).collect();
            let hidden = reports.iter().map(|report| report.hidden as usize).sum::<usize>() + self.left_out;
            notes.extend(gaps_of(&reports, hidden));
        } else {
            let left_out: u32 = seen().filter_map(|layer| layer.set.as_ref()).map(|set| set.left_out).sum();
            notes.extend((left_out > 0).then(|| t!("{count} more files are not in this list.", count = left_out)));
        }
        notes
    }

    /// Whether this worktree has a chip, including an isolated one whose changes failed to load.
    pub fn has_chip(&self, workspace: &WorkspaceId) -> bool {
        self.layers
            .iter()
            .any(|(id, layer)| id == workspace && (layer.has_changes() || self.isolated.as_ref() == Some(id)))
    }

    /// The worktrees that have changed something. A click shows only one, and another click shows all again.
    fn chips(&self, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let chip = |(id, layer): &(WorkspaceId, Layer)| {
            let count = layer.set.as_ref().map_or(0, |set| set.files.len() + set.left_out as usize);
            let is_hidden = !self.is_shown(id);
            let is_only = self.isolated.as_ref() == Some(id);
            let (own, name) = (id.clone(), self.name(id, cx));
            let about = if is_only {
                t!("Showing only its changes. Click to show all.")
            } else if is_hidden {
                t!("Not shown. Click to show only its changes.")
            } else {
                t!("Click to show only its changes.")
            };
            let about = format!("{name}: {}. {about}", tn!(count, "{count} file", "{count} files"));
            div()
                .id(SharedString::from(format!("layer-{id}")))
                .flex()
                .max_w(dp(220.0))
                .gap(dp(5.0))
                .px(dp(8.0))
                .py(dp(2.0))
                .rounded(theme::ROUND)
                .border_1()
                .border_color(palette.line)
                .cursor_pointer()
                .text_color(if is_hidden { palette.faint } else { palette.text })
                .when(!is_hidden, |chip| chip.bg(palette.selected))
                .hover(|style| style.bg(palette.hover))
                .tooltip(move |window, cx| Tooltip::new(about.clone()).build(window, cx))
                .on_click(cx.listener(move |all, _, _, cx| all.isolate(&own, cx)))
                .child(div().min_w_0().truncate().when(is_hidden, Styled::line_through).child(name))
                .child(div().flex_none().text_color(palette.faint).child(count.to_string()))
        };
        let chips = self
            .layers
            .iter()
            .filter(|(id, layer)| layer.has_changes() || self.isolated.as_ref() == Some(id))
            .map(chip);
        div().flex().flex_wrap().gap(dp(6.0)).text_size(theme::SMALL).children(chips)
    }

    fn fit(&self, fit: &Fit, cx: &Context<Self>) -> Option<Div> {
        let palette = Palette::get(cx);
        let (text, color) = match fit {
            Fit::Alone => return None,
            Fit::Fits => (t!("No conflict").to_owned(), palette.faint),
            Fit::Unknown => (t!("Not known whether they conflict").to_owned(), palette.dim),
            Fit::Conflicts(pairs) => {
                let pair = |(one, other): &(_, _)| {
                    t!("{name} conflicts with {other}", name = self.name(one, cx), other = self.name(other, cx))
                };
                (pairs.iter().map(pair).collect::<Vec<_>>().join(", "), palette.danger)
            }
        };
        Some(div().min_w_0().truncate().text_size(theme::SMALL).text_color(color).child(text))
    }

    fn share(&self, id: String, file: &SharedFile, share: &FileShare, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let (sign, color) = match share.kind {
            ChangeKind::Added | ChangeKind::Untracked => ("+", palette.added),
            ChangeKind::Deleted => ("\u{2212}", palette.removed),
            _ => ("~", palette.text),
        };
        let lines = share.lines.map(|lines| {
            let line = div().flex().flex_none().gap(dp(5.0)).text_size(theme::SMALL);
            let added = div().text_color(palette.added).child(format!("+{}", lines.added));
            line.child(added).child(div().text_color(palette.removed).child(format!("\u{2212}{}", lines.removed)))
        });
        let other = (share.path != file.path).then(|| t!("as {name}", name = FileName(share.path.clone()).shown()));
        let own = share.clone();
        div()
            .id(SharedString::from(id))
            .flex()
            .items_center()
            .gap(dp(6.0))
            .pl(dp(20.0))
            .rounded(theme::ROUND)
            .cursor_pointer()
            .hover(|style| style.bg(palette.hover))
            .on_click(cx.listener(move |all, _, _, cx| {
                all.go(&own.workspace, own.path.clone(), None, own.kind == ChangeKind::Deleted, cx);
            }))
            .child(div().flex_none().w(dp(10.0)).text_color(color).child(sign))
            .child(div().min_w_0().truncate().child(self.name(&share.workspace, cx)))
            .children(lines)
            .children(other.map(|other| div().min_w_0().truncate().text_color(palette.faint).child(other)))
            .into_any_element()
    }

    fn file(&self, at: usize, file: &SharedFile, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let name = FileName(file.path.clone()).shown();
        let head = div()
            .flex()
            .items_center()
            .gap(dp(6.0))
            .child(file_icon(&file.path, palette.dim))
            .child(div().min_w_0().truncate().text_ellipsis_middle().child(name))
            .children(self.fit(&file.fit, cx));
        let shares = file.by.iter().enumerate();
        let shares = shares.map(|(nth, share)| self.share(format!("share-{at}-{nth}"), file, share, cx));
        div().flex().flex_col().pb(dp(6.0)).child(head).children(shares)
    }

    fn list(&self, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let rows = self.files.iter().take(self.most).enumerate().map(|(at, file)| self.file(at, file, cx));
        let rest = self.files.len().saturating_sub(self.most);
        let more = (rest > 0).then(|| {
            div()
                .id("more-files")
                .text_color(palette.dim)
                .cursor_pointer()
                .hover(|style| style.text_color(palette.text).underline())
                .on_click(cx.listener(|all, _, _, cx| {
                    all.most += MOST_SHOWN;
                    cx.notify();
                }))
                .child(t!("{count} more files. Show the next ones.", count = rest))
        });
        let sheet = div().flex().flex_col().px(dp(20.0)).pb(dp(20.0)).children(rows).children(more);
        div().id("overlay-files").size_full().overflow_y_scroll().child(sheet).into_any_element()
    }
}

impl Clicked for Overlay {
    const HAS_LINKS: bool = false;

    fn open(&mut self, by: Option<&WorkspaceId>, place: Option<&Place>, change: Change, cx: &mut Context<Self>) {
        if let (Some(by), Some(place)) = (by, place) {
            let line = place.first.saturating_sub(1);
            self.go(by, place.path.clone(), Some(line), change == Change::Removed, cx);
        }
    }

    fn choose(&mut self, _: &str, _: &mut Context<Self>) {}

    fn show_all_members(&mut self, id: &str, cx: &mut Context<Self>) {
        self.opened.insert(id.to_owned());
        self.arrange(cx);
    }
}

impl Render for Overlay {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let base = self.base.as_deref().map(short_ref);
        let title = base
            .map_or_else(|| t!("All changes").to_owned(), |base| t!("All changes since they left {base}", base = base));
        let is_reading = |layer: &Layer| {
            let is_open = layer.set.is_none() && layer.error.is_none();
            is_open || self.shows_classes && layer.wants_classes() && layer.classes_error.is_none()
        };
        let left = self.layers.iter().filter(|(_, layer)| is_reading(layer)).count();
        let left =
            (left > 0).then(|| tn!(left, "Reading {count} worktree\u{2026}", "Reading {count} worktrees\u{2026}"));
        let switch = |id, label, shows, is_on| {
            toggle(id, label, is_on, palette).on_click(cx.listener(move |all, _, _, cx| all.switch_classes(shows, cx)))
        };
        let toolbar = div()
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
            .child(switch("overlay-files-choice", t!("Files"), false, !self.shows_classes))
            .child(switch("overlay-classes-choice", t!("Classes"), true, self.shows_classes))
            .child(
                div()
                    .flex_1()
                    .min_w(dp(160.0))
                    .truncate()
                    .text_size(theme::BODY)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .child(title),
            )
            .children(left.map(|left| div().text_color(palette.faint).child(left)));
        let notes = self.gaps(cx).into_iter();
        let notes = notes.map(|note| div().text_size(theme::SMALL).text_color(palette.dim).child(note));
        let top = div().flex().flex_none().flex_col().gap(dp(8.0)).px(dp(20.0)).pt(dp(12.0)).pb(dp(10.0));
        let top = top.child(self.chips(cx)).children(notes);

        let seen = || self.layers.iter().filter(|(id, _)| self.is_shown(id)).map(|(_, layer)| layer);
        let is_done = self.base.is_some() && !self.layers.iter().any(|(_, layer)| is_reading(layer));
        let is_empty = if self.shows_classes { self.drawing.cards.is_empty() } else { self.files.is_empty() };
        let content = match () {
            () if !is_empty && self.shows_classes => self.drawing.show(&self.ground, |_| false, cx),
            () if !is_empty => self.list(cx),
            () => {
                let text = match base {
                    _ if self.error.is_some() && self.base.is_none() => {
                        t!("The worktrees could not be compared.").to_owned()
                    }
                    _ if !is_done => t!("Looking at the worktrees\u{2026}").to_owned(),
                    _ if self.layers.iter().any(|(_, layer)| layer.has_changes())
                        && !seen().any(Layer::has_changes) =>
                    {
                        t!("All changes are hidden.").to_owned()
                    }
                    Some(base) if self.shows_classes => {
                        t!("No class has changed since the worktrees left {base}.", base = base)
                    }
                    Some(base) => t!("No worktree has changed anything since it left {base}.", base = base),
                    None => String::new(),
                };
                let sheet = div().size_full().flex().items_center().justify_center().text_color(palette.dim);
                sheet.child(text).into_any_element()
            }
        };
        div().size_full().flex().flex_col().child(toolbar).child(top).child(div().flex_1().min_h_0().child(content))
    }
}
