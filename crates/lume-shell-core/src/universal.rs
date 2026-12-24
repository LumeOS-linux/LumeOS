// SPDX-License-Identifier: GPL-3.0-or-later
//! `~/.config/lume-connect/universal.json` as the shell sees it: which Android
//! device sits beyond which stretches of which edges (Universal Control, run
//! by `lumed`). Settings > Displays arranges it; the Dock leaves the devices'
//! stretches alone. The rules mirror `lume-universal`'s `config.rs`: a device
//! has `links`, each a stretch `start..end` in % of an edge from its top
//! (left and right edges) or left end (top and bottom), at least
//! [`MIN_SPAN_PCT`] long; a link overlapping an earlier one (of any device)
//! on the same edge is left out, and at most [`MAX_LINKS`] cross in all.
//!
//! The older file had one link per device, in the device's own `output`,
//! `edge`, `start` and `end`: it is read as that one link, and the first link
//! is still written there too while a `lumed` that knows no `links` may read
//! the file. When those fields differ from the first link, a Settings that
//! knows no `links` moved the device: they win over the first link.
//!
//! One side of a device faces one link: a second link of a device on an
//! edge of the same name (the same side of it faces both) is left out.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::hypr::Monitor;

/// Shortest stretch, in % of the edge (as in `lume-universal`).
pub const MIN_SPAN_PCT: f64 = 5.0;
/// Links that cross, of all the devices together: the compositor's barrier
/// ids are 1..=16.
pub const MAX_LINKS: usize = 16;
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

/// One stretch of one edge of one output that a device sits beyond. Fields
/// this side does not know (`resist`, anything newer) ride along in `rest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub output: String,
    pub edge: String,
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    pub start: f64,
    #[serde(default = "hundred", skip_serializing_if = "is_hundred")]
    pub end: f64,
    #[serde(flatten)]
    pub rest: Map<String, Value>,
}

impl Link {
    pub fn new(output: &str, edge: Edge, start: f64, end: f64) -> Self {
        Self {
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

    /// Both well formed, on the same edge of the same output, and sharing
    /// part of it (touching ends do not overlap).
    pub fn overlaps(&self, other: &Link) -> bool {
        let (Some((a0, a1)), Some((b0, b1))) = (self.stretch(), other.stretch()) else {
            return false;
        };
        self.output == other.output && self.edge() == other.edge() && self.edge().is_some() && a0 < b1 && b0 < a1
    }

    /// Well formed: a known edge and a stretch `lume-universal` takes.
    pub fn valid(&self) -> bool {
        self.edge().is_some() && self.stretch().is_some()
    }
}

/// One device. Fields this side does not know (`resist`, `pointer_speed`,
/// `peer`, `ui`, anything newer) ride along untouched in `rest`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(from = "RawDevice", into = "RawDevice")]
pub struct Device {
    pub serial: String,
    pub name: String,
    pub mode: Mode,
    pub links: Vec<Link>,
    pub rest: Map<String, Value>,
}

/// A device as the file has it: `links`, or the older single link in the
/// device's own fields (ignored when `links` is there).
#[derive(Clone, Serialize, Deserialize)]
struct RawDevice {
    serial: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    mode: Mode,
    #[serde(default)]
    output: String,
    #[serde(default)]
    edge: String,
    #[serde(default = "zero", skip_serializing_if = "is_zero")]
    start: f64,
    #[serde(default = "hundred", skip_serializing_if = "is_hundred")]
    end: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    links: Option<Vec<Link>>,
    #[serde(flatten)]
    rest: Map<String, Value>,
}

impl From<RawDevice> for Device {
    fn from(r: RawDevice) -> Self {
        let links = match r.links {
            // Moved by a Settings that knows no `links`: that wins.
            Some(mut links) => {
                if let Some(first) = links.first_mut()
                    && !(r.output.is_empty() && r.edge.is_empty())
                    && (first.output != r.output || first.edge != r.edge || first.start != r.start || first.end != r.end)
                {
                    first.output = r.output;
                    first.edge = r.edge;
                    first.start = r.start;
                    first.end = r.end;
                }
                links
            }
            None if r.output.is_empty() && r.edge.is_empty() => Vec::new(),
            None => vec![Link {
                output: r.output,
                edge: r.edge,
                start: r.start,
                end: r.end,
                rest: Map::new(),
            }],
        };
        Self {
            serial: r.serial,
            name: r.name,
            mode: r.mode,
            links,
            rest: r.rest,
        }
    }
}

impl From<Device> for RawDevice {
    /// The first link mirrored in the device's own fields, for a `lumed`
    /// that knows no `links` (none: an empty edge it skips).
    fn from(d: Device) -> Self {
        let (output, edge, start, end) = match d.links.first() {
            Some(l) => (l.output.clone(), l.edge.clone(), l.start, l.end),
            None => (String::new(), String::new(), 0.0, 100.0),
        };
        Self {
            serial: d.serial,
            name: d.name,
            mode: d.mode,
            output,
            edge,
            start,
            end,
            links: Some(d.links),
            rest: d.rest,
        }
    }
}

impl Device {
    /// A device with one link.
    pub fn new(serial: &str, name: &str, output: &str, edge: Edge, start: f64, end: f64) -> Self {
        Self {
            serial: serial.into(),
            name: name.into(),
            mode: Mode::Universal,
            links: vec![Link::new(output, edge, start, end)],
            rest: Map::new(),
        }
    }

    /// The pairing id (`device_id` of the Sidecar hello) this device answers
    /// to, when the file knows it: how `lumed` tells it is in a Sidecar
    /// session, whichever way (cable or Wi-Fi) that came.
    pub fn peer(&self) -> Option<&str> {
        self.rest.get("peer").and_then(Value::as_str).filter(|p| !p.is_empty())
    }

    /// Puts link `i` at a stretch (a new link when `i` is past the last).
    pub fn place(&mut self, i: usize, output: &str, edge: Edge, start: f64, end: f64) {
        match self.links.get_mut(i) {
            Some(l) => {
                l.output = output.into();
                l.edge = edge.name().into();
                l.start = start;
                l.end = end;
            }
            None => self.links.push(Link::new(output, edge, start, end)),
        }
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

    /// The links that cross, with their devices, as `lume-universal` takes
    /// them: in file order, a link overlapping an earlier one (of any
    /// device) is left out, and so is one on the same side as an earlier
    /// one of its device, and any past the [`MAX_LINKS`]th.
    pub fn crossing(&self) -> Vec<(&Device, &Link)> {
        let mut out: Vec<(&Device, &Link)> = Vec::new();
        for d in self.devices.iter().take(250) {
            if d.mode != Mode::Universal {
                continue;
            }
            for l in &d.links {
                if out.len() >= MAX_LINKS {
                    return out;
                }
                if !l.valid()
                    || out.iter().any(|(_, o)| o.overlaps(l))
                    || out.iter().any(|(od, o)| od.serial == d.serial && o.edge() == l.edge())
                {
                    continue;
                }
                out.push((d, l));
            }
        }
        out
    }

    /// Stretches (0..1) of `edge` of `output` that belong to a device.
    pub fn stretches_on(&self, output: &str, edge: Edge) -> Vec<(f64, f64)> {
        self.crossing()
            .into_iter()
            .filter(|(_, l)| l.output == output && l.edge() == Some(edge))
            .filter_map(|(_, l)| l.stretch())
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
    /// Already [`MAX_LINKS`] links cross, of all the devices together.
    TooMany,
    /// The device has another link on an edge of that name: the same side
    /// of the device would face both.
    SameSide,
}

/// Checks link `idx` of `dev` against the layout, the links of the other
/// devices of `cfg` (`dev` itself is found by serial and left out of them)
/// and `dev`'s own other links ([`Refusal::Taken`] with `dev`'s serial).
/// Settings never writes a refused arrangement.
pub fn check_link(cfg: &Config, dev: &Device, idx: usize, monitors: &[Monitor]) -> Result<(), Refusal> {
    let Some(link) = dev.links.get(idx) else {
        return Err(Refusal::BadStretch);
    };
    let Some((a, b)) = link.stretch() else {
        return Err(Refusal::BadStretch);
    };
    let Some(edge) = link.edge() else {
        return Err(Refusal::BadStretch);
    };
    let Some(m) = monitors.iter().find(|m| m.name == link.output) else {
        return Err(Refusal::NoOutput);
    };
    let others: Vec<Rect> = monitors.iter().filter(|o| o.name != m.name).map(Rect::of).collect();
    if shared_parts(Rect::of(m), edge, &others)
        .iter()
        .any(|&(s0, s1)| a < s1 && s0 < b)
    {
        return Err(Refusal::SharedEdge);
    }
    if dev.mode != Mode::Universal {
        return Ok(());
    }
    let rivals = cfg.devices.iter().filter(|o| o.serial != dev.serial && o.mode == Mode::Universal);
    if let Some(o) = rivals.clone().find(|o| o.links.iter().any(|l| l.overlaps(link))) {
        return Err(Refusal::Taken(o.serial.clone()));
    }
    if dev.links.iter().enumerate().any(|(j, l)| j != idx && l.overlaps(link)) {
        return Err(Refusal::Taken(dev.serial.clone()));
    }
    if dev.links.iter().enumerate().any(|(j, l)| j != idx && l.valid() && l.edge() == Some(edge)) {
        return Err(Refusal::SameSide);
    }
    let before = rivals.flat_map(|o| &o.links).filter(|l| l.valid()).count()
        + dev.links.iter().take(idx).filter(|l| l.valid()).count();
    if before >= MAX_LINKS {
        return Err(Refusal::TooMany);
    }
    Ok(())
}

/// Every link of `dev`, as [`check_link`] (the first refusal).
pub fn check(cfg: &Config, dev: &Device, monitors: &[Monitor]) -> Result<(), Refusal> {
    (0..dev.links.len()).try_for_each(|i| check_link(cfg, dev, i, monitors))
}

/// Free room (0..1) on `edge` of `output` for a link: neither shared with
/// another monitor nor taken by a link of a device. The device `except` is
/// the one moving: none of its links counts (`except_link` `None`), or all
/// but its link `except_link`.
pub fn free_parts(
    cfg: &Config,
    monitors: &[Monitor],
    output: &str,
    edge: Edge,
    except: &str,
    except_link: Option<usize>,
) -> Vec<(f64, f64)> {
    let Some(m) = monitors.iter().find(|m| m.name == output) else {
        return Vec::new();
    };
    let others: Vec<Rect> = monitors.iter().filter(|o| o.name != m.name).map(Rect::of).collect();
    let mut blocked = shared_parts(Rect::of(m), edge, &others);
    for d in cfg.devices.iter().filter(|d| d.mode == Mode::Universal) {
        for (j, l) in d.links.iter().enumerate() {
            let moving = d.serial == except && except_link.is_none_or(|i| i == j);
            if moving || l.output != output || l.edge() != Some(edge) {
                continue;
            }
            blocked.extend(l.stretch());
        }
    }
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

/// Asks `lumed` for one thing and waits for its answer. Blocks.
pub fn ask_lumed(ask: &Value, wait: std::time::Duration) -> std::io::Result<()> {
    use std::io::{BufRead, BufReader, Error, Write};
    let run = state_path().ancestors().nth(2).map(Path::to_path_buf).unwrap_or_default();
    let mut sock = std::os::unix::net::UnixStream::connect(run.join("lume-connect.sock"))?;
    sock.set_read_timeout(Some(wait))?;
    writeln!(sock, "{ask}")?;
    let mut line = String::new();
    BufReader::new(sock).read_line(&mut line)?;
    let answer: Value = serde_json::from_str(&line)?;
    if answer.get("ok").and_then(Value::as_bool) == Some(true) {
        return Ok(());
    }
    Err(Error::other(answer.get("error").and_then(Value::as_str).unwrap_or("lumed said no").to_string()))
}

/// Turns on again a device where Universal Control was paused: it answers once
/// the device did. Blocks.
pub fn resume(serial: &str) -> std::io::Result<()> {
    let ask = serde_json::json!({ "cmd": "universal_resume", "device": serial });
    ask_lumed(&ask, std::time::Duration::from_secs(20))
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

/// Where `lumed` tells what Universal Control is doing with each device:
/// `$XDG_RUNTIME_DIR/lume-universal/state.json`, rewritten whole (temporary
/// file and rename) on every change and removed when it stops.
pub fn state_path() -> PathBuf {
    let run = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        // SAFETY: getuid(2) cannot fail.
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() })));
    run.join("lume-universal/state.json")
}

/// The `detail` of an `Idle` one that was turned off on the device itself:
/// [`resume`] turns it on again, as the device does.
pub const PAUSED_THERE: &str = "paused on the device";

/// What Universal Control does with one device right now.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UniState {
    /// Linked: the pointer crosses to it.
    Active,
    /// Known but not linked now (not on the cable, no link that crosses).
    #[default]
    Idle,
    /// In a Sidecar session (Extend or Mirror): no crossing, no drag bridge
    /// until it ends. `detail` says which session and over what.
    PausedSidecar,
    /// Turned off in the file.
    Off,
    /// It failed to link; `detail` says why.
    Error,
    /// A state newer than this side.
    #[serde(other)]
    Unknown,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct DevState {
    #[serde(default)]
    pub serial: String,
    #[serde(default)]
    pub state: UniState,
    /// `usb`, `wifi` (the sealed channel to the Lume app) or empty: neither.
    #[serde(default)]
    pub link: String,
    /// When it came to this state, RFC 3339 in UTC.
    #[serde(default)]
    pub since: String,
    #[serde(default)]
    pub detail: String,
    /// The pairing id `lumed` found the device to have, when the file of the
    /// links has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer: Option<String>,
}

/// The whole state file. Unknown fields are ignored, missing ones default.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct State {
    #[serde(default)]
    pub v: u32,
    /// The `lumed` that wrote it: a file it left behind tells nothing.
    #[serde(default)]
    pub pid: u32,
    #[serde(default)]
    pub devices: Vec<DevState>,
}

impl State {
    /// Missing, unreadable or left by a `lumed` that is gone (or one too old
    /// to write it): no device.
    pub fn read() -> Self {
        Self::load(&state_path())
            .ok()
            .filter(State::current)
            .unwrap_or_default()
    }

    /// Its writer still runs.
    pub fn current(&self) -> bool {
        // SAFETY: kill(2) with signal 0 only checks the pid.
        self.pid != 0 && i32::try_from(self.pid).is_ok_and(|p| unsafe { libc::kill(p, 0) } == 0)
    }

    pub fn load(path: &Path) -> std::io::Result<Self> {
        let raw = std::fs::read_to_string(path)?;
        serde_json::from_str(&raw).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }

    pub fn of(&self, serial: &str) -> Option<&DevState> {
        self.devices.iter().find(|d| d.serial == serial)
    }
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
        assert_eq!(cfg.devices[0].links.len(), 1);
        assert_eq!(cfg.devices[0].links[0].stretch(), Some((0.0, 1.0)));
        assert_eq!(cfg.devices[0].rest.get("resist"), Some(&serde_json::json!(24)));
        // Written back as it was, plus the same link in `links`.
        let back: Value = serde_json::to_value(&cfg).unwrap();
        let mut want = serde_json::from_str::<Value>(raw).unwrap();
        want["devices"][0]["links"] = serde_json::json!([{"output": "HDMI-A-1", "edge": "right"}]);
        assert_eq!(back, want);
        let again: Config = serde_json::from_value(back).unwrap();
        assert_eq!(again, cfg);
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
        let free = free_parts(&cfg, &ms, "HDMI-A-1", Edge::Right, "S22", None);
        assert_eq!(free, vec![(0.6, 1.0)]);
        // The tablet itself may use the whole edge.
        assert_eq!(free_parts(&cfg, &ms, "HDMI-A-1", Edge::Right, "TAB", None), vec![(0.0, 1.0)]);
        // Wanted at the top, pushed down into the free room.
        let p = place(&free, 0.1, 0.3).unwrap();
        assert!((p.0 - 0.6).abs() < 1e-9 && (p.1 - 0.9).abs() < 1e-9, "{p:?}");
        assert_eq!(place(&free, 0.5, 0.5), None);
        // Bottom of HDMI-A-1: only past DP-2 (x 3840..4480 = 0.75..1).
        let free = free_parts(&cfg, &ms, "HDMI-A-1", Edge::Bottom, "S22", None);
        assert_eq!(free.len(), 1);
        assert!((free[0].0 - 0.75).abs() < 1e-6 && free[0].1 == 1.0, "{free:?}");
    }

    #[test]
    fn stretches_go_on_the_grid_inside_the_free_room() {
        let ms = gr08();
        let cfg = Config::default();
        // Left of HDMI-A-1 is free from 1240/1440 = 0.8611.. on.
        let free = free_parts(&cfg, &ms, "HDMI-A-1", Edge::Left, "S22", None);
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
            assert!(dev.links[0].stretch().is_some(), "{got:?}");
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
        let names: Vec<_> = cfg.crossing().iter().map(|(d, _)| d.serial.as_str()).collect();
        assert_eq!(names, ["A", "C"]);
        assert_eq!(cfg.stretches_on("DP-1", Edge::Right), vec![(0.0, 0.6)]);
        assert_eq!(cfg.stretches_on("DP-1", Edge::Bottom), vec![(0.0, 1.0)]);
    }

    #[test]
    fn links_are_read_and_the_first_is_mirrored_for_an_older_lumed() {
        let raw = r#"{"devices":[{"serial":"T","name":"Tab-S7-Lite","peer":"tab","ui":{"x":3},
            "output":"eDP-1","edge":"bottom","start":10,"end":60,
            "links":[{"output":"eDP-1","edge":"bottom","start":10,"end":60,"resist":30},
                     {"output":"DP-2","edge":"left"}]}],"future":1}"#;
        let cfg: Config = serde_json::from_str(raw).unwrap();
        let d = &cfg.devices[0];
        // With `links`, the device's own fields mirror the first.
        assert_eq!(d.links.len(), 2);
        assert_eq!((d.links[0].output.as_str(), d.links[0].edge()), ("eDP-1", Some(Edge::Bottom)));
        assert_eq!(d.links[0].rest.get("resist"), Some(&serde_json::json!(30)));
        assert_eq!(d.links[1].stretch(), Some((0.0, 1.0)));
        assert_eq!(d.peer(), Some("tab"));
        let back = serde_json::to_value(&cfg).unwrap();
        let dev = &back["devices"][0];
        assert_eq!((&dev["output"], &dev["edge"], &dev["start"], &dev["end"]), (&serde_json::json!("eDP-1"), &serde_json::json!("bottom"), &serde_json::json!(10.0), &serde_json::json!(60.0)));
        assert_eq!(dev["ui"], serde_json::json!({"x": 3}));
        assert_eq!(dev["links"][0]["resist"], serde_json::json!(30));
        assert_eq!(back["future"], serde_json::json!(1));
        assert_eq!(serde_json::from_value::<Config>(back).unwrap(), cfg);
        // No link at all: an empty edge an older `lumed` skips, read back as none.
        let none = Device { links: Vec::new(), ..cfg.devices[0].clone() };
        let v = serde_json::to_value(&none).unwrap();
        assert_eq!((&v["output"], &v["edge"], &v["links"]), (&serde_json::json!(""), &serde_json::json!(""), &serde_json::json!([])));
        assert_eq!(serde_json::from_value::<Device>(v).unwrap(), none);
        let legacy_empty: Device = serde_json::from_str(r#"{"serial":"X","output":"","edge":""}"#).unwrap();
        assert!(legacy_empty.links.is_empty());
        assert_eq!(Device::new("X", "", "DP-1", Edge::Left, 0.0, 100.0).peer(), None);
    }

    // R-F61 M2: a Settings that knows no `links` moves the device in its own
    // fields and leaves `links` as it was: the move wins over the first link.
    #[test]
    fn a_move_by_an_older_settings_wins_over_the_first_link() {
        let raw = r#"{"devices":[{"serial":"T","output":"HDMI-A-1","edge":"top","start":10,
            "links":[{"output":"eDP-1","edge":"bottom","resist":30},{"output":"DP-2","edge":"left"}]},
            {"serial":"S","links":[{"output":"DP-2","edge":"right"}]}]}"#;
        let cfg: Config = serde_json::from_str(raw).unwrap();
        let l = &cfg.devices[0].links;
        assert_eq!((l[0].output.as_str(), l[0].edge(), l[0].stretch()), ("HDMI-A-1", Some(Edge::Top), Some((0.1, 1.0))));
        assert_eq!(l[0].rest.get("resist"), Some(&serde_json::json!(30)), "the rest of the link stays");
        assert_eq!(l[1].output, "DP-2");
        // No own fields: `links` as they are.
        assert_eq!(cfg.devices[1].links[0].output, "DP-2");
        // Written back, it reads the same.
        let back: Config = serde_json::from_value(serde_json::to_value(&cfg).unwrap()).unwrap();
        assert_eq!(back, cfg);
    }

    // R-F61: one side of a device faces one link.
    #[test]
    fn a_second_link_on_the_same_side_is_refused() {
        let ms = gr08();
        let cfg = two_devices_two_links_each();
        // The Tab is below eDP-1: below DP-2 too would be its top side
        // again.
        let mut tab = cfg.devices[0].clone();
        tab.place(2, "DP-2", Edge::Bottom, 0.0, 50.0);
        assert_eq!(check_link(&cfg, &tab, 2, &ms), Err(Refusal::SameSide));
        let mut file = cfg.clone();
        file.devices[0] = tab;
        let kept: Vec<_> = file.crossing().iter().map(|(d, l)| format!("{} {} {}", d.serial, l.output, l.edge)).collect();
        assert_eq!(kept, ["TAB eDP-1 bottom", "TAB DP-2 left", "S22 DP-2 right", "S22 HDMI-A-1 bottom"]);
    }

    /// The Tab below eDP-1 and left of DP-2; a Galaxy right of DP-2 and
    /// below HDMI-A-1 (the Gabriel's picture).
    fn two_devices_two_links_each() -> Config {
        let mut tab = Device::new("TAB", "Tab-S7-Lite", "eDP-1", Edge::Bottom, 0.0, 100.0);
        tab.place(1, "DP-2", Edge::Left, 0.0, 100.0);
        let mut galaxy = Device::new("S22", "Galaxy", "DP-2", Edge::Right, 0.0, 100.0);
        galaxy.place(1, "HDMI-A-1", Edge::Bottom, 80.0, 100.0);
        Config { devices: vec![tab, galaxy], ..Config::default() }
    }

    #[test]
    fn a_device_may_sit_beyond_several_edges() {
        let ms = gr08();
        let cfg = two_devices_two_links_each();
        for d in &cfg.devices {
            assert_eq!(check(&cfg, d, &ms), Ok(()), "{}", d.serial);
        }
        let all: Vec<_> = cfg.crossing().iter().map(|(d, l)| (d.serial.as_str(), l.output.as_str())).collect();
        assert_eq!(all, [("TAB", "eDP-1"), ("TAB", "DP-2"), ("S22", "DP-2"), ("S22", "HDMI-A-1")]);
        assert_eq!(cfg.stretches_on("DP-2", Edge::Left), vec![(0.0, 1.0)]);
        assert_eq!(cfg.stretches_on("DP-2", Edge::Right), vec![(0.0, 1.0)]);
        // A link of another device on the same stretch: taken.
        let mut s22 = cfg.devices[1].clone();
        s22.place(2, "eDP-1", Edge::Bottom, 50.0, 70.0);
        assert_eq!(check_link(&cfg, &s22, 2, &ms), Err(Refusal::Taken("TAB".into())));
        // Two links of one device on the same stretch: taken by itself.
        let mut tab = cfg.devices[0].clone();
        tab.place(2, "eDP-1", Edge::Bottom, 40.0, 50.0);
        assert_eq!(check_link(&cfg, &tab, 2, &ms), Err(Refusal::Taken("TAB".into())));
        // The later of two overlapping links is left out.
        let mut loose = cfg.clone();
        loose.devices[0].place(2, "DP-2", Edge::Right, 50.0, 100.0);
        let kept: Vec<_> = loose.crossing().iter().map(|(d, l)| (d.serial.as_str(), l.output.as_str(), l.edge.as_str())).map(|(s, o, e)| format!("{s} {o} {e}")).collect();
        assert_eq!(kept, ["TAB eDP-1 bottom", "TAB DP-2 left", "TAB DP-2 right", "S22 HDMI-A-1 bottom"]);
    }

    #[test]
    fn at_most_sixteen_links_cross() {
        // Five monitors apart, a device on each side of each: 20 links.
        let ms: Vec<Monitor> = (0..5).map(|i| mon(&format!("DP-{i}"), i * 4000, 0, 1920, 1080, 1.0)).collect();
        let devices: Vec<Device> = (0..5)
            .map(|i| {
                let out = format!("DP-{i}");
                let mut d = Device::new(&format!("D{i}"), "", &out, Edge::Left, 0.0, 100.0);
                for (j, e) in [Edge::Right, Edge::Top, Edge::Bottom].into_iter().enumerate() {
                    d.place(j + 1, &out, e, 0.0, 100.0);
                }
                d
            })
            .collect();
        let all = Config { devices: devices.clone(), ..Config::default() };
        assert_eq!(all.crossing().len(), MAX_LINKS);
        // Four devices have the 16: the 16th is fine, a fifth device is not.
        let cfg = Config { devices: devices[..4].to_vec(), ..Config::default() };
        assert_eq!(check_link(&cfg, &devices[3], 3, &ms), Ok(()));
        assert_eq!(check_link(&cfg, &devices[4], 0, &ms), Err(Refusal::TooMany));
        let d = devices[4].clone();
        // Off claims nothing, so no limit.
        let off = Device { mode: Mode::Off, ..d };
        assert_eq!(check(&cfg, &off, &ms), Ok(()));
    }

    #[test]
    fn free_room_leaves_out_only_the_link_that_moves() {
        let ms = gr08();
        let mut cfg = Config::default();
        let mut tab = Device::new("TAB", "Tab", "HDMI-A-1", Edge::Right, 0.0, 40.0);
        tab.place(1, "HDMI-A-1", Edge::Right, 60.0, 100.0);
        cfg.devices.push(tab);
        // Another device: both links block.
        assert_eq!(free_parts(&cfg, &ms, "HDMI-A-1", Edge::Right, "S22", None), vec![(0.4, 0.6)]);
        // The whole device moving: nothing of it blocks.
        assert_eq!(free_parts(&cfg, &ms, "HDMI-A-1", Edge::Right, "TAB", None), vec![(0.0, 1.0)]);
        // Its link 1 moving: link 0 still blocks.
        assert_eq!(free_parts(&cfg, &ms, "HDMI-A-1", Edge::Right, "TAB", Some(1)), vec![(0.4, 1.0)]);
        assert_eq!(free_parts(&cfg, &ms, "HDMI-A-1", Edge::Right, "TAB", Some(0)), vec![(0.0, 0.6)]);
    }

    #[test]
    fn the_state_file_tolerates_what_it_does_not_know() {
        let raw = r#"{"v":1,"devices":[
            {"serial":"RX2W4026KVH","state":"paused_sidecar","link":"usb","since":"2026-12-21T15:00:00Z","detail":"extend over usb","pid":7},
            {"serial":"B","state":"dancing"},
            {"state":"active"}],"extra":true}"#;
        let st: State = serde_json::from_str(raw).unwrap();
        assert_eq!(st.v, 1);
        let tab = st.of("RX2W4026KVH").unwrap();
        assert_eq!((tab.state, tab.link.as_str(), tab.detail.as_str()), (UniState::PausedSidecar, "usb", "extend over usb"));
        assert_eq!(st.of("B").unwrap().state, UniState::Unknown);
        assert_eq!(st.devices[2].serial, "");
        assert_eq!(serde_json::from_str::<State>("{}").unwrap(), State::default());
        // Only while its `lumed` runs.
        assert!(!st.current());
        assert!(State { pid: std::process::id(), ..st.clone() }.current());
        assert!(!State { pid: u32::MAX, ..st }.current());
        assert!(state_path().ends_with("lume-universal/state.json"));
    }
}
