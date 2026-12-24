// SPDX-License-Identifier: GPL-3.0-or-later
//! LumeOS Dynamic Island Hub: sober top-center live control panel following
//! `docs/dynamic-island-lume.html` — Live (MPRIS player with cover art, seek
//! scrubber, SF-style transport, PipeWire output switcher, Whisper quick action,
//! recording/voice banners, external IPC Live Activity), Shelf (persistent File
//! Shelf + on-demand Recent Clipboard), Focus (Pomodoro timer + Scratchpad),
//! Mirror (camera status, Ring Light, real WirePlumber mic mute), Actions (2x4
//! Control Center grid + workflows), and System (telemetry + device batteries).

use std::cell::Cell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::overlay;
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse};
use cosmic::iced::keyboard::{Key, key::Named};
use cosmic::iced::widget::{column, row, text::Wrapping};
use cosmic::iced::{Alignment, Background, Border, Color, ContentFit, Event, Length, Padding, Rectangle, Shadow, Size, Subscription, Transformation, Vector, window};
use cosmic::widget::text_editor::{self, Binding};
use cosmic::widget::{self, container, image, mouse_area, svg};
use lume_shell_core::{audio, caffeine, detached, hypr, media, notifications};
use lume_ui::palette;
use lume_ui::shell::label::{Kind as LabelKind, label};
use lume_ui::text::{self as ui_text, Style as TextStyle};
use serde::{Deserialize, Serialize};

use super::{Cx, Placement, Screen, Shared, Surface, kit, run};
use crate::topbar::{IslandPhysics, IslandSkin, IslandStyle};
use crate::{Look, Message, glyphs};

pub(crate) mod glass;
mod grow;
mod morph;
pub(crate) mod said;
pub(crate) mod trace;

pub use morph::Morph;
pub(crate) use grow::{GROWS_FOR, PillCoat, PillGrow};
pub(crate) use morph::Spring;
use morph::{Feel, Pill, Shape, Told};

const WIDTH: f32 = 504.0;
const EXPANDED_W: f32 = 468.0;
const MAX_HEIGHT: f32 = 520.0;
const RADIUS: f32 = 26.0;
const CARD_RADIUS: f32 = 16.0;
/// The player's header's veil: the cover's corners (11) and the room around
/// it (4).
const HEADER_RADIUS: f32 = 15.0;
const CTL_RADIUS: f32 = 999.0;

/// How long the island's window stays over the bar once it is the pill again:
/// the bar has drawn its own by then. With a glass pill to hand over, asked
/// again as often until the bar's is all there is (`glass::handed_over`).
const HANDOVER: Duration = Duration::from_millis(50);
/// The bar draws nothing at all then (it is covered): the window goes.
const HANDOVER_AT_MOST: Duration = Duration::from_millis(2000);
/// Begun, it takes as many frames as it does, on a slow display too.
const HANDING_AT_MOST: Duration = Duration::from_millis(8000);

// Crisp monochrome vector SVGs matching `docs/dynamic-island-lume.html`.
const PREV_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M11.6 11.15L19.15 6.35C19.82 5.92 20.7 6.4 20.7 7.2V16.8C20.7 17.6 19.82 18.08 19.15 17.65L11.6 12.85C10.97 12.45 10.97 11.55 11.6 11.15Z"/><path d="M3.6 11.15L11.15 6.35C11.82 5.92 12.7 6.4 12.7 7.2V16.8C12.7 17.6 11.82 18.08 11.15 17.65L3.6 12.85C2.97 12.45 2.97 11.55 3.6 11.15Z"/></svg>"#;
const NEXT_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M12.4 11.15L4.85 6.35C4.18 5.92 3.3 6.4 3.3 7.2V16.8C3.3 17.6 4.18 18.08 4.85 17.65L12.4 12.85C13.03 12.45 13.03 11.55 12.4 11.15Z"/><path d="M20.4 11.15L12.85 6.35C12.18 5.92 11.3 6.4 11.3 7.2V16.8C11.3 17.6 12.18 18.08 12.85 17.65L20.4 12.85C21.03 12.45 21.03 11.55 20.4 11.15Z"/></svg>"#;
const PLAY_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M7.6 4.85C6.55 4.22 5.2 4.98 5.2 6.2V17.8C5.2 19.02 6.55 19.78 7.6 19.15L18.8 13.35C19.82 12.74 19.82 11.26 18.8 10.65L7.6 4.85Z"/></svg>"#;
const PAUSE_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="5.5" y="4.5" width="4.6" height="15" rx="1.8"/><rect x="13.9" y="4.5" width="4.6" height="15" rx="1.8"/></svg>"#;
const CHEV_UD_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 14" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M3.2 5.2L6 2.4L8.8 5.2"/><path d="M3.2 8.8L6 11.6L8.8 8.8"/></svg>"#;
const MIC_OFF_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><line x1="2" y1="2" x2="22" y2="22"/><path d="M15 9.34V5a3 3 0 0 0-5.68-1.33"/><path d="M9 9v3a3 3 0 0 0 5.12 2.12"/><path d="M5 10a7 7 0 0 0 12 4.95"/><path d="M12 17v5"/></svg>"#;
const CAM_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="M23 19a2 2 0 0 1-2 2H3a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4l2-3h6l2 3h4a2 2 0 0 1 2 2z"/><circle cx="12" cy="13" r="4"/></svg>"#;
const VIDEO_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="2" y="6" width="14" height="12" rx="2.5"/><path d="M22 8l-6 4 6 4V8z"/></svg>"#;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Live,
    Shelf,
    Focus,
    Mirror,
}

/// External Live Activity posted via IPC (`lume-bar msg island activity ...`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveActivity {
    pub title: String,
    pub subtitle: String,
    pub badge: String,
}

/// Read-only snapshot exposed to `topbar.rs` for the compact pill and secondary orb.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PillState {
    pub pomo_running: bool,
    pub pomo_secs: u32,
    pub shelf_count: usize,
    pub activity: Option<LiveActivity>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
struct ShelfItem {
    path: String,
    name: String,
    size_label: String,
    ext: String,
}

#[derive(Debug, Clone)]
pub struct ClipEntry {
    raw: String,
    preview: String,
}

#[derive(Debug, Clone)]
pub enum Msg {
    SelectTab(Tab),
    OpenTab(Tab),
    Close,
    Tick,
    /// The morph's, told by [`MorphClip`].
    Morph(Told),
    /// The bar's pill is on screen again: the window may go (which collapse
    /// asked for it).
    HandedOver(u32),
    // Live tab
    MediaPlayPause,
    MediaPrev,
    MediaNext,
    MediaCyclePlayer,
    MediaFocusSource,
    MediaSeek(f32),
    ArtLoaded(String, Option<PathBuf>),
    ToggleOutputMenu,
    SelectSink(String),
    ToggleWhisper,
    StopScreenRec,
    StopVoice,
    SetActivity(LiveActivity),
    ClearActivity,
    // Shelf tab
    ShelfAddFromClipboard,
    ShelfAddPath(String),
    ShelfRemove(String),
    ShelfCopy(String),
    ShelfOpen(String),
    ShelfClear,
    ClipsLoaded(Vec<ClipEntry>),
    ClipCopy(String),
    // Focus tab
    PomoToggle,
    PomoReset,
    PomoPreset(u32),
    PomoIpc(String),
    NoteEdit(text_editor::Action),
    FocusModeWorkflow,
    // Mirror tab
    MicStateLoaded(bool),
    ToggleMicMute,
    ToggleRingLight,
    OpenCameraPreview,
    // Live quick helpers
    ToggleDnd,
    ToggleCaffeine,
    OpenSurface(&'static str),
}

pub struct Island {
    tab: Tab,
    recording: bool,
    playing: bool,
    /// The capsule's shape, moved and drawn by [`MorphClip`].
    morph: Cell<Morph>,
    /// The bar's pill it grew out of.
    pill: Pill,
    anchor_rect: Option<Rectangle>,
    anchor_dx: f32,
    /// Opened from the hovered idle "Open Hub" pill, not the dormant handle.
    opened_from_idle_hover: bool,
    /// The island's window shows the pill now: the bar's is hidden.
    covers: bool,
    /// Counts the collapses: an island opened again before the window went
    /// must not be closed by the one before.
    handover: u32,
    /// When it was the bar's pill again.
    folded_at: Option<Instant>,
    /// Closing without folding back (no animations): the bar draws its pill
    /// under it as it is, and then the window goes.
    going: bool,
    // Media art cache & PipeWire output menu
    art_cache: HashMap<String, Option<PathBuf>>,
    art_inflight: Option<String>,
    out_menu_open: bool,
    // External IPC Live Activity
    activity: Option<LiveActivity>,
    // File Shelf & Recent Clipboard
    shelf: Vec<ShelfItem>,
    shelf_loaded: bool,
    clips: Vec<ClipEntry>,
    status_hint: Option<String>,
    // Focus: Pomodoro & Scratchpad
    pomo_running: bool,
    pomo_secs: u32,
    pomo_preset: u32,
    note_loaded: bool,
    note_content: text_editor::Content<cosmic::Renderer>,
    // Mirror & Privacy
    mic_muted: bool,
    ring_light: bool,
    camera_dev: Option<String>,
}

impl Default for Island {
    fn default() -> Self {
        Self {
            tab: Tab::Live,
            recording: false,
            playing: false,
            morph: Cell::new(Morph::open(Pill::DORMANT, EXPANDED_W, 0.0, IslandPhysics::Ios, Feel::of(IslandPhysics::Ios), false)),
            pill: Pill::DORMANT,
            anchor_rect: None,
            anchor_dx: 0.0,
            opened_from_idle_hover: false,
            covers: false,
            handover: 0,
            folded_at: None,
            going: false,
            art_cache: HashMap::new(),
            art_inflight: None,
            out_menu_open: false,
            activity: None,
            shelf: load_shelf(),
            shelf_loaded: true,
            clips: Vec::new(),
            status_hint: None,
            pomo_running: false,
            pomo_secs: 25 * 60,
            pomo_preset: 25 * 60,
            note_loaded: false,
            note_content: text_editor::Content::new(),
            mic_muted: false,
            ring_light: false,
            camera_dev: None,
        }
    }
}

impl Island {
    pub fn set_anchor_rect(&mut self, rect: Option<Rectangle>, dx: f32) {
        self.anchor_rect = rect;
        self.anchor_dx = dx.clamp(-160.0, 160.0);
    }

    /// Whether the island's window shows the pill, and the bar must not. Told
    /// once its first frame is on screen, and until the pill it goes back to is
    /// drawn: neither end blinks.
    pub fn covers_topbar(&self) -> bool {
        self.covers
    }

    /// The capsule's shape, for what moves with it in the bar.
    pub fn morph(&self) -> &Cell<Morph> {
        &self.morph
    }

    /// The bar's pill as it will be once the island is back in it.
    fn pill_to_return_to(&self, shared: &Shared<'_>) -> Pill {
        let notch = shared.config.island_style == IslandStyle::Notch;
        if !self.is_live(shared) {
            Pill::dormant(notch)
        } else if self.pill.h >= 16.0 && !self.opened_from_idle_hover {
            self.pill
        } else {
            // It was empty when the island came out of it: how wide it is now,
            // and where, the bar tells on the way (`MorphClip`). With none
            // there, it is where the handle was.
            let live = Pill::live(notch);
            let h = said::pill_h(shared.config.island_style);
            Pill { h, r: if notch { live.r } else { h / 2.0 }, y: if notch { 0.0 } else { (crate::BAR_H - h) / 2.0 }, dx: self.pill.dx, ..live }
        }
    }

    /// What the pill shows ([`said::Held::shown`]).
    fn held(&self, shared: &Shared<'_>) -> said::Held {
        said::Held::of(shared.sv, shared.media, self.pill_state(), said::of_the_bar().0).shown()
    }

    /// Something to show in the pill.
    fn is_live(&self, shared: &Shared<'_>) -> bool {
        self.held(shared).has().said().is_some()
    }

    /// The open island's top: level with the pill's.
    fn open_top(shared: &Shared<'_>) -> f32 {
        if shared.config.island_style == IslandStyle::Notch { 0.0 } else { 5.0 }
    }

    /// Open, or on its way there, as wide as the tab wants it.
    fn head_open(&mut self, shared: &Shared<'_>) {
        self.handover = self.handover.wrapping_add(1);
        let width = self.target_width();
        if self.going || self.morph.get().is_closed() {
            self.going = false;
            // Open again before its window went: the pill is all its again.
            self.covers = true;
            glass::opened();
        }
        let morph = self.morph.get_mut();
        morph.set_feel(Feel::now(shared.config.island_physics));
        morph.reopen(width, Self::open_top(shared));
    }

    fn target_width(&self) -> f32 {
        match self.tab {
            Tab::Live | Tab::Shelf => EXPANDED_W,
            Tab::Focus | Tab::Mirror => 448.0,
        }
    }

    fn effective_tab(&self, shared: &Shared<'_>) -> Tab {
        let m = shared.config.island_modules;
        let ok = match self.tab {
            Tab::Live => m.media,
            Tab::Shelf => m.shelf,
            Tab::Focus => m.focus,
            Tab::Mirror => m.mirror,
        };
        if ok {
            self.tab
        } else if m.media {
            Tab::Live
        } else if m.shelf {
            Tab::Shelf
        } else if m.focus {
            Tab::Focus
        } else {
            Tab::Mirror
        }
    }
    /// Snapshot of live Pomodoro / IPC activity for the topbar compact pill & orb.
    pub fn pill_state(&self) -> PillState {
        PillState {
            pomo_running: self.pomo_running,
            pomo_secs: self.pomo_secs,
            shelf_count: self.shelf.len(),
            activity: self.activity.clone(),
        }
    }

    fn ensure_shelf_loaded(&mut self) {
        if self.shelf_loaded {
            return;
        }
        self.shelf_loaded = true;
        self.shelf = load_shelf();
    }

    fn ensure_note_loaded(&mut self) {
        if self.note_loaded {
            return;
        }
        self.note_loaded = true;
        let text = std::fs::read_to_string(note_path()).unwrap_or_default();
        self.note_content = text_editor::Content::with_text(&text);
    }

    fn maybe_load_art(&mut self, shared: &Shared) -> Task<Msg> {
        let Some(p) = shared.media.current() else {
            return Task::none();
        };
        let url = p.art_url.as_str();
        if !is_fetchable_art_url(url) || self.art_inflight.as_deref() == Some(url) {
            return Task::none();
        }
        if let Some(cached) = self.art_cache.get(url)
            && cached.as_ref().is_none_or(|path| path.exists())
        {
            return Task::none();
        }
        let owned = url.to_string();
        self.art_inflight = Some(owned.clone());
        let key = owned.clone();
        cosmic::iced::Task::perform(
            async move { (key, media::art_file(&owned).await) },
            |(url, path)| cosmic::Action::App(Msg::ArtLoaded(url, path)),
        )
    }

    fn cache_art(&mut self, url: String, path: Option<PathBuf>) {
        if !is_fetchable_art_url(&url) {
            return;
        }
        if self.art_cache.len() > ART_CACHE_CAP && !self.art_cache.contains_key(&url) {
            self.art_cache.clear();
        }
        self.art_cache.insert(url, path);
    }

    fn add_shelf_path(&mut self, raw: &str) -> bool {
        self.ensure_shelf_loaded();
        let expanded = expand_path(raw);
        if expanded.is_empty() {
            return false;
        }
        let p = Path::new(&expanded);
        let name = p
            .file_name()
            .and_then(|n| n.to_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(&expanded)
            .to_string();
        let ext = if p.is_dir() {
            "DIR".to_string()
        } else {
            p.extension()
                .and_then(|e| e.to_str())
                .map(|e| e.chars().take(4).collect::<String>().to_ascii_uppercase())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "FILE".to_string())
        };
        let size_label = match std::fs::metadata(p) {
            Ok(m) if m.is_dir() => "Folder".to_string(),
            Ok(m) => fmt_bytes(m.len()),
            Err(_) => "Path".to_string(),
        };
        self.shelf.retain(|i| i.path != expanded);
        self.shelf.insert(0, ShelfItem { path: expanded, name, size_label, ext });
        self.shelf.truncate(12);
        save_shelf(&self.shelf);
        true
    }
}

/// Tactile Cards color & depth tokens following `docs/dynamic-island-lume.html` and `shared.look`.
#[allow(dead_code)]
#[derive(Clone, Copy)]
struct Tokens {
    dark: bool,
    obsidian: bool,
    shell_bg: Color,
    shell_edge: Color,
    shell_shadow: Color,
    card_bg: Color,
    card_hover: Color,
    ctl_bg: Color,
    ctl_hover: Color,
    well: Color,
    edge: Color,
    edge_soft: Color,
    divider: Color,
    sh_card: Shadow,
    sh_btn: Shadow,
    sh_play: Shadow,
    fg: Color,
    sec: Color,
    ter: Color,
    track: Color,
    fill: Color,
    play_bg: Color,
    play_fg: Color,
    accent: Color,
    /// The accent written with (a label, an icon, a mark): the accent, and on
    /// the glass its variant for text on the glass's tone (the popups', F70).
    ink: Color,
    accent_soft: Color,
    accent_edge: Color,
    good: Color,
    good_soft: Color,
    good_edge: Color,
    red: Color,
    red_soft: Color,
    red_edge: Color,
    /// The veil of a clickable area that is not a button (the player's
    /// header) under the pointer, and pressed.
    veil_hover: Color,
    veil_pressed: Color,
    /// What is off or still empty, on a card.
    quiet: Color,
    /// A file of the shelf, in the set `nevoa`.
    parked: Parked,
    corners: Corners,
    /// The colours the shell's own controls are drawn in here.
    p: Look,
    /// Drawn with the shell's own controls (the set `nevoa`).
    drawn_anew: bool,
}

/// The plate of a file of the shelf, and those of its two buttons: they are
/// the third on one another, on the sheet and on the shelf's card.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Parked {
    bg: Color,
    top: Color,
    base: Color,
    hover: Color,
    pressed: Color,
}

impl Parked {
    /// How much of the file's plate is left at the least.
    const LEAST: f32 = 1.0 / 3.0;

    /// Over what is bright, a button does not read on two plates of white: the
    /// file's goes down to its least, and the buttons' give what it still has,
    /// so that the two together are the plate of a button straight on a card.
    fn lighter(self) -> Self {
        let bg = Color { a: self.bg.a * Self::LEAST, ..self.bg };
        let less = |c: Color| Color { a: ((c.a - bg.a) / (1.0 - bg.a)).max(0.0), ..c };
        Self { bg, top: less(self.top), base: less(self.base), hover: less(self.hover), pressed: less(self.pressed) }
    }

    /// `p`, for its buttons.
    fn buttons(self, mut p: Look) -> Look {
        let c = &mut p.control;
        (c.top, c.base, c.hover, c.pressed) = (self.top, self.base, self.hover, self.pressed);
        p.on_card()
    }
}

/// The corners of what is on the island's cards.
#[derive(Clone, Copy)]
struct Corners {
    /// The box of the outputs, a file of the shelf.
    inner: f32,
    camera: f32,
    /// The scratchpad and the focus session.
    note: f32,
    /// A row of the outputs.
    row: f32,
}

const CORNERS: Corners = Corners { inner: 10.0, camera: 11.0, note: 9.0, row: 7.0 };

impl Tokens {
    /// The island's colours: the one place that tells the two looks apart.
    fn of(look: &Look, skin: IslandSkin, glass: Option<glass::IslandGlass>) -> Self {
        match glass {
            Some(g) => Self::glass(look, g),
            None => Self::new(look, skin),
        }
    }

    /// The set `nevoa`: the shell's palette on the `dark` side, with nothing
    /// of the island's own. A line only where the approved screens have one.
    fn nevoa(look: &Look, dark: bool, glass: Option<glass::IslandGlass>) -> Self {
        let set = lume_ui::tokens::now();
        let mut p = Look::of(set, dark, look.accent, 1.0, true);
        let mut rows = None;
        if let Some(g) = glass {
            // As a popup's on its sheet, whose inks and plates read over
            // anything behind it: here the island's card, as clear as Settings
            // has it, whole on its side.
            let side = p.popup_tone();
            p = p.with_popup_material(Some(g.opacity)).popup_look(side);
            p.card.bg = glass::IslandGlass { tone: side, ..g }.card(0.0);
            let drawn = p.control;
            (p, rows) = held_on_cards(p.on_sheet(), &drawn);
            p.glass = None;
        }
        let c = &p.control;
        let clear = Color::TRANSPARENT;
        let ink = palette::accent_text(p.accent, dark);
        let card = glass.map_or(p.sheet.solid, |g| g.card(0.0));
        let shadow_most = palette::popup_shadow_ceiling(card.a);
        Self {
            dark,
            obsidian: false,
            shell_bg: card,
            shell_edge: glass.map_or(palette::atop(p.sheet.line, card), |g| g.rim()),
            shell_shadow: Color { a: p.sheet.shadow.a.min(shadow_most), ..p.sheet.shadow },
            card_bg: if glass.is_some() { p.sheet.card } else { p.sheet.card_solid },
            card_hover: c.fill_2,
            ctl_bg: c.fill,
            ctl_hover: c.hover,
            well: c.fill,
            edge: clear,
            edge_soft: clear,
            divider: clear,
            sh_card: Shadow::default(),
            sh_btn: Shadow::default(),
            sh_play: Shadow::default(),
            fg: p.fg,
            sec: p.fg_subtle,
            // Over glass the faintest ink does not read in the light.
            ter: if dark { c.ink_3 } else { p.fg_subtle },
            track: c.fill_2,
            fill: p.fg,
            play_bg: p.accent,
            play_fg: c.on_accent,
            accent: p.accent,
            ink,
            accent_soft: c.chosen,
            accent_edge: clear,
            good: p.success,
            good_soft: c.success_soft,
            good_edge: clear,
            red: p.danger,
            red_soft: c.danger_soft,
            red_edge: clear,
            veil_hover: rows.map_or(c.fill, |[hover, _]| hover),
            veil_pressed: rows.map_or(c.pressed, |[_, held]| held),
            quiet: if dark { c.ink_3 } else { p.fg_subtle },
            parked: Parked { bg: c.fill, top: c.top, base: c.base, hover: c.hover, pressed: c.pressed },
            corners: Corners {
                inner: set.sheet.inset_radius,
                camera: set.sheet.inset_radius,
                note: set.control.radius_small,
                row: set.control.radius_tiny,
            },
            p,
            drawn_anew: true,
        }
    }

    fn new(look: &Look, skin: IslandSkin) -> Self {
        if kit::nevoa() {
            // The theme's side, as the pill it comes out of (`topbar.rs`): the
            // skin, always the obsidian one, has no say in it.
            return Self::nevoa(look, look.dark, None);
        }
        let mut t = Self::skin(look, skin);
        t.quiet = t.sec;
        // As the opaque skins always had it: a control's fill, a little of it.
        t.veil_hover = Color { a: 0.45 * t.fg.a, ..t.ctl_bg };
        t.veil_pressed = Color { a: 0.72 * t.fg.a, ..t.ctl_hover };
        t
    }

    fn skin(look: &Look, skin: IslandSkin) -> Self {
        let rgba = Color::from_rgba;
        if skin == IslandSkin::Obsidian {
            return Self {
                dark: true,
                obsidian: true,
                shell_bg: Color::from_rgb(0.020, 0.024, 0.035),
                shell_edge: rgba(1.0, 1.0, 1.0, 0.04),
                shell_shadow: rgba(0.0, 0.0, 0.0, 0.50),
                card_bg: Color::from_rgb(0.078, 0.082, 0.098),
                card_hover: Color::from_rgb(0.118, 0.124, 0.145),
                ctl_bg: Color::from_rgb(0.118, 0.124, 0.145),
                ctl_hover: Color::from_rgb(0.178, 0.186, 0.212),
                well: Color::from_rgb(0.096, 0.102, 0.118),
                edge: rgba(1.0, 1.0, 1.0, 0.11),
                edge_soft: rgba(1.0, 1.0, 1.0, 0.075),
                divider: rgba(1.0, 1.0, 1.0, 0.08),
                sh_card: Shadow::default(),
                sh_btn: Shadow::default(),
                sh_play: Shadow { color: rgba(0.0, 0.0, 0.0, 0.36), offset: Vector::new(0.0, 4.0), blur_radius: 14.0 },
                fg: Color::WHITE,
                sec: rgba(1.0, 1.0, 1.0, 0.64),
                ter: rgba(1.0, 1.0, 1.0, 0.40),
                track: rgba(1.0, 1.0, 1.0, 0.10),
                fill: Color::from_rgb8(0xE0, 0x4F, 0x45),
                play_bg: Color::WHITE,
                play_fg: Color::from_rgb8(0x07, 0x08, 0x0C),
                accent: Color::from_rgb8(0xFF, 0x6B, 0x63),
                ink: Color::from_rgb8(0xFF, 0x6B, 0x63),
                accent_soft: rgba(1.0, 0.42, 0.39, 0.18),
                accent_edge: rgba(1.0, 0.42, 0.39, 0.34),
                good: Color::from_rgb8(0x30, 0xD1, 0x58),
                good_soft: rgba(0.188, 0.820, 0.345, 0.18),
                good_edge: rgba(0.188, 0.820, 0.345, 0.34),
                red: Color::from_rgb8(0xFF, 0x45, 0x3A),
                red_soft: rgba(1.0, 0.271, 0.227, 0.18),
                red_edge: rgba(1.0, 0.271, 0.227, 0.34),
                veil_hover: Color::TRANSPARENT,
                veil_pressed: Color::TRANSPARENT,
                quiet: Color::TRANSPARENT,
                parked: Parked::default(),
                corners: CORNERS,
                p: *look,
                drawn_anew: false,
            };
        }
        if look.dark {
            Self {
                dark: true,
                obsidian: false,
                shell_bg: Color::from_rgb(0.095, 0.104, 0.135),
                shell_edge: rgba(1.0, 1.0, 1.0, 0.06),
                shell_shadow: rgba(0.0, 0.0, 0.0, 0.42),
                card_bg: Color::from_rgb(0.150, 0.160, 0.194),
                card_hover: Color::from_rgb(0.192, 0.204, 0.242),
                ctl_bg: Color::from_rgb(0.175, 0.186, 0.224),
                ctl_hover: Color::from_rgb(0.232, 0.244, 0.286),
                well: Color::from_rgb(0.158, 0.168, 0.204),
                edge: rgba(1.0, 1.0, 1.0, 0.10),
                edge_soft: rgba(1.0, 1.0, 1.0, 0.07),
                divider: rgba(1.0, 1.0, 1.0, 0.07),
                sh_card: Shadow::default(),
                sh_btn: Shadow::default(),
                sh_play: Shadow { color: rgba(0.0, 0.0, 0.0, 0.34), offset: Vector::new(0.0, 4.0), blur_radius: 14.0 },
                fg: Color::from_rgb8(0xF5, 0xF7, 0xFC),
                sec: rgba(0.922, 0.941, 0.980, 0.68),
                ter: rgba(0.922, 0.941, 0.980, 0.44),
                track: rgba(1.0, 1.0, 1.0, 0.09),
                fill: look.accent,
                play_bg: Color::from_rgb8(0xF5, 0xF7, 0xFC),
                play_fg: Color::from_rgb8(0x14, 0x17, 0x1F),
                accent: look.accent,
                ink: look.accent,
                accent_soft: Color { a: 0.18, ..look.accent },
                accent_edge: Color { a: 0.32, ..look.accent },
                good: Color::from_rgb8(0x30, 0xD1, 0x58),
                good_soft: rgba(0.188, 0.820, 0.345, 0.16),
                good_edge: rgba(0.188, 0.820, 0.345, 0.32),
                red: Color::from_rgb8(0xFF, 0x45, 0x3A),
                red_soft: rgba(1.0, 0.271, 0.227, 0.16),
                red_edge: rgba(1.0, 0.271, 0.227, 0.32),
                veil_hover: Color::TRANSPARENT,
                veil_pressed: Color::TRANSPARENT,
                quiet: Color::TRANSPARENT,
                parked: Parked::default(),
                corners: CORNERS,
                p: *look,
                drawn_anew: false,
            }
        } else {
            Self {
                dark: false,
                obsidian: false,
                shell_bg: Color::from_rgb(0.962, 0.972, 0.990),
                shell_edge: rgba(0.059, 0.090, 0.165, 0.08),
                shell_shadow: rgba(0.039, 0.078, 0.165, 0.24),
                card_bg: Color::WHITE,
                card_hover: Color::WHITE,
                ctl_bg: Color::WHITE,
                ctl_hover: Color::from_rgb(0.980, 0.985, 0.995),
                well: Color::from_rgb(0.916, 0.930, 0.955),
                edge: rgba(0.059, 0.090, 0.165, 0.11),
                edge_soft: rgba(0.059, 0.090, 0.165, 0.08),
                divider: rgba(0.059, 0.090, 0.165, 0.08),
                sh_card: Shadow { color: rgba(0.059, 0.090, 0.165, 0.065), offset: Vector::new(0.0, 2.0), blur_radius: 6.0 },
                sh_btn: Shadow { color: rgba(0.059, 0.090, 0.165, 0.07), offset: Vector::new(0.0, 1.0), blur_radius: 3.0 },
                sh_play: Shadow { color: rgba(0.059, 0.090, 0.165, 0.22), offset: Vector::new(0.0, 4.0), blur_radius: 12.0 },
                fg: Color::from_rgb8(0x12, 0x15, 0x1C),
                sec: rgba(0.071, 0.082, 0.110, 0.62),
                ter: rgba(0.071, 0.082, 0.110, 0.42),
                track: rgba(0.059, 0.090, 0.165, 0.075),
                fill: look.accent,
                play_bg: Color::from_rgb8(0x14, 0x17, 0x1F),
                play_fg: Color::WHITE,
                accent: look.accent,
                ink: look.accent,
                accent_soft: Color { a: 0.12, ..look.accent },
                accent_edge: Color { a: 0.32, ..look.accent },
                good: Color::from_rgb8(0x22, 0xA7, 0x48),
                good_soft: rgba(0.133, 0.655, 0.282, 0.12),
                good_edge: rgba(0.133, 0.655, 0.282, 0.32),
                red: Color::from_rgb8(0xE5, 0x39, 0x35),
                red_soft: rgba(0.898, 0.224, 0.208, 0.12),
                red_edge: rgba(0.898, 0.224, 0.208, 0.32),
                veil_hover: Color::TRANSPARENT,
                veil_pressed: Color::TRANSPARENT,
                quiet: Color::TRANSPARENT,
                parked: Parked::default(),
                corners: CORNERS,
                p: *look,
                drawn_anew: false,
            }
        }
    }
}

/// How deep `accent` is on the dark glass, 0 to 1: its contrast with the
/// dark glass's gray (34, fixed, lume-comp's `Tint`) from [`DEEP_FROM`] (0;
/// the owner's blue is 3.87 and every factory swatch at least 3.05) down to
/// [`DEEP_TO`] (1), smoothly.
fn deep(accent: Color) -> f32 {
    let c = palette::contrast(Color { a: 1.0, ..accent }, Color::from_rgb8(34, 34, 34)) as f32;
    let t = ((DEEP_FROM - c) / (DEEP_FROM - DEEP_TO)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
const DEEP_FROM: f32 = 3.0;
const DEEP_TO: f32 = 1.8;
/// How much more opaque an on button's edge is for an accent all deep.
const DEEP_EDGE: f32 = 0.40;

impl Tokens {
    /// The island in Liquid Glass (F73): its own card is `glass`'s, over
    /// lume-comp's lens; what is on it is lighter veils on the dark glass
    /// (the obsidian island's colors) and white bubbles on the light one, as
    /// the popups' (F70), in the colors of the tone lume-comp chose.
    fn glass(look: &Look, g: glass::IslandGlass) -> Self {
        if kit::nevoa() {
            let g = g.open_sheet();
            let mut t = Self::nevoa(look, g.dark(), Some(g)).toned(look, g);
            (t.sec, t.ter) = g.open_muted();
            t.quiet = t.ter;
            if g.dark() && !g.secondary_reads() {
                t.parked = t.parked.lighter();
            }
            return t;
        }
        let rgba = Color::from_rgba;
        let mut t = if g.dark() {
            let mut t = Self::new(look, IslandSkin::Obsidian);
            t.obsidian = false;
            t.card_bg = rgba(1.0, 1.0, 1.0, 0.10);
            t.card_hover = rgba(1.0, 1.0, 1.0, 0.16);
            t.ctl_bg = rgba(1.0, 1.0, 1.0, 0.12);
            t.ctl_hover = rgba(1.0, 1.0, 1.0, 0.20);
            t.well = rgba(1.0, 1.0, 1.0, 0.08);
            t.edge = rgba(1.0, 1.0, 1.0, 0.12);
            t.edge_soft = rgba(1.0, 1.0, 1.0, 0.08);
            t.divider = rgba(1.0, 1.0, 1.0, 0.10);
            t.track = rgba(1.0, 1.0, 1.0, 0.22);
            t.shell_shadow = rgba(0.0, 0.0, 0.0, 0.30);
            // The user's accent, as on the light glass: the obsidian skin's coral is
            // that skin's, and the glass is no skin (the same island would change
            // its accent with its tone).
            t.accent = look.accent;
            t.fill = look.accent;
            t.accent_soft = Color { a: 0.18, ..look.accent };
            t.accent_edge = Color { a: 0.34, ..look.accent };
            t
        } else {
            let mut t = Self::new(&Look { dark: false, ..*look }, IslandSkin::Frosted);
            t.card_bg = rgba(1.0, 1.0, 1.0, 0.30);
            t.card_hover = rgba(1.0, 1.0, 1.0, 0.42);
            t.ctl_bg = rgba(1.0, 1.0, 1.0, 0.34);
            t.ctl_hover = rgba(1.0, 1.0, 1.0, 0.48);
            t.well = rgba(0.071, 0.082, 0.110, 0.06);
            t.edge = rgba(0.059, 0.090, 0.165, 0.10);
            t.track = rgba(0.071, 0.082, 0.110, 0.16);
            t.sh_card = Shadow::default();
            t.sh_btn = Shadow::default();
            t
        };
        // The popups' veils over their bubbles (lume_ui::palette::PopupGlass):
        // the opaque skins' would be a plate of white over the glass.
        let (hover, pressed) = if g.dark() { (rgba(1.0, 1.0, 1.0, 0.08), rgba(1.0, 1.0, 1.0, 0.13)) } else { (rgba(0.0, 0.0, 0.0, 0.06), rgba(0.0, 0.0, 0.0, 0.10)) };
        t.veil_hover = hover;
        t.veil_pressed = pressed;
        t.shell_bg = g.card(0.0);
        t.shell_edge = g.rim();
        t.ter = g.fg_faint();
        t.toned(look, g)
    }

    /// A control that is held: in today's look, as under the pointer.
    fn ctl_pressed(&self) -> Color {
        if self.drawn_anew { self.p.control.pressed } else { self.ctl_hover }
    }

    /// The plate of what is chosen among others, at rest, under the pointer
    /// and held, in the new look.
    fn row_on(&self) -> [Color; 3] {
        let c = &self.p.control;
        [c.row_on, c.row_on_hover, c.row_on_pressed]
    }

    /// A mark in the accent on `plate`, on a card: in the new look, as near
    /// [`Tokens::ink`] as it is seen there, whatever is behind the island.
    fn mark_on(&self, plate: Color) -> Color {
        if !self.drawn_anew {
            return self.ink;
        }
        let under = glass::ENDS.map(|behind| palette::atop(plate, palette::atop(self.card_bg, palette::atop(self.shell_bg, behind))));
        palette::toward(self.ink, self.fg, &under, palette::SEEN)
    }

    /// The name of a tab that is not chosen, on their track, pointed at and
    /// held too: as near the secondary ink as it reads there.
    fn tab_ink(&self) -> Color {
        if !self.drawn_anew {
            return self.sec;
        }
        let on = |behind: Color| {
            let track = palette::atop(self.well, palette::atop(self.shell_bg, behind));
            [track, palette::atop(self.veil_hover, track), palette::atop(self.veil_pressed, track)]
        };
        palette::toward(self.sec, self.fg, &glass::ENDS.map(on).concat(), WORDS)
    }

    /// What an empty scratchpad says, on its field: as near the faint ink as it
    /// reads there.
    fn hint_ink(&self) -> Color {
        if !self.drawn_anew {
            return self.ter;
        }
        let under = glass::ENDS.map(|behind| palette::atop(self.ctl_bg, palette::atop(self.card_bg, palette::atop(self.shell_bg, behind))));
        palette::toward(self.ter, self.fg, &under, WORDS)
    }

    /// Behind the mark of an activity.
    fn mark_well(&self) -> Color {
        if self.drawn_anew { self.card_hover } else { self.accent_soft }
    }

    /// What is written on the glass, in its tone's colours, also while it turns.
    fn toned(self, look: &Look, g: glass::IslandGlass) -> Self {
        let mut t = self;
        t.fg = g.fg();
        t.sec = g.fg_muted();
        t.ink = g.accent_text(look.accent);
        // A deep accent (a violet, a navy, black) is lost on the dark glass as
        // a soft fill: a button that is on would not look on. As deep as it is
        // there, and as dark as the glass is, its soft fill and edge go over to
        // the ink, which reads, and the edge grows (a sign of being on that
        // needs no hue): never all at once, through no cut.
        let deep = deep(look.accent) * g.tone.clamp(0.0, 1.0);
        let toward = |c: Color| glass::mix(Color { a: c.a, ..look.accent }, Color { a: c.a, ..t.ink }, deep);
        t.accent_soft = toward(t.accent_soft);
        if t.drawn_anew {
            return t;
        }
        t.accent_edge = Color { a: t.accent_edge.a + DEEP_EDGE * deep, ..toward(t.accent_edge) };
        t.quiet = t.sec;
        t
    }
}

/// What a word on the open island's glass is to have over anything, in the new
/// look: a little over [`palette::READS`], as its other inks.
const WORDS: f64 = 4.6;

/// Whether `c` is still seen as a colour, and not as the main ink.
fn has_hue(c: Color) -> bool {
    c.r.max(c.g).max(c.b) - c.r.min(c.g).min(c.b) >= 0.1
}

/// `p`, of the island's sheet, with its plates as strong as the main ink still
/// reads on them on one of its cards, which lightens the dark one a little
/// more; and, where what is chosen or held is then no stronger than what is
/// under the pointer and `drawn` has it so, the plates of a row under the
/// pointer and held: a third and two of what is chosen. There a button has half of the strongest at rest, and
/// three quarters under the pointer.
fn held_on_cards(p: Look, drawn: &palette::ControlColors) -> (Look, Option<[Color; 2]>) {
    type Held = (Look, Option<[Color; 2]>);
    thread_local! {
        /// The last one: it is asked for as the island is drawn.
        static LAST: std::cell::Cell<Option<(Look, palette::ControlColors, Held)>> = const { std::cell::Cell::new(None) };
    }
    if let Some((of, by, held)) = LAST.get() && of == p && by == *drawn {
        return held;
    }
    let held = hold_on_cards(p, drawn);
    LAST.set(Some((p, *drawn, held)));
    held
}

fn hold_on_cards(mut p: Look, drawn: &palette::ControlColors) -> (Look, Option<[Color; 2]>) {
    let card = glass::ENDS.map(|behind| palette::atop(p.sheet.card, palette::atop(p.card.bg, behind)));
    let fg = p.fg;
    let part = |c: Color, k: f32| Color { a: c.a * k, ..c };
    // `plate` over `under`, with `over` on it.
    let held = |plate: Color, under: Color, over: Color| {
        let reads = |c: Color| {
            card.iter().all(|g| palette::contrast(fg, palette::atop(over, palette::atop(c, palette::atop(under, *g)))) >= WORDS)
        };
        (0..64).map(|i| part(plate, 1.0 - i as f32 / 64.0)).find(|c| reads(*c)).unwrap_or(part(plate, 1.0 / 64.0))
    };
    let clear = Color::TRANSPARENT;
    let c = &mut p.control;
    for plate in [&mut c.top, &mut c.base, &mut c.fill, &mut c.fill_2, &mut c.hover, &mut c.pressed, &mut c.row_on, &mut c.row_on_hover, &mut c.row_on_pressed] {
        *plate = held(*plate, clear, clear);
    }
    // Of what `one` is drawn over `other`, less than half is left.
    let same = |one: fn(&palette::ControlColors) -> Color, other: fn(&palette::ControlColors) -> Color| {
        one(&*c).a - other(&*c).a < (one(drawn).a - other(drawn).a) / 2.0
    };
    // A row's plates are weaker than a button's: they are full for longer.
    let (rows, buttons) = (same(|c| c.row_on, |c| c.fill), same(|c| c.pressed, |c| c.hover));
    let most = c.row_on;
    let rows = rows.then(|| [part(most, 1.0 / 3.0), part(most, 2.0 / 3.0)]);
    if rows.is_some() {
        (c.row_on_hover, c.row_on_pressed) = (most, most);
        c.fill = part(most, 0.5);
    }
    if buttons {
        let most = c.pressed;
        (c.top, c.base, c.hover) = (part(most, 0.5), part(most, 0.5), part(most, 0.75));
    }
    // Their buttons take the pointer's veil. Where next to nothing would be
    // left of a red or a green plate, it is a plain button's, still seen as
    // one, and the colour is its symbol's.
    let plain = held(c.top, clear, c.fill);
    for soft in [&mut c.danger_soft, &mut c.success_soft] {
        let left = held(*soft, clear, c.fill);
        *soft = if left.a < soft.a / 2.0 { plain } else { left };
    }
    // The red and the green, on their buttons at rest and under the pointer
    // (held, they are as at rest); where only the main ink would read there,
    // they are the symbol's alone (`shell::button`).
    let reads_on = |ink: Color, soft: Color, veil: Color| {
        let under: Vec<Color> = card.iter().flat_map(|g| [*g, palette::atop(soft, *g), palette::atop(veil, palette::atop(soft, *g))]).collect();
        Some(palette::toward(ink, fg, &under, WORDS)).filter(|c| has_hue(*c)).unwrap_or(ink)
    };
    let (danger, success) = (reads_on(p.danger, c.danger_soft, c.fill), reads_on(p.success, c.success_soft, c.fill));
    // The track leaves its thumb what it takes to be seen.
    c.track = held(c.track, clear, part(c.thumb, 0.4));
    c.thumb = held(c.thumb, c.track, clear);
    (p.danger, p.success) = (danger, success);
    (p, rows)
}

#[derive(Clone, Copy)]
enum BtnKind {
    Normal,
    Active,
    Primary,
    Good,
    Danger,
}

/// The ink of the island's media and activity marks: the equalizer, the media
/// orb and the activity's logo, on the pill, its orbs and the island morphing
/// between them. The glass is no skin: on it, in either tone, they are the
/// user's accent as written on the glass (`Tokens::ink`), as everything the
/// island accents. Opaque, the obsidian skin and the dark frosted one keep the
/// skin's coral; the light frosted one has the accent.
pub(crate) fn media_ink(look: &Look, skin: IslandSkin, glass: Option<glass::IslandGlass>) -> Color {
    match glass {
        Some(g) => g.accent_text(look.accent),
        None if kit::nevoa() => palette::accent_text(look.accent, look.dark),
        None if skin == IslandSkin::Obsidian || look.dark => Color::from_rgb8(0xFF, 0x6B, 0x63),
        None => look.accent,
    }
}

fn drawn_here(bytes: &'static [u8]) -> svg::Handle {
    static CACHE: std::sync::LazyLock<std::sync::Mutex<HashMap<(usize, usize), svg::Handle>>> =
        std::sync::LazyLock::new(Default::default);
    let mut cache = CACHE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.entry((bytes.as_ptr() as usize, bytes.len())).or_insert_with(|| svg::Handle::from_memory(bytes)).clone()
}

fn inline_svg<'a>(bytes: &'static [u8], size: f32, color: Color) -> Element<'a, Msg> {
    svg(drawn_here(bytes))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

fn sub_card<'a>(t: Tokens, radius: f32, pad: impl Into<Padding>, content: Element<'a, Msg>) -> Element<'a, Msg> {
    if t.drawn_anew {
        return lume_ui::shell::sheet::card(t.p, |_| content).padding(pad).width(Length::Fill).view();
    }
    container(content)
        .padding(pad)
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(t.card_bg.into()),
            border: line(radius, t.edge),
            shadow: t.sh_card,
            ..Default::default()
        })))
        .into()
}

/// A line inside a plate's edge, where it has one (a clear one would eat a
/// pixel of the plate).
fn line(radius: f32, color: Color) -> Border {
    Border { radius: radius.into(), width: if color.a > 0.0 { 1.0 } else { 0.0 }, color }
}

/// The lengths of a focus session, in minutes.
const POMO_PRESETS: [u32; 3] = [5, 15, 25];

/// The Mirror tab's card: how tall it is, its camera's width, what is between
/// its buttons, and the two under the microphone's, each with its share of
/// the 178 px they have beside one another.
const MIRROR_H: f32 = 148.0;
const MIRROR_FRAME_W: f32 = 200.0;
const MIRROR_GAP: f32 = 6.0;
const MIRROR_SHARES: [u16; 2] = [81, 97];
const MIRROR_BUTTONS: [&str; 2] = ["Ring Light", "Camera Test"];
/// The least around a button's label, and between the text and the buttons.
const MIRROR_AIR: f32 = 8.0;

/// In `nevoa`, whether those two are beside one another, and how tall the card
/// is: with larger letters one goes under the other, and it takes what the
/// text, of three lines at most, and the buttons need.
fn mirror_room(scale: f32) -> (bool, f32) {
    let set = lume_ui::tokens::now();
    let c = &set.control;
    let letters = c.text_tight * scale;
    let line = |style: TextStyle| (style.token(set).line * scale).round();
    let mark = f32::from(c.icon) + c.gap;
    let fits = |((says, share), mark): ((&str, u16), f32)| {
        mark + ui_text::width(says, TextStyle::Control.font(), letters) + 2.0 * MIRROR_AIR <= f32::from(share)
    };
    // At the size they are drawn for they have their symbols too.
    let abreast = scale <= 1.0 || MIRROR_BUTTONS.into_iter().zip(MIRROR_SHARES).zip([mark, 0.0]).all(fits);
    let rows = if abreast { 2.0 } else { 3.0 };
    let text = line(TextStyle::Headline) + 4.0 + 3.0 * line(TextStyle::Subheadline);
    let need = text + MIRROR_AIR + rows * c.height + (rows - 1.0) * MIRROR_GAP;
    (abreast, MIRROR_H.max(need.ceil()))
}

/// A symbol of the shell's, or one drawn here.
#[derive(Clone, Copy)]
enum Mark {
    Symbol(&'static str),
    Drawn(&'static [u8]),
}

/// What a button of the island says.
struct Face {
    label: String,
    style: TextStyle,
    strong: bool,
    mark: Option<(Mark, f32)>,
    /// Between the mark and the label.
    gap: f32,
    /// It opens a list or goes round one: how large its two chevrons are.
    updown: Option<f32>,
    /// In the secondary ink.
    muted: bool,
    one_line: bool,
    /// As wide as its place, where the shell's own button is drawn.
    fill: bool,
    /// Two in a narrow column: the least inset.
    tight: bool,
}

impl Face {
    fn new(label: impl Into<String>, style: TextStyle) -> Self {
        Face { label: label.into(), style, strong: false, mark: None, gap: 6.0, updown: None, muted: false, one_line: false, fill: false, tight: false }
    }

    fn strong(self) -> Self {
        Face { strong: true, ..self }
    }

    fn mark(self, mark: Mark, size: f32, gap: f32) -> Self {
        Face { mark: Some((mark, size)), gap, ..self }
    }

    fn symbol(self, name: &'static str, size: f32, gap: f32) -> Self {
        self.mark(Mark::Symbol(name), size, gap)
    }

    /// The label and its symbol, in `ink` (without one, the button's) and
    /// `mark_ink`.
    fn drawn<'a>(self, ink: Option<Color>, mark_ink: Color, quiet: Color) -> Element<'a, Msg> {
        let mut label = ui_text::styled(self.label, self.style, self.strong);
        if self.one_line {
            label = label.wrapping(Wrapping::None);
        }
        let label: Element<'a, Msg> = match ink {
            Some(ink) => label.class(cosmic::style::Text::Color(ink)).into(),
            None => label.into(),
        };
        if self.mark.is_none() && self.updown.is_none() {
            return label;
        }
        let mut parts: Vec<Element<'a, Msg>> = Vec::with_capacity(3);
        match self.mark {
            Some((Mark::Symbol(name), size)) => parts.push(kit::icon(name, size, mark_ink)),
            Some((Mark::Drawn(svg), size)) => parts.push(inline_svg(svg, size, mark_ink)),
            None => {}
        }
        parts.push(label);
        if let Some(size) = self.updown {
            parts.push(inline_svg(CHEV_UD_SVG, size, quiet));
        }
        row(parts).spacing(self.gap).align_y(Alignment::Center).into()
    }

    /// The shell's own button that says it.
    fn button<'a>(self, t: Tokens, kind: BtnKind, small: bool, on_press: Msg) -> Element<'a, Msg> {
        use lume_ui::shell::button::{Kind, Size, button};
        let kind = match kind {
            BtnKind::Normal => Kind::Neutral,
            BtnKind::Active => Kind::Chosen,
            BtnKind::Primary => Kind::Primary,
            BtnKind::Good => Kind::Good,
            BtnKind::Danger => Kind::Stop,
        };
        let mark = match self.mark {
            Some((Mark::Symbol(name), _)) => Some(crate::symbols::get(name)),
            Some((Mark::Drawn(svg), _)) => Some(drawn_here(svg)),
            None if self.updown.is_some() => Some(drawn_here(CHEV_UD_SVG)),
            None => None,
        };
        // A number that goes round its list is no title.
        let strong = self.strong && self.updown.is_none();
        let size = match small {
            _ if self.tight => Size::Tight,
            true => Size::Small,
            false => Size::Normal,
        };
        let mut b = button(self.label, t.p.on_card()).kind(kind).size(size).on_press(on_press);
        if let Some(mark) = mark {
            b = b.icon(widget::icon::Handle::new(true, widget::icon::Data::Svg(mark)));
        }
        if strong {
            b = b.strong();
        }
        if self.fill || self.tight {
            b = b.width(Length::Fill);
        }
        b.view()
    }
}

fn lume_btn<'a>(t: Tokens, kind: BtnKind, small: bool, face: Face, on_press: Msg) -> Element<'a, Msg> {
    if t.drawn_anew {
        return face.button(t, kind, small, on_press);
    }
    let (bg, hover, edge, fg) = match kind {
        BtnKind::Normal => (t.ctl_bg, t.ctl_hover, t.edge, t.fg),
        BtnKind::Active => (t.accent_soft, t.accent_soft, t.accent_edge, t.ink),
        BtnKind::Primary => (t.accent, t.accent, Color::from_rgba(0.0, 0.0, 0.0, 0.08), palette::on_accent(t.accent)),
        BtnKind::Good => (t.good_soft, t.good_soft, t.good_edge, t.good),
        BtnKind::Danger => (t.red_soft, t.red_soft, t.red_edge, t.red),
    };
    let h = if small { 26.0 } else { 30.0 };
    let r = if small { 8.0 } else { CTL_RADIUS };
    let pad = if small { [0, 9] } else { [0, 11] };
    let ink = match kind {
        // The button's own, on the accent.
        BtnKind::Primary => None,
        _ if face.muted => Some(t.sec),
        _ => Some(fg),
    };

    let mk = move |c: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(c));
        s.border_radius = r.into();
        s.border_width = if edge.a > 0.0 { 1.0 } else { 0.0 };
        s.border_color = edge;
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };

    container(
        widget::button::custom(
            container(face.drawn(ink, fg, t.sec))
                .padding(pad)
                .height(h)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center),
        )
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| mk(bg)),
            disabled: Box::new(move |_| mk(bg)),
            hovered: Box::new(move |_, _| mk(hover)),
            pressed: Box::new(move |_, _| mk(hover)),
        })
        .on_press(on_press),
    )
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        border: Border { radius: r.into(), ..Default::default() },
        shadow: t.sh_btn,
        ..Default::default()
    })))
    .into()
}

/// With nothing playing: where the sound goes, Whisper and the Control Center.
/// In the new look, where a large letter leaves no room, the output's name
/// gives way.
fn quick<'a>(t: Tokens, sink: &str, voice_on: bool) -> Element<'a, Msg> {
    const GAP: f32 = 8.0;
    let (whisper, stop) = if voice_on { ("Stop Whisper", "stop_fill") } else { ("Whisper", "mic_fill") };
    let sink = Face::new(truncate_chars(sink, 16), TextStyle::Subheadline).symbol("headphones", 12.5, 6.0);
    let sink = lume_btn(t, BtnKind::Normal, false, sink, Msg::OpenSurface("sound"));
    let whisper = Face::new(whisper, TextStyle::Subheadline).symbol(stop, 12.0, 6.0);
    let whisper = lume_btn(t, if voice_on { BtnKind::Danger } else { BtnKind::Normal }, false, whisper, Msg::ToggleWhisper);
    let center = Face::new("Control Center", TextStyle::Subheadline).symbol("grid_view", 12.0, 6.0);
    let center = lume_btn(t, BtnKind::Normal, false, center, Msg::OpenSurface("cc"));
    let line = if t.drawn_anew {
        row![container(lume_ui::shell::fit::Line::new(GAP).word(sink).push(whisper)).width(Length::Fill), center]
    } else {
        row![sink, whisper, widget::Space::new().width(Length::Fill), center]
    };
    line.spacing(GAP).align_y(Alignment::Center).into()
}

fn transport_btn<'a>(t: Tokens, bytes: &'static [u8], size: f32, play: bool, on_press: Msg) -> Element<'a, Msg> {
    let c = &t.p.control;
    let (side, r, bg, [hover, held], edge, edge_h, fg, sh) = if play {
        let lit = if t.drawn_anew { [c.accent_hover, c.accent_pressed] } else { [t.play_bg; 2] };
        (42.0, 21.0, t.play_bg, lit, Color::TRANSPARENT, Color::TRANSPARENT, t.play_fg, t.sh_play)
    } else {
        (34.0, 17.0, Color::TRANSPARENT, [t.ctl_hover, t.ctl_pressed()], Color::TRANSPARENT, t.edge_soft, t.fg, Shadow::default())
    };
    let mk = move |c: Color, e: Color| {
        let mut s = widget::button::Style::new();
        s.background = (c.a > 0.0).then_some(Background::Color(c));
        s.border_radius = r.into();
        s.border_width = if e.a > 0.0 { 1.0 } else { 0.0 };
        s.border_color = e;
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    let button = widget::button::custom(
        container(inline_svg(bytes, size, fg))
            .width(side)
            .height(side)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center),
    )
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| mk(bg, edge)),
        disabled: Box::new(move |_| mk(bg, edge)),
        hovered: Box::new(move |_, _| mk(hover, edge_h)),
        pressed: Box::new(move |_, _| mk(held, edge_h)),
    })
    .on_press(on_press);
    container(button)
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        border: Border { radius: r.into(), ..Default::default() },
        shadow: sh,
        ..Default::default()
    })))
    .into()
}

fn dot<'a>(size: f32, color: Color) -> Element<'a, Msg> {
    container(widget::Space::new())
        .width(size)
        .height(size)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(color.into()),
            border: Border { radius: (size / 2.0).into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// What the capsule is painted with: the open island's colors, and what of
/// them follows the morph.
#[derive(Clone, Copy)]
struct Coat {
    bg: Color,
    edge: Color,
    shadow: Color,
    accent: Color,
    obsidian: bool,
    dark: bool,
    /// Tinted by what is playing.
    ambient: bool,
    /// There is something to show in the pill: it has the pill's shadow.
    live: bool,
    notch: bool,
    /// Liquid Glass (F73): its card over a lens of lume-comp's.
    glass: bool,
    /// Its glass's tone (0 light, 1 dark): the light of its edge.
    tone: f32,
    /// Its line is a physical pixel, and neutral whatever is playing.
    neutral: bool,
    /// The dormant handle it grows out of.
    handle: glass::Handle,
    /// The bar's pill's shadow, where it is the look's own.
    pill_shadow: Option<Shadow>,
}

impl Coat {
    /// The fill, the border and the shadow at `shape`, the island's content
    /// `open` opaque; `px` is a physical pixel, the glass's rim.
    fn at(&self, shape: &Shape, open: f32, px: f32) -> (Color, Border, Shadow) {
        let p = shape.p;
        let mix = |a: Color, b: Color, k: f32| {
            let of = |a: f32, b: f32| a + (b - a) * k;
            Color::from_rgba(of(a.r, b.r), of(a.g, b.g), of(a.b, b.b), of(a.a, b.a))
        };
        let mut edge = self.edge;
        if self.ambient && !self.neutral {
            edge = mix(edge, Color { a: if self.obsidian { 0.10 } else { 0.16 }, ..self.accent }, open);
        }
        let mut bg = self.bg;
        if self.ambient && self.obsidian {
            bg = Color::from_rgb(0.020 + 0.012 * open, 0.024, 0.035 + 0.002 * open);
        }
        let lined = self.glass || self.neutral;
        let mut width = if lined { px } else { 0.5 };
        if !self.live {
            // The dormant handle's own colors (`topbar.rs`), opaque, so the one
            // takes the other's place without a blink; the glass's card keeps
            // its own opacity once grown.
            let grown = if self.glass { bg } else { Color { a: 1.0, ..bg } };
            bg = mix(self.handle.fill, grown, p);
            edge = mix(self.handle.edge, edge, p);
            width = 0.75 + (width - 0.75) * p;
        }
        let (pill_alpha, pill_y, pill_blur) = match () {
            _ if !self.live => (0.0, 0.0, 0.0),
            _ if self.pill_shadow.is_some() => self.pill_shadow.map_or((0.0, 0.0, 0.0), |s| (s.color.a, s.offset.y, s.blur_radius)),
            _ if self.obsidian => (0.22, 0.5, 3.5),
            _ if self.dark => (0.18, 0.5, 3.5),
            _ => (0.12, 0.5, 3.5),
        };
        let shadow = Shadow {
            color: Color { a: pill_alpha + (self.shadow.a - pill_alpha) * p, ..self.shadow },
            offset: Vector::new(0.0, pill_y + (14.0 - pill_y) * p),
            blur_radius: pill_blur + (30.0 - pill_blur) * p,
        };
        let border = if self.notch {
            let radius = cosmic::iced::border::Radius {
                top_left: 0.0,
                top_right: 0.0,
                bottom_right: shape.r,
                bottom_left: shape.r,
            };
            // The glass notch has its rim, the opaque one none.
            Border { radius, width: if lined { width } else { 0.0 }, color: if lined { edge } else { Color::TRANSPARENT } }
        } else {
            Border { radius: shape.r.into(), width, color: edge }
        };
        (bg, border, shadow)
    }
}

/// The tallest the pill's content may be.
const PILL_CONTENT_H: f32 = 64.0;

/// The capsule: the open island and the bar's pill, one fading into the other
/// while it changes shape.
///
/// It is laid out once, as it is open and at rest; its shape ([`Morph`]) is
/// moved on here and only drawn, on the frames of the island's own window. So a
/// frame costs the drawing of this window, and no view is built again.
struct MorphClip<'a> {
    /// `[0]` the island, `[1]` the pill.
    children: [Element<'a, Msg>; 2],
    /// The open island's, and where its top is.
    width: f32,
    top: f32,
    coat: Coat,
    morph: &'a Cell<Morph>,
}

impl MorphClip<'_> {
    /// The capsule's bounds at `shape`, laid out at `open`.
    fn capsule(&self, open: Rectangle, shape: &Shape) -> Rectangle {
        Rectangle {
            x: open.center_x() + shape.dx - shape.w / 2.0,
            y: open.y + shape.y - self.top,
            width: shape.w,
            height: shape.h,
        }
    }
}

/// How wide the island's window is asked for (`Slot::size`).
fn asked_width() -> f32 {
    (WIDTH + 2.0 * super::bleed().0).ceil()
}

impl Widget<Msg, cosmic::Theme, cosmic::Renderer> for MorphClip<'_> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.children[0]), Tree::new(&self.children[1])]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.children);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.width), Length::Shrink)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, _limits: &layout::Limits) -> layout::Node {
        trace::mark("layout", format_args!(""));
        let open = layout::Limits::new(Size::new(self.width, 0.0), Size::new(self.width, MAX_HEIGHT));
        let island = self.children[0].as_widget_mut().layout(&mut tree.children[0], renderer, &open);
        let pill = layout::Limits::new(Size::ZERO, Size::new(self.width, PILL_CONTENT_H));
        let pill = self.children[1].as_widget_mut().layout(&mut tree.children[1], renderer, &pill);
        let size = Size::new(self.width, island.size().height.clamp(24.0, MAX_HEIGHT));
        layout::Node::with_children(size, vec![island, pill])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        if let Some(island) = layout.children().next() {
            self.children[0].as_widget_mut().operate(&mut tree.children[0], island, renderer, operation);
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
        shell: &mut Shell<'_, Msg>,
        viewport: &Rectangle,
    ) {
        let open = layout.bounds();
        let mut morph = self.morph.get();
        let frame = if let Event::Window(window::Event::RedrawRequested(now)) = event {
            // As the bar has it now or, when it lays none out, as wide as this
            // one, that says the same.
            let own = || layout.children().nth(1).map(|pill| pill.bounds().width).filter(|w| *w >= 40.0);
            let pill_w = glass::bar_pill_w().or_else(own).filter(|_| self.coat.live);
            if let Some(w) = pill_w {
                morph.back_to_width(w);
            }
            let pill_dx = glass::bar_pill_dx().filter(|_| self.coat.live).map(|dx| dx.clamp(-160.0, 160.0));
            if let Some(dx) = pill_dx {
                morph.back_to_place(dx);
            }
            let told = morph.advance(*now, open.height);
            self.morph.set(morph);
            if trace::on() {
                let shape = morph.shape(open.height);
                trace::mark(
                    "frame",
                    format_args!(
                        "{:.3} p={:.4} w={:.2} h={:.2} told={told:?} dt={:.6}",
                        trace::ms(*now),
                        shape.p,
                        shape.w,
                        shape.h,
                        morph.stepped()
                    ),
                );
                if matches!(told, Some(Told::Settled | Told::Collapsed)) || !morph.is_moving() {
                    trace::flush();
                }
            }
            if let Some(told) = told {
                if told == Told::Collapsed {
                    glass::collapsed();
                }
                shell.publish(Msg::Morph(told));
            }
            // While the bar's takes its place it is as wide as that is now. With
            // something else in it, or gone, the two are no longer the same, and
            // it is the bar's.
            if self.coat.glass && morph.is_closed() {
                let same = if self.coat.live { pill_w.is_none_or(|w| morph.stays_the_pill(w)) } else { morph.shape(open.height).h < 16.0 };
                if let Some(dx) = pill_dx.filter(|_| same) {
                    morph.stays_in_place(dx);
                }
                self.morph.set(morph);
                if !same {
                    glass::opened();
                }
            }
            // Back in the bar's pill, it stays on screen until the bar's has
            // taken its place.
            if morph.is_moving() || (self.coat.glass && morph.is_closed() && glass::island_frame(*now)) {
                shell.request_redraw();
            }
            true
        } else {
            if trace::on() && let Event::Window(e) = event {
                trace::mark("win", format_args!("{e:?}"));
            }
            false
        };
        let (pill_shown, island_shown) = morph.fades();
        if island_shown > 0.02
            && morph.is_open()
            && matches!(
                event,
                Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left | mouse::Button::Right))
            )
            && cursor.position().is_some_and(|at| !self.capsule(open, &morph.shape(open.height)).contains(at))
        {
            shell.publish(Msg::Close);
            shell.capture_event();
            return;
        }
        let mut kids = layout.children();
        let (island, pill) = (kids.next(), kids.next());
        if frame && pill_shown > 0.0 && let Some(pill) = pill {
            self.children[1]
                .as_widget_mut()
                .update(&mut tree.children[1], event, pill, cursor, renderer, clipboard, shell, viewport);
        }
        if (if frame { island_shown > 0.0 } else { island_shown > 0.02 }) && let Some(island) = island {
            let clip = open.intersection(viewport).unwrap_or(open);
            self.children[0]
                .as_widget_mut()
                .update(&mut tree.children[0], event, island, cursor, renderer, clipboard, shell, &clip);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let open = layout.bounds();
        match layout.children().next() {
            Some(island) if self.morph.get().fades().1 > 0.02 => {
                let clip = open.intersection(viewport).unwrap_or(open);
                self.children[0].as_widget().mouse_interaction(&tree.children[0], island, cursor, &clip, renderer)
            }
            _ => mouse::Interaction::default(),
        }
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
        let open = layout.bounds();
        let morph = self.morph.get();
        trace::mark("draw", format_args!(""));
        let shape = morph.shape(open.height);
        let (pill_shown, island_shown) = morph.fades();
        let bounds = self.capsule(open, &shape);
        // The nearer it is to the pill, the more on the bar's pixels.
        let off = glass::off_the_grid(asked_width(), viewport.width, style.scale_factor as f32) * (1.0 - shape.p.clamp(0.0, 1.0));
        let bounds = Rectangle { x: bounds.x + off, ..bounds };
        // What of the pill is still this window's, once back in it.
        let share = if self.coat.glass && morph.is_closed() { glass::island_share() } else { 1.0 };
        // On its way back it says what the bar's pill does, or nothing: for a
        // frame one of the two may not have heard yet of another song, and two
        // texts are not to be read one over the other. The same clock a second
        // behind is no other text: gone for a frame, it would blink.
        let said_w = layout.children().nth(1).map_or(0.0, |pill| pill.bounds().width);
        let another = !morph.is_open() && self.coat.live && glass::bar_pill_w().is_some_and(|w| (w - said_w).abs() > morph::ANOTHER);
        let pill_shown = if another { 0.0 } else { pill_shown * glass::ink_part_over(self.coat.bg.a, share) };
        if self.coat.glass {
            // This window is above the bar's: its lens would blur the bar's
            // pill under it, and two cards would be twice as opaque. This one
            // is drawn from the frame that tells it is seen, the bar's pill
            // goes after that (`Told::Seen`); back in the pill, the one fades
            // into the other (`glass::island_share`).
            if !morph.is_seen() || share <= 0.0 {
                return;
            }
            // The lens under the capsule, where it is on this frame, in the
            // window, which stays as large while it is open.
            if !morph.is_closed() || glass::island_has_lens() {
                glass::set_lens(glass::island_area(*viewport, open.y, self.coat.notch), bounds, shape.r, self.coat.notch);
            } else {
                glass::trade();
            }
        }
        let px = lume_ui::frame::physical_px(style.scale_factor as f32);
        let (bg, border, mut shadow) = self.coat.at(&shape, island_shown, px);
        let bg = glass::part_of(bg, share);
        let border = Border { color: glass::part_of(border.color, share), ..border };
        shadow.color = glass::part_of(shadow.color, share);
        let rest = renderer::Quad::default();
        renderer.fill_quad(
            // On its way its edges fall between pixels: snapped, each would
            // step on its own and the capsule tremble.
            renderer::Quad { bounds, border, shadow, snap: rest.snap && !morph.is_moving() },
            Background::Color(bg),
        );
        if self.coat.glass {
            let scale = style.scale_factor as f32;
            // Out of the dormant handle, which has none, it comes with the card.
            let grown = if self.coat.live { 1.0 } else { shape.p };
            glass::draw_edge(renderer, bounds, shape.r, self.coat.notch, self.coat.tone, scale, morph.is_moving(), grown * share);
        }
        let Some(clip) = bounds.intersection(viewport).filter(|c| c.width > 1.0 && c.height > 1.0) else { return };
        let mut kids = layout.children();
        let children = [(1, kids.nth(1), pill_shown), (0, layout.children().next(), island_shown)];
        renderer.with_layer(clip, |renderer| {
            for (n, child, opacity) in children {
                let Some(child) = child.filter(|_| opacity > 0.0) else { continue };
                let at = child.bounds();
                // The pill's content stays in the middle of the capsule, the
                // island's hangs from its top.
                let by = if n == 1 {
                    Vector::new(bounds.center_x() - at.center_x(), bounds.center_y() - at.center_y())
                } else {
                    Vector::new(bounds.center_x() - open.center_x(), bounds.y - open.y)
                };
                // The island's content may grow into place as it comes in
                // (`content_scale`, `content_rise` of tuning.toml).
                let (scale, rise) = if n == 0 { morph.content() } else { (1.0, 0.0) };
                let by = by + Vector::new(0.0, rise);
                renderer::Renderer::with_translation(renderer, by, |renderer| {
                    renderer::Renderer::with_opacity(renderer, opacity, |renderer| {
                        let seen = Rectangle { x: clip.x - by.x, y: clip.y - by.y, ..clip };
                        if (scale - 1.0).abs() < 0.001 {
                            self.children[n].as_widget().draw(&tree.children[n], renderer, theme, style, child, cursor, &seen);
                        } else {
                            // About the middle of its top edge, where it hangs from.
                            let (cx, cy) = (open.center_x(), open.y);
                            let about = Transformation::translate(cx, cy)
                                * Transformation::scale(scale)
                                * Transformation::translate(-cx, -cy);
                            renderer.with_transformation(about, |renderer| {
                                let seen = Rectangle { x: cx + (seen.x - cx) / scale, y: cy + (seen.y - cy) / scale, width: seen.width / scale, height: seen.height / scale };
                                self.children[n].as_widget().draw(&tree.children[n], renderer, theme, style, child, cursor, &seen);
                            });
                        }
                    });
                });
            }
        });
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Msg, cosmic::Theme, cosmic::Renderer>> {
        let island = layout.children().next().filter(|_| self.morph.get().fades().1 > 0.02)?;
        self.children[0].as_widget_mut().overlay(&mut tree.children[0], island, renderer, viewport, translation)
    }
}

/// What sits beside the pill: out of the island's way while it is open, drawn
/// with the island's shape, and along with the pill's edge when that slides
/// ([`glass::edges_off`]), on the bar's own frames.
pub(crate) struct Beside<'a, M> {
    content: Element<'a, M>,
    /// The island's, while it is there.
    morph: Option<&'a Cell<Morph>>,
    right: bool,
}

pub(crate) fn beside<'a, M: 'a>(content: impl Into<Element<'a, M>>, morph: Option<&'a Cell<Morph>>, right: bool) -> Element<'a, M> {
    Element::new(Beside { content: content.into(), morph, right })
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Beside<'_, M> {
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
        let morph = self.morph.map(Cell::get);
        if matches!(event, Event::Window(window::Event::RedrawRequested(_))) && morph.is_some_and(|m| m.is_moving()) {
            shell.request_redraw();
        }
        if morph.is_none_or(|m| m.beside() > 0.5) {
            self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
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
        let (left, right) = glass::edges_off();
        let by = Vector::new(if self.right { right } else { left }, 0.0);
        let seen = *viewport - by;
        let draw = |renderer: &mut cosmic::Renderer| {
            if by.x == 0.0 {
                self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
            } else {
                renderer::Renderer::with_translation(renderer, by, |renderer| {
                    self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, &seen);
                });
            }
        };
        let Some(morph) = self.morph.map(Cell::get) else {
            draw(renderer);
            return;
        };
        let opacity = morph.beside();
        if morph.is_moving() {
            trace::mark("bar-draw", format_args!(""));
        }
        if opacity > 0.005 {
            renderer::Renderer::with_opacity(renderer, opacity, draw);
        }
    }
}

/// Interactive minimal scrubber matching `.scrub-bar` in `docs/dynamic-island-lume.html`.
struct ScrubBar {
    frac: f32,
    can_seek: bool,
    track: Color,
    fill: Color,
    /// How tall it is with the pointer elsewhere.
    rest: f32,
}

#[derive(Default)]
struct ScrubState {
    dragging: bool,
    hovered: bool,
}

impl Widget<Msg, cosmic::Theme, cosmic::Renderer> for ScrubBar {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<ScrubState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(ScrubState::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(14.0))
    }

    fn layout(&mut self, _: &mut Tree, _: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(Size::new(limits.max().width, 14.0))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &cosmic::Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Msg>,
        _: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<ScrubState>();
        let bounds = layout.bounds();
        match event {
            Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let over = bounds.contains(*position);
                if state.hovered != over {
                    state.hovered = over;
                    shell.request_redraw();
                }
                if state.dragging && self.can_seek && bounds.width > 1.0 {
                    let f = ((position.x - bounds.x) / bounds.width).clamp(0.0, 1.0);
                    shell.publish(Msg::MediaSeek(f));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if self.can_seek && let Some(pos) = cursor.position_in(bounds) && bounds.width > 1.0 {
                    state.dragging = true;
                    let f = (pos.x / bounds.width).clamp(0.0, 1.0);
                    shell.publish(Msg::MediaSeek(f));
                    shell.capture_event();
                }
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if state.dragging {
                    state.dragging = false;
                    shell.capture_event();
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _: &Rectangle,
        _: &cosmic::Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<ScrubState>();
        if self.can_seek && (state.dragging || cursor.is_over(layout.bounds())) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::default()
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _: &cosmic::Theme,
        _: &renderer::Style,
        layout: Layout<'_>,
        _: mouse::Cursor,
        _: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<ScrubState>();
        let b = layout.bounds();
        let hot = self.can_seek && (state.hovered || state.dragging);
        let h = if hot { 6.0 } else { self.rest };
        let y = b.y + (b.height - h) / 2.0;
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle::new(cosmic::iced::Point::new(b.x, y), Size::new(b.width, h)),
                border: Border { radius: (h / 2.0).into(), ..Default::default() },
                ..Default::default()
            },
            Background::Color(self.track),
        );
        let fw = (b.width * self.frac.clamp(0.0, 1.0)).max(if self.frac > 0.001 { h } else { 0.0 });
        if fw > 0.0 {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle::new(cosmic::iced::Point::new(b.x, y), Size::new(fw, h)),
                    border: Border { radius: (h / 2.0).into(), ..Default::default() },
                    ..Default::default()
                },
                Background::Color(self.fill),
            );
        }
        if self.can_seek {
            let knob = if hot { 10.0 } else { 8.0 };
            let kx = (b.x + fw - knob / 2.0).clamp(b.x, (b.x + b.width - knob).max(b.x));
            let ky = b.y + (b.height - knob) / 2.0;
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle::new(cosmic::iced::Point::new(kx, ky), Size::new(knob, knob)),
                    border: Border { radius: (knob / 2.0).into(), ..Default::default() },
                    ..Default::default()
                },
                Background::Color(self.fill),
            );
        }
    }
}

impl Island {
    /// The bar's pill as it is drawn there, for the capsule to leave from and
    /// come back to.
    pub(crate) fn compact_preview<'a>(&self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let obsidian = shared.config.island_skin == IslandSkin::Obsidian;
        let dark = obsidian || shared.look.dark;
        let fg = if dark {
            Color::WHITE
        } else {
            Color::from_rgb(0.071, 0.082, 0.110)
        };
        let fg_muted = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.62)
        } else {
            Color::from_rgba(0.071, 0.082, 0.110, 0.62)
        };
        let red = if dark {
            Color::from_rgb(1.0, 0.271, 0.227)
        } else {
            Color::from_rgb(0.898, 0.224, 0.208)
        };
        // On the island's Liquid Glass (F73), in the colors of its tone.
        let glass = glass::IslandGlass::now(shared.config.island_glass, glass::ISLAND_LENS, shared.look.dark);
        let (dark, fg, fg_muted) = match glass {
            Some(g) => (g.dark(), g.fg(), g.fg_muted()),
            None if kit::nevoa() => {
                let t = Tokens::of(&shared.look, shared.config.island_skin, None);
                (t.dark, t.fg, t.sec)
            }
            None => (dark, fg, fg_muted),
        };
        let red = if kit::nevoa() {
            shared.look.mark.recording
        } else if glass.is_some() {
            if dark { Color::from_rgb(1.0, 0.271, 0.227) } else { Color::from_rgb(0.898, 0.224, 0.208) }
        } else {
            red
        };

        // What the bar says, as it says it: the two are the same pill.
        let held = self.held(shared);
        let has = held.has();
        let inks = said::Inks::of(&shared.look, media_ink(&shared.look, shared.config.island_skin, glass), glass, dark, fg, fg_muted, red);
        let how = said::How { compact: shared.config.island_style == IslandStyle::Compact, animated: shared.animations };
        let inner: Element<'a, Msg> = if let Some(says) = has.said() {
            said::drawn(says, inks, how)
        } else if self.opened_from_idle_hover && self.morph.get().is_open() {
            ui_text::emphasized("Open Hub", TextStyle::Subheadline)
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(if glass.is_some() || kit::nevoa() { fg } else { Color::from_rgba(1.0, 1.0, 1.0, 0.94) }))
                .into()
        } else {
            widget::Space::new().width(0).height(0).into()
        };

        let (pad_l, pad_r) = said::pads(shared.config.island_style);
        container(inner)
            .padding(Padding { top: 0.0, right: pad_r, bottom: 0.0, left: pad_l })
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
    }

    fn header<'a>(&self, shared: &Shared<'a>, t: Tokens) -> Element<'a, Msg> {
        let active_tab = self.effective_tab(shared);
        let m = shared.config.island_modules;
        let mut tabs: Vec<(Tab, &'static str, bool, Option<String>)> = Vec::with_capacity(4);
        if m.media {
            tabs.push((Tab::Live, "Now Playing", false, self.activity.as_ref().map(|_| "1".to_string())));
        }
        if m.shelf {
            tabs.push((Tab::Shelf, "Shelf", false, (!self.shelf.is_empty()).then(|| self.shelf.len().to_string())));
        }
        if m.focus {
            tabs.push((Tab::Focus, "Focus", self.pomo_running, None));
        }
        if m.mirror {
            tabs.push((Tab::Mirror, "Mirror", false, None));
        }

        let tab_items: Vec<Element<'a, Msg>> = tabs
            .into_iter()
            .map(|(tab, name, show_dot, badge)| {
                let active = active_tab == tab;
                let ink = if active { t.fg } else { t.tab_ink() };
                let bg = if active {
                    if t.drawn_anew {
                        t.row_on()[0]
                    } else if t.obsidian {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.16 * t.fg.a)
                    } else {
                        t.card_bg
                    }
                } else {
                    Color::TRANSPARENT
                };
                let tab_edge = if active && !t.obsidian { t.edge } else { Color::TRANSPARENT };
                let mut parts: Vec<Element<'a, Msg>> = Vec::new();
                if show_dot {
                    parts.push(dot(6.0, t.p.mark.focus));
                }
                parts.push(
                    ui_text::styled(name, TextStyle::Callout, active)
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(ink))
                        .into(),
                );
                if let Some(b) = badge.as_ref().filter(|_| t.drawn_anew) {
                    // With no plate of its own, on the tab's: in its ink.
                    parts.push(ui_text::emphasized(b.clone(), TextStyle::Footnote).wrapping(Wrapping::None).class(cosmic::style::Text::Color(ink)).into());
                } else if let Some(b) = badge {
                    let b_bg = t.accent_soft;
                    let b_fg = t.ink;
                    parts.push(
                        container(
                            ui_text::emphasized(b, TextStyle::Footnote)
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(b_fg)),
                        )
                        .padding([0, 5])
                        .height(15)
                        .align_y(Alignment::Center)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            background: Some(b_bg.into()),
                            border: Border { radius: 8.0.into(), ..Default::default() },
                            ..Default::default()
                        })))
                        .into(),
                    );
                }
                let [_, on_hover, on_pressed] = t.row_on();
                let mk = move |is_hover: bool, held: bool| {
                    let mut s = widget::button::Style::new();
                    s.border_radius = 999.0.into();
                    s.border_width = if tab_edge.a > 0.0 { 1.0 } else { 0.0 };
                    s.border_color = tab_edge;
                    s.background = if active && is_hover && t.drawn_anew {
                        Some(Background::Color(if held { on_pressed } else { on_hover }))
                    } else if bg.a > 0.0 {
                        Some(Background::Color(bg))
                    } else if is_hover && !active {
                        Some(Background::Color(match t.drawn_anew {
                            true if held => t.veil_pressed,
                            true => t.veil_hover,
                            false => t.well,
                        }))
                    } else {
                        None
                    };
                    s.text_color = Some(if active || is_hover { t.fg } else { t.sec });
                    s
                };
                let button = widget::button::custom(
                    container(row(parts).spacing(5).align_y(Alignment::Center))
                        .height(26)
                        .padding([0, 11])
                        .align_y(Alignment::Center),
                )
                .padding(0)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| mk(false, false)),
                    disabled: Box::new(move |_| mk(false, false)),
                    hovered: Box::new(move |_, _| mk(true, false)),
                    pressed: Box::new(move |_, _| mk(true, true)),
                })
                .on_press(Msg::SelectTab(tab));
                button.into()
            })
            .collect();

        let tabs_track = container(row(tab_items).spacing(2).align_y(Alignment::Center))
            .padding(3)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(t.well.into()),
                border: line(999.0, t.edge_soft),
                ..Default::default()
            })));

        let collapse_btn = {
            let mk = move |c: Color, fg: Color| {
                let mut s = widget::button::Style::new();
                s.background = Some(Background::Color(c));
                s.border_radius = 14.0.into();
                s.border_width = 0.0;
                s.icon_color = Some(fg);
                s
            };
            widget::button::custom(
                container(kit::icon("chevron_up", 12.0, t.sec))
                    .width(28)
                    .height(28)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center),
            )
            .padding(0)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| mk(t.well, t.sec)),
                disabled: Box::new(move |_| mk(t.well, t.sec)),
                hovered: Box::new(move |_, _| mk(t.ctl_hover, t.fg)),
                pressed: Box::new(move |_, _| mk(t.ctl_pressed(), t.fg)),
            })
            .on_press(Msg::Close)
        };

        container(
            row![
                tabs_track,
                widget::Space::new().width(Length::Fill),
                collapse_btn,
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .width(Length::Fill),
        )
        .padding(Padding { top: 12.0, right: 14.0, bottom: 2.0, left: 14.0 })
        .width(Length::Fill)
        .into()
    }

    fn live_tab<'a>(&'a self, shared: &Shared<'a>, t: Tokens) -> Element<'a, Msg> {
        let mut blocks: Vec<Element<'a, Msg>> = Vec::new();

        // Media card (MPRIS) or calm desktop idle card.
        if let Some(p) = shared.media.current() {
            let title = if p.title.trim().is_empty() {
                p.identity.trim().to_string()
            } else {
                p.title.trim().to_string()
            };
            let artist = if !p.artist.trim().is_empty() {
                p.artist.trim().to_string()
            } else if !p.identity.trim().is_empty() {
                p.identity.trim().to_string()
            } else {
                "Media".to_string()
            };
            let source_label = if p.identity.trim().is_empty() {
                "MPRIS".to_string()
            } else {
                format!("{} · MPRIS", truncate_chars(p.identity.trim(), 18))
            };

            let art_el: Element<'a, Msg> = match self.art_cache.get(&p.art_url).and_then(|o| o.as_ref()) {
                Some(path) => container(
                    image(image::Handle::from_path(path))
                        .width(54)
                        .height(54)
                        .content_fit(ContentFit::Cover)
                        .border_radius([11.0; 4])
                        .opacity(t.fg.a),
                )
                .width(54)
                .height(54)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    border: line(11.0, t.edge),
                    ..Default::default()
                })))
                .into(),
                None => {
                    let art_bg = if t.dark {
                        Color::from_rgba(0.145, 0.176, 0.239, t.fg.a)
                    } else {
                        Color::from_rgba(0.059, 0.090, 0.165, 0.09 * t.fg.a)
                    };
                    container(kit::icon("music_note", 22.0, t.fg))
                        .width(54)
                        .height(54)
                        .align_x(Alignment::Center)
                        .align_y(Alignment::Center)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            background: Some(art_bg.into()),
                            border: line(11.0, t.edge),
                            ..Default::default()
                        })))
                        .into()
                }
            };

            let playing = if p.playing { t.good } else { t.ter };
            let source_chip: Element<'a, Msg> = if t.drawn_anew {
                label(source_label, LabelKind::Neutral, t.p.on_card()).icon(dot(6.0, playing)).view()
            } else {
                container(
                    row![
                        dot(6.0, playing),
                        ui_text::footnote(source_label)
                            .wrapping(Wrapping::None)
                            .class(cosmic::style::Text::Color(t.sec)),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center),
                )
                .padding([2, 7])
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(t.ctl_bg.into()),
                    border: line(6.0, t.divider),
                    ..Default::default()
                })))
                .into()
            };

            // Its veil the popups' over their bubbles in glass (Tokens::veil_hover),
            // faded in and out by the veil itself, its corners the cover's (11)
            // and the room around it (4), close to the card's 16.
            let info = row![
                art_el,
                column![
                    ui_text::emphasized(truncate_chars(&title, 34), TextStyle::Title3)
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(t.fg)),
                    ui_text::callout(truncate_chars(&artist, 40))
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(t.sec)),
                    source_chip,
                ]
                .spacing(3)
                .width(Length::Fill),
            ]
            .spacing(12)
            .align_y(Alignment::Center);
            let clickable_info = mouse_area(
                crate::hover::veil(
                    container(info)
                        .padding(Padding { top: 4.0, right: 6.0, bottom: 4.0, left: 4.0 })
                        .width(Length::Fill),
                    t.veil_hover,
                    HEADER_RADIUS,
                )
                .pressed(t.veil_pressed),
            )
            .interaction(mouse::Interaction::Pointer)
            .on_press(Msg::MediaFocusSource);

            let mut top_items: Vec<Element<'a, Msg>> = vec![clickable_info.into()];
            let n_players = shared.media.players.len();
            if n_players > 1 {
                let idx = shared.media.active.unwrap_or(0) + 1;
                top_items.push(lume_btn(
                    t,
                    BtnKind::Normal,
                    true,
                    Face { updown: Some(9.5), gap: 4.0, one_line: true, ..Face::new(format!("{idx}/{n_players}"), TextStyle::Footnote).strong() },
                    Msg::MediaCyclePlayer,
                ));
            }
            let top = row(top_items)
                .spacing(12)
                .align_y(Alignment::Center);

            // Scrub bar + timestamps
            let pos_us = p.position_now();
            let dur_us = p.length_us;
            let frac = if dur_us > 0 {
                (pos_us as f64 / dur_us as f64).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let pos_s = (pos_us / 1_000_000).max(0) as u32;
            let rem_s = ((dur_us - pos_us) / 1_000_000).max(0) as u32;
            let scrub = row![
                said::figures(fmt_mmss(pos_s), TextStyle::Footnote, false)
                    .class(cosmic::style::Text::Color(t.ter)),
                Element::new(ScrubBar {
                    frac,
                    can_seek: p.can_seek && dur_us > 0,
                    track: t.track,
                    fill: t.fill,
                    rest: if t.drawn_anew { 5.0 } else { 4.0 },
                }),
                said::figures(
                    if dur_us > 0 { format!("-{}", fmt_mmss(rem_s)) } else { "--:--".to_string() },
                    TextStyle::Footnote,
                    false,
                )
                .class(cosmic::style::Text::Color(t.ter)),
            ]
            .spacing(9)
            .align_y(Alignment::Center);

            // PipeWire output selector button
            let cur_sink_label = shared
                .audio
                .sinks
                .iter()
                .find(|s| s.name == shared.audio.default)
                .map(|s| friendly_sink_name(&s.description))
                .unwrap_or_else(|| "Audio Out".to_string());

            let out_btn = lume_btn(
                t,
                if self.out_menu_open { BtnKind::Active } else { BtnKind::Normal },
                false,
                Face {
                    updown: Some(10.0),
                    one_line: true,
                    ..Face::new(truncate_chars(&cur_sink_label, 14), TextStyle::Subheadline).symbol("headphones", 13.0, 6.0)
                },
                Msg::ToggleOutputMenu,
            );

            let transport = row![
                transport_btn(t, PREV_SVG, 18.0, false, Msg::MediaPrev),
                transport_btn(t, if p.playing { PAUSE_SVG } else { PLAY_SVG }, 15.0, true, Msg::MediaPlayPause),
                transport_btn(t, NEXT_SVG, 18.0, false, Msg::MediaNext),
            ]
            .spacing(6)
            .align_y(Alignment::Center);

            let voice_on = shared.sys.voice.is_some() || shared.sys.transcribing;
            let whisper_btn = lume_btn(
                t,
                if voice_on { BtnKind::Danger } else { BtnKind::Normal },
                false,
                Face::new(if voice_on { "Stop" } else { "Whisper" }, TextStyle::Subheadline)
                    .symbol(if voice_on { "stop_fill" } else { "mic_fill" }, 12.0, 6.0),
                Msg::ToggleWhisper,
            );

            let ctrl_row = row![
                out_btn,
                widget::Space::new().width(Length::Fill),
                transport,
                widget::Space::new().width(Length::Fill),
                whisper_btn,
            ]
            .align_y(Alignment::Center)
            .width(Length::Fill);

            let mut card_col: Vec<Element<'a, Msg>> = vec![top.into(), scrub.into(), ctrl_row.into()];

            // Inline PipeWire Audio Output dropdown list when opened.
            if self.out_menu_open && !shared.audio.sinks.is_empty() {
                let mut opts: Vec<Element<'a, Msg>> = Vec::new();
                for sink in shared.audio.sinks.iter().take(5) {
                    let selected = sink.name == shared.audio.default;
                    let label = friendly_sink_name(&sink.description);
                    let row_el = row![
                        container(if selected {
                            kit::icon("checkmark_alt", 11.5, t.mark_on(t.row_on()[2]))
                        } else {
                            widget::Space::new().width(11.5).height(11.5).into()
                        })
                        .width(14)
                        .align_x(Alignment::Center),
                        ui_text::styled(truncate_chars(&label, 38), TextStyle::Callout, selected)
                            .wrapping(Wrapping::None)
                            .class(cosmic::style::Text::Color(if selected && !t.drawn_anew { t.ink } else { t.fg })),
                        widget::Space::new().width(Length::Fill),
                        ui_text::footnote(if selected { "Active" } else { "" })
                            .class(cosmic::style::Text::Color(if t.drawn_anew { t.fg } else { t.sec })),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center);

                    let [on, on_hover, on_pressed] = t.row_on();
                    let mk = move |is_hover: bool, held: bool| {
                        let mut s = widget::button::Style::new();
                        s.border_radius = t.corners.row.into();
                        s.background = if t.drawn_anew {
                            match (selected, is_hover, held) {
                                (true, _, true) => Some(on_pressed),
                                (true, true, _) => Some(on_hover),
                                (true, ..) => Some(on),
                                (_, _, true) => Some(t.veil_pressed),
                                (_, true, _) => Some(t.veil_hover),
                                _ => None,
                            }
                            .map(Background::Color)
                        } else if is_hover {
                            Some(Background::Color(t.ctl_hover))
                        } else if selected {
                            Some(Background::Color(t.accent_soft))
                        } else {
                            None
                        };
                        s
                    };
                    opts.push(
                        widget::button::custom(container(row_el).padding([5, 8]).width(Length::Fill))
                            .width(Length::Fill)
                            .padding(0)
                            .class(cosmic::style::Button::Custom {
                                active: Box::new(move |_, _| mk(false, false)),
                                disabled: Box::new(move |_| mk(false, false)),
                                hovered: Box::new(move |_, _| mk(true, false)),
                                pressed: Box::new(move |_, _| mk(true, true)),
                            })
                            .on_press(Msg::SelectSink(sink.name.clone()))
                            .into(),
                    );
                }
                card_col.push(
                    container(column(opts).spacing(2))
                        .padding(5)
                        .width(Length::Fill)
                        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                            // Its rows have plates of their own.
                            background: (!t.drawn_anew).then_some(t.ctl_bg.into()),
                            border: line(t.corners.inner, if t.drawn_anew { t.p.sheet.line } else { t.edge }),
                            ..Default::default()
                        })))
                        .into(),
                );
            }

            blocks.push(sub_card(t, CARD_RADIUS, 12, column(card_col).spacing(10).into()));
        } else {
            // Calm idle session summary when no MPRIS media is running.
            let app_name = focused_app_label(shared);
            let wifi_txt = if shared.net.wifi_connected && !shared.net.ssid.is_empty() {
                truncate_chars(&shared.net.ssid, 16)
            } else if shared.net.wifi_enabled {
                "Not connected".to_string()
            } else {
                "Wi-Fi Off".to_string()
            };
            let unread = shared.notifications.list.len();
            let notif_txt = if shared.notifications.dnd {
                "DND On".to_string()
            } else if unread == 0 {
                "No alerts".to_string()
            } else {
                format!("{unread} unread")
            };

            let voice_on = shared.sys.voice.is_some() || shared.sys.transcribing;
            let cur_sink_label = shared
                .audio
                .sinks
                .iter()
                .find(|s| s.name == shared.audio.default)
                .map(|s| friendly_sink_name(&s.description))
                .unwrap_or_else(|| "Audio Out".to_string());

            let summary = column![
                row![
                    column![
                        ui_text::footnote("FOCUSED APP").class(cosmic::style::Text::Color(t.ter)),
                        ui_text::headline(app_name).class(cosmic::style::Text::Color(t.fg)),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    column![
                        ui_text::footnote("NETWORK").class(cosmic::style::Text::Color(t.ter)),
                        ui_text::headline(wifi_txt).class(cosmic::style::Text::Color(t.fg)),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                    column![
                        ui_text::footnote("NOTIFICATIONS").class(cosmic::style::Text::Color(t.ter)),
                        ui_text::headline(notif_txt).class(cosmic::style::Text::Color(t.fg)),
                    ]
                    .spacing(2)
                    .width(Length::Fill),
                ]
                .spacing(10),
                quick(t, &cur_sink_label, voice_on),
            ]
            .spacing(12);
            blocks.push(sub_card(t, CARD_RADIUS, 12, summary.into()));
        }

        // External Live Activity strip via IPC (`lume-bar msg island activity ...`).
        if let Some(act) = &self.activity {
            let ico_well = container(svg(glyphs::lume_logo(t.mark_on(t.mark_well()))).width(14).height(14))
                .width(30)
                .height(30)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(t.mark_well().into()),
                    border: line(8.0, t.accent_edge),
                    ..Default::default()
                })));

            let mut right_acts: Vec<Element<'a, Msg>> = Vec::new();
            if !act.badge.is_empty() && t.drawn_anew {
                right_acts.push(label(truncate_chars(&act.badge, 12), LabelKind::Neutral, t.p.on_card()).view());
            } else if !act.badge.is_empty() {
                right_acts.push(
                    container(
                        ui_text::emphasized(truncate_chars(&act.badge, 12), TextStyle::Footnote)
                            .class(cosmic::style::Text::Color(t.ink)),
                    )
                    .padding([3, 7])
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(t.accent_soft.into()),
                        border: line(6.0, t.accent_edge),
                        ..Default::default()
                    })))
                    .into(),
                );
            }
            right_acts.push(lume_btn(
                t,
                BtnKind::Normal,
                true,
                Face::new("Dismiss", TextStyle::Subheadline),
                Msg::ClearActivity,
            ));

            let strip = row![
                ico_well,
                column![
                    ui_text::emphasized(truncate_chars(&act.title, 34), TextStyle::Callout)
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(t.fg)),
                    ui_text::subheadline(truncate_chars(&act.subtitle, 44))
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(t.sec)),
                ]
                .spacing(1)
                .width(Length::Fill),
                row(right_acts).spacing(6).align_y(Alignment::Center),
            ]
            .spacing(10)
            .align_y(Alignment::Center);

            blocks.push(sub_card(t, CARD_RADIUS, [10, 12], strip.into()));
        }

        // Screen Recording banner
        if let Some(since) = shared.sys.screenrec {
            let ico_well = container(inline_svg(VIDEO_SVG, 14.0, t.red))
                .width(30)
                .height(30)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(t.red_soft.into()),
                    border: line(8.0, t.red_edge),
                    ..Default::default()
                })));
            let strip = row![
                ico_well,
                column![
                    ui_text::emphasized("Screen Recording", TextStyle::Callout)
                        .class(cosmic::style::Text::Color(t.fg)),
                    said::figures(format!("{} · Active capture", format_elapsed(since)), TextStyle::Subheadline, false)
                        .class(cosmic::style::Text::Color(t.sec)),
                ]
                .spacing(1)
                .width(Length::Fill),
                lume_btn(
                    t,
                    BtnKind::Danger,
                    true,
                    Face::new("Stop", TextStyle::Subheadline).strong().symbol("stop_fill", 10.0, 5.0),
                    Msg::StopScreenRec,
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center);
            blocks.push(sub_card(t, CARD_RADIUS, [10, 12], strip.into()));
        } else if shared.sys.voice.is_some() || shared.sys.transcribing {
            let sub = if let Some(since) = shared.sys.voice {
                format!("Recording · {}", format_elapsed(since))
            } else {
                "Transcribing audio…".to_string()
            };
            let ico_well = container(kit::icon("mic_fill", 14.0, t.red))
                .width(30)
                .height(30)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(t.red_soft.into()),
                    border: line(8.0, t.red_edge),
                    ..Default::default()
                })));
            let strip = row![
                ico_well,
                column![
                    ui_text::emphasized("Whisper Voice Dictation", TextStyle::Callout)
                        .class(cosmic::style::Text::Color(t.fg)),
                    ui_text::subheadline(sub).class(cosmic::style::Text::Color(t.sec)),
                ]
                .spacing(1)
                .width(Length::Fill),
                lume_btn(
                    t,
                    BtnKind::Danger,
                    true,
                    Face::new("Stop", TextStyle::Subheadline).strong().symbol("stop_fill", 10.0, 5.0),
                    Msg::StopVoice,
                ),
            ]
            .spacing(10)
            .align_y(Alignment::Center);
            blocks.push(sub_card(t, CARD_RADIUS, [10, 12], strip.into()));
        }

        // Live Focus Timer companion strip when Pomodoro is running alongside Now Playing.
        if self.pomo_running {
            let focus_strip = row![
                dot(7.0, t.p.mark.focus),
                ui_text::emphasized("Focus Timer", TextStyle::Subheadline)
                    .class(cosmic::style::Text::Color(t.fg)),
                said::figures(format!("· {}", fmt_mmss(self.pomo_secs)), TextStyle::Subheadline, false)
                    .class(cosmic::style::Text::Color(t.sec)),
                widget::Space::new().width(Length::Fill),
                lume_btn(
                    t,
                    BtnKind::Normal,
                    true,
                    Face::new("Open", TextStyle::Footnote),
                    Msg::SelectTab(Tab::Focus),
                ),
            ]
            .spacing(7)
            .align_y(Alignment::Center);
            blocks.push(sub_card(t, CARD_RADIUS, [8, 11], focus_strip.into()));
        }

        column(blocks).spacing(10).width(Length::Fill).into()
    }

    fn shelf_tab<'a>(&'a self, t: Tokens) -> Element<'a, Msg> {
        let mut shelf_header_right: Vec<Element<'a, Msg>> = vec![lume_btn(
            t,
            BtnKind::Normal,
            true,
            Face::new("From Clipboard", TextStyle::Subheadline).symbol("plus", 10.5, 4.0),
            Msg::ShelfAddFromClipboard,
        )];
        if !self.shelf.is_empty() {
            shelf_header_right.push(lume_btn(
                t,
                BtnKind::Normal,
                true,
                Face { muted: true, ..Face::new("Clear", TextStyle::Subheadline) },
                Msg::ShelfClear,
            ));
        }

        let shelf_title = ui_text::emphasized("FILE SHELF · PARK FILES ACROSS WORKSPACES", TextStyle::Footnote)
            .class(cosmic::style::Text::Color(t.ter));
        let shelf_buttons = row(shelf_header_right).spacing(5).align_y(Alignment::Center);
        let shelf_head = if t.drawn_anew {
            // Larger letters shorten the title, not the buttons.
            let one_line = Ellipsize::End(EllipsizeHeightLimit::Lines(1));
            row![shelf_title.wrapping(Wrapping::None).ellipsize(one_line).width(Length::Fill), shelf_buttons].spacing(5)
        } else {
            row![shelf_title, widget::Space::new().width(Length::Fill), shelf_buttons]
        }
        .align_y(Alignment::Center);

        let shelf_body: Element<'a, Msg> = if self.shelf.is_empty() {
            container(
                column![
                    ui_text::callout("No parked files yet").class(cosmic::style::Text::Color(t.sec)),
                    ui_text::subheadline("Copy a file path and click + From Clipboard, or use lume-bar msg island shelf-add <path>")
                        .class(cosmic::style::Text::Color(t.ter)),
                ]
                .spacing(4)
                .align_x(Alignment::Center),
            )
            .padding([16, 12])
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .into()
        } else {
            let mut rows_el: Vec<Element<'a, Msg>> = Vec::new();
            for chunk in self.shelf.iter().take(6).collect::<Vec<_>>().chunks(3) {
                let mut r: Vec<Element<'a, Msg>> = Vec::new();
                for item in chunk {
                    let ext_badge = container(
                        ui_text::emphasized(&item.ext, TextStyle::Footnote)
                            .class(cosmic::style::Text::Color(t.fg)),
                    )
                    .width(28)
                    .height(28)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(t.card_hover.into()),
                        border: line(7.5, t.divider),
                        ..Default::default()
                    })));

                    let rm_btn = mouse_area(
                        container(kit::icon("xmark", 9.0, t.ter))
                            .width(18)
                            .height(18)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                    )
                    .interaction(mouse::Interaction::Pointer)
                    .on_press(Msg::ShelfRemove(item.path.clone()));

                    let mini_btn = |name: &'static str, msg: Msg| -> Element<'a, Msg> {
                        if t.drawn_anew {
                            use lume_ui::shell::button::{Size, button};
                            return button(name, t.parked.buttons(t.p)).size(Size::Tiny).width(Length::Fill).on_press(msg).view();
                        }
                        let mk = move |is_hover: bool| {
                            let mut s = widget::button::Style::new();
                            s.border_radius = 6.0.into();
                            s.border_width = 1.0;
                            s.border_color = if is_hover { Color::TRANSPARENT } else { t.divider };
                            s.background = Some(Background::Color(if is_hover { t.accent } else { t.card_bg }));
                            s.text_color = Some(if is_hover { palette::on_accent(t.accent) } else { t.fg });
                            s
                        };
                        widget::button::custom(
                            container(
                                // No color of its own: it is the button's, on_accent on
                                // the accent under the pointer.
                                ui_text::footnote(name).wrapping(Wrapping::None),
                            )
                            .height(22)
                            .width(Length::Fill)
                            .align_x(Alignment::Center)
                            .align_y(Alignment::Center),
                        )
                        .width(Length::Fill)
                        .padding(0)
                        .class(cosmic::style::Button::Custom {
                            active: Box::new(move |_, _| mk(false)),
                            disabled: Box::new(move |_| mk(false)),
                            hovered: Box::new(move |_, _| mk(true)),
                            pressed: Box::new(move |_, _| mk(true)),
                        })
                        .on_press(msg)
                        .into()
                    };

                    let card = container(
                        column![
                            row![ext_badge, widget::Space::new().width(Length::Fill), rm_btn]
                                .align_y(Alignment::Start),
                            ui_text::emphasized(truncate_chars(&item.name, 16), TextStyle::Subheadline)
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(t.fg)),
                            ui_text::footnote(&item.size_label)
                                .wrapping(Wrapping::None)
                                .class(cosmic::style::Text::Color(t.sec)),
                            row![
                                mini_btn("Copy", Msg::ShelfCopy(item.path.clone())),
                                mini_btn("Open", Msg::ShelfOpen(item.path.clone())),
                            ]
                            .spacing(4),
                        ]
                        .spacing(5),
                    )
                    .padding(9)
                    .width(Length::Fill)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(if t.drawn_anew { t.parked.bg } else { t.ctl_bg }.into()),
                        border: line(t.corners.inner, t.divider),
                        ..Default::default()
                    })));
                    r.push(card.into());
                }
                while r.len() < 3 {
                    r.push(widget::Space::new().width(Length::Fill).into());
                }
                rows_el.push(row(r).spacing(8).width(Length::Fill).into());
            }
            column(rows_el).spacing(8).width(Length::Fill).into()
        };

        let shelf: Element<'a, Msg> = column![shelf_head, shelf_body].spacing(8).into();
        let shelf_card = if t.drawn_anew {
            sub_card(t, CARD_RADIUS, 11, shelf)
        } else {
            container(shelf)
                .padding(11)
                .width(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(t.card_bg.into()),
                    border: line(CARD_RADIUS, t.edge),
                    ..Default::default()
                })))
                .into()
        };

        // Recent Clipboard strip (on-demand `cliphist list`)
        let clip_head = row![
            ui_text::emphasized("RECENT CLIPBOARD", TextStyle::Footnote)
                .class(cosmic::style::Text::Color(t.ter)),
            widget::Space::new().width(Length::Fill),
            lume_btn(
                t,
                BtnKind::Normal,
                true,
                Face { muted: true, ..Face::new("Full History", TextStyle::Footnote) },
                Msg::OpenSurface("clipboard"),
            ),
        ]
        .align_y(Alignment::Center);

        let clip_body: Element<'a, Msg> = if self.clips.is_empty() {
            ui_text::subheadline("Clipboard history empty")
                .class(cosmic::style::Text::Color(t.quiet))
                .into()
        } else {
            let mut r1: Vec<Element<'a, Msg>> = Vec::new();
            let mut r2: Vec<Element<'a, Msg>> = Vec::new();
            for (idx, c) in self.clips.iter().take(6).enumerate() {
                let chip = lume_btn(
                    t,
                    BtnKind::Normal,
                    true,
                    Face { one_line: true, ..Face::new(truncate_chars(&c.preview, 18), TextStyle::Footnote) },
                    Msg::ClipCopy(c.raw.clone()),
                );
                if idx < 3 { r1.push(chip); } else { r2.push(chip); }
            }
            let mut rows_c = vec![row(r1).spacing(6).into()];
            if !r2.is_empty() {
                rows_c.push(row(r2).spacing(6).into());
            }
            column(rows_c).spacing(6).into()
        };

        let clip_card = sub_card(t, CARD_RADIUS, [10, 12], column![clip_head, clip_body].spacing(7).into());

        let mut all: Vec<Element<'a, Msg>> = vec![shelf_card, clip_card];
        if let Some(hint) = &self.status_hint {
            all.push(
                ui_text::footnote(hint)
                    .class(cosmic::style::Text::Color(t.sec))
                    .into(),
            );
        }
        column(all).spacing(10).width(Length::Fill).into()
    }

    fn focus_tab<'a>(&'a self, shared: &Shared<'a>, t: Tokens) -> Element<'a, Msg> {
        let today = chrono::Local::now().format("%a, %d %b").to_string();
        let dnd = shared.notifications.dnd;
        let awake = shared.caffeine.active;

        // Left column: Today & Focus Session shortcuts. Drawn anew, its button
        // is wider: the room comes from around it, so that «Deep Focus Session»
        // stays on a line and the tab as tall, in SF Pro Text too. With larger
        // letters the words go to another line: the button is never narrower.
        let (side, before_start, inset, after_bar) = if t.drawn_anew { (10, 8, 6, 7) } else { (12, 9, 8, 9) };
        // Its symbol keeps the green where only the main ink reads.
        let start = Face::new("Start", TextStyle::Footnote).strong();
        let start = if t.drawn_anew { start.symbol("play_fill", 11.0, 5.0) } else { start };
        let left_card = sub_card(
            t,
            CARD_RADIUS,
            [12, side],
            column![
                row![
                    ui_text::emphasized(format!("TODAY · {}", today.to_ascii_uppercase()), TextStyle::Footnote)
                        .class(cosmic::style::Text::Color(t.ter)),
                    widget::Space::new().width(Length::Fill),
                    ui_text::footnote(if dnd { "DND On" } else { "Alerts On" })
                        .class(cosmic::style::Text::Color(if dnd && !t.drawn_anew { t.ink } else { t.ter })),
                ]
                .align_y(Alignment::Center),
                container(
                    row![
                        row![
                            container(widget::Space::new())
                                .width(3)
                                .height(26)
                                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                                    background: Some(t.good.into()),
                                    border: Border { radius: 2.0.into(), ..Default::default() },
                                    ..Default::default()
                                }))),
                            column![
                                ui_text::emphasized("Deep Focus Session", TextStyle::Callout)
                                    .class(cosmic::style::Text::Color(t.fg)),
                                ui_text::footnote("Enable DND + 25m Pomodoro")
                                    .class(cosmic::style::Text::Color(t.sec)),
                            ]
                            .spacing(1)
                            .width(Length::Fill),
                        ]
                        .spacing(after_bar)
                        .align_y(Alignment::Center),
                        lume_btn(
                            t,
                            BtnKind::Good,
                            true,
                            start,
                            Msg::FocusModeWorkflow,
                        ),
                    ]
                    .spacing(before_start)
                    .align_y(Alignment::Center),
                )
                .padding([7, inset])
                .width(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    // With no plate under its button's.
                    background: (!t.drawn_anew).then_some(t.ctl_bg.into()),
                    border: line(t.corners.note, if t.drawn_anew { t.p.sheet.line } else { t.divider }),
                    ..Default::default()
                }))),
                row![
                    lume_btn(
                        t,
                        if dnd { BtnKind::Active } else { BtnKind::Normal },
                        true,
                        Face::new("DND", TextStyle::Footnote).symbol("moon_fill", 11.0, 5.0),
                        Msg::ToggleDnd,
                    ),
                    lume_btn(
                        t,
                        if awake { BtnKind::Active } else { BtnKind::Normal },
                        true,
                        Face::new("Caffeine", TextStyle::Footnote).symbol("coffee", 11.0, 5.0),
                        Msg::ToggleCaffeine,
                    ),
                ]
                .spacing(6),
            ]
            .spacing(9)
            .into(),
        );

        // Right column: Real Pomodoro Timer
        let pomo_status = if self.pomo_running { "Active" } else { "Paused" };
        let pomo_card = sub_card(
            t,
            CARD_RADIUS,
            12,
            column![
                row![
                    ui_text::emphasized("POMODORO", TextStyle::Footnote)
                        .class(cosmic::style::Text::Color(t.ter)),
                    widget::Space::new().width(Length::Fill),
                    ui_text::emphasized(pomo_status, TextStyle::Footnote)
                        .class(cosmic::style::Text::Color(match self.pomo_running {
                            true if t.drawn_anew => t.good,
                            true => t.ink,
                            false => t.ter,
                        })),
                ]
                .align_y(Alignment::Center),
                container(
                    said::figures(fmt_mmss(self.pomo_secs), TextStyle::LargeTitle, true)
                        .class(cosmic::style::Text::Color(t.fg)),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
                self.pomo_presets(t),
                row![
                    lume_btn(
                        t,
                        BtnKind::Primary,
                        true,
                        // No color of its own: the Primary button's, on the accent.
                        Face::new(if self.pomo_running { "Pause" } else { "Start" }, TextStyle::Subheadline).strong(),
                        Msg::PomoToggle,
                    ),
                    lume_btn(
                        t,
                        BtnKind::Normal,
                        true,
                        Face::new("Reset", TextStyle::Subheadline),
                        Msg::PomoReset,
                    ),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            ]
            .spacing(8)
            .align_x(Alignment::Center)
            .into(),
        );

        let top_cols = row![
            container(left_card).width(Length::FillPortion(11)),
            container(pomo_card).width(Length::FillPortion(9)),
        ]
        .spacing(9)
        .width(Length::Fill);

        // Quick Scratchpad persisted to ~/.local/state/lumeos/island-note.txt
        let selection = Color { a: 0.32, ..t.accent };
        let editor = text_editor::text_editor(&self.note_content)
            .placeholder("Jot down a quick note without opening an editor…")
            .context_menu(false)
            .size(TextStyle::Callout.size())
            .padding(Padding { top: 8.0, right: 10.0, bottom: 8.0, left: 10.0 })
            .height(Length::Fixed(72.0))
            .wrapping(Wrapping::WordOrGlyph)
            .on_action(Msg::NoteEdit)
            .key_binding(note_key_binding)
            .style(move |_, _| text_editor::Style {
                background: Background::Color(t.ctl_bg),
                border: line(t.corners.note, t.divider),
                placeholder: t.hint_ink(),
                value: t.fg,
                selection,
            });

        let note_card = sub_card(
            t,
            CARD_RADIUS,
            [10, 12],
            column![
                row![
                    ui_text::emphasized("QUICK SCRATCHPAD", TextStyle::Footnote)
                        .class(cosmic::style::Text::Color(t.ter)),
                    widget::Space::new().width(Length::Fill),
                    ui_text::footnote("auto-saved").class(cosmic::style::Text::Color(t.ter)),
                ]
                .align_y(Alignment::Center),
                editor,
            ]
            .spacing(7)
            .into(),
        );

        column![top_cols, note_card].spacing(10).width(Length::Fill).into()
    }

    /// How long the next session is, of three.
    fn pomo_presets<'a>(&self, t: Tokens) -> Element<'a, Msg> {
        let of = POMO_PRESETS.map(|min| (format!("{min}m"), self.pomo_preset == min * 60, Msg::PomoPreset(min * 60)));
        if t.drawn_anew {
            let items = of.into_iter().map(|(says, on, msg)| (says.into(), on, msg)).collect();
            return lume_ui::shell::segmented::segmented(items, t.p.on_card()).small().fill().view();
        }
        let button = |(says, on, msg): (String, bool, Msg)| {
            lume_btn(t, if on { BtnKind::Active } else { BtnKind::Normal }, true, Face::new(says, TextStyle::Footnote), msg)
        };
        row(of.map(button)).spacing(5).align_y(Alignment::Center).into()
    }

    fn mirror_tab<'a>(&'a self, t: Tokens) -> Element<'a, Msg> {
        let (abreast, height) = if t.drawn_anew { mirror_room(ui_text::scale()) } else { (true, MIRROR_H) };
        let cam_label = self
            .camera_dev
            .as_deref()
            .unwrap_or("No V4L2 camera detected");
        let cam_ready = self.camera_dev.is_some();

        let frame_border = if self.ring_light {
            Color::from_rgba(1.0, 0.988, 0.941, 0.96)
        } else if t.drawn_anew {
            t.p.sheet.line
        } else {
            t.edge
        };
        let frame_bg = if self.ring_light {
            if t.dark && !t.drawn_anew {
                Color::from_rgba(1.0, 0.98, 0.92, 0.16)
            } else {
                Color::from_rgba(1.0, 0.98, 0.92, 0.92)
            }
        } else {
            t.ctl_bg
        };

        // Lit, the frame is as light in the dark: so is what is written on it.
        let (cam_fg, cam_sec, cam_mark) = match self.ring_light {
            true if t.drawn_anew => {
                let light = Look::of(lume_ui::tokens::now(), false, t.accent, 1.0, true);
                (light.fg, light.fg_subtle, light.fg)
            }
            true => (t.fg, t.sec, t.fg),
            false if t.drawn_anew => (t.fg, t.sec, t.fg),
            false => (t.fg, t.sec, t.sec),
        };
        let cam_well = container(inline_svg(CAM_SVG, 22.0, cam_mark))
            .width(44)
            .height(44)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(t.card_hover.into()),
                border: line(11.0, t.divider),
                ..Default::default()
            })));

        let state = if cam_ready { "Camera Ready" } else { "Standby" };
        let badge: Element<'a, Msg> = if t.drawn_anew {
            // Its plate is dark in either theme.
            let dark = Look::of(lume_ui::tokens::now(), true, t.accent, 1.0, true);
            let mark = if cam_ready { dark.success } else { dark.control.ink_3 };
            label(state, LabelKind::OnPicture, t.p).icon(dot(6.0, mark)).view()
        } else {
            container(
                row![
                    dot(6.0, if cam_ready { t.good } else { t.ter }),
                    ui_text::emphasized(state, TextStyle::Footnote)
                        .class(cosmic::style::Text::Color(Color::from_rgb8(0xF5, 0xF7, 0xFC))),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
            )
            .padding([2, 7])
            .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                background: Some(Color::from_rgba(0.059, 0.067, 0.090, 0.76).into()),
                border: Border { radius: 6.0.into(), ..Default::default() },
                ..Default::default()
            })))
            .into()
        };

        let preview_frame = container(
            column![
                badge,
                widget::Space::new().height(Length::Fill),
                column![
                    cam_well,
                    ui_text::emphasized("Camera Mirror", TextStyle::Callout)
                        .class(cosmic::style::Text::Color(cam_fg)),
                    ui_text::footnote(cam_label)
                        .class(cosmic::style::Text::Color(cam_sec)),
                ]
                .spacing(5)
                .align_x(Alignment::Center)
                .width(Length::Fill),
                widget::Space::new().height(Length::Fill),
            ]
            .width(Length::Fill)
            .height(Length::Fill),
        )
        .padding(8)
        .width(if t.drawn_anew { MIRROR_FRAME_W } else { 214.0 })
        .height(height)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(frame_bg.into()),
            border: Border {
                radius: t.corners.camera.into(),
                width: if self.ring_light { 2.5 } else { 1.0 },
                color: frame_border,
            },
            ..Default::default()
        })));

        let mic_btn = lume_btn(
            t,
            if self.mic_muted { BtnKind::Danger } else { BtnKind::Good },
            false,
            Face {
                fill: true,
                ..Face::new(if self.mic_muted { "Microphone Muted" } else { "Microphone Live" }, TextStyle::Subheadline)
                    .strong()
                    .mark(if self.mic_muted { Mark::Drawn(MIC_OFF_SVG) } else { Mark::Symbol("mic_fill") }, 13.0, 6.0)
            },
            Msg::ToggleMicMute,
        );

        // Two in a narrow place: larger letters take the room of the camera's
        // symbol. The light's stays: it is what tells it on from off.
        let bare = |face: Face| if t.drawn_anew && ui_text::scale() > 1.0 { Face { mark: None, ..face } } else { face };
        // One line each: the room goes by the length of what they say.
        let (ring_w, camera_w) = if t.drawn_anew {
            (Length::FillPortion(MIRROR_SHARES[0]), Length::FillPortion(MIRROR_SHARES[1]))
        } else {
            (Length::Fill, Length::Fill)
        };
        let ring = container(lume_btn(
            t,
            if self.ring_light { BtnKind::Active } else { BtnKind::Normal },
            false,
            Face { tight: true, ..Face::new(MIRROR_BUTTONS[0], TextStyle::Subheadline).symbol("sun_max_fill", 12.5, 5.0) },
            Msg::ToggleRingLight,
        ))
        .width(if abreast { ring_w } else { Length::Fill });
        let camera = container(lume_btn(
            t,
            BtnKind::Normal,
            false,
            bare(Face { tight: true, ..Face::new(MIRROR_BUTTONS[1], TextStyle::Subheadline).mark(Mark::Drawn(VIDEO_SVG), 12.5, 5.0) }),
            Msg::OpenCameraPreview,
        ))
        .width(if abreast { camera_w } else { Length::Fill });
        let bottom_btns: Element<'a, Msg> = if abreast {
            row![ring, camera].spacing(MIRROR_GAP).width(Length::Fill).into()
        } else {
            column![ring, camera].spacing(MIRROR_GAP).into()
        };

        let right_col = column![
            column![
                ui_text::headline("Mirror & Privacy").class(cosmic::style::Text::Color(t.fg)),
                ui_text::subheadline(if t.drawn_anew {
                    "Check your framing and mute the microphone before a call."
                } else {
                    "Check camera framing and toggle global PipeWire microphone mute before joining calls."
                })
                    // A fourth line would be on the button under it.
                    .ellipsize(if t.drawn_anew { Ellipsize::End(EllipsizeHeightLimit::Lines(3)) } else { Ellipsize::None })
                    .class(cosmic::style::Text::Color(t.sec)),
            ]
            .spacing(4),
            widget::Space::new().height(Length::Fill),
            column![container(mic_btn).width(Length::Fill), bottom_btns].spacing(MIRROR_GAP),
        ]
        .height(height)
        .width(Length::Fill);

        sub_card(
            t,
            CARD_RADIUS,
            12,
            row![preview_frame, right_col].spacing(12).align_y(Alignment::Center).into(),
        )
    }

}

impl Surface for Island {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_island";
    const WIDTH: f32 = WIDTH;
    const MAX_HEIGHT: f32 = MAX_HEIGHT;
    const PLACEMENT: Placement = Placement::TopEdge;
    const SERVICES: &'static [&'static str] = &["audio", "caffeine", "hypr", "media", "net", "notifications", "sys"];
    const RADIUS: f32 = RADIUS;
    const FRAMELESS: bool = true;

    fn on_open(&mut self, shared: &Shared, _screen: &Screen) -> Task<Msg> {
        trace::mark("open", format_args!(""));
        self.recording = shared.sys.screenrec.is_some() || shared.sys.voice.is_some();
        self.playing = shared.media.current().is_some_and(|p| p.playing);
        self.out_menu_open = false;
        self.status_hint = None;
        self.ensure_shelf_loaded();
        self.ensure_note_loaded();
        self.camera_dev = detect_camera();
        if self.pomo_running && shared.media.current().is_none() && !self.recording && self.activity.is_none() {
            self.tab = Tab::Focus;
        }
        self.tab = self.effective_tab(shared);

        // Out of the bar's pill, as measured there.
        let notch = shared.config.island_style == IslandStyle::Notch;
        let live = self.is_live(shared);
        self.pill = match self.anchor_rect {
            Some(r) if r.width >= 40.0 && r.height >= 6.0 => {
                let radius = if notch { (r.height * 0.65).clamp(7.0, 15.0) } else { r.height / 2.0 };
                Pill { w: r.width, h: r.height, r: radius, y: r.y.max(0.0), dx: self.anchor_dx }
            }
            _ if live => Pill::live(notch),
            _ => Pill::dormant(notch),
        };
        self.opened_from_idle_hover = !live && self.pill.h >= 16.0;
        self.covers = false;
        self.going = false;
        self.handover = self.handover.wrapping_add(1);
        glass::opened();
        self.morph.set(Morph::open(
            self.pill,
            self.target_width(),
            Self::open_top(shared),
            shared.config.island_physics,
            Feel::now(shared.config.island_physics),
            shared.animations,
        ));

        let mut tasks = vec![self.maybe_load_art(shared)];
        if self.tab == Tab::Shelf {
            tasks.push(load_clips_task());
        } else if self.tab == Tab::Mirror {
            tasks.push(read_mic_muted_task());
        }
        Task::batch(tasks)
    }

    /// Folding back into its pill: it closes only once there (`HandedOver`).
    fn leaving(&self) -> bool {
        self.going || !self.morph.get().is_open()
    }

    fn on_close(&mut self) {
        // The shape stays as it is: a last frame may be drawn before the
        // window is gone.
        self.out_menu_open = false;
        self.covers = false;
        self.going = false;
        self.handover = self.handover.wrapping_add(1);
        // Gone, whatever was handed over: the pill is the bar's.
        glass::opened();
    }

    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        if verb != "island" {
            return None;
        }
        let (cmd, rest) = arg
            .split_once('\t')
            .or_else(|| arg.split_once(' '))
            .unwrap_or((arg, ""));
        match cmd {
            "tab" => {
                let tab = match rest.trim().to_ascii_lowercase().as_str() {
                    "shelf" => Tab::Shelf,
                    "focus" | "agenda" | "pomo" => Tab::Focus,
                    "mirror" => Tab::Mirror,
                    _ => Tab::Live,
                };
                Some(Msg::OpenTab(tab))
            }
            "activity" => {
                let parts: Vec<&str> = if rest.contains('\t') {
                    rest.split('\t').collect()
                } else {
                    rest.split('|').collect()
                };
                let title = parts.first().copied().unwrap_or("").trim();
                if title.is_empty() {
                    return Some(Msg::ClearActivity);
                }
                let subtitle = parts.get(1).copied().unwrap_or("").trim().to_string();
                let badge = parts.get(2).copied().unwrap_or("").trim().to_string();
                Some(Msg::SetActivity(LiveActivity {
                    title: title.to_string(),
                    subtitle,
                    badge,
                }))
            }
            "activity-clear" | "clear-activity" => Some(Msg::ClearActivity),
            "shelf-add" => Some(Msg::ShelfAddPath(rest.trim().to_string())),
            "shelf-clear" => Some(Msg::ShelfClear),
            "pomo" => Some(Msg::PomoIpc(rest.trim().to_string())),
            _ => None,
        }
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        if trace::on() {
            trace::mark("msg", format_args!("{}", format!("{msg:?}").split(['(', ' ', '{']).next().unwrap_or("")));
        }
        self.recording = cx.shared.sys.screenrec.is_some() || cx.shared.sys.voice.is_some();
        self.playing = cx.shared.media.current().is_some_and(|p| p.playing);

        match msg {
            Msg::SelectTab(tab) => {
                self.tab = tab;
                self.out_menu_open = false;
                self.status_hint = None;
                self.head_open(cx.shared);
                cx.keyboard(tab == Tab::Focus);
                cx.remeasure();
                return match tab {
                    Tab::Live => self.maybe_load_art(cx.shared),
                    Tab::Shelf => {
                        self.ensure_shelf_loaded();
                        load_clips_task()
                    }
                    Tab::Focus => {
                        self.ensure_note_loaded();
                        Task::none()
                    }
                    Tab::Mirror => {
                        self.camera_dev = detect_camera();
                        read_mic_muted_task()
                    }
                };
            }
            Msg::OpenTab(tab) => {
                self.tab = tab;
                self.out_menu_open = false;
                // Closed, the open starts it over.
                self.head_open(cx.shared);
                cx.open();
                cx.keyboard(tab == Tab::Focus);
                cx.remeasure();
                return match tab {
                    Tab::Shelf => {
                        self.ensure_shelf_loaded();
                        load_clips_task()
                    }
                    Tab::Focus => {
                        self.ensure_note_loaded();
                        Task::none()
                    }
                    Tab::Mirror => {
                        self.camera_dev = detect_camera();
                        read_mic_muted_task()
                    }
                    Tab::Live => self.maybe_load_art(cx.shared),
                };
            }
            Msg::Close => {
                let pill = self.pill_to_return_to(cx.shared);
                let morph = self.morph.get_mut();
                let reduced = cx.shared.config.island_physics == IslandPhysics::Reduced;
                if morph.is_closed() {
                    // The bar's pill is taking its place already.
                } else if !cx.shared.animations || reduced || !morph.is_open() {
                    // The window gone first, there was a frame of no pill.
                    self.going = true;
                    self.covers = false;
                    return hand_over(self.handover);
                } else {
                    morph.set_feel(Feel::now(cx.shared.config.island_physics));
                    morph.close(pill);
                }
            }
            Msg::Morph(Told::Seen) => {
                self.covers = self.morph.get().is_open() && !self.going;
                if !self.morph.get().is_moving() {
                    cx.remeasure();
                }
            }
            Msg::Morph(Told::Settled) => cx.remeasure(),
            Msg::Morph(Told::Collapsed) => {
                // The bar draws its pill under this one, and then the window
                // goes: the other way round it blinked.
                self.covers = false;
                self.folded_at = Some(Instant::now());
                return hand_over(self.handover);
            }
            Msg::HandedOver(which) => {
                if which == self.handover && self.going {
                    cx.close();
                } else if which == self.handover && self.morph.get().is_closed() {
                    // The dormant handle is opaque: the bar's under it is the same.
                    let config = cx.shared.config.island_glass;
                    let on_glass = glass::IslandGlass::now(config, glass::ISLAND_LENS, cx.shared.look.dark).is_some();
                    let at_most = if glass::handing_over() { HANDING_AT_MOST } else { HANDOVER_AT_MOST };
                    let late = self.folded_at.is_none_or(|at| at.elapsed() >= at_most);
                    if on_glass && self.is_live(cx.shared) && !late && !glass::handed_over() {
                        return hand_over(which);
                    }
                    cx.close();
                }
            }
            Msg::Tick => {
                if self.pomo_running {
                    if self.pomo_secs > 0 {
                        self.pomo_secs -= 1;
                    }
                    if self.pomo_secs == 0 {
                        self.pomo_running = false;
                        detached::launch("notify-send", ["-a", "LumeOS Focus", "Pomodoro complete", "Time for a short break."]);
                    }
                }
                return self.maybe_load_art(cx.shared);
            }
            Msg::MediaPlayPause => send_media(media::Command::PlayPause),
            Msg::MediaPrev => send_media(media::Command::Previous),
            Msg::MediaNext => send_media(media::Command::Next),
            Msg::MediaCyclePlayer => {
                send_media(media::Command::Cycle(1));
                return self.maybe_load_art(cx.shared);
            }
            Msg::MediaFocusSource => {
                if let Some(p) = cx.shared.media.current() {
                    if let Some((addr, ws)) = find_media_client(p, &cx.shared.hypr.clients) {
                        tokio::spawn(async move {
                            hypr::raise_window_in_place(&addr, &ws).await;
                        });
                    }
                    if !p.bus.is_empty() {
                        detached::launch(
                            "busctl",
                            ["--user", "call", p.bus.as_str(), "/org/mpris/MediaPlayer2", "org.mpris.MediaPlayer2", "Raise"],
                        );
                    }
                    return self.update(Msg::Close, cx);
                }
            }
            Msg::MediaSeek(frac) => {
                if let Some(p) = cx.shared.media.current() && p.length_us > 0 {
                    let target = ((f64::from(frac.clamp(0.0, 1.0)) * p.length_us as f64).round() as i64).clamp(0, p.length_us);
                    send_media(media::Command::Seek(target));
                }
            }
            Msg::ArtLoaded(url, path) => {
                if self.art_inflight.as_deref() == Some(url.as_str()) {
                    self.art_inflight = None;
                }
                self.cache_art(url, path);
            }
            Msg::ToggleOutputMenu => {
                self.out_menu_open = !self.out_menu_open;
                cx.remeasure();
            }
            Msg::SelectSink(sink) => {
                self.out_menu_open = false;
                cx.remeasure();
                return run(async move {
                    audio::set_default(&sink).await;
                });
            }
            Msg::ToggleWhisper => {
                cx.send(Message::Surfaces(super::Event::Ipc("voice".to_string(), "toggle".to_string())));
            }
            Msg::StopScreenRec => {
                return run(crate::topbar::screenrec_stop());
            }
            Msg::StopVoice => {
                cx.send(Message::Surfaces(super::Event::Ipc("voice".to_string(), "stop".to_string())));
            }
            Msg::SetActivity(act) => {
                self.activity = Some(act);
                cx.remeasure();
            }
            Msg::ClearActivity => {
                self.activity = None;
                cx.remeasure();
            }
            Msg::ShelfAddFromClipboard => {
                return cosmic::iced::Task::perform(read_clipboard_path(), |maybe| {
                    cosmic::Action::App(match maybe {
                        Some(p) => Msg::ShelfAddPath(p),
                        None => Msg::ShelfAddPath(String::new()),
                    })
                });
            }
            Msg::ShelfAddPath(raw) => {
                if raw.trim().is_empty() {
                    self.status_hint = Some("Clipboard does not contain a file path.".to_string());
                } else if self.add_shelf_path(&raw) {
                    self.status_hint = Some(format!("Parked {} on File Shelf.", Path::new(&raw).file_name().and_then(|n| n.to_str()).unwrap_or(&raw)));
                    cx.remeasure();
                }
            }
            Msg::ShelfRemove(path) => {
                self.ensure_shelf_loaded();
                self.shelf.retain(|i| i.path != path);
                save_shelf(&self.shelf);
                cx.remeasure();
            }
            Msg::ShelfCopy(path) => {
                detached::copy_text(&path);
                self.status_hint = Some("Path copied to clipboard.".to_string());
            }
            Msg::ShelfOpen(path) => {
                let target = Path::new(&path);
                let dir = if target.is_dir() {
                    path.clone()
                } else {
                    target.parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or(path)
                };
                detached::launch(
                    "sh",
                    [
                        "-c",
                        "if command -v lume-files >/dev/null 2>&1; then lume-files \"$1\"; elif [ -x \"$HOME/.local/bin/lume-files\" ]; then \"$HOME/.local/bin/lume-files\" \"$1\"; else xdg-open \"$1\"; fi",
                        "sh",
                        &dir,
                    ],
                );
                cx.close();
            }
            Msg::ShelfClear => {
                self.shelf.clear();
                save_shelf(&self.shelf);
                cx.remeasure();
            }
            Msg::ClipsLoaded(list) => {
                self.clips = list;
                cx.remeasure();
            }
            Msg::ClipCopy(raw) => {
                detached::launch_with_input("sh", ["-c", "cliphist decode | wl-copy"], raw.as_bytes());
                self.status_hint = Some("Copied entry back to clipboard.".to_string());
            }
            Msg::PomoToggle => {
                if self.pomo_secs == 0 {
                    self.pomo_secs = self.pomo_preset;
                }
                self.pomo_running = !self.pomo_running;
            }
            Msg::PomoReset => {
                self.pomo_running = false;
                self.pomo_secs = self.pomo_preset;
            }
            Msg::PomoPreset(secs) => {
                self.pomo_preset = secs;
                self.pomo_secs = secs;
                self.pomo_running = true;
            }
            Msg::PomoIpc(arg) => {
                match arg.to_ascii_lowercase().as_str() {
                    "start" => {
                        if self.pomo_secs == 0 {
                            self.pomo_secs = self.pomo_preset;
                        }
                        self.pomo_running = true;
                    }
                    "pause" | "stop" => self.pomo_running = false,
                    "reset" => {
                        self.pomo_running = false;
                        self.pomo_secs = self.pomo_preset;
                    }
                    "toggle" => self.pomo_running = !self.pomo_running,
                    s => {
                        if let Ok(mins) = s.trim_end_matches('m').parse::<u32>() && mins > 0 && mins <= 180 {
                            self.pomo_preset = mins * 60;
                            self.pomo_secs = mins * 60;
                            self.pomo_running = true;
                        }
                    }
                }
            }
            Msg::NoteEdit(action) => {
                let is_edit = action.is_edit();
                self.note_content.perform(action);
                if is_edit {
                    let text = self.note_content.text();
                    save_note(&text);
                }
            }
            Msg::FocusModeWorkflow => {
                notifications::send(notifications::Command::SetDnd(true));
                self.pomo_preset = 25 * 60;
                self.pomo_secs = 25 * 60;
                self.pomo_running = true;
                self.tab = Tab::Focus;
                self.head_open(cx.shared);
                self.ensure_note_loaded();
                cx.keyboard(true);
                cx.remeasure();
            }
            Msg::MicStateLoaded(muted) => {
                self.mic_muted = muted;
            }
            Msg::ToggleMicMute => {
                self.mic_muted = !self.mic_muted;
                return cosmic::iced::Task::perform(toggle_mic_mute_async(), |muted| {
                    cosmic::Action::App(Msg::MicStateLoaded(muted))
                });
            }
            Msg::ToggleRingLight => {
                self.ring_light = !self.ring_light;
            }
            Msg::OpenCameraPreview => {
                let dev = self.camera_dev.clone().unwrap_or_else(|| "/dev/video0".to_string());
                detached::launch(
                    "sh",
                    [
                        "-c",
                        "if command -v mpv >/dev/null 2>&1; then mpv \"av://v4l2:$1\" --profile=low-latency --untimed --title='LumeOS Mirror' --geometry=520x360; elif command -v ffplay >/dev/null 2>&1; then ffplay -window_title 'LumeOS Mirror' -x 520 -y 360 \"$1\"; elif command -v snapshot >/dev/null 2>&1; then snapshot; fi",
                        "sh",
                        &dev,
                    ],
                );
            }
            Msg::ToggleDnd => {
                let next = !cx.shared.notifications.dnd;
                notifications::send(notifications::Command::SetDnd(next));
            }
            Msg::ToggleCaffeine => {
                let next = !cx.shared.caffeine.active;
                return run(caffeine::set(next));
            }
            Msg::OpenSurface(name) => cx.open_other(name),
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        trace::mark("view", format_args!(""));
        let glass = glass::IslandGlass::now(shared.config.island_glass, glass::ISLAND_LENS, shared.look.dark);
        let t = Tokens::of(&shared.look, shared.config.island_skin, glass);
        let tab = self.effective_tab(shared);
        let body = match tab {
            Tab::Live => self.live_tab(shared, t),
            Tab::Shelf => self.shelf_tab(t),
            Tab::Focus => self.focus_tab(shared, t),
            Tab::Mirror => self.mirror_tab(t),
        };
        let body = container(body)
            .padding(Padding { top: 10.0, right: 14.0, bottom: 14.0, left: 14.0 })
            .width(Length::Fill);
        let island = column![self.header(shared, t), body].spacing(0).into();

        let top = Self::open_top(shared);
        let capsule = Element::new(MorphClip {
            children: [island, self.compact_preview(shared)],
            width: self.target_width(),
            top,
            coat: Coat {
                bg: t.shell_bg,
                edge: t.shell_edge,
                shadow: t.shell_shadow,
                accent: t.accent,
                obsidian: t.obsidian,
                dark: t.dark,
                ambient: shared.config.island_ambient && tab == Tab::Live && shared.media.current().is_some(),
                live: self.is_live(shared),
                notch: shared.config.island_style == IslandStyle::Notch,
                glass: glass.is_some(),
                tone: glass.map_or(0.0, |g| g.tone),
                neutral: t.drawn_anew,
                handle: glass::Handle::of(glass, t.dark),
                pill_shadow: kit::nevoa().then(|| {
                    let bar = &lume_ui::tokens::now().bar;
                    Shadow {
                        color: shared.look.bar.get(shared.look.dark).art_shadow,
                        offset: Vector::new(0.0, bar.art_shadow_y),
                        blur_radius: bar.art_shadow_blur,
                    }
                }),
            },
            morph: &self.morph,
        });
        container(capsule)
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .padding(Padding { top, ..Padding::ZERO })
            .into()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if self.pomo_running || (open && (self.recording || self.playing)) {
            Subscription::run(|| {
                cosmic::iced::stream::channel(2, async |mut out| {
                    use cosmic::iced::futures::SinkExt;
                    loop {
                        tokio::time::sleep(Duration::from_secs(1)).await;
                        if out.send(Msg::Tick).await.is_err() {
                            return;
                        }
                    }
                })
            })
        } else {
            Subscription::none()
        }
    }
}

/// Asks in a moment whether the bar's pill has taken over (`which` collapse).
fn hand_over(which: u32) -> Task<Msg> {
    cosmic::iced::Task::perform(tokio::time::sleep(HANDOVER), move |()| cosmic::Action::App(Msg::HandedOver(which)))
}

fn note_key_binding(press: text_editor::KeyPress) -> Option<Binding<Msg>> {
    match press.key.as_ref() {
        Key::Named(Named::Escape) => Some(Binding::Custom(Msg::Close)),
        _ => Binding::from_key_press(press),
    }
}

fn send_media(cmd: media::Command) {
    if let Some(tx) = crate::MEDIA_TX.get() {
        let _ = tx.send(cmd);
    }
}

fn fmt_mmss(secs: u32) -> String {
    format!("{:02}:{:02}", secs / 60, secs % 60)
}

fn format_elapsed(since_unix: i64) -> String {
    let now = chrono::Utc::now().timestamp();
    let secs = (now - since_unix).max(0) as u32;
    fmt_mmss(secs)
}

fn friendly_sink_name(desc: &str) -> String {
    let trimmed = desc.trim();
    if trimmed.is_empty() {
        return "Audio Out".to_string();
    }
    trimmed
        .strip_prefix("Built-in Audio ")
        .or_else(|| trimmed.strip_prefix("Family 17h/19h HD Audio Controller "))
        .unwrap_or(trimmed)
        .to_string()
}

fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_STATE_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/state"));
    base.join("lumeos")
}

fn shelf_path() -> PathBuf {
    state_dir().join("island-shelf.json")
}

fn note_path() -> PathBuf {
    state_dir().join("island-note.txt")
}

fn load_shelf() -> Vec<ShelfItem> {
    let Ok(data) = std::fs::read_to_string(shelf_path()) else {
        return Vec::new();
    };
    serde_json::from_str(&data).unwrap_or_default()
}

fn save_shelf(items: &[ShelfItem]) {
    let dir = state_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(json) = serde_json::to_string_pretty(items) {
        let _ = std::fs::write(shelf_path(), json);
    }
}

fn save_note(text: &str) {
    let dir = state_dir();
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(note_path(), text);
}

fn expand_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    let unuri = trimmed.strip_prefix("file://").unwrap_or(trimmed);
    let decoded = unuri.replace("%20", " ");
    if let Some(rest) = decoded.strip_prefix("~/") {
        let home = std::env::var("HOME").unwrap_or_default();
        format!("{home}/{rest}")
    } else {
        decoded
    }
}

fn fmt_bytes(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{} KB", (bytes / 1024).max(1))
    } else {
        format!("{bytes} B")
    }
}

fn detect_camera() -> Option<String> {
    for i in 0..8 {
        let p = format!("/dev/video{i}");
        if Path::new(&p).exists() {
            return Some(p);
        }
    }
    None
}

async fn read_clipboard_path() -> Option<String> {
    use std::process::Stdio;
    // Try text/uri-list first (file manager copy).
    if let Ok(out) = tokio::process::Command::new("wl-paste")
        .args(["--no-newline", "--type", "text/uri-list"])
        .stdin(Stdio::null())
        .output()
        .await
        && out.status.success()
    {
        let txt = String::from_utf8_lossy(&out.stdout);
        if let Some(first) = txt.lines().find(|l| !l.trim().is_empty() && !l.starts_with('#')) {
            return Some(first.trim().to_string());
        }
    }
    // Fall back to plain clipboard text (e.g. a copied file path).
    let out = tokio::process::Command::new("wl-paste")
        .arg("--no-newline")
        .stdin(Stdio::null())
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let txt = String::from_utf8_lossy(&out.stdout).trim().to_string();
    let candidate = txt.lines().next().unwrap_or("").trim();
    let expanded = expand_path(candidate);
    if !expanded.is_empty() && (expanded.starts_with('/') || Path::new(&expanded).exists()) {
        Some(expanded)
    } else {
        None
    }
}

fn load_clips_task() -> Task<Msg> {
    cosmic::iced::Task::perform(
        async {
            use std::process::Stdio;
            let Ok(out) = tokio::process::Command::new("cliphist")
                .arg("list")
                .stdin(Stdio::null())
                .output()
                .await
            else {
                return Vec::new();
            };
            if !out.status.success() {
                return Vec::new();
            }
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|line| {
                    let (_, prev) = line.split_once('\t')?;
                    let clean = prev.trim();
                    if clean.is_empty() || clean.starts_with("[[ binary data") {
                        return None;
                    }
                    Some(ClipEntry {
                        raw: line.to_string(),
                        preview: clean.to_string(),
                    })
                })
                .take(6)
                .collect()
        },
        |list| cosmic::Action::App(Msg::ClipsLoaded(list)),
    )
}

async fn read_mic_muted() -> bool {
    use std::process::Stdio;
    let Ok(out) = tokio::process::Command::new("wpctl")
        .args(["get-volume", "@DEFAULT_AUDIO_SOURCE@"])
        .stdin(Stdio::null())
        .output()
        .await
    else {
        return false;
    };
    String::from_utf8_lossy(&out.stdout).contains("[MUTED]")
}

fn read_mic_muted_task() -> Task<Msg> {
    cosmic::iced::Task::perform(read_mic_muted(), |m| cosmic::Action::App(Msg::MicStateLoaded(m)))
}

async fn toggle_mic_mute_async() -> bool {
    use std::process::Stdio;
    let _ = tokio::process::Command::new("wpctl")
        .args(["set-mute", "@DEFAULT_AUDIO_SOURCE@", "toggle"])
        .stdin(Stdio::null())
        .status()
        .await;
    read_mic_muted().await
}

fn focused_app_label(shared: &Shared<'_>) -> String {
    shared
        .hypr
        .clients
        .iter()
        .min_by_key(|c| c.focus_history_id)
        .map(|c| {
            let raw = if !c.class.trim().is_empty() {
                c.class.trim()
            } else {
                c.title.trim()
            };
            pretty_app_name(raw)
        })
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "LumeOS".to_string())
}

pub(crate) fn pretty_app_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "LumeOS".to_string();
    }
    let lower = trimmed.to_ascii_lowercase();

    let pwa_host = lower
        .strip_prefix("chrome-")
        .or_else(|| lower.strip_prefix("chromium-"))
        .or_else(|| lower.strip_prefix("brave-"))
        .map(|rest| {
            let host = rest.split("__").next().unwrap_or(rest);
            let host = host.strip_suffix("-default").unwrap_or(host);
            host.trim_matches(|c: char| c == '_' || c == '-' || c == '.')
        });

    if let Some(host) = pwa_host.filter(|h| !h.is_empty()) {
        let known = match host {
            h if h.contains("whatsapp") => Some("WhatsApp"),
            h if h.starts_with("mail.google") || h.contains("gmail") => Some("Gmail"),
            h if h.starts_with("music.youtube") => Some("YouTube Music"),
            h if h.contains("youtube") => Some("YouTube"),
            h if h.contains("claude.ai") || h == "claude" => Some("Claude"),
            h if h.contains("chatgpt") || h.contains("openai") => Some("ChatGPT"),
            h if h.contains("gemini.google") => Some("Gemini"),
            h if h.contains("calendar.google") => Some("Calendar"),
            h if h.contains("meet.google") => Some("Google Meet"),
            h if h.contains("drive.google") => Some("Google Drive"),
            h if h.contains("docs.google") => Some("Google Docs"),
            h if h.contains("github") => Some("GitHub"),
            h if h.contains("figma") => Some("Figma"),
            h if h.contains("notion") => Some("Notion"),
            h if h.contains("linear.app") => Some("Linear"),
            h if h.contains("slack") => Some("Slack"),
            h if h.contains("discord") => Some("Discord"),
            h if h.contains("telegram") => Some("Telegram"),
            h if h.contains("spotify") => Some("Spotify"),
            h if h == "x.com" || h.contains("twitter") => Some("X"),
            _ => None,
        };
        if let Some(name) = known {
            return truncate_chars(name, 18);
        }
        let mut h = host;
        for pre in ["www.", "web.", "app.", "m."] {
            h = h.strip_prefix(pre).unwrap_or(h);
        }
        for suf in [".com.br", ".com", ".org", ".net", ".ai", ".io", ".app", ".dev", ".br", ".co"] {
            h = h.strip_suffix(suf).unwrap_or(h);
        }
        let stem = h.rsplit('.').next().unwrap_or(h).replace(['-', '_'], " ");
        let stem = stem.trim();
        if !stem.is_empty() {
            let mut chars = stem.chars();
            let titled = match chars.next() {
                Some(first) if first.is_ascii_lowercase() => {
                    format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
                }
                _ => stem.to_string(),
            };
            return truncate_chars(&titled, 18);
        }
    }

    let tail = trimmed.rsplit('.').next().unwrap_or(trimmed).trim();
    if tail.is_empty() {
        return "LumeOS".to_string();
    }
    let clean = match tail.to_ascii_lowercase().as_str() {
        "ghostty" => "Ghostty",
        "term" => "Terminal",
        "files" | "nautilus" => "Files",
        "settings" => "Settings",
        "edit" => "Text Editor",
        "viewer" => "Viewer",
        "player" => "Player",
        "monitor" => "Monitor",
        "calc" => "Calculator",
        "google-chrome" | "chromium" => "Chrome",
        "code" | "code-oss" => "VS Code",
        "spotify" => "Spotify",
        "discord" | "vesktop" => "Discord",
        "obsidian" => "Obsidian",
        _ => tail,
    };
    let mut chars = clean.chars();
    let titled = match chars.next() {
        Some(first) if first.is_ascii_lowercase() => {
            format!("{}{}", first.to_ascii_uppercase(), chars.as_str())
        }
        _ => clean.to_string(),
    };
    truncate_chars(&titled, 18)
}

pub(crate) fn truncate_chars(s: &str, max: usize) -> String {
    let count = s.chars().count();
    if count <= max {
        return s.to_string();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Finds the Hyprland window (`(address, workspace_name)`) that owns the active
/// MPRIS player — matching first by video/track title, then by player class/identity.
fn find_media_client(p: &media::Player, clients: &[hypr::Client]) -> Option<(String, String)> {
    let title_lc = p.title.trim().to_lowercase();
    let artist_lc = p.artist.trim().to_lowercase();

    let mut tokens: Vec<String> = Vec::new();
    let desktop = p.desktop.trim().to_lowercase();
    let desktop_clean = desktop.strip_suffix(".desktop").unwrap_or(&desktop);
    if !desktop_clean.is_empty() {
        tokens.push(desktop_clean.to_string());
    }
    if let Some(rest) = p.bus.strip_prefix("org.mpris.MediaPlayer2.") {
        if let Some(head) = rest.split('.').next() {
            let h = head.to_lowercase();
            if !h.is_empty() && !tokens.contains(&h) {
                tokens.push(h);
            }
        }
    }
    for word in p.identity.split_whitespace() {
        let w = word.to_lowercase();
        if w.len() >= 3 && w != "mozilla" && w != "media" && w != "player" && !tokens.contains(&w) {
            tokens.push(w);
        }
    }
    // Chromium-based browsers advertise as `chromium` over MPRIS even when class is `google-chrome` / `brave-browser`.
    if tokens.iter().any(|t| t == "chromium" || t == "chrome") {
        for alias in ["google-chrome", "chrome", "chromium", "brave", "vivaldi", "helium"] {
            if !tokens.iter().any(|t| t == alias) {
                tokens.push(alias.to_string());
            }
        }
    }

    let mut best: Option<(i32, i32, &hypr::Client)> = None;
    for c in clients {
        if !c.mapped {
            continue;
        }
        let c_class = c.class.to_lowercase();
        let c_title = c.title.to_lowercase();

        let mut score = 0i32;
        if title_lc.chars().count() >= 4 && c_title.contains(&title_lc) {
            score += 120;
        } else if title_lc.chars().count() >= 10 {
            // Partial prefix match when browser truncates very long video titles.
            let prefix: String = title_lc.chars().take(18).collect();
            if c_title.contains(&prefix) {
                score += 95;
            }
        }
        if artist_lc.chars().count() >= 3 && c_title.contains(&artist_lc) {
            score += 35;
        }
        if tokens.iter().any(|tok| c_class.contains(tok) || c_title.contains(tok)) {
            score += 50;
        }
        if score > 0
            && (c_title.contains("youtube")
                || c_title.contains("spotify")
                || c_title.contains("twitch")
                || c_title.contains("music")
                || c_title.contains("netflix"))
        {
            score += 10;
        }
        if score == 0 {
            continue;
        }

        let replace = match best {
            None => true,
            Some((best_score, best_fh, _)) => {
                score > best_score || (score == best_score && c.focus_history_id < best_fh)
            }
        };
        if replace {
            best = Some((score, c.focus_history_id, c));
        }
    }

    best.map(|(_, _, c)| (c.address.clone(), c.workspace.name.clone()))
}

const ART_CACHE_CAP: usize = 32;

fn is_fetchable_art_url(url: &str) -> bool {
    url.starts_with("file://") || url.starts_with("http://") || url.starts_with("https://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_parses_activity_tab_shelf_and_pomo() {
        let island = Island::default();
        assert!(matches!(
            island.ipc("island", "tab\tfocus"),
            Some(Msg::OpenTab(Tab::Focus))
        ));
        assert!(matches!(
            island.ipc("island", "activity\tNeon Build\tCompiling lume-bar\tOK"),
            Some(Msg::SetActivity(LiveActivity { title, subtitle, badge }))
                if title == "Neon Build" && subtitle == "Compiling lume-bar" && badge == "OK"
        ));
        assert!(matches!(
            island.ipc("island", "activity Build|Ready|GO"),
            Some(Msg::SetActivity(LiveActivity { title, subtitle, badge }))
                if title == "Build" && subtitle == "Ready" && badge == "GO"
        ));
        assert!(matches!(
            island.ipc("island", "activity-clear"),
            Some(Msg::ClearActivity)
        ));
        assert!(matches!(
            island.ipc("island", "shelf-add\t/tmp/test.txt"),
            Some(Msg::ShelfAddPath(p)) if p == "/tmp/test.txt"
        ));
        assert!(matches!(
            island.ipc("island", "pomo\t15"),
            Some(Msg::PomoIpc(s)) if s == "15"
        ));
        assert!(island.ipc("other", "tab").is_none());
    }

    #[test]
    fn pill_state_tracks_pomodoro_and_activity() {
        let mut island = Island::default();
        assert!(!island.pill_state().pomo_running);
        assert_eq!(island.pill_state().pomo_secs, 25 * 60);
        island.pomo_running = true;
        island.pomo_secs = 900;
        island.activity = Some(LiveActivity {
            title: "Build".into(),
            subtitle: "Release".into(),
            badge: "OK".into(),
        });
        let st = island.pill_state();
        assert!(st.pomo_running);
        assert_eq!(st.pomo_secs, 900);
        assert_eq!(st.activity.as_ref().unwrap().title, "Build");
    }

    /// The whole pill, as the bar draws it and as the island does while it opens
    /// and folds back, is as wide whatever it says: one drawn anew on one side
    /// only would jump as it takes the other's place (seen by the owner, 23/12).
    #[test]
    fn the_island_s_pill_is_as_wide_as_the_bar_s_whatever_it_says() {
        use cosmic::iced::core::renderer::Headless;
        use lume_shell_core::media::{Player, State};

        fn laid<M>(mut e: Element<'_, M>, renderer: &cosmic::Renderer) -> f32 {
            let mut tree = Tree::new(&e);
            let limits = layout::Limits::new(Size::ZERO, Size::new(1280.0, PILL_CONTENT_H));
            e.as_widget_mut().layout(&mut tree, renderer, &limits).size().width
        }

        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let look = Look::new(true, Color::from_rgb8(0x35, 0x84, 0xE4), 1.0);
        // No second of it goes by in the middle of the test.
        let later = chrono::Utc::now().timestamp() + 3600;
        let song = |title: &str, artist: &str| Player { title: title.into(), artist: artist.into(), stopped: false, ..Player::default() };
        let live = |badge: &str| LiveActivity { title: "Build".into(), subtitle: String::new(), badge: badge.into() };

        type Set = fn(&mut Island, &mut crate::services::Services, i64);
        let nothing: Set = |_, _, _| {};
        let focus: Set = |island, _, _| island.pomo_running = true;
        let cases: Vec<(&str, Set, Option<Player>, Option<LiveActivity>, Option<&'static str>)> = vec![
            ("screen", |_, sv, since| sv.sys.screenrec = Some(since), None, None, None),
            ("voice", |_, sv, since| sv.sys.voice = Some(since), None, None, None),
            ("transcribing", |_, sv, _| sv.sys.transcribing = true, None, None, None),
            ("activity", nothing, None, Some(live("")), None),
            ("activity, badge", nothing, None, Some(live("3 of 9")), None),
            ("song", nothing, Some(song("Ravel", "Argerich")), None, None),
            ("long song", focus, Some(song("Gaspard de la nuit, Scarbo", "Martha Argerich")), None, None),
            ("no artist", nothing, Some(song("Ravel", "")), None, None),
            ("focus", focus, None, None, None),
            ("wheel, focus", nothing, Some(song("Ravel", "Argerich")), None, Some("focus")),
            ("wheel, shelf", nothing, None, None, Some("shelf")),
            ("wheel, mirror", nothing, None, None, Some("mirror")),
            ("wheel, live", nothing, None, None, Some("live")),
        ];
        for style in [IslandStyle::default(), IslandStyle::Compact, IslandStyle::Notch] {
            for (name, set, player, activity, wheel) in &cases {
                let mut island = Island { shelf: Vec::new(), activity: activity.clone(), ..Island::default() };
                let mut sv = crate::services::Services::default();
                set(&mut island, &mut sv, later);
                let media = State { players: player.iter().cloned().collect(), active: player.as_ref().map(|_| 0) };
                let config = crate::topbar::TopbarConfig { island_enabled: true, island_style: style, ..Default::default() };
                sv.buds.connected = *name == "focus";
                let bar = crate::topbar::Topbar::scrolled_to(*wheel);
                let ctx = crate::topbar::Ctx {
                    sv: &sv,
                    media: &media,
                    island: island.pill_state(),
                    island_open: false,
                    applet_open: false,
                    open: Vec::new(),
                    island_morph: None,
                    look,
                    off: look.fg_subtle,
                    mark: look.accent,
                    least: 0.0,
                    base_look: look,
                    config,
                    now: chrono::Local::now(),
                };
                glass::bar_pill_is(None);
                laid(bar.dynamic_island(&ctx), &renderer);
                let there = glass::bar_pill_w().unwrap_or_else(|| panic!("{name}, {style:?}: no pill in the bar"));
                let shared = Shared { look, animations: false, config, sv: &sv, media: &media };
                let here = laid(island.compact_preview(&shared), &renderer);
                assert!((there - here).abs() < 0.01, "{name}, {style:?}: {there} in the bar, {here} in the island");
            }
        }
        // What it said was over as it slid: what stays beside the handle does
        // not stay off its place, and a pill to come does not slide from there.
        glass::edges_are_off((12.0, 12.0));
        glass::slides_from(12.0, 240.0);
        glass::pill_slides();
        let mut sv = crate::services::Services::default();
        sv.buds.connected = true;
        let config = crate::topbar::TopbarConfig { island_enabled: true, ..Default::default() };
        let ctx = crate::topbar::Ctx {
            sv: &sv,
            media: &State::default(),
            island: PillState::default(),
            island_open: false,
            applet_open: false,
            open: Vec::new(),
            island_morph: None,
            look,
            off: look.fg_subtle,
            mark: look.accent,
            least: 0.0,
            base_look: look,
            config,
            now: chrono::Local::now(),
        };
        laid(crate::topbar::Topbar::scrolled_to(None).dynamic_island(&ctx), &renderer);
        assert_eq!((glass::edges_off(), glass::slides_from(0.0, 200.0)), ((0.0, 0.0), None));
        // As it was, for the test after this one.
        said::bar_has(None, 1.0);
        glass::bar_pill_is(None);
    }

    #[test]
    fn art_cache_caps_entries_and_ignores_data_urls() {
        let mut island = Island::default();
        island.cache_art("data:image/png;base64,AAAA".into(), None);
        assert!(island.art_cache.is_empty());

        for i in 0..=ART_CACHE_CAP + 2 {
            let url = format!("https://example.com/art/{i}.jpg");
            island.cache_art(url, Some(PathBuf::from(format!("/tmp/art-{i}"))));
        }
        assert!(island.art_cache.len() <= ART_CACHE_CAP + 1);
        let latest = format!("https://example.com/art/{}.jpg", ART_CACHE_CAP + 2);
        assert!(island.art_cache.contains_key(&latest));
    }

    /// The glass island's accent is the user's on either glass, in either theme;
    /// the obsidian skin keeps its coral only opaque.
    #[test]
    fn the_glass_island_has_the_user_s_accent_on_either_tone() {
        let accent = Color::from_rgb8(0x35, 0x84, 0xE4);
        for theme_dark in [false, true] {
            let look = Look::new(theme_dark, accent, 0.84);
            for tone in [0.0, 1.0] {
                let t = Tokens::glass(&look, glass::IslandGlass { opacity: 0.71, tone });
                let user = look.accent;
                assert_eq!(t.accent, user, "theme dark {theme_dark}, tone {tone}");
                assert_eq!(Color { a: user.a, ..t.accent_soft }, user);
                if t.drawn_anew {
                    // What is played is in the ink, and a soft plate has no line.
                    assert_eq!((t.fill, t.accent_edge.a), (t.fg, 0.0));
                } else {
                    assert_eq!(t.fill, user);
                    assert_eq!(Color { a: user.a, ..t.accent_edge }, user);
                }
            }
        }
        let look = Look::new(false, accent, 0.84);
        let opaque = Tokens::new(&look, IslandSkin::Obsidian);
        if opaque.drawn_anew {
            assert!(!opaque.dark, "the theme's side, in the user's accent");
            assert_eq!(opaque.accent, look.accent);
            return;
        }
        assert_ne!(opaque.accent, look.accent, "the obsidian skin's own, opaque");
    }

    /// The island's media and activity ink (equalizer, media orb, activity logo)
    /// is the accent as written on the glass, the same as the island's labels
    /// (`Tokens::ink`), in either skin and theme; opaque, the obsidian skin and
    /// the dark frosted one keep the coral. The glass island's danger red and
    /// good green are the opaque skin's under its tone, and no accent's.
    #[test]
    fn the_glass_island_s_media_ink_is_the_accent_and_its_red_and_green_its_own() {
        let coral = Color::from_rgb8(0xFF, 0x6B, 0x63);
        let signals = |t: &Tokens| (t.red, t.red_soft, t.red_edge, t.good, t.good_soft, t.good_edge);
        for theme_dark in [false, true] {
            let mut by_accent = Vec::new();
            for accent in [Color::from_rgb8(0x07, 0x7E, 0xE4), Color::from_rgb8(0xFF, 0xD6, 0x0A)] {
                let look = Look::new(theme_dark, accent, 0.84);
                for tone in [0.0, 1.0] {
                    let g = glass::IslandGlass { opacity: 0.71, tone };
                    let t = Tokens::glass(&look, g);
                    for skin in [IslandSkin::Obsidian, IslandSkin::Frosted] {
                        assert_eq!(media_ink(&look, skin, Some(g)), t.ink, "{skin:?}, tone {tone}, theme dark {theme_dark}");
                    }
                    if !t.drawn_anew {
                        assert_eq!(t.ink, palette::accent_text(look.accent, g.dark()));
                    }
                    // The glass's tone says the side, whatever the theme's is.
                    let skin = if g.dark() {
                        Tokens::new(&Look { dark: true, ..look }, IslandSkin::Obsidian)
                    } else {
                        Tokens::new(&Look { dark: false, ..look }, IslandSkin::Frosted)
                    };
                    if t.drawn_anew {
                        // As near them as they read over anything.
                        for (ink, what) in [(t.red, "red"), (t.good, "green")] {
                            for behind in [Color::BLACK, Color::WHITE] {
                                let c = palette::contrast(ink, palette::atop(t.shell_bg, behind));
                                assert!(c >= 4.48, "{what} at tone {tone}, theme dark {theme_dark}, over {behind:?}: {c:.2}");
                            }
                        }
                    } else {
                        assert_eq!(signals(&t), signals(&skin), "tone {tone}, theme dark {theme_dark}");
                    }
                    by_accent.push(signals(&t));
                }
                for skin in [IslandSkin::Obsidian, IslandSkin::Frosted] {
                    let dark = skin == IslandSkin::Obsidian || theme_dark;
                    let opaque = match dark {
                        _ if kit::nevoa() => palette::accent_text(look.accent, theme_dark),
                        true => coral,
                        false => look.accent,
                    };
                    assert_eq!(media_ink(&look, skin, None), opaque, "{skin:?} opaque, theme dark {theme_dark}");
                }
            }
            assert_eq!(by_accent[..2], by_accent[2..], "the accent is not the red nor the green");
        }
    }

    /// On the glass, whatever the accent (the owner's blue, a light yellow, a
    /// deep violet), what is written in it reads on the glass's gray, and what
    /// is written on it reads on it (the Active button's label, the equalizer;
    /// Start/Pause and the shelf's hover); the blue keeps its white.
    #[test]
    fn on_the_glass_the_accent_reads_whatever_it_is() {
        let gray = |tone: f32| {
            let c = glass::IslandGlass { opacity: 1.0, tone }.card(0.0);
            Color { a: 1.0, ..c }
        };
        for (accent, white) in [(0x077EE4, true), (0xFFD60A, false), (0x4A2C82, true), (0x0088FF, true), (0x7E57C2, true)] {
            let accent = Color::from_rgb8((accent >> 16) as u8, (accent >> 8) as u8, accent as u8);
            for tone in [0.0, 1.0] {
                let look = Look::new(tone >= 0.5, accent, 0.84);
                let t = Tokens::glass(&look, glass::IslandGlass { opacity: 0.71, tone });
                assert!(palette::contrast(t.ink, gray(tone)) >= 3.0, "{accent:?} written at tone {tone}: {}", palette::contrast(t.ink, gray(tone)));
                let on = palette::on_accent(t.accent);
                assert!(palette::contrast(on, t.accent) >= palette::ON_ACCENT_CONTRAST, "{accent:?}");
                assert_eq!(on == Color::WHITE, white, "{accent:?}");
            }
        }
    }

    /// On the dark glass a deep accent's on buttons take the ink, by degrees:
    /// through the tone from light to dark and through a ramp of accents (a
    /// violet's lightness, the grays), no step jumps. The owner's blue and the
    /// factory violet keep their own on either glass.
    #[test]
    fn a_deep_accent_s_on_buttons_show_on_the_dark_glass_by_degrees() {
        let rgb = |h: u32| Color::from_rgb8((h >> 16) as u8, (h >> 8) as u8, h as u8);
        let far = |a: Color, b: Color| (a.r - b.r).abs().max((a.g - b.g).abs()).max((a.b - b.b).abs());
        let on = |accent: Color, tone: f32| {
            let t = Tokens::glass(&Look::new(true, accent, 0.84), glass::IslandGlass { opacity: 0.71, tone });
            (t.accent_soft, t.accent_edge, t.ink)
        };
        let anew = kit::nevoa();
        // The owner's blue and the factory swatches: their own, at any tone.
        for h in [0x077EE4, 0x7E57C2, 0x0088FF, 0x3E86BE, 0xE91E63, 0x607D8B] {
            for i in 0..=50 {
                let (soft, edge, _) = on(rgb(h), i as f32 / 50.0);
                assert_eq!(Color { a: 1.0, ..soft }, rgb(h), "#{h:06X}");
                assert!(anew || Color { a: 1.0, ..edge } == rgb(h), "#{h:06X}");
            }
        }
        // All deep and on the dark glass: the ink's, with a stronger edge.
        let (soft, edge, ink) = on(rgb(0x4A2C82), 1.0);
        assert!(far(Color { a: 1.0, ..soft }, Color { a: 1.0, ..ink }) < 1e-6, "{soft:?} {ink:?}");
        assert!(anew || far(Color { a: 1.0, ..edge }, Color { a: 1.0, ..ink }) < 1e-6 && edge.a > 0.34 + 0.39);
        let (black_soft, _, _) = on(rgb(0x000000), 1.0);
        assert!(far(Color { a: 1.0, ..black_soft }, Color::BLACK) > 0.4, "black's on buttons show");
        // No jump: along the tone, and along ramps of accents. The violet
        // runs from black past #4A2C82 up to a light #9155FF, so it crosses
        // the whole blend; there it keeps its own again.
        let violet = |l: f32| Color::from_rgb(0.29 * l, 0.17 * l, (0.51 * l).min(1.0));
        let gray = |l: f32| Color::from_rgb(l, l, l);
        let (light, _, _) = on(violet(1.96), 1.0);
        assert_eq!(Color { a: 1.0, ..light }, violet(1.96), "a light violet keeps its own");
        for (ramp, n) in [(&violet as &dyn Fn(f32) -> Color, 196), (&gray, 100)] {
            for i in 0..=n {
                let accent = ramp(i as f32 * 0.01);
                for j in 0..50 {
                    let (a, b) = (on(accent, j as f32 / 50.0), on(accent, (j + 1) as f32 / 50.0));
                    assert!(far(a.0, b.0) < 0.05 && far(a.1, b.1) < 0.05, "tone {j}/50, {accent:?}");
                }
                if i < n {
                    let (a, b) = (on(accent, 1.0), on(ramp((i + 1) as f32 * 0.01), 1.0));
                    assert!(far(a.0, b.0) < 0.08 && far(a.1, b.1) < 0.08 && (a.1.a - b.1.a).abs() < 0.08, "ramp step {i}");
                }
            }
        }
    }

    /// In the set `nevoa`, all that is written on the island and on its cards
    /// reads on either side, over the card made opaque; no edge of it has a
    /// colour, whatever is playing; and none of its plates has a line of its own.
    #[test]
    fn in_nevoa_the_island_reads_and_its_edge_is_neutral() {
        if !kit::nevoa() {
            return;
        }
        for dark in [false, true] {
            let look = Look::new(dark, Color::from_rgb8(0x35, 0x84, 0xE4), 1.0);
            let g = glass::IslandGlass { opacity: 0.74, tone: if dark { 1.0 } else { 0.0 } };
            for (t, name) in [(Tokens::of(&look, IslandSkin::Frosted, Some(g)), "glass"), (Tokens::of(&look, IslandSkin::Frosted, None), "whole")] {
                let sheet = Color { a: 1.0, ..t.shell_bg };
                let grounds = [sheet, palette::atop(t.card_bg, sheet), palette::atop(t.ctl_bg, palette::atop(t.card_bg, sheet))];
                for (ink, least, what) in [(t.fg, 4.5, "fg"), (t.sec, 4.4, "sec"), (t.ter, 4.4, "ter"), (t.quiet, 4.4, "quiet")] {
                    for (n, ground) in grounds.iter().enumerate() {
                        let c = palette::contrast(ink, *ground);
                        assert!(c >= least, "{name}, dark {dark}: {what} on ground {n}: {c:.2}");
                    }
                }
                let edge = t.shell_edge;
                assert!((edge.r - edge.g).abs() < 0.03 && (edge.g - edge.b).abs() < 0.03, "{name}, dark {dark}: {edge:?}");
                assert_eq!([t.edge.a, t.edge_soft.a, t.divider.a, t.accent_edge.a, t.good_edge.a, t.red_edge.a], [0.0; 6]);
                let shape = Shape { w: 468.0, h: 236.0, r: 26.0, y: 0.0, dx: 0.0, p: 1.0 };
                let coat = Coat {
                    bg: t.shell_bg,
                    edge,
                    shadow: t.shell_shadow,
                    accent: t.accent,
                    dark,
                    ambient: true,
                    notch: false,
                    tone: g.tone,
                    neutral: true,
                    handle: glass::Handle::of(Some(g), dark),
                    ..glass_coat(true)
                };
                assert_eq!(coat.at(&shape, 1.0, 0.625).1, Border { radius: 26.0.into(), width: 0.625, color: edge });
            }
        }
    }

    /// In the set `nevoa` without the glass, the island is on the side of the
    /// pill it comes out of (`Topbar::dynamic_island`), the theme's, in either
    /// skin: the sheet, its line, what is written, the bars of the sound and
    /// the dormant handle.
    #[test]
    fn in_nevoa_without_glass_the_island_is_on_its_pill_s_side() {
        if !kit::nevoa() {
            return;
        }
        for dark in [false, true] {
            let look = Look::new(dark, Color::from_rgb8(0x35, 0x84, 0xE4), 1.0);
            for skin in [IslandSkin::Obsidian, IslandSkin::Frosted] {
                let t = Tokens::of(&look, skin, None);
                assert_eq!(t.dark, dark, "{skin:?}");
                assert_eq!((t.shell_bg, t.shell_edge), (look.sheet.solid, palette::atop(look.sheet.line, look.sheet.solid)));
                assert_eq!((t.fg, t.sec), (look.fg, look.fg_subtle));
                assert_eq!(media_ink(&look, skin, None), t.ink);
                assert_eq!(glass::Handle::of(None, t.dark).fill, t.shell_bg);
            }
        }
    }

    /// In the set `nevoa` what is on is told from what is off at rest, under the
    /// pointer and held: a tab by its plate, a length of the focus session by
    /// its thumb, and the camera's light, whose held plates are one gray, by its
    /// symbol, which reads on each.
    #[test]
    fn in_nevoa_what_is_on_is_told_from_what_is_off() {
        use lume_ui::shell::button::{Kind, Look as Plate};
        if !kit::nevoa() {
            return;
        }
        for dark in [false, true] {
            let look = Look::new(dark, Color::from_rgb8(0x35, 0x84, 0xE4), 1.0);
            let g = glass::IslandGlass { opacity: 0.92, tone: if dark { 1.0 } else { 0.0 } };
            for t in [Tokens::of(&look, IslandSkin::Obsidian, None), Tokens::of(&look, IslandSkin::Obsidian, Some(g))] {
                let track = palette::atop(t.well, t.shell_bg);
                let [on, on_hover, on_pressed] = t.row_on().map(|c| palette::atop(c, track));
                assert!(on != track && on_hover != palette::atop(t.well, track) && on != on_pressed, "dark {dark}: a tab");
                let p = t.p.on_card();
                let c = &p.control;
                assert!(c.track != c.thumb && c.line.a > 0.0, "dark {dark}: a length");
                let (lit, dull) = (Plate::new(Kind::Chosen, &p), Plate::new(Kind::Neutral, &p));
                assert_ne!(lit.icon, dull.icon, "dark {dark}: the light's symbol");
                let card = palette::atop(t.card_bg, Color { a: 1.0, ..t.shell_bg });
                let c = palette::contrast(t.mark_on(t.mark_well()), palette::atop(t.mark_well(), card));
                assert!(c >= 2.98, "dark {dark}: an activity's symbol: {c:.2}");
                for plate in [lit.rest, lit.hover, lit.pressed].concat() {
                    let c = palette::contrast(lit.icon, palette::atop(plate, card));
                    assert!(c >= 2.98, "dark {dark}: the light's symbol: {c:.2}");
                }
            }
        }
    }

    /// On the glass as clear as the pill, what is written on the open island
    /// reads over anything behind it, on the sheet and on its cards, before
    /// lume-comp does a thing for it.
    #[test]
    fn in_nevoa_the_open_island_reads_over_black_and_white() {
        if !kit::nevoa() {
            return;
        }
        for dark in [false, true] {
            let look = Look::new(dark, Color::from_rgb8(0x35, 0x84, 0xE4), 1.0);
            let g = glass::IslandGlass { opacity: 0.74, tone: if dark { 1.0 } else { 0.0 } };
            let t = Tokens::of(&look, IslandSkin::Obsidian, Some(g));
            for behind in [Color::BLACK, Color::WHITE] {
                let sheet = palette::atop(t.shell_bg, behind);
                assert!((sheet.r - palette::atop(g.card(0.0), behind).r).abs() < 1e-3, "as clear as Settings has it");
                for (ground, on) in [(sheet, "the sheet"), (palette::atop(t.card_bg, sheet), "a card")] {
                    for (ink, what) in [(t.fg, "fg"), (t.sec, "sec"), (t.ter, "ter"), (t.quiet, "quiet")] {
                        let c = palette::contrast(ink, ground);
                        assert!(c >= 4.5, "dark {dark}, over {behind:?}: {what} on {on}: {c:.2}");
                    }
                }
            }
        }
    }

    /// As clear as the owner has it, and as from the factory: over black and
    /// over white, what is in the accent on the open island, whatever that is,
    /// and what its buttons say, at rest, under the pointer and held.
    #[test]
    fn in_nevoa_the_island_s_marks_and_buttons_read_as_clear_as_it_is() {
        use lume_ui::shell::button::{Kind, Look as Plate};
        if !kit::nevoa() {
            return;
        }
        let accents = [0x006ECE, 0x3584E4, 0xFFCC00, 0x202060_u32].map(|c| Color::from_rgb8((c >> 16) as u8, (c >> 8) as u8, c as u8));
        for (dark, opacity) in [(false, 0.74), (true, 0.74), (false, 0.92), (true, 0.92)] {
            for accent in accents {
                let look = Look::new(dark, accent, 1.0);
                let g = glass::IslandGlass { opacity, tone: if dark { 1.0 } else { 0.0 } };
                let t = Tokens::of(&look, IslandSkin::Obsidian, Some(g));
                // From the factory they are as drawn.
                let veils = |c: &palette::ControlColors| [c.fill, c.hover, c.pressed, c.row_on, c.row_on_hover, c.row_on_pressed].map(|c| c.a);
                if opacity == 0.92 {
                    assert_eq!(veils(&t.p.control), veils(&look.control), "dark {dark}");
                }
                // What is chosen, held and under the pointer are three, and so is
                // a button held, under the pointer and at rest.
                let (on, c) = (t.row_on(), &t.p.control);
                println!("dark {dark}, {opacity}: chosen {:.4}, held {:.4}, pointed {:.4}; button {:.4} {:.4} {:.4}", on[0].a, t.veil_pressed.a, t.veil_hover.a, c.top.a, c.hover.a, c.pressed.a);
                for (what, [most, some, least]) in [("a row", [on[0], t.veil_pressed, t.veil_hover]), ("a button", [c.pressed, c.hover, c.top])] {
                    let apart = [(most, some), (some, least), (most, least)].map(|(a, b)| (a.a - b.a).abs());
                    assert!(least.a > 0.009 && apart.iter().all(|d| *d > 0.009), "{what}, dark {dark}, {opacity}: {apart:?}");
                    // Drawn, a chosen row that is held is the strongest; on the
                    // clear dark glass it is the chosen one, for it is what stays.
                    if dark && opacity == 0.74 {
                        assert!(most.a > some.a && some.a > least.a, "{what}: {most:?} {some:?} {least:?}");
                    }
                }
                for behind in [Color::BLACK, Color::WHITE] {
                    let sheet = palette::atop(t.shell_bg, behind);
                    let card = palette::atop(t.card_bg, sheet);
                    let reads = |ink: Color, ground: Color, least: f64, what: &str| {
                        let c = palette::contrast(ink, ground);
                        assert!(c >= least - 0.02, "{what}, dark {dark}, {opacity}, {accent:?}, over {behind:?}: {c:.2}");
                    };
                    reads(media_ink(&look, IslandSkin::Obsidian, Some(g)), sheet, 3.0, "the equalizer");
                    reads(t.ink, card, 3.0, "a mark on a card");
                    reads(t.mark_on(t.mark_well()), palette::atop(t.mark_well(), card), 3.0, "an activity's");
                    for row in t.row_on() {
                        reads(t.mark_on(t.row_on()[2]), palette::atop(row, card), 3.0, "an output's check");
                        reads(t.fg, palette::atop(row, card), 4.5, "an output's name");
                    }
                    let field = palette::atop(t.ctl_bg, card);
                    reads(t.hint_ink(), field, 4.6, "what an empty scratchpad says");
                    reads(t.fg, field, 4.6, "what is written in it");
                    // The tabs: the chosen one, its number too, and one pointed at.
                    let track = palette::atop(t.well, sheet);
                    for plate in t.row_on().into_iter().chain([t.veil_hover, t.veil_pressed]) {
                        reads(t.fg, palette::atop(plate, track), 4.6, "a tab's name");
                    }
                    for plate in [Color::TRANSPARENT, t.veil_hover, t.veil_pressed] {
                        reads(t.tab_ink(), palette::atop(plate, track), 4.6, "a tab that is not chosen");
                    }
                    let p = t.p.on_card();
                    let c = &p.control;
                    reads(p.fg, palette::atop(c.thumb, palette::atop(c.track, card)), 4.5, "the length in use");
                    assert!(c.thumb.a > 0.0 && c.track.a > 0.0 && c.row_on.a > 0.0, "dark {dark}, {opacity}");
                    for kind in [Kind::Neutral, Kind::Chosen, Kind::Good, Kind::Stop] {
                        let b = Plate::new(kind, &p);
                        for plate in [b.rest, b.hover, b.pressed].concat() {
                            reads(b.ink, palette::atop(plate, card), 4.5, &format!("{kind:?}'s label"));
                            reads(b.icon, palette::atop(plate, card), 3.0, &format!("{kind:?}'s symbol"));
                            if matches!(kind, Kind::Good | Kind::Stop) {
                                assert!(has_hue(b.icon), "{kind:?}'s symbol, dark {dark}, {opacity}: {:?}", b.icon);
                                if !dark {
                                    assert!(has_hue(b.ink), "{kind:?}'s label, {opacity}: {:?}", b.ink);
                                    reads(b.ink, palette::atop(plate, card), 4.6, &format!("{kind:?}'s label"));
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// On the dark glass as clear as the pill a file's plate and its buttons'
    /// make the plate of a button straight on a card, no more; anywhere else
    /// they are as drawn.
    #[test]
    fn in_nevoa_a_file_s_buttons_are_no_lighter_than_a_card_s() {
        if !kit::nevoa() {
            return;
        }
        for dark in [false, true] {
            let look = Look::new(dark, Color::from_rgb8(0x35, 0x84, 0xE4), 1.0);
            for opacity in [Some(0.74), Some(0.86), None] {
                let g = opacity.map(|opacity| glass::IslandGlass { opacity, tone: if dark { 1.0 } else { 0.0 } });
                let t = Tokens::of(&look, IslandSkin::Obsidian, g);
                let c = t.p.control;
                let whole = Parked { bg: c.fill, top: c.top, base: c.base, hover: c.hover, pressed: c.pressed };
                if !dark || opacity != Some(0.74) {
                    assert_eq!(t.parked, whole, "dark {dark}, {opacity:?}");
                    continue;
                }
                assert!((t.parked.bg.a - whole.bg.a / 3.0).abs() < 1e-6);
                let of = t.parked.buttons(t.p).control;
                for (its, card_s) in [(of.top, c.top), (of.base, c.base), (of.hover, c.hover), (of.pressed, c.pressed)] {
                    let both = palette::atop(its, t.parked.bg);
                    assert!(its.a > 0.0 && (both.a - card_s.a).abs() < 1e-6, "{both:?}, {card_s:?}");
                }
            }
        }
    }

    /// With nothing playing, the Control Center and Whisper say their whole
    /// names, at the size as built and at 18: it is the output's that is cut.
    #[test]
    fn in_nevoa_at_a_large_letter_the_control_center_says_its_name() {
        use cosmic::iced::core::{layout, renderer::Headless, widget::Tree};
        kit::again_at_18(module_path!(), "in_nevoa_at_a_large_letter_the_control_center_says_its_name");
        if !kit::nevoa() {
            return;
        }
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let t = Tokens::of(&Look::new(false, Color::BLACK, 1.0), IslandSkin::Obsidian, None);
        // The sheet's sides and the card's.
        const ROOM: f32 = EXPANDED_W - 2.0 * 14.0 - 2.0 * 12.0;
        for voice_on in [false, true] {
            let wide = |room: f32| {
                let mut e = quick(t, "Galaxy Buds3 Pro", voice_on);
                let mut tree = Tree::new(&e);
                let all = e.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, Size::new(room, 200.0)));
                let ([left, center], line) = (all.children().first_chunk().unwrap(), &all.children()[0].children()[0]);
                let [sink, whisper] = line.children().first_chunk().unwrap();
                assert!(sink.bounds().width + 8.0 <= whisper.bounds().x + 0.01, "{sink:?} {whisper:?}");
                assert!(left.bounds().x + line.bounds().x + whisper.bounds().x + whisper.bounds().width + 8.0 <= center.bounds().x + 0.01);
                assert!(center.bounds().x + center.bounds().width <= room + 0.01, "{center:?} in {room}");
                [sink, whisper, center].map(|n| n.size().width)
            };
            let ([sink, whisper, center], whole) = (wide(ROOM), wide(2000.0));
            println!("quick, voice {voice_on}, letter {}: {sink} {whisper} {center} of {whole:?}", lume_ui::text::scale());
            assert_eq!([whisper, center], [whole[1], whole[2]]);
            // Its symbol and a good part of its name.
            assert!(sink > 72.0, "{sink}");
            if lume_ui::text::scale() <= 1.0 {
                assert_eq!(sink, whole[0]);
            }
        }
    }

    /// At 13 px it is as tall as it was, and it grows with the letters: a
    /// surface's height at rest is not of its motion.
    #[test]
    fn in_nevoa_the_mirror_grows_only_for_larger_letters() {
        if !kit::nevoa() {
            return;
        }
        assert_eq!(mirror_room(1.0), (true, MIRROR_H), "as it is at 13");
        let mut last = MIRROR_H;
        for size in [14.0, 15.0, 16.0, 17.0, 18.0, 20.0] {
            let (abreast, tall) = mirror_room(size / 13.0);
            println!("letters of {size}: abreast {abreast}, {tall} tall");
            assert!(tall >= last && tall <= 230.0, "{size}: {tall}");
            last = tall;
        }
        assert!(!mirror_room(18.0 / 13.0).0, "one under the other");
    }

    /// Out of the dormant handle the capsule starts with the very colours the
    /// handle is drawn in (`idle_pill.rs`), so that the one takes the other's
    /// place without a blink.
    #[test]
    fn the_capsule_starts_in_the_handle_s_colours() {
        let shape = Shape { w: 48.0, h: 8.0, r: 4.0, y: 0.0, dx: 0.0, p: 0.0 };
        for tone in [0.0, 1.0] {
            let g = glass::IslandGlass { opacity: 0.74, tone };
            let handle = glass::Handle::of(Some(g), tone >= 0.5);
            assert_eq!(handle.fill.a, 1.0);
            assert!(palette::contrast(palette::atop(handle.ink, handle.fill), handle.fill) >= 4.5);
            let coat = Coat { notch: false, bg: g.card(0.0), edge: g.rim(), tone, handle, ..glass_coat(false) };
            let (bg, border, shadow) = coat.at(&shape, 0.0, 0.625);
            assert_eq!((bg, border.color, border.width, shadow.color.a), (handle.fill, handle.edge, 0.75, 0.0));
        }
    }

    fn glass_coat(live: bool) -> Coat {
        let g = glass::IslandGlass { opacity: 0.26, tone: 1.0 };
        Coat {
            bg: g.card(0.0),
            edge: g.rim(),
            shadow: Color::from_rgba(0.0, 0.0, 0.0, 0.3),
            accent: Color::WHITE,
            obsidian: false,
            dark: true,
            ambient: false,
            live,
            notch: true,
            glass: true,
            tone: g.tone,
            neutral: false,
            handle: glass::Handle::TODAY,
            pill_shadow: None,
        }
    }

    /// Opened from the dormant handle, the glass island grows out of its
    /// opaque fill into its own card, which stays as clear as Settings says;
    /// its rim is a physical pixel at any scale.
    #[test]
    fn the_glass_card_keeps_its_opacity_out_of_the_handle() {
        let shape = |p: f32| Shape { w: 468.0, h: 236.0, r: 26.0, y: 0.0, dx: 0.0, p };
        let (bg, border, _) = glass_coat(false).at(&shape(1.0), 1.0, 0.5);
        assert!((bg.a - 0.26).abs() < 1e-6, "{bg:?}");
        assert!((border.width - 0.5).abs() < 1e-6);
        let (bg, ..) = glass_coat(false).at(&shape(0.0), 0.0, 0.5);
        assert!((bg.a - 1.0).abs() < 1e-6, "the handle is opaque: {bg:?}");
        let (bg, border, _) = glass_coat(true).at(&shape(0.5), 0.5, 1.0 / 1.5);
        assert!((bg.a - 0.26).abs() < 1e-6);
        assert!((border.width - 1.0 / 1.5).abs() < 1e-6);
    }

    /// The owner's motion (F73), frame by frame at 60 Hz: opening, folding
    /// back, and the pill out of the handle and into it, in every physics.
    /// The look has no say in it: the same in either set, and as it was before
    /// `nevoa`. How many frames, and the sum of what is drawn along them.
    #[test]
    fn the_island_moves_as_approved_in_either_look() {
        let mut got = Vec::new();
        for physics in [IslandPhysics::Ios, IslandPhysics::Snappy, IslandPhysics::Reduced] {
            for notch in [false, true] {
                let (dormant, live) = (Pill::dormant(notch), Pill::live(notch));
                for (mut morph, back) in [
                    (Morph::open(live, 468.0, 5.0, physics, Feel::of(physics), true), live),
                    (Morph::open(dormant, 448.0, 5.0, physics, Feel::of(physics), true), dormant),
                    (Morph::grow(dormant, live, Feel::pill(physics), true), dormant),
                ] {
                    let mut now = std::time::Instant::now();
                    for closing in [false, true] {
                        if closing {
                            morph.close(back);
                        }
                        let (mut frames, mut sum) = (0, [0.0f64; 4]);
                        while morph.is_moving() {
                            now += Duration::from_secs_f64(1.0 / 60.0);
                            morph.advance(now, 236.0);
                            let s = morph.shape(236.0);
                            for (of, v) in sum.iter_mut().zip([s.w, s.h, s.r + s.y + s.p, morph.fades().0 + morph.fades().1]) {
                                *of += f64::from(v);
                            }
                            frames += 1;
                            assert!(frames < 600, "never at rest");
                        }
                        got.push((frames, sum.map(|v| v.round() as i64)));
                    }
                }
            }
        }
        assert_eq!(got, APPROVED, "{got:?}");
    }

    /// Taken on 651e1083, before any of `nevoa` was here.
    const APPROVED: &[(i32, [i64; 4])] = &[
        (44, [18918, 8915, 1321, 41]), (23, [6048, 1510, 488, 19]), (45, [17460, 8994, 1353, 42]),
        (25, [2794, 1108, 526, 21]), (38, [7609, 7972, 757, 33]), (25, [1951, 1195, 478, 19]),
        (44, [18918, 8915, 1294, 41]), (23, [6048, 1510, 412, 19]), (45, [17501, 8994, 1272, 42]),
        (25, [2920, 1108, 274, 21]), (38, [7635, 7972, 570, 33]), (25, [2074, 1195, 213, 19]),
        (44, [19213, 9182, 1332, 40]), (28, [7119, 1619, 584, 24]), (44, [17446, 9051, 1332, 40]),
        (24, [3134, 1328, 521, 19]), (38, [7621, 7989, 757, 33]), (25, [1943, 1186, 478, 19]),
        (44, [19213, 9182, 1309, 40]), (28, [7119, 1619, 489, 24]), (44, [17481, 9051, 1262, 40]),
        (24, [3247, 1328, 294, 19]), (38, [7647, 7989, 570, 33]), (25, [2067, 1186, 213, 19]),
        (2, [936, 472, 64, 2]), (1, [220, 30, 19, 1]), (2, [896, 472, 64, 2]),
        (1, [48, 8, 19, 1]), (38, [7609, 7972, 757, 33]), (25, [1951, 1195, 478, 19]),
        (2, [936, 472, 64, 2]), (1, [220, 30, 15, 1]), (2, [896, 472, 64, 2]),
        (1, [54, 8, 7, 1]), (38, [7635, 7972, 570, 33]), (25, [2074, 1195, 213, 19]),
    ];

    /// The end of the way back, as it is seen: the island's window over the
    /// bar's, whichever of them draws first and with either a frame late. The
    /// pill is one card all along: no frame of two, nor of none (seen by the
    /// owner as a blink, 23/12: with one card at once in the place of the other
    /// there was a frame of both).
    #[test]
    fn the_pill_does_not_blink_as_the_bar_takes_it_back() {
        use cosmic::iced::core::renderer::{Headless, Style};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};

        // Room for all of the open island: with less, what is over it goes.
        const SIZE: Size = Size::new(504.0, 60.0);
        const OPEN_H: f32 = 50.0;
        const FRAMES: usize = 160;
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut r = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        // How much a frame of a window hides at the place of the card alone,
        // and at the place of what is written on it.
        let mut frame = |view: Element<'_, Msg>, cache: Cache, now: Instant, said: &mut Vec<Msg>| {
            let mut ui = UserInterface::build(view, SIZE, cache, &mut r);
            let event = Event::Window(window::Event::RedrawRequested(now));
            let _ = ui.update(&[event], mouse::Cursor::Unavailable, &mut r, &mut cosmic::iced::core::clipboard::Null, said);
            let style = Style { icon_color: Color::BLACK, text_color: Color::BLACK, scale_factor: 1.0 };
            let mut on = |ground: Color| {
                ui.draw(&mut r, &cosmic::Theme::dark(), &style, mouse::Cursor::Unavailable);
                let shot = r.screenshot(Size::new(SIZE.width as u32, SIZE.height as u32), 1.0, ground);
                [190usize, 252].map(|x| f32::from(shot[(19 * SIZE.width as usize + x) * 4]) / 255.0)
            };
            let (black, white) = (on(Color::BLACK), on(Color::WHITE));
            let hidden = [0, 1].map(|n| 1.0 - (white[n] - black[n]));
            let hidden = [hidden[0], hidden[1], black[1]];
            (hidden, ui.into_cache())
        };
        let ink = || -> Element<'static, Msg> {
            let ink = container(widget::Space::new().width(40).height(10)).class(cosmic::style::Container::Custom(Box::new(|_| {
                container::Style { background: Some(Color::BLACK.into()), ..Default::default() }
            })));
            container(ink).width(220).height(30).align_x(Alignment::Center).align_y(Alignment::Center).into()
        };
        let none = Shadow::default();
        let cases = [0.2, 0.74, 1.0].into_iter().flat_map(|opacity| [(opacity, true), (opacity, false)]);
        for (opacity, island_first) in cases {
            let glass = glass::IslandGlass { opacity, tone: 0.0 };
            let live = Pill::live(false);
            let physics = IslandPhysics::Ios;
            let mut now = Instant::now();
            let mut morph = Morph::open(live, 468.0, 5.0, physics, Feel::of(physics), true);
            while morph.is_moving() {
                now += Duration::from_millis(16);
                morph.advance(now, OPEN_H);
            }
            glass::opened();
            morph.close(live);
            let morph = Cell::new(morph);
            let mut covers = true;
            let (mut islands, mut bars) = (Cache::default(), Cache::default());
            let (mut island_seen, mut bar_seen) = (Vec::new(), Vec::new());
            let mut folded = None;
            for n in 0..FRAMES {
                now += Duration::from_millis(16);
                let mut said = Vec::new();
                let shown = covers;
                for turn in [island_first, !island_first] {
                    if turn {
                        let coat = Coat { notch: false, bg: glass.card(0.0), edge: glass.card(0.0), shadow: Color::TRANSPARENT, tone: 0.0, ..glass_coat(true) };
                        let open = widget::Space::new().width(468).height(OPEN_H).into();
                        let clip = MorphClip { children: [open, ink()], width: 468.0, top: 5.0, coat, morph: &morph };
                        let view = container(Element::new(clip)).width(Length::Fill).align_x(Alignment::Center).padding(Padding { top: 5.0, ..Padding::ZERO });
                        let (hidden, cache) = frame(view.into(), std::mem::take(&mut islands), now, &mut said);
                        islands = cache;
                        island_seen.push(hidden);
                    } else {
                        let border = Border { radius: 15.0.into(), ..Default::default() };
                        let pill = PillGrow {
                            id: cosmic::iced::core::widget::Id::new("pill"),
                            content: ink(),
                            coat: PillCoat { bg: glass.card(0.0), border, shadow: none, hairline: false },
                            lens: !shown,
                            tone: 0.0,
                            notch: false,
                            grow_at: None,
                            leaving: false,
                            gone_w: 88.0,
                            animated: true,
                            physics,
                            on_gone: Msg::Tick,
                        };
                        let pill: Element<'_, Msg> = if shown { widget::Space::new().width(220).height(30).into() } else { pill.into() };
                        let view = container(pill).width(Length::Fill).align_x(Alignment::Center).padding(Padding { top: 4.0, ..Padding::ZERO });
                        let (hidden, cache) = frame(view.into(), std::mem::take(&mut bars), now, &mut said);
                        bars = cache;
                        bar_seen.push(hidden);
                    }
                }
                if said.iter().any(|m| matches!(m, Msg::Morph(Told::Collapsed))) {
                    covers = false;
                    folded = Some(n);
                }
            }
            let folded = folded.expect("it folded back");
            assert!(island_seen.last().unwrap()[0] < 0.01, "nothing is left of the island's");
            for (late_island, late_bar) in [(0, 0), (1, 0), (0, 1)] {
                let (mut last, mut going) = ([opacity, 1.0], 0.0);
                for n in folded..FRAMES {
                    let (island, bar) = (island_seen[n - late_island], bar_seen[n - late_bar]);
                    let seen = [0, 1].map(|at| 1.0 - (1.0 - island[at]) * (1.0 - bar[at]));
                    let told = format!("{opacity}, island first {island_first}, late {late_island} {late_bar}, frame {}: {last:?} {seen:?}", n - folded);
                    assert!((seen[0] - opacity).abs() < 0.06, "the card: {told}");
                    // Off the straight line from the frame before to the next:
                    // two shades of 255, over a ground 160 away from the card.
                    let goes = seen[0] - last[0];
                    assert!((goes - going).abs() / 2.0 * 160.0 < 2.0, "the card steps: {told}");
                    going = goes;
                    // Black on a light card, over a white ground.
                    let ink = island[2] + (1.0 - island[1]) * (bar[2] + (1.0 - bar[1]));
                    assert!(ink < 0.2, "what is written: {ink} {told}");
                    last = seen;
                }
            }
            glass::opened();
        }
    }

    /// Today's colours, opaque and on the glass, with an accent of the shell's
    /// and a deep one: what they were on 651e1083, before any of `nevoa` was
    /// here, to the 8 bits they are drawn in. A number a case.
    #[test]
    fn today_the_island_has_the_colours_it_had() {
        if kit::nevoa() {
            return;
        }
        let of = |t: &Tokens| {
            let colors = [
                t.shell_bg, t.shell_edge, t.shell_shadow, t.card_bg, t.card_hover, t.ctl_bg, t.ctl_hover, t.well, t.edge, t.edge_soft,
                t.divider, t.sh_card.color, t.sh_btn.color, t.sh_play.color, t.fg, t.sec, t.ter, t.track, t.fill, t.play_bg, t.play_fg,
                t.accent, t.ink, t.accent_soft, t.accent_edge, t.good, t.good_soft, t.good_edge, t.red, t.red_soft, t.red_edge,
                t.veil_hover, t.veil_pressed,
            ];
            colors.iter().flat_map(|c| [c.r, c.g, c.b, c.a]).fold(0xCBF2_9CE4_8422_2325u64, |h, v| {
                (h ^ (v * 255.0).round() as u64).wrapping_mul(0x100_0000_01B3)
            })
        };
        let mut got = Vec::new();
        for accent in [Color::from_rgb8(0x07, 0x7E, 0xE4), Color::from_rgb8(0x4A, 0x2C, 0x82)] {
            for dark in [false, true] {
                let look = Look::new(dark, accent, 0.84);
                for skin in [IslandSkin::Obsidian, IslandSkin::Frosted] {
                    got.push(of(&Tokens::new(&look, skin)));
                }
                for tone in [0.0, 0.5, 1.0] {
                    got.push(of(&Tokens::glass(&look, glass::IslandGlass { opacity: 0.74, tone })));
                }
            }
        }
        assert_eq!(got, COLOURS, "{got:?}");
    }

    const COLOURS: &[u64] = &[
        0x9592_619C_B917_4A95, 0xE71E_BC4F_6ACE_931C, 0x8ED4_3611_E008_938A, 0x6EE4_43C3_9EF4_A955, 0x85CD_7598_7447_F207,
        0x9592_619C_B917_4A95, 0x3D80_6460_4A9B_41BB, 0x8ED4_3611_E008_938A, 0x6EE4_43C3_9EF4_A955, 0x85CD_7598_7447_F207,
        0x9592_619C_B917_4A95, 0x1ECC_A1F6_F070_BA21, 0x63F8_3A7C_A96F_1B0F, 0x23F6_F649_1343_84A7, 0x8D9D_09C7_A09F_D4C4,
        0x9592_619C_B917_4A95, 0xFFF6_6D96_1511_2A3E, 0x63F8_3A7C_A96F_1B0F, 0x23F6_F649_1343_84A7, 0x8D9D_09C7_A09F_D4C4,
    ];
}
