// SPDX-License-Identifier: GPL-3.0-only
//! A sidebar row or a tab as a drop target. As in the folder pane
//! (`marquee`), a drop goes where the drag was moved to (`aim`): when another
//! place or tab comes under a drag that stands still, or this one scrolls
//! away from it, it is not lit and takes nothing until the drag moves. Only
//! what changes sends a message, never the motion.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::clipboard::dnd::{self as wdnd, DndAction, DndDestinationRectangle, DndEvent, OfferEvent};
use cosmic::iced::clipboard::mime::AllowedMimeTypes;
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, window};

use crate::dnd::{DropTo, Dropped};
use crate::{DropHover, Message};

#[derive(Default)]
struct State {
    drop_id: u128,
    over: Option<Over>,
}

/// A drag over this target.
struct Over {
    /// Where it is, in the window.
    at: Point,
    /// Where a drop goes; nowhere until the drag moves when what is here
    /// changed under it.
    to: Option<DropTo>,
    dropped: bool,
    action: DndAction,
}

pub struct DropSpot<'a> {
    content: Element<'a, Message>,
    to: DropTo,
    key: DropHover,
}

impl<'a> DropSpot<'a> {
    pub fn new(content: impl Into<Element<'a, Message>>, to: DropTo, key: DropHover) -> Self {
        Self { content: content.into(), to, key }
    }

    fn on_dnd(&self, state: &mut State, event: &DndEvent<wdnd::DndSurface>, layout: Layout<'_>, shell: &mut Shell<'_, Message>) {
        crate::aim::heard(event, layout.virtual_offset());
        let my_id = state.drop_id;
        let mine = |id: &Option<u128>| *id == Some(my_id);
        match event {
            DndEvent::Offer(id, OfferEvent::Enter { x, y, .. } | OfferEvent::Motion { x, y }) if mine(id) => {
                if matches!(event, DndEvent::Offer(_, OfferEvent::Enter { .. })) {
                    state.over = None;
                }
                let was = state.over.as_ref();
                let lit = was.is_some_and(|o| o.to.is_some());
                let action = was.map_or(DndAction::empty(), |o| o.action);
                // Told where it is in what scrolls: the sidebar scrolling is no movement.
                let at = Point::new(*x as f32, *y as f32) - layout.virtual_offset();
                let to = crate::aim::at(my_id, at, Some(&self.to)).then(|| self.to.clone());
                if lit != to.is_some() {
                    shell.publish(Message::DropHover(to.is_some().then_some(self.key)));
                }
                state.over = Some(Over { at, to, dropped: false, action });
                shell.capture_event();
            }
            DndEvent::Offer(id, leave @ (OfferEvent::Leave | OfferEvent::LeaveDestination))
                if mine(id) || matches!(leave, OfferEvent::Leave) =>
            {
                if let Some(over) = state.over.take_if(|o| !o.dropped)
                    && over.to.is_some()
                {
                    shell.publish(Message::DropHover(None));
                }
            }
            DndEvent::Offer(id, OfferEvent::SelectedAction(action)) if mine(id) => {
                if let Some(over) = &mut state.over {
                    over.action = *action;
                }
                shell.capture_event();
            }
            DndEvent::Offer(id, OfferEvent::Drop) if mine(id) => {
                self.keep_aim(state, layout, shell);
                if let Some(over) = &mut state.over {
                    over.dropped = true;
                }
                shell.capture_event();
            }
            DndEvent::Offer(id, OfferEvent::Data { data, mime_type }) if mine(id) => {
                if let Some(over) = state.over.take_if(|o| o.dropped)
                    && let Some(to) = over.to
                {
                    match Dropped::try_from((data.clone(), mime_type.clone())) {
                        Ok(dropped) => shell.publish(Message::FileDrop(to, dropped, over.action)),
                        Err(err) => {
                            log::info!("drop of {mime_type} not taken: {err}");
                            shell.publish(Message::DropHover(None));
                        }
                    }
                }
                shell.capture_event();
            }
            _ => {}
        }
    }

    /// Another place may have come here under a drag that stands still, or
    /// this one gone from under it.
    fn keep_aim(&self, state: &mut State, layout: Layout<'_>, shell: &mut Shell<'_, Message>) {
        if let Some(over) = &mut state.over
            && !over.dropped
            && let Some(to) = &over.to
            && (*to != self.to || !layout.bounds().contains(over.at + layout.virtual_offset()))
        {
            over.to = None;
            shell.publish(Message::DropHover(None));
        }
    }
}

impl<'a> From<DropSpot<'a>> for Element<'a, Message> {
    fn from(spot: DropSpot<'a>) -> Self {
        Element::new(spot)
    }
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for DropSpot<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State { drop_id: crate::marquee::next_drop_id(), over: None })
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut DndDestinationRectangles,
    ) {
        let b = layout.bounds();
        dnd_rectangles.push(DndDestinationRectangle {
            id: tree.state.downcast_ref::<State>().drop_id,
            rectangle: wdnd::Rectangle {
                x: f64::from(b.x),
                y: f64::from(b.y),
                width: f64::from(b.width),
                height: f64::from(b.height),
            },
            mime_types: Dropped::allowed().iter().cloned().map(Cow::Owned).collect(),
            actions: DndAction::Copy | DndAction::Move,
            preferred: DndAction::Move,
        });
        self.content.as_widget().drag_destinations(&tree.children[0], layout, renderer, dnd_rectangles);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        let state = tree.state.downcast_mut::<State>();
        match event {
            // Nothing else hears it where no folder is shown.
            Event::Mouse(mouse::Event::ButtonPressed(_)) => {
                crate::aim::pressed();
            }
            Event::Dnd(event) if !shell.is_event_captured() => self.on_dnd(state, event, layout, shell),
            Event::Window(window::Event::RedrawRequested(_)) => self.keep_aim(state, layout, shell),
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::advanced::clipboard::Null;
    use cosmic::iced::core::renderer::Headless;
    use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
    use lume_ui::shell::fast_wheel::{Pin, fast_wheel};
    use std::path::PathBuf;
    use std::time::Instant;

    fn to(name: &str) -> DropTo {
        DropTo::Folder(PathBuf::from("/x").join(name))
    }

    /// Targets side by side, each with its width, or as the sidebar has them,
    /// one over the other in what scrolls (`pin`); a drag over them as the
    /// compositor tells it.
    struct Row {
        pin: Option<Pin>,
        spots: Vec<(&'static str, f32)>,
        renderer: cosmic::Renderer,
        cache: Option<Cache>,
        on: Option<u128>,
        lit: Option<DropHover>,
        dropped: Option<DropTo>,
    }

    impl Row {
        fn new(spots: &[(&'static str, f32)]) -> Self {
            crate::aim::forget();
            let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
            let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
            Self { pin: None, spots: spots.to_vec(), renderer, cache: None, on: None, lit: None, dropped: None }
        }

        fn ui<T>(&mut self, with: impl FnOnce(&mut UserInterface<'_, Message, cosmic::Theme, cosmic::Renderer>, &mut cosmic::Renderer) -> T) -> T {
            // One with no name takes nothing.
            let spots = self.spots.iter().enumerate().map(|(i, (name, w))| {
                let (w, h) = if self.pin.is_some() { (300.0, *w) } else { (*w, 30.0) };
                let space = cosmic::widget::Space::new().width(w).height(h);
                if name.is_empty() {
                    return space.into();
                }
                crate::view::drop_target(space.into(), to(name), DropHover::Tab(i), self.lit == Some(DropHover::Tab(i)), 8.0)
            });
            let spots: Vec<_> = spots.collect();
            let row: Element<'_, Message> = match self.pin {
                Some(pin) => fast_wheel(cosmic::widget::column::with_children(spots)).pin(pin).height(100.0).into(),
                None => cosmic::widget::row::with_children(spots).into(),
            };
            let cache = self.cache.take().unwrap_or_default();
            let mut ui = UserInterface::build(row, Size::new(600.0, 100.0), cache, &mut self.renderer);
            let out = with(&mut ui, &mut self.renderer);
            self.cache = Some(ui.into_cache());
            out
        }

        fn event(&mut self, event: Event) {
            let messages = self.ui(|ui, renderer| {
                let mut messages = Vec::new();
                let _ = ui.update(&[event], mouse::Cursor::Unavailable, renderer, &mut Null, &mut messages);
                messages
            });
            for message in messages {
                match message {
                    Message::DropHover(lit) => self.lit = lit,
                    Message::FileDrop(to, ..) => self.dropped = Some(to),
                    other => panic!("{other:?}"),
                }
            }
        }

        fn offer(&mut self, id: Option<u128>, event: OfferEvent<wdnd::DndSurface>) {
            self.event(Event::Dnd(DndEvent::Offer(id, event)));
        }

        fn frame(&mut self) {
            self.event(Event::Window(window::Event::RedrawRequested(Instant::now())));
        }

        /// The drag is told to be at `x`: off the target it was on, if it is
        /// another's place now.
        fn at(&mut self, x: f64) {
            let rects = self.ui(|ui, renderer| ui.dnd_rectangles(0, renderer).into_rectangles());
            let (x, y) = if self.pin.is_some() { (10.0, x) } else { (x, 10.0) };
            let here = rects
                .iter()
                .map(|r| (r.id, r.rectangle.clone()))
                .find(|(_, r)| (r.x..r.x + r.width).contains(&x) && (r.y..r.y + r.height).contains(&y))
                .map(|(id, _)| id);
            if self.on != here {
                if self.on.is_some() {
                    self.offer(self.on, OfferEvent::LeaveDestination);
                }
                self.on = here;
            }
            self.offer(here, OfferEvent::Motion { x, y });
        }

        fn leave(&mut self) {
            self.on = None;
            self.offer(None, OfferEvent::Leave);
        }

        /// Where a drop goes.
        fn drop(&mut self) -> Option<DropTo> {
            self.offer(self.on, OfferEvent::SelectedAction(DndAction::Move));
            self.offer(self.on, OfferEvent::Drop);
            self.offer(self.on, OfferEvent::Data { data: b"file:///x/f\r\n".to_vec(), mime_type: "text/uri-list".into() });
            self.lit = None;
            self.dropped.take()
        }
    }

    /// The places change under a drag that stands still: under
    /// the same widget (a bookmark goes) and under another (a tab closes and
    /// the others grow).
    #[test]
    fn a_drop_does_not_go_to_a_place_that_came_under_it() {
        let before = [("a", 100.0), ("b", 100.0), ("c", 100.0)];
        for after in [vec![("a", 100.0), ("c", 100.0)], vec![("a", 160.0), ("c", 160.0)]] {
            for (frame, again) in [(true, 0), (false, 0), (true, 1), (false, 3)] {
                let mut row = Row::new(&before);
                row.at(150.0);
                assert_eq!(row.lit, Some(DropHover::Tab(1)));
                row.spots = after.clone();
                if frame {
                    row.frame();
                }
                for _ in 0..again {
                    row.at(150.0);
                }
                if again > 0 || frame {
                    assert_eq!(row.lit, None, "{after:?}, frame {frame}, told again {again}");
                }
assert_eq!(row.drop(), None, "{after:?}, frame {frame}, told again {again}");

                // It moves: it is on what is there.
                row.at(150.0);
                row.at(151.0);
                let i = usize::from(after[0].1 == 100.0);
                assert_eq!(row.lit, Some(DropHover::Tab(i)), "{after:?}");
                assert_eq!(row.drop(), Some(to(after[i].0)), "{after:?}");
            }
        }
    }

    /// It stands still where nothing takes a drop, and the Trash comes there;
    /// or that place leaves it on nothing, and another comes.
    #[test]
    fn a_place_that_came_where_nothing_was_takes_nothing() {
        let places = [("a", 40.0), ("", 40.0), ("trash", 40.0), ("", 40.0), ("e", 40.0)];
        for (scrolls, again) in [(false, 0), (false, 2), (true, 0), (true, 2)] {
            let mut row = Row::new(&places);
            if scrolls {
                row.pin = Some(Pin::default());
            }
            row.at(20.0);
            row.at(60.0);
            assert_eq!(row.lit, None);
            if scrolls {
                row.pin = Some(Pin { run: 1, step: 1, y: 40.0 });
            } else {
                row.spots.remove(0);
            }
            row.frame();
            row.at(60.0);
            for _ in 0..again {
                row.at(60.0);
            }
            assert_eq!((row.lit, row.drop()), (None, None), "scrolls: {scrolls}, told again {again}");
            row.at(61.0);
            assert_eq!(row.drop(), Some(to("trash")));

            // Off it, on nothing, and back under a drag that stands still.
            row.at(60.0);
            assert!(row.lit.is_some());
            let was = std::mem::take(&mut row.spots);
            row.spots = vec![("", 200.0)];
            row.at(60.0);
            assert_eq!(row.drop(), None);
            row.spots = was;
        }
    }

    /// The same place under another widget is still the place.
    #[test]
    fn a_place_that_stays_under_the_drag_takes_it() {
        let mut row = Row::new(&[("a", 100.0), ("b", 100.0)]);
        row.at(150.0);
        row.spots = vec![("b", 200.0)];
        row.at(150.0);
        assert_eq!(row.lit, Some(DropHover::Tab(0)));
        assert_eq!(row.drop(), Some(to("b")));
    }

    /// Slowly, less than a pixel at a time, it gets to the next one.
    #[test]
    fn a_slow_drag_gets_to_the_next_place() {
        let mut row = Row::new(&[("a", 100.0), ("b", 100.0)]);
        for k in 0..20 {
            row.at(97.0 + 0.3 * f64::from(k));
        }
        assert_eq!(row.lit, Some(DropHover::Tab(1)));
        assert_eq!(row.drop(), Some(to("b")));
    }

    /// Another window's drag that left is another when it comes; our own that
    /// left and is back at the same place has not moved.
    #[test]
    fn a_drag_that_left_the_window() {
        for own in [false, true] {
            let mut row = Row::new(&[("a", 100.0)]);
            if own {
                crate::aim::own_starts();
            }
            row.at(50.0);
            row.leave();
            assert_eq!(row.lit, None);
            row.spots = vec![("b", 100.0)];
            row.at(50.0);
            assert_eq!(row.lit, (!own).then_some(DropHover::Tab(0)));
            assert_eq!(row.drop(), (!own).then(|| to("b")));
        }
    }

    /// The sidebar scrolls under a drag that stands still: neither the row
    /// that goes away nor the one that comes takes it.
    #[test]
    fn a_row_that_scrolls_under_the_drag_takes_nothing() {
        for (again, own) in [(0, false), (1, false), (3, true)] {
            let mut row = Row::new(&[("a", 40.0), ("b", 40.0), ("c", 40.0), ("d", 40.0), ("e", 40.0)]);
            if own {
                crate::aim::own_starts();
            }
            row.pin = Some(Pin::default());
            row.at(50.0);
            assert_eq!(row.lit, Some(DropHover::Tab(1)));
            row.pin = Some(Pin { run: 1, step: 1, y: 40.0 });
            row.frame();
            assert_eq!(row.lit, None, "the row scrolled away");
            for _ in 0..again {
                row.at(50.0);
                assert_eq!(row.lit, None, "told again");
            }
            assert_eq!(row.drop(), None, "told again {again} times, our own: {own}");
            row.at(50.0);
            row.at(51.0);
            assert_eq!((row.lit, row.drop()), (Some(DropHover::Tab(2)), Some(to("c"))));
        }
    }
}
