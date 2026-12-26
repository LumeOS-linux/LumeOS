//! A window's frame, for the windows the compositor leaves to the app: the
//! bar along its top, with the window's buttons, and the page under it. The
//! values are `[window]` and the palette's `window`; in the set `hoje` the bar is [`crate::header_bar_framed`], with the lights.
//!
//! In `nevoa` a sidebar is of one tone from the top of the window to its foot,
//! under the beginning of the bar, and the rest of the bar is of the page. The
//! bar knows how wide it is from [`sidebar::declare`].
//!
//! The window's buttons are in one place in every window, ours and those the
//! compositor makes the bar of: their centres [`buttons_y`] from the top. A bar
//! with controls of the app's is taller (`bar_h_tools`), for there to be as much
//! over them as under: they and the title are in its middle.
//!
//! ```ignore
//! window::bar(self.lights, palette, Message::Frame).title("Calculator").end(history).view()
//! // Message::Frame(e): window::Event::Lights goes to `self.lights.update`,
//! // as the lights' own; Menu is [`menu`]; Drag and Zoom are `window::drag`
//! // and `window::toggle_maximize`.
//! ```

use std::borrow::Cow;
use std::cell::Cell;
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::Mutex;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay, renderer, svg};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Length, Padding, Point, Rectangle, Size, Vector};
use cosmic::widget;
use lume_tokens::dots::{Dot, Sign};

use crate::frame::{on_grid, physical_px};
use crate::lights::{self, Light};
use crate::palette::{Palette, atop};
use crate::shell::hold::hold;
use crate::shell::{button, focus, stop};
use crate::text::{self, Style};
use crate::{sidebar, tokens, unified};

macro_rules! glyph {
    ($view:literal, $width:literal, $path:literal) => {
        concat!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox=""##,
            $view,
            r#""><path fill="none" stroke="currentColor" stroke-width=""#,
            $width,
            r#"" stroke-linecap="round" stroke-linejoin="round" d=""#,
            $path,
            r#""/></svg>"#
        )
        .as_bytes()
    };
}

/// The × of what is not a window, and is always seen.
pub(crate) const CLOSE: &[u8] = glyph!("0 0 24 24", "2", "M7 7l10 10M17 7L7 17");

/// What the bar tells its app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// For [`lights::State::update`], which gives the button pressed.
    Lights(lights::Event),
    /// The window's menu is asked for, by a right press on the button that
    /// maximizes or a finger held there: [`menu`].
    Menu,
    /// The bar is dragged, and the window with it.
    Drag,
    /// A double-click on the bar.
    Zoom,
}

/// The menu of the window `of`, under the pointer. In `nevoa` the window asks
/// for its own, while the button is down: the compositor gives a window the
/// keyboard as the button goes up, and [`lights::window_menu`] is of the one
/// that has it by then.
pub fn menu<M: Send + 'static>(of: Option<cosmic::iced::window::Id>) -> cosmic::iced::Task<M> {
    match of {
        Some(id) if tokens::now().nevoa() && lights::on_lume_comp() => cosmic::iced::window::show_system_menu(id),
        _ => {
            lights::window_menu();
            cosmic::iced::Task::none()
        }
    }
}

/// Leaves the line around a main window to who draws one: in the set `nevoa`
/// the compositor, and in the others `libcosmic`, as it does unless told. To
/// be called as the app starts, with its `core.window`.
pub fn own_frame(window: &mut cosmic::core::Window) {
    window.frame = !tokens::now().nevoa();
}

/// How tall a bar with controls of the app's is, for what an app puts by it:
/// they and the title are in its middle.
pub fn height() -> f32 {
    tokens::now().window.bar_h_tools
}

/// How tall a control of the app's is there.
pub fn tool_h() -> f32 {
    tokens::now().window.tool_h
}

/// From the top of the window to the middle of its three buttons, the same in
/// every window, however tall its bar is. Whatever places them asks here.
pub fn buttons_y() -> f32 {
    buttons_y_of(&tokens::now().window)
}

fn buttons_y_of(t: &lume_tokens::set::Window) -> f32 {
    t.bar_h / 2.0
}

/// What the window's three buttons have of the bar, from its right end.
pub fn buttons_w() -> f32 {
    let t = &tokens::now().window;
    t.button_end + 3.0 * t.button
}

/// Where the first control of the page's side of the bar begins in the window:
/// the same way into the page, beside a sidebar or without one.
pub fn lead_at() -> f32 {
    sidebar::beside() + tokens::now().window.lead_x
}

/// Where the title of a bar with [`Bar::nav`] begins in the window: right after
/// its arrows, `arrows_w` wide in all.
pub fn title_at(arrows_w: f32) -> f32 {
    lead_at() + arrows_w + tokens::now().window.lead_gap
}

/// What a title is to have after it besides the bar's own gap, so that one too
/// long is cut `title_end` from what follows: for one given by [`Bar::tabs`].
pub fn title_room() -> Padding {
    let t = &tokens::now().window;
    Padding { right: (t.title_end - t.gap).max(0.0), ..Padding::ZERO }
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
        plain: false,
        title: None,
        tabs: None,
        side: None,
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
    plain: bool,
    title: Option<Cow<'a, str>>,
    tabs: Option<Element<'a, M>>,
    side: Option<Element<'a, M>>,
    nav: Option<Element<'a, M>>,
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

    /// The first thing of the sidebar, over it and as wide, on the line of the
    /// title. Where it takes no press it is the bar, which moves the window.
    #[must_use]
    pub fn side(mut self, first: impl Into<Element<'a, M>>) -> Self {
        self.side = Some(first.into());
        self
    }

    /// Back and forward, or whatever control the page's side of the bar begins
    /// with ([`lead_at`]), and the title right after ([`title_at`]).
    #[must_use]
    pub fn nav(mut self, arrows: impl Into<Element<'a, M>>) -> Self {
        self.nav = Some(arrows.into());
        self
    }

    /// A control before the title, on the page's side.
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

    /// With no control of the app's in it: as tall as the compositor's own.
    #[must_use]
    pub fn plain(mut self) -> Self {
        self.plain = true;
        self
    }

    pub fn view(mut self) -> Element<'a, M> {
        let set = tokens::now();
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
            self.start.splice(0..0, self.nav);
            return crate::header_bar_framed(lights, controls(self.start), center, controls(self.end), menu, drag, zoom);
        }
        let active = self.state.active;
        let ink = if active { p.fg } else { p.fg_subtle };
        let (side, glass) = (sidebar::beside(), sidebar::sheet(&p, active));
        let high = if self.plain { t.bar_h } else { t.bar_h_tools };
        let mut items = self.start;
        let middle: Element<'a, M> = match (self.tabs, self.title) {
            (Some(tabs), _) => tabs,
            (None, Some(title)) => widget::container(text::styled(title, Style::Title3, true)
                .wrapping(Wrapping::None)
                .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                .class(cosmic::style::Text::Color(ink)))
                .padding(Padding { left: if self.nav.is_none() && items.is_empty() { t.title_x - t.pad_x } else { 0.0 }, ..title_room() })
                .into(),
            (None, None) => widget::Space::new().into(),
        };
        // It has the room there is; the rest of it moves the window.
        let mut middle: Element<'a, M> = widget::container(middle).width(Length::Fill).center_y(Length::Fill).clip(true).into();
        if let Some(arrows) = self.nav {
            // A press on one that leads nowhere is not one on the bar: two of
            // them would maximize the window.
            let arrows = widget::container(cosmic::iced::widget::opaque(arrows)).padding(Padding { left: t.lead_x - t.pad_x, ..Padding::ZERO });
            middle = widget::row::with_children(vec![arrows.into(), middle]).spacing(t.lead_gap).width(Length::Fill).align_y(Alignment::Center).into();
        }
        items.push(middle);
        items.extend(self.end);
        let buttons = in_order(self.buttons).map(|light| {
            let (sign, name) = match light {
                Light::Minimize => (Sign::Minimize, "Minimize"),
                Light::Zoom if self.maximized => (Sign::Restore, "Restore"),
                Light::Zoom => (Sign::Maximize, "Maximize"),
                Light::Close => (Sign::Close, "Close"),
            };
            // The corner of the screen closes a maximized window.
            let edge = if self.maximized && light == Light::Close { t.button_end } else { 0.0 };
            let button = frame_button(sign, name, active, Shape::of_window(t, edge), &p, on(Event::Lights(lights::Event::Press(light))));
            if light != Light::Zoom {
                return button;
            }
            let button = focus::tip_more(button, name, "Right-click for more", p);
            // As a menu's: when the button goes down, wherever it comes up.
            hold(widget::mouse_area(button).on_right_press(menu.clone()), menu.clone())
        });
        let buttons = widget::row::with_children(buttons.collect::<Vec<Element<'a, M>>>());
        // At the top, however tall the bar is.
        let buttons: Element<'a, M> = widget::container(buttons).height(Length::Fill).into();
        // All the rest is what fills, so it is they that are given their room first.
        let rest = widget::row::with_children(items).spacing(t.gap).height(Length::Fill).align_y(Alignment::Center);
        let rest = widget::container(rest).width(Length::Fill).height(Length::Fill).clip(true);
        let row = widget::row::with_children(vec![rest.into(), buttons]).spacing(t.gap).height(Length::Fill).align_y(Alignment::Center);
        let right = if self.maximized && self.buttons.contains(&Light::Close) { 0.0 } else { t.button_end };
        let row = widget::container(row).padding(Padding { left: t.pad_x, right, ..Padding::ZERO }).width(Length::Fill);
        let first = widget::container(self.side.unwrap_or_else(|| widget::Space::new().into())).width(side).center_y(Length::Fill).clip(true);
        let row = widget::row::with_children(vec![first.into(), row.into()]).height(high);
        let bar = widget::container(row).width(Length::Fill).height(high).class(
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

/// The plate of a control under the pointer and pressed.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Veils {
    hover: Color,
    pressed: Color,
}

impl Veils {
    /// Of a control of the app's own.
    fn own(p: &Palette) -> Veils {
        Veils { hover: p.control.fill_2, pressed: p.window.pressed }
    }

    /// Of a control whose menu is open: its glyph, its disc at rest, and the
    /// rest; as a button that is chosen.
    fn open(p: &Palette) -> (Color, Option<Color>, Veils) {
        let look = button::Look::new(button::Kind::Chosen, p);
        (look.icon, Some(look.rest[0]), Veils { hover: look.hover[0], pressed: look.pressed[0] })
    }
}

/// A control of the app's own in the bar, as tall as they are there: `glyph`
/// is a symbolic icon, and `name` what it does, for who hears the screen and in
/// the tip under the pointer. It is on the page.
pub fn control<'a, M: Clone + 'static>(glyph: widget::icon::Handle, name: impl Into<Cow<'a, str>>, open: bool, palette: Palette, on_press: M) -> Element<'a, M> {
    let set = tokens::now();
    let size = Size::new(set.control.height, set.window.tool_h);
    let shape = Shape { reach: size, at: None, plate: size, radius: set.control.radius_small };
    glyph_button(glyph, set.window.tool_glyph, name.into(), open, palette, shape, on_press)
}

/// A button like the window's where there is no bar: round, and pressed from
/// farther.
pub fn apart<'a, M: Clone + 'static>(glyph: widget::icon::Handle, name: impl Into<Cow<'a, str>>, palette: Palette, on_press: M) -> Element<'a, M> {
    let t = &tokens::now().window;
    let shape = Shape { reach: Size::new(t.apart, t.apart), at: None, plate: Size::new(t.apart_disc, t.apart_disc), radius: t.apart_disc / 2.0 };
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
    let (ink, rest, veils) = if open { Veils::open(&palette) } else { (palette.fg, None, Veils::own(&palette)) };
    let button = disc(icon.into(), name.clone(), ink, rest, veils, &palette, shape, on_press);
    if open { button } else { focus::tip(button, name, palette) }
}

/// The dot of one of the window's own and its sign: at rest, under the pointer
/// and pressed. In a window without the focus (`active`) it is the one that is
/// pointed at that has its colours.
fn colours(p: &Palette, sign: Sign, active: bool) -> [(Color, Color); 3] {
    let w = &p.window;
    let rest = if active { (w.button, w.on_button) } else { (w.button_off, w.on_button_off) };
    let (over, held) = if sign == Sign::Close { (w.button_close_over, w.button_close_held) } else { (w.button_over, w.button_held) };
    [rest, (over, w.on_button), (held, w.on_button)]
}

/// One of the window's own: a dot and what it does, always written on it.
fn frame_button<'a, M: Clone + 'static>(sign: Sign, name: &'static str, active: bool, shape: Shape, p: &Palette, on_press: M) -> Element<'a, M> {
    let [rest, over, held] = colours(p, sign, active);
    // Told by the button as it is drawn, right before the dot is.
    let look = Rc::new(Cell::new(rest));
    let told = |of: (Color, Color)| {
        let look = look.clone();
        move || {
            look.set(of);
            widget::button::Style { border_radius: shape.radius.into(), ..widget::button::Style::new() }
        }
    };
    let (rest, over, held) = (told(rest), told(over), told(held));
    let button = widget::button::custom(widget::Space::new().width(shape.plate.width).height(shape.plate.height))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| rest()),
            disabled: Box::new(move |_| widget::button::Style::new()),
            hovered: Box::new(move |_, _| over()),
            pressed: Box::new(move |_, _| held()),
        })
        .on_press(on_press);
    let button = focus::ring(focus::called(button, name.into()), shape.radius, p).in_bar();
    // The keyboard has the compositor's own for what they do.
    stop::out(Element::new(Reach { content: button.into(), size: shape.reach, at: shape.at, dot: Some((sign, look)) }), p)
}

/// What a dot is of, for the documents that are kept: a sign or, without one,
/// the disc.
type Part = (Option<Sign>, Dot);

/// `of` ([`lume_tokens::dots`]) as an image to be drawn on as many pixels as it
/// has. One path has all of them that have the same share.
fn document(of: &[f32], side: usize) -> svg::Handle {
    let mut paths: Vec<(f32, String)> = Vec::new();
    for (at, share) in of.iter().enumerate().filter(|(_, share)| **share > 0.0) {
        let i = paths.iter().position(|(of, _)| of == share).unwrap_or_else(|| {
            paths.push((*share, String::new()));
            paths.len() - 1
        });
        let _ = write!(paths[i].1, "M{} {}h1v1h-1z", at % side, at / side);
    }
    let mut document = format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{side}" height="{side}" shape-rendering="crispEdges">"#);
    for (share, path) in paths {
        let _ = write!(document, r#"<path fill-opacity="{share}" d="{path}"/>"#);
    }
    svg::Handle::from_memory((document + "</svg>").into_bytes())
}

/// The same, made once for each scale: the last ones are kept.
fn part(sign: Option<Sign>, dot: Dot) -> svg::Handle {
    static KEPT: Mutex<Vec<(Part, svg::Handle)>> = Mutex::new(Vec::new());
    let mut kept = KEPT.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((_, made)) = kept.iter().find(|(of, _)| *of == (sign, dot)) {
        return made.clone();
    }
    let made = document(&sign.map_or_else(|| dot.disc(), |sign| dot.sign(sign)), dot.side);
    if kept.len() == 40 {
        kept.remove(0);
    }
    kept.push(((sign, dot), made.clone()));
    made
}

/// Where the image of `dot` goes, for its middle to be the nearest to `middle`
/// that whole pixels have.
fn dot_at(middle: Point, dot: &Dot, scale: f64) -> Rectangle {
    // The renderers cut or round to a pixel: a bit past where it begins, and as
    // wide as it is, both do the same.
    const BIT: f64 = 0.005;
    let points = |pixels: f64| (pixels / scale) as f32;
    let at = |v: f32| points(dot.begins(f64::from(v) * scale) + BIT);
    let side = points(dot.side as f64 + BIT);
    Rectangle { x: at(middle.x), y: at(middle.y), width: side, height: side }
}

/// A dot with its sign, both of one image's pixels.
fn draw_dot(renderer: &mut cosmic::Renderer, middle: Point, scale: f64, sign: Sign, (fill, ink): (Color, Color), viewport: &Rectangle) {
    use cosmic::iced::advanced::svg::Renderer as _;
    let scale = if scale.is_finite() && scale > 0.0 { scale } else { 1.0 };
    let dot = Dot::new(scale, &tokens::now().window);
    let at = dot_at(middle, &dot, scale);
    for (part, color) in [(part(None, dot), fill), (part(Some(sign), dot), ink)] {
        renderer.draw_svg(svg::Svg::new(part).color(color), at, *viewport);
    }
}

/// Where a button is pressed, and what is seen of it: its middle is `at`, or
/// that of `reach`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Shape {
    reach: Size,
    at: Option<Point>,
    plate: Size,
    radius: f32,
}

impl Shape {
    /// Of one of the window's own, [`buttons_y`] from the top. `edge`: what it
    /// takes of the bar past its end.
    fn of_window(t: &lume_tokens::set::Window, edge: f32) -> Shape {
        Shape {
            reach: Size::new(t.button + edge, t.bar_h),
            at: Some(Point::new(t.button / 2.0, buttons_y_of(t))),
            plate: Size::new(t.disc, t.disc),
            radius: t.disc / 2.0,
        }
    }
}

#[allow(clippy::too_many_arguments)]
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
    let radius = shape.radius;
    let style = move |veil: Option<Color>, ink: Color| {
        let mut s = widget::button::Style::new();
        s.background = veil.map(Background::Color);
        s.border_radius = radius.into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        s
    };
    let button = widget::button::custom(widget::container(glyph).center_x(shape.plate.width).center_y(shape.plate.height))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest, ink)),
            disabled: Box::new(move |_| style(None, ink)),
            hovered: Box::new(move |_, _| style(Some(veils.hover), ink)),
            pressed: Box::new(move |_, _| style(Some(veils.pressed), ink)),
        })
        .on_press(on_press);
    let button = focus::ring(focus::called(button, name), radius, p).in_bar();
    Element::new(Reach { content: button.into(), size: shape.reach, at: shape.at, dot: None })
}

/// `content` in the middle of a square of `size`, pressed from anywhere in it
/// and drawn as large as it is: one of these buttons where there is no bar.
pub fn reach<'a, M: 'a>(content: impl Into<Element<'a, M>>, size: f32) -> Element<'a, M> {
    Element::new(Reach { content: content.into(), size: Size::new(size, size), at: None, dot: None })
}

/// The page under the bar: solid, and of a piece with it, so what is scrolled
/// there goes into it ([`crate::shell::melt`]). `beside`: right of a sidebar,
/// with a line between the two. It is straight: the sidebar is of one tone from
/// the top of the window to its foot, and the rest of another.
pub fn page<'a, M: 'a>(content: impl Into<Element<'a, M>>, beside: bool, p: &Palette) -> Element<'a, M> {
    if !tokens::now().nevoa() {
        return content.into();
    }
    // Laid on the page: on its own the line would show what is behind the window.
    let (page, line) = (p.window.page, atop(p.control.line, p.window.page));
    let content = widget::container(content)
        .padding(Padding { left: if beside { LINE } else { 0.0 }, ..Padding::ZERO })
        .width(Length::Fill)
        .height(Length::Fill)
        .clip(true)
        .into();
    Element::new(Plated { content, plates: Box::new(move |of, scale| page_plates(of, scale, beside, page, line)) })
}

/// Every word in `what` and where it is, laid in `room`: for an app to test its
/// bar with.
#[doc(hidden)]
pub fn words<M>(mut what: Element<'_, M>, room: Size) -> Vec<(String, Rectangle)> {
    use cosmic::iced::advanced::renderer::Headless;
    struct Words(Vec<(String, Rectangle)>);
    impl cosmic::iced::advanced::widget::Operation for Words {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn cosmic::iced::advanced::widget::Operation)) {
            operate(self);
        }
        fn text(&mut self, _: Option<&cosmic::iced::advanced::widget::Id>, bounds: Rectangle, text: &str) {
            self.0.push((text.to_owned(), bounds));
        }
    }
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer without a screen");
    let mut tree = Tree::new(&what);
    tree.diff(&mut what);
    let node = what.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, room));
    let mut words = Words(Vec::new());
    what.as_widget_mut().operate(&mut tree, Layout::new(&node), &renderer, &mut words);
    words.0
}

/// How large `what` is, with all the room it may ask for: for an app to test
/// that a control of its bar is as tall as the others there.
#[doc(hidden)]
pub fn size_of<M>(mut what: Element<'_, M>) -> Size {
    use cosmic::iced::advanced::renderer::Headless;
    let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer without a screen");
    let mut tree = Tree::new(&what);
    tree.diff(&mut what);
    what.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(2000.0, 1000.0))).size()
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

/// The page, and the line `beside` the sidebar, from its top to its foot.
fn page_plates(of: Rectangle, scale: f32, beside: bool, page: Color, line: Color) -> Vec<Plate> {
    let whole = between([of.x, of.x + of.width], [of.y, of.y + of.height], scale);
    let mut plates = vec![(whole, page)];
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

    /// lume: its plates, and what is in it.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let b = layout.bounds();
        out.push(cosmic::iced_accessibility::Over::new(b.x, b.y, b.width, b.height, cosmic::iced_accessibility::Cover::Drawn));
        let parts = [&self.content];
        let of = parts.iter().zip(layout.children()).zip(&tree.children);
        of.map(|((part, at), tree)| part.as_widget().a11y_covers(at, tree, out))
        .for_each(drop);
    }
}

/// `content` with its middle `at`, or in that of `size`, pressed from anywhere
/// in it.
struct Reach<'a, M> {
    content: Element<'a, M>,
    size: Size,
    at: Option<Point>,
    /// What is seen of it, where it is one of the window's own.
    dot: Option<(Sign, Rc<Cell<(Color, Color)>>)>,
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
        if let Some((sign, look)) = &self.dot {
            draw_dot(renderer, at.bounds().center(), style.scale_factor, *sign, look.get(), viewport);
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
    use crate::palette::{contrast, over};

    fn set(visual: &str) -> lume_tokens::Set {
        lume_tokens::live::tried(&format!("[tokens]\nvisual = \"{visual}\"\n")).unwrap().set
    }

    #[test]
    fn the_bar_of_the_set_in_use_is_as_tall_as_it_says() {
        assert_eq!(set("hoje").window.bar_h, unified::STRIP_H);
        for visual in ["hoje", "nevoa"] {
            let t = set(visual).window;
            assert!(t.disc <= t.button && t.button <= t.bar_h && t.sign_restore[0] < t.disc, "{visual}");
            assert!(t.bar_h <= t.bar_h_tools && t.apart_disc <= t.apart, "{visual}");
        }
    }

    /// Where the compositor's own bar has them: `lume::decorations::strip`.
    #[test]
    fn the_buttons_are_where_they_are_in_every_window() {
        let set = set("nevoa");
        let t = &set.window;
        let from_the_end = [0.0, 1.0, 2.0].map(|n| t.button_end + (n + 0.5) * t.button);
        assert_eq!((from_the_end, buttons_y_of(t)), ([20.0, 42.0, 64.0], 17.0));
        assert_eq!((t.bar_h, t.bar_h_tools, t.disc, t.sign_stroke), (34.0, 44.0, 14.0, 1.0));
        // The end of the bar is the button's or nobody's, and the disc stays.
        for (edge, wide) in [(0.0, 22.0), (t.button_end, 31.0)] {
            let shape = Shape::of_window(t, edge);
            assert_eq!((shape.reach, shape.at), (Size::new(wide, 34.0), Some(Point::new(11.0, 17.0))));
        }
        // As much over a control as under it.
        for tool in [t.tool_h, set.tab.track_h, set.segmented.small_height] {
            assert!((t.bar_h_tools - tool) / 2.0 >= 8.0, "{tool}");
        }
    }

    /// A bar of `width` as it is seen, in pixels: whole ones from its top left.
    fn shot(bar: Bar<'static, Event>, width: f32, scale: f32, pointer: Option<Point>) -> (usize, Vec<[u8; 3]>) {
        use cosmic::iced::advanced::renderer::Headless;
        let (mut bar, all) = (bar.view(), Size::new(width, 60.0));
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let mut tree = Tree::new(&bar);
        tree.diff(&mut bar);
        let node = bar.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, all));
        let ink = Color::BLACK;
        let style = renderer::Style { icon_color: ink, text_color: ink, scale_factor: f64::from(scale) };
        let cursor = pointer.map_or(mouse::Cursor::Unavailable, mouse::Cursor::Available);
        let seen = Rectangle::with_size(all);
        bar.as_widget().draw(&tree, &mut renderer, &cosmic::theme::Theme::dark(), &style, Layout::new(&node), cursor, &seen);
        let size = Size::new((width * scale).round() as u32, (60.0 * scale).round() as u32);
        let shot = renderer.screenshot(size, scale, ink);
        (size.width as usize, shot.chunks(4).map(|p| [p[0], p[1], p[2]]).collect())
    }

    const SCALES: [f32; 8] = [1.0, 1.0667, 1.25, 1.3333, 1.5, 1.6667, 2.0, 8.0 / 3.0];

    /// How much of `to` is in what is between it and `from`.
    fn share(of: [u8; 3], from: Color, to: Color) -> f64 {
        let ([fr, fg, fb, _], [tr, tg, tb, _]) = (from.into_rgba8(), to.into_rgba8());
        let way = [tr, tg, tb].iter().zip([fr, fg, fb]).map(|(t, f)| f64::from(*t) - f64::from(f)).collect::<Vec<_>>();
        let gone = of.iter().zip([fr, fg, fb]).map(|(o, f)| f64::from(*o) - f64::from(f));
        let long = way.iter().map(|w| w * w).sum::<f64>();
        (gone.zip(&way).map(|(g, w)| g * w).sum::<f64>() / long).clamp(0.0, 1.0)
    }

    /// Drawn 17 from the top and as far from the end, with controls in the bar
    /// or without, at every scale and in a window of any width; and what is
    /// written in the middle of the disc, by all the pixels of both: no more than
    /// a tenth of one away, with as many free on the left as on the right and
    /// over it as under it.
    #[test]
    fn a_sign_is_in_the_middle_of_its_dot() {
        let set = tokens::now();
        if !set.nevoa() {
            return;
        }
        let _alone = sidebar::DECLARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        sidebar::declare_bar(cosmic::iced::window::Id::unique(), true);
        let mut bad = Vec::new();
        for (dark, plain, maximized) in [(true, true, false), (true, false, true), (false, true, true), (false, false, false)] {
            let p = Palette::of(set, dark, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false);
            for scale in SCALES {
                for width in [300.0, 301.0, 333.0] {
                    let state = lights::State { active: true, ..lights::State::default() };
                    let bar = super::bar(state, p, |e: Event| e).maximized(maximized);
                    let (across, shot) = shot(if plain { bar.plain() } else { bar }, width, scale, None);
                    let [page, fill, ink] = [p.window.page, p.window.button, p.window.on_button];
                    for (from_the_end, name) in [(64.0, "minimize"), (42.0, "maximize"), (20.0, "close")] {
                        let what = format!("{name}, maximized {maximized}, {width} at {scale}, dark {dark}");
                        let middle = [(width - from_the_end) * scale, 17.0 * scale].map(f64::from);
                        // The disc by what is not the page's, the sign by what is its own.
                        let reach = (10.0 * scale) as usize;
                        let [left, top] = middle.map(|v| v as usize - reach);
                        let (mut disc, mut sign) = (Vec::new(), Vec::new());
                        for (x, y) in (0..=2 * reach).flat_map(|y| (0..=2 * reach).map(move |x| (left + x, top + y))) {
                            let of = shot[y * across + x];
                            let from = (x as f64 + 0.5 - middle[0]).hypot(y as f64 + 0.5 - middle[1]);
                            let inside = from < f64::from(5.0 * scale);
                            disc.push((x, y, if inside { 1.0 } else { share(of, page, fill) }));
                            sign.push((x, y, if inside { share(of, fill, ink) } else { 0.0 }));
                        }
                        let along = |of: &[(usize, usize, f64)], down: bool| {
                            let at = |of: &(usize, usize, f64)| if down { of.1 } else { of.0 };
                            let all = of.iter().map(|p| p.2).sum::<f64>();
                            let seen = of.iter().filter(|p| p.2 > 0.02).map(at);
                            let ends = [seen.clone().min().unwrap(), seen.max().unwrap() + 1];
                            (of.iter().map(|p| (at(p) as f64 + 0.5) * p.2).sum::<f64>() / all, ends)
                        };
                        for down in [false, true] {
                            let ((disc, round), (sign, written)) = (along(&disc, down), along(&sign, down));
                            if (disc - middle[usize::from(down)]).abs() > 0.52 {
                                bad.push(format!("{what}: the disc is at {disc}, down {down}"));
                            }
                            let restores = maximized && name == "maximize";
                            if (written[0] - round[0]) != (round[1] - written[1]) {
                                bad.push(format!("{what}: free {} and {}, down {down}", written[0] - round[0], round[1] - written[1]));
                            }
                            // (The one to go back is of two windows: all of it is in the middle.)
                            if !restores && (sign - disc).abs() > 0.1 {
                                bad.push(format!("{what}: {} px off, down {down}", sign - disc));
                            }
                        }
                    }
                }
            }
        }
        assert!(bad.is_empty(), "{} wrong:\n{}", bad.len(), bad[..bad.len().min(20)].join("\n"));
    }

    /// The signs are always seen; with the pointer on one of them that one alone
    /// changes, and in a window without the focus the others stay out.
    #[test]
    fn only_the_one_under_the_pointer_changes() {
        let set = tokens::now();
        if !set.nevoa() {
            return;
        }
        let _alone = sidebar::DECLARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        sidebar::declare_bar(cosmic::iced::window::Id::unique(), true);
        for dark in [true, false] {
            let p = Palette::of(set, dark, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false);
            let near = |a: [u8; 3], b: Color| (0..3).all(|c| a[c].abs_diff(b.into_rgba8()[c]) <= 3);
            for active in [true, false] {
                for on in [None, Some(0), Some(1), Some(2)] {
                    let state = lights::State { active, ..Default::default() };
                    let pointer = on.map(|n: usize| Point::new(236.0 + 22.0 * n as f32, 3.0));
                    let (across, shot) = shot(super::bar(state, p, |e: Event| e), 300.0, 2.0, pointer);
                    for (n, sign) in [Sign::Minimize, Sign::Maximize, Sign::Close].into_iter().enumerate() {
                        let (fill, ink) = colours(&p, sign, active)[usize::from(on == Some(n))];
                        // Over the sign, 5 from the middle; and the darkest or the lightest of it.
                        let (x, y) = (472 + 44 * n, 34);
                        let of = shot[(y - 10) * across + x];
                        let written = (x - 8..x + 8).flat_map(|x| (y - 8..y + 8).map(move |y| y * across + x)).any(|at| near(shot[at], ink));
                        assert!(near(of, fill) && written, "dark {dark}, active {active}, on {on:?}, {n}: {of:?}, written {written}");
                    }
                }
            }
        }
    }

    /// The corner of the screen closes a maximized window; in another it is the
    /// bar's.
    #[test]
    fn the_corner_closes_a_maximized_window() {
        let set = tokens::now();
        if !set.nevoa() {
            return;
        }
        let _alone = sidebar::DECLARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        sidebar::declare_bar(cosmic::iced::window::Id::unique(), true);
        let p = Palette::of(set, true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false);
        let press = |maximized: bool, plain: bool, at: Point| {
            let bar = super::bar(lights::State::default(), p, |e| e).title("A window").maximized(maximized);
            let of = |event| (at, cosmic::iced::Event::Mouse(event));
            let (down, up) = (mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left));
            says(if plain { bar.plain() } else { bar }, &[of(down), of(up)]).concat()
        };
        let closes = [Event::Lights(lights::Event::Press(Light::Close))];
        for plain in [true, false] {
            assert_eq!(press(true, plain, Point::new(899.5, 0.5)), closes);
            assert!(press(false, plain, Point::new(899.5, 0.5)).is_empty());
            // The disc is in one place in both.
            for maximized in [true, false] {
                assert_eq!(press(maximized, plain, Point::new(880.0, 17.0)), closes);
                assert_eq!(press(maximized, plain, Point::new(869.5, 33.5)), closes);
            }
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
                for high in [34.0, 44.0] {
                    let bar = bar_plates(Rectangle { x: 0.0, y: 0.0, width: 900.0, height: high }, scale, side, glass, page, line);
                    let under = Rectangle { x: side, y: high, width: 900.0 - side, height: 560.0 };
                    let under = page_plates(under, scale, side > 0.0, page, line);
                    let (paged, below) = (px(&bar[0].0), px(&under[0].0));
                    assert_eq!((bar[0].1, under[0].1), (page, page));
                    assert_eq!([paged[0], paged[1], paged[3]], [below[0], below[1], below[2]], "{what}: the page goes on");
                    if side <= 0.0 {
                        assert_eq!((bar.len(), under.len(), paged[0]), (1, 1, 0), "{what}: all of it the page's");
                        continue;
                    }
                    assert_eq!(bar[2].1, glass);
                    assert_eq!(px(&bar[2].0), [0, paged[0], 0, paged[3]], "{what}: the glass ends where the page begins");
                    let beside = [px(&bar[1].0), px(&under[1].0)].map(|r| [r[0], r[1]]);
                    assert_eq!(beside, [[paged[0], paged[0] + thick]; 2], "{what}: one line from the top to the foot");
                }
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

    /// What a bar 900 wide says of each event, with the pointer where it is.
    fn says(bar: Bar<'static, Event>, events: &[(Point, cosmic::iced::Event)]) -> Vec<Vec<Event>> {
        says_in(bar, 900.0, events)
    }

    fn says_in(bar: Bar<'static, Event>, width: f32, events: &[(Point, cosmic::iced::Event)]) -> Vec<Vec<Event>> {
        let new = <cosmic::Renderer as renderer::Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let (mut bar, all) = (bar.view(), Size::new(width, 600.0));
        let mut tree = Tree::new(&bar);
        tree.diff(&mut bar);
        let node = bar.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, all));
        let mut say = |at: Point, event: &cosmic::iced::Event| {
            let mut said = Vec::new();
            let (mut shell, cursor) = (Shell::new(&mut said), mouse::Cursor::Available(at));
            bar.as_widget_mut().update(&mut tree, event, Layout::new(&node), cursor, &renderer, &mut cosmic::iced::advanced::clipboard::Null, &mut shell, &Rectangle::with_size(all));
            said
        };
        events.iter().map(|(at, event)| say(*at, event)).collect()
    }

    #[test]
    fn the_menu_is_the_right_button_s_on_the_one_that_maximizes() {
        let set = tokens::now();
        if !set.nevoa() {
            return;
        }
        let _alone = sidebar::DECLARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        sidebar::declare_bar(cosmic::iced::window::Id::unique(), true);
        let p = Palette::of(set, true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false);
        let y = buttons_y();
        let button = |from_the_end: f32| Point::new(900.0 - set.window.button_end - (from_the_end + 0.5) * set.window.button, y);
        let (close, zoom, minimize, bare) = (button(0.0), button(1.0), button(2.0), Point::new(450.0, y));
        let down = |b| cosmic::iced::Event::Mouse(mouse::Event::ButtonPressed(b));
        let up = |b| cosmic::iced::Event::Mouse(mouse::Event::ButtonReleased(b));
        let (left, right) = (mouse::Button::Left, mouse::Button::Right);
        let pressed = Event::Lights(lights::Event::Press(Light::Zoom));
        for maximized in [false, true] {
            let bar = || super::bar(lights::State::default(), p, |e| e).title("A window").maximized(maximized);
            // As it goes down, and nothing more as it comes up: there or not.
            assert_eq!(says(bar(), &[(zoom, down(right)), (zoom, up(right))]), [vec![Event::Menu], vec![]], "maximized {maximized}");
            assert_eq!(says(bar(), &[(zoom, down(right)), (bare, up(right))]), [vec![Event::Menu], vec![]], "maximized {maximized}");
            // At the edge of where the button is pressed, too.
            let edge = Point::new(zoom.x - set.window.button / 2.0 + 1.0, 1.0);
            assert_eq!(says(bar(), &[(edge, down(right))]), [[Event::Menu]], "maximized {maximized}");
            // The left one does what it did, and only that.
            let said = says(bar(), &[(zoom, down(left)), (zoom, up(left))]).concat();
            assert_eq!(said, [pressed], "maximized {maximized}");
            let said = says(bar(), &[(zoom, down(left)), (bare, up(left))]).concat();
            assert!(!said.contains(&pressed) && !said.contains(&Event::Menu), "maximized {maximized}: {said:?}");
            for other in [close, minimize, bare, Point::new(12.0, y)] {
                assert_eq!(says(bar(), &[(other, down(right)), (other, up(right))]).concat(), [], "maximized {maximized}: at {other:?}");
            }
        }
    }

    #[test]
    fn a_finger_held_on_the_one_that_maximizes_opens_the_menu() {
        use cosmic::iced::touch::{Event as Touch, Finger};
        use std::time::{Duration, Instant};
        let set = tokens::now();
        if !set.nevoa() {
            return;
        }
        let _alone = sidebar::DECLARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        sidebar::declare_bar(cosmic::iced::window::Id::unique(), true);
        let p = Palette::of(set, true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false);
        let t = &set.window;
        let zoom = Point::new(900.0 - t.button_end - 1.5 * t.button, buttons_y());
        let away = Point::new(450.0, t.bar_h_tools / 2.0);
        let touch = |event| cosmic::iced::Event::Touch(event);
        let (one, two) = (Finger(1), Finger(2));
        let down = |id, position| (position, touch(Touch::FingerPressed { id, position }));
        let moved = |id, position| (position, touch(Touch::FingerMoved { id, position }));
        let up = |id, position| (position, touch(Touch::FingerLifted { id, position }));
        let frame = |ms: u64| (zoom, cosmic::iced::Event::Window(cosmic::iced::window::Event::RedrawRequested(Instant::now() + Duration::from_millis(ms))));
        let (menu, maximize) = (vec![Event::Menu], vec![Event::Lights(lights::Event::Press(Light::Zoom))]);
        let bar = || super::bar(lights::State::default(), p, |e| e).title("A window");
        let all = |events: &[(Point, cosmic::iced::Event)]| says(bar(), events).concat();
        // Told once, and lifted it presses nothing.
        assert_eq!(all(&[down(one, zoom), frame(600), frame(700), up(one, zoom)]), menu);
        // One that never came up does not keep the next from it.
        assert_eq!(all(&[down(one, zoom), frame(600), down(two, zoom), frame(700), frame(1300), up(two, zoom)]), [Event::Menu, Event::Menu]);
        // Lifted before, it is a press as it was.
        assert_eq!(all(&[down(one, zoom), frame(100), up(one, zoom), frame(600)]), maximize);
        // Gone from the button, or with another finger down, it is not held.
        assert_eq!(all(&[down(one, zoom), moved(one, away), frame(600), up(one, away)]), []);
        assert!(!all(&[down(one, zoom), down(two, away), frame(600)]).contains(&Event::Menu));
        // The mouse's button held is not a finger.
        let left = |event| (zoom, cosmic::iced::Event::Mouse(event));
        let (press, release) = (mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left));
        assert_eq!(all(&[left(press), frame(600), left(release)]), maximize);
    }

    /// However much there is before them, and however narrow the window.
    #[test]
    fn the_window_s_buttons_are_never_cut() {
        let set = tokens::now();
        if !set.nevoa() {
            return;
        }
        let _alone = sidebar::DECLARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = cosmic::iced::window::Id::unique();
        let (t, p) = (&set.window, Palette::of(set, true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false));
        let word = |said: &'static str| widget::container(widget::text(said)).width(300);
        for beside in [0.0, 160.0] {
            sidebar::declare(id, beside, true);
            for width in [320.0, 360.0, 520.0, 900.0] {
                let press = |from_the_end: f32| {
                    let bar = super::bar(lights::State::default(), p, |e| e).start(word("start")).nav(word("nav")).title("A window").end(word("end"));
                    let at = Point::new(width - t.button_end - (from_the_end + 0.5) * t.button, buttons_y());
                    let of = |event| (at, cosmic::iced::Event::Mouse(event));
                    let (down, up) = (mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left));
                    says_in(bar, width, &[of(down), of(up)]).concat()
                };
                for (from, light) in [(0.0, Light::Close), (1.0, Light::Zoom), (2.0, Light::Minimize)] {
                    assert_eq!(press(from), [Event::Lights(lights::Event::Press(light))], "{light:?} in {width}, beside {beside}");
                }
            }
        }
        sidebar::declare_bar(id, true);
    }

    /// With a control there or with none, and with a sidebar or without one.
    #[test]
    fn the_title_is_as_far_into_the_page_as_the_tokens_say() {
        let set = tokens::now();
        if !set.nevoa() {
            return;
        }
        let _alone = sidebar::DECLARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = cosmic::iced::window::Id::unique();
        let (t, p) = (&set.window, Palette::of(set, true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false));
        for beside in [0.0, 220.0] {
            sidebar::declare(id, beside, true);
            let bar = || super::bar(lights::State::default(), p, |e| e).title("A window");
            let at = |bar: Bar<'static, Event>| words(bar.view(), Size::new(900.0, 600.0))[0].1.x;
            assert_eq!(at(bar()), beside + t.title_x);
            assert_eq!(at(bar().nav(widget::Space::new().width(62).height(30))), beside + t.lead_x + 62.0 + t.lead_gap);
        }
        sidebar::declare_bar(id, true);
    }

    /// Nothing is left where the menu's button was: the page's side of the bar
    /// begins with its own control, and the title is by it.
    #[test]
    fn the_page_s_side_begins_with_its_arrows() {
        let set = tokens::now();
        if !set.nevoa() {
            return;
        }
        let _alone = sidebar::DECLARING.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        sidebar::declare_bar(cosmic::iced::window::Id::unique(), true);
        let (t, p) = (&set.window, Palette::of(set, true, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0, false));
        let down = cosmic::iced::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
        let bar = || {
            // Told by what a button of the bar would say.
            let arrows = widget::mouse_area(widget::Space::new().width(62).height(30)).on_press(Event::Zoom);
            super::bar(lights::State::default(), p, |e| e).nav(arrows).title("A window")
        };
        let at = |x: f32| says(bar(), &[(Point::new(x, t.bar_h_tools / 2.0), down.clone())]).concat();
        assert_eq!((lead_at(), title_at(62.0)), (t.lead_x, t.lead_x + 62.0 + t.lead_gap));
        assert_eq!(at(t.lead_x + 1.0), [Event::Zoom]);
        assert_eq!(at(t.lead_x + 61.0), [Event::Zoom]);
        for bare in [2.0, t.lead_x - 1.0, 300.0] {
            let (from, to) = (Point::new(bare, t.bar_h_tools / 2.0), Point::new(bare + 20.0, t.bar_h_tools / 2.0));
            let moved = cosmic::iced::Event::Mouse(mouse::Event::CursorMoved { position: to });
            assert_eq!(says(bar(), &[(from, down.clone()), (to, moved)]).concat(), [Event::Drag], "{bare}");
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
            for (sign, active) in Sign::ALL.into_iter().flat_map(|sign| [(sign, true), (sign, false)]) {
                let all = colours(&p, sign, active);
                for (n, (fill, ink)) in all.into_iter().enumerate() {
                    // Without the focus and the pointer they are out of the way.
                    let least = if active || n > 0 { 4.5 } else { 3.0 };
                    assert!(fill.a == 1.0 && contrast(ink, fill) >= least, "dark {dark}, {sign:?}, {n}: {:.2}", contrast(ink, fill));
                }
                assert!(all[0].0 != all[1].0 && all[1].0 != all[2].0, "dark {dark}, {sign:?}");
            }
            let v = Veils::own(&p);
            for veil in [v.hover, v.pressed] {
                for ink in [p.fg, p.fg_subtle] {
                    let under = over(bar, veil, veil.a);
                    assert!(contrast(ink, under) >= 3.0, "dark {dark}: {:.2}", contrast(ink, under));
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
        }
    }
}
