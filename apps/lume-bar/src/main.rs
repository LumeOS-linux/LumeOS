// SPDX-License-Identifier: GPL-3.0-or-later
//! lume-bar: the shell's topbar, on our libcosmic, over lume-shell-core.
//!
//! A wlr-layer-shell surface on the bar screen (Settings > Displays' main
//! display, else the first of HDMI-A-1, eDP-1), 38 px tall, reserving its
//! space. Left (left.rs): the workspace pills with their windows' icons, grouped by
//! monitor. Right (right.rs): the tray, the connections group, the load
//! pill; then the date and time, and the status pill (brightness, sound,
//! battery, Control Center, notifications). Popovers, islands, OSDs and
//! toasts are surfaces (surfaces/): one file each, one line in their
//! registry; the islands not ported yet still live in the QML shell,
//! reached over its IPC. `lume-bar msg <toggle|open|close> <surface>` asks
//! the running bar for one.

mod glyphs;
mod halo;
mod hover;
mod idle_pill;
mod icon_cache;
mod left;
mod logging;
mod preview_app;
mod profile;
mod right;
mod services;
mod settings;
mod surfaces;
mod symbols;
mod topbar;
mod trayglyphs;

use std::path::{Path, PathBuf};
use std::time::Duration;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::core::event::wayland::{Event as WlEvent, OutputEvent};
use cosmic::iced::core::event::PlatformSpecific;
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{IcedOutput, SctkLayerSurfaceSettings};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface,
};
use cosmic::iced::widget::stack;
use cosmic::iced::{
    Alignment, Background, Border, Color, Event, Length, Limits, Padding, Radians, Shadow, Subscription, Vector, event,
    gradient, window,
};
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::widget::{self, container, svg, text};
use cosmic::{Application, Element};
use lume_shell_core::monitors::lume_wm;
use lume_shell_core::media;
use lume_ui::backing::{self, BAR_H, FONT_PX};

type WlOutput = cosmic::cctk::wayland_client::protocol::wl_output::WlOutput;

const NAMESPACE: &str = "lume_bar";
const SCRIM_NAMESPACE: &str = "lume_top_scrim";
const PILL_H: f32 = 28.0;
const APP_ICON: f32 = 18.0;
/// The QML shell's fallback order for the bar screen (Config.barScreens).
const BAR_SCREENS: [&str; 2] = ["HDMI-A-1", "eDP-1"];
/// Safety-net delay before placing the bar if preferred output / monitor list
/// never settles during startup.
const PICK_OUTPUT_FALLBACK: Duration = Duration::from_millis(300);
/// Safety-net delay to start deferred background work if no RedrawRequested
/// ever arrives for the bar window.
const BOOT_READY_FALLBACK: Duration = Duration::from_secs(1);

/// Framework7 glyphs are drawn at 90 % of the size asked, as the QML does
/// (Theme.macIconScale): they fill more of the em than Material's.
const F7_SCALE: f32 = 0.9;

fn main() -> cosmic::iced::Result {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "msg") {
        if let Err(e) = surfaces::ipc::send(&args[1..]) {
            eprintln!("lume-bar msg: {e}");
            std::process::exit(1);
        }
        return Ok(());
    }
    logging::init();
    configure_tokio_workers();
    if args.first().is_some_and(|a| a == "--preview") {
        let Some(flags) = preview_app::flags(&args[1..]) else {
            eprintln!("{}", preview_app::usage());
            std::process::exit(2);
        };
        return preview_app::run(flags);
    }
    let settings = lume_ui::settings(Settings::default().no_main_window(true).exit_on_close(false).transparent(true));
    cosmic::app::run::<Bar>(settings, ())
}

/// The shell's colours (lume_ui::palette), shared by the bar and every
/// surface.
pub type Look = lume_ui::palette::Palette;

/// The palette now (lume_ui::theme: COSMIC's mode, the shell accent and
/// opacity). Live through `lume_ui::theme::subscription` (Message::Look).
fn read_look() -> Look {
    lume_ui::theme::current()
}

/// settings.json `shell_animations` (Theme.animationsEnabled), default on.
fn read_animations() -> bool {
    settings::flag("shell_animations", true)
}

/// The segments of the status pill (hover and clicks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seg {
    Brightness,
    Sound,
    Battery,
    ControlCenter,
    Bell,
    /// Sidecar, Phone Mirroring or Universal Control is on.
    InUse,
    Wifi,
    Uplink,
    Vpn,
    Bluetooth,
    Devices,
    Clipsync,
    Ram,
    Fan,
    TrayChevron,
    Tray(usize),
    Media,
    ScreenRec,
    Voice,
    Search,
    SystemMenu,
    AppMenu,
    WsActive,
    Island,
}

impl Seg {
    /// The applet pill that opens `name`: `lume-bar msg press <name>` is a
    /// click on it (the card opens under it, from another one if open).
    fn opening(name: &str) -> Option<Seg> {
        Seg::APPLETS.into_iter().find(|seg| seg.popup() == Some(name))
    }

    /// An applet's pill (`surfaces::APPLETS`).
    pub fn is_applet(self) -> bool {
        Seg::APPLETS.contains(&self)
    }

    /// The pills that open an applet's card, as `surfaces::APPLETS` lists them.
    const APPLETS: [Seg; 11] = [
        Seg::Bluetooth,
        Seg::Wifi,
        Seg::Sound,
        Seg::Clipsync,
        Seg::Brightness,
        Seg::Battery,
        Seg::Uplink,
        Seg::Vpn,
        Seg::Fan,
        Seg::Devices,
        Seg::ControlCenter,
    ];

    /// The surface whose being open keeps the segment lit.
    pub fn surface(self) -> Option<&'static str> {
        match self {
            Seg::Bell => Some("notifications"),
            Seg::Ram => Some("procs"),
            Seg::TrayChevron => Some("trayflyout"),
            _ => self.popup(),
        }
    }

    /// The surface a segment opens under itself.
    pub fn popup(self) -> Option<&'static str> {
        match self {
            Seg::Brightness => Some("display"),
            Seg::Sound => Some("sound"),
            Seg::Battery => Some("battery"),
            Seg::Uplink => Some("uplink"),
            Seg::Vpn => Some("vpn"),
            Seg::Wifi => Some("wifi"),
            Seg::Bluetooth => Some("bluetooth"),
            Seg::Clipsync => Some("clipsync"),
            Seg::Media => Some("island"),
            Seg::Fan => Some("fan"),
            Seg::Devices => Some("devices"),
            Seg::ControlCenter => Some("cc"),
            Seg::SystemMenu => Some("system_menu"),
            Seg::AppMenu => Some("app_menu"),
            Seg::WsActive => Some("ws_list"),
            Seg::Island => Some("island"),
            _ => None,
        }
    }

    fn id(self) -> WidgetId {
        WidgetId::new(match self {
            Seg::Brightness => "seg-brightness",
            Seg::Sound => "seg-sound",
            Seg::Battery => "seg-battery",
            Seg::ControlCenter => "seg-cc",
            Seg::Bell => "seg-bell",
            Seg::InUse => "seg-in-use",
            Seg::Wifi => "seg-wifi",
            Seg::Uplink => "seg-uplink",
            Seg::Vpn => "seg-vpn",
            Seg::Bluetooth => "seg-bluetooth",
            Seg::Devices => "seg-devices",
            Seg::Clipsync => "seg-clipsync",
            Seg::Ram => "seg-ram",
            Seg::Fan => "seg-fan",
            Seg::TrayChevron => "seg-tray-chevron",
            Seg::Tray(_) => "seg-tray",
            Seg::Media => "seg-media",
            Seg::ScreenRec => "seg-screenrec",
            Seg::Voice => "seg-voice",
            Seg::Search => "seg-search",
            Seg::SystemMenu => "seg-system-menu",
            Seg::AppMenu => "seg-app-menu",
            Seg::WsActive => "seg-ws-active",
            Seg::Island => "seg-island",
        })
    }
}

const PANEL_ID: &str = "bar-panel";

#[derive(Debug, Clone)]
pub enum Message {
    /// A service's new state (services.rs).
    Service(services::Update),
    Media(media::State),
    MediaCmd(media::Command),
    Minute,
    ClockSecond,
    SettingsChanged,
    WallpaperChanged,
    WallpaperSampled(Option<WallpaperKey>, Option<WallTop>),
    Output(Option<String>, WlOutput, bool),
    PickOutput,
    /// First `RedrawRequested` observed on the bar's own window.
    FirstFrame(window::Id),
    /// Fires right after the bar's first frame commits to start deferred services,
    /// overlays, shortcuts, watchers, and staggered app prewarms.
    BootReady,
    /// The topbar's own messages (topbar.rs).
    Topbar(topbar::Msg),
    /// A popover segment pressed (from the topbar).
    Press(Seg),
    /// The pointer rested on an applet's pill with another one's card open.
    HoverSwitch(Seg),
    ThemeChanged,
    /// The shell's palette changed (light/dark, accent, opacity).
    Look(Look),
    Noop,
    /// Close every surface (from the topbar: drags, menus).
    ClosePopup,
    /// The surfaces' host (surfaces/mod.rs).
    Surfaces(surfaces::Event),
    /// Native touchpad / touchscreen gesture streamed by `lume-comp`.
    TouchGesture(lume_wm::TouchGesture),
    /// What lume-comp says of the popups' material (F70): whether it has it,
    /// and each surface's tone (`popup_tone`).
    ToneNews(lume_wm::ToneNews),
    /// The tones lume-comp has now, asked for when the island's lens came back.
    LensTones(u64, Vec<lume_wm::PopupTone>),
    /// `--preview` with LUME_BAR_DEMO: the n-th step of the open/close cycle.
    Demo(u32),
    /// `--preview --shot`: draw it, write it, leave.
    Shot,
}

/// What the topbar reads of the services: the fields themselves, so the
/// topbar can be borrowed mutably next to it.
macro_rules! ctx {
    ($bar:expr) => {{
        topbar::Ctx {
            sv: &$bar.sv,
            media: &$bar.media,
            island: $bar.surfaces.island.surface.pill_state(),
            island_open: $bar.surfaces.is_open("island") && $bar.surfaces.island.surface.covers_topbar(),
            applet_open: $bar.surfaces.applet_open(),
            open: $bar.surfaces.open_names(),
            island_morph: $bar.surfaces.is_open("island").then(|| $bar.surfaces.island.surface.morph()),
            look: $bar.effective_bar_look(),
            off: $bar.off_ink(),
            mark: $bar.mark_ink(),
            least: $bar.backing().map_or(0.0, |b| b.text),
            base_look: $bar.look,
            config: $bar.config,
            now: $bar.now,
        }
    }};
}

/// What the surfaces read: the services' states, borrowed field by field so
/// the registry can be borrowed mutably next to it.
macro_rules! shared {
    ($bar:expr) => {
        surfaces::Shared {
            look: $bar.look,
            animations: $bar.animations,
            config: $bar.config,
            sv: &$bar.sv,
            media: &$bar.media,
        }
    };
}

/// lume-comp asked for its tones, as question `asked` (`LensAsk`).
fn ask_lens_tones(asked: u64) -> Task<Message> {
    cosmic::task::future(async move {
        let path = lume_wm::lume_comp::socket_path();
        Message::LensTones(asked, lume_wm::lume_comp::popup_tones_at(&path).await.unwrap_or_default().tones)
    })
}

struct Bar {
    sv: services::Services,
    core: Core,
    /// The bar's layer, and the output it was made on.
    surface: Option<(window::Id, WlOutput)>,
    /// Extended `Layer::Bottom` wallpaper scrim (`backing::scrim_h` px tall, click-through, behind windows)
    /// used in Tahoe `Transparent` mode so the scrim feathers smoothly past the 38 px bar.
    scrim_surface: Option<(window::Id, WlOutput)>,
    outputs: Vec<(Option<String>, WlOutput)>,
    now: chrono::DateTime<chrono::Local>,
    look: Look,
    config: topbar::TopbarConfig,
    /// Cached `(path, mtime, size)` last sampled for Tahoe adaptive ink.
    wallpaper_key: Option<WallpaperKey>,
    /// The top 4% band of the current wallpaper.
    wallpaper_top: Option<WallTop>,
    /// What the bar writes on, as last worked out ([`Bar::backing`]).
    backing: std::cell::Cell<Option<(backing::Ask, u64, backing::Backing)>>,
    /// Tracks the last ink and red built into the topbar's SVG glyphs so we rebuild when one turns.
    last_bar_inks: (Color, Color),
    /// True once the bar's own layer surface has seen its first `RedrawRequested`.
    first_frame_seen: bool,
    /// True once deferred startup work (non-first-frame services, overlays,
    /// shortcuts, watchers, and app prewarms) has been started.
    boot_ready: bool,
    animations: bool,
    surfaces: surfaces::Registry,
    media: media::State,
    topbar: topbar::Topbar,
    /// lume-comp asked for the island's lenses' tones (R-25A).
    lens_ask: surfaces::island::glass::LensAsk,
}

impl Bar {
    fn preferred_output_name() -> Option<String> {
        // LUME_BAR_OUTPUT pins the bar to one output (tests, a second bar).
        std::env::var("LUME_BAR_OUTPUT")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| settings::text("primary_display"))
    }

    /// The output the bar belongs on: the main display, else the first of
    /// the fallback list, else any.
    fn wanted_output(&self) -> Option<&(Option<String>, WlOutput)> {
        let primary = Self::preferred_output_name();
        let by_name = |n: &str| self.outputs.iter().find(|(name, _)| name.as_deref() == Some(n));
        primary
            .as_deref()
            .and_then(by_name)
            .or_else(|| BAR_SCREENS.iter().find_map(|n| by_name(n)))
            .or_else(|| self.outputs.first())
    }

    /// True once the currently known Wayland outputs already include the
    /// highest-priority connected output, so `place()` can run immediately
    /// without waiting for `PICK_OUTPUT_FALLBACK` and without flashing on a
    /// secondary monitor before the preferred one arrives.
    fn should_place_now(&self) -> bool {
        let outputs: Vec<Option<&str>> = self.outputs.iter().map(|(n, _)| n.as_deref()).collect();
        let monitors: Vec<&str> = self.sv.hypr.monitors.iter().map(|m| m.name.as_str()).collect();
        let preferred = Self::preferred_output_name();
        can_place_output(&outputs, &monitors, preferred.as_deref())
    }

    /// What the surfaces' host needs of the bar.
    fn env(&self) -> surfaces::Env {
        let named = |(n, o): &(Option<String>, WlOutput)| (n.clone().unwrap_or_default(), o.clone());
        let focused = self.sv.hypr.monitors.iter().find(|m| m.focused).map(|m| m.name.as_str());
        surfaces::Env {
            bar: self.wanted_output().map(named),
            bar_window: self.surface.as_ref().map(|(id, _)| *id),
            focused: focused.and_then(|f| self.outputs.iter().find(|(n, _)| n.as_deref() == Some(f))).map(named),
            panel: WidgetId::new(PANEL_ID),
            screens: self.screens(),
        }
    }

    /// Every monitor Hyprland reports that has an output here, in logical
    /// px (using Hyprland's snapped 1/120 scale, rounding, and rotation swap).
    fn screens(&self) -> Vec<(surfaces::Screen, WlOutput)> {
        let bar = self.wanted_output().and_then(|(n, _)| n.clone());
        self.sv
            .hypr
            .monitors
            .iter()
            .filter_map(|m| {
                let (_, output) = self.outputs.iter().find(|(n, _)| n.as_deref() == Some(m.name.as_str()))?;
                let scale = lume_shell_core::monitors::snap_scale(m.scale);
                if m.focused {
                    lume_ui::scroll::set_display_scale(scale as f32);
                }
                let (lw, lh) = m.logical_size();
                let on_it = bar.as_deref() == Some(m.name.as_str());
                if on_it {
                    lume_ui::pace::set_refresh(m.refresh as f32);
                }
                let screen = surfaces::Screen {
                    name: m.name.clone(),
                    width: lw as f32,
                    height: lh as f32,
                    bar: on_it,
                    focused: m.focused,
                };
                Some((screen, output.clone()))
            })
            .collect()
    }

    /// Takes settings.json as last read (settings.rs): no disk here.
    fn take_settings(&mut self) {
        self.config = topbar::TopbarConfig::read();
        self.topbar.read_settings();
        self.animations = read_animations();
        hover::set_animated(self.animations);
    }

    fn surfaces(&mut self, event: surfaces::Event) -> Task<Message> {
        let env = self.env();
        let shared = shared!(self);
        self.surfaces.handle(event, &shared, env)
    }

    /// True when Tahoe `Transparent` mode should use light (white) ink on the wallpaper.
    fn tahoe_white_ink(&self) -> bool {
        if let Some(b) = self.backing() {
            return b.light;
        }
        match self.config.topbar_tahoe_ink {
            topbar::TahoeInk::Light => true,
            topbar::TahoeInk::Dark => false,
            topbar::TahoeInk::Auto => ink_is_light(self.wallpaper_top.map(|w| w.luminance), self.look.dark),
        }
    }

    /// What the bar writes on in the `Transparent` style of the new look:
    /// its ink, the veil that makes it read and the plate of an open item.
    /// None in the others, and in today's look.
    fn backing(&self) -> Option<backing::Backing> {
        if !surfaces::kit::nevoa() || self.config.topbar_style != topbar::TopbarStyle::Transparent {
            return None;
        }
        let ask = backing::Ask {
            wall: self.wallpaper_top.map(|w| w.hard),
            luminance: self.wallpaper_top.map(|w| w.luminance),
            ink: match self.config.topbar_tahoe_ink {
                topbar::TahoeInk::Light => Some(true),
                topbar::TahoeInk::Dark => Some(false),
                topbar::TahoeInk::Auto => None,
            },
            floor: if self.config.topbar_tahoe_scrim { self.config.topbar_tahoe_scrim_opacity } else { 0.0 },
        };
        let last = self.backing.get();
        if let Some((was, tokens, b)) = last
            && was == ask
            && tokens == self.look.tokens
        {
            return Some(b);
        }
        let b = ask.answer(&self.look.bar, last.is_none_or(|(_, _, b)| b.light));
        self.backing.set(Some((ask, self.look.tokens, b)));
        Some(b)
    }

    /// The veil over the wallpaper.
    fn veil(&self) -> backing::Veil {
        let own = if self.config.topbar_tahoe_scrim { self.config.topbar_tahoe_scrim_opacity.clamp(0.04, 0.75) } else { 0.0 };
        self.backing().map_or(backing::Veil::drawn(own), |b| b.veil)
    }

    /// The bar of the `Glass` style on the popups' material (F70, variation A
    /// «faixa de vidro»), at its tone: when Settings has Popup transparency.
    fn bar_glass(&self) -> Option<Look> {
        if self.config.topbar_style != topbar::TopbarStyle::Glass {
            return None;
        }
        surfaces::tone::look_for(NAMESPACE, &self.look)
    }

    /// Effective look for bare items directly on the topbar: applies adaptive Tahoe
    /// ink in `Transparent` mode (windows are clamped strictly below topbar + outer gap),
    /// and the popups' material at the bar's tone in `Glass` mode when it is on.
    fn effective_bar_look(&self) -> Look {
        if let Some(glass) = self.bar_glass() {
            return glass;
        }
        if self.config.topbar_style == topbar::TopbarStyle::Transparent {
            let white = self.tahoe_white_ink();
            let mut l = self.look;
            l.dark = white;
            let bar = l.bar.get(white);
            l.fg = bar.ink;
            l.fg_subtle = bar.ink_2;
            if let Some(b) = self.backing() {
                l.fg_subtle = surfaces::kit::no_fainter(bar.ink_2, b.text);
                // A pill with a plate of its own (what plays, a recording) is
                // on the bar's: the theme's could be as light as the ink.
                (l.pill, l.hover) = (b.ws_on, b.hover);
                l.danger = b.mark(l.danger);
                let bar = if white { &mut l.bar.dark } else { &mut l.bar.light };
                (bar.on, bar.hover, bar.ws_on) = (b.on, b.hover, b.ws_on);
            }
            l
        } else {
            self.look
        }
    }

    /// The ink of a sign on the bar that is off: what is second in a text can
    /// be as strong as the ink over a hard wallpaper, and this cannot, or it
    /// would say that it is on.
    fn off_ink(&self) -> Color {
        match self.backing() {
            Some(b) => surfaces::kit::no_fainter(self.look.bar.get(b.light).ink_2, b.sign),
            None => self.effective_bar_look().fg_subtle,
        }
    }

    /// The accent of a sign on the bar.
    fn mark_ink(&self) -> Color {
        let accent = self.effective_bar_look().accent;
        self.backing().map_or(accent, |b| b.mark(accent))
    }

    /// What the drawn glyphs are in: the ink, and the red of a low battery.
    fn glyph_inks(&self) -> (Color, Color) {
        let look = self.effective_bar_look();
        (look.fg, look.danger)
    }

    /// The theme turned, or lume-comp went or came back, while the island's
    /// lenses' tones were asked: asked again (`LensAsk::again`).
    fn ask_lens_tones_again(&mut self) -> Task<Message> {
        self.lens_ask.again().map_or_else(Task::none, ask_lens_tones)
    }

    /// Rebuilds the topbar's speaker/battery/CC SVG glyphs whenever the effective foreground ink changes.
    fn sync_bar_glyphs(&mut self) -> bool {
        let inks = self.glyph_inks();
        if inks != self.last_bar_inks {
            self.last_bar_inks = inks;
            let c = ctx!(self);
            self.topbar.rebuild_glyphs(&c);
            true
        } else {
            false
        }
    }

    /// Whether Tahoe `Transparent` + `Auto` ink currently needs wallpaper luminance.
    fn needs_wallpaper_sample(&self) -> bool {
        self.config.topbar_style == topbar::TopbarStyle::Transparent
            && (surfaces::kit::nevoa() || self.config.topbar_tahoe_ink == topbar::TahoeInk::Auto)
    }

    /// Async task to sample the top band luminance of the active wallpaper
    /// (checking the on-disk `(path, mtime, size)` cache before decoding).
    fn sample_wallpaper(&self) -> Task<Message> {
        if !self.needs_wallpaper_sample() {
            return Task::none();
        }
        let dark = self.look.dark;
        let prev = self.wallpaper_key.clone();
        cosmic::task::future(async move {
            let res = tokio::task::spawn_blocking(move || sample_wallpaper_top(dark, prev.as_ref()))
                .await
                .ok()
                .flatten();
            match res {
                Some((key, top)) => Message::WallpaperSampled(key, top),
                None => Message::Noop,
            }
        })
    }

    /// Puts the bar on the wanted output, moving it if needed. What hangs from
    /// it closes as it goes: under a bar that is not there, it is lost.
    fn place(&mut self) -> Task<Message> {
        let Some((_, output)) = self.wanted_output().cloned() else { return Task::none() };
        let bar_task = if let Some((_, on)) = &self.surface
            && *on == output
        {
            Task::none()
        } else {
            // Its layer forgotten, the screen it was on is gone (`layer_left`).
            let there = self.surface.is_some();
            let hanging = self.surfaces.close_hanging(&shared!(self), there);
            let old = self.surface.take().map(|(id, _)| destroy_layer_surface(id)).unwrap_or_else(Task::none);
            let id = window::Id::unique();
            self.surface = Some((id, output.clone()));
            let new = old.chain(get_layer_surface(SctkLayerSurfaceSettings {
                id,
                layer: Layer::Top,
                keyboard_interactivity: KeyboardInteractivity::None,
                anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
                output: IcedOutput::Output(output.clone()),
                namespace: NAMESPACE.to_string(),
                size: Some((None, Some(BAR_H as u32))),
                exclusive_zone: BAR_H as i32,
                size_limits: Limits::NONE.min_width(1.0).min_height(BAR_H).max_width(16384.0).max_height(BAR_H),
                ..Default::default()
            }));
            Task::batch([new, hanging])
        };
        let scrim_task = self.sync_scrim_surface();
        Task::batch([bar_task, scrim_task])
    }

    /// Starts everything deferred past the bar's first frame (idempotent).
    fn finish_boot(&mut self) -> Task<Message> {
        if self.boot_ready {
            window::changed(None);
            return Task::none();
        }
        self.boot_ready = true;
        self.surfaces.set_overlays_ready(true);
        let sync = self.surfaces(surfaces::Event::Sync);
        // The surfaces made ahead, parked, so the first open is smooth too.
        let warm = cosmic::task::future(async {
            tokio::time::sleep(surfaces::WARM_AFTER).await;
            Message::Surfaces(surfaces::Event::Warm)
        });
        // Signal lume-launcher-ui to warm up now that the bar has painted its first frame.
        let launcher_warm = run(async {
            notify_launcher_warm_at(&launcher_socket_path()).await;
        });
        // Prewarm Monitor, Launchpad and Settings only on machines with > 8 GiB RAM,
        // staggered well after the first frame so startup has no CPU/GPU contention.
        let high_ram = lume_shell_core::shell::roomy();
        let monitor = if high_ram {
            run(async {
                tokio::time::sleep(MONITOR_PREWARM_AFTER).await;
                topbar::monitor_launch("prewarm").await;
            })
        } else {
            Task::none()
        };
        let launchpad = if high_ram {
            run(async {
                tokio::time::sleep(LAUNCHPAD_PREWARM_AFTER).await;
                lume_shell_core::shell::prewarm_launchpad();
            })
        } else {
            Task::none()
        };
        let settings = if high_ram {
            run(async {
                tokio::time::sleep(SETTINGS_PREWARM_AFTER).await;
                lume_shell_core::shell::open_settings("prewarm");
            })
        } else {
            Task::none()
        };
        // Only decode the wallpaper if Tahoe Transparent + Auto missed the disk cache in init().
        let sample_wall = if self.wallpaper_key.is_none() { self.sample_wallpaper() } else { Task::none() };
        Task::batch([sync, warm, launcher_warm, monitor, launchpad, settings, sample_wall])
    }

    /// Mounts or removes the extended `Layer::Bottom` wallpaper scrim (`backing::scrim_h` px tall,
    /// click-through, strictly above `hyprpaper` and behind all app windows).
    fn sync_scrim_surface(&mut self) -> Task<Message> {
        let want = self.config.topbar_style == topbar::TopbarStyle::Transparent && !self.veil().is_none();
        if !want {
            return self
                .scrim_surface
                .take()
                .map(|(id, _)| destroy_layer_surface(id))
                .unwrap_or_else(Task::none);
        }
        let Some((_, output)) = self.wanted_output().cloned() else { return Task::none() };
        if let Some((_, on)) = &self.scrim_surface
            && *on == output
        {
            return Task::none();
        }
        let old = self
            .scrim_surface
            .take()
            .map(|(id, _)| destroy_layer_surface(id))
            .unwrap_or_else(Task::none);
        let id = window::Id::unique();
        self.scrim_surface = Some((id, output.clone()));
        let h = backing::scrim_h();
        old.chain(get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Bottom,
            keyboard_interactivity: KeyboardInteractivity::None,
            anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            output: IcedOutput::Output(output),
            namespace: SCRIM_NAMESPACE.to_string(),
            size: Some((None, Some(h as u32))),
            exclusive_zone: -1,
            input_zone: Some(Vec::new()),
            size_limits: Limits::NONE.min_width(1.0).min_height(h).max_width(16384.0).max_height(h),
            ..Default::default()
        }))
    }
}

/// The media service's command channel (set once its stream starts).
static MEDIA_TX: std::sync::OnceLock<tokio::sync::mpsc::UnboundedSender<media::Command>> = std::sync::OnceLock::new();

fn media_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let media::Handle { mut rx, tx } = media::spawn();
        let _ = MEDIA_TX.set(tx);
        loop {
            let state = rx.borrow_and_update().clone();
            if out.send(Message::Media(state)).await.is_err() {
                return;
            }
            if rx.changed().await.is_err() {
                return;
            }
        }
    })
}

/// Delay until just past the next minute boundary (never panics on leap seconds).
fn until_next_minute(sec: u32, nanos: u32) -> Duration {
    let left = (60.0 - sec as f64 - nanos as f64 / 1e9).clamp(0.0, 60.0);
    Duration::from_secs_f64(left + 0.02)
}

/// Delay until just past the next second boundary.
fn until_next_second(nanos: u32) -> Duration {
    let left = (1.0 - nanos as f64 / 1e9).clamp(0.0, 1.0);
    Duration::from_secs_f64(left + 0.005)
}

/// A tick at every minute boundary (active ONLY when `topbar_clock_seconds` is
/// disabled; `settings_stream` handles live settings.json updates via `AsyncFd`
/// inotify).
fn minute_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use chrono::Timelike;
        use cosmic::iced::futures::SinkExt;
        loop {
            let now = chrono::Local::now();
            tokio::time::sleep(until_next_minute(now.second(), now.nanosecond())).await;
            if out.send(Message::Minute).await.is_err() {
                return;
            }
        }
    })
}

/// A tick at every second boundary (active ONLY when `topbar_clock_seconds` is enabled).
fn clock_second_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use chrono::Timelike;
        use cosmic::iced::futures::SinkExt;
        loop {
            let now = chrono::Local::now();
            tokio::time::sleep(until_next_second(now.nanosecond())).await;
            if out.send(Message::ClockSecond).await.is_err() {
                return;
            }
        }
    })
}

/// Subscribes to native touchpad / touchscreen gestures streamed by `lume-comp`.
fn touch_gesture_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(16, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let (state_rx, mut gesture_rx) = lume_wm::lume_comp::subscribe_with_gestures();
        loop {
            match gesture_rx.recv().await {
                Ok(gesture) => {
                    if out.send(Message::TouchGesture(gesture)).await.is_err() {
                        break;
                    }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
        drop(state_rx);
    })
}

/// lume-comp's word on the popups' material (F70): whether it has it and
/// every surface's tone as the bar connects, then each tone as it changes
/// (`popup_tone`).
fn popup_tone_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(16, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut news = lume_wm::lume_comp::subscribe_popup_tones();
        while let Some(news) = news.recv().await {
            if out.send(Message::ToneNews(news)).await.is_err() {
                return;
            }
        }
    })
}

/// Zero-polling async inotify watcher on `~/.config/lumeos/settings.json` so
/// topbar & Dynamic Island settings apply live the instant they are written.
fn settings_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let path = lume_settings_core::store::default_path();
        tokio::spawn(lume_shell_core::file_watch::watch_to_channel("lume-bar-settings", path, tx, || ()));
        while rx.recv().await.is_some() {
            while rx.try_recv().is_ok() {}
            let _ = tokio::task::spawn_blocking(settings::reload).await;
            if out.send(Message::SettingsChanged).await.is_err() {
                return;
            }
        }
    })
}

/// Zero-polling async inotify watcher on `~/.config/lumeos/wallpaper.conf` so Tahoe
/// adaptive ink updates the instant the user switches wallpapers.
fn wallpaper_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(4, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<()>();
        let path = lume_settings_core::wallpapers::state_path();
        tokio::spawn(lume_shell_core::file_watch::watch_to_channel("lume-bar-wallpaper", path, tx, || ()));
        while rx.recv().await.is_some() {
            while rx.try_recv().is_ok() {}
            if out.send(Message::WallpaperChanged).await.is_err() {
                return;
            }
        }
    })
}

/// File identity for the on-disk wallpaper top-band luminance cache.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct WallpaperKey {
    path: String,
    mtime_secs: u64,
    mtime_nanos: u32,
    size: u64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct WallpaperCacheEntry {
    #[serde(flatten)]
    key: WallpaperKey,
    /// What a bar of before reads; this one, `luminance`, or this as a guess
    /// until it has read the picture again.
    dark_top: bool,
    /// None in an entry of before: read again.
    #[serde(default)]
    luminance: Option<f64>,
    #[serde(default)]
    hard: Option<backing::Hard>,
}

/// What is known of a wallpaper's top band.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WallTop {
    /// How light it is (0 to 1).
    luminance: f64,
    /// Its parts hardest to read on.
    hard: backing::Hard,
}

/// The luminance up to which a wallpaper takes light ink.
fn dark_to() -> f64 {
    f64::from(lume_ui::tokens::now().bar.wall_dark_to)
}

/// Whether the bar writes in light ink straight on the wallpaper: as the
/// wallpaper is, whatever the theme, which only says when there is none to
/// read.
fn ink_is_light(wallpaper: Option<f64>, theme_dark: bool) -> bool {
    wallpaper.map_or(theme_dark, |y| y < dark_to())
}

const WALLPAPER_CACHE_CAP: usize = 16;

fn wallpaper_cache_path() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache"));
    base.join("lumeos/wallpaper-top-dark.json")
}

/// The wallpaper `wallpaper.conf` names, if it is there and names one.
fn resolve_active_wallpaper(is_dark_theme: bool) -> Option<String> {
    let raw = std::fs::read_to_string(lume_settings_core::wallpapers::state_path()).ok()?;
    wallpaper_named(&raw, is_dark_theme)
}

fn wallpaper_named(raw: &str, is_dark_theme: bool) -> Option<String> {
    let mut main_wall = String::new();
    let mut light_wall = String::new();
    let mut dark_wall = String::new();
    let mut per_scheme = false;
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "wallpaper" => main_wall = v.to_string(),
            "wallpaper_light" => light_wall = v.to_string(),
            "wallpaper_dark" => dark_wall = v.to_string(),
            "per_scheme" => per_scheme = matches!(v, "on" | "true" | "1"),
            _ => {}
        }
    }
    let chosen = if per_scheme {
        let candidate = if is_dark_theme { &dark_wall } else { &light_wall };
        if !candidate.is_empty() { candidate.clone() } else { main_wall }
    } else {
        main_wall
    };
    (!chosen.is_empty()).then_some(chosen)
}

fn wallpaper_file_key(path: &str) -> WallpaperKey {
    let meta = std::fs::metadata(path).ok();
    let (mtime_secs, mtime_nanos) = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    let size = meta.map(|m| m.len()).unwrap_or(0);
    WallpaperKey { path: path.to_string(), mtime_secs, mtime_nanos, size }
}

fn load_wallpaper_cache(cache_path: &Path) -> Vec<WallpaperCacheEntry> {
    std::fs::read_to_string(cache_path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn lookup_wallpaper_cache(cache_path: &Path, key: &WallpaperKey) -> Option<WallTop> {
    let e = load_wallpaper_cache(cache_path).into_iter().find(|e| e.key == *key)?;
    Some(WallTop { luminance: e.luminance?, hard: e.hard? })
}

fn save_wallpaper_cache(cache_path: &Path, entries: &[WallpaperCacheEntry]) {
    if let Some(dir) = cache_path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let Ok(json) = serde_json::to_string(entries) else { return };
    let tmp = cache_path.with_extension(format!("json.{}.tmp", std::process::id()));
    if std::fs::write(&tmp, json).is_ok() {
        if std::fs::rename(&tmp, cache_path).is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
    } else {
        let _ = std::fs::remove_file(&tmp);
    }
}

/// What an entry of before says of `key`'s top band, dark or light: enough
/// for the first frame, so that the ink does not turn on screen once the
/// picture is read.
fn guess_wallpaper_top(cache_path: &Path, key: &WallpaperKey) -> Option<WallTop> {
    let e = load_wallpaper_cache(cache_path).into_iter().find(|e| e.key == *key)?;
    // Not dark says no more than that: how light, once it is read.
    let (luminance, gray) = if e.dark_top { (0.0, 0) } else { (dark_to(), u8::MAX) };
    Some(WallTop { luminance: e.luminance.unwrap_or(luminance), hard: e.hard.unwrap_or(backing::Hard::flat([gray; 3])) })
}

/// What the disk has of the active wallpaper's top band, without decoding:
/// its key too when it is its luminance, none when only a guess, so that the
/// picture is read.
fn cached_wallpaper_top(is_dark_theme: bool) -> (Option<WallpaperKey>, Option<WallTop>) {
    let Some(path) = resolve_active_wallpaper(is_dark_theme) else { return (None, None) };
    let (cache, key) = (wallpaper_cache_path(), wallpaper_file_key(&path));
    match lookup_wallpaper_cache(&cache, &key) {
        Some(top) => (Some(key), Some(top)),
        None => (None, guess_wallpaper_top(&cache, &key)),
    }
}

fn read_wallpaper_top(path: &Path) -> Option<WallTop> {
    let band = lume_settings_core::wallpapers::top_band(path)?;
    let hard = backing::Hard::of(&band.seen, &Look::new(false, Color::BLACK, 1.0).bar)?;
    Some(WallTop { luminance: band.luminance, hard })
}

fn sample_wallpaper_file_with(
    cache_path: &Path,
    chosen: &str,
    prev_key: Option<&WallpaperKey>,
    decode: impl FnOnce(&Path) -> Option<WallTop>,
) -> Option<(Option<WallpaperKey>, Option<WallTop>)> {
    if chosen.is_empty() {
        return Some((None, None));
    }
    let key = wallpaper_file_key(chosen);
    if prev_key == Some(&key) {
        return None;
    }
    if let Some(top) = lookup_wallpaper_cache(cache_path, &key) {
        return Some((Some(key), Some(top)));
    }
    let top = decode(Path::new(chosen));
    if let Some(WallTop { luminance, hard }) = top {
        let mut entries = load_wallpaper_cache(cache_path);
        entries.retain(|e| e.key.path != key.path);
        entries.insert(0, WallpaperCacheEntry { key: key.clone(), dark_top: luminance < dark_to(), luminance: Some(luminance), hard: Some(hard) });
        entries.truncate(WALLPAPER_CACHE_CAP);
        save_wallpaper_cache(cache_path, &entries);
    }
    Some((Some(key), top))
}

/// Resolves the active wallpaper from `~/.config/lumeos/wallpaper.conf` and samples
/// the average luminance of its top band (`None` if unchanged), using
/// an on-disk `(path, mtime, size)` cache so startup avoids re-decoding the image.
fn sample_wallpaper_top(
    is_dark_theme: bool,
    prev_key: Option<&WallpaperKey>,
) -> Option<(Option<WallpaperKey>, Option<WallTop>)> {
    // Without one named, there is none: what was read of the last is not of now.
    let chosen = resolve_active_wallpaper(is_dark_theme).unwrap_or_default();
    sample_wallpaper_file_with(&wallpaper_cache_path(), &chosen, prev_key, read_wallpaper_top)
}

/// Bounded worker pool for the bar's async services (avoids spawning one
/// `tokio-rt-worker` thread per host CPU core on 16+ thread machines).
const TOKIO_WORKERS: usize = 4;

/// Sets `TOKIO_WORKER_THREADS` before any thread is spawned so `cosmic::app::run`
/// (which creates iced's default tokio runtime directly) uses `TOKIO_WORKERS`.
fn configure_tokio_workers() {
    if std::env::var_os("TOKIO_WORKER_THREADS").is_none() {
        // SAFETY: invoked once at process startup while single-threaded.
        unsafe { std::env::set_var("TOKIO_WORKER_THREADS", TOKIO_WORKERS.to_string()) };
    }
}

impl Application for Bar {
    type Executor = cosmic::executor::Default;
    type Flags = ();
    type Message = Message;
    const APP_ID: &'static str = "org.lumeos.Bar";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, _: ()) -> (Self, Task<Message>) {
        let look = read_look();
        let config = topbar::TopbarConfig::read();
        let (wallpaper_key, wallpaper_top) =
            if config.topbar_style == topbar::TopbarStyle::Transparent
                && (surfaces::kit::nevoa() || config.topbar_tahoe_ink == topbar::TahoeInk::Auto)
            {
                cached_wallpaper_top(look.dark)
            } else {
                (None, None)
            };
        let mut bar = Bar {
            core,
            sv: services::Services::default(),
            surface: None,
            scrim_surface: None,
            outputs: Vec::new(),
            now: chrono::Local::now(),
            look,
            config,
            wallpaper_key,
            wallpaper_top,
            backing: Default::default(),
            last_bar_inks: (look.fg, look.danger),
            first_frame_seen: false,
            boot_ready: false,
            animations: read_animations(),
            surfaces: surfaces::Registry::default(),
            media: media::State::default(),
            topbar: topbar::Topbar::new(look),
            lens_ask: Default::default(),
        };
        bar.surfaces.set_overlays_ready(false);
        bar.sync_bar_glyphs();
        hover::set_animated(bar.animations);
        // Outputs arrive as Wayland events and trigger `place()` immediately
        // once the preferred (or sole connected) output is known; this timer
        // is only a fallback when compositor monitor discovery is unavailable.
        let place = cosmic::task::future(async {
            tokio::time::sleep(PICK_OUTPUT_FALLBACK).await;
            Message::PickOutput
        });
        // Everything not needed for the bar's first frame (overlays, shortcuts,
        // background services, watchers, wallpaper decode on cache miss, and
        // staggered prewarms) starts right after `FirstFrame` commits, with this
        // safety-net timer in case no redraw ever arrives.
        let boot_fallback = cosmic::task::future(async {
            tokio::time::sleep(BOOT_READY_FALLBACK).await;
            Message::BootReady
        });
        // At once: lume-comp compares the bar that runs with the one installed.
        let typing = surfaces::run(lume_shell_core::insert::begin());
        (bar, Task::batch([place, boot_fallback, typing]))
    }

    fn subscription(&self) -> Subscription<Message> {
        let detailed_load = self.topbar.load_expanded
            || self.surfaces.is_open("notifications")
            || self.surfaces.is_open("procs")
            || self.surfaces.fps_active();
        lume_shell_core::system::set_detailed_load(detailed_load);
        static IS_LUME_COMP: std::sync::LazyLock<bool> =
            std::sync::LazyLock::new(|| lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp);
        let ready = self.boot_ready;
        Subscription::batch([
            self.sv.subscription_for(ready).map(Message::Service),
            Subscription::run(media_stream),
            if ready && !self.config.topbar_clock_seconds {
                Subscription::run(minute_stream)
            } else {
                Subscription::none()
            },
            if ready && self.config.topbar_clock_seconds {
                Subscription::run(clock_second_stream)
            } else {
                Subscription::none()
            },
            if ready { Subscription::run(settings_stream) } else { Subscription::none() },
            if ready { Subscription::run(wallpaper_stream) } else { Subscription::none() },
            if ready && *IS_LUME_COMP {
                Subscription::run(touch_gesture_stream)
            } else {
                Subscription::none()
            },
            if ready && *IS_LUME_COMP {
                Subscription::run(popup_tone_stream)
            } else {
                Subscription::none()
            },
            // Light/dark, accent and opacity, live: initial palette is already
            // loaded in `init()`, so the live watcher waits until after the first frame.
            if ready {
                lume_ui::theme::subscription().map(Message::Look)
            } else {
                Subscription::none()
            },
            if ready { self.topbar.subscription(&ctx!(self)) } else { Subscription::none() },
            event::listen_with(|event, _, _| match event {
                Event::PlatformSpecific(PlatformSpecific::Wayland(WlEvent::Output(e, output))) => match e {
                    OutputEvent::Created(info) => Some(Message::Output(info.and_then(|i| i.name), output, true)),
                    OutputEvent::InfoUpdate(info) => Some(Message::Output(info.name, output, true)),
                    OutputEvent::Removed => Some(Message::Output(None, output, false)),
                },
                _ => None,
            }),
            if !self.first_frame_seen && self.surface.is_some() {
                // `listen_with` filters out `RedrawRequested` in iced; `listen_raw`
                // receives the broadcast right after the bar's first frame draws.
                event::listen_raw(|event, _, id| match event {
                    Event::Window(window::Event::RedrawRequested(_)) => Some(Message::FirstFrame(id)),
                    _ => None,
                })
            } else {
                Subscription::none()
            },
            self.surfaces.subscription_for(ready),
        ])
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: self.look.fg,
            icon_color: self.look.fg,
        })
    }

    // Theme updates are already driven live by `lume_ui::theme::subscription()`
    // (`Message::Look`). Avoid firing a second racing redraw/wallpaper-sample
    // storm from cosmic-config's uncoalesced per-key notifications.
    fn system_theme_update(&mut self, _keys: &[&'static str], _new: &cosmic::cosmic_theme::Theme) -> Task<Message> {
        Task::none()
    }

    fn system_theme_mode_update(&mut self, _keys: &[&'static str], _new: &cosmic::cosmic_theme::ThemeMode) -> Task<Message> {
        Task::none()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        if surfaces::island::trace::on() {
            // What the bar handled while the island moves (LUME_ISLAND_TRACE).
            let what = format!("{message:?}");
            let what: String = what.chars().take_while(|c| !matches!(c, '{' | ',')).take(60).collect();
            surfaces::island::trace::mark("app", format_args!("{what}"));
        }
        match message {
            Message::Service(update) => {
                use services::Update;
                let icons = match &update {
                    Update::hypr(state) => self.topbar.sync_icons(state),
                    Update::tray(state) => {
                        self.topbar.prune_tray_cache(state);
                        Task::none()
                    }
                    _ => Task::none(),
                };
                // The battery and speaker glyphs, and the cards showing them.
                let glyphs = matches!(update, Update::power(_) | Update::audio(_));
                let changed = update.name();
                self.sv.apply(update);
                let place = if changed == "hypr" && self.surface.is_none() && self.should_place_now() {
                    self.place()
                } else {
                    Task::none()
                };
                // The overlays watching it (the OSDs).
                let overlays = self.surfaces(surfaces::Event::Services(changed));
                if glyphs {
                    self.last_bar_inks = self.glyph_inks();
                    self.topbar.rebuild_glyphs(&ctx!(self));
                    return Task::batch([place, self.surfaces.remeasure(), overlays]);
                }
                if self.sync_bar_glyphs() {
                    window::changed(self.surface.as_ref().map(|(bar, _)| *bar));
                }
                return Task::batch([place, overlays, icons]);
            }
            Message::Minute => {
                self.now = chrono::Local::now();
                let mut ids = self.surfaces.clock_windows();
                ids.extend(self.surface.as_ref().map(|(bar, _)| *bar));
                window::changed(ids);
            }
            Message::ClockSecond => {
                use chrono::Timelike;
                let prev = self.now;
                self.now = chrono::Local::now();
                if prev.timestamp() == self.now.timestamp() && prev.offset() == self.now.offset() {
                    window::changed(None);
                } else if prev.minute() != self.now.minute()
                    || prev.hour() != self.now.hour()
                    || prev.date_naive() != self.now.date_naive()
                {
                    let mut ids = self.surfaces.clock_windows();
                    ids.extend(self.surface.as_ref().map(|(bar, _)| *bar));
                    window::changed(ids);
                } else {
                    window::changed(self.surface.as_ref().map(|(bar, _)| *bar));
                }
            }
            Message::SettingsChanged => {
                let prev_glass = self.config.island_glass;
                let prev_clock = (
                    self.config.topbar_clock_24h,
                    self.config.topbar_clock_seconds,
                    self.config.topbar_clock_date,
                    self.config.topbar_clock_weekday,
                );
                self.take_settings();
                // The island's lens came or went (R-25A): its last tone is forgotten, and
                // back on a lens lume-comp is asked for it at once.
                let lens_tones = if surfaces::island::glass::lensing_changed(
                    prev_glass,
                    self.config.island_glass,
                    &[surfaces::island::glass::BAR_LENS, surfaces::island::glass::ISLAND_LENS],
                ) {
                    ask_lens_tones(self.lens_ask.ask())
                } else {
                    // Off a lens, nothing is waited for: no theme turning asks again.
                    if surfaces::island::glass::Lensing::of(self.config.island_glass)
                        != surfaces::island::glass::Lensing::Lens
                    {
                        self.lens_ask.cancel();
                    }
                    Task::none()
                };
                if prev_clock
                    != (
                        self.config.topbar_clock_24h,
                        self.config.topbar_clock_seconds,
                        self.config.topbar_clock_date,
                        self.config.topbar_clock_weekday,
                    )
                {
                    self.now = chrono::Local::now();
                }
                self.sync_bar_glyphs();
                let close_if_off = if !self.config.island_enabled && self.surfaces.is_open("island") {
                    self.surfaces.close("island")
                } else {
                    Task::none()
                };
                // The main display may be another now. Not before the bar is
                // up: which output it starts on is waited for.
                let place = if self.surface.is_some() { self.place() } else { self.sync_scrim_surface() };
                return Task::batch([
                    lens_tones,
                    close_if_off,
                    place,
                    self.surfaces(surfaces::Event::Services("settings")),
                    self.surfaces(surfaces::Event::Sync),
                    self.surfaces.remeasure(),
                    self.sample_wallpaper(),
                ]);
            }
            Message::WallpaperChanged => {
                window::changed(None);
                return self.sample_wallpaper();
            }
            Message::WallpaperSampled(key, top) => {
                let was = (self.tahoe_white_ink(), self.backing());
                self.wallpaper_key = key;
                self.wallpaper_top = top;
                if top.is_none() {
                    log::warn!("no wallpaper to read: the bar's ink follows the theme");
                }
                let changed = (self.tahoe_white_ink(), self.backing()) != was;
                let glyphs_changed = self.sync_bar_glyphs();
                if changed || glyphs_changed {
                    window::changed(self.surface.iter().chain(self.scrim_surface.iter()).map(|(id, _)| *id));
                } else {
                    window::changed(None);
                }
                // The veil may be needed now, or no more.
                return self.sync_scrim_surface();
            }
            Message::Media(s) => {
                self.media = s;
                // The clip toast announces a play or a pause.
                return self.surfaces(surfaces::Event::Services("media"));
            }
            Message::MediaCmd(c) => {
                window::changed(None);
                if let Some(tx) = MEDIA_TX.get() {
                    let _ = tx.send(c);
                }
            }
            Message::Topbar(m) => {
                // The pointer off a pill, or off the bar: its rest is over.
                match &m {
                    topbar::Msg::HoverExit(seg) => {
                        if let Some(name) = seg.popup() {
                            self.surfaces.rest_over(Some(name));
                        }
                    }
                    topbar::Msg::PointerLeft => self.surfaces.rest_over(None),
                    _ => {}
                }
                let task = self.topbar.update(m, &ctx!(self));
                // What it leaves to main is done in this same update: sent
                // back as a message, a click waited for every window's view
                // to be built once more before its popover was even asked for.
                return match self.topbar.forward.take() {
                    Some(next) => {
                        let next = self.update(next);
                        // Whatever that was, the bar shows it too.
                        let _ = window::take_changed();
                        Task::batch([next, task])
                    }
                    None => {
                        window::changed(self.surface.as_ref().map(|(bar, _)| *bar));
                        task
                    }
                };
            }
            Message::Output(name, output, added) => {
                keep_outputs(&mut self.outputs, name, output, added);
                // Before the rest: with no output left there is nowhere to go,
                // and the one that comes back is another, of the same name.
                let gone: Vec<_> = [&mut self.surface, &mut self.scrim_surface]
                    .into_iter()
                    .filter_map(|layer| layer_left(layer, &self.outputs))
                    .map(destroy_layer_surface)
                    .collect();
                let gone = Task::batch(gone);
                // The overlays' layers follow the outputs.
                let sync = self.surfaces(surfaces::Event::Sync);
                // The wait for the preferred output is the start's alone.
                if self.first_frame_seen || self.surface.is_some() || self.should_place_now() {
                    return gone.chain(self.place()).chain(sync);
                }
                return gone.chain(sync);
            }
            Message::PickOutput => {
                if self.surface.is_some() {
                    window::changed(None);
                    return Task::none();
                }
                return self.place();
            }
            Message::FirstFrame(id) => {
                window::changed(None);
                if !self.first_frame_seen && self.surface.as_ref().is_some_and(|(bar, _)| *bar == id) {
                    self.first_frame_seen = true;
                    if !self.boot_ready {
                        return cosmic::task::future(async {
                            // Let the bar's initial draw/present/commit finish cleanly
                            // before deferred overlays, shortcuts, and services start.
                            tokio::time::sleep(Duration::from_millis(16)).await;
                            Message::BootReady
                        });
                    }
                }
            }
            Message::BootReady => return self.finish_boot(),
            Message::HoverSwitch(seg) => {
                if let Some(name) = seg.popup().filter(|name| self.surfaces.hover_switch(name)) {
                    let open = surfaces::Request::Open(name, Some(seg.id()));
                    let open = self.surfaces(surfaces::Event::Request(open));
                    // After its own request, which answers the rest before.
                    self.surfaces.hovered(name);
                    return open;
                }
                window::changed(None);
                return Task::none();
            }
            Message::Press(seg) => {
                let boot = if !self.boot_ready { self.finish_boot() } else { Task::none() };
                if seg == Seg::Search {
                    return Task::batch([
                        boot,
                        run(async {
                            lume_shell_core::shell::toggle_launcher();
                        }),
                    ]);
                }
                if let Some(name) = seg.popup() {
                    return Task::batch([
                        boot,
                        self.surfaces(surfaces::Event::Request(surfaces::Request::Toggle(name, Some(seg.id())))),
                    ]);
                }
                return boot;
            }
            Message::ClosePopup => return self.surfaces.close_all_smooth(&shared!(self)),
            Message::Surfaces(surfaces::Event::Ipc(verb, name)) if verb == "press" && Seg::opening(&name).is_some() => {
                let seg = Seg::opening(&name).expect("checked by the guard");
                // A shortcut is not the click that came with the rest.
                self.surfaces.rest_over(None);
                return self.update(Message::Press(seg));
            }
            Message::Surfaces(event) => {
                let promote =
                    !self.boot_ready && matches!(event, surfaces::Event::Ipc(..) | surfaces::Event::Request(..));
                // The bar's own tone turning (a frame of it, or set by hand over IPC):
                // its glyphs follow the ink.
                let toned = matches!(event, surfaces::Event::ToneFrame | surfaces::Event::Ipc(..));
                let boot = if promote { self.finish_boot() } else { Task::none() };
                let task = self.surfaces(event);
                // A popup that closed opens again in the shell's tone, as lume-comp's.
                self.surfaces.forget_closed_tones();
                if toned {
                    self.sync_bar_glyphs();
                }
                return Task::batch([boot, task]);
            }
            Message::LensTones(asked, tones) => {
                // Only the island's lenses: the popups' tones come as they always did.
                use surfaces::island::glass::{BAR_LENS, ISLAND_LENS};
                let island_open = self.surfaces.is_open("island");
                if self.lens_ask.answer(asked, &tones, self.config.island_glass, island_open, (BAR_LENS, ISLAND_LENS)) {
                    self.sync_bar_glyphs();
                } else {
                    // Not taken: nothing to draw again.
                    window::changed(None);
                }
            }
            Message::ToneNews(lume_wm::ToneNews::Tone(tone)) => {
                surfaces::tone::set(&tone.namespace, tone.dark, std::time::Duration::from_millis(tone.fade_ms));
                self.sync_bar_glyphs();
            }
            Message::ToneNews(lume_wm::ToneNews::Material { has, popup_default }) => {
                // lume-comp came or went: it tells every tone again.
                surfaces::tone::forget_all();
                surfaces::tone::confirm(has, popup_default);
                let again = self.ask_lens_tones_again();
                return Task::batch([again, self.update(Message::Look(read_look()))]);
            }
            Message::TouchGesture(gesture) => match gesture.kind.as_str() {
                "edge_bottom_up" => {
                    return self.surfaces(surfaces::Event::Ipc("open".to_string(), "dock".to_string()));
                }
                "edge_top_right_down" => {
                    // A gesture is not the click that came with the rest.
                    self.surfaces.rest_over(None);
                    return self.surfaces(surfaces::Event::Request(surfaces::Request::Toggle("cc", None)));
                }
                "edge_top_left_down" => {
                    self.surfaces.rest_over(None);
                    return self.surfaces(surfaces::Event::Request(surfaces::Request::Toggle("notifications", None)));
                }
                "swipe_3_up" => {
                    return self.surfaces(surfaces::Event::Request(surfaces::Request::Toggle("overview", None)));
                }
                "pinch_4_in" | "pinch_4_out" => {
                    return run(async {
                        lume_shell_core::shell::toggle_launchpad();
                    });
                }
                _ => {}
            },
            Message::ThemeChanged => {
                self.look = read_look();
                self.last_bar_inks = self.glyph_inks();
                self.topbar.rebuild_glyphs(&ctx!(self));
                // The overlays that keep what the look says of the popups'
                // material (the Dock's part, the preview's glass) follow it.
                let overlays = self.surfaces(surfaces::Event::Look);
                let again = self.ask_lens_tones_again();
                return Task::batch([self.sample_wallpaper(), overlays, again]);
            }
            Message::Look(look) => {
                let remeasure = self.surfaces.remeasure();
                // Even with the same look: lume-comp's material may have come or
                // gone (`ToneNews::Material`), and the overlays ask it too.
                let changed = look != self.look;
                let again = if look.dark != self.look.dark { self.ask_lens_tones_again() } else { Task::none() };
                self.look = look;
                let overlays = self.surfaces(surfaces::Event::Look);
                if changed {
                    self.last_bar_inks = self.glyph_inks();
                    self.topbar.rebuild_glyphs(&ctx!(self));
                    return Task::batch([self.sample_wallpaper(), self.sync_scrim_surface(), remeasure, overlays, again]);
                }
                return Task::batch([remeasure, overlays, again]);
            }
            Message::Noop | Message::Demo(_) | Message::Shot => {
                window::changed(None);
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Message> {
        widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if let Some(view) = self.surfaces.view(id, &shared!(self)) {
            return view;
        }
        if self.scrim_surface.as_ref().is_some_and(|(sid, _)| *sid == id) {
            let white_ink = self.tahoe_white_ink();
            let color = self.look.bar.get(white_ink).veil;
            let grad = self.veil().stops().into_iter().fold(gradient::Linear::new(Radians(std::f32::consts::PI)), |g, (at, a)| {
                g.add_stop(at, Color { a, ..color })
            });
            return container(widget::Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Gradient(grad.into())),
                    ..Default::default()
                })))
                .into();
        }
        // A popover's surfaces still draw a frame or two between the end of
        // its exit (the popup is gone) and their destruction. Falling through
        // to the bar painted the panel across the fullscreen scrim: the whole
        // screen blinked in the panel's colour on every close.
        if self.surface.as_ref().is_none_or(|(bar, _)| *bar != id) {
            return widget::Space::new().into();
        }
        let look = self.look;
        let cfg = self.config;
        let style = cfg.topbar_style;
        let content = self.topbar.view(&ctx!(self)).map(Message::Topbar);
        let bar_rule = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.065)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.10)
        };

        let bar_glass = self.bar_glass().and_then(|l| l.glass);
        let bar: Element<'_, Message> = match style {
            topbar::TopbarStyle::Transparent => {
                // Tahoe bar-less mode over wallpaper: the extended gradient scrim
                // runs on `Layer::Bottom` (`lume_top_scrim`) so it feathers smoothly past
                // the 38 px bar without ever tinting application windows. Only the side
                // (left/right) whose text/icons are actually overlapped by a window gets
                // a floating tactile pill (`left_pill` / `right_pill` in `topbar::Ctx`).
                let side = topbar::Measures::now().side;
                container(container(content).padding(Padding { top: 0.0, bottom: 0.0, left: side, right: side }))
                    .id(WidgetId::new(PANEL_ID))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                        background: None,
                        ..Default::default()
                    })))
                    .into()
            }
            topbar::TopbarStyle::Islands | topbar::TopbarStyle::MultiIslands => {
                // Separated tactile islands: outer backdrop stays 100% transparent so Hyprland
                // blur (ignore_alpha = 0.4) applies only to the rounded islands.
                let margin = cfg.topbar_margin.clamp(0.0, 16.0);
                container(container(content).padding(Padding { top: 0.0, bottom: 0.0, left: margin, right: margin }))
                    .id(WidgetId::new(PANEL_ID))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                        background: None,
                        ..Default::default()
                    })))
                    .into()
            }
            topbar::TopbarStyle::Floating => {
                // Floating rounded glass bar inset inside the 32 px topbar layer.
                let margin = cfg.topbar_margin.clamp(0.0, 16.0);
                let radius = cfg.topbar_radius.clamp(6.0, 16.0);
                let alpha = look.shell.clamp(0.62, 0.94);
                let bg = if look.dark {
                    Color::from_rgba(0.078, 0.086, 0.114, alpha)
                } else {
                    Color::from_rgba(0.965, 0.973, 0.992, alpha)
                };
                let edge = if cfg.topbar_border {
                    if look.dark {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.095)
                    } else {
                        Color::from_rgba(0.059, 0.090, 0.165, 0.12)
                    }
                } else {
                    Color::TRANSPARENT
                };
                let shadow = if look.dark {
                    Color::from_rgba(0.0, 0.0, 0.0, 0.24)
                } else {
                    Color::from_rgba(0.039, 0.078, 0.165, 0.12)
                };
                let inner = container(content)
                    .padding(Padding { top: 0.0, bottom: 0.0, left: 10.0, right: 10.0 })
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                        background: Some(bg.into()),
                        border: Border { radius: radius.into(), width: if cfg.topbar_border { 1.0 } else { 0.0 }, color: edge },
                        shadow: Shadow { color: shadow, offset: Vector::new(0.0, 2.0), blur_radius: 10.0 },
                        ..Default::default()
                    })));
                container(inner)
                    .id(WidgetId::new(PANEL_ID))
                    .padding(Padding { top: 2.0, bottom: 2.0, left: margin, right: margin })
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                        background: None,
                        ..Default::default()
                    })))
                    .into()
            }
            topbar::TopbarStyle::Glass if bar_glass.is_some() => {
                let glass = bar_glass.expect("checked by the guard");
                // The popups' material (F70, variation A «faixa de vidro»): the whole
                // width is the card, gray 246 (light) or 34 (dark) as opaque as Popup
                // transparency, and nothing opaque under it. At its foot only a
                // hairline, under the shadow ceiling of lume-comp (`popup_shadow_ceiling`)
                // in the dark too.
                let card = glass.card;
                let panel = container(
                    container(content).padding(Padding { top: 0.0, bottom: 0.0, left: 12.0, right: 12.0 }),
                )
                .id(WidgetId::new(PANEL_ID))
                .width(Length::Fill)
                .height(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(card.into()),
                    ..Default::default()
                })));
                if cfg.topbar_border {
                    let rule = container(widget::Space::new())
                        .width(Length::Fill)
                        .height(1)
                        .class(fill(bar_hairline(glass.opacity, glass.tone), 0.0));
                    stack![
                        panel,
                        container(rule).height(Length::Fill).align_y(Alignment::End).width(Length::Fill)
                    ]
                    .into()
                } else {
                    panel.into()
                }
            }
            topbar::TopbarStyle::Glass | topbar::TopbarStyle::Solid => {
                let bar_alpha = if cfg.topbar_style == topbar::TopbarStyle::Solid {
                    1.0
                } else {
                    look.shell.clamp(0.42, 0.96)
                };
                let bar_bg = if look.dark {
                    Color::from_rgba(0.078, 0.086, 0.110, bar_alpha)
                } else {
                    Color::from_rgba(0.965, 0.973, 0.988, bar_alpha)
                };
                let panel = container(
                    container(content).padding(Padding { top: 0.0, bottom: 0.0, left: 12.0, right: 12.0 }),
                )
                .id(WidgetId::new(PANEL_ID))
                .width(Length::Fill)
                .height(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(bar_bg.into()),
                    ..Default::default()
                })));
                if cfg.topbar_border {
                    let rule = container(widget::Space::new())
                        .width(Length::Fill)
                        .height(1)
                        .class(fill(bar_rule, 0.0));
                    stack![
                        panel,
                        container(rule).height(Length::Fill).align_y(Alignment::End).width(Length::Fill)
                    ]
                    .into()
                } else {
                    panel.into()
                }
            }
        };
        // Clicking empty space on the topbar while any modal popup or Dynamic Island is
        // open dismisses it immediately (buttons/pills capture clicks first). The area is
        // always there: wrapped only while open, the whole bar's widget tree was thrown
        // away (every text shaped again, every hover lost) on each open and each close.
        let bar = cosmic::widget::mouse_area(bar);
        if self.surfaces.any_open() {
            bar.on_press(Message::ClosePopup).on_right_press(Message::ClosePopup).into()
        } else {
            bar.into()
        }
    }
}

/// The hairline at the foot of the bar on the popups' material: black at
/// 10 % on the light glass, at 35 % on the dark one as the preview has it,
/// but never as opaque as lume-comp's shadow ceiling for that opacity.
fn bar_hairline(opacity: f32, tone: f32) -> Color {
    let ceiling = lume_ui::palette::popup_shadow_ceiling(opacity);
    let a = (0.10 + (0.35 - 0.10) * tone.clamp(0.0, 1.0)).min(ceiling);
    Color::from_rgba(0.0, 0.0, 0.0, a)
}

/// A plain filled box.
fn fill(color: Color, radius: f32) -> cosmic::style::Container<'static> {
    cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(color.into()),
        border: Border { radius: radius.into(), ..Default::default() },
        ..Default::default()
    }))
}

/// A bar pill: the capsule with its hairline and soft shadow.
/// A bar pill (PillBackground.qml). With `look.pill_edge` it takes the bar
/// pills' outline, Theme.qml's PopupOutline: black at 8 % (light) or white
/// at 6 % (dark), barPillOutlineWidth 0.4 / 0.25 px, not the grey pillBorder,
/// which PillBackground leaves transparent. Any other edge is an emphasis
/// (the active desk, a drop target): emphasisBorderWidth, 1 px. The shadow
/// is shadow-pill.png's: black, peaking at 24 % alpha, scaled by
/// pillShadowOpacity (0.28 light, 0.9 dark), 2 px down, fading over ~14 px.
fn pill_class(look: Look, bg: Color, edge: Color) -> cosmic::style::Container<'static> {
    pill_style(look, bg, pill_edge(look, edge), if bg.a > 0.0 { 1.0 } else { 0.0 })
}

/// The outline a pill's `edge` stands for: LumeOS subtle 1 px hairline on
/// regular pills, accent/emphasis 1 px on active or drop-target pills.
fn pill_edge(look: Look, edge: Color) -> (Color, f32) {
    if edge == look.pill_edge {
        let tone = if look.dark { Color::WHITE } else { Color::BLACK };
        (Color { a: if look.dark { 0.09 } else { 0.10 }, ..tone }, 1.0)
    } else if edge.a > 0.0 {
        (edge, 1.0)
    } else {
        (Color { a: 0.0, ..edge }, 0.0)
    }
}

/// LumeOS bar pill: balanced 11 px corners, subtle 1 px border and soft
/// ambient shadow.
fn pill_style(look: Look, bg: Color, (edge, width): (Color, f32), shadow_k: f32) -> cosmic::style::Container<'static> {
    let shadow = Color { a: 0.22 * if look.dark { 0.78 } else { 0.22 } * shadow_k.clamp(0.0, 1.0), ..Color::BLACK };
    cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(bg.into()),
        border: Border { radius: 11.0.into(), width, color: edge },
        shadow: if shadow.a > 0.0 {
            Shadow { color: shadow, offset: Vector::new(0.0, 2.0), blur_radius: 12.0 }
        } else {
            Shadow::default()
        },
        ..Default::default()
    }))
}

/// `a` to `b`, `t` of the way (alpha too).
fn mix(a: Color, b: Color, t: f32) -> Color {
    let t = t.clamp(0.0, 1.0);
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

fn label(s: String, color: Color) -> widget::Text<'static, cosmic::Theme> {
    text(s).size(lume_ui::text::px(FONT_PX)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(color))
}

/// A system icon by its ligature name, tinted, `size` px square.
fn glyph<M>(name: &'static str, size: f32, color: Color) -> Element<'static, M> {
    svg(symbols::get(name))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

/// How long after the bar's first frame the Monitor, Launchpad and Settings
/// apps are prewarmed, staggered so startup has no CPU/GPU contention.
const MONITOR_PREWARM_AFTER: Duration = Duration::from_secs(2);
const LAUNCHPAD_PREWARM_AFTER: Duration = Duration::from_secs(4);
const SETTINGS_PREWARM_AFTER: Duration = Duration::from_secs(8);

/// `outputs` after news of `output`. One already known keeps its place: with
/// none preferred the bar is on the first, and moved at any news of it. News
/// that does not name it leaves it its name.
fn keep_outputs<O: PartialEq>(outputs: &mut Vec<(Option<String>, O)>, name: Option<String>, output: O, added: bool) {
    if !added {
        outputs.retain(|(_, o)| *o != output);
    } else if let Some(known) = outputs.iter_mut().find(|(_, o)| *o == output) {
        known.0 = name.or(known.0.take());
    } else {
        outputs.push((name, output));
    }
}

/// Forgets the layer whose output is not there any more, and says which it was.
fn layer_left<O: PartialEq>(layer: &mut Option<(window::Id, O)>, outputs: &[(Option<String>, O)]) -> Option<window::Id> {
    layer.take_if(|(_, on)| !outputs.iter().any(|(_, o)| o == on)).map(|(id, _)| id)
}

/// Picks the highest-priority named output from `names` using `preferred`,
/// then `BAR_SCREENS`, then the first named entry.
fn pick_preferred_name<'a>(names: &[Option<&'a str>], preferred: Option<&str>) -> Option<&'a str> {
    let find = |target: &str| names.iter().flatten().copied().find(|&n| n == target);
    preferred
        .and_then(find)
        .or_else(|| BAR_SCREENS.iter().find_map(|&n| find(n)))
        .or_else(|| names.iter().flatten().copied().next())
}

/// Decides whether the bar can be placed immediately on startup without
/// risking a visible jump/flash onto a secondary monitor before the preferred
/// output arrives:
/// - Never places on an unnamed `wl_output` (waits for `InfoUpdate` with its name).
/// - Places immediately when the explicit `preferred` output (or `BAR_SCREENS[0]`
///   when no explicit preference exists) has arrived.
/// - Places immediately when compositor `monitors` are known and the highest-priority
///   connected monitor is already among `outputs` (covers single-monitor machines
///   and setups where the preferred display is disconnected).
/// - Otherwise waits for the preferred output, the monitor list, or the fallback timer.
fn can_place_output(outputs: &[Option<&str>], monitors: &[&str], preferred: Option<&str>) -> bool {
    let Some(chosen) = pick_preferred_name(outputs, preferred) else {
        return false;
    };
    if preferred == Some(chosen) {
        return true;
    }
    if preferred.is_none() && chosen == BAR_SCREENS[0] {
        return true;
    }
    if !monitors.is_empty() {
        let mon_opts: Vec<Option<&str>> = monitors.iter().copied().map(Some).collect();
        if pick_preferred_name(&mon_opts, preferred) == Some(chosen) {
            return true;
        }
    }
    false
}

/// Runs a service call, nothing to report back.
fn run(f: impl std::future::Future<Output = ()> + Send + 'static) -> Task<Message> {
    cosmic::task::future(async move {
        f.await;
        Message::Noop
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// F70, the top bar on the popups' material: its hairline is the
    /// preview's, and never as opaque as what lume-comp takes for a card.
    #[test]
    fn the_bars_hairline_stays_under_the_shadow_ceiling() {
        let op = lume_ui::palette::POPUP_OPACITY_DEFAULT;
        let ceiling = lume_ui::palette::popup_shadow_ceiling(op);
        assert!((bar_hairline(op, 0.0).a - 0.10).abs() < 1e-6, "light: black at 10 %");
        assert!(bar_hairline(op, 1.0).a <= ceiling && ceiling < 0.8 * 0.85 * op, "dark: under the ceiling");
        assert!((bar_hairline(1.0, 1.0).a - 0.35).abs() < 1e-6, "an opaque card: the preview's 35 %");
        // The bar's look on the material: black ink at 86 % on the light
        // glass; in the new look, the theme's on the tokens' gray.
        let accent = Color::from_rgb8(0x3E, 0x86, 0xBE);
        let base = Look::new_with_blur(false, accent, 1.0, true).with_popup_material(Some(op));
        let bar = surfaces::tone::look_for(NAMESPACE, &base).expect("the bar is of the material");
        let g = bar.glass.expect("glass");
        let (gray, ink) = if surfaces::kit::nevoa() {
            (lume_ui::tokens::now().popup_glass.gray.light, base.fg)
        } else {
            (246.0, Color { a: 0.86, ..Color::BLACK })
        };
        assert!((g.card.a - op).abs() < 1e-6 && (g.card.r - gray / 255.0).abs() < 1e-3);
        assert!((bar.fg.a - ink.a).abs() < 1e-3 && (bar.fg.r - ink.r).abs() < 0.01);
    }

    /// R-F36 #3: the applets whose cards go over to one another are the bar's
    /// pills' cards, each opened by its pill; nothing else.
    #[test]
    fn the_applets_are_the_pills_cards() {
        let mut names: Vec<&str> = Seg::APPLETS.iter().filter_map(|s| s.popup()).collect();
        names.sort_unstable();
        let mut listed = surfaces::APPLETS.to_vec();
        listed.sort_unstable();
        assert_eq!(names, listed);
        for name in surfaces::APPLETS {
            assert!(Seg::opening(name).is_some_and(|s| s.is_applet()), "{name}");
        }
        for name in ["overview", "notifications", "ws_list", "procs", "island", "system_menu"] {
            assert!(Seg::opening(name).is_none() && !surfaces::APPLETS.contains(&name), "{name}");
        }
    }

    #[test]
    fn startup_placement_is_immediate_without_flashing_on_secondary_monitor() {
        // Unnamed output (OutputEvent::Created(None) before InfoUpdate): never place early.
        assert!(!can_place_output(&[None], &["Virtual-1"], None));

        // Explicit preferred output arrives first: immediate placement even before monitors arrive.
        assert!(can_place_output(&[Some("DP-1")], &[], Some("DP-1")));

        // Top fallback (HDMI-A-1) arrives with no explicit preference: immediate placement.
        assert!(can_place_output(&[Some("HDMI-A-1")], &[], None));

        // Multi-monitor: secondary (eDP-1) arrives before preferred (HDMI-A-1) — must wait so
        // the bar never flashes on eDP-1 and jumps to HDMI-A-1.
        assert!(!can_place_output(&[Some("eDP-1")], &[], None));
        assert!(!can_place_output(&[Some("eDP-1")], &["eDP-1", "HDMI-A-1"], None));
        assert!(!can_place_output(&[Some("eDP-1")], &["eDP-1", "DP-2"], Some("DP-2")));
        // As soon as the preferred output arrives, place immediately once.
        assert!(can_place_output(&[Some("eDP-1"), Some("HDMI-A-1")], &["eDP-1", "HDMI-A-1"], None));
        assert!(can_place_output(&[Some("eDP-1"), Some("DP-2")], &["eDP-1", "DP-2"], Some("DP-2")));

        // Single-monitor (VM Virtual-1 or laptop eDP-1): once monitors list confirms no
        // higher-priority display is connected, place immediately without waiting 300 ms.
        assert!(can_place_output(&[Some("Virtual-1")], &["Virtual-1"], None));
        assert!(can_place_output(&[Some("eDP-1")], &["eDP-1"], None));

        // Preferred display is disconnected: monitors list proves only eDP-1 exists -> immediate.
        assert!(can_place_output(&[Some("eDP-1")], &["eDP-1"], Some("HDMI-A-1")));
    }

    /// News of an output (its scale, its name come late) leave it where it is.
    #[test]
    fn an_output_heard_of_again_keeps_its_place() {
        let mut outputs = Vec::new();
        keep_outputs(&mut outputs, None, 1, true);
        keep_outputs(&mut outputs, Some("Virtual-2".into()), 2, true);
        keep_outputs(&mut outputs, Some("Virtual-1".into()), 1, true);
        assert_eq!(outputs, [(Some("Virtual-1".into()), 1), (Some("Virtual-2".into()), 2)]);
        // Out and back it is another, and comes last: the bar stays where it went.
        keep_outputs(&mut outputs, None, 1, false);
        keep_outputs(&mut outputs, Some("Virtual-1".into()), 3, true);
        assert_eq!(outputs, [(Some("Virtual-2".into()), 2), (Some("Virtual-1".into()), 3)]);
    }

    /// News of an output that does not name it does not take its name: the bar
    /// left the main display for the first of the list, and stayed there.
    #[test]
    fn news_without_a_name_leave_an_output_its_name() {
        let mut outputs = Vec::new();
        keep_outputs(&mut outputs, Some("DP-2".into()), 1, true);
        keep_outputs(&mut outputs, None, 1, true);
        assert_eq!(outputs, [(Some("DP-2".into()), 1)]);
    }

    struct Nobody;
    cosmic::cctk::wayland_client::delegate_noop!(Nobody: ignore WlOutput);
    cosmic::cctk::wayland_client::delegate_noop!(Nobody: ignore cosmic::cctk::wayland_client::protocol::wl_registry::WlRegistry);

    /// The bar itself, on outputs of a compositor that never answers.
    struct OnOutputs {
        bar: Bar,
        made: Vec<WlOutput>,
        rt: tokio::runtime::Runtime,
        _queue: cosmic::cctk::wayland_client::EventQueue<Nobody>,
        _peer: std::os::unix::net::UnixStream,
    }

    impl OnOutputs {
        fn new(main: &str, outputs: u32) -> Self {
            use cosmic::cctk::wayland_client::Connection;
            assert!(std::env::var_os("LUME_BAR_OUTPUT").is_none());
            let (sock, peer) = std::os::unix::net::UnixStream::pair().unwrap();
            let conn = Connection::from_socket(sock).unwrap();
            let queue = conn.new_event_queue::<Nobody>();
            let registry = conn.display().get_registry(&queue.handle(), ());
            let made = (1..=outputs).map(|n| registry.bind::<WlOutput, _, _>(n, 4, &queue.handle(), ())).collect();
            let rt = tokio::runtime::Builder::new_current_thread().enable_time().start_paused(true).build().unwrap();
            let on = rt.enter();
            Self::main(main);
            let (bar, _) = Bar::init(Core::default(), ());
            drop(on);
            OnOutputs { bar, made, rt, _queue: queue, _peer: peer }
        }

        fn main(name: &str) {
            settings::set_test(Some(serde_json::json!({ "primary_display": name })));
        }

        fn say(&mut self, message: Message) {
            let _on = self.rt.enter();
            drop(self.bar.update(message));
        }

        /// News of the output made as number `at`.
        fn output(&mut self, name: Option<&str>, at: usize, there: bool) {
            let output = self.made[at].clone();
            self.say(Message::Output(name.map(str::to_string), output, there));
            // And it is drawn there: from then on it waits for no output.
            if let Some(id) = self.bar.surface.as_ref().map(|(id, _)| *id) {
                self.say(Message::FirstFrame(id));
            }
        }

        /// The number of the output the bar is on, and its layer.
        fn on(&self) -> (usize, window::Id) {
            let (id, on) = self.bar.surface.as_ref().expect("the bar is up");
            let at = |o: &WlOutput| self.made.iter().position(|m| m == o).unwrap();
            if let Some((_, veil)) = &self.bar.scrim_surface {
                assert_eq!(at(veil), at(on), "the veil is under the bar");
            }
            (at(on), *id)
        }
    }

    impl Drop for OnOutputs {
        fn drop(&mut self) {
            settings::set_test(None);
        }
    }

    /// Another main display chosen in Settings: the Dock went to it and the
    /// bar stayed where it was, until its next start.
    #[test]
    fn the_bar_goes_to_the_main_display_chosen_in_settings() {
        let mut b = OnOutputs::new("eDP-1", 2);
        b.output(Some("eDP-1"), 0, true);
        b.output(Some("HDMI-A-1"), 1, true);
        let (at, id) = b.on();
        assert_eq!(at, 0);
        OnOutputs::main("HDMI-A-1");
        b.say(Message::SettingsChanged);
        let (at, moved) = b.on();
        assert_eq!(at, 1);
        assert_ne!(moved, id);
        // Any other setting: the same layer, or the bar would blink.
        b.say(Message::SettingsChanged);
        assert_eq!(b.on(), (1, moved));
    }

    /// Before the bar is up its first output is still waited for.
    #[test]
    fn a_setting_changed_at_the_start_does_not_put_the_bar_up() {
        let mut b = OnOutputs::new("HDMI-A-1", 1);
        b.output(Some("eDP-1"), 0, true);
        assert!(b.bar.surface.is_none(), "the main one may be on its way");
        b.say(Message::SettingsChanged);
        assert!(b.bar.surface.is_none());
    }

    /// The main display off (Super+P, its cable, asleep) and back.
    #[test]
    fn the_bar_comes_back_to_the_main_display() {
        let mut b = OnOutputs::new("DP-2", 3);
        b.output(Some("eDP-1"), 0, true);
        b.output(Some("DP-2"), 1, true);
        assert_eq!(b.on().0, 1);
        b.output(None, 1, false);
        assert_eq!(b.on().0, 0);
        // Its name late, as it may come.
        b.output(None, 2, true);
        assert_eq!(b.on().0, 0);
        b.output(Some("DP-2"), 2, true);
        assert_eq!(b.on().0, 2);
        // News of it with no name: on the same layer.
        let on = b.on();
        b.output(None, 2, true);
        assert_eq!(b.on(), on);
    }

    /// A screen that is not the main one (Sidecar's) comes, is told of again
    /// and goes: the bar does not move.
    #[test]
    fn a_sidecar_screen_does_not_move_the_bar() {
        let mut b = OnOutputs::new("HDMI-A-1", 3);
        b.output(Some("HDMI-A-1"), 0, true);
        b.output(Some("eDP-1"), 1, true);
        let on = b.on();
        assert_eq!(on.0, 0);
        for (name, there) in [(None, true), (Some("SIDECAR-1"), true), (Some("SIDECAR-1"), true), (None, false)] {
            b.output(name, 2, there);
            assert_eq!(b.on(), on, "{name:?} {there}");
        }
    }

    /// A card open under the bar closes as the bar goes to another display.
    #[test]
    fn a_card_closes_as_the_bar_leaves() {
        let mut b = OnOutputs::new("eDP-1", 2);
        b.output(Some("eDP-1"), 0, true);
        b.output(Some("HDMI-A-1"), 1, true);
        {
            let _on = b.rt.enter();
            let env = b.bar.env();
            drop(b.bar.surfaces.open_now("wifi", &shared!(b.bar), env));
        }
        assert!(b.bar.surfaces.is_open("wifi"));
        b.say(Message::SettingsChanged);
        assert!(b.bar.surfaces.is_open("wifi"), "the bar stays, and so does its card");
        OnOutputs::main("HDMI-A-1");
        b.say(Message::SettingsChanged);
        assert!(!b.bar.surfaces.is_open("wifi"));
    }

    /// The open island's screen goes: it closes at once, for it is never drawn
    /// again there and its folding would not end.
    #[test]
    fn the_island_closes_with_its_screen() {
        let mut b = OnOutputs::new("HDMI-A-1", 2);
        b.output(Some("eDP-1"), 0, true);
        b.output(Some("HDMI-A-1"), 1, true);
        {
            let _on = b.rt.enter();
            let env = b.bar.env();
            drop(b.bar.surfaces.open_now("island", &shared!(b.bar), env));
        }
        assert!(b.bar.surfaces.is_open("island"));
        b.output(None, 1, false);
        assert_eq!(b.on().0, 0);
        assert!(!b.bar.surfaces.is_open("island"));
    }

    /// Every output out and the same one back: the layer went with the first,
    /// and nothing made it again, the names being the same.
    #[test]
    fn a_layer_goes_with_its_output_and_not_with_its_name() {
        let id = window::Id::unique();
        let mut layer = Some((id, 1));
        let mut outputs = vec![(Some("eDP-1".to_string()), 1)];
        assert_eq!(layer_left(&mut layer, &outputs), None);
        keep_outputs(&mut outputs, Some("eDP-1".into()), 1, true);
        assert_eq!(layer_left(&mut layer, &outputs), None, "news of it: not made again");
        assert_eq!(layer, Some((id, 1)));
        // The new one may come before the old one goes.
        keep_outputs(&mut outputs, Some("eDP-1".into()), 2, true);
        assert_eq!(layer_left(&mut layer, &outputs), None);
        keep_outputs(&mut outputs, None, 1, false);
        assert_eq!(layer_left(&mut layer, &outputs), Some(id));
        assert_eq!((layer, outputs.len()), (None, 1));
        assert_eq!(layer_left(&mut None, &outputs), None);
    }

    /// The wallpaper says the bar's ink, whatever the theme, which is asked
    /// only without one.
    #[test]
    fn the_ink_follows_the_wallpaper_and_not_the_theme() {
        for theme_dark in [false, true] {
            assert!(ink_is_light(Some(0.02), theme_dark), "a dark wallpaper");
            assert!(!ink_is_light(Some(0.9), theme_dark), "a light one");
            assert_eq!(ink_is_light(None, theme_dark), theme_dark);
            assert!(ink_is_light(Some(dark_to() - 0.001), theme_dark) && !ink_is_light(Some(dark_to()), theme_dark));
        }
    }

    /// Today's veil, on, leaves both inks at 3.1:1 at the worst, kept as it is;
    /// the new look's is in `backing`.
    #[test]
    fn both_inks_read_on_every_wallpaper() {
        if surfaces::kit::nevoa() {
            return;
        }
        let look = Look::new(false, Color::BLACK, 1.0);
        let veil = topbar::TopbarConfig::default().topbar_tahoe_scrim_opacity;
        for step in 0..=1000 {
            let y = f64::from(step) / 1000.0;
            // The gray of that luminance.
            let v = if y <= 0.003_130_8 { y * 12.92 } else { 1.055 * y.powf(1.0 / 2.4) - 0.055 } as f32;
            let light = ink_is_light(Some(y), false);
            let bar = look.bar.get(light);
            let read = lume_ui::palette::contrast(bar.ink, mix(Color::from_rgb(v, v, v), bar.veil, veil));
            assert!(read >= 3.1, "luminance {y}: {read:.2}");
        }
    }

    /// No file, an empty one, one that names nothing or a picture that does
    /// not open: there is no wallpaper, so that the theme is asked.
    #[test]
    fn a_wallpaper_that_is_not_there_is_none() {
        assert_eq!(wallpaper_named("", true), None);
        assert_eq!(wallpaper_named("# nothing\nwallpaper =\n", true), None);
        assert_eq!(wallpaper_named("wallpaper = /a.png\n", true).as_deref(), Some("/a.png"));
        let both = "per_scheme = on\nwallpaper = /a.png\nwallpaper_dark = /d.png\n";
        assert_eq!(wallpaper_named(both, true).as_deref(), Some("/d.png"));
        assert_eq!(wallpaper_named(both, false).as_deref(), Some("/a.png"), "none of its own: the common one");
        let cache = std::env::temp_dir().join(format!("lume-bar-no-wall-{}.json", std::process::id()));
        assert_eq!(sample_wallpaper_file_with(&cache, "", None, read_wallpaper_top), Some((None, None)));
        let gone = sample_wallpaper_file_with(&cache, "/nowhere/at/all.png", None, read_wallpaper_top);
        assert!(gone.is_some_and(|(key, top)| key.is_some() && top.is_none()));
        assert!(!cache.exists(), "what was not read is not kept");
    }

    /// An entry of a bar of before has no luminance: read again, and only a
    /// guess meanwhile.
    #[test]
    fn an_old_cache_entry_is_read_again() {
        let cache = std::env::temp_dir().join(format!("lume-bar-old-wall-{}.json", std::process::id()));
        std::fs::write(&cache, r#"[{"path":"/a.png","mtime_secs":1,"mtime_nanos":2,"size":3,"dark_top":true}]"#).unwrap();
        let key = WallpaperKey { path: "/a.png".into(), mtime_secs: 1, mtime_nanos: 2, size: 3 };
        assert_eq!(load_wallpaper_cache(&cache).len(), 1);
        assert_eq!(lookup_wallpaper_cache(&cache, &key), None);
        assert_eq!(guess_wallpaper_top(&cache, &key).map(|w| ink_is_light(Some(w.luminance), false)), Some(true));
        assert_eq!(guess_wallpaper_top(&cache, &WallpaperKey { size: 4, ..key }), None, "another picture's");
        let _ = std::fs::remove_file(&cache);
    }

    #[test]
    fn wallpaper_cache_hits_disk_and_invalidates_when_file_replaced_at_same_path() {
        let dir = std::env::temp_dir().join(format!("lume-bar-wall-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let cache = dir.join("wallpaper-top-dark.json");
        let wall = dir.join("active.png");
        let wall_s = wall.to_string_lossy().into_owned();

        // 1. Write a dark wallpaper (black 32x32 PNG): cache miss -> decodes once -> a dark top.
        image::RgbImage::from_pixel(32, 32, image::Rgb([10, 12, 16]))
            .save_with_format(&wall, image::ImageFormat::Png)
            .unwrap();
        let mut decodes = 0usize;
        let first = sample_wallpaper_file_with(&cache, &wall_s, None, |p| {
            decodes += 1;
            read_wallpaper_top(p)
        });
        let (first_key, dark) = first.expect("initial sample");
        assert!(dark.is_some_and(|w| w.luminance < 0.01), "{dark:?}");
        assert_eq!(decodes, 1);

        // 2. Simulate a fresh bar start (prev_key = None): must hit disk cache with ZERO decodes.
        let second = sample_wallpaper_file_with(&cache, &wall_s, None, |p| {
            decodes += 1;
            read_wallpaper_top(p)
        });
        assert_eq!(second, Some((first_key.clone(), dark)));
        assert_eq!(decodes, 1, "unchanged file must hit on-disk cache without decoding");

        // 3. Replace the file at the SAME path with a bright wallpaper (different size/content).
        // Must miss the cache, re-decode, find it light, and update the cache on disk.
        let mut bright = image::RgbImage::from_pixel(64, 48, image::Rgb([245, 246, 250]));
        for x in 0..64 {
            bright.put_pixel(x, 47, image::Rgb([240, 242, (x * 3) as u8]));
        }
        bright.save_with_format(&wall, image::ImageFormat::Png).unwrap();
        let third = sample_wallpaper_file_with(&cache, &wall_s, first_key.as_ref(), |p| {
            decodes += 1;
            read_wallpaper_top(p)
        });
        let (third_key, light) = third.expect("replaced file must re-sample");
        assert_ne!(third_key, first_key);
        assert!(light.is_some_and(|w| w.luminance > 0.9), "{light:?}");
        assert_eq!(decodes, 2, "replaced file at same path must invalidate cache and decode");

        // 4. Subsequent cold read hits the updated cache entry with zero extra decodes.
        let fourth = sample_wallpaper_file_with(&cache, &wall_s, None, |p| {
            decodes += 1;
            read_wallpaper_top(p)
        });
        assert_eq!(fourth, Some((third_key.clone(), light)));
        assert_eq!(decodes, 2);

        // 5. Key equality requires BOTH mtime and size to match.
        let k = third_key.unwrap();
        assert_eq!(lookup_wallpaper_cache(&cache, &k), light);
        assert_eq!(
            lookup_wallpaper_cache(&cache, &WallpaperKey { size: k.size + 1, ..k.clone() }),
            None,
            "size change alone must invalidate cache"
        );
        assert_eq!(
            lookup_wallpaper_cache(&cache, &WallpaperKey { mtime_secs: k.mtime_secs + 1, ..k.clone() }),
            None,
            "mtime change alone must invalidate cache"
        );
        assert_eq!(
            lookup_wallpaper_cache(&cache, &WallpaperKey { mtime_nanos: k.mtime_nanos.wrapping_add(1), ..k }),
            None,
            "subsec mtime change must invalidate cache"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn non_first_frame_services_and_prewarms_are_deferred() {
        let (eager, deferred) = services::Services::startup_split();
        for needed in ["hypr", "power", "audio", "net", "bt", "sys", "tray", "pieces", "notifications"] {
            assert!(eager.contains(&needed), "{needed} must start eagerly for the bar's first frame");
        }
        for bg in ["caffeine", "decorations", "lidswitch", "bluelight", "dim", "focus", "backlight", "airplane", "buds", "phones", "cast", "alerts"] {
            assert!(deferred.contains(&bg), "{bg} does not draw on the bar's first frame and must be deferred");
        }
        assert!(MONITOR_PREWARM_AFTER >= Duration::from_secs(2));
        assert!(LAUNCHPAD_PREWARM_AFTER > MONITOR_PREWARM_AFTER);
        assert!(SETTINGS_PREWARM_AFTER > LAUNCHPAD_PREWARM_AFTER);
    }

    #[test]
    fn launcher_warm_signal_writes_warm_line_to_socket() {
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let dir = std::env::temp_dir().join(format!("lume-bar-warm-{}", std::process::id()));
            let _ = std::fs::create_dir_all(&dir);
            let sock = dir.join("lume-launcher-ui.sock");
            let _ = std::fs::remove_file(&sock);
            let listener = tokio::net::UnixListener::bind(&sock).unwrap();

            let reader = tokio::spawn(async move {
                use tokio::io::AsyncReadExt;
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut buf = String::new();
                stream.read_to_string(&mut buf).await.unwrap();
                buf
            });

            notify_launcher_warm_at(&sock).await;
            let got = tokio::time::timeout(Duration::from_secs(1), reader).await.unwrap().unwrap();
            assert_eq!(got, "warm\n");

            let _ = std::fs::remove_dir_all(&dir);
        });
    }

    #[test]
    fn clock_ticks_align_to_minute_and_second_boundaries() {
        // At :00.000, minute tick sleeps ~60.02 s (never wakes every second).
        assert_eq!(until_next_minute(0, 0), Duration::from_millis(60_020));
        // At :45.500, minute tick sleeps 14.52 s to land right after the next minute.
        assert_eq!(until_next_minute(45, 500_000_000), Duration::from_millis(14_520));
        // Leap second (sec = 60) clamps cleanly without panicking.
        assert_eq!(until_next_minute(60, 0), Duration::from_millis(20));

        // Second tick lands ~5 ms past the next second boundary.
        assert_eq!(until_next_second(0), Duration::from_millis(1_005));
        assert_eq!(until_next_second(750_000_000), Duration::from_millis(255));
        assert_eq!(until_next_second(1_000_000_000), Duration::from_millis(5));
    }
}

fn launcher_socket_path() -> std::path::PathBuf {
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    std::path::PathBuf::from(dir).join("lume-launcher-ui.sock")
}

async fn notify_launcher_warm_at(path: &std::path::Path) {
    use tokio::io::AsyncWriteExt;
    for attempt in 0..6 {
        if let Ok(mut stream) = tokio::net::UnixStream::connect(path).await {
            let _ = stream.write_all(b"warm\n").await;
            return;
        }
        if attempt < 5 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}
