//! Reads and operates windows for agents. An action goes the way that leaves the user alone, tells honestly whether it
//! worked, and never brings a window to the front unless that was asked for.

mod act;
mod desktop;
mod wait;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use kw_core::computer::tree::{Line, Numbers, Tree};
use kw_core::computer::{
    Answer, App, Ask, Code, Delivery, Look, Permission, PictureFormat, Pictured, Refusal, State, Target, Window,
    WindowChoice, plain, safety,
};
use kw_core::project::Millis;

pub use self::desktop::{Aim, Desktop, FieldText, Gesture, Installed, Limits, Reading};
pub use self::wait::{Condition, wait};
use crate::ports::{Clock, Ids};

const LIMITS: Limits = Limits { nodes: 1200, depth: 64 };
const MOST_SNAPSHOTS: usize = 32;
/// Elements older than this are looked at again before anybody acts on them.
const LONGEST_SNAPSHOT: Millis = 2 * 60 * 1000;

/// A window as one agent has read it.
struct Snapshot {
    scope: String,
    pid: u32,
    window: WindowChoice,
    tree: Tree,
    /// An element that was read by itself afterwards, with more of what is in it.
    part: Option<Tree>,
    numbers: Numbers,
    at: Millis,
}

impl Snapshot {
    fn get(&self, index: usize) -> Option<&Line> {
        self.part.as_ref().and_then(|part| part.get(index)).or_else(|| self.tree.get(index))
    }

    fn elements(&self) -> impl Iterator<Item = u64> {
        self.tree.lines.iter().chain(self.part.iter().flat_map(|part| &part.lines)).map(|line| line.node.element)
    }
}

struct Aimed {
    app: App,
    window: Window,
    was_restored: bool,
}

pub struct Computer<D> {
    desktop: D,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn Ids>,
    /// For pictures.
    folder: PathBuf,
    snapshots: Vec<Snapshot>,
}

fn name_of(window: &Window) -> WindowChoice {
    window.id.map_or(WindowChoice::Index(window.index), WindowChoice::Id)
}

impl<D: Desktop> Computer<D> {
    pub fn new(desktop: D, clock: Arc<dyn Clock>, ids: Arc<dyn Ids>, folder: PathBuf) -> Self {
        Self { desktop, clock, ids, folder, snapshots: Vec::new() }
    }

    /// `scope` names the agent, or whoever shares its element indexes.
    pub fn answer(&mut self, scope: &str, ask: Ask) -> Result<Answer, Refusal> {
        Ok(match ask {
            Ask::Capabilities => Answer::Capabilities(self.desktop.capabilities()),
            Ask::Permissions { request, only } => {
                if request {
                    let all = [Permission::Accessibility, Permission::Screenshots];
                    let mut wanted = all.into_iter().filter(|permission| only.is_none_or(|only| only == *permission));
                    wanted.try_for_each(|permission| self.desktop.request(permission))?;
                }
                Answer::Permissions(self.desktop.permissions())
            }
            Ask::Apps => Answer::Apps(self.desktop.apps()?),
            Ask::Launch { app, activate } => self.launch(&app, activate)?,
            Ask::Windows { app } => {
                let (app, windows) = self.windows_of(&app)?;
                Answer::Windows { app, windows }
            }
            Ask::State { target, look } => {
                // An index is from the window that was read last.
                let aimed = self.aim(look.element.map(|_| scope), &target, &look)?;
                Answer::State(Box::new(self.observe(scope, aimed, &look, false)?))
            }
            Ask::Act { target, act, look } => Answer::State(Box::new(self.act(scope, &target, &act, &look)?)),
        })
    }

    fn launch(&self, name: &str, activate: bool) -> Result<Answer, Refusal> {
        let platform = self.desktop.platform();
        let before = self.desktop.app_in_front();
        let (app, is_new) = match self.find_app(name) {
            Ok(app) => {
                safety::check_app(app.id.as_deref(), &app.name, [], platform)?;
                (app, false)
            }
            Err(why) if why.code != Code::AppNotFound => return Err(why),
            Err(_) => {
                safety::check_app(Some(name), name, [], platform)?;
                // By a path or a name, only its own identifier tells what it is.
                if let Some(app) = self.desktop.installed(name) {
                    safety::check_app(app.id.as_deref(), &app.name, [], platform)?;
                }
                (self.desktop.launch(name, activate)?, true)
            }
        };
        let is_in_front = self.desktop.app_in_front() == Some(app.pid) && (activate || before != Some(app.pid));
        let delivery = if is_in_front { Delivery::Foreground } else { Delivery::Background };
        Ok(Answer::Launched { app, is_new, delivery })
    }

    fn find_app(&self, wanted: &str) -> Result<App, Refusal> {
        let apps = self.desktop.apps()?;
        let wanted = wanted.trim();
        let found = if let Some(pid) = wanted.strip_prefix("pid:") {
            let pid: u32 = pid
                .parse()
                .map_err(|_| Refusal::new(Code::InvalidArgument, format!("`{wanted}` is not `pid:<number>`")))?;
            apps.into_iter().find(|app| app.pid == pid)
        } else {
            let is_it = |app: &App| {
                [Some(app.name.as_str()), app.id.as_deref()]
                    .into_iter()
                    .flatten()
                    .any(|name| name.eq_ignore_ascii_case(wanted) || name.to_lowercase() == wanted.to_lowercase())
            };
            // One with a window of its own is meant rather than its helper of the same name.
            let (usual, accessories): (Vec<_>, Vec<_>) =
                apps.into_iter().filter(is_it).partition(|app| !app.is_accessory);
            usual.into_iter().chain(accessories).next()
        };
        found.ok_or_else(|| Refusal::new(Code::AppNotFound, format!("no application `{wanted}` is running")))
    }

    fn windows_of(&self, app: &str) -> Result<(App, Vec<Window>), Refusal> {
        let app = self.find_app(app)?;
        // Known by its identifier before anything of it is read.
        safety::check_app(app.id.as_deref(), &app.name, [], self.desktop.platform())?;
        let windows = self.desktop.windows(app.pid)?;
        let titles = windows.iter().map(|window| window.title.as_str());
        safety::check_app(app.id.as_deref(), &app.name, titles, self.desktop.platform())?;
        Ok((app, windows))
    }

    fn choose(app: &App, windows: Vec<Window>, choice: Option<WindowChoice>) -> Result<Window, Refusal> {
        let has_any = !windows.is_empty();
        let mut windows = windows.into_iter();
        let found = match choice {
            Some(WindowChoice::Id(id)) => windows.find(|window| window.id == Some(id)),
            Some(WindowChoice::Index(index)) => windows.find(|window| window.index == index),
            None => windows.max_by(|one, other| {
                let size = |window: &Window| window.frame.width * window.frame.height;
                let rank = |window: &Window| (!window.is_off_screen, window.is_main, !window.title.is_empty());
                // Of equal ones, the first in the list.
                rank(one).cmp(&rank(other)).then(size(one).total_cmp(&size(other))).then(other.index.cmp(&one.index))
            }),
        };
        found.ok_or_else(|| {
            if has_any {
                Refusal::new(Code::WindowStale, format!("{} no longer has that window", plain(&app.name)))
            } else {
                Refusal::new(Code::WindowNotFound, format!("{} has no window", plain(&app.name)))
            }
        })
    }

    /// With a scope, only the window that it has read last will do, unless the target names one: another one can have
    /// come up in between, or another one was named then.
    fn aim(&self, scope: Option<&str>, target: &Target, look: &Look) -> Result<Aimed, Refusal> {
        let (app, windows) = self.windows_of(&target.app)?;
        let window = Self::choose(&app, windows, target.window)?;
        let last = self.snapshots.iter().rev().find(|known| scope == Some(&*known.scope) && known.pid == app.pid);
        if target.window.is_none() && last.is_some_and(|last| last.window != name_of(&window)) {
            let message = format!(
                "the last snapshot is of another window of {} than the one this would act on; name the window with \
                 --window-id or --window-index, or run get-app-state again",
                plain(&app.name)
            );
            return Err(Refusal::new(Code::WindowStale, message));
        }
        if !look.restore {
            return Ok(Aimed { app, window, was_restored: false });
        }
        self.desktop.restore(app.pid, &window)?;
        // It may have moved.
        let windows = self.desktop.windows(app.pid)?;
        let window = Self::choose(&app, windows, Some(name_of(&window)))?;
        Ok(Aimed { app, window, was_restored: true })
    }

    fn position(&self, scope: &str, pid: u32, window: WindowChoice) -> Option<usize> {
        let is_it = |known: &Snapshot| (known.scope.as_str(), known.pid, known.window) == (scope, pid, window);
        self.snapshots.iter().position(is_it)
    }

    /// The last one tells which window was read last, so one that was not read again keeps its place.
    fn put_back(&mut self, place: Option<usize>, snapshot: Option<Snapshot>) {
        if let (Some(place), Some(snapshot)) = (place, snapshot) {
            self.snapshots.insert(place, snapshot);
        }
    }

    /// Reads the window and remembers it. The tree that is told may be shorter than the one that is remembered.
    fn observe(&mut self, scope: &str, aimed: Aimed, look: &Look, may_differ: bool) -> Result<State, Refusal> {
        let Aimed { app, window, .. } = aimed;
        let now = self.clock.now();
        self.snapshots.retain(|known| now.saturating_sub(known.at) <= LONGEST_SNAPSHOT);
        let choice = name_of(&window);
        let place = self.position(scope, app.pid, choice);
        let mut before = place.map(|at| self.snapshots.remove(at));

        let root = match look.element {
            Some(index) => {
                let known = before.as_ref().and_then(|before| before.get(index)).map(|line| line.node.element);
                let Some(element) = known else {
                    self.put_back(place, before);
                    return Err(not_in_snapshot(index));
                };
                Some(element)
            }
            None => None,
        };
        let reading = match self.desktop.read(app.pid, &window, root, LIMITS) {
            Ok(reading) => reading,
            Err(why) => {
                self.put_back(place, before);
                return Err(why);
            }
        };
        let mut numbers = before.as_mut().map(|before| std::mem::take(&mut before.numbers)).unwrap_or_default();
        let tree = Tree::arrange(reading.nodes, &mut numbers, root.is_some());

        let before = before.map(|before| before.tree);
        let base = before.as_ref().filter(|_| may_differ && !look.full_tree && root.is_none());
        let differs = base.and_then(|before| tree.changes_since(before));
        let is_narrowed = look.query.is_some() || look.most.is_some();
        let (body, changes) = match differs {
            Some((text, changes)) if !is_narrowed => (text, Some(changes)),
            _ if is_narrowed => (tree.filtered(look.query.as_deref(), look.most), None),
            _ => (tree.text(), None),
        };
        let focused = reading.focused.and_then(|element| tree.index_of(element));
        let picture = look.picture.map_or(Pictured::Skipped, |wish| {
            let ending = match wish.format {
                PictureFormat::Png => "png",
                PictureFormat::Jpeg => "jpg",
            };
            let file = self.folder.join(format!("{}.{ending}", self.ids.fresh()));
            self.desktop.picture(&window, wish, &file).map_or_else(Pictured::Failed, Pictured::Captured)
        });
        let state = State {
            tree: format!(
                "{}\n\n{body}\n\n{}",
                header(&app, &window, look.element),
                footer(&tree, focused, look.element)
            ),
            element_count: tree.lines.len(),
            focused,
            disabled: tree.disabled(),
            matches: look.query.as_deref().map_or_else(Vec::new, |query| indexes(&tree.matching(query))),
            root: look.element,
            changes,
            is_truncated: tree.is_truncated,
            picture,
            outcome: None,
            app,
            window,
        };
        let (tree, part) = match before {
            Some(before) if root.is_some() => (before, Some(tree)),
            _ => (tree, None),
        };
        let (scope, pid) = (scope.to_owned(), state.app.pid);
        self.snapshots.push(Snapshot { scope, pid, window: choice, tree, part, numbers, at: now });
        let extra = self.snapshots.len().saturating_sub(MOST_SNAPSHOTS);
        self.snapshots.drain(..extra);
        self.desktop.keep_only(&self.snapshots.iter().flat_map(Snapshot::elements).collect::<HashSet<_>>());
        Ok(state)
    }
}

fn indexes(lines: &[&Line]) -> Vec<usize> {
    lines.iter().map(|line| line.index).collect()
}

fn not_in_snapshot(index: usize) -> Refusal {
    let message = format!("element {index} is not in the last snapshot of this window; run get-app-state again");
    Refusal::new(Code::ElementNotFound, message)
}

fn header(app: &App, window: &Window, root: Option<usize>) -> String {
    let own = plain(&app.name);
    let name = app.id.as_deref().map_or_else(|| own.replace(' ', "_"), plain);
    let title = plain(&window.title);
    let part = root.map(|index| format!("\nShowing element {index} and its descendants.")).unwrap_or_default();
    format!("App={name} (pid {})\nWindow: \"{title}\", App: {own}.{part}", app.pid)
}

fn footer(tree: &Tree, focused: Option<usize>, root: Option<usize>) -> String {
    let line = focused.and_then(|index| tree.get(index));
    match (line, root) {
        (Some(line), _) => format!("The focused UI element is {}.", line.numbered()),
        (None, Some(_)) => "No UI element inside this one is focused.".to_owned(),
        (None, None) => "No UI element is currently focused.".to_owned(),
    }
}
