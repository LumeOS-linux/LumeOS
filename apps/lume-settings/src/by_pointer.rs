//! What Tab passes over: the places of the sidebar, which the search reaches
//! from the keyboard (its words and Enter). As stops of their own they would
//! put some thirty between the search and the page.

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, renderer};
use cosmic::iced::{Event, Length, Rectangle, Size};

/// `content` as it is, but for the operations over the window: the focus never
/// finds it. Of no use around what scrolls or is looked for by its id.
pub fn by_pointer<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(ByPointer { content: content.into() })
}

struct ByPointer<'a, M> {
    content: Element<'a, M>,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for ByPointer<'_, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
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

    fn operate(&mut self, _: &mut Tree, _: Layout<'_>, _: &cosmic::Renderer, _: &mut dyn Operation) {}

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
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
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
}
