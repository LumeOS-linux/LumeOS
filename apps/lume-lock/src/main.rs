// SPDX-License-Identifier: GPL-3.0-only
//! `lume-lock`: the LumeOS screen locker.
//!
//! An `ext-session-lock-v1` client on LumeOS's libcosmic, with the look of
//! `lume-greeter`'s lock mode (clock, avatar, password pill, error line) plus
//! a Caps Lock warning. One lock surface per output, including outputs that
//! appear or go away while locked.
//!
//! Fail closed: the compositor keeps the session locked when this process
//! dies without `unlock_and_destroy` (the protocol's rule, kept by
//! lume-comp), and `lume-lock-session` relaunches the locker. This program
//! therefore exits 0 only once the unlock went through (or the compositor
//! ended the lock itself), and non-zero when the lock was refused.
//!
//! PAM runs on a blocking worker thread so the screen keeps drawing during
//! the module's fail delay. Service: `/etc/pam.d/lume-lock`, then the ones
//! listed in [`auth::PAM_SERVICES`] when that file is missing.
//!
//! CLI:
//!   lume-lock [--ready-fd N] [--wallpaper PATH]

// No program may press its buttons by the accessibility bus (B0, 25/12).
const _: () = assert!(!lume_ui::TELLS_ITS_WINDOWS);

#[path = "../../lume-greeter/src/pam.rs"]
#[allow(dead_code)]
mod pam;
#[path = "../../lume-greeter/src/power.rs"]
#[allow(dead_code)]
mod power;
#[path = "../../lume-greeter/src/users.rs"]
#[allow(dead_code)]
mod users;
#[path = "../../lume-greeter/src/wallpaper.rs"]
#[allow(dead_code)]
mod wallpaper;

mod auth;
mod cli;
mod harden;
mod layout;
mod nevoa;
mod ready;
mod style;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use chrono::Local;
use cosmic::app::{Core, Settings, Task};
use cosmic::cctk::sctk::reexports::client::Proxy;
use cosmic::cctk::sctk::reexports::client::backend::ObjectId;
use cosmic::cctk::sctk::reexports::client::protocol::wl_output::WlOutput;
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::event::wayland::{Event as WaylandEvent, OutputEvent, SessionLockEvent};
use cosmic::iced::event::{self, PlatformSpecific};
use cosmic::iced::platform_specific::shell::commands::session_lock::{
    destroy_lock_surface, get_lock_surface, lock as request_session_lock,
    unlock as request_session_unlock,
};
use cosmic::iced::widget::{column, row, stack};
use cosmic::iced::{self, Alignment, ContentFit, Event, Length, Padding, Subscription, keyboard, mouse, touch, window};
use cosmic::widget::{self, container, image, svg, text};
use cosmic::{Application, Element, executor};
use lume_ui::palette::Palette;
use zeroize::{Zeroize, Zeroizing};

use crate::cli::Flags;
use crate::power::SystemStatus;
use crate::style::*;
use crate::users::UserEntry;

const APP_ID: &str = "dev.lumeos.Lock";

/// Process exit code once the event loop ends: 0 = unlocked (or the
/// compositor ended the lock), 1 = the lock was never granted.
static EXIT_CODE: AtomicI32 = AtomicI32::new(1);
/// How long the compositor has to confirm the lock before lume-lock gives
/// up (a compositor without ext-session-lock-v1 never answers).
const LOCK_CONFIRM_MAX: Duration = Duration::from_secs(10);

static PASSWORD_INPUT_ID: LazyLock<widget::Id> = LazyLock::new(widget::Id::unique);

fn main() {
    harden::no_dump();
    let flags = match cli::parse(std::env::args()) {
        Ok(Some(flags)) => flags,
        Ok(None) => {
            cli::print_help();
            return;
        }
        Err(err) => {
            eprintln!("lume-lock: {err}");
            eprintln!("Run `lume-lock --help` for usage.");
            std::process::exit(2);
        }
    };

    // A closed terminal or a stray Ctrl+C must not take the lock screen away
    // (the compositor would stay locked, but on an empty screen).
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGINT, libc::SIG_IGN);
    }

    let settings = Settings::default()
        .antialiasing(false)
        .no_main_window(true)
        .exit_on_close(false)
        .transparent(false);

    if let Err(err) = cosmic::app::run::<LockApp>(settings, flags) {
        eprintln!("lume-lock: {err}");
        std::process::exit(1);
    }
    std::process::exit(EXIT_CODE.load(Ordering::SeqCst));
}

/// Tracked output and its lock surface.
#[derive(Debug, Clone)]
struct MonitorSurface {
    output: WlOutput,
    surface_id: Option<window::Id>,
}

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

/// What the password field holds after a keystroke: wiped when dropped, and
/// never printed (Message is Debug).
#[derive(Clone)]
struct Typed(Zeroizing<String>);

impl std::fmt::Debug for Typed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Typed(..)")
    }
}

/// Clears the password and overwrites its bytes (String::clear keeps them).
fn wipe_password(password: &mut Zeroizing<String>) {
    password.zeroize();
}

#[derive(Debug, Clone)]
enum Message {
    ClockTick,
    SpinnerTick,
    PasswordChanged(Typed),
    /// Pasting (Ctrl+V, Shift+Insert, a drop) into the password: ignored.
    PasteRefused,
    /// No `locked` from the compositor in time (no ext-session-lock-v1).
    LockTimeout,
    Submit,
    AuthFinished(Result<(), String>),
    CapsLock(bool),
    ClearInput,
    /// A button or a finger went down, on any output.
    Pressed,
    SurfaceOpened(window::Id),
    OutputCreated(WlOutput),
    OutputRemoved(WlOutput),
    SessionLocked,
    SessionLockFinished,
    SessionLockFocused(window::Id),
    SessionUnlocked,
    /// The picture, and how light it is behind the clock.
    WallpaperLoaded(Option<(image::Handle, f32)>),
    AvatarLoaded(Option<image::Handle>),
    ForceExit,
    /// The theme and the accent, when they could be read.
    Look(Option<Palette>),
}

struct LockApp {
    core: Core,
    ready_fd: Option<ready::ReadyFd>,

    outputs: HashMap<ObjectId, MonitorSurface>,
    surface_to_output: HashMap<window::Id, ObjectId>,
    active_surface: Option<window::Id>,
    /// `SessionLocked` events seen. libcosmic's iced sends one when the lock
    /// is requested (so lock surfaces are created right away) and one more
    /// when the compositor's `locked` arrives: only the second is the lock.
    lock_events: u8,
    /// The compositor confirmed the lock (`ext_session_lock_v1.locked`).
    locked: bool,
    unlocking: bool,

    user: UserEntry,
    avatar: Option<image::Handle>,
    wallpaper: Option<image::Handle>,
    /// Of the visual `nevoa`, and `None` in today's, which has colours of its own.
    look: Option<Palette>,
    /// One at a time: it may never end.
    reading_look: bool,
    wall_dark: bool,

    password: Zeroizing<String>,
    /// The active keyboard layout ("BR"), when the keymap says.
    layout: Option<String>,
    authenticating: bool,
    spinner_phase: u8,
    error_message: Option<String>,
    caps_lock: bool,
    clock: ClockSnapshot,
    system_status: SystemStatus,
    status_poll_counter: u8,
}

impl LockApp {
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

        let first = self.active_surface.is_none();
        if first {
            self.active_surface = Some(surface_id);
        }
        let task = get_lock_surface(surface_id, output);
        eprintln!("lume-lock: lock surface created ({} outputs covered)", self.surface_to_output.len());
        if first {
            task.chain(widget::text_input::focus(PASSWORD_INPUT_ID.clone()))
        } else {
            task
        }
    }

    fn refresh_layout(&mut self) {
        let (keymap, group) = cosmic::iced::platform_specific::shell::wayland::keyboard_layout::current();
        self.layout = layout::label(&keymap, group);
    }

    /// Moves the password field to the surface the compositor gave the keyboard
    /// to, and only there. Never after the pointer: lume-comp leaves the
    /// keyboard where it was until a click (unless the focus follows the
    /// mouse), so a field that went ahead of it would take no keys.
    fn switch_active_surface(&mut self, target: window::Id) -> Task<Message> {
        if self.active_surface == Some(target) || !self.surface_to_output.contains_key(&target) {
            return Task::none();
        }
        self.active_surface = Some(target);
        widget::text_input::focus(PASSWORD_INPUT_ID.clone())
    }

    fn start_authentication(&mut self) -> Task<Message> {
        // No unlock attempt before the compositor confirmed the lock: an
        // unlock request then would be dropped and leave the screen locked.
        if self.authenticating || self.unlocking || !self.locked || self.password.is_empty() {
            return Task::none();
        }
        let username = self.user.username.clone();
        // Moved to the PAM worker, which wipes it when done; the field is
        // left empty.
        let password = std::mem::take(&mut self.password);
        self.error_message = None;
        self.authenticating = true;
        self.spinner_phase = 0;
        Task::perform(auth::authenticate(username, password), |res| {
            cosmic::Action::App(Message::AuthFinished(res))
        })
    }

    /// Follows the theme, in the visual that has one.
    fn read_look(&mut self) -> Task<Message> {
        if self.look.is_none() || self.reading_look {
            return Task::none();
        }
        self.reading_look = true;
        Task::perform(nevoa::read_look(), |look| cosmic::Action::App(Message::Look(look)))
    }

    fn load_images(&self, wallpaper_override: Option<PathBuf>) -> Task<Message> {
        let home = self.user.home.clone();
        let wall = Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let path = auth::resolve_wallpaper(wallpaper_override.as_deref(), &home)?;
                    let picture = wallpaper::load_wallpaper_image(&path, wallpaper::MAX_WALLPAPER_DIMENSION)?;
                    let light = nevoa::light_behind_clock(picture.width, picture.height, &picture.rgba);
                    Some((picture, light))
                })
                .await
                .ok()
                .flatten()
            },
            |decoded| {
                cosmic::Action::App(Message::WallpaperLoaded(
                    decoded.map(|(d, light)| (image::Handle::from_rgba(d.width, d.height, d.rgba), light)),
                ))
            },
        );
        let avatar_path = self.user.avatar.clone();
        let avatar = Task::perform(
            async move {
                let path = avatar_path?;
                tokio::task::spawn_blocking(move || wallpaper::load_circular_avatar(&path, 176))
                    .await
                    .ok()
                    .flatten()
            },
            |decoded| {
                cosmic::Action::App(Message::AvatarLoaded(
                    decoded.map(|d| image::Handle::from_rgba(d.width, d.height, d.rgba)),
                ))
            },
        );
        Task::batch([wall, avatar])
    }

    /// The screen in the visual `nevoa`.
    fn nevoa_view(&self, look: Palette, is_active: bool) -> Element<'_, Message> {
        let busy = self.authenticating || self.unlocking;
        let said = match &self.error_message {
            Some(why) => nevoa::Said::Wrong(why),
            None if busy => nevoa::Said::Busy,
            None if self.caps_lock => nevoa::Said::CapsLock,
            None => nevoa::Said::Hint("Press Enter to unlock"),
        };
        let screen = nevoa::Screen {
            look,
            wallpaper: self.wallpaper.as_ref(),
            wall_dark: self.wall_dark,
            date: &self.clock.date_text,
            time: &self.clock.time_text,
            status: &self.system_status,
            desktop: None,
            name: &self.user.display_name,
            initials: &self.user.initials,
            picture: self.avatar.as_ref(),
            said,
        };
        if !is_active {
            return nevoa::other_screen(screen);
        }
        let input = self.password_input(busy).size(nevoa::input_text()).padding(0).style(nevoa::input_style(look));
        let field = nevoa::Field {
            input: input.into(),
            layout: self.layout.as_deref(),
            caps_lock: self.caps_lock,
            empty: self.password.is_empty(),
            covered: false,
            phase: self.spinner_phase,
            submit: Message::Submit,
        };
        let foot = widget::Space::new().height(72).into();
        let around = nevoa::Around { people: None, desktop: None, foot };
        let column = nevoa::screen(screen, field, around);
        stack![nevoa::backdrop(screen, true), column].width(Length::Fill).height(Length::Fill).into()
    }

    /// The password field, in either visual, without its looks.
    fn password_input(&self, busy: bool) -> widget::TextInput<'_, Message> {
        let placeholder = if busy { "Verifying…" } else { "Enter Password" };
        let input = widget::TextInput::new(placeholder, self.password.as_str())
            .id(PASSWORD_INPUT_ID.clone())
            .password()
            .width(Length::Fill);
        if busy {
            return input;
        }
        // No paste into the password of a locked session: on_paste
        // takes over Ctrl+V / Shift+Insert / drops, and its message
        // leaves the field as it was.
        input
            .on_input(|v| Message::PasswordChanged(Typed(Zeroizing::new(v))))
            .on_paste(|mut v| {
                v.zeroize();
                Message::PasteRefused
            })
            .on_submit(|_| Message::Submit)
    }

    fn render_monitor_view(&self, is_active: bool) -> Element<'_, Message> {
        if let Some(look) = self.look {
            return self.nevoa_view(look, is_active);
        }
        let backdrop = self.view_backdrop();
        let vignette = vignette(is_active);
        if !is_active {
            // Other outputs: the wallpaper and the clock, no input. The hint
            // is where the active one has "Press Enter to unlock".
            let clock = container(self.view_clock())
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center);
            let hint = container(text("Click to unlock on this display").size(12.0).class(white_text(0.54)))
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Bottom)
                .padding(Padding { top: 0.0, right: 0.0, bottom: 74.0, left: 0.0 });
            return stack![backdrop, vignette, clock, hint].width(Length::Fill).height(Length::Fill).into();
        }

        let main_layout = column![
            self.view_top_status_strip(),
            widget::Space::new().height(Length::FillPortion(2)),
            self.view_clock(),
            widget::Space::new().height(Length::FillPortion(5)),
            self.view_login_cluster(),
            widget::Space::new().height(Length::Fixed(72.0)),
        ]
        .width(Length::Fill)
        .height(Length::Fill)
        .align_x(Horizontal::Center);

        stack![backdrop, vignette, main_layout].width(Length::Fill).height(Length::Fill).into()
    }

    fn view_backdrop(&self) -> Element<'_, Message> {
        match &self.wallpaper {
            Some(handle) => image(handle.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Cover)
                .into(),
            None => aurora_backdrop(),
        }
    }

    fn view_top_status_strip(&self) -> Element<'_, Message> {
        let mut items: Vec<Element<'_, Message>> = vec![
            text(&self.system_status.hostname).size(12.5).font(medium_font()).class(white_text(0.86)).into(),
            status_dot(),
            row![
                svg(ICON_LOCK.clone()).width(12.5).height(12.5).class(svg_white(0.85)),
                text("Locked").size(12.5).font(medium_font()).class(white_text(0.86)),
            ]
            .spacing(5)
            .align_y(Alignment::Center)
            .into(),
            status_dot(),
        ];
        let net_icon = if self.system_status.network_wireless { ICON_WIFI.clone() } else { ICON_ETHERNET.clone() };
        let net_alpha = if self.system_status.network_online { 0.90 } else { 0.38 };
        items.push(svg(net_icon).width(14.5).height(14.5).class(svg_white(net_alpha)).into());
        if let Some(bat) = self.system_status.battery {
            items.push(status_dot());
            let suffix = if bat.charging { "+ " } else { "" };
            items.push(
                row![
                    svg(ICON_BATTERY.clone()).width(16.0).height(16.0).class(svg_white(0.90)),
                    text(format!("{suffix}{}%", bat.percent)).size(12.5).font(medium_font()).class(white_text(0.90)),
                ]
                .spacing(5)
                .align_y(Alignment::Center)
                .into(),
            );
        }
        let pill = container(row(items).spacing(10).align_y(Alignment::Center))
            .padding([6, 14])
            .class(status_pill_class());
        container(pill)
            .width(Length::Fill)
            .align_x(Horizontal::Right)
            .padding(Padding { top: 16.0, right: 22.0, bottom: 0.0, left: 22.0 })
            .into()
    }

    fn view_clock(&self) -> Element<'_, Message> {
        let date = text(&self.clock.date_text).size(23.0).font(display_font_medium()).class(white_text(0.90));
        let time_shadow = container(
            text(&self.clock.time_text)
                .size(92.0)
                .line_height(1.02)
                .font(display_font_semibold())
                .class(cosmic::theme::Text::Color(cosmic::iced::Color::from_rgba(0.0, 0.0, 0.0, 0.24))),
        )
        .padding(Padding { top: 3.0, right: 0.0, bottom: 0.0, left: 0.0 });
        let time_main = text(&self.clock.time_text)
            .size(92.0)
            .line_height(1.02)
            .font(display_font_semibold())
            .class(white_text(0.97));
        column![date, stack![time_shadow, time_main]].spacing(4).align_x(Horizontal::Center).into()
    }

    fn view_login_cluster(&self) -> Element<'_, Message> {
        let avatar: Element<'_, Message> = match &self.avatar {
            Some(handle) => container(image(handle.clone()).width(80).height(80).content_fit(ContentFit::Cover))
                .width(84)
                .height(84)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center)
                .class(avatar_frame_class())
                .into(),
            None => container(text(&self.user.initials).size(28.0).font(semibold_font()).class(white_text(0.96)))
                .width(84)
                .height(84)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center)
                .class(initials_avatar_class())
                .into(),
        };

        let name_label = text(&self.user.display_name).size(19.0).font(semibold_font()).class(white_text(0.96));

        let busy = self.authenticating || self.unlocking;
        let input = self.password_input(busy).size(14.5).padding([8, 12]).style(frosted_input_style());

        let submit_control: Element<'_, Message> = if busy {
            let dots = match self.spinner_phase % 3 {
                0 => "•  ",
                1 => "•• ",
                _ => "•••",
            };
            container(text(dots).size(12.0).font(semibold_font()).class(white_text(0.92)))
                .width(28)
                .height(28)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center)
                .into()
        } else {
            let ready = !self.password.is_empty();
            widget::button::custom(
                svg(ICON_ARROW_RIGHT.clone()).width(14.0).height(14.0).class(svg_white(if ready { 0.96 } else { 0.55 })),
            )
            .width(28)
            .height(28)
            .padding(6)
            .class(circular_submit_button_class(ready))
            .on_press(Message::Submit)
            .into()
        };

        let caps: Element<'_, Message> = if self.caps_lock {
            container(svg(ICON_CAPS.clone()).width(15.0).height(15.0).class(svg_white(0.92)))
                .width(20)
                .height(28)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center)
                .into()
        } else {
            widget::Space::new().width(0).height(0).into()
        };

        let layout_tag: Element<'_, Message> = match &self.layout {
            Some(l) => container(text(l.as_str()).size(11.0).font(semibold_font()).class(white_text(0.7)))
                .height(28)
                .padding([0, 2])
                .align_y(Vertical::Center)
                .into(),
            None => widget::Space::new().width(0).height(0).into(),
        };

        let has_error = self.error_message.is_some();
        let password_pill = container(row![input, layout_tag, caps, submit_control].spacing(4).align_y(Alignment::Center))
            .width(272)
            .height(40)
            .padding(Padding { top: 0.0, right: 6.0, bottom: 0.0, left: 8.0 })
            .align_y(Vertical::Center)
            .class(password_pill_class(has_error));

        // Fixed-height feedback line: no layout jump between states.
        let feedback: Element<'_, Message> = if let Some(err) = &self.error_message {
            text(err).size(12.5).font(medium_font()).class(error_text()).into()
        } else if busy {
            text("Authenticating…").size(12.5).font(medium_font()).class(white_text(0.76)).into()
        } else if self.caps_lock {
            text("Caps Lock is on").size(12.5).font(medium_font()).class(caps_text()).into()
        } else {
            text("Press Enter to unlock").size(12.0).class(white_text(0.54)).into()
        };

        column![
            avatar,
            name_label,
            password_pill,
            container(feedback).height(20).align_x(Horizontal::Center).align_y(Vertical::Center),
        ]
        .spacing(10)
        .align_x(Horizontal::Center)
        .into()
    }

    fn exit_with(&self, code: i32) -> Task<Message> {
        EXIT_CODE.store(code, Ordering::SeqCst);
        iced::exit()
    }
}

impl Application for LockApp {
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
        let user = users::current_user();
        let mut app = Self {
            core,
            ready_fd: flags.ready_fd.map(ready::ReadyFd::new),
            outputs: HashMap::new(),
            surface_to_output: HashMap::new(),
            active_surface: None,
            lock_events: 0,
            locked: false,
            unlocking: false,
            user,
            avatar: None,
            wallpaper: None,
            look: nevoa::on().then(nevoa::first_look),
            reading_look: false,
            wall_dark: true,
            password: Zeroizing::new(String::new()),
            layout: None,
            authenticating: false,
            spinner_phase: 0,
            error_message: None,
            caps_lock: false,
            clock: ClockSnapshot::now(),
            system_status: SystemStatus::read(),
            status_poll_counter: 0,
        };
        // Lock first: images decode on a worker while the lock is taken, so
        // a suspend never waits on a wallpaper decode.
        let images = app.load_images(flags.wallpaper);
        let timeout = Task::perform(tokio::time::sleep(LOCK_CONFIRM_MAX), |_| cosmic::Action::App(Message::LockTimeout));
        let look = app.read_look();
        (app, Task::batch([request_session_lock(), look, images, timeout]))
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        let mut subs = vec![
            iced::time::every(Duration::from_secs(1)).map(|_| Message::ClockTick),
            event::listen_with(|evt, status, id| match evt {
                Event::PlatformSpecific(PlatformSpecific::Wayland(wl_evt)) => match wl_evt {
                    WaylandEvent::Output(OutputEvent::Created(_), output) => Some(Message::OutputCreated(output)),
                    WaylandEvent::Output(OutputEvent::Removed, output) => Some(Message::OutputRemoved(output)),
                    WaylandEvent::SessionLock(SessionLockEvent::Locked) => Some(Message::SessionLocked),
                    WaylandEvent::SessionLock(SessionLockEvent::Finished) => Some(Message::SessionLockFinished),
                    WaylandEvent::SessionLock(SessionLockEvent::Focused(_, surf_id)) => {
                        Some(Message::SessionLockFocused(surf_id))
                    }
                    WaylandEvent::SessionLock(SessionLockEvent::Unlocked) => Some(Message::SessionUnlocked),
                    _ => None,
                },
                Event::Window(window::Event::Opened { .. }) => Some(Message::SurfaceOpened(id)),
                Event::Mouse(mouse::Event::ButtonPressed(_)) | Event::Touch(touch::Event::FingerPressed { .. }) => {
                    Some(Message::Pressed)
                }
                Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => {
                    Some(Message::CapsLock(mods.contains(keyboard::Modifiers::CAPS_LOCK)))
                }
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Named(keyboard::key::Named::Escape),
                    ..
                }) if status == event::Status::Ignored => Some(Message::ClearInput),
                _ => None,
            }),
        ];
        if self.authenticating {
            subs.push(iced::time::every(Duration::from_millis(240)).map(|_| Message::SpinnerTick));
        }
        Subscription::batch(subs)
    }

    fn update(&mut self, message: Self::Message) -> Task<Self::Message> {
        match message {
            Message::ClockTick => {
                let now = ClockSnapshot::now();
                // Once a minute: it may get dark while it is locked.
                let look = if now == self.clock { Task::none() } else { self.read_look() };
                self.clock = now;
                self.refresh_layout();
                self.status_poll_counter = self.status_poll_counter.wrapping_add(1);
                if self.status_poll_counter.is_multiple_of(30) {
                    self.system_status = SystemStatus::read();
                }
                look
            }
            Message::SpinnerTick => {
                self.spinner_phase = self.spinner_phase.wrapping_add(1);
                Task::none()
            }
            Message::PasswordChanged(Typed(val)) => {
                // The old value is wiped as it is dropped.
                self.password = val;
                self.error_message = None;
                Task::none()
            }
            Message::PasteRefused => Task::none(),
            Message::LockTimeout => {
                if self.locked {
                    return Task::none();
                }
                eprintln!("lume-lock: the compositor never confirmed the lock (no ext-session-lock-v1?)");
                self.exit_with(1)
            }
            Message::CapsLock(on) => {
                self.caps_lock = on;
                self.refresh_layout();
                Task::none()
            }
            Message::ClearInput => {
                wipe_password(&mut self.password);
                self.error_message = None;
                widget::text_input::focus(PASSWORD_INPUT_ID.clone())
            }
            // A press beside the field takes its focus away, and what is typed
            // next would be lost: there is nothing else to type into here.
            Message::Pressed => widget::text_input::focus(PASSWORD_INPUT_ID.clone()),
            Message::Submit => self.start_authentication(),
            Message::AuthFinished(Ok(())) => {
                eprintln!("lume-lock: authenticated, unlocking");
                self.authenticating = false;
                self.unlocking = true;
                // The unlock command round-trips before it reports
                // `Unlocked`; the timer only covers a lost event, and by
                // then the unlock request was already flushed.
                let fallback = Task::perform(tokio::time::sleep(Duration::from_millis(1500)), |_| {
                    cosmic::Action::App(Message::ForceExit)
                });
                Task::batch([request_session_unlock(), fallback])
            }
            Message::AuthFinished(Err(err)) => {
                eprintln!("lume-lock: authentication failed: {err}");
                self.authenticating = false;
                wipe_password(&mut self.password);
                self.error_message = Some(err);
                widget::text_input::focus(PASSWORD_INPUT_ID.clone())
            }
            Message::SurfaceOpened(id) => {
                if self.active_surface == Some(id) {
                    widget::text_input::focus(PASSWORD_INPUT_ID.clone())
                } else {
                    Task::none()
                }
            }
            Message::OutputCreated(output) => {
                let oid = output.id();
                self.outputs.entry(oid.clone()).or_insert(MonitorSurface { output, surface_id: None });
                if self.lock_events > 0 { self.spawn_surface_for_output(&oid) } else { Task::none() }
            }
            Message::OutputRemoved(output) => {
                let oid = output.id();
                let Some(removed) = self.outputs.remove(&oid) else {
                    return Task::none();
                };
                let Some(surf_id) = removed.surface_id else {
                    return Task::none();
                };
                self.surface_to_output.remove(&surf_id);
                eprintln!("lume-lock: output gone, lock surface destroyed ({} outputs covered)", self.surface_to_output.len());
                let mut tasks = vec![destroy_lock_surface(surf_id)];
                if self.active_surface == Some(surf_id) {
                    self.active_surface = None;
                    if let Some(&next_id) = self.surface_to_output.keys().next() {
                        tasks.push(self.switch_active_surface(next_id));
                    }
                }
                Task::batch(tasks)
            }
            Message::SessionLocked => {
                self.lock_events = self.lock_events.saturating_add(1);
                if self.lock_events >= 2 && !self.locked {
                    self.locked = true;
                    if let Some(fd) = self.ready_fd.take() {
                        fd.signal();
                    }
                    eprintln!("lume-lock: session locked by the compositor");
                }
                let oids: Vec<ObjectId> = self.outputs.keys().cloned().collect();
                Task::batch(oids.iter().map(|oid| self.spawn_surface_for_output(oid)).collect::<Vec<_>>())
            }
            Message::SessionLockFocused(surf_id) => self.switch_active_surface(surf_id),
            Message::SessionLockFinished => {
                if self.locked {
                    // The compositor ended a lock it had granted.
                    self.exit_with(0)
                } else {
                    eprintln!("lume-lock: the compositor refused the lock (another locker is active?)");
                    self.exit_with(1)
                }
            }
            Message::SessionUnlocked => self.exit_with(0),
            Message::ForceExit => {
                if self.unlocking {
                    self.exit_with(0)
                } else {
                    Task::none()
                }
            }
            Message::WallpaperLoaded(loaded) => {
                if let Some((handle, light)) = loaded {
                    self.wallpaper = Some(handle);
                    self.wall_dark = nevoa::wall_is_dark(Some(light));
                }
                Task::none()
            }
            Message::AvatarLoaded(handle) => {
                self.avatar = handle;
                Task::none()
            }
            Message::Look(look) => {
                self.reading_look = false;
                self.look = look.or(self.look);
                Task::none()
            }
        }
    }

    fn view(&self) -> Element<'_, Self::Message> {
        self.render_monitor_view(true)
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Self::Message> {
        self.render_monitor_view(self.active_surface == Some(id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_the_password_overwrites_its_bytes() {
        let mut pw = Zeroizing::new(String::with_capacity(32));
        pw.push_str("hunter2");
        let at = pw.as_ptr();
        wipe_password(&mut pw);
        assert!(pw.is_empty());
        // Same allocation (capacity kept): the bytes are zero, not just cut off.
        assert!(unsafe { std::slice::from_raw_parts(at, 7) }.iter().all(|&b| b == 0));
    }

    #[test]
    fn typed_password_is_never_printed() {
        let m = Message::PasswordChanged(Typed(Zeroizing::new("hunter2".into())));
        assert!(!format!("{m:?}").contains("hunter2"));
    }
}
