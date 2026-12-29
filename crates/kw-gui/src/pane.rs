//! A terminal of the daemon, shown in a tab.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    App, AppContext, AsyncApp, Context, Entity, EventEmitter, FocusHandle, Focusable, InteractiveElement, IntoElement,
    ParentElement, Render, Styled, Subscription, Task, WeakEntity, Window, div,
};
use kw_app::api::{Failure, StreamEvent};
use kw_core::id::SessionId;

use crate::emulator::Emulator;
use crate::ghostty::Settings;
use crate::link::{Attached, Output, Shared, off_thread};
use crate::links::Target;
use crate::terminal::{TerminalSignal, TerminalView};
use crate::theme::{Palette, dp};

/// Output that is taken in one go. More would keep the window from answering keys.
const MOST_AT_ONCE: usize = 256 * 1024;
const BREATH: Duration = Duration::from_millis(1);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PaneSignal {
    /// The program has ended while somebody could see it. Has the user typed into this run, here?
    Ended {
        code: Option<i32>,
        was_typed_into: bool,
    },
    UnsafePaste(String),
    /// The user has followed a link.
    Open(Target),
    Rang,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Connecting,
    Live,
    /// The last screen is shown. None: killed by a signal, or it is not known how it ended.
    Ended(Option<i32>),
    Broken(String),
}

pub struct TerminalPane {
    session: SessionId,
    backend: Shared,
    settings: Rc<Settings>,
    view: Option<(Entity<TerminalView>, Subscription)>,
    pub link: Link,
    /// Has the keyboard until the terminal is there.
    focus: FocusHandle,
    /// The user has typed into this run, in a view that was replaced by a new one.
    was_typed_into: bool,
    /// The program has been started again since what is shown.
    is_new_run: bool,
    reading: Option<Task<()>>,
}

impl EventEmitter<PaneSignal> for TerminalPane {}

impl Focusable for TerminalPane {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.view.as_ref().map_or_else(|| self.focus.clone(), |(view, _)| view.focus_handle(cx))
    }
}

impl TerminalPane {
    pub fn new(session: SessionId, backend: Shared, settings: Rc<Settings>, cx: &mut Context<Self>) -> Self {
        let mut pane = Self {
            session,
            backend,
            settings,
            view: None,
            link: Link::Connecting,
            focus: cx.focus_handle(),
            was_typed_into: false,
            is_new_run: true,
            reading: None,
        };
        pane.open(true, cx);
        pane
    }

    pub fn view(&self) -> Option<&Entity<TerminalView>> {
        self.view.as_ref().map(|(view, _)| view)
    }

    pub fn set_look(&mut self, settings: Rc<Settings>, cx: &mut Context<Self>) {
        if let Some(view) = self.view() {
            view.update(cx, |view, cx| view.set_look(&settings, cx));
        }
        self.settings = settings;
    }

    /// Connects, also again. What was shown stays until the new content is there.
    pub fn open(&mut self, is_new_run: bool, cx: &mut Context<Self>) {
        self.link = Link::Connecting;
        self.was_typed_into = !is_new_run && self.has_input(cx);
        self.is_new_run = is_new_run;
        if let Some(view) = self.view().filter(|_| is_new_run) {
            view.update(cx, |view, _| view.was_typed_into = false);
        }
        let (backend, session) = (self.backend.clone(), self.session.clone());
        let attached = off_thread(move || backend.attach(&session, None));
        self.reading = Some(cx.spawn(async move |pane, cx| {
            let Ok(attached) = attached.recv().await else { return };
            let _ = follow(attached, &pane, cx).await;
        }));
        cx.notify();
    }

    fn has_input(&self, cx: &App) -> bool {
        self.was_typed_into || self.view().is_some_and(|view| view.read(cx).was_typed_into)
    }

    fn show(&mut self, attached: Attached, cx: &mut Context<Self>) {
        let emulator = match Emulator::new(&attached.snapshot, attached.size, &self.settings) {
            Ok(emulator) => emulator,
            Err(error) => {
                self.link = Link::Broken(t!("the terminal cannot be shown: {error}", error = error));
                return;
            }
        };
        self.link = Link::Live;
        self.was_typed_into = self.has_input(cx);
        let settings = self.settings.clone();
        // Somebody may be in the middle of a syllable. A new run has nothing to do with it.
        let old = self.view().filter(|_| !self.is_new_run).cloned();
        let writing = old.map(|view| view.update(cx, |view, _| view.hand_over()));
        let view = cx.new(|cx| TerminalView::new(emulator, &settings, attached.keyboard, cx));
        if let Some(writing) = writing {
            view.update(cx, |view, _| view.take_over(writing));
        }
        let signals = cx.subscribe(&view, |_, _, signal, cx| match signal {
            TerminalSignal::UnsafePaste(text) => cx.emit(PaneSignal::UnsafePaste(text.clone())),
            TerminalSignal::Open(target) => cx.emit(PaneSignal::Open(target.clone())),
            TerminalSignal::Rang => cx.emit(PaneSignal::Rang),
        });
        self.view = Some((view, signals));
    }

    /// Returns whether more can come.
    fn receive(&mut self, output: Output, is_new: bool, cx: &mut Context<Self>) -> bool {
        let Some(view) = self.view().cloned() else { return false };
        match output {
            Output::Bytes(bytes) => view.update(cx, |view, cx| view.feed(&bytes, cx)),
            Output::Event(StreamEvent::Resized { size }) => view.update(cx, |view, cx| view.resized(size, cx)),
            Output::Event(StreamEvent::Watched { .. }) => {}
            Output::Event(StreamEvent::Exited { code }) => {
                self.link = Link::Ended(code);
                if !is_new {
                    cx.emit(PaneSignal::Ended { code, was_typed_into: self.has_input(cx) });
                }
                return false;
            }
            Output::Event(StreamEvent::Lagged) => {
                self.open(false, cx);
                return false;
            }
            Output::Closed => {
                self.link = Link::Broken(t!("the connection to the daemon is gone").to_owned());
                return false;
            }
        }
        true
    }
}

async fn follow(attached: Result<Attached, Failure>, pane: &WeakEntity<TerminalPane>, cx: &mut AsyncApp) -> Option<()> {
    let attached = match attached {
        Ok(attached) => attached,
        Err(failure) => {
            let broken = |pane: &mut TerminalPane, cx: &mut Context<TerminalPane>| {
                pane.link = Link::Broken(failure.message);
                cx.notify();
            };
            return pane.update(cx, broken).ok();
        }
    };
    let output = attached.output.clone();
    let was_focused = pane.update(cx, |pane, cx| {
        let before = pane.focus_handle(cx);
        pane.show(attached, cx);
        cx.notify();
        before
    });
    let was_focused = was_focused.ok()?;
    // Who types into the old one goes on in the new one.
    pane.update(cx, |pane, cx| {
        let now = pane.focus_handle(cx);
        cx.defer(move |cx| {
            for window in cx.windows() {
                let _ = window.update(cx, |_, window, cx| {
                    if was_focused.is_focused(window) {
                        window.focus(&now, cx);
                    }
                });
            }
        });
    })
    .ok()?;
    let mut is_new = true;
    while let Ok(first) = output.recv().await {
        let goes_on = pane.update(cx, |pane, cx| {
            let (mut next, mut taken) = (Some(first), 0);
            while let Some(message) = next {
                if let Output::Bytes(bytes) = &message {
                    taken += bytes.len();
                }
                if !pane.receive(message, is_new, cx) {
                    cx.notify();
                    return false;
                }
                next = if taken < MOST_AT_ONCE { output.try_recv().ok() } else { None };
            }
            true
        });
        let goes_on = goes_on.ok()?;
        is_new = false;
        if !goes_on {
            break;
        }
        // Keys and drawing have their turn.
        if !output.is_empty() {
            cx.background_executor().timer(BREATH).await;
        }
    }
    Some(())
}

impl Render for TerminalPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::get(cx);
        let content = div().size_full().relative().bg(palette.ground);
        match &self.view {
            Some((view, _)) => content.child(view.clone()),
            None => {
                let text = match &self.link {
                    Link::Broken(why) => why.clone(),
                    _ => String::new(),
                };
                // It has the keyboard until then, and shortcuts of the window start at whoever has it.
                content.track_focus(&self.focus).p(dp(12.0)).text_color(palette.dim).child(text)
            }
        }
    }
}
