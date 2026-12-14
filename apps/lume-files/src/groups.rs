// SPDX-License-Identifier: GPL-3.0-only
//! The Finder's Use Groups / Group By: the listing split into groups, each
//! under a header, in the order the Finder gives them (dates newest first,
//! sizes largest first, the rest by name), the items inside each group in
//! the sort's order. Only top-level items are grouped: in the list tree an
//! expanded folder's rows stay under it.
//!
//! The Finder also groups by Date Added and by Tags; neither exists here
//! (no file system keeps when an item was added to a folder, and there are
//! no tags yet), so they are not offered.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, LazyLock, RwLock};
use std::time::SystemTime;

use chrono::{DateTime, Datelike, Local, NaiveDate};
use cosmic_files::item::Item;

/// What the listing is grouped by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum GroupBy {
    #[default]
    None,
    Name,
    Kind,
    Application,
    LastOpened,
    Modified,
    Created,
    Size,
}

impl GroupBy {
    /// The Group By menu, in the Finder's order.
    pub const MENU: [GroupBy; 8] = [
        Self::None,
        Self::Name,
        Self::Kind,
        Self::Application,
        Self::LastOpened,
        Self::Modified,
        Self::Created,
        Self::Size,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None",
            Self::Name => "Name",
            Self::Kind => "Kind",
            Self::Application => "Application",
            Self::LastOpened => "Date Last Opened",
            Self::Modified => "Date Modified",
            Self::Created => "Date Created",
            Self::Size => "Size",
        }
    }
}

/// Where a group goes among the others, and its header.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Key {
    pub rank: u32,
    pub label: Cow<'static, str>,
}

impl Key {
    const fn fixed(rank: u32, label: &'static str) -> Self {
        Self { rank, label: Cow::Borrowed(label) }
    }
}

/// A group's header, before the row at `at` (a position in `visible`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Head {
    pub at: usize,
    pub label: Cow<'static, str>,
}

/// The default app of each type (mime essence → app name), for grouping by
/// Application; the app fills it from its mime app cache.
static DEFAULT_APPS: LazyLock<RwLock<Arc<HashMap<String, String>>>> = LazyLock::new(Default::default);

/// The types `default_apps` has no answer for yet.
pub fn unknown_types<'a>(items: impl Iterator<Item = &'a Item>) -> Vec<String> {
    let known = DEFAULT_APPS.read().map(|m| m.clone()).unwrap_or_default();
    let mut out: Vec<String> = items
        .map(|i| i.mime.essence_str())
        .filter(|e| !known.contains_key(*e))
        .map(str::to_string)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// Adds the default app of each type ("" for none).
pub fn learn_default_apps(apps: impl IntoIterator<Item = (String, String)>) {
    if let Ok(mut map) = DEFAULT_APPS.write() {
        let mut next = (**map).clone();
        next.extend(apps);
        *map = Arc::new(next);
    }
}

/// The group `item` belongs to.
pub fn key(item: &Item, by: GroupBy, today: NaiveDate) -> Key {
    match by {
        GroupBy::None => Key::fixed(0, ""),
        GroupBy::Name => name_key(&item.display_name),
        GroupBy::Kind => kind_key(item),
        GroupBy::Application => {
            let apps = DEFAULT_APPS.read().map(|m| m.clone()).unwrap_or_default();
            match apps.get(item.mime.essence_str()).filter(|n| !n.is_empty()) {
                Some(name) => Key { rank: 0, label: Cow::Owned(name.clone()) },
                None => Key::fixed(1, "Other"),
            }
        }
        GroupBy::LastOpened => date_key(crate::tab::item_accessed(item), today),
        GroupBy::Modified => date_key(crate::tab::item_modified(item), today),
        GroupBy::Created => date_key(crate::tab::item_created(item), today),
        GroupBy::Size if item.metadata.is_dir() => Key::fixed(9, "Folders"),
        GroupBy::Size => size_key(crate::tab::item_size_key(item)),
    }
}

/// By the first letter; digits together, the rest last.
fn name_key(name: &str) -> Key {
    match name.chars().next() {
        Some(c) if c.is_ascii_digit() => Key::fixed(0, "0 – 9"),
        Some(c) if c.is_alphabetic() => {
            let upper: String = c.to_uppercase().collect();
            Key { rank: 1, label: Cow::Owned(upper) }
        }
        _ => Key::fixed(2, "Other"),
    }
}

/// The Finder's kinds: broad families, by name, Other last.
fn kind_key(item: &Item) -> Key {
    if item.metadata.is_dir() || item.mime == "inode/directory" {
        return Key::fixed(0, "Folders");
    }
    let essence = item.mime.essence_str();
    let ty = item.mime.type_().as_str();
    let sub = item.mime.subtype().as_str();
    let label = match essence {
        "application/pdf" => "PDF Documents",
        "application/zip"
        | "application/x-tar"
        | "application/gzip"
        | "application/x-gzip"
        | "application/x-xz"
        | "application/zstd"
        | "application/x-zstd"
        | "application/x-7z-compressed"
        | "application/x-compressed-tar"
        | "application/x-bzip2"
        | "application/vnd.rar"
        | "application/x-rar" => "Archives",
        "text/csv" | "application/vnd.ms-excel" => "Spreadsheets",
        "application/vnd.ms-powerpoint" => "Presentations",
        "application/x-executable"
        | "application/x-pie-executable"
        | "application/vnd.appimage"
        | "application/x-desktop" => "Applications",
        "application/x-shellscript"
        | "text/x-shellscript"
        | "text/x-rust"
        | "text/rust"
        | "text/x-python"
        | "text/x-csrc"
        | "text/x-chdr"
        | "text/x-c++src"
        | "text/javascript"
        | "application/javascript"
        | "application/json"
        | "application/xml"
        | "text/xml"
        | "text/css"
        | "text/html"
        | "application/toml"
        | "text/x-toml"
        | "application/x-yaml"
        | "text/yaml"
        | "text/x-yaml" => "Developer",
        "application/msword" | "application/rtf" => "Documents",
        _ if sub.contains("spreadsheet") => "Spreadsheets",
        _ if sub.contains("presentation") => "Presentations",
        _ if sub.contains("wordprocessing") || sub.contains("opendocument.text") => "Documents",
        _ => match ty {
            "image" => "Images",
            "video" => "Movies",
            "audio" => "Music",
            "font" => "Fonts",
            "text" => "Documents",
            _ => return Key::fixed(2, "Other"),
        },
    };
    Key::fixed(1, label)
}

/// Today, Yesterday, the previous 7 and 30 days, this year's months, then
/// the years before; newest first.
fn date_key(time: Option<SystemTime>, today: NaiveDate) -> Key {
    let Some(time) = time else { return Key::fixed(u32::MAX, "Unknown") };
    let day = DateTime::<Local>::from(time).date_naive();
    let ago = (today - day).num_days();
    match ago {
        ..=0 => Key::fixed(0, "Today"),
        1 => Key::fixed(1, "Yesterday"),
        2..=7 => Key::fixed(2, "Previous 7 Days"),
        8..=30 => Key::fixed(3, "Previous 30 Days"),
        _ if day.year() == today.year() => {
            let month = chrono::Month::try_from(day.month() as u8).map_or("", |m| m.name());
            Key { rank: 100 + 12 - day.month(), label: Cow::Borrowed(month) }
        }
        _ => Key {
            rank: 1000 + today.year().saturating_sub(day.year()).max(0) as u32,
            label: Cow::Owned(day.year().to_string()),
        },
    }
}

/// Largest first.
fn size_key(bytes: u64) -> Key {
    const KB: u64 = 1000;
    const MB: u64 = KB * 1000;
    const GB: u64 = MB * 1000;
    match bytes {
        GB.. => Key::fixed(0, "1 GB or Larger"),
        x if x >= 100 * MB => Key::fixed(1, "100 MB – 1 GB"),
        x if x >= MB => Key::fixed(2, "1 MB – 100 MB"),
        x if x >= 100 * KB => Key::fixed(3, "100 KB – 1 MB"),
        x if x > 0 => Key::fixed(4, "Smaller than 100 KB"),
        _ => Key::fixed(5, "Zero KB"),
    }
}

/// Today, for the date groups.
pub fn today() -> NaiveDate {
    Local::now().date_naive()
}

/// Reorders `visible` into groups (each top-level item with the rows nested
/// under it, by `depth`), keeping the order inside each group, and returns
/// the headers.
pub fn arrange(visible: &mut Vec<usize>, depth: impl Fn(usize) -> u16, key: impl Fn(usize) -> Key) -> Vec<Head> {
    // Each top-level row with its nested rows: (key, first, end) in `visible`.
    let mut runs: Vec<(Key, usize, usize)> = Vec::new();
    for (pos, &i) in visible.iter().enumerate() {
        if depth(i) == 0 || runs.is_empty() {
            runs.push((key(i), pos, pos + 1));
        } else if let Some(last) = runs.last_mut() {
            last.2 = pos + 1;
        }
    }
    // Stable: the sort's order holds inside each group.
    runs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut out = Vec::with_capacity(visible.len());
    let mut heads: Vec<Head> = Vec::new();
    for (key, first, end) in runs {
        if heads.last().is_none_or(|h| h.label != key.label) {
            heads.push(Head { at: out.len(), label: key.label });
        }
        out.extend_from_slice(&visible[first..end]);
    }
    *visible = out;
    heads
}

/// Where each grid row starts in `visible` (and, last, its end): a group
/// starts on a row of its own.
pub fn grid_row_starts(len: usize, heads: &[Head], columns: usize) -> Vec<usize> {
    let columns = columns.max(1);
    let mut bounds: Vec<usize> = heads.iter().map(|h| h.at).filter(|&a| a < len).collect();
    if bounds.first() != Some(&0) {
        bounds.insert(0, 0);
    }
    bounds.push(len);
    let mut starts = Vec::with_capacity(len / columns + bounds.len());
    for pair in bounds.windows(2) {
        starts.extend((pair[0]..pair[1]).step_by(columns));
    }
    starts.push(len);
    starts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn groups_keep_the_sort_inside_and_nested_rows_under_their_folder() {
        // Items 0..6: 0 "b" (dir, expanded: 1, 2 nested), 3 "a", 4 "c", 5 "1".
        let depth = |i: usize| if i == 1 || i == 2 { 1 } else { 0 };
        let group = |i: usize| match i {
            0 | 3 => Key::fixed(1, "Letters"),
            5 => Key::fixed(0, "Digits"),
            _ => Key::fixed(2, "Other"),
        };
        let mut visible = vec![0, 1, 2, 3, 4, 5];
        let heads = arrange(&mut visible, depth, group);
        assert_eq!(visible, [5, 0, 1, 2, 3, 4]);
        assert_eq!(
            heads,
            [
                Head { at: 0, label: "Digits".into() },
                Head { at: 1, label: "Letters".into() },
                Head { at: 5, label: "Other".into() },
            ]
        );
    }

    #[test]
    fn a_group_starts_a_grid_row() {
        let heads = [Head { at: 0, label: "A".into() }, Head { at: 5, label: "B".into() }];
        assert_eq!(grid_row_starts(7, &heads, 3), [0, 3, 5, 7]);
        assert_eq!(grid_row_starts(7, &[], 3), [0, 3, 6, 7]);
    }

    #[test]
    fn dates_and_sizes_group_as_the_finder_does() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        let at = |y, m, d| {
            let t = NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(12, 0, 0).unwrap();
            Some(SystemTime::from(t.and_local_timezone(Local).unwrap()))
        };
        assert_eq!(date_key(at(2026, 12, 12), today).label, "Today");
        assert_eq!(date_key(at(2026, 12, 11), today).label, "Yesterday");
        assert_eq!(date_key(at(2026, 12, 6), today).label, "Previous 7 Days");
        assert_eq!(date_key(at(2026, 11, 20), today).label, "Previous 30 Days");
        assert_eq!(date_key(at(2026, 3, 1), today).label, "March");
        assert_eq!(date_key(at(2024, 3, 1), today).label, "2024");
        assert!(date_key(at(2026, 3, 1), today) < date_key(at(2026, 2, 1), today));
        assert!(date_key(at(2025, 3, 1), today) < date_key(at(2024, 3, 1), today));
        assert_eq!(size_key(5_000_000).label, "1 MB – 100 MB");
        assert!(size_key(2_000_000_000) < size_key(5));
        assert_eq!(name_key("4 notes").label, "0 – 9");
        assert_eq!(name_key("éclair").label, "É");
    }
}
