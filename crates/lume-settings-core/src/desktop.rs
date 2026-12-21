//! The desktop (`lume-desktop`): its switches and its widgets, as kept in
//! settings.json. Settings writes them, the desktop watches the file and
//! applies them live; the desktop writes back what it did (a widget added,
//! moved, resized or removed on the desktop itself), so both show the same.
//!
//! - `desktop_enabled` (off by default): the desktop at all.
//! - `desktop_files` (on): the Desktop folder's files, on the main display.
//! - `desktop_widgets` (on): the widgets.
//! - `desktop_widget_prefs`: one object per widget kind,
//!   `{"shown": bool, "size": "S"|"M"|"L", "corner": "top_left"|…}`. A kind
//!   with no entry is "not shown" and has made no request.

use serde_json::{Map, Value, json};

pub const ENABLED: &str = "desktop_enabled";
pub const FILES: &str = "desktop_files";
pub const WIDGETS: &str = "desktop_widgets";
pub const WIDGET_PREFS: &str = "desktop_widget_prefs";

pub const ENABLED_DEFAULT: bool = false;
pub const FILES_DEFAULT: bool = true;
pub const WIDGETS_DEFAULT: bool = true;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WidgetKind {
    Clock,
    Calendar,
    System,
    Battery,
}

impl WidgetKind {
    pub const ALL: [WidgetKind; 4] = [WidgetKind::Clock, WidgetKind::Calendar, WidgetKind::System, WidgetKind::Battery];

    /// The key in `desktop_widget_prefs` (the same names as `desktop.json`).
    pub fn key(self) -> &'static str {
        match self {
            WidgetKind::Clock => "clock",
            WidgetKind::Calendar => "calendar",
            WidgetKind::System => "system",
            WidgetKind::Battery => "battery",
        }
    }

    pub fn from_key(key: &str) -> Option<WidgetKind> {
        WidgetKind::ALL.into_iter().find(|k| k.key() == key)
    }

    /// The sizes a widget of this kind comes in.
    pub fn sizes(self) -> &'static [WidgetSize] {
        match self {
            WidgetKind::Clock | WidgetKind::System | WidgetKind::Battery => &[WidgetSize::Small, WidgetSize::Medium],
            WidgetKind::Calendar => &[WidgetSize::Small, WidgetSize::Medium, WidgetSize::Large],
        }
    }

    /// The size a new one gets.
    pub fn default_size(self) -> WidgetSize {
        match self {
            WidgetKind::Clock | WidgetKind::Calendar => WidgetSize::Medium,
            WidgetKind::System | WidgetKind::Battery => WidgetSize::Small,
        }
    }
}

/// Small, medium, large (macOS's three).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WidgetSize {
    Small,
    Medium,
    Large,
}

impl WidgetSize {
    pub fn key(self) -> &'static str {
        match self {
            WidgetSize::Small => "S",
            WidgetSize::Medium => "M",
            WidgetSize::Large => "L",
        }
    }

    pub fn from_key(key: &str) -> Option<WidgetSize> {
        [WidgetSize::Small, WidgetSize::Medium, WidgetSize::Large].into_iter().find(|s| s.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            WidgetSize::Small => "Small",
            WidgetSize::Medium => "Medium",
            WidgetSize::Large => "Large",
        }
    }
}

/// The corner of the screen a widget is kept near.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum WidgetCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl WidgetCorner {
    pub const ALL: [WidgetCorner; 4] =
        [WidgetCorner::TopLeft, WidgetCorner::TopRight, WidgetCorner::BottomLeft, WidgetCorner::BottomRight];

    pub fn key(self) -> &'static str {
        match self {
            WidgetCorner::TopLeft => "top_left",
            WidgetCorner::TopRight => "top_right",
            WidgetCorner::BottomLeft => "bottom_left",
            WidgetCorner::BottomRight => "bottom_right",
        }
    }

    pub fn from_key(key: &str) -> Option<WidgetCorner> {
        WidgetCorner::ALL.into_iter().find(|c| c.key() == key)
    }

    pub fn label(self) -> &'static str {
        match self {
            WidgetCorner::TopLeft => "Top left",
            WidgetCorner::TopRight => "Top right",
            WidgetCorner::BottomLeft => "Bottom left",
            WidgetCorner::BottomRight => "Bottom right",
        }
    }

    pub fn index(self) -> usize {
        WidgetCorner::ALL.iter().position(|c| *c == self).unwrap_or(0)
    }
}

/// One kind's entry in `desktop_widget_prefs`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WidgetPref {
    pub shown: bool,
    pub size: WidgetSize,
    pub corner: WidgetCorner,
}

impl WidgetPref {
    /// What a kind without an entry stands for: not shown, and where a new
    /// one would go.
    pub fn absent(kind: WidgetKind) -> WidgetPref {
        WidgetPref { shown: false, size: kind.default_size(), corner: WidgetCorner::TopLeft }
    }

    /// Read leniently: a missing or unknown field takes the absent value,
    /// and a size the kind does not come in, its default.
    pub fn from_value(kind: WidgetKind, v: &Value) -> Option<WidgetPref> {
        let o = v.as_object()?;
        let base = WidgetPref::absent(kind);
        let size = o
            .get("size")
            .and_then(Value::as_str)
            .and_then(WidgetSize::from_key)
            .filter(|s| kind.sizes().contains(s))
            .unwrap_or(base.size);
        Some(WidgetPref {
            shown: o.get("shown").and_then(Value::as_bool).unwrap_or(base.shown),
            size,
            corner: o.get("corner").and_then(Value::as_str).and_then(WidgetCorner::from_key).unwrap_or(base.corner),
        })
    }

    pub fn to_value(self) -> Value {
        json!({ "shown": self.shown, "size": self.size.key(), "corner": self.corner.key() })
    }
}

/// The entry of `kind` in the settings object, if it has one.
pub fn widget_pref(settings: &Map<String, Value>, kind: WidgetKind) -> Option<WidgetPref> {
    pref_of(settings.get(WIDGET_PREFS)?.as_object(), kind)
}

/// The entry of `kind` in the `desktop_widget_prefs` object, if it has one.
pub fn pref_of(prefs: Option<&Map<String, Value>>, kind: WidgetKind) -> Option<WidgetPref> {
    prefs?.get(kind.key()).and_then(|v| WidgetPref::from_value(kind, v))
}

/// Puts each entry into its field of `desktop_widget_prefs` in the
/// settings object, keeping the other fields (an object made anew if the
/// key holds something else).
pub fn put_prefs(settings: &mut Map<String, Value>, prefs: &[(WidgetKind, WidgetPref)]) {
    let entry = settings.entry(WIDGET_PREFS).or_insert_with(|| Value::Object(Map::new()));
    if !entry.is_object() {
        *entry = Value::Object(Map::new());
    }
    if let Value::Object(obj) = entry {
        for (kind, pref) in prefs {
            obj.insert(kind.key().to_string(), pref.to_value());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefs_read_back_what_they_wrote() {
        for kind in WidgetKind::ALL {
            for &size in kind.sizes() {
                for corner in WidgetCorner::ALL {
                    let p = WidgetPref { shown: true, size, corner };
                    assert_eq!(WidgetPref::from_value(kind, &p.to_value()), Some(p));
                }
            }
        }
    }

    #[test]
    fn prefs_are_read_leniently() {
        let mut m = Map::new();
        m.insert(
            WIDGET_PREFS.into(),
            json!({"clock": {"shown": true, "size": "L", "corner": "nowhere"}, "system": 3, "calendar": {}}),
        );
        // The clock has no large size; the corner is unknown.
        assert_eq!(
            widget_pref(&m, WidgetKind::Clock),
            Some(WidgetPref { shown: true, size: WidgetSize::Medium, corner: WidgetCorner::TopLeft })
        );
        assert_eq!(widget_pref(&m, WidgetKind::System), None);
        assert_eq!(widget_pref(&m, WidgetKind::Calendar), Some(WidgetPref::absent(WidgetKind::Calendar)));
        assert_eq!(widget_pref(&Map::new(), WidgetKind::Clock), None);
    }

    #[test]
    fn prefs_are_put_together_keeping_the_rest() {
        let mut m = Map::new();
        m.insert("dock_size".into(), json!(48));
        m.insert(WIDGET_PREFS.into(), json!({"calendar": {"shown": true, "size": "L", "corner": "top_right"}, "future": 1}));
        let clock = WidgetPref { shown: false, size: WidgetSize::Small, corner: WidgetCorner::BottomLeft };
        let system = WidgetPref::absent(WidgetKind::System);
        put_prefs(&mut m, &[(WidgetKind::Clock, clock), (WidgetKind::System, system)]);
        assert_eq!(m["dock_size"], json!(48));
        assert_eq!(m[WIDGET_PREFS]["future"], json!(1));
        assert_eq!(widget_pref(&m, WidgetKind::Clock), Some(clock));
        assert_eq!(widget_pref(&m, WidgetKind::System), Some(system));
        assert_eq!(widget_pref(&m, WidgetKind::Calendar).map(|p| p.size), Some(WidgetSize::Large));
        // Something else under the key: an object again.
        m.insert(WIDGET_PREFS.into(), json!("oops"));
        put_prefs(&mut m, &[(WidgetKind::Clock, clock)]);
        assert_eq!(widget_pref(&m, WidgetKind::Clock), Some(clock));
    }

    #[test]
    fn keys_match_the_desktops_file() {
        // `desktop.json` names kinds in snake_case and sizes S/M/L.
        assert_eq!(WidgetKind::from_key("calendar"), Some(WidgetKind::Calendar));
        assert_eq!(WidgetSize::from_key("M"), Some(WidgetSize::Medium));
        assert_eq!(WidgetCorner::from_key("bottom_right"), Some(WidgetCorner::BottomRight));
    }
}
