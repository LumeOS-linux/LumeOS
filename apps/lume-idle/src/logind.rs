// SPDX-License-Identifier: GPL-3.0-or-later
//! logind on the system bus: the session's `Lock` (`loginctl lock-session`),
//! `PrepareForSleep` with a sleep delay lock held until the screen is
//! locked, `BlockInhibited` ("idle" locks), and `Suspend`.

use futures_util::StreamExt;
use tokio::sync::mpsc::UnboundedSender;
use zbus::zvariant::{OwnedFd, OwnedObjectPath};

const DEST: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    Lock,
    /// true: about to sleep; false: woke up.
    PrepareForSleep(bool),
}

#[derive(Clone)]
pub struct Logind {
    conn: zbus::Connection,
}

impl Logind {
    pub async fn connect() -> Option<Logind> {
        match zbus::Connection::system().await {
            Ok(conn) => Some(Logind { conn }),
            Err(e) => {
                eprintln!("lume-idle: system bus: {e}; no logind lock/sleep handling");
                None
            }
        }
    }

    async fn manager(&self) -> zbus::Result<zbus::Proxy<'static>> {
        zbus::Proxy::new(&self.conn, DEST, PATH, MANAGER).await
    }

    /// This session's object: `$XDG_SESSION_ID`, then the caller's, then
    /// `auto`.
    async fn session_path(&self) -> Option<OwnedObjectPath> {
        let mgr = self.manager().await.ok()?;
        if let Ok(id) = std::env::var("XDG_SESSION_ID")
            && !id.is_empty()
            && let Ok(p) = mgr.call::<_, _, OwnedObjectPath>("GetSession", &(id.as_str(),)).await
        {
            return Some(p);
        }
        if let Ok(p) = mgr.call::<_, _, OwnedObjectPath>("GetSessionByPID", &(std::process::id(),)).await {
            return Some(p);
        }
        mgr.call::<_, _, OwnedObjectPath>("GetSession", &("auto",)).await.ok()
    }

    /// A delay lock on sleep: logind waits (up to InhibitDelayMaxSec) until
    /// the fd is closed.
    pub async fn sleep_delay(&self) -> Option<OwnedFd> {
        let mgr = self.manager().await.ok()?;
        mgr.call::<_, _, OwnedFd>("Inhibit", &("sleep", "lume-idle", "Lock the screen before sleeping", "delay"))
            .await
            .inspect_err(|e| eprintln!("lume-idle: sleep delay lock: {e}"))
            .ok()
    }

    /// How long logind waits for a delay lock before it sleeps anyway.
    pub async fn delay_max(&self) -> Option<std::time::Duration> {
        let mgr = self.manager().await.ok()?;
        let us = mgr.get_property::<u64>("InhibitDelayMaxUSec").await.ok()?;
        Some(std::time::Duration::from_micros(us))
    }

    /// Always Active: the lid does not suspend while the fd is held.
    pub async fn lid_block(&self) -> Option<OwnedFd> {
        let mgr = self.manager().await.ok()?;
        mgr.call::<_, _, OwnedFd>("Inhibit", &("handle-lid-switch", "lume-idle", "Always Active", "block"))
            .await
            .inspect_err(|e| eprintln!("lume-idle: lid lock: {e}"))
            .ok()
    }

    /// The session's LockedHint: the compositor sets it once a lock client
    /// has the screen locked.
    pub async fn locked_hint(&self) -> bool {
        let Some(path) = self.session_path().await else { return false };
        let Ok(p) = zbus::Proxy::new(&self.conn, DEST, path, SESSION).await else { return false };
        p.get_property::<bool>("LockedHint").await.unwrap_or(false)
    }

    /// Someone holds a logind lock on "idle" (systemd-inhibit --what=idle).
    pub async fn idle_blocked(&self) -> bool {
        let Ok(mgr) = self.manager().await else { return false };
        mgr.get_property::<String>("BlockInhibited")
            .await
            .is_ok_and(|s| s.split(':').any(|w| w == "idle"))
    }

    pub async fn suspend(&self) {
        let Ok(mgr) = self.manager().await else { return };
        if let Err(e) = mgr.call_method("Suspend", &(false,)).await {
            eprintln!("lume-idle: suspend: {e}");
        }
    }

    /// Forwards `Lock` and `PrepareForSleep` until the bus goes away.
    pub async fn listen(self, tx: UnboundedSender<Event>) {
        let Ok(mgr) = self.manager().await else { return };
        let sleep = mgr.receive_signal("PrepareForSleep").await;
        let session = match self.session_path().await {
            Some(p) => {
                eprintln!("lume-idle: logind session {}", p.as_str());
                zbus::Proxy::new(&self.conn, DEST, p, SESSION).await.ok()
            }
            None => {
                eprintln!("lume-idle: no logind session found; loginctl lock-session is not followed");
                None
            }
        };
        let lock = match &session {
            Some(s) => s.receive_signal("Lock").await.ok(),
            None => None,
        };
        let mut sleep = match sleep {
            Ok(s) => Some(s),
            Err(e) => {
                eprintln!("lume-idle: PrepareForSleep: {e}");
                None
            }
        };
        let mut lock = lock;
        loop {
            tokio::select! {
                m = async { match sleep.as_mut() { Some(s) => s.next().await, None => std::future::pending().await } } => {
                    let Some(m) = m else { sleep = None; continue };
                    if let Ok(start) = m.body().deserialize::<bool>() {
                        let _ = tx.send(Event::PrepareForSleep(start));
                    }
                }
                m = async { match lock.as_mut() { Some(s) => s.next().await, None => std::future::pending().await } } => {
                    if m.is_none() { lock = None; continue }
                    let _ = tx.send(Event::Lock);
                }
            }
            if sleep.is_none() && lock.is_none() {
                return;
            }
        }
    }
}
