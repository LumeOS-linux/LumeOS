//! The tabs of a window, in its bar or in a strip of their own: the one in
//! use on a raised plate, its × beside its name. The values are `[tab]`; in
//! the set `hoje` they are drawn as [`crate::header_tabs`] always were.

use std::borrow::Cow;
use std::f32::consts::FRAC_PI_2;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::gradient::Linear;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Background, Color, Event, Length, Pixels, Point, Radians, Rectangle, Size, Vector, touch};
use cosmic::widget::{self, svg};
use lume_tokens::Set;

use crate::HeaderTab;
use crate::palette::{Palette, READS};
use crate::relief::relief;
use crate::shell::focus;
use crate::shell::{button, window};
use crate::text::{self, Style};
use crate::tokens;

/// Where the tabs are.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum In {
    /// A window's bar, each as wide as its name.
    Bar,
    /// A strip of their own, which they share.
    Strip,
    /// A track in the window's bar, all as wide.
    Track,
}

type Wrap<'a, M> = Box<dyn Fn(usize, Element<'a, M>) -> Element<'a, M> + 'a>;

/// The tabs `items`. `edges` is where the active plate is, in tab units
/// ([`crate::TabMotion::edges`]), for the set whose plate travels.
pub fn tabs<'a, M: Clone + 'static>(items: Vec<HeaderTab<'a, M>>, edges: (f32, f32), palette: Palette) -> Tabs<'a, M> {
    Tabs { items, edges, palette, max_width: None, shared: false, focused: true, over_glass: false, wrap: None, track: None }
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
    track: Option<Track<'a, M>>,
}

/// See [`Tabs::track`].
struct Track<'a, M> {
    after: Element<'a, M>,
    aside: [f32; 2],
    lit: Option<Color>,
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
    /// Inside the plate's edge.
    line: Color,
}

impl Look {
    /// `glow`: how much of the one in use it is, 0 to 1.
    fn new(p: &Palette, glow: f32, focused: bool) -> Look {
        let c = &p.control;
        let glow = glow.clamp(0.0, 1.0);
        let plate = [Color { a: c.row_on.a * glow, ..c.row_on }; 2];
        let faint = p.on_plates(p.fg_subtle, &plate, READS, true);
        Look {
            plate,
            raised: focused && glow > 0.99,
            ink: crate::palette::mix(faint, p.fg, if focused { glow } else { 0.0 }),
            veil: c.fill,
            line: Color::TRANSPARENT,
        }
    }

    /// In a track: a flat plate, the one of a choice of a few.
    fn on_track(p: &Palette, glow: f32, focused: bool) -> Look {
        let c = &p.control;
        let glow = glow.clamp(0.0, 1.0);
        let part = |of: Color| Color { a: of.a * glow, ..of };
        let plate = [part(c.thumb); 2];
        let faint = p.on_plates(p.fg_subtle, &[c.track, crate::palette::atop(plate[0], c.track)], READS, true);
        Look {
            plate,
            raised: false,
            ink: crate::palette::mix(faint, p.fg, if focused { glow } else { 0.0 }),
            veil: c.fill,
            line: part(c.line),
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

    /// In a track in the middle of the window, all as wide, with `after` right
    /// after it. They get narrower together, down to the least; then the track
    /// scrolls, and the one in use is brought in view. `aside` is what its bar
    /// has before it and after it ([`window::centred`]), and `lit` what is
    /// round the track while something may be dropped on it.
    #[must_use]
    pub fn track(mut self, after: impl Into<Element<'a, M>>, aside: [f32; 2], lit: Option<Color>) -> Self {
        self.track = Some(Track { after: after.into(), aside, lit });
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
        let active = self.items.iter().position(|item| item.active).unwrap_or(0);
        let place = match (&self.track, self.shared) {
            (Some(_), _) => In::Track,
            (None, true) => In::Strip,
            (None, false) => In::Bar,
        };
        let items = self.items.into_iter().enumerate().map(|(i, item)| {
            let look = if place == In::Track { Look::on_track(&p, item.glow, self.focused) } else { Look::new(&p, item.glow, self.focused) };
            let tab = one(set, &p, item, look, closable, place);
            match &self.wrap {
                Some(wrap) => wrap(i, tab),
                None => tab,
            }
        });
        if let Some(Track { after, aside, lit }) = self.track {
            let edge = lit.map(|lit| (set.side.drop_w, lit));
            let children: Vec<_> = items.chain(std::iter::once(after)).collect();
            return Element::new(Trail { children, active, aside, fill: p.control.track, page: p.window.page, edge, set });
        }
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

/// How tall a tab in a track is: as in a strip, or what the track has for it.
fn on_track_h(set: &Set) -> f32 {
    set.tab.height.min(set.tab.track_h - 2.0 * set.tab.track_inset)
}

fn one<'a, M: Clone + 'static>(set: &'static Set, p: &Palette, item: HeaderTab<'a, M>, look: Look, closable: bool, place: In) -> Element<'a, M> {
    let t = &set.tab;
    let height = if place == In::Track { on_track_h(set) } else { t.height };
    let radius = t.radius.min(height / 2.0);
    let (active, shared, p) = (item.active, place != In::Bar, *p);
    let label = |words: &'a str| {
        text::styled(words, Style::Control, active)
            .size(Pixels(text::px(t.text)))
            .wrapping(Wrapping::None)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
    };
    // The one in use in a track is asked how wide its name is ([`Crossed`]).
    let asked = (place == In::Track && active && closable).then(|| label(item.label).into());
    let name = label(item.label);
    // In a track it is in the button's, which is another under the pointer.
    let name = if place == In::Track { name } else { name.class(cosmic::style::Text::Color(look.ink)) };
    // In a strip the ×'s room is there with it or without, on both sides, as
    // the name is in the middle; in a bar the tab has it with the × ([`Grown`]).
    let room = if closable { t.close_gap + t.close } else { 0.0 };
    let side = if shared && closable { t.close_edge + room } else { t.pad_x };
    let name: Element<'a, M> = if place == In::Track {
        let room = Beside { sides: t.pad_x, close: if closable { t.close_edge + room } else { t.pad_x } };
        Element::new(Titled { name: name.into(), active, room, height })
    } else {
        let name = widget::container(name).center_y(height).padding([0.0, side]);
        if shared { name.center_x(Length::Fill).into() } else { name.into() }
    };
    let style = move |veil: Option<Color>, focused: bool| {
        let mut s = widget::button::Style::new();
        s.background = Some(match veil {
            Some(veil) if !active => Background::Color(veil),
            _ => button::plate(look.plate),
        });
        s.border_radius = radius.into();
        if look.line.a > 0.0 {
            (s.border_width, s.border_color) = (set.sheet.line_w, look.line);
        }
        let ink = if place == In::Track && veil.is_some() && !active { p.fg } else { look.ink };
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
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
    let ring = focus::ring(relief(pill, lift, radius), radius, &p).in_bar();
    // Out of it, it would be over the tab beside.
    let pill = crate::told::chosen(active, if place == In::Track { ring.inside() } else { ring });
    if !closable {
        return pill;
    }
    let ink = if place == In::Track && !active { p.fg } else { look.ink };
    let close = crate::told::called_by(|| format!("Close {}", item.label), close(set, &p, ink, "Close Tab".into(), item.on_close));
    let around = (t.close_button - t.close) / 2.0;
    if !shared {
        return Element::new(Grown { parts: [pill, close], active, room, edge: t.pad_x - around, height });
    }
    if let Some(name) = asked {
        let room = Beside { sides: t.pad_x, close: t.close_edge + room };
        return Element::new(Crossed { parts: [pill, close, name], room, edge: t.close_edge - around });
    }
    let close = widget::container(close)
        .align_right(Length::Fill)
        .center_y(height)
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

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let of = self.parts.iter().zip(layout.children()).zip(&tree.children);
        of.map(|((part, at), tree)| part.as_widget().a11y_covers(at, tree, out))
        .for_each(drop);
    }
}

/// What is kept at each side of a tab's name in a track, and at its end with
/// the ×.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Beside {
    sides: f32,
    close: f32,
}

impl Beside {
    /// Whether a name `asked` wide is whole beside the × in a tab this `wide`.
    fn fits(self, asked: f32, wide: f32) -> bool {
        asked <= wide - self.sides - self.close
    }
}

/// How wide `name` is with all the room there is.
fn asked<M>(name: &mut Element<'_, M>, tree: &mut Tree, renderer: &cosmic::Renderer, height: f32) -> f32 {
    let all = layout::Limits::new(Size::ZERO, Size::new(f32::INFINITY, height));
    name.as_widget_mut().layout(tree, renderer, &all).size().width
}

/// The pointer is on a tab in a track, and its name is whole beside its ×.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
    pointed: bool,
    fits: bool,
}

impl Held {
    const NEW: Held = Held { pointed: false, fits: true };

    /// The pointer goes to `pointed`: whether the × comes or goes with it.
    fn point(&mut self, pointed: bool, active: bool) -> bool {
        let turns = self.pointed != pointed && !(active && self.fits);
        self.pointed = pointed;
        turns
    }

    /// Whether the × is there: always in the one in use, unless its name
    /// would be cut by it.
    fn crossed(self, active: bool) -> bool {
        self.pointed || active && self.fits
    }
}

/// The tab in use in a track, its × over it.
struct Crossed<'a, M> {
    /// The tab, its ×, and its name again: that one is only asked how wide it
    /// is.
    parts: [Element<'a, M>; 3],
    room: Beside,
    /// From where the × is pressed to the tab's end.
    edge: f32,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Crossed<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Held>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Held::NEW)
    }

    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.parts);
    }

    fn size(&self) -> Size<Length> {
        self.parts[0].as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let pill = self.parts[0].as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        let size = pill.size();
        let asked = asked(&mut self.parts[2], &mut tree.children[2], renderer, size.height);
        tree.state.downcast_mut::<Held>().fits = self.room.fits(asked, size.width);
        let close = self.parts[1].as_widget_mut().layout(&mut tree.children[1], renderer, &layout::Limits::new(Size::ZERO, size));
        let at = close.size();
        let close = close.move_to(Point::new(size.width - self.edge - at.width, (size.height - at.height) / 2.0));
        layout::Node::with_children(size, vec![pill, close])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        let shown = if tree.state.downcast_ref::<Held>().crossed(true) { 2 } else { 1 };
        for ((part, tree), at) in self.parts.iter_mut().zip(&mut tree.children).zip(layout.children()).take(shown) {
            part.as_widget_mut().operate(tree, at, renderer, operation);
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
        // As it was seen: a finger comes with its press, and is not on a ×
        // that comes with it.
        let held = tree.state.downcast_mut::<Held>();
        let crossed = held.crossed(true);
        if held.point(cursor.is_over(layout.bounds()), true) {
            shell.request_redraw();
        }
        let mut at = layout.children();
        let (Some(pill), Some(close)) = (at.next(), at.next()) else { return };
        // The × first: what is pressed on it is not the tab's.
        if crossed {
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
        let shown = if tree.state.downcast_ref::<Held>().crossed(true) { 2 } else { 1 };
        for ((part, tree), at) in self.parts.iter().zip(&tree.children).zip(layout.children()).take(shown) {
            part.as_widget().draw(tree, renderer, theme, style, at, cursor, viewport);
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
        let shown = if tree.state.downcast_ref::<Held>().crossed(true) { 2 } else { 1 };
        let of = self.parts.iter().zip(layout.children()).zip(&tree.children).take(shown);
        cosmic::iced_accessibility::A11yTree::join(of.map(|((part, at), tree)| part.as_widget().a11y_nodes(at, tree, cursor)))
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let shown = if tree.state.downcast_ref::<Held>().crossed(true) { 2 } else { 1 };
        let of = self.parts.iter().zip(layout.children()).zip(&tree.children).take(shown);
        of.map(|((part, at), tree)| part.as_widget().a11y_covers(at, tree, out))
        .for_each(drop);
    }
}

/// The name of a tab in a track: in the middle of it, and off it only as far
/// as its × takes, while it has one.
struct Titled<'a, M> {
    name: Element<'a, M>,
    active: bool,
    room: Beside,
    height: f32,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Titled<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Held>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Held::NEW)
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.name)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.name));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(self.height))
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let (width, Beside { sides, close }) = (limits.max().width, self.room);
        let held = tree.state.downcast_mut::<Held>();
        if self.active && close != sides {
            held.fits = self.room.fits(asked(&mut self.name, &mut tree.children[0], renderer, self.height), width);
        }
        let end = if held.crossed(self.active) { close } else { sides };
        let room = (width - sides - end).max(0.0);
        let name = self.name.as_widget_mut().layout(&mut tree.children[0], renderer, &layout::Limits::new(Size::ZERO, Size::new(room, self.height)));
        let size = name.size();
        let x = sides + window::centred(size.width, room, [sides, end]);
        layout::Node::with_children(Size::new(width, self.height), vec![name.move_to(Point::new(x, (self.height - size.height) / 2.0))])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        if let Some(at) = layout.children().next() {
            self.name.as_widget_mut().operate(&mut tree.children[0], at, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        _: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &cosmic::Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _: &Rectangle,
    ) {
        let held = tree.state.downcast_mut::<Held>();
        if held.point(cursor.is_over(layout.bounds()), self.active) && self.room.close != self.room.sides {
            shell.invalidate_layout();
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
        if let Some(at) = layout.children().next() {
            self.name.as_widget().draw(&tree.children[0], renderer, theme, style, at, cursor, viewport);
        }
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let at = layout.children().next().unwrap_or(layout);
        self.name.as_widget().a11y_nodes(at, &tree.children[0], cursor)
    }

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let at = layout.children().next().unwrap_or(layout);
        self.name.as_widget().a11y_covers(at, &tree.children[0], out)
    }
}

/// How wide each of `n` tabs in a track is, and the track, in `room`.
fn track_widths(set: &Set, n: usize, room: f32) -> (f32, f32) {
    let t = &set.tab;
    let between = 2.0 * t.track_inset + t.track_inset * n.saturating_sub(1) as f32;
    let least = text::px(t.track_least).min(t.track_w);
    let each = ((room - between) / n.max(1) as f32).clamp(least, t.track_w);
    (each, (each * n as f32 + between).min(room.max(0.0)))
}

/// See [`Tabs::track`]: the tabs, and what is after the track.
struct Trail<'a, M> {
    children: Vec<Element<'a, M>>,
    active: usize,
    aside: [f32; 2],
    fill: Color,
    /// What the track is on.
    page: Color,
    /// How wide, and in what, the line that says something may be dropped is.
    edge: Option<(f32, Color)>,
    set: &'static Set,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
struct Scrolled {
    /// How far it is, and how far it goes.
    by: f32,
    most: f32,
    /// The tab in use, how many there are and in how much, when it was last
    /// brought in view.
    seen: Option<(usize, usize, f32)>,
    /// The one that the keyboard is on.
    focused: Option<usize>,
    /// The track, in the widget.
    track: Rectangle,
}

impl Scrolled {
    /// Where its tabs are seen.
    fn view(&self, layout: Layout<'_>, inset: f32) -> Rectangle {
        let at = layout.position();
        (self.track + Vector::new(at.x, at.y)).shrink(inset)
    }

    /// Brings the tab from `start`, this `wide`, in a `view` of the tabs, off
    /// the `fade` of a side that hides others as far as there is room.
    fn bring(&mut self, start: f32, wide: f32, view: f32, fade: f32) {
        let fade = fade.min((view - wide) / 2.0).max(0.0);
        self.by = self.by.max(start + wide + fade - view).min(start - fade).clamp(0.0, self.most);
    }
}

impl<M> Trail<'_, M> {
    /// Over the tabs: a side that hides others fades to the track, and what a
    /// tab that is cut has out of the track's round ends is the page.
    fn covers(&self, state: &Scrolled, layout: Layout<'_>, renderer: &mut cosmic::Renderer) {
        use cosmic::iced::advanced::Renderer as _;
        let t = &self.set.tab;
        if self.page.a < 1.0 {
            return;
        }
        let track = crate::palette::atop(self.fill, self.page);
        let clear = Color { a: 0.0, ..track };
        let view = state.view(layout, t.track_inset);
        let wide = t.track_fade.min(view.width / 2.0);
        for (hides, x, ends) in [(state.by > 0.5, view.x, [track, clear]), (state.most - state.by > 0.5, view.x + view.width - wide, [clear, track])] {
            if hides {
                let fade = Linear::new(Radians(FRAC_PI_2)).add_stop(0.0, ends[0]).add_stop(1.0, ends[1]);
                let bounds = Rectangle { x, width: wide, ..view };
                renderer.fill_quad(renderer::Quad { bounds, snap: true, ..Default::default() }, Background::Gradient(fade.into()));
            }
        }
        // A line as wide as the track's ends are deep, all of it out of them.
        let out = t.track_h / 2.0;
        let border = cosmic::iced::Border { width: out, color: self.page, radius: (2.0 * out).into() };
        renderer.fill_quad(renderer::Quad { bounds: state.view(layout, 0.0).expand(out), border, snap: true, ..Default::default() }, Color::TRANSPARENT);
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Trail<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Scrolled>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Scrolled::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(self.set.tab.track_h))
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let (t, tall, all) = (&self.set.tab, on_track_h(self.set), limits.max().width);
        let n = self.children.len() - 1;
        let after = self.children[n].as_widget_mut().layout(&mut tree.children[n], renderer, &layout::Limits::new(Size::ZERO, Size::new(all, t.track_h)));
        let own = t.track_after + after.size().width;
        let room = (all - own).max(0.0);
        let (each, width) = track_widths(self.set, n, room);
        let x = window::centred(width, room, [self.aside[0], self.aside[1] + own]).floor();
        let (step, view) = (each + t.track_inset, (width - 2.0 * t.track_inset).max(0.0));
        let state = tree.state.downcast_mut::<Scrolled>();
        state.track = Rectangle::new(Point::new(x, 0.0), Size::new(width, t.track_h));
        state.most = (step * n as f32 - t.track_inset - view).max(0.0);
        let seen = Some((self.active, n, width));
        if state.seen != seen {
            state.seen = seen;
            state.bring(step * self.active as f32, each, view, t.track_fade);
        }
        state.by = state.by.clamp(0.0, state.most);
        let from = x + t.track_inset - state.by;
        let (tabs, trees) = (&mut self.children[..n], &mut tree.children);
        let limits = layout::Limits::new(Size::new(each, 0.0), Size::new(each, tall));
        let mut nodes: Vec<_> = tabs
            .iter_mut()
            .zip(trees)
            .enumerate()
            .map(|(i, (tab, tree))| {
                let at = Point::new(from + step * i as f32, (t.track_h - tall) / 2.0);
                tab.as_widget_mut().layout(tree, renderer, &limits).move_to(at)
            })
            .collect();
        let y = (t.track_h - after.size().height) / 2.0;
        nodes.push(after.move_to(Point::new(x + width + t.track_after, y)));
        layout::Node::with_children(Size::new(all, t.track_h), nodes)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            for ((child, tree), at) in self.children.iter_mut().zip(&mut tree.children).zip(layout.children()) {
                child.as_widget_mut().operate(tree, at, renderer, operation);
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
        let n = self.children.len() - 1;
        let state = tree.state.downcast_mut::<Scrolled>();
        let seen = cursor.is_over(state.view(layout, 0.0));
        if let Event::Mouse(mouse::Event::WheelScrolled { delta }) = event
            && seen
            && state.most > 0.0
        {
            let by = match *delta {
                mouse::ScrollDelta::Lines { x, y } => (if x == 0.0 { y } else { x }) * text::px(self.set.tab.track_least),
                mouse::ScrollDelta::Pixels { x, y } => if x.abs() > y.abs() { x } else { y },
            };
            let to = (state.by - by).clamp(0.0, state.most);
            if to != state.by {
                state.by = to;
                shell.invalidate_layout();
                shell.request_redraw();
            }
            shell.capture_event();
            return;
        }
        // A press where a tab would be, were it not cut, is not on it.
        let cut = state.most > 0.0
            && match event {
                Event::Mouse(mouse::Event::ButtonPressed(_)) => !seen,
                Event::Touch(touch::Event::FingerPressed { position, .. }) => !state.view(layout, 0.0).contains(*position),
                _ => false,
            };
        // The keyboard may come to one that is out of view.
        if state.most > 0.0 && matches!(event, Event::Window(cosmic::iced::window::Event::RedrawRequested(_))) {
            let on = self.children[..n].iter_mut().zip(&mut tree.children).zip(layout.children()).position(|((child, tree), at)| focus::has_keyboard(child, tree, at, renderer));
            if state.focused != on {
                state.focused = on;
                let (t, was) = (&self.set.tab, state.by);
                if let (Some(on), Some(tab)) = (on, layout.children().next()) {
                    let wide = tab.bounds().width;
                    state.bring((wide + t.track_inset) * on as f32, wide, state.track.width - 2.0 * t.track_inset, t.track_fade);
                }
                if state.by != was {
                    shell.invalidate_layout();
                    shell.request_redraw();
                }
            }
        }
        for (i, ((child, tree), at)) in self.children.iter_mut().zip(&mut tree.children).zip(layout.children()).enumerate() {
            if i == n || !cut {
                child.as_widget_mut().update(tree, event, at, cursor, renderer, clipboard, shell, viewport);
            }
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
        // Out of the track there is only what is after it.
        let state = tree.state.downcast_ref::<Scrolled>();
        let cut = if state.most > 0.0 && !cursor.is_over(state.view(layout, 0.0)) { self.children.len() - 1 } else { 0 };
        let children = self.children.iter().zip(&tree.children).zip(layout.children()).skip(cut);
        children.map(|((child, tree), at)| child.as_widget().mouse_interaction(tree, at, cursor, viewport, renderer)).max().unwrap_or_default()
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
        use cosmic::iced::advanced::Renderer as _;
        let state = tree.state.downcast_ref::<Scrolled>();
        let n = self.children.len() - 1;
        let (width, color) = self.edge.unwrap_or((0.0, Color::TRANSPARENT));
        let border = cosmic::iced::Border { width, color, radius: (self.set.tab.track_h / 2.0).into() };
        renderer.fill_quad(renderer::Quad { bounds: state.view(layout, 0.0), border, snap: true, ..Default::default() }, self.fill);
        let view = state.view(layout, self.set.tab.track_inset);
        let parts = || self.children.iter().zip(&tree.children).zip(layout.children());
        let tabs = |renderer: &mut cosmic::Renderer, viewport: &Rectangle| {
            for ((child, tree), at) in parts().take(n) {
                child.as_widget().draw(tree, renderer, theme, style, at, cursor, viewport);
            }
        };
        if state.most > 0.0 {
            if let Some(view) = view.intersection(viewport) {
                renderer.with_layer(view, |renderer| tabs(renderer, &view));
                // Over the names, which are drawn after all else in a layer.
                renderer.with_layer(view, |renderer| self.covers(state, layout, renderer));
            }
        } else {
            tabs(renderer, viewport);
        }
        for ((child, tree), at) in parts().skip(n) {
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
        let view = tree.state.downcast_ref::<Scrolled>().view(layout, 0.0);
        for ((child, tree), at) in self.children.iter().zip(&tree.children).zip(layout.children()) {
            // Not on one that is out of the track, or more out than in.
            if view.contains(at.bounds().center()) {
                child.as_widget().drag_destinations(tree, at, renderer, dnd_rectangles);
            }
        }
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let of = self.children.iter().zip(layout.children()).zip(&tree.children);
        cosmic::iced_accessibility::A11yTree::join(of.map(|((part, at), tree)| part.as_widget().a11y_nodes(at, tree, cursor)))
    }

    /// lume: its track, and the tabs in it.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let b = layout.bounds();
        out.push(cosmic::iced_accessibility::Over::new(b.x, b.y, b.width, b.height, cosmic::iced_accessibility::Cover::Drawn));
        let of = self.children.iter().zip(layout.children()).zip(&tree.children);
        of.map(|((part, at), tree)| part.as_widget().a11y_covers(at, tree, out))
        .for_each(drop);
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

    /// lume: what is in it covers, and it does not.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let of = self.children.iter().zip(layout.children()).zip(&tree.children);
        of.map(|((part, at), tree)| part.as_widget().a11y_covers(at, tree, out))
        .for_each(drop);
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
            let mut tab = one(set, &p, item, Look::new(&p, 0.0, true), closable, In::Bar);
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

    /// In the dark and in the light, over a window that is seen through too:
    /// the name in use, the others, and one that the pointer is on.
    #[test]
    fn on_a_track_every_name_reads_and_the_one_in_use_is_told() {
        let set = lume_tokens::live::tried("[tokens]\nvisual = \"nevoa\"\n").unwrap().set;
        for dark in [true, false] {
            for accent in [Color::from_rgb8(0x00, 0x6E, 0xCE), Color::from_rgb8(0xFF, 0x95, 0x00)] {
                let p = Palette::of(&set, dark, accent, 1.0, false);
                let on = |under: Color, c: Color| Color { a: 1.0, ..over(under, c, c.a) };
                let track = on(p.window.page, p.control.track);
                for (glow, focused) in [(0.0, true), (0.5, true), (1.0, true), (0.0, false), (1.0, false)] {
                    let look = Look::on_track(&p, glow, focused);
                    let seen = contrast(look.ink, on(track, look.plate[0]));
                    assert!(seen >= 4.5, "dark {dark}, glow {glow}, focused {focused}: {seen:.2}");
                    assert!(!look.raised);
                }
                let look = Look::on_track(&p, 0.0, true);
                assert!(contrast(p.fg, on(track, look.veil)) >= 4.5);
                assert_eq!((look.plate[0].a, look.line.a), (0.0, 0.0), "only a name");
                assert!(Look::on_track(&p, 1.0, true).line.a > 0.0);
            }
        }
    }

    /// Where each part of a track is, laid in `room`, with these at its sides.
    fn trail(n: usize, active: usize, room: f32, aside: [f32; 2]) -> (Rectangle, Vec<Rectangle>, f32) {
        let t = &nevoa().tab;
        let mut children: Vec<Element<'_, ()>> = (0..n).map(|_| widget::Space::new().width(Length::Fill).height(Length::Fill).into()).collect();
        children.push(widget::Space::new().width(30.0).height(30.0).into());
        let mut trail = Trail { children, active, aside, fill: Color::BLACK, page: Color::WHITE, edge: None, set: nevoa() };
        let mut tree = Tree::empty();
        tree.state = Widget::<(), _, _>::state(&trail);
        tree.children = Widget::<(), _, _>::children(&trail);
        let node = trail.layout(&mut tree, &software(), &layout::Limits::new(Size::ZERO, Size::new(room, t.track_h)));
        let state = tree.state.downcast_ref::<Scrolled>();
        (state.track, node.children().iter().map(layout::Node::bounds).collect(), state.most)
    }

    #[test]
    fn a_track_is_in_the_middle_of_the_window_and_off_what_is_beside_it() {
        let aside = [6.0, 182.0];
        for window in [1024.0_f32, 1366.0, 1920.0] {
            let room = window - aside[0] - aside[1];
            for n in 1..=12 {
                let (track, parts, most) = trail(n, 0, room, aside);
                let (each, last) = (parts[0].width, parts[n]);
                assert!(track.x >= 0.0 && last.x + last.width <= room + 0.01, "{n} in {window}: {track:?} {last:?}");
                assert_eq!(last.x, track.x + track.width + 4.0);
                assert!((75.0..=180.0).contains(&each) && parts[..n].iter().all(|tab| (tab.width, tab.height) == (each, 24.0)));
                let off = (aside[0] + track.x + track.width / 2.0 - window / 2.0).abs();
                let touches = track.x == 0.0 || last.x + last.width > room - 1.0;
                assert!(off <= 1.0 || touches, "{n} in {window}: {off} off the middle");
                if n <= 2 {
                    assert!(off <= 1.0 && each == 180.0 && most == 0.0, "{n} in {window}");
                }
            }
        }
    }

    #[test]
    fn where_the_tabs_do_not_fit_the_one_in_use_is_in_view() {
        for (n, room) in [(10, 420.0), (30, 780.0), (3, 120.0)] {
            for active in 0..n {
                let (track, parts, most) = trail(n, active, room, [57.0, 185.0]);
                assert!(most > 0.0);
                let tab = parts[active];
                assert_eq!(tab.width, 75.0);
                // Off what fades, but where there is no other to be hidden.
                let (left, right) = (tab.x - track.x - 2.0, track.x + track.width - 2.0 - tab.x - tab.width);
                let off = 16.0_f32.min((track.width - 4.0 - tab.width) / 2.0) - 0.01;
                assert!((active == 0 || left >= off) && (active == n - 1 || right >= off), "{active} of {n} in {room}: {left}, {right}");
                assert!(tab.x >= track.x + 1.99 && tab.x + tab.width <= track.x + track.width - 1.99, "{active} of {n} in {room}: {tab:?} {track:?}");
            }
        }
    }

    /// The one in use keeps its × only where its name is whole beside it;
    /// under the pointer every one has it. `named` is how wide the name is.
    #[test]
    fn in_a_narrow_tab_the_name_comes_before_the_close() {
        let (t, renderer) = (&nevoa().tab, software());
        let room = Beside { sides: t.pad_x, close: t.close_edge + t.close_gap + t.close };
        let lay = |named: f32, wide: f32, active: bool, pointed: bool| {
            let mut name: Element<'_, ()> = Element::new(Titled { name: Element::new(Name(named)), active, room, height: t.height });
            let mut tree = Tree::new(&name);
            tree.state.downcast_mut::<Held>().pointed = pointed;
            let limits = layout::Limits::new(Size::new(wide, 0.0), Size::new(wide, t.height));
            let node = name.as_widget_mut().layout(&mut tree, &renderer, &limits);
            (name_w(&node), tree.state.downcast_ref::<Held>().crossed(active))
        };
        let left = 75.0 - room.sides - room.close;
        assert!(left > 20.0 && left < 45.0);
        assert_eq!(lay(45.0, 180.0, true, false), (45.0, true), "with room it is always there");
        assert_eq!(lay(45.0, 75.0, true, false), (45.0, false), "the name whole");
        assert_eq!(lay(45.0, 75.0, true, true), (left, true), "and cut under the pointer");
        assert_eq!(lay(20.0, 75.0, true, false), (20.0, true));
        assert_eq!(lay(45.0, 75.0, false, false), (45.0, false));
        assert_eq!(lay(45.0, 75.0, false, true), (left, true));

        // The × over it goes by the same.
        for (named, shown) in [(45.0, false), (20.0, true)] {
            let part = |w: f32| -> Element<'_, ()> { Element::new(Name(w)) };
            let pill: Element<'_, ()> = Element::new(Titled { name: part(named), active: true, room, height: t.height });
            let mut tab: Element<'_, ()> = Element::new(Crossed { parts: [pill, part(20.0), part(named)], room, edge: 6.0 });
            let mut tree = Tree::new(&tab);
            let limits = layout::Limits::new(Size::new(75.0, 0.0), Size::new(75.0, t.height));
            let node = tab.as_widget_mut().layout(&mut tree, &renderer, &limits);
            assert_eq!(tree.state.downcast_ref::<Held>().crossed(true), shown);
            let close = node.children()[1].bounds();
            assert_eq!(close.x + close.width, 75.0 - 6.0);
        }
    }

    /// A finger that comes where the × would be is on the tab; it is on the ×
    /// only where that is seen, or came with the pointer before.
    #[test]
    fn a_press_is_not_on_a_close_that_comes_with_it() {
        use cosmic::iced::advanced::clipboard;
        let (t, renderer) = (&nevoa().tab, software());
        let room = Beside { sides: t.pad_x, close: t.close_edge + t.close_gap + t.close };
        let at = Point::new(75.0 - t.close_edge - t.close / 2.0, t.height / 2.0);
        let finger = touch::Finger(0);
        let down = Event::Touch(touch::Event::FingerPressed { id: finger, position: at });
        let up = Event::Touch(touch::Event::FingerLifted { id: finger, position: at });
        let over = Event::Mouse(mouse::Event::CursorMoved { position: at });
        for (named, events, said) in [
            (45.0, vec![down.clone(), up.clone()], ["the tab"]),
            (45.0, vec![over, down.clone(), up.clone()], ["the close"]),
            (20.0, vec![down, up], ["the close"]),
        ] {
            let part = |w: f32| -> Element<'_, &'static str> { Element::new(Name(w)) };
            let press = |content: Element<'static, &'static str>, says: &'static str| -> Element<'static, &'static str> {
                widget::button::custom(content).padding(0).on_press(says).into()
            };
            let pill = Element::new(Titled { name: Element::new(Name(named)), active: true, room, height: t.height });
            let close = widget::Space::new().width(t.close_button).height(t.close_button).into();
            let edge = t.close_edge - (t.close_button - t.close) / 2.0;
            let mut tab: Element<'_, &'static str> = Element::new(Crossed { parts: [press(pill, "the tab"), press(close, "the close"), part(named)], room, edge });
            let mut tree = Tree::new(&tab);
            let limits = layout::Limits::new(Size::new(75.0, 0.0), Size::new(75.0, t.height));
            let node = tab.as_widget_mut().layout(&mut tree, &renderer, &limits);
            let mut messages = Vec::new();
            for event in &events {
                let mut shell = Shell::new(&mut messages);
                let cursor = mouse::Cursor::Available(at);
                tab.as_widget_mut().update(&mut tree, event, Layout::new(&node), cursor, &renderer, &mut clipboard::Null, &mut shell, &node.bounds());
            }
            assert_eq!(messages, said, "a name {named} wide");
        }
    }

    #[test]
    fn the_pointer_moves_a_name_only_where_the_close_comes_and_goes() {
        let mut held = Held { pointed: false, fits: true };
        assert!(!held.point(true, true) && held.pointed, "in use, and there already");
        assert!(held.point(false, false) && !held.point(false, false));
        held.fits = false;
        assert!(held.point(true, true) && held.crossed(true) && held.point(false, true) && !held.crossed(true));
    }

    /// Red tabs from end to end of a track that hides some at each side of
    /// it, at one, or at none.
    #[test]
    fn a_side_fades_only_where_it_hides_tabs_and_the_ends_stay_round() {
        use cosmic::iced::advanced::renderer::{Headless, Style};
        const ROOM: (usize, usize) = (260, 28);
        let red = Color::from_rgb8(0xFF, 0x00, 0x00);
        let fill = |_: &cosmic::Theme| widget::container::Style { background: Some(Background::Color(Color::from_rgb8(0xFF, 0x00, 0x00))), ..Default::default() };
        for (n, active, sides) in [(8, 0, [false, true]), (8, 4, [true, true]), (8, 7, [true, false])] {
            let tab = || -> Element<'_, ()> {
                let plate = widget::container(widget::Space::new().width(Length::Fill).height(Length::Fill));
                plate.class(cosmic::style::Container::Custom(Box::new(fill))).into()
            };
            let mut children: Vec<_> = (0..n).map(|_| tab()).collect();
            children.push(widget::Space::new().width(30.0).height(30.0).into());
            let trail = Trail { children, active, aside: [0.0; 2], fill: Color::from_rgb8(0x00, 0x00, 0xFF), page: Color::WHITE, edge: None, set: nevoa() };
            let mut trail: Element<'_, ()> = Element::new(trail);
            let (mut tree, mut renderer) = (Tree::new(&trail), software());
            let size = Size::new(ROOM.0 as f32, ROOM.1 as f32);
            let node = trail.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, size));
            let track = tree.state.downcast_ref::<Scrolled>().track;
            let style = Style { icon_color: red, text_color: red, scale_factor: 1.0 };
            let (theme, seen) = (cosmic::theme::Theme::dark(), Rectangle::with_size(size));
            trail.as_widget().draw(&tree, &mut renderer, &theme, &style, Layout::new(&node), mouse::Cursor::Unavailable, &seen);
            let rgba = renderer.screenshot(Size::new(ROOM.0 as u32, ROOM.1 as u32), 1.0, Color::WHITE);
            let at = |x: f32, y: usize| <[u8; 3]>::try_from(&rgba[(y * ROOM.0 + x as usize) * 4..][..3]).unwrap();
            let (from, to) = (track.x + 2.0, track.x + track.width - 3.0);
            for ((x, step), hides) in [(from, 1.0), (to, -1.0)].into_iter().zip(sides) {
                let [near, far] = [1.0, 22.0].map(|off| at(x + step * off, 14));
                assert!((near[2] > 0xC0) == hides, "{active}: {near:?}");
                assert_eq!(far, [0xFF, 0, 0], "{active}");
                for y in [2, 25] {
                    assert_eq!(at(x, y), [0xFF; 3], "{active}: out of the round end");
                }
            }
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

    impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Name {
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
                        let look = Look::new(&p, item.glow, false);
                        one(set, &p, item, look, true, if shared { In::Strip } else { In::Bar })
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
