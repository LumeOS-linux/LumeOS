//! A window's frame, for the windows the compositor leaves to the app: the
//! bar along its top, with the window's menu and buttons, and the page under
//! it. The values are `[window]` and the palette's `window`; in the set
//! `hoje` the bar is [`crate::header_bar_framed`], with the lights.
//!
//! The four round buttons are in one place in every window, ours and those the
//! compositor makes the bar of: their centres `bar_h / 2` from the top. The bar
//! is of the page, and one with controls (`bar_h_tools`) is taller only under
//! them. [`framed`] puts a window together: the bar, the page and a sidebar,
//! which goes to the top of the window, under the bar's beginning.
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

/// How tall a bar with controls or tabs is, for what an app puts by it.
pub fn height() -> f32 {
    tokens::now().window.bar_h_tools
}

/// The same of one with a title and no more.
pub fn plain_height() -> f32 {
    tokens::now().window.bar_h
}

/// The bar of a window: `state` is its focus and its buttons'.
pub fn bar<'a, M: Clone + 'static>(state: lights::State, palette: Palette, on: impl Fn(Event) -> M + 'a) -> Bar<'a, M> {
    Bar {
        state,
        palette,
        on: Box::new(on),
        buttons: &Light::ALL,
        maximized: false,
        over: None,
        inset: tokens::now().window.title_x,
        title: None,
        tabs: None,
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
    /// Laid on the plates of [`framed`], with a sidebar this wide or none.
    over: Option<f32>,
    inset: f32,
    title: Option<Cow<'a, str>>,
    tabs: Option<Element<'a, M>>,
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

    /// Where the title begins past the sidebar: where the page's words do.
    #[must_use]
    pub fn inset(mut self, x: f32) -> Self {
        self.inset = x;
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

    /// How high it is in `nevoa`: with controls or tabs, taller.
    fn high(&self) -> f32 {
        let t = &tokens::now().window;
        if self.tabs.is_some() || !self.start.is_empty() || !self.end.is_empty() { t.bar_h_tools } else { t.bar_h }
    }

    /// On its own, over what the app draws under it. A window is better put
    /// together by [`framed`].
    pub fn view(self) -> Element<'a, M> {
        let set = tokens::now();
        let high = self.high();
        let (t, p, on) = (&set.window, self.palette, self.on);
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
        let ink = if active { p.fg } else { p.fg_subtle };
        // The sidebar's part of the bar, and what is written on it.
        let side = self.over.unwrap_or(0.0);
        let over = if side > 0.0 { sidebar::over_glass(&p, sidebar::sheet(&p, active)) } else { p };
        let row = |of: Vec<Element<'a, M>>| widget::row::with_children(of).spacing(t.gap).height(t.bar_h).align_y(Alignment::Center);

        let mut lead = vec![frame_button(MENU, "Window Menu", End::Left, &over, active, None, menu)];
        lead.extend(self.start);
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
        let middle = widget::container(middle).width(Length::Fill).center_y(Length::Fill).clip(true);
        let of: Vec<Light> = in_order(self.buttons).collect();
        let last = of.len().saturating_sub(1);
        let buttons = of.iter().enumerate().map(|(i, &light)| {
            let (glyph, name) = match light {
                Light::Minimize => (MINIMIZE, "Minimize"),
                Light::Zoom if self.maximized => (RESTORE, "Restore"),
                Light::Zoom => (MAXIMIZE, "Maximize"),
                Light::Close => (CLOSE, "Close"),
            };
            let end = if i == last { End::Right } else { End::None };
            frame_button(glyph, name, end, &p, active, Some(light), on(Event::Lights(lights::Event::Press(light))))
        });
        let buttons = widget::row::with_children(buttons.collect::<Vec<Element<'a, M>>>()).into();
        let mut rest = vec![middle.into()];
        rest.extend(self.end);
        rest.push(buttons);

        let on = |content: Element<'a, M>, plate: Option<Color>, ink: Color| {
            widget::container(content).height(high).clip(true).class(cosmic::style::Container::Custom(Box::new(move |_| {
                widget::container::Style {
                    background: plate.map(Background::Color),
                    text_color: Some(ink),
                    icon_color: Some(ink),
                    ..Default::default()
                }
            })))
        };
        let bar: Element<'a, M> = if side > 0.0 {
            let title_x = self.inset.max(t.title_min_x - side);
            let rest = row(rest).padding(Padding { left: title_x, ..Padding::ZERO });
            let lead = on(row(lead).into(), None, if active { over.fg } else { over.fg_subtle }).width(side);
            widget::row::with_children(vec![lead.into(), on(rest.into(), None, ink).width(Length::Fill).into()]).into()
        } else {
            lead.extend(rest);
            // Under [`framed`] the page's plate is there.
            let plate = self.over.is_none().then_some(p.window.page);
            on(row(lead).into(), plate, ink).width(Length::Fill).into()
        };
        unified::strip(bar, drag, zoom)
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

/// The end of the bar a button is at: it is pressed from the window's edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum End {
    Left,
    Right,
    None,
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
            Veils { hover: w.disc_hover, pressed: w.disc_pressed, ink: None }
        }
    }

    /// Of a control whose menu is open: its glyph, its disc at rest, and the
    /// rest; as a button that is chosen.
    fn open(p: &Palette) -> (Color, Option<Color>, Veils) {
        let look = button::Look::new(button::Kind::Chosen, p);
        (look.icon, Some(look.rest[0]), Veils { hover: look.hover[0], pressed: look.pressed[0], ink: None })
    }
}

/// A control of the app's own in the bar: `glyph` is a symbolic icon, and
/// `name` what it does, for who hears the screen and in the tip under the
/// pointer. `palette` is that of what it is on: [`sidebar::on_glass`] over a
/// sidebar.
pub fn control<'a, M: Clone + 'static>(glyph: widget::icon::Handle, name: impl Into<Cow<'a, str>>, open: bool, palette: Palette, on_press: M) -> Element<'a, M> {
    let set = tokens::now();
    let shape = Shape { reach: Size::new(set.control.height, set.control.height), plate: set.control.height, radius: set.control.radius, at: None };
    glyph_button(glyph, set.window.tool_glyph, name.into(), open, palette, shape, on_press)
}

/// A button like the window's where there is no bar: round, and pressed from
/// farther.
pub fn apart<'a, M: Clone + 'static>(glyph: widget::icon::Handle, name: impl Into<Cow<'a, str>>, palette: Palette, on_press: M) -> Element<'a, M> {
    let t = &tokens::now().window;
    let shape = Shape { reach: Size::new(t.apart, t.apart), plate: t.apart_disc, radius: t.apart_disc / 2.0, at: None };
    glyph_button(glyph, t.apart_glyph, name.into(), false, palette, shape, on_press)
}

fn glyph_button<'a, M: Clone + 'static>(
    glyph: widget::icon::Handle,
    size: f32,
    name: Cow<'a, str>,
    open: bool,
    palette: Palette,
    shape: Shape,
    on_press: M,
) -> Element<'a, M> {
    if !tokens::now().nevoa() {
        return crate::header_button(glyph, open, on_press);
    }
    let icon = widget::icon::icon(glyph).size(size.round() as u16);
    let own = Veils { hover: palette.control.fill_2, pressed: palette.window.pressed, ink: None };
    let (ink, rest, veils) = if open { Veils::open(&palette) } else { (palette.fg, None, own) };
    let button = disc(icon.into(), name.clone(), ink, rest, veils, &palette, shape, on_press);
    if open { button } else { focus::tip(button, name, palette) }
}

/// One of the four: `p` is the palette of what it is on.
fn frame_button<'a, M: Clone + 'static>(
    glyph: &'static [u8],
    name: &'static str,
    end: End,
    p: &Palette,
    active: bool,
    light: Option<Light>,
    on_press: M,
) -> Element<'a, M> {
    let t = &tokens::now().window;
    // Its colour is the button's, which changes under the pointer.
    let mut icon = widget::icon::from_svg_bytes(glyph);
    icon.symbolic = true;
    let icon = widget::icon::icon(icon).size(t.glyph.round() as u16);
    let (ink, rest) = if active { (p.fg, p.window.disc) } else { (p.fg_subtle, p.window.disc_off) };
    let shape = Shape { plate: t.disc, radius: t.disc / 2.0, ..target(t, end) };
    // The keyboard has the compositor's own for what they do.
    stop::out(disc(icon.into(), name.into(), ink, Some(rest), Veils::of(p, light), p, shape, on_press), p)
}

/// Where one of the four is pressed, and where in it its middle is.
fn target(t: &lume_tokens::set::Window, end: End) -> Shape {
    let (left, right) = match end {
        End::Left => (t.pad_x, 0.0),
        End::Right => (0.0, t.pad_x),
        End::None => (0.0, 0.0),
    };
    let reach = Size::new(left + t.button + right, t.bar_h);
    Shape { reach, plate: 0.0, radius: 0.0, at: Some(Point::new(left + t.button / 2.0, t.bar_h / 2.0)) }
}

/// Where a button is pressed, and what is seen of it: its middle is `at`, or
/// that of `reach`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shape {
    reach: Size,
    plate: f32,
    radius: f32,
    at: Option<Point>,
}

fn disc<'a, M: Clone + 'static>(
    glyph: Element<'a, M>,
    name: Cow<'a, str>,
    ink: Color,
    rest: Option<Color>,
    veils: Veils,
    p: &Palette,
    shape: Shape,
    on_press: M,
) -> Element<'a, M> {
    let (p, radius) = (*p, shape.radius);
    let style = move |veil: Option<Color>, ink: Color| {
        let mut s = widget::button::Style::new();
        s.background = veil.map(Background::Color);
        s.border_radius = radius.into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        s
    };
    let over = veils.ink.unwrap_or(ink);
    let button = widget::button::custom(widget::container(glyph).center(shape.plate))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest, ink)),
            disabled: Box::new(move |_| style(None, ink)),
            hovered: Box::new(move |_, _| style(Some(veils.hover), over)),
            pressed: Box::new(move |_, _| style(Some(veils.pressed), over)),
        })
        .on_press(on_press);
    let button = focus::ring(focus::called(button, name), radius, &p).in_bar();
    Element::new(Reach { content: button.into(), size: shape.reach, at: shape.at })
}

/// `content` in the middle of a square of `size`, pressed from anywhere in it
/// and drawn as large as it is.
pub fn reach<'a, M: 'a>(content: impl Into<Element<'a, M>>, size: f32) -> Element<'a, M> {
    Element::new(Reach { content: content.into(), size: Size::new(size, size), at: None })
}

/// The page under the bar: solid, with a line where they meet. `beside`: right
/// of a sidebar, with the line between the two.
pub fn page<'a, M: 'a>(content: impl Into<Element<'a, M>>, beside: bool, p: &Palette) -> Element<'a, M> {
    if !tokens::now().nevoa() {
        return content.into();
    }
    // Laid on the page: on its own it would show what is behind the window.
    let (page, line) = (p.window.page, atop(p.control.line, p.window.page));
    let filled = |content: Element<'a, M>, color: Color| {
        widget::container(content).width(Length::Fill).height(Length::Fill).class(cosmic::style::Container::Custom(Box::new(move |_| {
            widget::container::Style { background: Some(Background::Color(color)), ..Default::default() }
        })))
    };
    // The line is the plate under the page, seen above it and at its left.
    let inside = filled(content.into(), page).clip(true);
    filled(inside.into(), line).padding(Padding { top: 1.0, left: if beside { 1.0 } else { 0.0 }, ..Padding::ZERO }).into()
}

/// A window: `bar` along its top, `page` under it and, where there is one, the
/// sidebar and how wide it is, which has to be what it was declared as
/// ([`sidebar::declare`]).
///
/// In `nevoa` all of them are laid on two plates, the sidebar's from the top of
/// the window to its foot and the page's beside it, which end on a whole pixel
/// in any scale, and in the same one: nothing shows between them. So neither
/// the sidebar nor the page draws a ground of its own.
///
/// What is put at the [`Bar::start`] is on the sidebar's glass, and takes
/// [`sidebar::on_glass`]; the rest of the bar is on the page.
pub fn framed<'a, M: Clone + 'static>(
    mut bar: Bar<'a, M>,
    side: Option<(f32, Element<'a, M>)>,
    page: impl Into<Element<'a, M>>,
) -> Element<'a, M> {
    let nevoa = tokens::now().nevoa();
    let width = side.as_ref().map_or(0.0, |(width, _)| width.max(0.0));
    let (p, high, active) = (bar.palette, bar.high(), bar.state.active);
    if nevoa {
        bar.over = Some(width);
    }
    // The lines are the plates', seen over the page and at its left.
    let line = if nevoa { LINE } else { 0.0 };
    let page = widget::container(page)
        .padding(Padding { top: line, left: if side.is_some() { line } else { 0.0 }, ..Padding::ZERO })
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true);
    let under: Element<'a, M> = match side {
        Some((_, side)) => {
            let side = widget::container(side).width(width).height(Length::Fill).clip(true);
            widget::row::with_children(vec![side.into(), page.into()]).height(Length::Fill).into()
        }
        None => page.into(),
    };
    let content = widget::column::with_children(vec![bar.view(), under]).width(Length::Fill).height(Length::Fill).into();
    if !nevoa {
        return content;
    }
    let page = p.window.page;
    Element::new(Framed { content, side: width, high, glass: sidebar::sheet(&p, active), page, line: atop(p.control.line, page) })
}

/// How thick the lines between the plates are.
const LINE: f32 = 1.0;

/// `content` on the plates of [`framed`].
struct Framed<'a, M> {
    content: Element<'a, M>,
    side: f32,
    high: f32,
    glass: Color,
    page: Color,
    line: Color,
}

impl<M> Framed<'_, M> {
    /// What is under a window at `of`, in the order it is drawn: no two of the
    /// solid ones and the glass are one over the other.
    fn plates(&self, of: Rectangle) -> Vec<(Rectangle, Color)> {
        let side = self.side.min(of.width);
        let page = Rectangle { x: of.x + side, width: of.width - side, ..of };
        let mut plates = vec![(page, self.page), (Rectangle { y: of.y + self.high, height: LINE, ..page }, self.line)];
        if side > 0.0 {
            plates.push((Rectangle { width: side, ..of }, self.glass));
            plates.push((Rectangle { width: LINE, ..page }, self.line));
        }
        plates
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Framed<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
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
        for (bounds, color) in self.plates(layout.bounds()) {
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

/// `content` with its middle `at`, or in that of `size`, pressed from anywhere
/// in it.
struct Reach<'a, M> {
    content: Element<'a, M>,
    size: Size,
    at: Option<Point>,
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
        Size::new(Length::Fixed(self.size.width), Length::Fixed(self.size.height))
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, _: &layout::Limits) -> layout::Node {
        let node = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &layout::Limits::new(Size::ZERO, self.size));
        let size = node.size();
        let middle = self.at.unwrap_or(Point::new(self.size.width / 2.0, self.size.height / 2.0));
        let at = Point::new(middle.x - size.width / 2.0, middle.y - size.height / 2.0);
        layout::Node::with_children(self.size, vec![node.move_to(at)])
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
            assert!(t.bar_h <= t.bar_h_tools && t.apart_disc <= t.apart, "{visual}");
        }
    }

    /// The compositor's bar has them there too.
    #[test]
    fn the_four_buttons_are_where_they_are_in_every_window() {
        let set = set("nevoa");
        let t = &set.window;
        let (menu, zoom, close) = (target(t, End::Left), target(t, End::None), target(t, End::Right));
        assert_eq!((menu.reach, menu.at), (Size::new(33.0, 34.0), Some(Point::new(17.0, 17.0))));
        let from_right = |before: f32, s: Shape| before + s.reach.width - s.at.unwrap().x;
        assert_eq!(from_right(0.0, close), 17.0);
        assert_eq!(from_right(close.reach.width, zoom), 49.0);
        assert_eq!(from_right(close.reach.width + zoom.reach.width, zoom), 81.0);
        // Two arrows, and the title after them.
        let arrows = menu.reach.width + t.gap;
        assert_eq!((arrows, arrows + 2.0 * set.control.height + 2.0 + t.gap), (41.0, t.title_min_x));
        // A control as tall as the bar's middle allows, whole in the bar.
        let (over, under) = (t.bar_h / 2.0 - set.control.height / 2.0, t.bar_h / 2.0 + set.control.height / 2.0);
        assert!(over >= 2.0 && under + 4.0 <= t.bar_h_tools);
    }

    /// In the scales in use every point of the window is of one plate, and the
    /// edges are those the compositor gives the bar of any other window.
    #[test]
    fn the_plates_meet_on_a_whole_pixel() {
        // As the shader snaps an edge.
        let edge = |v: f32, scale: f32| (v * scale + 0.001).round_ties_even() as i32;
        let [glass, page, line] = [Color::BLACK, Color::WHITE, Color::TRANSPARENT];
        for (scale, plain, tools) in [(1.0, 34, 36), (1.0667, 36, 38), (1.25, 43, 45), (4.0 / 3.0, 45, 48), (1.5, 51, 54)] {
            assert_eq!((edge(34.0, scale), edge(36.0, scale)), (plain, tools), "at {scale}");
            for side in [0.0, 215.6, 248.0] {
                let content = widget::Space::new().into();
                let of: Framed<'_, ()> = Framed { content, side, high: 36.0, glass, page, line };
                let plates = of.plates(Rectangle::new(Point::ORIGIN, Size::new(900.0, 600.0)));
                let whole = |r: Rectangle| [edge(r.x, scale), edge(r.x + r.width, scale), edge(r.y, scale), edge(r.y + r.height, scale)];
                let on = |color: Color| plates.iter().filter(|(_, c)| *c == color).map(|(r, _)| whole(*r)).collect::<Vec<_>>();
                let ([paged], lines) = (&on(page)[..], on(line)) else { panic!() };
                assert_eq!(lines[0][2], tools, "the bar ends there");
                assert!(lines.iter().all(|l| l[0] == paged[0]), "the lines begin with the page");
                match &on(glass)[..] {
                    [] => assert_eq!((side, paged[0]), (0.0, 0)),
                    [column] => assert_eq!((column[1], column[2..].to_vec()), (paged[0], paged[2..].to_vec()), "at {scale}: from the top to the foot"),
                    _ => panic!("one column"),
                }
            }
        }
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
            for (rest, ink) in [(p.window.disc, p.fg), (p.window.disc_off, p.fg_subtle)] {
                assert!(contrast(ink, over(bar, rest, rest.a)) >= 4.5, "dark {dark}, at rest");
            }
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
