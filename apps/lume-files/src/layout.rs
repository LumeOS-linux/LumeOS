// SPDX-License-Identifier: GPL-3.0-only
//! The few knobs the two visual directions differ in, so picking one is a
//! preset and not a rewrite. `--layout nautilus|finder` (or LUME_FILES_LAYOUT)
//! picks a preset; the Finder's is the default (the owner chose macOS for
//! the suite), Nautilus's stays as the option.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    List,
    Grid,
}

/// Nautilus 51's list zoom levels (small, medium, large): the icon, px.
pub const LIST_ICONS: [u16; 3] = [16, 32, 64];
/// Nautilus 51's grid zoom levels (small, small-plus, medium, large,
/// extra-large): the icon, px.
pub const GRID_ICONS: [u16; 5] = [48, 64, 96, 168, 256];
/// The level Ctrl+0 goes back to (Nautilus's `zoom_level_standard`).
pub const LIST_STANDARD: u8 = 1;
pub const GRID_STANDARD: u8 = 2;

/// A list row at `level`: `(row pitch, gap between rows)`, px, as measured
/// on Nautilus 51.2 with GTK 4.24 (the medium level: a 38 px row, 3 px above
/// and below its 32 px icon, 2 px to the next row).
pub fn list_row(level: u8) -> (f32, f32) {
    const LINE: f32 = 16.0;
    const PAD: f32 = 3.0;
    const GAP: f32 = 2.0;
    let icon = f32::from(LIST_ICONS[usize::from(level.min(2))]);
    (icon.max(LINE) + 2.0 * PAD + GAP, GAP)
}

#[derive(Clone, Copy, Debug)]
pub struct Layout {
    /// List row pitch (the row and the gap after it), px.
    pub row_h: f32,
    /// The gap between list rows, px (inside `row_h`).
    pub row_gap: f32,
    /// List icon size, px: the size icons are loaded at.
    pub list_icon: u16,
    /// The size list icons are drawn at (differs while zooming).
    pub list_icon_draw: f32,
    /// Grid icon size, px (the cell is wider: the name wraps under it).
    pub grid_icon: u16,
    /// The size grid icons are drawn at (differs while zooming).
    pub grid_icon_draw: f32,
    /// Section headers in the sidebar (Favorites / Locations / Devices).
    pub section_headers: bool,
    /// The view a new tab opens with.
    pub default_view: View,
}

impl Layout {
    pub const NAUTILUS: Layout = Layout {
        row_h: 40.0,
        row_gap: 2.0,
        list_icon: 32,
        list_icon_draw: 32.0,
        grid_icon: 96,
        grid_icon_draw: 96.0,
        section_headers: false,
        default_view: View::List,
    };

    pub const FINDER: Layout = Layout {
        row_h: 26.0,
        row_gap: 4.0,
        list_icon: 16,
        list_icon_draw: 16.0,
        grid_icon: 64,
        grid_icon_draw: 64.0,
        section_headers: true,
        default_view: View::Grid,
    };

    pub fn from_name(name: &str) -> Option<Layout> {
        match name {
            "nautilus" | "a" | "A" => Some(Self::NAUTILUS),
            "finder" | "b" | "B" => Some(Self::FINDER),
            _ => None,
        }
    }

    pub const fn name(&self) -> &'static str {
        if self.section_headers { "finder" } else { "nautilus" }
    }

    /// Grid cell width for the icon size (icon plus room for the name).
    pub fn grid_cell_w(&self) -> f32 {
        self.grid_icon_draw + 48.0
    }

    /// Highest zoom level for `view`.
    pub const fn max_zoom(view: View) -> u8 {
        match view {
            View::List => (LIST_ICONS.len() - 1) as u8,
            View::Grid => (GRID_ICONS.len() - 1) as u8,
        }
    }

    /// Ctrl+0's level for `view`.
    pub const fn standard_zoom(view: View) -> u8 {
        match view {
            View::List => LIST_STANDARD,
            View::Grid => GRID_STANDARD,
        }
    }

    /// This layout at the given zoom levels.
    pub fn with_zoom(mut self, list: u8, grid: u8) -> Self {
        let list = list.min(Self::max_zoom(View::List));
        let grid = grid.min(Self::max_zoom(View::Grid));
        (self.row_h, self.row_gap) = list_row(list);
        self.list_icon = LIST_ICONS[usize::from(list)];
        self.list_icon_draw = f32::from(self.list_icon);
        self.grid_icon = GRID_ICONS[usize::from(grid)];
        self.grid_icon_draw = f32::from(self.grid_icon);
        self
    }

    /// Part way (`p` from 0 to 1) from `from`'s sizes to these: what a zoom
    /// draws while rows and icons grow. Icons keep loading at the new size.
    pub fn zooming_from(mut self, from: &Layout, p: f32) -> Self {
        let lerp = |a: f32, b: f32| a + (b - a) * p;
        self.row_h = lerp(from.row_h, self.row_h);
        self.row_gap = lerp(from.row_gap, self.row_gap);
        self.list_icon_draw = lerp(from.list_icon_draw, self.list_icon_draw);
        self.grid_icon_draw = lerp(from.grid_icon_draw, self.grid_icon_draw);
        self
    }
}

impl Default for Layout {
    fn default() -> Self {
        Self::FINDER
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_levels_match_nautilus() {
        let small = Layout::NAUTILUS.with_zoom(0, 0);
        assert_eq!((small.list_icon, small.row_h, small.row_gap, small.grid_icon), (16, 24.0, 2.0, 48));
        let medium = Layout::NAUTILUS.with_zoom(1, 2);
        assert_eq!((medium.list_icon, medium.row_h, medium.grid_icon), (32, 40.0, 96));
        let big = Layout::NAUTILUS.with_zoom(9, 9);
        assert_eq!((big.list_icon, big.row_h, big.grid_icon), (64, 72.0, 256));
        let half = medium.zooming_from(&small, 0.5);
        assert_eq!((half.row_h, half.list_icon, half.list_icon_draw), (32.0, 32, 24.0));
    }
}
