// SPDX-License-Identifier: GPL-3.0-or-later
//! "Automatic lock is not running": one notification when the screen would
//! no longer lock by itself.
//!
//! lume-idle is what locks the screen after a while; if it is gone, nothing
//! does, and nothing says so. It owns `org.freedesktop.ScreenSaver` on the
//! session bus while it runs, so its life is that name's owner (the
//! `NameOwnerChanged` signal: nothing polled), the owner checked to be
//! `lume-idle` once each time it changes.
//!
//! The notification goes out once [`ABSENT_FOR`] after it went (or after the
//! bar started, lume-idle may come up after it), so the session's restarter
//! (`_KEEP_UP` in lume-session-comp: 1 s, or 30 s after five falls in a
//! minute) has time to bring it back and a restart says nothing. Only in a
//! lume-comp session with lume-idle installed (without it the session runs
//! swayidle), the automatic lock on (`idle.toml`'s lock timeout), and nothing
//! keeping the screen awake on purpose (Always Active, a logind "idle"
//! inhibitor such as a video player's): then the lock not coming is wanted.
//! Right before saying it, a `lume-idle` of this user in `/proc` counts as
//! running: it locks without the name if another program holds it.
//! Once per absence: not again until lume-idle came back and went again. It
//! is closed when lume-idle comes back.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::sync::watch;

/// How long lume-idle may be away before the notification.
/// Past the restarter's 30 s pause after five falls in a minute, so that one
/// does not flash it either.
pub const ABSENT_FOR: Duration = Duration::from_secs(35);
/// How often the conditions are read again while lume-idle is away.
const RECHECK: Duration = Duration::from_secs(5);

pub const SUMMARY: &str = "Automatic lock is not running";
/// lume-comp's lock shortcut (`KeybindAction::LockSession`: Super+Shift+N).
pub const BODY: &str = "The screen won't lock by itself. Lock it with Super+Shift+N.";

const SCREENSAVER: &str = "org.freedesktop.ScreenSaver";
const IDLE_COMM: &str = "lume-idle";
const NOTIF_DEST: &str = "org.freedesktop.Notifications";
const NOTIF_PATH: &str = "/org/freedesktop/Notifications";

/// What may keep the notification away while lume-idle is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wanted {
    /// The session is lume-comp's.
    pub lume_comp: bool,
    /// lume-idle is installed (without it the session's idle is swayidle's).
    pub installed: bool,
    /// The automatic lock is on (`idle.toml`: a lock timeout).
    pub lock_on: bool,
    /// Something keeps the screen awake on purpose (Always Active, an idle inhibitor).
    pub kept_awake: bool,
}

impl Wanted {
    fn warns(self) -> bool {
        self.lume_comp && self.installed && self.lock_on && !self.kept_awake
    }
}

/// What to do with the notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Act {
    Nothing,
    Show,
    /// Close the one shown (its id).
    Close(u32),
}

/// The watch, apart from D-Bus.
#[derive(Debug, Default)]
pub struct Watch {
    /// Since when lume-idle is away.
    gone_since: Option<Instant>,
    /// Already said for this absence.
    said: bool,
    /// The notification on screen or in the list (its id).
    shown: Option<u32>,
}

impl Watch {
    /// lume-idle's state, and the conditions, now.
    pub fn step(&mut self, alive: bool, wanted: Wanted, now: Instant) -> Act {
        if alive {
            self.gone_since = None;
            self.said = false;
            return self.shown.take().map_or(Act::Nothing, Act::Close);
        }
        let since = *self.gone_since.get_or_insert(now);
        if !wanted.warns() {
            // Kept awake on purpose, or the lock turned off: nothing to say.
            return self.shown.take().map_or(Act::Nothing, Act::Close);
        }
        if !self.said && now.saturating_duration_since(since) >= ABSENT_FOR {
            self.said = true;
            return Act::Show;
        }
        Act::Nothing
    }

    /// The notification went out with this id.
    pub fn shown(&mut self, id: u32) {
        self.shown = Some(id);
    }

    /// Whether lume-idle is away and the notification not said yet: worth looking again.
    pub fn waiting(&self) -> bool {
        self.gone_since.is_some() && !self.said
    }
}

/// Nothing to show: the service's output is its notification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct State;

/// For the bar's `services!` list. Dropping the receiver stops the task.
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State);
    tokio::spawn(async move {
        tokio::select! {
            () = tx.closed() => {}
            () = run() => {}
        }
    });
    rx
}

async fn run() {
    if !crate::hypr::is_lume_comp() {
        // Another compositor's session: its own locker, not lume-idle.
        return std::future::pending().await;
    }
    let Ok(conn) = zbus::Connection::session().await else {
        log::warn!("autolock: session bus unavailable");
        return std::future::pending().await;
    };
    let Ok(bus) = zbus::fdo::DBusProxy::new(&conn).await else { return std::future::pending().await };
    let Ok(mut changes) = bus.receive_name_owner_changed_with_args(&[(0, SCREENSAVER)]).await else {
        log::warn!("autolock: cannot watch {SCREENSAVER}");
        return std::future::pending().await;
    };
    let mut alive = idle_owns(&bus).await;
    let mut w = Watch::default();
    loop {
        let mut act = w.step(alive, wanted().await, Instant::now());
        if act == Act::Show && idle_running() {
            // Running without the name (another program holds it): it still locks.
            act = w.step(true, wanted().await, Instant::now());
        }
        match act {
            Act::Nothing => {}
            Act::Show => {
                log::warn!("autolock: lume-idle away for {}s: the screen will not lock by itself", ABSENT_FOR.as_secs());
                if let Some(id) = notify(&conn).await {
                    w.shown(id);
                }
            }
            Act::Close(id) => close(&conn, id).await,
        }
        let recheck = async {
            if w.waiting() { tokio::time::sleep(RECHECK).await } else { std::future::pending().await }
        };
        tokio::select! {
            change = changes.next() => {
                if change.is_none() { return std::future::pending().await }
                alive = idle_owns(&bus).await;
            }
            () = recheck => {}
        }
    }
}

/// Whether lume-idle owns the ScreenSaver name now.
async fn idle_owns(bus: &zbus::fdo::DBusProxy<'_>) -> bool {
    let Ok(name) = zbus::names::BusName::try_from(SCREENSAVER) else { return false };
    let Ok(owner) = bus.get_name_owner(name).await else { return false };
    let Ok(pid) = bus.get_connection_unix_process_id(owner.into_inner().into()).await else { return false };
    std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.trim() == IDLE_COMM)
}

/// A `lume-idle` process of this user, read from `/proc` once, right before saying it.
fn idle_running() -> bool {
    let me = unsafe { libc::getuid() };
    let Ok(dir) = std::fs::read_dir("/proc") else { return false };
    dir.flatten().any(|e| {
        let p = e.path();
        e.file_name().to_str().is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit()))
            && std::fs::read_to_string(p.join("comm")).is_ok_and(|c| c.trim() == IDLE_COMM)
            && std::os::unix::fs::MetadataExt::uid(&match std::fs::metadata(&p) { Ok(m) => m, Err(_) => return false }) == me
    })
}

/// Whether lume-idle is installed: on PATH or in ~/.local/bin, where the session looks.
fn idle_installed() -> bool {
    let mut dirs: Vec<std::path::PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(std::path::Path::new(&home).join(".local/bin"));
    }
    dirs.iter().any(|d| d.join(IDLE_COMM).is_file())
}

/// The conditions, read when they matter (lume-idle away): nothing watched meanwhile.
async fn wanted() -> Wanted {
    let lock_on = match std::fs::read_to_string(lume_settings_core::idle::path()) {
        Ok(s) => lume_settings_core::idle::parse(&s).map(|c| c.idle.lock > 0).unwrap_or(true),
        Err(_) => lume_settings_core::idle::DEFAULT_IDLE.lock > 0,
    };
    let always_active = lume_settings_core::store::Store::open(lume_settings_core::store::default_path()).bool("always_active", false);
    Wanted { lume_comp: true, installed: idle_installed(), lock_on, kept_awake: always_active || idle_inhibited().await }
}

/// A logind "idle" inhibitor (a video player, `systemd-inhibit --what=idle`).
async fn idle_inhibited() -> bool {
    let Ok(sys) = zbus::Connection::system().await else { return false };
    let Ok(mgr) = zbus::Proxy::new(&sys, "org.freedesktop.login1", "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await
    else {
        return false;
    };
    mgr.get_property::<String>("BlockInhibited").await.is_ok_and(|w| w.split(':').any(|k| k == "idle"))
}

async fn notify(conn: &zbus::Connection) -> Option<u32> {
    let mut hints: HashMap<&str, zbus::zvariant::Value<'_>> = HashMap::new();
    hints.insert("urgency", zbus::zvariant::Value::from(1u8));
    hints.insert("suppress-sound", zbus::zvariant::Value::from(true));
    let actions: &[&str] = &[];
    let reply = conn
        .call_method(
            Some(NOTIF_DEST),
            NOTIF_PATH,
            Some(NOTIF_DEST),
            "Notify",
            &("System", 0u32, "system-lock-screen", SUMMARY, BODY, actions, hints, -1i32),
        )
        .await;
    match reply.and_then(|m| m.body().deserialize::<u32>()) {
        Ok(id) => Some(id),
        Err(err) => {
            log::warn!("autolock: Notify failed: {err}");
            None
        }
    }
}

async fn close(conn: &zbus::Connection, id: u32) {
    if let Err(err) = conn.call_method(Some(NOTIF_DEST), NOTIF_PATH, Some(NOTIF_DEST), "CloseNotification", &(id,)).await {
        log::debug!("autolock: CloseNotification failed: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: Wanted = Wanted { lume_comp: true, installed: true, lock_on: true, kept_awake: false };

    /// A common restart (back before ABSENT_FOR) says nothing.
    #[test]
    fn a_short_absence_says_nothing() {
        let t = Instant::now();
        let mut w = Watch::default();
        assert_eq!(w.step(true, ON, t), Act::Nothing);
        assert_eq!(w.step(false, ON, t), Act::Nothing);
        assert_eq!(w.step(false, ON, t + ABSENT_FOR - Duration::from_secs(1)), Act::Nothing);
        assert_eq!(w.step(true, ON, t + ABSENT_FOR - Duration::from_millis(500)), Act::Nothing);
        assert_eq!(w.step(true, ON, t + ABSENT_FOR * 3), Act::Nothing);
    }

    /// Away for ABSENT_FOR: said once, not again while still away; closed when it comes back.
    #[test]
    fn said_once_and_closed_when_it_comes_back() {
        let t = Instant::now();
        let mut w = Watch::default();
        assert_eq!(w.step(false, ON, t), Act::Nothing);
        assert_eq!(w.step(false, ON, t + ABSENT_FOR), Act::Show);
        w.shown(7);
        assert_eq!(w.step(false, ON, t + ABSENT_FOR * 2), Act::Nothing);
        assert_eq!(w.step(false, ON, t + ABSENT_FOR * 20), Act::Nothing);
        assert!(!w.waiting());
        assert_eq!(w.step(true, ON, t + ABSENT_FOR * 21), Act::Close(7));
        assert_eq!(w.step(true, ON, t + ABSENT_FOR * 22), Act::Nothing);
    }

    /// Back and gone again: a new absence, said again after its own ABSENT_FOR.
    #[test]
    fn gone_again_is_said_again() {
        let t = Instant::now();
        let mut w = Watch::default();
        w.step(false, ON, t);
        assert_eq!(w.step(false, ON, t + ABSENT_FOR), Act::Show);
        w.shown(1);
        assert_eq!(w.step(true, ON, t + ABSENT_FOR * 2), Act::Close(1));
        let t2 = t + ABSENT_FOR * 3;
        assert_eq!(w.step(false, ON, t2), Act::Nothing);
        assert_eq!(w.step(false, ON, t2 + ABSENT_FOR / 2), Act::Nothing);
        assert_eq!(w.step(false, ON, t2 + ABSENT_FOR), Act::Show);
    }

    /// The automatic lock turned off on purpose: never said.
    #[test]
    fn lock_off_says_nothing() {
        let t = Instant::now();
        let mut w = Watch::default();
        let off = Wanted { lock_on: false, ..ON };
        w.step(false, off, t);
        assert_eq!(w.step(false, off, t + ABSENT_FOR * 10), Act::Nothing);
    }

    /// Kept awake (a video, Always Active): never said; turning it on closes what was said.
    #[test]
    fn kept_awake_says_nothing_and_closes_it() {
        let t = Instant::now();
        let mut w = Watch::default();
        let awake = Wanted { kept_awake: true, ..ON };
        w.step(false, awake, t);
        assert_eq!(w.step(false, awake, t + ABSENT_FOR * 10), Act::Nothing);
        // The video ended: said now (away long enough already).
        assert_eq!(w.step(false, ON, t + ABSENT_FOR * 11), Act::Show);
        w.shown(3);
        assert_eq!(w.step(false, awake, t + ABSENT_FOR * 12), Act::Close(3));
    }

    /// Another compositor's session: never said.
    #[test]
    fn not_lume_comp_says_nothing() {
        let t = Instant::now();
        let mut w = Watch::default();
        let other = Wanted { lume_comp: false, ..ON };
        w.step(false, other, t);
        assert_eq!(w.step(false, other, t + ABSENT_FOR * 10), Act::Nothing);
    }

    /// lume-idle not installed (the session runs swayidle): never said.
    #[test]
    fn not_installed_says_nothing() {
        let t = Instant::now();
        let mut w = Watch::default();
        let none = Wanted { installed: false, ..ON };
        w.step(false, none, t);
        assert_eq!(w.step(false, none, t + ABSENT_FOR * 10), Act::Nothing);
    }

    /// Past the restarter's longest pause (30 s after five falls in a minute).
    #[test]
    fn the_wait_is_longer_than_the_restarters_pause() {
        assert!(ABSENT_FOR > Duration::from_secs(30));
    }

    /// The words, with lume-comp's real lock shortcut.
    #[test]
    fn the_words() {
        assert_eq!(SUMMARY, "Automatic lock is not running");
        assert!(BODY.starts_with("The screen won't lock by itself."));
        assert!(BODY.contains("Super+Shift+N"));
    }
}
