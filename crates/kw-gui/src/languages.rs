//! Language servers and linters for the open files. They run as children of the window, and only while a file needs them.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use gpui::{App, Context, Entity, EventEmitter, SharedString, Task, Window};
use gpui_component::input::{CompletionProvider, DefinitionProvider, HoverProvider};
use gpui_component::{Rope, RopeExt};
use kw_agents::LoginShell;
use kw_core::languages::{Tool, language_id, options, settings, tools_for};
use kw_lsp::{Ability, Client, Event, Launch};
use lsp_types::{CompletionContext, CompletionItem, CompletionResponse, Diagnostic, Hover, LocationLink};

use crate::link::off_thread;

/// Some take gigabytes. One more ends the one that was used least lately.
const MOST_SERVERS: usize = 6;
/// How long one stays that no open file needs.
const KEPT_IDLE: Duration = Duration::from_mins(5);
/// One that ends by itself gets some more chances, with time between them.
const MOST_FAILURES: u32 = 3;
const REST: Duration = Duration::from_secs(20);
/// Longer files are shown without help.
const MOST_BYTES: usize = 2 * 1024 * 1024;
/// What a server says and nobody has read yet. A server waits when there is more.
const QUEUE: usize = 256;
const MOST_COMPLETIONS: usize = 200;

pub type Hear = Box<dyn Fn(Event) + Send + Sync>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotStarted {
    NotInstalled,
    Failed(String),
}

/// Starts programs of the user. Called from other threads, because it takes a while.
pub trait Starter: Send + Sync + 'static {
    fn start(&self, tool: &'static Tool, root: &Path, hear: Hear) -> Result<Client, NotStarted>;
    /// Something may have been installed.
    fn forget(&self) {}
}

type Variables = Arc<Vec<(OsString, OsString)>>;

/// What the user has installed, found as in their terminal.
pub struct Installed {
    shell: LoginShell,
    variables: Mutex<Option<Variables>>,
}

impl Installed {
    pub fn new(shell: LoginShell) -> Self {
        Self { shell, variables: Mutex::new(None) }
    }

    fn variables(&self) -> Result<Variables, NotStarted> {
        // Others wait here, so that the shell is asked once.
        let mut known = self.variables.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(known) = &*known {
            return Ok(known.clone());
        }
        let own = self.shell.variables();
        let own = Arc::new(own.map_err(|error| NotStarted::Failed(t!("the login shell: {error}", error = error)))?);
        *known = Some(own.clone());
        Ok(own)
    }
}

/// Folders without a beginning would be looked for in the project, where anybody may have put anything.
fn find(program: &str, path: &OsStr) -> Option<PathBuf> {
    let is_program = |file: &PathBuf| {
        std::fs::metadata(file).is_ok_and(|about| about.is_file() && about.permissions().mode() & 0o111 != 0)
    };
    std::env::split_paths(path).filter(|folder| folder.is_absolute()).map(|dir| dir.join(program)).find(is_program)
}

impl Starter for Installed {
    fn start(&self, tool: &'static Tool, root: &Path, hear: Hear) -> Result<Client, NotStarted> {
        let env = self.variables()?;
        let path = env.iter().find(|(name, _)| name == "PATH").map(|(_, path)| path.clone()).unwrap_or_default();
        let found = tool.programs.iter().find_map(|(program, args)| Some((find(program, &path)?, *args)));
        let (program, args) = found.ok_or(NotStarted::NotInstalled)?;
        let launch = Launch {
            program,
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            root: root.to_path_buf(),
            env: env.to_vec(),
            options: options(tool),
            settings: settings(tool),
        };
        Client::start(&launch, hear).map_err(|error| NotStarted::Failed(error.to_string()))
    }

    fn forget(&self) {
        *self.variables.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }
}

enum Stage {
    Starting,
    Running(Arc<Client>),
    NotInstalled,
    Failed(SharedString),
}

struct Server {
    /// Events of one that was replaced do not count.
    id: u64,
    tool: &'static Tool,
    root: PathBuf,
    stage: Stage,
    is_ready: bool,
    work: Option<String>,
    used: Instant,
    failures: u32,
    /// Ends the server's way to us.
    _hearing: Task<()>,
}

impl Server {
    fn client(&self) -> Option<&Arc<Client>> {
        if let Stage::Running(client) = &self.stage { Some(client) } else { None }
    }
}

struct Shown {
    language: &'static str,
    text: Arc<str>,
    /// Which tools it needs and where they work. None while the disk is asked.
    tools: Option<Vec<(&'static Tool, PathBuf)>>,
    found: Vec<Found>,
}

/// What a tool has found.
pub struct Found {
    tool: &'static str,
    pub text: Arc<str>,
    pub problems: Vec<Diagnostic>,
}

/// Something about this file is new: its problems, or what the tools do.
pub struct LanguageNews {
    pub path: Option<PathBuf>,
}

/// Paths are absolute here.
pub struct Languages {
    starter: Arc<dyn Starter>,
    is_on: bool,
    servers: Vec<Server>,
    files: HashMap<PathBuf, Shown>,
    next: u64,
    tidying: Option<Task<()>>,
}

impl EventEmitter<LanguageNews> for Languages {}

impl Languages {
    /// Nothing starts before [`Self::set_on`].
    pub fn new(starter: Arc<dyn Starter>) -> Self {
        Self { starter, is_on: false, servers: Vec::new(), files: HashMap::new(), next: 0, tidying: None }
    }

    pub fn is_on(&self) -> bool {
        self.is_on
    }

    /// Without them, nothing of a project runs because somebody looks at a file.
    pub fn set_on(&mut self, is_on: bool, cx: &mut Context<Self>) {
        self.is_on = is_on;
        self.restart(cx);
    }

    /// Ends all of them. The files that are shown next start what they need.
    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.servers.clear();
        self.files.clear();
        self.starter.forget();
        cx.emit(LanguageNews { path: None });
    }

    /// The text of a file in the editor. Starts what its language needs.
    pub fn show(&mut self, workspace: &Path, path: &Path, text: &str, cx: &mut Context<Self>) {
        let Some(language) = language_id(path).filter(|_| self.is_on && text.len() <= MOST_BYTES) else {
            return self.close(path);
        };
        if let Some(file) = self.files.get_mut(path) {
            if *file.text != *text {
                file.text = text.into();
            }
            file.language = language;
            return self.serve(path, cx);
        }
        self.files.insert(path.to_path_buf(), Shown { language, text: text.into(), tools: None, found: Vec::new() });
        let (workspace, own) = (workspace.to_path_buf(), path.to_path_buf());
        let found = off_thread(move || {
            let inside = own.strip_prefix(&workspace).unwrap_or(&own);
            let tools = tools_for(inside, |file| workspace.join(file).is_file());
            let tools: Vec<_> = tools.into_iter().map(|(tool, root)| (tool, workspace.join(root))).collect();
            (own, tools)
        });
        cx.spawn(async move |languages, cx| {
            let Ok((path, tools)) = found.recv().await else { return };
            // The window may be gone.
            let _ = languages.update(cx, |languages, cx| {
                if let Some(file) = languages.files.get_mut(&path) {
                    file.tools = Some(tools);
                    languages.serve(&path, cx);
                }
            });
        })
        .detach();
    }

    /// Every tool of the file runs and has its text.
    fn serve(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(file) = self.files.get(path) else { return };
        let Some(tools) = file.tools.clone() else { return };
        let (language, text, now) = (file.language, file.text.clone(), cx.background_executor().now());
        for (tool, root) in tools {
            let known = self.servers.iter_mut().find(|server| server.tool.name == tool.name && server.root == root);
            let failures = match known {
                Some(server) => {
                    let has_rested = now.duration_since(server.used) > REST && server.failures < MOST_FAILURES;
                    if !matches!(server.stage, Stage::Failed(_)) || !has_rested {
                        if let Some(client) = server.client() {
                            client.show(path, language, &text);
                            server.used = now;
                        }
                        continue;
                    }
                    server.failures
                }
                None => 0,
            };
            self.servers.retain(|server| server.tool.name != tool.name || server.root != root);
            self.start(tool, root, failures, cx);
        }
        self.tidy_later(cx);
        cx.emit(LanguageNews { path: Some(path.to_path_buf()) });
    }

    fn start(&mut self, tool: &'static Tool, root: PathBuf, failures: u32, cx: &mut Context<Self>) {
        self.make_room();
        self.next += 1;
        let (id, starter, place) = (self.next, self.starter.clone(), root.clone());
        let (events, heard) = async_channel::bounded(QUEUE);
        // Fails when nobody listens any more.
        let hear: Hear = Box::new(move |event| drop(events.send_blocking(event)));
        let started = off_thread(move || starter.start(tool, &place, hear));
        let hearing = cx.spawn(async move |languages, cx| {
            let Ok(started) = started.recv().await else { return };
            if languages.update(cx, |languages, cx| languages.started(id, started, cx)).is_err() {
                return;
            }
            while let Ok(event) = heard.recv().await {
                if languages.update(cx, |languages, cx| languages.hear(id, event, cx)).is_err() {
                    return;
                }
            }
        });
        self.servers.push(Server {
            id,
            tool,
            root,
            stage: Stage::Starting,
            is_ready: false,
            work: None,
            used: cx.background_executor().now(),
            failures,
            _hearing: hearing,
        });
    }

    /// One less than the most, so that another can start.
    fn make_room(&mut self) {
        let is_alive = |server: &&Server| matches!(server.stage, Stage::Starting | Stage::Running(_));
        if self.servers.iter().filter(is_alive).count() < MOST_SERVERS {
            return;
        }
        let has_files = |server: &Server| server.client().is_some_and(|client| client.has_documents());
        let oldest = self.servers.iter().filter(is_alive).min_by_key(|server| (has_files(server), server.used));
        if let Some((id, tool)) = oldest.map(|server| (server.id, server.tool.name)) {
            self.forget_problems(id, tool);
            self.servers.retain(|server| server.id != id);
        }
    }

    fn needs(file: &Shown, server: &Server) -> bool {
        let tools = file.tools.as_deref().unwrap_or_default();
        tools.iter().any(|(tool, root)| tool.name == server.tool.name && *root == server.root)
    }

    fn forget_problems(&mut self, id: u64, tool: &str) {
        let Some(server) = self.servers.iter().find(|server| server.id == id) else { return };
        for file in self.files.values_mut().filter(|file| Self::needs(file, server)) {
            file.found.retain(|found| found.tool != tool);
        }
    }

    fn started(&mut self, id: u64, started: Result<Client, NotStarted>, cx: &mut Context<Self>) {
        // Dropping the client of a server that nobody wants any more ends it.
        let Some(server) = self.servers.iter_mut().find(|server| server.id == id) else { return };
        server.stage = match started {
            Ok(client) => Stage::Running(Arc::new(client)),
            Err(NotStarted::NotInstalled) => Stage::NotInstalled,
            Err(NotStarted::Failed(why)) => {
                server.failures += 1;
                Stage::Failed(why.into())
            }
        };
        if let Stage::Running(client) = &server.stage {
            for (path, file) in self.files.iter().filter(|(_, file)| Self::needs(file, server)) {
                client.show(path, file.language, &file.text);
            }
        }
        cx.emit(LanguageNews { path: None });
    }

    fn hear(&mut self, id: u64, event: Event, cx: &mut Context<Self>) {
        let Some(server) = self.servers.iter_mut().find(|server| server.id == id) else { return };
        let name = server.tool.name;
        let path = match event {
            Event::Ready => {
                server.is_ready = true;
                None
            }
            Event::Busy(work) => {
                server.work = work;
                None
            }
            Event::Problems { path, text, items } => {
                let Some(file) = self.files.get_mut(&path) else { return };
                file.found.retain(|found| found.tool != name);
                file.found.push(Found { tool: name, text, problems: items });
                Some(path)
            }
            Event::Ended(why) => {
                server.stage = Stage::Failed(why.into());
                (server.is_ready, server.work) = (false, None);
                server.failures += 1;
                server.used = cx.background_executor().now();
                self.forget_problems(id, name);
                None
            }
        };
        cx.emit(LanguageNews { path });
    }

    fn clients_of(&self, path: &Path) -> impl Iterator<Item = (&'static Tool, &Arc<Client>)> {
        let file = self.files.get(path);
        let servers = self.servers.iter().filter(move |server| file.is_some_and(|file| Self::needs(file, server)));
        servers.filter_map(|server| Some((server.tool, server.client()?)))
    }

    /// The text is on the disk now.
    pub fn saved(&self, path: &Path) {
        self.clients_of(path).for_each(|(_, client)| client.saved(path));
    }

    /// Nobody looks at the file any more.
    pub fn close(&mut self, path: &Path) {
        self.clients_of(path).for_each(|(_, client)| client.close(path));
        self.files.remove(path);
    }

    /// The folder is about to go away. A server could still write into it, such as what it has compiled.
    pub fn leave(&mut self, folder: &Path) {
        self.servers.retain(|server| !server.root.starts_with(folder));
        self.files.retain(|path, _| !path.starts_with(folder));
    }

    /// Agents and others have changed these files of a workspace.
    pub fn changed_on_disk(&self, workspace: &Path, paths: &[PathBuf]) {
        let paths: Vec<_> = paths.iter().map(|path| workspace.join(path)).collect();
        for server in self.servers.iter().filter(|server| server.root.starts_with(workspace)) {
            if let Some(client) = server.client() {
                client.changed_on_disk(&paths);
            }
        }
    }

    /// What each tool has found in a file, and the text it has looked at.
    pub fn found(&self, path: &Path) -> impl Iterator<Item = &Found> {
        self.files.get(path).into_iter().flat_map(|file| &file.found)
    }

    /// What the tools of a file do, for the line below it.
    pub fn status(&self, path: &Path) -> Option<SharedString> {
        let file = self.files.get(path)?;
        let own: Vec<_> = self.servers.iter().filter(|server| Self::needs(file, server)).collect();
        let has_any = own.iter().any(|server| !matches!(server.stage, Stage::NotInstalled));
        let say = |server: &&Server| {
            let name = server.tool.name;
            match &server.stage {
                // Said once, for the one that knows most.
                Stage::NotInstalled if has_any || server.tool.is_linter => None,
                Stage::NotInstalled => Some(t!("{programs} not installed", programs = server.tool.programs[0].0)),
                Stage::Failed(why) => Some(format!("{name}: {why}")),
                Stage::Running(_) if server.is_ready => Some(match &server.work {
                    Some(work) => format!("{name}: {work}"),
                    None => name.to_owned(),
                }),
                Stage::Starting | Stage::Running(_) => Some(t!("{name} starting", name = name)),
            }
        };
        let own: Vec<_> = own.iter().filter_map(say).collect();
        (!own.is_empty()).then(|| own.join(" \u{b7} ").into())
    }

    /// Those that can do this, the best one first. They know this text of the file.
    pub fn able(&mut self, what: Ability, path: &Path, text: &Rope) -> Vec<Arc<Client>> {
        let Some(file) = self.files.get_mut(path) else { return Vec::new() };
        let text = text.to_string();
        if *file.text != *text {
            file.text = text.into();
        }
        let (language, text) = (file.language, file.text.clone());
        let mut able: Vec<_> = self.clients_of(path).filter(|(_, client)| client.can(what)).collect();
        // The formatter that a project has chosen is the one that also checks the form.
        able.sort_by_key(|(tool, _)| (what == Ability::Format) != tool.is_linter);
        let able: Vec<_> = able.into_iter().map(|(_, client)| client.clone()).collect();
        able.iter().for_each(|client| client.show(path, language, &text));
        able
    }

    /// Ends servers that nobody has needed for a while. Looks again as long as there are some.
    fn tidy_later(&mut self, cx: &mut Context<Self>) {
        if self.tidying.is_some() {
            return;
        }
        self.tidying = Some(cx.spawn(async move |languages, cx| {
            loop {
                cx.background_executor().timer(KEPT_IDLE / 5).await;
                let now = cx.background_executor().now();
                let is_done = languages.update(cx, |languages, _| {
                    languages.servers.retain(|server| {
                        let is_needed = languages.files.values().any(|file| Self::needs(file, server));
                        is_needed || now.duration_since(server.used) < KEPT_IDLE
                    });
                    let is_done = languages.servers.is_empty();
                    if is_done {
                        languages.tidying = None;
                    }
                    is_done
                });
                if is_done.unwrap_or(true) {
                    return;
                }
            }
        }));
    }
}

/// The files that are new, changed, or gone between two looks at a working tree.
pub fn touched(old: &HashMap<PathBuf, u64>, new: &HashMap<PathBuf, u64>) -> Vec<PathBuf> {
    let is_other = |path: &&PathBuf| old.get(*path) != new.get(*path);
    let mut touched: Vec<_> = old.keys().chain(new.keys()).filter(is_other).cloned().collect();
    touched.sort();
    touched.dedup();
    touched
}

/// Answers the questions of one editor.
pub struct Helper {
    pub languages: Entity<Languages>,
    /// Where the file is now. It may be renamed while it is open.
    pub path: Rc<RefCell<PathBuf>>,
}

impl Helper {
    fn able(&self, what: Ability, text: &Rope, cx: &mut App) -> (PathBuf, Vec<Arc<Client>>) {
        let path = self.path.borrow().clone();
        let able = self.languages.update(cx, |languages, _| languages.able(what, &path, text));
        (path, able)
    }
}

type Outcome<T> = Task<gpui::Result<T>>;

impl HoverProvider for Helper {
    fn hover(&self, text: &Rope, offset: usize, _: &mut Window, cx: &mut App) -> Outcome<Option<Hover>> {
        let (path, able) = self.able(Ability::Hover, text, cx);
        let at = text.offset_to_position(offset);
        cx.spawn(async move |_| {
            for client in able {
                // The next one may know what this one does not.
                if let Ok(Ok(Some(hover))) = client.hover(&path, at).recv().await {
                    return Ok(Some(hover));
                }
            }
            Ok(None)
        })
    }
}

impl DefinitionProvider for Helper {
    fn definitions(&self, text: &Rope, offset: usize, _: &mut Window, cx: &mut App) -> Outcome<Vec<LocationLink>> {
        let (path, able) = self.able(Ability::Definition, text, cx);
        let at = text.offset_to_position(offset);
        cx.spawn(async move |_| {
            for client in able {
                match client.definitions(&path, at).recv().await {
                    Ok(Ok(links)) if !links.is_empty() => return Ok(links),
                    _ => {}
                }
            }
            Ok(Vec::new())
        })
    }
}

impl CompletionProvider for Helper {
    fn completions(
        &self,
        text: &Rope,
        offset: usize,
        trigger: CompletionContext,
        _: &mut Window,
        cx: &mut App,
    ) -> Outcome<CompletionResponse> {
        let (path, able) = self.able(Ability::Completion, text, cx);
        let at = text.offset_to_position(offset);
        let line = text.slice_line(at.line as usize).to_string();
        let word = word_before(&line, at.character as usize);
        // The editor hands over everything that was typed since the menu was opened.
        let letter = trigger.trigger_character.and_then(|typed| typed.chars().last()).map(String::from);
        cx.spawn(async move |_| {
            for client in able {
                let items = match client.completions(&path, at, letter.as_deref()).recv().await {
                    Ok(Ok(Some(CompletionResponse::Array(items)))) => items,
                    Ok(Ok(Some(CompletionResponse::List(list)))) => list.items,
                    _ => continue,
                };
                let items = fitting(items, &word);
                if !items.is_empty() {
                    return Ok(CompletionResponse::Array(items));
                }
            }
            Ok(CompletionResponse::Array(Vec::new()))
        })
    }

    fn is_completion_trigger(&self, _: usize, new_text: &str, cx: &mut App) -> bool {
        let mut letters = new_text.chars();
        // More than one letter was pasted.
        let (Some(letter), None) = (letters.next(), letters.next()) else { return false };
        if letter.is_alphanumeric() || letter == '_' {
            return true;
        }
        let path = self.path.borrow();
        let languages = self.languages.read(cx);
        languages.clients_of(&path).any(|(_, client)| client.begins_completion(new_text))
    }
}

/// The part of a name that ends at this letter of a line.
fn word_before(line: &str, letters: usize) -> String {
    let before: Vec<char> = line.chars().take(letters).collect();
    let start = before.iter().rposition(|letter| !letter.is_alphanumeric() && *letter != '_').map_or(0, |at| at + 1);
    before[start..].iter().collect()
}

/// How well a name fits what was typed. Smaller is better, and None does not fit.
fn fit(name: &str, typed: &str) -> Option<u8> {
    if name.starts_with(typed) {
        return Some(0);
    }
    let (name, typed) = (name.to_lowercase(), typed.to_lowercase());
    if name.starts_with(&typed) {
        return Some(1);
    }
    if name.contains(&typed) {
        return Some(2);
    }
    let mut left = name.chars();
    typed.chars().all(|letter| left.any(|own| own == letter)).then_some(3)
}

/// Servers may offer everything they know. What fits the typed letters is kept, in the order of the server.
fn fitting(items: Vec<CompletionItem>, typed: &str) -> Vec<CompletionItem> {
    let rank = |item: CompletionItem| {
        let fit = fit(item.filter_text.as_deref().unwrap_or(&item.label).trim_start(), typed)?;
        Some((fit, item))
    };
    let mut fitting: Vec<_> = items.into_iter().filter_map(rank).collect();
    let order = |item: &CompletionItem| item.sort_text.clone().unwrap_or_else(|| item.label.clone());
    fitting.sort_by_cached_key(|(fit, item)| (*fit, order(item)));
    fitting.truncate(MOST_COMPLETIONS);
    fitting.into_iter().map(|(_, item)| item).collect()
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[test]
    fn given_many_completions_when_letters_were_typed_then_only_those_that_fit_are_left_best_first() {
        // Given
        let item = |label: &str, sort: &str| CompletionItem {
            label: label.to_owned(),
            sort_text: Some(sort.to_owned()),
            ..CompletionItem::default()
        };
        let items =
            vec![item("unread", "0"), item("Reader", "1"), item("read_all", "3"), item("read", "2"), item("x", "0")];

        // When
        let fitting = fitting(items, "rea");

        // Then
        let labels: Vec<_> = fitting.iter().map(|item| item.label.as_str()).collect();
        assert_eq!(labels, ["read", "read_all", "Reader", "unread"]);
    }

    #[rstest]
    #[case::after_a_dot("self.fil", 8, "fil")]
    #[case::nothing_yet("self.", 5, "")]
    #[case::wide_letters("\u{1f40b} n\u{e4}m x", 5, "n\u{e4}m")]
    fn given_cursor_when_looking_for_the_word_before_it_then_it_begins_after_the_last_sign(
        #[case] line: &str,
        #[case] letters: usize,
        #[case] expected: &str,
    ) {
        // Given
        let expected = expected.to_owned();

        // When
        let word = word_before(line, letters);

        // Then
        assert_eq!(word, expected);
    }

    #[test]
    fn given_program_in_a_folder_of_the_project_when_looking_for_it_then_only_whole_paths_count() {
        // Given
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("server");
        std::fs::write(&program, "").unwrap();
        std::fs::write(dir.path().join("notes"), "").unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = std::env::join_paths([Path::new("bin"), Path::new("."), dir.path()]).unwrap();

        // When
        let found = [find("server", &path), find("notes", &path), find("Cargo.toml", OsStr::new("."))];

        // Then
        assert_eq!(found, [Some(program), None, None]);
    }

    #[test]
    fn given_two_looks_when_comparing_then_every_file_that_is_different_is_named_once() {
        // Given
        let look = |files: &[(&str, u64)]| files.iter().map(|(path, stamp)| (path.into(), *stamp)).collect();
        let old = look(&[("same", 1), ("changed", 1), ("gone", 1)]);
        let new = look(&[("same", 1), ("changed", 2), ("new", 1)]);

        // When
        let touched = touched(&old, &new);

        // Then
        assert_eq!(touched, [Path::new("changed"), Path::new("gone"), Path::new("new")]);
    }
}
