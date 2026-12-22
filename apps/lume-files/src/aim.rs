// SPDX-License-Identifier: GPL-3.0-only
//! Where a drag over the window was moved to, one for all that takes a drop
//! (the folder pane, the sidebar's rows, the tabs). A drop goes where the
//! drag was moved to, not to what came under it meanwhile: the listing
//! changed, the sidebar scrolled or opened over the pane, a tab closed.

use std::cell::RefCell;

use cosmic::iced::{Point, Vector};
use cosmic::iced::clipboard::dnd::{DndEvent, DndSurface, OfferEvent, SourceEvent};

use crate::dnd::DropTo;

/// A drag that moves less than this (logical px) stands still.
const STILL: f32 = 1.0;

#[derive(Default)]
struct Drag {
    /// Where it last moved to by itself, in the window, and where a drop
    /// there went. The same place told again (new drop rectangles, a new
    /// frame) is no movement.
    aimed: Option<(Point, Option<DropTo>)>,
    /// The drop rectangle it is over, not dropped yet.
    on: Option<u128>,
    /// Started in one of our windows, which hears when it ends.
    own: bool,
}

thread_local! {
    static DRAG: RefCell<Drag> = RefCell::default();
}

/// Whether the drag that is over the drop rectangle `on`, at `at` in the
/// window, may be dropped there, `to`: not when that came under it by itself.
pub fn at(on: u128, at: Point, to: Option<&DropTo>) -> bool {
    DRAG.with_borrow_mut(|drag| {
        drag.on = Some(on);
        drag.moved(at, to)
    })
}

impl Drag {
    /// It is told at `at`, over what drops `to`. Whether it may be dropped.
    fn moved(&mut self, at: Point, to: Option<&DropTo>) -> bool {
        match &self.aimed {
            Some((from, meant)) if from.distance(at) < STILL => meant.as_ref() == to,
            _ => {
                self.aimed = Some((at, to.cloned()));
                true
            }
        }
    }
}

/// A drag of our own starts.
pub fn own_starts() {
    DRAG.set(Drag { own: true, ..Drag::default() });
}

/// What takes drops tells every drag event here, before its own part, and how
/// far what it is in has scrolled (the event is told in it).
pub fn heard(event: &DndEvent<DndSurface>, scrolled: Vector) {
    DRAG.with_borrow_mut(|drag| match event {
        DndEvent::Source(SourceEvent::Finished | SourceEvent::Cancelled) => *drag = Drag::default(),
        DndEvent::Offer(_, OfferEvent::Leave) => {
            drag.on = None;
            // The next one to come moved there; our own may be back, and
            // tells when it ends.
            if !drag.own {
                drag.aimed = None;
            }
        }
        DndEvent::Offer(id, OfferEvent::LeaveDestination | OfferEvent::Drop) if *id == drag.on => drag.on = None,
        DndEvent::Offer(_, OfferEvent::Data { .. }) => drag.aimed = None,
        // Over nothing that takes a drop: nor does what comes there.
        DndEvent::Offer(None, OfferEvent::Enter { x, y, .. } | OfferEvent::Motion { x, y }) => {
            drag.on = None;
            drag.moved(Point::new(*x as f32, *y as f32) - scrolled, None);
        }
        _ => {}
    });
}

/// A button is pressed. Whether no drag is on: one that never told how it
/// ended is over. One that is over something goes on, with another button
/// pressed in the middle of it.
pub fn pressed() -> bool {
    DRAG.with_borrow_mut(|drag| {
        let over = drag.on.is_none();
        if over {
            *drag = Drag::default();
        }
        over
    })
}

/// Tests that begin another window on the same thread.
#[cfg(test)]
pub fn forget() {
    DRAG.take();
}
