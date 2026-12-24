//! What the calculator is drawn with: a key's round plate, whose shade
//! follows the pointer and the press, and Basic | Scientific, a sunken track
//! with the current mode raised on it. Opaque plates in relief, their edge a
//! line of light one physical pixel wide: no blur of the app's own.
//!
//! Nothing here asks for a frame but while a shade or the raised mode moves.

use std::time::Duration;

use cosmic::iced::advanced::graphics::color::pack;
use cosmic::iced::advanced::graphics::mesh::{Indexed, Mesh, Renderer as _, SolidVertex2D};
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::operation::Focusable;
use cosmic::iced::advanced::widget::{Id, Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Renderer as _, Shell, mouse, renderer};
use cosmic::iced::keyboard;
use cosmic::iced::time::Instant;
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Length, Point, Rectangle, Shadow, Size, Transformation, Vector, touch, window,
};
use cosmic::{Element, widget};
use lume_ui::anim::ease;
use lume_ui::palette::mix;

/// A press shows in this long, and lets go in the second.
const PRESS: Duration = Duration::from_millis(70);
const RELEASE: Duration = Duration::from_millis(160);
const SLIDE: Duration = Duration::from_millis(200);

/// The line of light just inside an edge, as the shell's popups have theirs
/// (`lume_ui::relief`, approved 21/12: 0.40 light, 0.29 dark): lit from the
/// top left; sunken, a shade there and the light on the far side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Edge {
    Raised(f32),
    Sunken { light: f32, shade: f32 },
}

pub fn raised(dark: bool) -> Edge {
    Edge::Raised(if dark { 0.29 } else { 0.40 })
}

pub fn sunken(dark: bool) -> Edge {
    if dark { Edge::Sunken { light: 0.10, shade: 0.25 } } else { Edge::Sunken { light: 0.25, shade: 0.10 } }
}

impl Edge {
    /// The line where the edge's outward normal is `n` (y down).
    fn at(self, n: Vector) -> Color {
        // How much it faces the top left.
        let facing = -(n.x + n.y) * std::f32::consts::FRAC_1_SQRT_2;
        match self {
            Edge::Raised(a) => {
                let lit = facing.max(0.0) + 0.6 * (-facing).max(0.0);
                Color { a: a * (0.25 + 0.75 * lit), ..Color::WHITE }
            }
            Edge::Sunken { light, shade } => {
                let k = (facing.abs() * std::f32::consts::SQRT_2).min(1.0);
                if facing > 0.0 { Color { a: shade * k, ..Color::BLACK } } else { Color { a: light * k, ..Color::WHITE } }
            }
        }
    }
}

/// How a plate is drawn, but for its shade.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Relief {
    pub edge: Edge,
    /// One physical pixel outside the edge.
    pub wire: Color,
    pub shadow: Shadow,
}

const FLAT: Shadow = Shadow { color: Color::TRANSPARENT, offset: Vector::ZERO, blur_radius: 0.0 };

impl Relief {
    /// A key or the current mode.
    pub fn raised(dark: bool) -> Relief {
        let (wire, shadow) = if dark {
            (Color::TRANSPARENT, Color::from_rgba8(0, 0, 0, 0.22))
        } else {
            (Color { a: 0.06, ..Color::BLACK }, Color::from_rgba8(10, 20, 38, 0.07))
        };
        Relief { edge: raised(dark), wire, shadow: Shadow { color: shadow, offset: Vector::new(0.0, 1.0), blur_radius: 2.0 } }
    }

    pub fn sunken(dark: bool) -> Relief {
        Relief { edge: sunken(dark), wire: Color::TRANSPARENT, shadow: FLAT }
    }
}

/// The edge's line as a mesh: across it a tent one physical pixel wide each
/// way, peaking in the middle of the first pixel inside.
fn line(b: Rectangle, radius: f32, px: f32, edge: Edge) -> Indexed<SolidVertex2D> {
    const SEG: u32 = 20;
    let r = radius.min(b.width / 2.0).min(b.height / 2.0);
    let (right, bottom) = (b.x + b.width, b.y + b.height);
    let corners = [(right - r, b.y + r), (right - r, bottom - r), (b.x + r, bottom - r), (b.x + r, b.y + r)];
    let mut vertices = Vec::with_capacity(4 * (SEG as usize + 1) * 3);
    for (corner, (cx, cy)) in corners.into_iter().enumerate() {
        for i in 0..=SEG {
            let a = (corner as f32 - 1.0 + i as f32 / SEG as f32) * std::f32::consts::FRAC_PI_2;
            let n = Vector::new(a.cos(), a.sin());
            let color = edge.at(n);
            let clear = pack(Color { a: 0.0, ..color });
            for (d, color) in [(r + 0.5 * px, clear), (r - 0.5 * px, pack(color)), (r - 1.5 * px, clear)] {
                vertices.push(SolidVertex2D { position: [cx + n.x * d, cy + n.y * d], color });
            }
        }
    }
    let count = vertices.len() as u32 / 3;
    let indices = (0..count)
        .flat_map(|i| {
            let (a, b) = (3 * i, 3 * ((i + 1) % count));
            [a, a + 1, b, a + 1, b + 1, b, a + 1, a + 2, b + 1, a + 2, b + 2, b + 1]
        })
        .collect();
    Indexed { vertices, indices }
}

/// `r` on the window's physical pixels.
fn on_grid(r: Rectangle, scale: f32) -> Rectangle {
    let g = |v: f32| (v * scale).round() / scale;
    let (x, y) = (g(r.x), g(r.y));
    Rectangle { x, y, width: g(r.x + r.width) - x, height: g(r.y + r.height) - y }
}

fn draw_plate(renderer: &mut cosmic::Renderer, bounds: Rectangle, fill: Color, relief: &Relief, scale: f32) {
    let px = 1.0 / scale;
    let bounds = on_grid(bounds, scale);
    if bounds.width <= 0.0 || bounds.height <= 0.0 {
        return;
    }
    let radius = bounds.height.min(bounds.width) / 2.0;
    let quad = |bounds, radius: f32, shadow| renderer::Quad {
        bounds,
        border: Border { radius: radius.into(), ..Default::default() },
        shadow,
        snap: false,
    };
    if relief.wire.a > 0.0 {
        renderer.fill_quad(quad(bounds.expand(px), radius + px, FLAT), Background::Color(relief.wire));
    }
    renderer.fill_quad(quad(bounds, radius, relief.shadow), Background::Color(fill));
    renderer.draw_mesh(Mesh::Solid {
        buffers: line(bounds, radius, px, relief.edge),
        transformation: Transformation::IDENTITY,
        clip_bounds: on_grid(bounds.expand(2.0 * px), scale),
    });
}

/// A key's shades: at rest, under the pointer, pressed.
pub type Shades = [Color; 3];

/// How far to the hovered and to the pressed shade, and from where.
#[derive(Debug, Clone, Copy, Default)]
struct Press {
    /// The button or the finger went down on it and is not up yet.
    held: bool,
    /// What is shown: under the pointer; pressed (held, and still over it).
    over: bool,
    down: bool,
    from: (f32, f32),
    moved: Option<(Instant, Duration)>,
}

impl Press {
    fn at(&self, now: Instant) -> (f32, f32) {
        let to = (f32::from(self.over), f32::from(self.down));
        let Some((start, takes)) = self.moved else { return to };
        let t = ease::out_quad((now.saturating_duration_since(start).as_secs_f32() / takes.as_secs_f32()).min(1.0));
        (self.from.0 + (to.0 - self.from.0) * t, self.from.1 + (to.1 - self.from.1) * t)
    }

    /// Whether that moves the shade.
    fn turn(&mut self, over: bool, down: bool, now: Instant) -> bool {
        if (over, down) == (self.over, self.down) {
            return false;
        }
        self.from = self.at(now);
        self.moved = lume_ui::anim::shell_animations().then_some((now, if down { PRESS } else { RELEASE }));
        (self.over, self.down) = (over, down);
        true
    }

    /// At a frame: whether there is another to come.
    fn tick(&mut self, now: Instant) -> bool {
        if self.moved.is_some_and(|(start, takes)| now.saturating_duration_since(start) >= takes) {
            self.moved = None;
        }
        self.moved.is_some()
    }
}

/// A round button's content (`button`, see [`face`]) on its plate.
pub fn key<'a, M: Clone + 'a>(button: impl Into<Element<'a, M>>, shades: Shades, relief: Relief) -> Element<'a, M> {
    Element::new(Key { button: button.into(), plate: Plate::Round(shades, relief), space: None })
}

/// A key of the new look: its plate from top to bottom at rest, under the
/// pointer and pressed. Pressed it is no longer raised: its shadows go.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Raised {
    pub rest: [Color; 2],
    pub hover: [Color; 2],
    pub pressed: [Color; 2],
    pub relief: lume_ui::relief::Relief,
    pub radius: f32,
}

impl Raised {
    /// `over` and `down` of the way to the hovered and to the pressed plate.
    fn at(&self, over: f32, down: f32) -> lume_ui::relief::Relief {
        let end = |i: usize| mix(mix(self.rest[i], self.hover[i], over), self.pressed[i], down);
        let (top, base) = (end(0), end(1));
        let shadows = self.relief.shadows.map(|s| Shadow { color: Color { a: s.color.a * (1.0 - down), ..s.color }, ..s });
        lume_ui::relief::Relief { shadows, ..self.relief.filled([top, mix(top, base, self.relief.mid), base]) }
    }
}

/// `space`: what the space bar does while the keyboard is on it. Enter is not
/// the key's then: it goes on to who listens, as from anywhere in the window.
pub fn raised_key<'a, M: Clone + 'a>(button: impl Into<Element<'a, M>>, plate: Raised, space: M) -> Element<'a, M> {
    Element::new(Key { button: button.into(), plate: Plate::Raised(plate), space: Some(space) })
}

/// A button that draws itself, pressed by the space bar too while the keyboard
/// is on it: `space` is what it does. The other keys are the button's own.
pub fn spaced<'a, M: Clone + 'a>(button: impl Into<Element<'a, M>>, space: M) -> Element<'a, M> {
    Element::new(Key { button: button.into(), plate: Plate::Own, space: Some(space) })
}

enum Plate {
    /// The button's.
    Own,
    Round(Shades, Relief),
    Raised(Raised),
}

/// A button with no plate of its own: `ink` for what it holds.
pub fn face(ink: Color) -> cosmic::theme::Button {
    let style = move || widget::button::Style { text_color: Some(ink), icon_color: Some(ink), ..Default::default() };
    cosmic::theme::Button::Custom {
        active: Box::new(move |_, _| style()),
        disabled: Box::new(move |_| style()),
        hovered: Box::new(move |_, _| style()),
        pressed: Box::new(move |_, _| style()),
    }
}

struct Key<'a, M> {
    button: Element<'a, M>,
    plate: Plate,
    space: Option<M>,
}

/// Whether something has the keyboard.
struct Asked(bool);

impl Operation for Asked {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation)) {
        operate(self);
    }

    fn focusable(&mut self, _: Option<&Id>, _: Rectangle, state: &mut dyn Focusable) {
        self.0 |= state.is_focused();
    }
}

fn is_space(key: &keyboard::Key) -> bool {
    matches!(key.as_ref(), keyboard::Key::Character(" "))
}

/// The methods a widget around others leaves to them.
macro_rules! delegate {
    () => {
        fn children(&self) -> Vec<Tree> {
            self.parts().iter().map(Tree::new).collect()
        }
        fn diff(&mut self, tree: &mut Tree) {
            self.sync(tree);
            tree.diff_children(self.parts_mut());
        }
        fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
            for ((part, tree), layout) in self.parts_mut().iter_mut().zip(&mut tree.children).zip(layout.children()) {
                part.as_widget_mut().operate(tree, layout, renderer, operation);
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
            self.parts()
                .iter()
                .zip(&tree.children)
                .zip(layout.children())
                .map(|((part, tree), layout)| part.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer))
                .max()
                .unwrap_or_default()
        }
    };
}

impl<'a, M> Key<'a, M> {
    fn parts(&self) -> &[Element<'a, M>] {
        std::slice::from_ref(&self.button)
    }
    fn parts_mut(&mut self) -> &mut [Element<'a, M>] {
        std::slice::from_mut(&mut self.button)
    }
    fn sync(&self, _: &mut Tree) {}
}

impl<M: Clone> Widget<M, cosmic::Theme, cosmic::Renderer> for Key<'_, M> {
    delegate!();

    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Press>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(Press::default())
    }
    fn size(&self) -> Size<Length> {
        self.button.as_widget().size()
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let button = self.button.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(button.size(), vec![button])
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
        let button = layout.children().next().unwrap();
        if let (Some(space), Event::Keyboard(event)) = (&self.space, event) {
            match event {
                keyboard::Event::KeyPressed { key, modifiers, repeat, .. } => {
                    if !is_space(key) || !modifiers.is_empty() {
                        if matches!(self.plate, Plate::Own) {
                            let event = &Event::Keyboard(event.clone());
                            self.button.as_widget_mut().update(&mut tree.children[0], event, button, cursor, renderer, clipboard, shell, viewport);
                        }
                        return;
                    }
                    let mut asked = Asked(false);
                    self.button.as_widget_mut().operate(&mut tree.children[0], button, renderer, &mut asked);
                    if !asked.0 {
                        return;
                    }
                    // One press, however long.
                    if !repeat {
                        shell.publish(space.clone());
                        let press = tree.state.downcast_mut::<Press>();
                        if press.turn(press.over, true, Instant::now()) {
                            shell.request_redraw();
                        }
                    }
                    shell.capture_event();
                }
                keyboard::Event::KeyReleased { key, .. } if is_space(key) => {
                    let press = tree.state.downcast_mut::<Press>();
                    if press.turn(press.over, press.held && press.over, Instant::now()) {
                        shell.request_redraw();
                    }
                }
                _ => {}
            }
            return;
        }
        self.button.as_widget_mut().update(&mut tree.children[0], event, button, cursor, renderer, clipboard, shell, viewport);
        let press = tree.state.downcast_mut::<Press>();
        let over = cursor.is_over(layout.bounds());
        let (over, down) = match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                if press.tick(*now) {
                    shell.request_redraw();
                }
                return;
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) | Event::Touch(touch::Event::FingerPressed { .. }) => {
                press.held = over;
                (over, over)
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                press.held = false;
                (over, false)
            }
            // A finger leaves no pointer behind it, nor does a window left
            // with the button down hear of its release.
            Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. })
            | Event::Mouse(mouse::Event::CursorLeft)
            | Event::Window(window::Event::Unfocused) => {
                press.held = false;
                (false, false)
            }
            // Off the key it lets go, and is pressed again back on it.
            Event::Mouse(mouse::Event::CursorMoved { .. }) | Event::Touch(touch::Event::FingerMoved { .. }) => {
                (over, over && press.held)
            }
            _ => return,
        };
        if press.turn(over, down, Instant::now()) {
            shell.request_redraw();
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
        let (over, down) = tree.state.downcast_ref::<Press>().at(Instant::now());
        let scale = style.scale_factor as f32;
        match &self.plate {
            Plate::Own => {}
            Plate::Round([rest, hover, pressed], relief) => {
                let fill = mix(mix(*rest, *hover, over), *pressed, down);
                draw_plate(renderer, layout.bounds(), fill, relief, scale);
            }
            Plate::Raised(plate) => {
                let bounds = on_grid(layout.bounds(), scale);
                lume_ui::relief::draw(renderer, bounds, plate.radius, &plate.at(over, down), scale);
            }
        }
        let button = layout.children().next().unwrap();
        self.button.as_widget().draw(&tree.children[0], renderer, theme, style, button, cursor, viewport);
    }
}

/// A segmented control's colours.
#[derive(Debug, Clone, Copy)]
pub struct Track {
    pub well: Color,
    pub chip: Color,
    pub dark: bool,
}

pub const TRACK_H: f32 = 30.0;
/// 4 physical pixels at 1.6.
const INSET: f32 = 2.5;

/// `segments` (buttons of [`face`], `TRACK_H - 5` tall) side by side in a
/// sunken track, the one `at` raised; the raised plate slides to another.
pub fn segmented<'a, M: 'a>(segments: Vec<Element<'a, M>>, at: usize, track: Track) -> Element<'a, M> {
    Element::new(Segmented { segments, at, track })
}

pub const SEGMENT_H: f32 = TRACK_H - 2.0 * INSET;

struct Segmented<'a, M> {
    segments: Vec<Element<'a, M>>,
    at: usize,
    track: Track,
}

/// The raised plate: which segment it is at, and the slide on its way there.
#[derive(Debug, Clone, Copy)]
struct Slide {
    at: usize,
    /// From this many segments along.
    from: f32,
    start: Option<Instant>,
}

impl Slide {
    /// Where it is, in segments from the first.
    fn position(&self, now: Instant) -> f32 {
        let to = self.at as f32;
        match self.start {
            None => to,
            Some(start) => {
                let t = (now.saturating_duration_since(start).as_secs_f32() / SLIDE.as_secs_f32()).min(1.0);
                self.from + (to - self.from) * ease::out_cubic(t)
            }
        }
    }
}

impl<'a, M> Segmented<'a, M> {
    fn parts(&self) -> &[Element<'a, M>] {
        &self.segments
    }
    fn parts_mut(&mut self) -> &mut [Element<'a, M>] {
        &mut self.segments
    }
    fn sync(&self, tree: &mut Tree) {
        let slide = tree.state.downcast_mut::<Slide>();
        if slide.at != self.at {
            let now = Instant::now();
            *slide = Slide { from: slide.position(now), at: self.at, start: lume_ui::anim::shell_animations().then_some(now) };
        }
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Segmented<'_, M> {
    delegate!();

    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Slide>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(Slide { at: self.at, from: 0.0, start: None })
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Fixed(TRACK_H))
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let inner = layout::Limits::new(Size::ZERO, Size::new(limits.max().width, SEGMENT_H));
        let mut x = INSET;
        let nodes = self
            .segments
            .iter_mut()
            .zip(&mut tree.children)
            .map(|(segment, tree)| {
                let node = segment.as_widget_mut().layout(tree, renderer, &inner).move_to(Point::new(x, INSET));
                x += node.size().width;
                node
            })
            .collect();
        layout::Node::with_children(Size::new(x + INSET, TRACK_H), nodes)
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
        for ((segment, tree), layout) in self.segments.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            segment.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        }
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            let slide = tree.state.downcast_mut::<Slide>();
            if slide.start.is_some_and(|start| now.saturating_duration_since(start) >= SLIDE) {
                slide.start = None;
            }
            if slide.start.is_some() {
                shell.request_redraw();
            }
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
        let scale = style.scale_factor as f32;
        let Track { well, chip, dark } = self.track;
        draw_plate(renderer, layout.bounds(), well, &Relief::sunken(dark), scale);
        let places: Vec<Rectangle> = layout.children().map(|l| l.bounds()).collect();
        let position = tree.state.downcast_ref::<Slide>().position(Instant::now());
        let from = places[(position.floor() as usize).min(places.len() - 1)];
        let to = places[(position.ceil() as usize).min(places.len() - 1)];
        let t = position.fract();
        let place = Rectangle { x: from.x + (to.x - from.x) * t, width: from.width + (to.width - from.width) * t, ..from };
        // Its own layer: a mesh is drawn over a layer's quads, the track's line among them.
        renderer.with_layer(layout.bounds().expand(4.0), |renderer| {
            draw_plate(renderer, place, chip, &Relief::raised(dark), scale);
        });
        renderer.with_layer(layout.bounds(), |renderer| {
            for ((segment, tree), layout) in self.segments.iter().zip(&tree.children).zip(layout.children()) {
                segment.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            }
        });
    }
}

/// A vertical line one physical pixel wide, as tall as it can be.
pub fn rule<'a, M: 'a>(color: Color) -> Element<'a, M> {
    Element::new(Rule { color })
}

struct Rule {
    color: Color,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Rule {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(0.0), Length::Fill)
    }
    fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.resolve(0.0, Length::Fill, Size::ZERO))
    }
    fn draw(
        &self,
        _: &Tree,
        renderer: &mut cosmic::Renderer,
        _: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        let scale = style.scale_factor as f32;
        let b = layout.bounds();
        let bounds = on_grid(Rectangle { width: 1.0 / scale, ..b }, scale);
        renderer.fill_quad(renderer::Quad { bounds, ..Default::default() }, Background::Color(self.color));
    }
}

/// What a segment holds, in the middle of `width`.
pub fn segment<'a, M: Clone + 'a>(label: impl Into<Element<'a, M>>, width: f32, ink: Color, on_press: M) -> Element<'a, M> {
    let label = widget::container(label).width(Length::Fill).height(Length::Fill).align_x(Alignment::Center).align_y(Alignment::Center);
    widget::button::custom(label).on_press(on_press).width(width).height(SEGMENT_H).padding(0).class(face(ink)).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_press_shows_then_lets_go_and_stops() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut p = Press::default();
        assert!(!p.tick(t0));
        assert!(p.turn(true, true, t0));
        assert!(!p.turn(true, true, t0));
        assert!(p.tick(ms(35)));
        let half = p.at(ms(35)).1;
        assert!(half > 0.5 && half < 1.0);
        // Let go half way: from where it was, never past the ends.
        assert!(p.turn(true, false, ms(35)));
        assert_eq!(p.at(ms(35)).1, half);
        assert!(p.at(ms(100)).1 < half && p.at(ms(100)).1 > 0.0);
        assert!(!p.tick(ms(195)));
        assert_eq!(p.at(ms(195)), (1.0, 0.0));
    }

    #[test]
    fn a_raised_key_goes_flat_as_it_is_pressed() {
        let c = |v: f32| Color { r: v, g: v, b: v, a: 1.0 };
        let shadow = Shadow { color: c(0.0), ..Default::default() };
        let relief = lume_ui::relief::Relief {
            fill: [Color::TRANSPARENT; 3],
            mid: 0.5,
            ring: Color::TRANSPARENT,
            top: Color::TRANSPARENT,
            bottom: Color::TRANSPARENT,
            wire: Color::TRANSPARENT,
            shadows: [shadow; 2],
            lens: None,
        };
        let key = Raised { rest: [c(0.9), c(0.8)], hover: [c(1.0); 2], pressed: [c(0.5); 2], relief, radius: 0.0 };
        assert_eq!((key.at(0.0, 0.0).fill[0], key.at(0.0, 0.0).fill[2]), (c(0.9), c(0.8)));
        assert_eq!(key.at(1.0, 0.0).fill, [c(1.0); 3]);
        assert_eq!((key.at(1.0, 1.0).fill, key.at(1.0, 1.0).shadows[0].color.a), ([c(0.5); 3], 0.0));
        assert!((key.at(1.0, 0.5).shadows[1].color.a - 0.5).abs() < 1e-4);
    }

    #[test]
    fn the_raised_mode_slides_without_passing_its_end() {
        let t0 = Instant::now();
        let s = Slide { at: 1, from: 0.0, start: Some(t0) };
        let mut last = 0.0;
        for n in 0..=25 {
            let x = s.position(t0 + Duration::from_millis(10 * n));
            assert!((last..=1.0).contains(&x));
            last = x;
        }
        assert_eq!(last, 1.0);
    }

    #[test]
    fn the_line_is_lit_from_the_top_left() {
        let d = std::f32::consts::FRAC_1_SQRT_2;
        let (near, far, side) = (Vector::new(-d, -d), Vector::new(d, d), Vector::new(d, -d));
        let e = raised(true);
        assert!((e.at(near).a - 0.29).abs() < 1e-4);
        assert!(e.at(near).a > e.at(far).a && e.at(far).a > e.at(side).a);
        let e = sunken(false);
        assert_eq!((e.at(near).r, e.at(far).r), (0.0, 1.0));
        assert!((e.at(near).a - 0.10).abs() < 1e-4 && (e.at(far).a - 0.25).abs() < 1e-4 && e.at(side).a < 1e-4);
    }

    #[test]
    fn the_line_is_one_pixel_inside_a_plate_on_the_grid() {
        let b = on_grid(Rectangle { x: 15.2, y: 160.1, width: 65.0, height: 65.0 }, 1.6);
        assert_eq!(b.width * 1.6, 104.0);
        let m = line(b, b.width / 2.0, 0.625, raised(true));
        let top = m.vertices.iter().map(|v| v.position[1]).fold(f32::MAX, f32::min);
        assert!((top - (b.y - 0.3125)).abs() < 1e-3);
        assert!(m.indices.iter().all(|i| (*i as usize) < m.vertices.len()));
    }

    /// Of two keys, the one with the keyboard hears the space bar, once however
    /// long it is held. Enter, a letter and the space bar with a modifier are
    /// nobody's here; and a click does not leave it the keyboard.
    #[test]
    fn the_space_bar_is_of_the_key_with_the_keyboard() {
        use cosmic::iced::advanced::clipboard;
        use cosmic::iced::advanced::renderer::Headless;
        use cosmic::iced::advanced::widget::operation::{Outcome, focusable};
        use cosmic::iced::event::Status;
        use cosmic::iced::keyboard::{Key, Location, Modifiers, key};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let c = [Color::WHITE; 2];
        let relief = lume_ui::relief::Relief {
            fill: [Color::TRANSPARENT; 3],
            mid: 0.5,
            ring: Color::TRANSPARENT,
            top: Color::TRANSPARENT,
            bottom: Color::TRANSPARENT,
            wire: Color::TRANSPARENT,
            shadows: [FLAT; 2],
            lens: None,
        };
        let plate = Raised { rest: c, hover: c, pressed: c, relief, radius: 4.0 };
        let one = |clicked: &'static str, space: &'static str| {
            let button = widget::button::custom(widget::Space::new()).on_press(clicked).width(40).height(40).padding(0);
            raised_key(button, plate, space)
        };
        let view: Element<'_, &str> = widget::row::with_children(vec![one("click 1", "space 1"), one("click 2", "space 2")]).into();
        let mut ui = UserInterface::build(view, Size::new(200.0, 100.0), Cache::default(), &mut renderer);
        let press = |key: Key, modifiers: Modifiers, repeat: bool| {
            Event::Keyboard(keyboard::Event::KeyPressed {
                modified_key: key.clone(),
                key,
                physical_key: key::Physical::Code(key::Code::Space),
                location: Location::Standard,
                modifiers,
                text: None,
                repeat,
            })
        };
        let space = || Key::Character(" ".into());
        let send = |ui: &mut UserInterface<'_, &'static str, _, _>, renderer: &mut _, events: &[Event], at: mouse::Cursor| {
            let mut messages = Vec::new();
            let (_, status) = ui.update(events, at, renderer, &mut clipboard::Null, &mut messages);
            (messages, status.last() == Some(&Status::Captured))
        };
        let step = |ui: &mut UserInterface<'_, &'static str, _, _>, renderer: &_| {
            let mut focus: Box<dyn Operation<()>> = Box::new(focusable::focus_next());
            loop {
                ui.operate(renderer, focus.as_mut());
                match focus.finish() {
                    Outcome::Chain(next) => focus = next,
                    Outcome::None | Outcome::Some(()) => break,
                }
            }
        };
        let away = mouse::Cursor::Unavailable;
        assert_eq!(send(&mut ui, &mut renderer, &[press(space(), Modifiers::empty(), false)], away), (vec![], false), "of nobody");
        for of in ["space 1", "space 2"] {
            step(&mut ui, &renderer);
            assert_eq!(send(&mut ui, &mut renderer, &[press(space(), Modifiers::empty(), false)], away), (vec![of], true));
            assert_eq!(send(&mut ui, &mut renderer, &[press(space(), Modifiers::empty(), true)], away), (vec![], true), "held");
            for (key, modifiers) in [(Key::Named(key::Named::Enter), Modifiers::empty()), (Key::Character("7".into()), Modifiers::empty()), (space(), Modifiers::CTRL)] {
                assert_eq!(send(&mut ui, &mut renderer, &[press(key.clone(), modifiers, false)], away), (vec![], false), "{key:?}");
            }
        }
        let on_it = mouse::Cursor::Available(Point::new(60.0, 20.0));
        let click = [Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)), Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))];
        assert_eq!(send(&mut ui, &mut renderer, &click, on_it).0, ["click 2"]);
        assert_eq!(send(&mut ui, &mut renderer, &[press(space(), Modifiers::empty(), false)], away), (vec![], false), "after a click");
    }
}
