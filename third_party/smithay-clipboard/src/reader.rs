//! lume: lets the clipboard's thread sleep through what is not for it.
//!
//! All who wait on a Wayland connection wake up as soon as anything comes in,
//! for any of them, and nobody reads it before all of them are there to. A
//! program that draws is told of it some three times per frame, and nothing of
//! that is for the clipboard.
//!
//! So where somebody else is reading all along, the clipboard does not wait on
//! the connection. It is handed what came in for it, and only then wakes up.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::task::Wake;

use sctk::reexports::calloop::ping::Ping;
use sctk::reexports::client::Connection;

static IS_READ: AtomicBool = AtomicBool::new(false);
static CLIPBOARDS: Mutex<Vec<(u64, Connection)>> = Mutex::new(Vec::new());

/// Somebody who reads the connection for as long as there is a clipboard.
#[derive(Debug)]
pub struct Reader(());

impl Reader {
    /// The clipboards made from here on are for this one to hand their events
    /// over to.
    pub fn new() -> Self {
        IS_READ.store(true, Ordering::Release);

        Self(())
    }

    /// Hands the clipboards what came in for them.
    ///
    /// To be called before each wait on the connection, and after preparing to
    /// read it: from there on, nothing can be read without the caller waking up.
    pub fn hand_over(&self) {
        for (_, connection) in clipboards().iter() {
            // This only moves events from a queue to another, the one that has
            // the waker. If it fails, so does whoever reads the connection.
            let _ = connection.backend().dispatch_inner_queue();
        }
    }
}

impl Default for Reader {
    fn default() -> Self {
        Self::new()
    }
}

/// A clipboard that is handed its events, until it is dropped.
pub(crate) struct Handed(u64);

impl Handed {
    /// `None` if there is nobody to hand them.
    pub(crate) fn new(connection: &Connection) -> Option<Self> {
        if !IS_READ.load(Ordering::Acquire) {
            return None;
        }

        let mut clipboards = clipboards();
        let id = clipboards.last().map_or(0, |(id, _)| id + 1);
        clipboards.push((id, connection.clone()));

        Some(Self(id))
    }
}

impl Drop for Handed {
    fn drop(&mut self) {
        clipboards().retain(|(id, _)| *id != self.0);
    }
}

fn clipboards() -> std::sync::MutexGuard<'static, Vec<(u64, Connection)>> {
    CLIPBOARDS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Wakes up the loop of the clipboard.
pub(crate) struct WakeUp(pub(crate) Ping);

impl Wake for WakeUp {
    fn wake(self: Arc<Self>) {
        self.0.ping();
    }
}
