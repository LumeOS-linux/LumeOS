// SPDX-License-Identifier: GPL-3.0-or-later
//! `~/.config/lume-connect/universal.json` as the shell sees it: which Android
//! device sits beyond which stretch of which edge (Universal Control, run by
//! `lumed`). Settings > Displays arranges it; the Dock leaves the devices'
//! stretches alone. The rules mirror `lume-universal`'s `config.rs`: a
//! stretch is `start..end` in % of the edge from its top (left and right
//! edges) or left end (top and bottom), at least [`MIN_SPAN_PCT`] long, and a
//! device overlapping an earlier one on the same edge is left out.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::hypr::Monitor;

/// Shortest stretch, in % of the edge (as in `lume-universal`).
pub const MIN_SPAN_PCT: f64 = 5.0;
/// Two monitors closer than this (logical px) touch: the same seam
/// tolerance as the compositor's edge barrier (`SEAM_TOLERANCE`).
const TOUCH_TOL: f32 = 16.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Left,
    Right,
    Top,
    Bottom,
}

impl Edge {
    pub const ALL: [Edge; 4] = [Edge::Left, Edge::Right, Edge::Top, Edge::Bottom];

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "left" => Self::Left,
            "right" => Self::Right,
            "top" => Self::Top,
            "bottom" => Self::Bottom,
            _ => return None,
        })
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Left => "left",
            Self::Right => "right",
            Self::Top => "top",
            Self::Bottom => "bottom",
        }
    }

    pub fn is_vertical(self) -> bool {
        matches!(self, Self::Left | Self::Right)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Universal,
    Sidecar,
    Off,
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

/// One device. Fields this side does not know (`resist`, `pointer_speed`,
/// anything newer) ride along untouched in `rest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Device {
    pub serial: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub mode: Mode,
    pub output: String,
    pub edge: String,
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub start: f64,
    #[serde(default = "hundred", skip_serializing_if = "is_hundred")]
    pub end: f64,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl Device {
    pub fn new(serial: &str, name: &str, output: &str, edge: Edge, start: f64, end: f64) -> Self {
        Self {
            serial: serial.into(),
            name: name.into(),
            mode: Mode::Universal,
            output: output.into(),
            edge: edge.name().into(),
            start,
            end,
            rest: Map::new(),
        }
    }

    pub fn edge(&self) -> Option<Edge> {
        Edge::parse(&self.edge)
    }

    /// The stretch in 0..1, `None` when `lume-universal` would refuse it.
    pub fn stretch(&self) -> Option<(f64, f64)> {
        let (a, b) = (self.start, self.end);
        (a.is_finite() && b.is_finite() && 0.0 <= a && b <= 100.0 && b - a >= MIN_SPAN_PCT)
            .then_some((a / 100.0, b / 100.0))
    }

    fn overlaps(&self, other: &Device) -> bool {
        let (Some((a0, a1)), Some((b0, b1))) = (self.stretch(), other.stretch()) else {
            return false;
        };
        self.output == other.output && self.edge() == other.edge() && a0 < b1 && b0 < a1
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Config {
    #[serde(default)]
    pub devices: Vec<Device>,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

pub fn default_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")));
    match base {
        Some(b) => b.join("lume-connect/universal.json"),
        None => PathBuf::new(),
    }
}

impl Config {
    /// Missing or unreadable: no device (the Dock then keeps its whole edge).
    pub fn read() -> Self {
        Self::load(&default_path()).unwrap_or_default()
    }

    pub fn load(path: &Path) -> std::io::Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(raw) => serde_json::from_str(&raw)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e),
        }
    }

    /// Written to a temporary file and renamed: `lumed` and the compositor
    /// never read half of it.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if path.as_os_str().is_empty() {
            return Err(std::io::ErrorKind::NotFound.into());
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let tmp = path.with_extension("json.tmp");
        let raw = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, raw + "\n")?;
        std::fs::rename(tmp, path)
    }

    /// The devices that cross, as `lume-universal` takes them (first come on
    /// an edge wins an overlap).
    pub fn crossing(&self) -> Vec<&Device> {
        let mut out: Vec<&Device> = Vec::new();
        for d in self.devices.iter().take(250) {
            if d.mode != Mode::Universal || d.edge().is_none() || d.stretch().is_none() {
                continue;
            }
            if out.iter().any(|o| o.overlaps(d)) {
                continue;
            }
            out.push(d);
        }
        out
    }

    /// Stretches (0..1) of `edge` of `output` that belong to a device.
    pub fn stretches_on(&self, output: &str, edge: Edge) -> Vec<(f64, f64)> {
        self.crossing()
            .into_iter()
            .filter(|d| d.output == output && d.edge() == Some(edge))
            .filter_map(Device::stretch)
            .collect()
    }
}

/// `spans` (px along an edge) minus the `holes` (0..1 of an edge `len` px
/// long). Pieces under 4 px are dropped, as the Dock does.
pub fn subtract(spans: &[(f32, f32)], holes: &[(f64, f64)], len: f32) -> Vec<(f32, f32)> {
    let mut out: Vec<(f32, f32)> = spans.to_vec();
    for &(h0, h1) in holes {
        let (h0, h1) = (h0 as f32 * len, h1 as f32 * len);
        out = out
            .into_iter()
            .flat_map(|(a, b)| {
                if h1 <= a || h0 >= b {
                    return vec![(a, b)];
                }
                let mut v = Vec::with_capacity(2);
                if h0 > a {
                    v.push((a, h0));
                }
                if h1 < b {
                    v.push((h1, b));
                }
                v
            })
            .collect();
    }
    out.retain(|(a, b)| b - a >= 4.0);
    out
}

/// A monitor's rectangle in the desktop's logical coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn of(m: &Monitor) -> Self {
        let (w, h) = m.logical_size();
        Self {
            x: m.x as f32,
            y: m.y as f32,
            w,
            h,
        }
    }
}

/// Parts (0..1) of `edge` of `out` where another monitor continues: the
/// pointer goes on to that monitor there, so no device may sit on them.
pub fn shared_parts(out: Rect, edge: Edge, others: &[Rect]) -> Vec<(f64, f64)> {
    let mut parts = Vec::new();
    for o in others {
        let (touch, a, b, base, len) = match edge {
            Edge::Right => ((o.x - (out.x + out.w)).abs() <= TOUCH_TOL, o.y, o.y + o.h, out.y, out.h),
            Edge::Left => (((o.x + o.w) - out.x).abs() <= TOUCH_TOL, o.y, o.y + o.h, out.y, out.h),
            Edge::Bottom => ((o.y - (out.y + out.h)).abs() <= TOUCH_TOL, o.x, o.x + o.w, out.x, out.w),
            Edge::Top => (((o.y + o.h) - out.y).abs() <= TOUCH_TOL, o.x, o.x + o.w, out.x, out.w),
        };
        if !touch || len <= 0.0 {
            continue;
        }
        let lo = ((a - base) / len).clamp(0.0, 1.0) as f64;
        let hi = ((b - base) / len).clamp(0.0, 1.0) as f64;
        if hi - lo > 1e-4 {
            parts.push((lo, hi));
        }
    }
    parts.sort_by(|p, q| p.0.total_cmp(&q.0));
    parts
}

/// Why a device may not take a stretch, if it may not.
#[derive(Debug, Clone, PartialEq)]
pub enum Refusal {
    /// Too short, reversed or outside the edge.
    BadStretch,
    /// Another monitor continues there.
    SharedEdge,
    /// Another device (its serial) has part of it.
    Taken(String),
    /// No such monitor in the layout.
    NoOutput,
}

/// Checks `dev` against the layout and the other devices of `cfg` (itself
/// excluded by serial). Settings never writes a refused arrangement.
pub fn check(cfg: &Config, dev: &Device, monitors: &[Monitor]) -> Result<(), Refusal> {
    let Some((a, b)) = dev.stretch() else {
        return Err(Refusal::BadStretch);
    };
    let Some(edge) = dev.edge() else {
        return Err(Refusal::BadStretch);
    };
    let Some(m) = monitors.iter().find(|m| m.name == dev.output) else {
        return Err(Refusal::NoOutput);
    };
    let others: Vec<Rect> = monitors.iter().filter(|o| o.name != m.name).map(Rect::of).collect();
    if shared_parts(Rect::of(m), edge, &others)
        .iter()
        .any(|&(s0, s1)| a < s1 && s0 < b)
    {
        return Err(Refusal::SharedEdge);
    }
    if dev.mode == Mode::Universal
        && let Some(o) = cfg.devices.iter().find(|o| {
            o.serial != dev.serial && o.mode == Mode::Universal && o.overlaps(dev)
        })
    {
        return Err(Refusal::Taken(o.serial.clone()));
    }
    Ok(())
}

/// Free room (0..1) on `edge` of `output` for a device: neither shared with
/// another monitor nor taken by another device (`except` is the one moving).
pub fn free_parts(cfg: &Config, monitors: &[Monitor], output: &str, edge: Edge, except: &str) -> Vec<(f64, f64)> {
    let Some(m) = monitors.iter().find(|m| m.name == output) else {
        return Vec::new();
    };
    let others: Vec<Rect> = monitors.iter().filter(|o| o.name != m.name).map(Rect::of).collect();
    let mut blocked = shared_parts(Rect::of(m), edge, &others);
    blocked.extend(
        cfg.devices
            .iter()
            .filter(|d| d.serial != except && d.mode == Mode::Universal && d.output == output)
            .filter(|d| d.edge() == Some(edge))
            .filter_map(Device::stretch),
    );
    blocked.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut free = Vec::new();
    let mut at = 0.0;
    for (a, b) in blocked {
        if a > at {
            free.push((at, a));
        }
        at = f64::max(at, b);
    }
    if at < 1.0 {
        free.push((at, 1.0));
    }
    free.retain(|(a, b)| (b - a) * 100.0 >= MIN_SPAN_PCT);
    free
}

/// `(a, b)` (0..1) as the % the file keeps (tenths of a percent), rounded
/// inward so it stays inside the free part of `free` that holds it, and at
/// least [`MIN_SPAN_PCT`] long within it. `None`: no free part holds it, or
/// none long enough once on the grid.
pub fn stretch_pct(free: &[(f64, f64)], (a, b): (f64, f64)) -> Option<(f64, f64)> {
    const EPS: f64 = 1e-6;
    let up = |v: f64| (v * 1000.0 - EPS).ceil() as i64;
    let down = |v: f64| (v * 1000.0 + EPS).floor() as i64;
    let &(f0, f1) = free.iter().find(|&&(f0, f1)| a >= f0 - EPS && b <= f1 + EPS)?;
    let (f0, f1) = (up(f0), down(f1));
    let (mut s, mut e) = (up(a).max(f0), down(b).min(f1));
    let pct = |t: i64| t as f64 / 10.0;
    let long = |s: i64, e: i64| e > s && pct(e) - pct(s) >= MIN_SPAN_PCT;
    // A tenth more where the float difference of the two ends falls short.
    for _ in 0..2 {
        if long(s, e) {
            break;
        }
        let want = (MIN_SPAN_PCT * 10.0).round() as i64 + i64::from(e - s >= 50);
        if s + want <= f1 {
            e = s + want;
        } else {
            s = (f1 - want).max(f0);
            e = f1;
        }
    }
    long(s, e).then(|| (pct(s), pct(e)))
}

/// Puts a stretch `len` long (0..1) centred near `want` inside the free room
/// that is closest to it. `None`: no room that long on that edge.
pub fn place(free: &[(f64, f64)], want: f64, len: f64) -> Option<(f64, f64)> {
    free.iter()
        .filter(|(a, b)| b - a >= len - 1e-9)
        .map(|&(a, b)| {
            let start = (want - len / 2.0).clamp(a, b - len);
            (start, start + len)
        })
        .min_by(|p, q| {
            let d = |s: &(f64, f64)| ((s.0 + s.1) / 2.0 - want).abs();
            d(p).total_cmp(&d(q))
        })
}

/// Has the running `lumed` of this user pick the file up (SIGHUP). `false`
/// when none runs: it reads the file when it starts.
pub fn reload_lumed() -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(uid) = std::fs::metadata("/proc/self").map(|m| m.uid()) else {
        return false;
    };
    let mut any = false;
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else {
            continue;
        };
        if entry.metadata().ok().map(|m| m.uid()) != Some(uid) {
            continue;
        }
        let Ok(exe) = std::fs::read_link(entry.path().join("exe")) else {
            continue;
        };
        if exe.file_name().and_then(|n| n.to_str()) == Some("lumed") {
            // SAFETY: plain kill(2) on a pid of ours.
            any |= unsafe { libc::kill(pid, libc::SIGHUP) } == 0;
        }
    }
    any
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon(name: &str, x: i32, y: i32, width: i32, height: i32, scale: f64) -> Monitor {
        Monitor {
            name: name.into(),
            x,
            y,
            width,
            height,
            scale,
            ..Monitor::default()
        }
    }

    /// The gr08: eDP-1 left of HDMI-A-1 (2560x1440 logical), DP-2 below it.
    fn gr08() -> Vec<Monitor> {
        vec![
            mon("eDP-1", 0, 40, 1920, 1200, 1.0),
            mon("HDMI-A-1", 1920, 0, 3840, 2160, 1.5),
            mon("DP-2", 1920, 1440, 1920, 1080, 1.0),
        ]
    }

    #[test]
    fn the_current_file_reads_and_writes_back_unchanged() {
        let raw = r#"{"devices":[{"serial":"RX2W4026KVH","name":"Tab","mode":"universal","output":"HDMI-A-1","edge":"right","resist":24}]}"#;
        let cfg: Config = serde_json::from_str(raw).unwrap();
        assert_eq!(cfg.devices[0].stretch(), Some((0.0, 1.0)));
        assert_eq!(cfg.devices[0].rest.get("resist"), Some(&serde_json::json!(24)));
        let back: Value = serde_json::to_value(&cfg).unwrap();
        assert_eq!(back, serde_json::from_str::<Value>(raw).unwrap());
    }

    #[test]
    fn the_dock_keeps_what_the_devices_leave() {
        let spans = [(0.0, 1000.0)];
        assert_eq!(subtract(&spans, &[(0.25, 0.5)], 1000.0), vec![(0.0, 250.0), (500.0, 1000.0)]);
        assert_eq!(subtract(&spans, &[(0.0, 1.0)], 1000.0), vec![]);
        assert_eq!(subtract(&spans, &[(0.998, 1.0)], 1000.0), vec![(0.0, 998.0)]);
        // A sliver under 4 px is no target.
        assert_eq!(subtract(&spans, &[(0.002, 1.0)], 1000.0), vec![]);
        let split = [(0.0, 300.0), (700.0, 1000.0)];
        assert_eq!(subtract(&split, &[(0.2, 0.8)], 1000.0), vec![(0.0, 200.0), (800.0, 1000.0)]);
    }

    #[test]
    fn edges_where_a_monitor_continues_are_refused() {
        let ms = gr08();
        let mut cfg = Config::default();
        // Right of HDMI-A-1: free.
        let tab = Device::new("TAB", "Tab", "HDMI-A-1", Edge::Right, 0.0, 60.0);
        assert_eq!(check(&cfg, &tab, &ms), Ok(()));
        // Left of HDMI-A-1: eDP-1 covers y 40..1240 of 0..1440.
        let left = |a, b| Device::new("S22", "S22", "HDMI-A-1", Edge::Left, a, b);
        assert_eq!(check(&cfg, &left(0.0, 2.0 + 3.0), &ms), Err(Refusal::SharedEdge));
        assert_eq!(check(&cfg, &left(10.0, 50.0), &ms), Err(Refusal::SharedEdge));
        assert_eq!(check(&cfg, &left(88.0, 100.0), &ms), Ok(()));
        // Bottom of HDMI-A-1: DP-2 covers x 1920..3840 of 1920..4480.
        let bottom = |a, b| Device::new("S22", "S22", "HDMI-A-1", Edge::Bottom, a, b);
        assert_eq!(check(&cfg, &bottom(10.0, 30.0), &ms), Err(Refusal::SharedEdge));
        assert_eq!(check(&cfg, &bottom(80.0, 100.0), &ms), Ok(()));
        // Another device's stretch.
        cfg.devices.push(tab);
        let phone = Device::new("S22", "S22", "HDMI-A-1", Edge::Right, 50.0, 100.0);
        assert_eq!(check(&cfg, &phone, &ms), Err(Refusal::Taken("TAB".into())));
        let phone = Device::new("S22", "S22", "HDMI-A-1", Edge::Right, 60.0, 100.0);
        assert_eq!(check(&cfg, &phone, &ms), Ok(()));
        // Off claims nothing.
        cfg.devices[0].mode = Mode::Off;
        let phone = Device::new("S22", "S22", "HDMI-A-1", Edge::Right, 50.0, 100.0);
        assert_eq!(check(&cfg, &phone, &ms), Ok(()));
        assert_eq!(check(&cfg, &Device::new("X", "", "HDMI-A-1", Edge::Right, 0.0, 3.0), &ms), Err(Refusal::BadStretch));
        assert_eq!(check(&cfg, &Device::new("X", "", "DP-9", Edge::Right, 0.0, 30.0), &ms), Err(Refusal::NoOutput));
    }

    #[test]
    fn free_room_and_placement() {
        let ms = gr08();
        let mut cfg = Config::default();
        cfg.devices.push(Device::new("TAB", "Tab", "HDMI-A-1", Edge::Right, 0.0, 60.0));
        let free = free_parts(&cfg, &ms, "HDMI-A-1", Edge::Right, "S22");
        assert_eq!(free, vec![(0.6, 1.0)]);
        // The tablet itself may use the whole edge.
        assert_eq!(free_parts(&cfg, &ms, "HDMI-A-1", Edge::Right, "TAB"), vec![(0.0, 1.0)]);
        // Wanted at the top, pushed down into the free room.
        let p = place(&free, 0.1, 0.3).unwrap();
        assert!((p.0 - 0.6).abs() < 1e-9 && (p.1 - 0.9).abs() < 1e-9, "{p:?}");
        assert_eq!(place(&free, 0.5, 0.5), None);
        // Bottom of HDMI-A-1: only past DP-2 (x 3840..4480 = 0.75..1).
        let free = free_parts(&cfg, &ms, "HDMI-A-1", Edge::Bottom, "S22");
        assert_eq!(free.len(), 1);
        assert!((free[0].0 - 0.75).abs() < 1e-6 && free[0].1 == 1.0, "{free:?}");
    }

    #[test]
    fn stretches_go_on_the_grid_inside_the_free_room() {
        let ms = gr08();
        let cfg = Config::default();
        // Left of HDMI-A-1 is free from 1240/1440 = 0.8611.. on.
        let free = free_parts(&cfg, &ms, "HDMI-A-1", Edge::Left, "S22");
        let (a, b) = stretch_pct(&free, (free[0].0, 1.0)).unwrap();
        assert_eq!((a, b), (86.2, 100.0));
        let dev = Device::new("S22", "S22", "HDMI-A-1", Edge::Left, a, b);
        assert_eq!(check(&cfg, &dev, &ms), Ok(()));
        // Rounded inward, never past the free room.
        assert_eq!(stretch_pct(&[(0.25, 0.75)], (0.2504, 0.7496)), Some((25.1, 74.9)));
        assert_eq!(stretch_pct(&[(0.25, 0.75)], (0.25, 0.75)), Some((25.0, 75.0)));
        // Not inside any free part.
        assert_eq!(stretch_pct(&[(0.25, 0.75)], (0.2, 0.5)), None);
        // Every minimum stretch on the grid passes the minimum.
        for t in 0..=950 {
            let free = [(f64::from(t) / 1000.0, 1.0)];
            let got = stretch_pct(&free, (f64::from(t) / 1000.0, f64::from(t + 50) / 1000.0)).unwrap();
            let dev = Device::new("X", "", "HDMI-A-1", Edge::Right, got.0, got.1);
            assert!(dev.stretch().is_some(), "{got:?}");
        }
        // A free part too short once on the grid.
        assert_eq!(stretch_pct(&[(0.1001, 0.1499)], (0.1001, 0.1499)), None);
    }

    #[test]
    fn a_gap_under_the_seam_tolerance_still_touches() {
        let out = Rect { x: 0.0, y: 0.0, w: 1000.0, h: 1000.0 };
        let near = Rect { x: 1010.0, y: 0.0, w: 500.0, h: 500.0 };
        let far = Rect { x: 1020.0, y: 0.0, w: 500.0, h: 500.0 };
        assert_eq!(shared_parts(out, Edge::Right, &[near]), vec![(0.0, 0.5)]);
        assert_eq!(shared_parts(out, Edge::Right, &[far]), vec![]);
    }

    #[test]
    fn overlaps_leave_the_later_device_out() {
        let mut cfg = Config::default();
        cfg.devices.push(Device::new("A", "", "DP-1", Edge::Right, 0.0, 60.0));
        cfg.devices.push(Device::new("B", "", "DP-1", Edge::Right, 50.0, 100.0));
        cfg.devices.push(Device::new("C", "", "DP-1", Edge::Bottom, 0.0, 100.0));
        let names: Vec<_> = cfg.crossing().iter().map(|d| d.serial.as_str()).collect();
        assert_eq!(names, ["A", "C"]);
        assert_eq!(cfg.stretches_on("DP-1", Edge::Right), vec![(0.0, 0.6)]);
        assert_eq!(cfg.stretches_on("DP-1", Edge::Bottom), vec![(0.0, 1.0)]);
    }
}
