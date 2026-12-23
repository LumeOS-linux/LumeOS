// SPDX-License-Identifier: GPL-3.0-or-later
//! One icon with its label: the cell of the grid, of the search results and
//! of an open folder.
//!
//! The tile senses the pointer itself and keeps its fades in the
//! `widget::Tree`, so a hover neither sends a message nor rebuilds the 4K
//! view: it only asks for the frames it needs. Everything that moves is done
//! in the drawing (layout never changes) and with no layer of its own, so a
//! page of tiles stays in ONE `iced_wgpu` layer.
//!
//! Icons may be scaled; labels never are, they only move by whole physical
//! pixels and fade (a scaled or sub-pixel-shifted glyph is rasterized again).

use std::rc::Rc;
use std::time::Instant;

use cosmic::Element;
use cosmic::iced::core::widget::{Tree, tree};
use cosmic::iced::core::{
    Clipboard, Layout, Renderer as _, Shell, Widget, layout, renderer,
};
use cosmic::iced::{
    Background, Border, Color, Event, Length, Point, Rectangle, Shadow, Size, Transformation, Vector, mouse,
    touch, window,
};
use lume_ui::scroll::snap_offset;

use crate::Message;
use crate::folder;
use crate::hover::{self, Hover};
use crate::motion::{Entrance, FolderMotion, Level, lerp_rect, smoothstep};

/// How much a pressed icon shrinks; a hovered one grows by `crate::hover`.
const PRESS_ZOOM: f32 = 0.06;
/// How much a pressed icon darkens.
const PRESS_DIM: f32 = 0.24;
/// An icon's corner radius, as a share of its side.
pub const ICON_RADIUS: f32 = 0.235;
/// The ring of a folder about to be made, around the icon.
const RING_OUTSET: f32 = 7.0;

#[derive(Debug, Clone, Copy)]
pub struct TileGeometry {
    /// What the tile takes in the grid; all of it answers the pointer.
    pub cell: Size,
    /// The lit card's distance from the cell's edges, and its corners.
    pub inset: f32,
    pub radius: f32,
    /// Between the icon and the label.
    pub gap: f32,
    /// A line of the label, when the icon keeps its place whatever the label
    /// takes. Without it the two are centered as one block.
    pub line: Option<f32>,
}

#[derive(Debug, Clone, Copy)]
pub struct TilePaint {
    pub hover: Color,
    pub selected: Color,
    /// The same under the pointer.
    pub selected_lit: Color,
    pub selected_edge: Color,
    /// Cast by a lit icon, if it has any colour; none for a folder's tile,
    /// which has its own.
    pub icon_shadow: Option<Color>,
    /// The ring of a merge target.
    pub ring: Color,
    pub ring_edge: Color,
}

/// What the tile has to do with a folder that is open.
#[derive(Debug, Clone, Default)]
pub enum Role {
    #[default]
    Plain,
    /// The closed folder the open card came out of: the card is its icon.
    Source(Rc<FolderMotion>),
    /// The `index`-th app of the folder, in the open card. `tile_icon` is the
    /// size of the folder's icon on the grid.
    Inside { motion: Rc<FolderMotion>, index: usize, tile_icon: f32 },
}

pub struct Tile<'a> {
    icon: Element<'a, Message>,
    label: Element<'a, Message>,
    geometry: TileGeometry,
    paint: TilePaint,
    selected: bool,
    merging: bool,
    held: bool,
    animate: bool,
    role: Role,
    entrance: Option<Rc<Entrance>>,
    on_press: Message,
    on_right_press: Message,
}

impl<'a> Tile<'a> {
    pub fn new(
        icon: impl Into<Element<'a, Message>>,
        label: impl Into<Element<'a, Message>>,
        geometry: TileGeometry,
        paint: TilePaint,
        on_press: Message,
        on_right_press: Message,
    ) -> Self {
        Self {
            icon: icon.into(),
            label: label.into(),
            geometry,
            paint,
            selected: false,
            merging: false,
            held: false,
            animate: true,
            role: Role::Plain,
            entrance: None,
            on_press,
            on_right_press,
        }
    }

    /// Lit by the keyboard.
    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    /// An icon held over it would make (or join) a folder.
    pub fn merging(mut self, merging: bool) -> Self {
        self.merging = merging;
        self
    }

    /// Its menu is open: lit as under the pointer, wherever that is.
    pub fn held(mut self, held: bool) -> Self {
        self.held = held;
        self
    }

    pub fn animate(mut self, animate: bool) -> Self {
        self.animate = animate;
        self
    }

    pub fn role(mut self, role: Role) -> Self {
        self.role = role;
        self
    }

    /// Spreads out of (and back into) place with the Launchpad.
    pub fn entrance(mut self, entrance: Rc<Entrance>) -> Self {
        self.entrance = Some(entrance);
        self
    }
}

#[derive(Debug)]
struct State {
    hover: Hover,
    select: Level,
    press: Level,
    merge: Level,
    /// The frame being drawn.
    now: Instant,
}

impl State {
    fn new(selected: bool, merging: bool) -> Self {
        Self {
            hover: Hover::default(),
            select: Level::hover(selected),
            press: Level::press(),
            merge: Level::hover(merging),
            now: Instant::now(),
        }
    }

    fn running(&self, now: Instant) -> bool {
        self.hover.moving() || [&self.select, &self.press, &self.merge].iter().any(|l| l.running(now))
    }
}

impl Widget<Message, cosmic::Theme, cosmic::Renderer> for Tile<'_> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::new(self.selected, self.merging))
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.icon), Tree::new(&self.label)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut [&mut self.icon, &mut self.label]);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.geometry.cell.width), Length::Fixed(self.geometry.cell.height))
    }

    /// The icon over the label.
    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, _limits: &layout::Limits) -> layout::Node {
        let TileGeometry { cell, inset, gap, line, .. } = self.geometry;
        let room = Size::new((cell.width - 2.0 * inset - 8.0).max(0.0), (cell.height - 2.0 * inset - 16.0).max(0.0));
        let icon = self.icon.as_widget_mut().layout(
            &mut tree.children[0],
            renderer,
            &layout::Limits::new(Size::ZERO, room),
        );
        let below = Size::new(room.width, (room.height - icon.size().height - gap).max(0.0));
        let label = self.label.as_widget_mut().layout(
            &mut tree.children[1],
            renderer,
            &layout::Limits::new(Size::ZERO, below),
        );
        let (i, l) = (icon.size(), label.size());
        let top = match line {
            Some(line) => ((cell.height - i.height - gap - line) / 2.0).round().max(inset),
            None => ((cell.height - i.height - gap - l.height) / 2.0).max(0.0),
        };
        layout::Node::with_children(
            cell,
            vec![
                icon.move_to(Point::new((cell.width - i.width) / 2.0, top)),
                label.move_to(Point::new((cell.width - l.width) / 2.0, top + i.height + gap)),
            ],
        )
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<State>();
        // In a card still flying the icons are not where they are laid out.
        let flying = matches!(&self.role, Role::Inside { motion, .. } if !motion.is_settled_enough());
        let over = !flying && cursor.is_over(layout.bounds());
        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                let now = *now;
                state.now = now;
                // Sensed here too: a page or a card can slide under a pointer
                // that does not move.
                state.hover.set(over || self.held, self.animate);
                if state.hover.moving() {
                    state.hover.tick(now, &hover::now());
                }
                state.select.set(self.selected, now, self.animate);
                state.merge.set(self.merging, now, self.animate);
                if !over {
                    state.press.set(false, now, self.animate);
                }
                if state.running(now) {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft)
            | Event::Touch(touch::Event::FingerMoved { .. }) => {
                if state.hover.set(over || self.held, self.animate) {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerPressed { .. })
                if over =>
            {
                state.press.set(true, Instant::now(), self.animate);
                shell.request_redraw();
                shell.publish(self.on_press.clone());
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. }) => {
                if state.press.set(false, Instant::now(), self.animate) {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) if over => {
                shell.publish(self.on_right_press.clone());
                shell.capture_event();
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) { mouse::Interaction::Pointer } else { mouse::Interaction::None }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let mut parts = layout.children();
        let (Some(icon), Some(label)) = (parts.next(), parts.next()) else {
            return;
        };
        let now = state.now;
        let feel = hover::now();
        // The icon may go past (a spring under 1 of damping in
        // [launchpad.hover]); its card and shadow light up to 1 and no more.
        let hover = state.hover.value();
        let lit_hover = hover.clamp(0.0, 1.0);
        let select = state.select.value(now);
        let press = state.press.value(now);
        let merge = state.merge.value(now);
        let lit = lit_hover.max(select);

        // Where the Launchpad's entrance puts a point of the settled grid.
        let (zoom, center) = match &self.entrance {
            Some(entrance) => (entrance.zoom(), entrance.center()),
            None => (1.0, Point::ORIGIN),
        };
        let spread = |p: Point| center + (p - center) * zoom;

        let pixels = style.scale_factor as f32;
        let icon_rest = on_pixels(icon.bounds(), pixels);
        let label_rest = label.bounds();
        let mut icon_now = around(spread(icon_rest.center()), icon_rest.size(), zoom);
        let mut label_by = spread(label_rest.center()) - label_rest.center();
        let mut label_alpha = 1.0;
        let mut card_alpha = 1.0;
        let mut icon_alpha = 1.0;
        if let Role::Inside { motion, index, tile_icon } = &self.role {
            let frame = motion.frame();
            if frame.progress < 1.0 {
                let from = folder::mini_slot(*index, *tile_icon, frame.origin);
                if *index >= folder::MINI_CAP {
                    icon_alpha = smoothstep(0.0, 0.5, frame.progress);
                }
                icon_now = lerp_rect(from, icon_rest, frame.progress);
                label_by = Vector::new(
                    icon_now.center_x() - icon_rest.center_x(),
                    icon_now.y + icon_now.height - (icon_rest.y + icon_rest.height),
                );
                card_alpha = frame.progress;
                label_alpha = frame.text();
            }
        }
        icon_now = around(
            icon_now.center(),
            icon_now.size(),
            1.0 + grown(icon_rest.width, feel.zoom, pixels) * hover
                - grown(icon_rest.width, PRESS_ZOOM, pixels) * press,
        );
        // Risen by whole pixels once there.
        icon_now.y -= (feel.lift * pixels).round() / pixels * hover;
        // Once lit it is at rest there, sharp again.
        let moving = state.running(now)
            || zoom != 1.0
            || match &self.role {
                Role::Inside { motion, .. } => motion.frame().progress < 1.0,
                _ => false,
            };

        renderer.with_motion(moving, |renderer| {
            // The card behind a lit tile.
            let card = mix(self.paint.hover.scale_alpha(lit_hover), mix(self.paint.selected, self.paint.selected_lit, lit_hover), select).scale_alpha(card_alpha);
            if card.a > 0.002 {
                let rest = layout.bounds().shrink(self.geometry.inset);
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: around(spread(rest.center()), rest.size(), zoom * feel.card(lit)),
                        border: Border {
                            radius: (self.geometry.radius * feel.card(lit)).into(),
                            width: if select > 0.0 { 1.0 } else { 0.0 },
                            color: self.paint.selected_edge.scale_alpha(select * card_alpha),
                        },
                        ..Default::default()
                    },
                    Background::Color(card),
                );
            }

            if let Role::Source(motion) = &self.role {
                motion.report_origin(icon_now);
                let shut = 1.0 - motion.progress();
                label_alpha = shut;
                icon_alpha = if motion.dissolves() { shut } else { 0.0 };
            }

            if icon_alpha > 0.005 {
                let corner = icon_now.width * ICON_RADIUS;
                if merge > 0.005 {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: icon_now.expand(RING_OUTSET),
                            border: Border {
                                radius: (corner + RING_OUTSET * 0.5).into(),
                                width: 2.0,
                                color: self.paint.ring_edge.scale_alpha(merge),
                            },
                            ..Default::default()
                        },
                        Background::Color(self.paint.ring.scale_alpha(merge)),
                    );
                }
                if let Some(shadow) = self.paint.icon_shadow
                    && shadow.a > 0.0
                    && lit * card_alpha > 0.005
                {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: icon_now,
                            border: Border { radius: corner.into(), ..Default::default() },
                            shadow: Shadow {
                                color: shadow.scale_alpha(lit * card_alpha),
                                offset: Vector::new(0.0, 5.0 * (1.0 + feel.shadow_grow * lit)),
                                blur_radius: 12.0 * (1.0 + feel.shadow_grow * lit),
                            },
                            ..Default::default()
                        },
                        Background::Color(Color::TRANSPARENT),
                    );
                }
                if press > 0.005 {
                    // Pictures are drawn over every quad of the layer, so a dim
                    // cannot be laid on the icon: it shows through it instead.
                    let solid = self.paint.icon_shadow.is_some();
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds: icon_now.shrink(1.0),
                            border: Border { radius: corner.into(), ..Default::default() },
                            ..Default::default()
                        },
                        Background::Color(Color::BLACK.scale_alpha(press * if solid { 1.0 } else { PRESS_DIM })),
                    );
                    if solid {
                        icon_alpha *= 1.0 - PRESS_DIM * press;
                    }
                }

                let laid = icon.bounds();
                let still = icon_now == icon_rest;
                // Far past the screen: what the icon holds is clipped in its own
                // coordinates, which the scale moves.
                let seen = viewport.expand(if still { 0.0 } else { 20_000.0 });
                let draw = |renderer: &mut cosmic::Renderer| {
                    self.icon.as_widget().draw(
                        &tree.children[0],
                        renderer,
                        theme,
                        style,
                        icon,
                        mouse::Cursor::Unavailable,
                        &seen,
                    );
                };
                faded(renderer, icon_alpha, |renderer| {
                    if still {
                        renderer.with_motion(false, draw);
                    } else {
                        let (to, from) = (icon_now.center(), laid.center());
                        let transformation = Transformation::translate(to.x, to.y)
                            * Transformation::scale(icon_now.width / laid.width.max(1.0))
                            * Transformation::translate(-from.x, -from.y);
                        renderer.with_transformation(transformation, draw);
                    }
                });
            }
        });

        faded(renderer, label_alpha, |renderer| {
            moved(renderer, label_by, viewport, |renderer, viewport| {
                self.label.as_widget().draw(
                    &tree.children[1],
                    renderer,
                    theme,
                    style,
                    label,
                    mouse::Cursor::Unavailable,
                    viewport,
                );
            });
        });
    }
}

impl<'a> From<Tile<'a>> for Element<'a, Message> {
    fn from(tile: Tile<'a>) -> Self {
        Element::new(tile)
    }
}

/// `rest` where it is drawn at rest: on whole pixels, as the renderer puts an
/// image there. What starts from anywhere else jumps as it starts.
fn on_pixels(rest: Rectangle, pixels: f32) -> Rectangle {
    let whole = |x: f32| (x * pixels).round() / pixels;
    Rectangle { x: whole(rest.x), y: whole(rest.y), width: whole(rest.width), height: whole(rest.height) }
}

/// About `zoom`, as the share of a side `rest` long that grows it by as many
/// whole pixels on each end: it comes to rest on pixels again, and sharp.
fn grown(rest: f32, zoom: f32, pixels: f32) -> f32 {
    let side = (rest * pixels).max(1.0);
    2.0 * (side * zoom / 2.0).round() / side
}

/// `size` times `scale`, centered on `center`.
fn around(center: Point, size: Size, scale: f32) -> Rectangle {
    let (w, h) = (size.width * scale, size.height * scale);
    Rectangle { x: center.x - w / 2.0, y: center.y - h / 2.0, width: w, height: h }
}

/// From `a` to `b`, alpha weighted: fading towards (or from) a clear colour
/// keeps the hue of the other one.
pub fn mix(a: Color, b: Color, t: f32) -> Color {
    let (wa, wb) = (a.a * (1.0 - t), b.a * t);
    let alpha = wa + wb;
    if alpha <= 0.0 {
        return Color::TRANSPARENT;
    }
    let channel = |x: f32, y: f32| (x * wa + y * wb) / alpha;
    Color { r: channel(a.r, b.r), g: channel(a.g, b.g), b: channel(a.b, b.b), a: alpha }
}

/// Draws `f` at `opacity`: not at all when clear, at no cost when opaque.
pub fn faded(renderer: &mut cosmic::Renderer, opacity: f32, f: impl FnOnce(&mut cosmic::Renderer)) {
    if opacity >= 0.995 {
        f(renderer);
    } else if opacity > 0.005 {
        renderer.with_opacity(opacity, f);
    }
}

/// Draws `f` moved by whole physical pixels: text keeps the glyphs it has.
pub fn moved(
    renderer: &mut cosmic::Renderer,
    by: Vector,
    viewport: &Rectangle,
    f: impl FnOnce(&mut cosmic::Renderer, &Rectangle),
) {
    let by = Vector::new(snap_offset(by.x), snap_offset(by.y));
    if by == Vector::ZERO {
        f(renderer, viewport);
    } else {
        let viewport = viewport.expand(by.x.abs().max(by.y.abs()));
        renderer.with_translation(by, |renderer| f(renderer, &viewport));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lit_icon_rests_on_whole_pixels() {
        for pixels in [1.0f32, 1.25, 1.5, 1.6, 2.0] {
            for side in [56.0f32, 84.0, 96.0, 97.3] {
                let rest = on_pixels(Rectangle { x: 100.3, y: 41.9, width: side, height: side }, pixels);
                let zoom = hover::HoverFeel::default().zoom;
                let lit = around(rest.center(), rest.size(), 1.0 + grown(rest.width, zoom, pixels));
                for v in [lit.x, lit.y, lit.width, lit.height] {
                    let v = v * pixels;
                    assert!((v - v.round()).abs() < 1e-2, "{v} at {pixels}, {side} wide");
                }
                assert!((lit.width / rest.width - 1.0 - zoom).abs() < 0.02);
            }
        }
    }

    #[test]
    fn a_fade_to_clear_keeps_its_hue() {
        let blue = Color::from_rgba(0.1, 0.3, 0.9, 0.5);
        let half = mix(Color::TRANSPARENT, blue, 0.5);
        assert!((half.b - 0.9).abs() < 1e-6 && (half.a - 0.25).abs() < 1e-6);
        assert_eq!(mix(Color::TRANSPARENT, Color::TRANSPARENT, 0.5), Color::TRANSPARENT);
        assert_eq!(mix(Color::WHITE, blue, 1.0), blue);
    }
}
