//! Whether this computer is locked, as the compositor tells logind.

use cosmic::iced::futures::channel::mpsc;
use cosmic::iced::futures::{SinkExt, Stream, StreamExt};
use zbus::proxy::CacheProperties;
use zbus::zvariant::OwnedObjectPath;

const LOGIND: &str = "org.freedesktop.login1";

/// What it is, and each time it is another. Nothing where nobody knows.
pub fn locked() -> impl Stream<Item = bool> {
    cosmic::iced::stream::channel(1, async |say: mpsc::Sender<bool>| {
        if let Err(e) = watch(say).await {
            log::info!("nobody says whether this computer is locked: {e}");
        }
        std::future::pending::<()>().await;
    })
}

async fn watch(mut say: mpsc::Sender<bool>) -> zbus::Result<()> {
    let bus = zbus::Connection::system().await?;
    let manager =
        zbus::Proxy::new(&bus, LOGIND, "/org/freedesktop/login1", "org.freedesktop.login1.Manager").await?;
    // Started by the user's systemd we are in no session: then the one with the screen.
    let id = std::env::var("XDG_SESSION_ID").unwrap_or_else(|_| "auto".into());
    let session: OwnedObjectPath = manager.call("GetSession", &(id,)).await?;
    let session: zbus::Proxy = zbus::proxy::Builder::new(&bus)
        .destination(LOGIND)?
        .path(session)?
        .interface("org.freedesktop.login1.Session")?
        .cache_properties(CacheProperties::Yes)
        .build()
        .await?;
    // The first one is what it is now.
    let mut changes = session.receive_property_changed::<bool>("LockedHint").await;
    while let Some(change) = changes.next().await {
        if say.send(change.get().await?).await.is_err() {
            break;
        }
    }
    Ok(())
}
