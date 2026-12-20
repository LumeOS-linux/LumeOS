// SPDX-License-Identifier: GPL-3.0-only
//! Session D-Bus integration: multi-window bus-name queueing (`org.lumeos.Files`)
//! and `org.freedesktop.FileManager1` ("Show in Folder" from browsers and the shell).
//!
//! Launch policy:
//! - Launching with paths/URIs (without `--new-window`) claims `org.lumeos.Files`
//!   before `cosmic::app::run` so it forwards into an existing window as a new
//!   tab and exits 0 without starting a window or GPU context.
//! - Launching with no paths or with `--new-window` always opens a new window
//!   process. Both interfaces are registered before requesting any bus name and
//!   the connection joins the D-Bus queues (without `DoNotQueue`) for both
//!   `org.lumeos.Files` and `org.freedesktop.FileManager1`, so closing the first
//!   window automatically hands both names over to the next live window.

use std::any::TypeId;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use cosmic::iced::{Subscription, futures::{SinkExt, StreamExt}, stream};
use tokio::sync::mpsc;
use zbus::fdo::{DBusProxy, RequestNameFlags, RequestNameReply};

pub const APP_BUS_NAME: &str = "org.lumeos.Files";
pub const APP_OBJECT_PATH: &str = "/org/lumeos/Files";
pub const FILE_MANAGER_BUS_NAME: &str = "org.freedesktop.FileManager1";
pub const FILE_MANAGER_OBJECT_PATH: &str = "/org/freedesktop/FileManager1";

/// Whether a launch should open a fresh window process or try forwarding its
/// targets to an existing window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaunchAction {
    /// Open a new window process and join the D-Bus queues (never forwards).
    NewWindow,
    /// Forward target paths/URIs to an existing owner if one is running;
    /// otherwise claim the bus names and open a window.
    ForwardOrOpen,
}

/// Pure launch-policy decision for `lume-files`:
/// - no paths (launcher, shortcut, bar "New Window", D-Bus activation) -> `NewWindow`
/// - explicit `--new-window` (with or without paths) -> `NewWindow`
/// - paths/URIs without `--new-window` -> `ForwardOrOpen`
pub const fn launch_action(new_window: bool, has_targets: bool) -> LaunchAction {
    if new_window || !has_targets {
        LaunchAction::NewWindow
    } else {
        LaunchAction::ForwardOrOpen
    }
}

/// Incoming D-Bus requests forwarded to the running application.
#[derive(Clone, Debug)]
pub enum Event {
    /// `org.lumeos.Files.Open(as paths)` or `OpenWithToken(as paths, s token)`.
    Open {
        targets: Vec<crate::target::Target>,
        activation_token: String,
    },
    /// `org.freedesktop.FileManager1.ShowFolders(as uris, s startup_id)`.
    ShowFolders { paths: Vec<PathBuf>, startup_id: String },
    /// `org.freedesktop.FileManager1.ShowItems`.
    ShowItems { paths: Vec<PathBuf>, startup_id: String },
    /// `org.freedesktop.FileManager1.ShowItemProperties`.
    ShowItemProperties { paths: Vec<PathBuf>, startup_id: String },
}

enum Command {
    /// Make this window the primary owner of `org.lumeos.Files` and
    /// `org.freedesktop.FileManager1` (only replacing another window that
    /// opted into `AllowReplacement`).
    ClaimActive,
}

/// Hands the event receiver from `start_or_forward` (in `main`) to the iced
/// `Subscription` once the UI runtime starts.
static RECEIVER: OnceLock<Mutex<Option<mpsc::UnboundedReceiver<Event>>>> = OnceLock::new();
/// Event-driven channel from the UI thread to the background D-Bus task.
static CMD_TX: OnceLock<mpsc::UnboundedSender<Command>> = OnceLock::new();

/// Signals the background D-Bus task that this window just gained focus and
/// should become the primary recipient for paths opened by other programs.
/// Zero polling and zero D-Bus traffic when this window is already the owner.
pub fn claim_active_window() {
    if let Some(tx) = CMD_TX.get() {
        let _ = tx.send(Command::ClaimActive);
    }
}

struct FilesService {
    tx: mpsc::UnboundedSender<Event>,
}

impl FilesService {
    fn emit_open(&self, paths: Vec<String>, activation_token: String) {
        let targets: Vec<crate::target::Target> = paths
            .iter()
            .filter_map(|p| {
                let t = crate::target::Target::parse(p);
                if t.is_none() {
                    log::warn!("ignored D-Bus path {p:?}");
                }
                t
            })
            .collect();
        let _ = self.tx.send(Event::Open { targets, activation_token });
    }
}

#[zbus::interface(name = "org.lumeos.Files")]
impl FilesService {
    fn open(&self, paths: Vec<String>) {
        self.emit_open(paths, String::new());
    }

    fn open_with_token(&self, paths: Vec<String>, activation_token: String) {
        self.emit_open(paths, activation_token);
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

/// In-flight single-instance D-Bus claim started early in `main()` so it can
/// overlap with reading settings before deciding whether to open a window.
pub struct SingleInstance {
    rx: Option<std::sync::mpsc::Receiver<Result<Option<mpsc::UnboundedReceiver<Event>>, ()>>>,
}

impl SingleInstance {
    /// Waits for `org.lumeos.Files` ownership to settle.
    ///
    /// Returns `true` if another running instance already owned the name and
    /// accepted our forwarded targets (signaling `main()` to exit 0 without
    /// creating a window), or `false` if this process is the primary owner
    /// (or D-Bus is unavailable) and should run normally.
    pub fn forwarded(self) -> bool {
        let Some(ready_rx) = self.rx else {
            return false;
        };
        match ready_rx.recv() {
            Ok(Ok(Some(rx))) => {
                let _ = RECEIVER.set(Mutex::new(Some(rx)));
                false
            }
            Ok(Ok(None)) => true,
            Ok(Err(())) | Err(_) => false,
        }
    }
}

/// Connects to the session D-Bus with both `org.lumeos.Files` and
/// `org.freedesktop.FileManager1` already served so there is no race window
/// when acquiring or inheriting either bus name.
async fn connect_serving(tx: mpsc::UnboundedSender<Event>) -> Result<zbus::Connection, zbus::Error> {
    zbus::connection::Builder::session()?
        .serve_at(APP_OBJECT_PATH, FilesService { tx: tx.clone() })?
        .serve_at(FILE_MANAGER_OBJECT_PATH, FileManager1 { tx })?
        .build()
        .await
}

fn env_activation_token() -> String {
    std::env::var("XDG_ACTIVATION_TOKEN")
        .ok()
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("DESKTOP_STARTUP_ID").ok().filter(|s| !s.is_empty()))
        .unwrap_or_default()
}

/// Calls `org.freedesktop.DBus.RequestName` directly via `DBusProxy` rather
/// than `Connection::request_name_with_flags` (which caches requested names
/// even while queued and would short-circuit later `ReplaceExisting` calls).
async fn dbus_request_name(
    dbus: &DBusProxy<'_>,
    name: &str,
    replace_existing: bool,
    do_not_queue: bool,
) -> Result<RequestNameReply, zbus::Error> {
    let mut flags = RequestNameFlags::AllowReplacement.into();
    if replace_existing {
        flags |= RequestNameFlags::ReplaceExisting;
    }
    if do_not_queue {
        flags |= RequestNameFlags::DoNotQueue;
    }
    let well_known = zbus::names::WellKnownName::try_from(name)?;
    match dbus.request_name(well_known, flags).await.map_err(zbus::Error::from) {
        Err(zbus::Error::NameTaken) => Ok(RequestNameReply::Exists),
        other => other,
    }
}

/// Requests `name` allowing D-Bus queueing and cooperative handoff
/// (`AllowReplacement`, without `DoNotQueue`), optionally replacing another
/// cooperative owner (`ReplaceExisting`). External owners (e.g. Nautilus) that
/// did not set `AllowReplacement` are never displaced.
async fn request_name_coop(dbus: &DBusProxy<'_>, name: &str, replace_existing: bool) -> bool {
    match dbus_request_name(dbus, name, replace_existing, false).await {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
            log::info!("acquired {name}");
            true
        }
        Ok(RequestNameReply::InQueue) => {
            log::info!("queued for {name}");
            false
        }
        Ok(reply) => {
            log::info!("{name} not acquired ({reply:?}); continuing without it");
            false
        }
        Err(err) => {
            log::info!("could not request {name}: {err}");
            false
        }
    }
}

/// Event-driven D-Bus ownership loop: reacts to `NameAcquired`/`NameLost`
/// signals on the existing session socket and promotes this window on
/// `Command::ClaimActive` (zero polling, zero traffic when already owner).
async fn serve_until_exit(
    conn: zbus::Connection,
    dbus: DBusProxy<'_>,
    mut cmd_rx: mpsc::UnboundedReceiver<Command>,
    mut owns_app: bool,
    mut owns_fm: bool,
    acquired: Option<zbus::fdo::NameAcquiredStream>,
    lost: Option<zbus::fdo::NameLostStream>,
) {
    let (mut acquired, mut lost) = match (acquired, lost) {
        (Some(a), Some(l)) => (a, l),
        _ => match (dbus.receive_name_acquired().await, dbus.receive_name_lost().await) {
            (Ok(a), Ok(l)) => {
                // Refresh current ownership once after subscribing so any
                // handoff in the brief gap before subscribing is reflected.
                if let Some(unique) = conn.unique_name() {
                    let me = unique.as_str();
                    owns_app = dbus
                        .get_name_owner(APP_BUS_NAME.try_into().unwrap())
                        .await
                        .is_ok_and(|o| o.as_str() == me);
                    owns_fm = dbus
                        .get_name_owner(FILE_MANAGER_BUS_NAME.try_into().unwrap())
                        .await
                        .is_ok_and(|o| o.as_str() == me);
                }
                (a, l)
            }
            _ => {
                std::future::pending::<()>().await;
                return;
            }
        },
    };

    loop {
        tokio::select! {
            sig = acquired.next() => match sig {
                Some(sig) => {
                    if let Ok(args) = sig.args() {
                        match args.name.as_str() {
                            APP_BUS_NAME => owns_app = true,
                            FILE_MANAGER_BUS_NAME => owns_fm = true,
                            _ => {}
                        }
                    }
                }
                None => break,
            },
            sig = lost.next() => match sig {
                Some(sig) => {
                    if let Ok(args) = sig.args() {
                        match args.name.as_str() {
                            APP_BUS_NAME => owns_app = false,
                            FILE_MANAGER_BUS_NAME => owns_fm = false,
                            _ => {}
                        }
                    }
                }
                None => break,
            },
            cmd = cmd_rx.recv() => match cmd {
                Some(Command::ClaimActive) => {
                    if !owns_app {
                        owns_app = request_name_coop(&dbus, APP_BUS_NAME, true).await;
                    }
                    if !owns_fm {
                        owns_fm = request_name_coop(&dbus, FILE_MANAGER_BUS_NAME, true).await;
                    }
                }
                None => break,
            },
        }
    }
    std::future::pending::<()>().await;
}

/// Forwards paths and any Wayland activation token to the current owner of
/// `org.lumeos.Files`, falling back to the legacy `Open(as)` method if an older
/// binary owns the bus name.
async fn forward_open(
    conn: &zbus::Connection,
    open_paths: &[String],
    activation_token: &str,
) -> Result<(), zbus::Error> {
    match conn
        .call_method(
            Some(APP_BUS_NAME),
            APP_OBJECT_PATH,
            Some(APP_BUS_NAME),
            "OpenWithToken",
            &(open_paths, activation_token),
        )
        .await
    {
        Ok(_) => Ok(()),
        Err(zbus::Error::MethodError(name, _, _))
            if name.as_str() == "org.freedesktop.DBus.Error.UnknownMethod" =>
        {
            conn.call_method(
                Some(APP_BUS_NAME),
                APP_OBJECT_PATH,
                Some(APP_BUS_NAME),
                "Open",
                &(open_paths,),
            )
            .await
            .map(|_| ())
        }
        Err(err) => Err(err),
    }
}

/// Starts D-Bus registration or single-instance forwarding in a background
/// thread according to [`launch_action`], so startup work (such as reading
/// settings) runs in parallel until [`SingleInstance::forwarded`] is checked.
///
/// - When [`LaunchAction::NewWindow`] (no paths or `--new-window`): registers
///   the event receiver immediately, queues for both `org.lumeos.Files` and
///   `org.freedesktop.FileManager1` with `AllowReplacement`, and never blocks
///   `main()` or forwards to another window. When the window receives focus,
///   [`claim_active_window`] promotes it to primary owner.
/// - When [`LaunchAction::ForwardOrOpen`] (paths/URIs without `--new-window`):
///   checks `org.lumeos.Files` with `DoNotQueue | AllowReplacement`; if already
///   owned, forwards targets + activation token via `OpenWithToken` so
///   `forwarded()` returns `true` (exit 0). Otherwise unblocks `main()`
///   immediately and queues for `org.freedesktop.FileManager1`.
pub fn spawn_start_or_forward(targets: &[crate::target::Target], new_window: bool) -> SingleInstance {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let _ = CMD_TX.set(cmd_tx);
    match launch_action(new_window, !targets.is_empty()) {
        LaunchAction::NewWindow => {
            let (tx, rx) = mpsc::unbounded_channel();
            let _ = RECEIVER.set(Mutex::new(Some(rx)));
            if let Err(err) = std::thread::Builder::new()
                .name("lume-files-dbus".into())
                .spawn(move || run_dbus_queue_thread(tx, cmd_rx))
            {
                log::warn!("failed to spawn D-Bus thread: {err}");
            }
            SingleInstance { rx: None }
        }
        LaunchAction::ForwardOrOpen => {
            let open_paths: Vec<String> = targets.iter().map(crate::target::Target::to_arg).collect();
            let activation_token = env_activation_token();
            let (ready_tx, ready_rx) =
                std::sync::mpsc::sync_channel::<Result<Option<mpsc::UnboundedReceiver<Event>>, ()>>(1);
            let spawned = std::thread::Builder::new()
                .name("lume-files-dbus".into())
                .spawn(move || run_dbus_thread(open_paths, activation_token, ready_tx, cmd_rx));
            if let Err(err) = spawned {
                log::warn!("failed to spawn D-Bus thread: {err}");
                return SingleInstance { rx: None };
            }
            SingleInstance { rx: Some(ready_rx) }
        }
    }
}

fn run_dbus_queue_thread(
    tx: mpsc::UnboundedSender<Event>,
    cmd_rx: mpsc::UnboundedReceiver<Command>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(rt) => rt,
        Err(err) => {
            log::warn!("failed to start D-Bus runtime: {err}");
            return;
        }
    };

    rt.block_on(async move {
        let conn = match connect_serving(tx).await {
            Ok(c) => c,
            Err(err) => {
                log::warn!("session D-Bus unavailable: {err}");
                return;
            }
        };
        let Ok(dbus) = DBusProxy::new(&conn).await else {
            return;
        };
        let acquired = dbus.receive_name_acquired().await.ok();
        let lost = dbus.receive_name_lost().await.ok();
        let owns_app = request_name_coop(&dbus, APP_BUS_NAME, false).await;
        let owns_fm = request_name_coop(&dbus, FILE_MANAGER_BUS_NAME, false).await;
        serve_until_exit(conn, dbus, cmd_rx, owns_app, owns_fm, acquired, lost).await;
    });
}

fn run_dbus_thread(
    open_paths: Vec<String>,
    activation_token: String,
    ready_tx: std::sync::mpsc::SyncSender<Result<Option<mpsc::UnboundedReceiver<Event>>, ()>>,
    cmd_rx: mpsc::UnboundedReceiver<Command>,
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
        let conn = match connect_serving(tx).await {
            Ok(c) => c,
            Err(err) => {
                log::warn!("session D-Bus unavailable: {err}");
                let _ = ready_tx.send(Err(()));
                return;
            }
        };
        let dbus = match DBusProxy::new(&conn).await {
            Ok(d) => d,
            Err(err) => {
                log::warn!("D-Bus proxy unavailable: {err}");
                let _ = ready_tx.send(Err(()));
                return;
            }
        };

        let reply = dbus_request_name(&dbus, APP_BUS_NAME, false, true).await;
        match reply {
            Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => {
                // Unblock main() as soon as single-instance ownership is settled;
                // FileManager1's object path is already registered above, so
                // updating our flags without `DoNotQueue` and queueing for
                // FileManager1 right after keeps extra round-trips off the
                // startup path while keeping this window in the D-Bus queue if
                // another window later takes ownership via `ReplaceExisting`.
                let _ = ready_tx.send(Ok(Some(rx)));
                let owns_app = request_name_coop(&dbus, APP_BUS_NAME, false).await;
                let owns_fm = request_name_coop(&dbus, FILE_MANAGER_BUS_NAME, false).await;
                serve_until_exit(conn, dbus, cmd_rx, owns_app, owns_fm, None, None).await;
            }
            Ok(RequestNameReply::Exists | RequestNameReply::InQueue) => {
                match forward_open(&conn, &open_paths, &activation_token).await {
                    Ok(()) => {
                        let _ = ready_tx.send(Ok(None));
                    }
                    Err(err) => {
                        // The previous owner may have exited mid-call: queue
                        // for both names and open our own window instead of
                        // running disconnected from D-Bus.
                        log::warn!("failed to forward open request to {APP_BUS_NAME}: {err}");
                        let owns_app = request_name_coop(&dbus, APP_BUS_NAME, false).await;
                        let _ = ready_tx.send(Ok(Some(rx)));
                        let owns_fm = request_name_coop(&dbus, FILE_MANAGER_BUS_NAME, false).await;
                        serve_until_exit(conn, dbus, cmd_rx, owns_app, owns_fm, None, None).await;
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

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    const HELPER_OUT: &str = "LUME_FILES_DBUS_TEST_OUT";
    const HELPER_TARGET: &str = "LUME_FILES_DBUS_TEST_TARGET";
    const HELPER_NEW_WINDOW: &str = "LUME_FILES_DBUS_TEST_NEW_WINDOW";

    #[test]
    fn launch_action_decision_matrix() {
        assert_eq!(launch_action(false, false), LaunchAction::NewWindow);
        assert_eq!(launch_action(false, true), LaunchAction::ForwardOrOpen);
        assert_eq!(launch_action(true, false), LaunchAction::NewWindow);
        assert_eq!(launch_action(true, true), LaunchAction::NewWindow);
    }

    struct PrivateBus {
        child: Child,
        address: String,
        dir: PathBuf,
    }

    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl PrivateBus {
        fn start(tag: &str, service_exec: Option<&Path>) -> Option<Self> {
            static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("lume-files-dbus-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let services_dir = dir.join("services");
            std::fs::create_dir_all(&services_dir).unwrap();

            if let Some(exec) = service_exec {
                std::fs::write(
                    services_dir.join("org.freedesktop.FileManager1.service"),
                    format!(
                        "[D-BUS Service]\nName={FILE_MANAGER_BUS_NAME}\nExec={}\n",
                        exec.display()
                    ),
                )
                .unwrap();
            }

            let conf = dir.join("session.conf");
            std::fs::write(
                &conf,
                format!(
                    "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\"\n\
                     \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n\
                     <busconfig>\n\
                       <type>session</type>\n\
                       <listen>unix:tmpdir={}</listen>\n\
                       <servicedir>{}</servicedir>\n\
                       <policy context=\"default\">\n\
                         <allow send_destination=\"*\" eavesdrop=\"true\"/>\n\
                         <allow eavesdrop=\"true\"/>\n\
                         <allow own=\"*\"/>\n\
                       </policy>\n\
                     </busconfig>\n",
                    dir.display(),
                    services_dir.display(),
                ),
            )
            .unwrap();

            let mut child = Command::new("dbus-daemon")
                .args(["--nofork", "--nopidfile", "--print-address=1", "--config-file"])
                .arg(&conf)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .ok()?;

            let stdout = child.stdout.take()?;
            let mut reader = BufReader::new(stdout);
            let mut address = String::new();
            if reader.read_line(&mut address).ok()? == 0 {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
            let address = address.trim().to_string();
            Some(Self { child, address, dir })
        }
    }

    fn wait_for_text(path: &Path, needle: &str, timeout: Duration) -> String {
        let start = Instant::now();
        loop {
            let text = std::fs::read_to_string(path).unwrap_or_default();
            if text.contains(needle) || start.elapsed() >= timeout {
                return text;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
    }

    /// Child process helper used by the D-Bus single-instance and FileManager1
    /// tests. No-op in a normal test run.
    #[test]
    fn dbus_test_helper() {
        let Ok(out_path) = std::env::var(HELPER_OUT) else {
            return;
        };
        let targets: Vec<crate::target::Target> = std::env::var(HELPER_TARGET)
            .ok()
            .filter(|s| !s.is_empty())
            .into_iter()
            .filter_map(|s| crate::target::Target::parse(&s))
            .collect();

        let new_window = std::env::var(HELPER_NEW_WINDOW).ok().as_deref() == Some("1");
        let single = spawn_start_or_forward(&targets, new_window);
        let append = |line: &str| {
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&out_path)
                .unwrap();
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        };

        if single.forwarded() {
            append("role=forwarded");
            return;
        }
        append("role=owner");

        let rx = RECEIVER.get().and_then(|m| m.lock().ok().and_then(|mut g| g.take()));
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async move {
            let out_for_task = out_path.clone();
            let pump = tokio::spawn(async move {
                let Some(mut rx) = rx else { return };
                while let Some(ev) = rx.recv().await {
                    let line = match ev {
                        Event::Open { targets, activation_token } => {
                            let args: Vec<String> = targets.iter().map(crate::target::Target::to_arg).collect();
                            if activation_token.is_empty() {
                                format!("open={}", args.join(","))
                            } else {
                                format!("open={}|{activation_token}", args.join(","))
                            }
                        }
                        Event::ShowItems { paths, startup_id } => {
                            let ps: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                            format!("show_items={}|{startup_id}", ps.join(","))
                        }
                        Event::ShowFolders { paths, startup_id } => {
                            let ps: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                            format!("show_folders={}|{startup_id}", ps.join(","))
                        }
                        Event::ShowItemProperties { paths, startup_id } => {
                            let ps: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                            format!("show_props={}|{startup_id}", ps.join(","))
                        }
                    };
                    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&out_for_task) {
                        let _ = writeln!(f, "{line}");
                        let _ = f.flush();
                    }
                }
            });
            // Keep running until stdin closes; a "focus" line simulates
            // gaining window focus (`claim_active_window`).
            let _ = tokio::task::spawn_blocking(move || {
                let stdin = std::io::stdin();
                for line in stdin.lock().lines().map_while(Result::ok) {
                    if line.trim() == "focus" {
                        claim_active_window();
                    }
                }
            })
            .await;
            if std::env::var("LUME_FILES_DBUS_TEST_STAY_MS")
                .ok()
                .and_then(|s| s.parse::<u64>().ok())
                .is_some_and(|ms| ms > 0)
            {
                let ms = std::env::var("LUME_FILES_DBUS_TEST_STAY_MS").unwrap().parse::<u64>().unwrap();
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
            pump.abort();
        });
    }

    #[test]
    fn concurrent_launches_keep_one_process_and_file_manager1_works_open_and_closed() {
        let Some(bus) = PrivateBus::start("concurrent", None) else {
            // Skip cleanly only if dbus-daemon is not installed in the test environment.
            return;
        };
        let exe = std::env::current_exe().unwrap();
        let out_a = bus.dir.join("a.log");
        let out_b = bus.dir.join("b.log");

        // 1. Two launches at the exact same instant must settle to one owner + one forwarded exit.
        let mut child_a = Command::new(&exe)
            .args(["--exact", "dbus::tests::dbus_test_helper"])
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .env(HELPER_OUT, &out_a)
            .env(HELPER_TARGET, "/tmp/p7c-one")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut child_b = Command::new(&exe)
            .args(["--exact", "dbus::tests::dbus_test_helper"])
            .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
            .env(HELPER_OUT, &out_b)
            .env(HELPER_TARGET, "/tmp/p7c-two")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        let text_a = wait_for_text(&out_a, "role=", Duration::from_secs(5));
        let text_b = wait_for_text(&out_b, "role=", Duration::from_secs(5));
        let a_owner = text_a.contains("role=owner");
        let b_owner = text_b.contains("role=owner");
        assert!(
            a_owner ^ b_owner,
            "expected exactly one owner and one forwarded instance; a={text_a:?} b={text_b:?}"
        );

        let (owner_child, fwd_child, owner_log, expected_fwd_path) = if a_owner {
            (&mut child_a, &mut child_b, &out_a, "/tmp/p7c-two")
        } else {
            (&mut child_b, &mut child_a, &out_b, "/tmp/p7c-one")
        };

        // The forwarded process must exit cleanly with status 0 while the owner stays alive
        // and receives the forwarded target path.
        let deadline = Instant::now() + Duration::from_secs(5);
        let fwd_status = loop {
            if let Some(st) = fwd_child.try_wait().unwrap() {
                break st;
            }
            assert!(Instant::now() < deadline, "forwarded second instance did not exit");
            std::thread::sleep(Duration::from_millis(15));
        };
        assert!(fwd_status.success(), "forwarded instance exited with {fwd_status}");
        assert!(owner_child.try_wait().unwrap().is_none(), "owner process exited unexpectedly");

        let owner_text = wait_for_text(owner_log, expected_fwd_path, Duration::from_secs(5));
        assert!(
            owner_text.contains(&format!("open={expected_fwd_path}")),
            "owner did not receive forwarded path {expected_fwd_path}: {owner_text:?}"
        );

        // 2. FileManager1.ShowItems works while Files is already open (acquired off the
        // window-creation critical path right after org.lumeos.Files).
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let conn = zbus::connection::Builder::address(bus.address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            // Wait briefly for the background RequestName(FileManager1) to land.
            let wait_start = Instant::now();
            loop {
                let res = conn
                    .call_method(
                        Some(FILE_MANAGER_BUS_NAME),
                        FILE_MANAGER_OBJECT_PATH,
                        Some(FILE_MANAGER_BUS_NAME),
                        "ShowItems",
                        &(vec!["file:///etc/hosts".to_string()], "open-tok".to_string()),
                    )
                    .await;
                if res.is_ok() {
                    break;
                }
                assert!(
                    wait_start.elapsed() < Duration::from_secs(3),
                    "FileManager1.ShowItems (open) failed: {res:?}"
                );
                tokio::time::sleep(Duration::from_millis(15)).await;
            }
        });
        let owner_text = wait_for_text(owner_log, "show_items=/etc/hosts|open-tok", Duration::from_secs(3));
        assert!(
            owner_text.contains("show_items=/etc/hosts|open-tok"),
            "open owner missed FileManager1.ShowItems: {owner_text:?}"
        );

        drop(owner_child.stdin.take());
        let _ = owner_child.wait();
        drop(bus);

        // 3. FileManager1.ShowItems works when Files is closed (D-Bus service activation).
        let act_dir = std::env::temp_dir().join(format!("lume-files-dbus-act-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&act_dir);
        std::fs::create_dir_all(&act_dir).unwrap();
        let act_log = act_dir.join("activated.log");
        let act_err = act_dir.join("activated.err");
        let wrapper = act_dir.join("activate-helper.sh");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\n\
                 export {HELPER_OUT}='{}'\n\
                 export LUME_FILES_DBUS_TEST_STAY_MS=600\n\
                 exec '{}' --exact dbus::tests::dbus_test_helper --nocapture >/dev/null 2>'{}'\n",
                act_log.display(),
                exe.display(),
                act_err.display(),
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();

        let bus_closed = PrivateBus::start("activated", Some(&wrapper)).expect("private activation bus");
        let call_res = rt.block_on(async {
            let conn = zbus::connection::Builder::address(bus_closed.address.as_str())
                .unwrap()
                .build()
                .await
                .unwrap();
            conn.call_method(
                Some(FILE_MANAGER_BUS_NAME),
                FILE_MANAGER_OBJECT_PATH,
                Some(FILE_MANAGER_BUS_NAME),
                "ShowItems",
                &(vec!["file:///etc/hostname".to_string()], "closed-tok".to_string()),
            )
            .await
        });
        if let Err(err) = call_res {
            let err_log = std::fs::read_to_string(&act_err).unwrap_or_default();
            let out_log = std::fs::read_to_string(&act_log).unwrap_or_default();
            drop(bus_closed);
            let _ = std::fs::remove_dir_all(&act_dir);
            panic!("FileManager1.ShowItems via D-Bus activation failed: {err:?}\nlog={out_log:?}\nstderr={err_log}");
        }

        let act_text = wait_for_text(&act_log, "show_items=/etc/hostname|closed-tok", Duration::from_secs(5));
        drop(bus_closed);
        let _ = std::fs::remove_dir_all(&act_dir);
        assert!(
            act_text.contains("role=owner") && act_text.contains("show_items=/etc/hostname|closed-tok"),
            "closed-app D-Bus activation did not deliver ShowItems: {act_text:?}"
        );
    }

    #[test]
    fn two_windows_queue_on_dbus_and_second_takes_over_when_first_closes() {
        let Some(bus) = PrivateBus::start("failover", None) else {
            return;
        };
        let exe = std::env::current_exe().unwrap();
        let out_a = bus.dir.join("win-a.log");
        let out_b = bus.dir.join("win-b.log");
        let out_c = bus.dir.join("fwd-c.log");
        let out_d = bus.dir.join("fwd-d.log");

        let spawn_helper = |target: &str, new_window: bool, out: &Path| {
            Command::new(&exe)
                .args(["--exact", "dbus::tests::dbus_test_helper"])
                .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
                .env(HELPER_OUT, out)
                .env(HELPER_TARGET, target)
                .env(HELPER_NEW_WINDOW, if new_window { "1" } else { "0" })
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap()
        };

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let client = rt
            .block_on(async { zbus::connection::Builder::address(bus.address.as_str())?.build().await })
            .unwrap();

        let owner_pid = |name: &str| -> Option<u32> {
            rt.block_on(async {
                client
                    .call_method(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        Some("org.freedesktop.DBus"),
                        "GetConnectionUnixProcessID",
                        &(name,),
                    )
                    .await
                    .ok()?
                    .body()
                    .deserialize::<u32>()
                    .ok()
            })
        };

        let queued_count = |name: &str| -> usize {
            rt.block_on(async {
                client
                    .call_method(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        Some("org.freedesktop.DBus"),
                        "ListQueuedOwners",
                        &(name,),
                    )
                    .await
                    .ok()
                    .and_then(|m| m.body().deserialize::<Vec<String>>().ok())
                    .map_or(0, |v| v.len())
            })
        };

        let wait_until = |timeout: Duration, pred: &mut dyn FnMut() -> bool| -> bool {
            let start = Instant::now();
            while !pred() {
                if start.elapsed() >= timeout {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            true
        };

        // 1. Window A starts with no path -> opens and owns both bus names.
        let mut win_a = spawn_helper("", false, &out_a);
        let pid_a = win_a.id();
        assert!(
            wait_until(Duration::from_secs(5), &mut || {
                owner_pid(APP_BUS_NAME) == Some(pid_a)
                    && owner_pid(FILE_MANAGER_BUS_NAME) == Some(pid_a)
            }),
            "Window A never acquired both bus names"
        );

        // 2. Window B starts with `--new-window /usr` -> opens as a second process
        //    and queues on both names without replacing Window A.
        let mut win_b = spawn_helper("/usr", true, &out_b);
        let pid_b = win_b.id();
        assert!(
            wait_until(Duration::from_secs(5), &mut || {
                std::fs::read_to_string(&out_b).unwrap_or_default().contains("role=owner")
                    && queued_count(APP_BUS_NAME) >= 2
                    && queued_count(FILE_MANAGER_BUS_NAME) >= 2
            }),
            "Window B did not open and queue for both names (app_q={}, fm_q={})",
            queued_count(APP_BUS_NAME),
            queued_count(FILE_MANAGER_BUS_NAME)
        );
        assert!(win_b.try_wait().unwrap().is_none(), "Window B exited unexpectedly");
        assert_eq!(owner_pid(APP_BUS_NAME), Some(pid_a));
        assert_eq!(owner_pid(FILE_MANAGER_BUS_NAME), Some(pid_a));

        // 3. Path launch without `--new-window` forwards to Window A and exits 0.
        let mut fwd_c = spawn_helper("/etc", false, &out_c);
        assert!(fwd_c.wait().unwrap().success());
        assert!(wait_for_text(&out_c, "role=forwarded", Duration::from_secs(3)).contains("role=forwarded"));
        assert!(wait_for_text(&out_a, "open=/etc", Duration::from_secs(3)).contains("open=/etc"));

        // 4. Close Window A -> Window B automatically assumes both names.
        drop(win_a.stdin.take());
        let _ = win_a.wait();
        assert!(
            wait_until(Duration::from_secs(5), &mut || {
                owner_pid(APP_BUS_NAME) == Some(pid_b)
                    && owner_pid(FILE_MANAGER_BUS_NAME) == Some(pid_b)
            }),
            "Window B did not inherit both names after Window A closed (app={:?}, fm={:?})",
            owner_pid(APP_BUS_NAME),
            owner_pid(FILE_MANAGER_BUS_NAME)
        );

        // 5. FileManager1.ShowItems now goes straight to Window B.
        rt.block_on(async {
            client
                .call_method(
                    Some(FILE_MANAGER_BUS_NAME),
                    FILE_MANAGER_OBJECT_PATH,
                    Some(FILE_MANAGER_BUS_NAME),
                    "ShowItems",
                    &(vec!["file:///var/log".to_string()], "failover-tok".to_string()),
                )
                .await
                .unwrap();
        });
        assert!(
            wait_for_text(&out_b, "show_items=/var/log|failover-tok", Duration::from_secs(3))
                .contains("show_items=/var/log|failover-tok"),
            "Window B missed FileManager1.ShowItems after failover"
        );

        // 6. Path launch without `--new-window` now forwards to Window B and exits 0.
        let mut fwd_d = spawn_helper("/tmp", false, &out_d);
        assert!(fwd_d.wait().unwrap().success());
        assert!(wait_for_text(&out_d, "role=forwarded", Duration::from_secs(3)).contains("role=forwarded"));
        assert!(wait_for_text(&out_b, "open=/tmp", Duration::from_secs(3)).contains("open=/tmp"));

        drop(win_b.stdin.take());
        let _ = win_b.wait();
    }

    #[test]
    fn focus_transfers_dbus_ownership_to_last_used_window_and_forwards_activation_token() {
        let Some(bus) = PrivateBus::start("focus-handoff", None) else {
            return;
        };
        let exe = std::env::current_exe().unwrap();
        let out_a = bus.dir.join("win-a.log");
        let out_b = bus.dir.join("win-b.log");
        let out_fwd1 = bus.dir.join("fwd-1.log");
        let out_fwd2 = bus.dir.join("fwd-2.log");
        let out_fwd3 = bus.dir.join("fwd-3.log");

        let spawn_helper = |target: &str, new_window: bool, token: Option<&str>, out: &Path| {
            let mut cmd = Command::new(&exe);
            cmd.args(["--exact", "dbus::tests::dbus_test_helper"])
                .env("DBUS_SESSION_BUS_ADDRESS", &bus.address)
                .env(HELPER_OUT, out)
                .env(HELPER_TARGET, target)
                .env(HELPER_NEW_WINDOW, if new_window { "1" } else { "0" })
                .env_remove("XDG_ACTIVATION_TOKEN")
                .env_remove("DESKTOP_STARTUP_ID")
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            if let Some(tok) = token {
                cmd.env("XDG_ACTIVATION_TOKEN", tok);
            }
            cmd.spawn().unwrap()
        };

        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let client = rt
            .block_on(async { zbus::connection::Builder::address(bus.address.as_str())?.build().await })
            .unwrap();
        let owner_pid = |name: &str| -> Option<u32> {
            rt.block_on(async {
                client
                    .call_method(
                        Some("org.freedesktop.DBus"),
                        "/org/freedesktop/DBus",
                        Some("org.freedesktop.DBus"),
                        "GetConnectionUnixProcessID",
                        &(name,),
                    )
                    .await
                    .ok()?
                    .body()
                    .deserialize::<u32>()
                    .ok()
            })
        };
        let wait_until = |timeout: Duration, pred: &mut dyn FnMut() -> bool| -> bool {
            let start = Instant::now();
            while !pred() {
                if start.elapsed() >= timeout {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
            true
        };

        // 1. Window A opens and owns both bus names.
        let mut win_a = spawn_helper("", false, None, &out_a);
        let pid_a = win_a.id();
        assert!(wait_until(Duration::from_secs(5), &mut || {
            owner_pid(APP_BUS_NAME) == Some(pid_a)
                && owner_pid(FILE_MANAGER_BUS_NAME) == Some(pid_a)
        }));

        // 2. Window B opens with --new-window (unfocused -> queued behind A).
        let mut win_b = spawn_helper("/usr", true, None, &out_b);
        let pid_b = win_b.id();
        assert!(wait_for_text(&out_b, "role=owner", Duration::from_secs(5)).contains("role=owner"));
        assert_eq!(owner_pid(APP_BUS_NAME), Some(pid_a));

        // 3. Focusing Window B promotes B to primary owner of both bus names.
        writeln!(win_b.stdin.as_mut().unwrap(), "focus").unwrap();
        win_b.stdin.as_mut().unwrap().flush().unwrap();
        assert!(
            wait_until(Duration::from_secs(5), &mut || {
                owner_pid(APP_BUS_NAME) == Some(pid_b)
                    && owner_pid(FILE_MANAGER_BUS_NAME) == Some(pid_b)
            }),
            "focusing Window B did not transfer ownership (app={:?}, fm={:?})",
            owner_pid(APP_BUS_NAME),
            owner_pid(FILE_MANAGER_BUS_NAME)
        );

        // 4. Opening a folder with XDG_ACTIVATION_TOKEN lands on B with the token.
        let mut fwd1 = spawn_helper("/etc", false, Some("tok-for-b"), &out_fwd1);
        assert!(fwd1.wait().unwrap().success());
        assert!(wait_for_text(&out_b, "open=/etc|tok-for-b", Duration::from_secs(3)).contains("open=/etc|tok-for-b"));

        // 5. Refocusing Window A transfers ownership back to A.
        writeln!(win_a.stdin.as_mut().unwrap(), "focus").unwrap();
        win_a.stdin.as_mut().unwrap().flush().unwrap();
        assert!(
            wait_until(Duration::from_secs(5), &mut || {
                owner_pid(APP_BUS_NAME) == Some(pid_a)
                    && owner_pid(FILE_MANAGER_BUS_NAME) == Some(pid_a)
            }),
            "refocusing Window A did not reclaim ownership"
        );
        let mut fwd2 = spawn_helper("/var", false, Some("tok-for-a"), &out_fwd2);
        assert!(fwd2.wait().unwrap().success());
        assert!(wait_for_text(&out_a, "open=/var|tok-for-a", Duration::from_secs(3)).contains("open=/var|tok-for-a"));

        // 6. Closing Window A automatically fails over to Window B (still queued).
        drop(win_a.stdin.take());
        let _ = win_a.wait();
        assert!(wait_until(Duration::from_secs(5), &mut || {
            owner_pid(APP_BUS_NAME) == Some(pid_b)
                && owner_pid(FILE_MANAGER_BUS_NAME) == Some(pid_b)
        }));
        let mut fwd3 = spawn_helper("/tmp", false, Some("tok-after-close"), &out_fwd3);
        assert!(fwd3.wait().unwrap().success());
        assert!(
            wait_for_text(&out_b, "open=/tmp|tok-after-close", Duration::from_secs(3))
                .contains("open=/tmp|tok-after-close")
        );

        drop(win_b.stdin.take());
        let _ = win_b.wait();

        // 7. Defect 5: A window launched via ForwardOrOpen (with a path) that
        //    becomes owner must stay in the D-Bus queue after being replaced by
        //    another window, reclaiming `org.lumeos.Files` when that window closes.
        let out_p1 = bus.dir.join("p1.out");
        let out_p2 = bus.dir.join("p2.out");
        let mut win_p1 = spawn_helper("/tmp", false, None, &out_p1);
        let pid_p1 = win_p1.id();
        assert!(wait_until(Duration::from_secs(5), &mut || {
            owner_pid(APP_BUS_NAME) == Some(pid_p1)
                && owner_pid(FILE_MANAGER_BUS_NAME) == Some(pid_p1)
        }));
        let mut win_p2 = spawn_helper("/usr", true, None, &out_p2);
        let pid_p2 = win_p2.id();
        assert!(wait_for_text(&out_p2, "role=owner", Duration::from_secs(5)).contains("role=owner"));
        writeln!(win_p2.stdin.as_mut().unwrap(), "focus").unwrap();
        win_p2.stdin.as_mut().unwrap().flush().unwrap();
        assert!(wait_until(Duration::from_secs(5), &mut || {
            owner_pid(APP_BUS_NAME) == Some(pid_p2)
        }));
        drop(win_p2.stdin.take());
        let _ = win_p2.wait();
        assert!(
            wait_until(Duration::from_secs(5), &mut || {
                owner_pid(APP_BUS_NAME) == Some(pid_p1)
            }),
            "Defect 5: ForwardOrOpen window dropped off org.lumeos.Files queue after being replaced (owner={:?})",
            owner_pid(APP_BUS_NAME)
        );
        drop(win_p1.stdin.take());
        let _ = win_p1.wait();
    }
}
