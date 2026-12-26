//! The user's desktop, small: the wallpaper with the bar, a window and the
//! Dock over it, for the pages that show what a choice does. It is drawn here
//! with the new look's colours, whole ones: nothing is caught from the screen
//! and nothing is seen through.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::advanced::{Renderer as _, renderer};
use cosmic::iced::border::Radius;
use cosmic::iced::widget::canvas;
use cosmic::iced::widget::image::Handle;
use cosmic::iced::{Background, Border, Color, ContentFit, Length, Point, Rectangle, Shadow, Size, Vector, mouse};
use cosmic::widget;
use lume_settings_core::wallpapers;
use lume_ui::palette::atop;
use lume_ui::tokens;

use crate::look::{Look, mix};
use crate::sections;

/// The three buttons of a small window's bar, as `lume_ui::shell::window`'s
/// are: minimize, maximize and close, a dot with its sign ([`signs`]) in a
/// square of `size`. They end at `right`, in the middle of `y`; gives the width
/// they take.
pub fn window_signs(frame: &mut canvas::Frame<cosmic::Renderer>, right: f32, y: f32, size: f32, (fill, ink): (Color, Color)) -> f32 {
    let t = &tokens::now().window;
    let k = size / t.button;
    let pen = canvas::Stroke::default().with_color(ink).with_width(t.sign_stroke * k).with_line_cap(canvas::LineCap::Round);
    let middles = [2.5, 1.5, 0.5].map(|n| Point::new(right - size * n, y));
    for middle in middles {
        frame.fill(&canvas::Path::circle(middle, t.disc / 2.0 * k), fill);
    }
    let [minimize, maximize, close] = middles;
    let (line, half, arm) = (t.sign_line / 2.0 * k, t.sign_square / 2.0 * k, t.sign_cross / 2.0 * k);
    let by = |at: Point, x: f32, y: f32| at + Vector::new(x, y);
    frame.stroke(&canvas::Path::line(by(minimize, -line, 0.0), by(minimize, line, 0.0)), pen);
    frame.stroke(&canvas::Path::rectangle(by(maximize, -half, -half), Size::new(half * 2.0, half * 2.0)), pen);
    for down in [-arm, arm] {
        frame.stroke(&canvas::Path::line(by(close, -arm, -down), by(close, arm, down)), pen);
    }
    3.0 * size
}

/// The dot and the sign of those three, in a window that has the focus or not.
pub fn signs(look: &Look, focused: bool) -> (Color, Color) {
    let w = &look.palette.window;
    if focused { (w.button, w.on_button) } else { (w.button_off, w.on_button_off) }
}

/// What is on the desktop, under the bar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shows {
    /// These settings, going on under the edge.
    Window,
    /// Nothing, over the Dock.
    Dock,
    /// The bar alone: the page puts the rest over it.
    Bar,
}

/// The wallpaper of the light theme and of the dark one, cut to `w` × `h`
/// pixels, and the files they are of. Reads files: not for the UI's thread.
pub fn walls(w: u32, h: u32) -> [(String, Option<Handle>); 2] {
    let status = wallpapers::read_status();
    let of = |own: &str| if status.per_scheme && !own.is_empty() { own.to_string() } else { status.current.clone() };
    let cut = |path: &str| {
        let t = (!path.is_empty()).then(|| wallpapers::decode_thumbnail(Path::new(path), w, h)).flatten()?;
        Some(Handle::from_rgba(t.width, t.height, t.rgba))
    };
    let (light, dark) = (of(&status.light), of(&status.dark));
    let first = cut(&light);
    let second = if dark == light { first.clone() } else { cut(&dark) };
    [(light, first), (dark, second)]
}

/// The desktop in the colours of `look`, `width` × `height`, as if the screen
/// were `screen` wide.
pub fn desktop<'a, M: 'a>(
    wall: Option<Handle>,
    look: Look,
    shows: Shows,
    screen: f32,
    width: impl Into<Length>,
    height: f32,
) -> Element<'a, M> {
    let (width, radius) = (width.into(), tokens::now().control.radius);
    let wall = paper(wall, look, width, height, radius);
    Element::new(Desktop { wall, scene: Scene { look, shows, screen, radius }, row: None })
}

/// Pictures side by side, whose desktops are drawn together: each alone takes
/// a layer over its wallpaper, and the renderer does not merge two.
#[derive(Clone, Default)]
pub struct Row(Rc<RefCell<Vec<(Rectangle, Scene)>>>);

impl Row {
    /// [`desktop`], its wallpaper alone: the rest is drawn by [`Row::over`].
    pub fn desktop<'a, M: 'a>(
        &self,
        wall: Option<Handle>,
        look: Look,
        shows: Shows,
        screen: f32,
        width: impl Into<Length>,
        height: f32,
    ) -> Element<'a, M> {
        let (width, radius) = (width.into(), tokens::now().control.radius);
        let wall = paper(wall, look, width, height, radius);
        Element::new(Desktop { wall, scene: Scene { look, shows, screen, radius }, row: Some(self.clone()) })
    }

    /// `content`, which has the row's pictures, and over it what is on them.
    pub fn over<'a, M: 'a>(self, content: impl Into<Element<'a, M>>) -> Element<'a, M> {
        // The stack's own layer is not cut at the pictures' foot: `Over` opens
        // one that is, and the stack's stays empty and is not drawn.
        cosmic::iced::widget::Stack::with_children(vec![content.into(), Element::new(Over(self))])
            .width(Length::Fill)
            .into()
    }
}

/// The wallpaper, or a plain plate when there is none.
fn paper<'a, M: 'a>(wall: Option<Handle>, look: Look, width: Length, height: f32, radius: f32) -> Element<'a, M> {
    match wall {
        Some(handle) => widget::image(handle)
            .width(width)
            .height(height)
            .content_fit(ContentFit::Cover)
            .border_radius(radius)
            .into(),
        None => crate::widgets::plain(
            widget::Space::new(),
            look.palette.control.fill_2,
            Border { radius: radius.into(), ..Border::default() },
        )
        .width(width)
        .height(height)
        .into(),
    }
}

struct Desktop<'a, M> {
    wall: Element<'a, M>,
    scene: Scene,
    row: Option<Row>,
}

/// What is over a wallpaper.
#[derive(Clone, Copy)]
struct Scene {
    look: Look,
    shows: Shows,
    screen: f32,
    radius: f32,
}

/// Where things go: measures of the screen, put at the picture's scale.
struct Pen<'r> {
    renderer: &'r mut cosmic::Renderer,
    at: Rectangle,
    k: f32,
}

impl Pen<'_> {
    /// `x`, `y`, `w`, `h` of the screen; what goes on under the picture's
    /// foot ends there.
    fn quad(&mut self, [x, y, w, h]: [f32; 4], radius: impl Into<Radius>, fill: impl Into<Background>, shadow: Shadow) {
        let r = radius.into();
        let k = self.k;
        let bounds = Rectangle { x: self.at.x + x * k, y: self.at.y + y * k, width: w * k, height: h * k };
        let whole = bounds;
        let Some(bounds) = whole.intersection(&self.at) else { return };
        // Cut at the foot, it has no corners there.
        let foot = if bounds.height < whole.height - 0.01 { 0.0 } else { k };
        let radius = Radius {
            top_left: r.top_left * k,
            top_right: r.top_right * k,
            bottom_right: r.bottom_right * foot,
            bottom_left: r.bottom_left * foot,
        };
        let shadow = Shadow { offset: shadow.offset * k, blur_radius: shadow.blur_radius * k, ..shadow };
        self.renderer.fill_quad(
            renderer::Quad { bounds, border: Border { radius, ..Border::default() }, shadow, ..Default::default() },
            fill,
        );
    }

    /// A plate with the hairline of the new look's edges, as thick as it is
    /// seen: at the picture's scale it would be gone.
    fn lined(&mut self, at: [f32; 4], radius: f32, fill: Color, line: Color, shadow: Shadow) {
        let w = 1.0 / self.k.max(f32::EPSILON);
        self.quad([at[0] - w, at[1] - w, at[2] + 2.0 * w, at[3] + 2.0 * w], radius + w, Color { a: 1.0, ..mix(line, fill, line.a) }, shadow);
        self.flat(at, radius, fill);
    }

    fn flat(&mut self, at: [f32; 4], radius: f32, fill: Color) {
        self.quad(at, radius, fill, Shadow::default());
    }

    /// A line of words, as a bar of the height of its letters.
    fn words(&mut self, x: f32, mid: f32, w: f32, ink: Color) {
        self.flat([x, mid - 4.0, w, 8.0], 4.0, Color { a: ink.a * 0.75, ..ink });
    }
}

const BAR_H: f32 = 38.0;

impl Scene {
    fn draw(&self, renderer: &mut cosmic::Renderer, at: Rectangle) {
        let k = at.width / self.screen;
        let mut pen = Pen { renderer, at, k };
        match self.shows {
            Shows::Window => self.window(&mut pen, self.screen),
            Shows::Dock => self.dock(&mut pen, self.screen, at.height / k),
            Shows::Bar => {}
        }
        self.bar(&mut pen, self.screen);
    }

    fn bar(&self, pen: &mut Pen<'_>, screen: f32) {
        // White on the wallpaper in both themes, as the bar's.
        let bar = self.look.palette.bar.dark;
        let radius = self.radius / pen.k;
        let veil = cosmic::iced::gradient::Linear::new(cosmic::iced::Radians(std::f32::consts::PI))
            .add_stop(0.0, Color { a: tokens::now().bar.veil_opacity, ..bar.veil })
            .add_stop(1.0, Color::TRANSPARENT);
        let top = Radius { top_left: radius, top_right: radius, ..Radius::default() };
        pen.quad([0.0, 0.0, screen, 88.0], top, Background::Gradient(veil.into()), Shadow::default());
        let mid = BAR_H / 2.0;
        pen.words(46.0, mid, 58.0, bar.ink);
        for i in 0..3 {
            pen.flat([124.0 + 26.0 * i as f32, mid - 8.0, 16.0, 16.0], 5.0, bar.ink_2);
        }
        let island = self.look.palette.sheet.solid;
        pen.flat([screen / 2.0 - 108.0, 4.0, 216.0, 30.0], 15.0, island);
        pen.words(screen / 2.0 - 60.0, mid, 120.0, self.look.fg);
        for i in 0..5 {
            pen.flat([screen - 250.0 + 28.0 * i as f32, mid - 6.0, 14.0, 12.0], 4.0, bar.ink_2);
        }
        pen.words(screen - 90.0, mid, 60.0, bar.ink);
    }

    fn dock(&self, pen: &mut Pen<'_>, screen: f32, foot: f32) {
        let tiles = [
            sections::Section::Wifi,
            sections::Section::Power,
            sections::Section::Appearance,
            sections::Section::Island,
            sections::Section::Audio,
            sections::Section::Applications,
            sections::Section::Displays,
            sections::Section::General,
        ];
        let w = 56.0 * tiles.len() as f32 + 16.0;
        let (x, y) = ((screen - w) / 2.0, foot - 78.0);
        let (edge, set) = (self.look.palette.sheet, &tokens::now().sheet);
        pen.lined([x, y, w, 66.0], 20.0, edge.solid, edge.line, cast(edge.shadow, set.shadow_y, set.shadow_blur));
        for (i, s) in tiles.into_iter().enumerate() {
            pen.flat([x + 14.0 + 56.0 * i as f32, y + 11.0, 44.0, 44.0], 12.0, s.info().color());
        }
    }

    fn window(&self, pen: &mut Pen<'_>, screen: f32) {
        let l = &self.look;
        let (sheet, control) = (l.palette.sheet, l.palette.control);
        let (w, h, side) = (screen * 0.755, 560.0, 248.0);
        let (x, y) = ((screen - w) / 2.0, 64.0);
        pen.lined(
            [x, y, w, h],
            tokens::now().sheet.radius,
            sheet.solid,
            sheet.line,
            cast(sheet.shadow, tokens::now().sheet.shadow_y, tokens::now().sheet.shadow_blur),
        );
        // The page, from under the bar and beside the list.
        let page = [x + side, y + 40.0, w - side, h - 40.0];
        pen.quad(page, Radius { top_left: tokens::now().sheet.card_radius, ..Radius::default() }, l.content_bg, Shadow::default());
        pen.words(x + side + 84.0, y + 20.0, 96.0, l.fg);
        let (dot, ink) = signs(l, true);
        for i in 0..3 {
            let (mx, my) = (x + w - 64.0 + 22.0 * i as f32, y + 20.0);
            pen.flat([mx - 7.0, my - 7.0, 14.0, 14.0], 7.0, dot);
            match i {
                0 => pen.flat([mx - 3.4, my - 0.5, 6.8, 1.0], 0.5, ink),
                1 => {
                    pen.flat([mx - 3.0, my - 3.0, 6.0, 6.0], 0.5, ink);
                    pen.flat([mx - 2.0, my - 2.0, 4.0, 4.0], 0.0, dot);
                }
                // Too small here for two lines: what they cross.
                _ => {
                    for step in -2..=2 {
                        let step = step as f32 * 1.2;
                        pen.flat([mx + step - 0.7, my + step - 0.7, 1.4, 1.4], 0.7, ink);
                        pen.flat([mx + step - 0.7, my - step - 0.7, 1.4, 1.4], 0.7, ink);
                    }
                }
            }
        }
        pen.flat([x + 10.0, y + 48.0, side - 20.0, 30.0], 12.0, control.fill_2);
        pen.words(x + 42.0, y + 63.0, 90.0, l.fg_subtle);
        let mut top = y + 92.0;
        for (i, info) in sections::ALL.iter().take(8).enumerate() {
            if i == 1 {
                pen.flat([x + 10.0, top, side - 20.0, 34.0], tokens::now().control.radius, control.row_on);
            }
            pen.flat([x + 18.0, top + 5.0, 24.0, 24.0], 7.0, info.color());
            pen.words(x + 52.0, top + 17.0, [54.0, 74.0, 66.0, 132.0, 48.0, 62.0, 116.0, 90.0][i], l.fg);
            top += 34.0;
        }
        let card = card_on(l);
        let (cx, cw) = (page[0] + 28.0, page[2] - 56.0);
        let mut top = page[1] + 24.0;
        let set = tokens::now();
        let (row_h, (sw, sh), knob) = (set.group.row_min_h, set.switch.size, set.switch.knob.0);
        for on in [false, true] {
            pen.words(cx + 6.0, top, 60.0, l.fg_subtle);
            top += 16.0;
            pen.lined([cx, top, cw, 2.0 * row_h], set.group.radius, card, sheet.line, Shadow::default());
            pen.flat([cx + 15.0, top + row_h - 0.5, cw - 30.0, 1.0], 0.0, control.line);
            for (row, words) in [(0.0, 86.0), (row_h, 108.0)] {
                let mid = top + row + row_h / 2.0;
                pen.words(cx + 15.0, mid, words, l.fg);
                if on {
                    let end = cx + cw - 15.0;
                    pen.flat([end - sw, mid - sh / 2.0, sw, sh], sh / 2.0, l.accent);
                    let gap = (sh - knob) / 2.0;
                    pen.flat([end - gap - knob, mid - knob / 2.0, knob, knob], knob / 2.0, control.on_accent);
                } else {
                    pen.flat([cx + cw - 133.0, mid - 15.0, 118.0, 30.0], 12.0, control.base);
                    pen.words(cx + cw - 121.0, mid, 76.0, l.fg_subtle);
                }
            }
            top += 2.0 * row_h + 30.0;
        }
    }
}

/// A card on the page, whole: the palette's may be a veil, whose colour alone is
/// another.
fn card_on(l: &Look) -> Color {
    atop(l.palette.sheet.card_solid, Color { a: 1.0, ..l.content_bg })
}

/// A shadow straight under what casts it.
fn cast(color: Color, y: f32, blur: f32) -> Shadow {
    Shadow { color, offset: Vector::new(0.0, y), blur_radius: blur }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Desktop<'_, M> {
    fn size(&self) -> Size<Length> {
        self.wall.as_widget().size()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.wall)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.wall));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let wall = self.wall.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        layout::Node::with_children(wall.size(), vec![wall])
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, _: Layout<'_>, _: &Tree, _: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        // A drawing: what it shows is said by the words beside it.
        cosmic::iced_accessibility::A11yTree::default()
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
        let at = layout.bounds();
        let Some(seen) = at.intersection(viewport) else { return };
        if let Some(wall) = layout.children().next() {
            self.wall.as_widget().draw(&tree.children[0], renderer, theme, style, wall, cursor, viewport);
        }
        match &self.row {
            Some(row) => row.0.borrow_mut().push((at, self.scene)),
            // Over the wallpaper, so in a layer after it.
            None => renderer.with_layer(seen, |renderer| self.scene.draw(renderer, at)),
        }
    }
}

/// Draws what is over the wallpapers of a [`Row`], in one layer.
struct Over(Row);

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Over {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, _: Layout<'_>, _: &Tree, _: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        // A drawing: what it shows is said by the words beside it.
        cosmic::iced_accessibility::A11yTree::default()
    }

    /// What it draws is of the card under it, which has the press.
    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, _: Layout<'_>, _: &Tree, _: &mut Vec<cosmic::iced_accessibility::Over>) {}

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let scenes = self.0.0.take();
        // Their foot is one, and what goes on under it ends there; at the
        // sides nothing reaches the end of a picture.
        let all = scenes.iter().map(|(at, _)| *at).reduce(|a, b| a.union(&b));
        let Some(seen) = all.and_then(|all| all.intersection(viewport)) else { return };
        renderer.with_layer(seen, |renderer| {
            for (at, scene) in scenes {
                scene.draw(renderer, at);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Of the dark theme it is dark, and still told from the page.
    #[test]
    fn a_small_card_is_of_its_theme() {
        for dark in [true, false] {
            let l = Look::new(dark, Color::from_rgb8(0x00, 0x6E, 0xCE));
            let (card, page) = (card_on(&l), l.content_bg);
            assert!(card.a >= 1.0 && (card.r < 0.3) == dark, "dark {dark}: {card:?} on {page:?}");
            assert!(!dark || card.r > page.r, "{card:?} on {page:?}");
        }
    }
}
