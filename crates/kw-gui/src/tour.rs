//! Shows a new user around: points at the parts of the window one after the other, and says what each of them does.
//!
//! It comes once, when the first terminal of the first project opens, and later only when the user asks for it.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gpui::prelude::FluentBuilder;
use gpui::{
    Action, AnyElement, App, AvailableSpace, Bounds, Context, FontWeight, InteractiveElement, IntoElement,
    KeyDownEvent, ParentElement, PathBuilder, Pixels, Point, ScrollHandle, Size, StatefulInteractiveElement, Styled,
    Window, canvas, div, fill, outline, point, px, size,
};
use gpui_component::kbd::Kbd;
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use kw_core::project::ProjectKind;
use kw_core::words::text;

use crate::dialogs::Modal;
use crate::shell::{NewWorktree, OpenPalette, Shell, SplitRight, StartAgent, TogglePanel, ToggleSidebar};
use crate::store::Connection;
use crate::theme::{self, Palette, dp};

/// What it points at, in this order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Stop {
    Projects,
    Agent,
    More,
    Views,
    Panel,
    Away,
    Tabs,
    Status,
}

impl Stop {
    fn title(self, has_git: bool) -> &'static str {
        match self {
            Self::Projects => t!("Your projects and agents"),
            Self::Agent => t!("Start an agent"),
            Self::More if has_git => t!("Make a worktree or a terminal"),
            Self::More => t!("Open more terminals"),
            Self::Views => t!("See all of it at once"),
            Self::Panel if has_git => t!("Files and changes"),
            Self::Panel => t!("Your files"),
            Self::Away => t!("While you were away"),
            Self::Tabs => t!("Work side by side"),
            Self::Status => t!("What is left of your plans"),
        }
    }

    /// Without git there are no worktrees, and nothing to merge.
    fn lines(self, has_git: bool) -> impl Iterator<Item = &'static str> {
        let lines: &[&str] = match self {
            Self::Projects if has_git => &[
                later!(
                    "Every worktree stands below its project, with the agents that run in it. The mark of an agent tells whether it works, is done, or needs you."
                ),
                later!("Click one to go there."),
            ],
            Self::Projects => &[
                later!(
                    "The agents that run in a project stand below it. The mark of an agent tells whether it works, is done, or needs you."
                ),
                later!("Click one to go there."),
            ],
            Self::Agent => &[later!(
                "This button starts an agent in the folder that is selected. You can give it the task right away."
            )],
            Self::More if has_git => &[
                later!("This menu makes a new worktree, where another agent can work on a branch of its own."),
                later!("It also opens terminals, and leads to all commands and shortcuts."),
            ],
            Self::More => &[later!("This menu opens terminals, and leads to all commands and shortcuts.")],
            Self::Views if !has_git => &[
                later!("Agents shows who works on what, and who started whom."),
                later!("All changes and Merges are about changes, and need a git repository."),
            ],
            Self::Views => &[
                later!("Agents shows who works on what, and who started whom."),
                later!("All changes lays the changes of all worktrees over each other."),
                later!("Merges tells in which order to merge the worktrees, and where they conflict."),
            ],
            Self::Panel if !has_git => &[later!("This button shows the files, and a search in them.")],
            Self::Panel => &[later!(
                "This button shows the files, a search in them, and the changes, which you can review and commit there."
            )],
            Self::Away => &[
                later!(
                    "When something happened while you were away, a card over the terminal tells what it was, then a line above the terminals."
                ),
                later!(
                    "What you put off stays here at the top of the sidebar, with how many things are left to look at."
                ),
            ],
            Self::Tabs => &[later!("These buttons open another terminal: in a new tab, on the right, or below.")],
            Self::Status => &[
                later!(
                    "The usage limits of the agents in this project are shown here. Click them to see those of all agents."
                ),
                later!("The words beside it tell whether the computer may fall asleep. Click them to change that."),
            ],
        };
        lines.iter().map(|line| text(line))
    }

    fn action(self, has_git: bool) -> Box<dyn Action> {
        match self {
            Self::Projects => Box::new(ToggleSidebar),
            Self::Agent => Box::new(StartAgent),
            Self::More if has_git => Box::new(NewWorktree),
            Self::More | Self::Status => Box::new(OpenPalette),
            Self::Views => Box::new(crate::shell::ShowAgents),
            Self::Panel => Box::new(TogglePanel),
            Self::Away => Box::new(crate::shell::NextNews),
            Self::Tabs => Box::new(SplitRight),
        }
    }

    /// What the keys do, when that is not what the title says.
    fn key_does(self) -> &'static str {
        match self {
            Self::Projects | Self::Panel => t!("Show or hide"),
            Self::Agent => t!("Start an agent"),
            Self::More => t!("New worktree"),
            Self::Views => t!("Agents"),
            Self::Away => t!("Next"),
            Self::Tabs => t!("Split right"),
            Self::Status => t!("All commands"),
        }
    }
}

/// Where the parts of the window are that were drawn last.
#[derive(Clone, Default)]
pub(crate) struct Spots(Rc<RefCell<BTreeMap<Stop, Bounds<Pixels>>>>);

impl Spots {
    /// Goes into the part it is about, which has to be `relative`.
    pub(crate) fn mark(&self, stop: Stop) -> impl IntoElement + use<> {
        let own = self.clone();
        let learn = move |bounds: Bounds<Pixels>, _: &mut Window, _: &mut App| {
            if !bounds.is_empty() {
                // Of several parts with the same buttons the first one will do.
                own.0.borrow_mut().entry(stop).or_insert(bounds);
            }
        };
        canvas(learn, |_, (), _, _| {}).absolute().top_0().left_0().size_full()
    }

    fn find(&self, stop: Stop) -> Option<Bounds<Pixels>> {
        self.0.borrow().get(&stop).copied()
    }

    fn count(&self) -> usize {
        self.0.borrow().len()
    }

    /// The parts that were there, before all of them are drawn again.
    pub(crate) fn take(&self) -> Vec<Stop> {
        std::mem::take(&mut *self.0.borrow_mut()).into_keys().collect()
    }
}

/// The part it is about, the card with its place, and on which side of the part it is.
type Arranged = (Bounds<Pixels>, AnyElement, Bounds<Pixels>, Option<Beside>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Beside {
    Below,
    Above,
    Right,
    Left,
}

/// Between a part and its card, for the arrow.
const GAP: f32 = 12.0;
/// Between the card and the end of the window.
const MARGIN: f32 = 8.0;
const WIDE: f32 = 340.0;

/// Where a card goes, so that it is in the window, and on which side of what it is about. None when it covers that.
fn place(
    spot: Bounds<Pixels>,
    card: Size<Pixels>,
    window: Size<Pixels>,
    scale: f32,
) -> (Point<Pixels>, Option<Beside>) {
    let (gap, margin) = (px(GAP * scale), px(MARGIN * scale));
    let left = spot.center().x - card.width / 2.0;
    let top = spot.center().y - card.height / 2.0;
    let choices = [
        (Beside::Below, point(left, spot.bottom() + gap)),
        (Beside::Above, point(left, spot.top() - gap - card.height)),
        (Beside::Right, point(spot.right() + gap, top)),
        (Beside::Left, point(spot.left() - gap - card.width, top)),
    ];
    let fits = |(beside, at): &(Beside, Point<Pixels>)| match beside {
        Beside::Below | Beside::Above => at.y >= margin && at.y + card.height + margin <= window.height,
        Beside::Right | Beside::Left => at.x >= margin && at.x + card.width + margin <= window.width,
    };
    let found = choices.into_iter().find(fits);
    // It covers some of it anyway, so it goes to the side with more room.
    let is_low = spot.top() > window.height - spot.bottom();
    let (_, at) = found.unwrap_or(choices[usize::from(is_low)]);
    let inside = |at: Pixels, long: Pixels, all: Pixels| at.min(all - margin - long).max(margin);
    (
        point(inside(at.x, card.width, window.width), inside(at.y, card.height, window.height)),
        found.map(|(beside, _)| beside),
    )
}

/// The tip of the arrow and its two other ends, at the edge of the card.
fn arrow(spot: Bounds<Pixels>, card: Bounds<Pixels>, beside: Beside, scale: f32) -> [Point<Pixels>; 3] {
    let half = px(7.0 * scale);
    // Not at the round corners.
    let end = px(16.0 * scale);
    let x = spot.center().x.min(card.right() - end).max(card.left() + end);
    let y = spot.center().y.min(card.bottom() - end).max(card.top() + end);
    match beside {
        Beside::Below => [point(x, card.top() - half), point(x - half, card.top()), point(x + half, card.top())],
        Beside::Above => {
            [point(x, card.bottom() + half), point(x - half, card.bottom()), point(x + half, card.bottom())]
        }
        Beside::Right => [point(card.left() - half, y), point(card.left(), y - half), point(card.left(), y + half)],
        Beside::Left => [point(card.right() + half, y), point(card.right(), y - half), point(card.right(), y + half)],
    }
}

impl Shell {
    /// Whoever had a project when they came has found their way already.
    pub(crate) fn show_around_new_user(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.read(cx);
        if store.ui.is_shown_around || !store.is_ready() || store.connection != Connection::Live {
            return;
        }
        self.is_new_here |= store.state.projects.is_empty();
        let has_tab = store.layout().is_some_and(|layout| layout.current().is_some());
        if self.is_new_here && has_tab && self.modal.is_none() {
            self.show_around(window, cx);
        }
    }

    pub(crate) fn show_around(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Without a project there is little to see yet, and it comes again with the first one.
        if !self.store.read(cx).state.projects.is_empty() {
            self.store.update(cx, |store, cx| {
                store.ui.is_shown_around = true;
                store.save(cx);
            });
        }
        self.ask_plain(Modal::Tour(Stop::Projects), window, cx);
    }

    /// The part it points at now, how many there are, and which of them this is. A part that is not in the window, such
    /// as a closed sidebar, is left out.
    fn tour_now(&self) -> Option<(Stop, usize, usize)> {
        let Some(Modal::Tour(stop)) = &self.modal else { return None };
        let at = self.stops.iter().position(|own| own >= stop).or(self.stops.len().checked_sub(1))?;
        Some((self.stops[at], at, self.stops.len()))
    }

    fn has_git(&self, cx: &App) -> bool {
        let store = self.store.read(cx);
        let own = store
            .selected()
            .and_then(|workspace| store.state.projects.iter().find(|project| project.id == workspace.project));
        own.is_none_or(|project| project.kind == ProjectKind::Git)
    }

    /// The title of the card that is shown, and what it says.
    #[must_use]
    pub fn tour_words(&self, cx: &App) -> Option<(&'static str, String)> {
        let has_git = self.has_git(cx);
        self.tour_now().map(|(stop, ..)| (stop.title(has_git), stop.lines(has_git).collect::<Vec<_>>().join(" ")))
    }

    /// Which card is shown, from 1, and of how many.
    #[must_use]
    pub fn tour_count(&self) -> Option<(usize, usize)> {
        self.tour_now().map(|(_, at, count)| (at + 1, count))
    }

    pub(crate) fn step_tour(&mut self, step: isize, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, at, _)) = self.tour_now() else { return self.dismiss(window, cx) };
        match at.checked_add_signed(step).map(|next| self.stops.get(next)) {
            Some(Some(next)) => {
                self.modal = Some(Modal::Tour(*next));
                self.modal_scroll = ScrollHandle::new();
                // It would cover some of the others.
                self.is_sidebar_over = false;
                cx.notify();
            }
            // Behind the last one.
            Some(None) => self.dismiss(window, cx),
            None => {}
        }
    }

    fn tour_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // A key that is held would run through all of it, and go on in the terminal.
        if event.is_held {
            return cx.stop_propagation();
        }
        match event.keystroke.key.as_str() {
            "escape" => self.dismiss(window, cx),
            "enter" | "right" | "down" => self.step_tour(1, window, cx),
            "left" | "up" => self.step_tour(-1, window, cx),
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(crate) fn tour(&self, window: &Window, cx: &Context<Self>) -> Option<AnyElement> {
        let (stop, at, count) = self.tour_now()?;
        let palette = Palette::get(cx);
        let scale = theme::scale(cx);
        let card = self.tour_card(stop, at, count, window, cx);
        let (spots, shell) = (self.spots.clone(), cx.weak_entity());
        let whole = window.viewport_size();
        let arrange = move |_: Bounds<Pixels>, window: &mut Window, cx: &mut App| {
            let spot = spots.find(stop);
            if spot.is_none() || spots.count() != count {
                // A part came or went, so it is drawn once more with what is there now.
                let shell = shell.clone();
                // An error means that the window is gone.
                cx.defer(move |cx| drop(shell.update(cx, |_, cx| cx.notify())));
            }
            let spot = spot?;
            let mut card = card;
            let free = size(AvailableSpace::MinContent, AvailableSpace::MinContent);
            let own = card.layout_as_root(free, window, cx);
            let (at, beside) = place(spot, own, whole, scale);
            card.prepaint_at(at, window, cx);
            Some((spot, card, Bounds::new(at, own), beside))
        };
        let shade = gpui::black().opacity(if palette.is_dark { 0.5 } else { 0.25 });
        let draw = move |_: Bounds<Pixels>, arranged: Option<_>, window: &mut Window, cx: &mut App| {
            let all = Bounds::new(point(px(0.0), px(0.0)), whole);
            let Some((spot, mut card, own, beside)): Option<Arranged> = arranged else {
                return window.paint_quad(fill(all, shade));
            };
            // Everything but the part it is about steps back.
            let lit = spot.dilate(px(3.0 * scale)).intersect(&all);
            let rest = [
                Bounds::from_corners(all.origin, point(all.right(), lit.top())),
                Bounds::from_corners(point(all.left(), lit.bottom()), all.bottom_right()),
                Bounds::from_corners(point(all.left(), lit.top()), lit.bottom_left()),
                Bounds::from_corners(lit.top_right(), point(all.right(), lit.bottom())),
            ];
            rest.into_iter().for_each(|part| window.paint_quad(fill(part, shade)));
            window.paint_quad(outline(lit, palette.text, gpui::BorderStyle::Solid));
            card.paint(window, cx);
            let Some(beside) = beside else { return };
            let [tip, one, other] = arrow(spot, own, beside, scale);
            let mut inside = PathBuilder::fill();
            inside.move_to(tip);
            inside.line_to(one);
            inside.line_to(other);
            inside.close();
            let mut edge = PathBuilder::stroke(px(1.0));
            edge.move_to(one);
            edge.line_to(tip);
            edge.line_to(other);
            // They have a size, so they can be drawn.
            if let (Ok(inside), Ok(edge)) = (inside.build(), edge.build()) {
                window.paint_path(inside, palette.panel);
                window.paint_path(edge, palette.line);
            }
        };
        let ground = div().id("tour").occlude().absolute().top_0().left_0().size_full();
        let ground = ground.track_focus(&self.modal_focus).key_context("Dialog");
        let ground = ground.on_key_down(cx.listener(Self::tour_key));
        Some(ground.child(canvas(arrange, draw).size_full()).into_any_element())
    }

    fn tour_card(&self, stop: Stop, at: usize, count: usize, window: &Window, cx: &Context<Self>) -> AnyElement {
        let palette = Palette::get(cx);
        let has_git = self.has_git(cx);
        let keys = Kbd::binding_for_action(stop.action(has_git).as_ref(), None, window);
        let does = if stop == Stop::More && !has_git { Stop::Status.key_does() } else { stop.key_does() };
        let keys = keys.map(|keys| {
            let row = div().flex().items_center().gap(dp(6.0)).text_size(theme::SMALL).text_color(palette.faint);
            row.child(keys).child(does)
        });
        let is_last = at + 1 == count;
        let skip = self.button("tour-skip", t!("Skip"), false, cx);
        let back = self.button("tour-back", t!("Back"), false, cx);
        let next = self.button("tour-next", if is_last { t!("Done") } else { t!("Next") }, true, cx);
        let buttons = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .items_center()
            .gap(dp(8.0))
            .child(
                div().flex_grow(1.0).whitespace_nowrap().text_size(theme::SMALL).text_color(palette.faint).child(t!(
                    "{at} of {count}",
                    at = at + 1,
                    count = count
                )),
            )
            .when(!is_last, |row| {
                row.child(skip.on_click(cx.listener(|shell, _, window, cx| shell.dismiss(window, cx))))
            })
            .when(at > 0, |row| {
                row.child(back.on_click(cx.listener(|shell, _, window, cx| shell.step_tour(-1, window, cx))))
            })
            .child(next.on_click(cx.listener(|shell, _, window, cx| shell.step_tour(1, window, cx))));
        // With large letters in a small window the text gives way, and not the buttons.
        let lines =
            div().id("tour-lines").flex().flex_col().gap(dp(10.0)).overflow_y_scroll().track_scroll(&self.modal_scroll);
        let lines = lines.text_color(palette.dim).max_h_full();
        let room = window.viewport_size().map(|side| side - theme::pixels(MARGIN * 2.0, cx));
        div()
            .id("tour-card")
            .occlude()
            .flex()
            .flex_col()
            .gap(dp(10.0))
            .w(dp(WIDE))
            .max_w(room.width)
            .max_h(room.height)
            .p(dp(16.0))
            .bg(palette.panel)
            .border_1()
            .border_color(palette.line)
            .rounded(theme::ROUND_LARGE)
            .shadow_lg()
            .text_color(palette.text)
            .text_size(theme::BODY)
            .font_family(theme::UI_FONT)
            .child(div().text_size(theme::TITLE).font_weight(FontWeight::SEMIBOLD).child(stop.title(has_git)))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_col()
                    .min_h_0()
                    .child(lines.children(stop.lines(has_git).map(|line| div().child(line))))
                    .child(Scrollbar::vertical(&self.modal_scroll).mode(ScrollbarMode::Always)),
            )
            .children(keys)
            .child(buttons.pt(dp(4.0)))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn bounds(x: f32, y: f32, width: f32, height: f32) -> Bounds<Pixels> {
        Bounds::new(point(px(x), px(y)), size(px(width), px(height)))
    }

    #[rstest]
    #[case::button_at_the_top(bounds(400.0, 10.0, 100.0, 20.0), (300.0, 42.0), Some(Beside::Below))]
    #[case::button_in_the_corner(bounds(960.0, 10.0, 30.0, 20.0), (692.0, 42.0), Some(Beside::Below))]
    #[case::line_at_the_bottom(bounds(700.0, 670.0, 290.0, 20.0), (692.0, 458.0), Some(Beside::Above))]
    #[case::bar_at_the_left(bounds(0.0, 40.0, 280.0, 630.0), (292.0, 255.0), Some(Beside::Right))]
    #[case::bar_at_the_right(bounds(700.0, 40.0, 300.0, 630.0), (388.0, 255.0), Some(Beside::Left))]
    #[case::whole_window(bounds(0.0, 0.0, 1000.0, 700.0), (350.0, 492.0), None)]
    #[case::most_of_it_below_a_gap(bounds(10.0, 150.0, 980.0, 545.0), (350.0, 8.0), None)]
    fn given_part_of_the_window_when_placing_its_card_then_it_stands_beside_it_and_in_the_window(
        #[case] spot: Bounds<Pixels>,
        #[case] expected: (f32, f32),
        #[case] side: Option<Beside>,
    ) {
        // Given
        let (card, window) = (size(px(300.0), px(200.0)), size(px(1000.0), px(700.0)));

        // When
        let (at, beside) = place(spot, card, window, 1.0);

        // Then
        assert_eq!(((f32::from(at.x), f32::from(at.y)), beside), (expected, side));
    }

    #[test]
    fn given_button_in_the_corner_when_drawing_the_arrow_then_it_points_at_the_button_from_the_edge_of_the_card() {
        // Given
        let (spot, card) = (bounds(960.0, 10.0, 24.0, 20.0), bounds(692.0, 42.0, 300.0, 200.0));

        // When
        let ends = arrow(spot, card, Beside::Below, 1.0).map(|end| (f32::from(end.x), f32::from(end.y)));

        // Then
        assert_eq!(ends, [(972.0, 35.0), (965.0, 42.0), (979.0, 42.0)]);
    }
}
