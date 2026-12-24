// SPDX-License-Identifier: GPL-3.0-only
//! View preferences: sorting, hidden files, the zoom of each view and the
//! list's columns. They are Nautilus's own (`gsettings.rs`): read from its
//! GSettings at startup and when they change, written back on every change
//! (zoom, columns, hidden files), so both file managers agree. Sorting, like
//! Nautilus's menu, changes only the session; its default comes from
//! Nautilus's `default-sort-order`.

use crate::gsettings::Settings;
use crate::layout::{self, Layout, View};

/// Sort key for folder, tree, search, and Starred listings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Modified,
    Size,
    Type,
    Owner,
    Group,
    Permissions,
    DetailedType,
    Created,
    Accessed,
    Recency,
    TrashedOn,
    OriginalLocation,
    Location,
    /// Starred first (a folder's sort Nautilus may have kept).
    Starred,
}

impl SortBy {
    const ALL: [SortBy; 15] = [
        Self::Name,
        Self::Modified,
        Self::Size,
        Self::Type,
        Self::Owner,
        Self::Group,
        Self::Permissions,
        Self::DetailedType,
        Self::Created,
        Self::Accessed,
        Self::Recency,
        Self::TrashedOn,
        Self::OriginalLocation,
        Self::Location,
        Self::Starred,
    ];

    /// Nautilus's attribute name, as a folder's sort metadata keeps it.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Modified => "date_modified",
            Self::Size => "size",
            Self::Type => "type",
            Self::Owner => "owner",
            Self::Group => "group",
            Self::Permissions => "permissions",
            Self::DetailedType => "detailed_type",
            Self::Created => "date_created",
            Self::Accessed => "date_accessed",
            Self::Recency => "recency",
            Self::TrashedOn => "trashed_on",
            Self::OriginalLocation => "trash_orig_path",
            Self::Location => "where",
            Self::Starred => "starred",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.key() == s.trim())
    }

    /// Default direction when clicking a column header for the first time
    /// (Nautilus's `default-sort-order` of each column).
    pub const fn default_ascending(self) -> bool {
        match self {
            Self::Name
            | Self::Type
            | Self::Owner
            | Self::Group
            | Self::Permissions
            | Self::DetailedType
            | Self::OriginalLocation
            | Self::Location => true,
            Self::Modified
            | Self::Size
            | Self::Created
            | Self::Accessed
            | Self::Recency
            | Self::TrashedOn
            | Self::Starred => false,
        }
    }

    /// From Nautilus's `default-sort-order` nick.
    fn from_nautilus(nick: &str) -> Self {
        match nick {
            "size" => Self::Size,
            "type" => Self::Type,
            "mtime" => Self::Modified,
            "atime" => Self::Accessed,
            "btime" => Self::Created,
            "starred" => Self::Starred,
            _ => Self::Name,
        }
    }
}

/// Complete sort rule applied to every folder level, search, and Starred.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SortSpec {
    pub by: SortBy,
    pub ascending: bool,
    pub folders_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        Self { by: SortBy::Name, ascending: true, folders_first: true }
    }
}

impl SortSpec {
    /// Click on a column header: invert if already active, else activate with
    /// that column's natural default direction.
    pub fn toggle_column(&mut self, col: SortBy) {
        if self.by == col {
            self.ascending = !self.ascending;
        } else {
            self.by = col;
            self.ascending = col.default_ascending();
        }
    }
}

/// The list's columns besides Name (always first) and the star (always
/// last where files can be starred), as Nautilus 51 has them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Column {
    Size,
    Type,
    Owner,
    Group,
    Permissions,
    DetailedType,
    Modified,
    Accessed,
    Created,
    Recency,
    TrashedOn,
    OriginalLocation,
    /// The folder of a search result (ours: Nautilus has none).
    Location,
}

pub const COLUMN_COUNT: usize = 13;

/// Where the list is, for the columns that only exist there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Folder,
    Search,
    Trash,
    Recent,
}

impl Column {
    pub const ALL: [Column; COLUMN_COUNT] = [
        Column::Size,
        Column::Type,
        Column::Owner,
        Column::Group,
        Column::Permissions,
        Column::DetailedType,
        Column::Modified,
        Column::Accessed,
        Column::Created,
        Column::Recency,
        Column::TrashedOn,
        Column::OriginalLocation,
        Column::Location,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Size => "Size",
            Self::Type => "Type",
            Self::Owner => "Owner",
            Self::Group => "Group",
            Self::Permissions => "Permissions",
            Self::DetailedType => "Detailed Type",
            Self::Modified => "Modified",
            Self::Accessed => "Accessed",
            Self::Created => "Created",
            Self::Recency => "Recency",
            Self::TrashedOn => "Trashed On",
            Self::OriginalLocation => "Original Location",
            Self::Location => "Location",
        }
    }

    /// Nautilus's name for it in GSettings.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Size => "size",
            Self::Type => "type",
            Self::Owner => "owner",
            Self::Group => "group",
            Self::Permissions => "permissions",
            Self::DetailedType => "detailed_type",
            Self::Modified => "date_modified",
            Self::Accessed => "date_accessed",
            Self::Created => "date_created",
            Self::Recency => "recency",
            Self::TrashedOn => "trashed_on",
            Self::OriginalLocation => "trash_orig_path",
            Self::Location => "where",
        }
    }

    pub fn from_key(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.key() == s.trim())
    }

    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn sort_by(self) -> SortBy {
        match self {
            Self::Size => SortBy::Size,
            Self::Type => SortBy::Type,
            Self::Owner => SortBy::Owner,
            Self::Group => SortBy::Group,
            Self::Permissions => SortBy::Permissions,
            Self::DetailedType => SortBy::DetailedType,
            Self::Modified => SortBy::Modified,
            Self::Accessed => SortBy::Accessed,
            Self::Created => SortBy::Created,
            Self::Recency => SortBy::Recency,
            Self::TrashedOn => SortBy::TrashedOn,
            Self::OriginalLocation => SortBy::OriginalLocation,
            Self::Location => SortBy::Location,
        }
    }

    /// Dates and times sit at the right of their column (Nautilus's xalign 1).
    pub const fn right_aligned(self) -> bool {
        matches!(self, Self::Modified | Self::Accessed | Self::Created | Self::Recency | Self::TrashedOn)
    }

    /// The width a column opens with, px.
    pub const fn default_width(self) -> f32 {
        match self {
            Self::Size => 96.0,
            Self::Type => 140.0,
            Self::Owner | Self::Group => 100.0,
            Self::Permissions => 110.0,
            Self::DetailedType => 180.0,
            Self::Modified | Self::Accessed | Self::Created | Self::Recency | Self::TrashedOn => 150.0,
            Self::OriginalLocation | Self::Location => 200.0,
        }
    }

    /// Offered in the Visible Columns dialog (in the trash, also its two).
    pub const fn configurable(self, place: Place) -> bool {
        match self {
            Self::TrashedOn | Self::OriginalLocation => matches!(place, Place::Trash),
            Self::Location => false,
            _ => true,
        }
    }
}

/// The narrowest a column can be dragged to, px.
pub const MIN_COLUMN_W: f32 = 48.0;
/// The narrowest a search's folders are before another column gives way.
const LOCATION_LEAST_W: f32 = 96.0;

/// The list's columns: their order, which are shown, and their widths.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Columns {
    pub order: [Column; COLUMN_COUNT],
    visible: u32,
    widths: [f32; COLUMN_COUNT],
    /// Columns dragged to a width of their own; the others take their
    /// content's (GtkColumnView's natural width).
    resized: u32,
    /// Those there is no room for now ([`Columns::fitted`]), and while one is
    /// dragged ([`Columns::hold`]); never kept.
    gone: u32,
}

impl Default for Columns {
    fn default() -> Self {
        let s = Settings::default();
        Self::from_names(&s.visible_columns, &s.column_order)
    }
}

impl Columns {
    /// From Nautilus's `default-visible-columns` and `default-column-order`
    /// (columns the order leaves out follow, in their own order).
    pub fn from_names(visible: &[String], order: &[String]) -> Self {
        let mut list: Vec<Column> = order.iter().filter_map(|n| Column::from_key(n)).collect();
        for c in Column::ALL {
            if !list.contains(&c) {
                list.push(c);
            }
        }
        let mut cols = Self {
            order: Column::ALL,
            visible: 0,
            widths: Column::ALL.map(Column::default_width),
            resized: 0,
            gone: 0,
        };
        cols.order.copy_from_slice(&list[..COLUMN_COUNT]);
        for n in visible {
            if let Some(c) = Column::from_key(n) {
                cols.set(c, true);
            }
        }
        cols
    }

    /// Those that have gone from `seen` do not come back until [`Self::let_go`]:
    /// the one that is dragged stays under the pointer.
    pub fn hold(&mut self, seen: &Columns) {
        self.gone = seen.gone;
    }

    pub fn let_go(&mut self) {
        self.gone = 0;
    }

    /// Same visibility and order, keeping this one's widths.
    pub fn with_widths_of(mut self, other: &Columns) -> Self {
        self.widths = other.widths;
        self.resized = other.resized;
        self.gone = other.gone;
        self
    }

    pub const fn get(&self, col: Column) -> bool {
        self.visible & (1 << col.index()) != 0
    }

    pub fn set(&mut self, col: Column, on: bool) {
        if on {
            self.visible |= 1 << col.index();
        } else {
            self.visible &= !(1 << col.index());
        }
    }

    pub fn toggle(&mut self, col: Column) -> bool {
        let next = !self.get(col);
        self.set(col, next);
        next
    }

    pub fn width(&self, col: Column) -> f32 {
        self.widths[col.index()]
    }

    pub fn set_width(&mut self, col: Column, w: f32) {
        self.widths[col.index()] = w.max(MIN_COLUMN_W);
        self.resized |= 1 << col.index();
    }

    /// Whether `col` was dragged to a width of its own.
    pub const fn resized(&self, col: Column) -> bool {
        self.resized & (1 << col.index()) != 0
    }

    /// `col` at `w` without marking it dragged (a natural width).
    pub fn with_natural(mut self, col: Column, w: f32) -> Self {
        self.widths[col.index()] = w;
        self
    }

    /// A key of the shown columns, for caches.
    pub const fn visible_bits(&self) -> u32 {
        self.visible
    }

    /// Moves `col` to `index` among the configurable columns of `place`.
    pub fn move_to(&mut self, col: Column, index: usize, place: Place) {
        let mut list: Vec<Column> = self.order.to_vec();
        let Some(from) = list.iter().position(|c| *c == col) else { return };
        list.remove(from);
        // `index` counts the dialog's rows; map it to the full order.
        let rows: Vec<usize> =
            list.iter().enumerate().filter(|(_, c)| c.configurable(place)).map(|(i, _)| i).collect();
        let at = rows.get(index).copied().unwrap_or(list.len());
        list.insert(at, col);
        self.order.copy_from_slice(&list);
    }

    /// The dialog's rows for `place`, in order.
    pub fn configurable(&self, place: Place) -> impl Iterator<Item = Column> + '_ {
        self.order.iter().copied().filter(move |c| c.configurable(place))
    }

    /// The columns the list shows in `place`, in order; search adds each
    /// result's folder.
    pub fn shown(&self, place: Place) -> Vec<Column> {
        let own = self.configurable(place).filter(|&c| self.get(c));
        let all = (place == Place::Search).then_some(Column::Location).into_iter().chain(own);
        all.filter(|c| self.gone & (1 << c.index()) == 0).collect()
    }

    /// The narrowest `col` is while the others are shown.
    fn least(&self, col: Column) -> f32 {
        let w = self.width(col);
        if col == Column::Location { w.min(LOCATION_LEAST_W) } else { w }
    }

    /// These in `room`, what the names leave of the list. The last one goes
    /// first, the one it is sorted by after the others, and where a search
    /// found each after them all.
    pub fn fitted(mut self, place: Place, room: f32, sorted: SortBy) -> Self {
        let mut shown = self.shown(place);
        while shown.iter().map(|&c| self.least(c)).sum::<f32>() > room {
            let stays = |c: &Column| (*c == Column::Location, c.sort_by() == sorted);
            let Some(at) = (0..shown.len()).rev().min_by_key(|&i| stays(&shown[i])) else { break };
            self.gone |= 1 << shown.remove(at).index();
        }
        if shown.contains(&Column::Location) {
            let w = self.width(Column::Location).min(self.widest(Column::Location, place, room));
            self = self.with_natural(Column::Location, w);
        }
        self
    }

    /// Whether a search has no room for where each was found, the last column
    /// to go ([`Self::fitted`]).
    pub fn folder_goes(&self, room: f32) -> bool {
        self.gone & (1 << Column::Location.index()) != 0 || self.least(Column::Location) > room
    }

    /// The widest `col` can be in `room` with the others that are shown.
    pub fn widest(&self, col: Column, place: Place, room: f32) -> f32 {
        let others: f32 = self.shown(place).into_iter().filter(|&c| c != col).map(|c| self.least(c)).sum();
        (room - others).max(MIN_COLUMN_W)
    }

    /// The names of the columns shown in `place`, Name first, as Nautilus
    /// writes its `default-visible-columns`.
    pub fn visible_names(&self, place: Place) -> Vec<String> {
        let shown = self.configurable(place).filter(|&c| self.get(c));
        std::iter::once("name").chain(shown.map(Column::key)).map(str::to_string).collect()
    }

    /// Their order, as in its `default-column-order`.
    pub fn order_names(&self, place: Place) -> Vec<String> {
        std::iter::once("name").chain(self.configurable(place).map(Column::key)).map(str::to_string).collect()
    }
}

/// The view preferences in force.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ViewPrefs {
    pub sort: SortSpec,
    pub show_hidden: bool,
    /// Zoom steps (`layout::LIST_ICONS`, `layout::GRID_ICONS`).
    pub zoom_list: u8,
    pub zoom_grid: u8,
    pub columns: Columns,
    /// The trash's and Recents' own. The widths are `columns`'.
    pub trash_columns: Columns,
    pub recent_columns: Columns,
    /// The list shows folders as an expandable tree.
    pub tree: bool,
    /// The view new windows and tabs open with.
    pub default_view: View,
    /// The Finder's Group By of new tabs; the last one chosen, for Use
    /// Groups. This session's only, as the sort.
    pub group: crate::groups::GroupBy,
    pub last_group: crate::groups::GroupBy,
}

impl Default for ViewPrefs {
    fn default() -> Self {
        Self::from_settings(&Settings::default())
    }
}

/// The zoom step in force: the one Files kept (`px`), else the `current`
/// one, as long as Nautilus's `level` is the nearest to it; otherwise the
/// zoom was changed in Nautilus, and it is as large as its level.
fn zoom_step(view: View, level: u8, px: Option<u16>, current: Option<u8>) -> u8 {
    let level = level.min(layout::nautilus_level(view, Layout::max_zoom(view)));
    px.map(|px| layout::step_of_px(view, px))
        .into_iter()
        .chain(current)
        .find(|&step| layout::nautilus_level(view, step) == level)
        .unwrap_or_else(|| layout::step_of_level(view, level))
}

/// The columns kept for a place that is not a folder, else Nautilus's there:
/// the size and `date`.
fn place_columns(kept: Option<&(Vec<String>, Vec<String>)>, date: Column) -> Columns {
    match kept {
        Some((shown, order)) => Columns::from_names(shown, order),
        None => Columns::from_names(&[Column::Size, date].map(|c| c.key().to_string()), &[]),
    }
}

impl ViewPrefs {
    pub fn from_settings(s: &Settings) -> Self {
        Self {
            sort: SortSpec {
                by: SortBy::from_nautilus(&s.sort_order),
                ascending: !s.sort_reversed,
                folders_first: s.folders_first,
            },
            show_hidden: s.show_hidden,
            zoom_list: zoom_step(View::List, s.list_zoom, s.list_px, None),
            zoom_grid: zoom_step(View::Grid, s.grid_zoom, s.grid_px, None),
            columns: Columns::from_names(&s.visible_columns, &s.column_order),
            trash_columns: place_columns(s.trash_columns.as_ref(), Column::TrashedOn),
            recent_columns: place_columns(s.recent_columns.as_ref(), Column::Recency),
            tree: s.use_tree_view,
            default_view: if s.grid_view { View::Grid } else { View::List },
            group: crate::groups::GroupBy::None,
            last_group: crate::groups::GroupBy::Kind,
        }
    }

    /// Nautilus's settings changed: take them, keeping this session's sort
    /// and column widths, and the zoom's step if Nautilus's level is still
    /// the nearest to it.
    pub fn update(&mut self, s: &Settings) {
        let next = Self::from_settings(s);
        let mut sort = self.sort;
        sort.folders_first = next.sort.folders_first;
        *self = Self {
            sort,
            zoom_list: zoom_step(View::List, s.list_zoom, s.list_px, Some(self.zoom_list)),
            zoom_grid: zoom_step(View::Grid, s.grid_zoom, s.grid_px, Some(self.zoom_grid)),
            columns: next.columns.with_widths_of(&self.columns),
            group: self.group,
            last_group: self.last_group,
            ..next
        };
    }

    /// The columns `tab` shows: its folder's own, or the place's, else the
    /// defaults.
    pub fn columns_of(&self, tab: &crate::tab::Tab) -> Columns {
        let columns = match crate::view::place_of(tab) {
            Place::Trash => self.trash_columns,
            Place::Recent => self.recent_columns,
            Place::Folder | Place::Search => tab.folder_columns.unwrap_or(self.columns),
        };
        columns.with_widths_of(&self.columns)
    }

    pub fn zoom(&self, view: View) -> u8 {
        match view {
            View::List => self.zoom_list,
            View::Grid => self.zoom_grid,
        }
    }

    pub fn set_zoom(&mut self, view: View, level: u8) {
        let level = level.min(Layout::max_zoom(view));
        match view {
            View::List => self.zoom_list = level,
            View::Grid => self.zoom_grid = level,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn columns_follow_nautilus_settings() {
        let cols = Columns::from_names(
            &names(&["name", "size", "date_modified"]),
            &names(&["name", "size", "type", "owner", "group", "permissions", "date_modified"]),
        );
        assert_eq!(cols.shown(Place::Folder), [Column::Size, Column::Modified]);
        assert_eq!(cols.shown(Place::Search), [Column::Location, Column::Size, Column::Modified]);
        assert_eq!(cols.visible_names(Place::Folder), names(&["name", "size", "date_modified"]));
        assert_eq!(cols.order_names(Place::Folder)[..4], names(&["name", "size", "type", "owner"])[..]);
    }

    /// In less room they go from the last on, the one it is sorted by after the
    /// others and a search's folders after all, and come back as they went.
    #[test]
    fn columns_give_way_in_order() {
        use Column::{Location, Modified, Size};
        let cols = Columns::default();
        // As it is made narrower, each set of them there is.
        let sets = |place: Place, by: SortBy| {
            let mut sets: Vec<Vec<Column>> = Vec::new();
            for room in (-50..=700).rev().map(|r| r as f32) {
                let fitted = cols.fitted(place, room, by);
                let shown = fitted.shown(place);
                let wide: f32 = shown.iter().map(|&c| fitted.width(c)).sum();
                assert!(shown.is_empty() || wide <= room, "{place:?}, {room}: {shown:?} are {wide} wide");
                assert_eq!(fitted.visible_names(place), cols.visible_names(place));
                if sets.last() != Some(&shown) {
                    sets.push(shown);
                }
            }
            sets
        };
        let folder = |by| sets(Place::Folder, by);
        assert_eq!(folder(SortBy::Name), [vec![Size, Modified], vec![Size], vec![]]);
        assert_eq!(folder(SortBy::Size), [vec![Size, Modified], vec![Size], vec![]]);
        assert_eq!(folder(SortBy::Modified), [vec![Size, Modified], vec![Modified], vec![]]);
        let search = |by| sets(Place::Search, by);
        assert_eq!(search(SortBy::Name), [vec![Location, Size, Modified], vec![Location, Size], vec![Location], vec![]]);
        assert_eq!(search(SortBy::Modified), [vec![Location, Size, Modified], vec![Location, Modified], vec![Location], vec![]]);
        // The folders are narrower before another goes, and no less than that.
        let least = LOCATION_LEAST_W + cols.width(Size) + cols.width(Modified);
        let of = |room: f32| cols.fitted(Place::Search, room, SortBy::Name);
        assert_eq!((of(least).shown(Place::Search).len(), of(least).width(Location)), (3, LOCATION_LEAST_W));
        assert_eq!(of(least + 40.0).width(Location), LOCATION_LEAST_W + 40.0);
        assert_eq!(of(2000.0), cols);
        // One is dragged as wide as leaves the names theirs.
        assert_eq!(cols.widest(Size, Place::Folder, 400.0), 400.0 - cols.width(Modified));
    }

    #[test]
    fn the_trash_and_recents_have_columns_of_their_own() {
        let prefs = ViewPrefs::default();
        assert_eq!(prefs.trash_columns.shown(Place::Trash), [Column::Size, Column::TrashedOn]);
        assert_eq!(prefs.recent_columns.shown(Place::Recent), [Column::Size, Column::Recency]);
        // What is chosen there is there when the app opens again, in its order.
        let mut trash = prefs.trash_columns;
        trash.set(Column::OriginalLocation, true);
        trash.set(Column::Size, false);
        trash.move_to(Column::OriginalLocation, 0, Place::Trash);
        let kept = (trash.visible_names(Place::Trash), trash.order_names(Place::Trash));
        let again = ViewPrefs::from_settings(&Settings { trash_columns: Some(kept), ..Settings::default() });
        assert_eq!(again.trash_columns.shown(Place::Trash), [Column::OriginalLocation, Column::TrashedOn]);
        assert_eq!(again.columns, prefs.columns);
    }

    #[test]
    fn columns_reorder_within_the_dialog() {
        let mut cols = Columns::default();
        cols.move_to(Column::Modified, 0, Place::Folder);
        assert_eq!(cols.configurable(Place::Folder).next(), Some(Column::Modified));
        cols.set(Column::Type, true);
        assert_eq!(cols.shown(Place::Folder)[..2], [Column::Modified, Column::Size]);
    }

    #[test]
    fn a_folder_with_columns_of_its_own_shows_them() {
        let mut prefs = ViewPrefs::default();
        let mut tab = crate::tab::Tab::new(1, cosmic_files::location::Location::Path("/d".into()), View::List);
        assert_eq!(prefs.columns_of(&tab), prefs.columns);
        let mut own = prefs.columns;
        own.set(Column::Type, true);
        tab.folder_columns = Some(own);
        prefs.columns.set_width(Column::Size, 200.0);
        let shown = prefs.columns_of(&tab);
        assert!(shown.get(Column::Type) && !prefs.columns.get(Column::Type));
        assert_eq!(shown.width(Column::Size), 200.0);
    }

    #[test]
    fn sort_and_zoom_from_settings() {
        let mut s = Settings::default();
        s.sort_order = "mtime".into();
        s.sort_reversed = true;
        s.list_zoom = 2;
        let p = ViewPrefs::from_settings(&s);
        assert_eq!((p.sort.by, p.sort.ascending, p.zoom_list), (SortBy::Modified, false, 8));
        assert_eq!(ViewPrefs::default().zoom(View::List), Layout::standard_zoom(View::List));
        assert_eq!(ViewPrefs::default().zoom(View::Grid), Layout::standard_zoom(View::Grid));
    }

    #[test]
    fn the_fine_zoom_outlives_a_read_of_nautilus_settings() {
        // 40 px is kept; Nautilus's nearest is medium (32 px).
        let mut s = Settings { list_px: Some(40), ..Settings::default() };
        let mut p = ViewPrefs::from_settings(&s);
        assert_eq!(p.zoom_list, 5);
        p.update(&s);
        assert_eq!(p.zoom_list, 5);
        // Not kept on disk (it could not be written): this window's stays.
        s.list_px = None;
        p.update(&s);
        assert_eq!(p.zoom_list, 5);
        // Changed in Nautilus: its size, whatever was kept.
        s.list_px = Some(40);
        s.list_zoom = 2;
        p.update(&s);
        assert_eq!(p.zoom_list, 8);
        s.list_zoom = 0;
        p.update(&s);
        assert_eq!(p.zoom_list, 0);
        assert_eq!(p.zoom_grid, 4);
        // Another window's step at the same level.
        s.grid_px = Some(112);
        p.update(&s);
        assert_eq!(p.zoom_grid, 5);
    }
}
