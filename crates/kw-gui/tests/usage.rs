//! The usage limits in the status bar, and the panel with all of them above it.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use gpui::MouseButton;
use kw_app::api::Request;
use kw_core::agent::AgentKind;
use kw_core::ui::StartsWith;
use kw_gui::shell::{NextWorkspace, OpenPalette, ShowLimits};
use kw_gui::store::now;
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk, desk_of, selected};
use support::{shot, wait_for};

/// In the window of the usual size.
const CHIPS: (f32, f32) = (880.0, 708.0);
/// In the panel.
const REFRESH: (f32, f32) = (1035.0, 343.0);
/// Of the terminal, where no panel is.
const ELSEWHERE: (f32, f32) = (400.0, 300.0);

/// How much is used: of the five hours and the week of Claude, of its week for one model, and of the week of Grok.
struct Used {
    hours: u8,
    week: u8,
    model: u8,
    grok: u8,
}

const USUAL: Used = Used { hours: 34, week: 60, model: 57, grok: 20 };

/// Claude and Codex work in the selected project, and the others nowhere.
fn limits(used: &Used) -> Value {
    let mut value = busy();
    let window =
        |minutes: u32, used: u8| json!({"minutes": minutes, "used_percent": used, "resets_at": now() + 178_000_000});
    let mut model = window(10_080, used.model);
    model["model"] = json!("Fable");
    let claude = [window(300, used.hours), window(10_080, used.week), model];
    value["limits"] = json!([
        {"kind": "grok", "windows": [window(10_080, used.grok)], "plan": null, "updated": now()},
        {"kind": "claude", "windows": claude, "plan": "max", "updated": now()},
        {"kind": "codex", "windows": [window(300, 12), window(10_080, 47)], "plan": "pro", "updated": now()},
    ]);
    value["untold_limits"] = json!([{"kind": "gemini", "why": "it does not tell other programs"}]);
    value
}

fn open(value: Value) -> Desk {
    let mut desk = desk(selected("ws_2"), value);
    desk.opened("se_1");
    desk
}

/// The right half of the status bar, without what the agents do.
fn bar(desk: &mut Desk, name: &str) -> image::RgbaImage {
    let picture = shot(&mut desk.cx, desk.window.into(), name);
    let (width, height) = picture.dimensions();
    image::imageops::crop_imm(&picture, width * 45 / 100, height - 48, width * 55 / 100, 48).to_image()
}

/// Where the panel is when it is open.
fn above(desk: &mut Desk, name: &str) -> image::RgbaImage {
    let picture = shot(&mut desk.cx, desk.window.into(), name);
    image::imageops::crop_imm(&picture, 1400, 660, 700, 730).to_image()
}

#[rstest]
#[case::fullest_of_an_agent_that_works_here(&Used { week: 70, ..USUAL }, true)]
#[case::another_one_of_it(&Used { hours: 40, ..USUAL }, false)]
#[case::single_model_with_room_left(&Used { model: 80, ..USUAL }, false)]
#[case::single_model_that_is_nearly_used_up(&Used { model: 95, ..USUAL }, true)]
#[case::agent_that_works_nowhere(&Used { grok: 100, ..USUAL }, false)]
fn given_limit_when_it_fills_then_the_bar_tells_if_it_stops_an_agent_of_the_project_next(
    #[case] later: &Used,
    #[case] expected: bool,
) {
    // Given
    let mut desk = open(limits(&USUAL));
    let before = bar(&mut desk, "usage-before");

    // When
    desk.learns(limits(later));

    // Then
    assert_eq!(bar(&mut desk, "usage-after") != before, expected);
}

#[rstest]
#[case::fullest(&Used { week: 70, ..USUAL })]
#[case::another_one(&Used { hours: 40, ..USUAL })]
#[case::single_model(&Used { model: 80, ..USUAL })]
fn given_open_panel_when_any_limit_fills_then_it_is_told_there(#[case] later: &Used) {
    // Given
    let mut desk = open(limits(&USUAL));
    desk.does(ShowLimits);
    let before = above(&mut desk, "usage-panel-before");

    // When
    desk.learns(limits(later));

    // Then
    assert!(above(&mut desk, "usage-panel-after") != before);
}

#[rstest]
#[case::with_another_click(|desk: &mut Desk| desk.click(MouseButton::Left, CHIPS.0, CHIPS.1))]
#[case::with_a_click_elsewhere(|desk: &mut Desk| desk.click(MouseButton::Left, ELSEWHERE.0, ELSEWHERE.1))]
#[case::with_escape(|desk: &mut Desk| desk.press("escape", "escape"))]
#[case::with_the_command(|desk: &mut Desk| desk.does(ShowLimits))]
#[case::by_going_elsewhere(|desk: &mut Desk| desk.does(NextWorkspace))]
fn given_click_on_the_limits_when_closing_the_panel_then_it_is_gone(#[case] close: fn(&mut Desk)) {
    // Given
    let mut desk = open(limits(&USUAL));
    let shell = desk.shell();
    desk.click(MouseButton::Left, CHIPS.0, CHIPS.1);
    let was_open = shell.read_with(&desk.cx, |shell, _| shell.shows_limits());

    // When
    close(&mut desk);
    desk.settle();

    // Then
    let is_open = shell.read_with(&desk.cx, |shell, _| shell.shows_limits());
    assert_eq!((was_open, is_open), (true, false));
}

#[test]
fn given_open_panel_when_closing_it_with_escape_then_the_terminal_has_the_keyboard_again() {
    // Given
    let mut desk = open(limits(&USUAL));
    desk.does(ShowLimits);
    shot(&mut desk.cx, desk.window.into(), "usage-open");

    // When
    desk.press("escape", "escape");
    shot(&mut desk.cx, desk.window.into(), "usage-closed");
    desk.write("ls");

    // Then
    let daemon = desk.daemon.clone();
    wait_for(&mut desk.cx, "the letters", |_| daemon.typed("se_1") == "ls");
}

#[test]
fn given_open_panel_when_a_dialog_opens_then_the_panel_does_not_lie_over_it() {
    // Given
    let mut desk = open(limits(&USUAL));
    desk.does(ShowLimits);

    // When
    desk.does(OpenPalette);

    // Then
    let shell = desk.shell();
    assert!(shell.read_with(&desk.cx, |shell, _| shell.is_asking() && !shell.shows_limits()));
}

/// How often the limits were asked for, once a later request has arrived.
fn questions(desk: &mut Desk) -> usize {
    desk.press("escape", "escape");
    desk.click(MouseButton::Left, 1130.0, 708.0);
    desk.asked("the later one", |request| matches!(request, Request::StayAwake { .. }));
    desk.daemon.count(|request| matches!(request, Request::RefreshLimits))
}

#[test]
fn given_button_in_the_panel_when_clicking_it_twice_then_the_agents_are_asked_once() {
    // Given
    let mut desk = open(limits(&USUAL));
    desk.does(ShowLimits);
    let button = |picture: image::RgbaImage| image::imageops::crop_imm(&picture, 640, 0, 60, 60).to_image();
    let before = button(above(&mut desk, "usage-refresh"));

    // When
    desk.click(MouseButton::Left, REFRESH.0, REFRESH.1);
    desk.click(MouseButton::Left, REFRESH.0, REFRESH.1);

    // Then
    desk.asked("the limits", |request| matches!(request, Request::RefreshLimits));
    let after = button(above(&mut desk, "usage-refresh-held"));
    assert_eq!(questions(&mut desk), 1);
    assert!(before != after, "it looks the same as before");
}

#[rstest]
#[case::asked_by_another_window(20_000, 0)]
#[case::long_ago(-1_000, 1)]
#[case::clock_that_was_set_back(3_600_000, 1)]
fn given_time_until_nobody_may_ask_when_clicking_the_button_then_it_works_only_after_that(
    #[case] left: i64,
    #[case] expected: usize,
) {
    // Given
    let mut value = limits(&USUAL);
    value["limits_held_until"] = json!(now().saturating_add_signed(left));
    let mut desk = open(value);
    desk.does(ShowLimits);

    // When
    desk.click(MouseButton::Left, REFRESH.0, REFRESH.1);

    // Then
    assert_eq!(questions(&mut desk), expected);
}

#[rstest]
#[case::works_here("codex", true)]
#[case::works_nowhere("gemini", false)]
fn given_agent_that_does_not_tell_when_looking_then_the_bar_says_so_if_it_works_here(
    #[case] kind: &str,
    #[case] expected: bool,
) {
    // Given
    let mut desk = open(busy());
    let without = bar(&mut desk, "usage-untold-none");
    let mut value = busy();
    value["untold_limits"] = json!([{"kind": kind, "why": "it does not tell other programs"}]);

    // When
    desk.learns(value);

    // Then
    assert_eq!(bar(&mut desk, "usage-untold") != without, expected);
}

/// The agents of the selected project are gone since these times, or run.
fn ended(claude: Option<u64>, codex: Option<u64>) -> Value {
    let mut value = busy();
    value["agents"][0]["ended_at"] = json!(claude);
    value["agents"][1]["ended_at"] = json!(codex);
    value
}

#[rstest]
#[case::both_run("ws_2", ended(None, None), &[AgentKind::Claude, AgentKind::Codex])]
#[case::one_runs_in_another_worktree("ws_2", ended(Some(9), None), &[AgentKind::Codex])]
#[case::none_runs("ws_2", ended(Some(9), Some(5)), &[AgentKind::Claude])]
#[case::another_project("ws_4", ended(None, None), &[AgentKind::Claude])]
#[case::nobody_was_ever_here("ws_2", json!({}), &[AgentKind::Grok])]
fn given_agents_when_asking_which_are_used_in_the_project_then_those_that_run_come_first(
    #[case] workspace: &str,
    #[case] mut value: Value,
    #[case] expected: &[AgentKind],
) {
    // Given
    let agents = value["agents"].take();
    let mut all = busy();
    all["agents"] = json!(agents.as_array().cloned().unwrap_or_default());
    let mut desk = desk(selected(workspace), all);

    // When
    desk.chooses(|settings| settings.starts_with = Some(StartsWith::Agent(AgentKind::Grok)));

    // Then
    desk.store.read_with(&desk.cx, |store, _| assert_eq!(store.kinds_here(), expected));
}

#[test]
fn given_small_window_when_opening_the_panel_then_it_is_inside_and_can_be_scrolled() {
    // Given
    let mut desk = desk_of((560.0, 420.0), selected("ws_2"), limits(&USUAL), |_| None);
    desk.opened("se_1");
    desk.does(ShowLimits);
    let before = shot(&mut desk.cx, desk.window.into(), "usage-small");

    // When
    desk.scroll(300.0, 300.0, -200.0);

    // Then
    let after = shot(&mut desk.cx, desk.window.into(), "usage-small-scrolled");
    let edge = |picture: &image::RgbaImage| image::imageops::crop_imm(picture, 0, 128, 1120, 30).to_image();
    assert!(before != after, "it was not scrolled");
    assert!(edge(&before) == edge(&after), "it goes over the edge");
}

/// Four kinds of agents work in the project, and a limit of each is nearly used up.
fn crowded() -> Value {
    let mut value = limits(&Used { hours: 34, week: 92, model: 96, grok: 92 });
    let kinds = ["grok", "opencode"].iter().zip(["ag_8", "ag_9"]);
    let more = kinds.map(|(kind, id)| {
        let mut agent = value["agents"][0].clone();
        (agent["id"], agent["kind"]) = (json!(id), json!(kind));
        agent
    });
    let more: Vec<_> = more.collect();
    value["agents"].as_array_mut().unwrap().extend(more);
    let mut opencode = value["limits"][0].clone();
    opencode["kind"] = json!("opencode");
    value["limits"].as_array_mut().unwrap().push(opencode);
    value
}

#[rstest]
#[case::just_wide_enough_for_gauges(900.0)]
#[case::smallest(640.0)]
fn given_more_limits_than_there_is_room_for_when_clicking_beside_them_then_the_end_of_the_bar_is_as_without_them(
    #[case] width: f32,
) {
    // Given
    let mut desk = desk_of((width, 480.0), selected("ws_2"), crowded(), |_| None);
    desk.opened("se_1");
    // The arrow, and the switch for sleep.
    let end = |picture: image::RgbaImage| {
        let (width, height) = picture.dimensions();
        image::imageops::crop_imm(&picture, width - 290, height - 48, 290, 48).to_image()
    };
    let crowded = end(shot(&mut desk.cx, desk.window.into(), &format!("usage-crowded-{width}")));

    // When
    desk.click(MouseButton::Left, width - 20.0, 468.0);

    // Then
    desk.asked("the switch for sleep", |request| matches!(request, Request::StayAwake { .. }));
    desk.learns(busy());
    assert!(crowded == end(shot(&mut desk.cx, desk.window.into(), &format!("usage-alone-{width}"))));
}

/// The limits of Grok, as from a daemon that tells of it under these names.
fn told_as(names: &[(&str, u8)]) -> Value {
    let mut value = busy();
    let limits = names.iter().map(|(kind, used)| {
        let window = json!({"minutes": 10_080, "used_percent": used, "resets_at": null});
        json!({"kind": kind, "windows": [window], "plan": null, "updated": 1})
    });
    value["limits"] = json!(limits.collect::<Vec<_>>());
    value
}

#[test]
fn given_daemon_that_still_knows_cursor_when_opening_the_panel_then_grok_is_there_once_with_the_fullest() {
    // Given
    let mut desk = open(told_as(&[("grok", 95)]));
    desk.does(ShowLimits);
    let expected = above(&mut desk, "usage-grok");

    // When
    desk.learns(told_as(&[("grok", 5), ("cursor", 95)]));

    // Then
    assert!(above(&mut desk, "usage-grok-twice") == expected);
}

/// The four agents, with this much used of the limits of Codex, Grok, and OpenCode. The one of a single model does not count.
fn four(codex: u8, grok: u8, opencode: u8) -> Value {
    let mut value = crowded();
    value["limits"][1]["windows"][2]["used_percent"] = json!(0);
    value["limits"][2]["windows"][1]["used_percent"] = json!(codex);
    value["limits"][0]["windows"][0]["used_percent"] = json!(grok);
    value["limits"][3]["windows"][0]["used_percent"] = json!(opencode);
    value
}

#[rstest]
#[case::nearly_used_up(four(47, 20, 3), four(47, 20, 95))]
#[case::fuller_than_others_that_are_nearly_used_up(four(93, 93, 93), four(93, 93, 100))]
fn given_window_without_room_for_all_limits_when_the_last_one_fills_then_it_is_told_first(
    #[case] before: Value,
    #[case] after: Value,
) {
    // Given
    let mut desk = desk_of((640.0, 480.0), selected("ws_2"), before, |_| None);
    desk.opened("se_1");
    let calm = bar(&mut desk, "usage-crowded-calm");

    // When
    desk.learns(after);

    // Then
    assert!(bar(&mut desk, "usage-crowded-urgent") != calm);
}

/// The same without the last agent.
fn three() -> Value {
    let mut value = four(47, 20, 3);
    value["agents"].as_array_mut().unwrap().pop();
    value
}

/// Only Claude works in the project, and this much is used of its limit for a single model.
fn alone(model: u8) -> Value {
    let mut value = limits(&Used { hours: 34, week: 92, model, grok: 20 });
    value["agents"].as_array_mut().unwrap().remove(1);
    value
}

#[rstest]
#[case::last_agent(640.0, four(47, 20, 3), three())]
#[case::last_limit_of_the_only_agent(320.0, alone(96), alone(0))]
fn given_limit_without_room_when_looking_at_the_bar_then_nothing_of_it_is_there(
    #[case] width: f32,
    #[case] with: Value,
    #[case] without: Value,
) {
    // Given
    let mut desk = desk_of((width, 480.0), selected("ws_2"), with, |_| None);
    desk.opened("se_1");
    let with = bar(&mut desk, &format!("usage-room-{width}"));

    // When
    desk.learns(without);

    // Then
    assert!(bar(&mut desk, &format!("usage-room-{width}-without")) == with);
}
