//! `~/.config/lume-connect/universal.json`: which device sits beyond which
//! edge of which output. Settings > Displays will write the same file.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::pointer::AccelParams;
use crate::wire::{Edge, SPAN_ONE, Span};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub devices: Vec<DeviceLink>,
}

/// How a device is used when it is plugged in. Sidecar (the device as a
/// screen of the desktop) belongs to `lume-sidecar`; this daemon skips it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Universal,
    Sidecar,
    Off,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceLink {
    /// `adb` serial (only USB transports are used).
    pub serial: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mode: Mode,
    /// Desktop output the device sits next to (`DP-1`, `eDP-1`...).
    pub output: String,
    /// Side of that output: `left`, `right`, `top`, `bottom`.
    pub edge: String,
    /// Px of push past an edge before control crosses (both ways).
    #[serde(default = "default_resist")]
    pub resist: u16,
    /// Android "pointer speed" setting, -7..=7. Unset: read from the device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer_speed: Option<i32>,
    /// Stretch of the edge that crosses, in % of its length from its top
    /// (left and right edges) or left end (top and bottom). Unset: all of it.
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub start: f64,
    #[serde(default = "hundred", skip_serializing_if = "is_hundred")]
    pub end: f64,
}

fn zero() -> f64 {
    0.0
}

fn hundred() -> f64 {
    100.0
}

fn is_zero(v: &f64) -> bool {
    *v == 0.0
}

fn is_hundred(v: &f64) -> bool {
    *v == 100.0
}

/// Shortest stretch, in % of the edge: below it the device is a target a
/// pointer cannot find.
pub const MIN_SPAN_PCT: f64 = 5.0;

/// Below this a brush of the edge would take the pointer; above it, nobody
/// gets across. The compositor refuses anything outside.
pub const MIN_RESIST: u16 = 8;
pub const MAX_RESIST: u16 = 2000;

fn default_resist() -> u16 {
    24
}

impl DeviceLink {
    pub fn edge(&self) -> Option<Edge> {
        Edge::parse(&self.edge)
    }

    /// The stretch on the wire, `None` when it makes no sense (reversed,
    /// shorter than [`MIN_SPAN_PCT`], outside 0..=100, NaN).
    pub fn span(&self) -> Option<Span> {
        let (a, b) = (self.start, self.end);
        if !(a.is_finite() && b.is_finite() && 0.0 <= a && b <= 100.0 && b - a >= MIN_SPAN_PCT) {
            return None;
        }
        let at = |v: f64| ((v / 100.0) * SPAN_ONE as f64).round() as u16;
        Some(Span {
            start: at(a),
            end: at(b),
        })
    }

    /// Whether this link and `other` both claim some part of the same edge.
    fn overlaps(&self, other: &DeviceLink) -> bool {
        let (Some(a), Some(b)) = (self.span(), other.span()) else {
            return false;
        };
        self.output == other.output
            && self.edge() == other.edge()
            && a.start < b.end
            && b.start < a.end
    }

    /// The configured speed wins over the one read from the device.
    pub fn accel(&self, device_speed: Option<i32>) -> AccelParams {
        let speed = self.pointer_speed.or(device_speed).unwrap_or(0);
        AccelParams {
            scale: (speed.clamp(-7, 7) as f32 / 4.0).exp2(),
            ..AccelParams::default()
        }
    }
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        // No home: no configuration (never one planted in a shared directory).
        .unwrap_or_default();
    if base.as_os_str().is_empty() {
        return PathBuf::new();
    }
    base.join("lume-connect/universal.json")
}

impl Config {
    pub fn load(path: &Path) -> std::io::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Written to a temporary file and renamed: a reader never sees half.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        let raw = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, raw + "\n")?;
        std::fs::rename(tmp, path)
    }

    /// Devices driven by this daemon, with their link id (1-based, stable while
    /// the file does not change). A link whose stretch is invalid, or which
    /// overlaps an earlier one on the same edge, is left out: two devices
    /// behind the same point would fight for the pointer.
    pub fn universal_links(&self) -> Vec<(u8, &DeviceLink)> {
        let mut out: Vec<(u8, &DeviceLink)> = Vec::new();
        for (i, d) in self.devices.iter().enumerate().take(250) {
            if d.mode != Mode::Universal || d.edge().is_none() {
                continue;
            }
            if d.span().is_none() {
                tracing::warn!(serial = %d.serial, start = d.start, end = d.end, "bad stretch of edge: device left out");
                continue;
            }
            if let Some((_, o)) = out.iter().find(|(_, o)| o.overlaps(d)) {
                tracing::warn!(serial = %d.serial, other = %o.serial, "stretch overlaps another device: left out");
                continue;
            }
            out.push((i as u8 + 1, d));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimal_file_gets_defaults_and_bad_edges_are_skipped() {
        let cfg: Config = serde_json::from_str(
            r#"{"devices":[
                {"serial":"R52T","output":"DP-1","edge":"right"},
                {"serial":"X","output":"DP-1","edge":"diagonal"},
                {"serial":"S22","output":"eDP-1","edge":"left","mode":"sidecar"},
                {"serial":"P","output":"eDP-1","edge":"bottom","pointer_speed":4}
            ]}"#,
        )
        .unwrap();
        let links: Vec<_> = cfg.universal_links().into_iter().map(|(i, d)| (i, d.serial.as_str())).collect();
        assert_eq!(links, vec![(1, "R52T"), (4, "P")]);
        assert_eq!(cfg.devices[0].span(), Some(Span::FULL));
        assert_eq!(cfg.devices[0].resist, 24);
        assert_eq!(cfg.devices[0].accel(None).scale, 1.0);
        assert_eq!(cfg.devices[3].accel(None).scale, 2.0);
        // Unset: what the device says; set: the configuration wins.
        assert_eq!(cfg.devices[0].accel(Some(-4)).scale, 0.5);
        assert_eq!(cfg.devices[3].accel(Some(-4)).scale, 2.0);
    }

    #[test]
    fn save_then_load_round_trips() {
        let dir = std::env::temp_dir().join(format!("lume-universal-cfg-{}", std::process::id()));
        let path = dir.join("universal.json");
        let cfg = Config {
            devices: vec![DeviceLink {
                serial: "R52T".into(),
                name: "Tab S7 FE".into(),
                mode: Mode::Universal,
                output: "DP-1".into(),
                edge: "right".into(),
                resist: 30,
                pointer_speed: None,
                start: 0.0,
                end: 100.0,
            }],
        };
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), cfg);
        // The whole edge writes nothing new: the file stays as it was.
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("start") && !raw.contains("end"), "{raw}");
        assert_eq!(Config::load(&dir.join("none.json")).unwrap(), Config::default());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn stretches_split_an_edge_and_never_overlap() {
        let cfg: Config = serde_json::from_str(
            r#"{"devices":[
                {"serial":"TAB","output":"HDMI-A-1","edge":"right","start":0,"end":60},
                {"serial":"S22","output":"HDMI-A-1","edge":"right","start":60,"end":100},
                {"serial":"BAD1","output":"HDMI-A-1","edge":"right","start":50,"end":70},
                {"serial":"BAD2","output":"HDMI-A-1","edge":"left","start":70,"end":20},
                {"serial":"BAD3","output":"HDMI-A-1","edge":"left","start":10,"end":12},
                {"serial":"BAD4","output":"HDMI-A-1","edge":"left","start":-5,"end":50},
                {"serial":"OK","output":"eDP-1","edge":"right","start":50,"end":70}
            ]}"#,
        )
        .unwrap();
        let links: Vec<_> = cfg.universal_links().into_iter().map(|(i, d)| (i, d.serial.as_str())).collect();
        assert_eq!(links, vec![(1, "TAB"), (2, "S22"), (7, "OK")]);
        assert_eq!(
            cfg.devices[1].span(),
            Some(Span {
                start: 6000,
                end: 10_000
            })
        );
        // A device turned off claims nothing.
        let mut cfg = cfg;
        cfg.devices[0].mode = Mode::Off;
        let links: Vec<_> = cfg.universal_links().into_iter().map(|(_, d)| d.serial.as_str()).collect();
        // BAD1 still overlaps S22.
        assert_eq!(links, vec!["S22", "OK"]);
    }
}
