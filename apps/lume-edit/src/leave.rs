// SPDX-License-Identifier: GPL-3.0-only
//! The ends of the app that nobody asks it about: `SIGTERM`, a compositor
//! that is gone, the computer shutting down. What is typed goes to the drafts
//! first, for as long as [`PATIENCE`]. While they cannot be written, logind
//! has an inhibitor of ours that says so: the bar reads it before it ends the
//! session, and names what would be lost.

use std::any::TypeId;
use std::sync::Arc;
use std::time::Duration;

use cosmic::iced::futures::channel::mpsc::Sender;
use cosmic::iced::futures::{SinkExt, StreamExt};
use cosmic::iced::{Subscription, stream};
use tokio::signal::unix::{SignalKind, signal};
use zbus::zvariant::OwnedFd;

use crate::doc::Doc;

/// How long the last drafts are waited for: a disk that hangs is not to keep
/// a session, or a shutdown, from ending.
pub const PATIENCE: Duration = Duration::from_secs(2);

#[derive(Clone, Debug)]
pub enum Msg {
    /// `SIGTERM`: whoever sent it does not wait for an answer.
    Terminated,
    /// logind has the inhibitor with these words.
    Held(String, Arc<OwnedFd>),
    /// It has none, and will not be asked again for the same.
    Refused,
    /// The computer is shutting down, or is not after all.
    ShuttingDown(bool),
}

#[zbus::proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    fn inhibit(&self, what: &str, who: &str, why: &str, mode: &str) -> zbus::Result<OwnedFd>;

    #[zbus(signal)]
    fn prepare_for_shutdown(&self, start: bool) -> zbus::Result<()>;
}

/// What is held at logind.
#[derive(Default)]
pub struct State {
    /// What it says, or was asked to say.
    said: Option<String>,
    /// Closed, there is no inhibitor.
    held: Option<Arc<OwnedFd>>,
    shutting_down: bool,
}

impl State {
    /// What to ask logind for, if what would be lost is not what it was told.
    /// Nothing to lose, there is nothing held.
    pub fn follow(&mut self, why: Option<String>) -> Option<String> {
        if self.shutting_down || self.said == why {
            return None;
        }
        self.said = why;
        if self.said.is_none() {
            self.held = None;
        }
        self.said.clone()
    }

    /// Whether logind is listened to.
    pub fn listens(&self) -> bool {
        self.said.is_some() || self.shutting_down
    }

    pub fn held(&mut self, why: &str, lock: Arc<OwnedFd>) {
        // One that is late goes as it came. The old one goes once there is a new.
        if self.said.as_deref() == Some(why) && !self.shutting_down {
            self.held = Some(lock);
        }
    }

    /// What was held goes, so that nobody waits for this app any longer.
    pub fn shutting_down(&mut self, start: bool) {
        self.shutting_down = start;
        self.held = None;
        self.said = None;
    }
}

/// What the bar says of the unsaved of `docs`. It shows only what begins as
/// this does.
pub fn why(docs: &[Doc]) -> Option<String> {
    let mut unsaved = docs.iter().filter(|doc| doc.dirty);
    let first = &unsaved.next()?.title;
    Some(match unsaved.count() {
        0 => format!("Unsaved: “{first}” couldn’t be saved."),
        more => format!("Unsaved: “{first}” and {more} more couldn’t be saved."),
    })
}

pub async fn hold(why: String) -> Msg {
    let asked = async {
        let conn = zbus::Connection::system().await?;
        ManagerProxy::new(&conn).await?.inhibit("shutdown", "Text Editor", &why, "delay").await
    };
    match asked.await {
        Ok(lock) => Msg::Held(why, Arc::new(lock)),
        Err(err) => {
            log::warn!("logind was not told of what is not saved: {err}");
            Msg::Refused
        }
    }
}

/// `SIGTERM`, and then the end, whatever the window is doing.
pub fn terminated() -> Subscription<Msg> {
    struct Terminated;
    Subscription::run_with(TypeId::of::<Terminated>(), |_| {
        stream::channel(1, |mut out: Sender<Msg>| async move {
            let mut term = match signal(SignalKind::terminate()) {
                Ok(term) => term,
                Err(err) => return log::warn!("SIGTERM is not listened to: {err}"),
            };
            if term.recv().await.is_some() {
                let _ = out.send(Msg::Terminated).await;
                tokio::time::sleep(PATIENCE + Duration::from_secs(1)).await;
                log::warn!("ended by SIGTERM before what was typed was kept");
                std::process::exit(1);
            }
        })
    })
}

/// logind's word that the computer shuts down.
pub fn shutdown() -> Subscription<Msg> {
    struct Shutdown;
    Subscription::run_with(TypeId::of::<Shutdown>(), |_| {
        stream::channel(1, |mut out: Sender<Msg>| async move {
            let listen = async {
                let conn = zbus::Connection::system().await?;
                let mut signals = ManagerProxy::new(&conn).await?.receive_prepare_for_shutdown().await?;
                while let Some(signal) = signals.next().await {
                    let _ = out.send(Msg::ShuttingDown(signal.args()?.start)).await;
                }
                zbus::Result::Ok(())
            };
            if let Err(err) = listen.await {
                log::warn!("logind is not listened to: {err}");
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lock() -> Arc<OwnedFd> {
        let file = std::fs::File::open("/dev/null").unwrap();
        Arc::new(std::os::fd::OwnedFd::from(file).into())
    }

    #[test]
    fn logind_is_told_only_of_what_would_be_lost_and_once() {
        let mut state = State::default();
        assert_eq!((state.follow(None), state.listens()), (None, false));
        let (one, two) = ("one".to_string(), "two".to_string());
        assert_eq!(state.follow(Some(one.clone())), Some(one.clone()));
        assert_eq!(state.follow(Some(one.clone())), None);
        let first = lock();
        state.held("one", first.clone());
        // The old one stays until there is the new one.
        assert_eq!(state.follow(Some(two.clone())), Some(two.clone()));
        assert!(state.held.as_ref().is_some_and(|held| Arc::ptr_eq(held, &first)));
        // Late, of what is no longer said.
        state.held("one", lock());
        assert!(state.held.as_ref().is_some_and(|held| Arc::ptr_eq(held, &first)));
        state.held("two", lock());
        assert_eq!(Arc::strong_count(&first), 1);
        assert_eq!(state.follow(None), None);
        assert!(state.held.is_none() && !state.listens());
        // While it shuts down nothing is held, and nobody waits.
        let _ = state.follow(Some(one.clone()));
        state.held("one", lock());
        state.shutting_down(true);
        assert!(state.held.is_none() && state.follow(Some(one.clone())).is_none());
        // It does not, after all.
        state.shutting_down(false);
        assert_eq!(state.follow(Some(one.clone())), Some(one));
    }
}
