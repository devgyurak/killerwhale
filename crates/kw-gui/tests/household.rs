//! The application without its window: what it tells, and how the window comes back.

#![allow(clippy::unwrap_used, reason = "helpers outside #[test] functions are test code too")]

mod support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use gpui::{AnyWindowHandle, Bounds, Context, Global, HeadlessAppContext, KeyBinding, Window, point, px, size};
use gpui_component::{Root, Theme};
use kw_app::api::{Failure, FailureKind, Reply, Request, State};
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, DecisionId, WorkspaceId};
use kw_core::ui::Ui;
use kw_core::words::Language;
use kw_gui::ghostty::Places;
use kw_gui::glance::{Errand, Glance};
use kw_gui::household::{House, Sign, answer_notification, move_in, run_errand, store};
use kw_gui::news::{Herald, Notice};
use kw_gui::shell::{NewTerminal, Shell, ShowKeys};
use kw_gui::shortcuts;
use kw_gui::store::{Store, Trouble};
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
    home_in(application(), has_menu_bar, value)
}

/// In an application that has run for a while without a window.
fn home_in(mut cx: HeadlessAppContext, has_menu_bar: bool, value: Value) -> Home {
    let (daemon, states) = FakeDaemon::new();
    let ui = Ui { selected: Some(WorkspaceId::new("ws_2")), ..Ui::default() };
    *daemon.answer.lock().unwrap() = Some(Arc::new(move |request| match request {
        Request::Ui => Some(Ok(Reply::Ui(Box::new(ui.clone())))),
        _ => None,
    }));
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
    wait_for(&mut home.cx, "the first window", |cx| {
        cx.update(|cx| cx.windows().len() == 1 && store(cx).unwrap().read(cx).is_ready())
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
        let wanted = state(value).agents;
        let mut told = State { agents: wanted.clone(), ..state(busy()) };
        told.settings = self.cx.update(|cx| store(cx).unwrap().read(cx).state.settings.clone());
        self.states.send(told).unwrap();
        self.waits("the news", move |store| store.state.agents == wanted);
    }

    fn waits(&mut self, what: &str, is_so: impl Fn(&Store) -> bool) {
        wait_for(&mut self.cx, what, |cx| cx.update(|cx| is_so(store(cx).unwrap().read(cx))));
    }

    fn changes(&mut self, change: impl FnOnce(&mut Store, &mut Context<Store>)) {
        self.cx.update(|cx| store(cx).unwrap().update(cx, change));
    }

    /// Somebody has edited the file with the settings.
    fn finds(&mut self, settings: Value) {
        let mut value = busy();
        value["settings"] = json!({"settings": settings, "is_readable": true});
        let wanted = state(value.clone()).settings.settings;
        self.states.send(state(value)).unwrap();
        self.waits("the settings", move |store| store.settings == wanted);
        self.cx.run_until_parked();
    }

    /// The user looks at the window.
    fn comes_to_front(&mut self) {
        let window = self.windows()[0];
        self.cx.update_window(window, |_, window, _| window.activate_window()).unwrap();
        self.cx.run_until_parked();
    }

    /// Long enough for what waits to be worth telling.
    fn passes(&mut self) {
        self.cx.advance_clock(Duration::from_secs(3));
        self.cx.run_until_parked();
    }

    fn errand(&mut self, errand: Errand) {
        self.cx.update(|cx| run_errand(errand, cx));
    }

    fn sign(&self) -> Glance {
        self.signs.borrow().last().cloned().flatten().unwrap()
    }

    fn titles(&self) -> Vec<String> {
        let heard = self.heard.borrow();
        let shown = heard.iter().filter_map(|notice| match notice {
            Notice::Show(n) => Some(n.title.to_string()),
            Notice::TakeBack(_) => None,
        });
        shown.collect()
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
    assert_eq!((home.told(), home.windows().len(), home.has_ended()), (vec!["ag_1?".to_owned()], 0, false));
    assert_eq!(home.sign().sign, Some((NodeState::NeedsYou, 2)));
}

#[rstest]
#[case::nothing_else(None)]
#[case::another_state(Some(()))]
fn given_agent_that_has_just_asked_when_the_language_changes_then_the_user_is_told_in_it_and_the_icon_has_it(
    #[case] learns_later: Option<()>,
) {
    // Given
    let before = busy();
    let mut home = home(true, before.clone());
    home.close();
    let asks = asking(before);
    let mut later = asks.clone();
    later["agents"][2]["cwd"] = json!("/elsewhere");
    home.learns(asks);

    // When
    home.changes(|store, cx| store.change_settings(|settings| settings.language = Some(Language::Korean), cx));
    learns_later.iter().for_each(|()| home.learns(later.clone()));
    home.passes();

    // Then
    assert_eq!((home.told(), home.sign().language), (vec!["ag_1?".to_owned()], Language::Korean));
    let titles = home.titles();
    assert_eq!(
        titles,
        ["Claude Code \u{c5d0}\u{c774}\u{c804}\u{d2b8}\u{ac00} \u{c9c8}\u{bb38}\u{d569}\u{b2c8}\u{b2e4}"]
    );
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
fn given_closed_window_when_clicking_on_a_notification_then_the_window_comes_back_with_its_agent() {
    // Given
    let mut home = home(true, busy());
    home.close();

    // When
    home.cx.update(|cx| answer_notification("ag_3", cx));

    // Then
    let daemon = home.daemon.clone();
    wait_for(&mut home.cx, "its terminal", |_| daemon.times_opened("se_4") == 1);
    assert_eq!(home.windows().len(), 1);
}

#[test]
fn given_click_on_a_notification_that_starts_the_application_when_the_window_opens_then_it_shows_the_agent() {
    // Given
    let mut cx = application();
    cx.update(|cx| answer_notification("ag_3", cx));

    // When
    let mut home = home_in(cx, true, busy());

    // Then
    let daemon = home.daemon.clone();
    wait_for(&mut home.cx, "its terminal", |_| daemon.times_opened("se_4") == 1);
    assert_eq!(home.windows().len(), 1);
}

#[test]
fn given_two_clicks_on_notifications_when_the_first_is_too_long_ago_then_the_window_shows_the_second_agent() {
    // Given
    let mut cx = application();
    cx.update(|cx| answer_notification("ag_2", cx));
    cx.advance_clock(Duration::from_secs(20));
    cx.update(|cx| answer_notification("ag_3", cx));
    cx.advance_clock(Duration::from_secs(15));

    // When
    let mut home = home_in(cx, true, busy());

    // Then
    let daemon = home.daemon.clone();
    wait_for(&mut home.cx, "its terminal", |_| daemon.times_opened("se_4") == 1);
}

#[test]
fn given_click_on_a_notification_long_ago_when_the_daemon_tells_what_runs_then_nobody_goes_to_the_agent() {
    // Given
    let mut cx = application();
    cx.update(|cx| answer_notification("ag_3", cx));
    cx.advance_clock(Duration::from_secs(31));

    // When
    let mut home = home_in(cx, true, busy());

    // Then
    let daemon = home.daemon.clone();
    wait_for(&mut home.cx, "the terminal from last time", |_| daemon.times_opened("se_1") == 1);
    home.cx.run_until_parked();
    assert_eq!(daemon.times_opened("se_4"), 0);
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
    same["agents"][0]["status"]["since"] = json!(kw_gui::store::now() - 5);

    // When
    home.learns(same);
    let after_the_same = home.signs.borrow().len();
    home.learns(asking(value));

    // Then
    assert_eq!((after_the_same, home.signs.borrow().len()), (before, before + 1));
}

#[test]
fn given_window_in_front_when_an_agent_asks_then_nothing_is_told_until_the_window_is_closed() {
    // Given
    let before = busy();
    let mut home = home(true, before.clone());
    home.comes_to_front();
    home.learns(asking(before.clone()));
    home.passes();
    let in_front = home.told();

    // When
    home.close();
    let mut later = asking(before);
    later["agents"][0]["status"]["since"] = json!(kw_gui::store::now() + 5);
    home.learns(later);
    home.passes();

    // Then
    assert_eq!((in_front, home.told()), (vec![], vec!["ag_1?".to_owned()]));
}

#[test]
fn given_agent_that_was_told_about_when_the_window_comes_back_in_front_then_it_is_taken_back() {
    // Given
    let before = busy();
    let mut home = home(true, before.clone());
    home.close();
    home.learns(asking(before));
    home.passes();
    let told = home.told();

    // When
    home.errand(Errand::Show);
    wait_for(&mut home.cx, "the window", |cx| cx.update(|cx| cx.windows().len()) == 1);
    home.comes_to_front();

    // Then
    assert_eq!(told, ["ag_1?"]);
    assert_eq!(home.heard.borrow().last(), Some(&Notice::TakeBack("ag_1?".into())));
}

#[test]
fn given_window_that_was_moved_when_it_comes_back_then_it_is_where_it_was() {
    // Given
    let mut home = home(true, busy());
    let place = kw_core::ui::Bounds { x: 40, y: 50, width: 900, height: 700 };
    home.changes(|store, _| store.ui.bounds = Some(place));
    home.close();

    // When
    home.errand(Errand::Show);
    home.cx.run_until_parked();

    // Then
    let window = home.windows()[0];
    let bounds = home.cx.update_window(window, |_, window, _| window.bounds()).unwrap();
    assert_eq!(bounds, Bounds { origin: point(px(40.0), px(50.0)), size: size(px(900.0), px(700.0)) });
}

#[test]
fn given_window_that_is_being_opened_when_clicking_again_then_it_goes_to_the_last_agent() {
    // Given
    let mut home = home(true, busy());
    home.close();

    // When
    home.cx.update(|cx| {
        run_errand(Errand::Show, cx);
        run_errand(Errand::Agent(AgentId::new("ag_3")), cx);
        run_errand(Errand::Show, cx);
    });

    // Then
    let daemon = home.daemon.clone();
    wait_for(&mut home.cx, "its terminal", |_| daemon.times_opened("se_4") == 1);
    assert_eq!(home.windows().len(), 1);
}

#[rstest]
#[case::somebody_waits(json!({"needs_you": "question"}), json!("working"), Some((NodeState::NeedsYou, 1)))]
#[case::one_has_failed(json!({"done": "failed"}), json!("idle"), Some((NodeState::Failed, 1)))]
#[case::one_works(json!("working"), json!({"done": "failed"}), Some((NodeState::Working, 1)))]
fn given_agents_when_looking_at_the_icon_then_it_shows_what_matters_most(
    #[case] first: Value,
    #[case] second: Value,
    #[case] expected: Option<(NodeState, usize)>,
) {
    // Given
    let mut value = busy();
    value["agents"][0]["status"]["activity"] = first;
    value["agents"][1]["status"]["activity"] = second;

    // When
    let home = home(true, value);

    // Then
    assert_eq!(home.sign().sign, expected);
}

#[test]
fn given_agents_of_a_run_that_want_a_decision_when_looking_at_the_icon_then_it_counts_with_those_that_ask() {
    // Given
    let mut value = busy();
    let decision = json!({
        "id": "dec_1", "run": "run_1", "task": "task_1", "question": "Which database?", "options": ["SQLite"],
        "answer": null, "asked_at": kw_gui::store::now(), "answered_at": null,
    });
    value["teams"] = json!({"runs": [], "tasks": [], "workers": [], "decisions": [decision], "unread": []});

    // When
    let home = home(true, value);

    // Then
    assert_eq!(home.sign().sign, Some((NodeState::NeedsYou, 2)));
    assert_eq!(home.sign().parts[0].rows, [("Which database?".to_owned(), Errand::Decision(DecisionId::new("dec_1")))]);
}

fn looks(request: &Request) -> bool {
    matches!(request, Request::SaveUi { .. })
}

#[test]
fn given_closed_window_when_the_application_ends_then_the_daemon_still_gets_what_was_changed_last() {
    // Given
    let mut home = home(true, busy());
    home.close();
    home.changes(|store, cx| {
        store.ui.sidebar_width = Some(333);
        store.save(cx);
    });
    let before = home.daemon.count(looks);

    // When
    home.cx.update(|cx| cx.shutdown());

    // Then
    assert_eq!(home.daemon.count(looks), before + 1);
}

#[test]
fn given_closed_window_when_the_icon_is_turned_off_in_the_file_then_the_application_ends() {
    // Given
    let mut home = home(true, busy());
    home.close();
    let before = home.has_ended();

    // When
    home.finds(json!({"window": {"menu_bar": false}}));

    // Then
    assert_eq!((before, home.has_ended()), (false, true));
    assert_eq!(home.signs.borrow().last(), Some(&None));
}

#[test]
fn given_icon_that_is_off_when_starting_then_none_is_ever_drawn() {
    // Given
    let mut value = busy();
    value["settings"] = json!({"settings": {"window": {"menu_bar": false}}, "is_readable": true});

    // When
    let home = home(true, value);

    // Then
    assert!(home.signs.borrow().is_empty());
}

#[test]
fn given_large_text_when_it_is_taken_back_without_a_window_then_the_next_window_has_the_usual_size() {
    // Given
    let mut home = home(true, busy());
    let usual = home.cx.update(|cx| cx.global::<Theme>().font_size);
    home.finds(json!({"text": 150}));
    let large = home.cx.update(|cx| cx.global::<Theme>().font_size);
    home.close();

    // When
    home.finds(json!({}));
    home.errand(Errand::Show);
    home.cx.run_until_parked();

    // Then
    assert!(large > usual);
    assert_eq!(home.cx.update(|cx| cx.global::<Theme>().font_size), usual);
}

#[test]
fn given_unsaved_text_the_daemon_does_not_take_when_closing_and_quitting_then_only_quitting_asks() {
    // Given
    let mut home = home(true, busy());
    let answer = |request: &Request| looks(request).then(|| Err(Failure::new(FailureKind::Unavailable, "no")));
    *home.daemon.answer.lock().unwrap() = Some(Arc::new(answer));
    home.changes(|store, cx| {
        store.ui.messages.insert(WorkspaceId::new("ws_2"), "half a message".into());
        store.save(cx);
    });
    home.close();

    // When
    home.errand(Errand::Quit);
    home.cx.run_until_parked();

    // Then
    assert_eq!((home.has_ended(), home.windows().len()), (false, 1));
}

/// As the button of the window does.
fn may_close(home: &mut Home) -> (bool, bool) {
    let window = home.windows()[0].downcast::<Root>().unwrap();
    let ask = |root: &mut Root, window: &mut Window, cx: &mut Context<Root>| {
        let shell = root.view().clone().downcast::<Shell>().unwrap();
        shell.update(cx, |shell, cx| (shell.may_close(window, cx), shell.is_asking()))
    };
    home.cx.update(|cx| window.update(cx, ask)).unwrap()
}

#[rstest]
#[case::with_icon(true, (true, false))]
#[case::without_icon(false, (false, true))]
fn given_unsaved_text_the_daemon_does_not_take_when_closing_the_window_then_it_asks_only_without_an_icon(
    #[case] has_menu_bar: bool,
    #[case] expected: (bool, bool),
) {
    // Given
    let mut home = home(has_menu_bar, busy());
    home.cx.run_until_parked();
    let answer = |request: &Request| looks(request).then(|| Err(Failure::new(FailureKind::Unavailable, "no")));
    *home.daemon.answer.lock().unwrap() = Some(Arc::new(answer));
    home.changes(|store, cx| {
        store.ui.messages.insert(WorkspaceId::new("ws_2"), "half a message".into());
        store.save(cx);
    });

    // When
    let answer = may_close(&mut home);

    // Then
    assert_eq!(answer, expected);
}

#[test]
fn given_dialog_when_choosing_to_quit_in_the_icon_then_the_application_ends() {
    // Given
    let mut home = home(true, busy());
    let window = home.windows()[0];
    home.comes_to_front();
    home.cx.update_window(window, |_, window, cx| window.dispatch_action(Box::new(ShowKeys), cx)).unwrap();
    home.cx.run_until_parked();
    let before = may_close(&mut home);

    // When
    home.errand(Errand::Quit);

    // Then
    assert_eq!((before, home.has_ended()), ((true, true), true));
}

/// How many keys start a new terminal now that have a Y in them.
fn own_keys(home: &mut Home) -> usize {
    home.cx.update(|cx| {
        let keys = cx.key_bindings();
        let keys = keys.borrow();
        let is_own = |key: &&KeyBinding| key.keystrokes().iter().any(|stroke| stroke.key() == "y");
        keys.bindings_for_action(&NewTerminal).filter(is_own).count()
    })
}

#[test]
fn given_own_keys_when_they_are_taken_back_without_a_window_then_the_next_window_has_the_usual_ones() {
    // Given
    let mut home = home(true, busy());
    home.finds(json!({"keys": {"new_terminal": ["ctrl+alt+y"]}}));
    let before = own_keys(&mut home);
    home.close();

    // When
    home.finds(json!({}));
    home.errand(Errand::Show);
    home.cx.run_until_parked();

    // Then
    assert_eq!((before, own_keys(&mut home)), (1, 0));
}

#[test]
fn given_daemon_that_does_not_know_the_icon_when_turning_it_off_then_the_user_hears_why_it_stays() {
    // Given
    let mut home = home(true, busy());
    let heard = Rc::<RefCell<Vec<String>>>::default();
    let ear = heard.clone();
    home.cx.update(|cx| {
        let on_trouble =
            move |_, trouble: &Trouble, _: &mut gpui::App| ear.borrow_mut().push(trouble.0.message.clone());
        cx.subscribe(&store(cx).unwrap(), on_trouble).detach();
    });
    let keeps = |request: &Request| {
        let is_change = matches!(request, Request::ChangeSettings { .. });
        is_change.then(|| Ok(Reply::Settings(Box::default())))
    };
    *home.daemon.answer.lock().unwrap() = Some(Arc::new(keeps));

    // When
    home.changes(|store, cx| store.change_settings(|settings| settings.window.menu_bar = false, cx));
    wait_for(&mut home.cx, "the reason", |_| !heard.borrow().is_empty());

    // Then
    assert!(heard.borrow()[0].contains("from an earlier version"));
    assert!(home.cx.update(|cx| store(cx).unwrap().read(cx).settings.window.menu_bar));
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
