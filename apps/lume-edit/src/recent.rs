// SPDX-License-Identifier: GPL-3.0-only
//! Recent documents popover (GNOME Text Editor's Open menu) backed by
//! `~/.local/share/recently-used.xbel`.
//!
//! Entries are loaded on demand in a blocking task when the popover opens and
//! never polled. Opening or saving a file updates the same XBEL file off the
//! UI thread, sharing history with GNOME Text Editor.

use std::cmp::Reverse;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use cosmic::app::Task;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Length};
use cosmic::{Element, widget};

use crate::view::Look;

const MAX_ENTRIES: usize = 20;
const MAX_VISIBLE_ROWS: usize = 6;
const MAX_LIST_HEIGHT: f32 = 320.0;
const CARD_WIDTH: f32 = 320.0;

const APP_NAME: &str = "lume-edit";
const APP_EXEC: &str = "lume-edit %u";
/// Registered application names whose entries belong in the editor's recents.
const MATCHING_APPS: &[&str] = &["gnome-text-editor", "org.gnome.TextEditor", APP_NAME];

/// Serializes read-modify-write updates to `recently-used.xbel` when several
/// files are opened at once.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug)]
pub struct Entry {
    pub path: PathBuf,
    pub name: String,
    pub folder: String,
}

#[derive(Clone, Debug)]
pub enum Message {
    Toggle,
    Close,
    Loaded(Vec<Entry>),
    Query(String),
    Submit,
    Open(PathBuf),
    Browse,
    /// Swallows pointer presses on the card background so clicking padding or
    /// separators does not dismiss the popover.
    Swallow,
}

pub enum Action {
    None,
    Task(Task<crate::Message>),
    Close,
    Open(PathBuf),
    Browse,
}

pub struct State {
    open: bool,
    loaded: bool,
    query: String,
    entries: Vec<Entry>,
    search_id: widget::Id,
}

impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            loaded: false,
            query: String::new(),
            entries: Vec::new(),
            search_id: widget::Id::unique(),
        }
    }
}

impl State {
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// Closes the popover if open; returns `true` when it was open.
    pub fn close(&mut self) -> bool {
        if !self.open {
            return false;
        }
        self.open = false;
        self.query.clear();
        true
    }

    pub fn update(&mut self, message: Message) -> Action {
        match message {
            Message::Toggle => {
                if self.open {
                    self.close();
                    return Action::Close;
                }
                self.open = true;
                self.loaded = false;
                self.query.clear();
                let load = cosmic::task::future(async {
                    let entries = crate::disk::away(load_entries).await.unwrap_or_default();
                    crate::Message::Recent(Message::Loaded(entries))
                });
                let focus = widget::text_input::focus(self.search_id.clone());
                Action::Task(Task::batch([load, focus]))
            }
            Message::Close => {
                if self.close() { Action::Close } else { Action::None }
            }
            Message::Loaded(entries) => {
                self.entries = entries;
                self.loaded = true;
                Action::None
            }
            Message::Query(query) => {
                self.query = query;
                Action::None
            }
            Message::Submit => {
                let path = self.filtered().next().map(|e| e.path.clone());
                if let Some(path) = path {
                    self.close();
                    Action::Open(path)
                } else {
                    Action::None
                }
            }
            Message::Open(path) => {
                self.close();
                Action::Open(path)
            }
            Message::Browse => {
                self.close();
                Action::Browse
            }
            Message::Swallow => Action::None,
        }
    }

    pub fn view(&self, look: &Look) -> Element<'_, crate::Message> {
        if let Some(p) = &look.nevoa {
            let search = widget::text_input::text_input("Search documents…", &self.query)
                .id(self.search_id.clone())
                .padding([0, 0])
                .size(lume_ui::text::Style::Body.size())
                .style(crate::find::bare(*look))
                .on_input(|q| crate::Message::Recent(Message::Query(q)))
                .on_submit(|_| crate::Message::Recent(Message::Submit))
                .width(Length::Fill);
            let none = if !self.loaded {
                "Loading…"
            } else if self.query.trim().is_empty() {
                "No recent documents"
            } else {
                "No matching documents"
            };
            let card = crate::nevoa::recent_list(search, self.filtered().collect(), none, p);
            return crate::nevoa::under_bar(card, crate::Message::Recent(Message::Close), crate::Message::Recent(Message::Swallow));
        }
        let search = widget::container(
            widget::text_input::search_input("Search documents…", &self.query)
                .id(self.search_id.clone())
                .on_input(|q| crate::Message::Recent(Message::Query(q)))
                .on_clear(crate::Message::Recent(Message::Query(String::new())))
                .on_submit(|_| crate::Message::Recent(Message::Submit))
                .width(Length::Fill),
        )
        .padding([2, 2, 6, 2]);

        let rows: Vec<Element<'_, crate::Message>> = self
            .filtered()
            .map(|entry| {
                let mut labels = widget::column::with_capacity(2)
                    .push(widget::text::body(entry.name.as_str()).wrapping(Wrapping::None))
                    .spacing(1);
                if !entry.folder.is_empty() {
                    labels = labels.push(
                        widget::text::caption(entry.folder.as_str())
                            .wrapping(Wrapping::None)
                            .class(cosmic::style::Text::Custom(lume_ui::dim)),
                    );
                }
                widget::button::custom(widget::container(labels).width(Length::Fill).clip(true))
                    .width(Length::Fill)
                    .padding([6, 10])
                    .class(lume_ui::flat_class(0.0, lume_ui::tokens::RADIUS_POPOVER - 6.0))
                    .on_press(crate::Message::Recent(Message::Open(entry.path.clone())))
                    .into()
            })
            .collect();

        let body: Element<'_, crate::Message> = if !rows.is_empty() {
            let count = rows.len();
            let list = widget::column::with_children(rows).spacing(2).width(Length::Fill);
            if count > MAX_VISIBLE_ROWS {
                lume_ui::scroll::thin(list)
                    .width(Length::Fill)
                    .height(Length::Fixed(MAX_LIST_HEIGHT))
                    .into()
            } else {
                list.into()
            }
        } else if self.loaded {
            let empty = if self.query.trim().is_empty() {
                "No recent documents"
            } else {
                "No matching documents"
            };
            widget::container(widget::text::body(empty).class(cosmic::style::Text::Custom(lume_ui::dim)))
                .width(Length::Fill)
                .center_x(Length::Fill)
                .padding([16, 12])
                .into()
        } else {
            widget::Space::new().height(Length::Fixed(24.0)).into()
        };

        let browse = lume_ui::menu_item(
            "Browse Files…",
            "Ctrl+O".to_string(),
            crate::Message::Recent(Message::Browse),
        );

        let content = widget::column::with_children(vec![
            search.into(),
            body,
            lume_ui::separator(),
            browse,
        ])
        .width(Length::Fill);

        let card = lume_ui::popover_card(content).width(Length::Fixed(CARD_WIDTH));
        let card = widget::mouse_area(card).only_covers().on_press(crate::Message::Recent(Message::Swallow));

        lume_ui::told::called("Close the list", widget::mouse_area(
            widget::container(card)
                // Under the open button.
                .padding([lume_ui::framed::STRIP_H - 2.0, crate::chrome::OPEN_X, 0.0, 0.0])
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Alignment::End),
        )
        .on_press(crate::Message::Recent(Message::Close)))
    }

    fn filtered(&self) -> impl Iterator<Item = &Entry> {
        let needle = self.query.trim().to_lowercase();
        self.entries.iter().filter(move |entry| {
            needle.is_empty()
                || entry.name.to_lowercase().contains(&needle)
                || entry.folder.to_lowercase().contains(&needle)
        })
    }
}

/// Records `path` in `~/.local/share/recently-used.xbel` off the UI thread.
pub fn record(path: PathBuf) -> Task<crate::Message> {
    cosmic::iced::Task::future(async move {
        // The disk of the file is asked first, by who holds nothing up; the list
        // is written over where it is, which quitting is to wait for.
        let of = path.clone();
        if crate::disk::away(move || of.metadata().is_ok_and(|of| of.is_file())).await == Some(true) {
            let _ = tokio::task::spawn_blocking(move || record_blocking(&path)).await;
        }
    })
    .discard()
}

/// The crate only knows `~/.local/share/recently-used.xbel`; GLib (and so the
/// GNOME Text Editor) uses `$XDG_DATA_HOME/recently-used.xbel`. When the two
/// differ (an isolated test session) the file is left alone.
fn shared_with_glib() -> bool {
    match std::env::var_os("XDG_DATA_HOME").filter(|dir| !dir.is_empty()) {
        None => true,
        Some(dir) => std::env::home_dir().is_some_and(|home| PathBuf::from(dir) == home.join(".local/share")),
    }
}

fn record_blocking(path: &PathBuf) {
    if !shared_with_glib() {
        return;
    }
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if let Err(err) = recently_used_xbel::update_recently_used(
        path,
        APP_NAME.to_string(),
        APP_EXEC.to_string(),
        None,
    ) {
        log::debug!("failed to update recently-used.xbel for {}: {err}", path.display());
    }
}

pub fn load_entries() -> Vec<Entry> {
    if !shared_with_glib() {
        return Vec::new();
    }
    let recent = match recently_used_xbel::parse_file() {
        Ok(recent) => recent,
        Err(recently_used_xbel::Error::DoesNotExist) => return Vec::new(),
        Err(recently_used_xbel::Error::Read(err)) if err.kind() == std::io::ErrorKind::NotFound => {
            return Vec::new();
        }
        Err(err) => {
            log::warn!("failed to read recently-used.xbel: {err}");
            return Vec::new();
        }
    };

    let mut ranked: Vec<((i64, u32), Entry)> = recent
        .bookmarks
        .into_iter()
        .filter_map(|bookmark| {
            let apps = &bookmark.info.as_ref()?.metadata.applications.applications;
            let mut app_ts: Option<(i64, u32)> = None;
            let mut matched = false;
            for app in apps {
                if MATCHING_APPS.contains(&app.name.as_str()) {
                    matched = true;
                    if let Some(ts) = parse_rfc3339(&app.modified) {
                        app_ts = Some(app_ts.map_or(ts, |prev| prev.max(ts)));
                    }
                }
            }
            if !matched {
                return None;
            }

            let url = url::Url::parse(&bookmark.href).ok()?;
            if url.scheme() != "file" {
                return None;
            }
            let path = url.to_file_path().ok()?;
            if !path.is_file() {
                return None;
            }

            let name = path.file_name()?.to_string_lossy().into_owned();
            let folder = path.parent().map(tilde).unwrap_or_default();
            let timestamp = [
                parse_rfc3339(&bookmark.visited),
                parse_rfc3339(&bookmark.modified),
                app_ts,
            ]
            .into_iter()
            .flatten()
            .max()
            .unwrap_or((0, 0));

            Some((timestamp, Entry { path, name, folder }))
        })
        .collect();

    ranked.sort_by_key(|(ts, _)| Reverse(*ts));

    let mut seen = HashSet::with_capacity(MAX_ENTRIES);
    let mut entries = Vec::with_capacity(MAX_ENTRIES);
    for (_, entry) in ranked {
        if seen.insert(entry.path.clone()) {
            entries.push(entry);
            if entries.len() >= MAX_ENTRIES {
                break;
            }
        }
    }
    entries
}

fn tilde(dir: &Path) -> String {
    if let Some(home) = std::env::home_dir()
        && let Ok(rest) = dir.strip_prefix(&home)
    {
        return if rest.as_os_str().is_empty() {
            "~".into()
        } else {
            format!("~/{}", rest.display())
        };
    }
    dir.display().to_string()
}

/// Parses an RFC 3339 timestamp (`YYYY-MM-DDTHH:MM:SS[.frac](Z|±HH:MM)`) into
/// `(unix_seconds, nanoseconds)` for recency sorting without extra crates.
fn parse_rfc3339(s: &str) -> Option<(i64, u32)> {
    let b = s.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || !matches!(b[10], b'T' | b't' | b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let min: i64 = s[14..16].parse().ok()?;
    let sec: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || min > 59 || sec > 60 {
        return None;
    }

    let mut rest = &s[19..];
    let mut nanos: u32 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits = after_dot.bytes().take_while(|c| c.is_ascii_digit()).count();
        let mut mul = 100_000_000u32;
        for &ch in &after_dot.as_bytes()[..digits.min(9)] {
            nanos += u32::from(ch - b'0') * mul;
            mul /= 10;
        }
        rest = &after_dot[digits..];
    }

    let tz_offset: i64 = if rest.eq_ignore_ascii_case("z") {
        0
    } else if rest.len() == 6
        && (rest.starts_with('+') || rest.starts_with('-'))
        && rest.as_bytes()[3] == b':'
    {
        let sign = if rest.starts_with('+') { 1 } else { -1 };
        let th: i64 = rest[1..3].parse().ok()?;
        let tm: i64 = rest[4..6].parse().ok()?;
        sign * (th * 3600 + tm * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs = days * 86_400 + hour * 3600 + min * 60 + sec - tz_offset;
    Some((secs, nanos))
}

/// Days since 1970-01-01 (Howard Hinnant's civil-to-days algorithm).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m = i64::from(month);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}
