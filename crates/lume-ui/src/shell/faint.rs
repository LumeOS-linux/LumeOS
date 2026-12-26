//! The words of a row that are fainter than its name. They are written in what
//! the button they are in gives its icons, which changes under the pointer; a
//! text with a colour of its own would keep it.

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{mouse, renderer};
use cosmic::iced::{Length, Rectangle, Size};

struct Faint<'a, M>(Element<'a, M>);

/// `words`, with no colour of their own, in the icons' of what they are in.
pub(crate) fn faint<'a, M: 'a>(words: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(Faint(words.into()))
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Faint<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.0)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.0));
    }

    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.0.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.0.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.0.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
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
        let style = renderer::Style { text_color: style.icon_color, ..*style };
        self.0.as_widget().draw(&tree.children[0], renderer, theme, &style, layout, cursor, viewport);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.0.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.0.as_widget().a11y_covers(layout, &tree.children[0], out)
    }
}
