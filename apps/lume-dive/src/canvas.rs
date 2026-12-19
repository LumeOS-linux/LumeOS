// SPDX-License-Identifier: GPL-3.0-or-later
//! GPU-accelerated click-through guide canvas (`cosmic::widget::canvas`).
//!
//! Renders Dive's sleek independent Skydive cursor, click ripples, arrows,
//! highlight boxes, and frosted glass tooltips on the fullscreen `Layer::Overlay`.

use cosmic::iced::widget::canvas::{self, Frame, Geometry, Path, Stroke, Text};
use cosmic::iced::{Color, Point, Rectangle, Size, mouse};
use lume_dive_core::overlay::{OverlayColor, OverlayItem};

pub struct GuideCanvas<'a> {
    pub items: &'a [OverlayItem],
    pub origin_x: f32,
    pub origin_y: f32,
    pub anim_phase: f32,
    pub smooth_cursor: Option<Point>,
}

/// Desktop area an item may draw in, to know which monitors need a canvas. The ghost cursor also
/// covers its way from `cursor`, where it is now.
pub fn reach(item: &OverlayItem, cursor: Option<Point>) -> Rectangle {
    const ROOM: f32 = 48.0;
    let (a, b) = match item {
        OverlayItem::GhostCursor { x, y, .. } => {
            let tip = Point::new(*x, *y);
            (tip, cursor.unwrap_or(tip))
        }
        OverlayItem::Arrow {
            from_x,
            from_y,
            to_x,
            to_y,
            ..
        } => (Point::new(*from_x, *from_y), Point::new(*to_x, *to_y)),
        OverlayItem::HighlightBox {
            x,
            y,
            width,
            height,
            ..
        } => (Point::new(*x, *y), Point::new(x + width, y + height)),
        OverlayItem::ClickPulse { x, y, .. } | OverlayItem::Tooltip { x, y, .. } => {
            (Point::new(*x, *y), Point::new(*x, *y))
        }
    };
    let corner = Point::new(a.x.min(b.x) - ROOM, a.y.min(b.y) - ROOM);
    let size = Size::new(
        (a.x - b.x).abs() + 2.0 * ROOM,
        (a.y - b.y).abs() + 2.0 * ROOM,
    );
    Rectangle::new(corner, size)
}

fn overlay_color(color: OverlayColor, alpha: f32) -> Color {
    let [r, g, b] = color.rgb();
    Color::from_rgba(r, g, b, alpha)
}

/// Sleek, rounded Skydive virtual mouse pointer (tip is exact hotspot `(x, y)`).
fn skydive_cursor_path(tip: Point, scale: f32) -> Path {
    let p = |dx: f32, dy: f32| Point::new(tip.x + dx * scale, tip.y + dy * scale);
    let lerp = |a: Point, b: Point, t: f32| Point::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t);

    let v_tip = p(0.0, 0.0);
    let v_right = p(18.5, 9.8);
    let v_notch = p(10.2, 12.6);
    let v_bottom = p(6.8, 21.4);

    let tip_out = lerp(v_tip, v_right, 0.12);
    let tip_in = lerp(v_tip, v_bottom, 0.12);

    let right_in = lerp(v_right, v_tip, 0.16);
    let right_out = lerp(v_right, v_notch, 0.24);

    let notch_in = lerp(v_notch, v_right, 0.22);
    let notch_out = lerp(v_notch, v_bottom, 0.22);

    let bot_in = lerp(v_bottom, v_notch, 0.24);
    let bot_out = lerp(v_bottom, v_tip, 0.16);

    Path::new(|b| {
        b.move_to(tip_out);
        b.line_to(right_in);
        b.quadratic_curve_to(v_right, right_out);
        b.line_to(notch_in);
        b.quadratic_curve_to(v_notch, notch_out);
        b.line_to(bot_in);
        b.quadratic_curve_to(v_bottom, bot_out);
        b.line_to(tip_in);
        b.quadratic_curve_to(v_tip, tip_out);
        b.close();
    })
}

impl<'a, Msg> canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for GuideCanvas<'a> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let mut frame = Frame::new(renderer, bounds.size());
        let pulse = 0.5 + 0.5 * (self.anim_phase * std::f32::consts::TAU).sin();

        for item in self.items {
            match item {
                OverlayItem::HighlightBox {
                    x,
                    y,
                    width,
                    height,
                    label,
                    color,
                    ..
                } => {
                    let lx = *x - self.origin_x;
                    let ly = *y - self.origin_y;
                    let rect_pos = Point::new(lx, ly);
                    let rect_size = Size::new(width.max(8.0), height.max(8.0));

                    let glow_pad = 3.5 + pulse * 2.5;
                    let glow = Path::rounded_rectangle(
                        Point::new(lx - glow_pad, ly - glow_pad),
                        Size::new(
                            rect_size.width + glow_pad * 2.0,
                            rect_size.height + glow_pad * 2.0,
                        ),
                        12.0.into(),
                    );
                    frame.stroke(
                        &glow,
                        Stroke::default()
                            .with_color(overlay_color(*color, 0.24 + 0.12 * pulse))
                            .with_width(4.5),
                    );

                    let box_path = Path::rounded_rectangle(rect_pos, rect_size, 9.0.into());
                    frame.fill(&box_path, overlay_color(*color, 0.10));
                    frame.stroke(
                        &box_path,
                        Stroke::default()
                            .with_color(overlay_color(*color, 0.94))
                            .with_width(2.0),
                    );

                    if let Some(text) = label.as_deref().filter(|s| !s.trim().is_empty()) {
                        draw_frosted_pill(&mut frame, lx, (ly - 28.0).max(8.0), text);
                    }
                }
                OverlayItem::Arrow {
                    from_x,
                    from_y,
                    to_x,
                    to_y,
                    label,
                    color,
                    ..
                } => {
                    let p0 = Point::new(*from_x - self.origin_x, *from_y - self.origin_y);
                    let p1 = Point::new(*to_x - self.origin_x, *to_y - self.origin_y);
                    let dx = p1.x - p0.x;
                    let dy = p1.y - p0.y;
                    let len = dx.hypot(dy).max(1.0);
                    let ux = dx / len;
                    let uy = dy / len;
                    let head = 13.0;
                    let wing = 6.5;
                    let base = Point::new(p1.x - ux * head, p1.y - uy * head);
                    let left = Point::new(base.x - uy * wing, base.y + ux * wing);
                    let right = Point::new(base.x + uy * wing, base.y - ux * wing);

                    let shaft = Path::line(p0, base);
                    frame.stroke(
                        &shaft,
                        Stroke::default()
                            .with_color(overlay_color(*color, 0.24))
                            .with_width(6.5),
                    );
                    frame.stroke(
                        &shaft,
                        Stroke::default()
                            .with_color(overlay_color(*color, 0.96))
                            .with_width(2.6),
                    );

                    let tip = Path::new(|b| {
                        b.move_to(p1);
                        b.line_to(left);
                        b.line_to(right);
                        b.close();
                    });
                    frame.fill(&tip, overlay_color(*color, 0.96));

                    if let Some(text) = label.as_deref().filter(|s| !s.trim().is_empty()) {
                        let mid_x = (p0.x + p1.x) * 0.5 + 8.0;
                        let mid_y = (p0.y + p1.y) * 0.5 - 24.0;
                        draw_frosted_pill(&mut frame, mid_x, mid_y.max(8.0), text);
                    }
                }
                OverlayItem::ClickPulse { x, y, color, .. } => {
                    let center = Point::new(*x - self.origin_x, *y - self.origin_y);
                    let p1 = self.anim_phase;
                    let p2 = (self.anim_phase + 0.45) % 1.0;
                    let r1 = 6.0 + p1 * 24.0;
                    let r2 = 4.0 + p2 * 22.0;
                    let a1 = (1.0 - p1).powi(2) * 0.72;
                    let a2 = (1.0 - p2).powi(2) * 0.48;

                    frame.fill(
                        &Path::circle(center, 10.0 + p1 * 6.0),
                        overlay_color(*color, a1 * 0.22),
                    );
                    frame.stroke(
                        &Path::circle(center, r1),
                        Stroke::default()
                            .with_color(overlay_color(*color, a1))
                            .with_width(2.0),
                    );
                    frame.stroke(
                        &Path::circle(center, r2),
                        Stroke::default()
                            .with_color(Color::from_rgba(0.82, 0.95, 1.0, a2))
                            .with_width(1.4),
                    );
                }
                OverlayItem::GhostCursor {
                    x,
                    y,
                    label,
                    clicking,
                    color,
                    ..
                } => {
                    let (raw_x, raw_y) = match self.smooth_cursor {
                        Some(p) => (p.x, p.y),
                        None => (*x, *y),
                    };
                    let cx = raw_x - self.origin_x;
                    let cy = raw_y - self.origin_y;
                    let tip = Point::new(cx, cy);

                    // Subtle tactile press-scale when clicking
                    let press_scale = if *clicking {
                        0.90 + 0.06 * pulse
                    } else {
                        1.0
                    };

                    // Clean luminous click ripple at exact tip hotspot
                    if *clicking {
                        let r = 8.0 + self.anim_phase * 22.0;
                        let a = (1.0 - self.anim_phase).powi(2) * 0.80;
                        frame.fill(
                            &Path::circle(tip, 11.0),
                            Color::from_rgba(0.14, 0.66, 1.0, a * 0.28),
                        );
                        frame.stroke(
                            &Path::circle(tip, r),
                            Stroke::default()
                                .with_color(Color::from_rgba(0.24, 0.76, 1.0, a))
                                .with_width(2.0),
                        );
                    } else {
                        // Gentle ambient blue halo behind the independent Dive cursor
                        frame.fill(
                            &Path::circle(Point::new(cx + 8.0, cy + 10.0), 15.0 + pulse * 3.0),
                            Color::from_rgba(0.14, 0.66, 1.0, 0.14),
                        );
                    }

                    // Soft layered drop shadow (Apple/Skydive elevation)
                    let shadow_far = skydive_cursor_path(
                        Point::new(cx + 1.8, cy + 3.2),
                        press_scale * 1.04,
                    );
                    frame.fill(&shadow_far, Color::from_rgba(0.02, 0.06, 0.14, 0.16));

                    let shadow_near = skydive_cursor_path(
                        Point::new(cx + 0.8, cy + 1.8),
                        press_scale,
                    );
                    frame.fill(&shadow_near, Color::from_rgba(0.02, 0.06, 0.14, 0.28));

                    // Sleek curved Skydive cursor body
                    let body = skydive_cursor_path(tip, press_scale);
                    let fill_col = match color {
                        OverlayColor::Cyan => Color::from_rgba(0.08, 0.60, 1.0, 0.98),
                        _ => overlay_color(*color, 0.98),
                    };
                    frame.fill(&body, fill_col);

                    // Subtle glossy upper-edge highlight inside the pointer
                    let sheen = skydive_cursor_path(
                        Point::new(cx + 1.0, cy + 0.8),
                        press_scale * 0.62,
                    );
                    frame.fill(&sheen, Color::from_rgba(0.75, 0.93, 1.0, 0.34));

                    // Crisp thin pure-white outline
                    frame.stroke(
                        &body,
                        Stroke::default()
                            .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.98))
                            .with_width(1.75),
                    );

                    // Minimal frosted Skydive action tag tucked neatly beside the cursor
                    if let Some(lbl) = label.as_deref().filter(|s| !s.trim().is_empty()) {
                        let concise: String = lbl.chars().take(24).collect();
                        draw_frosted_pill(&mut frame, cx + 18.0, cy + 17.0, &concise);
                    }
                }
                OverlayItem::Tooltip { x, y, text, .. } => {
                    let lx = *x - self.origin_x;
                    let ly = *y - self.origin_y;
                    draw_frosted_pill(&mut frame, lx, ly, text);
                }
            }
        }

        vec![frame.into_geometry()]
    }
}

/// Minimal frosted glass Skydive badge matching the floating capsule aesthetic.
fn draw_frosted_pill(frame: &mut Frame<cosmic::Renderer>, x: f32, y: f32, text: &str) {
    let clipped: String = text.chars().take(28).collect();
    let char_count = clipped.chars().count() as f32;
    let w = (char_count * 6.8 + 18.0).max(48.0);
    let h = 22.0;

    // Soft shadow under pill
    let shadow = Path::rounded_rectangle(
        Point::new(x, y + 2.0),
        Size::new(w, h),
        11.0.into(),
    );
    frame.fill(&shadow, Color::from_rgba(0.02, 0.05, 0.12, 0.22));

    // Translucent frosted white glass body
    let pill = Path::rounded_rectangle(Point::new(x, y), Size::new(w, h), 11.0.into());
    frame.fill(&pill, Color::from_rgba(0.95, 0.97, 1.0, 0.92));
    frame.stroke(
        &pill,
        Stroke::default()
            .with_color(Color::from_rgba(1.0, 1.0, 1.0, 0.98))
            .with_width(1.0),
    );
    frame.fill_text(Text {
        content: clipped,
        position: Point::new(x + 9.0, y + 4.0),
        color: Color::from_rgba(0.08, 0.11, 0.16, 0.95),
        size: 11.5.into(),
        ..Text::default()
    });
}
