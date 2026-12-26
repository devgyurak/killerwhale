//! Pictures that are larger than their place, pulled with the mouse.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use gpui::{Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput, point, px};
use image::RgbaImage;
use kw_gui::shell::ShowAgents;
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
            "id": format!("m{id}"), "parent": parent, "kind": "Explore", "task": format!("Step {id}"),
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

/// An agent is there to be clicked, and the ends of the picture are its ends.
#[rstest]
#[case::from_an_agent(AGENT, (AGENT.0 - 100.0, AGENT.1 - 50.0))]
#[case::beyond_the_first_agent(GROUND, (GROUND.0 + 100.0, GROUND.1 + 50.0))]
fn given_agents_when_pulling_what_does_not_move_then_they_stay(#[case] from: (f32, f32), #[case] to: (f32, f32)) {
    // Given
    let mut desk = window(many());
    let before = picture(&mut desk, "ground");

    // When
    desk.drag(from, to, "ground-held");

    // Then
    assert!(went(&before, &picture(&mut desk, "ground-stays"), 0, 0));
}
