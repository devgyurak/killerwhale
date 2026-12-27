//! Tabs the user has closed, to bring them back.

use std::collections::VecDeque;
use std::path::PathBuf;

use crate::agent::AgentKind;
use crate::id::{SessionId, WorkspaceId};
use crate::layout::{Content, Spot};

/// As many as Orca keeps for a worktree. Here they are for the whole window.
const MOST: usize = 30;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Closed {
    pub workspace: WorkspaceId,
    pub was: Was,
    pub spot: Spot,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Was {
    /// Anything but a terminal.
    Page(Content, Option<Cursor>),
    /// Its program has ended, so only what comes after it can be started.
    Terminal(Ended),
}

/// Where the user was in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cursor {
    /// Counted from 1.
    pub line: u32,
    /// Before it in the line.
    pub letters: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub session: SessionId,
    /// Where it was last.
    pub folder: PathBuf,
    /// Given by the user.
    pub name: Option<String>,
    pub talk: Option<Talk>,
}

/// A conversation that can go on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Talk {
    pub kind: AgentKind,
    pub conversation: String,
    /// It is only found from here.
    pub folder: PathBuf,
}

/// The last one is the first to come back. Only for as long as the application runs.
#[derive(Debug, Default)]
pub struct ClosedTabs(VecDeque<Closed>);

impl Extend<Closed> for ClosedTabs {
    fn extend<T: IntoIterator<Item = Closed>>(&mut self, closed: T) {
        closed.into_iter().for_each(|closed| self.push(closed));
    }
}

impl ClosedTabs {
    pub fn push(&mut self, closed: Closed) {
        if self.0.len() == MOST {
            self.0.pop_front();
        }
        self.0.push_back(closed);
    }

    /// The last one that can come back. Others, such as those of worktrees that are gone, are forgotten.
    pub fn pop(&mut self, can_come_back: impl Fn(&Closed) -> bool) -> Option<Closed> {
        self.0.retain(can_come_back);
        self.0.pop_back()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Layout;

    fn closed(workspace: &str, folder: &str) -> Closed {
        let mut layout = Layout::default();
        let tab = layout.open(Content::Agents);
        let ended = Ended { session: SessionId::new("se_1"), folder: folder.into(), name: None, talk: None };
        Closed { workspace: WorkspaceId::new(workspace), was: Was::Terminal(ended), spot: layout.spot(tab).unwrap() }
    }

    fn folder(closed: Option<Closed>) -> Option<String> {
        match closed?.was {
            Was::Terminal(ended) => Some(ended.folder.display().to_string()),
            Was::Page(..) => None,
        }
    }

    #[test]
    fn given_closed_tabs_when_bringing_them_back_then_the_last_one_comes_first() {
        // Given
        let mut tabs = ClosedTabs::default();
        tabs.push(closed("a", "/1"));
        tabs.push(closed("b", "/2"));

        // When
        let back = [(); 3].map(|()| folder(tabs.pop(|_| true)));

        // Then
        assert_eq!(back, [Some("/2".to_owned()), Some("/1".to_owned()), None]);
    }

    #[test]
    fn given_worktree_that_is_gone_when_bringing_tabs_back_then_its_own_are_left_out() {
        // Given
        let mut tabs = ClosedTabs::default();
        tabs.push(closed("here", "/1"));
        tabs.push(closed("gone", "/2"));

        // When
        let back = [(); 2].map(|()| folder(tabs.pop(|closed| closed.workspace == WorkspaceId::new("here"))));

        // Then
        assert_eq!(back, [Some("/1".to_owned()), None]);
    }

    #[test]
    fn given_many_closed_tabs_when_closing_another_then_the_oldest_is_forgotten() {
        // Given
        let mut tabs = ClosedTabs::default();
        (0..30).for_each(|at| tabs.push(closed("a", &format!("/{at}"))));

        // When
        tabs.push(closed("a", "/30"));

        // Then
        let back: Vec<_> = std::iter::from_fn(|| folder(tabs.pop(|_| true))).collect();
        assert_eq!((back.len(), back.last().map(String::as_str)), (30, Some("/1")));
    }
}
