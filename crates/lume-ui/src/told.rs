//! What a control is called, for who reads the window and not its pixels
//! (`TELLS_ITS_WINDOWS`): one that is only a drawing has no words of its own.

use std::borrow::Cow;

use cosmic::Element;

/// `content`, a control, is called `name`: what it does, as the tip by it
/// would say. Nothing of it changes on the screen.
#[cfg(not(feature = "a11y"))]
pub fn called<'a, M: 'a>(_name: impl Into<Cow<'a, str>>, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    content.into()
}

/// `content`, a control, is called `name`: what it does, as the tip by it
/// would say. Nothing of it changes on the screen.
#[cfg(feature = "a11y")]
pub fn called<'a, M: 'a>(name: impl Into<Cow<'a, str>>, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(called::Called { content: content.into(), name: name.into(), key: None })
}

/// The same, where the name has to be put together: only when it is of use.
pub fn called_by<'a, M: 'a>(_name: impl FnOnce() -> String, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    #[cfg(feature = "a11y")]
    return called(_name(), content);
    #[cfg(not(feature = "a11y"))]
    content.into()
}

/// One of many, as a file in a list: called what `name` says, and the same
/// one, wherever it goes, as long as `key` is the same.
pub fn one_of<'a, M: 'a>(
    _key: impl FnOnce() -> String,
    _name: impl FnOnce() -> String,
    content: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    #[cfg(feature = "a11y")]
    return Element::new(called::Called { content: content.into(), name: _name().into(), key: Some(_key()) });
    #[cfg(not(feature = "a11y"))]
    content.into()
}

#[cfg(feature = "a11y")]
mod called {
    use std::borrow::Cow;

    use cosmic::Element;
    use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
    use cosmic::iced::advanced::layout::{self, Layout};
    use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
    use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
    use cosmic::iced::{Event, Length, Rectangle, Size, Vector};
    use cosmic::iced_accessibility::accesskit::Action;
    use cosmic::iced_accessibility::{A11yTree, Over};

    pub struct Called<'a, M> {
        pub content: Element<'a, M>,
        pub name: Cow<'a, str>,
        pub key: Option<String>,
    }

    /// Its state is its content's: it is there or not without a difference.
    impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Called<'_, M> {
        fn tag(&self) -> tree::Tag {
            self.content.as_widget().tag()
        }

        fn state(&self) -> tree::State {
            self.content.as_widget().state()
        }

        fn children(&self) -> Vec<Tree> {
            self.content.as_widget().children()
        }

        fn diff(&mut self, tree: &mut Tree) {
            self.content.as_widget_mut().diff(tree);
        }

        fn id(&self) -> Option<cosmic::iced::advanced::widget::Id> {
            self.content.as_widget().id()
        }

        fn set_id(&mut self, id: cosmic::iced::advanced::widget::Id) {
            self.content.as_widget_mut().set_id(id);
        }

        fn size(&self) -> Size<Length> {
            self.content.as_widget().size()
        }

        fn size_hint(&self) -> Size<Length> {
            self.content.as_widget().size_hint()
        }

        fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
            self.content.as_widget_mut().layout(tree, renderer, limits)
        }

        fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
            self.content.as_widget_mut().operate(tree, layout, renderer, operation);
        }

        fn update(
            &mut self,
            tree: &mut Tree,
            event: &Event,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            renderer: &cosmic::Renderer,
            clipboard: &mut dyn Clipboard,
            shell: &mut Shell<'_, M>,
            viewport: &Rectangle,
        ) {
            self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        }

        fn mouse_interaction(
            &self,
            tree: &Tree,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &Rectangle,
            renderer: &cosmic::Renderer,
        ) -> mouse::Interaction {
            self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
        }

        fn drag_destinations(&self, tree: &Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, rectangles: &mut DndDestinationRectangles) {
            self.content.as_widget().drag_destinations(tree, layout, renderer, rectangles);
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
            self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
        }

        fn overlay<'b>(
            &'b mut self,
            tree: &'b mut Tree,
            layout: Layout<'b>,
            renderer: &cosmic::Renderer,
            viewport: &Rectangle,
            translation: Vector,
        ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
            self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
        }

        fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> A11yTree {
            let mut inside = self.content.as_widget().a11y_nodes(layout, tree, cursor);
            for n in inside.root_mut().iter_mut().filter(|n| n.node().supports_action(Action::Click)) {
                n.node_mut().set_label(self.name.as_ref());
                if let Some(key) = &self.key {
                    n.node_mut().set_author_id(key.as_str());
                }
            }
            inside
        }

        fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<Over>) {
            self.content.as_widget().a11y_covers(layout, tree, out);
        }
    }
}
