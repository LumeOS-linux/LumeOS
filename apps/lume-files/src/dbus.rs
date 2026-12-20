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

/// Starts claiming `org.lumeos.Files` on the session bus in a background thread
/// without blocking `main()`, so startup work (such as reading settings) can
/// run in parallel until [`SingleInstance::forwarded`] is checked.
///
/// Both `org.lumeos.Files` and `org.freedesktop.FileManager1` object paths are
/// registered before requesting any bus name; `org.freedesktop.FileManager1`
/// itself is requested right after unblocking `main()` so its extra D-Bus
/// round-trip stays off the window-creation critical path.
pub fn spawn_start_or_forward(targets: &[crate::target::Target]) -> SingleInstance {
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
        return SingleInstance { rx: None };
    }
    SingleInstance { rx: Some(ready_rx) }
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
                // Unblock main() as soon as single-instance ownership is settled;
                // FileManager1's object path is already registered above, so
                // claiming its bus name right after keeps its round-trip off
                // the window-creation path without missing D-Bus activation calls.
                let _ = ready_tx.send(Ok(Some(rx)));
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

#[cfg(test)]
mod tests {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use super::*;

    const HELPER_OUT: &str = "LUME_FILES_DBUS_TEST_OUT";
    const HELPER_TARGET: &str = "LUME_FILES_DBUS_TEST_TARGET";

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

        let single = spawn_start_or_forward(&targets);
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
                        Event::Open(ts) => {
                            let args: Vec<String> = ts.iter().map(crate::target::Target::to_arg).collect();
                            format!("open={}", args.join(","))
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
            // Keep running until stdin closes (or for activated services with
            // null stdin, briefly after receiving the event).
            let mut buf = Vec::new();
            let _ = tokio::task::spawn_blocking(move || std::io::stdin().read_to_end(&mut buf)).await;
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
}
