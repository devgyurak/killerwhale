//! What becomes of the work in worktrees, as the window shows it, and the dialogs that begin and end it.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use gpui::MouseButton;
use kw_app::api::{Edit, Failure, FailureKind, Look, NewAgent, Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::project::Workspace;
use kw_core::pull_request::{Checks, PullAnswer, PullDraft, PullRequest, PullState};
use kw_core::session::Session;
use kw_core::source_control::{Branch, Digest, Distance, Exchange, LineCount, WorkingTree};
use kw_core::ui::{Side, StartsWith, Ui};
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk, desk_with, selected, session};
use support::shot;

type Answer = Option<Result<Reply, Failure>>;

/// The project of the selected worktree is on GitHub.
fn published() -> Value {
    let mut value = busy();
    value["projects"][0]["forge"] = json!({"host": "github.com", "owner": "acme", "repo": "shop"});
    value
}

fn digest() -> Digest {
    let lines = LineCount { added: 120, removed: 30 };
    let distance = Distance { base: "refs/remotes/origin/main".into(), ahead: 2, behind: 3, lines };
    Digest { branch: Some("fix-login".into()), uncommitted: 1, distance: Some(distance), ..Digest::default() }
}

fn pull() -> PullRequest {
    let (title, url) = ("Fix the login".into(), "https://github.com/acme/shop/pull/7".into());
    let (base, head, checks) = ("main".into(), "c1".into(), Checks::Failed);
    let state = PullState::Open;
    PullRequest { number: 7, title, url, state, base, head, checks, has_conflicts: false, review: None }
}

/// The selected worktree has come this far. The others are as they were made.
fn tells(request: &Request, digest: &Digest, pull: &PullAnswer) -> Answer {
    let Request::Look { workspace, look } = request else { return None };
    let is_selected = workspace.as_str() == "ws_2";
    let tree = WorkingTree { branch: Some("fix-login".into()), ..WorkingTree::default() };
    match look {
        Look::Digest => Some(Ok(Reply::Digest(if is_selected { digest.clone() } else { Digest::default() }))),
        Look::PullRequest if is_selected => Some(Ok(Reply::PullRequest(pull.clone()))),
        Look::PullRequest => Some(Ok(Reply::PullRequest(PullAnswer::Unpublished))),
        Look::Changes => Some(Ok(Reply::WorkingTree(Box::new(tree)))),
        Look::PullDraft => {
            let (title, body, base) = ("Fix the login".into(), "It went home.".into(), "main".into());
            Some(Ok(Reply::PullDraft(PullDraft { title, body, base })))
        }
        _ => None,
    }
}

/// The same, but nobody can ask GitHub.
fn fails(request: &Request) -> Answer {
    match request {
        Request::Look { look: Look::PullRequest, .. } => {
            Some(Err(Failure::new(FailureKind::Unavailable, "gh is not signed in")))
        }
        request => tells(request, &digest(), &PullAnswer::None),
    }
}

fn is_merge(request: &Request, place: &str) -> bool {
    matches!(request, Request::Edit { edit: Edit::MergeBase, workspace } if workspace.as_str() == place)
}

fn is_push(request: &Request) -> bool {
    matches!(request, Request::Edit { edit: Edit::Exchange { exchange: Exchange::Push }, .. })
}

fn is_pull(request: &Request, own: [&str; 3]) -> bool {
    matches!(request, Request::CreatePullRequest { title, body, base, draft: false, .. } if [title, body, base] == own)
}

/// A worktree with this name from this base.
fn is_new(request: &Request, own_name: &str, own_base: &str) -> bool {
    matches!(request, Request::CreateWorktree { name, base, .. }
        if name == own_name && base.as_deref() == Some(own_base))
}

fn is_agent(request: &Request, own: AgentKind, place: &str, own_prompt: Option<&str>) -> bool {
    matches!(request, Request::StartAgent(NewAgent { kind, workspace: Some(workspace), prompt, .. })
        if *kind == own && workspace.as_str() == place && prompt.as_deref() == own_prompt)
}

fn with_changes() -> Ui {
    Ui { side: Some(Side::Changes), ..selected("ws_2") }
}

fn knows(desk: &mut Desk) {
    desk.asked("the numbers", |request| matches!(request, Request::Look { look: Look::Digest, .. }));
    // One after the other, with pauses in between.
    desk.pass(2_000);
    desk.pass(2_000);
    desk.pass(2_000);
    desk.asked("GitHub", |request| is_look(request, &Look::PullRequest, "ws_2"));
    desk.settle();
}

fn is_look(request: &Request, wanted: &Look, place: &str) -> bool {
    matches!(request, Request::Look { workspace, look } if look == wanted && workspace.as_str() == place)
}

#[test]
fn given_worktrees_when_looking_then_each_is_asked_for_and_the_selected_one_tells_its_numbers() {
    // Given
    let before = {
        let mut desk = desk(with_changes(), published());
        desk.opened("se_1");
        shot(&mut desk.cx, desk.window.into(), "outcomes-none")
    };
    let mut desk =
        desk_with(with_changes(), published(), |request| tells(request, &digest(), &PullAnswer::Found(pull())));

    // When
    desk.opened("se_1");
    knows(&mut desk);
    let after = shot(&mut desk.cx, desk.window.into(), "outcomes");

    // Then
    let row = |picture: &image::RgbaImage| image::imageops::crop_imm(picture, 0, 250, 560, 30).to_image();
    assert!(row(&before) != row(&after), "there is no line below the worktree");
    asked_for(["ws_1", "ws_2", "ws_3"], |id| desk.daemon.asked(|request| is_look(request, &Look::Digest, id)));
}

fn asked_for<const N: usize>(ids: [&str; N], is_so: impl Fn(&str) -> bool) {
    assert!(ids.iter().all(|id| is_so(id)), "not all of {ids:?}");
}

#[test]
fn given_project_that_is_not_on_github_when_looking_then_nobody_asks_there() {
    // Given
    let mut desk = desk_with(with_changes(), busy(), |request| tells(request, &digest(), &PullAnswer::None));

    // When
    desk.opened("se_1");
    desk.asked("the numbers", |request| matches!(request, Request::Look { look: Look::Digest, .. }));
    desk.pass(60_000);

    // Then
    assert!(!desk.daemon.asked(|request| matches!(request, Request::Look { look: Look::PullRequest, .. })));
}

#[test]
fn given_github_that_does_not_answer_when_time_goes_by_then_it_is_asked_less_and_less() {
    // Given
    let mut desk = desk_with(with_changes(), published(), fails);
    let count =
        |desk: &Desk| desk.daemon.count(|request| matches!(request, Request::Look { look: Look::PullRequest, .. }));
    desk.opened("se_1");
    desk.asked("GitHub", |request| matches!(request, Request::Look { look: Look::PullRequest, .. }));
    desk.settle();

    // When
    let first = count(&desk);
    desk.pass(59_000);
    let early = count(&desk);
    desk.pass(2_000);
    let second = count(&desk);
    desk.pass(61_000);
    let too_early = count(&desk);
    desk.pass(61_000);
    let third = count(&desk);

    // Then
    assert_eq!([first, early, second, too_early, third], [1, 1, 2, 2, 3]);
}

#[test]
fn given_branch_behind_its_base_when_clicking_on_merge_then_the_base_is_merged_and_the_numbers_are_asked_anew() {
    // Given
    let mut desk = desk_with(with_changes(), published(), |request| tells(request, &digest(), &PullAnswer::None));
    desk.opened("se_1");
    knows(&mut desk);
    shot(&mut desk.cx, desk.window.into(), "next-steps");
    let count = |desk: &Desk| desk.daemon.count(|request| is_look(request, &Look::PullRequest, "ws_2"));
    let before = count(&desk);

    // When
    desk.click(MouseButton::Left, MERGE.0, MERGE.1);
    desk.settle();

    // Then
    desk.asked("the merge", |request| is_merge(request, "ws_2"));
    desk.settle();
    desk.settle();
    assert_eq!(count(&desk), before + 1);
}

/// Where the buttons below the changes are.
const MERGE: (f32, f32) = (1050.0, 639.0);
const CREATE: (f32, f32) = (935.0, 671.0);

#[rstest]
#[case::never_pushed(None, 0, 1)]
#[case::pushed(Some("origin/fix-login"), 0, 0)]
#[case::pushed_before_the_last_commit(Some("origin/fix-login"), 1, 1)]
fn given_branch_when_creating_a_pull_request_then_it_is_pushed_only_when_it_has_to_be(
    #[case] upstream: Option<&'static str>,
    #[case] ahead: u32,
    #[case] pushes: usize,
) {
    // Given
    let digest = Digest { uncommitted: 0, upstream: upstream.map(str::to_owned), ahead, ..digest() };
    let mut desk = desk_with(with_changes(), published(), move |request| tells(request, &digest, &PullAnswer::None));
    desk.opened("se_1");
    knows(&mut desk);

    // When
    desk.click(MouseButton::Left, CREATE.0, CREATE.1);
    desk.asked("a draft", |request| is_look(request, &Look::PullDraft, "ws_2"));
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "pull-request");
    let early = desk.daemon.asked(|request| matches!(request, Request::CreatePullRequest { .. }));
    desk.write("!");
    desk.press("enter", "enter");

    // Then
    assert!(!early, "nobody has agreed yet");
    desk.asked("the pull request", |request| is_pull(request, ["Fix the login!", "It went home.", "main"]));
    assert_eq!(desk.daemon.count(is_push), pushes);
}

#[test]
fn given_uncommitted_changes_when_creating_a_pull_request_then_the_dialog_says_why_there_is_none() {
    // Given
    let mut desk = desk_with(with_changes(), published(), |request| tells(request, &digest(), &PullAnswer::None));
    desk.opened("se_1");
    knows(&mut desk);

    // When
    desk.click(MouseButton::Left, CREATE.0, CREATE.1);
    desk.asked("a draft", |request| is_look(request, &Look::PullDraft, "ws_2"));
    desk.settle();
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert!(!desk.daemon.asked(|request| matches!(request, Request::CreatePullRequest { .. } | Request::Edit { .. })));
}

/// Everything a new worktree with an agent needs.
fn makes(request: &Request) -> Answer {
    let mut made = busy()["workspaces"][1].clone();
    made["id"] = json!("ws_9");
    let made: Workspace = serde_json::from_value(made).unwrap();
    let new: Session = serde_json::from_value(session("se_9", "ws_9", "/code/new", "claude")).unwrap();
    let branch = |name: &str| Branch { name: name.to_owned(), time: 1_780_000_000 };
    match request {
        Request::InstalledAgents => Some(Ok(Reply::Installed(vec![AgentKind::Claude, AgentKind::Codex]))),
        Request::Look { look: Look::Branches, .. } => {
            let all = ["refs/heads/fix-login", "refs/remotes/origin/main", "refs/remotes/origin/release"];
            Some(Ok(Reply::Branches(all.map(branch).to_vec())))
        }
        Request::CreateWorktree { .. } => Some(Ok(Reply::Workspace(made))),
        Request::StartAgent(_) | Request::CreateSession(_) => Some(Ok(Reply::Session(new))),
        _ => None,
    }
}

fn opens_form(starts_with: Option<StartsWith>) -> Desk {
    let mut desk = desk_with(Ui { starts_with, ..selected("ws_2") }, busy(), makes);
    desk.opened("se_1");
    desk.press("cmd-n", "ctrl-shift-n");
    desk.asked("the branches", |request| matches!(request, Request::Look { look: Look::Branches, .. }));
    desk.settle();
    desk
}

#[test]
fn given_name_branch_agent_and_prompt_when_creating_a_worktree_then_the_agent_starts_there_with_all_of_it() {
    // Given
    let mut desk = opens_form(Some(StartsWith::Agent(AgentKind::Codex)));

    // When
    desk.write("tidy");
    desk.press("tab", "tab");
    desk.write("orel");
    desk.press("down", "down");
    shot(&mut desk.cx, desk.window.into(), "new-worktree-branches");
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.write("one");
    desk.press("shift-enter", "shift-enter");
    desk.write("two");
    shot(&mut desk.cx, desk.window.into(), "new-worktree-prompt");
    desk.press("enter", "enter");

    // Then
    desk.asked("the worktree", |request| is_new(request, "tidy", "refs/remotes/origin/release"));
    desk.asked("the agent", |request| is_agent(request, AgentKind::Codex, "ws_9", Some("one\ntwo")));
}

fn refuses_agents(request: &Request) -> Answer {
    let refused = || Err(Failure::new(FailureKind::Unavailable, "codex is not installed"));
    if matches!(request, Request::StartAgent(_)) { Some(refused()) } else { makes(request) }
}

fn agents_asked_for(desk: &Desk) -> usize {
    desk.daemon.count(|request| is_agent(request, AgentKind::Codex, "ws_9", Some("one")))
}

/// A new worktree is there, and its agent, which was to do "one", did not start.
fn agent_that_did_not_start() -> Desk {
    let mut desk = opens_form(None);
    desk.answers(refuses_agents);
    desk.write("tidy");
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("down", "down");
    desk.press("down", "down");
    desk.press("tab", "tab");
    desk.write("one");
    desk.press("enter", "enter");
    desk.asked("the agent", |request| is_agent(request, AgentKind::Codex, "ws_9", Some("one")));
    desk
}

#[test]
fn given_agent_that_does_not_start_in_a_new_worktree_when_trying_again_then_it_gets_the_same_prompt() {
    // Given
    let mut desk = agent_that_did_not_start();
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "agent-did-not-start");

    // When
    desk.answers(makes);
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(agents_asked_for(&desk), 2);
}

#[test]
fn given_usual_terminal_when_choosing_an_agent_with_the_keyboard_then_that_one_starts() {
    // Given
    let mut desk = opens_form(None);

    // When
    desk.write("tidy");
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("down", "down");
    desk.press("enter", "enter");

    // Then
    desk.asked("the agent", |request| is_agent(request, AgentKind::Claude, "ws_9", None));
}

#[test]
fn given_text_that_is_no_branch_when_creating_a_worktree_then_it_is_taken_as_it_is() {
    // Given
    let mut desk = opens_form(None);

    // When
    desk.write("tidy");
    desk.press("tab", "tab");
    desk.write("v1.2");
    desk.press("enter", "enter");

    // Then
    desk.asked("the worktree", |request| is_new(request, "tidy", "v1.2"));
}
