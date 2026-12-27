//! The dialog that puts the settings, encrypted, into a repository of the user, and brings them back.

use std::time::Duration;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Div, InteractiveElement, IntoElement, ParentElement, ScrollHandle,
    SharedString, Stateful, StatefulInteractiveElement, Styled, Window, div,
};
use gpui_component::input::{InputEvent, InputState};
use kw_app::api::{Failure, FailureKind, Reply, Request};
use kw_app::backup::BackUp;
use kw_core::backup::{BRANCH, BackupView, Kept, Origin, Readers, Secret, Shelf, address, date};
use kw_core::path::one_line;

use crate::dialogs::{Field, Modal};
use crate::settings::{beside, switch};
use crate::shell::Shell;
use crate::sidebar::ago;
use crate::store::now;
use crate::theme::{self, Palette, dp};
use crate::words::Hinted;

/// After the last letter of an address, before anybody is asked about it.
const TYPED: Duration = Duration::from_millis(600);
/// Changes that are named. More would hide the buttons.
const NAMED: usize = 8;
const ORIGINS: usize = 6;

/// The address in the field, also of a folder below the home of the user.
fn typed(text: &str) -> Result<String, String> {
    let home = text.trim().strip_prefix("~/").and_then(|rest| Some(std::env::home_dir()?.join(rest)));
    home.map_or_else(|| address(text), |folder| address(&folder.to_string_lossy()))
}

/// Why the password is typed once more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Again {
    /// The repository has no backups yet.
    First,
    /// Another one counts from now on.
    New,
}

/// What Enter does. The arrows choose it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Does {
    BackUp,
    List,
    Automatic,
    NewPassword,
    Undo,
}

pub(crate) struct BackupsForm {
    does: Does,
    repository: Field,
    /// Of the address that was asked about.
    readers: Option<(String, Readers)>,
    origins: Vec<Origin>,
    password: Field,
    again: Field,
    asks_again: Option<Again>,
    is_automatic: bool,
    /// What can be restored, once the user has asked for it.
    shelf: Option<Shelf>,
    chosen: usize,
    scroll: ScrollHandle,
    /// What it is doing.
    busy: Option<&'static str>,
    error: Option<String>,
    done: Option<&'static str>,
}

impl BackupsForm {
    fn chosen(&self) -> Option<&Kept> {
        self.shelf.as_ref()?.kept.get(self.chosen)
    }

    pub(crate) fn is_ready(&self) -> bool {
        let can_take = |kept: &Kept| kept.is_readable && kept.is_different();
        self.busy.is_none() && (self.shelf.is_none() || self.chosen().is_some_and(can_take))
    }

    pub(crate) fn has_fields(&self) -> bool {
        self.shelf.is_none()
    }

    /// In the order in which they stand there.
    fn choices(&self, view: &BackupView) -> Vec<Does> {
        let new_password = self.can_change_password(view).then_some(Does::NewPassword);
        let undo = view.can_undo.then_some(Does::Undo);
        new_password.into_iter().chain([Does::Automatic]).chain(undo).chain([Does::List, Does::BackUp]).collect()
    }

    fn can_change_password(&self, view: &BackupView) -> bool {
        view.repository.is_some() && self.asks_again.is_none()
    }

    fn begin(&mut self, what: &'static str) {
        (self.busy, self.error, self.done) = (Some(what), None, None);
    }

    fn end(&mut self, failure: Option<Failure>) {
        (self.busy, self.error) = (None, failure.map(|failure| failure.message));
    }
}

/// How it stands, and what is wrong.
pub(crate) fn state_of(view: &BackupView) -> (String, Option<String>) {
    let since = |at| match ago(at, now()).as_str() {
        now if now == t!("now") => t!("just now").to_owned(),
        time => t!("{time} ago", time = time),
    };
    let how = if view.is_automatic { t!("changes are backed up by themselves") } else { t!("only when you say so") };
    let state = match (&view.repository, view.last) {
        (None, _) => t!("Not set up.").to_owned(),
        (Some(_), None) => t!("Not backed up from here yet, {how}.", how = how),
        (Some(_), Some(last)) if view.is_behind => {
            t!("Last backup {since}, and changed since; {how}.", since = since(last), how = how)
        }
        (Some(_), Some(last)) => t!("Last backup {since}, {how}.", since = since(last), how = how),
    };
    let trouble = view.trouble.as_deref().map(one_line);
    let trouble = trouble.map(|why| match view.repository {
        Some(_) => t!("The last backup failed: {why}", why = why),
        None => t!("Nothing is backed up: {why}", why = why),
    });
    (state, trouble)
}

/// What would change, a line for each setting.
fn told(kept: &Kept) -> Vec<String> {
    let value = |value: &Option<String>| value.as_deref().map_or_else(|| t!("as usual").to_owned(), one_line);
    let line = |change: &kw_core::settings::Difference| {
        format!("{}: {} \u{2192} {}", change.name, value(&change.from), value(&change.to))
    };
    let more = kept.changes.len().saturating_sub(NAMED);
    let more = (more > 0).then(|| t!("and {count} more", count = more));
    let remark = kept.remark(std::env::consts::OS).map(str::to_owned);
    kept.changes.iter().take(NAMED).map(line).chain(more).chain(remark).collect()
}

fn text(field: &Field, cx: &App) -> String {
    field.input.read(cx).value().to_string()
}

fn secret(field: &Field, cx: &App) -> Secret {
    Secret::new(text(field, cx))
}

impl Shell {
    fn hidden_field(hint: &'static str, window: &mut Window, cx: &mut Context<Self>) -> Field {
        let input = cx.new(|cx| InputState::new(window, cx).masked(true).hinted(hint, window, cx));
        let events = cx.subscribe_in(&input, window, |shell: &mut Self, _, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                shell.accept(window, cx);
            }
        });
        Field::new(input, events)
    }

    pub(crate) fn show_backups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.store.read(cx).state.backup.clone();
        let repository = self.field("git@github.com:you/settings.git", window, cx, |shell, _, cx| {
            if let Some(Modal::Backups(open)) = &mut shell.modal {
                (open.asks_again, open.error, open.done) = (None, None, None);
            }
            shell.ask_readers(TYPED, cx);
            cx.notify();
        });
        let password = Self::hidden_field(later!("Opens the backups. killerwhale does not keep it"), window, cx);
        let again = Self::hidden_field(later!("The same password"), window, cx);
        let first = if view.repository.is_some() { &password } else { &repository };
        first.input.update(cx, |input, cx| input.focus(window, cx));
        if let Some(known) = view.repository {
            repository.input.update(cx, |input, cx| input.set_value(known, window, cx));
        }
        let form = BackupsForm {
            does: Does::BackUp,
            repository,
            readers: None,
            origins: Vec::new(),
            password,
            again,
            asks_again: None,
            is_automatic: view.is_automatic,
            shelf: None,
            chosen: 0,
            scroll: ScrollHandle::new(),
            busy: None,
            error: None,
            done: None,
        };
        let asked = self.show(Modal::Backups(Box::new(form)), window, cx);
        self.ask_readers(Duration::ZERO, cx);
        let origins = self.store.read(cx).request(Request::ListOrigins, cx);
        cx.spawn(async move |shell, cx| {
            // Without them an address can still be typed.
            let Ok(Reply::Origins(found)) = origins.await else { return };
            // The window may be gone.
            let _ = shell.update(cx, |shell, cx| {
                if let Some(open) = shell.backups_form(asked) {
                    open.origins = found;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn backups_form(&mut self, asked: u64) -> Option<&mut BackupsForm> {
        let is_open = self.is_open(asked);
        if let Some(Modal::Backups(open)) = self.modal.as_mut().filter(|_| is_open) { Some(open) } else { None }
    }

    /// Who can read the repository in the field, when it stays that one for so long.
    fn ask_readers(&mut self, wait: Duration, cx: &mut Context<Self>) {
        let asked = self.asked;
        cx.spawn(async move |shell, cx| {
            cx.background_executor().timer(wait).await;
            // An error means everywhere here that the window is gone.
            let request = shell.update(cx, |shell, cx| {
                let open = shell.backups_form(asked)?;
                let address = typed(&text(&open.repository, cx)).ok()?;
                if open.readers.as_ref().is_some_and(|(known, _)| *known == address) {
                    return None;
                }
                let request = Request::AskReaders { repository: address.clone() };
                Some((address, shell.store.read(cx).request(request, cx)))
            });
            let Ok(Some((address, answer))) = request else { return };
            let Ok(Reply::Readers(readers)) = answer.await else { return };
            let _ = shell.update(cx, |shell, cx| {
                if let Some(open) = shell.backups_form(asked) {
                    open.readers = Some((address, readers));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Asks the daemon for this dialog, which stays open.
    fn ask_backups(
        &mut self,
        (what, request): (&'static str, Request),
        window: &Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, Result<Reply, Failure>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let asked = self.asked;
        let Some(open) = self.backups_form(asked) else { return };
        open.begin(what);
        let answer = self.store.read(cx).request(request, cx);
        cx.spawn_in(window, async move |shell, cx| {
            let answer = answer.await;
            // The window may be gone.
            let _ = shell.update_in(cx, |shell, window, cx| {
                let is_open = shell.backups_form(asked).is_some();
                match answer {
                    // Nobody would hear of it any more.
                    Err(failure) if !is_open => shell.trouble = Some(failure.message.into()),
                    answer if is_open => then(shell, answer, window, cx),
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The same for what changes something.
    fn change_backups(
        &mut self,
        (what, done): (&'static str, &'static str),
        request: Request,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.ask_backups((what, request), window, cx, move |shell, answer, window, cx| {
            let asked = shell.asked;
            let Some(open) = shell.backups_form(asked) else { return };
            let view = match answer {
                Ok(Reply::Backup(view)) => view,
                Ok(_) => return open.end(None),
                Err(failure) => return open.end(Some(failure)),
            };
            open.end(None);
            (open.done, open.asks_again, open.shelf) = (Some(done), None, None);
            open.is_automatic = view.is_automatic;
            for field in [open.password.input.clone(), open.again.input.clone()] {
                field.update(cx, |input, cx| input.set_value("", window, cx));
            }
            // The state with it comes a moment later.
            shell.store.update(cx, |store, _| store.state.backup = *view);
        });
    }

    fn refuse_backup(&mut self, why: String, cx: &mut Context<Self>) {
        if let Some(Modal::Backups(open)) = &mut self.modal {
            (open.error, open.done) = (Some(why), None);
        }
        cx.notify();
    }

    pub(crate) fn step_backups(&mut self, step: isize, cx: &mut Context<Self>) {
        let view = &self.store.read(cx).state.backup;
        let Some(Modal::Backups(open)) = &mut self.modal else { return };
        if open.busy.is_some() {
            return;
        }
        if let Some(shelf) = &open.shelf {
            open.chosen = beside(open.chosen, step, shelf.kept.len());
            open.scroll.scroll_to_item(open.chosen);
        } else {
            let choices = open.choices(view);
            let now = choices.iter().position(|does| *does == open.does).unwrap_or(choices.len());
            open.does = choices.get(beside(now, step, choices.len())).copied().unwrap_or(Does::BackUp);
        }
        cx.notify();
    }

    pub(crate) fn accept_backups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Backups(open)) = &self.modal else { return };
        let does = if open.shelf.is_some() { Does::BackUp } else { open.does };
        self.do_with_backups(does, window, cx);
    }

    fn do_with_backups(&mut self, does: Does, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Backups(open)) = &mut self.modal else { return };
        if !open.is_ready() {
            return;
        }
        // Afterwards Enter is for the usual thing again.
        open.does = if does == Does::Automatic { does } else { Does::BackUp };
        match does {
            Does::BackUp => self.back_up_or_restore(window, cx),
            Does::List => self.list_backups(window, cx),
            Does::Automatic => self.switch_automatic(window, cx),
            Does::NewPassword => self.ask_again(Again::New, window, cx),
            Does::Undo => {
                let words =
                    (t!("Going back\u{2026}"), t!("The settings are as before. The same again takes that back."));
                self.change_backups(words, Request::UndoRestore, window, cx);
            }
        }
    }

    fn back_up_or_restore(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Backups(open)) = &self.modal else { return };
        let repository = match typed(&text(&open.repository, cx)) {
            Ok(repository) => repository,
            Err(why) => return self.refuse_backup(why, cx),
        };
        let password = secret(&open.password, cx);
        if let Some(kept) = open.chosen() {
            let request = Request::RestoreSettings { repository: Some(repository), password, backup: kept.id.clone() };
            let words = (
                t!("Restoring\u{2026}"),
                t!("The settings are restored. Those from before are kept: you can undo it."),
            );
            return self.change_backups(words, request, window, cx);
        }
        let view = &self.store.read(cx).state.backup;
        let has_key = view.is_automatic && view.repository.as_ref() == Some(&repository);
        let ask = BackUp {
            repository: Some(repository.clone()),
            password: None,
            is_automatic: Some(open.is_automatic),
            replaces_password: open.asks_again == Some(Again::New),
        };
        let words = (t!("Backing up\u{2026}"), t!("The settings are backed up."));
        if password.expose().is_empty() {
            if has_key && open.asks_again.is_none() {
                return self.change_backups(words, Request::BackUpSettings(ask), window, cx);
            }
            let input = open.password.input.clone();
            input.update(cx, |input, cx| input.focus(window, cx));
            return self.refuse_backup(t!("The password is missing.").to_owned(), cx);
        }
        let request = Request::BackUpSettings(BackUp { password: Some(password.clone()), ..ask });
        if open.asks_again.is_some() {
            if secret(&open.again, cx) != password {
                let input = open.again.input.clone();
                input.update(cx, |input, cx| input.focus(window, cx));
                return self.refuse_backup(t!("These are two different passwords.").to_owned(), cx);
            }
            return self.change_backups(words, request, window, cx);
        }
        // A slip of the finger in the first password of all would make a backup that nobody can open.
        let look = Request::ListBackups { repository: Some(repository), password };
        self.ask_backups((words.0, look), window, cx, move |shell, answer, window, cx| {
            let asked = shell.asked;
            let Some(open) = shell.backups_form(asked) else { return };
            match answer {
                Ok(_) => shell.change_backups(words, request, window, cx),
                Err(failure) if failure.kind == FailureKind::NotFound => {
                    open.end(None);
                    shell.ask_again(Again::First, window, cx);
                }
                Err(failure) => open.end(Some(failure)),
            }
        });
    }

    fn ask_again(&mut self, why: Again, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Backups(open)) = &mut self.modal else { return };
        (open.asks_again, open.error, open.done) = (Some(why), None, None);
        let has_first = why == Again::First;
        let input = if has_first { &open.again } else { &open.password }.input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    fn list_backups(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(Modal::Backups(open)) = &self.modal else { return };
        let password = secret(&open.password, cx);
        let repository = match typed(&text(&open.repository, cx)) {
            Ok(repository) => repository,
            Err(why) => return self.refuse_backup(why, cx),
        };
        if password.expose().is_empty() {
            let input = open.password.input.clone();
            input.update(cx, |input, cx| input.focus(window, cx));
            return self.refuse_backup(t!("The password is missing.").to_owned(), cx);
        }
        let request = Request::ListBackups { repository: Some(repository), password };
        self.ask_backups((t!("Looking\u{2026}"), request), window, cx, |shell, answer, window, cx| {
            let asked = shell.asked;
            let Some(open) = shell.backups_form(asked) else { return };
            match answer {
                Ok(Reply::Shelf(shelf)) => {
                    open.end(None);
                    (open.shelf, open.chosen, open.asks_again) = (Some(*shelf), 0, None);
                    // The arrows choose now, and Enter must not go to a field that is not there.
                    window.focus(&shell.modal_focus, cx);
                }
                Ok(_) => open.end(None),
                Err(failure) => open.end(Some(failure)),
            }
        });
    }

    /// Back from the list to the fields. Returns whether it was open.
    pub(crate) fn leave_shelf(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(Modal::Backups(open)) = &mut self.modal else { return false };
        if open.busy.is_some() || open.shelf.take().is_none() {
            return false;
        }
        open.error = None;
        let input = open.password.input.clone();
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
        true
    }

    fn switch_automatic(&mut self, window: &Window, cx: &mut Context<Self>) {
        let was_automatic = self.store.read(cx).state.backup.is_automatic;
        let Some(Modal::Backups(open)) = &mut self.modal else { return };
        // Off counts at once. On needs the password, and a backup shows that everything works.
        if open.is_automatic && was_automatic {
            let words = (
                t!("Stopping\u{2026}"),
                t!("Nothing is backed up by itself any more. The backups stay where they are."),
            );
            return self.change_backups(words, Request::StopBackups { forgets: false }, window, cx);
        }
        open.is_automatic = !open.is_automatic;
        cx.notify();
    }

    pub(crate) fn backups_sheet(&self, open: &BackupsForm, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let small = |text: String| div().text_size(theme::SMALL).text_color(palette.dim).child(text);
        let busy = open.busy.map(|what| small(what.to_owned()));
        let error = Self::problem(open.error.as_deref(), palette);
        if let Some(shelf) = &open.shelf {
            return self.shelf_sheet(open, shelf, cx).into_any_element();
        }
        let view = &self.store.read(cx).state.backup;
        let does = |does| cx.listener(move |shell, _, window, cx| shell.do_with_backups(does, window, cx));
        let (state, trouble) = state_of(view);
        let trouble = trouble.map(|why| small(why).text_color(palette.danger));
        let is_same = |known: &String| typed(&text(&open.repository, cx)).as_ref() == Ok(known);
        let readers = open.readers.as_ref().filter(|(known, _)| is_same(known)).map(|(_, readers)| readers.text());
        let origins = open.origins.iter().take(ORIGINS).enumerate().map(|(nth, origin)| {
            let address = origin.address.clone();
            let line = format!("{}: {}", one_line(&origin.project), one_line(&origin.address));
            div()
                .id(("origin", nth))
                .px(dp(6.0))
                .py(dp(2.0))
                .rounded(theme::ROUND)
                .cursor_pointer()
                .truncate()
                .text_size(theme::SMALL)
                .text_color(palette.dim)
                .hover(|style| style.bg(palette.hover).text_color(palette.text))
                .child(line)
                .on_click(cx.listener(move |shell, _, window, cx| {
                    let Some(Modal::Backups(open)) = &shell.modal else { return };
                    let input = open.repository.input.clone();
                    // Its change is heard, as when it is typed.
                    input.update(cx, |input, cx| input.set_value(address.clone(), window, cx));
                    shell.ask_readers(Duration::ZERO, cx);
                    cx.notify();
                }))
        });
        let origins: Vec<_> = origins.collect();
        let origins = (view.repository.is_none() && !origins.is_empty()).then(|| {
            let about = small(t!("Or the one of a project:").to_owned());
            div().flex().flex_col().child(about).children(origins)
        });
        let place = t!(
            "The backups go to the branch {branch} there. In a repository that you share, everybody sees that branch, \
             and it may start their CI. Best is a private repository of your own.",
            branch = BRANCH
        );
        let repository = self
            .labelled(t!("Git repository"), &open.repository, cx)
            .children(readers.map(|text| small(text.to_owned()).text_color(palette.text)))
            .child(small(place))
            .children(origins);
        let label = if open.asks_again == Some(Again::New) { t!("New password") } else { t!("Password") };
        let warning = match open.asks_again {
            Some(Again::First) => Some(t!("This is the first backup there, so type the password once more.")),
            Some(Again::New) => Some(t!("Backups that are there already still open with the old password.")),
            None => None,
        };
        let again = open.asks_again.is_some().then(|| self.labelled(t!("The same once more"), &open.again, cx));
        let forgotten = t!("Nobody can tell you this password again. Without it the backups cannot be opened.");
        let new_password = open.can_change_password(view).then(|| {
            let link =
                self.link("new-password", t!("Choose another password\u{2026}"), open.does == Does::NewPassword, cx);
            div().flex().child(link.on_click(does(Does::NewPassword)))
        });
        let password = div()
            .flex()
            .flex_col()
            .gap(dp(6.0))
            .child(self.labelled(label, &open.password, cx))
            .children(warning.map(|text| small(text.to_owned()).text_color(palette.text)))
            .children(again)
            .child(small(forgotten.to_owned()))
            .children(new_password);
        let about = if open.is_automatic && !view.is_automatic {
            t!("Begins with the next backup. The key goes into the keychain of this computer.")
        } else {
            t!("Shortly after a change. The key is in the keychain of this computer, and never in a file.")
        };
        let text_of = div().flex().flex_col().flex_1().min_w_0().child(t!("Back up changes by themselves"));
        let automatic = div()
            .id("automatic")
            .flex()
            .items_center()
            .gap(dp(12.0))
            .cursor_pointer()
            .child(text_of.child(small(about.to_owned())))
            .child(switch(open.is_automatic, palette))
            .rounded(theme::ROUND)
            .when(open.does == Does::Automatic, |row| row.bg(palette.selected))
            .on_click(does(Does::Automatic));
        Self::sheet(t!("Encrypted backup of the settings"))
            .child(div().flex().flex_col().child(small(state)).children(trouble))
            .child(repository)
            .child(password)
            .child(automatic)
            .children(open.done.map(|text| div().child(text)))
            .children(busy)
            .children(error)
            .child(self.backup_buttons(open, view.can_undo, cx))
            .into_any_element()
    }

    fn link(&self, id: &'static str, label: &'static str, is_chosen: bool, cx: &Context<Self>) -> Stateful<Div> {
        let palette = Palette::get(cx);
        let link = div().id(id).flex_none().cursor_pointer().px(dp(4.0)).rounded(theme::ROUND);
        let link = link.text_size(theme::SMALL).text_color(palette.dim);
        link.when(is_chosen, |link| link.bg(palette.selected).text_color(palette.text))
            .hover(|style| style.text_color(palette.text))
            .child(label)
    }

    fn backup_buttons(&self, open: &BackupsForm, can_undo: bool, cx: &Context<Self>) -> Div {
        let is_ready = open.is_ready();
        let does = |does| cx.listener(move |shell, _, window, cx| shell.do_with_backups(does, window, cx));
        let undo = can_undo.then(|| {
            self.link("undo-restore", t!("Undo the last restoring"), open.does == Does::Undo, cx)
                .on_click(does(Does::Undo))
        });
        let list = self.button("list-backups", t!("Restore\u{2026}"), open.does == Does::List, cx);
        let main = self.button("accept", t!("Back up now"), open.does == Does::BackUp, cx);
        let close = self.button("cancel", t!("Close"), false, cx);
        let faint = |button: Stateful<Div>| button.when(!is_ready, |button| button.opacity(0.4));
        div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(dp(8.0))
            .pt(dp(6.0))
            .child(div().flex_1().flex().children(undo))
            .child(close.on_click(cx.listener(|shell, _, window, cx| shell.turn_away(window, cx))))
            .child(faint(list).on_click(does(Does::List)))
            .child(faint(main).on_click(does(Does::BackUp)))
    }

    fn shelf_sheet(&self, open: &BackupsForm, shelf: &Shelf, cx: &Context<Self>) -> Div {
        let palette = Palette::get(cx);
        let small = |text: String| div().text_size(theme::SMALL).text_color(palette.dim).child(text);
        let rows = shelf.kept.iter().enumerate().map(|(nth, kept)| {
            let row = div().id(SharedString::from(format!("backup-{nth}"))).flex().gap(dp(10.0)).px(dp(8.0));
            row.py(dp(4.0))
                .rounded(theme::ROUND)
                .cursor_pointer()
                .hover(|style| style.bg(palette.hover))
                .when(nth == open.chosen, |row| row.bg(palette.selected))
                .child(div().flex_none().child(date(kept.made_at)))
                .child(div().flex_1().min_w_0().truncate().child(one_line(&kept.computer)))
                .child(div().flex_none().text_color(palette.dim).child(kept.summary()))
                .on_click(cx.listener(move |shell, _, _, cx| {
                    if let Some(Modal::Backups(open)) = &mut shell.modal
                        && open.busy.is_none()
                    {
                        open.chosen = nth;
                        cx.notify();
                    }
                }))
        });
        let list = div()
            .id("backups")
            .flex()
            .flex_col()
            .max_h(dp(230.0))
            .overflow_y_scroll()
            .track_scroll(&open.scroll)
            .children(rows);
        let closed = (shelf.closed > 0)
            .then(|| small(t!("{closed} more were not opened with this password.", closed = shelf.closed)));
        let changes = open.chosen().map(told).unwrap_or_default().into_iter().map(|line| small(line).truncate());
        let changes = div().flex().flex_col().children(changes);
        let about = t!("All settings become those of the backup. The ones from now are kept, so you can undo it.");
        let back = self.button("cancel", t!("Back"), false, cx);
        let main = self.button("accept", t!("Restore"), true, cx).when(!open.is_ready(), |button| button.opacity(0.4));
        let buttons = div()
            .flex()
            .justify_end()
            .gap(dp(8.0))
            .pt(dp(6.0))
            .child(back.on_click(cx.listener(|shell, _, window, cx| shell.turn_away(window, cx))))
            .child(main.on_click(cx.listener(|shell, _, window, cx| shell.accept(window, cx))));
        Self::sheet(t!("Restore the settings"))
            .child(list)
            .children(closed)
            .child(changes)
            .child(small(about.to_owned()))
            .children(open.busy.map(|what| small(what.to_owned())))
            .children(Self::problem(open.error.as_deref(), palette))
            .child(buttons)
    }
}
