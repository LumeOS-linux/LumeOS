// SPDX-License-Identifier: GPL-3.0-only
//! What is kept between sessions: per monitor, its widgets and where the
//! icons were put. `$XDG_STATE_HOME/lumeos/desktop.json`, written whole to a
//! temporary file and renamed over the old one.
//!
//! The widgets of the phone's routines are apart, in `desktop-routines.json`:
//! a desktop from before them reads no file with a kind it does not know, and
//! would be left with nothing.
//!
//! A file that is there but cannot be read (or is not what it should be)
//! is never written over: the session goes on with nothing kept, and
//! nothing is saved until the desktop starts again with a file it can read.
//!
//! A monitor is known by its make and model, so that its things come back
//! when it is turned off and on, or plugged into another port; its
//! connector only tells two of the same apart.

use std::cmp::{Ordering, Reverse};
use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::time::SystemTime;

use serde::{Deserialize, Deserializer, Serialize};

use crate::layout::Spot;
use crate::widgets::{Kind, Span};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub monitors: BTreeMap<String, Monitor>,
    /// The next widget's id.
    pub next_id: u64,
    /// The order the icons are kept in (the desktop menu's «Sort By»).
    #[serde(skip_serializing_if = "Sort::is_none", deserialize_with = "any_sort")]
    pub sort: Sort,
    /// The file was there and could not be read: it is not written over.
    #[serde(skip)]
    pub unreadable: bool,
    /// The same of the routines' own file, or it was not read: in today's look
    /// they are not shown.
    #[serde(skip)]
    pub routines_unreadable: bool,
}

/// `desktop-routines.json`: each monitor's.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct RoutineWidgets {
    v: u32,
    monitors: BTreeMap<String, Vec<Placed>>,
}

/// What `desktop.json` has of a monitor's widgets.
fn but_routines<S: serde::Serializer>(widgets: &[Placed], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(widgets.iter().filter(|w| w.kind != Kind::Routines))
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

    /// Where `a` goes against `b`: folders first and by name (`None` too, as
    /// Files lists them); by kind within that; newest first, folders among
    /// the files; largest first, folders after the files, as macOS's.
    pub fn order(self, a: &SortKey, b: &SortKey) -> Ordering {
        let by_name = || cosmic_files::localize::LANGUAGE_SORTER.compare(a.label, b.label).then_with(|| a.name.cmp(b.name));
        let dirs_first = b.dir.cmp(&a.dir);
        match self {
            Sort::None | Sort::Name => dirs_first.then_with(by_name),
            Sort::Kind => dirs_first.then_with(|| a.kind.cmp(b.kind)).then_with(by_name),
            Sort::Modified => Reverse(a.modified).cmp(&Reverse(b.modified)).then_with(by_name),
            Sort::Size => dirs_first.reverse().then_with(|| Reverse(a.size).cmp(&Reverse(b.size))).then_with(by_name),
        }
    }
}

/// An order this desktop does not know (written by a newer one) is no
/// order, rather than a file that cannot be read and loses everything.
fn any_sort<'de, D: Deserializer<'de>>(d: D) -> Result<Sort, D::Error> {
    let raw = serde_json::Value::deserialize(d)?;
    Ok(Sort::deserialize(raw).unwrap_or_default())
}

/// What a file is put in order by.
#[derive(Debug, Clone, Copy)]
pub struct SortKey<'a> {
    pub dir: bool,
    /// What is shown under its icon.
    pub label: &'a str,
    pub name: &'a str,
    /// Its type (`text/plain`).
    pub kind: &'a str,
    pub modified: Option<SystemTime>,
    /// A folder's is 0.
    pub size: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Monitor {
    #[serde(serialize_with = "but_routines")]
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

fn routines_of(path: &std::path::Path) -> PathBuf {
    path.with_file_name("desktop-routines.json")
}

impl Store {
    pub fn load() -> Store {
        let path = path();
        let store = Store::load_from(&path);
        if crate::nevoa::on() { store.with_routines(&routines_of(&path)) } else { Store { routines_unreadable: true, ..store } }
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

    /// With the routines' widgets of `path`, as [`Store::load_from`] reads.
    fn with_routines(mut self, path: &std::path::Path) -> Store {
        let read = match std::fs::read_to_string(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return self,
            read => read.and_then(|raw| Ok(serde_json::from_str::<RoutineWidgets>(&raw)?)),
        };
        let kept = match read {
            Ok(kept) if kept.v == 1 => kept,
            other => {
                log::warn!("{}: {:?}; it will not be written over", path.display(), other.err());
                self.routines_unreadable = true;
                return self;
            }
        };
        for (key, widgets) in kept.monitors {
            for mut w in widgets.into_iter().filter(|w| w.kind == Kind::Routines) {
                // A desktop from before them counted on without them.
                if self.monitors.values().flat_map(|m| &m.widgets).any(|o| o.id == w.id) {
                    w.id = self.next_id.max(w.id) + 1;
                }
                self.next_id = self.next_id.max(w.id);
                self.monitor(&key).widgets.push(w);
            }
        }
        self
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
        if let Err(e) = Self::write(self, path) {
            log::warn!("saving {}: {e}", path.display());
        }
        self.save_routines(&routines_of(path));
    }

    /// Only while there is something to say there.
    fn save_routines(&self, path: &std::path::Path) {
        let of = |m: &Monitor| m.widgets.iter().filter(|w| w.kind == Kind::Routines).copied().collect::<Vec<_>>();
        let monitors: BTreeMap<String, Vec<Placed>> =
            self.monitors.iter().map(|(key, m)| (key.clone(), of(m))).filter(|(_, w)| !w.is_empty()).collect();
        if self.routines_unreadable {
            if !monitors.is_empty() {
                log::warn!("{} could not be read: its widgets are not saved this session", path.display());
            }
            return;
        }
        if monitors.is_empty() && !path.exists() {
            return;
        }
        if let Err(e) = Self::write(&RoutineWidgets { v: 1, monitors }, path) {
            log::warn!("saving {}: {e}", path.display());
        }
    }

    fn write(what: &impl Serialize, path: &std::path::Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let raw = serde_json::to_string_pretty(what).map_err(std::io::Error::other)?;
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
    fn the_order_is_kept_by_its_name_and_none_is_not_written() {
        // From before «Sort By»: no order.
        assert_eq!(serde_json::from_str::<Store>(r#"{"monitors":{},"next_id":3}"#).unwrap().sort, Sort::None);
        let raw = serde_json::to_string(&Store::default()).unwrap();
        assert!(!raw.contains("sort"), "{raw}");
        for (sort, name) in [(Sort::Name, "name"), (Sort::Kind, "kind"), (Sort::Modified, "modified"), (Sort::Size, "size")] {
            let s = Store { sort, ..Store::default() };
            let raw = serde_json::to_string(&s).unwrap();
            assert!(raw.contains(&format!("\"sort\":\"{name}\"")), "{raw}");
            assert_eq!(serde_json::from_str::<Store>(&raw).unwrap(), s);
        }
        // One a newer desktop wrote, or not a name at all: no order, and the
        // rest of the file is still read (and may be written).
        for sort in [r#""date_added""#, "null", "7"] {
            let raw = format!(r#"{{"monitors":{{"a":{{"icons":{{"x":[1,2]}}}}}},"sort":{sort}}}"#);
            let s = serde_json::from_str::<Store>(&raw).unwrap();
            assert_eq!(s.sort, Sort::None, "{sort}");
            assert_eq!(s.monitors["a"].icons["x"], (1, 2));
        }
    }

    #[test]
    fn each_order_puts_the_files_as_macos_does() {
        use std::time::Duration;
        let at = |s: u64| Some(SystemTime::UNIX_EPOCH + Duration::from_secs(s));
        let key = |name: &'static str, dir: bool, kind: &'static str, modified: Option<SystemTime>, size: u64| SortKey {
            dir,
            label: name,
            name,
            kind,
            modified,
            size,
        };
        let files = [
            key("delta", false, "image/png", at(30), 10),
            key("alpha", false, "text/plain", at(10), 300),
            key("pasta", true, "inode/directory", at(20), 0),
            key("charlie", false, "text/plain", None, 200),
            key("bravo", true, "inode/directory", at(40), 0),
        ];
        let sorted = |sort: Sort| {
            let mut v = files.to_vec();
            v.sort_by(|a, b| sort.order(a, b));
            v.iter().map(|k| k.name).collect::<Vec<_>>()
        };
        // Folders first, then by name.
        assert_eq!(sorted(Sort::None), ["bravo", "pasta", "alpha", "charlie", "delta"]);
        assert_eq!(sorted(Sort::Name), sorted(Sort::None));
        // Folders first, then by type, by name within one.
        assert_eq!(sorted(Sort::Kind), ["bravo", "pasta", "delta", "alpha", "charlie"]);
        // Newest first, folders among the files; no date last.
        assert_eq!(sorted(Sort::Modified), ["bravo", "delta", "pasta", "alpha", "charlie"]);
        // Largest first, folders after the files.
        assert_eq!(sorted(Sort::Size), ["alpha", "charlie", "delta", "bravo", "pasta"]);
        // Same name shown: the file's own name decides.
        let (a, b) = (SortKey { name: "a.txt", ..key("x", false, "", None, 0) }, SortKey { name: "b.txt", ..key("x", false, "", None, 0) });
        assert_eq!(Sort::Name.order(&a, &b), Ordering::Less);
    }

    /// A desktop from before the routines reads `desktop.json` whole.
    #[test]
    fn the_routines_widgets_are_in_a_file_of_their_own() {
        let dir = std::env::temp_dir().join(format!("lume-desktop-routines-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("desktop.json");
        let load = || Store::load_from(&file).with_routines(&routines_of(&file));
        let placed = |id, kind| Placed { id, kind, span: Span::M, spot: Spot { corner: Corner::TopLeft, dx: 2, dy: 3 }, hidden: false };
        let mut s = Store::default();
        let id = s.take_id();
        s.monitor("a").widgets.push(placed(id, Kind::Clock));
        s.save_to(&file);
        assert!(!routines_of(&file).exists(), "none, no file");
        let id = s.take_id();
        s.monitor("a").widgets.push(placed(id, Kind::Routines));
        s.save_to(&file);
        assert!(!std::fs::read_to_string(&file).unwrap().contains("routines"));
        assert_eq!(load(), s);
        // One from before them gave the same number to another.
        let mut before = Store::load_from(&file);
        before.next_id = 1;
        let id = before.take_id();
        before.monitor("a").widgets.push(placed(id, Kind::Battery));
        Store::write(&before, &file).unwrap();
        let ids: Vec<u64> = load().monitors["a"].widgets.iter().map(|w| w.id).collect();
        assert_eq!(ids, [1, 2, 3]);
        assert!(load().take_id() > 3);
        // One it cannot read is left as it is, and the rest is kept.
        std::fs::write(routines_of(&file), "{\"v\":2}").unwrap();
        let s = load();
        assert!(s.routines_unreadable && !s.unreadable && s.monitors["a"].widgets.len() == 2);
        s.save_to(&file);
        assert_eq!(std::fs::read_to_string(routines_of(&file)).unwrap(), "{\"v\":2}");
        let _ = std::fs::remove_dir_all(&dir);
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
