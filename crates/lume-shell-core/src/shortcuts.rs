// SPDX-License-Identifier: GPL-3.0-or-later
//! Hyprland global shortcuts (`hyprland-global-shortcuts-v1`).
//!
//! Registers shortcuts under `appid = "lume"` (bound in Hyprland as
//! `global, lume:<name>`) on a dedicated Wayland connection and thread, because
//! the iced/sctk event loop owns the main Wayland connection and does not
//! expose a hook for compositor-specific protocols.
//!
//! Dropping the `Registration` lets go of every name at once (the connection
//! closes), so the QML shell can take a piece's shortcut back. A name another
//! client holds is retried for a few seconds first: in a hand-over (a piece
//! added to settings.json `rust_owns`) the QML shell lets go a moment after.

use std::collections::HashSet;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use wayland_backend::client::WaylandError;
use wayland_client::{
    Connection, Dispatch, DispatchError, EventQueue, QueueHandle,
    globals::{BindError, GlobalListContents, registry_queue_init},
    protocol::wl_registry,
};

const APP_ID: &str = "lume";

#[allow(
    dead_code,
    non_camel_case_types,
    non_upper_case_globals,
    unused_imports,
    unused_unsafe,
    unused_variables,
    clippy::all
)]
mod protocol {
    use wayland_client;
    use wayland_client::protocol::*;

    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        wayland_scanner::generate_interfaces!("./protocols/hyprland-global-shortcuts-v1.xml");
    }
    use self::__interfaces::*;

    wayland_scanner::generate_client_code!("./protocols/hyprland-global-shortcuts-v1.xml");
}

use self::protocol::{
    hyprland_global_shortcut_v1::{self, HyprlandGlobalShortcutV1},
    hyprland_global_shortcuts_manager_v1::{self, HyprlandGlobalShortcutsManagerV1},
};

/// A Hyprland global shortcut to register under `lume:<name>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortcut {
    pub name: String,
    pub description: String,
}

/// Press or release of a registered `lume:<name>` shortcut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Pressed(String),
    Released(String),
}

/// Live shortcuts: their presses and releases in `events`. Dropping it
/// unregisters them all, at once.
pub struct Registration {
    pub events: mpsc::UnboundedReceiver<Event>,
    stop: Option<Arc<OwnedFd>>,
}

impl Drop for Registration {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            let _ = rustix::io::write(stop, &1u64.to_ne_bytes());
        }
    }
}

/// How long a name another client holds is retried, and how often.
const TAKEN_RETRIES: u32 = 20;
const TAKEN_WAIT: Duration = Duration::from_millis(500);

/// Registers each shortcut under appid `"lume"` on its own Wayland connection,
/// on a dedicated thread, and sends every press/release. Returns immediately;
/// the thread lives until the `Registration` is dropped.
pub fn spawn(shortcuts: Vec<Shortcut>) -> Registration {
    let (tx, events) = mpsc::unbounded_channel();
    if shortcuts.is_empty() {
        return Registration { events, stop: None };
    }
    let stop = match rustix::event::eventfd(0, rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK) {
        Ok(fd) => Arc::new(fd),
        Err(err) => {
            log::warn!("shortcuts: no eventfd ({err}); global shortcuts disabled");
            return Registration { events, stop: None };
        }
    };

    let thread_stop = stop.clone();
    let spawn_res = std::thread::Builder::new()
        .name("lume-shortcuts".into())
        .spawn(move || run(shortcuts, tx, &thread_stop));

    if let Err(err) = spawn_res {
        log::warn!("shortcuts: failed to spawn Wayland thread: {err}");
    }

    Registration { events, stop: Some(stop) }
}

/// Waits up to `timeout` (None = forever) for the stop signal.
fn stopped(stop: &OwnedFd, timeout: Option<Duration>) -> bool {
    let ts = timeout.map(|t| rustix::event::Timespec { tv_sec: t.as_secs() as _, tv_nsec: t.subsec_nanos() as _ });
    let mut fds = [rustix::event::PollFd::new(stop, rustix::event::PollFlags::IN)];
    matches!(rustix::event::poll(&mut fds, ts.as_ref()), Ok(n) if n > 0)
}

struct State {
    tx: mpsc::UnboundedSender<Event>,
    closed: bool,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for State {
    fn event(
        _state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<HyprlandGlobalShortcutsManagerV1, ()> for State {
    fn event(
        _state: &mut Self,
        _proxy: &HyprlandGlobalShortcutsManagerV1,
        _event: hyprland_global_shortcuts_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<HyprlandGlobalShortcutV1, String> for State {
    fn event(
        state: &mut Self,
        _proxy: &HyprlandGlobalShortcutV1,
        event: hyprland_global_shortcut_v1::Event,
        name: &String,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let ev = match event {
            hyprland_global_shortcut_v1::Event::Pressed { .. } => Event::Pressed(name.clone()),
            hyprland_global_shortcut_v1::Event::Released { .. } => Event::Released(name.clone()),
        };
        if state.tx.send(ev).is_err() {
            state.closed = true;
        }
    }
}

/// Throwaway dispatch state used while probing individual names after an
/// `already_taken` collision, so no events leak before final registration.
struct ProbeState;

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for ProbeState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        _event: wl_registry::Event,
        _data: &GlobalListContents,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<HyprlandGlobalShortcutsManagerV1, ()> for ProbeState {
    fn event(
        _state: &mut Self,
        _proxy: &HyprlandGlobalShortcutsManagerV1,
        _event: hyprland_global_shortcuts_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<HyprlandGlobalShortcutV1, ()> for ProbeState {
    fn event(
        _state: &mut Self,
        _proxy: &HyprlandGlobalShortcutV1,
        _event: hyprland_global_shortcut_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

enum ConnectOutcome<S> {
    Connected {
        conn: Connection,
        queue: EventQueue<S>,
        manager: HyprlandGlobalShortcutsManagerV1,
    },
    NoGlobal,
    Failed(String),
}

fn connect_and_bind<S>() -> ConnectOutcome<S>
where
    S: Dispatch<wl_registry::WlRegistry, GlobalListContents>
        + Dispatch<HyprlandGlobalShortcutsManagerV1, ()>
        + 'static,
{
    let conn = match Connection::connect_to_env() {
        Ok(c) => c,
        Err(err) => return ConnectOutcome::Failed(err.to_string()),
    };

    let (globals, queue) = match registry_queue_init::<S>(&conn) {
        Ok(pair) => pair,
        Err(err) => return ConnectOutcome::Failed(err.to_string()),
    };

    let qh = queue.handle();
    match globals.bind::<HyprlandGlobalShortcutsManagerV1, _, _>(&qh, 1..=1, ()) {
        Ok(manager) => ConnectOutcome::Connected { conn, queue, manager },
        Err(BindError::NotPresent) => ConnectOutcome::NoGlobal,
        Err(err) => ConnectOutcome::Failed(err.to_string()),
    }
}

enum BatchOutcome {
    Ready {
        conn: Connection,
        queue: EventQueue<State>,
        manager: HyprlandGlobalShortcutsManagerV1,
        handles: Vec<HyprlandGlobalShortcutV1>,
    },
    AlreadyTaken,
    Stop,
}

fn try_register_batch(shortcuts: &[Shortcut], state: &mut State) -> BatchOutcome {
    let (conn, mut queue, manager) = match connect_and_bind::<State>() {
        ConnectOutcome::Connected { conn, queue, manager } => (conn, queue, manager),
        ConnectOutcome::NoGlobal => {
            log::info!(
                "shortcuts: compositor does not advertise hyprland_global_shortcuts_manager_v1; global shortcuts disabled"
            );
            return BatchOutcome::Stop;
        }
        ConnectOutcome::Failed(err) => {
            log::warn!("shortcuts: failed to connect to Wayland: {err}");
            return BatchOutcome::Stop;
        }
    };

    let qh = queue.handle();
    let handles: Vec<HyprlandGlobalShortcutV1> = shortcuts
        .iter()
        .map(|s| {
            manager.register_shortcut(
                s.name.clone(),
                APP_ID.to_string(),
                s.description.clone(),
                String::new(),
                &qh,
                s.name.clone(),
            )
        })
        .collect();

    match queue.roundtrip(state) {
        Ok(_) => BatchOutcome::Ready { conn, queue, manager, handles },
        Err(err) if is_already_taken(&err) => BatchOutcome::AlreadyTaken,
        Err(err) => {
            log::warn!("shortcuts: registration roundtrip failed: {err}");
            BatchOutcome::Stop
        }
    }
}

/// Probes each shortcut individually so that an `already_taken` protocol error
/// (which is fatal to the Wayland connection that triggered it) only discards
/// the conflicting name and lets the remaining names be registered cleanly.
fn probe_available(shortcuts: &[Shortcut], tx: &mpsc::UnboundedSender<Event>) -> Vec<Shortcut> {
    let mut available = Vec::with_capacity(shortcuts.len());
    let mut probe: Option<(
        Connection,
        EventQueue<ProbeState>,
        HyprlandGlobalShortcutsManagerV1,
    )> = None;
    let mut probe_state = ProbeState;

    for s in shortcuts {
        if tx.is_closed() {
            return Vec::new();
        }

        if probe.is_none() {
            match connect_and_bind::<ProbeState>() {
                ConnectOutcome::Connected { conn, queue, manager } => {
                    probe = Some((conn, queue, manager));
                }
                ConnectOutcome::NoGlobal => {
                    log::info!(
                        "shortcuts: compositor does not advertise hyprland_global_shortcuts_manager_v1; global shortcuts disabled"
                    );
                    return Vec::new();
                }
                ConnectOutcome::Failed(err) => {
                    log::warn!("shortcuts: failed to reconnect while probing shortcuts: {err}");
                    return Vec::new();
                }
            }
        }

        let (conn, mut queue, manager) = probe.take().unwrap();
        let qh = queue.handle();
        let handle = manager.register_shortcut(
            s.name.clone(),
            APP_ID.to_string(),
            s.description.clone(),
            String::new(),
            &qh,
            (),
        );

        match queue.roundtrip(&mut probe_state) {
            Ok(_) => {
                // Free the name immediately so the final connection can claim it.
                handle.destroy();
                if queue.roundtrip(&mut probe_state).is_ok() {
                    probe = Some((conn, queue, manager));
                }
                available.push(s.clone());
            }
            Err(err) if is_already_taken(&err) => {
                // Protocol errors terminate the probe connection; leave `probe` as None.
                log::warn!(
                    "shortcuts: {APP_ID}:{} is already registered by another client, skipping",
                    s.name
                );
            }
            Err(err) => {
                log::warn!("shortcuts: failed to register {APP_ID}:{}: {err}", s.name);
            }
        }
    }

    available
}

fn run(shortcuts: Vec<Shortcut>, tx: mpsc::UnboundedSender<Event>, stop: &OwnedFd) {
    let mut state = State { tx, closed: false };
    let mut remaining = dedup_shortcuts(shortcuts);
    let mut tries = 0;

    loop {
        if remaining.is_empty() || state.closed || state.tx.is_closed() || stopped(stop, Some(Duration::ZERO)) {
            return;
        }

        match try_register_batch(&remaining, &mut state) {
            BatchOutcome::Ready { conn, queue, manager, handles } => {
                run_event_loop(conn, queue, manager, handles, &mut state, stop);
                return;
            }
            // Held by another client: in a hand-over the QML shell lets go
            // a moment later. Retry the whole batch for a while.
            BatchOutcome::AlreadyTaken if tries < TAKEN_RETRIES => {
                tries += 1;
                if stopped(stop, Some(TAKEN_WAIT)) {
                    return;
                }
            }
            BatchOutcome::AlreadyTaken => {
                let prev_len = remaining.len();
                remaining = probe_available(&remaining, &state.tx);
                if remaining.len() == prev_len {
                    log::warn!(
                        "shortcuts: shortcut conflict persisted after probing, stopping"
                    );
                    return;
                }
            }
            BatchOutcome::Stop => return,
        }
    }
}

fn run_event_loop(
    conn: Connection,
    mut queue: EventQueue<State>,
    manager: HyprlandGlobalShortcutsManagerV1,
    handles: Vec<HyprlandGlobalShortcutV1>,
    state: &mut State,
    stop: &OwnedFd,
) {
    // blocking_dispatch, but also woken by the stop signal.
    'outer: loop {
        if state.closed || state.tx.is_closed() {
            break;
        }
        if let Err(err) = queue.dispatch_pending(state) {
            log::warn!("shortcuts: Wayland event loop ended: {err}");
            break;
        }
        if let Err(err) = conn.flush() {
            log::warn!("shortcuts: Wayland flush failed: {err}");
            break;
        }
        let Some(guard) = queue.prepare_read() else { continue };
        loop {
            let (wl, st) = {
                let wl_fd = guard.connection_fd();
                let mut fds = [
                    rustix::event::PollFd::from_borrowed_fd(wl_fd, rustix::event::PollFlags::IN),
                    rustix::event::PollFd::new(stop, rustix::event::PollFlags::IN),
                ];
                match rustix::event::poll(&mut fds, None) {
                    Ok(_) => (!fds[0].revents().is_empty(), !fds[1].revents().is_empty()),
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(err) => {
                        log::warn!("shortcuts: poll failed: {err}");
                        break 'outer;
                    }
                }
            };
            if st {
                break 'outer;
            }
            if wl {
                if let Err(err) = guard.read() {
                    log::warn!("shortcuts: Wayland read failed: {err}");
                    break 'outer;
                }
                break;
            }
        }
    }

    for handle in handles {
        handle.destroy();
    }
    manager.destroy();
    let _ = conn.flush();
}

fn dedup_shortcuts(shortcuts: Vec<Shortcut>) -> Vec<Shortcut> {
    let mut seen = HashSet::with_capacity(shortcuts.len());
    let mut out = Vec::with_capacity(shortcuts.len());
    for s in shortcuts {
        if seen.insert(s.name.clone()) {
            out.push(s);
        } else {
            log::warn!(
                "shortcuts: duplicate shortcut {APP_ID}:{} in registration list, ignoring",
                s.name
            );
        }
    }
    out
}

fn is_already_taken(err: &DispatchError) -> bool {
    matches!(
        err,
        DispatchError::Backend(WaylandError::Protocol(p))
            if p.object_interface == "hyprland_global_shortcuts_manager_v1"
                && p.code == hyprland_global_shortcuts_manager_v1::Error::AlreadyTaken as u32
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wayland_backend::protocol::ProtocolError;
    use wayland_client::Proxy;

    #[test]
    fn dedup_preserves_order_and_first_entry() {
        let input = vec![
            Shortcut { name: "a".into(), description: "first a".into() },
            Shortcut { name: "b".into(), description: "first b".into() },
            Shortcut { name: "a".into(), description: "second a".into() },
            Shortcut { name: "c".into(), description: "first c".into() },
        ];
        let out = dedup_shortcuts(input);
        assert_eq!(
            out,
            vec![
                Shortcut { name: "a".into(), description: "first a".into() },
                Shortcut { name: "b".into(), description: "first b".into() },
                Shortcut { name: "c".into(), description: "first c".into() },
            ]
        );
    }

    #[test]
    fn detects_already_taken_protocol_error() {
        let taken = DispatchError::Backend(WaylandError::Protocol(ProtocolError {
            code: 0,
            object_id: 3,
            object_interface: "hyprland_global_shortcuts_manager_v1".into(),
            message: "already taken".into(),
        }));
        assert!(is_already_taken(&taken));

        let wrong_code = DispatchError::Backend(WaylandError::Protocol(ProtocolError {
            code: 1,
            object_id: 3,
            object_interface: "hyprland_global_shortcuts_manager_v1".into(),
            message: "other".into(),
        }));
        assert!(!is_already_taken(&wrong_code));

        let wrong_iface = DispatchError::Backend(WaylandError::Protocol(ProtocolError {
            code: 0,
            object_id: 1,
            object_interface: "wl_display".into(),
            message: "invalid object".into(),
        }));
        assert!(!is_already_taken(&wrong_iface));
    }

    #[test]
    fn empty_spawn_closes_immediately() {
        let mut reg = spawn(Vec::new());
        let rx = &mut reg.events;
        assert!(rx.try_recv().is_err());
        assert!(rx.is_closed());
    }

    #[test]
    fn generated_interfaces_match_protocol_names() {
        assert_eq!(
            HyprlandGlobalShortcutsManagerV1::interface().name,
            "hyprland_global_shortcuts_manager_v1"
        );
        assert_eq!(
            HyprlandGlobalShortcutV1::interface().name,
            "hyprland_global_shortcut_v1"
        );
    }
}
