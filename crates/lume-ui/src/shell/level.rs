//! How far along something is: a copy, a disc, a battery. Only shown; what is
//! moved is a [`crate::shell::slider`].

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::advanced::{Renderer as _, mouse, renderer};
use cosmic::iced::{Border, Color, Length, Rectangle, Size};

use crate::palette::Palette;
use crate::tokens;

/// What it says of what it measures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Kind {
    #[default]
    Neutral,
    Accent,
    Good,
    Warn,
    Stop,
}

/// `value`, 0 to 1, as wide as there is room.
pub fn level<'a, M: 'a>(value: f32, kind: Kind, p: Palette) -> Element<'a, M> {
    let height = tokens::now().level.height;
    let ink = match kind {
        Kind::Neutral => p.fg,
        Kind::Accent => p.accent,
        Kind::Good => p.success,
        Kind::Warn => p.warn,
        Kind::Stop => p.danger,
    };
    Element::new(Level { value: value.clamp(0.0, 1.0), height, ink, track: p.control.fill_2, whole: p.nevoa, #[cfg(feature = "a11y")] id: cosmic::widget::Id::unique() })
}

/// How wide what is done is, of `width`. `whole`: from the first of it, a
/// round end as tall as it is wide; less would be a sliver.
fn done(value: f32, width: f32, height: f32, whole: bool) -> f32 {
    let done = width * value;
    if whole && value > 0.0 { done.max(height).min(width) } else { done }
}

struct Level {
    value: f32,
    height: f32,
    ink: Color,
    track: Color,
    whole: bool,
    /// what whoever reads the window knows it by.
    #[cfg(feature = "a11y")]
    id: cosmic::widget::Id,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Level {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(self.height))
    }

    fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::atomic(limits, Length::Fill, self.height)
    }

    #[cfg(feature = "a11y")]
    fn id(&self) -> Option<cosmic::widget::Id> {
        Some(self.id.clone())
    }

    #[cfg(feature = "a11y")]
    fn set_id(&mut self, id: cosmic::widget::Id) {
        self.id = id;
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, _: &Tree, _: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        use cosmic::iced_accessibility::accesskit::{Node, Rect, Role};
        let b = layout.bounds();
        let mut node = Node::new(Role::ProgressIndicator);
        node.set_bounds(Rect::new(f64::from(b.x), f64::from(b.y), f64::from(b.x + b.width), f64::from(b.y + b.height)));
        node.set_min_numeric_value(0.0);
        node.set_max_numeric_value(1.0);
        node.set_numeric_value(f64::from(self.value));
        cosmic::iced_accessibility::A11yTree::leaf(node, self.id.clone())
    }

    fn draw(
        &self,
        _: &Tree,
        renderer: &mut cosmic::Renderer,
        _: &cosmic::Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let mut bar = |width: f32, color: Color| {
            if width > 0.0 {
                let border = Border { radius: (self.height / 2.0).into(), ..Default::default() };
                renderer.fill_quad(renderer::Quad { bounds: Rectangle { width, ..bounds }, border, ..Default::default() }, color);
            }
        };
        bar(bounds.width, self.track);
        bar(done(self.value, bounds.width, self.height, self.whole), self.ink);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_of_it_is_a_whole_round_end() {
        assert_eq!([0.0, 0.01, 1.0].map(|v| done(v, 200.0, 5.0, true)), [0.0, 5.0, 200.0]);
        assert_eq!(done(0.5, 200.0, 5.0, true), 100.0);
        assert_eq!(done(0.01, 3.0, 5.0, true), 3.0, "never out of its track");
        assert_eq!(done(0.01, 200.0, 5.0, false), 2.0, "today's, as it was");
    }
}
