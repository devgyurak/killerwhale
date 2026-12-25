//! Looks for conflicts in several projects.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::path::PathBuf;
use std::sync::Arc;

use kw_app::ports::{GitError, Rehearsal, Rehearsals, Taken, WorkCopy};
use kw_app::radar::{Field, Radar, Side};
use kw_core::evidence::Changed;
use kw_core::id::{AgentId, ProjectId, WorkspaceId};
use kw_core::path::CanonicalPath;
use kw_core::project::Millis;
use kw_core::radar::Listener;
use support::MemoryStore;

const MINUTE: Millis = 60_000;

/// Every worktree has other content, and no two of them go together.
struct Quarrel;

impl Rehearsals for Quarrel {
    fn open<'a>(&'a self, _: &CanonicalPath) -> Result<Box<dyn Rehearsal + 'a>, GitError> {
        Ok(Box::new(Self))
    }
}

impl Rehearsal for Quarrel {
    fn take(&self, worktree: &CanonicalPath) -> Result<Taken, GitError> {
        let name = worktree.as_path().display().to_string();
        Ok(Taken { head: "head".into(), tree: name.clone(), commit: name })
    }

    fn commit_of(&self, name: &str) -> Result<Option<String>, GitError> {
        Ok(Some(name.to_owned()))
    }

    fn is_in(&self, _: &str, _: &str) -> Result<bool, GitError> {
        Ok(false)
    }

    fn merge(&self, _: &str, _: &str) -> Result<Result<String, Vec<PathBuf>>, GitError> {
        Ok(Err(vec!["main.ts".into()]))
    }

    fn changes(&self, _: &str, _: &str) -> Result<Vec<Changed>, GitError> {
        Ok(Vec::new())
    }

    fn fork_of(&self, _: &str, _: &str) -> Result<Option<String>, GitError> {
        Ok(None)
    }

    fn copy<'a>(&'a self, _: &str) -> Result<Box<dyn WorkCopy + 'a>, GitError> {
        Err(GitError::Refused("not here".into()))
    }
}

fn field(project: &str) -> Field {
    let side = |name: &str| Side {
        workspace: WorkspaceId::new(format!("{project}-{name}")),
        path: CanonicalPath::new(format!("/{project}/{name}")).unwrap(),
        is_there: true,
        is_busy: true,
        created_at: 0,
    };
    let repo = CanonicalPath::new(format!("/{project}")).unwrap();
    let sides = vec![side("one"), side("two")];
    Field { project: ProjectId::new(project), repo, base: "refs/heads/main".into(), sides, passed: None }
}

#[test]
fn given_agent_that_was_told_when_another_project_is_looked_at_later_then_it_is_not_told_again() {
    // Given
    let radar = Radar::open(Arc::new(Quarrel), Arc::new(MemoryStore::default()));
    let agents = ["shop-one", "notes-one"];
    let agents = agents.map(|own| Listener { agent: AgentId::new(own), workspace: WorkspaceId::new(own) });
    let look = |project: &str, minute: Millis| radar.look(&field(project), &agents, minute * MINUTE).unwrap().1;
    look("shop", 0);
    let first = look("shop", 1);
    first.iter().for_each(|news| radar.told(news, MINUTE));

    // When
    look("notes", 20);
    let again = look("shop", 21);

    // Then
    let told: Vec<_> = first.iter().map(|news| (news.agent.as_str(), news.other.as_str())).collect();
    assert_eq!((told, again.len()), (vec![("shop-one", "shop-two")], 0));
}
