//! The tabs of a window, in its bar or in a strip of their own: the one in
//! use on a raised plate, its × beside its name. The values are `[tab]`; in
//! the set `hoje` they are drawn as [`crate::header_tabs`] always were.

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Event, Length, Pixels, Point, Rectangle, Size, Vector};
use cosmic::widget::{self, svg};
use lume_tokens::Set;

use crate::HeaderTab;
use crate::palette::Palette;
use crate::relief::relief;
use crate::shell::{button, window};
use crate::text::{self, Style};
use crate::tokens;

type Wrap<'a, M> = Box<dyn Fn(usize, Element<'a, M>) -> Element<'a, M> + 'a>;

/// The tabs `items`. `edges` is where the active plate is, in tab units
/// ([`crate::TabMotion::edges`]), for the set whose plate travels.
pub fn tabs<'a, M: Clone + 'static>(items: Vec<HeaderTab<'a, M>>, edges: (f32, f32), palette: Palette) -> Tabs<'a, M> {
    Tabs { items, edges, palette, max_width: None, shared: false, focused: true, over_glass: false, wrap: None }
}

/// See [`tabs`].
#[allow(missing_debug_implementations)]
pub struct Tabs<'a, M> {
    items: Vec<HeaderTab<'a, M>>,
    edges: (f32, f32),
    palette: Palette,
    max_width: Option<f32>,
    shared: bool,
    focused: bool,
    over_glass: bool,
    wrap: Option<Wrap<'a, M>>,
}

/// What a tab is drawn with.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Look {
    /// The plate, top and bottom, and whether it casts its shadows.
    plate: [Color; 2],
    raised: bool,
    ink: Color,
    /// Under the pointer, when it is not the one in use.
    veil: Color,
}

impl Look {
    /// `glow`: how much of the one in use it is, 0 to 1.
    fn new(p: &Palette, glow: f32, focused: bool) -> Look {
        let c = &p.control;
        let glow = glow.clamp(0.0, 1.0);
        Look {
            plate: [c.top, c.base].map(|c| Color { a: c.a * glow, ..c }),
            raised: focused && glow > 0.99,
            ink: crate::palette::mix(p.fg_subtle, p.fg, if focused { glow } else { 0.0 }),
            veil: c.fill,
        }
    }
}

impl<'a, M: Clone + 'static> Tabs<'a, M> {
    /// No tab wider than this.
    #[must_use]
    pub fn max_width(mut self, width: f32) -> Self {
        self.max_width = Some(width);
        self
    }

    /// In a strip of their own, which they share equally.
    #[must_use]
    pub fn shared(mut self) -> Self {
        self.shared = true;
        self
    }

    /// Whether their window has the focus.
    #[must_use]
    pub fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    /// On a bar that shows what is behind the window.
    #[must_use]
    pub fn over_glass(mut self) -> Self {
        self.over_glass = true;
        self
    }

    /// Each tab goes through `wrap`, with its place: to take what is dropped
    /// on it, or be dragged.
    #[must_use]
    pub fn wrap(mut self, wrap: impl Fn(usize, Element<'a, M>) -> Element<'a, M> + 'a) -> Self {
        self.wrap = Some(Box::new(wrap));
        self
    }

    pub fn view(self) -> Element<'a, M> {
        let set = tokens::now();
        let p = self.palette;
        if !set.nevoa() {
            return crate::header_tabs_inner(self.items, self.edges, self.max_width, self.over_glass.then_some(p.dark), self.wrap);
        }
        let closable = self.items.len() > 1;
        let items = self.items.into_iter().enumerate().map(|(i, item)| {
            let tab = one(set, &p, item, closable, self.shared, self.focused);
            match &self.wrap {
                Some(wrap) => wrap(i, tab),
                None => tab,
            }
        });
        Element::new(Line {
            children: items.collect(),
            gap: set.tab.gap,
            height: set.tab.height,
            max: self.max_width.unwrap_or(f32::INFINITY),
            shared: self.shared,
        })
    }
}

impl<'a, M: Clone + 'static> From<Tabs<'a, M>> for Element<'a, M> {
    fn from(t: Tabs<'a, M>) -> Self {
        t.view()
    }
}

fn one<'a, M: Clone + 'static>(set: &'static Set, p: &Palette, item: HeaderTab<'a, M>, closable: bool, shared: bool, focused: bool) -> Element<'a, M> {
    let t = &set.tab;
    let look = Look::new(p, item.glow, focused);
    let (active, accent) = (item.active, p.accent);
    let name = text::styled(item.label, Style::Control, active)
        .size(Pixels(text::px(t.text)))
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(look.ink));
    // The ×'s room is there with it or without, so that no tab moves under
    // the pointer; on both sides where the name is in the middle.
    let room = if closable { t.close_gap + t.close } else { 0.0 };
    let name = widget::container(name).center_y(t.height).padding(cosmic::iced::Padding {
        left: t.pad_x + if shared { room } else { 0.0 },
        right: t.pad_x + room,
        ..Default::default()
    });
    let name = if shared { name.center_x(Length::Fill) } else { name };
    let style = move |veil: Option<Color>, focused: bool| {
        let mut s = widget::button::Style::new();
        s.background = Some(match veil {
            Some(veil) if !active => Background::Color(veil),
            _ => button::plate(look.plate),
        });
        s.border_radius = t.radius.into();
        s.text_color = Some(look.ink);
        s.icon_color = Some(look.ink);
        if focused {
            s.outline_width = set.control.focus_w;
            s.outline_color = accent;
        }
        s
    };
    let pill = widget::button::custom(name)
        .padding(0)
        .width(if shared { Length::Fill } else { Length::Shrink })
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |focused, _| style(None, focused)),
            disabled: Box::new(move |_| style(None, false)),
            hovered: Box::new(move |focused, _| style(Some(look.veil), focused)),
            pressed: Box::new(move |focused, _| style(Some(look.veil), focused)),
        })
        .on_press(item.on_select);
    let mut lift = button::lifted(set, p);
    if !look.raised {
        lift.shadows = Default::default();
    }
    let pill: Element<'a, M> = relief(pill, lift, t.radius).into();
    if !closable {
        return pill;
    }
    let close = close(set, p, look.ink, item.on_close);
    let close = widget::container(close)
        .align_right(Length::Fill)
        .center_y(t.height)
        .padding(cosmic::iced::Padding { right: t.pad_x - (t.close_button - t.close) / 2.0, ..Default::default() });
    if active {
        cosmic::iced::widget::Stack::with_children(vec![pill, close.into()]).into()
    } else {
        cosmic::iced::widget::hover(pill, close)
    }
}

fn close<'a, M: Clone + 'static>(set: &'static Set, p: &Palette, ink: Color, on_press: M) -> Element<'a, M> {
    let t = &set.tab;
    let (hover, pressed) = (p.control.fill, p.control.fill_2);
    let style = move |veil: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = veil.map(Background::Color);
        s.border_radius = (t.close_button / 2.0).into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        s
    };
    let glyph = svg(svg::Handle::from_memory(window::CLOSE))
        .width(t.close)
        .height(t.close)
        .class(cosmic::style::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(ink) })));
    widget::button::custom(widget::container(glyph).center(t.close_button))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(None)),
            disabled: Box::new(move |_| style(None)),
            hovered: Box::new(move |_, _| style(Some(hover))),
            pressed: Box::new(move |_, _| style(Some(pressed))),
        })
        .on_press(on_press)
        .into()
}

/// How wide each tab is: all the same where they share `room`; else as wide
/// as it asks to be, and where they do not fit the widest ones give way.
fn widths(asked: &[f32], room: f32, max: f32, shared: bool) -> Vec<f32> {
    let n = asked.len().max(1) as f32;
    let room = room.max(0.0);
    if shared {
        return vec![(room / n).min(max); asked.len()];
    }
    let mut sorted: Vec<f32> = asked.iter().map(|w| w.min(max)).collect();
    if sorted.iter().sum::<f32>() <= room {
        return sorted;
    }
    let wide = sorted.clone();
    sorted.sort_by(f32::total_cmp);
    let mut left = room;
    let mut cap = 0.0;
    for (i, w) in sorted.iter().enumerate() {
        cap = left / (sorted.len() - i) as f32;
        if *w > cap {
            break;
        }
        left -= w;
    }
    wide.into_iter().map(|w| w.min(cap)).collect()
}

/// The tabs side by side, as wide as [`widths`] says.
struct Line<'a, M> {
    children: Vec<Element<'a, M>>,
    gap: f32,
    height: f32,
    max: f32,
    shared: bool,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Line<'_, M> {
    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(if self.shared { Length::Fill } else { Length::Shrink }, Length::Fixed(self.height))
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let gaps = self.gap * self.children.len().saturating_sub(1) as f32;
        let room = limits.max().width - gaps;
        let height = self.height;
        let mut lay = |i: usize, child: &mut Element<'_, M>, min: f32, max: f32| {
            let limits = layout::Limits::new(Size::new(min, 0.0), Size::new(max, height));
            child.as_widget_mut().layout(&mut tree.children[i], renderer, &limits)
        };
        // Their own width is asked for only where it counts.
        let asked: Vec<f32> = if self.shared {
            vec![0.0; self.children.len()]
        } else {
            let max = self.max.min(limits.max().width);
            self.children.iter_mut().enumerate().map(|(i, c)| lay(i, c, 0.0, max).size().width).collect()
        };
        let widths = widths(&asked, room, self.max, self.shared);
        let mut x = 0.0;
        let nodes = self.children.iter_mut().enumerate().map(|(i, c)| {
            let node = lay(i, c, if self.shared { widths[i] } else { 0.0 }, widths[i]).move_to(Point::new(x, 0.0));
            x += widths[i] + self.gap;
            node
        });
        let nodes: Vec<_> = nodes.collect();
        let width = if self.shared { limits.max().width } else { (x - self.gap).max(0.0) };
        layout::Node::with_children(Size::new(width, height), nodes)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            for ((child, tree), at) in self.children.iter_mut().zip(&mut tree.children).zip(layout.children()) {
                child.as_widget_mut().operate(tree, at.with_virtual_offset(layout.virtual_offset()), renderer, operation);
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
        for ((child, tree), at) in self.children.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            let at = at.with_virtual_offset(layout.virtual_offset());
            child.as_widget_mut().update(tree, event, at, cursor, renderer, clipboard, shell, viewport);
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
        let children = self.children.iter().zip(&tree.children).zip(layout.children());
        children
            .map(|((child, tree), at)| {
                let at = at.with_virtual_offset(layout.virtual_offset());
                child.as_widget().mouse_interaction(tree, at, cursor, viewport, renderer)
            })
            .max()
            .unwrap_or_default()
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
        for ((child, tree), at) in self.children.iter().zip(&tree.children).zip(layout.children()) {
            let at = at.with_virtual_offset(layout.virtual_offset());
            child.as_widget().draw(tree, renderer, theme, style, at, cursor, viewport);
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
        overlay::from_children(&mut self.children, tree, layout, renderer, viewport, translation)
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut cosmic::iced::advanced::clipboard::DndDestinationRectangles,
    ) {
        for ((child, tree), at) in self.children.iter().zip(&tree.children).zip(layout.children()) {
            let at = at.with_virtual_offset(layout.virtual_offset());
            child.as_widget().drag_destinations(tree, at, renderer, dnd_rectangles);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{contrast, over};

    #[test]
    fn tabs_take_what_they_ask_for_and_the_widest_give_way() {
        assert_eq!(widths(&[50.0, 90.0], 300.0, f32::INFINITY, false), [50.0, 90.0]);
        assert_eq!(widths(&[50.0, 400.0], 300.0, 200.0, false), [50.0, 200.0], "never over the most");
        assert_eq!(widths(&[50.0, 200.0, 200.0], 250.0, f32::INFINITY, false), [50.0, 100.0, 100.0]);
        assert_eq!(widths(&[90.0; 4], 200.0, f32::INFINITY, false), [50.0; 4]);
        assert_eq!(widths(&[0.0; 4], 200.0, f32::INFINITY, true), [50.0; 4]);
        assert_eq!(widths(&[0.0; 2], 900.0, 200.0, true), [200.0; 2]);
        assert_eq!(widths(&[60.0, 60.0], -4.0, f32::INFINITY, false), [0.0, 0.0], "no room at all");
        assert!(widths(&[], 100.0, 100.0, false).is_empty());
        for room in [10.0, 120.0, 333.0] {
            let sum: f32 = widths(&[30.0, 120.0, 45.0, 260.0], room, 200.0, false).iter().sum();
            assert!(sum <= room + 0.01, "{room}: {sum}");
        }
    }

    #[test]
    fn every_name_reads_on_the_bar_and_on_its_plate() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for dark in [true, false] {
            let p = Palette::of(&set, dark, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
            let bar = p.window.page;
            for (glow, focused) in [(0.0, true), (1.0, true), (0.5, true), (1.0, false), (0.0, false)] {
                let look = Look::new(&p, glow, focused);
                for plate in look.plate {
                    let under = Color { a: 1.0, ..over(bar, plate, plate.a) };
                    assert!(contrast(look.ink, under) >= 4.5, "dark {dark} glow {glow}: {:.2}", contrast(look.ink, under));
                }
            }
            assert!(!Look::new(&p, 1.0, false).raised && Look::new(&p, 1.0, true).raised);
            let veil = Look::new(&p, 0.0, true).veil;
            assert!(contrast(p.fg_subtle, over(bar, veil, veil.a)) >= 4.5);
        }
    }

    #[test]
    fn the_close_button_stays_in_its_tab() {
        for visual in ["hoje", "nevoa"] {
            let t = lume_tokens::live::tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set.tab;
            assert!(t.close_button <= t.height && t.close <= t.close_button && t.radius <= t.height / 2.0, "{visual}");
            assert!(t.pad_x >= (t.close_button - t.close) / 2.0 && t.close_gap >= (t.close_button - t.close) / 2.0, "{visual}");
        }
    }
}
