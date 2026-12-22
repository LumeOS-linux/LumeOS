// SPDX-License-Identifier: GPL-3.0-only
//! lume Monitor: the task manager as a window of its own process, the port
//! of lumeos's monitor-app.qml. The view is the bar island's
//! (lume-resources, ResourcesView.qml); this file gives it a normal window
//! and says when it is open.
//!
//! - One process for the session, resident with no window: the bar's pill
//!   (or `lume-monitor open|toggle`) maps a window over a warm process, never
//!   a cold start. Hidden it costs nothing: the sampler (procmon.py), the
//!   palette watch and the window lookups run only while the window is up,
//!   or for the moment `warm` asks for. Minimized, or on a desktop that is
//!   not shown, the theme is not watched and the sampler is paused: nothing is read until it is seen again.
//! - Requests arrive on the QML app's socket (link.rs), so the pill reaches
//!   this app unchanged.
//! - The window is fixed-size (the view's rows are fixed), so Hyprland floats
//!   it. Title "Monitor", app id org.lumeos.Monitor. The window's frame is
//!   the app's, as in the other LumeOS apps: a strip on top with the traffic
//!   lights and the window menu's `⌄` (`lume_ui::header_bar_framed`). Its
//!   close, as the compositor's (Super+Q), only hides; the zoom does nothing
//!   on a window of one size.

mod link;

use std::any::TypeId;
use std::fs::File;
use std::hash::{Hash, Hasher};
use std::os::unix::net::UnixListener;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::{self, Background, Color, Event as IcedEvent, Length, Size, Subscription, event, window};
use cosmic::widget::container;
use cosmic::{ApplicationExt, Element, executor};
use lume_resources::{self as resources, DEFAULT_LIST_HEIGHT, DEFAULT_WIDTH, FIXED_HEIGHT, Resources};
use lume_shell_core::{hypr, procmon};
use lume_ui::palette::Palette;
use tokio::sync::{broadcast, watch};

use link::Verb;

const APP_ID: &str = "org.lumeos.Monitor";
/// monitor-app.qml `pad`: the view's margin inside the window.
const PAD: f32 = 14.0;
/// monitor-app.qml: 528 + 2 * pad by the view's height (814) + 2 * pad, and
/// the strip with the window's frame over it.
const WIDTH: f32 = DEFAULT_WIDTH + 2.0 * PAD;
const HEIGHT: f32 = lume_ui::framed::STRIP_H + FIXED_HEIGHT + DEFAULT_LIST_HEIGHT + 2.0 * PAD;
/// monitor-app.qml `warmHold`: how long `warm` keeps the sampler on.
const WARM_HOLD: Duration = Duration::from_millis(1500);

/// Already up, maybe buried or on another desktop: bring it to the desktop
/// being looked at, focus it and put it on top, in one dispatch so the three
/// steps keep their order (monitor-app.qml `raise()`).
const RAISE: &str = "function() local ws = hl.get_active_workspace() \
for _, w in ipairs(hl.get_windows()) do if w.class == 'org.lumeos.Monitor' then \
local sel = 'address:' .. w.address \
if ws and w.workspace and w.workspace.id ~= ws.id then \
hl.dispatch(hl.dsp.window.move({window=sel, workspace=ws.id, follow=false})) end \
hl.dispatch(hl.dsp.focus({window=sel})) \
hl.dispatch(hl.dsp.window.alter_zorder({mode='top', window=sel})) end end end";

fn main() -> cosmic::iced::Result {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();

    let word = std::env::args().nth(1).unwrap_or_else(|| "open".into());
    // prewarm (the shell, after boot): start hidden when nobody runs it.
    let prewarm = word == "prewarm";
    let verb = if prewarm { Some(Verb::Ping) } else { Verb::parse(&word) };
    let Some(verb) = verb else {
        eprintln!("usage: lume-monitor [open|toggle|prewarm|warm|close|status|quit]");
        std::process::exit(2);
    };

    match link::send(verb) {
        Ok(Some(status)) => {
            println!("{status}");
            return Ok(());
        }
        Ok(None) => return Ok(()),
        Err(_) => {}
    }
    match verb {
        Verb::Close | Verb::Quit => return Ok(()),
        Verb::Status => std::process::exit(1),
        Verb::Ping if !prewarm => return Ok(()),
        _ => {}
    }

    let lock = match link::claim() {
        Ok(Some(lock)) => lock,
        Ok(None) => {
            // Another launch is starting it: wait for it to answer, then ask.
            for _ in 0..50 {
                std::thread::sleep(Duration::from_millis(100));
                if link::send(verb).is_ok() {
                    break;
                }
            }
            return Ok(());
        }
        Err(err) => {
            eprintln!("lume-monitor: start lock: {err}");
            std::process::exit(1);
        }
    };
    let listener = match link::bind() {
        Ok(listener) => listener,
        Err(err) => {
            eprintln!("lume-monitor: socket: {err}");
            std::process::exit(1);
        }
    };

    let settings = Settings::default().no_main_window(true).exit_on_close(false);
    let start = match verb {
        Verb::Ping => Start::Hidden,
        Verb::Warm => Start::Warm,
        _ => Start::Shown,
    };
    let flags = Flags { listener, lock, start };
    cosmic::app::run::<App>(lume_ui::settings(settings), flags)
}

/// How the process comes up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Start {
    Shown,
    /// prewarm: resident, no window and no sampler. Nobody is about to look.
    Hidden,
    /// warm (the pointer on the bar's pill): no window, one reading.
    Warm,
}

struct Flags {
    listener: UnixListener,
    lock: File,
    start: Start,
}

/// A cloneable handle, so a started sampler can travel back in a message.
#[derive(Clone)]
struct HandleBox(Arc<procmon::Handle>);

impl std::fmt::Debug for HandleBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("HandleBox").field(&self.0.id()).finish()
    }
}

#[derive(Debug, Clone)]
enum Message {
    Link(Verb),
    Look(Palette),
    /// The sampler started, for the given sampler epoch.
    Started(u64, HandleBox),
    Snapshot(procmon::Snapshot),
    Event(procmon::Event),
    Windows(u64, Option<Vec<procmon::Window>>),
    WarmEnd(u64),
    Focus(window::Id, bool),
    CloseRequested(window::Id),
    /// Whether the window can be seen: not minimized, on a desktop shown.
    Seen(bool),
    /// Escape, and whether the search field had it.
    Escape(bool),
    /// A printable key while the search is not focused: it starts a search
    /// (ResourcesView.scopeKey).
    Type(String),
    View(resources::Msg),
    Lights(lume_ui::lights::Event),
    WindowMenu,
    Drag,
    Noop,
}

struct App {
    core: Core,
    look: Palette,
    lights: lume_ui::lights::State,
    resources: Resources,
    /// The sampler, while the window is up or a warm hold lasts.
    handle: Option<HandleBox>,
    /// Bumped on each start and stop of the sampler: a late Started or
    /// Windows from an earlier one is dropped.
    epoch: u64,
    /// The last snapshot, kept while hidden so an open starts on numbers.
    snap: procmon::Snapshot,
    windows: Vec<procmon::Window>,
    win: Option<window::Id>,
    focused: bool,
    /// False while minimized or on another desktop: the sampler is paused.
    seen: bool,
    warm_gen: u64,
    /// View messages that came before the sampler did.
    pending: Vec<resources::Msg>,
    /// The scroll back to the top, from the last close, for the next open.
    scroll_reset: Option<Task<resources::Msg>>,
    listener: Arc<Mutex<Option<UnixListener>>>,
    _lock: File,
}

impl cosmic::Application for App {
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

    fn init(core: Core, flags: Flags) -> (Self, Task<Message>) {
        let mut app = App {
            core,
            look: on_content(lume_ui::theme::current()),
            lights: lume_ui::lights::State::default(),
            resources: Resources::new(),
            handle: None,
            epoch: 0,
            snap: procmon::Snapshot::default(),
            windows: Vec::new(),
            win: None,
            focused: false,
            seen: true,
            warm_gen: 0,
            pending: Vec::new(),
            scroll_reset: None,
            listener: Arc::new(Mutex::new(Some(flags.listener))),
            _lock: flags.lock,
        };
        let task = match flags.start {
            Start::Shown => app.show(),
            Start::Hidden => Task::none(),
            Start::Warm => app.warm(),
        };
        (app, task)
    }

    fn view(&self) -> Element<'_, Message> {
        // No main window: every window goes through view_window.
        cosmic::widget::Space::new().into()
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        if self.win != Some(id) {
            return cosmic::widget::Space::new().into();
        }
        let content = self.resources.view(&self.snap, &self.windows, &self.look, DEFAULT_LIST_HEIGHT).map(Message::View);
        let bg = content_bg(&self.look);
        let body = container(content)
            .padding(PAD)
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(bg)),
                ..Default::default()
            })));
        cosmic::widget::column::with_children(vec![self.header(), body.into()]).into()
    }

    /// The window is gone (libcosmic calls this on the surface's end): the
    /// state follows it.
    fn on_close_requested(&self, id: window::Id) -> Option<Message> {
        Some(Message::CloseRequested(id))
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Link(verb) => match verb {
                Verb::Open => self.show(),
                Verb::Toggle => {
                    if self.win.is_some() && self.focused {
                        self.hide()
                    } else {
                        self.show()
                    }
                }
                Verb::Close => self.hide(),
                Verb::Warm => self.warm(),
                Verb::Quit => iced::exit(),
                Verb::Ping | Verb::Status => Task::none(),
            },
            Message::Look(look) => {
                self.look = on_content(look);
                Task::none()
            }
            Message::Started(epoch, handle) => {
                if epoch != self.epoch {
                    return Task::none();
                }
                self.snap.dry_run = handle.0.dry_run();
                if !self.seen {
                    handle.0.set_paused(true);
                }
                self.handle = Some(handle);
                let pending = std::mem::take(&mut self.pending);
                let tasks: Vec<_> = pending.into_iter().map(|msg| self.view_update(msg)).collect();
                Task::batch(tasks)
            }
            Message::Snapshot(snap) => {
                self.snap = snap;
                let mut tasks = Vec::with_capacity(2);
                if let Some(handle) = &self.handle {
                    tasks.push(lift(self.resources.on_snapshot_sync(&self.snap, &handle.0)));
                }
                if self.win.is_some() && self.seen && self.snap.ready {
                    tasks.push(fetch_windows(self.epoch));
                }
                Task::batch(tasks)
            }
            Message::Event(ev) => {
                if self.win.is_none() {
                    return Task::none();
                }
                lift(self.resources.on_event(&ev))
            }
            Message::Windows(epoch, windows) => {
                if epoch == self.epoch
                    && let Some(windows) = windows
                {
                    self.windows = windows;
                    self.resources.on_windows(&self.windows);
                }
                Task::none()
            }
            Message::WarmEnd(generation) => {
                if generation == self.warm_gen && self.win.is_none() {
                    self.stop_sampler();
                }
                Task::none()
            }
            Message::Focus(id, focused) => {
                log::debug!("focus {id:?}: {focused}");
                if self.win == Some(id) {
                    self.focused = focused;
                    self.lights.update(lume_ui::lights::Event::Focus(focused));
                }
                Task::none()
            }
            Message::Lights(event) => match self.lights.update(event) {
                // Resident: the close hides, as the compositor's does.
                Some(lume_ui::lights::Light::Close) => self.hide(),
                Some(lume_ui::lights::Light::Minimize) => {
                    self.lights.hovered = false;
                    lume_ui::lights::minimize();
                    Task::none()
                }
                // One size only: nothing to zoom to.
                Some(lume_ui::lights::Light::Zoom) | None => Task::none(),
            },
            Message::WindowMenu => {
                lume_ui::lights::window_menu();
                Task::none()
            }
            Message::Drag => self.core.drag(self.win),
            Message::CloseRequested(id) => {
                if self.win == Some(id) {
                    self.hide()
                } else {
                    Task::none()
                }
            }
            Message::Seen(seen) => {
                if self.win.is_none() || self.seen == seen {
                    return Task::none();
                }
                log::debug!("seen: {seen}");
                self.seen = seen;
                if seen {
                    // The time away is no flat line in the graphs.
                    self.resources.on_open();
                    // The theme is not watched meanwhile.
                    self.look = on_content(lume_ui::theme::current());
                }
                if let Some(handle) = &self.handle {
                    handle.0.set_paused(!seen);
                }
                Task::none()
            }
            Message::Escape(in_search) => {
                if self.win.is_none() {
                    return Task::none();
                }
                let (consumed, task) = match &self.handle {
                    Some(handle) => self.resources.handle_escape(&handle.0),
                    None => (self.resources.escape(), Task::none()),
                };
                // The field has let its focus go by itself. It keeps it while Escape
                // still steps back in the view, and a last press only leaves it
                // (ResourcesView.escapeBlursSearch).
                match (consumed, in_search) {
                    (true, true) => Task::batch([lift(task), lift(self.resources.focus_search())]),
                    (true, false) | (false, true) => lift(task),
                    (false, false) => Task::batch([lift(task), self.hide()]),
                }
            }
            Message::Type(text) => {
                if self.win.is_none() {
                    return Task::none();
                }
                let query = format!("{}{text}", self.resources.search_text());
                self.resources.set_search(query, self.handle.as_ref().map(|h| h.0.as_ref()));
                lift(self.resources.focus_search())
            }
            Message::View(msg) => {
                if self.win.is_none() {
                    return Task::none();
                }
                if self.handle.is_none() {
                    self.pending.push(msg);
                    return Task::none();
                }
                self.view_update(msg)
            }
            Message::Noop => Task::none(),
        }
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subs = vec![
            Subscription::run_with(LinkKey(self.listener.clone()), |key| {
                let listener = key.0.lock().ok().and_then(|mut l| l.take());
                serve(listener)
            })
            .map(Message::Link),
        ];
        if let Some(handle) = &self.handle {
            let h = &handle.0;
            subs.push(Subscription::run_with(
                ProcStreamKey { id: h.id(), rx: h.rx.clone(), events: Mutex::new(Some(h.subscribe_events())) },
                procmon_stream,
            ));
        }
        if self.win.is_some() {
            if self.seen {
                subs.push(lume_ui::theme::subscription().map(Message::Look));
            }
            // Not seen it can still be closed, from the Dock.
            subs.push(window_events());
            if hypr::is_lume_comp() {
                subs.push(Subscription::run(seen_stream).map(Message::Seen));
            }
        }
        Subscription::batch(subs)
    }
}

impl App {
    /// The strip on top: the lights, the title in the window's middle and the
    /// window menu's `⌄`. A double-click does nothing (one size only).
    fn header(&self) -> Element<'_, Message> {
        let title = container(lume_ui::text::emphasized("Monitor", lume_ui::text::Style::Title3))
            .center_x(Length::Fill)
            .center_y(Length::Fill)
            .clip(true);
        lume_ui::header_bar_framed(
            lume_ui::lights::view(self.lights, self.look.dark, Message::Lights),
            cosmic::widget::Space::new().width(0.0).into(),
            title.into(),
            cosmic::widget::Space::new().width(lume_ui::framed::TITLE_BALANCE).into(),
            lume_ui::lights::window_menu_button(self.look.dark, Message::WindowMenu),
            Message::Drag,
            Message::Noop,
        )
    }

    /// Shows the window, or raises it when it is up but not in use.
    fn show(&mut self) -> Task<Message> {
        if self.win.is_some() {
            if self.focused {
                return Task::none();
            }
            return cosmic::task::future(async {
                raise().await;
                Message::Noop
            });
        }
        let size = Size::new(WIDTH, HEIGHT);
        let (id, opened) = window::open(window::Settings {
            size,
            min_size: Some(size),
            max_size: Some(size),
            resizable: false,
            // The frame is the strip's (header): no server-side one.
            decorations: false,
            transparent: false,
            exit_on_close_request: false,
            platform_specific: window::settings::PlatformSpecific {
                application_id: APP_ID.to_string(),
                ..Default::default()
            },
            ..Default::default()
        });
        self.win = Some(id);
        self.focused = false;
        self.seen = true;
        self.lights = lume_ui::lights::State::default();
        link::SHOWN.store(true, std::sync::atomic::Ordering::Relaxed);
        self.look = on_content(lume_ui::theme::current());
        self.snap.error.clear();
        self.snap.ending.clear();
        self.snap.full = false;
        self.resources.on_open();
        // A warm hold's sampler stays on: the window opens on its numbers.
        self.warm_gen = self.warm_gen.wrapping_add(1);

        let mut tasks = vec![
            opened.map(|_| cosmic::Action::App(Message::Noop)),
            self.set_window_title("Monitor".into(), id),
            fetch_windows(self.epoch),
        ];
        if self.handle.is_none() {
            tasks.push(self.start_sampler());
        }
        if let Some(reset) = self.scroll_reset.take() {
            tasks.push(lift(reset));
        }
        Task::batch(tasks)
    }

    fn hide(&mut self) -> Task<Message> {
        let Some(id) = self.win.take() else {
            return Task::none();
        };
        self.focused = false;
        self.seen = true;
        link::SHOWN.store(false, std::sync::atomic::Ordering::Relaxed);
        self.pending.clear();
        // What belongs to one opening goes back to default (view.closed()).
        self.scroll_reset = Some(self.resources.on_close(self.handle.as_ref().map(|h| h.0.as_ref())));
        self.stop_sampler();
        self.snap.ending.clear();
        self.snap.full = false;
        window::close(id)
    }

    /// One reading while hidden: the window then opens on numbers read now,
    /// not on the ones the last opening left (monitor-app.qml `warm()`).
    fn warm(&mut self) -> Task<Message> {
        if self.win.is_some() {
            return Task::none();
        }
        self.warm_gen = self.warm_gen.wrapping_add(1);
        let generation = self.warm_gen;
        let end = cosmic::task::future(async move {
            tokio::time::sleep(WARM_HOLD).await;
            Message::WarmEnd(generation)
        });
        if self.handle.is_some() { end } else { Task::batch([self.start_sampler(), end]) }
    }

    fn start_sampler(&mut self) -> Task<Message> {
        self.epoch = self.epoch.wrapping_add(1);
        let epoch = self.epoch;
        // procmon::start spawns on tokio: start it inside a future.
        cosmic::task::future(async move {
            Message::Started(epoch, HandleBox(Arc::new(procmon::start(procmon::Options::default()))))
        })
    }

    /// Dropping the sole handle closes procmon.py's stdin: it ends.
    fn stop_sampler(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.handle = None;
    }

    fn view_update(&mut self, msg: resources::Msg) -> Task<Message> {
        let Some(handle) = &self.handle else {
            return Task::none();
        };
        let task = lift(self.resources.update(msg, &handle.0, &self.windows));
        // "Show window" and the footer's terminal close the view, as in the QML.
        if self.resources.take_close_request() { Task::batch([task, self.hide()]) } else { task }
    }
}

/// The palette with the window's ground in the card's place: the view mixes its
/// tracks, dividers and outlines opaque over what it lies on.
fn on_content(mut look: Palette) -> Palette {
    look.card.bg = content_bg(&look);
    look
}

/// Theme.settingsContentBg, opaque: the Settings window's pane.
fn content_bg(look: &Palette) -> Color {
    if look.dark { Color::from_rgb(0.067, 0.067, 0.075) } else { Color::WHITE }
}

fn lift(task: Task<resources::Msg>) -> Task<Message> {
    task.map(|action| action.map(Message::View))
}

/// Brings the window that is up to the desktop looked at, in front and focused.
async fn raise() {
    if !hypr::is_lume_comp() {
        return hypr::dispatch(RAISE).await;
    }
    let steps = match lume_wm::lume_comp::snapshot().await {
        Ok(wm) => wm.bring_here(APP_ID, std::process::id()),
        Err(err) => return log::warn!("lume-monitor: windows not read: {err}"),
    };
    for step in steps {
        if let Err(err) = lume_wm::lume_comp::send_action(step).await {
            log::warn!("lume-monitor: not brought to the front: {err}");
        }
    }
}

fn fetch_windows(epoch: u64) -> Task<Message> {
    cosmic::task::future(async move {
        match procmon::read_windows().await {
            Ok(windows) => Message::Windows(epoch, Some(windows)),
            Err(err) => {
                log::debug!("lume-monitor: Hyprland windows not read: {err}");
                Message::Windows(epoch, None)
            }
        }
    })
}

/// The socket server, keyed by type alone: it runs once for the process.
struct LinkKey(Arc<Mutex<Option<UnixListener>>>);

impl Hash for LinkKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        TypeId::of::<LinkKey>().hash(state);
    }
}

fn serve(listener: Option<UnixListener>) -> std::pin::Pin<Box<dyn cosmic::iced::futures::Stream<Item = Verb> + Send>> {
    match listener {
        Some(listener) => Box::pin(link::serve(listener)),
        None => Box::pin(cosmic::iced::futures::stream::pending()),
    }
}

/// Keyed by the sampler's id: each start gets a fresh stream without the key
/// holding the handle alive.
struct ProcStreamKey {
    id: u64,
    rx: watch::Receiver<procmon::Snapshot>,
    events: Mutex<Option<broadcast::Receiver<procmon::Event>>>,
}

impl Hash for ProcStreamKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        TypeId::of::<ProcStreamKey>().hash(state);
        self.id.hash(state);
    }
}

async fn recv_event(
    events: &mut Option<broadcast::Receiver<procmon::Event>>,
) -> Result<procmon::Event, broadcast::error::RecvError> {
    match events {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

fn procmon_stream(key: &ProcStreamKey) -> impl cosmic::iced::futures::Stream<Item = Message> + use<> {
    let mut rx = key.rx.clone();
    let mut events = key.events.lock().ok().and_then(|mut guard| guard.take());
    cosmic::iced::stream::channel(16, move |mut out: cosmic::iced::futures::channel::mpsc::Sender<Message>| async move {
        use cosmic::iced::futures::SinkExt;

        // A snapshot or a start error published before the stream mounted.
        let initial = rx.borrow_and_update().clone();
        if (initial.ready || !initial.error.is_empty()) && out.send(Message::Snapshot(initial)).await.is_err() {
            return;
        }
        let mut snap_open = true;
        let mut events_open = events.is_some();
        while snap_open || events_open {
            tokio::select! {
                res = rx.changed(), if snap_open => match res {
                    Ok(()) => {
                        let snap = rx.borrow_and_update().clone();
                        if out.send(Message::Snapshot(snap)).await.is_err() {
                            return;
                        }
                    }
                    Err(_) => snap_open = false,
                },
                res = recv_event(&mut events), if events_open => match res {
                    // Sampled repeats the watch snapshot: action results only.
                    Ok(ev) => {
                        if !matches!(ev, procmon::Event::Sampled) && out.send(Message::Event(ev)).await.is_err() {
                            return;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => events_open = false,
                },
            }
        }
    })
}

/// Whether the window can be seen, each time that changes. Only while the
/// window is up: lume-comp then says every change of its windows and desktops,
/// and nothing between two.
fn seen_stream() -> impl cosmic::iced::futures::Stream<Item = bool> {
    cosmic::iced::stream::channel(4, move |mut out: cosmic::iced::futures::channel::mpsc::Sender<bool>| async move {
        use cosmic::iced::futures::SinkExt;

        let mut rx = lume_wm::lume_comp::subscribe();
        let mut last = true;
        while rx.changed().await.is_ok() {
            let seen = seen_in(&rx.borrow_and_update());
            if seen != last {
                last = seen;
                if out.send(seen).await.is_err() {
                    return;
                }
            }
        }
    })
}

/// Before it is mapped nothing is known of the window: it counts as seen.
fn seen_in(wm: &lume_wm::WmState) -> bool {
    wm.window_of_app(APP_ID, std::process::id()).is_none_or(|w| wm.is_shown(w))
}

/// Focus changes, the compositor's close and the keys of the view (the bar island's, plus a typed
/// character starting a search). Only while the window is up.
fn window_events() -> Subscription<Message> {
    event::listen_with(|ev, status, id| match ev {
        IcedEvent::Window(window::Event::Focused) => Some(Message::Focus(id, true)),
        IcedEvent::Window(window::Event::Unfocused) => Some(Message::Focus(id, false)),
        // The compositor's close (the title bar's ×, Super+Q): libcosmic hands
        // on_close_requested only the surface's end, never this request.
        IcedEvent::Window(window::Event::CloseRequested) => Some(Message::CloseRequested(id)),
        IcedEvent::Keyboard(keyboard::Event::KeyPressed { key, modifiers, repeat, text, .. }) => {
            let plain = !modifiers.control() && !modifiers.alt() && !modifiers.logo();
            let ignored = status == event::Status::Ignored;
            match key.as_ref() {
                Key::Named(Named::Escape) => Some(Message::Escape(!ignored)),
                Key::Named(Named::ArrowDown) if plain && !modifiers.shift() => {
                    Some(Message::View(resources::Msg::MoveSelection(1)))
                }
                Key::Named(Named::ArrowUp) if plain && !modifiers.shift() => {
                    Some(Message::View(resources::Msg::MoveSelection(-1)))
                }
                // The search field's own on_tab cycles when it has the focus.
                Key::Named(Named::Tab) if ignored && plain => {
                    Some(Message::View(resources::Msg::CycleTab(if modifiers.shift() { -1 } else { 1 })))
                }
                Key::Named(Named::Delete) if !repeat && plain && !modifiers.shift() => {
                    Some(Message::View(resources::Msg::DeleteSelected))
                }
                Key::Named(Named::Enter) if ignored && plain && !modifiers.shift() => {
                    Some(Message::View(resources::Msg::SearchSubmit))
                }
                _ if ignored && plain => text
                    .filter(|t| !t.is_empty() && !t.chars().any(char::is_control))
                    .map(|t| Message::Type(t.to_string())),
                _ => None,
            }
        }
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::{APP_ID, HEIGHT, WIDTH, seen_in};
    use lume_resources::{DEFAULT_LIST_HEIGHT, FIXED_HEIGHT};
    use lume_ui::framed;
    use lume_ui::tokens::header::SPACING;

    #[test]
    fn it_is_seen_unless_minimized_or_on_a_desktop_not_shown() {
        use lume_wm::{WmState, WmWindow, WmWorkspace};
        let desktop = |id, output: &str, active| WmWorkspace { id, output: output.into(), active, ..Default::default() };
        let mut wm = WmState {
            // The same numbers on both screens.
            workspaces: vec![desktop(1, "A", true), desktop(2, "A", false), desktop(1, "B", false), desktop(2, "B", true)],
            ..Default::default()
        };
        assert!(seen_in(&wm), "not mapped yet");
        wm.windows = vec![WmWindow { app_id: APP_ID.into(), workspace_id: 1, output: "A".into(), ..Default::default() }];
        assert!(seen_in(&wm));
        wm.windows[0].minimized = true;
        assert!(!seen_in(&wm));
        wm.windows[0].minimized = false;
        wm.windows[0].workspace_id = 2;
        assert!(!seen_in(&wm));
        wm.windows[0].output = "B".into();
        assert!(seen_in(&wm));
    }

    #[test]
    fn the_strip_sits_over_the_whole_view_and_leaves_the_title_room() {
        // The view keeps its full height under the strip: no row is cut.
        assert!(HEIGHT - framed::STRIP_H >= FIXED_HEIGHT + DEFAULT_LIST_HEIGHT);
        // The title, alone in the middle, has room for "Monitor" in Title3
        // between the lights' side and the balanced `⌄` side.
        let side = framed::LEFT + framed::LIGHTS_SLOT + 2.0 * SPACING;
        assert!(framed::TITLE_BALANCE >= 0.0);
        assert!(WIDTH - 2.0 * side >= 200.0, "{}", WIDTH - 2.0 * side);
    }
}
