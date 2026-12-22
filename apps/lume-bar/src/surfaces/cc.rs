// SPDX-License-Identifier: GPL-3.0-or-later
//! The Control Center (`ControlCenter.qml`, `CcCard.qml`, `CcGroupCard.qml`,
//! and `AudioView.qml`): the 4-column free-layout toggle tile grid, the Display
//! brightness and Sound volume group cards, Edit Controls mode (live drag
//! reorder, 1 <-> 2 column resize, "−" removal badges, "Add Controls" chip
//! shelf, and off-thread `settings.json` persistence), and the Audio outputs
//! sub-view.
//!
//! Layout and sizing match the live `ControlCenter.qml` (340 px wide there,
//! 364 here since 21/12 for the tiles' titles to fit; 15 px side margins,
//! four 76 px columns with 10 px column gaps and 20 px row gaps,
//! 54 px tall pills/circles, 26 px radius Display and Sound slider plates,
//! 375 px tall Audio sub-view). All service state comes from `shared.sv`;
//! `settings.json` layout keys (`cc_tile_order`, `cc_hidden_tiles`,
//! `cc_added_tiles`, `cc_tile_pos`, `cc_tile_spans`, `theme_toggle_cmd`) and `brightness::outputs`
//! are read only on open, with zero polling at rest. While open, the in-memory
//! layout is the source of truth and every Edit Controls mutation persists
//! asynchronously off the UI thread through `lume_settings_core::store::Store`.
//!
//! Keyboard focus is requested (`OnDemand`, via `cx.keyboard`) only while a
//! sub-view is shown, matching `ControlCenter.qml`'s `keyboardFocus` rule.
//! Animation frames (`window::frames`) run only while non-dragged tiles slide
//! to new slots during a drag (`lume_ui::anim::QUICK`), never at rest.
//! The live QML removed the old header/action row (battery / settings / lock /
//! power, `ControlCenter.qml` line 744) by user request, leaving only unused
//! signals and `lockProc`; none is drawn here for parity with the live QML.
//! Likewise `ControlCenter.qml` hides the Sound slider's chevron (`showChevron:
//! false`, line 935); `AudioView` is still ported and reachable via
//! `lume-bar msg cc audio` without adding an extra chevron that would break
//! main-view parity.
//!
//! Not ported, on purpose: the "brightness" sub-view (`BrightnessView.qml`).
//! The QML had no way in since 2026-10-17 (no chevron, by the owner's
//! choice); its per-display controls are the bar's Display card.
//!
//! Not ported yet:
//! - The "bluelight" sub-view (`BlueLightView.qml`).
//! - Do Not Disturb while the QML runs the notifications: `shell.qml` only
//!   exposes `settings dnd(bool)`, no state to show or toggle from, so the
//!   tile does nothing until the `notifications` piece is Rust's.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{pin, stack};
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Length, Padding, Point, Subscription, Vector, event, keyboard, mouse,
};
use cosmic::widget::{self, container, mouse_area, text};
use lume_settings_core::store::{self, Store};
use lume_shell_core::monitors::lume_wm;
use lume_shell_core::{airplane, audio, bluelight, bluetooth, brightness, caffeine, cast, hypr, media, notifications, power};
use lume_ui::{anim, palette};
use lume_ui::shell::{fast_wheel, slider as shell_slider};

use super::kit;
use super::{Cx, Placement, Screen, Shared, Surface, run};
use crate::{F7_SCALE, Look};

/// Card width (`ControlCenter.qml`: `ccW`, 340): 364 since 21/12, so that the
/// wide tiles' titles fit with room to spare (`cc_folga`, approved): «Modo de
/// Energia» in 11 bold is ~92 of the 94 a title has.
const CC_W: f32 = 364.0;
/// Outer padding of `mainCol` (`ControlCenter.qml`: `ccSideMargin` / margins).
const CC_MARGIN: f32 = 15.0;
/// Horizontal gap between tile columns (`ControlCenter.qml`: `tileGap`).
const TILE_GAP: f32 = 10.0;
/// Vertical gap between tile rows and between main sections (`ControlCenter.qml`: `tileRowGap`).
const TILE_ROW_GAP: f32 = 20.0;
/// Number of columns in the tile grid.
const GRID_COLS: usize = 4;
/// Inner width of the 4-column tile grid: `364 - 15 * 2 = 334`.
const GRID_W: f32 = CC_W - CC_MARGIN * 2.0;
/// Width of one grid column: `(364 - 15 * 2 - 10 * 3) / 4 = 76`.
const TILE_COL_W: f32 = (GRID_W - TILE_GAP * (GRID_COLS as f32 - 1.0)) / GRID_COLS as f32;
/// Tile height (`ControlCenter.qml`: `tileH`).
const TILE_H: f32 = 54.0;
/// Icon disc diameter inside a wide tile (`CcCard.qml`: `discSize`).
const DISC_SIZE: f32 = 40.0;
/// Left/top inset of the icon disc inside a wide tile: `(54 - 40) / 2 = 7`.
const DISC_INSET: f32 = (TILE_H - DISC_SIZE) / 2.0;
/// Room right of a wide tile's text: at least 7 from the curved edge, as the
/// disc on the left.
const TEXT_PAD_R: f32 = 12.0;
/// Corner radius of the Display and Sound plates (LumeOS balanced 18 px, matches topbar-tahoe.html).
const GROUP_RADIUS: f32 = 18.0;
/// Tile corner radius (LumeOS balanced 18 px).
const TILE_RADIUS: f32 = 18.0;
/// Icon well corner radius inside wide tiles (LumeOS `.cc-well { border-radius: 13px }`).
const DISC_RADIUS: f32 = 13.0;
/// On the popups' material (F70, the approved preview): the panel's corners,
/// the modules' (player, Display, Sound: concentric with the panel), the
/// tiles as capsules and their discs round.
const GLASS_PANEL_RADIUS: f32 = 36.0;
const GLASS_MODULE_RADIUS: f32 = 24.0;

fn tile_radius(look: &Look) -> f32 {
    if look.glass.is_some() { TILE_H / 2.0 } else { TILE_RADIUS }
}

fn disc_radius(look: &Look) -> f32 {
    if look.glass.is_some() { DISC_SIZE / 2.0 } else { DISC_RADIUS }
}

fn group_radius(look: &Look) -> f32 {
    if look.glass.is_some() { GLASS_MODULE_RADIUS } else { GROUP_RADIUS }
}
/// Fixed height of the Audio sub-view (`ControlCenter.qml`: `return 375`).
const AUDIO_VIEW_H: f32 = 375.0;
/// Maximum height of the main view, including Edit Controls and the "Add Controls" shelf.
const MAIN_MAX_H: f32 = 960.0;
/// Extra room around the grid and group cards so the `(-5, -5)` remove badge is never clipped.
const BADGE_BLEED: f32 = 6.0;
/// Remove badge diameter (`CcCard.qml` / `CcGroupCard.qml`: `width: 18; height: 18`).
const BADGE_SIZE: f32 = 18.0;
/// Remove badge top-left overhang outside a tile/card (`CcCard.qml`: `x: -5; y: -5`).
const BADGE_OFFSET: f32 = 5.0;
/// Extra hit margin around the remove badge (`CcCard.qml`: `anchors.margins: -4`).
const BADGE_HIT_PAD: f32 = 4.0;
/// Width of the right-edge resize handle hit zone (`CcCard.qml`: `gripMa { width: 12 }`).
const RESIZE_GRIP_W: f32 = 12.0;
/// Pointer travel before a tile press turns into a live drag (`ControlCenter.qml`: `dragThreshold: 8`).
const DRAG_THRESHOLD: f32 = 8.0;
/// Horizontal travel past which a right-edge resize snaps span 1 <-> 2 (`CcCard.qml`: `resizeStep / 2`).
const RESIZE_THRESHOLD: f32 = TILE_COL_W / 2.0;
/// Reduced right-drag threshold for a compact tile in the rightmost column, where the card edge is close.
const RIGHT_EDGE_EXPAND_DX: f32 = 14.0;

/// Control Center toggle tile identifiers, matching `ControlCenter.qml`'s `tileDefaults`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TileId {
    /// Wi-Fi radio toggle and Wi-Fi island launcher (`wifiCard`).
    Wifi,
    /// Power profile cycler (`pmCard`).
    PowerMode,
    /// Night Light / blue-light filter toggle (`nlCard`).
    NightLight,
    /// Light / dark colour scheme toggle (`dsCard`).
    DarkStyle,
    /// Screen mirroring via `gnome-network-displays` (`castCard`).
    Cast,
    /// Idle/suspend inhibitor ("Always Active", `caffeineCard`).
    Caffeine,
    /// Airplane Mode via rfkill (`apCard`).
    Airplane,
    /// Do Not Disturb toggle (`dndCard`).
    Dnd,
    /// Shows the on-screen keyboard or puts it away (`keyboardCard`).
    Keyboard,
}

const TILE_DEFAULTS: [TileId; 9] = [
    TileId::Wifi,
    TileId::PowerMode,
    TileId::NightLight,
    TileId::DarkStyle,
    TileId::Cast,
    TileId::Caffeine,
    TileId::Airplane,
    TileId::Dnd,
    TileId::Keyboard,
];

impl TileId {
    /// In "Add Controls" until the user adds it, so that nobody's layout
    /// changes with an update.
    fn optional(self) -> bool {
        self == Self::Keyboard
    }

    fn from_key(s: &str) -> Option<Self> {
        match s {
            "wifiCard" => Some(Self::Wifi),
            "pmCard" => Some(Self::PowerMode),
            "nlCard" => Some(Self::NightLight),
            "dsCard" => Some(Self::DarkStyle),
            "castCard" => Some(Self::Cast),
            "caffeineCard" => Some(Self::Caffeine),
            "apCard" => Some(Self::Airplane),
            "dndCard" => Some(Self::Dnd),
            "keyboardCard" => Some(Self::Keyboard),
            _ => None,
        }
    }

    fn as_key(self) -> &'static str {
        match self {
            Self::Wifi => "wifiCard",
            Self::PowerMode => "pmCard",
            Self::NightLight => "nlCard",
            Self::DarkStyle => "dsCard",
            Self::Cast => "castCard",
            Self::Caffeine => "caffeineCard",
            Self::Airplane => "apCard",
            Self::Dnd => "dndCard",
            Self::Keyboard => "keyboardCard",
        }
    }

    fn title(self) -> &'static str {
        match self {
            Self::Wifi => "Wi-Fi",
            Self::PowerMode => "Power Mode",
            Self::NightLight => "Night Light",
            Self::DarkStyle => "Dark Style",
            Self::Cast => "Cast Screen",
            Self::Caffeine => "Always Active",
            Self::Airplane => "Airplane Mode",
            Self::Dnd => "Do Not Disturb",
            Self::Keyboard => "Keyboard",
        }
    }
}

/// Resolves any Control Center control id (the toggle tiles plus Display and Sound)
/// to its static JSON key string.
fn control_static_key(s: &str) -> Option<&'static str> {
    match s {
        "displayCard" => Some("displayCard"),
        "soundCard" => Some("soundCard"),
        other => TileId::from_key(other).map(TileId::as_key),
    }
}

/// Display name for any Control Center control (`ControlCenter.qml`: `controlLabel`).
fn control_label(key: &str) -> &'static str {
    match key {
        "displayCard" => "Display",
        "soundCard" => "Sound",
        other => TileId::from_key(other).map_or("", TileId::title),
    }
}

/// Active view inside [`ControlCenter`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum View {
    #[default]
    Main,
    Audio,
}

/// Messages handled by [`ControlCenter`].
#[derive(Debug, Clone)]
pub enum Msg {
    /// Toggles the Wi-Fi radio directly (wide Wi-Fi tile's icon disc).
    WifiToggle,
    /// Closes the Control Center and opens the QML Wi-Fi island.
    OpenWifi,
    /// Activates a toggle or action tile.
    Activate(TileId),
    /// Brightness outputs fetched on open.
    BrightnessOutputs(Vec<brightness::Output>),
    /// Whether the compositor has the on-screen keyboard, asked on open.
    KeyboardSupported(Option<bool>),
    /// Display brightness slider moved.
    BrightnessDrag(f32),
    /// Display brightness slider released.
    BrightnessRelease,
    /// System volume slider moved.
    VolumeDrag(f32),
    /// System volume slider released.
    VolumeRelease,
    /// System volume mute icon pressed.
    Mute,
    /// Opens the Audio outputs sub-view (`AudioView.qml`).
    OpenAudio,
    /// Toggles Edit Controls mode ("Edit Controls" <-> "Done").
    EditControls,
    /// Hides a control (tile, `"displayCard"`, or `"soundCard"`) from the Control Center.
    HideControl(&'static str),
    /// Un-hides a control from the "Add Controls" shelf.
    ShowControl(&'static str),
    /// Pointer moved in the tile grid's coordinate space during Edit Controls mode.
    GridMove(Point),
    /// Left mouse button pressed inside the tile grid during Edit Controls mode.
    GridPress,
    /// Left mouse button released during Edit Controls mode.
    GridRelease,
    /// Pointer left the tile grid while no drag or resize gesture is active.
    GridExit,
    /// Pointer left the Control Center card while a drag or resize gesture is active.
    GestureExit,
    /// Animation frame while non-dragged tiles are sliding to new slots.
    Frame(Instant),
    /// Returns from a sub-view to the main Control Center view.
    Back,
    /// Selects the default audio output sink in the Audio sub-view.
    SetSink(String),
    /// Now Playing media controls inside the Control Center card.
    MediaPrev,
    MediaPlayPause,
    MediaNext,
    /// Opens the expanded Dynamic Island from the Now Playing card.
    OpenIsland,
}

/// Snapshot of Control Center preferences read from `settings.json` on open
/// and kept as the in-memory source of truth while the Control Center is open.
#[derive(Default, Debug, Clone)]
struct CcSettings {
    order: Vec<TileId>,
    hidden: Vec<String>,
    /// The optional tiles ([`TileId::optional`]) the user added.
    added: Vec<TileId>,
    pos: HashMap<TileId, (usize, usize)>,
    spans: HashMap<TileId, u8>,
    theme_toggle_cmd: Vec<String>,
}

impl CcSettings {
    /// Control Center layout keys and `theme_toggle_cmd` of `settings.json` as
    /// last read (settings.rs): an open reads no file, and waits for no write.
    fn load() -> Self {
        let settings = crate::settings::current();
        Self::from_keys(|key| settings.get(key))
    }

    /// Parses the Control Center keys `get` finds.
    fn from_keys<'v>(get: impl Fn(&str) -> Option<&'v serde_json::Value>) -> Self {
        let mut out = Self::default();
        if let Some(arr) = get("cc_tile_order").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(id) = item.as_str().and_then(TileId::from_key)
                    && !out.order.contains(&id)
                {
                    out.order.push(id);
                }
            }
        }
        if let Some(arr) = get("cc_hidden_tiles").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str()
                    // Those are hidden by not being added.
                    && !TileId::from_key(s).is_some_and(TileId::optional)
                    && !out.hidden.iter().any(|h| h == s)
                {
                    out.hidden.push(s.to_string());
                }
            }
        }
        if let Some(arr) = get("cc_added_tiles").and_then(|v| v.as_array()) {
            for id in arr.iter().filter_map(|v| v.as_str()).filter_map(TileId::from_key) {
                if id.optional() && !out.added.contains(&id) {
                    out.added.push(id);
                }
            }
        }
        if let Some(obj) = get("cc_tile_pos").and_then(|v| v.as_object()) {
            for (k, v) in obj {
                let Some(id) = TileId::from_key(k) else { continue };
                let Some(pair) = v.as_array() else { continue };
                if pair.len() < 2 {
                    continue;
                }
                let row = pair[0].as_i64().filter(|&n| n >= 0).map(|n| n as usize);
                let col = pair[1].as_i64().filter(|&n| n >= 0).map(|n| n as usize);
                if let (Some(r), Some(c)) = (row, col) {
                    out.pos.insert(id, (r, c));
                }
            }
        }
        if let Some(obj) = get("cc_tile_spans").and_then(|v| v.as_object()) {
            for (k, v) in obj {
                let Some(id) = TileId::from_key(k) else { continue };
                let span = if v.as_i64() == Some(1) { 1 } else { 2 };
                out.spans.insert(id, span);
            }
        }
        if let Some(arr) = get("theme_toggle_cmd").and_then(|v| v.as_array()) {
            out.theme_toggle_cmd = arr.iter().filter_map(|v| v.as_str().map(str::to_string)).collect();
        }
        out
    }

    fn is_hidden(&self, key: &str) -> bool {
        match TileId::from_key(key) {
            Some(id) if id.optional() => !self.added.contains(&id),
            _ => self.hidden.iter().any(|h| h == key),
        }
    }

    /// Sets whether `key` is hidden (`ControlCenter.qml`: `setTileHidden`).
    fn set_hidden(&mut self, key: &str, hide: bool) {
        if let Some(id) = TileId::from_key(key).filter(|id| id.optional()) {
            self.added.retain(|&a| a != id);
            if !hide {
                self.added.push(id);
            }
            return;
        }
        self.hidden.retain(|h| h != key);
        if hide {
            self.hidden.push(key.to_string());
        }
    }

    /// Hidden controls offered by the "Add Controls" shelf (`ControlCenter.qml`: `hiddenControls`).
    fn hidden_controls(&self) -> Vec<&'static str> {
        let removed = self.hidden.iter().filter_map(|id| control_static_key(id));
        let optional = TILE_DEFAULTS.into_iter().filter(|id| id.optional()).map(TileId::as_key);
        removed.chain(optional.filter(|key| self.is_hidden(key))).collect()
    }

    /// The grid is as the user left it. A tile that is not in it now (hidden,
    /// or of something not here) keeps its place for when it is back, unless
    /// another one took it.
    fn place(&mut self, slots: &[TileSlot]) {
        let mut occ = HashSet::new();
        for sl in slots {
            mark(&mut occ, sl.row, sl.col, sl.span);
        }
        let away = |id: &TileId| slots.iter().all(|sl| sl.id != *id);
        let mut pos = std::mem::take(&mut self.pos);
        pos.retain(|id, &mut (r, c)| away(id) && fits(&occ, r as isize, c as isize, self.span(*id)));
        pos.extend(slots.iter().map(|sl| (sl.id, (sl.row, sl.col))));
        self.pos = pos;
    }

    fn span(&self, id: TileId) -> usize {
        if self.spans.get(&id).copied() == Some(1) { 1 } else { 2 }
    }

    fn set_span(&mut self, id: TileId, span: u8) {
        let clamped = if span == 1 { 1 } else { 2 };
        self.spans.insert(id, clamped);
    }

    fn tile_order(&self) -> Vec<TileId> {
        let mut order = self.order.clone();
        for id in TILE_DEFAULTS {
            if !order.contains(&id) {
                order.push(id);
            }
        }
        order
    }
}

/// Which of the CC layout keys have been modified since opening.
#[derive(Debug, Default, Clone, Copy)]
struct DirtyKeys {
    pos: bool,
    order: bool,
    hidden: bool,
    added: bool,
    spans: bool,
}

/// Snapshot of modified Control Center layout keys to persist via [`Store`].
#[derive(Debug, Default, Clone)]
struct CcPersist {
    pos: Option<Vec<(&'static str, (usize, usize))>>,
    order: Option<Vec<&'static str>>,
    hidden: Option<Vec<String>>,
    added: Option<Vec<&'static str>>,
    spans: Option<Vec<(&'static str, u8)>>,
}

/// Serializes writes to `settings.json` from this process (preventing tmpfile
/// races and out-of-order stale snapshots from overwriting newer edits).
fn persist_state() -> &'static Mutex<u64> {
    static STATE: OnceLock<Mutex<u64>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(0))
}

fn empty_like<T: Default>(_: &T) -> T {
    T::default()
}

/// Writes only the populated Control Center keys in `patch` to `path` via
/// [`Store`] (read before write, atomic rename, other keys untouched).
fn persist_to_path(path: &Path, patch: &CcPersist) -> Result<(), store::Error> {
    // Never from defaults: no settings.json read, nothing written.
    let mut store = Store::open(path);
    store.write_with(|m| {
        if let Some(pos) = &patch.pos {
            let mut obj = empty_like(m);
            for &(key, (row, col)) in pos {
                obj.insert(key.to_string(), vec![row as u64, col as u64].into());
            }
            m.insert("cc_tile_pos".to_string(), obj.into());
        }
        if let Some(order) = &patch.order {
            let arr: Vec<String> = order.iter().map(|s| (*s).to_string()).collect();
            m.insert("cc_tile_order".to_string(), arr.into());
        }
        if let Some(hidden) = &patch.hidden {
            m.insert("cc_hidden_tiles".to_string(), hidden.clone().into());
        }
        if let Some(added) = &patch.added {
            let arr: Vec<String> = added.iter().map(|s| (*s).to_string()).collect();
            m.insert("cc_added_tiles".to_string(), arr.into());
        }
        if let Some(spans) = &patch.spans {
            let mut obj = empty_like(m);
            for &(key, span) in spans {
                obj.insert(key.to_string(), u64::from(span).into());
            }
            m.insert("cc_tile_spans".to_string(), obj.into());
        }
    })
}

/// The newest edit whose write has ended, well or not, with settings.rs
/// reading the file after it.
static SETTLED: AtomicU64 = AtomicU64::new(0);

fn persist_serialized(seq: u64, patch: &CcPersist) {
    let mut last_written = persist_state().lock().unwrap_or_else(|e| e.into_inner());
    if seq < *last_written {
        return;
    }
    match persist_to_path(&store::default_path(), patch) {
        Ok(()) => *last_written = seq,
        Err(err) => log::warn!("cc: failed to persist layout settings: {err}"),
    }
    crate::settings::reload();
    SETTLED.fetch_max(seq, Ordering::AcqRel);
}

/// One placed tile in the squeezed 4-column free-layout grid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TileSlot {
    id: TileId,
    row: usize,
    col: usize,
    span: usize,
}

/// Checks whether a tile of width `span` fits at `(row, col)` without leaving
/// the 4-column grid or colliding with `occ` (`ControlCenter.qml`: `_fits`).
fn fits(occ: &HashSet<(usize, usize)>, row: isize, col: isize, span: usize) -> bool {
    if row < 0 || col < 0 || span == 0 {
        return false;
    }
    let (r, c) = (row as usize, col as usize);
    if c + span > GRID_COLS {
        return false;
    }
    (c..c + span).all(|col| !occ.contains(&(r, col)))
}

/// Marks all cells covered by `(row, col, span)` in `occ` (`ControlCenter.qml`: `_mark`).
fn mark(occ: &mut HashSet<(usize, usize)>, row: usize, col: usize, span: usize) {
    for c in col..col + span {
        occ.insert((row, c));
    }
}

/// Finds the first row-major `(row, col)` where a tile of width `span` fits
/// (`ControlCenter.qml`: `_firstFree`).
fn first_free(occ: &HashSet<(usize, usize)>, span: usize) -> (usize, usize) {
    if span == 0 || span > GRID_COLS {
        return (0, 0);
    }
    for r in 0..64 {
        for c in 0..=GRID_COLS - span {
            if fits(occ, r as isize, c as isize, span) {
                return (r, c);
            }
        }
    }
    (0, 0)
}

/// Removes completely empty rows while preserving relative row order
/// (`ControlCenter.qml`: `_squeeze`).
fn squeeze(mut slots: Vec<TileSlot>) -> Vec<TileSlot> {
    let mut used_rows: Vec<usize> = slots.iter().map(|s| s.row).collect();
    used_rows.sort_unstable();
    used_rows.dedup();
    let row_map: HashMap<usize, usize> = used_rows.iter().enumerate().map(|(i, &r)| (r, i)).collect();
    for slot in &mut slots {
        slot.row = row_map[&slot.row];
    }
    slots.sort_by_key(|s| (s.row, s.col));
    slots
}

/// Number of rows occupied by `slots`.
fn row_count(slots: &[TileSlot]) -> usize {
    slots.iter().map(|s| s.row + 1).max().unwrap_or(0)
}

/// Computes the Control Center tile grid slots exactly as `ControlCenter.qml`'s
/// `_layout()` / `_squeeze()` do: saved `(row, col)` first if valid and free,
/// then first free slot in `tile_order`, then empty rows squeezed out.
fn layout_tiles(settings: &CcSettings, is_supported: impl Fn(TileId) -> bool) -> (usize, Vec<TileSlot>) {
    let mut occ: HashSet<(usize, usize)> = HashSet::new();
    let mut placed: Vec<TileSlot> = Vec::new();
    let mut later: Vec<TileId> = Vec::new();

    for id in settings.tile_order() {
        if settings.is_hidden(id.as_key()) {
            continue;
        }
        if !is_supported(id) {
            continue;
        }
        let span = settings.span(id);
        if let Some(&(r, c)) = settings.pos.get(&id)
            && fits(&occ, r as isize, c as isize, span)
        {
            placed.push(TileSlot { id, row: r, col: c, span });
            mark(&mut occ, r, c, span);
        } else {
            later.push(id);
        }
    }

    for id in later {
        let span = settings.span(id);
        let (row, col) = first_free(&occ, span);
        placed.push(TileSlot { id, row, col, span });
        mark(&mut occ, row, col, span);
    }

    let squeezed = squeeze(placed);
    (row_count(&squeezed), squeezed)
}

/// Live drag preview against the layout as it was when the drag started
/// (`ControlCenter.qml`: `_applyDrag`): the dragged tile takes `cell` (column
/// clamped to `0..=4-span`), and any displaced tile takes the dragged tile's
/// original slot if it fits, otherwise the first free slot, followed by `squeeze`.
fn apply_drag(base: &[TileSlot], id: TileId, cell: Option<(isize, isize)>) -> Vec<TileSlot> {
    let Some((cell_row, cell_col)) = cell else {
        return base.to_vec();
    };
    let Some(&me) = base.iter().find(|s| s.id == id) else {
        return base.to_vec();
    };
    let max_col = GRID_COLS.saturating_sub(me.span) as isize;
    let target = TileSlot {
        id,
        row: cell_row.max(0) as usize,
        col: cell_col.clamp(0, max_col) as usize,
        span: me.span,
    };

    let mut out: Vec<TileSlot> = Vec::with_capacity(base.len());
    let mut occ: HashSet<(usize, usize)> = HashSet::new();
    let mut moved: Vec<TileSlot> = Vec::new();

    for &sl in base {
        if sl.id == id {
            continue;
        }
        let hit = sl.row == target.row
            && (sl.col..sl.col + sl.span).any(|c| c >= target.col && c < target.col + target.span);
        if hit {
            moved.push(sl);
        } else {
            out.push(sl);
            mark(&mut occ, sl.row, sl.col, sl.span);
        }
    }

    out.push(target);
    mark(&mut occ, target.row, target.col, target.span);

    for sl in moved {
        let (row, col) = if fits(&occ, me.row as isize, me.col as isize, sl.span) {
            (me.row, me.col)
        } else {
            first_free(&occ, sl.span)
        };
        let placed = TileSlot { id: sl.id, row, col, span: sl.span };
        mark(&mut occ, placed.row, placed.col, placed.span);
        out.push(placed);
    }

    squeeze(out)
}

/// Top-left position of a tile slot inside the grid's coordinate space.
fn slot_origin(row: usize, col: usize) -> Point {
    Point::new(col as f32 * (TILE_COL_W + TILE_GAP), row as f32 * (TILE_H + TILE_ROW_GAP))
}

/// Width of a tile of column span 1 (circle/pill) or 2 (wide pill).
fn slot_width(span: usize) -> f32 {
    if span == 2 { TILE_COL_W * 2.0 + TILE_GAP } else { TILE_COL_W }
}

/// Snaps a dragged tile's top-left under `p` to the nearest `(row, col)` cell
/// (`ControlCenter.qml`: `moveTileDrag`).
fn drag_cell_for_point(p: Point, grab: Point) -> (isize, isize) {
    let col = ((p.x - grab.x) / (TILE_COL_W + TILE_GAP)).round() as isize;
    let row = ((p.y - grab.y) / (TILE_H + TILE_ROW_GAP)).round().max(0.0) as isize;
    (row, col)
}

/// Hit-test target in Edit Controls mode, ordered highest z-index first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GridHit {
    Badge(TileId),
    Resize(TileId, usize, usize),
    Tile(TileId, usize, usize),
}

/// Hit-tests `p` (in grid coordinates) against badges, right-edge resize grips,
/// and tile bodies in `slots`.
fn hit_test_grid(p: Point, slots: &[TileSlot]) -> Option<GridHit> {
    // 1. Remove badges (z = 10), expanded by BADGE_HIT_PAD like CcCard.qml.
    for &sl in slots {
        let o = slot_origin(sl.row, sl.col);
        let left = o.x - BADGE_OFFSET - BADGE_HIT_PAD;
        let top = o.y - BADGE_OFFSET - BADGE_HIT_PAD;
        let right = o.x - BADGE_OFFSET + BADGE_SIZE + BADGE_HIT_PAD;
        let bottom = o.y - BADGE_OFFSET + BADGE_SIZE + BADGE_HIT_PAD;
        if p.x >= left && p.x <= right && p.y >= top && p.y <= bottom {
            return Some(GridHit::Badge(sl.id));
        }
    }
    // 2. Right-edge resize handles (z = 3, 12 px wide strip on right edge).
    for &sl in slots {
        let o = slot_origin(sl.row, sl.col);
        let w = slot_width(sl.span);
        if p.x >= o.x + w - RESIZE_GRIP_W && p.x <= o.x + w && p.y >= o.y && p.y <= o.y + TILE_H {
            return Some(GridHit::Resize(sl.id, sl.col, sl.span));
        }
    }
    // 3. Tile bodies (z = 0).
    for &sl in slots {
        let o = slot_origin(sl.row, sl.col);
        let w = slot_width(sl.span);
        if p.x >= o.x && p.x <= o.x + w && p.y >= o.y && p.y <= o.y + TILE_H {
            return Some(GridHit::Tile(sl.id, sl.row, sl.col));
        }
    }
    None
}

/// Active or pending drag of a toggle tile in Edit Controls mode.
#[derive(Debug, Clone)]
struct TileDrag {
    id: TileId,
    /// Layout snapshot captured when the drag started (`_dragBase`).
    base: Vec<TileSlot>,
    /// Pointer offset from the dragged tile's top-left corner (`_dragGrab`).
    grab: Point,
    /// Pointer position where the left button was pressed (for `DRAG_THRESHOLD`).
    press_pt: Point,
    /// Latest pointer position in grid coordinates (`_dragPt`).
    pt: Point,
    /// Cell the drag currently aims at (`_dragCell`).
    cell: Option<(isize, isize)>,
    /// True once pointer travel passed `DRAG_THRESHOLD`.
    active: bool,
}

/// Active right-edge resize gesture on a toggle tile (`CcCard.qml`: `gripMa`).
#[derive(Debug, Clone, Copy)]
struct TileResize {
    id: TileId,
    col: usize,
    initial_span: usize,
    press_pt: Point,
    last_pt: Point,
    fired: bool,
}

/// Short `anim::QUICK` slide of a non-dragged tile moving to a new slot.
#[derive(Debug, Clone, Copy)]
struct TileSlide {
    from: Point,
    to: Point,
    started: Instant,
}

/// The Control Center surface (`ControlCenter.qml`).
#[derive(Default)]
pub struct ControlCenter {
    view: View,
    settings: CcSettings,
    outputs: Vec<brightness::Output>,
    bright_drag: Option<f32>,
    volume_drag: Option<f32>,
    edit_mode: bool,
    grid_cursor: Option<Point>,
    drag: Option<TileDrag>,
    resize: Option<TileResize>,
    slides: HashMap<TileId, TileSlide>,
    dirty: DirtyKeys,
    persist_seq: u64,
    /// The compositor running has the on-screen keyboard
    /// ([`lume_wm::osk::supported`]); None until it has said so.
    keyboard_supported: Option<bool>,
}

impl ControlCenter {
    /// Whether to ask the compositor for its on-screen keyboard: until it has
    /// answered, as it is there as long as the bar. The others never have it.
    fn asks_for_keyboard(&mut self, lume_comp: bool) -> bool {
        if !lume_comp {
            self.keyboard_supported = Some(false);
        }
        self.keyboard_supported.is_none()
    }

    fn is_supported(&self, id: TileId, shared: &Shared) -> bool {
        match id {
            TileId::Cast => shared.sv.cast.supported,
            TileId::Keyboard => self.keyboard_supported != Some(false),
            _ => true,
        }
    }

    fn layout(&self, shared: &Shared) -> (usize, Vec<TileSlot>) {
        layout_tiles(&self.settings, |id| self.is_supported(id, shared))
    }

    /// The controls "Add Controls" has: one that would do nothing is not there.
    fn addable_controls(&self) -> Vec<&'static str> {
        let mut keys = self.settings.hidden_controls();
        keys.retain(|key| *key != TileId::Keyboard.as_key() || self.keyboard_supported != Some(false));
        keys
    }

    fn primary_output(&self) -> Option<&brightness::Output> {
        self.outputs.iter().find(|o| o.id == "internal").or_else(|| self.outputs.first())
    }

    fn primary_output_mut(&mut self) -> Option<&mut brightness::Output> {
        if let Some(i) = self.outputs.iter().position(|o| o.id == "internal") {
            return self.outputs.get_mut(i);
        }
        self.outputs.first_mut()
    }

    fn cancel_edit_gestures(&mut self) {
        self.drag = None;
        self.resize = None;
        self.slides.clear();
    }

    fn build_persist_patch(&self) -> CcPersist {
        let mut patch = CcPersist::default();
        if self.dirty.pos {
            let mut entries: Vec<(&'static str, (usize, usize))> = TILE_DEFAULTS
                .iter()
                .filter_map(|&id| self.settings.pos.get(&id).map(|&rc| (id.as_key(), rc)))
                .collect();
            entries.sort_by_key(|&(_, rc)| rc);
            patch.pos = Some(entries);
        }
        if self.dirty.order {
            patch.order = Some(self.settings.tile_order().into_iter().map(TileId::as_key).collect());
        }
        if self.dirty.hidden {
            patch.hidden = Some(self.settings.hidden.clone());
        }
        if self.dirty.added {
            patch.added = Some(self.settings.added.iter().map(|id| id.as_key()).collect());
        }
        if self.dirty.spans {
            let entries: Vec<(&'static str, u8)> = TILE_DEFAULTS
                .iter()
                .filter_map(|&id| self.settings.spans.get(&id).map(|&s| (id.as_key(), s)))
                .collect();
            patch.spans = Some(entries);
        }
        patch
    }

    fn persist_task(&mut self) -> Task<Msg> {
        self.persist_seq = self.persist_seq.wrapping_add(1);
        let seq = self.persist_seq;
        let patch = self.build_persist_patch();
        run(async move {
            let _ = tokio::task::spawn_blocking(move || persist_serialized(seq, &patch)).await;
        })
    }

    fn set_tile_hidden(&mut self, key: &str, hide: bool, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        self.cancel_edit_gestures();
        self.settings.set_hidden(key, hide);
        if TileId::from_key(key).is_some_and(TileId::optional) {
            self.dirty.added = true;
        } else {
            self.dirty.hidden = true;
        }
        cx.remeasure();
        self.persist_task()
    }

    fn set_tile_span(&mut self, id: TileId, span: u8, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        self.settings.set_span(id, span);
        self.dirty.spans = true;
        cx.remeasure();
        self.persist_task()
    }

    /// Current visual position of a non-dragged tile, interpolating any active
    /// `anim::QUICK` slide with `anim::ease::out_cubic`.
    fn tile_visual_pos(&self, id: TileId, row: usize, col: usize, now: Instant) -> Point {
        if let Some(sl) = self.slides.get(&id) {
            let dur = anim::QUICK as f32;
            let t = if dur <= 0.0 {
                1.0
            } else {
                (now.saturating_duration_since(sl.started).as_secs_f32() * 1000.0 / dur).clamp(0.0, 1.0)
            };
            let k = anim::ease::out_cubic(t);
            return Point::new(sl.from.x + (sl.to.x - sl.from.x) * k, sl.from.y + (sl.to.y - sl.from.y) * k);
        }
        slot_origin(row, col)
    }

    fn finish_drag(&mut self, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        let Some(drag) = self.drag.take() else {
            return Task::none();
        };
        if !drag.active || drag.cell.is_none() {
            return Task::none();
        }
        let final_slots = apply_drag(&drag.base, drag.id, drag.cell);
        self.settings.place(&final_slots);
        let mut new_order: Vec<TileId> = final_slots.iter().map(|s| s.id).collect();
        for id in self.settings.tile_order() {
            if !new_order.contains(&id) {
                new_order.push(id);
            }
        }
        self.settings.order = new_order;
        // Only the positions, as endTileDrag(): the QML never writes cc_tile_order.
        self.dirty.pos = true;
        cx.remeasure();
        self.persist_task()
    }

    fn grid_interaction(&self, shared: &Shared) -> mouse::Interaction {
        if self.resize.is_some() {
            return mouse::Interaction::ResizingHorizontally;
        }
        if self.drag.is_some() {
            return mouse::Interaction::Grabbing;
        }
        let Some(p) = self.grid_cursor else {
            return mouse::Interaction::Idle;
        };
        let (_, slots) = self.layout(shared);
        match hit_test_grid(p, &slots) {
            Some(GridHit::Badge(_)) => mouse::Interaction::Pointer,
            Some(GridHit::Resize(..)) => mouse::Interaction::ResizingHorizontally,
            Some(GridHit::Tile(..)) => mouse::Interaction::Grab,
            None => mouse::Interaction::Idle,
        }
    }
}

impl Surface for ControlCenter {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_control_centre";
    const WIDTH: f32 = CC_W;
    const GLASS_RADIUS: f32 = GLASS_PANEL_RADIUS;
    const MAX_HEIGHT: f32 = MAIN_MAX_H;
    const PLACEMENT: Placement = Placement::TopRight;
    const SERVICES: &'static [&'static str] = &[
        "airplane", "audio", "backlight", "bluelight", "bt", "caffeine", "cast", "media", "net", "notifications",
        "pieces", "power",
    ];

    fn max_height(&self, screen: &Screen) -> f32 {
        Self::MAX_HEIGHT.min((screen.height - super::TOP - super::BLEED).max(AUDIO_VIEW_H))
    }

    fn on_warm(&mut self, _: &Shared) -> Task<Msg> {
        self.settings = CcSettings::load();
        // Stagger slightly after Display's boot probe so two ddcutil runs never contend on /dev/i2c-*.
        cosmic::task::future(async {
            tokio::time::sleep(std::time::Duration::from_millis(1500)).await;
            Msg::BrightnessOutputs(brightness::outputs().await)
        })
    }

    fn on_open(&mut self, _: &Shared, _: &Screen) -> Task<Msg> {
        // View resets on open (while opacity is still ~0) rather than on close,
        // matching ControlCenter.qml's glitch-free exit fade.
        self.view = View::Main;
        self.bright_drag = None;
        self.volume_drag = None;
        self.edit_mode = false;
        self.grid_cursor = None;
        self.cancel_edit_gestures();
        self.dirty = DirtyKeys::default();
        // Its own edits are ahead of the file until their write has ended.
        if SETTLED.load(Ordering::Acquire) >= self.persist_seq {
            self.settings = CcSettings::load();
        }
        let mut tasks = vec![cosmic::task::future(async { Msg::BrightnessOutputs(brightness::outputs().await) })];
        if self.asks_for_keyboard(hypr::is_lume_comp()) {
            tasks.push(cosmic::task::future(async { Msg::KeyboardSupported(lume_wm::osk::supported().await) }));
        }
        Task::batch(tasks)
    }

    fn on_close(&mut self) {
        // Closing the Control Center leaves Edit Controls (`ControlCenter.qml`: `if (!open) editMode = false`).
        self.edit_mode = false;
        self.grid_cursor = None;
        self.cancel_edit_gestures();
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::WifiToggle => {
                let next = if cx.shared.sv.net.wifi_enabled { "off" } else { "on" };
                return run(spawn_detached("nmcli".into(), vec!["radio".into(), "wifi".into(), next.into()]));
            }
            // The bar's Wi-Fi island (F2); the card closes by the mutual
            // exclusion, as the QML's `root.open = false; openWifi()`.
            Msg::OpenWifi => cx.open_other("wifi"),
            Msg::Activate(id) => match id {
                TileId::Wifi => {
                    let next = if cx.shared.sv.net.wifi_enabled { "off" } else { "on" };
                    return run(spawn_detached("nmcli".into(), vec!["radio".into(), "wifi".into(), next.into()]));
                }
                TileId::PowerMode => {
                    let next = next_power_profile(&cx.shared.sv.power.profile, &cx.shared.sv.power.profiles);
                    return run(power::set_profile(next));
                }
                TileId::NightLight => {
                    let next = !cx.shared.sv.bluelight.enabled;
                    return run(bluelight::set_enabled(next));
                }
                TileId::DarkStyle => {
                    // `toggle-theme light|dark`: the whole desktop, the COSMIC
                    // is_dark this bar's palette follows included. An explicit
                    // target, so two quick clicks cannot cross. By its full
                    // path: a systemd user service has no ~/.local/bin.
                    let target = if cx.shared.look.dark { "light" } else { "dark" };
                    let tool = std::path::Path::new(&std::env::var("HOME").unwrap_or_default()).join(".local/bin/toggle-theme");
                    if tool.is_file() {
                        return run(spawn_detached(tool.to_string_lossy().into_owned(), vec![target.into()]));
                    }
                    if let Some((prog, args)) = self.settings.theme_toggle_cmd.split_first() {
                        return run(spawn_detached(prog.clone(), args.to_vec()));
                    }
                    let scheme = if cx.shared.look.dark { "prefer-light" } else { "prefer-dark" };
                    return run(spawn_detached(
                        "gsettings".into(),
                        vec![
                            "set".into(),
                            "org.gnome.desktop.interface".into(),
                            "color-scheme".into(),
                            scheme.into(),
                        ],
                    ));
                }
                TileId::Cast => {
                    let launching = !cx.shared.sv.cast.running;
                    if launching {
                        cx.close();
                    }
                    return run(cast::toggle());
                }
                TileId::Caffeine => {
                    let next = !cx.shared.sv.caffeine.active;
                    return run(caffeine::set(next));
                }
                TileId::Airplane => {
                    let next = !cx.shared.sv.airplane.enabled;
                    return run(airplane::set(next));
                }
                // The Rust notification server's (F5); never closes the card.
                TileId::Dnd => {
                    if cx.shared.sv.pieces.owns("notifications") {
                        let next = !cx.shared.sv.notifications.dnd;
                        notifications::send(notifications::Command::SetDnd(next));
                    }
                }
                // Out of the way of the keyboard and of the field it types in.
                TileId::Keyboard => {
                    cx.close();
                    return run(async {
                        if let Err(err) = lume_wm::lume_comp::send_action(lume_wm::WmAction::ToggleOnScreenKeyboard).await {
                            log::warn!("cc: toggle_on_screen_keyboard: {err}");
                        }
                    });
                }
            },
            Msg::BrightnessOutputs(outputs) => {
                self.outputs = outputs;
            }
            Msg::KeyboardSupported(supported) => {
                self.keyboard_supported = supported;
                if supported == Some(false) {
                    cx.remeasure();
                }
            }
            Msg::BrightnessDrag(v) => {
                self.bright_drag = Some(v);
                if let Some(o) = self.primary_output() {
                    // Internal backlight follows the drag live; external DDC writes on release.
                    if o.id == "internal" {
                        let o = o.clone();
                        return run(async move { brightness::set(&o, v).await });
                    }
                } else if cx.shared.sv.backlight.present {
                    // Built-in panel before the first `outputs()` scan settles.
                    return run(set_internal_backlight(v));
                }
            }
            Msg::BrightnessRelease => {
                if let Some(v) = self.bright_drag.take() {
                    if let Some(o) = self.primary_output_mut() {
                        o.value = v;
                        let o = o.clone();
                        return run(async move { brightness::set(&o, v).await });
                    } else if cx.shared.sv.backlight.present {
                        return run(set_internal_backlight(v));
                    }
                }
            }
            Msg::VolumeDrag(v) => {
                self.volume_drag = Some(v);
                return run(audio::set_volume(v));
            }
            Msg::VolumeRelease => {
                self.volume_drag = None;
            }
            Msg::Mute => return run(audio::toggle_mute()),
            Msg::EditControls => {
                self.edit_mode = !self.edit_mode;
                self.grid_cursor = None;
                self.cancel_edit_gestures();
                cx.remeasure();
            }
            Msg::HideControl(key) => {
                return self.set_tile_hidden(key, true, cx);
            }
            Msg::ShowControl(key) => {
                return self.set_tile_hidden(key, false, cx);
            }
            Msg::GridMove(p) => {
                self.grid_cursor = Some(p);
                if let Some(mut r) = self.resize {
                    r.last_pt = p;
                    let dx = p.x - r.press_pt.x;
                    if !r.fired {
                        if r.initial_span == 2 && dx < -RESIZE_THRESHOLD {
                            r.fired = true;
                            self.resize = Some(r);
                            return self.set_tile_span(r.id, 1, cx);
                        }
                        let expand_thresh = if r.col + 1 == GRID_COLS { RIGHT_EDGE_EXPAND_DX } else { RESIZE_THRESHOLD };
                        if r.initial_span == 1 && dx > expand_thresh {
                            r.fired = true;
                            self.resize = Some(r);
                            return self.set_tile_span(r.id, 2, cx);
                        }
                    }
                    self.resize = Some(r);
                    return Task::none();
                }

                if let Some(mut drag) = self.drag.take() {
                    drag.pt = p;
                    let was_active = drag.active;
                    if !drag.active {
                        let dist_sq = (p.x - drag.press_pt.x).powi(2) + (p.y - drag.press_pt.y).powi(2);
                        if dist_sq >= DRAG_THRESHOLD * DRAG_THRESHOLD {
                            drag.active = true;
                        }
                    }
                    if drag.active {
                        let new_cell = Some(drag_cell_for_point(p, drag.grab));
                        if !was_active || new_cell != drag.cell {
                            let now = Instant::now();
                            let old_slots = apply_drag(&drag.base, drag.id, drag.cell);
                            let prev_pos: HashMap<TileId, Point> = old_slots
                                .iter()
                                .map(|sl| (sl.id, self.tile_visual_pos(sl.id, sl.row, sl.col, now)))
                                .collect();
                            drag.cell = new_cell;
                            let new_slots = apply_drag(&drag.base, drag.id, drag.cell);
                            if cx.shared.animations {
                                for sl in &new_slots {
                                    if sl.id == drag.id {
                                        self.slides.remove(&sl.id);
                                        continue;
                                    }
                                    let to = slot_origin(sl.row, sl.col);
                                    let from = prev_pos.get(&sl.id).copied().unwrap_or(to);
                                    if (to.x - from.x).abs() > 0.5 || (to.y - from.y).abs() > 0.5 {
                                        self.slides.insert(sl.id, TileSlide { from, to, started: now });
                                    } else {
                                        self.slides.remove(&sl.id);
                                    }
                                }
                            } else {
                                self.slides.clear();
                            }
                            if row_count(&old_slots) != row_count(&new_slots) {
                                cx.remeasure();
                            }
                        }
                    }
                    self.drag = Some(drag);
                }
            }
            Msg::GridPress => {
                if !self.edit_mode {
                    return Task::none();
                }
                let Some(p) = self.grid_cursor else {
                    return Task::none();
                };
                let (_, slots) = self.layout(cx.shared);
                match hit_test_grid(p, &slots) {
                    Some(GridHit::Badge(id)) => {
                        return self.set_tile_hidden(id.as_key(), true, cx);
                    }
                    Some(GridHit::Resize(id, col, span)) => {
                        self.drag = None;
                        self.resize = Some(TileResize {
                            id,
                            col,
                            initial_span: span,
                            press_pt: p,
                            last_pt: p,
                            fired: false,
                        });
                    }
                    Some(GridHit::Tile(id, row, col)) => {
                        let o = slot_origin(row, col);
                        self.resize = None;
                        self.drag = Some(TileDrag {
                            id,
                            base: slots,
                            grab: Point::new(p.x - o.x, p.y - o.y),
                            press_pt: p,
                            pt: p,
                            cell: None,
                            active: false,
                        });
                    }
                    None => {}
                }
            }
            Msg::GridRelease => {
                if let Some(r) = self.resize.take() {
                    // Clicking the resize handle without dragging also toggles 1 <-> 2.
                    let moved = (r.last_pt.x - r.press_pt.x).hypot(r.last_pt.y - r.press_pt.y);
                    if !r.fired && moved < DRAG_THRESHOLD {
                        let next = if r.initial_span == 1 { 2 } else { 1 };
                        return self.set_tile_span(r.id, next, cx);
                    }
                    return Task::none();
                }
                if self.drag.is_some() {
                    return self.finish_drag(cx);
                }
            }
            Msg::GridExit => {
                if self.drag.is_none() && self.resize.is_none() {
                    self.grid_cursor = None;
                }
            }
            Msg::GestureExit => {
                self.grid_cursor = None;
                if let Some(r) = self.resize.take() {
                    let dx = r.last_pt.x - r.press_pt.x;
                    if !r.fired && r.initial_span == 1 && r.col + 1 == GRID_COLS && dx > 8.0 {
                        return self.set_tile_span(r.id, 2, cx);
                    }
                    return Task::none();
                }
                if self.drag.is_some() {
                    return self.finish_drag(cx);
                }
            }
            Msg::Frame(now) => {
                let dur = anim::ms(anim::QUICK);
                self.slides.retain(|_, sl| now.saturating_duration_since(sl.started) < dur);
            }
            Msg::OpenAudio => {
                if self.view != View::Audio {
                    self.view = View::Audio;
                    self.cancel_edit_gestures();
                    cx.keyboard(true);
                    cx.remeasure();
                }
            }
            Msg::Back => {
                if self.view != View::Main {
                    self.view = View::Main;
                    cx.keyboard(false);
                    cx.remeasure();
                }
            }
            Msg::SetSink(name) => return run(async move { audio::set_default(&name).await }),
            Msg::MediaPrev => send_media(media::Command::Previous),
            Msg::MediaPlayPause => send_media(media::Command::PlayPause),
            Msg::MediaNext => send_media(media::Command::Next),
            Msg::OpenIsland => cx.open_other("island"),
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let body = match self.view {
            View::Main => self.main_view(shared),
            View::Audio => self.audio_view(shared),
        };
        lume_ui::pace::paced(body, !self.slides.is_empty(), Msg::Frame)
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        // Keyboard is only held while a sub-view is open (for Esc back to main).
        if self.view != View::Main {
            event::listen_with(|ev, _, _| match ev {
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Named(keyboard::key::Named::Escape),
                    ..
                }) => Some(Msg::Back),
                _ => None,
            })
        } else {
            Subscription::none()
        }
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        match (verb, arg) {
            ("cc", "audio") => Some(Msg::OpenAudio),
            ("cc", "main") => Some(Msg::Back),
            _ => None,
        }
    }
}

impl ControlCenter {
    fn main_view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let mut sections: Vec<Element<'a, Msg>> = Vec::new();
        let mut prev_bled: Option<bool> = None;

        let push_section = |sections: &mut Vec<Element<'a, Msg>>,
                            prev_bled: &mut Option<bool>,
                            top_bleed: bool,
                            bottom_bleed: bool,
                            delta: f32,
                            el: Element<'a, Msg>| {
            match *prev_bled {
                None => {
                    if !top_bleed {
                        sections.push(widget::Space::new().height(BADGE_BLEED).into());
                    }
                }
                Some(pb) => {
                    let bleed = (if pb { BADGE_BLEED } else { 0.0 }) + (if top_bleed { BADGE_BLEED } else { 0.0 });
                    let gap = (TILE_ROW_GAP + delta - bleed).max(0.0);
                    if gap > 0.0 {
                        sections.push(widget::Space::new().height(gap).into());
                    }
                }
            }
            sections.push(el);
            *prev_bled = Some(bottom_bleed);
        };

        let (num_rows, slots) = match &self.drag {
            Some(d) if d.active => {
                let s = apply_drag(&d.base, d.id, d.cell);
                (row_count(&s), s)
            }
            _ => self.layout(shared),
        };

        if num_rows > 0 {
            push_section(&mut sections, &mut prev_bled, true, true, 0.0, self.grid_view(shared, num_rows, &slots));
        }

        // LumeOS Now Playing media card (`htmlTahoeControlCenter` `.cc-media-card`).
        push_section(&mut sections, &mut prev_bled, false, false, -6.0, media_card(look, shared));

        if !self.settings.is_hidden("displayCard") {
            let level = self.bright_drag.unwrap_or_else(|| match self.primary_output() {
                Some(o) if o.id == "internal" && shared.sv.backlight.present => shared.sv.backlight.level,
                Some(o) => o.value,
                None if shared.sv.backlight.present => shared.sv.backlight.level,
                None => 0.0,
            });
            let pct = format!("{}%", (level.clamp(0.0, 1.0) * 100.0).round() as i32);
            let heading = widget::row::with_children(vec![
                text("Display").size(lume_ui::text::px(12.0)).font(cosmic::font::bold()).class(cosmic::style::Text::Color(look.fg)).into(),
                widget::Space::new().width(Length::Fill).into(),
                text(pct).size(lume_ui::text::px(11.5)).class(cosmic::style::Text::Color(look.subtle_on_bubble())).into(),
            ])
            .align_y(Alignment::Center)
            .into();
            let card = group_card_section(
                look,
                self.edit_mode,
                "displayCard",
                heading,
                cc_slider(
                    look,
                    level,
                    // On the glass both suns are the right one's size (as both
                    // speakers below): [icon] [track] [icon] alike.
                    kit::icon("light_mode", if look.glass.is_some() { 19.0 } else { 14.0 }, look.fg),
                    kit::icon("light_mode", 19.0, look.fg),
                    None,
                    Msg::BrightnessDrag,
                    Msg::BrightnessRelease,
                ),
            );
            push_section(&mut sections, &mut prev_bled, true, true, 0.0, card);
        }

        if !self.settings.is_hidden("soundCard") {
            let a = &shared.sv.audio;
            let level = self.volume_drag.unwrap_or(if a.muted { 0.0 } else { a.volume.min(1.0) });
            let left_name = if a.muted { "speaker_slash_fill" } else { "speaker_fill" };
            // No chevron (ControlCenter.qml: outputs live in the bar's Sound
            // popover); AudioView is reached by `lume-bar msg cc audio`.
            let vol_pct = if a.muted { "Muted".to_string() } else { format!("{}%", (level.clamp(0.0, 1.0) * 100.0).round() as i32) };
            let heading = widget::row::with_children(vec![
                text("Sound").size(lume_ui::text::px(12.0)).font(cosmic::font::bold()).class(cosmic::style::Text::Color(look.fg)).into(),
                widget::Space::new().width(Length::Fill).into(),
                text(vol_pct).size(lume_ui::text::px(11.5)).class(cosmic::style::Text::Color(look.subtle_on_bubble())).into(),
            ])
            .align_y(Alignment::Center)
            .into();
            let out_bg = if look.dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.11)
            } else {
                Color::from_rgba(0.0, 0.0, 0.0, 0.07)
            };
            // On the glass the outputs' button is the glyph alone, as the sun of
            // Display (the approved preview): no disc around it.
            let glass = look.glass.is_some();
            let out_btn = mouse_area(
                container(kit::icon("speaker_3_fill", if glass { 18.0 } else { 13.0 }, look.fg))
                    .width(24)
                    .height(24)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: (!glass).then(|| out_bg.into()),
                        border: Border { radius: 12.0.into(), ..Default::default() },
                        ..Default::default()
                    }))),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Msg::OpenAudio);
            let card = group_card_section(
                look,
                self.edit_mode,
                "soundCard",
                heading,
                cc_slider(
                    look,
                    level,
                    kit::icon(left_name, if glass { 18.0 } else { 14.0 }, look.fg),
                    out_btn.into(),
                    Some(Msg::Mute),
                    Msg::VolumeDrag,
                    Msg::VolumeRelease,
                ),
            );
            push_section(&mut sections, &mut prev_bled, true, true, 0.0, card);
        }

        // "Edit Controls" / "Done" capsule (4 px closer than the row gap, as in the QML).
        let capsule = container(edit_controls(look, self.edit_mode))
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .padding(Padding { top: 0.0, right: BADGE_BLEED, bottom: 0.0, left: BADGE_BLEED })
            .into();
        push_section(&mut sections, &mut prev_bled, false, false, -4.0, capsule);

        // Edit Controls: removed controls ready to add back ("+").
        if self.edit_mode {
            push_section(&mut sections, &mut prev_bled, false, false, 0.0, self.add_controls_shelf(shared));
        }

        let main_col = container(widget::column::with_children(sections).spacing(0))
            .width(Length::Fill)
            .padding(Padding {
                top: CC_MARGIN - BADGE_BLEED,
                right: CC_MARGIN - BADGE_BLEED,
                bottom: CC_MARGIN,
                left: CC_MARGIN - BADGE_BLEED,
            });

        // Always keep `main_col` as layer 0 of the root stack so activating a
        // drag/resize gesture catcher never resets child widget state.
        let mut root_layers: Vec<Element<'a, Msg>> = vec![main_col.into()];
        if self.drag.is_some() || self.resize.is_some() {
            let interaction = if self.resize.is_some() {
                mouse::Interaction::ResizingHorizontally
            } else {
                mouse::Interaction::Grabbing
            };
            root_layers.push(
                mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill))
                    .interaction(interaction)
                    .on_move(|p| Msg::GridMove(Point::new(p.x - CC_MARGIN, p.y - CC_MARGIN)))
                    .on_release(Msg::GridRelease)
                    .on_exit(Msg::GestureExit)
                    .into(),
            );
        }

        stack(root_layers).width(Length::Fill).into()
    }

    /// Renders the 4-column free-layout tile grid directly from `slots`.
    fn grid_view<'a>(&'a self, shared: &Shared<'a>, num_rows: usize, slots: &[TileSlot]) -> Element<'a, Msg> {
        let grid_w = GRID_W + 2.0 * BADGE_BLEED;
        let grid_h = num_rows as f32 * TILE_H + num_rows.saturating_sub(1) as f32 * TILE_ROW_GAP + 2.0 * BADGE_BLEED;

        let mut layers: Vec<Element<'a, Msg>> = Vec::with_capacity(slots.len() + 2);
        layers.push(widget::Space::new().width(grid_w).height(grid_h).into());

        if !self.edit_mode {
            for &slot in slots {
                let o = slot_origin(slot.row, slot.col);
                layers.push(
                    pin(self.tile_view(shared, slot))
                        .x(o.x + BADGE_BLEED)
                        .y(o.y + BADGE_BLEED)
                        .overflow(true)
                        .into(),
                );
            }
            return stack(layers).width(grid_w).height(grid_h).into();
        }

        let now = Instant::now();
        let active_drag_id = self.drag.as_ref().filter(|d| d.active).map(|d| d.id);
        let pressed_id = self.drag.as_ref().filter(|d| !d.active).map(|d| d.id);
        let resizing_id = self.resize.map(|r| r.id);
        let hovered = if self.drag.is_none() && self.resize.is_none() {
            self.grid_cursor.and_then(|p| hit_test_grid(p, slots))
        } else {
            None
        };

        for &slot in slots {
            if active_drag_id == Some(slot.id) {
                continue;
            }
            let pos = self.tile_visual_pos(slot.id, slot.row, slot.col, now);
            let badge_hot = hovered == Some(GridHit::Badge(slot.id));
            let grip_hot = resizing_id == Some(slot.id) || matches!(hovered, Some(GridHit::Resize(id, ..)) if id == slot.id);
            let tile_hot = matches!(hovered, Some(GridHit::Tile(id, ..)) if id == slot.id);
            let tile_pressed = pressed_id == Some(slot.id);
            layers.push(
                pin(self.edit_tile_view(shared, slot, badge_hot, grip_hot, tile_hot, tile_pressed))
                    .x(pos.x)
                    .y(pos.y)
                    .overflow(true)
                    .into(),
            );
        }

        // Draw the actively dragged tile last (on top, opacity 0.85), glued to the pointer.
        // Pin inside the grid so resting draws avoid an extra transform, and put any
        // overhang past the grid edge into `motion::offset` (whose viewport expands 64 px).
        if let Some(drag) = self.drag.as_ref().filter(|d| d.active)
            && let Some(&base_slot) = drag.base.iter().find(|s| s.id == drag.id)
        {
            let draw_x = drag.pt.x - drag.grab.x;
            let draw_y = drag.pt.y - drag.grab.y;
            let max_x = (GRID_W - slot_width(base_slot.span)).max(0.0);
            let max_y = (grid_h - TILE_H - 2.0 * BADGE_BLEED).max(0.0);
            let pin_x = draw_x.clamp(0.0, max_x);
            let pin_y = draw_y.clamp(0.0, max_y);
            let el = self.edit_tile_view(shared, base_slot, false, false, false, true);
            layers.push(
                pin(widget::motion(el).opacity(0.85).offset(Vector::new(draw_x - pin_x, draw_y - pin_y)))
                    .x(pin_x)
                    .y(pin_y)
                    .overflow(true)
                    .into(),
            );
        }

        mouse_area(stack(layers).width(grid_w).height(grid_h))
            .interaction(self.grid_interaction(shared))
            .on_move(|p| Msg::GridMove(Point::new(p.x - BADGE_BLEED, p.y - BADGE_BLEED)))
            .on_press(Msg::GridPress)
            .on_release(Msg::GridRelease)
            .on_exit(Msg::GridExit)
            .into()
    }

    /// Edit Controls rendering of one tile: non-activating body, right-edge
    /// resize affordance bar, and top-left `(-5, -5)` "−" remove badge.
    fn edit_tile_view<'a>(
        &'a self,
        shared: &Shared<'a>,
        slot: TileSlot,
        badge_hot: bool,
        grip_hot: bool,
        tile_hot: bool,
        tile_pressed: bool,
    ) -> Element<'a, Msg> {
        let look = &shared.look;
        let toggled = tile_toggled(slot.id, shared);
        let subtitle = tile_subtitle(slot.id, shared);
        let compact = slot.span == 1;
        let tile_w = slot_width(slot.span);
        let icon_color = if toggled { Color::WHITE } else { look.fg };

        let bg = if compact && toggled {
            if tile_pressed {
                palette::over(look.accent, Color::BLACK, 0.08)
            } else if tile_hot {
                palette::over(look.accent, Color::WHITE, 0.08)
            } else {
                look.accent
            }
        } else if tile_pressed {
            tile_pressed_bg(look)
        } else if tile_hot {
            tile_hover(look)
        } else {
            tile_bg(look)
        };
        let edge = tile_edge(look, bg);

        let grip_col = if compact && toggled {
            palette::over(bg, Color::WHITE, if grip_hot { 0.85 } else { 0.50 })
        } else {
            palette::over(bg, look.fg_subtle, if grip_hot { 0.80 } else { 0.45 })
        };
        let grip_bar = container(
            container(widget::Space::new())
                .width(3.0)
                .height(18.0)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(grip_col.into()),
                    border: Border { radius: 1.5.into(), ..Default::default() },
                    ..Default::default()
                }))),
        )
        .width(tile_w)
        .height(TILE_H)
        .align_x(Alignment::End)
        .align_y(Alignment::Center)
        .padding(Padding { top: 0.0, right: 4.0, bottom: 0.0, left: 0.0 });

        let inner: Element<'a, Msg> = if compact {
            let icon = tile_icon(slot.id, shared, 24.0, icon_color);
            container(icon)
                .width(TILE_COL_W)
                .height(TILE_H)
                .center_x(TILE_COL_W)
                .center_y(TILE_H)
                .into()
        } else {
            let icon = tile_icon(slot.id, shared, 20.0, icon_color);
            let sub_text = if subtitle.is_empty() {
                if toggled { "On".to_string() } else { "Off".to_string() }
            } else {
                subtitle
            };
            let labels = container(
                widget::column::with_children(vec![
                    kit::fitted_title(slot.id.title(), 11.0, 10.5, cosmic::font::bold(), look.fg),
                    text(sub_text)
                        .size(lume_ui::text::px(10.0))
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(look.subtle_on_bubble()))
                        .into(),
                ])
                .spacing(0),
            )
            .width(Length::Fill)
            .clip(true);
            let disc_fill = if toggled { look.accent } else { disc_bg(look) };
            let disc_r = disc_radius(look);
            let disc = container(icon)
                .width(DISC_SIZE)
                .height(DISC_SIZE)
                .center_x(DISC_SIZE)
                .center_y(DISC_SIZE)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(disc_fill.into()),
                    border: Border { radius: disc_r.into(), ..Default::default() },
                    ..Default::default()
                })));
            container(widget::row::with_children(vec![disc.into(), labels.into()]).spacing(9).align_y(Alignment::Center))
                .width(tile_w)
                .height(TILE_H)
                .align_y(Alignment::Center)
                .padding(Padding { top: 0.0, right: TEXT_PAD_R, bottom: 0.0, left: DISC_INSET })
                .into()
        };

        let tile_r = tile_radius(look);
        let body = container(stack![inner, grip_bar].width(tile_w).height(TILE_H))
            .width(tile_w)
            .height(TILE_H)
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: tile_r.into(), width: 1.0, color: edge },
                ..Default::default()
            })));

        let outer_w = tile_w + 2.0 * BADGE_BLEED;
        let outer_h = TILE_H + 2.0 * BADGE_BLEED;
        stack![
            container(body).width(outer_w).height(outer_h).padding(BADGE_BLEED),
            pin(remove_badge(look, badge_hot))
                .x(BADGE_BLEED - BADGE_OFFSET)
                .y(BADGE_BLEED - BADGE_OFFSET)
                .overflow(true),
        ]
        .width(outer_w)
        .height(outer_h)
        .into()
    }

    /// "Add Controls" shelf below the capsule while editing (`ControlCenter.qml` lines 974-1043).
    fn add_controls_shelf<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let hidden = self.addable_controls();

        let title: Element<'a, Msg> = text("Add Controls")
            .size(lume_ui::text::px(12.0))
            .font(cosmic::font::bold())
            .class(cosmic::style::Text::Color(look.fg))
            .into();

        let body: Element<'a, Msg> = if hidden.is_empty() {
            text("Every control is in Control Center. Use \u{2212} to remove one.")
                .size(lume_ui::text::px(11.0))
                .wrapping(Wrapping::Word)
                .width(Length::Fill)
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into()
        } else {
            let chips: Vec<Element<'a, Msg>> = hidden
                .into_iter()
                .map(|key| {
                    let row = widget::row::with_children(vec![
                        control_icon(key, shared, 15.0, look.fg),
                        text(control_label(key))
                            .size(lume_ui::text::px(11.0))
                            .font(cosmic::font::semibold())
                            .wrapping(Wrapping::None)
                            .class(cosmic::style::Text::Color(look.fg))
                            .into(),
                        kit::icon("plus", (14.0 * F7_SCALE).round(), look.accent),
                    ])
                    .spacing(6)
                    .align_y(Alignment::Center);

                    widget::button::custom(container(row).height(32).padding([0, 10]).align_y(Alignment::Center))
                        .padding(0)
                        .class(add_chip_button_class(look))
                        .on_press(Msg::ShowControl(key))
                        .into()
                })
                .collect();

            widget::row::with_children(chips).spacing(8).width(Length::Fill).wrap().into()
        };

        container(widget::column::with_children(vec![title, body]).spacing(8).width(Length::Fill))
            .width(Length::Fill)
            .padding(Padding { top: 0.0, right: BADGE_BLEED, bottom: 0.0, left: BADGE_BLEED })
            .into()
    }

    fn tile_view<'a>(&'a self, shared: &Shared<'a>, slot: TileSlot) -> Element<'a, Msg> {
        let look = &shared.look;
        let toggled = tile_toggled(slot.id, shared);
        let subtitle = tile_subtitle(slot.id, shared);
        let compact = slot.span == 1;
        let icon_color = if toggled { Color::WHITE } else { look.fg };

        if compact {
            let icon = tile_icon(slot.id, shared, 24.0, icon_color);
            let on_press = if slot.id == TileId::Wifi { Msg::OpenWifi } else { Msg::Activate(slot.id) };
            let button = widget::button::custom(container(icon).width(TILE_COL_W).height(TILE_H).center_x(TILE_COL_W).center_y(TILE_H))
                .width(TILE_COL_W)
                .height(TILE_H)
                .padding(0)
                .class(tile_button_class(look, toggled, tile_radius(look)))
                .on_press(on_press);
            // On the glass: a bubble, lit in the tile's colour while on.
            return match look.glass {
                Some(g) if toggled => {
                    lume_ui::relief::relief(button, g.lit_disc(tile_active_color(slot.id, look)), tile_radius(look)).into()
                }
                _ => kit::bubble(look, tile_radius(look), button),
            };
        }

        let wide_w = TILE_COL_W * 2.0 + TILE_GAP;
        let icon = tile_icon(slot.id, shared, 20.0, icon_color);
        let sub_text = if subtitle.is_empty() {
            if toggled { "On".to_string() } else { "Off".to_string() }
        } else {
            subtitle
        };
        let labels = container(
            widget::column::with_children(vec![
                // A step smaller where a language's title does not fit, an
                // ellipsis only past that.
                kit::fitted_title(slot.id.title(), 11.0, 10.5, cosmic::font::bold(), look.fg),
                text(sub_text)
                    .size(lume_ui::text::px(10.0))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.subtle_on_bubble()))
                    .into(),
            ])
            .spacing(0),
        )
        .width(Length::Fill)
        .clip(true);

        // macOS Wi-Fi tile (`CcCard.qml` `discClickable`): clicking the icon disc
        // toggles the Wi-Fi radio, while clicking the rest opens the Wi-Fi island.
        if slot.id == TileId::Wifi {
            let bg = tile_bg(look);
            let edge = tile_edge(look, bg);
            let disc = widget::button::custom(
                container(icon).width(DISC_SIZE).height(DISC_SIZE).center_x(DISC_SIZE).center_y(DISC_SIZE),
            )
            .width(DISC_SIZE)
            .height(DISC_SIZE)
            .padding(0)
            .class(disc_button_class(look, toggled))
            .on_press(Msg::WifiToggle);
            let disc = kit::disc(look, disc_radius(look), toggled.then(|| tile_active_color(slot.id, look)), disc);

            let body_btn = widget::button::custom(
                container(labels)
                    .width(Length::Fill)
                    .height(TILE_H)
                    .align_y(Alignment::Center)
                    .padding(Padding { top: 0.0, right: TEXT_PAD_R, bottom: 0.0, left: 9.0 }),
            )
            .width(Length::Fill)
            .height(TILE_H)
            .padding(0)
            .class(wifi_body_button_class(look))
            .on_press(Msg::OpenWifi);

            let glass = look.glass.is_some();
            let tile_r = tile_radius(look);
            let tile = container(
                widget::row::with_children(vec![
                    widget::Space::new().width(DISC_INSET).into(),
                    disc,
                    body_btn.into(),
                ])
                .align_y(Alignment::Center),
            )
            .width(wide_w)
            .height(TILE_H)
            .clip(!glass)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                // On the glass the bubble under it is the tile.
                background: (!glass).then(|| bg.into()),
                border: if glass {
                    Border::default()
                } else {
                    Border { radius: tile_r.into(), width: 1.0, color: edge }
                },
                ..Default::default()
            })));
            return kit::bubble(look, tile_r, tile);
        }

        let active_col = tile_active_color(slot.id, look);
        let glass = look.glass.is_some();
        let disc_fill = if toggled { active_col } else { disc_bg(look) };
        let disc_r = disc_radius(look);
        let disc = container(icon)
            .width(DISC_SIZE)
            .height(DISC_SIZE)
            .center_x(DISC_SIZE)
            .center_y(DISC_SIZE)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                // On the glass the disc's relief is under it.
                background: (!glass).then(|| disc_fill.into()),
                border: Border { radius: disc_r.into(), ..Default::default() },
                ..Default::default()
            })));
        let disc = kit::disc(look, disc_r, toggled.then_some(active_col), disc);

        let content = container(
            widget::row::with_children(vec![disc, labels.into()])
                .spacing(9)
                .align_y(Alignment::Center),
        )
        .width(wide_w)
        .height(TILE_H)
        .align_y(Alignment::Center)
        .padding(Padding { top: 0.0, right: TEXT_PAD_R, bottom: 0.0, left: DISC_INSET });

        let button = widget::button::custom(content)
            .width(wide_w)
            .height(TILE_H)
            .padding(0)
            .class(tile_button_class(look, false, tile_radius(look)))
            .on_press(Msg::Activate(slot.id));
        kit::bubble(look, tile_radius(look), button)
    }

    fn audio_view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let a = &shared.sv.audio;

        let back_btn = widget::button::custom(
            container(kit::icon("chevron_left", (15.0 * F7_SCALE).round(), look.fg))
                .width(35)
                .height(35)
                .center_x(35)
                .center_y(35),
        )
        .width(35)
        .height(35)
        .padding(0)
        .class(cc_circle_button_class(look))
        .on_press(Msg::Back);

        let header = widget::row::with_children(vec![
            back_btn.into(),
            container(
                text("Audio")
                    .size(lume_ui::text::px(16.0))
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(look.fg)),
            )
            .width(Length::Fill)
            .center_x(Length::Fill)
            .into(),
            widget::Space::new().width(35).height(1).into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center);

        let section = container(text("Output").size(lume_ui::text::px(13.0)).class(cosmic::style::Text::Color(look.fg_subtle)))
            .padding(Padding { top: 0.0, right: 0.0, bottom: 0.0, left: 5.0 });

        // Pin the default sink at the top of the list (AudioView.qml).
        let mut ordered: Vec<&audio::Sink> = Vec::with_capacity(a.sinks.len());
        for s in &a.sinks {
            if s.name == a.default {
                ordered.insert(0, s);
            } else {
                ordered.push(s);
            }
        }

        let list: Element<'a, Msg> = if ordered.is_empty() {
            container(text("No output available").size(lume_ui::text::px(14.0)).class(cosmic::style::Text::Color(look.fg_subtle)))
                .width(Length::Fill)
                .height(Length::Fill)
                .center_x(Length::Fill)
                .center_y(Length::Fill)
                .into()
        } else {
            let rows: Vec<Element<'a, Msg>> = ordered
                .into_iter()
                .map(|s| {
                    let is_current = s.name == a.default;
                    let (ic_name, is_f7) = sink_icon(&s.name, &shared.sv.bt);
                    let ic_size = if is_f7 { (23.0 * F7_SCALE).round() } else { 22.0 };
                    let mut items: Vec<Element<'a, Msg>> = vec![
                        kit::icon(ic_name, ic_size, look.fg),
                        container(
                            text(s.description.clone())
                                .size(lume_ui::text::px(15.0))
                                .font(if is_current { cosmic::font::semibold() } else { cosmic::font::default() })
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(look.fg)),
                        )
                        .width(Length::Fill)
                        .clip(true)
                        .into(),
                    ];
                    if is_current {
                        items.push(kit::icon("checkmark_alt", (20.0 * F7_SCALE).round(), look.accent));
                    }
                    let row = container(widget::row::with_children(items).spacing(10).align_y(Alignment::Center))
                        .width(Length::Fill)
                        .height(55)
                        .align_y(Alignment::Center)
                        .padding([0, 15]);
                    widget::button::custom(row)
                        .width(Length::Fill)
                        .height(55)
                        .padding(0)
                        .class(audio_row_button_class(look))
                        .on_press(Msg::SetSink(s.name.clone()))
                        .into()
                })
                .collect();
            fast_wheel::fast_wheel(widget::column::with_children(rows).spacing(5).width(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .animations(shared.animations)
                .into()
        };

        container(
            widget::column::with_children(vec![header.into(), section.into(), list])
                .spacing(13)
                .height(Length::Fill),
        )
        .width(Length::Fill)
        .height(AUDIO_VIEW_H)
        .padding(18)
        .into()
    }
}

/// The "−" removal badge drawn at `(-5, -5)` on tiles and group cards while editing
/// (`CcCard.qml` lines 373-397 / `CcGroupCard.qml` lines 87-111).
fn remove_badge<'a>(look: &Look, hovered: bool) -> Element<'a, Msg> {
    let base = if hovered { palette::over(look.hover, look.fg, 0.08) } else { look.hover };
    let edge = palette::over(base, look.fg, if look.dark { 0.14 } else { 0.12 });
    let fg = look.fg;
    let dash = container(widget::Space::new())
        .width(8.0)
        .height(1.6)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(fg.into()),
            border: Border { radius: 0.8.into(), ..Default::default() },
            ..Default::default()
        })));
    container(dash)
        .width(BADGE_SIZE)
        .height(BADGE_SIZE)
        .center_x(BADGE_SIZE)
        .center_y(BADGE_SIZE)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(base.into()),
            border: Border { radius: (BADGE_SIZE / 2.0).into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

/// The "Edit Controls" / "Done" capsule: 24 px tall, fully round, an 11 px
/// demi-bold label; accent fill with white text (`fgOnAccent`) while editing.
fn edit_controls<'a>(look: &Look, editing: bool) -> Element<'a, Msg> {
    let (label, fg, fill, hover, pressed, edge) = if editing {
        (
            "Done",
            Color::WHITE,
            look.accent,
            palette::over(look.accent, Color::WHITE, 0.08),
            palette::over(look.accent, Color::BLACK, 0.08),
            palette::over(look.accent, Color::WHITE, if look.dark { 0.25 } else { 0.15 }),
        )
    } else {
        (
            "Edit Controls",
            look.fg,
            look.pill,
            look.hover,
            palette::over(look.hover, look.fg, 0.06),
            look.pill_edge,
        )
    };
    let style = move |bg: Color| cosmic::widget::button::Style {
        background: Some(Background::Color(bg)),
        border_radius: 12.0.into(),
        border_width: 1.0,
        border_color: edge,
        text_color: Some(fg),
        ..Default::default()
    };
    let button = widget::button::custom(
        container(text(label).size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(fg)))
            .height(24)
            .padding([0, 12])
            .align_y(Alignment::Center),
    )
    .padding(0);
    // On the glass: a bubble of it (lit in the accent while editing), the
    // button only a veil under the pointer.
    if let Some(g) = look.glass {
        let veil = glass_button_class(look, 12.0, fg);
        let relief = if editing { g.lit_disc(look.accent) } else { g.bubble };
        return lume_ui::relief::relief(button.class(veil).on_press(Msg::EditControls), relief, 12.0).into();
    }
    button
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(fill)),
            disabled: Box::new(move |_| style(fill)),
            hovered: Box::new(move |_, _| style(hover)),
            pressed: Box::new(move |_, _| style(pressed)),
        })
        .on_press(Msg::EditControls)
        .into()
}

/// Sends a media transport command to the background MPRIS worker.
fn send_media(cmd: media::Command) {
    if let Some(tx) = crate::MEDIA_TX.get() {
        let _ = tx.send(cmd);
    }
}

/// LumeOS semantic active tile accent (`htmlTahoeControlCenter`: amber for
/// Night Light / Always Active, indigo for Do Not Disturb, accent for others).
fn tile_active_color(id: TileId, look: &Look) -> Color {
    match id {
        TileId::NightLight | TileId::Caffeine => Color::from_rgb8(0xFF, 0x9F, 0x0A),
        TileId::Dnd => Color::from_rgb8(0x5E, 0x5C, 0xE6),
        _ => look.accent,
    }
}

/// The Now Playing card's padding on the cover's side: the room between
/// the card's edge and the cover.
const MEDIA_INSET: f32 = 12.0;
/// A transport button's square, and the next button's glyph in it.
const MEDIA_BUTTON: f32 = 30.0;
const MEDIA_NEXT_GLYPH: f32 = 14.0;
/// The card's padding on the buttons' side: the ⏭ glyph (not its button's
/// square) as far from the card's edge as the cover is on the other side
/// (Gabriel, 21/12; the preview's `MIDIA_DX`).
const MEDIA_INSET_END: f32 = MEDIA_INSET - (MEDIA_BUTTON - MEDIA_NEXT_GLYPH) / 2.0;

/// LumeOS Now Playing floating card (`htmlTahoeControlCenter` `.cc-media-card`).
fn media_card<'a>(look: &Look, shared: &Shared<'a>) -> Element<'a, Msg> {
    let player = shared.media.current();
    let (title, artist, playing) = match player {
        Some(p) if !p.title.is_empty() => (
            p.title.as_str(),
            if p.artist.is_empty() { "Media Player" } else { p.artist.as_str() },
            p.playing,
        ),
        Some(p) => ("Media Player", "Open Dynamic Island", p.playing),
        None => ("Not Playing", "Open Dynamic Island", false),
    };
    let art_bg = Color::from_rgb8(0xFF, 0x5E, 0x62);
    let glass = look.glass.is_some();
    let art = container(kit::icon("music_note", 16.0, Color::WHITE))
        .width(38)
        .height(38)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: (!glass).then(|| art_bg.into()),
            border: Border { radius: 11.0.into(), ..Default::default() },
            ..Default::default()
        })));
    // On the glass the cover has the relief of a lit disc (`.capa`).
    let art: Element<'a, Msg> = match look.glass {
        Some(g) => lume_ui::relief::relief(art, g.lit_disc(art_bg), 10.0).into(),
        None => art.into(),
    };

    // A long title or artist ends in an ellipsis before the buttons.
    let one_line = Ellipsize::End(EllipsizeHeightLimit::Lines(1));
    let meta = container(
        widget::column::with_children(vec![
            text(title)
                .size(lume_ui::text::px(12.5))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .width(Length::Fill)
                .ellipsize(one_line)
                .class(cosmic::style::Text::Color(look.fg))
                .into(),
            text(artist)
                .size(lume_ui::text::px(11.0))
                .wrapping(Wrapping::None)
                .width(Length::Fill)
                .ellipsize(one_line)
                .class(cosmic::style::Text::Color(look.subtle_on_bubble()))
                .into(),
        ])
        .spacing(1),
    )
    .width(Length::Fill)
    .clip(true);

    let top = mouse_area(
        widget::row::with_children(vec![art, meta.into()])
            .spacing(10)
            .align_y(Alignment::Center),
    )
    .interaction(mouse::Interaction::Pointer)
    .on_press(Msg::OpenIsland);

    let ctrl_btn = |icon_name: &'static str, size: f32, msg: Msg| -> Element<'a, Msg> {
        let fg = look.fg;
        let hov = tile_hover(look);
        let prs = tile_pressed_bg(look);
        let style = move |bg: Option<Color>| widget::button::Style {
            background: bg.map(Background::Color),
            border_radius: 15.0.into(),
            text_color: Some(fg),
            icon_color: Some(fg),
            ..Default::default()
        };
        widget::button::custom(
            container(kit::icon(icon_name, size, fg))
                .width(MEDIA_BUTTON)
                .height(MEDIA_BUTTON)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(None)),
            disabled: Box::new(move |_| style(None)),
            hovered: Box::new(move |_, _| style(Some(hov))),
            pressed: Box::new(move |_, _| style(Some(prs))),
        })
        .on_press(msg)
        .into()
    };

    let play_icon = if playing { "pause_fill" } else { "play_fill" };
    let ctrls = widget::row::with_children(vec![
        ctrl_btn("backward_fill", 14.0, Msg::MediaPrev),
        ctrl_btn(play_icon, 16.0, Msg::MediaPlayPause),
        ctrl_btn("forward_fill", MEDIA_NEXT_GLYPH, Msg::MediaNext),
    ])
    .spacing(6)
    .align_y(Alignment::Center);

    let bg = tile_bg(look);
    let edge = tile_edge(look, bg);
    let radius = group_radius(look);
    let card = container(
        widget::row::with_children(vec![
            container(top).width(Length::Fill).into(),
            ctrls.into(),
        ])
        .spacing(8)
        .align_y(Alignment::Center),
    )
    .width(Length::Fill)
    .padding(Padding { top: 10.0, bottom: 10.0, left: MEDIA_INSET, right: MEDIA_INSET_END })
    .clip(!glass)
    .class(cosmic::style::Container::Custom(Box::new(move |_| module_style(glass, bg, edge, radius))));
    let card = kit::bubble(look, radius, card);

    container(card)
        .width(Length::Fill)
        .padding(Padding { top: 0.0, right: BADGE_BLEED, bottom: 0.0, left: BADGE_BLEED })
        .into()
}

/// Group card (`CcGroupCard.qml`, Display / Sound) wrapped with `BADGE_BLEED`
/// and a clickable top-left "−" removal badge while editing.
fn group_card_section<'a>(
    look: &Look,
    editing: bool,
    control_key: &'static str,
    heading: Element<'a, Msg>,
    body: Element<'a, Msg>,
) -> Element<'a, Msg> {
    let card = container(group_card(look, heading, body)).width(Length::Fill).padding(BADGE_BLEED);
    if !editing {
        return card.into();
    }
    let badge_hit = mouse_area(
        container(remove_badge(look, false)).padding(Padding {
            top: BADGE_BLEED - BADGE_OFFSET,
            right: BADGE_HIT_PAD,
            bottom: BADGE_HIT_PAD,
            left: BADGE_BLEED - BADGE_OFFSET,
        }),
    )
    .interaction(mouse::Interaction::Pointer)
    .on_press(Msg::HideControl(control_key));

    stack![card, pin(badge_hit).x(0.0).y(0.0).overflow(true)].width(Length::Fill).into()
}

/// Inner plate matching `CcGroupCard.qml` (Display / Sound slider cards).
fn group_card<'a>(look: &Look, heading: Element<'a, Msg>, body: Element<'a, Msg>) -> Element<'a, Msg> {
    let bg = tile_bg(look);
    let edge = tile_edge(look, bg);
    let glass = look.glass.is_some();
    let radius = group_radius(look);
    let card = container(widget::column::with_children(vec![heading, body]).spacing(if glass { 6 } else { 2 }))
        .width(Length::Fill)
        .padding(if glass { Padding::from([11, 14]) } else { Padding::from([10, 18]) })
        .clip(!glass)
        .class(cosmic::style::Container::Custom(Box::new(move |_| module_style(glass, bg, edge, radius))));
    kit::bubble(look, radius, card)
}

/// A module's plate: flat with its hairline, or, on the glass, nothing (the
/// bubble under it is the plate).
fn module_style(glass: bool, bg: Color, edge: Color, radius: f32) -> container::Style {
    if glass {
        container::Style::default()
    } else {
        container::Style {
            background: Some(bg.into()),
            border: Border { radius: radius.into(), width: 1.0, color: edge },
            ..Default::default()
        }
    }
}

/// Slider row inside a [`group_card`] (`CcSlider.qml` end-icon layout), reusing
/// `lume_ui::shell::slider`'s track/knob style without double-padding the plate.
fn cc_slider<'a>(
    look: &Look,
    value: f32,
    left_icon: Element<'a, Msg>,
    right_icon: Element<'a, Msg>,
    on_left: Option<Msg>,
    on_change: impl Fn(f32) -> Msg + 'a,
    on_release: Msg,
) -> Element<'a, Msg> {
    let left: Element<'a, Msg> = match on_left {
        Some(m) => mouse_area(left_icon).interaction(mouse::Interaction::Pointer).on_press(m).into(),
        None => left_icon,
    };
    let s = shell_slider::tahoe::slider(0.0..=1.0, value.clamp(0.0, 1.0), on_change, *look)
        .step(0.01_f32)
        .on_release(on_release);
    if look.glass.is_some() {
        // The approved preview's slider: [icon] [track] [icon], both icons
        // off the track in slots alike, centred on it; the left one's click
        // still mutes. Only the track takes the drag, 24 tall.
        let slot = |icon: Element<'a, Msg>| -> Element<'a, Msg> { container(icon).width(24).center_x(24).into() };
        return widget::row::with_children(vec![slot(left), container(s).width(Length::Fill).into(), slot(right_icon)])
            .spacing(10)
            .height(shell_slider::tahoe::GLASS_TOUCH_H)
            .align_y(Alignment::Center)
            .into();
    }
    widget::row::with_children(vec![
        container(left).width(18).center_x(18).into(),
        container(s).width(Length::Fill).into(),
        container(right_icon).width(22).center_x(22).into(),
    ])
    .spacing(10)
    .height(30)
    .align_y(Alignment::Center)
    .into()
}

/// Icon for any Control Center control (`ControlCenter.qml`: `controlIcon`).
fn control_icon(key: &str, shared: &Shared<'_>, size: f32, color: Color) -> Element<'static, Msg> {
    let f7 = (size * F7_SCALE).round();
    match key {
        "displayCard" => kit::icon("sun_max_fill", f7, color),
        "soundCard" => kit::icon("speaker_3_fill", f7, color),
        other => match TileId::from_key(other) {
            Some(id) => tile_icon(id, shared, size, color),
            None => kit::icon("xmark", f7, color),
        },
    }
}

fn tile_icon(id: TileId, shared: &Shared<'_>, size: f32, color: Color) -> Element<'static, Msg> {
    let f7 = (size * F7_SCALE).round();
    match id {
        TileId::Wifi => kit::icon(if shared.sv.net.wifi_enabled { "wifi" } else { "wifi_slash" }, f7, color),
        TileId::PowerMode => kit::icon("speedometer", f7, color),
        TileId::NightLight => {
            kit::icon(if shared.sv.bluelight.enabled { "moon_fill" } else { "moon" }, f7, color)
        }
        TileId::DarkStyle => kit::icon("circle_lefthalf_fill", f7, color),
        TileId::Cast => {
            let name = if shared.sv.cast.casting { "rectangle_fill_on_rectangle_fill" } else { "rectangle_on_rectangle" };
            kit::icon(name, f7, color)
        }
        TileId::Caffeine => kit::icon("coffee", size, color),
        TileId::Airplane => kit::icon("airplane", f7, color),
        TileId::Dnd => {
            let name = if dnd_on(shared) { "bell_slash" } else { "bell" };
            kit::icon(name, f7, color)
        }
        TileId::Keyboard => kit::icon("keyboard", f7, color),
    }
}

fn tile_toggled(id: TileId, shared: &Shared<'_>) -> bool {
    match id {
        TileId::Wifi => shared.sv.net.wifi_enabled && shared.sv.net.wifi_connected,
        TileId::PowerMode => false,
        TileId::NightLight => shared.sv.bluelight.enabled,
        TileId::DarkStyle => shared.look.dark,
        TileId::Cast => shared.sv.cast.running,
        TileId::Caffeine => shared.sv.caffeine.active,
        TileId::Airplane => shared.sv.airplane.enabled,
        TileId::Dnd => dnd_on(shared),
        TileId::Keyboard => false,
    }
}

/// Do Not Disturb, as the Rust notification server holds it (in memory);
/// off while the QML runs the notifications.
fn dnd_on(shared: &Shared<'_>) -> bool {
    shared.sv.pieces.owns("notifications") && shared.sv.notifications.dnd
}

fn tile_subtitle(id: TileId, shared: &Shared<'_>) -> String {
    match id {
        TileId::Wifi => {
            if !shared.sv.net.wifi_enabled {
                "Off".into()
            } else if shared.sv.net.wifi_connected && !shared.sv.net.ssid.is_empty() {
                shared.sv.net.ssid.clone()
            } else {
                "Not Connected".into()
            }
        }
        TileId::PowerMode => capitalize_profile(&shared.sv.power.profile),
        // A button, never on or off.
        TileId::Keyboard => "On-Screen".into(),
        _ => String::new(),
    }
}

fn capitalize_profile(profile: &str) -> String {
    let p = if profile.is_empty() { "balanced" } else { profile };
    let mut chars = p.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// Cycles power profiles in `ControlCenter.qml`'s order, constrained to offered profiles when known.
fn next_power_profile(current: &str, offered: &[String]) -> &'static str {
    const ORDER: [&str; 3] = ["power-saver", "balanced", "performance"];
    let available: Vec<&'static str> = ORDER
        .iter()
        .copied()
        .filter(|p| offered.is_empty() || offered.iter().any(|o| o == p))
        .collect();
    let list: &[&'static str] = if available.is_empty() { &ORDER } else { &available };
    let next_idx = list.iter().position(|&p| p == current).map(|i| (i + 1) % list.len()).unwrap_or(0);
    list[next_idx]
}

/// Maps a PipeWire sink name to `(symbol_name, is_f7)` (mirrors `Bluetooth.sinkIcon`).
fn sink_icon(name: &str, bt: &bluetooth::State) -> (&'static str, bool) {
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("bluez") {
        let is_buds = bt.connected.iter().any(|d| {
            let n = d.name.to_ascii_lowercase();
            !d.mac.is_empty()
                && n.contains("buds")
                && lower.contains(&d.mac.to_ascii_lowercase().replace(':', "_"))
        });
        if is_buds {
            return ("airpods", false);
        }
        return ("bluetooth", false);
    }
    if lower.contains("headphone") || lower.contains("headset") {
        return ("headphones", true);
    }
    if lower.contains("hdmi") || lower.contains("displayport") {
        return ("tv", false);
    }
    if lower.contains(".usb-") || lower.contains("_usb") {
        return if lower.contains("speaker") { ("speaker_2_fill", true) } else { ("headphones", true) };
    }
    if lower.contains("speaker") {
        return ("device_laptop", true);
    }
    ("speaker_2_fill", true)
}

// --- Palette-derived flat, opaque colours (no blur, no glass) ---

/// Tile and group-card resting fill (`Theme.qml`: `ccCardBg` × `ccTileShade`).
fn tile_bg(look: &Look) -> Color {
    if look.dark {
        palette::over(look.card.bg, look.fg, 0.055)
    } else {
        look.pill
    }
}

fn tile_hover(look: &Look) -> Color {
    if look.dark {
        palette::over(look.card.bg, look.fg, 0.11)
    } else {
        palette::over(look.pill, look.fg, 0.055)
    }
}

fn tile_pressed_bg(look: &Look) -> Color {
    if look.dark {
        palette::over(look.card.bg, look.fg, 0.155)
    } else {
        palette::over(look.pill, look.fg, 0.105)
    }
}

fn tile_edge(look: &Look, fill: Color) -> Color {
    palette::over(fill, look.fg, if look.dark { 0.085 } else { 0.085 })
}

fn disc_bg(look: &Look) -> Color {
    palette::over(tile_bg(look), look.fg, if look.dark { 0.12 } else { 0.14 })
}

fn disc_hover(look: &Look) -> Color {
    palette::over(tile_bg(look), look.fg, if look.dark { 0.18 } else { 0.20 })
}

fn disc_pressed(look: &Look) -> Color {
    palette::over(tile_bg(look), look.fg, if look.dark { 0.23 } else { 0.26 })
}

fn button_style(bg: Color, edge: Color, radius: f32, fg: Color) -> widget::button::Style {
    let mut s = widget::button::Style::new();
    s.background = Some(Background::Color(bg));
    s.border_radius = radius.into();
    s.border_width = 1.0;
    s.border_color = edge;
    s.text_color = Some(fg);
    s.icon_color = Some(fg);
    s
}

fn add_chip_button_class(look: &Look) -> cosmic::style::Button {
    let (base, hov, prs, edge, fg) = (
        look.pill,
        look.hover,
        palette::over(look.hover, look.fg, 0.06),
        look.pill_edge,
        look.fg,
    );
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| button_style(base, edge, 16.0, fg)),
        disabled: Box::new(move |_| button_style(base, edge, 16.0, fg)),
        hovered: Box::new(move |_, _| button_style(hov, edge, 16.0, fg)),
        pressed: Box::new(move |_, _| button_style(prs, edge, 16.0, fg)),
    }
}

/// A button over a bubble or a disc of the popups' glass: no plate of its
/// own (the relief under it is), a veil under the pointer and pressed.
fn glass_button_class(look: &Look, radius: f32, fg: Color) -> cosmic::style::Button {
    let (hov, prs) = (look.card.row_hover, look.card.row_pressed);
    let mk = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = radius.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(None)),
        disabled: Box::new(move |_| mk(None)),
        hovered: Box::new(move |_, _| mk(Some(hov))),
        pressed: Box::new(move |_, _| mk(Some(prs))),
    }
}

fn tile_button_class(look: &Look, toggled: bool, radius: f32) -> cosmic::style::Button {
    if look.glass.is_some() {
        return glass_button_class(look, radius, if toggled { Color::WHITE } else { look.fg });
    }
    let (base, hov, prs, fg) = if toggled {
        (
            look.accent,
            palette::over(look.accent, Color::WHITE, 0.08),
            palette::over(look.accent, Color::BLACK, 0.08),
            Color::WHITE,
        )
    } else {
        (tile_bg(look), tile_hover(look), tile_pressed_bg(look), look.fg)
    };
    let edge_base = tile_edge(look, base);
    let edge_hov = tile_edge(look, hov);
    let edge_prs = tile_edge(look, prs);
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| button_style(base, edge_base, radius, fg)),
        disabled: Box::new(move |_| button_style(base, edge_base, radius, fg)),
        hovered: Box::new(move |_, _| button_style(hov, edge_hov, radius, fg)),
        pressed: Box::new(move |_, _| button_style(prs, edge_prs, radius, fg)),
    }
}

fn disc_button_class(look: &Look, toggled: bool) -> cosmic::style::Button {
    if look.glass.is_some() {
        return glass_button_class(look, disc_radius(look), if toggled { Color::WHITE } else { look.fg });
    }
    let (base, hov, prs, fg) = if toggled {
        (
            look.accent,
            palette::over(look.accent, Color::WHITE, 0.08),
            palette::over(look.accent, Color::BLACK, 0.08),
            Color::WHITE,
        )
    } else {
        (disc_bg(look), disc_hover(look), disc_pressed(look), look.fg)
    };
    let radius = disc_radius(look);
    let mk = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = radius.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(base)),
        disabled: Box::new(move |_| mk(base)),
        hovered: Box::new(move |_, _| mk(hov)),
        pressed: Box::new(move |_, _| mk(prs)),
    }
}

fn wifi_body_button_class(look: &Look) -> cosmic::style::Button {
    let fg = look.fg;
    let (hov, prs) = if look.glass.is_some() {
        (look.card.row_hover, look.card.row_pressed)
    } else {
        (tile_hover(look), tile_pressed_bg(look))
    };
    let mk = move |bg: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = [0.0, TILE_H / 2.0, TILE_H / 2.0, 0.0].into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(None)),
        disabled: Box::new(move |_| mk(None)),
        hovered: Box::new(move |_, _| mk(Some(hov))),
        pressed: Box::new(move |_, _| mk(Some(prs))),
    }
}

fn cc_circle_button_class(look: &Look) -> cosmic::style::Button {
    let (base, hov, prs, fg) = (tile_bg(look), tile_hover(look), tile_pressed_bg(look), look.fg);
    let edge = palette::over(base, look.fg, if look.dark { 0.15 } else { 0.10 });
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| button_style(base, edge, 17.5, fg)),
        disabled: Box::new(move |_| button_style(base, edge, 17.5, fg)),
        hovered: Box::new(move |_, _| button_style(hov, edge, 17.5, fg)),
        pressed: Box::new(move |_, _| button_style(prs, edge, 17.5, fg)),
    }
}

fn audio_row_button_class(look: &Look) -> cosmic::style::Button {
    let (base, hov, prs, fg) = (tile_bg(look), tile_hover(look), tile_pressed_bg(look), look.fg);
    let edge = palette::over(base, look.fg, if look.dark { 0.15 } else { 0.10 });
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| button_style(base, edge, 18.0, fg)),
        disabled: Box::new(move |_| button_style(base, edge, 18.0, fg)),
        hovered: Box::new(move |_, _| button_style(hov, edge, 18.0, fg)),
        pressed: Box::new(move |_, _| button_style(prs, edge, 18.0, fg)),
    }
}

/// Runs a command detached, out of the bar's cgroup (`detached::launch`).
async fn spawn_detached(prog: String, args: Vec<String>) {
    lume_shell_core::detached::launch(&prog, &args);
}

/// Fallback backlight write when dragging before the initial `brightness::outputs()` returns.
async fn set_internal_backlight(v: f32) {
    let pct = (v.clamp(0.0, 1.0) * 100.0).round() as i32;
    let res = tokio::process::Command::new("brightnessctl")
        .args(["set", &format!("{pct}%"), "-q"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await;
    if let Err(err) = res {
        log::warn!("cc: brightnessctl failed: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn slot(id: TileId, row: usize, col: usize, span: usize) -> TileSlot {
        TileSlot { id, row, col, span }
    }

    fn find_slot(slots: &[TileSlot], id: TileId) -> TileSlot {
        *slots.iter().find(|s| s.id == id).expect("tile present in layout")
    }

    fn tmp_settings_path(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("lume-cc-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("settings.json")
    }

    #[test]
    fn fits_bounds_and_occupancy() {
        let mut occ = HashSet::new();
        assert!(fits(&occ, 0, 0, 2));
        assert!(fits(&occ, 0, 2, 2));
        assert!(fits(&occ, 0, 3, 1));
        assert!(!fits(&occ, 0, 3, 2));
        assert!(!fits(&occ, -1, 0, 1));
        assert!(!fits(&occ, 0, -1, 1));
        assert!(!fits(&occ, 0, 0, 0));

        mark(&mut occ, 0, 1, 2);
        assert!(fits(&occ, 0, 0, 1));
        assert!(!fits(&occ, 0, 0, 2));
        assert!(!fits(&occ, 0, 1, 1));
        assert!(!fits(&occ, 0, 2, 1));
        assert!(fits(&occ, 0, 3, 1));
        assert!(fits(&occ, 1, 1, 2));
    }

    #[test]
    fn first_free_respects_span_and_gaps() {
        let mut occ = HashSet::new();
        assert_eq!(first_free(&occ, 2), (0, 0));

        // Occupy (0, 0) and (0, 2..4): leaves a single-column hole at (0, 1).
        mark(&mut occ, 0, 0, 1);
        mark(&mut occ, 0, 2, 2);
        assert_eq!(first_free(&occ, 1), (0, 1));
        assert_eq!(first_free(&occ, 2), (1, 0));

        // Fill (0, 1) and row 1 completely.
        mark(&mut occ, 0, 1, 1);
        mark(&mut occ, 1, 0, 4);
        assert_eq!(first_free(&occ, 1), (2, 0));
        assert_eq!(first_free(&occ, 2), (2, 0));
    }

    #[test]
    fn squeeze_compacts_empty_rows_preserving_order() {
        let out = squeeze(vec![
            slot(TileId::Dnd, 5, 2, 2),
            slot(TileId::Wifi, 2, 0, 2),
            slot(TileId::PowerMode, 2, 2, 1),
            slot(TileId::NightLight, 0, 3, 1),
        ]);
        assert_eq!(
            out,
            vec![
                slot(TileId::NightLight, 0, 3, 1),
                slot(TileId::Wifi, 1, 0, 2),
                slot(TileId::PowerMode, 1, 2, 1),
                slot(TileId::Dnd, 2, 2, 2),
            ]
        );
        assert_eq!(squeeze(Vec::new()), Vec::new());
    }

    #[test]
    fn layout_tiles_saved_positions_fallback_and_visibility() {
        let mut s = CcSettings::default();
        s.pos.insert(TileId::Dnd, (0, 2));
        s.pos.insert(TileId::Wifi, (2, 0));
        // PowerMode precedes Dnd in default tile_order, so PowerMode wins (0, 2)
        // and Dnd falls back to first_free.
        s.pos.insert(TileId::PowerMode, (0, 2));
        // Out of bounds for span 2 -> must fall back to first_free.
        s.pos.insert(TileId::NightLight, (0, 3));
        s.spans.insert(TileId::Caffeine, 1);
        s.set_hidden("apCard", true);

        let (rows, slots) = layout_tiles(&s, |id| id != TileId::Cast);
        // Cast is hidden as not supported, Airplane by cc_hidden_tiles.
        assert!(!slots.iter().any(|sl| sl.id == TileId::Cast));
        assert!(!slots.iter().any(|sl| sl.id == TileId::Airplane));
        assert_eq!(slots.len(), 6);
        assert_eq!(find_slot(&slots, TileId::PowerMode), slot(TileId::PowerMode, 0, 2, 2));
        assert_eq!(find_slot(&slots, TileId::Wifi), slot(TileId::Wifi, 2, 0, 2));
        assert_eq!(find_slot(&slots, TileId::NightLight), slot(TileId::NightLight, 0, 0, 2));
        assert_eq!(find_slot(&slots, TileId::Dnd), slot(TileId::Dnd, 2, 2, 2));
        assert_eq!(find_slot(&slots, TileId::Caffeine).span, 1);
        assert_eq!(rows, 3);

        // When Dnd is placed ahead of PowerMode in tile_order, Dnd claims (0, 2) instead.
        s.order = vec![TileId::Dnd, TileId::Wifi, TileId::PowerMode];
        let (_, reordered) = layout_tiles(&s, |id| id != TileId::Cast);
        assert_eq!(find_slot(&reordered, TileId::Dnd), slot(TileId::Dnd, 0, 2, 2));
        assert_eq!(find_slot(&reordered, TileId::PowerMode), slot(TileId::PowerMode, 0, 0, 2));

        // Expanding a rightmost-column compact tile (col 3) to span 2 moves it via first_free.
        let mut span_s = CcSettings::default();
        span_s.pos.insert(TileId::Wifi, (0, 3));
        span_s.set_span(TileId::Wifi, 1);
        let (_, compact_slots) = layout_tiles(&span_s, |id| id != TileId::Cast);
        assert_eq!(find_slot(&compact_slots, TileId::Wifi), slot(TileId::Wifi, 0, 3, 1));
        span_s.set_span(TileId::Wifi, 2);
        let (_, expanded_slots) = layout_tiles(&span_s, |id| id != TileId::Cast);
        let wifi_wide = find_slot(&expanded_slots, TileId::Wifi);
        assert_eq!(wifi_wide.span, 2);
        assert!(wifi_wide.col <= 2);
    }

    #[test]
    fn apply_drag_drops_on_empty_cell_and_swaps() {
        let base = vec![
            slot(TileId::Wifi, 0, 0, 1),
            slot(TileId::PowerMode, 0, 1, 1),
            slot(TileId::NightLight, 1, 0, 2),
            slot(TileId::DarkStyle, 1, 2, 2),
        ];

        // None cell leaves layout unchanged.
        assert_eq!(apply_drag(&base, TileId::Wifi, None), base);

        // Drop compact Wifi onto empty cell (0, 3) -> free layout keeps hole.
        let moved_empty = apply_drag(&base, TileId::Wifi, Some((0, 3)));
        assert_eq!(find_slot(&moved_empty, TileId::Wifi), slot(TileId::Wifi, 0, 3, 1));
        assert_eq!(find_slot(&moved_empty, TileId::PowerMode), slot(TileId::PowerMode, 0, 1, 1));
        assert_eq!(find_slot(&moved_empty, TileId::NightLight), slot(TileId::NightLight, 1, 0, 2));

        // Swap two wide tiles (NightLight <-> DarkStyle).
        let swapped = apply_drag(&base, TileId::NightLight, Some((1, 2)));
        assert_eq!(find_slot(&swapped, TileId::NightLight), slot(TileId::NightLight, 1, 2, 2));
        assert_eq!(find_slot(&swapped, TileId::DarkStyle), slot(TileId::DarkStyle, 1, 0, 2));

        // Dragging back onto original cell against `base` restores exact layout (no oscillation).
        assert_eq!(apply_drag(&base, TileId::NightLight, Some((1, 0))), base);
    }

    #[test]
    fn apply_drag_handles_displaced_overflow_clamping_and_new_row() {
        let base = vec![
            slot(TileId::Wifi, 0, 0, 1),
            slot(TileId::PowerMode, 0, 1, 1),
            slot(TileId::NightLight, 0, 2, 2),
        ];

        // Compact Wifi at (0, 0) dragged onto wide NightLight at (0, 2):
        // NightLight (span 2) does not fit at (0, 0) because PowerMode sits at (0, 1),
        // so NightLight falls back to first_free -> (1, 0).
        let res = apply_drag(&base, TileId::Wifi, Some((0, 2)));
        assert_eq!(find_slot(&res, TileId::Wifi), slot(TileId::Wifi, 0, 2, 1));
        assert_eq!(find_slot(&res, TileId::PowerMode), slot(TileId::PowerMode, 0, 1, 1));
        assert_eq!(find_slot(&res, TileId::NightLight), slot(TileId::NightLight, 1, 0, 2));

        // Wide NightLight dragged onto both compact Wifi (0, 0) and PowerMode (0, 1):
        // Wifi takes NightLight's origin (0, 2), PowerMode takes first_free (0, 3).
        let both = apply_drag(&base, TileId::NightLight, Some((0, 0)));
        assert_eq!(find_slot(&both, TileId::NightLight), slot(TileId::NightLight, 0, 0, 2));
        assert_eq!(find_slot(&both, TileId::Wifi), slot(TileId::Wifi, 0, 2, 1));
        assert_eq!(find_slot(&both, TileId::PowerMode), slot(TileId::PowerMode, 0, 3, 1));

        // Column clamps to 4 - span (col 3 -> 2 for span 2, col -2 -> 0) and row clamps >= 0.
        let clamped_right = apply_drag(&base, TileId::NightLight, Some((-3, 9)));
        assert_eq!(find_slot(&clamped_right, TileId::NightLight), slot(TileId::NightLight, 0, 2, 2));

        // Dragging NightLight below all rows creates row 1 (empty intermediate rows squeezed).
        let new_row = apply_drag(&base, TileId::NightLight, Some((5, 1)));
        assert_eq!(find_slot(&new_row, TileId::NightLight), slot(TileId::NightLight, 1, 1, 2));
        assert_eq!(row_count(&new_row), 2);
    }

    #[test]
    fn drag_cell_and_hit_test_match_grid_geometry() {
        assert_eq!(drag_cell_for_point(Point::new(30.0, 25.0), Point::new(30.0, 25.0)), (0, 0));
        assert_eq!(drag_cell_for_point(Point::new(110.0, 99.0), Point::new(30.0, 25.0)), (1, 1));
        assert_eq!(drag_cell_for_point(Point::new(10.0, -50.0), Point::new(30.0, 25.0)), (0, 0));

        let slots = vec![slot(TileId::Wifi, 0, 0, 2), slot(TileId::PowerMode, 0, 2, 1)];
        // Badge at (-5, -5) with 4 px hit pad.
        assert_eq!(hit_test_grid(Point::new(-4.0, -4.0), &slots), Some(GridHit::Badge(TileId::Wifi)));
        // Right-edge resize handle on wide Wifi (width 162 -> x in 150..162).
        assert_eq!(hit_test_grid(Point::new(145.0, 27.0), &slots), Some(GridHit::Tile(TileId::Wifi, 0, 0)));
        assert_eq!(hit_test_grid(Point::new(157.0, 27.0), &slots), Some(GridHit::Resize(TileId::Wifi, 0, 2)));
        // Body of wide Wifi.
        assert_eq!(hit_test_grid(Point::new(60.0, 27.0), &slots), Some(GridHit::Tile(TileId::Wifi, 0, 0)));
        // Right-edge resize handle on compact PowerMode (x 172..248 -> grip 236..248).
        assert_eq!(hit_test_grid(Point::new(225.0, 27.0), &slots), Some(GridHit::Tile(TileId::PowerMode, 0, 2)));
        assert_eq!(hit_test_grid(Point::new(242.0, 27.0), &slots), Some(GridHit::Resize(TileId::PowerMode, 2, 1)));
        // Empty column 3.
        assert_eq!(hit_test_grid(Point::new(275.0, 27.0), &slots), None);
    }

    #[test]
    fn hidden_controls_and_labels_match_qml() {
        let mut s = CcSettings::default();
        s.set_hidden("displayCard", true);
        s.set_hidden("unknownFutureCard", true);
        s.set_hidden("wifiCard", true);
        s.set_hidden("soundCard", true);
        // Re-hiding displayCard moves it to the end without duplicating (QML setTileHidden).
        s.set_hidden("displayCard", true);
        assert_eq!(s.hidden_controls(), vec!["wifiCard", "soundCard", "displayCard", "keyboardCard"]);
        assert_eq!(control_label("displayCard"), "Display");
        assert_eq!(control_label("soundCard"), "Sound");
        assert_eq!(control_label("caffeineCard"), "Always Active");

        s.set_hidden("soundCard", false);
        assert_eq!(s.hidden_controls(), vec!["wifiCard", "displayCard", "keyboardCard"]);
    }

    /// The keyboard waits in "Add Controls": a layout from before it stays as
    /// it is, and adding it moves no other tile.
    #[test]
    fn the_keyboard_is_added_by_the_user_and_moves_nothing() {
        let path = tmp_settings_path("keyboard");
        std::fs::write(&path, r#"{"cc_hidden_tiles":["apCard"],"cc_tile_pos":{"wifiCard":[1,2],"dndCard":[0,0]}}"#).unwrap();
        let load = || {
            let store = Store::open(&path);
            CcSettings::from_keys(|key| store.get(key))
        };
        let mut cc = ControlCenter { settings: load(), ..Default::default() };
        let (_, before) = layout_tiles(&cc.settings, |_| true);
        assert!(!before.iter().any(|sl| sl.id == TileId::Keyboard));
        assert_eq!(cc.settings.hidden_controls(), vec!["apCard", "keyboardCard"]);

        cc.settings.set_hidden("keyboardCard", false);
        cc.dirty.added = true;
        persist_to_path(&path, &cc.build_persist_patch()).unwrap();
        cc.settings = load();
        assert_eq!(cc.settings.hidden_controls(), vec!["apCard"]);
        let (_, mut after) = layout_tiles(&cc.settings, |_| true);
        assert!(after.iter().any(|sl| sl.id == TileId::Keyboard));
        after.retain(|sl| sl.id != TileId::Keyboard);
        assert_eq!(after, before);

        // Removed, it is back in "Add Controls", once.
        cc.settings.set_hidden("keyboardCard", true);
        persist_to_path(&path, &cc.build_persist_patch()).unwrap();
        cc.settings = load();
        assert_eq!(cc.settings.hidden_controls(), vec!["apCard", "keyboardCard"]);
        assert_eq!(layout_tiles(&cc.settings, |_| true).1, before);
    }

    #[test]
    fn a_compositor_of_another_kind_is_not_asked_for_the_keyboard() {
        let mut cc = ControlCenter::default();
        assert!(cc.asks_for_keyboard(true));
        cc.keyboard_supported = Some(true);
        assert!(!cc.asks_for_keyboard(true));
        for _ in 0..2 {
            let mut cc = ControlCenter::default();
            assert!(!cc.asks_for_keyboard(false));
            assert!(!cc.addable_controls().contains(&"keyboardCard"));
        }
    }

    /// Of the tiles not in the grid during a drag, each keeps its place: the
    /// keyboard and Cast without support, and one the user hid.
    #[test]
    fn a_drag_keeps_the_places_of_the_tiles_that_are_away() {
        let mut s = CcSettings::default();
        s.set_hidden("keyboardCard", false);
        s.set_hidden("apCard", true);
        let away = [(TileId::Keyboard, (6, 0)), (TileId::Cast, (6, 2)), (TileId::Airplane, (7, 0))];
        s.pos.extend(away);
        let supported = |id| !matches!(id, TileId::Keyboard | TileId::Cast);
        let (_, base) = layout_tiles(&s, supported);
        assert!(away.iter().all(|(id, _)| base.iter().all(|sl| sl.id != *id)));

        let (first, last) = (base[0], *base.last().unwrap());
        let moved = apply_drag(&base, first.id, Some((last.row as isize, last.col as isize)));
        assert_ne!(moved, base);
        s.place(&moved);
        for (id, place) in away {
            assert_eq!(s.pos.get(&id), Some(&place), "{id:?}");
        }
        for sl in &moved {
            assert_eq!(s.pos.get(&sl.id), Some(&(sl.row, sl.col)));
        }

        // A place taken in the meantime is the other tile's.
        let mut taken = moved.clone();
        (taken[0].row, taken[0].col) = (6, 0);
        s.place(&taken);
        assert_eq!(s.pos.get(&TileId::Keyboard), None);
        assert_eq!(s.pos.get(&TileId::Cast), Some(&(6, 2)));
        s.set_hidden("apCard", false);
        let (_, back) = layout_tiles(&s, |_| true);
        let at = |id| back.iter().find(|sl| sl.id == id).map(|sl| (sl.row, sl.col)).unwrap();
        assert_eq!(at(TileId::Cast).1, 2);
        assert_eq!(at(TileId::Airplane).1, 0);
    }

    /// With a compositor from before it, the keyboard is nowhere to press, and
    /// what the user chose is kept for the next session.
    #[test]
    fn the_keyboard_is_gone_while_the_compositor_has_none() {
        let mut cc = ControlCenter::default();
        let (sv, media) = (crate::services::Services::default(), media::State::default());
        let look = Look::new(true, Color::from_rgb8(0x3E, 0x86, 0xBE), 1.0);
        let shared = Shared { look, animations: false, config: Default::default(), sv: &sv, media: &media };
        let in_grid = |cc: &ControlCenter| cc.layout(&shared).1.iter().any(|sl| sl.id == TileId::Keyboard);
        for (supported, there) in [(None, true), (Some(true), true), (Some(false), false)] {
            cc.keyboard_supported = supported;
            cc.settings.set_hidden("keyboardCard", true);
            assert_eq!((cc.addable_controls().contains(&"keyboardCard"), in_grid(&cc)), (there, false));
            cc.settings.set_hidden("keyboardCard", false);
            assert_eq!((cc.addable_controls().contains(&"keyboardCard"), in_grid(&cc)), (false, there));
        }
        assert!(!cc.settings.is_hidden("keyboardCard"));
    }

    /// `/tmp/lume-cc-snap/<state>-<look>-<w>x<h>.rgba`, on the popups' glass
    /// over a plain gray (no compositor blurs here).
    #[test]
    #[ignore = "writes images for a person to look at"]
    fn keyboard_tile_snapshot() {
        use cosmic::iced::core::renderer::{Headless, Style};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        use cosmic::iced::{Size, mouse::Cursor};

        // cargo-comp forwards no environment: a fixed place on the build machine.
        let out = "/tmp/lume-cc-snap";
        std::fs::create_dir_all(out).unwrap();
        let (sv, media) = (crate::services::Services::default(), media::State::default());
        for dark in [false, true] {
            let mut look = Look::new(dark, Color::from_rgb8(0x3E, 0x86, 0xBE), 1.0);
            look.popup_opacity = Some(0.6);
            let look = look.popup_look(if dark { 1.0 } else { 0.0 });
            let shared = Shared { look, animations: false, config: Default::default(), sv: &sv, media: &media };
            for (state, added, compact, edit) in
                [("before", false, false, false), ("added", true, false, false), ("compact", true, true, false), ("shelf", false, false, true), ("edit", true, false, true)]
            {
                let mut cc = ControlCenter { edit_mode: edit, ..Default::default() };
                cc.settings.set_hidden("keyboardCard", !added);
                cc.settings.set_span(TileId::Keyboard, if compact { 1 } else { 2 });
                let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
                let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
                let (size, scale) = (Size::new(CC_W, 760.0), 1.5_f32);
                let mut ui = UserInterface::build(cc.view(&shared), size, Cache::default(), &mut renderer);
                let theme = if dark { cosmic::theme::system_dark() } else { cosmic::theme::system_light() };
                let style = Style { icon_color: look.fg, text_color: look.fg, scale_factor: f64::from(scale) };
                ui.draw(&mut renderer, &theme, &style, Cursor::Unavailable);
                let px = Size::new((size.width * scale).round() as u32, (size.height * scale).round() as u32);
                let gray = if dark { Color::from_rgb8(0x2A, 0x2C, 0x30) } else { Color::from_rgb8(0xD8, 0xDC, 0xE2) };
                let rgba = renderer.screenshot(px, scale, gray);
                let tag = if dark { "dark" } else { "light" };
                std::fs::write(format!("{out}/{state}-{tag}-{}x{}.rgba", px.width, px.height), &rgba).unwrap();
            }
        }
    }

    #[test]
    fn persist_writes_exact_qml_shapes_and_preserves_other_keys() {
        let path = tmp_settings_path("roundtrip");
        std::fs::write(&path, r##"{"accent":"#3E86BE","shell_animations":true}"##).unwrap();

        let patch = CcPersist {
            pos: Some(vec![("wifiCard", (0, 2)), ("pmCard", (1, 0))]),
            order: Some(vec!["wifiCard", "pmCard", "nlCard"]),
            hidden: Some(vec!["displayCard".into(), "dndCard".into()]),
            added: None,
            spans: Some(vec![("wifiCard", 1), ("pmCard", 2)]),
        };
        persist_to_path(&path, &patch).unwrap();

        let store = Store::open(&path);
        assert_eq!(store.str("accent", ""), "#3E86BE");
        assert!(store.bool("shell_animations", false));

        // Verify exact JSON shapes written.
        let pos = store.get("cc_tile_pos").and_then(|v| v.as_object()).unwrap();
        let wifi_pos: Vec<i64> = pos["wifiCard"].as_array().unwrap().iter().filter_map(|v| v.as_i64()).collect();
        assert_eq!(wifi_pos, vec![0, 2]);
        let spans = store.get("cc_tile_spans").and_then(|v| v.as_object()).unwrap();
        assert_eq!(spans["wifiCard"].as_i64(), Some(1));
        assert_eq!(spans["pmCard"].as_i64(), Some(2));
        assert_eq!(store.strings("cc_hidden_tiles"), vec!["displayCard", "dndCard"]);
        assert_eq!(store.strings("cc_tile_order"), vec!["wifiCard", "pmCard", "nlCard"]);

        // Round-trip into CcSettings.
        let loaded = CcSettings::from_keys(|key| store.get(key));
        assert_eq!(loaded.pos.get(&TileId::Wifi), Some(&(0, 2)));
        assert_eq!(loaded.pos.get(&TileId::PowerMode), Some(&(1, 0)));
        assert_eq!(loaded.span(TileId::Wifi), 1);
        assert_eq!(loaded.span(TileId::PowerMode), 2);
        assert_eq!(loaded.hidden_controls(), vec!["displayCard", "dndCard", "keyboardCard"]);
        assert_eq!(&loaded.order[..3], &[TileId::Wifi, TileId::PowerMode, TileId::NightLight]);

        // Partial patch leaves untouched CC keys alone.
        let partial = CcPersist { hidden: Some(vec!["soundCard".into()]), ..Default::default() };
        persist_to_path(&path, &partial).unwrap();
        let again = Store::open(&path);
        let reloaded = CcSettings::from_keys(|key| again.get(key));
        assert_eq!(reloaded.hidden_controls(), vec!["soundCard", "keyboardCard"]);
        assert_eq!(reloaded.pos.get(&TileId::Wifi), Some(&(0, 2)));
        assert_eq!(reloaded.span(TileId::Wifi), 1);

        // Malformed file is never overwritten.
        std::fs::write(&path, "{ broken").unwrap();
        assert!(persist_to_path(&path, &partial).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ broken");
    }
}
