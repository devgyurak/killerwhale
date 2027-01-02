//! How the terminals of this window look, as far as the user wants it other than in their Ghostty.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, Context, Div, Entity, Focusable, InteractiveElement, IntoElement, ParentElement, SharedString,
    Stateful, StatefulInteractiveElement, Styled, Window, div,
};
use gpui_component::input::InputState;
use kw_core::ui::TerminalLook;
use kw_core::words::text;

use crate::assets::{CHECK, MINUS, PLUS, icon};
use crate::dialogs::{Field, Modal};
use crate::ghostty::{BACKGROUND, Color, FONT_SIZE, Places, Settings};
use crate::link::off_thread;
use crate::shell::Shell;
use crate::terminal::hsla;
use crate::theme::{self, Palette, dp};

/// Grounds that text is easy to read on, and what they are called.
const GROUNDS: [(&str, Color); 9] = [
    (later!("Black"), Color(0x00, 0x00, 0x00)),
    (later!("Ink"), Color(0x12, 0x13, 0x16)),
    (later!("Graphite"), Color(0x1e, 0x1f, 0x22)),
    (later!("Slate"), Color(0x28, 0x2c, 0x34)),
    (later!("Deep sea"), Color(0x0d, 0x1b, 0x2a)),
    (later!("Forest"), Color(0x10, 0x20, 0x1a)),
    (later!("Plum"), Color(0x23, 0x1a, 0x2b)),
    (later!("Paper"), Color(0xfa, 0xf8, 0xf3)),
    (later!("White"), Color(0xff, 0xff, 0xff)),
];
const MOST_THEMES: usize = 6;
const LEAST_LARGER: i8 = -7;
const MOST_LARGER: i8 = 40;

/// What is typed while somebody changes the look.
pub(crate) struct LookForm {
    color: Field,
    theme: Field,
    /// None until they are read.
    themes: Option<Vec<String>>,
}

impl LookForm {
    pub(crate) fn input(&self, is_theme: bool) -> &Entity<InputState> {
        if is_theme { &self.theme.input } else { &self.color.input }
    }

    pub(crate) fn has_keyboard(&self, window: &Window, cx: &App) -> bool {
        [true, false].into_iter().any(|is_theme| self.input(is_theme).focus_handle(cx).is_focused(window))
    }

    /// Those that fit what is typed. Enter takes the first, so the one that is called exactly like this comes before others,
    /// and then those that begin so.
    fn found(&self, cx: &App) -> impl Iterator<Item = &String> {
        let wanted = self.theme.input.read(cx).value().trim().to_lowercase();
        let all = self.themes.iter().flatten().map(|name| (name.to_lowercase(), name));
        let mut found: Vec<_> = all.filter(|(own, _)| !wanted.is_empty() && own.contains(&wanted)).collect();
        found.sort_by_key(|(own, _)| (*own != wanted, !own.starts_with(&wanted)));
        found.into_iter().map(|(_, name)| name)
    }
}

/// Typed into a field, it takes away what was chosen.
const PLAIN: &str = later!("as in Ghostty");

fn is_plain(typed: &str) -> bool {
    [PLAIN, text(PLAIN)].iter().any(|plain| plain.to_lowercase() == typed.trim().to_lowercase())
}

/// Could it become that?
fn is_begun(typed: &str) -> bool {
    let typed = typed.trim().to_lowercase();
    [PLAIN, text(PLAIN)].iter().any(|plain| plain.to_lowercase().starts_with(&typed))
}

/// The next of several in this direction. Before the first one is none of them, which is as in Ghostty. An own one that is
/// not among them is only left forward, because nobody could go back to it.
fn beside<T: PartialEq + Clone>(now: Option<&T>, step: isize, all: &[T]) -> Option<T> {
    let at = now.and_then(|now| all.iter().position(|one| one == now));
    if now.is_some() && at.is_none() && (step < 0 || all.is_empty()) {
        return now.cloned();
    }
    let place = at.map_or(0, |at| at + 1).saturating_add_signed(step).min(all.len());
    all.get(place.checked_sub(1)?).cloned()
}

impl Shell {
    /// The settings of Ghostty are read again when the window comes to the front or changes between light and dark.
    pub fn follow_ghostty(&mut self, places: Places, cx: &mut Context<Self>) {
        self.places = Rc::new(places);
        self.wear(cx);
    }

    pub(crate) fn read_ghostty(&mut self, is_dark: bool, cx: &mut Context<Self>) {
        if self.places.configs.is_empty() {
            return;
        }
        let places = (*self.places).clone();
        // A home folder in a network can keep us waiting.
        let read = off_thread(move || Settings::load(&places, is_dark));
        cx.spawn(async move |shell, cx| {
            let Ok(settings) = read.recv().await else { return };
            // The window is gone.
            let _ = shell.update(cx, |shell, cx| {
                if shell.ghostty != settings {
                    shell.ghostty = settings;
                    shell.wear(cx);
                }
            });
        })
        .detach();
    }

    /// Puts the look that is chosen now on all terminals.
    pub(crate) fn wear(&mut self, cx: &mut Context<Self>) {
        self.look = self.store.read(cx).settings.terminal.clone();
        self.settings = Rc::new(self.ghostty.clone().changed(&self.look, &self.places));
        for pane in self.all_panes() {
            pane.update(cx, |pane, cx| pane.set_look(self.settings.clone(), cx));
        }
        for (_, view) in &self.watched {
            view.update(cx, |view, cx| view.set_look(&self.settings, cx));
        }
        cx.notify();
    }

    pub(crate) fn change_look(&mut self, change: impl FnOnce(&mut TerminalLook), cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.change_settings(|settings| change(&mut settings.terminal), cx));
        self.wear(cx);
    }

    pub(crate) fn enlarge(&mut self, by: i8, cx: &mut Context<Self>) {
        self.change_look(|look| look.larger = look.larger.saturating_add(by).clamp(LEAST_LARGER, MOST_LARGER), cx);
    }

    /// Gives the whole window the size of text the user has chosen.
    pub(crate) fn follow_text_size(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let wanted = self.store.read(cx).settings.text_size();
        if self.text_size != wanted {
            self.text_size = wanted;
            theme::enlarge(wanted, window, cx);
            // Lists remember how high their rows were.
            for open in &self.reviews {
                open.view.update(cx, |review, _| review.measure_again());
            }
            for review in self.clash.iter().flat_map(crate::clash::Clash::reviews) {
                review.update(cx, |review, _| review.measure_again());
            }
        }
    }

    pub(crate) fn resize_text(
        &mut self,
        choose: impl FnOnce(&kw_core::settings::Settings) -> Option<u16>,
        cx: &mut Context<Self>,
    ) {
        self.store.update(cx, |store, cx| store.change_settings(|settings| settings.text = choose(settings), cx));
    }

    pub(crate) fn look_form(&mut self, window: &mut Window, cx: &mut Context<Self>) -> LookForm {
        let color = self.field("#1e1f22", window, cx, |shell, _, cx| {
            let Some(form) = shell.modal.as_ref().and_then(Modal::look_form) else { return };
            let typed = form.color.input.read(cx).value();
            if let Some(Color(red, green, blue)) = Color::read(&typed) {
                shell.change_look(|look| look.background = Some([red, green, blue]), cx);
            } else if is_plain(&typed) {
                shell.change_look(|look| look.background = None, cx);
            }
            cx.notify();
        });
        let theme = self.field(later!("Part of a name"), window, cx, |shell, _, cx| {
            let Some(form) = shell.modal.as_ref().and_then(Modal::look_form) else { return };
            if is_plain(&form.theme.input.read(cx).value()) {
                shell.wear_theme(None, cx);
            }
            cx.notify();
        });
        let places = self.places.clone();
        let places = (*places).clone();
        let themes = off_thread(move || places.all_themes());
        cx.spawn(async move |shell, cx| {
            let Ok(found) = themes.recv().await else { return };
            // The window is gone.
            let _ = shell.update(cx, |shell, cx| {
                if let Some(form) = shell.modal.as_mut().and_then(Modal::look_form_mut) {
                    form.themes = Some(found);
                    cx.notify();
                }
            });
        })
        .detach();
        LookForm { color, theme, themes: None }
    }

    pub(crate) fn ask_look(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let form = self.look_form(window, cx);
        let before = self.store.read(cx).settings.terminal.clone();
        self.ask_plain(Modal::Look { form, before }, window, cx);
    }

    pub(crate) fn look_question(&self, form: &LookForm, before: &TerminalLook, cx: &Context<Self>) -> AnyElement {
        let is_changed = self.look != TerminalLook::default();
        let reset = self.button("look-reset", t!("As in Ghostty"), false, cx);
        let reset = reset.when(!is_changed, |button| button.opacity(0.4));
        let undo = self.button("look-undo", t!("Undo"), false, cx);
        let undo = undo.when(self.look == *before, |button| button.opacity(0.4));
        let before = before.clone();
        let done = self.button("accept", t!("Done"), true, cx);
        let buttons = div()
            .flex()
            .gap(dp(8.0))
            .pt(dp(6.0))
            .child(reset.on_click(cx.listener(|shell, _, _, cx| {
                shell.change_look(|look| *look = TerminalLook::default(), cx);
            })))
            .child(div().flex_1())
            .child(undo.on_click(cx.listener(move |shell, _, _, cx| {
                shell.change_look(|look| *look = before.clone(), cx);
            })))
            .child(done.on_click(cx.listener(|shell, _, window, cx| shell.accept(window, cx))));
        Self::sheet(t!("Look: text size, terminals"))
            .child(self.look_choices(form, cx))
            .child(buttons)
            .into_any_element()
    }

    pub(crate) fn look_choices(&self, form: &LookForm, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(dp(14.0))
            .child(self.text_sizes(cx))
            .child(self.grounds(form, cx))
            .child(self.sizes(cx))
            .child(self.themes(form, cx))
    }

    pub(crate) fn grounds(&self, form: &LookForm, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let now = self.settings.background.unwrap_or(BACKGROUND);
        let swatches = GROUNDS.into_iter().map(|(name, color)| {
            let Color(red, green, blue) = color;
            let is_chosen = color == now;
            // The sign tells it also to those who cannot tell the colors.
            let ink = if color.is_light() { gpui::black() } else { gpui::white() };
            div()
                .id(SharedString::from(format!("ground-{name}")))
                .size(dp(34.0))
                .flex()
                .items_center()
                .justify_center()
                .bg(hsla(color))
                .border_1()
                .rounded(theme::ROUND)
                .border_color(if is_chosen { palette.text } else { palette.line })
                .cursor_pointer()
                .tooltip(move |window, cx| gpui_component::tooltip::Tooltip::new(text(name)).build(window, cx))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.change_look(|look| look.background = Some([red, green, blue]), cx);
                }))
                .children(is_chosen.then(|| icon(CHECK, dp(16.0), ink)))
        });
        let typed = form.color.input.read(cx).value();
        let is_wrong = !is_begun(&typed) && Color::read(&typed).is_none();
        let remark = is_wrong.then(|| {
            div()
                .text_size(theme::SMALL)
                .text_color(palette.danger)
                .child(t!("A color is written like #1e1f22 or #abc."))
        });
        div()
            .flex()
            .flex_col()
            .gap(dp(6.0))
            .child(heading(t!("Terminal background"), now.to_string(), palette))
            .child(div().flex().gap(dp(6.0)).children(swatches))
            .child(self.labelled(t!("Another color"), &form.color, cx))
            .children(remark)
    }

    pub(crate) fn text_sizes(&self, cx: &Context<Self>) -> Div {
        let now = self.store.read(cx).settings.text_size();
        let step = |id, sign, is_larger| {
            self.step(id, sign, cx).on_click(cx.listener(move |shell, _, _, cx| {
                shell.resize_text(|chosen| Some(chosen.next_text_size(is_larger)), cx);
            }))
        };
        Self::steps(t!("Text size of the window"), format!("{now} %"), cx)
            .child(step("text-smaller", MINUS, false))
            .child(step("text-larger", PLUS, true))
    }

    /// What was typed for the look counts with Enter, and nothing typed leaves it as it is. False when it cannot be.
    pub(crate) fn accept_look(&mut self, window: &Window, cx: &mut Context<Self>) -> bool {
        let Some(form) = self.modal.as_ref().and_then(Modal::look_form) else { return true };
        if form.input(true).focus_handle(cx).is_focused(window) {
            let first = form.found(cx).next().cloned();
            let typed = form.theme.input.read(cx).value();
            if is_plain(&typed) {
                self.wear_theme(None, cx);
                return true;
            }
            let is_empty = typed.trim().is_empty();
            if first.is_some() {
                self.wear_theme(first.clone(), cx);
            }
            return first.is_some() || is_empty;
        }
        let typed = form.color.input.read(cx).value();
        if is_plain(&typed) {
            self.change_look(|look| look.background = None, cx);
            return true;
        }
        // It counts since it was typed. Nothing typed changes nothing: there is a button for the usual ground.
        typed.trim().is_empty() || Color::read(&typed).is_some()
    }

    fn wear_theme(&mut self, theme: Option<String>, cx: &mut Context<Self>) {
        // Choosing the same theme again still brings its own ground back.
        if self.look.theme == theme && (theme.is_none() || self.look.background.is_none()) {
            return;
        }
        self.change_look(
            |look| {
                // A ground that was chosen before would hide the one of the theme.
                if theme.is_some() {
                    look.background = None;
                }
                look.theme = theme;
            },
            cx,
        );
    }

    pub(crate) fn step_ground(&mut self, step: isize, cx: &mut Context<Self>) {
        let all = GROUNDS.map(|(_, Color(red, green, blue))| [red, green, blue]);
        let next = beside(self.look.background.as_ref(), step, &all);
        self.change_look(|look| look.background = next, cx);
    }

    pub(crate) fn step_theme(&mut self, step: isize, cx: &mut Context<Self>) {
        let form = self.modal.as_ref().and_then(Modal::look_form);
        // Until they are read nothing can be next.
        let Some(all) = form.and_then(|form| form.themes.as_ref()) else { return };
        let next = beside(self.look.theme.as_ref(), step, all);
        // An arrow that leads nowhere chooses nothing.
        if next != self.look.theme {
            self.wear_theme(next, cx);
        }
    }

    fn step(&self, id: &'static str, sign: &'static str, cx: &Context<Self>) -> Stateful<Div> {
        // The empty text keeps it as high as buttons with one.
        let button = self.button(id, "", false, cx).flex().items_center().bg(Palette::get(cx).panel);
        button.child(icon(sign, dp(14.0), Palette::get(cx).text))
    }

    fn steps(name: &'static str, now: String, cx: &Context<Self>) -> Div {
        let name = div().flex_1().min_w_0().child(heading(name, now, Palette::get(cx)));
        div().flex().items_center().gap(dp(6.0)).child(name)
    }

    pub(crate) fn sizes(&self, cx: &Context<Self>) -> Div {
        let size = self.settings.font_size.unwrap_or(FONT_SIZE);
        let step =
            |id, sign, by| self.step(id, sign, cx).on_click(cx.listener(move |shell, _, _, cx| shell.enlarge(by, cx)));
        Self::steps(t!("Text size of terminals"), t!("{size} pt", size = size), cx)
            .child(step("smaller", MINUS, -1))
            .child(step("larger", PLUS, 1))
    }

    pub(crate) fn themes(&self, form: &LookForm, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let now = self.look.theme.clone();
        let wanted = form.theme.input.read(cx).value();
        let wanted = wanted.trim();
        let chips = form.found(cx).take(MOST_THEMES).map(|name| {
            let (name, is_chosen) = (name.clone(), now.as_ref() == Some(name));
            let chip = div()
                .id(SharedString::from(format!("theme-{name}")))
                .px(dp(8.0))
                .py(dp(3.0))
                .border_1()
                .rounded(theme::ROUND);
            chip.border_color(if is_chosen { palette.text } else { palette.line })
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .child(name.clone())
                .on_click(cx.listener(move |shell, _, _, cx| {
                    shell.wear_theme(Some(name.clone()), cx);
                }))
        });
        let chips: Vec<_> = chips.collect();
        let remark = match form.themes.as_ref().map(Vec::len) {
            Some(0) => Some(t!("Themes come with Ghostty, and none were found on this computer.").to_owned()),
            Some(count) if wanted.is_empty() => {
                Some(tn!(count, "One theme of Ghostty is there.", "{count} themes of Ghostty are there."))
            }
            Some(_) if chips.is_empty() && !is_begun(wanted) => Some(t!("No theme is called like this.").to_owned()),
            None => Some(t!("Looking for the themes of Ghostty\u{2026}").to_owned()),
            _ => None,
        };
        let remark = remark.map(|text| div().text_size(theme::SMALL).text_color(palette.faint).child(text));
        div()
            .flex()
            .flex_col()
            .gap(dp(6.0))
            .child(heading(t!("Terminal theme"), now.unwrap_or_else(|| t!("as in Ghostty").to_owned()), palette))
            .child(self.labelled(t!("Search themes"), &form.theme, cx))
            .child(div().flex().flex_wrap().gap(dp(6.0)).children(chips))
            .children(remark)
    }
}

/// What can be chosen, and what is chosen now.
fn heading(name: &'static str, now: String, palette: Palette) -> Div {
    let now = div().text_size(theme::SMALL).text_color(palette.dim).child(now);
    div().flex().flex_wrap().items_baseline().gap(dp(8.0)).child(name).child(now)
}
