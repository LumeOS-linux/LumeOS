//! What is scrolled goes into the page under a window's bar
//! ([`crate::shell::window::page`]), where there is no line: nothing over it at
//! its top, and more as it goes up, to the page's colour. In the set `nevoa`.

use std::f32::consts::PI;

use cosmic::Element;
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::operation::{Operation, Scrollable};
use cosmic::iced::advanced::widget::{Id, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Renderer as _, Shell, mouse, overlay, renderer};
use cosmic::iced::gradient::Linear;
use cosmic::iced::{Background, Color, Event, Gradient, Length, Radians, Rectangle, Size, Vector, window};

use crate::tokens;

/// How much of the veil is over what is `scrolled` this far.
fn strength(scrolled: f32, height: f32) -> f32 {
    if height > 0.0 { (scrolled / height).clamp(0.0, 1.0) } else { 0.0 }
}

/// Fills `shown` with `with`, from a px over its top, which is clipped: on a
/// scale where the edge is in a part of a px, all of that px is covered.
pub fn cover(renderer: &mut cosmic::Renderer, shown: Rectangle, height: f32, with: Background, viewport: &Rectangle) {
    let Some(clip) = shown.intersection(viewport) else { return };
    let bounds = Rectangle { y: shown.y - 1.0, height: height + 1.0, ..shown };
    renderer.with_layer(clip, |renderer| renderer.fill_quad(renderer::Quad { bounds, ..Default::default() }, with));
}

/// The veil at the top of `of`, over what is `scrolled` there on a page of
/// colour `ground`: for a list that scrolls by itself. See [`melting`].
pub fn draw(renderer: &mut cosmic::Renderer, of: Rectangle, scrolled: f32, ground: Color, viewport: &Rectangle) {
    let height = tokens::now().window.melt_h.min(of.height);
    let whole = strength(scrolled, height);
    if whole <= 0.0 {
        return;
    }
    let at = |a: f32| ground.scale_alpha(whole * a);
    // Whole for the px over it and its own first one, and then eased at both
    // ends: no edge of its own.
    let veil = [0.0_f32, 0.25, 0.5, 0.75, 1.0].into_iter().fold(Linear::new(Radians(PI)).add_stop(0.0, at(1.0)), |veil, t| {
        veil.add_stop((2.0 + (height - 1.0) * t) / (1.0 + height), at(1.0 - t * t * (3.0 - 2.0 * t)))
    });
    cover(renderer, Rectangle { height, ..of }, height, Background::Gradient(Gradient::Linear(veil)), viewport);
}

/// `content`, the first list in which goes into the `ground` it is on as it is
/// scrolled. It takes no press and no wheel from it.
pub fn melting<'a, M: 'a>(content: impl Into<Element<'a, M>>, ground: Color) -> Element<'a, M> {
    if !tokens::now().nevoa() {
        return content.into();
    }
    Element::new(Melting { content: content.into(), ground })
}

struct Melting<'a, M> {
    content: Element<'a, M>,
    ground: Color,
}

/// How far the list is scrolled, as of the last frame.
#[derive(Debug, Default)]
struct Scrolled(f32);

/// Asks the first list down there how far it is: not one that goes sideways,
/// as a strip over it may.
#[derive(Default)]
struct Ask(Option<f32>);

impl Operation for Ask {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        if self.0.is_none() {
            operate(self);
        }
    }

    fn scrollable(&mut self, _: Option<&Id>, bounds: Rectangle, content: Rectangle, translation: Vector, _: &mut dyn Scrollable) {
        if content.height > bounds.height {
            self.0.get_or_insert(translation.y);
        }
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Melting<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Scrolled>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Scrolled::default())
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

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let node = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(node.size(), vec![node])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        let Some(at) = layout.children().next() else { return };
        self.content.as_widget_mut().operate(&mut tree.children[0], at, renderer, operation);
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
        let Some(at) = layout.children().next() else { return };
        self.content.as_widget_mut().update(&mut tree.children[0], event, at, cursor, renderer, clipboard, shell, viewport);
        // With each frame, after the list moved for it.
        if let Event::Window(window::Event::RedrawRequested(_)) = event {
            let mut ask = Ask::default();
            self.content.as_widget_mut().operate(&mut tree.children[0], at, renderer, &mut ask);
            tree.state.downcast_mut::<Scrolled>().0 = ask.0.unwrap_or(0.0);
        }
    }

    fn mouse_interaction(&self, tree: &Tree, layout: Layout<'_>, cursor: mouse::Cursor, viewport: &Rectangle, renderer: &cosmic::Renderer) -> mouse::Interaction {
        let Some(at) = layout.children().next() else { return mouse::Interaction::default() };
        self.content.as_widget().mouse_interaction(&tree.children[0], at, cursor, viewport, renderer)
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
        let Some(at) = layout.children().next() else { return };
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, at, cursor, viewport);
        draw(renderer, layout.bounds(), tree.state.downcast_ref::<Scrolled>().0, self.ground, viewport);
    }

    fn drag_destinations(&self, tree: &Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, rectangles: &mut DndDestinationRectangles) {
        let Some(at) = layout.children().next() else { return };
        self.content.as_widget().drag_destinations(&tree.children[0], at, renderer, rectangles);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let at = layout.children().next()?;
        self.content.as_widget_mut().overlay(&mut tree.children[0], at, renderer, viewport, translation)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let parts = [&self.content];
        let of = parts.iter().zip(layout.children()).zip(&tree.children);
        cosmic::iced_accessibility::A11yTree::join(of.map(|((part, at), tree)| part.as_widget().a11y_nodes(at, tree, cursor)))
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let parts = [&self.content];
        let of = parts.iter().zip(layout.children()).zip(&tree.children);
        of.map(|((part, at), tree)| part.as_widget().a11y_covers(at, tree, out))
        .for_each(drop);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_over_what_is_at_its_top() {
        assert_eq!([0.0, 3.0, 12.0, 400.0].map(|y| strength(y, 12.0)), [0.0, 0.25, 1.0, 1.0]);
        // A list pulled past its top, and a veil of no height.
        assert_eq!((strength(-5.0, 12.0), strength(5.0, 0.0)), (0.0, 0.0));
    }

    #[test]
    fn the_first_list_down_there_is_the_one_asked() {
        struct Still;
        impl Scrollable for Still {
            fn snap_to(&mut self, _: cosmic::iced::widget::scrollable::RelativeOffset<Option<f32>>) {}
            fn scroll_to(&mut self, _: cosmic::iced::widget::scrollable::AbsoluteOffset<Option<f32>>) {}
            fn scroll_by(&mut self, _: cosmic::iced::widget::scrollable::AbsoluteOffset, _: Rectangle, _: Rectangle) {}
        }
        let of = |w: f32, h: f32| Rectangle::with_size(Size::new(w, h));
        let (mut ask, shown) = (Ask::default(), of(200.0, 100.0));
        // A strip of tabs, which goes sideways, is over them both.
        for (all, by) in [(of(900.0, 100.0), Vector::new(30.0, 0.0)), (of(200.0, 800.0), Vector::new(0.0, 40.0)), (of(200.0, 800.0), Vector::new(0.0, 7.0))] {
            ask.scrollable(None, shown, all, by, &mut Still);
        }
        assert_eq!(ask.0, Some(40.0));
    }

    /// On a page, what goes up to its top is the page's there, whole in the
    /// first px of the screen's, and itself again 12 px down; nothing over the
    /// top is touched. In every scale in use, and halfway through a px.
    #[test]
    fn it_ends_clean_where_it_begins() {
        use cosmic::iced::advanced::renderer::Headless;
        if !tokens::now().nevoa() {
            return;
        }
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let (ground, ink, all) = (Color::from_rgb8(0x1B, 0x1C, 0x20), Color::WHITE, Rectangle::with_size(Size::new(40.0, 120.0)));
        for scale in [1.0_f32, 4.0 / 3.0, 5.0 / 3.0] {
            for top in [40.0_f32, 64.0] {
                for scrolled in [0.0_f32, 0.5, 6.0, 11.5, 12.0, 200.5] {
                    let what = format!("at {scale}, from {top}, scrolled {scrolled}");
                    let of = Rectangle { y: top, height: all.height - top, ..all };
                    renderer.reset(all);
                    renderer.fill_quad(renderer::Quad { bounds: all, ..Default::default() }, Background::Color(ink));
                    draw(&mut renderer, of, scrolled, ground, &all);
                    let (w, h) = ((all.width * scale).round() as u32, (all.height * scale).round() as u32);
                    let shot = renderer.screenshot(Size::new(w, h), scale, ink);
                    let column: Vec<u8> = (0..h as usize).map(|y| shot[4 * (y * w as usize + w as usize / 2)]).collect();
                    // It begins on a whole px, as the page does.
                    let (first, last) = ((top * scale).round() as usize, ((top + 12.0) * scale).ceil() as usize);
                    assert!(column[..first].iter().all(|&c| c == 255), "{what}: over its top: {column:?}");
                    assert!(column[last..].iter().all(|&c| c == 255), "{what}: past its foot: {column:?}");
                    let veil = &column[first..last];
                    assert!(veil.windows(2).all(|c| c[0] <= c[1]), "{what}: it comes back little by little: {veil:?}");
                    if scrolled == 0.0 {
                        assert!(veil.iter().all(|&c| c == 255), "{what}: {veil:?}");
                    } else if scrolled >= 12.0 {
                        assert!(veil[0].abs_diff(0x1B) <= 3, "{what}: a line is left at its top: {veil:?}");
                    }
                }
            }
        }
    }
}
