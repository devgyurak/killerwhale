//! In which language the window talks. The texts are in `kw_core::words`.

use gpui::{App, BorrowAppContext, Context, Global, Window};
use gpui_component::input::{InputState, TextareaState};
use kw_core::words::{Language, language, speak, text};

/// What the system wants. Whoever holds a text for longer observes it, because it is told whenever the language changes.
#[derive(Default)]
pub struct Spoken {
    of_system: Language,
}

impl Global for Spoken {}

/// Before the first window. Tests have no system, and get English.
pub fn of_system(tags: &[String], cx: &mut App) {
    let of_system = Language::preferred(tags.iter().map(String::as_str));
    cx.set_global(Spoken { of_system });
    follow(None, cx);
}

/// Everything is drawn anew when the user has chosen another language.
pub(crate) fn follow(chosen: Option<Language>, cx: &mut App) {
    let wanted = chosen.unwrap_or(cx.default_global::<Spoken>().of_system);
    if wanted == language() {
        return;
    }
    speak(wanted);
    // The library has texts of its own, such as those in the menu of a field.
    gpui_component::set_locale(wanted.code());
    cx.update_global::<Spoken, _>(|_, _| ());
    cx.refresh_windows();
}

/// The language of the system by its own name, for the choice that follows it.
pub(crate) fn name_of_system(cx: &App) -> &'static str {
    cx.try_global::<Spoken>().map(|spoken| spoken.of_system).unwrap_or_default().own_name()
}

/// A field with a hint while it is empty.
pub(crate) trait Hinted: Sized + 'static {
    fn hint(&mut self, hint: &'static str, window: &mut Window, cx: &mut Context<Self>);

    /// Shows this text of the window, also after the language has changed.
    #[must_use]
    fn hinted(mut self, key: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        self.hint(text(key), window, cx);
        cx.observe_global_in::<Spoken>(window, move |field, window, cx| field.hint(text(key), window, cx)).detach();
        self
    }
}

impl Hinted for InputState {
    fn hint(&mut self, hint: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_placeholder(hint, window, cx);
    }
}

impl Hinted for TextareaState {
    fn hint(&mut self, hint: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        self.set_placeholder(hint, window, cx);
    }
}
