// SPDX-License-Identifier: GPL-3.0-only

//! `lume-polkit-agent`: LumeOS's polkit authentication agent, the system's
//! password prompt on the popups' glass.
//!
//! - It registers with polkitd for this login session before it shows
//!   anything, and exits with status 1 when it cannot (the session then
//!   starts polkit-gnome instead: never no agent at all). Once registered it
//!   writes its pid to `$XDG_RUNTIME_DIR/lume-polkit-agent.ready`.
//! - The password goes only to polkit's own helper (`helper`), over its stdin
//!   or socket; it is wiped after use and never logged.
//! - While a dialog is up, a transparent layer on every output takes the
//!   clicks and the dialog has the keyboard to itself (layer-shell, Overlay,
//!   exclusive keyboard).
//! - Idle: no surface, no timer.

mod agent;
mod dialog;
mod helper;
mod manager;
mod request;
mod secret;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::cctk::wayland_client::protocol::wl_output::WlOutput;
use cosmic::iced::core::event::PlatformSpecific;
use cosmic::iced::core::event::wayland::{Event as WlEvent, OutputEvent};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::platform_specific::runtime::wayland::layer_surface::{
    IcedMargin, IcedOutput, SctkLayerSurfaceSettings,
};
use cosmic::iced::platform_specific::shell::commands::layer_surface::{
    Anchor, KeyboardInteractivity, Layer, destroy_layer_surface, get_layer_surface,
};
use cosmic::iced::platform_specific::shell::commands::motion::{
    self, Curve, Look as SurfaceLook, Motion,
};
use cosmic::iced::{Color, Event, Limits, Subscription, Vector, event, window};
use cosmic::{Application, Element, executor};
use lume_ui::palette::Palette;
use tokio::sync::mpsc;

use crate::dialog::{Dialog, Msg, Note, PASSWORD_ID};
use crate::manager::{FromUi, Manager, Timeouts, ToUi};

/// lume-comp gives `_popover` layers the popups' glass and tone (F70).
const NAMESPACE: &str = "lume_polkit_popover";
/// The click catcher: `_scrim` layers get no glass.
const SCRIM_NAMESPACE: &str = "lume_polkit_scrim";
/// The dissolve in and out.
const FADE: Duration = Duration::from_millis(140);

const GONE: SurfaceLook = SurfaceLook::new().opacity(0.0);
const SHOWN: SurfaceLook = SurfaceLook::new().opacity(1.0);

/// What the manager says, for the dialog's subscription.
static INBOX: Mutex<Option<mpsc::UnboundedReceiver<ToUi>>> = Mutex::new(None);

#[derive(Debug, Clone)]
enum Message {
    Manager(ToUi),
    ManagerGone,
    Dialog(Msg),
    Escape,
    Theme(Box<Palette>),
    Tone(lume_wm::ToneNews),
    Output { output: WlOutput, alive: bool },
    Frame,
    FadedOut(window::Id),
}

struct App {
    core: Core,
    to_manager: mpsc::UnboundedSender<FromUi>,
    palette: Palette,
    outputs: Vec<WlOutput>,
    dialog: Option<Dialog>,
    dialog_id: Option<window::Id>,
    scrims: Vec<window::Id>,
    /// The shake drawn by the app, when lume-comp cannot move the surface.
    shake_from: Option<Instant>,
}

impl App {
    fn look(&self) -> Palette {
        lume_ui::tone::look_for(NAMESPACE, &self.palette).unwrap_or(self.palette)
    }

    fn send(&self, m: FromUi) {
        let _ = self.to_manager.send(m);
    }

    fn focus() -> Task<Message> {
        cosmic::widget::text_input::focus(PASSWORD_ID.clone())
    }

    /// The scrims (first, so they are under it) and the dialog.
    fn open(&mut self) -> Task<Message> {
        let mut tasks: Vec<Task<Message>> = Vec::new();
        tasks.extend(self.close_surfaces(false));
        let big = Limits::NONE
            .min_width(1.0)
            .min_height(1.0)
            .max_width(16384.0)
            .max_height(16384.0);
        let outputs: Vec<IcedOutput> = if self.outputs.is_empty() {
            vec![IcedOutput::Active]
        } else {
            self.outputs
                .iter()
                .cloned()
                .map(IcedOutput::Output)
                .collect()
        };
        for output in outputs {
            let id = window::Id::unique();
            self.scrims.push(id);
            tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
                id,
                layer: Layer::Overlay,
                keyboard_interactivity: KeyboardInteractivity::None,
                anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
                output,
                namespace: SCRIM_NAMESPACE.to_string(),
                margin: IcedMargin::default(),
                size: Some((None, None)),
                exclusive_zone: -1,
                size_limits: big,
                ..Default::default()
            }));
        }
        let id = window::Id::unique();
        self.dialog_id = Some(id);
        let (w, h) = dialog::SURFACE;
        tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            anchor: Anchor::empty(),
            output: IcedOutput::Active,
            namespace: NAMESPACE.to_string(),
            margin: IcedMargin::default(),
            size: Some((Some(w), Some(h))),
            exclusive_zone: 0,
            size_limits: Limits::NONE
                .min_width(1.0)
                .min_height(1.0)
                .max_width(w as f32)
                .max_height(h as f32),
            ..Default::default()
        }));
        if motion::is_supported() {
            tasks.push(
                motion::surface_motion(
                    id,
                    Motion::to(SHOWN)
                        .from(GONE)
                        .over(FADE, Curve::Linear)
                        .with_frame(),
                )
                .discard(),
            );
        }
        tasks.push(Self::focus());
        tasks
            .into_iter()
            .reduce(Task::chain)
            .unwrap_or_else(Task::none)
    }

    /// Takes the surfaces away: the dialog dissolves when `fade`.
    fn close_surfaces(&mut self, fade: bool) -> Vec<Task<Message>> {
        let mut tasks: Vec<Task<Message>> =
            self.scrims.drain(..).map(destroy_layer_surface).collect();
        if let Some(id) = self.dialog_id.take() {
            if fade && motion::is_supported() {
                tasks.push(
                    motion::surface_motion(id, Motion::to(GONE).over(FADE, Curve::Linear))
                        .discard(),
                );
                // Whether or not the motion reports back, it goes after the fade.
                tasks.push(cosmic::task::future(async move {
                    tokio::time::sleep(FADE + Duration::from_millis(20)).await;
                    Message::FadedOut(id)
                }));
            } else {
                tasks.push(destroy_layer_surface(id));
            }
        }
        self.shake_from = None;
        tasks
    }

    /// The refused password's shake: lume-comp moves the surface (no redraw
    /// here), or the app moves the card inside it.
    fn shake(&mut self) -> Task<Message> {
        log::info!(
            "shake ({})",
            if motion::is_supported() {
                "moved by lume-comp"
            } else {
                "drawn here"
            }
        );
        match self.dialog_id {
            Some(id) if motion::is_supported() => {
                let mut chain: Option<cosmic::iced::Task<()>> = None;
                for (x, ms) in dialog::SHAKE {
                    let step = Motion::to(SurfaceLook::new().offset(Vector::new(x, 0.0)))
                        .over(Duration::from_millis(ms), Curve::InOutQuad);
                    let m = motion::surface_motion(id, step);
                    chain = Some(match chain {
                        None => m,
                        Some(c) => c.then(move |()| motion::surface_motion(id, step)),
                    });
                }
                chain.map(|c| c.discard()).unwrap_or_else(Task::none)
            }
            Some(_) => {
                self.shake_from = Some(Instant::now());
                Task::none()
            }
            None => Task::none(),
        }
    }

    fn on_manager(&mut self, m: ToUi) -> Task<Message> {
        if let ToUi::Show {
            serial,
            shown,
            picked,
        } = m
        {
            self.dialog = Some(Dialog::new(serial, shown, picked));
            return self.open();
        }
        let serial = match &m {
            ToUi::Prompt { serial, .. }
            | ToUi::Busy { serial }
            | ToUi::Refused { serial, .. }
            | ToUi::Note { serial, .. }
            | ToUi::Unavailable { serial }
            | ToUi::Close { serial }
            | ToUi::Show { serial, .. } => *serial,
        };
        let Some(d) = self.dialog.as_mut().filter(|d| d.serial == serial) else {
            return Task::none();
        };
        match m {
            ToUi::Prompt { text, echo, .. } => {
                d.ask(&text, echo);
                Self::focus()
            }
            ToUi::Busy { .. } => {
                d.busy = true;
                Task::none()
            }
            ToUi::Refused { note, .. } => {
                d.busy = false;
                d.password.wipe();
                d.note = Some(Note::Refused(note));
                self.shake().chain(Self::focus())
            }
            ToUi::Note { text, error, .. } => {
                if !matches!(d.note, Some(Note::Refused(_))) || error {
                    d.note = Some(Note::Pam { text, error });
                }
                Task::none()
            }
            ToUi::Unavailable { .. } => {
                d.busy = false;
                d.note = Some(Note::Unavailable);
                Task::none()
            }
            ToUi::Close { .. } => {
                self.dialog = None;
                Task::batch(self.close_surfaces(true))
            }
            ToUi::Show { .. } => Task::none(),
        }
    }

    fn on_dialog(&mut self, m: Msg) -> Task<Message> {
        let Some(d) = self.dialog.as_mut() else {
            return Task::none();
        };
        let serial = d.serial;
        match m {
            Msg::Typed(s) => {
                if !d.busy {
                    d.password = s;
                    if matches!(d.note, Some(Note::Refused(_))) {
                        d.note = None;
                    }
                }
            }
            Msg::Submit => {
                if !d.busy && !d.password.is_empty() {
                    // The field keeps its bullets while the helper checks (wiped
                    // on a refusal, and with the dialog).
                    let answer = d.password.clone();
                    d.busy = true;
                    self.send(FromUi::Submit { serial, answer });
                }
            }
            Msg::Cancel => self.send(FromUi::Cancel { serial }),
            Msg::ToggleDetails => d.details_open = !d.details_open,
            Msg::ToggleUsers => d.users_open = !d.users_open,
            Msg::Pick(i) => {
                if i < d.shown.identities.len() && !d.busy {
                    d.picked = i;
                    d.users_open = false;
                    d.password.wipe();
                    d.note = None;
                    self.send(FromUi::Pick {
                        serial,
                        identity: i,
                    });
                    return Self::focus();
                }
            }
        }
        Task::none()
    }
}

#[derive(Clone)]
struct Flags {
    to_manager: mpsc::UnboundedSender<FromUi>,
}

impl Application for App {
    type Executor = executor::Default;
    type Flags = Flags;
    type Message = Message;

    const APP_ID: &'static str = "org.lumeos.PolkitAgent";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(core: Core, flags: Flags) -> (Self, Task<Message>) {
        let app = App {
            core,
            to_manager: flags.to_manager,
            palette: lume_ui::theme::current(),
            outputs: Vec::new(),
            dialog: None,
            dialog_id: None,
            scrims: Vec::new(),
            shake_from: None,
        };
        (app, Task::none())
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            Subscription::run(inbox_stream),
            Subscription::run(tone_stream),
            lume_ui::theme::subscription().map(|p| Message::Theme(Box::new(p))),
            event::listen_with(|ev, _, _| match ev {
                Event::PlatformSpecific(PlatformSpecific::Wayland(WlEvent::Output(e, output))) => {
                    match e {
                        OutputEvent::Created(_) | OutputEvent::InfoUpdate(_) => {
                            Some(Message::Output {
                                output,
                                alive: true,
                            })
                        }
                        OutputEvent::Removed => Some(Message::Output {
                            output,
                            alive: false,
                        }),
                    }
                }
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key: Key::Named(Named::Escape),
                    ..
                }) => Some(Message::Escape),
                _ => None,
            }),
        ];
        if self.dialog.is_some() && (self.shake_from.is_some() || lume_ui::tone::turning()) {
            subs.push(window::frames().map(|_| Message::Frame));
        }
        Subscription::batch(subs)
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Manager(m) => self.on_manager(m),
            Message::ManagerGone => {
                log::error!("the request manager stopped");
                std::process::exit(1);
            }
            Message::Dialog(m) => self.on_dialog(m),
            Message::Escape => {
                if let Some(d) = self.dialog.as_mut() {
                    if d.users_open {
                        d.users_open = false;
                    } else {
                        let serial = d.serial;
                        self.send(FromUi::Cancel { serial });
                    }
                }
                Task::none()
            }
            Message::Theme(p) => {
                self.palette = *p;
                Task::none()
            }
            Message::Tone(lume_wm::ToneNews::Tone(t)) => {
                lume_ui::tone::set(&t.namespace, t.dark, Duration::from_millis(t.fade_ms));
                Task::none()
            }
            Message::Tone(lume_wm::ToneNews::Material(has)) => {
                lume_ui::tone::forget_all();
                lume_ui::tone::confirm(has);
                self.palette = lume_ui::theme::current();
                Task::none()
            }
            Message::Output { output, alive } => {
                self.outputs.retain(|o| o != &output);
                if alive {
                    self.outputs.push(output);
                }
                Task::none()
            }
            Message::Frame => {
                if self
                    .shake_from
                    .is_some_and(|t| dialog::shake_at(t.elapsed().as_millis() as u64).is_none())
                {
                    self.shake_from = None;
                }
                Task::none()
            }
            Message::FadedOut(id) => destroy_layer_surface(id),
        }
    }

    fn view(&self) -> Element<'_, Message> {
        cosmic::iced::widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        match &self.dialog {
            Some(d) if self.dialog_id == Some(id) => {
                let dx = self
                    .shake_from
                    .and_then(|t| dialog::shake_at(t.elapsed().as_millis() as u64))
                    .unwrap_or(0.0);
                d.view(&self.look(), dx).map(Message::Dialog)
            }
            // A scrim, or a dialog on its way out: nothing drawn, clicks taken.
            _ => cosmic::iced::widget::Space::new().into(),
        }
    }

    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        let look = self.look();
        Some(cosmic::iced::theme::Style {
            background_color: Color::TRANSPARENT,
            text_color: look.fg,
            icon_color: look.fg,
        })
    }

    fn system_theme_update(
        &mut self,
        _keys: &[&'static str],
        _new: &cosmic::cosmic_theme::Theme,
    ) -> Task<Message> {
        Task::none()
    }
}

fn inbox_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(16, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let rx = INBOX
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let Some(mut rx) = rx else {
            return std::future::pending().await;
        };
        while let Some(m) = rx.recv().await {
            if out.send(Message::Manager(m)).await.is_err() {
                return;
            }
        }
        let _ = out.send(Message::ManagerGone).await;
    })
}

fn tone_stream() -> impl cosmic::iced::futures::Stream<Item = Message> {
    cosmic::iced::stream::channel(16, async |mut out| {
        use cosmic::iced::futures::SinkExt;
        let mut news = lume_wm::lume_comp::subscribe_popup_tones();
        while let Some(n) = news.recv().await {
            if out.send(Message::Tone(n)).await.is_err() {
                return;
            }
        }
    })
}

fn ready_path() -> Option<std::path::PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR")
        .map(|d| std::path::PathBuf::from(d).join("lume-polkit-agent.ready"))
}

fn main() -> cosmic::iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("lume-polkit-agent {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("lume-polkit-agent: {e}");
            std::process::exit(1);
        }
    };
    let (bus_tx, bus_rx) = mpsc::unbounded_channel();
    let (ui_tx, ui_rx) = mpsc::unbounded_channel();
    let (to_ui, inbox) = mpsc::unbounded_channel();
    let me = unsafe { libc::getuid() };

    // On the bus and registered first: without it there is no point in a UI,
    // and the session must know (status 1) to start polkit-gnome instead.
    let setup = rt.block_on(async {
        let iface = agent::AgentIface {
            to_manager: bus_tx,
            callers: agent::Callers::Polkitd,
            apps: Arc::new(|| {
                Box::new(request::DesktopApps::load()) as Box<dyn request::AppLookup>
            }),
            me,
        };
        let system = zbus::connection::Builder::system()?
            .serve_at(agent::OBJECT_PATH, iface)?
            .build()
            .await?;
        let session = agent::session_id(&system)
            .await
            .ok_or_else(|| zbus::Error::Failure("no login session".into()))?;
        agent::register(&system, &session).await?;
        Ok::<_, zbus::Error>((system, session))
    });
    let (system, session) = match setup {
        Ok(s) => s,
        Err(e) => {
            eprintln!("lume-polkit-agent: cannot register with polkit: {e}");
            std::process::exit(1);
        }
    };
    log::info!("registered for session {session}");
    rt.spawn(
        Manager::new(
            Arc::new(helper::SystemHelper::default()),
            Timeouts::default(),
            to_ui,
        )
        .run(bus_rx, ui_rx),
    );
    *INBOX
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(inbox);
    if let Some(p) = ready_path() {
        let _ = std::fs::write(&p, format!("{}\n", std::process::id()));
    }

    let settings = lume_ui::settings(
        Settings::default()
            .no_main_window(true)
            .exit_on_close(false)
            .transparent(true),
    );
    let result = cosmic::app::run::<App>(settings, Flags { to_manager: ui_tx });
    if let Some(p) = ready_path() {
        let _ = std::fs::remove_file(p);
    }
    drop(system);
    drop(rt);
    result
}
