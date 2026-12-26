//! A row of cards as wide as each other and all as tall as the tallest. A row
//! of the toolkit's gives a card that fills it the height of the ones before
//! it only, so the order of the cards would show.

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout, Limits, Node};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, renderer};
use cosmic::iced::{Event, Length, Point, Rectangle, Size};

/// `cards` side by side, `gap` between them. For cards that take the least
/// height they are given; nothing in them may open over the page.
pub fn even_row<'a, M: 'a>(cards: Vec<Element<'a, M>>, gap: f32) -> Element<'a, M> {
    Element::new(EvenRow { cards, gap })
}

struct EvenRow<'a, M> {
    cards: Vec<Element<'a, M>>,
    gap: f32,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for EvenRow<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn children(&self) -> Vec<Tree> {
        self.cards.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.cards);
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &Limits) -> Node {
        let (room, n) = (limits.max(), self.cards.len().max(1) as f32);
        let wide = ((room.width - self.gap * (n - 1.0)) / n).max(0.0);
        let mut all = |least: f32, most: f32| -> Vec<Node> {
            let limits = Limits::new(Size::new(wide, least), Size::new(wide, most));
            let cards = self.cards.iter_mut().zip(&mut tree.children);
            cards.map(|(card, tree)| card.as_widget_mut().layout(tree, renderer, &limits)).collect()
        };
        let tall = all(0.0, room.height).iter().map(|card| card.size().height).fold(0.0, f32::max);
        let step = wide + self.gap;
        let cards = all(tall, tall).into_iter().enumerate().map(|(i, card)| card.move_to(Point::new(i as f32 * step, 0.0)));
        Node::with_children(Size::new(room.width, tall), cards.collect())
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        let offset = layout.virtual_offset();
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            for ((card, tree), layout) in self.cards.iter_mut().zip(&mut tree.children).zip(layout.children()) {
                card.as_widget_mut().operate(tree, layout.with_virtual_offset(offset), renderer, operation);
            }
        });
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
        let offset = layout.virtual_offset();
        for ((card, tree), layout) in self.cards.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            let layout = layout.with_virtual_offset(offset);
            card.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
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
        let offset = layout.virtual_offset();
        let cards = self.cards.iter().zip(&tree.children).zip(layout.children());
        let over = cards.map(|((card, tree), layout)| {
            card.as_widget().mouse_interaction(tree, layout.with_virtual_offset(offset), cursor, viewport, renderer)
        });
        over.max().unwrap_or_default()
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let offset = layout.virtual_offset();
        let cards = self.cards.iter().zip(&tree.children).zip(layout.children());
        cosmic::iced_accessibility::A11yTree::join(cards.map(|((card, tree), at)| card.as_widget().a11y_nodes(at.with_virtual_offset(offset), tree, cursor)))
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let offset = layout.virtual_offset();
        let cards = self.cards.iter().zip(&tree.children).zip(layout.children());
        cards.for_each(|((card, tree), at)| card.as_widget().a11y_covers(at.with_virtual_offset(offset), tree, out));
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
        let offset = layout.virtual_offset();
        for ((card, tree), layout) in self.cards.iter().zip(&tree.children).zip(layout.children()) {
            let layout = layout.with_virtual_offset(offset);
            card.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
        }
    }
}
