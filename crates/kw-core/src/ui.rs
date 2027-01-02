//! What the window looked like, so that it comes back the same.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::agent::AgentKind;
use crate::attendance::Reminder;
use crate::files::moved;
use crate::id::{ProjectId, SessionId, WorkspaceId};
use crate::layout::Layout;
use crate::notes::Note;
use crate::order::Place;
use crate::path::FileName;
use crate::release::Versions;
use crate::text::Form;

/// In logical pixels. The window may be on a screen that is gone by now, so whoever opens it has to check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// How changes are shown.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReviewStyle {
    /// Both versions next to each other, and not in one column.
    pub is_split: bool,
    pub wraps: bool,
    /// Also lines that differ only in the space around them.
    pub shows_whitespace: bool,
    /// A diagram of the changed classes instead of the lines.
    pub shows_classes: bool,
}

/// What the panel on the right shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Side {
    Files,
    Search,
    Changes,
}

/// How files are edited.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct EditStyle {
    /// Long lines go on in the next row.
    pub wraps: bool,
    /// Files are saved without being asked, soon after the last key.
    pub saves_alone: bool,
    /// Files with Markdown are first shown as readers see them, and not as they are written.
    pub previews: bool,
    /// Language servers and linters look at open files. Some of them run code of the project for that.
    pub asks_servers: bool,
    /// Pictures from the web are loaded in files with Markdown. Whoever wrote the file can learn from that who reads it.
    pub web_pictures: bool,
}

impl Default for EditStyle {
    fn default() -> Self {
        Self { wraps: true, saves_alone: false, previews: true, asks_servers: true, web_pictures: false }
    }
}

/// What the user has changed about the terminals in this window. The rest is as their Ghostty has it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalLook {
    /// Red, green, and blue.
    #[serde(deserialize_with = "or_none")]
    pub background: Option<[u8; 3]>,
    /// Name of a theme of Ghostty.
    #[serde(deserialize_with = "or_none")]
    pub theme: Option<String>,
    /// How much larger the letters are, in points. Smaller when negative.
    #[serde(deserialize_with = "or_none")]
    pub larger: i8,
}

/// What a new worktree starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StartsWith {
    Terminal,
    Agent(AgentKind),
}

/// Whether the user has said if the tests of a project run by themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TestsQuestion {
    Open,
    Answered,
}

/// The questions a new user is asked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FirstSteps {
    /// How many were answered. The others are asked the next time.
    pub done: usize,
    pub are_over: bool,
}

/// Text that was typed and not saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub path: FileName,
    pub text: String,
    pub form: Form,
    /// Of the file that was changed. Somebody else may have written it since.
    pub over: u64,
}

/// What the user does with the files of a workspace.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FilesUi {
    /// Folders whose content is shown.
    #[serde(deserialize_with = "or_none")]
    pub expanded: BTreeSet<FileName>,
    /// Files that were opened, the newest first.
    #[serde(deserialize_with = "or_none")]
    pub recent: Vec<FileName>,
    #[serde(deserialize_with = "readable_ones")]
    pub drafts: Vec<Draft>,
}

const MOST_RECENT: usize = 100;

impl FilesUi {
    pub fn opened(&mut self, file: &FileName) {
        self.recent.retain(|own| own != file);
        self.recent.insert(0, file.clone());
        self.recent.truncate(MOST_RECENT);
    }

    pub fn draft(&self, path: &Path) -> Option<&Draft> {
        self.drafts.iter().find(|draft| draft.path.0 == path)
    }

    /// Keeps this text in the place of an older one of the same file.
    pub fn keep_draft(&mut self, draft: Draft) {
        self.drop_draft(&draft.path.0);
        self.drafts.push(draft);
    }

    pub fn drop_draft(&mut self, path: &Path) {
        self.drafts.retain(|draft| draft.path.0 != path);
    }

    /// Something was moved, and everything that is known about it goes along.
    pub fn follow_move(&mut self, from: &Path, to: &Path) {
        let follow = |file: FileName| moved(&file.0, from, to).map_or(file, FileName);
        self.expanded = std::mem::take(&mut self.expanded).into_iter().map(follow).collect();
        self.recent = std::mem::take(&mut self.recent).into_iter().map(follow).collect();
        for draft in &mut self.drafts {
            draft.path = follow(draft.path.clone());
        }
    }
}

/// Every field may be missing: an older or newer version may have written it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Ui {
    #[serde(deserialize_with = "or_none")]
    pub selected: Option<WorkspaceId>,
    /// Those of archived workspaces stay, for when they are restored.
    #[serde(deserialize_with = "readable")]
    pub layouts: BTreeMap<WorkspaceId, Layout>,
    #[serde(deserialize_with = "or_none")]
    pub collapsed: BTreeSet<ProjectId>,
    #[serde(deserialize_with = "or_none")]
    pub collapsed_groups: BTreeSet<String>,
    /// Groups the user has made, from the top. They stay when they are empty.
    #[serde(deserialize_with = "or_none")]
    pub groups: Vec<String>,
    /// Projects from the top, as far as the user has moved them. New ones come last.
    #[serde(deserialize_with = "or_none")]
    pub project_order: Vec<ProjectId>,
    /// Groups, and the projects of no group between them. Versions before 0.1.1 have only the two lists above.
    #[serde(deserialize_with = "readable_ones")]
    pub order: Vec<Place>,
    /// Projects that have such a place already and are in a group still, because the daemon has not told yet that they
    /// have left it.
    #[serde(skip)]
    pub leaving: BTreeSet<ProjectId>,
    #[serde(deserialize_with = "or_none")]
    pub sidebar_width: Option<u32>,
    #[serde(deserialize_with = "or_none")]
    pub bounds: Option<Bounds>,
    #[serde(deserialize_with = "or_none")]
    pub side: Option<Side>,
    /// What the panel on the right had when it was hidden.
    #[serde(deserialize_with = "or_none")]
    pub last_side: Option<Side>,
    #[serde(deserialize_with = "or_none")]
    pub side_width: Option<u32>,
    #[serde(deserialize_with = "readable")]
    pub files: BTreeMap<WorkspaceId, FilesUi>,
    #[serde(deserialize_with = "or_none")]
    pub first_steps: FirstSteps,
    /// Of projects that were added in the window. The others were there before anybody asked, or came from `kw`.
    #[serde(deserialize_with = "or_none")]
    pub tests_questions: BTreeMap<ProjectId, TestsQuestion>,
    #[serde(deserialize_with = "or_none")]
    pub versions: Versions,
    /// When the user has used the window the last time, to the minute while they do so.
    #[serde(deserialize_with = "or_none")]
    pub last_input: Option<crate::project::Millis>,
    /// What the last return told and what was still left of it, also while the user was away from the window.
    #[serde(deserialize_with = "or_none")]
    pub reminder: Reminder,
    /// The user knows that the system shows no notifications, and leaves it so.
    #[serde(deserialize_with = "or_none")]
    pub knows_silence: bool,
    /// Has seen what the parts of the window do.
    #[serde(deserialize_with = "or_none")]
    pub is_shown_around: bool,
    /// Commit messages that are not finished.
    #[serde(deserialize_with = "readable")]
    pub messages: BTreeMap<WorkspaceId, String>,
    /// Remarks that no agent has got yet.
    #[serde(deserialize_with = "readable")]
    pub notes: BTreeMap<WorkspaceId, Vec<Note>>,
}

/// What another version has written in another way is as if it were not there, and the rest stays.
pub(crate) fn or_none<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(from: D) -> Result<T, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(from)?).unwrap_or_default())
}

/// The same for every entry of a list by itself.
fn readable_ones<'de, D: Deserializer<'de>, T: DeserializeOwned>(from: D) -> Result<Vec<T>, D::Error> {
    let all: Vec<Value> = or_none(from)?;
    Ok(all.into_iter().filter_map(|value| serde_json::from_value(value).ok()).collect())
}

/// The same for every workspace by itself.
fn readable<'de, D, T>(from: D) -> Result<BTreeMap<WorkspaceId, T>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let all: BTreeMap<WorkspaceId, Value> = or_none(from)?;
    Ok(all.into_iter().filter_map(|(id, value)| Some((id, serde_json::from_value(value).ok()?))).collect())
}

impl Ui {
    /// From a stored document. Losing how the window looked must not keep it from opening.
    pub fn read(json: &str) -> Self {
        let mut ui: Self = serde_json::from_str(json).unwrap_or_default();
        ui.repair();
        ui
    }

    /// Makes one that somebody else has written usable.
    pub fn repair(&mut self) {
        self.layouts.values_mut().for_each(Layout::repair);
    }

    /// The tabs of a workspace, for the terminals it has now.
    pub fn layout(&mut self, workspace: &WorkspaceId, terminals: &[SessionId]) -> &mut Layout {
        let layout = self.layouts.entry(workspace.clone()).or_default();
        layout.follow(terminals);
        layout
    }

    /// Hides the panel on the right, which has the same again the next time.
    pub fn hide_side(&mut self) {
        self.last_side = self.side.take().or(self.last_side);
    }

    /// Hides the panel on the right, or shows what it had last.
    pub fn flip_side(&mut self) {
        if self.side.is_some() {
            self.hide_side();
        } else {
            self.side = Some(self.last_side.unwrap_or(Side::Files));
        }
    }

    /// Forgets the layouts of workspaces that nothing can bring back.
    pub fn keep(&mut self, known: &BTreeSet<WorkspaceId>) {
        self.layouts.retain(|id, _| known.contains(id));
        self.messages.retain(|id, _| known.contains(id));
        self.notes.retain(|id, _| known.contains(id));
        self.files.retain(|id, _| known.contains(id));
        self.selected.take_if(|id| !known.contains(id));
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::layout::{Content, Edge};

    #[test]
    fn given_split_window_when_storing_and_reading_it_then_it_is_the_same() {
        // Given
        let (workspace, terminals) = (WorkspaceId::new("ws_1"), ["a", "b"].map(SessionId::new));
        let mut ui = Ui { sidebar_width: Some(260), ..Ui::default() };
        ui.layout(&workspace, &terminals).split(Edge::Right, Content::Agents);
        ui.selected = Some(workspace);

        // When
        let read = Ui::read(&serde_json::to_string(&ui).unwrap());

        // Then
        assert_eq!(read, ui);
    }

    #[rstest]
    #[case::nonsense("[1, 2", 0)]
    #[case::from_a_version_with_other_tabs(r#"{"layouts":{"ws_1":{"root":{"hologram":1},"focus":0,"next":1}}}"#, 0)]
    #[case::split_without_parts(
        r#"{"layouts":{"ws_1":{"root":{"split":{"axis":"row","parts":[]}},"focus":7,"next":0}}}"#,
        1
    )]
    fn given_unreadable_window_when_reading_it_then_it_opens_with_a_layout_that_works(
        #[case] json: &str,
        #[case] layouts: usize,
    ) {
        // Given
        let terminals = ["a", "b"].map(SessionId::new);

        // When
        let mut read = Ui::read(json);
        let count = read.layouts.len();
        let layout = read.layout(&WorkspaceId::new("ws_1"), &terminals);
        layout.open(Content::Agents);

        // Then
        assert_eq!((count, layout.tabs().count()), (layouts, 3));
        assert_eq!(layout.current().map(|tab| &tab.content), Some(&Content::Agents));
    }

    /// Written by 0.1.0. Every later version has to read it: do not change it together with the types.
    const OF_0_1_0: &str = r##"{"selected":"ws_1","layouts":{"ws_1":{"root":{"group":{"id":0,"tabs":[{"id":1,"content":
        {"terminal":"se_1"}}],"active":0}},"focus":0,"next":2}},"collapsed":["pr_2"],"collapsed_groups":["Work"],
        "groups":["Work"],"project_order":["pr_2","pr_1"],"sidebar_width":260,"bounds":{"x":1,"y":2,"width":900,"height":700},
        "side":"changes","last_side":null,"side_width":320,"files":{"ws_1":{"expanded":["src"],"recent":["src/a.rs"],"drafts":
        [{"path":"src/a.rs","text":"mine","form":{"bom":false,"crlf":true},"over":7}]}},"first_steps":{"done":3,"are_over":true},
        "is_shown_around":true,"messages":{"ws_1":"fix: it"},"notes":{"ws_1":[{"path":"src/a.rs","first":1,"last":2,"text":"why?"}]}}"##;

    #[test]
    fn given_look_that_0_1_0_has_stored_when_reading_it_then_nothing_of_the_user_is_lost() {
        // Given
        let workspace = WorkspaceId::new("ws_1");

        // When
        let ui = Ui::read(OF_0_1_0);

        // Then
        let texts = (ui.files[&workspace].drafts[0].text.as_str(), ui.notes[&workspace][0].text.as_str());
        assert_eq!((texts, ui.messages[&workspace].as_str()), (("mine", "why?"), "fix: it"));
        assert_eq!((ui.layouts[&workspace].tabs().count(), ui.side), (1, Some(Side::Changes)));
        assert_eq!((ui.groups, ui.project_order.len(), ui.collapsed.len()), (vec!["Work".to_owned()], 2, 1));
    }

    #[test]
    fn given_files_in_use_when_their_folder_is_moved_then_everything_goes_along() {
        // Given
        let name = |path: &str| FileName(path.into());
        let draft = |path: &str| Draft { path: name(path), text: "x".into(), form: Form::default(), over: 1 };
        let mut files = FilesUi {
            expanded: BTreeSet::from([name("src"), name("src/web"), name("srcs")]),
            recent: vec![name("src/web/a.ts"), name("b.ts")],
            drafts: vec![draft("src/web/a.ts"), draft("srcs/c.ts")],
        };

        // When
        files.follow_move(Path::new("src"), Path::new("lib/src"));

        // Then
        let expected = FilesUi {
            expanded: BTreeSet::from([name("lib/src"), name("lib/src/web"), name("srcs")]),
            recent: vec![name("lib/src/web/a.ts"), name("b.ts")],
            drafts: vec![draft("lib/src/web/a.ts"), draft("srcs/c.ts")],
        };
        assert_eq!(files, expected);
    }

    #[test]
    fn given_drafts_when_storing_and_reading_the_window_then_not_one_letter_is_lost() {
        // Given
        let (id, path) = (WorkspaceId::new("ws_1"), FileName("src/a b.rs".into()));
        let form = Form { bom: true, crlf: true };
        let mut ui = Ui::default();
        let files = ui.files.entry(id).or_default();
        files.keep_draft(Draft { path: path.clone(), text: "old".into(), form, over: 0 });
        files.keep_draft(Draft { path, text: "\tone\n\u{0}\u{1f40b}\n".into(), form, over: u64::MAX });

        // When
        let read = Ui::read(&serde_json::to_string(&ui).unwrap());

        // Then
        assert_eq!(read, ui);
        assert_eq!(read.files.values().map(|files| files.drafts.len()).collect::<Vec<_>>(), [1]);
    }

    #[test]
    fn given_one_draft_of_another_version_when_reading_the_window_then_the_other_drafts_are_there() {
        // Given
        let (id, path) = (WorkspaceId::new("ws_1"), FileName("a.rs".into()));
        let draft = Draft { path, text: "mine".into(), form: Form::default(), over: 1 };
        let own = serde_json::to_string(&draft).unwrap();
        let json = format!(
            r#"{{"files":{{"ws_1":{{"recent":"all","drafts":[{{"hologram":1}},{own}]}}}},"side":"moon","first_steps":7}}"#
        );

        // When
        let read = Ui::read(&json);

        // Then
        assert_eq!(read.files[&id].drafts, [draft]);
        assert_eq!((read.side, read.first_steps), (None, FirstSteps::default()));
    }

    #[test]
    fn given_window_of_another_version_when_reading_it_then_only_what_nobody_understands_is_lost() {
        // Given
        let layout = r#"{"root":{"group":{"id":0,"tabs":[],"active":0}},"focus":0,"next":1}"#;
        let json = format!(
            r#"{{"layouts":{{"ws_1":{{"root":{{"hologram":1}}}},"ws_2":{layout}}},"sidebar_width":280,"bounds":"all"}}"#
        );

        // When
        let read = Ui::read(&json);

        // Then
        assert_eq!((read.sidebar_width, read.bounds), (Some(280), None));
        assert_eq!(read.layouts.keys().collect::<Vec<_>>(), [&WorkspaceId::new("ws_2")]);
    }

    #[rstest]
    #[case::never_shown(None, None, Some(Side::Files), None)]
    #[case::hidden(None, Some(Side::Search), Some(Side::Search), Some(Side::Search))]
    #[case::shown(Some(Side::Changes), Some(Side::Files), None, Some(Side::Changes))]
    fn given_panel_when_flipping_it_then_it_is_hidden_or_has_what_it_had_last(
        #[case] side: Option<Side>,
        #[case] last_side: Option<Side>,
        #[case] expected: Option<Side>,
        #[case] remembered: Option<Side>,
    ) {
        // Given
        let mut ui = Ui { side, last_side, ..Ui::default() };

        // When
        ui.flip_side();

        // Then
        assert_eq!((ui.side, ui.last_side), (expected, remembered));
    }

    #[test]
    fn given_workspace_that_is_gone_when_tidying_then_only_its_layout_is_forgotten() {
        // Given
        let (gone, stays) = (WorkspaceId::new("ws_1"), WorkspaceId::new("ws_2"));
        let mut ui = Ui { selected: Some(gone.clone()), ..Ui::default() };
        ui.layout(&gone, &[]);
        ui.layout(&stays, &[]);

        // When
        ui.keep(&BTreeSet::from([stays.clone()]));

        // Then
        assert_eq!(ui.selected, None);
        assert_eq!(ui.layouts.keys().collect::<Vec<_>>(), [&stays]);
    }
}
