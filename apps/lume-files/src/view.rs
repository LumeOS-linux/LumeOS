// SPDX-License-Identifier: GPL-3.0-only
//! The folder on screen: list and grid, the breadcrumb, the status bar.
//! Plain and opaque, lume-ui tokens; selection on the accent color, rows and
//! cells on the selection radius.

use std::collections::HashMap;
use std::time::Duration;

use cosmic::iced::advanced::text;
use cosmic::iced::{Alignment, Background, Color, Length};
use cosmic::widget;
use cosmic::{Element, theme};
use cosmic_files::item::Item;
use cosmic_files::location::Location;
use lume_ui::virtual_list::{Placed, placed};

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
        let pads = (LIST_PAD_TOP, list_pad_bottom());
        let count = tab.visible.len();
        let extras = tab.placeholders();
        if tab.groups.is_empty() && extras.is_empty() {
            return Rows::even(count, pitch, pads);
        }
        // A header before each group's first row, the tree's "Loading…" or
        // "Empty" row after its folder.
        let heads = tab.groups.iter().map(|h| h.at).filter(|&at| at < count).collect();
        return Rows::broken(count, pitch, (GROUP_HEADER_H, heads), extras, pads);
    }
    let pads = (GRID_PAD, grid_pad_bottom());
    let columns = grid_columns(layout, content_w);
    let names = || tab.visible.iter().filter_map(|&i| tab.items.get(i)).map(|item| item.display_name.as_str());
    tab.recheck("the grid's rows", tab.rev, |h| {
        names().for_each(|name| name.hash(h));
        tab.groups.iter().for_each(|group| group.at.hash(h));
    });
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (tab.rev, columns, layout.grid_icon_draw.to_bits(), type_key()).hash(&mut h);
    // The row of the name being written is as tall as its field asks, past
    // what it takes of the gap under it.
    let written = renamed_pos(tab).map(|pos| (pos, (rename_h() - FIELD_SPARE - GRID_GAP).max(0.0)));
    written.map(|(pos, field)| (pos, field.to_bits())).hash(&mut h);
    let key = h.finish();
    if let Some((k, tops)) = &*tab.grid_tops.borrow()
        && *k == key
    {
        return Rows::tops(tops.clone(), pads);
    }
    let label_w = layout.grid_cell_w() - 2.0 * GRID_CELL_PAD;
    let lines: Vec<u8> = tab.name_lines.borrow_mut().at(tab.rev, names, label_w);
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

/// How many lines the grid's names take, by the width they get. A zoom asks
/// at a new width on every frame: a name takes no more lines in more room, so
/// one that takes as many in the steps' widths around takes them in between,
/// and is not set again.
#[derive(Default)]
pub struct NameLines {
    /// The listing (`Tab::rev`) and the type these are of.
    of: Option<(u64, (u32, cosmic::iced::Font))>,
    /// Each name's width in one line, and the lines measured, by width.
    names: Vec<(f32, Vec<(f32, u8)>)>,
}

impl NameLines {
    fn at<'n, I: Iterator<Item = &'n str>>(&mut self, rev: u64, names: impl Fn() -> I, w: f32) -> Vec<u8> {
        let of = Some((rev, type_key()));
        if self.of != of {
            self.of = of;
            self.names = names().map(|n| (advance_w(n), Vec::new())).collect();
        }
        names()
            .zip(&mut self.names)
            .map(|(name, (advance, known))| if *advance <= w - 1.0 { 1 } else { lines_at(known, w, |w| name_lines(name, w)) })
            .collect()
    }
}

/// The lines at `w` of a name measured at the widths `known`; `measure`d
/// there only if the zoom steps around `w` do not say.
fn lines_at(known: &mut Vec<(f32, u8)>, w: f32, measure: impl Fn(f32) -> u8) -> u8 {
    fn around(known: &[(f32, u8)], w: f32) -> (Option<(f32, u8)>, Option<(f32, u8)>) {
        let under = known.iter().filter(|k| k.0 <= w).max_by(|a, b| a.0.total_cmp(&b.0)).copied();
        let over = known.iter().filter(|k| k.0 >= w).min_by(|a, b| a.0.total_cmp(&b.0)).copied();
        (under, over)
    }
    let label = |px: u16| Layout::cell_w(f32::from(px)) - 2.0 * GRID_CELL_PAD;
    let mut steps = crate::layout::GRID_ICONS.into_iter().map(label);
    if around(known, w).0.is_none()
        && let Some(step) = steps.clone().rfind(|&s| s <= w)
    {
        known.push((step, measure(step)));
    }
    if around(known, w).1.is_none()
        && let Some(step) = steps.find(|&s| s >= w)
    {
        known.push((step, measure(step)));
    }
    if let (Some(under), Some(over)) = around(known, w)
        && under.1 == over.1
    {
        return under.1;
    }
    let lines = measure(w);
    // A few tell enough: the steps' and the last frames'.
    if known.len() > 32 {
        known.clear();
    }
    known.push((w, lines));
    lines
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
            s.background = Some(Background::Color(look::palette().control.fill));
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
/// column for it.
fn folder_under_name(tab: &Tab) -> bool {
    tab.is_starred() && !tab.showing_search()
}

fn list_row_h(tab: &Tab, layout: &Layout) -> f32 {
    if folder_under_name(tab) { layout.row_h.max(46.0) } else { layout.row_h }
}

/// The star column (its star 20 px before the row's end).
const STAR_W: f32 = 31.0;
/// The sort arrow beside its column's title, of the text color.
const SORT_ARROW: f32 = 0.16;
/// The column titles' row.
const HEADER_ROW_H: f32 = 24.0;
/// The list's margin at each side (rows start 8 px into the content).
const LIST_PAD_X: f32 = 8.0;
/// Above the first row and under the last (the listview's padding).
const LIST_PAD_TOP: f32 = 16.0;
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

/// The text scale and the font: what was measured of the text is of these,
/// and the settings may change both with the window open.
fn type_key() -> (u32, cosmic::iced::Font) {
    (cosmic::font::text_scale().to_bits(), cosmic::font::default())
}

/// About the width of `s` as body text: its characters' widths added up
/// (each shaped once), so a long listing finds its widest cell, and the
/// names that fit in one line, without shaping every text.
fn advance_w(s: &str) -> f32 {
    type Advances = (Option<(u32, cosmic::iced::Font)>, HashMap<char, f32>);
    thread_local! {
        static ADVANCES: std::cell::RefCell<Advances> = std::cell::RefCell::new((None, HashMap::new()));
    }
    ADVANCES.with_borrow_mut(|(of, known)| {
        if *of != Some(type_key()) {
            *of = Some(type_key());
            known.clear();
        }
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
    (tab.rev, place as u8, cols.visible_bits(), sort.by as u8, type_key()).hash(&mut h);
    let key = h.finish();
    tab.recheck("the columns' widths", key, |h| {
        for &i in &tab.visible {
            for &col in &shown {
                tab.items.get(i).and_then(|item| cell_text(tab, item, i, col)).hash(h);
            }
        }
    });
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
    let input = look::field(input).padding([RENAME_PAD, 6.0]);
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

fn tree_prefix<'a>(tab: &'a Tab, item: &'a Item, depth: u16, interactive: bool) -> Element<'a, Message> {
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
            widget::button::custom(icon)
                .width(DISCLOSURE_W)
                .height(DISCLOSURE_W)
                .padding(0)
                .class(lume_ui::flat_class(0.0, lume_ui::tokens::RADIUS_CTL))
                .on_press_maybe(path.map(Message::ToggleExpand))
                .into()
        } else {
            // `center` sets the size too: Fill here took the whole row's
            // spare width and pushed a closing folder's icon far right.
            widget::container(icon).center(DISCLOSURE_W).into()
        }
    } else {
        widget::Space::new().width(DISCLOSURE_W).height(DISCLOSURE_W).into()
    };
    if depth == 0 {
        disclosure
    } else {
        widget::row::with_capacity(2)
            .push(widget::Space::new().width(f32::from(depth) * TREE_INDENT_W))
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

fn tree_placeholder_row<'a>(label: &'a str, depth: u16, row_h: f32) -> Element<'a, Message> {
    let space = theme::spacing();
    let indent = f32::from(depth) * TREE_INDENT_W + DISCLOSURE_W + f32::from(space.space_s);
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
    idx: usize,
    row_h: f32,
) -> Element<'a, Message> {
    let item = &tab.items[idx];
    let icon = crate::icons::item(item, layout.list_icon, layout.list_icon_draw, scale, &item.icon_handle_list, true);
    let row = widget::row::with_capacity(10)
        .push(after_prefix(tree_prefix(tab, item, tab.item_depth(idx), false), icon))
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

/// The part of the content to build around the viewport, from one offset to
/// another (none past the ends of the content): some scrolling goes by before
/// more has to be. `content_h` as laid out, the insets included.
fn built_part(tab: &Tab, content_h: f32) -> (f32, f32) {
    // Not measured yet: a tall window's.
    let vh = if tab.viewport_h > 0.0 { tab.viewport_h } else { 1400.0 };
    let pad = 1.2 * crate::marquee::ScrollFilter::band(vh);
    // The scroll may be stale, past the end.
    let y = tab.scroll_y.clamp(0.0, (content_h - vh).max(0.0));
    let (top, end) = (y - pad, y + vh + pad);
    (
        if top <= 0.0 { f32::NEG_INFINITY } else { top },
        if end >= content_h { f32::INFINITY } else { end },
    )
}

/// What an item is under in the listing's widgets (`virtual_list::placed`),
/// wherever it goes: a sort, a filter or a zoom moves it.
fn item_key(item: &Item, what: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match item.path_opt() {
        Some(path) => path.as_os_str().hash(&mut h),
        None => item.name.hash(&mut h),
    }
    what.hash(&mut h);
    h.finish()
}

fn head_key(label: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    ("group", label).hash(&mut h);
    h.finish()
}

/// The list's rows, and the part of the content they fill: only those around
/// the viewport are built, and the one being renamed (its field has the
/// keyboard and the text typed).
#[allow(clippy::too_many_arguments)]
fn list<'a>(
    tab: &'a Tab,
    starred: &Starred,
    layout: &Layout,
    content_w: f32,
    scale: f32,
    cols: Columns,
    top_inset: f32,
    locked: bool,
) -> (Element<'a, Message>, (f32, f32)) {
    let row_h = list_row_h(tab, layout);
    let now = std::time::Instant::now();
    let look = ListLook { tab, starred, layout, scale, cols, place: place_of(tab), locked, row_h, now };
    let at = rows(tab, layout, content_w);
    let mut children = Vec::new();
    let mut put = |key: u64, y: f32, element: Element<'a, Message>| {
        let child = Placed { key, x: LIST_PAD_X, y: top_inset + y, width: None, element };
        children.push(child);
    };
    // Where the headers before `pos` start (they end at the row).
    let heads_at = |pos: usize| {
        let first = tab.groups.partition_point(|h| h.at < pos);
        tab.groups[first..].iter().take_while(move |h| h.at == pos)
    };
    let (content_h, part);
    if tab.tree_moving() {
        // Rows on their way in or out: each at the height it has now, from
        // the first one down.
        let mut y = LIST_PAD_TOP;
        let mut entries: Vec<(f32, f32, ListEntry<'a>)> = Vec::with_capacity(tab.visible.len());
        let mut add = |h: f32, entry: ListEntry<'a>| {
            entries.push((y, h, entry));
            y += h;
        };
        for (pos, &i) in tab.visible.iter().enumerate() {
            heads_at(pos).for_each(|head| add(GROUP_HEADER_H, ListEntry::Head(&head.label)));
            let item = &tab.items[i];
            let path = item.path_opt();
            let tween = path.filter(|_| tab.item_depth(i) > 0).and_then(|p| tab.expand_tween(p));
            add(tween.map_or(row_h, |t| row_h * t.reveal.value(now)), ListEntry::Item(pos));
            if !look.tree() || !item.metadata.is_dir() {
                continue;
            }
            let Some(path) = path else { continue };
            if let Some(label) = tab.folder_placeholder(path) {
                add(row_h, ListEntry::Placeholder(i, label));
            } else if let Some(branch) = tab.collapsing_for(path).filter(|b| !b.tween.done(now)) {
                // A branch whose time is up is never drawn, even before the
                // next frame drops it.
                let p = branch.tween.value(now);
                match &branch.content {
                    crate::tab::CollapsingContent::Rows(indices) => {
                        for &i in indices.iter().filter(|&&i| i < tab.items.len()) {
                            add(row_h * p, ListEntry::Closing(i, p));
                        }
                    }
                    crate::tab::CollapsingContent::Empty { depth } => add(row_h * p, ListEntry::ClosingEmpty(i, *depth, p)),
                }
            }
        }
        content_h = y + list_pad_bottom();
        part = built_part(tab, top_inset + content_h);
        for (y, h, entry) in entries {
            let (top, end) = (top_inset + y, top_inset + y + h);
            let renamed = matches!(entry, ListEntry::Item(pos) if look.renames(pos));
            if renamed || (end >= part.0 && top <= part.1) {
                let (key, element) = look.entry(entry);
                put(key, y, element);
            }
        }
    } else {
        content_h = at.height();
        part = built_part(tab, top_inset + content_h);
        let range = if tab.visible.is_empty() {
            0..0
        } else {
            // And the next: its group's header may be in the part already.
            at.at(part.0 - top_inset)..(at.at(part.1 - top_inset) + 2).min(tab.visible.len())
        };
        let extras = tab.placeholders();
        let renamed = look.renamed().filter(|pos| !range.contains(pos));
        for pos in range.chain(renamed) {
            let y = at.top(pos);
            let heads = heads_at(pos).count() as f32;
            for (k, head) in heads_at(pos).enumerate() {
                let (key, element) = look.entry(ListEntry::Head(&head.label));
                put(key, y - (heads - k as f32) * GROUP_HEADER_H, element);
            }
            let (key, element) = look.entry(ListEntry::Item(pos));
            put(key, y, element);
            if extras.binary_search(&pos).is_ok()
                && let Some(label) = tab.item_at(pos).and_then(Item::path_opt).and_then(|p| tab.folder_placeholder(p))
            {
                let (key, element) = look.entry(ListEntry::Placeholder(tab.visible[pos], label));
                put(key, y + row_h, element);
            }
        }
    }
    (placed(top_inset + content_h, children), part)
}

/// What the list has a row for.
enum ListEntry<'a> {
    Head(&'a str),
    /// The item at a position.
    Item(usize),
    /// The "Loading…" or "Empty" of the open folder at an index of `items`.
    Placeholder(usize, &'static str),
    /// A row of a folder closing, how much of it is left.
    Closing(usize, f32),
    /// The same for its "Empty", with its depth.
    ClosingEmpty(usize, u16, f32),
}

/// What the list's rows are built with.
struct ListLook<'a, 's> {
    tab: &'a Tab,
    starred: &'s Starred,
    layout: &'s Layout,
    scale: f32,
    cols: Columns,
    place: Place,
    locked: bool,
    row_h: f32,
    now: std::time::Instant,
}

impl<'a> ListLook<'a, '_> {
    fn tree(&self) -> bool {
        self.tab.use_tree()
    }

    fn renames(&self, pos: usize) -> bool {
        let rename = self.tab.rename.as_ref();
        rename.is_some_and(|r| self.tab.item_at(pos).and_then(Item::path_opt) == Some(&r.from))
    }

    /// Where the item being renamed is.
    fn renamed(&self) -> Option<usize> {
        renamed_pos(self.tab)
    }

    fn entry(&self, entry: ListEntry<'a>) -> (u64, Element<'a, Message>) {
        let (tab, row_h) = (self.tab, self.row_h);
        match entry {
            ListEntry::Head(label) => (head_key(label), group_header(label)),
            ListEntry::Item(pos) => (item_key(&tab.items[tab.visible[pos]], "row"), self.item(pos)),
            ListEntry::Placeholder(i, label) => {
                let depth = tab.item_depth(i).saturating_add(1);
                (item_key(&tab.items[i], "placeholder"), tree_placeholder_row(label, depth, row_h))
            }
            ListEntry::Closing(i, p) => {
                let row = collapsing_item_row(tab, self.layout, self.scale, self.cols, i, row_h);
                let row = list_anim::clip_reveal(row, row_h * p, row_h, -(1.0 - p) * crate::anim::EXPAND_SLIDE);
                (item_key(&tab.items[i], "closing"), crate::motion::fade_rise(row, p, 0.0))
            }
            ListEntry::ClosingEmpty(i, depth, p) => {
                let row = tree_placeholder_row("Empty", depth, row_h);
                (item_key(&tab.items[i], "closing"), list_anim::clip_reveal(row, row_h * p, row_h, 0.0))
            }
        }
    }

    fn item(&self, pos: usize) -> Element<'a, Message> {
        let Self { tab, starred, layout, scale, cols, place, locked, row_h, now } = *self;
        // The first row on screen: the cascade counts from it.
        let first_row = (tab.scroll_y / row_h.max(1.0)) as usize;
        let is_trash = !tab.is_starred() && tab.location.is_trash();
        let i = tab.visible[pos];
        let item = &tab.items[i];
        let selected = tab.selected.contains(&pos);
        let renaming = tab.rename.as_ref().filter(|r| item.path_opt() == Some(&r.from));
        let name: Element<'a, Message> = if let Some(rename) = renaming {
            rename_input(rename)
        } else if folder_under_name(tab) {
            let mut col = widget::column::with_capacity(2)
                .push(Item::list_display_name(item.display_name.as_str()))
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
            true,
        );
        let row = widget::row::with_capacity(10)
            .push(if self.tree() { after_prefix(tree_prefix(tab, item, tab.item_depth(i), true), icon) } else { icon })
            .push(name);
        let row = push_column_cells(row, tab, item, i, cols, place, true)
            .push(star_cell(item, starred, is_trash))
            .align_y(Alignment::Center);
        let button = widget::button::custom(row)
            .width(Length::Fill)
            .height(row_h - layout.row_gap)
            .padding([0.0, ROW_PAD_X])
            .class(item_class(selected, ROW_RADIUS))
            .on_press_maybe(renaming.is_none().then_some(Message::Click(crate::tab::key(item).into_owned())));
        let button = crate::motion::item_highlight(button, (tab.id, tab.scan_gen), selected, locked, ROW_RADIUS);
        // The gap between rows (Nautilus's border-spacing) is half above
        // and half below each row, inside its pitch.
        let button = widget::container(button).height(row_h).padding([layout.row_gap / 2.0, 0.0]);
        let mut entry: Element<'a, Message> = cosmic_files::mouse_area::MouseArea::new(button)
            .on_right_press(move |point| Message::ContextItem(crate::tab::key(item).into_owned(), point))
            .on_right_press_window_position()
            .into();
        if let Some(tween) = item.path_opt().and_then(|p| tab.expand_tween(p)) {
            let p = tween.reveal.value(now);
            entry = list_anim::clip_reveal(entry, row_h * p, row_h, -(1.0 - p) * crate::anim::EXPAND_SLIDE);
            entry = crate::motion::fade_rise(entry, tween.fade.value(now), 0.0);
        }
        if let Some((opacity, rise)) =
            pos.checked_sub(first_row).and_then(|k| tab.motion.cascade_at(k, now))
        {
            entry = crate::motion::fade_rise(entry, opacity, rise);
        }
        entry
    }
}

/// Where the item being renamed is in the listing.
fn renamed_pos(tab: &Tab) -> Option<usize> {
    let from = tab.rename.as_ref()?.from.as_os_str();
    let is = |i: &usize| tab.items.get(*i).and_then(Item::path_opt).is_some_and(|p| p.as_os_str() == from);
    tab.visible.iter().position(is)
}

/// The grid's cells, each on its own, and the part of the content they fill:
/// only the rows around the viewport are built, and the one with the name
/// being edited.
#[allow(clippy::too_many_arguments)]
fn grid<'a>(
    tab: &'a Tab,
    starred: &Starred,
    layout: &Layout,
    content_w: f32,
    scale: f32,
    top_inset: f32,
    locked: bool,
) -> (Element<'a, Message>, (f32, f32)) {
    let (columns, column_w) = grid_metrics(layout, content_w);
    let cell_w = layout.grid_cell_w();
    // Centered in whole pixels, as GTK allocates.
    let beside = ((column_w - cell_w) / 2.0).floor().max(0.0);
    let at = self::rows(tab, layout, content_w);
    let is_trash = !tab.is_starred() && tab.location.is_trash();
    let clock = std::time::Instant::now();
    let first_row = at.at(tab.scroll_y);
    let content_h = top_inset + at.height();
    let part = built_part(tab, content_h);
    let starts = tab.grid_row_starts(columns);
    let range = if at.count() == 0 {
        0..0
    } else {
        // And the next: its group's header may be in the part already.
        at.at(part.0 - top_inset)..(at.at(part.1 - top_inset) + 2).min(at.count())
    };
    let row_of = |pos: usize| starts.partition_point(|&s| s <= pos).saturating_sub(1);
    let renamed = renamed_pos(tab).map(row_of).filter(|r| !range.contains(r));
    let mut children = Vec::new();
    for r in range.chain(renamed) {
        let (first, end) = (starts[r], starts[r + 1]);
        let y = top_inset + at.top(r);
        let heads = &tab.groups[tab.groups.partition_point(|h| h.at < first)..];
        let heads = &heads[..heads.partition_point(|h| h.at <= first)];
        for (k, head) in heads.iter().enumerate() {
            let y = y - (heads.len() - k) as f32 * GROUP_HEADER_H;
            let (key, element) = (head_key(&head.label), group_header(&head.label));
            children.push(Placed { key, x: GRID_PAD, y, width: None, element });
        }
        let cell_h = grid_row_h(tab, &at, &starts, r);
        let moving = r.checked_sub(first_row).and_then(|k| tab.motion.cascade_at(k, clock));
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
            let icon = grid_icon(item, layout.grid_icon, layout.grid_icon_draw, scale, is_starred, true);
            let cell = widget::column::with_capacity(2)
                .push(icon)
                .push(name)
                .spacing(GRID_CELL_PAD - crate::icons::MARGIN)
                .align_x(Alignment::Center)
                .width(Length::Fill);
            // A field takes some of what is under a name, and then of the gap
            // under the row: the next one stays where it is.
            let (below, past) = match renaming {
                Some(_) => {
                    let room = cell_h - layout.grid_icon_draw - 2.0 * GRID_CELL_PAD - rename_h();
                    let least = GRID_CELL_PAD - FIELD_SPARE;
                    (room.clamp(least, GRID_CELL_PAD), (least - room).clamp(0.0, GRID_GAP))
                }
                None => (GRID_CELL_PAD, 0.0),
            };
            // As wide as its icon asks and as tall as its name, at the top
            // middle of its column.
            let button = widget::button::custom(cell)
                .width(cell_w)
                .padding([GRID_CELL_PAD - crate::icons::MARGIN, GRID_CELL_PAD, below, GRID_CELL_PAD])
                .class(item_class(selected, GRID_RADIUS))
                .on_press_maybe(renaming.is_none().then_some(Message::Click(crate::tab::key(item).into_owned())));
            let button = crate::motion::item_highlight(button, (tab.id, tab.scan_gen), selected, locked, GRID_RADIUS);
            let cell = cosmic_files::mouse_area::MouseArea::new(button)
                .on_right_press(move |point| Message::ContextItem(crate::tab::key(item).into_owned(), point))
                .on_right_press_window_position();
            let mut cell: Element<'a, Message> = widget::container(cell).width(cell_w).height(cell_h + past).into();
            if let Some((opacity, rise)) = moving {
                cell = crate::motion::fade_rise(cell, opacity, rise);
            }
            children.push(Placed {
                key: item_key(item, "cell"),
                x: GRID_PAD + c as f32 * (column_w + GRID_GAP) + beside,
                y,
                width: Some(cell_w),
                element: cell,
            });
        }
    }
    (placed(content_h, children), part)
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

/// Above the first row of the scrolled content, `rows`' own pads aside: the
/// toolbar and, in the list, its header.
pub fn rows_inset(view: View, top_inset: f32) -> f32 {
    match view {
        View::List => top_inset + HEADER_ROW_H,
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
            let list_inset = top_inset + HEADER_ROW_H;
            let row_h = list_row_h(tab, layout);
            let half_gap = layout.row_gap / 2.0;
            let x0 = LIST_PAD_X;
            let x1 = (content_w - LIST_PAD_X).max(x0 + 1.0);
            if rx1 <= x0 || rx0 >= x1 {
                return hit;
            }
            let at = rows(tab, layout, content_w);
            for pos in at.at(ry0 - list_inset)..at.at(ry1 - list_inset) + 1 {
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

/// The items a pane `h` high shows when scrolled to `y`, and where they are in
/// the scrolled content.
#[cfg(test)]
pub fn shown_rects(
    tab: &Tab,
    layout: &Layout,
    content_w: f32,
    top_inset: f32,
    y: f32,
    h: f32,
) -> Vec<(usize, cosmic::iced::Rectangle)> {
    let geo = Geometry::new(tab, *layout, content_w, top_inset, Columns::default());
    (0..tab.visible.len())
        .filter_map(|pos| Some((pos, geo.rect(pos)?)))
        .filter(|(_, r)| r.y + r.height > y && r.y < y + h)
        .collect()
}

/// Where the items are, for a drag (in the scrolled content, as
/// `marquee::Marquee` sees it): asked only when a drag starts and when one
/// moves over the pane, so the rows are measured once per view, lazily.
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
                    y: self.top_inset + HEADER_ROW_H + at.top(pos) + half_gap,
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
            View::List => self.rows().at(p.y - self.top_inset - HEADER_ROW_H),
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
    let cols = sized_columns(tab, prefs.columns_of(tab), tab.sort);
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
    let list_inset = top_inset + HEADER_ROW_H;
    let (body, built) = match tab.view {
        View::List => list(tab, starred, layout, content_w, scale, cols, list_inset, locked),
        View::Grid => grid(tab, starred, layout, content_w, scale, top_inset, locked),
    };
    let tab_id = tab.id;
    let scroll = lume_ui::shell::fast_wheel::fast_wheel(body)
        .id(listing_id())
        .locked(locked)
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
    .built(Some(built))
    // Before the scrollable has the wheel.
    .on_zoom(ctrl.then_some(|delta, at, scroll_y| Message::ZoomWheel(delta, Some((at, scroll_y)))))
    .on_pinch((!locked).then_some(Message::ZoomPinch))
    .parked(&tab.parked);
    // Drags out and drops in: not in a file chooser (no window given).
    let wrapped: Element<'a, Message> = match window {
        Some(window) => {
            let geo = std::rc::Rc::new(Geometry::new(tab, *layout, content_w, top_inset, cols));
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
            // The new look has nothing of the toolbar over the folder.
            let fade_h = list_inset + if look::nevoa() { 8.0 } else { 34.0 };
            let hold = (top_inset + HEADER_ROW_H * 0.65) / fade_h;
            let col_hdr = widget::container(list_header(tab.sort, cols, place_of(tab)))
                .padding([top_inset, 0.0, 0.0, 0.0])
                .width(Length::Fill);
            cosmic::iced::widget::stack![area, tahoe_top_fade(fade_h, hold), col_hdr]
                .width(Length::Fill)
                .height(Length::Fill)
                .clip(true)
                .into()
        }
        View::Grid => {
            // 84 px for single-tab (top_inset = 52 + 32 = 84), matching lume-settings Tahoe Suave.
            let fade_h = if look::nevoa() { 0.0 } else { top_inset + 32.0 };
            let hold = ((top_inset - 16.0).max(0.0) / fade_h.max(1.0)).max(0.42);
            cosmic::iced::widget::stack![area, tahoe_top_fade(fade_h, hold)]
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
    widget::motion(shown).opacity(opacity).scale(scale).into()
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
            row = row.push(
                widget::button::custom(widget::icon::from_name("media-eject-symbolic").size(14))
                    .padding(4)
                    .class(lume_ui::flat_class(0.0, 6.0))
                    .on_press(Message::Unmount(*key, item.clone())),
            );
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
                row = row.push(
                    widget::button::custom(widget::icon::from_name("media-eject-symbolic").size(14))
                        .padding(4)
                        .class(lume_ui::flat_class(0.0, 6.0))
                        .on_press(Message::Unmount(*key, item.clone())),
                );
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

/// The breadcrumb: one flat button per folder from home (or /) down to the
/// current one, the current one in bold. Recents and Trash: their name.
pub fn breadcrumb<'a>(location: &Location, compact: bool) -> Element<'a, Message> {
    let ancestors = location.ancestors();
    if ancestors.is_empty() {
        let name = crate::tab::title_of(location);
        return lume_ui::text::emphasized(name, lume_ui::text::Style::Body).into();
    }
    let n = ancestors.len();
    let mut row = widget::row::with_capacity(n * 2).align_y(Alignment::Center).spacing(2);
    for (k, (loc, name)) in ancestors.into_iter().rev().enumerate() {
        let last = k + 1 == n;
        if k > 0 {
            row = row.push(dim_text("/"));
        }
        let label = if last {
            lume_ui::text::emphasized(name, lume_ui::text::Style::Body)
        } else {
            lume_ui::text::body(name)
        };
        let pad: [u16; 2] = if compact { [2, 6] } else { [5, 10] };
        row = row.push(
            widget::button::custom(label)
                .padding(pad)
                .class(lume_ui::flat_class(if last && !compact { 0.06 } else { 0.0 }, lume_ui::tokens::RADIUS_CTL))
                .on_press(Message::Go(loc)),
        );
    }
    lume_ui::scroll::strip(row).into()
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
pub fn status_bar<'a>(tab: &'a Tab) -> Element<'a, Message> {
    // Other Locations is not a folder: its disks and servers are not counted.
    let count = if tab.is_other_locations() && !tab.showing_search() {
        String::new()
    } else {
        count_text(tab.visible.len(), tab.selected.len(), tab.free)
    };
    let crumb: Element<'a, Message> = if tab.is_starred() || tab.is_other_locations() {
        lume_ui::text::emphasized(tab.title.as_str(), lume_ui::text::Style::Body).into()
    } else {
        breadcrumb(&tab.location, true)
    };
    widget::container(
        widget::row::with_capacity(2)
            .push(widget::container(crumb).width(Length::Fill))
            .push(lume_ui::text::subheadline(count).class(cosmic::style::Text::Custom(crate::look::dim)))
            .align_y(Alignment::Center)
            .spacing(12),
    )
    .padding(if look::nevoa() { [0.0, 16.0, 0.0, 10.0] } else { [3.0, 10.0, 3.0, 10.0] })
    .height(if look::nevoa() { Length::Fixed(status_h()) } else { Length::Shrink })
    .align_y(Alignment::Center)
    .width(Length::Fill)
    .into()
}

/// What is selected, as Nautilus words it in its floating bar.
fn selection_text(tab: &Tab) -> Option<String> {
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
    let mut text = String::new();
    if folders > 0 {
        text += &if one { format!("“{first}” selected") } else { format!("{folders} folder{} selected", s(folders)) };
        if let Some(n) = inside {
            let of = if folders == 1 { "" } else { "a total of " };
            text += &format!(" (containing {of}{n} item{})", s(n));
        }
    }
    if files > 0 {
        text += &if one {
            format!("“{first}” selected")
        } else if folders > 0 {
            format!(", {files} other item{} selected", s(files))
        } else {
            format!("{files} items selected")
        };
        if let Some(bytes) = bytes {
            text += &format!(" ({})", crate::units::size(bytes));
        }
    }
    Some(text)
}

/// Nautilus's floating bar: what is selected, over the view's bottom right.
/// Not while a name is written, which it could cover.
pub fn selection_bar<'a>(tab: &'a Tab) -> Option<Element<'a, Message>> {
    if tab.rename.is_some() {
        return None;
    }
    let text = lume_ui::text::body(selection_text(tab)?)
        .wrapping(text::Wrapping::None)
        .ellipsize(text::Ellipsize::Middle(text::EllipsizeHeightLimit::Lines(1)));
    let bar = widget::container(text)
        .height(SELECTION_H)
        .padding([0.0, 11.0, 1.0, 11.0])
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
    Some(
        widget::container(bar)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::End)
            .align_y(Alignment::End)
            .padding([4.0, 5.0, SELECTION_BELOW, 4.0])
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
        assert!(!folder_under_name(&tab));
        assert_eq!(list_row_h(&tab, &layout), layout.row_h);
        let starred = Tab::new_starred(2, View::List);
        assert!(!Columns::default().shown(place_of(&starred)).contains(&Column::Location));
        assert!(folder_under_name(&starred));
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
    fn one_item_is_not_items() {
        assert_eq!([0, 1, 2].map(|n| count_text(n, 0, None)), ["0 items", "1 item", "2 items"]);
        assert_eq!(count_text(1, 1, None), "1 of 1 selected");
        assert_eq!(count_text(1, 0, Some(596)), "1 item, 596 bytes available");
    }

    #[test]
    fn names_are_measured_at_the_steps_around_and_where_they_differ() {
        let mut known = Vec::new();
        let measured = std::cell::Cell::new(0);
        // Two lines up to 130 px, one from there on.
        let measure = |w: f32| {
            measured.set(measured.get() + 1);
            if w < 130.0 { 2 } else { 1 }
        };
        let label = |px: f32| Layout::cell_w(px) - 2.0 * GRID_CELL_PAD;
        for px in [48.0, 50.0, 52.0, 54.0, 56.0] {
            assert_eq!(lines_at(&mut known, label(px), measure), 2);
        }
        assert_eq!(measured.get(), 2);
        for px in 48..=256 {
            let w = label(px as f32);
            assert_eq!(lines_at(&mut known, w, measure), if w < 130.0 { 2 } else { 1 }, "{px}");
        }
    }

    #[test]
    fn the_status_bar_is_as_far_from_the_edge_with_a_large_text() {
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
    fn a_zoom_measures_the_names_as_each_frame_would_and_the_type_starts_over() {
        let names = ["a", "A longer name of a file.txt", "Relatório de Preparação de Servidores e Configuração (1).pdf"];
        let mut lines = NameLines::default();
        let mut agree = |rev: u64| {
            let mut all = Vec::new();
            for tenths in (480..=2560).step_by(37) {
                let w = Layout::cell_w(tenths as f32 / 10.0) - 2.0 * GRID_CELL_PAD;
                let each: Vec<u8> = names.iter().map(|n| name_lines(n, w)).collect();
                assert_eq!(lines.at(rev, || names.into_iter(), w), each, "at {w}");
                all.push(each);
            }
            all
        };
        let _turn = crate::icons::PACE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let normal = agree(1);
        // The text grows with the window open, the listing the same.
        let was = cosmic::font::text_scale();
        cosmic::font::set_text_scale(1.6 * was);
        let large = agree(1);
        cosmic::font::set_text_scale(was);
        assert_ne!(normal, large);
        assert_eq!(agree(1), normal);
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
        assert!(selection_bar(&tab).is_some());
        let from = tab.selected_paths().remove(0);
        tab.rename = Some(Rename { from, text: "f".into(), id: widget::Id::unique(), opened: std::time::Instant::now() });
        assert!(selection_bar(&tab).is_none());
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

}
