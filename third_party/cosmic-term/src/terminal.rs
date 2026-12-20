use alacritty_terminal::{
    Term,
    event::{Event, EventListener, Notify, OnResize, WindowSize},
    event_loop::{EventLoop, Msg, Notifier},
    grid::Dimensions,
    index::{Boundary, Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionType},
    sync::FairMutex,
    term::{
        Config, TermDamage, TermMode,
        cell::Flags,
        color::{self, Colors},
        search::RegexSearch,
        viewport_to_point,
    },
    tty::{self, Options},
    vte::ansi::{Color, CursorShape, NamedColor, Rgb},
};
use cosmic::{
    iced::{advanced::graphics::text::font_system, mouse::ScrollDelta},
    widget::{pane_grid, segmented_button},
};
use cosmic_text::{
    Attrs, AttrsList, Buffer, BufferLine, CacheKeyFlags, Family, LineEnding, Shaping, Weight, Wrap,
};
use indexmap::IndexSet;
use std::{
    borrow::Cow,
    collections::HashMap,
    fs, io, mem,
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::Instant,
};
use tokio::sync::mpsc;

pub use alacritty_terminal::grid::Scroll as TerminalScroll;

use crate::{
    config::{ColorSchemeKind, Config as AppConfig, ProfileId},
    menu::MenuState,
    mouse_reporter::MouseReporter,
};

/// Minimum contrast between a fixed cursor color and the cell's background.
/// Duplicated from alacritty
pub const MIN_CURSOR_CONTRAST: f64 = 1.5;

/// Maximum number of linewraps followed outside of the viewport during search highlighting.
/// Duplicated from you guessed it.
/// A regex expression can start or end outside the visible screen. Therefore, without this constant, some regular expressions would not match at the top and bottom.
pub const MAX_SEARCH_LINES: usize = 100;

/// https://github.com/alacritty/alacritty/blob/4a7728bf7fac06a35f27f6c4f31e0d9214e5152b/alacritty/src/config/ui_config.rs#L36-L39
fn url_regex_search() -> RegexSearch {
    let url_regex = "(ipfs:|ipns:|magnet:|mailto:|gemini://|gopher://|https://|http://|news:|file:|git://|ssh:|ftp://)\
                         [^\u{0000}-\u{001F}\u{007F}-\u{009F}<>\"\\s{-}\\^⟨⟩`]+";
    RegexSearch::new(url_regex).unwrap()
}

/// Process-wide lazily compiled URL regex shared by all terminal tabs.
///
/// The URL pattern is constant, while `RegexSearch::new` compiles four
/// hybrid DFAs and caches that would otherwise be duplicated in every tab.
fn shared_url_regex_search() -> &'static Mutex<RegexSearch> {
    static URL_REGEX_SEARCH: OnceLock<Mutex<RegexSearch>> = OnceLock::new();
    URL_REGEX_SEARCH.get_or_init(|| Mutex::new(url_regex_search()))
}

#[derive(Clone, Copy, Debug)]
pub struct Size {
    pub width: u32,
    pub height: u32,
    pub cell_width: f32,
    pub cell_height: f32,
}

impl Dimensions for Size {
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }

    fn screen_lines(&self) -> usize {
        ((self.height as f32) / self.cell_height).floor() as usize
    }

    fn columns(&self) -> usize {
        ((self.width as f32) / self.cell_width).floor() as usize
    }
}

impl From<Size> for WindowSize {
    fn from(size: Size) -> Self {
        Self {
            num_lines: size.screen_lines() as u16,
            num_cols: size.columns() as u16,
            cell_width: size.cell_width as u16,
            cell_height: size.cell_height as u16,
        }
    }
}

#[derive(Clone)]
pub struct EventProxy(
    pane_grid::Pane,
    segmented_button::Entity,
    mpsc::UnboundedSender<(pane_grid::Pane, segmented_button::Entity, Event)>,
);

impl EventListener for EventProxy {
    fn send_event(&self, event: Event) {
        //TODO: handle error
        let _ = self.2.send((self.0, self.1, event));
    }
}

fn as_bright(mut color: Color) -> Color {
    if let Color::Named(named) = color {
        color = Color::Named(named.to_bright());
    }
    color
}

fn as_dim(mut color: Color) -> Color {
    if let Color::Named(named) = color {
        color = Color::Named(named.to_dim());
    }
    color
}

pub static WINDOW_BG_COLOR: AtomicU32 = AtomicU32::new(0xFF000000);

fn convert_color(colors: &Colors, color: Color) -> cosmic_text::Color {
    let rgb = match color {
        Color::Named(named_color) => match colors[named_color] {
            Some(rgb) => rgb,
            None => {
                if named_color == NamedColor::Background {
                    // Allow using an unset background
                    return cosmic_text::Color(WINDOW_BG_COLOR.load(Ordering::SeqCst));
                } else {
                    log::warn!("missing named color {:?}", named_color);
                    Rgb::default()
                }
            }
        },
        Color::Spec(rgb) => rgb,
        Color::Indexed(index) => {
            if let Some(rgb) = colors[index as usize] {
                rgb
            } else {
                log::warn!("missing indexed color {}", index);
                Rgb::default()
            }
        }
    };
    cosmic_text::Color::rgb(rgb.r, rgb.g, rgb.b)
}

type TabModel = segmented_button::Model<segmented_button::SingleSelect>;

pub struct TerminalPaneGrid {
    pub panes: pane_grid::State<TabModel>,
    pub panes_created: usize,
    focus: pane_grid::Pane,
}

impl TerminalPaneGrid {
    pub fn new(model: TabModel) -> Self {
        let (panes, pane) = pane_grid::State::new(model);
        let mut terminal_ids = HashMap::new();
        terminal_ids.insert(pane, cosmic::widget::Id::unique());

        Self {
            panes,
            panes_created: 1,
            focus: pane,
        }
    }
    pub fn active(&self) -> Option<&TabModel> {
        self.panes.get(self.focus)
    }
    pub fn active_mut(&mut self) -> Option<&mut TabModel> {
        self.panes.get_mut(self.focus)
    }
    pub fn set_focus(&mut self, pane: pane_grid::Pane) {
        self.focus = pane;
        self.update_terminal_focus();
    }
    pub fn focused(&self) -> pane_grid::Pane {
        self.focus
    }

    pub fn update_terminal_focus(&self) {
        for (pane, tab_model) in self.panes.panes.iter() {
            let entity = tab_model.active();
            if let Some(terminal) = tab_model.data::<Mutex<Terminal>>(entity) {
                let mut terminal = terminal.lock().unwrap();
                terminal.set_focused(self.focus == *pane);
                terminal.update();
            }
        }
    }
    pub fn unfocus_all_terminals(&self) {
        for tab_model in self.panes.panes.values() {
            let entity = tab_model.active();
            if let Some(terminal) = tab_model.data::<Mutex<Terminal>>(entity) {
                let mut terminal = terminal.lock().unwrap();
                terminal.set_focused(false);
                terminal.update();
            }
        }
    }
}

/// lume: the focused block cursor, drawn over its cell by the widget: the
/// colors COSMIC Terminal would give the cell, and what the cell holds.
#[derive(Debug, Clone)]
pub struct CursorCell {
    pub fg: cosmic_text::Color,
    pub bg: cosmic_text::Color,
    pub text: String,
    pub weight: Weight,
    pub wide: bool,
}

#[derive(Debug, PartialEq, Eq, Hash, Clone)]
pub struct Metadata {
    pub bg: cosmic_text::Color,
    pub underline_color: cosmic_text::Color,
    pub flags: Flags,
}

impl Metadata {
    fn new(bg: cosmic_text::Color, underline_color: cosmic_text::Color) -> Self {
        let flags = Flags::empty();
        Self {
            bg,
            underline_color,
            flags,
        }
    }

    fn with_underline_color(self, underline_color: cosmic_text::Color) -> Self {
        Self {
            underline_color,
            ..self
        }
    }

    fn with_flags(self, flags: Flags) -> Self {
        Self { flags, ..self }
    }
}

fn initial_terminal_size(
    initial_size: Option<(u32, u32)>,
    cell_width: f32,
    cell_height: f32,
) -> Size {
    let min_width = cell_width.ceil().max(1.0) as u32;
    let min_height = cell_height.ceil().max(1.0) as u32;
    let (width, height) = match initial_size {
        Some((w, h)) if w >= min_width && h >= min_height => (w, h),
        _ => (
            (80.0 * cell_width).ceil() as u32,
            (24.0 * cell_height).ceil() as u32,
        ),
    };
    Size {
        width,
        height,
        cell_width,
        cell_height,
    }
}

fn scroll_term_if_needed<T: EventListener>(term: &mut Term<T>, scroll: TerminalScroll) -> bool {
    let old_offset = term.grid().display_offset();
    // Avoid emitting a spurious MouseCursorDirty wakeup when already at the
    // bottom (e.g. input_scroll on every keystroke) or on a zero delta.
    if (matches!(scroll, TerminalScroll::Bottom) && old_offset == 0)
        || matches!(scroll, TerminalScroll::Delta(0))
    {
        return false;
    }
    term.scroll_display(scroll);
    term.grid().display_offset() != old_offset
}

/// Maximum number of distinct cell metadata entries retained across
/// incremental updates before forcing a clean rebuild so long-lived truecolor
/// sessions cannot grow `metadata_set` without bound.
const METADATA_SET_MAX: usize = 2048;

/// Snapshot of the viewport state from the last `Terminal::update`, used to
/// shift already-shaped `BufferLine`s across scroll steps and skip untouched
/// rows on partial damage.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ViewportState {
    screen_lines: usize,
    columns: usize,
    history_size: usize,
    display_offset: usize,
    alt_screen: bool,
    is_focused: bool,
    cursor_overlay: bool,
    cursor_point: Point,
    cursor_shape: CursorShape,
    cursor_color: Option<Rgb>,
    selection_range: Option<alacritty_terminal::selection::SelectionRange>,
    selection_colors: Option<(cosmic_text::Color, cosmic_text::Color)>,
    active_regex_match: Option<alacritty_terminal::term::search::Match>,
    active_hyperlink_id: Option<String>,
}

struct RowBuildContext<'a> {
    colors: &'a Colors,
    default_attrs: &'a Attrs<'static>,
    default_fg: cosmic_text::Color,
    default_bg: cosmic_text::Color,
    default_meta_idx: usize,
    bold_font_weight: Weight,
    dim_font_weight: Weight,
    use_bright_bold: bool,
    is_focused: bool,
    cursor_overlay: bool,
    cursor_shape: CursorShape,
    selection_range: Option<alacritty_terminal::selection::SelectionRange>,
    selection_colors: Option<(cosmic_text::Color, cosmic_text::Color)>,
    active_regex_match: Option<&'a alacritty_terminal::term::search::Match>,
    active_hyperlink_id: Option<&'a str>,
}

#[allow(clippy::too_many_arguments)]
fn build_viewport_row<T>(
    term: &Term<T>,
    ctx: &RowBuildContext<'_>,
    metadata_set: &mut IndexSet<Metadata>,
    grid_line: Line,
    columns: usize,
    text: &mut String,
    attrs_list: &mut AttrsList,
    cursor_cell: &mut Option<CursorCell>,
) {
    // LEFT-TO-RIGHT ISOLATE character.
    // Added to the beginning of lines to force the shaper to treat detected
    // RTL lines as LTR while still rendering RTL text properly.
    const LRI: char = '\u{2066}';

    text.clear();
    text.push(LRI);
    attrs_list.clear_spans();

    let grid = term.grid();
    let row = &grid[grid_line];
    let default_attrs = ctx.default_attrs;

    // Coalesce consecutive cells with identical non-default attributes into a
    // single RangeMap span instead of inserting per cell.
    let mut run_start: usize = 0;
    let mut run_attrs: Option<Attrs<'static>> = None;

    let flush_span = |attrs_list: &mut AttrsList,
                      run_attrs: &mut Option<Attrs<'static>>,
                      run_start: usize,
                      end: usize| {
        if let Some(attrs) = run_attrs.take() {
            attrs_list.add_span(run_start..end, &attrs);
        }
    };

    for col in 0..columns {
        let column = Column(col);
        let cell = &row[column];

        if cell.flags.contains(Flags::WIDE_CHAR_SPACER) {
            // Skip wide spacers (cells after wide characters)
            continue;
        }

        let start = text.len();
        // Tab skip/stop is handled by alacritty_terminal
        text.push(match cell.c {
            '\t' => ' ',
            c => c,
        });
        if let Some(zerowidth) = cell.zerowidth() {
            for &c in zerowidth {
                text.push(c);
            }
        }

        let point = Point::new(grid_line, column);

        let is_cursor = point == grid.cursor.point
            && ctx.cursor_shape == CursorShape::Block
            && ctx.is_focused;
        let is_selected = ctx
            .selection_range
            .is_some_and(|range| range.contains(point));
        let is_active_regex = ctx
            .active_regex_match
            .is_some_and(|m| m.contains(&point));
        let is_active_hyperlink = if let Some(active_id) = ctx.active_hyperlink_id {
            let mut matches_active = cell
                .hyperlink()
                .is_some_and(|link| link.id() == active_id);
            if !matches_active
                && cell
                    .flags
                    .intersects(Flags::WIDE_CHAR_SPACER | Flags::LEADING_WIDE_CHAR_SPACER)
                && col > 0
            {
                matches_active = row[Column(col - 1)]
                    .hyperlink()
                    .is_some_and(|link| link.id() == active_id);
            }
            matches_active
        } else {
            false
        };

        // Fast path for plain default cells (most cells on screen).
        if !is_cursor
            && !is_selected
            && !is_active_regex
            && !is_active_hyperlink
            && cell.flags.is_empty()
            && cell.fg == Color::Named(NamedColor::Foreground)
            && cell.bg == Color::Named(NamedColor::Background)
            && cell.underline_color().is_none()
        {
            flush_span(attrs_list, &mut run_attrs, run_start, start);
            continue;
        }

        let cell_fg = if cell.flags.contains(Flags::DIM) {
            as_dim(cell.fg)
        } else if ctx.use_bright_bold && cell.flags.contains(Flags::BOLD) {
            as_bright(cell.fg)
        } else {
            cell.fg
        };

        let (mut fg, mut bg) = if cell.flags.contains(Flags::INVERSE) {
            (
                convert_color(ctx.colors, cell.bg),
                convert_color(ctx.colors, cell_fg),
            )
        } else {
            (
                convert_color(ctx.colors, cell_fg),
                convert_color(ctx.colors, cell.bg),
            )
        };

        if cell.flags.contains(Flags::HIDDEN) {
            fg = bg;
        }

        // Change color if cursor
        if is_cursor {
            let cell_colors = (fg, bg);
            // Use specific cursor color if requested
            if term.colors()[NamedColor::Cursor].is_some() {
                fg = bg;
                bg = convert_color(term.colors(), Color::Named(NamedColor::Cursor));
            } else if ctx.colors[NamedColor::Cursor].is_some() {
                // Use specific theme cursor color if exists
                fg = bg;
                bg = convert_color(ctx.colors, Color::Named(NamedColor::Cursor));
            } else {
                mem::swap(&mut fg, &mut bg);
            }
            let fg_rgb = Rgb {
                r: fg.r(),
                g: fg.g(),
                b: fg.b(),
            };
            let bg_rgb = Rgb {
                r: bg.r(),
                g: bg.g(),
                b: bg.b(),
            };
            let contrast = fg_rgb.contrast(bg_rgb);
            if contrast < MIN_CURSOR_CONTRAST {
                fg = convert_color(ctx.colors, Color::Named(NamedColor::Background));
                bg = convert_color(ctx.colors, Color::Named(NamedColor::Foreground));
            }
            if ctx.cursor_overlay {
                let weight = if cell.flags.contains(Flags::BOLD) {
                    ctx.bold_font_weight
                } else if cell.flags.contains(Flags::DIM) {
                    ctx.dim_font_weight
                } else {
                    ctx.default_attrs.weight
                };
                *cursor_cell = Some(CursorCell {
                    fg,
                    bg,
                    text: text[start..].to_string(),
                    weight,
                    wide: cell.flags.contains(Flags::WIDE_CHAR),
                });
                (fg, bg) = cell_colors;
            }
        }

        // Change color if selected
        if is_selected {
            //TODO: better handling of selection
            match ctx.selection_colors {
                Some((selection_fg, selection_bg)) => (fg, bg) = (selection_fg, selection_bg),
                None => mem::swap(&mut fg, &mut bg),
            }
        }

        let underline_color = cell
            .underline_color()
            .map(|c| convert_color(ctx.colors, c))
            .unwrap_or(fg);

        let mut flags = cell.flags;
        if is_active_regex || is_active_hyperlink {
            flags |= Flags::UNDERLINE;
        }

        let meta_idx =
            if bg == ctx.default_bg && underline_color == ctx.default_fg && flags.is_empty() {
                ctx.default_meta_idx
            } else {
                let metadata = Metadata::new(bg, fg)
                    .with_flags(flags)
                    .with_underline_color(underline_color);
                metadata_set.insert_full(metadata).0
            };

        let mut attrs = default_attrs.clone().color(fg).metadata(meta_idx);

        //TODO: more flags
        if cell.flags.contains(Flags::BOLD) {
            attrs = attrs.weight(ctx.bold_font_weight);
        } else if cell.flags.contains(Flags::DIM) {
            // if DIM and !BOLD
            attrs = attrs.weight(ctx.dim_font_weight);
        }
        if cell.flags.contains(Flags::ITALIC) {
            //TODO: automatically use fake italic
            attrs = attrs.cache_key_flags(CacheKeyFlags::FAKE_ITALIC);
        }

        if attrs == *default_attrs {
            flush_span(attrs_list, &mut run_attrs, run_start, start);
        } else if run_attrs.as_ref() != Some(&attrs) {
            flush_span(attrs_list, &mut run_attrs, run_start, start);
            run_start = start;
            run_attrs = Some(attrs);
        }
    }

    flush_span(attrs_list, &mut run_attrs, run_start, text.len());
}

struct SyncParams<'a> {
    colors: &'a Colors,
    default_attrs: &'a mut Attrs<'static>,
    metadata_set: &'a mut IndexSet<Metadata>,
    metadata_reset_needed: &'a mut bool,
    last_viewport: &'a mut Option<ViewportState>,
    bold_font_weight: Weight,
    dim_font_weight: Weight,
    use_bright_bold: bool,
    is_focused: bool,
    cursor_overlay: bool,
    selection_colors: Option<(cosmic_text::Color, cosmic_text::Color)>,
    active_regex_match: Option<&'a alacritty_terminal::term::search::Match>,
    active_hyperlink_id: Option<&'a str>,
}

type RegexViewportKey = (usize, usize, usize, usize, bool);

fn collect_visible_url_matches<T>(
    term: &Term<T>,
    url_regex_search: &mut RegexSearch,
    out: &mut Vec<alacritty_terminal::term::search::Match>,
) {
    out.clear();
    let mut regex_matches: Vec<_> =
        visible_regex_match_iter(term, url_regex_search).collect();
    out.extend(regex_matches.drain(..).flat_map(|rm| -> Vec<_> {
        HintPostProcessor::new(term, url_regex_search, rm).collect()
    }));
}

fn refresh_regex_matches_if_needed<T>(
    term: &Term<T>,
    regex_matches: &mut Vec<alacritty_terminal::term::search::Match>,
    dirty: &AtomicBool,
    cached_viewport: &mut Option<RegexViewportKey>,
    scan: impl FnOnce(&Term<T>, &mut Vec<alacritty_terminal::term::search::Match>),
) -> bool {
    let grid = term.grid();
    let viewport = (
        grid.screen_lines(),
        grid.columns(),
        grid.history_size(),
        grid.display_offset(),
        term.mode().contains(TermMode::ALT_SCREEN),
    );
    if dirty.swap(false, Ordering::Relaxed) || *cached_viewport != Some(viewport) {
        scan(term, regex_matches);
        *cached_viewport = Some(viewport);
        true
    } else {
        false
    }
}

struct SyncResult {
    cursor_cell: Option<CursorCell>,
    rows_replaced: usize,
    text_changed: bool,
}

/// Synchronize the visible terminal viewport into `buffer`, rotating reused
/// `BufferLine`s on scroll and skipping untouched lines on partial damage.
fn sync_term_to_buffer<T: EventListener>(
    term: &mut Term<T>,
    buffer: &mut Buffer,
    params: SyncParams<'_>,
) -> SyncResult {
    let default_bg = convert_color(params.colors, Color::Named(NamedColor::Background));
    let default_fg = convert_color(params.colors, Color::Named(NamedColor::Foreground));
    let default_meta_idx = params.default_attrs.metadata;
    let default_meta = Metadata::new(default_bg, default_fg);

    let reset_metadata = *params.metadata_reset_needed
        || params.metadata_set.len() > METADATA_SET_MAX
        || params.metadata_set.get_index(default_meta_idx) != Some(&default_meta);

    if reset_metadata {
        params.metadata_set.clear();
        let (idx, _) = params.metadata_set.insert_full(default_meta);
        *params.default_attrs = params
            .default_attrs
            .clone()
            .color(default_fg)
            .metadata(idx);
        buffer.lines.clear();
        buffer.set_redraw(true);
        *params.last_viewport = None;
        *params.metadata_reset_needed = false;
    }

    let screen_lines = term.grid().screen_lines();
    let columns = term.grid().columns();
    let history_size = term.grid().history_size();
    let display_offset = term.grid().display_offset();
    let alt_screen = term.mode().contains(TermMode::ALT_SCREEN);
    let cursor_point = term.grid().cursor.point;
    let cursor_shape = term.renderable_content().cursor.shape;
    let cursor_color = term.colors()[NamedColor::Cursor];
    let selection_range = term.selection.as_ref().and_then(|s| s.to_range(term));

    let partial_rows = match term.damage() {
        TermDamage::Full => None,
        TermDamage::Partial(damage_lines) => {
            let mut rows = vec![false; screen_lines];
            for d in damage_lines {
                if d.line < screen_lines {
                    rows[d.line] = true;
                }
            }
            Some(rows)
        }
    };
    term.reset_damage();

    let new_state = ViewportState {
        screen_lines,
        columns,
        history_size,
        display_offset,
        alt_screen,
        is_focused: params.is_focused,
        cursor_overlay: params.cursor_overlay,
        cursor_point,
        cursor_shape,
        cursor_color,
        selection_range,
        selection_colors: params.selection_colors,
        active_regex_match: params.active_regex_match.cloned(),
        active_hyperlink_id: params.active_hyperlink_id.map(str::to_owned),
    };

    let ctx = RowBuildContext {
        colors: params.colors,
        default_attrs: params.default_attrs,
        default_fg,
        default_bg,
        default_meta_idx: params.default_attrs.metadata,
        bold_font_weight: params.bold_font_weight,
        dim_font_weight: params.dim_font_weight,
        use_bright_bold: params.use_bright_bold,
        is_focused: params.is_focused,
        cursor_overlay: params.cursor_overlay,
        cursor_shape,
        selection_range,
        selection_colors: params.selection_colors,
        active_regex_match: params.active_regex_match,
        active_hyperlink_id: params.active_hyperlink_id,
    };

    let mut text = String::with_capacity(columns + 16);
    let mut attrs_list = AttrsList::new(params.default_attrs);
    let mut cursor_cell = None;
    let mut rows_replaced = 0usize;
    let mut text_changed = reset_metadata
        || params.last_viewport.as_ref().is_none_or(|prev| {
            prev.screen_lines != screen_lines
                || prev.columns != columns
                || prev.history_size != history_size
                || prev.display_offset != display_offset
                || prev.alt_screen != alt_screen
        });

    let can_partial = if let (Some(prev), Some(mut damaged_rows)) =
        (params.last_viewport.as_ref(), partial_rows)
    {
        if !reset_metadata
            && buffer.lines.len() == screen_lines
            && prev.screen_lines == screen_lines
            && prev.columns == columns
            && prev.history_size == new_state.history_size
            && prev.display_offset == new_state.display_offset
            && prev.alt_screen == new_state.alt_screen
            && prev.selection_range == new_state.selection_range
            && prev.selection_colors == new_state.selection_colors
            && prev.active_regex_match == new_state.active_regex_match
            && prev.active_hyperlink_id == new_state.active_hyperlink_id
            && prev.cursor_overlay == new_state.cursor_overlay
            && prev.cursor_color == new_state.cursor_color
        {
            if let Ok(row) =
                usize::try_from(prev.cursor_point.line.0 as isize + prev.display_offset as isize)
                && row < screen_lines
            {
                damaged_rows[row] = true;
            }
            if let Ok(row) = usize::try_from(
                new_state.cursor_point.line.0 as isize + new_state.display_offset as isize,
            ) && row < screen_lines
            {
                damaged_rows[row] = true;
            }
            Some(damaged_rows)
        } else {
            None
        }
    } else {
        None
    };

    if let Some(damaged_rows) = can_partial {
        for (row_i, &damaged) in damaged_rows.iter().enumerate() {
            if !damaged {
                continue;
            }
            let grid_line = Line(row_i as i32 - display_offset as i32);
            build_viewport_row(
                term,
                &ctx,
                params.metadata_set,
                grid_line,
                columns,
                &mut text,
                &mut attrs_list,
                &mut cursor_cell,
            );
            let line = &mut buffer.lines[row_i];
            let row_text_changed = line.text() != text.as_str();
            if row_text_changed
                || line.ending() != LineEnding::default()
                || line.attrs_list() != &attrs_list
            {
                line.set_text(&text, LineEnding::default(), attrs_list.clone());
                buffer.set_redraw(true);
                rows_replaced += 1;
                if row_text_changed {
                    text_changed = true;
                }
            }
        }
    } else {
        // Rotate existing BufferLines when the viewport scrolled so unchanged
        // lines stay at their new row indices with their shaping intact.
        if !reset_metadata
            && let Some(prev) = params.last_viewport.as_ref()
            && buffer.lines.len() == screen_lines
            && prev.screen_lines == screen_lines
            && prev.columns == columns
            && prev.alt_screen == new_state.alt_screen
        {
            let prev_top = prev.history_size as isize - prev.display_offset as isize;
            let new_top = new_state.history_size as isize - new_state.display_offset as isize;
            let shift = new_top - prev_top;
            if shift != 0 && shift.unsigned_abs() < screen_lines {
                if shift > 0 {
                    buffer.lines.rotate_left(shift as usize);
                } else {
                    buffer.lines.rotate_right((-shift) as usize);
                }
                buffer.set_redraw(true);
            }
        }

        while buffer.lines.len() < screen_lines {
            buffer.lines.push(BufferLine::new(
                "",
                LineEnding::default(),
                AttrsList::new(params.default_attrs),
                Shaping::Advanced,
            ));
            buffer.set_redraw(true);
            text_changed = true;
        }
        if buffer.lines.len() != screen_lines {
            buffer.lines.truncate(screen_lines);
            buffer.set_redraw(true);
            text_changed = true;
        }

        for row_i in 0..screen_lines {
            let grid_line = Line(row_i as i32 - display_offset as i32);
            build_viewport_row(
                term,
                &ctx,
                params.metadata_set,
                grid_line,
                columns,
                &mut text,
                &mut attrs_list,
                &mut cursor_cell,
            );
            let line = &mut buffer.lines[row_i];
            let row_text_changed = line.text() != text.as_str();
            if row_text_changed
                || line.ending() != LineEnding::default()
                || line.attrs_list() != &attrs_list
            {
                line.set_text(&text, LineEnding::default(), attrs_list.clone());
                buffer.set_redraw(true);
                rows_replaced += 1;
                if row_text_changed {
                    text_changed = true;
                }
            }
        }
    }

    *params.last_viewport = Some(new_state);
    SyncResult {
        cursor_cell,
        rows_replaced,
        text_changed,
    }
}

pub struct Terminal {
    pub context_menu: Option<MenuState>,
    pub metadata_set: IndexSet<Metadata>,
    pub needs_update: bool,
    pub profile_id_opt: Option<ProfileId>,
    pub tab_title_override: Option<String>,
    pub term: Arc<FairMutex<Term<EventProxy>>>,
    pub regex_matches: Vec<alacritty_terminal::term::search::Match>,
    pub active_regex_match: Option<alacritty_terminal::term::search::Match>,
    pub active_hyperlink_id: Option<String>,
    /// lume: the focused block cursor is drawn by the widget over the text
    /// (so it can fade) instead of being baked into its cell's colors.
    pub cursor_overlay: bool,
    /// lume: with `cursor_overlay`, what the block cursor shows, from the
    /// last update.
    pub cursor_cell: Option<CursorCell>,
    /// lume: the selected cells' (foreground, background); None swaps the
    /// cells' own colors, as COSMIC Terminal does.
    pub selection_colors: Option<(cosmic_text::Color, cosmic_text::Color)>,
    bold_font_weight: Weight,
    buffer: Arc<Buffer>,
    is_focused: bool,
    colors: Colors,
    default_attrs: Attrs<'static>,
    dim_font_weight: Weight,
    mouse_reporter: MouseReporter,
    notifier: Notifier,
    search_regex_opt: Option<RegexSearch>,
    search_value: String,
    shell_pid: Option<u32>,
    size: Size,
    use_bright_bold: bool,
    zoom_adj: i8,
    last_viewport: Option<ViewportState>,
    metadata_reset_needed: bool,
    regex_matches_dirty: AtomicBool,
    regex_matches_viewport: Option<RegexViewportKey>,
}

impl Terminal {
    //TODO: error handling
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        pane: pane_grid::Pane,
        entity: segmented_button::Entity,
        event_tx: mpsc::UnboundedSender<(pane_grid::Pane, segmented_button::Entity, Event)>,
        config: Config,
        options: Options,
        app_config: &AppConfig,
        colors: Colors,
        profile_id_opt: Option<ProfileId>,
        tab_title_override: Option<String>,
    ) -> Result<Self, io::Error> {
        Self::new_with_size(
            pane,
            entity,
            event_tx,
            config,
            options,
            app_config,
            colors,
            profile_id_opt,
            tab_title_override,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_size(
        pane: pane_grid::Pane,
        entity: segmented_button::Entity,
        event_tx: mpsc::UnboundedSender<(pane_grid::Pane, segmented_button::Entity, Event)>,
        config: Config,
        options: Options,
        app_config: &AppConfig,
        colors: Colors,
        profile_id_opt: Option<ProfileId>,
        tab_title_override: Option<String>,
        initial_size: Option<(u32, u32)>,
    ) -> Result<Self, io::Error> {
        let font_stretch = app_config.typed_font_stretch();
        let font_weight = app_config.font_weight;
        let dim_font_weight = app_config.dim_font_weight;
        let bold_font_weight = app_config.bold_font_weight;
        let use_bright_bold = app_config.use_bright_bold;

        let metrics = app_config.metrics(0);

        let default_bg = convert_color(&colors, Color::Named(NamedColor::Background));
        let default_fg = convert_color(&colors, Color::Named(NamedColor::Foreground));

        let mut metadata_set = IndexSet::new();
        let default_metada = Metadata::new(default_bg, default_fg);
        let (default_metada_idx, _) = metadata_set.insert_full(default_metada);

        //TODO: set color to default fg
        let default_attrs = Attrs::new()
            .family(Family::Monospace)
            .weight(Weight(font_weight))
            .stretch(font_stretch)
            .color(default_fg)
            .metadata(default_metada_idx);

        let mut buffer = Buffer::new_empty(metrics);

        let (cell_width, cell_height) = {
            let mut font_system = font_system().write().unwrap();
            let font_system = font_system.raw();
            buffer.set_wrap(Wrap::None);

            // Use size of space to determine cell size
            buffer.set_text(" ", &default_attrs, Shaping::Advanced, None);
            let layout = buffer.line_layout(font_system, 0).unwrap();
            let w = layout[0].w;
            buffer.set_monospace_width(Some(w));
            (w, metrics.line_height)
        };

        let size = initial_terminal_size(initial_size, cell_width, cell_height);
        buffer.set_size(Some(size.width as f32), Some(size.height as f32));
        let event_proxy = EventProxy(pane, entity, event_tx);
        let term = Arc::new(FairMutex::new(Term::new(
            config,
            &size,
            event_proxy.clone(),
        )));

        let window_id = 0;
        let pty = tty::new(&options, size.into(), window_id)?;
        #[cfg(not(windows))]
        let shell_pid = Some(pty.child().id());
        #[cfg(windows)]
        let shell_pid = pty.child_watcher().pid().map(|pid| pid.get());

        let pty_event_loop =
            EventLoop::new(term.clone(), event_proxy, pty, options.drain_on_exit, false)?;
        let notifier = Notifier(pty_event_loop.channel());
        let _pty_join_handle = pty_event_loop.spawn();

        Ok(Self {
            active_regex_match: None,
            active_hyperlink_id: None,
            regex_matches: Vec::new(),
            bold_font_weight: Weight(bold_font_weight),
            buffer: Arc::new(buffer),
            colors,
            context_menu: None,
            default_attrs,
            dim_font_weight: Weight(dim_font_weight),
            metadata_set,
            mouse_reporter: Default::default(),
            needs_update: true,
            notifier,
            profile_id_opt,
            search_regex_opt: None,
            search_value: String::new(),
            shell_pid,
            size,
            tab_title_override,
            term,
            use_bright_bold,
            zoom_adj: Default::default(),
            is_focused: true,
            cursor_overlay: false,
            cursor_cell: None,
            selection_colors: None,
            last_viewport: None,
            metadata_reset_needed: false,
            regex_matches_dirty: AtomicBool::new(true),
            regex_matches_viewport: None,
        })
    }

    pub fn buffer_weak(&self) -> Weak<Buffer> {
        Arc::downgrade(&self.buffer)
    }

    /// Get the internal [`Buffer`]
    pub fn with_buffer<F: FnOnce(&Buffer) -> T, T>(&self, f: F) -> T {
        f(&self.buffer)
    }

    /// Get the internal [`Buffer`], mutably
    pub fn with_buffer_mut<F: FnOnce(&mut Buffer) -> T, T>(&mut self, f: F) -> T {
        f(Arc::make_mut(&mut self.buffer))
    }

    pub fn colors(&self) -> &Colors {
        &self.colors
    }

    pub fn effective_color(&self, index: usize) -> Rgb {
        if index == NamedColor::Background as usize {
            self.colors[index].unwrap_or_else(|| {
                // Allow using an unset background
                let [r, g, b, _] =
                    cosmic_text::Color(WINDOW_BG_COLOR.load(Ordering::SeqCst)).as_rgba();
                Rgb { r, g, b }
            })
        } else {
            self.colors[index].unwrap_or_default()
        }
    }

    pub fn default_attrs(&self) -> &Attrs<'static> {
        &self.default_attrs
    }

    pub fn size(&self) -> Size {
        self.size
    }

    pub fn zoom_adj(&self) -> i8 {
        self.zoom_adj
    }

    pub fn set_zoom_adj(&mut self, value: i8) {
        self.zoom_adj = value;
    }

    fn set_focused(&mut self, is_focused: bool) {
        let focus_changed = self.is_focused != is_focused;
        self.is_focused = is_focused;

        if focus_changed {
            let report_focus = self.term.lock().mode().contains(TermMode::FOCUS_IN_OUT);
            if report_focus {
                const FOCUS_IN: &[u8] = b"\x1b[I";
                const FOCUS_OUT: &[u8] = b"\x1b[O";

                let input = if is_focused { FOCUS_IN } else { FOCUS_OUT };
                self.input_no_scroll(input);
            }
        }
    }

    pub fn redraw(&self) -> bool {
        self.buffer.redraw()
    }

    pub fn set_redraw(&mut self, redraw: bool) {
        self.with_buffer_mut(|buffer| buffer.set_redraw(redraw));
    }

    pub fn input_no_scroll<I: Into<Cow<'static, [u8]>>>(&self, input: I) {
        self.notifier.notify(input);
    }

    pub fn working_directory(&self) -> Option<PathBuf> {
        #[cfg(target_os = "linux")]
        {
            let shell_pid = self.shell_pid?;
            fs::read_link(format!("/proc/{shell_pid}/cwd")).ok()
        }

        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    pub fn input_scroll<I: Into<Cow<'static, [u8]>>>(&self, input: I) {
        self.input_no_scroll(input);
        self.scroll(TerminalScroll::Bottom);
    }

    pub fn paste(&self, value: String) {
        // This code is ported from alacritty
        let bracketed_paste = {
            let term = self.term.lock();
            term.mode().contains(TermMode::BRACKETED_PASTE)
        };
        if bracketed_paste {
            self.input_no_scroll(&b"\x1b[200~"[..]);
            self.input_no_scroll(value.replace('\x1b', "").into_bytes());
            self.input_scroll(&b"\x1b[201~"[..]);
        } else {
            // In non-bracketed (ie: normal) mode, terminal applications cannot distinguish
            // pasted data from keystrokes.
            // In theory, we should construct the keystrokes needed to produce the data we are
            // pasting... since that's neither practical nor sensible (and probably an impossible
            // task to solve in a general way), we'll just replace line breaks (windows and unix
            // style) with a single carriage return (\r, which is what the Enter key produces).
            self.input_scroll(value.replace("\r\n", "\r").replace('\n', "\r").into_bytes());
        }
    }

    pub fn resize(&mut self, width: u32, height: u32) {
        if width != self.size.width || height != self.size.height {
            let instant = Instant::now();

            // Clamp dimensions to ensure at least 1 row and 1 column,
            // preventing index-out-of-bounds panics in alacritty_terminal.
            let min_width = self.size.cell_width.ceil() as u32;
            let min_height = self.size.cell_height.ceil() as u32;
            self.size.width = width.max(min_width);
            self.size.height = height.max(min_height);

            self.notifier.on_resize(self.size.into());
            self.term.lock().resize(self.size);

            self.with_buffer_mut(|buffer| {
                buffer.set_size(Some(width as f32), Some(height as f32));
            });

            self.needs_update = true;
            self.regex_matches_dirty.store(true, Ordering::Relaxed);

            log::debug!("resize {:?}", instant.elapsed());
        }
    }

    pub fn scroll(&self, scroll: TerminalScroll) {
        let changed = {
            let mut term = self.term.lock();
            scroll_term_if_needed(&mut term, scroll)
        };
        if changed {
            self.regex_matches_dirty.store(true, Ordering::Relaxed);
        }
    }

    pub fn scroll_to(&self, ratio: f32) {
        let mut term = self.term.lock();
        let grid = term.grid();
        let total = grid.history_size() + grid.screen_lines();
        let old_display_offset = grid.display_offset() as i32;
        let new_display_offset =
            ((total as f32) * (1.0 - ratio)) as i32 - grid.screen_lines() as i32;
        term.scroll_display(TerminalScroll::Delta(
            new_display_offset - old_display_offset,
        ));
        self.regex_matches_dirty.store(true, Ordering::Relaxed);
    }

    pub fn scrollbar(&self) -> Option<(f32, f32)> {
        let term = self.term.lock();
        let grid = term.grid();
        if grid.history_size() > 0 {
            let total = grid.history_size() + grid.screen_lines();
            let start = total - grid.display_offset() - grid.screen_lines();
            let end = total - grid.display_offset();
            Some((
                (start as f32) / (total as f32),
                (end as f32) / (total as f32),
            ))
        } else {
            None
        }
    }

    pub fn search(&mut self, value: &str, forwards: bool) {
        //TODO: set max lines, run in thread?
        {
            let mut term = self.term.lock();

            if self.search_value != value {
                match RegexSearch::new(value) {
                    Ok(search_regex) => {
                        self.search_regex_opt = Some(search_regex);
                        self.search_value = value.to_string();
                        term.selection = None;
                    }
                    Err(err) => {
                        log::warn!("failed to parse regex {:?}: {}", value, err);
                        return;
                    }
                }
            }

            let Some(search_regex) = &mut self.search_regex_opt else {
                return;
            };

            // Determine search origin
            let grid = term.grid();
            let search_origin = match term
                .selection
                .as_ref()
                .and_then(|selection| selection.to_range(&term))
            {
                Some(range) => {
                    //TODO: determine correct search_origin, along with side below
                    if forwards {
                        range.end.add(grid, Boundary::Grid, 1)
                    } else {
                        range.start.sub(grid, Boundary::Grid, 1)
                    }
                }
                None => {
                    if forwards {
                        Point::new(Line(-(grid.history_size() as i32)), Column(0))
                    } else {
                        Point::new(
                            Line(grid.screen_lines() as i32 - 1),
                            Column(grid.columns() - 1),
                        )
                    }
                }
            };

            // Find next search match
            if let Some(search_match) = term.search_next(
                search_regex,
                search_origin,
                if forwards {
                    Direction::Right
                } else {
                    Direction::Left
                },
                //TODO: determine correct side, along with search_origin above
                if forwards { Side::Left } else { Side::Right },
                None,
            ) {
                // Scroll to match
                if forwards {
                    term.scroll_to_point(*search_match.end());
                } else {
                    term.scroll_to_point(*search_match.start());
                }

                // Set selection to match
                let mut selection =
                    Selection::new(SelectionType::Simple, *search_match.start(), Side::Left);
                selection.update(*search_match.end(), Side::Right);
                term.selection = Some(selection);
            }
        }

        self.update();
    }

    /// Drop compiled search DFAs when the find bar closes or is cleared.
    pub fn clear_search(&mut self) {
        self.search_regex_opt = None;
        self.search_value.clear();
        self.search_value.shrink_to_fit();
    }

    pub fn select_all(&mut self) {
        {
            let mut term = self.term.lock();
            let grid = term.grid();
            let start = Point::new(Line(-(grid.history_size() as i32)), Column(0));
            let mut end_line = grid.bottommost_line();
            while end_line.0 > 0 {
                if !grid[end_line].is_clear() {
                    break;
                }
                end_line.0 -= 1;
            }
            let end = Point::new(end_line, Column(grid.columns() - 1));
            let mut selection = Selection::new(SelectionType::Lines, start, Side::Left);
            selection.update(end, Side::Right);
            term.selection = Some(selection);
        }
        self.update();
    }

    pub fn set_config(
        &mut self,
        config: &AppConfig,
        color_scheme_kind: ColorSchemeKind,
        themes: &HashMap<(String, ColorSchemeKind), Colors>,
    ) {
        let mut update_cell_size = false;
        let mut update = false;
        let zoom_adj = self.zoom_adj;
        if self.default_attrs.stretch != config.typed_font_stretch() {
            self.default_attrs = self
                .default_attrs
                .clone()
                .stretch(config.typed_font_stretch());
            update_cell_size = true;
        }

        if self.default_attrs.weight.0 != config.font_weight {
            self.default_attrs = self
                .default_attrs
                .clone()
                .weight(Weight(config.font_weight));
            update_cell_size = true;
        }

        if self.dim_font_weight.0 != config.dim_font_weight {
            self.dim_font_weight = Weight(config.dim_font_weight);
            update_cell_size = true;
        }

        if self.bold_font_weight.0 != config.bold_font_weight {
            self.bold_font_weight = Weight(config.bold_font_weight);
            update_cell_size = true;
        }

        if self.use_bright_bold != config.use_bright_bold {
            self.use_bright_bold = config.use_bright_bold;
            update_cell_size = true;
        }

        let metrics = config.metrics(zoom_adj);
        if metrics != self.buffer.metrics() {
            self.with_buffer_mut(|buffer| buffer.set_metrics(metrics));
            update_cell_size = true;
        }

        if let Some(colors) =
            themes.get(&config.syntax_theme(color_scheme_kind, self.profile_id_opt))
        {
            let mut changed = false;
            for i in 0..color::COUNT {
                if self.colors[i] != colors[i] {
                    self.colors[i] = colors[i];
                    changed = true;
                }
            }
            if changed {
                self.metadata_reset_needed = true;
                update = true;
            }
        }

        // NOTE: this is done on every set_config because the changed boolean above does not capture
        // WINDOW_BG changes
        let default_colors_updated = self.update_default_colors(config);

        if update_cell_size {
            self.update_cell_size();
        } else if update || default_colors_updated {
            self.update();
        }
    }

    pub fn update_default_colors(&mut self, config: &AppConfig) -> bool {
        let default_bg = convert_color(&self.colors, Color::Named(NamedColor::Background));
        let default_fg = convert_color(&self.colors, Color::Named(NamedColor::Foreground));

        let new_default_metadata = Metadata::new(default_bg, default_fg);
        let curr_metada_idx = self.default_attrs().metadata;

        let updated = new_default_metadata != self.metadata_set[curr_metada_idx];

        if updated {
            self.metadata_set.clear();
            let (default_metadata_idx, _) = self.metadata_set.insert_full(new_default_metadata);

            self.default_attrs = Attrs::new()
                .family(Family::Monospace)
                .weight(Weight(config.font_weight))
                .stretch(config.typed_font_stretch())
                .color(default_fg)
                .metadata(default_metadata_idx);
            self.metadata_reset_needed = true;
            self.last_viewport = None;
        }

        updated
    }

    pub fn update_cell_size(&mut self) {
        let default_attrs = self.default_attrs.clone();
        let (cell_width, cell_height) = {
            let mut font_system = font_system().write().unwrap();
            self.with_buffer_mut(|buffer| {
                buffer.set_wrap(Wrap::None);

                // Use size of space to determine cell size
                buffer.set_text(" ", &default_attrs, Shaping::Advanced, None);
                let layout = buffer.line_layout(font_system.raw(), 0).unwrap();
                let w = layout[0].w;
                buffer.set_monospace_width(Some(w));
                (w, buffer.metrics().line_height)
            })
        };

        let old_size = self.size;
        self.size = Size {
            width: 0,
            height: 0,
            cell_width,
            cell_height,
        };
        self.metadata_reset_needed = true;
        self.last_viewport = None;
        self.resize(old_size.width, old_size.height);

        self.update();
    }

    /// Populate `self.regex_matches` for the current viewport on demand.
    ///
    /// Runs the full-viewport URL regex only when links are actually queried
    /// (Ctrl+hover, Ctrl+click, or right-click) and reuses the result while
    /// the viewport and its text remain unchanged.
    pub fn ensure_regex_matches(&mut self) -> &[alacritty_terminal::term::search::Match] {
        let term = self.term.lock();
        refresh_regex_matches_if_needed(
            &term,
            &mut self.regex_matches,
            &self.regex_matches_dirty,
            &mut self.regex_matches_viewport,
            |term, out| {
                let mut regex = shared_url_regex_search().lock().unwrap();
                collect_visible_url_matches(term, &mut regex, out);
            },
        );
        &self.regex_matches
    }

    pub fn update(&mut self) -> bool {
        let instant = Instant::now();

        {
            let buffer = Arc::make_mut(&mut self.buffer);
            let sync = {
                let mut term = self.term.lock();

                sync_term_to_buffer(
                    &mut term,
                    buffer,
                    SyncParams {
                        colors: &self.colors,
                        default_attrs: &mut self.default_attrs,
                        metadata_set: &mut self.metadata_set,
                        metadata_reset_needed: &mut self.metadata_reset_needed,
                        last_viewport: &mut self.last_viewport,
                        bold_font_weight: self.bold_font_weight,
                        dim_font_weight: self.dim_font_weight,
                        use_bright_bold: self.use_bright_bold,
                        is_focused: self.is_focused,
                        cursor_overlay: self.cursor_overlay,
                        selection_colors: self.selection_colors,
                        active_regex_match: self.active_regex_match.as_ref(),
                        active_hyperlink_id: self.active_hyperlink_id.as_deref(),
                    },
                )
            };
            self.cursor_cell = sync.cursor_cell;
            if sync.text_changed {
                self.regex_matches_dirty.store(true, Ordering::Relaxed);
            }

            // Shape and trim shape run cache
            {
                let mut font_system = font_system().write().unwrap();
                buffer.shape_until_scroll(font_system.raw(), true);
                font_system.raw().shape_run_cache.trim(1024);
            }
        }

        log::debug!("buffer update {:?}", instant.elapsed());

        self.buffer.redraw()
    }

    pub fn viewport_to_point(&self, point: Point<usize>) -> Point {
        let term = self.term.lock();
        viewport_to_point(term.grid().display_offset(), point)
    }

    pub fn report_mouse(
        &mut self,
        event: cosmic::iced::Event,
        modifiers: &cosmic::iced::keyboard::Modifiers,
        x: u32,
        y: u32,
    ) {
        let term_lock = self.term.lock();
        let mode = term_lock.mode();

        #[allow(clippy::collapsible_else_if)]
        if mode.contains(TermMode::SGR_MOUSE) {
            if let Some(code) = self.mouse_reporter.sgr_mouse_code(event, modifiers, x, y) {
                self.input_no_scroll(code)
            }
        } else {
            if let Some(code) = self.mouse_reporter.normal_mouse_code(
                event,
                modifiers,
                mode.contains(TermMode::UTF8_MOUSE),
                x,
                y,
            ) {
                self.input_no_scroll(code)
            }
        }
    }

    pub fn scroll_mouse(
        &mut self,
        delta: ScrollDelta,
        modifiers: &cosmic::iced::keyboard::Modifiers,
        x: u32,
        y: u32,
    ) {
        let is_sgr = self.term.lock().mode().contains(TermMode::SGR_MOUSE);

        if is_sgr {
            let codes = self.mouse_reporter.sgr_mouse_wheel_scroll(
                self.size().cell_width,
                self.size().cell_height,
                delta,
                modifiers,
                x,
                y,
            );

            for code in codes {
                self.notifier.notify(code);
            }
        } else {
            self.scroll_as_arrows(delta);
        }
    }

    pub fn scroll_as_arrows(&mut self, delta: ScrollDelta) {
        let cell_width = self.size().cell_width;
        let cell_height = self.size().cell_height;
        let (_, lines_y) = self
            .mouse_reporter
            .accumulate_scroll(delta, cell_width, cell_height);
        let is_app_cursor = self.term.lock().mode().contains(TermMode::APP_CURSOR);
        let (up, down) = if is_app_cursor {
            (&b"\x1BOA"[..], &b"\x1BOB"[..])
        } else {
            (&b"\x1B[A"[..], &b"\x1B[B"[..])
        };
        const SCROLL_SPEED: u32 = 3;
        for _ in 0..(lines_y.unsigned_abs() * SCROLL_SPEED) {
            if lines_y > 0 {
                self.input_no_scroll(up)
            } else if lines_y < 0 {
                self.input_no_scroll(down)
            }
        }
    }
}
/// Iterate over all visible regex matches.
/// This includes the screen +- 100 lines (MAX_SEARCH_LINES).
/// display/hint.rs
pub fn visible_regex_match_iter<'a, T>(
    term: &'a Term<T>,
    regex: &'a mut RegexSearch,
) -> impl Iterator<Item = alacritty_terminal::term::search::Match> + 'a {
    let viewport_start = Line(-(term.grid().display_offset() as i32));
    let viewport_end = viewport_start + term.bottommost_line();
    let mut start = term.line_search_left(Point::new(viewport_start, Column(0)));
    let mut end = term.line_search_right(Point::new(viewport_end, Column(0)));
    start.line = start.line.max(viewport_start - MAX_SEARCH_LINES);
    end.line = end.line.min(viewport_end + MAX_SEARCH_LINES);

    alacritty_terminal::term::search::RegexIter::new(start, end, Direction::Right, term, regex)
        .skip_while(move |rm| rm.end().line < viewport_start)
        .take_while(move |rm| rm.start().line <= viewport_end)
}
/** Copy of <https://github.com/alacritty/alacritty/blob/4a7728bf7fac06a35f27f6c4f31e0d9214e5152b/alacritty/src/display/hint.rs#L433C1-L572C1> */
/// Iterator over all post-processed matches inside an existing hint match.
struct HintPostProcessor<'a, T> {
    /// Regex search DFAs.
    regex: &'a mut RegexSearch,

    /// Terminal reference.
    term: &'a Term<T>,

    /// Next hint match in the iterator.
    next_match: Option<alacritty_terminal::term::search::Match>,

    /// Start point for the next search.
    start: Point,

    /// End point for the hint match iterator.
    end: Point,
}

impl<'a, T> HintPostProcessor<'a, T> {
    /// Create a new iterator for an unprocessed match.
    fn new(
        term: &'a Term<T>,
        regex: &'a mut RegexSearch,
        regex_match: alacritty_terminal::term::search::Match,
    ) -> Self {
        let mut post_processor = Self {
            next_match: None,
            start: *regex_match.start(),
            end: *regex_match.end(),
            term,
            regex,
        };

        // Post-process the first hint match.
        post_processor.next_processed_match(regex_match);

        post_processor
    }

    /// Apply some hint post processing heuristics.
    ///
    /// This will check the end of the hint and make it shorter if certain characters are determined
    /// to be unlikely to be intentionally part of the hint.
    ///
    /// This is most useful for identifying URLs appropriately.
    fn hint_post_processing(
        &self,
        regex_match: &alacritty_terminal::term::search::Match,
    ) -> Option<alacritty_terminal::term::search::Match> {
        let mut iter = self.term.grid().iter_from(*regex_match.start());

        let mut c = iter.cell().c;

        // Truncate uneven number of brackets.
        let end = *regex_match.end();
        let mut open_parents = 0;
        let mut open_brackets = 0;
        loop {
            match c {
                '(' => open_parents += 1,
                '[' => open_brackets += 1,
                ')' => {
                    if open_parents == 0 {
                        alacritty_terminal::grid::BidirectionalIterator::prev(&mut iter);
                        break;
                    } else {
                        open_parents -= 1;
                    }
                }
                ']' => {
                    if open_brackets == 0 {
                        alacritty_terminal::grid::BidirectionalIterator::prev(&mut iter);
                        break;
                    } else {
                        open_brackets -= 1;
                    }
                }
                _ => (),
            }

            if iter.point() == end {
                break;
            }

            match iter.next() {
                Some(indexed) => c = indexed.cell.c,
                None => break,
            }
        }

        // Truncate trailing characters which are likely to be delimiters.
        let start = *regex_match.start();
        while iter.point() != start {
            if !matches!(c, '.' | ',' | ':' | ';' | '?' | '!' | '(' | '[' | '\'') {
                break;
            }

            match alacritty_terminal::grid::BidirectionalIterator::prev(&mut iter) {
                Some(indexed) => c = indexed.cell.c,
                None => break,
            }
        }

        if start > iter.point() {
            None
        } else {
            Some(start..=iter.point())
        }
    }

    /// Loop over submatches until a non-empty post-processed match is found.
    fn next_processed_match(&mut self, mut regex_match: alacritty_terminal::term::search::Match) {
        self.next_match = loop {
            if let Some(next_match) = self.hint_post_processing(&regex_match) {
                self.start = next_match.end().add(self.term, Boundary::Grid, 1);
                break Some(next_match);
            }

            self.start = regex_match.start().add(self.term, Boundary::Grid, 1);
            if self.start > self.end {
                return;
            }

            match self
                .term
                .regex_search_right(self.regex, self.start, self.end)
            {
                Some(rm) => regex_match = rm,
                None => return,
            }
        };
    }
}

impl<'a, T> Iterator for HintPostProcessor<'a, T> {
    type Item = alacritty_terminal::term::search::Match;

    fn next(&mut self) -> Option<Self::Item> {
        let next_match = self.next_match.take()?;

        if self.start <= self.end
            && let Some(rm) = self
                .term
                .regex_search_right(self.regex, self.start, self.end)
        {
            self.next_processed_match(rm);
        }

        Some(next_match)
    }
}

/// Evict stale shaped runs left in the global `ShapeRunCache` after closing a
/// terminal tab. Surviving tabs keep their shaped visible lines in `Buffer`, so
/// clearing the shared run cache drops multi-megabyte `Vec<ShapeGlyph>` heap
/// allocations from closed scrollback bursts without re-shaping unchanged rows.
fn clear_shape_run_cache(cache: &mut cosmic_text::ShapeRunCache) {
    // First trim advances `age` past all existing entries; the second drops
    // every entry whose age is now behind `self.age`.
    cache.trim(0);
    cache.trim(0);
}

fn trim_shape_run_cache_nonblocking() {
    for attempt in 0..3 {
        if let Ok(mut fs) = font_system().try_write() {
            clear_shape_run_cache(&mut fs.raw().shape_run_cache);
            return;
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

#[cfg(all(target_os = "linux", target_env = "gnu"))]
fn trim_heap_after_drop() {
    unsafe extern "C" {
        fn malloc_trim(pad: usize) -> std::ffi::c_int;
    }
    // SAFETY: `malloc_trim(0)` is thread-safe in glibc and only returns free
    // heap arena pages to the kernel.
    unsafe {
        let _ = malloc_trim(0);
    }
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
fn trim_heap_after_drop() {}

struct DeferredDrop {
    term: Arc<FairMutex<Term<EventProxy>>>,
    metadata_set: IndexSet<Metadata>,
    regex_matches: Vec<alacritty_terminal::term::search::Match>,
    search_regex_opt: Option<RegexSearch>,
    search_value: String,
    buffer: Arc<Buffer>,
}

/// Release scrollback rows and owned terminal buffers on the cleanup thread,
/// returning whether the closed tab had scrollback history.
fn release_deferred_drop(job: DeferredDrop) -> bool {
    let had_history = {
        let mut term = job.term.lock();
        let had = term.grid().history_size() > 0;
        // Release scrollback memory even if the PTY reader thread stays blocked
        // in `Pty::drop` waiting on a child process that ignores SIGHUP.
        term.set_options(Config {
            scrolling_history: 0,
            ..Default::default()
        });
        had
    };
    drop(job);
    had_history
}

/// Single lazy background worker that frees closed terminals' scrollback
/// buffers, flushes stale `ShapeRunCache` entries, and trims glibc arenas off
/// the UI thread so closing even a 100k-line tab never stalls a frame.
///
/// Spawned only on the first tab close (zero startup cost) and blocks in
/// `rx.recv()` between closes (zero idle wakeups).
fn deferred_drop_sender() -> Option<&'static std::sync::mpsc::Sender<DeferredDrop>> {
    static TX: OnceLock<Option<std::sync::mpsc::Sender<DeferredDrop>>> = OnceLock::new();
    TX.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<DeferredDrop>();
        let spawn_res = std::thread::Builder::new()
            .name("term-drop".to_string())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut had_history = release_deferred_drop(first);
                    // Coalesce burst tab closes so shape-cache flush and
                    // malloc_trim run once per burst.
                    while let Ok(next) = rx.try_recv() {
                        had_history |= release_deferred_drop(next);
                    }
                    if had_history {
                        trim_shape_run_cache_nonblocking();
                    }
                    trim_heap_after_drop();
                }
            });
        match spawn_res {
            Ok(_) => Some(tx),
            Err(err) => {
                log::warn!("Failed to spawn terminal cleanup thread: {err}");
                None
            }
        }
    })
    .as_ref()
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // Ensure shutdown on terminal drop
        if let Err(err) = self.notifier.0.send(Msg::Shutdown) {
            log::warn!("Failed to send shutdown message on dropped terminal: {err}");
        }
        // Move expensive teardown (freeing up to 100k scrollback Row<Cell>s,
        // flushing ShapeRunCache, and calling malloc_trim) off the UI thread.
        let job = DeferredDrop {
            term: Arc::clone(&self.term),
            metadata_set: mem::take(&mut self.metadata_set),
            regex_matches: mem::take(&mut self.regex_matches),
            search_regex_opt: self.search_regex_opt.take(),
            search_value: mem::take(&mut self.search_value),
            buffer: Arc::clone(&self.buffer),
        };
        if let Some(tx) = deferred_drop_sender() {
            if let Err(std::sync::mpsc::SendError(job)) = tx.send(job) {
                let had_history = release_deferred_drop(job);
                if had_history {
                    trim_shape_run_cache_nonblocking();
                }
                trim_heap_after_drop();
            }
        } else {
            let had_history = release_deferred_drop(job);
            if had_history {
                trim_shape_run_cache_nonblocking();
            }
            trim_heap_after_drop();
        }
    }
}

#[cfg(test)]
mod scroll_tests {
    use super::*;
    use alacritty_terminal::{term::Config as TermConfig, vte::ansi::Processor};
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn scroll_bottom_at_zero_offset_skips_spurious_wakeup() {
        struct CountingListener(Arc<AtomicUsize>);
        impl EventListener for CountingListener {
            fn send_event(&self, _event: Event) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let events = Arc::new(AtomicUsize::new(0));
        let size = Size {
            width: 80 * 8,
            height: 24 * 16,
            cell_width: 8.0,
            cell_height: 16.0,
        };
        let mut term = Term::new(
            TermConfig::default(),
            &size,
            CountingListener(events.clone()),
        );
        let mut parser: Processor = Processor::new();
        for i in 0..60 {
            parser.advance(&mut term, format!("line {i}\r\n").as_bytes());
        }
        events.store(0, Ordering::Relaxed);

        // Already at bottom (display_offset == 0): must not emit MouseCursorDirty.
        assert!(!scroll_term_if_needed(&mut term, TerminalScroll::Bottom));
        assert_eq!(events.load(Ordering::Relaxed), 0);
        assert!(!scroll_term_if_needed(&mut term, TerminalScroll::Delta(0)));
        assert_eq!(events.load(Ordering::Relaxed), 0);

        // Scrolling up into scrollback and back to bottom works normally.
        assert!(scroll_term_if_needed(&mut term, TerminalScroll::Delta(5)));
        assert_eq!(term.grid().display_offset(), 5);
        assert!(events.load(Ordering::Relaxed) >= 1);

        events.store(0, Ordering::Relaxed);
        assert!(scroll_term_if_needed(&mut term, TerminalScroll::Bottom));
        assert_eq!(term.grid().display_offset(), 0);
        assert!(events.load(Ordering::Relaxed) >= 1);
    }

    #[test]
    fn release_scrollback_and_trim_heap_empties_history() {
        let size = Size {
            width: 120 * 8,
            height: 24 * 16,
            cell_width: 8.0,
            cell_height: 16.0,
        };
        let mut term = Term::new(
            TermConfig {
                scrolling_history: 5_000,
                ..Default::default()
            },
            &size,
            alacritty_terminal::event::VoidListener,
        );
        let mut parser: Processor = Processor::new();
        for i in 0..5_000 {
            parser.advance(&mut term, format!("scrollback line {i:05}\r\n").as_bytes());
        }
        assert!(term.grid().history_size() >= 4_900);

        term.set_options(TermConfig {
            scrolling_history: 0,
            ..Default::default()
        });
        assert_eq!(term.grid().history_size(), 0);
        trim_heap_after_drop();
    }

    #[test]
    fn clear_shape_run_cache_evicts_previous_tab_runs() {
        let mut cache = cosmic_text::ShapeRunCache::default();
        let key = cosmic_text::ShapeRunKey {
            text: "full 050000 0123456789".to_string(),
            default_attrs: cosmic_text::AttrsOwned::new(&Attrs::new()),
            attrs_spans: Vec::new(),
        };
        cache.insert(key.clone(), Vec::new());
        assert!(cache.get(&key).is_some());

        clear_shape_run_cache(&mut cache);
        assert!(
            cache.get(&key).is_none(),
            "stale shaped runs from a closed tab must be evicted"
        );

        // Fresh inserts after clearing continue to work normally.
        cache.insert(key.clone(), Vec::new());
        assert!(cache.get(&key).is_some());
    }

    #[test]
    fn initial_terminal_size_uses_pane_dimensions_or_80x24_fallback() {
        let pane_sz = initial_terminal_size(Some((117 * 8, 33 * 16)), 8.0, 16.0);
        assert_eq!(pane_sz.columns(), 117);
        assert_eq!(pane_sz.screen_lines(), 33);

        let fallback = initial_terminal_size(None, 8.0, 16.0);
        assert_eq!(fallback.columns(), 80);
        assert_eq!(fallback.screen_lines(), 24);

        // Degenerate zero/sub-cell sizes fall back to 80x24 instead of panicking.
        let degenerate = initial_terminal_size(Some((0, 0)), 8.0, 16.0);
        assert_eq!(degenerate.columns(), 80);
        assert_eq!(degenerate.screen_lines(), 24);
    }

    #[test]
    fn deferred_drop_worker_releases_scrollback_off_calling_thread() {
        let size = Size {
            width: 80 * 8,
            height: 24 * 16,
            cell_width: 8.0,
            cell_height: 16.0,
        };
        let (tx, _rx) = mpsc::unbounded_channel();
        let mut model = segmented_button::ModelBuilder::default().build();
        let entity = model.insert().id();
        let pane_grid = TerminalPaneGrid::new(model);
        let proxy = EventProxy(pane_grid.focused(), entity, tx);
        let term = Arc::new(FairMutex::new(Term::new(
            TermConfig {
                scrolling_history: 2_000,
                ..Default::default()
            },
            &size,
            proxy,
        )));
        {
            let mut guard = term.lock();
            let mut parser: Processor = Processor::new();
            for i in 0..2_000 {
                parser.advance(&mut *guard, format!("deferred drop line {i:04}\r\n").as_bytes());
            }
            assert!(guard.grid().history_size() >= 1_900);
        }

        let job = DeferredDrop {
            term: Arc::clone(&term),
            metadata_set: IndexSet::new(),
            regex_matches: Vec::new(),
            search_regex_opt: None,
            search_value: String::new(),
            buffer: Arc::new(Buffer::new_empty(cosmic_text::Metrics::new(14.0, 20.0))),
        };
        let worker = deferred_drop_sender().expect("deferred drop worker must spawn");
        worker.send(job).expect("deferred drop send must succeed");

        let deadline = Instant::now() + std::time::Duration::from_secs(2);
        while term.lock().grid().history_size() > 0 {
            assert!(
                Instant::now() < deadline,
                "deferred drop worker did not clear scrollback in time"
            );
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(term.lock().grid().history_size(), 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alacritty_terminal::{
        event::VoidListener,
        grid::Scroll,
        term::Config as TermConfig,
        vte::ansi::Processor,
    };
    use cosmic_text::{FontSystem, Metrics};

    struct TestHarness {
        term: Term<VoidListener>,
        parser: Processor,
        buffer: Buffer,
        font_system: FontSystem,
        colors: Colors,
        default_attrs: Attrs<'static>,
        metadata_set: IndexSet<Metadata>,
        metadata_reset_needed: bool,
        last_viewport: Option<ViewportState>,
        is_focused: bool,
        cursor_overlay: bool,
        selection_colors: Option<(cosmic_text::Color, cosmic_text::Color)>,
        active_regex_match: Option<alacritty_terminal::term::search::Match>,
        active_hyperlink_id: Option<String>,
    }

    fn default_test_colors() -> Colors {
        let mut colors = Colors::default();
        colors[NamedColor::Foreground] = Some(Rgb { r: 230, g: 230, b: 230 });
        colors[NamedColor::Background] = Some(Rgb { r: 24, g: 24, b: 28 });
        colors[NamedColor::Red] = Some(Rgb { r: 220, g: 60, b: 60 });
        colors[NamedColor::Green] = Some(Rgb { r: 60, g: 200, b: 90 });
        colors[NamedColor::Yellow] = Some(Rgb { r: 230, g: 200, b: 60 });
        colors[NamedColor::Blue] = Some(Rgb { r: 80, g: 130, b: 240 });
        colors[NamedColor::BrightGreen] = Some(Rgb { r: 100, g: 255, b: 130 });
        colors[NamedColor::Cursor] = Some(Rgb { r: 240, g: 240, b: 240 });
        colors
    }

    fn test_size(cols: usize, rows: usize) -> Size {
        Size {
            width: (cols as f32 * 8.0) as u32,
            height: (rows as f32 * 16.0) as u32,
            cell_width: 8.0,
            cell_height: 16.0,
        }
    }

    impl TestHarness {
        fn new(cols: usize, rows: usize) -> Self {
            let colors = default_test_colors();
            let default_bg = convert_color(&colors, Color::Named(NamedColor::Background));
            let default_fg = convert_color(&colors, Color::Named(NamedColor::Foreground));
            let mut metadata_set = IndexSet::new();
            let (meta_idx, _) = metadata_set.insert_full(Metadata::new(default_bg, default_fg));
            let default_attrs = Attrs::new()
                .family(Family::Monospace)
                .color(default_fg)
                .metadata(meta_idx);

            let size = test_size(cols, rows);
            let term = Term::new(TermConfig::default(), &size, VoidListener);

            let mut buffer = Buffer::new_empty(Metrics::new(14.0, 16.0));
            buffer.set_wrap(Wrap::None);
            buffer.set_size(Some(size.width as f32), Some(size.height as f32));

            Self {
                term,
                parser: Processor::new(),
                buffer,
                font_system: FontSystem::new(),
                colors,
                default_attrs,
                metadata_set,
                metadata_reset_needed: false,
                last_viewport: None,
                is_focused: true,
                cursor_overlay: true,
                selection_colors: None,
                active_regex_match: None,
                active_hyperlink_id: None,
            }
        }

        fn feed(&mut self, bytes: &[u8]) {
            self.parser.advance(&mut self.term, bytes);
        }

        fn sync_without_shape(&mut self) -> SyncResult {
            sync_term_to_buffer(
                &mut self.term,
                &mut self.buffer,
                SyncParams {
                    colors: &self.colors,
                    default_attrs: &mut self.default_attrs,
                    metadata_set: &mut self.metadata_set,
                    metadata_reset_needed: &mut self.metadata_reset_needed,
                    last_viewport: &mut self.last_viewport,
                    bold_font_weight: Weight::BOLD,
                    dim_font_weight: Weight::LIGHT,
                    use_bright_bold: true,
                    is_focused: self.is_focused,
                    cursor_overlay: self.cursor_overlay,
                    selection_colors: self.selection_colors,
                    active_regex_match: self.active_regex_match.as_ref(),
                    active_hyperlink_id: self.active_hyperlink_id.as_deref(),
                },
            )
        }

        fn sync(&mut self) -> SyncResult {
            let res = self.sync_without_shape();
            self.buffer.shape_until_scroll(&mut self.font_system, true);
            res
        }

        /// Snapshot every visible row as `(text, per-char resolved style)` for
        /// semantic comparison independent of `metadata_set` insertion order.
        fn snapshot_current(&self) -> Vec<(String, Vec<(Option<cosmic_text::Color>, Weight, CacheKeyFlags, Metadata)>)> {
            self.buffer
                .lines
                .iter()
                .map(|line| {
                    let text = line.text().to_string();
                    let styles = text
                        .char_indices()
                        .map(|(byte_i, _)| {
                            let attrs = line.attrs_list().get_span(byte_i);
                            let meta = self.metadata_set[attrs.metadata].clone();
                            (attrs.color_opt, attrs.weight, attrs.cache_key_flags, meta)
                        })
                        .collect();
                    (text, styles)
                })
                .collect()
        }

        /// Build a brand-new reference snapshot from scratch (no incremental state)
        /// and verify the incremental buffer matches it identically.
        fn assert_matches_full_rebuild(&mut self) {
            let actual = self.snapshot_current();

            let default_bg = convert_color(&self.colors, Color::Named(NamedColor::Background));
            let default_fg = convert_color(&self.colors, Color::Named(NamedColor::Foreground));
            let mut ref_meta = IndexSet::new();
            let (meta_idx, _) = ref_meta.insert_full(Metadata::new(default_bg, default_fg));
            let ref_default_attrs = Attrs::new()
                .family(Family::Monospace)
                .color(default_fg)
                .metadata(meta_idx);

            let screen_lines = self.term.grid().screen_lines();
            let columns = self.term.grid().columns();
            let display_offset = self.term.grid().display_offset();
            let ctx = RowBuildContext {
                colors: &self.colors,
                default_attrs: &ref_default_attrs,
                default_fg,
                default_bg,
                default_meta_idx: meta_idx,
                bold_font_weight: Weight::BOLD,
                dim_font_weight: Weight::LIGHT,
                use_bright_bold: true,
                is_focused: self.is_focused,
                cursor_overlay: self.cursor_overlay,
                cursor_shape: self.term.renderable_content().cursor.shape,
                selection_range: self.term.selection.as_ref().and_then(|s| s.to_range(&self.term)),
                selection_colors: self.selection_colors,
                active_regex_match: self.active_regex_match.as_ref(),
                active_hyperlink_id: self.active_hyperlink_id.as_deref(),
            };

            let mut expected = Vec::with_capacity(screen_lines);
            let mut text = String::new();
            let mut attrs_list = AttrsList::new(&ref_default_attrs);
            let mut cursor_cell = None;
            for row_i in 0..screen_lines {
                let grid_line = Line(row_i as i32 - display_offset as i32);
                build_viewport_row(
                    &self.term,
                    &ctx,
                    &mut ref_meta,
                    grid_line,
                    columns,
                    &mut text,
                    &mut attrs_list,
                    &mut cursor_cell,
                );
                let styles: Vec<_> = text
                    .char_indices()
                    .map(|(byte_i, _)| {
                        let attrs = attrs_list.get_span(byte_i);
                        let meta = ref_meta[attrs.metadata].clone();
                        (attrs.color_opt, attrs.weight, attrs.cache_key_flags, meta)
                    })
                    .collect();
                expected.push((text.clone(), styles));
            }

            assert_eq!(actual.len(), expected.len());
            for (i, (got, want)) in actual.iter().zip(expected.iter()).enumerate() {
                assert_eq!(got.0, want.0, "text mismatch on row {i}");
                assert_eq!(got.1, want.1, "style mismatch on row {i}");
            }
        }
    }

    #[test]
    fn scroll_reuses_shaped_lines_and_matches_full_rebuild() {
        let mut h = TestHarness::new(80, 24);
        for i in 0..200 {
            let line = format!("\x1b[32m{i:04}\x1b[0m https://example.com/item/{i} line content\r\n");
            h.feed(line.as_bytes());
        }
        h.sync();
        h.assert_matches_full_rebuild();

        // Scroll up 6 lines into scrollback: only the 6 newly entering top
        // lines should be replaced; the 18 shifted rows keep their shaping.
        h.term.scroll_display(Scroll::Delta(6));
        let replaced = h.sync_without_shape().rows_replaced;
        assert_eq!(replaced, 6);
        for row_i in 0..6 {
            assert!(h.buffer.lines[row_i].shape_opt().is_none(), "entering row {row_i} must reshape");
        }
        for row_i in 6..24 {
            assert!(h.buffer.lines[row_i].shape_opt().is_some(), "reused row {row_i} must stay shaped");
            assert!(h.buffer.lines[row_i].layout_opt().is_some(), "reused row {row_i} must stay laid out");
        }
        h.buffer.shape_until_scroll(&mut h.font_system, true);
        h.assert_matches_full_rebuild();

        // Scroll down 4 lines: only the 4 bottom entering rows should reshape.
        h.term.scroll_display(Scroll::Delta(-4));
        let replaced = h.sync_without_shape().rows_replaced;
        assert_eq!(replaced, 4);
        for row_i in 0..20 {
            assert!(h.buffer.lines[row_i].shape_opt().is_some(), "reused row {row_i} must stay shaped");
        }
        for row_i in 20..24 {
            assert!(h.buffer.lines[row_i].shape_opt().is_none(), "entering row {row_i} must reshape");
        }
        h.buffer.shape_until_scroll(&mut h.font_system, true);
        h.assert_matches_full_rebuild();

        // Return to bottom and append 3 new lines: existing rows shift up
        // instead of re-shaping the whole viewport.
        h.term.scroll_display(Scroll::Bottom);
        h.sync();
        h.feed(b"new line A\r\nnew line B\r\nnew line C\r\n");
        let replaced = h.sync_without_shape().rows_replaced;
        assert!(replaced <= 4, "expected at most 4 replaced rows, got {replaced}");
        for row_i in 0..20 {
            assert!(h.buffer.lines[row_i].shape_opt().is_some(), "shifted row {row_i} must stay shaped");
        }
        h.buffer.shape_until_scroll(&mut h.font_system, true);
        h.assert_matches_full_rebuild();
    }

    #[test]
    fn selection_and_search_match_full_rebuild() {
        let mut h = TestHarness::new(80, 24);
        for i in 0..120 {
            let line = if i == 30 {
                "needle_match_here in scrollback\r\n".to_string()
            } else {
                format!("regular scrollback line {i:04}\r\n")
            };
            h.feed(line.as_bytes());
        }
        h.sync();

        // Select across rows with default inverted selection, then custom selection colors.
        let mut sel = Selection::new(SelectionType::Simple, Point::new(Line(5), Column(2)), Side::Left);
        sel.update(Point::new(Line(8), Column(15)), Side::Right);
        h.term.selection = Some(sel);
        h.sync();
        h.assert_matches_full_rebuild();

        h.selection_colors = Some((
            cosmic_text::Color::rgb(255, 255, 255),
            cosmic_text::Color::rgb(40, 90, 200),
        ));
        h.sync();
        h.assert_matches_full_rebuild();

        // Scroll while selected.
        h.term.scroll_display(Scroll::Delta(3));
        h.sync();
        h.assert_matches_full_rebuild();

        // Search backwards into scrollback, scroll to match, select match.
        let mut regex = RegexSearch::new("needle_match_here").unwrap();
        let origin = Point::new(Line(23), Column(79));
        let found = h
            .term
            .search_next(&mut regex, origin, Direction::Left, Side::Right, None)
            .expect("search must find needle");
        h.term.scroll_to_point(*found.start());
        let mut sel = Selection::new(SelectionType::Simple, *found.start(), Side::Left);
        sel.update(*found.end(), Side::Right);
        h.term.selection = Some(sel);
        h.sync();
        h.assert_matches_full_rebuild();

        // Clear selection.
        h.term.selection = None;
        h.sync();
        h.assert_matches_full_rebuild();
    }

    #[test]
    fn theme_color_change_resets_metadata_and_matches_full_rebuild() {
        let mut h = TestHarness::new(80, 24);
        for i in 0..30 {
            let line = format!("\x1b[31;44mred on blue {i}\x1b[0m plain\r\n");
            h.feed(line.as_bytes());
        }
        h.sync();
        h.assert_matches_full_rebuild();

        // Switch theme palette (ANSI + background/foreground).
        h.colors[NamedColor::Red] = Some(Rgb { r: 180, g: 20, b: 40 });
        h.colors[NamedColor::Blue] = Some(Rgb { r: 20, g: 40, b: 140 });
        h.colors[NamedColor::Background] = Some(Rgb { r: 245, g: 245, b: 248 });
        h.colors[NamedColor::Foreground] = Some(Rgb { r: 20, g: 20, b: 24 });
        h.metadata_reset_needed = true;
        h.sync();
        h.assert_matches_full_rebuild();
    }

    #[test]
    fn width_resize_and_emoji_match_full_rebuild() {
        let mut h = TestHarness::new(80, 24);
        for i in 0..60 {
            let line = format!("{i:02} 🚀🎉 日本語 cafe\u{0301} \x1b[1;33mwide_emoji_line\x1b[0m\r\n");
            h.feed(line.as_bytes());
        }
        h.sync();
        h.assert_matches_full_rebuild();

        // Scroll with emoji/CJK/combining marks.
        h.term.scroll_display(Scroll::Delta(5));
        let replaced = h.sync_without_shape().rows_replaced;
        assert_eq!(replaced, 5);
        h.buffer.shape_until_scroll(&mut h.font_system, true);
        h.assert_matches_full_rebuild();

        // Shrink width so lines reflow, then widen back.
        let narrow = test_size(32, 24);
        h.term.resize(narrow);
        h.buffer.set_size(Some(narrow.width as f32), Some(narrow.height as f32));
        h.sync();
        h.assert_matches_full_rebuild();

        let wide = test_size(100, 30);
        h.term.resize(wide);
        h.buffer.set_size(Some(wide.width as f32), Some(wide.height as f32));
        h.sync();
        h.assert_matches_full_rebuild();
    }

    #[test]
    fn partial_damage_rebuilds_only_touched_row() {
        let mut h = TestHarness::new(80, 24);
        for i in 0..20 {
            h.feed(format!("line {i:02}\r\n").as_bytes());
        }
        h.sync();

        // Single echoed character produces partial damage on only the cursor row.
        h.feed(b"x");
        let replaced = h.sync_without_shape().rows_replaced;
        assert_eq!(replaced, 1);
        let shaped_count = h
            .buffer
            .lines
            .iter()
            .filter(|line| line.shape_opt().is_some())
            .count();
        assert_eq!(shaped_count, 23);
        h.buffer.shape_until_scroll(&mut h.font_system, true);
        h.assert_matches_full_rebuild();
    }

    #[test]
    fn metadata_set_cap_resets_cleanly() {
        let mut h = TestHarness::new(80, 24);
        // Emit > METADATA_SET_MAX distinct 24-bit colors across updates.
        for batch in 0..35 {
            let mut s = String::new();
            for j in 0..70 {
                let id = batch * 70 + j;
                let r = (id & 0xFF) as u8;
                let g = ((id >> 8) & 0xFF) as u8;
                let b = ((id * 7) & 0xFF) as u8;
                s.push_str(&format!("\x1b[38;2;{r};{g};{b}mX"));
            }
            s.push_str("\x1b[0m\r\n");
            h.feed(s.as_bytes());
            h.sync();
        }
        assert!(h.metadata_set.len() <= METADATA_SET_MAX);
        h.assert_matches_full_rebuild();
    }

    #[test]
    fn url_regex_runs_lazily_and_reuses_cache_until_viewport_or_text_changes() {
        let mut h = TestHarness::new(80, 24);
        for i in 0..40 {
            let line = format!("row {i:02} https://example.com/item/{i} end\r\n");
            h.feed(line.as_bytes());
        }
        let mut scan_calls = 0usize;
        let mut matches = Vec::new();
        let dirty = AtomicBool::new(true);
        let mut viewport_key = None;

        // Multiple tabs share one lazily compiled process-wide URL regex.
        assert!(std::ptr::eq(
            shared_url_regex_search(),
            shared_url_regex_search(),
        ));

        let run_scan = |h: &TestHarness,
                        matches: &mut Vec<alacritty_terminal::term::search::Match>,
                        dirty: &AtomicBool,
                        viewport_key: &mut Option<RegexViewportKey>,
                        scan_calls: &mut usize| {
            refresh_regex_matches_if_needed(&h.term, matches, dirty, viewport_key, |term, out| {
                *scan_calls += 1;
                let mut regex = shared_url_regex_search().lock().unwrap();
                collect_visible_url_matches(term, &mut regex, out);
            })
        };

        // Syncing viewport does not scan URLs until queried.
        let sync = h.sync();
        assert!(sync.text_changed);
        assert_eq!(scan_calls, 0);
        assert!(matches.is_empty());

        // First link lookup (e.g., Ctrl+hover) scans once using the shared DFA.
        assert!(run_scan(
            &h,
            &mut matches,
            &dirty,
            &mut viewport_key,
            &mut scan_calls,
        ));
        assert_eq!(scan_calls, 1);
        assert!(!matches.is_empty());
        let first_url = h
            .term
            .bounds_to_string(*matches[0].start(), *matches[0].end());
        assert!(first_url.starts_with("https://example.com/item/"));

        // Repeated hover queries on the same screen reuse cached matches.
        assert!(!run_scan(
            &h,
            &mut matches,
            &dirty,
            &mut viewport_key,
            &mut scan_calls,
        ));
        assert_eq!(scan_calls, 1);

        // Underlining the hovered URL changes attributes only, not text, so
        // the cached matches stay valid.
        h.active_regex_match = Some(matches[0].clone());
        let underline_sync = h.sync();
        assert!(!underline_sync.text_changed);
        assert!(!run_scan(
            &h,
            &mut matches,
            &dirty,
            &mut viewport_key,
            &mut scan_calls,
        ));
        assert_eq!(scan_calls, 1);

        // Scrolling invalidates the viewport key and rescans on next query.
        h.term.scroll_display(Scroll::Delta(5));
        assert!(run_scan(
            &h,
            &mut matches,
            &dirty,
            &mut viewport_key,
            &mut scan_calls,
        ));
        assert_eq!(scan_calls, 2);
        let scrolled_url = h
            .term
            .bounds_to_string(*matches[0].start(), *matches[0].end());
        assert_ne!(scrolled_url, first_url);

        // New text output marks the cache dirty via `sync.text_changed`.
        h.term.scroll_display(Scroll::Bottom);
        h.sync();
        h.feed(b"visit https://lumeos.org/docs now\r\n");
        let output_sync = h.sync();
        assert!(output_sync.text_changed);
        dirty.store(true, Ordering::Relaxed);
        assert!(run_scan(
            &h,
            &mut matches,
            &dirty,
            &mut viewport_key,
            &mut scan_calls,
        ));
        assert_eq!(scan_calls, 3);
        let urls: Vec<String> = matches
            .iter()
            .map(|m| h.term.bounds_to_string(*m.start(), *m.end()))
            .collect();
        assert!(urls.iter().any(|u| u == "https://lumeos.org/docs"));
    }
}
