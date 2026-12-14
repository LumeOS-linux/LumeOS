// SPDX-License-Identifier: GPL-3.0-or-later
//! "Always Active" (caffeine): mirrors `always_active` in
//! `~/.config/lumeos/settings.json`, writes it through
//! [`lume_settings_core::store::Store`], and while it is on holds the two
//! locks that keep the session awake (services/Caffeine.qml):
//!
//! - logind `Inhibit("idle:handle-lid-switch")`: logind's IdleAction and the
//!   lid. `sleep` stays out on purpose: the power menu's Suspend must work.
//!   Held as the fd logind hands back; closing it lets go.
//! - `org.freedesktop.ScreenSaver.Inhibit` on the session bus, which hypridle
//!   owns: no idle lock, DPMS off or suspend (the QML used zwp_idle_inhibit on
//!   the topbar for this; the D-Bus lock needs no surface).
//!
//! Both live in this process, so they go with it: no child to orphan (the
//! QML's systemd-inhibit outlived a killed shell). Settings is watched by
//! inotify on its folder (atomic renames keep firing), asleep at rest.

use std::path::Path;
use std::sync::Mutex;

use lume_settings_core::store::{self, Store};
use lume_settings_core::watch as file_watch;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

use crate::hypr::publish;

const KEY: &str = "always_active";

/// Serializes in-process writes so concurrent calls do not collide on
/// `store::write_atomic`'s per-PID temporary file.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// Current "Always Active" state read from `settings.json`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    /// Whether idle/lid suspend is inhibited (`always_active` in `settings.json`).
    pub active: bool,
}

/// Starts the `settings.json` watcher and publishes `always_active` on change.
///
/// Watches the parent directory via inotify (`MOVED_TO`, `CLOSE_WRITE`,
/// `CREATE`, `DELETE`) so atomic rename writes from the shell or Settings app
/// are observed without polling.
pub fn spawn() -> watch::Receiver<State> {
    let (tx, rx) = watch::channel(State::default());
    let (active_tx, active_rx) = watch::channel(false);
    if !crate::observer::on() {
        tokio::spawn(hold_while_active(active_rx));
    }
    let path = store::default_path();
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
    let watch_path = path.clone();
    if let Err(err) = std::thread::Builder::new()
        .name("lume-caffeine".into())
        .spawn(move || {
            if let Err(e) = file_watch::watch_file(&watch_path, || {
                let _ = ev_tx.send(());
            }) {
                log::warn!("caffeine: watching {}: {e}", watch_path.display());
            }
        })
    {
        log::warn!("caffeine: watcher thread failed: {err}");
    }

    tokio::spawn(async move {
        let mut st = Store::open(&path);
        if st.is_read() {
            let active = st.bool(KEY, false);
            active_tx.send_replace(active);
            publish(&tx, State { active });
        }
        loop {
            tokio::select! {
                // The bar let go of this service: the locks go with it.
                _ = tx.closed() => break,
                ev = ev_rx.recv() => if ev.is_none() { break },
            }
            while ev_rx.try_recv().is_ok() {}
            match st.reload() {
                Ok(()) => {
                    let active = st.bool(KEY, false);
                    active_tx.send_replace(active);
                    publish(&tx, State { active });
                }
                // A write in progress or a hand edit: the locks stay as they are.
                Err(e) => log::warn!("caffeine: reload failed: {e}"),
            }
        }
    });
    rx
}

/// The two locks while held.
struct Locks {
    /// logind's inhibitor: released when this fd closes.
    _logind: Option<zbus::zvariant::OwnedFd>,
    /// The session connection that asked, and hypridle's cookie.
    screensaver: Option<(zbus::Connection, u32)>,
}

impl Locks {
    async fn take() -> Locks {
        let system = zbus::Connection::system().await.inspect_err(|e| log::warn!("caffeine: system bus: {e}")).ok();
        let session = zbus::Connection::session().await.inspect_err(|e| log::warn!("caffeine: session bus: {e}")).ok();
        Locks::take_on(system.as_ref(), session).await
    }

    /// The locks from logind on `system` and the screensaver on `session`.
    async fn take_on(system: Option<&zbus::Connection>, session: Option<zbus::Connection>) -> Locks {
        let logind = match system {
            Some(conn) => conn
                .call_method(
                    Some("org.freedesktop.login1"),
                    "/org/freedesktop/login1",
                    Some("org.freedesktop.login1.Manager"),
                    "Inhibit",
                    &("idle:handle-lid-switch", "lumeos", "Always Active", "block"),
                )
                .await
                .and_then(|reply| reply.body().deserialize::<zbus::zvariant::OwnedFd>())
                .inspect_err(|e| log::warn!("caffeine: logind inhibit: {e}"))
                .ok(),
            None => None,
        };
        let screensaver = match session {
            Some(conn) => conn
                .call_method(
                    Some("org.freedesktop.ScreenSaver"),
                    "/org/freedesktop/ScreenSaver",
                    Some("org.freedesktop.ScreenSaver"),
                    "Inhibit",
                    &("lumeos", "Always Active"),
                )
                .await
                .and_then(|reply| reply.body().deserialize::<u32>())
                .inspect_err(|e| log::warn!("caffeine: screensaver inhibit: {e}"))
                .ok()
                .map(|cookie| (conn, cookie)),
            None => None,
        };
        Locks { _logind: logind, screensaver }
    }

    async fn release(self) {
        if let Some((conn, cookie)) = &self.screensaver {
            let _ = conn
                .call_method(
                    Some("org.freedesktop.ScreenSaver"),
                    "/org/freedesktop/ScreenSaver",
                    Some("org.freedesktop.ScreenSaver"),
                    "UnInhibit",
                    &(*cookie,),
                )
                .await
                .inspect_err(|e| log::warn!("caffeine: screensaver uninhibit: {e}"));
        }
        // logind's fd closes as `self` drops.
    }
}

/// Holds the locks while `active` is on; lets go when it turns off or the
/// service ends.
async fn hold_while_active(mut active: watch::Receiver<bool>) {
    let mut held: Option<Locks> = None;
    loop {
        let on = *active.borrow_and_update();
        match (on, held.is_some()) {
            (true, false) => held = Some(Locks::take().await),
            (false, true) => {
                if let Some(locks) = held.take() {
                    locks.release().await;
                }
            }
            _ => {}
        }
        if active.changed().await.is_err() {
            break;
        }
    }
    if let Some(locks) = held.take() {
        locks.release().await;
    }
}

fn set_at(path: &Path, active: bool) -> Result<(), store::Error> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut st = Store::open(path);
    st.set(KEY, Value::Bool(active))
}

/// Persists `always_active` to `settings.json` through [`Store`].
///
/// Refuses to write if `settings.json` could not be read, so defaults are
/// never written over a missing or unreadable settings file.
pub async fn set(active: bool) {
    let res = tokio::task::spawn_blocking(move || set_at(&store::default_path(), active)).await;
    match res {
        Ok(Ok(())) => {}
        Ok(Err(e)) => log::warn!("caffeine: write failed: {e}"),
        Err(e) => log::warn!("caffeine: write task failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// What the fake services were asked.
    #[derive(Default)]
    struct Seen {
        inhibit: Vec<(String, String, String, String)>,
        screensaver: Vec<String>,
    }

    struct FakeLogind {
        seen: Arc<Mutex<Seen>>,
        /// The write end handed out; the test keeps the read end.
        fd: Mutex<Option<std::os::fd::OwnedFd>>,
    }

    #[zbus::interface(name = "org.freedesktop.login1.Manager")]
    impl FakeLogind {
        fn inhibit(&self, what: String, who: String, why: String, mode: String) -> zbus::zvariant::OwnedFd {
            self.seen.lock().unwrap().inhibit.push((what, who, why, mode));
            self.fd.lock().unwrap().take().expect("one inhibit").into()
        }
    }

    struct FakeScreenSaver {
        seen: Arc<Mutex<Seen>>,
    }

    #[zbus::interface(name = "org.freedesktop.ScreenSaver")]
    impl FakeScreenSaver {
        fn inhibit(&self, app: String, reason: String) -> u32 {
            self.seen.lock().unwrap().screensaver.push(format!("inhibit {app} {reason}"));
            7
        }
        fn un_inhibit(&self, cookie: u32) {
            self.seen.lock().unwrap().screensaver.push(format!("uninhibit {cookie}"));
        }
    }

    /// A private bus for the test (a `dbus-daemon` of its own, gone with
    /// the guard): None where there is no dbus-daemon.
    struct Bus(std::process::Child, String);

    impl Drop for Bus {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn private_bus() -> Option<Bus> {
        use std::io::BufRead;
        let mut child = std::process::Command::new("dbus-daemon")
            .args(["--session", "--nofork", "--print-address"])
            .stdout(std::process::Stdio::piped())
            .spawn()
            .ok()?;
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        Some(Bus(child, line.trim().to_string()))
    }

    async fn connect(addr: &str) -> zbus::Connection {
        zbus::connection::Builder::address(addr).unwrap().build().await.unwrap()
    }

    /// The locks are asked for as Caffeine.qml did, and let go: the logind
    /// fd closes (its pipe reads EOF) and the cookie is handed back.
    #[tokio::test]
    async fn takes_and_releases_both_locks() {
        let seen = Arc::new(Mutex::new(Seen::default()));
        let (read_end, write_end) = std::io::pipe().unwrap();
        let read_end = std::os::fd::OwnedFd::from(read_end);
        let logind = FakeLogind { seen: seen.clone(), fd: Mutex::new(Some(write_end.into())) };
        let Some(bus) = private_bus() else { return };
        let _server = zbus::connection::Builder::address(bus.1.as_str())
            .unwrap()
            .name("org.freedesktop.login1")
            .unwrap()
            .name("org.freedesktop.ScreenSaver")
            .unwrap()
            .serve_at("/org/freedesktop/login1", logind)
            .unwrap()
            .serve_at("/org/freedesktop/ScreenSaver", FakeScreenSaver { seen: seen.clone() })
            .unwrap()
            .build()
            .await
            .unwrap();
        let system = connect(&bus.1).await;
        let session = connect(&bus.1).await;

        let locks = Locks::take_on(Some(&system), Some(session)).await;
        assert!(locks._logind.is_some());
        {
            let seen = seen.lock().unwrap();
            assert_eq!(
                seen.inhibit,
                vec![("idle:handle-lid-switch".into(), "lumeos".into(), "Always Active".into(), "block".into())]
            );
            assert_eq!(seen.screensaver, vec!["inhibit lumeos Always Active".to_string()]);
        }
        // Held: the pipe has a writer, so a read would block.
        rustix::fs::fcntl_setfl(&read_end, rustix::fs::OFlags::NONBLOCK).unwrap();
        let mut buf = [0u8; 1];
        assert!(rustix::io::read(&read_end, &mut buf).is_err(), "logind lock held");

        locks.release().await;
        assert_eq!(seen.lock().unwrap().screensaver.last().map(String::as_str), Some("uninhibit 7"));
        // The copies on the way (the test's dbus-daemon, the fake logind's reply)
        // close a moment after the reply is out: wait for the end, not at once.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let closed = loop {
            match rustix::io::read(&read_end, &mut buf) {
                Ok(n) => break n,
                Err(rustix::io::Errno::AGAIN) if std::time::Instant::now() < deadline => {
                    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                }
                Err(err) => panic!("logind fd still open: {err}"),
            }
        };
        assert_eq!(closed, 0, "logind fd closed");
    }

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("lume-caffeine-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn updates_only_always_active_and_keeps_unknown_keys() {
        let dir = tmpdir("roundtrip");
        let path = dir.join("settings.json");
        std::fs::write(&path, r##"{"always_active":false,"accent":"#0088ff","extra":{"k":1}}"##).unwrap();

        set_at(&path, true).unwrap();

        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(v["always_active"], true);
        assert_eq!(v["accent"], "#0088ff");
        assert_eq!(v["extra"]["k"], 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn refuses_to_write_when_missing_or_malformed() {
        let dir = tmpdir("refuse");
        let path = dir.join("settings.json");

        assert!(matches!(set_at(&path, true), Err(store::Error::NotRead)));
        assert!(!path.exists());

        std::fs::write(&path, "{ invalid").unwrap();
        assert!(matches!(set_at(&path, true), Err(store::Error::NotRead)));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{ invalid");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
