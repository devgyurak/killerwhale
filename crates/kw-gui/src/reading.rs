//! Finding something in the preview of a file: its headings, and words.

use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    AnyElement, App, AppContext, Context, Entity, FocusHandle, Focusable, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, StatefulInteractiveElement, Styled, Subscription, Window, div, px, relative,
    uniform_list,
};
use gpui_component::Sizable;
use gpui_component::input::{Input, InputEvent, InputState};
use kw_core::markdown::Heading;

use crate::assets::{CLOSE, DOWN, UP};
use crate::editor::{FileView, Reading};
use crate::preview::Preview;
use crate::terminal::{FINDING, Find, FindNewer, FindOlder};
use crate::theme::{self, Palette, dp};
use crate::tool::tool;
use crate::words::Hinted;

const ROW: f32 = 24.0;
const WIDTH: f32 = 220.0;

/// The bar that looks for words.
pub(crate) struct Finding {
    input: Entity<InputState>,
    /// Who had the keyboard before.
    before: Option<FocusHandle>,
    _events: Subscription,
}

impl FileView {
    /// Opens the bar that looks for words in the preview, or goes back to it.
    pub(crate) fn find_in_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview().is_none() {
            return;
        }
        let input = match &self.finding {
            Some(finding) => finding.input.clone(),
            None => {
                let input = cx.new(|cx| InputState::new(window, cx).hinted(later!("Find"), window, cx));
                let events = cx.subscribe_in(&input, window, |view, input, event, _, cx| match event {
                    InputEvent::Change => {
                        let words = input.read(cx).value();
                        view.in_preview(|preview, cx| preview.seek(&words, cx), cx);
                    }
                    InputEvent::PressEnter { shift, .. } => view.in_preview(|preview, cx| preview.step(!shift, cx), cx),
                    InputEvent::Focus | InputEvent::Blur => {}
                });
                self.finding = Some(Finding { input: input.clone(), before: window.focused(cx), _events: events });
                input
            }
        };
        input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Does somebody type the words? Then no key moves the text.
    pub(crate) fn is_finding(&self, window: &Window, cx: &App) -> bool {
        self.finding.as_ref().is_some_and(|finding| finding.input.focus_handle(cx).is_focused(window))
    }

    fn in_preview(&mut self, act: impl FnOnce(&mut Preview, &mut App), cx: &mut Context<Self>) {
        if let Some(preview) = self.preview_mut() {
            act(preview, cx);
            cx.notify();
        }
    }

    pub(crate) fn stop_finding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(finding) = self.finding.take() {
            self.in_preview(|preview, cx| preview.seek("", cx), cx);
            window.focus(&finding.before.unwrap_or_else(|| self.focus_handle(cx)), cx);
        }
    }

    /// The preview is a new one, which knows nothing of the words yet.
    pub(crate) fn find_again(&mut self, cx: &mut Context<Self>) {
        let source = self.editor().map(|editor| editor.focus_handle(cx));
        let text = self.preview().filter(|_| self.reading(cx) == Reading::Both).map(|preview| preview.focus(cx));
        if let Some(finding) = &mut self.finding {
            if finding.before != source {
                // It was the old preview.
                finding.before = text;
            }
            let words = finding.input.read(cx).value();
            self.in_preview(|preview, cx| preview.seek(&words, cx), cx);
        }
    }

    /// The preview is gone, maybe because of what an agent has written while somebody types elsewhere.
    pub(crate) fn lose_finding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_finding(window, cx) {
            self.stop_finding(window, cx);
        }
        self.finding = None;
    }

    pub(crate) fn has_finding(&self) -> bool {
        self.finding.is_some()
    }

    pub(crate) fn finding_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let finding = self.finding.as_ref()?;
        let palette = Palette::get(cx);
        let (chosen, count) = self.preview().map(Preview::found).unwrap_or_default();
        let is_cut = self.preview().is_some_and(Preview::is_cut);
        let count = match count {
            _ if finding.input.read(cx).value().is_empty() => String::new(),
            0 => t!("None").to_owned(),
            _ if is_cut => t!("Too many").to_owned(),
            count => t!("{chosen} of {count}", chosen = chosen + 1, count = count),
        };
        let step = |is_next| {
            cx.listener(move |view: &mut Self, _: &gpui::ClickEvent, _, cx| {
                view.in_preview(|preview, cx| preview.step(is_next, cx), cx);
            })
        };
        let bar = div().absolute().top(px(6.0)).right(px(14.0)).flex().items_center().gap(px(2.0)).p(px(4.0));
        let bar = bar
            .bg(palette.panel)
            .border_1()
            .rounded(theme::ROUND_LARGE)
            .shadow_md()
            .border_color(palette.line)
            .text_size(theme::BODY)
            .key_context(FINDING)
            .occlude()
            .on_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                // The others are for the field, which gets nothing that was stopped here.
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    view.stop_finding(window, cx);
                }
            }))
            // A terminal is read from its end, a text from its beginning: the first of the two keys goes on in both.
            .on_action(cx.listener(|view, _: &FindOlder, _, cx| {
                view.in_preview(|preview, cx| preview.step(true, cx), cx);
            }))
            .on_action(cx.listener(|view, _: &FindNewer, _, cx| {
                view.in_preview(|preview, cx| preview.step(false, cx), cx);
            }))
            .on_action(cx.listener(|view, _: &Find, window, cx| view.find_in_preview(window, cx)))
            .child(div().w(px(190.0)).child(Input::new(&finding.input).small()))
            .child(div().w(px(76.0)).text_center().text_color(palette.dim).child(count))
            .child(tool("previous", UP, t!("Previous match"), palette).on_click(step(false)))
            .child(tool("next", DOWN, t!("Next match"), palette).on_click(step(true)))
            .child(
                tool("stop-finding", CLOSE, t!("Close"), palette)
                    .on_click(cx.listener(|view, _, window, cx| view.stop_finding(window, cx))),
            );
        Some(bar.into_any_element())
    }

    /// The headings beside the text.
    pub(crate) fn contents(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let headings = self.preview().filter(|_| self.has_contents)?.headings();
        let palette = Palette::get(cx);
        let top = headings.iter().map(|heading| heading.level).min()?;
        let view = cx.weak_entity();
        let row = move |at: usize, heading: &Heading| {
            let (view, place) = (view.clone(), heading.at);
            let left = 10.0 + 12.0 * f32::from(heading.level - top);
            let row = div().id(("heading", at)).w_full().h(dp(ROW)).flex().items_center().pl(dp(left)).pr(dp(8.0));
            row.rounded(theme::ROUND)
                .cursor_pointer()
                .hover(|row| row.bg(palette.hover))
                .when(heading.level > top, |row| row.text_color(palette.dim))
                .on_click(move |_, _, cx| {
                    // Without a view nobody has clicked.
                    let _ = view.update(cx, |view, cx| view.show_heading(place, cx));
                })
                .child(div().truncate().child(heading.text.clone()))
        };
        let shown: Rc<[Heading]> = headings.into();
        let list = uniform_list("headings", shown.len(), move |range, _, _| {
            range.map(|at| row(at, &shown[at])).collect::<Vec<_>>()
        });
        let side = div().flex_none().w(dp(WIDTH)).max_w(relative(0.4)).h_full().p(dp(6.0)).text_size(theme::SMALL);
        Some(side.border_l_1().border_color(palette.line).child(list.size_full()).into_any_element())
    }
}
