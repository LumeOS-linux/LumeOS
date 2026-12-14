// SPDX-License-Identifier: GPL-3.0-only
//! Session D-Bus integration: single-instance ownership (`org.lumeos.Files`) and
//! `org.freedesktop.FileManager1` ("Show in Folder" from browsers and the shell).
//!
//! Ownership is claimed before `cosmic::app::run` so a second launch forwards
//! its arguments and exits with status 0 without starting a window or GPU
//! context. Interfaces are registered before requesting any bus name and the
//! connection stays alive on a dedicated single-thread tokio runtime parked on
//! the D-Bus socket fd (no polling, no race window during D-Bus activation).

use std::any::TypeId;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use cosmic::iced::{Subscription, futures::SinkExt, stream};
use tokio::sync::mpsc;
use zbus::fdo::{RequestNameFlags, RequestNameReply};

pub const APP_BUS_NAME: &str = "org.lumeos.Files";
pub const APP_OBJECT_PATH: &str = "/org/lumeos/Files";
pub const FILE_MANAGER_BUS_NAME: &str = "org.freedesktop.FileManager1";
pub const FILE_MANAGER_OBJECT_PATH: &str = "/org/freedesktop/FileManager1";

/// Incoming D-Bus requests forwarded to the running application.
#[derive(Clone, Debug)]
pub enum Event {
    /// `org.lumeos.Files.Open(as paths)`: paths and URIs (`target.rs`).
    Open(Vec<crate::target::Target>),
    /// `org.freedesktop.FileManager1.ShowFolders(as uris, s startup_id)`.
    ShowFolders { paths: Vec<PathBuf>, startup_id: String },
    /// `org.freedesktop.FileManager1.ShowItems`.
    ShowItems { paths: Vec<PathBuf>, startup_id: String },
    /// `org.freedesktop.FileManager1.ShowItemProperties`.
    ShowItemProperties { paths: Vec<PathBuf>, startup_id: String },
}

/// Hands the event receiver from `start_or_forward` (in `main`) to the iced
/// `Subscription` once the UI runtime starts.
static RECEIVER: OnceLock<Mutex<Option<mpsc::UnboundedReceiver<Event>>>> = OnceLock::new();

struct FilesService {
    tx: mpsc::UnboundedSender<Event>,
}

#[zbus::interface(name = "org.lumeos.Files")]
impl FilesService {
    fn open(&self, paths: Vec<String>) {
        let decoded: Vec<crate::target::Target> = paths
            .iter()
            .filter_map(|p| {
                let t = crate::target::Target::parse(p);
                if t.is_none() {
                    log::warn!("ignored D-Bus path {p:?}");
                }
                t
            })
            .collect();
        let _ = self.tx.send(Event::Open(decoded));
    }
}

struct FileManager1 {
    tx: mpsc::UnboundedSender<Event>,
}

#[zbus::interface(name = "org.freedesktop.FileManager1")]
impl FileManager1 {
    fn show_folders(&self, uris: Vec<String>, startup_id: String) {
        let paths = decode_file_uris(uris);
        let _ = self.tx.send(Event::ShowFolders { paths, startup_id });
    }

    fn show_items(&self, uris: Vec<String>, startup_id: String) {
        let paths = decode_file_uris(uris);
        let _ = self.tx.send(Event::ShowItems { paths, startup_id });
    }

    fn show_item_properties(&self, uris: Vec<String>, startup_id: String) {
        let paths = decode_file_uris(uris);
        let _ = self.tx.send(Event::ShowItemProperties { paths, startup_id });
    }
}

/// Attempts to claim `org.lumeos.Files` on the session bus without queuing.
///
/// If another instance already owns the name, forwards `paths` (or the user's
/// home directory if `paths` is empty) to `org.lumeos.Files.Open` and returns
/// `true`, signaling `main()` to exit with code 0.
///
/// Otherwise starts serving `org.lumeos.Files` and (if unclaimed)
/// `org.freedesktop.FileManager1`, and returns `false` so the app runs normally.
pub fn start_or_forward(targets: &[crate::target::Target]) -> bool {
    let open_paths: Vec<String> = if targets.is_empty() {
        vec![cosmic_files::home_dir().to_string_lossy().into_owned()]
    } else {
        targets.iter().map(crate::target::Target::to_arg).collect()
    };

    let (ready_tx, ready_rx) =
        std::sync::mpsc::sync_channel::<Result<Option<mpsc::UnboundedReceiver<Event>>, ()>>(1);
    let spawned = std::thread::Builder::new()
        .name("lume-files-dbus".into())
        .spawn(move || run_dbus_thread(open_paths, ready_tx));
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
    open_paths: Vec<String>,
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
        let builder = match builder
            .serve_at(APP_OBJECT_PATH, FilesService { tx: tx.clone() })
            .and_then(|b| b.serve_at(FILE_MANAGER_OBJECT_PATH, FileManager1 { tx }))
        {
            Ok(b) => b,
            Err(err) => {
                log::warn!("failed to register D-Bus interfaces: {err}");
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
        // zbus 5 turns a DoNotQueue request for a name someone holds into
        // Err(NameTaken), never Ok(Exists): both mean another instance runs.
        let reply = match conn.request_name_with_flags(APP_BUS_NAME, no_queue).await {
            Err(zbus::Error::NameTaken) => Ok(RequestNameReply::Exists),
            other => other,
        };
        match reply {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
                // Request org.freedesktop.FileManager1 without replacing an
                // existing owner (e.g. Nautilus).
                match conn.request_name_with_flags(FILE_MANAGER_BUS_NAME, no_queue).await {
                    Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
                        log::info!("acquired {FILE_MANAGER_BUS_NAME}");
                    }
                    Err(zbus::Error::NameTaken) => {
                        log::info!("{FILE_MANAGER_BUS_NAME} already owned; continuing without it");
                    }
                    Ok(reply) => {
                        log::info!("{FILE_MANAGER_BUS_NAME} already owned ({reply:?}); continuing without it");
                    }
                    Err(err) => {
                        log::info!("could not acquire {FILE_MANAGER_BUS_NAME}: {err}");
                    }
                }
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

/// Groups item paths by their parent folder while preserving first-seen order
/// (one tab per parent folder for `FileManager1.ShowItems`).
pub fn group_by_parent(paths: Vec<PathBuf>) -> Vec<(PathBuf, Vec<PathBuf>)> {
    let mut groups: Vec<(PathBuf, Vec<PathBuf>)> = Vec::new();
    for path in paths {
        let (parent, select) = match path.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => (parent.to_path_buf(), Some(path)),
            _ => (path, None),
        };
        if let Some((_, items)) = groups.iter_mut().find(|(p, _)| *p == parent) {
            if let Some(item) = select {
                items.push(item);
            }
        } else {
            groups.push((parent, select.into_iter().collect()));
        }
    }
    groups
}

fn decode_file_uris(uris: Vec<String>) -> Vec<PathBuf> {
    uris.into_iter()
        .filter_map(|raw| {
            let path = url::Url::parse(&raw)
                .ok()
                .filter(|u| u.scheme() == "file")
                .and_then(|u| u.to_file_path().ok());
            if path.is_none() {
                log::warn!("ignored non-file URI in FileManager1 call: {raw:?}");
            }
            path
        })
        .collect()
}
