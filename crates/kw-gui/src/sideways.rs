//! How far lines that are longer than their place are pushed to the left, for whoever draws them and for the scrollbar.

use std::cell::Cell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{Bounds, Pixels, Point, Size, canvas, point, px, size};
use gpui_component::scroll::ScrollbarHandle;

#[derive(Clone, Default)]
pub struct Sideways {
    left: Rc<Cell<Pixels>>,
    /// Of the longest line, with everything that stands before it.
    widest: Rc<Cell<Pixels>>,
    /// How many lines stand beside each other.
    columns: Rc<Cell<u16>>,
    place: Rc<Cell<Bounds<Pixels>>>,
}

impl Sideways {
    /// Without any width when lines are wrapped.
    pub fn holds(&self, widest: Pixels, columns: u16) {
        self.widest.set(widest);
        self.columns.set(columns.max(1));
    }

    /// Learns the place it is in, so it has to stand before the lines.
    pub fn place(&self) -> impl IntoElement + use<> {
        let own = self.place.clone();
        canvas(move |bounds, _, _| own.set(bounds), |_, (), _, _| {}).absolute().size_full()
    }

    /// The part of the longest line there is no room for.
    fn hidden(&self) -> Pixels {
        (self.widest.get() - self.place.get().size.width / f32::from(self.columns.get().max(1))).max(px(0.0))
    }

    pub fn left(&self) -> Pixels {
        self.left.get().min(self.hidden())
    }

    pub fn go(&self, left: Pixels) {
        self.left.set(left.clamp(px(0.0), self.hidden()));
    }
}

impl ScrollbarHandle for Sideways {
    fn viewport_bounds(&self) -> Bounds<Pixels> {
        self.place.get()
    }

    fn offset(&self) -> Point<Pixels> {
        point(-self.left(), px(0.0))
    }

    fn set_offset(&self, offset: Point<Pixels>) {
        self.go(-offset.x);
    }

    fn content_size(&self) -> Size<Pixels> {
        let place = self.place.get().size;
        size(place.width + self.hidden(), place.height)
    }
}
