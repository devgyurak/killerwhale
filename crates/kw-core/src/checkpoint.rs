//! How the files of a worktree were before and after the turns of its agents.

use std::collections::{BTreeSet, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::agent::{Activity, AgentKind};
use crate::id::WorkspaceId;
use crate::path::FileName;
use crate::project::Millis;

/// Checkpoints whose files are kept together, and go together.
pub const BATCH: u32 = 25;
/// So between 50 and 75 are kept.
const BATCHES: u32 = 3;
/// Files closed to others whose modes are noted one by one.
pub const MOST_CLOSED: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Moment {
    /// An agent has got something to do.
    Before,
    /// It has finished, or was stopped.
    After,
    /// The user has gone back to another checkpoint, and this is what was there.
    Rewind,
}

/// What going back does to files, sorted for the user: one they have made since then would be missed most.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Effect {
    pub deleted: Vec<FileName>,
    pub restored: Vec<FileName>,
    /// Nobody has told which of the two it is.
    pub changed: Vec<FileName>,
}

impl Effect {
    /// `gone` are those of the files that are deleted, if that is known.
    pub fn of(files: Vec<FileName>, gone: Option<&[FileName]>) -> Self {
        let Some(gone) = gone else { return Self { changed: files, ..Self::default() } };
        let gone: HashSet<_> = gone.iter().collect();
        let (deleted, restored) = files.into_iter().partition(|file| gone.contains(file));
        Self { deleted, restored, changed: Vec::new() }
    }

    /// Those with files in them, and what happens to these.
    pub fn groups(&self) -> impl Iterator<Item = (&'static str, &[FileName])> {
        let all = [
            (t!("deleted|files will be"), &self.deleted),
            (t!("restored|files will be"), &self.restored),
            (t!("changed|files will be"), &self.changed),
        ];
        all.into_iter().filter(|(_, files)| !files.is_empty()).map(|(what, files)| (what, files.as_slice()))
    }

    pub fn is_empty(&self) -> bool {
        self.groups().next().is_none()
    }
}

/// `1 file`, `2 files`.
pub fn count(files: usize) -> String {
    tn!(files, "{count} file", "{count} files")
}

/// The files of a worktree, as git would store them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub head: String,
    pub tree: String,
    /// Too large to be kept, so they stay as they are when somebody goes back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub omitted: Vec<FileName>,
    /// Files that others may not read, with their mode. Git does not keep that.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub closed: Vec<(FileName, u32)>,
    /// More than `MOST_CLOSED` are closed, so all that come back are.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub is_closed: bool,
}

impl Saved {
    /// Files that nobody touches when going back from `now` to this: one of the two does not have them.
    pub fn staying(&self, now: &Self) -> BTreeSet<FileName> {
        self.omitted.iter().chain(&now.omitted).cloned().collect()
    }
}

/// Whether a path is one of these, or in a folder that has the name of one of them by now.
pub fn is_below(names: &BTreeSet<FileName>, path: &Path) -> bool {
    path.ancestors().any(|place| names.contains(place))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub number: u32,
    pub at: Millis,
    pub moment: Moment,
    /// Whose turn it was.
    pub agent: Option<AgentKind>,
    /// Files that are different from the checkpoint before it.
    pub files: u32,
    pub saved: Saved,
}

impl Checkpoint {
    pub fn batch(&self) -> u32 {
        self.number / BATCH
    }

    /// In a few words, such as `before Claude Code`.
    pub fn label(&self) -> String {
        let who = self.agent.map_or(t!("an agent"), AgentKind::label);
        match self.moment {
            Moment::Before => t!("before {agent}", agent = who),
            Moment::After => t!("after {agent}", agent = who),
            Moment::Rewind => t!("before going back").to_owned(),
        }
    }
}

/// The checkpoints of a worktree, the oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    pub workspace: WorkspaceId,
    pub next: u32,
    pub checkpoints: Vec<Checkpoint>,
    /// Why the files were not kept at the last turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trouble: Option<String>,
}

impl History {
    pub fn new(workspace: WorkspaceId) -> Self {
        // One for "none" is left.
        Self { workspace, next: 1, checkpoints: Vec::new(), trouble: None }
    }

    pub fn get(&self, number: u32) -> Option<&Checkpoint> {
        self.checkpoints.iter().find(|checkpoint| checkpoint.number == number)
    }

    /// Where the files of the next one go.
    pub fn next_batch(&self) -> u32 {
        self.next / BATCH
    }

    /// Adds one, and drops the oldest batch when there are too many. Tells the number of the new one.
    pub fn add(&mut self, at: Millis, moment: Moment, agent: Option<AgentKind>, files: u32, saved: Saved) -> u32 {
        let number = self.next;
        self.checkpoints.push(Checkpoint { number, at, moment, agent, files, saved });
        self.next += 1;
        let oldest = (number / BATCH).saturating_sub(BATCHES - 1);
        self.checkpoints.retain(|checkpoint| checkpoint.batch() >= oldest);
        number
    }

    pub fn has_batch(&self, batch: u32) -> bool {
        batch == self.next_batch() || self.checkpoints.iter().any(|checkpoint| checkpoint.batch() == batch)
    }
}

/// What an agent did when it was looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Glance {
    pub activity: Activity,
    /// When that began.
    pub since: Millis,
    /// The turn is over, even if a subagent asks something while the agent waits.
    pub is_over: bool,
    /// How many turns the agent has finished.
    pub finishes: u64,
}

impl Glance {
    fn is_busy(self) -> bool {
        matches!(self.activity, Activity::Working | Activity::Background | Activity::NeedsYou(_))
    }

    /// Whether a turn has begun or ended since the last glance. `before` is None for an agent that nobody has seen yet.
    pub fn after(self, before: Option<Self>) -> Option<Moment> {
        if let Some(before) = before {
            let asked_in_wait = matches!(before.activity, Activity::NeedsYou(_)) && before.is_over;
            if asked_in_wait && self.is_busy() && !self.is_over {
                return Some(Moment::Before);
            }
            if before.is_over && !self.is_over && self.is_busy() {
                return Some(Moment::Before);
            }
            if !before.is_over && self.is_over && self.is_busy() {
                return Some(Moment::After);
            }
            if self.finishes > before.finishes {
                if self.is_busy() && !self.is_over {
                    return Some(Moment::Before);
                }
                return Some(Moment::After);
            }
        }
        match (before.is_some_and(Self::is_busy), self.is_busy()) {
            (false, true) if before.is_none() || !self.is_over => Some(Moment::Before),
            (true, false) => Some(Moment::After),
            // A whole turn between two glances.
            (false, false) if before.is_some_and(|before| before.since < self.since) => {
                matches!(self.activity, Activity::Done(_)).then_some(Moment::After)
            }
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;
    use crate::agent::{Need, Outcome};

    #[test]
    fn given_many_turns_when_adding_checkpoints_then_the_oldest_go_batch_by_batch() {
        // Given
        let mut history = History::new(WorkspaceId::new("w"));
        let mut add = |_: u32| history.add(0, Moment::After, None, 1, Saved::default());

        // When
        let last = (0..100).map(&mut add).last();

        // Then
        assert_eq!(last, Some(100));
        assert_eq!(history.checkpoints.first().map(|one| (one.number, one.batch())), Some((50, 2)));
        assert_eq!((history.checkpoints.len(), history.has_batch(1), history.has_batch(4)), (51, false, true));
    }

    #[rstest]
    #[case::itself("web/b.txt", true)]
    #[case::in_a_folder_of_that_name("web/b.txt/new/c.txt", true)]
    #[case::beside_it("web/b.txt.old", false)]
    #[case::above_it("web", false)]
    fn given_file_that_stays_when_asking_for_a_path_then_all_below_that_name_stay(
        #[case] path: &str,
        #[case] expected: bool,
    ) {
        // Given
        let names = BTreeSet::from([FileName("web/b.txt".into())]);

        // When
        let stays = is_below(&names, Path::new(path));

        // Then
        assert_eq!(stays, expected);
    }

    const DONE: Activity = Activity::Done(Outcome::Completed);

    #[rstest]
    #[case::first_prompt(Some((Activity::Idle, 1)), (Activity::Working, 2), Some(Moment::Before))]
    #[case::unknown_works(Some((Activity::Unknown, 1)), (Activity::Working, 2), Some(Moment::Before))]
    #[case::unknown_asks(Some((Activity::Unknown, 1)), (Activity::NeedsYou(Need::Question), 2), Some(Moment::Before))]
    #[case::working_unknown(Some((Activity::Working, 1)), (Activity::Unknown, 2), Some(Moment::After))]
    #[case::background_unknown(Some((Activity::Background, 1)), (Activity::Unknown, 2), Some(Moment::After))]
    #[case::unknown_agent(None, (Activity::Working, 2), Some(Moment::Before))]
    #[case::unknown_agent_that_rests(None, (DONE, 2), None)]
    #[case::goes_on(Some((Activity::Working, 1)), (Activity::Working, 1), None)]
    #[case::asks(Some((Activity::Working, 1)), (Activity::NeedsYou(Need::Permission), 2), None)]
    #[case::waits_for_background(Some((Activity::Working, 1)), (Activity::Background, 2), Some(Moment::After))]
    #[case::works_again(Some((Activity::Background, 1)), (Activity::Working, 2), Some(Moment::Before))]
    #[case::has_finished(Some((Activity::Working, 1)), (DONE, 2), Some(Moment::After))]
    #[case::fails_after_a_question(Some((Activity::NeedsYou(Need::Question), 1)), (Activity::Idle, 2), Some(Moment::After))]
    #[case::rests(Some((DONE, 1)), (DONE, 1), None)]
    #[case::short_turn(Some((DONE, 1)), (DONE, 5), Some(Moment::After))]
    fn given_two_glances_at_an_agent_when_a_turn_begins_or_ends_between_then_it_is_noticed(
        #[case] before: Option<(Activity, Millis)>,
        #[case] now: (Activity, Millis),
        #[case] expected: Option<Moment>,
    ) {
        // Given
        let glance = |(activity, since)| Glance {
            activity,
            since,
            is_over: matches!(activity, Activity::Idle | Activity::Background | Activity::Done(_)),
            finishes: 0,
        };

        // When
        let moment = glance(now).after(before.map(glance));

        // Then
        assert_eq!(moment, expected);
    }

    #[test]
    fn given_a_question_during_a_wait_when_it_ends_or_work_start_then_the_turn_is_noticed() {
        // Given
        let question = Glance { activity: Activity::NeedsYou(Need::Question), since: 1, is_over: true, finishes: 0 };

        // When
        let starts =
            Glance { activity: Activity::Working, since: 2, is_over: false, finishes: 0 }.after(Some(question));
        let waits =
            Glance { activity: Activity::Background, since: 2, is_over: true, finishes: 0 }.after(Some(question));

        // Then
        assert_eq!((starts, waits), (Some(Moment::Before), None));
    }

    #[test]
    fn given_a_turn_ended_and_another_began_between_glances_when_looked_at_then_a_before_is_noticed() {
        // Given
        let before = Glance { activity: Activity::Working, since: 1, is_over: false, finishes: 1 };
        let after = Glance { activity: Activity::Working, since: 2, is_over: false, finishes: 2 };

        // When
        let moment = after.after(Some(before));

        // Then
        assert_eq!(moment, Some(Moment::Before));
    }

    #[test]
    fn given_a_whole_turn_between_glances_when_a_background_wait_starts_then_it_is_noticed() {
        // Given
        let before = Glance { activity: DONE, since: 1, is_over: true, finishes: 1 };
        let after = Glance { activity: Activity::Background, since: 2, is_over: true, finishes: 2 };

        // When
        let moment = after.after(Some(before));

        // Then
        assert_eq!(moment, Some(Moment::After));
    }

    #[rstest]
    #[case::told(Some(&["later.txt"][..]), vec![("deleted", 1), ("restored", 2)])]
    #[case::none_is_deleted(Some(&[][..]), vec![("restored", 3)])]
    #[case::older_daemon(None, vec![("changed", 3)])]
    fn given_files_that_going_back_changes_when_sorting_them_then_nobody_calls_a_deleted_one_restored(
        #[case] gone: Option<&[&str]>,
        #[case] expected: Vec<(&str, usize)>,
    ) {
        // Given
        let named = |names: &[&str]| names.iter().map(|name| FileName(name.into())).collect::<Vec<_>>();

        // When
        let effect = Effect::of(named(&["a.ts", "later.txt", "z.ts"]), gone.map(named).as_deref());

        // Then
        assert_eq!(effect.groups().map(|(what, files)| (what, files.len())).collect::<Vec<_>>(), expected);
    }
}
