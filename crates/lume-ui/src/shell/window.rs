//! A window's frame, for the windows the compositor leaves to the app: the
//! bar along its top, with the window's menu and buttons, and the page under
//! it. The values are `[window]` and the palette's `window`; in the set
//! `hoje` the bar is [`crate::header_bar_framed`], with the lights.
//!
//! In `nevoa` a sidebar is of one tone from the top of the window to its foot,
//! under the beginning of the bar, and the rest of the bar is of the page. The
//! bar knows how wide it is from [`sidebar::declare`].
//!
//! ```ignore
//! window::bar(self.lights, palette, Message::Frame).title("Calculator").end(history).view()
//! // Message::Frame(e): window::Event::Lights goes to `self.lights.update`,
//! // as the lights' own; Menu is `lights::window_menu`; Drag and Zoom are
//! // `window::drag` and `window::toggle_maximize`.
//! ```

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Length, Padding, Point, Rectangle, Size, Vector};
use cosmic::widget;

use crate::frame::{on_grid, physical_px};
use crate::lights::{self, Light};
use crate::palette::{Palette, atop};
use crate::shell::{button, focus, stop};
use crate::text::{self, Style};
use crate::{sidebar, tokens, unified};

macro_rules! glyph {
    ($path:literal) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24"><path fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" d=""##,
            $path,
            r#""/></svg>"#
        )
        .as_bytes()
    };
}

const MENU: &[u8] = glyph!("M6.5 9.5l5.5 5.5 5.5-5.5");
const MINIMIZE: &[u8] = glyph!("M6 17.5h12");
const MAXIMIZE: &[u8] =
    glyph!("M8 5.5h8a2.5 2.5 0 0 1 2.5 2.5v8a2.5 2.5 0 0 1-2.5 2.5H8A2.5 2.5 0 0 1 5.5 16V8A2.5 2.5 0 0 1 8 5.5z");
const RESTORE: &[u8] = glyph!(
    "M8.5 8.5h6a2 2 0 0 1 2 2v6a2 2 0 0 1-2 2h-6a2 2 0 0 1-2-2v-6a2 2 0 0 1 2-2zM10 5.5h6.5A2.5 2.5 0 0 1 19 8v6.5"
);
pub(crate) const CLOSE: &[u8] = glyph!("M7 7l10 10M17 7L7 17");

/// What the bar tells its app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// For [`lights::State::update`], which gives the button pressed.
    Lights(lights::Event),
    /// The window's menu is asked for: [`lights::window_menu`].
    Menu,
    /// The bar is dragged, and the window with it.
    Drag,
    /// A double-click on the bar.
    Zoom,
}

/// Leaves the line around a main window to who draws one: in the set `nevoa`
/// the compositor, and in the others `libcosmic`, as it does unless told. To
/// be called as the app starts, with its `core.window`.
pub fn own_frame(window: &mut cosmic::core::Window) {
    window.frame = !tokens::now().nevoa();
}

/// How tall the bar is, for what an app puts by it.
pub fn height() -> f32 {
    tokens::now().window.bar_h
}

/// Where the title of a bar with [`Bar::nav`] begins, in the window: at
/// `title_x`, or after arrows `arrows_w` wide in all.
pub fn title_at(title_x: f32, arrows_w: f32) -> f32 {
    let t = &tokens::now().window;
    title_x.max(t.pad_x + t.button + 2.0 * t.gap + arrows_w)
}

/// Where something `width` wide begins in the `room` a bar leaves it, to be in
/// the middle of the window and not of that room: `aside` is what the bar has
/// before it and after it. It goes to a side only as far as it has to.
pub fn centred(width: f32, room: f32, aside: [f32; 2]) -> f32 {
    let window = aside[0] + room + aside[1];
    ((window - width) / 2.0 - aside[0]).min(room - width).max(0.0)
}

/// The bar of a window: `state` is its focus and its buttons'.
pub fn bar<'a, M: Clone + 'static>(state: lights::State, palette: Palette, on: impl Fn(Event) -> M + 'a) -> Bar<'a, M> {
    Bar {
        state,
        palette,
        on: Box::new(on),
        buttons: &Light::ALL,
        maximized: false,
        title: None,
        tabs: None,
        nav: None,
        start: Vec::new(),
        end: Vec::new(),
    }
}

/// See [`bar`].
#[allow(missing_debug_implementations)]
pub struct Bar<'a, M> {
    state: lights::State,
    palette: Palette,
    on: Box<dyn Fn(Event) -> M + 'a>,
    buttons: &'a [Light],
    maximized: bool,
    title: Option<Cow<'a, str>>,
    tabs: Option<Element<'a, M>>,
    nav: Option<(Element<'a, M>, f32)>,
    start: Vec<Element<'a, M>>,
    end: Vec<Element<'a, M>>,
}

impl<'a, M: Clone + 'static> Bar<'a, M> {
    #[must_use]
    pub fn title(mut self, title: impl Into<Cow<'a, str>>) -> Self {
        self.title = Some(title.into());
        self
    }

    /// The window's tabs ([`crate::shell::tabs`]), in the place of its title.
    #[must_use]
    pub fn tabs(mut self, tabs: impl Into<Element<'a, M>>) -> Self {
        self.tabs = Some(tabs.into());
        self
    }

    /// Back and forward, always in the window's corner, by its menu. The title
    /// begins at `title_x` of the window, where the page beside a sidebar
    /// does; right after them if they get there, as with no sidebar
    /// ([`title_at`]).
    #[must_use]
    pub fn nav(mut self, arrows: impl Into<Element<'a, M>>, title_x: f32) -> Self {
        self.nav = Some((arrows.into(), title_x));
        self
    }

    /// A control before the title.
    #[must_use]
    pub fn start(mut self, control: impl Into<Element<'a, M>>) -> Self {
        self.start.push(control.into());
        self
    }

    /// A control after it, at the window's buttons.
    #[must_use]
    pub fn end(mut self, control: impl Into<Element<'a, M>>) -> Self {
        self.end.push(control.into());
        self
    }

    /// Just these buttons, for a window with no use for the others.
    #[must_use]
    pub fn buttons(mut self, buttons: &'a [Light]) -> Self {
        self.buttons = buttons;
        self
    }

    /// The window is maximized: its button restores it.
    #[must_use]
    pub fn maximized(mut self, maximized: bool) -> Self {
        self.maximized = maximized;
        self
    }

    pub fn view(mut self) -> Element<'a, M> {
        let set = tokens::now();
        let (t, p, on) = (&set.window, self.palette, self.on);
        if let Some((arrows, title_x)) = self.nav {
            let arrows = if set.nevoa() {
                // A press on one that leads nowhere is not one on the bar:
                // two of them would maximize the window.
                let arrows = cosmic::iced::widget::opaque(arrows);
                // As wide as the wider of the two: the arrows, and what is
                // left up to the title.
                let up_to = title_at(title_x, 0.0) - title_at(0.0, 0.0);
                widget::column::with_children(vec![widget::Space::new().width(up_to).into(), arrows]).into()
            } else {
                arrows
            };
            self.start.insert(0, arrows);
        }
        let (drag, zoom, menu) = (on(Event::Drag), on(Event::Zoom), on(Event::Menu));
        if !set.nevoa() {
            let controls = |of: Vec<Element<'a, M>>| -> Element<'a, M> {
                widget::row::with_children(of).spacing(tokens::header::SPACING).align_y(Alignment::Center).into()
            };
            let center = self.tabs.unwrap_or_else(|| {
                widget::container(text::emphasized(self.title.unwrap_or_default(), Style::Title3).wrapping(Wrapping::None))
                    .center_x(Length::Fill)
                    .center_y(Length::Fill)
                    .clip(true)
                    .into()
            });
            let lights = lights::only(self.buttons, self.state, p.dark, move |e| on(Event::Lights(e)));
            let menu = lights::window_menu_button(p.dark, menu);
            return crate::header_bar_framed(lights, controls(self.start), center, controls(self.end), menu, drag, zoom);
        }
        let active = self.state.active;
        let ink_of = |p: &Palette| if active { p.fg } else { p.fg_subtle };
        let ink = ink_of(&p);
        // The window's menu is over the sidebar, where there is one.
        let (side, glass) = (sidebar::beside(), sidebar::sheet(&p, active));
        let over = if side > 0.0 { sidebar::over_glass(&p, glass) } else { p };
        let mut items = vec![disc_button(MENU, "Window Menu", ink_of(&over), Veils::of(&over, None), &over, menu)];
        items.extend(self.start);
        let middle: Element<'a, M> = match (self.tabs, self.title) {
            (Some(tabs), _) => tabs,
            (None, Some(title)) => text::styled(title, Style::Title3, true)
                .wrapping(Wrapping::None)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(ink))
                .into(),
            (None, None) => widget::Space::new().into(),
        };
        // It has the room there is; the rest of it moves the window.
        items.push(widget::container(middle).width(Length::Fill).center_y(Length::Fill).clip(true).into());
        items.extend(self.end);
        let buttons = in_order(self.buttons).map(|light| {
            let (glyph, name) = match light {
                Light::Minimize => (MINIMIZE, "Minimize"),
                Light::Zoom if self.maximized => (RESTORE, "Restore"),
                Light::Zoom => (MAXIMIZE, "Maximize"),
                Light::Close => (CLOSE, "Close"),
            };
            disc_button(glyph, name, ink, Veils::of(&p, Some(light)), &p, on(Event::Lights(lights::Event::Press(light))))
        });
        items.push(widget::row::with_children(buttons.collect::<Vec<Element<'a, M>>>()).into());
        let row = widget::row::with_children(items).spacing(t.gap).height(Length::Fill).align_y(Alignment::Center);
        let bar = widget::container(row).padding([0.0, t.pad_x]).width(Length::Fill).height(t.bar_h).class(
            cosmic::style::Container::Custom(Box::new(move |_| widget::container::Style {
                text_color: Some(ink),
                icon_color: Some(ink),
                ..Default::default()
            })),
        );
        let (page, line) = (p.window.page, atop(p.control.line, p.window.page));
        let plates = move |of: Rectangle, scale: f32| bar_plates(of, scale, side, glass, page, line);
        unified::strip(Element::new(Plated { content: bar.into(), plates: Box::new(plates) }), drag, zoom)
    }
}

impl<'a, M: Clone + 'static> From<Bar<'a, M>> for Element<'a, M> {
    fn from(b: Bar<'a, M>) -> Self {
        b.view()
    }
}

/// The window's buttons from left to right, whatever the order asked: the one
/// that closes in the corner.
fn in_order(of: &[Light]) -> impl Iterator<Item = Light> + '_ {
    [Light::Minimize, Light::Zoom, Light::Close].into_iter().filter(move |l| of.contains(l))
}

/// A button's disc under the pointer and pressed, and its glyph then.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Veils {
    hover: Color,
    pressed: Color,
    /// None: as at rest.
    ink: Option<Color>,
}

impl Veils {
    fn of(p: &Palette, light: Option<Light>) -> Veils {
        let w = &p.window;
        if light == Some(Light::Close) {
            Veils { hover: w.close_hover, pressed: w.close_pressed, ink: Some(w.on_close) }
        } else {
            Veils { hover: p.control.fill_2, pressed: w.pressed, ink: None }
        }
    }

    /// Of a control whose menu is open: its glyph, its disc at rest, and the
    /// rest; as a button that is chosen.
    fn open(p: &Palette) -> (Color, Option<Color>, Veils) {
        let look = button::Look::new(button::Kind::Chosen, p);
        (look.icon, Some(look.rest[0]), Veils { hover: look.hover[0], pressed: look.pressed[0], ink: None })
    }
}

/// A control of the app's own in the bar, as the window's buttons are:
/// `glyph` is a symbolic icon, and `name` what it does, for who hears the
/// screen and in the tip under the pointer. It is on the page.
pub fn control<'a, M: Clone + 'static>(glyph: widget::icon::Handle, name: impl Into<Cow<'a, str>>, open: bool, palette: Palette, on_press: M) -> Element<'a, M> {
    let set = tokens::now();
    if !set.nevoa() {
        return crate::header_button(glyph, open, on_press);
    }
    let icon = widget::icon::icon(glyph).size(set.window.glyph.round() as u16);
    let (ink, rest, veils) = if open { Veils::open(&palette) } else { (palette.fg, None, Veils::of(&palette, None)) };
    let name = name.into();
    let button = disc(icon.into(), name.clone(), ink, rest, veils, &palette, on_press);
    if open { button } else { focus::tip(button, name, palette) }
}

fn disc_button<'a, M: Clone + 'static>(glyph: &'static [u8], name: &'static str, ink: Color, veils: Veils, p: &Palette, on_press: M) -> Element<'a, M> {
    let size = tokens::now().window.glyph;
    // Its colour is the button's, which changes under the pointer.
    let mut icon = widget::icon::from_svg_bytes(glyph);
    icon.symbolic = true;
    // The keyboard has the compositor's own for what they do.
    stop::out(disc(widget::icon::icon(icon).size(size.round() as u16).into(), name.into(), ink, None, veils, p, on_press), p)
}

fn disc<'a, M: Clone + 'static>(
    glyph: Element<'a, M>,
    name: Cow<'a, str>,
    ink: Color,
    rest: Option<Color>,
    veils: Veils,
    p: &Palette,
    on_press: M,
) -> Element<'a, M> {
    let set = tokens::now();
    let (t, p) = (&set.window, *p);
    let style = move |veil: Option<Color>, ink: Color| {
        let mut s = widget::button::Style::new();
        s.background = veil.map(Background::Color);
        s.border_radius = (t.disc / 2.0).into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        s
    };
    let over = veils.ink.unwrap_or(ink);
    let button = widget::button::custom(widget::container(glyph).center(t.disc))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest, ink)),
            disabled: Box::new(move |_| style(None, ink)),
            hovered: Box::new(move |_, _| style(Some(veils.hover), over)),
            pressed: Box::new(move |_, _| style(Some(veils.pressed), over)),
        })
        .on_press(on_press);
    let button = focus::ring(focus::called(button, name), t.disc / 2.0, &p).in_bar();
    reach(button, t.button)
}

/// `content` in the middle of a square of `size`, pressed from anywhere in it
/// and drawn as large as it is: one of these buttons where there is no bar.
pub fn reach<'a, M: 'a>(content: impl Into<Element<'a, M>>, size: f32) -> Element<'a, M> {
    Element::new(Reach { content: content.into(), size })
}

/// Whether [`page`] has a line where it meets the bar: every app's that does
/// not say, by calling [`page_unlined`].
const UNDER_BAR: bool = true;

/// The page under the bar: solid, with a line where they meet. `beside`: right
/// of a sidebar, with the line between the two. It is straight: the sidebar is
/// of one tone from the top of the window to its foot, and the rest of another.
pub fn page<'a, M: 'a>(content: impl Into<Element<'a, M>>, beside: bool, p: &Palette) -> Element<'a, M> {
    paged(content, UNDER_BAR, beside, p)
}

/// [`page`] of a piece with the bar: it begins where that ends, with no line.
pub fn page_unlined<'a, M: 'a>(content: impl Into<Element<'a, M>>, beside: bool, p: &Palette) -> Element<'a, M> {
    paged(content, false, beside, p)
}

fn paged<'a, M: 'a>(content: impl Into<Element<'a, M>>, lined: bool, beside: bool, p: &Palette) -> Element<'a, M> {
    if !tokens::now().nevoa() {
        return content.into();
    }
    // Laid on the page: on its own the line would show what is behind the window.
    let (page, line) = (p.window.page, atop(p.control.line, p.window.page));
    let content = widget::container(content)
        .padding(Padding { top: if lined { LINE } else { 0.0 }, left: if beside { LINE } else { 0.0 }, ..Padding::ZERO })
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .into();
    Element::new(Plated { content, plates: Box::new(move |of, scale| page_plates(of, scale, [lined, beside], page, line)) })
}

/// How thick the lines between the plates are.
const LINE: f32 = 1.0;

type Plate = (Rectangle, Color);

/// What is seen of `of` between two of its edges, on whole pixels at `scale`:
/// what ends at one and what begins there share it, and nothing shows between.
fn between(x: [f32; 2], y: [f32; 2], scale: f32) -> Rectangle {
    let [left, right, top, foot] = [x[0], x[1], y[0], y[1]].map(|v| on_grid(v, scale));
    Rectangle { x: left, y: top, width: right - left, height: foot - top }
}

/// [`LINE`], as many whole pixels wherever it is.
fn thick(scale: f32) -> f32 {
    on_grid(LINE, scale).max(physical_px(scale))
}

/// The page, its line under the bar if it is `lined`, and the one `beside` the
/// sidebar, from its top to its foot.
fn page_plates(of: Rectangle, scale: f32, [lined, beside]: [bool; 2], page: Color, line: Color) -> Vec<Plate> {
    let whole = between([of.x, of.x + of.width], [of.y, of.y + of.height], scale);
    let mut plates = vec![(whole, page)];
    if lined {
        plates.push((Rectangle { height: thick(scale), ..whole }, line));
    }
    if beside {
        plates.push((Rectangle { width: thick(scale), ..whole }, line));
    }
    plates
}

/// The bar's: the sidebar's `glass` over it, `side` wide, and the page's.
/// Neither is over the other: the glass is seen through.
fn bar_plates(of: Rectangle, scale: f32, side: f32, glass: Color, page: Color, line: Color) -> Vec<Plate> {
    let (y, right) = ([of.y, of.y + of.height], of.x + of.width);
    let ends = of.x + side.clamp(0.0, of.width);
    let paged = between([ends, right], y, scale);
    if side <= 0.0 {
        return vec![(paged, page)];
    }
    vec![(paged, page), (Rectangle { width: thick(scale), ..paged }, line), (between([of.x, ends], y, scale), glass)]
}

/// `content` on plates.
struct Plated<'a, M> {
    content: Element<'a, M>,
    /// Those of a place, in a scale, in the order they are drawn.
    plates: Box<dyn Fn(Rectangle, f32) -> Vec<Plate> + 'a>,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Plated<'_, M> {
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
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let Some(at) = layout.children().next() else { return };
        self.content.as_widget_mut().update(&mut tree.children[0], event, at, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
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
        use cosmic::iced::advanced::Renderer as _;
        let Some(at) = layout.children().next() else { return };
        for (bounds, color) in (self.plates)(layout.bounds(), style.scale_factor as f32) {
            renderer.fill_quad(renderer::Quad { bounds, snap: true, ..Default::default() }, Background::Color(color));
        }
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, at, cursor, viewport);
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        rectangles: &mut cosmic::iced::advanced::clipboard::DndDestinationRectangles,
    ) {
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
}

/// `content` in the middle of a square of `size`, pressed from anywhere in it.
struct Reach<'a, M> {
    content: Element<'a, M>,
    size: f32,
}

/// The pointer as the content has it: over it, wherever it is in `reach`.
fn reached(cursor: mouse::Cursor, reach: Rectangle, content: Rectangle) -> mouse::Cursor {
    if cursor.is_over(reach) { mouse::Cursor::Available(content.center()) } else { cursor }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Reach<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.size), Length::Fixed(self.size))
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, _: &layout::Limits) -> layout::Node {
        let square = Size::new(self.size, self.size);
        let node = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &layout::Limits::new(Size::ZERO, square));
        let size = node.size();
        let at = Point::new((self.size - size.width) / 2.0, (self.size - size.height) / 2.0);
        layout::Node::with_children(square, vec![node.move_to(at)])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        let Some(at) = layout.children().next() else { return };
        self.content.as_widget_mut().operate(&mut tree.children[0], at, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let Some(at) = layout.children().next() else { return };
        let cursor = reached(cursor, layout.bounds(), at.bounds());
        self.content.as_widget_mut().update(&mut tree.children[0], event, at, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let Some(at) = layout.children().next() else { return mouse::Interaction::default() };
        let cursor = reached(cursor, layout.bounds(), at.bounds());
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
        let cursor = reached(cursor, layout.bounds(), at.bounds());
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, at, cursor, viewport);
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
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::palette::{contrast, over};

    fn set(visual: &str) -> lume_tokens::Set {
        lume_tokens::live::tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set
    }

    #[test]
    fn the_bar_of_the_set_in_use_is_as_tall_as_it_says() {
        assert_eq!(set("hoje").window.bar_h, unified::STRIP_H);
        for visual in ["hoje", "nevoa"] {
            let t = set(visual).window;
            assert!(t.disc <= t.button && t.button <= t.bar_h && t.glyph <= t.disc, "{visual}");
        }
    }

    /// In the scales in use: nothing between the bar and what is under it, nor
    /// between the sidebar and the page, wherever an opening one is.
    #[test]
    fn the_bar_and_the_page_meet_on_a_whole_pixel() {
        let [glass, page, line] = [Color::BLACK, Color::WHITE, Color::TRANSPARENT];
        for (scale, thick) in [(1.0, 1), (16.0 / 15.0, 1), (1.25, 1), (4.0 / 3.0, 1), (1.5, 2), (5.0 / 3.0, 2), (2.0, 2)] {
            for side in [0.0, 0.3, 71.37, 180.0, 215.6, 232.0, 248.0] {
                let what = format!("at {scale}, {side}");
                let whole = |v: f32| {
                    let px = v * scale;
                    assert!((px - px.round()).abs() < 1e-2, "{what}: an edge at {px}");
                    px.round() as i32
                };
                let px = |r: &Rectangle| [whole(r.x), whole(r.x + r.width), whole(r.y), whole(r.y + r.height)];
                let high = 40.0;
                let bar = bar_plates(Rectangle { x: 0.0, y: 0.0, width: 900.0, height: high }, scale, side, glass, page, line);
                let under = Rectangle { x: side, y: high, width: 900.0 - side, height: 560.0 };
                let unlined = page_plates(under, scale, [false, side > 0.0], page, line);
                let under = page_plates(under, scale, [true, side > 0.0], page, line);
                // Without the line: the page from the bar's foot, and the line
                // by the sidebar from there too. With it: that one as well.
                let mut rest = under.clone();
                rest.remove(1);
                assert_eq!(unlined, rest, "{what}: with no line under the bar");
                let (paged, below) = (px(&bar[0].0), px(&under[0].0));
                assert_eq!((bar[0].1, under[0].1), (page, page));
                assert_eq!([paged[0], paged[1], paged[3]], [below[0], below[1], below[2]], "{what}: the page goes on");
                assert_eq!(px(&under[1].0), [below[0], below[1], below[2], below[2] + thick], "{what}: the line under the bar");
                if side <= 0.0 {
                    assert_eq!((bar.len(), under.len(), paged[0]), (1, 2, 0), "{what}: all of it the page's");
                    continue;
                }
                assert_eq!(bar[2].1, glass);
                assert_eq!(px(&bar[2].0), [0, paged[0], 0, paged[3]], "{what}: the glass ends where the page begins");
                let beside = [px(&bar[1].0), px(&under[2].0)].map(|r| [r[0], r[1]]);
                assert_eq!(beside, [[paged[0], paged[0] + thick]; 2], "{what}: one line from the top to the foot");
            }
        }
    }

    /// An app writes on its bar with [`sidebar::on_glass`], over the sidebar or
    /// not.
    #[test]
    fn what_is_written_for_the_glass_reads_on_the_page() {
        let set = set("nevoa");
        for (dark, alpha) in [(true, 0.5), (true, 0.7), (true, 1.0), (false, 0.5), (false, 0.7), (false, 1.0)] {
            let p = Palette::of(&set, dark, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, true);
            let gray = set.window.side_gray.get(dark) / 255.0;
            let (made, page) = (p.on_window(Color { r: gray, g: gray, b: gray, a: alpha }), p.window.page);
            let (fill, lit) = (made.control.fill, made.control.fill_2);
            // The search is on the first, a button under the pointer on the other.
            for (what, ink, on) in [("fg", made.fg, vec![Color::TRANSPARENT, fill, lit]), ("fg_subtle", made.fg_subtle, vec![Color::TRANSPARENT])] {
                for veil in on {
                    let c = contrast(ink, over(page, veil, veil.a));
                    assert!(c >= crate::palette::READS, "dark {dark} at {alpha}, {what}: {c:.2}");
                }
            }
            for (what, sign) in [("mark", made.mark()), ("ink_3", made.control.ink_3)] {
                let c = contrast(sign, page);
                assert!(c >= crate::palette::SEEN, "dark {dark} at {alpha}, {what}: {c:.2}");
            }
        }
    }

    #[test]
    fn the_title_begins_with_the_page_or_after_the_arrows() {
        let after = title_at(0.0, 62.0);
        assert_eq!(after - title_at(0.0, 0.0), 62.0);
        assert_eq!(title_at(after + 100.0, 62.0), after + 100.0);
        assert_eq!(title_at(after - 1.0, 62.0), after);
    }

    #[test]
    fn a_button_is_pressed_from_anywhere_in_its_square() {
        let reach = Rectangle { x: 100.0, y: 0.0, width: 40.0, height: 40.0 };
        let content = Rectangle { x: 107.0, y: 7.0, width: 26.0, height: 26.0 };
        for corner in [Point::new(100.5, 0.5), Point::new(139.0, 39.0), Point::new(120.0, 20.0)] {
            assert!(reached(mouse::Cursor::Available(corner), reach, content).is_over(content), "{corner:?}");
        }
        for out in [Point::new(99.0, 20.0), Point::new(120.0, 41.0)] {
            assert!(!reached(mouse::Cursor::Available(out), reach, content).is_over(content), "{out:?}");
        }
        assert!(!reached(mouse::Cursor::Unavailable, reach, content).is_over(content));
    }

    #[test]
    fn the_one_that_closes_is_in_the_corner() {
        assert_eq!(in_order(&Light::ALL).collect::<Vec<_>>(), [Light::Minimize, Light::Zoom, Light::Close]);
        assert_eq!(in_order(&[Light::Close]).collect::<Vec<_>>(), [Light::Close]);
    }

    #[test]
    fn every_glyph_is_seen_on_its_disc() {
        let set = set("nevoa");
        for dark in [true, false] {
            let p = Palette::of(&set, dark, Color::from_rgb8(0x32, 0x75, 0xF0), 1.0, false);
            let bar = p.window.page;
            assert_eq!(bar.a, 1.0);
            for light in [None, Some(Light::Minimize), Some(Light::Close)] {
                let v = Veils::of(&p, light);
                for veil in [v.hover, v.pressed] {
                    for ink in [p.fg, p.fg_subtle] {
                        let (ink, under) = (v.ink.unwrap_or(ink), over(bar, veil, veil.a));
                        assert!(contrast(ink, under) >= 3.0, "dark {dark} {light:?}: {:.2}", contrast(ink, under));
                    }
                }
            }
            // One whose menu is open: a sign, in any accent.
            for accent in [Color::from_rgb8(0x00, 0x6E, 0xCE), Color::from_rgb8(0xFF, 0xD6, 0x0A), Color::from_rgb8(0x22, 0x22, 0x22)] {
                let p = Palette::of(&set, dark, accent, 1.0, false);
                let (ink, rest, v) = Veils::open(&p);
                for plate in [rest.unwrap(), v.hover, v.pressed] {
                    let under = over(bar, plate, plate.a);
                    assert!(contrast(ink, under) >= 3.0, "dark {dark} {accent:?}: {:.2}", contrast(ink, under));
                }
            }
            let (close, rest) = (Veils::of(&p, Some(Light::Close)), Veils::of(&p, None));
            assert!(close.hover != rest.hover && close.pressed != close.hover);
        }
    }
}
