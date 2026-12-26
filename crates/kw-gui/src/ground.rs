//! What a picture stands on when it is larger than its place. It can be held and pulled.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    AnyElement, App, CursorStyle, DispatchPhase, Hitbox, HitboxBehavior, InteractiveElement, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, ScrollHandle,
    StatefulInteractiveElement, Styled, Window, canvas, div, px,
};

/// Where the mouse and the picture were when the user took hold of it.
#[derive(Clone, Copy)]
struct Held {
    mouse: Point<Pixels>,
    picture: Point<Pixels>,
}

/// Whatever stands on it and takes clicks has to block the mouse, or holding that would pull the ground as well.
#[derive(Default, Clone)]
pub struct Ground {
    pub scroll: ScrollHandle,
    held: Rc<Cell<Option<Held>>>,
}

impl Ground {
    fn can_move(&self) -> bool {
        let most = self.scroll.max_offset();
        most.x > px(0.0) || most.y > px(0.0)
    }

    fn pull(&self, event: &MouseMoveEvent, window: &mut Window) {
        let Some(Held { mouse, picture }) = self.held.get() else { return };
        // The button may have been let go of outside the window.
        if event.pressed_button == Some(MouseButton::Left) {
            // Not left to the next drawing: what is out of sight is left out by this offset before that.
            let (to, most) = (picture + (event.position - mouse), self.scroll.max_offset());
            self.scroll.set_offset(Point { x: to.x.clamp(-most.x, px(0.0)), y: to.y.clamp(-most.y, px(0.0)) });
        } else {
            self.held.set(None);
        }
        window.refresh();
    }

    pub fn under(&self, id: &'static str, picture: impl IntoElement) -> AnyElement {
        let (own, held) = (self.clone(), self.held.clone());
        // The mouse may leave the place while it pulls.
        let watch = move |_, place: Hitbox, window: &mut Window, _: &mut App| {
            if own.held.get().is_some() {
                window.set_window_cursor_style(CursorStyle::ClosedHand);
            } else if own.can_move() {
                window.set_cursor_style(CursorStyle::OpenHand, &place);
            }
            window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, _| {
                if phase == DispatchPhase::Capture {
                    own.pull(event, window);
                }
            });
            window.on_mouse_event(move |event: &MouseUpEvent, phase, window, _| {
                if phase == DispatchPhase::Capture && event.button == MouseButton::Left && held.take().is_some() {
                    window.refresh();
                }
            });
        };
        let own = self.clone();
        let place = div()
            .id(id)
            .size_full()
            .overflow_scroll()
            .track_scroll(&self.scroll)
            .on_mouse_down(MouseButton::Left, move |event: &MouseDownEvent, window, _| {
                if own.can_move() {
                    own.held.set(Some(Held { mouse: event.position, picture: own.scroll.offset() }));
                    window.refresh();
                }
            })
            .child(picture);
        // Below the picture, so that whatever stands on it keeps its own cursor. It is painted when the size of the
        // picture is known.
        let watch = canvas(|bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal), watch);
        div().relative().size_full().child(watch.absolute().size_full()).child(place).into_any_element()
    }
}
