//! A window's frame, for the windows the compositor leaves to the app: the
//! bar along its top, with the window's menu and buttons, and the page under
//! it. The values are `[window]` and the palette's `window`; in the set
//! `hoje` the bar is [`crate::header_bar_framed`], with the lights.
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
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Point, Rectangle, Size, Vector};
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
        let tone = sidebar::sheet(&p, self.state.active);
        let p = sidebar::over_glass(&p, tone);
        let ink = if self.state.active { p.fg } else { p.fg_subtle };
        let mut items = vec![disc_button(MENU, "Window Menu", ink, Veils::of(&p, None), &p, menu)];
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
                background: Some(Background::Color(tone)),
                text_color: Some(ink),
                icon_color: Some(ink),
                ..Default::default()
            })),
        );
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
/// screen and in the tip under the pointer.
pub fn control<'a, M: Clone + 'static>(glyph: widget::icon::Handle, name: impl Into<Cow<'a, str>>, open: bool, palette: Palette, on_press: M) -> Element<'a, M> {
    let set = tokens::now();
    if !set.nevoa() {
        return crate::header_button(glyph, open, on_press);
    }
    let palette = sidebar::on_glass(&palette);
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

/// The page under the bar: solid, with a line where they meet. `beside`: right
/// of a sidebar that is on the window's tone, its corner there rounded.
pub fn page<'a, M: 'a>(content: impl Into<Element<'a, M>>, beside: bool, p: &Palette) -> Element<'a, M> {
    let set = tokens::now();
    if !set.nevoa() {
        return content.into();
    }
    // Laid on the page: on its own it would show what is behind the window.
    let (page, line) = (p.window.page, atop(p.control.line, p.window.page));
    let radius = if beside { set.window.page_radius } else { 0.0 };
    let filled = |color: Color, radius: f32| {
        cosmic::style::Container::Custom(Box::new(move |_: &cosmic::Theme| widget::container::Style {
            background: Some(Background::Color(color)),
            border: Border { radius: [radius, 0.0, 0.0, 0.0].into(), ..Default::default() },
            ..Default::default()
        }))
    };
    let inside = widget::container(content).width(Length::Fill).height(Length::Fill).clip(true).class(filled(page, (radius - 1.0).max(0.0)));
    // The line is the plate under the page, seen above it and at its left.
    let paged = widget::container(inside)
        .padding(Padding { top: 1.0, left: if beside { 1.0 } else { 0.0 }, ..Padding::ZERO })
        .width(Length::Fill)
        .height(Length::Fill)
        .class(filled(line, radius));
    if !beside {
        return paged.into();
    }
    // What the bar and the sidebar are on goes on round its corner.
    widget::container(paged).width(Length::Fill).height(Length::Fill).class(filled(sidebar::sheet_declared(p), 0.0)).into()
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
