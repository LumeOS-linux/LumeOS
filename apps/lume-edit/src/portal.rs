// SPDX-License-Identifier: GPL-3.0-only
//! Open and Save As through the xdg-desktop-portal FileChooser, spoken
//! directly over zbus (org.freedesktop.portal.FileChooser): the portal shows
//! the desktop's own chooser (GNOME's GTK one here).
//!
//! Not libcosmic's `xdg-portal` dialog: with the workspace's other
//! dependencies that feature turns on both of libcosmic's dialog backends
//! and the workspace stops compiling.
//!
//! The portal answers on a Request object whose path is known in advance
//! (`handle_token`), so its Response signal is subscribed to before the
//! call: no race with a fast answer.

use std::collections::HashMap;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cosmic::app::Task;
use cosmic::iced::futures::StreamExt;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

#[zbus::proxy(
    interface = "org.freedesktop.portal.FileChooser",
    default_service = "org.freedesktop.portal.Desktop",
    default_path = "/org/freedesktop/portal/desktop"
)]
trait FileChooser {
    fn open_file(
        &self,
        parent_window: &str,
        title: &str,
        options: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;

    fn save_file(
        &self,
        parent_window: &str,
        title: &str,
        options: HashMap<&str, Value<'_>>,
    ) -> zbus::Result<OwnedObjectPath>;
}

#[zbus::proxy(interface = "org.freedesktop.portal.Request", default_service = "org.freedesktop.portal.Desktop")]
trait Request {
    #[zbus(signal)]
    fn response(&self, response: u32, results: HashMap<String, OwnedValue>) -> zbus::Result<()>;
}

#[derive(Clone, Copy)]
enum Kind {
    Open,
    Save,
}

/// Opens the chooser for one or more files. Cancel and errors give an empty
/// list (errors are logged).
pub fn open_files<M: Send + 'static>(
    directory: Option<PathBuf>,
    map: impl FnOnce(Vec<PathBuf>) -> M + Send + 'static,
) -> Task<M> {
    cosmic::task::future(async move {
        let mut options = HashMap::new();
        options.insert("modal", Value::from(true));
        options.insert("multiple", Value::from(true));
        let paths = choose(Kind::Open, "Open", directory, options).await;
        map(paths)
    })
}

/// Opens the chooser to save a file named `file_name`. Cancel and errors
/// give None (errors are logged).
pub fn save_file<M: Send + 'static>(
    directory: Option<PathBuf>,
    file_name: String,
    map: impl FnOnce(Option<PathBuf>) -> M + Send + 'static,
) -> Task<M> {
    cosmic::task::future(async move {
        let mut options = HashMap::new();
        options.insert("modal", Value::from(true));
        options.insert("current_name", Value::from(file_name));
        let path = choose(Kind::Save, "Save As", directory, options).await.into_iter().next();
        map(path)
    })
}

async fn choose(kind: Kind, title: &str, directory: Option<PathBuf>, mut options: HashMap<&str, Value<'_>>) -> Vec<PathBuf> {
    if let Some(dir) = directory.filter(|d| d.is_dir()) {
        options.insert("current_folder", Value::from(folder_bytes(&dir)));
    }
    match request(kind, title, options).await {
        Ok(paths) => paths,
        Err(err) => {
            log::warn!("file chooser portal failed: {err}");
            Vec::new()
        }
    }
}

async fn request(kind: Kind, title: &str, mut options: HashMap<&str, Value<'_>>) -> zbus::Result<Vec<PathBuf>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let conn = zbus::Connection::session().await?;
    let token = format!("lumeedit{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed));
    // The Request object's path: our unique name without ':' and with '.'
    // as '_', then the token.
    let sender = conn.unique_name().map(|n| n.trim_start_matches(':').replace('.', "_")).unwrap_or_default();
    let path = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let request = RequestProxy::builder(&conn).path(path)?.build().await?;
    let mut responses = request.receive_response().await?;
    options.insert("handle_token", Value::from(token));

    let chooser = FileChooserProxy::new(&conn).await?;
    match kind {
        Kind::Open => chooser.open_file("", title, options).await?,
        Kind::Save => chooser.save_file("", title, options).await?,
    };

    let Some(signal) = responses.next().await else {
        return Ok(Vec::new());
    };
    let args = signal.args()?;
    // 0 success, 1 cancelled by the user, 2 ended another way.
    if args.response != 0 {
        return Ok(Vec::new());
    }
    let uris = match args.results.get("uris") {
        Some(value) => Vec::<String>::try_from(value.try_clone()?).unwrap_or_default(),
        None => Vec::new(),
    };
    Ok(uris
        .iter()
        .filter_map(|uri| match url::Url::parse(uri).ok().and_then(|u| u.to_file_path().ok()) {
            Some(path) => Some(path),
            None => {
                log::warn!("ignored non-file URI from the file chooser: {uri}");
                None
            }
        })
        .collect())
}

/// `current_folder` is a NUL-terminated byte array (`ay`).
fn folder_bytes(dir: &Path) -> Vec<u8> {
    let mut bytes = dir.as_os_str().as_bytes().to_vec();
    bytes.push(0);
    bytes
}
