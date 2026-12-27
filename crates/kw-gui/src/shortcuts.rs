//! Shortcuts in the window: which keys do what, and the dialog that changes them.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Global, KeyBinding, KeyBindingContextPredicate, Keystroke, KeystrokeEvent, Modifiers,
    Pixels, Point, ScrollHandle, Subscription, Window, div,
};
use gpui_component::input::Input;
use gpui_component::kbd::Kbd;
use kw_core::keys::{Effective, Keyboard, Keyed, Scope, Shortcut, allowed, conflicts, effective};

use crate::commands::{COMMANDS, Command, Does, LOCAL, NUMBERED, PLACES, menus};
use crate::dialogs::{Field, Modal};
use crate::shell::{NextChoice, NextRow, PreviousChoice, PreviousRow, Shell};
use crate::theme::{self, Palette, dp};
use crate::{commands, editor, review, terminal};

/// Worktrees and tabs have the numbers from 1 to this one.
const NUMBERS: usize = 9;

fn all() -> impl Iterator<Item = &'static Command> {
    NUMBERED.iter().chain(COMMANDS).chain(LOCAL)
}

/// The commands with the keys they have on this system when nobody has chosen others.
pub fn table(is_mac: bool) -> Vec<Keyed> {
    let keyed = |command: &'static Command| Keyed {
        id: command.id,
        scope: command.scope,
        // A test reads them all.
        usual: command.keys[usize::from(!is_mac)].iter().filter_map(|text| text.parse().ok()).collect(),
        is_numbered: matches!(command.does, Does::Numbered(_)),
    };
    all().map(keyed).collect()
}

const KEYBOARD: Keyboard = if cfg!(target_os = "macos") { Keyboard::Mac } else { Keyboard::Other };

/// What counts now.
pub(crate) struct Keys {
    table: Vec<Keyed>,
    now: Effective,
    chosen: BTreeMap<String, Vec<String>>,
    /// They count for the whole application, so those of the last window may still be there.
    are_bound: bool,
    pub(crate) problems: Vec<String>,
}

impl Default for Keys {
    fn default() -> Self {
        Self::of(BTreeMap::new())
    }
}

impl Keys {
    fn of(chosen: BTreeMap<String, Vec<String>>) -> Self {
        let table = table(cfg!(target_os = "macos"));
        let (now, problems) = effective(&table, &chosen, KEYBOARD);
        Self { table, now, chosen, are_bound: false, problems }
    }

    fn of_command(&self, id: &str) -> &[Shortcut] {
        self.now.get(id).map_or(&[], Vec::as_slice)
    }

    fn keyed(&self, id: &str) -> Option<&Keyed> {
        self.table.iter().find(|keyed| keyed.id == id)
    }

    /// Why this command cannot have this shortcut, when it cannot.
    fn refusal(&self, keyed: &Keyed, shortcut: &Shortcut) -> Option<String> {
        let other = *conflicts(&self.table, &self.now, keyed, shortcut).first()?;
        let name = all().find(|command| command.id == other.id).map_or(other.id, |command| command.name);
        Some(format!("{} is already used for \u{201c}{name}\u{201d}", shown(shortcut, other.is_numbered)))
    }
}

/// The bindings of the fields and lists from `gpui_component`, which stay as they are.
struct Base(Vec<KeyBinding>);

impl Global for Base {}

/// Gives the usual keys to a new application.
pub fn install(cx: &mut App) {
    let base = cx.key_bindings().borrow().bindings().cloned().collect();
    cx.set_global(Base(base));
    bind(&Keys::default().now, cx);
}

fn bind(now: &Effective, cx: &mut App) {
    let base = cx.global::<Base>().0.clone();
    cx.clear_key_bindings();
    cx.bind_keys(base);
    let own: Vec<_> = all().flat_map(|command| bindings(command, now, cx)).collect();
    cx.bind_keys(own);
    cx.bind_keys(in_dialogs());
}

fn bindings(command: &Command, now: &Effective, cx: &App) -> Vec<KeyBinding> {
    let contexts: &[Option<&str>] = match command.scope {
        Scope::Everywhere => &[None],
        // The same keys go on to the next place while somebody looks for text.
        Scope::Terminal if command.id == commands::FIND => &[Some(terminal::CONTEXT), Some(terminal::FINDING)],
        Scope::Terminal => &[Some(terminal::CONTEXT)],
        Scope::Finding => &[Some(terminal::FINDING)],
        Scope::Editor => &[Some(editor::CONTEXT)],
        Scope::Review => &[Some(review::CONTEXT)],
    };
    let load = |shortcut: &Shortcut, action, context: Option<&str>| {
        let context = context.map(KeyBindingContextPredicate::parse).transpose().ok()?.map(Rc::new);
        // GPUI knows every key that the core lets through.
        KeyBinding::load(&for_gpui(shortcut), action, context, false, None, cx).ok()
    };
    let mut all = Vec::new();
    for shortcut in now.get(command.id).into_iter().flatten() {
        for context in contexts {
            match command.does {
                Does::Once(action) => all.extend(load(shortcut, action(), *context)),
                Does::Numbered(action) => {
                    all.extend(
                        (0..NUMBERS).filter_map(|nth| load(&shortcut.with_number(nth + 1), action(nth), *context)),
                    );
                }
            }
        }
    }
    all
}

/// How to get around in dialogs is not for choice, so that nobody is locked in.
fn in_dialogs() -> [KeyBinding; 6] {
    [
        KeyBinding::new("tab", NextChoice, Some("Dialog")),
        KeyBinding::new("shift-tab", PreviousChoice, Some("Dialog")),
        // Before a text of several lines takes them to indent.
        KeyBinding::new("tab", NextChoice, Some("Dialog > Input")),
        KeyBinding::new("shift-tab", PreviousChoice, Some("Dialog > Input")),
        KeyBinding::new("down", NextRow, Some("Dialog > Input")),
        KeyBinding::new("up", PreviousRow, Some("Dialog > Input")),
    ]
}

fn for_gpui(shortcut: &Shortcut) -> String {
    let Shortcut { cmd, ctrl, alt, shift, key } = shortcut;
    let held = [(*cmd, "cmd-"), (*ctrl, "ctrl-"), (*alt, "alt-"), (*shift, "shift-")];
    held.into_iter().filter(|(is_held, _)| *is_held).map(|(_, name)| name).chain([key.as_str()]).collect()
}

fn stroke(shortcut: &Shortcut) -> Keystroke {
    let Shortcut { cmd, ctrl, alt, shift, key } = shortcut.clone();
    let modifiers = Modifiers { control: ctrl, alt, shift, platform: cmd, function: false };
    Keystroke { modifiers, key, key_char: None }
}

/// As the system writes it.
fn shown(shortcut: &Shortcut, is_numbered: bool) -> String {
    let text = Kbd::format(&stroke(shortcut));
    if is_numbered { format!("{text} to {NUMBERS}") } else { text }
}

/// Nothing while only keys such as Shift are held.
fn pressed(keystroke: &Keystroke) -> Option<Shortcut> {
    let Modifiers { control, alt, shift, platform, .. } = keystroke.modifiers;
    let key = keystroke.key.to_lowercase();
    let is_only_held = ["shift", "control", "ctrl", "alt", "platform", "cmd", "function", "fn", "capslock"];
    (!key.is_empty() && !is_only_held.contains(&key.as_str())).then_some(Shortcut {
        cmd: platform,
        ctrl: control,
        alt,
        shift,
        key,
    })
}

/// What the next keys are for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Slot {
    /// They take the place of all others.
    All,
    /// They take the place of this one.
    One(usize),
    New,
}

struct Recording {
    id: &'static str,
    slot: Slot,
    _keys: Subscription,
}

pub(crate) struct KeysForm {
    query: Field,
    at: usize,
    scroll: ScrollHandle,
    recording: Option<Recording>,
    error: Option<String>,
}

impl KeysForm {
    pub(crate) fn step(&mut self, step: isize, count: usize) {
        self.at = self.at.checked_add_signed(step).unwrap_or(0).min(count.saturating_sub(1));
        self.error = None;
    }
}

/// Commands that have all these words in what the dialog shows of them.
fn found(text: &str, keys: &Keys) -> Vec<&'static Command> {
    let words: Vec<_> = text.split_whitespace().map(str::to_lowercase).collect();
    let is_found = |command: &&Command| {
        let own = keys.of_command(command.id).iter().map(|own| format!("{own} {}", shown(own, false)));
        let own = own.collect::<Vec<_>>().join(" ");
        let all = format!("{} {} {} {own}", command.name, command.id, command.place.name()).to_lowercase();
        words.iter().all(|word| all.contains(word))
    };
    let mut found: Vec<_> = all().filter(is_found).collect();
    found.sort_by_key(|command| PLACES.iter().position(|place| *place == command.place));
    found
}

impl Shell {
    /// Binds the keys again when the user has chosen others, here or in the file.
    pub(crate) fn follow_keys(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        if self.keys.are_bound && store.settings.keys == self.keys.chosen {
            return;
        }
        let switches = commands::Switches::of(store);
        self.keys = Keys::of(store.settings.keys.clone());
        bind(&self.keys.now, cx);
        self.keys.are_bound = true;
        // macOS shows the keys in the menus, as they were when these were made.
        cx.set_menus(menus(switches));
    }

    pub(crate) fn show_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let query = self.field("Name of a command, or keys such as cmd+d", window, cx, |shell, _, cx| {
            if let Some(Modal::Keys(form)) = &mut shell.modal {
                (form.at, form.error) = (0, None);
                form.scroll.scroll_to_item(0);
                shell.modal_scroll.set_offset(Point::default());
                cx.notify();
            }
        });
        query.input.update(cx, |input, cx| input.focus(window, cx));
        let form = KeysForm { query, at: 0, scroll: ScrollHandle::new(), recording: None, error: None };
        self.show(Modal::Keys(Box::new(form)), window, cx);
    }

    fn found_keys(&self, cx: &App) -> Vec<&'static Command> {
        let Some(Modal::Keys(form)) = &self.modal else { return Vec::new() };
        found(&form.query.input.read(cx).value(), &self.keys)
    }

    pub(crate) fn count_keys(&self, cx: &App) -> usize {
        self.found_keys(cx).len()
    }

    /// Lets the chosen row be seen. Names of groups are lines of the list, too.
    pub(crate) fn reveal_keys(&self, cx: &App) {
        let Some(Modal::Keys(form)) = &self.modal else { return };
        let found = self.found_keys(cx);
        let before = found.iter().take(form.at + 1);
        let groups = PLACES.iter().filter(|place| before.clone().any(|command| command.place == **place)).count();
        form.scroll.scroll_to_item(form.at + groups);
        // In a small window all of the dialog scrolls, and the list is at its end.
        self.modal_scroll.scroll_to_bottom();
    }

    /// Enter asks for the keys of the chosen command.
    pub(crate) fn accept_keys(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Keys(form)) = &self.modal else { return };
        if let Some(command) = self.found_keys(cx).get(form.at) {
            self.record(command.id, Slot::All, window, cx);
        }
    }

    fn record(&mut self, id: &'static str, slot: Slot, window: &mut Window, cx: &mut Context<Self>) {
        let at = self.found_keys(cx).iter().position(|command| command.id == id);
        let (own, shell) = (window.window_handle(), cx.weak_entity());
        // Before anything else gets them: the keys may do something already, also in the menu of macOS.
        let keys = cx.intercept_keystrokes(move |event: &KeystrokeEvent, window, cx| {
            if window.window_handle() != own {
                return;
            }
            // Nobody listens any more when the window is gone.
            let is_heard = shell.update(cx, |shell, cx| shell.hear(&event.keystroke, window, cx));
            if is_heard.unwrap_or(false) {
                cx.stop_propagation();
            }
        });
        let Some(Modal::Keys(form)) = &mut self.modal else { return };
        form.at = at.unwrap_or(form.at);
        form.error = None;
        form.recording = Some(Recording { id, slot, _keys: keys });
        // An input method would keep letters for itself.
        self.modal_focus.focus(window, cx);
        cx.notify();
    }

    /// Returns whether the keys were for the recording.
    fn hear(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(Modal::Keys(form)) = &self.modal else { return false };
        let Some(Recording { id, slot, .. }) = &form.recording else { return false };
        let (id, slot) = (*id, *slot);
        let Some(shortcut) = pressed(keystroke) else { return true };
        if shortcut.key == "escape" && keystroke.modifiers == Modifiers::default() {
            self.end_recording(None, window, cx);
            return true;
        }
        let Some(keyed) = self.keys.keyed(id) else { return true };
        let read =
            shortcut.to_string().parse::<Shortcut>().and_then(|new| allowed(&self.keys.table, keyed, &new, KEYBOARD));
        let error = match read {
            Err(why) => why.to_string(),
            Ok(new) => match self.keys.refusal(keyed, &new) {
                Some(why) => why,
                None => {
                    let mut own = self.keys.of_command(id).to_vec();
                    match slot {
                        Slot::All => own = vec![new],
                        Slot::One(nth) if nth < own.len() => own[nth] = new,
                        Slot::One(_) | Slot::New => own.push(new),
                    }
                    self.end_recording(None, window, cx);
                    self.set_keys(id, own, cx);
                    return true;
                }
            },
        };
        if let Some(Modal::Keys(form)) = &mut self.modal {
            form.error = Some(error);
        }
        cx.notify();
        true
    }

    fn end_recording(&mut self, error: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Keys(form)) = &mut self.modal else { return };
        (form.recording, form.error) = (None, error);
        let input = form.query.input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn set_keys(&mut self, id: &'static str, mut own: Vec<Shortcut>, cx: &mut Context<Self>) {
        let mut seen = Vec::new();
        own.retain(|shortcut| {
            let is_new = !seen.contains(shortcut);
            seen.push(shortcut.clone());
            is_new
        });
        let is_usual = self.keys.keyed(id).is_some_and(|keyed| keyed.usual == own);
        self.store.update(cx, |store, cx| {
            store.change_settings(
                |settings| {
                    if is_usual {
                        settings.keys.remove(id);
                    } else {
                        settings.keys.insert(id.to_owned(), own.iter().map(ToString::to_string).collect());
                    }
                },
                cx,
            );
        });
    }

    fn reset_keys(&mut self, id: &'static str, cx: &mut Context<Self>) {
        let Some(keyed) = self.keys.keyed(id) else { return };
        // Another command may have taken them meanwhile.
        let refusal = keyed.usual.iter().find_map(|usual| self.keys.refusal(keyed, usual));
        let usual = keyed.usual.clone();
        if refusal.is_none() {
            self.set_keys(id, usual, cx);
        }
        let at = self.found_keys(cx).iter().position(|command| command.id == id);
        if let Some(Modal::Keys(form)) = &mut self.modal {
            (form.at, form.error, form.recording) = (at.unwrap_or(form.at), refusal, None);
        }
        cx.notify();
    }

    pub(crate) fn open_settings(&self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.open_settings(cx));
    }

    pub(crate) fn keys_sheet(&self, form: &KeysForm, high: Pixels, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let mut lines = Vec::new();
        let mut group = None;
        for (at, command) in self.found_keys(cx).into_iter().enumerate() {
            if group != Some(command.place) {
                group = Some(command.place);
                let head = div().px(dp(8.0)).pt(dp(10.0)).pb(dp(3.0)).text_size(theme::SMALL);
                lines.push(head.text_color(palette.faint).child(command.place.name()).into_any_element());
            }
            lines.push(self.keys_row(command, at, form, cx).into_any_element());
        }
        let is_empty = lines.is_empty();
        let list = div()
            .id("keys")
            .flex()
            .flex_col()
            .h(high)
            .overflow_y_scroll()
            .track_scroll(&form.scroll)
            .children(lines)
            .when(is_empty, |list| list.text_color(palette.faint).child("No command has this name or these keys."));
        let file = self.button("open-settings", "Open settings.toml", false, cx);
        let close = self.button("close", "Close", false, cx);
        let hint = "Enter: other keys for the chosen command";
        Self::sheet("Keyboard shortcuts")
            .child(Input::new(&form.query.input))
            .child(list)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(dp(8.0))
                    .pt(dp(6.0))
                    .child(file.on_click(cx.listener(|shell, _, _, cx| shell.open_settings(cx))))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(theme::SMALL)
                            .text_color(palette.faint)
                            .child(hint),
                    )
                    .child(close.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx)))),
            )
            .into_any_element()
    }

    fn keys_row(&self, command: &'static Command, at: usize, form: &KeysForm, cx: &Context<Self>) -> impl IntoElement {
        let (palette, id) = (Palette::get(cx), command.id);
        let is_chosen = at == form.at;
        let slot = form.recording.as_ref().filter(|recording| recording.id == id).map(|recording| recording.slot);
        let own = self.keys.of_command(id);
        let is_numbered = matches!(command.does, Does::Numbered(_));
        let small = |id: (&'static str, usize), text: &'static str| {
            let button = div().id(id).flex_none().px(dp(5.0)).rounded(theme::ROUND).cursor_pointer();
            button.text_color(palette.faint).hover(|style| style.bg(palette.hover).text_color(palette.text)).child(text)
        };
        let listens = || div().text_color(palette.dim).child("Press the keys\u{2026} Esc cancels");
        let caps = own.iter().enumerate().map(|(nth, shortcut)| {
            if slot == Some(Slot::One(nth)) {
                return listens().into_any_element();
            }
            let cap = div()
                .id(("keys-cap", nth))
                .px(dp(6.0))
                .py(dp(1.0))
                .border_1()
                .border_color(palette.line)
                .rounded(theme::ROUND)
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .child(shown(shortcut, is_numbered))
                .on_click(cx.listener(move |shell, _, window, cx| shell.record(id, Slot::One(nth), window, cx)));
            let remove = small(("keys-remove", nth), "\u{d7}").on_click(cx.listener(move |shell, _, _, cx| {
                let mut own = shell.keys.of_command(id).to_vec();
                if nth < own.len() {
                    own.remove(nth);
                }
                shell.set_keys(id, own, cx);
            }));
            div().flex().items_center().child(cap).child(remove).into_any_element()
        });
        let mut keys: Vec<_> =
            if slot == Some(Slot::All) { vec![listens().into_any_element()] } else { caps.collect() };
        if slot == Some(Slot::New) {
            keys.push(listens().into_any_element());
        }
        let add = small(("keys-add", 0), "+");
        let add = add.on_click(cx.listener(move |shell, _, window, cx| shell.record(id, Slot::New, window, cx)));
        let is_changed = self.keys.chosen.contains_key(id);
        let reset = small(("keys-reset", 0), "Reset");
        let reset = reset.on_click(cx.listener(move |shell, _, _, cx| shell.reset_keys(id, cx)));
        div()
            .id(id)
            .flex()
            .flex_col()
            .flex_none()
            .px(dp(8.0))
            .py(dp(4.0))
            .rounded(theme::ROUND)
            .when(is_chosen, |row| row.bg(palette.selected))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(dp(6.0))
                    .child(div().flex_1().min_w_0().truncate().child(command.name))
                    .when(is_changed, |row| row.child(reset))
                    .children(keys)
                    .child(add),
            )
            .children(Self::problem(form.error.as_deref().filter(|_| is_chosen), palette))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::mac(true, 0)]
    #[case::linux(false, 1)]
    fn given_usual_shortcuts_when_reading_them_then_each_can_be_and_none_is_in_the_way(
        #[case] is_mac: bool,
        #[case] system: usize,
    ) {
        // Given
        let table = table(is_mac);

        // When
        let as_chosen = table
            .iter()
            .map(|keyed| (keyed.id.to_owned(), keyed.usual.iter().map(ToString::to_string).collect::<Vec<_>>()));
        let keyboard = [Keyboard::Mac, Keyboard::Other][system];
        let (now, problems) = effective(&table, &as_chosen.collect(), keyboard);

        // Then
        let written = all().map(|command| command.keys[system].len()).sum::<usize>();
        assert_eq!(now.values().map(Vec::len).sum::<usize>(), written);
        assert_eq!((now.len(), problems), (all().count(), Vec::new()));
    }
}
