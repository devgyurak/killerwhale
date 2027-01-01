//! Finds and reads what agents have written down about a conversation. Where it lies and what is in it was taken from Orca,
//! `src/main/ai-vault` and `src/main/native-chat`. Only read, never changed.

use std::cmp::Reverse;
use std::ffi::{OsStr, OsString};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use kw_core::agent::AgentKind;
use kw_core::transcript::{Reader, Record};
use rusqlite::{Connection, OpenFlags, Row};
use serde_json::{Value, json};

/// Pictures are in there, too. Orca takes no longer ones either.
const LONGEST_LINE: u64 = 10 << 20;
/// Older versions of Gemini write everything into one object.
const LONGEST_FILE: u64 = 256 << 20;

type Each<'a> = &'a mut dyn FnMut(Record);

/// It becomes a part of paths.
fn is_name(id: &str) -> bool {
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_');
    !id.is_empty() && id.len() <= 128 && !id.starts_with('-') && id.bytes().all(is_plain)
}

/// Where agents keep their things.
pub(crate) struct Folders<'a> {
    pub home: &'a Path,
    pub variable: &'a dyn Fn(&str) -> Option<OsString>,
}

fn entries(folder: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.path())
}

fn extension_is(path: &Path, extension: &str) -> bool {
    path.extension().is_some_and(|own| own == extension)
}

fn stem(path: &Path) -> &str {
    path.file_stem().and_then(|stem| stem.to_str()).unwrap_or_default()
}

/// Files of Codex are in folders for the year, the month, and the day.
fn below(folder: &Path, depth: usize, is_it: &dyn Fn(&Path) -> bool) -> Option<PathBuf> {
    let all: Vec<_> = entries(folder).collect();
    let here = all.iter().find(|path| is_it(path)).cloned();
    here.or_else(|| all.iter().filter(|_| depth > 0).find_map(|path| below(path, depth - 1, is_it)))
}

/// Subagents of a workflow are in folders of their own.
fn lines_below(folder: &Path, depth: usize) -> Vec<PathBuf> {
    let deeper = |path: PathBuf| match path.is_dir() {
        true if depth > 0 => lines_below(&path, depth - 1),
        false if extension_is(&path, "jsonl") => vec![path],
        _ => Vec::new(),
    };
    entries(folder).flat_map(deeper).collect()
}

/// Is this id in the first lines?
fn names(path: &Path, id: &str) -> bool {
    let mut start = Vec::new();
    let file = std::fs::File::open(path);
    let is_read = file.is_ok_and(|file| file.take(1 << 14).read_to_end(&mut start).is_ok());
    is_read && start.windows(id.len()).any(|part| part == id.as_bytes())
}

impl Folders<'_> {
    fn own(&self, variable: &str, default: &str) -> PathBuf {
        let set = (self.variable)(variable).filter(|folder| !folder.is_empty());
        set.map_or_else(|| self.home.join(default), PathBuf::from)
    }

    pub fn claude(&self) -> PathBuf {
        self.own("CLAUDE_CONFIG_DIR", ".claude")
    }

    fn held_by_claude(&self, id: &str) -> Vec<PathBuf> {
        let line = format!("{id}.jsonl");
        entries(&self.claude().join("projects")).map(|one| one.join(&line)).filter(|path| path.is_file()).collect()
    }

    /// The conversation itself, and then what its subagents have written for themselves.
    fn files(&self, kind: AgentKind, id: &str) -> Vec<PathBuf> {
        let line = format!("{id}.jsonl");
        let (ending, last) = (format!("-{id}"), format!("_{id}"));
        let there = |path: PathBuf| path.is_file().then_some(path);
        let in_each = |folder: PathBuf, name: PathBuf| entries(&folder).find_map(|one| there(one.join(&name)));
        let agent = Path::new("agent-transcripts");
        let found = match kind {
            AgentKind::Claude => {
                // One that goes on in another folder is written there from then on, with all that was said before. What
                // its subagents have written until then stays where it was.
                let all = self.held_by_claude(id);
                let beside = |main: &PathBuf| lines_below(&main.with_extension("").join("subagents"), 3);
                let mut own: Vec<_> = all.iter().flat_map(beside).collect();
                own.sort_by_key(|path| (path.file_name().map(OsStr::to_owned), Reverse(changed_at(path))));
                own.dedup_by(|one, other| one.file_name() == other.file_name());
                return newest(all).into_iter().chain(own).collect();
            }
            AgentKind::Codex => {
                let folder = self.own("CODEX_HOME", ".codex");
                let is_it =
                    |path: &Path| extension_is(path, "jsonl") && (stem(path) == id || stem(path).ends_with(&ending));
                ["sessions", "archived_sessions"].iter().find_map(|name| below(&folder.join(name), 3, &is_it))
            }
            AgentKind::Pi => {
                let folder = self.own("PI_CODING_AGENT_DIR", ".pi/agent").join("sessions");
                below(&folder, 1, &|path| extension_is(path, "jsonl") && stem(path).ends_with(&last))
            }
            AgentKind::Copilot => {
                there(self.own("COPILOT_HOME", ".copilot").join("session-state").join(id).join("events.jsonl"))
            }
            AgentKind::Gemini => {
                let is_it = |path: &Path| {
                    let is_named = stem(path).contains(id.get(..8).unwrap_or(id));
                    is_named && (extension_is(path, "json") || extension_is(path, "jsonl")) && names(path, id)
                };
                entries(&self.home.join(".gemini/tmp")).find_map(|one| below(&one.join("chats"), 0, &is_it))
            }
            AgentKind::Grok => {
                let grok = self.own("GROK_HOME", ".grok");
                let hosts = [
                    grok.join("agent-host/projects"),
                    self.home.join(".grok/agent-host-daemon/projects"),
                    self.home.join(".cursor/projects"),
                ];
                let first = in_each(grok.join("sessions"), Path::new(id).join("chat_history.jsonl"));
                let names = [agent.join(id).join(&line), agent.join(&line)];
                let host = |folder: &PathBuf| names.iter().find_map(|name| in_each(folder.clone(), name.clone()));
                first.or_else(|| hosts.iter().find_map(host))
            }
            AgentKind::Opencode => None,
        };
        found.into_iter().collect()
    }

    fn databases(&self) -> Vec<PathBuf> {
        let folder = self.own("XDG_DATA_HOME", ".local/share").join("opencode");
        if let Some(set) = (self.variable)("OPENCODE_DB").filter(|path| !path.is_empty()) {
            return vec![folder.join(set)];
        }
        let is_it = |path: &PathBuf| extension_is(path, "db") && stem(path).starts_with("opencode");
        let mut all: Vec<_> = entries(&folder).filter(is_it).collect();
        all.sort_by_key(|path| (stem(path) != "opencode", path.clone()));
        all
    }
}

/// Lines that are too long, broken, or not finished yet are left out.
fn read_lines(path: &Path, reader: &mut Reader, each: Each<'_>) -> std::io::Result<()> {
    let mut file = BufReader::new(std::fs::File::open(path)?);
    let mut line = Vec::new();
    loop {
        line.clear();
        if (&mut file).take(LONGEST_LINE).read_until(b'\n', &mut line)? == 0 {
            return Ok(());
        }
        if line.last() != Some(&b'\n') && line.len() as u64 == LONGEST_LINE {
            line.clear();
            file.skip_until(b'\n')?;
        }
        if let Ok(record) = serde_json::from_slice::<Value>(&line) {
            reader.read(&record).into_iter().for_each(&mut *each);
        }
    }
}

fn read_whole(path: &Path, reader: &mut Reader, each: Each<'_>) -> std::io::Result<()> {
    let mut content = Vec::new();
    std::fs::File::open(path)?.take(LONGEST_FILE).read_to_end(&mut content)?;
    let chat: Value = serde_json::from_slice(&content)?;
    let messages = chat.get("messages").and_then(Value::as_array).into_iter().flatten();
    messages.flat_map(|message| reader.read(message)).for_each(each);
    Ok(())
}

/// One row for each message, with the texts of its parts. What it adds to a prompt by itself is marked.
const FIRST_VERSION: &str = "SELECT m.id, m.data, m.time_created, (SELECT group_concat(json_extract(p.data, '$.text'), char(10)) \
     FROM part p WHERE p.message_id = m.id AND json_extract(p.data, '$.type') = 'text' \
     AND NOT coalesce(json_extract(p.data, '$.synthetic'), 0)), NULL FROM message m WHERE m.session_id = ?1 \
     ORDER BY m.time_created, m.id";
const SECOND_VERSION: &str =
    "SELECT id, data, time_created, NULL, type FROM session_message WHERE session_id = ?1 ORDER BY seq";
const PARTS: &str = "SELECT data FROM session_part WHERE message_id = ?1 ORDER BY ordinal";

fn message(row: &Row<'_>) -> rusqlite::Result<Value> {
    let data: String = row.get(1)?;
    let (text, kind): (Option<String>, Option<String>) = (row.get(3)?, row.get(4)?);
    let data: Value = serde_json::from_str(&data).unwrap_or_default();
    Ok(json!({"id": row.get::<_, String>(0)?, "time": row.get::<_, i64>(2)?, "text": text, "type": kind, "data": data}))
}

fn texts(parts: &[Value]) -> Vec<&str> {
    let is_text = |part: &&Value| part["type"] == "text" && part["synthetic"] != true;
    parts.iter().filter(is_text).filter_map(|part| part["text"].as_str()).collect()
}

/// True when the conversation is in this database.
fn read_database(path: &Path, id: &str, reader: &mut Reader, each: Each<'_>) -> rusqlite::Result<bool> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let database = Connection::open_with_flags(path, flags)?;
    database.busy_timeout(std::time::Duration::from_secs(2))?;
    let has = |table: &str| database.table_exists(None, table);
    let mut found = false;
    if has("session_message")? {
        let mut parts = has("session_part")?.then(|| database.prepare(PARTS)).transpose()?;
        let mut messages = database.prepare(SECOND_VERSION)?;
        for message in messages.query_map([id], message)? {
            let mut message = message?;
            let mut content = message["data"]["content"].as_array().cloned().unwrap_or_default();
            if let Some(parts) = parts.as_mut().filter(|_| content.is_empty()) {
                let rows = parts.query_map([message["id"].as_str()], |row| row.get::<_, String>(0))?;
                content = rows.flatten().filter_map(|part| serde_json::from_str(&part).ok()).collect();
            }
            let words = texts(&content).join("\n");
            let words = if words.is_empty() { message["data"]["text"].clone() } else { words.into() };
            message["text"] = words;
            found = true;
            reader.read(&message).into_iter().for_each(&mut *each);
        }
    }
    if !found && has("message")? && has("part")? {
        let mut messages = database.prepare(FIRST_VERSION)?;
        for message in messages.query_map([id], message)? {
            found = true;
            reader.read(&message?).into_iter().for_each(&mut *each);
        }
    }
    Ok(found)
}

fn all_files(folders: &Folders<'_>, kind: AgentKind, id: &str) -> Vec<PathBuf> {
    // Pi calls a conversation by its file.
    let own = Path::new(id);
    if kind == AgentKind::Pi && own.is_absolute() && extension_is(own, "jsonl") && own.is_file() {
        return vec![own.to_path_buf()];
    }
    if is_name(id) { folders.files(kind, id) } else { Vec::new() }
}

/// What Claude Code has to be told to go on with a conversation in `dir`: its id when the only file of it is where Claude
/// Code looks from there, and otherwise the newest file, because the id then finds nothing, an older state, or two. None
/// when there is no such conversation.
pub(crate) fn resumed(folders: &Folders<'_>, id: &str, dir: &Path) -> Option<OsString> {
    if !is_name(id) {
        return None;
    }
    let letter = |letter: char| if letter.is_ascii_alphanumeric() { letter } else { '-' };
    // It takes the real folder. A long name gets another end, and is then told by its file, which works as well.
    let own: String = dir.canonicalize().ok()?.to_string_lossy().chars().map(letter).collect();
    let own = folders.claude().join("projects").join(own).join(format!("{id}.jsonl"));
    let all = folders.held_by_claude(id);
    if all == [own] {
        return Some(id.into());
    }
    newest(all).map(PathBuf::into_os_string)
}

fn newest(files: Vec<PathBuf>) -> Option<PathBuf> {
    files.into_iter().max_by_key(|path| changed_at(path))
}

fn changed_at(path: &Path) -> Option<SystemTime> {
    path.metadata().and_then(|meta| meta.modified()).ok()
}

/// Changes when something is written. None when nothing is there.
pub(crate) fn state(folders: &Folders<'_>, kind: AgentKind, id: &str) -> Option<u64> {
    let files = if kind == AgentKind::Opencode {
        // New messages are beside the database at first.
        let beside = |path: &PathBuf| [path.clone(), path.with_extension("db-wal")];
        folders.databases().iter().flat_map(beside).collect()
    } else {
        all_files(folders, kind, id)
    };
    let mut hasher = DefaultHasher::new();
    let mut found = false;
    for path in files {
        let Ok(file) = path.metadata() else { continue };
        found = true;
        (path, file.len(), file.modified().ok()).hash(&mut hasher);
    }
    found.then(|| hasher.finish())
}

/// Tells everything that is known about a conversation, in its order. `whole` is with what its subagents have used. False
/// when nothing was found.
pub(crate) fn read(
    folders: &Folders<'_>,
    kind: AgentKind,
    id: &str,
    whole: bool,
    each: Each<'_>,
) -> Result<bool, String> {
    if kind == AgentKind::Opencode {
        if !is_name(id) {
            return Ok(false);
        }
        for path in folders.databases() {
            let found = read_database(&path, id, &mut Reader::new(kind), each);
            if found.map_err(|e| format!("cannot read the database of {}: {e}", kind.label()))? {
                return Ok(true);
            }
        }
        return Ok(false);
    }
    let files = all_files(folders, kind, id);
    for (at, path) in files.iter().take(if whole { usize::MAX } else { 1 }).enumerate() {
        if at > 0 {
            each(Record::Opened);
        }
        let mut reader = Reader::new(kind);
        let result = match extension_is(path, "json") {
            true => read_whole(path, &mut reader, each),
            false => read_lines(path, &mut reader, each),
        };
        result.map_err(|e| format!("cannot read what {} has written down: {e}", kind.label()))?;
    }
    Ok(!files.is_empty())
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    const GROK: &str = "{\"type\":\"user\",\"content\":\"mend it\"}\n";
    const CLAUDE: &str = "{\"type\":\"user\",\"message\":{\"content\":\"mend it\"}}\n";
    const CODEX: &str = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"mend it\"}}\n";
    const PI: &str = "{\"type\":\"message\",\"message\":{\"role\":\"user\",\"content\":\"mend it\"}}\n";
    const COPILOT: &str = "{\"type\":\"user.message\",\"data\":{\"content\":\"mend it\"}}\n";
    const GEMINI: &str = "{\"sessionId\":\"talk-1\",\"messages\":[{\"type\":\"user\",\"content\":\"mend it\"}]}";

    fn home(files: &[(&str, &str)]) -> tempfile::TempDir {
        let home = tempfile::tempdir().unwrap();
        for (name, content) in files {
            let path = home.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }
        home
    }

    fn asked(home: &Path, kind: AgentKind, id: &str, whole: bool) -> Vec<Record> {
        let mut records = Vec::new();
        let folders = Folders { home, variable: &|_| None };
        read(&folders, kind, id, whole, &mut |record| records.push(record)).unwrap();
        records
    }

    #[rstest]
    #[case::claude(AgentKind::Claude, ".claude/projects/-w-app/talk-1.jsonl", CLAUDE)]
    #[case::codex(AgentKind::Codex, ".codex/sessions/2026/12/25/rollout-2026-12-25T10-00-00-talk-1.jsonl", CODEX)]
    #[case::codex_put_away(AgentKind::Codex, ".codex/archived_sessions/rollout-x-talk-1.jsonl", CODEX)]
    #[case::pi(AgentKind::Pi, ".pi/agent/sessions/--w-app--/2026_talk-1.jsonl", PI)]
    #[case::copilot(AgentKind::Copilot, ".copilot/session-state/talk-1/events.jsonl", COPILOT)]
    #[case::gemini(AgentKind::Gemini, ".gemini/tmp/app/chats/session-2026-talk-1.json", GEMINI)]
    #[case::grok(AgentKind::Grok, ".grok/sessions/%2Fw/talk-1/chat_history.jsonl", GROK)]
    #[case::grok_of_today(AgentKind::Grok, ".grok/agent-host/projects/w/agent-transcripts/talk-1/talk-1.jsonl", GROK)]
    #[case::grok_that_was_cursor(AgentKind::Grok, ".cursor/projects/w/agent-transcripts/talk-1.jsonl", GROK)]
    fn given_conversation_among_others_when_reading_it_then_it_is_found_where_the_agent_keeps_it(
        #[case] kind: AgentKind,
        #[case] name: &str,
        #[case] content: &str,
    ) {
        // Given
        let other = name.replace("talk-1", "talk-2");
        let home = home(&[(name, content), (&other, &content.replace("mend", "break"))]);

        // When
        let records = asked(home.path(), kind, "talk-1", true);

        // Then
        assert_eq!(records, [Record::Asked("mend it".into())]);
    }

    #[test]
    fn given_conversation_of_pi_that_is_a_file_when_reading_then_only_such_a_file_is_opened() {
        // Given
        let home = home(&[("elsewhere/talk.jsonl", PI), ("elsewhere/secret.txt", PI)]);
        let id = |name: &str| home.path().join(name).display().to_string();

        // When
        let own = asked(home.path(), AgentKind::Pi, &id("elsewhere/talk.jsonl"), false);
        let other = asked(home.path(), AgentKind::Pi, &id("elsewhere/secret.txt"), false);

        // Then
        assert_eq!((own.len(), other.len()), (1, 0));
    }

    #[test]
    fn given_conversation_with_a_subagent_and_broken_lines_when_reading_then_the_rest_is_told() {
        // Given
        let long = format!("{{\"type\":\"user\",\"message\":{{\"content\":\"{}\"}}}}\n", "x".repeat(11 << 20));
        let main = format!("{long}not json\n{CLAUDE}{{\"type\":\"us");
        let answer = r#"{"type":"assistant","isSidechain":true,"message":{"id":"1","usage":{"output_tokens":3}}}"#;
        let files = [
            (".claude/projects/w/talk-1.jsonl", main.as_str()),
            (".claude/projects/w/talk-1/subagents/agent-a.jsonl", answer),
        ];
        let home = home(&files);

        // When
        let alone = asked(home.path(), AgentKind::Claude, "talk-1", false);
        let whole = asked(home.path(), AgentKind::Claude, "talk-1", true);

        // Then
        assert_eq!(alone, [Record::Asked("mend it".into())]);
        assert_eq!((whole.len(), &whole[1]), (3, &Record::Opened));
    }

    #[test]
    fn given_name_that_leaves_the_folder_when_reading_then_nothing_is_opened() {
        // Given
        let home = home(&[(".claude/projects/secret.jsonl", CLAUDE), (".claude/projects/w/a", "")]);

        // When
        let records = asked(home.path(), AgentKind::Claude, "../secret", false);

        // Then
        assert_eq!(records, []);
    }

    const FIRST: &str = r#"
        CREATE TABLE message (id TEXT, session_id TEXT, time_created INTEGER, data TEXT);
        CREATE TABLE part (id TEXT, message_id TEXT, session_id TEXT, data TEXT);
        INSERT INTO message VALUES ('m1', 'talk-1', 1, '{"role":"user"}'), ('m3', 'talk-2', 1, '{"role":"user"}'),
            ('m2', 'talk-1', 2, '{"role":"assistant","modelID":"m","cost":0.5,"tokens":{"input":1,"output":2,"cache":{"read":3}}}');
        INSERT INTO part VALUES ('p1', 'm1', 'talk-1', '{"type":"text","text":"mend it"}'),
            ('p2', 'm1', 'talk-1', '{"type":"text","text":"hidden","synthetic":true}'),
            ('p3', 'm2', 'talk-1', '{"type":"text","text":"done"}'), ('p4', 'm3', 'talk-2', '{"type":"text","text":"x"}');"#;
    const SECOND: &str = r#"
        CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT, seq INTEGER, data TEXT, time_created INTEGER);
        CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER, data TEXT);
        INSERT INTO session_message VALUES ('m2', 'talk-1', 'assistant', 2,
            '{"content":[],"model":{"id":"m"},"cost":0.5,"tokens":{"input":1,"output":2,"cache":{"read":3}}}', 2),
            ('m1', 'talk-1', 'user', 1, '{"text":"mend it"}', 1), ('m3', 'talk-1', 'idle', 3, '{}', 3);
        INSERT INTO session_part VALUES ('m2', 'talk-1', 0, '{"type":"text","text":"done"}');"#;

    #[rstest]
    #[case::first_version(FIRST)]
    #[case::second_version(SECOND)]
    fn given_database_of_opencode_when_reading_then_the_words_and_the_cost_are_told(#[case] schema: &str) {
        // Given
        let home = home(&[(".local/share/opencode/other.txt", "")]);
        let database = Connection::open(home.path().join(".local/share/opencode/opencode.db")).unwrap();
        database.execute_batch(schema).unwrap();

        // When
        let records = asked(home.path(), AgentKind::Opencode, "talk-1", true);

        // Then
        let tokens = kw_core::transcript::Tokens { input: 1, cached: 3, output: 2, ..Default::default() };
        let spend = kw_core::transcript::Spend {
            turn: None,
            key: Some("m2".into()),
            at: Some(2),
            model: Some("m".into()),
            tokens,
            micros: Some(500_000),
            mode: kw_core::transcript::Mode::Usual,
        };
        let said = Record::Said { id: None, text: "done".into() };
        assert_eq!(records, [Record::Asked("mend it".into()), said, Record::Spent(spend)]);
    }
}
