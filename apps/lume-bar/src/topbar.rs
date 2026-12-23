//! The topbar's own part of the shell process: the pills' state (hover,
//! drags, folds), its messages and its update, and the bar's content row.
//!
//! The services' states are not kept here: they reach the topbar through
//! `Ctx` (read only), and the topbar subscribes to no service. Popovers are
//! not opened or closed here either: that goes back to main as a message
//! (`Message::Press` for the popover segments, `Message::ClosePopup`).

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cosmic::app::Task;
use cosmic::iced::core::widget::{Operation, Tree, tree};
use cosmic::iced::core::{Clipboard, Layout, Shell, Size, Vector, Widget, layout, overlay, renderer};
use cosmic::iced::widget::{row, stack};
use cosmic::iced::{Alignment, Border, Color, Event, Length, Padding, Point, Rectangle, Shadow, Subscription, event, mouse, window};
use cosmic::widget::{self, container, image, mouse_area, svg};
use cosmic::Element;
use lume_settings_core::store;
use lume_shell_core::{audio, desks, hypr, icons, media, net, notifications, tray};
use lume_ui::{anim, tokens};

use crate::{Look, Message, Seg, glyphs, left, right, run, surfaces};

/// Unified height (30 px inside the 38 px topbar -> 4 px top & bottom gap)
/// shared by left/right islands, the floating Dynamic Island pill and its orb.
const ISLAND_H: f32 = crate::PILL_H + 2.0;

/// Visual style of the topbar surface (`settings.json` `topbar_style`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TopbarStyle {
    #[default]
    Glass,
    Transparent,
    Islands,
    MultiIslands,
    Floating,
    Solid,
}

impl TopbarStyle {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "transparent" | "tahoe" | "none" => Self::Transparent,
            "islands" => Self::Islands,
            "multi_islands" | "multi-islands" | "multi" => Self::MultiIslands,
            "floating" => Self::Floating,
            "solid" => Self::Solid,
            _ => Self::Glass,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Glass => "glass",
            Self::Transparent => "transparent",
            Self::Islands => "islands",
            Self::MultiIslands => "multi_islands",
            Self::Floating => "floating",
            Self::Solid => "solid",
        }
    }
}

/// Adaptive text/icon ink in `Transparent` (Tahoe) topbar mode (`topbar_tahoe_ink`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TahoeInk {
    #[default]
    Auto,
    Light,
    Dark,
}

impl TahoeInk {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" | "white" => Self::Light,
            "dark" | "black" => Self::Dark,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }
}

/// Visual style of the Dynamic Island capsule (`settings.json` `island_style`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IslandStyle {
    #[default]
    Floating,
    Notch,
    Compact,
    Hidden,
}

impl IslandStyle {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "notch" => Self::Notch,
            "compact" => Self::Compact,
            "hidden" | "auto-hide" | "autohide" => Self::Hidden,
            _ => Self::Floating,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Floating => "floating",
            Self::Notch => "notch",
            Self::Compact => "compact",
            Self::Hidden => "hidden",
        }
    }
}

/// Surface skin of the Dynamic Island (`settings.json` `island_skin`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IslandSkin {
    #[default]
    Obsidian,
    Frosted,
}

impl IslandSkin {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "frosted" | "glass" | "adaptive" => Self::Frosted,
            _ => Self::Obsidian,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Obsidian => "obsidian",
            Self::Frosted => "frosted",
        }
    }
}

/// Spring animation curve of the Dynamic Island (`settings.json` `island_physics`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum IslandPhysics {
    #[default]
    Ios,
    Snappy,
    Reduced,
}

impl IslandPhysics {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "snappy" | "fast" | "tahoe" => Self::Snappy,
            "reduced" | "reduce" | "off" | "none" => Self::Reduced,
            _ => Self::Ios,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ios => "ios",
            Self::Snappy => "snappy",
            Self::Reduced => "reduced",
        }
    }
}

/// Live activity side orbs supported beside the Dynamic Island (up to 4 simultaneous).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OrbKind {
    Media,
    Focus,
    Shelf,
    Buds,
}

impl OrbKind {
    pub const ALL: [OrbKind; 4] = [OrbKind::Media, OrbKind::Focus, OrbKind::Shelf, OrbKind::Buds];

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "media" | "live" => Some(Self::Media),
            "focus" | "pomo" | "timer" => Some(Self::Focus),
            "shelf" => Some(Self::Shelf),
            "buds" | "audio" | "headphones" => Some(Self::Buds),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Media => "media",
            Self::Focus => "focus",
            Self::Shelf => "shelf",
            Self::Buds => "buds",
        }
    }

    pub fn tab(self) -> &'static str {
        match self {
            Self::Media => "live",
            Self::Focus => "focus",
            Self::Shelf => "shelf",
            Self::Buds => "devices",
        }
    }
}

/// Side and inside-out order of the 4 Dynamic Island orbs (`island_orbs_left` / `island_orbs_right`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OrbLayout {
    pub left: [Option<OrbKind>; 4],
    pub left_len: usize,
    pub right: [Option<OrbKind>; 4],
    pub right_len: usize,
}

impl Default for OrbLayout {
    fn default() -> Self {
        Self {
            left: [None; 4],
            left_len: 0,
            right: [Some(OrbKind::Media), Some(OrbKind::Focus), Some(OrbKind::Shelf), Some(OrbKind::Buds)],
            right_len: 4,
        }
    }
}

impl OrbLayout {
    pub fn parse(v: &serde_json::Value) -> Self {
        let mut out = Self { left: [None; 4], left_len: 0, right: [None; 4], right_len: 0 };
        let mut seen = [false; 4];
        let idx = |k: OrbKind| match k {
            OrbKind::Media => 0,
            OrbKind::Focus => 1,
            OrbKind::Shelf => 2,
            OrbKind::Buds => 3,
        };
        let has_any = v.get("island_orbs_left").is_some() || v.get("island_orbs_right").is_some();
        if !has_any {
            return Self::default();
        }
        if let Some(arr) = v.get("island_orbs_left").and_then(|x| x.as_array()) {
            for item in arr {
                if let Some(k) = item.as_str().and_then(OrbKind::parse)
                    && !seen[idx(k)]
                    && out.left_len < 4
                {
                    seen[idx(k)] = true;
                    out.left[out.left_len] = Some(k);
                    out.left_len += 1;
                }
            }
        }
        if let Some(arr) = v.get("island_orbs_right").and_then(|x| x.as_array()) {
            for item in arr {
                if let Some(k) = item.as_str().and_then(OrbKind::parse)
                    && !seen[idx(k)]
                    && out.right_len < 4
                {
                    seen[idx(k)] = true;
                    out.right[out.right_len] = Some(k);
                    out.right_len += 1;
                }
            }
        }
        // Any missing orb defaults to the right side so all 4 always have a home.
        for k in OrbKind::ALL {
            if !seen[idx(k)] && out.right_len < 4 {
                seen[idx(k)] = true;
                out.right[out.right_len] = Some(k);
                out.right_len += 1;
            }
        }
        out
    }

    pub fn left_items(&self) -> Vec<OrbKind> {
        self.left[..self.left_len].iter().flatten().copied().collect()
    }

    pub fn right_items(&self) -> Vec<OrbKind> {
        self.right[..self.right_len].iter().flatten().copied().collect()
    }

    pub fn side_of(&self, kind: OrbKind) -> bool {
        // true = left, false = right
        self.left[..self.left_len].iter().any(|k| *k == Some(kind))
    }

    pub fn move_orb(self, kind: OrbKind, to_left: bool, insert_at: Option<usize>) -> Self {
        let mut l: Vec<OrbKind> = self.left_items().into_iter().filter(|&k| k != kind).collect();
        let mut r: Vec<OrbKind> = self.right_items().into_iter().filter(|&k| k != kind).collect();
        let target = if to_left { &mut l } else { &mut r };
        let pos = insert_at.unwrap_or(target.len()).min(target.len());
        target.insert(pos, kind);
        let mut out = Self { left: [None; 4], left_len: 0, right: [None; 4], right_len: 0 };
        for k in l.into_iter().take(4) {
            out.left[out.left_len] = Some(k);
            out.left_len += 1;
        }
        for k in r.into_iter().take(4) {
            out.right[out.right_len] = Some(k);
            out.right_len += 1;
        }
        out
    }

    pub fn save(self) {
        let left_v: Vec<serde_json::Value> = self.left_items().into_iter().map(|k| serde_json::Value::String(k.as_str().into())).collect();
        let right_v: Vec<serde_json::Value> = self.right_items().into_iter().map(|k| serde_json::Value::String(k.as_str().into())).collect();
        let mut st = store::Store::open(store::default_path());
        st.allow_create();
        let _ = st.set("island_orbs_left", serde_json::Value::Array(left_v));
        let _ = st.set("island_orbs_right", serde_json::Value::Array(right_v));
    }
}

/// Active live modules shown inside the Dynamic Island (`settings.json` `island_modules`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IslandModules {
    pub media: bool,
    pub shelf: bool,
    pub focus: bool,
    pub mirror: bool,
}

impl Default for IslandModules {
    fn default() -> Self {
        Self { media: true, shelf: true, focus: true, mirror: true }
    }
}

impl IslandModules {
    pub fn parse(v: &serde_json::Value) -> Self {
        let Some(arr) = v.get("island_modules").and_then(|x| x.as_array()) else {
            return Self::default();
        };
        let mut m = Self { media: false, shelf: false, focus: false, mirror: false };
        for item in arr {
            match item.as_str().unwrap_or("").trim().to_ascii_lowercase().as_str() {
                "media" | "live" => m.media = true,
                "shelf" => m.shelf = true,
                "focus" => m.focus = true,
                "mirror" => m.mirror = true,
                _ => {}
            }
        }
        if !m.media && !m.shelf && !m.focus && !m.mirror {
            m.media = true;
        }
        m
    }

    pub fn enabled_keys(self) -> Vec<&'static str> {
        let mut v = Vec::with_capacity(4);
        if self.media { v.push("live"); }
        if self.shelf { v.push("shelf"); }
        if self.focus { v.push("focus"); }
        if self.mirror { v.push("mirror"); }
        if v.is_empty() { v.push("live"); }
        v
    }
}

/// Live Topbar & Dynamic Island configuration read from `~/.config/lumeos/settings.json`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TopbarConfig {
    pub topbar_style: TopbarStyle,
    pub island_enabled: bool,
    pub island_skin: IslandSkin,
    pub island_style: IslandStyle,
    pub island_physics: IslandPhysics,
    pub island_ambient: bool,
    pub island_auto_hide_idle: bool,
    pub island_max_orbs: u8,
    pub island_orbs: OrbLayout,
    pub island_modules: IslandModules,
    pub topbar_tahoe_ink: TahoeInk,
    pub topbar_tahoe_scrim: bool,
    pub topbar_tahoe_scrim_opacity: f32,
    pub topbar_border: bool,
    pub topbar_radius: f32,
    pub topbar_margin: f32,
    pub island_dual_orb: bool,
    pub island_actionable_toasts: bool,
    pub island_huds: bool,
    /// The island's Liquid Glass (F73) as Settings has it; `None` without blur,
    /// when it stays opaque.
    pub island_glass: Option<lume_shell_core::island_glass::IslandGlassConfig>,
    pub topbar_show_app: bool,
    pub topbar_show_tray: bool,
    pub topbar_battery_pct: bool,
    pub topbar_clock_24h: bool,
    pub topbar_clock_date: bool,
    pub topbar_clock_weekday: bool,
    pub topbar_clock_seconds: bool,
    pub notification_width: f32,
}

/// The bar's style until Settings says, which is to read the same.
fn style() -> TopbarStyle {
    if tokens::now().bar.transparent > 0.0 { TopbarStyle::Transparent } else { TopbarStyle::Glass }
}

/// Whether the veil over the wallpaper is on until Settings says, which is to
/// read the same.
fn veil_on() -> bool {
    tokens::now().bar.veil > 0.0
}

impl Default for TopbarConfig {
    fn default() -> Self {
        Self {
            topbar_style: style(),
            island_enabled: true,
            island_skin: IslandSkin::Obsidian,
            island_style: IslandStyle::Floating,
            island_physics: IslandPhysics::Ios,
            island_ambient: true,
            island_auto_hide_idle: false,
            island_max_orbs: 4,
            island_orbs: OrbLayout::default(),
            island_modules: IslandModules::default(),
            topbar_tahoe_ink: TahoeInk::Auto,
            topbar_tahoe_scrim: veil_on(),
            topbar_tahoe_scrim_opacity: tokens::now().bar.veil_opacity,
            topbar_border: true,
            topbar_radius: 11.0,
            topbar_margin: 6.0,
            island_dual_orb: true,
            island_actionable_toasts: true,
            island_huds: true,
            island_glass: Some(lume_shell_core::island_glass::IslandGlassConfig::default()),
            topbar_show_app: true,
            topbar_show_tray: true,
            topbar_battery_pct: true,
            topbar_clock_24h: lume_settings_core::datetime::DEFAULT_FORMAT_24H,
            topbar_clock_date: lume_settings_core::datetime::DEFAULT_SHOW_DATE,
            topbar_clock_weekday: lume_settings_core::datetime::DEFAULT_SHOW_WEEKDAY,
            topbar_clock_seconds: lume_settings_core::datetime::DEFAULT_SHOW_SECONDS,
            notification_width: notifications::CARD_WIDTH_DEFAULT,
        }
    }
}

impl TopbarConfig {
    pub fn read() -> Self {
        let v = crate::settings::current();
        Self::from_json(&v)
    }

    pub fn from_json(v: &serde_json::Value) -> Self {
        if v.is_null() {
            return Self::default();
        }
        let flag = |k: &str, d: bool| v.get(k).and_then(|x| x.as_bool()).unwrap_or(d);
        let num = |k: &str, d: f32, lo: f32, hi: f32| {
            v.get(k)
                .and_then(|x| x.as_f64())
                .map(|n| (n as f32).clamp(lo, hi))
                .unwrap_or(d)
        };
        let island_style = v
            .get("island_style")
            .and_then(|x| x.as_str())
            .map(IslandStyle::parse)
            .unwrap_or_default();
        let island_dual_orb = flag("island_dual_orb", true);
        let island_max_orbs = v
            .get("island_max_orbs")
            .and_then(|x| x.as_u64())
            .map(|n| n.min(4) as u8)
            .unwrap_or(if island_dual_orb { 4 } else { 0 });
        let island_auto_hide_idle = flag("island_auto_hide_idle", island_style == IslandStyle::Hidden);
        let clock = lume_settings_core::datetime::ClockFormat::from_json(v);
        Self {
            topbar_style: v
                .get("topbar_style")
                .and_then(|x| x.as_str())
                .map_or_else(style, TopbarStyle::parse),
            island_enabled: flag("island_enabled", true),
            // Locked to 100% opaque Obsidian design for maximum fluidity & zero blur overhead.
            island_skin: IslandSkin::Obsidian,
            island_style,
            island_physics: v
                .get("island_physics")
                .and_then(|x| x.as_str())
                .map(IslandPhysics::parse)
                .unwrap_or_default(),
            island_ambient: flag("island_ambient", true),
            island_auto_hide_idle,
            island_max_orbs,
            island_orbs: OrbLayout::parse(v),
            island_modules: IslandModules::parse(v),
            topbar_tahoe_ink: v
                .get("topbar_tahoe_ink")
                .and_then(|x| x.as_str())
                .map(TahoeInk::parse)
                .unwrap_or_default(),
            topbar_tahoe_scrim: flag("topbar_tahoe_scrim", veil_on()),
            topbar_tahoe_scrim_opacity: num("topbar_tahoe_scrim_opacity", tokens::now().bar.veil_opacity, 0.04, 0.75),
            topbar_border: flag("topbar_border", true),
            topbar_radius: num("topbar_radius", 11.0, 6.0, 16.0),
            topbar_margin: num("topbar_margin", 6.0, 0.0, 16.0),
            island_dual_orb,
            island_actionable_toasts: flag("island_actionable_toasts", true),
            island_glass: flag("blur_enabled", true)
                .then(|| lume_shell_core::island_glass::IslandGlassConfig::from_json(v)),
            island_huds: flag("island_huds", true),
            topbar_show_app: flag("topbar_show_app", true),
            topbar_show_tray: flag("topbar_show_tray", true),
            topbar_battery_pct: flag("topbar_battery_pct", true),
            topbar_clock_24h: clock.format_24h,
            topbar_clock_date: clock.show_date,
            topbar_clock_weekday: clock.show_weekday,
            topbar_clock_seconds: clock.show_seconds,
            notification_width: notifications::clamp_card_width(num(
                notifications::CARD_WIDTH_KEY,
                notifications::CARD_WIDTH_DEFAULT,
                notifications::CARD_WIDTH_MIN,
                notifications::CARD_WIDTH_MAX,
            )),
        }
    }

    /// Atomically writes one key into `~/.config/lumeos/settings.json`.
    pub fn write_setting(key: &str, value: serde_json::Value) {
        let mut st = store::Store::open(store::default_path());
        st.allow_create();
        if let Err(e) = st.set(key, value) {
            log::warn!("topbar setting write ({key}): {e}");
        }
    }
}

/// What the topbar reads of the services (main keeps them).
#[derive(Clone)]
pub struct Ctx<'a> {
    /// The services' states (services.rs): a new service there is a new
    /// field here, with nothing else to wire.
    pub sv: &'a crate::services::Services,
    pub media: &'a media::State,
    pub island: surfaces::island::PillState,
    /// True while the unified expanded Dynamic Island layer surface is open.
    pub island_open: bool,
    /// An applet's card is open: resting on another applet's pill opens its
    /// card (`hover_switch` in `[applets]`).
    pub applet_open: bool,
    /// The surfaces open now: the item that opened one stays lit.
    pub open: Vec<&'static str>,
    /// The island's shape while it is open, for the orbs beside its pill: they
    /// leave and come back with it.
    pub island_morph: Option<&'a Cell<surfaces::island::Morph>>,
    /// Effective look for bare items sitting on the topbar (may have adaptive Tahoe ink).
    pub look: Look,
    /// The ink of a sign on the bar that is off.
    pub off: Color,
    /// The accent, as a sign on the bar is seen in it.
    pub mark: Color,
    /// How faint a text on the bar can be (`kit::no_fainter`); 0 but over the
    /// wallpaper, in the new look.
    pub least: f32,
    /// Base system palette for self-backed Tactile Card surfaces (Dynamic Island pill, floating islands).
    pub base_look: Look,
    pub config: TopbarConfig,
    pub now: chrono::DateTime<chrono::Local>,
}

/// An app icon, decoded once.
#[derive(Debug, Clone)]
pub enum AppIcon {
    Svg(svg::Handle),
    Raster(image::Handle),
}

/// What a workspace drag carries: a whole desktop (swapped with the one it
/// is dropped on) or one window (moved there).
#[derive(Debug, Clone)]
pub enum Dragged {
    Desk(i32),
    /// An app's icon: its windows (one, or the group's), all minimized or not.
    App { addresses: Vec<String>, ws: i32, minimized: bool },
    /// A segment of the connections group, to another place in it.
    Group(Seg),
    /// A Dynamic Island side orb dragged between Left and Right sides of the pill.
    Orb(OrbKind),
}

#[derive(Debug)]
pub struct Drag {
    pub what: Dragged,
    /// The pointer when the drag pending since the press first moved.
    pub origin: Option<Point>,
    /// The pointer's latest position while the drag is active.
    pub current: Option<Point>,
    /// Past the 6 px threshold: a drag, no longer a click.
    pub active: bool,
}

#[derive(Debug, Clone, Copy)]
struct Slide {
    from_x: f32,
    start: Instant,
}

const GROUP_SEGS: [Seg; 6] = [
    Seg::Wifi,
    Seg::Uplink,
    Seg::Vpn,
    Seg::Bluetooth,
    Seg::Devices,
    Seg::Clipsync,
];

#[derive(Debug, Clone)]
pub enum Msg {
    ToggleLoad,
    /// The island pill is the dormant handle again.
    PillGone,
    MediaCmd(media::Command),
    MediaScroll(f32),
    /// Right click on a foldable pill (Wi-Fi, VPN, media, tray chevron).
    Collapse(Seg),
    VoiceCancel,
    /// A recording's clock.
    Second,
    TrayMenu(usize),
    /// Middle click on a tray item (SNI `SecondaryActivate`).
    TrayMiddle(usize),
    FocusWorkspace(i32),
    /// Toggle Hyprland's default special workspace (`special:special`, Super+A).
    ToggleSpecial,
    FocusWindow(String),
    /// A press on a pill or an app icon: a drag or, released in place, a click.
    DragStart(Dragged),
    DragMove(Point),
    /// The left button released anywhere.
    DragEnd,
    /// The pointer over a workspace pill (the drop target), during a drag.
    WsHover(i32, bool),
    /// Windows' icons, drawn off the UI thread.
    Icons(Vec<(String, Option<AppIcon>)>),
    /// Right click on a pill: its desktop to the next monitor.
    WsToMonitor(i32),
    /// Right click on an app icon: its windows, all minimized or not.
    ToggleMinimized(Vec<String>, i32, bool),
    ScrollWorkspaces(f32),
    Hover(Option<Seg>),
    Press(Seg),
    /// The wheel on the speaker.
    Volume(f32),
    Noop,
    /// Right click on a tray item or Mouseless: open the quit confirmation card.
    TrayQuit(usize),
    /// Pointer left a specific segment (ignored if another segment is already hovered).
    HoverExit(Seg),
    /// The pointer rested on an applet's pill this long (its token).
    HoverDwell(u64, Seg),
    /// Warm the Monitor app after resting on the Usage pill for 120 ms.
    MonitorWarm(u64),
    /// Measured bounds of a connections-group segment at drag start.
    GroupBounds(u64, Seg, Option<Rectangle>),
    /// Animation frame for group-drag neighbor slides or the REC dot pulse.
    Frame,
    /// Hover entered (`Some(center_x)`) or left (`None`) an app icon in a
    /// workspace pill: its windows (the first names it when leaving).
    PreviewApp(Vec<String>, Option<f32>),
    /// Hover entered (`Some(center_x)`) or left (`None`) a workspace pill number.
    PreviewWs(i32, Option<f32>),
    /// Pointer moved along the workspace strip while a preview may be active.
    PreviewStripMove(f32),
    /// Pointer left the workspace strip or the bar surface.
    PreviewStripLeave,
    /// A button other than the left one came up.
    PointerUp,
    /// The drag's end proper (`DragEnd` after the preview's release).
    DragEndInner,
    /// The pointer left one of the bar's surfaces: no hover survives it.
    PointerLeft,
    /// Demand-driven trigger to measure whether the expanded tray would overflow.
    TrayMeasure(u64),
    /// Measured bounds of `bar-panel` and `Seg::TrayChevron` for tray overflow.
    TrayMeasured(u64, Option<Rectangle>, Option<Rectangle>),
    /// Click action forwarded from `surfaces::trayflyout`.
    TrayFlyoutAction(surfaces::trayflyout::Action),
    /// Smooth ~36 fps tick for the native GPU Dynamic Island audio equalizer while playing.
    EqTick,
    /// Open the Dynamic Island directly on a specific tab (e.g. clicking the Pomodoro orb).
    OpenIslandTab(&'static str),
    /// Scroll wheel on the collapsed Dynamic Island pill cycles between live views.
    IslandScroll(f32),
    /// Measured bounds of the main Dynamic Island pill (for orb left/right drag).
    IslandBounds(Option<Rectangle>),
    /// Liquid swallow pulse on the Dynamic Island pill when a popup is absorbed into it.
    IslandAbsorb,
}

/// The window previews over the bar's workspaces and icons: off, at the
/// user's request (a click goes straight there). While off nothing opens the
/// preview, so neither the probes that would feed it nor the presses it would
/// hold its input for are sent: each was a message, and a message rebuilds
/// every window's view.
pub(crate) const HOVER_PREVIEWS: bool = false;

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum PreviewTarget {
    App(String),
    Workspace(i32),
}

pub struct Topbar {
    /// The hovered segment, of those the bar acts on (the island, which wakes;
    /// the usage pill, which warms the Monitor). The veil under the others is
    /// the widget's own (hover.rs).
    pub hover: Option<Seg>,
    /// The pointer's latest rest on an applet's pill (`Msg::HoverDwell`):
    /// any move since, a drag or leaving it makes the older one stale.
    hover_switch_gen: u64,
    /// What main must do within the same update (`Bar::update`).
    pub forward: Option<Message>,
    /// The windows' icons by class; None inside: the class has none.
    pub icons: HashMap<String, Option<AppIcon>>,
    /// Classes whose icon is being made off the UI thread.
    icons_pending: HashSet<String>,
    /// The tray's raster icons by item, with the hash of their picture
    /// (`tray_raster`).
    tray_cache: RefCell<HashMap<String, (u64, image::Handle)>>,
    pub speaker: svg::Handle,
    pub battery: svg::Handle,
    pub cc: (svg::Handle, f32),
    /// The machine has a backlight (the brightness segment shows).
    pub brightness: bool,
    pub scroll_acc: f32,
    pub drag: Option<Drag>,
    pub ws_hover: Option<i32>,
    /// From settings.json (re-read every minute).
    pub group_saved: Vec<String>,
    pub wifi_expanded: bool,
    pub vpn_expanded: bool,
    pub clipsync_pill: bool,
    pub tray_expanded: bool,
    /// The load pill shows CPU and GPU too (right click).
    pub load_expanded: bool,
    pub media_expanded: bool,
    pub media_scroll: f32,
    /// The wheel's last event and last switch on the media pill.
    media_scroll_at: Option<Instant>,
    media_switched_at: Option<Instant>,
    /// While a group segment is dragged: the one it trades places with.
    pub group_over: Option<Seg>,
    /// settings.json `shell_animations`, default on.
    animations: bool,
    /// Generation counter for the Usage pill hover-warm timer.
    ram_hover_gen: u64,
    /// Generation counter for connections-group slot bounds queries.
    group_drag_gen: u64,
    /// Base slot rects of visible connections-group segments at drag start.
    group_slots: Vec<(Seg, Rectangle)>,
    /// Active neighbor slide animations during a connections-group drag.
    group_slides: Vec<(Seg, Slide)>,
    /// Reference epoch for the recording dot breathing phase.
    rec_epoch: Instant,
    /// Timestamp of the latest animation frame.
    frame_now: Instant,
    preview_target: Option<PreviewTarget>,
    pub(crate) preview_in_strip: bool,
    /// Automatic overflow collapse (never mutates `tray_expanded` / settings).
    pub tray_overflow: bool,
    /// Layout fingerprint last measured for tray overflow.
    tray_layout_key: Option<u64>,
    /// Retry counter when `visible_bounds` returns `None` before the bar maps.
    tray_measure_retries: u8,
    /// Animated presence state and exit snapshots for dynamic pills and labels.
    presence: RefCell<Presence>,
    /// The focused desktop's last change: its pill melts, a ring slides there.
    pub ws_switch: RefCell<crate::halo::Switch>,
    /// Phase accumulator for the Dynamic Island audio equalizer bars.
    eq_phase: f32,
    /// Currently scrolled compact preview tab on the collapsed Dynamic Island (`None` = auto priority).
    island_view: Option<&'static str>,
    /// Debounce timestamp for collapsed Dynamic Island scroll cycling.
    island_scroll_at: Option<Instant>,
    /// Measured bounds of the main Dynamic Island pill during an orb drag.
    island_bounds: Option<Rectangle>,
    /// Live preview of orb layout while dragging a side orb across the pill.
    orb_drag_layout: Option<OrbLayout>,
    /// Start timestamp of the liquid swallow pulse when a popup is absorbed by the island.
    island_absorb_at: Option<Instant>,
    /// The island pill coming and going (`surfaces::island::PillGrow`).
    pill_shift: RefCell<PillShift>,
}

/// What the island pill showed the last time it was built: it grows out of
/// the dormant handle when something starts to show, and goes back into it
/// with the media that was playing when that stops and nothing else is to
/// show (anything else takes the pill from where it is instead).
struct PillShift<P = media::Player> {
    /// It showed something (not the dormant handle).
    live: Option<bool>,
    /// When it started to: a pill new since then grows out of the handle (one
    /// on each display, so a moment, not a flag one of them would take).
    grew_at: Option<Instant>,
    /// It showed what is playing.
    was_media: bool,
    last_media: Option<P>,
    /// What it shows while it goes back into the handle.
    leaving: Option<P>,
}

impl<P> Default for PillShift<P> {
    fn default() -> Self {
        Self { live: None, grew_at: None, was_media: false, last_media: None, leaving: None }
    }
}

impl<P: Clone + PartialEq> PillShift<P> {
    /// Before the pill is built: what it goes back into the handle with. The
    /// media that just stopped, when it showed media, nothing `others` (a
    /// recording, an activity, a scrolled view, a focus timer) is to take the
    /// pill and it may move; while it goes, more of that ends it.
    fn leaving(&mut self, media_now: Option<&P>, others: bool, animate: bool) -> Option<P> {
        if let Some(p) = media_now {
            if self.last_media.as_ref() != Some(p) {
                self.last_media = Some(p.clone());
            }
            self.leaving = None;
        } else if others || !animate {
            self.leaving = None;
            self.last_media = None;
        } else if self.leaving.is_none() && self.was_media {
            self.leaving = self.last_media.take();
        }
        self.leaving.clone()
    }

    /// After it is built: `idle` the dormant handle, `media` what is playing
    /// (or leaving), `playing` media there is now. Since when a pill new on a
    /// display grows out of the handle.
    fn shown(&mut self, idle: bool, media: bool, playing: bool, now: Instant) -> Option<Instant> {
        if !media {
            self.leaving = None;
        }
        let shrinking = media && !playing && self.leaving.is_some();
        if !idle && !shrinking && self.live == Some(false) {
            self.grew_at = Some(now);
        } else if idle || self.grew_at.is_some_and(|at| now.saturating_duration_since(at) >= surfaces::island::GROWS_FOR) {
            self.grew_at = None;
        }
        self.live = Some(!idle);
        self.was_media = media && playing;
        self.grew_at
    }
}

impl Topbar {
    /// The pointer came over `seg`: with an applet's card open and nothing
    /// dragged, an applet's pill opens its card once the pointer rests there
    /// (the token to wait with). Passing over it on the way to something
    /// else, or pressing, opens nothing (R-F36).
    fn rests_on(&mut self, seg: Option<Seg>, applet_open: bool) -> Option<(u64, Seg)> {
        self.hover_switch_gen = self.hover_switch_gen.wrapping_add(1);
        let seg = seg.filter(|s| applet_open && self.drag.is_none() && s.is_applet())?;
        Some((self.hover_switch_gen, seg))
    }

    /// A press on the bar: the rest waited for opens nothing. A click
    /// before the rest's time already asked for the card; the rest asking
    /// again would take the click after for its own (ex-F87).
    fn pressed(&mut self) {
        self.hover_switch_gen = self.hover_switch_gen.wrapping_add(1);
    }

    /// It rested: still there, untouched since.
    fn rested(&self, token: u64, seg: Seg) -> bool {
        token == self.hover_switch_gen && self.hover == Some(seg) && self.drag.is_none()
    }

    pub fn new(look: Look) -> Topbar {
        let mut t = Topbar {
            hover: None,
            forward: None,
            icons: HashMap::new(),
            icons_pending: HashSet::new(),
            tray_cache: RefCell::new(HashMap::new()),
            speaker: glyphs::speaker(0.5, look.fg),
            battery: glyphs::battery(1.0, false, true, look.fg, look.pill),
            cc: glyphs::control_center(14.0, look.fg),
            brightness: std::fs::read_dir("/sys/class/backlight").is_ok_and(|mut d| d.next().is_some()),
            scroll_acc: 0.0,
            drag: None,
            hover_switch_gen: 0,
            ws_hover: None,
            group_saved: Vec::new(),
            wifi_expanded: false,
            vpn_expanded: true,
            clipsync_pill: false,
            tray_expanded: true,
            load_expanded: false,
            media_expanded: true,
            media_scroll: 0.0,
            media_scroll_at: None,
            media_switched_at: None,
            group_over: None,
            animations: true,
            ram_hover_gen: 0,
            group_drag_gen: 0,
            group_slots: Vec::new(),
            group_slides: Vec::new(),
            rec_epoch: Instant::now(),
            frame_now: Instant::now(),
            preview_target: None,
            preview_in_strip: false,
            tray_overflow: false,
            tray_layout_key: None,
            tray_measure_retries: 0,
            presence: RefCell::new(Presence::new()),
            ws_switch: RefCell::new(crate::halo::Switch::default()),
            eq_phase: 0.0,
            island_view: None,
            island_scroll_at: None,
            island_bounds: None,
            orb_drag_layout: None,
            island_absorb_at: None,
            pill_shift: RefCell::default(),
        };
        t.read_settings();
        t
    }

    /// The pills' switches the QML settings keep.
    pub fn read_settings(&mut self) {
        let v = crate::settings::current();
        let flag = |k: &str, d: bool| v.get(k).and_then(|x| x.as_bool()).unwrap_or(d);
        self.group_saved = v
            .get("bar_group_order")
            .and_then(|x| x.as_array())
            .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        self.wifi_expanded = flag("wifi_pill_expanded", false);
        self.vpn_expanded = flag("vpn_pill_expanded", true);
        self.clipsync_pill = flag("clipsync_pill", false);
        self.tray_expanded = flag("sys_tray_expanded", true);
        self.media_expanded = flag("media_pill_expanded", true);
        self.animations = flag("shell_animations", true);
        if !self.animations {
            self.presence.get_mut().snap_all();
        }
    }

    /// The drawn glyphs that follow the volume, the battery and the theme.
    pub fn rebuild_glyphs(&mut self, s: &Ctx<'_>) {
        let level = if s.sv.audio.muted { 0.0 } else { s.sv.audio.volume.clamp(0.0, 1.0) };
        self.speaker = glyphs::speaker(level, s.look.fg);
        let low = surfaces::kit::nevoa().then_some(s.look.danger);
        self.battery = glyphs::battery_in(s.sv.power.level, s.sv.power.charging, s.sv.power.plugged, s.look.fg, low);
        self.cc = glyphs::control_center(14.0, s.look.fg);
    }

    /// A tray item's raster icon as a handle made once per picture: the
    /// app's pixmap, or a monochrome one recoloured to `fg`. Made on the
    /// first view that needs it and kept while the picture stays the same
    /// (a new Handle per view would upload a texture on every redraw).
    pub fn tray_raster(&self, item: &tray::Item, src: Option<&Path>, fg: [u8; 4]) -> Option<image::Handle> {
        let mono = item.monochrome;
        let hash = match (src, &item.icon) {
            (Some(p), _) => hash_path(p, mono.then_some(fg)),
            (None, tray::Icon::Pixels { width, height, rgba }) => hash_pixels(*width, *height, rgba, mono.then_some(fg)),
            _ => return None,
        };
        let key = tray_cache_key(item);
        let mut cache = self.tray_cache.borrow_mut();
        if let Some((h, handle)) = cache.get(&key)
            && *h == hash
        {
            return Some(handle.clone());
        }
        let handle = match (src, &item.icon) {
            (Some(p), _) if mono => tint_file(p, fg)?,
            (Some(p), _) => image::Handle::from_path(p),
            (None, tray::Icon::Pixels { width, height, rgba }) if mono => {
                image::Handle::from_rgba(*width, *height, tint_rgba(rgba, fg))
            }
            (None, tray::Icon::Pixels { width, height, rgba }) => image::Handle::from_rgba(*width, *height, rgba.clone()),
            _ => return None,
        };
        // Items come and go: a stale entry or two is fine, a growing map is not.
        if cache.len() > 64 {
            cache.clear();
        }
        cache.insert(key, (hash, handle.clone()));
        Some(handle)
    }

    /// Drops cached raster handles for tray items no longer present in `state`.
    pub fn prune_tray_cache(&self, state: &tray::State) {
        let mut cache = self.tray_cache.borrow_mut();
        if cache.is_empty() {
            return;
        }
        let live: HashSet<String> = state.items.iter().map(tray_cache_key).collect();
        cache.retain(|k, _| live.contains(k));
    }

    /// The icons of the windows' classes, looked up once each.
    /// Native/core LumeOS apps resolve to our bespoke squircle SVG family first.
    /// The rest off the UI thread: a class seen for the first time walks the
    /// icon themes and draws an SVG (the very first one reads every .desktop
    /// file too), and an app opening must not stop the bar for that.
    pub fn sync_icons(&mut self, state: &hypr::State) -> Task<Message> {
        let mut wanted = Vec::new();
        for c in &state.clients {
            if self.icons.contains_key(&c.class) || self.icons_pending.contains(&c.class) {
                continue;
            }
            if let Some(bytes) = lume_ui::lume_icons::svg_for_class(&c.class) {
                self.icons.insert(c.class.clone(), Some(AppIcon::Svg(svg::Handle::from_memory(bytes))));
                continue;
            }
            self.icons_pending.insert(c.class.clone());
            wanted.push(c.class.clone());
        }
        if wanted.is_empty() {
            return Task::none();
        }
        cosmic::task::future(async move {
            let classes = wanted.clone();
            let made = tokio::task::spawn_blocking(move || {
                let icon = |class: &str| {
                    icons::for_class(class).and_then(|p: PathBuf| crate::surfaces::dock::draw_icon(&p, 36).map(AppIcon::Raster))
                };
                classes
                    .into_iter()
                    .map(|class| {
                        let icon = icon(&class);
                        (class, icon)
                    })
                    .collect::<Vec<_>>()
            })
            .await
            .unwrap_or_else(|e| {
                log::warn!("window icons not drawn: {e}");
                wanted.into_iter().map(|class| (class, None)).collect()
            });
            Message::Topbar(Msg::Icons(made))
        })
    }

    /// LumeOS Dynamic Island (iOS Obsidian default / Frosted): minimalist idle
    /// capsule, scroll-to-cycle compact views, normal SF Pro typography, and up
    /// to 4 simultaneous draggable side orbs (`media`, `focus`, `shelf`, `buds`).
    /// Hides cleanly when disabled (`island_enabled = false`) or while the
    /// unified expanded island surface is open (`s.island_open`).
    fn dynamic_island<'a>(&'a self, s: &Ctx<'a>) -> Element<'a, Msg> {
        use lume_ui::text::{self as ui_text, Style as TextStyle};

        if !s.config.island_enabled {
            return widget::Space::new().width(0).height(0).into();
        }
        if s.island_open {
            // The island is the pill now; when it is gone, the pill is as it is.
            *self.pill_shift.borrow_mut() = PillShift::default();
            if s.config.island_max_orbs == 0 {
                surfaces::island::glass::bar_pill_is(None);
                return widget::Space::new().width(0).height(0).into();
            }
        }

        let style = s.config.island_style;
        let is_compact = style == IslandStyle::Compact;
        let is_notch = style == IslandStyle::Notch;
        let obsidian = s.config.island_skin == IslandSkin::Obsidian;

        let pill_look = s.base_look;
        let hovered = self.hover == Some(Seg::Island);
        let dark = pill_look.dark || (obsidian && !surfaces::kit::nevoa());

        let pill_t = &tokens::now().bar;
        let new_look = surfaces::kit::nevoa();
        let (bg, edge, shadow_color, fg, fg_muted) = if new_look {
            // Without the glass, the sheet nothing shows through; with it, the
            // glass's own colours take its place below.
            let solid = pill_look.sheet.solid;
            let bg = if hovered { lume_ui::palette::atop(pill_look.control.fill, solid) } else { solid };
            (
                bg,
                lume_ui::palette::atop(pill_look.sheet.line, bg),
                pill_look.bar.get(pill_look.dark).art_shadow,
                pill_look.fg,
                pill_look.fg_subtle,
            )
        } else if obsidian {
            let bg = if hovered {
                Color::from_rgb(0.048, 0.055, 0.076)
            } else {
                Color::from_rgb(0.020, 0.024, 0.035)
            };
            let edge = if hovered {
                Color::from_rgba(1.0, 1.0, 1.0, 0.09)
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.04)
            };
            (
                bg,
                edge,
                Color::from_rgba(0.0, 0.0, 0.0, 0.22),
                Color::WHITE,
                Color::from_rgba(1.0, 1.0, 1.0, 0.62),
            )
        } else if pill_look.dark {
            let bg = if hovered {
                Color::from_rgb(0.130, 0.142, 0.182)
            } else {
                Color::from_rgb(0.095, 0.104, 0.135)
            };
            let edge = if hovered {
                Color { a: 0.16, ..pill_look.accent }
            } else {
                Color::from_rgba(1.0, 1.0, 1.0, 0.06)
            };
            (
                bg,
                edge,
                Color::from_rgba(0.0, 0.0, 0.0, 0.18),
                Color::from_rgb8(0xF5, 0xF7, 0xFC),
                Color::from_rgba(0.922, 0.941, 0.980, 0.66),
            )
        } else {
            let bg = if hovered {
                Color::WHITE
            } else {
                Color::from_rgb(0.962, 0.972, 0.990)
            };
            let edge = if hovered {
                Color { a: 0.18, ..pill_look.accent }
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.08)
            };
            (
                bg,
                edge,
                Color::from_rgba(0.039, 0.078, 0.165, 0.12),
                Color::from_rgb8(0x12, 0x15, 0x1C),
                Color::from_rgba(0.071, 0.082, 0.110, 0.62),
            )
        };

        // The island's Liquid Glass (F73): a card of its opacity over lume-comp's
        // lens, in the gray of the tone lume-comp chose for it, and what is
        // written on it in that tone's colors.
        let glass = surfaces::island::glass::IslandGlass::now(
            s.config.island_glass,
            surfaces::island::glass::BAR_LENS,
            pill_look.dark,
        );
        let (bg, edge, fg, fg_muted) = match glass {
            Some(g) => (
                g.card(if hovered { 0.06 } else { 0.0 }),
                g.rim(),
                g.fg(),
                g.fg_muted(),
            ),
            None => (bg, edge, fg, fg_muted),
        };
        let eq_color = surfaces::island::media_ink(&pill_look, s.config.island_skin, glass);
        let dark = glass.map_or(dark, |g| g.dark());

        let accent = pill_look.accent;
        // The accent written with: on the glass, its variant for the glass's tone.
        let ink = glass.map_or(accent, |g| g.accent_text(accent));
        let good = Color::from_rgb8(0x30, 0xD1, 0x58);
        let amber = Color::from_rgb8(0xF5, 0x9E, 0x0B);
        // The green is written with: on the glass, as far as it reads there.
        let (good, amber) = if new_look {
            (glass.map_or(pill_look.success, |g| g.success()), pill_look.mark.focus)
        } else {
            (good, amber)
        };
        // A dot and what is said beside it.
        let (dot, dot_gap) = if new_look { (6.0, 8.0) } else { (7.0, 6.0) };
        let red = if new_look {
            pill_look.mark.recording
        } else if dark { Color::from_rgb8(0xFF, 0x45, 0x3A) } else { Color::from_rgb8(0xE5, 0x39, 0x35) };

        let now_unix = chrono::Utc::now().timestamp();
        let rec_since = s.sv.sys.screenrec.or(s.sv.sys.voice);
        let media_now = s.media.current();
        let pomo_on = s.island.pomo_running;
        let activity = s.island.activity.as_ref();

        // Resolve scrolled preview override (cleared automatically if disabled)
        let scrolled_view = self.island_view.filter(|&v| match v {
            "live" => s.config.island_modules.media,
            "shelf" => s.config.island_modules.shelf,
            "focus" => s.config.island_modules.focus,
            "mirror" => s.config.island_modules.mirror,
            _ => false,
        });
        // Stopped: the pill goes back into the handle with what was playing,
        // unless something else is to show in it.
        let others = rec_since.is_some() || s.sv.sys.transcribing || activity.is_some() || scrolled_view.is_some() || pomo_on;
        let leaving = self.pill_shift.borrow_mut().leaving(
            media_now,
            others,
            self.animations && s.config.island_physics != IslandPhysics::Reduced,
        );
        let media = media_now.or(leaving.as_ref());

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Primary {
            Rec,
            Activity,
            Media,
            Shelf,
            Focus,
            Mirror,
            Idle,
        }

        let make_dot = |sz: f32, c: Color| -> Element<'a, Msg> {
            container(widget::Space::new())
                .width(sz)
                .height(sz)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(c.into()),
                    border: Border { radius: (sz / 2.0).into(), ..Default::default() },
                    ..Default::default()
                })))
                .into()
        };

        let (primary, inner, on_left, on_right): (Primary, Element<'a, Msg>, Msg, Msg) = if let Some(since) = rec_since {
            let secs = (now_unix - since).max(0);
            let clock = format!("{:02}:{:02}", secs / 60, secs % 60);
            let is_screen = s.sv.sys.screenrec.is_some();
            let alpha = self.rec_dot_opacity();
            let dot_color = Color { a: alpha, ..red };
            let label_txt = if is_screen { "REC" } else { "Whisper" };
            let el = row![
                make_dot(dot, dot_color),
                ui_text::emphasized(label_txt, TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg)),
                ui_text::subheadline(clock)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg_muted)),
            ]
            .spacing(dot_gap)
            .align_y(Alignment::Center)
            .into();
            let right_action = if is_screen { Msg::Press(Seg::ScreenRec) } else { Msg::Press(Seg::Voice) };
            (Primary::Rec, el, Msg::OpenIslandTab("live"), right_action)
        } else if s.sv.sys.transcribing {
            let lead: Element<'a, Msg> = if new_look { right::sym("mic_fill", 11.0, fg) } else { make_dot(dot, ink) };
            let el = row![
                lead,
                ui_text::emphasized("Transcribing…", TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg)),
            ]
            .spacing(dot_gap)
            .align_y(Alignment::Center)
            .into();
            (Primary::Rec, el, Msg::OpenIslandTab("live"), Msg::VoiceCancel)
        } else if let Some(act) = activity {
            let lead = svg(glyphs::lume_logo(eq_color)).width(11).height(11);
            let mut parts: Vec<Element<'a, Msg>> = vec![
                lead.into(),
                ui_text::emphasized(surfaces::island::truncate_chars(&act.title, 18), TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg))
                    .into(),
            ];
            if !act.badge.is_empty() {
                let (badge_bg, badge_ink) = match new_look {
                    true => (pill_look.control.fill_2, fg),
                    false => (Color { a: if dark { 0.18 } else { 0.12 }, ..accent }, if dark { Color::WHITE } else { ink }),
                };
                parts.push(
                    container(
                        ui_text::emphasized(surfaces::island::truncate_chars(&act.badge, 8), TextStyle::Footnote)
                            .wrapping(cosmic::iced::widget::text::Wrapping::None)
                            .class(cosmic::style::Text::Color(badge_ink)),
                    )
                    .padding([1, 6])
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(badge_bg.into()),
                        border: Border { radius: 5.0.into(), ..Default::default() },
                        ..Default::default()
                    })))
                    .into(),
                );
            }
            let el = row(parts).spacing(7).align_y(Alignment::Center).into();
            (Primary::Activity, el, Msg::OpenIslandTab("live"), Msg::Noop)
        } else if scrolled_view == Some("shelf") {
            let n = s.island.shelf_count;
            let cnt = if n == 1 { "1 file".to_string() } else { format!("{n} files") };
            let el = row![
                right::sym("folder_open", 12.0, shelf_ink(new_look, fg)),
                ui_text::emphasized("Shelf", TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg)),
                ui_text::subheadline(cnt)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg_muted)),
            ]
            .spacing(dot_gap)
            .align_y(Alignment::Center)
            .into();
            (Primary::Shelf, el, Msg::OpenIslandTab("shelf"), Msg::Noop)
        } else if scrolled_view == Some("focus") {
            let clock = format!("{:02}:{:02}", s.island.pomo_secs / 60, s.island.pomo_secs % 60);
            let el = row![
                make_dot(dot, amber),
                ui_text::emphasized("Focus", TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg)),
                ui_text::emphasized(clock, TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg_muted)),
            ]
            .spacing(dot_gap)
            .align_y(Alignment::Center)
            .into();
            (Primary::Focus, el, Msg::OpenIslandTab("focus"), Msg::Noop)
        } else if scrolled_view == Some("mirror") {
            let el = row![
                right::sym("picture_in_picture", 12.0, fg_muted),
                ui_text::emphasized("Mirror", TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg)),
                ui_text::subheadline("Camera")
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg_muted)),
            ]
            .spacing(dot_gap)
            .align_y(Alignment::Center)
            .into();
            (Primary::Mirror, el, Msg::OpenIslandTab("mirror"), Msg::Noop)
        } else if let Some(p) = media {
            let raw = if p.title.trim().is_empty() { p.identity.trim() } else { p.title.trim() };
            let title = surfaces::island::truncate_chars(raw, if is_compact { 12 } else { 17 });
            let artist = if is_compact { String::new() } else { surfaces::island::truncate_chars(p.artist.trim(), 12) };
            let eq = equalizer_bars(p.playing, self.animations, eq_color, 11.0);
            let art_side = if is_compact { 16.0 } else { 19.0 };
            let art_note = if is_compact { 9.0 } else { 10.0 };
            let art_bg = pill_look.mark.music;
            let art_radius = pill_t.art_radius;
            let art = container(right::sym("music_note", art_note, Color::WHITE))
                .width(art_side)
                .height(art_side)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(art_bg.into()),
                    border: Border { radius: art_radius.into(), ..Default::default() },
                    ..Default::default()
                })));
            let mut label_parts: Vec<Element<'a, Msg>> = vec![
                ui_text::emphasized(title, TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg))
                    .into(),
            ];
            if !artist.is_empty() {
                label_parts.push(
                    ui_text::subheadline(format!("· {artist}"))
                        .wrapping(cosmic::iced::widget::text::Wrapping::None)
                        .class(cosmic::style::Text::Color(fg_muted))
                        .into(),
                );
            }
            let el = row![
                art,
                row(label_parts).spacing(5).align_y(Alignment::Center),
                eq,
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into();
            (Primary::Media, el, Msg::OpenIslandTab("live"), Msg::MediaCmd(media::Command::PlayPause))
        } else if scrolled_view == Some("live") {
            let el = row![
                right::sym("music_note", 11.5, fg_muted),
                ui_text::emphasized("Now Playing", TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg)),
            ]
            .spacing(dot_gap)
            .align_y(Alignment::Center)
            .into();
            (Primary::Media, el, Msg::OpenIslandTab("live"), Msg::Noop)
        } else if pomo_on {
            let clock = format!("{:02}:{:02}", s.island.pomo_secs / 60, s.island.pomo_secs % 60);
            let el = row![
                make_dot(dot, amber),
                ui_text::emphasized("Focus", TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg)),
                ui_text::emphasized(clock, TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg_muted)),
            ]
            .spacing(dot_gap)
            .align_y(Alignment::Center)
            .into();
            (Primary::Focus, el, Msg::OpenIslandTab("focus"), Msg::OpenIslandTab("focus"))
        } else {
            // Ultra-minimalist iOS idle capsule: pure empty pill with no icon inside.
            (Primary::Idle, widget::Space::new().width(0).height(0).into(), Msg::Press(Seg::Island), Msg::Noop)
        };

        let is_idle = primary == Primary::Idle;
        let shrinking = media_now.is_none() && leaving.is_some() && primary == Primary::Media;
        let grow_at = self.pill_shift.borrow_mut().shown(is_idle, primary == Primary::Media, media_now.is_some(), Instant::now());
        if is_idle && (s.config.island_auto_hide_idle || style == IslandStyle::Hidden) {
            return widget::Space::new().width(0).height(0).into();
        }

        // Subtle liquid swallow pulse when an island-docked popup gets absorbed into the pill!
        let absorb_swell: f32 = self
            .island_absorb_at
            .and_then(|t0| {
                let t = self.frame_now.saturating_duration_since(t0).as_secs_f32();
                (t < 0.42).then(|| {
                    // Single elastic swell + soft settle: peaks ~+0.55 around t=80ms, settles cleanly
                    ((-9.5 * t).exp() * (16.0 * t).sin() * 1.85).clamp(-0.18, 1.0)
                })
            })
            .unwrap_or(0.0);

        let base_pill_h = if is_notch {
            32.0
        } else if is_compact {
            26.0
        } else {
            ISLAND_H
        };
        let pill_h = (base_pill_h + 2.2 * absorb_swell).clamp(8.0, 34.0);
        let extra_pad = (7.5 * absorb_swell).max(0.0);
        let pad_x = if is_compact {
            (8.0 + extra_pad, 9.0 + extra_pad)
        } else if is_notch {
            (13.0 + extra_pad, 14.0 + extra_pad)
        } else {
            (9.0 + extra_pad, 11.0 + extra_pad)
        };

        let pill_edge = if absorb_swell > 0.02 {
            let boost = 0.16 * absorb_swell;
            Color { a: (edge.a + boost).min(0.32), ..edge }
        } else {
            edge
        };
        let pill_shadow = if new_look {
            Shadow { color: shadow_color, offset: Vector::new(0.0, pill_t.art_shadow_y), blur_radius: pill_t.art_shadow_blur }
        } else {
            Shadow { color: shadow_color, offset: Vector::new(0.0, 0.5), blur_radius: 3.5 }
        };
        // A glass pill's rim is a physical pixel (`PillCoat::hairline`), the
        // notch's too.
        let border_w = match glass {
            Some(_) => 1.0,
            None if is_notch => 0.0,
            None => 0.5,
        };

        let radius = if is_notch {
            cosmic::iced::border::Radius {
                top_left: 0.0,
                top_right: 0.0,
                bottom_right: 14.0,
                bottom_left: 14.0,
            }
        } else {
            (pill_h / 2.0).into()
        };

        let capsule: Element<'a, Msg> = if is_idle {
            let handle = surfaces::island::glass::Handle::of(glass, dark);
            crate::idle_pill::IdlePill {
                id: Seg::Island.id(),
                label: ui_text::emphasized("Open Hub", TextStyle::Subheadline)
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(handle.ink))
                    .into(),
                awake: hovered && !s.island_open,
                animated: self.animations,
                notch: is_notch,
                swell: absorb_swell,
                handle,
            }
            .into()
        } else {
            surfaces::island::PillGrow {
                id: Seg::Island.id(),
                content: container(inner)
                    .height(pill_h)
                    .padding(Padding { top: 0.0, bottom: 0.0, left: pad_x.0, right: pad_x.1 })
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .into(),
                coat: surfaces::island::PillCoat {
                    bg,
                    border: Border {
                        radius,
                        width: border_w,
                        color: if is_notch && glass.is_none() { Color::TRANSPARENT } else { pill_edge },
                    },
                    shadow: pill_shadow,
                    hairline: glass.is_some(),
                },
                lens: glass.is_some() && !s.island_open,
                tone: glass.map_or(0.0, |g| g.tone),
                notch: is_notch,
                grow_at,
                leaving: shrinking,
                animated: self.animations && s.config.island_physics != IslandPhysics::Reduced,
                physics: s.config.island_physics,
                on_gone: Msg::PillGone,
            }
            .into()
        };

        let mut main_area = mouse_area(capsule)
            .interaction(mouse::Interaction::Pointer)
            .on_enter(Msg::Hover(Some(Seg::Island)))
            .on_exit(Msg::HoverExit(Seg::Island))
            .on_press(on_left)
            .on_right_press(on_right)
            .on_scroll(|d| {
                Msg::IslandScroll(match d {
                    mouse::ScrollDelta::Lines { y, .. } => y,
                    mouse::ScrollDelta::Pixels { y, .. } => y,
                })
            });
        if media.is_some() {
            main_area = main_area.on_middle_press(Msg::MediaCmd(media::Command::Next));
        }
        let main_pill: Element<'a, Msg> = if s.island_open {
            // Preserve exact horizontal width for companion side orbs while
            // `lume_island` owns the pill visuals on `Layer::Overlay`.
            widget::motion(main_area).opacity(0.0).into()
        } else if is_idle {
            // All the woken pill's place, and a little more: the handle is easy
            // to find and the pointer stays on it while it grows.
            bar_hit_x(main_area, 4.0, 4.0)
        } else {
            bar_hit(main_area)
        };

        // Up to 4 simultaneous live draggable side orbs (`media`, `focus`, `shelf`, `buds`).
        let max_orbs = s.config.island_max_orbs as usize;
        if max_orbs == 0 {
            return main_pill;
        }

        let buds_pct: Option<i32> = if s.sv.buds.connected {
            let l = s.sv.buds.left;
            let r = s.sv.buds.right;
            match (l >= 0, r >= 0) {
                (true, true) => Some((l + r) / 2),
                (true, false) => Some(l),
                (false, true) => Some(r),
                (false, false) => None,
            }
        } else {
            None
        };

        let is_orb_active = |k: OrbKind| -> bool {
            match k {
                OrbKind::Media => media.is_some() && primary != Primary::Media,
                OrbKind::Focus => pomo_on && primary != Primary::Focus,
                OrbKind::Shelf => s.island.shelf_count > 0 && primary != Primary::Shelf,
                OrbKind::Buds => s.sv.buds.connected,
            }
        };

        // Respect max_orbs priority order (Media, Focus, Shelf, Buds)
        let mut allowed = Vec::with_capacity(max_orbs);
        for k in OrbKind::ALL {
            if is_orb_active(k) && allowed.len() < max_orbs {
                allowed.push(k);
            }
        }
        if allowed.is_empty() {
            return main_pill;
        }

        let orb_h = if is_compact { 26.0 } else { ISLAND_H };
        let layout = self.orb_drag_layout.unwrap_or(s.config.island_orbs);
        let dragging_orb = match &self.drag {
            Some(Drag { what: Dragged::Orb(k), active: true, .. }) => Some(*k),
            _ => None,
        };

        let build_orb = |kind: OrbKind| -> Element<'a, Msg> {
            let is_dragged = dragging_orb == Some(kind);
            let orb_edge = if is_dragged {
                Color::from_rgba(1.0, 1.0, 1.0, 0.42)
            } else {
                edge
            };
            let content: Element<'a, Msg> = match kind {
                OrbKind::Media => {
                    let playing = media.is_some_and(|p| p.playing);
                    equalizer_bars(playing, self.animations, eq_color, 10.0)
                }
                OrbKind::Focus => {
                    let clock = format!("{:02}:{:02}", s.island.pomo_secs / 60, s.island.pomo_secs % 60);
                    row![
                        make_dot(6.5, amber),
                        ui_text::emphasized(clock, TextStyle::Footnote)
                            .wrapping(cosmic::iced::widget::text::Wrapping::None)
                            .class(cosmic::style::Text::Color(fg)),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center)
                    .into()
                }
                OrbKind::Shelf => {
                    row![
                        right::sym("folder_open", 11.0, shelf_ink(new_look, fg)),
                        ui_text::emphasized(s.island.shelf_count.to_string(), TextStyle::Footnote)
                            .wrapping(cosmic::iced::widget::text::Wrapping::None)
                            .class(cosmic::style::Text::Color(fg)),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into()
                }
                OrbKind::Buds => {
                    let pct_txt = buds_pct.map(|p| format!("{p}%")).unwrap_or_else(|| "Buds".to_string());
                    row![
                        right::sym("headphones", 11.5, good),
                        ui_text::emphasized(pct_txt, TextStyle::Footnote)
                            .wrapping(cosmic::iced::widget::text::Wrapping::None)
                            .class(cosmic::style::Text::Color(good)),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into()
                }
            };

            let pad_h = match kind {
                OrbKind::Media => 0.0,
                _ => 8.0,
            };
            let mut laid = container(content)
                .height(orb_h)
                .padding(Padding { top: 0.0, bottom: 0.0, left: pad_h, right: pad_h })
                .align_x(Alignment::Center)
                .align_y(Alignment::Center);
            if kind == OrbKind::Media {
                laid = laid.width(orb_h);
            }
            let orb: Element<'a, Msg> = match glass {
                // In glass, the light of the island's lens along its edge, inside
                // the pill's rim of one physical pixel: the bar's popups' light
                // (`Edge::Soft`), which lume-comp draws on the island too, so
                // that the island and its orbs have the same edge.
                // The new look has no light along an edge: the line alone.
                Some(g) if new_look => lume_ui::frame::framed(
                    laid,
                    bg,
                    orb_h / 2.0,
                    // Laid on the orb by the frame: not the edge, that is so already.
                    lume_ui::palette::FrameColors::line(if is_dragged { orb_edge } else { g.line() }),
                    pill_shadow,
                )
                .into(),
                Some(g) => lume_ui::frame::framed(
                    laid,
                    bg,
                    orb_h / 2.0,
                    lume_ui::palette::FrameColors { outer: orb_edge, inner: Color::TRANSPARENT },
                    pill_shadow,
                )
                .lens(g.tone)
                .edge(lume_ui::relief::Edge::Soft)
                .into(),
                None => laid
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(bg.into()),
                        border: Border { radius: (orb_h / 2.0).into(), width: 0.5, color: orb_edge },
                        shadow: pill_shadow,
                        ..Default::default()
                    })))
                    .into(),
            };

            let mut area = mouse_area(orb)
                .interaction(if is_dragged { mouse::Interaction::Grabbing } else { mouse::Interaction::Grab })
                .on_press(Msg::DragStart(Dragged::Orb(kind)));
            if kind == OrbKind::Media {
                area = area.on_right_press(Msg::MediaCmd(media::Command::PlayPause));
            }
            let hit = bar_hit(area);
            match s.island_morph {
                Some(morph) => surfaces::island::beside(hit, morph),
                None => hit,
            }
        };

        // Left orbs: inside-out order means index 0 sits right next to the pill,
        // so visual left-to-right order is `left.rev()`.
        let mut cluster: Vec<Element<'a, Msg>> = Vec::new();
        for kind in layout.left_items().into_iter().rev() {
            if allowed.contains(&kind) {
                cluster.push(build_orb(kind));
            }
        }
        cluster.push(main_pill);
        for kind in layout.right_items() {
            if allowed.contains(&kind) {
                cluster.push(build_orb(kind));
            }
        }

        row(cluster).spacing(6).align_y(Alignment::Center).into()
    }

    /// The bar's content (exact docs/topbar-tahoe.html order):
    /// Active App + Workspaces left, Dynamic Island centered,
    /// Tray/Load/Connections + Status/Search/CC + Clock/Notifications right.
    pub fn view<'a>(&'a self, s: &Ctx<'a>) -> Element<'a, Msg> {
        self.sync_presence(s);
        let m = Measures::now();
        let now = Instant::now();
        let switching = {
            let mut sw = self.ws_switch.borrow_mut();
            sw.see(s.sv.hypr.active, self.animations, now);
            sw.running(now)
        };
        let recording = s.sv.sys.screenrec.is_some() || s.sv.sys.voice.is_some();
        let animating = (recording && self.animations)
            || !self.group_slides.is_empty()
            || self.presence_animating()
            || switching
            || self.island_absorb_at.is_some();
        let radius = s.config.topbar_radius;
        let dark = s.base_look.dark;
        let opaque_mode = s.base_look.panel.a >= 0.995;
        let alpha = if opaque_mode { 1.0 } else { s.base_look.shell.clamp(0.76, 0.94) };
        let pill_bg = if dark {
            Color::from_rgba(0.086, 0.094, 0.125, alpha)
        } else {
            Color::from_rgba(0.965, 0.976, 0.996, alpha)
        };
        let pill_edge = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.095)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.16)
        };
        let pill_shadow = if dark {
            Color::from_rgba(0.0, 0.0, 0.0, 0.30)
        } else {
            Color::from_rgba(0.039, 0.078, 0.165, 0.15)
        };
        let wrap = move |el: Element<'a, Msg>| -> Element<'a, Msg> {
            container(el)
                .height(ISLAND_H)
                .padding([0, 7])
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(pill_bg.into()),
                    border: Border { radius: radius.into(), width: 1.0, color: pill_edge },
                    shadow: Shadow { color: pill_shadow, offset: Vector::new(0.0, 3.0), blur_radius: 12.0 },
                    ..Default::default()
                })))
                .into()
        };

        let (left_section, right_section) = if matches!(s.config.topbar_style, TopbarStyle::Islands | TopbarStyle::MultiIslands) {
            if s.config.topbar_style == TopbarStyle::MultiIslands {
                // Separate tactile island per module: [App] [Workspaces] · [Island] · [Controls] [Status+Clock]
                let mut left_islands: Vec<Element<'a, Msg>> = Vec::new();
                if s.config.topbar_show_app {
                    left_islands.push(wrap(self.app_chip_only(s)));
                }
                left_islands.push(wrap(self.ws_strip_only(s)));

                let ctrl_pills = self.right_pills(s);
                let mut right_islands: Vec<Element<'a, Msg>> = Vec::new();
                if !ctrl_pills.is_empty() {
                    right_islands.push(wrap(row(ctrl_pills).spacing(0).align_y(Alignment::Center).into()));
                }
                right_islands.push(wrap(
                    row![
                        self.status_pill(s),
                        widget::Space::new().width(m.group_gap),
                        self.calendar_pill(s),
                    ]
                    .spacing(0)
                    .align_y(Alignment::Center)
                    .into(),
                ));
                (
                    row(left_islands).spacing(6).align_y(Alignment::Center).into(),
                    row(right_islands).spacing(6).align_y(Alignment::Center).into(),
                )
            } else {
                let left_el: Element<'a, Msg> = self.workspaces(s);
                let mut pills = self.right_pills(s);
                pills.push(self.status_pill(s));
                pills.push(widget::Space::new().width(m.group_gap).into());
                pills.push(self.calendar_pill(s));
                let right_el: Element<'a, Msg> = row(pills).spacing(0).align_y(Alignment::Center).into();
                (wrap(left_el), wrap(right_el))
            }
        } else {
            let left_el: Element<'a, Msg> = self.workspaces(s);
            let mut pills = self.right_pills(s);
            pills.push(self.status_pill(s));
            pills.push(widget::Space::new().width(m.group_gap).into());
            pills.push(self.calendar_pill(s));
            let right_el: Element<'a, Msg> = row(pills).spacing(0).align_y(Alignment::Center).into();
            (left_el, right_el)
        };

        let base = row![
            left_section,
            widget::Space::new().width(Length::Fill),
            right_section,
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .height(Length::Fill);

        let center_align = if s.config.island_style == IslandStyle::Notch {
            Alignment::Start
        } else {
            Alignment::Center
        };
        let center = container(self.dynamic_island(s))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(center_align);

        lume_ui::pace::paced(
            stack![base, center]
                .width(Length::Fill)
                .height(Length::Fill),
            animating,
            |_| Msg::Frame,
        )
    }

    pub fn subscription(&self, s: &Ctx<'_>) -> Subscription<Message> {
        let recording = s.sv.sys.screenrec.is_some() || s.sv.sys.voice.is_some();
        let tray_key = self.tray_layout_key(s);
        Subscription::batch([
            if recording {
                Subscription::run(seconds_stream)
            } else {
                Subscription::none()
            },
            event::listen_with(|event, _, _| match event {
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => Some(Message::Topbar(Msg::DragEnd)),
                Event::Mouse(mouse::Event::ButtonReleased(_)) if HOVER_PREVIEWS => Some(Message::Topbar(Msg::PointerUp)),
                _ => None,
            }),
            // Leaving ANY of the process's windows (a toast, the dock) says
            // this: worth a message only with a hover here to end.
            if self.hover.is_some() || self.ws_hover.is_some() {
                event::listen_with(|event, _, _| match event {
                    Event::Mouse(mouse::Event::CursorLeft) => Some(Message::Topbar(Msg::PointerLeft)),
                    _ => None,
                })
            } else {
                Subscription::none()
            },
            if self.drag.is_some() {
                event::listen_with(|event, _, _| match event {
                    Event::Mouse(mouse::Event::CursorMoved { position }) => Some(Message::Topbar(Msg::DragMove(position))),
                    _ => None,
                })
            } else {
                Subscription::none()
            },
            if self.tray_layout_key != Some(tray_key) {
                Subscription::run_with(TrayMeasureKey(tray_key), |key| tray_measure_stream(key.0))
            } else {
                Subscription::none()
            },
        ])
    }

    pub fn update(&mut self, message: Msg, s: &Ctx<'_>) -> Task<Message> {
        match message {
            Msg::ToggleLoad => self.load_expanded = !self.load_expanded,
            Msg::MediaCmd(c) => return Task::done(cosmic::Action::App(Message::MediaCmd(c))),
            Msg::MediaScroll(dy) => {
                // One player per gesture (Media.wheelCycle): a notch's worth
                // after 350 ms of rest, then 220 ms before the next switch;
                // up is previous.
                let now = Instant::now();
                if self.media_scroll_at.is_some_and(|t| now.saturating_duration_since(t) > Duration::from_millis(350)) {
                    self.media_scroll = 0.0;
                }
                self.media_scroll_at = Some(now);
                self.media_scroll += dy;
                if self.media_scroll.abs() >= 1.0 {
                    let d = if self.media_scroll > 0.0 { -1 } else { 1 };
                    // Reset, not subtracted: a flick does not queue switches.
                    self.media_scroll = 0.0;
                    if self.media_switched_at.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(220)) {
                        return Task::none();
                    }
                    self.media_switched_at = Some(now);
                    return self.update(Msg::MediaCmd(media::Command::Cycle(d)), s);
                }
            }
            Msg::Collapse(seg) => {
                let (key, flag) = match seg {
                    Seg::Wifi => ("wifi_pill_expanded", &mut self.wifi_expanded),
                    Seg::Vpn => ("vpn_pill_expanded", &mut self.vpn_expanded),
                    Seg::Media => ("media_pill_expanded", &mut self.media_expanded),
                    Seg::TrayChevron => ("sys_tray_expanded", &mut self.tray_expanded),
                    _ => return Task::none(),
                };
                *flag = !*flag;
                let save = save_setting(key, (*flag).into());
                // The island's anchor only moves while it is closed: it
                // closes before the pill folds.
                let close = match seg.popup() {
                    Some(name) => request(surfaces::Request::Close(name)),
                    None => Task::none(),
                };
                let close = Task::batch([save, close]);
                if seg == Seg::TrayChevron && self.tray_expanded {
                    return close.chain(surfaces::trayflyout::close_task());
                }
                return close;
            }
            Msg::VoiceCancel => return surface_ipc("voice", "cancel"),
            Msg::EqTick => {
                self.eq_phase = (self.eq_phase + 0.42) % (std::f32::consts::TAU * 16.0);
            }
            Msg::OpenIslandTab(tab) => return surface_ipc("island", &format!("tab\t{tab}")),
            Msg::IslandScroll(dy) => {
                let now = Instant::now();
                if self.island_scroll_at.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(180)) {
                    return Task::none();
                }
                if dy.abs() < 0.05 {
                    return Task::none();
                }
                self.island_scroll_at = Some(now);
                let tabs = s.config.island_modules.enabled_keys();
                if tabs.len() <= 1 {
                    return Task::none();
                }
                let dir: isize = if dy < 0.0 { 1 } else { -1 };
                let cur_idx = self.island_view.and_then(|v| tabs.iter().position(|&t| t == v));
                let next_idx = match cur_idx {
                    Some(i) => (i as isize + dir).rem_euclid(tabs.len() as isize) as usize,
                    None => if dir > 0 { 1 % tabs.len() } else { tabs.len() - 1 },
                };
                self.island_view = Some(tabs[next_idx]);
                return Task::none();
            }
            Msg::IslandBounds(b) => {
                self.island_bounds = b;
            }
            Msg::IslandAbsorb => {
                if self.animations {
                    let now = Instant::now();
                    self.frame_now = now;
                    self.island_absorb_at = Some(now);
                }
            }
            Msg::PillGone => self.pill_shift.borrow_mut().leaving = None,
            Msg::Second | Msg::Noop => {}
            Msg::TrayMenu(i) => return self.update_menu(s, i),
            Msg::TrayMiddle(i) => return close_popup().chain(self.tray_middle(s, i)),
            Msg::FocusWorkspace(id) => return run(async move { hypr::focus_workspace(id).await }),
            Msg::ToggleSpecial => {
                self.preview_target = None;
                return close_popup()
                    .chain(preview_msg(surfaces::preview::Msg::Press))
                    .chain(run(async move { hypr::dispatch("hl.dsp.workspace.toggle_special()").await }));
            }
            Msg::FocusWindow(address) => {
                let ws = s.sv.hypr.clients.iter().find(|c| c.address == address).map(|c| c.workspace.name.clone()).unwrap_or_default();
                return run(async move { hypr::raise_window(&address, &ws).await });
            }
            Msg::DragStart(what) => {
                self.hover_switch_gen = self.hover_switch_gen.wrapping_add(1);
                let is_group = matches!(what, Dragged::Group(_));
                let is_orb = matches!(what, Dragged::Orb(_));
                self.drag = Some(Drag { what, origin: None, current: None, active: false });
                // A press on the strip closes the preview at once (Workspaces.qml).
                self.preview_target = None;
                let close = preview_msg(surfaces::preview::Msg::Press);
                if is_group {
                    self.group_slots.clear();
                    self.group_slides.clear();
                    self.group_drag_gen = self.group_drag_gen.wrapping_add(1);
                    return close.chain(measure_group_slots(self.group_drag_gen));
                }
                if is_orb {
                    self.orb_drag_layout = Some(s.config.island_orbs);
                    let measure = surfaces::container_bounds(Seg::Island.id(), None)
                        .map(|b| Message::Topbar(Msg::IslandBounds(b)))
                        .map(cosmic::Action::App);
                    return close.chain(measure);
                }
                return close;
            }
            Msg::DragMove(p) => {
                let mut activated = false;
                let mut is_group_active = false;
                let mut orb_active: Option<OrbKind> = None;
                if let Some(d) = &mut self.drag {
                    d.current = Some(p);
                    match d.origin {
                        None => d.origin = Some(p),
                        Some(o) if !d.active && ((p.x - o.x).abs() > 6.0 || (p.y - o.y).abs() > 6.0) => {
                            d.active = true;
                            activated = true;
                        }
                        _ => {}
                    }
                    is_group_active = d.active && matches!(d.what, Dragged::Group(_));
                    if d.active && let Dragged::Orb(k) = d.what {
                        orb_active = Some(k);
                    }
                }
                if let Some(kind) = orb_active {
                    let cur = self.orb_drag_layout.unwrap_or(s.config.island_orbs);
                    let center_x = self.island_bounds.map(|r| r.center_x()).unwrap_or(960.0);
                    let to_left = p.x < center_x;
                    if cur.side_of(kind) != to_left {
                        self.orb_drag_layout = Some(cur.move_orb(kind, to_left, Some(0)));
                    }
                }
                if is_group_active {
                    if activated {
                        self.hover = None;
                    }
                    self.update_group_over(p.x);
                }
                if activated {
                    return close_popup();
                }
            }
            Msg::PointerUp => return preview_msg(surfaces::preview::Msg::Release),
            Msg::PointerLeft => {
                // A drag keeps its target: the release still lands on the bar.
                if self.drag.is_none() {
                    self.hover = None;
                    self.ws_hover = None;
                }
            }
            Msg::DragEnd => {
                // The button is up: the preview's input region may shrink
                // now (preview.rs), whatever the drag does.
                let rest = self.drag_end(s);
                return preview_msg(surfaces::preview::Msg::Release).chain(rest);
            }
            Msg::DragEndInner => {
                let Some(d) = self.drag.take() else { return Task::none() };
                let over = self.group_over.take();
                // The pills tell of the pointer only while a drag runs.
                let target = self.ws_hover.take();
                self.group_slots.clear();
                self.group_slides.clear();
                if !d.active {
                    self.orb_drag_layout = None;
                    return match d.what {
                        Dragged::Orb(kind) => {
                            if kind == OrbKind::Buds {
                                self.update(Msg::Press(Seg::Devices), s)
                            } else {
                                surface_ipc("island", &format!("tab\t{}", kind.tab()))
                            }
                        }
                        Dragged::Group(seg) => self.update(Msg::Press(seg), s),
                        Dragged::Desk(id) => {
                            if id == s.sv.hypr.active {
                                self.update(Msg::Press(Seg::WsActive), s)
                            } else {
                                self.update(Msg::FocusWorkspace(id), s)
                            }
                        }
                        // Which window has the focus now: the bar's state is not
                        // read again on a focus change, so ask Hyprland.
                        Dragged::App { addresses, ws, .. } if ws == left::SPECIAL_WS => {
                            let open = s.sv.hypr.special_open();
                            run(async move {
                                let now = hypr::clients().await;
                                let members: Vec<&hypr::Client> =
                                    addresses.iter().filter_map(|a| now.iter().find(|c| c.address == *a)).collect();
                                if open && members.len() == 1 && members[0].focus_history_id == 0 {
                                    hypr::dispatch("hl.dsp.workspace.toggle_special()").await;
                                    return;
                                }
                                let pick = members
                                    .iter()
                                    .min_by_key(|c| if c.focus_history_id < 0 { i32::MAX } else { c.focus_history_id })
                                    .map(|c| c.address.clone())
                                    .or_else(|| addresses.into_iter().next());
                                lume_shell_core::overview::go_special(lume_shell_core::overview::SPECIAL, "").await;
                                if let Some(address) = pick {
                                    lume_shell_core::overview::bring_window(&address).await;
                                }
                            })
                        }
                        Dragged::App { addresses, ws, .. } => run(async move {
                            let now = hypr::clients().await;
                            let members: Vec<&hypr::Client> =
                                addresses.iter().filter_map(|a| now.iter().find(|c| c.address == *a)).collect();
                            let min = format!("special:min{ws}");
                            let hidden: Vec<String> =
                                members.iter().filter(|c| c.workspace.name == min).map(|c| c.address.clone()).collect();
                            match left::icon_click(&members, &hidden) {
                                left::IconClick::Restore(address) => desks::restore(&address, ws).await,
                                left::IconClick::Minimize(address) => desks::minimize(&address, ws).await,
                                left::IconClick::Raise(address) => {
                                    let on = members.iter().find(|c| c.address == address).map(|c| c.workspace.name.clone());
                                    hypr::raise_window(&address, &on.unwrap_or_default()).await;
                                }
                                left::IconClick::Nothing => {}
                            }
                        }),
                    };
                }
                if let Dragged::Orb(_) = d.what {
                    if let Some(next) = self.orb_drag_layout.take() && next != s.config.island_orbs {
                        return run(async move {
                            next.save();
                            crate::settings::reload();
                        })
                        .chain(Task::done(cosmic::Action::App(Message::SettingsChanged)));
                    }
                    return Task::none();
                }
                if let Dragged::Group(_) = d.what {
                    // The previewed order is the new one (Bar.qml's groupRow).
                    let next = self.group_display(Some(&d.what), over);
                    if next != right::group_order(&self.group_saved) {
                        self.group_saved = next.iter().map(|s| s.to_string()).collect();
                        return save_setting("bar_group_order", next.into());
                    }
                    return Task::none();
                }
                let Some(target) = target else { return Task::none() };
                let state = s.sv.hypr.clone();
                match d.what {
                    Dragged::Desk(src) if src != target && target != left::SPECIAL_WS => {
                        return run(async move { desks::swap(&state, src, target).await });
                    }
                    // An app's icon takes all its windows there (including into/out of special).
                    Dragged::App { addresses, ws, .. } if ws != target => {
                        return run(async move {
                            for address in addresses {
                                if target == left::SPECIAL_WS {
                                    lume_shell_core::overview::move_to_special(&address, lume_shell_core::overview::SPECIAL).await;
                                } else {
                                    desks::move_window(&address, &target.to_string(), false).await;
                                }
                            }
                        });
                    }
                    _ => {}
                }
            }
            Msg::Icons(made) => {
                for (class, icon) in made {
                    self.icons_pending.remove(&class);
                    self.icons.insert(class, icon);
                }
            }
            Msg::WsHover(id, inside) => {
                if inside {
                    self.ws_hover = Some(id);
                } else if self.ws_hover == Some(id) {
                    self.ws_hover = None;
                }
            }
            Msg::WsToMonitor(id) => {
                let state = s.sv.hypr.clone();
                self.preview_target = None;
                return close_popup()
                    .chain(preview_msg(surfaces::preview::Msg::Press))
                    .chain(run(async move { desks::cycle_monitor(&state, id, 1).await }));
            }
            Msg::ToggleMinimized(addresses, ws, minimized) => {
                self.preview_target = None;
                // A group: every window back, or every one still out away.
                let min = format!("special:min{ws}");
                let out: Vec<String> = addresses
                    .iter()
                    .filter(|a| s.sv.hypr.clients.iter().any(|c| c.address == **a && c.workspace.name != min))
                    .cloned()
                    .collect();
                return close_popup().chain(preview_msg(surfaces::preview::Msg::Press)).chain(run(async move {
                    if minimized {
                        for address in addresses.iter().rev() {
                            desks::restore(address, ws).await;
                        }
                    } else {
                        for address in out {
                            desks::minimize(&address, ws).await;
                        }
                    }
                }));
            }
            Msg::ScrollWorkspaces(dy) => {
                // One workspace per notch (or 40 px of touchpad).
                self.scroll_acc += dy;
                if self.scroll_acc.abs() < 1.0 {
                    return Task::none();
                }
                let step = if self.scroll_acc > 0.0 { -1 } else { 1 };
                self.scroll_acc = 0.0;
                let ids: Vec<i32> = s.sv.hypr.slots().into_iter().flat_map(|(_, ids)| ids).collect();
                let at = ids.iter().position(|&i| i == s.sv.hypr.active).unwrap_or(0) as i32;
                if let Some(&id) = ids.get((at + step).clamp(0, ids.len() as i32 - 1) as usize) {
                    return self.update(Msg::FocusWorkspace(id), s);
                }
            }
            Msg::Hover(seg) => {
                let prev = self.hover;
                self.hover = seg;
                if let Some((token, h)) = self.rests_on(seg, s.applet_open) {
                    let dwell = surfaces::hover_dwell();
                    return cosmic::task::future(async move {
                        tokio::time::sleep(dwell).await;
                        Message::Topbar(Msg::HoverDwell(token, h))
                    });
                }
                // Fallback hover-based swap only if base slot rects haven't arrived yet.
                if self.group_slots.is_empty()
                    && let Some(Drag { what: Dragged::Group(dragged), active: true, .. }) = &self.drag
                    && let Some(h) = seg
                    && right::group_id(h).is_some()
                    && h != *dragged
                {
                    self.group_over = if self.group_over == Some(h) { None } else { Some(h) };
                }
                if seg == Some(Seg::Ram) && prev != Some(Seg::Ram) && self.drag.is_none() {
                    self.ram_hover_gen = self.ram_hover_gen.wrapping_add(1);
                    let token = self.ram_hover_gen;
                    return cosmic::task::future(async move {
                        tokio::time::sleep(Duration::from_millis(120)).await;
                        Message::Topbar(Msg::MonitorWarm(token))
                    });
                } else if seg != Some(Seg::Ram) && prev == Some(Seg::Ram) {
                    self.ram_hover_gen = self.ram_hover_gen.wrapping_add(1);
                }
            }
            Msg::Press(seg) => {
                self.pressed();
                // The popovers are main's.
                if seg.popup().is_some() {
                    self.forward = Some(Message::Press(seg));
                    return Task::none();
                }
                // Overflowing tray: the chevron toggles the flyout (SysTray.qml); a
                // tray folded by the user unfolds instead (Collapse).
                if seg == Seg::TrayChevron && self.tray_overflow {
                    return surfaces::trayflyout::toggle_task(self.tray_entries(s), seg.id());
                }
                let then = match seg {
                    Seg::Bell => {
                        let open = surfaces::Request::Toggle("notifications", Some(seg.id()));
                        self.forward = Some(Message::Surfaces(surfaces::Event::Request(open)));
                        return Task::none();
                    }
                    Seg::Search => {
                        self.forward = Some(Message::Press(Seg::Search));
                        return Task::none();
                    }
                    Seg::Ram => {
                        self.ram_hover_gen = self.ram_hover_gen.wrapping_add(1);
                        run(monitor_send("toggle", "toggle"))
                    }
                    Seg::TrayChevron => self.update(Msg::Collapse(Seg::TrayChevron), s),
                    Seg::ScreenRec if s.sv.sys.screenrec.is_some() => run(screenrec_stop()),
                    Seg::Voice => surface_ipc("voice", "stop"),
                    Seg::Tray(i) => self.tray_open(s, i),
                    _ => Task::none(),
                };
                return close_popup().chain(then);
            }
            Msg::Volume(dy) => {
                let delta = if dy > 0.0 { 0.05 } else { -0.05 };
                return run(async move { audio::change_volume(delta).await });
            }
            Msg::TrayQuit(i) => return crate::surfaces::trayquit::open_for(s, i),
            Msg::HoverDwell(token, seg) => {
                if self.rested(token, seg) {
                    self.forward = Some(Message::HoverSwitch(seg));
                }
            }
            Msg::HoverExit(seg) => {
                self.hover_switch_gen = self.hover_switch_gen.wrapping_add(1);
                if self.hover == Some(seg) {
                    self.hover = None;
                    if seg == Seg::Ram {
                        self.ram_hover_gen = self.ram_hover_gen.wrapping_add(1);
                    }
                }
            }
            Msg::MonitorWarm(token) => {
                if self.hover == Some(Seg::Ram) && self.ram_hover_gen == token && self.drag.is_none() {
                    return run(monitor_send("warm", "prewarm"));
                }
            }
            Msg::GroupBounds(token, seg, bounds) => {
                if token == self.group_drag_gen
                    && let Some(rect) = bounds
                    && let Some(Drag { what: Dragged::Group(_), active, current, .. }) = &self.drag
                {
                    if let Some(slot) = self.group_slots.iter_mut().find(|(s, _)| *s == seg) {
                        slot.1 = rect;
                    } else {
                        self.group_slots.push((seg, rect));
                    }
                    if *active
                        && let Some(p) = *current
                    {
                        self.update_group_over(p.x);
                    }
                }
            }
            Msg::Frame => {
                let now = Instant::now();
                self.frame_now = now;
                if self
                    .island_absorb_at
                    .is_some_and(|t0| now.saturating_duration_since(t0) >= Duration::from_millis(440))
                {
                    self.island_absorb_at = None;
                }
                let quick = anim::ms(anim::QUICK);
                self.group_slides.retain(|(_, sl)| now.saturating_duration_since(sl.start) < quick);
                self.advance_presence(now);
                if let Some(h) = self.hover
                    && !self.seg_present(h)
                {
                    self.hover = None;
                }
            }
            // Topbar app/workspace hover previews disabled by user request:
            // clicking switches straight to the workspace / window instead.
            Msg::PreviewApp(..) | Msg::PreviewWs(..) | Msg::PreviewStripMove(..) | Msg::PreviewStripLeave => {
                self.preview_in_strip = false;
                self.preview_target = None;
            }
            Msg::TrayMeasure(key) => {
                if key != self.tray_layout_key(s) {
                    return Task::none();
                }
                if Self::tray_count(s) == 0 {
                    self.tray_layout_key = Some(key);
                    self.tray_measure_retries = 0;
                    self.tray_overflow = false;
                    return surfaces::trayflyout::close_task();
                }
                let panel_id = cosmic::iced::core::widget::Id::new(crate::PANEL_ID);
                let chev_id = Seg::TrayChevron.id();
                return surfaces::container_bounds(panel_id, None)
                    .then(move |panel| {
                        surfaces::container_bounds(chev_id.clone(), None)
                            .map(move |chev| Message::Topbar(Msg::TrayMeasured(key, panel, chev)))
                    })
                    .map(cosmic::Action::App);
            }
            Msg::TrayMeasured(key, panel, chevron) => {
                if key != self.tray_layout_key(s) {
                    return Task::none();
                }
                let n = Self::tray_count(s);
                if n == 0 {
                    self.tray_layout_key = Some(key);
                    self.tray_measure_retries = 0;
                    self.tray_overflow = false;
                    return surfaces::trayflyout::close_task();
                }
                // Wait for the bar layer to map and lay out during startup.
                if panel.is_none() {
                    if self.tray_measure_retries < 3 {
                        self.tray_measure_retries += 1;
                        return cosmic::task::future(async move {
                            tokio::time::sleep(Duration::from_millis(350)).await;
                            Message::Topbar(Msg::TrayMeasure(key))
                        });
                    }
                    self.tray_layout_key = Some(key);
                    return Task::none();
                }
                self.tray_layout_key = Some(key);
                self.tray_measure_retries = 0;
                let prev_overflow = self.tray_overflow;
                let next_overflow = match chevron {
                    Some(chev) => {
                        let extra = if self.tray_shown() { 0.0 } else { n as f32 * 31.0 };
                        let full_left = (chev.x - 4.0) - extra;
                        let left_edge = 6.0 + Self::tray_workspaces_width(s) + 24.0;
                        full_left < left_edge
                    }
                    // Bar is mapped and tray has occupants, yet chevron fell outside the viewport.
                    None => true,
                };
                self.tray_overflow = next_overflow;
                if prev_overflow && !next_overflow && self.tray_expanded {
                    return surfaces::trayflyout::close_task();
                }
                if !self.tray_shown() {
                    return surfaces::trayflyout::sync_task(self.tray_entries(s));
                }
            }
            Msg::TrayFlyoutAction(action) => match action {
                surfaces::trayflyout::Action::Activate(i) => return self.tray_open(s, i),
                surfaces::trayflyout::Action::Middle(i) => return self.tray_middle(s, i),
                surfaces::trayflyout::Action::Quit(i) => return self.tray_quit_under_chevron(s, i),
            },
        }
        Task::none()
    }
}

impl Topbar {
    /// The group's order on screen: the saved one, with the dragged segment
    /// and the one under the pointer swapped while a group drag runs.
    pub fn group_display(&self, what: Option<&Dragged>, over: Option<Seg>) -> Vec<&'static str> {
        let mut o = right::group_order(&self.group_saved);
        if let (Some(Dragged::Group(d)), Some(v)) = (what, over)
            && let (Some(a), Some(b)) = (right::group_id(*d), right::group_id(v))
            && let (Some(i), Some(j)) = (o.iter().position(|x| *x == a), o.iter().position(|x| *x == b))
        {
            o.swap(i, j);
        }
        o
    }

    fn drag_end(&mut self, s: &Ctx<'_>) -> Task<Message> {
        self.update(Msg::DragEndInner, s)
    }

    pub(crate) fn is_group_dragging(&self) -> bool {
        self.drag.as_ref().is_some_and(|d| d.active && matches!(d.what, Dragged::Group(_)))
    }

    /// The dragged segment's starting x relative to the connections group row's left edge.
    pub(crate) fn group_orig_rel_x(&self, seg: Seg) -> Option<f32> {
        let left = self.group_slots.iter().map(|(_, r)| r.x).reduce(f32::min)?;
        let seg_x = self.group_slots.iter().find(|(s, _)| *s == seg)?.1.x;
        Some(seg_x - left)
    }

    /// Current horizontal slide offset (px) for a neighbor segment during a group drag.
    pub(crate) fn group_slide_offset(&self, seg: Seg) -> f32 {
        self.group_slide_offset_at(seg, self.frame_now)
    }

    fn group_slide_offset_at(&self, seg: Seg, now: Instant) -> f32 {
        let Some((_, sl)) = self.group_slides.iter().find(|(s, _)| *s == seg) else {
            return 0.0;
        };
        let elapsed_ms = now.saturating_duration_since(sl.start).as_secs_f32() * 1000.0;
        let t = (elapsed_ms / anim::QUICK as f32).clamp(0.0, 1.0);
        if t >= 1.0 {
            return 0.0;
        }
        sl.from_x * (1.0 - anim::ease::out_cubic(t))
    }

    /// Breathing opacity for the recording dot (ScreenRecPill / VoicePill:
    /// 1.0 ↔ 0.3, half-wave `anim::BREATHE`, `InOutQuad`).
    pub(crate) fn rec_dot_opacity(&self) -> f32 {
        if !self.animations {
            return 1.0;
        }
        let half = anim::BREATHE as f32;
        let cycle = half * 2.0;
        let elapsed = self.frame_now.saturating_duration_since(self.rec_epoch).as_secs_f32() * 1000.0;
        let phase = elapsed % cycle;
        if phase < half {
            1.0 - 0.7 * anim::ease::in_out_quad(phase / half)
        } else {
            0.3 + 0.7 * anim::ease::in_out_quad((phase - half) / half)
        }
    }

    fn slot_x(&self, order: &[&str], target: &str) -> Option<f32> {
        let mut x = 0.0_f32;
        for &id in order {
            if id == target {
                return Some(x);
            }
            if let Some((_, r)) = self.group_slots.iter().find(|(s, _)| right::group_id(*s) == Some(id)) {
                x += r.width;
            }
        }
        None
    }

    /// Hit-tests `px` against the drag-start base slots (oscillation-free, matching
    /// Bar.qml's `_pillAt(_dragBase, px)`) and starts `anim::QUICK` / `OutCubic`
    /// slides on any neighbor whose display slot moved.
    fn update_group_over(&mut self, px: f32) {
        if self.group_slots.is_empty() {
            return;
        }
        let Some(Drag { what: Dragged::Group(dragged), active: true, .. }) = &self.drag else {
            return;
        };
        let dragged = *dragged;
        let hit = self.group_slots.iter().find(|(_, r)| px >= r.x && px < r.x + r.width).map(|(s, _)| *s);
        let next_over = hit.filter(|&s| s != dragged);
        if next_over == self.group_over {
            return;
        }
        let old_order = self.group_display(Some(&Dragged::Group(dragged)), self.group_over);
        self.group_over = next_over;
        let new_order = self.group_display(Some(&Dragged::Group(dragged)), self.group_over);
        if !self.animations {
            self.group_slides.clear();
            return;
        }
        let now = Instant::now();
        self.frame_now = now;
        let slots: Vec<Seg> = self.group_slots.iter().map(|(s, _)| *s).collect();
        for seg in slots {
            if seg == dragged {
                continue;
            }
            let Some(id) = right::group_id(seg) else { continue };
            let (Some(old_x), Some(new_x)) = (self.slot_x(&old_order, id), self.slot_x(&new_order, id)) else {
                continue;
            };
            let cur_visual_x = old_x + self.group_slide_offset_at(seg, now);
            let delta = cur_visual_x - new_x;
            self.group_slides.retain(|(s, _)| *s != seg);
            if delta.abs() > 0.5 {
                self.group_slides.push((seg, Slide { from_x: delta, start: now }));
            }
        }
    }
}

fn measure_group_slots(token: u64) -> Task<Message> {
    Task::batch(GROUP_SEGS.into_iter().map(|seg| {
        surfaces::container_bounds(seg.id(), None)
            .map(move |b| Message::Topbar(Msg::GroupBounds(token, seg, b)))
            .map(cosmic::Action::App)
    }))
}

/// Sends a single command line to the Monitor app (lume-monitor) over its
/// Unix socket, launching `lume-monitor <fallback>` only when nobody listens.
pub(crate) async fn monitor_send(cmd: &'static str, fallback: &'static str) {
    use tokio::io::AsyncWriteExt;
    let dir = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/tmp".to_string());
    let sock_path = PathBuf::from(dir).join("lume-monitor.sock");
    let line = format!("{cmd}\n");
    let sent = tokio::time::timeout(Duration::from_millis(250), async {
        let mut stream = tokio::net::UnixStream::connect(&sock_path).await?;
        stream.write_all(line.as_bytes()).await?;
        stream.flush().await
    })
    .await;
    if matches!(sent, Ok(Ok(()))) {
        return;
    }
    monitor_launch(fallback).await;
}

/// `lume-monitor <word>`, detached (`detached::launch`: out of the bar's cgroup).
/// ~/.local/bin first: the session's PATH (systemd --user) lacks it.
pub(crate) async fn monitor_launch(word: &'static str) {
    let local = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin/lume-monitor"));
    let bin = local.filter(|p| p.exists()).unwrap_or_else(|| PathBuf::from("lume-monitor"));
    // Out of the bar's cgroup, inside lume-ui.slice: stays when the bar restarts.
    lume_shell_core::detached::launch_in_slice(
        lume_shell_core::detached::UI_SLICE,
        &bin.to_string_lossy(),
        [word],
    );
}

/// Extends a target's hit area vertically to the full bar height (`0..BAR_H`)
/// without changing its layout, drawing, or reported bounds (Theme.barHitPad).
pub(crate) fn bar_hit<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    bar_hit_x(content, 0.0, 0.0)
}

/// Same as [`bar_hit`], with extra horizontal hit padding `(pad_left, pad_right)`.
pub(crate) fn bar_hit_x<'a, M: 'a>(content: impl Into<Element<'a, M>>, pad_left: f32, pad_right: f32) -> Element<'a, M> {
    Element::new(BarHit { content: content.into(), pad_left, pad_right })
}

struct BarHit<'a, M> {
    content: Element<'a, M>,
    pad_left: f32,
    pad_right: f32,
}

impl<M> BarHit<'_, M> {
    fn map_cursor(&self, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Cursor {
        let mouse::Cursor::Available(p) = cursor else {
            return cursor;
        };
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return cursor;
        }
        let hit = Rectangle {
            x: bounds.x - self.pad_left,
            y: 0.0,
            width: bounds.width + self.pad_left + self.pad_right,
            height: crate::BAR_H,
        };
        if !hit.contains(p) {
            return cursor;
        }
        let eps = 0.001_f32;
        let x = p.x.clamp(bounds.x, (bounds.x + bounds.width - eps).max(bounds.x));
        let y = p.y.clamp(bounds.y, (bounds.y + bounds.height - eps).max(bounds.y));
        mouse::Cursor::Available(Point::new(x, y))
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for BarHit<'_, M> {
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.content.as_widget_mut().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let cursor = self.map_cursor(layout.bounds(), cursor);
        self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let cursor = self.map_cursor(layout.bounds(), cursor);
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }

    fn drag_destinations(
        &self,
        state: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut cosmic::iced::core::clipboard::DndDestinationRectangles,
    ) {
        self.content.as_widget().drag_destinations(state, layout, renderer, dnd_rectangles);
    }
}

/// The bar's distances in each look (px): the one place that asks which.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Measures {
    /// From the screen's side to the first item.
    pub side: f32,
    /// Between two items, and between two groups of them.
    pub gap: f32,
    pub group_gap: f32,
    /// An item's own side room, and a connection's.
    pub item_pad: f32,
    pub link_pad: f32,
    /// Between the usage symbol and its number.
    pub load_gap: f32,
    /// Around the line that parts the app from the desks, and at the desks' ends.
    pub rule_gap: f32,
    pub strip_pad: f32,
    /// Between a desk's number and its icons, and between two of them.
    pub ws_gap: f32,
}

impl Measures {
    pub fn now() -> Measures {
        if surfaces::kit::nevoa() {
            Measures {
                side: 8.0,
                gap: 0.0,
                group_gap: 0.0,
                item_pad: 6.5,
                link_pad: 6.5,
                load_gap: 5.0,
                rule_gap: 5.0,
                strip_pad: 0.0,
                ws_gap: 6.0,
            }
        } else {
            Measures {
                side: 10.0,
                gap: 1.0,
                group_gap: 2.0,
                item_pad: 6.5,
                link_pad: 8.0,
                load_gap: 4.0,
                rule_gap: 6.0,
                strip_pad: 2.0,
                ws_gap: 4.0,
            }
        }
    }
}

/// The shelf's folder, on its orb and in the island's pill. In the new look it
/// is of the words' own ink: today's light blue is 1.7:1 on a light pill.
fn shelf_ink(new_look: bool, fg: Color) -> Color {
    if new_look { fg } else { Color::from_rgb8(0x60, 0xA5, 0xFA) }
}

/// The hover veil of a bare bar item, right on the bar.
pub(crate) fn item_veil<'a>(look: &Look, item: impl Into<Element<'a, Msg>>) -> crate::hover::Veil<'a, Msg> {
    crate::hover::veil(item, look.bar.get(look.dark).hover, tokens::now().bar.item_radius)
}

/// `item` lit for as long as what it opened is there (the new look's; today's
/// token for it is clear), and by that plate alone, also under the pointer.
pub(crate) fn lit<'a>(s: &Ctx<'_>, seg: Seg, item: crate::hover::Veil<'a, Msg>) -> Element<'a, Msg> {
    let on = seg.surface().is_some_and(|name| s.open.contains(&name));
    let plate = s.look.bar.get(s.look.dark).on;
    let plate = if on { plate } else { Color { a: 0.0, ..plate } };
    container(item.unless(plate.a > 0.0)).class(crate::fill(plate, tokens::now().bar.item_radius)).into()
}

/// Whatever popover is open closes (main owns them).
fn close_popup() -> Task<Message> {
    Task::done(cosmic::Action::App(Message::ClosePopup))
}

fn request(r: surfaces::Request) -> Task<Message> {
    Task::done(cosmic::Action::App(Message::Surfaces(surfaces::Event::Request(r))))
}

/// A verb for a surface that answers it itself, as `lume-bar msg` sends it.
fn surface_ipc(verb: &str, arg: &str) -> Task<Message> {
    Task::done(cosmic::Action::App(Message::Surfaces(surfaces::Event::Ipc(verb.into(), arg.into()))))
}

/// Writes one of the bar's keys to settings.json, off the UI thread, every
/// other key kept (lume_settings_core::store). One write at a time.
fn save_setting(key: &'static str, value: serde_json::Value) -> Task<Message> {
    static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
    run(async move {
        let res = tokio::task::spawn_blocking(move || {
            let _one = WRITING.lock().unwrap_or_else(|e| e.into_inner());
            store::Store::open(store::default_path()).set(key, value)
        })
        .await;
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => log::warn!("{key} not saved: {e}"),
            Err(e) => log::warn!("{key} not saved: {e}"),
        }
    })
}

/// `screenrecord-toggle stop`, one at a time: a second click's run would
/// interrupt whatever recorder started next (ScreenRec.qml `_stopping`).
/// ~/.local/bin by its path: the session's PATH lacks it.
pub(crate) async fn screenrec_stop() {
    use std::sync::atomic::{AtomicBool, Ordering};
    static STOPPING: AtomicBool = AtomicBool::new(false);
    if STOPPING.swap(true, Ordering::AcqRel) {
        return;
    }
    let script = PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/bin/screenrecord-toggle");
    match tokio::process::Command::new(&script).arg("stop").stdin(std::process::Stdio::null()).status().await {
        Ok(st) if st.success() => {}
        Ok(st) => log::warn!("{} stop: {st}", script.display()),
        Err(e) => log::warn!("{}: {e}", script.display()),
    }
    STOPPING.store(false, Ordering::Release);
}

fn preview_msg(msg: surfaces::preview::Msg) -> Task<Message> {
    if !HOVER_PREVIEWS {
        return Task::none();
    }
    Task::done(cosmic::Action::App(Message::Surfaces(surfaces::Event::Overlay(surfaces::OverlayMsg::preview(msg)))))
}

/// What is behind a glyph on a pill, opaque (Theme.qml pillKnockout): the
/// pill over the bar's panel. The battery's ring and the devices badge cut
/// out with it; the translucent pill colour would cut nothing out.
pub(crate) fn pill_knockout(look: &Look) -> Color {
    let (p, q) = (look.panel, look.pill);
    let mix = |a: f32, b: f32| a + (b - a) * q.a;
    let mixed = Color { r: mix(p.r, q.r), g: mix(p.g, q.g), b: mix(p.b, q.b), a: 1.0 };
    // In Tahoe Transparent mode with adaptive ink, `look.fg` can flip to white
    // while `look.panel`/`look.pill` remain light-mode white: keep badge text
    // contrasting with `look.fg`.
    let fg_luma = 0.2126 * look.fg.r + 0.7152 * look.fg.g + 0.0722 * look.fg.b;
    let bg_luma = 0.2126 * mixed.r + 0.7152 * mixed.g + 0.0722 * mixed.b;
    if (fg_luma > 0.5) == (bg_luma > 0.5) {
        if fg_luma > 0.5 { Color::from_rgb8(0x16, 0x18, 0x1E) } else { Color::from_rgb8(0xF4, 0xF7, 0xFC) }
    } else {
        mixed
    }
}

pub(crate) fn color_rgba8(c: Color) -> [u8; 4] {
    let b = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [b(c.r), b(c.g), b(c.b), b(c.a)]
}

pub(crate) fn tray_cache_key(item: &tray::Item) -> String {
    format!("{}:{}", item.service, item.path)
}

pub(crate) fn is_svg(p: &Path) -> bool {
    p.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg"))
}

fn hash_path(p: &Path, tint: Option<[u8; 4]>) -> u64 {
    let mut h = DefaultHasher::new();
    0u8.hash(&mut h);
    p.hash(&mut h);
    tint.hash(&mut h);
    h.finish()
}

fn hash_pixels(width: u32, height: u32, rgba: &[u8], tint: Option<[u8; 4]>) -> u64 {
    let mut h = DefaultHasher::new();
    1u8.hash(&mut h);
    width.hash(&mut h);
    height.hash(&mut h);
    rgba.hash(&mut h);
    tint.hash(&mut h);
    h.finish()
}

/// Replaces RGB with `fg` while preserving each pixel's alpha channel.
fn tint_rgba(src: &[u8], fg: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    for px in src.chunks_exact(4) {
        let a = if fg[3] == 255 {
            px[3]
        } else {
            ((px[3] as u16 * fg[3] as u16 + 127) / 255) as u8
        };
        out.extend_from_slice(&[fg[0], fg[1], fg[2], a]);
    }
    out
}

fn tint_file(path: &Path, fg: [u8; 4]) -> Option<image::Handle> {
    match cosmic::iced::advanced::graphics::image::load(&image::Handle::from_path(path)) {
        Ok(buf) => Some(image::Handle::from_rgba(buf.width(), buf.height(), tint_rgba(buf.as_raw(), fg))),
        Err(err) => {
            log::warn!("tray monochrome decode {}: {err:?}", path.display());
            None
        }
    }
}

fn seconds_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if out.send(Message::Topbar(Msg::Second)).await.is_err() {
                return;
            }
        }
    })
}

/// Native GPU 4-bar audio equalizer (zero SVG XML parsing/allocation per frame).
/// Native 60fps GPU-only equalizer widget: requests redraws directly inside
/// `Widget::update(RedrawRequested)` WITHOUT publishing an `App` message, so
/// `Bar::update`, `Topbar::view`, `Tree::diff` and `layout()` NEVER run — just
/// 4 GPU quads per VSync on `lume_bar` (just like CoreAnimation / Metal!).
/// Process-wide phase clock shared by `topbar.rs` and `surfaces/island.rs` so
/// the 4 equalizer bars stay 100% phase-locked across expand/collapse handoffs.
fn shared_eq_epoch() -> Instant {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

#[derive(Default)]
struct EqState {
    next_redraw: Option<Instant>,
}

/// How many bars the equalizer has, how wide and how far apart.
struct EqBars {
    count: usize,
    width: f32,
    gap: f32,
}

impl EqBars {
    fn width(&self) -> f32 {
        let n = self.count as f32;
        n * self.width + (n - 1.0) * self.gap
    }
}

fn eq_bars() -> EqBars {
    if surfaces::kit::nevoa() { EqBars { count: 3, width: 2.5, gap: 2.0 } } else { EqBars { count: 4, width: 2.0, gap: 1.6 } }
}

struct Equalizer {
    epoch: Instant,
    playing: bool,
    animated: bool,
    color: Color,
    max_h: f32,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Equalizer {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<EqState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(EqState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(eq_bars().width()), Length::Fixed(self.max_h))
    }

    fn layout(
        &mut self,
        _tree: &mut cosmic::iced::core::widget::Tree,
        _renderer: &cosmic::Renderer,
        _limits: &cosmic::iced::core::layout::Limits,
    ) -> cosmic::iced::core::layout::Node {
        cosmic::iced::core::layout::Node::new(Size::new(eq_bars().width(), self.max_h))
    }

    fn update(
        &mut self,
        tree: &mut cosmic::iced::core::widget::Tree,
        event: &Event,
        _layout: cosmic::iced::core::Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn cosmic::iced::core::Clipboard,
        shell: &mut cosmic::iced::core::Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        if self.playing
            && self.animated
            && let Event::Window(cosmic::iced::window::Event::RedrawRequested(now)) = event
        {
            // Throttle equalizer to ~15 FPS (66 ms) via scheduled redraws so
            // `AutoNoVsync` / multi-monitor compositors never spin at 100%+ CPU.
            const EQ_INTERVAL: Duration = Duration::from_millis(66);
            let state = tree.state.downcast_mut::<EqState>();
            let target = match state.next_redraw {
                Some(t) if t > *now => t,
                _ => {
                    let t = *now + EQ_INTERVAL;
                    state.next_redraw = Some(t);
                    t
                }
            };
            shell.request_redraw_at(window::RedrawRequest::At(target));
        }
    }

    fn draw(
        &self,
        _tree: &cosmic::iced::core::widget::Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &cosmic::iced::core::renderer::Style,
        layout: cosmic::iced::core::Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        use cosmic::iced::core::renderer::Renderer as _;
        let b = layout.bounds();
        let bar_color = if self.playing {
            self.color
        } else {
            Color { a: self.color.a * 0.48, ..self.color }
        };
        let scale = self.max_h / 11.0;
        let heights = if self.playing {
            let phase = self.epoch.elapsed().as_secs_f32() * 4.6;
            let wave = |f1: f32, o1: f32, f2: f32, o2: f32| -> f32 {
                let a = (phase * f1 + o1).sin() * 0.5 + 0.5;
                let b = (phase * f2 + o2).cos() * 0.5 + 0.5;
                a * 0.68 + b * 0.32
            };
            [
                (2.8 + 7.8 * wave(1.15, 0.0, 2.35, 0.7)) * scale,
                (3.2 + 7.8 * wave(1.48, 1.3, 0.72, 2.1)) * scale,
                (2.8 + 7.8 * wave(1.26, 2.7, 2.10, 0.4)) * scale,
                (2.6 + 6.8 * wave(1.64, 4.1, 0.88, 1.5)) * scale,
            ]
        } else {
            [3.0 * scale, 4.6 * scale, 3.6 * scale, 2.8 * scale]
        };
        let EqBars { count, width: bar_w, gap } = eq_bars();
        for (i, h) in heights.into_iter().take(count).enumerate() {
            let bh = h.clamp(2.4, self.max_h);
            let x = b.x + i as f32 * (bar_w + gap);
            let y = b.y + (b.height - bh) * 0.5;
            renderer.fill_quad(
                cosmic::iced::core::renderer::Quad {
                    bounds: Rectangle::new(Point::new(x, y), Size::new(bar_w, bh)),
                    border: Border { radius: (bar_w / 2.0).into(), ..Default::default() },
                    ..Default::default()
                },
                cosmic::iced::Background::Color(bar_color),
            );
        }
    }
}

pub fn equalizer_bars<'a, M: 'static>(playing: bool, animated: bool, color: Color, max_h: f32) -> Element<'a, M> {
    Element::new(Equalizer { epoch: shared_eq_epoch(), playing, animated, color, max_h })
}

#[derive(Clone, Copy, Hash, PartialEq, Eq)]
struct TrayMeasureKey(u64);

/// One-shot trigger that fires once after layout commits whenever the bar's
/// horizontal layout fingerprint changes (no polling, never per frame).
fn tray_measure_stream(key: u64) -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(
        1,
        move |mut out: cosmic::iced::futures::channel::mpsc::Sender<Message>| async move {
            use cosmic::iced::futures::SinkExt;
            tokio::time::sleep(Duration::from_millis(40)).await;
            let _ = out.send(Message::Topbar(Msg::TrayMeasure(key))).await;
        },
    )
}

/// Keys for bar pills, segments, and expandable labels with animated presence
/// (`PillMotion`/`Reveal`: width 0 ↔ natural with clip + opacity).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum PresenceKey {
    Media,
    MediaTitle,
    ScreenRec,
    Voice,
    Uplink,
    Clipsync,
    WifiLabel,
    VpnLabel,
    LoadCpu,
    LoadGpu,
    Fan,
    Cast,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub(crate) struct MediaSnapshot {
    pub playing: bool,
    pub title: String,
    pub show_title: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone, Copy)]
pub(crate) enum VoiceSnapshot {
    Recording(i64),
    Transcribing,
}

#[derive(Debug, Clone, Copy)]
struct PresenceAnim {
    from: f32,
    start: Instant,
    duration_ms: u64,
}

#[derive(Debug, Clone, Copy)]
struct PresenceSlot {
    present: bool,
    anim: Option<PresenceAnim>,
}

impl PresenceSlot {
    fn settled(present: bool) -> Self {
        Self { present, anim: None }
    }

    fn value(&self, now: Instant) -> f32 {
        let target = if self.present { 1.0 } else { 0.0 };
        let Some(a) = self.anim else {
            return target;
        };
        if a.duration_ms == 0 {
            return target;
        }
        let elapsed_ms = now.saturating_duration_since(a.start).as_secs_f32() * 1000.0;
        let t = (elapsed_ms / a.duration_ms as f32).clamp(0.0, 1.0);
        if t >= 1.0 {
            return target;
        }
        let eased = if self.present { anim::ease::out_cubic(t) } else { anim::ease::in_quad(t) };
        (a.from + (target - a.from) * eased).clamp(0.0, 1.0)
    }

    fn is_done(&self, now: Instant) -> bool {
        match self.anim {
            None => true,
            Some(a) => now.saturating_duration_since(a.start) >= anim::ms(a.duration_ms),
        }
    }

    fn is_settled_hidden(&self) -> bool {
        !self.present && self.anim.is_none()
    }
}

struct Presence {
    initialized: bool,
    now: Instant,
    slots: HashMap<PresenceKey, PresenceSlot>,
    media: Option<MediaSnapshot>,
    media_title: Option<(String, f32)>,
    screenrec_secs: i64,
    voice: Option<VoiceSnapshot>,
    uplink: Option<(net::Path, bool)>,
    clipsync: bool,
    wifi_ssid: String,
    vpn_label: String,
    load_cpu: u8,
    load_gpu: u8,
    fan_level: String,
}

impl Presence {
    fn new() -> Self {
        Self {
            initialized: false,
            now: Instant::now(),
            slots: HashMap::new(),
            media: None,
            media_title: None,
            screenrec_secs: 0,
            voice: None,
            uplink: None,
            clipsync: false,
            wifi_ssid: String::new(),
            vpn_label: String::new(),
            load_cpu: 0,
            load_gpu: 0,
            fan_level: String::new(),
        }
    }

    fn update_slot(&mut self, key: PresenceKey, present: bool, animations: bool, now: Instant) {
        if !self.initialized {
            self.slots.insert(key, PresenceSlot::settled(present));
            return;
        }
        let Some(slot) = self.slots.get_mut(&key) else {
            self.slots.insert(key, PresenceSlot::settled(present));
            return;
        };
        if !animations {
            slot.present = present;
            slot.anim = None;
            return;
        }
        if slot.present != present {
            let cur = slot.value(now);
            let duration_ms = if present { anim::BASE } else { anim::EXIT };
            slot.present = present;
            slot.anim = Some(PresenceAnim { from: cur, start: now, duration_ms });
            self.now = now;
        }
    }

    fn snap_all(&mut self) {
        for slot in self.slots.values_mut() {
            slot.anim = None;
        }
        self.prune_hidden_caches();
    }

    fn slot_settled_hidden(&self, key: PresenceKey) -> bool {
        self.slots.get(&key).is_none_or(PresenceSlot::is_settled_hidden)
    }

    fn state(&self, key: PresenceKey) -> (bool, f32, bool) {
        let Some(slot) = self.slots.get(&key) else {
            return (false, 0.0, false);
        };
        let reveal = slot.value(self.now);
        let visible = slot.present || slot.anim.is_some() || reveal > 0.001;
        (visible, reveal, slot.present)
    }

    fn prune_hidden_caches(&mut self) {
        if self.slot_settled_hidden(PresenceKey::Media) {
            self.media = None;
            self.media_title = None;
            self.slots.insert(PresenceKey::MediaTitle, PresenceSlot::settled(false));
        } else if self.slot_settled_hidden(PresenceKey::MediaTitle) {
            self.media_title = None;
        }
        if self.slot_settled_hidden(PresenceKey::Voice) {
            self.voice = None;
        }
        if self.slot_settled_hidden(PresenceKey::Uplink) {
            self.uplink = None;
        }
        if self.slot_settled_hidden(PresenceKey::WifiLabel) {
            self.wifi_ssid.clear();
        }
        if self.slot_settled_hidden(PresenceKey::VpnLabel) {
            self.vpn_label.clear();
        }
        if self.slot_settled_hidden(PresenceKey::Fan) {
            self.fan_level.clear();
        }
    }
}

/// Truncates a media player's title (or identity fallback) to 20 code points.
pub(crate) fn format_media_title(p: &media::Player) -> String {
    let raw = if p.title.trim().is_empty() { p.identity.trim() } else { p.title.trim() };
    if raw.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() > 20 {
        format!("{}…", chars[..19].iter().collect::<String>().trim_end())
    } else {
        raw.to_string()
    }
}

fn format_vpn_label(vpns: &[String]) -> String {
    if vpns.is_empty() {
        String::new()
    } else if vpns.len() == 1 {
        vpns[0].clone()
    } else {
        format!("{} VPNs", vpns.len())
    }
}

impl Topbar {
    /// Reconciles live service/settings state with presence animations and exit snapshots.
    fn sync_presence(&self, s: &Ctx<'_>) {
        let now = Instant::now();
        let mut p = self.presence.borrow_mut();
        let animations = self.animations;

        let was_media_present = p.slots.get(&PresenceKey::Media).is_some_and(|slot| slot.present);
        let media_cur = s.media.current();
        let media_present = media_cur.is_some();
        p.update_slot(PresenceKey::Media, media_present, animations, now);
        if let Some(player) = media_cur {
            let title = format_media_title(player);
            let show_title = self.media_expanded && !title.is_empty();
            let alpha = if player.playing { 1.0 } else { 0.55 };
            p.media = Some(MediaSnapshot { playing: player.playing, title: title.clone(), show_title });
            if show_title {
                p.media_title = Some((title, alpha));
            }
            if !was_media_present || !p.initialized {
                p.slots.insert(PresenceKey::MediaTitle, PresenceSlot::settled(show_title));
            } else {
                p.update_slot(PresenceKey::MediaTitle, show_title, animations, now);
            }
        } else if !animations || p.slot_settled_hidden(PresenceKey::Media) {
            p.slots.insert(PresenceKey::MediaTitle, PresenceSlot::settled(false));
            p.media = None;
            p.media_title = None;
        }

        let screenrec_present = s.sv.sys.screenrec.is_some();
        if let Some(since) = s.sv.sys.screenrec {
            p.screenrec_secs = (chrono::Local::now().timestamp() - since).max(0);
        }
        p.update_slot(PresenceKey::ScreenRec, screenrec_present, animations, now);

        let voice_present = s.sv.sys.voice.is_some() || s.sv.sys.transcribing;
        if let Some(since) = s.sv.sys.voice {
            let secs = (chrono::Local::now().timestamp() - since).max(0);
            p.voice = Some(VoiceSnapshot::Recording(secs));
        } else if s.sv.sys.transcribing {
            p.voice = Some(VoiceSnapshot::Transcribing);
        }
        p.update_slot(PresenceKey::Voice, voice_present, animations, now);

        let uplink_present = s.sv.net.uplink_shown();
        if uplink_present {
            p.uplink = Some((s.sv.net.path, s.sv.net.tie));
        }
        p.update_slot(PresenceKey::Uplink, uplink_present, animations, now);

        if self.clipsync_pill {
            p.clipsync = s.sv.sys.clipsync;
        }
        p.update_slot(PresenceKey::Clipsync, self.clipsync_pill, animations, now);

        let wifi_label_present = self.wifi_expanded && s.sv.net.wifi_connected && !s.sv.net.ssid.is_empty();
        if wifi_label_present {
            p.wifi_ssid = s.sv.net.ssid.clone();
        }
        p.update_slot(PresenceKey::WifiLabel, wifi_label_present, animations, now);

        let vpn_label_present = self.vpn_expanded && !s.sv.net.vpns.is_empty();
        if vpn_label_present {
            p.vpn_label = format_vpn_label(&s.sv.net.vpns);
        }
        p.update_slot(PresenceKey::VpnLabel, vpn_label_present, animations, now);

        if self.load_expanded {
            p.load_cpu = s.sv.sys.cpu;
        }
        p.update_slot(PresenceKey::LoadCpu, self.load_expanded, animations, now);

        let gpu_present = self.load_expanded && s.sv.sys.gpu.is_some();
        if self.load_expanded
            && let Some(g) = s.sv.sys.gpu
        {
            p.load_gpu = g;
        }
        p.update_slot(PresenceKey::LoadGpu, gpu_present, animations, now);

        let fan_present = s.sv.sys.fan.is_some();
        if let Some(level) = &s.sv.sys.fan {
            p.fan_level = level.clone();
        }
        p.update_slot(PresenceKey::Fan, fan_present, animations, now);

        p.update_slot(PresenceKey::Cast, s.sv.cast.casting, animations, now);

        p.initialized = true;
        if !animations {
            p.prune_hidden_caches();
        }
    }

    fn advance_presence(&self, now: Instant) {
        let mut p = self.presence.borrow_mut();
        p.now = now;
        for slot in p.slots.values_mut() {
            if slot.is_done(now) {
                slot.anim = None;
            }
        }
        p.prune_hidden_caches();
    }

    fn presence_animating(&self) -> bool {
        self.presence.borrow().slots.values().any(|slot| slot.anim.is_some())
    }

    fn presence_is_present(&self, key: PresenceKey) -> bool {
        self.presence.borrow().slots.get(&key).is_some_and(|slot| slot.present)
    }

    fn seg_present(&self, seg: Seg) -> bool {
        match seg {
            Seg::Media => self.presence_is_present(PresenceKey::Media),
            Seg::ScreenRec => self.presence_is_present(PresenceKey::ScreenRec),
            Seg::Voice => self.presence_is_present(PresenceKey::Voice),
            Seg::Uplink => self.presence_is_present(PresenceKey::Uplink),
            Seg::Clipsync => self.presence_is_present(PresenceKey::Clipsync),
            Seg::Fan => self.presence_is_present(PresenceKey::Fan),
            _ => true,
        }
    }

    #[allow(dead_code)]
    pub(crate) fn presence_media(&self, s: &Ctx<'_>) -> Option<(MediaSnapshot, f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::Media);
        if !visible {
            return None;
        }
        let snap = if let Some(player) = s.media.current() {
            let title = format_media_title(player);
            let show_title = self.media_expanded && !title.is_empty();
            MediaSnapshot { playing: player.playing, title, show_title }
        } else {
            p.media.clone()?
        };
        Some((snap, reveal, present))
    }

    #[allow(dead_code)]
    pub(crate) fn presence_media_title(&self, s: &Ctx<'_>) -> Option<(String, f32, f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::MediaTitle);
        if !visible {
            return None;
        }
        if present && let Some(player) = s.media.current() {
            let title = format_media_title(player);
            if !title.is_empty() {
                let alpha = if player.playing { 1.0 } else { 0.55 };
                return Some((title, alpha, reveal, true));
            }
        }
        let (title, alpha) = p.media_title.as_ref()?;
        if title.is_empty() {
            return None;
        }
        Some((title.clone(), *alpha, reveal, present))
    }

    #[allow(dead_code)]
    pub(crate) fn presence_screenrec(&self, s: &Ctx<'_>) -> Option<(i64, f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::ScreenRec);
        if !visible {
            return None;
        }
        let secs = match s.sv.sys.screenrec {
            Some(since) => (chrono::Local::now().timestamp() - since).max(0),
            None => p.screenrec_secs,
        };
        Some((secs, reveal, present))
    }

    #[allow(dead_code)]
    pub(crate) fn presence_voice(&self, s: &Ctx<'_>) -> Option<(VoiceSnapshot, f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::Voice);
        if !visible {
            return None;
        }
        let snap = if let Some(since) = s.sv.sys.voice {
            VoiceSnapshot::Recording((chrono::Local::now().timestamp() - since).max(0))
        } else if s.sv.sys.transcribing {
            VoiceSnapshot::Transcribing
        } else {
            p.voice?
        };
        Some((snap, reveal, present))
    }

    pub(crate) fn presence_uplink(&self, s: &Ctx<'_>) -> Option<(net::Path, bool, f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::Uplink);
        if !visible {
            return None;
        }
        let (path, tie) = if present { (s.sv.net.path, s.sv.net.tie) } else { p.uplink? };
        Some((path, tie, reveal, present))
    }

    pub(crate) fn presence_clipsync(&self, s: &Ctx<'_>) -> Option<(bool, f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::Clipsync);
        if !visible {
            return None;
        }
        let active = if present { s.sv.sys.clipsync } else { p.clipsync };
        Some((active, reveal, present))
    }

    pub(crate) fn presence_wifi_label(&self, s: &Ctx<'_>) -> Option<(String, f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::WifiLabel);
        if !visible {
            return None;
        }
        let text = if present { s.sv.net.ssid.clone() } else { p.wifi_ssid.clone() };
        if text.is_empty() {
            return None;
        }
        Some((text, reveal, present))
    }

    pub(crate) fn presence_vpn_label(&self, s: &Ctx<'_>) -> Option<(String, f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::VpnLabel);
        if !visible {
            return None;
        }
        let text = if present { format_vpn_label(&s.sv.net.vpns) } else { p.vpn_label.clone() };
        if text.is_empty() {
            return None;
        }
        Some((text, reveal, present))
    }

    pub(crate) fn presence_load_cpu(&self, s: &Ctx<'_>) -> Option<(u8, f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::LoadCpu);
        if !visible {
            return None;
        }
        let cpu = if present { s.sv.sys.cpu } else { p.load_cpu };
        Some((cpu, reveal, present))
    }

    pub(crate) fn presence_load_gpu(&self, s: &Ctx<'_>) -> Option<(u8, f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::LoadGpu);
        if !visible {
            return None;
        }
        let gpu = if present { s.sv.sys.gpu.unwrap_or(p.load_gpu) } else { p.load_gpu };
        Some((gpu, reveal, present))
    }

    pub(crate) fn presence_fan(&self, s: &Ctx<'_>) -> Option<(String, f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::Fan);
        if !visible {
            return None;
        }
        let level = if present {
            s.sv.sys.fan.clone().unwrap_or_else(|| p.fan_level.clone())
        } else {
            p.fan_level.clone()
        };
        if level.is_empty() {
            return None;
        }
        Some((level, reveal, present))
    }

    pub(crate) fn presence_cast(&self) -> Option<(f32, bool)> {
        let p = self.presence.borrow();
        let (visible, reveal, present) = p.state(PresenceKey::Cast);
        visible.then_some((reveal, present))
    }
}

/// Wraps `content` in a horizontal reveal (0 → natural width with clip and opacity),
/// absorbing optional `leading_gap` / `trailing_gap` so neighboring items in a `spacing(0)`
/// row slide smoothly without jumping when the item enters or leaves.
pub(crate) fn reveal_box<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    progress: f32,
    leading_gap: f32,
    trailing_gap: f32,
    interactive: bool,
) -> Element<'a, M> {
    Element::new(Reveal {
        content: content.into(),
        progress: progress.clamp(0.0, 1.0),
        leading_gap,
        trailing_gap,
        interactive,
    })
}

struct Reveal<'a, M> {
    content: Element<'a, M>,
    progress: f32,
    leading_gap: f32,
    trailing_gap: f32,
    interactive: bool,
}

impl<M> Reveal<'_, M> {
    fn effective_cursor(&self, bounds: Rectangle, cursor: mouse::Cursor) -> mouse::Cursor {
        if !self.interactive || self.progress <= 0.05 {
            return mouse::Cursor::Unavailable;
        }
        if self.progress >= 0.999 {
            return cursor;
        }
        // Restrict horizontal hits to the currently visible slice while preserving
        // vertical coordinates so `BarHit` still covers the full bar height (`0..BAR_H`).
        match cursor {
            mouse::Cursor::Available(p) if p.x >= bounds.x && p.x <= bounds.x + bounds.width => cursor,
            _ => mouse::Cursor::Unavailable,
        }
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Reveal<'_, M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::stateless()
    }

    fn state(&self) -> tree::State {
        tree::State::None
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, self.content.as_widget().size().height)
    }

    fn size_hint(&self) -> Size<Length> {
        Size::new(Length::Shrink, self.content.as_widget().size_hint().height)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let child_limits = layout::Limits::new(
            Size::new(0.0, limits.min().height),
            Size::new(limits.max().width, limits.max().height),
        );
        let child = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &child_limits);
        let natural = child.size();
        let full_w = self.leading_gap + natural.width + self.trailing_gap;
        let w = if self.progress >= 0.999 {
            full_w
        } else if self.progress <= 0.001 {
            0.0
        } else {
            (full_w * self.progress).round()
        };
        let size = limits.resolve(Length::Fixed(w), Length::Shrink, Size::new(w, natural.height));
        layout::Node::with_children(size, vec![child.move_to(Point::new(self.leading_gap, 0.0))])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        if let Some(child_layout) = layout.children().next() {
            self.content.as_widget_mut().operate(&mut tree.children[0], child_layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let Some(child_layout) = layout.children().next() else {
            return;
        };
        let cursor = self.effective_cursor(layout.bounds(), cursor);
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, child_layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        if !self.interactive || self.progress <= 0.05 {
            return mouse::Interaction::None;
        }
        let Some(child_layout) = layout.children().next() else {
            return mouse::Interaction::None;
        };
        let cursor = self.effective_cursor(layout.bounds(), cursor);
        self.content.as_widget().mouse_interaction(&tree.children[0], child_layout, cursor, viewport, renderer)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if self.progress <= 0.001 {
            return;
        }
        let Some(child_layout) = layout.children().next() else {
            return;
        };
        let cursor = self.effective_cursor(layout.bounds(), cursor);
        if self.progress >= 0.999 {
            self.content.as_widget().draw(&tree.children[0], renderer, theme, style, child_layout, cursor, viewport);
            return;
        }
        let bounds = layout.bounds();
        if bounds.width <= 0.5 {
            return;
        }
        let top = (bounds.y - 8.0).max(viewport.y);
        let bottom = (bounds.y + bounds.height + 8.0).min(viewport.y + viewport.height);
        let clip = Rectangle { x: bounds.x, y: top, width: bounds.width, height: (bottom - top).max(0.0) };
        let Some(clip_viewport) = clip.intersection(viewport) else {
            return;
        };
        use cosmic::iced::core::Renderer as _;
        renderer.with_opacity(self.progress, |renderer| {
            renderer.with_layer(clip, |renderer| {
                self.content.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    child_layout,
                    cursor,
                    &clip_viewport,
                );
            });
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let child_layout = layout.children().next()?;
        self.content
            .as_widget_mut()
            .overlay(&mut tree.children[0], child_layout, renderer, viewport, translation)
    }

    fn drag_destinations(
        &self,
        state: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut cosmic::iced::core::clipboard::DndDestinationRectangles,
    ) {
        if let Some(child_layout) = layout.children().next() {
            self.content.as_widget().drag_destinations(&state.children[0], child_layout, renderer, dnd_rectangles);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The island's pill is a sheet of its own, in the theme's ink: the plates
    /// and the inks of what is right on the bar (`Ctx::look`) are not its.
    #[test]
    fn the_island_s_pill_takes_nothing_of_the_bar_s_look() {
        let code = include_str!("topbar.rs");
        let pill = code.split("\n    fn dynamic_island<'a>").nth(1).and_then(|c| c.split("\n    }\n").next()).unwrap();
        assert!(pill.contains("let pill_look = s.base_look;"));
        for of_the_bar in ["s.look", "s.off", "s.mark", "s.least"] {
            assert!(!pill.contains(of_the_bar), "{of_the_bar}");
        }
    }

    /// The shelf's folder reads like the count beside it in the new look, on
    /// a light pill and on a dark one; today's blue is as it was.
    #[test]
    fn the_shelf_s_folder_is_of_the_words_ink_in_the_new_look() {
        let blue = Color::from_rgb8(0x60, 0xA5, 0xFA);
        for fg in [Color::BLACK, Color::WHITE] {
            assert_eq!((shelf_ink(true, fg), shelf_ink(false, fg)), (fg, blue));
        }
        // Both places ask for it: the blue is written once, in `shelf_ink`.
        let code = include_str!("topbar.rs").split("\nmod tests {").next().unwrap();
        assert_eq!((code.matches("0x60, 0xA5, 0xFA").count(), code.matches("shelf_ink(new_look, fg)").count()), (1, 2));
    }

    /// One build of the pill: what plays, whether anything else is to show,
    /// and what the bar then shows (the order of `dynamic_island`: a
    /// recording, an activity or a scrolled view before media, a focus timer
    /// after it). What it shows, and whether it shrinks into the handle.
    fn build(shift: &mut PillShift<String>, playing: Option<&str>, before: bool, focus: bool) -> (&'static str, bool) {
        let playing = playing.map(str::to_string);
        let leaving = shift.leaving(playing.as_ref(), before || focus, true);
        let media = playing.is_some() || leaving.is_some();
        let shows = if before { "other" } else if media { "media" } else if focus { "focus" } else { "idle" };
        shift.shown(shows == "idle", shows == "media", playing.is_some(), Instant::now());
        (shows, shows == "media" && playing.is_none())
    }

    /// Today's bar keeps every distance and colour it had when they were
    /// written here; the new look's are the approved drawing's.
    #[test]
    fn the_bar_has_the_measures_of_its_look() {
        let (m, t) = (Measures::now(), &tokens::now().bar);
        let bar = Look::new(false, Color::BLACK, 1.0).bar;
        let rgba = |of: fn(lume_ui::palette::BarColors) -> Color| [color_rgba8(of(bar.dark)), color_rgba8(of(bar.light))];
        // The same in both: the ink on the wallpaper, its veil, the desk in use.
        assert_eq!(rgba(|c| c.ink), [[245, 247, 252, 255], [18, 21, 28, 255]]);
        assert_eq!(rgba(|c| c.veil), [[0, 0, 0, 255], [255, 255, 255, 255]]);
        assert_eq!(rgba(|c| c.ws_on), [[255, 255, 255, 41], [255, 255, 255, 112]]);
        assert_eq!((t.ws_radius, t.badge_radius, t.text), (6.0, 6.0, crate::FONT_PX));
        assert_eq!((t.text_strong, t.text_small, t.text_badge), (13.0, 11.5, 10.0));
        if surfaces::kit::nevoa() {
            assert_eq!((m.side, m.gap, m.group_gap, m.item_pad), (8.0, 0.0, 0.0, 6.5));
            assert_eq!((t.item_radius, t.ws_idle, t.ws_empty), (8.0, 0.84, 0.46));
            assert_eq!(rgba(|c| c.hover), [[245, 247, 252, 31], [18, 21, 28, 31]], "12 % of the ink");
            assert_eq!(rgba(|c| c.on), [[245, 247, 252, 46], [18, 21, 28, 46]], "18 % of it");
            assert_eq!(t.wall_dark_to, 0.31);
            assert_eq!(eq_bars().width(), 11.5);
        } else {
            assert_eq!((m.side, m.gap, m.group_gap, m.item_pad, m.link_pad), (10.0, 1.0, 2.0, 6.5, 8.0));
            assert_eq!((m.load_gap, m.rule_gap, m.strip_pad, m.ws_gap), (4.0, 6.0, 2.0, 4.0));
            assert_eq!((t.item_radius, t.ws_idle, t.ws_empty), (7.0, 0.78, 0.46));
            assert_eq!(rgba(|c| c.hover), [[255, 255, 255, 36], [15, 23, 42, 20]]);
            assert!(rgba(|c| c.on).iter().all(|c| c[3] == 0), "nothing stays lit");
            assert_eq!(rgba(|c| c.ink_2), [[245, 247, 252, 189], [18, 21, 28, 173]]);
            assert_eq!(rgba(|c| c.rule), [[255, 255, 255, 41], [15, 23, 42, 41]]);
            assert_eq!(t.wall_dark_to, 0.46);
            assert!((eq_bars().width() - 12.8).abs() < 1e-4);
        }
    }

    #[test]
    fn media_stopping_alone_goes_back_into_the_handle_and_is_gone_after() {
        let mut shift = PillShift::default();
        assert_eq!(build(&mut shift, None, false, false), ("idle", false));
        assert_eq!(build(&mut shift, Some("song"), false, false), ("media", false));
        assert_eq!(build(&mut shift, None, false, false), ("media", true), "shrinks with the song");
        assert_eq!(build(&mut shift, None, false, false), ("media", true));
        shift.leaving = None; // Msg::PillGone
        assert_eq!(build(&mut shift, None, false, false), ("idle", false));
        assert_eq!(build(&mut shift, None, false, false), ("idle", false), "and stays gone");
    }

    #[test]
    fn media_stopping_under_a_focus_timer_hands_the_pill_over_at_once() {
        let mut shift = PillShift::default();
        assert_eq!(build(&mut shift, Some("song"), false, true), ("media", false));
        // No shrinking into the empty handle to jump to the timer after.
        assert_eq!(build(&mut shift, None, false, true), ("focus", false));
        assert_eq!(build(&mut shift, None, false, false), ("idle", false), "no song back when the timer ends");
    }

    #[test]
    fn something_else_coming_while_it_shrinks_ends_the_shrink_for_good() {
        for other_from_the_start in [false, true] {
            let mut shift = PillShift::default();
            build(&mut shift, Some("song"), false, false);
            if other_from_the_start {
                // A recording starts as the song stops.
                assert_eq!(build(&mut shift, None, true, false), ("other", false));
            } else {
                assert_eq!(build(&mut shift, None, false, false), ("media", true));
                // A recording, an activity or a scroll takes the pill halfway.
                assert_eq!(build(&mut shift, None, true, false), ("other", false));
            }
            assert!(shift.leaving.is_none());
            // Long after, it ends: the old song is not raised from the dead.
            assert_eq!(build(&mut shift, None, false, false), ("idle", false));
            assert_eq!(build(&mut shift, None, false, true), ("focus", false));
        }
    }

    #[test]
    fn a_new_pill_grows_for_a_moment_only() {
        let mut shift: PillShift<String> = PillShift::default();
        let t0 = Instant::now();
        assert_eq!(shift.shown(true, false, false, t0), None);
        assert_eq!(shift.shown(false, true, true, t0), Some(t0));
        let later = t0 + surfaces::island::GROWS_FOR;
        assert_eq!(shift.shown(false, true, true, later - Duration::from_millis(1)), Some(t0));
        assert_eq!(shift.shown(false, true, true, later), None, "a display built after it is there at once");
    }

    fn tray_item(service: &str, path: &str) -> tray::Item {
        tray::Item {
            service: service.into(),
            path: path.into(),
            key: service.to_ascii_lowercase(),
            title: service.into(),
            icon: tray::Icon::Pixels { width: 2, height: 2, rgba: vec![255; 16] },
            monochrome: false,
            status: "Active".into(),
            only_menu: false,
            menu: String::new(),
        }
    }

    /// R-F36 #1: with a card open, resting on another applet's pill opens
    /// it; passing on, leaving, pressing or dragging does not, nor anything
    /// with no card open.
    #[test]
    fn resting_on_an_applet_opens_it_passing_over_does_not() {
        let mut tb = Topbar::new(Look::new(true, Color::WHITE, 0.85));
        assert_eq!(tb.rests_on(Some(Seg::Wifi), false), None, "no card open");
        assert_eq!(tb.rests_on(Some(Seg::Ram), true), None, "not an applet");
        let (token, seg) = tb.rests_on(Some(Seg::Wifi), true).unwrap();
        tb.hover = Some(Seg::Wifi);
        assert!(tb.rested(token, seg));
        // On its way past: the next pill makes it stale.
        let (next, _) = tb.rests_on(Some(Seg::Sound), true).unwrap();
        tb.hover = Some(Seg::Sound);
        assert!(!tb.rested(token, seg) && tb.rested(next, Seg::Sound));
        // A press that may become a drag.
        tb.drag = Some(Drag { what: Dragged::Group(Seg::Wifi), origin: None, current: None, active: false });
        assert!(!tb.rested(next, Seg::Sound));
        assert_eq!(tb.rests_on(Some(Seg::Bluetooth), true), None, "dragging");
    }

    /// ex-F87: a click on the pill before the rest's time opens the card;
    /// the rest's time coming after it opens nothing, or the click after
    /// would be taken for the rest's.
    #[test]
    fn a_press_before_the_rest_s_time_leaves_the_rest_nothing_to_open() {
        let mut tb = Topbar::new(Look::new(true, Color::WHITE, 0.85));
        let (token, seg) = tb.rests_on(Some(Seg::ControlCenter), true).unwrap();
        tb.hover = Some(Seg::ControlCenter);
        tb.pressed();
        assert!(!tb.rested(token, seg), "the rest opened what the click had asked for");
    }

    #[test]
    fn prune_tray_cache_keeps_live_items_and_drops_gone_ones() {
        let tb = Topbar::new(Look::new(true, Color::WHITE, 0.85));
        let live = tray_item(":1.10", "/StatusNotifierItem");
        let gone = tray_item(":1.20", "/StatusNotifierItem");
        assert!(tb.tray_raster(&live, None, [255, 255, 255, 255]).is_some());
        assert!(tb.tray_raster(&gone, None, [255, 255, 255, 255]).is_some());
        assert_eq!(tb.tray_cache.borrow().len(), 2);

        tb.prune_tray_cache(&tray::State { items: vec![live.clone()], ..tray::State::default() });
        let cache = tb.tray_cache.borrow();
        assert_eq!(cache.len(), 1);
        assert!(cache.contains_key(&tray_cache_key(&live)));
        assert!(!cache.contains_key(&tray_cache_key(&gone)));
    }
}
