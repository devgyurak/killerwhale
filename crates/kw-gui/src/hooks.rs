//! Lets agents report what they do, which most of them only do with hooks in their settings.
//!
//! The daemon adds them by itself unless the user has turned that off. Then nothing is changed without a click or Enter on
//! a button that names the file.

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, Context, Div, InteractiveElement, IntoElement, ParentElement, Pixels, StatefulInteractiveElement,
    Styled, Window, div,
};
use kw_app::api::{Reply, Request};
use kw_core::agent::{AgentHooks, AgentKind, HookState, HookWord};
use kw_core::graph::NodeState;

use crate::assets::{icon, icon_of};
use crate::dialogs::Modal;
use crate::shell::Shell;
use crate::theme::{self, Palette, dp};

/// What is known about the hooks of the agents.
#[derive(Default)]
pub(crate) struct Reports {
    /// None until the daemon has told. Empty when it could not.
    known: Option<Vec<AgentHooks>>,
    /// Was asked for because the user has to be told what is there.
    is_looked_for: bool,
    last: Change,
}

#[derive(Default)]
enum Change {
    #[default]
    Nothing,
    Running,
    Installed(AgentKind),
    Failed(AgentKind, String),
}

fn listed(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] => t!("{names} and {last}", names = first.join(", "), last = last),
    }
}

fn trust(kind: AgentKind) -> Option<&'static str> {
    (kind == AgentKind::Codex).then_some(t!("Codex runs them once you trust them: type /hooks in Codex."))
}

impl Reports {
    pub(crate) fn are_known(&self) -> bool {
        self.known.is_some()
    }

    pub(crate) fn is_changing(&self) -> bool {
        matches!(self.last, Change::Running)
    }

    fn of(&self, kind: AgentKind) -> Option<&AgentHooks> {
        self.known.iter().flatten().find(|hooks| hooks.kind == kind)
    }

    /// Of an agent that only reports with hooks, and has none yet.
    pub(crate) fn missing(&self, kind: AgentKind) -> Option<&AgentHooks> {
        self.of(kind).filter(|hooks| !kind.reports_by_itself() && hooks.state != Ok(HookState::Installed))
    }

    fn problem(&self, kind: AgentKind) -> Option<&str> {
        match &self.last {
            Change::Failed(failed, why) if *failed == kind => Some(why),
            _ => self.of(kind)?.state.as_ref().err().map(String::as_str),
        }
    }

    /// What the user has to do before hooks that were just installed work.
    pub(crate) fn rest(&self, kind: AgentKind) -> Option<&'static str> {
        let is_new = matches!(self.last, Change::Installed(installed) if installed == kind);
        (is_new && kind == AgentKind::Codex)
            .then_some(t!("Installed. Codex runs them once you trust them: type /hooks in Codex."))
    }

    /// For somebody who may not know that they are there, because the daemon has added them.
    fn trust(&self, kind: AgentKind) -> Option<&'static str> {
        self.of(kind).filter(|hooks| hooks.state == Ok(HookState::Installed)).and_then(|_| trust(kind))
    }
}

impl Shell {
    pub(crate) fn show_hooks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ask_plain(Modal::Hooks { chosen: None }, window, cx);
        self.look_at_hooks(window, cx);
    }

    pub(crate) fn look_at_hooks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.reports.is_changing() {
            self.reports.last = Change::Nothing;
        }
        let hooks = self.store.read(cx).request(Request::Hooks, cx);
        cx.spawn_in(window, async move |shell, cx| {
            let hooks = hooks.await;
            // The window may be gone.
            let _ = shell.update_in(cx, |shell, window, cx| {
                match hooks {
                    Ok(Reply::Hooks(known)) => shell.reports.known = Some(known),
                    // Nothing is offered that nobody knows anything about.
                    _ => drop(shell.reports.known.get_or_insert_default()),
                }
                shell.hooks_are_known(window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub(crate) fn set_hooks(&mut self, kind: AgentKind, installed: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.reports.is_changing() {
            return;
        }
        self.reports.last = Change::Running;
        cx.notify();
        let reply = self.store.read(cx).request(Request::SetHooks { kind, installed }, cx);
        cx.spawn_in(window, async move |shell, cx| {
            let reply = reply.await;
            // The window may be gone.
            let _ = shell.update_in(cx, |shell, window, cx| {
                shell.reports.last = match reply {
                    Ok(Reply::Hooks(changed)) => {
                        let is_there = changed.iter().any(|hooks| hooks.state == Ok(HookState::Installed));
                        let known = shell.reports.known.get_or_insert_default();
                        for hooks in changed {
                            match known.iter_mut().find(|known| known.kind == hooks.kind) {
                                Some(known) => *known = hooks,
                                None => known.push(hooks),
                            }
                        }
                        if is_there { Change::Installed(kind) } else { Change::Nothing }
                    }
                    Ok(_) => Change::Failed(kind, t!("the daemon gave no answer").into()),
                    Err(failure) => Change::Failed(kind, failure.message),
                };
                shell.hooks_were_set(kind, window, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Enter only installs, and only for an agent the user has gone to: one press too many must change no settings. What
    /// takes something away wants a click.
    pub(crate) fn accept_hooks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Hooks { chosen: Some(chosen) }) = self.modal else { return };
        let hooks = self.reports.known.as_ref().and_then(|known| known.get(chosen));
        if let Some(kind) = hooks.filter(|hooks| hooks.state != Ok(HookState::Installed)).map(|hooks| hooks.kind) {
            self.set_hooks(kind, true, window, cx);
        }
    }

    pub(crate) fn count_hooks(&self) -> usize {
        self.reports.known.as_ref().map_or(0, Vec::len)
    }

    /// Why it is worth it, and what is changed.
    pub(crate) fn hooks_offer(&self, kind: AgentKind, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let name = kind.label();
        let why = t!(
            "Without hooks, {name} does not tell killerwhale when it works, needs you, or is done, so what you see here is only a guess.",
            name = name
        );
        let what = self.reports.of(kind).map(|hooks| {
            t!("This adds entries to {file}. Everything else in it stays, and \u{201c}Hooks of agents\u{201d} in the palette takes them out again.", file = hooks.file)
        });
        let column = div().flex().flex_col().gap(dp(10.0));
        match self.reports.rest(kind) {
            Some(rest) => column.child(rest),
            None => column
                .child(why)
                .children(what.map(|what| div().text_color(palette.dim).child(what)))
                .children(Self::problem(self.reports.problem(kind), palette)),
        }
    }

    /// Do agents get hooks by themselves, and the user does not know?
    pub(crate) fn owes_word(&self, cx: &Context<Self>) -> bool {
        let state = &self.store.read(cx).state;
        state.adds_hooks && state.hook_word != HookWord::Told
    }

    /// What the user is told has to be what is there.
    pub(crate) fn look_before_telling(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.owes_word(cx) && !std::mem::replace(&mut self.reports.is_looked_for, true) {
            self.look_at_hooks(window, cx);
        }
    }

    /// For whoever has left the first questions, or never saw them because they used a version that said nothing.
    pub(crate) fn hooks_question(&self, cx: &Context<Self>) -> Option<Div> {
        if !self.owes_word(cx) || self.modal.is_some() {
            return None;
        }
        let ours = |hooks: &&AgentHooks| matches!(hooks.state, Ok(HookState::Installed | HookState::Outdated));
        let known = self.reports.known.as_ref()?;
        let names: Vec<_> = known.iter().filter(ours).map(|hooks| hooks.kind.label()).collect();
        let is_waiting = self.store.read(cx).state.hook_word == HookWord::Waits;
        let (text, no, yes) = match (is_waiting, names.as_slice()) {
            (true, _) => (
                t!("killerwhale adds hooks to the settings of your agents, so that they can tell when they need you or are done. Everything else in these files stays.").to_owned(),
                t!("Leave them off"),
                t!("Add them"),
            ),
            // There is nothing to tell yet.
            (false, []) => return None,
            (false, names) => (
                t!(
                    "killerwhale has added hooks to the settings of {agents}, so that they can tell when they need you or are done. Everything else in these files stays.",
                    agents = listed(names)
                ),
                t!("Take them out"),
                t!("Keep them"),
            ),
        };
        let choose = |wanted: bool| {
            move |shell: &mut Self, _: &mut Window, cx: &mut Context<Self>| {
                shell.ask(Request::AnswerHooks { wanted }, cx);
            }
        };
        let files = Self::answer("hooks-files", t!("Which files\u{2026}"), cx, |shell, window, cx| {
            shell.show_hooks(window, cx)
        });
        let strip = Self::strip(NodeState::NeedsYou, text.into(), cx).child(files);
        Some(strip.child(Self::answer("hooks-off", no, cx, choose(false))).child(Self::answer(
            "hooks-on",
            yes,
            cx,
            choose(true),
        )))
    }

    /// The choice in the first questions, with the files it is about.
    pub(crate) fn hooks_choice(
        &self,
        is_on: bool,
        installed: &[AgentKind],
        chosen: Option<AgentKind>,
        cx: &Context<Self>,
    ) -> Div {
        let palette = Palette::get(cx);
        let switch = Self::switch("hooks-choice", t!("Let agents tell when they need you or are done"), is_on, palette);
        let switch = switch.on_click(cx.listener(|shell, _, _, cx| shell.flip_hooks_choice(cx)));
        let about = if is_on {
            t!(
                "This adds hooks to their settings, in these files. Everything else in them stays, and \u{201c}Hooks of agents\u{201d} in the palette takes them out."
            )
        } else {
            t!(
                "Their settings stay as they are. What you see here is only a guess then. \u{201c}Hooks of agents\u{201d} in the palette adds them later."
            )
        };
        let files = self.reports.known.iter().flatten().filter(|hooks| is_on && installed.contains(&hooks.kind));
        let files = files.map(|hooks| {
            let file = match &hooks.state {
                Ok(_) => hooks.file.clone(),
                Err(_) => t!("{file} (cannot be read, so it stays as it is)", file = hooks.file),
            };
            div().flex().gap(dp(8.0)).child(div().flex_none().w(dp(104.0)).child(hooks.kind.label())).child(file)
        });
        let small = div().flex().flex_col().gap(dp(2.0)).text_size(theme::SMALL).text_color(palette.dim);
        let small = small.child(about).children(files).children(chosen.filter(|_| is_on).and_then(trust));
        div().flex().flex_col().gap(dp(6.0)).child(switch).child(small)
    }

    /// What somebody new should know about the settings of their agents. None when nothing is added to them.
    pub(crate) fn hooks_note(&self, kind: Option<AgentKind>, cx: &Context<Self>) -> Option<Div> {
        let is_automatic = self.store.read(cx).state.adds_hooks;
        let about = t!(
            "killerwhale adds hooks to the settings of your agents, so that they can tell when they need you or are done. \u{201c}Hooks of agents\u{201d} in the palette takes them out."
        );
        let note = div().flex().flex_col().gap(dp(4.0)).text_size(theme::SMALL).text_color(Palette::get(cx).dim);
        is_automatic.then(|| note.child(about).children(kind.and_then(trust)))
    }

    /// For whoever starts an agent that cannot report yet.
    pub(crate) fn hooks_remark(&self, kind: AgentKind, cx: &Context<Self>) -> Option<Div> {
        let palette = Palette::get(cx);
        let row = div().flex().items_center().gap(dp(10.0)).text_color(palette.dim);
        if let Some(rest) = self.reports.rest(kind) {
            return Some(row.child(rest));
        }
        let missing = self.reports.missing(kind)?;
        let text = t!(
            "{agent} does not report what it does yet. Hooks in {file} change that; everything else there stays.",
            agent = kind.label(),
            file = missing.file
        );
        let label = if self.reports.is_changing() { t!("Installing\u{2026}") } else { t!("Install hooks") };
        let button = self.button("install-hooks", label, false, cx);
        let button = button.on_click(cx.listener(move |shell, _, window, cx| shell.set_hooks(kind, true, window, cx)));
        let row = row.child(div().flex_1().min_w_0().text_size(theme::SMALL).child(text)).child(button);
        Some(
            div()
                .flex()
                .flex_col()
                .gap(dp(6.0))
                .child(row)
                .children(Self::problem(self.reports.problem(kind), palette)),
        )
    }

    pub(crate) fn hooks_sheet(&self, chosen: Option<usize>, high: Pixels, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let rows = self.reports.known.iter().flatten().enumerate().map(|(at, hooks)| {
            let kind = hooks.kind;
            let is_there = hooks.state == Ok(HookState::Installed);
            let state = match &hooks.state {
                Ok(HookState::Installed) => t!("Reports what it does"),
                Ok(HookState::Outdated) => t!("From another version of killerwhale"),
                Ok(HookState::Missing) if kind.reports_by_itself() => t!("Reports when it was started here"),
                Ok(HookState::Missing) => t!("Does not report yet"),
                Err(_) => t!("Cannot be read"),
            };
            let label = match hooks.state {
                Ok(HookState::Installed) => t!("Remove"),
                Ok(HookState::Outdated) => t!("Update"),
                _ => t!("Install"),
            };
            let is_busy = self.reports.is_changing();
            let button = self.button("change", label, Some(at) == chosen && !is_there, cx);
            let button = button.when(is_busy, |button| button.opacity(0.4)).on_click(cx.listener(
                move |shell, _, window, cx| {
                    if let Some(Modal::Hooks { chosen }) = &mut shell.modal {
                        *chosen = Some(at);
                    }
                    shell.set_hooks(kind, !is_there, window, cx);
                },
            ));
            let small = |text: String| div().text_size(theme::SMALL).text_color(palette.faint).truncate().child(text);
            let about = div()
                .flex_1()
                .min_w_0()
                .child(div().flex().gap(dp(8.0)).child(kind.label()).child(div().text_color(palette.dim).child(state)))
                .child(small(hooks.file.clone()))
                .children(self.reports.trust(kind).map(|trust| div().text_size(theme::SMALL).child(trust)))
                .children(Self::problem(self.reports.problem(kind), palette));
            div()
                .id(("hooks", at))
                .flex()
                .items_center()
                .gap(dp(10.0))
                .px(dp(8.0))
                .py(dp(6.0))
                .rounded(theme::ROUND)
                .when(Some(at) == chosen, |row| row.bg(palette.selected))
                .child(icon(icon_of(kind), dp(16.0), palette.text))
                .child(about)
                .child(button)
        });
        let remark = match &self.reports.known {
            None => Some(t!("Looking at the settings of your agents\u{2026}")),
            Some(known) if known.is_empty() => Some(t!("The daemon could not tell. Is it from another version?")),
            Some(_) => None,
        };
        let close = self.button("close", t!("Close"), false, cx);
        let close = close.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx)));
        let store = self.store.read(cx);
        let is_automatic = store.settings.agents.adds_hooks;
        let (label, about) = match (is_automatic, store.state.adds_hooks) {
            (true, true) => {
                (t!("Turn off"), t!("killerwhale adds them to installed agents by itself. What you remove stays out."))
            }
            // The settings cannot be read, for example, or this is not the usual data folder.
            (true, false) => (t!("Turn off"), t!("killerwhale adds them by itself, but cannot at the moment.")),
            (false, _) => (t!("Turn on"), t!("killerwhale adds none by itself. Those that are there stay.")),
        };
        let automatic =
            self.button("automatic-hooks", label, false, cx).on_click(cx.listener(move |shell, _, _, cx| {
                shell.store.update(cx, |store, cx| {
                    store.change_settings(|settings| settings.agents.adds_hooks = !is_automatic, cx);
                });
                cx.notify();
            }));
        let automatic = div()
            .flex()
            .items_center()
            .gap(dp(10.0))
            .px(dp(8.0))
            .child(div().flex_1().min_w_0().text_color(palette.dim).child(about))
            .child(automatic);
        Self::sheet(t!("Hooks of agents"))
            .child(div().text_color(palette.dim).child(
                t!("Through hooks in their own settings, agents tell killerwhale when they work, need you, or are done. Everything else in these files stays."),
            ))
            .children(remark.map(|text| div().text_color(palette.faint).child(text)))
            .child(div().id("hooks-list").flex().flex_col().max_h(high).overflow_y_scroll().children(rows))
            .child(automatic)
            .child(div().flex().justify_end().pt(dp(6.0)).child(close))
            .into_any_element()
    }
}
