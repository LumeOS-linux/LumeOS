// SPDX-License-Identifier: GPL-3.0-only
//! Session D-Bus integration: single-instance ownership (`org.lumeos.Edit`).
//!
//! Ownership is claimed before `cosmic::app::run` so a second launch forwards
//! its paths and exits with status 0 without starting a window or GPU context.
//! The interface is registered before requesting the bus name and the
//! connection stays alive on a dedicated single-thread tokio runtime parked on
//! the D-Bus socket fd (zero polling, no race window during D-Bus activation).

use std::any::TypeId;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use cosmic::iced::{Subscription, futures::SinkExt, stream};
use tokio::sync::{mpsc, oneshot};
use zbus::fdo::{RequestNameFlags, RequestNameReply};

pub const APP_BUS_NAME: &str = "org.lumeos.Edit";
pub const APP_OBJECT_PATH: &str = "/org/lumeos/Edit";

/// Incoming D-Bus requests forwarded to the running application.
#[derive(Clone, Debug)]
pub enum Event {
    /// `org.lumeos.Edit.Open(as paths)`. Empty opens a new empty tab.
    Open(Vec<PathBuf>),
}

/// Hands the event receiver from `start_or_forward` (in `main`) to the iced
/// `Subscription` once the UI runtime starts.
static RECEIVER: OnceLock<Mutex<Option<mpsc::UnboundedReceiver<Event>>>> = OnceLock::new();

/// Tells the D-Bus thread to give the name back, and hears when it did.
static STOP: OnceLock<Mutex<Option<(oneshot::Sender<()>, std::thread::JoinHandle<()>)>>> = OnceLock::new();

/// Gives the bus name back. Does nothing if it was never ours.
pub fn stop() {
    let running = STOP.get().and_then(|stop| stop.lock().unwrap().take());
    if let Some((tell, thread)) = running
        && tell.send(()).is_ok()
    {
        let _ = thread.join();
    }
}

struct EditService {
    tx: mpsc::UnboundedSender<Event>,
}

#[zbus::interface(name = "org.lumeos.Edit")]
impl EditService {
    fn open(&self, paths: Vec<String>) {
        let decoded: Vec<PathBuf> = paths.iter().filter_map(|p| decode_path_or_uri(p)).collect();
        let _ = self.tx.send(Event::Open(decoded));
    }
}

/// Attempts to claim `org.lumeos.Edit` on the session bus without queuing.
///
/// If another instance already owns the name, forwards `paths` (empty when
/// launched without files) to `org.lumeos.Edit.Open` and returns `true`,
/// signaling `main()` to exit with code 0.
///
/// Otherwise starts serving `org.lumeos.Edit` and returns `false` so the app
/// runs normally.
pub fn start_or_forward(paths: &[PathBuf]) -> bool {
    let open_paths: Vec<String> = paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();

    let (ready_tx, ready_rx) =
        std::sync::mpsc::sync_channel::<Result<Option<mpsc::UnboundedReceiver<Event>>, ()>>(1);
    let (stop_tx, stop_rx) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("lume-edit-dbus".into())
        .spawn(move || run_dbus_thread(open_paths, ready_tx, stop_rx));
    let thread = match spawned {
        Ok(thread) => thread,
        Err(err) => {
            log::warn!("failed to spawn D-Bus thread: {err}");
            return false;
        }
    };

    match ready_rx.recv() {
        Ok(Ok(Some(rx))) => {
            let _ = RECEIVER.set(Mutex::new(Some(rx)));
            let _ = STOP.set(Mutex::new(Some((stop_tx, thread))));
            false
        }
        Ok(Ok(None)) => true,
        Ok(Err(())) | Err(_) => false,
    }
}

fn run_dbus_thread(
    open_paths: Vec<String>,
    ready_tx: std::sync::mpsc::SyncSender<Result<Option<mpsc::UnboundedReceiver<Event>>, ()>>,
    stop: oneshot::Receiver<()>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(err) => {
            log::warn!("failed to start D-Bus runtime: {err}");
            let _ = ready_tx.send(Err(()));
            return;
        }
    };

    rt.block_on(async move {
        let (tx, rx) = mpsc::unbounded_channel();
        let builder = match zbus::connection::Builder::session() {
            Ok(b) => b,
            Err(err) => {
                log::warn!("session D-Bus unavailable: {err}");
                let _ = ready_tx.send(Err(()));
                return;
            }
        };
        let builder = match builder.serve_at(APP_OBJECT_PATH, EditService { tx }) {
            Ok(b) => b,
            Err(err) => {
                log::warn!("failed to register D-Bus interface: {err}");
                let _ = ready_tx.send(Err(()));
                return;
            }
        };
        let conn = match builder.build().await {
            Ok(c) => c,
            Err(err) => {
                log::warn!("failed to connect to session D-Bus: {err}");
                let _ = ready_tx.send(Err(()));
                return;
            }
        };

        let no_queue = RequestNameFlags::DoNotQueue.into();
        match conn.request_name_with_flags(APP_BUS_NAME, no_queue).await {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
                let _ = ready_tx.send(Ok(Some(rx)));
                // Stay parked on the reactor until the app is done; zbus reacts
                // directly to incoming messages on the socket fd.
                let _ = stop.await;
                let _ = conn.release_name(APP_BUS_NAME).await;
            }
            // zbus 5 reports a taken name under DoNotQueue as Err(NameTaken),
            // not Ok(Exists): both mean another instance is running.
            Ok(RequestNameReply::Exists | RequestNameReply::InQueue) | Err(zbus::Error::NameTaken) => {
                match conn
                    .call_method(
                        Some(APP_BUS_NAME),
                        APP_OBJECT_PATH,
                        Some(APP_BUS_NAME),
                        "Open",
                        &(open_paths,),
                    )
                    .await
                {
                    Ok(_) => {
                        let _ = ready_tx.send(Ok(None));
                    }
                    Err(err) => {
                        log::warn!("failed to forward open request to {APP_BUS_NAME}: {err}");
                        let _ = ready_tx.send(Err(()));
                    }
                }
            }
            Err(err) => {
                log::warn!("failed to request {APP_BUS_NAME}: {err}");
                let _ = ready_tx.send(Err(()));
            }
        }
    });
}

/// Iced subscription delivering D-Bus calls into the app's update loop.
pub fn subscription() -> Subscription<Event> {
    struct DbusEvents;
    Subscription::run_with(TypeId::of::<DbusEvents>(), |_| {
        stream::channel(32, |mut output: cosmic::iced::futures::channel::mpsc::Sender<Event>| async move {
            let rx = RECEIVER.get().and_then(|m| m.lock().ok().and_then(|mut g| g.take()));
            if let Some(mut rx) = rx {
                while let Some(event) = rx.recv().await {
                    if output.send(event).await.is_err() {
                        break;
                    }
                }
            }
            std::future::pending::<()>().await;
        })
    })
}

fn decode_path_or_uri(raw: &str) -> Option<PathBuf> {
    let path = match url::Url::parse(raw) {
        Ok(url) if url.scheme() == "file" => url.to_file_path().ok(),
        Ok(_) => None,
        Err(_) => Some(PathBuf::from(raw)),
    };
    match path.map(std::path::absolute) {
        Some(Ok(path)) => Some(path),
        _ => {
            log::warn!("ignored D-Bus path {raw:?}");
            None
        }
    }
}
