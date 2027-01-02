//! What becomes of the work in worktrees, as the window shows it, and the dialogs that begin and end it.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gpui::{App, MouseButton};
use kw_app::api::{Edit, Failure, FailureKind, Look, NewAgent, Reply, Request};
use kw_core::agent::AgentKind;
use kw_core::id::WorkspaceId;
use kw_core::project::Workspace;
use kw_core::pull_request::{Agreed, Checks, PullAnswer, PullDraft, PullPlan, PullRequest, PullState};
use kw_core::session::Session;
use kw_core::source_control::{Branch, Digest, Distance, Exchange, LineCount, WorkingTree};
use kw_core::ui::{Side, StartsWith, Ui};
use kw_gui::shell::Shell;
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk, desk_of, desk_with, selected, session};
use support::{shot, wait_for};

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

fn possible(needs_push: bool) -> PullPlan {
    PullPlan::Possible { into: "acme/shop".into(), from: "fix-login".into(), needs_push, head: Some("c1".into()) }
}

/// Does it name the branch and the commit of `possible`?
fn is_as_seen(request: &Request) -> bool {
    let seen = Agreed { from: "fix-login".into(), head: Some("c1".into()) };
    matches!(request, Request::CreatePullRequest { agreed: Some(agreed), .. } if *agreed == seen)
}

fn draft(plan: PullPlan) -> Reply {
    let (title, body, base) = ("Fix the login".into(), "It went home.".into(), "main".into());
    Reply::PullDraft(PullDraft { title, body, base, plan })
}

/// Everything as usual but this answer to the question for a draft.
fn drafts(answer: Result<Reply, Failure>) -> impl Fn(&Request) -> Answer {
    move |request| match request {
        Request::Look { look: Look::PullDraft, .. } => Some(answer.clone()),
        request => tells(request, &digest(), &PullAnswer::None),
    }
}

/// Everything as usual, but such requests are answered only after something was sent.
fn held(
    answer: impl Fn(&Request) -> Answer + Send + Sync + 'static,
    is_held: impl Fn(&Request) -> bool + Send + Sync + 'static,
) -> (mpsc::Sender<()>, impl Fn(&Request) -> Answer + Send + Sync + 'static) {
    let (sender, receiver) = mpsc::channel();
    let receiver = Arc::new(Mutex::new(receiver));
    let holds = move |request: &Request| {
        if is_held(request) {
            // The test is over when nobody can send any more.
            let _ = receiver.lock().unwrap().recv();
        }
        answer(request)
    };
    (sender, holds)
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
        Look::PullDraft => Some(Ok(draft(possible(false)))),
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

fn is_called(request: &Request, own: &str) -> bool {
    matches!(request, Request::CreateWorktree { name, .. } if name == own)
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
    let shell = desk.shell();
    let is_known = |shell: &Shell, cx: &App| shell.knows_changes(cx) && shell.knows_outcome(cx);
    // One after the other, with pauses in between. They are longer when the answers took longer, which is measured with a
    // real clock, so nobody can say before how far this one has to go.
    wait_for(&mut desk.cx, "all numbers", |cx| {
        cx.advance_clock(Duration::from_millis(200));
        shell.read_with(cx, is_known)
    });
    desk.settle();
}

fn is_look(request: &Request, wanted: &Look, place: &str) -> bool {
    matches!(request, Request::Look { workspace, look } if look == wanted && workspace.as_str() == place)
}

/// How high the ground of the selected worktree row is, in pixels.
fn selected_height(picture: &image::RgbaImage) -> u32 {
    let background = *picture.get_pixel(520, 230);
    let mut top = 230;
    let mut bottom = 230;
    while top > 0 && *picture.get_pixel(520, top - 1) == background {
        top -= 1;
    }
    while bottom + 1 < picture.height() && *picture.get_pixel(520, bottom + 1) == background {
        bottom += 1;
    }
    bottom - top + 1
}

#[test]
fn given_worktrees_when_looking_then_each_is_asked_for_and_the_selected_one_tells_its_numbers() {
    // Given
    let before = {
        let mut desk = desk(with_changes(), published());
        desk.opened("se_1");
        shot(&mut desk.cx, desk.window.into(), "outcomes-none")
    };
    let mut desk = desk_with(with_changes(), published(), |request| tells(request, &digest(), &PullAnswer::None));

    // When
    desk.opened("se_1");
    knows(&mut desk);
    let after = shot(&mut desk.cx, desk.window.into(), "outcomes");

    // Then
    let row = |picture: &image::RgbaImage| image::imageops::crop_imm(picture, 60, 276, 460, 24).to_image();
    let ink = |picture: &image::RgbaImage| {
        let row = row(picture);
        row.pixels().map(|pixel| pixel.0).collect::<std::collections::HashSet<_>>().len()
    };
    assert!(row(&before) != row(&after), "the row did not grow for the line below the worktree");
    assert!(selected_height(&after) >= selected_height(&before) + 24, "the selected row did not grow");
    assert!(ink(&after) > 4, "there is no line below the worktree");
    asked_for(["ws_1", "ws_2", "ws_3"], |id| desk.daemon.asked(|request| is_look(request, &Look::Digest, id)));
}

/// Clicks along the second line of a worktree row until the link in it opens, for whichever font the system has.
fn click_link_along(desk: &mut Desk, opened: &Mutex<Vec<String>>, y: f32) {
    for x in (40..270).step_by(4) {
        desk.click(MouseButton::Left, x as f32, y);
        if !opened.lock().unwrap().is_empty() {
            return;
        }
    }
}

#[test]
fn given_worktree_with_numbers_and_a_pull_request_when_looking_then_both_are_there() {
    // Given
    let before = {
        let mut desk = desk(with_changes(), published());
        desk.opened("se_1");
        shot(&mut desk.cx, desk.window.into(), "outcomes-both-none")
    };
    let mut desk =
        desk_with(with_changes(), published(), |request| tells(request, &digest(), &PullAnswer::Found(pull())));

    // When
    desk.opened("se_1");
    knows(&mut desk);
    let after = shot(&mut desk.cx, desk.window.into(), "outcomes-both");

    // Then
    let ink = image::imageops::crop_imm(&after, 60, 276, 460, 24)
        .to_image()
        .pixels()
        .map(|pixel| pixel.0)
        .collect::<std::collections::HashSet<_>>()
        .len();
    assert!(selected_height(&after) >= selected_height(&before) + 24, "the row did not grow for both");
    assert!(ink > 4, "there are no numbers or link below the worktree");
    let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = opened.clone();
    desk.cx.update(|cx| {
        cx.set_global(kw_gui::outcomes::Opener(Arc::new(move |url: &str| seen.lock().unwrap().push(url.to_owned()))))
    });
    click_link_along(&mut desk, &opened, 141.0);
    assert_eq!(*opened.lock().unwrap(), ["https://github.com/acme/shop/pull/7"]);
}

#[test]
fn given_worktree_with_a_pull_request_when_looking_then_its_link_grows_the_row() {
    // Given
    let before = {
        let mut desk = desk(with_changes(), published());
        desk.opened("se_1");
        shot(&mut desk.cx, desk.window.into(), "outcomes-pull-none")
    };
    let mut desk = desk_with(with_changes(), published(), |request| {
        tells(request, &Digest::default(), &PullAnswer::Found(pull()))
    });

    // When
    desk.opened("se_1");
    knows(&mut desk);
    let after = shot(&mut desk.cx, desk.window.into(), "outcomes-pull");

    // Then
    let ink = image::imageops::crop_imm(&after, 60, 276, 460, 24)
        .to_image()
        .pixels()
        .map(|pixel| pixel.0)
        .collect::<std::collections::HashSet<_>>()
        .len();
    assert!(selected_height(&after) >= selected_height(&before) + 24, "the row did not grow for the link");
    assert!(ink > 4, "there is no link below the worktree");
    let opened = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = opened.clone();
    desk.cx.update(|cx| {
        cx.set_global(kw_gui::outcomes::Opener(Arc::new(move |url: &str| seen.lock().unwrap().push(url.to_owned()))))
    });
    desk.does(kw_gui::shell::SelectWorkspace(0));
    desk.settle();
    desk.click(MouseButton::Left, 30.0, 141.0);
    desk.settle();
    assert_eq!(desk.selected(), "ws_1", "the row took the click instead of the link");
    assert_eq!(*opened.lock().unwrap(), ["https://github.com/acme/shop/pull/7"]);
    desk.click(MouseButton::Left, 200.0, 112.0);
    desk.settle();
    assert_eq!(desk.selected(), "ws_2", "the row did not take the click");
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

/// The daemon pushes, once it knows that nothing else is in the way.
#[rstest]
#[case::has_to_be_pushed(true)]
#[case::is_pushed(false)]
fn given_branch_when_creating_a_pull_request_then_the_daemon_may_push_only_what_has_to_be(#[case] needs_push: bool) {
    // Given
    let mut desk = desk_with(with_changes(), published(), drafts(Ok(draft(possible(needs_push)))));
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
    let may_push = |request: &Request| matches!(request, Request::CreatePullRequest { push: true, .. });
    assert_eq!(desk.daemon.asked(may_push), needs_push);
    assert!(desk.daemon.asked(is_as_seen), "it must do what the user saw");
    assert!(!desk.daemon.asked(is_push), "nobody but the daemon knows whether it may be pushed");
}

#[rstest]
#[case::something_in_the_way("blocked", Ok(draft(PullPlan::Blocked { why: "commit the changes first".into() })))]
#[case::into_itself("itself", Ok(draft(PullPlan::Possible { into: "acme/shop".into(), from: "main".into(), needs_push: true, head: None })))]
#[case::no_answer("failed", Err(Failure::new(FailureKind::Unavailable, "git did not answer")))]
fn given_pull_request_that_cannot_be_when_accepting_then_the_dialog_says_why_and_nothing_is_done(
    #[case] name: &str,
    #[case] answer: Result<Reply, Failure>,
) {
    // Given
    let mut desk = desk_with(with_changes(), published(), drafts(answer));
    desk.opened("se_1");
    knows(&mut desk);

    // When
    desk.click(MouseButton::Left, CREATE.0, CREATE.1);
    desk.asked("a draft", |request| is_look(request, &Look::PullDraft, "ws_2"));
    desk.settle();
    desk.write("!");
    shot(&mut desk.cx, desk.window.into(), &format!("pull-request-{name}"));
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert!(!desk.daemon.asked(|request| matches!(request, Request::CreatePullRequest { .. } | Request::Edit { .. })));
}

/// The main branch, with commits that were not pushed.
fn on_base(request: &Request) -> Answer {
    match request {
        Request::Look { look: Look::Changes, .. } => {
            let (branch, upstream) = (Some("main".into()), Some("origin/main".into()));
            let tree = WorkingTree { branch, upstream, ahead: 2, ..WorkingTree::default() };
            Some(Ok(Reply::WorkingTree(Box::new(tree))))
        }
        request => tells(request, &digest(), &PullAnswer::None),
    }
}

/// A folder that git cannot read.
fn first_fails(request: &Request) -> Answer {
    if is_look(request, &Look::Digest, "ws_1") {
        return Some(Err(Failure::new(FailureKind::Unavailable, "git did not answer")));
    }
    tells(request, &digest(), &PullAnswer::None)
}

#[test]
fn given_branch_that_follows_its_own_base_when_looking_then_no_pull_request_is_offered() {
    // Given
    let mut desk = desk_with(with_changes(), published(), on_base);
    desk.opened("se_1");
    knows(&mut desk);

    // When
    desk.click(MouseButton::Left, CREATE.0, CREATE.1);
    desk.settle();

    // Then
    assert!(!desk.daemon.asked(|request| is_look(request, &Look::PullDraft, "ws_2")));
}

/// Nobody can tell what it was made from.
fn without_a_base(request: &Request) -> Answer {
    tells(request, &Digest { distance: None, ..digest() }, &PullAnswer::None)
}

#[test]
fn given_branch_whose_base_is_not_known_when_creating_a_pull_request_then_the_dialog_can_be_opened_to_name_it() {
    // Given
    let mut desk = desk_with(with_changes(), published(), without_a_base);
    desk.opened("se_1");
    knows(&mut desk);
    shot(&mut desk.cx, desk.window.into(), "pull-request-no-base");

    // When
    desk.click(MouseButton::Left, CREATE.0, CREATE.1);

    // Then
    desk.asked("a draft", |request| is_look(request, &Look::PullDraft, "ws_2"));
}

#[test]
fn given_text_of_a_pull_request_when_closing_and_opening_the_dialog_then_it_is_still_there() {
    // Given
    let mut desk = desk_with(with_changes(), published(), drafts(Ok(draft(possible(true)))));
    desk.opened("se_1");
    knows(&mut desk);
    desk.click(MouseButton::Left, CREATE.0, CREATE.1);
    desk.asked("a draft", |request| is_look(request, &Look::PullDraft, "ws_2"));
    desk.settle();
    desk.write("!");

    // When
    desk.press("escape", "escape");
    desk.click(MouseButton::Left, CREATE.0, CREATE.1);
    desk.settle();
    desk.press("enter", "enter");

    // Then
    desk.asked("the pull request", |request| is_pull(request, ["Fix the login!", "It went home.", "main"]));
}

#[test]
fn given_worktree_that_cannot_be_read_when_time_goes_by_then_the_others_are_read_and_it_is_asked_rarely() {
    // Given
    let mut desk = desk_with(with_changes(), published(), first_fails);
    desk.opened("se_1");
    let looks = |desk: &Desk, id: &str| desk.daemon.count(|request| is_look(request, &Look::Digest, id));

    // When
    pass_seconds(&mut desk, 30);

    // Then
    assert_eq!(looks(&desk, "ws_1"), 1);
    assert!(looks(&desk, "ws_2") > 1 && looks(&desk, "ws_3") > 1, "nobody looks at the others");
}

fn pass_seconds(desk: &mut Desk, seconds: u64) {
    for _ in 0..seconds {
        desk.pass(1_000);
    }
}

#[test]
fn given_question_under_way_when_selecting_another_worktree_then_it_is_not_asked_a_second_time() {
    // Given
    let (sender, answers) = held(
        |request| tells(request, &digest(), &PullAnswer::None),
        |request| matches!(request, Request::Look { look: Look::PullRequest, .. }),
    );
    let mut desk = desk_with(with_changes(), published(), answers);
    let count =
        |desk: &Desk| desk.daemon.count(|request| matches!(request, Request::Look { look: Look::PullRequest, .. }));
    desk.opened("se_1");
    desk.asked("GitHub", |request| matches!(request, Request::Look { look: Look::PullRequest, .. }));

    // When
    select(&mut desk, "ws_3");
    desk.pass(3_000);
    let meanwhile = count(&desk);
    sender.send(()).unwrap();
    desk.settle();
    desk.pass(3_000);

    // Then
    assert_eq!((meanwhile, count(&desk)), (1, 2));
    desk.asked("the new one", |request| is_look(request, &Look::PullRequest, "ws_3"));
}

fn select(desk: &mut Desk, id: &str) {
    let id = WorkspaceId::new(id);
    desk.store.update(&mut desk.cx, |store, cx| store.select(&id, cx));
    desk.cx.run_until_parked();
}

/// Everything a new worktree with an agent needs.
fn makes(request: &Request) -> Answer {
    let mut made = busy()["workspaces"][1].clone();
    made["id"] = json!("ws_9");
    let made: Workspace = serde_json::from_value(made).unwrap();
    let new: Session = serde_json::from_value(session("se_9", "ws_9", "/code/new", "claude")).unwrap();
    let branch = |name: &str| Branch { name: name.to_owned(), time: 1_780_000_000 };
    match request {
        Request::InstalledAgents | Request::InstalledAgentsIn { .. } => {
            Some(Ok(Reply::Installed(vec![AgentKind::Claude, AgentKind::Codex])))
        }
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
    let mut desk = desk_with(selected("ws_2"), busy(), makes);
    desk.chooses(|settings| settings.starts_with = starts_with);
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

/// The list of branches is as long as it gets.
#[test]
fn given_window_that_is_not_high_when_a_dialog_has_much_to_show_then_it_scrolls_to_its_buttons() {
    // Given
    let mut desk = desk_of((900.0, 460.0), selected("ws_2"), busy(), has_many_branches);
    desk.chooses(|settings| settings.starts_with = Some(StartsWith::Agent(AgentKind::Codex)));
    desk.opened("se_1");
    desk.press("cmd-n", "ctrl-shift-n");
    desk.settle();
    desk.write("tidy");
    desk.press("tab", "tab");
    desk.write("part");
    shot(&mut desk.cx, desk.window.into(), "new-worktree-low");

    // When
    desk.scroll(450.0, 300.0, -2_000.0);
    shot(&mut desk.cx, desk.window.into(), "new-worktree-low-scrolled");
    desk.click(MouseButton::Left, 670.0, 400.0);

    // Then
    desk.asked("the worktree", |request| is_called(request, "tidy"));
}

fn has_many_branches(request: &Request) -> Answer {
    let branch = |number: u32| Branch { name: format!("refs/heads/part-{number}"), time: 1_780_000_000 };
    match request {
        Request::Look { look: Look::Branches, .. } => Some(Ok(Reply::Branches((0..20).map(branch).collect()))),
        request => makes(request),
    }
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

#[rstest]
#[case::with_a_key(|desk: &mut Desk| desk.press("escape", "escape"))]
#[case::with_a_click_beside_it(|desk: &mut Desk| desk.click(MouseButton::Left, 100.0, 650.0))]
fn given_text_in_the_dialog_when_closing_and_opening_it_then_it_is_still_there(#[case] closes: fn(&mut Desk)) {
    // Given
    let mut desk = opens_form(Some(StartsWith::Agent(AgentKind::Codex)));
    desk.write("tidy");
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.write("one");

    // When
    closes(&mut desk);
    desk.press("cmd-n", "ctrl-shift-n");
    desk.settle();
    desk.press("enter", "enter");

    // Then
    desk.asked("the worktree", |request| is_called(request, "tidy"));
    desk.asked("the agent", |request| is_agent(request, AgentKind::Codex, "ws_9", Some("one")));
}

#[test]
fn given_worktree_that_is_being_made_when_closing_the_dialog_then_its_agent_starts_and_the_window_stays() {
    // Given
    let mut desk = opens_form(Some(StartsWith::Agent(AgentKind::Codex)));
    let (sender, answers) = held(makes, |request| matches!(request, Request::CreateWorktree { .. }));
    desk.answers(answers);
    desk.write("tidy");
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.press("tab", "tab");
    desk.write("one");
    desk.press("enter", "enter");
    desk.asked("the worktree", |request| matches!(request, Request::CreateWorktree { .. }));

    // When
    desk.press("escape", "escape");
    sender.send(()).unwrap();

    // Then
    desk.asked("the agent", |request| is_agent(request, AgentKind::Codex, "ws_9", Some("one")));
    desk.settle();
    assert_eq!(desk.selected(), "ws_2");
}

#[test]
fn given_worktree_that_was_made_after_closing_the_dialog_when_opening_it_again_then_it_is_empty() {
    // Given
    let mut desk = opens_form(None);
    let (sender, answers) = held(makes, |request| matches!(request, Request::CreateWorktree { .. }));
    desk.answers(answers);
    desk.write("tidy");
    desk.press("enter", "enter");
    desk.asked("the worktree", |request| is_called(request, "tidy"));
    desk.press("escape", "escape");
    sender.send(()).unwrap();
    desk.settle();

    // When
    desk.answers(makes);
    desk.press("cmd-n", "ctrl-shift-n");
    desk.settle();
    desk.write("next");
    desk.press("enter", "enter");

    // Then
    desk.asked("the next worktree", |request| is_called(request, "next"));
}

fn refuses_worktrees(request: &Request) -> Answer {
    let refused = || Err(Failure::new(FailureKind::Conflict, "there is one already"));
    if matches!(request, Request::CreateWorktree { .. }) { Some(refused()) } else { makes(request) }
}

#[test]
fn given_worktree_that_cannot_be_made_when_the_dialog_was_closed_then_its_text_is_there_the_next_time() {
    // Given
    let mut desk = opens_form(Some(StartsWith::Agent(AgentKind::Codex)));
    let (sender, answers) = held(refuses_worktrees, |request| matches!(request, Request::CreateWorktree { .. }));
    desk.answers(answers);
    desk.write("tidy");
    desk.press("enter", "enter");
    desk.asked("the worktree", |request| is_called(request, "tidy"));
    desk.press("escape", "escape");
    sender.send(()).unwrap();
    desk.settle();

    // When
    desk.answers(makes);
    desk.press("cmd-n", "ctrl-shift-n");
    desk.settle();
    desk.write("2");
    desk.press("enter", "enter");

    // Then
    desk.asked("the other worktree", |request| is_called(request, "tidy2"));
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
