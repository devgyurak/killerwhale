//! The application without its window: what it tells, and how the window comes back.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use gpui::{AnyWindowHandle, Global, HeadlessAppContext};
use kw_app::api::{Reply, Request, State};
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, WorkspaceId};
use kw_core::ui::Ui;
use kw_gui::ghostty::Places;
use kw_gui::glance::{Errand, Glance};
use kw_gui::household::{House, Sign, move_in, run_errand};
use kw_gui::news::{Herald, Notice};
use kw_gui::shortcuts;
use rstest::rstest;
use serde_json::{Value, json};

use support::desk::{NoTools, busy, state};
use support::{FakeDaemon, application, wait_for};

/// Set when the application was told to end.
struct Ended;

impl Global for Ended {}

struct Home {
    cx: HeadlessAppContext,
    daemon: Arc<FakeDaemon>,
    states: mpsc::Sender<State>,
    signs: Rc<RefCell<Vec<Option<Glance>>>>,
    heard: Rc<RefCell<Vec<Notice>>>,
}

/// The application with its window, on a system that has a menu bar or not.
fn home(has_menu_bar: bool, value: Value) -> Home {
    let (daemon, states) = FakeDaemon::new();
    let ui = Ui { selected: Some(WorkspaceId::new("ws_2")), ..Ui::default() };
    *daemon.answer.lock().unwrap() = Some(Arc::new(move |request| match request {
        Request::Ui => Some(Ok(Reply::Ui(Box::new(ui.clone())))),
        _ => None,
    }));
    let mut cx = application();
    let (signs, heard) = (Rc::<RefCell<Vec<_>>>::default(), Rc::<RefCell<Vec<_>>>::default());
    let (sign, ear) = (signs.clone(), heard.clone());
    let quit = |cx: &mut gpui::App| cx.set_global(Ended);
    let house = House { places: Places::default(), starter: Arc::new(NoTools), has_menu_bar, is_shown: false, quit };
    let backend = daemon.clone();
    states.send(state(value)).unwrap();
    cx.update(|cx| {
        gpui_component::init(cx);
        shortcuts::install(cx);
        cx.set_global(Sign(Rc::new(move |glance, _| sign.borrow_mut().push(glance.cloned()))));
        cx.set_global(Herald(Rc::new(move |notice, _| ear.borrow_mut().push(notice))));
        move_in(backend, house, None, cx);
    });
    let mut home = Home { cx, daemon, states, signs, heard };
    let signs = home.signs.clone();
    let is_live = move || signs.borrow().last().is_some_and(|sign| sign.as_ref().is_none_or(|g| g.trouble.is_none()));
    let asked = home.daemon.clone();
    wait_for(&mut home.cx, "the first window", |cx| {
        let has_window = cx.update(|cx| cx.windows().len()) == 1;
        has_window && asked.asked(|request| matches!(request, Request::Ui)) && (is_live() || !has_menu_bar)
    });
    home
}

impl Home {
    fn has_ended(&mut self) -> bool {
        self.cx.update(|cx| cx.has_global::<Ended>())
    }

    fn windows(&mut self) -> Vec<AnyWindowHandle> {
        self.cx.update(|cx| cx.windows())
    }

    fn close(&mut self) {
        let window = self.windows()[0];
        self.cx.update_window(window, |_, window, _| window.remove_window()).unwrap();
        self.cx.run_until_parked();
    }

    fn learns(&mut self, value: Value) {
        let before = self.signs.borrow().len();
        self.states.send(state(value)).unwrap();
        let signs = self.signs.clone();
        wait_for(&mut self.cx, "the news", |_| signs.borrow().len() > before);
    }

    fn sign(&self) -> Glance {
        self.signs.borrow().last().cloned().flatten().unwrap()
    }

    fn told(&self) -> Vec<String> {
        let heard = self.heard.borrow();
        let shown = heard.iter().filter_map(|notice| match notice {
            Notice::Show(n) => Some(n.tag.to_string()),
            Notice::TakeBack(_) => None,
        });
        shown.collect()
    }
}

/// The first agent does not work any more, and asks.
fn asking(mut value: Value) -> Value {
    value["agents"][0]["status"]["activity"] = json!({"needs_you": "question"});
    value["agents"][0]["status"]["since"] = kw_gui::store::now().into();
    value
}

#[test]
fn given_agents_in_several_states_when_looking_at_the_icon_then_it_counts_them_as_the_status_bar_does() {
    // Given
    let home = home(true, busy());

    // When
    let sign = home.sign();

    // Then
    assert_eq!(sign.sign, Some((NodeState::NeedsYou, 1)));
    assert_eq!(sign.summary(), "1 permission, 1 done, 1 working");
    let first = ("Port the checkout \u{2014} shop / checkout".to_owned(), Errand::Agent(AgentId::new("ag_2")));
    assert_eq!(sign.parts[0].rows, [first]);
}

#[test]
fn given_closed_window_when_an_agent_asks_then_the_user_is_told_once_and_the_icon_shows_it() {
    // Given
    let before = busy();
    let mut home = home(true, before.clone());
    home.close();

    // When
    home.learns(asking(before));
    home.cx.advance_clock(Duration::from_secs(2));
    home.cx.run_until_parked();

    // Then
    assert_eq!((home.told(), home.windows().len(), home.has_ended()), (vec!["ag_1".to_owned()], 0, false));
    assert_eq!(home.sign().sign, Some((NodeState::NeedsYou, 2)));
}

#[test]
fn given_closed_window_when_choosing_an_agent_then_the_window_comes_back_with_it() {
    // Given
    let mut home = home(true, busy());
    home.close();

    // When
    home.cx.update(|cx| run_errand(Errand::Agent(AgentId::new("ag_3")), cx));

    // Then
    let daemon = home.daemon.clone();
    wait_for(&mut home.cx, "its terminal", |_| daemon.times_opened("se_4") == 1);
    assert_eq!(home.windows().len(), 1);
}

#[test]
fn given_open_window_when_choosing_an_agent_then_there_is_still_one_window() {
    // Given
    let mut home = home(true, busy());

    // When
    home.cx.update(|cx| run_errand(Errand::Agent(AgentId::new("ag_3")), cx));

    // Then
    let daemon = home.daemon.clone();
    wait_for(&mut home.cx, "its terminal", |_| daemon.times_opened("se_4") == 1);
    assert_eq!(home.windows().len(), 1);
}

#[rstest]
#[case::no_menu_bar(false, true)]
#[case::turned_off(true, false)]
fn given_no_icon_when_closing_the_window_then_the_application_ends(#[case] has_menu_bar: bool, #[case] is_on: bool) {
    // Given
    let mut value = busy();
    value["settings"] = json!({"settings": {"window": {"menu_bar": is_on}}, "is_readable": true});
    let mut home = home(has_menu_bar, value);

    // When
    home.close();

    // Then
    assert!(home.has_ended());
}

#[test]
fn given_same_agents_when_the_daemon_tells_them_again_then_the_icon_is_not_drawn_again() {
    // Given
    let value = busy();
    let mut home = home(true, value.clone());
    let before = home.signs.borrow().len();
    let mut same = value.clone();
    same["agents"][0]["status"]["updated"] = json!(kw_gui::store::now() + 1);

    // When
    home.states.send(state(same)).unwrap();
    home.learns(asking(value));

    // Then
    assert_eq!(home.signs.borrow().len(), before + 1);
}

#[test]
fn given_closed_window_when_choosing_to_quit_then_the_application_ends() {
    // Given
    let mut home = home(true, busy());
    home.close();

    // When
    home.cx.update(|cx| run_errand(Errand::Quit, cx));

    // Then
    assert!(home.has_ended());
}
