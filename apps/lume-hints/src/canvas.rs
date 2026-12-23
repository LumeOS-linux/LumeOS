// SPDX-License-Identifier: GPL-3.0-only

//! GPU overlay renderer (`cosmic::widget::canvas`) for `lume-hints`.
//!
//! Draws Hint badges, focused/background visual hierarchy, Mouseless-style Grid + 3×3 Subgrid +
//! Nudge crosshair, Drag A→B anchor preview, and the bottom-center HUD capsule.
//! Every color comes strictly from `lume_ui::palette::Palette` (zero ad-hoc hexes, zero fake blur).

use cosmic::iced::alignment::Vertical;
use cosmic::iced::core::text::Alignment as TextAlign;
use cosmic::iced::widget::canvas::{self, Frame, Geometry, Path, Stroke, Text};
use cosmic::iced::{Color, Point, Rectangle, Size, mouse};
use lume_ui::palette::Palette;
use lume_ui::tokens;

use crate::grid::{GRID_COL_KEYS, GRID_ROW_KEYS, GridStage, GridState, SUBGRID_KEYS};
use crate::hints::{HintStore, HintTarget, TargetSource};

pub const HINT_PILL_GAP: f32 = 4.0;
const SCREEN_PAD: f32 = 4.0;
/// Targets at least this big (thumbnails, image links) carry their pill inside, at the top-left
/// corner, instead of claiming the crowded space around them. Tall enough to skip text links
/// that wrap to three lines; YouTube's smallest thumbnails (sidebar) are 168×94.
const INSIDE_MIN_W: f32 = 120.0;
const INSIDE_MIN_H: f32 = 80.0;
const INSIDE_PAD: f32 = 6.0;
/// From the HUD to the screen's foot: above the dock, so that the two never overlap.
pub const HUD_BOTTOM: f32 = 82.0;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlacedPill {
    pub target_index: usize,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    /// Point on the target rectangle connected by a thin leader when the pill was shifted.
    pub anchor: Option<(f32, f32)>,
}

#[derive(Debug, Clone, Copy)]
struct BoxF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl BoxF {
    fn intersects(&self, other: &Self, pad: f32) -> bool {
        self.x < other.x + other.w + pad
            && self.x + self.w + pad > other.x
            && self.y < other.y + other.h + pad
            && self.y + self.h + pad > other.y
    }

    fn overlap_area(&self, other: &Self) -> f32 {
        let ox = (self.x + self.w).min(other.x + other.w) - self.x.max(other.x);
        let oy = (self.y + self.h).min(other.y + other.h) - self.y.max(other.y);
        if ox > 0.0 && oy > 0.0 {
            ox * oy
        } else {
            0.0
        }
    }

    fn nearest_point_to(&self, px: f32, py: f32) -> (f32, f32) {
        (
            px.clamp(self.x, self.x + self.w),
            py.clamp(self.y, self.y + self.h),
        )
    }

    fn center(&self) -> (f32, f32) {
        (self.x + self.w * 0.5, self.y + self.h * 0.5)
    }
}

fn hud_box(size: Size) -> BoxF {
    let most = if crate::nevoa::on() { crate::nevoa::HUD_MOST } else { 920.0 };
    let hud_w = (size.width - 48.0).clamp(320.0, most);
    let hud_h = tokens::now().hint.bar_h;
    let hx = (size.width - hud_w) * 0.5;
    let hy = (size.height - hud_h - HUD_BOTTOM).max(8.0);
    BoxF {
        x: hx,
        y: hy,
        w: hud_w,
        h: hud_h,
    }
}

/// Deterministically places hint pills outside their own target rectangles with guaranteed
/// non-overlapping separation (`HINT_PILL_GAP`), preventing stacked badges (e.g. AA/AJ/AU)
/// and glued traffic-light labels (e.g. AS/AD/AF).
pub fn layout_hint_pills(
    targets: &[HintTarget],
    origin_x: f32,
    origin_y: f32,
    size: Size,
    prefix: Option<char>,
) -> Vec<PlacedPill> {
    let (pill_w, pill_h) = (tokens::now().hint.min_w, tokens::now().hint.height);
    let max_x = (size.width - pill_w - SCREEN_PAD).max(SCREEN_PAD);
    let max_y = (size.height - pill_h - SCREEN_PAD).max(SCREEN_PAD);
    let hud = hud_box(size);

    let mut visible: Vec<(usize, BoxF)> = Vec::new();
    for (idx, t) in targets.iter().enumerate() {
        if let Some(ch) = prefix
            && t.code[0] != ch
        {
            continue;
        }
        let lx = t.rect.x as f32 - origin_x;
        let ly = t.rect.y as f32 - origin_y;
        let lw = t.rect.w as f32;
        let lh = t.rect.h as f32;
        if lx + lw < 0.0 || ly + lh < 0.0 || lx > size.width || ly > size.height {
            continue;
        }
        visible.push((
            idx,
            BoxF {
                x: lx,
                y: ly,
                w: lw,
                h: lh,
            },
        ));
    }

    // Place focused-window targets first (and SSD controls first along the titlebar)
    // so key controls claim the cleanest spots near their targets.
    let mut order: Vec<usize> = (0..visible.len()).collect();
    order.sort_by(|&a, &b| {
        let ta = &targets[visible[a].0];
        let tb = &targets[visible[b].0];
        let ka = (
            !ta.focused_window,
            ta.source != TargetSource::Ssd,
            visible[a].1.y as i32,
            visible[a].1.x as i32,
        );
        let kb = (
            !tb.focused_window,
            tb.source != TargetSource::Ssd,
            visible[b].1.y as i32,
            visible[b].1.x as i32,
        );
        ka.cmp(&kb)
    });

    let all_target_boxes: Vec<BoxF> = visible.iter().map(|(_, b)| *b).collect();
    let mut placed_boxes: Vec<BoxF> = Vec::with_capacity(visible.len());
    let mut placed: Vec<PlacedPill> = Vec::with_capacity(visible.len());

    for vis_idx in order {
        let (target_index, tbox) = visible[vis_idx];
        let target = &targets[target_index];
        let (tcx, tcy) = tbox.center();

        let mut candidates: Vec<(f32, f32)> = Vec::with_capacity(48);
        let inside = target.source != TargetSource::Ssd
            && tbox.w >= INSIDE_MIN_W
            && tbox.h >= INSIDE_MIN_H;
        // Where the pill wants to be: the top-left corner inside a big target, else its center.
        let (want_x, want_y) = if inside {
            (
                tbox.x + INSIDE_PAD + pill_w * 0.5,
                tbox.y + INSIDE_PAD + pill_h * 0.5,
            )
        } else {
            (tcx, tcy)
        };
        if inside {
            let (x0, y0) = (tbox.x + INSIDE_PAD, tbox.y + INSIDE_PAD);
            let col_step = pill_w + HINT_PILL_GAP;
            let row_step = pill_h + HINT_PILL_GAP;
            for row in 0..3 {
                for col in 0..4 {
                    candidates.push((x0 + col as f32 * col_step, y0 + row as f32 * row_step));
                }
            }
            candidates.push((tcx - pill_w * 0.5, tcy - pill_h * 0.5));
        }
        if target.source == TargetSource::Ssd && target.kind == "menu" {
            // Place in the open titlebar space immediately to the left of the menu chevron.
            candidates.push((tbox.x - pill_w - 4.0, tbox.y + (tbox.h - pill_h) * 0.5));
            candidates.push((tbox.x - pill_w * 2.0 - 8.0, tbox.y + (tbox.h - pill_h) * 0.5));
            candidates.push((tbox.x + tbox.w - pill_w, tbox.y + tbox.h + 4.0));
        } else if target.source == TargetSource::Ssd {
            // Place below traffic lights so all three red/yellow/green dots remain completely
            // unobstructed, stepping horizontally along the row below when adjacent dots are tight.
            let base_x = tbox.x + (tbox.w - pill_w) * 0.5;
            let below_y = tbox.y + tbox.h + 4.0;
            candidates.push((base_x, below_y));
            for step in 1..=14 {
                let d = (step as f32) * 4.0;
                candidates.push((base_x + d, below_y));
                candidates.push((base_x - d, below_y));
            }
            let below_y2 = below_y + pill_h + HINT_PILL_GAP;
            for step in 0..=10 {
                let d = (step as f32) * 6.0;
                candidates.push((base_x + d, below_y2));
                candidates.push((base_x - d, below_y2));
            }
        } else {
            let above_y = tbox.y - pill_h - 3.0;
            let below_y = tbox.y + tbox.h + 3.0;
            let mid_y = tbox.y + (tbox.h - pill_h) * 0.5;
            let left_x = tbox.x - pill_w - 4.0;
            let right_x = tbox.x + tbox.w + 4.0;
            let center_x = tbox.x + (tbox.w - pill_w) * 0.5;
            let align_right_x = tbox.x + tbox.w - pill_w;

            // Preferred outside anchors: above-left, below-left, left, right, above/below center/right.
            candidates.extend_from_slice(&[
                (tbox.x, above_y),
                (tbox.x, below_y),
                (left_x, mid_y),
                (right_x, mid_y),
                (center_x, above_y),
                (center_x, below_y),
                (align_right_x, above_y),
                (align_right_x, below_y),
                (left_x, above_y),
                (left_x, below_y),
                (right_x, above_y),
                (right_x, below_y),
            ]);

            // Stepped lateral shifts along the above/below rows and secondary rows.
            let row_step = pill_h + HINT_PILL_GAP;
            let col_step = pill_w + HINT_PILL_GAP;
            for &y in &[above_y, below_y, above_y - row_step, below_y + row_step] {
                for mult in 1..=4 {
                    let dx = (mult as f32) * col_step;
                    candidates.push((tbox.x + dx, y));
                    candidates.push((tbox.x - dx, y));
                }
            }
        }

        let score_box = |cand: BoxF| -> f32 {
            let mut cost = 0.0f32;
            // Heavy penalty for overlapping own target rectangle.
            let self_ov = cand.overlap_area(&tbox);
            if self_ov > 0.0 && !inside {
                cost += 10_000.0 + self_ov * 10.0;
            }
            // Penalty for covering neighbouring interactive targets, scaled by the fraction
            // of the neighbour covered so tiny icons/traffic lights are never obscured.
            for (other_vis, other) in all_target_boxes.iter().enumerate() {
                if other_vis == vis_idx {
                    continue;
                }
                let ov = cand.overlap_area(other);
                if ov > 0.0 {
                    let other_area = (other.w * other.h).max(1.0);
                    let frac = (ov / other_area).min(1.0);
                    cost += 120.0 + frac * 4_500.0 + ov * 0.2;
                }
            }
            // Keep pills for window content out of the topbar strip (e.g. clock / tray icons).
            if tbox.y >= 38.0 && cand.y < 38.0 {
                cost += 1_500.0;
            }
            if cand.intersects(&hud, 2.0) {
                cost += 2_000.0;
            }
            let (ccx, ccy) = cand.center();
            let (nx, ny) = tbox.nearest_point_to(ccx, ccy);
            let dist = ((ccx - nx).powi(2) + (ccy - ny).powi(2)).sqrt();
            let center_dist = ((ccx - want_x).powi(2) + (ccy - want_y).powi(2)).sqrt();
            cost + dist * 2.0 + center_dist * 0.25
        };

        let mut best: Option<(f32, BoxF)> = None;
        for (cx, cy) in candidates {
            let bx = cx.clamp(SCREEN_PAD, max_x);
            let by = cy.clamp(SCREEN_PAD, max_y);
            let cand = BoxF {
                x: bx,
                y: by,
                w: pill_w,
                h: pill_h,
            };
            if placed_boxes.iter().any(|p| p.intersects(&cand, HINT_PILL_GAP)) {
                continue;
            }
            let cost = score_box(cand);
            if best.is_none_or(|(b_cost, _)| cost < b_cost) {
                best = Some((cost, cand));
            }
        }

        // Expanding ring search fallback if a dense cluster exhausted local anchors.
        if best.is_none() {
            let step = 8.0f32;
            'ring: for ring in 1..=20i32 {
                let r = (ring as f32) * step;
                for dy_i in -ring..=ring {
                    for dx_i in -ring..=ring {
                        if dx_i.abs() != ring && dy_i.abs() != ring {
                            continue;
                        }
                        let bx = (tcx - pill_w * 0.5 + (dx_i as f32) * step)
                            .clamp(SCREEN_PAD, max_x);
                        let by = (tcy - pill_h * 0.5 + (dy_i as f32) * step)
                            .clamp(SCREEN_PAD, max_y);
                        let cand = BoxF {
                            x: bx,
                            y: by,
                            w: pill_w,
                            h: pill_h,
                        };
                        if placed_boxes.iter().any(|p| p.intersects(&cand, HINT_PILL_GAP)) {
                            continue;
                        }
                        let cost = score_box(cand) + r;
                        if best.is_none_or(|(b_cost, _)| cost < b_cost) {
                            best = Some((cost, cand));
                        }
                    }
                }
                if best.is_some() {
                    break 'ring;
                }
            }
        }

        let chosen = best.map(|(_, b)| b).unwrap_or(BoxF {
            x: tbox.x.clamp(SCREEN_PAD, max_x),
            y: tbox.y.clamp(SCREEN_PAD, max_y),
            w: pill_w,
            h: pill_h,
        });

        let (pcx, pcy) = chosen.center();
        let (ax, ay) = tbox.nearest_point_to(pcx, pcy);
        let (px_edge, py_edge) = chosen.nearest_point_to(ax, ay);
        let gap_dist = ((px_edge - ax).powi(2) + (py_edge - ay).powi(2)).sqrt();
        let anchor = if gap_dist > 5.0 || (target.source == TargetSource::Ssd && gap_dist > 2.5) {
            Some((ax, ay))
        } else {
            None
        };

        placed_boxes.push(chosen);
        placed.push(PlacedPill {
            target_index,
            x: chosen.x,
            y: chosen.y,
            w: chosen.w,
            h: chosen.h,
            anchor,
        });
    }

    placed
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavMode {
    Hints,
    Grid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingAction {
    LeftClick,
    RightClick,
    DoubleClick,
    MiddleClick,
    Hover,
}

impl PendingAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::LeftClick => "Left Click",
            Self::RightClick => "Right Click",
            Self::DoubleClick => "Double Click",
            Self::MiddleClick => "Middle Click",
            Self::Hover => "Hover",
        }
    }
}

pub struct HintsCanvas<'a> {
    pub palette: Palette,
    pub mode: NavMode,
    pub origin_x: f32,
    pub origin_y: f32,
    pub store: &'a HintStore,
    pub grid: &'a GridState,
    pub drag_origin: Option<(f64, f64)>,
    pub pending_action: PendingAction,
    pub a11y_loading: bool,
    pub a11y_note: Option<&'a str>,
}

/// What the HUD says: the mode, what a pick does, and how far it has come.
pub struct HudWords {
    pub mode: &'static str,
    pub action: &'static str,
    pub status: String,
}

/// Resolves pill colors purely from `Palette` (no hardcoded alpha overrides;
/// transparency comes strictly from Settings via `Palette::current()`).
pub fn hint_pill_colors(
    p: Palette,
    has_prefix: bool,
    focused_window: bool,
    source: TargetSource,
) -> (Color, Color, f32, Color) {
    if has_prefix {
        (p.accent, p.active_edge, 1.5, p.fg_on_accent)
    } else if focused_window {
        let edge = if source == TargetSource::Ssd {
            p.active_edge
        } else {
            p.accent
        };
        (p.card.bg, edge, 1.5, p.fg)
    } else {
        (p.pill, p.pill_edge, 1.0, p.fg_subtle)
    }
}

/// Formats the HUD status line for Hint Mode without any debug timing metrics.
pub fn hints_hud_status(
    count: usize,
    prefix: Option<char>,
    a11y_loading: bool,
    a11y_note: Option<&str>,
) -> String {
    let mut parts = vec![format!("{count} targets")];
    if let Some(ch) = prefix {
        parts.push(format!("prefix '{}'", ch.to_ascii_uppercase()));
    }
    if a11y_loading {
        parts.push("scanning…".to_string());
    } else if count == 0
        && let Some(note) = a11y_note
    {
        parts.push(note.to_string());
    }
    parts.join(" · ")
}

fn rounded_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Path {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    Path::new(|b| {
        b.move_to(Point::new(x + r, y));
        b.line_to(Point::new(x + w - r, y));
        b.quadratic_curve_to(Point::new(x + w, y), Point::new(x + w, y + r));
        b.line_to(Point::new(x + w, y + h - r));
        b.quadratic_curve_to(Point::new(x + w, y + h), Point::new(x + w - r, y + h));
        b.line_to(Point::new(x + r, y + h));
        b.quadratic_curve_to(Point::new(x, y + h), Point::new(x, y + h - r));
        b.line_to(Point::new(x, y + r));
        b.quadratic_curve_to(Point::new(x, y), Point::new(x + r, y));
        b.close();
    })
}

impl<'a, Msg> canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for HintsCanvas<'a> {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());

        match self.mode {
            NavMode::Hints => self.draw_hints(&mut frame, bounds.size()),
            NavMode::Grid => self.draw_grid(&mut frame, bounds.size()),
        }

        if let Some((dx, dy)) = self.drag_origin {
            self.draw_drag_anchor(&mut frame, dx as f32 - self.origin_x, dy as f32 - self.origin_y);
        }

        self.draw_hud(&mut frame, bounds.size());

        vec![frame.into_geometry()]
    }
}

impl<'a> HintsCanvas<'a> {
    fn draw_hints(&self, frame: &mut Frame, size: Size) {
        let prefix = self.store.prefix();
        let p = self.palette;
        let targets = self.store.targets();
        let pills = layout_hint_pills(targets, self.origin_x, self.origin_y, size, prefix);

        // 1. When filtered by a typed first letter, outline each remaining candidate rect
        //    so the user sees the exact click target before pressing the second letter.
        if prefix.is_some() {
            for placed in &pills {
                let target = &targets[placed.target_index];
                let lx = target.rect.x as f32 - self.origin_x;
                let ly = target.rect.y as f32 - self.origin_y;
                let lw = target.rect.w as f32;
                let lh = target.rect.h as f32;
                let outline = rounded_rect(
                    lx.max(0.0),
                    ly.max(0.0),
                    lw.min(size.width - lx.max(0.0)).max(2.0),
                    lh.min(size.height - ly.max(0.0)).max(2.0),
                    5.0,
                );
                frame.fill(&outline, p.selection);
                frame.stroke(
                    &outline,
                    Stroke::default().with_color(p.accent).with_width(1.5),
                );
            }
        }

        // 2. Draw background-window pills first, focused-window pills on top.
        for focused_pass in [false, true] {
            for placed in &pills {
                let target = &targets[placed.target_index];
                if target.focused_window != focused_pass {
                    continue;
                }

                let (bg, border, border_w, fg) =
                    hint_pill_colors(p, prefix.is_some(), target.focused_window, target.source);

                // Draw a crisp leader line when the pill had to shift away from a tight cluster.
                if let Some((ax, ay)) = placed.anchor {
                    let pbox = BoxF {
                        x: placed.x,
                        y: placed.y,
                        w: placed.w,
                        h: placed.h,
                    };
                    let (ex, ey) = pbox.nearest_point_to(ax, ay);
                    let line = Path::line(Point::new(ax, ay), Point::new(ex, ey));
                    frame.stroke(&line, Stroke::default().with_color(border).with_width(1.0));
                    let dot = Path::circle(Point::new(ax, ay), 2.0);
                    frame.fill(&dot, border);
                }

                let shadow = rounded_rect(placed.x, placed.y + 1.5, placed.w, placed.h, 5.0);
                frame.fill(&shadow, p.card.shadow);

                let pill = rounded_rect(placed.x, placed.y, placed.w, placed.h, 5.0);
                frame.fill(&pill, bg);
                frame.stroke(
                    &pill,
                    Stroke::default().with_color(border).with_width(border_w),
                );

                let label = format!(
                    "{}{}",
                    target.code[0].to_ascii_uppercase(),
                    target.code[1].to_ascii_uppercase()
                );
                frame.fill_text(Text {
                    content: label,
                    position: Point::new(placed.x + placed.w * 0.5, placed.y + placed.h * 0.5),
                    color: fg,
                    size: 10.5.into(),
                    font: cosmic::font::semibold(),
                    align_x: TextAlign::Center,
                    align_y: Vertical::Center,
                    ..Text::default()
                });
            }
        }
    }

    fn draw_grid(&self, frame: &mut Frame, size: Size) {
        let p = self.palette;
        let rows = GRID_ROW_KEYS.len();
        let cols = GRID_COL_KEYS.len();
        let cell_w = size.width / cols as f32;
        let cell_h = size.height / rows as f32;

        // Grid hairlines
        let line_color = p.pill_edge;
        for c in 1..cols {
            let x = (c as f32) * cell_w;
            let path = Path::line(Point::new(x, 0.0), Point::new(x, size.height));
            frame.stroke(&path, Stroke::default().with_color(line_color).with_width(1.0));
        }
        for r in 1..rows {
            let y = (r as f32) * cell_h;
            let path = Path::line(Point::new(0.0, y), Point::new(size.width, y));
            frame.stroke(&path, Stroke::default().with_color(line_color).with_width(1.0));
        }

        match self.grid.stage {
            GridStage::PickRow | GridStage::PickCol { .. } => {
                let active_row = match self.grid.stage {
                    GridStage::PickCol { row } => Some(row),
                    _ => None,
                };
                for (r, &rk) in GRID_ROW_KEYS.iter().enumerate() {
                    if let Some(sel) = active_row
                        && sel != r
                    {
                        continue;
                    }
                    for (c, &ck) in GRID_COL_KEYS.iter().enumerate() {
                        let cx = (c as f32) * cell_w;
                        let cy = (r as f32) * cell_h;
                        if active_row == Some(r) {
                            let cell_box = Path::rectangle(
                                Point::new(cx + 1.0, cy + 1.0),
                                Size::new((cell_w - 2.0).max(1.0), (cell_h - 2.0).max(1.0)),
                            );
                            frame.fill(&cell_box, p.selection);
                            frame.stroke(
                                &cell_box,
                                Stroke::default().with_color(p.accent).with_width(1.25),
                            );
                        }

                        let pill_w: f32 = 34.0;
                        let pill_h: f32 = 22.0;
                        let px = cx + (cell_w - pill_w) * 0.5;
                        let py = cy + (cell_h - pill_h) * 0.5;
                        let pill = rounded_rect(px, py, pill_w, pill_h, 6.0);
                        let (bg, edge, fg) = if active_row == Some(r) {
                            (p.accent, p.active_edge, p.fg_on_accent)
                        } else {
                            (p.card.bg, p.card.edge, p.fg)
                        };
                        frame.fill(&pill, bg);
                        frame.stroke(&pill, Stroke::default().with_color(edge).with_width(1.25));
                        frame.fill_text(Text {
                            content: format!(
                                "{}{}",
                                rk.to_ascii_uppercase(),
                                ck.to_ascii_uppercase()
                            ),
                            position: Point::new(px + pill_w * 0.5, py + pill_h * 0.5),
                            color: fg,
                            size: 12.5.into(),
                            font: cosmic::font::semibold(),
                            align_x: TextAlign::Center,
                            align_y: Vertical::Center,
                            ..Text::default()
                        });
                    }
                }
            }
            GridStage::Subgrid { row, col } | GridStage::Nudge { row, col, .. } => {
                let cx = (col as f32) * cell_w;
                let cy = (row as f32) * cell_h;
                let cell_path = rounded_rect(cx, cy, cell_w, cell_h, 4.0);
                frame.fill(&cell_path, p.selection);
                frame.stroke(
                    &cell_path,
                    Stroke::default().with_color(p.accent).with_width(2.0),
                );

                let sw = cell_w / 3.0;
                let sh = cell_h / 3.0;
                for i in 1..3 {
                    let vx = cx + (i as f32) * sw;
                    frame.stroke(
                        &Path::line(Point::new(vx, cy), Point::new(vx, cy + cell_h)),
                        Stroke::default().with_color(p.accent).with_width(1.0),
                    );
                    let hy = cy + (i as f32) * sh;
                    frame.stroke(
                        &Path::line(Point::new(cx, hy), Point::new(cx + cell_w, hy)),
                        Stroke::default().with_color(p.accent).with_width(1.0),
                    );
                }

                for (sr, sub_row) in SUBGRID_KEYS.iter().enumerate() {
                    for (sc, &key) in sub_row.iter().enumerate() {
                        let sx = cx + (sc as f32) * sw;
                        let sy = cy + (sr as f32) * sh;
                        let pill_w: f32 = 22.0;
                        let pill_h: f32 = 20.0;
                        let px = sx + (sw - pill_w) * 0.5;
                        let py = sy + (sh - pill_h) * 0.5;
                        let pill = rounded_rect(px, py, pill_w, pill_h, 5.0);
                        frame.fill(&pill, p.card.bg);
                        frame.stroke(
                            &pill,
                            Stroke::default().with_color(p.accent).with_width(1.25),
                        );
                        frame.fill_text(Text {
                            content: key.to_ascii_uppercase().to_string(),
                            position: Point::new(px + pill_w * 0.5, py + pill_h * 0.5),
                            color: p.fg,
                            size: 11.5.into(),
                            font: cosmic::font::semibold(),
                            align_x: TextAlign::Center,
                            align_y: Vertical::Center,
                            ..Text::default()
                        });
                    }
                }

                // Live precision crosshair
                let cur_x = self.grid.cursor.0 as f32 - self.origin_x;
                let cur_y = self.grid.cursor.1 as f32 - self.origin_y;
                let ring = Path::circle(Point::new(cur_x, cur_y), 7.0);
                frame.stroke(
                    &ring,
                    Stroke::default().with_color(p.fg_on_accent).with_width(3.0),
                );
                frame.stroke(&ring, Stroke::default().with_color(p.accent).with_width(1.8));
                let dot = Path::circle(Point::new(cur_x, cur_y), 2.5);
                frame.fill(&dot, p.accent);
            }
        }
    }

    fn draw_drag_anchor(&self, frame: &mut Frame, x: f32, y: f32) {
        let p = self.palette;
        let outer = Path::circle(Point::new(x, y), 11.0);
        frame.fill(&outer, p.accent);
        frame.stroke(
            &outer,
            Stroke::default().with_color(p.fg_on_accent).with_width(1.75),
        );
        frame.fill_text(Text {
            content: "A".to_string(),
            position: Point::new(x, y),
            color: p.fg_on_accent,
            size: 11.0.into(),
            font: cosmic::font::semibold(),
            align_x: TextAlign::Center,
            align_y: Vertical::Center,
            ..Text::default()
        });
    }

    pub fn hud_words(&self) -> HudWords {
        let mode = match (self.mode, self.drag_origin.is_some()) {
            (_, true) => "DRAG → B",
            (NavMode::Hints, false) => "HINTS",
            (NavMode::Grid, false) => match self.grid.stage {
                GridStage::PickRow | GridStage::PickCol { .. } => "GRID",
                GridStage::Subgrid { .. } => "SUBGRID",
                GridStage::Nudge { .. } => "NUDGE",
            },
        };

        let status = match self.mode {
            NavMode::Hints => hints_hud_status(
                self.store.matching_count(),
                self.store.prefix(),
                self.a11y_loading,
                self.a11y_note,
            ),
            NavMode::Grid => match self.grid.stage {
                GridStage::PickRow => "Row (A S D F G H) · Tab: Hints".to_string(),
                GridStage::PickCol { row } => format!(
                    "Row {} · Col (A S D F G H J K)",
                    GRID_ROW_KEYS[row].to_ascii_uppercase()
                ),
                GridStage::Subgrid { .. } => {
                    "Subgrid (QWE/ASD/ZXC) · Hold+Arrows: Nudge · Enter: Click".to_string()
                }
                GridStage::Nudge { .. } => {
                    "Arrows: Nudge (Ctrl=2px) · Release/Enter: Click · Bksp: Back".to_string()
                }
            },
        };

        HudWords { mode, action: self.pending_action.label(), status }
    }

    fn draw_hud(&self, frame: &mut Frame, size: Size) {
        let p = self.palette;
        let HudWords { mode, action, status } = self.hud_words();

        let legend = format!(
            "{}  |  {}  |  Tab: Switch · ⇧Tab: Free · Space: Drag · Shift: Right · Alt: Hover · Ctrl: Double · PgUp/Dn: Scroll · Esc: Close",
            action,
            status
        );

        let hud_w = (size.width - 48.0).clamp(320.0, 920.0);
        let hud_h = 34.0;
        let hx = (size.width - hud_w) * 0.5;
        // Sit cleanly above the bottom dock so dock icons and HUD never overlap.
        let hy = (size.height - hud_h - 82.0).max(8.0);

        let shadow = rounded_rect(hx, hy + 2.0, hud_w, hud_h, 12.0);
        frame.fill(&shadow, p.card.shadow);

        let card = rounded_rect(hx, hy, hud_w, hud_h, 12.0);
        frame.fill(&card, p.card.bg);
        frame.stroke(&card, Stroke::default().with_color(p.card.edge).with_width(1.0));

        // Mode pill inside HUD left
        let badge_w = 82.0;
        let badge_h = 22.0;
        let bx = hx + 8.0;
        let by = hy + (hud_h - badge_h) * 0.5;
        let badge = rounded_rect(bx, by, badge_w, badge_h, 7.0);
        frame.fill(&badge, p.accent);
        frame.fill_text(Text {
            content: mode.to_string(),
            position: Point::new(bx + badge_w * 0.5, by + badge_h * 0.5),
            color: p.fg_on_accent,
            size: 11.0.into(),
            font: cosmic::font::semibold(),
            align_x: TextAlign::Center,
            align_y: Vertical::Center,
            ..Text::default()
        });

        frame.fill_text(Text {
            content: legend,
            position: Point::new(bx + badge_w + 12.0, hy + hud_h * 0.5),
            color: p.fg,
            size: 11.5.into(),
            font: cosmic::font::default(),
            align_x: TextAlign::Left,
            align_y: Vertical::Center,
            ..Text::default()
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pill_colors_preserve_settings_palette_alpha_without_overrides() {
        let accent = Color::from_rgb8(0x3B, 0x82, 0xF6);
        let glass = Palette::new_with_blur(true, accent, 0.72, true);
        let (focused_bg, _, _, _) = hint_pill_colors(glass, false, true, TargetSource::A11y);
        let (bg_win_bg, _, _, _) = hint_pill_colors(glass, false, false, TargetSource::A11y);
        assert_eq!(focused_bg.a, glass.card.bg.a);
        assert_eq!(bg_win_bg.a, glass.pill.a);

        let opaque = Palette::new_with_blur(true, accent, 0.72, false);
        let (opaque_focused, _, _, _) = hint_pill_colors(opaque, false, true, TargetSource::A11y);
        let (opaque_bg, _, _, _) = hint_pill_colors(opaque, false, false, TargetSource::A11y);
        assert_eq!(opaque_focused.a, 1.0);
        assert_eq!(opaque_bg.a, 1.0);
    }

    #[test]
    fn hud_status_never_contains_debug_timing_metrics() {
        let s = hints_hud_status(38, Some('a'), false, None);
        assert_eq!(s, "38 targets · prefix 'A'");
        assert!(!s.contains("ms"));
        assert!(!s.contains("a11y"));
        assert!(!s.contains("open"));
    }

    #[test]
    fn big_target_pill_sits_inside_top_left_without_covering_its_small_child() {
        use lume_a11y::Rect;

        let mk = |code: [char; 2], x: f64, y: f64, w: f64, h: f64, kind: &str| HintTarget {
            code,
            rect: Rect { x, y, w, h },
            focused_window: true,
            source: TargetSource::A11y,
            kind: kind.to_string(),
        };
        // A thumbnail, the duration badge inside it, the title below and the chips above.
        let targets = vec![
            mk(['a', 'a'], 221.0, 215.0, 80.0, 46.0, "button"),
            mk(['a', 's'], 221.0, 315.0, 565.0, 317.0, "media"),
            mk(['a', 'd'], 700.0, 596.0, 78.0, 28.0, "link"),
            mk(['a', 'f'], 285.0, 650.0, 445.0, 64.0, "link"),
        ];
        let placed = layout_hint_pills(&targets, 0.0, 0.0, Size::new(1280.0, 900.0), None);
        let thumb = placed.iter().find(|p| p.target_index == 1).unwrap();
        assert!((thumb.x - (221.0 + INSIDE_PAD)).abs() < 0.01, "{thumb:?}");
        assert!((thumb.y - (315.0 + INSIDE_PAD)).abs() < 0.01, "{thumb:?}");
        assert!(thumb.anchor.is_none());
        let badge = BoxF { x: 700.0, y: 596.0, w: 78.0, h: 28.0 };
        for p in &placed {
            let b = BoxF { x: p.x, y: p.y, w: p.w, h: p.h };
            if p.target_index != 2 {
                assert!(b.overlap_area(&badge) == 0.0, "pill {p:?} covers the badge");
            }
            for q in &placed {
                let c = BoxF { x: q.x, y: q.y, w: q.w, h: q.h };
                if q.target_index != p.target_index {
                    assert!(!b.intersects(&c, HINT_PILL_GAP - 0.01));
                }
            }
        }
        // Small targets still carry their pill outside.
        let title = placed.iter().find(|p| p.target_index == 3).unwrap();
        let tb = BoxF { x: title.x, y: title.y, w: title.w, h: title.h };
        assert!(tb.overlap_area(&BoxF { x: 285.0, y: 650.0, w: 445.0, h: 64.0 }) == 0.0);
    }

    #[test]
    fn big_target_pill_steps_aside_from_a_child_in_its_top_left_corner() {
        use lume_a11y::Rect;

        let mk = |code: [char; 2], x: f64, y: f64, w: f64, h: f64| HintTarget {
            code,
            rect: Rect { x, y, w, h },
            focused_window: true,
            source: TargetSource::A11y,
            kind: "link".to_string(),
        };
        // An image link with a small "live" button in its top-left corner.
        let targets = vec![mk(['a', 'a'], 200.0, 300.0, 400.0, 225.0), mk(['a', 's'], 204.0, 304.0, 44.0, 22.0)];
        let placed = layout_hint_pills(&targets, 0.0, 0.0, Size::new(1280.0, 900.0), None);
        let big = placed.iter().find(|p| p.target_index == 0).unwrap();
        let b = BoxF { x: big.x, y: big.y, w: big.w, h: big.h };
        assert!(b.overlap_area(&BoxF { x: 204.0, y: 304.0, w: 44.0, h: 22.0 }) == 0.0, "{big:?}");
        assert!(b.overlap_area(&BoxF { x: 200.0, y: 300.0, w: 400.0, h: 225.0 }) > 0.0, "{big:?}");
    }

    #[test]
    fn layout_pills_never_overlap_or_cover_ssd_and_dense_clusters() {
        use lume_a11y::Rect;

        let mk = |code: [char; 2], x: f64, y: f64, w: f64, h: f64, source: TargetSource, kind: &str| {
            HintTarget {
                code,
                rect: Rect { x, y, w, h },
                focused_window: true,
                source,
                kind: kind.to_string(),
            }
        };

        // Mirrors the real Firefox layout that failed review:
        // - 3 SSD traffic lights at 22px pitch (x=9, 31, 53)
        // - SSD menu + tight top-right Firefox cluster (AA/AJ/AU)
        // - Row of page buttons ("New Project", "Save Changes", ...)
        let targets = vec![
            mk(['w', 'a'], 9.0, 47.0, 14.0, 14.0, TargetSource::Ssd, "close"),
            mk(['w', 's'], 31.0, 47.0, 14.0, 14.0, TargetSource::Ssd, "minimize"),
            mk(['w', 'd'], 53.0, 47.0, 14.0, 14.0, TargetSource::Ssd, "maximize"),
            mk(['w', 'f'], 1251.0, 44.0, 20.0, 20.0, TargetSource::Ssd, "menu"),
            // Tab bar right below traffic lights (mimicking real Firefox geometry).
            mk(['a', 'g'], 4.0, 72.0, 220.0, 34.0, TargetSource::A11y, "tab"),
            mk(['a', 'a'], 1248.0, 72.0, 24.0, 24.0, TargetSource::A11y, "button"),
            mk(['a', 's'], 1248.0, 102.0, 24.0, 24.0, TargetSource::A11y, "button"),
            mk(['a', 'd'], 1216.0, 72.0, 24.0, 24.0, TargetSource::A11y, "button"),
            mk(['a', 'f'], 36.0, 280.0, 120.0, 38.0, TargetSource::A11y, "button"),
            mk(['a', 'j'], 168.0, 280.0, 120.0, 38.0, TargetSource::A11y, "button"),
            mk(['a', 'k'], 300.0, 280.0, 120.0, 38.0, TargetSource::A11y, "button"),
        ];

        let screen = Size::new(1280.0, 800.0);
        let placed = layout_hint_pills(&targets, 0.0, 0.0, screen, None);
        assert_eq!(placed.len(), targets.len());

        // 1. Every pill stays inside screen bounds, keeps >= HINT_PILL_GAP from every other pill,
        //    stays out of the topbar (y >= 38) for window content, and never covers any SSD dot.
        let ssd_boxes: Vec<BoxF> = targets[..4]
            .iter()
            .map(|t| BoxF {
                x: t.rect.x as f32,
                y: t.rect.y as f32,
                w: t.rect.w as f32,
                h: t.rect.h as f32,
            })
            .collect();
        for (i, a) in placed.iter().enumerate() {
            assert!(a.x >= SCREEN_PAD && a.x + a.w <= screen.width - SCREEN_PAD + 0.01);
            assert!(a.y >= 38.0 && a.y + a.h <= screen.height - SCREEN_PAD + 0.01, "pill {i} ({a:?}) entered topbar");
            let ba = BoxF { x: a.x, y: a.y, w: a.w, h: a.h };
            for (j, b) in placed.iter().enumerate().skip(i + 1) {
                let bb = BoxF { x: b.x, y: b.y, w: b.w, h: b.h };
                assert!(
                    !ba.intersects(&bb, HINT_PILL_GAP - 0.01),
                    "pills {i} ({ba:?}) and {j} ({bb:?}) overlap or touch"
                );
            }
            for (k, sb) in ssd_boxes.iter().enumerate() {
                assert!(
                    ba.overlap_area(sb) == 0.0,
                    "pill {i} ({ba:?}) covers SSD control {k} ({sb:?})"
                );
            }
            // 2. No pill covers its own target rectangle.
            let t = &targets[a.target_index].rect;
            let tb = BoxF {
                x: t.x as f32,
                y: t.y as f32,
                w: t.w as f32,
                h: t.h as f32,
            };
            assert!(
                ba.overlap_area(&tb) == 0.0,
                "pill {i} ({ba:?}) covers its own target ({tb:?})"
            );
        }
    }
}
