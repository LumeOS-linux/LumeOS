// SPDX-License-Identifier: GPL-3.0-only
//! What floats over the window (dialogs, menus): the suite's popup shadow,
//! the room it needs, and the cards' opening and closing.
//!
//! The grey corners (2026-12-11): libcosmic draws a popover's popup in an
//! overlay layer clipped to the popup's own bounds, so a card's drop shadow
//! was cut to the card's rectangle. Nothing showed around the card, and
//! between its rounded edge and the box the shadow filled four grey
//! squares. Every floating card now sits in [`BLEED`] px of transparent room
//! (the shadow's reach) and its anchor moves back by as much.

use std::time::Instant;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay};
use cosmic::iced::{Border, Color, Event, Length, Padding, Point, Rectangle, Shadow, Size, Vector};
use cosmic::widget;

use crate::Message;
use crate::anim::Pop;

/// The shadow's reach around a card, px (PopupShadow.qml `_reach`: blur 24
/// + offset 6, and a little).
pub const BLEED: f32 = 32.0;

/// Rich macOS Tahoe floating menu drop-shadow scale (clear ambient depth in light & dark).
const SHADOW_SCALE: f32 = 0.78;

/// PopupShadow.qml's strength over its 0.5 reference: Theme.qml
/// `panelShadowOpacity` = pick(0.50, 0.62) × `shadowScale`, doubled in the
/// dark as `launcherShadowOpacity` is (2026-12-11, the owner: the dialogs'
/// shadow must show in the dark too; black at the flat strength over a
/// near-black window took it from 17 to 15).
fn strength(dark: bool) -> f32 {
    (if dark { 0.62 * DARK_SHADOW_BOOST } else { 0.50 }) * SHADOW_SCALE / 0.5
}

/// Theme.qml's rule for a drop that must read on a dark desktop
/// (`launcherShadowOpacity`: ... × shadowScale × 2).
const DARK_SHADOW_BOOST: f32 = 2.0;

/// One of PopupShadow's two shadows, the size of `content` and shaped by
/// `radius`, drawn under it.
fn shadow_layer<'a>(
    content: Element<'a, Message>,
    radius: f32,
    offset_y: f32,
    blur: f32,
    alpha: f32,
) -> Element<'a, Message> {
    widget::container(content)
        .class(cosmic::style::Container::Custom(Box::new(move |t: &cosmic::Theme| {
            let a = (alpha * strength(t.cosmic().is_dark)).min(1.0);
            cosmic::iced::widget::container::Style {
                border: Border { radius: radius.into(), ..Default::default() },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, a),
                    offset: Vector::new(0.0, offset_y),
                    blur_radius: blur,
                },
                ..Default::default()
            }
        })))
        .into()
}

/// `card` (opaque, rounded by `radius`) with the popups' two shadows, a wide
/// soft one and a tight one on the edge (PopupShadow.qml), in [`BLEED`] px
/// of room so neither is cut.
pub fn shadowed<'a>(card: impl Into<Element<'a, Message>>, radius: f32) -> Element<'a, Message> {
    shadowed_in(card, radius, Padding::new(BLEED))
}

fn shadowed_in<'a>(card: impl Into<Element<'a, Message>>, radius: f32, room: Padding) -> Element<'a, Message> {
    if crate::look::nevoa() {
        return widget::container(card).padding(room).into();
    }
    let tight = shadow_layer(card.into(), radius, 2.0, 7.0, 0.16);
    let wide = shadow_layer(tight, radius, 12.0, 28.0, 0.24);
    widget::container(wide).padding(room).into()
}

/// A menu's room around a card `card_w × card_h` whose corner goes at `at` in
/// a window `window_w × window_h`. When the menu would overflow the bottom edge
/// of the window, flips upward so its bottom edge stays anchored directly at
/// the click point `at.y` (matching macOS Finder).
pub fn menu_room(at: Point, card_w: f32, card_h: f32, window_w: f32, window_h: f32) -> (Padding, Point) {
    let x = if at.x + card_w > window_w - 8.0 {
        (at.x - card_w).max(8.0)
    } else {
        at.x.max(8.0)
    };
    let y = if at.y + card_h > window_h - 8.0 {
        (at.y - card_h).max(8.0)
    } else {
        at.y.max(8.0)
    };
    let left = x.clamp(0.0, BLEED);
    let top = y.clamp(0.0, BLEED);
    let right = (window_w - x - card_w).clamp(0.0, BLEED);
    let bottom = (window_h - y - card_h).clamp(0.0, BLEED);
    let room = Padding { top, right, bottom, left };
    (room, Point::new(x - left, y - top))
}

/// A dialog's card, shadowed, at its opening or closing.
pub fn dialog<'a>(card: impl Into<Element<'a, Message>>, radius: f32, pop: Option<Pop>) -> Element<'a, Message> {
    if crate::look::nevoa() {
        // The sheet casts its own shadows, and the window is dimmed under it.
        let (opacity, scale) = pop.map_or((1.0, 1.0), |pop| pop.value(Instant::now()));
        let mut p = crate::look::palette();
        p.sheet.scrim.a *= opacity;
        return lume_ui::shell::dialog::scrim(crate::motion::fade_scale(card, opacity, scale), None, p);
    }
    panel(card, radius, pop)
}

/// The same over a window that is still in use: Quick Look's.
pub fn panel<'a>(card: impl Into<Element<'a, Message>>, radius: f32, pop: Option<Pop>) -> Element<'a, Message> {
    let el = shadowed(card, radius);
    match pop {
        Some(pop) => {
            let (opacity, scale) = pop.value(Instant::now());
            crate::motion::fade_scale(el, opacity, scale)
        }
        None => el,
    }
}

/// A menu card's two shadows, with no room around (a menu and its
/// submenu each cast their own; [`menu`] gives the room).
pub fn menu_shadow<'a>(card: impl Into<Element<'a, Message>>, radius: f32) -> Element<'a, Message> {
    shadowed_in(card, radius, Padding::ZERO)
}

/// A menu's cards (shadowed by [`menu_shadow`]) in their room, at their
/// opening or closing: the menus' motion (`lume_ui::anim::Reveal::menu`):
/// at once, out with a fade, no slide.
pub fn menu<'a>(
    cards: impl Into<Element<'a, Message>>,
    reveal: Option<lume_ui::anim::Reveal>,
    room: Padding,
) -> Element<'a, Message> {
    let el: Element<'a, Message> = widget::container(cards).padding(room).into();
    match reveal {
        Some(r) => {
            crate::motion::fade_rise(el, r.value().0, 0.0)
        }
        None => el,
    }
}

/// What lies over the folder: a press on it, of whichever button, is not of what
/// is under it, which is not seen there. The wheel goes through.
pub fn holds<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    // iced's area keeps no press of the right button for itself.
    let others = cosmic_files::mouse_area::MouseArea::new(content).on_right_press(|_| Message::None).on_middle_press(|_| Message::None);
    widget::mouse_area(others).only_covers().on_press(Message::None).into()
}

/// A closing card drawn while it fades: every message it would send is dropped.
pub fn deaf<'a>(el: Element<'a, Message>) -> Element<'a, Message> {
    el.map(|_| Message::None)
}

/// Shields an underlying layer from pointer hover and mouse events whenever a
/// popup, menu, or modal dialog is open above it, preventing hover highlights
/// and pointer cursor shapes from bleeding through behind the popup.
///
/// Always stays in the widget tree with a `muted: bool` flag so toggling a
/// popup NEVER changes the widget `TypeId` or resets `scrollable::State` inside
/// child `fast_wheel` views.
pub fn mute_cursor<'a>(content: impl Into<Element<'a, Message>>, muted: bool) -> Element<'a, Message> {
    Element::new(MuteCursor { content: content.into(), muted })
}

struct MuteCursor<'a> {
    content: Element<'a, Message>,
    muted: bool,
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for MuteCursor<'_> {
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

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut cosmic::iced::advanced::clipboard::DndDestinationRectangles,
    ) {
        if !self.muted {
            self.content.as_widget().drag_destinations(&tree.children[0], layout, renderer, dnd_rectangles);
        }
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
        if self.muted {
            if matches!(
                event,
                Event::Mouse(
                    mouse::Event::CursorMoved { .. }
                        | mouse::Event::CursorEntered
                        | mouse::Event::ButtonPressed(_)
                        | mouse::Event::ButtonReleased(_)
                        | mouse::Event::WheelScrolled { .. }
                )
            ) {
                return;
            }
            self.content.as_widget_mut().update(
                &mut tree.children[0],
                event,
                layout,
                mouse::Cursor::Unavailable,
                renderer,
                clipboard,
                shell,
                viewport,
            );
            return;
        }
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
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        if self.muted {
            return mouse::Interaction::None;
        }
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        // It is out of reach of the hand: there is nothing in it to click.
        if self.muted {
            return cosmic::iced_accessibility::A11yTree::default();
        }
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
        let effective_cursor = if self.muted { mouse::Cursor::Unavailable } else { cursor };
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            effective_cursor,
            viewport,
        );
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
    use cosmic::iced::core::renderer::Headless;
    use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

    /// What the window lays out over the list and the sidebar (and the
    /// sidebar's plate) must not hide
    /// their drop targets from the compositor (2026-12-20: nothing could be
    /// dropped on lume-files, as this dropped them), unless a popup is open.
    #[test]
    fn the_drop_targets_show_through_unless_a_popup_is_open() {
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let count = |renderer: &mut cosmic::Renderer, muted: bool| {
            let target = crate::view::drop_target(
                widget::Space::new().width(100.0).height(40.0).into(),
                crate::dnd::DropTo::Trash,
                crate::DropHover::Sidebar(0),
                false,
                8.0,
            );
            // As the sidebar has it: its rows under the sliding plate.
            let rows = widget::column::with_capacity(1).push(target);
            let plate = crate::motion::Plate::new(rows, (None, Some(0), 1.0));
            let ui = UserInterface::build(mute_cursor(plate, muted), Size::new(300.0, 200.0), Cache::default(), renderer);
            ui.dnd_rectangles(0, renderer).into_rectangles().len()
        };
        assert_eq!(count(&mut renderer, false), 1);
        assert_eq!(count(&mut renderer, true), 0);
    }

    /// A hover rebuilds the target (its highlight): it keeps its id with the
    /// compositor (the tree's diff hands it back) and still takes the drop.
    #[test]
    fn a_rebuilt_drop_target_still_takes_the_drop() {
        use cosmic::iced::clipboard::dnd::{DndAction, DndEvent, OfferEvent};

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        let view = |hovered: bool| {
            crate::view::drop_target(
                widget::Space::new().width(100.0).height(40.0).into(),
                crate::dnd::DropTo::Trash,
                crate::DropHover::Sidebar(3),
                hovered,
                8.0,
            )
        };
        let size = Size::new(300.0, 200.0);
        let mut messages = Vec::new();
        let mut ui = UserInterface::build(view(false), size, Cache::default(), &mut renderer);
        let first = ui.dnd_rectangles(0, &renderer).into_rectangles();
        let id = Some(first[0].id);
        // A motion enters it as well (an Enter carries a window handle).
        let _ = ui.update(
            &[Event::Dnd(DndEvent::Offer(id, OfferEvent::Motion { x: 10.0, y: 10.0 }))],
            mouse::Cursor::Unavailable,
            &mut renderer,
            &mut cosmic::iced::advanced::clipboard::Null,
            &mut messages,
        );
        assert!(matches!(messages[..], [Message::DropHover(Some(crate::DropHover::Sidebar(3)))]), "{messages:?}");

        // The hover redraws it.
        let mut ui = UserInterface::build(view(true), size, ui.into_cache(), &mut renderer);
        let again = ui.dnd_rectangles(0, &renderer).into_rectangles();
        assert_eq!(first[0].id, again[0].id);
        let events = [
            Event::Dnd(DndEvent::Offer(id, OfferEvent::SelectedAction(DndAction::Move))),
            Event::Dnd(DndEvent::Offer(id, OfferEvent::Drop)),
            Event::Dnd(DndEvent::Offer(
                id,
                OfferEvent::Data { data: b"file:///tmp/f43/a.bin\r\n".to_vec(), mime_type: "text/uri-list".into() },
            )),
        ];
        messages.clear();
        let _ = ui.update(
            &events,
            mouse::Cursor::Unavailable,
            &mut renderer,
            &mut cosmic::iced::advanced::clipboard::Null,
            &mut messages,
        );
        let dropped: Vec<_> = messages
            .iter()
            .filter_map(|m| match m {
                Message::FileDrop(crate::dnd::DropTo::Trash, d, action) => Some((d.paths.clone(), *action)),
                _ => None,
            })
            .collect();
        assert_eq!(dropped, vec![(vec![std::path::PathBuf::from("/tmp/f43/a.bin")], DndAction::Move)]);
    }
}
