//! Pull requests of a branch, as `gh` tells them, and the text a new one begins with.
//! Behavior: Orca src/shared/hosted-review and src/main/github, at the pinned commit.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// What to ask `gh` for.
pub const FIELDS: &str = "number,title,url,state,isDraft,mergeable,baseRefName,headRefOid,headRepositoryOwner,\
                          isCrossRepository,reviewDecision,statusCheckRollup";
/// Longest title GitHub takes.
const TITLE_CHARS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullState {
    Open,
    Draft,
    Merged,
    Closed,
}

/// What came of all checks together.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Checks {
    /// There are none.
    None,
    Failed,
    /// Nothing else has failed.
    Cancelled,
    Pending,
    Passed,
    /// They have ended without an opinion.
    Neutral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    Approved,
    ChangesRequested,
    Required,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub state: PullState,
    /// Branch it goes into.
    pub base: String,
    /// Last commit it has.
    pub head: String,
    pub checks: Checks,
    pub has_conflicts: bool,
    pub review: Option<Review>,
}

impl PullRequest {
    pub fn is_open(&self) -> bool {
        matches!(self.state, PullState::Open | PullState::Draft)
    }
}

/// What is known about the pull request of a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "pull", rename_all = "snake_case")]
pub enum PullAnswer {
    /// The project is not on GitHub.
    Elsewhere,
    /// The branch was not pushed.
    Unpublished,
    None,
    Found(PullRequest),
}

/// Text to begin with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullDraft {
    pub title: String,
    pub body: String,
    /// Branch it would go into, as the remote calls it.
    pub base: String,
    pub plan: PullPlan,
}

/// What would happen.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "plan", rename_all = "snake_case")]
pub enum PullPlan {
    /// There can be none now.
    Blocked { why: String },
    Possible {
        /// The project it is for, as `owner/name`.
        into: String,
        /// The branch, with the owner when it is in another project.
        from: String,
        /// Has the remote less than this computer?
        needs_push: bool,
        /// Last commit of the branch here.
        #[serde(default)]
        head: Option<String>,
    },
}

/// What the user saw when they agreed. An agent may have changed the branch or committed since.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Agreed {
    /// As in the plan.
    pub from: String,
    pub head: Option<String>,
}

/// Names of the branch somebody may mean, the most literal one first. `remote` is what the remote of the project is called
/// here. Orca: src/shared/source-control/hosted-review/hosted-review-refs.ts
pub fn base_names<'a>(written: &'a str, remote: &str) -> Vec<&'a str> {
    let written = written.trim();
    let of_remote = |name: &'a str| {
        let mut remotes = [remote, "origin", "upstream"].into_iter().filter(|remote| !remote.is_empty());
        remotes.find_map(|remote| name.strip_prefix(remote)?.strip_prefix('/'))
    };
    let names = match (written.strip_prefix("refs/heads/"), written.strip_prefix("refs/remotes/")) {
        (Some(name), _) => [Some(name), None],
        (_, Some(name)) => [of_remote(name), None],
        _ => [Some(written), of_remote(written)],
    };
    // git lets nobody call a branch `HEAD`. That of a remote only stands for another one. `feature/HEAD` is a branch.
    let is_branch = |name: &&'a str| !name.is_empty() && *name != "HEAD" && of_remote(name) != Some("HEAD");
    names.into_iter().flatten().filter(is_branch).collect()
}

/// Would a pull request into `written` go from a branch into itself? Letter case makes no difference, because it makes none
/// for the files of macOS that git keeps branches in.
pub fn is_into_itself(written: &str, remote: &str, branch: &str) -> bool {
    base_names(written, remote).iter().any(|name| name.eq_ignore_ascii_case(branch))
}

#[derive(Debug, Deserialize)]
struct Owner {
    login: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Listed {
    number: u64,
    title: String,
    url: String,
    state: String,
    #[serde(default)]
    is_draft: bool,
    #[serde(default)]
    mergeable: Option<String>,
    base_ref_name: String,
    head_ref_oid: String,
    #[serde(default)]
    head_repository_owner: Option<Owner>,
    #[serde(default)]
    is_cross_repository: bool,
    #[serde(default)]
    review_decision: Option<String>,
    #[serde(default)]
    status_check_rollup: Option<Vec<Check>>,
}

/// A run of GitHub Actions and the like, or a status that another service has set. Those have only a context and a state.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Check {
    name: Option<String>,
    workflow_name: Option<String>,
    context: Option<String>,
    status: Option<String>,
    conclusion: Option<String>,
    state: Option<String>,
    started_at: Option<String>,
}

fn is(value: Option<&String>, names: &[&str]) -> bool {
    value.is_some_and(|value| names.iter().any(|name| value.eq_ignore_ascii_case(name)))
}

impl Check {
    fn result(&self) -> Checks {
        let result = if self.state.is_some() { &self.state } else { &self.conclusion };
        let has_ended = self.state.is_some() || is(self.status.as_ref(), &["completed"]);
        match result.as_ref() {
            _ if !has_ended => Checks::Pending,
            it if is(it, &["cancelled"]) => Checks::Cancelled,
            it if is(it, &["failure", "error", "startup_failure", "timed_out", "stale"]) => Checks::Failed,
            it if is(it, &["pending", "expected", "action_required"]) => Checks::Pending,
            it if is(it, &["success", "skipped"]) => Checks::Passed,
            _ => Checks::Neutral,
        }
    }
}

/// Of a check that ran several times only the last run counts.
fn fold(checks: Vec<Check>) -> Checks {
    let mut last: HashMap<_, Check> = HashMap::new();
    for check in checks {
        let name = (check.workflow_name.clone(), check.name.clone(), check.context.clone());
        // These are times in one format, so their letters have the order of the times.
        let is_newer = last.get(&name).is_none_or(|other| other.started_at <= check.started_at);
        if is_newer {
            last.insert(name, check);
        }
    }
    let results: Vec<_> = last.values().map(Check::result).collect();
    [Checks::Failed, Checks::Cancelled, Checks::Pending, Checks::Passed, Checks::Neutral]
        .into_iter()
        .find(|wanted| results.contains(wanted))
        .unwrap_or(Checks::None)
}

impl Listed {
    fn read(self) -> PullRequest {
        let state = match self.state.to_ascii_lowercase().as_str() {
            "merged" => PullState::Merged,
            "open" if self.is_draft => PullState::Draft,
            "open" => PullState::Open,
            _ => PullState::Closed,
        };
        let review = match self.review_decision.unwrap_or_default().to_ascii_lowercase().as_str() {
            "approved" => Some(Review::Approved),
            "changes_requested" => Some(Review::ChangesRequested),
            "review_required" => Some(Review::Required),
            _ => None,
        };
        PullRequest {
            number: self.number,
            title: self.title.chars().filter(|c| !c.is_control()).collect(),
            url: self.url,
            state,
            base: self.base_ref_name,
            head: self.head_ref_oid,
            checks: fold(self.status_check_rollup.unwrap_or_default()),
            has_conflicts: is(self.mergeable.as_ref(), &["conflicting"]),
            review,
        }
    }

    /// Somebody else can have a branch of the same name in their fork.
    fn is_from(&self, from: From<'_>) -> bool {
        let owner = self.head_repository_owner.as_ref().map(|owner| owner.login.as_str());
        match from {
            // Its owner may have another name by now than in the address we know.
            From::Project => !self.is_cross_repository,
            From::Fork { owner: own } => {
                self.is_cross_repository && owner.is_some_and(|owner| owner.eq_ignore_ascii_case(own))
            }
        }
    }
}

/// Where the branch of a pull request is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum From<'a> {
    /// In the project it is for.
    Project,
    Fork {
        owner: &'a str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub pull: Option<PullRequest>,
    /// How many there were to choose from.
    pub count: usize,
}

/// The pull request to show for a branch whose last commit is `head`. An error when the list cannot be read, which must
/// never look like there is none.
pub fn choose(json: &[u8], from: From<'_>, head: Option<&str>) -> Result<Chosen, serde_json::Error> {
    let listed: Vec<Listed> = serde_json::from_slice(json)?;
    let count = listed.len();
    let mut own: Vec<_> = listed.into_iter().filter(|one| one.is_from(from)).map(Listed::read).collect();
    own.sort_by_key(|one| (!one.is_open(), std::cmp::Reverse(one.number)));
    // One that is over says something about this branch only while nothing was added to it.
    let pull = own.into_iter().find(|one| one.is_open() || Some(one.head.as_str()) == head);
    Ok(Chosen { pull, count })
}

#[derive(Debug, Deserialize)]
struct Brief {
    number: u64,
    state: String,
    head: BriefHead,
}

#[derive(Debug, Deserialize)]
struct BriefHead {
    sha: String,
}

/// The number of the one `choose` would take, from what the web interface of GitHub answers for exactly one branch.
pub fn choose_number(json: &[u8], head: Option<&str>) -> Result<Option<u64>, serde_json::Error> {
    let mut all: Vec<Brief> = serde_json::from_slice(json)?;
    let is_open = |one: &Brief| one.state.eq_ignore_ascii_case("open");
    all.sort_by_key(|one| (!is_open(one), std::cmp::Reverse(one.number)));
    Ok(all.iter().find(|one| is_open(one) || Some(one.head.sha.as_str()) == head).map(|one| one.number))
}

/// A single one, with the same fields as those of a list.
pub fn read_one(json: &[u8]) -> Result<PullRequest, serde_json::Error> {
    serde_json::from_slice(json).map(Listed::read)
}

/// `feature/fix-login` as somebody would write it.
fn readable(branch: &str) -> String {
    let name = branch.rsplit('/').next().unwrap_or_default().replace(['-', '_'], " ");
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut letters = name.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// `messages` are those of the commits, the newest first.
pub fn draft(branch: &str, messages: &[String], template: Option<String>, base: String, plan: PullPlan) -> PullDraft {
    let split = |message: &str| {
        let (subject, body) = message.trim().split_once('\n').unwrap_or((message.trim(), ""));
        (subject.trim().to_owned(), body.trim().to_owned())
    };
    let (title, body) = match messages {
        [only] => split(only),
        _ => {
            let list: Vec<_> = messages.iter().rev().map(|message| format!("- {}", split(message).0)).collect();
            (readable(branch), list.join("\n"))
        }
    };
    let title = if title.is_empty() { readable(branch) } else { title };
    PullDraft { title: title.chars().take(TITLE_CHARS).collect(), body: template.unwrap_or(body), base, plan }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::{Value, json};

    use super::*;

    #[rstest]
    #[case::plain("main", &["main"])]
    #[case::of_the_remote("mine/main", &["mine/main", "main"])]
    #[case::of_the_usual_remote(" origin/main ", &["origin/main", "main"])]
    #[case::full("refs/heads/origin/main", &["origin/main"])]
    #[case::full_of_the_remote("refs/remotes/mine/fix/login", &["fix/login"])]
    #[case::of_somebody_else("refs/remotes/theirs/main", &[])]
    #[case::folder_like_a_remote("originals/main", &["originals/main"])]
    #[case::only_a_remote("origin/", &["origin/"])]
    #[case::no_branch("HEAD", &[])]
    #[case::no_branch_of_the_usual_remote("origin/HEAD", &[])]
    #[case::no_branch_of_the_remote("refs/remotes/mine/HEAD", &[])]
    #[case::branch_that_only_ends_so("feature/HEAD", &["feature/HEAD"])]
    #[case::the_same_in_full("refs/heads/release/head", &["release/head"])]
    #[case::other_letter_case("head", &["head"])]
    #[case::nothing(" ", &[])]
    fn given_branch_as_somebody_writes_it_when_reading_it_then_the_names_it_can_have_there_are_known(
        #[case] written: &str,
        #[case] expected: &[&str],
    ) {
        // Given
        let remote = "mine";

        // When
        let names = base_names(written, remote);

        // Then
        assert_eq!(names, expected);
    }

    const PLAN: fn() -> PullPlan = || PullPlan::Blocked { why: String::new() };

    fn listed(number: u64, more: Value) -> Value {
        let mut one = json!({
            "number": number, "title": "Fix it", "url": "https://github.com/acme/shop/pull/1", "state": "OPEN",
            "isDraft": false, "mergeable": "MERGEABLE", "baseRefName": "main", "headRefOid": "c1",
            "headRepositoryOwner": {"id": "x", "login": "Acme"}, "isCrossRepository": false, "reviewDecision": "",
            "statusCheckRollup": [],
        });
        one.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        one
    }

    fn chosen(list: &[Value]) -> Option<PullRequest> {
        choose(&serde_json::to_vec(list).unwrap(), From::Project, Some("c1")).unwrap().pull
    }

    #[rstest]
    #[case::own_fork(json!({"headRepositoryOwner": {"login": "Me"}, "isCrossRepository": true}), Some(1))]
    #[case::other_fork(json!({"headRepositoryOwner": {"login": "you"}, "isCrossRepository": true}), None)]
    #[case::fork_that_is_gone(json!({"headRepositoryOwner": null, "isCrossRepository": true}), None)]
    #[case::branch_of_the_project(json!({}), None)]
    fn given_branch_in_a_fork_when_choosing_then_only_one_from_that_fork_counts(
        #[case] more: Value,
        #[case] expected: Option<u64>,
    ) {
        // Given
        let list = serde_json::to_vec(&[listed(1, more)]).unwrap();

        // When
        let chosen = choose(&list, From::Fork { owner: "me" }, Some("c1")).unwrap();

        // Then
        assert_eq!((chosen.pull.map(|one| one.number), chosen.count), (expected, 1));
    }

    #[rstest]
    #[case::open_before_a_newer_closed_one(json!({}), json!({"state": "CLOSED"}), Some(1))]
    #[case::merged_with_the_same_commit(json!({"state": "CLOSED", "headRefOid": "c0"}), json!({"state": "MERGED"}), Some(2))]
    #[case::merged_before_more_was_added(json!({"state": "MERGED", "headRefOid": "c0"}), json!({"state": "CLOSED", "headRefOid": "c0"}), None)]
    #[case::project_whose_owner_has_a_new_name(json!({"headRepositoryOwner": {"login": "new"}}), json!({"state": "CLOSED"}), Some(1))]
    #[case::of_a_fork(json!({"headRepositoryOwner": {"login": "other"}, "isCrossRepository": true}), json!({"headRepositoryOwner": null, "isCrossRepository": true}), None)]
    fn given_pull_requests_with_the_name_of_the_branch_when_choosing_then_only_its_own_counts(
        #[case] first: Value,
        #[case] second: Value,
        #[case] expected: Option<u64>,
    ) {
        // Given
        let list = [listed(1, first), listed(2, second)];

        // When
        let chosen = chosen(&list);

        // Then
        assert_eq!(chosen.map(|one| one.number), expected);
    }

    #[rstest]
    #[case::none(json!([]), Checks::None)]
    #[case::passed(json!([{"name": "a", "status": "COMPLETED", "conclusion": "SUCCESS"}, {"name": "b", "status": "COMPLETED", "conclusion": "SKIPPED"}]), Checks::Passed)]
    #[case::one_fails(json!([{"name": "a", "status": "IN_PROGRESS", "conclusion": ""}, {"context": "ci", "state": "FAILURE"}]), Checks::Failed)]
    #[case::one_runs(json!([{"name": "a", "status": "QUEUED", "conclusion": ""}, {"context": "ci", "state": "SUCCESS"}]), Checks::Pending)]
    #[case::waits_for_somebody(json!([{"name": "a", "status": "COMPLETED", "conclusion": "ACTION_REQUIRED"}]), Checks::Pending)]
    #[case::only_cancelled(json!([{"name": "a", "status": "COMPLETED", "conclusion": "CANCELLED"}, {"name": "b", "status": "COMPLETED", "conclusion": "SUCCESS"}]), Checks::Cancelled)]
    #[case::cancelled_and_failed(json!([{"name": "a", "status": "COMPLETED", "conclusion": "CANCELLED"}, {"name": "b", "status": "COMPLETED", "conclusion": "TIMED_OUT"}]), Checks::Failed)]
    #[case::unknown_result(json!([{"name": "a", "status": "COMPLETED", "conclusion": "SOMETHING_NEW"}]), Checks::Neutral)]
    #[case::ran_again(json!([
        {"name": "a", "workflowName": "w", "status": "COMPLETED", "conclusion": "SUCCESS", "startedAt": "2026-01-02T00:00:00Z"},
        {"name": "a", "workflowName": "w", "status": "COMPLETED", "conclusion": "FAILURE", "startedAt": "2026-01-01T00:00:00Z"}
    ]), Checks::Passed)]
    #[case::same_name_in_another_workflow(json!([
        {"name": "a", "workflowName": "w", "status": "COMPLETED", "conclusion": "SUCCESS", "startedAt": "2026-01-02T00:00:00Z"},
        {"name": "a", "workflowName": "v", "status": "COMPLETED", "conclusion": "FAILURE", "startedAt": "2026-01-01T00:00:00Z"}
    ]), Checks::Failed)]
    fn given_checks_when_reading_then_the_worst_of_their_last_runs_counts(
        #[case] checks: Value,
        #[case] expected: Checks,
    ) {
        // Given
        let list = [listed(1, json!({"statusCheckRollup": checks}))];

        // When
        let chosen = chosen(&list);

        // Then
        assert_eq!(chosen.map(|one| one.checks), Some(expected));
    }

    #[test]
    fn given_draft_with_conflicts_when_reading_then_both_are_told() {
        // Given
        let more = json!({"isDraft": true, "mergeable": "CONFLICTING", "reviewDecision": "CHANGES_REQUESTED", "title": "a\u{1b}b"});

        // When
        let one = chosen(&[listed(7, more)]).unwrap();

        // Then
        assert_eq!((one.state, one.has_conflicts), (PullState::Draft, true));
        assert_eq!((one.review, one.title.as_str()), (Some(Review::ChangesRequested), "ab"));
    }

    #[test]
    fn given_answer_that_is_no_list_when_choosing_then_it_is_an_error_and_not_none() {
        // Given
        let answers: [&[u8]; 3] = [b"", b"{}", b"[{\"number\": 1}]"];

        // When
        let results = answers.map(|answer| choose(answer, From::Project, None));

        // Then
        assert!(results.iter().all(Result::is_err), "{results:?}");
    }

    #[rstest]
    #[case::one_commit(&["Fix the login\n\nIt went home.\n"], None, "Fix the login", "It went home.")]
    #[case::several(&["Second\n\nx", "First"], None, "Fix login page", "- First\n- Second")]
    #[case::template(&["Fix the login\n\nIt went home."], Some("## Why"), "Fix the login", "## Why")]
    #[case::none(&[], None, "Fix login page", "")]
    fn given_commits_when_drafting_then_the_text_comes_from_them(
        #[case] messages: &[&str],
        #[case] template: Option<&str>,
        #[case] title: &str,
        #[case] body: &str,
    ) {
        // Given
        let messages: Vec<_> = messages.iter().map(|message| (*message).to_owned()).collect();

        // When
        let draft = draft("feature/fix-login_page", &messages, template.map(str::to_owned), "main".into(), PLAN());

        // Then
        assert_eq!((draft.title.as_str(), draft.body.as_str()), (title, body));
    }
}
