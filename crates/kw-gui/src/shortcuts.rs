//! Shortcuts in the window: which keys do what, and the dialog that changes them.

use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    App, Context, Global, KeyBinding, KeyBindingContextPredicate, Keystroke, KeystrokeEvent, Modifiers, MouseButton,
    Subscription, Window, div,
};
use gpui_component::kbd::Kbd;
use kw_core::keys::{Effective, Keyboard, Keyed, Scope, Shortcut, allowed, conflicts, effective};
use kw_core::settings::Settings;

use crate::commands::{COMMANDS, Command, Does, LOCAL, NUMBERED, menus};
use crate::settings::{Row, SettingsForm, beside, in_order};
use crate::shell::{NextChoice, NextRow, NextValue, PreviousChoice, PreviousRow, PreviousValue, Shell};
use crate::theme::{self, Palette, dp};
use crate::{commands, editor, review, terminal};

/// Worktrees and tabs have the numbers from 1 to this one.
const NUMBERS: usize = 9;

/// Commands with usual shortcuts from after 0.1.1. Until then users could give the same ones to others.
const LATE: &[&str] = &["settings", "all_worktrees", "next_news"];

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
        yields: LATE.contains(&command.id),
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
        let name = all().find(|command| command.id == other.id).map_or(other.id, |command| command.shown());
        Some(t!(
            "{shown} is already used for \u{201c}{name}\u{201d}",
            shown = shown(shortcut, other.is_numbered),
            name = name
        ))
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
fn in_dialogs() -> [KeyBinding; 8] {
    [
        KeyBinding::new("tab", NextChoice, Some("Dialog")),
        KeyBinding::new("shift-tab", PreviousChoice, Some("Dialog")),
        // Before a text of several lines takes them to indent.
        KeyBinding::new("tab", NextChoice, Some("Dialog > Input")),
        KeyBinding::new("shift-tab", PreviousChoice, Some("Dialog > Input")),
        KeyBinding::new("down", NextRow, Some("Dialog > Input")),
        KeyBinding::new("up", PreviousRow, Some("Dialog > Input")),
        KeyBinding::new("right", NextValue, Some("Dialog > Input")),
        KeyBinding::new("left", PreviousValue, Some("Dialog > Input")),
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
    if is_numbered { t!("{text} to {last}", text = text, last = NUMBERS) } else { text }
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
pub(crate) enum Slot {
    /// They take the place of all others.
    All,
    /// They take the place of this one.
    One(usize),
    New,
}

/// What the arrows to the sides have chosen in the row of a command.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Piece {
    /// Nothing of its own: Enter is for all of its keys.
    #[default]
    Row,
    Keys(Slot),
    Reset,
}

/// What the user has pressed for one of the shortcuts of a command, until the file has taken or refused it.
pub(crate) struct Edit {
    id: &'static str,
    /// It takes the place of the chosen one as soon as it is shown.
    new: Option<Shortcut>,
    /// What the command had before each of the changes, and which of these was chosen. It is so again when one is refused.
    before: Vec<(Vec<Shortcut>, usize)>,
    /// What was chosen by that. When something else is by now, the user has gone on.
    piece: Piece,
}

impl Edit {
    /// Which one of these is chosen now? `was` is the one that was until now.
    fn place(&mut self, own: &[Shortcut], was: Option<&Shortcut>) -> Option<usize> {
        let place = |of: Option<&Shortcut>| own.iter().position(|own| Some(own) == of);
        if let Some(at) = place(self.new.take().as_ref()) {
            return Some(at);
        }
        let before = self.before.iter().rev().find(|(before, _)| before == own).map(|(_, nth)| *nth);
        let replaced = || self.before.last().and_then(|(before, nth)| place(before.get(*nth)));
        // The one that was to be replaced is there again when it was refused, also when the file has them in another order.
        before.or_else(replaced).or_else(|| place(was))
    }
}

pub(crate) struct Recording {
    pub(crate) id: &'static str,
    slot: Slot,
    /// What the command had when it began: the slot is a place among these.
    before: Vec<Shortcut>,
    _keys: Subscription,
}

/// Commands that have all these words in what the dialog shows of them.
fn found(text: &str, keys: &Keys) -> Vec<&'static Command> {
    let words: Vec<_> = text.split_whitespace().map(str::to_lowercase).collect();
    let is_found = |command: &&Command| {
        let own = keys.of_command(command.id).iter().map(|own| format!("{own} {}", shown(own, false)));
        let own = own.collect::<Vec<_>>().join(" ");
        let all = format!("{} {own}", command.words()).to_lowercase();
        words.iter().all(|word| all.contains(word))
    };
    let mut found: Vec<_> = all().filter(|command| command.is_here()).filter(is_found).collect();
    in_order(&mut found);
    found
}

impl Shell {
    /// Binds the keys again when the user has chosen others, here or in the file.
    pub(crate) fn follow_keys(&mut self, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        let has = |settings: &Settings, id: &str| settings.keys.get(id).cloned();
        // Another change can still be on its way, but the shortcuts of this command are not among it.
        let is_settled = |edit: &Edit| {
            let sent = store.sent_settings.as_ref();
            has(&store.settled, edit.id) == has(&store.settings, edit.id)
                && sent.is_none_or(|(from, to)| has(from, edit.id) == has(to, edit.id))
        };
        let is_settled = self.settings_form().and_then(|form| form.edit.as_ref()).is_none_or(is_settled);
        if self.keys.are_bound && store.settings.keys == self.keys.chosen {
            self.forget_edit(is_settled);
            return;
        }
        let switches = commands::Switches::of(store);
        let keys = Keys::of(store.settings.keys.clone());
        let row_at = |shell: &Self, cx: &App| shell.setting_rows(cx).get(shell.settings_form()?.at).map(|row| row.id());
        let chosen = row_at(self, cx);
        self.keep_piece(&keys, cx);
        self.forget_edit(is_settled);
        self.keys = keys;
        if row_at(self, cx) != chosen {
            let at = self.setting_rows(cx).iter().position(|row| Some(row.id()) == chosen);
            if let Some(form) = self.settings_form_mut() {
                // When the search does not find it any more, another one is at its place, and nobody has chosen that.
                form.at = at.unwrap_or(usize::MAX);
            }
        }
        bind(&self.keys.now, cx);
        self.keys.are_bound = true;
        // macOS shows the keys in the menus, as they were when these were made.
        cx.set_menus(menus(switches));
    }

    /// What comes after that is no answer to the change any more.
    fn forget_edit(&mut self, is_settled: bool) {
        if let Some(form) = self.settings_form_mut().filter(|_| is_settled) {
            form.edit = None;
        }
    }

    /// The shortcut that the arrows have chosen stays the chosen one, also when the file has it in another place now. When
    /// the user has pressed another one for it, that is chosen, and the one before when the file does not take it.
    fn keep_piece(&mut self, new: &Keys, cx: &App) {
        let edit = self.settings_form_mut().and_then(|form| form.edit.take());
        let Some(form) = self.settings_form() else { return };
        let Piece::Keys(Slot::One(nth)) = form.piece else { return };
        let Some(Row::Keys(command)) = self.setting_rows(cx).into_iter().nth(form.at) else { return };
        let (own, chosen) = (new.of_command(command.id), form.piece);
        let was = self.keys.of_command(command.id).get(nth);
        let mut edit = edit.filter(|edit| edit.id == command.id && edit.piece == chosen);
        let place = || own.iter().position(|own| Some(own) == was);
        let at = edit.as_mut().map_or_else(place, |edit| edit.place(own, was));
        // Without it only the place for one more is left, because the row would stand for all of them.
        let piece = Piece::Keys(at.map_or(Slot::New, Slot::One));
        if let Some(form) = self.settings_form_mut() {
            form.piece = piece;
            form.edit = edit.map(|edit| Edit { piece, ..edit });
        }
    }

    pub(crate) fn found_keys(&self, text: &str) -> Vec<&'static Command> {
        found(text, &self.keys)
    }

    fn place_of_keys(&self, id: &str, cx: &App) -> Option<usize> {
        self.setting_rows(cx).iter().position(|row| row.is_of(id))
    }

    pub(crate) fn record(&mut self, id: &'static str, slot: Slot, window: &mut Window, cx: &mut Context<Self>) {
        if !self.may_set(cx) {
            return;
        }
        let at = self.place_of_keys(id, cx);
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
        let before = self.keys.of_command(id).to_vec();
        let Some(form) = self.settings_form_mut() else { return };
        form.at = at.unwrap_or(form.at);
        form.error = None;
        form.recording = Some(Recording { id, slot, before, _keys: keys });
        // An input method would keep letters for itself.
        self.modal_focus.focus(window, cx);
        cx.notify();
    }

    /// Returns whether the keys were for the recording.
    fn hear(&mut self, keystroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(form) = self.settings_form() else { return false };
        let Some(Recording { id, slot, before, .. }) = &form.recording else { return false };
        let (id, slot) = (*id, *slot);
        // Another shortcut may stand in the place that was chosen.
        if *before != self.keys.of_command(id) {
            let moved = t!("The shortcuts of this command have changed meanwhile, so nothing was done. Choose again.");
            self.end_recording(Some(moved.to_owned()), window, cx);
            return true;
        }
        let Some(shortcut) = pressed(keystroke) else { return true };
        if shortcut.key == "escape" && keystroke.modifiers == Modifiers::default() {
            self.end_recording(None, window, cx);
            return true;
        }
        if shortcut.key == "backspace" && keystroke.modifiers == Modifiers::default() {
            self.end_recording(None, window, cx);
            self.take_keys(id, slot, cx);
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
                    if let (Slot::One(nth), Some(form)) = (slot, self.settings_form_mut()) {
                        let piece = form.piece;
                        let last = form.edit.take().filter(|edit| edit.id == id && edit.piece == piece);
                        let mut before = last.map(|edit| edit.before).unwrap_or_default();
                        before.push((own.clone(), nth));
                        form.edit = Some(Edit { id, new: Some(new.clone()), before, piece });
                    }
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
        if let Some(form) = self.settings_form_mut() {
            form.error = Some(error);
        }
        cx.notify();
        true
    }

    /// Takes a shortcut of a command away, or all of them.
    fn take_keys(&mut self, id: &'static str, slot: Slot, cx: &mut Context<Self>) {
        let mut own = self.keys.of_command(id).to_vec();
        match slot {
            Slot::All => own.clear(),
            Slot::One(nth) if nth < own.len() => drop(own.remove(nth)),
            Slot::One(_) | Slot::New => return,
        }
        self.set_keys(id, own, cx);
        if let Some(form) = self.settings_form_mut() {
            (form.piece, form.recording) = (Piece::Row, None);
        }
    }

    /// What can be chosen in the row of a command, from left to right.
    fn pieces(&self, id: &str) -> Vec<Piece> {
        let own = (0..self.keys.of_command(id).len()).map(|nth| Piece::Keys(Slot::One(nth)));
        let reset = self.keys.chosen.contains_key(id).then_some(Piece::Reset);
        std::iter::once(Piece::Row).chain(own).chain([Piece::Keys(Slot::New)]).chain(reset).collect()
    }

    pub(crate) fn step_piece(&mut self, id: &'static str, step: isize, cx: &mut Context<Self>) {
        let pieces = self.pieces(id);
        let Some(form) = self.settings_form_mut() else { return };
        let at = pieces.iter().position(|piece| *piece == form.piece).unwrap_or_default();
        form.piece = pieces.get(beside(at, step, pieces.len())).copied().unwrap_or_default();
        cx.notify();
    }

    pub(crate) fn accept_piece(&mut self, id: &'static str, window: &mut Window, cx: &mut Context<Self>) {
        match self.settings_form().map(|form| form.piece).unwrap_or_default() {
            Piece::Row => self.record(id, Slot::All, window, cx),
            Piece::Keys(slot) => self.record(id, slot, window, cx),
            Piece::Reset => self.reset_keys(id, cx),
        }
    }

    pub(crate) fn end_recording(&mut self, error: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.settings_form_mut() else { return };
        (form.recording, form.is_on_row, form.error) = (None, true, error);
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
        // Another command may have taken them meanwhile. One that yields goes without them then, as from the beginning.
        let refusal = keyed.usual.iter().find_map(|usual| self.keys.refusal(keyed, usual)).filter(|_| !keyed.yields);
        let usual = keyed.usual.clone();
        if let Some(form) = self.settings_form_mut() {
            form.piece = Piece::Row;
        }
        if refusal.is_none() {
            self.set_keys(id, usual, cx);
        }
        let at = self.place_of_keys(id, cx);
        if let Some(form) = self.settings_form_mut() {
            (form.at, form.error, form.recording) = (at.unwrap_or(form.at), refusal, None);
        }
        cx.notify();
    }

    pub(crate) fn open_settings(&self, cx: &mut Context<Self>) {
        self.store.update(cx, |store, cx| store.open_settings(cx));
    }

    pub(crate) fn keys_row(
        &self,
        command: &'static Command,
        is_chosen: bool,
        form: &SettingsForm,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let (palette, id) = (Palette::get(cx), command.id);
        let slot = form.recording.as_ref().filter(|recording| recording.id == id).map(|recording| recording.slot);
        let own = self.keys.of_command(id);
        let is_numbered = matches!(command.does, Does::Numbered(_));
        let small = |id: (&'static str, usize), text: &'static str| {
            let button = div().id(id).flex_none().px(dp(5.0)).rounded(theme::ROUND).cursor_pointer();
            button.text_color(palette.faint).hover(|style| style.bg(palette.hover).text_color(palette.text)).child(text)
        };
        let listens = || {
            div().min_w_0().text_color(palette.dim).child(match slot {
                Some(Slot::New) => t!("Press the keys\u{2026} Esc cancels"),
                _ => t!("Press the keys\u{2026} Esc cancels, Backspace takes them away"),
            })
        };
        let is_at = |piece: Piece| is_chosen && form.piece == piece;
        let edge = |piece| if is_at(piece) { palette.text } else { gpui::transparent_black() };
        let caps = own.iter().enumerate().map(|(nth, shortcut)| {
            if slot == Some(Slot::One(nth)) {
                return listens().into_any_element();
            }
            let cap = div()
                .id(("keys-cap", nth))
                .px(dp(6.0))
                .py(dp(1.0))
                .border_1()
                .border_color(if is_at(Piece::Keys(Slot::One(nth))) { palette.text } else { palette.line })
                .rounded(theme::ROUND)
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .child(shown(shortcut, is_numbered))
                .on_click(cx.listener(move |shell, _, window, cx| shell.record(id, Slot::One(nth), window, cx)));
            let remove = small(("keys-remove", nth), "\u{d7}").on_click(cx.listener(move |shell, _, _, cx| {
                shell.take_keys(id, Slot::One(nth), cx);
            }));
            div().flex().items_center().child(cap).child(remove).into_any_element()
        });
        let mut keys: Vec<_> =
            if slot == Some(Slot::All) { vec![listens().into_any_element()] } else { caps.collect() };
        if slot == Some(Slot::New) {
            keys.push(listens().into_any_element());
        }
        let add = small(("keys-add", 0), "+").border_1().border_color(edge(Piece::Keys(Slot::New)));
        let add = add.on_click(cx.listener(move |shell, _, window, cx| shell.record(id, Slot::New, window, cx)));
        let is_changed = self.keys.chosen.contains_key(id);
        let reset = small(("keys-reset", 0), t!("Reset")).border_1().border_color(edge(Piece::Reset));
        let reset = reset.on_click(cx.listener(move |shell, _, _, cx| shell.reset_keys(id, cx)));
        let pieces = div().flex().items_center().gap(dp(6.0)).min_w_0().when(is_changed, |row| row.child(reset));
        let pieces = pieces.children(keys).child(add);
        div()
            .id(id)
            .flex()
            .flex_col()
            .flex_none()
            .px(dp(8.0))
            .py(dp(4.0))
            .rounded(theme::ROUND)
            .when(is_chosen, |row| row.bg(palette.selected))
            .when(!self.may_set(cx), |row| row.opacity(0.5))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |shell, _, window, cx| {
                    shell.pick_setting(Row::Keys(command), window, cx);
                }),
            )
            .child(
                div()
                    .flex()
                    // What has no room beside the name goes below it.
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(dp(6.0))
                    // As high as the keys, so that it stays where it is when they are not beside it.
                    .child(div().flex_1().min_w(dp(200.0)).py(dp(2.0)).truncate().child(command.shown()))
                    .child(pieces),
            )
            .children(Self::problem(form.error.as_deref().filter(|_| is_chosen), palette))
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    #[test]
    fn given_shortcut_that_the_file_refuses_and_has_in_another_order_when_looking_for_the_chosen_one_then_it_is_the_old()
     {
        // Given
        let [one, other] = ["cmd+d", "cmd+alt+x"].map(|text| text.parse::<Shortcut>().unwrap());
        // The other one is pressed for the first, so that only it is left until the answer comes.
        let before = vec![(vec![one.clone(), other.clone()], 0)];
        let mut edit = Edit { id: "split_right", new: Some(other.clone()), before, piece: Piece::Keys(Slot::One(0)) };
        let shown = edit.place(std::slice::from_ref(&other), Some(&one));

        // When
        let refused = edit.place(&[other.clone(), one], Some(&other));

        // Then
        assert_eq!((shown, refused), (Some(0), Some(1)));
    }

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

    #[rstest]
    #[case::settings("settings", "cmd+,")]
    #[case::all_worktrees("all_worktrees", "cmd+alt+m")]
    #[case::next_news("next_news", "cmd+alt+n")]
    fn given_command_newer_than_the_choice_of_the_user_when_they_have_its_keys_elsewhere_then_these_stay_there(
        #[case] late: &str,
        #[case] keys: &str,
    ) {
        // Given
        let chosen = BTreeMap::from([("changes".to_owned(), vec![keys.to_owned()])]);

        // When
        let (now, problems) = effective(&table(true), &chosen, Keyboard::Mac);

        // Then
        assert_eq!((now["changes"].len(), now[late].len(), problems), (1, 0, Vec::new()));
    }
}
