//! Small helpers over zbus: an object's properties in one call, typed
//! reads of them, and "something changed" streams to re-read on.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::time::Instant;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};

pub type Props = HashMap<String, OwnedValue>;

/// All of `iface`'s properties on `path`, or empty.
pub async fn props(conn: &zbus::Connection, dest: &str, path: &str, iface: &str) -> Props {
    let proxy = async {
        zbus::fdo::PropertiesProxy::builder(conn)
            .destination(dest.to_string())?
            .path(path.to_string())?
            .cache_properties(zbus::proxy::CacheProperties::No)
            .build()
            .await
    };
    let Ok(p) = proxy.await else { return Props::new() };
    let Ok(name) = zbus::names::InterfaceName::try_from(iface.to_string()) else { return Props::new() };
    p.get_all(name.into()).await.unwrap_or_default()
}

pub fn s(p: &Props, k: &str) -> String {
    p.get(k).and_then(|v| String::try_from(v.try_clone().ok()?).ok()).unwrap_or_default()
}

pub fn u(p: &Props, k: &str) -> u32 {
    p.get(k).and_then(|v| u32::try_from(v.try_clone().ok()?).ok()).unwrap_or(0)
}

pub fn i(p: &Props, k: &str) -> i32 {
    p.get(k).and_then(|v| i32::try_from(v.try_clone().ok()?).ok()).unwrap_or(0)
}

pub fn y(p: &Props, k: &str) -> u8 {
    p.get(k).and_then(|v| u8::try_from(v.try_clone().ok()?).ok()).unwrap_or(0)
}

pub fn b(p: &Props, k: &str) -> bool {
    p.get(k).and_then(|v| bool::try_from(v.try_clone().ok()?).ok()).unwrap_or(false)
}

pub fn bytes(p: &Props, k: &str) -> Vec<u8> {
    p.get(k).and_then(|v| Vec::<u8>::try_from(v.try_clone().ok()?).ok()).unwrap_or_default()
}

pub fn path(p: &Props, k: &str) -> String {
    p.get(k)
        .and_then(|v| OwnedObjectPath::try_from(v.try_clone().ok()?).ok())
        .map(|o| o.as_str().to_string())
        .unwrap_or_default()
}

pub fn paths(p: &Props, k: &str) -> Vec<String> {
    p.get(k)
        .and_then(|v| Vec::<OwnedObjectPath>::try_from(v.try_clone().ok()?).ok())
        .map(|l| l.into_iter().map(|o| o.as_str().to_string()).collect())
        .unwrap_or_default()
}

/// Waits for the next signal `sender` emits, then for the burst to settle
/// (`quiet`): one re-read per burst. None when the bus is gone.
///
/// Cancel-safe: a burst already under way survives the future being dropped
/// (the losing branch of a `select!`), so the next call still reports it.
pub struct Changes {
    stream: zbus::MessageStream,
    quiet: Duration,
    /// When the burst under way counts as settled; None while waiting for one.
    settle_at: Option<Instant>,
}

impl Changes {
    pub async fn new(conn: &zbus::Connection, sender: &'static str, quiet: Duration) -> Option<Changes> {
        let rule = zbus::MatchRule::builder().msg_type(zbus::message::Type::Signal).sender(sender).ok()?.build();
        let stream = zbus::MessageStream::for_match_rule(rule, conn, Some(64)).await.ok()?;
        Some(Changes { stream, quiet, settle_at: None })
    }

    pub async fn next(&mut self) -> Option<()> {
        self.next_where(|_| true).await
    }

    /// Like [`next`](Self::next), but a signal `relevant` turns down neither
    /// starts a burst nor holds one open.
    pub async fn next_where(&mut self, relevant: impl Fn(&zbus::Message) -> bool) -> Option<()> {
        loop {
            let msg = match self.settle_at {
                None => self.stream.next().await?.ok()?,
                Some(at) => match tokio::time::timeout_at(at, self.stream.next()).await {
                    Ok(Some(Ok(msg))) => msg,
                    Ok(Some(Err(_))) => continue,
                    Ok(None) => return None,
                    Err(_) => {
                        self.settle_at = None;
                        return Some(());
                    }
                },
            };
            if relevant(&msg) {
                self.settle_at = Some(Instant::now() + self.quiet);
            }
        }
    }
}
