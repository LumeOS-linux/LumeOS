// SPDX-License-Identifier: GPL-3.0-only

//! The same in the new look: labels, cells and keys as plates of `lume_ui`, with the controls'
//! shadows, and the line at the foot as one of its sheets. Always solid: they are over anything.
//! Nothing here decides where a label goes, nor what is said: that is `canvas`'s and `free`'s, the
//! same in both looks.

use cosmic::Element;
use cosmic::iced::advanced::graphics::geometry::Renderer as _;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::text::{self as core, Renderer as _};
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::advanced::{Renderer as _, mouse, renderer};
use cosmic::iced::alignment::Vertical;
use cosmic::iced::platform_specific::shell::commands::blur::blur as set_blur_region;
use cosmic::iced::widget::canvas::{Frame, Path, Stroke};
use cosmic::iced::widget::text::{Ellipsize, Wrapping};
use cosmic::iced::{
    Alignment, Background, Border, Color, Length, Padding, Pixels, Point, Rectangle, Shadow, Size, Vector, window,
};
use cosmic::widget::{self, container};
use lume_ui::frame;
use lume_ui::palette::Palette;
use lume_ui::relief::{self, Relief};
use lume_ui::shell::button;
use lume_ui::shell::sheet::sheet;
use lume_ui::text::{self as ui_text, Style};
use lume_ui::tokens;

use crate::canvas::{HUD_BOTTOM, HintsCanvas, HudWords, NavMode, PlacedPill, layout_hint_pills};
use crate::free;
use crate::grid::{GRID_COL_KEYS, GRID_ROW_KEYS, GridStage, SUBGRID_KEYS};

/// Whether the new look is on. The one place that asks, and it goes with the old one.
pub fn on() -> bool {
    tokens::now().nevoa()
}

/// The widest the line at the foot gets over the labels (the cells have none): they keep off it.
pub const HUD_MOST: f32 = 1100.0;
/// The line's ends to the screen's.
const HUD_SIDE: f32 = 24.0;
const HUD_PAD: Padding = Padding { top: 0.0, right: 16.0, bottom: 0.0, left: 8.0 };
/// Between the mode and what follows it, and on each side of a rule.
const HUD_GAP: f32 = 12.0;
const RULE_GAP: f32 = 10.0;
const RULE: Size = Size::new(1.0, 14.0);
const MODE: Size = Size::new(74.0, 22.0);

/// The pointer's place among the nine, its line and what sets that off, and its dot.
const CURSOR: f32 = 18.0;
const CURSOR_W: f32 = 2.0;
const CURSOR_HALO: f32 = 1.5;
const CURSOR_DOT: f32 = 5.0;
/// Where a drag began.
const DRAG: f32 = 24.0;
const DRAG_W: f32 = 2.0;
/// A label no farther than this from what it is of says so by itself: no leader.
const LEADER_FROM: f32 = 8.0;
/// Of a leader, where it meets its target.
const LEADER_DOT: f32 = 2.0;

pub const LEGEND: &str = "Tab: Switch · Shift+Tab: Free · Space: Drag · Shift: Right · Alt: Hover · Ctrl: Double · PgUp/Dn: Scroll · Esc: Close";

/// The whole overlay.
pub fn overlay<'a, M: Clone + 'static>(canvas: HintsCanvas<'a>) -> Element<'a, M> {
    let hud = hud(&canvas.palette, canvas.hud_words());
    cosmic::iced::widget::stack(vec![Element::new(Marks(canvas)), hud]).width(Length::Fill).height(Length::Fill).into()
}

fn hud<'a, M: Clone + 'static>(p: &Palette, words: HudWords) -> Element<'a, M> {
    let said = vec![
        said(words.action.into(), true, p.fg).into(),
        rule(p),
        said(words.status, false, p.fg).into(),
        rule(p),
        // Where there is no room for all of it, it is the one that ends sooner.
        said(LEGEND.into(), false, p.fg_subtle).ellipsize(Ellipsize::End(core::EllipsizeHeightLimit::Lines(1))).into(),
    ];
    container(line(p, words.mode, said))
        .padding(Padding { top: 0.0, right: HUD_SIDE, bottom: HUD_BOTTOM, left: HUD_SIDE })
        .center_x(Length::Fill)
        .align_bottom(Length::Fill)
        .into()
}

/// The line at the foot: the mode it is in, and what is said of it.
fn line<'a, M: Clone + 'static>(p: &Palette, mode: &'static str, said: Vec<Element<'a, M>>) -> Element<'a, M> {
    let set = tokens::now();
    let (t, plate) = (&set.hint, p.accent);
    let mode = ui_text::text(mode, Style::Subheadline)
        .size(Pixels(t.mode_text))
        .font(Style::Headline.font_emphasized())
        .wrapping(Wrapping::None)
        .class(cosmic::style::Text::Color(p.control.on_accent));
    let radius = set.label.radius;
    let mode = container(mode).center_x(MODE.width).center_y(MODE.height).class(cosmic::style::Container::Custom(
        Box::new(move |_| container::Style {
            background: Some(Background::Color(plate)),
            border: Border { radius: radius.into(), ..Border::default() },
            ..Default::default()
        }),
    ));
    let said = widget::row::with_children(said).align_y(Alignment::Center);
    let all = widget::row::with_children(vec![mode.into(), said.into()]).spacing(HUD_GAP).align_y(Alignment::Center);
    sheet(*p, |_| container(all).center_y(t.bar_h)).padding(HUD_PAD).corners(set.control.radius).view()
}

fn said<'a>(words: String, strong: bool, ink: Color) -> ui_text::Text<'a> {
    ui_text::text(words, Style::Compact)
        .size(Pixels(tokens::now().hint.bar_text))
        .font(if strong { Style::Body.font_emphasized() } else { Style::Body.font() })
        .wrapping(Wrapping::None)
        .class(cosmic::style::Text::Color(ink))
}

fn rule<'a, M: 'a>(p: &Palette) -> Element<'a, M> {
    let color = p.card.divider;
    let line =
        container(widget::Space::new().width(RULE.width).height(RULE.height)).class(cosmic::style::Container::Custom(
            Box::new(move |_| container::Style { background: Some(Background::Color(color)), ..Default::default() }),
        ));
    container(line).padding([0.0, RULE_GAP]).into()
}

/// No glass under `id`: all that is ours is solid, and a cell picked is seen through for what is in
/// it to be read. Of a layer that asks for nothing, the compositor decides.
pub fn no_glass<M: Send + 'static>(id: window::Id) -> cosmic::app::Task<M> {
    set_blur_region(id, Some(Vec::new())).discard()
}

/// Around the capsule of free mode, for its shadow.
fn room() -> Padding {
    let t = &tokens::now().sheet;
    Padding {
        top: (t.shadow_blur - t.shadow_y).max(0.0).ceil(),
        right: t.shadow_blur.ceil(),
        bottom: (t.shadow_blur + t.shadow_y).ceil(),
        left: t.shadow_blur.ceil(),
    }
}

/// The surface of free mode's capsule, and how far it is from the screen's foot.
pub fn free_surface() -> (Size, i32) {
    let room = room();
    let wide = free::SURFACE_W as f32 + room.left + room.right;
    let size = Size::new(wide, tokens::now().hint.bar_h + room.top + room.bottom);
    (size, free::BOTTOM_MARGIN - room.bottom as i32)
}

/// Free mode's capsule: the line at the foot, with the speed and what is held.
pub fn free<'a, M: Clone + 'static>(p: &Palette, band: &str, buttons: &[String]) -> Element<'a, M> {
    let words = said(free::status_text(band, buttons), false, p.fg);
    container(line(p, "FREE", vec![words.into()])).padding(room()).center_x(Length::Fill).into()
}

/// The labels, or the cells and their keys, and where a drag began.
struct Marks<'a>(HintsCanvas<'a>);

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Marks<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.resolve(Length::Fill, Length::Fill, Size::ZERO))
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
        let bounds = layout.bounds();
        renderer.with_translation(Vector::new(bounds.x, bounds.y), |renderer| {
            let mut draw = Draw { renderer, scale: style.scale_factor as f32, size: bounds.size(), p: self.0.palette };
            match self.0.mode {
                NavMode::Hints => draw.hints(&self.0),
                NavMode::Grid => draw.grid(&self.0),
            }
            if let Some((x, y)) = self.0.drag_origin {
                draw.drag(Point::new(x as f32 - self.0.origin_x, y as f32 - self.0.origin_y));
            }
        });
    }
}

/// What is drawn with, and where.
struct Draw<'r> {
    renderer: &'r mut cosmic::Renderer,
    scale: f32,
    size: Size,
    p: Palette,
}

/// A label's or a key's: its plate, its ink, and the line around it.
struct Look {
    plate: Color,
    ink: Color,
    line: Option<(f32, Color)>,
}

/// Of a line around something: into it, where another one is right by it, or out of it.
#[derive(Clone, Copy)]
enum Side {
    In,
    Out,
}

// The sizes in `tokens::now().hint` do not follow the size of letter picked in Settings, on
// purpose: the labels are over what is to be clicked, and bigger ones would hide it.
impl Draw<'_> {
    fn hints(&mut self, canvas: &HintsCanvas) {
        let (t, p) = (&tokens::now().hint, self.p);
        let (targets, picked) = (canvas.store.targets(), canvas.store.prefix().is_some());
        let pills = layout_hint_pills(targets, canvas.origin_x, canvas.origin_y, self.size, canvas.store.prefix());

        // Those that are left once the first letter is typed: what the second one clicks.
        if picked {
            for pill in &pills {
                let rect = &targets[pill.target_index].rect;
                let (x, y) = (rect.x as f32 - canvas.origin_x, rect.y as f32 - canvas.origin_y);
                let at = Rectangle::new(Point::new(x, y), Size::new(rect.w as f32, rect.h as f32));
                if let Some(at) = at.intersection(&Rectangle::with_size(self.size)) {
                    self.outlined(at, t.radius, Some(p.control.chosen), (t.line_w, p.accent));
                    self.wire(at, t.radius, t.line_w, Side::Out);
                }
            }
        }

        // From a label that had to step aside to what it is of. Under every label.
        let leaders: Vec<_> = pills.iter().filter_map(|pill| Some((pill, leader(pill)?))).collect();
        if !leaders.is_empty() {
            let mut frame = Frame::new(self.renderer, self.size);
            for (pill, [from, near]) in leaders {
                let ink = if picked || targets[pill.target_index].focused_window { p.accent } else { p.fg_subtle };
                frame.stroke(&Path::line(from, near), Stroke::default().with_color(ink).with_width(1.0));
                frame.fill(&Path::circle(from, LEADER_DOT), ink);
            }
            self.renderer.draw_geometry(frame.into_geometry());
        }

        // The window in use has its own over the others'.
        let mut order: Vec<_> = pills.iter().collect();
        order.sort_by_key(|pill| targets[pill.target_index].focused_window);
        self.over(|draw| {
            for pill in order {
                let target = &targets[pill.target_index];
                let look = if picked {
                    Look { plate: p.accent, ink: p.control.on_accent, line: None }
                } else if target.focused_window {
                    Look { plate: p.sheet.solid, ink: p.fg, line: Some((t.line_w, p.accent)) }
                } else {
                    Look { plate: p.sheet.solid, ink: p.fg_subtle, line: Some((1.0, p.sheet.line)) }
                };
                let at = Rectangle::new(Point::new(pill.x, pill.y), Size::new(pill.w, pill.h));
                draw.key(at, t.radius, target.code.iter().collect(), t.text, look);
            }
        });
    }

    fn grid(&mut self, canvas: &HintsCanvas) {
        let set = tokens::now();
        let (t, p, radius) = (&set.hint, self.p, set.key.radius);
        let cell =
            Size::new(self.size.width / GRID_COL_KEYS.len() as f32, self.size.height / GRID_ROW_KEYS.len() as f32);
        let at = |row: usize, col: usize| {
            Rectangle::new(Point::new(col as f32 * cell.width, row as f32 * cell.height), cell)
        };

        let whole = Rectangle::with_size(self.size);
        self.lines(whole, (GRID_ROW_KEYS.len(), GRID_COL_KEYS.len()), 1.0, p.hint_line());

        let (row, col, is_nudging) = match canvas.grid.stage {
            GridStage::PickRow | GridStage::PickCol { .. } => {
                let picked = if let GridStage::PickCol { row } = canvas.grid.stage { Some(row) } else { None };
                for (r, first) in GRID_ROW_KEYS.iter().enumerate().filter(|(r, _)| picked.is_none_or(|row| row == *r)) {
                    for (c, second) in GRID_COL_KEYS.iter().enumerate() {
                        let cell = at(r, c);
                        let look = if picked.is_some() {
                            self.outlined(
                                cell.shrink(1.0),
                                t.radius,
                                Some(p.control.chosen),
                                (t.cell_line_w, p.accent),
                            );
                            self.wire(cell.shrink(1.0), t.radius, t.cell_line_w, Side::In);
                            Look { plate: p.accent, ink: p.control.on_accent, line: None }
                        } else {
                            Look { plate: p.sheet.solid, ink: p.fg, line: Some((t.key_line_w, p.sheet.line)) }
                        };
                        let size = Size::from(t.grid_size);
                        self.key(
                            centred(cell.center(), size),
                            radius,
                            [*first, *second].iter().collect(),
                            t.grid_text,
                            look,
                        );
                    }
                }
                return;
            }
            GridStage::Subgrid { row, col } => (row, col, false),
            GridStage::Nudge { row, col, .. } => (row, col, true),
        };

        let cell = at(row, col);
        self.outlined(cell, t.radius, Some(p.control.chosen), (t.parts_line_w, p.accent));
        self.lines(cell, (SUBGRID_KEYS.len(), SUBGRID_KEYS[0].len()), t.parts_line_w, p.accent);
        // Over those, which would cut it where they meet the edge.
        self.wire(cell, t.radius, t.parts_line_w, Side::In);
        let part = Size::new(cell.width / SUBGRID_KEYS[0].len() as f32, cell.height / SUBGRID_KEYS.len() as f32);
        for (r, keys) in SUBGRID_KEYS.iter().enumerate() {
            for (c, key) in keys.iter().enumerate() {
                let middle =
                    Point::new(cell.x + (c as f32 + 0.5) * part.width, cell.y + (r as f32 + 0.5) * part.height);
                // The one the pointer is in, until it is moved from there.
                let look = if !is_nudging && (r, c) == (1, 1) {
                    Look { plate: p.accent, ink: p.control.on_accent, line: None }
                } else {
                    Look { plate: p.sheet.solid, ink: p.fg, line: Some((t.key_line_w, p.accent)) }
                };
                self.key(centred(middle, Size::from(t.part_size)), radius, key.to_string(), t.part_text, look);
            }
        }
        if is_nudging {
            let (x, y) = canvas.grid.cursor;
            let at = Point::new(x as f32 - canvas.origin_x, y as f32 - canvas.origin_y);
            self.over(|draw| draw.cursor(at));
        }
    }

    fn cursor(&mut self, at: Point) {
        let p = self.p;
        let ring = centred(at, Size::new(CURSOR, CURSOR));
        self.outlined(ring, CURSOR / 2.0, None, (CURSOR_HALO, p.control.on_accent));
        let border = Border { radius: (CURSOR / 2.0).into(), width: CURSOR_W, color: p.accent };
        self.quad(ring, border, Color::TRANSPARENT);
        let border = Border { radius: (CURSOR_DOT / 2.0).into(), ..Border::default() };
        self.quad(centred(at, Size::new(CURSOR_DOT, CURSOR_DOT)), border, p.accent);
    }

    fn drag(&mut self, at: Point) {
        let p = self.p;
        self.over(|draw| {
            let disc = centred(at, Size::new(DRAG, DRAG));
            draw.outlined(disc, DRAG / 2.0, Some(p.accent), (DRAG_W, p.control.on_accent));
            draw.word(disc.center(), "A".into(), tokens::now().hint.mode_text, p.control.on_accent);
        });
    }

    /// What is drawn in `f` is over all there was, words too.
    fn over(&mut self, f: impl FnOnce(&mut Draw)) {
        let (scale, size, p) = (self.scale, self.size, self.p);
        self.renderer.with_layer(Rectangle::with_size(size), |renderer| f(&mut Draw { renderer, scale, size, p }));
    }

    /// A key: its plate with the controls' shadows, the line outside of it, and what it says.
    fn key(&mut self, at: Rectangle, radius: f32, words: String, size: f32, look: Look) {
        let plate: Relief = button::raised(tokens::now(), &self.p, [look.plate; 2]);
        relief::draw(self.renderer, at, radius, &plate, self.scale);
        if let Some(line) = look.line {
            self.outlined(at, radius, None, line);
        }
        self.word(at.center(), words.to_uppercase(), size, look.ink);
    }

    fn word(&mut self, at: Point, content: String, size: f32, ink: Color) {
        let text = core::Text {
            content,
            bounds: self.size,
            size: Pixels(size),
            line_height: core::LineHeight::default(),
            font: Style::Headline.font_emphasized(),
            align_x: core::Alignment::Center,
            align_y: Vertical::Center,
            shaping: core::Shaping::Basic,
            wrapping: Wrapping::None,
            ellipsize: Ellipsize::None,
        };
        self.renderer.fill_text(text, at, ink, Rectangle::with_size(self.size));
    }

    /// `at` with a line around it, out of its edge.
    fn outlined(&mut self, at: Rectangle, radius: f32, fill: Option<Color>, (width, color): (f32, Color)) {
        if let Some(fill) = fill {
            self.quad(at, Border { radius: radius.into(), ..Border::default() }, fill);
        }
        self.quad(at.expand(width), Border { radius: (radius + width).into(), width, color }, Color::TRANSPARENT);
    }

    /// A wire along the line `width` wide around `at` ([`Draw::outlined`]), in what is written on the
    /// accent: over a window as light as the one, or as dark, the other is seen. One pixel of the
    /// screen, on its grid, next to the last one the line covers by half or more.
    fn wire(&mut self, at: Rectangle, radius: f32, width: f32, side: Side) {
        let px = frame::physical_px(self.scale);
        let grid = |v: f32| frame::on_grid(v, self.scale);
        let line = at.expand(width);
        let (x, y) = (grid(line.x), grid(line.y));
        let line = Rectangle { x, y, width: grid(line.x + line.width) - x, height: grid(line.y + line.height) - y };
        // From the line's outer edge to the wire's.
        let out = match side {
            Side::Out => px,
            Side::In => -(width * self.scale).round().max(1.0) * px,
        };
        let bounds = if out > 0.0 { line.expand(out) } else { line.shrink(-out) };
        let border =
            Border { radius: (radius + width + out).max(0.0).into(), width: px, color: self.p.control.on_accent };
        self.quad(bounds, border, Color::TRANSPARENT);
    }

    /// Those between the `rows` and the `cols` of `at`. They are seen through, so where two of them
    /// cross only one is drawn: the ones across go from one upright to the next.
    fn lines(&mut self, at: Rectangle, (rows, cols): (usize, usize), width: f32, color: Color) {
        let upright = |c: usize| at.x + at.width * c as f32 / cols as f32 - width / 2.0;
        for c in 1..cols {
            self.quad(Rectangle { x: upright(c), width, ..at }, Border::default(), color);
        }
        for r in 1..rows {
            let y = at.y + at.height * r as f32 / rows as f32 - width / 2.0;
            for c in 0..cols {
                let from = if c == 0 { at.x } else { upright(c) + width };
                let to = if c + 1 == cols { at.x + at.width } else { upright(c + 1) };
                self.quad(Rectangle { x: from, y, width: to - from, height: width }, Border::default(), color);
            }
        }
    }

    fn quad(&mut self, bounds: Rectangle, border: Border, fill: Color) {
        self.renderer.fill_quad(
            renderer::Quad { bounds, border, shadow: Shadow::default(), snap: true },
            Background::Color(fill),
        );
    }
}

/// From the target of `pill` to its edge, where it is far enough from it.
fn leader(pill: &PlacedPill) -> Option<[Point; 2]> {
    let from = pill.anchor.map(|(x, y)| Point::new(x, y))?;
    let near = Point::new(from.x.clamp(pill.x, pill.x + pill.w), from.y.clamp(pill.y, pill.y + pill.h));
    (from.distance(near) > LEADER_FROM).then_some([from, near])
}

fn centred(at: Point, size: Size) -> Rectangle {
    Rectangle::new(Point::new(at.x - size.width / 2.0, at.y - size.height / 2.0), size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_mode_s_line_is_where_the_other_one_is() {
        let (size, margin) = free_surface();
        let room = room();
        assert_eq!(margin + room.bottom as i32, HUD_BOTTOM as i32);
        assert_eq!(size.height, tokens::now().hint.bar_h + room.top + room.bottom);
    }

    /// The line and its wire at 4.5:1 on each other, which is what is seen over a colour between the
    /// two; over a white window and over a black one, a picked cell's veil on it or not, one of them
    /// at 3:1. In both themes, in the factory's accent and in one that was picked.
    #[test]
    fn a_line_and_its_wire_are_told_apart() {
        use lume_ui::palette::{contrast, over};
        if !on() {
            return;
        }
        for dark in [true, false] {
            let factory = if dark { Color::from_rgb8(0xAB, 0xB1, 0xFF) } else { Color::from_rgb8(0x41, 0x49, 0xBE) };
            let own = Palette::new(dark, factory, 1.0);
            let picked = Palette::new(dark, Color::from_rgb8(0x00, 0x6E, 0xCE), 1.0);
            for p in [own, picked] {
                let apart = contrast(p.accent, p.control.on_accent);
                assert!(apart >= 4.5, "dark {dark}, {:?}: {apart:.2}", p.accent);
                for window in [Color::WHITE, Color::BLACK] {
                    let veil = p.control.chosen;
                    for under in [window, over(window, veil, veil.a)] {
                        let seen = contrast(p.accent, under).max(contrast(p.control.on_accent, under));
                        assert!(seen >= 3.0, "dark {dark}, {:?} on {under:?}: {seen:.2}", p.accent);
                    }
                }
            }
        }
    }

    #[test]
    fn only_a_label_that_had_to_step_aside_has_a_leader() {
        let pill = |y: f32| PlacedPill { target_index: 0, x: 100.0, y, w: 26.0, h: 18.0, anchor: Some((110.0, 50.0)) };
        assert_eq!(leader(&pill(54.0)), None);
        assert_eq!(leader(&pill(58.0)), None);
        assert_eq!(leader(&pill(70.0)), Some([Point::new(110.0, 50.0), Point::new(110.0, 70.0)]));
        assert_eq!(leader(&PlacedPill { anchor: None, ..pill(70.0) }), None);
    }

    /// The font is not the screen's here: with a third to spare.
    #[test]
    fn all_free_mode_says_fits_on_its_surface() {
        let all = ["left", "right", "middle", "back", "forward"].map(String::from);
        let words = free::status_text("fastest", &all);
        let wide = ui_text::width(&words, Style::Body.font(), tokens::now().hint.bar_text);
        let line = HUD_PAD.left + MODE.width + HUD_GAP + wide * 1.33 + HUD_PAD.right;
        assert!(line <= free::SURFACE_W as f32, "{line}");
    }
}
