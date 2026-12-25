//! What the user can do from everywhere: in the palette, and on macOS in the menu bar.

use gpui::{Action, Context, Menu, MenuItem};
use gpui_component::input::GoToDefinition;
use kw_core::ui::EditStyle;

use crate::store::Store;
use crate::{editor, shell, terminal};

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

const PLACES: [(Place, &str); 6] = [
    // macOS shows the name of the application for the first one.
    (Place::App, "killerwhale"),
    (Place::File, "File"),
    (Place::View, "View"),
    (Place::Go, "Go"),
    (Place::Agents, "Agents"),
    (Place::Changes, "Changes"),
];

pub struct Command {
    pub place: Place,
    pub name: &'static str,
    pub does: fn() -> Box<dyn Action>,
    /// For what can be on or off.
    pub is_on: Option<fn(&Switches) -> bool>,
}

/// What can be on or off, some of it in the window and some in the daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Switches {
    pub edit: EditStyle,
    pub has_comebacks: bool,
}

impl Switches {
    pub fn of(store: &Store) -> Self {
        Self { edit: store.settings.edit, has_comebacks: store.state.has_comebacks }
    }
}

macro_rules! commands {
    ($($place:ident: $name:literal => $action:expr $(, on if $is_on:expr)?;)*) => {
        &[$(Command {
            place: Place::$place,
            name: $name,
            does: || Box::new($action),
            is_on: commands!(@on $($is_on)?),
        }),*]
    };
    (@on) => { None };
    (@on $is_on:expr) => { Some($is_on) };
}

pub const COMMANDS: &[Command] = commands! {
    Agents: "Start agent\u{2026}" => shell::StartAgent;
    File: "New worktree\u{2026}" => shell::NewWorktree;
    File: "New terminal" => shell::NewTerminal;
    File: "Split right" => shell::SplitRight;
    File: "Split down" => shell::SplitDown;
    File: "Open file\u{2026}" => shell::OpenFileByName;
    File: "Save file" => editor::Save;
    File: "Save all files" => shell::SaveAll;
    File: "Save files automatically" => shell::ToggleSaveAlone, on if |on| on.edit.saves_alone;
    File: "Format file" => editor::FormatFile;
    File: "Add project\u{2026}" => shell::AddProject;
    File: "Remove project\u{2026}" => shell::RemoveProject;
    File: "Remove worktree\u{2026}" => shell::RemoveWorktree;
    File: "Archived worktrees" => shell::ShowArchives;
    File: "Permissions for computer use" => shell::ShowPermissions;
    File: "Close tab" => shell::CloseTab;
    View: "Sidebar" => shell::ToggleSidebar;
    View: "Side panel: files, search, changes" => shell::TogglePanel;
    View: "Files" => shell::ShowFiles;
    View: "Search in all files" => shell::SearchFiles;
    View: "Changes" => shell::ToggleChanges;
    View: "Zoom the terminal, or show all again" => shell::Zoom;
    View: "Wrap long lines in files" => editor::ToggleFileWrap, on if |on| on.edit.wraps;
    View: "Larger text in the window" => shell::LargerText;
    View: "Smaller text in the window" => shell::SmallerText;
    View: "Usual size of text in the window" => shell::UsualText;
    View: "Larger letters in terminals" => terminal::Larger;
    View: "Smaller letters in terminals" => terminal::Smaller;
    View: "Usual size of letters in terminals" => terminal::UsualSize;
    View: "Look: text size, terminal background, theme\u{2026}" => shell::ChangeLook;
    Go: "Go to anything\u{2026}" => shell::OpenPalette;
    Go: "Back to where you were" => shell::GoBack;
    Go: "Next tab" => shell::NextTab;
    Go: "Previous tab" => shell::PreviousTab;
    Go: "Next split" => shell::NextPane;
    Go: "Previous split" => shell::PreviousPane;
    Go: "Next worktree" => shell::NextWorkspace;
    Go: "Previous worktree" => shell::PreviousWorkspace;
    Go: "Find in the terminal" => terminal::Find;
    Go: "Next problem in the file" => editor::NextProblem;
    Go: "Go to definition" => GoToDefinition;
    Agents: "Show all agents" => shell::ShowAgents;
    Agents: "Next agent that needs you" => shell::NextWaiting;
    Agents: "Answer the next question of a run" => shell::NextDecision;
    Agents: "Continue with another agent\u{2026}" => shell::HandOver;
    Agents: "Hooks of agents: let them report what they do\u{2026}" => shell::ShowHooks;
    Agents: "Costs and scores of the agents" => shell::ShowCosts;
    Agents: "Let agents go on after a usage limit" => shell::ToggleComebacks, on if |on| on.has_comebacks;
    Changes: "Review changes" => shell::ReviewChanges;
    Changes: "Review the whole branch" => shell::ReviewBranch;
    Changes: "Merge order of the worktrees" => shell::ShowMerges;
    Changes: "Check the worktree" => shell::CheckWorktree;
    Changes: "Go back to earlier files\u{2026}" => shell::ShowTurns;
    Changes: "Set the test command of the project\u{2026}" => shell::SetCheck;
    Changes: "Class diagram of the changes" => shell::ReviewClasses;
    App: "Set up killerwhale: default agent, look, first project\u{2026}" => shell::SetUp;
    App: "Use language servers and linters" => shell::ToggleServers, on if |on| on.edit.asks_servers;
    App: "Restart language servers and linters" => shell::RestartServers;
    App: "Quit killerwhale" => shell::Quit;
};

pub fn menus(switches: Switches) -> Vec<Menu> {
    let item = |command: &Command| MenuItem::Action {
        name: command.name.into(),
        action: (command.does)(),
        os_action: None,
        checked: command.is_on.is_some_and(|is_on| is_on(&switches)),
        disabled: false,
    };
    let own = |place| COMMANDS.iter().filter(move |command| command.place == place).map(item);
    PLACES.into_iter().map(|(place, name)| Menu::new(name).items(own(place))).collect()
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
        let edit = EditStyle { wraps: false, saves_alone: true, asks_servers: true };
        let switches = Switches { edit, has_comebacks: true };

        // When
        let menus = menus(switches);

        // Then
        let items = menus.into_iter().flat_map(|menu| menu.items);
        let checked = items.filter_map(|item| {
            let MenuItem::Action { name, checked: true, .. } = item else { return None };
            Some(name.to_string())
        });
        let expected =
            ["Use language servers and linters", "Save files automatically", "Let agents go on after a usage limit"];
        assert_eq!(checked.collect::<Vec<_>>(), expected);
    }
}
