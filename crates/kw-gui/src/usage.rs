//! How much of their plans the agents have used: a few numbers in the status bar, and all of them in a panel above it.

use std::cmp::Reverse;
use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    Anchor, AnyElement, App, Context, Div, InteractiveElement, Interactivity, IntoElement, ParentElement, RenderOnce,
    Stateful, StatefulInteractiveElement, StyleRefinement, Styled, Transformation, Window, div, percentage, svg,
};
use gpui_component::Selectable;
use gpui_component::popover::Popover;
use gpui_component::tooltip::Tooltip;
use kw_app::api::Request;
use kw_core::agent::AgentKind;
use kw_core::limits::{HOLD, LimitWindow};
use kw_core::project::Millis;

use crate::assets::{OPEN, REFRESH, icon, icon_of};
use crate::shell::Shell;
use crate::store::now;
use crate::theme::{self, Palette, dp};

/// Of the panel.
const WIDE: f32 = 340.0;

/// What is in the status bar. A click opens the panel above it.
#[derive(IntoElement)]
struct Chips {
    base: Stateful<Div>,
    is_open: bool,
}

impl Styled for Chips {
    fn style(&mut self) -> &mut StyleRefinement {
        self.base.style()
    }
}

impl InteractiveElement for Chips {
    fn interactivity(&mut self) -> &mut Interactivity {
        self.base.interactivity()
    }
}

impl Selectable for Chips {
    fn selected(mut self, is_open: bool) -> Self {
        self.is_open = is_open;
        self
    }

    fn is_selected(&self) -> bool {
        self.is_open
    }
}

impl RenderOnce for Chips {
    fn render(self, _: &mut Window, cx: &mut App) -> impl IntoElement {
        let palette = Palette::get(cx);
        self.base.when(self.is_open, |base| base.bg(palette.hover))
    }
}

fn color_of(window: &LimitWindow, palette: Palette) -> gpui::Hsla {
    if window.is_urgent() { palette.danger } else { palette.dim }
}

fn gauge(window: &LimitWindow, palette: Palette) -> Div {
    let used = f32::from(window.used_percent) / 100.0;
    let gauge = div().h(dp(3.0)).rounded_full().overflow_hidden().bg(palette.line);
    gauge.child(div().h_full().w(gpui::relative(used)).rounded_full().bg(color_of(window, palette)))
}

impl Shell {
    /// Is the panel with all limits open?
    pub fn shows_limits(&self) -> bool {
        self.shows_limits
    }

    /// The limits of the agents that work in this project. Without room only their numbers.
    pub(crate) fn usage(&self, has_room: bool, cx: &Context<Self>) -> impl IntoElement + use<> {
        let (palette, now) = (Palette::get(cx), now());
        let store = self.store.read(cx);
        let chip = |kind: AgentKind| {
            let limits = store.limits_of(kind);
            let next = limits.map(|limits| limits.next(now)).unwrap_or_default();
            if next.is_empty() && !store.state.untold_limits.iter().any(|untold| untold.kind == kind) {
                return None;
            }
            let short = |window: &LimitWindow| {
                let left = window.left(now).filter(|_| has_room && window.is_urgent());
                div()
                    .flex()
                    .flex_none()
                    .h_full()
                    .items_center()
                    .gap(dp(5.0))
                    .children(window.model.clone())
                    .children(has_room.then(|| gauge(window, palette).w(dp(26.0))))
                    .child(div().text_color(color_of(window, palette)).child(format!("{}%", window.used_percent)))
                    .children(left.map(|left| div().text_color(palette.faint).child(left)))
            };
            let color = if next.is_empty() { palette.faint } else { palette.text };
            let unknown = next.is_empty().then(|| div().text_color(palette.faint).child("\u{2013}"));
            // The limits of one agent are left out in the same way as whole agents.
            let line = || div().flex().flex_none().h_full().items_center();
            let chip = div().flex().flex_wrap().justify_end().min_w_0().max_w_full().h_full().gap_x(dp(7.0));
            let chip = chip.child(line().child(icon(icon_of(kind), dp(13.0), color)));
            Some(chip.children(next.iter().map(short)).children(unknown.map(|unknown| line().child(unknown))))
        };
        let urgency = |kind: &AgentKind| {
            let next = store.limits_of(*kind).map(|limits| limits.next(now)).unwrap_or_default();
            next.iter().filter(|window| window.is_urgent()).map(|window| window.used_percent).max()
        };
        let mut kinds = store.kinds_here();
        // Those at the end are left out when there is no room.
        kinds.sort_by_key(|kind| Reverse(urgency(kind)));
        let chips: Vec<_> = kinds.into_iter().filter_map(chip).collect();
        let half = if self.shows_limits { 0.0 } else { 0.5 };
        let upwards = svg().path(OPEN).size(dp(10.0)).flex_none().text_color(palette.faint);
        let upwards = upwards.with_transformation(Transformation::rotate(percentage(half)));
        let word = chips.is_empty().then(|| div().flex().h_full().items_center().child(t!("Limits")));
        let about = t!("Usage limits of the agents in this project. Click to see all.");
        let base = div()
            .id("limits")
            .flex()
            .min_w_0()
            .items_center()
            .gap(dp(8.0))
            .h(dp(20.0))
            .px(dp(6.0))
            .rounded(theme::ROUND)
            .cursor_pointer()
            .hover(|style| style.bg(palette.hover))
            .tooltip(move |window, cx| Tooltip::new(about).build(window, cx))
            .child(
                // Those that have no room go to a line below, where nobody sees them: half a number would be a wrong one.
                div()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .min_w_0()
                    .h_full()
                    .overflow_hidden()
                    .gap_x(dp(12.0))
                    .children(chips)
                    .children(word),
            )
            // The panel opens upwards.
            .child(upwards);
        let shell = cx.weak_entity();
        Popover::new("limits-panel")
            .anchor(Anchor::BottomRight)
            .open(self.shows_limits)
            .on_open_change(cx.listener(|shell, is_open: &bool, _, cx| {
                shell.shows_limits = *is_open;
                cx.notify();
            }))
            .trigger(Chips { base, is_open: false })
            .trigger_style(StyleRefinement::default().flex().min_w_0())
            .content(move |_, window, cx| {
                let most = window.viewport_size().height * 0.7;
                let panel = shell.upgrade().map(|shell| shell.update(cx, |shell, cx| shell.all_limits(cx)));
                div().id("all-limits").w(dp(WIDE)).max_h(most).overflow_y_scroll().children(panel)
            })
    }

    /// Those of this project first.
    fn all_limits(&self, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let store = self.store.read(cx);
        let here = store.kinds_here();
        let state = &store.state;
        let known = state.limits.iter().map(|limits| limits.kind);
        let mut kinds = Vec::new();
        for kind in known.chain(state.untold_limits.iter().map(|untold| untold.kind)) {
            // A daemon that still knows Cursor tells of Grok twice.
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        let (own, others): (Vec<_>, Vec<_>) = kinds.into_iter().partition(|kind| here.contains(kind));
        let heading = |text| div().text_size(theme::SMALL).text_color(palette.faint).child(text);
        // One heading alone would say nothing.
        let is_split = !own.is_empty() && !others.is_empty();
        let part = |text, kinds: Vec<AgentKind>| {
            let rows: Vec<_> = kinds.into_iter().map(|kind| self.limits_of(kind, cx)).collect();
            let has_rows = !rows.is_empty();
            has_rows
                .then(|| div().flex().flex_col().gap(dp(10.0)).children(is_split.then(|| heading(text))).children(rows))
        };
        let title = div().flex_1().font_weight(gpui::FontWeight::SEMIBOLD).child(t!("Usage limits"));
        let nothing = (own.is_empty() && others.is_empty())
            .then(|| div().text_color(palette.dim).child(t!("No agent has told its limits yet.")));
        div()
            .flex()
            .flex_col()
            .gap(dp(12.0))
            .child(div().flex().items_center().child(title).child(self.refresh_button(cx)))
            .children(nothing)
            .children(part(t!("In this project"), own))
            .children(part(t!("Others"), others))
    }

    fn limits_of(&self, kind: AgentKind, cx: &Context<Self>) -> AnyElement {
        let (palette, now) = (Palette::get(cx), now());
        let store = self.store.read(cx);
        let limits = store.limits_of(kind);
        let untold = store.state.untold_limits.iter().find(|untold| untold.kind == kind);
        let faint = |text: String| div().text_size(theme::SMALL).text_color(palette.faint).child(text);
        let plan = limits.and_then(|limits| limits.plan.clone());
        let name = div()
            .flex()
            .items_center()
            .gap(dp(8.0))
            .child(icon(icon_of(kind), dp(14.0), palette.text))
            .child(kind.label())
            .children(plan.map(faint));
        let windows = limits.map(|limits| limits.current(now)).unwrap_or_default();
        let windows = windows.into_iter().map(|window| {
            let left = window.left(now).map(|left| t!("resets in {left}", left = left)).unwrap_or_default();
            div()
                .flex()
                .items_center()
                .gap(dp(8.0))
                .pl(dp(22.0))
                .text_size(theme::SMALL)
                .text_color(palette.dim)
                .child(div().w(dp(76.0)).flex_none().truncate().child(window.label()))
                .child(gauge(&window, palette).flex_1())
                .child(
                    div()
                        .w(dp(34.0))
                        .flex_none()
                        .text_right()
                        .text_color(color_of(&window, palette))
                        .child(format!("{}%", window.used_percent)),
                )
                .child(div().w(dp(104.0)).flex_none().truncate().text_color(palette.faint).child(left))
        });
        let why = untold.map(|untold| match limits {
            Some(_) => t!("not asked anew: {why}", why = untold.why),
            None => t!("The limits are not known: {why}", why = untold.why),
        });
        div()
            .flex()
            .flex_col()
            .gap(dp(5.0))
            .child(name)
            .children(windows)
            .children(why.map(|why| faint(why).pl(dp(22.0))))
            .into_any_element()
    }

    /// Asks the agents for their limits. Nobody may for a while after that, in no window.
    fn refresh_button(&self, cx: &Context<Self>) -> impl IntoElement + use<> {
        let palette = Palette::get(cx);
        let is_held = self.is_limits_held();
        let about = if is_held {
            t!("The agents were asked for their limits just now.")
        } else {
            t!("Ask the agents for their limits")
        };
        let button = div()
            .id("refresh-limits")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(dp(18.0))
            .rounded(theme::ROUND)
            .tooltip(move |window, cx| Tooltip::new(about).build(window, cx))
            .child(icon(REFRESH, dp(12.0), if is_held { palette.line } else { palette.dim }));
        if is_held {
            return button;
        }
        button.cursor_pointer().hover(|style| style.bg(palette.hover)).on_click(cx.listener(|shell, _, _, cx| {
            // A second click may come before the daemon tells that nobody may ask.
            if !shell.is_limits_held() {
                shell.hold_limits(now() + HOLD, cx);
                shell.ask(Request::RefreshLimits, cx);
            }
        }))
    }

    /// May nobody ask for the limits now?
    fn is_limits_held(&self) -> bool {
        // The clock may have been set back since.
        self.limits_held_until.is_some_and(|until| (1..=HOLD).contains(&until.saturating_sub(now())))
    }

    /// Nobody may ask for the limits until then. Draws the button anew when it can be used again.
    pub(crate) fn hold_limits(&mut self, until: Millis, cx: &mut Context<Self>) {
        let left = until.saturating_sub(now());
        // The clock may have been set back, and then the time is far away.
        if !(1..=HOLD).contains(&left) || self.limits_held_until == Some(until) {
            return;
        }
        self.limits_held_until = Some(until);
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(Duration::from_millis(left + 50)).await;
            // Fails when the window is closed.
            let _ = shell.update(cx, |_, cx| cx.notify());
        })
        .detach();
        cx.notify();
    }
}
