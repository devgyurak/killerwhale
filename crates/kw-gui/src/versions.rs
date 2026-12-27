//! New versions of killerwhale, and a daemon that is still an old one.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Context, Div, Global, InteractiveElement, IntoElement, ParentElement, SharedString, StatefulInteractiveElement,
    Styled, Window, div,
};
use kw_app::api::Reply;
use kw_core::agent::Agent;
use kw_core::graph::NodeState;
use kw_core::id::{AgentId, SessionId};
use kw_core::release::{Source, is_after, newest, read};
use kw_core::session::Session;

use crate::dialogs::{Modal, NOTICED};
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
/// Until the daemon has told what the user has chosen.
const UNTIL_CONNECTED: Duration = Duration::from_secs(60);

/// What a restart would end: the terminals in which something runs, and the agent in each.
pub(crate) type Ends = Vec<(SessionId, Option<AgentId>)>;

type Ask = dyn Fn() -> Option<Vec<u8>> + Send + Sync;

/// Asks for the list of releases. Blocks. Without one of these, as in tests, nobody is asked.
#[derive(Clone)]
pub struct Releases(pub Arc<Ask>);

impl Global for Releases {}

pub fn from_github() -> Releases {
    Releases(Arc::new(|| web::fetch(RELEASES, LARGEST)))
}

/// What brings new versions to this computer. Without one, as in tests, nobody knows.
#[derive(Clone, Copy)]
pub struct Installed(pub Option<Source>);

impl Global for Installed {}

/// Which package manager brings the next version of this program. None for one that was unpacked or built by hand, and
/// for a package without our repository. `root` is `/`.
pub fn source(program: &Path, root: &Path) -> Option<Source> {
    let has = |path: &str| root.join(path).exists();
    if program.starts_with(root.join("Applications/killerwhale.app")) {
        let is_from_brew = has("opt/homebrew/Caskroom/killerwhale") || has("usr/local/Caskroom/killerwhale");
        return is_from_brew.then_some(Source::Homebrew);
    }
    if program.parent()? != root.join("usr/bin") {
        return None;
    }
    let repositories = [
        ("etc/apt/sources.list.d/killerwhale.sources", Source::Apt),
        ("etc/zypp/repos.d/killerwhale.repo", Source::Zypper),
        ("etc/yum.repos.d/killerwhale.repo", Source::Dnf),
    ];
    let known = repositories.into_iter().find(|(path, _)| has(path)).map(|(_, source)| source);
    known.or_else(|| {
        // Without such a folder there is no pacman.
        let packages = std::fs::read_dir(root.join("var/lib/pacman/local")).ok()?;
        let is_ours = |name: std::ffi::OsString| name.to_string_lossy().starts_with("killerwhale-bin-");
        packages.flatten().any(|package| is_ours(package.file_name())).then_some(Source::Aur)
    })
}

/// Whether our package is in the AUR. Until then somebody else could have put one there under its name.
const IN_THE_AUR: bool = false;

/// The notice, and what is told when the pointer is on it.
fn told(version: &str, source: Option<Source>) -> (String, String) {
    match source.filter(|source| IN_THE_AUR || *source != Source::Aur) {
        Some(source) => {
            (source.told(version), t!("{source}. A click opens the page of the release", source = source.command()))
        }
        None => (t!("Version {version} is out", version = version), t!("Open the page of the release").to_owned()),
    }
}

pub(crate) fn installed() -> Installed {
    Installed(std::env::current_exe().ok().and_then(|own| source(&own, Path::new("/"))))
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
                let look = store.update(cx, |store, _| {
                    (store.connection == Connection::Live, store.may_ask() && store.ui.versions.is_due(now()))
                });
                // An error means that the application ends.
                let Ok((is_live, is_due)) = look else { return };
                let mut wait = if is_live { LOOK } else { UNTIL_CONNECTED };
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

    /// Does the user want to hear about new versions? Not known from a file that cannot be read, or from an old daemon,
    /// which does not know the setting and forgets when somebody was asked.
    fn may_ask(&self) -> bool {
        let settings = &self.state.settings;
        let is_known = self.connection == Connection::Live && settings.is_readable && settings.problems.is_empty();
        is_known && self.settings.window.new_versions && self.other_daemon().is_none()
    }

    /// The version of the daemon, when it is not that of this window. It goes on after an update, because it has the
    /// terminals.
    pub fn other_daemon(&self) -> Option<String> {
        let version = self.backend().daemon_version().filter(|_| self.connection == Connection::Live)?;
        (version != VERSION).then_some(version)
    }

    /// Terminals in which a program runs, and their agents.
    fn running(&self) -> impl Iterator<Item = (&Session, Option<&Agent>)> {
        let agent = |session: &Session| {
            self.state.agents.iter().find(|agent| agent.session.as_ref() == Some(&session.id) && agent.is_alive())
        };
        self.state.sessions.iter().filter(|session| session.is_running()).map(move |session| (session, agent(session)))
    }

    /// None when the daemon does not answer.
    fn ends(&self) -> Option<Ends> {
        let ids =
            |(session, agent): (&Session, Option<&Agent>)| (session.id.clone(), agent.map(|agent| agent.id.clone()));
        (self.connection == Connection::Live).then(|| self.running().map(ids).collect())
    }

    fn named(&self) -> Vec<String> {
        let name = |(session, agent): (&Session, Option<&Agent>)| {
            let title = crate::panes::title(session);
            agent.map_or(title, |agent| format!("{} ({})", self.label(agent), agent.kind.label()))
        };
        self.running().map(name).collect()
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
        let source = cx.try_global::<Installed>().and_then(|installed| installed.0);
        let tip = |text: SharedString| {
            move |window: &mut Window, cx: &mut gpui::App| {
                gpui_component::tooltip::Tooltip::new(text.clone()).build(window, cx)
            }
        };
        let (text, hint) = told(&version, source);
        let open = div().id("new-version").cursor_pointer().hover(|style| style.text_color(palette.text));
        let open = open.tooltip(tip(hint.into())).child(text);
        let close = div().id("new-version-dismiss").cursor_pointer().hover(|style| style.text_color(palette.text));
        let close = close.tooltip(tip(t!("Do not tell about this version again").into())).child("\u{2715}");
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
        if is_after(&version, VERSION) {
            // Another start of this daemon would change nothing.
            let text = t!(
                "The daemon with your terminals is version {version}, and this window is still {window}. Quit killerwhale and open it again to have the new one. Your terminals go on.",
                version = version,
                window = VERSION
            );
            let later = Self::answer("daemon-later", t!("Later"), cx, move |shell, _, cx| {
                shell.store.update(cx, |store, _| store.put_off = Some(version.clone()));
            });
            return Some(Self::strip(NodeState::Unknown, text.into(), cx).child(later));
        }
        let text = if version.is_empty() {
            t!(
                "The daemon with your terminals is from another version, and this window is {window}. What is new may not work before the daemon starts again.",
                window = VERSION
            )
        } else {
            t!(
                "The daemon with your terminals is still version {version}, and this window is {window}. What is new may not work before the daemon starts again.",
                version = version,
                window = VERSION
            )
        };
        let later = Self::answer("daemon-later", t!("Later"), cx, move |shell, _, cx| {
            shell.store.update(cx, |store, _| store.put_off = Some(version.clone()));
        });
        let restart = Self::answer("daemon-restart", t!("Restart it\u{2026}"), cx, |shell, window, cx| {
            let seen = shell.store.read(cx).ends();
            shell.ask_plain(Modal::Renew { seen, is_busy: false, error: None }, window, cx);
        });
        Some(Self::strip(NodeState::Unknown, text.into(), cx).child(later).child(restart))
    }

    pub(crate) fn renew_sheet(&self, is_busy: bool, error: Option<&str>, cx: &Context<Self>) -> gpui::AnyElement {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let running = store.named();
        let text = match (store.connection == Connection::Live, running.len()) {
            (false, _) => {
                t!(
                    "The daemon does not answer, so nobody can tell what runs in its terminals. Whatever does would end."
                )
            }
            (true, 0) => t!("Nothing runs in its terminals now."),
            (true, _) => {
                t!(
                    "This ends what runs in these terminals. They come back with their old output and a new shell, and agents that can go on with their conversation do. Anything else that runs there is lost."
                )
            }
        };
        let more = running.len().saturating_sub(MOST_NAMED);
        let names = running.into_iter().take(MOST_NAMED).map(|name| div().truncate().child(name));
        let names = div().flex().flex_col().gap(dp(2.0)).text_size(theme::SMALL).children(names);
        let names = names.children((more > 0).then(|| t!("and {count} more", count = more)));
        let accept = if is_busy { t!("Starting\u{2026}") } else { t!("Restart the daemon") };
        let hint = div().flex_1().min_w_0().text_size(theme::SMALL).text_color(palette.faint);
        let hint = hint.child(t!("Tab, then Enter"));
        let cancel = self.button("cancel", t!("Cancel"), false, cx);
        let accept = self.button("accept", accept, self.is_chosen && !is_busy, cx);
        let buttons = div().flex().flex_wrap().justify_end().items_center().gap(dp(8.0)).pt(dp(6.0)).child(hint);
        let buttons = buttons
            .child(cancel.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx))))
            .child(accept.on_click(cx.listener(|shell, _, window, cx| shell.accept(window, cx))));
        Self::sheet(t!("Restart the daemon?"))
            .child(div().text_color(palette.dim).child(text))
            .child(names)
            .children(Self::problem(error, palette))
            .child(buttons)
            .into_any_element()
    }

    /// Whoever has agreed to end some terminals has not agreed to end others.
    pub(crate) fn follow_ends(&mut self, cx: &Context<Self>) {
        let ends = self.store.read(cx).ends();
        if let Some(Modal::Renew { seen, is_busy: false, .. }) = &mut self.modal
            && *seen != ends
        {
            *seen = ends;
            self.is_chosen = false;
            self.asked_at = cx.background_executor().now();
        }
    }

    /// The user has read what ends.
    pub(crate) fn renew_daemon(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let is_noticed = cx.background_executor().now().saturating_duration_since(self.asked_at) >= NOTICED;
        let Some(Modal::Renew { seen, is_busy, error }) = &mut self.modal else { return };
        if *is_busy || !is_noticed {
            return;
        }
        (*is_busy, *error) = (true, None);
        // With nothing to end the daemon looks again itself, and refuses when something has begun.
        let ends_all = seen.as_ref().is_none_or(|seen| !seen.is_empty());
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

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::by_hand(None, "Version 0.2.0 is out", "Open the page of the release")]
    #[case::brew(
        Some(Source::Homebrew),
        "Version 0.2.0 is out. Update with brew",
        "brew upgrade --cask killerwhale. A click opens the page of the release"
    )]
    #[case::arch_without_our_package_in_the_aur(
        Some(Source::Aur),
        "Version 0.2.0 is out",
        "Open the page of the release"
    )]
    fn given_new_version_when_telling_about_it_then_only_a_place_where_we_publish_is_named(
        #[case] source: Option<Source>,
        #[case] text: &str,
        #[case] hint: &str,
    ) {
        // Given
        let version = "0.2.0";

        // When
        let told = told(version, source);

        // Then
        assert_eq!(told, (text.to_owned(), hint.to_owned()));
    }
}
