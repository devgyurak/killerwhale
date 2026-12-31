//! Reads the activity of an agent from the title it gives its terminal. Used when it has no hooks.
//! Rules from Orca `src/shared/agent-status/title/agent-title-status.ts`.

use std::borrow::Cow;

use super::{AgentKind, Need, Signal};

fn is_spinner(c: char) -> bool {
    matches!(c, '\u{2801}'..='\u{28ff}' | '◐'..='◓')
}

const WAITING: &[&str] = &["action required", "permission", "waiting"];
const CODEX_STATES: &[&str] =
    &["ready", "idle", "done", "working", "thinking", "running", "waiting", "starting", "action required"];

/// Does the title tell when the agent asks something? The others look like they rest.
pub fn title_shows_questions(kind: AgentKind) -> bool {
    matches!(kind, AgentKind::Codex | AgentKind::Gemini)
}

/// Does the title also tell that the agent rests? Otherwise the last sign of work in it can be old.
pub fn title_shows_rest(kind: AgentKind) -> bool {
    matches!(kind, AgentKind::Claude | AgentKind::Codex | AgentKind::Pi | AgentKind::Opencode | AgentKind::Gemini)
}

fn pi_maintenance(title: &str) -> bool {
    let text = title.trim_start();
    let Some(first) = text.chars().next() else { return false };
    if !('\u{2800}'..='\u{28ff}').contains(&first) {
        return false;
    }
    let rest = text[first.len_utf8()..].strip_prefix(' ');
    rest.is_some_and(|rest| {
        rest.strip_prefix('π')
            .or_else(|| rest.strip_prefix("Pi"))
            .or_else(|| rest.strip_prefix("OMP"))
            .is_some_and(|rest| rest.starts_with(" ~ "))
    })
}

/// Orca: `getPiCompatibleSyntheticAgentStatus`, for the one title that asks.
fn pi_asks(title: &str) -> bool {
    let lower = title.trim().to_lowercase();
    let rest = lower.strip_prefix("pi").or_else(|| lower.strip_prefix("omp"));
    rest.is_some_and(|rest| {
        rest.split_whitespace().eq(["-", "action", "required"]) && rest.starts_with(char::is_whitespace)
    })
}

fn pi_marker_status(title: &str) -> Option<Signal> {
    if pi_asks(title) {
        return Some(Signal::NeedsYou(Need::Permission));
    }
    let spaced = title.replace('|', " | ");
    let tokens: Vec<&str> = spaced.split_whitespace().collect();
    let mut is_named = false;
    for (at, pair) in tokens.windows(2).enumerate() {
        let [brand, marker] = pair else { continue };
        if !matches!(*brand, "π" | "Pi" | "OMP") {
            continue;
        }
        // Behind the first brand comes the name of the session, which may be about Pi, too.
        if is_named && tokens[at - 1] != "|" {
            continue;
        }
        is_named = true;
        if marker.chars().next().is_some_and(is_spinner) {
            return Some(Signal::Working);
        }
        match *marker {
            ":" => return Some(Signal::Working),
            "!" => return Some(Signal::NeedsYou(Need::Permission)),
            ">" => return Some(Signal::Resting),
            _ => {}
        }
    }
    None
}

fn opencode_header_len(text: &str) -> Option<usize> {
    if text.starts_with("OC") {
        return Some(2);
    }
    let first = text.chars().next()?;
    let glyph = first == '▣' || ('\u{2800}'..='\u{28ff}').contains(&first) || ('◐'..='◓').contains(&first);
    if !glyph {
        return None;
    }
    let rest = text[first.len_utf8()..].strip_prefix(' ')?;
    rest.starts_with("OC").then_some(text.len() - rest.len() + 2)
}

fn opencode_rest(cleaned: &str) -> Option<&str> {
    let trimmed = cleaned.trim_start();
    if let Some(header) = opencode_header_len(trimmed) {
        return trimmed[header..].trim_start().strip_prefix('|').map(str::trim_start);
    }
    let (wrapper, rest) = trimmed.split_once(" | ")?;
    if wrapper.is_empty() || wrapper.chars().next().is_some_and(|c| c == '▣' || is_spinner(c)) {
        return None;
    }
    let rest = rest.trim_start();
    let header = opencode_header_len(rest)?;
    rest[header..].trim_start().strip_prefix('|').map(str::trim_start)
}

fn opencode_native(title: &str) -> bool {
    let cleaned = without_activity(title);
    opencode_rest(&cleaned).is_some_and(|rest| !rest.is_empty())
}
/// Orca: `GROK_FRAME_RE`. Returns whether action is required and the session label when present.
fn grok_frame(title: &str) -> Option<(bool, Option<&str>)> {
    let text = title.trim();
    let asked = text.strip_prefix("⚠ ").or_else(|| text.strip_prefix("! ")).and_then(|rest| {
        let (words, rest) = rest.split_at_checked("Action required".len())?;
        words.eq_ignore_ascii_case("Action required").then_some(rest)
    });
    let (permission, rest) = if let Some(rest) = asked {
        let rest = rest.trim_start().strip_prefix('-')?.trim_start();
        (true, rest)
    } else {
        (false, text)
    };
    if rest.len() < 4 || !rest.is_char_boundary(rest.len() - 4) || !rest[rest.len() - 4..].eq_ignore_ascii_case("grok")
    {
        return None;
    }
    let before = rest[..rest.len() - 4].trim_end().strip_suffix('-')?.trim_end();
    let (spinner, activity) = before.split_once(" - ")?;
    let spinner_ok = (!spinner.is_empty() && spinner.chars().all(|c| ('\u{2800}'..='\u{28FF}').contains(&c)))
        || matches!(spinner, "|" | "/" | "\\" | "-");
    if !spinner_ok || activity.trim().is_empty() {
        return None;
    }
    let (_, session) = match activity.trim().split_once(" - ") {
        Some((activity, session)) if !activity.trim().is_empty() && !session.trim().is_empty() => {
            (activity, Some(session.trim()))
        }
        _ => (activity.trim(), None),
    };
    Some((permission, session))
}

/// None when the title says nothing about activity.
pub fn read_title(kind: AgentKind, title: &str) -> Option<Signal> {
    read_title_in_folders(kind, title, &[])
}

/// Reads a title knowing the folders of the agent, so a folder named like a state word is not taken for one.
pub fn read_title_in_folders(kind: AgentKind, title: &str, folders: &[&str]) -> Option<Signal> {
    let title = title.trim();
    let first = title.chars().next()?;
    if kind == AgentKind::Gemini {
        return match first {
            '✦' => Some(Signal::Working),
            '✋' => Some(Signal::NeedsYou(Need::Permission)),
            '◇' => Some(Signal::Resting),
            _ => None,
        };
    }
    let lower = title.to_lowercase();
    if kind == AgentKind::Grok
        && let Some((permission, _)) = grok_frame(title)
    {
        return Some(if permission { Signal::NeedsYou(Need::Permission) } else { Signal::Working });
    }
    if kind == AgentKind::Pi {
        if pi_maintenance(title) {
            return None;
        }
        if let Some(signal) = pi_marker_status(title) {
            return Some(signal);
        }
    }
    if kind == AgentKind::Opencode && opencode_native(title) {
        return Some(if title.chars().any(is_spinner) { Signal::Working } else { Signal::Resting });
    }
    // A program around the agent may write its own name before the spinner. Claude at rest names its work, which may be
    // about one.
    if title.chars().any(is_spinner) && !(kind == AgentKind::Claude && first == '✳') {
        return Some(Signal::Working);
    }
    if kind == AgentKind::Codex {
        if folders.iter().any(|folder| folder_matches(title, folder)) {
            return Some(Signal::Resting);
        }
        if is_codex_action_required(title) {
            return Some(Signal::NeedsYou(Need::Permission));
        }
        if let Some(state) = codex_state_in(title, folders) {
            return Some(match state {
                CodexState::Busy => Signal::Working,
                CodexState::Resting => Signal::Resting,
                CodexState::Permission => Signal::NeedsYou(Need::Permission),
            });
        }
        if !title.contains('|')
            && let Some(state) = codex_state_of(title)
        {
            return Some(match state {
                CodexState::Busy => Signal::Working,
                CodexState::Resting => Signal::Resting,
                CodexState::Permission => Signal::NeedsYou(Need::Permission),
            });
        }
    }
    // At the end only: a folder or conversation may be called anything.
    if WAITING.iter().any(|word| lower.ends_with(word)) && !matches!(kind, AgentKind::Claude | AgentKind::Pi) {
        return Some(Signal::NeedsYou(Need::Permission));
    }
    match kind {
        AgentKind::Claude => (first == '✳').then_some(Signal::Resting),
        // These name the terminal after the conversation or folder when they rest.
        AgentKind::Codex | AgentKind::Pi | AgentKind::Opencode => Some(Signal::Resting),
        _ => None,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CodexState {
    Busy,
    Resting,
    Permission,
}

fn codex_state_of(segment: &str) -> Option<CodexState> {
    let state = segment.trim().trim_start_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
    match state.as_str() {
        "working" | "thinking" | "running" | "starting" | "waiting" => Some(CodexState::Busy),
        "ready" | "idle" | "done" => Some(CodexState::Resting),
        "action required" => Some(CodexState::Permission),
        _ => None,
    }
}

fn codex_state(title: &str) -> Option<CodexState> {
    codex_state_in(title, &[])
}

fn codex_state_in(title: &str, folders: &[&str]) -> Option<CodexState> {
    if !title.contains('|') {
        return None;
    }
    let segments: Vec<_> = title.split('|').map(str::trim).filter(|segment| !segment.is_empty()).collect();
    let mut used = Vec::new();
    let mut matched = Vec::new();
    let mut remaining = Vec::new();
    for segment in segments.iter().copied() {
        if let Some(folder) = folders.iter().find(|folder| !used.contains(folder) && folder_matches(segment, folder)) {
            used.push(folder);
            matched.push(segment);
        } else {
            remaining.push(segment);
        }
    }
    let non_state_folder = matched.iter().any(|segment| codex_state_of(segment).is_none());
    let states: Vec<_> = if non_state_folder {
        segments.iter().filter_map(|segment| codex_state_of(segment)).collect()
    } else {
        remaining.iter().filter_map(|segment| codex_state_of(segment)).collect()
    };
    if states.contains(&CodexState::Permission) {
        return Some(CodexState::Permission);
    }
    states.first().copied()
}

/// Whether a folder name is this one, also when a terminal shortened it with an ellipsis.
pub fn folder_matches(name: &str, folder: &str) -> bool {
    if name.eq_ignore_ascii_case(folder) {
        return true;
    }
    let stem = name.strip_suffix("...").or_else(|| name.strip_suffix('…'));
    stem.is_some_and(|stem| !stem.is_empty() && folder.to_lowercase().starts_with(&stem.to_lowercase()))
}

/// Whether a title carries the agent's own activity mark, which a shell does not write.
pub fn title_marks_agent(kind: AgentKind, title: &str) -> bool {
    let text = title.trim_start();
    if text.chars().next().is_some_and(is_activity) {
        return true;
    }
    kind == AgentKind::Grok && grok_frame(title).is_some() || kind == AgentKind::Codex && codex_state(text).is_some()
}

/// Marks that an agent of this kind writes itself, for titles seen while its own group is not in front.
pub fn title_has_own_mark(kind: AgentKind, title: &str) -> bool {
    let text = title.trim_start();
    let first = text.chars().next();
    let spinner = first.is_some_and(is_spinner);
    match kind {
        AgentKind::Claude => spinner || matches!(first, Some('✳')),
        AgentKind::Codex => spinner || codex_state(text).is_some(),
        AgentKind::Grok => grok_frame(text).is_some() || spinner,
        AgentKind::Pi => pi_marker_status(text).is_some() || spinner,
        AgentKind::Gemini => matches!(first, Some('✦' | '✋' | '◇' | '⏲')),
        AgentKind::Opencode => spinner || matches!(first, Some('▣')) || opencode_native(text),
        _ => spinner,
    }
}

/// Marks that belong to one kind of agent alone, without the shared spinner that a child program also writes.
pub fn title_has_distinct_mark(kind: AgentKind, title: &str) -> bool {
    let text = title.trim_start();
    let first = text.chars().next();
    match kind {
        AgentKind::Claude => matches!(first, Some('✳')),
        AgentKind::Codex => codex_state(text).is_some(),
        AgentKind::Grok => grok_frame(text).is_some(),
        AgentKind::Pi => pi_marker_status(text).is_some(),
        AgentKind::Gemini => matches!(first, Some('✦' | '✋' | '◇' | '⏲')),
        AgentKind::Opencode => matches!(first, Some('▣')) || opencode_native(text),
        _ => false,
    }
}

/// Whether a title begins with the sign of the agent itself, which no shell writes, though it tells no activity.
pub fn title_has_brand(kind: AgentKind, title: &str) -> bool {
    kind == AgentKind::Pi && title.trim_start().strip_prefix('π').is_some_and(pi_boundary)
}

/// Whether a title looks like one a shell or a launch command wrote, not like an agent summary.
pub fn looks_like_shell_title(kind: AgentKind, title: &str) -> bool {
    let text = title.trim();
    if text.is_empty() {
        return false;
    }
    let lower = text.to_lowercase();
    let aliases = agent_aliases(kind);
    if matches!(
        lower.as_str(),
        "sh" | "bash"
            | "zsh"
            | "fish"
            | "dash"
            | "ksh"
            | "tcsh"
            | "csh"
            | "nu"
            | "-zsh"
            | "-bash"
            | "-sh"
            | "fg"
            | "bg"
            | "jobs"
            | "exit"
            | "logout"
            | "disown"
            | "suspend"
            | "history"
            | "wait"
    ) || lower
        .strip_prefix("terminal ")
        .is_some_and(|nth| !nth.is_empty() && nth.chars().all(|c| c.is_ascii_digit()))
    {
        return true;
    }
    if lower.starts_with('-')
        || lower.starts_with('~')
        || lower.starts_with('/')
        || lower.starts_with('\\')
        || text.starts_with('%')
    {
        return true;
    }
    let mut words = text.split_whitespace();
    if let Some(first) = words.next() {
        let rest: Vec<_> = words.collect();
        let job_arg = |word: &str| {
            word.starts_with('-')
                || word.starts_with('%')
                || (!word.is_empty() && word.chars().all(|c| c.is_ascii_digit()))
        };
        if matches!(first, "fg" | "bg")
            && (rest.is_empty()
                || rest.iter().all(|word| {
                    job_arg(word) || word.starts_with('~') || word.starts_with('/') || word.starts_with('.')
                }))
        {
            return true;
        }
        if matches!(first, "jobs" | "exit" | "logout" | "disown" | "suspend") && rest.iter().all(|word| job_arg(word)) {
            return true;
        }
    }
    if let Some(command) = text.strip_prefix("exec ") {
        let trimmed = command.trim();
        let program = trimmed.split_whitespace().next().unwrap_or_default();
        if !trimmed.is_empty()
            && (!trimmed.contains(char::is_whitespace)
                || program.contains('/')
                || program.starts_with('~')
                || program.starts_with('.'))
        {
            return true;
        }
    }
    let path = lower.as_bytes();
    if (path.get(1) == Some(&b':') && matches!(path.get(2), Some(b'\\' | b'/')))
        || lower.split_whitespace().next().is_some_and(|token| {
            token.contains('@') && token.contains(':') && !token.starts_with('@') && !token.contains('/')
        })
    {
        return true;
    }
    let lower_parts = lower.split("&&").flat_map(|part| part.split(';'));
    let original_parts = text.split("&&").flat_map(|part| part.split(';'));
    lower_parts
        .zip(original_parts)
        .any(|(part, source)| starts_with_launch_command(part.trim(), source.trim(), aliases))
}

fn grok_resting_title(title: &str) -> Option<&str> {
    let text = title.trim();
    if text.len() < 4 {
        return None;
    }
    let at = text.len() - 4;
    if !text.is_char_boundary(at) || !text[at..].eq_ignore_ascii_case("grok") {
        return None;
    }
    let before = text[..at].trim_end();
    let rest = before.strip_suffix('-')?.trim_end();
    (!rest.is_empty()).then_some(rest)
}

/// What a harness wrote in its terminal title about its work, without the mark of what it does. None when the title
/// says nothing about the work, such as the name of the agent, its state, or a folder.
pub fn summary(kind: AgentKind, title: &str) -> Option<String> {
    summary_with(kind, title, &[])
}

/// The summary, knowing the folders it may stand for so that a title that only names one of them is no summary.
pub fn summary_with(kind: AgentKind, title: &str, folders: &[&str]) -> Option<String> {
    if kind == AgentKind::Grok {
        if let Some((_, session)) = grok_frame(title) {
            return session.map(str::to_owned);
        }
        let mut resting = title;
        while let Some(rest) = grok_resting_title(resting) {
            resting = rest;
        }
        if resting != title {
            return summary_with(AgentKind::Grok, resting, folders);
        }
    }
    let marked = title_marks_agent(kind, title);
    let leading = title.trim_start().chars().next();
    let braille = leading.is_some_and(|c| ('\u{2800}'..='\u{28ff}').contains(&c));
    let leading_mark = leading.filter(|c| is_activity(*c)).map(|c| c.to_string());
    let stripped = without_activity(title);
    let text = stripped.trim();
    if text.is_empty() {
        return None;
    }
    let text =
        if let Some(mark) = leading_mark.as_deref().filter(|mark| text.split_whitespace().any(|word| word == *mark)) {
            Cow::Owned(text.split_whitespace().filter(|word| *word != mark).collect::<Vec<_>>().join(" "))
        } else {
            Cow::Borrowed(text)
        };
    let text = text.as_ref();
    let text = if kind == AgentKind::Opencode {
        match opencode_rest(text) {
            Some(rest) => rest,
            None => text,
        }
    } else {
        text
    };
    if text.is_empty() {
        return None;
    }
    let mut filtered = None;
    if kind == AgentKind::Codex && text.contains('|') {
        let segments: Vec<_> = text.split('|').map(str::trim).filter(|segment| !segment.is_empty()).collect();
        let aliases = agent_aliases(AgentKind::Codex);
        let keep: Vec<_> = segments
            .iter()
            .copied()
            .filter(|segment| {
                let lower = segment.to_lowercase();
                let state = lower.trim_start_matches(|c: char| !c.is_alphanumeric());
                !CODEX_STATES.contains(&state)
                    && !aliases.contains(&state)
                    && !folders.iter().any(|folder| folder_matches(segment, folder))
            })
            .collect();
        if keep.is_empty() {
            return None;
        }
        if keep.len() != segments.len() {
            filtered = Some(keep.join(" | "));
        }
    }
    let text = filtered.as_deref().unwrap_or(text);
    if kind == AgentKind::Pi
        && let Some(parsed) = pi_summary(text, folders, braille)
    {
        return parsed;
    }
    let lower = text.to_lowercase();
    if is_unusable(kind, &lower, text, marked) {
        return None;
    }
    if kind == AgentKind::Gemini {
        let base =
            lower.rsplit_once(" (").filter(|(_, rest)| rest.ends_with(')')).map_or(lower.as_str(), |(head, _)| head);
        let state = base.trim_end_matches(['…', '.', ' ']);
        if matches!(state, "working" | "action required" | "permission" | "waiting" | "ready" | "idle" | "done") {
            return None;
        }
    }
    Some(text.to_owned())
}

/// Orca: `parsePiCompatibleTitleLabel`. Pi emits "brand separator [session - ]folder". The outer option says whether
/// this is a Pi title at all; the inner option is its summary, or none when only brand, state, or folder is left.
fn pi_summary(text: &str, folders: &[&str], compaction: bool) -> Option<Option<String>> {
    let rest = if let Some(rest) = text.strip_prefix('π') {
        rest
    } else if let Some(prefix) = text.get(..2)
        && prefix.eq_ignore_ascii_case("pi")
        && pi_boundary(&text[2..])
    {
        &text[2..]
    } else if let Some(prefix) = text.get(..3)
        && prefix.eq_ignore_ascii_case("omp")
        && pi_boundary(&text[3..])
    {
        &text[3..]
    } else {
        return None;
    };
    let synthetic = rest.trim_start();
    let synthetic_lower = synthetic.to_lowercase();
    if synthetic.is_empty() || matches!(synthetic_lower.as_str(), "ready" | "idle" | "done" | "- action required") {
        return Some(None);
    }
    let body = if let Some(after) = rest.strip_prefix(':') {
        if !(after.is_empty() || after.starts_with(char::is_whitespace)) {
            return None;
        }
        after.trim()
    } else {
        let space = rest.chars().next().filter(|c| c.is_whitespace())?;
        let after = rest.strip_prefix(space)?;
        let mut chars = after.chars();
        let separator = chars.next()?;
        if separator == '~' && !compaction {
            return Some(None);
        }
        let is_separator =
            matches!(separator, '!' | '>' | ':' | '-') || is_spinner(separator) || compaction && separator == '~';
        if !is_separator {
            return None;
        }
        let after_separator = chars.as_str();
        if !(after_separator.is_empty() || after_separator.starts_with(char::is_whitespace)) {
            return None;
        }
        after_separator.trim()
    };
    if body.is_empty() {
        return Some(None);
    }
    if folders.iter().any(|folder| folder_matches(body, folder)) {
        return Some(None);
    }
    let label = folders
        .iter()
        .find_map(|folder| {
            let suffix = format!(" - {folder}");
            body.strip_suffix(&suffix).map(str::trim).filter(|session| !session.is_empty())
        })
        .unwrap_or(body);
    if folders.iter().any(|folder| folder_matches(label, folder))
        || is_unusable(AgentKind::Pi, &label.to_lowercase(), label, false)
    {
        return Some(None);
    }
    Some(Some(label.to_owned()))
}

/// A brand is followed by a separator or the end, not by more letters as in `pilot` or `omp-harness`.
fn pi_boundary(rest: &str) -> bool {
    rest.is_empty() || rest.starts_with(|c: char| c.is_whitespace() || c == ':')
}

/// The title without the mark of what the agent does.
pub fn plain_title(title: &str) -> String {
    without_activity(title).trim().to_owned()
}

fn is_activity(c: char) -> bool {
    is_spinner(c) || matches!(c, '\u{2800}' | '✳' | '✦' | '⏲' | '◇' | '✋' | '▲' | '✓' | '⏳' | '⚠' | '▣' | '\u{fe0f}')
}

fn without_activity(title: &str) -> String {
    let mut text = title.trim();
    loop {
        if let Some(rest) = text.strip_prefix(". ").or_else(|| text.strip_prefix("* ")) {
            text = rest.trim_start();
            continue;
        }
        let end = text.char_indices().find(|(_, c)| !is_activity(*c)).map_or(text.len(), |(at, _)| at);
        if end == 0 {
            break;
        }
        text = text[end..].trim_start();
    }
    without_segment_spinners(text)
}

/// Removes a spinner after a segment separator, as in `ZC | ⠋ Thinking`, also its blank frame.
fn without_segment_spinners(text: &str) -> String {
    let is_frame = |c: char| is_spinner(c) || c == '\u{2800}';
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('|') {
        out.push_str(&rest[..=at]);
        let after = &rest[at + 1..];
        let trimmed = after.trim_start();
        out.push_str(&after[..after.len() - trimmed.len()]);
        if trimmed.chars().next().is_some_and(is_frame) {
            let end = trimmed.char_indices().find(|(_, c)| !is_frame(*c)).map_or(trimmed.len(), |(at, _)| at);
            rest = trimmed[end..].trim_start();
        } else {
            rest = trimmed;
        }
    }
    out.push_str(rest);
    out
}

fn starts_with_launch_command(lower: &str, original: &str, aliases: &[&str]) -> bool {
    let words: Vec<_> = lower.split_whitespace().collect();
    let source: Vec<_> = original.split_whitespace().collect();
    let mut at = 0;
    while at < words.len() && is_env_assignment(words[at]) {
        at += 1;
    }
    let Some(first) = words.get(at).copied() else { return false };
    let lowercase = source.get(at).is_some_and(|word| *word == first);
    if is_wrapper(first)
        && lowercase
        && let Some(offset) = wrapper_agent_index(first, &words[at + 1..], &source[at + 1..], aliases)
    {
        let alias_at = at + 1 + offset;
        let alias_is_lowercase = source.get(alias_at).is_some_and(|word| *word == words[alias_at]);
        if alias_is_lowercase {
            return command_arguments(&words[alias_at + 1..]);
        }
    }
    if !lowercase || !is_agent_word(first, aliases) {
        return false;
    }
    command_arguments(&words[at + 1..])
}

fn command_arguments(rest: &[&str]) -> bool {
    let Some(first) = rest.first().copied() else { return true };
    if first.starts_with('-') {
        return true;
    }
    let subcommands = ["resume", "exec", "mcp", "login", "logout", "auth", "config", "serve"];
    if subcommands.contains(&first) {
        return rest.len() <= 2;
    }
    let marker = first.starts_with(['/', '~', '\\', '\'', '"', '`', '('])
        || first.starts_with("./")
        || first.starts_with("../")
        || first.starts_with(".\\")
        || first.starts_with("..\\");
    if !marker {
        return false;
    }
    if rest.len() == 1 {
        return true;
    }
    let quote = first.chars().next().filter(|c| matches!(c, '\'' | '"' | '`'));
    quote.is_some_and(|quote| rest.last().is_some_and(|last| last.ends_with(quote)))
}

fn wrapper_agent_index(wrapper: &str, args: &[&str], original_args: &[&str], aliases: &[&str]) -> Option<usize> {
    let mut at = 0;
    if wrapper == "mise" && args.get(at).is_some_and(|word| matches!(*word, "exec" | "x" | "run" | "env")) {
        at += 1;
        if let Some(after) = args[at..].iter().position(|word| *word == "--") {
            at += after + 1;
        }
    }
    if wrapper == "pnpm" && args.get(at).is_some_and(|word| matches!(*word, "dlx" | "exec")) {
        at += 1;
    }
    while let Some(word) = args.get(at).copied() {
        if word == "--" {
            at += 1;
            break;
        }
        if word.starts_with('-') {
            at += 1;
            if wrapper_takes_value(wrapper, original_args.get(at - 1).copied().unwrap_or(word))
                && args.get(at).is_some_and(|next| !next.starts_with('-'))
            {
                at += 1;
            }
            continue;
        }
        if is_env_assignment(word) {
            at += 1;
            continue;
        }
        if is_wrapper(word) {
            let offset = wrapper_agent_index(word, &args[at + 1..], &original_args[at + 1..], aliases)?;
            return Some(at + 1 + offset);
        }
        break;
    }
    let word = args.get(at)?;
    is_agent_word(word, aliases).then_some(at)
}

fn is_wrapper(word: &str) -> bool {
    matches!(
        word,
        "sudo"
            | "doas"
            | "env"
            | "caffeinate"
            | "mise"
            | "npx"
            | "bunx"
            | "pnpm"
            | "yarn"
            | "uvx"
            | "pipx"
            | "exec"
            | "command"
            | "nohup"
            | "xcrun"
            | "arch"
    )
}

fn wrapper_takes_value(wrapper: &str, option: &str) -> bool {
    match wrapper {
        "sudo" | "doas" => matches!(option, "-u" | "-g" | "-C" | "-h" | "-p" | "-r" | "-t" | "-U" | "-T"),
        "caffeinate" => matches!(option, "-t" | "-w"),
        "env" => matches!(option, "-u" | "-C" | "-S" | "--unset" | "--chdir" | "--split-string"),
        "npx" | "bunx" | "pnpm" | "yarn" | "uvx" | "pipx" => {
            matches!(option, "-p" | "--package" | "-c" | "--call" | "--from" | "--with")
        }
        "mise" => matches!(option, "-C" | "--cd" | "-E" | "--env"),
        _ => false,
    }
}

fn is_codex_action_required(title: &str) -> bool {
    let lower = title.to_lowercase();
    let first = lower.split('|').next().unwrap_or(&lower).trim();
    let state = first.trim_start_matches(|c: char| !c.is_alphanumeric());
    state == "action required" || lower.ends_with(" - action required") || lower.starts_with("action required |")
}

fn is_agent_word(word: &str, aliases: &[&str]) -> bool {
    let word = word.trim_matches(|c: char| matches!(c, '\'' | '"' | ',' | ';' | '(' | ')'));
    let base = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let simple = base.strip_suffix(".exe").or_else(|| base.strip_suffix(".cmd")).unwrap_or(base);
    let spaced = simple.replace(['-', '_'], " ");
    aliases.iter().any(|alias| alias.eq_ignore_ascii_case(simple) || alias.eq_ignore_ascii_case(&spaced))
}

fn is_env_assignment(word: &str) -> bool {
    let Some((name, _)) = word.split_once('=') else { return false };
    !name.is_empty()
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
}

fn agent_aliases(kind: AgentKind) -> &'static [&'static str] {
    match kind {
        AgentKind::Claude => &["claude code", "claude"],
        AgentKind::Codex => &["codex"],
        AgentKind::Grok => &["cursor agent", "cursor-agent", "cursor", "grok"],
        AgentKind::Pi => &["pi"],
        AgentKind::Gemini => &["gemini cli", "gemini"],
        AgentKind::Opencode => &["opencode"],
        AgentKind::Copilot => &["github copilot", "copilot"],
    }
}

fn is_unusable(kind: AgentKind, lower: &str, original: &str, marked: bool) -> bool {
    let aliases = agent_aliases(kind);
    let states = CODEX_STATES;
    let state_with_context = |text: &str| {
        ["ready", "idle", "done"].iter().any(|base| {
            text == *base
                || text
                    .strip_prefix(base)
                    .and_then(|rest| rest.strip_prefix(" ("))
                    .is_some_and(|inner| inner.strip_suffix(')').is_some_and(|inner| !inner.contains(['(', ')'])))
        })
    };
    if WAITING.contains(&lower) {
        return true;
    }
    if kind == AgentKind::Codex && is_codex_action_required(lower) {
        return true;
    }
    if state_with_context(lower) {
        return true;
    }
    if !marked
        && lower.split_whitespace().next().is_some_and(|token| {
            token.contains('@') && token.contains(':') && !token.starts_with('@') && !token.contains('/')
        })
    {
        return true;
    }
    if !marked && lower.starts_with('-') {
        return true;
    }
    if !marked {
        let lower_parts = lower.split("&&").flat_map(|part| part.split(';'));
        let original_parts = original.split("&&").flat_map(|part| part.split(';'));
        if lower_parts
            .zip(original_parts)
            .any(|(part, source)| starts_with_launch_command(part.trim(), source.trim(), aliases))
        {
            return true;
        }
    }
    let is_identity = |identity: &str| {
        lower == identity
            || states.iter().any(|state| lower == format!("{identity} {state}"))
            || lower == format!("{identity} - action required")
            || lower
                .strip_prefix(identity)
                .and_then(|rest| rest.strip_prefix(" ("))
                .and_then(|rest| rest.strip_suffix(')'))
                .is_some_and(|inner| !inner.is_empty() && !inner.contains(['(', ')']))
    };
    if is_identity(&kind.label().to_lowercase()) || aliases.iter().any(|alias| is_identity(alias)) {
        return true;
    }
    if CODEX_STATES.contains(&lower)
        || matches!(lower, "agent" | "sh" | "bash" | "zsh" | "fish" | "dash" | "ksh" | "tcsh" | "csh" | "nu")
    {
        return true;
    }
    if lower.strip_prefix("terminal ").is_some_and(|nth| !nth.is_empty() && nth.chars().all(|c| c.is_ascii_digit())) {
        return true;
    }
    if kind == AgentKind::Claude && matches!(lower, "claude agents" | "\"claude\" agents" | "'claude' agents") {
        return true;
    }
    let path_start = lower.starts_with('~') || lower.starts_with('/') || lower.starts_with('\\') || {
        let path = lower.as_bytes();
        path.get(1) == Some(&b':') && matches!(path.get(2), Some(b'\\' | b'/'))
    };
    if path_start && (!marked || !lower.contains(char::is_whitespace)) {
        return true;
    }
    !marked && !lower.contains(char::is_whitespace) && lower.is_ascii() && (lower.contains('/') || lower.contains('\\'))
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[test]
    fn given_exec_script_with_arguments_when_checking_shell_like_then_it_counts_as_shell() {
        // Given
        let title = "exec ./start-codex.sh --fast";

        // When
        let shell = looks_like_shell_title(AgentKind::Codex, title);

        // Then
        assert!(shell);
    }

    #[test]
    fn given_percent_job_title_when_checking_shell_like_then_it_counts_as_shell() {
        // Given
        let title = "%1";

        // When
        let shell = looks_like_shell_title(AgentKind::Codex, title);

        // Then
        assert!(shell);
    }

    #[test]
    fn given_fg_folder_title_when_checking_shell_like_then_it_counts_as_shell() {
        // Given
        let title = "fg ~/w/app";

        // When
        let shell = looks_like_shell_title(AgentKind::Codex, title);

        // Then
        assert!(shell);
    }

    #[test]
    fn given_folder_named_like_state_and_same_state_word_when_reading_then_state_is_kept() {
        // Given
        let folders = ["running"];

        // When
        let state = read_title_in_folders(AgentKind::Codex, "running | Running", &folders);

        // Then
        assert_eq!(state, Some(Signal::Working));
    }

    #[test]
    fn given_state_thread_and_folder_when_reading_codex_title_then_state_is_kept() {
        // Given
        let folders = ["app", "working"];

        // When
        let state = read_title_in_folders(AgentKind::Codex, "Working | Fix login | app", &folders);

        // Then
        assert_eq!(state, Some(Signal::Working));
    }

    #[test]
    fn given_marked_title_with_slash_when_reading_summary_then_it_is_kept() {
        // Given
        let title = "✳ feat/login";

        // When
        let found = summary(AgentKind::Claude, title);

        // Then
        assert_eq!(found.as_deref(), Some("feat/login"));
    }

    #[test]
    fn given_blank_braille_mark_when_reading_summary_then_it_is_stripped() {
        // Given
        let title = "\u{2800} Fix login";

        // When
        let found = summary(AgentKind::Claude, title);

        // Then
        assert_eq!(found.as_deref(), Some("Fix login"));
    }

    #[test]
    fn given_folder_and_state_with_ancestor_named_working_when_reading_then_state_wins() {
        // Given
        let folders = ["app", "working"];

        // When
        let state = read_title_in_folders(AgentKind::Codex, "Working | app", &folders);

        // Then
        assert_eq!(state, Some(Signal::Working));
    }

    #[test]
    fn given_bare_folder_named_like_permission_when_reading_codex_title_then_it_rests() {
        // Given
        let folders = ["upload-permission", "waiting"];

        // When
        let permission = read_title_in_folders(AgentKind::Codex, "upload-permission", &folders);
        let waiting = read_title_in_folders(AgentKind::Codex, "waiting", &folders);

        // Then
        assert_eq!(permission, Some(Signal::Resting));
        assert_eq!(waiting, Some(Signal::Resting));
    }

    #[test]
    fn given_grok_resting_title_when_reading_summary_then_the_suffix_is_left_out() {
        // Given
        let title = "Fix login - grok";

        // When
        let found = summary(AgentKind::Grok, title);

        // Then
        assert_eq!(found.as_deref(), Some("Fix login"));
    }

    #[test]
    fn given_pi_wrapper_without_spaces_before_separator_when_reading_then_marker_counts() {
        // Given
        let title = "devbox|π : fix-auth - web";

        // When
        let state = read_title(AgentKind::Pi, title);

        // Then
        assert_eq!(state, Some(Signal::Working));
    }

    #[test]
    fn given_folder_named_like_a_state_when_reading_codex_title_then_the_folder_is_ignored() {
        // Given
        let title = "running | Fix login";

        // When
        let without_folder = read_title_in_folders(AgentKind::Codex, title, &["running"]);
        let with_other_folder = read_title_in_folders(AgentKind::Codex, title, &["shop"]);

        // Then
        assert_eq!(without_folder, Some(Signal::Resting));
        assert_eq!(with_other_folder, Some(Signal::Working));
    }

    #[test]
    fn given_a_non_activity_prefix_when_checking_the_agents_mark_then_it_is_not_marked() {
        // Given
        let title = "~ ✓ main";

        // When
        let marked = title_marks_agent(AgentKind::Claude, title);

        // Then
        assert!(!marked);
    }

    #[rstest]
    #[case::job_nothing("jobs", true)]
    #[case::job_percent("fg %1", true)]
    #[case::job_number("exit 1", true)]
    #[case::job_option("jobs -l", true)]
    #[case::fg_sentence("fg contrast", false)]
    #[case::bg_sentence("bg color", false)]
    #[case::capital_prose("Jobs page pagination", false)]
    #[case::exit_prose("Exit code 137 on deploy", false)]
    fn given_title_when_checking_shell_like_then_only_job_commands_count(#[case] title: &str, #[case] expected: bool) {
        // Given
        let input = title;

        // When
        let looked = looks_like_shell_title(AgentKind::Codex, input);

        // Then
        assert_eq!(looked, expected);
    }

    #[rstest]
    #[case::claude_spinner(AgentKind::Claude, "⠋ working", true)]
    #[case::claude_claude_mark(AgentKind::Claude, "✳ rest", true)]
    #[case::claude_foreign_mark(AgentKind::Claude, "✦ working", false)]
    #[case::claude_foreign_check(AgentKind::Claude, "✓ tests", false)]
    #[case::claude_foreign_hourglass(AgentKind::Claude, "⏳ wait", false)]
    #[case::claude_foreign_warning(AgentKind::Claude, "⚠ prod", false)]
    #[case::claude_foreign_triangle(AgentKind::Claude, "▲ page", false)]
    #[case::codex_spinner(AgentKind::Codex, "⠋ working", true)]
    #[case::codex_foreign_check(AgentKind::Codex, "✓ ~/repo", false)]
    #[case::gemini_mark(AgentKind::Gemini, "✦ working", true)]
    #[case::gemini_foreign_triangle(AgentKind::Gemini, "▲ page", false)]
    fn given_title_when_checking_the_kinds_own_mark_then_only_that_kinds_marks_count(
        #[case] kind: AgentKind,
        #[case] title: &str,
        #[case] expected: bool,
    ) {
        // Given
        let input = title;

        // When
        let marked = title_has_own_mark(kind, input);

        // Then
        assert_eq!(marked, expected);
    }

    #[rstest]
    #[case::claude_spinner(AgentKind::Claude, "⠋ working", false)]
    #[case::claude_star(AgentKind::Claude, "✳ rest", true)]
    #[case::claude_check(AgentKind::Claude, "✓ tests", false)]
    #[case::claude_warning(AgentKind::Claude, "⚠ prod", false)]
    #[case::codex_codex_state(AgentKind::Codex, "Working | shop", true)]
    #[case::gemini_working(AgentKind::Gemini, "✦ working", true)]
    #[case::gemini_triangle(AgentKind::Gemini, "▲ page", false)]
    fn given_title_when_checking_the_kinds_distinct_mark_then_only_its_own_glyphs_count(
        #[case] kind: AgentKind,
        #[case] title: &str,
        #[case] expected: bool,
    ) {
        // Given
        let input = title;

        // When
        let marked = title_has_distinct_mark(kind, input);

        // Then
        assert_eq!(marked, expected);
    }

    #[rstest]
    #[case::working_pipe("Working | shop", Some(Signal::Working))]
    #[case::waiting_pipe("Waiting | shop", Some(Signal::Working))]
    #[case::ready_pipe("Ready | shop", Some(Signal::Resting))]
    #[case::permission_pipe("Action Required | shop", Some(Signal::NeedsYou(Need::Permission)))]
    #[case::folder_first_working("shop | Working", Some(Signal::Working))]
    #[case::folder_first_waiting("shop | Waiting", Some(Signal::Working))]
    #[case::folder_first_ready("shop | Ready", Some(Signal::Resting))]
    #[case::spinner_over_folder_state("⠹ ready", Some(Signal::Working))]
    #[case::spinner_over_pipe_state("⠹ Fix login | done", Some(Signal::Working))]
    #[case::plain_state_folder("running", Some(Signal::Working))]
    #[case::plain_starting("Starting", Some(Signal::Working))]
    #[case::plain_waiting("Waiting", Some(Signal::Working))]
    #[case::plain_working("Working", Some(Signal::Working))]
    #[case::plain_thinking("Thinking", Some(Signal::Working))]
    #[case::first_state_wins("Ready | running", Some(Signal::Resting))]
    #[case::permission_after_state("done | shop | Action Required", Some(Signal::NeedsYou(Need::Permission)))]
    fn given_codex_pipe_title_when_reading_activity_then_busy_and_rest_states_differ(
        #[case] title: &str,
        #[case] expected: Option<Signal>,
    ) {
        // Given
        let input = title;

        // When
        let found = read_title(AgentKind::Codex, input);

        // Then
        assert_eq!(found, expected);
    }

    #[rstest]
    #[case::pi_working(AgentKind::Pi, "π : fix-auth - web", Some(Signal::Working))]
    #[case::pi_permission(AgentKind::Pi, "π ! fix-auth - web", Some(Signal::NeedsYou(Need::Permission)))]
    #[case::pi_idle(AgentKind::Pi, "π > fix-auth - web", Some(Signal::Resting))]
    #[case::pi_maintenance(AgentKind::Pi, "⠂ π ~ fix-auth - web", None)]
    #[case::pi_spinner_after_brand(AgentKind::Pi, "Pi ⠋ fix-auth - web", Some(Signal::Working))]
    #[case::pi_wrapped_spinner(AgentKind::Pi, "devbox | π ⠋ fix-auth - web", Some(Signal::Working))]
    #[case::pi_marker_word_in_session(AgentKind::Pi, "π - Compare Pi : Claude - web", Some(Signal::Resting))]
    #[case::pi_bang_word_in_session(AgentKind::Pi, "π - Compare Pi ! Claude - web", Some(Signal::Resting))]
    #[case::pi_asks(AgentKind::Pi, "Pi - action required", Some(Signal::NeedsYou(Need::Permission)))]
    #[case::omp_asks(AgentKind::Pi, "OMP - Action Required", Some(Signal::NeedsYou(Need::Permission)))]
    #[case::omp_works(AgentKind::Pi, "⠋ OMP - action required", Some(Signal::Working))]
    #[case::omp_is_ready(AgentKind::Pi, "OMP ready", Some(Signal::Resting))]
    #[case::pi_session_about_asking(AgentKind::Pi, "Pi - fix action required - web", Some(Signal::Resting))]
    #[case::grok_asks_in_other_letters(
        AgentKind::Grok,
        "! ACTION required - ⠋ - Bash - Fix login - grok",
        Some(Signal::NeedsYou(Need::Permission))
    )]
    #[case::pi_after_a_host(AgentKind::Pi, "host π ! fix - web", Some(Signal::NeedsYou(Need::Permission)))]
    #[case::pi_works_after_a_host(AgentKind::Pi, "host π : fix - web", Some(Signal::Working))]
    #[case::pi_after_a_host_with_a_word_in_session(
        AgentKind::Pi,
        "host π - Compare Pi ! Claude",
        Some(Signal::Resting)
    )]
    #[case::wrapped_opencode_spinner(AgentKind::Opencode, "devbox | ⠋ Fix login", Some(Signal::Working))]
    #[case::wrapped_claude_spinner(AgentKind::Claude, "devbox | ⠋ Fix login", Some(Signal::Working))]
    #[case::claude_rests_with_a_spinner_in_its_name(AgentKind::Claude, "✳ Fix the ⠋ spinner", Some(Signal::Resting))]
    #[case::opencode_working(AgentKind::Opencode, "OC | ⠋ Fix login", Some(Signal::Working))]
    #[case::opencode_idle(AgentKind::Opencode, "▣ OC | Fix login", Some(Signal::Resting))]
    #[case::grok_frame(AgentKind::Grok, "⠋ - Run tests - Fix login - grok", Some(Signal::Working))]
    #[case::grok_permission(
        AgentKind::Grok,
        "⚠ Action required - ⠋ - Bash - Fix login - grok",
        Some(Signal::NeedsYou(Need::Permission))
    )]
    fn given_pi_or_opencode_title_when_reading_activity_then_markers_and_spinners_decide(
        #[case] kind: AgentKind,
        #[case] title: &str,
        #[case] expected: Option<Signal>,
    ) {
        // Given
        let input = title;

        // When
        let found = read_title(kind, input);

        // Then
        assert_eq!(found, expected);
    }

    #[rstest]
    #[case::braille(AgentKind::Claude, "⠂ Fix login", Some("Fix login"))]
    #[case::idle(AgentKind::Claude, "✳ Fix login", Some("Fix login"))]
    #[case::quarter(AgentKind::Claude, "◐ Fix login", Some("Fix login"))]
    #[case::segment(AgentKind::Claude, "ZC | ⠋ Thinking", Some("ZC | Thinking"))]
    #[case::segment_with_a_blank_mark(AgentKind::Claude, "ZC | \u{2800} Thinking", Some("ZC | Thinking"))]
    #[case::interval(AgentKind::Claude, "⏳ Review the change", Some("Review the change"))]
    #[case::plain(AgentKind::Claude, "Fix login", Some("Fix login"))]
    #[case::gemini(AgentKind::Gemini, "✦ Gemini CLI", None)]
    #[case::gemini_working(AgentKind::Gemini, "✦  Working… (web)", None)]
    #[case::gemini_permission(AgentKind::Gemini, "✋  Action Required (web)", None)]
    #[case::gemini_identity_context(AgentKind::Gemini, "Gemini CLI (web)", None)]
    #[case::gemini_work_content(AgentKind::Gemini, "✦ Refactoring parser (web)", Some("Refactoring parser (web)"))]
    #[case::codex_permission(AgentKind::Codex, "app - Action Required", None)]
    #[case::codex_permission_segment(AgentKind::Codex, "Action Required | shop", Some("shop"))]
    #[case::codex_permission_bracketed(AgentKind::Codex, "[ ! ] Action Required | shop", Some("shop"))]
    #[case::opencode_native(AgentKind::Opencode, "OC | Fix login", Some("Fix login"))]
    #[case::opencode_native_spinner(AgentKind::Opencode, "OC | ⠋ Fix login", Some("Fix login"))]
    #[case::opencode_native_state(AgentKind::Opencode, "OC | Working", None)]
    #[case::opencode_header_glyph(AgentKind::Opencode, "▣ OC | Fix login", Some("Fix login"))]
    #[case::grok_frame(AgentKind::Grok, "⠋ - Run tests - Fix login - grok", Some("Fix login"))]
    #[case::grok_frame_dash_session(
        AgentKind::Grok,
        "⠋ - Run tests - Fix login - step 2 - grok",
        Some("Fix login - step 2")
    )]
    #[case::grok_frame_no_session(AgentKind::Grok, "⠋ - Run tests - grok", None)]
    #[case::opencode_wrapped(AgentKind::Opencode, "devbox | OC | Fix login", Some("Fix login"))]
    #[case::opencode_empty(AgentKind::Opencode, "OC | ", None)]
    #[case::opencode_empty_spinner(AgentKind::Opencode, "OC | ⠋ ", None)]
    #[case::gemini_silent_working(AgentKind::Gemini, "⏲  Working… (web)", None)]
    #[case::launch_env(AgentKind::Claude, "FOO=1 claude -c", None)]
    #[case::launch_wrapped(AgentKind::Claude, "npx claude --resume", None)]
    #[case::launch_args(AgentKind::Claude, "claude 'fix the bug'", None)]
    #[case::codex_resume(AgentKind::Codex, "codex resume --last", None)]
    #[case::launch_wrapped_sudo(AgentKind::Claude, "sudo claude", None)]
    #[case::launch_wrapped_sleep(AgentKind::Claude, "caffeinate -i claude", None)]
    #[case::launch_wrapped_mise(AgentKind::Claude, "mise exec -- claude", None)]
    #[case::launch_package(AgentKind::Claude, "npx @anthropic-ai/claude-code", None)]
    #[case::launch_path(AgentKind::Claude, "./claude --resume", None)]
    #[case::real_claude_word(AgentKind::Claude, "Claude hooks fail on restart", Some("Claude hooks fail on restart"))]
    #[case::real_codex_word(AgentKind::Codex, "Codex sandbox permissions", Some("Codex sandbox permissions"))]
    #[case::real_cursor_word(AgentKind::Grok, "Cursor position bug", Some("Cursor position bug"))]
    #[case::real_python_word(AgentKind::Claude, "Python SDK for Claude", Some("Python SDK for Claude"))]
    #[case::real_scoped_package(AgentKind::Claude, "@types/node: bump version", Some("@types/node: bump version"))]
    #[case::codex_repeated_frame(AgentKind::Codex, "⠙ renaming... ⠙ | scratch", Some("renaming... | scratch"))]
    #[case::codex_bare_resume(AgentKind::Codex, "codex resume", None)]
    #[case::launch_pnpm_dlx(AgentKind::Claude, "pnpm dlx claude", None)]
    #[case::launch_mise_x(AgentKind::Claude, "mise x -- claude", None)]
    #[case::launch_sudo_value(AgentKind::Claude, "sudo -u bob claude", None)]
    #[case::launch_caffeinate_time(AgentKind::Claude, "caffeinate -t 3600 claude", None)]
    #[case::launch_login_shell(AgentKind::Claude, "-zsh", None)]
    #[case::real_python_title(AgentKind::Claude, "Python Claude SDK example", Some("Python Claude SDK example"))]
    #[case::real_time_title(AgentKind::Claude, "Time Claude startup", Some("Time Claude startup"))]
    #[case::real_option_word(
        AgentKind::Claude,
        "Claude crashes with --resume flag",
        Some("Claude crashes with --resume flag")
    )]
    #[case::real_dot_env(AgentKind::Codex, "Codex .env support", Some("Codex .env support"))]
    #[case::chain_command(AgentKind::Claude, "cd web && claude", None)]
    #[case::semicolon_command(AgentKind::Claude, "cd web; claude", None)]
    #[case::semicolon_prose(
        AgentKind::Claude,
        "Rename hooks; update Claude docs",
        Some("Rename hooks; update Claude docs")
    )]
    #[case::semicolon_cursor(AgentKind::Grok, "Fix paging; move cursor", Some("Fix paging; move cursor"))]
    #[case::non_latin_slash(AgentKind::Claude, "✳ 修复登录/注册流程", Some("修复登录/注册流程"))]
    #[case::slash_in_prose(
        AgentKind::Claude,
        "Claude /compact fails on resume",
        Some("Claude /compact fails on resume")
    )]
    #[case::tilde_in_prose(
        AgentKind::Codex,
        "Codex ~/.codex config is ignored",
        Some("Codex ~/.codex config is ignored")
    )]
    #[case::paren_in_prose(AgentKind::Claude, "Claude (beta) header support", Some("Claude (beta) header support"))]
    #[case::wrapper_prose(AgentKind::Claude, "Env Claude settings override", Some("Env Claude settings override"))]
    #[case::command_prose(AgentKind::Claude, "Command Claude from a script", Some("Command Claude from a script"))]
    #[case::subcommand_prose(AgentKind::Claude, "Claude config", Some("Claude config"))]
    #[case::command_option_value(AgentKind::Claude, "claude --model opus", None)]
    #[case::command_resume_id(AgentKind::Codex, "codex resume abc123", None)]
    #[case::exec_prose(AgentKind::Codex, "Exec policy rejects git push", Some("Exec policy rejects git push"))]
    #[case::exec_lower_prose(AgentKind::Codex, "exec policy rejects git push", Some("exec policy rejects git push"))]
    #[case::marked_claude_words(AgentKind::Claude, "✳ claude config bug", Some("claude config bug"))]
    #[case::marked_codex_words(AgentKind::Codex, "⠋ codex exec crash", Some("codex exec crash"))]
    #[case::marked_at_word(AgentKind::Claude, "✳ react@19: drop forwardRef", Some("react@19: drop forwardRef"))]
    #[case::marked_leading_slash(AgentKind::Claude, "✳ /compact fails on resume", Some("/compact fails on resume"))]
    #[case::marked_leading_tilde(AgentKind::Codex, "✳ ~/.codex config is ignored", Some("~/.codex config is ignored"))]
    #[case::launch_exec(AgentKind::Codex, "exec codex", None)]
    #[case::launch_exec_env(AgentKind::Codex, "exec env FOO=1 codex", None)]
    #[case::launch_exec_env_workdir(AgentKind::Codex, "exec env -C /srv/app codex", None)]
    #[case::launch_mise_tool(AgentKind::Claude, "mise exec node@22 -- claude", None)]
    #[case::claude_permission_word(AgentKind::Claude, "✳ Fix upload permission", Some("Fix upload permission"))]
    #[case::claude_waiting_word(
        AgentKind::Claude,
        "⠂ Find why the queue is waiting",
        Some("Find why the queue is waiting")
    )]
    #[case::running_with_context(
        AgentKind::Claude,
        "Running (tests) in CI (local)",
        Some("Running (tests) in CI (local)")
    )]
    #[case::done_segment(AgentKind::Claude, "Done | release notes", Some("Done | release notes"))]
    #[case::shell_prompt(AgentKind::Claude, "user@mac: ~/orca", None)]
    #[case::shell_prompt_short(AgentKind::Claude, "user@mac:~", None)]
    #[case::launch_command(AgentKind::Claude, "claude --resume", None)]
    #[case::pi_session(AgentKind::Pi, "π - fix-auth - web", Some("fix-auth - web"))]
    #[case::identity(AgentKind::Claude, "Claude Code", None)]
    #[case::identity_status(AgentKind::Codex, "Codex ready", None)]
    #[case::context(AgentKind::Gemini, "◇ Ready (app)", None)]
    #[case::folder(AgentKind::Claude, "~/work/app", None)]
    #[case::slashes(AgentKind::Claude, "shop/packages", None)]
    #[case::shell(AgentKind::Claude, "zsh", None)]
    #[case::glyph_only(AgentKind::Claude, "⠋", None)]
    #[case::empty(AgentKind::Claude, "", None)]
    fn given_terminal_title_when_reading_a_summary_then_only_the_work_is_left(
        #[case] kind: AgentKind,
        #[case] title: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let input = title;

        // When
        let found = summary(kind, input);

        // Then
        assert_eq!(found.as_deref(), expected);
    }

    #[rstest]
    #[case::state_and_folder("Working | shop", &["shop"], None)]
    #[case::folder_and_state("shop | Ready", &["shop"], None)]
    #[case::state_and_name("Working | Codex", &[], None)]
    #[case::real_pipe("Fix login | shop", &["shop"], Some("Fix login"))]
    #[case::state_then_work("Working | Fix login", &[], Some("Fix login"))]
    #[case::ready_then_work("Ready | Fix login", &[], Some("Fix login"))]
    #[case::action_then_work("Action Required | Fix login", &[], Some("Fix login"))]
    #[case::state_work_folder("Working | Fix login | shop", &["shop"], Some("Fix login"))]
    #[case::shortened_folder("Working | killerwhale-title-sum...", &["killerwhale-title-summary"], None)]
    #[case::repeated_frame_and_folder("⠙ Working ⠙ | shop", &["shop"], None)]
    #[case::waiting_pipe("Waiting | shop", &["shop"], None)]
    #[case::starting_pipe("Starting | shop", &["shop"], None)]
    fn given_codex_pipe_title_when_reading_with_its_folders_then_only_state_and_folder_is_no_summary(
        #[case] title: &str,
        #[case] folders: &[&str],
        #[case] expected: Option<&str>,
    ) {
        // Given
        let input = title;

        // When
        let found = summary_with(AgentKind::Codex, input, folders);

        // Then
        assert_eq!(found.as_deref(), expected);
    }

    #[rstest]
    #[case::folder_only("π - web", &["web"], None)]
    #[case::folder_only_spinner("⠋ π - web", &["web"], None)]
    #[case::folder_only_colon("π: web", &["web"], None)]
    #[case::folder_only_pi_brand("Pi - web", &["web"], None)]
    #[case::folder_only_omp_brand("OMP - web", &["web"], None)]
    #[case::session_and_folder("π - fix-auth - web", &["web"], Some("fix-auth"))]
    #[case::session_and_folder_pi_brand("Pi - fix-auth - web", &["web"], Some("fix-auth"))]
    #[case::session_and_folder_omp_brand("⠋ OMP - fix-auth - web", &["web"], Some("fix-auth"))]
    #[case::session_permission_word("π - fix permission - web", &["web"], Some("fix permission"))]
    #[case::session_alias_word("π - pi extension cleanup - web", &["web"], Some("pi extension cleanup"))]
    #[case::compaction("⠂ π ~ fix-auth - web", &["web"], Some("fix-auth"))]
    #[case::compaction_folder_only("⠂ π ~ web", &["web"], None)]
    #[case::compaction_without_spinner("π ~ fix-auth - web", &["web"], None)]
    #[case::brand_only("Pi", &[], None)]
    #[case::state_only("OMP - action required", &[], None)]
    #[case::prose_not_brand("pilot - fix", &[], Some("pilot - fix"))]
    fn given_pi_title_when_reading_with_its_folders_then_only_the_session_is_left(
        #[case] title: &str,
        #[case] folders: &[&str],
        #[case] expected: Option<&str>,
    ) {
        // Given
        let input = title;

        // When
        let found = summary_with(AgentKind::Pi, input, folders);

        // Then
        assert_eq!(found.as_deref(), expected);
    }

    #[rstest]
    #[case(AgentKind::Claude, "⠂ Fix login", Some(Signal::Working))]
    #[case(AgentKind::Claude, "✳ Fix login", Some(Signal::Resting))]
    #[case(AgentKind::Claude, "~/work/app", None)]
    #[case(AgentKind::Claude, "✳ ask permission", Some(Signal::Resting))]
    #[case(AgentKind::Codex, "⠹ app", Some(Signal::Working))]
    #[case(AgentKind::Codex, "app - Action Required", Some(Signal::NeedsYou(Need::Permission)))]
    #[case(AgentKind::Codex, "Action Required | shop", Some(Signal::NeedsYou(Need::Permission)))]
    #[case(AgentKind::Codex, "[ ! ] Action Required | shop", Some(Signal::NeedsYou(Need::Permission)))]
    #[case(AgentKind::Codex, "app", Some(Signal::Resting))]
    #[case(AgentKind::Gemini, "✋ Action required (app)", Some(Signal::NeedsYou(Need::Permission)))]
    #[case(AgentKind::Gemini, "◇ Ready (app)", Some(Signal::Resting))]
    #[case(AgentKind::Grok, "", None)]
    fn given_title_when_reading_then_activity_follows_the_agents_marks(
        #[case] kind: AgentKind,
        #[case] title: &str,
        #[case] expected: Option<Signal>,
    ) {
        // Given
        let input = title;

        // When
        let signal = read_title(kind, input);

        // Then
        assert_eq!(signal, expected);
    }
}
