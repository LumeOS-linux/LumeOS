// SPDX-License-Identifier: GPL-3.0-or-later
//! The Wayland side, on a thread of its own: `ext_idle_notifier_v1` (one
//! notification per timeout, which the compositor holds back while a
//! surface inhibits idle) and `zwlr_output_power_manager_v1` (screens off
//! and on).
//!
//! The thread blocks in `poll` on the Wayland socket and on a wake pipe the
//! main side writes to after queueing a command.

use std::collections::HashMap;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::mpsc;

use tokio::sync::mpsc::UnboundedSender;
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_output, wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::{ext_idle_notification_v1, ext_idle_notifier_v1};
use wayland_protocols_wlr::output_power_management::v1::client::{zwlr_output_power_manager_v1, zwlr_output_power_v1};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    /// Timeout `n` (index into the last `Arm`) went idle.
    Idle(usize),
    /// Input again after timeout `n` went idle.
    Resumed(usize),
    /// The compositor went away.
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cmd {
    /// Replace every notification with these timeouts (ms); empty disarms.
    Arm(Vec<u32>),
    ScreensOff,
    ScreensOn,
}

/// The main side's handle: queue a command and wake the thread.
pub struct Handle {
    tx: mpsc::Sender<Cmd>,
    wake: OwnedFd,
}

impl Handle {
    pub fn send(&self, cmd: Cmd) {
        if self.tx.send(cmd).is_ok() {
            let b = [1u8];
            unsafe { libc::write(self.wake.as_raw_fd(), b.as_ptr().cast(), 1) };
        }
    }
}

struct Output {
    output: wl_output::WlOutput,
    power: Option<zwlr_output_power_v1::ZwlrOutputPowerV1>,
}

struct State {
    seat: Option<wl_seat::WlSeat>,
    notifier: ext_idle_notifier_v1::ExtIdleNotifierV1,
    power: Option<zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1>,
    outputs: HashMap<u32, Output>,
    notes: Vec<ext_idle_notification_v1::ExtIdleNotificationV1>,
    generation: u32,
    events: UnboundedSender<Event>,
}

/// Connects and starts the thread. Errors when there is no compositor or it
/// has no `ext_idle_notifier_v1`.
pub fn start(events: UnboundedSender<Event>) -> Result<Handle, String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("wayland: {e}"))?;
    let (globals, mut queue) = registry_queue_init::<State>(&conn).map_err(|e| format!("wayland registry: {e}"))?;
    let qh = queue.handle();
    let notifier: ext_idle_notifier_v1::ExtIdleNotifierV1 =
        globals.bind(&qh, 1..=1, ()).map_err(|_| "the compositor has no ext_idle_notifier_v1".to_string())?;
    let seat: Option<wl_seat::WlSeat> = globals.bind(&qh, 1..=1, ()).ok();
    let power: Option<zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1> = globals.bind(&qh, 1..=1, ()).ok();
    if power.is_none() {
        eprintln!("lume-idle: no zwlr_output_power_manager_v1: screens will not be turned off");
    }
    let mut state = State { seat, notifier, power, outputs: HashMap::new(), notes: Vec::new(), generation: 0, events };
    globals.contents().with_list(|list| {
        for g in list {
            if g.interface == wl_output::WlOutput::interface().name {
                state.add_output(globals.registry(), &qh, g.name, g.version);
            }
        }
    });
    if state.seat.is_none() {
        return Err("the compositor has no wl_seat".into());
    }

    let mut fds = [0i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) } != 0 {
        return Err(format!("pipe: {}", std::io::Error::last_os_error()));
    }
    let (wake_r, wake_w) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
    let (tx, rx) = mpsc::channel();

    std::thread::Builder::new()
        .name("lume-idle-wl".into())
        .spawn(move || {
            if let Err(e) = run(&conn, &mut queue, &mut state, &rx, &wake_r) {
                eprintln!("lume-idle: wayland: {e}");
            }
            let _ = state.events.send(Event::Gone);
        })
        .map_err(|e| format!("thread: {e}"))?;
    Ok(Handle { tx, wake: wake_w })
}

fn run(
    conn: &Connection,
    queue: &mut EventQueue<State>,
    state: &mut State,
    rx: &mpsc::Receiver<Cmd>,
    wake: &OwnedFd,
) -> Result<(), String> {
    let qh = queue.handle();
    loop {
        while let Ok(cmd) = rx.try_recv() {
            state.apply(cmd, &qh);
        }
        queue.dispatch_pending(state).map_err(|e| e.to_string())?;
        conn.flush().map_err(|e| e.to_string())?;
        let Some(guard) = queue.prepare_read() else { continue };
        let mut fds = [
            libc::pollfd { fd: guard.connection_fd().as_raw_fd(), events: libc::POLLIN, revents: 0 },
            libc::pollfd { fd: wake.as_raw_fd(), events: libc::POLLIN, revents: 0 },
        ];
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, -1) };
        if n < 0 {
            let err = std::io::Error::last_os_error();
            if err.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(format!("poll: {err}"));
        }
        if fds[0].revents != 0 {
            guard.read().map_err(|e| e.to_string())?;
        } else {
            drop(guard);
        }
        if fds[1].revents != 0 {
            let mut buf = [0u8; 64];
            while unsafe { libc::read(wake.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) } > 0 {}
        }
    }
}

impl State {
    fn add_output(&mut self, registry: &wl_registry::WlRegistry, qh: &QueueHandle<State>, name: u32, version: u32) {
        let output: wl_output::WlOutput = registry.bind(name, version.min(4), qh, ());
        self.outputs.insert(name, Output { output, power: None });
    }

    fn remove_output(&mut self, name: u32) {
        if let Some(o) = self.outputs.remove(&name) {
            if let Some(p) = o.power {
                p.destroy();
            }
            if o.output.version() >= 3 {
                o.output.release();
            }
        }
    }

    fn apply(&mut self, cmd: Cmd, qh: &QueueHandle<State>) {
        match cmd {
            Cmd::Arm(timeouts) => {
                for n in self.notes.drain(..) {
                    n.destroy();
                }
                self.generation = self.generation.wrapping_add(1);
                let Some(seat) = self.seat.as_ref() else { return };
                for (i, ms) in timeouts.into_iter().enumerate() {
                    let note = self.notifier.get_idle_notification(ms.max(1), seat, qh, (self.generation, i));
                    self.notes.push(note);
                }
            }
            Cmd::ScreensOff | Cmd::ScreensOn => {
                let Some(mgr) = self.power.as_ref() else { return };
                let mode = if cmd == Cmd::ScreensOff {
                    zwlr_output_power_v1::Mode::Off
                } else {
                    zwlr_output_power_v1::Mode::On
                };
                for (name, o) in self.outputs.iter_mut() {
                    let p = o.power.get_or_insert_with(|| mgr.get_output_power(&o.output, qh, *name));
                    p.set_mode(mode);
                }
            }
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } if interface == wl_output::WlOutput::interface().name => {
                state.add_output(registry, qh, name, version);
            }
            wl_registry::Event::GlobalRemove { name } => state.remove_output(name),
            _ => {}
        }
    }
}

impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, (u32, usize)> for State {
    fn event(
        state: &mut Self,
        _: &ext_idle_notification_v1::ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        &(generation, i): &(u32, usize),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if generation != state.generation {
            return;
        }
        let ev = match event {
            ext_idle_notification_v1::Event::Idled => Event::Idle(i),
            ext_idle_notification_v1::Event::Resumed => Event::Resumed(i),
            _ => return,
        };
        let _ = state.events.send(ev);
    }
}

impl Dispatch<zwlr_output_power_v1::ZwlrOutputPowerV1, u32> for State {
    fn event(
        state: &mut Self,
        proxy: &zwlr_output_power_v1::ZwlrOutputPowerV1,
        event: zwlr_output_power_v1::Event,
        name: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        if let zwlr_output_power_v1::Event::Failed = event {
            proxy.destroy();
            if let Some(o) = state.outputs.get_mut(name) {
                o.power = None;
            }
        }
    }
}

macro_rules! ignore_events {
    ($($t:ty),*) => {$(
        impl Dispatch<$t, ()> for State {
            fn event(_: &mut Self, _: &$t, _: <$t as Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
        }
    )*};
}

ignore_events!(
    wl_seat::WlSeat,
    wl_output::WlOutput,
    ext_idle_notifier_v1::ExtIdleNotifierV1,
    zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1
);
