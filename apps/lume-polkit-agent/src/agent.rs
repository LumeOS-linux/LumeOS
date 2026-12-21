// SPDX-License-Identifier: GPL-3.0-only

//! The agent on the system bus: `org.freedesktop.PolicyKit1.AuthenticationAgent`
//! at [`OBJECT_PATH`], registered with polkitd for this login session.
//!
//! Anyone on the system bus can call an exported object, so every call is
//! checked against the current owner of `org.freedesktop.PolicyKit1`: only
//! polkitd may open (or cancel) a dialog here. Otherwise any program could
//! put up a perfect copy of the system's password prompt.

use std::collections::HashMap;
use std::sync::Arc;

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

pub struct AgentIface {
    pub to_manager: mpsc::UnboundedSender<FromBus>,
    pub callers: Callers,
    /// The desktop entries, read again for each request (apps come and go).
    pub apps: Arc<dyn Fn() -> Box<dyn AppLookup> + Send + Sync>,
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
        let kinds: Vec<(String, Option<u32>)> = identities
            .iter()
            .map(|(kind, d)| (kind.clone(), d.get("uid").and_then(uid_of)))
            .collect();
        let me = self.me;
        let apps = self.apps.clone();
        // /proc and the password database: off the bus's task.
        let shown = tokio::task::spawn_blocking(move || {
            let ids = identities_from(&kinds, me);
            let lookup = apps();
            let requester = Requester::find(&details, lookup.as_ref());
            Shown::new(&action_id, &message, &icon_name, &details, ids, requester)
        })
        .await
        .map_err(|e| PolkitError::Failed(e.to_string()))?;
        let (reply, outcome) = oneshot::channel();
        self.to_manager
            .send(FromBus::Begin {
                cookie,
                shown: Box::new(shown),
                reply,
            })
            .map_err(|_| PolkitError::Failed("The agent is shutting down".into()))?;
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
        let _ = self.to_manager.send(FromBus::Cancel { cookie });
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::tests::FakeHelper;
    use crate::manager::{FromUi, Manager, Timeouts, ToUi};
    use crate::secret::Secret;
    use std::time::Duration;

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
        fn app_for(&self, _: &str) -> Option<(String, String)> {
            None
        }
    }

    /// The agent served on one end of a socket pair; the other end plays
    /// polkitd. The dialog is a task that answers each prompt from a script.
    async fn served(
        good: &str,
        script: Vec<Option<&'static str>>,
    ) -> (Connection, Arc<FakeHelper>) {
        let (a, b) = tokio::net::UnixStream::pair().unwrap();
        let guid = zbus::Guid::generate();
        let (bus_tx, bus_rx) = mpsc::unbounded_channel();
        let (ui_tx, ui_rx) = mpsc::unbounded_channel();
        let (to_ui, mut seen) = mpsc::unbounded_channel();
        let helper = FakeHelper::new(good);
        let iface = AgentIface {
            to_manager: bus_tx,
            callers: Callers::Anyone,
            apps: Arc::new(|| Box::new(NoApps) as Box<dyn AppLookup>),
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
        tokio::spawn(async move {
            let mut script = script.into_iter();
            while let Some(m) = seen.recv().await {
                if let ToUi::Prompt { serial, .. } = m {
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
        (client, helper)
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
        let (client, helper) = served("right", vec![Some("wrong"), Some("right")]).await;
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
        let (client, _helper) = served("right", vec![None]).await;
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
        // Nobody answers the prompt: only polkitd's cancel ends it.
        let (client, _helper) = served("right", vec![]).await;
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
    }

    #[tokio::test]
    async fn two_calls_are_served_one_after_the_other() {
        let (client, helper) = served("right", vec![Some("right"), Some("right")]).await;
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
}
