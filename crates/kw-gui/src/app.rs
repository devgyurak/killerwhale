//! Starts the application.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use crate::assets::Assets;
use crate::faces::from_github;
use crate::ghostty::{Places, Settings};
use crate::languages::Installed;
use crate::link::{Backend, Daemon};
use crate::motion;
use crate::shell::{Quit, Shell};
use crate::shortcuts;
use crate::store::Store;
use crate::theme::Palette;
use gpui::{App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, WindowingRequest, point, px, size};
use gpui_component::Root;
use kw_agents::LoginShell;
use kw_app::api::{Reply, Request};
use kw_core::ui::Ui;
use kw_ipc::Endpoint;

/// The window opens after this time also when the daemon does not answer.
const LONGEST_LOOK: Duration = Duration::from_secs(3);

/// Beside us in a package and in a build folder.
fn kw_program() -> PathBuf {
    let beside = std::env::current_exe().ok().and_then(|own| Some(own.parent()?.join("kw")));
    beside.filter(|path| path.exists()).unwrap_or_else(|| "kw".into())
}

/// The window comes back where it was, if there is still a screen.
fn place(ui: &Ui, cx: &App) -> WindowBounds {
    #[expect(clippy::cast_precision_loss, reason = "places on a screen are small")]
    let last = ui.bounds.map(|b| Bounds {
        origin: point(px(b.x as f32), px(b.y as f32)),
        size: size(px((b.width as f32).max(640.0)), px((b.height as f32).max(400.0))),
    });
    let is_visible = |bounds: &Bounds<_>| cx.displays().iter().any(|display| display.bounds().intersects(bounds));
    match last.filter(is_visible) {
        Some(bounds) => WindowBounds::Windowed(bounds),
        None => WindowBounds::centered(None, size(px(1280.0), px(800.0)), cx),
    }
}

/// How the window looked last. The daemon keeps that and may have to be started first, so this waits.
fn last_look(daemon: &Arc<Daemon>, cx: &App) -> async_channel::Receiver<Ui> {
    let (tell, told) = async_channel::bounded(2);
    let (daemon, too_late) = (daemon.clone(), tell.clone());
    std::thread::spawn(move || {
        let ui = match daemon.request_starting(&Request::Ui) {
            Ok(Reply::Ui(ui)) => *ui,
            // The window says itself what is wrong with the daemon.
            _ => Ui::default(),
        };
        // Nobody waits any more after a while.
        let _ = tell.send_blocking(ui);
    });
    let executor = cx.background_executor().clone();
    let wait = executor.timer(LONGEST_LOOK);
    executor
        .spawn(async move {
            wait.await;
            // Nobody waits any more when the daemon was faster.
            let _ = too_late.send(Ui::default()).await;
        })
        .detach();
    told
}

/// How long the input method gets before there is a window. GPUI greets it when the application starts. When a window has
/// the focus before that is done, GPUI asks too early, takes the refusal for a crash of the input method, and never talks
/// to it again: nobody could type Korean, Chinese or Japanese. Only X11 is like this.
const GREETING: Duration = Duration::from_millis(300);

fn greets_input_method(modifiers: Option<&str>, has_wayland: bool) -> bool {
    let name = modifiers.and_then(|modifiers| modifiers.split('@').find_map(|part| part.strip_prefix("im=")));
    cfg!(target_os = "linux") && !has_wayland && name.is_some_and(|name| !name.is_empty() && name != "none")
}

fn open(daemon: Arc<Daemon>, places: Places, is_shown: bool, cx: &mut App) {
    gpui_component::init(cx);
    cx.set_app_identity("dev.killerwhale", "killerwhale");
    shortcuts::install(cx);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_window_closed(|cx, _| cx.quit()).detach();
    cx.set_global(from_github(daemon.endpoint.home().join("avatars")));
    let last = last_look(&daemon, cx);
    let is_set = |name| std::env::var_os(name).is_some_and(|value| !value.is_empty());
    let greets = greets_input_method(std::env::var("XMODIFIERS").ok().as_deref(), is_set("WAYLAND_DISPLAY"));
    let greeting = greets.then(|| cx.background_executor().timer(GREETING));
    cx.spawn(async move |cx| {
        let ui = last.recv().await.unwrap_or_default();
        if let Some(greeting) = greeting {
            greeting.await;
        }
        cx.update(|cx| open_window(daemon, places, &ui, is_shown, cx));
    })
    .detach();
}

fn open_window(daemon: Arc<dyn Backend>, places: Places, ui: &Ui, is_shown: bool, cx: &mut App) {
    let options = WindowOptions {
        window_bounds: Some(place(ui, cx)),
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
    let starter = Arc::new(Installed::new(LoginShell::of_user()));
    let opened = cx.open_window(options, |window, cx| {
        let store = cx.new(|cx| Store::new(daemon, cx));
        let is_dark = Palette::of(window.appearance()).is_dark;
        let settings = Settings::load(&places, is_dark);
        let shell = cx.new(|cx| {
            let mut shell = Shell::new(store, settings, starter, window, cx);
            shell.follow_ghostty(places, cx);
            shell.follow_menus(cx);
            shell.follow_motion(motion::is_unwanted, cx);
            shell
        });
        let (handle, to) = (window.window_handle(), shell.downgrade());
        cx.on_system_notification_response(move |response, cx| {
            // The window may have been closed since.
            let _ = handle
                .update(cx, |_, window, cx| to.update(cx, |shell, cx| shell.answer_news(&response.tag, window, cx)));
        });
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

/// Runs until the user quits. With `is_shown` false nothing appears on the screen, for tests of all this. `then` runs once
/// the window is being opened. The error says why it cannot start.
pub fn run(is_shown: bool, then: impl FnOnce(&mut App) + 'static) -> Result<(), String> {
    let home = std::env::home_dir().filter(|home| home.is_absolute()).ok_or("there is no home folder")?;
    // The same as `kw`, or the two would use different daemons.
    let own = std::env::var_os("KILLERWHALE_HOME").filter(|own| !own.is_empty());
    let own = own.and_then(|own| std::path::absolute(own).ok());
    let endpoint = Endpoint::new(own.unwrap_or_else(|| home.join(".killerwhale")));
    let _only_window = match endpoint.lock_window() {
        Ok(Some(lock)) => lock,
        Ok(None) => return Err("its window is open already".to_owned()),
        Err(error) => return Err(format!("cannot use {}: {error}", endpoint.home().display())),
    };
    let daemon = Arc::new(Daemon { endpoint, program: kw_program() });
    let places = Places::of_user(&home, std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from));
    let application = gpui_platform::application().with_assets(Assets);
    let application = if is_shown { application } else { application.with_windowing(WindowingRequest::Headless) };
    application.run(move |cx| {
        open(daemon, places, is_shown, cx);
        then(cx);
    });
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::fcitx(Some("@im=fcitx"), false, true)]
    #[case::more_than_that(Some("@sch=x@im=ibus"), false, true)]
    #[case::nothing_set(None, false, false)]
    #[case::no_method(Some("@im=none"), false, false)]
    #[case::empty_name(Some("@im="), false, false)]
    #[case::wayland(Some("@im=fcitx"), true, false)]
    fn given_input_method_of_x11_when_starting_then_only_that_gets_time_before_the_window(
        #[case] modifiers: Option<&str>,
        #[case] has_wayland: bool,
        #[case] expected: bool,
    ) {
        // Given
        let environment = (modifiers, has_wayland);

        // When
        let greets = greets_input_method(environment.0, environment.1);

        // Then
        assert_eq!(greets, expected);
    }
}
