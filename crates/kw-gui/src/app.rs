//! Starts the application.

use std::path::PathBuf;
use std::sync::Arc;

use crate::ghostty::{Places, Settings};
use crate::languages::Installed;
use crate::link::{Backend, Daemon};
use crate::shell::{Quit, Shell, bindings};
use crate::store::Store;
use gpui::{App, AppContext, Bounds, TitlebarOptions, WindowBounds, WindowOptions, WindowingRequest, point, px, size};
use gpui_component::Root;
use kw_agents::LoginShell;
use kw_app::api::{Reply, Request};
use kw_core::ui::Ui;
use kw_ipc::Endpoint;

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

fn open(daemon: Arc<dyn Backend>, settings: Settings, is_shown: bool, cx: &mut App) {
    gpui_component::init(cx);
    cx.set_app_identity("dev.killerwhale", "killerwhale");
    cx.bind_keys(bindings());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_window_closed(|cx, _| cx.quit()).detach();
    let ui = match daemon.request(Request::Ui) {
        Ok(Reply::Ui(ui)) => *ui,
        _ => Ui::default(),
    };
    let options = WindowOptions {
        window_bounds: Some(place(&ui, cx)),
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
        let shell = cx.new(|cx| Shell::new(store, settings, starter, window, cx));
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
pub fn run(is_shown: bool, then: impl FnOnce(&mut App) + 'static) -> Result<(), &'static str> {
    let home = std::env::home_dir().filter(|home| home.is_absolute()).ok_or("there is no home folder")?;
    // The same as `kw`, or the two would use different daemons.
    let own = std::env::var_os("KILLERWHALE_HOME").filter(|own| !own.is_empty());
    let own = own.and_then(|own| std::path::absolute(own).ok());
    let endpoint = Endpoint::new(own.unwrap_or_else(|| home.join(".killerwhale")));
    let daemon = Arc::new(Daemon { endpoint, program: kw_program() });
    let places = Places::of_user(&home, std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from));
    let application = gpui_platform::application();
    let application = if is_shown { application } else { application.with_windowing(WindowingRequest::Headless) };
    application.run(move |cx| {
        let is_dark = crate::theme::Palette::of(cx.window_appearance()).is_dark;
        open(daemon, Settings::load(&places, is_dark), is_shown, cx);
        then(cx);
    });
    Ok(())
}
