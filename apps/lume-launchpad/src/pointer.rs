// SPDX-License-Identifier: GPL-3.0-or-later
//! The pointer, one event at a time.
//!
//! What comes together is handed over together, with where the pointer is by
//! the end of it: pressed here and let go there in one go, both are there.
//! And what the app is told by a subscription comes after what its widgets
//! say, or not at all if it was not listening yet. Around the whole view,
//! [`InOrder`] keeps where the pointer was at each event, and tells the app of
//! a press, its way and its release in the order they were made.

use cosmic::Element;
use cosmic::iced::core::widget::{Operation, Tree, tree};
use cosmic::iced::core::{Clipboard, Layout, Shell, Widget, layout, overlay, renderer};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, mouse};

use crate::Message;

#[derive(Debug, Clone, Copy, Default)]
struct Pointer {
    /// `None`: it has not moved here yet, and is where iced says.
    at: Option<mouse::Cursor>,
    /// The left button was pressed here, and not let go.
    held: bool,
}

pub struct InOrder<'a> {
    content: Element<'a, Message>,
}

impl<'a> InOrder<'a> {
    pub fn new(content: impl Into<Element<'a, Message>>) -> Self {
        Self { content: content.into() }
    }
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for InOrder<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Pointer>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Pointer::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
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
        let pointer = tree.state.downcast_mut::<Pointer>();
        let mut released = None;
        let cursor = if let Event::Mouse(event) = event {
            match event {
                mouse::Event::CursorMoved { position } => {
                    crate::came_under().get_or_insert(*position);
                    pointer.at = Some(mouse::Cursor::Available(*position));
                }
                mouse::Event::CursorLeft => pointer.at = Some(mouse::Cursor::Unavailable),
                _ => {}
            }
            let cursor = pointer.at.unwrap_or(cursor);
            if let Some(at) = cursor.position() {
                match event {
                    // Before what is under it says it was pressed.
                    mouse::Event::ButtonPressed(button) => {
                        pointer.held |= *button == mouse::Button::Left;
                        shell.publish(Message::PointerPressed(at));
                    }
                    mouse::Event::CursorMoved { .. } if pointer.held => shell.publish(Message::PointerMoved(at)),
                    _ => {}
                }
            }
            if matches!(event, mouse::Event::ButtonReleased(mouse::Button::Left)) && std::mem::take(&mut pointer.held) {
                released = Some(cursor.position());
            }
            cursor
        } else {
            cursor
        };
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
        if let Some(at) = released {
            shell.publish(Message::PointerReleased(at));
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

impl<'a> From<InOrder<'a>> for Element<'a, Message> {
    fn from(widget: InOrder<'a>) -> Self {
        Element::new(widget)
    }
}
