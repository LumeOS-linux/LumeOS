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
mod left;
mod logging;
mod preview_app;
mod profile;
mod right;
mod services;
mod surfaces;
mod symbols;
mod topbar;
mod trayglyphs;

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
    Alignment, Border, Color, Event, Length, Limits, Padding, Shadow, Subscription, Vector, event,
    window,
};
use cosmic::iced::core::widget::Id as WidgetId;
use cosmic::widget::{self, container, svg, text};
use cosmic::{Application, Element, executor};
use lume_shell_core::{media, shell};

type WlOutput = cosmic::cctk::wayland_client::protocol::wl_output::WlOutput;

const NAMESPACE: &str = "lume_bar";
const BAR_H: f32 = 32.0;
const PILL_H: f32 = 24.0;
const APP_ICON: f32 = 15.0;
const FONT_PX: f32 = 12.5;
/// The QML shell's fallback order for the bar screen (Config.barScreens).
const BAR_SCREENS: [&str; 2] = ["HDMI-A-1", "eDP-1"];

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
    if args.first().is_some_and(|a| a == "--preview") {
        let Some(flags) = preview_app::flags(&args[1..]) else {
            eprintln!("{}", preview_app::usage());
            std::process::exit(2);
        };
        return preview_app::run(flags);
    }
    let settings = Settings::default().no_main_window(true).exit_on_close(false).transparent(true);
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
    shell::settings().and_then(|v| v.get("shell_animations")?.as_bool()).unwrap_or(true)
}

/// The segments of the status pill (hover and clicks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seg {
    Brightness,
    Sound,
    Battery,
    ControlCenter,
    Bell,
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
    AppMenu,
    WsActive,
    Island,
}

impl Seg {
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
            Seg::Media => Some("media"),
            Seg::Fan => Some("fan"),
            Seg::Devices => Some("devices"),
            Seg::ControlCenter => Some("cc"),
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
    Output(Option<String>, WlOutput, bool),
    PickOutput,
    /// The topbar's own messages (topbar.rs).
    Topbar(topbar::Msg),
    /// A popover segment pressed (from the topbar).
    Press(Seg),
    ThemeChanged,
    /// The shell's palette changed (light/dark, accent, opacity).
    Look(Look),
    Noop,
    /// Close every surface (from the topbar: drags, menus).
    ClosePopup,
    /// The surfaces' host (surfaces/mod.rs).
    Surfaces(surfaces::Event),
    /// `--preview` with LUME_BAR_DEMO: the n-th step of the open/close cycle.
    Demo(u32),
    /// `--preview --shot`: draw it, write it, leave.
    Shot,
}

/// What the topbar reads of the services: the fields themselves, so the
/// topbar can be borrowed mutably next to it.
macro_rules! ctx {
    ($bar:expr) => {
        topbar::Ctx {
            sv: &$bar.sv,
            media: &$bar.media,
            look: $bar.look,
            now: $bar.now,
        }
    };
}

/// What the surfaces read: the services' states, borrowed field by field so
/// the registry can be borrowed mutably next to it.
macro_rules! shared {
    ($bar:expr) => {
        surfaces::Shared {
            look: $bar.look,
            animations: $bar.animations,
            sv: &$bar.sv,
            media: &$bar.media,
        }
    };
}

struct Bar {
    sv: services::Services,
    core: Core,
    surface: Option<(window::Id, Option<String>)>,
    outputs: Vec<(Option<String>, WlOutput)>,
    now: chrono::DateTime<chrono::Local>,
    look: Look,
    animations: bool,
    surfaces: surfaces::Registry,
    media: media::State,
    topbar: topbar::Topbar,
}

impl Bar {
    /// The output the bar belongs on: the main display, else the first of
    /// the fallback list, else any.
    fn wanted_output(&self) -> Option<&(Option<String>, WlOutput)> {
        // LUME_BAR_OUTPUT pins the bar to one output (tests, a second bar).
        let primary = std::env::var("LUME_BAR_OUTPUT")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| shell::settings().and_then(|v| v.get("primary_display")?.as_str().map(str::to_string)))
            .filter(|s| !s.is_empty());
        let by_name = |n: &str| self.outputs.iter().find(|(name, _)| name.as_deref() == Some(n));
        primary
            .as_deref()
            .and_then(by_name)
            .or_else(|| BAR_SCREENS.iter().find_map(|n| by_name(n)))
            .or_else(|| self.outputs.first())
    }

    /// What the surfaces' host needs of the bar.
    fn env(&self) -> surfaces::Env {
        let named = |(n, o): &(Option<String>, WlOutput)| (n.clone().unwrap_or_default(), o.clone());
        let focused = self.sv.hypr.monitors.iter().find(|m| m.focused).map(|m| m.name.as_str());
        surfaces::Env {
            bar: self.wanted_output().map(named),
            focused: focused.and_then(|f| self.outputs.iter().find(|(n, _)| n.as_deref() == Some(f))).map(named),
            panel: WidgetId::new(PANEL_ID),
            screens: self.screens(),
        }
    }

    /// Every monitor Hyprland reports that has an output here, in logical
    /// px (a rotated monitor is not swapped yet: hypr::Monitor has no
    /// transform).
    fn screens(&self) -> Vec<(surfaces::Screen, WlOutput)> {
        let bar = self.wanted_output().and_then(|(n, _)| n.clone());
        self.sv
            .hypr
            .monitors
            .iter()
            .filter_map(|m| {
                let (_, output) = self.outputs.iter().find(|(n, _)| n.as_deref() == Some(m.name.as_str()))?;
                let scale = if m.scale > 0.0 { m.scale } else { 1.0 };
                if m.focused {
                    lume_ui::scroll::set_display_scale(scale as f32);
                }
                let (w, h) = ((m.width as f64 / scale) as f32, (m.height as f64 / scale) as f32);
                let screen = surfaces::Screen {
                    name: m.name.clone(),
                    width: w,
                    height: h,
                    bar: bar.as_deref() == Some(m.name.as_str()),
                    focused: m.focused,
                };
                Some((screen, output.clone()))
            })
            .collect()
    }

    fn surfaces(&mut self, event: surfaces::Event) -> Task<Message> {
        let env = self.env();
        let shared = shared!(self);
        self.surfaces.handle(event, &shared, env)
    }

    /// Puts the bar on the wanted output, moving it if needed.
    fn place(&mut self) -> Task<Message> {
        let Some((name, output)) = self.wanted_output().cloned() else { return Task::none() };
        if let Some((_, on)) = &self.surface
            && *on == name
        {
            return Task::none();
        }
        let old = self.surface.take().map(|(id, _)| destroy_layer_surface(id)).unwrap_or_else(Task::none);
        let id = window::Id::unique();
        self.surface = Some((id, name));
        old.chain(get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Top,
            keyboard_interactivity: KeyboardInteractivity::None,
            anchor: Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            output: IcedOutput::Output(output),
            namespace: NAMESPACE.to_string(),
            size: Some((None, Some(BAR_H as u32))),
            exclusive_zone: BAR_H as i32,
            size_limits: Limits::NONE.min_width(1.0).min_height(BAR_H).max_width(16384.0).max_height(BAR_H),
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

/// A tick at every minute boundary.
fn minute_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use chrono::Timelike;
        use cosmic::iced::futures::SinkExt;
        loop {
            let now = chrono::Local::now();
            let left = 60.0 - now.second() as f64 - now.nanosecond() as f64 / 1e9;
            tokio::time::sleep(Duration::from_secs_f64(left.max(0.05) + 0.02)).await;
            if out.send(Message::Minute).await.is_err() {
                return;
            }
        }
    })
}

impl Application for Bar {
    type Executor = executor::Default;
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
        let mut bar = Bar {
            core,
            sv: services::Services::default(),
            surface: None,
            outputs: Vec::new(),
            now: chrono::Local::now(),
            look,
            animations: read_animations(),
            surfaces: surfaces::Registry::default(),
            media: media::State::default(),
            topbar: topbar::Topbar::new(look),
        };
        bar.topbar.rebuild_glyphs(&ctx!(bar));
        // Outputs arrive as events; the bar is placed once they settled.
        let place = cosmic::task::future(async {
            tokio::time::sleep(Duration::from_millis(300)).await;
            Message::PickOutput
        });
        // The surfaces made ahead, parked, so the first open is smooth too.
        let warm = cosmic::task::future(async {
            tokio::time::sleep(surfaces::WARM_AFTER).await;
            Message::Surfaces(surfaces::Event::Warm)
        });
        // The Monitor app started hidden once, as shell.qml did: the
        // pill's first click then only shows it.
        let monitor = run(topbar::monitor_launch("prewarm"));
        // The Settings app too (lume-settings prewarm: hidden, its pages
        // built and read), a while after boot: it reads every page once and
        // should not compete with the session coming up.
        let settings = run(async {
            tokio::time::sleep(SETTINGS_PREWARM_AFTER).await;
            lume_shell_core::shell::open_settings("prewarm");
        });
        (bar, Task::batch([place, warm, monitor, settings]))
    }

    fn subscription(&self) -> Subscription<Message> {
        Subscription::batch([
            self.sv.subscription().map(Message::Service),
            Subscription::run(media_stream),
            Subscription::run(minute_stream),
            // Light/dark, accent and opacity, live: the bar, every surface and
            // overlay repaint from `self.look`.
            lume_ui::theme::subscription().map(Message::Look),
            self.topbar.subscription(&ctx!(self)),
            event::listen_with(|event, _, _| match event {
                Event::PlatformSpecific(PlatformSpecific::Wayland(WlEvent::Output(e, output))) => match e {
                    OutputEvent::Created(info) => Some(Message::Output(info.and_then(|i| i.name), output, true)),
                    OutputEvent::InfoUpdate(info) => Some(Message::Output(info.name, output, true)),
                    OutputEvent::Removed => Some(Message::Output(None, output, false)),
                },
                _ => None,
            }),
            self.surfaces.subscription(),
        ])
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        Some(cosmic::iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: self.look.fg,
            icon_color: self.look.fg,
        })
    }

    // The active theme is swapped right after these: re-read it a moment later.
    fn system_theme_update(&mut self, _keys: &[&'static str], _new: &cosmic::cosmic_theme::Theme) -> Task<Message> {
        theme_soon()
    }

    fn system_theme_mode_update(&mut self, _keys: &[&'static str], _new: &cosmic::cosmic_theme::ThemeMode) -> Task<Message> {
        theme_soon()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Service(update) => {
                use services::Update;
                if let Update::hypr(state) = &update {
                    self.topbar.sync_icons(state);
                }
                // The battery and speaker glyphs, and the cards showing them.
                let glyphs = matches!(update, Update::power(_) | Update::audio(_));
                let changed = update.name();
                self.sv.apply(update);
                // The overlays watching it (the OSDs).
                let overlays = self.surfaces(surfaces::Event::Services(changed));
                if glyphs {
                    self.topbar.rebuild_glyphs(&ctx!(self));
                    return Task::batch([self.surfaces.remeasure(), overlays]);
                }
                return overlays;
            }
            Message::Minute => {
                self.now = chrono::Local::now();
                self.topbar.read_settings();
                self.animations = read_animations();
            }
            Message::Media(s) => {
                self.media = s;
                // The clip toast announces a play or a pause.
                return self.surfaces(surfaces::Event::Services("media"));
            }
            Message::MediaCmd(c) => {
                if let Some(tx) = MEDIA_TX.get() {
                    let _ = tx.send(c);
                }
            }
            Message::Topbar(m) => return self.topbar.update(m, &ctx!(self)),
            Message::Output(name, output, added) => {
                self.outputs.retain(|(_, o)| *o != output);
                if added {
                    self.outputs.push((name, output));
                }
                // The overlays' layers follow the outputs.
                let sync = self.surfaces(surfaces::Event::Sync);
                if self.surface.is_some() {
                    return self.place().chain(sync);
                }
                return sync;
            }
            Message::PickOutput => return self.place(),
            Message::Press(seg) => {
                if seg == Seg::Search {
                    return run(async {
                        let home = std::env::var("HOME").unwrap_or_default();
                        let _ = tokio::process::Command::new(format!("{home}/.local/bin/lume-launcher-ui"))
                            .arg("toggle")
                            .stdin(std::process::Stdio::null())
                            .stdout(std::process::Stdio::null())
                            .stderr(std::process::Stdio::null())
                            .spawn();
                    });
                }
                if let Some(name) = seg.popup() {
                    return self.surfaces(surfaces::Event::Request(surfaces::Request::Toggle(name, Some(seg.id()))));
                }
            }
            Message::ClosePopup => return self.surfaces.close_all(),
            Message::Surfaces(event) => return self.surfaces(event),
            Message::ThemeChanged => {
                self.look = read_look();
                self.topbar.rebuild_glyphs(&ctx!(self));
            }
            Message::Look(look) => {
                if look != self.look {
                    self.look = look;
                    self.topbar.rebuild_glyphs(&ctx!(self));
                }
            }
            Message::Noop | Message::Demo(_) | Message::Shot => {}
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
        // A popover's surfaces still draw a frame or two between the end of
        // its exit (the popup is gone) and their destruction. Falling through
        // to the bar painted the panel across the fullscreen scrim: the whole
        // screen blinked in the panel's colour on every close.
        if self.surface.as_ref().is_none_or(|(bar, _)| *bar != id) {
            return widget::Space::new().into();
        }
        let look = self.look;
        let content = self.topbar.view(&ctx!(self)).map(Message::Topbar);
        // LumeOS clean calm glass bar (respects settings.json shell_opacity so
        // Hyprland's blur shows cleanly through the topbar).
        let bar_alpha = look.shell.clamp(0.42, 0.96);
        let bar_bg = if look.dark {
            Color::from_rgba(0.078, 0.086, 0.110, bar_alpha)
        } else {
            Color::from_rgba(0.965, 0.973, 0.988, bar_alpha)
        };
        let bar_rule = if look.dark {
            Color::from_rgba(1.0, 1.0, 1.0, 0.09)
        } else {
            Color::from_rgba(0.059, 0.090, 0.165, 0.10)
        };
        let panel = container(container(content).padding(Padding { top: 0.0, bottom: 0.0, left: 12.0, right: 12.0 }))
            .id(WidgetId::new(PANEL_ID))
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bar_bg.into()),
                ..Default::default()
            })));
        // The 1 px rule along the bottom.
        let rule = container(widget::Space::new())
            .width(Length::Fill)
            .height(1)
            .class(fill(bar_rule, 0.0));
        stack![
            panel,
            container(rule).height(Length::Fill).align_y(Alignment::End).width(Length::Fill)
        ]
        .into()
    }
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
    text(s).size(FONT_PX).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(color))
}

/// A system icon by its ligature name, tinted, `size` px square.
fn glyph<M>(name: &'static str, size: f32, color: Color) -> Element<'static, M> {
    svg(symbols::get(name))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

/// Runs a service call, nothing to report back.
/// How long after the bar starts the Settings app is prewarmed.
const SETTINGS_PREWARM_AFTER: Duration = Duration::from_secs(8);

fn run(f: impl std::future::Future<Output = ()> + Send + 'static) -> Task<Message> {
    cosmic::task::future(async move {
        f.await;
        Message::Noop
    })
}

fn theme_soon() -> Task<Message> {
    cosmic::task::future(async {
        tokio::time::sleep(Duration::from_millis(60)).await;
        Message::ThemeChanged
    })
}
