//! The topbar's own part of the shell process: the pills' state (hover,
//! drags, folds), its messages and its update, and the bar's content row.
//!
//! The services' states are not kept here: they reach the topbar through
//! `Ctx` (read only), and the topbar subscribes to no service. Popovers are
//! not opened or closed here either: that goes back to main as a message
//! (`Message::Press` for the popover segments, `Message::ClosePopup`).

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cosmic::app::Task;
use cosmic::iced::core::widget::{Operation, Tree, tree};
use cosmic::iced::core::{Clipboard, Layout, Shell, Size, Vector, Widget, layout, overlay, renderer};
use cosmic::iced::widget::{row, stack};
use cosmic::iced::{Alignment, Border, Color, Event, Length, Padding, Point, Rectangle, Shadow, Subscription, event, mouse, window};
use cosmic::widget::{self, container, image, mouse_area, svg, text};
use cosmic::Element;
use lume_settings_core::store;
use lume_shell_core::{audio, desks, hypr, icons, media, net, shell, tray};
use lume_ui::anim;

use crate::{Look, Message, Seg, glyphs, left, right, run, surfaces};

/// What the topbar reads of the services (main keeps them).
pub struct Ctx<'a> {
    /// The services' states (services.rs): a new service there is a new
    /// field here, with nothing else to wire.
    pub sv: &'a crate::services::Services,
    pub media: &'a media::State,
    pub look: Look,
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
    FocusWindow(String),
    /// A press on a pill or an app icon: a drag or, released in place, a click.
    DragStart(Dragged),
    DragMove(Point),
    /// The left button released anywhere.
    DragEnd,
    /// The pointer over a workspace pill (the drop target).
    WsHover(i32, bool),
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
    /// Lightweight ~4.5 fps tick for the Dynamic Island audio equalizer while playing.
    EqTick,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
enum PreviewTarget {
    App(String),
    Workspace(i32),
}

pub struct Topbar {
    pub hover: Option<Seg>,
    pub icons: HashMap<String, Option<AppIcon>>,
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
}

impl Topbar {
    pub fn new(look: Look) -> Topbar {
        let mut t = Topbar {
            hover: None,
            icons: HashMap::new(),
            tray_cache: RefCell::new(HashMap::new()),
            speaker: glyphs::speaker(0.5, look.fg),
            battery: glyphs::battery(1.0, false, true, look.fg, look.pill),
            cc: glyphs::control_center(14.0, look.fg),
            brightness: std::fs::read_dir("/sys/class/backlight").is_ok_and(|mut d| d.next().is_some()),
            scroll_acc: 0.0,
            drag: None,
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
        };
        t.read_settings();
        t
    }

    /// The pills' switches the QML settings keep.
    pub fn read_settings(&mut self) {
        let v = shell::settings().unwrap_or_default();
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
        self.battery = glyphs::battery(s.sv.power.level, s.sv.power.charging, s.sv.power.plugged, s.look.fg, pill_knockout(&s.look));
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

    /// The icons of the windows' classes, looked up once each.
    /// Native/core LumeOS apps resolve to our bespoke squircle SVG family first.
    pub fn sync_icons(&mut self, state: &hypr::State) {
        for c in &state.clients {
            if self.icons.contains_key(&c.class) {
                continue;
            }
            let icon = lume_ui::lume_icons::svg_for_class(&c.class)
                .map(|bytes| AppIcon::Svg(svg::Handle::from_memory(bytes)))
                .or_else(|| {
                    icons::for_class(&c.class).and_then(|p: PathBuf| {
                        crate::surfaces::dock::draw_icon(&p, 36).map(AppIcon::Raster)
                    })
                });
            self.icons.insert(c.class.clone(), icon);
        }
    }

    /// LumeOS Dynamic Island: deep obsidian top-center capsule showing live
    /// recording, active media (with animated 4-bar equalizer), or calm focused
    /// app status, plus a detached secondary orb when two activities coexist.
    fn dynamic_island<'a>(&'a self, s: &Ctx<'a>) -> Element<'a, Msg> {
        let hovered = self.hover == Some(Seg::Island);
        let bg = if hovered {
            Color::from_rgba(0.095, 0.110, 0.145, 0.96)
        } else {
            Color::from_rgba(0.051, 0.059, 0.078, 0.94)
        };
        let edge = Color::from_rgba(1.0, 1.0, 1.0, if hovered { 0.18 } else { 0.12 });
        let fg = Color::from_rgb(0.945, 0.961, 0.980);
        let fg_muted = Color::from_rgba(0.922, 0.922, 0.961, 0.62);
        let green = Color::from_rgb(0.188, 0.820, 0.345);
        let coral = Color::from_rgb(0.984, 0.443, 0.522);
        let warm_eq = Color::from_rgb(1.0, 0.431, 0.306);

        let now_unix = chrono::Utc::now().timestamp();
        let rec_since = s.sv.sys.screenrec.or(s.sv.sys.voice);
        let is_rec = rec_since.is_some() || s.sv.sys.transcribing;
        let media = s.media.current();

        let (inner, on_right): (Element<'a, Msg>, Msg) = if let Some(since) = rec_since {
            let secs = (now_unix - since).max(0);
            let clock = format!("{:02}:{:02}", secs / 60, secs % 60);
            let is_screen = s.sv.sys.screenrec.is_some();
            let alpha = self.rec_dot_opacity();
            let dot_color = Color { a: alpha, ..coral };
            let dot = container(widget::Space::new())
                .width(7)
                .height(7)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(dot_color.into()),
                    border: Border { radius: 4.0.into(), ..Default::default() },
                    ..Default::default()
                })));
            let label_txt = if is_screen { "REC" } else { "Voice" };
            let el = row![
                dot,
                text(label_txt)
                    .size(11.5)
                    .font(cosmic::font::bold())
                    .class(cosmic::style::Text::Color(coral)),
                text(clock)
                    .size(11.5)
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(fg)),
            ]
            .spacing(7)
            .align_y(Alignment::Center)
            .into();
            let right_action = if is_screen {
                Msg::Press(Seg::ScreenRec)
            } else {
                Msg::Press(Seg::Voice)
            };
            (el, right_action)
        } else if s.sv.sys.transcribing {
            let dot = container(widget::Space::new())
                .width(7)
                .height(7)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(coral.into()),
                    border: Border { radius: 4.0.into(), ..Default::default() },
                    ..Default::default()
                })));
            let el = row![
                dot,
                text("Transcribing…")
                    .size(12)
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(fg)),
            ]
            .spacing(7)
            .align_y(Alignment::Center)
            .into();
            (el, Msg::VoiceCancel)
        } else if let Some(p) = media {
            use cosmic::iced::gradient::Linear;
            let raw = if p.title.trim().is_empty() {
                p.identity.trim()
            } else {
                p.title.trim()
            };
            let title = surfaces::island::truncate_chars(raw, 18);
            let artist = surfaces::island::truncate_chars(p.artist.trim(), 14);
            let eq = svg(glyphs::equalizer(self.eq_phase, p.playing, warm_eq))
                .width(14)
                .height(12);
            let art = container(right::sym("music_note", 10.0, Color::WHITE))
                .width(18)
                .height(18)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
                    background: Some(cosmic::iced::Background::Gradient(cosmic::iced::Gradient::Linear(
                        Linear::new(cosmic::iced::Degrees(135.0))
                            .add_stop(0.0, Color::from_rgb8(0xE8, 0x5D, 0x6F))
                            .add_stop(1.0, Color::from_rgb8(0xC0, 0x39, 0x4E)),
                    ))),
                    border: Border { radius: 5.0.into(), ..Default::default() },
                    ..Default::default()
                })));
            let mut label_parts: Vec<Element<'a, Msg>> = vec![
                text(title)
                    .size(12)
                    .font(cosmic::font::semibold())
                    .wrapping(cosmic::iced::widget::text::Wrapping::None)
                    .class(cosmic::style::Text::Color(fg))
                    .into(),
            ];
            if !artist.is_empty() {
                label_parts.push(
                    text(format!("· {artist}"))
                        .size(11.5)
                        .wrapping(cosmic::iced::widget::text::Wrapping::None)
                        .class(cosmic::style::Text::Color(fg_muted))
                        .into(),
                );
            }
            let el = row![
                art,
                row(label_parts).spacing(4).align_y(Alignment::Center),
                eq,
            ]
            .spacing(8)
            .align_y(Alignment::Center)
            .into();
            (el, Msg::MediaCmd(media::Command::PlayPause))
        } else {
            // Calm LumeOS idle island matching `compact-idle` in docs/topbar-tahoe.html.
            let cyan = Color::from_rgb8(0x64, 0xD2, 0xFF);
            let lead = cosmic::widget::svg(glyphs::sparkles(cyan)).width(12).height(12);
            let status_dot = container(widget::Space::new())
                .width(6)
                .height(6)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(green.into()),
                    border: Border { radius: 3.0.into(), ..Default::default() },
                    ..Default::default()
                })));
            let el = row![
                lead,
                text("LumeOS")
                    .size(12)
                    .font(cosmic::font::semibold())
                    .class(cosmic::style::Text::Color(fg_muted)),
                widget::Space::new().width(24),
                status_dot,
            ]
            .spacing(6)
            .align_y(Alignment::Center)
            .into();
            (el, Msg::Noop)
        };

        let capsule = container(inner)
            .id(Seg::Island.id())
            .height(26)
            .padding(Padding { top: 0.0, bottom: 0.0, left: 10.0, right: 11.0 })
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(bg.into()),
                border: Border { radius: 13.0.into(), width: 1.0, color: edge },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.36),
                    offset: Vector::new(0.0, 2.0),
                    blur_radius: 12.0,
                },
                ..Default::default()
            })));

        let mut main_area = mouse_area(capsule)
            .interaction(mouse::Interaction::Pointer)
            .on_enter(Msg::Hover(Some(Seg::Island)))
            .on_exit(Msg::HoverExit(Seg::Island))
            .on_press(Msg::Press(Seg::Island))
            .on_right_press(on_right)
            .on_scroll(|d| {
                Msg::Volume(match d {
                    mouse::ScrollDelta::Lines { y, .. } => y,
                    mouse::ScrollDelta::Pixels { y, .. } => y,
                })
            });
        if media.is_some() {
            main_area = main_area.on_middle_press(Msg::MediaCmd(media::Command::Next));
        }
        let main_pill = bar_hit(main_area);

        // Dual-activity mode: when recording and media run together, split a
        // detached 26x26 obsidian squircle orb for live media next to the island.
        if is_rec && let Some(p) = media {
            let orb_bg = Color::from_rgba(0.051, 0.059, 0.078, 0.94);
            let orb_edge = Color::from_rgba(1.0, 1.0, 1.0, 0.13);
            let orb = container(svg(glyphs::equalizer(self.eq_phase, p.playing, warm_eq)).width(13).height(11))
                .id(Seg::Media.id())
                .width(26)
                .height(26)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(orb_bg.into()),
                    border: Border { radius: 10.0.into(), width: 1.0, color: orb_edge },
                    shadow: Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, 0.30),
                        offset: Vector::new(0.0, 2.0),
                        blur_radius: 10.0,
                    },
                    ..Default::default()
                })));
            let orb_hit = bar_hit(
                mouse_area(orb)
                    .interaction(mouse::Interaction::Pointer)
                    .on_press(Msg::Press(Seg::Media))
                    .on_right_press(Msg::MediaCmd(media::Command::PlayPause)),
            );
            return row![main_pill, orb_hit].spacing(6).align_y(Alignment::Center).into();
        }

        main_pill
    }

    /// The bar's content (exact docs/topbar-tahoe.html order):
    /// Active App + Workspaces left, Dynamic Island centered,
    /// Tray/Load/Connections + Status/Search/CC + Clock/Notifications right.
    pub fn view<'a>(&'a self, s: &Ctx<'a>) -> Element<'a, Msg> {
        self.sync_presence(s);
        self.ws_switch.borrow_mut().see(s.sv.hypr.active, self.animations, Instant::now());
        let mut pills = self.right_pills(s);
        pills.push(self.status_pill(s));
        pills.push(widget::Space::new().width(2).into());
        pills.push(self.calendar_pill(s));
        let base = row![
            self.workspaces(s),
            widget::Space::new().width(Length::Fill),
            row(pills).spacing(0).align_y(Alignment::Center),
        ]
        .align_y(Alignment::Center)
        .width(Length::Fill)
        .height(Length::Fill);

        let center = container(self.dynamic_island(s))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center);

        stack![base, center]
            .width(Length::Fill)
            .height(Length::Fill)
            .into()
    }

    pub fn subscription(&self, s: &Ctx<'_>) -> Subscription<Message> {
        self.sync_presence(s);
        let now = Instant::now();
        let switching = {
            let mut sw = self.ws_switch.borrow_mut();
            sw.see(s.sv.hypr.active, self.animations, now);
            sw.running(now)
        };
        let recording = s.sv.sys.screenrec.is_some() || s.sv.sys.voice.is_some();
        let playing = s.media.current().is_some_and(|p| p.playing);
        let animating =
            (recording && self.animations) || !self.group_slides.is_empty() || self.presence_animating() || switching;
        let tray_key = self.tray_layout_key(s);
        Subscription::batch([
            if recording {
                Subscription::run(seconds_stream)
            } else {
                Subscription::none()
            },
            if playing && self.animations {
                Subscription::run(eq_stream)
            } else {
                Subscription::none()
            },
            if animating {
                window::frames().map(|_| Message::Topbar(Msg::Frame))
            } else {
                Subscription::none()
            },
            event::listen_with(|event, _, _| match event {
                Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => Some(Message::Topbar(Msg::DragEnd)),
                Event::Mouse(mouse::Event::ButtonReleased(_)) => Some(Message::Topbar(Msg::PointerUp)),
                Event::Mouse(mouse::Event::CursorLeft) => Some(Message::Topbar(Msg::PointerLeft)),
                _ => None,
            }),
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
                self.eq_phase = (self.eq_phase + 0.85) % (std::f32::consts::TAU * 8.0);
            }
            Msg::Second | Msg::Noop => {}
            Msg::TrayMenu(i) => return self.update_menu(s, i),
            Msg::TrayMiddle(i) => return close_popup().chain(self.tray_middle(s, i)),
            Msg::FocusWorkspace(id) => return run(async move { hypr::focus_workspace(id).await }),
            Msg::FocusWindow(address) => {
                let ws = s.sv.hypr.clients.iter().find(|c| c.address == address).map(|c| c.workspace.name.clone()).unwrap_or_default();
                return run(async move { hypr::raise_window(&address, &ws).await });
            }
            Msg::DragStart(what) => {
                let is_group = matches!(what, Dragged::Group(_));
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
                return close;
            }
            Msg::DragMove(p) => {
                let mut activated = false;
                let mut is_group_active = false;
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
                self.group_slots.clear();
                self.group_slides.clear();
                if !d.active {
                    return match d.what {
                        Dragged::Group(seg) => self.update(Msg::Press(seg), s),
                        Dragged::Desk(id) => {
                            if id == s.sv.hypr.active {
                                Task::done(cosmic::Action::App(Message::Press(Seg::WsActive)))
                            } else {
                                self.update(Msg::FocusWorkspace(id), s)
                            }
                        }
                        // Which window has the focus now: the bar's state is not
                        // read again on a focus change, so ask Hyprland.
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
                if let Dragged::Group(_) = d.what {
                    // The previewed order is the new one (Bar.qml's groupRow).
                    let next = self.group_display(Some(&d.what), over);
                    if next != right::group_order(&self.group_saved) {
                        self.group_saved = next.iter().map(|s| s.to_string()).collect();
                        return save_setting("bar_group_order", next.into());
                    }
                    return Task::none();
                }
                let Some(target) = self.ws_hover else { return Task::none() };
                let state = s.sv.hypr.clone();
                match d.what {
                    Dragged::Desk(src) if src != target => return run(async move { desks::swap(&state, src, target).await }),
                    // An app's icon takes all its windows there.
                    Dragged::App { addresses, ws, .. } if ws != target => {
                        return run(async move {
                            for address in addresses {
                                desks::move_window(&address, &target.to_string(), false).await;
                            }
                        });
                    }
                    _ => {}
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
                // The popovers are main's.
                if seg.popup().is_some() {
                    return Task::done(cosmic::Action::App(Message::Press(seg)));
                }
                // Overflowing tray: the chevron toggles the flyout (SysTray.qml); a
                // tray folded by the user unfolds instead (Collapse).
                if seg == Seg::TrayChevron && self.tray_overflow {
                    return surfaces::trayflyout::toggle_task(self.tray_entries(s), seg.id());
                }
                let then = match seg {
                    Seg::Bell => return request(surfaces::Request::Toggle("notifications", Some(seg.id()))),
                    Seg::Search => return Task::done(cosmic::Action::App(Message::Press(Seg::Search))),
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
            Msg::HoverExit(seg) => {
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
                return cosmic::iced::widget::container::visible_bounds(panel_id)
                    .then(move |panel| {
                        cosmic::iced::widget::container::visible_bounds(chev_id.clone())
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
        cosmic::iced::widget::container::visible_bounds(seg.id())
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
    // Out of the bar's cgroup: the Monitor stays when the bar restarts.
    lume_shell_core::detached::launch(&bin.to_string_lossy(), [word]);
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
    Task::done(cosmic::Action::App(Message::Surfaces(surfaces::Event::Overlay(surfaces::OverlayMsg::preview(msg)))))
}

/// What is behind a glyph on a pill, opaque (Theme.qml pillKnockout): the
/// pill over the bar's panel. The battery's ring and the devices badge cut
/// out with it; the translucent pill colour would cut nothing out.
pub(crate) fn pill_knockout(look: &Look) -> Color {
    let (p, q) = (look.panel, look.pill);
    let mix = |a: f32, b: f32| a + (b - a) * q.a;
    Color { r: mix(p.r, q.r), g: mix(p.g, q.g), b: mix(p.b, q.b), a: 1.0 }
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

fn eq_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(1, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        loop {
            tokio::time::sleep(Duration::from_millis(220)).await;
            if out.send(Message::Topbar(Msg::EqTick)).await.is_err() {
                return;
            }
        }
    })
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
