//! The emoji picker (modules/popouts/EmojiPicker.qml), like the macOS
//! Character Viewer: an inset search field on top, the section's title over a
//! 9-column grid, the categories at the BOTTOM, "Frequently Used" being the
//! recents (~/.cache/lumeos/emoji-recents.json, the QML's file). A pick
//! TYPES the emoji into the focused field (wtype) once the picker has given
//! the keyboard back, without touching the clipboard (wl-copy without wtype).

mod data;

use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::event::{self, Event as IcedEvent};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::widget::scrollable::{self, AbsoluteOffset};
use cosmic::iced::widget::text::LineHeight;
use cosmic::iced::{Alignment, Background, Border, Color, Font, Length, Padding, Subscription, font::Weight};
use cosmic::widget::{self, container, mouse_area, text};
use lume_ui::shell::fast_wheel::fast_wheel;
use lume_ui::virtual_list;
use serde::{Deserialize, Serialize};

use self::data::{CATEGORIES, EMOJIS};
use super::clipboard::picker::{Skin, Slide, font, kind_fg, label, line_px, search_style};
use super::kit::{self, nevoa};
use super::{Cx, Placement, Screen, Shared, Surface};
use crate::Look;

const COLUMNS: usize = 9;
const CELL: f32 = 38.0;
/// Draws as Qt's 26 px (Noto's bitmaps come out larger here).
const GLYPH: f32 = 22.4;
const MAX_ROWS: usize = 7;
const HEADER_H: f32 = 52.0;
/// The search field's height: a capsule of radius 15 on the popups' material.
const FIELD_H: f32 = 30.0;
const SECTION_H: f32 = 26.0;
const GRID_H: f32 = MAX_ROWS as f32 * CELL + 10.0;
const TABS_H: f32 = 42.0;
const CARD_W: f32 = COLUMNS as f32 * CELL + 24.0;
const CARD_H: f32 = HEADER_H + SECTION_H + GRID_H + TABS_H;
const RECENTS_CAP: usize = 48;
/// Rows drawn past the visible ones (the grid is virtual: 1715 emoji).
const ROW_SLACK: usize = 3;
/// Categories' glyphs (emoji-data.js CATEGORY_ICONS); slot 0 is the recents.
const CATEGORY_ICONS: [&str; 9] =
    ["mood", "waving_hand", "pets", "restaurant", "directions_car", "sports_esports", "lightbulb", "tag", "flag"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Recent {
    e: String,
    n: String,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Query(String),
    Recents(Vec<Recent>),
    FontResolved,
    Move(i32),
    Hover(Option<usize>),
    HoverTab(Option<i32>),
    Activate(Option<usize>),
    Category(i32),
    Escape,
    ListRange(virtual_list::Update),
    Frame,
}

/// One cell: the emoji and its name.
#[derive(Clone, Copy)]
struct Cell<'a> {
    e: &'a str,
    n: &'a str,
}

/// Cached filtered indices into `EMOJIS` (empty when `cat < 0` and not searching,
/// where `recents` is indexed directly).
#[derive(Default)]
struct FilterCache {
    query: String,
    cat: i32,
    indices: Vec<usize>,
    valid: bool,
}

pub struct Emoji {
    query: String,
    selected: usize,
    /// -1 = the recents, else an index into CATEGORIES.
    cat: i32,
    recents: Vec<Recent>,
    loaded: bool,
    hovered: Option<usize>,
    hover_tab: Option<i32>,
    vlist: virtual_list::State,
    slide: Slide,
    cache: std::cell::RefCell<FilterCache>,
    search_id: widget::Id,
    grid_id: widget::Id,
}

impl Default for Emoji {
    fn default() -> Self {
        Emoji {
            query: String::new(),
            selected: 0,
            cat: 0,
            recents: Vec::new(),
            loaded: false,
            hovered: None,
            hover_tab: None,
            vlist: virtual_list::State::new(MAX_ROWS).with_slack(ROW_SLACK),
            slide: Slide::default(),
            cache: std::cell::RefCell::new(FilterCache::default()),
            search_id: widget::Id::unique(),
            grid_id: widget::Id::unique(),
        }
    }
}

impl Surface for Emoji {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_emoji";
    const WIDTH: f32 = CARD_W;
    const MAX_HEIGHT: f32 = CARD_H;
    const SERVICES: &'static [&'static str] = &[];
    const PLACEMENT: Placement = Placement::Spotlight;
    const KEYBOARD: bool = true;
    const RADIUS: f32 = 22.0;
    const SHORTCUT: Option<(&'static str, &'static str)> = Some(("emoji-toggle", "Emoji picker: show / hide"));

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        self.query.clear();
        self.selected = 0;
        self.hovered = None;
        self.slide.go(cell_at(0), false);
        // Opens on the recents if there are any.
        self.cat = if self.recents.is_empty() { 0 } else { -1 };
        self.vlist.reset();
        let mut tasks = vec![widget::text_input::focus(self.search_id.clone()), self.snap_top()];
        if !self.loaded {
            tasks.push(cosmic::task::future(async { Msg::Recents(load_recents().await) }));
        }
        if !try_resolve_emoji_font_fast() {
            tasks.push(cosmic::task::future(async {
                let found = tokio::task::spawn_blocking(resolve_emoji_font_fc_list).await.ok().flatten();
                let _ = EMOJI_FONT.set(found);
                Msg::FontResolved
            }));
        }
        Task::batch(tasks)
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        keyboard_subscription()
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        // A new grid: the plate snaps, no slide.
        let snap = matches!(msg, Msg::Query(_) | Msg::Recents(_) | Msg::Category(_));
        let task = self.handle(msg, cx);
        self.slide.go(cell_at(self.selected), cx.shared.animations && !snap);
        task
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        self.ensure_filtered();
        let cache = self.cache.borrow();
        let card = widget::column::with_children(vec![
            self.header(look),
            self.section(look, &cache),
            self.grid(look, &cache),
            self.tabs(look),
        ])
        .width(CARD_W)
        .height(CARD_H);
        drop(cache);
        lume_ui::pace::paced(card, self.slide.running(), |_| Msg::Frame)
    }
}

impl Emoji {
    fn handle(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Query(q) => {
                self.query = q;
                self.selected = 0;
                self.vlist.reset();
                return self.snap_top();
            }
            Msg::Recents(r) => {
                self.loaded = true;
                if self.recents.is_empty() && !r.is_empty() {
                    self.recents = r;
                    if self.query.trim().is_empty() && self.cat == 0 {
                        self.cat = -1;
                        self.vlist.reset();
                        return self.snap_top();
                    }
                }
            }
            Msg::FontResolved => {}
            Msg::Move(d) => {
                let n = self.results_len();
                if n > 0 {
                    self.selected = (self.selected as i64 + d as i64).clamp(0, n as i64 - 1) as usize;
                    return self.reveal_selected();
                }
            }
            Msg::Hover(i) => {
                self.hovered = i;
                if let Some(i) = i {
                    self.selected = i;
                }
            }
            Msg::HoverTab(t) => self.hover_tab = t,
            Msg::Activate(i) => {
                let i = i.unwrap_or(self.selected);
                let Some((e, n)) = self.cell_owned(i) else { return Task::none() };
                self.record(&e, &n);
                cx.close();
                let recents = self.recents.clone();
                return super::run(async move {
                    save_recents(&recents).await;
                    // After the picker parks and the keyboard goes back to
                    // the field (the exit plays first).
                    tokio::time::sleep(Duration::from_millis(lume_ui::anim::EXIT + 220)).await;
                    type_text(&e);
                });
            }
            Msg::Category(c) => {
                self.query.clear();
                self.cat = c;
                self.selected = 0;
                self.vlist.reset();
                return Task::batch([self.snap_top(), widget::text_input::focus(self.search_id.clone())]);
            }
            Msg::Escape => cx.close(),
            Msg::ListRange(u) => self.vlist.apply(u),
            Msg::Frame => self.slide.tick(),
        }
        Task::none()
    }

    fn searching(&self) -> bool {
        !self.query.trim().is_empty()
    }

    fn ensure_filtered(&self) {
        let mut cache = self.cache.borrow_mut();
        if cache.valid && cache.query == self.query && cache.cat == self.cat {
            return;
        }
        cache.query.clear();
        cache.query.push_str(&self.query);
        cache.cat = self.cat;
        cache.indices.clear();
        if self.searching() {
            let q = self.query.trim().to_lowercase();
            cache.indices.extend(
                EMOJIS
                    .iter()
                    .enumerate()
                    .filter(|(_, x)| x.2.contains(&q) || x.1.contains(&q))
                    .map(|(idx, _)| idx),
            );
        } else if self.cat >= 0 {
            let c = self.cat as u8;
            cache.indices.extend(EMOJIS.iter().enumerate().filter(|(_, x)| x.3 == c).map(|(idx, _)| idx));
        }
        cache.valid = true;
    }

    fn results_len(&self) -> usize {
        if !self.searching() && self.cat < 0 {
            return self.recents.len();
        }
        self.ensure_filtered();
        self.cache.borrow().indices.len()
    }

    fn cell_at_index<'a>(&'a self, cache: &FilterCache, i: usize) -> Option<Cell<'a>> {
        if !self.searching() && self.cat < 0 {
            self.recents.get(i).map(|r| Cell { e: &r.e, n: &r.n })
        } else {
            cache.indices.get(i).map(|&idx| {
                let x = EMOJIS[idx];
                Cell { e: x.0, n: x.1 }
            })
        }
    }

    fn cell_owned(&self, i: usize) -> Option<(String, String)> {
        self.ensure_filtered();
        let cache = self.cache.borrow();
        self.cell_at_index(&cache, i).map(|c| (c.e.to_string(), c.n.to_string()))
    }

    #[cfg(test)]
    fn results(&self) -> Vec<Cell<'_>> {
        if self.searching() {
            let q = self.query.trim().to_lowercase();
            return EMOJIS.iter().filter(|x| x.2.contains(&q) || x.1.contains(&q)).map(|x| Cell { e: x.0, n: x.1 }).collect();
        }
        if self.cat < 0 {
            return self.recents.iter().map(|r| Cell { e: &r.e, n: &r.n }).collect();
        }
        let c = self.cat as u8;
        EMOJIS.iter().filter(|x| x.3 == c).map(|x| Cell { e: x.0, n: x.1 }).collect()
    }

    fn record(&mut self, e: &str, n: &str) {
        self.recents.retain(|r| r.e != e);
        self.recents.insert(0, Recent { e: e.to_string(), n: n.to_string() });
        self.recents.truncate(RECENTS_CAP);
    }

    fn snap_top(&self) -> Task<Msg> {
        scrollable::snap_to(self.grid_id.clone(), scrollable::RelativeOffset::START.into())
    }

    fn reveal_selected(&self) -> Task<Msg> {
        let Some(target) = self.vlist.reveal_offset(self.selected / COLUMNS, CELL, 0.0, 0.0) else {
            return Task::none();
        };
        scrollable::scroll_to(self.grid_id.clone(), AbsoluteOffset { x: None, y: Some(target) })
    }

    // ===== view =====

    fn header<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let field = if nevoa() { self.field(look) } else { self.todays_field(look) };
        container(field)
            .padding(Padding { left: 12.0, right: 12.0, top: HEADER_H - FIELD_H, bottom: 0.0 })
            .height(HEADER_H)
            .into()
    }

    /// The shell's own field.
    fn field<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let input = widget::text_input::text_input("Search", &self.query)
            .id(self.search_id.clone())
            .on_input(Msg::Query)
            .on_submit(|_| Msg::Activate(None))
            .on_tab(Msg::Move(1))
            // The input leaves its own gap after it.
            .leading_icon(kit::icon("search", 14.0, look.fg_subtle))
            .width(Length::Fill);
        lume_ui::shell::field::field(input, false, *look).into()
    }

    fn todays_field<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let search_px = lume_ui::text::px(13.0);
        let input = widget::text_input::inline_input("Search", &self.query)
            .id(self.search_id.clone())
            .on_input(Msg::Query)
            .on_submit(|_| Msg::Activate(None))
            .on_tab(Msg::Move(1))
            .size(search_px)
            .line_height(LineHeight::Absolute(line_px(search_px).into()))
            .style(search_style(look))
            .padding(0)
            .width(Length::Fill);
        let dark = look.dark;
        let bg = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.08) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.055) };
        // Theme.controlBorder.
        let line = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.10) } else { Color::from_rgb(0.85, 0.85, 0.87) };
        let field = container(
            widget::row::with_children(vec![
                // Framework7 glyphs draw at 0.9 of their size (Theme.macIconScale).
                container(kit::icon("search", 14.0, look.fg_subtle)).center(15).into(),
                input.into(),
            ])
                .spacing(6)
                .align_y(Alignment::Center),
        )
        .padding(Padding { left: 9.0, right: 10.0, ..Padding::ZERO })
        .height(FIELD_H)
        .width(Length::Fill)
        .align_y(Alignment::Center);
        // On the popups' material: a sunken capsule, the lens's light its
        // edge (approved 21/12, `#bordas`).
        match look.glass {
            Some(g) => lume_ui::relief::relief(field, g.well, FIELD_H / 2.0).into(),
            None => field
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(bg)),
                    border: Border { radius: 7.0.into(), width: 1.0, color: line },
                    ..Default::default()
                })))
                .into(),
        }
    }

    fn section<'a>(&'a self, look: &Look, cache: &FilterCache) -> Element<'a, Msg> {
        let title = if self.searching() {
            "Search Results"
        } else if self.cat < 0 {
            "Frequently Used"
        } else {
            CATEGORIES[self.cat as usize]
        };
        let name = self.cell_at_index(cache, self.selected).map(|c| c.n).unwrap_or("");
        let row = widget::row::with_children(vec![
            label(title, 11.0, look.fg_subtle).font(font(Weight::Semibold)).into(),
            widget::Space::new().width(12).into(),
            container(label(name, 11.0, if nevoa() { look.fg_subtle } else { kind_fg(look) }).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1))))
            .width(Length::Fill)
            .align_x(Alignment::End)
            .into(),
        ])
        .align_y(Alignment::End);
        container(row)
            .padding(Padding { left: 16.0, right: 16.0, bottom: 3.0, top: 0.0 })
            .height(SECTION_H)
            .align_y(Alignment::End)
            .into()
    }

    fn grid<'a>(&'a self, look: &Look, cache: &FilterCache) -> Element<'a, Msg> {
        let len = if !self.searching() && self.cat < 0 { self.recents.len() } else { cache.indices.len() };
        if len == 0 {
            let msg = if self.searching() {
                "No emoji found"
            } else if self.cat < 0 {
                "No frequently used emoji yet"
            } else {
                ""
            };
            return container(label(msg, 13.0, look.fg_subtle))
                .center(Length::Fill)
                .height(GRID_H)
                .into();
        }
        let skin = Skin::of(look);
        let emoji_font = cached_emoji_font();
        let rows_total = len.div_ceil(COLUMNS);
        // Fixed-slot ring pool: scrolling by k rows rebuilds only the k entering
        // rows and keeps existing Noto Color Emoji paragraphs intact.
        let list = virtual_list::virtual_list(&self.vlist, rows_total, CELL, Msg::ListRange, |r| {
            let cells: Vec<Element<'a, Msg>> = (r * COLUMNS..((r + 1) * COLUMNS).min(len))
                .filter_map(|i| {
                    let cell = self.cell_at_index(cache, i)?;
                    // The chosen one's lies over the plate that slides.
                    let veil = (self.hovered == Some(i)).then_some(if i == self.selected { skin.selection_hover } else { skin.hover });
                    let glyph: Element<'a, Msg> = match emoji_font {
                        Some(family) => text(cell.e).size(GLYPH).font(Font::with_name(family)).into(),
                        None => kit::icon("mood", 18.0, look.fg_subtle),
                    };
                    let plate = container(glyph).center(CELL - 4.0).class(cosmic::style::Container::Custom(Box::new(move |_| {
                        container::Style {
                            background: veil.map(Background::Color),
                            border: Border { radius: skin.cell.into(), ..Default::default() },
                            ..Default::default()
                        }
                    })));
                    Some(
                        mouse_area(container(plate).center(CELL))
                            .on_press(Msg::Activate(Some(i)))
                            .on_enter(Msg::Hover(Some(i)))
                            .on_exit(Msg::Hover(None))
                            .into(),
                    )
                })
                .collect();
            widget::row::with_children(cells).height(CELL).into()
        })
        .width(COLUMNS as f32 * CELL);
        // The selection plate slides under the cells.
        let (x, y) = self.slide.at();
        let plate = container(widget::Space::new().width(CELL - 4.0).height(CELL - 4.0)).class(
            cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(skin.selection)),
                border: Border { radius: skin.cell.into(), ..Default::default() },
                ..Default::default()
            })),
        );
        let under = container(plate).padding(Padding { left: x, top: y, right: 0.0, bottom: 0.0 });
        let layers = cosmic::iced::widget::Stack::new().push(list).push_under(under);
        let wheel = fast_wheel(layers)
            .id(self.grid_id.clone())
            .step(CELL)
            .height(Length::Fill);
        container(wheel)
            .padding(Padding { top: 2.0, bottom: 8.0, left: (CARD_W - COLUMNS as f32 * CELL) / 2.0, right: 0.0 })
            .height(GRID_H)
            .into()
    }

    fn tabs<'a>(&'a self, look: &Look) -> Element<'a, Msg> {
        let skin = Skin::of(look);
        let slots: Vec<Element<'a, Msg>> = (-1..CATEGORIES.len() as i32)
            .map(|c| {
                // Searching sweeps every category: no tab is current.
                let current = !self.searching() && self.cat == c;
                let (icon, size) = if c < 0 { ("clock", 15.0) } else { (CATEGORY_ICONS[c as usize], 17.0) };
                let veil = if current {
                    let over = if self.hover_tab == Some(c) { skin.selection_hover } else { Color::TRANSPARENT };
                    Some(lume_ui::palette::atop(over, skin.selection))
                } else if self.hover_tab == Some(c) {
                    Some(skin.hover)
                } else {
                    None
                };
                // 1 px up: where the icon fonts' baseline puts them.
                let disc = container(kit::icon(icon, size, if current { kit::accent_ink(look, lume_ui::palette::atop(skin.selection_hover, skin.selection)) } else { look.fg_subtle }))
                    .padding(Padding { bottom: 2.0, ..Padding::ZERO })
                    .center(28)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: veil.map(Background::Color),
                        border: Border { radius: skin.tab.into(), ..Default::default() },
                        ..Default::default()
                    })));
                mouse_area(container(disc).width(Length::Fill).height(30).center_x(Length::Fill).center_y(30))
                    .on_press(Msg::Category(c))
                    .on_enter(Msg::HoverTab(Some(c)))
                    .on_exit(Msg::HoverTab(None))
                    .into()
            })
            .collect();
        let rule = container(container(widget::Space::new().width(Length::Fill).height(1)).class(
            cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(skin.line)),
                ..Default::default()
            })),
        ))
        .padding(Padding { left: 12.0, right: 12.0, ..Padding::ZERO });
        widget::column::with_children(vec![
            rule.into(),
            container(widget::row::with_children(slots))
                .padding(Padding { left: 10.0, right: 10.0, top: 1.0, bottom: 0.0 })
                .height(TABS_H - 1.0)
                .align_y(Alignment::Center)
                .into(),
        ])
        .into()
    }
}

/// Known color emoji font families in priority order.
const EMOJI_FAMILIES: [&str; 7] = [
    "Noto Color Emoji",
    "Twemoji",
    "Twitter Color Emoji",
    "Apple Color Emoji",
    "Segoe UI Emoji",
    "EmojiOne Color",
    "OpenMoji",
];

static EMOJI_FONT: OnceLock<Option<String>> = OnceLock::new();

fn pick_emoji_font_from(candidates: &[(&'static str, PathBuf)], fc_emoji_families: &str) -> Option<String> {
    if let Some((family, _)) = candidates.iter().find(|(_, p)| p.is_file()) {
        return Some((*family).to_string());
    }
    let mut first_other: Option<&str> = None;
    for line in fc_emoji_families.lines() {
        for part in line.split(',') {
            let trimmed = part.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Some(&family) = EMOJI_FAMILIES.iter().find(|&&f| f.eq_ignore_ascii_case(trimmed)) {
                return Some(family.to_string());
            }
            if first_other.is_none() {
                first_other = Some(trimmed);
            }
        }
    }
    first_other.map(str::to_string)
}

/// Fast path checked in `on_open` (only `stat` calls, zero subprocesses).
/// Returns `true` when `EMOJI_FONT` is already resolved; returns `false` when
/// `on_open` should run `fc-list` off the UI thread.
fn try_resolve_emoji_font_fast() -> bool {
    if EMOJI_FONT.get().is_some() {
        return true;
    }
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    let candidates = [
        ("Noto Color Emoji", PathBuf::from("/usr/share/fonts/noto/NotoColorEmoji.ttf")),
        ("Noto Color Emoji", PathBuf::from("/usr/share/fonts/google-noto-emoji/NotoColorEmoji.ttf")),
        ("Noto Color Emoji", PathBuf::from("/usr/share/fonts/noto-emoji/NotoColorEmoji.ttf")),
        ("Noto Color Emoji", home.join(".local/share/fonts/NotoColorEmoji.ttf")),
        ("Twemoji", PathBuf::from("/usr/share/fonts/twemoji/twemoji.ttf")),
        ("Twemoji", home.join(".local/share/fonts/twemoji.ttf")),
        ("Segoe UI Emoji", home.join(".local/share/fonts/microsoft/windows11/seguiemj.ttf")),
    ];
    if let Some(found) = pick_emoji_font_from(&candidates, "") {
        let _ = EMOJI_FONT.set(Some(found));
        return true;
    }
    false
}

/// Queries fontconfig off the UI thread for any installed color font covering
/// emoji (`U+1F600`), so systems with custom emoji fonts (e.g. JoyPixels) work
/// while systems without any emoji font still avoid the 664-font fallback scan.
fn resolve_emoji_font_fc_list() -> Option<String> {
    let fc = std::process::Command::new("fc-list")
        .args([":color=true:charset=1f600", "family"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default();
    pick_emoji_font_from(&[], &fc)
}

/// Non-blocking view lookup: never forks `fc-list` on the UI thread.
fn cached_emoji_font() -> Option<&'static str> {
    EMOJI_FONT.get().and_then(|f| f.as_deref())
}

/// The plate's corner in the grid for cell `i`.
fn cell_at(i: usize) -> (f32, f32) {
    ((i % COLUMNS) as f32 * CELL + 2.0, (i / COLUMNS) as f32 * CELL + 2.0)
}

fn recents_path() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache/lumeos/emoji-recents.json")
}

async fn load_recents() -> Vec<Recent> {
    // A missing or broken file starts empty, quietly.
    match tokio::fs::read_to_string(recents_path()).await {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

async fn save_recents(r: &[Recent]) {
    let path = recents_path();
    if let Some(dir) = path.parent() {
        let _ = tokio::fs::create_dir_all(dir).await;
    }
    let Ok(json) = serde_json::to_string(r) else { return };
    let tmp = path.with_extension("json.tmp");
    if tokio::fs::write(&tmp, json).await.is_ok() {
        let _ = tokio::fs::rename(&tmp, &path).await;
    }
}

/// Types `s` into the focused field (wtype); without wtype, onto the clipboard.
fn type_text(s: &str) {
    let has_wtype = std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("wtype").is_file()));
    // Out of the bar's cgroup: the wl-copy outlives a restart of the bar.
    if has_wtype {
        lume_shell_core::detached::launch_with_input("wtype", ["-"], s.as_bytes());
    } else {
        lume_shell_core::detached::copy_text(s);
    }
}

fn keyboard_subscription() -> Subscription<Msg> {
    event::listen_with(|ev, status, _| {
        let IcedEvent::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) = ev else { return None };
        let ctrl = modifiers.control();
        let cols = COLUMNS as i32;
        match key.as_ref() {
            Key::Named(Named::Escape) => Some(Msg::Escape),
            Key::Named(Named::ArrowDown) => Some(Msg::Move(cols)),
            Key::Named(Named::ArrowUp) => Some(Msg::Move(-cols)),
            Key::Named(Named::ArrowRight) => Some(Msg::Move(1)),
            Key::Named(Named::ArrowLeft) => Some(Msg::Move(-1)),
            Key::Named(Named::Tab) if status == event::Status::Ignored || modifiers.shift() => {
                Some(Msg::Move(if modifiers.shift() { -1 } else { 1 }))
            }
            Key::Named(Named::Enter) if status == event::Status::Ignored => Some(Msg::Activate(None)),
            Key::Character("j") if ctrl => Some(Msg::Move(cols)),
            Key::Character("k") if ctrl => Some(Msg::Move(-cols)),
            _ => None,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_and_search() {
        assert_eq!(EMOJIS.len(), 1715);
        assert!(EMOJIS.iter().all(|x| (x.3 as usize) < CATEGORIES.len()));
        let e = Emoji { query: "grinning".into(), ..Emoji::default() };
        assert!(e.results().iter().any(|c| c.e == "😀"));
        let mut e = Emoji::default();
        e.record("😀", "grinning face");
        e.record("🎉", "party popper");
        e.record("😀", "grinning face");
        assert_eq!(e.recents.iter().map(|r| r.e.as_str()).collect::<Vec<_>>(), ["😀", "🎉"]);
        e.cat = -1;
        assert_eq!(e.results().len(), 2);
    }

    #[test]
    fn virtual_list_range_tracks_scroll_and_resets_on_category_and_query() {
        let mut e = Emoji::default();
        let total_rows = e.results_len().div_ceil(COLUMNS);
        assert!(total_rows > MAX_ROWS + ROW_SLACK);

        // Apply a scrolled range update inside category 0.
        let mid = virtual_list::Update {
            range: virtual_list::Range { start: 3, end: total_rows.min(16) },
            pool_len: 18,
        };
        e.vlist.apply(mid);
        assert_eq!(e.vlist.range(total_rows), mid.range);

        // Category/query/open resets return the window to the top.
        e.vlist.reset();
        let top = e.vlist.range(total_rows);
        assert_eq!(top.start, 0);
        assert_eq!(top.end, (MAX_ROWS + 1 + ROW_SLACK).min(total_rows));

        // Shrinking via search query clamps the range cleanly to the new row count.
        e.vlist.apply(mid);
        e.query = "grinning".into();
        let search_rows = e.results_len().div_ceil(COLUMNS);
        let clamped = e.vlist.range(search_rows);
        assert!(clamped.end <= search_rows);
        assert!(!clamped.is_empty());
    }

    #[test]
    fn emoji_font_resolution_avoids_fallback_scan_when_missing() {
        let dir = std::env::temp_dir().join(format!("lume-emoji-font-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Missing files + empty fc-list emoji output -> None (never falls through to 664-font scan).
        let missing = vec![("Noto Color Emoji", dir.join("NotoColorEmoji.ttf"))];
        assert_eq!(pick_emoji_font_from(&missing, ""), None);

        // Custom color emoji font outside the 7 known families (e.g. JoyPixels) still resolves.
        assert_eq!(pick_emoji_font_from(&missing, "JoyPixels\n"), Some("JoyPixels".to_string()));

        // Known family takes priority over an unlisted one when both are present.
        assert_eq!(
            pick_emoji_font_from(&missing, "JoyPixels\nTwemoji\n"),
            Some("Twemoji".to_string())
        );

        // Present file hits fast path directly.
        let present = dir.join("NotoColorEmoji.ttf");
        std::fs::write(&present, b"stub").unwrap();
        assert_eq!(
            pick_emoji_font_from(&[("Noto Color Emoji", present)], ""),
            Some("Noto Color Emoji".to_string())
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
