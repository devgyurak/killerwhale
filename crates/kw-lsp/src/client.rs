use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStderr, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use lsp_types::{CompletionResponse, Diagnostic, Hover, LocationLink, Position, TextEdit};
use rustix::process::{Pid, Signal, WaitId, WaitIdOptions};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::PROTOCOL;
use crate::positions::{Direction, Unit, convert, difference, path_of, position, uri_of};
use crate::wire;

/// Messages that wait for a server. One that does not read for so long will not begin to.
const MOST_WAITING: usize = 4096;
/// The same in bytes. A server that takes only whole texts gets one with every letter that is typed.
const MOST_WAITING_BYTES: usize = 64 * 1024 * 1024;
/// Bytes of what a server complains about.
const LAST_WORDS: usize = 2048;
/// Of one file. Nobody reads more of them.
const MOST_PROBLEMS: usize = 1000;
/// How long a server may tidy up.
const GRACE: Duration = Duration::from_secs(2);

/// What to start.
#[derive(Debug, Clone)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<String>,
    /// The folder that the server works in.
    pub root: PathBuf,
    /// Everything the program finds in its environment.
    pub env: Vec<(OsString, OsString)>,
    /// What it is told at the start.
    pub options: Value,
    /// What it hears when it asks for its settings.
    pub settings: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// It answers questions from now on.
    Ready,
    /// Everything that is wrong in this file now, and not only what is new.
    /// `text` is the one that the places belong to.
    Problems { path: PathBuf, text: Arc<str>, items: Vec<Diagnostic> },
    /// What it does right now, such as reading the project.
    Busy(Option<String>),
    /// Nothing comes after this.
    Ended(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Fault {
    /// It has not started yet, has ended, or cannot do that.
    NotOffered,
    /// Another question has taken the place of this one.
    Replaced,
    Refused(String),
}

/// What a server may be able to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ability {
    Hover,
    Definition,
    Completion,
    Format,
}

impl Ability {
    const fn method(self) -> &'static str {
        match self {
            Self::Hover => "textDocument/hover",
            Self::Definition => "textDocument/definition",
            Self::Completion => "textDocument/completion",
            Self::Format => "textDocument/formatting",
        }
    }

    const fn offer(self) -> &'static str {
        match self {
            Self::Hover => "hoverProvider",
            Self::Definition => "definitionProvider",
            Self::Completion => "completionProvider",
            Self::Format => "documentFormattingProvider",
        }
    }
}

/// Ends without a value when the server does.
pub type Answer<T> = async_channel::Receiver<Result<T, Fault>>;

type Done = Box<dyn FnOnce(Result<Value, Fault>) + Send>;
type Hear = Box<dyn Fn(Event) + Send + Sync>;

struct Document {
    language: &'static str,
    version: i32,
    text: Arc<str>,
}

struct Asked {
    /// The file and the kind of the question. A new one of the same kind makes the old one worthless.
    about: (PathBuf, &'static str),
    done: Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Starting,
    Ready,
    Ended,
}

struct State {
    stage: Stage,
    /// None when nothing is sent any more.
    out: Option<SyncSender<Vec<u8>>>,
    /// Bytes that are on their way to it.
    waiting: Arc<AtomicUsize>,
    next: u64,
    asked: HashMap<u64, Asked>,
    documents: HashMap<PathBuf, Document>,
    offers: Value,
    unit: Unit,
    /// It takes the parts that changed, and not only whole texts.
    takes_parts: bool,
    child: Option<Child>,
    /// What it is doing, by its own names for it.
    work: Vec<(String, String)>,
}

struct Shared {
    state: Mutex<State>,
    settings: Value,
    folders: Value,
    hear: Hear,
}

/// A running server. It ends when this is dropped.
pub struct Client {
    shared: Arc<Shared>,
}

fn message(method: &str, params: Value) -> Value {
    json!({"jsonrpc": PROTOCOL, "method": method, "params": params})
}

/// The folders that somebody works in.
fn folders(launch: &Launch) -> Value {
    let name = launch.root.file_name().unwrap_or_default().to_string_lossy();
    json!([{"uri": uri_of(&launch.root), "name": name}])
}

/// What this side understands. Snippets, for example, would be typed as they are.
fn introduction(launch: &Launch) -> Value {
    let texts = json!(["markdown", "plaintext"]);
    json!({
        "processId": std::process::id(),
        "clientInfo": {"name": "killerwhale"},
        "rootUri": uri_of(&launch.root),
        "rootPath": launch.root.to_string_lossy(),
        "workspaceFolders": folders(launch),
        "initializationOptions": launch.options,
        "capabilities": {
            "general": {"positionEncodings": ["utf-32", "utf-16"]},
            "window": {"workDoneProgress": true},
            "workspace": {"configuration": true, "workspaceFolders": true, "didChangeConfiguration": {}},
            "textDocument": {
                "synchronization": {"didSave": true},
                "publishDiagnostics": {"versionSupport": true},
                "hover": {"contentFormat": texts},
                "definition": {"linkSupport": true},
                "formatting": {},
                "completion": {
                    "contextSupport": true,
                    "completionItem": {"snippetSupport": false, "documentationFormat": texts, "deprecatedSupport": true}
                }
            }
        }
    })
}

impl State {
    /// False when the server cannot take it any more.
    fn send(&mut self, message: Value) -> bool {
        let body = message.to_string().into_bytes();
        let size = body.len();
        let before = self.waiting.fetch_add(size, Ordering::Relaxed);
        // A single one always fits.
        let fits = before == 0 || before + size <= MOST_WAITING_BYTES;
        let is_sent = fits && self.out.as_ref().is_some_and(|out| out.try_send(body).is_ok());
        if !is_sent {
            self.give_up();
        }
        is_sent
    }

    /// The writer ends, and with it the input of the server. One that does not end by itself then is made to.
    fn give_up(&mut self) {
        self.out = None;
        if let Some(child) = self.child.take() {
            std::thread::spawn(move || finish(child, GRACE));
        }
    }

    fn ask(&mut self, method: &'static str, params: Value, path: &Path, done: Done) {
        let about = (path.to_path_buf(), method);
        let old = self.asked.iter().find(|(_, asked)| asked.about == about).map(|(id, _)| *id);
        if let Some((id, asked)) = old.and_then(|id| Some((id, self.asked.remove(&id)?))) {
            self.send(message("$/cancelRequest", json!({"id": id})));
            (asked.done)(Err(Fault::Replaced));
        }
        self.next += 1;
        let mut question = message(method, params);
        question["id"] = json!(self.next);
        if self.send(question) {
            self.asked.insert(self.next, Asked { about, done });
        } else {
            done(Err(Fault::NotOffered));
        }
    }

    fn introduce(&mut self, path: &Path) {
        let Some(document) = self.documents.get(path) else { return };
        let item = json!({
            "uri": uri_of(path), "languageId": document.language, "version": document.version, "text": &*document.text,
        });
        self.send(message("textDocument/didOpen", json!({"textDocument": item})));
    }

    fn can(&self, what: Ability) -> bool {
        let offer = self.offers.get(what.offer());
        // An object, or only true.
        self.stage == Stage::Ready && !matches!(offer, None | Some(Value::Null | Value::Bool(false)))
    }

    fn learn(&mut self, result: &Value) {
        let offers = result.get("capabilities").cloned().unwrap_or_default();
        let is_letters = offers.get("positionEncoding").and_then(Value::as_str) == Some("utf-32");
        self.unit = if is_letters { Unit::Letter } else { Unit::Utf16 };
        // Either the number itself, or an object with it.
        let sync = offers.get("textDocumentSync");
        let kind = sync.and_then(|sync| sync.get("change")).or(sync).and_then(Value::as_u64);
        self.takes_parts = kind == Some(2);
        self.offers = offers;
        self.stage = Stage::Ready;
    }
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn receive(&self, mut incoming: Value) {
        let method = incoming.get("method").and_then(Value::as_str).map(str::to_owned);
        let params = incoming.get_mut("params").map(Value::take).unwrap_or_default();
        match (method, incoming.get("id").cloned()) {
            (Some(method), Some(id)) => self.serve(&method, &params, &id),
            (Some(method), None) => self.note(&method, params),
            (None, Some(id)) => {
                // Nobody may wait for it any more.
                let asked = id.as_u64().and_then(|id| self.state().asked.remove(&id));
                if let Some(asked) = asked {
                    let result = match incoming.get("error") {
                        Some(error) => {
                            let text = error.get("message").and_then(Value::as_str).unwrap_or("no reason given");
                            Err(Fault::Refused(text.to_owned()))
                        }
                        None => Ok(incoming.get_mut("result").map(Value::take).unwrap_or_default()),
                    };
                    (asked.done)(result);
                }
            }
            (None, None) => {}
        }
    }

    /// Answers a question of the server.
    fn serve(&self, method: &str, params: &Value, id: &Value) {
        let answer = match method {
            "workspace/configuration" => {
                let items = params.get("items").and_then(Value::as_array).map_or(0, Vec::len);
                Ok(json!(vec![self.settings.clone(); items]))
            }
            "workspace/workspaceFolders" => Ok(self.folders.clone()),
            // Files are only changed by who sits in front of them.
            "workspace/applyEdit" => Ok(json!({"applied": false})),
            "client/registerCapability"
            | "client/unregisterCapability"
            | "window/workDoneProgress/create"
            | "window/showMessageRequest"
            | "workspace/diagnostic/refresh"
            | "workspace/semanticTokens/refresh"
            | "workspace/inlayHint/refresh"
            | "workspace/codeLens/refresh" => Ok(Value::Null),
            _ => Err(json!({"code": -32601, "message": "not supported"})),
        };
        let mut reply = json!({"jsonrpc": PROTOCOL, "id": id});
        match answer {
            Ok(result) => reply["result"] = result,
            Err(error) => reply["error"] = error,
        }
        self.state().send(reply);
    }

    fn note(&self, method: &str, mut params: Value) {
        match method {
            "textDocument/publishDiagnostics" => {
                let Some(path) = params.get("uri").and_then(Value::as_str).and_then(path_of) else { return };
                let text = {
                    let state = self.state();
                    // Problems of files nobody has open are not shown.
                    let Some(document) = state.documents.get(&path) else { return };
                    let version = params.get("version").and_then(Value::as_i64);
                    if version.is_some_and(|version| version != i64::from(document.version)) {
                        return;
                    }
                    let (text, unit) = (document.text.clone(), state.unit);
                    drop(state);
                    convert(&mut params, &text, unit, Direction::ToEditor);
                    text
                };
                let items = params.get_mut("diagnostics").map(Value::take).unwrap_or_default();
                let items = items.as_array().into_iter().flatten().take(MOST_PROBLEMS);
                let items = items.filter_map(Diagnostic::deserialize_from).collect();
                (self.hear)(Event::Problems { path, text, items });
            }
            "$/progress" => {
                let token = params.get("token").map(Value::to_string).unwrap_or_default();
                let value = &params["value"];
                let field = |name: &str| value.get(name).and_then(Value::as_str);
                let mut state = self.state();
                let old = state.work.last().cloned();
                match field("kind") {
                    Some("begin") => state.work.push((token, field("title").unwrap_or("working").to_owned())),
                    Some("end") => state.work.retain(|(own, _)| *own != token),
                    _ => return,
                }
                let new = state.work.last().cloned();
                drop(state);
                if old != new {
                    (self.hear)(Event::Busy(new.map(|(_, title)| title)));
                }
            }
            _ => {}
        }
    }

    /// The server is gone, or has to go. Everybody who waits hears about it.
    fn end(&self, why: &str, grace: Duration) {
        let (child, asked) = {
            let mut state = self.state();
            if state.stage == Stage::Ended && state.child.is_none() {
                return;
            }
            state.stage = Stage::Ended;
            state.out = None;
            (state.child.take(), std::mem::take(&mut state.asked))
        };
        // Whoever waits sees the end of the channel.
        drop(asked);
        let status = child.and_then(|child| finish(child, grace));
        (self.hear)(Event::Ended(status.unwrap_or_else(|| why.to_owned())));
    }
}

/// Waits for the end of a process, or brings it about, together with everything it has started.
fn finish(mut child: Child, grace: Duration) -> Option<String> {
    let until = Instant::now() + grace;
    let pid = Pid::from_child(&child);
    // It is not reaped before its group was ended: until then nobody else can get the number.
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    let has_ended = || rustix::process::waitid(WaitId::Pid(pid), options).is_ok_and(|status| status.is_some());
    while !has_ended() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    let was_ended = has_ended();
    // Fails when only the ended leader is left.
    let _ = rustix::process::kill_process_group(pid, Signal::KILL);
    let status = child.wait().ok()?;
    was_ended.then(|| format!("it ended with {status}"))
}

/// The end of what a program complains about.
struct LastWords {
    words: Arc<Mutex<Vec<u8>>>,
    /// Ends when there is nothing more to come.
    rest: Mutex<Receiver<()>>,
}

impl LastWords {
    /// It has to be read, or the program would wait.
    fn listen(mut errors: ChildStderr) -> Self {
        let (is_open, rest) = sync_channel(0);
        let words = Arc::new(Mutex::new(Vec::new()));
        let own = words.clone();
        std::thread::spawn(move || {
            let mut piece = [0; 1024];
            while let Ok(size @ 1..) = errors.read(&mut piece) {
                let mut words = own.lock().unwrap_or_else(PoisonError::into_inner);
                words.extend_from_slice(&piece[..size]);
                let extra = words.len().saturating_sub(LAST_WORDS);
                words.drain(..extra);
            }
            drop(is_open);
        });
        Self { words, rest: Mutex::new(rest) }
    }

    /// The last line says most often what is missing.
    fn add_to(&self, why: String) -> String {
        // Something it has left behind may keep the pipe open. Then what we have is enough.
        let _ = self.rest.lock().unwrap_or_else(PoisonError::into_inner).recv_timeout(Duration::from_secs(1));
        let words = self.words.lock().unwrap_or_else(PoisonError::into_inner);
        let words = String::from_utf8_lossy(&words);
        match words.lines().map(str::trim).rfind(|line| !line.is_empty()) {
            Some(line) => format!("{why}: {line}"),
            None => why,
        }
    }
}

trait FromValue: Sized {
    fn deserialize_from(value: &Value) -> Option<Self>;
}

impl<T: DeserializeOwned> FromValue for T {
    /// What a server gets wrong is left out, and the rest is still of use.
    fn deserialize_from(value: &Value) -> Option<Self> {
        T::deserialize(value).ok()
    }
}

impl Client {
    /// Starts a server. `hear` is called from another thread and may block it.
    pub fn start(launch: &Launch, hear: impl Fn(Event) + Send + Sync + 'static) -> std::io::Result<Self> {
        let mut command = Command::new(&launch.program);
        command.args(&launch.args).current_dir(&launch.root).env_clear().envs(launch.env.iter().cloned());
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
        let mut child = command.spawn()?;
        let last_words = child.stderr.take().map(LastWords::listen);
        match (child.stdin.take(), child.stdout.take()) {
            (Some(input), Some(output)) => {
                let hear = move |event| {
                    hear(match (event, &last_words) {
                        (Event::Ended(why), Some(words)) => Event::Ended(words.add_to(why)),
                        (event, _) => event,
                    });
                };
                Ok(Self::with(launch, input, BufReader::new(output), Some(child), hear))
            }
            _ => {
                finish(child, Duration::ZERO);
                Err(std::io::Error::other("no pipes to the program"))
            }
        }
    }

    /// Speaks with a server over these streams.
    pub fn with(
        launch: &Launch,
        input: impl Write + Send + 'static,
        output: impl BufRead + Send + 'static,
        child: Option<Child>,
        hear: impl Fn(Event) + Send + Sync + 'static,
    ) -> Self {
        let (out, messages) = sync_channel(MOST_WAITING);
        let waiting = Arc::new(AtomicUsize::new(0));
        let state = State {
            stage: Stage::Starting,
            out: Some(out),
            waiting: waiting.clone(),
            next: 0,
            asked: HashMap::new(),
            documents: HashMap::new(),
            offers: Value::Null,
            unit: Unit::default(),
            takes_parts: false,
            child,
            work: Vec::new(),
        };
        let shared = Arc::new(Shared {
            state: Mutex::new(state),
            settings: launch.settings.clone(),
            folders: folders(launch),
            hear: Box::new(hear),
        });
        let (ready, settings) = (Arc::downgrade(&shared), launch.settings.clone());
        let begin: Done = Box::new(move |result| {
            if let Some(shared) = ready.upgrade() {
                shared.begin(result, settings);
            }
        });
        shared.state().ask("initialize", introduction(launch), Path::new(""), begin);
        std::thread::spawn(move || write_all(input, &messages, &waiting));
        let reader = Arc::downgrade(&shared);
        std::thread::spawn(move || read_all(output, &reader));
        Self { shared }
    }

    /// Shows a file to the server, or a newer text of one that it has.
    pub fn show(&self, path: &Path, language: &'static str, text: &str) {
        let mut guard = self.shared.state();
        let state = &mut *guard;
        let Some(document) = state.documents.get_mut(path) else {
            let document = Document { language, version: 1, text: text.into() };
            state.documents.insert(path.to_path_buf(), document);
            if state.stage == Stage::Ready {
                state.introduce(path);
            }
            return;
        };
        if *document.text == *text {
            return;
        }
        let old = std::mem::replace(&mut document.text, text.into());
        // Before the server is ready, it has seen none of them.
        if state.stage != Stage::Ready {
            return;
        }
        document.version += 1;
        let change = if state.takes_parts {
            let (gone, new) = difference(&old, text);
            let range =
                json!({"start": position(&old, gone.start, state.unit), "end": position(&old, gone.end, state.unit)});
            json!({"range": range, "text": &text[new]})
        } else {
            json!({"text": text})
        };
        let about = json!({"uri": uri_of(path), "version": document.version});
        state.send(message("textDocument/didChange", json!({"textDocument": about, "contentChanges": [change]})));
    }

    /// The file on disk has the text that was shown last.
    pub fn saved(&self, path: &Path) {
        let mut state = self.shared.state();
        if state.stage == Stage::Ready && state.documents.contains_key(path) {
            state.send(message("textDocument/didSave", json!({"textDocument": {"uri": uri_of(path)}})));
        }
    }

    /// Nobody looks at this file any more.
    pub fn close(&self, path: &Path) {
        let mut state = self.shared.state();
        if state.documents.remove(path).is_some() && state.stage == Stage::Ready {
            state.send(message("textDocument/didClose", json!({"textDocument": {"uri": uri_of(path)}})));
        }
    }

    pub fn has_documents(&self) -> bool {
        !self.shared.state().documents.is_empty()
    }

    /// Somebody else has written, made, or deleted these files.
    pub fn changed_on_disk(&self, paths: &[PathBuf]) {
        let mut state = self.shared.state();
        if state.stage != Stage::Ready || paths.is_empty() {
            return;
        }
        // Made, changed, or deleted. A new file cannot be told from a changed one here, and servers read it either way.
        let change = |path: &PathBuf| json!({"uri": uri_of(path), "type": if path.exists() { 2 } else { 3 }});
        let changes: Vec<_> = paths.iter().map(change).collect();
        state.send(message("workspace/didChangeWatchedFiles", json!({"changes": changes})));
    }

    /// Asks about a file that was shown. Positions in the answer are those of the editor when `is_here` says that they
    /// belong to this file.
    fn ask<T: Send + 'static>(
        &self,
        path: &Path,
        what: Ability,
        mut params: Value,
        read: impl FnOnce(Value, &dyn Fn(&mut Value)) -> T + Send + 'static,
    ) -> Answer<T> {
        let (sender, answer) = async_channel::bounded(1);
        let mut state = self.shared.state();
        let Some(document) = state.documents.get(path).filter(|_| state.can(what)) else {
            // There is room for one, and we still have the other end.
            let _ = sender.try_send(Err(Fault::NotOffered));
            return answer;
        };
        let (text, unit) = (document.text.clone(), state.unit);
        convert(&mut params, &text, unit, Direction::ToServer);
        params["textDocument"] = json!({"uri": uri_of(path)});
        let done: Done = Box::new(move |result| {
            let here = |value: &mut Value| convert(value, &text, unit, Direction::ToEditor);
            // Whoever asked may have gone.
            let _ = sender.try_send(result.map(|value| read(value, &here)));
        });
        state.ask(what.method(), params, path, done);
        answer
    }

    pub fn hover(&self, path: &Path, at: Position) -> Answer<Option<Hover>> {
        self.ask(path, Ability::Hover, json!({"position": at}), |mut value, here| {
            here(&mut value);
            Hover::deserialize_from(&value)
        })
    }

    pub fn definitions(&self, path: &Path, at: Position) -> Answer<Vec<LocationLink>> {
        let own = uri_of(path);
        self.ask(path, Ability::Definition, json!({"position": at}), move |value, here| {
            let places = match value {
                Value::Array(places) => places,
                Value::Null => Vec::new(),
                place => vec![place],
            };
            let link = |mut place: Value| {
                // A place, or a link with more about it.
                if place.get("targetUri").is_none() {
                    let (uri, range) = (place["uri"].take(), place["range"].take());
                    place = json!({"targetUri": uri, "targetRange": range, "targetSelectionRange": range});
                }
                if place["targetUri"] == *own {
                    here(&mut place);
                } else if let Some(origin) = place.get_mut("originSelectionRange") {
                    // The text of the other file is not known here. Only letters outside of the basic plane make a
                    // difference.
                    here(origin);
                }
                LocationLink::deserialize_from(&place)
            };
            places.into_iter().filter_map(link).collect()
        })
    }

    pub fn completions(&self, path: &Path, at: Position, trigger: Option<&str>) -> Answer<Option<CompletionResponse>> {
        let context = match trigger.filter(|letter| self.begins_completion(letter)) {
            Some(letter) => json!({"triggerKind": 2, "triggerCharacter": letter}),
            None => json!({"triggerKind": 1}),
        };
        let params = json!({"position": at, "context": context});
        self.ask(path, Ability::Completion, params, |mut value, here| {
            here(&mut value);
            CompletionResponse::deserialize_from(&value)
        })
    }

    /// Does the server want to be asked after this letter, such as a dot?
    pub fn begins_completion(&self, letter: &str) -> bool {
        let state = self.shared.state();
        let letters = state.offers.pointer("/completionProvider/triggerCharacters").and_then(Value::as_array);
        letters.is_some_and(|letters| letters.iter().any(|own| own == letter))
    }

    pub fn format(&self, path: &Path, width: usize, has_tabs: bool) -> Answer<Vec<TextEdit>> {
        let params = json!({"options": {"tabSize": width, "insertSpaces": !has_tabs}});
        self.ask(path, Ability::Format, params, |mut value, here| {
            here(&mut value);
            Vec::<TextEdit>::deserialize_from(&value).unwrap_or_default()
        })
    }

    pub fn can(&self, what: Ability) -> bool {
        self.shared.state().can(what)
    }
}

impl Shared {
    /// Goes on after the answer to the introduction.
    fn begin(&self, result: Result<Value, Fault>, settings: Value) {
        let mut state = self.state();
        match result {
            Ok(result) => {
                state.learn(&result);
                state.send(message("initialized", json!({})));
                if !settings.is_null() {
                    state.send(message("workspace/didChangeConfiguration", json!({"settings": settings})));
                }
                let paths: Vec<_> = state.documents.keys().cloned().collect();
                paths.iter().for_each(|path| state.introduce(path));
                drop(state);
                (self.hear)(Event::Ready);
            }
            // The reader sees the end of the process.
            Err(_) => state.give_up(),
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let mut state = self.shared.state();
        if state.stage == Stage::Ready {
            state.next += 1;
            let mut last = message("shutdown", Value::Null);
            last["id"] = json!(state.next);
            state.send(last);
            state.send(message("exit", Value::Null));
        }
        // The writer still sends what is in the channel.
        state.give_up();
        state.stage = Stage::Ended;
    }
}

fn write_all(mut input: impl Write, messages: &Receiver<Vec<u8>>, waiting: &AtomicUsize) {
    // The input of the server is closed when this ends.
    messages.iter().all(|body| {
        let is_written = wire::write_body(&mut input, &body).is_ok();
        waiting.fetch_sub(body.len(), Ordering::Relaxed);
        is_written
    });
}

fn read_all(mut output: impl BufRead, shared: &Weak<Shared>) {
    let why = loop {
        match wire::read(&mut output) {
            Ok(Some(message)) => match shared.upgrade() {
                Some(shared) => shared.receive(message),
                None => return,
            },
            Ok(None) => break "it has closed its output".to_owned(),
            Err(error) => break format!("it does not speak the protocol: {error}"),
        }
    };
    if let Some(shared) = shared.upgrade() {
        shared.end(&why, Duration::from_millis(500));
    }
}
