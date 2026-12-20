//! lume: lets the clipboard's thread sleep through what is not for it.
//!
//! All who wait on a Wayland connection wake up as soon as anything comes in,
//! for any of them, and nobody reads it before all of them are there to. A
//! program that draws is told of it some three times per frame, and nothing of
//! that is for the clipboard.
//!
//! So where somebody else is reading all along, the clipboard does not wait on
//! the connection. It is handed what came in for it, and only then wakes up.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Wake, Waker};

use sctk::reexports::calloop::ping::{make_ping, Ping, PingSource};
use sctk::reexports::client::Connection;

static CLIPBOARDS: Mutex<Clipboards> =
    Mutex::new(Clipboards { has_reader: false, handed: Vec::new() });

struct Clipboards {
    has_reader: bool,
    handed: Vec<(u64, Connection, Ping)>,
}

/// Somebody who reads the connection for as long as this is held.
#[derive(Debug)]
pub struct Reader(());

impl Reader {
    /// The clipboards made from here on are handed their events, by
    /// [`hand_over`].
    #[allow(clippy::new_without_default)]
    pub fn new() -> Self {
        clipboards().has_reader = true;

        Self(())
    }
}

impl Drop for Reader {
    /// The clipboards go back to waiting on the connection.
    fn drop(&mut self) {
        let mut clipboards = clipboards();
        clipboards.has_reader = false;

        for (_, _, ping) in &clipboards.handed {
            ping.ping();
        }
    }
}

/// Hands the clipboards what came in for them.
///
/// To be called by the [`Reader`] before each wait on the connection, and after
/// preparing to read it: from there on, nothing can be read without the caller
/// waking up.
pub fn hand_over() {
    for (_, connection, _) in &clipboards().handed {
        // This only moves events from a queue to another, the one that has the
        // waker. If it fails, so does whoever reads the connection.
        let _ = connection.backend().dispatch_inner_queue();
    }
}

/// A clipboard that is handed its events, until it is dropped.
pub(crate) struct Handed {
    id: u64,
    ping: Ping,
}

impl Handed {
    /// `None` if there is nobody to hand them. What comes along wakes up the
    /// loop of the clipboard.
    pub(crate) fn new(connection: &Connection) -> Option<(Self, PingSource)> {
        let mut clipboards = clipboards();
        if !clipboards.has_reader {
            return None;
        }

        let (ping, pinged) = make_ping().ok()?;
        let id = clipboards.handed.last().map_or(0, |(id, ..)| id + 1);
        clipboards.handed.push((id, connection.clone(), ping.clone()));

        Some((Self { id, ping }, pinged))
    }

    /// Whether there still is somebody to hand it its events. It is woken up
    /// once there is not.
    pub(crate) fn has_reader(&self) -> bool {
        clipboards().has_reader
    }

    pub(crate) fn waker(&self) -> Waker {
        Waker::from(Arc::new(WakeUp(self.ping.clone())))
    }
}

impl Drop for Handed {
    fn drop(&mut self) {
        clipboards().handed.retain(|(id, ..)| *id != self.id);
    }
}

fn clipboards() -> MutexGuard<'static, Clipboards> {
    CLIPBOARDS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Wakes up the loop of the clipboard.
struct WakeUp(Ping);

impl Wake for WakeUp {
    fn wake(self: Arc<Self>) {
        self.0.ping();
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;
    use std::time::Duration;

    use sctk::reexports::calloop::EventLoop;

    use super::*;

    #[test]
    fn a_clipboard_is_told_once_nobody_reads_for_it() {
        let (client, _server) = UnixStream::pair().unwrap();
        let connection = Connection::from_socket(client).unwrap();
        assert!(Handed::new(&connection).is_none());

        let reader = Reader::new();
        let (handed, pinged) = Handed::new(&connection).unwrap();
        let mut event_loop = EventLoop::<usize>::try_new().unwrap();
        event_loop.handle().insert_source(pinged, |_, _, woken| *woken += 1).unwrap();

        let mut woken = 0;
        event_loop.dispatch(Some(Duration::ZERO), &mut woken).unwrap();
        assert!(handed.has_reader());
        assert_eq!(woken, 0);

        drop(reader);
        event_loop.dispatch(Some(Duration::ZERO), &mut woken).unwrap();
        assert!(!handed.has_reader());
        assert_eq!(woken, 1);
        assert!(Handed::new(&connection).is_none(), "it is to wait on the connection");

        drop(handed);
        assert!(clipboards().handed.is_empty());
    }
}
