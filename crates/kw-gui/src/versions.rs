//! New versions of killerwhale, and a daemon that is still an old one.

use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Context, Div, Global, InteractiveElement, IntoElement, ParentElement, StatefulInteractiveElement, Styled, Window,
    div,
};
use kw_app::api::Reply;
use kw_core::graph::NodeState;
use kw_core::release::{newest, read};
use kw_core::session::Session;

use crate::dialogs::Modal;
use crate::link::off_thread;
use crate::shell::Shell;
use crate::store::{Connection, Store, now};
use crate::theme::{self, Palette, dp};
use crate::web;

/// This one, and that of the `kw` beside it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

const RELEASES: &str = "https://api.github.com/repos/devgyurak/killerwhale/releases?per_page=30";
const LARGEST: usize = 4 * 1024 * 1024;
/// How often somebody looks whether it is time to ask. A computer that slept does not have to catch up.
const LOOK: Duration = Duration::from_secs(60 * 60);
/// Without a network it is tried again after an hour, and then less and less often.
const LONGEST_PAUSE: Duration = Duration::from_secs(24 * 60 * 60);

type Ask = dyn Fn() -> Option<Vec<u8>> + Send + Sync;

/// Asks for the list of releases. Blocks. Without one of these, as in tests, nobody is asked.
#[derive(Clone)]
pub struct Releases(pub Arc<Ask>);

impl Global for Releases {}

pub fn from_github() -> Releases {
    Releases(Arc::new(|| web::fetch(RELEASES, LARGEST)))
}

fn page(version: &str) -> String {
    format!("https://github.com/devgyurak/killerwhale/releases/tag/v{version}")
}

impl Store {
    /// Asks at most once a day, as long as the user wants to hear about new versions.
    pub(crate) fn follow_versions(&self, cx: &mut Context<Self>) {
        let Some(releases) = cx.try_global::<Releases>().cloned() else { return };
        cx.spawn(async move |store, cx| {
            let mut pause = LOOK;
            loop {
                let is_due =
                    store.update(cx, |store, _| store.settings.window.new_versions && store.ui.versions.is_due(now()));
                // An error means that the application ends.
                let Ok(is_due) = is_due else { return };
                let mut wait = LOOK;
                if is_due {
                    let ask = releases.0.clone();
                    let answer = off_thread(move || ask().and_then(|answer| read(&answer))).recv().await.ok().flatten();
                    if let Some(released) = answer {
                        // The next look finds out when the application ends.
                        let _ = store.update(cx, |store, cx| {
                            store.ui.versions.asked_at = now();
                            store.ui.versions.newest = newest(VERSION, &released);
                            store.save(cx);
                        });
                        pause = LOOK;
                    } else {
                        wait = pause;
                        pause = (pause * 2).min(LONGEST_PAUSE);
                    }
                }
                cx.background_executor().timer(wait).await;
            }
        })
        .detach();
    }

    /// The version of the daemon, when it is not that of this window. It goes on after an update, because it has the
    /// terminals.
    pub fn other_daemon(&self) -> Option<String> {
        let version = self.backend().daemon_version().filter(|_| self.connection == Connection::Live)?;
        (version != VERSION).then_some(version)
    }

    /// Terminals in which a program runs, and what each is called.
    fn running(&self) -> Vec<String> {
        let name = |session: &Session| {
            let agent =
                self.state.agents.iter().find(|agent| agent.session.as_ref() == Some(&session.id) && agent.is_alive());
            let title = crate::panes::title(session);
            agent.map_or(title, |agent| format!("{} ({})", self.label(agent), agent.kind.label()))
        };
        self.state.sessions.iter().filter(|session| session.is_running()).map(name).collect()
    }
}

/// Terminals the question names.
const MOST_NAMED: usize = 8;

impl Shell {
    /// In the status bar, until the user has it or does not want to hear about it.
    pub(crate) fn new_version(&self, cx: &Context<Self>) -> Option<Div> {
        let store = self.store.read(cx);
        let version = store.ui.versions.news(VERSION).filter(|_| store.settings.window.new_versions)?.to_owned();
        let palette = Palette::get(cx);
        let (address, dismissed) = (page(&version), version.clone());
        let tip = |text: &'static str| {
            move |window: &mut Window, cx: &mut gpui::App| gpui_component::tooltip::Tooltip::new(text).build(window, cx)
        };
        let open = div().id("new-version").cursor_pointer().hover(|style| style.text_color(palette.text));
        let open = open.tooltip(tip("Open the page of the release")).child(format!("Version {version} is out"));
        let close = div().id("new-version-dismiss").cursor_pointer().hover(|style| style.text_color(palette.text));
        let close = close.tooltip(tip("Do not tell about this version again")).child("\u{2715}");
        let close = close.on_click(cx.listener(move |shell, _, _, cx| {
            shell.store.update(cx, |store, cx| {
                store.ui.versions.dismissed = Some(dismissed.clone());
                store.save(cx);
            });
        }));
        let item = div().flex().flex_none().items_center().gap(dp(6.0));
        Some(item.child(open.on_click(move |_, _, cx| cx.open_url(&address))).child(close))
    }

    pub(crate) fn daemon_question(&self, cx: &Context<Self>) -> Option<Div> {
        let store = self.store.read(cx);
        let version = store.other_daemon().filter(|version| store.put_off.as_ref() != Some(version))?;
        let known =
            if version.is_empty() { "from another version".to_owned() } else { format!("still version {version}") };
        let text = format!(
            "The daemon with your terminals is {known}, and this window is {VERSION}. What is new may not work before the daemon starts again."
        );
        let later = Self::answer("daemon-later", "Later", cx, move |shell, _, cx| {
            shell.store.update(cx, |store, _| store.put_off = Some(version.clone()));
        });
        let restart = Self::answer("daemon-restart", "Restart it\u{2026}", cx, |shell, window, cx| {
            shell.ask_plain(Modal::Renew { is_busy: false, error: None }, window, cx);
        });
        Some(Self::strip(NodeState::Unknown, text.into(), cx).child(later).child(restart))
    }

    pub(crate) fn renew_sheet(&self, is_busy: bool, error: Option<&str>, cx: &Context<Self>) -> gpui::AnyElement {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let running = store.running();
        let text = match (store.connection == Connection::Live, running.len()) {
            (false, _) => {
                "The daemon does not answer, so nobody can tell what runs in its terminals. Whatever does would end."
            }
            (true, 0) => "Nothing runs in its terminals now.",
            (true, _) => {
                "This ends what runs in these terminals. They come back with their old output and a new shell, and agents that can go on with their conversation do. Anything else that runs there is lost."
            }
        };
        let more = running.len().saturating_sub(MOST_NAMED);
        let names = running.into_iter().take(MOST_NAMED).map(|name| div().truncate().child(name));
        let names = div().flex().flex_col().gap(dp(2.0)).text_size(theme::SMALL).children(names);
        let names = names.children((more > 0).then(|| format!("and {more} more")));
        let accept = if is_busy { "Starting\u{2026}" } else { "Restart the daemon" };
        let hint = div().flex_1().text_size(theme::SMALL).text_color(palette.faint).child("Tab, then Enter");
        let cancel = self.button("cancel", "Cancel", false, cx);
        let accept = self.button("accept", accept, self.is_chosen && !is_busy, cx);
        let buttons = div().flex().items_center().gap(dp(8.0)).pt(dp(6.0)).child(hint);
        let buttons = buttons
            .child(cancel.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx))))
            .child(accept.on_click(cx.listener(|shell, _, window, cx| shell.accept(window, cx))));
        Self::sheet("Restart the daemon?")
            .child(div().text_color(palette.dim).child(text))
            .child(names)
            .children(Self::problem(error, palette))
            .child(buttons)
            .into_any_element()
    }

    /// The user has read what ends. What has begun since then is shown there, too.
    pub(crate) fn renew_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Renew { is_busy, error }) = &mut self.modal else { return };
        (*is_busy, *error) = (true, None);
        let is_known = self.store.read(cx).connection == Connection::Live;
        // With nothing to end the daemon looks again itself, and refuses when something has begun.
        let ends_all = !is_known || !self.store.read(cx).running().is_empty();
        self.store.update(cx, |store, _| store.save_now());
        self.run_modal_with(
            move |backend| backend.restart_daemon(ends_all).map(|()| Reply::Done),
            window,
            cx,
            |_, _, _, _, _| {},
        );
        cx.notify();
    }
}
