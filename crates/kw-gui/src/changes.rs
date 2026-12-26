//! The panel beside the terminals: what is not committed, and what to do with it.

use std::collections::HashMap;
use std::path::PathBuf;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, Entity, EventEmitter, FocusHandle, Focusable, FontWeight,
    InteractiveElement, IntoElement, ParentElement, Render, SharedString, Stateful, StatefulInteractiveElement, Styled,
    Subscription, UniformListScrollHandle, Window, div, uniform_list,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};
use kw_app::api::{Edit, FileName};
use kw_core::forge::Forge;
use kw_core::git::ChangeKind;
use kw_core::id::WorkspaceId;
use kw_core::pull_request::PullAnswer;
use kw_core::source_control::{Area, ChangedFile, Discard, Exchange, Primary, WorkingTree, primary, short_ref};

use crate::assets::{CHECK, MINUS, OUTSIDE, PLUS, UNDO};
use crate::file_icons::{file_icon, folder_icon};
use crate::outcomes::{Outcomes, describe, open_pull, pull_part, tone_of};
use crate::review::{color_of, counts, letter};
use crate::sheet::Key;
use crate::store::Store;
use crate::theme::{self, Palette, dp};
use crate::tool::tool;
use crate::trees::Trees;

const ROW: f32 = 24.0;

pub enum ChangesSignal {
    /// Show all changes, beginning with this file.
    Review(Option<Key>),
    /// Throw these changes away, once the user has confirmed it.
    Discard(WorkspaceId, Vec<Discard>),
    /// Show the file as it is now, to edit it.
    Open(PathBuf),
    /// Show everything since the branch left its base.
    ReviewBranch,
    /// Ask what a pull request of this worktree says.
    CreatePull(WorkspaceId),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Entry {
    Area(Area),
    /// Position in the files of the tree.
    File(usize),
}

/// Headings of areas that have files, each before its own.
fn entries(tree: &WorkingTree) -> Vec<Entry> {
    let mut entries = Vec::with_capacity(tree.files.len() + 3);
    let mut last = None;
    for (at, file) in tree.files.iter().enumerate() {
        if last != Some(file.area) {
            last = Some(file.area);
            entries.push(Entry::Area(file.area));
        }
        entries.push(Entry::File(at));
    }
    entries
}

fn paths<'a>(files: impl Iterator<Item = &'a ChangedFile>) -> Vec<FileName> {
    // The old name of a renamed file belongs to the same change.
    let old = |file: &'a ChangedFile| file.original.as_ref().filter(|_| file.area == Area::Staged);
    files.flat_map(|file| [Some(&file.path), old(file)]).flatten().map(|path| FileName(path.clone())).collect()
}

fn discards<'a>(files: impl Iterator<Item = &'a ChangedFile>) -> Vec<Discard> {
    files.filter(|file| file.can_discard()).map(Discard::from).collect()
}

/// What happens to files whose changes are thrown away, for the question before it.
pub fn describe_discard(files: &[Discard]) -> (String, String) {
    let is_deleted = |file: &&Discard| matches!(file.kind, ChangeKind::Untracked | ChangeKind::Added);
    let deleted = files.iter().filter(is_deleted).count();
    let name = |file: &Discard| file.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    match files {
        [file] if deleted == 1 => {
            (format!("Delete {}?", name(file)), "No commit has this file. Deleting it cannot be undone.".to_owned())
        }
        [file] if file.kind == ChangeKind::Deleted => {
            (format!("Restore {}?", name(file)), "The last staged version comes back.".to_owned())
        }
        [file] => (
            format!("Discard changes to {}?", name(file)),
            "It goes back to the last staged version. This cannot be undone.".to_owned(),
        ),
        _ if deleted == 0 => (
            format!("Discard changes to {} files?", files.len()),
            "They go back to their last staged version. This cannot be undone.".to_owned(),
        ),
        _ => {
            let part = if deleted == 1 { "One of them is" } else { &format!("{deleted} of them are") };
            (
                format!("Discard changes to {} files?", files.len()),
                format!("{part} in no commit and will be deleted. This cannot be undone."),
            )
        }
    }
}

pub struct ChangesPanel {
    store: Entity<Store>,
    trees: Entity<Trees>,
    outcomes: Entity<Outcomes>,
    message: Entity<TextareaState>,
    /// Whose message is in the field.
    shown: Option<WorkspaceId>,
    /// What is being done in each workspace right now.
    busy: HashMap<WorkspaceId, &'static str>,
    errors: HashMap<WorkspaceId, String>,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ChangesSignal> for ChangesPanel {}

impl Focusable for ChangesPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl ChangesPanel {
    pub fn new(
        store: Entity<Store>,
        trees: Entity<Trees>,
        outcomes: Entity<Outcomes>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let message = cx.new(|cx| TextareaState::new(window, cx).auto_grow(2, 8).placeholder("Commit message"));
        let subscriptions = vec![
            cx.observe_in(&store, window, |panel, _, window, cx| panel.follow(window, cx)),
            cx.observe(&trees, |_, _, cx| cx.notify()),
            cx.observe(&outcomes, |_, _, cx| cx.notify()),
            cx.subscribe_in(&message, window, |panel, _, event, window, cx| match event {
                InputEvent::PressEnter { secondary: true, .. } => panel.act(window, cx),
                InputEvent::Change => panel.keep_message(cx),
                _ => {}
            }),
        ];
        let mut panel = Self {
            store,
            trees,
            outcomes,
            message,
            shown: None,
            busy: HashMap::new(),
            errors: HashMap::new(),
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _subscriptions: subscriptions,
        };
        panel.follow(window, cx);
        panel
    }

    /// Shows the message of the workspace that is selected now.
    fn follow(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let selected = store.selected().map(|workspace| workspace.id.clone());
        if self.shown != selected {
            let message = selected.as_ref().and_then(|id| store.ui.messages.get(id)).cloned().unwrap_or_default();
            self.shown = selected;
            self.message.update(cx, |input, cx| input.set_value(message, window, cx));
        }
        cx.notify();
    }

    fn keep_message(&self, cx: &mut Context<Self>) {
        let Some(workspace) = self.shown.clone() else { return };
        let message = self.message.read(cx).value().to_string();
        self.store.update(cx, |store, cx| {
            if message.is_empty() {
                store.ui.messages.remove(&workspace);
            } else {
                store.ui.messages.insert(workspace, message);
            }
            store.save(cx);
        });
        cx.notify();
    }

    fn tree(&self, cx: &App) -> Option<std::sync::Arc<WorkingTree>> {
        self.trees.read(cx).of(self.shown.as_ref()?)?.tree.clone()
    }

    fn edit(
        &mut self,
        name: &'static str,
        edit: Edit,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        let Some(workspace) = self.shown.clone() else { return };
        // The daemon would refuse a second one.
        if self.busy.contains_key(&workspace) {
            return;
        }
        self.busy.insert(workspace.clone(), name);
        self.errors.remove(&workspace);
        let is_far = matches!(edit, Edit::Commit { .. } | Edit::Exchange { .. } | Edit::MergeBase);
        let panel = cx.weak_entity();
        self.trees.update(cx, |trees, cx| {
            trees.edit(workspace.clone(), edit, cx, move |_, result, cx| {
                let _ = panel.update(cx, |panel, cx| {
                    panel.busy.remove(&workspace);
                    if is_far {
                        panel.outcomes.update(cx, |outcomes, cx| outcomes.renew(&workspace, cx));
                    }
                    match result {
                        Ok(()) => then(panel, cx),
                        Err(why) => drop(panel.errors.insert(workspace, why)),
                    }
                    cx.notify();
                });
            });
        });
        cx.notify();
    }

    /// Throws changes away. The user has confirmed it.
    pub fn discard(&mut self, workspace: &WorkspaceId, files: Vec<Discard>, cx: &mut Context<Self>) {
        // The question was about the one that was shown then.
        if self.shown.as_ref() != Some(workspace) {
            return;
        }
        self.edit("Discarding\u{2026}", Edit::Discard { files }, cx, |_, _| {});
    }

    fn exchange(&mut self, name: &'static str, exchange: Exchange, cx: &mut Context<Self>) {
        self.edit(name, Edit::Exchange { exchange }, cx, |_, _| {});
    }

    fn primary(&self, cx: &App) -> Primary {
        let has_message = !self.message.read(cx).value().trim().is_empty();
        self.tree(cx).map_or(Primary::Blocked("Looking for changes\u{2026}"), |tree| primary(&tree, has_message))
    }

    /// Does what the big button says.
    fn act(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tree) = self.tree(cx) else { return };
        match self.primary(cx) {
            Primary::Commit => {
                let message = self.message.read(cx).value().trim().to_owned();
                let (workspace, sent) = (self.shown.clone(), self.message.read(cx).value());
                let window = window.window_handle();
                self.edit("Committing\u{2026}", Edit::Commit { message }, cx, move |panel, cx| {
                    let Some(workspace) = workspace else { return };
                    // What was typed meanwhile is for the next commit.
                    panel.store.update(cx, |store, cx| {
                        if store.ui.messages.get(&workspace).is_some_and(|message| *message == *sent) {
                            store.ui.messages.remove(&workspace);
                            store.save(cx);
                        }
                    });
                    let (input, shown) = (panel.message.clone(), panel.shown == Some(workspace));
                    cx.defer(move |cx| {
                        let _ = window.update(cx, |_, window, cx| {
                            input.update(cx, |input, cx| {
                                if shown && input.value() == sent {
                                    input.set_value("", window, cx);
                                }
                            });
                        });
                    });
                });
            }
            Primary::StageAll => {
                let files = paths(tree.files.iter().filter(|file| file.can_stage()));
                self.edit("Staging\u{2026}", Edit::Stage { files }, cx, |_, _| {});
            }
            Primary::Publish | Primary::Push => self.exchange("Pushing\u{2026}", Exchange::Push, cx),
            Primary::Pull => self.exchange("Pulling\u{2026}", Exchange::Pull, cx),
            Primary::Sync => {
                self.edit("Pulling\u{2026}", Edit::Exchange { exchange: Exchange::Pull }, cx, |panel, cx| {
                    panel.exchange("Pushing\u{2026}", Exchange::Push, cx);
                })
            }
            Primary::Blocked(_) => {}
        }
    }

    fn small(id: impl Into<SharedString>, label: &'static str, hint: &'static str, palette: Palette) -> Stateful<Div> {
        div()
            .id(id.into())
            .flex()
            .flex_none()
            .justify_center()
            .min_w(dp(20.0))
            .cursor_pointer()
            .text_color(palette.dim)
            .hover(|style| style.text_color(palette.text))
            .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(hint).build(window, cx))
            .child(label)
    }

    fn heading(&self, area: Area, tree: &WorkingTree, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let name = match area {
            Area::Conflicts => "Conflicts",
            Area::Changes => "Changes",
            Area::Staged => "Staged",
        };
        let row =
            div().id(name).w_full().flex().items_center().gap(dp(6.0)).h(dp(ROW)).px(dp(12.0)).text_size(theme::SMALL);
        let row = row.text_color(palette.dim).child(div().font_weight(FontWeight::SEMIBOLD).child(name));
        let row = row.child(tree.of(area).count().to_string()).child(div().flex_1());
        let row = match area {
            Area::Conflicts => row,
            Area::Changes => {
                let (thrown, staged) = (discards(tree.of(area)), paths(tree.of(area).filter(|file| file.can_stage())));
                let discard = tool("discard-all", UNDO, "Discard all changes", palette);
                let stage = tool("stage-all", PLUS, "Stage all changes", palette);
                row.child(discard.on_click(cx.listener(move |panel, _, _, cx| {
                    if let Some(workspace) = panel.shown.clone().filter(|_| !thrown.is_empty()) {
                        cx.emit(ChangesSignal::Discard(workspace, thrown.clone()));
                    }
                })))
                .child(stage.on_click(cx.listener(move |panel, _, _, cx| {
                    panel.edit("Staging\u{2026}", Edit::Stage { files: staged.clone() }, cx, |_, _| {});
                })))
            }
            Area::Staged => {
                let files = paths(tree.of(area));
                let unstage = tool("unstage-all", MINUS, "Unstage everything", palette);
                row.child(unstage.on_click(cx.listener(move |panel, _, _, cx| {
                    panel.edit("Unstaging\u{2026}", Edit::Unstage { files: files.clone() }, cx, |_, _| {});
                })))
            }
        };
        row.into_any_element()
    }

    fn file(&self, at: usize, file: &ChangedFile, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let name = file.path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let folder = file.path.parent().map(|folder| folder.display().to_string()).unwrap_or_default();
        let (key, own) = ((file.area, file.path.clone()), paths(std::iter::once(file)));
        let group = SharedString::from(format!("change-{at}"));
        let mut actions = div().flex_none().flex().invisible().group_hover(group.clone(), |style| style.visible());
        if file.can_discard() {
            let files = discards(std::iter::once(file));
            let button = tool(format!("discard-{at}"), UNDO, "Discard changes", palette);
            actions = actions.child(button.on_click(cx.listener(move |panel, _, _, cx| {
                cx.stop_propagation();
                if let Some(workspace) = panel.shown.clone() {
                    cx.emit(ChangesSignal::Discard(workspace, files.clone()));
                }
            })));
        }
        if file.kind != ChangeKind::Deleted && file.submodule.is_none() {
            let path = file.path.clone();
            let button = tool(format!("open-{at}"), OUTSIDE, "Open the file", palette);
            actions = actions.child(button.on_click(cx.listener(move |_, _, _, cx| {
                cx.stop_propagation();
                cx.emit(ChangesSignal::Open(path.clone()));
            })));
        }
        let action = match file.area {
            Area::Conflicts => Some((CHECK, "Take the file as it is now for the solution", "Resolving\u{2026}")),
            Area::Changes => file.can_stage().then_some((PLUS, "Stage", "Staging\u{2026}")),
            Area::Staged => Some((MINUS, "Unstage", "Unstaging\u{2026}")),
        };
        if let Some((sign, hint, name)) = action {
            let area = file.area;
            let button = tool(format!("act-{at}"), sign, hint, palette);
            actions = actions.child(button.on_click(cx.listener(move |panel, _, _, cx| {
                cx.stop_propagation();
                let files = own.clone();
                let edit = match area {
                    Area::Conflicts => Edit::Resolve { files },
                    Area::Changes => Edit::Stage { files },
                    Area::Staged => Edit::Unstage { files },
                };
                panel.edit(name, edit, cx, |_, _| {});
            })));
        }
        let picture = match file.submodule {
            Some(_) => folder_icon(false, palette.dim).into_any_element(),
            None => file_icon(&file.path, palette.dim).into_any_element(),
        };
        div()
            .id(SharedString::from(format!("file-{at}")))
            .group(group)
            .w_full()
            .flex()
            .items_center()
            .gap(dp(7.0))
            .h(dp(ROW))
            .px(dp(12.0))
            .rounded(theme::ROUND)
            .text_size(theme::BODY)
            .cursor_pointer()
            .hover(|style| style.bg(palette.hover))
            .on_click(cx.listener(move |_, _, _, cx| {
                if key.0 != Area::Conflicts {
                    cx.emit(ChangesSignal::Review(Some(key.clone())));
                }
            }))
            .child(div().w(dp(10.0)).flex_none().text_color(color_of(file.kind, &palette)).child(letter(file.kind)))
            .child(picture)
            .child(div().flex_none().max_w(dp(200.0)).truncate().child(name))
            .child(div().flex_1().min_w_0().truncate().text_size(theme::SMALL).text_color(palette.faint).child(folder))
            .child(actions)
            .children(counts(file.lines, &palette))
            .into_any_element()
    }

    /// What can be done with all changes, for the bar above the panel.
    pub fn tools(panel: &Entity<Self>, cx: &App) -> Stateful<Div> {
        let (panel, palette) = (panel.clone(), Palette::get(cx));
        Self::small("review-all", "Review all", "Every change in one view", palette)
            .on_click(move |_, _, cx| panel.update(cx, |_, cx| cx.emit(ChangesSignal::Review(None))))
    }

    /// What comes after the commits: looking at all of them, taking what is new in the base, and the pull request.
    fn next_steps(&self, tree: &WorkingTree, cx: &Context<Self>) -> Option<Div> {
        let (store, outcomes) = (self.store.read(cx), self.outcomes.read(cx));
        let workspace = store.state.workspaces.iter().find(|known| Some(&known.id) == self.shown.as_ref())?;
        let palette = Palette::get(cx);
        let is_busy = self.busy.contains_key(&workspace.id);
        let step = |id: &'static str, label: String, hint: String| {
            let step = div()
                .id(id)
                .flex_none()
                .max_w_full()
                .px(dp(8.0))
                .py(dp(3.0))
                .border_1()
                .rounded(theme::ROUND)
                .border_color(palette.line);
            let step = step.truncate().text_size(theme::SMALL).child(label);
            step.tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(hint.clone()).build(window, cx))
        };
        let does = |step: Stateful<Div>| step.cursor_pointer().hover(|style| style.bg(palette.hover));
        let digest = outcomes.digest(&workspace.id);
        let distance = digest.and_then(|digest| digest.distance.as_ref());
        let base = distance.map(|distance| short_ref(&distance.base).to_owned()).unwrap_or_default();
        let has_own = distance.is_some_and(|distance| distance.ahead > 0);
        let may_have_own = has_own || digest.is_some_and(|digest| digest.distance.is_none() && digest.branch.is_some());
        let is_base = tree.branch.as_ref().is_some_and(|branch| {
            tree.upstream.as_ref() == Some(&base) && base.split_once('/').is_some_and(|(_, name)| name == branch)
        });
        let has_new = distance.filter(|distance| distance.behind > 0 && !workspace.is_main && tree.operation.is_none());
        let review = distance.filter(|_| has_own).map(|distance| {
            let commits = if distance.ahead == 1 { "commit" } else { "commits" };
            let hint = format!("Everything since {base}: {} {commits}, and what is not committed", distance.ahead);
            does(step("review-branch", "Review branch".to_owned(), hint))
                .on_click(cx.listener(|_, _, _, cx| cx.emit(ChangesSignal::ReviewBranch)))
        });
        let merge = has_new.map(|distance| {
            let hint = format!("Merges what is new in {base} into this branch");
            let merge = step("merge-base", format!("Merge {base} ({} new)", distance.behind), hint);
            if is_busy {
                return merge.opacity(0.4);
            }
            does(merge).on_click(cx.listener(|panel, _, _, cx| {
                panel.edit("Merging\u{2026}", Edit::MergeBase, cx, |_, _| {});
            }))
        });
        let project = store.state.projects.iter().find(|project| project.id == workspace.project);
        let is_github = project.and_then(|project| project.forge.as_ref()).is_some_and(Forge::is_github);
        let answer = outcomes.pull(&workspace.id).filter(|_| is_github);
        let pull = match answer {
            Some(PullAnswer::Found(pull)) => {
                let (text, tone) = pull_part(pull);
                let label = format!("{text}  {}", pull.title);
                let (url, hint) = (pull.url.clone(), describe(None, Some(pull)).join("\n"));
                let link = does(step("pull-request", label, hint)).text_color(tone_of(tone, &palette));
                Some(link.on_click(move |_, _, cx| open_pull(&url, cx)))
            }
            // A branch without a commit of its own has nothing to ask for, nor has the base. When nobody knows the base,
            // the dialog asks for it.
            Some(PullAnswer::None | PullAnswer::Unpublished) if may_have_own && !is_busy && !is_base => {
                let hint = "Asks for the title and the text first".to_owned();
                let new = does(step("create-pull", "Create pull request\u{2026}".to_owned(), hint));
                let id = workspace.id.clone();
                Some(new.on_click(cx.listener(move |_, _, _, cx| cx.emit(ChangesSignal::CreatePull(id.clone())))))
            }
            _ => None,
        };
        let trouble = outcomes.trouble().filter(|_| is_github && answer.is_none()).map(|why| {
            let text = div().w_full().text_size(theme::SMALL).text_color(palette.dim);
            text.child(format!("Nothing is known about a pull request: {why}"))
        });
        let is_empty = review.is_none() && merge.is_none() && pull.is_none() && trouble.is_none();
        let steps = div().flex().flex_wrap().gap(dp(6.0)).children(review).children(merge).children(pull);
        (!is_empty).then(|| steps.children(trouble))
    }

    fn footer(&self, tree: Option<&WorkingTree>, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let workspace = self.shown.as_ref();
        let busy = workspace.and_then(|id| self.busy.get(id)).copied();
        let error = workspace.and_then(|id| self.errors.get(id)).cloned();
        let primary = self.primary(cx);
        let (label, why) = match primary {
            Primary::Commit => ("Commit", None),
            Primary::StageAll => ("Stage all", None),
            Primary::Publish => ("Publish branch", None),
            Primary::Push => ("Push", None),
            Primary::Pull => ("Pull", None),
            Primary::Sync => ("Pull and push", None),
            Primary::Blocked(why) => ("Commit", Some(why)),
        };
        let is_ready = busy.is_none() && why.is_none();
        let button = div()
            .id("commit")
            .flex_none()
            .px(dp(12.0))
            .py(dp(4.0))
            .rounded(theme::ROUND)
            .bg(palette.text)
            .text_color(palette.ground)
            .when(!is_ready, |button| button.opacity(0.35))
            .when(is_ready, |button| {
                button.cursor_pointer().on_click(cx.listener(|panel, _, window, cx| panel.act(window, cx)))
            })
            .child(label);
        let branch = tree.map(|tree| {
            let name = tree.branch.clone().unwrap_or_else(|| "no branch".to_owned());
            let far = |count: u32, sign: &str| (count > 0).then(|| div().child(format!("{sign}{count}")));
            let fetch = Self::small("fetch", "Fetch", "Look what is new on the remote", palette);
            let fetch = fetch.on_click(cx.listener(|panel, _, _, cx| {
                panel.exchange("Fetching\u{2026}", Exchange::Fetch, cx);
            }));
            div()
                .flex()
                .items_center()
                .gap(dp(8.0))
                .text_size(theme::SMALL)
                .text_color(palette.dim)
                .child(div().min_w_0().truncate().child(name))
                .children(far(tree.ahead, "\u{2191}"))
                .children(far(tree.behind, "\u{2193}"))
                .children(tree.operation.map(|operation| div().child(format!("{} in progress", operation.label()))))
                .child(div().flex_1())
                .child(fetch)
        });
        let message = div().border_1().rounded(theme::ROUND).border_color(palette.line).bg(palette.ground);
        let message = message.child(Textarea::new(&self.message).appearance(false).bordered(false));
        let hint = busy.or(why).unwrap_or_default();
        let hint = div().flex_1().min_w_0().text_size(theme::SMALL).text_color(palette.dim).child(hint);
        let error = error.map(|why| {
            let text = div().id("changes-error").max_h(dp(120.0)).overflow_y_scroll().text_size(theme::SMALL);
            text.text_color(palette.danger).child(why)
        });
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap(dp(8.0))
            .p(dp(12.0))
            .border_t_1()
            .border_color(palette.line)
            .children(branch)
            .child(message)
            .children(error)
            .child(div().flex().items_center().gap(dp(8.0)).child(hint).child(button))
            .children(tree.and_then(|tree| self.next_steps(tree, cx)))
    }
}

impl Render for ChangesPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let tree = self.tree(cx);
        let error = self.shown.as_ref().and_then(|id| self.trees.read(cx).of(id)).and_then(|known| known.error.clone());
        let quiet = |text: String| div().flex_1().p(dp(12.0)).text_color(palette.dim).child(text).into_any_element();
        let problem = error.as_ref().filter(|_| tree.is_some()).map(|why| {
            let row = div().flex_none().px(dp(12.0)).py(dp(6.0)).text_size(theme::SMALL).text_color(palette.danger);
            row.child(format!("This may be out of date: {why}"))
        });
        let content = match (&tree, error) {
            (None, Some(why)) => quiet(format!("The changes could not be read: {why}")),
            (None, None) => quiet("Looking for changes\u{2026}".to_owned()),
            (Some(tree), _) if tree.files.is_empty() => quiet("Nothing to commit".to_owned()),
            (Some(tree), _) => {
                let (entries, tree) = (entries(tree), tree.clone());
                let panel = cx.entity();
                let rows = uniform_list("changes", entries.len(), move |range, _, cx| {
                    panel.update(cx, |panel, cx| {
                        let row = |entry: &Entry| match *entry {
                            Entry::Area(area) => panel.heading(area, &tree, cx),
                            Entry::File(at) => panel.file(at, &tree.files[at], cx),
                        };
                        entries[range].iter().map(row).collect::<Vec<_>>()
                    })
                });
                div().flex_1().min_h_0().child(rows.track_scroll(&self.scroll).size_full()).into_any_element()
            }
        };
        let left_out = tree.as_ref().filter(|tree| tree.left_out > 0).map(|tree| {
            let row = div().flex_none().px(dp(12.0)).py(dp(6.0)).text_size(theme::SMALL).text_color(palette.dim);
            row.child(format!("{} more files are not listed", tree.left_out))
        });
        div()
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .children(problem)
            .child(content)
            .children(left_out)
            .child(self.footer(tree.as_deref(), cx))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn file(path: &str, kind: ChangeKind) -> Discard {
        Discard { path: path.into(), kind, on_disk: 0 }
    }

    #[rstest]
    #[case::new_file(vec![file("a/new.rs", ChangeKind::Untracked)], "Delete new.rs?", "cannot be undone")]
    #[case::changed_file(vec![file("a/b.rs", ChangeKind::Modified)], "Discard changes to b.rs?", "cannot be undone")]
    #[case::deleted_file(vec![file("a/b.rs", ChangeKind::Deleted)], "Restore b.rs?", "comes back")]
    #[case::several(
        vec![file("a", ChangeKind::Modified), file("b", ChangeKind::Untracked)],
        "Discard changes to 2 files?",
        "One of them is in no commit and will be deleted"
    )]
    fn given_changes_to_throw_away_when_asking_then_the_question_says_what_is_lost(
        #[case] files: Vec<Discard>,
        #[case] title: &str,
        #[case] part: &str,
    ) {
        // Given
        let files = files.as_slice();

        // When
        let (question, text) = describe_discard(files);

        // Then
        assert_eq!(question, title);
        assert!(text.contains(part), "{text}");
    }
}
