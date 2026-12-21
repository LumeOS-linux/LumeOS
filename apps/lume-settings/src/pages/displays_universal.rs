//! Displays > Android Devices: where the phone and the tablet sit around the
//! screens for Universal Control (the desktop mouse and keyboard go on to the
//! device past a stretch of a screen edge), like macOS's Arrange.
//!
//! The live layout is drawn with each device as a small tile beyond its
//! stretch. A tile is dragged to any free edge and slid along it; dropped
//! back in the tray it is unlinked. Every change is checked (no edge where
//! another monitor continues, no overlap with another device), written to
//! `~/.config/lume-connect/universal.json` at once and `lumed` is told
//! (SIGHUP): a device slid along its edge keeps its session.
//!
//! Devices come from three places: the file, the USB cable (`adb devices`,
//! the only transport Universal Control drives today) and the paired Lume
//! Connect peers (`lume-devices.json`). A paired device not on the cable is
//! shown but cannot be placed until it is plugged in once (its adb serial is
//! what the file keys on).

use std::collections::HashSet;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use cosmic::Element;
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::font::Weight;
use cosmic::iced::widget::canvas::{self, Action, Canvas, Frame, Geometry, Path, Stroke};
use cosmic::iced::{Alignment, Color, Event, Length, Pixels, Point, Rectangle, Size, Task, mouse};
use cosmic::widget;
use lume_shell_core::hypr;
use lume_shell_core::universal::{self as uni, Config, Device, Edge, MIN_SPAN_PCT, Mode, Refusal};

use crate::demo::Drawn;
use crate::look::Look;
use crate::widgets::{self, card, row, slider, switch, text};

const CANVAS_H: f32 = 340.0;
const TRAY_H: f32 = 72.0;
/// Room around the screens for the tiles (sides, top and bottom).
const PAD_X: f32 = 72.0;
const PAD_Y: f32 = 50.0;
/// How near (canvas px) an edge a tile must be dropped to snap to it.
const SNAP: f32 = 70.0;
/// Stretch a device gets when first placed, in 0..1 of the edge.
const FIRST_LEN: f64 = 0.5;

/// A device on the USB cable.
#[derive(Debug, Clone, PartialEq)]
pub struct Usb {
    pub serial: String,
    pub model: String,
    /// Android's device name (Settings > About), `model` when unset.
    pub name: String,
}

/// A paired Lume Connect peer that is online.
#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    pub name: String,
    pub tablet: bool,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Found(Vec<Usb>, Vec<Peer>),
    Rescan,
    Place { serial: String, name: String, output: String, edge: Edge, start: f64, end: f64 },
    Unplace(String),
    Enabled(String, bool),
    Length(String, f32),
    LengthDone,
}

/// One tile: a device that can be (or is) placed.
#[derive(Debug, Clone, PartialEq)]
pub struct Tile {
    /// adb serial; `None`: paired but never seen on the cable.
    serial: Option<String>,
    name: String,
    tablet: bool,
    paired: bool,
    on_cable: bool,
    /// `(output, edge, start, end)` with start/end in 0..1.
    at: Option<(String, Edge, f64, f64)>,
    enabled: bool,
}

pub struct Devices {
    cfg: Config,
    usb: Vec<Usb>,
    peers: Vec<Peer>,
    scanning: bool,
    /// What the last change did (`true`: refused or failed).
    note: Option<(bool, String)>,
    /// A stretch length being dragged on a slider: `(serial, % of the edge)`.
    length: Option<(String, f32)>,
    /// `universal.json` could not be read: nothing is written over it.
    unreadable: Option<String>,
}

/// A device's name in a message: its serial when it has none.
fn shown(d: &Device) -> &str {
    if d.name.trim().is_empty() { &d.serial } else { &d.name }
}

fn same_name(a: &str, b: &str) -> bool {
    let n = |s: &str| s.trim().to_lowercase().replace(['_', ' '], "-");
    !a.trim().is_empty() && n(a) == n(b)
}

fn adb() -> PathBuf {
    std::env::var_os("LUME_ADB").map(PathBuf::from).unwrap_or_else(|| "adb".into())
}

/// `adb devices -l`, USB transports only, with each device's name. Read
/// only: nothing is changed on a device.
fn scan_usb() -> Vec<Usb> {
    let Ok(out) = Command::new(adb()).args(["devices", "-l"]).stdin(Stdio::null()).stderr(Stdio::null()).output() else {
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
        let name = Command::new("timeout")
            .args(["3"])
            .arg(adb())
            .args(["-s", serial, "shell", "settings", "get", "global", "device_name"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|n| !n.is_empty() && n != "null")
            .unwrap_or_else(|| model.clone());
        found.push(Usb { serial: serial.into(), model, name });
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
            let name = p.get("name").and_then(|s| s.as_str()).filter(|s| !s.is_empty())?;
            let role = p.get("role").and_then(|s| s.as_str()).unwrap_or("");
            let id = p.get("device_id").and_then(|s| s.as_str()).unwrap_or("");
            let tablet = [role, id, name].iter().any(|s| s.to_lowercase().contains("tab"));
            Some(Peer { name: name.into(), tablet })
        })
        .collect()
}

impl Devices {
    pub fn new() -> Self {
        let mut d = Self {
            cfg: Config::default(),
            usb: Vec::new(),
            peers: Vec::new(),
            scanning: false,
            note: None,
            length: None,
            unreadable: None,
        };
        d.reload();
        d
    }

    /// Reads the file again. Unreadable: what was shown stays, writing stops,
    /// and the note says why (a click must not wipe a file it cannot read).
    fn reload(&mut self) {
        let path = uni::default_path();
        match Config::load(&path) {
            Ok(cfg) => {
                self.cfg = cfg;
                if self.unreadable.take().is_some() {
                    self.note = None;
                }
            }
            Err(e) => {
                let why = format!("Could not read {}: {e}. Fix or remove it; nothing is saved meanwhile.", path.display());
                self.note = Some((true, why.clone()));
                self.unreadable = Some(why);
            }
        }
    }

    /// Re-reads the file and looks for devices (off the UI thread).
    pub fn scan(&mut self) -> Task<Msg> {
        self.reload();
        if self.scanning {
            return Task::none();
        }
        self.scanning = true;
        Task::future(async {
            let (usb, peers) = tokio::task::spawn_blocking(|| (scan_usb(), read_peers())).await.unwrap_or_default();
            Msg::Found(usb, peers)
        })
    }

    pub fn tiles(&self) -> Vec<Tile> {
        let mut tiles = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        let peer_of = |names: &[&str]| self.peers.iter().find(|p| names.iter().any(|n| same_name(&p.name, n)));
        for d in &self.cfg.devices {
            // Sidecar (the device as a screen) is lume-sidecar's.
            if d.mode == Mode::Sidecar || !seen.insert(d.serial.as_str()) {
                continue;
            }
            let usb = self.usb.iter().find(|u| u.serial == d.serial);
            let mut names = vec![d.name.as_str()];
            if let Some(u) = usb {
                names.extend([u.name.as_str(), u.model.as_str()]);
            }
            let peer = peer_of(&names);
            let name = peer
                .map(|p| p.name.clone())
                .or_else(|| (!d.name.is_empty()).then(|| d.name.clone()))
                .or_else(|| usb.map(|u| u.name.clone()))
                .unwrap_or_else(|| d.serial.clone());
            let tablet = peer.is_some_and(|p| p.tablet) || name.to_lowercase().contains("tab");
            tiles.push(Tile {
                serial: Some(d.serial.clone()),
                name,
                tablet,
                paired: peer.is_some(),
                on_cable: usb.is_some(),
                at: d.links.first().and_then(|l| l.edge().zip(l.stretch()).map(|(e, (a, b))| (l.output.clone(), e, a, b))),
                enabled: d.mode == Mode::Universal,
            });
        }
        for u in &self.usb {
            if !seen.insert(u.serial.as_str()) {
                continue;
            }
            let peer = peer_of(&[u.name.as_str(), u.model.as_str()]);
            let name = peer.map(|p| p.name.clone()).unwrap_or_else(|| u.name.clone());
            tiles.push(Tile {
                serial: Some(u.serial.clone()),
                tablet: peer.is_some_and(|p| p.tablet) || name.to_lowercase().contains("tab"),
                name,
                paired: peer.is_some(),
                on_cable: true,
                at: None,
                enabled: true,
            });
        }
        for p in &self.peers {
            if tiles.iter().any(|t| same_name(&t.name, &p.name)) {
                continue;
            }
            tiles.push(Tile {
                serial: None,
                name: p.name.clone(),
                tablet: p.tablet,
                paired: true,
                on_cable: false,
                at: None,
                enabled: false,
            });
        }
        tiles
    }

    /// Checks, writes and tells `lumed`. A refused change writes nothing.
    fn commit(&mut self, next: Config, what: &str, serial: &str, monitors: &[hypr::Monitor]) {
        if let Some(why) = &self.unreadable {
            self.note = Some((true, why.clone()));
            return;
        }
        // Turning a device off claims nothing: always allowed, even when its
        // display is gone or now continues into another one.
        if let Some(d) = next.devices.iter().find(|d| d.serial == serial)
            && d.mode == Mode::Universal
            && let Err(why) = uni::check(&next, d, monitors)
        {
            let why = match why {
                Refusal::BadStretch => format!("The stretch must be at least {MIN_SPAN_PCT:.0} % of the edge."),
                Refusal::SharedEdge => "Another display continues there: the pointer goes on to it.".into(),
                Refusal::Taken(other) => {
                    let name = next.devices.iter().find(|d| d.serial == other).map_or(other.clone(), |d| shown(d).into());
                    format!("{name} already has part of that stretch.")
                }
                Refusal::NoOutput => "That display is not connected.".into(),
                Refusal::TooMany => format!("At most {} stretches cross, of all the devices together.", uni::MAX_LINKS),
                Refusal::SameSide => "That side of the device already has an area.".into(),
            };
            self.note = Some((true, why));
            return;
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
                let told = uni::reload_lumed();
                self.note = Some((
                    false,
                    if told { format!("{what} Applied.") } else { format!("{what} Saved; Lume Connect (lumed) is not running.") },
                ));
            }
            Err(e) => self.note = Some((true, format!("Could not save {}: {e}", path.display()))),
        }
    }

    pub fn update(&mut self, msg: Msg, monitors: &[hypr::Monitor]) -> Task<Msg> {
        match msg {
            Msg::Found(usb, peers) => {
                self.scanning = false;
                self.usb = usb;
                self.peers = peers;
            }
            Msg::Rescan => return self.scan(),
            Msg::Place { serial, name, output, edge, start, end } => {
                let mut next = self.cfg.clone();
                // On the file's grid, inside the free room the ghost showed.
                let free = uni::free_parts(&self.cfg, monitors, &output, edge, &serial, Some(0));
                let Some((start, end)) = uni::stretch_pct(&free, (start, end)) else {
                    self.note = Some((true, "No free room there.".into()));
                    return Task::none();
                };
                match next.devices.iter_mut().find(|d| d.serial == serial) {
                    Some(d) => {
                        d.place(0, &output, edge, start, end);
                        d.mode = Mode::Universal;
                        if d.name.is_empty() {
                            d.name = name.clone();
                        }
                    }
                    None => next.devices.push(Device::new(&serial, &name, &output, edge, start, end)),
                }
                self.commit(next, &format!("{name}: {output}, {} edge.", edge.name()), &serial, monitors);
            }
            Msg::Unplace(serial) => {
                let mut next = self.cfg.clone();
                next.devices.retain(|d| d.serial != serial);
                self.commit(next, "Device removed from the arrangement.", &serial, monitors);
            }
            Msg::Enabled(serial, on) => {
                let mut next = self.cfg.clone();
                if let Some(d) = next.devices.iter_mut().find(|d| d.serial == serial) {
                    d.mode = if on { Mode::Universal } else { Mode::Off };
                    let what = if on { "Universal Control on." } else { "Universal Control off." };
                    let what = format!("{}: {what}", shown(d));
                    self.commit(next, &what, &serial, monitors);
                }
            }
            Msg::Length(serial, pct) => self.length = Some((serial, pct)),
            Msg::LengthDone => {
                let Some((serial, pct)) = self.length.take() else {
                    return Task::none();
                };
                let mut next = self.cfg.clone();
                let Some(d) = next.devices.iter_mut().find(|d| d.serial == serial) else {
                    return Task::none();
                };
                let Some(l) = d.links.first() else {
                    return Task::none();
                };
                let (Some(edge), Some((a, b))) = (l.edge(), l.stretch()) else {
                    return Task::none();
                };
                let output = l.output.clone();
                let free = uni::free_parts(&self.cfg, monitors, &output, edge, &serial, Some(0));
                let Some((a, b)) = fit(&free, (a + b) / 2.0, f64::from(pct) / 100.0) else {
                    return Task::none();
                };
                let Some((a, b)) = uni::stretch_pct(&free, (a, b)) else {
                    return Task::none();
                };
                d.place(0, &output, edge, a, b);
                let what = format!("{}: stretch {:.0} % of the edge.", shown(d), b - a);
                self.commit(next, &what, &serial, monitors);
            }
        }
        Task::none()
    }

    pub fn view<'a, M: Clone + 'static>(
        &'a self,
        monitors: &'a [hypr::Monitor],
        look: &'a Look,
        wrap: fn(Msg) -> M,
    ) -> Vec<Element<'a, M>> {
        let tiles = self.tiles();
        let arrange: Element<'a, Msg> = Canvas::new(Arrange {
            monitors: monitors.to_vec(),
            cfg: self.cfg.clone(),
            tiles: tiles.clone(),
            colors: Colors::of(look),
        })
        .width(Length::Fill)
        .height(Length::Fixed(CANVAS_H))
        .into();
        let header = widget::column::with_children(vec![
            text::<Msg>("Universal Control", 13.5, look.fg, Weight::Semibold).into(),
            text::<Msg>(
                "Drag a device to any free edge and slide it along: the pointer crosses to it there. Drop it back below to unlink it.",
                11.5,
                look.fg_subtle,
                Weight::Normal,
            )
            .into(),
        ])
        .spacing(2);
        let top = widgets::card_flush(
            widget::column::with_children(vec![
                widget::container(header).padding([12, 14, 10, 14]).into(),
                widget::container(arrange).padding([0, 10, 10, 10]).into(),
            ]),
            look,
        );

        let mut rows: Vec<Element<'a, Msg>> = Vec::new();
        for t in tiles {
            let mut sub = Vec::new();
            sub.push(if t.paired { "Paired" } else { "Not paired with Lume Connect" }.to_string());
            sub.push(if t.on_cable { "USB".into() } else { "not on the USB cable".to_string() });
            match &t.at {
                Some((out, edge, a, b)) => sub.push(format!("{out}, {} edge, {:.0}–{:.0} %", edge.name(), a * 100.0, b * 100.0)),
                None => sub.push("not placed".into()),
            }
            let subtitle = sub.join(" · ");
            let Some(serial) = t.serial.clone() else {
                rows.push(row(
                    t.name.clone(),
                    Some(format!("{subtitle}. Plug it in by USB once to place it.").into()),
                    widget::Space::new().width(Length::Shrink),
                    look,
                ));
                continue;
            };
            if t.at.is_none() {
                rows.push(row(t.name.clone(), Some(subtitle.into()), widget::Space::new().width(Length::Shrink), look));
                continue;
            }
            let s = serial.clone();
            rows.push(row(t.name.clone(), Some(subtitle.into()), switch(t.enabled, move |on| Msg::Enabled(s.clone(), on), look), look));
            if t.enabled
                && let Some((_, _, a, b)) = &t.at
            {
                let pct = match &self.length {
                    Some((s, p)) if *s == serial => *p,
                    _ => ((b - a) * 100.0) as f32,
                };
                let s = serial.clone();
                rows.push(widgets::slider_row(
                    "Stretch of the edge",
                    Some("How much of the edge crosses to this device".into()),
                    format!("{pct:.0} %"),
                    slider(MIN_SPAN_PCT as f32..=100.0, pct, 1.0, move |v| Msg::Length(s.clone(), v), Some(Msg::LengthDone), look),
                    0.0,
                    look,
                ));
            }
        }
        if rows.is_empty() {
            rows.push(row(
                "No Android device found",
                Some("Plug the phone or the tablet in by USB (with USB debugging on) or pair it in Connected Devices.".into()),
                widget::Space::new().width(Length::Shrink),
                look,
            ));
        }
        if let Some((bad, note)) = &self.note {
            let c = if *bad { Color::from_rgb8(0xDC, 0x26, 0x26) } else { look.fg_subtle };
            rows.push(text::<Msg>(note.clone(), 11.5, c, Weight::Normal).into());
        }
        let rescan = widgets::small_button(if self.scanning { "Looking…" } else { "Look for Devices" }, (!self.scanning).then_some(Msg::Rescan), look);
        let actions: Element<'a, Msg> = widget::row::with_children(vec![rescan, widget::Space::new().width(Length::Fill).into()])
            .align_y(Alignment::Center)
            .into();

        vec![
            Element::from(top).map(wrap),
            widgets::group("DEVICES", card(rows, look), look).map(wrap),
            actions.map(wrap),
        ]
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
            let d = |s: &&(f64, f64)| if want < s.0 { s.0 - want } else if want > s.1 { want - s.1 } else { 0.0 };
            d(p).total_cmp(&d(q))
        })?;
    uni::place(free, want, (room.1 - room.0).min(len))
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Colors {
    dark: bool,
    accent: Color,
    fg: Color,
    fg_subtle: Color,
    card_bg: Color,
    card_edge: Color,
    content_bg: Color,
}

impl Colors {
    fn of(look: &Look) -> Self {
        Self {
            dark: look.dark,
            accent: look.accent,
            fg: look.fg,
            fg_subtle: look.fg_subtle,
            card_bg: look.card_bg,
            card_edge: look.card_edge,
            content_bg: look.content_bg,
        }
    }
}

#[derive(Clone, PartialEq)]
struct Arrange {
    monitors: Vec<hypr::Monitor>,
    cfg: Config,
    tiles: Vec<Tile>,
    colors: Colors,
}

/// A tile on the move: which, where the pointer holds it, and where it would land.
#[derive(Clone, PartialEq)]
struct Held {
    /// By serial: a scan may change the tiles while one is in hand.
    serial: String,
    grab: (f32, f32),
    at: Point,
    target: Option<(String, Edge, f64, f64)>,
}

#[derive(Default)]
struct ArrangeState {
    held: Option<Held>,
    drawn: Drawn<(Arrange, Option<Held>)>,
}

/// Size of a tile (canvas px): a tablet lies flat, a phone stands.
fn tile_size(t: &Tile) -> Size {
    if t.tablet { Size::new(50.0, 34.0) } else { Size::new(24.0, 42.0) }
}

fn rounded(r: Rectangle, radius: f32) -> Path {
    Path::rounded_rectangle(r.position(), Size::new(r.width.max(0.5), r.height.max(0.5)), radius.into())
}

impl Arrange {
    fn tray_h(&self) -> f32 {
        TRAY_H
    }

    /// The screens in canvas px, above the tray.
    fn rects(&self, size: Size) -> Vec<(&hypr::Monitor, Rectangle)> {
        if self.monitors.is_empty() {
            return Vec::new();
        }
        let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
        for m in &self.monitors {
            let (w, h) = m.logical_size();
            x0 = x0.min(m.x as f32);
            y0 = y0.min(m.y as f32);
            x1 = x1.max(m.x as f32 + w);
            y1 = y1.max(m.y as f32 + h);
        }
        let avail = Size::new((size.width - 2.0 * PAD_X).max(40.0), (size.height - self.tray_h() - 2.0 * PAD_Y).max(40.0));
        let scale = (avail.width / (x1 - x0).max(1.0)).min(avail.height / (y1 - y0).max(1.0));
        let ox = (size.width - (x1 - x0) * scale) / 2.0;
        let oy = PAD_Y + (avail.height - (y1 - y0) * scale) / 2.0;
        self.monitors
            .iter()
            .map(|m| {
                let (w, h) = m.logical_size();
                let r = Rectangle::new(
                    Point::new(ox + (m.x as f32 - x0) * scale, oy + (m.y as f32 - y0) * scale),
                    Size::new(w * scale, h * scale),
                );
                (m, r)
            })
            .collect()
    }

    fn rect_of(&self, size: Size, output: &str) -> Option<Rectangle> {
        self.rects(size).into_iter().find(|(m, _)| m.name == output).map(|(_, r)| r)
    }

    /// The stretch as a line on the screen's edge: `(from, to)`.
    fn stretch_line(r: Rectangle, edge: Edge, a: f64, b: f64) -> (Point, Point) {
        let (a, b) = (a as f32, b as f32);
        match edge {
            Edge::Right => (Point::new(r.x + r.width, r.y + a * r.height), Point::new(r.x + r.width, r.y + b * r.height)),
            Edge::Left => (Point::new(r.x, r.y + a * r.height), Point::new(r.x, r.y + b * r.height)),
            Edge::Top => (Point::new(r.x + a * r.width, r.y), Point::new(r.x + b * r.width, r.y)),
            Edge::Bottom => (Point::new(r.x + a * r.width, r.y + r.height), Point::new(r.x + b * r.width, r.y + r.height)),
        }
    }

    /// Where a placed tile sits: just outside the middle of its stretch.
    fn placed_rect(r: Rectangle, edge: Edge, a: f64, b: f64, ts: Size) -> Rectangle {
        let (p, q) = Self::stretch_line(r, edge, a, b);
        let mid = Point::new((p.x + q.x) / 2.0, (p.y + q.y) / 2.0);
        let gap = 8.0;
        let pos = match edge {
            Edge::Right => Point::new(mid.x + gap, mid.y - ts.height / 2.0),
            Edge::Left => Point::new(mid.x - gap - ts.width, mid.y - ts.height / 2.0),
            Edge::Top => Point::new(mid.x - ts.width / 2.0, mid.y - gap - ts.height),
            Edge::Bottom => Point::new(mid.x - ts.width / 2.0, mid.y + gap),
        };
        Rectangle::new(pos, ts)
    }

    fn tray(&self, size: Size) -> Rectangle {
        Rectangle::new(Point::new(0.0, size.height - self.tray_h()), Size::new(size.width, self.tray_h()))
    }

    /// Every tile's rectangle (unplaced ones in the tray).
    fn tile_rects(&self, size: Size) -> Vec<Rectangle> {
        let tray = self.tray(size);
        let mut x = 56.0;
        self.tiles
            .iter()
            .map(|t| {
                let ts = tile_size(t);
                if let Some((out, edge, a, b)) = &t.at
                    && let Some(r) = self.rect_of(size, out)
                {
                    return Self::placed_rect(r, *edge, *a, *b, ts);
                }
                let r = Rectangle::new(Point::new(x - ts.width / 2.0, tray.y + 6.0 + (42.0 - ts.height) / 2.0), ts);
                x += 120.0;
                r
            })
            .collect()
    }

    fn tile(&self, serial: &str) -> Option<&Tile> {
        self.tiles.iter().find(|t| t.serial.as_deref() == Some(serial))
    }

    fn hit(&self, size: Size, p: Point) -> Option<usize> {
        let rects = self.tile_rects(size);
        (0..self.tiles.len()).rev().find(|&i| self.tiles[i].serial.is_some() && rects[i].expand(4.0).contains(p))
    }

    /// The free stretch a tile held at `p` would land on, if near an edge.
    fn snap(&self, size: Size, tile: &Tile, p: Point) -> Option<(String, Edge, f64, f64)> {
        let serial = tile.serial.as_deref()?;
        let len = tile.at.as_ref().map_or(FIRST_LEN, |(_, _, a, b)| b - a);
        let mut near: Vec<(f32, String, Edge, f64)> = Vec::new();
        for (m, r) in self.rects(size) {
            for edge in Edge::ALL {
                let (a, b) = Self::stretch_line(r, edge, 0.0, 1.0);
                // Distance to the edge segment, and only from its outside
                // (or a little inside: the pointer may overshoot).
                let (along, out) = match edge {
                    Edge::Right => ((p.y - a.y) / (b.y - a.y).max(1.0), p.x - a.x),
                    Edge::Left => ((p.y - a.y) / (b.y - a.y).max(1.0), a.x - p.x),
                    Edge::Top => ((p.x - a.x) / (b.x - a.x).max(1.0), a.y - p.y),
                    Edge::Bottom => ((p.x - a.x) / (b.x - a.x).max(1.0), p.y - a.y),
                };
                if out < -12.0 {
                    continue;
                }
                let clamped = along.clamp(0.0, 1.0);
                let len_px = if edge.is_vertical() { r.height } else { r.width };
                let off = (along - clamped).abs() * len_px;
                let d = (out.max(0.0).powi(2) + off.powi(2)).sqrt();
                if d <= SNAP {
                    near.push((d, m.name.clone(), edge, f64::from(clamped)));
                }
            }
        }
        // The nearest edge that has room: a full or shared one next to it
        // does not hide a free one just as close.
        near.sort_by(|p, q| p.0.total_cmp(&q.0));
        near.into_iter().find_map(|(_, output, edge, want)| {
            let free = uni::free_parts(&self.cfg, &self.monitors, &output, edge, serial, Some(0));
            let (a, b) = fit(&free, want, len)?;
            Some((output, edge, a, b))
        })
    }
}

impl canvas::Program<Msg, cosmic::Theme, cosmic::Renderer> for Arrange {
    type State = ArrangeState;

    fn update(&self, state: &mut ArrangeState, event: &Event, bounds: Rectangle, cursor: mouse::Cursor) -> Option<Action<Msg>> {
        let size = bounds.size();
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let p = cursor.position_in(bounds)?;
                let i = self.hit(size, p)?;
                let r = self.tile_rects(size)[i];
                let t = &self.tiles[i];
                state.held = Some(Held { serial: t.serial.clone()?, grab: (p.x - r.x, p.y - r.y), at: p, target: t.at.clone() });
                Some(Action::request_redraw().and_capture())
            }
            Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let held = state.held.as_mut()?;
                let pos = cursor.position()?;
                held.at = Point::new(pos.x - bounds.x, pos.y - bounds.y);
                let Some(t) = self.tile(&held.serial) else {
                    // Gone meanwhile (unplugged, the file changed): let go.
                    state.held = None;
                    return Some(Action::request_redraw());
                };
                let ts = tile_size(t);
                let centre = Point::new(held.at.x - held.grab.0 + ts.width / 2.0, held.at.y - held.grab.1 + ts.height / 2.0);
                held.target = self.snap(size, t, centre);
                Some(Action::request_redraw().and_capture())
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let held = state.held.take()?;
                let Some(t) = self.tile(&held.serial) else {
                    return Some(Action::request_redraw());
                };
                let serial = held.serial;
                let msg = match held.target {
                    Some((output, edge, start, end)) => {
                        if t.at.as_ref() == Some(&(output.clone(), edge, start, end)) {
                            return Some(Action::request_redraw());
                        }
                        Msg::Place { serial, name: t.name.clone(), output, edge, start, end }
                    }
                    None if t.at.is_some() && self.tray(size).contains(held.at) => Msg::Unplace(serial),
                    None => return Some(Action::request_redraw()),
                };
                Some(Action::publish(msg).and_capture())
            }
            _ => None,
        }
    }

    fn mouse_interaction(&self, state: &ArrangeState, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Interaction {
        if state.held.is_some() {
            return mouse::Interaction::Grabbing;
        }
        match cursor.position_in(bounds) {
            Some(p) if self.hit(bounds.size(), p).is_some() => mouse::Interaction::Grab,
            _ => mouse::Interaction::default(),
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
        let held = state.held.clone();
        vec![state.drawn.draw(renderer, bounds.size(), (self.clone(), held.clone()), |frame| self.paint(frame, bounds.size(), held.as_ref()))]
    }
}

impl Arrange {
    fn label(frame: &mut Frame<cosmic::Renderer>, s: &str, at: Point, px: f32, color: Color, weight: Weight, align: Horizontal) {
        frame.fill_text(canvas::Text {
            content: s.to_string(),
            position: at,
            color,
            size: Pixels(px),
            font: widgets::font(weight),
            align_x: align.into(),
            align_y: Vertical::Center,
            ..canvas::Text::default()
        });
    }

    fn paint(&self, frame: &mut Frame<cosmic::Renderer>, size: Size, held: Option<&Held>) {
        let c = self.colors;
        let panel = Rectangle::new(Point::ORIGIN, size);
        frame.fill(&rounded(panel, 10.0), c.content_bg);
        let rects = self.rects(size);
        if rects.is_empty() {
            Self::label(frame, "Waiting for the display layout…", Point::new(size.width / 2.0, size.height / 2.0), 12.0, c.fg_subtle, Weight::Medium, Horizontal::Center);
            return;
        }
        // The screens.
        for (m, r) in &rects {
            let fill = if c.dark { Color::from_rgba8(59, 130, 246, 0.14) } else { Color::from_rgba8(30, 58, 138, 0.09) };
            frame.fill(&rounded(*r, 8.0), fill);
            frame.stroke(&rounded(*r, 8.0), Stroke::default().with_color(c.card_edge).with_width(1.2));
            Self::label(frame, &m.name, r.center(), 12.0, c.fg, Weight::Semibold, Horizontal::Center);
        }
        // The stretches of the placed devices (the one in hand is drawn at its target).
        for t in &self.tiles {
            if held.is_some_and(|h| t.serial.as_deref() == Some(h.serial.as_str())) {
                continue;
            }
            if let Some((out, edge, a, b)) = &t.at
                && let Some(r) = self.rect_of(size, out)
            {
                let (p, q) = Self::stretch_line(r, *edge, *a, *b);
                let col = if t.enabled { c.accent } else { c.fg_subtle };
                frame.stroke(&Path::line(p, q), Stroke::default().with_color(col).with_width(4.0));
            }
        }
        if let Some(h) = held
            && let Some((out, edge, a, b)) = &h.target
            && let Some(r) = self.rect_of(size, out)
        {
            let (p, q) = Self::stretch_line(r, *edge, *a, *b);
            frame.stroke(&Path::line(p, q), Stroke::default().with_color(Color { a: 0.6, ..c.accent }).with_width(6.0));
        }
        // The tray.
        let tray = self.tray(size);
        let well = Rectangle::new(Point::new(tray.x + 6.0, tray.y), Size::new(tray.width - 12.0, tray.height - 6.0));
        frame.fill(&rounded(well, 8.0), Color { a: if c.dark { 0.35 } else { 0.7 }, ..c.card_bg });
        frame.stroke(&rounded(well, 8.0), Stroke::default().with_color(c.card_edge).with_width(1.0));
        if self.tiles.iter().all(|t| t.at.is_some()) {
            let msg = if self.tiles.is_empty() { "No Android device yet" } else { "Drop a device here to unlink it" };
            Self::label(frame, msg, tray.center(), 11.0, c.fg_subtle, Weight::Normal, Horizontal::Center);
        }
        // The tiles.
        let rects = self.tile_rects(size);
        for (i, t) in self.tiles.iter().enumerate() {
            let mut r = rects[i];
            let in_hand = held.is_some_and(|h| t.serial.as_deref() == Some(h.serial.as_str()));
            if let Some(h) = held.filter(|_| in_hand) {
                r = Rectangle::new(Point::new(h.at.x - h.grab.0, h.at.y - h.grab.1), r.size());
            }
            let live = t.serial.is_some() && t.enabled;
            let (fill, edge_c) = if in_hand {
                (c.accent, c.accent)
            } else if live {
                (c.card_bg, c.accent)
            } else {
                (Color { a: 0.5, ..c.card_bg }, c.fg_subtle)
            };
            frame.fill(&rounded(r, 5.0), fill);
            frame.stroke(&rounded(r, 5.0), Stroke::default().with_color(edge_c).with_width(1.4));
            // The screen of the device.
            let inset = Rectangle::new(Point::new(r.x + 3.0, r.y + 3.0), Size::new(r.width - 6.0, r.height - 6.0));
            frame.fill(&rounded(inset, 3.0), Color { a: if in_hand { 0.35 } else { 0.16 }, ..if in_hand { Color::WHITE } else { c.fg } });
            let name_c = if t.serial.is_some() { c.fg } else { c.fg_subtle };
            let short: String = t.name.chars().take(18).collect();
            Self::label(frame, &short, Point::new(r.x + r.width / 2.0, r.y + r.height + 8.0), 9.5, name_c, Weight::Medium, Horizontal::Center);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shorter_stretch_when_the_room_is_short() {
        let free = [(0.6, 1.0)];
        assert_eq!(fit(&free, 0.8, 0.3), Some((0.65, 0.95)));
        let p = fit(&free, 0.1, 0.5).unwrap();
        assert!((p.0 - 0.6).abs() < 1e-9 && (p.1 - 1.0).abs() < 1e-9, "{p:?}");
        assert_eq!(fit(&[], 0.5, 0.5), None);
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

    /// One test (the file is one): off always goes through, an unreadable
    /// file is never written over, and the ghost's stretch is what is saved.
    #[test]
    fn the_file_is_written_only_when_it_should() {
        let _turn = crate::harness::UNIVERSAL_FILE.lock().unwrap_or_else(|e| e.into_inner());
        let dir = crate::harness::sandbox().join("lume-connect");
        let _ = std::fs::create_dir_all(&dir);
        let path = uni::default_path();
        assert!(path.starts_with(&dir), "{}", path.display());
        let ms = gr08();
        // On a display that is gone: turning it off still saves.
        std::fs::write(&path, r#"{"devices":[{"serial":"GONE","name":"","output":"DP-9","edge":"right"}]}"#).unwrap();
        let mut d = Devices::new();
        let _ = d.update(Msg::Enabled("GONE".into(), false), &ms);
        assert_eq!(Config::load(&path).unwrap().devices[0].mode, Mode::Off, "{:?}", d.note);
        // Turning it on is checked, and the message names it by its serial.
        let _ = d.update(Msg::Enabled("GONE".into(), true), &ms);
        assert_eq!(d.note.as_ref().map(|n| n.0), Some(true));
        assert_eq!(Config::load(&path).unwrap().devices[0].mode, Mode::Off);
        // Unreadable: nothing is written over it, and the note says so.
        std::fs::write(&path, "{ not json").unwrap();
        d.reload();
        let _ = d.update(Msg::Enabled("GONE".into(), true), &ms);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ not json");
        assert!(d.note.as_ref().is_some_and(|n| n.0 && n.1.contains("Could not read")), "{:?}", d.note);
        // Readable again: writing comes back.
        std::fs::write(&path, r#"{"devices":[]}"#).unwrap();
        d.reload();
        assert!(d.unreadable.is_none());
        // The free room left of HDMI-A-1 starts at 1240/1440: the ghost's
        // exact stretch is saved on the grid, inside it.
        let free = uni::free_parts(&d.cfg, &ms, "HDMI-A-1", Edge::Left, "S22", Some(0));
        let (a, b) = fit(&free, 0.95, 0.5).unwrap();
        let _ = d.update(
            Msg::Place {
                serial: "S22".into(),
                name: "S22".into(),
                output: "HDMI-A-1".into(),
                edge: Edge::Left,
                start: a,
                end: b,
            },
            &ms,
        );
        let saved = Config::load(&path).unwrap();
        assert_eq!((saved.devices[0].links[0].start, saved.devices[0].links[0].end), (86.2, 100.0), "{:?}", d.note);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn names_match_across_adb_and_lume_connect() {
        assert!(same_name("SM_T735", "sm-t735"));
        assert!(same_name("Galaxy S22 Ultra", "galaxy s22 ultra"));
        assert!(!same_name("", ""));
        assert!(!same_name("Tab-S7-Lite", "Galaxy S22 Ultra"));
    }

    #[test]
    fn tiles_join_the_file_the_cable_and_the_peers() {
        let mut d = Devices::new();
        d.cfg = serde_json::from_str(
            r#"{"devices":[{"serial":"RX2W","name":"","output":"HDMI-A-1","edge":"right","end":60},
                           {"serial":"SIDE","output":"HDMI-A-1","edge":"left","mode":"sidecar"}]}"#,
        )
        .unwrap();
        d.usb = vec![
            Usb { serial: "RX2W".into(), model: "SM T225".into(), name: "Tab-S7-Lite".into() },
            Usb { serial: "R5CT".into(), model: "SM S908E".into(), name: "Galaxy S22 Ultra".into() },
        ];
        d.peers = vec![
            Peer { name: "Tab-S7-Lite".into(), tablet: true },
            Peer { name: "Galaxy S22 Ultra".into(), tablet: false },
            Peer { name: "Pixel".into(), tablet: false },
        ];
        let tiles = d.tiles();
        let names: Vec<_> = tiles.iter().map(|t| (t.name.as_str(), t.serial.as_deref(), t.paired, t.at.is_some())).collect();
        assert_eq!(
            names,
            [
                ("Tab-S7-Lite", Some("RX2W"), true, true),
                ("Galaxy S22 Ultra", Some("R5CT"), true, false),
                ("Pixel", None, true, false),
            ]
        );
        assert!(tiles[0].tablet && !tiles[1].tablet);
        assert_eq!(tiles[0].at, Some(("HDMI-A-1".into(), Edge::Right, 0.0, 0.6)));
    }
}
