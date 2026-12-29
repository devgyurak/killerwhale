//! One screen for everything that is in `settings.toml`.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Div, MouseButton, Pixels, Point, ScrollHandle, SharedString, Stateful, Window, div,
};
use gpui_component::input::Input;
use kw_app::api::{Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::awake::AwakeMode;
use kw_core::graph::NodeState;
use kw_core::radar::RadarMode;
use kw_core::settings::Settings;
use kw_core::ui::StartsWith;
use kw_core::words::{Language, text};

use crate::assets::{CHECK, icon};
use crate::backups;
use crate::commands::{Command, PLACES};
use crate::dialogs::{Field, Modal};
use crate::link::off_thread;
use crate::look::LookForm;
use crate::shell::Shell;
use crate::shortcuts::{Edit, Piece, Recording, Slot};
use crate::theme::{self, Palette, dp};
use crate::versions::{asked_text, check_text};
use crate::words::name_of_system;

/// Problems of the file that are shown. The first one is what the user repairs first.
const MOST_PROBLEMS: usize = 3;
/// How wide the screen is, and the list of its parts.
pub(crate) const WIDE: f32 = 780.0;
const PARTS_WIDE: f32 = 150.0;
/// The parts are left out in a window that is not as wide as this.
const ROOM_FOR_PARTS: f32 = 620.0;
/// How high a line of a remark is.
const REMARK: f32 = 21.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Look,
    Terminals,
    Agents,
    Editor,
    Notifications,
    Network,
    Backup,
    Shortcuts,
}

const PARTS: [Part; 8] = [
    Part::Look,
    Part::Terminals,
    Part::Agents,
    Part::Editor,
    Part::Notifications,
    Part::Network,
    Part::Backup,
    Part::Shortcuts,
];

impl Part {
    fn name(self) -> &'static str {
        match self {
            Self::Look => t!("Look"),
            Self::Terminals => t!("Terminals"),
            Self::Agents => t!("Agents"),
            Self::Editor => t!("Files and changes"),
            Self::Notifications => t!("Notifications"),
            Self::Network => t!("Network"),
            Self::Backup => t!("Backup"),
            Self::Shortcuts => t!("Keyboard shortcuts"),
        }
    }

    fn about(self) -> Option<&'static str> {
        match self {
            Self::Notifications => Some(t!(
                "Sent while the window is closed or in the background. What is off here is still in the sidebar and the status bar."
            )),
            Self::Network => Some(t!("What killerwhale asks for on the internet by itself.")),
            _ => None,
        }
    }
}

/// How a setting is changed.
#[derive(Clone, Copy)]
enum Control {
    Switch(fn(&Settings) -> bool, fn(&mut Settings, bool)),
    /// Names of the choices, the one that counts now, and what takes another one.
    Choice(&'static [&'static str], fn(&Settings) -> Option<usize>, fn(&mut Settings, usize)),
    TextSize,
    Letters,
    Ground,
    Theme,
    /// Depends on which agents are there.
    FirstAgent,
}

/// One setting of the file.
pub(crate) struct Line {
    /// As in the file: `editor.wrap`.
    id: &'static str,
    part: Part,
    name: &'static str,
    about: &'static str,
    control: Control,
}

const AWAKE: [AwakeMode; 3] = [AwakeMode::Off, AwakeMode::Agents, AwakeMode::Always];
const COMEBACKS: [Option<bool>; 3] = [None, Some(false), Some(true)];
const LANGUAGES: [Option<Language>; 3] = [None, Some(Language::English), Some(Language::Korean)];
const WATCHES: [RadarMode; 3] = [RadarMode::Off, RadarMode::Show, RadarMode::Tell];

macro_rules! lines {
    ($($part:ident $id:literal: $name:literal, $about:literal => $control:expr;)*) => {
        &[$(Line { id: $id, part: Part::$part, name: $name, about: $about, control: $control }),*]
    };
}

macro_rules! switch {
    ($($field:ident).+) => {
        Control::Switch(|settings| settings.$($field).+, |settings, is_on| settings.$($field).+ = is_on)
    };
}

/// All of the file but the shortcuts, which have a line for each command. A test fails when one is missing.
const LINES: &[Line] = lines! {
    Look "language": "Language", "Of the window. The terminals and kw have their own." => Control::Choice(
        // Each by its own name, so that whoever cannot read the others finds it.
        &["As the system", "English", "\u{d55c}\u{ad6d}\u{c5b4}"],
        |settings| LANGUAGES.iter().position(|language| *language == settings.language),
        |settings, nth| settings.language = LANGUAGES.get(nth).copied().flatten(),
    );
    Look "text_size": "Text size of the window", "Of everything but the terminals." => Control::TextSize;
    Look "window.menu_bar": "Agents in the menu bar", "An icon tells how many work and wait, also while the window is closed." => switch!(window.menu_bar);
    Terminals "terminal.background": "Terminal background", "Another one than in your Ghostty." => Control::Ground;
    Terminals "terminal.larger": "Text size of terminals", "Larger or smaller than in your Ghostty." => Control::Letters;
    Terminals "terminal.theme": "Terminal theme", "One of Ghostty." => Control::Theme;
    Agents "start_with": "What starts in a new worktree", "A terminal, or an agent right away." => Control::FirstAgent;
    Agents "agents.watch_conflicts": "Watch for conflicts between worktrees", "Marks worktrees that would conflict in the sidebar, and can tell the agents that work in them." => Control::Choice(
        &["Off", "Show", "Tell agents"],
        |settings| WATCHES.iter().position(|mode| *mode == settings.agents.watches),
        |settings, nth| settings.agents.watches = WATCHES.get(nth).copied().unwrap_or_default(),
    );
    Agents "agents.go_on_after_limit": "Go on after a usage limit", "Agents that a limit has stopped go on by themselves when it is over, which spends usage." => Control::Choice(
        // It spends usage, so a question that was not asked yet must not look like an answer.
        &["Ask me", "No", "Yes"],
        |settings| COMEBACKS.iter().position(|choice| *choice == settings.agents.goes_on),
        |settings, nth| settings.agents.goes_on = COMEBACKS.get(nth).copied().flatten(),
    );
    Agents "agents.stay_awake": "Keep the computer awake", "Never, while an agent works, or as long as killerwhale runs." => Control::Choice(
        &["Never", "With agents", "Always"],
        |settings| AWAKE.iter().position(|mode| *mode == settings.agents.awake),
        |settings, nth| settings.agents.awake = AWAKE.get(nth).copied().unwrap_or_default(),
    );
    Agents "agents.add_hooks": "Let agents report what they do", "Adds hooks to the settings of installed agents. Hooks that are there stay when this is turned off." => switch!(agents.adds_hooks);
    Editor "editor.wrap": "Wrap long lines in files", "" => switch!(edit.wraps);
    Editor "editor.save_automatically": "Save files automatically", "Shortly after you stop typing." => switch!(edit.saves_alone);
    Editor "editor.markdown_preview": "Open Markdown files with their preview", "" => switch!(edit.previews);
    Editor "editor.language_servers": "Use language servers and linters", "Those that are installed on this computer." => switch!(edit.asks_servers);
    Editor "changes.side_by_side": "Changes side by side", "Before on the left, after on the right." => switch!(review.is_split);
    Editor "changes.wrap": "Wrap long lines in changes", "" => switch!(review.wraps);
    Editor "changes.show_whitespace": "Show changes of only whitespace", "" => switch!(review.shows_whitespace);
    Editor "changes.show_classes": "Show changes as a class diagram first", "" => switch!(review.shows_classes);
    Notifications "notifications.permission": "An agent asks for permission", "" => switch!(notifications.permission);
    Notifications "notifications.question": "An agent asks you something", "" => switch!(notifications.question);
    Notifications "notifications.done": "An agent is done", "" => switch!(notifications.done);
    Notifications "notifications.failed": "An agent has failed", "" => switch!(notifications.failed);
    Notifications "notifications.decision": "A run needs a decision", "" => switch!(notifications.decision);
    Network "editor.web_pictures": "Load pictures from the web in Markdown", "Whoever has them there learns that you look at them." => switch!(edit.web_pictures);
    Network "window.new_versions": "Tell about new versions of killerwhale", "Asks GitHub once a day, and at a start when the last answer is a few hours old. The question says nothing about you." => switch!(window.new_versions);
};

impl Line {
    /// Can it do anything on this system?
    fn is_here(&self) -> bool {
        cfg!(target_os = "macos") || self.id != "window.menu_bar"
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Row {
    Line(&'static Line),
    /// The button beside a setting that asks GitHub now.
    CheckVersion,
    /// Not a setting: opens a dialog of its own.
    Backup,
    /// The shortcuts of a command.
    Keys(&'static Command),
}

impl Row {
    fn part(self) -> Part {
        match self {
            Self::Line(line) => line.part,
            Self::CheckVersion => Part::Network,
            Self::Backup => Part::Backup,
            Self::Keys(_) => Part::Shortcuts,
        }
    }

    /// What it stands below: the name of its part, and for commands also that of their menu.
    fn group(self) -> (Part, Option<&'static str>) {
        match self {
            Self::Line(line) => (line.part, None),
            Self::CheckVersion => (Part::Network, None),
            Self::Backup => (Part::Backup, None),
            Self::Keys(command) => (Part::Shortcuts, Some(command.place.name())),
        }
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Line(line) => line.id,
            Self::CheckVersion => "check-version",
            Self::Backup => "backup",
            Self::Keys(command) => command.id,
        }
    }

    pub(crate) fn is_of(self, id: &str) -> bool {
        matches!(self, Self::Keys(command) if command.id == id)
    }
}

const BACKUP: [&str; 2] = [
    later!("Encrypted backup of all settings"),
    later!("In a git repository of yours. Brings them to another computer, or back to this one."),
];
const OF_BACKUP: &str = later!("restore password encryption sync");

/// What can be looked for: as it is shown, and in English, as it stands in what others write about killerwhale.
fn in_all_languages(texts: &[&'static str]) -> String {
    texts.iter().flat_map(|own| [text(own), " ", own, " "]).collect::<String>().to_lowercase()
}

/// What the table of settings shows. Its texts are not marked one by one.
#[cfg(test)]
pub(crate) fn texts_of_lines() -> impl Iterator<Item = &'static str> {
    LINES.iter().flat_map(|line| {
        let choices = if let Control::Choice(names, ..) = line.control { names } else { &[] };
        choices.iter().copied().chain([line.name, line.about]).filter(|text| !text.is_empty() && text.is_ascii())
    })
}

fn finds_backup(text: &str) -> bool {
    let all = in_all_languages(&[BACKUP[0], BACKUP[1], OF_BACKUP]);
    text.split_whitespace().all(|word| all.contains(&word.to_lowercase()))
}

/// Whose name, place in the file, or explanation has all these words.
fn line_matches(line: &Line, text: &str, with_button: bool) -> bool {
    let words: Vec<_> = text.split_whitespace().map(str::to_lowercase).collect();
    let choices = if let Control::Choice(names, ..) = line.control { names } else { &[] };
    let own = in_all_languages(&[line.name, line.about]) + &in_all_languages(choices);
    let own = if with_button && line.id == "window.new_versions" {
        format!("{own} {}", in_all_languages(&[later!("Check for a new version")]))
    } else {
        own
    };
    let all = [&own, line.id, &line.part.name().to_lowercase()].join(" ");
    words.iter().all(|word| all.contains(word))
}

fn line_name_matches(line: &Line, text: &str) -> bool {
    let words: Vec<_> = text.split_whitespace().map(str::to_lowercase).collect();
    let own = in_all_languages(&[line.name]);
    words.iter().all(|word| own.contains(word))
}

fn check_button_matches(text: &str) -> bool {
    let words: Vec<_> = text.split_whitespace().map(str::to_lowercase).collect();
    let own = in_all_languages(&[later!("Check for a new version")]).to_lowercase();
    !words.is_empty() && words.iter().all(|word| own.contains(word))
}

fn first_row(rows: &[Row], text: &str) -> usize {
    if !check_button_matches(text) {
        return 0;
    }
    let trimmed = text.trim();
    let exact =
        trimmed.eq_ignore_ascii_case(later!("Check for a new version")) || trimmed == t!("Check for a new version");
    let line_at = rows.iter().position(|row| matches!(row, Row::Line(line) if line.id == "window.new_versions"));
    let Some(at) = line_at else { return 0 };
    let Row::Line(line) = rows[at] else { return 0 };
    if exact || at == 0 && !line_name_matches(line, text) { at + 1 } else { 0 }
}

fn found_lines(text: &str) -> Vec<&'static Line> {
    let mut found: Vec<_> =
        LINES.iter().filter(|line| line.is_here()).filter(|line| line_matches(line, text, true)).collect();
    found.sort_by_key(|line| PARTS.iter().position(|part| *part == line.part));
    found
}

/// Where each row is in the list, in which the names of groups are lines, too.
fn places(rows: &[Row]) -> Vec<usize> {
    let (mut heads, mut last, mut lines): (usize, Option<(Part, Option<&'static str>)>, usize) = (0, None, 0);
    rows.iter()
        .map(|row| {
            if matches!(row, Row::CheckVersion) {
                return lines.saturating_sub(1) + heads;
            }
            if last.replace(row.group()) != Some(row.group()) {
                heads += 1;
            }
            lines += 1;
            lines - 1 + heads
        })
        .collect()
}

/// One further in this direction, or the same at the end.
pub(crate) fn beside(at: usize, step: isize, count: usize) -> usize {
    at.saturating_add_signed(step).min(count.saturating_sub(1))
}

pub(crate) struct SettingsForm {
    pub(crate) query: Field,
    pub(crate) at: usize,
    /// The arrows to the sides change the chosen row, and do not move in the text.
    pub(crate) is_on_row: bool,
    /// In the row of a command.
    pub(crate) piece: Piece,
    /// A shortcut that the file has yet to take.
    pub(crate) edit: Option<Edit>,
    scroll: ScrollHandle,
    /// Of a shortcut.
    pub(crate) recording: Option<Recording>,
    pub(crate) error: Option<String>,
    pub(crate) look: LookForm,
    /// Agents that are installed.
    agents: Vec<AgentKind>,
}

impl SettingsForm {
    fn step(&mut self, step: isize, count: usize) {
        self.go_to(beside(self.at, step, count));
    }

    /// On the screen as it opens nothing is chosen, so that Enter changes nothing by accident.
    fn has_choice(&self, cx: &App) -> bool {
        self.is_on_row || !self.query.input.read(cx).value().trim().is_empty()
    }

    fn go_to(&mut self, at: usize) {
        (self.at, self.is_on_row, self.piece, self.error) = (at, true, Piece::Row, None);
    }

    /// The agent that was chosen may not be there any more, and still counts.
    fn first(&self, settings: &Settings) -> (Vec<StartsWith>, usize) {
        let now = settings.starts_with.unwrap_or(StartsWith::Terminal);
        let agents = self.agents.iter().map(|kind| StartsWith::Agent(*kind));
        let mut choices: Vec<_> = std::iter::once(StartsWith::Terminal).chain(agents).collect();
        let at = choices.iter().position(|choice| *choice == now).unwrap_or_else(|| {
            choices.push(now);
            choices.len() - 1
        });
        (choices, at)
    }
}

fn first_name(choice: StartsWith) -> &'static str {
    match choice {
        StartsWith::Terminal => t!("Terminal"),
        StartsWith::Agent(kind) => kind.label(),
    }
}

impl Shell {
    pub(crate) fn show_settings(&mut self, part: Option<Part>, window: &mut Window, cx: &mut Context<Self>) {
        let query =
            self.field(later!("Search settings, commands, or keys such as cmd+d"), window, cx, |shell, _, cx| {
                let (at, place) = shell
                    .settings_form()
                    .map(|form| {
                        let text = form.query.input.read(cx).value();
                        let rows = shell.setting_rows(cx);
                        let at = first_row(&rows, &text);
                        let place = places(&rows).get(at).copied().unwrap_or(at);
                        (at, if place == 1 { 0 } else { place })
                    })
                    .unwrap_or((0, 0));
                if let Some(form) = shell.settings_form_mut() {
                    form.go_to(at);
                    form.is_on_row = false;
                    form.scroll.scroll_to_item(place);
                    shell.modal_scroll.set_offset(Point::default());
                    cx.notify();
                }
            });
        query.input.update(cx, |input, cx| input.focus(window, cx));
        let form = SettingsForm {
            query,
            at: 0,
            is_on_row: false,
            piece: Piece::Row,
            edit: None,
            scroll: ScrollHandle::new(),
            recording: None,
            error: None,
            look: self.look_form(window, cx),
            agents: Vec::new(),
        };
        let asked = self.show(Modal::Settings(Box::new(form)), window, cx);
        if let Some(part) = part {
            self.go_to_part(part, cx);
        }
        let backend = self.store.read(cx).backend().clone();
        let installed = off_thread(move || backend.request(Request::InstalledAgents));
        cx.spawn(async move |shell, cx| {
            // Without an answer the terminal and the agent that counts now can still be chosen.
            let Ok(Ok(Reply::Installed(found))) = installed.recv().await else { return };
            // The window may be gone.
            let _ = shell.update(cx, |shell, cx| {
                let is_open = shell.is_open(asked);
                if let Some(form) = shell.settings_form_mut().filter(|_| is_open) {
                    form.agents = found;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(crate) fn settings_form(&self) -> Option<&SettingsForm> {
        if let Some(Modal::Settings(form)) = &self.modal { Some(form) } else { None }
    }

    pub(crate) fn settings_form_mut(&mut self) -> Option<&mut SettingsForm> {
        if let Some(Modal::Settings(form)) = &mut self.modal { Some(form) } else { None }
    }

    /// What the search has found, or everything.
    pub(crate) fn setting_rows(&self, cx: &App) -> Vec<Row> {
        let Some(form) = self.settings_form() else { return Vec::new() };
        let text = form.query.input.read(cx).value();
        let commands = self.found_keys(&text);
        let backup = finds_backup(&text).then_some(Row::Backup);
        let lines = found_lines(&text).into_iter().flat_map(|line| {
            let check = (line.id == "window.new_versions").then_some(Row::CheckVersion);
            std::iter::once(Row::Line(line)).chain(check)
        });
        lines.chain(backup).chain(commands.into_iter().map(Row::Keys)).collect()
    }

    fn go_to_part(&mut self, part: Part, cx: &mut Context<Self>) {
        let rows = self.setting_rows(cx);
        let (at, places) = (rows.iter().position(|row| row.part() == part), places(&rows));
        let Some(form) = self.settings_form_mut() else { return };
        let Some(at) = at else { return };
        // It would go on out of sight.
        form.recording = None;
        form.go_to(at);
        // With the name of the part above it.
        form.scroll.scroll_to_top_of_item(places.get(at).map_or(0, |place| place.saturating_sub(1)));
        cx.notify();
    }

    /// Chooses the check button so that Enter runs another check instead of flipping a nearby switch.
    pub(crate) fn choose_check_version(&mut self, cx: &mut Context<Self>) {
        let Some(at) = self.setting_rows(cx).iter().position(|row| matches!(row, Row::CheckVersion)) else { return };
        if let Some(form) = self.settings_form_mut() {
            form.go_to(at);
        }
        self.reveal_setting(cx);
        cx.notify();
    }

    pub(crate) fn step_settings(&mut self, step: isize, cx: &mut Context<Self>) {
        let count = self.setting_rows(cx).len();
        let has_choice = self.chosen_setting(cx).is_some();
        match self.settings_form_mut() {
            Some(form) if has_choice => form.step(step, count),
            Some(form) if step > 0 => form.go_to(0),
            // Above the first one is nothing.
            _ => return,
        }
        self.reveal_setting(cx);
        cx.notify();
    }

    /// Lets the chosen row be seen.
    fn reveal_setting(&self, cx: &App) {
        let Some(form) = self.settings_form() else { return };
        if let Some(place) = places(&self.setting_rows(cx)).get(form.at) {
            // The first one with the name of its part.
            form.scroll.scroll_to_item(if *place == 1 { 0 } else { *place });
        }
        // In a small window all of the dialog scrolls, and the list is at its end.
        self.modal_scroll.scroll_to_bottom();
    }

    /// Fields of the look are within the screen, and Escape and Enter lead back from them.
    pub(crate) fn is_in_setting(&self, window: &Window, cx: &App) -> bool {
        self.settings_form().is_some_and(|form| form.look.has_keyboard(window, cx))
    }

    pub(crate) fn back_to_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.settings_form_mut() else { return };
        (form.is_on_row, form.recording) = (true, None);
        let input = form.query.input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn chosen_setting(&self, cx: &App) -> Option<Row> {
        let form = self.settings_form().filter(|form| form.has_choice(cx))?;
        self.setting_rows(cx).get(form.at).copied()
    }

    /// A click in a row chooses it, so that Enter is not for another one afterwards.
    pub(crate) fn pick_setting(&mut self, row: Row, window: &mut Window, cx: &mut Context<Self>) {
        // Within its row, what is clicked ends it. Drawn without it, that would be somewhere else when the button comes up.
        if self.settings_form().and_then(|form| form.recording.as_ref()).is_some_and(|own| !row.is_of(own.id)) {
            self.end_recording(None, window, cx);
        }
        let at = self.setting_rows(cx).iter().position(|one| one.id() == row.id());
        if let (Some(form), Some(at)) = (self.settings_form_mut(), at) {
            form.go_to(at);
            cx.notify();
        }
    }

    pub(crate) fn may_set(&self, cx: &App) -> bool {
        self.store.read(cx).may_change_settings()
    }

    fn set(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.change_settings(change, cx));
        cx.notify();
    }

    /// Enter: changes the chosen setting, or goes to where it is typed.
    pub(crate) fn accept_setting(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_in_setting(window, cx) {
            if self.accept_look(window, cx) {
                self.back_to_search(window, cx);
            }
            return;
        }
        match self.chosen_setting(cx) {
            Some(Row::Keys(command)) => self.accept_piece(command.id, window, cx),
            Some(Row::Line(line)) => self.next_value(line, window, cx),
            Some(Row::CheckVersion) => self.check_versions_now(cx),
            Some(Row::Backup) => self.show_backups(window, cx),
            None => {}
        }
    }

    fn next_value(&mut self, line: &'static Line, window: &mut Window, cx: &mut Context<Self>) {
        let settings = &self.store.read(cx).settings;
        match line.control {
            Control::Switch(is_on, set) => {
                let is_on = !is_on(settings);
                self.set(|settings| set(settings, is_on), cx);
            }
            Control::Choice(names, now, set) => {
                let next = now(settings).map_or(0, |now| (now + 1) % names.len().max(1));
                self.set(|settings| set(settings, next), cx);
            }
            Control::FirstAgent => {
                let Some((choices, now)) = self.settings_form().map(|form| form.first(settings)) else { return };
                let next = (now + 1) % choices.len();
                if next != now {
                    self.set(|settings| settings.starts_with = choices.get(next).copied(), cx);
                }
            }
            Control::TextSize => self.set(|settings| settings.text = None, cx),
            Control::Letters => self.change_look(|look| look.larger = 0, cx),
            Control::Ground | Control::Theme => {
                if let Some(form) = self.settings_form() {
                    let is_theme = matches!(line.control, Control::Theme);
                    let input = form.look.input(is_theme).clone();
                    input.update(cx, |input, cx| input.focus(window, cx));
                }
            }
        }
    }

    /// The arrows to the sides. Returns whether they were for the chosen setting.
    pub(crate) fn step_value(&mut self, step: isize, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(form) = self.settings_form() else { return false };
        let is_free = form.is_on_row || form.query.input.read(cx).value().is_empty();
        if self.is_in_setting(window, cx) || !is_free || form.recording.is_some() {
            return false;
        }
        let line = match self.chosen_setting(cx) {
            Some(Row::Line(line)) => line,
            Some(Row::Keys(command)) => {
                self.step_piece(command.id, step, cx);
                return true;
            }
            Some(Row::Backup | Row::CheckVersion) | None => return false,
        };
        let settings = &self.store.read(cx).settings;
        match line.control {
            Control::Switch(is_on, _) if is_on(settings) == (step > 0) => {}
            Control::Switch(_, set) => self.set(|settings| set(settings, step > 0), cx),
            Control::Choice(names, now, set) => {
                let next = now(settings).map_or(0, |now| beside(now, step, names.len()));
                if now(settings) != Some(next) {
                    self.set(|settings| set(settings, next), cx);
                }
            }
            Control::FirstAgent => {
                let (choices, now) = form.first(settings);
                let at = beside(now, step, choices.len());
                if at != now {
                    self.set(|settings| settings.starts_with = choices.get(at).copied(), cx);
                }
            }
            Control::TextSize => self.set(|settings| settings.text = Some(settings.next_text_size(step > 0)), cx),
            Control::Letters => self.enlarge(if step > 0 { 1 } else { -1 }, cx),
            Control::Ground => self.step_ground(step, cx),
            Control::Theme => self.step_theme(step, cx),
        }
        true
    }

    pub(crate) fn settings_sheet(
        &self,
        form: &SettingsForm,
        (high, least): (Pixels, Pixels),
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let palette = Palette::get(cx);
        let trouble = self.settings_trouble(palette, cx);
        // The buttons stay in sight.
        let taken = trouble.as_ref().map_or(0.0, |(_, lines)| REMARK.mul_add(f32::from(*lines), 12.0));
        let high = (high - theme::pixels(taken, cx)).max(least);
        let has_parts = window.viewport_size().width >= theme::pixels(ROOM_FOR_PARTS, cx);
        let rows = self.setting_rows(cx);
        let has_choice = form.has_choice(cx);
        let mut lines = Vec::new();
        let mut group = None;
        for (at, row) in rows.iter().enumerate() {
            if matches!(row, Row::CheckVersion) {
                continue;
            }
            if group != Some(row.group()) {
                let is_first = group.is_none_or(|(part, _)| part != row.part());
                group = Some(row.group());
                lines.push(self.setting_head(*row, is_first, palette).into_any_element());
            }
            let is_chosen = has_choice && at == form.at;
            let check_chosen = has_choice && matches!(rows.get(at + 1), Some(Row::CheckVersion)) && at + 1 == form.at;
            lines.push(match row {
                Row::Line(line) => {
                    self.setting_line(line, is_chosen || check_chosen, check_chosen, form, cx).into_any_element()
                }
                Row::CheckVersion => continue,
                Row::Backup => self.backup_line(is_chosen, cx).into_any_element(),
                Row::Keys(command) => self.keys_row(command, is_chosen, form, cx).into_any_element(),
            });
        }
        let is_empty = lines.is_empty();
        let list = div()
            .id("settings")
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            // In a small window all of the dialog scrolls to its end, and below a few rows there would be nothing else.
            .map(|list| if high > least { list.h(high) } else { list.max_h(high) })
            .overflow_y_scroll()
            .track_scroll(&form.scroll)
            .children(lines)
            .when(is_empty, |list| {
                list.text_color(palette.faint).child(t!("No setting and no command has this name or these keys."))
            });
        let now = rows.get(form.at).map(|row| row.part());
        let parts = PARTS.into_iter().map(|part| {
            let has_any = rows.iter().any(|row| row.part() == part);
            div()
                .id(part.name())
                .px(dp(8.0))
                .py(dp(4.0))
                .rounded(theme::ROUND)
                .text_color(if now == Some(part) { palette.text } else { palette.dim })
                .when(now == Some(part), |line| line.bg(palette.selected))
                .when(!has_any, |line| line.opacity(0.4))
                .when(has_any, |line| line.cursor_pointer().hover(|style| style.bg(palette.hover)))
                .child(part.name())
                .on_click(cx.listener(move |shell, _, window, cx| {
                    shell.go_to_part(part, cx);
                    shell.back_to_search(window, cx);
                }))
        });
        let parts = div().flex().flex_col().flex_none().gap(dp(2.0)).w(dp(PARTS_WIDE)).children(parts);
        let hint = match rows.get(form.at).filter(|_| has_choice) {
            Some(Row::Keys(_)) => match form.piece {
                Piece::Row => {
                    t!("Enter: other keys for this command, \u{2192}: one of them, one more, or the usual ones")
                }
                Piece::Keys(Slot::New) => t!("Enter: one more shortcut"),
                Piece::Keys(_) => t!("Enter: other keys instead of these, or none"),
                Piece::Reset => t!("Enter: the usual keys"),
            },
            Some(Row::Line(line)) => match line.control {
                Control::Switch(..) => t!("Enter: on or off"),
                Control::Choice(..) | Control::FirstAgent => t!("Enter, \u{2190} \u{2192}: another choice"),
                Control::TextSize => t!("\u{2190} \u{2192}: smaller or larger, Enter: the usual size"),
                Control::Letters => t!("\u{2190} \u{2192}: smaller or larger, Enter: as in Ghostty"),
                Control::Ground => t!("\u{2190} \u{2192}: another one, Enter: type a color, or \"as in Ghostty\""),
                Control::Theme => {
                    t!("\u{2190} \u{2192}: another one, Enter: search the themes, or type \"as in Ghostty\"")
                }
            },
            Some(Row::CheckVersion) => t!("Enter: check now"),
            Some(Row::Backup) => t!("Enter: back up or restore"),
            None => t!("\u{2191} \u{2193}: a setting, or type what you look for"),
        };
        let hint = div().flex_1().min_w_0().truncate().text_size(theme::SMALL).text_color(palette.faint).child(hint);
        let file = self.button("open-settings", t!("Open settings.toml"), false, cx);
        let close = self.button("close", t!("Close"), false, cx);
        let buttons = div()
            .flex()
            .items_center()
            .gap(dp(8.0))
            .pt(dp(6.0))
            .child(file.on_click(cx.listener(|shell, _, _, cx| shell.open_settings(cx))))
            .child(hint)
            .child(close.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx))));
        Self::sheet(t!("Settings"))
            .child(
                div()
                    // The arrows to the sides move in the text again.
                    .capture_any_mouse_down(cx.listener(|shell, _, _, cx| {
                        if let Some(form) = shell.settings_form_mut() {
                            (form.is_on_row, form.recording) = (false, None);
                            cx.notify();
                        }
                    }))
                    .child(Input::new(&form.query.input)),
            )
            .children(trouble.map(|(remark, _)| remark))
            .child(div().flex().gap(dp(14.0)).children(has_parts.then_some(parts)).child(list))
            .child(buttons)
            .into_any_element()
    }

    /// What is wrong in the file. The user sees it here as well, because the line about it is behind the dialog.
    /// With how many lines it has.
    fn settings_trouble(&self, palette: Palette, cx: &App) -> Option<(Div, u8)> {
        let view = &self.store.read(cx).state.settings;
        let all: Vec<_> = view.problems.iter().chain(&self.keys.problems).collect();
        if all.is_empty() {
            return None;
        }
        let more = all.len().saturating_sub(MOST_PROBLEMS);
        // The name of the file, and what comes after them.
        let count = u8::try_from(all.len().min(MOST_PROBLEMS)).unwrap_or_default() + 2;
        let lines = all.into_iter().take(MOST_PROBLEMS).map(|problem| div().child(problem.clone()));
        let after = match (self.may_set(cx), more) {
            (false, _) => {
                Some(t!("The settings from before count. Nothing can be changed here until this is repaired.").into())
            }
            (true, 0) => None,
            (true, more) => Some(t!("{count} more", count = more)),
        };
        let after = after.map(|text: String| div().text_color(palette.dim).child(text));
        let text = div().flex_1().min_w_0().child("settings.toml").children(lines).children(after);
        let remark = div().flex().items_start().gap(dp(8.0)).child(palette.mark(NodeState::Failed)).child(text);
        Some((remark, count))
    }

    fn setting_head(&self, row: Row, is_first: bool, palette: Palette) -> Div {
        let (part, menu) = row.group();
        let silence = (part == Part::Notifications).then(|| self.silence_text()).flatten();
        let small = |text: SharedString| div().text_size(theme::SMALL).text_color(palette.faint).child(text);
        div()
            .flex()
            .flex_col()
            .flex_none()
            .px(dp(8.0))
            .pb(dp(3.0))
            .pt(dp(10.0))
            .when(is_first, |head| {
                let name = div().font_weight(gpui::FontWeight::SEMIBOLD).child(part.name());
                head.child(name).children(part.about().map(|text| small(text.into())))
            })
            .children(silence.map(|text| div().text_size(theme::SMALL).text_color(palette.danger).child(text)))
            .children(menu.map(|menu| small(menu.into()).when(is_first, |menu| menu.pt(dp(6.0)))))
    }

    fn setting_line(
        &self,
        line: &'static Line,
        is_chosen: bool,
        check_chosen: bool,
        form: &SettingsForm,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let palette = Palette::get(cx);
        let settings = &self.store.read(cx).settings;
        let content = match line.control {
            Control::Switch(is_on, set) => {
                let is_on = is_on(settings);
                let toggle = switch(is_on, palette)
                    .id("switch")
                    .cursor_pointer()
                    .on_click(cx.listener(move |shell, _, _, cx| shell.set(|settings| set(settings, !is_on), cx)));
                if line.id != "window.new_versions" {
                    Self::named(line, palette).child(toggle)
                } else {
                    let check =
                        self.button("check-version", t!("Check for a new version"), false, cx).bg(palette.panel);
                    let check = check.when(check_chosen, |button| button.border_color(palette.text));
                    let check = check.on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|shell, _, window, cx| {
                            shell.pick_setting(Row::CheckVersion, window, cx);
                            cx.stop_propagation();
                        }),
                    );
                    let check = check.on_click(cx.listener(|shell, _, _, cx| {
                        cx.stop_propagation();
                        shell.check_versions_now(cx);
                    }));
                    let controls = div().flex().flex_none().items_center().gap(dp(8.0)).child(check).child(toggle);
                    let row = Self::named(line, palette).child(controls);
                    let now = crate::store::now();
                    let asked = asked_text(self.store.read(cx).ui.versions.last_asked(), now);
                    let status = self.store.read(cx).version_check_at(now).map(|check| match check {
                        crate::versions::Check::Found(version) => {
                            let address = crate::versions::page(version);
                            div()
                                .id("version-found")
                                .text_size(theme::SMALL)
                                .text_color(palette.faint)
                                .cursor_pointer()
                                .hover(|style| style.text_color(palette.text).underline())
                                .child(check_text(check, now))
                                .on_click(move |_, _, cx| cx.open_url(&address))
                        }
                        other => div()
                            .id("version-status")
                            .text_size(theme::SMALL)
                            .text_color(palette.faint)
                            .child(check_text(other, now)),
                    });
                    let small = |text: String| div().text_size(theme::SMALL).text_color(palette.faint).child(text);
                    div().flex().flex_col().gap(dp(4.0)).child(row).child(small(asked)).children(status)
                }
            }
            Control::Choice(names, now, set) => {
                let now = now(settings);
                let choices = names.iter().enumerate().map(|(nth, name)| {
                    // Whoever follows the system sees which language that is.
                    let name = match (line.id, nth) {
                        ("language", 0) => {
                            t!("{system} ({language})", system = text(name), language = name_of_system(cx))
                        }
                        _ => text(name).to_owned(),
                    };
                    choice(nth, name, now == Some(nth), palette)
                        .on_click(cx.listener(move |shell, _, _, cx| shell.set(|settings| set(settings, nth), cx)))
                });
                Self::named(line, palette).child(div().flex().flex_wrap().max_w_full().gap(dp(2.0)).children(choices))
            }
            Control::FirstAgent => {
                let (choices, now) = form.first(settings);
                let choices = choices.into_iter().enumerate().map(|(nth, own)| {
                    choice(nth, first_name(own), now == nth, palette).on_click(
                        cx.listener(move |shell, _, _, cx| shell.set(|settings| settings.starts_with = Some(own), cx)),
                    )
                });
                let choices = div().flex().flex_wrap().gap(dp(2.0)).children(choices);
                div().flex().flex_col().gap(dp(4.0)).child(Self::named(line, palette)).child(choices)
            }
            Control::TextSize => self.text_sizes(cx),
            Control::Letters => self.sizes(cx),
            Control::Ground => {
                let is_own = self.look.background.is_some();
                self.grounds(&form.look, cx).children(is_own.then(|| {
                    let plain = self.button("ground-plain", t!("As in Ghostty"), false, cx).bg(palette.panel);
                    div().flex().child(plain.on_click(cx.listener(|shell, _, _, cx| {
                        shell.change_look(|look| look.background = None, cx);
                    })))
                }))
            }
            Control::Theme => {
                let is_own = self.look.theme.is_some();
                self.themes(&form.look, cx).children(is_own.then(|| {
                    let plain = self.button("theme-plain", t!("As in Ghostty"), false, cx).bg(palette.panel);
                    div().flex().child(plain.on_click(cx.listener(|shell, _, _, cx| {
                        shell.change_look(|look| look.theme = None, cx);
                    })))
                }))
            }
        };
        div()
            .id(line.id)
            .flex_none()
            .px(dp(8.0))
            .py(dp(6.0))
            .rounded(theme::ROUND)
            .when(is_chosen, |row| row.bg(palette.selected))
            .when(!self.may_set(cx), |row| row.opacity(0.5))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, _, window, cx| {
                    shell.pick_setting(Row::Line(line), window, cx);
                }),
            )
            .child(content)
    }

    fn backup_line(&self, is_chosen: bool, cx: &Context<Self>) -> Stateful<Div> {
        let palette = Palette::get(cx);
        let small = |text: String| div().text_size(theme::SMALL).text_color(palette.faint).child(text);
        let (state, trouble) = backups::state_of(&self.store.read(cx).state.backup);
        let trouble = trouble.map(|why| small(why).text_color(palette.danger));
        let text =
            div().flex().flex_col().flex_1().min_w_0().child(text(BACKUP[0])).child(small(text(BACKUP[1]).to_owned()));
        let open = self.button("open-backups", t!("Back up or restore\u{2026}"), false, cx).bg(palette.panel);
        div()
            .id("backup")
            .flex()
            .flex_none()
            .items_center()
            .gap(dp(12.0))
            .px(dp(8.0))
            .py(dp(6.0))
            .rounded(theme::ROUND)
            .when(is_chosen, |row| row.bg(palette.selected))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|shell, _, window, cx| shell.pick_setting(Row::Backup, window, cx)),
            )
            .child(text.child(small(state)).children(trouble))
            .child(open.on_click(cx.listener(|shell, _, window, cx| shell.show_backups(window, cx))))
    }

    /// The name of a setting and what it is about, with room for a control at its right.
    fn named(line: &'static Line, palette: Palette) -> Div {
        let about = (!line.about.is_empty())
            .then(|| div().text_size(theme::SMALL).text_color(palette.faint).child(text(line.about)));
        let text = div().flex().flex_col().flex_1().min_w(dp(180.0)).child(text(line.name)).children(about);
        // In some languages the choices need a line of their own.
        div().flex().flex_wrap().items_center().gap_x(dp(12.0)).gap_y(dp(4.0)).child(text)
    }
}

/// A sign and a word, so that nobody has to tell colors apart.
pub(crate) fn switch(is_on: bool, palette: Palette) -> Div {
    let square = div()
        .size(dp(16.0))
        .flex()
        .items_center()
        .justify_center()
        .border_1()
        .rounded(dp(4.0))
        .border_color(if is_on { palette.text } else { palette.dim })
        .when(is_on, |square| square.bg(palette.text).child(icon(CHECK, dp(12.0), palette.ground)));
    let word = div()
        .min_w(dp(22.0))
        .whitespace_nowrap()
        .text_size(theme::SMALL)
        .text_color(palette.dim)
        .child(if is_on { t!("On") } else { t!("Off") });
    div().flex().flex_none().items_center().gap(dp(6.0)).child(square).child(word)
}

fn choice(nth: usize, name: impl IntoElement, is_chosen: bool, palette: Palette) -> Stateful<Div> {
    div()
        .id(("choice", nth))
        .px(dp(8.0))
        .py(dp(3.0))
        .border_1()
        .rounded(theme::ROUND)
        .text_size(theme::SMALL)
        .cursor_pointer()
        .border_color(if is_chosen { palette.text } else { gpui::transparent_black() })
        .text_color(if is_chosen { palette.text } else { palette.dim })
        .hover(|style| style.text_color(palette.text).bg(palette.hover))
        .child(name)
}

/// The menus come in their order, and their commands below them.
pub(crate) fn in_order(commands: &mut [&'static Command]) {
    commands.sort_by_key(|command| PLACES.iter().position(|place| *place == command.place));
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use rstest::rstest;

    use super::*;

    #[test]
    fn given_everything_the_file_can_have_when_looking_at_the_screen_then_nothing_is_missing() {
        // Given
        let in_file: BTreeSet<_> = kw_core::settings::names().into_iter().collect();

        // When
        // The shortcuts have a line for each command.
        let on_screen = LINES.iter().map(|line| line.id).chain(["keys"]).map(str::to_owned);

        // Then
        assert_eq!(on_screen.collect::<BTreeSet<_>>(), in_file);
    }

    fn rows_for(text: &str) -> Vec<Row> {
        found_lines(text)
            .into_iter()
            .flat_map(|line| {
                let check = (line.id == "window.new_versions").then_some(Row::CheckVersion);
                std::iter::once(Row::Line(line)).chain(check)
            })
            .collect()
    }

    #[test]
    fn given_a_partial_word_matching_a_setting_before_the_check_button_when_searching_then_the_first_row_stays() {
        // Given
        let rows = rows_for("for");

        // When
        let first = first_row(&rows, "for");

        // Then
        assert_eq!(first, 0);
    }

    #[test]
    fn given_the_exact_check_button_label_when_searching_then_that_row_is_first() {
        // Given
        let text = "check for a new version";
        let rows = rows_for(text);

        // When
        let first = first_row(&rows, text);

        // Then
        assert!(matches!(rows.get(first), Some(Row::CheckVersion)));
    }

    #[rstest]
    #[case::name("wrap long", &["editor.wrap", "changes.wrap"])]
    #[case::in_the_file("notifications.done", &["notifications.done"])]
    #[case::part("network", &["editor.web_pictures", "window.new_versions"])]
    #[case::check_button("check for a new version", &["window.new_versions"])]
    #[case::choice("show tell agents", &["agents.watch_conflicts"])]
    #[case::nothing("no such thing", &[])]
    fn given_words_when_searching_then_the_settings_that_have_all_of_them_are_found(
        #[case] text: &str,
        #[case] expected: &[&str],
    ) {
        // Given
        let text = text.to_uppercase();

        // When
        let found = found_lines(&text);

        // Then
        assert_eq!(found.iter().map(|line| line.id).collect::<Vec<_>>(), expected);
    }

    /// Every value of a switch or a choice once, and at last another one than before. Does it tell each of them?
    fn with_another_value(line: &Line, before: &Settings) -> Option<(Settings, bool)> {
        let mut after = before.clone();
        let is_taken = match line.control {
            Control::Switch(is_on, set) => {
                set(&mut after, !is_on(before));
                is_on(&after) != is_on(before)
            }
            Control::Choice(names, now, set) => (0..names.len()).all(|nth| {
                let nth = (now(before).unwrap_or_default() + nth) % names.len();
                set(&mut after, nth);
                now(&after) == Some(nth)
            }),
            _ => return None,
        };
        Some((after, is_taken))
    }

    #[test]
    fn given_every_switch_and_choice_when_changing_it_then_it_tells_the_new_value_and_nothing_else_changes() {
        // Given
        let before = Settings::default();

        // When
        let changed = LINES.iter().filter_map(|line| {
            let (after, is_taken) = with_another_value(line, &before)?;
            // What the file gets is the entry of this line.
            let text = kw_core::settings::edited("", &before, &after).unwrap_or_default();
            let (table, name) = line.id.split_once('.')?;
            Some((
                line.id,
                is_taken && text.contains(&format!("[{table}]\n{name} = ")) && text.matches('=').count() == 1,
            ))
        });

        // Then
        let wrong: Vec<_> = changed.filter(|(_, is_right)| !is_right).map(|(id, _)| id).collect();
        assert_eq!(wrong, [""; 0]);
    }
}
