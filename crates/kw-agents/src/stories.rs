//! Goes on reading what a subagent has written down. Where that lies was taken from Orca, `src/main/native-chat`, and so
//! was how a file that was replaced is told from one that grew (`transcript-watching`). Only read, never changed.

use std::fs::File;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use kw_core::agent::AgentKind;
use kw_core::story::{Ending, Entry, Member, Message, Place, Story, Teller, verdict};
use rusqlite::{Connection, OptionalExtension, Row};
use serde_json::Value;

use crate::transcripts::{Folders, entries, is_name, lines_below, opened, stem};

/// Longer ones are left out. Source: Orca, `transcript-tail-reader.ts`.
const LONGEST_LINE: u64 = 2 << 20;
/// Read in one go. Whoever wants more asks again.
const PAGE: u64 = 512 << 10;
/// So much of the end is shown of what was there before somebody came.
const RECENT: u64 = 4 << 20;
/// The task is among the first lines. In Codex what it is told about its work comes before, half a million letters at times.
const HEAD: u64 = 2 << 20;
/// Before the place where somebody has stopped. Source: Orca, `transcript-watching`.
const MARK: u64 = 64;
const MESSAGES: u32 = 40;
const RECENT_MESSAGES: u32 = 200;

fn hashed(value: impl Hash) -> u64 {
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

/// Where this subagent writes, when that is a file.
fn file_of(folders: &Folders<'_>, member: &Member) -> Option<PathBuf> {
    let id = member.id.as_str();
    let conversation = member.conversation.as_deref().filter(|conversation| is_name(conversation));
    match member.kind {
        AgentKind::Claude => {
            let name = format!("agent-{id}");
            let of = |project: PathBuf| {
                let all = lines_below(&project.join(conversation?).join("subagents"), 3);
                all.into_iter().find(|path| stem(path) == name)
            };
            entries(&folders.claude().join("projects")).find_map(of)
        }
        AgentKind::Grok => {
            let line = format!("{id}.jsonl");
            let of = |project: PathBuf| {
                let beside = project.join("agent-transcripts").join(conversation?).join("subagents");
                [beside.join(&line), beside.join(id).join(&line)].into_iter().find(|path| path.is_file())
            };
            let beside = folders.grok_hosts().iter().flat_map(|host| entries(host)).find_map(of);
            beside.or_else(|| folders.files(member.kind, id).into_iter().next())
        }
        _ => folders.files(member.kind, id).into_iter().next(),
    }
}

/// What is just before this place.
fn mark(file: &mut File, at: u64) -> std::io::Result<u64> {
    let from = at.saturating_sub(MARK);
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(from))?;
    file.take(at - from).read_to_end(&mut bytes)?;
    Ok(hashed(bytes))
}

/// Calls `each` with the records of whole lines from `start` and where they begin, and returns where the next one does.
/// Stops after `most` bytes, or when `each` returns false.
fn records(file: &mut File, start: u64, most: u64, each: &mut dyn FnMut(u64, Value) -> bool) -> std::io::Result<u64> {
    file.seek(SeekFrom::Start(start))?;
    let mut lines = BufReader::new(file);
    let (mut at, mut line) = (start, Vec::new());
    while at - start < most {
        line.clear();
        let mut read = (&mut lines).take(LONGEST_LINE).read_until(b'\n', &mut line)? as u64;
        let mut is_whole = line.last() == Some(&b'\n');
        if !is_whole && read == LONGEST_LINE {
            line.clear();
            (is_whole, read) = pass(&mut lines, read)?;
        }
        // The rest of it is still to come.
        if !is_whole {
            break;
        }
        let began = at;
        at += read;
        if let Ok(record) = serde_json::from_slice(&line)
            && !each(began, record)
        {
            break;
        }
    }
    Ok(at)
}

/// Goes to the end of a line of which `read` bytes were read. Tells whether it has one, and how long it is.
fn pass(lines: &mut impl BufRead, mut read: u64) -> std::io::Result<(bool, u64)> {
    loop {
        let rest = lines.fill_buf()?;
        if rest.is_empty() {
            return Ok((false, read));
        }
        let end = rest.iter().position(|byte| *byte == b'\n');
        let passed = end.map_or(rest.len(), |end| end + 1);
        lines.consume(passed);
        read += passed as u64;
        if end.is_some() {
            return Ok((true, read));
        }
    }
}

/// The beginning of the first whole line from this place on.
fn next_line(file: &mut File, at: u64) -> std::io::Result<u64> {
    // A line that begins right here is whole.
    let Some(before) = at.checked_sub(1) else { return Ok(0) };
    file.seek(SeekFrom::Start(before))?;
    let (is_there, length) = pass(&mut BufReader::new(&mut *file), 0)?;
    Ok(if is_there { before + length } else { at })
}

/// Nothing else than a file: what is written down cannot be a pipe that nobody writes to, or a link to another place.
fn is_record(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|about| about.is_file())
}

/// When it was written to last. When something else about the file has changed does not count: that happens to many of
/// Claude Code without a change in what they say.
fn nanos(about: &std::fs::Metadata) -> i64 {
    about.mtime().wrapping_mul(1_000_000_000).wrapping_add(about.mtime_nsec())
}

fn read_file(path: &Path, kind: AgentKind, from: Option<Place>) -> std::io::Result<Story> {
    let mut file = File::open(path)?;
    let about = file.metadata()?;
    let source = hashed((path, about.dev(), about.ino()));
    let mut first = None;
    records(&mut file, 0, LONGEST_LINE, &mut |_, record| {
        first = Some(record);
        false
    })?;
    let teller = Teller::new(kind, first.as_ref());
    let mut story = Story::default();
    let changed = nanos(&about);
    // Nothing is ever taken out of it. Nothing was added to one that is as long as before, so another time means that it
    // was written anew.
    let is_rewritten = |from: Place| {
        from.length
            .is_some_and(|length| about.len() < length || (about.len() == length && from.changed != Some(changed)))
    };
    let is_same = match from {
        Some(from) if from.source == source && from.at <= about.len() && !is_rewritten(from) => {
            mark(&mut file, from.at)? == from.mark
        }
        _ => false,
    };
    let start = match from.filter(|_| is_same) {
        Some(from) => from.at,
        None => {
            story.is_anew = from.is_some();
            let recent = about.len().saturating_sub(RECENT);
            let start = if recent == 0 { 0 } else { next_line(&mut file, recent)? };
            let (mut task, mut first, mut is_first) = (None, 0, true);
            // What its agent did before can be of any length, and is not what a fork has done.
            let most = if teller.is_fork() { about.len() } else { HEAD };
            let after = records(&mut file, 0, most, &mut |began, record| {
                let told = if is_first { teller.begin(&record) } else { teller.read(&record) };
                is_first = false;
                task = told.into_iter().find(|entry| matches!(entry, Entry::Asked(_)));
                if task.is_some() && teller.is_fork() {
                    first = began;
                }
                task.is_none()
            })?;
            // A task in what is shown anyway would be there twice. Without one, all of a fork was looked through.
            if start == 0 || (task.is_some() && start < after) {
                first
            } else {
                story.entries.extend(task.into_iter().chain([Entry::LeftOut]));
                start
            }
        }
    };
    let entries = &mut story.entries;
    let mut is_first = start == 0;
    let at = records(&mut file, start, PAGE, &mut |_, record| {
        entries.extend(if is_first { teller.begin(&record) } else { teller.read(&record) });
        is_first = false;
        true
    })?;
    story.has_more = at - start >= PAGE;
    let (changed, length) = (Some(changed), Some(about.len()));
    story.place = Some(Place { source, at, mark: mark(&mut file, at)?, changed, length });
    Ok(story)
}

/// When it was written down. All of them are in the same form and time zone, so they can be compared as texts.
fn time_of(record: &Value) -> Option<&str> {
    record.get("timestamp").and_then(Value::as_str)
}

/// Later than every time that is written down.
const UNKNOWN: &str = "\u{10ffff}";

/// When the subagent has last done something. Claude Code writes down more behind that, such as what it has reminded it of.
fn last_time(path: &Path) -> std::io::Result<Option<String>> {
    let mut file = File::open(path)?;
    let recent = file.metadata()?.len().saturating_sub(LONGEST_LINE);
    let start = if recent == 0 { 0 } else { next_line(&mut file, recent)? };
    let teller = Teller::new(AgentKind::Claude, None);
    let mut last = None;
    records(&mut file, start, LONGEST_LINE, &mut |_, record| {
        let time = time_of(&record).filter(|_| !teller.read(&record).is_empty());
        last = time.map(str::to_owned).or(last.take());
        true
    })?;
    // It ends with something that is too long to be read, and nobody can tell whether a note came after that.
    Ok(last.or((recent > 0).then(|| UNKNOWN.to_owned())))
}

/// How the agent has noted that it ended. Later words count more, because it can go on after an end. `own` is what the
/// subagent has written down itself: when that went on after the note, the note is about an earlier end.
fn noted(folders: &Folders<'_>, member: &Member, own: Option<&Path>) -> std::io::Result<Option<Ending>> {
    let conversation = member.conversation.as_deref().filter(|id| member.kind == AgentKind::Claude && is_name(id));
    let files = conversation.map(|id| folders.files(member.kind, id)).unwrap_or_default();
    let Some(path) = files.into_iter().next().filter(|path| is_record(path)) else {
        return Ok(None);
    };
    let last = own.map(last_time).transpose()?.flatten();
    let is_late = |record: &Value| match (time_of(record), &last) {
        (Some(noted), Some(last)) => noted >= last.as_str(),
        _ => true,
    };
    let finder = memchr::memmem::Finder::new(&member.id);
    // The note can be anywhere in a conversation that went on for long, and only lines with its id are worth reading.
    let last_in = |path: &Path| {
        let (mut lines, mut line, mut ending) = (BufReader::new(File::open(path)?), Vec::new(), None);
        loop {
            line.clear();
            if (&mut lines).take(LONGEST_LINE).read_until(b'\n', &mut line)? == 0 {
                return Ok::<_, std::io::Error>(ending);
            }
            let record = finder.find(&line).and_then(|_| serde_json::from_slice::<Value>(&line).ok());
            ending = record.and_then(|record| verdict(&record, &member.id).filter(|_| is_late(&record))).or(ending);
        }
    };
    // Another subagent may have started it, and has the note then. One that cannot be read has only no note for us.
    if let Ok(Some(ending)) = last_in(&path) {
        return Ok(Some(ending));
    }
    let others = lines_below(&path.with_extension("").join("subagents"), 3);
    for other in others.iter().filter(|other| Some(other.as_path()) != own && is_record(other)) {
        if let Ok(Some(ending)) = last_in(other) {
            return Ok(Some(ending));
        }
    }
    Ok(None)
}

struct Kept {
    /// Where it is in the conversation.
    at: i64,
    id: String,
    message: Message,
}

/// The texts of a database, for each way in which OpenCode has written one. `?1` is the conversation.
struct Questions {
    /// Messages from `?2` on, at most `?3`.
    messages: &'static str,
    /// Of the message `?1`.
    parts: Option<&'static str>,
    /// Where the newest but `?2` is.
    recent: &'static str,
    /// Where the first one of the user is.
    task: &'static str,
    /// Where the last one is that shows that what the subagent wrote before is over. What the user says can wait for that.
    turn: &'static str,
}

/// So much is taken into memory of the parts of several messages, and at most as much again of the last of them.
const MOST_PARTS: usize = 16 << 20;

// Nobody writes as much as two million letters into one part, and pictures are not shown.
const NEW: Questions = Questions {
    messages: "SELECT seq, id, type, iif(length(CAST(data AS BLOB)) <= 2097152, data, '{}') FROM session_message \
        WHERE session_id = ?1 AND seq >= ?2 ORDER BY seq LIMIT ?3",
    parts: Some(
        "SELECT iif(length(CAST(data AS BLOB)) <= 2097152 AND sum(length(CAST(data AS BLOB))) OVER (ORDER BY ordinal) <= 16777216, data, '{}') \
            FROM session_part WHERE message_id = ?1 ORDER BY ordinal",
    ),
    recent: "SELECT seq FROM session_message WHERE session_id = ?1 ORDER BY seq DESC LIMIT 1 OFFSET ?2",
    task: "SELECT min(seq) FROM session_message WHERE session_id = ?1 AND type = 'user'",
    turn: "SELECT max(seq) FROM session_message WHERE session_id = ?1 AND type IN ('assistant', 'idle')",
};
const OLD: Questions = Questions {
    messages: "SELECT rowid, id, coalesce(json_extract(data, '$.role'), ''), iif(length(CAST(data AS BLOB)) <= 2097152, data, '{}') \
        FROM message WHERE session_id = ?1 AND rowid >= ?2 ORDER BY rowid LIMIT ?3",
    parts: Some(
        "SELECT iif(length(CAST(data AS BLOB)) <= 2097152 AND sum(length(CAST(data AS BLOB))) OVER (ORDER BY rowid) <= 16777216, data, '{}') \
            FROM part WHERE message_id = ?1 ORDER BY rowid",
    ),
    recent: "SELECT rowid FROM message WHERE session_id = ?1 ORDER BY rowid DESC LIMIT 1 OFFSET ?2",
    task: "SELECT min(rowid) FROM message WHERE session_id = ?1 AND json_extract(data, '$.role') = 'user'",
    turn: "SELECT max(rowid) FROM message WHERE session_id = ?1 AND json_extract(data, '$.role') = 'assistant'",
};

fn kept(row: &Row<'_>) -> rusqlite::Result<Kept> {
    let data: String = row.get(3)?;
    let data: Value = serde_json::from_str(&data).unwrap_or_default();
    let parts = data.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
    Ok(Kept { at: row.get(0)?, id: row.get(1)?, message: Message { kind: row.get(2)?, data, parts } })
}

fn messages(
    database: &Connection,
    questions: &Questions,
    id: &str,
    from: i64,
    most: u32,
) -> rusqlite::Result<Vec<Kept>> {
    let mut found = database.prepare(questions.messages)?;
    let mut all = found.query_map((id, from, most), kept)?.collect::<rusqlite::Result<Vec<_>>>()?;
    if let Some(parts) = questions.parts {
        let mut parts = database.prepare(parts)?;
        let (mut size, mut read) = (0, 0);
        for one in &mut all {
            // The first was told before, so without a second one nobody would get on.
            if size > MOST_PARTS && read > 1 {
                break;
            }
            read += 1;
            if one.message.parts.is_empty() {
                let rows = parts.query_map([&one.id], |row| row.get::<_, String>(0))?;
                // One that is no text is left out. When the database cannot be read, the message is asked for again.
                let readable = |row: rusqlite::Result<String>| match row {
                    Err(error @ rusqlite::Error::SqliteFailure(..)) => Some(Err(error)),
                    row => row.ok().map(Ok),
                };
                let rows: Vec<_> = rows.filter_map(readable).collect::<rusqlite::Result<_>>()?;
                size += rows.iter().map(String::len).sum::<usize>();
                one.message.parts = rows.iter().filter_map(|part| serde_json::from_str(part).ok()).collect();
            }
        }
        all.truncate(read);
    }
    Ok(all)
}

/// Tells whether the first steps of a message are the ones that were told.
fn digest(steps: &[Vec<Entry>], told: usize) -> i64 {
    let told: Vec<_> = steps.iter().take(told).collect();
    hashed((told.len(), format!("{told:?}"))).cast_signed()
}

/// None when the conversation is not in this database.
fn read_database(path: &Path, id: &str, from: Option<Place>) -> rusqlite::Result<Option<Story>> {
    let database = opened(path)?;
    // All questions are about the same moment.
    let database = database.unchecked_transaction()?;
    let has = |table: &str| database.table_exists(None, table);
    let is_in = |questions: &Questions| -> rusqlite::Result<bool> {
        Ok(!messages(&database, &Questions { parts: None, ..*questions }, id, i64::MIN, 1)?.is_empty())
    };
    let new = Questions { parts: NEW.parts.filter(|_| has("session_part").unwrap_or_default()), ..NEW };
    let questions = if has("session_message")? && is_in(&new)? {
        new
    } else if has("message")? && has("part")? && is_in(&OLD)? {
        OLD
    } else {
        return Ok(None);
    };
    let source = hashed((path, id, questions.messages));
    let mut story = Story::default();
    let mut told = 0;
    let mut start = i64::MIN;
    let mut page = Vec::new();
    if let Some(from) = from.filter(|from| from.source == source) {
        start = from.at.cast_signed();
        page = messages(&database, &questions, id, start, MESSAGES + 1)?;
        told = usize::try_from(from.mark).unwrap_or(usize::MAX);
    }
    let turn: Option<i64> = database.query_row(questions.turn, [id], |row| row.get(0))?;
    let steps_of = |one: &Kept| one.message.told(turn.is_some_and(|turn| one.at < turn));
    // The user can take messages back, and OpenCode can write one anew.
    let is_same = page.first().is_some_and(|first| {
        first.at == start && from.and_then(|from| from.changed) == Some(digest(&steps_of(first).0, told))
    });
    if !is_same {
        story.is_anew = from.is_some();
        (start, told) = (i64::MIN, 0);
        let recent = database.query_row(questions.recent, (id, RECENT_MESSAGES), |row| row.get(0)).optional()?;
        if let Some(recent) = recent {
            start = recent;
            let task: Option<i64> = database.query_row(questions.task, [id], |row| row.get(0))?;
            let task = task
                .filter(|task| *task < start)
                .map(|task| messages(&database, &questions, id, task, 1))
                .transpose()?
                .unwrap_or_default();
            let task = task.iter().flat_map(|task| task.message.told(true).0).flatten();
            let task: Vec<_> = task.take(1).collect();
            let bare = Questions { parts: None, ..questions };
            let before = messages(&database, &bare, id, i64::MIN, 2)?;
            let has_more = before.iter().filter(|one| one.at < start).count() > task.len();
            story.entries.extend(task.into_iter().chain(has_more.then_some(Entry::LeftOut)));
        }
        page = messages(&database, &questions, id, start, MESSAGES + 1)?;
    }
    let (mut place, mut is_whole) = (None, true);
    for (at, one) in page.iter().take(MESSAGES as usize).enumerate() {
        let steps;
        (steps, is_whole) = steps_of(one);
        let before = if at == 0 { told } else { 0 };
        let changed = Some(digest(&steps, steps.len()));
        place = Some(Place { source, at: one.at.cast_unsigned(), mark: steps.len() as u64, changed, length: None });
        story.entries.extend(steps.into_iter().skip(before).flatten());
        if !is_whole {
            break;
        }
    }
    // Behind one that still grows nothing is told, so whoever comes back at once would get the same again.
    let newest: Option<i64> = database.query_row(questions.recent, (id, 0), |row| row.get(0)).optional()?;
    let is_behind = place.is_some_and(|place| newest.is_some_and(|newest| place.at.cast_signed() < newest));
    story.has_more = is_behind && (is_whole || place != from);
    story.place = place;
    Ok(Some(story))
}

pub(crate) fn read(
    folders: &Folders<'_>,
    member: &Member,
    from: Option<Place>,
    asks_end: bool,
) -> Result<Story, String> {
    // It becomes a part of paths.
    if member.unseen().is_some() || !is_name(&member.id) {
        return Ok(Story::default());
    }
    let unread = |error: &dyn std::fmt::Display| {
        format!("cannot read what a subagent of {} has written down: {error}", member.kind.label())
    };
    if member.kind == AgentKind::Opencode {
        let mut failed = None;
        for path in folders.databases() {
            match read_database(&path, &member.id, from) {
                Ok(Some(story)) => return Ok(story),
                Ok(None) => {}
                // It can be in another one.
                Err(error) => failed = failed.or(Some(unread(&error))),
            }
        }
        return failed.map_or_else(|| Ok(Story::default()), Err);
    }
    let path = file_of(folders, member).filter(|path| is_record(path));
    let story = path.as_deref().map(|path| read_file(path, member.kind, from)).transpose();
    let mut story = story.map_err(|e| unread(&e))?.unwrap_or_default();
    if asks_end {
        // What the subagent did is worth showing also when its agent has nothing that can be read.
        story.ending = noted(folders, member, path.as_deref()).unwrap_or_default();
    }
    Ok(story)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use kw_core::id::AgentId;
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    const CHILD: &str = ".claude/projects/-w-app/talk-1/subagents/agent-a1.jsonl";

    fn write(home: &Path, name: &str, content: &str) -> PathBuf {
        let path = home.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        path
    }

    fn append(path: &Path, content: &str) {
        std::fs::OpenOptions::new().append(true).open(path).unwrap().write_all(content.as_bytes()).unwrap();
    }

    fn member(kind: AgentKind, id: &str) -> Member {
        Member { agent: AgentId::new("ag_1"), kind, conversation: Some("talk-1".into()), id: id.into() }
    }

    fn read_as(home: &Path, member: &Member, from: Option<Place>, asks_end: bool) -> Story {
        read(&Folders { home, variable: &|_| None }, member, from, asks_end).unwrap()
    }

    fn read_child(home: &Path, from: Option<Place>) -> Story {
        read_as(home, &member(AgentKind::Claude, "a1"), from, false)
    }

    fn asked(text: &str) -> String {
        json!({"type": "user", "message": {"content": text}}).to_string() + "\n"
    }

    /// Each part of a message says how all of it ended, and this one goes on with a call.
    fn said(text: &str) -> String {
        let message = json!({"stop_reason": "tool_use", "content": [{"type": "text", "text": text}]});
        json!({"type": "assistant", "message": message}).to_string() + "\n"
    }

    fn words(story: &Story) -> Vec<String> {
        let words = |entry: &Entry| match entry {
            Entry::Asked(text) => format!("asked {text}"),
            Entry::Said(text) => format!("said {text}"),
            other => format!("{other:?}"),
        };
        story.entries.iter().map(words).collect()
    }

    const TALK: &str = "{\"type\":\"user\",\"message\":{\"content\":\"find it\"}}\n";
    const CODEX: &str = "{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"find it\"}}\n";
    const GROK: &str = "{\"role\":\"user\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"find it\"}]}}\n";

    #[rstest]
    #[case::claude(AgentKind::Claude, CHILD, TALK)]
    #[case::claude_in_a_workflow(
        AgentKind::Claude,
        ".claude/projects/-w-app/talk-1/subagents/workflows/w1/agent-a1.jsonl",
        TALK
    )]
    #[case::codex(AgentKind::Codex, ".codex/sessions/2026/12/25/rollout-2026-12-25T10-00-00-a1.jsonl", CODEX)]
    #[case::grok(AgentKind::Grok, ".grok/agent-host/projects/w/agent-transcripts/talk-1/subagents/a1.jsonl", GROK)]
    #[case::grok_in_a_folder(
        AgentKind::Grok,
        ".grok/agent-host/projects/w/agent-transcripts/talk-1/subagents/a1/a1.jsonl",
        GROK
    )]
    #[case::grok_as_a_conversation(AgentKind::Grok, ".grok/sessions/%2Fw/a1/chat_history.jsonl", GROK)]
    fn given_subagent_when_reading_then_its_own_record_is_found(
        #[case] kind: AgentKind,
        #[case] name: &str,
        #[case] content: &str,
    ) {
        // Given
        let home = tempfile::tempdir().unwrap();
        write(home.path(), name, content);

        // When
        let story = read_as(home.path(), &member(kind, "a1"), None, false);

        // Then
        assert_eq!((words(&story), story.is_anew, story.has_more), (vec!["asked find it".to_owned()], false, false));
    }

    #[rstest]
    #[case::nothing_there_yet("a1")]
    #[case::way_out_of_the_folder("../../../secret")]
    #[case::beginning_of_another_one("a")]
    fn given_subagent_without_a_record_when_reading_then_nothing_is_found(#[case] id: &str) {
        // Given
        let home = tempfile::tempdir().unwrap();
        write(home.path(), ".claude/projects/-w-app/talk-1/subagents/agent-a12.jsonl", TALK);
        write(home.path(), ".claude/projects/-w-app/secret.jsonl", TALK);

        // When
        let story = read_as(home.path(), &member(AgentKind::Claude, id), None, false);

        // Then
        assert_eq!(story, Story::default());
    }

    #[test]
    fn given_record_that_grows_when_going_on_then_only_whole_new_lines_are_told() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let path = write(home.path(), CHILD, &asked("find it"));
        let first = read_child(home.path(), None);
        let (half, rest) = (said("there"), said("done"));
        append(&path, &half[..20]);

        // When
        let unfinished = read_child(home.path(), first.place);
        append(&path, &half[20..]);
        append(&path, &rest);
        let finished = read_child(home.path(), unfinished.place);
        let nothing = read_child(home.path(), finished.place);

        // Then
        let at = |story: &Story| story.place.map(|place| (place.at, place.mark));
        assert_eq!((words(&unfinished), at(&unfinished)), (vec![], at(&first)));
        assert_eq!(
            (words(&finished), finished.is_anew),
            (vec!["said there".to_owned(), "said done".to_owned()], false)
        );
        assert_eq!((words(&nothing), nothing.place), (vec![], finished.place));
    }

    #[rstest]
    #[case::shorter(&[asked("b")])]
    #[case::as_long_as_before(&[asked("look for it"), said("here")])]
    #[case::longer(&[asked("look for something else"), said("here it is")])]
    fn given_record_that_was_written_anew_when_going_on_then_all_of_it_is_told_again(#[case] new: &[String]) {
        // Given
        let home = tempfile::tempdir().unwrap();
        let path = write(home.path(), CHILD, &(asked("look at it") + &said("there")));
        let first = read_child(home.path(), None);
        std::fs::write(&path, new.concat()).unwrap();

        // When
        let story = read_child(home.path(), first.place);

        // Then
        assert_eq!((story.entries.len(), story.is_anew), (new.len(), true));
    }

    /// What stands right before the place where the reader has stopped is the same.
    #[test]
    fn given_record_whose_beginning_was_changed_in_place_when_going_on_then_all_of_it_is_told_again() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let end = said(&"x".repeat(200));
        let path = write(home.path(), CHILD, &(asked("look at it") + &end));
        let first = read_child(home.path(), None);
        std::fs::write(&path, asked("look at me") + &end).unwrap();
        File::options().write(true).open(&path).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();

        // When
        let story = read_child(home.path(), first.place);

        // Then
        assert_eq!((words(&story)[0].as_str(), story.is_anew), ("asked look at me", true));
    }

    #[rstest]
    #[case::as_long(100)]
    #[case::shorter(60)]
    fn given_record_that_was_written_anew_while_it_was_read_in_pieces_when_going_on_then_all_of_it_is_told_again(
        #[case] times: usize,
    ) {
        // Given
        let home = tempfile::tempdir().unwrap();
        let line = said(&"x".repeat(10_000));
        let path = write(home.path(), CHILD, &(asked("look at it") + &line.repeat(100)));
        let first = read_child(home.path(), None);
        std::fs::write(&path, asked("look at me") + &line.repeat(times)).unwrap();
        File::options().write(true).open(&path).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();

        // When
        let story = read_child(home.path(), first.place);

        // Then
        assert!(first.has_more);
        assert_eq!((words(&story)[0].as_str(), story.is_anew), ("asked look at me", true));
    }

    #[test]
    fn given_fork_with_an_empty_line_first_when_reading_then_it_is_still_known_as_one() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let fork = json!({"type": "fork-context-ref"}).to_string() + "\n";
        let task = asked("<fork-boilerplate>x</fork-boilerplate>\n\nYour directive: find it");
        write(home.path(), CHILD, &("\n".to_owned() + &fork + &said("I send one.") + &task + &said("here")));

        // When
        let story = read_child(home.path(), None);

        // Then
        assert_eq!(words(&story), ["asked find it", "said here"]);
    }

    /// It is not known when that was written down.
    #[test]
    fn given_note_about_an_end_when_the_subagent_ends_with_something_too_long_then_it_does_not_count() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let long = at("09", &said(&"x".repeat(2_500_000)));
        write(home.path(), CHILD, &(at("01", &asked("find it")) + &long));
        write(home.path(), ".claude/projects/-w-app/talk-1.jsonl", &at("05", DONE));

        // When
        let story = read_as(home.path(), &member(AgentKind::Claude, "a1"), None, true);

        // Then
        assert_eq!(story.ending, None);
    }

    #[test]
    fn given_link_in_place_of_the_conversation_when_looking_for_an_end_then_it_is_not_followed() {
        // Given
        let home = tempfile::tempdir().unwrap();
        write(home.path(), CHILD, &asked("find it"));
        let other = write(home.path(), "other.jsonl", DONE);
        std::os::unix::fs::symlink(other, home.path().join(".claude/projects/-w-app/talk-1.jsonl")).unwrap();

        // When
        let story = read_as(home.path(), &member(AgentKind::Claude, "a1"), None, true);

        // Then
        assert_eq!(story.ending, None);
    }

    #[test]
    fn given_conversation_that_cannot_be_read_when_looking_for_an_end_then_the_rest_is_told() {
        // Given
        let home = tempfile::tempdir().unwrap();
        write(home.path(), CHILD, &asked("find it"));
        let talk = write(home.path(), ".claude/projects/-w-app/talk-1.jsonl", DONE);
        std::fs::set_permissions(&talk, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();

        // When
        let story = read_as(home.path(), &member(AgentKind::Claude, "a1"), None, true);

        // Then
        assert_eq!((words(&story), story.ending), (vec!["asked find it".to_owned()], None));
    }

    #[test]
    fn given_conversation_that_cannot_be_read_when_another_subagent_has_the_note_then_the_end_is_known() {
        // Given
        let home = tempfile::tempdir().unwrap();
        write(home.path(), CHILD, &asked("find it"));
        let talk = write(home.path(), ".claude/projects/-w-app/talk-1.jsonl", &asked("mend it"));
        std::fs::set_permissions(&talk, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();
        write(home.path(), ".claude/projects/-w-app/talk-1/subagents/agent-a0.jsonl", DONE);

        // When
        let story = read_as(home.path(), &member(AgentKind::Claude, "a1"), None, true);

        // Then
        assert_eq!(story.ending, Some(Ending::Completed));
    }

    #[test]
    fn given_long_record_when_reading_then_the_task_and_the_end_are_told_in_pieces() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let line = said(&"x".repeat(10_000));
        let content = asked("find it") + &line.repeat(600) + &said("done");
        write(home.path(), CHILD, &content);

        // When
        let first = read_child(home.path(), None);
        let pieces = std::iter::successors(Some(first.clone()), |story| {
            story.has_more.then(|| read_child(home.path(), story.place))
        });
        let pieces: Vec<_> = pieces.collect();

        // Then
        assert_eq!(first.entries[..2], [Entry::Asked("find it".into()), Entry::LeftOut]);
        assert_eq!(pieces.last().unwrap().entries.last(), Some(&Entry::Said("done".into())));
        let told: usize = pieces.iter().map(|piece| piece.entries.len()).sum();
        assert!((400..430).contains(&told), "{told}");
        assert!(pieces.iter().all(|piece| piece.entries.len() < 60));
    }

    #[test]
    fn given_line_that_is_far_too_long_when_reading_then_what_follows_is_told() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let long = said(&"x".repeat(2_500_000));
        write(home.path(), CHILD, &(asked("find it") + &long + "not json\n" + &said("done")));

        // When
        let first = read_child(home.path(), None);
        let second = read_child(home.path(), first.place);

        // Then
        assert_eq!([words(&first), words(&second)].concat(), ["asked find it", "said done"]);
    }

    #[test]
    fn given_subagent_that_was_stopped_when_asking_for_its_end_then_the_last_note_of_its_agent_tells_it() {
        // Given
        let home = tempfile::tempdir().unwrap();
        write(home.path(), CHILD, &asked("find it"));
        let note = |status: &str| {
            asked(&format!(
                "<task-notification>\n<task-id>a1</task-id>\n<status>{status}</status>\n</task-notification>"
            ))
        };
        write(home.path(), ".claude/projects/-w-app/talk-1.jsonl", &(note("completed") + &note("killed")));

        // When
        let (usual, asking) = (
            read_as(home.path(), &member(AgentKind::Claude, "a1"), None, false),
            read_as(home.path(), &member(AgentKind::Claude, "a1"), None, true),
        );

        // Then
        assert_eq!((usual.ending, asking.ending), (None, Some(Ending::Stopped)));
    }

    fn at(time: &str, line: &str) -> String {
        line.replacen('{', &format!("{{\"timestamp\":\"2027-01-02T10:00:{time}.000Z\","), 1)
    }

    const DONE: &str = "{\"toolUseResult\":{\"agentId\":\"a1\",\"status\":\"completed\"}}\n";

    #[rstest]
    #[case::after_all_it_did("09", Some(Ending::Completed))]
    #[case::before_it_went_on("05", None)]
    fn given_note_about_an_end_when_the_subagent_went_on_after_it_then_it_does_not_count(
        #[case] noted: &str,
        #[case] expected: Option<Ending>,
    ) {
        // Given
        let home = tempfile::tempdir().unwrap();
        write(home.path(), CHILD, &(at("01", &asked("find it")) + &at("07", &said("more"))));
        write(home.path(), ".claude/projects/-w-app/talk-1.jsonl", &at(noted, DONE));

        // When
        let story = read_as(home.path(), &member(AgentKind::Claude, "a1"), None, true);

        // Then
        assert_eq!(story.ending, expected);
    }

    /// Claude Code writes more into the file than what the subagent does.
    #[test]
    fn given_note_about_an_end_when_only_reminders_follow_then_it_counts() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let reminder = json!({"type": "attachment", "attachment": {"type": "environment"}}).to_string() + "\n";
        write(home.path(), CHILD, &(at("01", &asked("find it")) + &at("09", &reminder)));
        write(home.path(), ".claude/projects/-w-app/talk-1.jsonl", &at("05", DONE));

        // When
        let story = read_as(home.path(), &member(AgentKind::Claude, "a1"), None, true);

        // Then
        assert_eq!(story.ending, Some(Ending::Completed));
    }

    #[test]
    fn given_subagent_of_a_subagent_when_that_one_noted_how_it_ended_then_it_is_told() {
        // Given
        let home = tempfile::tempdir().unwrap();
        write(home.path(), CHILD, &at("01", &asked("find it")));
        write(home.path(), ".claude/projects/-w-app/talk-1.jsonl", &at("01", &asked("mend it")));
        let note = DONE.replace("completed", "killed");
        write(home.path(), ".claude/projects/-w-app/talk-1/subagents/agent-a0.jsonl", &at("05", &note));

        // When
        let story = read_as(home.path(), &member(AgentKind::Claude, "a1"), None, true);

        // Then
        assert_eq!(story.ending, Some(Ending::Stopped));
    }

    #[test]
    fn given_other_subagent_whose_file_cannot_be_read_when_looking_for_an_end_then_the_rest_is_told() {
        // Given
        let home = tempfile::tempdir().unwrap();
        write(home.path(), CHILD, &asked("find it"));
        write(home.path(), ".claude/projects/-w-app/talk-1.jsonl", &asked("mend it"));
        let other = write(home.path(), ".claude/projects/-w-app/talk-1/subagents/agent-a0.jsonl", DONE);
        std::fs::set_permissions(&other, std::os::unix::fs::PermissionsExt::from_mode(0o000)).unwrap();

        // When
        let story = read_as(home.path(), &member(AgentKind::Claude, "a1"), None, true);

        // Then
        assert_eq!((words(&story), story.ending), (vec!["asked find it".to_owned()], None));
    }

    #[rstest]
    #[case::empty("")]
    #[case::half_a_line("{\"type\":")]
    fn given_record_without_a_whole_line_when_reading_then_nothing_is_said_to_be_left_out(#[case] content: &str) {
        // Given
        let home = tempfile::tempdir().unwrap();
        write(home.path(), CHILD, content);

        // When
        let story = read_child(home.path(), None);

        // Then
        assert_eq!(story.entries, []);
    }

    /// Also when that turn is longer than what is read in one go.
    #[rstest]
    #[case::short(1)]
    #[case::long(70)]
    #[case::longer_than_where_a_task_is_looked_for(230)]
    fn given_fork_when_reading_then_the_last_turn_of_its_agent_is_not_told(#[case] times: usize) {
        // Given
        let home = tempfile::tempdir().unwrap();
        let task = json!({"type": "user", "message": {"content": [
            {"type": "tool_result", "tool_use_id": "t1", "content": "started"},
            {"type": "text", "text": "<fork-boilerplate>x</fork-boilerplate>\n\nYour directive: find it"}]}});
        let all =
            json!({"type": "fork-context-ref"}).to_string() + "\n" + &said(&"I send one.".repeat(900)).repeat(times);
        write(home.path(), CHILD, &(all + &task.to_string() + "\n" + &said("here")));

        // When
        let story = read_child(home.path(), None);

        // Then
        assert_eq!(words(&story), ["asked find it", "said here"]);
    }

    /// The task is missing, or Claude Code words it in another way.
    #[test]
    fn given_long_fork_without_a_task_when_reading_then_only_the_end_is_told() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let fork = json!({"type": "fork-context-ref"}).to_string() + "\n";
        write(home.path(), CHILD, &(fork + &said(&"x".repeat(500_000)).repeat(10)));

        // When
        let story = read_child(home.path(), None);

        // Then
        assert_eq!(story.entries[0], Entry::LeftOut);
    }

    #[rstest]
    #[case::beginning_of_a_line(4, 4)]
    #[case::in_a_line(2, 4)]
    #[case::beginning_of_the_file(0, 0)]
    #[case::last_line_without_an_end(5, 5)]
    fn given_place_in_a_file_when_looking_for_a_whole_line_then_one_that_begins_there_counts(
        #[case] at: u64,
        #[case] expected: u64,
    ) {
        // Given
        let home = tempfile::tempdir().unwrap();
        let mut file = File::open(write(home.path(), "a", "one\ntwo")).unwrap();

        // When
        let found = next_line(&mut file, at).unwrap();

        // Then
        assert_eq!(found, expected);
    }

    #[test]
    fn given_long_record_whose_task_comes_late_when_reading_then_the_task_is_told() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let before = json!({"type": "session_meta", "x": "x".repeat(600_000)}).to_string() + "\n";
        write(home.path(), CHILD, &(before + &asked("find it") + &said(&"x".repeat(500_000)).repeat(9)));

        // When
        let story = read_child(home.path(), None);

        // Then
        assert_eq!(story.entries[..2], [Entry::Asked("find it".into()), Entry::LeftOut]);
    }

    #[test]
    fn given_subagent_without_a_record_when_its_agent_noted_its_end_long_ago_then_that_is_found() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let later = said(&"x".repeat(1_000_000)).repeat(9);
        write(home.path(), ".claude/projects/-w-app/talk-1.jsonl", &(DONE.to_owned() + &later));

        // When
        let story = read_as(home.path(), &member(AgentKind::Claude, "a1"), None, true);

        // Then
        assert_eq!((story.place, story.ending), (None, Some(Ending::Completed)));
    }

    /// Reading a pipe would wait for somebody who writes, and a link could lead to anything.
    #[rstest]
    #[case::pipe("mkfifo", &[])]
    #[case::link("ln", &["-s", "other"])]
    fn given_something_else_than_a_file_when_reading_then_nothing_is_found(
        #[case] program: &str,
        #[case] words: &[&str],
    ) {
        // Given
        let home = tempfile::tempdir().unwrap();
        write(home.path(), ".claude/projects/-w-app/talk-1/subagents/other", TALK);
        let made = std::process::Command::new(program).args(words).arg(home.path().join(CHILD)).status().unwrap();

        // When
        let story = read_child(home.path(), None);

        // Then
        assert!(made.success());
        assert_eq!(story, Story::default());
    }

    #[test]
    fn given_long_first_line_when_the_recent_part_begins_in_it_then_the_task_is_told_once() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let first = json!({"type": "session_meta", "x": "x".repeat(20_000)}).to_string() + "\n";
        let rest = (4 << 20) - 5_000;
        write(home.path(), CHILD, &(first + &asked("find it") + &said(&"y".repeat(rest / 4)).repeat(4)));

        // When
        let story = read_child(home.path(), None);

        // Then
        assert_eq!(story.entries[0], Entry::Asked("find it".into()));
        assert!(!story.entries[1..].iter().any(|entry| matches!(entry, Entry::Asked(_) | Entry::LeftOut)));
    }

    /// As OpenCode writes it today.
    fn database(home: &Path) -> Connection {
        let path = write(home, ".local/share/opencode/opencode.db", "");
        let database = Connection::open(path).unwrap();
        let tables =
            "CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT, type TEXT, seq INTEGER, data TEXT);
            CREATE TABLE session_part (message_id TEXT, session_id TEXT, ordinal INTEGER, data TEXT);";
        database.execute_batch(tables).unwrap();
        database
    }

    fn add(database: &Connection, seq: u32, kind: &str, data: &Value) {
        let row = (format!("m{seq}"), "ses_2", kind, seq, data.to_string());
        database.execute("INSERT OR REPLACE INTO session_message VALUES (?1, ?2, ?3, ?4, ?5)", row).unwrap();
    }

    fn add_part(database: &Connection, seq: u32, ordinal: u32, data: &Value) {
        let row = (format!("m{seq}"), "ses_2", ordinal, data.to_string());
        database.execute("INSERT INTO session_part VALUES (?1, ?2, ?3, ?4)", row).unwrap();
    }

    fn read_session(home: &Path, from: Option<Place>) -> Story {
        read_as(home, &member(AgentKind::Opencode, "ses_2"), from, false)
    }

    #[test]
    fn given_subagent_of_opencode_that_works_when_going_on_then_each_step_is_told_once() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let database = database(home.path());
        let text = |text: &str| json!({"type": "text", "text": text});
        add(&database, 1, "user", &json!({"text": "find it"}));
        add(&database, 2, "assistant", &json!({"time": {"created": 1}}));
        add_part(&database, 2, 0, &text("a"));

        // When
        let first = read_session(home.path(), None);
        add_part(&database, 2, 1, &text("b"));
        let second = read_session(home.path(), first.place);
        add(&database, 2, "assistant", &json!({"time": {"created": 1, "completed": 2}, "finish": "tool-calls"}));
        add(&database, 3, "idle", &json!({"outcome": "succeeded"}));
        let third = read_session(home.path(), second.place);
        let nothing = read_session(home.path(), third.place);

        // Then
        assert_eq!(words(&first), ["asked find it"]);
        assert_eq!(words(&second), ["said a"]);
        assert_eq!(words(&third), ["said b", "Over(Completed)"]);
        assert_eq!((words(&nothing), nothing.is_anew, nothing.place), (vec![], false, third.place));
    }

    #[test]
    fn given_subagent_of_opencode_with_many_messages_when_reading_then_the_task_and_the_newest_are_told() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let database = database(home.path());
        (1..=300).for_each(|seq| add(&database, seq, "user", &json!({"text": seq.to_string()})));

        // When
        let first = read_session(home.path(), None);
        let second = read_session(home.path(), first.place);

        // Then
        assert_eq!(words(&first)[..3], ["asked 1", "LeftOut", "asked 100"]);
        assert_eq!((words(&first).len(), first.has_more), (42, true));
        assert_eq!(words(&second)[0], "asked 140");
    }

    /// OpenCode was ended while a command ran, and the session went on later.
    #[test]
    fn given_call_that_was_cut_off_when_many_messages_follow_then_all_of_them_are_told() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let database = database(home.path());
        add(&database, 1, "user", &json!({"text": "find it"}));
        add(&database, 2, "assistant", &json!({"time": {"created": 1}}));
        add_part(
            &database,
            2,
            0,
            &json!({"type": "tool", "id": "s1", "state": {"status": "running", "input": {"command": "rg"}}}),
        );
        (3..60).for_each(|seq| add(&database, seq, "user", &json!({"text": format!("more {seq}")})));

        // When
        let waiting = read_session(home.path(), None);
        let still = read_session(home.path(), waiting.place);
        add(&database, 60, "idle", &json!({"outcome": "succeeded"}));
        let on = read_session(home.path(), still.place);
        let last = read_session(home.path(), on.place);

        // Then
        assert_eq!((waiting.entries.len(), still.entries.len(), still.has_more), (2, 0, false));
        assert_eq!((on.has_more, last.has_more), (true, false));
        assert_eq!(last.entries.last(), Some(&Entry::Over(Ending::Completed)));
    }

    /// What the user says meanwhile waits for it.
    #[test]
    fn given_message_that_still_grows_when_the_user_has_said_more_then_it_is_told_to_its_end() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let database = database(home.path());
        add(&database, 1, "user", &json!({"text": "find it"}));
        add(&database, 2, "assistant", &json!({"time": {}, "content": [{"type": "text", "text": "I lo"}]}));
        add(&database, 3, "user", &json!({"text": "and that"}));

        // When
        let first = read_session(home.path(), None);
        let whole = json!({"time": {"completed": 2}, "content": [{"type": "text", "text": "I look."}]});
        add(&database, 2, "assistant", &whole);
        let second = read_session(home.path(), first.place);

        // Then
        assert_eq!(
            (words(&first), words(&second)),
            (vec!["asked find it".into()], vec!["said I look.".into(), "asked and that".into()])
        );
    }

    #[test]
    fn given_opencode_with_one_message_more_than_is_shown_when_reading_then_the_task_is_told_once() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let database = database(home.path());
        add(&database, 1, "user", &json!({"text": "find it"}));
        (2..=201).for_each(|seq| add(&database, seq, "compaction", &json!({})));

        // When
        let story = read_session(home.path(), None);

        // Then
        assert_eq!(story.entries[..2], [Entry::Asked("find it".into()), Entry::Summed]);
    }

    /// What OpenCode adds by itself is no task, and is not told.
    #[test]
    fn given_long_opencode_session_without_a_task_when_reading_then_something_is_said_to_be_left_out() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let database = database(home.path());
        (1..=300).for_each(|seq| add(&database, seq, "compaction", &json!({})));

        // When
        let story = read_session(home.path(), None);

        // Then
        assert_eq!(story.entries[..2], [Entry::LeftOut, Entry::Summed]);
    }

    #[test]
    fn given_messages_that_the_user_took_back_when_going_on_then_all_is_told_again() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let database = database(home.path());
        add(&database, 1, "user", &json!({"text": "a"}));
        add(&database, 2, "user", &json!({"text": "b"}));
        let first = read_session(home.path(), None);
        database.execute("DELETE FROM session_message WHERE seq = 2", []).unwrap();

        // When
        let story = read_session(home.path(), first.place);

        // Then
        assert_eq!((words(&story), story.is_anew), (vec!["asked a".to_owned()], true));
    }

    #[rstest]
    #[case::written_anew("UPDATE session_part SET data = '{\"type\":\"text\",\"text\":\"a b\"}' WHERE ordinal = 0", &["asked find it", "said a b", "said b"])]
    #[case::taken_out("DELETE FROM session_part WHERE ordinal = 0", &["asked find it", "said b"])]
    fn given_step_that_was_told_when_opencode_changes_it_then_all_is_told_again(
        #[case] change: &str,
        #[case] expected: &[&str],
    ) {
        // Given
        let home = tempfile::tempdir().unwrap();
        let database = database(home.path());
        add(&database, 1, "user", &json!({"text": "find it"}));
        add(&database, 2, "assistant", &json!({"time": {"created": 1}}));
        ["a", "b", "c"]
            .into_iter()
            .zip(0..)
            .for_each(|(text, at)| add_part(&database, 2, at, &json!({"type": "text", "text": text})));
        let first = read_session(home.path(), None);
        database.execute(change, []).unwrap();

        // When
        let story = read_session(home.path(), first.place);

        // Then
        assert_eq!(words(&first), ["asked find it", "said a", "said b"]);
        assert_eq!((words(&story), story.is_anew), (expected.iter().map(|word| (*word).to_owned()).collect(), true));
    }

    #[test]
    fn given_messages_with_very_much_in_them_when_going_on_then_the_last_one_is_reached() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let database = database(home.path());
        let long = json!({"type": "text", "text": "x".repeat(1_900_000)});
        add(&database, 1, "user", &json!({"text": "find it"}));
        add(&database, 2, "assistant", &json!({"time": {"completed": 1}}));
        (0..8).for_each(|at| add_part(&database, 2, at, &long));
        add(&database, 3, "assistant", &json!({"time": {"completed": 1}}));
        (0..8).for_each(|at| add_part(&database, 3, at, &long));
        add(&database, 4, "user", &json!({"text": "go on"}));

        // When
        let first = read_session(home.path(), None);
        let second = read_session(home.path(), first.place);
        let third = read_session(home.path(), second.place);

        // Then
        assert_eq!((first.entries.len(), first.has_more, third.has_more), (17, true, false));
        assert_eq!([words(&second), words(&third)].concat(), ["asked go on"]);
    }

    /// Opening a pipe waits for somebody who writes to it.
    #[test]
    fn given_pipe_in_place_of_the_database_when_reading_then_nobody_waits_for_it() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let folder = home.path().join(".local/share/opencode");
        std::fs::create_dir_all(&folder).unwrap();
        std::process::Command::new("mkfifo").arg(folder.join("opencode.db")).status().unwrap();

        // When
        let story = read_session(home.path(), None);

        // Then
        assert_eq!(story, Story::default());
    }

    #[test]
    fn given_database_that_cannot_be_read_when_the_session_is_in_another_one_then_it_is_told() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let other = database(home.path());
        add(&other, 1, "user", &json!({"text": "find it"}));
        drop(other);
        let folder = home.path().join(".local/share/opencode");
        std::fs::rename(folder.join("opencode.db"), folder.join("opencode-work.db")).unwrap();
        std::fs::write(folder.join("opencode.db"), "no database at all, and long enough to be one".repeat(30)).unwrap();

        // When
        let story = read_session(home.path(), None);

        // Then
        assert_eq!(words(&story), ["asked find it"]);
    }

    #[test]
    fn given_subagent_of_an_older_opencode_when_reading_then_its_messages_are_told_as_they_were_written() {
        // Given
        let home = tempfile::tempdir().unwrap();
        let path = write(home.path(), ".local/share/opencode/opencode.db", "");
        let database = Connection::open(path).unwrap();
        let rows = r#"CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
            CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, data TEXT);
            INSERT INTO message VALUES ('m1', 'ses_2', 1, '{"role":"user"}'), ('m2', 'ses_2', 2, '{"role":"assistant","finish":"stop","time":{"completed":3}}');
            INSERT INTO part VALUES ('p1', 'm1', '{"type":"text","text":"find it"}'), ('p3', 'm2', '{"type":"text","text":"first"}'),
                ('p2', 'm2', '{"type":"text","text":"done"}');"#;
        database.execute_batch(rows).unwrap();

        // When
        let story = read_session(home.path(), None);

        // Then
        assert_eq!(words(&story), ["asked find it", "said first", "said done", "Over(Completed)"]);
    }
}
