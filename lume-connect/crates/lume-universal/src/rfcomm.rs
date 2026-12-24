//! The sealed channel by Bluetooth, for when no network joins the two: the paired device dials
//! an RFCOMM service of this computer, which BlueZ keeps ([`UUID`], `org.bluez.Profile1`).
//!
//! Off unless the person turned it on. The pairing of the system alone opens nothing: what comes
//! in proves the key of the pair as on the network ([`crate::channel`]). Nothing here pairs,
//! makes the computer discoverable or changes the adapter.

use std::collections::{BTreeSet, HashMap};
use std::os::fd::OwnedFd;
use std::time::Duration;

use futures_util::StreamExt;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};
use zbus::zvariant::{self, ObjectPath, OwnedObjectPath, OwnedValue, Value};

/// The service the app looks for. Its own: no other app dials it by mistake.
pub const UUID: &str = "6c756d65-0f86-4b2b-9a53-756e69766572";
const PATH: &str = "/org/lumeos/universal";
const BLUEZ: &str = "org.bluez";

/// One that came in: the socket, and the address of who dialled.
pub struct Dialled {
    pub fd: OwnedFd,
    pub from: String,
}

struct Profile {
    came: mpsc::Sender<Dialled>,
}

#[zbus::interface(name = "org.bluez.Profile1")]
impl Profile {
    async fn new_connection(&self, device: ObjectPath<'_>, fd: zvariant::OwnedFd, _properties: HashMap<String, OwnedValue>) {
        let from = device.rsplit_once("/dev_").map_or(String::new(), |(_, m)| m.replace('_', ":"));
        // Too many at once: this one is closed.
        let _ = self.came.try_send(Dialled { fd: fd.into(), from });
    }

    /// The sockets are the connections' own: they end by themselves.
    fn request_disconnection(&self, _device: ObjectPath<'_>) {}

    fn release(&self) {}
}

/// Offers the service until dropped. `addresses`: of this computer's adapters, while it is
/// offered; for the device to know whom to dial.
pub async fn serve(came: mpsc::Sender<Dialled>, addresses: watch::Sender<BTreeSet<String>>) {
    let mut wait = 2;
    loop {
        match offer(&came, &addresses).await {
            Ok(()) => wait = 2,
            Err(e) => {
                warn!(error = %e, "Universal Control is not offered by Bluetooth");
                wait = (wait * 2).min(300);
            }
        }
        addresses.send_if_modified(|a| !std::mem::take(a).is_empty());
        tokio::time::sleep(Duration::from_secs(wait)).await;
    }
}

/// Ends when BlueZ does.
async fn offer(came: &mpsc::Sender<Dialled>, addresses: &watch::Sender<BTreeSet<String>>) -> zbus::Result<()> {
    let bus = zbus::connection::Builder::system()?
        .serve_at(PATH, Profile { came: came.clone() })?
        .build()
        .await?;
    let dbus = zbus::fdo::DBusProxy::new(&bus).await?;
    let mut owner = dbus.receive_name_owner_changed_with_args(&[(0, BLUEZ)]).await?;
    let objects = zbus::fdo::ObjectManagerProxy::builder(&bus).destination(BLUEZ)?.path("/")?.build().await?;
    let mut more = objects.receive_interfaces_added().await?;
    let mut less = objects.receive_interfaces_removed().await?;
    let opts: HashMap<&str, Value<'_>> = HashMap::from([
        ("Name", "Lume Universal Control".into()),
        ("Role", "server".into()),
        // Only a device paired with this computer, on an encrypted link.
        ("RequireAuthentication", true.into()),
        // The key of the pair says who may; the system is not to ask at each dialling.
        ("RequireAuthorization", false.into()),
    ]);
    bus.call_method(
        Some(BLUEZ),
        "/org/bluez",
        Some("org.bluez.ProfileManager1"),
        "RegisterProfile",
        &(ObjectPath::try_from(PATH)?, UUID, opts),
    )
    .await?;
    info!("Universal Control is offered by Bluetooth to paired devices");
    loop {
        let now = adapters(&objects).await?;
        addresses.send_if_modified(|a| {
            let new = *a != now;
            *a = now;
            new
        });
        // A search for devices adds many: only adapters matter.
        loop {
            tokio::select! {
                _ = owner.next() => {
                    debug!("BlueZ went");
                    return Ok(());
                }
                Some(s) = more.next() => {
                    if s.args().is_ok_and(|a| a.interfaces_and_properties.contains_key("org.bluez.Adapter1")) { break }
                }
                Some(s) = less.next() => {
                    if s.args().is_ok_and(|a| a.interfaces.iter().any(|i| i.as_str() == "org.bluez.Adapter1")) { break }
                }
            }
        }
    }
}

async fn adapters(objects: &zbus::fdo::ObjectManagerProxy<'_>) -> zbus::Result<BTreeSet<String>> {
    let all: HashMap<OwnedObjectPath, _> = objects.get_managed_objects().await?;
    Ok(all
        .into_values()
        .filter_map(|i| i.get("org.bluez.Adapter1")?.get("Address")?.downcast_ref::<String>().ok())
        .filter(|a| is_address(a))
        .collect())
}

fn is_address(a: &str) -> bool {
    a.len() == 17
        && a.split(':').count() == 6
        && a.split(':').all(|p| p.len() == 2 && p.bytes().all(|b| b.is_ascii_hexdigit()))
        && a != "00:00:00:00:00:00"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_whole_address_is_told() {
        assert!(is_address("74:97:79:0A:1B:2C"));
        for a in ["", "00:00:00:00:00:00", "74:97:79:0A:1B", "74:97:79:0A:1B:2G", "749:7:79:0A:1B:2C", "74-97-79-0A-1B-2C"] {
            assert!(!is_address(a), "{a}");
        }
    }
}
