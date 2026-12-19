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
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::overlay;
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, mouse};
use cosmic::iced::keyboard::{Key, key::Named};
use cosmic::iced::widget::{column, row, text::Wrapping};
use cosmic::iced::{Alignment, Background, Border, Color, ContentFit, Event, Length, Padding, Point, Rectangle, Shadow, Size, Subscription, Vector, window};
use cosmic::widget::text_editor::{self, Binding};
use cosmic::widget::{self, container, image, mouse_area, svg};
use lume_shell_core::{audio, caffeine, detached, hypr, media, notifications};
use lume_ui::text::{self as ui_text, Style as TextStyle};
use serde::{Deserialize, Serialize};

use super::{Cx, Placement, Screen, Shared, Surface, kit, run};
use crate::topbar::{IslandPhysics, IslandSkin, IslandStyle};
use crate::{Look, Message, glyphs};

const WIDTH: f32 = 504.0;
const EXPANDED_W: f32 = 468.0;
const MAX_HEIGHT: f32 = 520.0;
const RADIUS: f32 = 26.0;
const CARD_RADIUS: f32 = 16.0;
const CTL_RADIUS: f32 = 999.0;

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

#[derive(Debug, Clone, Copy)]
struct Spring {
    val: f32,
    vel: f32,
    target: f32,
}

impl Spring {
    const fn settled_at(v: f32) -> Self {
        Self { val: v, vel: 0.0, target: v }
    }

    fn step_eps(&mut self, dt: f32, stiffness: f32, damping: f32, pos_eps: f32, vel_eps: f32) {
        let force = -stiffness * (self.val - self.target) - damping * self.vel;
        self.vel += force * dt;
        self.val += self.vel * dt;
        if self.settled_eps(pos_eps, vel_eps) {
            self.val = self.target;
            self.vel = 0.0;
        }
    }

    fn settled_eps(&self, pos_eps: f32, vel_eps: f32) -> bool {
        (self.val - self.target).abs() < pos_eps && self.vel.abs() < vel_eps
    }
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
    MorphFrame,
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
    // Unified iOS spring morph state (animates width, height, radius, y, dx & crossfade progress p)
    morph_w: Spring,
    morph_h: Spring,
    morph_r: Spring,
    morph_y: Spring,
    morph_dx: Spring,
    morph_p: Spring,
    /// Exact compact pill geometry `(w, h, r, y, dx)` captured from `Seg::Island` on open.
    morph_start: (f32, f32, f32, f32, f32),
    anchor_rect: Option<Rectangle>,
    anchor_dx: f32,
    morph_at: Option<Instant>,
    morph_physics: IslandPhysics,
    closing: bool,
    /// True when opened from the hovered idle "Open Hub" pill (`88×23`) rather than dormant (`48×7`).
    opened_from_idle_hover: bool,
    /// Keeps the capsule frozen at compact pill geometry while Wayland destroys the surface
    /// (prevents a 1-frame full-width flash after collapse finishes!).
    collapsed_done: bool,
    /// Wall-clock deadline (~60ms = ~3–4 real VSync frames) to keep `lume_island`
    /// mapped after `covers_topbar()` flips `false`, guaranteeing `lume_bar` commits
    /// and presents the real pill underneath before `lume_island` unmaps (immune to
    /// multi-window `window::frames()` firing 7× in the same VSync tick!).
    handoff_until: Option<Instant>,
    opened_at: Option<Instant>,
    close_started: Option<Instant>,
    measured_h: Cell<f32>,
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
            morph_w: Spring::settled_at(EXPANDED_W),
            morph_h: Spring::settled_at(240.0),
            morph_r: Spring::settled_at(RADIUS),
            morph_y: Spring::settled_at(5.0),
            morph_dx: Spring::settled_at(0.0),
            morph_p: Spring::settled_at(1.0),
            morph_start: (216.0, 30.0, 15.0, 4.0, 0.0),
            anchor_rect: None,
            anchor_dx: 0.0,
            morph_at: None,
            morph_physics: IslandPhysics::Ios,
            closing: false,
            opened_from_idle_hover: false,
            collapsed_done: false,
            handoff_until: None,
            opened_at: None,
            close_started: None,
            measured_h: Cell::new(0.0),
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

    /// True while the `lume_island` overlay owns the pill visuals on screen.
    /// - On open: waits ~34ms (~2 real VSync frames) so `lume_island` is already
    ///   mapped and drawn on `Layer::Overlay` before `lume_bar` hides its pill.
    /// - On close: flips `false` immediately on settle while `lume_island` stays
    ///   mapped for ~60ms (`handoff_until`) so `lume_bar` presents the real pill
    ///   underneath before `lume_island` unmaps — zero-blink handoff!
    pub fn covers_topbar(&self) -> bool {
        if self.collapsed_done || self.handoff_until.is_some() {
            return false;
        }
        self.opened_at.is_some_and(|t| t.elapsed() >= Duration::from_millis(34)) || !self.morphing()
    }

    pub fn is_morphing(&self) -> bool {
        self.morphing()
    }

    /// Smooth opacity `[0..1]` for the topbar's companion side orbs while the
    /// Dynamic Island expands/collapses so neighbor orbs emerge smoothly as the
    /// island pulls back to pill width instead of vanishing and popping in.
    pub fn orb_visibility(&self) -> f32 {
        if self.collapsed_done || self.handoff_until.is_some() {
            return 1.0;
        }
        let p = self.morph_p.val.clamp(0.0, 1.0);
        ((0.72 - p) / 0.47).clamp(0.0, 1.0)
    }

    fn morphing(&self) -> bool {
        if self.handoff_until.is_some() {
            return true;
        }
        if self.collapsed_done {
            return false;
        }
        self.closing
            || !self.morph_w.settled_eps(0.05, 0.08)
            || !self.morph_h.settled_eps(0.05, 0.08)
            || !self.morph_r.settled_eps(0.04, 0.08)
            || !self.morph_y.settled_eps(0.04, 0.08)
            || !self.morph_dx.settled_eps(0.05, 0.08)
            || !self.morph_p.settled_eps(0.002, 0.006)
    }

    fn target_width(&self) -> f32 {
        match self.tab {
            Tab::Live | Tab::Shelf => EXPANDED_W,
            Tab::Focus | Tab::Mirror => 448.0,
        }
    }

    fn target_height(&self, shared: &Shared<'_>) -> f32 {
        match self.tab {
            Tab::Live => {
                let mut h: f32 = if shared.media.current().is_some() { 222.0 } else { 184.0 };
                if self.out_menu_open {
                    h += 146.0;
                }
                if self.activity.is_some() {
                    h += 56.0;
                }
                if shared.sys.screenrec.is_some() || shared.sys.voice.is_some() || shared.sys.transcribing {
                    h += 56.0;
                }
                if self.pomo_running {
                    h += 50.0;
                }
                h.min(MAX_HEIGHT - 12.0)
            }
            Tab::Shelf => if self.shelf.is_empty() { 244.0 } else { 326.0 },
            Tab::Focus => 332.0,
            Tab::Mirror => 226.0,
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
        if url.is_empty() || self.art_cache.contains_key(url) || self.art_inflight.as_deref() == Some(url) {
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
    accent_soft: Color,
    accent_edge: Color,
    good: Color,
    good_soft: Color,
    good_edge: Color,
    red: Color,
    red_soft: Color,
    red_edge: Color,
}

impl Tokens {
    fn from_config(look: &Look, skin: IslandSkin, content_alpha: f32) -> Self {
        let a = content_alpha.clamp(0.0, 1.0);
        let fade = |c: Color| Color { a: c.a * a, ..c };
        let fade_sh = |s: Shadow| Shadow { color: fade(s.color), ..s };
        let mut t = Self::base(look, skin);
        t.card_bg = fade(t.card_bg);
        t.card_hover = fade(t.card_hover);
        t.ctl_bg = fade(t.ctl_bg);
        t.ctl_hover = fade(t.ctl_hover);
        t.well = fade(t.well);
        t.edge = fade(t.edge);
        t.edge_soft = fade(t.edge_soft);
        t.divider = fade(t.divider);
        t.sh_card = fade_sh(t.sh_card);
        t.sh_btn = fade_sh(t.sh_btn);
        t.sh_play = fade_sh(t.sh_play);
        t.fg = fade(t.fg);
        t.sec = fade(t.sec);
        t.ter = fade(t.ter);
        t.track = fade(t.track);
        t.fill = fade(t.fill);
        t.play_bg = fade(t.play_bg);
        t.play_fg = fade(t.play_fg);
        t.accent = fade(t.accent);
        t.accent_soft = fade(t.accent_soft);
        t.accent_edge = fade(t.accent_edge);
        t.good = fade(t.good);
        t.good_soft = fade(t.good_soft);
        t.good_edge = fade(t.good_edge);
        t.red = fade(t.red);
        t.red_soft = fade(t.red_soft);
        t.red_edge = fade(t.red_edge);
        t
    }

    fn base(look: &Look, skin: IslandSkin) -> Self {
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
                accent_soft: rgba(1.0, 0.42, 0.39, 0.18),
                accent_edge: rgba(1.0, 0.42, 0.39, 0.34),
                good: Color::from_rgb8(0x30, 0xD1, 0x58),
                good_soft: rgba(0.188, 0.820, 0.345, 0.18),
                good_edge: rgba(0.188, 0.820, 0.345, 0.34),
                red: Color::from_rgb8(0xFF, 0x45, 0x3A),
                red_soft: rgba(1.0, 0.271, 0.227, 0.18),
                red_edge: rgba(1.0, 0.271, 0.227, 0.34),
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
                accent_soft: Color { a: 0.18, ..look.accent },
                accent_edge: Color { a: 0.32, ..look.accent },
                good: Color::from_rgb8(0x30, 0xD1, 0x58),
                good_soft: rgba(0.188, 0.820, 0.345, 0.16),
                good_edge: rgba(0.188, 0.820, 0.345, 0.32),
                red: Color::from_rgb8(0xFF, 0x45, 0x3A),
                red_soft: rgba(1.0, 0.271, 0.227, 0.16),
                red_edge: rgba(1.0, 0.271, 0.227, 0.32),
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
                accent_soft: Color { a: 0.12, ..look.accent },
                accent_edge: Color { a: 0.32, ..look.accent },
                good: Color::from_rgb8(0x22, 0xA7, 0x48),
                good_soft: rgba(0.133, 0.655, 0.282, 0.12),
                good_edge: rgba(0.133, 0.655, 0.282, 0.32),
                red: Color::from_rgb8(0xE5, 0x39, 0x35),
                red_soft: rgba(0.898, 0.224, 0.208, 0.12),
                red_edge: rgba(0.898, 0.224, 0.208, 0.32),
            }
        }
    }
}

#[derive(Clone, Copy)]
enum BtnKind {
    Normal,
    Active,
    Primary,
    Good,
    Danger,
}

fn inline_svg<'a>(bytes: &'static [u8], size: f32, color: Color) -> Element<'a, Msg> {
    svg(svg::Handle::from_memory(bytes))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

fn sub_card<'a>(t: Tokens, radius: f32, pad: impl Into<Padding>, content: Element<'a, Msg>) -> Element<'a, Msg> {
    container(content)
        .padding(pad)
        .width(Length::Fill)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(t.card_bg.into()),
            border: Border { radius: radius.into(), width: 1.0, color: t.edge },
            shadow: t.sh_card,
            ..Default::default()
        })))
        .into()
}

fn lume_btn<'a>(
    t: Tokens,
    kind: BtnKind,
    small: bool,
    content: Element<'a, Msg>,
    on_press: Msg,
) -> Element<'a, Msg> {
    let (bg, hover, edge, fg) = match kind {
        BtnKind::Normal => (t.ctl_bg, t.ctl_hover, t.edge, t.fg),
        BtnKind::Active => (t.accent_soft, t.accent_soft, t.accent_edge, t.accent),
        BtnKind::Primary => (t.accent, t.accent, Color::from_rgba(0.0, 0.0, 0.0, 0.08), Color::WHITE),
        BtnKind::Good => (t.good_soft, t.good_soft, t.good_edge, t.good),
        BtnKind::Danger => (t.red_soft, t.red_soft, t.red_edge, t.red),
    };
    let h = if small { 26.0 } else { 30.0 };
    let r = if small { 8.0 } else { CTL_RADIUS };
    let pad = if small { [0, 9] } else { [0, 11] };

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
            container(content)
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

fn transport_btn<'a>(t: Tokens, bytes: &'static [u8], size: f32, play: bool, on_press: Msg) -> Element<'a, Msg> {
    let (side, r, bg, hover, edge, edge_h, fg, sh) = if play {
        (42.0, 21.0, t.play_bg, t.play_bg, Color::TRANSPARENT, Color::TRANSPARENT, t.play_fg, t.sh_play)
    } else {
        (34.0, 17.0, Color::TRANSPARENT, t.ctl_hover, Color::TRANSPARENT, t.edge_soft, t.fg, Shadow::default())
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
    container(
        widget::button::custom(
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
            pressed: Box::new(move |_, _| mk(hover, edge_h)),
        })
        .on_press(on_press),
    )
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

/// Zero-squish dual-layer liquid morph capsule (matching HTML `.island-shell`):
/// - Child 0 (`expanded`): always laid out at full natural `target_w × MAX_HEIGHT`,
///   measuring its exact natural height into `measured_h` so the spring never
///   squashes buttons or snaps at the end.
/// - Child 1 (`compact`): laid out at `(cur_w, cur_h)` centered inside the capsule
///   so opening/closing seamlessly crossfades between the exact topbar pill and the
///   expanded view with zero blank jump!
struct MorphClip<'a> {
    /// `[0] = expanded`, `[1] = compact`
    children: [Element<'a, Msg>; 2],
    target_w: f32,
    cur_w: f32,
    cur_h: f32,
    offset_x: f32,
    use_morph_size: bool,
    show_expanded: bool,
    show_compact: bool,
    bg: Color,
    edge: Color,
    border_width: f32,
    shadow: Shadow,
    radius: cosmic::iced::border::Radius,
    closing: bool,
    measured_h: &'a Cell<f32>,
}

impl Widget<Msg, cosmic::Theme, cosmic::Renderer> for MorphClip<'_> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.children[0]), Tree::new(&self.children[1])]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.children);
    }

    fn size(&self) -> Size<Length> {
        if self.use_morph_size {
            Size::new(Length::Fixed(self.cur_w), Length::Fixed(self.cur_h))
        } else {
            Size::new(Length::Fixed(self.target_w), Length::Shrink)
        }
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, _limits: &layout::Limits) -> layout::Node {
        let mut exp = if self.show_expanded || !self.use_morph_size || self.measured_h.get() < 40.0 {
            let exp_limits = layout::Limits::new(Size::new(self.target_w, 0.0), Size::new(self.target_w, MAX_HEIGHT));
            let node = self.children[0].as_widget_mut().layout(&mut tree.children[0], renderer, &exp_limits);
            let nat_h = node.size().height.clamp(24.0, MAX_HEIGHT);
            self.measured_h.set(nat_h);
            node
        } else {
            layout::Node::new(Size::new(self.target_w, self.measured_h.get().max(24.0)))
        };

        let nat_h = self.measured_h.get().clamp(24.0, MAX_HEIGHT);
        let (box_w, box_h) = if self.use_morph_size {
            (self.cur_w, self.cur_h)
        } else {
            (self.target_w, nat_h)
        };
        let dx = (box_w - exp.size().width) / 2.0;
        exp.move_to_mut(Point::new(dx, 0.0));

        let cmp_limits = layout::Limits::new(Size::ZERO, Size::new(box_w, box_h));
        let mut cmp = self.children[1].as_widget_mut().layout(&mut tree.children[1], renderer, &cmp_limits);
        let cx = (box_w - cmp.size().width) / 2.0;
        let cy = (box_h - cmp.size().height) / 2.0;
        cmp.move_to_mut(Point::new(cx, cy));

        layout::Node::with_children(Size::new(box_w, box_h), vec![exp, cmp])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        if let Some(exp_layout) = layout.children().next() {
            self.children[0]
                .as_widget_mut()
                .operate(&mut tree.children[0], exp_layout, renderer, operation);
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
        if !self.closing
            && self.show_expanded
            && matches!(
                event,
                Event::Mouse(mouse::Event::ButtonPressed(
                    mouse::Button::Left | mouse::Button::Right
                ))
            )
        {
            let capsule_bounds = Rectangle {
                x: layout.bounds().x + self.offset_x,
                ..layout.bounds()
            };
            if let Some(pos) = cursor.position()
                && !capsule_bounds.contains(pos)
            {
                shell.publish(Msg::Close);
                shell.capture_event();
                return;
            }
        }
        let mut kids = layout.children();
        let exp_layout = kids.next();
        let cmp_layout = kids.next();
        if self.show_compact
            && matches!(event, Event::Window(cosmic::iced::window::Event::RedrawRequested(_)))
            && let Some(cl) = cmp_layout
        {
            self.children[1]
                .as_widget_mut()
                .update(&mut tree.children[1], event, cl, cursor, renderer, clipboard, shell, viewport);
        }
        if !self.show_expanded {
            return;
        }
        if let Some(el) = exp_layout {
            let clip = layout.bounds().intersection(viewport).unwrap_or_else(|| layout.bounds());
            self.children[0]
                .as_widget_mut()
                .update(&mut tree.children[0], event, el, cursor, renderer, clipboard, shell, &clip);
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
        if !self.show_expanded {
            return mouse::Interaction::default();
        }
        if let Some(exp_layout) = layout.children().next() {
            let clip = layout.bounds().intersection(viewport).unwrap_or_else(|| layout.bounds());
            self.children[0]
                .as_widget()
                .mouse_interaction(&tree.children[0], exp_layout, cursor, &clip, renderer)
        } else {
            mouse::Interaction::default()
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
        let mut bounds = layout.bounds();
        bounds.x += self.offset_x;
        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: Border { radius: self.radius, width: self.border_width, color: self.edge },
                shadow: self.shadow,
                ..Default::default()
            },
            Background::Color(self.bg),
        );
        let Some(clip) = bounds.intersection(viewport) else { return };
        if clip.width <= 1.0 || clip.height <= 1.0 {
            return;
        }
        let mut kids = layout.children();
        let exp_layout = kids.next();
        let cmp_layout = kids.next();
        // Inside `with_translation(+offset_x, 0)`, children draw in local
        // (untranslated) coordinates — translate `clip` back so the left/right
        // side of `compact_preview` (e.g. the music icon when an orb shifts the
        // pill right) is NEVER culled by `container::draw`!
        let local_clip = Rectangle { x: clip.x - self.offset_x, ..clip };
        renderer.with_layer(clip, |r| {
            renderer::Renderer::with_translation(r, Vector::new(self.offset_x, 0.0), |r| {
                if self.show_compact && let Some(cl) = cmp_layout {
                    self.children[1]
                        .as_widget()
                        .draw(&tree.children[1], r, theme, style, cl, cursor, &local_clip);
                }
                if self.show_expanded && let Some(el) = exp_layout {
                    self.children[0]
                        .as_widget()
                        .draw(&tree.children[0], r, theme, style, el, cursor, &local_clip);
                }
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
    ) -> Option<overlay::Element<'b, Msg, cosmic::Theme, cosmic::Renderer>> {
        if !self.show_expanded {
            return None;
        }
        let exp_layout = layout.children().next()?;
        self.children[0]
            .as_widget_mut()
            .overlay(&mut tree.children[0], exp_layout, renderer, viewport, translation)
    }
}

/// Interactive minimal scrubber matching `.scrub-bar` in `docs/dynamic-island-lume.html`.
struct ScrubBar {
    frac: f32,
    can_seek: bool,
    track: Color,
    fill: Color,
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
        let h = if hot { 6.0 } else { 4.0 };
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
    /// Renders the matching compact pill interior at opacity `alpha` inside `MorphClip`
    /// so opening and closing crossfade seamlessly with the topbar pill (zero jump!).
    fn compact_preview<'a>(&self, shared: &Shared<'a>, alpha: f32) -> Element<'a, Msg> {
        let a = alpha.clamp(0.0, 1.0);
        if a <= 0.02 {
            return widget::Space::new().width(0).height(0).into();
        }
        let obsidian = shared.config.island_skin == IslandSkin::Obsidian;
        let dark = obsidian || shared.look.dark;
        let fg = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, a)
        } else {
            Color::from_rgba(0.071, 0.082, 0.110, a)
        };
        let fg_muted = if dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.62 * a)
        } else {
            Color::from_rgba(0.071, 0.082, 0.110, 0.62 * a)
        };
        let red = if dark {
            Color::from_rgba(1.0, 0.271, 0.227, a)
        } else {
            Color::from_rgba(0.898, 0.224, 0.208, a)
        };
        let amber = Color::from_rgba(0.961, 0.620, 0.043, a);

        let rec_since = shared.sys.screenrec.or(shared.sys.voice);
        let inner: Element<'a, Msg> = if let Some(since) = rec_since {
            let label = if shared.sys.screenrec.is_some() { "REC" } else { "Whisper" };
            row![
                dot(7.0, red),
                ui_text::emphasized(label, TextStyle::Subheadline)
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(fg)),
                ui_text::subheadline(format_elapsed(since))
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(fg_muted)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        } else if shared.sys.transcribing {
            row![
                dot(7.0, Color { a, ..shared.look.accent }),
                ui_text::emphasized("Transcrevendo…", TextStyle::Subheadline)
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(fg)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        } else if let Some(p) = shared.media.current() {
            let is_compact = shared.config.island_style == IslandStyle::Compact;
            let raw = if p.title.trim().is_empty() { p.identity.trim() } else { p.title.trim() };
            let title = truncate_chars(raw, if is_compact { 12 } else { 17 });
            let artist = if is_compact { String::new() } else { truncate_chars(p.artist.trim(), 12) };
            let art_side = if is_compact { 16.0 } else { 19.0 };
            let art_note = if is_compact { 9.0 } else { 10.0 };
            let art_bg = Color::from_rgba(0.576, 0.145, 0.114, a);
            let art = container(kit::icon("music_note", art_note, Color::from_rgba(1.0, 1.0, 1.0, a)))
                .width(art_side)
                .height(art_side)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(art_bg.into()),
                    border: Border { radius: 5.5.into(), ..Default::default() },
                    ..Default::default()
                })));
            let mut parts: Vec<Element<'a, Msg>> = vec![
                ui_text::emphasized(title, TextStyle::Subheadline)
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(fg))
                    .into(),
            ];
            if !artist.is_empty() {
                parts.push(
                    ui_text::subheadline(format!("· {artist}"))
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(fg_muted))
                        .into(),
                );
            }
            let eq_color = if obsidian || dark {
                Color::from_rgba(1.0, 0.420, 0.388, a)
            } else {
                Color { a, ..shared.look.accent }
            };
            // Same phase-locked 60fps GPU Equalizer widget as `topbar.rs` — zero cut/jump!
            let eq = crate::topbar::equalizer_bars(p.playing, shared.animations, eq_color, 11.0);
            row![art, row(parts).spacing(5).align_y(Alignment::Center), eq]
                .spacing(8)
                .align_y(Alignment::Center)
                .into()
        } else if self.pomo_running {
            row![
                dot(7.0, amber),
                ui_text::emphasized("Focus", TextStyle::Subheadline)
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(fg)),
                ui_text::emphasized(fmt_mmss(self.pomo_secs), TextStyle::Subheadline)
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(fg_muted)),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into()
        } else if !self.closing && !self.collapsed_done && self.opened_from_idle_hover && self.morph_h.val >= 16.0 {
            ui_text::emphasized("Open Hub", TextStyle::Subheadline)
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.94 * a)))
                .into()
        } else {
            widget::Space::new().width(0).height(0).into()
        };

        let (pad_l, pad_r) = match shared.config.island_style {
            IslandStyle::Notch => (13.0, 14.0),
            IslandStyle::Compact => (8.0, 9.0),
            _ => (9.0, 11.0),
        };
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
            .map(|(tab, label, show_dot, badge)| {
                let active = active_tab == tab;
                let ink = if active { t.fg } else { t.sec };
                let bg = if active {
                    if t.obsidian {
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
                    parts.push(dot(6.0, Color::from_rgba(0.961, 0.620, 0.043, t.fg.a)));
                }
                parts.push(
                    ui_text::styled(label, TextStyle::Callout, active)
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(ink))
                        .into(),
                );
                if let Some(b) = badge {
                    let b_bg = t.accent_soft;
                    let b_fg = t.accent;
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
                let mk = move |is_hover: bool| {
                    let mut s = widget::button::Style::new();
                    s.border_radius = 999.0.into();
                    s.border_width = if tab_edge.a > 0.0 { 1.0 } else { 0.0 };
                    s.border_color = tab_edge;
                    s.background = if bg.a > 0.0 {
                        Some(Background::Color(bg))
                    } else if is_hover {
                        Some(Background::Color(t.well))
                    } else {
                        None
                    };
                    s.text_color = Some(if active || is_hover { t.fg } else { t.sec });
                    s
                };
                widget::button::custom(
                    container(row(parts).spacing(5).align_y(Alignment::Center))
                        .height(26)
                        .padding([0, 11])
                        .align_y(Alignment::Center),
                )
                .padding(0)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| mk(false)),
                    disabled: Box::new(move |_| mk(false)),
                    hovered: Box::new(move |_, _| mk(true)),
                    pressed: Box::new(move |_, _| mk(true)),
                })
                .on_press(Msg::SelectTab(tab))
                .into()
            })
            .collect();

        let tabs_track = container(row(tab_items).spacing(2).align_y(Alignment::Center))
            .padding(3)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(t.well.into()),
                border: Border { radius: 999.0.into(), width: 1.0, color: t.edge_soft },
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
                pressed: Box::new(move |_, _| mk(t.ctl_hover, t.fg)),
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
                    border: Border { radius: 11.0.into(), width: 1.0, color: t.edge },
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
                            border: Border { radius: 11.0.into(), width: 1.0, color: t.edge },
                            ..Default::default()
                        })))
                        .into()
                }
            };

            let source_chip = container(
                row![
                    dot(6.0, if p.playing { t.good } else { t.ter }),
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
                border: Border { radius: 6.0.into(), width: 1.0, color: t.divider },
                ..Default::default()
            })));

            let clickable_info = widget::button::custom(
                row![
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
                .align_y(Alignment::Center),
            )
            .padding(Padding { top: 4.0, right: 6.0, bottom: 4.0, left: 4.0 })
            .width(Length::Fill)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| widget::button::Style {
                    background: None,
                    border_radius: 12.0.into(),
                    ..Default::default()
                }),
                hovered: Box::new(move |_, _| widget::button::Style {
                    background: Some(Background::Color(Color { a: 0.45 * t.fg.a, ..t.ctl_bg })),
                    border_radius: 12.0.into(),
                    ..Default::default()
                }),
                pressed: Box::new(move |_, _| widget::button::Style {
                    background: Some(Background::Color(Color { a: 0.72 * t.fg.a, ..t.ctl_hover })),
                    border_radius: 12.0.into(),
                    ..Default::default()
                }),
                disabled: Box::new(move |_| widget::button::Style::default()),
            })
            .on_press(Msg::MediaFocusSource);

            let mut top_items: Vec<Element<'a, Msg>> = vec![clickable_info.into()];
            let n_players = shared.media.players.len();
            if n_players > 1 {
                let idx = shared.media.active.unwrap_or(0) + 1;
                top_items.push(lume_btn(
                    t,
                    BtnKind::Normal,
                    true,
                    row![
                        ui_text::emphasized(format!("{idx}/{n_players}"), TextStyle::Footnote)
                            .wrapping(Wrapping::None)
                            .class(cosmic::style::Text::Color(t.fg)),
                        inline_svg(CHEV_UD_SVG, 9.5, t.sec),
                    ]
                    .spacing(4)
                    .align_y(Alignment::Center)
                    .into(),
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
                ui_text::footnote(fmt_mmss(pos_s))
                    .class(cosmic::style::Text::Color(t.ter)),
                Element::new(ScrubBar {
                    frac,
                    can_seek: p.can_seek && dur_us > 0,
                    track: t.track,
                    fill: t.fill,
                }),
                ui_text::footnote(
                    if dur_us > 0 { format!("-{}", fmt_mmss(rem_s)) } else { "--:--".to_string() },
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
                row![
                    kit::icon("headphones", 13.0, if self.out_menu_open { t.accent } else { t.fg }),
                    ui_text::subheadline(truncate_chars(&cur_sink_label, 14))
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(if self.out_menu_open { t.accent } else { t.fg })),
                    inline_svg(CHEV_UD_SVG, 10.0, t.sec),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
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
                row![
                    kit::icon(if voice_on { "stop_fill" } else { "mic_fill" }, 12.0, if voice_on { t.red } else { t.fg }),
                    ui_text::subheadline(if voice_on { "Stop" } else { "Whisper" })
                        .class(cosmic::style::Text::Color(if voice_on { t.red } else { t.fg })),
                ]
                .spacing(6)
                .align_y(Alignment::Center)
                .into(),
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
                            kit::icon("checkmark_alt", 11.5, t.accent)
                        } else {
                            widget::Space::new().width(11.5).height(11.5).into()
                        })
                        .width(14)
                        .align_x(Alignment::Center),
                        ui_text::styled(truncate_chars(&label, 38), TextStyle::Callout, selected)
                            .wrapping(Wrapping::None)
                            .class(cosmic::style::Text::Color(if selected { t.accent } else { t.fg })),
                        widget::Space::new().width(Length::Fill),
                        ui_text::footnote(if selected { "Active" } else { "" })
                            .class(cosmic::style::Text::Color(t.sec)),
                    ]
                    .spacing(6)
                    .align_y(Alignment::Center);

                    let mk = move |is_hover: bool| {
                        let mut s = widget::button::Style::new();
                        s.border_radius = 7.0.into();
                        s.background = if is_hover {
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
                                active: Box::new(move |_, _| mk(false)),
                                disabled: Box::new(move |_| mk(false)),
                                hovered: Box::new(move |_, _| mk(true)),
                                pressed: Box::new(move |_, _| mk(true)),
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
                            background: Some(t.ctl_bg.into()),
                            border: Border { radius: 10.0.into(), width: 1.0, color: t.edge },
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
                row![
                    lume_btn(
                        t,
                        BtnKind::Normal,
                        false,
                        row![
                            kit::icon("headphones", 12.5, t.fg),
                            ui_text::subheadline(truncate_chars(&cur_sink_label, 16))
                                .class(cosmic::style::Text::Color(t.fg)),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center)
                        .into(),
                        Msg::OpenSurface("sound"),
                    ),
                    lume_btn(
                        t,
                        if voice_on { BtnKind::Danger } else { BtnKind::Normal },
                        false,
                        row![
                            kit::icon(if voice_on { "stop_fill" } else { "mic_fill" }, 12.0, if voice_on { t.red } else { t.fg }),
                            ui_text::subheadline(if voice_on { "Stop Whisper" } else { "Whisper" })
                                .class(cosmic::style::Text::Color(if voice_on { t.red } else { t.fg })),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center)
                        .into(),
                        Msg::ToggleWhisper,
                    ),
                    widget::Space::new().width(Length::Fill),
                    lume_btn(
                        t,
                        BtnKind::Normal,
                        false,
                        row![
                            kit::icon("grid_view", 12.0, t.fg),
                            ui_text::subheadline("Control Center").class(cosmic::style::Text::Color(t.fg)),
                        ]
                        .spacing(6)
                        .align_y(Alignment::Center)
                        .into(),
                        Msg::OpenSurface("cc"),
                    ),
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            ]
            .spacing(12);
            blocks.push(sub_card(t, CARD_RADIUS, 12, summary.into()));
        }

        // External Live Activity strip via IPC (`lume-bar msg island activity ...`).
        if let Some(act) = &self.activity {
            let ico_well = container(svg(glyphs::lume_logo(t.accent)).width(14).height(14))
                .width(30)
                .height(30)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(t.accent_soft.into()),
                    border: Border { radius: 8.0.into(), width: 1.0, color: t.accent_edge },
                    ..Default::default()
                })));

            let mut right_acts: Vec<Element<'a, Msg>> = Vec::new();
            if !act.badge.is_empty() {
                right_acts.push(
                    container(
                        ui_text::emphasized(truncate_chars(&act.badge, 12), TextStyle::Footnote)
                            .class(cosmic::style::Text::Color(t.accent)),
                    )
                    .padding([3, 7])
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(t.accent_soft.into()),
                        border: Border { radius: 6.0.into(), width: 1.0, color: t.accent_edge },
                        ..Default::default()
                    })))
                    .into(),
                );
            }
            right_acts.push(lume_btn(
                t,
                BtnKind::Normal,
                true,
                ui_text::subheadline("Dismiss").class(cosmic::style::Text::Color(t.fg)).into(),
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
                    border: Border { radius: 8.0.into(), width: 1.0, color: t.red_edge },
                    ..Default::default()
                })));
            let strip = row![
                ico_well,
                column![
                    ui_text::emphasized("Screen Recording", TextStyle::Callout)
                        .class(cosmic::style::Text::Color(t.fg)),
                    ui_text::subheadline(format!("{} · Active capture", format_elapsed(since)))
                        .class(cosmic::style::Text::Color(t.sec)),
                ]
                .spacing(1)
                .width(Length::Fill),
                lume_btn(
                    t,
                    BtnKind::Danger,
                    true,
                    row![
                        kit::icon("stop_fill", 10.0, t.red),
                        ui_text::emphasized("Stop", TextStyle::Subheadline).class(cosmic::style::Text::Color(t.red)),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center)
                    .into(),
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
                    border: Border { radius: 8.0.into(), width: 1.0, color: t.red_edge },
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
                    row![
                        kit::icon("stop_fill", 10.0, t.red),
                        ui_text::emphasized("Stop", TextStyle::Subheadline).class(cosmic::style::Text::Color(t.red)),
                    ]
                    .spacing(5)
                    .align_y(Alignment::Center)
                    .into(),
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
                dot(7.0, Color::from_rgb8(0xF5, 0x9E, 0x0B)),
                ui_text::emphasized("Focus Timer", TextStyle::Subheadline)
                    .class(cosmic::style::Text::Color(t.fg)),
                ui_text::subheadline(format!("· {}", fmt_mmss(self.pomo_secs)))
                    .class(cosmic::style::Text::Color(t.sec)),
                widget::Space::new().width(Length::Fill),
                lume_btn(
                    t,
                    BtnKind::Normal,
                    true,
                    ui_text::footnote("Abrir").class(cosmic::style::Text::Color(t.fg)).into(),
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
            row![
                kit::icon("plus", 10.5, t.fg),
                ui_text::subheadline("From Clipboard").class(cosmic::style::Text::Color(t.fg)),
            ]
            .spacing(4)
            .align_y(Alignment::Center)
            .into(),
            Msg::ShelfAddFromClipboard,
        )];
        if !self.shelf.is_empty() {
            shelf_header_right.push(lume_btn(
                t,
                BtnKind::Normal,
                true,
                ui_text::subheadline("Clear").class(cosmic::style::Text::Color(t.sec)).into(),
                Msg::ShelfClear,
            ));
        }

        let shelf_head = row![
            ui_text::emphasized("FILE SHELF · PARK FILES ACROSS WORKSPACES", TextStyle::Footnote)
                .class(cosmic::style::Text::Color(t.ter)),
            widget::Space::new().width(Length::Fill),
            row(shelf_header_right).spacing(5).align_y(Alignment::Center),
        ]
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
                        border: Border { radius: 7.5.into(), width: 1.0, color: t.divider },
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

                    let mini_btn = |label: &'static str, msg: Msg| -> Element<'a, Msg> {
                        let mk = move |is_hover: bool| {
                            let mut s = widget::button::Style::new();
                            s.border_radius = 6.0.into();
                            s.border_width = 1.0;
                            s.border_color = if is_hover { Color::TRANSPARENT } else { t.divider };
                            s.background = Some(Background::Color(if is_hover { t.accent } else { t.card_bg }));
                            s.text_color = Some(if is_hover { Color::WHITE } else { t.fg });
                            s
                        };
                        widget::button::custom(
                            container(
                                ui_text::footnote(label)
                                    .wrapping(Wrapping::None)
                                    .class(cosmic::style::Text::Color(t.fg)),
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
                        background: Some(t.ctl_bg.into()),
                        border: Border { radius: 10.0.into(), width: 1.0, color: t.divider },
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

        let shelf_card = container(column![shelf_head, shelf_body].spacing(8))
            .padding(11)
            .width(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(t.card_bg.into()),
                border: Border { radius: CARD_RADIUS.into(), width: 1.0, color: t.edge },
                ..Default::default()
            })));

        // Recent Clipboard strip (on-demand `cliphist list`)
        let clip_head = row![
            ui_text::emphasized("RECENT CLIPBOARD", TextStyle::Footnote)
                .class(cosmic::style::Text::Color(t.ter)),
            widget::Space::new().width(Length::Fill),
            lume_btn(
                t,
                BtnKind::Normal,
                true,
                ui_text::footnote("Full History").class(cosmic::style::Text::Color(t.sec)).into(),
                Msg::OpenSurface("clipboard"),
            ),
        ]
        .align_y(Alignment::Center);

        let clip_body: Element<'a, Msg> = if self.clips.is_empty() {
            ui_text::subheadline("Clipboard history empty")
                .class(cosmic::style::Text::Color(t.sec))
                .into()
        } else {
            let mut r1: Vec<Element<'a, Msg>> = Vec::new();
            let mut r2: Vec<Element<'a, Msg>> = Vec::new();
            for (idx, c) in self.clips.iter().take(6).enumerate() {
                let chip = lume_btn(
                    t,
                    BtnKind::Normal,
                    true,
                    ui_text::footnote(truncate_chars(&c.preview, 18))
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Color(t.fg))
                        .into(),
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

        let mut all: Vec<Element<'a, Msg>> = vec![shelf_card.into(), clip_card];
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

        // Left column: Today & Focus Session shortcuts
        let left_card = sub_card(
            t,
            CARD_RADIUS,
            12,
            column![
                row![
                    ui_text::emphasized(format!("TODAY · {}", today.to_ascii_uppercase()), TextStyle::Footnote)
                        .class(cosmic::style::Text::Color(t.ter)),
                    widget::Space::new().width(Length::Fill),
                    ui_text::footnote(if dnd { "DND On" } else { "Alerts On" })
                        .class(cosmic::style::Text::Color(if dnd { t.accent } else { t.ter })),
                ]
                .align_y(Alignment::Center),
                container(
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
                        lume_btn(
                            t,
                            BtnKind::Good,
                            true,
                            ui_text::emphasized("Start", TextStyle::Footnote).class(cosmic::style::Text::Color(t.good)).into(),
                            Msg::FocusModeWorkflow,
                        ),
                    ]
                    .spacing(9)
                    .align_y(Alignment::Center),
                )
                .padding([7, 8])
                .width(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(t.ctl_bg.into()),
                    border: Border { radius: 9.0.into(), width: 1.0, color: t.divider },
                    ..Default::default()
                }))),
                row![
                    lume_btn(
                        t,
                        if dnd { BtnKind::Active } else { BtnKind::Normal },
                        true,
                        row![
                            kit::icon("moon_fill", 11.0, if dnd { t.accent } else { t.fg }),
                            ui_text::footnote("DND").class(cosmic::style::Text::Color(if dnd { t.accent } else { t.fg })),
                        ]
                        .spacing(5)
                        .align_y(Alignment::Center)
                        .into(),
                        Msg::ToggleDnd,
                    ),
                    lume_btn(
                        t,
                        if awake { BtnKind::Active } else { BtnKind::Normal },
                        true,
                        row![
                            kit::icon("coffee", 11.0, if awake { t.accent } else { t.fg }),
                            ui_text::footnote("Caffeine").class(cosmic::style::Text::Color(if awake { t.accent } else { t.fg })),
                        ]
                        .spacing(5)
                        .align_y(Alignment::Center)
                        .into(),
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
                        .class(cosmic::style::Text::Color(if self.pomo_running { t.accent } else { t.ter })),
                ]
                .align_y(Alignment::Center),
                container(
                    ui_text::emphasized(fmt_mmss(self.pomo_secs), TextStyle::LargeTitle)
                        .class(cosmic::style::Text::Color(t.fg)),
                )
                .width(Length::Fill)
                .align_x(Alignment::Center),
                row![
                    lume_btn(
                        t,
                        if self.pomo_preset == 5 * 60 { BtnKind::Active } else { BtnKind::Normal },
                        true,
                        ui_text::footnote("5m").class(cosmic::style::Text::Color(if self.pomo_preset == 5 * 60 { t.accent } else { t.fg })).into(),
                        Msg::PomoPreset(5 * 60),
                    ),
                    lume_btn(
                        t,
                        if self.pomo_preset == 15 * 60 { BtnKind::Active } else { BtnKind::Normal },
                        true,
                        ui_text::footnote("15m").class(cosmic::style::Text::Color(if self.pomo_preset == 15 * 60 { t.accent } else { t.fg })).into(),
                        Msg::PomoPreset(15 * 60),
                    ),
                    lume_btn(
                        t,
                        if self.pomo_preset == 25 * 60 { BtnKind::Active } else { BtnKind::Normal },
                        true,
                        ui_text::footnote("25m").class(cosmic::style::Text::Color(if self.pomo_preset == 25 * 60 { t.accent } else { t.fg })).into(),
                        Msg::PomoPreset(25 * 60),
                    ),
                ]
                .spacing(5)
                .align_y(Alignment::Center),
                row![
                    lume_btn(
                        t,
                        BtnKind::Primary,
                        true,
                        ui_text::emphasized(if self.pomo_running { "Pause" } else { "Start" }, TextStyle::Subheadline)
                            .class(cosmic::style::Text::Color(Color::WHITE))
                            .into(),
                        Msg::PomoToggle,
                    ),
                    lume_btn(
                        t,
                        BtnKind::Normal,
                        true,
                        ui_text::subheadline("Reset").class(cosmic::style::Text::Color(t.fg)).into(),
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
                border: Border { radius: 9.0.into(), width: 1.0, color: t.divider },
                placeholder: t.ter,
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

    fn mirror_tab<'a>(&'a self, t: Tokens) -> Element<'a, Msg> {
        let cam_label = self
            .camera_dev
            .as_deref()
            .unwrap_or("No V4L2 camera detected");
        let cam_ready = self.camera_dev.is_some();

        let frame_border = if self.ring_light {
            Color::from_rgba(1.0, 0.988, 0.941, 0.96)
        } else {
            t.edge
        };
        let frame_bg = if self.ring_light {
            if t.dark {
                Color::from_rgba(1.0, 0.98, 0.92, 0.16)
            } else {
                Color::from_rgba(1.0, 0.98, 0.92, 0.92)
            }
        } else {
            t.ctl_bg
        };

        let cam_well = container(inline_svg(CAM_SVG, 22.0, if self.ring_light { t.fg } else { t.sec }))
            .width(44)
            .height(44)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(t.card_hover.into()),
                border: Border { radius: 11.0.into(), width: 1.0, color: t.divider },
                ..Default::default()
            })));

        let badge = container(
            row![
                dot(6.0, if cam_ready { t.good } else { t.ter }),
                ui_text::emphasized(if cam_ready { "Camera Ready" } else { "Standby" }, TextStyle::Footnote)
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
        })));

        let preview_frame = container(
            column![
                badge,
                widget::Space::new().height(Length::Fill),
                column![
                    cam_well,
                    ui_text::emphasized("Camera Mirror", TextStyle::Callout)
                        .class(cosmic::style::Text::Color(t.fg)),
                    ui_text::footnote(cam_label)
                        .class(cosmic::style::Text::Color(t.sec)),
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
        .width(214)
        .height(148)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(frame_bg.into()),
            border: Border {
                radius: 11.0.into(),
                width: if self.ring_light { 2.5 } else { 1.0 },
                color: frame_border,
            },
            ..Default::default()
        })));

        let mic_btn = lume_btn(
            t,
            if self.mic_muted { BtnKind::Danger } else { BtnKind::Good },
            false,
            row![
                if self.mic_muted {
                    inline_svg(MIC_OFF_SVG, 13.0, t.red)
                } else {
                    kit::icon("mic_fill", 13.0, t.good)
                },
                ui_text::emphasized(
                    if self.mic_muted { "Microphone Muted" } else { "Microphone Live" },
                    TextStyle::Subheadline,
                )
                .class(cosmic::style::Text::Color(if self.mic_muted { t.red } else { t.good })),
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into(),
            Msg::ToggleMicMute,
        );

        let bottom_btns = row![
            container(lume_btn(
                t,
                if self.ring_light { BtnKind::Active } else { BtnKind::Normal },
                false,
                row![
                    kit::icon("sun_max_fill", 12.5, if self.ring_light { t.accent } else { t.fg }),
                    ui_text::subheadline("Ring Light")
                        .class(cosmic::style::Text::Color(if self.ring_light { t.accent } else { t.fg })),
                ]
                .spacing(5)
                .align_y(Alignment::Center)
                .into(),
                Msg::ToggleRingLight,
            ))
            .width(Length::Fill),
            container(lume_btn(
                t,
                BtnKind::Normal,
                false,
                row![
                    inline_svg(VIDEO_SVG, 12.5, t.fg),
                    ui_text::subheadline("Camera Test").class(cosmic::style::Text::Color(t.fg)),
                ]
                .spacing(5)
                .align_y(Alignment::Center)
                .into(),
                Msg::OpenCameraPreview,
            ))
            .width(Length::Fill),
        ]
        .spacing(6)
        .width(Length::Fill);

        let right_col = column![
            column![
                ui_text::headline("Mirror & Privacy").class(cosmic::style::Text::Color(t.fg)),
                ui_text::subheadline("Check camera framing and toggle global PipeWire microphone mute before joining calls.")
                    .class(cosmic::style::Text::Color(t.sec)),
            ]
            .spacing(4),
            widget::Space::new().height(Length::Fill),
            column![container(mic_btn).width(Length::Fill), bottom_btns].spacing(6),
        ]
        .height(148)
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
    const RADIUS: f32 = RADIUS;
    const FRAMELESS: bool = true;

    fn on_open(&mut self, shared: &Shared, _screen: &Screen) -> Task<Msg> {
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

        // Start unified iOS liquid spring morph from EXACT measured topbar pill geometry!
        self.closing = false;
        self.collapsed_done = false;
        self.handoff_until = None;
        self.opened_at = Some(Instant::now());
        self.close_started = None;
        self.measured_h.set(0.0);
        self.morph_physics = shared.config.island_physics;
        let is_notch = shared.config.island_style == IslandStyle::Notch;
        let has_live = shared.media.current().is_some()
            || self.recording
            || shared.sys.transcribing
            || self.pomo_running
            || self.activity.is_some();
        let (sw, sh, sy, sdx) = match self.anchor_rect {
            Some(r) if r.width >= 40.0 && r.height >= 6.0 => (
                r.width,
                r.height,
                r.y.max(0.0),
                self.anchor_dx,
            ),
            _ if has_live => (220.0, 30.0, if is_notch { 0.0 } else { 4.0 }, 0.0),
            _ => (
                if is_notch { 54.0 } else { 48.0 },
                8.0,
                if is_notch { 0.0 } else { (crate::BAR_H - 8.0) * 0.5 },
                0.0,
            ),
        };
        let sr = if is_notch { (sh * 0.65).clamp(7.0, 15.0) } else { sh / 2.0 };
        let target_y = if is_notch { 0.0 } else { 5.0 };
        self.opened_from_idle_hover = !has_live && sh >= 16.0;
        self.morph_start = (sw, sh, sr, sy, sdx);
        let target_w = self.target_width();
        let target_h = self.target_height(shared);
        if !shared.animations || self.morph_physics == IslandPhysics::Reduced {
            self.morph_w = Spring::settled_at(target_w);
            self.morph_h = Spring::settled_at(target_h);
            self.morph_r = Spring::settled_at(RADIUS);
            self.morph_y = Spring::settled_at(target_y);
            self.morph_dx = Spring::settled_at(0.0);
            self.morph_p = Spring::settled_at(1.0);
            self.morph_at = None;
        } else {
            self.morph_w = Spring { val: sw, vel: 0.0, target: target_w };
            self.morph_h = Spring { val: sh, vel: 0.0, target: target_h };
            self.morph_r = Spring { val: sr, vel: 0.0, target: RADIUS };
            self.morph_y = Spring { val: sy, vel: 0.0, target: target_y };
            self.morph_dx = Spring { val: sdx, vel: 0.0, target: 0.0 };
            self.morph_p = Spring { val: 0.0, vel: 0.0, target: 1.0 };
            self.morph_at = None;
        }

        let mut tasks = vec![self.maybe_load_art(shared)];
        if self.tab == Tab::Shelf {
            tasks.push(load_clips_task());
        } else if self.tab == Tab::Mirror {
            tasks.push(read_mic_muted_task());
        }
        Task::batch(tasks)
    }

    fn on_close(&mut self) {
        // Keep current collapsed morph geometry intact so any final frame drawn
        // before Wayland destroys the layer surface NEVER flashes back to full width!
        self.out_menu_open = false;
        self.opened_at = None;
        self.handoff_until = None;
        self.morph_at = None;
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
        self.recording = cx.shared.sys.screenrec.is_some() || cx.shared.sys.voice.is_some();
        self.playing = cx.shared.media.current().is_some_and(|p| p.playing);

        match msg {
            Msg::SelectTab(tab) => {
                self.tab = tab;
                self.closing = false;
                self.collapsed_done = false;
                self.measured_h.set(0.0);
                self.out_menu_open = false;
                self.status_hint = None;
                self.morph_physics = cx.shared.config.island_physics;
                let target_w = self.target_width();
                let target_h = self.target_height(cx.shared);
                if !cx.shared.animations || self.morph_physics == IslandPhysics::Reduced {
                    self.morph_w = Spring::settled_at(target_w);
                    self.morph_h = Spring::settled_at(target_h);
                } else {
                    self.morph_w.target = target_w;
                    self.morph_h.target = target_h;
                    self.morph_at = None;
                }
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
                self.closing = false;
                self.out_menu_open = false;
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
                if !cx.shared.animations
                    || cx.shared.config.island_physics == IslandPhysics::Reduced
                    || self.closing
                    || self.collapsed_done
                {
                    self.collapsed_done = true;
                    self.closing = false;
                    self.handoff_until = None;
                    self.close_started = None;
                    cx.close();
                } else {
                    // Seed current height from the exact natural height measured by MorphClip
                    // so collapse starts with zero jump!
                    let exact_h = self.measured_h.get();
                    if exact_h > 40.0 && !self.morphing() {
                        self.morph_h.val = exact_h;
                        self.morph_h.vel = 0.0;
                    }
                    self.closing = true;
                    self.collapsed_done = false;
                    self.opened_from_idle_hover = false;
                    self.close_started = Some(Instant::now());
                    self.morph_physics = cx.shared.config.island_physics;
                    let has_live = cx.shared.media.current().is_some()
                        || self.recording
                        || cx.shared.sys.transcribing
                        || self.pomo_running
                        || self.activity.is_some();
                    if !has_live {
                        let is_notch = cx.shared.config.island_style == IslandStyle::Notch;
                        self.morph_w.target = if is_notch { 54.0 } else { 48.0 };
                        self.morph_h.target = 8.0;
                        self.morph_r.target = if is_notch { 7.0 } else { 4.0 };
                        self.morph_y.target = if is_notch { 0.0 } else { (crate::BAR_H - 8.0) * 0.5 };
                        self.morph_dx.target = 0.0;
                    } else {
                        self.morph_w.target = self.morph_start.0;
                        self.morph_h.target = self.morph_start.1;
                        self.morph_r.target = self.morph_start.2;
                        self.morph_y.target = self.morph_start.3;
                        self.morph_dx.target = self.morph_start.4;
                    }
                    self.morph_p.target = 0.0;
                    self.morph_at = None;
                }
            }
            Msg::MorphFrame => {
                let now = Instant::now();
                if let Some(until) = self.handoff_until {
                    if now >= until {
                        self.handoff_until = None;
                        cx.close();
                    }
                    return Task::none();
                }
                // `window::frames()` fires once per active Wayland surface in `lume-bar`
                // (~6–7× per VSync tick, <0.5ms apart). Deduplicate by real elapsed time
                // so spring physics advance cleanly ONCE per display refresh (up to 240Hz)!
                let dt = match self.morph_at {
                    Some(prev) => {
                        let raw = now.saturating_duration_since(prev).as_secs_f32();
                        if raw < 0.004 {
                            return Task::none();
                        }
                        raw.min(0.024)
                    }
                    None => 1.0 / 60.0,
                };
                self.morph_at = Some(now);

                // Sync exact pixel-accurate natural height measured by MorphClip on open/tab switch
                // so the spring lands at the exact natural height with zero end-of-animation snap!
                if !self.closing {
                    let exact_h = self.measured_h.get();
                    if exact_h > 40.0 {
                        self.morph_h.target = exact_h;
                    }
                }

                let is_idle_collapse = self.closing && self.morph_h.target <= 9.0;
                // Exact approved asymmetric spring curves from `docs/dynamic-island-redesign.html`
                // (iOS Liquid: ζ ≈ 0.66 expand, ζ ≈ 0.67 collapse — one organic ~6% cushion, zero wiggle).
                // When collapsing into the sleek 48×8 dormant idle handle, use a silky critically-damped
                // deceleration so it melts seamlessly into the topbar handle with zero bounce or snap.
                let ((kw, dw), (kh, dh), (kr, dr), (ky, dy), (kp, dp)) = match (self.morph_physics, self.closing) {
                    (IslandPhysics::Ios, false) => (
                        (265.0, 21.5),
                        (230.0, 20.2),
                        (250.0, 22.0),
                        (265.0, 22.5),
                        (290.0, 25.0),
                    ),
                    (IslandPhysics::Ios, true) if is_idle_collapse => (
                        (210.0, 26.0),
                        (220.0, 27.5),
                        (220.0, 27.5),
                        (215.0, 27.0),
                        (260.0, 27.5),
                    ),
                    (IslandPhysics::Ios, true) => (
                        (205.0, 19.2),
                        (245.0, 21.4),
                        (215.0, 20.4),
                        (225.0, 20.6),
                        (310.0, 26.5),
                    ),
                    (IslandPhysics::Snappy, false) => (
                        (420.0, 31.0),
                        (380.0, 29.0),
                        (420.0, 31.0),
                        (420.0, 31.0),
                        (460.0, 35.0),
                    ),
                    (IslandPhysics::Snappy, true) if is_idle_collapse => (
                        (360.0, 34.0),
                        (380.0, 36.0),
                        (380.0, 36.0),
                        (370.0, 35.0),
                        (440.0, 36.0),
                    ),
                    (IslandPhysics::Snappy, true) => (
                        (320.0, 25.0),
                        (360.0, 27.0),
                        (340.0, 26.0),
                        (350.0, 26.0),
                        (440.0, 34.0),
                    ),
                    (IslandPhysics::Reduced, _) => {
                        self.morph_w = Spring::settled_at(self.morph_w.target);
                        self.morph_h = Spring::settled_at(self.morph_h.target);
                        self.morph_r = Spring::settled_at(self.morph_r.target);
                        self.morph_y = Spring::settled_at(self.morph_y.target);
                        self.morph_dx = Spring::settled_at(self.morph_dx.target);
                        self.morph_p = Spring::settled_at(self.morph_p.target);
                        self.morph_at = None;
                        if self.closing {
                            self.collapsed_done = true;
                            self.closing = false;
                            self.close_started = None;
                            self.handoff_until = Some(now + Duration::from_millis(60));
                            return cosmic::iced::Task::perform(
                                tokio::time::sleep(Duration::from_millis(65)),
                                |_| cosmic::Action::App(Msg::MorphFrame),
                            );
                        }
                        return Task::none();
                    }
                };
                self.morph_w.step_eps(dt, kw, dw, 0.05, 0.08);
                self.morph_h.step_eps(dt, kh, dh, 0.05, 0.08);
                self.morph_r.step_eps(dt, kr, dr, 0.04, 0.08);
                self.morph_y.step_eps(dt, ky, dy, 0.04, 0.08);
                self.morph_dx.step_eps(dt, kw, dw, 0.05, 0.08);
                self.morph_p.step_eps(dt, kp, dp, 0.002, 0.006);
                if self.closing {
                    let elapsed = self
                        .close_started
                        .map(|t| now.saturating_duration_since(t))
                        .unwrap_or_default();
                    let settled = (self.morph_w.val - self.morph_w.target).abs() < 0.6
                        && (self.morph_h.val - self.morph_h.target).abs() < 0.5
                        && (self.morph_y.val - self.morph_y.target).abs() < 0.5
                        && self.morph_w.vel.abs() < 5.0
                        && self.morph_h.vel.abs() < 5.0
                        && self.morph_p.val < 0.02;
                    if settled || elapsed > Duration::from_millis(620) {
                        // Lock at exact collapse target geometry until Wayland unmaps!
                        self.morph_w = Spring::settled_at(self.morph_w.target);
                        self.morph_h = Spring::settled_at(self.morph_h.target);
                        self.morph_r = Spring::settled_at(self.morph_r.target);
                        self.morph_y = Spring::settled_at(self.morph_y.target);
                        self.morph_dx = Spring::settled_at(self.morph_dx.target);
                        self.morph_p = Spring::settled_at(0.0);
                        self.collapsed_done = true;
                        self.closing = false;
                        self.close_started = None;
                        self.morph_at = None;
                        let handoff_ms = if is_idle_collapse { 20 } else { 55 };
                        self.handoff_until = Some(now + Duration::from_millis(handoff_ms));
                        return cosmic::iced::Task::perform(
                            tokio::time::sleep(Duration::from_millis(handoff_ms + 5)),
                            |_| cosmic::Action::App(Msg::MorphFrame),
                        );
                    }
                } else if !self.morphing() {
                    self.morph_at = None;
                    cx.remeasure();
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
                self.art_cache.insert(url, path);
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
                detached::launch("sh", ["-c", "printf %s \"$1\" | wl-copy", "sh", &path]);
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
                detached::launch("sh", ["-c", "printf %s \"$1\" | cliphist decode | wl-copy", "sh", &raw]);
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
        let use_morph = self.morphing() || self.collapsed_done;
        let p = if self.collapsed_done { 0.0 } else { self.morph_p.val.clamp(0.0, 1.0) };
        // Smooth asymmetric crossfade matching `dynamic-island-redesign.html`:
        // compact pill dissolves cleanly over p: 0 -> 0.42; expanded view fades
        // cleanly over p: 0.36 -> 1.0 (and vanishes BEFORE collapse clips text!).
        let compact_op = if use_morph {
            ((0.42 - p) / 0.42).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let exp_op = if use_morph {
            ((p - 0.36) / 0.64).clamp(0.0, 1.0)
        } else {
            1.0
        };

        let t = Tokens::from_config(&shared.look, shared.config.island_skin, exp_op);
        let tab = self.effective_tab(shared);
        let expanded_el: Element<'a, Msg> = if self.collapsed_done || (self.closing && exp_op <= 0.01) {
            widget::Space::new().width(self.target_width()).height(0).into()
        } else {
            let body = match tab {
                Tab::Live => self.live_tab(shared, t),
                Tab::Shelf => self.shelf_tab(t),
                Tab::Focus => self.focus_tab(shared, t),
                Tab::Mirror => self.mirror_tab(t),
            };
            let body_pad = container(body)
                .padding(Padding { top: 10.0, right: 14.0, bottom: 14.0, left: 14.0 })
                .width(Length::Fill);
            column![self.header(shared, t), body_pad].spacing(0).into()
        };

        let is_notch = shared.config.island_style == IslandStyle::Notch;
        let target_w = self.target_width();
        // Subtle organic velocity stretch matching `dynamic-island-redesign.html`,
        // damped smoothly to 1.0 near p = 0 so the 48×7 idle handle never distorts.
        let stretch_w = p.clamp(0.0, 1.0);
        let (sx, sy) = if use_morph && self.morph_physics != IslandPhysics::Reduced {
            (
                1.0 + (self.morph_w.vel * 0.000024 * stretch_w).clamp(-0.024, 0.024),
                1.0 + (self.morph_h.vel * 0.000028 * stretch_w).clamp(-0.026, 0.026),
            )
        } else {
            (1.0, 1.0)
        };
        let cur_w = (self.morph_w.val * sx).clamp(44.0, WIDTH);
        let cur_h = (self.morph_h.val * sy).clamp(6.0, MAX_HEIGHT);
        let cur_r = self.morph_r.val.clamp(3.0, 28.0);
        let cur_y = if is_notch { 0.0 } else { self.morph_y.val.clamp(0.0, 20.0) };
        let offset_x = if use_morph { self.morph_dx.val } else { 0.0 };
        let radius = if is_notch {
            cosmic::iced::border::Radius {
                top_left: 0.0,
                top_right: 0.0,
                bottom_right: cur_r,
                bottom_left: cur_r,
            }
        } else {
            cur_r.into()
        };

        let ambient_on = shared.config.island_ambient && tab == Tab::Live && shared.media.current().is_some();
        let shell_edge = if ambient_on && exp_op > 0.01 {
            let k = exp_op;
            let base = t.shell_edge;
            let target_a = if t.obsidian { 0.10 } else { 0.16 };
            Color::from_rgba(
                base.r * (1.0 - k) + t.accent.r * k,
                base.g * (1.0 - k) + t.accent.g * k,
                base.b * (1.0 - k) + t.accent.b * k,
                base.a * (1.0 - k) + target_a * k,
            )
        } else {
            t.shell_edge
        };
        let has_live = shared.media.current().is_some()
            || self.recording
            || shared.sys.transcribing
            || self.pomo_running
            || self.activity.is_some();
        let base_shell_bg = if ambient_on && t.obsidian {
            Color::from_rgb(
                0.020 + 0.012 * exp_op,
                0.024,
                0.035 + 0.002 * exp_op,
            )
        } else {
            t.shell_bg
        };
        // Match the solid Obsidian black idle capsule (`topbar.rs`, exact integer 48×8 @ y=15, r=4)
        // with its crisp opaque `#383D4A` 0.75px border — 100% opaque fill + border guarantees
        // bit-identical pixel handoff with zero blink and zero gap.
        let (shell_bg, shell_edge, border_w) = if !has_live && p < 0.99 {
            let idle_bg = Color::from_rgb(0.020, 0.024, 0.035);
            let bg_mix = Color::from_rgba(
                idle_bg.r + (base_shell_bg.r - idle_bg.r) * p,
                idle_bg.g + (base_shell_bg.g - idle_bg.g) * p,
                idle_bg.b + (base_shell_bg.b - idle_bg.b) * p,
                1.0,
            );
            let edge_mix = Color::from_rgba(
                0.22 + (shell_edge.r - 0.22) * p,
                0.24 + (shell_edge.g - 0.24) * p,
                0.29 + (shell_edge.b - 0.29) * p,
                1.0 + (shell_edge.a - 1.0) * p,
            );
            let bw = 0.75 + (0.5 - 0.75) * p;
            (bg_mix, edge_mix, bw)
        } else {
            (base_shell_bg, shell_edge, 0.5)
        };

        let compact_el = self.compact_preview(shared, compact_op);
        let (pill_sh_a, pill_sh_y, pill_sh_blur) = if !has_live {
            (0.0, 0.0, 0.0)
        } else if t.obsidian {
            (0.22, 0.5, 3.5)
        } else if t.dark {
            (0.18, 0.5, 3.5)
        } else {
            (0.12, 0.5, 3.5)
        };
        let sh_alpha = if self.collapsed_done {
            0.0
        } else {
            pill_sh_a + (t.shell_shadow.a - pill_sh_a) * p
        };

        let capsule: Element<'a, Msg> = Element::new(MorphClip {
            children: [expanded_el, compact_el],
            target_w,
            cur_w,
            cur_h,
            offset_x,
            use_morph_size: use_morph,
            show_expanded: exp_op > 0.02,
            show_compact: compact_op > 0.02,
            bg: shell_bg,
            edge: if is_notch { Color::TRANSPARENT } else { shell_edge },
            border_width: if is_notch { 0.0 } else { border_w },
            shadow: Shadow {
                color: Color { a: sh_alpha, ..t.shell_shadow },
                offset: Vector::new(0.0, pill_sh_y + (14.0 - pill_sh_y) * p),
                blur_radius: pill_sh_blur + (30.0 - pill_sh_blur) * p,
            },
            radius,
            closing: self.closing,
            measured_h: &self.measured_h,
        });

        container(capsule)
            .width(Length::Fill)
            .align_x(Alignment::Center)
            .padding(Padding { top: cur_y, right: 0.0, bottom: 0.0, left: 0.0 })
            .into()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        let tick = if self.pomo_running || (open && (self.recording || self.playing)) {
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
        };
        let morph = if open && self.morphing() {
            lume_ui::anim::frames().map(|_| Msg::MorphFrame)
        } else {
            Subscription::none()
        };
        Subscription::batch([tick, morph])
    }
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
        "viewer" => "Preview",
        "player" => "Media",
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
}
