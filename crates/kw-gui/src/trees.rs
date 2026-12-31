//! What is not committed in the workspace the user looks at and in worktrees of an open conflict comparison while Merge order is visible.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Context, EventEmitter, Task};
use kw_app::api::{Edit, Failure, FailureKind, Look, Reply, Request};
use kw_core::id::WorkspaceId;
use kw_core::source_control::WorkingTree;

use crate::link::{Shared, off_thread};

/// Pause between two looks. Slow repositories get longer ones, so that git never works all the time.
const PAUSE: Duration = Duration::from_secs(2);
const PAUSE_IN_BACKGROUND: Duration = Duration::from_secs(15);
const TIMES_SLOWER: u32 = 20;
const LONGEST_PAUSE: Duration = Duration::from_secs(120);

#[derive(Default)]
pub struct Known {
    /// None until git has answered once.
    pub tree: Option<Arc<WorkingTree>>,
    /// Why the last look failed. `tree` is older then.
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TreesSignal {
    Polled(WorkspaceId),
}

impl EventEmitter<TreesSignal> for Trees {}

pub struct Trees {
    backend: Shared,
    known: HashMap<WorkspaceId, Known>,
    watched: Vec<WorkspaceId>,
    is_window_active: bool,
    looking: Vec<Task<()>>,
}

pub(crate) fn pause(took: Duration, is_window_active: bool) -> Duration {
    let least = if is_window_active { PAUSE } else { PAUSE_IN_BACKGROUND };
    least.max((took * TIMES_SLOWER).min(LONGEST_PAUSE))
}

impl Trees {
    pub fn new(backend: Shared) -> Self {
        Self { backend, known: HashMap::new(), watched: Vec::new(), is_window_active: true, looking: Vec::new() }
    }

    pub fn of(&self, workspace: &WorkspaceId) -> Option<&Known> {
        self.known.get(workspace)
    }

    /// Follows these workspaces from now on, or none.
    pub fn watch(&mut self, mut workspaces: Vec<WorkspaceId>, cx: &mut Context<Self>) {
        workspaces.sort_by(|one, other| one.as_str().cmp(other.as_str()));
        workspaces.dedup();
        if self.watched == workspaces {
            return;
        }
        self.watched = workspaces;
        self.look(cx);
    }

    pub fn set_active(&mut self, is_window_active: bool, cx: &mut Context<Self>) {
        if self.is_window_active != is_window_active {
            self.is_window_active = is_window_active;
            if is_window_active {
                self.look(cx);
            }
        }
    }

    /// Looks now, and again and again.
    pub fn look(&mut self, cx: &mut Context<Self>) {
        self.looking.clear();
        for workspace in self.watched.clone() {
            let task = cx.spawn(async move |trees, cx| {
                loop {
                    let started = Instant::now();
                    let Ok(backend) = trees.read_with(cx, |trees, _| trees.backend.clone()) else { return };
                    let request = Request::Look { workspace: workspace.clone(), look: Look::Changes };
                    let reply = off_thread(move || backend.request(request)).recv().await;
                    let took = started.elapsed();
                    let Ok(pause) = trees.update(cx, |trees, cx| {
                        trees.receive(&workspace, reply.ok(), cx);
                        pause(took, trees.is_window_active)
                    }) else {
                        return;
                    };
                    cx.background_executor().timer(pause).await;
                }
            });
            self.looking.push(task);
        }
    }

    fn receive(&mut self, workspace: &WorkspaceId, reply: Option<Result<Reply, Failure>>, cx: &mut Context<Self>) {
        let known = self.known.entry(workspace.clone()).or_default();
        let (tree, error) = match reply {
            Some(Ok(Reply::WorkingTree(tree))) => (Some(tree), None),
            Some(Err(failure)) => (None, Some(failure.message)),
            Some(Ok(_)) => (None, Some(t!("the daemon gave another answer").to_owned())),
            None => (None, Some(t!("the daemon did not answer").to_owned())),
        };
        let is_new = tree.as_deref().is_some_and(|tree| known.tree.as_deref() != Some(tree));
        if is_new {
            known.tree = tree.map(|tree| Arc::new(*tree));
        }
        if is_new || known.error != error {
            known.error = error;
            cx.notify();
        } else if known.tree.is_some() && error.is_none() {
            // A pinned path beyond a cap may have changed while the capped snapshot stayed equal.
            cx.emit(TreesSignal::Polled(workspace.clone()));
        }
    }

    /// Changes something and looks again. `then` hears how it went.
    pub fn edit(
        &self,
        workspace: WorkspaceId,
        edit: Edit,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<(), String>, &mut Context<Self>) + 'static,
    ) {
        let backend = self.backend.clone();
        let reply = off_thread(move || backend.request(Request::Edit { workspace, edit }));
        cx.spawn(async move |trees, cx| {
            let gone = || Err(Failure::new(FailureKind::Unavailable, t!("the request was cut off")));
            let reply = reply.recv().await.unwrap_or_else(|_| gone());
            trees.update(cx, |trees, cx| {
                then(trees, reply.map(drop).map_err(|failure| failure.message), cx);
                trees.look(cx);
                cx.notify();
            })
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use gpui::{AppContext as _, TestAppContext};
    use kw_app::api::State;
    use kw_app::ports::WatchPaths;
    use kw_core::id::SessionId;
    use kw_core::session::GridSize;
    use rstest::rstest;

    use super::*;
    use crate::link::{Attached, Backend, Watch};

    /// The tests hand over the answers themselves.
    struct Nobody;

    fn gone() -> Failure {
        Failure::new(FailureKind::Unavailable, "gone")
    }

    impl Backend for Nobody {
        fn request(&self, _: Request) -> Result<Reply, Failure> {
            Err(gone())
        }

        fn follow(&self, _: bool, _: &mut dyn FnMut(State) -> bool) -> Failure {
            gone()
        }

        fn attach(&self, _: &SessionId, _: Option<GridSize>) -> Result<Attached, Failure> {
            Err(gone())
        }

        fn daemon_version(&self) -> Option<String> {
            None
        }

        fn restart_daemon(&self, _: bool) -> Result<(), Failure> {
            Err(gone())
        }

        fn watch(&self, _: &WorkspaceId, _: &WatchPaths) -> Result<Watch, Failure> {
            Err(gone())
        }
    }

    fn same_tree() -> Option<Result<Reply, Failure>> {
        Some(Ok(Reply::WorkingTree(Box::default())))
    }

    #[rstest]
    #[case::it_found_the_same(same_tree(), 2)]
    #[case::git_failed(Some(Err(gone())), 0)]
    #[case::another_answer(Some(Ok(Reply::Done)), 0)]
    #[case::no_answer(None, 0)]
    fn given_known_changes_when_looking_twice_more_then_only_looks_that_worked_count_as_polled(
        #[case] reply: Option<Result<Reply, Failure>>,
        #[case] expected: usize,
    ) {
        // Given
        let mut cx = TestAppContext::single();
        let workspace = WorkspaceId::new("ws_1");
        let trees = cx.new(|_| Trees::new(Arc::new(Nobody)));
        let mut signals = cx.events(&trees);
        trees.update(&mut cx, |trees, cx| trees.receive(&workspace, same_tree(), cx));

        // When
        trees.update(&mut cx, |trees, cx| trees.receive(&workspace, reply.clone(), cx));
        trees.update(&mut cx, |trees, cx| trees.receive(&workspace, reply, cx));
        cx.run_until_parked();

        // Then
        let polled = std::iter::from_fn(|| signals.try_recv().ok());
        assert_eq!(polled.count(), expected);
    }

    #[rstest]
    #[case::fast(20, true, 2)]
    #[case::slow(1000, true, 20)]
    #[case::very_slow(60_000, true, 120)]
    #[case::in_the_background(20, false, 15)]
    fn given_time_git_took_when_pausing_then_it_rests_far_longer_than_it_works(
        #[case] took: u64,
        #[case] is_active: bool,
        #[case] expected: u64,
    ) {
        // Given
        let took = Duration::from_millis(took);

        // When
        let pause = pause(took, is_active);

        // Then
        assert_eq!(pause, Duration::from_secs(expected));
    }
}
