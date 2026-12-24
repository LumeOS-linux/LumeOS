//! Displays > Android Devices: where the phone and the tablet touch the
//! screens for Universal Control (the desktop mouse and keyboard go on to the
//! device past a stretch of a screen edge), like macOS's Arrange, in the look
//! chosen in the F66 preview («B · Mesa com ponte»).
//!
//! The live layout is drawn with `art`: the screens with their wallpaper,
//! each device in vector at its panel's proportion, and one capsule per
//! stretch («área») with a bridge to its device. A device may touch several
//! edges of several screens:
//! - drag a device from the tray to an edge to place it; dragging a placed
//!   device's body to an edge replaces all its areas by that one (with Undo),
//!   and dropping it in the tray unlinks it;
//! - add an area with «＋ área» on the selected device (the free edges turn
//!   dashed: click one) or by pulling a puller on its side to another edge;
//! - drag a capsule along its edge (or on to another free edge), drag its
//!   ends to stretch it, and remove it with its ×; the last one unlinks.
//!
//! Every change is checked (no edge where another monitor continues, no
//! overlap with another area), written to `~/.config/lume-connect/universal.json`
//! at once and `lumed` is told (SIGHUP).
//!
//! Devices come from the file, the USB cable (`adb devices`) and the paired Lume Connect
//! peers (`lume-devices.json`). Off the cable, one that is linked goes on over
//! Wi-Fi, through the Lume app (`link` in the state file). A device in the file is matched to its peer
//! by the peer's id (`peer`, written the first time cable and pairing meet, or
//! found by `lumed`, which says it in its state),
//! then by serial, and by name only as a last resort. The state of each
//! session (paused while the device is a Sidecar screen, …) comes from
//! lume-universal's `state.json`.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use cosmic::Element;
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::font::Weight;
use cosmic::iced::widget::canvas::{self, Action, Canvas, Frame, Geometry, Stroke};
use cosmic::iced::{Alignment, Color, Event, Length, Point, Rectangle, Size, Task, Vector, mouse};
use cosmic::widget;
use lume_shell_core::hypr;
use lume_shell_core::universal::{
    self as uni, Config, Device, Edge, MIN_SPAN_PCT, Mode, Refusal, UniState,
};

use super::art::{self, Cap, Face, Glyph, Kind, Palette, Pass, Wall};
use super::sidecar::{self, Transport};
use crate::demo::Drawn;
use crate::lang::{pt, tr};
use crate::look::Look;
use crate::widgets::{self, card, row, switch, text};

/// The table (screens and devices) and, under it, the tray (one row of
/// cards: it grows a row at a time, see [`tray_h`]).
const CANVAS_H: f32 = 480.0;
const TRAY_H: f32 = 152.0;
/// A card of the tray: the device in a slot on its left (shrunk to fit it,
/// a tablet too), the name, state and hint to its right, cut with «…».
const CARD_W: f32 = 200.0;
const CARD_H: f32 = TRAY_H - 34.0;
const CARD_GAP: f32 = 12.0;
/// The slot, from the card's left edge (centred where the device sat
/// before; narrow enough for the badge, at its size, to clear the text).
const SLOT_X: f32 = 10.0;
const SLOT_W: f32 = 48.0;
const SLOT_H: f32 = CARD_H - 16.0;
/// Where the text starts, from the card's left edge, and its right margin.
const TEXT_X: f32 = 70.0;
const TEXT_PAD: f32 = 10.0;
/// The tray's line and heading, above the cards; the room under them.
const TRAY_TOP: f32 = 26.0;
const TRAY_BOTTOM: f32 = 8.0;

/// The width of the tray's cards on a canvas `width` wide (narrower only
/// when even one does not fit).
fn card_w(width: f32) -> f32 {
    CARD_W.min(width - 32.0).max(TEXT_X + 40.0)
}

/// How many cards a row of the tray takes on a canvas `width` wide.
fn tray_cols(width: f32) -> usize {
    (((width - 32.0 + CARD_GAP) / (card_w(width) + CARD_GAP)).floor() as usize).max(1)
}

/// How tall the tray is with `n` cards on a canvas `width` wide: one row
/// (`TRAY_H`) and one more each time a row is full.
fn tray_h(width: f32, n: usize) -> f32 {
    let rows = n.div_ceil(tray_cols(width)).max(1) as f32;
    TRAY_TOP + rows * CARD_H + (rows - 1.0) * CARD_GAP + TRAY_BOTTOM
}

/// Card `i` of the tray (`top`: the tray's top), on a canvas `width` wide.
fn tray_card(width: f32, top: f32, i: usize) -> Rectangle {
    let cols = tray_cols(width);
    let w = card_w(width);
    let (col, row) = ((i % cols) as f32, (i / cols) as f32);
    Rectangle::new(
        Point::new(16.0 + col * (w + CARD_GAP), top + TRAY_TOP + row * (CARD_H + CARD_GAP)),
        Size::new(w, CARD_H),
    )
}
/// How near (canvas px) an edge a device or a puller must be dropped.
const SNAP: f32 = 60.0;
/// Stretch an area gets when first placed, in 0..1 of the edge.
const FIRST_LEN: f64 = 0.5;
/// Stretch an area gets when added with «＋ área» or a puller.
const ADD_LEN: f64 = 0.4;
/// How long Undo stays after a device's areas were replaced.
const UNDO_SECS: u64 = 6;

/// A device on the USB cable.
#[derive(Debug, Clone, PartialEq)]
pub struct Usb {
    pub serial: String,
    pub model: String,
    /// Android's device name (Settings > About), `model` when unset.
    pub name: String,
    /// The panel in px (`wm size`), portrait or not as the device says.
    pub panel: Option<(u32, u32)>,
}

/// A paired Lume Connect peer that is online.
#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    /// The pairing's `device_id` (what `peer` in the file keys on).
    pub id: String,
    pub name: String,
    pub tablet: bool,
}

/// An area: `(output, edge, start, end)`, start and end in 0..1.
pub type At = (String, Edge, f64, f64);

#[derive(Debug, Clone)]
pub enum Msg {
    Found(Vec<Usb>, Vec<Peer>),
    Rescan,
    /// lume-universal's `state.json` may have changed.
    Tick,
    /// The device's only area: replaces all it had (a body dragged to an edge).
    Place {
        serial: String,
        name: String,
        peer: Option<String>,
        at: At,
    },
    /// One more area.
    Add {
        serial: String,
        name: String,
        peer: Option<String>,
        at: At,
    },
    /// Area `idx` moved or stretched.
    Move {
        serial: String,
        idx: usize,
        at: At,
    },
    /// Area `idx` removed (the last one unlinks the device).
    Remove {
        serial: String,
        idx: usize,
    },
    Unplace(String),
    Undo,
    UndoGone(u64),
    Enabled(String, bool),
    /// On again a device where it was paused; and what went wrong, by its name.
    Resume(String, String),
    Resumed(String, Result<(), String>),
    /// How a paired device (its pairing id) comes in as a Sidecar display.
    Transport(String, Transport),
    /// The scene's width, when the tray's rows (so its height) change with it.
    Width(f32),
}

/// What the page says about a device's state.
#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub text: String,
    /// The short form, for the tray's cards.
    pub short: String,
    pub glyph: Glyph,
    pub tone: Tone,
    /// What does not work this way, for the list (too long for a label).
    pub limits: Option<&'static str>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Accent,
    Subtle,
    Warn,
    Danger,
}

/// One device that can be (or is) placed.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    /// adb serial; `None`: paired but never seen on the cable.
    serial: Option<String>,
    /// The pairing's id, when it is paired.
    peer: Option<String>,
    name: String,
    kind: Kind,
    panel: (u32, u32),
    paired: bool,
    on_cable: bool,
    links: Vec<At>,
    enabled: bool,
    /// lume-universal's word on it.
    state: Option<UniState>,
    detail: String,
    /// The way `lumed` has to it: `usb`, `wifi` or empty.
    via: String,
}

impl Tile {
    fn face(&self) -> Face {
        match self.state {
            Some(UniState::PausedSidecar) => Face::Sidecar,
            _ if self.serial.is_none() || !self.enabled => Face::Dim,
            _ => Face::Live,
        }
    }

    fn paused(&self) -> bool {
        self.state == Some(UniState::PausedSidecar) || !self.enabled || self.paused_there()
    }

    /// Turned off on the device itself.
    fn paused_there(&self) -> bool {
        self.enabled && self.state == Some(UniState::Idle) && self.detail == uni::PAUSED_THERE
    }

    fn status(&self) -> Status {
        let s = |text: String, short: &str, glyph, tone| Status {
            text,
            short: short.into(),
            glyph,
            tone,
            limits: None,
        };
        if self.state == Some(UniState::PausedSidecar) {
            return s(
                tr(
                    "Em Sidecar: controle universal pausado",
                    "In Sidecar: Universal Control paused",
                )
                .into(),
                tr("Em Sidecar · pausado", "In Sidecar · paused"),
                Glyph::Pause,
                Tone::Warn,
            );
        }
        if self.state == Some(UniState::Error) {
            let why = if self.detail.is_empty() {
                tr("erro", "error").to_string()
            } else {
                self.detail.clone()
            };
            return s(
                format!("{}: {why}", tr("Erro", "Error")),
                tr("Erro", "Error"),
                Glyph::Off,
                Tone::Danger,
            );
        }
        if self.serial.is_none() {
            return s(
                tr(
                    "Pareado · por enquanto, só no cabo",
                    "Paired · cable only for now",
                )
                .into(),
                tr("Pareado", "Paired"),
                Glyph::Paired,
                Tone::Subtle,
            );
        }
        if !self.enabled {
            return s(
                tr("Controle universal desligado", "Universal Control off").into(),
                tr("Desligado", "Off"),
                Glyph::Off,
                Tone::Subtle,
            );
        }
        if self.paused_there() {
            return s(
                tr("Pausado no aparelho", "Paused on the device").into(),
                tr("Pausado no aparelho", "Paused on the device"),
                Glyph::Pause,
                Tone::Warn,
            );
        }
        if !self.on_cable && self.via == "wifi" {
            let on = |text: &str, tone| s(format!("Wi-Fi · {text}"), "Wi-Fi", Glyph::Wifi, tone);
            return match (self.state, self.detail.as_str()) {
                (Some(UniState::Active), "touch only") => Status {
                    limits: Some(tr(
                        "Sem passar por cima nem botão direito; as teclas só funcionam em campos de texto. Para tudo, use o cabo ou ative o Shizuku no aparelho.",
                        "No hover, no right button, and keys only work in text fields. For everything, use the cable or start Shizuku on the device.",
                    )),
                    ..on(tr("pronto, toque e texto", "ready, touch and text"), Tone::Accent)
                },
                (Some(UniState::Active), _) => on(tr("pronto", "ready"), Tone::Accent),
                (_, "not allowed in the app") => on(
                    tr("permita no app Lume do aparelho", "allow it in the device's Lume app"),
                    Tone::Warn,
                ),
                _ if self.links.is_empty() => on(tr("arraste até uma borda", "drag it to an edge"), Tone::Accent),
                _ => on(tr("conectando…", "connecting…"), Tone::Subtle),
            };
        }
        if !self.on_cable && self.detail == "not reachable" {
            return s(
                tr("Fora de alcance", "Not reachable").into(),
                tr("Fora de alcance", "Not reachable"),
                Glyph::Wifi,
                Tone::Subtle,
            );
        }
        if !self.on_cable {
            return s(
                tr("Fora do cabo", "Not on the cable").into(),
                tr("Fora do cabo", "Unplugged"),
                Glyph::Usb,
                Tone::Subtle,
            );
        }
        // `adb` lists a wireless device as `ip:port` or by its mDNS service name.
        let wireless = self
            .serial
            .as_deref()
            .is_some_and(|s| s.contains(':') || s.contains("._adb-tls"));
        let (via, glyph) = if wireless {
            ("Wi-Fi", Glyph::Wifi)
        } else {
            (tr("No cabo", "On the cable"), Glyph::Usb)
        };
        let text = if self.links.is_empty() {
            format!(
                "{via} · {}",
                tr("arraste até uma borda", "drag it to an edge")
            )
        } else if self.state == Some(UniState::Idle) && self.detail == "linking" {
            format!("{via} · {}", tr("conectando…", "connecting…"))
        } else {
            format!("{via} · {}", tr("pronto", "ready"))
        };
        s(text, via, glyph, Tone::Accent)
    }
}

pub struct Devices {
    cfg: Config,
    usb: Vec<Usb>,
    peers: Vec<Peer>,
    /// `universal.json` as `cfg` has it: read again on the tick when it is
    /// another one (the bar's «Turn Off» writes it too).
    cfg_seen: Option<sidecar::Stamp>,
    state: uni::State,
    state_seen: Option<SystemTime>,
    scanning: bool,
    /// What the last change did (`true`: refused or failed).
    note: Option<(bool, String)>,
    /// `universal.json` could not be read: nothing is written over it.
    unreadable: Option<String>,
    /// A device's areas before they were replaced: `(generation, serial, areas)`.
    undo: Option<(u64, String, Vec<uni::Link>)>,
    undo_gen: u64,
    /// What the pointer holds and what is selected, shared by both canvases.
    hand: Shared,
    /// The scene's width as last drawn: the tray's rows, so the canvas's
    /// height, follow it.
    width: f32,
    /// `sidecar.json` (lume-sidecar's), `None` when there is no config
    /// folder; read again on the tick when its `stat` changed.
    sidecar_path: Option<PathBuf>,
    sidecar: sidecar::Sidecar,
    sidecar_seen: Option<sidecar::Stamp>,
    /// What the last Sidecar choice did, when it did not go through.
    sidecar_note: Option<String>,
}

/// A device's name in a message: its serial when it has none.
fn shown(d: &Device) -> &str {
    if d.name.trim().is_empty() {
        &d.serial
    } else {
        &d.name
    }
}

/// An area `now` with one end (`a`: the start) dragged to `v`, kept inside
/// `room` and at least `MIN_SPAN_PCT` long. Not `clamp`: at the shortest
/// length `now.1 - min` can land a hair under `room.0` (floating point, or the
/// 1e-6 slack that finds the room) and `clamp` panics when min > max; the
/// room's edge wins then.
fn stretch(now: (f64, f64), room: (f64, f64), v: f64, a: bool) -> (f64, f64) {
    let min = MIN_SPAN_PCT / 100.0;
    if a {
        (v.min(now.1 - min).max(room.0), now.1)
    } else {
        (now.0, v.max(now.0 + min).min(room.1))
    }
}

fn same_name(a: &str, b: &str) -> bool {
    let n = |s: &str| s.trim().to_lowercase().replace(['_', ' '], "-");
    !a.trim().is_empty() && n(a) == n(b)
}

fn adb() -> PathBuf {
    std::env::var_os("LUME_ADB")
        .map(PathBuf::from)
        .unwrap_or_else(|| "adb".into())
}

fn adb_shell(serial: &str, args: &[&str]) -> Option<String> {
    Command::new("timeout")
        .args(["3"])
        .arg(adb())
        .args(["-s", serial, "shell"])
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
}

/// `wm size`'s physical size: "Physical size: 1440x3088".
fn parse_wm_size(out: &str) -> Option<(u32, u32)> {
    let line = out.lines().find(|l| l.starts_with("Physical size:"))?;
    let (w, h) = line
        .trim_start_matches("Physical size:")
        .trim()
        .split_once('x')?;
    Some((w.trim().parse().ok()?, h.trim().parse().ok()?))
}

/// `adb devices -l`, USB transports only, with each device's name and
/// panel. Read only: nothing is changed on a device.
fn scan_usb() -> Vec<Usb> {
    let Ok(out) = Command::new(adb())
        .args(["devices", "-l"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines().skip(1) {
        let mut parts = line.split_whitespace();
        let (Some(serial), Some("device")) = (parts.next(), parts.next()) else {
            continue;
        };
        let rest: Vec<&str> = parts.collect();
        if !rest.iter().any(|p| p.starts_with("usb:")) {
            continue;
        }
        let model = rest
            .iter()
            .find_map(|p| p.strip_prefix("model:"))
            .unwrap_or(serial)
            .replace('_', " ");
        let name = adb_shell(serial, &["settings", "get", "global", "device_name"])
            .filter(|n| !n.is_empty() && n != "null")
            .unwrap_or_else(|| model.clone());
        let panel = adb_shell(serial, &["wm", "size"])
            .as_deref()
            .and_then(parse_wm_size);
        found.push(Usb {
            serial: serial.into(),
            model,
            name,
            panel,
        });
    }
    found
}

/// The online peers `lumed` last wrote to `$XDG_RUNTIME_DIR/lume-devices.json`.
fn read_peers() -> Vec<Peer> {
    let Some(dir) = std::env::var_os("XDG_RUNTIME_DIR") else {
        return Vec::new();
    };
    let Ok(raw) = std::fs::read_to_string(PathBuf::from(dir).join("lume-devices.json")) else {
        return Vec::new();
    };
    let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Vec::new();
    };
    let local = v.get("device_id").and_then(|s| s.as_str()).unwrap_or("");
    v.get("online")
        .and_then(|a| a.as_array())
        .into_iter()
        .flatten()
        .filter(|p| p.get("device_id").and_then(|s| s.as_str()) != Some(local))
        .filter_map(|p| {
            let name = p
                .get("name")
                .and_then(|s| s.as_str())
                .filter(|s| !s.is_empty())?;
            let role = p.get("role").and_then(|s| s.as_str()).unwrap_or("");
            let id = p.get("device_id").and_then(|s| s.as_str()).unwrap_or("");
            let tablet = [role, id, name]
                .iter()
                .any(|s| s.to_lowercase().contains("tab"));
            Some(Peer {
                id: id.into(),
                name: name.into(),
                tablet,
            })
        })
        .collect()
}

/// A panel for a model that did not say (`wm size` failed), else a common one.
fn panel_of(model: &str, tablet: bool) -> (u32, u32) {
    let m = model.to_uppercase().replace([' ', '_'], "-");
    const KNOWN: &[(&str, (u32, u32))] = &[
        ("SM-S908", (1440, 3088)), // Galaxy S22 Ultra
        ("SM-S918", (1440, 3088)), // S23 Ultra
        ("SM-S928", (1440, 3120)), // S24 Ultra
        ("SM-S901", (1080, 2340)), // S22
        ("SM-T73", (2560, 1600)),  // Tab S7 FE
        ("SM-T97", (2800, 1752)),  // Tab S7+
        ("SM-T87", (2560, 1600)),  // Tab S7
        ("SM-X70", (2560, 1600)),  // Tab S8
        ("SM-T22", (1340, 800)),   // Tab A7 Lite
    ];
    KNOWN
        .iter()
        .find(|(k, _)| m.starts_with(k))
        .map(|&(_, p)| p)
        .unwrap_or(if tablet { (2560, 1600) } else { (1080, 2400) })
}

/// A tablet's panel is near 16:10; a phone's is long.
fn kind_of(panel: (u32, u32), hint_tablet: bool) -> Kind {
    let (l, s) = (
        panel.0.max(panel.1) as f32,
        panel.0.min(panel.1).max(1) as f32,
    );
    if l / s < 1.8 || (hint_tablet && l / s < 2.0) {
        Kind::Tablet
    } else {
        Kind::Phone
    }
}

fn link_at(l: &uni::Link) -> Option<At> {
    Some((l.output.clone(), l.edge()?, l.stretch()?.0, l.stretch()?.1))
}

/// `at` (0..1, already on the grid) as the file keeps it: % in tenths.
fn new_link(at: &At) -> uni::Link {
    let (output, edge, a, b) = at;
    let pct = |v: f64| (v * 1000.0).round() / 10.0;
    uni::Link::new(output, *edge, pct(*a), pct(*b))
}

/// Whose areas count as free for a change.
#[derive(Clone, Copy)]
enum Room {
    /// None: all the device's areas stay where they are (adding one).
    Keep,
    /// Its area `i` moves.
    Moving(usize),
    /// All of them go (the device's only area now).
    Replace,
}

fn edge_word(e: Edge) -> &'static str {
    match e {
        Edge::Left => tr("esquerda", "left"),
        Edge::Right => tr("direita", "right"),
        Edge::Top => tr("de cima", "top"),
        Edge::Bottom => tr("de baixo", "bottom"),
    }
}

/// A screen's name for messages and rows.
fn screen_of(monitors: &[hypr::Monitor], output: &str) -> String {
    monitors
        .iter()
        .find(|m| m.name == output)
        .map(|m| art::screen_name(&m.name, &m.make, &m.model, pt()))
        .unwrap_or_else(|| output.to_string())
}

fn where_of(monitors: &[hypr::Monitor], (out, e, a, b): &At) -> String {
    let (a, b) = (a * 100.0, b * 100.0);
    if pt() {
        format!(
            "{}, borda {} ({a:.0}–{b:.0} %)",
            screen_of(monitors, out),
            edge_word(*e)
        )
    } else {
        format!(
            "{}, {} edge ({a:.0}–{b:.0} %)",
            screen_of(monitors, out),
            edge_word(*e)
        )
    }
}

impl Devices {
    pub fn new() -> Self {
        let mut d = Self {
            cfg: Config::default(),
            usb: Vec::new(),
            peers: Vec::new(),
            cfg_seen: None,
            state: uni::State::default(),
            state_seen: None,
            scanning: false,
            note: None,
            unreadable: None,
            undo: None,
            undo_gen: 0,
            hand: Shared::default(),
            // A guess for the first frame (the card's width in a 1100 px
            // window); the canvas tells the real one.
            width: 620.0,
            sidecar_path: sidecar::path(),
            sidecar: sidecar::Sidecar::Off,
            sidecar_seen: None,
            sidecar_note: None,
        };
        d.read_sidecar();
        d.reload();
        d
    }

    /// Selects as a click would (for the harness's pictures).
    #[cfg(test)]
    pub(crate) fn pick(
        &self,
        device: Option<&str>,
        link: Option<(&str, usize)>,
        adding: Option<&str>,
    ) {
        let mut h = self.hand.0.borrow_mut();
        h.pick = Pick {
            device: device.map(Into::into),
            link: link.map(|(s, i)| (s.into(), i)),
            adding: adding.map(Into::into),
        };
    }

    /// Reads the file again. Unreadable: what was shown stays, writing stops,
    /// and the note says why (a click must not wipe a file it cannot read).
    fn reload(&mut self) {
        let path = uni::default_path();
        self.cfg_seen = sidecar::stamp_at(&path);
        match Config::load(&path) {
            Ok(cfg) => {
                self.cfg = cfg;
                if self.unreadable.take().is_some() {
                    self.note = None;
                }
            }
            Err(e) => {
                let why = if pt() {
                    format!(
                        "Não deu para ler {}: {e}. Conserte ou apague o arquivo; nada é gravado enquanto isso.",
                        path.display()
                    )
                } else {
                    format!(
                        "Could not read {}: {e}. Fix or remove it; nothing is saved meanwhile.",
                        path.display()
                    )
                };
                self.note = Some((true, why.clone()));
                self.unreadable = Some(why);
            }
        }
    }

    /// What is changed is what is in the file now, not what was when the page
    /// opened: somebody else may have turned a device off. `false` when the
    /// area `m` names by its place is no longer the one that was shown.
    fn is_current(&mut self, m: &Msg) -> bool {
        let writes = matches!(
            m,
            Msg::Place { .. }
                | Msg::Add { .. }
                | Msg::Move { .. }
                | Msg::Remove { .. }
                | Msg::Unplace(_)
                | Msg::Undo
                | Msg::Enabled(..)
        );
        if !writes {
            return true;
        }
        let area = |cfg: &Config| {
            let (Msg::Move { serial, idx, .. } | Msg::Remove { serial, idx }) = m else {
                return None;
            };
            let d = cfg.devices.iter().find(|d| d.serial == *serial)?;
            d.links.get(*idx).cloned()
        };
        let shown = area(&self.cfg);
        self.reload();
        shown == area(&self.cfg)
    }

    /// lume-universal's state, when its file changed.
    fn read_state(&mut self) -> bool {
        let seen = std::fs::metadata(uni::state_path())
            .and_then(|m| m.modified())
            .ok();
        if seen == self.state_seen && seen.is_some() {
            // `lumed` leaves the file behind when it dies: what it said ends.
            if self.state.devices.is_empty() || self.state.current() {
                return false;
            }
            self.state = uni::State::default();
            return true;
        }
        self.state_seen = seen;
        let next = uni::State::read();
        let changed = next != self.state;
        self.state = next;
        changed
    }

    /// Re-reads the file and looks for devices (off the UI thread).
    pub fn scan(&mut self) -> Task<Msg> {
        self.reload();
        self.read_state();
        if self.scanning {
            return Task::none();
        }
        self.scanning = true;
        Task::future(async {
            let (usb, peers) = tokio::task::spawn_blocking(|| (scan_usb(), read_peers()))
                .await
                .unwrap_or_default();
            Msg::Found(usb, peers)
        })
    }

    /// Reads `sidecar.json` again.
    fn read_sidecar(&mut self) {
        let Some(path) = self.sidecar_path.as_deref() else {
            self.sidecar = sidecar::Sidecar::Off;
            self.sidecar_seen = None;
            return;
        };
        self.sidecar_seen = sidecar::stamp_at(path);
        self.sidecar = sidecar::read_at(path);
    }

    /// Reads `sidecar.json` again if its `stat` changed (turned on or off,
    /// or a choice written by lume-sidecar): one `stat` on the tick.
    fn tick_sidecar(&mut self) -> bool {
        let now = self.sidecar_path.as_deref().and_then(sidecar::stamp_at);
        if now == self.sidecar_seen {
            return false;
        }
        self.read_sidecar();
        true
    }

    /// The devices «Sidecar Connection» lists, as `(pairing id, name)`: every
    /// tile with a pairing id, and the devices in Sidecar (which make no tile:
    /// they are exactly the ones whose way in matters now).
    fn sidecar_devices(&self, tiles: &[Tile]) -> Vec<(String, String)> {
        let mut out: Vec<(String, String)> = Vec::new();
        let mut push = |id: &str, name: &str| {
            if !id.is_empty() && !out.iter().any(|(i, _)| i == id) {
                out.push((id.to_string(), name.to_string()));
            }
        };
        for t in tiles {
            if let Some(id) = t.peer.as_deref() {
                push(id, &t.name);
            }
        }
        for d in self.cfg.devices.iter().filter(|d| d.mode == Mode::Sidecar) {
            let usb = self.usb.iter().find(|u| u.serial == d.serial);
            let mut names = vec![d.name.as_str()];
            if let Some(u) = usb {
                names.extend([u.name.as_str(), u.model.as_str()]);
            }
            let peer = match d.peer() {
                Some(id) => self.peers.iter().find(|p| p.id == id),
                None => self
                    .peers
                    .iter()
                    .find(|p| names.iter().any(|n| same_name(&p.name, n))),
            };
            let Some(id) = peer.map(|p| p.id.as_str()).or(d.peer()) else {
                continue;
            };
            let name = peer
                .map(|p| p.name.as_str())
                .filter(|n| !n.is_empty())
                .unwrap_or(shown(d));
            push(id, name);
        }
        out
    }

    pub fn tiles(&self) -> Vec<Tile> {
        let mut tiles = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        // A peer written in the file belongs to that device alone: never
        // matched by name to another (an offline peer must not take an online
        // one of the same name). `claimed`: peers a tile already has, so two
        // devices of the same name never get (and write) the same one.
        let reserved: HashSet<&str> = self.cfg.devices.iter().filter_map(|d| d.peer()).collect();
        let mut claimed: HashSet<&str> = HashSet::new();
        let by_id = |id: &str, claimed: &HashSet<&str>| {
            self.peers
                .iter()
                .find(|p| !id.is_empty() && p.id == id && !claimed.contains(p.id.as_str()))
        };
        let by_name = |names: &[&str], claimed: &HashSet<&str>| {
            self.peers.iter().find(|p| {
                !reserved.contains(p.id.as_str())
                    && !claimed.contains(p.id.as_str())
                    && names.iter().any(|n| same_name(&p.name, n))
            })
        };
        let state_of = |serial: &str| self.state.devices.iter().find(|s| s.serial == serial);
        for d in &self.cfg.devices {
            if !seen.insert(d.serial.as_str()) {
                continue;
            }
            let usb = self.usb.iter().find(|u| u.serial == d.serial);
            let mut names = vec![d.name.as_str()];
            if let Some(u) = usb {
                names.extend([u.name.as_str(), u.model.as_str()]);
            }
            let st = state_of(&d.serial);
            let known = d.peer().or(st.and_then(|s| s.peer.as_deref()));
            let peer = match known {
                Some(id) => by_id(id, &claimed),
                None => by_name(&names, &claimed),
            };
            if let Some(p) = peer {
                claimed.insert(p.id.as_str());
            }
            // Sidecar (the device as a screen) is lume-sidecar's: no tile, but
            // its serial and peer are taken, so it shows nowhere else.
            if d.mode == Mode::Sidecar {
                continue;
            }
            let name = peer
                .map(|p| p.name.clone())
                .or_else(|| (!d.name.is_empty()).then(|| d.name.clone()))
                .or_else(|| usb.map(|u| u.name.clone()))
                .unwrap_or_else(|| d.serial.clone());
            let hint = peer.is_some_and(|p| p.tablet) || name.to_lowercase().contains("tab");
            let panel = usb
                .and_then(|u| u.panel)
                .unwrap_or_else(|| panel_of(usb.map_or("", |u| u.model.as_str()), hint));
            tiles.push(Tile {
                serial: Some(d.serial.clone()),
                peer: peer
                    .map(|p| p.id.clone())
                    .or_else(|| known.map(str::to_string)),
                name,
                kind: kind_of(panel, hint),
                panel,
                paired: peer.is_some(),
                on_cable: usb.is_some(),
                links: d.links.iter().filter_map(link_at).collect(),
                enabled: d.mode == Mode::Universal,
                state: st.map(|s| s.state),
                detail: st.map(|s| s.detail.clone()).unwrap_or_default(),
                via: st.map(|s| s.link.clone()).unwrap_or_default(),
            });
        }
        for u in &self.usb {
            if !seen.insert(u.serial.as_str()) {
                continue;
            }
            let peer = by_name(&[u.name.as_str(), u.model.as_str()], &claimed);
            if let Some(p) = peer {
                claimed.insert(p.id.as_str());
            }
            let name = peer
                .map(|p| p.name.clone())
                .unwrap_or_else(|| u.name.clone());
            let hint = peer.is_some_and(|p| p.tablet) || name.to_lowercase().contains("tab");
            let panel = u.panel.unwrap_or_else(|| panel_of(&u.model, hint));
            tiles.push(Tile {
                serial: Some(u.serial.clone()),
                peer: peer.map(|p| p.id.clone()),
                kind: kind_of(panel, hint),
                panel,
                name,
                paired: peer.is_some(),
                on_cable: true,
                links: Vec::new(),
                enabled: true,
                state: None,
                detail: String::new(),
                via: String::new(),
            });
        }
        for p in &self.peers {
            // Already a tile's (or a device's in Sidecar): by the pairing's id.
            if claimed.contains(p.id.as_str()) {
                continue;
            }
            let panel = panel_of("", p.tablet);
            tiles.push(Tile {
                serial: None,
                peer: Some(p.id.clone()),
                name: p.name.clone(),
                kind: kind_of(panel, p.tablet),
                panel,
                paired: true,
                on_cable: false,
                links: Vec::new(),
                enabled: false,
                state: None,
                detail: String::new(),
                via: String::new(),
            });
        }
        tiles
    }

    fn refusal(&self, why: Refusal, next: &Config) -> String {
        match why {
            Refusal::BadStretch => {
                if pt() {
                    format!("A área precisa ter pelo menos {MIN_SPAN_PCT:.0} % da borda.")
                } else {
                    format!("The stretch must be at least {MIN_SPAN_PCT:.0} % of the edge.")
                }
            }
            Refusal::SharedEdge => tr(
                "Outra tela continua ali: o ponteiro já vai para ela.",
                "Another display continues there: the pointer goes on to it.",
            )
            .into(),
            Refusal::Taken(other) => {
                let name = next
                    .devices
                    .iter()
                    .find(|d| d.serial == other)
                    .map_or(other.clone(), |d| shown(d).into());
                if pt() {
                    format!("{name} já tem parte desse trecho.")
                } else {
                    format!("{name} already has part of that stretch.")
                }
            }
            Refusal::NoOutput => tr(
                "Essa tela não está ligada.",
                "That display is not connected.",
            )
            .into(),
            Refusal::SameSide => tr(
                "Esse lado do aparelho já tem uma área.",
                "That side of the device already has an area.",
            )
            .into(),
            Refusal::TooMany => {
                if pt() {
                    format!(
                        "Já são {} áreas somando todos os aparelhos, o máximo.",
                        uni::MAX_LINKS
                    )
                } else {
                    format!(
                        "That is {} areas already across all devices, the most there can be.",
                        uni::MAX_LINKS
                    )
                }
            }
        }
    }

    /// Checks, writes and tells `lumed`. A refused change writes nothing.
    fn commit(
        &mut self,
        next: Config,
        what: String,
        serial: &str,
        monitors: &[hypr::Monitor],
    ) -> bool {
        if let Some(why) = &self.unreadable {
            self.note = Some((true, why.clone()));
            return false;
        }
        // Turning a device off claims nothing: always allowed, even when its
        // display is gone or now continues into another one.
        if let Some(d) = next.devices.iter().find(|d| d.serial == serial)
            && d.mode == Mode::Universal
        {
            for i in 0..d.links.len() {
                if let Err(why) = uni::check_link(&next, d, i, monitors) {
                    self.note = Some((true, self.refusal(why, &next)));
                    return false;
                }
            }
        }
        let path = uni::default_path();
        let written = if next.devices.is_empty() {
            // No device: no file, and the compositor stops listening.
            match std::fs::remove_file(&path) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            }
        } else {
            next.save(&path)
        };
        match written {
            Ok(()) => {
                self.cfg = next;
                self.cfg_seen = sidecar::stamp_at(&path);
                let told = uni::reload_lumed();
                let tail = if told {
                    tr("Aplicado.", "Applied.")
                } else {
                    tr(
                        "Gravado; o Lume Connect (lumed) não está rodando.",
                        "Saved; Lume Connect (lumed) is not running.",
                    )
                };
                self.note = Some((false, format!("{what} {tail}")));
                true
            }
            Err(e) => {
                self.note = Some((
                    true,
                    format!(
                        "{} {}: {e}",
                        tr("Não deu para gravar", "Could not save"),
                        path.display()
                    ),
                ));
                false
            }
        }
    }

    /// `at` on the file's grid, inside the free room it may take.
    fn grid(&self, monitors: &[hypr::Monitor], serial: &str, room: Room, at: &At) -> Option<At> {
        let (out, edge, a, b) = at;
        let free = free_room(&self.cfg, monitors, out, *edge, serial, room);
        let (a, b) = uni::stretch_pct(&free, (*a, *b))?;
        Some((out.clone(), *edge, a / 100.0, b / 100.0))
    }

    /// The device of `serial` in `cfg`, made when it is not there yet.
    fn entry<'c>(
        cfg: &'c mut Config,
        serial: &str,
        name: &str,
        peer: Option<&str>,
    ) -> &'c mut Device {
        let i = match cfg.devices.iter().position(|d| d.serial == serial) {
            Some(i) => i,
            None => {
                let mut d = Device::new(serial, name, "", Edge::Right, 0.0, 1.0);
                d.links.clear();
                cfg.devices.push(d);
                cfg.devices.len() - 1
            }
        };
        let d = &mut cfg.devices[i];
        if d.name.is_empty() {
            d.name = name.into();
        }
        if let Some(p) = peer
            && d.peer().is_none()
        {
            d.rest
                .insert("peer".into(), serde_json::Value::String(p.into()));
        }
        d
    }

    pub fn update(&mut self, msg: Msg, monitors: &[hypr::Monitor]) -> Task<Msg> {
        let no_room = || {
            (
                true,
                tr("Não há espaço livre ali.", "No free room there.").to_string(),
            )
        };
        if !self.is_current(&msg) {
            return Task::none();
        }
        match msg {
            Msg::Found(usb, peers) => {
                self.scanning = false;
                self.usb = usb;
                self.peers = peers;
                self.read_sidecar();
            }
            Msg::Transport(id, t) => {
                let Some(path) = self.sidecar_path.clone() else {
                    return Task::none();
                };
                // Off or not an object: the group already says so (read
                // again below), no second message.
                self.sidecar_note = match sidecar::write_at(&path, &id, t) {
                    Ok(Ok(()))
                    | Ok(Err(sidecar::NotWritten::Off | sidecar::NotWritten::NotAnObject)) => None,
                    Ok(Err(sidecar::NotWritten::Changed)) => Some(
                        tr(
                            "O sidecar.json mudou enquanto era gravado: tente de novo.",
                            "sidecar.json changed, try again.",
                        )
                        .into(),
                    ),
                    Err(e) => {
                        log::warn!("sidecar.json: {e}");
                        Some(format!("sidecar.json: {e}"))
                    }
                };
                self.read_sidecar();
            }
            Msg::Rescan => return self.scan(),
            Msg::Tick => {
                if sidecar::stamp_at(&uni::default_path()) != self.cfg_seen {
                    self.reload();
                }
                self.read_state();
                self.tick_sidecar();
            }
            Msg::Width(w) => self.width = w,
            Msg::Place {
                serial,
                name,
                peer,
                at,
            } => {
                let Some(at) = self.grid(monitors, &serial, Room::Replace, &at) else {
                    self.note = Some(no_room());
                    return Task::none();
                };
                let mut next = self.cfg.clone();
                let d = Self::entry(&mut next, &serial, &name, peer.as_deref());
                let before = std::mem::replace(&mut d.links, vec![new_link(&at)]);
                d.mode = Mode::Universal;
                let what = format!("{name}: {}.", where_of(monitors, &at));
                if self.commit(next, what, &serial, monitors) && before.len() > 1 {
                    self.undo_gen += 1;
                    self.undo = Some((self.undo_gen, serial, before));
                    let g = self.undo_gen;
                    return Task::future(async move {
                        tokio::time::sleep(Duration::from_secs(UNDO_SECS)).await;
                        Msg::UndoGone(g)
                    });
                }
            }
            Msg::Add {
                serial,
                name,
                peer,
                at,
            } => {
                let Some(at) = self.grid(monitors, &serial, Room::Keep, &at) else {
                    self.note = Some(no_room());
                    return Task::none();
                };
                let mut next = self.cfg.clone();
                let d = Self::entry(&mut next, &serial, &name, peer.as_deref());
                d.links.push(new_link(&at));
                d.mode = Mode::Universal;
                let what = format!(
                    "{name}: {} {}.",
                    tr("nova área em", "new area on"),
                    where_of(monitors, &at)
                );
                self.commit(next, what, &serial, monitors);
            }
            Msg::Move { serial, idx, at } => {
                let Some(at) = self.grid(monitors, &serial, Room::Moving(idx), &at) else {
                    self.note = Some(no_room());
                    return Task::none();
                };
                let mut next = self.cfg.clone();
                let Some(d) = next.devices.iter_mut().find(|d| d.serial == serial) else {
                    return Task::none();
                };
                let Some(l) = d.links.get_mut(idx) else {
                    return Task::none();
                };
                let mut moved = new_link(&at);
                moved.rest = std::mem::take(&mut l.rest);
                *l = moved;
                let what = format!("{}: {}.", shown(d), where_of(monitors, &at));
                self.commit(next, what, &serial, monitors);
            }
            Msg::Remove { serial, idx } => {
                let mut next = self.cfg.clone();
                let Some(d) = next.devices.iter_mut().find(|d| d.serial == serial) else {
                    return Task::none();
                };
                if idx < d.links.len() {
                    d.links.remove(idx);
                }
                let what = if d.links.is_empty() {
                    let name = shown(d).to_string();
                    next.devices.retain(|d| d.serial != serial);
                    format!(
                        "{name}: {}",
                        tr(
                            "sem áreas, volta para a bandeja.",
                            "no areas left, back in the tray."
                        )
                    )
                } else {
                    format!("{}: {}", shown(d), tr("área removida.", "area removed."))
                };
                self.commit(next, what, &serial, monitors);
            }
            Msg::Unplace(serial) => {
                let mut next = self.cfg.clone();
                next.devices.retain(|d| d.serial != serial);
                self.commit(
                    next,
                    tr(
                        "Aparelho tirado das telas.",
                        "Device removed from the arrangement.",
                    )
                    .into(),
                    &serial,
                    monitors,
                );
            }
            Msg::Undo => {
                if let Some((_, serial, links)) = self.undo.take() {
                    let mut next = self.cfg.clone();
                    if let Some(d) = next.devices.iter_mut().find(|d| d.serial == serial) {
                        d.links = links;
                        let what =
                            format!("{}: {}", shown(d), tr("áreas de volta.", "areas back."));
                        self.commit(next, what, &serial, monitors);
                    }
                }
            }
            Msg::UndoGone(g) => {
                if self.undo.as_ref().is_some_and(|u| u.0 == g) {
                    self.undo = None;
                }
            }
            Msg::Resume(serial, name) => {
                self.note = Some((false, format!("{name}: {}", tr("ligando…", "turning on…"))));
                return Task::future(async move {
                    let done = tokio::task::spawn_blocking(move || uni::resume(&serial))
                        .await
                        .unwrap_or_else(|e| Err(std::io::Error::other(e)));
                    Msg::Resumed(name, done.map_err(|e| e.to_string()))
                });
            }
            Msg::Resumed(name, done) => {
                self.read_state();
                self.note = None;
                if let Err(e) = done {
                    log::warn!("turning on Universal Control: {e}");
                    let why = tr(
                        "não respondeu. Religue no aparelho.",
                        "did not answer. Turn it on there.",
                    );
                    self.note = Some((true, format!("{name} {why}")));
                }
            }
            Msg::Enabled(serial, on) => {
                let mut next = self.cfg.clone();
                if let Some(d) = next.devices.iter_mut().find(|d| d.serial == serial) {
                    d.mode = if on { Mode::Universal } else { Mode::Off };
                    let what = format!(
                        "{}: {}",
                        shown(d),
                        if on {
                            tr("controle universal ligado.", "Universal Control on.")
                        } else {
                            tr("controle universal desligado.", "Universal Control off.")
                        }
                    );
                    self.commit(next, what, &serial, monitors);
                }
            }
        }
        Task::none()
    }

    pub fn view<'a, M: Clone + 'static>(
        &'a self,
        monitors: &'a [hypr::Monitor],
        look: &'a Look,
        wall: Option<&Wall>,
        main: &str,
        wrap: fn(Msg) -> M,
    ) -> Vec<Element<'a, M>> {
        let tiles = self.tiles();
        let scene = Arrange {
            monitors: monitors.to_vec(),
            cfg: self.cfg.clone(),
            tiles: tiles.clone(),
            pal: Palette::of(look),
            wall: wall.cloned(),
            main: main.to_string(),
            undo: self.undo.is_some(),
            hand: self.hand.clone(),
            width: self.width,
            pass: Pass::Under,
        };
        let height = CANVAS_H - TRAY_H + tray_h(self.width, scene.in_tray());
        let layer = |pass| {
            Canvas::new(Arrange {
                pass,
                ..scene.clone()
            })
            .width(Length::Fill)
            .height(Length::Fixed(height))
        };
        let arrange: Element<'a, Msg> =
            cosmic::iced::widget::stack![layer(Pass::Under), layer(Pass::Over)].into();
        let header = widget::column::with_children(vec![
            text::<Msg>(tr("Controle Universal", "Universal Control"), 13.5, look.fg, Weight::Semibold).into(),
            text::<Msg>(
                tr(
                    "Arraste um aparelho até a borda de uma tela: o ponteiro passa para ele por ali. Um aparelho pode encostar em várias bordas. Solte-o na bandeja para desvincular.",
                    "Drag a device to the edge of a screen: the pointer crosses to it there. A device can touch several edges. Drop it in the tray to unlink it.",
                ),
                11.5,
                look.fg_subtle,
                Weight::Normal,
            )
            .into(),
        ])
        .spacing(2);

        let sidecar = self.sidecar_group(&tiles, look);
        let mut rows: Vec<Element<'a, Msg>> = Vec::new();
        for t in tiles {
            let st = t.status();
            let place = if t.links.is_empty() {
                tr("Fora das telas", "Not on a screen").to_string()
            } else {
                t.links
                    .iter()
                    .map(|at| where_of(monitors, at))
                    .collect::<Vec<_>>()
                    .join(" · ")
            };
            let mut subtitle = format!("{} — {place}", st.text);
            if let Some(limits) = st.limits {
                subtitle.push('\n');
                subtitle.push_str(limits);
            }
            let mut right: Vec<Element<'a, Msg>> = Vec::new();
            if !t.links.is_empty() {
                let n = t.links.len();
                let count = if pt() {
                    format!("{n} {}", if n > 1 { "áreas" } else { "área" })
                } else {
                    format!("{n} {}", if n > 1 { "areas" } else { "area" })
                };
                let chip = widgets::plain(
                    widget::container(text::<Msg>(count, 11.0, look.fg_subtle, Weight::Normal))
                        .padding([1, 7]),
                    Color::TRANSPARENT,
                    cosmic::iced::Border {
                        radius: 9.0.into(),
                        width: 1.0,
                        color: look.card_edge,
                    },
                );
                right.push(chip.into());
                if let Some(serial) = t.serial.clone() {
                    let (paused, name) = (t.paused_there(), t.name.clone());
                    right.push(switch(
                        t.enabled && !paused,
                        move |on| {
                            if on && paused {
                                Msg::Resume(serial.clone(), name.clone())
                            } else {
                                Msg::Enabled(serial.clone(), on)
                            }
                        },
                        look,
                    ));
                }
            }
            let right: Element<'a, Msg> = widget::row::with_children(right)
                .spacing(10)
                .align_y(Alignment::Center)
                .into();
            rows.push(row(t.name.clone(), Some(subtitle.into()), right, look));
        }
        if rows.is_empty() {
            rows.push(row(
                tr("Nenhum aparelho Android", "No Android device found"),
                Some(
                    tr(
                        "Ligue o celular ou o tablet no cabo USB (com a depuração USB ligada). Por enquanto, só funciona com o cabo.",
                        "Plug the phone or the tablet in by USB (with USB debugging on). For now, this works over the cable only.",
                    )
                    .into(),
                ),
                widget::Space::new().width(Length::Shrink),
                look,
            ));
        }
        let mut body: Vec<Element<'a, Msg>> = vec![
            widget::container(header).padding([12, 14, 10, 14]).into(),
            widget::container(arrange).padding([0, 10, 10, 10]).into(),
            widget::container(card(rows, look))
                .padding([0, 10, 12, 10])
                .into(),
        ];
        if let Some((bad, note)) = &self.note {
            let c = if *bad {
                Color::from_rgb8(0xDC, 0x26, 0x26)
            } else {
                look.fg_subtle
            };
            body.push(
                widget::container(text::<Msg>(note.clone(), 11.5, c, Weight::Normal))
                    .padding([0, 14, 12, 14])
                    .into(),
            );
        }
        let top = widgets::card_flush(widget::column::with_children(body), look);
        let looking = if self.scanning {
            tr("Procurando…", "Looking…")
        } else {
            tr("Procurar aparelhos", "Look for Devices")
        };
        let rescan = widgets::small_button(looking, (!self.scanning).then_some(Msg::Rescan), look);
        let actions: Element<'a, Msg> = widget::row::with_children(vec![
            rescan,
            widget::Space::new().width(Length::Fill).into(),
        ])
        .align_y(Alignment::Center)
        .into();
        let mut out = vec![Element::from(top).map(wrap), actions.map(wrap)];
        if let Some(s) = sidecar {
            out.push(s.map(wrap));
        }
        out
    }

    /// «Sidecar Connection»: per paired device, cable, Wi-Fi or whichever
    /// answers. Dimmed, with why, while `sidecar.json` is missing (the
    /// Sidecar is off) or not a JSON object.
    fn sidecar_group<'a>(&self, tiles: &[Tile], look: &Look) -> Option<Element<'a, Msg>> {
        let devices = self.sidecar_devices(tiles);
        if devices.is_empty() {
            return None;
        }
        let (on, sub) = match &self.sidecar {
            sidecar::Sidecar::On(_) => (
                true,
                tr(
                    "Como ele se conecta quando é usado como tela",
                    "How it connects when used as a display",
                ),
            ),
            sidecar::Sidecar::Off => (false, tr("Ligue o Sidecar antes", "Turn on Sidecar first")),
            sidecar::Sidecar::Invalid => (
                false,
                tr(
                    "O sidecar.json não é um objeto JSON: nada é gravado nele",
                    "sidecar.json is not a JSON object: nothing is written to it",
                ),
            ),
        };
        let rows: Vec<Element<'a, Msg>> = devices
            .into_iter()
            .map(|(id, name)| {
                let now = match &self.sidecar {
                    sidecar::Sidecar::On(c) => c.get(&id).copied().unwrap_or(Transport::Auto),
                    _ => Transport::Auto,
                };
                let pick = widgets::segmented_control_enabled(
                    &[
                        (Transport::Auto, tr("Automático", "Automatic")),
                        (Transport::Usb, tr("Cabo (USB)", "Cable (USB)")),
                        (Transport::Wifi, "Wi-Fi"),
                    ],
                    now,
                    move |v| Msg::Transport(id.clone(), v),
                    false,
                    on,
                    look,
                );
                row(name, Some(sub.into()), pick, look)
            })
            .collect();
        let mut col: Vec<Element<'a, Msg>> = vec![card(rows, look)];
        if let Some(note) = &self.sidecar_note {
            col.push(
                widget::container(text::<Msg>(
                    note.clone(),
                    11.5,
                    Color::from_rgb8(0xDC, 0x26, 0x26),
                    Weight::Normal,
                ))
                .padding([0, 14])
                .into(),
            );
        }
        Some(widgets::group(
            tr("Conexão do Sidecar", "Sidecar Connection"),
            widget::column::with_children(col).spacing(6).into(),
            look,
        ))
    }
}

/// The free room on `edge` of `output` for `serial`'s change (see `Room`).
fn free_room(
    cfg: &Config,
    monitors: &[hypr::Monitor],
    output: &str,
    edge: Edge,
    serial: &str,
    room: Room,
) -> Vec<(f64, f64)> {
    match room {
        Room::Keep => uni::free_parts(cfg, monitors, output, edge, "", None),
        Room::Moving(i) => uni::free_parts(cfg, monitors, output, edge, serial, Some(i)),
        Room::Replace => uni::free_parts(cfg, monitors, output, edge, serial, None),
    }
}

/// A stretch `len` long centred near `want` in the free room nearest to it;
/// shorter when no room is that long (but never under the minimum).
fn fit(free: &[(f64, f64)], want: f64, len: f64) -> Option<(f64, f64)> {
    if let Some(p) = uni::place(free, want, len) {
        return Some(p);
    }
    let room = free
        .iter()
        .filter(|(a, b)| (b - a) * 100.0 >= MIN_SPAN_PCT)
        .min_by(|p, q| {
            let d = |s: &&(f64, f64)| {
                if want < s.0 {
                    s.0 - want
                } else if want > s.1 {
                    want - s.1
                } else {
                    0.0
                }
            };
            d(p).total_cmp(&d(q))
        })?;
    uni::place(free, want, (room.1 - room.0).min(len))
}

#[derive(Clone, PartialEq)]
struct Arrange {
    monitors: Vec<hypr::Monitor>,
    cfg: Config,
    tiles: Vec<Tile>,
    pal: Palette,
    wall: Option<Wall>,
    /// The main screen (the menu bar), as the Monitors tab has it.
    main: String,
    undo: bool,
    hand: Shared,
    /// The width the canvas's height was made for (see `Devices::width`).
    width: f32,
    pass: Pass,
}

/// What the pointer holds and what is selected. The `Over` canvas takes the
/// events; the `Under` one draws from the same hand (a device in Sidecar
/// shows its desktop under the body that moves with the pointer).
#[derive(Clone, Default, PartialEq)]
struct Hand {
    held: Option<Held>,
    pick: Pick,
}

#[derive(Clone, Default)]
struct Shared(Rc<RefCell<Hand>>);

impl PartialEq for Shared {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

/// What the pointer holds.
#[derive(Clone, PartialEq)]
enum Held {
    /// A device's body: to an edge (its only area now) or to the tray.
    Device {
        serial: String,
        grab: Vector,
        at: Point,
        start: Point,
        moved: bool,
        target: Option<At>,
    },
    /// Area `idx`: along its edge, or on to another.
    Link {
        serial: String,
        idx: usize,
        grab: f32,
        start: Point,
        moved: bool,
        target: Option<At>,
    },
    /// An end of area `idx` (`a`: the start).
    End {
        serial: String,
        idx: usize,
        a: bool,
        now: (f64, f64),
    },
    /// A puller: a new area where it is dropped.
    Pull {
        serial: String,
        from: Point,
        at: Point,
        target: Option<At>,
    },
}

impl Held {
    fn serial(&self) -> &str {
        match self {
            Held::Device { serial, .. }
            | Held::Link { serial, .. }
            | Held::End { serial, .. }
            | Held::Pull { serial, .. } => serial,
        }
    }
}

/// What is selected: a device, one of its areas, «＋ área».
#[derive(Clone, Default, PartialEq)]
struct Pick {
    device: Option<String>,
    link: Option<(String, usize)>,
    adding: Option<String>,
}

#[derive(Default)]
struct ArrangeState {
    drawn: Drawn<(Arrange, Hand)>,
    raster: art::Raster<(Arrange, Hand)>,
}

/// Where everything is (canvas px).
struct Layout {
    /// Logical px → canvas px.
    k: f32,
    rects: Vec<(String, Rectangle)>,
    /// Each tile's centre (placed or in the tray).
    centres: Vec<Option<Point>>,
    /// Each tile's card, in the tray.
    cards: Vec<Option<Rectangle>>,
    tray: Rectangle,
}

const fn normal(e: Edge) -> Vector {
    match e {
        Edge::Left => Vector::new(-1.0, 0.0),
        Edge::Right => Vector::new(1.0, 0.0),
        Edge::Top => Vector::new(0.0, -1.0),
        Edge::Bottom => Vector::new(0.0, 1.0),
    }
}

/// The area as a line on the screen's edge: `(from, to)`.
fn edge_line(r: Rectangle, edge: Edge, a: f64, b: f64) -> (Point, Point) {
    let (a, b) = (a as f32, b as f32);
    match edge {
        Edge::Right => (
            Point::new(r.x + r.width, r.y + a * r.height),
            Point::new(r.x + r.width, r.y + b * r.height),
        ),
        Edge::Left => (
            Point::new(r.x, r.y + a * r.height),
            Point::new(r.x, r.y + b * r.height),
        ),
        Edge::Top => (
            Point::new(r.x + a * r.width, r.y),
            Point::new(r.x + b * r.width, r.y),
        ),
        Edge::Bottom => (
            Point::new(r.x + a * r.width, r.y + r.height),
            Point::new(r.x + b * r.width, r.y + r.height),
        ),
    }
}

/// The capsule's ends: off the edge by 3.6 px.
fn cap_ends(r: Rectangle, edge: Edge, a: f64, b: f64) -> (Point, Point) {
    let (p, q) = edge_line(r, edge, a, b);
    let n = normal(edge) * 3.6;
    (p + n, q + n)
}

/// Inset by the round caps, as drawn.
fn cap_drawn(r: Rectangle, edge: Edge, a: f64, b: f64) -> (Point, Point) {
    let (p, q) = cap_ends(r, edge, a, b);
    // `f32::signum(0.0)` is 1: a flat edge must not tilt.
    let sign = |v: f32| if v.abs() < 1e-4 { 0.0 } else { v.signum() };
    let d = Vector::new(sign(q.x - p.x), sign(q.y - p.y)) * 2.5;
    (p + d, q - d)
}

fn dist_seg(p: Point, a: Point, b: Point) -> f32 {
    let (vx, vy) = (b.x - a.x, b.y - a.y);
    let len = (vx * vx + vy * vy).max(1e-6);
    let t = (((p.x - a.x) * vx + (p.y - a.y) * vy) / len).clamp(0.0, 1.0);
    (p.x - a.x - t * vx).hypot(p.y - a.y - t * vy)
}

fn along(r: Rectangle, edge: Edge, p: Point) -> f64 {
    f64::from(if edge.is_vertical() {
        (p.y - r.y) / r.height
    } else {
        (p.x - r.x) / r.width
    })
}

/// The × of an area: beside it, off the edge, not over the bridge.
fn close_at(r: Rectangle, edge: Edge, a: f64, b: f64) -> Point {
    let (p, q) = cap_ends(r, edge, a, b);
    let n = normal(edge);
    let m = Point::new((p.x + q.x) / 2.0, (p.y + q.y) / 2.0);
    let t = if n.x != 0.0 {
        Vector::new(0.0, 1.0)
    } else {
        Vector::new(1.0, 0.0)
    };
    let half = (q.x - p.x).hypot(q.y - p.y) / 2.0;
    m + n * 14.0 + t * (half - 6.0).min(18.0)
}

fn plus_rect(c: Point, sz: Size) -> Rectangle {
    let (w, h) = (if pt() { 58.0 } else { 62.0 }, 20.0);
    Rectangle::new(
        Point::new(c.x - w / 2.0, c.y + sz.height / 2.0 + 44.0),
        Size::new(w, h),
    )
}

fn pullers(c: Point, sz: Size) -> [Point; 2] {
    [
        Point::new(c.x - sz.width / 2.0 - 9.0, c.y),
        Point::new(c.x + sz.width / 2.0 + 9.0, c.y),
    ]
}

fn dev_rect(c: Point, sz: Size) -> Rectangle {
    Rectangle::new(Point::new(c.x - sz.width / 2.0, c.y - sz.height / 2.0), sz)
}

impl Arrange {
    fn size_of(t: &Tile) -> Size {
        art::device_size(t.kind, t.panel).0
    }

    /// The devices in the tray.
    fn in_tray(&self) -> usize {
        self.tiles.iter().filter(|t| t.links.is_empty()).count()
    }

    /// How much a device is shrunk in the tray: to fit its card's slot.
    fn tray_scale(sz: Size) -> f32 {
        (SLOT_W / sz.width).min(SLOT_H / sz.height).min(1.0)
    }

    /// A device as drawn where it sits: in the tray, shrunk to its slot.
    fn draw_device(&self, frame: &mut Frame<cosmic::Renderer>, c: Point, t: &Tile, selected: bool, pass: Pass) {
        let k = if t.links.is_empty() { Self::tray_scale(Self::size_of(t)) } else { 1.0 };
        let d = art::Device { badge: 1.0 / k, ..self.art_of(t) };
        if k == 1.0 {
            art::device(frame, c, &d, &self.pal, self.wall.as_ref(), selected, false, pass);
            return;
        }
        frame.with_save(|f| {
            f.translate(Vector::new(c.x, c.y));
            f.scale(k);
            art::device(f, Point::ORIGIN, &d, &self.pal, self.wall.as_ref(), selected, false, pass);
        });
    }

    fn rect(&self, l: &Layout, output: &str) -> Option<Rectangle> {
        l.rects.iter().find(|(n, _)| n == output).map(|(_, r)| *r)
    }

    /// The screens fitted in `size` with `pads` (l, r, t, b) around them.
    fn screens(&self, size: Size, pads: (f32, f32, f32, f32)) -> (f32, Vec<(String, Rectangle)>) {
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for m in &self.monitors {
            let (w, h) = m.logical_size();
            x0 = x0.min(m.x as f32);
            y0 = y0.min(m.y as f32);
            x1 = x1.max(m.x as f32 + w);
            y1 = y1.max(m.y as f32 + h);
        }
        let aw = (size.width - pads.0 - pads.1).max(40.0);
        let ah = (size.height - tray_h(size.width, self.in_tray()) - pads.2 - pads.3).max(40.0);
        let k = (aw / (x1 - x0).max(1.0)).min(ah / (y1 - y0).max(1.0));
        let ox = pads.0 + (aw - (x1 - x0) * k) / 2.0;
        let oy = pads.2 + (ah - (y1 - y0) * k) / 2.0;
        let rects = self
            .monitors
            .iter()
            .map(|m| {
                let (w, h) = m.logical_size();
                (
                    m.name.clone(),
                    Rectangle::new(
                        Point::new(ox + (m.x as f32 - x0) * k, oy + (m.y as f32 - y0) * k),
                        Size::new(w * k, h * k),
                    ),
                )
            })
            .collect();
        (k, rects)
    }

    /// Where a device sits next to one of its areas.
    fn anchor(rects: &[(String, Rectangle)], at: &At, sz: Size) -> Option<Point> {
        let (out, edge, a, b) = at;
        let r = rects.iter().find(|(n, _)| n == out)?.1;
        let (p, q) = edge_line(r, *edge, *a, *b);
        let n = normal(*edge);
        let off = 12.0
            + if n.x != 0.0 {
                sz.width / 2.0
            } else {
                sz.height / 2.0
            };
        Some(Point::new(
            (p.x + q.x) / 2.0 + n.x * off,
            (p.y + q.y) / 2.0 + n.y * off,
        ))
    }

    /// With several areas, the device sits between them when that covers
    /// no screen and is near all of them; else by its first area.
    fn centre(rects: &[(String, Rectangle)], t: &Tile) -> Option<Point> {
        let sz = Self::size_of(t);
        let anchors: Vec<Point> = t
            .links
            .iter()
            .filter_map(|at| Self::anchor(rects, at, sz))
            .collect();
        let first = *anchors.first()?;
        if anchors.len() > 1 {
            let n = anchors.len() as f32;
            let avg = Point::new(
                anchors.iter().map(|a| a.x).sum::<f32>() / n,
                anchors.iter().map(|a| a.y).sum::<f32>() / n,
            );
            let far = anchors
                .iter()
                .map(|a| (a.x - avg.x).hypot(a.y - avg.y))
                .fold(0.0, f32::max);
            let mut room = dev_rect(avg, sz);
            room = Rectangle::new(
                Point::new(room.x - 4.0, room.y - 4.0),
                Size::new(room.width + 8.0, room.height + 8.0),
            );
            if far < 130.0 && !rects.iter().any(|(_, r)| r.intersects(&room)) {
                return Some(avg);
            }
        }
        Some(first)
    }

    fn layout(&self, size: Size) -> Layout {
        let mut pads = (30.0, 30.0, 26.0, 30.0);
        let (mut k, mut rects) = self.screens(size, pads);
        // Room for the devices beyond the screens (a few rounds settle it).
        for _ in 0..4 {
            let mut need = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
            for t in self.tiles.iter().filter(|t| !t.links.is_empty()) {
                let Some(c) = Self::centre(&rects, t) else {
                    continue;
                };
                let sz = Self::size_of(t);
                // The card with the name under it is often wider than the device.
                let half = sz.width.max(art::label_width(&t.name, &t.status().text)) / 2.0;
                need.0 = need.0.max(8.0 - (c.x - half));
                need.1 = need.1.max(c.x + half + 8.0 - size.width);
                need.2 = need.2.max(6.0 - (c.y - sz.height / 2.0));
                need.3 = need
                    .3
                    .max(c.y + sz.height / 2.0 + 30.0 - (size.height - tray_h(size.width, self.in_tray())));
            }
            if need.0 <= 0.0 && need.1 <= 0.0 && need.2 <= 0.0 && need.3 <= 0.0 {
                break;
            }
            pads = (
                pads.0 + need.0.max(0.0),
                pads.1 + need.1.max(0.0),
                pads.2 + need.2.max(0.0),
                pads.3 + need.3.max(0.0),
            );
            (k, rects) = self.screens(size, pads);
        }
        let th = tray_h(size.width, self.in_tray());
        let tray = Rectangle::new(Point::new(0.0, size.height - th), Size::new(size.width, th));
        let mut i = 0usize;
        let mut cards = Vec::with_capacity(self.tiles.len());
        let centres = self
            .tiles
            .iter()
            .map(|t| {
                if !t.links.is_empty() {
                    cards.push(None);
                    return Self::centre(&rects, t);
                }
                let card = tray_card(size.width, tray.y, i);
                i += 1;
                cards.push(Some(card));
                Some(Point::new(card.x + SLOT_X + SLOT_W / 2.0, card.y + CARD_H / 2.0))
            })
            .collect();
        Layout {
            k,
            rects,
            centres,
            cards,
            tray,
        }
    }

    fn tile(&self, serial: &str) -> Option<(usize, &Tile)> {
        self.tiles
            .iter()
            .enumerate()
            .find(|(_, t)| t.serial.as_deref() == Some(serial))
    }

    fn free(&self, output: &str, edge: Edge, serial: &str, room: Room) -> Vec<(f64, f64)> {
        free_room(&self.cfg, &self.monitors, output, edge, serial, room)
    }

    /// The free area a thing held at `p` would land on, if near an edge.
    fn snap(&self, l: &Layout, p: Point, len: f64, serial: &str, room: Room) -> Option<At> {
        let mut near: Vec<(f32, String, Edge, f64)> = Vec::new();
        for (name, r) in &l.rects {
            for edge in Edge::ALL {
                let (a, b) = edge_line(*r, edge, 0.0, 1.0);
                let (al, out) = match edge {
                    Edge::Right => ((p.y - a.y) / (b.y - a.y).max(1.0), p.x - a.x),
                    Edge::Left => ((p.y - a.y) / (b.y - a.y).max(1.0), a.x - p.x),
                    Edge::Top => ((p.x - a.x) / (b.x - a.x).max(1.0), a.y - p.y),
                    Edge::Bottom => ((p.x - a.x) / (b.x - a.x).max(1.0), p.y - a.y),
                };
                if out < -14.0 || self.side_taken(serial, edge, room) {
                    continue;
                }
                let cl = al.clamp(0.0, 1.0);
                let len_px = if edge.is_vertical() {
                    r.height
                } else {
                    r.width
                };
                let d = (out.max(0.0).powi(2) + ((al - cl) * len_px).powi(2)).sqrt();
                if d <= SNAP {
                    near.push((d, name.clone(), edge, f64::from(cl)));
                }
            }
        }
        near.sort_by(|p, q| p.0.total_cmp(&q.0));
        near.into_iter().find_map(|(_, output, edge, want)| {
            let free = self.free(&output, edge, serial, room);
            let (a, b) = fit(&free, want, len)?;
            Some((output, edge, a, b))
        })
    }

    /// Whether `serial` already has an area on an edge named `edge` (other
    /// than the one `room` moves): the same side of the device would face
    /// both, which shell-core refuses (`Refusal::SameSide`).
    fn side_taken(&self, serial: &str, edge: Edge, room: Room) -> bool {
        let Some(d) = self.cfg.devices.iter().find(|d| d.serial == serial) else {
            return false;
        };
        d.links.iter().enumerate().any(|(j, l)| {
            l.valid()
                && l.edge() == Some(edge)
                && match room {
                    Room::Keep => true,
                    Room::Moving(i) => j != i,
                    Room::Replace => false,
                }
        })
    }

    /// The free edges «＋ área» offers `serial`.
    fn slots(&self, serial: &str) -> Vec<At> {
        let mut out = Vec::new();
        for m in &self.monitors {
            for edge in Edge::ALL {
                if self.side_taken(serial, edge, Room::Keep) {
                    continue;
                }
                for (a, b) in uni::free_parts(&self.cfg, &self.monitors, &m.name, edge, "", None) {
                    out.push((m.name.clone(), edge, a, b));
                }
            }
        }
        out
    }
}

/// What a press hits, in the order it is checked.
enum Hit {
    Undo,
    Slot(At),
    Remove(String, usize),
    End(String, usize, bool),
    Plus(String),
    Pull(String, Point),
    Link(String, usize),
    Device(usize),
}

impl Arrange {
    fn undo_rect(&self, size: Size) -> Rectangle {
        let m = tr(
            "Áreas trocadas por esta borda.",
            "Areas replaced by this edge.",
        );
        let w = art::text_w(m, 11.0, Weight::Normal) + 78.0;
        Rectangle::new(
            Point::new(size.width / 2.0 - w / 2.0, 10.0),
            Size::new(w, 26.0),
        )
    }

    fn hit(&self, l: &Layout, pick: &Pick, size: Size, p: Point) -> Option<Hit> {
        if self.undo {
            let u = self.undo_rect(size);
            if Rectangle::new(
                Point::new(u.x + u.width - 70.0, u.y),
                Size::new(70.0, u.height),
            )
            .contains(p)
            {
                return Some(Hit::Undo);
            }
        }
        if let Some(serial) = pick.adding.as_deref() {
            for (out, edge, a, b) in self.slots(serial) {
                let Some(r) = self.rect(l, &out) else {
                    continue;
                };
                let (s, e) = cap_ends(r, edge, a, b);
                if dist_seg(p, s, e) < 9.0 {
                    let (s, e) = fit(&[(a, b)], along(r, edge, p), ADD_LEN)?;
                    return Some(Hit::Slot((out, edge, s, e)));
                }
            }
        }
        if let Some((serial, i)) = &pick.link
            && let Some((_, t)) = self.tile(serial)
            && let Some((out, edge, a, b)) = t.links.get(*i)
            && let Some(r) = self.rect(l, out)
        {
            let c = close_at(r, *edge, *a, *b);
            if (p.x - c.x).hypot(p.y - c.y) < 9.0 {
                return Some(Hit::Remove(serial.clone(), *i));
            }
            let (s, e) = cap_ends(r, *edge, *a, *b);
            if (p.x - s.x).hypot(p.y - s.y) < 7.0 {
                return Some(Hit::End(serial.clone(), *i, true));
            }
            if (p.x - e.x).hypot(p.y - e.y) < 7.0 {
                return Some(Hit::End(serial.clone(), *i, false));
            }
        }
        if let Some(serial) = &pick.device
            && let Some((i, t)) = self.tile(serial)
            && let Some(c) = l.centres[i]
            && !t.links.is_empty()
        {
            let sz = Self::size_of(t);
            if plus_rect(c, sz).contains(p) {
                return Some(Hit::Plus(serial.clone()));
            }
            if pick.adding.is_none() {
                for q in pullers(c, sz) {
                    if (p.x - q.x).hypot(p.y - q.y) < 7.0 {
                        return Some(Hit::Pull(serial.clone(), q));
                    }
                }
            }
        }
        for t in &self.tiles {
            let Some(serial) = &t.serial else { continue };
            for (i, (out, edge, a, b)) in t.links.iter().enumerate().rev() {
                let Some(r) = self.rect(l, out) else { continue };
                let (s, e) = cap_ends(r, *edge, *a, *b);
                if dist_seg(p, s, e) < 8.0 {
                    return Some(Hit::Link(serial.clone(), i));
                }
            }
        }
        for (i, t) in self.tiles.iter().enumerate() {
            if t.serial.is_none() {
                continue;
            }
            if let Some(c) = l.centres[i] {
                // In the tray, its card is the device (shrunk inside it).
                if t.links.is_empty() {
                    if l.cards[i].is_some_and(|card| card.contains(p)) {
                        return Some(Hit::Device(i));
                    }
                    continue;
                }
                let r = dev_rect(c, Self::size_of(t));
                let r = Rectangle::new(
                    Point::new(r.x - 3.0, r.y - 3.0),
                    Size::new(r.width + 6.0, r.height + 6.0),
                );
                if r.contains(p) {
                    return Some(Hit::Device(i));
                }
            }
        }
        None
    }
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for Arrange {
    type State = ArrangeState;

    fn update(
        &self,
        _: &mut ArrangeState,
        event: &Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Option<Action<Msg>> {
        if self.pass == Pass::Under {
            return None;
        }
        // The tray takes as many rows as the width lets it: the canvas's
        // height was made for the width seen last, so a new one is told.
        if let Event::Window(cosmic::iced::window::Event::RedrawRequested(_)) = event {
            let n = self.in_tray();
            if tray_h(bounds.width, n) != tray_h(self.width, n) {
                return Some(Action::publish(Msg::Width(bounds.width)));
            }
            return None;
        }
        let mut hand = self.hand.0.borrow_mut();
        let state = &mut *hand;
        let size = bounds.size();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let p = cursor.position_in(bounds)?;
                let l = self.layout(size);
                let Some(hit) = self.hit(&l, &state.pick, size, p) else {
                    // A click on nothing lets go of the selection.
                    if state.pick != Pick::default() {
                        state.pick = Pick::default();
                        return Some(Action::request_redraw());
                    }
                    return None;
                };
                let msg = match hit {
                    Hit::Undo => Some(Msg::Undo),
                    Hit::Slot(at) => {
                        let serial = state.pick.adding.take()?;
                        let (_, t) = self.tile(&serial)?;
                        let idx = t.links.len();
                        state.pick.link = Some((serial.clone(), idx));
                        Some(Msg::Add {
                            serial,
                            name: t.name.clone(),
                            peer: t.peer.clone(),
                            at,
                        })
                    }
                    Hit::Remove(serial, i) => {
                        state.pick.link = None;
                        Some(Msg::Remove { serial, idx: i })
                    }
                    Hit::End(serial, idx, a) => {
                        let (_, t) = self.tile(&serial)?;
                        let (_, _, s, e) = t.links.get(idx)?.clone();
                        state.held = Some(Held::End {
                            serial,
                            idx,
                            a,
                            now: (s, e),
                        });
                        None
                    }
                    Hit::Plus(serial) => {
                        state.pick.adding = if state.pick.adding.is_some() {
                            None
                        } else {
                            Some(serial)
                        };
                        state.pick.link = None;
                        None
                    }
                    Hit::Pull(serial, from) => {
                        state.held = Some(Held::Pull {
                            serial,
                            from,
                            at: p,
                            target: None,
                        });
                        None
                    }
                    Hit::Link(serial, idx) => {
                        let (_, t) = self.tile(&serial)?;
                        let (out, edge, a, b) = t.links.get(idx)?.clone();
                        let r = self.rect(&l, &out)?;
                        let grab = (along(r, edge, p) - (a + b) / 2.0) as f32;
                        state.pick = Pick {
                            device: Some(serial.clone()),
                            link: Some((serial.clone(), idx)),
                            adding: None,
                        };
                        state.held = Some(Held::Link {
                            serial,
                            idx,
                            grab,
                            start: p,
                            moved: false,
                            target: None,
                        });
                        None
                    }
                    Hit::Device(i) => {
                        let t = &self.tiles[i];
                        let c = l.centres[i]?;
                        let serial = t.serial.clone()?;
                        state.pick = Pick {
                            device: (!t.links.is_empty()).then(|| serial.clone()),
                            link: None,
                            adding: None,
                        };
                        state.held = Some(Held::Device {
                            serial,
                            grab: p - c,
                            at: c,
                            start: p,
                            moved: false,
                            target: None,
                        });
                        None
                    }
                };
                Some(match msg {
                    Some(m) => Action::publish(m).and_capture(),
                    None => Action::request_redraw().and_capture(),
                })
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let held = state.held.as_mut()?;
                let pos = cursor.position()?;
                let p = Point::new(pos.x - bounds.x, pos.y - bounds.y);
                let l = self.layout(size);
                let Some((_, t)) = self.tile(held.serial()) else {
                    // Gone meanwhile (unplugged, the file changed): let go.
                    state.held = None;
                    return Some(Action::request_redraw());
                };
                match held {
                    Held::End {
                        serial,
                        idx,
                        a,
                        now,
                    } => {
                        let (out, edge, s, e) = t.links.get(*idx)?.clone();
                        let r = self.rect(&l, &out)?;
                        let free = self.free(&out, edge, serial, Room::Moving(*idx));
                        let room = free
                            .iter()
                            .copied()
                            .find(|&(f0, f1)| f0 <= s + 1e-6 && f1 >= e - 1e-6)
                            .unwrap_or((s, e));
                        let v = along(r, edge, p).clamp(0.0, 1.0);
                        *now = stretch(*now, room, v, *a);
                    }
                    Held::Pull {
                        serial, at, target, ..
                    } => {
                        *at = p;
                        *target = self.snap(&l, p, ADD_LEN, serial, Room::Keep);
                    }
                    Held::Link {
                        serial,
                        idx,
                        grab,
                        start,
                        moved,
                        target,
                    } => {
                        *moved |= (p.x - start.x).hypot(p.y - start.y) > 3.0;
                        let (out, edge, a, b) = t.links.get(*idx)?.clone();
                        let r = self.rect(&l, &out)?;
                        let (s, e) = edge_line(r, edge, 0.0, 1.0);
                        // Along its own edge while near it; away, another free edge.
                        *target = if dist_seg(p, s, e) < 26.0 {
                            let free = self.free(&out, edge, serial, Room::Moving(*idx));
                            fit(&free, along(r, edge, p) - f64::from(*grab), b - a)
                                .map(|(s, e)| (out.clone(), edge, s, e))
                        } else {
                            self.snap(&l, p, b - a, serial, Room::Moving(*idx))
                        };
                    }
                    Held::Device {
                        serial,
                        grab,
                        at,
                        start,
                        moved,
                        target,
                    } => {
                        *moved |= (p.x - start.x).hypot(p.y - start.y) > 3.0;
                        *at = p - *grab;
                        let len = t.links.first().map_or(FIRST_LEN, |l| l.3 - l.2);
                        *target = if *moved {
                            self.snap(&l, *at, len, serial, Room::Replace)
                        } else {
                            None
                        };
                    }
                }
                Some(Action::request_redraw().and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let held = state.held.take()?;
                let l = self.layout(size);
                let Some((_, t)) = self.tile(held.serial()) else {
                    return Some(Action::request_redraw());
                };
                let (name, peer) = (t.name.clone(), t.peer.clone());
                let msg = match held {
                    Held::End {
                        serial, idx, now, ..
                    } => {
                        let (out, edge, s, e) = t.links.get(idx)?.clone();
                        if (now.0 - s).abs() < 1e-9 && (now.1 - e).abs() < 1e-9 {
                            return Some(Action::request_redraw());
                        }
                        Msg::Move {
                            serial,
                            idx,
                            at: (out, edge, now.0, now.1),
                        }
                    }
                    Held::Pull { serial, target, .. } => {
                        let Some(at) = target else {
                            return Some(Action::request_redraw());
                        };
                        state.pick.link = Some((serial.clone(), t.links.len()));
                        Msg::Add {
                            serial,
                            name,
                            peer,
                            at,
                        }
                    }
                    Held::Link {
                        serial,
                        idx,
                        moved,
                        target,
                        ..
                    } => {
                        let Some(at) = target.filter(|_| moved) else {
                            return Some(Action::request_redraw());
                        };
                        if t.links.get(idx) == Some(&at) {
                            return Some(Action::request_redraw());
                        }
                        Msg::Move { serial, idx, at }
                    }
                    Held::Device {
                        serial,
                        at,
                        moved,
                        target,
                        ..
                    } => {
                        if !moved {
                            return Some(Action::request_redraw());
                        }
                        if l.tray.contains(at) {
                            if t.links.is_empty() {
                                return Some(Action::request_redraw());
                            }
                            state.pick = Pick::default();
                            Msg::Unplace(serial)
                        } else if let Some(at) = target {
                            if t.serial.is_none() || (t.links.len() == 1 && t.links[0] == at) {
                                return Some(Action::request_redraw());
                            }
                            state.pick = Pick {
                                device: Some(serial.clone()),
                                link: Some((serial.clone(), 0)),
                                adding: None,
                            };
                            Msg::Place {
                                serial,
                                name,
                                peer,
                                at,
                            }
                        } else {
                            return Some(Action::request_redraw());
                        }
                    }
                };
                Some(Action::publish(msg).and_capture())
            }
            Event::Keyboard(cosmic::iced::keyboard::Event::KeyPressed {
                key: cosmic::iced::keyboard::Key::Named(cosmic::iced::keyboard::key::Named::Escape),
                ..
            }) if state.pick != Pick::default() => {
                state.pick = Pick::default();
                Some(Action::request_redraw().and_capture())
            }
            _ => None,
        }
    }

    fn mouse_interaction(
        &self,
        _: &ArrangeState,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if self.pass == Pass::Under {
            return mouse::Interaction::default();
        }
        let state = self.hand.0.borrow();
        if state.held.is_some() {
            return mouse::Interaction::Grabbing;
        }
        let Some(p) = cursor.position_in(bounds) else {
            return mouse::Interaction::default();
        };
        let l = self.layout(bounds.size());
        match self.hit(&l, &state.pick, bounds.size(), p) {
            Some(Hit::Device(_) | Hit::Link(..) | Hit::Pull(..)) => mouse::Interaction::Grab,
            Some(Hit::End(..)) => mouse::Interaction::ResizingHorizontally,
            Some(_) => mouse::Interaction::Pointer,
            None => mouse::Interaction::default(),
        }
    }

    fn draw(
        &self,
        state: &ArrangeState,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry<cosmic::Renderer>> {
        let hand = self.hand.0.borrow().clone();
        let size = bounds.size();
        // Smooth edges: the whole scene (both passes) as one image, on the
        // Under canvas; the Over one only takes the events. Dragged, as paths.
        let moving = match &hand.held {
            Some(Held::Device { moved, .. } | Held::Link { moved, .. }) => *moved,
            Some(Held::End { .. } | Held::Pull { .. }) => true,
            None => false,
        };
        if moving {
            state.raster.forget();
        } else if art::raster_available(renderer) {
            if self.pass == Pass::Over {
                return Vec::new();
            }
            let key = (Arrange { pass: Pass::Under, ..self.clone() }, hand.clone());
            let image = state.raster.draw(renderer, size, key, |frame, pass| match pass {
                Pass::Under => self.paint_under(frame, size, hand.held.as_ref()),
                Pass::Over => self.paint(frame, size, hand.held.as_ref(), &hand.pick),
            });
            if let Some(image) = image {
                return vec![image];
            }
        }
        let key = (self.clone(), hand.clone());
        vec![
            state
                .drawn
                .draw(renderer, bounds.size(), key, |frame| match self.pass {
                    Pass::Under => self.paint_under(frame, bounds.size(), hand.held.as_ref()),
                    Pass::Over => self.paint(frame, bounds.size(), hand.held.as_ref(), &hand.pick),
                }),
        ]
    }
}

impl Arrange {
    fn tone(&self, t: Tone) -> Color {
        match t {
            Tone::Accent => self.pal.accent,
            Tone::Subtle => self.pal.fg_subtle,
            Tone::Warn => Color::from_rgb8(0xD9, 0x77, 0x06),
            Tone::Danger => Color::from_rgb8(0xDC, 0x26, 0x26),
        }
    }

    fn art_of(&self, t: &Tile) -> art::Device {
        let st = t.status();
        // In the tray it sits on its card; placed, on the table.
        let ground = if t.links.is_empty() {
            self.pal.card
        } else {
            self.pal.content
        };
        art::Device {
            kind: t.kind,
            panel: t.panel,
            face: t.face(),
            glyph: st.glyph,
            glyph_color: self.tone(st.tone),
            ground,
            badge: 1.0,
        }
    }

    /// The screens, numbered as Identify Displays does (left to right, top
    /// to bottom, then by connector).
    fn screens_pass(&self, frame: &mut Frame<cosmic::Renderer>, l: &Layout, pass: Pass) {
        let mut order: Vec<&hypr::Monitor> = self.monitors.iter().collect();
        order.sort_by(|a, b| (a.x, a.y, &a.name).cmp(&(b.x, b.y, &b.name)));
        for m in &self.monitors {
            let Some(r) = self.rect(l, &m.name) else {
                continue;
            };
            let num = order.iter().position(|o| o.name == m.name).unwrap_or(0) + 1;
            let label = art::screen_name(&m.name, &m.make, &m.model, pt());
            let s = art::Screen {
                label: &label,
                sub: None,
                num,
                main: m.name == self.main,
                state: art::ScreenState::On,
                selected: false,
            };
            art::screen(frame, r, &s, &self.pal, self.wall.as_ref(), pass);
        }
    }

    /// Under the images' layer: the panel, the screens' shadows and
    /// wallpapers, the tray's cards, and the desktop of a device in Sidecar.
    fn paint_under(&self, frame: &mut Frame<cosmic::Renderer>, size: Size, held: Option<&Held>) {
        let pal = &self.pal;
        frame.fill(
            &art::rr(0.0, 0.0, size.width, size.height, 12.0),
            pal.table(),
        );
        art::dots(
            frame,
            Rectangle::new(Point::ORIGIN, Size::new(size.width, size.height - tray_h(size.width, self.in_tray()))),
            pal,
        );
        if self.monitors.is_empty() {
            art::label(
                frame,
                tr(
                    "Esperando o arranjo das telas…",
                    "Waiting for the display layout…",
                ),
                Point::new(size.width / 2.0, size.height / 2.0),
                12.0,
                pal.fg_subtle,
                Weight::Medium,
                Horizontal::Center,
            );
            return;
        }
        let l = self.layout(size);
        self.screens_pass(frame, &l, Pass::Under);
        // The tray.
        let tray = l.tray;
        frame.stroke(
            &cosmic::iced::widget::canvas::Path::line(
                Point::new(14.0, tray.y + 4.0),
                Point::new(size.width - 14.0, tray.y + 4.0),
            ),
            Stroke::default().with_color(pal.card_edge).with_width(1.0),
        );
        art::label(
            frame,
            crate::widgets::said(
                tr("APARELHOS DISPONÍVEIS", "AVAILABLE DEVICES"),
                tr("Aparelhos disponíveis", "Available devices"),
            ),
            Point::new(16.0, tray.y + 15.0),
            9.5,
            pal.fg_subtle,
            Weight::Semibold,
            Horizontal::Left,
        );
        let in_tray: Vec<usize> = (0..self.tiles.len())
            .filter(|&i| self.tiles[i].links.is_empty())
            .collect();
        if in_tray.is_empty() {
            let dragging = matches!(held, Some(Held::Device { .. }));
            let msg = if self.tiles.is_empty() {
                tr("Nenhum aparelho Android ainda", "No Android device yet")
            } else if dragging {
                tr("Solte aqui para desvincular", "Drop here to unlink")
            } else {
                tr(
                    "Todos os aparelhos estão nas telas. Solte um aqui para desvinculá-lo.",
                    "Every device is on a screen. Drop one here to unlink it.",
                )
            };
            art::label(
                frame,
                msg,
                Point::new(size.width / 2.0, tray.y + tray.height / 2.0),
                11.0,
                pal.fg_subtle,
                Weight::Normal,
                Horizontal::Center,
            );
        }
        for &i in &in_tray {
            let t = &self.tiles[i];
            let Some(card) = l.cards[i] else { continue };
            let text_w = card.width - TEXT_X - TEXT_PAD;
            frame.fill(
                &art::rr(card.x, card.y + 1.0, card.width, card.height, 10.0),
                Color::from_rgba(0.0, 0.0, 0.0, 0.05),
            );
            let face = art::rr(card.x, card.y, card.width, card.height, 10.0);
            frame.fill(&face, pal.card);
            frame.stroke(
                &face,
                Stroke::default().with_color(pal.card_edge).with_width(1.0),
            );
            let st = t.status();
            let my = card.y + card.height / 2.0;
            art::label(
                frame,
                &art::fit(&t.name, 11.5, Weight::Semibold, text_w),
                Point::new(card.x + TEXT_X, my - 16.0),
                11.5,
                pal.fg,
                Weight::Semibold,
                Horizontal::Left,
            );
            art::glyph(
                frame,
                st.glyph,
                Point::new(card.x + TEXT_X + 5.0, my),
                self.tone(st.tone),
            );
            art::label(
                frame,
                &art::fit(&st.short, 10.0, Weight::Normal, text_w - 14.0),
                Point::new(card.x + TEXT_X + 14.0, my),
                10.0,
                pal.fg_subtle,
                Weight::Normal,
                Horizontal::Left,
            );
            let hint = if t.serial.is_none() {
                tr("Por enquanto, só no cabo", "Cable only for now")
            } else {
                tr("Arraste até uma borda", "Drag it to an edge")
            };
            art::label(
                frame,
                &art::fit(hint, 10.0, Weight::Normal, text_w),
                Point::new(card.x + TEXT_X, my + 16.0),
                10.0,
                pal.fg_subtle,
                Weight::Normal,
                Horizontal::Left,
            );
        }
        // A device in Sidecar shows the desktop: where it sits, or in hand
        // (there, at its size).
        for (i, t) in self.tiles.iter().enumerate() {
            match held {
                Some(Held::Device { serial, at, .. }) if Some(serial.as_str()) == t.serial.as_deref() => {
                    art::device(frame, *at, &self.art_of(t), pal, self.wall.as_ref(), false, false, Pass::Under);
                }
                _ => {
                    if let Some(c) = l.centres[i] {
                        self.draw_device(frame, c, t, false, Pass::Under);
                    }
                }
            }
        }
    }

    fn paint(
        &self,
        frame: &mut Frame<cosmic::Renderer>,
        size: Size,
        held: Option<&Held>,
        pick: &Pick,
    ) {
        let pal = &self.pal;
        if self.monitors.is_empty() {
            return;
        }
        let l = self.layout(size);
        self.screens_pass(frame, &l, Pass::Over);
        // «＋ área»: the free edges, dashed.
        if let Some(serial) = pick.adding.as_deref() {
            for (out, edge, a, b) in self.slots(serial) {
                if let Some(r) = self.rect(&l, &out) {
                    let (p, q) = cap_drawn(r, edge, a, b);
                    art::capsule(frame, p, q, Cap::Slot, pal);
                }
            }
        }
        let held_serial = held.map(Held::serial);
        // Bridges first, then capsules, then the devices on top.
        let mut caps: Vec<(Point, Point, Cap)> = Vec::new();
        for (i, t) in self.tiles.iter().enumerate() {
            if t.links.is_empty() {
                continue;
            }
            let body_held = matches!(held, Some(Held::Device { serial, .. }) if Some(serial.as_str()) == t.serial.as_deref());
            if body_held {
                continue;
            }
            let Some(c) = l.centres[i] else { continue };
            let dev = dev_rect(c, Self::size_of(t));
            for (j, at) in t.links.iter().enumerate() {
                let shown = match held {
                    Some(Held::Link {
                        serial,
                        idx,
                        target: Some(tg),
                        moved: true,
                        ..
                    }) if Some(serial.as_str()) == t.serial.as_deref() && *idx == j => tg.clone(),
                    Some(Held::End {
                        serial, idx, now, ..
                    }) if Some(serial.as_str()) == t.serial.as_deref() && *idx == j => {
                        (at.0.clone(), at.1, now.0, now.1)
                    }
                    _ => at.clone(),
                };
                let (out, edge, a, b) = &shown;
                let Some(r) = self.rect(&l, out) else {
                    continue;
                };
                let (p, q) = cap_ends(r, *edge, *a, *b);
                art::bridge(frame, p, q, normal(*edge), dev, t.paused(), pal);
                let (p, q) = cap_drawn(r, *edge, *a, *b);
                caps.push((p, q, if t.paused() { Cap::Paused } else { Cap::On }));
            }
        }
        for (p, q, cap) in caps {
            art::capsule(frame, p, q, cap, pal);
        }
        // Where the thing in hand would land.
        let ghost = match held {
            Some(Held::Device { target, .. } | Held::Pull { target, .. }) => target.clone(),
            _ => None,
        };
        if let Some((out, edge, a, b)) = &ghost
            && let Some(r) = self.rect(&l, out)
        {
            let (p, q) = cap_drawn(r, *edge, *a, *b);
            art::capsule(frame, p, q, Cap::Ghost, pal);
        }
        // The devices in the tray (their cards are under).
        for (i, t) in self
            .tiles
            .iter()
            .enumerate()
            .filter(|(_, t)| t.links.is_empty())
        {
            let Some(c) = l.centres[i] else { continue };
            if held_serial != t.serial.as_deref() || !matches!(held, Some(Held::Device { .. })) {
                self.draw_device(frame, c, t, false, Pass::Over);
            }
        }
        // The placed devices and their names.
        for (i, t) in self.tiles.iter().enumerate() {
            if t.links.is_empty()
                || (matches!(held, Some(Held::Device { .. })) && held_serial == t.serial.as_deref())
            {
                continue;
            }
            let Some(c) = l.centres[i] else { continue };
            let sz = Self::size_of(t);
            let selected = pick.device.is_some() && pick.device.as_deref() == t.serial.as_deref();
            art::device(
                frame,
                c,
                &self.art_of(t),
                pal,
                self.wall.as_ref(),
                selected,
                false,
                Pass::Over,
            );
            let st = t.status();
            art::device_label(
                frame,
                c.x,
                c.y + sz.height / 2.0 + 7.0,
                &t.name,
                &st.text,
                st.glyph,
                self.tone(st.tone),
                pal,
            );
        }
        // The selection's tools.
        if held.is_none() {
            if let Some(serial) = &pick.device
                && let Some((i, t)) = self.tile(serial)
                && let Some(c) = l.centres[i]
                && !t.links.is_empty()
            {
                let sz = Self::size_of(t);
                let plus = if pick.adding.is_some() {
                    tr("Cancelar", "Cancel")
                } else {
                    tr("＋ área", "＋ Area")
                };
                art::pill(frame, plus_rect(c, sz), plus, pal);
                if pick.adding.is_none() {
                    for q in pullers(c, sz) {
                        art::puller(frame, q, pal);
                    }
                }
            }
            if let Some((serial, j)) = &pick.link
                && let Some((_, t)) = self.tile(serial)
                && let Some((out, edge, a, b)) = t.links.get(*j)
                && let Some(r) = self.rect(&l, out)
            {
                let (p, q) = cap_ends(r, *edge, *a, *b);
                art::handle(frame, p, 4.6, pal);
                art::handle(frame, q, 4.6, pal);
                art::close(frame, close_at(r, *edge, *a, *b), pal);
            }
        }
        // In hand: the device over everything, or the wire of a puller.
        match held {
            Some(Held::Device { serial, at, .. }) => {
                if let Some((_, t)) = self.tile(serial) {
                    art::device(
                        frame,
                        *at,
                        &self.art_of(t),
                        pal,
                        self.wall.as_ref(),
                        false,
                        true,
                        Pass::Over,
                    );
                }
            }
            Some(Held::Pull { from, at, .. }) => {
                let wire = cosmic::iced::widget::canvas::Path::line(*from, *at);
                frame.stroke(
                    &wire,
                    Stroke {
                        line_dash: canvas::LineDash {
                            segments: &[4.0, 3.0],
                            offset: 0,
                        },
                        ..Stroke::default().with_color(pal.accent).with_width(1.6)
                    },
                );
                art::handle(frame, *at, 3.6, pal);
            }
            _ => {}
        }
        if self.undo {
            let u = self.undo_rect(size);
            frame.fill(
                &art::rr(u.x, u.y, u.width, u.height, 13.0),
                if pal.dark {
                    Color::from_rgb8(0x2C, 0x2F, 0x38)
                } else {
                    Color::from_rgb8(0x1D, 0x1D, 0x1F)
                },
            );
            art::label(
                frame,
                tr(
                    "Áreas trocadas por esta borda.",
                    "Areas replaced by this edge.",
                ),
                Point::new(u.x + 12.0, u.y + 13.0),
                11.0,
                Color::WHITE,
                Weight::Normal,
                Horizontal::Left,
            );
            art::label(
                frame,
                tr("Desfazer", "Undo"),
                Point::new(u.x + u.width - 36.0, u.y + 13.0),
                11.0,
                Color::from_rgb8(0x7F, 0xB8, 0xFF),
                Weight::Semibold,
                Horizontal::Center,
            );
        }
        let _ = l.k;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tray_wraps_its_cards_inside_the_scene() {
        // 625 px: the scene in Gabriel's window at 1.6 (two cards a row).
        for width in [260.0, 480.0, 625.0, 700.0, 1000.0] {
            for n in [1usize, 3, 5] {
                let h = tray_h(width, n);
                let cards: Vec<Rectangle> = (0..n).map(|i| tray_card(width, 0.0, i)).collect();
                for (i, c) in cards.iter().enumerate() {
                    assert!(c.x >= 16.0 && c.x + c.width <= width - 16.0 + 0.01, "{width} {n}: card {i} {c:?}");
                    assert!(c.y + c.height + TRAY_BOTTOM <= h + 0.01, "{width} {n}: card {i} below the tray");
                    for d in &cards[i + 1..] {
                        assert!(c.intersection(d).is_none_or(|r| r.width * r.height < 0.01), "{width} {n}: cards overlap");
                    }
                }
            }
        }
        assert_eq!(tray_h(625.0, 1), TRAY_H);
        assert_eq!(tray_h(625.0, 2), TRAY_H);
        assert_eq!(tray_h(625.0, 3), TRAY_H + CARD_H + CARD_GAP);
        assert_eq!(tray_h(1000.0, 3), TRAY_H);
        assert_eq!(tray_h(1000.0, 5), TRAY_H + CARD_H + CARD_GAP);
        assert_eq!(tray_h(625.0, 0), TRAY_H);
    }

    #[test]
    fn a_device_in_the_tray_fits_its_slot() {
        for (kind, panel) in [(Kind::Phone, (1440, 3088)), (Kind::Tablet, (2560, 1600)), (Kind::Tablet, (1600, 2560))] {
            let sz = art::device_size(kind, panel).0;
            let k = Arrange::tray_scale(sz);
            assert!(sz.width * k <= SLOT_W + 0.01 && sz.height * k <= SLOT_H + 0.01, "{kind:?} {panel:?}: {sz:?} × {k}");
            // Left of the text with its badge (radius 8, at its size, on the
            // body's top right corner), inside the card.
            assert!(SLOT_X + SLOT_W / 2.0 + sz.width * k / 2.0 + 8.0 <= TEXT_X - 4.0, "{kind:?}");
            assert!(SLOT_X + SLOT_W / 2.0 - sz.width * k / 2.0 >= 4.0);
        }
    }

    #[test]
    fn a_shorter_stretch_when_the_room_is_short() {
        let free = [(0.6, 1.0)];
        assert_eq!(fit(&free, 0.8, 0.3), Some((0.65, 0.95)));
        let p = fit(&free, 0.1, 0.5).unwrap();
        assert!(
            (p.0 - 0.6).abs() < 1e-9 && (p.1 - 1.0).abs() < 1e-9,
            "{p:?}"
        );
        assert_eq!(fit(&[], 0.5, 0.5), None);
    }

    #[test]
    fn panels_and_kinds() {
        assert_eq!(
            parse_wm_size("Physical size: 1440x3088\nOverride size: 1080x2316"),
            Some((1440, 3088))
        );
        assert_eq!(parse_wm_size("garbage"), None);
        assert_eq!(panel_of("SM S908E", false), (1440, 3088));
        assert_eq!(panel_of("SM_T735", true), (2560, 1600));
        assert_eq!(kind_of((1440, 3088), false), Kind::Phone);
        assert_eq!(kind_of((2560, 1600), false), Kind::Tablet);
        assert_eq!(kind_of((1600, 2560), false), Kind::Tablet);
    }

    fn gr08() -> Vec<hypr::Monitor> {
        let mon = |name: &str, x, y, width, height, scale| hypr::Monitor {
            name: name.into(),
            x,
            y,
            width,
            height,
            scale,
            ..Default::default()
        };
        vec![
            mon("eDP-1", 0, 40, 1920, 1200, 1.0),
            mon("HDMI-A-1", 1920, 0, 3840, 2160, 1.5),
            mon("DP-2", 1920, 1440, 1920, 1080, 1.0),
        ]
    }

    /// The bar's «Turn Off» with this page open: it is seen, and what is
    /// changed here next does not turn the device on again.
    #[test]
    fn a_device_turned_off_elsewhere_stays_off() {
        let _turn = crate::harness::UNIVERSAL_FILE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _ = std::fs::create_dir_all(crate::harness::sandbox().join("lume-connect"));
        let path = uni::default_path();
        let ms = gr08();
        let on = r#"{"devices":[{"serial":"S22","name":"S22","mode":"universal","links":[{"output":"DP-2","edge":"right","start":10.0,"end":60.0},{"output":"eDP-1","edge":"bottom","start":20.0,"end":70.0}]}]}"#;
        std::fs::write(&path, on).unwrap();
        let mut d = Devices::new();
        let elsewhere = |change: &dyn Fn(&mut Device)| {
            let mut cfg = Config::load(&path).unwrap();
            change(&mut cfg.devices[0]);
            cfg.save(&path).unwrap();
        };
        elsewhere(&|d| d.mode = Mode::Off);
        // Before any tick.
        let remove = |idx| Msg::Remove { serial: "S22".into(), idx };
        let _ = d.update(remove(1), &ms);
        let saved = Config::load(&path).unwrap();
        assert_eq!((saved.devices[0].mode, saved.devices[0].links.len()), (Mode::Off, 1), "{:?}", d.note);
        // On again, and the tick alone shows it.
        elsewhere(&|d| d.mode = Mode::Universal);
        let _ = d.update(Msg::Tick, &ms);
        assert_eq!(d.cfg.devices[0].mode, Mode::Universal);
        // An area that is another one by now is not the one that goes.
        elsewhere(&|d| d.links[0].edge = Edge::Left.name().into());
        let _ = d.update(remove(0), &ms);
        assert_eq!(Config::load(&path).unwrap().devices[0].links.len(), 1);
        let _ = std::fs::remove_file(&path);
    }

    /// One test (the file is one): off always goes through, an unreadable
    /// file is never written over, areas are added, moved and removed, and
    /// the last one removed unlinks the device.
    #[test]
    fn the_file_is_written_only_when_it_should() {
        let _turn = crate::harness::UNIVERSAL_FILE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = crate::harness::sandbox().join("lume-connect");
        let _ = std::fs::create_dir_all(&dir);
        let path = uni::default_path();
        assert!(path.starts_with(&dir), "{}", path.display());
        let ms = gr08();
        // On a display that is gone: turning it off still saves.
        std::fs::write(
            &path,
            r#"{"devices":[{"serial":"GONE","name":"","output":"DP-9","edge":"right"}]}"#,
        )
        .unwrap();
        let mut d = Devices::new();
        let _ = d.update(Msg::Enabled("GONE".into(), false), &ms);
        assert_eq!(
            Config::load(&path).unwrap().devices[0].mode,
            Mode::Off,
            "{:?}",
            d.note
        );
        // Turning it on is checked.
        let _ = d.update(Msg::Enabled("GONE".into(), true), &ms);
        assert_eq!(d.note.as_ref().map(|n| n.0), Some(true));
        assert_eq!(Config::load(&path).unwrap().devices[0].mode, Mode::Off);
        // Unreadable: nothing is written over it, and the note says so.
        std::fs::write(&path, "{ not json").unwrap();
        d.reload();
        let _ = d.update(Msg::Enabled("GONE".into(), true), &ms);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
        assert!(d.note.as_ref().is_some_and(|n| n.0), "{:?}", d.note);
        // Readable again: writing comes back.
        std::fs::write(&path, r#"{"devices":[]}"#).unwrap();
        d.reload();
        assert!(d.unreadable.is_none());
        // Placed left of HDMI-A-1: the stretch is saved on the grid, inside
        // the free room (from 1240/1440 down).
        let free = uni::free_parts(&d.cfg, &ms, "HDMI-A-1", Edge::Left, "", None);
        let (a, b) = fit(&free, 0.95, 0.5).unwrap();
        let tab = || ("S22".to_string(), "S22".to_string());
        let _ = d.update(
            Msg::Place {
                serial: tab().0,
                name: tab().1,
                peer: Some("s22".into()),
                at: ("HDMI-A-1".into(), Edge::Left, a, b),
            },
            &ms,
        );
        let saved = Config::load(&path).unwrap();
        assert_eq!(saved.devices.len(), 1, "{:?}", d.note);
        assert_eq!(
            (
                saved.devices[0].links[0].start,
                saved.devices[0].links[0].end
            ),
            (86.2, 100.0),
            "{:?}",
            d.note
        );
        assert_eq!(saved.devices[0].peer(), Some("s22"));
        // A second area, on another screen.
        let _ = d.update(
            Msg::Add {
                serial: tab().0,
                name: tab().1,
                peer: None,
                at: ("DP-2".into(), Edge::Right, 0.1, 0.6),
            },
            &ms,
        );
        assert_eq!(
            Config::load(&path).unwrap().devices[0].links.len(),
            2,
            "{:?}",
            d.note
        );
        // Moving the second along its edge.
        let _ = d.update(
            Msg::Move {
                serial: tab().0,
                idx: 1,
                at: ("DP-2".into(), Edge::Right, 0.3, 0.8),
            },
            &ms,
        );
        let l = &Config::load(&path).unwrap().devices[0].links[1];
        assert_eq!((l.start, l.end), (30.0, 80.0), "{:?}", d.note);
        // Replacing both by one keeps an Undo that brings them back.
        let _ = d.update(
            Msg::Place {
                serial: tab().0,
                name: tab().1,
                peer: None,
                at: ("eDP-1".into(), Edge::Bottom, 0.2, 0.7),
            },
            &ms,
        );
        assert_eq!(Config::load(&path).unwrap().devices[0].links.len(), 1);
        let _ = d.update(Msg::Undo, &ms);
        assert_eq!(
            Config::load(&path).unwrap().devices[0].links.len(),
            2,
            "{:?}",
            d.note
        );
        // Removing one keeps the device; the last unlinks it.
        let _ = d.update(
            Msg::Remove {
                serial: tab().0,
                idx: 0,
            },
            &ms,
        );
        assert_eq!(Config::load(&path).unwrap().devices[0].links.len(), 1);
        let _ = d.update(
            Msg::Remove {
                serial: tab().0,
                idx: 0,
            },
            &ms,
        );
        assert!(!path.exists() || Config::load(&path).unwrap().devices.is_empty());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn names_match_across_adb_and_lume_connect() {
        assert!(same_name("SM_T735", "sm-t735"));
        assert!(same_name("Galaxy S22 Ultra", "galaxy s22 ultra"));
        assert!(!same_name("", ""));
        assert!(!same_name("Tab-S7-Lite", "Galaxy S22 Ultra"));
    }

    /// The pairing's id wins over the name: a device saved as «celular»
    /// stays one tile with its peer «Galaxy S22 Ultra», on the cable or not.
    #[test]
    fn tiles_match_by_peer_id_not_by_name() {
        let mut d = Devices::new();
        d.cfg = serde_json::from_str(
            r#"{"devices":[{"serial":"RXCT","name":"celular","peer":"s22","links":[{"output":"eDP-1","edge":"left"}]},
                           {"serial":"RX2W","name":"tab","links":[{"output":"HDMI-A-1","edge":"right","end":60}]},
                           {"serial":"SIDE","output":"HDMI-A-1","edge":"left","mode":"sidecar"}]}"#,
        )
        .unwrap();
        d.peers = vec![
            Peer {
                id: "s22".into(),
                name: "Galaxy S22 Ultra".into(),
                tablet: false,
            },
            Peer {
                id: "tab".into(),
                name: "Tab-S7-Lite".into(),
                tablet: true,
            },
            Peer {
                id: "px".into(),
                name: "Pixel".into(),
                tablet: false,
            },
        ];
        // Not on the cable: «celular» still is the S22 (by id); «tab» has no
        // id and no name in common, so the peer «Tab-S7-Lite» stays apart
        // until the cable joins them.
        let tiles = d.tiles();
        let names: Vec<_> = tiles
            .iter()
            .map(|t| (t.name.as_str(), t.serial.as_deref()))
            .collect();
        assert_eq!(
            names,
            [
                ("Galaxy S22 Ultra", Some("RXCT")),
                ("tab", Some("RX2W")),
                ("Tab-S7-Lite", None),
                ("Pixel", None)
            ]
        );
        // On the cable with its Android name: joined, and the id comes along.
        d.usb = vec![Usb {
            serial: "RX2W".into(),
            model: "SM T735".into(),
            name: "Tab-S7-Lite".into(),
            panel: Some((1600, 2560)),
        }];
        let tiles = d.tiles();
        let names: Vec<_> = tiles
            .iter()
            .map(|t| (t.name.as_str(), t.serial.as_deref(), t.peer.as_deref()))
            .collect();
        assert_eq!(
            names,
            [
                ("Galaxy S22 Ultra", Some("RXCT"), Some("s22")),
                ("Tab-S7-Lite", Some("RX2W"), Some("tab")),
                ("Pixel", None, Some("px"))
            ]
        );
        assert_eq!(tiles[1].kind, Kind::Tablet);
        assert_eq!(tiles[0].kind, Kind::Phone);
        assert_eq!(
            tiles[1].links,
            [("HDMI-A-1".to_string(), Edge::Right, 0.0, 0.6)]
        );
    }

    /// Off the cable, the card says how the device is reached over Wi-Fi, and
    /// what that way cannot do.
    #[test]
    fn off_the_cable_the_card_says_what_wifi_can_do() {
        let mut d = Devices::new();
        d.cfg = serde_json::from_str(
            r#"{"devices":[{"serial":"RXCT","name":"S22 de Gabriel","links":[{"output":"eDP-1","edge":"left"}]}]}"#,
        )
        .unwrap();
        d.peers = vec![Peer {
            id: "s22".into(),
            name: "Galaxy S22 Ultra".into(),
            tablet: false,
        }];
        let mut look = |state: &str, link: &str, detail: &str| {
            d.state = serde_json::from_str(&format!(
                r#"{{"v":1,"pid":1,"devices":[{{"serial":"RXCT","state":"{state}","link":"{link}","detail":"{detail}","peer":"s22"}}]}}"#
            ))
            .unwrap();
            let tiles = d.tiles();
            // One tile, the paired one, though the names have nothing in common.
            assert_eq!((tiles.len(), tiles[0].name.as_str()), (1, "Galaxy S22 Ultra"));
            tiles[0].status()
        };
        let st = look("active", "wifi", "");
        assert!(st.text.starts_with("Wi-Fi · ") && st.limits.is_none() && st.tone == Tone::Accent);
        let st = look("active", "wifi", "touch only");
        assert!(st.text.starts_with("Wi-Fi · ") && st.limits.is_some());
        assert_eq!(look("idle", "wifi", "not allowed in the app").tone, Tone::Warn);
        for link in ["wifi", ""] {
            let st = look("idle", link, "paused on the device");
            assert_eq!(st.short, tr("Pausado no aparelho", "Paused on the device"), "{link}");
        }
        assert_ne!(look("idle", "", "not reachable").text, tr("Fora do cabo", "Not on the cable"));
        assert_eq!(look("idle", "", "not on the cable").text, tr("Fora do cabo", "Not on the cable"));
    }

    /// Stretching an area at its shortest, against the edge of its room:
    /// in f64 `0.15 - 0.05` lands under `0.1` and `0.1 + 0.05` over `0.15`,
    /// which `clamp` turned into a panic (min > max). Both ends, and the
    /// 1e-6 slack the room is found with.
    #[test]
    fn an_area_at_its_shortest_stretches_without_a_panic() {
        let min = MIN_SPAN_PCT / 100.0;
        assert!(0.15_f64 - min < 0.1 && 0.1_f64 + min > 0.15);
        let at = (0.1, 0.15);
        assert_eq!(stretch(at, at, 0.12, true), at);
        assert_eq!(stretch(at, at, 0.0, true), at);
        assert_eq!(stretch(at, at, 0.12, false), at);
        assert_eq!(stretch(at, at, 1.0, false), at);
        let slack = (0.1 + 5e-7, 0.15 - 5e-7);
        assert_eq!(stretch(at, slack, 0.0, true).0, slack.0);
        assert_eq!(stretch(at, slack, 1.0, false).1, slack.1);
        // With room, it still stretches and stops at MIN_SPAN_PCT.
        assert_eq!(stretch((0.3, 0.5), (0.0, 1.0), 0.1, true), (0.1, 0.5));
        let (a, b) = stretch((0.3, 0.5), (0.0, 1.0), 0.49, true);
        assert!((b - a - min).abs() < 1e-9);
        assert_eq!(stretch((0.3, 0.5), (0.0, 0.8), 0.95, false), (0.3, 0.8));
    }

    fn peer(id: &str, name: &str, tablet: bool) -> Peer {
        Peer {
            id: id.into(),
            name: name.into(),
            tablet,
        }
    }

    fn summary(d: &Devices) -> Vec<(String, Option<String>, Option<String>, bool)> {
        d.tiles()
            .into_iter()
            .map(|t| (t.name, t.serial, t.peer, t.paired))
            .collect()
    }

    /// A device whose written peer is offline keeps it: another peer online
    /// with the same name is not taken, and shows as its own tile.
    #[test]
    fn a_written_peer_offline_does_not_take_another_of_the_same_name() {
        let mut d = Devices::new();
        d.cfg = serde_json::from_str(
            r#"{"devices":[{"serial":"OLD","name":"Galaxy S22 Ultra","peer":"s22-old","links":[{"output":"eDP-1","edge":"left"}]}]}"#,
        )
        .unwrap();
        d.peers = vec![peer("s22-new", "Galaxy S22 Ultra", false)];
        let s = |n: &str| Some(n.to_string());
        assert_eq!(
            summary(&d),
            [
                ("Galaxy S22 Ultra".into(), s("OLD"), s("s22-old"), false),
                ("Galaxy S22 Ultra".into(), None, s("s22-new"), true),
            ]
        );
        // Online again: by its id.
        d.peers.push(peer("s22-old", "Galaxy S22 Ultra", false));
        assert_eq!(
            summary(&d),
            [
                ("Galaxy S22 Ultra".into(), s("OLD"), s("s22-old"), true),
                ("Galaxy S22 Ultra".into(), None, s("s22-new"), true),
            ]
        );
    }

    /// Two devices of the same name and no peer written: the peer goes to one
    /// of them only (it is the one written to the file).
    #[test]
    fn two_devices_of_one_name_never_share_a_peer() {
        let mut d = Devices::new();
        d.cfg = serde_json::from_str(
            r#"{"devices":[{"serial":"A","name":"Pixel","links":[{"output":"eDP-1","edge":"left"}]},
                           {"serial":"B","name":"Pixel","links":[{"output":"eDP-1","edge":"right"}]}]}"#,
        )
        .unwrap();
        d.usb = vec![Usb {
            serial: "C".into(),
            model: "Pixel".into(),
            name: "Pixel".into(),
            panel: None,
        }];
        d.peers = vec![peer("px", "Pixel", false)];
        let s = |n: &str| Some(n.to_string());
        assert_eq!(
            summary(&d),
            [
                ("Pixel".into(), s("A"), s("px"), true),
                ("Pixel".into(), s("B"), None, false),
                ("Pixel".into(), s("C"), None, false),
            ]
        );
    }

    /// A device in Sidecar is lume-sidecar's: on the cable and paired, it
    /// still makes no tile (it is not offered in the tray, where a drag would
    /// write it back as Universal Control), with its peer written or not.
    #[test]
    fn a_device_in_sidecar_shows_nowhere_even_on_the_cable_and_paired() {
        for file in [
            r#"{"devices":[{"serial":"SIDE","name":"Tab-S7-Lite","peer":"tab","output":"HDMI-A-1","edge":"left","mode":"sidecar"}]}"#,
            r#"{"devices":[{"serial":"SIDE","name":"Tab-S7-Lite","output":"HDMI-A-1","edge":"left","mode":"sidecar"}]}"#,
        ] {
            let mut d = Devices::new();
            d.cfg = serde_json::from_str(file).unwrap();
            d.usb = vec![Usb {
                serial: "SIDE".into(),
                model: "SM T735".into(),
                name: "Tab-S7-Lite".into(),
                panel: Some((1600, 2560)),
            }];
            d.peers = vec![
                peer("tab", "Tab-S7-Lite", true),
                peer("s22", "Galaxy S22 Ultra", false),
            ];
            let s = |n: &str| Some(n.to_string());
            assert_eq!(
                summary(&d),
                [("Galaxy S22 Ultra".into(), None, s("s22"), true)],
                "{file}"
            );
            assert_eq!(d.cfg.devices[0].mode, Mode::Sidecar);
        }
    }

    /// A device in Sidecar makes no tile, but it is listed under «Sidecar
    /// Connection» (with its written peer or matched by name); alone, it still
    /// makes the group.
    #[test]
    fn a_device_in_sidecar_is_listed_for_its_way_in() {
        for file in [
            r#"{"devices":[{"serial":"SIDE","name":"Tab-S7-Lite","peer":"tab","output":"HDMI-A-1","edge":"left","mode":"sidecar"}]}"#,
            r#"{"devices":[{"serial":"SIDE","name":"Tab-S7-Lite","output":"HDMI-A-1","edge":"left","mode":"sidecar"}]}"#,
        ] {
            let mut d = Devices::new();
            d.cfg = serde_json::from_str(file).unwrap();
            d.usb = Vec::new();
            d.peers = vec![peer("tab", "Tab-S7-Lite", true)];
            let tiles = d.tiles();
            assert!(tiles.is_empty(), "{file}");
            assert_eq!(
                d.sidecar_devices(&tiles),
                [("tab".to_string(), "Tab-S7-Lite".to_string())],
                "{file}"
            );
        }
        // With other devices: each pairing once, tiles first.
        let mut d = Devices::new();
        d.cfg = serde_json::from_str(
            r#"{"devices":[{"serial":"SIDE","name":"Tab-S7-Lite","peer":"tab","mode":"sidecar"}]}"#,
        )
        .unwrap();
        d.usb = Vec::new();
        d.peers = vec![
            peer("tab", "Tab-S7-Lite", true),
            peer("s22", "Galaxy S22 Ultra", false),
        ];
        let tiles = d.tiles();
        let ids: Vec<_> = d
            .sidecar_devices(&tiles)
            .into_iter()
            .map(|(i, _)| i)
            .collect();
        assert_eq!(ids, ["s22", "tab"]);
    }

    /// The tick reads `sidecar.json` again only when its `stat` changed: the
    /// Sidecar turned on, a choice written by lume-sidecar, turned off.
    #[test]
    fn the_tick_follows_sidecar_json() {
        let dir = std::env::temp_dir().join(format!("lume-f66-tick-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("sidecar.json");
        let mut d = Devices::new();
        d.sidecar_path = Some(path.clone());
        d.read_sidecar();
        assert_eq!(d.sidecar, sidecar::Sidecar::Off);
        assert!(!d.tick_sidecar());

        std::fs::write(&path, r#"{"width":1280}"#).unwrap();
        assert!(d.tick_sidecar());
        assert_eq!(d.sidecar, sidecar::Sidecar::On(Default::default()));
        assert!(!d.tick_sidecar());

        std::fs::write(
            &path,
            r#"{"width":1280,"transport":{"tab":{"transport":"wifi","changed_at_ms":9}}}"#,
        )
        .unwrap();
        assert!(d.tick_sidecar());
        assert_eq!(
            d.sidecar,
            sidecar::Sidecar::On([("tab".to_string(), Transport::Wifi)].into())
        );

        std::fs::write(&path, "[]").unwrap();
        assert!(d.tick_sidecar());
        assert_eq!(d.sidecar, sidecar::Sidecar::Invalid);

        std::fs::remove_file(&path).unwrap();
        assert!(d.tick_sidecar());
        assert_eq!(d.sidecar, sidecar::Sidecar::Off);
        // A choice with the Sidecar off writes nothing and says nothing more.
        let _ = d.update(Msg::Transport("tab".into(), Transport::Usb), &[]);
        assert!(!path.exists());
        assert_eq!(d.sidecar_note, None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
