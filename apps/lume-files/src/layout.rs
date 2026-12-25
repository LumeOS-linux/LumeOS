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

/// The list's zoom steps: the icon, px. Nautilus's three sizes are among
/// them, with steps of 14 to 25 % between (Nautilus doubles at each level).
pub const LIST_ICONS: [u16; 9] = [16, 20, 24, 28, 32, 40, 48, 56, 64];
/// The grid's zoom steps: the icon, px, Nautilus's five sizes among them.
pub const GRID_ICONS: [u16; 10] = [48, 56, 64, 80, 96, 112, 136, 168, 208, 256];
/// Nautilus 51's list zoom levels (small, medium, large): the icon, px.
pub const NAUTILUS_LIST: [u16; 3] = [16, 32, 64];
/// Nautilus 51's grid zoom levels (small, small-plus, medium, large,
/// extra-large): the icon, px.
pub const NAUTILUS_GRID: [u16; 5] = [48, 64, 96, 168, 256];
/// The step Ctrl+0 goes back to: Nautilus's `zoom_level_standard`, medium.
pub const LIST_STANDARD: u8 = 4;
pub const GRID_STANDARD: u8 = 4;

const fn steps(view: View) -> (&'static [u16], &'static [u16]) {
    match view {
        View::List => (&LIST_ICONS, &NAUTILUS_LIST),
        View::Grid => (&GRID_ICONS, &NAUTILUS_GRID),
    }
}

/// Which of `sizes` is nearest to `px`, by ratio.
fn nearest(sizes: &[u16], px: u16) -> u8 {
    let off = |s: u16| (f32::from(s) / f32::from(px.max(1))).ln().abs();
    (0..sizes.len()).min_by(|&a, &b| off(sizes[a]).total_cmp(&off(sizes[b]))).unwrap_or(0) as u8
}

/// The icon size of `step`, px.
pub fn step_px(view: View, step: u8) -> u16 {
    let (fine, _) = steps(view);
    fine[usize::from(step).min(fine.len() - 1)]
}

/// The step whose icon is nearest to `px`.
pub fn step_of_px(view: View, px: u16) -> u8 {
    nearest(steps(view).0, px)
}

/// The Nautilus level nearest to `step`: what its GSettings can say of it.
pub fn nautilus_level(view: View, step: u8) -> u8 {
    nearest(steps(view).1, step_px(view, step))
}

/// The step as large as Nautilus's `level`.
pub fn step_of_level(view: View, level: u8) -> u8 {
    let (_, levels) = steps(view);
    step_of_px(view, levels[usize::from(level).min(levels.len() - 1)])
}

/// A list row at zoom step `step`: `(row pitch, gap between rows)`, px, as measured
/// on Nautilus 51.2 with GTK 4.24 (the medium level: a 38 px row, 3 px above
/// and below its 32 px icon, 2 px to the next row).
pub fn list_row(step: u8) -> (f32, f32) {
    const LINE: f32 = 16.0;
    const PAD: f32 = 3.0;
    const GAP: f32 = 2.0;
    let icon = f32::from(step_px(View::List, step));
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
    /// A search's rows have the folder under the name: there is no room for
    /// its column.
    pub folder_under: bool,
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
        folder_under: false,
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
        folder_under: false,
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

    /// Highest zoom step for `view`.
    pub const fn max_zoom(view: View) -> u8 {
        match view {
            View::List => (LIST_ICONS.len() - 1) as u8,
            View::Grid => (GRID_ICONS.len() - 1) as u8,
        }
    }

    /// Ctrl+0's step for `view`.
    pub const fn standard_zoom(view: View) -> u8 {
        match view {
            View::List => LIST_STANDARD,
            View::Grid => GRID_STANDARD,
        }
    }

    /// This layout at the given zoom steps.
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
    fn zoom_goes_in_small_steps_between_nautilus_ends() {
        for (view, sizes) in [(View::List, &LIST_ICONS[..]), (View::Grid, &GRID_ICONS[..])] {
            for w in sizes.windows(2) {
                let grows = f32::from(w[1]) / f32::from(w[0]);
                assert!((1.12..=1.26).contains(&grows), "{view:?} {w:?}: {grows}");
            }
            let levels = steps(view).1;
            assert_eq!((sizes.first(), sizes.last()), (levels.first(), levels.last()));
        }
        assert_eq!(step_px(View::List, LIST_STANDARD), 32);
        assert_eq!(step_px(View::Grid, GRID_STANDARD), 96);
    }

    #[test]
    fn nautilus_levels_keep_their_exact_size() {
        for view in [View::List, View::Grid] {
            for (level, &px) in steps(view).1.iter().enumerate() {
                let step = step_of_level(view, level as u8);
                assert_eq!(step_px(view, step), px);
                assert_eq!(nautilus_level(view, step), level as u8);
            }
        }
        let levels = |view: View| (0..=Layout::max_zoom(view)).map(|s| nautilus_level(view, s)).collect::<Vec<_>>();
        assert_eq!(levels(View::List), [0, 0, 1, 1, 1, 1, 2, 2, 2]);
        assert_eq!(levels(View::Grid), [0, 1, 1, 2, 2, 2, 3, 3, 4, 4]);
    }

    #[test]
    fn rows_follow_the_step() {
        let small = Layout::NAUTILUS.with_zoom(0, 0);
        assert_eq!((small.list_icon, small.row_h, small.row_gap, small.grid_icon), (16, 24.0, 2.0, 48));
        let medium = Layout::NAUTILUS.with_zoom(LIST_STANDARD, GRID_STANDARD);
        assert_eq!((medium.list_icon, medium.row_h, medium.grid_icon), (32, 40.0, 96));
        let big = Layout::NAUTILUS.with_zoom(99, 99);
        assert_eq!((big.list_icon, big.row_h, big.grid_icon), (64, 72.0, 256));
        let half = medium.zooming_from(&small, 0.5);
        assert_eq!((half.row_h, half.list_icon, half.list_icon_draw), (32.0, 32, 24.0));
    }
}
