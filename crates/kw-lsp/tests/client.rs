//! A client and a server that the test plays, over real pipes. Starting and ending is tested with real processes.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use kw_lsp::{Answer, Client, Event, Fault, Launch};
use lsp_types::Position;
use rstest::rstest;
use serde_json::{Value, json};

const FILE: &str = "/code/shop/a.rs";
const PATIENCE: Duration = Duration::from_secs(30);

struct Server {
    input: BufReader<PipeReader>,
    output: PipeWriter,
}

impl Server {
    fn read(&mut self) -> Value {
        let mut header = String::new();
        self.input.read_line(&mut header).unwrap();
        let length: usize = header.trim().strip_prefix("Content-Length: ").unwrap().parse().unwrap();
        self.input.read_line(&mut header).unwrap();
        let mut body = vec![0; length];
        self.input.read_exact(&mut body).unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    /// The next message, which has to be this one.
    fn hear(&mut self, method: &str) -> Value {
        let message = self.read();
        assert_eq!(message["method"], method, "{message}");
        message
    }

    fn say(&mut self, message: &Value) {
        let body = message.to_string();
        write!(self.output, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }

    fn answer(&mut self, question: &Value, result: &Value) {
        self.say(&json!({"jsonrpc": "2.0", "id": question["id"], "result": result}));
    }
}

fn launch() -> Launch {
    let root = PathBuf::from("/code/shop");
    Launch {
        program: "/bin/sh".into(),
        args: vec![],
        root,
        env: vec![],
        options: Value::Null,
        settings: json!({"a": 1}),
    }
}

fn connect() -> (Client, Server, Receiver<Event>) {
    let ((server_in, client_out), (client_in, server_out)) = (std::io::pipe().unwrap(), std::io::pipe().unwrap());
    let (events, heard) = channel();
    let hear = move |event| drop(events.send(event));
    let client = Client::with(&launch(), client_out, BufReader::new(client_in), None, hear);
    (client, Server { input: BufReader::new(server_in), output: server_out }, heard)
}

/// A server that has introduced itself with these capabilities.
fn ready(offers: &Value) -> (Client, Server, Receiver<Event>) {
    let (client, mut server, events) = connect();
    let question = server.hear("initialize");
    server.answer(&question, &json!({"capabilities": offers}));
    server.hear("initialized");
    server.hear("workspace/didChangeConfiguration");
    assert_eq!(events.recv_timeout(PATIENCE).unwrap(), Event::Ready);
    (client, server, events)
}

fn wait<T>(answer: &Answer<T>) -> Result<T, Fault> {
    let until = Instant::now() + PATIENCE;
    loop {
        match answer.try_recv() {
            Ok(result) => return result,
            Err(_) => assert!(Instant::now() < until, "no answer came"),
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn all() -> Value {
    json!({"textDocumentSync": 2, "hoverProvider": true, "definitionProvider": {}, "completionProvider": {}})
}

#[test]
fn given_file_shown_before_the_server_is_ready_when_it_is_then_it_gets_the_newest_text_once() {
    // Given
    let (client, mut server, _events) = connect();
    client.show(Path::new(FILE), "rust", "one\n");
    client.show(Path::new(FILE), "rust", "two\n");

    // When
    let question = server.hear("initialize");
    server.answer(&question, &json!({"capabilities": all()}));
    server.hear("initialized");
    server.hear("workspace/didChangeConfiguration");
    let shown = server.hear("textDocument/didOpen");

    // Then
    let expected = json!({"uri": "file:///code/shop/a.rs", "languageId": "rust", "version": 1, "text": "two\n"});
    assert_eq!(shown["params"]["textDocument"], expected);
}

#[rstest]
#[case::parts(json!({"textDocumentSync": {"change": 2}}), json!({
    "range": {"start": {"line": 1, "character": 3}, "end": {"line": 1, "character": 3}}, "text": "x"
}))]
#[case::whole_texts(json!({"textDocumentSync": 1}), json!({"text": "a\n\u{1f40b}bxc\n"}))]
fn given_shown_file_when_somebody_types_then_the_server_gets_what_it_takes(
    #[case] offers: Value,
    #[case] expected: Value,
) {
    // Given
    let (client, mut server, _events) = ready(&offers);
    client.show(Path::new(FILE), "rust", "a\n\u{1f40b}bc\n");
    server.hear("textDocument/didOpen");

    // When
    client.show(Path::new(FILE), "rust", "a\n\u{1f40b}bxc\n");
    let change = server.hear("textDocument/didChange");

    // Then
    assert_eq!(change["params"]["contentChanges"], json!([expected]));
    assert_eq!(change["params"]["textDocument"]["version"], 2);
}

#[test]
fn given_problems_when_the_server_reports_them_then_their_places_count_letters() {
    // Given
    let (client, mut server, events) = ready(&all());
    client.show(Path::new(FILE), "rust", "\u{1f40b} x\n");
    server.hear("textDocument/didOpen");
    let range = json!({"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 4}});
    let problems = |version: i64| {
        let items = json!([{"range": range, "message": format!("of {version}")}, {"message": "without a place"}]);
        let params = json!({"uri": "file:///code/shop/a.rs", "version": version, "diagnostics": items});
        json!({"method": "textDocument/publishDiagnostics", "params": params})
    };

    // When
    server.say(&problems(0));
    server.say(&problems(1));
    let heard = events.recv_timeout(PATIENCE).unwrap();

    // Then
    let (path, places) = problems_in(heard);
    assert_eq!(path, Path::new(FILE));
    assert_eq!(places, [(Position::new(0, 2), "of 1".to_owned())]);
    assert!(events.try_recv().is_err());
}

fn problems_in(event: Event) -> (PathBuf, Vec<(Position, String)>) {
    match event {
        Event::Problems { path, items, .. } => {
            (path, items.into_iter().map(|item| (item.range.start, item.message)).collect())
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn given_shown_file_when_it_is_saved_changed_elsewhere_and_closed_then_the_server_hears_each_of_it() {
    // Given
    let (client, mut server, _events) = ready(&all());
    let (file, gone) = (Path::new(FILE), PathBuf::from("/code/shop/gone.rs"));
    client.show(file, "rust", "abc\n");
    server.hear("textDocument/didOpen");
    let was_open = client.has_documents();

    // When
    client.saved(&gone);
    client.saved(file);
    client.changed_on_disk(&[]);
    client.changed_on_disk(&["/".into(), gone.clone()]);
    client.close(&gone);
    client.close(file);
    let heard = ["textDocument/didSave", "workspace/didChangeWatchedFiles", "textDocument/didClose"];
    let heard = heard.map(|method| server.hear(method)["params"].take());

    // Then
    let about = json!({"textDocument": {"uri": "file:///code/shop/a.rs"}});
    let changes = json!([{"uri": "file:///", "type": 2}, {"uri": "file:///code/shop/gone.rs", "type": 3}]);
    assert_eq!(heard, [about.clone(), json!({"changes": changes}), about]);
    assert_eq!((was_open, client.has_documents()), (true, false));
}

/// It is told about the files that are open when it is ready, and about nothing before.
#[test]
fn given_server_that_is_not_ready_when_files_change_then_it_hears_nothing_of_it() {
    // Given
    let (client, mut server, _events) = connect();
    let file = Path::new(FILE);
    client.show(file, "rust", "abc\n");

    // When
    client.saved(file);
    client.changed_on_disk(&[FILE.into()]);
    client.close(file);
    let question = server.hear("initialize");
    server.answer(&question, &json!({"capabilities": all()}));
    client.show(Path::new("/code/shop/b.rs"), "rust", "");

    // Then
    server.hear("initialized");
    server.hear("workspace/didChangeConfiguration");
    let shown = server.hear("textDocument/didOpen");
    assert_eq!(shown["params"]["textDocument"]["uri"], "file:///code/shop/b.rs");
}

#[rstest]
#[case::with_tabs(true, false)]
#[case::with_spaces(false, true)]
fn given_file_when_formatting_then_the_server_knows_how_it_is_indented(#[case] has_tabs: bool, #[case] spaces: bool) {
    // Given
    let (client, mut server, _events) = ready(&json!({"documentFormattingProvider": true}));
    client.show(Path::new(FILE), "rust", "\u{1f40b}  x\n");
    server.hear("textDocument/didOpen");

    // When
    let answer = client.format(Path::new(FILE), 4, has_tabs);
    let question = server.hear("textDocument/formatting");
    let range = json!({"start": {"line": 0, "character": 2}, "end": {"line": 0, "character": 3}});
    server.answer(&question, &json!([{"range": range, "newText": ""}]));

    // Then
    assert_eq!(question["params"]["options"], json!({"tabSize": 4, "insertSpaces": spaces}));
    assert_eq!(wait(&answer).unwrap()[0].range.start, Position::new(0, 1));
}

/// A server refuses to be asked after a letter that it has not named.
#[rstest]
#[case::named(Some("."), json!({"triggerKind": 2, "triggerCharacter": "."}))]
#[case::not_named(Some("x"), json!({"triggerKind": 1}))]
#[case::by_a_key(None, json!({"triggerKind": 1}))]
fn given_typed_letter_when_asking_for_completions_then_it_is_told_only_if_the_server_waits_for_it(
    #[case] typed: Option<&str>,
    #[case] expected: Value,
) {
    // Given
    let (client, mut server, _events) = ready(&json!({"completionProvider": {"triggerCharacters": [":", "."]}}));
    client.show(Path::new(FILE), "rust", "a.\n");
    server.hear("textDocument/didOpen");

    // When
    let _answer = client.completions(Path::new(FILE), Position::new(0, 2), typed);

    // Then
    assert_eq!(server.hear("textDocument/completion")["params"]["context"], expected);
}

#[test]
fn given_running_server_when_the_client_goes_then_it_is_asked_to_end() {
    // Given
    let (client, mut server, _events) = ready(&all());

    // When
    drop(client);

    // Then
    let last = server.hear("shutdown");
    assert!(last["id"].is_u64(), "{last}");
    server.hear("exit");
    assert_eq!(server.input.read(&mut [0]).unwrap(), 0);
}

#[test]
fn given_question_when_a_newer_one_comes_then_the_old_one_is_taken_back() {
    // Given
    let (client, mut server, _events) = ready(&all());
    client.show(Path::new(FILE), "rust", "abc\n");
    server.hear("textDocument/didOpen");

    // When
    let first = client.completions(Path::new(FILE), Position::new(0, 1), None);
    let second = client.completions(Path::new(FILE), Position::new(0, 2), None);
    let old = server.hear("textDocument/completion");
    let cancel = server.hear("$/cancelRequest");
    let new = server.hear("textDocument/completion");
    server.answer(&new, &json!([{"label": "abcd"}]));

    // Then
    assert_eq!(cancel["params"]["id"], old["id"]);
    assert_eq!(wait(&first), Err(Fault::Replaced));
    assert!(wait(&second).unwrap().is_some());
}

#[rstest]
#[case::place(json!({"uri": "file:///code/shop/b.rs", "range": {
    "start": {"line": 4, "character": 1}, "end": {"line": 4, "character": 2}}}), "file:///code/shop/b.rs", (4, 1))]
#[case::link_in_the_same_file(json!([{"targetUri": "file:///code/shop/a.rs",
    "targetRange": {"start": {"line": 0, "character": 2}, "end": {"line": 0, "character": 3}},
    "targetSelectionRange": {"start": {"line": 0, "character": 2}, "end": {"line": 0, "character": 3}}}]),
    "file:///code/shop/a.rs", (0, 1))]
fn given_definition_when_asking_for_it_then_every_form_of_the_answer_is_a_link(
    #[case] result: Value,
    #[case] uri: &str,
    #[case] place: (u32, u32),
) {
    // Given
    let (client, mut server, _events) = ready(&all());
    client.show(Path::new(FILE), "rust", "\u{1f40b}x\n");
    server.hear("textDocument/didOpen");

    // When
    let answer = client.definitions(Path::new(FILE), Position::new(0, 1));
    let question = server.hear("textDocument/definition");
    server.answer(&question, &result);
    let links = wait(&answer).unwrap();

    // Then
    assert_eq!(question["params"]["position"], json!({"line": 0, "character": 2}));
    assert_eq!(links[0].target_uri.as_str(), uri);
    assert_eq!(links[0].target_selection_range.start, Position::new(place.0, place.1));
}

#[test]
fn given_server_with_questions_when_it_asks_then_it_gets_settings_and_an_error_for_the_rest() {
    // Given
    let (_client, mut server, _events) = ready(&all());

    // When
    server.say(&json!({"id": "s1", "method": "workspace/configuration", "params": {"items": [{}, {}]}}));
    server.say(&json!({"id": 7, "method": "something/else"}));
    server.say(&json!({"id": 8, "method": "workspace/workspaceFolders"}));
    let answers = [server.read(), server.read(), server.read()];

    // Then
    assert_eq!((&answers[0]["id"], &answers[0]["result"]), (&json!("s1"), &json!([{"a": 1}, {"a": 1}])));
    assert_eq!((&answers[1]["id"], &answers[1]["error"]["code"]), (&json!(7), &json!(-32601)));
    assert_eq!(answers[2]["result"], json!([{"uri": "file:///code/shop", "name": "shop"}]));
}

#[test]
fn given_server_without_an_ability_when_asking_for_it_then_the_answer_comes_at_once() {
    // Given
    let (client, mut server, _events) = ready(&json!({"hoverProvider": false}));
    client.show(Path::new(FILE), "rust", "abc\n");
    server.hear("textDocument/didOpen");

    // When
    let answer = client.hover(Path::new(FILE), Position::new(0, 0));

    // Then
    assert_eq!(answer.try_recv().unwrap(), Err(Fault::NotOffered));
}

#[test]
fn given_waiting_question_when_the_server_ends_then_nobody_waits_any_more() {
    // Given
    let (client, mut server, events) = ready(&all());
    client.show(Path::new(FILE), "rust", "abc\n");
    let answer = client.hover(Path::new(FILE), Position::new(0, 0));
    server.hear("textDocument/didOpen");
    server.hear("textDocument/hover");

    // When
    drop(server);
    let ended = events.recv_timeout(PATIENCE).unwrap();

    // Then
    assert_eq!(ended, Event::Ended("it has closed its output".to_owned()));
    assert!(answer.recv_blocking().is_err());
}

#[test]
fn given_work_in_progress_when_it_changes_then_only_its_title_is_told() {
    // Given
    let (_client, mut server, events) = ready(&all());
    let progress = |value: Value| json!({"method": "$/progress", "params": {"token": "t", "value": value}});

    // When
    server.say(&progress(json!({"kind": "begin", "title": "Indexing"})));
    server.say(&progress(json!({"kind": "report", "percentage": 5})));
    server.say(&progress(json!({"kind": "end"})));
    let heard = [events.recv_timeout(PATIENCE).unwrap(), events.recv_timeout(PATIENCE).unwrap()];

    // Then
    assert_eq!(heard, [Event::Busy(Some("Indexing".to_owned())), Event::Busy(None)]);
}

/// A program that ignores its input and starts another one. Both write their number into the folder.
fn stubborn(dir: &Path) -> Launch {
    let script = "sleep 1000 & echo $! > child.tmp; mv child.tmp child; wait";
    let env = vec![("PATH".into(), "/usr/bin:/bin".into())];
    Launch { args: vec!["-c".into(), script.into()], root: dir.to_path_buf(), env, ..launch() }
}

/// Answers the introduction, wants whole texts, and never reads again.
const DEAF: &str = r#"
body='{"jsonrpc":"2.0","id":1,"result":{"capabilities":{"textDocumentSync":1}}}'
printf 'Content-Length: %s\r\n\r\n%s' "${#body}" "$body"
sleep 1000
"#;

fn wait_for<T>(what: &str, mut found: impl FnMut() -> Option<T>) -> T {
    let until = Instant::now() + PATIENCE;
    loop {
        if let Some(found) = found() {
            return found;
        }
        assert!(Instant::now() < until, "waited in vain: {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn is_running(pid: i32) -> bool {
    rustix::process::test_kill_process(rustix::process::Pid::from_raw(pid).unwrap()).is_ok()
}

#[test]
fn given_server_that_does_not_listen_when_the_client_goes_then_it_ends_with_all_it_has_started() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let client = Client::start(&stubborn(dir.path()), |_| {}).unwrap();
    let file = dir.path().join("child");
    let child: i32 = wait_for("the child", || std::fs::read_to_string(&file).ok()).trim().parse().unwrap();
    let was_running = is_running(child);

    // When
    drop(client);
    wait_for("its end", || (!is_running(child)).then_some(()));

    // Then
    assert!(was_running);
}

#[test]
fn given_program_that_ends_at_once_when_starting_it_then_its_status_is_told() {
    // Given
    let dir = tempfile::tempdir().unwrap();
    let launch = Launch {
        args: vec!["-c".into(), "echo starting >&2; echo no component >&2; exit 3".into()],
        root: dir.path().to_path_buf(),
        ..launch()
    };
    let (events, heard) = channel();

    // When
    let _client = Client::start(&launch, move |event| drop(events.send(event))).unwrap();
    let ended = heard.recv_timeout(PATIENCE).unwrap();

    // Then
    assert_eq!(ended, Event::Ended("it ended with exit status: 3: no component".to_owned()));
}

#[test]
fn given_program_that_is_not_there_when_starting_it_then_it_is_an_error() {
    // Given
    let launch = Launch { program: "/nowhere/server".into(), root: "/".into(), ..launch() };

    // When
    let client = Client::start(&launch, |_| {});

    // Then
    assert!(client.is_err());
}

#[test]
fn given_server_that_reads_nothing_when_large_texts_pile_up_then_it_is_given_up() {
    // Given
    let (sender, events) = channel();
    let env = vec![("PATH".into(), "/usr/bin:/bin".into())];
    let dir = tempfile::tempdir().unwrap();
    let deaf = Launch { args: vec!["-c".into(), DEAF.into()], root: dir.path().into(), env, ..launch() };
    let client = Client::start(&deaf, move |event| drop(sender.send(event))).unwrap();
    wait_for("its answer", || events.try_iter().find(|event| *event == Event::Ready));
    let text = "x".repeat(4 * 1024 * 1024);
    let file = Path::new("/w/app/a.txt");

    // When
    (0..30).for_each(|number| client.show(file, "text", &format!("{number}{text}")));
    let ended = wait_for("its end", || events.try_iter().find(|event| matches!(event, Event::Ended(_))));

    // Then
    assert!(matches!(ended, Event::Ended(_)));
}
