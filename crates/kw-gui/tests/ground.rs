//! Pictures that are pulled and magnified with the mouse.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use gpui::{
    Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PinchEvent, PlatformInput, ScrollDelta,
    ScrollEvent, TouchPhase, point, px,
};
use image::RgbaImage;
use kw_core::layout::{Content, Node};
use kw_gui::shell::{ShowAgents, SplitRight};
use rstest::rstest;
use serde_json::{Value, json};
use support::desk::{Desk, busy, desk, selected};
use support::shot;

/// Between two agents, and on one of them.
const GROUND: (f32, f32) = (560.0, 130.0);
const AGENT: (f32, f32) = (400.0, 96.0);
/// Right of all agents that have not started others, wherever they were pulled to.
const FAR: (f32, f32) = (1000.0, 500.0);

/// Agents that have started each other, so that they reach far to the right, and many below.
fn many() -> Value {
    let mut value = busy();
    let member = |id: usize, parent: Value| {
        json!({
            "id": format!("m{id}"), "parent": parent, "kind": "Explore", "task": format!("Step {id}"), "conversation": "talk-1",
            "workspace": null, "cwd": null, "started_at": value["agents"][0]["started_at"], "ended_at": null,
        })
    };
    let chain = (0..6).map(|id| {
        if id == 0 { member(0, json!("agent")) } else { member(id, json!({"subagent": format!("m{}", id - 1)})) }
    });
    let crew: Vec<_> = chain.chain((6..30).map(|id| member(id, json!("agent")))).collect();
    value["agents"][0]["crew"] = json!(crew);
    value
}

fn window(value: Value) -> Desk {
    let mut desk = desk(selected("ws_2"), value);
    desk.opened("se_1");
    desk.does(ShowAgents);
    desk.settle();
    desk
}

fn send(desk: &mut Desk, event: PlatformInput) {
    desk.cx.update_window(desk.window.into(), |_, window, cx| window.dispatch_event(event, cx)).unwrap();
    desk.cx.run_until_parked();
}

fn moves(desk: &mut Desk, (x, y): (f32, f32), pressed_button: Option<MouseButton>) {
    let (position, modifiers) = (point(px(x), px(y)), Modifiers::default());
    send(desk, PlatformInput::MouseMove(MouseMoveEvent { position, pressed_button, modifiers }));
}

fn presses(desk: &mut Desk, (x, y): (f32, f32)) {
    let (position, modifiers, button) = (point(px(x), px(y)), Modifiers::default(), MouseButton::Left);
    let down = MouseDownEvent { button, position, modifiers, click_count: 1, first_mouse: false };
    send(desk, PlatformInput::MouseDown(down));
}

fn lets_go(desk: &mut Desk, (x, y): (f32, f32)) {
    let (position, modifiers, button) = (point(px(x), px(y)), Modifiers::default(), MouseButton::Left);
    send(desk, PlatformInput::MouseUp(MouseUpEvent { button, position, modifiers, click_count: 1 }));
}

fn picture(desk: &mut Desk, name: &str) -> RgbaImage {
    shot(&mut desk.cx, desk.window.into(), name)
}

/// Is what was in the middle now further to the left and further up? Pictures have two pixels for each point.
fn went(before: &RgbaImage, after: &RgbaImage, left: u32, up: u32) -> bool {
    let places = || (1000..1500).step_by(5).flat_map(|x| (500..1000).step_by(5).map(move |y| (x, y)));
    let is_same = |(x, y): (u32, u32)| before.get_pixel(x, y) == after.get_pixel(x - left * 2, y - up * 2);
    let same = places().filter(|place| is_same(*place)).count();
    // Times and marks may change.
    same * 100 > places().count() * 97
}

#[test]
fn given_agents_that_reach_out_of_sight_when_pulling_the_ground_then_all_of_them_go_along() {
    // Given
    let mut desk = window(many());
    let before = picture(&mut desk, "ground");

    // When
    desk.drag(GROUND, (GROUND.0 - 200.0, GROUND.1 - 100.0), "ground-held");

    // Then
    let after = picture(&mut desk, "ground-pulled");
    assert!(went(&before, &after, 200, 100));
}

#[test]
fn given_pulled_agents_when_letting_go_or_leaving_the_window_then_they_stay_where_they_are() {
    // Given
    let mut desk = window(many());
    let before = picture(&mut desk, "ground");

    // When
    presses(&mut desk, GROUND);
    moves(&mut desk, (GROUND.0 - 100.0, GROUND.1 - 50.0), Some(MouseButton::Left));
    lets_go(&mut desk, (GROUND.0 - 100.0, GROUND.1 - 50.0));
    moves(&mut desk, (GROUND.0 - 300.0, GROUND.1 - 200.0), None);
    let let_go = picture(&mut desk, "ground-let-go");
    presses(&mut desk, FAR);
    moves(&mut desk, (FAR.0 - 150.0, FAR.1), None);
    moves(&mut desk, (FAR.0 - 160.0, FAR.1), Some(MouseButton::Left));

    // Then
    assert!(went(&before, &let_go, 100, 50));
    assert!(went(&before, &picture(&mut desk, "ground-left"), 100, 50));
}

/// The ends of the picture are its ends.
#[test]
fn given_agents_when_pulling_beyond_the_first_then_they_stay() {
    // Given
    let mut desk = window(many());
    let before = picture(&mut desk, "ground");

    // When
    desk.drag(GROUND, (GROUND.0 + 100.0, GROUND.1 + 50.0), "ground-held");

    // Then
    assert!(went(&before, &picture(&mut desk, "ground-stays"), 0, 0));
}

fn in_front(desk: &Desk) -> Option<Content> {
    desk.store.read_with(&desk.cx, |store, _| store.layout()?.current().map(|tab| tab.content.clone()))
}

/// Boxes fill most of the picture, so it has to be possible to pull it by one.
#[rstest]
#[case::agent(AGENT)]
#[case::subagent(SUBAGENT)]
fn given_agents_when_pulling_one_of_them_then_all_move_and_nothing_opens(#[case] from: (f32, f32)) {
    // Given
    let mut desk = window(many());
    let (before, open) = (picture(&mut desk, "ground"), (desk.tabs(), in_front(&desk)));

    // When
    presses(&mut desk, from);
    moves(&mut desk, (from.0 - 100.0, from.1 - 50.0), Some(MouseButton::Left));
    lets_go(&mut desk, (from.0 - 100.0, from.1 - 50.0));
    moves(&mut desk, NOWHERE, None);

    // Then
    assert!(went(&before, &picture(&mut desk, "ground-by-a-box"), 100, 50));
    assert_eq!((desk.tabs(), in_front(&desk)), open);
}

#[rstest]
#[case::agent(AGENT)]
#[case::subagent(SUBAGENT)]
fn given_agents_when_pulling_one_of_them_there_and_back_then_nothing_opens(#[case] from: (f32, f32)) {
    // Given
    let mut desk = window(many());
    picture(&mut desk, "ground");
    let open = (desk.tabs(), in_front(&desk));

    // When
    presses(&mut desk, from);
    moves(&mut desk, (from.0 - 100.0, from.1 - 50.0), Some(MouseButton::Left));
    moves(&mut desk, from, Some(MouseButton::Left));
    lets_go(&mut desk, from);

    // Then
    assert_eq!((desk.tabs(), in_front(&desk)), open);
}

const SUBAGENT: (f32, f32) = (640.0, 96.0);
/// Between two parts of the window that are equally wide, on the side of the first one and beside no agent.
const BORDER: (f32, f32) = (724.0, 515.0);
/// Agents below the mouse have another color.
const NOWHERE: (f32, f32) = (100.0, 600.0);

/// Below the picture, on the right.
const SMALLER: (f32, f32) = (1091.0, 681.0);
const AS_IT_IS: (f32, f32) = (1121.0, 681.0);
const LARGER: (f32, f32) = (1151.0, 681.0);

const CONTROL: Modifiers = Modifiers { control: true, alt: false, shift: false, platform: false, function: false };

/// How much there is to see of the boxes of agents, in pixels. Those of subagents have no color of their own.
fn seen(picture: &RgbaImage) -> usize {
    // The bar of the tabs has the same one.
    let ground = picture.get_pixel(1600, 100);
    let content = picture.enumerate_pixels().filter(|(x, y, _)| *x > 562 && *y > 130 && *y < 1300);
    content.filter(|(_, _, color)| *color == ground).count()
}

/// Presses a button, moves with Control, and lets go again.
fn magnifies(desk: &mut Desk, button: MouseButton, held: Modifiers, moved: Modifiers, up: f32) {
    let position = point(px(AGENT.0), px(AGENT.1));
    let down = MouseDownEvent { button, position, modifiers: held, click_count: 1, first_mouse: false };
    send(desk, PlatformInput::MouseDown(down));
    let to = point(px(AGENT.0), px(AGENT.1 - up));
    let pressed_button = Some(MouseButton::Left);
    send(desk, PlatformInput::MouseMove(MouseMoveEvent { position: to, pressed_button, modifiers: moved }));
    send(desk, PlatformInput::MouseUp(MouseUpEvent { button, position: to, modifiers: held, click_count: 1 }));
    moves(desk, NOWHERE, None);
}

/// macOS turns the press with Control into one of the right button, and leaves Control out.
#[rstest]
#[case::on_linux(MouseButton::Left, CONTROL)]
#[case::on_macos(MouseButton::Right, Modifiers::default())]
fn given_agents_when_dragging_up_with_control_then_they_grow(#[case] button: MouseButton, #[case] held: Modifiers) {
    // Given
    let mut desk = window(many());
    let before = seen(&picture(&mut desk, "ground"));

    // When
    magnifies(&mut desk, button, held, CONTROL, 80.0);

    // Then
    let after = seen(&picture(&mut desk, "ground-large"));
    assert!(after * 10 > before * 15, "{before} {after}");
}

#[test]
fn given_agents_when_dragging_down_with_control_then_they_shrink_and_more_are_seen() {
    // Given
    let mut desk = window(many());
    let before = seen(&picture(&mut desk, "ground"));

    // When
    magnifies(&mut desk, MouseButton::Left, CONTROL, CONTROL, -400.0);

    // Then
    let after = seen(&picture(&mut desk, "ground-small"));
    assert!(after * 2 < before, "{before} {after}");
}

#[test]
fn given_agents_when_dragging_with_the_right_button_alone_then_they_stay_as_they_are() {
    // Given
    let mut desk = window(many());
    let before = picture(&mut desk, "ground");

    // When
    magnifies(&mut desk, MouseButton::Right, Modifiers::default(), Modifiers::default(), 80.0);

    // Then
    assert!(went(&before, &picture(&mut desk, "ground-stays"), 0, 0));
}

fn wheel(up: f32) -> PlatformInput {
    let (position, delta) = (point(px(AGENT.0), px(AGENT.1)), ScrollDelta::Pixels(point(px(0.0), px(up))));
    PlatformInput::Scroll(ScrollEvent { position, delta, modifiers: CONTROL, ..ScrollEvent::default() })
}

/// The fingers begin to scroll with or without Control, and Control is held while it coasts.
fn coasts(desk: &mut Desk, began: Modifiers) {
    let position = point(px(AGENT.0), px(AGENT.1));
    let start = ScrollEvent { position, touch_phase: TouchPhase::Started, modifiers: began, ..ScrollEvent::default() };
    moves(desk, AGENT, None);
    send(desk, PlatformInput::Scroll(start));
    send(desk, wheel(80.0));
}

#[rstest]
#[case::without_control(Modifiers::default(), true)]
#[case::with_control(CONTROL, false)]
fn given_scrolling_that_coasts_when_holding_control_then_only_how_it_began_counts(
    #[case] began: Modifiers,
    #[case] stays: bool,
) {
    // Given
    let mut desk = window(many());
    let before = size(&mut desk, "ground");

    // When
    coasts(&mut desk, began);

    // Then
    assert_eq!(size(&mut desk, "ground-coasted") == before, stays);
}

/// Each of them is less than one step of what is drawn.
#[test]
fn given_agents_when_pinching_very_slowly_then_the_small_movements_add_up() {
    // Given
    let mut desk = window(many());
    let before = size(&mut desk, "ground");

    // When
    send(&mut desk, pinch(0.01));
    let first = size(&mut desk, "ground-first");
    send(&mut desk, pinch(0.01));
    send(&mut desk, pinch(0.01));

    // Then
    assert!(first == before);
    assert!(size(&mut desk, "ground-third") != before);
}

/// It would open the terminal of the agent.
#[test]
fn given_agents_when_only_clicking_on_one_with_control_then_they_are_still_shown() {
    // Given
    let mut desk = window(many());
    let before = picture(&mut desk, "ground");

    // When
    magnifies(&mut desk, MouseButton::Left, CONTROL, CONTROL, 0.0);

    // Then
    assert!(went(&before, &picture(&mut desk, "ground-stays"), 0, 0));
}

fn pinch(delta: f32) -> PlatformInput {
    PlatformInput::Pinch(PinchEvent { position: point(px(AGENT.0), px(AGENT.1)), delta, ..PinchEvent::default() })
}

#[rstest]
#[case::wheel_with_control(wheel(80.0))]
#[case::two_fingers(pinch(0.4))]
fn given_agents_when_magnifying_with_a_gesture_then_they_grow(#[case] gesture: PlatformInput) {
    // Given
    let mut desk = window(many());
    let before = seen(&picture(&mut desk, "ground"));

    // When
    moves(&mut desk, AGENT, None);
    send(&mut desk, gesture);
    moves(&mut desk, NOWHERE, None);

    // Then
    let after = seen(&picture(&mut desk, "ground-gesture"));
    assert!(after * 10 > before * 15, "{before} {after}");
}

fn clicks(desk: &mut Desk, place: (f32, f32)) {
    moves(desk, place, None);
    desk.click(MouseButton::Left, place.0, place.1);
}

/// The size in percent, as it is written between the magnifiers, while the mouse is somewhere else.
fn size(desk: &mut Desk, name: &str) -> RgbaImage {
    moves(desk, NOWHERE, None);
    image::imageops::crop_imm(&picture(desk, name), 2206, 1344, 72, 36).to_image()
}

#[test]
fn given_agents_when_clicking_the_magnifiers_then_they_change_step_by_step_and_come_back() {
    // Given
    let mut desk = window(many());
    let whole = seen(&picture(&mut desk, "ground"));
    let before = size(&mut desk, "ground");

    // When
    clicks(&mut desk, SMALLER);
    let smaller = size(&mut desk, "ground-step");
    clicks(&mut desk, SMALLER);
    let small = seen(&picture(&mut desk, "ground-steps"));
    clicks(&mut desk, LARGER);
    let larger = size(&mut desk, "ground-step-back");
    clicks(&mut desk, AS_IT_IS);
    let after = size(&mut desk, "ground-as-it-is");

    // Then
    assert!(small * 10 < whole * 6, "{whole} {small}");
    assert!(smaller != before);
    assert!(larger == smaller);
    assert!(after == before);
}

const LARGER_IN_THE_FIRST_PART: (f32, f32) = (703.0, 681.0);

/// Agents on the left, and on the right a new terminal, which the user was in last.
fn beside_a_terminal() -> Desk {
    let mut desk = window(many());
    desk.starts("se_9");
    desk.does(SplitRight);
    desk.opened("se_9");
    desk.settle();
    desk
}

fn is_in_the_first_part(desk: &Desk) -> bool {
    desk.store.read_with(&desk.cx, |store, _| {
        let layout = store.layout().unwrap();
        layout.groups()[0].id == layout.focus
    })
}

/// Or the terminal of the agent would open in the other part, and keys would go there.
#[rstest]
#[case::an_agent(SUBAGENT)]
#[case::a_magnifier(LARGER_IN_THE_FIRST_PART)]
fn given_terminal_beside_agents_when_pressing_on_them_then_the_user_is_in_their_part(#[case] place: (f32, f32)) {
    // Given
    let mut desk = beside_a_terminal();
    let was_in_the_first_part = is_in_the_first_part(&desk);

    // When
    moves(&mut desk, place, None);
    presses(&mut desk, place);

    // Then
    assert!(!was_in_the_first_part);
    assert!(is_in_the_first_part(&desk));
}

fn is_first_part_smaller(desk: &Desk) -> bool {
    desk.store.read_with(&desk.cx, |store, _| match &store.layout().unwrap().root {
        Node::Split { parts, .. } => parts[0].share < parts[1].share,
        Node::Group(_) => false,
    })
}

/// The part of the picture that is seen before and after.
fn left(desk: &mut Desk, name: &str) -> RgbaImage {
    image::imageops::crop_imm(&picture(desk, name), 562, 130, 700, 1000).to_image()
}

#[test]
fn given_agents_beside_another_part_when_pulling_the_border_then_only_the_border_moves() {
    // Given
    // The part where the user is not is paler.
    let mut desk = beside_a_terminal();
    clicks(&mut desk, GROUND);
    moves(&mut desk, NOWHERE, None);
    let before = left(&mut desk, "ground-parts");

    // When
    desk.drag(BORDER, (BORDER.0 - 70.0, BORDER.1), "ground-border");

    // Then
    moves(&mut desk, NOWHERE, None);
    assert!(is_first_part_smaller(&desk));
    assert!(left(&mut desk, "ground-parts-after") == before);
}
