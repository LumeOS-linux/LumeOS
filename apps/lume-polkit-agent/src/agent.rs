// SPDX-License-Identifier: GPL-3.0-only

//! The agent on the system bus: `org.freedesktop.PolicyKit1.AuthenticationAgent`
//! at [`OBJECT_PATH`], registered with polkitd for this login session.
//!
//! Anyone on the system bus can call an exported object, so every call is
//! checked against the current owner of `org.freedesktop.PolicyKit1`: only
//! polkitd may open (or cancel) a dialog here. Otherwise any program could
//! put up a perfect copy of the system's password prompt.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use cosmic::iced::futures::StreamExt;
use tokio::sync::{mpsc, oneshot};
use zbus::message::Header;
use zbus::names::BusName;
use zbus::zvariant::{OwnedValue, Value};
use zbus::{Connection, fdo};

use crate::manager::{FromBus, Outcome};
use crate::request::{AppLookup, Requester, Shown, identities_from};

pub const OBJECT_PATH: &str = "/org/lumeos/PolkitAgent";
const POLKIT_NAME: &str = "org.freedesktop.PolicyKit1";
const AUTHORITY_PATH: &str = "/org/freedesktop/PolicyKit1/Authority";
const AUTHORITY_IFACE: &str = "org.freedesktop.PolicyKit1.Authority";

/// The errors polkitd understands.
#[derive(Debug, zbus::DBusError)]
#[zbus(prefix = "org.freedesktop.PolicyKit1.Error")]
pub enum PolkitError {
    #[zbus(error)]
    ZBus(zbus::Error),
    Failed(String),
    Cancelled(String),
    NotAuthorized(String),
}

/// Who may call the agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Callers {
    /// Only the current owner of `org.freedesktop.PolicyKit1`.
    Polkitd,
    /// Anyone: only for the tests, over a private peer-to-peer connection.
    #[cfg(test)]
    Anyone,
}

/// Whether a call from `sender` is polkitd's, `owner` being the bus's answer.
pub fn is_polkitd(sender: Option<&str>, owner: Option<&str>) -> bool {
    matches!((sender, owner), (Some(s), Some(o)) if !s.is_empty() && s == o)
}

/// How many cancelled cookies are remembered for a `BeginAuthentication`
/// that has not arrived yet.
const REMEMBERED_CANCELS: usize = 64;

/// Orders polkitd's calls on their way to the manager. `BeginAuthentication`
/// reads /proc and the desktop entries before the manager hears of it; a
/// `CancelAuthentication` (or polkitd going away) in that time must still
/// end it, not reach the manager first, find nothing and leave a dialog for
/// a request nobody waits for. Whatever is sent to the manager is sent under
/// this lock, so it arrives in the order decided here.
#[derive(Default)]
pub struct Gate {
    state: Mutex<GateState>,
}

#[derive(Default)]
struct GateState {
    /// polkitd's incarnation: a restart makes every call of the old one void.
    epoch: u64,
    /// Begun, not yet with the manager: cookie → cancelled meanwhile.
    in_flight: HashMap<String, bool>,
    /// Cancels of cookies the gate did not have (a cancel that overtook its
    /// begin, or one for the manager): a begin for them ends at once.
    cancelled: VecDeque<String>,
}

/// What [`Gate::begin`] says.
#[derive(Debug, PartialEq, Eq)]
pub enum Admit {
    /// Go on; hand it over with this epoch.
    Go(u64),
    /// polkitd already cancelled it.
    Cancelled,
    /// The same cookie is already on its way.
    Duplicate,
}

impl Gate {
    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// A `BeginAuthentication` for `cookie` starts.
    pub fn begin(&self, cookie: &str) -> Admit {
        let mut g = self.lock();
        if let Some(at) = g.cancelled.iter().position(|c| c == cookie) {
            g.cancelled.remove(at);
            return Admit::Cancelled;
        }
        if g.in_flight.contains_key(cookie) {
            return Admit::Duplicate;
        }
        g.in_flight.insert(cookie.to_string(), false);
        Admit::Go(g.epoch)
    }

    /// It is ready for the manager: `send` runs (under the lock) unless it was
    /// cancelled meanwhile or polkitd restarted. Whether it was sent.
    pub fn hand_over(&self, cookie: &str, epoch: u64, send: impl FnOnce()) -> bool {
        let mut g = self.lock();
        let cancelled = g.in_flight.remove(cookie).unwrap_or(true);
        if cancelled || epoch != g.epoch {
            return false;
        }
        send();
        true
    }

    /// The begin gave up before handing over.
    pub fn forget(&self, cookie: &str) {
        self.lock().in_flight.remove(cookie);
    }

    /// polkitd cancels `cookie`: a begin on its way stops there; otherwise the
    /// manager hears it (`send`), and a begin that comes later ends at once.
    pub fn cancel(&self, cookie: &str, send: impl FnOnce()) {
        let mut g = self.lock();
        if let Some(c) = g.in_flight.get_mut(cookie) {
            *c = true;
            return;
        }
        if g.cancelled.len() == REMEMBERED_CANCELS {
            g.cancelled.pop_front();
        }
        g.cancelled.push_back(cookie.to_string());
        send();
    }

    /// polkitd went away: nothing of it goes on (`send` tells the manager).
    pub fn reset(&self, send: impl FnOnce()) {
        let mut g = self.lock();
        g.epoch += 1;
        for c in g.in_flight.values_mut() {
            *c = true;
        }
        g.cancelled.clear();
        send();
    }
}

pub struct AgentIface {
    pub to_manager: mpsc::UnboundedSender<FromBus>,
    pub gate: Arc<Gate>,
    pub callers: Callers,
    /// The system's desktop entries (see `request::DesktopApps::cached`).
    pub apps: Arc<dyn Fn() -> Arc<dyn AppLookup + Send + Sync> + Send + Sync>,
    /// The user running the agent (listed first among the identities).
    pub me: u32,
}

impl AgentIface {
    async fn check(&self, conn: &Connection, hdr: &Header<'_>) -> Result<(), PolkitError> {
        match self.callers {
            #[cfg(test)]
            Callers::Anyone => Ok(()),
            Callers::Polkitd => {
                let owner = fdo::DBusProxy::new(conn)
                    .await?
                    .get_name_owner(BusName::try_from(POLKIT_NAME).map_err(zbus::Error::from)?)
                    .await
                    .ok();
                let sender = hdr.sender().map(|s| s.as_str());
                if is_polkitd(sender, owner.as_ref().map(|o| o.as_str())) {
                    Ok(())
                } else {
                    log::warn!("refused an authentication call from {sender:?}: not polkitd");
                    Err(PolkitError::NotAuthorized(
                        "Only polkitd may call the authentication agent".into(),
                    ))
                }
            }
        }
    }
}

#[zbus::interface(name = "org.freedesktop.PolicyKit1.AuthenticationAgent")]
impl AgentIface {
    /// Shows the dialog (or queues it) and answers once it is over. polkitd
    /// waits for this reply with no timeout; the helper has already told it
    /// the result when this returns successfully.
    #[allow(clippy::too_many_arguments)]
    async fn begin_authentication(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        action_id: String,
        message: String,
        icon_name: String,
        details: HashMap<String, String>,
        cookie: String,
        identities: Vec<(String, HashMap<String, OwnedValue>)>,
    ) -> Result<(), PolkitError> {
        self.check(conn, &hdr).await?;
        let cancelled =
            || PolkitError::Cancelled("Authentication was cancelled before it was shown".into());
        let epoch = match self.gate.begin(&cookie) {
            Admit::Go(epoch) => epoch,
            Admit::Cancelled => {
                log::info!("polkitd cancelled a request before it was shown");
                return Err(cancelled());
            }
            Admit::Duplicate => {
                return Err(PolkitError::Failed(
                    "This request is already being shown".into(),
                ));
            }
        };
        let kinds: Vec<(String, Option<u32>)> = identities
            .iter()
            .map(|(kind, d)| (kind.clone(), d.get("uid").and_then(uid_of)))
            .collect();
        let me = self.me;
        let apps = self.apps.clone();
        // /proc and the password database: off the bus's task.
        let shown = match tokio::task::spawn_blocking(move || {
            let ids = identities_from(&kinds, me);
            let lookup = apps();
            let requester = Requester::find(&details, lookup.as_ref());
            Shown::new(&action_id, &message, &icon_name, &details, ids, requester)
        })
        .await
        {
            Ok(shown) => shown,
            Err(e) => {
                self.gate.forget(&cookie);
                return Err(PolkitError::Failed(e.to_string()));
            }
        };
        let (reply, outcome) = oneshot::channel();
        let mut sent = Ok(());
        let handed = self.gate.hand_over(&cookie, epoch, || {
            sent = self.to_manager.send(FromBus::Begin {
                cookie: cookie.clone(),
                shown: Box::new(shown),
                reply,
            });
        });
        if !handed {
            log::info!("polkitd cancelled a request before it was shown");
            return Err(cancelled());
        }
        sent.map_err(|_| PolkitError::Failed("The agent is shutting down".into()))?;
        match outcome.await {
            Ok(Outcome::Authenticated) => Ok(()),
            Ok(Outcome::Cancelled) | Err(_) => Err(PolkitError::Cancelled(
                "Authentication dialog was dismissed by the user".into(),
            )),
            Ok(Outcome::Failed) => Err(PolkitError::Failed(
                "The authentication request was refused".into(),
            )),
        }
    }

    /// polkitd gave up on a request (its caller went away or timed out).
    async fn cancel_authentication(
        &self,
        #[zbus(header)] hdr: Header<'_>,
        #[zbus(connection)] conn: &Connection,
        cookie: String,
    ) -> Result<(), PolkitError> {
        self.check(conn, &hdr).await?;
        self.gate.cancel(&cookie, || {
            let _ = self.to_manager.send(FromBus::Cancel {
                cookie: cookie.clone(),
            });
        });
        Ok(())
    }
}

/// polkit sends a uid as `u`; older code paths as `i`.
fn uid_of(v: &OwnedValue) -> Option<u32> {
    match &**v {
        Value::U32(u) => Some(*u),
        Value::I32(i) => u32::try_from(*i).ok(),
        _ => None,
    }
}

/// This login session's id, as polkitd will see it: logind's session of this
/// process, else `XDG_SESSION_ID`, else the user's display session (polkitd
/// falls back to that one too for processes outside a session).
pub async fn session_id(system: &Connection) -> Option<String> {
    let login1 = |path: zbus::zvariant::OwnedObjectPath, iface: &'static str| {
        zbus::Proxy::new_owned(system.clone(), "org.freedesktop.login1", path, iface)
    };
    let manager = zbus::Proxy::new(
        system,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await
    .ok()?;
    if let Ok(path) = manager
        .call::<_, _, zbus::zvariant::OwnedObjectPath>("GetSessionByPID", &(std::process::id()))
        .await
        && let Ok(p) = login1(path, "org.freedesktop.login1.Session").await
        && let Ok(id) = p.get_property::<String>("Id").await
    {
        return Some(id);
    }
    if let Ok(id) = std::env::var("XDG_SESSION_ID")
        && !id.is_empty()
    {
        return Some(id);
    }
    let uid = unsafe { libc::getuid() };
    let path = manager
        .call::<_, _, zbus::zvariant::OwnedObjectPath>("GetUser", &(uid))
        .await
        .ok()?;
    let user = login1(path, "org.freedesktop.login1.User").await.ok()?;
    let (id, _): (String, zbus::zvariant::OwnedObjectPath) =
        user.get_property("Display").await.ok()?;
    (!id.is_empty()).then_some(id)
}

/// The locale polkitd translates the messages to.
pub fn locale() -> String {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty())
        .unwrap_or_else(|| "C".into())
}

/// Registers the agent at [`OBJECT_PATH`] for `session`.
pub async fn register(system: &Connection, session: &str) -> zbus::Result<()> {
    let subject: (&str, HashMap<&str, Value<'_>>) = (
        "unix-session",
        HashMap::from([("session-id", Value::from(session))]),
    );
    system
        .call_method(
            Some(POLKIT_NAME),
            AUTHORITY_PATH,
            Some(AUTHORITY_IFACE),
            "RegisterAuthenticationAgent",
            &(subject, locale(), OBJECT_PATH),
        )
        .await?;
    Ok(())
}

/// polkitd's comings and goings, watched from before the agent first
/// registers (a restart in between is not missed).
pub struct PolkitWatch {
    dbus: fdo::DBusProxy<'static>,
    changes: fdo::NameOwnerChangedStream,
}

pub async fn watch_polkitd(system: &Connection) -> zbus::Result<PolkitWatch> {
    let dbus = fdo::DBusProxy::new(system).await?;
    let changes = dbus
        .receive_name_owner_changed_with_args(&[(0, POLKIT_NAME)])
        .await?;
    Ok(PolkitWatch { dbus, changes })
}

/// Keeps the agent registered while polkitd comes and goes: a new polkitd
/// (a package update, `systemctl restart polkit`) knows no agents, so on each
/// new owner of its name the agent registers again; what the old one asked
/// is dropped. If polkitd goes and nobody brings it back, the agent starts it
/// (D-Bus activation), which registers it in turn. Returns why it cannot go
/// on (the system bus closed, a registration failed): the process then exits
/// with status 1 and the session starts another agent.
pub async fn keep_registered(
    watch: PolkitWatch,
    system: &Connection,
    session: &str,
    gate: &Gate,
    to_manager: &mpsc::UnboundedSender<FromBus>,
) -> String {
    let PolkitWatch { dbus, mut changes } = watch;
    loop {
        let Some(change) = changes.next().await else {
            return "the system bus connection closed".into();
        };
        let Ok(args) = change.args() else {
            continue;
        };
        let had = args.old_owner().is_some();
        let has = args.new_owner().is_some();
        if had {
            log::warn!("polkitd went away: its requests are dropped");
            gate.reset(|| {
                let _ = to_manager.send(FromBus::Reset);
            });
        }
        if has {
            match register(system, session).await {
                Ok(()) => log::warn!("polkitd is back: registered again for session {session}"),
                Err(e) => return format!("cannot register again: {e}"),
            }
            continue;
        }
        // Nobody owns it now: if nobody does soon, start it ourselves.
        tokio::time::sleep(Duration::from_secs(2)).await;
        let owned = match BusName::try_from(POLKIT_NAME) {
            Ok(n) => dbus.name_has_owner(n).await.unwrap_or(false),
            Err(_) => false,
        };
        if !owned {
            let started = match zbus::names::WellKnownName::try_from(POLKIT_NAME) {
                Ok(n) => dbus.start_service_by_name(n, 0).await.map(|_| ()),
                Err(e) => Err(fdo::Error::ZBus(e.into())),
            };
            if let Err(e) = started {
                return format!("cannot start polkitd: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::tests::FakeHelper;
    use crate::manager::{FromUi, Manager, Timeouts, ToUi};
    use crate::secret::Secret;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn only_polkitd() {
        assert!(is_polkitd(Some(":1.5"), Some(":1.5")));
        assert!(!is_polkitd(Some(":1.6"), Some(":1.5")));
        assert!(!is_polkitd(None, Some(":1.5")));
        assert!(!is_polkitd(Some(":1.5"), None));
        assert!(!is_polkitd(Some(""), Some("")));
    }

    struct NoApps;
    impl AppLookup for NoApps {
        fn app_for(&self, _: &Path) -> Option<(String, String)> {
            None
        }
        fn is_system(&self, _: &Path) -> bool {
            false
        }
    }

    type Apps = Arc<dyn Fn() -> Arc<dyn AppLookup + Send + Sync> + Send + Sync>;

    fn no_apps() -> Apps {
        Arc::new(|| Arc::new(NoApps) as Arc<dyn AppLookup + Send + Sync>)
    }

    struct Served {
        client: Connection,
        helper: Arc<FakeHelper>,
        /// Dialogs the manager put up.
        shows: Arc<AtomicUsize>,
        gate: Arc<Gate>,
        bus: mpsc::UnboundedSender<FromBus>,
    }

    #[test]
    fn the_gate_orders_begin_and_cancel() {
        let g = Gate::default();
        let sent = std::cell::Cell::new(0);
        // A cancel while the begin is on its way: it never reaches the manager.
        let Admit::Go(e) = g.begin("a") else { panic!() };
        assert_eq!(g.begin("a"), Admit::Duplicate);
        g.cancel("a", || sent.set(sent.get() + 1));
        assert_eq!(sent.get(), 0);
        assert!(!g.hand_over("a", e, || panic!("a cancelled begin was handed over")));
        // A cancel before its begin: the begin ends at once.
        g.cancel("b", || sent.set(sent.get() + 1));
        assert_eq!(sent.get(), 1);
        assert_eq!(g.begin("b"), Admit::Cancelled);
        // polkitd restarted: what the old one began is void.
        let Admit::Go(e) = g.begin("c") else { panic!() };
        g.reset(|| {});
        assert!(!g.hand_over("c", e, || panic!(
            "a begin of the old polkitd was handed over"
        )));
        // A plain one goes through.
        let Admit::Go(e) = g.begin("d") else { panic!() };
        assert!(g.hand_over("d", e, || sent.set(sent.get() + 10)));
        assert_eq!(sent.get(), 11);
    }

    /// The agent served on one end of a socket pair; the other end plays
    /// polkitd. The dialog is a task that answers each prompt from a script.
    async fn served(good: &str, script: Vec<Option<&'static str>>) -> Served {
        served_with(good, script, no_apps()).await
    }

    async fn served_with(good: &str, script: Vec<Option<&'static str>>, apps: Apps) -> Served {
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let (bus_tx, bus_rx) = mpsc::unbounded_channel();
        let (ui_tx, ui_rx) = mpsc::unbounded_channel();
        let (to_ui, mut seen) = mpsc::unbounded_channel();
        let helper = FakeHelper::new(good);
        let gate = Arc::new(Gate::default());
        let iface = AgentIface {
            to_manager: bus_tx.clone(),
            gate: gate.clone(),
            callers: Callers::Anyone,
            apps,
            me: unsafe { libc::getuid() },
        };
        let server = zbus::connection::Builder::unix_stream(a)
            .server(guid)
            .unwrap()
            .p2p()
            .serve_at(OBJECT_PATH, iface)
            .unwrap();
        let client = zbus::connection::Builder::unix_stream(b).p2p();
        let (_server, client) = tokio::try_join!(server.build(), client.build()).unwrap();
        tokio::spawn(async move {
            let _keep = _server;
            std::future::pending::<()>().await
        });
        tokio::spawn(
            Manager::new(
                helper.clone(),
                Timeouts {
                    connect: Duration::from_secs(2),
                    reply: Duration::from_secs(5),
                },
                to_ui,
            )
            .run(bus_rx, ui_rx),
        );
        let shows = Arc::new(AtomicUsize::new(0));
        let counted = shows.clone();
        tokio::spawn(async move {
            let mut script = script.into_iter();
            while let Some(m) = seen.recv().await {
                if let ToUi::Show { .. } = m {
                    counted.fetch_add(1, Ordering::SeqCst);
                }
                // The dialog answers when it is shown and after a refusal (the
                // helper only starts on an answer).
                if let ToUi::Show { serial, .. } | ToUi::Refused { serial, .. } = m {
                    // Some(pw): typed and Enter; None: Cancel; past the end: nothing.
                    match script.next() {
                        Some(Some(pw)) => ui_tx
                            .send(FromUi::Submit {
                                serial,
                                answer: Secret::new(pw.into()),
                            })
                            .unwrap(),
                        Some(None) => ui_tx.send(FromUi::Cancel { serial }).unwrap(),
                        None => {}
                    }
                }
            }
        });
        Served {
            client,
            helper,
            shows,
            gate,
            bus: bus_tx,
        }
    }

    async fn cancel(client: &Connection, cookie: &str) {
        client
            .call_method(
                None::<&str>,
                OBJECT_PATH,
                Some("org.freedesktop.PolicyKit1.AuthenticationAgent"),
                "CancelAuthentication",
                &(cookie),
            )
            .await
            .unwrap();
    }

    fn is_cancelled(r: zbus::Result<zbus::Message>) -> bool {
        matches!(r, Err(zbus::Error::MethodError(ref n, _, _)) if n.as_str() == "org.freedesktop.PolicyKit1.Error.Cancelled")
    }

    async fn begin(client: &Connection, cookie: &str) -> zbus::Result<zbus::Message> {
        let me = unsafe { libc::getuid() };
        let ids = vec![(
            "unix-user".to_string(),
            HashMap::from([("uid".to_string(), Value::U32(me))]),
        )];
        let details: HashMap<&str, &str> = HashMap::from([("polkit.subject-pid", "1")]);
        client
            .call_method(
                None::<&str>,
                OBJECT_PATH,
                Some("org.freedesktop.PolicyKit1.AuthenticationAgent"),
                "BeginAuthentication",
                &(
                    "org.example.do",
                    "Authentication is required",
                    "",
                    details,
                    cookie,
                    ids,
                ),
            )
            .await
    }

    #[tokio::test]
    async fn begin_replies_once_the_helper_succeeds() {
        let Served { client, helper, .. } =
            served("right", vec![Some("wrong"), Some("right")]).await;
        begin(&client, "c-1").await.unwrap();
        assert_eq!(
            *helper.answers.lock().unwrap(),
            vec!["wrong".to_string(), "right".to_string()]
        );
        let me = crate::request::Identity::for_uid(unsafe { libc::getuid() })
            .unwrap()
            .name;
        assert_eq!(
            helper.connections.lock().unwrap()[0],
            (me, "c-1".to_string())
        );
    }

    #[tokio::test]
    async fn a_dismissed_dialog_is_cancelled_for_polkitd() {
        let Served { client, .. } = served("right", vec![None]).await;
        let err = begin(&client, "c-1").await.unwrap_err();
        match err {
            zbus::Error::MethodError(name, _, _) => {
                assert_eq!(name.as_str(), "org.freedesktop.PolicyKit1.Error.Cancelled")
            }
            e => panic!("{e:?}"),
        }
    }

    #[tokio::test]
    async fn cancel_authentication_ends_the_pending_call() {
        // Nobody answers: only polkitd's cancel ends it, and PAM never saw it.
        let Served { client, helper, .. } = served("right", vec![]).await;
        let c2 = client.clone();
        let pending = tokio::spawn(async move { begin(&c2, "c-9").await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        client
            .call_method(
                None::<&str>,
                OBJECT_PATH,
                Some("org.freedesktop.PolicyKit1.AuthenticationAgent"),
                "CancelAuthentication",
                &("c-9"),
            )
            .await
            .unwrap();
        let err = tokio::time::timeout(Duration::from_secs(5), pending)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert!(
            matches!(err, zbus::Error::MethodError(ref n, _, _) if n.as_str() == "org.freedesktop.PolicyKit1.Error.Cancelled")
        );
        assert!(helper.connections.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn two_calls_are_served_one_after_the_other() {
        let Served { client, helper, .. } =
            served("right", vec![Some("right"), Some("right")]).await;
        let (a, b) = tokio::join!(begin(&client, "c-1"), begin(&client, "c-2"));
        a.unwrap();
        b.unwrap();
        let cookies: Vec<String> = helper
            .connections
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.1.clone())
            .collect();
        assert_eq!(cookies.len(), 2);
        assert!(cookies.contains(&"c-1".to_string()) && cookies.contains(&"c-2".to_string()));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_cancel_while_the_dialog_is_prepared_wins() {
        // R-F74: the cancel came while /proc and the entries were read, found
        // nothing at the manager and a dialog came up for nobody.
        let (entered_tx, entered_rx) = std::sync::mpsc::channel::<()>();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let (entered_tx, go_rx) = (Mutex::new(entered_tx), Mutex::new(go_rx));
        let apps: Apps = Arc::new(move || {
            let _ = entered_tx.lock().unwrap().send(());
            let _ = go_rx.lock().unwrap().recv();
            Arc::new(NoApps) as Arc<dyn AppLookup + Send + Sync>
        });
        let sv = served_with("right", vec![], apps).await;
        let c2 = sv.client.clone();
        let pending = tokio::spawn(async move { begin(&c2, "c-7").await });
        tokio::task::spawn_blocking(move || entered_rx.recv().unwrap())
            .await
            .unwrap();
        cancel(&sv.client, "c-7").await;
        go_tx.send(()).unwrap();
        let r = tokio::time::timeout(Duration::from_secs(5), pending)
            .await
            .unwrap()
            .unwrap();
        assert!(is_cancelled(r));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(sv.shows.load(Ordering::SeqCst), 0, "no dialog for it");
        assert!(sv.helper.connections.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_cancel_that_overtook_its_begin_still_counts() {
        let sv = served("right", vec![]).await;
        cancel(&sv.client, "c-8").await;
        let r = tokio::time::timeout(Duration::from_secs(5), begin(&sv.client, "c-8"))
            .await
            .unwrap();
        assert!(is_cancelled(r));
        assert_eq!(sv.shows.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn when_polkitd_restarts_its_requests_end() {
        let sv = served("right", vec![]).await;
        let c2 = sv.client.clone();
        let pending = tokio::spawn(async move { begin(&c2, "c-10").await });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(sv.shows.load(Ordering::SeqCst), 1);
        let bus = sv.bus.clone();
        sv.gate.reset(|| {
            let _ = bus.send(FromBus::Reset);
        });
        let r = tokio::time::timeout(Duration::from_secs(5), pending)
            .await
            .unwrap()
            .unwrap();
        assert!(is_cancelled(r));
    }
}
