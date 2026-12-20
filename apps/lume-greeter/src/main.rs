// SPDX-License-Identifier: GPL-3.0-only
//! LumeOS Greeter & Lock Screen (`lume-greeter`)
//!
//! A macOS Tahoe-inspired, ultra-lightweight Wayland Login Greeter (`greetd`) and
//! Session Lock Screen (`ext-session-lock-v1`) built on LumeOS's patched `libcosmic`.
//!
//! CLI:
//!   lume-greeter                       Greetd login greeter (default when GREETD_SOCK is set)
//!   lume-greeter --lock                Lock current session via ext-session-lock-v1 + PAM
//!   lume-greeter --demo                Safe windowed preview with mock authentication
//!   lume-greeter --wallpaper <PATH>    Override wallpaper image path

mod greetd;
mod pam;
mod power;
mod sessions;
mod users;
mod wallpaper;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::time::Duration;

use chrono::Local;
use cosmic::app::{Core, Settings, Task};
use cosmic::cctk::sctk::reexports::client::Proxy;
use cosmic::cctk::sctk::reexports::client::backend::ObjectId;
use cosmic::cctk::sctk::reexports::client::protocol::wl_output::WlOutput;
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::core::font::{Font, Weight};
use cosmic::iced::event::wayland::{Event as WaylandEvent, OutputEvent, SessionLockEvent};
use cosmic::iced::event::{self, PlatformSpecific};
use cosmic::iced::gradient;
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{
    IcedMargin, IcedOutput, SctkLayerSurfaceSettings,
};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface,
    keep_undrawn_layers, set_keyboard_interactivity,
};
use cosmic::iced::platform_specific::shell::commands::session_lock::{
    destroy_lock_surface, get_lock_surface, lock as request_session_lock,
    unlock as request_session_unlock,
};
use cosmic::iced::widget::{column, row, stack};
use cosmic::iced::{
    self, Alignment, Background, Border, Color, ContentFit, Event, Length, Limits, Padding, Radians,
    Shadow, Size, Subscription, Vector, keyboard, mouse, window,
};
use cosmic::widget::{self, button, container, image, svg, text};
use cosmic::{Application, Element, executor};

use crate::power::{PowerAction, SystemStatus};
use crate::sessions::SessionEntry;
use crate::users::UserEntry;

const APP_ID: &str = "dev.lumeos.Greeter";
const LAYER_NAMESPACE: &str = "lume-greeter";

static PASSWORD_INPUT_ID: LazyLock<widget::Id> = LazyLock::new(widget::Id::unique);

// Inline crisp monochrome SVG icons (zero external icon-theme I/O in greeter sandbox)
static ICON_ARROW_RIGHT: LazyLock<svg::Handle> = LazyLock::new(|| {
    svg::Handle::from_memory(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.3" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12h14"/><path d="M13 6l6 6-6 6"/></svg>"#
            .to_vec(),
    )
});

static ICON_CHEVRON_DOWN: LazyLock<svg::Handle> = LazyLock::new(|| {
    svg::Handle::from_memory(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="M6 9l6 6 6-6"/></svg>"#
            .to_vec(),
    )
});

static ICON_CHECK: LazyLock<svg::Handle> = LazyLock::new(|| {
    svg::Handle::from_memory(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.5" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12.5l4.5 4.5L19 7.5"/></svg>"#
            .to_vec(),
    )
});

static ICON_LOCK: LazyLock<svg::Handle> = LazyLock::new(|| {
    svg::Handle::from_memory(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><rect x="5" y="11" width="14" height="10" rx="2.5"/><path d="M8 11V7a4 4 0 0 1 8 0v4"/></svg>"#
            .to_vec(),
    )
});

static ICON_SLEEP: LazyLock<svg::Handle> = LazyLock::new(|| {
    svg::Handle::from_memory(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M20.5 14.5A8.5 8.5 0 0 1 9.5 3.5a8.5 8.5 0 1 0 11 11z"/></svg>"#
            .to_vec(),
    )
});

static ICON_RESTART: LazyLock<svg::Handle> = LazyLock::new(|| {
    svg::Handle::from_memory(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M21 12a9 9 0 1 1-2.64-6.36"/><path d="M21 3v6h-6"/></svg>"#
            .to_vec(),
    )
});

static ICON_SHUTDOWN: LazyLock<svg::Handle> = LazyLock::new(|| {
    svg::Handle::from_memory(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v8"/><path d="M18.36 6.64a9 9 0 1 1-12.73 0"/></svg>"#
            .to_vec(),
    )
});

static ICON_WIFI: LazyLock<svg::Handle> = LazyLock::new(|| {
    svg::Handle::from_memory(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><path d="M5 12.55a11 11 0 0 1 14.08 0"/><path d="M8.53 16.11a6 6 0 0 1 6.95 0"/><circle cx="12" cy="19.5" r="1" fill="currentColor"/></svg>"#
            .to_vec(),
    )
});

static ICON_ETHERNET: LazyLock<svg::Handle> = LazyLock::new(|| {
    svg::Handle::from_memory(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.0" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="12" rx="2"/><path d="M8 20h8"/><path d="M12 16v4"/></svg>"#
            .to_vec(),
    )
});

static ICON_BATTERY: LazyLock<svg::Handle> = LazyLock::new(|| {
    svg::Handle::from_memory(
        br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="2.5" y="7" width="17" height="10" rx="2.5"/><path d="M21.5 10v4"/></svg>"#
            .to_vec(),
    )
});

/// Runtime mode parsed from CLI flags and environment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunMode {
    /// Login greeter communicating with `greetd` over `$GREETD_SOCK` (overlay layer-shell per monitor).
    Greetd,
    /// Session lock screen using `ext-session-lock-v1` per monitor + PAM unlock.
    Lock,
    /// Safe windowed preview with mock authentication (`"demo"` or empty password).
    Demo,
}

#[derive(Debug, Clone)]
pub struct Flags {
    pub mode: RunMode,
    pub wallpaper_override: Option<PathBuf>,
}

fn parse_cli_args<I: IntoIterator<Item = String>>(args: I) -> Result<Option<Flags>, String> {
    let mut mode: Option<RunMode> = None;
    let mut wallpaper_override: Option<PathBuf> = None;
    let mut iter = args.into_iter().skip(1);

    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--lock" | "-l" => mode = Some(RunMode::Lock),
            "--demo" | "-d" => mode = Some(RunMode::Demo),
            "--greetd" => mode = Some(RunMode::Greetd),
            "--wallpaper" | "-w" => {
                let val = iter
                    .next()
                    .ok_or_else(|| "Missing path after --wallpaper".to_string())?;
                wallpaper_override = Some(PathBuf::from(val));
            }
            "--help" | "-h" => {
                return Ok(None);
            }
            other => {
                return Err(format!("Unknown argument: {other}"));
            }
        }
    }

    let resolved_mode = mode.unwrap_or(RunMode::Greetd);
    Ok(Some(Flags {
        mode: resolved_mode,
        wallpaper_override,
    }))
}

fn print_help() {
    println!(
        "lume-greeter - LumeOS macOS Tahoe-style Login Greeter & Session Lock Screen\n\n\
         USAGE:\n  \
         lume-greeter [OPTIONS]\n\n\
         OPTIONS:\n  \
         --lock, -l              Lock current Wayland session (ext-session-lock-v1 + PAM)\n  \
         --demo, -d              Launch windowed preview with mock auth (\"demo\" or empty)\n  \
         --greetd                Run in greetd IPC mode (default)\n  \
         --wallpaper, -w <PATH>  Override wallpaper image file\n  \
         --help, -h              Show this help text"
    );
}

fn main() -> cosmic::iced::Result {
    let flags = match parse_cli_args(std::env::args()) {
        Ok(Some(flags)) => flags,
        Ok(None) => {
            print_help();
            return Ok(());
        }
        Err(err) => {
            eprintln!("lume-greeter: {err}");
            eprintln!("Run `lume-greeter --help` for usage.");
            std::process::exit(2);
        }
    };

    let settings = match flags.mode {
        RunMode::Demo => Settings::default()
            .antialiasing(false)
            .no_main_window(false)
            .exit_on_close(true)
            .transparent(false)
            .size(Size::new(1280.0, 800.0)),
        RunMode::Greetd | RunMode::Lock => Settings::default()
            .antialiasing(false)
            .no_main_window(true)
            .exit_on_close(false)
            .transparent(false),
    };

    // There is nothing else on the screen to go back to.
    keep_undrawn_layers();
    cosmic::app::run::<GreeterApp>(settings, flags)
}

/// Tracked Wayland output and its associated fullscreen surface.
#[derive(Debug, Clone)]
struct MonitorSurface {
    output: WlOutput,
    surface_id: Option<window::Id>,
}

/// Cached clock strings so idle ticks never cause unnecessary UI re-renders.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ClockSnapshot {
    time_text: String,
    date_text: String,
}

impl ClockSnapshot {
    fn now() -> Self {
        let now = Local::now();
        Self {
            time_text: now.format("%H:%M").to_string(),
            date_text: now.format("%A, %B %-d").to_string(),
        }
    }
}

#[derive(Debug, Clone)]
enum Message {
    ClockTick,
    SpinnerTick,
    PasswordChanged(String),
    Submit,
    AuthFinished(Result<(), String>),
    SelectUser(usize),
    ToggleSessionMenu,
    SelectSession(usize),
    PowerPressed(PowerAction),
    PowerFinished(Result<String, String>),
    PointerOnSurface(window::Id),
    SurfaceOpened(window::Id),
    OutputCreated(WlOutput),
    OutputRemoved(WlOutput),
    SessionLocked,
    SessionLockFinished,
    SessionLockFocused(window::Id),
    SessionUnlocked,
    ClearInput,
    ForceExit,
    DismissPopover,
}

struct GreeterApp {
    core: Core,
    mode: RunMode,
    wallpaper_override: Option<PathBuf>,

    // Multi-monitor surface tracking
    outputs: HashMap<ObjectId, MonitorSurface>,
    surface_to_output: HashMap<window::Id, ObjectId>,
    active_surface: Option<window::Id>,
    session_locked: bool,
    unlocking: bool,

    // Accounts & sessions
    users: Vec<UserEntry>,
    selected_user: usize,
    avatars: HashMap<String, image::Handle>,
    sessions: Vec<SessionEntry>,
    selected_session: usize,
    session_menu_open: bool,

    // Shared single-decode wallpaper (None -> procedural Tahoe aurora gradient)
    wallpaper: Option<image::Handle>,

    // Auth & UI state
    password: String,
    authenticating: bool,
    spinner_phase: u8,
    error_message: Option<String>,
    status_notice: Option<String>,
    clock: ClockSnapshot,
    system_status: SystemStatus,
    status_poll_counter: u8,
}

impl GreeterApp {
    fn current_user(&self) -> &UserEntry {
        &self.users[self.selected_user.min(self.users.len().saturating_sub(1))]
    }

    fn current_session(&self) -> Option<&SessionEntry> {
        self.sessions.get(self.selected_session)
    }

    fn load_wallpaper_for_current_user(&mut self) {
        let user_home = self.users.get(self.selected_user).map(|u| u.home.as_path());
        self.wallpaper = wallpaper::resolve_wallpaper_path(
            self.wallpaper_override.as_deref(),
            user_home,
        )
        .and_then(|path| wallpaper::load_wallpaper_image(&path, wallpaper::MAX_WALLPAPER_DIMENSION))
        .map(|decoded| image::Handle::from_rgba(decoded.width, decoded.height, decoded.rgba));
    }

    fn preload_avatars(users: &[UserEntry]) -> HashMap<String, image::Handle> {
        let mut map = HashMap::new();
        for user in users {
            if let Some(ref path) = user.avatar
                && let Some(decoded) = wallpaper::load_circular_avatar(path, 176)
            {
                map.insert(
                    user.username.clone(),
                    image::Handle::from_rgba(decoded.width, decoded.height, decoded.rgba),
                );
            }
        }
        map
    }

    fn spawn_surface_for_output(&mut self, output_id: &ObjectId) -> Task<Message> {
        let Some(entry) = self.outputs.get_mut(output_id) else {
            return Task::none();
        };
        if entry.surface_id.is_some() {
            return Task::none();
        }
        let surface_id = window::Id::unique();
        let output = entry.output.clone();
        entry.surface_id = Some(surface_id);
        self.surface_to_output.insert(surface_id, output_id.clone());

        let is_active = if self.active_surface.is_none() {
            self.active_surface = Some(surface_id);
            true
        } else {
            false
        };

        match self.mode {
            RunMode::Greetd => {
                let interactivity = if is_active {
                    KeyboardInteractivity::Exclusive
                } else {
                    KeyboardInteractivity::None
                };
                let task = get_layer_surface(SctkLayerSurfaceSettings {
                    id: surface_id,
                    layer: Layer::Overlay,
                    keyboard_interactivity: interactivity,
                    input_zone: None,
                    anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                    output: IcedOutput::Output(output),
                    namespace: LAYER_NAMESPACE.to_string(),
                    margin: IcedMargin::default(),
                    exclusive_zone: -1,
                    size: None,
                    size_limits: Limits::NONE,
                });
                if is_active {
                    task.chain(widget::text_input::focus(PASSWORD_INPUT_ID.clone()))
                } else {
                    task
                }
            }
            RunMode::Lock => {
                let task = get_lock_surface(surface_id, output);
                if is_active {
                    task.chain(widget::text_input::focus(PASSWORD_INPUT_ID.clone()))
                } else {
                    task
                }
            }
            RunMode::Demo => Task::none(),
        }
    }

    fn switch_active_surface(&mut self, target: window::Id) -> Task<Message> {
        if self.active_surface == Some(target) {
            return Task::none();
        }
        // Only switch to known monitor surfaces (or main window in Demo mode)
        if self.mode != RunMode::Demo && !self.surface_to_output.contains_key(&target) {
            return Task::none();
        }

        let previous = self.active_surface.replace(target);
        let mut tasks: Vec<Task<Message>> = Vec::new();

        if self.mode == RunMode::Greetd {
            if let Some(prev_id) = previous
                && self.surface_to_output.contains_key(&prev_id)
            {
                tasks.push(set_keyboard_interactivity(
                    prev_id,
                    KeyboardInteractivity::None,
                ));
            }
            tasks.push(set_keyboard_interactivity(
                target,
                KeyboardInteractivity::Exclusive,
            ));
        }

        tasks.push(widget::text_input::focus(PASSWORD_INPUT_ID.clone()));
        Task::batch(tasks)
    }

    fn start_authentication(&mut self) -> Task<Message> {
        if self.authenticating || self.unlocking {
            return Task::none();
        }

        let username = self.current_user().username.clone();
        let password = self.password.clone();
        self.error_message = None;
        self.status_notice = None;
        self.session_menu_open = false;
        self.authenticating = true;
        self.spinner_phase = 0;

        match self.mode {
            RunMode::Demo => {
                let valid = password.is_empty() || password == "demo";
                Task::perform(
                    async move {
                        tokio::time::sleep(Duration::from_millis(320)).await;
                        if valid {
                            Ok(())
                        } else {
                            Err("Incorrect password (use \"demo\" or leave blank)".to_string())
                        }
                    },
                    |res| cosmic::Action::App(Message::AuthFinished(res)),
                )
            }
            RunMode::Lock => Task::perform(
                async move { pam::authenticate_async(username, password).await },
                |res| cosmic::Action::App(Message::AuthFinished(res)),
            ),
            RunMode::Greetd => {
                let Some(session) = self.current_session().cloned() else {
                    self.authenticating = false;
                    self.error_message = Some("No desktop session available".to_string());
                    return Task::none();
                };
                sessions::save_last_session(&session.id);

                let Some(sock_path) = greetd::socket_path_from_env() else {
                    self.authenticating = false;
                    self.error_message =
                        Some("GREETD_SOCK is not set (run via greetd or use --demo)".to_string());
                    return Task::none();
                };

                let cmd = session.cmd.clone();
                let env = session.session_env();
                Task::perform(
                    async move {
                        greetd::authenticate_and_start(&sock_path, username, password, cmd, env)
                            .await
                    },
                    |res| cosmic::Action::App(Message::AuthFinished(res)),
                )
            }
        }
    }

    /// Renders either the active interactive lock/login surface or the clean wallpaper-only
    /// secondary monitor surface.
    fn render_monitor_view(&self, is_active: bool) -> Element<'_, Message> {
        let backdrop = self.view_backdrop();
        let vignette = self.view_vignette(is_active);

        if !is_active {
            // Secondary monitors: full-bleed wallpaper + subtle ambient vignette ONLY.
            return stack![backdrop, vignette]
                .width(Length::Fill)
                .height(Length::Fill)
                .into();
        }

        let top_bar = self.view_top_status_strip();
        let clock_block = self.view_clock();
        let login_cluster = self.view_login_cluster();
        let power_bar = self.view_power_bar();

        let main_layout = column![
            top_bar,
            widget::Space::new().height(Length::FillPortion(2)),
            clock_block,
            widget::Space::new().height(Length::FillPortion(5)),
            login_cluster,
            widget::Space::new().height(Length::Fixed(22.0)),
            power_bar,
            widget::Space::new().height(Length::Fixed(24.0)),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center);

        if self.session_menu_open && self.mode != RunMode::Lock {
            let dismiss_layer = button::custom(
                widget::Space::new()
                    .width(Length::Fill)
                    .height(Length::Fill),
            )
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::theme::Button::Custom {
                active: Box::new(|_, _| transparent_btn_style()),
                disabled: Box::new(|_| transparent_btn_style()),
                hovered: Box::new(|_, _| transparent_btn_style()),
                pressed: Box::new(|_, _| transparent_btn_style()),
            })
            .on_press(Message::DismissPopover);

            let popover_overlay = container(self.view_session_popover())
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Bottom)
                .padding(Padding {
                    top: 0.0,
                    right: 0.0,
                    bottom: 138.0,
                    left: 0.0,
                });

            stack![backdrop, vignette, main_layout, dismiss_layer, popover_overlay]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        } else {
            stack![backdrop, vignette, main_layout]
                .width(Length::Fill)
                .height(Length::Fill)
                .into()
        }
    }

    fn view_backdrop(&self) -> Element<'_, Message> {
        if let Some(ref handle) = self.wallpaper {
            image(handle.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Cover)
                .into()
        } else {
            // Procedural macOS Tahoe night / aurora multi-stop gradient (0 MB texture VRAM)
            let grad = gradient::Linear::new(Radians(2.42))
                .add_stop(0.0, Color::from_rgb8(0x09, 0x10, 0x22))
                .add_stop(0.32, Color::from_rgb8(0x11, 0x22, 0x46))
                .add_stop(0.65, Color::from_rgb8(0x19, 0x3D, 0x68))
                .add_stop(0.86, Color::from_rgb8(0x1E, 0x31, 0x5C))
                .add_stop(1.0, Color::from_rgb8(0x10, 0x17, 0x2D));

            container(widget::Space::new().width(Length::Fill).height(Length::Fill))
                .width(Length::Fill)
                .height(Length::Fill)
                .class(cosmic::style::Container::Custom(Box::new(move |_| {
                    container::Style {
                        background: Some(Background::Gradient(grad.into())),
                        ..Default::default()
                    }
                })))
                .into()
        }
    }

    fn view_vignette(&self, is_active: bool) -> Element<'_, Message> {
        // Subtle vertical depth scrim: improves clock and bottom glass contrast without muddying wallpaper.
        let top_a = if is_active { 0.24 } else { 0.14 };
        let mid_a = if is_active { 0.05 } else { 0.08 };
        let bot_a = if is_active { 0.34 } else { 0.18 };

        let grad = gradient::Linear::new(Radians(std::f32::consts::PI))
            .add_stop(0.0, Color::from_rgba(0.03, 0.05, 0.10, top_a))
            .add_stop(0.45, Color::from_rgba(0.03, 0.05, 0.10, mid_a))
            .add_stop(1.0, Color::from_rgba(0.02, 0.04, 0.09, bot_a));

        container(widget::Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                container::Style {
                    background: Some(Background::Gradient(grad.into())),
                    ..Default::default()
                }
            })))
            .into()
    }

    fn view_top_status_strip(&self) -> Element<'_, Message> {
        let mut items: Vec<Element<'_, Message>> = Vec::new();

        if self.mode == RunMode::Demo {
            items.push(
                container(
                    text("DEMO")
                        .size(10.5)
                        .font(semibold_font())
                        .class(cosmic::theme::Text::Color(Color::from_rgb8(0x93, 0xC5, 0xFD))),
                )
                .padding([2, 7])
                .class(cosmic::style::Container::Custom(Box::new(|_| {
                    container::Style {
                        background: Some(Background::Color(Color::from_rgba(0.23, 0.51, 0.96, 0.24))),
                        border: Border {
                            color: Color::from_rgba(0.58, 0.77, 0.99, 0.35),
                            width: 1.0,
                            radius: 999.0.into(),
                        },
                        ..Default::default()
                    }
                })))
                .into(),
            );
        }

        // Hostname
        items.push(
            text(&self.system_status.hostname)
                .size(12.5)
                .font(medium_font())
                .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.86)))
                .into(),
        );

        // Session or Lock indicator
        items.push(status_dot());
        if self.mode == RunMode::Lock {
            items.push(
                row![
                    svg(ICON_LOCK.clone())
                        .width(12.5)
                        .height(12.5)
                        .class(svg_white(0.85)),
                    text("Locked")
                        .size(12.5)
                        .font(medium_font())
                        .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.86))),
                ]
                .spacing(5)
                .align_y(Alignment::Center)
                .into(),
            );
        } else if let Some(session) = self.current_session() {
            items.push(
                text(session.short_label())
                    .size(12.5)
                    .font(medium_font())
                    .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.86)))
                    .into(),
            );
        }

        // Network indicator
        items.push(status_dot());
        let net_icon = if self.system_status.network_wireless {
            ICON_WIFI.clone()
        } else {
            ICON_ETHERNET.clone()
        };
        let net_alpha = if self.system_status.network_online {
            0.90
        } else {
            0.38
        };
        items.push(
            svg(net_icon)
                .width(14.5)
                .height(14.5)
                .class(svg_white(net_alpha))
                .into(),
        );

        // Battery indicator (only on laptops / devices with BAT*)
        if let Some(bat) = self.system_status.battery {
            items.push(status_dot());
            let suffix = if bat.charging { "+ " } else { "" };
            items.push(
                row![
                    svg(ICON_BATTERY.clone())
                        .width(16.0)
                        .height(16.0)
                        .class(svg_white(0.90)),
                    text(format!("{suffix}{}%", bat.percent))
                        .size(12.5)
                        .font(medium_font())
                        .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.90))),
                ]
                .spacing(5)
                .align_y(Alignment::Center)
                .into(),
            );
        }

        let pill = container(row(items).spacing(10).align_y(Alignment::Center))
            .padding([6, 14])
            .class(cosmic::style::Container::Custom(Box::new(|_| {
                container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.06, 0.09, 0.16, 0.34))),
                    border: Border {
                        color: Color::from_rgba(1.0, 1.0, 1.0, 0.16),
                        width: 1.0,
                        radius: 999.0.into(),
                    },
                    shadow: Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, 0.20),
                        offset: Vector::new(0.0, 4.0),
                        blur_radius: 14.0,
                    },
                    ..Default::default()
                }
            })));

        container(pill)
            .width(Length::Fill)
            .align_x(Horizontal::Right)
            .padding(Padding {
                top: 16.0,
                right: 22.0,
                bottom: 0.0,
                left: 22.0,
            })
            .into()
    }

    fn view_clock(&self) -> Element<'_, Message> {
        let date = text(&self.clock.date_text)
            .size(23.0)
            .font(medium_font())
            .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.90)));

        // Subtle shadow + crisp bright time for macOS Tahoe floating clock feel
        let time_shadow = container(
            text(&self.clock.time_text)
                .size(92.0)
                .line_height(1.02)
                .font(semibold_font())
                .class(cosmic::theme::Text::Color(Color::from_rgba(0.0, 0.0, 0.0, 0.24))),
        )
        .padding(Padding {
            top: 3.0,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        });

        let time_main = text(&self.clock.time_text)
            .size(92.0)
            .line_height(1.02)
            .font(semibold_font())
            .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.97)));

        let time_stack = stack![time_shadow, time_main];

        column![date, time_stack]
            .spacing(4)
            .align_x(Horizontal::Center)
            .into()
    }

    fn view_login_cluster(&self) -> Element<'_, Message> {
        let user = self.current_user();

        // 1. Circular avatar (face photo or Tahoe gradient initials circle)
        let avatar: Element<'_, Message> = if let Some(handle) = self.avatars.get(&user.username) {
            container(
                image(handle.clone())
                    .width(80)
                    .height(80)
                    .content_fit(ContentFit::Cover),
            )
            .width(84)
            .height(84)
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center)
            .class(cosmic::style::Container::Custom(Box::new(|_| {
                container::Style {
                    background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.14))),
                    border: Border {
                        color: Color::from_rgba(1.0, 1.0, 1.0, 0.34),
                        width: 2.0,
                        radius: 42.0.into(),
                    },
                    shadow: Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, 0.36),
                        offset: Vector::new(0.0, 8.0),
                        blur_radius: 22.0,
                    },
                    ..Default::default()
                }
            })))
            .into()
        } else {
            let grad = gradient::Linear::new(Radians(2.35))
                .add_stop(0.0, Color::from_rgb8(0x38, 0xBD, 0xF8))
                .add_stop(0.55, Color::from_rgb8(0x4F, 0x46, 0xE5))
                .add_stop(1.0, Color::from_rgb8(0x31, 0x2E, 0x81));

            container(
                text(&user.initials)
                    .size(28.0)
                    .font(semibold_font())
                    .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.96))),
            )
            .width(84)
            .height(84)
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| {
                container::Style {
                    background: Some(Background::Gradient(grad.into())),
                    border: Border {
                        color: Color::from_rgba(1.0, 1.0, 1.0, 0.36),
                        width: 2.0,
                        radius: 42.0.into(),
                    },
                    shadow: Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, 0.36),
                        offset: Vector::new(0.0, 8.0),
                        blur_radius: 22.0,
                    },
                    ..Default::default()
                }
            })))
            .into()
        };

        // 2. Display name
        let name_label = text(&user.display_name)
            .size(19.0)
            .font(semibold_font())
            .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.96)));

        let mut col_items: Vec<Element<'_, Message>> = vec![avatar, name_label.into()];

        // 3. Optional user switcher pills (only in Greetd / Demo when >1 human user exists)
        if self.mode != RunMode::Lock && self.users.len() > 1 {
            let mut pills = Vec::with_capacity(self.users.len());
            for (idx, candidate) in self.users.iter().enumerate() {
                let selected = idx == self.selected_user;
                let pill = button::custom(
                    text(&candidate.display_name)
                        .size(12.0)
                        .font(medium_font())
                        .class(cosmic::theme::Text::Color(Color::from_rgba(
                            1.0,
                            1.0,
                            1.0,
                            if selected { 0.98 } else { 0.72 },
                        ))),
                )
                .padding([4, 12])
                .class(glass_pill_button_class(selected))
                .on_press(Message::SelectUser(idx));
                pills.push(pill.into());
            }
            col_items.push(row(pills).spacing(6).align_y(Alignment::Center).into());
        }

        // 4. Frosted Liquid Glass password pill with inline circular submit / spinner
        let has_error = self.error_message.is_some();
        let placeholder = if self.authenticating {
            "Verifying..."
        } else {
            "Enter Password"
        };

        let mut input = widget::TextInput::new(placeholder, &self.password)
            .id(PASSWORD_INPUT_ID.clone())
            .password()
            .width(Length::Fill)
            .size(14.5)
            .padding([8, 12])
            .style(frosted_input_style());

        if !self.authenticating && !self.unlocking {
            input = input
                .on_input(Message::PasswordChanged)
                .on_submit(|_| Message::Submit);
        }

        let submit_control: Element<'_, Message> = if self.authenticating {
            let dots = match self.spinner_phase % 3 {
                0 => "•  ",
                1 => "•• ",
                _ => "•••",
            };
            container(
                text(dots)
                    .size(12.0)
                    .font(semibold_font())
                    .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.92))),
            )
            .width(28)
            .height(28)
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center)
            .into()
        } else {
            let ready = !self.password.is_empty() || self.mode == RunMode::Demo;
            button::custom(
                svg(ICON_ARROW_RIGHT.clone())
                    .width(14.0)
                    .height(14.0)
                    .class(svg_white(if ready { 0.96 } else { 0.55 })),
            )
            .width(28)
            .height(28)
            .padding(6)
            .class(circular_submit_button_class(ready))
            .on_press(Message::Submit)
            .into()
        };

        let password_pill = container(
            row![input, submit_control]
                .spacing(4)
                .align_y(Alignment::Center),
        )
        .width(272)
        .height(40)
        .padding(Padding {
            top: 0.0,
            right: 6.0,
            bottom: 0.0,
            left: 8.0,
        })
        .align_y(Vertical::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| {
            container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.16))),
                border: Border {
                    color: if has_error {
                        Color::from_rgba(0.98, 0.50, 0.50, 0.78)
                    } else {
                        Color::from_rgba(1.0, 1.0, 1.0, 0.30)
                    },
                    width: 1.0,
                    radius: 20.0.into(),
                },
                shadow: Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, 0.28),
                    offset: Vector::new(0.0, 6.0),
                    blur_radius: 18.0,
                },
                ..Default::default()
            }
        })));

        col_items.push(password_pill.into());

        // 5. Fixed-height status / error feedback line (zero layout jitter)
        let feedback: Element<'_, Message> = if let Some(ref err) = self.error_message {
            text(err)
                .size(12.5)
                .font(medium_font())
                .class(cosmic::theme::Text::Color(Color::from_rgb8(0xFC, 0xA5, 0xA5)))
                .into()
        } else if let Some(ref notice) = self.status_notice {
            text(notice)
                .size(12.5)
                .font(medium_font())
                .class(cosmic::theme::Text::Color(Color::from_rgb8(0xBA, 0xE6, 0xFD)))
                .into()
        } else if self.authenticating {
            text("Authenticating...")
                .size(12.5)
                .font(medium_font())
                .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.76)))
                .into()
        } else if self.mode == RunMode::Demo {
            text("Demo mode — type \"demo\" or press Enter")
                .size(12.0)
                .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.62)))
                .into()
        } else {
            text("Press Enter to unlock")
                .size(12.0)
                .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.54)))
                .into()
        };

        col_items.push(
            container(feedback)
                .height(20)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center)
                .into(),
        );

        // 6. Session selector pill (Greetd & Demo only — never shown in --lock mode)
        if self.mode != RunMode::Lock
            && let Some(session) = self.current_session()
        {
            let session_pill = button::custom(
                row![
                    text(session.short_label())
                        .size(12.5)
                        .font(medium_font())
                        .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.90))),
                    svg(ICON_CHEVRON_DOWN.clone())
                        .width(13.0)
                        .height(13.0)
                        .class(svg_white(0.76)),
                ]
                .spacing(6)
                .align_y(Alignment::Center),
            )
            .padding([6, 14])
            .class(glass_pill_button_class(self.session_menu_open))
            .on_press(Message::ToggleSessionMenu);

            col_items.push(session_pill.into());
        }

        column(col_items)
            .spacing(10)
            .align_x(Horizontal::Center)
            .into()
    }

    fn view_session_popover(&self) -> Element<'_, Message> {
        let mut rows: Vec<Element<'_, Message>> = Vec::with_capacity(self.sessions.len() + 1);

        rows.push(
            container(
                text("DESKTOP SESSION")
                    .size(10.5)
                    .font(semibold_font())
                    .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.52))),
            )
            .padding([4, 10])
            .into(),
        );

        for (idx, session) in self.sessions.iter().enumerate() {
            let selected = idx == self.selected_session;
            let check: Element<'_, Message> = if selected {
                svg(ICON_CHECK.clone())
                    .width(13.0)
                    .height(13.0)
                    .class(svg_white(0.96))
                    .into()
            } else {
                widget::Space::new().width(13.0).height(13.0).into()
            };

            let row_content = row![
                check,
                text(&session.name)
                    .size(13.5)
                    .font(if selected { semibold_font() } else { medium_font() })
                    .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.95))),
                widget::Space::new().width(Length::Fill),
                text(session.kind.label())
                    .size(11.0)
                    .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.52))),
            ]
            .spacing(8)
            .align_y(Alignment::Center);

            let item = button::custom(row_content)
                .width(Length::Fill)
                .padding([8, 10])
                .class(popover_row_button_class(selected))
                .on_press(Message::SelectSession(idx));

            rows.push(item.into());
        }

        container(column(rows).spacing(3))
            .width(276)
            .padding(8)
            .class(cosmic::style::Container::Custom(Box::new(|_| {
                container::Style {
                    background: Some(Background::Color(Color::from_rgba(0.08, 0.11, 0.19, 0.90))),
                    border: Border {
                        color: Color::from_rgba(1.0, 1.0, 1.0, 0.22),
                        width: 1.0,
                        radius: 16.0.into(),
                    },
                    shadow: Shadow {
                        color: Color::from_rgba(0.0, 0.0, 0.0, 0.48),
                        offset: Vector::new(0.0, 12.0),
                        blur_radius: 30.0,
                    },
                    ..Default::default()
                }
            })))
            .into()
    }

    fn view_power_bar(&self) -> Element<'_, Message> {
        let sleep_btn = power_circle_button(PowerAction::Sleep, ICON_SLEEP.clone());
        let restart_btn = power_circle_button(PowerAction::Restart, ICON_RESTART.clone());
        let shutdown_btn = power_circle_button(PowerAction::ShutDown, ICON_SHUTDOWN.clone());

        row![sleep_btn, restart_btn, shutdown_btn]
            .spacing(28)
            .align_y(Alignment::Center)
            .into()
    }
}

impl Application for GreeterApp {
    type Executor = executor::Default;
    type Flags = Flags;
    type Message = Message;

    const APP_ID: &'static str = APP_ID;

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, flags: Self::Flags) -> (Self, Task<Self::Message>) {
        let users = match flags.mode {
            RunMode::Lock => vec![users::current_user()],
            RunMode::Greetd | RunMode::Demo => users::discover_users(),
        };
        let avatars = Self::preload_avatars(&users);

        let sessions = if flags.mode == RunMode::Lock {
            Vec::new()
        } else {
            sessions::discover_sessions()
        };

        let selected_session = if let Some(last_id) = sessions::load_last_session() {
            sessions
                .iter()
                .position(|s| s.id == last_id)
                .unwrap_or(0)
        } else {
            0
        };

        let active_surface = if flags.mode == RunMode::Demo {
            core.main_window_id()
        } else {
            None
        };

        let mut app = Self {
            core,
            mode: flags.mode,
            wallpaper_override: flags.wallpaper_override,
            outputs: HashMap::new(),
            surface_to_output: HashMap::new(),
            active_surface,
            session_locked: false,
            unlocking: false,
            users,
            selected_user: 0,
            avatars,
            sessions,
            selected_session,
            session_menu_open: false,
            wallpaper: None,
            password: String::new(),
            authenticating: false,
            spinner_phase: 0,
            error_message: None,
            status_notice: None,
            clock: ClockSnapshot::now(),
            system_status: SystemStatus::read(),
            status_poll_counter: 0,
        };

        app.load_wallpaper_for_current_user();

        let init_task = match flags.mode {
            RunMode::Lock => request_session_lock(),
            RunMode::Demo => widget::text_input::focus(PASSWORD_INPUT_ID.clone()),
            RunMode::Greetd => Task::none(),
        };

        (app, init_task)
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        let mut subs = vec![
            // Low-overhead 1s clock check; only mutates state on minute/date roll or every 30s for battery.
            iced::time::every(Duration::from_secs(1)).map(|_| Message::ClockTick),
            // Global Wayland output / session-lock / pointer-follow / Escape key listener
            event::listen_with(|evt, status, id| match evt {
                Event::PlatformSpecific(PlatformSpecific::Wayland(wl_evt)) => match wl_evt {
                    WaylandEvent::Output(OutputEvent::Created(_), output) => {
                        Some(Message::OutputCreated(output))
                    }
                    WaylandEvent::Output(OutputEvent::Removed, output) => {
                        Some(Message::OutputRemoved(output))
                    }
                    WaylandEvent::SessionLock(SessionLockEvent::Locked) => {
                        Some(Message::SessionLocked)
                    }
                    WaylandEvent::SessionLock(SessionLockEvent::Finished) => {
                        Some(Message::SessionLockFinished)
                    }
                    WaylandEvent::SessionLock(SessionLockEvent::Focused(_, surf_id)) => {
                        Some(Message::SessionLockFocused(surf_id))
                    }
                    WaylandEvent::SessionLock(SessionLockEvent::Unlocked) => {
                        Some(Message::SessionUnlocked)
                    }
                    _ => None,
                },
                Event::Mouse(mouse::Event::CursorEntered | mouse::Event::CursorMoved { .. }) => {
                    Some(Message::PointerOnSurface(id))
                }
                Event::Window(window::Event::Opened { .. }) => Some(Message::SurfaceOpened(id)),
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Named(keyboard::key::Named::Escape),
                    ..
                }) if status == event::Status::Ignored => Some(Message::ClearInput),
                _ => None,
            }),
        ];

        // Only run fast animation timer while authenticating (zero idle GPU work!)
        if self.authenticating {
            subs.push(iced::time::every(Duration::from_millis(240)).map(|_| Message::SpinnerTick));
        }

        Subscription::batch(subs)
    }

    fn update(&mut self, message: Self::Message) -> Task<Self::Message> {
        match message {
            Message::ClockTick => {
                let now = ClockSnapshot::now();
                if now != self.clock {
                    self.clock = now;
                }
                self.status_poll_counter = self.status_poll_counter.wrapping_add(1);
                if self.status_poll_counter.is_multiple_of(30) {
                    self.system_status = SystemStatus::read();
                }
                Task::none()
            }
            Message::SpinnerTick => {
                if self.authenticating {
                    self.spinner_phase = self.spinner_phase.wrapping_add(1);
                }
                Task::none()
            }
            Message::PasswordChanged(val) => {
                self.password = val;
                if self.error_message.is_some() {
                    self.error_message = None;
                }
                Task::none()
            }
            Message::ClearInput => {
                if self.session_menu_open {
                    self.session_menu_open = false;
                } else {
                    self.password.clear();
                    self.error_message = None;
                    self.status_notice = None;
                }
                widget::text_input::focus(PASSWORD_INPUT_ID.clone())
            }
            Message::Submit => self.start_authentication(),
            Message::AuthFinished(result) => {
                self.authenticating = false;
                match result {
                    Ok(()) => {
                        self.password.clear();
                        self.error_message = None;
                        match self.mode {
                            RunMode::Greetd => iced::exit(),
                            RunMode::Lock => {
                                self.unlocking = true;
                                let unlock_task = request_session_unlock();
                                // Safety exit in case the compositor tears down immediately
                                let fallback_exit = Task::perform(
                                    async {
                                        tokio::time::sleep(Duration::from_millis(250)).await;
                                    },
                                    |_| cosmic::Action::App(Message::ForceExit),
                                );
                                Task::batch([unlock_task, fallback_exit])
                            }
                            RunMode::Demo => {
                                self.status_notice =
                                    Some("Authentication succeeded (demo mode)".to_string());
                                widget::text_input::focus(PASSWORD_INPUT_ID.clone())
                            }
                        }
                    }
                    Err(err) => {
                        self.password.clear();
                        self.error_message = Some(err);
                        widget::text_input::focus(PASSWORD_INPUT_ID.clone())
                    }
                }
            }
            Message::SelectUser(idx) => {
                if idx < self.users.len() && idx != self.selected_user {
                    self.selected_user = idx;
                    self.password.clear();
                    self.error_message = None;
                    self.status_notice = None;
                    self.load_wallpaper_for_current_user();
                }
                widget::text_input::focus(PASSWORD_INPUT_ID.clone())
            }
            Message::ToggleSessionMenu => {
                if self.mode != RunMode::Lock {
                    self.session_menu_open = !self.session_menu_open;
                }
                Task::none()
            }
            Message::DismissPopover => {
                self.session_menu_open = false;
                widget::text_input::focus(PASSWORD_INPUT_ID.clone())
            }
            Message::SelectSession(idx) => {
                if idx < self.sessions.len() {
                    self.selected_session = idx;
                    sessions::save_last_session(&self.sessions[idx].id);
                }
                self.session_menu_open = false;
                widget::text_input::focus(PASSWORD_INPUT_ID.clone())
            }
            Message::PowerPressed(action) => {
                if self.mode == RunMode::Demo {
                    self.status_notice = Some(format!("Demo mode: {} requested", action.label()));
                    return Task::none();
                }
                self.status_notice = Some(format!("{}...", action.label()));
                Task::perform(
                    async move {
                        power::execute_power_action(action)
                            .await
                            .map(|()| format!("{} triggered", action.label()))
                    },
                    |res| cosmic::Action::App(Message::PowerFinished(res)),
                )
            }
            Message::PowerFinished(res) => {
                match res {
                    Ok(msg) => self.status_notice = Some(msg),
                    Err(err) => self.error_message = Some(err),
                }
                Task::none()
            }
            Message::PointerOnSurface(id) => self.switch_active_surface(id),
            Message::SurfaceOpened(id) => {
                if self.active_surface == Some(id) || self.mode == RunMode::Demo {
                    if self.mode == RunMode::Demo {
                        self.active_surface = Some(id);
                    }
                    widget::text_input::focus(PASSWORD_INPUT_ID.clone())
                } else {
                    Task::none()
                }
            }
            Message::OutputCreated(output) => {
                if self.mode == RunMode::Demo {
                    return Task::none();
                }
                let oid = output.id();
                self.outputs.entry(oid.clone()).or_insert(MonitorSurface {
                    output,
                    surface_id: None,
                });

                match self.mode {
                    RunMode::Greetd => self.spawn_surface_for_output(&oid),
                    RunMode::Lock if self.session_locked => self.spawn_surface_for_output(&oid),
                    _ => Task::none(),
                }
            }
            Message::OutputRemoved(output) => {
                let oid = output.id();
                let Some(removed) = self.outputs.remove(&oid) else {
                    return Task::none();
                };
                let mut tasks: Vec<Task<Message>> = Vec::new();
                if let Some(surf_id) = removed.surface_id {
                    self.surface_to_output.remove(&surf_id);
                    match self.mode {
                        RunMode::Greetd => tasks.push(destroy_layer_surface(surf_id)),
                        RunMode::Lock => tasks.push(destroy_lock_surface(surf_id)),
                        RunMode::Demo => {}
                    }
                    if self.active_surface == Some(surf_id) {
                        self.active_surface = None;
                        if let Some(&next_id) = self.surface_to_output.keys().next() {
                            tasks.push(self.switch_active_surface(next_id));
                        }
                    }
                }
                Task::batch(tasks)
            }
            Message::SessionLocked => {
                self.session_locked = true;
                let oids: Vec<ObjectId> = self.outputs.keys().cloned().collect();
                let mut tasks = Vec::new();
                for oid in oids {
                    tasks.push(self.spawn_surface_for_output(&oid));
                }
                Task::batch(tasks)
            }
            Message::SessionLockFocused(surf_id) => self.switch_active_surface(surf_id),
            Message::SessionLockFinished | Message::SessionUnlocked | Message::ForceExit => {
                iced::exit()
            }
        }
    }

    fn view(&self) -> Element<'_, Self::Message> {
        self.render_monitor_view(true)
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Self::Message> {
        let is_active = self.mode == RunMode::Demo || self.active_surface == Some(id);
        self.render_monitor_view(is_active)
    }
}

// ---------------------------------------------------------------------------
// Typography & Liquid Glass Styling Helpers
// ---------------------------------------------------------------------------

fn medium_font() -> Font {
    Font {
        weight: Weight::Medium,
        ..Font::DEFAULT
    }
}

fn semibold_font() -> Font {
    Font {
        weight: Weight::Semibold,
        ..Font::DEFAULT
    }
}

fn status_dot<'a>() -> Element<'a, Message> {
    container(widget::Space::new())
        .width(3)
        .height(3)
        .class(cosmic::style::Container::Custom(Box::new(|_| {
            container::Style {
                background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.36))),
                border: Border {
                    radius: 2.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }
        })))
        .into()
}

fn svg_white(alpha: f32) -> cosmic::theme::Svg {
    cosmic::theme::Svg::Custom(std::rc::Rc::new(move |_| svg::Style {
        color: Some(Color::from_rgba(1.0, 1.0, 1.0, alpha)),
    }))
}

fn transparent_btn_style() -> button::Style {
    button::Style {
        background: None,
        ..Default::default()
    }
}

fn glass_pill_button_class(active: bool) -> cosmic::theme::Button {
    cosmic::theme::Button::Custom {
        active: Box::new(move |_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(
                1.0,
                1.0,
                1.0,
                if active { 0.24 } else { 0.14 },
            ))),
            border_radius: 999.0.into(),
            border_width: 1.0,
            border_color: Color::from_rgba(1.0, 1.0, 1.0, if active { 0.38 } else { 0.22 }),
            text_color: Some(Color::WHITE),
            ..Default::default()
        }),
        disabled: Box::new(|_| button::Style::default()),
        hovered: Box::new(|_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.26))),
            border_radius: 999.0.into(),
            border_width: 1.0,
            border_color: Color::from_rgba(1.0, 1.0, 1.0, 0.42),
            text_color: Some(Color::WHITE),
            ..Default::default()
        }),
        pressed: Box::new(|_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.32))),
            border_radius: 999.0.into(),
            border_width: 1.0,
            border_color: Color::from_rgba(1.0, 1.0, 1.0, 0.48),
            text_color: Some(Color::WHITE),
            ..Default::default()
        }),
    }
}

fn circular_submit_button_class(ready: bool) -> cosmic::theme::Button {
    cosmic::theme::Button::Custom {
        active: Box::new(move |_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(
                1.0,
                1.0,
                1.0,
                if ready { 0.24 } else { 0.12 },
            ))),
            border_radius: 14.0.into(),
            border_width: 1.0,
            border_color: Color::from_rgba(1.0, 1.0, 1.0, if ready { 0.36 } else { 0.16 }),
            ..Default::default()
        }),
        disabled: Box::new(|_| button::Style::default()),
        hovered: Box::new(|_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.34))),
            border_radius: 14.0.into(),
            border_width: 1.0,
            border_color: Color::from_rgba(1.0, 1.0, 1.0, 0.50),
            ..Default::default()
        }),
        pressed: Box::new(|_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.42))),
            border_radius: 14.0.into(),
            border_width: 1.0,
            border_color: Color::from_rgba(1.0, 1.0, 1.0, 0.55),
            ..Default::default()
        }),
    }
}

fn popover_row_button_class(selected: bool) -> cosmic::theme::Button {
    cosmic::theme::Button::Custom {
        active: Box::new(move |_, _| button::Style {
            background: if selected {
                Some(Background::Color(Color::from_rgba(0.23, 0.51, 0.96, 0.38)))
            } else {
                None
            },
            border_radius: 10.0.into(),
            text_color: Some(Color::WHITE),
            ..Default::default()
        }),
        disabled: Box::new(|_| button::Style::default()),
        hovered: Box::new(|_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.14))),
            border_radius: 10.0.into(),
            text_color: Some(Color::WHITE),
            ..Default::default()
        }),
        pressed: Box::new(|_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(0.23, 0.51, 0.96, 0.50))),
            border_radius: 10.0.into(),
            text_color: Some(Color::WHITE),
            ..Default::default()
        }),
    }
}

fn power_circle_button<'a>(action: PowerAction, icon: svg::Handle) -> Element<'a, Message> {
    let circle = button::custom(
        container(svg(icon).width(17.0).height(17.0).class(svg_white(0.92)))
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center),
    )
    .width(38)
    .height(38)
    .padding(0)
    .class(cosmic::theme::Button::Custom {
        active: Box::new(|_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.14))),
            border_radius: 19.0.into(),
            border_width: 1.0,
            border_color: Color::from_rgba(1.0, 1.0, 1.0, 0.24),
            ..Default::default()
        }),
        disabled: Box::new(|_| button::Style::default()),
        hovered: Box::new(|_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.26))),
            border_radius: 19.0.into(),
            border_width: 1.0,
            border_color: Color::from_rgba(1.0, 1.0, 1.0, 0.42),
            ..Default::default()
        }),
        pressed: Box::new(|_, _| button::Style {
            background: Some(Background::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.34))),
            border_radius: 19.0.into(),
            border_width: 1.0,
            border_color: Color::from_rgba(1.0, 1.0, 1.0, 0.50),
            ..Default::default()
        }),
    })
    .on_press(Message::PowerPressed(action));

    let caption = text(action.label())
        .size(11.5)
        .font(medium_font())
        .class(cosmic::theme::Text::Color(Color::from_rgba(1.0, 1.0, 1.0, 0.78)));

    column![circle, caption]
        .spacing(6)
        .align_x(Horizontal::Center)
        .into()
}

fn frosted_input_style() -> cosmic::theme::TextInput {
    let base = || cosmic::widget::text_input::Appearance {
        background: Background::Color(Color::TRANSPARENT),
        border_radius: 16.0.into(),
        border_offset: None,
        border_width: 0.0,
        border_color: Color::TRANSPARENT,
        label_color: Color::from_rgba(1.0, 1.0, 1.0, 0.70),
        placeholder_color: Color::from_rgba(1.0, 1.0, 1.0, 0.56),
        selected_text_color: Color::WHITE,
        icon_color: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.80)),
        text_color: Some(Color::from_rgba(1.0, 1.0, 1.0, 0.98)),
        selected_fill: Color::from_rgba(0.23, 0.51, 0.96, 0.55),
    };

    cosmic::theme::TextInput::Custom {
        active: Box::new(move |_| base()),
        error: Box::new(move |_| base()),
        hovered: Box::new(move |_| base()),
        focused: Box::new(move |_| base()),
        disabled: Box::new(move |_| {
            let mut app = base();
            app.text_color = Some(Color::from_rgba(1.0, 1.0, 1.0, 0.50));
            app
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_parses_modes_and_wallpaper_flag() {
        let f = parse_cli_args(["lume-greeter".into()]).unwrap().unwrap();
        assert_eq!(f.mode, RunMode::Greetd);
        assert!(f.wallpaper_override.is_none());

        let f = parse_cli_args([
            "lume-greeter".into(),
            "--lock".into(),
            "--wallpaper".into(),
            "/tmp/bg.png".into(),
        ])
        .unwrap()
        .unwrap();
        assert_eq!(f.mode, RunMode::Lock);
        assert_eq!(f.wallpaper_override, Some(PathBuf::from("/tmp/bg.png")));

        let f = parse_cli_args(["lume-greeter".into(), "--demo".into()])
            .unwrap()
            .unwrap();
        assert_eq!(f.mode, RunMode::Demo);

        assert!(parse_cli_args(["lume-greeter".into(), "--help".into()]).unwrap().is_none());
        assert!(parse_cli_args(["lume-greeter".into(), "--bogus".into()]).is_err());
    }
}
