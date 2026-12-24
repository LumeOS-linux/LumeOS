//! Whether this computer is locked, as the compositor tells logind.

use cosmic::iced::futures::channel::mpsc;
use cosmic::iced::futures::{SinkExt, Stream, StreamExt, stream};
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

async fn watch(say: mpsc::Sender<bool>) -> zbus::Result<()> {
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
    let changes = session.receive_property_changed::<bool>("LockedHint").await;
    let changes = stream::unfold(changes, |mut changes| async move {
        let locked = changes.next().await?.get().await;
        Some((locked, changes))
    });
    pass_on(changes, say).await
}

/// Where nobody tells any more it is not locked, as far as we know: the compositor
/// still says whether the window is seen.
async fn pass_on(changes: impl Stream<Item = zbus::Result<bool>>, mut say: mpsc::Sender<bool>) -> zbus::Result<()> {
    let mut changes = std::pin::pin!(changes);
    let mut last = false;
    let ended = loop {
        match changes.next().await {
            Some(Ok(locked)) if say.send(locked).await.is_ok() => last = locked,
            Some(Ok(_)) => return Ok(()),
            Some(Err(e)) => break Err(e),
            None => break Ok(()),
        }
    };
    if last {
        let _ = say.send(false).await;
    }
    ended
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_does_not_stay_locked_once_nobody_says_so() {
        let lost = || Err(zbus::Error::InvalidReply);
        for (told, heard) in [
            (vec![Ok(false), Ok(true)], vec![false, true, false]),
            (vec![Ok(true), lost(), Ok(true)], vec![true, false]),
            (vec![Ok(true), Ok(false)], vec![true, false]),
            (vec![lost()], vec![]),
        ] {
            let (say, hear) = mpsc::channel(8);
            let now = tokio::runtime::Builder::new_current_thread().build().unwrap();
            let _ = now.block_on(pass_on(stream::iter(told), say));
            assert_eq!(now.block_on(hear.collect::<Vec<_>>()), heard);
        }
    }
}
