//! What a subagent does, in a tab that looks like a terminal. Nobody can type there, because nobody would read it.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement, ParentElement, Render,
    Styled, Task, Window, div,
};
use kw_app::api::{Reply, Request};
use kw_core::agent::Subagent;
use kw_core::graph::NodeState;
use kw_core::project::Millis;
use kw_core::session::GridSize;
use kw_core::story::{Ending, Entry, Member, Place, Story, Unseen};

use crate::emulator::Emulator;
use crate::ghostty::Settings;
use crate::store::Store;
use crate::terminal::{TerminalView, Wire};
use crate::theme::{self, Palette, dp};

/// How often is looked for more.
const PULSE: Duration = Duration::from_secs(1);
/// One that is over can go on, but seldom does.
const REST: Duration = Duration::from_secs(5);
/// Keys and drawing have their turn while much is read.
const BREATH: Duration = Duration::from_millis(1);
/// The last words of a subagent can come after its end was told.
const TRIES: u8 = 5;
/// Calls whose answers may still come.
const MOST_CALLS: usize = 64;
const FIRST_SIZE: GridSize = GridSize { cols: 80, rows: 24 };

const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const RED: &str = "\x1b[31m";
const GREEN: &str = "\x1b[32m";
const CYAN: &str = "\x1b[36m";
const PLAIN: &str = "\x1b[0m";
/// Everything is gone, and there is no cursor, because there is nothing to type.
const ANEW: &str = "\x1bc\x1b[3J\x1b[?25l";

/// Turns what was written down into what a terminal shows.
#[derive(Debug, Default)]
pub struct Script {
    /// The last one is the newest.
    calls: VecDeque<(String, String)>,
    /// The call that was shown last, as long as nothing came after it.
    open: Option<String>,
    has_begun: bool,
}

/// Text of an agent, or of a program it has run. It must not do anything to the terminal, such as filling the clipboard.
fn harmless(text: &str) -> String {
    let mut shown = String::with_capacity(text.len());
    let mut letters = text.chars().peekable();
    while let Some(letter) = letters.next() {
        match letter {
            '\x1b' => pass_sequence(&mut letters),
            '\u{9b}' => pass_parameters(&mut letters),
            '\n' => shown.push_str("\r\n"),
            '\t' => shown.push('\t'),
            // Progress is written over itself, and here every state of it would stand beside the next.
            '\r' if letters.peek() != Some(&'\n') => shown.push_str("\r\n"),
            letter if letter.is_control() => {}
            letter => shown.push(letter),
        }
    }
    shown
}

type Letters<'a> = std::iter::Peekable<std::str::Chars<'a>>;

fn pass_sequence(letters: &mut Letters<'_>) {
    match letters.peek() {
        Some('[') => {
            letters.next();
            pass_parameters(letters);
        }
        // Titles, links, and the clipboard. They end with a bell, or with an escape and a backslash.
        Some(']' | 'P' | '^' | '_' | 'X') => {
            while let Some(letter) = letters.next_if(|letter| *letter != '\n') {
                if letter == '\x07' || letter == '\u{9c}' {
                    return;
                }
                if letter == '\x1b' {
                    letters.next_if_eq(&'\\');
                    return;
                }
            }
        }
        Some('(' | ')' | '*' | '+' | '#' | '%' | ' ') => {
            letters.next();
            letters.next_if(|letter| *letter != '\n');
        }
        Some(letter) if !letter.is_control() => {
            letters.next();
        }
        _ => {}
    }
}

fn pass_parameters(letters: &mut Letters<'_>) {
    while letters.next_if(|letter| matches!(letter, '\x20'..='\x3f')).is_some() {}
    letters.next_if(|letter| matches!(letter, '\x40'..='\x7e'));
}

/// The first line, when there is more.
fn title(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    let short: String = line.chars().take(100).collect();
    if short.len() < text.len() { format!("{short}\u{2026}") } else { short }
}

impl Script {
    /// A blank line between what does not belong together.
    fn part(&mut self, shown: &mut String) {
        if std::mem::replace(&mut self.has_begun, true) {
            shown.push_str("\r\n");
        }
        self.open = None;
    }

    pub fn begins_anew(&mut self) -> String {
        *self = Self::default();
        ANEW.to_owned()
    }

    pub fn draw(&mut self, entries: &[Entry]) -> String {
        let mut shown = String::new();
        for entry in entries {
            self.add(entry, &mut shown);
        }
        shown
    }

    fn line(shown: &mut String, style: &str, text: &str) {
        // Lines of a text each have the style, so that it does not go on where somebody else writes.
        for line in harmless(text).split("\r\n") {
            // Writing into a text cannot fail.
            let _ = write!(shown, "{style}{line}{PLAIN}\r\n");
        }
    }

    fn add(&mut self, entry: &Entry, shown: &mut String) {
        match entry {
            Entry::Asked(text) => {
                self.part(shown);
                Self::line(shown, BOLD, &format!("> {text}"));
            }
            Entry::Said(text) => {
                self.part(shown);
                Self::line(shown, "", text);
            }
            Entry::Thought(text) => {
                self.part(shown);
                Self::line(shown, DIM, text);
            }
            Entry::Called { call, tool, what } => {
                self.part(shown);
                let text = tool.as_ref().map_or_else(|| format!("$ {what}"), |tool| format!("{tool} {what}"));
                Self::line(shown, CYAN, text.trim_end());
                self.open.clone_from(call);
                if let Some(call) = call {
                    if self.calls.len() >= MOST_CALLS {
                        self.calls.pop_front();
                    }
                    self.calls.push_back((call.clone(), title(&text)));
                }
            }
            Entry::Answered { call, text, has_failed } => {
                let at = self.calls.iter().position(|(own, _)| Some(own) == call.as_ref());
                let asked = at.and_then(|at| self.calls.remove(at)).map(|(_, title)| title);
                // Several run at once, and somebody else came between.
                let is_next = call.is_none() || self.open == *call;
                if !is_next {
                    self.part(shown);
                    if let Some(asked) = asked {
                        Self::line(shown, DIM, &asked);
                    }
                }
                self.open = None;
                self.has_begun = true;
                if *has_failed {
                    Self::line(shown, RED, t!("Failed"));
                }
                if !text.is_empty() {
                    Self::line(shown, "", text);
                }
            }
            Entry::Changed { path, lines } => {
                self.part(shown);
                Self::line(shown, BOLD, path);
                for line in lines {
                    let style = match line.as_bytes().first() {
                        Some(b'+') => GREEN,
                        Some(b'-') => RED,
                        Some(b'@') => DIM,
                        _ => "",
                    };
                    Self::line(shown, style, line);
                }
            }
            Entry::Summed => {
                self.part(shown);
                Self::line(shown, DIM, t!("The conversation was too long and was summarized."));
            }
            Entry::LeftOut => {
                self.part(shown);
                Self::line(shown, DIM, t!("What came in between is left out, because it is long."));
            }
            Entry::Over(_) => {}
        }
    }
}

/// Why a click on a subagent shows nothing of it.
pub fn why_unseen(why: Unseen) -> String {
    match why {
        Unseen::Program => {
            t!("This subagent is a program of its own, and nobody knows where it writes down what it does.").to_owned()
        }
        Unseen::NotKept(kind) => {
            t!("{agent} does not write down what each of its subagents does.", agent = kind.label())
        }
        Unseen::NoConversation => t!("It is not known in which conversation this subagent was started.").to_owned(),
    }
}

/// There is nobody who could say which size is the right one, so the view gets every one it asks for.
struct Fit(async_channel::Sender<GridSize>);

impl Wire for Fit {
    fn send(&self, _: Vec<u8>) {}

    fn resize(&self, size: GridSize) {
        // Without a limit it is never full, and without a view nobody needs it.
        let _ = self.0.try_send(size);
    }
}

pub struct Watching {
    member: Member,
    store: Entity<Store>,
    view: Option<Entity<TerminalView>>,
    script: Script,
    place: Option<Place>,
    /// As it was written down last. Nothing came after it.
    ending: Option<Ending>,
    tries: u8,
    /// Since when its agent does what it did at the last look.
    agent_since: Option<Millis>,
    has_looked: bool,
    /// Nothing more was to be read the last time.
    is_read: bool,
    /// Something of it is in the view.
    has_shown: bool,
    trouble: Option<String>,
    focus: FocusHandle,
    /// Only while somebody sees it.
    reading: Option<Task<()>>,
    _sizes: Task<()>,
}

impl Focusable for Watching {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.as_ref().map_or_else(|| self.focus.clone(), |view| view.focus_handle(cx))
    }
}

impl Watching {
    pub fn new(member: Member, store: Entity<Store>, settings: &Rc<Settings>, cx: &mut Context<Self>) -> Self {
        let (fit, sizes) = async_channel::unbounded();
        let emulator = kw_term::blank(FIRST_SIZE)
            .map_err(|error| error.to_string())
            .and_then(|blank| Emulator::new(&blank, FIRST_SIZE, settings).map_err(|error| error.to_string()));
        let (view, trouble) = match emulator {
            Ok(mut emulator) => {
                emulator.feed(ANEW.as_bytes());
                (Some(cx.new(|cx| TerminalView::new(emulator, settings, Fit(fit), cx).read_only())), None)
            }
            Err(error) => (None, Some(t!("the terminal cannot be shown: {error}", error = error))),
        };
        let shown = view.as_ref().map(Entity::downgrade);
        let _sizes = cx.spawn(async move |_, cx| {
            while let (Some(shown), Ok(size)) = (&shown, sizes.recv().await) {
                if shown.update(cx, |view, cx| view.resized(size, cx)).is_err() {
                    return;
                }
            }
        });
        // What is known about it here changes while nothing is written down.
        cx.observe(&store, |_, _, cx| cx.notify()).detach();
        Self {
            member,
            store,
            view,
            script: Script::default(),
            place: None,
            ending: None,
            tries: 0,
            agent_since: None,
            has_looked: false,
            is_read: false,
            has_shown: false,
            trouble,
            focus: cx.focus_handle(),
            reading: None,
            _sizes,
        }
    }

    /// For tests.
    pub fn view(&self) -> Option<&Entity<TerminalView>> {
        self.view.as_ref()
    }

    /// Why nothing new comes, for tests.
    pub fn trouble(&self) -> Option<&str> {
        self.trouble.as_deref()
    }

    pub fn set_look(&mut self, settings: &Settings, cx: &mut Context<Self>) {
        if let Some(view) = &self.view {
            view.update(cx, |view, cx| view.set_look(settings, cx));
        }
    }

    /// What nobody sees is not read.
    pub fn is_seen(&mut self, is_seen: bool, cx: &mut Context<Self>) {
        if is_seen == self.reading.is_some() {
            return;
        }
        self.reading = is_seen.then(|| {
            cx.spawn(async move |this, cx| {
                while let Ok(asked) = this.update(cx, |watching, cx| watching.ask(cx)) {
                    let (asks_end, reply) = asked;
                    let reply = reply.await;
                    let Ok(pause) = this.update(cx, |watching, cx| {
                        let pause = watching.take(reply.map_err(|failure| failure.message), asks_end, cx);
                        cx.notify();
                        pause
                    }) else {
                        return;
                    };
                    cx.background_executor().timer(pause).await;
                }
            })
        });
    }

    fn ask(&self, cx: &App) -> (bool, Task<Result<Reply, kw_app::api::Failure>>) {
        let asks_end = self.is_read && self.ending.is_none() && self.tries < TRIES && !self.is_alive(cx);
        let mut member = self.member.clone();
        // It can have become known since the tab was opened.
        let known = self.store.read(cx).last_known(&self.member).and_then(|known| known.conversation.clone());
        member.conversation = known.or(member.conversation);
        let request = Request::ReadSubagent { member, from: self.place, asks_end };
        (asks_end, self.store.read(cx).request(request, cx))
    }

    /// Returns how long to wait until there may be more.
    /// Without a terminal there is nothing to show it in, and that stays what is wrong.
    fn trouble_with(&mut self, trouble: Option<String>) {
        if self.view.is_some() {
            self.trouble = trouble;
        }
    }

    fn take(&mut self, reply: Result<Reply, String>, asks_end: bool, cx: &mut Context<Self>) -> Duration {
        let story = match reply {
            Ok(Reply::Story(story)) => story,
            Ok(_) => Story::default(),
            Err(why) => {
                self.trouble_with(Some(why));
                return REST;
            }
        };
        self.trouble_with(None);
        self.has_looked = true;
        let is_alive = self.is_alive(cx);
        // Its agent notes an end at the latest when it does something else. The whole conversation is read for that.
        let agent = self.store.read(cx).state.agents.iter().find(|agent| agent.id == self.member.agent);
        let agent_since = agent.map(|agent| agent.status.since);
        let has_turned = std::mem::replace(&mut self.agent_since, agent_since) != agent_since;
        // One that writes works, also when nobody has told that it does.
        if is_alive || has_turned || !story.entries.is_empty() {
            self.tries = 0;
        }
        self.is_read = !story.has_more;
        // It was there before, and what it said stays. Something else has to be there for it to be replaced.
        if story.place.is_none() {
            return self.rest(asks_end, story.ending, is_alive);
        }
        let mut shown = if story.is_anew { self.script.begins_anew() } else { String::new() };
        self.has_shown &= !story.is_anew;
        let has_answers = story.entries.iter().any(|entry| matches!(entry, Entry::Answered { .. }));
        if !self.has_shown && !story.entries.is_empty() && !self.member.keeps_answers() && !has_answers {
            let note =
                t!("{agent} writes down what it does, but not what comes back.", agent = self.member.kind.label());
            self.script.part(&mut shown);
            Script::line(&mut shown, DIM, &note);
        }
        self.has_shown |= !story.entries.is_empty();
        shown.push_str(&self.script.draw(&story.entries));
        if let Some(view) = self.view.as_ref().filter(|_| !shown.is_empty()) {
            view.update(cx, |view, cx| view.feed(shown.as_bytes(), cx));
        }
        self.place = story.place;
        if story.is_anew {
            self.ending = None;
            self.tries = 0;
        }
        // The answer to the last call of one that is over can come after its end, and begins nothing.
        if let Some(last) = story.entries.iter().rfind(|entry| !matches!(entry, Entry::Answered { .. })) {
            self.ending = if let Entry::Over(ending) = last { Some(*ending) } else { None };
        }
        if story.has_more {
            return BREATH;
        }
        self.rest(asks_end, story.ending, is_alive)
    }

    /// Takes what its agent has noted about the end. Returns how long to wait.
    fn rest(&mut self, asks_end: bool, noted: Option<Ending>, is_alive: bool) -> Duration {
        if asks_end {
            self.tries += 1;
            self.ending = self.ending.or(noted);
        }
        if is_alive || (self.ending.is_none() && self.tries < TRIES) { PULSE } else { REST }
    }

    fn known<'a>(&self, cx: &'a App) -> Option<&'a Subagent> {
        self.store.read(cx).subagent(&self.member)
    }

    fn is_alive(&self, cx: &App) -> bool {
        self.known(cx).is_some_and(Subagent::is_alive)
    }

    /// Whether it goes on, when that is known. Its agent forgets those that have ended with its next turn.
    fn goes_on(&self, cx: &App) -> Option<bool> {
        let store = self.store.read(cx);
        let was = || store.last_known(&self.member).filter(|last| !last.is_alive());
        store.subagent(&self.member).or_else(was).map(Subagent::is_alive)
    }

    pub fn state(&self, cx: &App) -> NodeState {
        match (self.goes_on(cx), self.ending) {
            (Some(true), _) => NodeState::Working,
            (_, Some(Ending::Completed)) => NodeState::Done,
            (_, Some(Ending::Failed)) => NodeState::Failed,
            (_, Some(Ending::Stopped)) => NodeState::Stopped,
            // That nothing was told about it is no sign that it works, nor that it has ended.
            (Some(false) | None, None) => NodeState::Unknown,
        }
    }

    /// How it ended. None while it works.
    pub fn end(&self, cx: &App) -> Option<&'static str> {
        Some(match (self.goes_on(cx), self.ending) {
            (Some(true), _) => return None,
            (_, Some(Ending::Completed)) => t!("It is done."),
            (_, Some(Ending::Failed)) => t!("It has failed."),
            (_, Some(Ending::Stopped)) => t!("It was stopped."),
            (Some(false), None) => t!("It has ended. Nobody has noted how."),
            (None, None) => t!("It is not known whether it still works."),
        })
    }
}

impl Render for Watching {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let waits = match &self.view {
            Some(_) if self.has_shown => None,
            _ if !self.has_looked => Some(""),
            _ if self.is_alive(cx) => Some(t!("It has not written down anything yet.")),
            _ => Some(t!("Nothing that it has written down was found.")),
        };
        let waits = waits.map(|text| {
            div().absolute().top_0().left_0().p(dp(12.0)).text_color(palette.dim).text_size(theme::BODY).child(text)
        });
        let trouble = self.trouble.clone().map(|why| {
            let row = div().flex().flex_none().items_center().gap(dp(8.0)).px(dp(12.0)).py(dp(6.0));
            let row = row.bg(palette.panel).border_t_1().border_color(palette.line).text_size(theme::BODY);
            row.child(palette.mark(NodeState::Failed)).child(div().flex_1().min_w_0().child(why))
        });
        let content = div().flex_1().min_h_0().relative().children(self.view.clone()).children(waits);
        let whole = div().size_full().flex().flex_col().child(content).children(trouble);
        if self.view.is_some() { whole } else { whole.track_focus(&self.focus) }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::colors("\x1b[31mred\x1b[0m", "red")]
    #[case::clipboard("a\x1b]52;c;aGk=\x07b", "ab")]
    #[case::title_that_ends_with_an_escape("a\x1b]0;x\x1b\\b", "ab")]
    #[case::one_letter_for_two("a\u{9b}2Jb", "ab")]
    #[case::cut_off("a\x1b[", "a")]
    #[case::title_without_an_end("a\x1b]0;x\nb", "a\r\nb")]
    #[case::bell_and_nothing_else("a\x07\x00b", "ab")]
    #[case::lines_of_windows("a\r\nb", "a\r\nb")]
    #[case::progress("1%\r2%", "1%\r\n2%")]
    #[case::korean("\u{d55c}\u{ae00}\tx", "\u{d55c}\u{ae00}\tx")]
    fn given_text_that_would_change_a_terminal_when_cleaning_then_only_what_can_be_read_stays(
        #[case] text: &str,
        #[case] expected: &str,
    ) {
        // Given
        let text = text.to_owned();

        // When
        let shown = harmless(&text);

        // Then
        assert_eq!(shown, expected);
    }
}
