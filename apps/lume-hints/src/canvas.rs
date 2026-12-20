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

use crate::grid::{GRID_COL_KEYS, GRID_ROW_KEYS, GridStage, GridState, SUBGRID_KEYS};
use crate::hints::{HintStore, TargetSource};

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

        // Draw background-window targets first, focused-window targets on top.
        for focused_pass in [false, true] {
            for target in self.store.targets() {
                if target.focused_window != focused_pass {
                    continue;
                }
                if let Some(ch) = prefix
                    && target.code[0] != ch
                {
                    continue;
                }

                let lx = target.rect.x as f32 - self.origin_x;
                let ly = target.rect.y as f32 - self.origin_y;
                let lw = target.rect.w as f32;
                let lh = target.rect.h as f32;
                if lx + lw < 0.0 || ly + lh < 0.0 || lx > size.width || ly > size.height {
                    continue;
                }

                // When filtered by a typed first letter, outline each remaining candidate rect
                // so the user sees the exact click target before pressing the second letter.
                if prefix.is_some() {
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

                let pill_w: f32 = 28.0;
                let pill_h: f32 = 19.0;
                let px = (lx - 2.0).clamp(4.0, (size.width - pill_w - 4.0).max(4.0));
                let py = (ly - 2.0).clamp(4.0, (size.height - pill_h - 4.0).max(4.0));
                let pill = rounded_rect(px, py, pill_w, pill_h, 5.0);

                let (bg, border, border_w, fg) =
                    hint_pill_colors(p, prefix.is_some(), target.focused_window, target.source);

                // Subtle elevation shadow from palette token.
                let shadow = rounded_rect(px, py + 1.5, pill_w, pill_h, 5.0);
                frame.fill(&shadow, p.card.shadow);

                frame.fill(&pill, bg);
                frame.stroke(&pill, Stroke::default().with_color(border).with_width(border_w));

                let label = format!(
                    "{}{}",
                    target.code[0].to_ascii_uppercase(),
                    target.code[1].to_ascii_uppercase()
                );
                frame.fill_text(Text {
                    content: label,
                    position: Point::new(px + pill_w * 0.5, py + pill_h * 0.5),
                    color: fg,
                    size: 11.5.into(),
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

    fn draw_hud(&self, frame: &mut Frame, size: Size) {
        let p = self.palette;
        let mode_str = match (self.mode, self.drag_origin.is_some()) {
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

        let legend = format!(
            "{}  |  {}  |  Tab: Switch · Space: Drag · Shift: Right · Alt: Hover · Ctrl: Double · PgUp/Dn: Scroll · Esc: Close",
            self.pending_action.label(),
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
            content: mode_str.to_string(),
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
}
