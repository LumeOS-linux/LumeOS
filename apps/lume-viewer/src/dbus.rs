// SPDX-License-Identifier: GPL-3.0-only
//! Session D-Bus integration: single-instance ownership (`org.lumeos.Viewer`).
//!
//! Ownership is claimed before `cosmic::app::run` so a second launch forwards
//! its path (or an empty string to just raise the window) and exits with
//! status 0 without starting a window or GPU context. The interface is
//! registered before requesting the bus name and the connection stays alive on
//! a dedicated single-thread tokio runtime parked on the D-Bus socket fd (no
//! polling, no race window during D-Bus activation).

use std::any::TypeId;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use cosmic::iced::{Subscription, futures::SinkExt, stream};
use tokio::sync::mpsc;
use zbus::fdo::{RequestNameFlags, RequestNameReply};

pub const APP_BUS_NAME: &str = "org.lumeos.Viewer";
pub const APP_OBJECT_PATH: &str = "/org/lumeos/Viewer";

/// Incoming D-Bus requests forwarded to the running application.
#[derive(Clone, Debug)]
pub enum Event {
    /// `org.lumeos.Viewer.Open(s path_or_uri)`.
    Open(Option<PathBuf>),
}

/// Hands the event receiver from `start_or_forward` (in `main`) to the iced
/// `Subscription` once the UI runtime starts.
static RECEIVER: OnceLock<Mutex<Option<mpsc::UnboundedReceiver<Event>>>> = OnceLock::new();

struct ViewerService {
    tx: mpsc::UnboundedSender<Event>,
}

#[zbus::interface(name = "org.lumeos.Viewer")]
impl ViewerService {
    fn open(&self, path_or_uri: String) {
        let path = if path_or_uri.is_empty() { None } else { decode_path_or_uri(&path_or_uri) };
        let _ = self.tx.send(Event::Open(path));
    }
}

/// Attempts to claim `org.lumeos.Viewer` on the session bus without queuing.
///
/// If another instance already owns the name, forwards `path` (or `""` if
/// `None`, so the running window is raised) to `org.lumeos.Viewer.Open` and
/// returns `true`, signaling `main()` to exit with code 0.
///
/// Otherwise starts serving `org.lumeos.Viewer` and returns `false` so the app
/// runs normally.
pub fn start_or_forward(path: Option<&Path>) -> bool {
    let open_arg = path.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();

    let (ready_tx, ready_rx) =
        std::sync::mpsc::sync_channel::<Result<Option<mpsc::UnboundedReceiver<Event>>, ()>>(1);
    let spawned = std::thread::Builder::new()
        .name("lume-viewer-dbus".into())
        .spawn(move || run_dbus_thread(open_arg, ready_tx));
    if let Err(err) = spawned {
        log::warn!("failed to spawn D-Bus thread: {err}");
        return false;
    }

    match ready_rx.recv() {
        Ok(Ok(Some(rx))) => {
            let _ = RECEIVER.set(Mutex::new(Some(rx)));
            false
        }
        Ok(Ok(None)) => true,
        Ok(Err(())) | Err(_) => false,
    }
}

fn run_dbus_thread(
    open_arg: String,
    ready_tx: std::sync::mpsc::SyncSender<Result<Option<mpsc::UnboundedReceiver<Event>>, ()>>,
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
        let builder = match builder.serve_at(APP_OBJECT_PATH, ViewerService { tx }) {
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
        // zbus 5 reports a name another process owns as Err(NameTaken), not
        // Ok(Exists): both mean "a viewer is running, hand it the path".
        let reply = match conn.request_name_with_flags(APP_BUS_NAME, no_queue).await {
            Err(zbus::Error::NameTaken) => Ok(RequestNameReply::Exists),
            other => other,
        };
        match reply {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
                let _ = ready_tx.send(Ok(Some(rx)));
                // Stay parked on the reactor until process exit; zbus reacts
                // directly to incoming messages on the socket fd.
                std::future::pending::<()>().await;
            }
            Ok(RequestNameReply::Exists | RequestNameReply::InQueue) => {
                match conn
                    .call_method(
                        Some(APP_BUS_NAME),
                        APP_OBJECT_PATH,
                        Some(APP_BUS_NAME),
                        "Open",
                        &(open_arg,),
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
