//! What the user can do from everywhere: in the palette, and on macOS in the menu bar.

use gpui::{Action, Context, Menu, MenuItem};
use gpui_component::input::{GoToDefinition, ShowCompletions};
use kw_core::keys::Scope;
use kw_core::ui::EditStyle;
use kw_core::words::{Language, language, text};

use crate::store::Store;
use crate::{editor, review, shell, terminal};

/// The menu a command is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    App,
    File,
    View,
    Go,
    Agents,
    Changes,
}

pub const PLACES: [Place; 6] = [Place::App, Place::File, Place::View, Place::Go, Place::Agents, Place::Changes];

impl Place {
    pub fn name(self) -> &'static str {
        match self {
            // macOS shows the name of the application for the first one.
            Self::App => "killerwhale",
            Self::File => t!("File"),
            Self::View => t!("View"),
            Self::Go => t!("Go"),
            Self::Agents => t!("Agents"),
            Self::Changes => t!("Changes"),
        }
    }
}

#[derive(Clone, Copy)]
pub enum Does {
    Once(fn() -> Box<dyn Action>),
    /// One for each number, from zero.
    Numbered(fn(usize) -> Box<dyn Action>),
}

pub struct Command {
    /// How the settings call it. A new name would take away what users have chosen.
    pub id: &'static str,
    pub place: Place,
    pub name: &'static str,
    /// Where its keys count.
    pub scope: Scope,
    /// The usual keys on macOS, and those elsewhere. On Linux, Ctrl with a letter belongs to the programs in the terminal.
    /// They are the ones of Orca where it has some.
    pub keys: [&'static [&'static str]; 2],
    pub does: Does,
    /// For what can be on or off.
    pub is_on: Option<fn(&Switches) -> bool>,
}

impl Command {
    /// Its name in the language of the window.
    pub fn shown(&self) -> &'static str {
        text(self.name)
    }

    /// What it can be looked for with. The English name counts as well: it stands in what others write about killerwhale.
    pub fn words(&self) -> String {
        [self.shown(), self.name, self.id, self.place.name()].join(" ")
    }

    /// Can it do anything on this system?
    pub fn is_here(&self) -> bool {
        cfg!(target_os = "macos") || self.id != "menu_bar_icon"
    }

    pub fn action(&self) -> Box<dyn Action> {
        match self.does {
            Does::Once(action) => action(),
            Does::Numbered(action) => action(0),
        }
    }
}

/// What can be on or off, some of it in the window and some in the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switches {
    pub edit: EditStyle,
    pub has_comebacks: bool,
    pub menu_bar: bool,
    pub new_versions: bool,
    /// The menus have texts.
    pub language: Language,
}

impl Switches {
    pub fn of(store: &Store) -> Self {
        Self {
            edit: store.settings.edit,
            has_comebacks: store.state.has_comebacks,
            menu_bar: store.settings.window.menu_bar,
            new_versions: store.settings.window.new_versions,
            language: language(),
        }
    }
}

macro_rules! commands {
    ($($place:ident $id:ident: $name:literal, $scope:ident $mac:tt $other:tt => $action:expr $(, on if $is_on:expr)?;)*) => {
        &[$(Command {
            id: stringify!($id),
            place: Place::$place,
            name: $name,
            scope: Scope::$scope,
            keys: [&$mac, &$other],
            does: Does::Once(|| Box::new($action)),
            is_on: commands!(@on $($is_on)?),
        }),*]
    };
    (@on) => { None };
    (@on $is_on:expr) => { Some($is_on) };
}

/// It is for the terminal, and for the field that looks through it.
pub const FIND: &str = "find";

pub const COMMANDS: &[Command] = commands! {
    Agents start_agent: "Start agent\u{2026}", Everywhere ["cmd+alt+t"] ["ctrl+alt+t"] => shell::StartAgent;
    File new_worktree: "New worktree\u{2026}", Everywhere ["cmd+n"] ["ctrl+shift+n"] => shell::NewWorktree;
    File new_terminal: "New terminal", Everywhere ["cmd+t"] ["ctrl+shift+t"] => shell::NewTerminal;
    File split_right: "Split right", Everywhere ["cmd+d"] ["ctrl+shift+d"] => shell::SplitRight;
    File split_down: "Split down", Everywhere ["cmd+shift+d"] ["ctrl+alt+d"] => shell::SplitDown;
    File open_file: "Open file\u{2026}", Everywhere ["cmd+p"] ["ctrl+shift+p"] => shell::OpenFileByName;
    File save_file: "Save file", Editor ["cmd+s"] ["ctrl+s"] => editor::Save;
    File save_all_files: "Save all files", Everywhere ["cmd+alt+s"] ["ctrl+alt+s"] => shell::SaveAll;
    File save_automatically: "Save files automatically", Everywhere [] [] => shell::ToggleSaveAlone, on if |on| on.edit.saves_alone;
    File format_file: "Format file", Editor ["alt+shift+f"] ["alt+shift+f"] => editor::FormatFile;
    File add_project: "Add project\u{2026}", Everywhere [] [] => shell::AddProject;
    File remove_project: "Remove project\u{2026}", Everywhere [] [] => shell::RemoveProject;
    File remove_worktree: "Remove worktree\u{2026}", Everywhere ["cmd+shift+backspace"] ["ctrl+shift+backspace"] => shell::RemoveWorktree;
    File archived_worktrees: "Archived worktrees", Everywhere [] [] => shell::ShowArchives;
    File computer_use_permissions: "Permissions for computer use", Everywhere [] [] => shell::ShowPermissions;
    File close_tab: "Close tab", Everywhere ["cmd+w"] ["ctrl+shift+w"] => shell::CloseTab;
    File reopen_tab: "Open the closed tab again", Everywhere ["cmd+shift+t"] ["ctrl+alt+shift+t"] => shell::ReopenTab;
    View sidebar: "Sidebar", Everywhere ["cmd+b"] ["ctrl+shift+b"] => shell::ToggleSidebar;
    View side_panel: "Side panel: files, search, changes", Everywhere ["cmd+l"] ["ctrl+shift+l"] => shell::TogglePanel;
    View files: "Files", Everywhere ["cmd+shift+e"] ["ctrl+shift+e"] => shell::ShowFiles;
    View search_files: "Search in all files", Everywhere ["cmd+shift+f"] ["ctrl+shift+f", "ctrl+alt+f"] => shell::SearchFiles;
    View changes: "Changes", Everywhere ["cmd+shift+g"] ["ctrl+shift+g"] => shell::ToggleChanges;
    View zoom: "Zoom the terminal, or show all again", Everywhere ["cmd+shift+enter"] ["ctrl+shift+enter"] => shell::Zoom;
    View wrap_file: "Wrap long lines in files", Editor ["alt+z"] ["alt+z"] => editor::ToggleFileWrap, on if |on| on.edit.wraps;
    View markdown_preview: "Preview of Markdown, or its source", Editor ["cmd+shift+v"] ["ctrl+shift+v"] => editor::TogglePreview;
    View preview_markdown_first: "Open Markdown files with their preview", Everywhere [] [] => shell::TogglePreviewFirst, on if |on| on.edit.previews;
    View load_web_pictures: "Load pictures from the web in Markdown", Everywhere [] [] => shell::ToggleWebPictures, on if |on| on.edit.web_pictures;
    View larger_text: "Larger text in the window", Everywhere ["cmd+=", "cmd++"] ["ctrl+=", "ctrl++"] => shell::LargerText;
    View smaller_text: "Smaller text in the window", Everywhere ["cmd+-"] ["ctrl+-"] => shell::SmallerText;
    View usual_text: "Usual size of text in the window", Everywhere ["cmd+0"] ["ctrl+0"] => shell::UsualText;
    View larger_letters: "Larger letters in terminals", Terminal ["cmd+=", "cmd++"] ["ctrl+=", "ctrl++"] => terminal::Larger;
    View smaller_letters: "Smaller letters in terminals", Terminal ["cmd+-"] ["ctrl+-"] => terminal::Smaller;
    View usual_letters: "Usual size of letters in terminals", Terminal ["cmd+0"] ["ctrl+0"] => terminal::UsualSize;
    View look: "Look: text size, terminal background, theme\u{2026}", Everywhere [] [] => shell::ChangeLook;
    Go go_to_anything: "Go to anything\u{2026}", Everywhere ["cmd+k", "cmd+j"] ["ctrl+shift+k", "ctrl+shift+j"] => shell::OpenPalette;
    Go back: "Back to where you were", Everywhere ["cmd+alt+u"] ["ctrl+alt+u"] => shell::GoBack;
    Go while_away: "What happened while you were away", Everywhere [] [] => shell::ShowNews;
    Go next_news: "Go to the next thing that happened while you were away", Everywhere ["cmd+alt+n"] ["ctrl+alt+n"] => shell::NextNews;
    Go next_tab: "Next tab", Everywhere ["ctrl+tab"] ["ctrl+tab"] => shell::NextTab;
    Go previous_tab: "Previous tab", Everywhere ["ctrl+shift+tab"] ["ctrl+shift+tab"] => shell::PreviousTab;
    Go next_split: "Next split", Everywhere ["cmd+]"] ["ctrl+shift+]"] => shell::NextPane;
    Go previous_split: "Previous split", Everywhere ["cmd+["] ["ctrl+shift+["] => shell::PreviousPane;
    Go next_worktree: "Next worktree", Everywhere ["cmd+shift+down"] ["ctrl+shift+down"] => shell::NextWorkspace;
    Go previous_worktree: "Previous worktree", Everywhere ["cmd+shift+up"] ["ctrl+shift+up"] => shell::PreviousWorkspace;
    Go find: "Find in the terminal", Terminal ["cmd+f"] ["ctrl+shift+f"] => terminal::Find;
    Go next_problem: "Next problem in the file", Editor ["f8"] ["f8"] => editor::NextProblem;
    Go go_to_symbol: "Go to symbol in file\u{2026}", Editor ["cmd+shift+o"] ["ctrl+shift+o"] => shell::GoToSymbol;
    Go go_to_definition: "Go to definition", Editor ["f12"] ["f12"] => GoToDefinition;
    Agents all_agents: "Show all agents", Everywhere ["cmd+shift+a"] ["ctrl+alt+a"] => shell::ShowAgents;
    Agents next_waiting_agent: "Next agent that needs you", Everywhere ["cmd+shift+u"] ["ctrl+shift+u"] => shell::NextWaiting;
    Agents next_question: "Answer the next question of a run", Everywhere [] [] => shell::NextDecision;
    Agents continue_with_another_agent: "Continue with another agent\u{2026}", Everywhere [] [] => shell::HandOver;
    Agents hooks: "Hooks of agents: let them report what they do\u{2026}", Everywhere [] [] => shell::ShowHooks;
    Agents costs: "Costs and scores of the agents", Everywhere [] [] => shell::ShowCosts;
    Agents usage_limits: "Usage limits of the agents", Everywhere [] [] => shell::ShowLimits;
    Agents go_on_after_limits: "Let agents go on after a usage limit", Everywhere [] [] => shell::ToggleComebacks, on if |on| on.has_comebacks;
    Changes review_changes: "Review changes", Everywhere ["cmd+alt+g"] ["ctrl+alt+g"] => shell::ReviewChanges;
    Changes review_branch: "Review the whole branch", Everywhere [] [] => shell::ReviewBranch;
    Changes merge_order: "Merge order of the worktrees", Everywhere ["cmd+shift+m"] ["ctrl+shift+m"] => shell::ShowMerges;
    Changes all_worktrees: "All changes", Everywhere ["cmd+alt+m"] ["ctrl+alt+m"] => shell::ShowAllWorktrees;
    Changes check_worktree: "Check the worktree", Everywhere [] [] => shell::CheckWorktree;
    Changes go_back_to_earlier_files: "Go back to earlier files\u{2026}", Everywhere [] [] => shell::ShowTurns;
    Changes set_test_command: "Set the test command of the project\u{2026}", Everywhere [] [] => shell::SetCheck;
    Changes class_diagram: "Class diagram of the changes", Everywhere ["cmd+alt+c"] ["ctrl+alt+c"] => shell::ReviewClasses;
    App set_up: "Set up killerwhale: default agent, look, first project\u{2026}", Everywhere [] [] => shell::SetUp;
    App show_around: "Show me around", Everywhere [] [] => shell::ShowAround;
    App menu_bar_icon: "Show the agents in the menu bar of macOS", Everywhere [] [] => shell::ToggleMenuBar, on if |on| on.menu_bar;
    App new_versions: "Tell about new versions of killerwhale", Everywhere [] [] => shell::ToggleNewVersions, on if |on| on.new_versions;
    App check_new_version: "Look for a new version now", Everywhere [] [] => shell::CheckNewVersion;
    App language_servers: "Use language servers and linters", Everywhere [] [] => shell::ToggleServers, on if |on| on.edit.asks_servers;
    App settings: "Settings\u{2026}", Everywhere ["cmd+,"] ["ctrl+,"] => shell::ShowSettings;
    App backup: "Back up or restore the settings\u{2026}", Everywhere [] [] => shell::ShowBackups;
    App shortcuts: "Keyboard shortcuts\u{2026}", Everywhere [] [] => shell::ShowKeys;
    App settings_file: "Open the file with the settings", Everywhere [] [] => shell::OpenSettings;
    App restart_language_servers: "Restart language servers and linters", Everywhere [] [] => shell::RestartServers;
    App quit: "Quit killerwhale", Everywhere ["cmd+q"] ["ctrl+shift+q"] => shell::Quit;
};

/// Of use only where the keyboard is, so menus and the palette do not have them.
pub const LOCAL: &[Command] = commands! {
    Go find_older: "Find an older place in the terminal", Finding ["cmd+g"] ["f3"] => terminal::FindOlder;
    Go find_newer: "Find a newer place in the terminal", Finding ["cmd+shift+g"] ["shift+f3"] => terminal::FindNewer;
    Go previous_problem: "Previous problem in the file", Editor ["shift+f8"] ["shift+f8"] => editor::PreviousProblem;
    File copy: "Copy from the terminal", Terminal ["cmd+c"] ["ctrl+shift+c"] => terminal::Copy;
    File paste: "Paste into the terminal", Terminal ["cmd+v"] ["ctrl+shift+v"] => terminal::Paste;
    File select_all: "Select all in the terminal", Terminal ["cmd+a"] ["ctrl+shift+a"] => terminal::SelectAll;
    File completions: "Show completions", Editor ["ctrl+space"] ["ctrl+space"] => ShowCompletions;
    Changes next_change: "Next change", Review ["f7"] ["f7"] => review::NextChange;
    Changes previous_change: "Previous change", Review ["shift+f7"] ["shift+f7"] => review::PreviousChange;
    Changes wrap_changes: "Wrap long lines in changes", Review ["alt+z"] ["alt+z"] => review::ToggleWrap;
    Changes show_classes: "Classes beside the changes", Review ["alt+c"] ["alt+c"] => review::ToggleClasses;
    Changes add_note: "Add a note to a line", Review ["cmd+shift+a"] ["ctrl+alt+a"] => review::AddNote;
};

/// Their keys are written with 1, and count for all numbers up to 9.
pub const NUMBERED: &[Command] = &[
    Command {
        id: "worktree_by_number",
        place: Place::Go,
        name: "Go to a worktree by its number",
        scope: Scope::Everywhere,
        keys: [&["cmd+1"], &["ctrl+1"]],
        does: Does::Numbered(|nth| Box::new(shell::SelectWorkspace(nth))),
        is_on: None,
    },
    Command {
        id: "tab_by_number",
        place: Place::Go,
        name: "Go to a tab by its number",
        scope: Scope::Everywhere,
        keys: [&["ctrl+1"], &["alt+1"]],
        does: Does::Numbered(|nth| Box::new(shell::SelectTab(nth))),
        is_on: None,
    },
];

pub fn menus(switches: Switches) -> Vec<Menu> {
    let item = |command: &Command| MenuItem::Action {
        name: command.shown().into(),
        action: command.action(),
        os_action: None,
        checked: command.is_on.is_some_and(|is_on| is_on(&switches)),
        disabled: false,
    };
    let own = |place| COMMANDS.iter().filter(move |command| command.place == place).map(item);
    PLACES.into_iter().map(|place| Menu::new(place.name()).items(own(place))).collect()
}

impl shell::Shell {
    /// Keeps the menu bar of macOS as the settings are.
    pub(crate) fn follow_menus(&self, cx: &mut Context<Self>) {
        let mut last = Switches::of(self.store.read(cx));
        cx.set_menus(menus(last));
        cx.observe(&self.store, move |_, store, cx| {
            let switches = Switches::of(store.read(cx));
            if switches != last {
                last = switches;
                cx.set_menus(menus(switches));
            }
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_settings_that_are_on_when_making_the_menus_then_just_these_are_checked() {
        // Given
        let edit =
            EditStyle { wraps: false, saves_alone: true, previews: false, asks_servers: true, web_pictures: false };
        let switches =
            Switches { edit, has_comebacks: true, menu_bar: false, new_versions: true, language: Language::English };

        // When
        let menus = menus(switches);

        // Then
        let items = menus.into_iter().flat_map(|menu| menu.items);
        let checked = items.filter_map(|item| {
            let MenuItem::Action { name, checked: true, .. } = item else { return None };
            Some(name.to_string())
        });
        let expected = [
            "Tell about new versions of killerwhale",
            "Use language servers and linters",
            "Save files automatically",
            "Let agents go on after a usage limit",
        ];
        assert_eq!(checked.collect::<Vec<_>>(), expected);
    }
}
