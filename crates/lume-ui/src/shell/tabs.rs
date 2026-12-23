//! The tabs of a window, in its bar or in a strip of their own: the one in
//! use on a raised plate, its × beside its name. The values are `[tab]`; in
//! the set `hoje` they are drawn as [`crate::header_tabs`] always were.

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Background, Color, Event, Length, Pixels, Point, Rectangle, Size, Vector};
use cosmic::widget::{self, svg};
use lume_tokens::Set;

use crate::HeaderTab;
use crate::palette::{Palette, READS};
use crate::relief::relief;
use crate::shell::focus;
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
        let plate = [c.top, c.base].map(|c| Color { a: c.a * glow, ..c });
        let faint = p.on_plates(p.fg_subtle, &plate, READS, true);
        Look {
            plate,
            raised: focused && glow > 0.99,
            ink: crate::palette::mix(faint, p.fg, if focused { glow } else { 0.0 }),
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
        // A strip of their own is on the page.
        let p = if self.shared { p } else { crate::sidebar::on_glass(&p) };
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
            gap: if self.shared { set.tab.gap } else { set.tab.bar_gap },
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
    let (active, p) = (item.active, *p);
    let name = text::styled(item.label, Style::Control, active)
        .size(Pixels(text::px(t.text)))
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(look.ink));
    // In a strip the ×'s room is there with it or without, on both sides, as
    // the name is in the middle; in a bar the tab has it with the × ([`Grown`]).
    let room = if closable { t.close_gap + t.close } else { 0.0 };
    let side = if shared && closable { t.close_edge + room } else { t.pad_x };
    let name = widget::container(name).center_y(t.height).padding([0.0, side]);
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
            button::ring(&mut s, set, &p);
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
    let mut lift = button::lifted(set, &p);
    if !look.raised {
        lift.shadows = Default::default();
    }
    let pill: Element<'a, M> = focus::ring(relief(pill, lift, t.radius), t.radius, &p).in_bar().into();
    if !closable {
        return pill;
    }
    let close = close(set, &p, look.ink, "Close Tab".into(), item.on_close);
    let around = (t.close_button - t.close) / 2.0;
    if !shared {
        return Element::new(Grown { parts: [pill, close], active, room, edge: t.pad_x - around, height: t.height });
    }
    let close = widget::container(close)
        .align_right(Length::Fill)
        .center_y(t.height)
        .padding(cosmic::iced::Padding { right: t.close_edge - around, ..Default::default() });
    if active {
        cosmic::iced::widget::Stack::with_children(vec![pill, close.into()]).into()
    } else {
        cosmic::iced::widget::hover(pill, close)
    }
}

/// The × of a tab, and of a place in the sidebar; `name` is for who hears the
/// screen.
pub(crate) fn close<'a, M: Clone + 'static>(set: &'static Set, p: &Palette, ink: Color, name: Cow<'a, str>, on_press: M) -> Element<'a, M> {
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
    let button = widget::button::custom(widget::container(glyph).center(t.close_button))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(None)),
            disabled: Box::new(move |_| style(None)),
            hovered: Box::new(move |_, _| style(Some(hover))),
            pressed: Box::new(move |_, _| style(Some(pressed))),
        })
        .on_press(on_press);
    focus::named(button, name, t.close_button / 2.0, p).inside().no_tip().into()
}

/// A tab as wide as its name, and wider by its × while it has one: the one in
/// use, and the one under the pointer.
struct Grown<'a, M> {
    /// The tab with its name, and its ×.
    parts: [Element<'a, M>; 2],
    active: bool,
    /// What the × takes, and from where it is pressed to the tab's end.
    room: f32,
    edge: f32,
    height: f32,
}

/// The pointer is on it.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Pointed(bool);

impl<M> Grown<'_, M> {
    fn open(&self, tree: &Tree) -> bool {
        self.active || tree.state.downcast_ref::<Pointed>().0
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Grown<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Pointed>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Pointed::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.parts);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Fixed(self.height))
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let room = if self.open(tree) { self.room } else { 0.0 };
        let most = Size::new((limits.max().width - room).max(0.0), self.height);
        let name = self.parts[0].as_widget_mut().layout(&mut tree.children[0], renderer, &layout::Limits::new(Size::ZERO, most));
        let size = Size::new((name.size().width + room).min(limits.max().width), self.height);
        // The plate goes on under the ×.
        let pill = layout::Node::with_children(size, name.children().to_vec());
        let close = self.parts[1].as_widget_mut().layout(&mut tree.children[1], renderer, &layout::Limits::new(Size::ZERO, size));
        let at = close.size();
        let close = close.move_to(Point::new(size.width - self.edge - at.width, (size.height - at.height) / 2.0));
        layout::Node::with_children(size, vec![pill, close])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        let open = self.open(tree);
        let mut at = layout.children();
        if let Some(pill) = at.next() {
            self.parts[0].as_widget_mut().operate(&mut tree.children[0], pill, renderer, operation);
        }
        if let Some(close) = at.next().filter(|_| open) {
            self.parts[1].as_widget_mut().operate(&mut tree.children[1], close, renderer, operation);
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
        let open = self.open(tree);
        let now = Pointed(cursor.is_over(layout.bounds()));
        let pointed = tree.state.downcast_mut::<Pointed>();
        if *pointed != now {
            *pointed = now;
            if !self.active {
                shell.invalidate_layout();
            }
            shell.request_redraw();
        }
        let mut at = layout.children();
        let (Some(pill), Some(close)) = (at.next(), at.next()) else { return };
        // The × first: what is pressed on it is not the tab's.
        if open {
            self.parts[1].as_widget_mut().update(&mut tree.children[1], event, close, cursor, renderer, clipboard, shell, viewport);
            if shell.is_event_captured() {
                return;
            }
        }
        self.parts[0].as_widget_mut().update(&mut tree.children[0], event, pill, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let Some(pill) = layout.children().next() else { return mouse::Interaction::default() };
        self.parts[0].as_widget().mouse_interaction(&tree.children[0], pill, cursor, viewport, renderer)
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
        let mut at = layout.children();
        let (Some(pill), Some(close)) = (at.next(), at.next()) else { return };
        self.parts[0].as_widget().draw(&tree.children[0], renderer, theme, style, pill, cursor, viewport);
        if self.open(tree) {
            self.parts[1].as_widget().draw(&tree.children[1], renderer, theme, style, close, cursor, viewport);
        }
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut cosmic::iced::advanced::clipboard::DndDestinationRectangles,
    ) {
        if let Some(pill) = layout.children().next() {
            self.parts[0].as_widget().drag_destinations(&tree.children[0], pill, renderer, dnd_rectangles);
        }
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let of = self.parts.iter().zip(layout.children()).zip(&tree.children);
        cosmic::iced_accessibility::A11yTree::join(of.map(|((part, at), tree)| part.as_widget().a11y_nodes(at, tree, cursor)))
    }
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
        let mut asked: Vec<Option<layout::Node>> = if self.shared {
            self.children.iter().map(|_| None).collect()
        } else {
            let max = self.max.min(limits.max().width);
            self.children.iter_mut().enumerate().map(|(i, c)| Some(lay(i, c, 0.0, max))).collect()
        };
        let own: Vec<f32> = asked.iter().map(|node| node.as_ref().map_or(0.0, |node| node.size().width)).collect();
        let widths = widths(&own, room, self.max, self.shared);
        let mut x = 0.0;
        let nodes = self.children.iter_mut().enumerate().map(|(i, c)| {
            // One that has all it asked for stays as it was laid. Laid again
            // in that very width, what is taken off for the × and the sides
            // may leave its name a last bit less than it had, and cut it.
            let node = asked[i].take().filter(|_| widths[i] >= own[i]);
            let node = node.unwrap_or_else(|| lay(i, c, if self.shared { widths[i] } else { 0.0 }, widths[i]));
            let at = Point::new(x, 0.0);
            x += widths[i] + self.gap;
            node.move_to(at)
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

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let of = self.children.iter().zip(layout.children()).zip(&tree.children);
        cosmic::iced_accessibility::A11yTree::join(of.map(|((part, at), tree)| part.as_widget().a11y_nodes(at, tree, cursor)))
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

    /// The approved terminal's: 24 around the name, and 8 + 11 more with its ×.
    #[test]
    fn in_a_bar_a_tab_has_the_room_of_its_close_only_with_it() {
        let renderer = <cosmic::Renderer as cosmic::iced::advanced::renderer::Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(renderer).expect("tiny-skia");
        let set: &'static Set = Box::leak(Box::new(lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set));
        let p = Palette::of(set, true, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
        let width = |active: bool, pointed: bool, closable: bool, most: f32| {
            let item = HeaderTab { label: "server log", active, glow: 0.0, on_select: (), on_close: () };
            let mut tab = one(set, &p, item, closable, false, true);
            let mut tree = Tree::new(&tab);
            if closable {
                *tree.state.downcast_mut::<Pointed>() = Pointed(pointed);
            }
            let limits = layout::Limits::new(Size::ZERO, Size::new(most, set.tab.height));
            tab.as_widget_mut().layout(&mut tree, &renderer, &limits).size().width
        };
        let rest = width(false, false, true, f32::INFINITY);
        assert_eq!(rest, width(false, false, false, f32::INFINITY), "none when it is the only one");
        assert!((width(false, true, true, f32::INFINITY) - rest - 19.0).abs() < 0.01);
        assert!(width(true, false, true, f32::INFINITY) >= rest + 19.0, "and a heavier name");
        assert!(width(true, false, true, 60.0) <= 60.0);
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
            let around = (t.close_button - t.close) / 2.0;
            assert!(t.pad_x >= around && t.close_edge >= around && t.close_gap >= around, "{visual}");
        }
    }

    /// A name that is `0` wide, cut to what it is given, as a text is.
    struct Name(f32);

    impl Widget<(), cosmic::Theme, cosmic::Renderer> for Name {
        fn size(&self) -> Size<Length> {
            Size::new(Length::Shrink, Length::Shrink)
        }

        fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
            layout::Node::new(Size::new(self.0.min(limits.max().width), 10.0))
        }

        fn draw(&self, _: &Tree, _: &mut cosmic::Renderer, _: &cosmic::Theme, _: &renderer::Style, _: Layout<'_>, _: mouse::Cursor, _: &Rectangle) {}
    }

    fn software() -> cosmic::Renderer {
        use cosmic::iced::advanced::renderer::Headless;
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        cosmic::iced::futures::executor::block_on(new).expect("tiny-skia")
    }

    fn nevoa() -> &'static Set {
        static SET: std::sync::OnceLock<Set> = std::sync::OnceLock::new();
        SET.get_or_init(|| lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set)
    }

    /// How wide the last thing in the first of all things in it is: a tab's
    /// name.
    fn name_w(node: &layout::Node) -> f32 {
        node.children().first().map_or(node.size().width, name_w)
    }

    fn laid(children: Vec<Element<'_, ()>>, shared: bool, room: f32, renderer: &cosmic::Renderer) -> Vec<f32> {
        let t = &nevoa().tab;
        let mut line = Line { children, gap: t.bar_gap, height: t.height, max: f32::INFINITY, shared };
        let mut tree = Tree::empty();
        tree.children = Widget::<(), _, _>::children(&line);
        let node = line.layout(&mut tree, renderer, &layout::Limits::new(Size::ZERO, Size::new(room, t.height)));
        node.children().iter().map(name_w).collect()
    }

    /// Whatever the letter, its weight and the scale make a name's width: the
    /// tab in use, with its ×, and one that is not.
    #[test]
    fn a_name_with_room_to_spare_is_given_all_it_asked_for() {
        let (t, renderer) = (&nevoa().tab, software());
        let room = t.close_gap + t.close;
        let tab = |w: f32, active: bool| -> Element<'_, ()> {
            let name = widget::container(Element::new(Name(w))).padding([0.0, t.pad_x]);
            let close = widget::Space::new().into();
            Element::new(Grown { parts: [name.into(), close], active, room, edge: 0.0, height: t.height })
        };
        let (mut cut, mut all) = (Vec::new(), 0);
        for i in 0..4000 {
            let w = 14.0 + i as f32 * 0.037_31;
            for (name, active) in laid(vec![tab(w, true), tab(w, false)], false, 1000.0, &renderer).into_iter().zip([true, false]) {
                all += 1;
                if name < w {
                    cut.push((w, name, active));
                }
            }
        }
        assert!(cut.is_empty(), "{} of {all} are cut: {:?}", cut.len(), &cut[..cut.len().min(4)]);
    }

    /// The same with real names in the letter that is here, in a bar and in a
    /// strip where the tabs share the room.
    #[test]
    fn a_short_name_is_never_written_with_an_ellipsis() {
        let renderer = software();
        let p = Palette::of(nevoa(), false, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
        let names = [
            "Notes", "Garden", "Build", "Server", "Music", "Home", "Photos", "Downloads", "Terminal", "Logs", "Tests", "Mail", "src", "lume-ui", "~", "Recipes",
            "Kitchen", "Travel", "Invoices", "Reading List", "a", "WWW", "illi", "Projects", "Backup", "Taxes 2026", "vim", "htop", "ssh", "main.rs", "Jardim", "Notícias",
        ];
        let mut cut = Vec::new();
        for text in [11.0, 12.0, 12.5, 12.8, 13.0, 13.8667, 14.0, 16.0] {
            let mut set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
            set.tab.text = text;
            let set: &'static Set = Box::leak(Box::new(set));
            for (active, shared) in [(true, false), (false, false), (true, true), (false, true)] {
                let tabs = |alone: bool| {
                    let tab = |name: &'static str| {
                        let item = HeaderTab { label: name.into(), active, glow: if active { 1.0 } else { 0.0 }, on_select: (), on_close: () };
                        one(set, &p, item, true, shared, false)
                    };
                    if alone { names.iter().map(|n| vec![tab(n)]).collect::<Vec<_>>() } else { vec![names.iter().map(|n| tab(n)).collect()] }
                };
                let limits = layout::Limits::new(Size::ZERO, Size::new(9000.0, 100.0));
                let asked = tabs(true).into_iter().flatten().map(|mut tab| {
                    let mut tree = Tree::new(&tab);
                    name_w(&tab.as_widget_mut().layout(&mut tree, &renderer, &limits))
                });
                let asked: Vec<f32> = asked.collect();
                let got = laid(tabs(false).remove(0), shared, 9000.0, &renderer);
                cut.extend(names.iter().zip(asked).zip(got).filter(|((_, a), g)| g < a).map(|((n, a), g)| (*n, text, active, shared, a, g)));
            }
        }
        assert!(cut.is_empty(), "{} are cut: {:?}", cut.len(), &cut[..cut.len().min(8)]);
    }

    /// Where they do not fit, the widest is still the one that is cut.
    #[test]
    fn without_room_a_long_name_gives_way_and_a_short_one_does_not() {
        let renderer = software();
        let tab = |w: f32| -> Element<'_, ()> { Element::new(Name(w)) };
        let got = laid(vec![tab(40.3), tab(400.7)], false, 200.0, &renderer);
        assert_eq!(got[0], 40.3);
        assert!(got[1] < 160.0 && got[1] > 100.0, "{got:?}");
    }
}
