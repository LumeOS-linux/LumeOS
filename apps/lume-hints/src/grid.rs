// SPDX-License-Identifier: GPL-3.0-only

//! Mouseless-style Grid + 3×3 Subgrid + pixel Nudge state machine.
//!
//! Layout (pure letters, layout-safe on US and ABNT2):
//! - **Main Grid (6 rows × 8 cols = 48 cells):**
//!   - Row keys: `a s d f g h` (top to bottom)
//!   - Col keys: `a s d f g h j k` (left to right)
//! - **Subgrid (3 × 3 = 9 sub-cells inside the chosen cell):**
//!   - `q w e` (top row)
//!   - `a s d` (middle row)
//!   - `z x c` (bottom row)
//! - **Subgrid Nudge:**
//!   - Hold a subgrid key + press arrow keys (or tap arrow keys directly while aimed) to shift
//!     the crosshair by `NUDGE_STEP_PX` (`8 px`, or `2 px` with `Ctrl`) before committing.

use lume_a11y::Rect;

pub const GRID_ROW_KEYS: &[char] = &['a', 's', 'd', 'f', 'g', 'h'];
pub const GRID_COL_KEYS: &[char] = &['a', 's', 'd', 'f', 'g', 'h', 'j', 'k'];

pub const SUBGRID_KEYS: [[char; 3]; 3] = [['q', 'w', 'e'], ['a', 's', 'd'], ['z', 'x', 'c']];

pub const NUDGE_STEP_PX: f64 = 8.0;
pub const NUDGE_FINE_STEP_PX: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GridStage {
    /// Choosing primary cell row key (`GRID_ROW_KEYS`).
    PickRow,
    /// Row chosen; choosing primary cell col key (`GRID_COL_KEYS`).
    PickCol { row: usize },
    /// Zoomed into primary cell `(row, col)`: showing 3×3 subgrid.
    Subgrid { row: usize, col: usize },
    /// Fine pixel-nudge crosshair inside the monitor (either from holding a subgrid key
    /// or pressing arrows inside subgrid). Releasing held key or pressing Enter commits.
    Nudge {
        row: usize,
        col: usize,
        held_key: Option<char>,
        nudged: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridOutcome {
    /// State updated; stay in overlay (optional live pointer preview move).
    Updated { preview_point: Option<(f64, f64)> },
    /// Target point selected and ready to execute the pending action.
    Commit { x: f64, y: f64 },
    /// Key did not apply to current stage.
    Ignored,
}

#[derive(Debug, Clone)]
pub struct GridState {
    pub bounds: Rect,
    pub stage: GridStage,
    pub cursor: (f64, f64),
}

impl GridState {
    pub fn new(bounds: Rect) -> Self {
        Self {
            cursor: bounds.center(),
            bounds,
            stage: GridStage::PickRow,
        }
    }

    pub fn reset(&mut self, bounds: Rect) {
        self.bounds = bounds;
        self.stage = GridStage::PickRow;
        self.cursor = bounds.center();
    }

    /// Global rectangle of main-grid cell `(row, col)`.
    pub fn cell_rect(&self, row: usize, col: usize) -> Rect {
        let rows = GRID_ROW_KEYS.len() as f64;
        let cols = GRID_COL_KEYS.len() as f64;
        let cw = self.bounds.w / cols;
        let ch = self.bounds.h / rows;
        Rect {
            x: self.bounds.x + (col as f64) * cw,
            y: self.bounds.y + (row as f64) * ch,
            w: cw,
            h: ch,
        }
    }

    /// Global rectangle of 3×3 subgrid cell `(sr, sc)` inside main cell `(row, col)`.
    pub fn subcell_rect(&self, row: usize, col: usize, sr: usize, sc: usize) -> Rect {
        let cell = self.cell_rect(row, col);
        let sw = cell.w / 3.0;
        let sh = cell.h / 3.0;
        Rect {
            x: cell.x + (sc as f64) * sw,
            y: cell.y + (sr as f64) * sh,
            w: sw,
            h: sh,
        }
    }

    pub fn subgrid_key_pos(ch: char) -> Option<(usize, usize)> {
        let ch = ch.to_ascii_lowercase();
        for (sr, row) in SUBGRID_KEYS.iter().enumerate() {
            for (sc, &k) in row.iter().enumerate() {
                if k == ch {
                    return Some((sr, sc));
                }
            }
        }
        None
    }

    /// Handles a letter key press in Grid / Subgrid / Nudge mode.
    pub fn on_char_press(&mut self, ch: char) -> GridOutcome {
        let ch = ch.to_ascii_lowercase();
        match self.stage {
            GridStage::PickRow => {
                if let Some(row) = GRID_ROW_KEYS.iter().position(|&k| k == ch) {
                    self.stage = GridStage::PickCol { row };
                    GridOutcome::Updated { preview_point: None }
                } else {
                    GridOutcome::Ignored
                }
            }
            GridStage::PickCol { row } => {
                if let Some(col) = GRID_COL_KEYS.iter().position(|&k| k == ch) {
                    self.stage = GridStage::Subgrid { row, col };
                    let pt = self.cell_rect(row, col).center();
                    self.cursor = pt;
                    GridOutcome::Updated {
                        preview_point: Some(pt),
                    }
                } else {
                    GridOutcome::Ignored
                }
            }
            GridStage::Subgrid { row, col } => {
                if let Some((sr, sc)) = Self::subgrid_key_pos(ch) {
                    let pt = self.subcell_rect(row, col, sr, sc).center();
                    self.cursor = pt;
                    // Enter hold-to-nudge state: releasing `ch` without nudging commits immediately
                    // as a tap; pressing arrows while holding `ch` nudges and commits on release!
                    self.stage = GridStage::Nudge {
                        row,
                        col,
                        held_key: Some(ch),
                        nudged: false,
                    };
                    GridOutcome::Updated {
                        preview_point: Some(pt),
                    }
                } else {
                    GridOutcome::Ignored
                }
            }
            GridStage::Nudge { row, col, held_key, .. } => {
                // Ignore auto-repeat of the currently held subgrid key.
                if held_key == Some(ch) {
                    return GridOutcome::Ignored;
                }
                // Allow picking a different subgrid key directly while nudging without a held key.
                if held_key.is_none()
                    && let Some((sr, sc)) = Self::subgrid_key_pos(ch)
                {
                    let pt = self.subcell_rect(row, col, sr, sc).center();
                    self.cursor = pt;
                    self.stage = GridStage::Nudge {
                        row,
                        col,
                        held_key: Some(ch),
                        nudged: false,
                    };
                    return GridOutcome::Updated {
                        preview_point: Some(pt),
                    };
                }
                GridOutcome::Ignored
            }
        }
    }

    /// Handles a letter key release (commits when a held subgrid key is released).
    pub fn on_char_release(&mut self, ch: char) -> GridOutcome {
        let ch = ch.to_ascii_lowercase();
        if let GridStage::Nudge {
            held_key: Some(k), ..
        } = self.stage
            && k == ch
        {
            return GridOutcome::Commit {
                x: self.cursor.0,
                y: self.cursor.1,
            };
        }
        GridOutcome::Ignored
    }

    /// Handles directional arrow nudge (`dx`, `dy` in `-1..=1`).
    pub fn on_nudge(&mut self, dx: i8, dy: i8, fine: bool) -> GridOutcome {
        let step = if fine {
            NUDGE_FINE_STEP_PX
        } else {
            NUDGE_STEP_PX
        };
        match self.stage {
            GridStage::Subgrid { row, col } => {
                self.stage = GridStage::Nudge {
                    row,
                    col,
                    held_key: None,
                    nudged: true,
                };
            }
            GridStage::Nudge {
                row,
                col,
                held_key,
                ..
            } => {
                self.stage = GridStage::Nudge {
                    row,
                    col,
                    held_key,
                    nudged: true,
                };
            }
            GridStage::PickRow | GridStage::PickCol { .. } => {
                return GridOutcome::Ignored;
            }
        }
        let nx = (self.cursor.0 + f64::from(dx) * step)
            .clamp(self.bounds.x, self.bounds.x + self.bounds.w - 1.0);
        let ny = (self.cursor.1 + f64::from(dy) * step)
            .clamp(self.bounds.y, self.bounds.y + self.bounds.h - 1.0);
        self.cursor = (nx, ny);
        GridOutcome::Updated {
            preview_point: Some((nx, ny)),
        }
    }

    /// Commits the current cell/crosshair center (Enter key).
    pub fn on_confirm(&self) -> GridOutcome {
        match self.stage {
            GridStage::Subgrid { .. } | GridStage::Nudge { .. } => GridOutcome::Commit {
                x: self.cursor.0,
                y: self.cursor.1,
            },
            GridStage::PickRow | GridStage::PickCol { .. } => GridOutcome::Ignored,
        }
    }

    /// Steps back one level (Backspace). Returns `true` if handled internally.
    pub fn step_back(&mut self) -> bool {
        match self.stage {
            GridStage::PickRow => false,
            GridStage::PickCol { .. } => {
                self.stage = GridStage::PickRow;
                true
            }
            GridStage::Subgrid { row, .. } => {
                self.stage = GridStage::PickCol { row };
                true
            }
            GridStage::Nudge { row, col, .. } => {
                self.stage = GridStage::Subgrid { row, col };
                self.cursor = self.cell_rect(row, col).center();
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds() -> Rect {
        Rect {
            x: 0.0,
            y: 0.0,
            w: 1600.0,
            h: 1200.0,
        }
    }

    #[test]
    fn grid_drilldown_subgrid_tap_and_hold_nudge() {
        let mut g = GridState::new(bounds());
        // Row 0 ('a'), Col 0 ('a') -> cell (0..200, 0..200)
        assert!(matches!(g.on_char_press('a'), GridOutcome::Updated { .. }));
        assert_eq!(g.stage, GridStage::PickCol { row: 0 });
        assert!(matches!(g.on_char_press('a'), GridOutcome::Updated { .. }));
        assert_eq!(g.stage, GridStage::Subgrid { row: 0, col: 0 });

        // Press center subgrid key ('s') -> center of (0..200, 0..200) is (100, 100)
        let out = g.on_char_press('s');
        assert_eq!(out, GridOutcome::Updated { preview_point: Some((100.0, 100.0)) });

        // Nudge right +8px, down +2px (fine) while holding 's'
        assert_eq!(g.on_nudge(1, 0, false), GridOutcome::Updated { preview_point: Some((108.0, 100.0)) });
        assert_eq!(g.on_nudge(0, 1, true), GridOutcome::Updated { preview_point: Some((108.0, 102.0)) });

        // Release 's' -> commits exact nudged coordinates!
        assert_eq!(g.on_char_release('s'), GridOutcome::Commit { x: 108.0, y: 102.0 });
    }

    #[test]
    fn step_back_navigates_cleanly_up_grid_levels() {
        let mut g = GridState::new(bounds());
        assert!(!g.step_back());
        g.on_char_press('s');
        assert!(g.step_back());
        assert_eq!(g.stage, GridStage::PickRow);
        g.on_char_press('d');
        g.on_char_press('f');
        assert!(matches!(g.stage, GridStage::Subgrid { row: 2, col: 3 }));
        assert!(g.step_back());
        assert_eq!(g.stage, GridStage::PickCol { row: 2 });
    }
}
