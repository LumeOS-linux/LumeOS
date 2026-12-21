// SPDX-License-Identifier: GPL-3.0-or-later
//! `org.freedesktop.ScreenSaver` on the session bus: the inhibit calls of
//! browsers, video players and the bar's "Always Active" (caffeine). A
//! cookie goes away with `UnInhibit` or when the caller leaves the bus.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use futures_util::StreamExt;
use tokio::sync::watch;
use zbus::fdo::RequestNameFlags;
use zbus::message::Header;

pub const NAME: &str = "org.freedesktop.ScreenSaver";

#[derive(Default)]
struct Cookies {
    next: u32,
    /// cookie → (caller's unique name, app, reason)
    held: HashMap<u32, (String, String, String)>,
}

#[derive(Clone)]
struct ScreenSaver {
    cookies: Arc<Mutex<Cookies>>,
    count: Arc<watch::Sender<usize>>,
}

impl ScreenSaver {
    fn publish(&self, c: &Cookies) {
        self.count.send_replace(c.held.len());
    }
}

#[zbus::interface(name = "org.freedesktop.ScreenSaver")]
impl ScreenSaver {
    fn inhibit(&self, #[zbus(header)] header: Header<'_>, application_name: String, reason_for_inhibit: String) -> u32 {
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let mut c = self.cookies.lock().unwrap_or_else(|e| e.into_inner());
        c.next = c.next.wrapping_add(1).max(1);
        while c.held.contains_key(&c.next) {
            c.next = c.next.wrapping_add(1).max(1);
        }
        let cookie = c.next;
        eprintln!("lume-idle: inhibited by {application_name} ({reason_for_inhibit})");
        c.held.insert(cookie, (sender, application_name, reason_for_inhibit));
        self.publish(&c);
        cookie
    }

    fn un_inhibit(&self, #[zbus(header)] header: Header<'_>, cookie: u32) {
        let sender = header.sender().map(|s| s.to_string()).unwrap_or_default();
        let mut c = self.cookies.lock().unwrap_or_else(|e| e.into_inner());
        // Only the caller that took a cookie gives it back.
        if c.held.get(&cookie).is_some_and(|(owner, _, _)| *owner == sender) {
            if let Some((_, app, _)) = c.held.remove(&cookie) {
                eprintln!("lume-idle: {app} released its inhibit");
            }
            self.publish(&c);
        }
    }

    fn get_active(&self) -> bool {
        false
    }

    fn simulate_user_activity(&self) {}
}

/// Serves the interface (at `/org/freedesktop/ScreenSaver` and
/// `/ScreenSaver`, where apps look) and reports how many inhibits are held.
/// `None` when the session bus is missing or the name is someone else's.
pub async fn serve() -> Option<(zbus::Connection, watch::Receiver<usize>)> {
    let (tx, rx) = watch::channel(0usize);
    let iface = ScreenSaver { cookies: Arc::default(), count: Arc::new(tx) };
    let conn = match zbus::connection::Builder::session()
        .and_then(|b| b.serve_at("/org/freedesktop/ScreenSaver", iface.clone()))
        .and_then(|b| b.serve_at("/ScreenSaver", iface.clone()))
    {
        Ok(b) => match b.build().await {
            Ok(c) => c,
            Err(e) => {
                eprintln!("lume-idle: session bus: {e}");
                return None;
            }
        },
        Err(e) => {
            eprintln!("lume-idle: session bus: {e}");
            return None;
        }
    };
    match conn.request_name_with_flags(NAME, RequestNameFlags::DoNotQueue.into()).await {
        Ok(zbus::fdo::RequestNameReply::PrimaryOwner) | Ok(zbus::fdo::RequestNameReply::AlreadyOwner) => {}
        Ok(other) => {
            eprintln!("lume-idle: {NAME} belongs to another program ({other:?}); its inhibits are not seen");
            return None;
        }
        Err(e) => {
            eprintln!("lume-idle: {NAME}: {e}");
            return None;
        }
    }

    // Callers that leave the bus drop their cookies.
    let watcher = conn.clone();
    tokio::spawn(async move {
        let Ok(dbus) = zbus::fdo::DBusProxy::new(&watcher).await else { return };
        let Ok(mut owners) = dbus.receive_name_owner_changed().await else { return };
        while let Some(sig) = owners.next().await {
            let Ok(args) = sig.args() else { continue };
            if args.new_owner().is_some() {
                continue;
            }
            let gone = args.name().to_string();
            if !gone.starts_with(':') {
                continue;
            }
            let mut c = iface.cookies.lock().unwrap_or_else(|e| e.into_inner());
            let before = c.held.len();
            c.held.retain(|_, (owner, _, _)| *owner != gone);
            if c.held.len() != before {
                eprintln!("lume-idle: {gone} left the bus; its inhibits are gone");
                iface.publish(&c);
            }
        }
    });
    Some((conn, rx))
}
