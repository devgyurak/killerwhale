//! New versions, a daemon that is still an old one, and a system that shows no notifications.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use gpui::{App, Keystroke, MouseButton, Window};
use kw_app::api::{Failure, FailureKind, Reply, Request};
use kw_core::release::{Source, Versions};
use kw_core::settings::Notices;
use kw_core::ui::Ui;
use kw_core::words::Language;
use kw_gui::notices::{Permission, Permissions};
use kw_gui::shell::{ShowSettings, ToggleNewVersions};
use kw_gui::store::{Connection, now};
use kw_gui::versions::{Answer, Check, Releases, VERSION, check_text, read_limit, source, write_limit};
use rstest::rstest;
use serde_json::json;

use support::desk::{Desk, busy, desk_with_globals, opening, selected};
use support::{shot, wait_for};

const NEWER: &[u8] = br#"[{"tag_name": "v99.1.0"}, {"tag_name": "v99.2.0-rc.1", "prerelease": true}]"#;

/// The window, with this for an answer of GitHub, and how often it was asked.
fn desk_saying(ui: Ui, answer: Answer) -> (Desk, Arc<AtomicUsize>) {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let releases = Releases(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        answer.clone()
    }));
    let mut value = busy();
    value["settings"] = json!({"is_readable": true});
    let desk = desk_with_globals(ui, value, move |cx| cx.set_global(releases));
    (desk, asked)
}

fn desk(ui: Ui, answer: Option<&'static [u8]>) -> (Desk, Arc<AtomicUsize>) {
    desk_saying(ui, answer.map_or(Answer::Failed, |bytes| Answer::List(bytes.to_vec())))
}

fn versions(desk: &Desk) -> Versions {
    desk.store.read_with(&desk.cx, |store, _| store.ui.versions.clone())
}

/// The button is behind a text, which has another width in the font of each system. Right of it there is nothing.
fn dismiss(desk: &mut Desk) {
    for x in (300..640).rev().step_by(4) {
        desk.click(MouseButton::Left, x as f32, 708.0);
        if versions(desk).dismissed.is_some() {
            return;
        }
    }
}

fn known(asked_at: u64) -> Ui {
    let versions = Versions { asked_at, newest: Some("99.0.0".into()), dismissed: None, ..Versions::default() };
    Ui { versions, ..selected("ws_2") }
}

#[test]
fn given_newer_version_when_the_window_starts_then_it_is_told_until_it_is_dismissed() {
    // Given
    let (mut desk, asked) = desk(selected("ws_2"), Some(NEWER));
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the version", |cx| store.read_with(cx, |store, _| store.ui.versions.newest.is_some()));
    shot(&mut desk.cx, desk.window.into(), "new-version");
    let before = versions(&desk);

    // When
    dismiss(&mut desk);

    // Then
    let after = versions(&desk);
    assert_eq!((before.newest.as_deref(), before.dismissed), (Some("99.1.0"), None));
    assert_eq!((after.dismissed.as_deref(), after.news(VERSION)), (Some("99.1.0"), None));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

/// Each has its own way to the next version.
#[rstest]
#[case::disk_image("Applications/Seiren.app/Contents/MacOS/seiren", &[], None)]
#[case::brew("Applications/Seiren.app/Contents/MacOS/seiren", &["opt/homebrew/Caskroom/seiren"], Some(Source::Homebrew))]
#[case::brew_on_intel("Applications/Seiren.app/Contents/MacOS/seiren", &["usr/local/Caskroom/seiren"], Some(Source::Homebrew))]
#[case::built_beside_that_of_brew("work/target/release/seiren", &["opt/homebrew/Caskroom/seiren"], None)]
#[case::apt("usr/bin/seiren", &["etc/apt/sources.list.d/seiren.sources"], Some(Source::Apt))]
#[case::apt_since_the_old_name("usr/bin/seiren", &["etc/apt/sources.list.d/killerwhale.sources"], Some(Source::Apt))]
#[case::dnf_since_the_old_name("usr/bin/seiren", &["etc/yum.repos.d/killerwhale.repo"], Some(Source::Dnf))]
#[case::zypper_since_the_old_name("usr/bin/seiren", &["etc/zypp/repos.d/killerwhale.repo"], Some(Source::Zypper))]
#[case::package_without_a_repository("usr/bin/seiren", &["var/lib/dpkg/info/seiren.list"], None)]
#[case::unpacked_beside_that_of_apt("home/me/.local/bin/seiren", &["etc/apt/sources.list.d/seiren.sources"], None)]
#[case::dnf_with_pacman_beside_it("usr/bin/seiren", &["etc/yum.repos.d/seiren.repo", "var/lib/pacman/local"], Some(Source::Dnf))]
#[case::zypper("usr/bin/seiren", &["etc/zypp/repos.d/seiren.repo"], Some(Source::Zypper))]
#[case::arch("usr/bin/seiren", &["var/lib/pacman/local/seiren-bin-0.1.1-1"], Some(Source::Aur))]
fn given_place_of_the_program_when_asking_what_updates_it_then_only_its_own_package_manager_is_named(
    #[case] program: &str,
    #[case] there: &[&str],
    #[case] expected: Option<Source>,
) {
    // Given
    let root = tempfile::tempdir().unwrap();
    there.iter().for_each(|path| std::fs::create_dir_all(root.path().join(path)).unwrap());

    // When
    let found = source(&root.path().join(program), root.path());

    // Then
    assert_eq!(found, expected);
}

#[rstest]
#[case::asked_an_hour_ago(3_600_000, 0)]
#[case::asked_three_hours_ago(10_800_000, 0)]
#[case::asked_five_hours_ago(18_000_000, 1)]
#[case::asked_two_days_ago(172_800_000, 1)]
fn given_answer_from_before_when_the_window_starts_then_github_is_asked_again_after_a_few_hours(
    #[case] ago: u64,
    #[case] expected: usize,
) {
    // Given
    let ui = known(now() - ago);

    // When
    let (mut desk, asked) = desk(ui, Some(NEWER));
    desk.settle();
    desk.pass(1000);
    desk.settle();

    // Then
    assert_eq!(asked.load(Ordering::SeqCst), expected);
    assert!(versions(&desk).news(VERSION).is_some());
}

#[test]
fn given_no_network_when_time_passes_then_it_is_tried_less_and_less_often_and_nothing_is_shown() {
    // Given
    let (mut desk, asked) = desk(selected("ws_2"), None);
    let hours = |desk: &mut Desk, count: u64| {
        desk.cx.advance_clock(Duration::from_secs(count * 3600 + 1));
        desk.settle();
    };
    desk.settle();

    // When
    hours(&mut desk, 1);
    let after_one = asked.load(Ordering::SeqCst);
    hours(&mut desk, 1);
    let after_two = asked.load(Ordering::SeqCst);
    hours(&mut desk, 1);
    let after_three = asked.load(Ordering::SeqCst);

    // Then
    assert_eq!((after_one, after_two, after_three), (2, 2, 3));
    let versions = versions(&desk);
    assert_eq!((versions.asked_at, versions.newest, versions.dismissed), (0, None, None));
    assert!(versions.tried_at > 0);
}

#[test]
fn given_a_failed_try_when_the_window_starts_again_soon_then_github_is_not_asked_again() {
    // Given
    let (mut first, asked) = desk(selected("ws_2"), None);
    first.settle();
    first.pass(1000);
    first.settle();
    let stored = versions(&first);

    // When
    let ui = Ui { versions: stored, ..selected("ws_2") };
    let (mut again, asked_again) = desk(ui, Some(NEWER));
    again.settle();
    again.pass(1000);
    again.settle();

    // Then
    assert_eq!((asked.load(Ordering::SeqCst), asked_again.load(Ordering::SeqCst)), (1, 0));
}

#[test]
fn given_user_who_does_not_want_to_hear_about_versions_when_a_day_passes_then_nobody_is_asked() {
    // Given
    let (mut desk, asked) = desk(known(now()), Some(NEWER));
    desk.settle();

    // When
    desk.does(ToggleNewVersions);
    desk.settle();
    desk.store.update(&mut desk.cx, |store, _| store.ui.versions.asked_at = 0);
    desk.cx.advance_clock(Duration::from_secs(3601));
    desk.settle();

    // Then
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

/// What makes it unknown whether the user wants to hear about new versions.
#[rstest]
#[case::old_daemon(|desk: &mut Desk| *desk.daemon.version.lock().unwrap() = Some("0.0.9".into()))]
#[case::unreadable_file(|desk: &mut Desk| desk.store.update(&mut desk.cx, |store, _| store.state.settings.is_readable = false))]
#[case::mistake_in_the_file(|desk: &mut Desk| {
    desk.store.update(&mut desk.cx, |store, _| store.state.settings.problems.push("window.new_versions".into()));
})]
fn given_choice_that_is_not_known_when_a_day_passes_then_nobody_is_asked(#[case] hide: fn(&mut Desk)) {
    // Given
    let (mut desk, asked) = desk(known(now()), Some(NEWER));
    desk.settle();

    // When
    hide(&mut desk);
    desk.store.update(&mut desk.cx, |store, _| store.ui.versions.asked_at = 0);
    desk.cx.advance_clock(Duration::from_secs(3601));
    desk.settle();

    // Then
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

/// A window whose daemon says this about itself.
fn desk_of(version: Option<&str>) -> Desk {
    let version = version.map(str::to_owned);
    let mut desk = support::desk::desk_with(selected("ws_2"), busy(), |_| None);
    *desk.daemon.version.lock().unwrap() = version;
    desk.store.update(&mut desk.cx, |_, cx| cx.notify());
    desk.settle();
    desk
}

fn other(desk: &Desk) -> Option<String> {
    desk.store.read_with(&desk.cx, |store, _| store.other_daemon())
}

#[rstest]
#[case::same(Some(VERSION), None)]
#[case::older(Some("0.0.9"), Some("0.0.9"))]
#[case::cannot_tell(Some(""), Some(""))]
fn given_daemon_when_the_window_is_connected_then_it_says_so_when_they_differ(
    #[case] version: Option<&str>,
    #[case] expected: Option<&str>,
) {
    // Given
    let desk = desk_of(version);

    // When
    let other = other(&desk);

    // Then
    assert_eq!(other.as_deref(), expected);
}

const LATER: (f32, f32) = (1043.0, 52.0);
const RESTART: (f32, f32) = (1120.0, 52.0);

#[test]
fn given_older_daemon_when_restarting_it_then_what_ends_is_shown_first_and_enter_alone_ends_nothing() {
    // Given
    let mut desk = desk_of(Some("0.0.9"));
    shot(&mut desk.cx, desk.window.into(), "daemon-old");
    desk.click(MouseButton::Left, RESTART.0, RESTART.1);
    shot(&mut desk.cx, desk.window.into(), "daemon-restart");
    desk.press("enter", "enter");
    desk.settle();
    let before = desk.daemon.restarts.lock().unwrap().clone();

    // When
    desk.pass(600);
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!((before, desk.daemon.restarts.lock().unwrap().clone()), (vec![], vec![true]));
    assert!(!desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
}

#[test]
fn given_older_daemon_in_which_nothing_runs_when_restarting_it_then_it_may_still_refuse() {
    // Given
    let mut desk = desk_of(Some("0.0.9"));
    desk.store.update(&mut desk.cx, |store, _| store.state.sessions.clear());
    *desk.daemon.refusal.lock().unwrap() = Some(Failure::new(FailureKind::Conflict, "a terminal is in use"));
    desk.click(MouseButton::Left, RESTART.0, RESTART.1);

    // When
    desk.pass(600);
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.settle();
    shot(&mut desk.cx, desk.window.into(), "daemon-refused");

    // Then
    assert_eq!(*desk.daemon.restarts.lock().unwrap(), [false]);
    assert!(desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
}

fn restarts(desk: &Desk) -> Vec<bool> {
    desk.daemon.restarts.lock().unwrap().clone()
}

/// The question about an old daemon, with the button to restart it chosen.
fn has_chosen_to_restart(change: impl FnOnce(&mut Desk)) -> Desk {
    let mut desk = desk_of(Some("0.0.9"));
    change(&mut desk);
    desk.click(MouseButton::Left, RESTART.0, RESTART.1);
    desk.pass(600);
    desk.press("tab", "tab");
    desk
}

fn ends_nothing(desk: &mut Desk) {
    desk.store.update(&mut desk.cx, |store, cx| {
        store.state.sessions.clear();
        cx.notify();
    });
}

#[test]
fn given_restart_that_goes_on_when_pressing_enter_again_then_there_is_no_second_one() {
    // Given
    let mut desk = has_chosen_to_restart(|_| ());

    // When
    let enter = Keystroke::parse("enter").unwrap();
    let twice = |window: &mut Window, cx: &mut App| {
        window.dispatch_keystroke(enter.clone(), cx);
        window.dispatch_keystroke(enter, cx);
    };
    desk.cx.update_window(desk.window.into(), |_, window, cx| twice(window, cx)).unwrap();
    desk.settle();

    // Then
    assert_eq!(restarts(&desk), [true]);
}

#[test]
fn given_choice_to_restart_when_something_begins_before_the_enter_then_it_does_not_end_unread() {
    // Given
    let mut desk = has_chosen_to_restart(ends_nothing);
    let sessions = support::desk::state(busy()).sessions;

    // When
    desk.store.update(&mut desk.cx, |store, cx| {
        store.state.sessions = sessions;
        cx.notify();
    });
    desk.settle();
    desk.press("enter", "enter");
    desk.pass(600);
    desk.press("enter", "enter");
    let unread = restarts(&desk);
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!((unread, restarts(&desk)), (vec![], vec![true]));
}

#[test]
fn given_daemon_that_does_not_answer_any_more_when_restarting_it_then_everything_in_it_ends() {
    // Given
    let mut desk = has_chosen_to_restart(ends_nothing);
    desk.store.update(&mut desk.cx, |store, cx| {
        store.connection = Connection::Lost("it is gone".into());
        cx.notify();
    });
    desk.settle();

    // When
    desk.pass(600);
    desk.press("tab", "tab");
    desk.press("enter", "enter");
    desk.settle();

    // Then
    assert_eq!(restarts(&desk), [true]);
}

#[test]
fn given_daemon_that_is_newer_than_the_window_when_clicking_where_a_restart_is_offered_then_there_is_none() {
    // Given
    let mut desk = desk_of(Some("99.0.0"));
    shot(&mut desk.cx, desk.window.into(), "daemon-new");

    // When
    desk.click(MouseButton::Left, RESTART.0, RESTART.1);

    // Then
    assert_eq!(other(&desk).as_deref(), Some("99.0.0"));
    assert!(!desk.shell().read_with(&desk.cx, |shell, _| shell.is_asking()));
}

#[test]
fn given_older_daemon_when_the_user_wants_it_later_then_the_line_is_gone_and_the_daemon_goes_on() {
    // Given
    let mut desk = desk_of(Some("0.0.9"));
    let with_line = shot(&mut desk.cx, desk.window.into(), "daemon-before-later");

    // When
    desk.click(MouseButton::Left, LATER.0, LATER.1);

    // Then
    let without = shot(&mut desk.cx, desk.window.into(), "daemon-later");
    assert!(with_line != without);
    assert!(desk.daemon.restarts.lock().unwrap().is_empty());
}

/// The window on a system that says this. It can say something else later.
fn desk_that_may(permission: Permission) -> (Desk, Arc<Mutex<Permission>>) {
    let says = Arc::new(Mutex::new(permission));
    let look = says.clone();
    let permissions = Permissions(Arc::new(move || *look.lock().unwrap()));
    let mut desk = desk_with_globals(selected("ws_2"), busy(), move |cx| cx.set_global(permissions));
    desk.settle();
    if matches!(permission, Permission::Refused | Permission::NoService) {
        wait_until_told(&mut desk, true);
    }
    (desk, says)
}

/// The system is asked on a thread of its own, which `settle` knows nothing about.
fn wait_until_told(desk: &mut Desk, expected: bool) {
    let shell = desk.shell();
    wait_for(&mut desk.cx, "the answer of the system", |cx| {
        shell.read_with(cx, |shell, cx| shell.lacks_notices(cx)) == expected
    });
}

#[test]
fn given_system_without_notifications_when_the_user_wants_none_anyway_then_nothing_is_told() {
    // Given
    let (mut desk, _says) = desk_that_may(Permission::Refused);
    let before = is_told(&mut desk);

    // When
    desk.chooses(|settings| {
        settings.notifications =
            Notices { permission: false, question: false, done: false, failed: false, decision: false };
    });

    // Then
    assert!(before && !is_told(&mut desk));
}

fn is_told(desk: &mut Desk) -> bool {
    desk.shell().read_with(&desk.cx, |shell, cx| shell.lacks_notices(cx))
}

#[rstest]
#[case::refused(Permission::Refused, true)]
#[case::no_service(Permission::NoService, true)]
#[case::allowed(Permission::Allowed, false)]
#[case::not_asked(Permission::NotAsked, false)]
#[case::unknown(Permission::Unknown, false)]
fn given_answer_of_the_system_when_the_window_starts_then_only_a_silent_one_is_told(
    #[case] permission: Permission,
    #[case] expected: bool,
) {
    // Given
    let (mut desk, _) = desk_that_may(permission);
    shot(&mut desk.cx, desk.window.into(), &format!("silence-{permission:?}"));

    // When
    let is_told = is_told(&mut desk);

    // Then
    assert_eq!(is_told, expected);
}

#[test]
fn given_refused_notifications_when_the_user_allows_them_and_comes_back_then_the_line_is_gone() {
    // Given
    let (mut desk, says) = desk_that_may(Permission::Refused);
    let before = is_told(&mut desk);

    // When
    *says.lock().unwrap() = Permission::Allowed;
    desk.cx.update_window(desk.window.into(), |_, window, _| window.activate_window()).unwrap();
    wait_until_told(&mut desk, false);

    // Then
    assert_eq!((before, is_told(&mut desk)), (true, false));
}

fn looks_again(desk: &mut Desk, says: &Mutex<Permission>, permission: Permission) {
    *says.lock().unwrap() = permission;
    let shell = desk.shell();
    let look = |window: &mut Window, cx: &mut App| shell.update(cx, |shell, cx| shell.look_at_notices(window, cx));
    desk.cx.update_window(desk.window.into(), |_, window, cx| look(window, cx)).unwrap();
    desk.settle();
}

const LEAVE_IT: (f32, f32) = (966.0, 52.0);

#[test]
fn given_refused_notifications_when_the_user_leaves_it_so_then_it_is_told_again_only_after_a_change() {
    // Given
    let (mut desk, says) = desk_that_may(Permission::Refused);
    desk.click(MouseButton::Left, LEAVE_IT.0, LEAVE_IT.1);
    let after_the_click = is_told(&mut desk);

    // When
    looks_again(&mut desk, &says, Permission::Allowed);
    wait_for(&mut desk.cx, "the change", |cx| desk.store.read_with(cx, |store, _| !store.ui.knows_silence));
    looks_again(&mut desk, &says, Permission::Refused);
    wait_until_told(&mut desk, true);

    // Then
    assert_eq!((after_the_click, is_told(&mut desk)), (false, true));
}

fn shown(desk: &Desk) -> Option<Check> {
    desk.store.read_with(&desk.cx, |store, _| store.version_check_at(now()).cloned())
}

fn answered(desk: &mut Desk) {
    wait_for(&mut desk.cx, "the answer", |cx| {
        desk.store.read_with(cx, |store, _| store.version_check_at(now()).is_some_and(|check| *check != Check::Asking))
    });
}

/// The first look fails, so the stored look arrives a little later.
fn look_after_a_failure(ui: Ui) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    let first = AtomicBool::new(true);
    move |request| match request {
        Request::Ui if first.swap(false, Ordering::SeqCst) => {
            Some(Err(Failure::new(FailureKind::Unavailable, "too busy")))
        }
        Request::Ui => Some(Ok(Reply::Ui(Box::new(ui.clone())))),
        _ => None,
    }
}

fn always_the_same_look(ui: Ui) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| match request {
        Request::Ui => Some(Ok(Reply::Ui(Box::new(ui.clone())))),
        _ => None,
    }
}

/// The last saved versions of the window.
fn saved_versions(desk: &Desk) -> Option<Versions> {
    let requests = desk.daemon.requests.lock().unwrap();
    requests.iter().rev().find_map(|request| match request {
        Request::SaveUi { ui } => Some(ui.versions.clone()),
        _ => None,
    })
}

fn has_newer_saved(request: &Request) -> bool {
    matches!(request, Request::SaveUi { ui } if ui.versions.newest.as_deref() == Some("99.1.0"))
}

fn slow_look(
    ui: Ui,
    failed: Arc<AtomicUsize>,
) -> impl Fn(&Request) -> Option<Result<Reply, Failure>> + Send + Sync + 'static {
    move |request| match request {
        Request::Ui if failed.fetch_add(1, Ordering::SeqCst) < 15 => {
            Some(Err(Failure::new(FailureKind::Unavailable, "too busy")))
        }
        Request::Ui => Some(Ok(Reply::Ui(Box::new(ui.clone())))),
        _ => None,
    }
}

fn daemon_never_answers(request: &Request) -> Option<Result<Reply, Failure>> {
    match request {
        Request::Ui => Some(Err(Failure::new(FailureKind::Unavailable, "too busy"))),
        _ => None,
    }
}

#[test]
fn given_a_dismissed_version_and_the_switch_off_when_the_user_asks_now_then_it_is_shown() {
    // Given
    let mut ui = known(now());
    ui.versions.dismissed = Some("99.1.0".into());
    let (mut desk, asked) = desk(ui, Some(NEWER));
    desk.does(ToggleNewVersions);
    desk.settle();

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);

    // Then
    assert_eq!(shown(&desk), Some(Check::Found("99.1.0".into())));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[test]
fn given_no_newer_version_when_the_user_asks_now_then_it_says_this_is_the_newest() {
    // Given
    let older = br#"[{"tag_name": "v0.0.1"}]"#;
    let (mut desk, _) = desk_saying(known(now()), Answer::List(older.to_vec()));

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);

    // Then
    assert_eq!(shown(&desk), Some(Check::Newest));
}

#[test]
fn given_github_limit_when_the_user_asks_now_then_it_says_when_to_try_again() {
    // Given
    let until = now() + 30 * 60_000;
    let (mut desk, asked) = desk_saying(known(now()), Answer::Limited { until });

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);

    // Then
    assert_eq!(shown(&desk), Some(Check::Limited { until }));
    assert_eq!(
        check_text(&Check::Limited { until }, now()),
        "GitHub has reached its limit of requests. Try again in 30m."
    );
    assert_eq!((asked.load(Ordering::SeqCst), versions(&desk).limited_until), (1, until));
}

#[test]
fn given_no_answer_when_the_user_asks_now_then_it_says_github_did_not_answer() {
    // Given
    let (mut desk, asked) = desk_saying(known(now()), Answer::Failed);

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);

    // Then
    assert_eq!(shown(&desk), Some(Check::Unavailable));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[test]
fn given_a_failed_start_five_hours_after_the_last_answer_when_an_hour_passes_then_github_is_asked_again() {
    // Given
    let (mut desk, asked) = desk_saying(known(now() - 18_000_000), Answer::Failed);
    desk.settle();
    let first = asked.load(Ordering::SeqCst);

    // When
    desk.cx.advance_clock(Duration::from_secs(3601));
    desk.settle();

    // Then
    assert_eq!((first, asked.load(Ordering::SeqCst)), (1, 2));
}

#[test]
fn given_unreadable_settings_at_start_when_they_are_fixed_then_the_start_question_still_counts() {
    // Given
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let releases = Releases(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        Answer::List(NEWER.to_vec())
    }));
    let mut value = busy();
    value["settings"] = json!({"is_readable": false});
    let mut desk = desk_with_globals(known(now() - 18_000_000), value, move |cx| cx.set_global(releases));
    desk.settle();
    let before = asked.load(Ordering::SeqCst);

    // When
    desk.store.update(&mut desk.cx, |store, cx| {
        store.state.settings.is_readable = true;
        cx.notify();
    });
    desk.cx.advance_clock(Duration::from_secs(3601));
    desk.settle();

    // Then
    assert_eq!((before, asked.load(Ordering::SeqCst)), (0, 1));
}

#[test]
fn given_a_manual_answer_when_an_automatic_one_arrives_then_the_old_result_is_gone() {
    // Given
    let (mut desk, _) = desk_saying(known(now() - 18_000_000), Answer::List(NEWER.to_vec()));
    desk.settle();
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);
    desk.press("escape", "escape");
    let before = shown(&desk);

    // When
    let old = now() - 172_800_000;
    desk.store.update(&mut desk.cx, |store, cx| {
        store.ui.versions.asked_at = old;
        store.ui.versions.tried_at = old;
        cx.notify();
    });
    desk.cx.advance_clock(Duration::from_secs(3601));
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the automatic answer", |cx| {
        store.read_with(cx, |store, _| store.ui.versions.tried_at > old)
    });

    // Then
    assert_eq!(before, Some(Check::Found("99.1.0".into())));
    assert_eq!(shown(&desk), None);
}

#[test]
fn given_a_failed_check_by_hand_while_a_retry_waits_when_an_hour_passes_then_the_retry_still_happens() {
    // Given
    let (mut desk, asked) = desk_saying(known(now() - 18_000_000), Answer::Failed);
    desk.settle();
    let first = asked.load(Ordering::SeqCst);
    desk.store.update(&mut desk.cx, |store, _| store.ui.versions.tried_at = now() - 120_000);

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);
    desk.press("escape", "escape");
    let second = asked.load(Ordering::SeqCst);
    desk.cx.advance_clock(Duration::from_secs(3601));
    desk.settle();

    // Then
    assert_eq!((first, second, asked.load(Ordering::SeqCst)), (1, 2, 3));
}

#[test]
fn given_update_setting_chosen_when_pressing_enter_then_it_switches_and_its_own_row_checks_now() {
    // Given
    let (mut desk, asked) = desk_saying(known(now()), Answer::List(NEWER.to_vec()));
    desk.settle();
    desk.does(ShowSettings);
    desk.settle();
    desk.write("window.new_versions");
    let before = asked.load(Ordering::SeqCst);

    // When
    desk.press("enter", "enter");
    let off = desk.store.read_with(&desk.cx, |store, _| store.settings.window.new_versions);
    let after_switch = asked.load(Ordering::SeqCst);
    desk.press("down", "down");
    desk.press("enter", "enter");
    answered(&mut desk);
    let after_check = asked.load(Ordering::SeqCst);
    desk.press("up", "up");
    desk.press("right", "right");
    let on = desk.store.read_with(&desk.cx, |store, _| store.settings.window.new_versions);

    // Then
    assert_eq!((before, off, after_switch, after_check, on), (0, false, 0, 1, true));
}

#[test]
fn given_a_check_just_answered_when_the_user_asks_again_then_github_is_not_asked_again() {
    // Given
    let (mut desk, asked) = desk_saying(known(now()), Answer::List(NEWER.to_vec()));
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);
    desk.press("escape", "escape");

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);

    // Then
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(shown(&desk), Some(Check::Found("99.1.0".into())));
}

#[test]
fn given_a_check_asked_before_the_look_arrives_when_it_loads_then_it_is_queued_and_saved() {
    // Given
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let releases = Releases(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        Answer::List(NEWER.to_vec())
    }));
    let mut desk = opening(look_after_a_failure(known(now())), busy(), |_| {});
    desk.cx.update(|cx| cx.set_global(releases));

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    let before = asked.load(Ordering::SeqCst);
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the look", |cx| {
        cx.advance_clock(Duration::from_millis(100));
        store.read_with(cx, |store, _| store.is_ready())
    });
    answered(&mut desk);
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the saved versions", |cx| {
        cx.advance_clock(Duration::from_millis(100));
        daemon.asked(has_newer_saved)
    });

    // Then
    assert_eq!(before, 0);
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(shown(&desk), Some(Check::Found("99.1.0".into())));
    let saved = saved_versions(&desk);
    assert!(saved.is_some_and(|versions| versions.newest.as_deref() == Some("99.1.0") && versions.asked_at > 0));
}

#[test]
fn given_a_check_asked_before_the_look_arrives_when_the_daemon_does_not_answer_then_it_says_so() {
    // Given
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let releases = Releases(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        Answer::List(NEWER.to_vec())
    }));
    let mut desk = opening(daemon_never_answers, busy(), |_| {});
    desk.cx.update(|cx| cx.set_global(releases));

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the daemon's answer", |cx| {
        cx.advance_clock(Duration::from_secs(1));
        store.read_with(cx, |store, _| store.version_check_at(now()) == Some(&Check::Daemon))
    });

    // Then
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

#[test]
fn given_a_check_that_timed_out_when_the_look_arrives_later_then_github_is_not_asked() {
    // Given
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let releases = Releases(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        Answer::List(NEWER.to_vec())
    }));
    let mut desk = opening(slow_look(known(now()), Arc::new(AtomicUsize::new(0))), busy(), |_| {});
    desk.cx.update(|cx| cx.set_global(releases));
    let store = desk.store.clone();

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    wait_for(&mut desk.cx, "the timeout", |cx| {
        cx.advance_clock(Duration::from_secs(1));
        store.read_with(cx, |store, _| store.version_check_at(now()) == Some(&Check::Daemon))
    });
    wait_for(&mut desk.cx, "the late look", |cx| {
        cx.advance_clock(Duration::from_secs(1));
        store.read_with(cx, |store, _| store.is_ready())
    });

    // Then
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert_eq!(shown(&desk), None);
}

#[test]
fn given_an_answer_from_an_older_build_when_the_user_asks_now_then_github_is_asked_again() {
    // Given
    let mut ui = known(now());
    ui.versions.tried_at = now();
    ui.versions.checked_by = Some("0.0.1".into());
    ui.versions.last_was_answer = true;
    ui.versions.newest = Some(VERSION.into());
    let (mut desk, asked) = desk_saying(ui, Answer::List(NEWER.to_vec()));

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);

    // Then
    assert_eq!((asked.load(Ordering::SeqCst), shown(&desk)), (1, Some(Check::Found("99.1.0".into()))));
}

#[test]
fn given_the_check_command_when_pressing_enter_again_then_it_checks_and_changes_no_switch() {
    // Given
    let (mut desk, asked) = desk_saying(known(now()), Answer::List(NEWER.to_vec()));
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);
    let after_command = asked.load(Ordering::SeqCst);

    // When
    desk.store.update(&mut desk.cx, |store, _| store.ui.versions.tried_at = now() - 120_000);
    desk.press("enter", "enter");
    answered(&mut desk);

    // Then
    assert_eq!(after_command, 1);
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    assert_eq!(
        desk.store
            .read_with(&desk.cx, |store, _| (store.settings.window.new_versions, store.settings.edit.web_pictures)),
        (true, false)
    );
}

#[test]
fn given_the_check_label_searched_when_pressing_enter_then_it_checks_not_switches() {
    // Given
    let (mut desk, asked) = desk_saying(known(now()), Answer::List(NEWER.to_vec()));
    desk.does(ShowSettings);
    desk.settle();
    desk.write("check for a new version");

    // When
    desk.press("enter", "enter");
    answered(&mut desk);

    // Then
    assert!(desk.store.read_with(&desk.cx, |store, _| store.settings.window.new_versions));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(shown(&desk), Some(Check::Found("99.1.0".into())));
}

#[test]
fn given_korean_ui_when_searching_the_check_label_then_enter_checks_not_switches() {
    // Given
    let (mut desk, asked) = desk_saying(known(now()), Answer::List(NEWER.to_vec()));
    desk.chooses(|settings| settings.language = Some(Language::Korean));
    desk.does(ShowSettings);
    desk.settle();
    desk.write("버전 확인");

    // When
    desk.press("enter", "enter");
    answered(&mut desk);

    // Then
    assert!(desk.store.read_with(&desk.cx, |store, _| store.settings.window.new_versions));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
    assert_eq!(shown(&desk), Some(Check::Found("99.1.0".into())));
}

#[test]
fn given_update_setting_chosen_when_clicking_the_check_button_and_pressing_enter_then_it_checks_again() {
    // Given
    let (mut desk, asked) = desk_saying(known(now()), Answer::List(NEWER.to_vec()));
    desk.settle();
    desk.does(ShowSettings);
    desk.settle();
    desk.write("window.new_versions");
    shot(&mut desk.cx, desk.window.into(), "settings-version");

    // When
    desk.click(MouseButton::Left, 780.0, 272.0);
    answered(&mut desk);
    let after_click = asked.load(Ordering::SeqCst);
    desk.store.update(&mut desk.cx, |store, _| store.ui.versions.tried_at = now() - 120_000);
    desk.press("enter", "enter");
    answered(&mut desk);

    // Then
    assert!(desk.store.read_with(&desk.cx, |store, _| store.settings.window.new_versions));
    assert_eq!((after_click, asked.load(Ordering::SeqCst)), (1, 2));
}

#[test]
fn given_a_manual_failure_when_no_automatic_question_is_due_then_no_retry_is_scheduled() {
    // Given
    let asked_ago = now() - 3_600_000;
    let (mut desk, asked) = desk_saying(known(asked_ago), Answer::Failed);
    desk.settle();
    let before = asked.load(Ordering::SeqCst);

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);
    desk.press("escape", "escape");
    let after_failure = asked.load(Ordering::SeqCst);
    desk.cx.advance_clock(Duration::from_secs(7_200));
    desk.settle();

    // Then
    assert_eq!((before, after_failure, asked.load(Ordering::SeqCst)), (0, 1, 1));
}

#[test]
fn given_a_retry_waiting_when_the_user_checks_by_hand_then_its_deadline_stays() {
    // Given
    let (mut desk, asked) = desk_saying(known(now() - 18_000_000), Answer::Failed);
    desk.settle();
    let before = asked.load(Ordering::SeqCst);

    // When
    desk.cx.advance_clock(Duration::from_secs(1_800));
    desk.store.update(&mut desk.cx, |store, _| store.ui.versions.tried_at = now() - 120_000);
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);
    desk.press("escape", "escape");
    let after_manual = asked.load(Ordering::SeqCst);
    desk.cx.advance_clock(Duration::from_secs(1_801));
    desk.settle();

    // Then
    assert_eq!((before, after_manual, asked.load(Ordering::SeqCst)), (1, 2, 3));
}

#[test]
fn given_a_partial_list_with_a_newer_release_and_a_limit_when_the_user_asks_now_then_both_are_kept() {
    // Given
    let until = now() + 30 * 60_000;
    let answer = Answer::Partial { bytes: NEWER.to_vec(), until: Some(until) };
    let (mut desk, asked) = desk_saying(known(now()), answer);
    let home = tempfile::tempdir().unwrap();
    *desk.daemon.home.lock().unwrap() = Some(home.path().to_path_buf());

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);

    // Then
    assert_eq!(shown(&desk), Some(Check::Found("99.1.0".into())));
    assert_eq!(versions(&desk).limited_until, until);
    assert_eq!(versions(&desk).newest.as_deref(), Some("99.1.0"));
    assert_eq!(read_limit(home.path()), Some(until));
    assert_eq!(asked.load(Ordering::SeqCst), 1);
}

#[test]
fn given_a_partial_list_with_the_stored_release_when_the_user_asks_now_then_it_is_reported() {
    // Given
    let same = br#"[{"tag_name": "v99.0.0"}]"#.to_vec();
    let answer = Answer::Partial { bytes: same, until: None };
    let (mut desk, _) = desk_saying(known(now()), answer);

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);

    // Then
    assert_eq!(shown(&desk), Some(Check::Found("99.0.0".into())));
    assert_eq!(versions(&desk).newest.as_deref(), Some("99.0.0"));
}

#[test]
fn given_a_partial_list_with_no_newer_release_and_a_limit_when_the_user_asks_now_then_the_limit_is_kept() {
    // Given
    let until = now() + 30 * 60_000;
    let older = br#"[{"tag_name": "v0.0.1"}]"#.to_vec();
    let answer = Answer::Partial { bytes: older, until: Some(until) };
    let (mut desk, _) = desk_saying(known(now()), answer);

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    answered(&mut desk);

    // Then
    assert_eq!(shown(&desk), Some(Check::Limited { until }));
    assert_eq!(versions(&desk).limited_until, until);
    assert_eq!(versions(&desk).newest.as_deref(), Some("99.0.0"));
}

#[test]
fn given_a_saved_limit_when_the_stored_look_has_none_then_the_limit_is_restored() {
    // Given
    let home = tempfile::tempdir().unwrap();
    let until = now() + 30 * 60_000;
    write_limit(home.path(), until);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let releases = Releases(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        Answer::List(NEWER.to_vec())
    }));
    let path = home.path().to_path_buf();
    let mut desk =
        opening(always_the_same_look(known(now())), busy(), move |daemon| *daemon.home.lock().unwrap() = Some(path));
    desk.cx.update(|cx| cx.set_global(releases));
    let store = desk.store.clone();
    wait_for(&mut desk.cx, "the look", |cx| {
        cx.advance_clock(Duration::from_millis(100));
        store.read_with(cx, |store, _| store.is_ready())
    });

    // When
    desk.does(kw_gui::shell::CheckNewVersion);

    // Then
    assert_eq!(versions(&desk).limited_until, until);
    assert_eq!(asked.load(Ordering::SeqCst), 0);
    assert_eq!(shown(&desk), Some(Check::Limited { until }));
}

#[test]
fn given_an_automatic_question_underway_when_the_user_asks_now_then_one_question_answers_both() {
    // Given
    let (send, answers) = mpsc::channel::<Answer>();
    let answers = Mutex::new(answers);
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    let releases = Releases(Arc::new(move || {
        count.fetch_add(1, Ordering::SeqCst);
        answers.lock().unwrap().recv().unwrap_or(Answer::Failed)
    }));
    let mut value = busy();
    value["settings"] = json!({"is_readable": true});
    let mut desk = desk_with_globals(known(now() - 18_000_000), value, move |cx| cx.set_global(releases));
    wait_for(&mut desk.cx, "the automatic question", |_| asked.load(Ordering::SeqCst) == 1);

    // When
    desk.does(kw_gui::shell::CheckNewVersion);
    desk.settle();
    let during = asked.load(Ordering::SeqCst);
    send.send(Answer::List(NEWER.to_vec())).unwrap();
    answered(&mut desk);

    // Then
    assert_eq!((during, asked.load(Ordering::SeqCst), shown(&desk)), (1, 1, Some(Check::Found("99.1.0".into()))));
}
