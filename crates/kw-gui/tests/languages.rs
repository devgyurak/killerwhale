//! Language servers behind the editor. The test plays the servers, over real pipes.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::collections::BTreeMap;
use std::io::{BufReader, PipeWriter};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::Entity;
use kw_app::api::{FileAnswer, FileAsk, FileState, FolderState, Look, Reply, Request, Seen};
use kw_core::git::ChangeKind;
use kw_core::languages::Tool;
use kw_core::source_control::{Area, ChangedFile, WorkingTree};
use kw_core::text::{Document, Form};
use kw_core::ui::{EditStyle, Ui};
use kw_gui::editor::FileView;
use kw_gui::languages::{Hear, NotStarted, Starter};
use kw_gui::shell::{RemoveWorktree, RestartServers, ToggleServers};
use kw_lsp::{Client, Launch, wire};
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk_with_tools, facts, selected};
use support::{shot, wait_for};

const ROOT: &str = "/code/shop-fix-login";
const LOGIN: &str = "use crate::session::Session;\n\npub fn redirect(session: &Session) -> String {\n    let next = session.nxt();\n    next.unwrap_or_default()\n}\n";

type Answers = Box<dyn Fn(&'static str, &Value) -> Vec<Value> + Send + Sync>;

/// Plays every program that is installed.
struct Servers {
    installed: Vec<&'static str>,
    answers: Answers,
    /// What each server has heard, with its name.
    heard: Mutex<Vec<(&'static str, Value)>>,
    started: Mutex<Vec<(&'static str, PathBuf)>>,
    ended: Mutex<Vec<&'static str>>,
    /// Ends the output of servers, as if they had crashed.
    outputs: Mutex<Vec<Arc<Mutex<Option<PipeWriter>>>>>,
}

/// The way of the test to a server that the window has started.
struct Played(Arc<Servers>);

impl Servers {
    fn new(
        installed: &[&'static str],
        answers: impl Fn(&'static str, &Value) -> Vec<Value> + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            installed: installed.to_vec(),
            answers: Box::new(answers),
            heard: Mutex::default(),
            started: Mutex::default(),
            ended: Mutex::default(),
            outputs: Mutex::default(),
        })
    }

    fn all(&self, method: &str) -> Vec<Value> {
        let heard = self.heard.lock().unwrap();
        heard.iter().filter(|(_, message)| message["method"] == method).map(|(_, m)| m["params"].clone()).collect()
    }

    fn started(&self) -> Vec<(&'static str, PathBuf)> {
        self.started.lock().unwrap().clone()
    }

    fn ended(&self) -> Vec<&'static str> {
        self.ended.lock().unwrap().clone()
    }

    fn crash(&self) {
        self.outputs.lock().unwrap().iter().for_each(|output| drop(output.lock().unwrap().take()));
    }
}

impl Starter for Played {
    fn start(&self, tool: &'static Tool, root: &Path, hear: Hear) -> Result<Client, NotStarted> {
        let own = self.0.clone();
        if !own.installed.contains(&tool.name) {
            return Err(NotStarted::NotInstalled);
        }
        own.started.lock().unwrap().push((tool.name, root.to_path_buf()));
        let ((input, client_out), (client_in, output)) = (std::io::pipe().unwrap(), std::io::pipe().unwrap());
        let output = Arc::new(Mutex::new(Some(output)));
        own.outputs.lock().unwrap().push(output.clone());
        std::thread::spawn(move || {
            let mut input = BufReader::new(input);
            while let Ok(Some(message)) = wire::read(&mut input) {
                own.heard.lock().unwrap().push((tool.name, message.clone()));
                for answer in (own.answers)(tool.name, &message) {
                    if let Some(output) = output.lock().unwrap().as_mut() {
                        // The window may have gone.
                        let _ = wire::write(output, &answer);
                    }
                }
            }
            own.ended.lock().unwrap().push(tool.name);
        });
        let launch = Launch {
            program: tool.name.into(),
            args: Vec::new(),
            root: root.to_path_buf(),
            env: Vec::new(),
            options: Value::Null,
            settings: Value::Null,
        };
        Ok(Client::with(&launch, client_out, BufReader::new(client_in), None, hear))
    }
}

fn place(line: u32, from: u32, to: u32) -> Value {
    json!({"start": {"line": line, "character": from}, "end": {"line": line, "character": to}})
}

fn reply(question: &Value, result: &Value) -> Vec<Value> {
    vec![json!({"id": question["id"], "result": result})]
}

/// A server for Rust that finds a problem when a file is opened, and can do everything.
fn helpful(_: &'static str, message: &Value) -> Vec<Value> {
    let document = &message["params"]["textDocument"];
    match message["method"].as_str().unwrap_or_default() {
        "initialize" => reply(
            message,
            &json!({"capabilities": {
                "textDocumentSync": 2, "hoverProvider": true, "definitionProvider": true,
                "documentFormattingProvider": true, "completionProvider": {"triggerCharacters": ["."]},
            }}),
        ),
        "textDocument/didOpen" => {
            let unknown = json!({
                "range": place(3, 23, 26), "severity": 1, "source": "rustc", "code": "E0599",
                "message": "no method named `nxt` found for reference `&Session` in the current scope",
            });
            let unused =
                json!({"range": place(0, 4, 27), "severity": 2, "source": "clippy", "message": "unused import"});
            let params =
                json!({"uri": document["uri"], "version": document["version"], "diagnostics": [unknown, unused]});
            vec![json!({"method": "textDocument/publishDiagnostics", "params": params})]
        }
        "textDocument/completion" => reply(
            message,
            &json!([
                {"label": "next", "detail": "fn(&self) -> Option<String>"},
                {"label": "name", "detail": "String"},
                {"label": "id", "detail": "u64"},
            ]),
        ),
        "textDocument/definition" => {
            reply(message, &json!({"uri": format!("file://{ROOT}/src/session.rs"), "range": place(1, 11, 18)}))
        }
        "textDocument/formatting" => reply(message, &json!([{"range": place(1, 0, 0), "newText": "// formatted\n"}])),
        _ => Vec::new(),
    }
}

fn knows_only_libraries(tool: &'static str, message: &Value) -> Vec<Value> {
    if message["method"] == "textDocument/definition" {
        return reply(message, &json!({"uri": "file:///usr/lib/rust/string.rs", "range": place(1, 0, 0)}));
    }
    helpful(tool, message)
}

type Disk = Arc<Mutex<BTreeMap<PathBuf, String>>>;

fn stamp(text: &str) -> u64 {
    text.bytes().fold(7, |sum: u64, byte| sum.wrapping_mul(31).wrapping_add(u64::from(byte)))
}

fn look(disk: &Disk, seen: &Seen) -> FileState {
    let disk = disk.lock().unwrap();
    let Some(text) = disk.get(&seen.path) else { return FileState::Missing };
    if seen.mark == Some(stamp(text)) {
        return FileState::Same;
    }
    let document = Document { text: text.clone(), form: Form::default(), stamp: stamp(text), is_lossy: false };
    FileState::Text { mark: stamp(text), document: Box::new(document) }
}

fn answer(disk: &Disk, ask: &FileAsk) -> FileAnswer {
    match ask {
        FileAsk::Look { folders, files } => FileAnswer::Look {
            folders: folders.iter().map(|_| FolderState::Missing).collect(),
            files: files.iter().map(|seen| look(disk, seen)).collect(),
        },
        FileAsk::Save { path, text, .. } => {
            disk.lock().unwrap().insert(path.clone(), text.clone());
            FileAnswer::Saved { stamp: stamp(text), mark: stamp(text) }
        }
        _ => FileAnswer::Done,
    }
}

/// Every file counts as changed since the last commit.
fn tree(disk: &Disk) -> WorkingTree {
    let file = |(path, text): (&PathBuf, &String)| ChangedFile {
        path: path.clone(),
        original: None,
        area: Area::Changes,
        kind: ChangeKind::Modified,
        conflict: None,
        submodule: None,
        lines: None,
        stamp: stamp(text),
        on_disk: 0,
    };
    WorkingTree { files: disk.lock().unwrap().iter().map(file).collect(), ..WorkingTree::default() }
}

fn desk(ui: Ui, servers: &Arc<Servers>, files: &[(&str, &str)]) -> (Desk, Disk) {
    let files = files.iter().map(|(path, text)| (PathBuf::from(path), (*text).to_owned()));
    let disk: Disk = Arc::new(Mutex::new(files.collect()));
    let own = disk.clone();
    let answers = move |request: &Request| match request {
        Request::Files { ask, .. } => Some(Ok(Reply::Files(answer(&own, ask)))),
        Request::Look { look: Look::Changes, .. } => Some(Ok(Reply::WorkingTree(Box::new(tree(&own))))),
        _ => None,
    };
    let mut desk = desk_with_tools(ui, busy(), answers, Arc::new(Played(servers.clone())));
    desk.opened("se_1");
    (desk, disk)
}

fn rust(servers: &Arc<Servers>) -> (Desk, Entity<FileView>) {
    let files = [("src/login.rs", LOGIN), ("src/session.rs", "\npub struct Session;\n")];
    let (mut desk, _) = desk(selected("ws_2"), servers, &files);
    let view = open(&mut desk, "src/login.rs");
    (desk, view)
}

fn open(desk: &mut Desk, path: &str) -> Entity<FileView> {
    let shell = desk.shell();
    let view = desk.cx.update_window(desk.window.into(), |_, window, cx| {
        shell.update(cx, |shell, cx| {
            shell.open_file(path.into(), true, None, window, cx);
            shell.file_shown(window, cx).unwrap()
        })
    });
    let view = view.unwrap();
    wait_for(&mut desk.cx, path, |cx| view.read_with(cx, |view, _| !view.is_loading()));
    view
}

fn problems(desk: &Desk, view: &Entity<FileView>) -> Vec<(u32, u32, String)> {
    view.read_with(&desk.cx, |view, _| {
        let own = view.problems();
        own.map(|own| (own.range.start.line, own.range.start.character, own.message.to_string())).collect()
    })
}

fn wait_for_problems(desk: &mut Desk, view: &Entity<FileView>, count: usize) {
    wait_for(&mut desk.cx, "the problems", |cx| view.read_with(cx, |view, _| view.problems().count() == count));
}

fn text(desk: &Desk, view: &Entity<FileView>) -> String {
    view.read_with(&desk.cx, |view, cx| view.editor().unwrap().read(cx).text().to_string())
}

/// Line and letter, counted from 0.
fn cursor(desk: &Desk, view: &Entity<FileView>) -> (u32, u32) {
    let at = view.read_with(&desk.cx, |view, cx| view.editor().unwrap().read(cx).cursor_position());
    (at.line, at.character)
}

/// Time passes again and again, because the next look only begins to wait once the answer to the last one is there.
fn pass_until_message(desk: &mut Desk, servers: &Servers, method: &str) {
    wait_for(&mut desk.cx, method, |cx| {
        // Longer than the pause of a window in the background.
        cx.advance_clock(Duration::from_secs(20));
        !servers.all(method).is_empty()
    });
}

fn wait_for_message(desk: &mut Desk, servers: &Servers, method: &str) {
    wait_for(&mut desk.cx, method, |_| !servers.all(method).is_empty());
}

#[test]
fn given_file_with_problems_when_pressing_the_key_for_the_next_one_then_the_cursor_goes_there_and_around() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], helpful);
    let (mut desk, view) = rust(&servers);
    wait_for_problems(&mut desk, &view, 2);

    // When
    desk.press("f8", "f8");
    let first = cursor(&desk, &view);
    desk.press("f8", "f8");
    let second = cursor(&desk, &view);
    shot(&mut desk.cx, desk.window.into(), "problems");
    desk.press("f8", "f8");
    let third = cursor(&desk, &view);
    desk.press("shift-f8", "shift-f8");
    let back = cursor(&desk, &view);

    // Then
    assert_eq!([first, second, third, back], [(0, 4), (3, 23), (0, 4), (3, 23)]);
    assert_eq!(servers.started(), [("rust-analyzer", PathBuf::from(ROOT))]);
}

#[test]
fn given_problems_when_somebody_types_before_them_then_they_move_along() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], helpful);
    let (mut desk, view) = rust(&servers);
    wait_for_problems(&mut desk, &view, 2);

    // When
    desk.write("// ");
    desk.pass(200);
    wait_for_message(&mut desk, &servers, "textDocument/didChange");

    // Then
    let places: Vec<_> = problems(&desk, &view).into_iter().map(|(line, at, _)| (line, at)).collect();
    assert_eq!(places, [(0, 7), (3, 23)]);
    let expected = json!([{"range": place(0, 0, 0), "text": "// "}]);
    assert_eq!(servers.all("textDocument/didChange")[0]["contentChanges"], expected);
}

#[test]
fn given_completions_when_typing_letters_then_what_fits_can_be_taken_with_enter() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], helpful);
    let (mut desk, view) = rust(&servers);
    wait_for_problems(&mut desk, &view, 2);
    desk.press("f8", "f8");
    desk.press("f8", "f8");

    // When
    desk.write("ne");
    wait_for_message(&mut desk, &servers, "textDocument/completion");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "completions");
    desk.press("enter", "enter");

    // Then
    assert!(text(&desk, &view).contains("session.nextnxt();"), "{}", text(&desk, &view));
}

#[test]
fn given_name_from_another_file_when_going_to_its_definition_then_that_file_opens_at_the_place() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], helpful);
    let (mut desk, view) = rust(&servers);
    wait_for_problems(&mut desk, &view, 2);

    // When
    desk.press("f12", "f12");
    wait_for(&mut desk.cx, "the other tab", |cx| {
        desk.store.read_with(cx, |store, _| store.layout().unwrap().tabs().count() == 4)
    });
    desk.settle();

    // Then
    let shown = open(&mut desk, "src/session.rs");
    assert_eq!(cursor(&desk, &shown), (1, 11));
}

#[test]
fn given_name_from_a_library_when_going_to_its_definition_then_the_user_hears_where_it_is() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], knows_only_libraries);
    let (mut desk, view) = rust(&servers);
    wait_for_problems(&mut desk, &view, 2);

    // When
    desk.press("f12", "f12");
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the message", |cx| shell.read_with(cx, |shell, _| shell.trouble().is_some()));

    // Then
    let trouble = shell.read_with(&desk.cx, |shell, _| shell.trouble().unwrap().to_string());
    assert_eq!(trouble, "This is defined outside of the workspace: /usr/lib/rust/string.rs");
}

#[test]
fn given_formatter_when_formatting_then_the_text_is_new_but_not_saved() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], helpful);
    let (mut desk, view) = rust(&servers);
    wait_for_problems(&mut desk, &view, 2);

    // When
    desk.press("shift-alt-f", "shift-alt-f");
    wait_for(&mut desk.cx, "the new text", |cx| view.read_with(cx, |view, _| view.is_dirty()));

    // Then
    assert!(text(&desk, &view).starts_with("use crate::session::Session;\n// formatted\n\npub fn"));
}

#[test]
fn given_open_file_when_an_agent_writes_another_one_then_the_server_hears_of_it() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], helpful);
    let (mut desk, disk) = desk(selected("ws_2"), &servers, &[("src/login.rs", LOGIN), ("src/a.rs", "")]);
    let view = open(&mut desk, "src/login.rs");
    wait_for_problems(&mut desk, &view, 2);
    desk.asked("the first look", |request| matches!(request, Request::Look { .. }));
    desk.settle();

    // When
    disk.lock().unwrap().insert("src/a.rs".into(), "fn new() {}\n".to_owned());
    pass_until_message(&mut desk, &servers, "workspace/didChangeWatchedFiles");

    // Then
    let told = servers.all("workspace/didChangeWatchedFiles");
    assert_eq!(told[0]["changes"][0]["uri"], format!("file://{ROOT}/src/a.rs"));
    assert_eq!(told[0]["changes"].as_array().unwrap().len(), 1);
}

#[test]
fn given_edited_file_when_saving_it_then_the_server_hears_the_text_before_the_save() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], helpful);
    let (mut desk, view) = rust(&servers);
    wait_for_problems(&mut desk, &view, 2);

    // When
    desk.write("x");
    desk.press("cmd-s", "ctrl-s");
    wait_for_message(&mut desk, &servers, "textDocument/didSave");

    // Then
    let heard = servers.heard.lock().unwrap();
    let methods: Vec<_> = heard.iter().map(|(_, message)| message["method"].as_str().unwrap()).collect();
    let about_text: Vec<_> = methods.into_iter().filter(|method| method.starts_with("textDocument/did")).collect();
    assert_eq!(about_text, ["textDocument/didOpen", "textDocument/didChange", "textDocument/didSave"]);
}

#[test]
fn given_running_server_when_the_user_does_not_want_any_then_it_ends_and_none_starts() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], helpful);
    let (mut desk, view) = rust(&servers);
    wait_for_problems(&mut desk, &view, 2);

    // When
    desk.does(ToggleServers);
    wait_for(&mut desk.cx, "its end", |_| servers.ended() == ["rust-analyzer"]);
    desk.write("x");
    desk.pass(200);

    // Then
    assert_eq!(problems(&desk, &view), []);
    assert_eq!(servers.started().len(), 1);
}

#[test]
fn given_user_who_wants_no_servers_when_opening_a_file_then_nothing_starts() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], helpful);
    let edit = EditStyle { asks_servers: false, ..EditStyle::default() };
    let (mut desk, _) = desk(Ui { edit, ..selected("ws_2") }, &servers, &[("src/login.rs", LOGIN)]);

    // When
    open(&mut desk, "src/login.rs");
    desk.pass(200);

    // Then
    assert_eq!(servers.started(), []);
}

fn status(desk: &Desk, view: &Entity<FileView>) -> String {
    view.read_with(&desk.cx, |view, cx| view.status(cx).unwrap_or_default().to_string())
}

#[test]
fn given_server_that_crashes_when_typing_on_then_it_starts_again_only_after_a_rest() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], helpful);
    let (mut desk, view) = rust(&servers);
    wait_for_problems(&mut desk, &view, 2);

    // When
    servers.crash();
    wait_for_problems(&mut desk, &view, 0);
    let crashed = status(&desk, &view);
    desk.write("a");
    desk.pass(200);
    let soon = servers.started().len();
    desk.pass(30_000);
    desk.write("b");
    desk.pass(200);
    wait_for_problems(&mut desk, &view, 2);

    // Then
    assert_eq!(crashed, "rust-analyzer: it has closed its output");
    assert_eq!((soon, servers.started().len()), (1, 2));
}

#[test]
fn given_tool_that_is_not_there_when_it_was_installed_then_a_restart_finds_it() {
    // Given
    let servers = Servers::new(&["ruff"], helpful);
    let (mut desk, _) = desk(selected("ws_2"), &servers, &[("a.py", "x\n"), ("a.go", "x\n")]);
    let python = open(&mut desk, "a.py");
    wait_for(&mut desk.cx, "ruff", |cx| python.read_with(cx, |v, cx| v.status(cx).as_deref() == Some("ruff")));
    let go = open(&mut desk, "a.go");

    // When
    wait_for(&mut desk.cx, "go", |cx| {
        go.read_with(cx, |view, cx| view.status(cx).as_deref() == Some("gopls not installed"))
    });
    open(&mut desk, "a.py");
    desk.does(RestartServers);
    wait_for(&mut desk.cx, "the second start", |_| servers.started().len() == 2);

    // Then
    assert_eq!(servers.started().iter().map(|(name, _)| *name).collect::<Vec<_>>(), ["ruff", "ruff"]);
}

#[test]
fn given_files_in_many_languages_when_opening_them_then_the_oldest_servers_make_room() {
    // Given
    let all = ["rust-analyzer", "typescript", "gopls", "clangd", "sourcekit", "bash", "yaml", "html"];
    let servers = Servers::new(&all, helpful);
    let names = ["a.rs", "a.ts", "a.go", "a.c", "a.swift", "a.sh", "a.yaml", "a.html"];
    let (mut desk, _) = desk(selected("ws_2"), &servers, &names.map(|name| (name, "x\n")));

    // When
    let _ = names.map(|name| {
        open(&mut desk, name);
        // Each is used later than the one before.
        desk.pass(100);
    });
    wait_for(&mut desk.cx, "the ends", |_| servers.ended().len() == 2);
    open(&mut desk, "a.rs");
    wait_for(&mut desk.cx, "the first one again", |_| servers.started().len() == 9);

    // Then
    let mut ended = servers.ended();
    ended.truncate(2);
    ended.sort_unstable();
    assert_eq!(ended, ["rust-analyzer", "typescript"]);
}

/// It could still write into the folder while that is deleted.
#[test]
fn given_language_server_when_its_worktree_is_removed_then_it_has_to_end_first() {
    // Given
    let servers = Servers::new(&["rust-analyzer"], helpful);
    let (mut desk, view) = rust(&servers);
    wait_for_problems(&mut desk, &view, 2);
    desk.answers(|request| {
        let is_plan = matches!(request, Request::PlanRemoval { .. });
        is_plan.then(|| Ok(Reply::Plan { facts: Box::new(facts()), blockers: Vec::new() }))
    });

    // When
    desk.does(RemoveWorktree);
    desk.is_asked();
    desk.settle();
    desk.press("enter", "enter");
    wait_for(&mut desk.cx, "its end", |_| servers.ended() == ["rust-analyzer"]);

    // Then
    assert!(desk.daemon.asked(|request| matches!(request, Request::RemoveWorktree { .. })));
}
