//! The application around its window. On macOS it stays while the window is closed, because the agents go on.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Entity, Global, Task, TitlebarOptions, WeakEntity, WindowBounds,
    WindowOptions, point, px, size,
};
use gpui_component::Root;
use kw_core::ui::Bounds as WindowPlace;

use crate::ghostty::{Places, Settings};
use crate::glance::{Errand, Glance};
use crate::languages::Starter;
use crate::link::Shared;
use crate::motion;
use crate::news;
use crate::shell::Shell;
use crate::store::{Connection, Store};
use crate::theme::Palette;

/// What a window needs, and the icon.
#[derive(Clone)]
pub struct House {
    pub places: Places,
    pub starter: Arc<dyn Starter>,
    /// The system has a place for an icon that stays without a window.
    pub has_menu_bar: bool,
    /// With false nothing appears on the screen, for tests.
    pub is_shown: bool,
    /// Ends the application. Tests put something else here.
    pub quit: fn(&mut App),
}

enum Window {
    Closed,
    /// With what the user wants to see in it.
    Opening(Errand),
    Open(AnyWindowHandle, WeakEntity<Shell>),
}

struct Household {
    house: House,
    store: Entity<Store>,
    window: Window,
    /// The daemon has told once what the user has chosen. An icon before that could be one they do not want.
    is_known: bool,
    /// What the icon shows. None while there is none.
    glance: Option<Glance>,
}

impl Global for Household {}

type Painter = dyn Fn(Option<&Glance>, &mut App);

/// Draws the icon in the menu bar, or takes it away. Tests put something else here.
#[derive(Clone)]
pub struct Sign(pub std::rc::Rc<Painter>);

impl Global for Sign {}

/// The window comes back where it was, if there is still a screen.
fn place(last: Option<WindowPlace>, cx: &App) -> WindowBounds {
    #[expect(clippy::cast_precision_loss, reason = "places on a screen are small")]
    let last = last.map(|b| Bounds {
        origin: point(px(b.x as f32), px(b.y as f32)),
        size: size(px((b.width as f32).max(640.0)), px((b.height as f32).max(400.0))),
    });
    let is_visible = |bounds: &Bounds<_>| cx.displays().iter().any(|display| display.bounds().intersects(bounds));
    match last.filter(is_visible) {
        Some(bounds) => WindowBounds::Windowed(bounds),
        None => WindowBounds::centered(None, size(px(1280.0), px(800.0)), cx),
    }
}

/// Follows the daemon from now on, and opens the window where it was last.
pub fn move_in(daemon: Shared, house: House, last: Option<WindowPlace>, cx: &mut App) {
    #[cfg(target_os = "macos")]
    if house.has_menu_bar && !cx.has_global::<Sign>() {
        crate::menu_bar::install(cx);
    }
    let store = cx.new(|cx| Store::new(daemon, cx));
    cx.observe(&store, |_, cx| {
        draw_sign(cx);
        if let Some(errand) = clicked(cx) {
            // The window has yet to take the same news.
            cx.defer(|cx| run_errand(errand, cx));
        }
    })
    .detach();
    // Tests start without a screen.
    if house.is_shown {
        crate::screen::follow(store.clone(), cx);
    }
    cx.on_window_closed(|cx, closed| {
        let household = cx.global_mut::<Household>();
        if !matches!(&household.window, Window::Open(window, _) if window.window_id() == closed) {
            return;
        }
        household.window = Window::Closed;
        if !stays(cx) {
            quit(cx);
        }
    })
    .detach();
    let kept = store.clone();
    // The window that would do it may be closed.
    cx.on_app_quit(move |cx| {
        kept.update(cx, |store, _| store.save_now());
        std::future::ready(())
    })
    .detach();
    cx.set_global(Household { house, store, window: Window::Closed, is_known: false, glance: None });
    open(Errand::Show, last, cx);
    draw_sign(cx);
}

pub(crate) fn quit(cx: &mut App) {
    match cx.try_global::<Household>().map(|household| household.house.quit) {
        Some(quit) => quit(cx),
        None => cx.quit(),
    }
}

/// The window is closed. Whatever would be lost is asked about in a new one.
fn leave(cx: &mut App) {
    let store = cx.global::<Household>().store.clone();
    if store.update(cx, |store, _| store.would_lose()) {
        let last = store.read(cx).ui.bounds;
        open(Errand::Quit, last, cx);
    } else {
        quit(cx);
    }
}

/// Does the application go on without its window? Only with an icon to come back with.
pub(crate) fn stays(cx: &App) -> bool {
    let Some(household) = cx.try_global::<Household>() else { return false };
    household.house.has_menu_bar && household.is_known && household.store.read(cx).settings.window.menu_bar
}

/// What every window shows.
pub fn store(cx: &App) -> Option<Entity<Store>> {
    cx.try_global::<Household>().map(|household| household.store.clone())
}

fn draw_sign(cx: &mut App) {
    if cx.global::<Household>().store.read(cx).connection == Connection::Live {
        cx.global_mut::<Household>().is_known = true;
    }
    let household = cx.global::<Household>();
    let glance = stays(cx).then(|| Glance::of(household.store.read(cx)));
    if glance == household.glance {
        return;
    }
    // Nobody could see or end an application that has neither.
    let is_alone = glance.is_none() && matches!(household.window, Window::Closed);
    cx.global_mut::<Household>().glance.clone_from(&glance);
    if let Some(sign) = cx.try_global::<Sign>().cloned() {
        (sign.0)(glance.as_ref(), cx);
    }
    if is_alone {
        leave(cx);
    }
}

/// After this time the user does something else, and a window that comes to the front would only be in the way.
const LONGEST_CLICK: Duration = Duration::from_secs(30);

struct Click {
    tag: String,
    /// Forgets this click, and only this one: a newer one has its own.
    _end: Task<()>,
}

/// The last click on a notification, until it is known what that was about.
#[derive(Default)]
struct Clicked(Option<Click>);

impl Global for Clicked {}

/// The user has clicked on a notification. That also starts the application, long before the daemon has told anything.
pub fn answer_notification(tag: &str, cx: &mut App) {
    let end = cx.spawn(async move |cx| {
        cx.background_executor().timer(LONGEST_CLICK).await;
        cx.update(|cx| cx.default_global::<Clicked>().0 = None);
    });
    cx.default_global::<Clicked>().0 = Some(Click { tag: tag.to_owned(), _end: end });
    // Until it is known, the window is all there is to show.
    let errand = clicked(cx).unwrap_or(Errand::Show);
    run_errand(errand, cx);
}

/// What the user has clicked on, once. None also while it is too early to know.
fn clicked(cx: &mut App) -> Option<Errand> {
    let store = cx.try_global::<Household>()?.store.clone();
    let is_early = store.read(cx).connection == Connection::Opening || !store.read(cx).is_ready();
    let click = if is_early { None } else { cx.default_global::<Clicked>().0.take() }?;
    Some(news::errand(&click.tag, &store.read(cx).state))
}

/// Does what the user has clicked on outside of the window, which is opened again for it.
pub fn run_errand(errand: Errand, cx: &mut App) {
    let Some(household) = cx.try_global::<Household>() else {
        // Somebody was faster than the first window.
        if errand == Errand::Quit {
            cx.quit();
        }
        return;
    };
    let is_shown = household.house.is_shown;
    match &household.window {
        Window::Closed if errand == Errand::Quit => leave(cx),
        Window::Closed => {
            let last = household.store.read(cx).ui.bounds;
            open(errand, last, cx);
        }
        // It comes anyway, and still goes to what was chosen before.
        Window::Opening(_) if errand == Errand::Show => {}
        // The newest click counts.
        Window::Opening(_) => cx.global_mut::<Household>().window = Window::Opening(errand),
        Window::Open(window, shell) => {
            let (window, shell) = (*window, shell.clone());
            // Fails when the window is being closed. Then there is nothing to come back to.
            let _ =
                window.update(cx, |_, window, cx| shell.update(cx, |shell, cx| shell.run_errand(&errand, window, cx)));
            if is_shown {
                cx.activate(true);
            }
        }
    }
}

fn open(errand: Errand, last: Option<WindowPlace>, cx: &mut App) {
    let bounds = place(last, cx);
    let household = cx.global_mut::<Household>();
    household.window = Window::Opening(errand);
    let (house, store) = (household.house.clone(), household.store.clone());
    let is_shown = house.is_shown;
    let options = WindowOptions {
        window_bounds: Some(bounds),
        window_min_size: Some(size(px(640.0), px(400.0))),
        app_id: Some("killerwhale".to_owned()),
        focus: is_shown,
        show: is_shown,
        titlebar: Some(TitlebarOptions {
            title: Some("killerwhale".into()),
            appears_transparent: true,
            traffic_light_position: Some(point(px(12.0), px(10.0))),
        }),
        ..WindowOptions::default()
    };
    let opened = cx.open_window(options, move |window, cx| {
        let is_dark = Palette::of(window.appearance()).is_dark;
        let settings = Settings::load(&house.places, is_dark);
        let shell = cx.new(|cx| {
            let mut shell = Shell::new(store.clone(), settings, house.starter, window, cx);
            shell.follow_ghostty(house.places, cx);
            shell.follow_menus(cx);
            shell.follow_motion(motion::is_unwanted, cx);
            shell
        });
        let open = Window::Open(window.window_handle(), shell.downgrade());
        let before = std::mem::replace(&mut cx.global_mut::<Household>().window, open);
        // A window that is not the first finds everything there already, and would wait for the next change to show it.
        store.update(cx, |_, cx| cx.notify());
        if let Window::Opening(errand) = before
            && errand != Errand::Show
        {
            window.defer(cx, |_, cx| cx.defer(|cx| run_errand(errand, cx)));
        }
        cx.new(|cx| Root::new(shell, window, cx))
    });
    cx.spawn(async move |cx| {
        if let Err(error) = opened.await {
            eprintln!("killerwhale: cannot open a window: {error}");
            cx.update(|cx| cx.quit());
        }
    })
    .detach();
    if is_shown {
        cx.activate(true);
    }
}
