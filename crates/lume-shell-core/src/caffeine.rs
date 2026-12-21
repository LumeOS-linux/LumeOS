// SPDX-License-Identifier: GPL-3.0-or-later
//! "Always Active" (caffeine): mirrors `always_active` in
//! `~/.config/lumeos/settings.json`, writes it through
//! [`lume_settings_core::store::Store`], and while it is on holds the two
//! locks that keep the session awake (services/Caffeine.qml):
//!
//! - logind `Inhibit("idle:handle-lid-switch")`: logind's IdleAction and the
//!   lid. `sleep` stays out on purpose: the power menu's Suspend must work.
//!   Held as the fd logind hands back; closing it lets go.
//! - `org.freedesktop.ScreenSaver.Inhibit` on the session bus, which lume-idle
//!   owns: no idle lock, DPMS off or suspend (the QML used zwp_idle_inhibit on
//!   the topbar for this; the D-Bus lock needs no surface).
//!
//! Both live in this process, so they go with it: no child to orphan (the
//! QML's systemd-inhibit outlived a killed shell). Settings is watched by
//! inotify on its folder (atomic renames keep firing), asleep at rest.

use std::path::Path;
use std::sync::Mutex;

use futures_util::StreamExt;
use lume_settings_core::store::{self, Store};
use crate::file_watch;
use serde_json::Value;
use tokio::sync::{mpsc, watch};

use crate::hypr::publish;

const KEY: &str = "always_active";
const SCREENSAVER: &str = "org.freedesktop.ScreenSaver";
const SCREENSAVER_PATH: &str = "/org/freedesktop/ScreenSaver";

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
    tokio::spawn(file_watch::watch_to_channel("caffeine", path.clone(), ev_tx, || ()));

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
                Err(e) if e.is_not_found() => log::debug!("caffeine: reload skipped: {e}"),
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
    /// Session bus kept while active to watch `NameOwnerChanged` and release.
    session: Option<zbus::Connection>,
    /// Unique bus owner of `org.freedesktop.ScreenSaver` we inhibited, and its cookie.
    screensaver: Option<(String, u32)>,
}

async fn inhibit_screensaver(conn: &zbus::Connection, owner: &str) -> Option<u32> {
    conn.call_method(
        Some(owner),
        SCREENSAVER_PATH,
        Some(SCREENSAVER),
        "Inhibit",
        &("lumeos", "Always Active"),
    )
    .await
    .and_then(|reply| reply.body().deserialize::<u32>())
    .inspect_err(|e| log::warn!("caffeine: screensaver inhibit: {e}"))
    .ok()
}

async fn uninhibit_screensaver(conn: &zbus::Connection, owner: &str, cookie: u32) {
    let _ = conn
        .call_method(Some(owner), SCREENSAVER_PATH, Some(SCREENSAVER), "UnInhibit", &(cookie,))
        .await
        .inspect_err(|e| log::warn!("caffeine: screensaver uninhibit: {e}"));
}

async fn current_screensaver_owner(conn: &zbus::Connection) -> Option<String> {
    let dbus = zbus::fdo::DBusProxy::new(conn).await.ok()?;
    let name: zbus::names::BusName<'_> = SCREENSAVER.try_into().ok()?;
    dbus.get_name_owner(name).await.ok().map(|owner| owner.to_string())
}

impl Locks {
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
        let mut locks = Locks { _logind: logind, session, screensaver: None };
        if let Some(conn) = locks.session.as_ref()
            && let Some(owner) = current_screensaver_owner(conn).await
        {
            locks.sync_screensaver_owner(None, Some(&owner)).await;
        }
        locks
    }

    /// Reconciles the ScreenSaver inhibitor against the current unique bus owner:
    /// never asks the same owner twice, drops the cookie on "no owner" only when
    /// `old_owner` matches the tracked owner (ignoring stale loss signals for an
    /// earlier owner), and re-inhibits when a new owner arrives.
    async fn sync_screensaver_owner(&mut self, old_owner: Option<&str>, new_owner: Option<&str>) {
        let Some(owner) = new_owner.filter(|s| !s.is_empty()) else {
            if let Some(left) = old_owner.filter(|s| !s.is_empty())
                && self.screensaver.as_ref().is_some_and(|(cur, _)| cur == left)
            {
                self.screensaver = None;
            }
            return;
        };
        if self.screensaver.as_ref().is_some_and(|(cur, _)| cur == owner) {
            return;
        }
        let Some(conn) = self.session.clone() else { return };
        if let Some((prev_owner, prev_cookie)) = self.screensaver.take() {
            uninhibit_screensaver(&conn, &prev_owner, prev_cookie).await;
        }
        if let Some(cookie) = inhibit_screensaver(&conn, owner).await {
            self.screensaver = Some((owner.to_string(), cookie));
        }
    }

    async fn release(self) {
        if let (Some(conn), Some((owner, cookie))) = (&self.session, &self.screensaver) {
            uninhibit_screensaver(conn, owner, *cookie).await;
        }
        // logind's fd closes as `self` drops.
    }
}

/// Holds the locks while `active` is on; lets go when it turns off or the
/// service ends. Watches `NameOwnerChanged` for `org.freedesktop.ScreenSaver`
/// while active so a delayed or restarted `lume-idle` is inhibited without timers.
async fn hold_while_active(active: watch::Receiver<bool>) {
    hold_while_active_with(active, || async {
        let system = zbus::Connection::system().await.inspect_err(|e| log::warn!("caffeine: system bus: {e}")).ok();
        let session = zbus::Connection::session().await.inspect_err(|e| log::warn!("caffeine: session bus: {e}")).ok();
        (system, session)
    })
    .await;
}

async fn hold_while_active_with<F, Fut>(mut active: watch::Receiver<bool>, mut connect_buses: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = (Option<zbus::Connection>, Option<zbus::Connection>)>,
{
    loop {
        while !*active.borrow_and_update() {
            if active.changed().await.is_err() {
                return;
            }
        }
        let (system, session) = connect_buses().await;
        // Subscribe before probing the current owner so an owner arriving right
        // after GetNameOwner cannot be missed.
        let mut owners = match session.as_ref() {
            Some(conn) => match zbus::fdo::DBusProxy::new(conn).await {
                Ok(dbus) => dbus.receive_name_owner_changed_with_args(&[(0, SCREENSAVER)]).await.ok(),
                Err(_) => None,
            },
            None => None,
        };
        let mut locks = Locks::take_on(system.as_ref(), session).await;

        let channel_closed = loop {
            if !*active.borrow_and_update() {
                break false;
            }
            tokio::select! {
                res = active.changed() => {
                    if res.is_err() {
                        break true;
                    }
                }
                ev = async {
                    match owners.as_mut() {
                        Some(stream) => stream.next().await,
                        None => std::future::pending().await,
                    }
                } => {
                    let Some(sig) = ev else {
                        owners = None;
                        continue;
                    };
                    if let Ok(args) = sig.args() {
                        let old = args.old_owner().as_ref().map(|o| o.to_string());
                        let new = args.new_owner().as_ref().map(|o| o.to_string());
                        locks.sync_screensaver_owner(old.as_deref(), new.as_deref()).await;
                    }
                }
            }
        };

        drop(owners);
        locks.release().await;
        if channel_closed {
            return;
        }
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

    #[tokio::test]
    async fn re_inhibits_screensaver_when_owner_appears_and_restarts_without_duplicating() {
        let Some(bus) = private_bus() else { return };
        let addr = bus.1.clone();
        let (active_tx, active_rx) = watch::channel(true);
        let task = tokio::spawn(hold_while_active_with(active_rx, move || {
            let addr = addr.clone();
            async move { (None, Some(connect(&addr).await)) }
        }));
        let wait_len = |seen: &Arc<Mutex<Seen>>, want: usize| {
            let seen = seen.clone();
            async move {
                let dl = std::time::Instant::now() + std::time::Duration::from_secs(5);
                while seen.lock().unwrap().screensaver.len() < want && std::time::Instant::now() < dl {
                    tokio::time::sleep(std::time::Duration::from_millis(15)).await;
                }
                seen.lock().unwrap().screensaver.clone()
            }
        };

        // Let hold_while_active subscribe before any ScreenSaver owner exists.
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;

        // 1. First owner appears after caffeine is already active -> exactly 1 Inhibit.
        let seen1 = Arc::new(Mutex::new(Seen::default()));
        let ss1 = zbus::connection::Builder::address(bus.1.as_str())
            .unwrap()
            .name(SCREENSAVER)
            .unwrap()
            .serve_at(SCREENSAVER_PATH, FakeScreenSaver { seen: seen1.clone() })
            .unwrap()
            .build()
            .await
            .unwrap();
        assert_eq!(wait_len(&seen1, 1).await, vec!["inhibit lumeos Always Active"]);
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert_eq!(seen1.lock().unwrap().screensaver.len(), 1, "must not inhibit same owner twice");

        // 2. Owner drops and a new owner takes the name (restarted lume-idle) -> exactly 1 Inhibit on new owner.
        drop(ss1);
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        let seen2 = Arc::new(Mutex::new(Seen::default()));
        let ss2 = zbus::connection::Builder::address(bus.1.as_str())
            .unwrap()
            .name(SCREENSAVER)
            .unwrap()
            .serve_at(SCREENSAVER_PATH, FakeScreenSaver { seen: seen2.clone() })
            .unwrap()
            .build()
            .await
            .unwrap();
        assert_eq!(wait_len(&seen2, 1).await, vec!["inhibit lumeos Always Active"]);
        tokio::time::sleep(std::time::Duration::from_millis(60)).await;
        assert_eq!(seen2.lock().unwrap().screensaver.len(), 1, "must not duplicate on new owner");

        // 3. Always Active turns off -> UnInhibit sent; a later owner gets 0 Inhibits.
        active_tx.send_replace(false);
        assert_eq!(wait_len(&seen2, 2).await, vec!["inhibit lumeos Always Active", "uninhibit 7"]);
        drop(ss2);
        let seen3 = Arc::new(Mutex::new(Seen::default()));
        let _ss3 = zbus::connection::Builder::address(bus.1.as_str())
            .unwrap()
            .name(SCREENSAVER)
            .unwrap()
            .serve_at(SCREENSAVER_PATH, FakeScreenSaver { seen: seen3.clone() })
            .unwrap()
            .build()
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(80)).await;
        assert!(seen3.lock().unwrap().screensaver.is_empty(), "must not inhibit while inactive");

        drop(active_tx);
        let _ = tokio::time::timeout(std::time::Duration::from_secs(2), task).await;
    }

    #[tokio::test]
    async fn stale_no_owner_signal_for_previous_owner_does_not_duplicate_inhibit() {
        let Some(bus) = private_bus() else { return };
        let seen_b = Arc::new(Mutex::new(Seen::default()));
        let ss_b = zbus::connection::Builder::address(bus.1.as_str())
            .unwrap()
            .name(SCREENSAVER)
            .unwrap()
            .serve_at(SCREENSAVER_PATH, FakeScreenSaver { seen: seen_b.clone() })
            .unwrap()
            .build()
            .await
            .unwrap();
        let owner_b = ss_b.unique_name().unwrap().to_string();
        let session = connect(&bus.1).await;
        let mut locks = Locks::take_on(None, Some(session)).await;
        assert_eq!(seen_b.lock().unwrap().screensaver, vec!["inhibit lumeos Always Active"]);

        // Stale "no owner" signal for an earlier owner A followed by delayed "B acquired":
        // must keep B's cookie and NOT inhibit B a second time.
        locks.sync_screensaver_owner(Some(":1.99999"), None).await;
        locks.sync_screensaver_owner(None, Some(&owner_b)).await;
        assert_eq!(seen_b.lock().unwrap().screensaver.len(), 1, "stale loss of owner A must not duplicate inhibit on B");

        // Actual loss of tracked owner B clears the cookie.
        locks.sync_screensaver_owner(Some(&owner_b), None).await;
        assert!(locks.screensaver.is_none());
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
