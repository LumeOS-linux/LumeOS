//! A name that may not fit where it is written: it ends in `…` there, and is
//! whole in a tip once the pointer rests on it.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, overlay, renderer};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Event, Length, Rectangle, Size, Vector, mouse};
use cosmic::widget;
use lume_ui::shell::focus;

use crate::look::Look;
use crate::widgets::{nevoa, on_a_line};

/// `name` on one line, as `write` writes it, and whole in a tip where it is
/// cut. Today it is only [`on_a_line`].
pub fn name<'a, M: Clone + 'static>(
    name: impl Into<Cow<'a, str>>,
    write: impl Fn(Cow<'a, str>) -> widget::Text<'a, cosmic::Theme>,
    look: &Look,
) -> Element<'a, M> {
    let name = name.into();
    let line = on_a_line(write(name.clone()));
    let whole = write(name.clone());
    in_lines(line, vec![(name, whole)], look)
}

/// `lines`, the words of a row, with a tip under all of them: the first of
/// `names` that is cut there, whole. Each comes with itself as it is written.
pub fn in_lines<'a, M: Clone + 'static>(
    lines: impl Into<Element<'a, M>>,
    names: Vec<(Cow<'a, str>, widget::Text<'a, cosmic::Theme>)>,
    look: &Look,
) -> Element<'a, M> {
    let lines = lines.into();
    if !nevoa() {
        return lines;
    }
    let mut parts = vec![lines];
    for (name, written) in names {
        let over = widget::Space::new().width(Length::Fill).height(Length::Fill);
        parts.extend([written.wrapping(Wrapping::None).into(), focus::tip(over, name, look.palette)]);
    }
    Element::new(Names { parts })
}

struct Names<'a, M> {
    /// The lines; then, of each name, itself with all the room it wants, which
    /// is measured and never drawn, and its tip, which is over the lines.
    parts: Vec<Element<'a, M>>,
}

/// Which of the parts is the tip to show.
#[derive(Clone, Copy, Default)]
struct Cut(Option<usize>);

/// Whether a line this wide is not all of one that wants `whole`.
fn cut(line: f32, whole: f32) -> bool {
    whole > line + 0.5
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Names<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Cut>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Cut::default())
    }

    fn size(&self) -> Size<Length> {
        self.parts[0].as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.parts[0].as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.parts);
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let mut nodes = vec![self.parts[0].as_widget_mut().layout(&mut tree.children[0], renderer, limits)];
        let size = nodes[0].size();
        let mut first = None;
        for i in 1..self.parts.len() {
            let written = i % 2 == 1;
            let room = if written { Size::INFINITE } else { size };
            let node = self.parts[i].as_widget_mut().layout(&mut tree.children[i], renderer, &layout::Limits::new(Size::ZERO, room));
            if written && first.is_none() && cut(size.width, node.size().width) {
                first = Some(i + 1);
            }
            nodes.push(node);
        }
        tree.state.downcast_mut::<Cut>().0 = first;
        layout::Node::with_children(size, nodes)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let Some(lines) = layout.children().next() else { return cosmic::iced_accessibility::A11yTree::default() };
        self.parts[0].as_widget().a11y_nodes(lines, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        if let Some(lines) = layout.children().next() {
            self.parts[0].as_widget().a11y_covers(lines, &tree.children[0], out);
        }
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
        if let Some(lines) = layout.children().next() {
            self.parts[0].as_widget().draw(&tree.children[0], renderer, theme, style, lines, cursor, viewport);
        }
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        if let Some(lines) = layout.children().next() {
            self.parts[0].as_widget_mut().operate(&mut tree.children[0], lines, renderer, operation);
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
        let shown = tree.state.downcast_ref::<Cut>().0;
        for (i, ((part, tree), layout)) in self.parts.iter_mut().zip(&mut tree.children).zip(layout.children()).enumerate() {
            // A name that is all there has nothing to say: its tip never
            // hears of the pointer.
            let cursor = if i == 0 || shown == Some(i) { cursor } else { mouse::Cursor::Unavailable };
            if i % 2 == 0 {
                part.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
            }
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let i = tree.state.downcast_ref::<Cut>().0?;
        self.parts[i].as_widget_mut().overlay(&mut tree.children[i], layout.children().nth(i)?, renderer, viewport, translation)
    }
}

/// `line` where all of it fits, else `many`. For what is only seen.
pub fn line_or_many<'a, M: 'a>(line: impl Into<Element<'a, M>>, many: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(LineOrMany([line.into(), many.into()]))
}

struct LineOrMany<'a, M>([Element<'a, M>; 2]);

#[derive(Clone, Copy, Default)]
struct Many(usize);

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for LineOrMany<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Many>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Many::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn children(&self) -> Vec<Tree> {
        self.0.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.0);
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let line = self.0[0].as_widget_mut().layout(&mut tree.children[0], renderer, &layout::Limits::new(Size::ZERO, Size::INFINITE));
        let many = cut(limits.max().width, line.size().width);
        tree.state.downcast_mut::<Many>().0 = usize::from(many);
        if many { self.0[1].as_widget_mut().layout(&mut tree.children[1], renderer, limits) } else { line }
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let i = tree.state.downcast_ref::<Many>().0;
        self.0[i].as_widget().a11y_nodes(layout, &tree.children[i], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let i = tree.state.downcast_ref::<Many>().0;
        self.0[i].as_widget().a11y_covers(layout, &tree.children[i], out);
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
        let i = tree.state.downcast_ref::<Many>().0;
        self.0[i].as_widget().draw(&tree.children[i], renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        let i = tree.state.downcast_ref::<Many>().0;
        self.0[i].as_widget_mut().operate(&mut tree.children[i], layout, renderer, operation);
    }
}

/// What is in a libcosmic button of no padding, for a tip in it to be by its
/// words: the button counts its own place twice in what it says to an overlay.
pub fn in_a_button<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    Element::new(InAButton(content.into()))
}

struct InAButton<'a, M>(Element<'a, M>);

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for InAButton<'_, M> {
    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.0.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.0)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.0));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.0.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.0.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.0.as_widget().a11y_covers(layout, &tree.children[0], out);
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
        self.0.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.0.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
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
        self.0.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.0.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let at = layout.bounds().position();
        self.0.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation - Vector::new(at.x, at.y))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::core::renderer::Headless;

    /// The state and the height of `of` where there are `room` pixels.
    fn laid<S: Copy + 'static>(mut of: impl Widget<(), cosmic::Theme, cosmic::Renderer>, room: f32, read: fn(&S) -> usize) -> (usize, f32) {
        let _letters = crate::harness::letters();
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("a software renderer");
        let mut tree = Tree::empty();
        (tree.tag, tree.state, tree.children) = (of.tag(), of.state(), of.children());
        let node = of.layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(room, 200.0)));
        (read(tree.state.downcast_ref::<S>()), node.size().height)
    }

    /// Which tip there is of a row of these two lines, 0 being none.
    fn shown(lines: [&'static str; 2], room: f32) -> usize {
        let write = |s: &'static str| widget::text(s).size(14.0).wrapping(Wrapping::None);
        let mut parts: Vec<Element<'_, ()>> =
            vec![widget::column::with_children(lines.map(|s| crate::widgets::one_line(write(s)).into())).width(Length::Fill).into()];
        for s in lines {
            parts.extend([write(s).into(), widget::Space::new().into()]);
        }
        laid::<Cut>(Names { parts }, room, |c| c.0.unwrap_or(0)).0
    }

    const LONG: &str = "Built-in Audio Analog Stereo Speakers of the Living Room";

    #[test]
    fn only_a_name_with_no_room_has_a_tip() {
        assert_eq!(shown(["Speakers", "Connected"], 400.0), 0);
        assert_eq!(shown([LONG, "Connected"], 120.0), 2);
        assert_eq!(shown(["Speakers", LONG], 120.0), 4, "of the second line, where that is the one cut");
        assert!(!cut(80.0, 80.4), "less than half a pixel is of the shaping");
    }

    #[test]
    fn addresses_are_on_one_line_or_each_on_its_own() {
        let all = ["198.51.100.153", "203.0.113.153", "192.0.2.1"];
        let of = || {
            let write = |s: String| widget::text(s).size(14.0);
            let many = widget::column::with_children(all.map(|s| write(s.into()).into()));
            LineOrMany::<()>([write(all.join(" | ")).wrapping(Wrapping::None).into(), many.into()])
        };
        let (one, line) = laid::<Many>(of(), 600.0, |m| m.0);
        let (many, tall) = laid::<Many>(of(), 200.0, |m| m.0);
        assert_eq!((one, many), (0, 1));
        assert!((tall - 3.0 * line).abs() < 1.0, "{tall} of {line}");
    }
}
