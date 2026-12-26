// SPDX-License-Identifier: GPL-3.0-only
//! The sidebar, following Nautilus 47+ order and behavior with lume visuals:
//!
//! - Top search button (toggles the current tab's search).
//! - Core places: Home, Recent (when available), Starred, Network, Trash.
//! - GTK bookmarks (`$XDG_CONFIG_HOME/gtk-3.0/bookmarks`), watched via inotify
//!   so external edits from Nautilus appear immediately, with right-click
//!   actions (Open in New Tab, Rename…, Remove) persisted atomically in GTK's
//!   `file:///path[ label]` format.
//! - Mounted and mountable devices from the backend mounters, with an eject
//!   button and a thin 3 px usage bar (`statvfs`, refreshed on mount events).
//! - Other Locations at the bottom.

use std::any::TypeId;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::Duration;

use cosmic::iced::futures::channel::mpsc as futures_mpsc;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Point, Subscription, stream};
use cosmic::Element;
use cosmic::widget;
use lume_ui::symbol::Symbol;
use lume_ui::text::Style::Body;
use cosmic_files::location::Location;
use cosmic_files::mounter::{MounterItem, MounterItems, MounterKey};

use crate::Message;
use crate::look;
use crate::layout::Layout;
use crate::other::{FsUsage, normalize_uri};
use crate::tab::{Listing, network_root};

/// Debounce window for GTK bookmark file changes.
const BOOKMARK_WATCH_DEBOUNCE: Duration = Duration::from_millis(200);

/// Where a sidebar row leads.
#[derive(Clone, Debug)]
pub enum Target {
    Go(Location),
    /// The virtual Starred list (shared with Nautilus).
    Starred,
    /// An unmounted device: mount it, then go there.
    Mount(MounterKey, MounterItem),
}

pub struct Place {
    pub name: String,
    pub symbol: Symbol,
    pub target: Target,
    /// A mounted device: the eject button unmounts it.
    pub eject: Option<(MounterKey, MounterItem)>,
    /// Filesystem usage bar for mounted devices.
    pub usage: Option<FsUsage>,
    /// Set for GTK bookmark rows so right-click opens the bookmark menu.
    pub bookmark: Option<PathBuf>,
}

pub struct Section {
    pub title: &'static str,
    pub places: Vec<Place>,
}

/// Right-click context menu state for a sidebar bookmark.
#[derive(Clone, Debug)]
pub struct BookmarkMenu {
    pub path: PathBuf,
    pub label: String,
    pub point: Point,
    /// The row under the pointer.
    pub hover: Option<u8>,
}

/// Inline rename state for a sidebar bookmark.
#[derive(Clone, Debug)]
pub struct BookmarkRename {
    pub path: PathBuf,
    pub text: String,
    pub id: widget::Id,
}

/// Does the trash hold anything (Nautilus then shows the full trash icon)?
pub fn trash_has_items() -> bool {
    dirs::data_dir()
        .map(|d| d.join("Trash/files"))
        .and_then(|d| std::fs::read_dir(d).ok())
        .is_some_and(|mut entries| entries.next().is_some())
}

/// An SF Symbol by name (all of the sidebar's are in F12's map; a missing
/// one is a folder rather than a panic).
pub fn sf(name: &str) -> Symbol {
    Symbol::named(name).or_else(|| Symbol::named("folder")).expect("folder is in the SF Symbols map")
}

/// The Finder's symbol for an XDG user directory in the sidebar.
fn bookmark_symbol(path: &Path) -> Symbol {
    let specials: [(Option<PathBuf>, &str); 6] = [
        (dirs::desktop_dir(), "menubar.dock.rectangle"),
        (dirs::document_dir(), "doc"),
        (dirs::download_dir(), "arrow.down.circle"),
        (dirs::audio_dir(), "music.note"),
        (dirs::picture_dir(), "photo"),
        (dirs::video_dir(), "film"),
    ];
    for (dir, name) in specials {
        if dir.as_deref().is_some_and(|d| same_dir(d, path)) {
            return sf(name);
        }
    }
    sf("folder")
}

/// Home's row is named as the Finder names it: the user's short name.
fn home_label() -> String {
    std::env::var("USER").ok().filter(|u| !u.is_empty()).unwrap_or_else(|| "Home".into())
}

fn bookmarks_file() -> Option<PathBuf> {
    dirs::config_dir().map(|c| c.join("gtk-3.0/bookmarks"))
}

fn parse_bookmark_line(line: &str) -> Option<(String, PathBuf, String)> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (uri, label) = match trimmed.split_once(' ') {
        Some((uri, label)) => (uri, Some(label.trim())),
        None => (trimmed, None),
    };
    let path = url::Url::parse(uri).ok().filter(|u| u.scheme() == "file")?.to_file_path().ok()?;
    let label = label
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .or_else(|| path.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_else(|| path.display().to_string());
    Some((uri.to_string(), path, label))
}

/// Parses GTK bookmarks file text into `(path, display_label)` pairs.
pub fn parse_bookmarks(text: &str) -> Vec<(PathBuf, String)> {
    text.lines()
        .filter_map(|line| parse_bookmark_line(line).map(|(_, path, label)| (path, label)))
        .collect()
}

/// Reads `$XDG_CONFIG_HOME/gtk-3.0/bookmarks`: one `file:///path[ label]` per line.
pub fn bookmarks() -> Vec<(PathBuf, String)> {
    let Some(file) = bookmarks_file() else { return Vec::new() };
    let Ok(text) = std::fs::read_to_string(file) else { return Vec::new() };
    parse_bookmarks(&text)
}

/// Rewrites `text`, updating the label of the bookmark matching `target` while
/// preserving non-`file://` lines and all other entries verbatim.
fn rewrite_bookmarks_rename(text: &str, target: &Path, new_name: &str) -> String {
    let clean: String = new_name.chars().filter(|&c| c != '\n' && c != '\r').collect();
    let clean = clean.trim();
    let mut lines = Vec::new();
    for line in text.lines() {
        if let Some((uri, path, _)) = parse_bookmark_line(line)
            && same_dir(&path, target)
        {
            if clean.is_empty() {
                lines.push(uri);
            } else {
                lines.push(format!("{uri} {clean}"));
            }
        } else {
            lines.push(line.to_string());
        }
    }
    join_lines(lines)
}

/// Rewrites `text`, removing the bookmark matching `target` while preserving
/// non-`file://` lines and all other entries verbatim.
fn rewrite_bookmarks_remove(text: &str, target: &Path) -> String {
    let lines: Vec<String> = text
        .lines()
        .filter(|line| !parse_bookmark_line(line).is_some_and(|(_, path, _)| same_dir(&path, target)))
        .map(str::to_string)
        .collect();
    join_lines(lines)
}

fn join_lines(lines: Vec<String>) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let mut out = lines.join("\n");
    out.push('\n');
    out
}

fn write_atomic(file: &Path, content: &str) -> Result<(), String> {
    crate::persist::write_atomic(file, content.as_bytes())
}

fn update_bookmarks_file<T>(
    file: &Path,
    f: impl FnOnce(&str) -> Result<(String, T), String>,
) -> Result<T, String> {
    let lock = crate::persist::sibling_lock(file)?;
    crate::persist::with_lock(&lock, || {
        let current = std::fs::read_to_string(file).unwrap_or_default();
        let (updated, value) = f(&current)?;
        write_atomic(file, &updated)?;
        Ok(value)
    })
}

fn rename_bookmark_in(file: &Path, target: &Path, new_name: &str) -> Result<(), String> {
    update_bookmarks_file(file, |current| Ok((rewrite_bookmarks_rename(current, target, new_name), ())))
}

fn toggle_bookmark_in(file: &Path, path: &Path) -> Result<bool, String> {
    update_bookmarks_file(file, |current| {
        if parse_bookmarks(current).iter().any(|(p, _)| same_dir(p, path)) {
            return Ok((rewrite_bookmarks_remove(current, path), false));
        }
        let url =
            url::Url::from_file_path(path).map_err(|()| "bookmark path must be absolute".to_string())?;
        let mut lines: Vec<String> =
            current.lines().filter(|l| !l.trim().is_empty()).map(str::to_string).collect();
        lines.push(url.to_string());
        Ok((join_lines(lines), true))
    })
}

fn remove_bookmark_in(file: &Path, target: &Path) -> Result<(), String> {
    update_bookmarks_file(file, |current| Ok((rewrite_bookmarks_remove(current, target), ())))
}

/// Persists a renamed bookmark label in GTK's bookmarks file atomically.
pub fn rename_bookmark(target: &Path, new_name: &str) -> Result<(), String> {
    let file = bookmarks_file().ok_or_else(|| "config directory unavailable".to_string())?;
    rename_bookmark_in(&file, target, new_name)
}

/// Adds `path` to the GTK bookmarks, or removes it when already there (the
/// folder menu's Add to / Remove from Bookmarks). `Ok(true)` when added.
pub fn toggle_bookmark(path: &Path) -> Result<bool, String> {
    let file = bookmarks_file().ok_or_else(|| "XDG config directory unavailable".to_string())?;
    toggle_bookmark_in(&file, path)
}

/// Removes a bookmark from GTK's bookmarks file atomically.
pub fn remove_bookmark(target: &Path) -> Result<(), String> {
    let file = bookmarks_file().ok_or_else(|| "config directory unavailable".to_string())?;
    remove_bookmark_in(&file, target)
}

/// Watches `$XDG_CONFIG_HOME/gtk-3.0` via inotify (zero polling) so bookmarks
/// edited in Nautilus or elsewhere appear immediately.
pub fn bookmarks_subscription() -> Subscription<()> {
    struct BookmarksWatch;
    let Some(config_dir) = dirs::config_dir() else {
        return Subscription::none();
    };
    Subscription::run_with((TypeId::of::<BookmarksWatch>(), config_dir), |(_, config_dir)| {
        let config_dir = config_dir.clone();
        stream::channel(8, move |out: futures_mpsc::Sender<()>| async move {
            let gtk_dir = config_dir.join("gtk-3.0");
            let watch_dir = if gtk_dir.is_dir() {
                gtk_dir.clone()
            } else if config_dir.is_dir() {
                config_dir.clone()
            } else {
                std::future::pending::<()>().await;
                return;
            };
            let watching_gtk = watch_dir == gtk_dir;
            crate::watch::run_flag_watcher(
                watch_dir,
                BOOKMARK_WATCH_DEBOUNCE,
                "bookmarks",
                move |ev| {
                    if matches!(ev.kind, notify::EventKind::Access(_)) {
                        return false;
                    }
                    ev.paths.iter().any(|p| {
                        let name = p.file_name().and_then(|n| n.to_str());
                        if watching_gtk {
                            name == Some("bookmarks")
                        } else {
                            name == Some("gtk-3.0") || name == Some("bookmarks")
                        }
                    })
                },
                out,
                || (),
            )
            .await;
        })
    })
}

pub fn sections(
    _trash_full: bool,
    bookmarks: &[(PathBuf, String)],
    mounts: &BTreeMap<MounterKey, MounterItems>,
    mount_usage: &HashMap<PathBuf, FsUsage>,
) -> Vec<Section> {
    let place = |name: String, symbol: &str, target: Target| Place {
        name,
        symbol: sf(symbol),
        target,
        eject: None,
        usage: None,
        bookmark: None,
    };
    // The Finder's Favorites: Recents, home, then what the user pinned.
    let mut favorites = Vec::with_capacity(3 + bookmarks.len());
    if cosmic_files::scan::has_recents() {
        favorites.push(place("Recents".into(), "clock", Target::Go(Location::Recents)));
    }
    favorites.push(place(home_label(), "house", Target::Go(Location::Path(cosmic_files::home_dir()))));
    favorites.push(place("Starred".into(), "star", Target::Starred));
    favorites.extend(bookmarks.iter().map(|(path, label)| Place {
        name: label.clone(),
        symbol: bookmark_symbol(path),
        target: Target::Go(Location::Path(path.clone())),
        eject: None,
        usage: None,
        bookmark: Some(path.clone()),
    }));

    // The Finder's Locations: the disks, the network, and (as lume keeps
    // it in the sidebar) the trash.
    let mut locations = Vec::new();
    for (key, items) in mounts {
        for item in items {
            let (target, eject, usage, symbol) = match item.path() {
                Some(path) if item.is_mounted() => {
                    let usage = mount_usage.get(&path).copied();
                    (Target::Go(Location::Path(path)), Some((*key, item.clone())), usage, "externaldrive")
                }
                None if item.is_mounted() && !item.uri().is_empty() => (
                    Target::Go(Location::Network(item.uri(), item.name(), None)),
                    Some((*key, item.clone())),
                    None,
                    "network",
                ),
                _ => (Target::Mount(*key, item.clone()), None, None, "externaldrive"),
            };
            locations.push(Place { name: item.name(), symbol: sf(symbol), target, eject, usage, bookmark: None });
        }
    }
    locations.push(place("Network".into(), "network", Target::Go(network_root())));
    locations.push(place("Trash".into(), "trash", Target::Go(Location::Trash)));

    vec![Section { title: "Favorites", places: favorites }, Section { title: "Locations", places: locations }]
}

fn has_exact_network_device(sections: &[Section], current: &Location) -> bool {
    let Location::Network(cur_uri, ..) = current else { return false };
    let cur = normalize_uri(cur_uri);
    sections.iter().flat_map(|s| &s.places).any(|p| match &p.target {
        Target::Go(Location::Network(uri, ..)) if uri != "network:///" => normalize_uri(uri) == cur,
        _ => false,
    })
}

/// Is this sidebar row the folder (or virtual view) on screen?
fn is_current(target: &Target, current: &Location, listing: Listing, exact_net_dev: bool) -> bool {
    match listing {
        Listing::Starred => return matches!(target, Target::Starred),
        Listing::OtherLocations => return false,
        Listing::Folder => {}
    }
    match (target, current) {
        (Target::Go(Location::Path(a)), Location::Path(b)) => same_dir(a, b),
        (Target::Go(Location::Recents), Location::Recents) => true,
        (Target::Go(Location::Trash), Location::Trash) => true,
        (Target::Go(Location::Network(a, ..)), Location::Network(b, ..)) => {
            if a == "network:///" {
                b == "network:///" || !exact_net_dev
            } else {
                normalize_uri(a) == normalize_uri(b)
            }
        }
        _ => false,
    }
}

pub fn same_dir(a: &Path, b: &Path) -> bool {
    a.components().eq(b.components())
}

/// Does `view` put a header or a separator before this section?
fn has_lead(section: &Section, first: bool, layout: &Layout) -> bool {
    (layout.section_headers && !section.title.is_empty()) || !first
}

/// The index, among the sidebar column's children, of the current place's
/// row: where the selection plate sits. Counted as `view` pushes them.
pub fn active_row(sections: &[Section], current: &Location, listing: Listing, layout: &Layout) -> Option<usize> {
    let exact_net_dev = listing == Listing::Folder && has_exact_network_device(sections, current);
    let mut index = 0;
    for (n, section) in sections.iter().filter(|s| !s.places.is_empty()).enumerate() {
        index += usize::from(has_lead(section, n == 0, layout));
        for place in &section.places {
            if is_current(&place.target, current, listing, exact_net_dev) {
                return Some(index);
            }
            index += 1;
        }
    }
    None
}

/// A section's title, over its rows.
fn section_title<'a>(title: &'static str) -> Element<'a, Message> {
    let font = cosmic::iced::Font {
        family: cosmic::iced::font::Family::Name("SF Pro Text"),
        weight: cosmic::iced::font::Weight::Semibold,
        ..cosmic::iced::Font::DEFAULT
    };
    let ink = if look::nevoa() {
        cosmic::style::Text::Color(look::on_glass().control.ink_3)
    } else {
        cosmic::style::Text::Custom(crate::look::dim)
    };
    widget::text(title).size(lume_ui::text::px(11.0)).font(font).class(ink).into()
}

/// In the new look, what the places are on under the window's bar, which has
/// the same over it: one layer in all, for it is seen through.
pub fn ground<'a>(width: f32, focused: bool) -> Element<'a, Message> {
    widget::container(widget::Space::new())
        .width(width)
        .height(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_: &cosmic::Theme| {
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(lume_ui::sidebar::sheet(&look::palette(), focused))),
                // On whole pixels, as the bar over it ends.
                snap: true,
                ..Default::default()
            }
        })))
        .into()
}

/// How far over the first of the places the list begins.
const OVER: f32 = 2.0;

/// The Finder's sidebar (macOS Tahoe): a card floating [`INSET`] in from
/// the window, [`RADIUS`] corners, the window's lights over its top
/// [`LIGHTS_ROOM`], 32 pt rows, section titles 11 semibold and grey. In the new
/// look it is just the list, from the top of the window to its foot and over
/// the bar: the first title begins on the line of the window's and goes with
/// the rest, and what has no use for a press leaves it to the bar.
pub fn view<'a>(
    sections: &'a [Section],
    bookmark_rename: Option<&'a BookmarkRename>,
    layout: &Layout,
    plate: (Option<usize>, Option<usize>, f32),
    width: f32,
    lights: Element<'a, Message>,
    locked: bool,
    droppable: bool,
    drop_hover: Option<usize>,
    focused: bool,
) -> Element<'a, Message> {
    let mut column = widget::column::with_capacity(sections.len() * 8).spacing(2);
    let mut first = true;
    let active_idx = plate.1;
    let mut row_idx = 0usize;
    for section in sections.iter().filter(|s| !s.places.is_empty()) {
        if layout.section_headers && !section.title.is_empty() {
            let new = look::nevoa();
            let pad = match (new, first) {
                (true, _) => [10.0, 8.0, 3.0, 8.0],
                (false, true) => [2.0, 0.0, 4.0, 8.0],
                (false, false) => [14.0, 0.0, 4.0, 8.0],
            };
            let title = section_title(section.title);
            column = column.push(if new && first {
                // As tall as the bar is, and on the line of the title.
                widget::container(title).height(look::bar_h()).align_y(Alignment::Center).padding([0.0, 8.0, 2.0 * OVER, 8.0])
            } else {
                widget::container(title).padding(pad)
            });
            row_idx += 1;
        } else if !first {
            column = column.push(separator());
            row_idx += 1;
        }
        first = false;
        for place in &section.places {
            let is_active = active_idx == Some(row_idx);
            let mut el = row(place, bookmark_rename, is_active);
            if droppable && let Some(to) = drop_to(place) {
                let key = crate::DropHover::Sidebar(row_idx);
                el = crate::view::drop_target(el, to, key, drop_hover == Some(row_idx), row_radius());
            }
            column = column.push(el);
            row_idx += 1;
        }
    }

    // The current place's accent pill is drawn under the column and slides
    // smoothly from row to row.
    let column = crate::motion::Plate::new(column, plate).radius(row_radius());
    // With no title there, the places begin under the bar.
    let titled = layout.section_headers && sections.iter().find(|s| !s.places.is_empty()).is_some_and(|s| !s.title.is_empty());
    let top = match look::nevoa() {
        true if titled => OVER,
        true => look::bar_h() + OVER,
        false => 6.0,
    };
    let list = lume_ui::shell::fast_wheel::fast_wheel(widget::container(column).padding([top, PAD, PAD, PAD]))
        .locked(locked)
        .height(Length::Fill);
    if look::nevoa() {
        return widget::container(list).width(width).height(Length::Fill).into();
    }
    let body = widget::container(
        widget::column::with_capacity(2)
            .push(
                cosmic::iced::widget::stack![
                    widget::mouse_area(widget::Space::new().width(Length::Fill).height(LIGHTS_ROOM))
                        .begins_a_drag()
                        .on_press(Message::Drag),
                    widget::container(lights).padding([LIGHTS_AT, 0.0, 0.0, LIGHTS_AT]),
                ]
                .height(LIGHTS_ROOM),
            )
            .push(list),
    )
    .width(width)
    .height(Length::Fill)
    .class(cosmic::style::Container::Custom(Box::new(move |t: &cosmic::Theme| {
        cosmic::iced::widget::container::Style {
            // Over the compositor's blur when it is not solid.
            background: Some(Background::Color(lume_ui::sidebar::plate(crate::chrome::sidebar_bg(t), focused))),
            ..Default::default()
        }
    })));
    let right_rule = widget::container(widget::Space::new().width(1.0).height(Length::Fill))
        .width(1.0)
        .height(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
            let dark = t.cosmic().is_dark;
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(if dark {
                    Color::from_rgba(1.0, 1.0, 1.0, 0.09)
                } else {
                    Color::from_rgba(0.0, 0.0, 0.0, 0.09)
                })),
                ..Default::default()
            }
        })));
    widget::row::with_capacity(2)
        .push(body)
        .push(right_rule)
        .height(Length::Fill)
        .into()
}

/// Where files dropped onto a sidebar row go: a folder, or the Trash.
fn drop_to(place: &Place) -> Option<crate::dnd::DropTo> {
    match &place.target {
        Target::Go(Location::Path(path)) => Some(crate::dnd::DropTo::Folder(path.clone())),
        Target::Go(Location::Trash) => Some(crate::dnd::DropTo::Trash),
        _ => None,
    }
}

/// LumeOS flush full-bleed sidebar (no floating Tahoe inset).
pub const INSET: f32 = 0.0;
/// Over the sidebar's top, the window's lights (`lume_ui::lights`), aligned
/// with hyprbars (`bar_padding = 9`) and giving clean breathing room matching
/// the right toolbar (`STRIP_H = 52`) before the first section header.
const LIGHTS_ROOM: f32 = lume_ui::unified::STRIP_H;
/// The lights' inset inside the flush sidebar (matches hyprbars `bar_padding = 9`).
const LIGHTS_AT: f32 = 9.0;
/// Inside the sidebar, around the rows (matches Settings `NAV_PAD_X = 8.0`).
const PAD: f32 = 8.0;
/// Compact macOS Tahoe Finder sidebar row rhythm (matches Settings `13 px` + compact icons).
const ROW_H: f32 = 29.0;
const ROW_RADIUS: f32 = 8.0;

/// A row's height and corners, which in the new look are every sidebar's.
fn row_h() -> f32 {
    if look::nevoa() { lume_ui::tokens::now().side.item_h } else { ROW_H }
}

fn row_radius() -> f32 {
    if look::nevoa() { lume_ui::tokens::now().side.radius } else { ROW_RADIUS }
}
const SYMBOL_W: f32 = 18.0;

/// The line between sections when they have no titles.
fn separator<'a>() -> Element<'a, Message> {
    widget::container(
        widget::container(widget::Space::new().width(Length::Fill).height(1.0))
            .width(Length::Fill)
            .height(1.0)
            .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
                cosmic::iced::widget::container::Style {
                    background: Some(Background::Color(if look::nevoa() { look::palette().control.line } else { crate::chrome::fg_a(t, 0.10) })),
                    ..Default::default()
                }
            }))),
    )
    .padding([5.0, 10.0, 5.0, 10.0])
    .into()
}

/// What a row's name and its symbol are drawn with.
fn ink(active: bool) -> cosmic::style::Text {
    if look::nevoa() {
        // The plates under them are as strong as this one reads on.
        return cosmic::style::Text::Color(look::place_ink_in(&look::on_glass()));
    }
    if active {
        cosmic::style::Text::Custom(|t: &cosmic::Theme| cosmic::iced::widget::text::Style {
            color: Some(t.cosmic().accent_text_color().into()),
            ..Default::default()
        })
    } else {
        cosmic::style::Text::Custom(|t: &cosmic::Theme| cosmic::iced::widget::text::Style {
            color: Some(crate::chrome::fg(t)),
            ..Default::default()
        })
    }
}

/// A row's symbol: compact macOS Finder scale (`14.5 px` SF Symbol), accent when selected.
fn symbol<'a>(s: Symbol, active: bool) -> Element<'a, Message> {
    let class = ink(active);
    let weight = if active {
        cosmic::iced::font::Weight::Medium
    } else {
        cosmic::iced::font::Weight::Normal
    };
    widget::container(lume_ui::symbol::symbol(s, 14.5, weight).class(class))
        .center_x(SYMBOL_W)
        .align_y(Alignment::Center)
        .into()
}

fn usage_bar<'a>(ratio: f32) -> Element<'a, Message> {
    if look::nevoa() {
        return look::usage(ratio);
    }
    let filled = (ratio.clamp(0.0, 1.0) * 1000.0).round() as u16;
    let empty = 1000u16.saturating_sub(filled);
    let mut bar = widget::row::with_capacity(2).height(3.0).width(Length::Fill);
    if filled > 0 {
        bar = bar.push(
            widget::container(widget::Space::new())
                .width(Length::FillPortion(filled))
                .height(3.0)
                .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(t.cosmic().accent_color().into())),
                        border: Border { radius: 1.5.into(), ..Default::default() },
                        ..Default::default()
                    }
                }))),
        );
    }
    if empty > 0 {
        bar = bar.push(widget::Space::new().width(Length::FillPortion(empty)).height(3.0));
    }
    widget::container(bar)
        .width(Length::Fill)
        .height(3.0)
        .clip(true)
        .class(cosmic::style::Container::Custom(Box::new(|t: &cosmic::Theme| {
            let mut track: Color = t.cosmic().on_bg_color().into();
            track.a = 0.12;
            cosmic::iced::widget::container::Style {
                background: Some(Background::Color(track)),
                border: Border { radius: 1.5.into(), ..Default::default() },
                ..Default::default()
            }
        })))
        .into()
}

fn row<'a>(
    place: &'a Place,
    bookmark_rename: Option<&'a BookmarkRename>,
    active: bool,
) -> Element<'a, Message> {
    if let Some(bm_path) = &place.bookmark
        && let Some(rename) = bookmark_rename
        && same_dir(bm_path, &rename.path)
    {
        let input = widget::text_input("", rename.text.as_str())
            .id(rename.id.clone())
            .on_input(Message::BookmarkRenameInput)
            .on_submit(|_| Message::BookmarkRenameSubmit)
            .width(Length::Fill);
        let input = lume_ui::told::called("New name", look::field_on_glass(input, false).padding([2, 6]));
        let content = widget::row::with_capacity(2)
            .push(symbol(place.symbol, active))
            .push(input)
            .spacing(9)
            .align_y(Alignment::Center);
        return widget::container(content)
            .width(Length::Fill)
            .height(row_h())
            .align_y(Alignment::Center)
            .padding([0.0, 6.0, 0.0, 10.0])
            .into();
    }

    let on_press = match &place.target {
        Target::Go(location) => Message::Go(location.clone()),
        Target::Starred => Message::GoStarred,
        Target::Mount(key, item) => Message::Mount(*key, item.clone()),
    };

    // Canonical LumeOS sidebar typography tokens (shared with Settings & Launcher):
    // SIZE_ROW (13 px scaled), WEIGHT_ROW (Medium) inactive / WEIGHT_TITLE (Semibold) active.
    let label_font = cosmic::iced::Font {
        family: cosmic::iced::font::Family::Name("SF Pro Text"),
        weight: if active {
            lume_ui::text::WEIGHT_TITLE
        } else {
            lume_ui::text::WEIGHT_ROW
        },
        ..cosmic::iced::Font::DEFAULT
    };
    let name_text = widget::text(place.name.as_str())
        .size(lume_ui::text::px(lume_ui::text::SIZE_ROW))
        .font(label_font)
        .wrapping(cosmic::iced::widget::text::Wrapping::None)
        .class(ink(active))
        .width(Length::Fill);
    let label: Element<'a, Message> = match place.usage {
        Some(usage) => widget::column::with_capacity(2)
            .push(name_text)
            .push(usage_bar(usage.ratio()))
            .spacing(3)
            .width(Length::Fill)
            .into(),
        None => name_text.into(),
    };

    let mut content = widget::row::with_capacity(3)
        .push(symbol(place.symbol, active))
        .push(label)
        .spacing(8)
        .align_y(Alignment::Center);
    if place.usage.is_none() || look::nevoa() {
        content = content.height(Length::Fixed(row_h()));
    }
    if let Some((key, item)) = &place.eject {
        let ink = if look::nevoa() {
            let p = look::on_glass();
            // On the plate of the one shown it takes more to be read.
            cosmic::style::Text::Color(if active { p.subtle_on(p.control.row_on_pressed) } else { p.fg_subtle })
        } else {
            cosmic::style::Text::Custom(crate::look::dim)
        };
        content = content.push(lume_ui::told::called_by(
            || format!("Eject {}", place.name),
            widget::button::custom(
                lume_ui::symbol::symbol(sf("eject"), 12.0, cosmic::iced::font::Weight::Normal)
                    .class(ink),
            )
                .padding([2.0, 4.0])
                .class(lume_ui::flat_class(0.0, 6.0))
                .on_press(Message::Unmount(*key, item.clone())),
        ));
    }

    let button = widget::button::custom(content)
        .width(Length::Fill)
        .padding([0.0, 8.0, 0.0, 8.0])
        .class(crate::chrome::flat(active, row_radius()))
        .on_press(on_press);

    if let Some(bm_path) = &place.bookmark {
        let bm_path = bm_path.clone();
        let bm_label = place.name.clone();
        cosmic_files::mouse_area::MouseArea::new(button)
            .on_right_press(move |point| Message::ContextBookmark(bm_path.clone(), bm_label.clone(), point))
            .on_right_press_window_position()
            .into()
    } else {
        button.into()
    }
}

/// Rows of a sidebar bookmark's context menu.
pub fn bookmark_menu_rows<'a>(menu: &BookmarkMenu, allow_new_window: bool) -> Vec<crate::menu_ui::Row<'a>> {
    use crate::menu_ui::Row;
    use lume_ui::symbol::sym;
    let mut rows = vec![
        Row::action_icon("Open in New Tab", sym::ARROW_UP_RIGHT_SQUARE, "", Message::BookmarkOpenNewTab(menu.path.clone())),
    ];
    if allow_new_window {
        rows.push(Row::action_icon(
            "Open in New Window",
            sym::ARROW_UP_RIGHT_SQUARE,
            "",
            Message::BookmarkOpenNewWindow(menu.path.clone()),
        ));
    }
    rows.extend([
        Row::Action {
            label: "Rename…".into(),
            icon: Some(sym::PENCIL),
            accel: "",
            message: Some(Message::BookmarkRenameStart(menu.path.clone(), menu.label.clone())),
            check: None,
        },
        Row::Separator,
        Row::Action {
            label: "Remove from Sidebar".into(),
            icon: Some(sym::SIDEBAR_LEFT),
            accel: "",
            message: Some(Message::BookmarkRemove(menu.path.clone())),
            check: None,
        },
    ]);
    rows
}

/// A sidebar bookmark's menu (the Finder's sidebar: Open in New Tab,
/// Open in New Window, Rename…, Remove from Sidebar) for a native Wayland
/// `xdg_popup`. Returns `(card, width, height)`.
pub fn bookmark_menu<'a>(menu: &BookmarkMenu, allow_new_window: bool) -> (Element<'a, Message>, f32, f32) {
    use crate::menu_ui;
    let rows = bookmark_menu_rows(menu, allow_new_window);
    let width = menu_ui::natural_width(&rows);
    let height = menu_ui::row_top(&rows, rows.len()) + menu_ui::metrics::CARD_PAD;
    let card = menu_ui::card(rows, width, menu.hover, Message::BookmarkMenuHover);
    (card, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Over the glass a row is written with its ink ([`ink`]), never with the
    /// page's, which the plates there are too strong for.
    #[test]
    fn no_row_is_written_with_the_page_s_ink() {
        let (made, _) = include_str!("places.rs").split_once("#[cfg(test)]").unwrap();
        assert_eq!(made.matches("palette().fg").count(), 0);
        assert_eq!(made.matches("chrome::fg(").count(), 1, "`hoje`'s, in `ink`");
        assert_eq!(made.matches("ink(active)").count(), 2, "the name and the symbol");
    }

    #[test]
    fn bookmark_rename_and_remove_preserve_gtk_format() {
        let input = "\
file:///home/user/Documents
file:///home/user/My%20Projects Work
smb://nas.local/media Media
file:///home/user/Downloads
";
        let renamed = rewrite_bookmarks_rename(input, Path::new("/home/user/Documents"), "Docs");
        assert_eq!(
            renamed,
            "\
file:///home/user/Documents Docs
file:///home/user/My%20Projects Work
smb://nas.local/media Media
file:///home/user/Downloads
"
        );

        let removed = rewrite_bookmarks_remove(&renamed, Path::new("/home/user/My Projects"));
        assert_eq!(
            removed,
            "\
file:///home/user/Documents Docs
smb://nas.local/media Media
file:///home/user/Downloads
"
        );
    }

    #[test]
    fn atomic_write_roundtrip_in_temp_dir() {
        let dir = std::env::temp_dir().join(format!("lume-files-bookmarks-test-{}", std::process::id()));
        let file = dir.join("bookmarks");
        let content = "file:///tmp/a Alpha\nfile:///tmp/b\n";
        write_atomic(&file, content).expect("atomic write succeeds");
        let read_back = std::fs::read_to_string(&file).expect("read back succeeds");
        assert_eq!(read_back, content);
        let parsed = parse_bookmarks(&read_back);
        assert_eq!(
            parsed,
            vec![
                (PathBuf::from("/tmp/a"), "Alpha".to_string()),
                (PathBuf::from("/tmp/b"), "b".to_string()),
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn concurrent_bookmark_edits_do_not_lose_entries() {
        let dir = std::env::temp_dir().join(format!("lume-files-bookmarks-conc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("bookmarks");

        let mut handles = Vec::new();
        for w in 0..4usize {
            let file = file.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..10usize {
                    let p = PathBuf::from(format!("/tmp/bm-w{w}-{i}"));
                    assert!(toggle_bookmark_in(&file, &p).unwrap());
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let entries = parse_bookmarks(&std::fs::read_to_string(&file).unwrap());
        assert_eq!(entries.len(), 40, "concurrent bookmark writes lost entries");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bookmark_menu_hides_open_in_new_window_in_chooser_mode() {
        let bm = BookmarkMenu {
            path: PathBuf::from("/tmp"),
            label: "tmp".into(),
            point: Point::ORIGIN,
            hover: None,
        };
        let normal = bookmark_menu_rows(&bm, true);
        assert!(
            normal.iter().any(|r| matches!(r, crate::menu_ui::Row::Action { label, .. } if label == "Open in New Window"))
        );
        let chooser = bookmark_menu_rows(&bm, false);
        assert!(
            !chooser.iter().any(|r| matches!(r, crate::menu_ui::Row::Action { label, .. } if label == "Open in New Window"))
        );
    }
}
