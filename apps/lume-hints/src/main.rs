// SPDX-License-Identifier: GPL-3.0-only

//! `lume-hints`: native Wayland keyboard-driven hint labels and Mouseless-style grid navigation.
//!
//! Architecture & performance guarantees:
//! - Single-instance resident daemon on `$XDG_RUNTIME_DIR/lume-hints-ui.sock`.
//! - One-shot 1×1 GPU warm-up surface on boot, destroyed immediately after first frame.
//! - **Idle state:** zero open Wayland surfaces, zero frame ticks, zero timers -> 0 CPU, 0 frames.
//! - **Open (<15 ms):** creates a fullscreen click-through (`input_zone = []`) `Layer::Overlay`
//!   with `KeyboardInteractivity::Exclusive`, renders SSD titlebar hints or Grid immediately,
//!   and progressively streams AT-SPI interactive targets per visible window without mutating
//!   any already-displayed hint code.

mod canvas;
mod client;
mod free;
mod grid;
mod hints;
mod nevoa;

use std::collections::HashMap;
use std::env;
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::cctk::wayland_client::protocol::wl_output::WlOutput;
use cosmic::iced::core::event::PlatformSpecific;
use cosmic::iced::core::event::wayland::{Event as WlEvent, LayerEvent, OutputEvent};
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named};
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{
    IcedMargin, IcedOutput, SctkLayerSurfaceSettings,
};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface,
};
use cosmic::iced::{Event, Length, Limits, Size, Subscription, event, window};
use cosmic::widget::Canvas;
use cosmic::{Application, Element, executor};
use lume_a11y::{A11yClient, Rect, WindowSnapshot};
use lume_ui::palette::Palette;
use lume_wm::{LumeCompBackend, WmState};
use tokio::sync::mpsc;

use crate::canvas::{HintsCanvas, NavMode, PendingAction};
use crate::client::MouseButton;
use crate::grid::{GridOutcome, GridState};
use crate::hints::{HintStore, KeyMatch, SceneOcclusion, WindowZRect};

const NAMESPACE: &str = "lume-hints";
const SCROLL_STEP: f64 = 18.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartupMode {
    Idle,
    Hints,
    Grid,
}

#[derive(Debug, Clone)]
pub enum Message {
    Ipc(String),
    ThemeChanged,
    Output {
        name: Option<String>,
        output: WlOutput,
        alive: bool,
    },
    WarmFrame(window::Id),
    WarmDone,
    OverlayDrawn(window::Id),
    SurfaceClosed(window::Id),
    KeyPressed {
        key: Key,
        modifiers: Modifiers,
    },
    KeyReleased {
        key: Key,
        modifiers: Modifiers,
    },
    ModifiersChanged(Modifiers),
    A11yBatch {
        session_id: u64,
        snapshot: WindowSnapshot,
    },
    A11yDone {
        session_id: u64,
        elapsed_ms: u64,
    },
}

struct LumeHintsApp {
    core: Core,
    palette: Palette,
    outputs: Vec<(Option<String>, WlOutput)>,
    warm: Option<window::Id>,
    overlay: Option<window::Id>,
    overlay_drawn: bool,
    opened_at: Option<Instant>,
    mode: NavMode,
    active_output: String,
    monitor_bounds: Rect,
    store: HintStore,
    grid: GridState,
    modifiers: Modifiers,
    drag_mode: bool,
    drag_origin: Option<(f64, f64)>,
    session_id: u64,
    a11y_loading: bool,
    a11y_note: Option<String>,
    /// Whether `lume-hints` should toggle `org.a11y.Status.IsEnabled` on demand (`--a11y-ondemand`)
    /// instead of relying on session-wide accessibility.
    a11y_on_demand: bool,
    a11y_rx_tx: mpsc::UnboundedSender<(u64, WmState, HashMap<String, u32>, Option<String>, bool)>,
    a11y_events: Option<mpsc::UnboundedReceiver<Message>>,
    /// Capsule saying free mode is on (the compositor moves the pointer), see `free`.
    free_indicator: Option<window::Id>,
    free_output: String,
    free_band: String,
    free_buttons: Vec<String>,
}

fn current_palette() -> Palette {
    Palette::current()
}

fn pending_action_from_modifiers(m: Modifiers) -> PendingAction {
    if m.control() && m.shift() {
        PendingAction::MiddleClick
    } else if m.alt() {
        PendingAction::Hover
    } else if m.shift() {
        PendingAction::RightClick
    } else if m.control() {
        PendingAction::DoubleClick
    } else {
        PendingAction::LeftClick
    }
}

fn execute_target_action(
    point: (f64, f64),
    action: PendingAction,
    drag_origin: Option<(f64, f64)>,
) {
    let (x, y) = point;
    let _ = if let Some(from) = drag_origin {
        let btn = match action {
            PendingAction::RightClick => MouseButton::Right,
            PendingAction::MiddleClick => MouseButton::Middle,
            _ => MouseButton::Left,
        };
        client::pointer_drag(from, (x, y), btn)
    } else {
        match action {
            PendingAction::LeftClick => client::pointer_click(x, y, MouseButton::Left, 1),
            PendingAction::RightClick => client::pointer_click(x, y, MouseButton::Right, 1),
            PendingAction::DoubleClick => client::pointer_click(x, y, MouseButton::Left, 2),
            PendingAction::MiddleClick => client::pointer_click(x, y, MouseButton::Middle, 1),
            PendingAction::Hover => client::pointer_move(x, y),
        }
    };
}

fn focused_output_bounds(wm: &WmState) -> (String, Rect) {
    let out = wm
        .outputs
        .iter()
        .find(|o| o.name == wm.focused_output || o.focused)
        .or_else(|| wm.outputs.first());
    if let Some(o) = out {
        let scale = if o.scale.is_finite() && o.scale > 0.0 {
            o.scale
        } else {
            1.0
        };
        let rotated = o.transform.rem_euclid(2) == 1;
        let (phys_w, phys_h) = if rotated {
            (o.height, o.width)
        } else {
            (o.width, o.height)
        };
        let w = (f64::from(phys_w) / scale).round().max(1.0);
        let h = (f64::from(phys_h) / scale).round().max(1.0);
        (
            o.name.clone(),
            Rect {
                x: f64::from(o.x),
                y: f64::from(o.y),
                w,
                h,
            },
        )
    } else {
        (
            String::new(),
            Rect {
                x: 0.0,
                y: 0.0,
                w: 1920.0,
                h: 1080.0,
            },
        )
    }
}

impl Application for LumeHintsApp {
    type Executor = executor::Default;
    type Flags = (StartupMode, bool);
    type Message = Message;

    const APP_ID: &'static str = "org.lumeos.hints";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, (startup, a11y_on_demand): Self::Flags) -> (Self, Task<Self::Message>) {
        let (req_tx, mut req_rx) = mpsc::unbounded_channel::<(
            u64,
            WmState,
            HashMap<String, u32>,
            Option<String>,
            bool,
        )>();
        let (ev_tx, ev_rx) = mpsc::unbounded_channel::<Message>();
        let a11y_worker = A11yClient::default();

        // Dedicated background AT-SPI worker: sleeps at 0 CPU when idle; streams each
        // window's interactive targets as soon as its D-Bus query completes.
        tokio::spawn(async move {
            while let Some((session_id, wm, window_pids, output_filter, on_demand)) =
                req_rx.recv().await
            {
                let started = Instant::now();
                let mut enabled_by_us = false;
                if on_demand {
                    let was_enabled = A11yClient::is_session_accessibility_enabled()
                        .await
                        .unwrap_or(false);
                    if !was_enabled && A11yClient::set_session_accessibility(true).await.is_ok() {
                        enabled_by_us = true;
                        tokio::time::sleep(Duration::from_millis(160)).await;
                    }
                }
                let (win_tx, mut win_rx) = mpsc::unbounded_channel();
                let ev_tx_inner = ev_tx.clone();
                let forward = tokio::spawn(async move {
                    while let Some(snapshot) = win_rx.recv().await {
                        let _ = ev_tx_inner.send(Message::A11yBatch {
                            session_id,
                            snapshot,
                        });
                    }
                });
                a11y_worker
                    .stream_visible_windows_with_pids(
                        &wm,
                        &window_pids,
                        output_filter.as_deref(),
                        false,
                        win_tx,
                    )
                    .await;
                let _ = forward.await;
                if enabled_by_us {
                    let _ = A11yClient::set_session_accessibility(false).await;
                }
                let _ = ev_tx.send(Message::A11yDone {
                    session_id,
                    elapsed_ms: started.elapsed().as_millis() as u64,
                });
            }
        });

        let default_bounds = Rect {
            x: 0.0,
            y: 0.0,
            w: 1920.0,
            h: 1080.0,
        };
        let mut app = Self {
            core,
            palette: current_palette(),
            outputs: Vec::new(),
            warm: None,
            overlay: None,
            overlay_drawn: false,
            opened_at: None,
            mode: NavMode::Hints,
            active_output: String::new(),
            monitor_bounds: default_bounds,
            store: HintStore::new(),
            grid: GridState::new(default_bounds),
            modifiers: Modifiers::empty(),
            drag_mode: false,
            drag_origin: None,
            session_id: 0,
            a11y_loading: false,
            a11y_note: None,
            a11y_on_demand,
            a11y_rx_tx: req_tx,
            a11y_events: Some(ev_rx),
            free_indicator: None,
            free_output: String::new(),
            free_band: String::new(),
            free_buttons: Vec::new(),
        };

        let task = match startup {
            StartupMode::Idle => app.start_warm_up(),
            StartupMode::Hints => app.open_overlay(NavMode::Hints),
            StartupMode::Grid => app.open_overlay(NavMode::Grid),
        };
        (app, task)
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        let is_open = self.overlay.is_some();
        let has_surface = is_open || self.free_indicator.is_some();

        Subscription::batch([
            lume_ui::theme::subscription().map(|_| Message::ThemeChanged),
            Subscription::run(client::ipc_server),
            Subscription::run(a11y_event_stream),
            event::listen_with(|ev, _, _| match ev {
                Event::PlatformSpecific(PlatformSpecific::Wayland(WlEvent::Output(e, output))) => {
                    match e {
                        OutputEvent::Created(info) => Some(Message::Output {
                            name: info.and_then(|i| i.name),
                            output,
                            alive: true,
                        }),
                        OutputEvent::InfoUpdate(info) => Some(Message::Output {
                            name: info.name,
                            output,
                            alive: true,
                        }),
                        OutputEvent::Removed => Some(Message::Output {
                            name: None,
                            output,
                            alive: false,
                        }),
                    }
                }
                _ => None,
            }),
            if is_open && !self.overlay_drawn {
                event::listen_raw(|ev, _, id| match ev {
                    Event::Window(window::Event::RedrawRequested(_)) => {
                        Some(Message::OverlayDrawn(id))
                    }
                    _ => None,
                })
            } else if self.warm.is_some() {
                event::listen_raw(|ev, _, id| match ev {
                    Event::Window(window::Event::RedrawRequested(_)) => {
                        Some(Message::WarmFrame(id))
                    }
                    _ => None,
                })
            } else {
                Subscription::none()
            },
            if has_surface {
                event::listen_with(|ev, _, id| match ev {
                    Event::Keyboard(keyboard::Event::KeyPressed { key, modifiers, .. }) => {
                        Some(Message::KeyPressed { key, modifiers })
                    }
                    Event::Keyboard(keyboard::Event::KeyReleased { key, modifiers, .. }) => {
                        Some(Message::KeyReleased { key, modifiers })
                    }
                    Event::Keyboard(keyboard::Event::ModifiersChanged(m)) => {
                        Some(Message::ModifiersChanged(m))
                    }
                    Event::PlatformSpecific(PlatformSpecific::Wayland(WlEvent::Layer(
                        LayerEvent::Done,
                        _,
                        layer_id,
                    ))) => Some(Message::SurfaceClosed(layer_id)),
                    Event::Window(window::Event::Closed) => Some(Message::SurfaceClosed(id)),
                    _ => None,
                })
            } else {
                Subscription::none()
            },
        ])
    }

    fn update(&mut self, message: Self::Message) -> Task<Self::Message> {
        match message {
            Message::ThemeChanged => {
                self.palette = current_palette();
                Task::none()
            }
            Message::Output {
                name,
                output,
                alive,
            } => {
                if alive {
                    if let Some(slot) = self.outputs.iter_mut().find(|(_, o)| o == &output) {
                        if name.is_some() {
                            slot.0 = name;
                        }
                    } else {
                        self.outputs.push((name, output));
                    }
                } else {
                    self.outputs.retain(|(_, o)| o != &output);
                }
                Task::none()
            }
            Message::WarmFrame(id) => {
                if self.warm == Some(id) {
                    self.warm = None;
                    return destroy_layer_surface(id);
                }
                Task::none()
            }
            Message::WarmDone => {
                if let Some(id) = self.warm.take() {
                    return destroy_layer_surface(id);
                }
                Task::none()
            }
            Message::OverlayDrawn(id) => {
                if self.overlay == Some(id) && !self.overlay_drawn {
                    self.overlay_drawn = true;
                    if let Some(t0) = self.opened_at
                        && env::var_os("LUME_HINTS_STATS").is_some()
                    {
                        let ms = t0.elapsed().as_millis() as u64;
                        eprintln!(
                            "[lume-hints] drawn mode={:?} open_ms={} initial_targets={}",
                            self.mode,
                            ms,
                            self.store.len()
                        );
                    }
                }
                Task::none()
            }
            Message::SurfaceClosed(id) => {
                if self.free_indicator == Some(id) {
                    self.free_indicator = None;
                }
                if self.overlay == Some(id) {
                    self.overlay = None;
                    self.overlay_drawn = false;
                    self.store.clear();
                    self.drag_mode = false;
                    self.drag_origin = None;
                }
                Task::none()
            }
            Message::Ipc(cmd) => match cmd.as_str() {
                "toggle" => {
                    if self.overlay.is_some() {
                        self.close_overlay()
                    } else {
                        self.open_overlay(NavMode::Hints)
                    }
                }
                "open" | "hints" => self.open_overlay(NavMode::Hints),
                "grid" => {
                    if self.overlay.is_some() && self.mode == NavMode::Grid {
                        self.close_overlay()
                    } else {
                        self.open_overlay(NavMode::Grid)
                    }
                }
                "close" | "hide" => self.close_overlay(),
                "quit" => std::process::exit(0),
                other => match free::parse_command(other) {
                    Some(command) => self.on_free_command(command),
                    None => Task::none(),
                },
            },
            Message::ModifiersChanged(m) => {
                self.modifiers = m;
                Task::none()
            }
            Message::A11yBatch {
                session_id,
                snapshot,
            } => {
                if session_id == self.session_id && self.overlay.is_some() {
                    let out = if self.active_output.is_empty() {
                        None
                    } else {
                        Some(self.active_output.as_str())
                    };
                    self.store.append_a11y_elements(&snapshot.elements, out);
                    if self.store.is_empty()
                        && let Some(note) = snapshot.note
                    {
                        self.a11y_note = Some(note);
                    }
                }
                Task::none()
            }
            Message::A11yDone {
                session_id,
                elapsed_ms,
            } => {
                if session_id == self.session_id {
                    self.a11y_loading = false;
                    if env::var_os("LUME_HINTS_STATS").is_some() {
                        eprintln!(
                            "[lume-hints] a11y_done elapsed_ms={} total_targets={}",
                            elapsed_ms,
                            self.store.len()
                        );
                    }
                }
                Task::none()
            }
            Message::KeyPressed { key, modifiers } => {
                self.modifiers = modifiers;
                self.handle_key_press(key, modifiers)
            }
            Message::KeyReleased { key, modifiers } => {
                self.modifiers = modifiers;
                self.handle_key_release(key, modifiers)
            }
        }
    }

    fn view(&self) -> Element<'_, Self::Message> {
        cosmic::iced::widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Self::Message> {
        if self.free_indicator == Some(id) {
            if nevoa::on() {
                return nevoa::free(&self.palette, &self.free_band, &self.free_buttons);
            }
            return Canvas::new(free::FreeIndicator {
                palette: self.palette,
                band: &self.free_band,
                buttons: &self.free_buttons,
            })
            .width(Length::Fill)
            .height(Length::Fill)
            .into();
        }
        if self.overlay != Some(id) {
            return cosmic::iced::widget::Space::new().into();
        }
        let canvas = HintsCanvas {
            palette: self.palette,
            mode: self.mode,
            origin_x: self.monitor_bounds.x as f32,
            origin_y: self.monitor_bounds.y as f32,
            store: &self.store,
            grid: &self.grid,
            drag_origin: self.drag_origin,
            pending_action: pending_action_from_modifiers(self.modifiers),
            a11y_loading: self.a11y_loading,
            a11y_note: self.a11y_note.as_deref(),
        };
        if nevoa::on() {
            return nevoa::overlay(canvas);
        }
        Canvas::new(canvas).width(Length::Fill).height(Length::Fill).into()
    }
}

static A11Y_EVENTS_BUS: std::sync::OnceLock<tokio::sync::broadcast::Sender<Message>> =
    std::sync::OnceLock::new();

fn a11y_bus() -> &'static tokio::sync::broadcast::Sender<Message> {
    A11Y_EVENTS_BUS.get_or_init(|| {
        let (tx, _) = tokio::sync::broadcast::channel(128);
        tx
    })
}

fn a11y_event_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    use cosmic::iced::futures::SinkExt;
    cosmic::iced::stream::channel(64, async |mut out| {
        let mut rx = a11y_bus().subscribe();
        loop {
            match rx.recv().await {
                Ok(msg) => {
                    let _ = out.send(msg).await;
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            }
        }
    })
}

impl LumeHintsApp {
    fn start_warm_up(&mut self) -> Task<Message> {
        let id = window::Id::unique();
        self.warm = Some(id);
        // Forward our per-app mpsc receiver into the broadcast bus once.
        if let Some(mut rx) = self.a11y_events.take() {
            tokio::spawn(async move {
                let bus = a11y_bus();
                while let Some(msg) = rx.recv().await {
                    let _ = bus.send(msg);
                }
            });
        }
        get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Background,
            keyboard_interactivity: KeyboardInteractivity::None,
            input_zone: Some(Vec::new()),
            anchor: Anchor::TOP | Anchor::LEFT,
            output: IcedOutput::Active,
            namespace: format!("{NAMESPACE}_warm"),
            size: Some((Some(1), Some(1))),
            ..Default::default()
        })
        .chain(cosmic::task::future(async {
            tokio::time::sleep(Duration::from_millis(600)).await;
            Message::WarmDone
        }))
    }

    fn ensure_bus_forwarded(&mut self) {
        if let Some(mut rx) = self.a11y_events.take() {
            tokio::spawn(async move {
                let bus = a11y_bus();
                while let Some(msg) = rx.recv().await {
                    let _ = bus.send(msg);
                }
            });
        }
    }

    fn open_overlay(&mut self, mode: NavMode) -> Task<Message> {
        self.ensure_bus_forwarded();
        let teardown_warm = self.warm.take().map(destroy_layer_surface).unwrap_or_else(Task::none);
        let teardown_old = self.overlay.take().map(destroy_layer_surface).unwrap_or_else(Task::none);

        self.opened_at = Some(Instant::now());
        self.overlay_drawn = false;
        self.mode = mode;
        self.drag_mode = false;
        self.drag_origin = None;
        self.modifiers = Modifiers::empty();
        self.store.clear();
        self.a11y_note = None;

        // Snapshot compositor geometry & SSD titlebar targets synchronously (<1 ms over Unix sock).
        let wm = client::wm_snapshot().ok();
        let (out_name, bounds) = wm
            .as_ref()
            .map(focused_output_bounds)
            .unwrap_or_else(|| {
                (
                    String::new(),
                    Rect {
                        x: 0.0,
                        y: 0.0,
                        w: 1920.0,
                        h: 1080.0,
                    },
                )
            });
        self.active_output = out_name.clone();
        self.monitor_bounds = bounds;
        self.grid.reset(bounds);

        let scene = client::scene_snapshot();
        let out_filter = if out_name.is_empty() {
            None
        } else {
            Some(out_name.as_str())
        };

        // Build full compositor Z-order + layer-shell (Overlay/Top/popups) occlusion model
        // so floating/sticky windows, stacked unfocused windows, dock, bar, and notifications
        // accurately hide covered targets underneath.
        let mut occlusion = SceneOcclusion::default();
        for layer in &scene.layer_occluders {
            if out_filter.is_some_and(|o| o != layer.output) {
                continue;
            }
            let rect = Rect {
                x: layer.x,
                y: layer.y,
                w: layer.width,
                h: layer.height,
            };
            if layer.above_fullscreen {
                occlusion.overlay_occluders.push(rect);
            } else {
                occlusion.top_occluders.push(rect);
            }
        }
        if !scene.windows.is_empty() {
            for w in &scene.windows {
                if out_filter.is_some_and(|o| o != w.output) {
                    continue;
                }
                occlusion.windows_top_to_bottom.push(WindowZRect {
                    window_id: w.window_id.clone(),
                    rect: Rect {
                        x: w.x,
                        y: w.y,
                        w: w.width,
                        h: w.height,
                    },
                    fullscreen: w.fullscreen,
                });
            }
        } else if let Some(wm_ref) = &wm {
            // Fallback for older compositor builds without `scene`.
            let mut wins = lume_a11y::visible_windows_for_query(wm_ref, out_filter);
            wins.sort_by_key(|w| (!w.fullscreen, !w.floating, !w.focused));
            for w in wins {
                occlusion.windows_top_to_bottom.push(WindowZRect {
                    window_id: w.id,
                    rect: Rect {
                        x: f64::from(w.x),
                        y: f64::from(w.y),
                        w: f64::from(w.width),
                        h: f64::from(w.height),
                    },
                    fullscreen: w.fullscreen,
                });
            }
        }
        self.store.set_occlusion(occlusion);

        let window_pids: HashMap<String, u32> = scene
            .windows
            .iter()
            .filter_map(|w| w.pid.map(|pid| (w.window_id.clone(), pid)))
            .collect();
        self.store.append_ssd_targets(&scene.ssd_targets, out_filter);

        // Kick off progressive AT-SPI scan in background (never blocks first frame!).
        self.session_id = self.session_id.wrapping_add(1);
        if let Some(wm_state) = wm {
            self.a11y_loading = true;
            let _ = self.a11y_rx_tx.send((
                self.session_id,
                wm_state,
                window_pids,
                out_filter.map(str::to_string),
                self.a11y_on_demand,
            ));
        } else {
            self.a11y_loading = false;
            self.a11y_note = Some("compositor snapshot unavailable".into());
        }

        let target_output = self
            .outputs
            .iter()
            .find_map(|(name, wl)| {
                (!self.active_output.is_empty()
                    && name.as_deref() == Some(self.active_output.as_str()))
                .then(|| IcedOutput::Output(wl.clone()))
            })
            .unwrap_or(IcedOutput::Active);

        let id = window::Id::unique();
        self.overlay = Some(id);
        let big = Limits::NONE
            .min_width(1.0)
            .min_height(1.0)
            .max_width(16384.0)
            .max_height(16384.0);
        let open_task = get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            input_zone: Some(Vec::new()),
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            output: target_output,
            namespace: NAMESPACE.to_string(),
            margin: IcedMargin::default(),
            size: Some((None, None)),
            exclusive_zone: -1,
            size_limits: big,
            ..Default::default()
        });

        let open_task = if nevoa::on() { open_task.chain(nevoa::no_glass(id)) } else { open_task };
        Task::batch([teardown_warm, teardown_old, open_task])
    }

    /// Free mode went on, changed or went off in the compositor.
    fn on_free_command(&mut self, command: free::FreeCommand) -> Task<Message> {
        if env::var_os("LUME_HINTS_STATS").is_some() {
            eprintln!("[lume-hints] {command:?} indicator={}", self.free_indicator.is_some());
        }
        match command {
            free::FreeCommand::Off => {
                self.free_output.clear();
                self.free_indicator
                    .take()
                    .map(destroy_layer_surface)
                    .unwrap_or_else(Task::none)
            }
            free::FreeCommand::Show {
                band,
                output,
                buttons,
            } => {
                self.free_band = band;
                self.free_buttons = buttons;
                if self.free_indicator.is_some() && self.free_output == output {
                    // Same surface; the next view draws the new band.
                    return Task::none();
                }
                // First time, or the pointer went to another output: the capsule follows it.
                let teardown = self
                    .free_indicator
                    .take()
                    .map(destroy_layer_surface)
                    .unwrap_or_else(Task::none);
                self.free_output = output;
                let target = self
                    .outputs
                    .iter()
                    .find_map(|(name, wl)| {
                        (name.as_deref() == Some(self.free_output.as_str()))
                            .then(|| IcedOutput::Output(wl.clone()))
                    })
                    .unwrap_or(IcedOutput::Active);
                let id = window::Id::unique();
                self.free_indicator = Some(id);
                let (size, bottom) = if nevoa::on() {
                    nevoa::free_surface()
                } else {
                    (Size::new(free::SURFACE_W as f32, free::SURFACE_H as f32), free::BOTTOM_MARGIN)
                };
                let open = get_layer_surface(SctkLayerSurfaceSettings {
                    id,
                    layer: Layer::Overlay,
                    keyboard_interactivity: KeyboardInteractivity::None,
                    input_zone: Some(Vec::new()),
                    anchor: Anchor::BOTTOM,
                    output: target,
                    namespace: free::NAMESPACE.to_string(),
                    margin: IcedMargin {
                        bottom,
                        ..IcedMargin::default()
                    },
                    size: Some((Some(size.width as u32), Some(size.height as u32))),
                    exclusive_zone: 0,
                    ..Default::default()
                });
                let open = if nevoa::on() { open.chain(nevoa::no_glass(id)) } else { open };
                Task::batch([teardown, open])
            }
        }
    }

    fn close_overlay(&mut self) -> Task<Message> {
        self.session_id = self.session_id.wrapping_add(1);
        self.a11y_loading = false;
        self.store.clear();
        self.drag_mode = false;
        self.drag_origin = None;
        self.overlay_drawn = false;
        if let Some(id) = self.overlay.take() {
            destroy_layer_surface(id)
        } else {
            Task::none()
        }
    }

    fn commit_point(&mut self, pt: (f64, f64), modifiers: Modifiers) -> Task<Message> {
        if self.drag_mode && self.drag_origin.is_none() {
            // First point (A) of Drag A -> B chosen; stay open to pick B!
            self.drag_origin = Some(pt);
            self.store.clear_prefix();
            self.grid.reset(self.monitor_bounds);
            let _ = client::pointer_move(pt.0, pt.1);
            return Task::none();
        }
        let action = pending_action_from_modifiers(modifiers);
        let drag_from = self.drag_origin.take();
        self.drag_mode = false;
        let close_task = self.close_overlay();
        // Overlay input_zone is empty (click-through), so compositor hits underlying window directly.
        execute_target_action(pt, action, drag_from);
        close_task
    }

    fn handle_key_press(&mut self, key: Key, modifiers: Modifiers) -> Task<Message> {
        match key {
            Key::Named(Named::Escape) => {
                if self.drag_origin.is_some() {
                    self.drag_origin = None;
                    self.drag_mode = false;
                    return Task::none();
                }
                self.close_overlay()
            }
            Key::Named(Named::Tab) if modifiers.shift() => {
                // Shift+Tab: free mode from here. The compositor closes this overlay ("close").
                if let Err(err) = client::free_mode() {
                    eprintln!("[lume-hints] free mode unavailable: {err}");
                }
                Task::none()
            }
            Key::Named(Named::Tab) => {
                self.mode = match self.mode {
                    NavMode::Hints => {
                        self.grid.reset(self.monitor_bounds);
                        NavMode::Grid
                    }
                    NavMode::Grid => {
                        self.store.clear_prefix();
                        NavMode::Hints
                    }
                };
                Task::none()
            }
            Key::Character(ref s) if s == " " => {
                self.drag_mode = !self.drag_mode;
                if !self.drag_mode {
                    self.drag_origin = None;
                }
                Task::none()
            }
            Key::Named(Named::Backspace) => {
                match self.mode {
                    NavMode::Hints => {
                        if !self.store.clear_prefix() && self.drag_origin.is_some() {
                            self.drag_origin = None;
                        }
                    }
                    NavMode::Grid => {
                        if !self.grid.step_back() && self.drag_origin.is_some() {
                            self.drag_origin = None;
                        }
                    }
                }
                Task::none()
            }
            Key::Named(Named::PageUp) => {
                let pt = if self.mode == NavMode::Grid {
                    Some(self.grid.cursor)
                } else {
                    None
                };
                let _ = client::pointer_scroll(pt, 0.0, -SCROLL_STEP);
                Task::none()
            }
            Key::Named(Named::PageDown) => {
                let pt = if self.mode == NavMode::Grid {
                    Some(self.grid.cursor)
                } else {
                    None
                };
                let _ = client::pointer_scroll(pt, 0.0, SCROLL_STEP);
                Task::none()
            }
            Key::Named(Named::Enter) => {
                if self.mode == NavMode::Grid
                    && let GridOutcome::Commit { x, y } = self.grid.on_confirm()
                {
                    return self.commit_point((x, y), modifiers);
                }
                Task::none()
            }
            Key::Named(Named::ArrowUp) => self.handle_arrow(0, -1, modifiers),
            Key::Named(Named::ArrowDown) => self.handle_arrow(0, 1, modifiers),
            Key::Named(Named::ArrowLeft) => self.handle_arrow(-1, 0, modifiers),
            Key::Named(Named::ArrowRight) => self.handle_arrow(1, 0, modifiers),
            Key::Character(ref s) => {
                let Some(ch) = s.chars().next() else {
                    return Task::none();
                };
                if !ch.is_ascii_alphabetic() {
                    return Task::none();
                }
                match self.mode {
                    NavMode::Hints => match self.store.push_char(ch) {
                        KeyMatch::Matched(idx) => {
                            if let Some(target) = self.store.targets().get(idx) {
                                let pt = target.center();
                                return self.commit_point(pt, modifiers);
                            }
                        }
                        KeyMatch::Prefix(_) | KeyMatch::NoMatch => {}
                    },
                    NavMode::Grid => match self.grid.on_char_press(ch) {
                        GridOutcome::Updated { preview_point } => {
                            if let Some((px, py)) = preview_point {
                                let _ = client::pointer_move(px, py);
                            }
                        }
                        GridOutcome::Commit { x, y } => {
                            return self.commit_point((x, y), modifiers);
                        }
                        GridOutcome::Ignored => {}
                    },
                }
                Task::none()
            }
            _ => Task::none(),
        }
    }

    fn handle_arrow(&mut self, dx: i8, dy: i8, modifiers: Modifiers) -> Task<Message> {
        if modifiers.shift() {
            // Shift + Arrow = smooth directional scroll without leaving overlay
            let pt = if self.mode == NavMode::Grid {
                Some(self.grid.cursor)
            } else {
                None
            };
            let _ = client::pointer_scroll(
                pt,
                f64::from(dx) * SCROLL_STEP,
                f64::from(dy) * SCROLL_STEP,
            );
            return Task::none();
        }
        if self.mode == NavMode::Grid {
            if let GridOutcome::Updated {
                preview_point: Some((px, py)),
            } = self.grid.on_nudge(dx, dy, modifiers.control())
            {
                let _ = client::pointer_move(px, py);
            }
        }
        Task::none()
    }

    fn handle_key_release(&mut self, key: Key, modifiers: Modifiers) -> Task<Message> {
        if self.mode == NavMode::Grid
            && let Key::Character(ref s) = key
            && let Some(ch) = s.chars().next()
            && ch.is_ascii_alphabetic()
            && let GridOutcome::Commit { x, y } = self.grid.on_char_release(ch)
        {
            return self.commit_point((x, y), modifiers);
        }
        Task::none()
    }
}

/// CLI benchmark helper (`lume-hints bench-a11y [--on-demand]`) for VM measurements:
/// prints JSON with SSD count, per-window AT-SPI timing, total elements, and total ms.
fn run_bench_a11y(on_demand: bool) {
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
    rt.block_on(async move {
        let t_total = Instant::now();
        let wm = match LumeCompBackend::default().snapshot().await {
            Ok(w) => w,
            Err(err) => {
                eprintln!("wm snapshot failed: {err}");
                std::process::exit(1);
            }
        };
        let scene = client::scene_snapshot();
        let window_pids: HashMap<String, u32> = scene
            .windows
            .iter()
            .filter_map(|w| w.pid.map(|pid| (w.window_id.clone(), pid)))
            .collect();
        let ssd_count = scene.ssd_targets.len();
        let t_ssd_ms = t_total.elapsed().as_millis() as u64;

        let mut enabled_by_us = false;
        let t_enable_start = Instant::now();
        if on_demand {
            let was = A11yClient::is_session_accessibility_enabled()
                .await
                .unwrap_or(false);
            if !was && A11yClient::set_session_accessibility(true).await.is_ok() {
                enabled_by_us = true;
                tokio::time::sleep(Duration::from_millis(160)).await;
            }
        }
        let enable_ms = t_enable_start.elapsed().as_millis() as u64;

        let a11y = A11yClient::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        let out_filter = if wm.focused_output.is_empty() {
            None
        } else {
            Some(wm.focused_output.clone())
        };
        let t_query = Instant::now();
        let q_handle = tokio::spawn(async move {
            a11y.stream_visible_windows_with_pids(
                &wm,
                &window_pids,
                out_filter.as_deref(),
                false,
                tx,
            )
            .await;
        });

        let mut first_batch_ms = None;
        let mut windows = Vec::new();
        let mut total_elements = 0usize;
        while let Some(snap) = rx.recv().await {
            if first_batch_ms.is_none() {
                first_batch_ms = Some(t_query.elapsed().as_millis() as u64);
            }
            total_elements += snap.elements.len();
            let mut roles: HashMap<&str, usize> = HashMap::new();
            for el in &snap.elements {
                *roles.entry(el.role).or_default() += 1;
            }
            // `LUME_HINTS_DUMP=1`: every target, to compare runs element by element.
            let dump = env::var_os("LUME_HINTS_DUMP").map(|_| {
                snap.elements
                    .iter()
                    .map(|e| {
                        serde_json::json!([
                            e.role,
                            e.name.chars().take(40).collect::<String>(),
                            e.rect.x.round(),
                            e.rect.y.round(),
                            e.rect.w.round(),
                            e.rect.h.round(),
                            e.offscreen,
                        ])
                    })
                    .collect::<Vec<_>>()
            });
            windows.push(serde_json::json!({
                "window_id": snap.window_id,
                "app_id": snap.app_id,
                "focused": snap.focused,
                "elements": snap.elements.len(),
                "build_ms": snap.build_ms,
                "media_ms": (snap.media_ms * 100.0).round() / 100.0,
                "media_found": snap.media_count,
                "media_gave_up": snap.media_gave_up,
                "roles": roles,
                "note": snap.note,
                "dump": dump,
            }));
        }
        let _ = q_handle.await;
        let query_ms = t_query.elapsed().as_millis() as u64;

        if enabled_by_us {
            let _ = A11yClient::set_session_accessibility(false).await;
        }

        let out = serde_json::json!({
            "on_demand": on_demand,
            "ssd_targets": ssd_count,
            "ssd_ms": t_ssd_ms,
            "enable_ms": enable_ms,
            "first_batch_ms": first_batch_ms,
            "query_ms": query_ms,
            "total_ms": t_total.elapsed().as_millis() as u64,
            "a11y_elements": total_elements,
            "windows": windows,
        });
        println!("{}", serde_json::to_string_pretty(&out).unwrap());
    });
}

fn main() -> cosmic::iced::Result {
    let args: Vec<String> = env::args().skip(1).collect();
    let first = args.first().map(String::as_str).unwrap_or("");
    let a11y_on_demand = args.iter().any(|a| a == "--a11y-ondemand");

    match first {
        "bench-a11y" => {
            run_bench_a11y(a11y_on_demand);
            return Ok(());
        }
        "toggle" | "open" | "hints" | "grid" | "close" | "hide" | "quit" => {
            client::send_cli_command(first);
            return Ok(());
        }
        _ => {}
    }

    let startup = if args.iter().any(|a| a == "--grid") {
        StartupMode::Grid
    } else if args.iter().any(|a| a == "--open") {
        StartupMode::Hints
    } else {
        StartupMode::Idle
    };

    let Some(_instance_lock) = lume_shell_core::detached::acquire_ui_instance_lock("lume-hints")
    else {
        match startup {
            StartupMode::Hints => {
                let _ = lume_shell_core::detached::wait_and_send_ui_socket(
                    &client::ui_control_socket(),
                    "open\n",
                    Duration::from_secs(3),
                );
            }
            StartupMode::Grid => {
                let _ = lume_shell_core::detached::wait_and_send_ui_socket(
                    &client::ui_control_socket(),
                    "grid\n",
                    Duration::from_secs(3),
                );
            }
            StartupMode::Idle => {
                eprintln!("[lume-hints] already running");
            }
        }
        return Ok(());
    };

    if client::already_running() {
        match startup {
            StartupMode::Hints => client::send_cli_command("open"),
            StartupMode::Grid => client::send_cli_command("grid"),
            StartupMode::Idle => eprintln!("[lume-hints] already running"),
        }
        return Ok(());
    }

    let settings = lume_ui::settings(
        Settings::default()
            .antialiasing(false)
            .no_main_window(true)
            .exit_on_close(false)
            .transparent(true),
    );
    cosmic::app::run::<LumeHintsApp>(settings, (startup, a11y_on_demand))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_wm::WmOutput;

    fn mk_output(name: &str, x: i32, y: i32, w: i32, h: i32, scale: f64, transform: i32, focused: bool) -> WmOutput {
        WmOutput {
            id: 1,
            name: name.into(),
            make: String::new(),
            model: String::new(),
            serial: String::new(),
            x,
            y,
            width: w,
            height: h,
            refresh_hz: 60.0,
            scale,
            transform,
            focused,
            active_workspace: 1,
            modes: vec![],
            mirror: None,
        }
    }

    #[test]
    fn focused_output_bounds_respects_rotation_and_multi_monitor() {
        let wm = WmState {
            compositor: "lume-comp".into(),
            outputs: vec![
                mk_output("DP-1", 0, 0, 3840, 2160, 1.5, 0, false),
                mk_output("HDMI-A-1", 2560, 0, 3840, 2160, 1.5, 1, true),
            ],
            workspaces: vec![],
            windows: vec![],
            focused_output: "HDMI-A-1".into(),
            focused_window: None,
            ..Default::default()
        };
        let (name, bounds) = focused_output_bounds(&wm);
        assert_eq!(name, "HDMI-A-1");
        assert_eq!(
            bounds,
            Rect {
                x: 2560.0,
                y: 0.0,
                w: 1440.0,
                h: 2560.0,
            }
        );

        // 180° keeps landscape, 270° and Flipped90/270 swap dimensions.
        for (transform, expected_w, expected_h) in [
            (0, 2560.0, 1440.0),
            (1, 1440.0, 2560.0),
            (2, 2560.0, 1440.0),
            (3, 1440.0, 2560.0),
            (4, 2560.0, 1440.0),
            (5, 1440.0, 2560.0),
            (6, 2560.0, 1440.0),
            (7, 1440.0, 2560.0),
        ] {
            let wm_rot = WmState {
                compositor: "lume-comp".into(),
                outputs: vec![mk_output("DP-1", 0, 0, 3840, 2160, 1.5, transform, true)],
                workspaces: vec![],
                windows: vec![],
                focused_output: "DP-1".into(),
                focused_window: None,
                ..Default::default()
            };
            let (_, b) = focused_output_bounds(&wm_rot);
            assert_eq!((b.w, b.h), (expected_w, expected_h), "transform={transform}");
        }
    }
}
