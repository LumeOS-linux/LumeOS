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

// No program may press its buttons by the accessibility bus (B0, 25/12).
const _: () = assert!(!lume_ui::TELLS_ITS_WINDOWS);

mod agent;
#[cfg(feature = "demo")]
mod demo;
mod dialog;
mod helper;
mod manager;
mod request;
mod secret;
mod view;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::cctk::wayland_client::protocol::wl_output::WlOutput;
use cosmic::iced::core::event::PlatformSpecific;
use cosmic::iced::core::event::wayland::{Event as WlEvent, OutputEvent};
use cosmic::iced::keyboard::{self, Key, Modifiers, key::Named};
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

use crate::dialog::{Dialog, Msg, Note};
use crate::manager::{FromUi, Manager, Timeouts, ToUi};
use crate::secret::Secret;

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
    /// A key on a surface of ours (only the dialog's count).
    Key(window::Id, dialog::Key),
    /// The clipboard's text for the field.
    Pasted(u64, Option<Secret>),
    Escape,
    Theme(Box<Palette>),
    Tone(lume_wm::ToneNews),
    Output {
        output: WlOutput,
        alive: bool,
    },
    Frame,
    FadedOut(window::Id),
}

/// What is typed, pasted or gone to with the arrows is in the field and its
/// list: a button that Tab went to lets go of the focus, and Enter is theirs.
fn to_the_field() -> Task<Message> {
    use cosmic::iced::advanced::widget::{operate, operation::focusable};
    if lume_ui::tokens::now().nevoa() { operate(focusable::unfocus()) } else { Task::none() }
}

struct App {
    core: Core,
    to_manager: mpsc::UnboundedSender<FromUi>,
    palette: Palette,
    outputs: Vec<WlOutput>,
    dialog: Option<Dialog>,
    dialog_id: Option<window::Id>,
    /// The dialog that dissolves, drawn until its surface goes.
    leaving: Option<(window::Id, Dialog)>,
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

    /// The scrims (first, so they are under it) and the dialog.
    fn open(&mut self) -> Task<Message> {
        let mut tasks: Vec<Task<Message>> = Vec::new();
        tasks.extend(self.close_surfaces(false, None));
        // A dialog still dissolving goes now: never two exclusive surfaces.
        if let Some((id, mut old)) = self.leaving.take() {
            old.password.wipe();
            tasks.push(destroy_layer_surface(id));
        }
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
            tasks.push(self.scrim(output));
        }
        let id = window::Id::unique();
        self.dialog_id = Some(id);
        let (w, h) = dialog::surface();
        tasks.push(get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: KeyboardInteractivity::Exclusive,
            anchor: Anchor::empty(),
            output: IcedOutput::Active,
            namespace: NAMESPACE.to_string(),
            margin: IcedMargin::default(),
            size: Some((Some(w), Some(h))),
            exclusive_zone: dialog::exclusive_zone(),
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
        tasks
            .into_iter()
            .reduce(Task::chain)
            .unwrap_or_else(Task::none)
    }

    /// A transparent layer over `output` that takes the clicks.
    fn scrim(&mut self, output: IcedOutput) -> Task<Message> {
        let id = window::Id::unique();
        self.scrims.push(id);
        get_layer_surface(SctkLayerSurfaceSettings {
            id,
            layer: Layer::Overlay,
            keyboard_interactivity: KeyboardInteractivity::None,
            anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            output,
            namespace: SCRIM_NAMESPACE.to_string(),
            margin: IcedMargin::default(),
            size: Some((None, None)),
            exclusive_zone: -1,
            size_limits: Limits::NONE
                .min_width(1.0)
                .min_height(1.0)
                .max_width(16384.0)
                .max_height(16384.0),
            ..Default::default()
        })
    }

    /// Takes the surfaces away: `leaving` (the dialog that was up) dissolves
    /// when `fade`.
    fn close_surfaces(&mut self, fade: bool, leaving: Option<Dialog>) -> Vec<Task<Message>> {
        let mut tasks: Vec<Task<Message>> =
            self.scrims.drain(..).map(destroy_layer_surface).collect();
        if let Some(id) = self.dialog_id.take() {
            if fade && motion::is_supported() {
                // Drawn while it dissolves, with nothing typed left in it.
                self.leaving = leaving.map(|mut d| {
                    d.password.wipe();
                    d.busy = true;
                    (id, d)
                });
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
            #[cfg(feature = "demo")]
            if let Some(d) = self.dialog.as_mut() {
                demo::pose(d);
            }
            return self.open();
        }
        let serial = match &m {
            ToUi::Prompt { serial, .. }
            | ToUi::Busy { serial }
            | ToUi::Refused { serial, .. }
            | ToUi::Note { serial, .. }
            | ToUi::Unavailable { serial }
            | ToUi::Retry { serial }
            | ToUi::Close { serial }
            | ToUi::Show { serial, .. } => *serial,
        };
        let Some(d) = self.dialog.as_mut().filter(|d| d.serial == serial) else {
            return Task::none();
        };
        match m {
            ToUi::Prompt { text, echo, .. } => {
                d.ask(&text, echo);
                Task::none()
            }
            ToUi::Busy { .. } => {
                d.busy = true;
                Task::none()
            }
            ToUi::Refused { note, .. } => {
                d.busy = false;
                d.checking = 0;
                d.password.wipe();
                d.note = Some(Note::Refused(note));
                self.shake()
            }
            ToUi::Retry { .. } => {
                d.busy = false;
                d.checking = 0;
                d.password.wipe();
                Task::none()
            }
            ToUi::Note { text, error, .. } => {
                if !matches!(d.note, Some(Note::Refused(_))) || error {
                    d.note = Some(Note::Pam { text, error });
                }
                Task::none()
            }
            ToUi::Unavailable { .. } => {
                d.busy = false;
                d.checking = 0;
                d.password.wipe();
                d.note = Some(Note::Unavailable);
                Task::none()
            }
            ToUi::Close { .. } => {
                let leaving = self.dialog.take();
                Task::batch(self.close_surfaces(true, leaving))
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
            Msg::Submit => {
                if !d.busy && !d.password.is_empty() {
                    // The password itself goes (moved, not copied); the field
                    // keeps only how many bullets to show while it is checked.
                    let answer = std::mem::replace(&mut d.password, Secret::field());
                    d.checking = answer.chars();
                    d.busy = true;
                    d.show_users(false);
                    self.send(FromUi::Submit { serial, answer });
                }
            }
            Msg::Cancel => self.send(FromUi::Cancel { serial }),
            Msg::ToggleDetails => d.details_open = !d.details_open,
            Msg::ToggleUsers => {
                d.show_users(!d.users_open);
                return view::to_marked(d);
            }
            Msg::Over(i, on) => d.pointed(i, on),
            Msg::Pick(i) => {
                if i < d.shown.identities.len() && !d.busy {
                    d.picked = i;
                    d.show_users(false);
                    d.password.wipe();
                    d.note = None;
                    // The new user starts from the plain password field, not
                    // the previous user's PAM prompt or echo.
                    d.prompt = None;
                    d.echo = false;
                    d.checking = 0;
                    self.send(FromUi::Pick {
                        serial,
                        identity: i,
                    });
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
            leaving: None,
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
            event::listen_with(|ev, status, id| match ev {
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
                // A button with the focus took it (Enter on Cancel, on
                // Details): it does not send what is typed as well.
                Event::Keyboard(_) if status == event::Status::Captured => None,
                Event::Keyboard(keyboard::Event::KeyPressed {
                    key,
                    modifiers,
                    text,
                    ..
                }) => key_message(key, modifiers, text.as_deref(), id),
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
            Message::Key(id, key) => {
                if self.dialog_id != Some(id) {
                    return Task::none();
                }
                match key {
                    // In the list it takes the row the arrows went to.
                    dialog::Key::Submit => {
                        let msg = match self.dialog.as_ref().map(Dialog::enter) {
                            Some(dialog::Enter::Pick(to)) => Msg::Pick(to),
                            Some(dialog::Enter::CloseUsers) => Msg::ToggleUsers,
                            _ => Msg::Submit,
                        };
                        self.on_dialog(msg)
                    }
                    dialog::Key::Up | dialog::Key::Down => {
                        let Some(d) = self.dialog.as_mut() else {
                            return Task::none();
                        };
                        if d.step(matches!(key, dialog::Key::Down)) {
                            Task::batch([view::to_marked(d), to_the_field()])
                        } else {
                            Task::none()
                        }
                    }
                    dialog::Key::Paste => {
                        match self.dialog.as_ref().filter(|d| !d.busy) {
                            // For this request only: the clipboard answers later.
                            Some(d) => {
                                let serial = d.serial;
                                cosmic::iced::clipboard::read().map(move |text| {
                                    cosmic::Action::App(Message::Pasted(
                                        serial,
                                        text.map(Secret::new),
                                    ))
                                })
                            }
                            None => Task::none(),
                        }
                    }
                    key => {
                        let edited = self.dialog.as_mut().is_some_and(|d| d.edit(&key));
                        if edited { to_the_field() } else { Task::none() }
                    }
                }
            }
            Message::Pasted(serial, text) => {
                if let (Some(d), Some(t)) = (self.dialog.as_mut(), text)
                    && d.serial == serial
                    && d.edit(&dialog::Key::Text(t))
                {
                    return to_the_field();
                }
                Task::none()
            }
            Message::Escape => {
                if let Some(d) = self.dialog.as_mut() {
                    if d.users_open {
                        d.show_users(false);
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
            Message::Tone(lume_wm::ToneNews::Material { has, popup_default }) => {
                lume_ui::tone::forget_all();
                lume_ui::tone::confirm(has, popup_default);
                self.palette = lume_ui::theme::current();
                Task::none()
            }
            Message::Output { output, alive } => {
                let new = !self.outputs.contains(&output);
                self.outputs.retain(|o| o != &output);
                if alive {
                    self.outputs.push(output.clone());
                    // Plugged in while a dialog is up: it takes the clicks too.
                    if new && self.dialog_id.is_some() {
                        return self.scrim(IcedOutput::Output(output));
                    }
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
            Message::FadedOut(id) => {
                if let Some((leaving, mut d)) = self.leaving.take() {
                    if leaving == id {
                        d.password.wipe();
                    } else {
                        self.leaving = Some((leaving, d));
                    }
                }
                destroy_layer_surface(id)
            }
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
            _ if self.leaving.as_ref().is_some_and(|(l, _)| *l == id) => match &self.leaving {
                // Dissolving: drawn as it was, nothing in it answers.
                Some((_, d)) => d.view(&self.look(), 0.0).map(|_| Message::Frame),
                None => cosmic::iced::widget::Space::new().into(),
            },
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

/// A key pressed on surface `id`, for the field (`update` keeps only the
/// dialog's). What a key typed travels as a [`Secret`].
fn key_message(
    key: Key,
    modifiers: Modifiers,
    text: Option<&str>,
    id: window::Id,
) -> Option<Message> {
    use dialog::Key as K;
    let ctrl = modifiers.control();
    let is = |c: &str, want: &str| c.eq_ignore_ascii_case(want);
    let k = match key.as_ref() {
        Key::Named(Named::Escape) => return Some(Message::Escape),
        Key::Named(Named::Enter) => K::Submit,
        Key::Named(Named::ArrowUp) => K::Up,
        Key::Named(Named::ArrowDown) => K::Down,
        Key::Named(Named::Backspace) if ctrl || modifiers.alt() => K::EraseAll,
        Key::Named(Named::Backspace) => K::Erase,
        Key::Named(Named::Insert) if modifiers.shift() => K::Paste,
        Key::Character(c) if ctrl && is(c, "v") => K::Paste,
        Key::Character(c) if ctrl && is(c, "u") => K::EraseAll,
        _ => {
            let t = text.filter(|t| {
                !ctrl && !modifiers.logo() && !t.is_empty() && !t.chars().any(char::is_control)
            })?;
            K::Text(Secret::new(t.to_string()))
        }
    };
    Some(Message::Key(id, k))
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

/// No core dump (it would hold what was typed) and no reading of this
/// process's memory by other processes of the user (`/proc/<pid>/mem`,
/// ptrace): not dumpable.
fn harden() {
    let none = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    unsafe {
        if libc::setrlimit(libc::RLIMIT_CORE, &none) != 0 {
            log::warn!("could not turn core dumps off");
        }
        if libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) != 0 {
            log::warn!("could not make the process undumpable");
        }
    }
}

/// Writes the ready file whole or not at all (a temporary file renamed).
fn write_ready(path: &std::path::Path) -> std::io::Result<()> {
    let tmp = path.with_extension(format!("ready.{}", std::process::id()));
    std::fs::write(&tmp, format!("{}\n", std::process::id()))?;
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Nothing under `info` in the log, of any crate and whatever `RUST_LOG` says:
/// at `trace` a text is told as it is drawn, and an answer the helper lets be
/// seen (a code, a name) is drawn as it is typed.
fn limit_log() {
    log::set_max_level(log::max_level().min(log::LevelFilter::Info));
}

fn main() -> cosmic::iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    limit_log();
    harden();
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("lume-polkit-agent {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    #[cfg(feature = "demo")]
    if std::env::args().nth(1).as_deref() == Some("--show") {
        return demo::run();
    }
    #[cfg(feature = "demo")]
    if std::env::args().nth(1).as_deref() == Some("--draw") {
        demo::draw();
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
    let gate = Arc::new(agent::Gate::default());
    let setup = rt.block_on(async {
        let iface = agent::AgentIface {
            to_manager: bus_tx.clone(),
            gate: gate.clone(),
            callers: agent::Callers::Polkitd,
            apps: Arc::new(|| {
                request::DesktopApps::cached() as Arc<dyn request::AppLookup + Send + Sync>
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
        // Watching polkitd first: a restart right after registering is seen.
        let watch = agent::watch_polkitd(&system).await?;
        agent::register(&system, &session).await?;
        Ok::<_, zbus::Error>((system, session, watch))
    });
    let (system, session, watch) = match setup {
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
    {
        // polkitd restarting forgets its agents: register again, or exit for
        // the session to start another agent.
        let system = system.clone();
        let session = session.clone();
        rt.spawn(async move {
            let why = agent::keep_registered(watch, &system, &session, &gate, &bus_tx).await;
            log::error!("no longer polkit's agent ({why}); exiting");
            if let Some(p) = ready_path() {
                let _ = std::fs::remove_file(p);
            }
            std::process::exit(1);
        });
    }
    if let Some(p) = ready_path()
        && let Err(e) = write_ready(&p)
    {
        log::warn!("cannot write {}: {e}", p.display());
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
