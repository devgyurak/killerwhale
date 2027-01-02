//! What a picture stands on. It can be held and pulled when the picture is larger than its place, and magnified.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Bounds, ClickEvent, CursorStyle, DispatchPhase, Div, Element, ElementId, GlobalElementId, Hitbox,
    HitboxBehavior, InspectorElementId, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    PinchEvent, Pixels, Point, ScrollEvent, ScrollHandle, Size, TouchPhase, Window, canvas, div, point, px,
};
use gpui_component::scroll::{Scrollbar, ScrollbarMode};
use gpui_component::tooltip::Tooltip;

use crate::assets::{ZOOM_IN, ZOOM_OUT};
use crate::theme::{self, Palette, dp};
use crate::tool::tool;

/// Where the buttons stop. Everything else goes through all sizes between the first and the last.
const STEPS: [f32; 9] = [0.25, 0.4, 0.55, 0.7, 0.85, 1.0, 1.25, 1.6, 2.0];
/// So far has the mouse to go, in points, until the picture is about 2.7 times as large.
const REACH: f32 = 250.0;
/// Every size of a letter is drawn once and then kept until the window is closed, so there are only so many of them.
const SIZES_IN_ONE: f32 = 20.0;

/// A hand that clicks is not quite still.
const STILL: Pixels = px(4.0);

fn is_far(way: Point<Pixels>) -> bool {
    way.x.abs().max(way.y.abs()) > STILL
}

#[derive(Clone, Copy, PartialEq)]
enum Hold {
    Pull,
    Magnify,
}

/// How everything was when the user pressed the button.
#[derive(Clone, Copy)]
struct Held {
    hold: Hold,
    mouse: Point<Pixels>,
    picture: Point<Pixels>,
    zoom: f32,
}

/// Whatever stands on it has to say so with `stands`, or holding that would pull the ground as well.
#[derive(Clone)]
pub struct Ground {
    pub scroll: ScrollHandle,
    /// As the user wants it. Small movements add up here before anything is drawn in another size.
    zoom: Rc<Cell<f32>>,
    /// Of the picture when it is not magnified.
    size: Rc<Cell<Size<Pixels>>>,
    held: Rc<Cell<Option<Held>>>,
    /// The button was pressed on something that stands here, and not on the ground.
    is_taken: Rc<Cell<bool>>,
    /// Where the button was pressed last, and whether the mouse was away from there since, also when it came back.
    pressed: Rc<Cell<Point<Pixels>>>,
    was_away: Rc<Cell<bool>>,
    /// The fingers began to scroll without a key. What comes until they begin again belongs to that, also when a key is
    /// pressed while it still coasts.
    is_plain: Rc<Cell<bool>>,
}

impl Default for Ground {
    fn default() -> Self {
        Self {
            scroll: ScrollHandle::new(),
            zoom: Rc::new(Cell::new(1.0)),
            size: Rc::default(),
            held: Rc::default(),
            is_taken: Rc::default(),
            pressed: Rc::default(),
            was_away: Rc::default(),
            is_plain: Rc::default(),
        }
    }
}

/// Where a picture has to be so that what is at `fixed` stays there.
fn around(fixed: Point<Pixels>, picture: Point<Pixels>, times: f32) -> Point<Pixels> {
    fixed - (fixed - picture) * times
}

impl Ground {
    /// How large the picture has to be drawn.
    pub fn zoom(&self) -> f32 {
        (self.zoom.get() * SIZES_IN_ONE).round() / SIZES_IN_ONE
    }

    /// Something on the ground. It does not block the mouse, because the part of the window around it wants to know that
    /// somebody clicked there.
    pub fn stands<E: InteractiveElement + Styled>(&self, thing: E) -> E {
        let is_taken = self.is_taken.clone();
        thing.cursor_default().on_mouse_down(MouseButton::Left, move |_, _, _| is_taken.set(true))
    }

    /// Somebody who pulls the ground by something on it does not click on that.
    pub fn was_pulled(&self, click: &ClickEvent) -> bool {
        let ClickEvent::Mouse(click) = click else { return false };
        self.was_away.get() || is_far(click.up.position - click.down.position)
    }

    fn can_move(&self) -> bool {
        let most = self.scroll.max_offset();
        most.x > px(0.0) || most.y > px(0.0)
    }

    /// Not left to the next drawing: what is out of sight is left out by this offset before that.
    fn put(&self, picture: Point<Pixels>) {
        let (size, place) = (self.size.get(), self.scroll.bounds().size);
        let within =
            |at: Pixels, size: Pixels, place: Pixels| at.clamp((place - size * self.zoom()).min(px(0.0)), px(0.0));
        let (x, y) = (within(picture.x, size.width, place.width), within(picture.y, size.height, place.height));
        self.scroll.set_offset(point(x, y));
    }

    /// To be told before anything is left out for being out of sight: a picture that has become smaller is somewhere else.
    pub fn holds(&self, size: Size<Pixels>) {
        self.size.set(size);
        self.put(self.scroll.offset());
    }

    fn magnify(&self, before: Held, zoom: f32) {
        self.zoom.set(zoom.clamp(STEPS[0], STEPS[STEPS.len() - 1]));
        self.put(around(before.mouse - self.scroll.bounds().origin, before.picture, self.zoom() / before.zoom));
    }

    fn now(&self, hold: Hold, mouse: Point<Pixels>) -> Held {
        Held { hold, mouse, picture: self.scroll.offset(), zoom: self.zoom() }
    }

    fn press(&self, event: &MouseDownEvent, window: &mut Window, cx: &mut App) {
        // macOS makes a right click of a click with Control and does not say so before the mouse moves.
        let is_left = event.button == MouseButton::Left && event.modifiers.control;
        if is_left || event.button == MouseButton::Right {
            self.held.set(Some(self.now(Hold::Magnify, event.position)));
            window.refresh();
        }
        if is_left {
            cx.stop_propagation();
        }
    }

    fn drag(&self, event: &MouseMoveEvent, window: &mut Window, cx: &App) {
        let Some(held) = self.held.get() else { return };
        // The border of a part of the window lies over the ground, and the user has taken hold of that.
        if cx.has_active_drag() {
            self.held.set(None);
            self.put(held.picture);
            window.refresh();
            return;
        }
        let way = event.position - held.mouse;
        match (held.hold, event.pressed_button) {
            (Hold::Pull, Some(MouseButton::Left)) => self.put(held.picture + way),
            (Hold::Magnify, Some(_)) if event.modifiers.control => {
                self.magnify(held, held.zoom * (f32::from(way.x - way.y) / REACH).exp());
            }
            (Hold::Magnify, Some(_)) => return,
            // The button may have been let go of outside the window.
            _ => self.held.set(None),
        }
        window.refresh();
    }

    /// The mouse may leave the place while it holds the ground, so this listens to all of the window.
    fn watch(&self, place: &Hitbox, window: &mut Window) {
        match self.held.get().map(|held| held.hold) {
            Some(Hold::Pull) => window.set_window_cursor_style(CursorStyle::ClosedHand),
            Some(Hold::Magnify) if window.modifiers().control => {
                window.set_window_cursor_style(CursorStyle::ResizeUpDown);
            }
            _ if self.can_move() => window.set_cursor_style(CursorStyle::OpenHand, place),
            _ => {}
        }
        let (own, on) = (self.clone(), place.clone());
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                own.pressed.set(event.position);
                own.was_away.set(false);
            }
            // Also on what stands on the ground.
            if phase == DispatchPhase::Capture && on.should_handle_scroll(window) {
                own.press(event, window, cx);
            }
        });
        let own = self.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture {
                if event.pressed_button.is_some() && is_far(event.position - own.pressed.get()) {
                    own.was_away.set(true);
                }
                own.drag(event, window, cx);
            }
        });
        let own = self.clone();
        window.on_mouse_event(move |_: &MouseUpEvent, phase, window, _| {
            if phase == DispatchPhase::Capture && own.held.take().is_some() {
                window.refresh();
            }
        });
        let (own, on) = (self.clone(), place.clone());
        window.on_mouse_event(move |event: &ScrollEvent, phase, window, cx| {
            if phase != DispatchPhase::Capture {
                return;
            }
            let has_key = event.modifiers.control || event.modifiers.platform;
            if event.touch_phase == TouchPhase::Started {
                own.is_plain.set(!has_key);
            }
            let is_plain = event.delta.precise() && own.is_plain.get();
            if has_key && !is_plain && on.should_handle_scroll(window) {
                let way = f32::from(event.delta.pixel_delta(window.line_height()).y);
                own.magnify(own.now(Hold::Magnify, event.position), own.zoom.get() * (way / REACH).exp());
                cx.stop_propagation();
                window.refresh();
            }
        });
        let (own, on) = (self.clone(), place.clone());
        window.on_mouse_event(move |event: &PinchEvent, phase, window, cx| {
            if phase == DispatchPhase::Capture && on.should_handle_scroll(window) {
                own.magnify(own.now(Hold::Magnify, event.position), own.zoom.get() * (1.0 + event.delta));
                cx.stop_propagation();
                window.refresh();
            }
        });
    }

    /// Goes to another size around the middle of the place.
    fn to(&self, choose: fn(f32) -> f32) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
        let own = self.clone();
        move |_, window, _| {
            own.magnify(own.now(Hold::Magnify, own.scroll.bounds().center()), choose(own.zoom()));
            window.refresh();
        }
    }

    /// Below the picture and not on it. There it would have to hide the click from the boxes, and with them from the part
    /// of the window around it.
    fn magnifier(&self, palette: Palette) -> Div {
        let smaller = |zoom: f32| STEPS.into_iter().rev().find(|step| *step < zoom - 0.01).unwrap_or(STEPS[0]);
        let larger = |zoom: f32| STEPS.into_iter().find(|step| *step > zoom + 0.01).unwrap_or(STEPS[STEPS.len() - 1]);
        let size = div()
            .id("zoom-none")
            .w(dp(38.0))
            .text_center()
            .text_size(theme::SMALL)
            .text_color(palette.dim)
            .cursor_pointer()
            .hover(|style| style.text_color(palette.text))
            .tooltip(|window, cx| Tooltip::new(t!("Back to 100%")).build(window, cx))
            .on_click(self.to(|_| 1.0))
            .child(format!("{:.0}%", self.zoom() * 100.0));
        div()
            .flex()
            .flex_none()
            .items_center()
            .justify_end()
            .h(dp(30.0))
            .px(dp(12.0))
            .overflow_hidden()
            .border_t_1()
            .border_color(palette.line)
            .child(
                tool("zoom-out", ZOOM_OUT, t!("Zoom out, or hold Control and drag down"), palette)
                    .on_click(self.to(smaller)),
            )
            .child(size)
            .child(
                tool("zoom-in", ZOOM_IN, t!("Zoom in, or hold Control and drag up"), palette).on_click(self.to(larger)),
            )
    }

    /// `size` is that of the picture when it is not magnified.
    pub fn under(
        &self,
        id: &'static str,
        size: Size<Pixels>,
        picture: impl IntoElement,
        palette: Palette,
    ) -> AnyElement {
        self.holds(size);
        let own = self.clone();
        let place = div()
            .id("ground")
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, _| {
                if !own.is_taken.take() && own.can_move() {
                    own.held.set(Some(own.now(Hold::Pull, event.position)));
                    window.refresh();
                }
            })
            .child(picture);
        // Below the picture, so that whatever stands on it keeps its own cursor. It is painted when the size of the
        // picture is known.
        let own = self.clone();
        let watch = canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, place, window, _| own.watch(&place, window),
        );
        let place = div().relative().flex_1().min_h_0().child(watch.absolute().size_full()).child(place);
        let place = place.child(Scrollbar::new(&self.scroll).mode(ScrollbarMode::Always));
        div().id(id).size_full().flex().flex_col().child(place).child(self.magnifier(palette)).into_any_element()
    }
}

/// Draws everything in it that is measured with `dp` larger or smaller.
pub struct Magnified {
    pub zoom: f32,
    pub picture: AnyElement,
}

impl Magnified {
    fn within<R>(&mut self, window: &mut Window, act: impl FnOnce(&mut AnyElement, &mut Window) -> R) -> R {
        let size = window.rem_size() * self.zoom;
        window.with_rem_size(Some(size), |window| act(&mut self.picture, window))
    }
}

impl Element for Magnified {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        (self.within(window, |picture, window| picture.request_layout(window, cx)), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.within(window, |picture, window| picture.prepaint(window, cx));
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&InspectorElementId>,
        _: Bounds<Pixels>,
        (): &mut (),
        (): &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.within(window, |picture, window| picture.paint(window, cx));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_scrolled_picture_when_it_becomes_smaller_then_it_is_not_left_beyond_its_end() {
        // Given
        let ground = Ground::default();
        ground.scroll.set_offset(point(px(-1000.0), px(-30.0)));

        // When
        ground.holds(gpui::size(px(100.0), px(50.0)));

        // Then
        assert_eq!(ground.scroll.offset(), point(px(-100.0), px(-30.0)));
    }

    #[test]
    fn given_scrolled_picture_when_magnifying_then_what_is_below_the_mouse_stays_there() {
        // Given
        let (mouse, picture) = (point(px(100.0), px(50.0)), point(px(-20.0), px(-10.0)));

        // When
        let after = around(mouse, picture, 2.0);

        // Then
        assert_eq!(after, point(px(-140.0), px(-70.0)));
    }
}
