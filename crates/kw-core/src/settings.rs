//! What the user has chosen, as they can write it down in `settings.toml`.
//!
//! The file belongs to the user: what they wrote stays to the letter, also comments and entries nobody here knows.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use toml_edit::{Array, Document, DocumentMut, Item, Table, TableLike, TomlError, Value};

use crate::agent::AgentKind;
use crate::awake::AwakeMode;
use crate::radar::RadarMode;
use crate::ui::{EditStyle, ReviewStyle, StartsWith, TerminalLook, or_none};
use crate::words::Language;

pub const FILE: &str = "settings.toml";
const HEAD: &str = "# Settings of Seiren. A change counts as soon as the file is saved.\n";
/// How the files of versions before 0.2.0 begin.
const OLD_HEAD: &str = "# Settings of killerwhale. A change counts as soon as the file is saved.\n";
const KEYS: &str = "keys";
/// Problems that are named. Whoever has more has another file there.
const MOST_PROBLEMS: usize = 20;

/// What is done around agents without being asked each time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentCare {
    /// About worktrees that would conflict.
    #[serde(deserialize_with = "or_none")]
    pub watches: RadarMode,
    /// Whether agents go on by themselves when a usage limit is over. None: the user has not chosen, and they do not.
    #[serde(deserialize_with = "or_none")]
    pub goes_on: Option<bool>,
    #[serde(deserialize_with = "or_none")]
    pub awake: AwakeMode,
    /// Whether installed agents get our hooks into their settings, so that they report wherever they are started.
    pub adds_hooks: bool,
}

impl Default for AgentCare {
    fn default() -> Self {
        Self { watches: RadarMode::default(), goes_on: None, awake: AwakeMode::default(), adds_hooks: true }
    }
}

/// How the application is there apart from its window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Presence {
    /// An icon in the menu bar of macOS tells about the agents, also while the window is closed.
    pub menu_bar: bool,
    /// The window asks GitHub by itself whether there is a newer version, and a check by hand may ask, too.
    pub new_versions: bool,
}

impl Default for Presence {
    fn default() -> Self {
        Self { menu_bar: true, new_versions: true }
    }
}

/// What notifications of the system are about. The window shows all of it anyway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoticeKind {
    Permission,
    Question,
    Done,
    Failed,
    Decision,
}

/// Which kinds of notifications are sent.
#[expect(clippy::struct_excessive_bools, reason = "each is a choice of its own")]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Notices {
    pub permission: bool,
    pub question: bool,
    pub done: bool,
    pub failed: bool,
    pub decision: bool,
}

impl Default for Notices {
    fn default() -> Self {
        Self { permission: true, question: true, done: true, failed: true, decision: true }
    }
}

impl Notices {
    pub fn has(&self, kind: NoticeKind) -> bool {
        match kind {
            NoticeKind::Permission => self.permission,
            NoticeKind::Question => self.question,
            NoticeKind::Done => self.done,
            NoticeKind::Failed => self.failed,
            NoticeKind::Decision => self.decision,
        }
    }

    pub fn has_any(&self) -> bool {
        *self != Self { permission: false, question: false, done: false, failed: false, decision: false }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Of the text in the window, in percent, as far as the user has chosen it.
    #[serde(deserialize_with = "or_none")]
    pub text: Option<u16>,
    /// Of the window. None: that of the system.
    #[serde(deserialize_with = "or_none")]
    pub language: Option<Language>,
    /// None: the user has not chosen, and gets a terminal.
    #[serde(deserialize_with = "or_none")]
    pub starts_with: Option<StartsWith>,
    #[serde(deserialize_with = "or_none")]
    pub terminal: TerminalLook,
    #[serde(deserialize_with = "or_none")]
    pub edit: EditStyle,
    #[serde(deserialize_with = "or_none")]
    pub review: ReviewStyle,
    #[serde(deserialize_with = "or_none")]
    pub agents: AgentCare,
    #[serde(deserialize_with = "or_none")]
    pub window: Presence,
    #[serde(deserialize_with = "or_none")]
    pub notifications: Notices,
    /// Shortcuts by command, for those the user has changed. Without one the command has none.
    #[serde(deserialize_with = "or_none")]
    pub keys: BTreeMap<String, Vec<String>>,
}

/// How large the text of the window can be, in percent of the usual size. Terminals have a size of their own.
const TEXT_SIZES: [u16; 6] = [85, 100, 115, 130, 150, 175];
const USUAL_TEXT: u16 = 100;

/// What is wrong in the file, for the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Problem {
    pub line: Option<usize>,
    pub why: String,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.line {
            Some(line) => write!(f, "line {line}: {}", self.why),
            None => f.write_str(&self.why),
        }
    }
}

/// One entry of the file.
struct Entry {
    table: Option<&'static str>,
    name: &'static str,
    wanted: &'static str,
    /// None when it is not in the file unless somebody writes it.
    get: fn(&Settings) -> Option<Value>,
    /// Without a value it is as if nobody had chosen. None when the value is not one it can have.
    set: fn(&mut Settings, Option<&Value>) -> Option<()>,
}

const YES_OR_NO: &str = "true or false";

macro_rules! switch {
    ($table:literal, $name:literal, $($field:ident).+) => {
        Entry {
            table: Some($table),
            name: $name,
            wanted: YES_OR_NO,
            get: |settings| Some(settings.$($field).+.into()),
            set: |settings, value| {
                settings.$($field).+ = match value {
                    Some(value) => value.as_bool()?,
                    None => Settings::default().$($field).+,
                };
                Some(())
            },
        }
    };
}

/// A value, or none where nobody has chosen. The outer None says that it cannot be read.
fn read<T>(value: Option<&Value>, read: impl FnOnce(&Value) -> Option<T>) -> Option<Option<T>> {
    value.map_or(Some(None), |value| read(value).map(Some))
}

fn color(text: &str) -> Option<[u8; 3]> {
    let digits = text.strip_prefix('#').filter(|digits| digits.len() == 6 && digits.is_ascii())?;
    let part = |at: usize| u8::from_str_radix(digits.get(at..at + 2)?, 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

const WATCHES: [(&str, RadarMode); 3] = [("off", RadarMode::Off), ("show", RadarMode::Show), ("tell", RadarMode::Tell)];
const AWAKE: [(&str, AwakeMode); 3] =
    [("off", AwakeMode::Off), ("agents", AwakeMode::Agents), ("always", AwakeMode::Always)];

fn name_of<T: PartialEq>(names: &[(&'static str, T)], wanted: &T) -> Option<Value> {
    names.iter().find(|(_, one)| one == wanted).map(|(name, _)| (*name).into())
}

/// One of the names, or the usual one where nobody has chosen.
fn named<T: Copy + Default>(names: &[(&str, T)], value: Option<&Value>) -> Option<T> {
    let find = |value: &Value| names.iter().find(|(name, _)| value.as_str() == Some(name)).map(|(_, one)| *one);
    read(value, find).map(Option::unwrap_or_default)
}

const ENTRIES: [Entry; 26] = [
    Entry {
        table: None,
        name: "text_size",
        wanted: "a number of percent, such as 115",
        get: |settings| Some(i64::from(settings.text?).into()),
        set: |settings, value| {
            settings.text = read(value, |value| u16::try_from(value.as_integer()?).ok())?;
            Some(())
        },
    },
    Entry {
        table: None,
        name: "language",
        wanted: "\"system\", \"en\", or \"ko\"",
        get: |settings| Some(settings.language?.code().into()),
        set: |settings, value| {
            let value = value.filter(|value| value.as_str() != Some("system"));
            let find = |value: &Value| Language::ALL.into_iter().find(|own| value.as_str() == Some(own.code()));
            settings.language = read(value, find)?;
            Some(())
        },
    },
    Entry {
        table: None,
        name: "start_with",
        wanted: "\"terminal\" or the name of an agent, such as \"claude\"",
        get: |settings| {
            Some(match settings.starts_with? {
                StartsWith::Terminal => "terminal".into(),
                StartsWith::Agent(kind) => kind.id().into(),
            })
        },
        set: |settings, value| {
            settings.starts_with = read(value, |value| match value.as_str()? {
                "terminal" => Some(StartsWith::Terminal),
                id => AgentKind::from_id(id).map(StartsWith::Agent),
            })?;
            Some(())
        },
    },
    Entry {
        table: Some("terminal"),
        name: "background",
        wanted: "a color such as \"#171614\"",
        get: |settings| settings.terminal.background.map(|[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}").into()),
        set: |settings, value| {
            settings.terminal.background = read(value, |value| color(value.as_str()?))?;
            Some(())
        },
    },
    Entry {
        table: Some("terminal"),
        name: "theme",
        wanted: "the name of a theme of Ghostty",
        get: |settings| settings.terminal.theme.as_deref().map(Value::from),
        set: |settings, value| {
            settings.terminal.theme = read(value, |value| Some(value.as_str()?.to_owned()))?;
            Some(())
        },
    },
    Entry {
        table: Some("terminal"),
        name: "larger",
        wanted: "how many points larger the letters are, such as 2 or -1",
        get: |settings| {
            Some(settings.terminal.larger).filter(|larger| *larger != 0).map(|larger| i64::from(larger).into())
        },
        set: |settings, value| {
            settings.terminal.larger = read(value, |value| i8::try_from(value.as_integer()?).ok())?.unwrap_or_default();
            Some(())
        },
    },
    switch!("editor", "wrap", edit.wraps),
    switch!("editor", "save_automatically", edit.saves_alone),
    switch!("editor", "markdown_preview", edit.previews),
    switch!("editor", "web_pictures", edit.web_pictures),
    switch!("editor", "language_servers", edit.asks_servers),
    switch!("changes", "side_by_side", review.is_split),
    switch!("changes", "wrap", review.wraps),
    switch!("changes", "show_whitespace", review.shows_whitespace),
    switch!("changes", "show_classes", review.shows_classes),
    Entry {
        table: Some("agents"),
        name: "watch_conflicts",
        wanted: "\"off\", \"show\", or \"tell\"",
        get: |settings| name_of(&WATCHES, &settings.agents.watches),
        set: |settings, value| {
            settings.agents.watches = named(&WATCHES, value)?;
            Some(())
        },
    },
    Entry {
        table: Some("agents"),
        name: "go_on_after_limit",
        wanted: YES_OR_NO,
        get: |settings| settings.agents.goes_on.map(Value::from),
        set: |settings, value| {
            settings.agents.goes_on = read(value, Value::as_bool)?;
            Some(())
        },
    },
    Entry {
        table: Some("agents"),
        name: "stay_awake",
        wanted: "\"off\", \"agents\", or \"always\"",
        get: |settings| name_of(&AWAKE, &settings.agents.awake),
        set: |settings, value| {
            settings.agents.awake = named(&AWAKE, value)?;
            Some(())
        },
    },
    switch!("agents", "add_hooks", agents.adds_hooks),
    switch!("window", "menu_bar", window.menu_bar),
    switch!("window", "new_versions", window.new_versions),
    switch!("notifications", "permission", notifications.permission),
    switch!("notifications", "question", notifications.question),
    switch!("notifications", "done", notifications.done),
    switch!("notifications", "failed", notifications.failed),
    switch!("notifications", "decision", notifications.decision),
];

fn full_name(table: Option<&str>, name: &str) -> String {
    table.map_or(name.to_owned(), |table| format!("{table}.{name}"))
}

/// Everything the file can have, such as `editor.wrap`. The shortcuts are one of them.
pub fn names() -> Vec<String> {
    ENTRIES.iter().map(|entry| full_name(entry.table, entry.name)).chain([KEYS.to_owned()]).collect()
}

/// One shortcut, or a list of them. An empty list takes them all away.
fn shortcuts(value: &Value) -> Option<Vec<String>> {
    if let Some(one) = value.as_str() {
        return Some(vec![one.to_owned()]);
    }
    value.as_array()?.iter().map(|one| one.as_str().map(str::to_owned)).collect()
}

fn line_of(text: &str, at: Option<usize>) -> Option<usize> {
    Some(text.get(..at?)?.matches('\n').count() + 1)
}

fn unreadable(text: &str, error: &TomlError) -> Problem {
    let why = error.message().lines().next().unwrap_or("it is no TOML").to_owned();
    Problem { line: line_of(text, error.span().map(|span| span.start)), why }
}

impl Settings {
    /// What an older version kept with the window. None when there is nothing to take over.
    pub fn of_window(json: &str) -> Option<Self> {
        let old: Self = serde_json::from_str(json).ok()?;
        (old != Self::default()).then_some(old)
    }

    /// The error is for a file that cannot be read at all. Otherwise everything counts that can be read.
    pub fn read(text: &str) -> Result<(Self, Vec<Problem>), Problem> {
        let document = Document::parse(text).map_err(|e| unreadable(text, &e))?;
        let (mut settings, mut problems) = (Self::default(), Vec::new());
        settings.take(None, document.as_table(), text, &mut problems);
        Ok((settings, problems))
    }

    fn take(&mut self, table: Option<&str>, items: &dyn TableLike, text: &str, problems: &mut Vec<Problem>) {
        for (name, item) in items.iter() {
            let at = items.key(name).and_then(|key| key.span()).or(item.span()).map(|span| span.start);
            // To find a line takes long in a large file, so only the first ones are named.
            let mut wrong = |why: String| match problems.len() {
                0..MOST_PROBLEMS => problems.push(Problem { line: line_of(text, at), why }),
                MOST_PROBLEMS => problems.push(Problem { line: None, why: "there is more that does not count".into() }),
                _ => {}
            };
            let full = full_name(table, name);
            if table == Some(KEYS) {
                match item.as_value().and_then(shortcuts) {
                    Some(own) => drop(self.keys.insert(name.to_owned(), own)),
                    None => wrong(format!("{full} must be a shortcut or a list of them")),
                }
            } else if let Some(entry) = ENTRIES.iter().find(|entry| (entry.table, entry.name) == (table, name)) {
                if item.as_value().and_then(|value| (entry.set)(self, Some(value))).is_none() {
                    wrong(format!("{full} must be {}", entry.wanted));
                }
            } else if table.is_none() && (name == KEYS || ENTRIES.iter().any(|entry| entry.table == Some(name))) {
                match item.as_table_like() {
                    Some(items) => self.take(Some(name), items, text, problems),
                    None => wrong(format!("{name} must be a table")),
                }
            } else {
                wrong(format!("nothing is called {full}"));
            }
        }
    }

    /// One of the sizes there are, also when somebody else has written another one.
    pub fn text_size(&self) -> u16 {
        let wanted = self.text.unwrap_or(USUAL_TEXT);
        TEXT_SIZES.into_iter().min_by_key(|size| size.abs_diff(wanted)).unwrap_or(USUAL_TEXT)
    }

    /// The next size in this direction, or the same at the end.
    pub fn next_text_size(&self, is_larger: bool) -> u16 {
        let now = self.text_size();
        let mut sizes = TEXT_SIZES.into_iter();
        let next = if is_larger { sizes.find(|size| *size > now) } else { sizes.rfind(|size| *size < now) };
        next.unwrap_or(now)
    }

    /// These settings with what differs between two others, so that nobody undoes what somebody else changed.
    #[must_use]
    pub fn with_changes(&self, from: &Self, to: &Self) -> Self {
        let mut new = self.clone();
        for entry in &ENTRIES {
            let value = (entry.get)(to);
            if !is_same((entry.get)(from).as_ref(), value.as_ref()) {
                // A value we made ourselves is one it can have.
                let _ = (entry.set)(&mut new, value.as_ref());
            }
        }
        for (name, own) in changed_keys(from, to) {
            match own {
                Some(own) => drop(new.keys.insert(name.to_owned(), own.clone())),
                None => drop(new.keys.remove(name)),
            }
        }
        new
    }
}

/// What some editors on Windows begin a file with.
const BYTE_ORDER: &str = "\u{feff}";

fn is_same(one: Option<&Value>, other: Option<&Value>) -> bool {
    one.map(ToString::to_string) == other.map(ToString::to_string)
}

fn changed_keys<'a>(from: &'a Settings, to: &'a Settings) -> impl Iterator<Item = (&'a str, Option<&'a Vec<String>>)> {
    let names = from.keys.keys().chain(to.keys.keys().filter(|name| !from.keys.contains_key(*name)));
    names.map(|name| (name.as_str(), to.keys.get(name))).filter(|(name, own)| from.keys.get(*name) != *own)
}

/// An entry that two settings have different values for, as the file has them. None where the usual one counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Difference {
    pub name: String,
    pub from: Option<String>,
    pub to: Option<String>,
}

pub fn differences(from: &Settings, to: &Settings) -> Vec<Difference> {
    let written = |value: Option<Value>| value.map(|value| value.to_string().trim().to_owned());
    let entries = ENTRIES.iter().map(|entry| Difference {
        name: full_name(entry.table, entry.name),
        from: written((entry.get)(from)),
        to: written((entry.get)(to)),
    });
    let keys = |keys: Option<&Vec<String>>| keys.map(|keys| keys.join(", "));
    let shortcuts = changed_keys(from, to).map(|(name, to)| Difference {
        name: full_name(Some(KEYS), name),
        from: keys(from.keys.get(name)),
        to: keys(to),
    });
    entries.chain(shortcuts).filter(|it| it.from != it.to).collect()
}

/// The text of the file with what differs between two settings. Everything else in it stays, also how its lines end.
pub fn edited(text: &str, from: &Settings, to: &Settings) -> Result<String, Problem> {
    let (mark, text) = text.strip_prefix(BYTE_ORDER).map_or(("", text), |rest| (BYTE_ORDER, rest));
    let new = changed(text, from, to)?;
    if from == to {
        return Ok(format!("{mark}{text}"));
    }
    let is_windows = text.contains("\r\n") && !text.replace("\r\n", "").contains('\n');
    let new = if is_windows { new.replace("\r\n", "\n").replace('\n', "\r\n") } else { new };
    Ok(format!("{mark}{new}"))
}

/// What an entry says, by the names of all that is in it. Neither the order nor remarks nor the way it is written count.
fn told(item: &Item, path: String, all: &mut BTreeMap<String, String>) {
    if let Some(table) = item.as_table_like() {
        // One that is known says nothing without entries.
        let is_known = || path.is_empty() || ENTRIES.iter().any(|it| it.table.is_some_and(|it| path[1..] == *it));
        if table.is_empty() && !is_known() && path[1..] != *KEYS {
            all.insert(path, "nothing in it".into());
            return;
        }
        return table.iter().for_each(|(name, item)| told(item, format!("{path}\n{name}"), all));
    }
    let list: Option<Vec<Item>> = match item {
        Item::ArrayOfTables(list) => Some(list.iter().cloned().map(Item::Table).collect()),
        Item::Value(Value::Array(list)) => Some(list.iter().cloned().map(Item::Value).collect()),
        _ => None,
    };
    match (list, item.as_value()) {
        (Some(list), _) => {
            all.insert(path.clone(), format!("{} in a list", list.len()));
            list.iter().enumerate().for_each(|(at, item)| told(item, format!("{path}\n{at}"), all));
        }
        (None, Some(value)) => drop(all.insert(path, value.clone().decorated("", "").to_string())),
        (None, None) => {}
    }
}

/// The remarks in a text that can be read, wherever they are. The one that every file of Seiren begins with is none.
fn remarks(text: &str) -> Vec<&str> {
    let mut all = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(['#', '"', '\'']) {
        rest = &rest[at..];
        let quote = &rest[..1];
        let long = quote.repeat(3);
        rest = if quote == "#" {
            let (remark, below) = rest.split_once('\n').unwrap_or((rest, ""));
            all.push(remark.trim_end());
            below
        } else if rest.starts_with(&long) {
            // Up to two more of them belong to the text.
            behind(&rest[3..], &long, quote == "\"").trim_start_matches(quote)
        } else {
            behind(&rest[1..], quote, quote == "\"")
        };
    }
    all.retain(|remark| ![HEAD, OLD_HEAD].contains(&format!("{remark}\n").as_str()));
    all.sort_unstable();
    all
}

/// What is left behind the end of a text in quotes.
fn behind<'a>(text: &'a str, end: &str, has_escapes: bool) -> &'a str {
    let mut from = 0;
    while let Some(rest) = text.get(from..).filter(|rest| !rest.is_empty()) {
        if let Some(rest) = rest.strip_prefix(end) {
            return rest;
        }
        let is_escape = has_escapes && rest.starts_with('\\');
        from += rest.chars().take(if is_escape { 2 } else { 1 }).map(char::len_utf8).sum::<usize>();
    }
    ""
}

/// Do two files say the same, also in remarks and in entries that are not known here? Their order does not count.
pub fn is_alike(one: &str, other: &str) -> bool {
    let read = |text: &str| {
        let document: DocumentMut = text.trim_start_matches(BYTE_ORDER).parse().ok()?;
        let mut all = BTreeMap::new();
        told(document.as_item(), String::new(), &mut all);
        Some(all)
    };
    one == other || remarks(one) == remarks(other) && read(one).is_some_and(|one| Some(one) == read(other))
}

fn changed(text: &str, from: &Settings, to: &Settings) -> Result<String, Problem> {
    let mut document: DocumentMut = text.parse().map_err(|e| unreadable(text, &e))?;
    let mut gone = Vec::new();
    for entry in &ENTRIES {
        let value = (entry.get)(to);
        if !is_same((entry.get)(from).as_ref(), value.as_ref()) {
            match value {
                Some(value) => put(document.as_table_mut(), entry.table, entry.name, value)?,
                None => gone.push((entry.table, entry.name)),
            }
        }
    }
    for (name, own) in changed_keys(from, to) {
        let value = own.map(|own| match own.as_slice() {
            [one] => one.as_str().into(),
            several => Value::Array(several.iter().map(String::as_str).collect::<Array>()),
        });
        match value {
            Some(value) => put(document.as_table_mut(), Some(KEYS), name, value)?,
            None => gone.push((Some(KEYS), name)),
        }
    }
    let mut new = document.to_string();
    for (table, name) in gone {
        new = without(new, table, name)?;
    }
    Ok(if text.trim().is_empty() && !new.trim().is_empty() { format!("{HEAD}\n{}", new.trim_start()) } else { new })
}

/// Takes the lines of an entry out. What is written above them may be about more than this entry, so it stays.
fn without(text: String, table: Option<&str>, name: &str) -> Result<String, Problem> {
    let document = Document::parse(text.as_str()).map_err(|e| unreadable(&text, &e))?;
    let place = table.map_or(Some(document.as_item()), |table| document.get(table));
    let Some(items) = place.and_then(Item::as_table_like) else { return Ok(text) };
    let Some((key, item)) = items.get_key_value(name) else { return Ok(text) };
    if !item.is_value() {
        // Somebody has just made a table of it, which is not what nobody wants any more.
        return Ok(text);
    }
    let lines = || {
        let (key, item) = (key.span()?, item.span()?);
        let begin = text.get(..key.start)?.rfind('\n').map_or(0, |at| at + 1);
        let end = text.get(item.end..)?.find('\n').map_or(text.len(), |at| item.end + at + 1);
        Some((begin, end))
    };
    // Those of an inline table have no lines of their own.
    if place.is_some_and(Item::is_inline_table) {
        let mut document: DocumentMut = text.parse().map_err(|e| unreadable(&text, &e))?;
        table.and_then(|table| document.get_mut(table)?.as_table_like_mut()?.remove(name));
        return Ok(document.to_string());
    }
    Ok(lines().map_or(text.clone(), |(begin, end)| format!("{}{}", &text[..begin], &text[end..])))
}

fn put(root: &mut Table, table: Option<&str>, name: &str, mut value: Value) -> Result<(), Problem> {
    let place: &mut dyn TableLike = match table {
        None => root,
        Some(table) => {
            let item = root.entry(table).or_insert_with(|| Item::Table(Table::new()));
            item.as_table_like_mut().ok_or(Problem { line: None, why: format!("{table} must be a table") })?
        }
    };
    match place.get_mut(name).and_then(Item::as_value_mut) {
        Some(old) => {
            // A remark behind the value stays there.
            *value.decor_mut() = old.decor().clone();
            *old = value;
        }
        None => drop(place.insert(name, Item::Value(value))),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    const WRITTEN: &str = r##"# mine
text_size = 130 # my eyes
start_with = "codex"
later = "from a newer version"

[terminal]
background = "#0d1b2a"
theme = "Nord"
larger = -1

[editor]
wrap = false

[keys]
zoom = "f11"
new-terminal = ["cmd-t", "cmd-alt-n"]
toggle-panel = []
"##;

    fn written() -> Settings {
        let keys = [("zoom", vec!["f11"]), ("new-terminal", vec!["cmd-t", "cmd-alt-n"]), ("toggle-panel", vec![])];
        Settings {
            text: Some(130),
            starts_with: Some(StartsWith::Agent(AgentKind::Codex)),
            terminal: TerminalLook { background: Some([13, 27, 42]), theme: Some("Nord".into()), larger: -1 },
            edit: EditStyle { wraps: false, ..EditStyle::default() },
            keys: keys.map(|(name, own)| (name.into(), own.into_iter().map(str::to_owned).collect())).into(),
            ..Settings::default()
        }
    }

    #[test]
    fn given_file_of_the_user_when_reading_it_then_all_that_is_known_counts_and_the_rest_is_named() {
        // Given
        let text = WRITTEN;

        // When
        let (settings, problems) = Settings::read(text).unwrap();

        // Then
        assert_eq!(settings, written());
        assert_eq!(problems.iter().map(ToString::to_string).collect::<Vec<_>>(), ["line 4: nothing is called later"]);
    }

    #[rstest]
    #[case::heading_of_an_older_version(&[OLD_HEAD, "[agents]\nawake = \"off\"\n"].concat(), &[HEAD, "[agents]\nawake = \"off\"\n"].concat(), true)]
    #[case::own_heading_at_another_entry(&[HEAD, "[agents]\nawake = \"off\"\n"].concat(), "[agents]\nawake = \"off\"\n", true)]
    #[case::order("a = 1\n# mine\nb = 2\n", "b = 2\na = 1 # mine\n", true)]
    #[case::other_way_to_write_a_table("a.b = 1\n", "[a]\nb = 1\n", true)]
    #[case::remark_behind_a_table("[agents] # mine\n", "[agents]\n", false)]
    #[case::remark_in_a_list("[[later]]\n# mine\nof = 1\n", "[[later]]\nof = 1\n", false)]
    #[case::value_in_a_list("[[later]]\nof = 1\n", "[[later]]\nof = 2\n", false)]
    #[case::longer_list("later = [1]\n", "later = [1, 1]\n", false)]
    #[case::no_remark_in_quotes("a = \"\\\"# one\"\nb = '# two'\n", "b = '# two'\na = \"\\\"# one\"\n", true)]
    #[case::remark_behind_long_quotes("a = \"\"\"# \"one\"\"\"\" # mine\n", "a = \"\"\"# \"one\"\"\"\"\n", false)]
    fn given_two_files_when_comparing_them_then_only_what_they_say_counts(
        #[case] one: &str,
        #[case] other: &str,
        #[case] expected: bool,
    ) {
        // Given
        let files = (one, other);

        // When
        let found = is_alike(files.0, files.1);

        // Then
        assert_eq!((found, is_alike(other, one)), (expected, expected));
    }

    #[test]
    fn given_first_agent_by_its_name_of_earlier_versions_when_reading_then_it_is_grok_without_a_problem() {
        // Given
        let text = "start_with = \"cursor\"";

        // When
        let (settings, problems) = Settings::read(text).unwrap();

        // Then
        assert_eq!((settings.starts_with, problems.len()), (Some(StartsWith::Agent(AgentKind::Grok)), 0));
    }

    #[rstest]
    #[case::size("text_size = \"big\"", "line 1: text_size must be a number of percent, such as 115")]
    #[case::conflicts(
        "agents.watch_conflicts = \"on\"",
        "line 1: agents.watch_conflicts must be \"off\", \"show\", or \"tell\""
    )]
    #[case::limit("agents.go_on_after_limit = \"yes\"", "line 1: agents.go_on_after_limit must be true or false")]
    #[case::agent(
        "\nstart_with = \"hal\"",
        "line 2: start_with must be \"terminal\" or the name of an agent, such as \"claude\""
    )]
    #[case::color(
        "[terminal]\nbackground = \"#12345é\"",
        "line 2: terminal.background must be a color such as \"#171614\""
    )]
    #[case::switch("[editor]\nwrap = 1", "line 2: editor.wrap must be true or false")]
    #[case::shortcut("[keys]\nzoom = 7", "line 2: keys.zoom must be a shortcut or a list of them")]
    #[case::table("editor = true", "line 1: editor must be a table")]
    fn given_value_that_cannot_be_when_reading_then_it_is_named_and_the_others_count(
        #[case] text: &str,
        #[case] expected: &str,
    ) {
        // Given
        let text = format!("{text}\n[changes]\nwrap = true\n");

        // When
        let (settings, problems) = Settings::read(&text).unwrap();

        // Then
        assert_eq!(problems.iter().map(ToString::to_string).collect::<Vec<_>>(), [expected]);
        let review = ReviewStyle { wraps: true, ..ReviewStyle::default() };
        assert_eq!(settings, Settings { review, ..Settings::default() });
    }

    #[rstest]
    #[case::first_with_the_head_of_the_file(
        "# top\n\n# because of my eyes\ntext_size = 130 # large\nstart_with = \"codex\"\n",
        "# top\n\n# because of my eyes\nstart_with = \"codex\"\n"
    )]
    #[case::last_of_the_file("# mine\ntext_size = 130", "# mine\n")]
    #[case::only_one_of_a_table("[terminal]\n# blue\ntheme = \"Nord\"\n\n[x]\n", "[terminal]\n# blue\n\n[x]\n")]
    #[case::with_the_name_of_its_table("# blue\nterminal.theme = \"Nord\"\n", "# blue\n")]
    #[case::between_others_on_a_line("terminal = { larger = 2, theme = \"Nord\" }\n", "terminal = { larger = 2}\n")]
    #[case::several_lines("[keys]\n# mine\nzoom = [\n  \"f11\", # one\n]\n# end\n", "[keys]\n# mine\n# end\n")]
    #[case::lines_of_windows(
        "\u{feff}# a\r\ntext_size = 130\r\n[editor]\r\nwrap = false\r\n",
        "\u{feff}# a\r\n[editor]\r\nwrap = false\r\n"
    )]
    fn given_entry_with_remarks_when_nobody_wants_it_any_more_then_only_its_own_lines_go(
        #[case] text: &str,
        #[case] expected: &str,
    ) {
        // Given
        let from = Settings::read(text.trim_start_matches(BYTE_ORDER)).unwrap().0;
        let mut to = Settings { text: None, keys: BTreeMap::new(), ..from.clone() };
        to.terminal.theme = None;

        // When
        let new = edited(text, &from, &to).unwrap();

        // Then
        assert_eq!(new, expected);
    }

    #[rstest]
    #[case::table_instead_of_the_entry("[terminal]\nlarger = 1\n[terminal.theme]\nx = 1\n")]
    #[case::several_of_them("[[terminal.theme]]\nx = 1\n")]
    fn given_entry_that_became_a_table_when_nobody_wants_it_any_more_then_nothing_goes(#[case] text: &str) {
        // Given
        let from = Settings::read("terminal.theme = \"Nord\"\n").unwrap().0;

        // When
        let new = edited(text, &from, &Settings::default()).unwrap();

        // Then
        assert_eq!(new, text);
    }

    #[test]
    fn given_lines_that_end_in_two_ways_when_nothing_changes_then_they_stay() {
        // Given
        let text = "# a\r\n# b\ntext_size = 130\r\n";
        let same = Settings::read(text).unwrap().0;

        // When
        let new = edited(text, &same, &same).unwrap();

        // Then
        assert_eq!(new, text);
    }

    #[test]
    fn given_file_that_is_something_else_when_reading_it_then_only_the_first_problems_are_named() {
        // Given
        let unknown: String = (0..5000).map(|at| format!("entry{at} = 1\n")).collect();
        let text = format!("{unknown}text_size = 130\n[keys]\nzoom = \"f11\"\n");

        // When
        let (settings, problems) = Settings::read(&text).unwrap();

        // Then
        assert_eq!((settings.text, settings.keys.len(), problems.len()), (Some(130), 1, 21));
        assert_eq!(problems[20].to_string(), "there is more that does not count");
    }

    #[test]
    fn given_file_with_remarks_when_changing_settings_then_everything_else_stays_to_the_letter() {
        // Given
        let mut to = written();
        to.text = Some(150);
        to.terminal.theme = None;
        to.edit.saves_alone = true;
        to.keys.insert("zoom".into(), vec![]);
        to.keys.remove("toggle-panel");

        // When
        let text = edited(WRITTEN, &written(), &to).unwrap();

        // Then
        let expected = r##"# mine
text_size = 150 # my eyes
start_with = "codex"
later = "from a newer version"

[terminal]
background = "#0d1b2a"
larger = -1

[editor]
wrap = false
save_automatically = true

[keys]
zoom = []
new-terminal = ["cmd-t", "cmd-alt-n"]
"##;
        assert_eq!(text, expected);
        assert_eq!(Settings::read(&text).unwrap().0, to);
    }

    #[test]
    fn given_care_for_agents_when_writing_and_reading_it_then_it_is_the_same() {
        // Given
        let agents =
            AgentCare { watches: RadarMode::Show, goes_on: Some(false), awake: AwakeMode::Always, adds_hooks: false };
        let to = Settings { agents, ..Settings::default() };

        // When
        let text = edited("", &Settings::default(), &to).unwrap();

        // Then
        let expected = "[agents]\nwatch_conflicts = \"show\"\ngo_on_after_limit = false\nstay_awake = \"always\"\nadd_hooks = false\n";
        assert!(text.ends_with(expected), "{text}");
        assert_eq!(Settings::read(&text).unwrap(), (to, vec![]));
    }

    #[rstest]
    #[case::one("language = \"ko\"\n", Some(Language::Korean), 0)]
    #[case::of_the_system("language = \"system\"\n", None, 0)]
    #[case::one_we_do_not_have("language = \"tlh\"\n", None, 1)]
    #[case::not_chosen("", None, 0)]
    fn given_language_in_the_file_when_reading_then_it_counts_or_is_that_of_the_system(
        #[case] text: &str,
        #[case] expected: Option<Language>,
        #[case] problems: usize,
    ) {
        // Given
        let told = "language must be \"system\", \"en\", or \"ko\"";

        // When
        let (settings, wrong) = Settings::read(text).unwrap();

        // Then
        assert_eq!((settings.language, wrong.len()), (expected, problems));
        assert!(wrong.iter().all(|problem| problem.why == told), "{wrong:?}");
    }

    #[test]
    fn given_kinds_of_notifications_that_are_off_when_writing_and_reading_them_then_just_these_are_off() {
        // Given
        let notifications = Notices { done: false, decision: false, ..Notices::default() };
        let to = Settings { notifications, ..Settings::default() };

        // When
        let text = edited("", &Settings::default(), &to).unwrap();

        // Then
        assert!(text.ends_with("[notifications]\ndone = false\ndecision = false\n"), "{text}");
        assert_eq!(Settings::read(&text).unwrap(), (to, vec![]));
        let kinds =
            [NoticeKind::Permission, NoticeKind::Question, NoticeKind::Done, NoticeKind::Failed, NoticeKind::Decision];
        assert_eq!(kinds.map(|kind| notifications.has(kind)), [true, true, false, true, false]);
    }

    #[test]
    fn given_no_file_when_choosing_something_then_only_that_is_written() {
        // Given
        let mut to = Settings { text: Some(115), ..Settings::default() };
        to.keys.insert("zoom".into(), vec!["f11".into()]);

        // When
        let text = edited("", &Settings::default(), &to).unwrap();

        // Then
        let head = "# Settings of Seiren. A change counts as soon as the file is saved.";
        assert_eq!(text, format!("{head}\n\ntext_size = 115\n\n[keys]\nzoom = \"f11\"\n"));
    }

    #[rstest]
    #[case::no_toml("text_size = 115\n[terminal", Some(2))]
    #[case::twice("text_size = 1\ntext_size = 2\n", Some(2))]
    fn given_file_that_is_no_toml_when_reading_or_changing_it_then_the_line_is_told_and_nothing_is_written(
        #[case] text: &str,
        #[case] line: Option<usize>,
    ) {
        // Given
        let to = Settings { text: Some(130), ..Settings::default() };

        // When
        let (read, changed) = (Settings::read(text), edited(text, &Settings::default(), &to));

        // Then
        assert_eq!((read.unwrap_err().line, changed.unwrap_err().line), (line, line));
    }

    #[test]
    fn given_change_from_elsewhere_when_changing_something_else_then_both_count() {
        // Given
        let from = written();
        let elsewhere = Settings { text: Some(85), ..written() };
        let mut to = written();
        to.review.is_split = true;
        to.keys.remove("zoom");

        // When
        let new = elsewhere.with_changes(&from, &to);

        // Then
        assert_eq!((new.text, new.review.is_split, new.keys.contains_key("zoom")), (Some(85), true, false));
        assert_eq!(new.terminal, from.terminal);
    }

    #[rstest]
    #[case::never_chosen(None, (85, 100, 115))]
    #[case::smallest(Some(85), (85, 85, 100))]
    #[case::largest(Some(175), (150, 175, 175))]
    #[case::written_by_somebody_else(Some(60_000), (150, 175, 175))]
    fn given_size_of_the_text_when_changing_it_then_it_is_one_of_those_there_are(
        #[case] text: Option<u16>,
        #[case] expected: (u16, u16, u16),
    ) {
        // Given
        let settings = Settings { text, ..Settings::default() };

        // When
        let sizes = (settings.next_text_size(false), settings.text_size(), settings.next_text_size(true));

        // Then
        assert_eq!(sizes, expected);
    }

    #[rstest]
    #[case::nothing_chosen(r#"{"selected":"ws_1","edit":{"wraps":true}}"#, None)]
    #[case::size(r#"{"selected":"ws_1","text":130,"side":"files"}"#, Some(130))]
    fn given_window_of_an_older_version_when_looking_for_settings_then_only_what_was_chosen_is_taken_over(
        #[case] json: &str,
        #[case] expected: Option<u16>,
    ) {
        // Given
        let json = json.to_owned();

        // When
        let settings = Settings::of_window(&json);

        // Then
        assert_eq!(settings.map(|settings| settings.text), expected.map(Some));
    }

    #[test]
    fn given_settings_when_comparing_them_then_each_difference_has_its_name_in_the_file() {
        // Given
        let read = |text: &str| Settings::read(text).unwrap().0;
        let here = read("text_size = 115\n[agents]\nstay_awake = \"always\"\n[keys]\nzoom = [\"cmd-j\"]");
        let there = read("text_size = 130\n[agents]\nstay_awake = \"always\"\n[keys]\nsearch = []");

        // When
        let found = differences(&here, &there);

        // Then
        let found: Vec<_> = found.iter().map(|it| (it.name.as_str(), it.from.as_deref(), it.to.as_deref())).collect();
        assert_eq!(
            found,
            [
                ("text_size", Some("115"), Some("130")),
                ("keys.zoom", Some("cmd-j"), None),
                ("keys.search", None, Some(""))
            ]
        );
    }
}
