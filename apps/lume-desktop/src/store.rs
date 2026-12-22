// SPDX-License-Identifier: GPL-3.0-only
//! What is kept between sessions: per monitor, its widgets and where the
//! icons were put. `$XDG_STATE_HOME/lumeos/desktop.json`, written whole to a
//! temporary file and renamed over the old one.
//!
//! A file that is there but cannot be read (or is not what it should be)
//! is never written over: the session goes on with nothing kept, and
//! nothing is saved until the desktop starts again with a file it can read.
//!
//! A monitor is known by its make and model, so that its things come back
//! when it is turned off and on, or plugged into another port; its
//! connector only tells two of the same apart.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::layout::Spot;
use crate::widgets::{Kind, Span};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub monitors: BTreeMap<String, Monitor>,
    /// The next widget's id.
    pub next_id: u64,
    /// The order the icons are kept in (the desktop menu's «Sort By»).
    #[serde(skip_serializing_if = "Sort::is_none")]
    pub sort: Sort,
    /// The file was there and could not be read: it is not written over.
    #[serde(skip)]
    pub unreadable: bool,
}

/// The order the icons are kept in: where they were put (`None`), or one
/// that a new file takes its place in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sort {
    #[default]
    None,
    Name,
    Kind,
    Modified,
    Size,
}

impl Sort {
    pub fn is_none(&self) -> bool {
        *self == Sort::None
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Monitor {
    pub widgets: Vec<Placed>,
    /// File name to (column from the right, row from the top).
    pub icons: BTreeMap<String, (u16, u16)>,
    /// The connector it was last seen on: which of two twins had it.
    pub connector: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    pub id: u64,
    pub kind: Kind,
    pub span: Span,
    pub spot: Spot,
    /// Turned off in Settings: kept, with its place, but not shown.
    #[serde(default, skip_serializing_if = "is_false")]
    pub hidden: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// The key of a monitor: its make and model, and the connector when two
/// monitors connected now share them, or when it has neither (a display
/// without EDID says "Unknown").
pub fn monitor_key(make: &str, model: &str, connector: &str, twins: bool) -> String {
    fn known(s: &str) -> &str {
        let s = s.trim();
        if s.eq_ignore_ascii_case("unknown") { "" } else { s }
    }
    let name = [known(make), known(model)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ");
    match (name.is_empty(), twins) {
        (true, _) => format!("@{connector}"),
        (false, false) => name,
        (false, true) => format!("{name} @{connector}"),
    }
}

/// A connected screen, as its key is chosen.
#[derive(Debug, Clone, Copy)]
pub struct Seen<'a> {
    pub make: &'a str,
    pub model: &'a str,
    pub connector: Option<&'a str>,
}

impl Store {
    /// The key of screen `i` among the `screens` connected now. When a twin
    /// is plugged in, the one of the two that had the plain key keeps it (the
    /// one on the connector it was last seen on, or else the first of the
    /// two), so that its things do not vanish.
    pub fn key_for(&self, screens: &[Seen], i: usize) -> String {
        let s = screens[i];
        let twin = |o: &Seen| o.make == s.make && o.model == s.model;
        let twins = screens.iter().enumerate().any(|(j, o)| j != i && twin(o));
        let connector = s.connector.unwrap_or("?");
        let own = monitor_key(s.make, s.model, connector, twins);
        if !twins || self.monitors.contains_key(&own) {
            return own;
        }
        let plain = monitor_key(s.make, s.model, connector, false);
        let Some(m) = self.monitors.get(&plain) else { return own };
        let on_its_connector = screens.iter().any(|o| twin(o) && o.connector.is_some() && o.connector == m.connector.as_deref());
        let first = screens.iter().position(twin) == Some(i);
        if m.connector.as_deref() == Some(connector) || (!on_its_connector && first) { plain } else { own }
    }
}

pub fn path() -> PathBuf {
    let state = std::env::var_os("XDG_STATE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"));
    state.join("lumeos/desktop.json")
}

impl Store {
    pub fn load() -> Store {
        Store::load_from(&path())
    }

    /// No file: nothing kept yet. A file that cannot be read: nothing kept,
    /// and it is left as it is (`unreadable`).
    fn load_from(path: &std::path::Path) -> Store {
        let raw = match std::fs::read_to_string(path) {
            Ok(raw) => raw,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Store::default(),
            Err(e) => {
                log::warn!("{}: {e}; it will not be written over", path.display());
                return Store { unreadable: true, ..Store::default() };
            }
        };
        match serde_json::from_str(&raw) {
            Ok(store) => store,
            Err(e) => {
                log::warn!("{}: {e}; it will not be written over", path.display());
                Store { unreadable: true, ..Store::default() }
            }
        }
    }

    pub fn save(&self) {
        self.save_to(&path());
    }

    fn save_to(&self, path: &std::path::Path) {
        if self.unreadable {
            static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !SAID.swap(true, std::sync::atomic::Ordering::Relaxed) {
                log::warn!("{} could not be read: nothing is saved this session", path.display());
            }
            return;
        }
        if let Err(e) = self.write(path) {
            log::warn!("saving {}: {e}", path.display());
        }
    }

    fn write(&self, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let raw = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        let tmp = path.with_extension(format!("json.{}", std::process::id()));
        // One left by a crash of a process with the same id is ours to drop;
        // anything else in its place (a link) is never written through.
        let _ = std::fs::remove_file(&tmp);
        let written = (|| {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            f.write_all(raw.as_bytes())?;
            f.sync_all()?;
            std::fs::rename(&tmp, path)
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written
    }

    pub fn monitor(&mut self, key: &str) -> &mut Monitor {
        self.monitors.entry(key.to_string()).or_default()
    }

    pub fn take_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Corner;

    #[test]
    fn monitors_are_known_by_make_and_model() {
        assert_eq!(monitor_key("Samsung", "U28E590", "HDMI-A-1", false), "Samsung U28E590");
        assert_eq!(monitor_key("Samsung", "U28E590", "DP-2", true), "Samsung U28E590 @DP-2");
        assert_eq!(monitor_key("", " ", "Virtual-1", false), "@Virtual-1");
        assert_eq!(monitor_key("Unknown", "Unknown", "Virtual-1", true), "@Virtual-1");
        // Only one of the two known: no space left over.
        assert_eq!(monitor_key("Unknown", "U28E590", "DP-1", false), "U28E590");
        assert_eq!(monitor_key("Samsung", "", "DP-1", true), "Samsung @DP-1");
    }

    #[test]
    fn a_twin_plugged_in_does_not_take_the_screens_things_away() {
        let mut s = Store::default();
        s.monitor("Dell P2419H").connector = Some("DP-2".into());
        s.monitor("Dell P2419H").icons.insert("a".into(), (0, 0));
        let one = |c: &'static str| Seen { make: "Dell", model: "P2419H", connector: Some(c) };
        // Alone, it is the plain key.
        assert_eq!(s.key_for(&[one("DP-2")], 0), "Dell P2419H");
        // A twin comes: the one on DP-2 keeps the plain key, the new one gets its own.
        let both = [one("DP-1"), one("DP-2")];
        assert_eq!(s.key_for(&both, 1), "Dell P2419H");
        assert_eq!(s.key_for(&both, 0), "Dell P2419H @DP-1");
        // Moved to another port, with its twin: the first of the two keeps it.
        let moved = [one("HDMI-A-1"), one("DP-3")];
        assert_eq!(s.key_for(&moved, 0), "Dell P2419H");
        assert_eq!(s.key_for(&moved, 1), "Dell P2419H @DP-3");
    }

    #[test]
    fn the_store_reads_back_what_it_wrote() {
        let mut s = Store::default();
        let id = s.take_id();
        let m = s.monitor("Samsung U28E590");
        m.widgets.push(Placed { id, kind: Kind::Clock, span: Span::M, spot: Spot { corner: Corner::TopLeft, dx: 2, dy: 3 }, hidden: false });
        m.widgets.push(Placed { id: 9, kind: Kind::System, span: Span::S, spot: Spot { corner: Corner::BottomRight, dx: 0, dy: 0 }, hidden: true });
        m.icons.insert("notas.txt".into(), (0, 4));
        let raw = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Store>(&raw).unwrap(), s);
        // Missing fields are defaults, so an older file still loads.
        assert_eq!(serde_json::from_str::<Store>("{}").unwrap(), Store::default());
        // A widget from before `hidden` existed is shown.
        let old = r#"{"monitors":{"a":{"widgets":[{"id":1,"kind":"clock","span":"M","spot":{"corner":"top_left","dx":0,"dy":0}}]}}}"#;
        assert!(!serde_json::from_str::<Store>(old).unwrap().monitors["a"].widgets[0].hidden);
        // Shown ones are written as before.
        assert!(!raw.contains("\"hidden\":false"));
    }

    #[test]
    fn a_file_it_cannot_read_is_never_written_over() {
        let dir = std::env::temp_dir().join(format!("lume-desktop-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("desktop.json");
        // None yet: nothing kept, and it is written.
        let mut s = Store::load_from(&file);
        assert!(!s.unreadable);
        s.monitor("a").icons.insert("x".into(), (0, 0));
        s.save_to(&file);
        assert_eq!(Store::load_from(&file), s);
        // Broken (half written by something else, say): left as it is.
        std::fs::write(&file, "{\"monitors\": {\"a\": ").unwrap();
        let mut s = Store::load_from(&file);
        assert!(s.unreadable && s.monitors.is_empty());
        s.monitor("b").icons.insert("y".into(), (1, 1));
        s.save_to(&file);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "{\"monitors\": {\"a\": ");
        // Not JSON of a store at all: the same.
        std::fs::write(&file, "[1, 2]").unwrap();
        assert!(Store::load_from(&file).unreadable);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
