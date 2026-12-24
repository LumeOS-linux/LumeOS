//! `~/.config/lume-connect/universal.json`: which device sits beyond which
//! edges of which outputs. Settings > Displays writes the same file
//! (`lume_shell_core::universal` keeps the same rules).
//!
//! A device has `links`, each a stretch of an edge of an output. The older
//! file had one, in the device's own `output`, `edge`, `start` and `end`: it
//! reads as that single link. With `links` those fields mirror the first
//! link; when they differ, a Settings that knows no `links` moved the device
//! and they win over the first link.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::pointer::AccelParams;
use crate::wire::{Edge, SPAN_ONE, Span};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub devices: Vec<DeviceLink>,
    /// The paired devices may come by Bluetooth when no network joins them to this computer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub bluetooth: bool,
    /// What else the file has (newer Settings), kept when the CLI saves.
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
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
    /// The older single link: desktop output the device sits next to
    /// (`DP-1`, `eDP-1`...), and side of it (`left`, `right`, `top`,
    /// `bottom`). Ignored when `links` is set.
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub edge: String,
    /// Px of push past an edge that take a drag of files across (both
    /// ways, at once). Hand motion: raw px, before any acceleration.
    #[serde(default = "default_resist")]
    pub resist: u16,
    /// The bare pointer crosses (both ways) only for a deliberate push past
    /// the edge, once on it: `push_px` raw px lasting at least `push_ms`,
    /// with no pause longer than `push_gap_ms`. Like the Dock's Soft barrier.
    #[serde(default = "default_push_px", skip_serializing_if = "is_default_push_px")]
    pub push_px: u16,
    #[serde(default = "default_push_ms", skip_serializing_if = "is_default_push_ms")]
    pub push_ms: u16,
    #[serde(default = "default_push_gap_ms", skip_serializing_if = "is_default_push_gap_ms")]
    pub push_gap_ms: u16,
    /// Android "pointer speed" setting, -7..=7. Unset: read from the device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer_speed: Option<i32>,
    /// Stretch of the edge that crosses, in % of its length from its top
    /// (left and right edges) or left end (top and bottom). Unset: all of it.
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub start: f64,
    #[serde(default = "hundred", skip_serializing_if = "is_hundred")]
    pub end: f64,
    /// Every stretch of every edge the device sits beyond.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub links: Option<Vec<EdgeLink>>,
    /// The pairing id (`device_id` of a Sidecar hello): how a Sidecar
    /// session of this device is told apart from another's, whatever way it
    /// came (cable or Wi-Fi).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
    /// What Settings keeps here (`ui`, anything newer), untouched.
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

/// One stretch of one edge of one output that the device sits beyond.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EdgeLink {
    pub output: String,
    pub edge: String,
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub start: f64,
    #[serde(default = "hundred", skip_serializing_if = "is_hundred")]
    pub end: f64,
    /// Px that take a drag across here (unset: the device's `resist`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resist: Option<u16>,
    #[serde(flatten)]
    pub rest: serde_json::Map<String, serde_json::Value>,
}

/// Links that cross, of all the devices together: the compositor's ids are
/// 1..=16.
pub const MAX_LINKS: usize = 16;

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

/// The Dock's Soft barrier: 120 px with no pause over 200 ms (lume-comp
/// `edge_barrier`); and 150 ms, so a flick that ends on the edge never
/// crosses (F61).
pub const DEFAULT_PUSH_PX: u16 = 120;
pub const DEFAULT_PUSH_MS: u16 = 150;
pub const DEFAULT_PUSH_GAP_MS: u16 = 200;
/// Limits the compositor also enforces.
pub const MAX_PUSH_MS: u16 = 2000;
pub const MIN_PUSH_GAP_MS: u16 = 20;
pub const MAX_PUSH_GAP_MS: u16 = 2000;

fn default_push_px() -> u16 {
    DEFAULT_PUSH_PX
}

fn default_push_ms() -> u16 {
    DEFAULT_PUSH_MS
}

fn default_push_gap_ms() -> u16 {
    DEFAULT_PUSH_GAP_MS
}

fn is_default_push_px(v: &u16) -> bool {
    *v == DEFAULT_PUSH_PX
}

fn is_default_push_ms(v: &u16) -> bool {
    *v == DEFAULT_PUSH_MS
}

fn is_default_push_gap_ms(v: &u16) -> bool {
    *v == DEFAULT_PUSH_GAP_MS
}

impl EdgeLink {
    pub fn new(output: &str, edge: Edge, start: f64, end: f64) -> Self {
        Self {
            output: output.into(),
            edge: edge.name().into(),
            start,
            end,
            resist: None,
            rest: serde_json::Map::new(),
        }
    }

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
    fn overlaps(&self, other: &EdgeLink) -> bool {
        let (Some(a), Some(b)) = (self.span(), other.span()) else {
            return false;
        };
        self.output == other.output
            && self.edge() == other.edge()
            && a.start < b.end
            && b.start < a.end
    }
}

impl DeviceLink {
    /// A device beyond one stretch of one edge (the older form).
    pub fn new(serial: &str, output: &str, edge: Edge) -> Self {
        Self {
            serial: serial.into(),
            name: String::new(),
            mode: Mode::Universal,
            output: output.into(),
            edge: edge.name().into(),
            resist: default_resist(),
            push_px: DEFAULT_PUSH_PX,
            push_ms: DEFAULT_PUSH_MS,
            push_gap_ms: DEFAULT_PUSH_GAP_MS,
            pointer_speed: None,
            start: 0.0,
            end: 100.0,
            links: None,
            peer: None,
            rest: serde_json::Map::new(),
        }
    }

    /// Its links: `links`, or the older single one (none when that has no
    /// output and no edge). With `links`, the device's own fields are the
    /// first link as last written; when they differ, a Settings that knows
    /// no `links` moved the device there, and that wins.
    pub fn links(&self) -> Vec<EdgeLink> {
        match &self.links {
            Some(l) => {
                let mut l = l.clone();
                if let Some(first) = l.first_mut()
                    && !(self.output.is_empty() && self.edge.is_empty())
                    && (first.output != self.output
                        || first.edge != self.edge
                        || first.start != self.start
                        || first.end != self.end)
                {
                    first.output = self.output.clone();
                    first.edge = self.edge.clone();
                    first.start = self.start;
                    first.end = self.end;
                }
                l
            }
            None if self.output.is_empty() && self.edge.is_empty() => Vec::new(),
            None => vec![EdgeLink {
                output: self.output.clone(),
                edge: self.edge.clone(),
                start: self.start,
                end: self.end,
                resist: None,
                rest: serde_json::Map::new(),
            }],
        }
    }

    /// The pairing id, if the file knows it.
    pub fn peer(&self) -> Option<&str> {
        self.peer.as_deref().filter(|p| !p.is_empty())
    }

    /// Px that take a drag across, within the compositor's limits.
    pub fn resist_px(&self) -> u16 {
        self.resist.clamp(MIN_RESIST, MAX_RESIST)
    }

    /// The same through `link` (its own `resist`, if set).
    pub fn resist_px_on(&self, link: &EdgeLink) -> u16 {
        link.resist.unwrap_or(self.resist).clamp(MIN_RESIST, MAX_RESIST)
    }

    /// The deliberate push, within the compositor's limits: (px, ms, gap ms).
    pub fn push(&self) -> (u16, u16, u16) {
        (
            self.push_px.clamp(MIN_RESIST, MAX_RESIST),
            self.push_ms.min(MAX_PUSH_MS),
            self.push_gap_ms.clamp(MIN_PUSH_GAP_MS, MAX_PUSH_GAP_MS),
        )
    }

    pub fn push_rule(&self) -> crate::session::PushRule {
        let (px, ms, gap) = self.push();
        crate::session::PushRule {
            px: px as f32,
            min: std::time::Duration::from_millis(ms as u64),
            gap: std::time::Duration::from_millis(gap as u64),
        }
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

    /// The links this daemon drives, each with its id (1-based, in file
    /// order, stable while the file does not change) and its device. A link
    /// whose stretch is invalid, which overlaps an earlier one (of any
    /// device) on the same edge, past the [`MAX_LINKS`]th, or on the same
    /// side as an earlier one of its device (an edge of the same name: the
    /// same side of the device faces both, and a push past it could go
    /// back through either) is left out: two devices behind the same point
    /// would fight for the pointer.
    pub fn universal_links(&self) -> Vec<(u8, &DeviceLink, EdgeLink)> {
        let mut out: Vec<(u8, &DeviceLink, EdgeLink)> = Vec::new();
        for d in self.devices.iter().take(250) {
            if d.mode != Mode::Universal {
                continue;
            }
            for l in d.links() {
                if l.edge().is_none() {
                    continue;
                }
                if l.span().is_none() {
                    tracing::warn!(serial = %d.serial, output = %l.output, start = l.start, end = l.end, "bad stretch of edge: link left out");
                    continue;
                }
                if let Some((_, o, _)) = out.iter().find(|(_, _, o)| o.overlaps(&l)) {
                    tracing::warn!(serial = %d.serial, other = %o.serial, output = %l.output, "stretch overlaps another link: left out");
                    continue;
                }
                if out.iter().any(|(_, o, ol)| o.serial == d.serial && ol.edge() == l.edge()) {
                    tracing::warn!(serial = %d.serial, output = %l.output, edge = %l.edge, "a second link on the same side of the device: left out");
                    continue;
                }
                if out.len() >= MAX_LINKS {
                    tracing::warn!(serial = %d.serial, output = %l.output, "more than {MAX_LINKS} links: left out");
                    continue;
                }
                out.push((out.len() as u8 + 1, d, l));
            }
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
        let links: Vec<_> = cfg.universal_links().into_iter().map(|(i, d, _)| (i, d.serial.as_str())).collect();
        assert_eq!(links, vec![(1, "R52T"), (2, "P")]);
        assert_eq!(cfg.devices[0].links()[0].span(), Some(Span::FULL));
        assert_eq!(cfg.devices[0].resist, 24);
        // F61: a file without them gets the deliberate push.
        assert_eq!(cfg.devices[0].push(), (120, 150, 200));
        assert_eq!(cfg.devices[0].push_rule(), crate::session::PushRule::default());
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
                name: "Tab S7 FE".into(),
                resist: 30,
                ..DeviceLink::new("R52T", "DP-1", Edge::Right)
            }],
            ..Config::default()
        };
        cfg.save(&path).unwrap();
        assert_eq!(Config::load(&path).unwrap(), cfg);
        // The whole edge writes nothing new: the file stays as it was.
        let raw = std::fs::read_to_string(&path).unwrap();
        assert!(!raw.contains("start") && !raw.contains("end"), "{raw}");
        assert!(!raw.contains("push"), "{raw}");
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
        let links: Vec<_> = cfg.universal_links().into_iter().map(|(i, d, _)| (i, d.serial.as_str())).collect();
        assert_eq!(links, vec![(1, "TAB"), (2, "S22"), (3, "OK")]);
        assert_eq!(
            cfg.devices[1].links()[0].span(),
            Some(Span {
                start: 6000,
                end: 10_000
            })
        );
        // A device turned off claims nothing.
        let mut cfg = cfg;
        cfg.devices[0].mode = Mode::Off;
        let links: Vec<_> = cfg.universal_links().into_iter().map(|(_, d, _)| d.serial.as_str()).collect();
        // BAD1 still overlaps S22.
        assert_eq!(links, vec!["S22", "OK"]);
    }
}

#[cfg(test)]
mod push_tests {
    use super::*;

    #[test]
    fn the_push_is_configurable_and_kept_within_limits() {
        let cfg: Config = serde_json::from_str(
            r#"{"devices":[
                {"serial":"A","output":"DP-1","edge":"right","push_px":200,"push_ms":300,"push_gap_ms":150},
                {"serial":"B","output":"DP-1","edge":"left","push_px":1,"push_ms":60000,"push_gap_ms":0,"resist":0}
            ]}"#,
        )
        .unwrap();
        assert_eq!(cfg.devices[0].push(), (200, 300, 150));
        assert_eq!(cfg.devices[1].push(), (MIN_RESIST, MAX_PUSH_MS, MIN_PUSH_GAP_MS));
        assert_eq!(cfg.devices[1].resist_px(), MIN_RESIST);
        // Set ones are written back.
        let raw = serde_json::to_string(&cfg).unwrap();
        assert!(raw.contains("\"push_px\":200") && raw.contains("\"push_gap_ms\":150"), "{raw}");
    }
}

#[cfg(test)]
mod links_tests {
    use super::*;

    /// The Gabriel's picture: the Tab below eDP-1 and left of DP-2; the
    /// Galaxy right of DP-2 and below HDMI-A-1.
    const TWO_BY_TWO: &str = r#"{"devices":[
        {"serial":"TAB","name":"Tab-S7-Lite","peer":"tab","ui":{"color":3},"output":"eDP-1","edge":"bottom",
         "links":[{"output":"eDP-1","edge":"bottom"},{"output":"DP-2","edge":"left","resist":40}]},
        {"serial":"S22","links":[{"output":"DP-2","edge":"right"},{"output":"HDMI-A-1","edge":"bottom","start":80}]}
    ],"future":true}"#;

    #[test]
    fn a_device_has_several_links_and_each_gets_an_id() {
        let cfg: Config = serde_json::from_str(TWO_BY_TWO).unwrap();
        let got: Vec<_> = cfg
            .universal_links()
            .into_iter()
            .map(|(id, d, l)| (id, d.serial.clone(), l.output.clone(), l.edge().unwrap()))
            .collect();
        assert_eq!(
            got,
            vec![
                (1, "TAB".to_string(), "eDP-1".to_string(), Edge::Bottom),
                (2, "TAB".to_string(), "DP-2".to_string(), Edge::Left),
                (3, "S22".to_string(), "DP-2".to_string(), Edge::Right),
                (4, "S22".to_string(), "HDMI-A-1".to_string(), Edge::Bottom),
            ]
        );
        let tab = &cfg.devices[0];
        assert_eq!(tab.peer(), Some("tab"));
        assert_eq!(cfg.devices[1].peer(), None);
        let l = tab.links();
        assert_eq!((tab.resist_px_on(&l[0]), tab.resist_px_on(&l[1])), (24, 40));
        // What this side does not know is written back untouched.
        let back = serde_json::to_value(&cfg).unwrap();
        assert_eq!(back["devices"][0]["ui"], serde_json::json!({"color": 3}));
        assert_eq!(back["devices"][0]["links"][1]["resist"], serde_json::json!(40));
        assert_eq!(back["future"], serde_json::json!(true));
        assert_eq!(serde_json::from_value::<Config>(back).unwrap(), cfg);
    }

    // R-F61 M2: a Settings that knows no `links` moves the device in its own
    // fields and leaves `links` as it was: the move wins over the first link.
    #[test]
    fn a_move_by_an_older_settings_wins_over_the_first_link() {
        let mut cfg: Config = serde_json::from_str(TWO_BY_TWO).unwrap();
        let tab = &mut cfg.devices[0];
        tab.output = "HDMI-A-1".into();
        tab.edge = "top".into();
        tab.start = 10.0;
        let l = tab.links();
        assert_eq!((l[0].output.as_str(), l[0].edge.as_str(), l[0].start, l[0].end), ("HDMI-A-1", "top", 10.0, 100.0));
        assert_eq!(l[1].output, "DP-2", "the other links stay");
        // Fields that match the first link (as a newer Settings writes
        // them), or none at all: `links` as they are.
        let cfg: Config = serde_json::from_str(TWO_BY_TWO).unwrap();
        assert_eq!(cfg.devices[0].links()[0].output, "eDP-1");
        assert_eq!(cfg.devices[1].links()[0].output, "DP-2");
    }

    // R-F61: one side of a device faces one link. A second on an edge of the
    // same name (another output's left edge, another stretch of the same)
    // is left out: a push past that side could go back through either.
    #[test]
    fn a_second_link_on_the_same_side_of_a_device_is_left_out() {
        let mut cfg: Config = serde_json::from_str(TWO_BY_TWO).unwrap();
        cfg.devices[0].links.as_mut().unwrap().push(EdgeLink::new("HDMI-A-1", Edge::Left, 0.0, 50.0));
        cfg.devices[0].links.as_mut().unwrap().push(EdgeLink::new("eDP-1", Edge::Bottom, 0.0, 10.0));
        // Another device may be there.
        cfg.devices[1].links.as_mut().unwrap().push(EdgeLink::new("HDMI-A-1", Edge::Left, 60.0, 100.0));
        let ids: Vec<_> = cfg.universal_links().into_iter().map(|(id, d, l)| format!("{id} {} {} {}", d.serial, l.output, l.edge)).collect();
        assert_eq!(
            ids,
            ["1 TAB eDP-1 bottom", "2 TAB DP-2 left", "3 S22 DP-2 right", "4 S22 HDMI-A-1 bottom", "5 S22 HDMI-A-1 left"]
        );
    }

    #[test]
    fn links_of_different_devices_never_share_a_stretch() {
        let mut cfg: Config = serde_json::from_str(TWO_BY_TWO).unwrap();
        // The Galaxy's third link on the Tab's stretch below eDP-1: left out.
        cfg.devices[1].links.as_mut().unwrap().push(EdgeLink::new("eDP-1", Edge::Bottom, 40.0, 60.0));
        // A stretch of the Tab's own that overlaps another of its: left out.
        cfg.devices[0].links.as_mut().unwrap().push(EdgeLink::new("DP-2", Edge::Left, 90.0, 100.0));
        let ids: Vec<_> = cfg.universal_links().into_iter().map(|(id, d, l)| format!("{id} {} {} {}", d.serial, l.output, l.edge)).collect();
        assert_eq!(ids, ["1 TAB eDP-1 bottom", "2 TAB DP-2 left", "3 S22 DP-2 right", "4 S22 HDMI-A-1 bottom"]);
    }

    #[test]
    fn at_most_sixteen_links() {
        let mut d = DeviceLink::new("A", "", Edge::Left);
        d.output.clear();
        d.edge.clear();
        assert!(d.links().is_empty());
        // Five devices, one on each side of their own output: 20 links.
        let devices = (0..5)
            .map(|i| DeviceLink {
                serial: format!("D{i}"),
                links: Some(
                    [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom]
                        .map(|e| EdgeLink::new(&format!("DP-{i}"), e, 0.0, 100.0))
                        .to_vec(),
                ),
                ..d.clone()
            })
            .collect();
        let cfg = Config {
            devices,
            ..Config::default()
        };
        let ids: Vec<u8> = cfg.universal_links().into_iter().map(|(id, _, _)| id).collect();
        assert_eq!(ids, (1..=16).collect::<Vec<u8>>());
    }
}
