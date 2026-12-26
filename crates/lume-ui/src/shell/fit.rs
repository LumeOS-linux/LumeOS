//! What a layout of iced's has no word for: a width to have at least, and a
//! row whose words give way to what is around them.

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, renderer};
use cosmic::iced::{Alignment, Event, Length, Point, Rectangle, Size};
use cosmic::widget;

/// `content` in the middle of `width` at least, as tall as it is but for an
/// unseen pixel above and one below: a row or a column leaves out what has a
/// side of 0.
pub(crate) fn at_least<'a, M: 'a>(width: f32, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    if width <= 0.0 {
        return content.into();
    }
    let strut = || widget::Space::new().width(width).height(1);
    widget::column::with_capacity(3).align_x(Alignment::Center).push(strut()).push(content).push(strut()).into()
}

/// `content` in the middle of `height` at least, in `nevoa`: `hoje`'s was
/// meant to be, but its strut had a side of 0, and it stays as it is seen.
pub(crate) fn tall<'a, M: 'a>(nevoa: bool, height: f32, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    if !nevoa || height <= 0.0 {
        return content.into();
    }
    // It shrinks to 0: only a side that is asked to be 0 leaves it out.
    let strut = widget::Space::new().height(height);
    widget::row::with_capacity(2).align_y(Alignment::Center).push(strut).push(content).into()
}

/// A row. Where it does not fit, `word` is what gets narrower: it is measured
/// last, in what the others leave.
#[allow(missing_debug_implementations)]
pub struct Line<'a, M> {
    parts: Vec<Element<'a, M>>,
    word: Option<usize>,
    gap: f32,
}

impl<'a, M: 'a> Line<'a, M> {
    pub fn new(gap: f32) -> Self {
        Line { parts: Vec::with_capacity(4), word: None, gap }
    }

    #[must_use]
    pub fn push(mut self, part: impl Into<Element<'a, M>>) -> Self {
        self.parts.push(part.into());
        self
    }

    /// Its words.
    #[must_use]
    pub fn word(mut self, word: impl Into<Element<'a, M>>) -> Self {
        self.word = Some(self.parts.len());
        self.push(word)
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Line<'_, M> {
    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.parts);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let most = limits.max();
        let mut left = most.width - self.gap * self.parts.len().saturating_sub(1) as f32;
        let mut nodes = vec![layout::Node::default(); self.parts.len()];
        let others = (0..self.parts.len()).filter(|i| Some(*i) != self.word);
        for i in others.chain(self.word) {
            let within = layout::Limits::new(Size::ZERO, Size::new(left.max(0.0), most.height));
            nodes[i] = self.parts[i].as_widget_mut().layout(&mut tree.children[i], renderer, &within);
            left -= nodes[i].size().width;
        }
        let tall = nodes.iter().map(|n| n.size().height).fold(0.0, f32::max);
        let mut x = 0.0;
        for node in &mut nodes {
            let size = node.size();
            node.move_to_mut(Point::new(x, (tall - size.height) / 2.0));
            x += size.width + self.gap;
        }
        let wide = if nodes.is_empty() { 0.0 } else { x - self.gap };
        layout::Node::with_children(limits.resolve(Length::Shrink, Length::Shrink, Size::new(wide, tall)), nodes)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        for ((part, tree), layout) in self.parts.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            part.as_widget_mut().operate(tree, layout, renderer, operation);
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
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        for ((part, tree), layout) in self.parts.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            part.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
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
        let parts = self.parts.iter().zip(&tree.children).zip(layout.children());
        parts.map(|((part, tree), layout)| part.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)).max().unwrap_or_default()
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
        for ((part, tree), layout) in self.parts.iter().zip(&tree.children).zip(layout.children()) {
            part.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
        }
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let parts = self.parts.iter().zip(&tree.children).zip(layout.children());
        cosmic::iced_accessibility::A11yTree::join(parts.map(|((part, tree), layout)| part.as_widget().a11y_nodes(layout, tree, cursor)))
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let parts = self.parts.iter().zip(&tree.children).zip(layout.children());
        parts.map(|((part, tree), layout)| part.as_widget().a11y_covers(layout, tree, out))
        .for_each(drop);
    }
}

impl<'a, M: 'a> From<Line<'a, M>> for Element<'a, M> {
    fn from(line: Line<'a, M>) -> Self {
        Element::new(line)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use cosmic::iced::advanced::renderer::Headless;
    use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
    use cosmic::iced::widget::text::Wrapping;

    pub(crate) fn laid(mut e: Element<'_, ()>, room: f32) -> layout::Node {
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let mut tree = Tree::new(&e);
        e.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(room, 100.0)))
    }

    fn block<'a>(w: f32) -> Element<'a, ()> {
        widget::Space::new().width(w).height(10).into()
    }

    fn words<'a>(what: &'a str) -> Element<'a, ()> {
        widget::text(what).size(12).wrapping(Wrapping::None).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1))).into()
    }

    #[test]
    fn what_is_narrow_gets_the_width_and_what_is_wide_keeps_its_own() {
        let narrow = laid(at_least(24.0, block(5.0)), 200.0);
        assert_eq!(narrow.size(), Size::new(24.0, 12.0));
        assert_eq!(narrow.children()[1].bounds().x, 9.5);
        assert_eq!(laid(at_least(24.0, block(60.0)), 200.0).size().width, 60.0);
        assert_eq!(laid(at_least(0.0, block(5.0)), 200.0).size(), Size::new(5.0, 10.0));
    }

    #[test]
    fn what_is_low_gets_the_height_and_takes_no_width_for_it() {
        let low = laid(tall(true, 32.0, block(5.0)), 200.0);
        assert_eq!(low.size(), Size::new(5.0, 32.0));
        assert_eq!(low.children()[1].bounds().y, 11.0);
        assert_eq!(laid(tall(true, 4.0, block(5.0)), 200.0).size(), Size::new(5.0, 10.0));
        assert_eq!(laid(tall(false, 32.0, block(5.0)), 200.0).size(), Size::new(5.0, 10.0));
    }

    #[test]
    fn only_the_words_give_way_and_what_is_after_them_stays_inside() {
        let line = || Line::new(6.0).push(block(16.0)).word(words("Uninstall the selected application")).push(block(30.0));
        let whole = laid(line().into(), 1000.0);
        let word = whole.children()[1].size();
        assert_eq!(whole.size().width, 16.0 + 6.0 + word.width + 6.0 + 30.0);
        let short = laid(line().into(), 120.0);
        let parts = short.children();
        assert!(short.size().width <= 120.0, "{:?}", short.size());
        assert_eq!((parts[0].size().width, parts[2].size().width), (16.0, 30.0));
        assert!(parts[1].size().width <= 62.0 && parts[1].size().width > 0.0);
        assert_eq!(parts[1].size().height, word.height, "one line");
        assert!(parts[2].bounds().x + 30.0 <= 120.0);
    }

    #[test]
    fn what_is_pressed_in_a_row_answers() {
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let mut line: Element<'_, ()> = Line::new(6.0).word(block(20.0)).push(widget::mouse_area(block(30.0)).on_press(())).into();
        let mut tree = Tree::new(&line);
        let node = line.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(100.0, 100.0)));
        let (all, mut said) = (Rectangle::with_size(Size::new(100.0, 100.0)), Vec::new());
        for x in [10.0, 40.0] {
            let press = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
            let cursor = mouse::Cursor::Available(Point::new(x, 5.0));
            let mut shell = Shell::new(&mut said);
            line.as_widget_mut().update(&mut tree, &press, Layout::new(&node), cursor, &renderer, &mut cosmic::iced::advanced::clipboard::Null, &mut shell, &all);
        }
        assert_eq!(said.len(), 1, "only what is under the pointer");
    }
}
