// SPDX-License-Identifier: GPL-3.0-only
//! What is kept between sessions: per monitor, its widgets and where the
//! icons were put. `$XDG_STATE_HOME/lumeos/desktop.json`, written whole to a
//! temporary file and renamed over the old one.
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
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Monitor {
    pub widgets: Vec<Placed>,
    /// File name to (column from the right, row from the top).
    pub icons: BTreeMap<String, (u16, u16)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    pub id: u64,
    pub kind: Kind,
    pub span: Span,
    pub spot: Spot,
}

/// The key of a monitor: its make and model, and the connector when two
/// monitors connected now share them, or when it has neither (a display
/// without EDID says "Unknown").
pub fn monitor_key(make: &str, model: &str, connector: &str, twins: bool) -> String {
    fn known(s: &str) -> &str {
        let s = s.trim();
        if s.eq_ignore_ascii_case("unknown") { "" } else { s }
    }
    let (make, model) = (known(make), known(model));
    match (make.is_empty() && model.is_empty(), twins) {
        (true, _) => format!("@{connector}"),
        (false, false) => format!("{make} {model}"),
        (false, true) => format!("{make} {model} @{connector}"),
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
        std::fs::read_to_string(path())
            .ok()
            .and_then(|raw| serde_json::from_str(&raw).map_err(|e| log::warn!("desktop.json: {e}")).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        if let Err(e) = self.write() {
            log::warn!("saving {}: {e}", path().display());
        }
    }

    fn write(&self) -> std::io::Result<()> {
        let path = path();
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension(format!("json.{}", std::process::id()));
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(serde_json::to_string_pretty(self).map_err(std::io::Error::other)?.as_bytes())?;
        f.sync_all()?;
        std::fs::rename(&tmp, &path)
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
    }

    #[test]
    fn the_store_reads_back_what_it_wrote() {
        let mut s = Store::default();
        let id = s.take_id();
        let m = s.monitor("Samsung U28E590");
        m.widgets.push(Placed { id, kind: Kind::Clock, span: Span::M, spot: Spot { corner: Corner::TopLeft, dx: 2, dy: 3 } });
        m.icons.insert("notas.txt".into(), (0, 4));
        let raw = serde_json::to_string(&s).unwrap();
        assert_eq!(serde_json::from_str::<Store>(&raw).unwrap(), s);
        // Missing fields are defaults, so an older file still loads.
        assert_eq!(serde_json::from_str::<Store>("{}").unwrap(), Store::default());
    }
}
