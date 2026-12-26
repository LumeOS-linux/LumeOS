// SPDX-License-Identifier: GPL-3.0-only
//! The folder on screen: list and grid, the breadcrumb, the status bar.
//! Plain and opaque, lume-ui tokens; selection on the accent color, rows and
//! cells on the selection radius.

use std::collections::HashMap;
use std::time::Duration;

use cosmic::iced::advanced::text;
use cosmic::iced::widget::scrollable::{AbsoluteOffset, Viewport};
use cosmic::iced::{Alignment, Background, Color, Length};
use cosmic::widget;
use cosmic::{Element, theme};
use cosmic_files::item::Item;
use cosmic_files::location::Location;

use crate::Message;
use crate::layout::{Layout, View};
use crate::look;
use crate::starred::Starred;
use crate::tab::{self, Rename, Tab};
use crate::viewprefs::{Column, Columns, Place, SortBy, SortSpec, ViewPrefs};

/// Around the grid (Nautilus's `gridview` padding).
const GRID_PAD: f32 = 18.0;
/// Between the grid's cells.
const GRID_GAP: f32 = 6.0;
/// Inside a cell, and between its icon and its name.
const GRID_CELL_PAD: f32 = 6.0;
/// A line of a grid name.
const GRID_LINE: f32 = 16.0;
/// The distance between its baselines (whole pixels only at scale 1).
const GRID_TEXT_LINE: f32 = 15.6;
/// The margin at each side of a grid icon, for its emblems.
const GRID_EMBLEMS_W: f32 = 18.0;
/// GtkGridView's `max-columns` as Nautilus sets it.
const GRID_MAX_COLUMNS: f32 = 20.0;

/// PROVISIONAL (the look is the Gemini session's to give): a group's
/// header in the list and the grid, as plain as it can be. Its height
/// is what the rows' layout counts.
pub const GROUP_HEADER_H: f32 = 30.0;

/// A group's header (PROVISIONAL, see `GROUP_HEADER_H`).
fn group_header<'a>(label: &str) -> Element<'a, Message> {
    widget::container(
        lume_ui::text::headline(label.to_string())
            .wrapping(text::Wrapping::None)
            .class(cosmic::style::Text::Custom(crate::look::dim)),
    )
    .height(GROUP_HEADER_H)
    .width(Length::Fill)
    .padding([0.0, ROW_PAD_X + CELL_PAD])
    .align_y(Alignment::Center)
    .into()
}

/// The grid's columns for the width the items get, and each one's width: as
/// many as fit, sharing the width in whole pixels (GtkGridView).
fn grid_metrics(layout: &Layout, content_w: f32) -> (usize, f32) {
    let room = (content_w - 2.0 * GRID_PAD + GRID_GAP).max(1.0);
    let n = (room / (layout.grid_cell_w() + GRID_GAP)).floor().clamp(1.0, GRID_MAX_COLUMNS);
    (n as usize, (room / n).floor() - GRID_GAP)
}

/// Grid columns for the width the items get.
pub fn grid_columns(layout: &Layout, content_w: f32) -> usize {
    grid_metrics(layout, content_w).0
}

/// Where the rows of `tab` are: the list's even, the grid's as tall as their
/// longest name (one to three lines), measured once per listing and width.
pub fn rows(tab: &Tab, layout: &Layout, content_w: f32) -> crate::rows::Rows {
    use crate::rows::Rows;
    use std::hash::{Hash, Hasher};
    if tab.view == View::List {
        let pitch = list_row_h(tab, layout);
        let tree = tab.use_tree();
        if tab.groups.is_empty() && !tree {
            return Rows::even(tab.visible.len(), pitch, (list_pad_top(), list_pad_bottom()));
        }
        // Each row (a position in `visible`) at its place: a header before
        // each group's first one, the tree's "Loading…" or "Empty" row
        // after its folder.
        let mut heads = tab.groups.iter().map(|h| h.at).peekable();
        let mut tops = Vec::with_capacity(tab.visible.len() + 1);
        let mut y = 0.0;
        for (pos, &i) in tab.visible.iter().enumerate() {
            while heads.next_if(|&at| at <= pos).is_some() {
                y += GROUP_HEADER_H;
            }
            tops.push(y);
            y += pitch;
            if tree
                && let Some(item) = tab.items.get(i)
                && item.metadata.is_dir()
                && item.path_opt().is_some_and(|p| tab.folder_placeholder(p).is_some())
            {
                y += pitch;
            }
        }
        tops.push(y);
        return Rows::tops(tops.into(), (list_pad_top(), list_pad_bottom()));
    }
    let pads = (GRID_PAD, grid_pad_bottom());
    let columns = grid_columns(layout, content_w);
    let names = || tab.visible.iter().filter_map(|&i| tab.items.get(i)).map(|item| item.display_name.as_str());
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (columns, layout.grid_icon_draw.to_bits(), tab.visible.len()).hash(&mut h);
    // The row of the name being written is as tall as its field asks.
    let written = tab.rename.as_ref().and_then(|r| {
        let field = (rename_h() - FIELD_SPARE).max(0.0);
        tab.visible.iter().position(|&i| tab.items.get(i).is_some_and(|item| item.path_opt() == Some(&r.from))).map(|pos| (pos, field))
    });
    written.map(|(pos, field)| (pos, field.to_bits())).hash(&mut h);
    names().for_each(|n| n.hash(&mut h));
    tab.groups.iter().for_each(|g| g.at.hash(&mut h));
    let key = h.finish();
    if let Some((k, tops)) = &*tab.grid_tops.borrow()
        && *k == key
    {
        return Rows::tops(tops.clone(), pads);
    }
    let label_w = layout.grid_cell_w() - 2.0 * GRID_CELL_PAD;
    let lines: Vec<u8> = names().map(|n| name_lines(n, label_w)).collect();
    // A header before each group's first row.
    let mut heads = tab.groups.iter().map(|h| h.at).peekable();
    let starts = tab.grid_row_starts(columns);
    let mut y = 0.0;
    let mut tops = Vec::with_capacity(starts.len());
    for pair in starts.windows(2) {
        while heads.next_if(|&at| at <= pair[0]).is_some() {
            y += GROUP_HEADER_H;
        }
        tops.push(y);
        let lines = lines[pair[0]..pair[1]].iter().copied().max().unwrap_or(1);
        let name = f32::from(lines) * GRID_LINE;
        let name = written.filter(|(pos, _)| (pair[0]..pair[1]).contains(pos)).map_or(name, |(_, field)| name.max(field));
        y += layout.grid_icon_draw + 3.0 * GRID_CELL_PAD + name + GRID_GAP;
    }
    tops.push(y);
    // No gap after the last row.
    if lines.is_empty() {
        tops.clear();
    } else if let Some(end) = tops.last_mut() {
        *end -= GRID_GAP;
    }
    let tops: std::rc::Rc<[f32]> = tops.into();
    *tab.grid_tops.borrow_mut() = Some((key, tops.clone()));
    Rows::tops(tops, pads)
}

/// How many lines (1 to 3) a grid name takes in `w`.
fn name_lines(name: &str, w: f32) -> u8 {
    if advance_w(name) <= w - 1.0 {
        return 1;
    }
    let h = paragraph(name, 14.0, GRID_LINE / cosmic::font::text_scale(), cosmic::font::default(), w).height;
    (h / GRID_LINE).round().clamp(1.0, 3.0) as u8
}

/// The folder pane's fill: LumeOS window body (`#17191F` dark / `#F5F7FB` light,
/// matching `docs/settings-lume.html` and `docs/topbar-tahoe.html`).
pub fn content_bg(theme: &cosmic::Theme) -> Color {
    if look::nevoa() {
        return look::palette().window.page;
    }
    if theme.cosmic().is_dark { Color::from_rgb8(0x17, 0x19, 0x1F) } else { Color::from_rgb8(0xF5, 0xF7, 0xFB) }
}

/// An opaque container class.
pub fn fill(color: fn(&cosmic::Theme) -> Color) -> cosmic::style::Container<'static> {
    fill_rounded(color, 0.0)
}

/// The same under what has rounded corners.
pub fn fill_rounded(color: fn(&cosmic::Theme) -> Color, radius: f32) -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(move |theme: &cosmic::Theme| {
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(color(theme))),
            text_color: Some(on_bg(theme)),
            icon_color: Some(on_bg(theme)),
            border: cosmic::iced::Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        }
    }))
}

fn on_bg(theme: &cosmic::Theme) -> Color {
    if look::nevoa() {
        return look::palette().fg;
    }
    theme.cosmic().on_bg_color().into()
}

/// A row's or cell's button style: selection and hover fills are painted by
/// `motion::ItemHighlight` so the button stays background-free at rest/hover
/// (avoiding libcosmic's extra `with_layer` per item) and only adds the extra
/// pressed tint when pressing an unselected item.
fn item_class(selected: bool, radius: f32) -> cosmic::style::Button {
    // Porter-Duff overlay alpha that combines with `HOVER_ALPHA` (0.05) to reach 0.09.
    const PRESSED_OVERLAY_ALPHA: f32 = (0.09 - crate::motion::HOVER_ALPHA) / (1.0 - crate::motion::HOVER_ALPHA);
    let style = move |theme: &cosmic::Theme, pressed: bool| {
        let mut s = widget::button::Style::new();
        if pressed && !selected && look::nevoa() {
            // Over the pointer's.
            let p = look::palette();
            s.background = Some(Background::Color(look::veil_to(p.control.fill, p.row_pressed())));
        } else if pressed && !selected {
            let mut c = on_bg(theme);
            c.a = PRESSED_OVERLAY_ALPHA;
            s.background = Some(Background::Color(c));
        }
        s.border_radius = look::object_radius(radius).into();
        s.text_color = Some(on_bg(theme));
        s.icon_color = Some(on_bg(theme));
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, t| style(t, false)),
        disabled: Box::new(move |t| style(t, false)),
        hovered: Box::new(move |_, t| style(t, false)),
        pressed: Box::new(move |_, t| style(t, true)),
    }
}

fn size_text(item: &Item) -> String {
    if item.metadata.is_dir() {
        match item.metadata.children_count() {
            Some(1) => "1 item".into(),
            Some(n) => format!("{n} items"),
            None => String::new(),
        }
    } else {
        item.metadata.file_size().map(crate::units::size).unwrap_or_default()
    }
}

fn dim_text<'a>(s: impl Into<std::borrow::Cow<'a, str>> + 'a) -> widget::Text<'a, cosmic::Theme, cosmic::Renderer> {
    lume_ui::text::body(s).class(cosmic::style::Text::Custom(crate::look::dim))
}

fn dim_cell<'a>(
    s: impl Into<std::borrow::Cow<'a, str>> + 'a,
    width: f32,
) -> widget::Text<'a, cosmic::Theme, cosmic::Renderer> {
    dim_text(s)
        .wrapping(text::Wrapping::None)
        .ellipsize(text::Ellipsize::End(text::EllipsizeHeightLimit::Lines(1)))
        .width(width)
}

/// A column's cell (Nautilus's `.nautilus-view-cell`: 6 px at the sides),
/// its text at the end for dates. Every caller (`column_cell`) already
/// ellipsizes its single-line text to `w - 2 * CELL_PAD`, so a per-cell
/// `.clip(true)` layer would only duplicate that truncation at GPU-layer cost.
fn padded_cell<'a>(cell: impl Into<Element<'a, Message>>, w: f32, right: bool) -> Element<'a, Message> {
    widget::container(cell)
        .width(w)
        .padding([0.0, CELL_PAD, TEXT_LIFT, CELL_PAD])
        .align_x(if right { Alignment::End } else { Alignment::Start })
        .into()
}

/// Under a row's text: centered, GTK sets it 1 px higher than iced.
const TEXT_LIFT: f32 = 2.0;
/// A cell's padding at each side.
const CELL_PAD: f32 = 6.0;

/// Date cell: relative date in the row, full date in a hover tooltip.
fn date_cell<'a>(rel: &'a str, full: &'a str, width: f32, interactive: bool, right: bool) -> Element<'a, Message> {
    let mut label = dim_cell(rel, width);
    if right {
        label = label.align_x(Alignment::End);
    }
    if !interactive || full.is_empty() {
        label.into()
    } else {
        widget::tooltip(label, lume_ui::text::subheadline(full), widget::tooltip::Position::Top)
            .delay(Duration::from_millis(350))
            .into()
    }
}

fn location_cell<'a>(item: &Item, base: &Location, w: f32) -> Element<'a, Message> {
    let folder = tab::result_folder(item, base).unwrap_or_default();
    dim_text(folder)
        .wrapping(text::Wrapping::None)
        .ellipsize(text::Ellipsize::Middle(text::EllipsizeHeightLimit::Lines(1)))
        .width(w)
        .into()
}

/// Starred has each item's folder under its name; a search has the Location
/// column for it, and the same where there is no room for that.
fn folder_under_name(tab: &Tab, layout: &Layout) -> bool {
    if tab.showing_search() { layout.folder_under } else { tab.is_starred() }
}

/// Over and under the two lines of a search's row.
const TWO_LINES_PAD: f32 = 6.0;
/// The line of a name in a list (libcosmic's body, `Item::list_display_name`).
fn name_line() -> f32 {
    cosmic::font::line_px(21.0)
}

fn list_row_h(tab: &Tab, layout: &Layout) -> f32 {
    if !folder_under_name(tab, layout) {
        layout.row_h
    } else if tab.showing_search() {
        let lines = name_line() + lume_ui::text::Style::Subheadline.line_height();
        layout.row_h.max(lines + 2.0 * TWO_LINES_PAD + layout.row_gap)
    } else {
        layout.row_h.max(46.0)
    }
}

/// The star column (its star 20 px before the row's end).
const STAR_W: f32 = 31.0;
/// The sort arrow beside its column's title, of the text color.
const SORT_ARROW: f32 = 0.16;
/// The column titles' row.
const HEADER_ROW_H: f32 = 24.0;
/// The list's margin at each side (rows start 8 px into the content).
const LIST_PAD_X: f32 = 8.0;
/// From the list's header to the first row at the top.
const LIST_PAD_TOP: f32 = 16.0;
/// In the new look, how much of that stays with the header as the rows scroll:
/// they end there, clear of the titles.
const HEADER_CLEAR: f32 = 6.0;
/// How tall the list's header is, down to where the rows are seen.
fn list_header_h() -> f32 {
    HEADER_ROW_H + if look::nevoa() { HEADER_CLEAR } else { 0.0 }
}
/// From there to the first row at the top: it is where it was.
fn list_pad_top() -> f32 {
    HEADER_ROW_H + LIST_PAD_TOP - list_header_h()
}
/// In the new look what is selected is said over it, and the last row scrolls
/// clear of that.
fn list_pad_bottom() -> f32 {
    if look::nevoa() { SELECTION_H + SELECTION_BELOW + 6.0 } else { 24.0 }
}
/// The same under the grid.
fn grid_pad_bottom() -> f32 {
    if look::nevoa() { list_pad_bottom() } else { GRID_PAD }
}
/// How far over the pane's end the row the keys go to stays (new look).
pub fn selection_clear() -> f32 {
    if look::nevoa() { list_pad_bottom() } else { 0.0 }
}
/// What says what is selected, and what is under it.
const SELECTION_H: f32 = 26.0;
const SELECTION_BELOW: f32 = 4.0;
/// The corners of a selected row, and of a selected grid cell.
const ROW_RADIUS: f32 = 9.0;
const GRID_RADIUS: f32 = 12.0;
/// A row's padding at each side.
const ROW_PAD_X: f32 = 6.0;
/// The strip at a column header's left edge that resizes the column, px.
const RESIZE_GRIP_W: f32 = 6.0;

/// Which columns exist where the tab is.
pub fn place_of(tab: &Tab) -> Place {
    if tab.showing_search() {
        Place::Search
    } else if !tab.is_starred() && tab.location.is_trash() {
        Place::Trash
    } else if matches!(tab.location, Location::Recents) {
        Place::Recent
    } else {
        Place::Folder
    }
}

/// One column's cell: its text at the column's width, under the column's title
/// in the new look; dates at the right in today's.
fn column_cell<'a>(tab: &'a Tab, item: &'a Item, i: usize, col: Column, w: f32, interactive: bool) -> Element<'a, Message> {
    let extra = || item.path_opt().and_then(|p| tab.extra_dates(p.as_path()));
    let right = col.right_aligned() && !look::nevoa();
    let w_text = (w - 2.0 * CELL_PAD).max(0.0);
    let text_cell = |s: String| -> Element<'a, Message> {
        let t = dim_cell(s, w_text);
        if right { t.align_x(Alignment::End).into() } else { t.into() }
    };
    let cell: Element<'a, Message> = match col {
        Column::Size => text_cell(size_text(item)),
        Column::Type => text_cell(tab::item_type_label(item).into_owned()),
        Column::Owner => text_cell(tab::item_owner(item).into_owned()),
        Column::Group => text_cell(tab::item_group(item).into_owned()),
        Column::Permissions => text_cell(tab::item_permissions(item)),
        Column::DetailedType => text_cell(item.mime.essence_str().to_string()),
        Column::OriginalLocation => text_cell(tab::item_original_location(item)),
        Column::Location => location_cell(item, &tab.location, w_text),
        // Not known of what is in the trash: its date is of its deletion.
        Column::Modified if item.metadata.modified().is_none() => text_cell(String::new()),
        Column::Modified | Column::TrashedOn => {
            let rel = tab.modified.get(i).map(String::as_str).unwrap_or("");
            let full = tab.modified_full.get(i).map(String::as_str).unwrap_or("");
            date_cell(rel, full, w_text, interactive, right)
        }
        Column::Created => {
            let d = extra();
            date_cell(
                d.map_or("", |d| d.created.as_str()),
                d.map_or("", |d| d.created_full.as_str()),
                w_text,
                interactive,
                right,
            )
        }
        Column::Accessed | Column::Recency => {
            let d = extra();
            date_cell(
                d.map_or("", |d| d.accessed.as_str()),
                d.map_or("", |d| d.accessed_full.as_str()),
                w_text,
                interactive,
                right,
            )
        }
    };
    padded_cell(cell, w, right)
}

/// The bounds of `s` set at `size` (before the text scale) in `w`.
fn paragraph(s: &str, size: f32, line: f32, font: cosmic::iced::Font, w: f32) -> cosmic::iced::Size {
    use text::Paragraph as _;
    <cosmic::Renderer as text::Renderer>::Paragraph::with_text(text::Text {
        content: s,
        bounds: cosmic::iced::Size::new(w, f32::INFINITY),
        size: cosmic::font::text_px(size).into(),
        line_height: text::LineHeight::Absolute(cosmic::font::text_px(line).into()),
        font,
        align_x: text::Alignment::Default,
        align_y: cosmic::iced::alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: if w.is_finite() { text::Wrapping::WordOrGlyph } else { text::Wrapping::None },
        ellipsize: text::Ellipsize::None,
    })
    .min_bounds()
}

/// The bounds of `s` set at `size` px (no text scale) in `w`.
fn paragraph_px(s: &str, size: f32, line: f32, font: cosmic::iced::Font, w: f32) -> cosmic::iced::Size {
    use text::Paragraph as _;
    <cosmic::Renderer as text::Renderer>::Paragraph::with_text(text::Text {
        content: s,
        bounds: cosmic::iced::Size::new(w, f32::INFINITY),
        size: size.into(),
        line_height: text::LineHeight::Absolute(line.into()),
        font,
        align_x: text::Alignment::Default,
        align_y: cosmic::iced::alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: if w.is_finite() { text::Wrapping::WordOrGlyph } else { text::Wrapping::None },
        ellipsize: text::Ellipsize::None,
    })
    .min_bounds()
}

/// The width of `s` set at `size` px in the body font (a menu's label).
pub(crate) fn label_w(s: &str, style: lume_ui::text::Style, emphasized: bool) -> f32 {
    let font = if emphasized { style.font_emphasized() } else { style.font() };
    styled_w(s, style, font)
}

/// [`label_w`] for Body's size in `font` (a menu's shortcut).
pub(crate) fn label_w_in(s: &str, font: cosmic::iced::Font) -> f32 {
    styled_w(s, lume_ui::text::Style::Body, font)
}

/// `s` on one line at `style`'s size (real px, as lume_ui::text sets it).
fn styled_w(s: &str, style: lume_ui::text::Style, font: cosmic::iced::Font) -> f32 {
    paragraph_px(s, style.size(), style.line_height(), font, f32::INFINITY).width.ceil()
}

/// Text measured as a cell (Body) or a column title (Subheadline,
/// emphasized) sets it.
fn text_w(s: &str, heading: bool) -> f32 {
    use lume_ui::text::Style;
    if heading { label_w(s, Style::Subheadline, true) } else { label_w(s, Style::Body, false) }
}

/// About the width of `s` as body text: its characters' widths added up
/// (each shaped once), so a long listing finds its widest cell, and the
/// names that fit in one line, without shaping every text.
fn advance_w(s: &str) -> f32 {
    thread_local! {
        static ADVANCES: std::cell::RefCell<HashMap<char, f32>> = std::cell::RefCell::new(HashMap::new());
    }
    ADVANCES.with_borrow_mut(|known| {
        s.chars()
            .map(|c| {
                *known.entry(c).or_insert_with(|| {
                    // Ten in a row: a space alone measures nothing.
                    let many: String = std::iter::once('|').chain(std::iter::repeat_n(c, 10)).chain(['|']).collect();
                    let body = |s: &str| paragraph(s, 14.0, 21.0, cosmic::font::default(), f32::INFINITY).width;
                    ((body(&many) - body("||")) / 10.0).max(0.0)
                })
            })
            .sum()
    })
}

/// A column's text in a row, for measuring (the cells show the same).
fn cell_text<'a>(tab: &'a Tab, item: &'a Item, i: usize, col: Column) -> Option<std::borrow::Cow<'a, str>> {
    use std::borrow::Cow;
    let extra = || item.path_opt().and_then(|p| tab.extra_dates(p));
    Some(match col {
        Column::Size => Cow::Owned(size_text(item)),
        Column::Type => tab::item_type_label(item),
        Column::Owner => Cow::Owned(tab::item_owner(item).into_owned()),
        Column::Group => Cow::Owned(tab::item_group(item).into_owned()),
        Column::Permissions => Cow::Owned(tab::item_permissions(item)),
        Column::DetailedType => Cow::Borrowed(item.mime.essence_str()),
        Column::OriginalLocation => Cow::Owned(tab::item_original_location(item)),
        Column::Modified if item.metadata.modified().is_none() => Cow::Borrowed(""),
        Column::Modified | Column::TrashedOn => Cow::Borrowed(tab.modified.get(i).map_or("", String::as_str)),
        Column::Created => Cow::Owned(extra().map(|d| d.created.clone()).unwrap_or_default()),
        Column::Accessed | Column::Recency => Cow::Owned(extra().map(|d| d.accessed.clone()).unwrap_or_default()),
        Column::Location => return None,
    })
}

/// The columns with their widths as GtkColumnView gives them until one is
/// dragged: each as wide as its widest cell or its title (with the sort
/// arrow), plus the cell's padding, over the rows shown. Measured once per
/// listing.
pub fn sized_columns(tab: &Tab, cols: Columns, sort: SortSpec) -> Columns {
    use std::hash::{Hash, Hasher};
    let place = place_of(tab);
    let shown = cols.shown(place);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (tab.visible.len(), place as u8, cols.visible_bits(), sort.by as u8, lume_ui::text::scale().to_bits()).hash(&mut h);
    shown.iter().for_each(|c| c.index().hash(&mut h));
    for &i in &tab.visible {
        let Some(item) = tab.items.get(i) else { continue };
        item.metadata.file_size().hash(&mut h);
        item.metadata.children_count().hash(&mut h);
        tab.modified.get(i).map(String::len).hash(&mut h);
    }
    let key = h.finish();
    let cached = tab.natural_widths.borrow().filter(|(k, _)| *k == key).map(|(_, w)| w);
    let widths = cached.unwrap_or_else(|| {
        let mut w = [0.0f32; crate::viewprefs::COLUMN_COUNT];
        for &col in &shown {
            let title = text_w(col.label(), true) + if sort.by == col.sort_by() { 7.0 + 14.0 } else { 0.0 };
            let mut longest = (0.0, std::borrow::Cow::Borrowed(""));
            for &i in &tab.visible {
                let Some(text) = tab.items.get(i).and_then(|item| cell_text(tab, item, i, col)) else { continue };
                let w = advance_w(&text);
                if w > longest.0 {
                    longest = (w, text);
                }
            }
            let widest = if col == Column::Location {
                col.default_width() - 2.0 * CELL_PAD
            } else {
                title.max(text_w(&longest.1, false))
            };
            w[col.index()] = widest + 2.0 * CELL_PAD;
        }
        *tab.natural_widths.borrow_mut() = Some((key, w));
        w
    });
    shown
        .into_iter()
        .filter(|c| !cols.resized(*c))
        .fold(cols, |cols, c| cols.with_natural(c, widths[c.index()].max(crate::viewprefs::MIN_COLUMN_W)))
}

/// What a name has of its row at least, in letters of 12.5: 120 px and the one
/// of the line by the sidebar, and more with larger ones.
const NAME_LEAST_W: f32 = 126.0;
/// The same inside the folders that are open: 80 px.
const NAME_INSIDE_W: f32 = 84.0;
/// What the open folder's name has under the list, in letters as those: 60 px.
const FOLDER_LEAST_W: f32 = 62.4;

/// What the names leave to the columns of a list `content_w` wide. It is of
/// the rows of the folder shown, so none comes or goes as one in it opens.
pub fn columns_room(tab: &Tab, layout: &Layout, content_w: f32) -> f32 {
    let prefix = if tab.use_tree() { DISCLOSURE_W - crate::icons::MARGIN } else { 0.0 };
    let icon = layout.list_icon_draw + 2.0 * crate::icons::MARGIN;
    let name = CELL_PAD - crate::icons::MARGIN + lume_ui::text::px(NAME_LEAST_W) + CELL_PAD;
    content_w - 2.0 * (LIST_PAD_X + ROW_PAD_X) - STAR_W - prefix - icon - name
}

/// [`sized_columns`] of the tab's own, those there is room for.
pub fn fitted_columns(tab: &Tab, cols: Columns, layout: &Layout, content_w: f32) -> Columns {
    sized_columns(tab, cols, tab.sort).fitted(place_of(tab), columns_room(tab, layout, content_w), tab.sort.by)
}

/// How far in the rows of the open folders go at most, for their names to be
/// read: the deeper ones are one under the other.
fn indent_most(tab: &Tab, cols: Columns, layout: &Layout, content_w: f32) -> f32 {
    let shown: f32 = cols.shown(place_of(tab)).into_iter().map(|c| cols.width(c)).sum();
    let spare = columns_room(tab, layout, content_w) - shown + lume_ui::text::px(NAME_LEAST_W - NAME_INSIDE_W);
    spare.max(0.0)
}

fn tree_indent(depth: u16, most: f32) -> f32 {
    (f32::from(depth) * TREE_INDENT_W).min(most)
}

fn push_column_cells<'a>(
    mut row: widget::Row<'a, Message, cosmic::Theme, cosmic::Renderer>,
    tab: &'a Tab,
    item: &'a Item,
    i: usize,
    cols: Columns,
    place: Place,
    interactive: bool,
) -> widget::Row<'a, Message, cosmic::Theme, cosmic::Renderer> {
    for col in cols.shown(place) {
        row = row.push(column_cell(tab, item, i, col, cols.width(col), interactive));
    }
    row
}

/// The column titles' row: GtkColumnView's header as Nautilus shows it,
/// titles at 40 % of the text color, the sort arrow after the sorted one
/// (up ascending), every title at the start of its column with a tight,
/// vertically centered hover pill.
fn list_header<'a>(sort: SortSpec, cols: Columns, place: Place) -> Element<'a, Message> {
    let col_btn = |label: &'static str, key: SortBy, pad: f32| -> Element<'a, Message> {
        let caption = lume_ui::text::emphasized(label, lume_ui::text::Style::Subheadline)
            .wrapping(text::Wrapping::None)
            .ellipsize(text::Ellipsize::End(text::EllipsizeHeightLimit::Lines(1)));
        let mut inner = widget::row::with_capacity(2).spacing(5).align_y(Alignment::Center).push(caption);
        if sort.by == key {
            let name = if sort.ascending { "pan-up-symbolic" } else { "pan-down-symbolic" };
            inner = inner.push(crate::chrome::tinted(widget::icon::from_name(name).size(14), SORT_ARROW));
        }
        widget::button::custom(
            widget::container(inner).height(Length::Fill).align_y(Alignment::Center),
        )
        .width(Length::Shrink)
        .height(22.0)
        .padding([0.0, pad])
        .class(cosmic::style::Button::Custom {
            active: Box::new(|_, t| column_title_style(t, 0.0)),
            disabled: Box::new(|t| column_title_style(t, 0.0)),
            hovered: Box::new(|_, t| column_title_style(t, 0.07)),
            pressed: Box::new(|_, t| column_title_style(t, 0.16)),
        })
        .on_press(Message::SortColumn(key))
        .into()
    };

    let mut row = widget::row::with_capacity(16)
        .push(
            widget::container(col_btn("Name", SortBy::Name, 7.0))
                .width(Length::Fill)
                .height(HEADER_ROW_H)
                .align_y(Alignment::Center),
        )
        .align_y(Alignment::Center);
    for col in cols.shown(place) {
        let w = cols.width(col);
        // The grip sits on the column's left edge, in the gap before it:
        // dragging it left widens the column (the Name column gives way).
        let grip = cosmic::iced::widget::mouse_area(widget::Space::new().width(RESIZE_GRIP_W).height(20.0))
            .interaction(cosmic::iced::mouse::Interaction::ResizingHorizontally)
            .begins_a_drag()
            .on_press(Message::ColumnResizeStart(col));
        if look::nevoa() {
            // The title starts where the column's values do, and the grip is
            // over the title's own margin.
            let slot = widget::container(col_btn(col.label(), col.sort_by(), CELL_PAD))
                .width(w)
                .height(HEADER_ROW_H)
                .align_y(Alignment::Center);
            row = row.push(cosmic::iced::widget::Stack::with_children(vec![slot.into(), grip.into()]).width(w));
            continue;
        }
        let slot = widget::container(col_btn(col.label(), col.sort_by(), 7.0))
            .width(Length::Fixed((w - RESIZE_GRIP_W).max(0.0)))
            .height(HEADER_ROW_H)
            .align_y(Alignment::Center);
        row = row.push(
            widget::row::with_capacity(2)
                .push(grip)
                .push(slot)
                .width(w)
                .align_y(Alignment::Center),
        );
    }
    row = row.push(widget::Space::new().width(STAR_W));

    let bar = widget::container(row).padding([0.0, LIST_PAD_X + ROW_PAD_X, 0.0, LIST_PAD_X]);
    cosmic_files::mouse_area::MouseArea::new(bar)
        .on_right_press(|_| Message::ColumnsDialog(true))
        .into()
}

/// `button`, the whole of a file in the listing: called as the file is, also
/// where its name is cut by the window's edge, and the same one wherever the
/// file goes.
fn told_file<'a>(item: &Item, button: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let key = || crate::tab::key(item).to_string_lossy().into_owned();
    lume_ui::told::one_of(key, || item.display_name.clone(), button)
}

/// The star column: an outline star on every row (Nautilus shows them all,
/// dimmed), filled where starred.
fn star_cell<'a>(item: &'a Item, starred: &Starred, is_trash: bool) -> Element<'a, Message> {
    let Some(path) = (!is_trash).then(|| item.path_opt()).flatten() else {
        return widget::Space::new().width(STAR_W).into();
    };
    let is_starred = starred.contains(path);
    let icon = if is_starred { "starred-symbolic" } else { "non-starred-symbolic" };
    let alpha = if is_starred { 1.0 } else { crate::chrome::DIM };
    let button = widget::button::custom(widget::icon::from_name(icon).size(16))
        .width(24)
        .height(24)
        .padding(4)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, t| column_title_style_a(t, 0.0, alpha)),
            disabled: Box::new(move |t| column_title_style_a(t, 0.0, alpha)),
            hovered: Box::new(move |_, t| column_title_style_a(t, 0.07, 1.0)),
            pressed: Box::new(move |_, t| column_title_style_a(t, 0.16, 1.0)),
        })
        .on_press(Message::StarToggle(vec![path.clone()]));
    let what = if is_starred { "Unstar" } else { "Star" };
    let button = lume_ui::told::called_by(|| format!("{what} {}", item.display_name), button);
    widget::container(button).width(STAR_W).align_x(Alignment::End).into()
}

fn column_title_style(theme: &cosmic::Theme, bg: f32) -> widget::button::Style {
    column_title_style_a(theme, bg, crate::chrome::COLUMN_TITLE)
}

fn column_title_style_a(theme: &cosmic::Theme, bg: f32, fg: f32) -> widget::button::Style {
    let mut s = widget::button::Style::new();
    s.background = (bg > 0.0).then(|| Background::Color(crate::chrome::veil(theme, bg)));
    s.border_radius = if look::nevoa() { lume_ui::tokens::now().control.radius_small } else { 7.0 }.into();
    s.text_color = Some(crate::chrome::fg_a(theme, fg));
    s.icon_color = Some(crate::chrome::icon_a(theme, fg));
    s
}

fn grid_icon<'a>(
    item: &'a Item,
    size: u16,
    px: f32,
    scale: f32,
    is_starred: bool,
    on_screen: bool,
) -> Element<'a, Message> {
    let icon = crate::icons::item(item, size, px, scale, &item.icon_handle_grid, on_screen);
    if !is_starred {
        return icon;
    }
    // Nautilus's emblems: 16 px in the margin at the icon's right, at its top.
    let star = crate::chrome::tinted(widget::icon::from_name("starred-symbolic").size(16), crate::chrome::DIM);
    let margin = widget::container(star)
        .width(GRID_EMBLEMS_W)
        .align_x(Alignment::End)
        .padding([crate::icons::MARGIN, 0.0, 0.0, 0.0]);
    let beside = GRID_EMBLEMS_W - crate::icons::MARGIN;
    widget::row::with_capacity(3)
        .push(widget::Space::new().width(beside))
        .push(icon)
        .push(widget::container(margin).width(beside))
        .into()
}

/// Over and under what is typed in the field a name is written in.
const RENAME_PAD: f32 = 2.0;
/// How much of what is under a grid name that field may take.
const FIELD_SPARE: f32 = 4.0;

/// How tall that field asks to be: any less cuts the letters.
pub fn rename_h() -> f32 {
    if look::nevoa() {
        return lume_ui::text::Style::Body.line_height() + 2.0 * RENAME_PAD;
    }
    // libcosmic's own text, and the ring around it.
    (cosmic::font::text_px(14.0) * 1.4).ceil() + 2.0 * (RENAME_PAD + 1.0)
}

/// The inline rename/create field (macOS Finder style): compact height,
/// crisp blue focus ring + subtle halo, keeping `widget::motion` always in the
/// tree so finishing the reveal never drops keyboard focus or selection.
fn rename_input<'a>(rename: &'a Rename) -> Element<'a, Message> {
    let input = widget::text_input("", rename.text.as_str())
        .id(rename.id.clone())
        .double_click_select_delimiter('.')
        .on_input(Message::RenameInput)
        .on_submit(|_| Message::RenameSubmit)
        .width(Length::Fill);
    let input = lume_ui::told::called("New name", look::field(input).padding([RENAME_PAD, 6.0]));
    if look::nevoa() {
        // The field has its own ring.
        let p = rename.opening(std::time::Instant::now()).clamp(0.0, 1.0);
        return crate::motion::fade_scale(widget::container(input).width(Length::Fill), p, 0.96 + 0.04 * p);
    }
    let ringed = widget::container(input)
        .padding(1)
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(|theme| {
            let accent = cosmic::iced::Color::from(theme.cosmic().accent_color());
            cosmic::iced::widget::container::Style {
                border: cosmic::iced::Border {
                    radius: 6.0.into(),
                    width: 2.0,
                    color: cosmic::iced::Color { a: 0.34, ..accent },
                },
                ..Default::default()
            }
        })));
    let p = rename.opening(std::time::Instant::now()).clamp(0.0, 1.0);
    crate::motion::fade_scale(ringed, p, 0.96 + 0.04 * p)
}

/// Indentation per tree nesting depth in list view, px.
const TREE_INDENT_W: f32 = 20.0;
/// Size of the folder disclosure button (and file alignment spacer), px.
const DISCLOSURE_W: f32 = 16.0;

fn tree_prefix<'a>(tab: &'a Tab, item: &'a Item, indent: f32, interactive: bool) -> Element<'a, Message> {
    let disclosure: Element<'a, Message> = if item.metadata.is_dir() {
        let path = item.path_opt().cloned();
        // pan-end turned toward pan-down as the folder opens (the same
        // glyph, so at rest it is exactly GTK's pan-down).
        let turn = path.as_deref().map_or(0.0, |p| tab.disclosure_turn(p, std::time::Instant::now()));
        let icon = widget::icon::from_name("pan-end-symbolic")
            .size(16)
            .icon()
            .rotation(cosmic::iced::Rotation::Floating(cosmic::iced::Radians(turn * std::f32::consts::FRAC_PI_2)));
        let icon = crate::chrome::tinted(icon, 1.0);
        if interactive {
            let what = if path.as_deref().is_some_and(|p| tab.is_open(p)) { "Collapse" } else { "Expand" };
            let button = widget::button::custom(icon)
                .width(DISCLOSURE_W)
                .height(DISCLOSURE_W)
                .padding(0)
                .class(lume_ui::flat_class(0.0, lume_ui::tokens::RADIUS_CTL))
                .on_press_maybe(path.map(Message::ToggleExpand));
            lume_ui::told::called_by(|| format!("{what} {}", item.display_name), button)
        } else {
            // `center` sets the size too: Fill here took the whole row's
            // spare width and pushed a closing folder's icon far right.
            widget::container(icon).center(DISCLOSURE_W).into()
        }
    } else {
        widget::Space::new().width(DISCLOSURE_W).height(DISCLOSURE_W).into()
    };
    if indent <= 0.0 {
        disclosure
    } else {
        widget::row::with_capacity(2)
            .push(widget::Space::new().width(indent))
            .push(disclosure)
            .spacing(0)
            .align_y(Alignment::Center)
            .into()
    }
}

/// The icon after its tree prefix, its shadow's margin over the prefix.
fn after_prefix<'a>(prefix: Element<'a, Message>, icon: Element<'a, Message>) -> Element<'a, Message> {
    widget::row::with_capacity(2)
        .push(prefix)
        .push(icon)
        .spacing(-crate::icons::MARGIN)
        .align_y(Alignment::Center)
        .into()
}

fn tree_placeholder_row<'a>(label: &'a str, indent: f32, row_h: f32) -> Element<'a, Message> {
    let space = theme::spacing();
    let indent = indent + DISCLOSURE_W + f32::from(space.space_s);
    widget::container(
        widget::row::with_capacity(2)
            .push(widget::Space::new().width(indent))
            .push(dim_text(label))
            .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .height(row_h)
    .padding([0, 12])
    .align_y(Alignment::Center)
    .into()
}

fn collapsing_item_row<'a>(
    tab: &'a Tab,
    layout: &Layout,
    scale: f32,
    cols: Columns,
    indent_most: f32,
    idx: usize,
    row_h: f32,
) -> Element<'a, Message> {
    let item = &tab.items[idx];
    let icon = crate::icons::item(item, layout.list_icon, layout.list_icon_draw, scale, &item.icon_handle_list, true);
    let row = widget::row::with_capacity(10)
        .push(after_prefix(tree_prefix(tab, item, tree_indent(tab.item_depth(idx), indent_most), false), icon))
        .push(
            widget::container(Item::list_display_name(item.display_name.as_str()))
                .width(Length::Fill)
                .padding([0.0, CELL_PAD, TEXT_LIFT, CELL_PAD - crate::icons::MARGIN]),
        );
    let row = push_column_cells(row, tab, item, idx, cols, place_of(tab), false)
        .push(widget::Space::new().width(STAR_W))
        .align_y(Alignment::Center);
    widget::container(row)
        .width(Length::Fill)
        .height(row_h)
        .padding([0.0, ROW_PAD_X])
        .align_y(Alignment::Center)
        .into()
}

/// Clips an animating list row to `height` (while laying out its content at
/// `full_height` so icons and labels never squash) and applies a short
/// vertical translation `offset_y` inside the clip layer.
mod list_anim {
    use cosmic::Element;
    use cosmic::iced::advanced::layout::{self, Layout};
    use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
    use cosmic::iced::advanced::{Clipboard, Renderer as _, Shell, mouse, overlay, renderer};
    use cosmic::iced::{Event, Length, Rectangle, Size, Vector};

    pub fn clip_reveal<'a, M: 'a>(
        content: impl Into<Element<'a, M>>,
        height: f32,
        full_height: f32,
        offset_y: f32,
    ) -> Element<'a, M> {
        Element::new(ClipReveal {
            content: content.into(),
            height: height.max(0.0),
            full_height: full_height.max(0.0),
            offset_y,
        })
    }

    struct ClipReveal<'a, M> {
        content: Element<'a, M>,
        height: f32,
        full_height: f32,
        offset_y: f32,
    }

    impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for ClipReveal<'_, M> {
        fn tag(&self) -> tree::Tag {
            self.content.as_widget().tag()
        }

        fn state(&self) -> tree::State {
            self.content.as_widget().state()
        }

        fn children(&self) -> Vec<Tree> {
            self.content.as_widget().children()
        }

        fn diff(&mut self, tree: &mut Tree) {
            self.content.as_widget_mut().diff(tree);
        }

        fn size(&self) -> Size<Length> {
            Size::new(Length::Fill, Length::Fixed(self.height))
        }

        fn layout(
            &mut self,
            tree: &mut Tree,
            renderer: &cosmic::Renderer,
            limits: &layout::Limits,
        ) -> layout::Node {
            let width = limits.resolve(Length::Fill, Length::Fixed(self.height), Size::ZERO).width;
            let child_limits = layout::Limits::new(Size::ZERO, Size::new(width, self.full_height));
            let child = self.content.as_widget_mut().layout(tree, renderer, &child_limits);
            layout::Node::with_children(Size::new(width, self.height), vec![child])
        }

        fn operate(
            &mut self,
            tree: &mut Tree,
            layout: Layout<'_>,
            renderer: &cosmic::Renderer,
            operation: &mut dyn Operation,
        ) {
            if let Some(child_layout) = layout.children().next() {
                self.content.as_widget_mut().operate(
                    tree,
                    child_layout.with_virtual_offset(layout.virtual_offset()),
                    renderer,
                    operation,
                );
            }
        }

        fn drag_destinations(
            &self,
            tree: &Tree,
            layout: Layout<'_>,
            renderer: &cosmic::Renderer,
            dnd_rectangles: &mut cosmic::iced::advanced::clipboard::DndDestinationRectangles,
        ) {
            if let Some(child_layout) = layout.children().next() {
                self.content.as_widget().drag_destinations(
                    tree,
                    child_layout.with_virtual_offset(layout.virtual_offset()),
                    renderer,
                    dnd_rectangles,
                );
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
            if self.height <= 0.5 {
                return;
            }
            let Some(child_layout) = layout.children().next() else {
                return;
            };
            let child_cursor =
                if cursor.is_over(layout.bounds()) { cursor } else { mouse::Cursor::Unavailable };
            self.content.as_widget_mut().update(
                tree,
                event,
                child_layout.with_virtual_offset(layout.virtual_offset()),
                child_cursor,
                renderer,
                clipboard,
                shell,
                viewport,
            );
        }

        fn mouse_interaction(
            &self,
            tree: &Tree,
            layout: Layout<'_>,
            cursor: mouse::Cursor,
            viewport: &Rectangle,
            renderer: &cosmic::Renderer,
        ) -> mouse::Interaction {
            if self.height <= 0.5 || !cursor.is_over(layout.bounds()) {
                return mouse::Interaction::None;
            }
            let Some(child_layout) = layout.children().next() else {
                return mouse::Interaction::None;
            };
            self.content.as_widget().mouse_interaction(
                tree,
                child_layout.with_virtual_offset(layout.virtual_offset()),
                cursor,
                viewport,
                renderer,
            )
        }

        #[cfg(feature = "a11y")]
        fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
            use cosmic::iced_accessibility::{A11yTree, accesskit::Rect};
            let Some(at) = layout.children().next().map(|at| at.with_virtual_offset(layout.virtual_offset())) else {
                return A11yTree::unsaid();
            };
            let b = layout.bounds();
            let (x, y) = (f64::from(b.x), f64::from(b.y));
            let shows = Rect::new(x, y, x + f64::from(b.width), y + f64::from(b.height));
            self.content.as_widget().a11y_nodes(at, tree, cursor).seen_through((0.0, f64::from(-self.offset_y)), shows)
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
            if self.height <= 0.5 {
                return;
            }
            let Some(clipped) = layout.bounds().intersection(viewport) else {
                return;
            };
            if clipped.width <= 0.0 || clipped.height <= 0.0 {
                return;
            }
            let Some(child_layout) = layout.children().next() else {
                return;
            };
            let child_layout = child_layout.with_virtual_offset(layout.virtual_offset());
            let child_cursor =
                if cursor.is_over(clipped) { cursor } else { mouse::Cursor::Unavailable };
            let draw_viewport = clipped.expand(self.offset_y.abs() + 2.0);
            renderer.with_layer(clipped, |renderer| {
                if self.offset_y.abs() > 0.01 {
                    renderer.with_translation(Vector::new(0.0, self.offset_y), |renderer| {
                        self.content.as_widget().draw(
                            tree,
                            renderer,
                            theme,
                            style,
                            child_layout,
                            child_cursor,
                            &draw_viewport,
                        );
                    });
                } else {
                    self.content.as_widget().draw(
                        tree,
                        renderer,
                        theme,
                        style,
                        child_layout,
                        child_cursor,
                        &draw_viewport,
                    );
                }
            });
        }

        fn overlay<'b>(
            &'b mut self,
            tree: &'b mut Tree,
            layout: Layout<'b>,
            renderer: &cosmic::Renderer,
            viewport: &Rectangle,
            translation: Vector,
        ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
            let child_layout = layout.children().next()?;
            self.content.as_widget_mut().overlay(
                tree,
                child_layout.with_virtual_offset(layout.virtual_offset()),
                renderer,
                viewport,
                translation,
            )
        }
    }
}

/// Row range whose thumbnails should be framed in list view: covers the
/// viewport plus one `ScrollFilter::band` above and below so upward/downward
/// scrolling between band updates never exposes unframed thumbnails.
fn list_on_screen_range(scroll_y: f32, viewport_h: f32, row_h: f32) -> std::ops::Range<usize> {
    let step = row_h.max(1.0);
    let vh = viewport_h.max(2160.0);
    let pad = crate::marquee::ScrollFilter::band(vh);
    let start = ((scroll_y - pad).max(0.0) / step) as usize;
    let end = ((scroll_y + vh + pad) / step) as usize + 2;
    start..end
}

#[allow(clippy::too_many_arguments)]
fn list<'a>(
    tab: &'a Tab,
    starred: &Starred,
    layout: &Layout,
    scale: f32,
    cols: Columns,
    indent_most: f32,
    top_inset: f32,
    locked: bool,
) -> Element<'a, Message> {
    let row_h = list_row_h(tab, layout);
    let tree = tab.use_tree();
    let place = place_of(tab);
    let now = tab.animating().then(std::time::Instant::now);
    let clock = std::time::Instant::now();
    // The first row on screen: the cascade counts from it.
    let first_row = (tab.scroll_y / row_h.max(1.0)) as usize;
    let on_screen = list_on_screen_range(tab.scroll_y, tab.viewport_h, row_h);
    let is_trash = !tab.is_starred() && tab.location.is_trash();
    let mut column = widget::column::with_capacity(tab.visible.len() + tab.groups.len());
    let mut heads = tab.groups.iter().peekable();
    for (pos, &i) in tab.visible.iter().enumerate() {
        while let Some(head) = heads.next_if(|h| h.at <= pos) {
            column = column.push(group_header(&head.label));
        }
        let item = &tab.items[i];
        let selected = tab.selected.contains(&pos);
        let renaming = tab.rename.as_ref().filter(|r| item.path_opt() == Some(&r.from));
        let name: Element<'a, Message> = if let Some(rename) = renaming {
            rename_input(rename)
        } else if folder_under_name(tab, layout) {
            let mut col = widget::column::with_capacity(2)
                .push(Item::list_display_name(item.display_name.as_str()).width(Length::Fill))
                .width(Length::Fill);
            if let Some(dir) = tab::result_folder(item, &tab.location) {
                col = col.push(
                    lume_ui::text::subheadline(dir)
                        .wrapping(text::Wrapping::None)
                        .ellipsize(text::Ellipsize::Middle(text::EllipsizeHeightLimit::Lines(1)))
                        .class(cosmic::style::Text::Custom(crate::look::dim)),
                );
            }
            col.into()
        } else {
            Item::list_display_name(item.display_name.as_str()).width(Length::Fill).into()
        };
        // 6 px between the icon and the name (2 of them the icon's margin), a
        // cell's padding after it.
        let name = widget::container(name).width(Length::Fill).padding([0.0, CELL_PAD, TEXT_LIFT, CELL_PAD - crate::icons::MARGIN]);
        let icon = crate::icons::item(
            item,
            layout.list_icon,
            layout.list_icon_draw,
            scale,
            &item.icon_handle_list,
            on_screen.contains(&pos),
        );
        let row = widget::row::with_capacity(10)
            .push(if tree { after_prefix(tree_prefix(tab, item, tree_indent(tab.item_depth(i), indent_most), true), icon) } else { icon })
            .push(name);
        // In the middle of the plate, which is taller than two lines are.
        let tall = if folder_under_name(tab, layout) { Length::Fill } else { Length::Shrink };
        let row = push_column_cells(row, tab, item, i, cols, place, true)
            .push(star_cell(item, starred, is_trash))
            .height(tall)
            .align_y(Alignment::Center);
        let button = widget::button::custom(row)
            .width(Length::Fill)
            .height(row_h - layout.row_gap)
            .padding([0.0, ROW_PAD_X])
            .class(item_class(selected, ROW_RADIUS))
            .on_press_maybe(renaming.is_none().then_some(Message::Click(crate::tab::key(item).into_owned())));
        let button = told_file(item, button);
        let button = crate::motion::item_highlight(button, (tab.id, tab.scan_gen), selected, locked, ROW_RADIUS);
        // The gap between rows (Nautilus's border-spacing) is half above
        // and half below each row, inside its pitch.
        let button = widget::container(button).height(row_h).padding([layout.row_gap / 2.0, 0.0]);
        let mut entry: Element<'a, Message> = cosmic_files::mouse_area::MouseArea::new(button)
            .on_right_press(move |point| Message::ContextItem(crate::tab::key(item).into_owned(), point))
            .on_right_press_window_position()
            .into();
        if let Some(now) = now
            && let Some(tween) = item.path_opt().and_then(|p| tab.expand_tween(p))
        {
            let p = tween.reveal.value(now);
            entry = list_anim::clip_reveal(entry, row_h * p, row_h, -(1.0 - p) * crate::anim::EXPAND_SLIDE);
            entry = crate::motion::fade_rise(entry, tween.fade.value(now), 0.0);
        }
        if let Some((opacity, rise)) =
            pos.checked_sub(first_row).and_then(|k| tab.motion.cascade_at(k, clock))
        {
            entry = crate::motion::fade_rise(entry, opacity, rise);
        }
        column = column.push(entry);

        if tree
            && item.metadata.is_dir()
            && let Some(path) = item.path_opt()
        {
            if let Some(placeholder) = tab.folder_placeholder(path) {
                column = column.push(tree_placeholder_row(
                    placeholder,
                    tree_indent(tab.item_depth(i).saturating_add(1), indent_most),
                    row_h,
                ));
            } else if let Some(branch) = tab
                .collapsing_for(path)
                .filter(|b| !b.tween.done(now.unwrap_or_else(std::time::Instant::now)))
            {
                // A branch whose time is up is never drawn, even before the
                // next frame drops it.
                let p = branch.tween.value(now.unwrap_or_else(std::time::Instant::now));
                let h = row_h * p;
                match &branch.content {
                    crate::tab::CollapsingContent::Rows(indices) => {
                        for &ci in indices {
                            if ci < tab.items.len() {
                                column = column.push(crate::motion::fade_rise(
                                    list_anim::clip_reveal(
                                        collapsing_item_row(tab, layout, scale, cols, indent_most, ci, row_h),
                                        h,
                                        row_h,
                                        -(1.0 - p) * crate::anim::EXPAND_SLIDE,
                                    ),
                                    p,
                                    0.0,
                                ));
                            }
                        }
                    }
                    crate::tab::CollapsingContent::Empty { depth } => {
                        column = column.push(list_anim::clip_reveal(
                            tree_placeholder_row("Empty", tree_indent(*depth, indent_most), row_h),
                            h,
                            row_h,
                            0.0,
                        ));
                    }
                }
            }
        }
    }
    widget::container(column).padding([list_pad_top() + top_inset, LIST_PAD_X, list_pad_bottom(), LIST_PAD_X]).into()
}

#[allow(clippy::too_many_arguments)]
fn grid<'a>(
    tab: &'a Tab,
    starred: &Starred,
    layout: &Layout,
    content_w: f32,
    scale: f32,
    top_inset: f32,
    locked: bool,
) -> Element<'a, Message> {
    let (columns, column_w) = grid_metrics(layout, content_w);
    let cell_w = layout.grid_cell_w();
    // Centered in whole pixels, as GTK allocates.
    let beside = ((column_w - cell_w) / 2.0).floor().max(0.0);
    let at = self::rows(tab, layout, content_w);
    let is_trash = !tab.is_starred() && tab.location.is_trash();
    let clock = std::time::Instant::now();
    let first_row = at.at(tab.scroll_y);
    let vh = tab.viewport_h.max(1080.0);
    let pad = crate::marquee::ScrollFilter::band(vh);
    let on_screen = at.visible((tab.scroll_y - pad).max(0.0), vh + 2.0 * pad);
    let starts = tab.grid_row_starts(columns);
    let mut heads = tab.groups.iter().peekable();
    let mut rows = widget::column::with_capacity(starts.len() + tab.groups.len());
    for (r, pair) in starts.windows(2).enumerate() {
        let (first, end) = (pair[0], pair[1]);
        while let Some(head) = heads.next_if(|h| h.at <= first) {
            rows = rows.push(group_header(&head.label));
        }
        let gap = if r + 1 < at.count() { GRID_GAP } else { 0.0 };
        let cell_h = grid_row_h(tab, &at, &starts, r);
        let mut row = widget::row::with_capacity(columns).spacing(GRID_GAP);
        for (c, &i) in tab.visible[first..end].iter().enumerate() {
            let pos = first + c;
            let item = &tab.items[i];
            let selected = tab.selected.contains(&pos);
            let renaming = tab.rename.as_ref().filter(|r| item.path_opt() == Some(&r.from));
            let name: Element<'a, Message> = match renaming {
                Some(rename) => rename_input(rename),
                None => Item::grid_display_name(item.display_name.as_str())
                    .line_height(text::LineHeight::Absolute(GRID_TEXT_LINE.into()))
                    .into(),
            };
            let is_starred = !is_trash && item.path_opt().is_some_and(|p| starred.contains(p));
            let icon = grid_icon(item, layout.grid_icon, layout.grid_icon_draw, scale, is_starred, on_screen.contains(&r));
            let cell = widget::column::with_capacity(2)
                .push(icon)
                .push(name)
                .spacing(GRID_CELL_PAD - crate::icons::MARGIN)
                .align_x(Alignment::Center)
                .width(Length::Fill);
            // A field takes some of what is under a name.
            let below = match renaming {
                Some(_) => (cell_h - layout.grid_icon_draw - 2.0 * GRID_CELL_PAD - rename_h()).clamp(GRID_CELL_PAD - FIELD_SPARE, GRID_CELL_PAD),
                None => GRID_CELL_PAD,
            };
            // As wide as its icon asks and as tall as its name, at the top
            // middle of its column.
            let button = widget::button::custom(cell)
                .width(cell_w)
                .padding([GRID_CELL_PAD - crate::icons::MARGIN, GRID_CELL_PAD, below, GRID_CELL_PAD])
                .class(item_class(selected, GRID_RADIUS))
                .on_press_maybe(renaming.is_none().then_some(Message::Click(crate::tab::key(item).into_owned())));
            let button = told_file(item, button);
            let button = crate::motion::item_highlight(button, (tab.id, tab.scan_gen), selected, locked, GRID_RADIUS);
            let cell = cosmic_files::mouse_area::MouseArea::new(button)
                .on_right_press(move |point| Message::ContextItem(crate::tab::key(item).into_owned(), point))
                .on_right_press_window_position();
            row = row.push(widget::container(cell).width(column_w).height(cell_h).padding([0.0, 0.0, 0.0, beside]));
        }
        // The gap under each row is spaced by hand: the headers have none.
        let row = widget::container(row).padding([0.0, 0.0, gap, 0.0]);
        match r.checked_sub(first_row).and_then(|k| tab.motion.cascade_at(k, clock)) {
            Some((opacity, rise)) => rows = rows.push(crate::motion::fade_rise(row, opacity, rise)),
            None => rows = rows.push(row),
        }
    }
    widget::container(rows).padding([GRID_PAD + top_inset, GRID_PAD, grid_pad_bottom(), GRID_PAD]).into()
}

/// Tahoe Suave smooth cubic 8-stop top fade matching `lume-settings`:
/// holds solid across the floating chrome (`hold`), then melts scrolling files
/// smoothly into `content_bg` with zero divider line or hard bar edge.
fn tahoe_top_fade<'a>(fade_h: f32, hold: f32) -> Element<'a, Message> {
    let hold = hold.clamp(0.42, 0.78);
    let span = (1.0 - hold).max(0.01);
    let stop = move |t: f32| (hold + span * t).clamp(0.0, 1.0);
    widget::container(widget::Space::new())
        .width(Length::Fill)
        .height(fade_h)
        .class(cosmic::style::Container::Custom(Box::new(move |theme: &cosmic::Theme| {
            let bg = content_bg(theme);
            let at = |a: f32| Color { a: bg.a * a, ..bg };
            let grad = cosmic::iced::Gradient::Linear(
                cosmic::iced::gradient::Linear::new(cosmic::iced::Radians(std::f32::consts::PI))
                    .add_stop(0.00, at(1.00))
                    .add_stop(hold, at(0.96))
                    .add_stop(stop(0.17), at(0.93))
                    .add_stop(stop(0.33), at(0.74))
                    .add_stop(stop(0.50), at(0.50))
                    .add_stop(stop(0.67), at(0.26))
                    .add_stop(stop(0.83), at(0.07))
                    .add_stop(1.00, at(0.00)),
            );
            cosmic::iced::widget::container::Style {
                background: Some(Background::Gradient(grad)),
                ..Default::default()
            }
        })))
        .into()
}

/// How far under the bar, and under the list's header, what goes up to it melts
/// into the page, in the look in use ([`lume_ui::shell::melt`]).
pub fn melts() -> f32 {
    if look::nevoa() { lume_ui::tokens::now().window.melt_h } else { 0.0 }
}

/// Above the first row of the scrolled content, `rows`' own pads aside: the
/// toolbar and, in the list, its header.
pub fn rows_inset(view: View, top_inset: f32) -> f32 {
    match view {
        View::List => top_inset + list_header_h(),
        View::Grid => top_inset,
    }
}

/// What stays in place while the icons grow: a point of the items, `frac` of
/// the way down the row of the one at `pos`, `at` px down the pane.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Hold {
    pub pos: usize,
    frac: f32,
    at: f32,
}

fn row_of(tab: &Tab, layout: &Layout, content_w: f32, pos: usize) -> usize {
    match tab.view {
        View::List => pos,
        View::Grid => {
            let starts = tab.grid_row_starts(grid_columns(layout, content_w));
            starts.partition_point(|&s| s <= pos).saturating_sub(1)
        }
    }
}

/// The item at `at` (in the pane), or the nearest one to it.
pub fn hold_at(tab: &Tab, layout: &Layout, content_w: f32, top_inset: f32, at: cosmic::iced::Point) -> Option<Hold> {
    if tab.visible.is_empty() {
        return None;
    }
    let rows = rows(tab, layout, content_w);
    let y = at.y + tab.scroll_y - rows_inset(tab.view, top_inset);
    let row = rows.at(y);
    let pos = match tab.view {
        View::List => row,
        View::Grid => {
            let (columns, column_w) = grid_metrics(layout, content_w);
            let starts = tab.grid_row_starts(columns);
            let column = ((at.x - GRID_PAD) / (column_w + GRID_GAP)).max(0.0) as usize;
            let first = *starts.get(row)?;
            let end = starts.get(row + 1).copied().unwrap_or(tab.visible.len());
            (first + column).min(end.saturating_sub(1)).max(first)
        }
    };
    let (top, end) = (rows.top(row), rows.top(row + 1));
    // Past the rows (short listings, the pads): the nearest edge of one.
    let frac = if end > top { ((y - top) / (end - top)).clamp(0.0, 1.0) } else { 0.0 };
    let at = rows_inset(tab.view, top_inset) + top + frac * (end - top) - tab.scroll_y;
    Some(Hold { pos, frac, at })
}

/// The middle of the item at `pos`, if some of its row is on screen.
pub fn hold_item(tab: &Tab, layout: &Layout, content_w: f32, top_inset: f32, pos: usize) -> Option<Hold> {
    if pos >= tab.visible.len() {
        return None;
    }
    let rows = rows(tab, layout, content_w);
    let row = row_of(tab, layout, content_w, pos);
    let inset = rows_inset(tab.view, top_inset);
    let (top, end) = (inset + rows.top(row) - tab.scroll_y, inset + rows.top(row + 1) - tab.scroll_y);
    (end > inset && top < tab.viewport_h).then_some(Hold { pos, frac: 0.5, at: (top + end) / 2.0 })
}

/// The first row on screen, by its top or what shows of it.
pub fn hold_top(tab: &Tab, layout: &Layout, content_w: f32, top_inset: f32) -> Option<Hold> {
    let at = cosmic::iced::Point::new(0.0, rows_inset(tab.view, top_inset));
    hold_at(tab, layout, content_w, top_inset, at)
}

/// The scroll offset that keeps `hold` where it is in this `layout`, as far
/// as the content goes.
pub fn held_scroll(tab: &Tab, layout: &Layout, content_w: f32, top_inset: f32, viewport_h: f32, hold: &Hold) -> f32 {
    let rows = rows(tab, layout, content_w);
    let row = row_of(tab, layout, content_w, hold.pos);
    let (top, end) = (rows.top(row), rows.top(row + 1));
    let inset = rows_inset(tab.view, top_inset);
    let max = (inset + rows.height() - viewport_h).max(0.0);
    (inset + top + hold.frac * (end - top) - hold.at).clamp(0.0, max)
}

/// How tall the cells of the grid's row `r` are. The next row's top is under
/// the header of the group it starts, if it starts one (`rows`): not theirs.
fn grid_row_h(tab: &Tab, at: &crate::rows::Rows, starts: &[usize], r: usize) -> f32 {
    let next = starts.get(r + 1).copied().unwrap_or(usize::MAX);
    let heads = tab.groups.partition_point(|g| g.at <= next) - tab.groups.partition_point(|g| g.at <= starts[r]);
    let gap = if r + 1 < at.count() { GRID_GAP } else { 0.0 };
    (at.top(r + 1) - at.top(r) - gap - heads as f32 * GROUP_HEADER_H).max(1.0)
}

/// Returns the visible positions whose row/cell bounds intersect `rect`
/// (in scrolled content-local coordinates, matching `marquee::Marquee`).
pub fn items_in_rect(
    tab: &Tab,
    layout: &Layout,
    content_w: f32,
    top_inset: f32,
    rect: cosmic::iced::Rectangle,
) -> Vec<usize> {
    if tab.visible.is_empty() {
        return Vec::new();
    }
    let rx0 = rect.x;
    let ry0 = rect.y;
    let rx1 = rect.x + rect.width.max(1.0);
    let ry1 = rect.y + rect.height.max(1.0);
    let mut hit = Vec::new();
    match tab.view {
        View::List => {
            let list_inset = top_inset + list_header_h();
            let row_h = list_row_h(tab, layout);
            let half_gap = layout.row_gap / 2.0;
            let x0 = LIST_PAD_X;
            let x1 = (content_w - LIST_PAD_X).max(x0 + 1.0);
            if rx1 <= x0 || rx0 >= x1 {
                return hit;
            }
            let at = rows(tab, layout, content_w);
            for pos in 0..tab.visible.len() {
                let y0 = list_inset + at.top(pos) + half_gap;
                let y1 = list_inset + at.top(pos) + row_h - half_gap;
                if y1 > ry0 && y0 < ry1 {
                    hit.push(pos);
                }
            }
        }
        View::Grid => {
            let (columns, column_w) = grid_metrics(layout, content_w);
            let cell_w = layout.grid_cell_w();
            let beside = ((column_w - cell_w) / 2.0).floor().max(0.0);
            let at = rows(tab, layout, content_w);
            let starts = tab.grid_row_starts(columns);
            for (r, pair) in starts.windows(2).enumerate() {
                let y0 = top_inset + at.top(r);
                let y1 = y0 + grid_row_h(tab, &at, &starts, r);
                if y1 <= ry0 || y0 >= ry1 {
                    continue;
                }
                for c in 0..(pair[1] - pair[0]) {
                    let x0 = GRID_PAD + c as f32 * (column_w + GRID_GAP) + beside;
                    let x1 = x0 + cell_w;
                    if x1 > rx0 && x0 < rx1 {
                        hit.push(pair[0] + c);
                    }
                }
            }
        }
    }
    hit
}

/// Where the items are, for a drag, and for a press while the listing glides
/// (in the scrolled content, as `marquee::Marquee` sees it): asked only then
/// and when a drag moves over the pane, so the rows are measured once per view,
/// lazily.
struct Geometry<'a> {
    tab: &'a Tab,
    layout: Layout,
    content_w: f32,
    top_inset: f32,
    /// The list's Name column ends here: from it on, a press draws a
    /// selection box (Windows Explorer's details view).
    name_end: f32,
    rows: std::cell::OnceCell<crate::rows::Rows>,
    /// The grid's row starts in `visible`.
    starts: std::cell::OnceCell<Vec<usize>>,
}

impl<'a> Geometry<'a> {
    fn new(tab: &'a Tab, layout: Layout, content_w: f32, top_inset: f32, cols: Columns) -> Self {
        let others: f32 = cols.shown(place_of(tab)).into_iter().map(|c| cols.width(c)).sum();
        let name_end = (content_w - LIST_PAD_X - ROW_PAD_X - STAR_W - others).max(LIST_PAD_X + 1.0);
        Self {
            tab,
            layout,
            content_w,
            top_inset,
            name_end,
            rows: std::cell::OnceCell::new(),
            starts: std::cell::OnceCell::new(),
        }
    }

    fn rows(&self) -> &crate::rows::Rows {
        self.rows.get_or_init(|| rows(self.tab, &self.layout, self.content_w))
    }

    /// The row or cell of the item at `pos`.
    fn rect(&self, pos: usize) -> Option<cosmic::iced::Rectangle> {
        if pos >= self.tab.visible.len() {
            return None;
        }
        let at = self.rows();
        match self.tab.view {
            View::List => {
                let half_gap = self.layout.row_gap / 2.0;
                let x1 = (self.content_w - LIST_PAD_X).max(LIST_PAD_X + 1.0);
                Some(cosmic::iced::Rectangle {
                    x: LIST_PAD_X,
                    y: self.top_inset + list_header_h() + at.top(pos) + half_gap,
                    width: x1 - LIST_PAD_X,
                    height: (list_row_h(self.tab, &self.layout) - self.layout.row_gap).max(1.0),
                })
            }
            View::Grid => {
                let (columns, column_w) = grid_metrics(&self.layout, self.content_w);
                let starts = self.starts.get_or_init(|| self.tab.grid_row_starts(columns));
                let r = starts.partition_point(|&s| s <= pos).checked_sub(1)?;
                let c = pos - starts[r];
                let cell_w = self.layout.grid_cell_w();
                let beside = ((column_w - cell_w) / 2.0).floor().max(0.0);
                let y0 = self.top_inset + at.top(r);
                Some(cosmic::iced::Rectangle {
                    x: GRID_PAD + c as f32 * (column_w + GRID_GAP) + beside,
                    y: y0,
                    width: cell_w,
                    height: grid_row_h(self.tab, at, starts, r),
                })
            }
        }
    }

    /// The item whose row or cell holds `p`.
    fn item_at(&self, p: cosmic::iced::Point) -> Option<usize> {
        let tab = self.tab;
        if tab.visible.is_empty() {
            return None;
        }
        let pos = match tab.view {
            View::List => self.rows().at(p.y - self.top_inset - list_header_h()),
            View::Grid => {
                let (columns, column_w) = grid_metrics(&self.layout, self.content_w);
                let r = self.rows().at(p.y - self.top_inset);
                let starts = self.starts.get_or_init(|| tab.grid_row_starts(columns));
                let first = *starts.get(r)?;
                let end = *starts.get(r + 1)?;
                let c = ((p.x - GRID_PAD) / (column_w + GRID_GAP)).floor();
                if c < 0.0 {
                    return None;
                }
                let pos = first + c as usize;
                if pos >= end {
                    return None;
                }
                pos
            }
        };
        self.rect(pos).filter(|r| r.contains(p)).map(|_| pos)
    }

    /// The item a press at `p` would drag: in the list, only from its Name
    /// column.
    fn grab(&self, p: cosmic::iced::Point) -> Option<usize> {
        if self.tab.view == View::List && p.x > self.name_end {
            return None;
        }
        self.item_at(p)
    }

    /// The folder item a drop at `p` would go into.
    fn folder_at(&self, p: cosmic::iced::Point) -> Option<usize> {
        if self.tab.location.is_trash() && !self.tab.is_starred() {
            return None;
        }
        let pos = self.item_at(p)?;
        let item = self.tab.item_at(pos)?;
        (item.metadata.is_dir() && item.path_opt().is_some()).then_some(pos)
    }
}

/// The item at `p` of the scrolled content, as [`items`] lays it out.
#[cfg(test)]
pub fn item_under(tab: &Tab, layout: &Layout, content_w: f32, top_inset: f32, prefs: &ViewPrefs, p: cosmic::iced::Point) -> Option<usize> {
    let cols = sized_columns(tab, prefs.columns_of(tab), tab.sort);
    Geometry::new(tab, *layout, content_w, top_inset, cols).item_at(p)
}

/// A sidebar row or a tab that files can be dropped onto: `to` takes them;
/// while a drag is over it (`hovered`) it is tinted with the accent.
pub fn drop_target<'a>(
    content: Element<'a, Message>,
    to: crate::dnd::DropTo,
    key: crate::DropHover,
    hovered: bool,
    radius: f32,
) -> Element<'a, Message> {
    let beside = matches!(key, crate::DropHover::Sidebar(_));
    let content: Element<'a, Message> = if hovered {
        widget::container(content)
            .class(cosmic::style::Container::Custom(Box::new(move |t: &cosmic::Theme| {
                if look::nevoa() {
                    return if beside { look::place_under_drop() } else { look::object(false, true, false) };
                }
                let mut accent: Color = t.cosmic().accent_color().into();
                let fill = drop_fill(t);
                accent.a = 0.9;
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(fill)),
                    border: cosmic::iced::Border { color: accent, width: 1.5, radius: radius.into() },
                    ..Default::default()
                }
            })))
            .into()
    } else {
        // The same tree either way: a hover does not rebuild the row's state.
        widget::container(content).into()
    };
    crate::drop_spot::DropSpot::new(content, to, key).into()
}

/// The accent under what a drag would drop into.
pub fn drop_fill(theme: &cosmic::Theme) -> Color {
    let accent: Color = theme.cosmic().accent_color().into();
    Color { a: if theme.cosmic().is_dark { 0.34 } else { 0.26 }, ..accent }
}

/// Where a drop onto the pane of `tab` goes: its folder, or the Trash.
pub fn pane_drop(tab: &Tab) -> Option<crate::dnd::DropTo> {
    if tab.is_other_locations() || tab.showing_search() || tab.is_starred() {
        return None;
    }
    if tab.location.is_trash() {
        return Some(crate::dnd::DropTo::Trash);
    }
    if tab.is_virtual() {
        return None;
    }
    tab.location.path_opt().map(|p| crate::dnd::DropTo::Folder(p.clone()))
}

/// The pane's drop: onto a folder item or into the folder.
fn file_drop<'a>(tab: &'a Tab, geo: Option<std::rc::Rc<Geometry<'a>>>) -> crate::marquee::FileDrop<'a, Message> {
    let at = geo.clone();
    let rect = geo;
    crate::marquee::FileDrop {
        folder_at: Box::new(move |p| at.as_ref()?.folder_at(p)),
        item_rect: Box::new(move |pos| rect.as_ref()?.rect(pos)),
        target_of: Box::new(move |pos| tab.path_at(pos).map(crate::dnd::DropTo::Folder)),
        pane: pane_drop(tab),
        radius: match tab.view {
            View::List => ROW_RADIUS,
            View::Grid => GRID_RADIUS,
        },
        on_drop: Box::new(Message::FileDrop),
    }
}

/// Dragging items of `tab` out: the pressed one, or the selection it is in.
fn file_drag<'a>(
    tab: &'a Tab,
    geo: std::rc::Rc<Geometry<'a>>,
    window: cosmic::iced::window::Id,
    scale: f32,
) -> crate::marquee::FileDrag<'a, Message> {
    crate::marquee::FileDrag {
        window,
        grab: Box::new(move |p| geo.grab(p)),
        path_of: Box::new(move |pos| tab.path_at(pos)),
        payload: Box::new(move |path| {
            let pos = tab.position_of(path)?;
            let positions: Vec<usize> =
                if tab.selected.contains(&pos) { tab.selected_places().collect() } else { vec![pos] };
            // The pressed one first: it is the icon in front.
            let order: Vec<usize> = std::iter::once(pos).chain(positions.iter().copied().filter(|&p| p != pos)).collect();
            let paths: Vec<std::path::PathBuf> = order.iter().filter_map(|&p| tab.path_at(p)).collect();
            if paths.is_empty() {
                return None;
            }
            let shown: Vec<&Item> = order.iter().take(3).filter_map(|&p| tab.item_at(p)).collect();
            let (icon, offset) = crate::dnd::icon(&shown, paths.len(), scale);
            Some(crate::dnd::Payload { paths, icon, offset })
        }),
        on_start: Box::new(Message::FileDragStart),
        on_end: Box::new(|| Message::FileDragEnd),
    }
}

/// The scrolled listing: one for all the tabs. (Under an id of its own each,
/// the widget kept the first one's, and what was asked of the others was lost.)
pub fn listing_id() -> widget::Id {
    static ID: std::sync::LazyLock<widget::Id> = std::sync::LazyLock::new(widget::Id::unique);
    ID.clone()
}

/// The items of `tab`, scrolling; list or grid. A press on the empty space
/// clears the selection, dragging draws a rubber-band selection box, a right
/// press opens the folder's menu, and Ctrl+wheel zooms in/out without scrolling.
#[allow(clippy::too_many_arguments)]
pub fn items<'a>(
    tab: &'a Tab,
    starred: &Starred,
    other: &'a crate::other::OtherLocations,
    layout: &Layout,
    content_w: f32,
    scale: f32,
    prefs: &ViewPrefs,
    ctrl: bool,
    top_inset: f32,
    locked: bool,
    allow_multi: bool,
    window: Option<cosmic::iced::window::Id>,
    pin: lume_ui::shell::fast_wheel::Pin,
) -> Element<'a, Message> {
    if tab.is_other_locations() && !tab.showing_search() {
        return widget::container(other_locations(other))
            .padding([top_inset, 0.0, 0.0, 0.0])
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
    }
    let cols = fitted_columns(tab, prefs.columns_of(tab), layout, content_w);
    if tab.visible.is_empty() {
        let is_network = matches!(tab.location, Location::Network(..));
        let text = match (
            tab.is_starred() && !tab.showing_search(),
            tab.showing_search(),
            is_network,
            tab.loading,
        ) {
            (true, _, _, true) => "Loading…",
            (true, _, _, false) => "No starred items",
            (false, true, _, true) => "Searching…",
            (false, true, _, false) => "No results",
            (false, false, true, true) => "Loading…",
            (false, false, true, false) => "No network locations",
            (false, false, false, true) => "Loading…",
            (false, false, false, false) => "Folder is empty",
        };
        let empty = cosmic_files::mouse_area::MouseArea::new(
            widget::container(dim_text(text))
                .padding([top_inset, 0.0, 0.0, 0.0])
                .center(Length::Fill),
        )
        .on_scroll(move |delta| ctrl.then_some(Message::ZoomWheel(delta, None)))
        .on_right_press(Message::ContextEmpty)
        .on_right_press_window_position();
        if window.is_none() {
            return empty.into();
        }
        // Still a place to drop into.
        return crate::marquee::marquee(
            empty,
            false,
            false,
            (tab.id, tab.scan_gen),
            0.0,
            false,
            top_inset,
            |_| None,
            Message::Scrolled,
            |_| Message::None,
            |_| Message::None,
            |_, _| Message::None,
            || Message::None,
            || Message::None,
            || Message::None,
        )
        .on_pinch((!locked).then_some(Message::ZoomPinch))
        .file_drop(Some(file_drop(tab, None)))
        .into();
    }
    let list_inset = top_inset + list_header_h();
    let body = match tab.view {
        View::List => list(tab, starred, layout, scale, cols, indent_most(tab, cols, layout, content_w), list_inset, locked),
        View::Grid => grid(tab, starred, layout, content_w, scale, top_inset, locked),
    };
    let tab_id = tab.id;
    let geo = std::rc::Rc::new(Geometry::new(tab, *layout, content_w, top_inset, cols));
    let scroll = lume_ui::shell::fast_wheel::fast_wheel(body)
        .id(listing_id())
        .locked(locked)
        .picks({
            let geo = geo.clone();
            move |p| geo.item_at(p)
        })
        .pin(pin)
        .on_scroll(move |v: lume_ui::shell::fast_wheel::Viewport| Message::Scrolled(tab_id, v.absolute_offset().y, v.bounds().height))
        .width(Length::Fill)
        .height(Length::Fill);
    let sticky_top = match tab.view {
        View::List => list_inset,
        View::Grid => top_inset,
    };
    let marquee_enabled = !locked && allow_multi && tab.rename.is_none();
    let wrapped = crate::marquee::marquee(
        scroll,
        marquee_enabled,
        !locked,
        (tab.id, tab.scan_gen),
        tab.scroll_y,
        tab.has_thumb_items,
        sticky_top,
        |m| match *m {
            Message::Scrolled(id, y, h) => Some((id, y, h)),
            _ => None,
        },
        Message::Scrolled,
        Message::MarqueeStart,
        Message::MarqueeMove,
        Message::MarqueeAutoScroll,
        || Message::MarqueeEnd,
        || Message::MarqueeCancel,
        || Message::EmptyClick,
    )
    // Before the scrollable has the wheel.
    .on_zoom(ctrl.then_some(|delta, at, scroll_y| Message::ZoomWheel(delta, Some((at, scroll_y)))))
    .on_pinch((!locked).then_some(Message::ZoomPinch))
    .lid(look::nevoa() && tab.view == View::List)
    .melts(look::nevoa())
    .parked(&tab.parked);
    // Drags out and drops in: not in a file chooser (no window given).
    let wrapped: Element<'a, Message> = match window {
        Some(window) => {
            let drag = (!tab.location.is_trash() || tab.is_starred()).then(|| file_drag(tab, geo.clone(), window, scale));
            wrapped.file_drag(drag).file_drop(Some(file_drop(tab, Some(geo)))).into()
        }
        None => wrapped.into(),
    };
    let area = cosmic_files::mouse_area::MouseArea::new(wrapped)
        .on_right_press(Message::ContextEmpty)
        .on_right_press_window_position();
    let shown: Element<'a, Message> = match tab.view {
        View::List => {
            // The new look's header is as solid as the page (`marquee` draws it),
            // and the rows melt under it.
            let over: Element<'a, Message> = if look::nevoa() {
                widget::Space::new().into()
            } else {
                let fade_h = list_inset + 34.0;
                tahoe_top_fade(fade_h, (HEADER_ROW_H * 0.65 + top_inset) / fade_h)
            };
            let col_hdr = widget::container(list_header(tab.sort, cols, place_of(tab)))
                .padding([top_inset, 0.0, 0.0, 0.0])
                .width(Length::Fill);
            cosmic::iced::widget::stack![area, over, col_hdr]
                .width(Length::Fill)
                .height(Length::Fill)
                .clip(true)
                .into()
        }
        View::Grid => {
            // 84 px for single-tab (top_inset = 52 + 32 = 84), matching lume-settings Tahoe Suave.
            let over: Element<'a, Message> = if look::nevoa() {
                // What there is, `marquee` draws: it knows how far it is.
                widget::Space::new().into()
            } else {
                let fade_h = top_inset + 32.0;
                tahoe_top_fade(fade_h, ((top_inset - 16.0).max(0.0) / fade_h).max(0.42))
            };
            cosmic::iced::widget::stack![area, over]
                .width(Length::Fill)
                .height(Length::Fill)
                .clip(true)
                .into()
        }
    };
    // Clean zero-ghost view swap: never stack the old List/Grid view under the new one
    // (overlapping two dense file layouts causes visual ghosting). Keep `widget::motion`
    // unconditionally in the tree so finishing the reveal never resets scroll/hover state.
    let (opacity, scale) = match tab.motion.switch_at(std::time::Instant::now()) {
        Some((_, _, p, _)) => (p.clamp(0.0, 1.0), 0.988 + 0.012 * p),
        None => (1.0, 1.0),
    };
    widget::motion(shown).opacity(opacity).passing(opacity < 0.999).scale(scale).into()
}

/// The "Other Locations" overview: local volumes ("On This Computer"),
/// network shares ("Networks"), and a "Connect to Server" bar at the bottom.
fn other_locations<'a>(other: &'a crate::other::OtherLocations) -> Element<'a, Message> {
    let boxed = |rows: Vec<Element<'a, Message>>| -> Element<'a, Message> {
        let n = rows.len();
        let mut col = widget::column::with_capacity(n * 2);
        for (i, r) in rows.into_iter().enumerate() {
            col = col.push(r);
            if i + 1 < n {
                col = col.push(
                    widget::container(widget::Space::new())
                        .width(Length::Fill)
                        .height(1)
                        .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
                            let mut c = on_bg(t);
                            c.a = 0.07;
                            cosmic::iced::widget::container::Style {
                                background: Some(Background::Color(c)),
                                ..Default::default()
                            }
                        }))),
                );
            }
        }
        if look::nevoa() {
            return lume_ui::shell::sheet::card(look::palette(), |_| widget::container(col).clip(true)).width(Length::Fill).view();
        }
        widget::container(col)
            .width(Length::Fill)
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
                let c = t.cosmic();
                let mut edge = on_bg(t);
                edge.a = if c.is_dark { 0.08 } else { 0.06 };
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(Color {
                        a: 1.0,
                        ..c.primary(t.transparent).base.into()
                    })),
                    text_color: Some(on_bg(t)),
                    icon_color: Some(on_bg(t)),
                    border: cosmic::iced::Border {
                        radius: lume_ui::tokens::RADIUS_GROUP.into(),
                        width: 1.0,
                        color: edge,
                    },
                    ..Default::default()
                }
            })))
            .into()
    };

    let mut sections = widget::column::with_capacity(4).spacing(20).width(Length::Fill);

    // "On This Computer"
    let mut computer_rows = Vec::with_capacity(other.computer.len());
    for entry in &other.computer {
        let on_press = match &entry.target {
            crate::other::EntryTarget::Go(loc) => Message::Go(loc.clone()),
            crate::other::EntryTarget::Mount(key, item) => Message::Mount(*key, item.clone()),
        };
        let labels = widget::column::with_capacity(2)
            .push(lume_ui::text::body(entry.name.as_str()))
            .push(
                lume_ui::text::subheadline(entry.subtitle.as_str())
                    .class(cosmic::style::Text::Custom(crate::look::dim)),
            )
            .spacing(2)
            .width(Length::Fill);
        let mut row = widget::row::with_capacity(4)
            .push(widget::icon::icon(entry.icon.clone()).size(24))
            .push(labels)
            .spacing(12)
            .align_y(Alignment::Center);
        if let Some(usage) = entry.usage {
            row = row.push(
                lume_ui::text::subheadline(usage.summary())
                    .class(cosmic::style::Text::Custom(crate::look::dim)),
            );
        }
        if let Some((key, item)) = &entry.eject {
            row = row.push(lume_ui::told::called_by(
                || format!("Eject {}", entry.name),
                widget::button::custom(widget::icon::from_name("media-eject-symbolic").size(14))
                    .padding(4)
                    .class(lume_ui::flat_class(0.0, 6.0))
                    .on_press(Message::Unmount(*key, item.clone())),
            ));
        }
        computer_rows.push(
            widget::button::custom(row)
                .width(Length::Fill)
                .padding([10, 14])
                .class(lume_ui::flat_class(0.0, 0.0))
                .on_press(on_press)
                .into(),
        );
    }
    let computer_body: Element<'a, Message> = if computer_rows.is_empty() && other.loading {
        widget::container(dim_text("Loading…")).padding([12, 4]).into()
    } else {
        boxed(computer_rows)
    };
    sections = sections.push(
        widget::column::with_capacity(2)
            .push(lume_ui::text::headline("On This Computer"))
            .push(computer_body)
            .spacing(8)
            .width(Length::Fill),
    );

    // "Networks" (shown when the backend reports mounted or discovered shares).
    if !other.networks.is_empty() {
        let mut network_rows = Vec::with_capacity(other.networks.len());
        for entry in &other.networks {
            let on_press = match &entry.target {
                crate::other::EntryTarget::Go(loc) => Message::Go(loc.clone()),
                crate::other::EntryTarget::Mount(key, item) => Message::Mount(*key, item.clone()),
            };
            let mut labels = widget::column::with_capacity(2)
                .push(lume_ui::text::body(entry.name.as_str()))
                .spacing(2)
                .width(Length::Fill);
            if !entry.subtitle.is_empty() {
                labels = labels.push(
                    lume_ui::text::subheadline(entry.subtitle.as_str())
                        .class(cosmic::style::Text::Custom(crate::look::dim)),
                );
            }
            let mut row = widget::row::with_capacity(3)
                .push(widget::icon::icon(entry.icon.clone()).size(24))
                .push(labels)
                .spacing(12)
                .align_y(Alignment::Center);
            if let Some((key, item)) = &entry.eject {
                row = row.push(lume_ui::told::called_by(
                    || format!("Eject {}", entry.name),
                    widget::button::custom(widget::icon::from_name("media-eject-symbolic").size(14))
                        .padding(4)
                        .class(lume_ui::flat_class(0.0, 6.0))
                        .on_press(Message::Unmount(*key, item.clone())),
                ));
            }
            network_rows.push(
                widget::button::custom(row)
                    .width(Length::Fill)
                    .padding([10, 14])
                    .class(lume_ui::flat_class(0.0, 0.0))
                    .on_press(on_press)
                    .into(),
            );
        }
        sections = sections.push(
            widget::column::with_capacity(2)
                .push(lume_ui::text::headline("Networks"))
                .push(boxed(network_rows))
                .spacing(8)
                .width(Length::Fill),
        );
    }

    let scroll = lume_ui::scroll::thin(
        widget::container(widget::container(sections).max_width(720.0).width(Length::Fill))
            .center_x(Length::Fill)
            .padding([20, 24]),
    )
    .width(Length::Fill)
    .height(Length::Fill);

    let can_connect = !other.server_input.trim().is_empty() && other.connecting.is_none();
    let connect_label = if other.connecting.is_some() { "Connecting…" } else { "Connect" };
    let mut input = widget::text_input("smb://, sftp://, ftp://…", other.server_input.as_str())
        .id(other.server_input_id.clone())
        .on_input(Message::ConnectServerInput)
        .width(Length::Fill);
    if can_connect {
        input = input.on_submit(|_| Message::ConnectServerSubmit);
    }
    let connect_row = widget::row::with_capacity(3)
        .push(lume_ui::text::emphasized("Connect to Server", lume_ui::text::Style::Body))
        .push(look::field(input))
        .push(
            look::button(connect_label, look::Act::Main, can_connect.then_some(Message::ConnectServerSubmit)),
        )
        .spacing(12)
        .align_y(Alignment::Center);
    let footer = widget::container(
        widget::container(connect_row).max_width(720.0).width(Length::Fill),
    )
    .center_x(Length::Fill)
    .padding([12, 24])
    .width(Length::Fill)
    .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
        let c = t.cosmic();
        let ground = if look::nevoa() { content_bg(t) } else { Color { a: 1.0, ..c.primary(t.transparent).base.into() } };
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(ground)),
            text_color: Some(on_bg(t)),
            icon_color: Some(on_bg(t)),
            ..Default::default()
        }
    })));

    widget::column::with_capacity(3)
        .push(scroll)
        .push(if look::nevoa() { look::rule() } else { widget::divider::horizontal::light().into() })
        .push(footer)
        .width(Length::Fill)
        .height(Length::Fill)
        .into()
}

/// Scrolls the tab shown to `y`.
pub fn scroll_task(y: f32) -> cosmic::app::Task<Message> {
    cosmic::iced::widget::scrollable::scroll_to(listing_id(), AbsoluteOffset { x: None, y: Some(y) })
}

/// What fits in `room` of a path whose folders are `widths` wide, each with
/// what is between it and the next: how many are left out from the first on,
/// with `more` in their place, and how wide the last one is. The others go
/// before it is less than `least`.
fn crumbs_in(room: f32, widths: &[f32], more: f32, least: f32) -> (usize, f32) {
    let Some((&last, before)) = widths.split_last() else { return (0, 0.0) };
    let left = |skip: usize| room - before[skip..].iter().sum::<f32>() - if skip > 0 { more } else { 0.0 };
    let skip = (0..=before.len()).find(|&skip| left(skip) >= last.min(least)).unwrap_or(before.len());
    (skip, last.min(left(skip)).max(0.0))
}

/// The path of a place: its folders from home (or /) down to the open one,
/// each with its width and what is between it and the next. Starred, Recents,
/// Trash and what is no folder have none, just a name.
struct Crumbs {
    name: String,
    folders: Vec<(Location, String)>,
    widths: Vec<f32>,
    /// The one `…` in the place of the first ones.
    more: f32,
}

impl Crumbs {
    const SPACING: f32 = 2.0;
    const PAD: [u16; 2] = [2, 6];
    const AROUND: f32 = 2.0 * Self::PAD[1] as f32;

    fn of(tab: &Tab) -> Self {
        use lume_ui::text::Style::Body;
        let named = tab.is_starred() || tab.is_other_locations();
        let mut folders = if named { Vec::new() } else { tab.location.ancestors() };
        folders.reverse();
        let name = if named { tab.title.clone() } else { crate::tab::title_of(&tab.location) };
        let n = folders.len();
        let between = label_w("/", Body, false) + 2.0 * Self::SPACING;
        let mut widths: Vec<f32> = folders
            .iter()
            .enumerate()
            .map(|(k, (_, name))| label_w(name, Body, k + 1 == n) + Self::AROUND + if k + 1 < n { between } else { 0.0 })
            .collect();
        if n == 0 {
            widths.push(label_w(&name, Body, true));
        }
        Self { name, folders, widths, more: label_w("…", Body, false) + Self::AROUND + between }
    }

    fn cut(&self, room: f32) -> (usize, f32) {
        crumbs_in(room, &self.widths, self.more, lume_ui::text::px(NAME_LEAST_W))
    }

    /// Whether where one is is read in `room`: all of its name, or
    /// [`FOLDER_LEAST_W`].
    fn reads(&self, room: f32) -> bool {
        let all = self.widths.last().copied().unwrap_or(0.0);
        self.cut(room).1 >= all.min(lume_ui::text::px(FOLDER_LEAST_W) + Self::AROUND)
    }

    /// One flat button per folder, the open one in bold. In less `room` than
    /// it takes the first ones are one `…`, and the name is cut.
    fn view<'a>(self, room: f32) -> Element<'a, Message> {
        use lume_ui::text::Style::Body;
        let ((skip, last_w), n) = (self.cut(room), self.folders.len());
        let last_name = |name: String, w: f32, all: bool| {
            let name = lume_ui::text::emphasized(name, Body);
            if all {
                return name;
            }
            name.width(w.max(0.0))
                .wrapping(text::Wrapping::None)
                .ellipsize(text::Ellipsize::End(text::EllipsizeHeightLimit::Lines(1)))
        };
        let all = self.widths.last().is_none_or(|w| last_w >= *w);
        if n == 0 {
            return last_name(self.name, last_w, all).into();
        }
        let mut row = widget::row::with_capacity(n * 2).align_y(Alignment::Center).spacing(Self::SPACING);
        // The `…` is the nearest of those it stands for.
        for (k, (loc, name)) in self.folders.into_iter().enumerate().skip(skip.saturating_sub(1)) {
            if k > 0 && k + 1 != skip {
                row = row.push(dim_text("/"));
            }
            let label = if k + 1 == n {
                last_name(name, last_w - Self::AROUND, all)
            } else if k < skip {
                lume_ui::text::body("…")
            } else {
                lume_ui::text::body(name)
            };
            row = row.push(
                widget::button::custom(label)
                    .padding(Self::PAD)
                    .class(lume_ui::flat_class(0.0, lume_ui::tokens::RADIUS_CTL))
                    .on_press(Message::Go(loc)),
            );
        }
        lume_ui::scroll::strip(row).into()
    }
}

/// Bytes free on the filesystem of `path`.
pub fn free_space(path: &std::path::Path) -> Option<u64> {
    let st = rustix::fs::statvfs(path).ok()?;
    Some(st.f_bavail.saturating_mul(st.f_frsize))
}

/// "1 item", "19 items, 214,6 GB available", "5 of 19 selected".
fn count_text(items: usize, selected: usize, free: Option<u64>) -> String {
    let mut text = match (items, selected) {
        (1, 0) => "1 item".to_string(),
        (n, 0) => format!("{n} items"),
        (n, s) => format!("{s} of {n} selected"),
    };
    if let Some(bytes) = free {
        text += &format!(", {} available", crate::units::size(bytes));
    }
    text
}

/// The status bar's height: 24, and with a large text as much around it.
fn status_h() -> f32 {
    (lume_ui::text::Style::Body.line_height() + 8.0).max(24.0)
}

/// Finder's bottom bar: the breadcrumb, then the item count and free space.
/// They give way to the open folder's name: the free space first, then all. In
/// the new look there is just the breadcrumb.
pub fn status_bar<'a>(tab: &'a Tab, content_w: f32) -> Element<'a, Message> {
    const GAP: f32 = 12.0;
    let pad = if look::nevoa() { [0.0, 16.0, 0.0, 10.0] } else { [3.0, 10.0, 3.0, 10.0] };
    let crumbs = Crumbs::of(tab);
    let beside = |count: &str| content_w - pad[1] - pad[3] - GAP - label_w(count, lume_ui::text::Style::Subheadline, false);
    // Other Locations is not a folder: its disks and servers are not counted.
    let count = if look::nevoa() || tab.is_other_locations() && !tab.showing_search() {
        String::new()
    } else {
        let of = |free| count_text(tab.visible.len(), tab.selected.len(), free);
        [of(tab.free), of(None)].into_iter().find(|count| crumbs.reads(beside(count))).unwrap_or_default()
    };
    let room = if look::nevoa() { content_w - pad[1] - pad[3] } else { beside(&count) };
    let crumb = crumbs.view(room);
    let count = (!look::nevoa()).then(|| lume_ui::text::subheadline(count).class(cosmic::style::Text::Custom(crate::look::dim)));
    widget::container(
        widget::row::with_capacity(2)
            .push(widget::container(crumb).width(Length::Fill))
            .push_maybe(count)
            .align_y(Alignment::Center)
            .spacing(GAP),
    )
    .padding(pad)
    .height(if look::nevoa() { Length::Fixed(status_h()) } else { Length::Shrink })
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .into()
}

/// What is selected, as Nautilus words it in its floating bar, on one line of
/// `room`: what is told of it goes first, then what is between the two ends of
/// a name.
fn selection_text(tab: &Tab, room: f32) -> Option<String> {
    let (mut folders, mut inside) = (0usize, Some(0usize));
    let (mut files, mut bytes) = (0usize, None::<u64>);
    let mut first = None;
    for item in tab.selected_items() {
        first = first.or(Some(item.display_name.as_str()));
        if item.metadata.is_dir() {
            folders += 1;
            inside = inside.zip(item.metadata.children_count()).map(|(a, b)| a + b);
        } else {
            files += 1;
            if let Some(size) = item.metadata.file_size() {
                bytes = Some(bytes.unwrap_or(0) + size);
            }
        }
    }
    let first = first?;
    let s = |n: usize| if n == 1 { "" } else { "s" };
    let one = folders + files == 1;
    let say = |name: &str, more: bool| {
        let mut text = String::new();
        if folders > 0 {
            text += &if one { format!("“{name}” selected") } else { format!("{folders} folder{} selected", s(folders)) };
            if let Some(n) = inside.filter(|_| more) {
                let of = if folders == 1 { "" } else { "a total of " };
                text += &format!(" (containing {of}{n} item{})", s(n));
            }
        }
        if files > 0 {
            text += &if one {
                format!("“{name}” selected")
            } else if folders > 0 {
                format!(", {files} other item{} selected", s(files))
            } else {
                format!("{files} items selected")
            };
            if let Some(bytes) = bytes.filter(|_| more) {
                text += &format!(" ({})", crate::units::size(bytes));
            }
        }
        text
    };
    let fits = |text: &String| label_w(text, lume_ui::text::Style::Body, false) <= room;
    if let Some(text) = [true, false].map(|more| say(first, more)).into_iter().find(fits) {
        return Some(text);
    }
    if !one {
        return Some(format!("{} items selected", folders + files));
    }
    // The most of its letters there is room for.
    let letters: Vec<char> = first.chars().collect();
    let (mut least, mut most) = (0, letters.len());
    while most - least > 1 {
        let kept = least + (most - least) / 2;
        if fits(&say(&shortened(&letters, kept), false)) { least = kept } else { most = kept }
    }
    Some(say(&shortened(&letters, least), false))
}

/// `kept` letters of a name, of both its ends, or some less for none to be
/// without the marks that are over it.
fn shortened(letters: &[char], kept: usize) -> String {
    let marks = |c: &char| {
        matches!(*c, '\u{300}'..='\u{36f}' | '\u{20d0}'..='\u{20ff}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}' | '\u{1f3fb}'..='\u{1f3ff}')
    };
    let (mut head, mut tail) = (kept.div_ceil(2), letters.len() - kept / 2);
    while head > 0 && letters.get(head).is_some_and(marks) {
        head -= 1;
    }
    while letters.get(tail).is_some_and(marks) {
        tail += 1;
    }
    letters[..head].iter().chain(&['…']).chain(&letters[tail..]).collect()
}

/// Nautilus's floating bar: what is selected, over the view's bottom right.
/// Not while a name is written, which it could cover.
pub fn selection_bar<'a>(tab: &'a Tab, content_w: f32) -> Option<Element<'a, Message>> {
    const PAD: f32 = 11.0;
    const LEFT: f32 = 4.0;
    const RIGHT: f32 = 5.0;
    if tab.rename.is_some() {
        return None;
    }
    let text = lume_ui::text::body(selection_text(tab, content_w - LEFT - RIGHT - 2.0 * PAD)?).wrapping(text::Wrapping::None);
    let bar = widget::container(text)
        .height(SELECTION_H)
        .padding([0.0, PAD, 1.0, PAD])
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
            if look::nevoa() {
                return Default::default();
            }
            let mut tint = crate::chrome::fg(t);
            tint.a = 0.1 * tint.a;
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(crate::chrome::over(tint, content_bg(t)))),
                text_color: Some(crate::chrome::fg(t)),
                border: cosmic::iced::Border { radius: 12.0.into(), ..Default::default() },
                ..Default::default()
            }
        })));
    let bar: Element<'a, Message> = if look::nevoa() {
        lume_ui::shell::sheet::sheet(look::palette(), |_| bar).corners(lume_ui::tokens::now().control.radius).view()
    } else {
        bar.into()
    };
    // What is under it is not seen: a click there is of nothing. The wheel goes
    // through to the list.
    let bar = widget::mouse_area(bar)
        .only_covers()
        .on_press(Message::None)
        .on_right_press(Message::None)
        .on_middle_press(Message::None);
    Some(
        widget::container(bar)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End)
            .align_y(Alignment::End)
            .padding([4.0, RIGHT, SELECTION_BELOW, LEFT])
            .into(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `/d` with a folder, a file and a folder, as `view` would list it.
    fn drag_tab(view: View) -> Tab {
        use crate::tab::tests::fake_item;
        let mut tab = Tab::new(1, Location::Path("/d".into()), view);
        let scan_gen = tab.scan_gen;
        tab.scanned(
            crate::tab::Scan {
                tab: 1,
                scan_gen,
                items: vec![
                    fake_item("/d/A", "A", true, 1, "inode/directory"),
                    fake_item("/d/b.txt", "b.txt", false, 10, "text/plain"),
                    fake_item("/d/C", "C", true, 0, "inode/directory"),
                ],
                modified: vec![String::new(); 3],
                modified_full: vec![String::new(); 3],
                free: None,
            },
            Columns::default(),
        );
        tab
    }

    #[test]
    fn a_folder_is_under_the_name_only_where_there_is_no_column_for_it() {
        let layout = Layout::default();
        let mut tab = drag_tab(View::List);
        assert_eq!(list_row_h(&tab, &layout), layout.row_h);
        assert!(tab.start_search("b".into(), cosmic_files::config::IconSizes::default()));
        assert!(tab.showing_search() && Columns::default().shown(place_of(&tab)).contains(&Column::Location));
        assert!(!folder_under_name(&tab, &layout));
        assert_eq!(list_row_h(&tab, &layout), layout.row_h);
        let starred = Tab::new_starred(2, View::List);
        assert!(!Columns::default().shown(place_of(&starred)).contains(&Column::Location));
        assert!(folder_under_name(&starred, &layout));
    }

    #[test]
    fn the_trash_does_not_say_a_deletion_is_a_change() {
        // Of one in the trash, as any with no date of its own; also in a search.
        let mut tab = drag_tab(View::List);
        tab.modified[0] = "Last week".into();
        tab.items[0].metadata = cosmic_files::item::ItemMetadata::SimpleDir { entries: 0 };
        assert_eq!(cell_text(&tab, &tab.items[0], 0, Column::Modified).as_deref(), Some(""));
        assert_eq!(cell_text(&tab, &tab.items[0], 0, Column::TrashedOn).as_deref(), Some("Last week"));
    }

    #[test]
    fn a_path_is_cut_where_it_does_not_fit() {
        let widths = [80.0, 40.0, 60.0, 300.0];
        // All of it, the name cut, and the first ones left out for it.
        assert_eq!(crumbs_in(500.0, &widths, 30.0, 120.0), (0, 300.0));
        assert_eq!(crumbs_in(400.0, &widths, 30.0, 120.0), (0, 220.0));
        assert_eq!(crumbs_in(280.0, &widths, 30.0, 120.0), (1, 150.0));
        assert_eq!(crumbs_in(150.0, &widths, 30.0, 120.0), (3, 120.0));
        // Of a short name there is all.
        assert_eq!(crumbs_in(100.0, &[80.0, 40.0, 50.0], 30.0, 120.0), (2, 50.0));
        assert_eq!(crumbs_in(20.0, &widths, 30.0, 120.0), (3, 0.0));
        for room in 0..700 {
            let (skip, last) = crumbs_in(room as f32, &widths, 30.0, 120.0);
            let all = widths[skip..3].iter().sum::<f32>() + last + if skip > 0 { 30.0 } else { 0.0 };
            assert!(all <= (room as f32).max(30.0), "{room}: {all}");
        }
    }

    /// Opening a folder does not change the columns, and the names inside are
    /// read however deep.
    #[test]
    fn names_inside_open_folders_are_read() {
        if !crate::test_home::alone("view::tests::names_inside_open_folders_are_read") {
            return;
        }
        let _turn = crate::icons::PACE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let was = lume_ui::text::scale();
        let (tab, layout) = (drag_tab(View::List), Layout::default());
        for size in [12.5, 18.0] {
            lume_ui::text::set_scale(size / 13.0);
            for w in (340..=1200).step_by(10).map(|w| w as f32) {
                let cols = fitted_columns(&tab, Columns::default(), &layout, w);
                let shown: f32 = cols.shown(Place::Folder).into_iter().map(|c| cols.width(c)).sum();
                let name = columns_room(&tab, &layout, w) - shown + lume_ui::text::px(NAME_LEAST_W);
                let most = indent_most(&tab, cols, &layout, w);
                assert!(name >= 9.6 * size - 0.5, "{size}, {w}: {name} for the names");
                for depth in 0..40 {
                    let inside = name - tree_indent(depth, most);
                    assert!(inside >= 6.38 * size - 0.5, "{size}, {w}: {inside} for the names {depth} in");
                }
            }
        }
        lume_ui::text::set_scale(was);
    }

    #[test]
    fn the_status_bar_is_as_far_from_the_edge_with_a_large_text() {
        if !crate::test_home::alone("view::tests::the_status_bar_is_as_far_from_the_edge_with_a_large_text") {
            return;
        }
        let _turn = crate::icons::PACE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let was = lume_ui::text::scale();
        for size in [11.0, 12.5, 13.0, 18.0, 24.0] {
            lume_ui::text::set_scale(size / 13.0);
            let line = lume_ui::text::Style::Body.line_height();
            assert!(status_h() >= 24.0 && status_h() - line >= 8.0, "{size}: {line} in {}", status_h());
        }
        lume_ui::text::set_scale(was);
    }

    #[test]
    fn one_item_is_not_items() {
        assert_eq!([0, 1, 2].map(|n| count_text(n, 0, None)), ["0 items", "1 item", "2 items"]);
        assert_eq!(count_text(1, 1, None), "1 of 1 selected");
        assert_eq!(count_text(1, 0, Some(596)), "1 item, 596 bytes available");
    }

    #[test]
    fn a_zoom_keeps_the_item_under_the_pointer_in_place() {
        use crate::tab::tests::fake_item;
        let (w, inset, vh) = (900.0, 52.0, 600.0);
        for view in [View::List, View::Grid] {
            let mut tab = Tab::new(1, Location::Path("/d".into()), view);
            let scan_gen = tab.scan_gen;
            let items: Vec<_> = (0..400)
                .map(|i| fake_item(&format!("/d/f{i:03}"), &format!("f{i:03}"), false, 1, "text/plain"))
                .collect();
            let n = items.len();
            tab.scanned(
                crate::tab::Scan {
                    tab: 1,
                    scan_gen,
                    items,
                    modified: vec![String::new(); n],
                    modified_full: vec![String::new(); n],
                    free: None,
                },
                Columns::default(),
            );
            tab.viewport_h = vh;
            let at = cosmic::iced::Point::new(300.0, 333.0);
            let standard = Layout::standard_zoom(view);
            let start = Layout::NAUTILUS.with_zoom(standard, standard);
            tab.scroll_y = 1200.0;
            let hold = hold_at(&tab, &start, w, inset, at).expect("an item");
            assert!((hold.at - at.y).abs() < 0.01, "{view:?} {hold:?}");
            assert_eq!(held_scroll(&tab, &start, w, inset, vh, &hold), 1200.0);
            for step in 0..=Layout::max_zoom(view) {
                let end = Layout::NAUTILUS.with_zoom(step, step);
                for p in [0.0, 0.3, 0.7, 1.0] {
                    let eff = end.zooming_from(&start, p);
                    tab.scroll_y = held_scroll(&tab, &eff, w, inset, vh, &hold);
                    let now = hold_at(&tab, &eff, w, inset, at).expect("an item");
                    // The same row under it (the grid's columns change).
                    let row = |pos| row_of(&tab, &eff, w, pos);
                    assert_eq!(row(now.pos), row(hold.pos), "{view:?} step {step} at {p}");
                    assert!((now.frac - hold.frac).abs() < 0.01, "{view:?} step {step} at {p}");
                }
            }
            // At the top the listing stops it, never before its start.
            tab.scroll_y = 0.0;
            let hold = hold_at(&tab, &start, w, inset, at).unwrap();
            assert_eq!(held_scroll(&tab, &Layout::NAUTILUS.with_zoom(0, 0), w, inset, vh, &hold), 0.0);
            // The first row on screen stays when nothing is selected.
            let top = hold_top(&tab, &start, w, inset).unwrap();
            assert_eq!((top.pos, held_scroll(&tab, &Layout::NAUTILUS.with_zoom(9, 9), w, inset, vh, &top)), (0, 0.0));
            // An item off screen holds nothing.
            assert_eq!(hold_item(&tab, &start, w, inset, 399), None);
            assert!(hold_item(&tab, &start, w, inset, 0).is_some());
        }
    }

    #[test]
    fn a_drag_finds_the_item_under_it_in_the_list_and_the_grid() {
        let layout = Layout::default();
        for view in [View::List, View::Grid] {
            let tab = drag_tab(view);
            assert_eq!(tab.visible.len(), 3);
            let geo = Geometry::new(&tab, layout, 900.0, 52.0, Columns::default());
            for pos in 0..3 {
                let r = geo.rect(pos).expect("a rect");
                let mid = cosmic::iced::Point::new(r.x + r.width / 2.0, r.y + r.height / 2.0);
                assert_eq!(geo.item_at(mid), Some(pos), "{view:?} {pos} at {mid:?}");
                // Its top left corner, just inside.
                assert_eq!(geo.item_at(cosmic::iced::Point::new(r.x + 1.0, r.y + 1.0)), Some(pos), "{view:?}");
                let is_dir = tab.item_at(pos).unwrap().metadata.is_dir();
                assert_eq!(geo.folder_at(mid), is_dir.then_some(pos), "{view:?} {pos}");
            }
            // Above the first one and far below the last: nothing.
            assert_eq!(geo.item_at(cosmic::iced::Point::new(40.0, 1.0)), None);
            assert_eq!(geo.item_at(cosmic::iced::Point::new(40.0, 5000.0)), None);
            let r = geo.rect(0).unwrap();
            let mid_y = r.y + r.height / 2.0;
            match view {
                // The list's Name column grabs; the columns after it draw a box.
                View::List => {
                    assert_eq!(geo.grab(cosmic::iced::Point::new(r.x + 20.0, mid_y)), Some(0));
                    assert!(geo.name_end < r.x + r.width);
                    assert_eq!(geo.grab(cosmic::iced::Point::new(geo.name_end + 2.0, mid_y)), None);
                    assert_eq!(geo.item_at(cosmic::iced::Point::new(geo.name_end + 2.0, mid_y)), Some(0));
                }
                // Between two cells: nothing.
                View::Grid => {
                    let next = geo.rect(1).unwrap();
                    assert_eq!(next.y, r.y);
                    let gap_x = (r.x + r.width + next.x) / 2.0;
                    assert_eq!(geo.item_at(cosmic::iced::Point::new(gap_x, mid_y)), None);
                    assert_eq!(geo.grab(cosmic::iced::Point::new(r.x + 5.0, mid_y)), Some(0));
                }
            }
        }
        // In groups, a grid row's cell ends at the row, not over the next
        // group's header.
        let mut tab = drag_tab(View::Grid);
        let head = |at| crate::groups::Head { at, label: "g".into() };
        tab.groups = vec![head(0), head(2)];
        let geo = Geometry::new(&tab, layout, 300.0, 52.0, Columns::default());
        let (first, last) = (geo.rect(0).unwrap(), geo.rect(2).unwrap());
        assert!(last.y > first.y, "{first:?} {last:?}");
        assert_eq!(first.height, last.height);
        assert!(first.y + first.height + GROUP_HEADER_H <= last.y, "{first:?} {last:?}");
        let header = cosmic::iced::Point::new(first.x + 5.0, last.y - GROUP_HEADER_H / 2.0);
        assert_eq!(geo.item_at(header), None);

        // The pane takes drops in a folder, the Trash trashes; Starred does not.
        assert_eq!(pane_drop(&drag_tab(View::List)), Some(crate::dnd::DropTo::Folder("/d".into())));
        assert_eq!(pane_drop(&Tab::new(2, Location::Trash, View::List)), Some(crate::dnd::DropTo::Trash));
        assert_eq!(pane_drop(&Tab::new(3, Location::Recents, View::List)), None);
    }

    /// What is selected is not said over the name being written.
    #[test]
    fn a_name_being_written_is_not_covered() {
        let mut tab = drag_tab(View::List);
        tab.click(1, false, false);
        assert!(selection_bar(&tab, 600.0).is_some());
        let from = tab.selected_paths().remove(0);
        tab.rename = Some(Rename { from, text: "f".into(), id: widget::Id::unique(), opened: std::time::Instant::now() });
        assert!(selection_bar(&tab, 600.0).is_none());
    }

    /// Where what is selected does not fit, only a name is cut, and after what
    /// is told of it is gone.
    #[test]
    fn what_is_selected_is_cut_in_its_name() {
        let _turn = crate::icons::PACE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let width = |text: &str| label_w(text, lume_ui::text::Style::Body, false);
        let mut tab = drag_tab(View::List);
        let long = "01 Garden notes of the whole of the last year.txt";
        let at = |tab: &Tab, dir: bool| tab.visible.iter().position(|&i| tab.items[i].metadata.is_dir() == dir).expect("one");
        let (folder, file) = (at(&tab, true), at(&tab, false));
        // Of ones that are there, for them to have what is told: `fake_item`'s do not.
        let metadata = std::fs::metadata(std::env::current_exe().expect("this one")).expect("its size");
        let bytes = format!(" ({})", crate::units::size(metadata.len()));
        let inside = std::fs::metadata(std::env::temp_dir()).expect("a folder");
        for (pos, metadata, children_opt) in [(file, metadata, None), (folder, inside, Some(12))] {
            let i = tab.visible[pos];
            tab.items[i].metadata = cosmic_files::item::ItemMetadata::Path { metadata, children_opt };
        }
        for (pos, name, told) in [(folder, "A folder whose name is about as long as that", " (containing 12 items)"), (file, long, bytes.as_str())] {
            let i = tab.visible[pos];
            tab.items[i].display_name = name.into();
            tab.click(pos, false, false);
            let all = selection_text(&tab, f32::INFINITY).expect("one");
            assert_eq!(all, format!("“{name}” selected{told}"));
            let mut kept = usize::MAX;
            for room in (120..=900).rev().map(|r| r as f32) {
                let said = selection_text(&tab, room).expect("one");
                assert!(width(&said) <= room, "{room}: {said}");
                let (of, after) = said.strip_prefix('“').and_then(|t| t.split_once('”')).expect("a name");
                assert!(after == " selected" || said == all, "{room}: {said}");
                let (head, tail) = of.split_once('…').unwrap_or((of, ""));
                assert!(name.starts_with(head) && name.ends_with(tail) && (of == name || of.contains('…')), "{room}: {said}");
                assert!(of.chars().count() <= kept, "{room}: more of it in less room, {said}");
                kept = of.chars().count();
            }
            assert!(kept < 20, "{name}: it was never cut");
        }
        tab.click(folder, false, false);
        tab.click(file, true, false);
        let all = selection_text(&tab, f32::INFINITY).expect("two");
        assert!(all.contains("(containing 12 items)") && all.ends_with(&bytes), "{all}");
        for room in [900.0, 250.0, 150.0] {
            let said = selection_text(&tab, room).expect("two");
            assert!(said.contains(" selected") && !said.contains('…') && width(&said) <= room, "{room}: {said}");
        }
        // A letter goes with what is over it.
        let marked: Vec<char> = "rodape\u{301} e pe\u{301}".chars().collect();
        for kept in 0..marked.len() {
            let cut = shortened(&marked, kept);
            let (head, tail) = cut.split_once('…').expect("cut");
            assert!(!head.ends_with('e') || !"rodape\u{301} e pe\u{301}"[head.len()..].starts_with('\u{301}'), "{cut}");
            assert!(!tail.starts_with('\u{301}'), "{cut}");
        }
    }

    /// A column's title starts where its values do.
    #[test]
    fn a_column_s_title_is_over_its_values() {
        use cosmic::iced::advanced::{layout::Limits, widget::Tree};
        use cosmic::iced::core::renderer::Headless;
        if !look::nevoa() {
            return;
        }
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        // The lefts of the texts, where they are drawn.
        fn lefts(node: &cosmic::iced::advanced::layout::Node, x: f32, out: &mut Vec<f32>) {
            let x = x + node.bounds().x;
            if node.children().is_empty() {
                out.push(x);
            }
            node.children().iter().for_each(|n| lefts(n, x, out));
        }
        let at = |mut element: Element<'_, Message>| {
            let mut tree = Tree::new(&element);
            let limits = Limits::new(cosmic::iced::Size::ZERO, cosmic::iced::Size::new(700.0, 40.0));
            let mut out = Vec::new();
            lefts(&element.as_widget_mut().layout(&mut tree, &renderer, &limits), 0.0, &mut out);
            out
        };
        let cols = Columns::default();
        let col = cols.shown(Place::Folder)[0];
        let start = 700.0 - LIST_PAD_X - ROW_PAD_X - STAR_W - cols.shown(Place::Folder).iter().map(|c| cols.width(*c)).sum::<f32>();
        let sort = SortSpec { by: SortBy::Name, ascending: true, folders_first: true };
        let titles = at(list_header(sort, cols, Place::Folder));
        assert!(titles.iter().any(|x| (x - start - CELL_PAD).abs() < 0.6), "{col:?} at {start}: {titles:?}");
    }

    #[test]
    fn column_cells_ellipsize_within_narrowest_column_without_clip() {
        use text::Paragraph as _;

        let style = lume_ui::text::Style::Body;
        let sample = "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";
        for col_w in [crate::viewprefs::MIN_COLUMN_W, 120.0] {
            let w_text = (col_w - 2.0 * CELL_PAD).max(0.0);
            for ellipsize in [
                text::Ellipsize::End(text::EllipsizeHeightLimit::Lines(1)),
                text::Ellipsize::Middle(text::EllipsizeHeightLimit::Lines(1)),
            ] {
                let p = <cosmic::Renderer as text::Renderer>::Paragraph::with_text(text::Text {
                    content: sample,
                    bounds: cosmic::iced::Size::new(w_text, f32::INFINITY),
                    size: style.size().into(),
                    line_height: text::LineHeight::Absolute(style.line_height().into()),
                    font: style.font(),
                    align_x: text::Alignment::Default,
                    align_y: cosmic::iced::alignment::Vertical::Top,
                    shaping: text::Shaping::Advanced,
                    wrapping: text::Wrapping::None,
                    ellipsize,
                });
                let bounds = p.min_bounds();
                assert!(
                    bounds.width <= w_text + 0.5,
                    "ellipsized cell overflowed w_text={w_text} (got {}) for {ellipsize:?}",
                    bounds.width
                );
                assert!(
                    bounds.height <= style.line_height() + 1.0,
                    "ellipsized cell wrapped beyond one line (height={}, line={})",
                    bounds.height,
                    style.line_height()
                );
            }
        }
    }

    #[test]
    fn list_on_screen_covers_one_scroll_band_above_and_below() {
        let row_h = 36.0f32;
        let viewport_h = 1000.0f32;
        let scroll_y = 20_000.0f32; // e.g., after pressing End on a large folder
        let first_row = (scroll_y / row_h) as usize;
        let on_screen = list_on_screen_range(scroll_y, viewport_h, row_h);
        let band = crate::marquee::ScrollFilter::band(viewport_h);

        // Scrolling up by almost a full throttle band before Scrolled updates
        // must still hit framed rows at the top edge.
        let top_after_scroll_up = ((scroll_y - (band - 1.0)) / row_h) as usize;
        assert!(top_after_scroll_up < first_row);
        assert!(
            on_screen.contains(&top_after_scroll_up),
            "row {top_after_scroll_up} entering from top was outside {on_screen:?}"
        );

        // Scrolling down by almost a full throttle band must hit framed rows at the bottom.
        let bottom_after_scroll_down = ((scroll_y + viewport_h + (band - 1.0)) / row_h) as usize;
        assert!(
            on_screen.contains(&bottom_after_scroll_down),
            "row {bottom_after_scroll_down} entering from bottom was outside {on_screen:?}"
        );

        // At scroll_y = 0, range clamps cleanly to row 0 without underflow.
        assert_eq!(list_on_screen_range(0.0, viewport_h, row_h).start, 0);
    }
}
