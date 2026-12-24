//! What the window looked like, so that it comes back the same.

use std::collections::{BTreeMap, BTreeSet};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::id::{ProjectId, SessionId, WorkspaceId};
use crate::layout::Layout;

/// In logical pixels. The window may be on a screen that is gone by now, so whoever opens it has to check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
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
    #[serde(deserialize_with = "or_none")]
    pub sidebar_width: Option<u32>,
    #[serde(deserialize_with = "or_none")]
    pub bounds: Option<Bounds>,
}

/// What another version has written in another way is as if it were not there, and the rest stays.
fn or_none<'de, D: Deserializer<'de>, T: DeserializeOwned + Default>(from: D) -> Result<T, D::Error> {
    Ok(serde_json::from_value(Value::deserialize(from)?).unwrap_or_default())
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

    /// Forgets the layouts of workspaces that nothing can bring back.
    pub fn keep(&mut self, known: &BTreeSet<WorkspaceId>) {
        self.layouts.retain(|id, _| known.contains(id));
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
