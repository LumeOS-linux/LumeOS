// SPDX-License-Identifier: GPL-3.0-only
//! The view settings Nautilus keeps in GSettings, shared with it: the zoom of
//! each view, the list's visible columns and their order, the tree, the
//! default view and sort, hidden files and folders first. Read, written and
//! watched through the `gsettings` and `dconf` tools (no GLib in this app),
//! so a change in either file manager shows in the other.

use std::any::TypeId;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};

use cosmic::iced::futures::{SinkExt, channel::mpsc as futures_mpsc, executor};
use cosmic::iced::{Subscription, stream};

pub const LIST: &str = "org.gnome.nautilus.list-view";
pub const ICON: &str = "org.gnome.nautilus.icon-view";
pub const PREFS: &str = "org.gnome.nautilus.preferences";
pub const CHOOSER: &str = "org.gtk.gtk4.Settings.FileChooser";
pub const WINDOW: &str = "org.gnome.nautilus.window-state";
pub const INTERFACE: &str = "org.gnome.desktop.interface";

/// The list's zoom levels, as Nautilus names them.
pub const LIST_ZOOM: [&str; 3] = ["small", "medium", "large"];
/// The grid's zoom levels, as Nautilus names them.
pub const GRID_ZOOM: [&str; 5] = ["small", "small-plus", "medium", "large", "extra-large"];

/// What Nautilus's settings say, with its schema defaults where a key is
/// missing (Nautilus not installed, or the key never set).
#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub list_zoom: u8,
    pub grid_zoom: u8,
    pub visible_columns: Vec<String>,
    pub column_order: Vec<String>,
    pub use_tree_view: bool,
    pub grid_view: bool,
    pub sort_order: String,
    pub sort_reversed: bool,
    pub show_hidden: bool,
    pub folders_first: bool,
    /// Nautilus's window opens maximized, else at this size.
    pub maximized: bool,
    pub initial_size: (f32, f32),
    /// GNOME's icon theme: the one Nautilus draws every icon from.
    pub icon_theme: Option<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            list_zoom: 1,
            grid_zoom: 2,
            visible_columns: strv(&["name", "size", "date_modified", "starred"]),
            column_order: strv(&[
                "name",
                "size",
                "type",
                "owner",
                "group",
                "permissions",
                "detailed_type",
                "date_modified",
                "date_accessed",
                "date_created",
                "recency",
                "starred",
            ]),
            use_tree_view: false,
            grid_view: true,
            sort_order: "name".into(),
            sort_reversed: false,
            show_hidden: false,
            folders_first: true,
            maximized: false,
            initial_size: (890.0, 550.0),
            icon_theme: None,
        }
    }
}

fn strv(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

/// Reads every key at once (one `gsettings` run per schema). Blocking: call
/// it off the UI thread, or once at startup.
pub fn read() -> Settings {
    let mut s = Settings::default();
    for schema in [LIST, ICON, PREFS, CHOOSER, WINDOW, INTERFACE] {
        let Ok(out) = Command::new("gsettings").args(["list-recursively", schema]).stderr(Stdio::null()).output() else {
            continue;
        };
        if !out.status.success() {
            continue;
        }
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let mut parts = line.splitn(3, ' ');
            let (Some(sch), Some(key), Some(value)) = (parts.next(), parts.next(), parts.next()) else {
                continue;
            };
            apply(&mut s, sch, key, value);
        }
    }
    s
}

fn apply(s: &mut Settings, schema: &str, key: &str, value: &str) {
    match (schema, key) {
        (LIST, "default-zoom-level") => {
            if let Some(i) = LIST_ZOOM.iter().position(|z| *z == parse_str(value)) {
                s.list_zoom = i as u8;
            }
        }
        (ICON, "default-zoom-level") => {
            if let Some(i) = GRID_ZOOM.iter().position(|z| *z == parse_str(value)) {
                s.grid_zoom = i as u8;
            }
        }
        (LIST, "default-visible-columns") => s.visible_columns = parse_strv(value),
        (LIST, "default-column-order") => s.column_order = parse_strv(value),
        (LIST, "use-tree-view") => s.use_tree_view = value.trim() == "true",
        (PREFS, "default-folder-viewer") => s.grid_view = parse_str(value) == "icon-view",
        (PREFS, "default-sort-order") => s.sort_order = parse_str(value),
        (PREFS, "default-sort-in-reverse-order") => s.sort_reversed = value.trim() == "true",
        (CHOOSER, "show-hidden") => s.show_hidden = value.trim() == "true",
        (CHOOSER, "sort-directories-first") => s.folders_first = value.trim() == "true",
        (WINDOW, "maximized") => s.maximized = value.trim() == "true",
        (INTERFACE, "icon-theme") => s.icon_theme = Some(parse_str(value)).filter(|t| !t.is_empty()),
        (WINDOW, "initial-size") => {
            let v = value.trim().trim_start_matches('(').trim_end_matches(')');
            if let Some((w, h)) = v.split_once(',')
                && let (Ok(w), Ok(h)) = (w.trim().parse::<f32>(), h.trim().parse::<f32>())
            {
                s.initial_size = (w, h);
            }
        }
        _ => {}
    }
}

/// `'medium'` → `medium`.
fn parse_str(value: &str) -> String {
    let v = value.trim();
    v.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')).unwrap_or(v).to_string()
}

/// `['name', 'size']` (or `@as []`) → `["name", "size"]`.
fn parse_strv(value: &str) -> Vec<String> {
    let v = value.trim().trim_start_matches("@as").trim();
    let v = v.strip_prefix('[').and_then(|v| v.strip_suffix(']')).unwrap_or("");
    v.split(',').map(parse_str).filter(|s| !s.is_empty()).collect()
}

fn format_strv(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|s| format!("'{}'", s.replace('\'', ""))).collect();
    format!("[{}]", quoted.join(", "))
}

/// Writes one key in the background (dconf's writer does the rest).
pub fn set(schema: &'static str, key: &'static str, value: String) {
    std::thread::spawn(move || {
        let status = Command::new("gsettings")
            .args(["set", schema, key, &value])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
        if !status.is_ok_and(|s| s.success()) {
            log::warn!("gsettings set {schema} {key} {value} failed");
        }
    });
}

pub fn set_list_zoom(level: u8) {
    set(LIST, "default-zoom-level", format!("'{}'", LIST_ZOOM[usize::from(level).min(2)]));
}

pub fn set_grid_zoom(level: u8) {
    set(ICON, "default-zoom-level", format!("'{}'", GRID_ZOOM[usize::from(level).min(4)]));
}

pub fn set_columns(visible: &[String], order: &[String]) {
    set(LIST, "default-visible-columns", format_strv(visible));
    set(LIST, "default-column-order", format_strv(order));
}

pub fn set_show_hidden(on: bool) {
    set(CHOOSER, "show-hidden", on.to_string());
}

/// What Nautilus keeps about one folder in its GVfs metadata: its sort,
/// and its own columns ("Only Apply to Current Folder").
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FolderMeta {
    pub sort_by: Option<String>,
    pub sort_reversed: Option<bool>,
    pub visible_columns: Option<Vec<String>>,
    pub column_order: Option<Vec<String>>,
}

const META_SORT_BY: &str = "metadata::nautilus-icon-view-sort-by";
const META_SORT_REVERSED: &str = "metadata::nautilus-icon-view-sort-reversed";
const META_VISIBLE: &str = "metadata::nautilus-list-view-visible-columns";
const META_ORDER: &str = "metadata::nautilus-list-view-column-order";

/// Reads a folder's metadata (`gio info`). Blocking: run it off the UI thread.
pub fn folder_meta(dir: &std::path::Path) -> FolderMeta {
    let mut meta = FolderMeta::default();
    let Ok(out) = Command::new("gio").arg("info").args(["-a", "metadata::*"]).arg(dir).stderr(Stdio::null()).output()
    else {
        return meta;
    };
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Some((key, value)) = line.trim().split_once(": ") else { continue };
        match key {
            META_SORT_BY => meta.sort_by = Some(value.trim().to_string()),
            META_SORT_REVERSED => meta.sort_reversed = Some(value.trim() == "true"),
            META_VISIBLE => meta.visible_columns = Some(parse_gio_strv(value)),
            META_ORDER => meta.column_order = Some(parse_gio_strv(value)),
            _ => {}
        }
    }
    meta
}

/// `gio info` prints a string list as `[a, b, c]`.
fn parse_gio_strv(value: &str) -> Vec<String> {
    let v = value.trim();
    let v = v.strip_prefix('[').and_then(|v| v.strip_suffix(']')).unwrap_or(v);
    v.split(',').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

/// `gio set [opts] DIR ATTRIBUTE [VALUE…]` in the background.
fn gio_set(dir: std::path::PathBuf, opts: &'static [&'static str], rest: Vec<String>) {
    std::thread::spawn(move || {
        let ok = Command::new("gio")
            .arg("set")
            .args(opts)
            .arg(&dir)
            .args(&rest)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            log::warn!("gio set {} {rest:?} failed", dir.display());
        }
    });
}

/// Saves a folder's sort, as Nautilus does whenever it changes.
pub fn set_folder_sort(dir: std::path::PathBuf, by: &str, reversed: bool) {
    gio_set(dir.clone(), &["-t", "string"], vec![META_SORT_BY.into(), by.into()]);
    gio_set(dir, &["-t", "string"], vec![META_SORT_REVERSED.into(), reversed.to_string()]);
}

/// Gives a folder its own columns, or (`None`) takes them away.
pub fn set_folder_columns(dir: std::path::PathBuf, columns: Option<(Vec<String>, Vec<String>)>) {
    match columns {
        Some((visible, order)) => {
            gio_set(dir.clone(), &["-t", "stringv"], std::iter::once(META_VISIBLE.to_string()).chain(visible).collect());
            gio_set(dir, &["-t", "stringv"], std::iter::once(META_ORDER.to_string()).chain(order).collect());
        }
        None => {
            gio_set(dir.clone(), &["-d"], vec![META_VISIBLE.into()]);
            gio_set(dir, &["-d"], vec![META_ORDER.into()]);
        }
    }
}

/// Fires whenever one of these settings changes, here or in Nautilus
/// (`dconf watch`, so nothing runs while nothing changes).
pub fn subscription() -> Subscription<()> {
    struct Watch;
    Subscription::run_with(TypeId::of::<Watch>(), |_| {
        stream::channel(8, |out: futures_mpsc::Sender<()>| async move {
            std::thread::spawn(move || watch(out));
            std::future::pending::<()>().await;
        })
    })
}

fn watch(mut out: futures_mpsc::Sender<()>) {
    let Ok(mut child) = Command::new("dconf")
        .args(["watch", "/"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        return;
    };
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if line.starts_with("/org/gnome/nautilus/")
            || line.starts_with("/org/gtk/gtk4/settings/file-chooser/")
            || line.starts_with("/org/gnome/desktop/interface/icon-theme")
        {
            if executor::block_on(out.send(())).is_err() {
                break;
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gsettings_values() {
        assert_eq!(parse_str("'medium'"), "medium");
        assert_eq!(parse_strv("['name', 'size', 'date_modified']"), ["name", "size", "date_modified"]);
        assert!(parse_strv("@as []").is_empty());
        let mut s = Settings::default();
        apply(&mut s, LIST, "default-zoom-level", "'large'");
        apply(&mut s, ICON, "default-zoom-level", "'small'");
        apply(&mut s, LIST, "use-tree-view", "true");
        apply(&mut s, PREFS, "default-folder-viewer", "'list-view'");
        assert_eq!((s.list_zoom, s.grid_zoom, s.use_tree_view, s.grid_view), (2, 0, true, false));
        assert_eq!(format_strv(&strv(&["name", "size"])), "['name', 'size']");
    }
}
