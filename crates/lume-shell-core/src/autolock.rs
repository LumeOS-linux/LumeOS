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
//! Back means alive [`STAYS`] in a row: one that falls again before that
//! (the restarter's retries) keeps the count going, so a lume-idle falling in
//! a loop is said, once, and the notice does not flash. Once per absence; it
//! is closed when lume-idle is back.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use tokio::sync::watch;

/// How long lume-idle may be away before the notification.
/// Past the restarter's 30 s pause after five falls in a minute, so that one
/// does not flash it either.
pub const ABSENT_FOR: Duration = Duration::from_secs(35);
/// Alive this long in a row before it counts as back.
pub const STAYS: Duration = Duration::from_secs(10);
/// Looking again soon: a notice that could not be sent.
const RETRY: Duration = Duration::from_secs(5);
/// Looking again now and then while nothing is to be said (the lock off,
/// kept awake, or said already: then Always Active may close it).
const LOOK_AGAIN: Duration = Duration::from_secs(60);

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
    /// Since when lume-idle is away (still, while it is not back for [`STAYS`]).
    gone_since: Option<Instant>,
    /// Since when it owns the name, this time.
    alive_since: Option<Instant>,
    /// Already said for this absence.
    said: bool,
    /// The notification on screen or in the list (its id).
    shown: Option<u32>,
}

impl Watch {
    /// lume-idle's state and the conditions now. `running` looks for a
    /// lume-idle of this user without the name: asked only right before saying it.
    pub fn step(&mut self, alive: bool, wanted: Wanted, now: Instant, running: impl FnOnce() -> bool) -> Act {
        if alive {
            let since = *self.alive_since.get_or_insert(now);
            if self.gone_since.is_none() || now.saturating_duration_since(since) < STAYS {
                // Steady, or not back yet: an absence's count goes on.
                return Act::Nothing;
            }
            self.gone_since = None;
            self.said = false;
            return self.close();
        }
        self.alive_since = None;
        let since = *self.gone_since.get_or_insert(now);
        if !wanted.warns() {
            // Kept awake on purpose, or the lock turned off: nothing to say.
            return self.close();
        }
        if self.said || now.saturating_duration_since(since) < ABSENT_FOR {
            return Act::Nothing;
        }
        if running() {
            // A lume-idle without the name (another program holds it): it locks.
            // Looked for again after a new count.
            self.gone_since = Some(now);
            return self.close();
        }
        self.said = true;
        Act::Show
    }

    fn close(&mut self) -> Act {
        self.shown.take().map_or(Act::Nothing, Act::Close)
    }

    /// The notification went out with this id.
    pub fn shown(&mut self, id: u32) {
        self.shown = Some(id);
    }

    /// The notification could not be sent: tried again at the next look.
    pub fn unsay(&mut self) {
        self.said = false;
    }

    /// When to look again with nothing else happening: never while lume-idle
    /// is steadily there.
    pub fn next_look(&self, wanted: Wanted, now: Instant) -> Option<Duration> {
        let gone = self.gone_since?;
        if let Some(alive) = self.alive_since {
            // Not back yet: back once it stayed.
            return Some((alive + STAYS).saturating_duration_since(now).max(Duration::from_millis(100)));
        }
        if self.said || !wanted.warns() {
            return Some(LOOK_AGAIN);
        }
        let left = (gone + ABSENT_FOR).saturating_duration_since(now);
        Some(if left.is_zero() { RETRY } else { left })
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
    if !crate::hypr::is_lume_comp() || crate::observer::on() {
        // Another compositor's session (its own locker), or the bar's preview.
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
    let mut w = Watch::default();
    loop {
        // The owner read again at every look: one failed read is not an absence for good.
        let alive = idle_owns(&bus).await;
        let wanted = if alive { STEADY } else { wanted().await };
        match w.step(alive, wanted, Instant::now(), lume_settings_core::power::lume_idle_running) {
            Act::Nothing => {}
            Act::Show => {
                log::warn!("autolock: lume-idle away for {}s: the screen will not lock by itself", ABSENT_FOR.as_secs());
                match notify(&conn).await {
                    Some(id) => w.shown(id),
                    None => w.unsay(),
                }
            }
            Act::Close(id) => close(&conn, id).await,
        }
        let look = w.next_look(wanted, Instant::now());
        let later = async {
            match look {
                Some(d) => tokio::time::sleep(d).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            change = changes.next() => if change.is_none() { return std::future::pending().await },
            () = later => {}
        }
    }
}

/// What lume-idle being there needs of the conditions: nothing read.
const STEADY: Wanted = Wanted { lume_comp: true, installed: true, lock_on: true, kept_awake: false };

/// Whether lume-idle owns the ScreenSaver name now.
async fn idle_owns(bus: &zbus::fdo::DBusProxy<'_>) -> bool {
    let Ok(name) = zbus::names::BusName::try_from(SCREENSAVER) else { return false };
    let Ok(owner) = bus.get_name_owner(name).await else { return false };
    let Ok(pid) = bus.get_connection_unix_process_id(owner.into_inner().into()).await else { return false };
    std::fs::read_to_string(format!("/proc/{pid}/comm")).is_ok_and(|c| c.trim() == IDLE_COMM)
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
    use std::cell::Cell;

    const ON: Wanted = Wanted { lume_comp: true, installed: true, lock_on: true, kept_awake: false };
    const S: Duration = Duration::from_secs(1);
    fn none() -> bool {
        false
    }

    /// A common restart (back before ABSENT_FOR) says nothing.
    #[test]
    fn a_short_absence_says_nothing() {
        let t = Instant::now();
        let mut w = Watch::default();
        assert_eq!(w.step(true, ON, t, none), Act::Nothing);
        assert_eq!(w.next_look(ON, t), None, "steady: nothing looked at");
        assert_eq!(w.step(false, ON, t, none), Act::Nothing);
        assert_eq!(w.step(true, ON, t + 2 * S, none), Act::Nothing);
        assert_eq!(w.step(true, ON, t + 12 * S, none), Act::Nothing, "back after STAYS");
        assert_eq!(w.next_look(ON, t + 12 * S), None);
        assert_eq!(w.step(true, ON, t + ABSENT_FOR * 3, none), Act::Nothing);
    }

    /// Away for ABSENT_FOR: said once, not again while away; closed only once back for STAYS.
    #[test]
    fn said_once_and_closed_once_it_stayed_back() {
        let t = Instant::now();
        let mut w = Watch::default();
        assert_eq!(w.step(false, ON, t, none), Act::Nothing);
        assert_eq!(w.next_look(ON, t), Some(ABSENT_FOR), "looked at again when it is due");
        assert_eq!(w.step(false, ON, t + ABSENT_FOR, none), Act::Show);
        w.shown(7);
        assert_eq!(w.step(false, ON, t + ABSENT_FOR * 20, none), Act::Nothing);
        let back = t + ABSENT_FOR * 21;
        assert_eq!(w.step(true, ON, back, none), Act::Nothing, "not back yet");
        assert_eq!(w.next_look(ON, back), Some(STAYS));
        assert_eq!(w.step(true, ON, back + STAYS, none), Act::Close(7));
        assert_eq!(w.step(true, ON, back + STAYS * 2, none), Act::Nothing);
    }

    /// The restarter's retries: alive a moment, falls again. The count goes on, said once, no flashing.
    #[test]
    fn a_lume_idle_falling_in_a_loop_is_said_once() {
        let t = Instant::now();
        let mut w = Watch::default();
        let mut shows = 0;
        let mut closes = 0;
        for i in 0..20u32 {
            let at = t + Duration::from_secs(30) * i;
            for (alive, dt) in [(true, 0), (false, 1)] {
                match w.step(alive, ON, at + Duration::from_secs(dt), none) {
                    Act::Show => {
                        shows += 1;
                        w.shown(1);
                    }
                    Act::Close(_) => closes += 1,
                    Act::Nothing => {}
                }
            }
            // Its look while away.
            if let Act::Show = w.step(false, ON, at + Duration::from_secs(29), none) {
                shows += 1;
                w.shown(1);
            }
        }
        assert_eq!((shows, closes), (1, 0));
    }

    /// Back and gone again after it stayed: a new absence, said again after its own ABSENT_FOR.
    #[test]
    fn gone_again_is_said_again() {
        let t = Instant::now();
        let mut w = Watch::default();
        w.step(false, ON, t, none);
        assert_eq!(w.step(false, ON, t + ABSENT_FOR, none), Act::Show);
        w.shown(1);
        w.step(true, ON, t + ABSENT_FOR * 2, none);
        assert_eq!(w.step(true, ON, t + ABSENT_FOR * 2 + STAYS, none), Act::Close(1));
        let t2 = t + ABSENT_FOR * 3;
        assert_eq!(w.step(false, ON, t2, none), Act::Nothing);
        assert_eq!(w.step(false, ON, t2 + ABSENT_FOR / 2, none), Act::Nothing);
        assert_eq!(w.step(false, ON, t2 + ABSENT_FOR, none), Act::Show);
    }

    /// Another program holds the name and lume-idle runs without it: never said. Looked for only
    /// when it is due, and again after a new count.
    #[test]
    fn a_lume_idle_without_the_name_is_not_said() {
        let t = Instant::now();
        let mut w = Watch::default();
        let asked = Cell::new(0);
        let running = || {
            asked.set(asked.get() + 1);
            true
        };
        assert_eq!(w.step(false, ON, t, running), Act::Nothing);
        assert_eq!(w.step(false, ON, t + ABSENT_FOR / 2, running), Act::Nothing);
        assert_eq!(asked.get(), 0, "not before it is due");
        assert_eq!(w.step(false, ON, t + ABSENT_FOR, running), Act::Nothing);
        assert_eq!(asked.get(), 1);
        assert_eq!(w.next_look(ON, t + ABSENT_FOR), Some(ABSENT_FOR), "a new count");
        assert_eq!(w.step(false, ON, t + ABSENT_FOR * 2, running), Act::Nothing);
        assert_eq!(asked.get(), 2);
    }

    /// The notice could not be sent: tried again soon.
    #[test]
    fn a_notice_not_sent_is_tried_again() {
        let t = Instant::now();
        let mut w = Watch::default();
        w.step(false, ON, t, none);
        assert_eq!(w.step(false, ON, t + ABSENT_FOR, none), Act::Show);
        w.unsay();
        assert_eq!(w.next_look(ON, t + ABSENT_FOR), Some(RETRY));
        assert_eq!(w.step(false, ON, t + ABSENT_FOR + RETRY, none), Act::Show);
    }

    /// The automatic lock turned off on purpose: never said, and looked at only now and then.
    #[test]
    fn lock_off_says_nothing() {
        let t = Instant::now();
        let mut w = Watch::default();
        let off = Wanted { lock_on: false, ..ON };
        w.step(false, off, t, none);
        assert_eq!(w.step(false, off, t + ABSENT_FOR * 10, none), Act::Nothing);
        assert_eq!(w.next_look(off, t + ABSENT_FOR * 10), Some(LOOK_AGAIN));
    }

    /// Kept awake (a video, Always Active): never said; turning it on closes what was said,
    /// at the next look.
    #[test]
    fn kept_awake_says_nothing_and_closes_it() {
        let t = Instant::now();
        let mut w = Watch::default();
        let awake = Wanted { kept_awake: true, ..ON };
        w.step(false, awake, t, none);
        assert_eq!(w.step(false, awake, t + ABSENT_FOR * 10, none), Act::Nothing);
        // The video ended: said now (away long enough already).
        assert_eq!(w.step(false, ON, t + ABSENT_FOR * 11, none), Act::Show);
        w.shown(3);
        assert_eq!(w.next_look(ON, t + ABSENT_FOR * 11), Some(LOOK_AGAIN), "said: looked at again for Always Active");
        assert_eq!(w.step(false, awake, t + ABSENT_FOR * 12, none), Act::Close(3));
    }

    /// Another compositor's session, or lume-idle not installed (swayidle): never said.
    #[test]
    fn not_lume_comp_or_not_installed_says_nothing() {
        let t = Instant::now();
        for other in [Wanted { lume_comp: false, ..ON }, Wanted { installed: false, ..ON }] {
            let mut w = Watch::default();
            w.step(false, other, t, none);
            assert_eq!(w.step(false, other, t + ABSENT_FOR * 10, none), Act::Nothing);
        }
    }

    /// Past the restarter's longest pause (30 s after five falls in a minute).
    #[test]
    fn the_wait_is_longer_than_the_restarters_pause() {
        assert!(ABSENT_FOR > Duration::from_secs(30));
    }

    /// The words, with lume-comp's lock shortcut (`KeybindAction::LockSession`, fixed in lume-comp).
    #[test]
    fn the_words() {
        assert_eq!(SUMMARY, "Automatic lock is not running");
        assert_eq!(BODY, "The screen won't lock by itself. Lock it with Super+Shift+N.");
    }
}
