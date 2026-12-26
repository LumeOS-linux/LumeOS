//! Capsules: the floating controls of a unified toolbar (macOS Tahoe), and
//! of flashshot's editor. A round-ended plate, a soft shadow and the shell's
//! specular rim (GlassRim.qml), one physical pixel wide and crisp at any
//! scale; a group holds several controls with a hairline between them.
//!
//! The material is OPAQUE. Translucency of an app's own (a fixed alpha, a
//! "Mica" or "glass" look) is disabled by default so window transparency stays
//! controlled by Settings > Window Decorations > Opacity, which covers
//! the whole window, capsules included. The material is read from ONE place,
//! settings.json `glass_material`, never chosen per app, so if other
//! materials are ever added they arrive in every app at once and no
//! caller changes. Today it has one value: `opaque`.

use cosmic::Element;
use cosmic::iced::advanced::graphics::color::pack;
use cosmic::iced::advanced::graphics::mesh::{Indexed, Mesh, Renderer as _, SolidVertex2D};
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, mouse, overlay};
use cosmic::iced::{Background, Border, Color, Event, Length, Point, Rectangle, Shadow, Size, Transformation, Vector};
use cosmic::widget;

use crate::palette::over;

use crate::tokens::glass as t;
// The sizes, in `tokens::glass` (and there, every other value drawn here).
pub use t::{CAPSULE_H, CAPSULE_PAD, ITEM};
use t::{DIVIDER_H, GROUP_GAP, SHADOW_BLUR, SHADOW_Y};

/// What a capsule is made of: settings.json `glass_material`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Material {
    /// A flat, opaque plate.
    #[default]
    Opaque,
}

impl Material {
    /// The material now, from settings.json.
    pub fn current() -> Material {
        let s = crate::theme::settings();
        Material::parse(s.as_ref().and_then(|v| v.get("glass_material")?.as_str()))
    }

    /// Any value, or none, is `Opaque` today; an unknown one is logged, so a
    /// setting written ahead of its material is seen.
    pub fn parse(value: Option<&str>) -> Material {
        match value {
            None | Some("opaque") => Material::Opaque,
            Some(other) => {
                log::warn!("glass_material {other:?} is not a material lume has; opaque");
                Material::Opaque
            }
        }
    }
}

/// A capsule's colours, on light or dark.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    pub fill: Color,
    /// A 1 px outline under the rim, where the rim alone would vanish (a
    /// white rim on a white plate, on light).
    pub edge: Option<Color>,
    /// The rim's tone and its alpha at the lit (hi) and the dark (lo) diagonal.
    pub rim: Color,
    pub rim_hi: f32,
    pub rim_lo: f32,
    pub shadow: Color,
    /// The hairline between a group's controls.
    pub divider: Color,
    /// A control's plate under the pointer, and pressed.
    pub hover: Color,
    pub pressed: Color,
    /// Text and symbolic icons on the capsule.
    pub fg: Color,
    pub dark: bool,
    /// The light along a widget's edge in place of the rim ([`Look::lensed`]).
    pub lens: Option<crate::relief::Lens>,
}

impl Look {
    pub fn new(dark: bool, material: Material) -> Look {
        match material {
            Material::Opaque if dark => {
                // flashshot's glass over its canvas, made opaque; its rim.
                use t::dark as d;
                let fill = d::FILL;
                Look {
                    fill,
                    edge: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.09)),
                    rim: Color::WHITE,
                    rim_hi: d::RIM_HI,
                    rim_lo: d::RIM_LO,
                    shadow: d::SHADOW,
                    divider: over(fill, Color::WHITE, d::DIVIDER),
                    hover: over(fill, Color::WHITE, d::HOVER),
                    pressed: over(fill, Color::WHITE, d::PRESSED),
                    fg: d::FG,
                    dark,
                    lens: None,
                }
            }
            Material::Opaque => {
                // A white plate on the white toolbar: the shadow and a faint
                // outline carry its shape; Theme.qml's light rim.
                use t::light as l;
                let fill = l::FILL;
                Look {
                    fill,
                    edge: Some(over(fill, Color::BLACK, l::EDGE)),
                    rim: Color::WHITE,
                    rim_hi: l::RIM_HI,
                    rim_lo: l::RIM_LO,
                    shadow: l::SHADOW,
                    divider: over(fill, Color::BLACK, l::DIVIDER),
                    hover: over(fill, Color::BLACK, l::HOVER),
                    pressed: over(fill, Color::BLACK, l::PRESSED),
                    fg: l::FG,
                    dark,
                    lens: None,
                }
            }
        }
    }

    /// Edged with the light of a widget's lens (`crate::relief::Lens`), as the
    /// popups' controls are, instead of the capsule's own rim.
    #[must_use]
    pub fn lensed(mut self) -> Look {
        self.lens = Some(crate::relief::Lens::raised(if self.dark { 1.0 } else { 0.0 }));
        if self.dark {
            self.edge = None;
        }
        self
    }

    /// The look now: the shell's mode, the configured material.
    pub fn current() -> Look {
        Look::new(crate::theme::is_dark(), Material::current())
    }
}

/// One capsule around `content` (a control, or a row of them).
pub fn capsule<'a, M: 'a>(content: impl Into<Element<'a, M>>, look: Look) -> Capsule<'a, M> {
    Capsule { content: content.into(), look, height: CAPSULE_H, pad: CAPSULE_PAD }
}

/// Several controls in one capsule, a hairline between each two (flashshot's
/// action capsule).
pub fn group<'a, M: 'a>(items: Vec<Element<'a, M>>, look: Look) -> Capsule<'a, M> {
    let children = interleave(items, || divider(look.divider));
    capsule(widget::row::with_children(children).align_y(cosmic::iced::Alignment::Center), look)
}

/// A control in a capsule: `content` (an icon, a label) on a round plate that
/// shows on hover and press.
pub fn button<'a, M: Clone + 'a>(content: impl Into<Element<'a, M>>, on_press: Option<M>, look: Look) -> Element<'a, M> {
    plate_button(content, on_press, look, false)
}

/// As [`button`], with an on state (the current view of a group, a menu
/// that is open): when `selected` the plate stays, at the pressed shade, and
/// deepens a little more under hover and press.
pub fn toggle_button<'a, M: Clone + 'a>(
    content: impl Into<Element<'a, M>>,
    selected: bool,
    on_press: Option<M>,
    look: Look,
) -> Element<'a, M> {
    plate_button(content, on_press, look, selected)
}

/// The plate's shades, at rest, hovered and pressed.
fn plates(look: &Look, selected: bool) -> (Color, Color, Color) {
    let clear = Color { a: 0.0, ..look.fill };
    if selected {
        let deeper = |a: f32| crate::palette::over(look.pressed, look.fg, a);
        (look.pressed, deeper(t::SELECTED_HOVER), deeper(t::SELECTED_PRESSED))
    } else {
        (clear, look.hover, look.pressed)
    }
}

fn plate_button<'a, M: Clone + 'a>(
    content: impl Into<Element<'a, M>>,
    on_press: Option<M>,
    look: Look,
    selected: bool,
) -> Element<'a, M> {
    let style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = (ITEM / 2.0).into();
        s.icon_color = Some(look.fg);
        s.text_color = Some(look.fg);
        s
    };
    let (rest, hover, pressed) = plates(&look, selected);
    widget::button::custom(widget::container(content).center_x(Length::Fill).center_y(Length::Fill))
        .width(Length::Shrink)
        .height(ITEM)
        .padding([0.0, t::ITEM_PAD_X])
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest)),
            disabled: Box::new(move |_| style(rest)),
            hovered: Box::new(move |_, _| style(hover)),
            pressed: Box::new(move |_, _| style(pressed)),
        })
        .on_press_maybe(on_press)
        .into()
}

/// `items` with `sep()` between each two.
fn interleave<T>(items: Vec<T>, sep: impl Fn() -> T) -> Vec<T> {
    let mut out = Vec::with_capacity(items.len() * 2);
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            out.push(sep());
        }
        out.push(item);
    }
    out
}

fn divider<'a, M: 'a>(color: Color) -> Element<'a, M> {
    Element::new(Hairline { color })
}

/// `v` on the physical pixel grid of `scale`.
fn snap(v: f32, scale: f32) -> f32 {
    (v * scale).round() / scale
}

fn snap_rect(r: Rectangle, scale: f32) -> Rectangle {
    let (x, y) = (snap(r.x, scale), snap(r.y, scale));
    Rectangle { x, y, width: snap(r.x + r.width, scale) - x, height: snap(r.y + r.height, scale) - y }
}

/// The rim's brightness for an edge whose outward normal points at `theta`
/// degrees (math: 0 right, 90 up): cos² of its angle to the 135/315 diagonal
/// (GlassRim.qml), 0..=1.
fn rim_k(theta: f32) -> f32 {
    (theta - t::RIM_LIGHT).to_radians().cos().powi(2)
}

/// The specular rim of a rounded rect as a mesh (flashshot's paint_glass_rim):
/// across the edge the alpha is a tent one physical pixel wide on each side,
/// peaking half a pixel inside the edge, the centre of the first row of a
/// pixel-aligned rect, so a straight edge is one crisp row at any scale and a
/// curve fades over its neighbours. Along the edge the brightness follows the
/// edge's direction: one value on a straight side, the swing on the corners.
/// Absolute logical coordinates; `rect` on the pixel grid.
fn rim_mesh(rect: Rectangle, radius: f32, scale: f32, look: &Look) -> Indexed<SolidVertex2D> {
    const SEG: usize = 16;
    let px = 1.0 / scale;
    let r = radius.min(rect.width / 2.0).min(rect.height / 2.0);
    let (right, bottom) = (rect.x + rect.width, rect.y + rect.height);
    // Corner centres and the screen angle (y down) each arc starts at.
    let corners = [
        (Point::new(right - r, rect.y + r), -90.0_f32),
        (Point::new(right - r, bottom - r), 0.0),
        (Point::new(rect.x + r, bottom - r), 90.0),
        (Point::new(rect.x + r, rect.y + r), 180.0),
    ];
    let clear = pack(Color { a: 0.0, ..look.rim });
    let mut vertices = Vec::with_capacity(4 * (SEG + 1) * 3);
    for (c, a0) in corners {
        for i in 0..=SEG {
            let a = (a0 + 90.0 * i as f32 / SEG as f32).to_radians();
            let n = Vector::new(a.cos(), a.sin());
            let theta = (-n.y).atan2(n.x).to_degrees();
            let alpha = look.rim_lo + (look.rim_hi - look.rim_lo) * rim_k(theta);
            let at = |d: f32| [c.x + n.x * d, c.y + n.y * d];
            vertices.push(SolidVertex2D { position: at(r + 0.5 * px), color: clear });
            vertices.push(SolidVertex2D { position: at(r - 0.5 * px), color: pack(Color { a: alpha, ..look.rim }) });
            vertices.push(SolidVertex2D { position: at(r - 1.5 * px), color: clear });
        }
    }
    let count = (vertices.len() / 3) as u32;
    let mut indices = Vec::with_capacity(count as usize * 12);
    for i in 0..count {
        let j = (i + 1) % count;
        let (o0, m0, i0) = (3 * i, 3 * i + 1, 3 * i + 2);
        let (o1, m1, i1) = (3 * j, 3 * j + 1, 3 * j + 2);
        indices.extend_from_slice(&[o0, m0, o1, m0, m1, o1, m0, i0, m1, i0, i1, m1]);
    }
    Indexed { vertices, indices }
}

/// A capsule: see [`capsule`] and [`group`].
pub struct Capsule<'a, M> {
    content: Element<'a, M>,
    look: Look,
    height: f32,
    pad: f32,
}

impl<M> Capsule<'_, M> {
    /// A taller or shorter capsule (the radius stays half the height).
    pub fn height(mut self, height: f32) -> Self {
        self.height = height;
        self
    }

    /// Room at each end, between the edge and the content.
    pub fn padding(mut self, pad: f32) -> Self {
        self.pad = pad;
        self
    }
}

impl<'a, M: 'a> From<Capsule<'a, M>> for Element<'a, M> {
    fn from(c: Capsule<'a, M>) -> Self {
        Element::new(c)
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Capsule<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Fixed(self.height))
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let inner = layout::Limits::new(Size::ZERO, Size::new((limits.max().width - 2.0 * self.pad).max(0.0), self.height));
        let child = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &inner);
        let size = child.size();
        // Never narrower than tall: a lone control makes a circle.
        let width = (size.width + 2.0 * self.pad).max(self.height);
        let child = child.move_to(Point::new((width - size.width) / 2.0, (self.height - size.height) / 2.0));
        layout::Node::with_children(limits.resolve(Length::Shrink, self.height, Size::new(width, self.height)), vec![child])
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        let child = layout.children().next().unwrap();
        self.content.as_widget_mut().operate(&mut tree.children[0], child, renderer, operation);
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut cosmic::iced::advanced::clipboard::DndDestinationRectangles,
    ) {
        if let Some(child) = layout.children().next() {
            let child = child.with_virtual_offset(layout.virtual_offset());
            self.content.as_widget().drag_destinations(&tree.children[0], child, renderer, dnd_rectangles);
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
        let child = layout.children().next().unwrap();
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, child, cursor, renderer, clipboard, shell, viewport);
        // A press on the capsule's own plate is the capsule's: it never
        // reaches the toolbar under it (where it would move the window).
        if !shell.is_event_captured()
            && matches!(event, Event::Mouse(mouse::Event::ButtonPressed(_)))
            && cursor.is_over(layout.bounds())
        {
            shell.capture_event();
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
        let child = layout.children().next().unwrap();
        self.content.as_widget().mouse_interaction(&tree.children[0], child, cursor, viewport, renderer)
    }
    #[allow(clippy::needless_update)]
    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout.children().next().unwrap(), &tree.children[0], cursor)
    }

    /// lume: all of it: no press goes through.
    #[cfg(feature = "a11y")]
    fn a11y_covers(
        &self,
        layout: Layout<'_>,
        state: &Tree,
        out: &mut Vec<cosmic::iced_accessibility::Over>,
    ) {
        let b = layout.bounds();
        out.push(cosmic::iced_accessibility::Over::new(
            b.x,
            b.y,
            b.width,
            b.height,
            cosmic::iced_accessibility::Cover::Taken,
        ));
        self.content.as_widget().a11y_covers(layout.children().next().unwrap(), &state.children[0], out);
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
        let scale = (style.scale_factor as f32).max(0.5);
        let px = 1.0 / scale;
        let bounds = snap_rect(layout.bounds(), scale);
        let radius = bounds.height / 2.0;
        let look = &self.look;
        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: Border {
                    radius: radius.into(),
                    width: if look.edge.is_some() { px } else { 0.0 },
                    color: look.edge.unwrap_or(Color::TRANSPARENT),
                },
                shadow: Shadow { color: look.shadow, offset: Vector::new(0.0, SHADOW_Y), blur_radius: SHADOW_BLUR },
                snap: true,
                // Any field a newer iced adds keeps its default.
                ..renderer::Quad::default()
            },
            Background::Color(look.fill),
        );
        if let Some(lens) = look.lens {
            crate::relief::draw_lens(renderer, bounds, radius, lens, scale);
        } else {
            // On the grid, so the renderer moves the mesh by nothing (it snaps
            // a mesh by its clip's origin).
            let clip = snap_rect(bounds.expand(2.0 * px), scale);
            renderer.draw_mesh(Mesh::Solid {
                buffers: rim_mesh(bounds, radius, scale, look),
                transformation: Transformation::IDENTITY,
                clip_bounds: clip,
            });
        }
        let child = layout.children().next().unwrap();
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, child, cursor, viewport);
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let child = layout.children().next().unwrap();
        self.content.as_widget_mut().overlay(&mut tree.children[0], child, renderer, viewport, translation)
    }
}

/// The hairline between a group's controls: one physical pixel, on the grid.
struct Hairline {
    color: Color,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Hairline {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(1.0 + 2.0 * GROUP_GAP), Length::Fixed(DIVIDER_H))
    }
    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.resolve(1.0 + 2.0 * GROUP_GAP, DIVIDER_H, Size::new(1.0 + 2.0 * GROUP_GAP, DIVIDER_H)))
    }
    /// A line: nothing to tell, and that is all of it.
    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, _: Layout<'_>, _: &Tree, _: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        cosmic::iced_accessibility::A11yTree::default()
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let scale = (style.scale_factor as f32).max(0.5);
        let b = layout.bounds();
        let x = snap(b.center_x() - 0.5 / scale, scale);
        let line = snap_rect(Rectangle { x, y: b.y, width: 1.0 / scale, height: b.height }, scale);
        renderer.fill_quad(renderer::Quad { bounds: line, snap: true, ..renderer::Quad::default() }, Background::Color(self.color));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_material_from_one_place() {
        for v in [None, Some("opaque"), Some("vivid"), Some("tinted")] {
            assert_eq!(Material::parse(v), Material::Opaque);
        }
        for dark in [false, true] {
            let l = Look::new(dark, Material::Opaque);
            // Opaque by rule: no alpha of the app's own on the plate.
            assert_eq!(l.fill.a, 1.0);
            assert!(l.divider != l.fill && l.hover != l.fill && l.rim_hi > l.rim_lo);
            assert_eq!(l.dark, dark);
        }
        // Light: a white rim on a white plate needs the outline.
        assert!(Look::new(false, Material::Opaque).edge.is_some());
    }

    #[test]
    fn the_rim_is_lit_on_one_diagonal() {
        // Top-left and bottom-right catch the light, the other two do not,
        // and every straight side holds the same value.
        assert!((rim_k(135.0) - 1.0).abs() < 1e-6 && (rim_k(315.0) - 1.0).abs() < 1e-6);
        assert!(rim_k(45.0) < 1e-6 && rim_k(225.0) < 1e-6);
        for side in [0.0, 90.0, 180.0, 270.0] {
            assert!((rim_k(side) - 0.5).abs() < 1e-6);
        }
    }

    #[test]
    fn the_rim_is_one_crisp_physical_pixel() {
        let look = Look::new(true, Material::Opaque);
        for scale in [1.0_f32, 1.25, 1.5, 2.0] {
            let px = 1.0 / scale;
            let rect = snap_rect(Rectangle { x: 10.3, y: 7.7, width: 120.4, height: CAPSULE_H }, scale);
            // The rect lands on the grid.
            for v in [rect.x, rect.y, rect.x + rect.width, rect.y + rect.height] {
                assert!(((v * scale) - (v * scale).round()).abs() < 1e-3, "{v} at {scale}");
            }
            let m = rim_mesh(rect, rect.height / 2.0, scale, &look);
            assert_eq!(m.vertices.len(), 4 * 17 * 3);
            assert_eq!(m.indices.len(), m.vertices.len() / 3 * 12);
            // The top straight side: the last vertex of the top-left arc and the
            // first of the top-right one. Its peak sits half a pixel inside the
            // top edge, its tent a pixel each way, its colour the same at both ends.
            let first_top_right = &m.vertices[..3];
            let last_top_left = &m.vertices[m.vertices.len() - 3..];
            for t in [first_top_right, last_top_left] {
                assert!((t[0].position[1] - (rect.y - 0.5 * px)).abs() < 1e-4);
                assert!((t[1].position[1] - (rect.y + 0.5 * px)).abs() < 1e-4);
                assert!((t[2].position[1] - (rect.y + 1.5 * px)).abs() < 1e-4);
                assert_eq!(t[0].color.components()[3], 0.0);
            }
            let a = |v: &SolidVertex2D| v.color.components()[3];
            assert!((a(&first_top_right[1]) - a(&last_top_left[1])).abs() < 1e-4);
            assert!(a(&first_top_right[1]) > 0.0);
        }
    }

    #[test]
    fn a_group_has_a_hairline_between_each_two() {
        assert_eq!(interleave(vec![1, 2, 3], || 0), vec![1, 0, 2, 0, 3]);
        assert_eq!(interleave(vec![7], || 0), vec![7]);
        assert!(interleave(Vec::<i32>::new(), || 0).is_empty());
    }

    #[test]
    fn a_selected_button_keeps_its_plate_and_deepens() {
        for dark in [false, true] {
            let look = Look::new(dark, Material::Opaque);
            let (rest, hover, pressed) = plates(&look, false);
            assert_eq!(rest.a, 0.0);
            assert_eq!((hover, pressed), (look.hover, look.pressed));
            let (rest, hover, pressed) = plates(&look, true);
            assert_eq!(rest, look.pressed);
            let lum = |c: Color| c.r + c.g + c.b;
            // Toward the ink: darker on light, lighter on dark, step by step.
            let toward = |a: Color, b: Color| if dark { lum(b) > lum(a) } else { lum(b) < lum(a) };
            assert!(toward(rest, hover) && toward(hover, pressed));
        }
    }
}
