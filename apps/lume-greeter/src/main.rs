// SPDX-License-Identifier: GPL-3.0-only
//! `lume-greeter`: the LumeOS login screen, a greetd client.
//!
//! The sister of `lume-lock` (same clock, photo and password capsule, at the
//! same place and size), plus what only a login has: the session chooser and
//! the power buttons. Two layers per output: the wallpaper and the clock on
//! the background, opaque, and over them a see-through one with the controls,
//! whose capsules are lume-comp's glass (the popups' material, given to any
//! `lume_*_popover` layer). Nothing here blurs by itself.
//!
//! The password is wiped once used, never logged, and only ever sent to a
//! prompt that hides it (`greetd`).
//!
//! CLI:
//!   lume-greeter             the login screen (run by greetd)
//!   lume-greeter --demo      in a window, with a mock authentication
//!   lume-greeter --sync DIR  as the user: publish their wallpaper to DIR

// No program may press its buttons by the accessibility bus (B0, 25/12).
const _: () = assert!(!lume_ui::TELLS_ITS_WINDOWS);

mod ask;
mod assets;
mod greetd;
#[path = "../../lume-lock/src/harden.rs"]
mod harden;
#[path = "../../lume-lock/src/layout.rs"]
mod layout;
mod login;
#[path = "../../lume-lock/src/nevoa.rs"]
mod nevoa;
mod power;
mod sessions;
#[path = "../../lume-lock/src/style.rs"]
#[allow(dead_code)]
mod style;
#[allow(dead_code)]
mod users;
#[allow(dead_code)]
mod wallpaper;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use chrono::Local;
use cosmic::app::{Core, Settings, Task};
use cosmic::cctk::sctk::reexports::client::Proxy;
use cosmic::cctk::sctk::reexports::client::backend::ObjectId;
use cosmic::cctk::sctk::reexports::client::protocol::wl_output::WlOutput;
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::event::wayland::{Event as WaylandEvent, OutputEvent};
use cosmic::iced::event::{self, PlatformSpecific};
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{
    IcedMargin, IcedOutput, SctkLayerSurfaceSettings,
};
use cosmic::iced::platform_specific::shell::commands::blur::blur as set_blur_region;
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface, keep_undrawn_layers,
};
use cosmic::iced::platform_specific::shell::wayland::keyboard_layout;
use cosmic::iced::widget::{column, row, stack};
use cosmic::iced::{
    self, Alignment, Background, Color, ContentFit, Event, Length, Limits, Padding, Rectangle, Size, Subscription,
    keyboard, mouse, touch, window,
};
use cosmic::widget::{self, button, container, image, svg, text};
use cosmic::{Application, Element, executor};
use lume_ui::palette::{Palette, PopupGlass};
use lume_ui::relief::{Relief, relief};
use zeroize::{Zeroize, Zeroizing};

use crate::power::{PowerAction, SystemStatus};
use crate::sessions::SessionEntry;
use crate::style::*;
use crate::users::UserEntry;

const APP_ID: &str = "dev.lumeos.Greeter";
/// No glass: `lume-` is not one of the shell's names for lume-comp.
const BACKDROP_NAMESPACE: &str = "lume-greeter";
/// The popups' material, as every `lume_*_popover`.
const CONTROLS_NAMESPACE: &str = "lume_greeter_popover";
/// The same in the visual `nevoa`, whose sheets are solid: no glass.
const SHEETS_NAMESPACE: &str = "lume-greeter-sheets";

/// The card's opacity and the glass's tone: what the owner chose for the
/// popups (22/12), always on the dark glass, since the text here is white
/// over any wallpaper. `lume-greeter-session` seeds lume-comp with the same.
const GLASS_OPACITY: f32 = 0.55;
const GLASS_TONE: f32 = 1.0;

// Where the controls are, in logical pixels: what `glass_region` asks
// lume-comp to look at has to match what the views draw.
const EDGE: f32 = 28.0;
const LOW: f32 = 26.0;
const DISC: f32 = 38.0;
const DISC_GAP: f32 = 12.0;
const SESSION_W: f32 = 260.0;
const MENU_W: f32 = 260.0;
const MENU_ROW: f32 = 36.0;
const MENU_PAD: f32 = 7.0;
const PILL_W: f32 = 272.0;
const PILL_H: f32 = 40.0;
/// From the bottom edge to the password capsule's: the cluster's margin, the
/// feedback line and the gap between them, as in lume-lock.
const PILL_LOW: f32 = 72.0 + 20.0 + 10.0;
const STATUS_W: f32 = 460.0;

/// Between a successful login and leaving: the controls are gone from the
/// last frame, so what stays on the screen until the desktop is its wallpaper.
const LEAVE: Duration = Duration::from_millis(150);
/// The longest the field waits for the key that answered the question.
const ANSWERING: Duration = Duration::from_secs(2);
/// The first frame is on its way well before this, once the surface is open.
const READY_AFTER: Duration = Duration::from_millis(400);
/// The longest the first surfaces wait for the wallpaper to be decoded.
const WALLPAPER_WAIT: Duration = Duration::from_millis(1200);
/// lume-greeter-session waits for this file and gives up on a greeter that
/// never writes it; "login" in it is the only thing it takes for a success.
const READY_ENV: &str = "LUME_GREETER_READY";
/// Something the session script has to tell the user (the keyboard fallback).
const NOTICE_ENV: &str = "LUME_GREETER_NOTICE";

static PASSWORD_INPUT_ID: LazyLock<widget::Id> = LazyLock::new(widget::Id::unique);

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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RunMode {
    Greetd,
    /// In a window, mock authentication: "demo" logs in.
    Demo,
}

#[derive(Debug, Clone)]
struct Flags {
    mode: RunMode,
    wallpaper: Option<PathBuf>,
}

#[derive(Debug)]
enum Cli {
    Run(Flags),
    Sync(PathBuf),
    Help,
}

fn parse_cli_args<I: IntoIterator<Item = String>>(args: I) -> Result<Cli, String> {
    let mut flags = Flags { mode: RunMode::Greetd, wallpaper: None };
    let mut iter = args.into_iter().skip(1);
    while let Some(arg) = iter.next() {
        let mut path = |what: &str| iter.next().map(PathBuf::from).ok_or_else(|| format!("missing path after {what}"));
        match arg.as_str() {
            "--greetd" => flags.mode = RunMode::Greetd,
            "--demo" | "-d" => flags.mode = RunMode::Demo,
            "--wallpaper" | "-w" => flags.wallpaper = Some(path("--wallpaper")?),
            "--sync" => return Ok(Cli::Sync(path("--sync")?)),
            "--help" | "-h" => return Ok(Cli::Help),
            "--lock" | "-l" => return Err("the lock screen is lume-lock now".to_string()),
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(Cli::Run(flags))
}

fn main() -> cosmic::iced::Result {
    harden::no_dump();
    let flags = match parse_cli_args(std::env::args()) {
        Ok(Cli::Run(flags)) => flags,
        Ok(Cli::Sync(dir)) => {
            if let Err(err) = assets::sync(&dir) {
                eprintln!("lume-greeter: {err}");
                std::process::exit(1);
            }
            return Ok(());
        }
        Ok(Cli::Help) => {
            println!(
                "lume-greeter - the LumeOS login screen (greetd)\n\n\
                 USAGE:\n  lume-greeter [OPTIONS]\n\n\
                 OPTIONS:\n  \
                 --greetd                Talk to greetd over $GREETD_SOCK (default)\n  \
                 --demo, -d              In a window, with a mock login (password \"demo\")\n  \
                 --wallpaper, -w <PATH>  Background image\n  \
                 --sync <DIR>            As the user: publish the desktop wallpaper to DIR\n  \
                 --help, -h              Show this help text"
            );
            return Ok(());
        }
        Err(err) => {
            eprintln!("lume-greeter: {err}");
            std::process::exit(2);
        }
    };

    let base = Settings::default().antialiasing(false);
    let settings = match flags.mode {
        RunMode::Demo => base.no_main_window(false).exit_on_close(true).transparent(false).size(Size::new(1280.0, 800.0)),
        RunMode::Greetd => base.no_main_window(true).exit_on_close(false).transparent(true),
    };
    // There is nothing else on the screen to go back to.
    keep_undrawn_layers();
    cosmic::app::run::<GreeterApp>(settings, flags)
}

/// An output, its backdrop and, where the keyboard is, the controls over it.
#[derive(Debug, Clone)]
struct Monitor {
    output: WlOutput,
    backdrop: window::Id,
    controls: Option<window::Id>,
    /// Of `controls`, once it is on the screen.
    size: Option<Size>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ClockSnapshot {
    time_text: String,
    date_text: String,
}

impl ClockSnapshot {
    fn now() -> Self {
        let now = Local::now();
        Self { time_text: now.format("%H:%M").to_string(), date_text: now.format("%A, %B %-d").to_string() }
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

#[derive(Debug, Clone)]
enum Message {
    ClockTick,
    SpinnerTick,
    PasswordChanged(Typed),
    /// Pasting (Ctrl+V, Shift+Insert, a drop) into the password: ignored.
    PasteRefused,
    Submit,
    AuthFinished(Result<(), String>),
    CapsLock(bool),
    SelectUser(usize),
    ToggleSessionMenu,
    CloseSessionMenu,
    SelectSession(usize),
    PowerHover(Option<PowerAction>),
    PowerPressed(PowerAction),
    PowerFinished(Result<(), String>),
    /// Who has something open, before a restart or a shutdown.
    SignedIn(PowerAction, Result<Vec<String>, String>),
    /// A key of the question, when it is up.
    AskKey(ask::Key),
    AskAnswer(bool),
    /// That key is up again, or was down for long enough.
    AskOver,
    /// The theme and the accent, when they could be read.
    Look(Option<Palette>),
    PointerOnSurface(window::Id),
    /// A button or a finger went down, on any output.
    Pressed,
    SurfaceSized(window::Id, Size),
    OutputCreated(WlOutput),
    OutputRemoved(WlOutput),
    /// The picture, and how light it is behind the clock.
    WallpaperLoaded(usize, Option<(image::Handle, f32)>),
    AvatarLoaded(usize, Option<image::Handle>),
    Ready,
    WallpaperLate,
    ClearInput,
    Leave,
}

struct GreeterApp {
    core: Core,
    mode: RunMode,
    wallpaper_override: Option<PathBuf>,

    monitors: HashMap<ObjectId, Monitor>,
    /// Outputs seen before the wallpaper was ready: their surfaces wait for it
    /// ([`WALLPAPER_WAIT`] at most), so that the first thing shown is it.
    waiting: Option<Vec<WlOutput>>,
    /// The output with the controls and the keyboard.
    active: Option<ObjectId>,
    /// The controls the active ones take over from, until those are there.
    old_controls: Option<window::Id>,
    /// Where the pointer went on to while the controls were still moving.
    wanted: Option<ObjectId>,

    users: Vec<UserEntry>,
    selected_user: usize,
    avatar: Option<image::Handle>,
    wallpaper: Option<image::Handle>,
    /// Of the visual `nevoa`, and `None` in today's, which has colours of its own.
    look: Option<Palette>,
    wall_dark: bool,
    sessions: Vec<SessionEntry>,
    selected_session: usize,
    session_menu_open: bool,

    glass: PopupGlass,
    password: Zeroizing<String>,
    layout: Option<String>,
    caps_lock: bool,
    authenticating: bool,
    /// Logged in: the controls are gone, the greeter is about to be.
    leaving: bool,
    ready: bool,
    spinner_phase: u8,
    error_message: Option<String>,
    /// Why the computer did not sleep, restart or shut down: nothing to do
    /// with the password, whose field stays as it is.
    prevented: Option<String>,
    /// How often in a row this account's password was refused.
    refused: u32,
    notice: Option<String>,
    power_hover: Option<PowerAction>,
    /// The question before a restart or a shutdown, over everything.
    ask: Option<ask::Ask>,
    /// The key that answered it is still down: its repeats are no password.
    answering: bool,
    clock: ClockSnapshot,
    system_status: SystemStatus,
    status_poll_counter: u8,
}

/// From the second refusal in a row on, the other way in stands next to it: the keyboard may not type
/// what is on its keys. A locked account is refused there too, its message stays as it is.
fn with_way_out(err: String, refused: u32) -> String {
    if err == greetd::INCORRECT && refused >= 2 {
        format!("{err}. Text login: Ctrl+Alt+F3")
    } else {
        err
    }
}

fn tell_script(state: &str) {
    if let Some(path) = std::env::var_os(READY_ENV)
        && let Err(err) = std::fs::write(&path, format!("{state}\n"))
    {
        eprintln!("lume-greeter: cannot write {}: {err}", path.to_string_lossy());
    }
}

fn focus_password() -> Task<Message> {
    widget::text_input::focus(PASSWORD_INPUT_ID.clone())
}

fn layer(id: window::Id, output: &WlOutput, layer: Layer, namespace: &str, keyboard: KeyboardInteractivity) -> Task<Message> {
    get_layer_surface(SctkLayerSurfaceSettings {
        id,
        layer,
        keyboard_interactivity: keyboard,
        input_zone: None,
        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
        output: IcedOutput::Output(output.clone()),
        namespace: namespace.to_string(),
        margin: IcedMargin::default(),
        exclusive_zone: -1,
        size: None,
        size_limits: Limits::NONE,
    })
}

fn power(action: PowerAction) -> Task<Message> {
    Task::perform(power::execute_power_action(action), |res| cosmic::Action::App(Message::PowerFinished(res)))
}

impl GreeterApp {
    fn current_user(&self) -> &UserEntry {
        &self.users[self.selected_user.min(self.users.len().saturating_sub(1))]
    }

    fn load_images(&self) -> Task<Message> {
        let who = self.selected_user;
        let user = self.current_user().clone();
        let cli = self.wallpaper_override.clone();
        let name = user.username.clone();
        let wall = Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let path = assets::wallpaper_for(cli.as_deref(), &name)?;
                    let picture = wallpaper::load_wallpaper_image(&path, wallpaper::MAX_WALLPAPER_DIMENSION)?;
                    let light = nevoa::light_behind_clock(picture.width, picture.height, &picture.rgba);
                    Some((picture, light))
                })
                .await
                .ok()
                .flatten()
            },
            move |img| {
                let loaded = img.map(|(d, light)| (image::Handle::from_rgba(d.width, d.height, d.rgba), light));
                cosmic::Action::App(Message::WallpaperLoaded(who, loaded))
            },
        );
        let avatar = Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    let path = assets::avatar_for(&user)?;
                    wallpaper::load_circular_avatar(&path, 176)
                })
                .await
                .ok()
                .flatten()
            },
            move |img| {
                let handle = img.map(|d| image::Handle::from_rgba(d.width, d.height, d.rgba));
                cosmic::Action::App(Message::AvatarLoaded(who, handle))
            },
        );
        Task::batch([wall, avatar])
    }

    fn monitor_of(&self, id: window::Id) -> Option<(&ObjectId, &Monitor)> {
        self.monitors.iter().find(|(_, m)| m.controls == Some(id) || m.backdrop == id)
    }

    fn add_output(&mut self, output: WlOutput) -> Task<Message> {
        let oid = output.id();
        if self.monitors.contains_key(&oid) {
            return Task::none();
        }
        let backdrop = window::Id::unique();
        let under = layer(backdrop, &output, Layer::Background, BACKDROP_NAMESPACE, KeyboardInteractivity::None);
        self.monitors.insert(oid.clone(), Monitor { output, backdrop, controls: None, size: None });
        if self.active.is_none() { Task::batch([under, self.activate(oid)]) } else { under }
    }

    /// Shows the outputs that were waiting for the wallpaper.
    fn show_waiting(&mut self) -> Task<Message> {
        let outputs = self.waiting.take().unwrap_or_default();
        Task::batch(outputs.into_iter().map(|o| self.add_output(o)).collect::<Vec<_>>())
    }

    fn remove_output(&mut self, output: &WlOutput) -> Task<Message> {
        let oid = output.id();
        if let Some(waiting) = &mut self.waiting {
            waiting.retain(|o| o.id() != oid);
        }
        let Some(gone) = self.monitors.remove(&oid) else {
            return Task::none();
        };
        let mut tasks = vec![destroy_layer_surface(gone.backdrop)];
        tasks.extend(gone.controls.map(destroy_layer_surface));
        if self.active.as_ref() == Some(&oid) {
            self.active = None;
            // Gone before it took over: the old ones would block the next move.
            tasks.extend(self.old_controls.take().map(destroy_layer_surface));
            if let Some(next) = self.monitors.keys().next().cloned() {
                tasks.push(self.activate(next));
            }
        }
        Task::batch(tasks)
    }

    /// Moves the controls and the keyboard to an output.
    ///
    /// By a new layer that is born with the keyboard, the old one leaving once
    /// it is on the screen: handing the keyboard from one layer to the other
    /// (Exclusive to None, None to Exclusive) leaves nobody with it when
    /// lume-comp sees the first half before the second.
    fn activate(&mut self, oid: ObjectId) -> Task<Message> {
        if self.active.as_ref() == Some(&oid) || self.leaving {
            self.wanted = None;
            return Task::none();
        }
        // One move at a time: the last one asked for follows it.
        if self.old_controls.is_some() {
            self.wanted = Some(oid);
            return Task::none();
        }
        let Some(target) = self.monitors.get_mut(&oid) else {
            return Task::none();
        };
        let id = window::Id::unique();
        target.controls = Some(id);
        target.size = None;
        let namespace = if self.look.is_some() { SHEETS_NAMESPACE } else { CONTROLS_NAMESPACE };
        let show = layer(id, &target.output, Layer::Overlay, namespace, KeyboardInteractivity::Exclusive);
        let before = self.active.replace(oid);
        if let Some(m) = before.and_then(|o| self.monitors.get_mut(&o)) {
            self.old_controls = m.controls.take();
            m.size = None;
        }
        show
    }

    fn session_menu_height(&self) -> f32 {
        self.sessions.len() as f32 * MENU_ROW + 2.0 * MENU_PAD
    }

    /// Where lume-comp puts glass: around the capsules, and nowhere else (not
    /// under the name nor the photo). It takes the shape of what is drawn.
    fn glass_region(&self, size: Size) -> Vec<Rectangle> {
        if self.leaving {
            return Vec::new();
        }
        let rect = |x: f32, y: f32, width: f32, height: f32| Rectangle { x, y, width, height };
        let low = size.height - LOW - DISC;
        let power_w = 3.0 * DISC + 2.0 * DISC_GAP;
        let mut out = vec![
            rect(size.width - 22.0 - STATUS_W, 14.0, STATUS_W + 4.0, 36.0),
            rect((size.width - PILL_W) / 2.0 - 1.0, size.height - PILL_LOW - PILL_H - 1.0, PILL_W + 2.0, PILL_H + 2.0),
            rect(EDGE - 1.0, low - 1.0, SESSION_W + 2.0, DISC + 2.0),
            rect(size.width - EDGE - power_w - 1.0, low - 1.0, power_w + 2.0, DISC + 2.0),
        ];
        if self.session_menu_open {
            let h = self.session_menu_height();
            out.push(rect(EDGE - 1.0, low - 10.0 - h - 1.0, MENU_W + 2.0, h + 2.0));
        }
        out
    }

    /// Tells lume-comp where the glass is.
    fn sync_glass(&self) -> Task<Message> {
        if self.look.is_some() {
            return Task::none();
        }
        let Some(m) = self.active.as_ref().and_then(|o| self.monitors.get(o)) else {
            return Task::none();
        };
        match (m.controls, m.size) {
            (Some(id), Some(size)) => set_blur_region(id, Some(self.glass_region(size))).discard(),
            _ => Task::none(),
        }
    }

    fn refresh_layout(&mut self) {
        let (keymap, group) = keyboard_layout::current();
        self.layout = layout::label(&keymap, group).map(|name| assets::layout_label(&name));
    }

    fn start_authentication(&mut self) -> Task<Message> {
        // An empty password is no attempt: it would only count against the
        // account (pam_faillock).
        if self.authenticating || self.leaving || self.ask.is_some() || self.answering || self.password.is_empty() {
            return Task::none();
        }
        self.error_message = None;
        self.prevented = None;
        self.session_menu_open = false;
        let glass = self.sync_glass();
        let username = self.current_user().username.clone();
        if self.mode == RunMode::Demo {
            let ok = self.password.as_str() == "demo";
            self.password.zeroize();
            self.authenticating = true;
            return Task::perform(tokio::time::sleep(Duration::from_millis(600)), move |()| {
                let res = if ok { Ok(()) } else { Err(greetd::INCORRECT.to_string()) };
                cosmic::Action::App(Message::AuthFinished(res))
            });
        }
        let Some(session) = self.sessions.get(self.selected_session) else {
            self.error_message = Some("No desktop session is installed".to_string());
            return Task::none();
        };
        let Some(sock) = greetd::socket_path_from_env() else {
            self.error_message = Some("Not started by greetd".to_string());
            return Task::none();
        };
        let cmd = session.launch_cmd(Path::new(sessions::LOGIN_WRAPPER));
        let env = session.session_env();
        sessions::save_last_session(&session.id);
        // Moved to the conversation, which wipes it; the field is left empty.
        let password = std::mem::take(&mut self.password);
        self.authenticating = true;
        self.spinner_phase = 0;
        let auth = Task::perform(
            async move { greetd::authenticate_and_start(&sock, username, password, cmd, env).await },
            |res| cosmic::Action::App(Message::AuthFinished(res)),
        );
        Task::batch([glass, auth])
    }

    // ---- views ----

    fn view_backdrop(&self, active: bool) -> Element<'_, Message> {
        if let Some(look) = self.look {
            return login::backdrop(self, look, active);
        }
        let wall: Element<'_, Message> = match &self.wallpaper {
            Some(handle) => image(handle.clone())
                .width(Length::Fill)
                .height(Length::Fill)
                .content_fit(ContentFit::Cover)
                .into(),
            None => aurora_backdrop(),
        };
        if self.leaving {
            return wall;
        }
        // The clock where lume-lock has it: over the cluster on the active
        // output, in the middle on the others.
        let clock: Element<'_, Message> = if active {
            column![
                widget::Space::new().height(Length::Fixed(46.0)),
                widget::Space::new().height(Length::FillPortion(2)),
                self.view_clock(),
                widget::Space::new().height(Length::FillPortion(5)),
                widget::Space::new().height(Length::Fixed(CLUSTER_H + 72.0)),
            ]
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Horizontal::Center)
            .into()
        } else {
            container(self.view_clock())
                .width(Length::Fill)
                .height(Length::Fill)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center)
                .into()
        };
        stack![wall, vignette(active), clock].width(Length::Fill).height(Length::Fill).into()
    }

    fn view_clock(&self) -> Element<'_, Message> {
        let time = |color: Color| {
            text(&self.clock.time_text)
                .size(92.0)
                .line_height(1.02)
                .font(display_font_semibold())
                .class(cosmic::theme::Text::Color(color))
        };
        let shadow = container(time(Color::from_rgba(0.0, 0.0, 0.0, 0.24))).padding(Padding { top: 3.0, ..Padding::ZERO });
        column![
            text(&self.clock.date_text).size(23.0).font(display_font_medium()).class(white_text(0.90)),
            stack![shadow, time(Color::from_rgba(1.0, 1.0, 1.0, 0.97))],
        ]
        .spacing(4)
        .align_x(Horizontal::Center)
        .into()
    }

    fn view_controls(&self) -> Element<'_, Message> {
        if self.leaving {
            return widget::Space::new().width(Length::Fill).height(Length::Fill).into();
        }
        if let Some(look) = self.look {
            return login::controls(self, look);
        }
        let mut layers: Vec<Element<'_, Message>> = vec![
            placed(self.view_status(), Horizontal::Right, Vertical::Top, Padding { top: 16.0, right: 22.0, ..Padding::ZERO }),
            placed(self.view_cluster(), Horizontal::Center, Vertical::Bottom, Padding { bottom: 72.0, ..Padding::ZERO }),
            placed(self.view_power(), Horizontal::Right, Vertical::Bottom, Padding { bottom: LOW, right: EDGE, ..Padding::ZERO }),
        ];
        if self.session_menu_open {
            // A press anywhere else closes the menu.
            layers.push(
                widget::mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill))
                    .on_press(Message::CloseSessionMenu)
                    .into(),
            );
            layers.push(placed(
                self.view_session_menu(),
                Horizontal::Left,
                Vertical::Bottom,
                Padding { bottom: LOW + DISC + 10.0, left: EDGE, ..Padding::ZERO },
            ));
        }
        layers.push(placed(self.view_session(), Horizontal::Left, Vertical::Bottom, Padding { bottom: LOW, left: EDGE, ..Padding::ZERO }));
        stack(layers).width(Length::Fill).height(Length::Fill).into()
    }

    /// A capsule on the glass: the popups' card, its line of light, no shadow
    /// of its own (lume-comp would take it for a part of the card).
    fn capsule(&self) -> Relief {
        let mut r = self.glass.bubble.filled([self.glass.card; 3]);
        r.shadows = [iced::Shadow::default(); 2];
        r
    }

    fn view_status(&self) -> Element<'_, Message> {
        let label = |s: String| text(s).size(12.5).font(medium_font()).class(white_text(0.90));
        let mut items: Vec<Element<'_, Message>> = Vec::new();
        if self.mode == RunMode::Demo {
            items.push(label("Demo".to_string()).into());
            items.push(status_dot());
        }
        items.push(label(self.system_status.hostname.clone()).into());
        if let Some(layout) = &self.layout {
            items.push(status_dot());
            items.push(label(layout.clone()).into());
        }
        items.push(status_dot());
        let net = if self.system_status.network_wireless { ICON_WIFI.clone() } else { ICON_ETHERNET.clone() };
        let alpha = if self.system_status.network_online { 0.90 } else { 0.38 };
        items.push(svg(net).width(14.5).height(14.5).class(svg_white(alpha)).into());
        if let Some(bat) = self.system_status.battery {
            items.push(status_dot());
            items.push(svg(ICON_BATTERY.clone()).width(16.0).height(16.0).class(svg_white(0.90)).into());
            items.push(label(format!("{}{}%", if bat.charging { "+ " } else { "" }, bat.percent)).into());
        }
        let pill = container(row(items).spacing(10).align_y(Alignment::Center))
            .height(30)
            .max_width(STATUS_W)
            .padding([0, 14])
            .align_y(Vertical::Center);
        relief(pill, self.capsule(), 15.0).into()
    }

    fn view_cluster(&self) -> Element<'_, Message> {
        let user = self.current_user();
        let avatar: Element<'_, Message> = match &self.avatar {
            Some(h) => round(image(h.clone()).width(80).height(80).content_fit(ContentFit::Cover).into(), avatar_frame_class()),
            None => round(
                text(&user.initials).size(28.0).font(semibold_font()).class(white_text(0.96)).into(),
                initials_avatar_class(),
            ),
        };
        let name: Element<'_, Message> = if self.users.len() > 1 {
            // Several accounts: their names, the chosen one bright.
            let names = self.users.iter().enumerate().map(|(i, u)| {
                let on = i == self.selected_user;
                button::custom(
                    text(&u.display_name)
                        .size(if on { 19.0 } else { 15.0 })
                        .font(semibold_font())
                        .class(white_text(if on { 0.96 } else { 0.62 })),
                )
                .padding([0, 8])
                .class(cosmic::theme::Button::Transparent)
                .on_press(Message::SelectUser(i))
                .into()
            });
            row(names.collect::<Vec<Element<'_, Message>>>()).spacing(6).align_y(Alignment::Center).into()
        } else {
            text(&user.display_name).size(19.0).font(semibold_font()).class(white_text(0.96)).into()
        };
        column![
            avatar,
            container(name).height(25).align_y(Vertical::Center),
            self.view_password(),
            container(self.view_feedback()).height(20).align_y(Vertical::Center),
        ]
        .spacing(10)
        .align_x(Horizontal::Center)
        .into()
    }

    /// The password field, in either visual, without its looks.
    fn password_input(&self) -> widget::TextInput<'_, Message> {
        // Nothing is typed into it while something is asked over it.
        let busy = self.authenticating || self.ask.is_some() || self.answering;
        let input = widget::TextInput::new(if self.authenticating { "Verifying…" } else { "Enter Password" }, self.password.as_str())
            .id(PASSWORD_INPUT_ID.clone())
            .password()
            .width(Length::Fill);
        if busy {
            return input;
        }
        input
            .on_input(|v| Message::PasswordChanged(Typed(Zeroizing::new(v))))
            .on_paste(|mut v| {
                v.zeroize();
                Message::PasteRefused
            })
            .on_submit(|_| Message::Submit)
    }

    fn view_password(&self) -> Element<'_, Message> {
        let busy = self.authenticating;
        let input = self.password_input().size(14.5).padding([8, 12]).style(frosted_input_style());
        let mut items: Vec<Element<'_, Message>> = vec![input.into()];
        if let Some(l) = &self.layout {
            items.push(text(l.as_str()).size(11.0).font(semibold_font()).class(white_text(0.75)).into());
        }
        if self.caps_lock {
            items.push(svg(ICON_CAPS.clone()).width(15.0).height(15.0).class(svg_white(0.92)).into());
        }
        items.push(if busy {
            let dots = ["•  ", "•• ", "•••"][usize::from(self.spinner_phase % 3)];
            container(text(dots).size(12.0).font(semibold_font()).class(white_text(0.92)))
                .width(28)
                .height(28)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center)
                .into()
        } else {
            let ready = !self.password.is_empty();
            button::custom(
                svg(ICON_ARROW_RIGHT.clone()).width(14.0).height(14.0).class(svg_white(if ready { 0.96 } else { 0.55 })),
            )
            .width(28)
            .height(28)
            .padding(6)
            .class(circular_submit_button_class(ready))
            .on_press(Message::Submit)
            .into()
        });
        let pill = container(row(items).spacing(6).align_y(Alignment::Center))
            .width(PILL_W)
            .height(PILL_H)
            .padding(Padding { top: 0.0, right: 6.0, bottom: 0.0, left: 8.0 })
            .align_y(Vertical::Center);
        let mut plate = self.capsule();
        if self.error_message.is_some() {
            plate.ring = Color::from_rgba(0.98, 0.50, 0.50, 0.85);
            plate.lens = None;
        }
        relief(pill, plate, PILL_H / 2.0).into()
    }

    fn view_feedback(&self) -> Element<'_, Message> {
        let line = |s: &str, class| text(s.to_string()).size(12.5).font(medium_font()).class(class).into();
        if let Some(err) = &self.error_message {
            line(err, error_text())
        } else if self.authenticating {
            line("Authenticating…", white_text(0.76))
        } else if let Some(why) = &self.prevented {
            line(why, caps_text())
        } else if self.caps_lock {
            line("Caps Lock is on", caps_text())
        } else if let Some(notice) = &self.notice {
            line(notice, caps_text())
        } else {
            line("Press Enter to log in", white_text(0.70))
        }
    }

    fn view_session(&self) -> Element<'_, Message> {
        let name = self.sessions.get(self.selected_session).map_or("No session", |s| s.menu_label());
        let pill = container(
            row![
                text(name).size(12.5).font(medium_font()).class(white_text(0.92)).wrapping(iced::widget::text::Wrapping::None),
                svg(ICON_CHEVRON_DOWN.clone()).width(12.0).height(12.0).class(svg_white(0.76)),
            ]
            .spacing(7)
            .align_y(Alignment::Center),
        )
        .height(DISC)
        .max_width(SESSION_W)
        .padding([0, 16])
        .align_y(Vertical::Center)
        .clip(true);
        let plate = relief(pill, self.capsule(), DISC / 2.0);
        button::custom(plate)
            .padding(0)
            .class(veil_button(&self.glass, DISC / 2.0))
            .on_press(Message::ToggleSessionMenu)
            .into()
    }

    fn view_session_menu(&self) -> Element<'_, Message> {
        let rows = self.sessions.iter().enumerate().map(|(i, s)| {
            let check = svg(ICON_CHECK.clone()).width(13.0).height(13.0);
            let check = check.class(svg_white(if i == self.selected_session { 0.96 } else { 0.0 }));
            button::custom(
                row![
                    check,
                    text(s.menu_label()).size(13.5).font(medium_font()).class(white_text(0.94)).wrapping(iced::widget::text::Wrapping::None),
                ]
                .spacing(9)
                .height(Length::Fill)
                .align_y(Alignment::Center),
            )
            .width(Length::Fill)
            .height(MENU_ROW)
            .padding([0, 10])
            .class(veil_button(&self.glass, 10.0))
            .on_press(Message::SelectSession(i))
            .into()
        });
        let menu = container(column(rows.collect::<Vec<Element<'_, Message>>>())).width(MENU_W).padding(MENU_PAD);
        relief(menu, self.capsule(), 16.0).into()
    }

    fn view_power(&self) -> Element<'_, Message> {
        let disc = |action: PowerAction, icon: &svg::Handle| -> Element<'_, Message> {
            let face = container(svg(icon.clone()).width(17.0).height(17.0).class(svg_white(0.92)))
                .width(DISC)
                .height(DISC)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center);
            let button = button::custom(relief(face, self.capsule(), DISC / 2.0))
                .padding(0)
                .class(veil_button(&self.glass, DISC / 2.0))
                .on_press(Message::PowerPressed(action));
            widget::mouse_area(button)
                .on_enter(Message::PowerHover(Some(action)))
                .on_exit(Message::PowerHover(None))
                .into()
        };
        let caption = self.power_hover.map_or("", PowerAction::label);
        column![
            text(caption).size(11.5).font(medium_font()).class(white_text(0.86)),
            row![
                disc(PowerAction::Sleep, &ICON_SLEEP),
                disc(PowerAction::Restart, &ICON_RESTART),
                disc(PowerAction::ShutDown, &ICON_SHUTDOWN),
            ]
            .spacing(DISC_GAP),
        ]
        .spacing(8)
        .align_x(Horizontal::Right)
        .into()
    }
}

/// The photo, the name, the capsule, the feedback line and the gaps.
const CLUSTER_H: f32 = 84.0 + 10.0 + 25.0 + 10.0 + PILL_H + 10.0 + 20.0;

/// `content` in a corner (or the middle of an edge) of the whole layer.
fn placed(content: Element<'_, Message>, x: Horizontal, y: Vertical, pad: Padding) -> Element<'_, Message> {
    container(content).width(Length::Fill).height(Length::Fill).align_x(x).align_y(y).padding(pad).into()
}

fn round<'a>(content: Element<'a, Message>, class: cosmic::style::Container<'a>) -> Element<'a, Message> {
    container(content)
        .width(84)
        .height(84)
        .align_x(Horizontal::Center)
        .align_y(Vertical::Center)
        .class(class)
        .into()
}

/// A button that is only the popups' veil under the pointer.
fn veil_button(glass: &PopupGlass, radius: f32) -> cosmic::theme::Button {
    let look = move |veil: Option<Color>| button::Style {
        // Over the content: the plate under it is opaque to a background.
        overlay: veil.map(Background::Color),
        border_radius: radius.into(),
        ..Default::default()
    };
    let (hover, pressed) = (glass.hover, glass.pressed);
    cosmic::theme::Button::Custom {
        active: Box::new(move |_, _| look(None)),
        disabled: Box::new(move |_| look(None)),
        hovered: Box::new(move |_, _| look(Some(hover))),
        pressed: Box::new(move |_, _| look(Some(pressed))),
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
        let mut users = users::discover_users();
        for user in &mut users {
            assets::tidy_name(user);
        }
        let sessions = sessions::discover_sessions();
        let last = sessions::load_last_session();
        let selected_session = last.and_then(|id| sessions.iter().position(|s| s.id == id)).unwrap_or(0);
        let ended = if flags.mode == RunMode::Greetd { sessions::settle_login() } else { None };
        let ended = ended.filter(|name| users.iter().any(|u| u.username == *name));
        let who = sessions::load_last_user();
        let selected_user = who.and_then(|name| users.iter().position(|u| u.username == name)).unwrap_or(0);
        let app = Self {
            core,
            mode: flags.mode,
            wallpaper_override: flags.wallpaper,
            monitors: HashMap::new(),
            waiting: Some(Vec::new()),
            active: None,
            old_controls: None,
            wanted: None,
            users,
            selected_user,
            avatar: None,
            wallpaper: None,
            look: nevoa::on().then(nevoa::first_look),
            wall_dark: true,
            sessions,
            selected_session,
            session_menu_open: false,
            glass: PopupGlass::new(GLASS_OPACITY, GLASS_TONE).topbar(),
            password: Zeroizing::new(String::new()),
            layout: None,
            caps_lock: false,
            authenticating: false,
            leaving: false,
            ready: false,
            spinner_phase: 0,
            error_message: None,
            prevented: None,
            refused: 0,
            notice: (std::env::var(NOTICE_ENV).ok().filter(|s| !s.trim().is_empty()))
                .or(ended.map(|name| format!("The desktop of {name} closed as soon as it opened"))),
            power_hover: None,
            ask: None,
            answering: false,
            clock: ClockSnapshot::now(),
            system_status: SystemStatus::read(),
            status_poll_counter: 0,
        };
        let images = app.load_images();
        let look = if app.look.is_some() {
            Task::perform(nevoa::read_look(), |look| cosmic::Action::App(Message::Look(look)))
        } else {
            Task::none()
        };
        let focus = if app.mode == RunMode::Demo { focus_password() } else { Task::none() };
        let late = Task::perform(tokio::time::sleep(WALLPAPER_WAIT), |()| cosmic::Action::App(Message::WallpaperLate));
        (app, Task::batch([images, look, focus, late]))
    }

    fn style(&self) -> Option<iced::theme::Style> {
        // The controls' layer is see-through; the backdrop's draws its own.
        Some(iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: Color::WHITE,
            icon_color: Color::WHITE,
        })
    }

    fn subscription(&self) -> Subscription<Self::Message> {
        let mut subs = vec![
            iced::time::every(Duration::from_secs(1)).map(|_| Message::ClockTick),
            event::listen_with(|evt, status, id| match evt {
                Event::PlatformSpecific(PlatformSpecific::Wayland(WaylandEvent::Output(e, output))) => match e {
                    OutputEvent::Created(_) => Some(Message::OutputCreated(output)),
                    OutputEvent::Removed => Some(Message::OutputRemoved(output)),
                    _ => None,
                },
                Event::Mouse(mouse::Event::CursorEntered | mouse::Event::CursorMoved { .. }) => {
                    Some(Message::PointerOnSurface(id))
                }
                Event::Mouse(mouse::Event::ButtonPressed(_)) | Event::Touch(touch::Event::FingerPressed { .. }) => {
                    Some(Message::Pressed)
                }
                Event::Window(window::Event::Opened { size, .. } | window::Event::Resized(size)) => {
                    Some(Message::SurfaceSized(id, size))
                }
                Event::Keyboard(keyboard::Event::ModifiersChanged(mods)) => {
                    Some(Message::CapsLock(mods.contains(keyboard::Modifiers::CAPS_LOCK)))
                }
                // Whoever took it: the password field lets go of the keyboard on Esc.
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: keyboard::Key::Named(keyboard::key::Named::Escape), ..
                }) => Some(Message::ClearInput),
                Event::Keyboard(keyboard::Event::KeyReleased { key, .. }) => {
                    ask::key(&key).filter(|k| *k == ask::Key::Press).map(|_| Message::AskOver)
                }
                // Left by the field and the buttons: only the question listens. Not to a key still held
                // from before: it would answer at once.
                Event::Keyboard(keyboard::Event::KeyPressed { key, repeat: false, .. }) if status == event::Status::Ignored => {
                    ask::key(&key).map(Message::AskKey)
                }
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
                if now != self.clock {
                    self.clock = now;
                }
                self.refresh_layout();
                self.status_poll_counter = self.status_poll_counter.wrapping_add(1);
                if self.status_poll_counter.is_multiple_of(30) {
                    self.system_status = SystemStatus::read();
                }
            }
            Message::SpinnerTick => self.spinner_phase = self.spinner_phase.wrapping_add(1),
            Message::PasswordChanged(Typed(val)) => {
                if val.len() <= greetd::MAX_PASSWORD_BYTES {
                    // The old value is wiped as it is dropped.
                    self.password = val;
                    self.error_message = None;
                    self.prevented = None;
                }
            }
            Message::PasteRefused => {}
            Message::CapsLock(on) => {
                self.caps_lock = on;
                self.refresh_layout();
            }
            Message::ClearInput => {
                if self.ask.is_some() {
                    return self.update(Message::AskAnswer(false));
                }
                if self.session_menu_open {
                    return self.update(Message::CloseSessionMenu);
                }
                self.password.zeroize();
                self.error_message = None;
                self.prevented = None;
                return focus_password();
            }
            Message::Submit => return self.start_authentication(),
            Message::AuthFinished(Ok(())) => {
                self.authenticating = false;
                if self.mode == RunMode::Demo {
                    self.notice = Some("Demo: logged in".to_string());
                    return focus_password();
                }
                // greetd starts the session once this process is gone.
                self.leaving = true;
                tell_script("login");
                sessions::save_login(&self.current_user().username);
                let bye = Task::perform(tokio::time::sleep(LEAVE), |()| cosmic::Action::App(Message::Leave));
                return Task::batch([self.sync_glass(), bye]);
            }
            Message::AuthFinished(Err(err)) => {
                self.authenticating = false;
                self.password.zeroize();
                if err == greetd::INCORRECT {
                    self.refused += 1;
                }
                self.error_message = Some(with_way_out(err, self.refused));
                return focus_password();
            }
            Message::Leave => return iced::exit(),
            Message::SelectUser(i) => {
                if i < self.users.len() && i != self.selected_user && !self.authenticating {
                    self.selected_user = i;
                    self.password.zeroize();
                    self.error_message = None;
                    self.prevented = None;
                    self.refused = 0;
                    self.avatar = None;
                    return Task::batch([self.load_images(), focus_password()]);
                }
            }
            Message::ToggleSessionMenu => {
                self.session_menu_open = !self.session_menu_open && !self.authenticating;
                return Task::batch([self.sync_glass(), focus_password()]);
            }
            Message::CloseSessionMenu => {
                self.session_menu_open = false;
                return Task::batch([self.sync_glass(), focus_password()]);
            }
            Message::SelectSession(i) => {
                if i < self.sessions.len() {
                    self.selected_session = i;
                }
                return self.update(Message::CloseSessionMenu);
            }
            Message::PowerHover(action) => self.power_hover = action,
            Message::PowerPressed(action) => {
                self.prevented = None;
                if self.mode == RunMode::Demo {
                    self.notice = Some(format!("Demo: {}", action.label()));
                } else if self.authenticating || self.ask.is_some() {
                    // Not now.
                } else if action == PowerAction::Sleep {
                    return power(action);
                } else {
                    return Task::perform(power::signed_in(), move |who| {
                        cosmic::Action::App(Message::SignedIn(action, who))
                    });
                }
            }
            // Somebody logged in meanwhile: it was asked for before that.
            Message::SignedIn(..) if self.authenticating || self.leaving || self.ask.is_some() => {}
            Message::SignedIn(action, Ok(who)) if who.is_empty() => return power(action),
            Message::SignedIn(action, who) => {
                if let Err(err) = &who {
                    eprintln!("lume-greeter: cannot tell who is signed in: {err}");
                }
                self.session_menu_open = false;
                self.ask = Some(ask::Ask::new(action, who.unwrap_or_default(), &self.users));
                // The keys are the question's: no button keeps the focus of
                // its own, or Enter would press that one instead. The field,
                // which gets it, takes nothing now.
                self.core.set_keyboard_nav(false);
                return Task::batch([self.sync_glass(), focus_password()]);
            }
            Message::AskKey(key) => {
                if let Some(yes) = self.ask.as_mut().and_then(|ask| ask.pressed(key)) {
                    self.answering = true;
                    // Whatever becomes of the key, the field comes back.
                    let over = Task::perform(tokio::time::sleep(ANSWERING), |()| cosmic::Action::App(Message::AskOver));
                    return Task::batch([self.update(Message::AskAnswer(yes)), over]);
                }
            }
            Message::AskOver => {
                if std::mem::take(&mut self.answering) {
                    return focus_password();
                }
            }
            Message::AskAnswer(yes) => {
                let asked = self.ask.take();
                self.core.set_keyboard_nav(true);
                let act = asked.filter(|_| yes).map_or_else(Task::none, |ask| power(ask.action));
                return Task::batch([act, focus_password()]);
            }
            Message::Look(look) => self.look = look.or(self.look),
            Message::PowerFinished(res) => {
                if let Err(err) = res {
                    self.error_message = None;
                    self.prevented = Some(err);
                }
            }
            Message::PointerOnSurface(id) => {
                if let Some(oid) = self.monitor_of(id).map(|(oid, _)| oid.clone()) {
                    return self.activate(oid);
                }
            }
            Message::SurfaceSized(id, size) => {
                let Some(oid) = self.monitor_of(id).filter(|(_, m)| m.controls == Some(id)).map(|(oid, _)| oid.clone()) else {
                    return Task::none();
                };
                if let Some(m) = self.monitors.get_mut(&oid) {
                    m.size = Some(size);
                }
                let mut tasks = vec![self.sync_glass(), focus_password()];
                tasks.extend(self.old_controls.take().map(destroy_layer_surface));
                tasks.extend(self.wanted.take().map(|oid| self.activate(oid)));
                if !self.ready {
                    self.ready = true;
                    tasks.push(Task::perform(tokio::time::sleep(READY_AFTER), |()| cosmic::Action::App(Message::Ready)));
                }
                return Task::batch(tasks);
            }
            // A press beside the field takes its focus away, and what is typed
            // next would be lost: there is nothing else to type into here.
            Message::Pressed => return focus_password(),
            Message::Ready if !self.leaving => tell_script("ready"),
            Message::Ready => {}
            Message::OutputCreated(output) if self.mode == RunMode::Greetd => match &mut self.waiting {
                Some(waiting) => waiting.push(output),
                None => return self.add_output(output),
            },
            Message::OutputCreated(_) => {}
            Message::OutputRemoved(output) => return self.remove_output(&output),
            Message::WallpaperLoaded(who, loaded) => {
                if let Some((handle, light)) = loaded.filter(|_| who == self.selected_user) {
                    self.wallpaper = Some(handle);
                    self.wall_dark = nevoa::wall_is_dark(Some(light));
                }
                return self.show_waiting();
            }
            Message::WallpaperLate => return self.show_waiting(),
            Message::AvatarLoaded(who, handle) => {
                if who == self.selected_user {
                    self.avatar = handle;
                }
            }
        }
        Task::none()
    }

    fn view(&self) -> Element<'_, Self::Message> {
        stack![self.view_backdrop(true), self.view_controls()].into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Self::Message> {
        let Some((oid, monitor)) = self.monitor_of(id) else {
            return if self.mode == RunMode::Demo { self.view() } else { widget::Space::new().into() };
        };
        let active = self.active.as_ref() == Some(oid);
        if monitor.backdrop == id {
            self.view_backdrop(active)
        } else if active && monitor.controls == Some(id) {
            match &self.ask {
                Some(ask) => stack![self.view_controls(), ask.view(self.look.unwrap_or_else(nevoa::first_look))].into(),
                None => self.view_controls(),
            }
        } else {
            widget::Space::new().width(Length::Fill).height(Length::Fill).into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli(args: &[&str]) -> Result<Cli, String> {
        parse_cli_args(std::iter::once("lume-greeter").chain(args.iter().copied()).map(String::from))
    }

    #[test]
    fn cli_parses_modes() {
        assert!(matches!(cli(&[]), Ok(Cli::Run(Flags { mode: RunMode::Greetd, wallpaper: None }))));
        assert!(matches!(cli(&["--demo", "-w", "/x.png"]), Ok(Cli::Run(Flags { mode: RunMode::Demo, wallpaper: Some(_) }))));
        assert!(matches!(cli(&["--sync", "/d"]), Ok(Cli::Sync(_))));
        assert!(matches!(cli(&["--help"]), Ok(Cli::Help)));
        for bad in [&["--bogus"][..], &["--sync"], &["--lock"]] {
            assert!(cli(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_second_refusal_shows_the_other_way_in() {
        let wrong = || greetd::INCORRECT.to_string();
        assert_eq!(with_way_out(wrong(), 1), greetd::INCORRECT);
        assert_eq!(with_way_out(wrong(), 2), "Incorrect password. Text login: Ctrl+Alt+F3");
        let locked = "Too many attempts. Try again in 9 minutes".to_string();
        assert_eq!(with_way_out(locked.clone(), 3), locked);
    }

    #[test]
    fn typed_password_is_never_printed() {
        let m = Message::PasswordChanged(Typed(Zeroizing::new("hunter2".into())));
        assert!(!format!("{m:?}").contains("hunter2"));
    }
}
