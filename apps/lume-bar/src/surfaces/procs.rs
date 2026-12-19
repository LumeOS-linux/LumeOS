//! Task manager island (`ResourcesIsland.qml`), registered under IPC target `procs`.
//!
//! Host wrapper around [`lume_resources::Resources`] and
//! [`lume_shell_core::procmon`]. Cost at rest is zero: the `procmon.py`
//! sampler, its stream subscription, keyboard listener, and Hyprland window
//! lookups run ONLY while the island is open.

use std::any::TypeId;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::{Event as IcedEvent, Length, Subscription, event, stream};
use cosmic::widget::container;
use lume_resources::{self as resources, DEFAULT_LIST_HEIGHT, DEFAULT_WIDTH, FIXED_HEIGHT, Resources};
use lume_shell_core::procmon;
use tokio::sync::{broadcast, watch};

use super::kit::PAD;
use super::{Cx, Placement, Screen, Shared, Surface};

/// Minimum app list viewport height (`ResourcesIsland.qml::minListH`: `3 * 54 + 26`).
const MIN_LIST_HEIGHT: f32 = 3.0 * 54.0 + 26.0;
/// Breathing room above `FIXED_HEIGHT` so text line-height and the 1 px card
/// border never clip at the bottom of the fixed layer surface.
const HEIGHT_SLACK: f32 = 16.0;

/// Cloneable handle wrapper so a newly started `procmon::Handle` can travel
/// back from the tokio `Task` through `Msg::Started` (`Surface::Msg: Clone + Debug`).
#[derive(Clone)]
pub struct HandleBox {
    handle: Arc<procmon::Handle>,
}

impl HandleBox {
    fn new(handle: procmon::Handle) -> Self {
        Self { handle: Arc::new(handle) }
    }

    fn as_ref(&self) -> &procmon::Handle {
        &self.handle
    }
}

impl std::fmt::Debug for HandleBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HandleBox").field("id", &self.handle.id()).finish()
    }
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Sampler started on the tokio runtime for the given `open_epoch`.
    Started(u64, HandleBox),
    /// Snapshot update published on `procmon::Handle::rx`.
    Snapshot(procmon::Snapshot),
    /// Discrete event (`Ended` / `Refused`) from `procmon::Handle::subscribe_events`.
    Event(procmon::Event),
    /// Mapped Hyprland windows read for the given `open_epoch`.
    Windows(u64, Option<Vec<procmon::Window>>),
    /// Escape pressed while open.
    Escape,
    /// Message produced by `lume_resources::Resources` or keyboard navigation.
    View(resources::Msg),
}

pub struct Procs {
    resources: Resources,
    /// Sole owner of the live sampler while open; dropped immediately in `on_close`.
    handle: Option<HandleBox>,
    /// Last snapshot kept across close so the exit fade and reopen stay warm.
    snap: procmon::Snapshot,
    /// Cached mapped Hyprland windows (refreshed on open and after each snapshot).
    windows: Vec<procmon::Window>,
    /// App list viewport height computed for the screen this island opened on.
    list_height: f32,
    /// Mirrors open state so late async replies arriving after close are ignored.
    open: bool,
    /// Bumped on every open and close to reject stale `Started` / `Windows` messages.
    open_epoch: u64,
    /// View messages that arrived before `Msg::Started` landed.
    pending_msgs: Vec<resources::Msg>,
    /// Scroll-to-top task returned by `Resources::on_close`, applied on the next open.
    pending_scroll_reset: Option<Task<resources::Msg>>,
}

impl Default for Procs {
    fn default() -> Self {
        Self {
            resources: Resources::new(),
            handle: None,
            snap: procmon::Snapshot::default(),
            windows: Vec::new(),
            list_height: DEFAULT_LIST_HEIGHT,
            open: false,
            open_epoch: 0,
            pending_msgs: Vec::new(),
            pending_scroll_reset: None,
        }
    }
}

impl Surface for Procs {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_resources_island";
    /// Content width + 14 px padding on each side (`ResourcesIsland.qml`: `cardW + 2 * pad`).
    const WIDTH: f32 = DEFAULT_WIDTH + 2.0 * PAD;
    const MAX_HEIGHT: f32 = FIXED_HEIGHT + DEFAULT_LIST_HEIGHT + 2.0 * PAD + HEIGHT_SLACK;
    const SERVICES: &'static [&'static str] = &["sys"];
    const PLACEMENT: Placement = Placement::UnderPill;
    /// OnDemand for the search field; never Exclusive (clicks outside must reach the scrim).
    const KEYBOARD: bool = true;
    /// The QML ResourcesIsland's piece (Ctrl+Shift+Esc).
    const PIECE: Option<&'static str> = Some("procs");
    const SHORTCUT: Option<(&'static str, &'static str)> = Some(("procs-toggle", "Task manager: show / hide"));

    fn max_height(&self, screen: &Screen) -> f32 {
        FIXED_HEIGHT + list_height_for(screen.height) + 2.0 * PAD + HEIGHT_SLACK
    }

    fn on_open(&mut self, shared: &Shared, screen: &Screen) -> Task<Msg> {
        self.open = true;
        self.open_epoch = self.open_epoch.wrapping_add(1);
        let epoch = self.open_epoch;
        self.handle = None;
        self.pending_msgs.clear();
        self.list_height = list_height_for(screen.height);

        // Clear stale error/ending state while keeping the last sample warm for
        // the ~0.4 s until the fresh sampler delivers its first tick.
        self.snap.error.clear();
        self.snap.ending.clear();
        self.snap.full = false;

        if shared.sv.sys.gpu.is_some() {
            self.resources.set_has_gpu(true);
        }
        self.resources.on_open();

        let mut tasks = vec![
            // `procmon::start` calls `tokio::spawn`; launch inside a future so it
            // always runs on the tokio runtime even when `on_open` is off-runtime.
            cosmic::task::future(async move {
                let handle = procmon::start(procmon::Options::default());
                Msg::Started(epoch, HandleBox::new(handle))
            }),
            fetch_windows(epoch),
            lift_view(self.resources.focus_search()),
        ];
        if let Some(reset) = self.pending_scroll_reset.take() {
            tasks.push(lift_view(reset));
        }
        Task::batch(tasks)
    }

    fn on_close(&mut self) {
        self.open = false;
        self.open_epoch = self.open_epoch.wrapping_add(1);
        self.pending_msgs.clear();
        let reset = self.resources.on_close(self.handle.as_ref().map(HandleBox::as_ref));
        self.pending_scroll_reset = Some(reset);
        // Dropping the sole HandleBox immediately closes procmon.py's stdin.
        self.handle = None;
        self.snap.ending.clear();
        self.snap.full = false;
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        let mut subs = Vec::with_capacity(2);
        if let Some(hbox) = &self.handle {
            let h = hbox.as_ref();
            let key = ProcStreamKey {
                id: h.id(),
                rx: h.rx.clone(),
                events: Mutex::new(Some(h.subscribe_events())),
            };
            subs.push(Subscription::run_with(key, procmon_stream));
        }
        subs.push(keyboard_subscription());
        Subscription::batch(subs)
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx) -> Task<Msg> {
        match msg {
            Msg::Started(epoch, hbox) => {
                // Late start arriving after close or superseded by a newer open: drop it.
                if !self.open || epoch != self.open_epoch {
                    return Task::none();
                }
                self.snap.dry_run = hbox.as_ref().dry_run();
                self.handle = Some(hbox);

                let pending = std::mem::take(&mut self.pending_msgs);
                if pending.is_empty() {
                    return Task::none();
                }
                let mut tasks = Vec::with_capacity(pending.len());
                if let Some(hbox) = &self.handle {
                    for vmsg in pending {
                        tasks.push(lift_view(self.resources.update(vmsg, hbox.as_ref(), &self.windows)));
                    }
                }
                if self.resources.take_close_request() {
                    cx.close();
                }
                Task::batch(tasks)
            }
            Msg::Snapshot(snap) => {
                if !self.open {
                    return Task::none();
                }
                let was_ready = self.snap.ready;
                let had_error = !self.snap.error.is_empty();
                let was_gpu = self.resources.has_gpu();
                self.snap = snap;

                let mut tasks = Vec::with_capacity(2);
                if let Some(hbox) = &self.handle {
                    tasks.push(lift_view(self.resources.on_snapshot_sync(&self.snap, hbox.as_ref())));
                }
                if self.snap.ready {
                    tasks.push(fetch_windows(self.open_epoch));
                }
                if self.snap.ready != was_ready
                    || (!self.snap.error.is_empty()) != had_error
                    || self.resources.has_gpu() != was_gpu
                {
                    cx.remeasure();
                }
                Task::batch(tasks)
            }
            Msg::Event(ev) => {
                if !self.open {
                    return Task::none();
                }
                lift_view(self.resources.on_event(&ev))
            }
            Msg::Windows(epoch, wins) => {
                if !self.open || epoch != self.open_epoch {
                    return Task::none();
                }
                if let Some(wins) = wins {
                    self.windows = wins;
                    self.resources.on_windows(&self.windows);
                }
                Task::none()
            }
            Msg::Escape => {
                if !self.open {
                    return Task::none();
                }
                let (consumed, task) = if let Some(hbox) = &self.handle {
                    self.resources.handle_escape(hbox.as_ref())
                } else {
                    (self.resources.escape(), Task::none())
                };
                if !consumed {
                    cx.close();
                } else {
                    cx.remeasure();
                }
                lift_view(task)
            }
            Msg::View(vmsg) => {
                if !self.open {
                    return Task::none();
                }
                let layout_change = matches!(
                    vmsg,
                    resources::Msg::SelectTab(_)
                        | resources::Msg::CycleTab(_)
                        | resources::Msg::ToggleExpand(_)
                        | resources::Msg::SearchSubmit
                );
                let Some(hbox) = &self.handle else {
                    self.pending_msgs.push(vmsg);
                    return Task::none();
                };
                let task = self.resources.update(vmsg, hbox.as_ref(), &self.windows);
                if self.resources.take_close_request() {
                    cx.close();
                } else if layout_change {
                    cx.remeasure();
                }
                lift_view(task)
            }
        }
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let content = self
            .resources
            .view(&self.snap, &self.windows, &shared.look, self.list_height)
            .map(Msg::View);
        container(content).padding(PAD).width(Length::Fill).into()
    }
}

/// App list viewport height for `screen_h` (`ResourcesIsland.qml::listH`).
fn list_height_for(screen_h: f32) -> f32 {
    let max_list_h = (screen_h - super::TOP - FIXED_HEIGHT - 2.0 * PAD - 16.0).max(MIN_LIST_HEIGHT);
    DEFAULT_LIST_HEIGHT.clamp(MIN_LIST_HEIGHT, max_list_h).round()
}

fn lift_view(task: Task<resources::Msg>) -> Task<Msg> {
    task.map(|action| action.map(Msg::View))
}

fn fetch_windows(epoch: u64) -> Task<Msg> {
    cosmic::task::future(async move {
        match procmon::read_windows().await {
            Ok(wins) => Msg::Windows(epoch, Some(wins)),
            Err(err) => {
                log::debug!("procs: failed to read Hyprland windows: {err}");
                Msg::Windows(epoch, None)
            }
        }
    })
}

/// Subscription key hashed solely by `(TypeId, handle_id)` so each open gets a
/// fresh stream without holding the `procmon::Handle` alive.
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
    ev_rx: &mut Option<broadcast::Receiver<procmon::Event>>,
) -> Result<procmon::Event, broadcast::error::RecvError> {
    match ev_rx {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

fn procmon_stream(key: &ProcStreamKey) -> impl cosmic::iced::futures::Stream<Item = Msg> + use<> {
    let mut rx = key.rx.clone();
    let mut ev_rx = key.events.lock().ok().and_then(|mut guard| guard.take());
    stream::channel(16, move |mut out: cosmic::iced::futures::channel::mpsc::Sender<Msg>| async move {
        use cosmic::iced::futures::SinkExt;

        // Forward any snapshot or startup error already published before the stream mounted.
        let initial = rx.borrow_and_update().clone();
        if (initial.ready || !initial.error.is_empty()) && out.send(Msg::Snapshot(initial)).await.is_err() {
            return;
        }

        let mut snap_open = true;
        let mut ev_open = ev_rx.is_some();
        while snap_open || ev_open {
            tokio::select! {
                res = rx.changed(), if snap_open => {
                    match res {
                        Ok(()) => {
                            let snap = rx.borrow_and_update().clone();
                            if out.send(Msg::Snapshot(snap)).await.is_err() {
                                return;
                            }
                        }
                        Err(_) => snap_open = false,
                    }
                }
                res = recv_event(&mut ev_rx), if ev_open => {
                    match res {
                        Ok(ev) => {
                            // `Event::Sampled` duplicates the watch snapshot; forward action results only.
                            if !matches!(ev, procmon::Event::Sampled)
                                && out.send(Msg::Event(ev)).await.is_err()
                            {
                                return;
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {}
                        Err(broadcast::error::RecvError::Closed) => ev_open = false,
                    }
                }
            }
        }
    })
}

fn keyboard_subscription() -> Subscription<Msg> {
    event::listen_with(|ev, status, _| {
        let IcedEvent::Keyboard(keyboard::Event::KeyPressed { key, modifiers, repeat, .. }) = ev else {
            return None;
        };
        let no_mod = !modifiers.control() && !modifiers.alt() && !modifiers.logo();
        match key.as_ref() {
            Key::Named(Named::Escape) => Some(Msg::Escape),
            Key::Named(Named::ArrowDown) if no_mod && !modifiers.shift() => {
                Some(Msg::View(resources::Msg::MoveSelection(1)))
            }
            Key::Named(Named::ArrowUp) if no_mod && !modifiers.shift() => {
                Some(Msg::View(resources::Msg::MoveSelection(-1)))
            }
            // The search input's `.on_tab` already emits `CycleTab(1)` when focused.
            Key::Named(Named::Tab) if status == event::Status::Ignored && no_mod => {
                Some(Msg::View(resources::Msg::CycleTab(if modifiers.shift() { -1 } else { 1 })))
            }
            Key::Named(Named::Delete) if !repeat && no_mod && !modifiers.shift() => {
                Some(Msg::View(resources::Msg::DeleteSelected))
            }
            Key::Named(Named::Enter) if status == event::Status::Ignored && no_mod && !modifiers.shift() => {
                Some(Msg::View(resources::Msg::SearchSubmit))
            }
            _ => None,
        }
    })
}
