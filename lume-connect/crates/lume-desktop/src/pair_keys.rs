//! What this desktop knows of each device's own key ([`lume_secure::pair`]), the one the relay
//! never learns: who has one, who still goes without, and who is let nowhere.
//!
//! A device is [`Standing::Old`] only when [`migrate_legacy`] said so, once, from the ids the
//! person's settings name. Every other source of an id (the relay's list, what a device answered
//! through it) could be the relay's own word. A device that is not in the file, or a file that is
//! not there or does not read, is [`Standing::Closed`]: losing the file only closes.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use lume_secure::pair::{Bytes32, PairKey, Use};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;

/// The settings that name a device, written by no program of ours.
const LEGACY_IDS: [&str; 2] = ["phone_device_id", "tablet_device_id"];
const VERSION: u32 = 1;

/// What tells one key of a device from its next one; no secret.
pub type KeyId = [u8; 8];

/// What a device may be sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Paired before there were keys: as it always was, until its key comes.
    Old,
    /// Only what is sealed with its key.
    Keyed,
    /// Nothing, by any way.
    Closed,
}

impl Standing {
    pub fn name(self) -> &'static str {
        match self {
            Standing::Old => "old",
            Standing::Keyed => "keyed",
            Standing::Closed => "closed",
        }
    }
}

/// A key and its id.
#[derive(Clone)]
pub struct Keyed {
    pub id: KeyId,
    pub key: PairKey,
}

impl std::fmt::Debug for Keyed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Keyed")
            .field("id", &hex::encode(self.id))
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, Default)]
struct Device {
    /// Marked by the migration, and never again once anything else happened to it.
    old: bool,
    key: Option<Keyed>,
    /// Agreed on both screens, and not yet proved by the device: it may have it or not.
    pending: Option<Keyed>,
}

impl Device {
    fn standing(&self) -> Standing {
        match (&self.key, self.old && self.pending.is_none()) {
            (Some(_), _) => Standing::Keyed,
            (None, true) => Standing::Old,
            (None, false) => Standing::Closed,
        }
    }
}

type Devices = BTreeMap<String, Device>;

/// The file, as it is written.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Written {
    version: u32,
    devices: BTreeMap<String, WrittenDevice>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenDevice {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    old: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    key: Option<WrittenKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<WrittenKey>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct WrittenKey {
    id: String,
    key: String,
}

impl From<&Keyed> for WrittenKey {
    fn from(k: &Keyed) -> Self {
        Self {
            id: hex::encode(k.id),
            key: hex::encode(k.key.to_bytes()),
        }
    }
}

impl TryFrom<WrittenKey> for Keyed {
    type Error = io::Error;

    fn try_from(w: WrittenKey) -> io::Result<Self> {
        // Not what is wrong with it: it would be in the log.
        let bad = || io::Error::other("a key in it is no key");
        let id = hex::decode(&w.id)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(bad)?;
        let key: Bytes32 = hex::decode(&w.key)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(bad)?;
        Ok(Self {
            id,
            key: PairKey::from_bytes(key),
        })
    }
}

fn written(devices: &Devices) -> Vec<u8> {
    let devices = devices
        .iter()
        .map(|(id, d)| {
            let device = WrittenDevice {
                old: d.old,
                key: d.key.as_ref().map(Into::into),
                pending: d.pending.as_ref().map(Into::into),
            };
            (id.clone(), device)
        })
        .collect();
    serde_json::to_vec_pretty(&Written {
        version: VERSION,
        devices,
    })
    .expect("names and hex")
}

fn read(path: &Path) -> io::Result<Devices> {
    // serde's own word on what is wrong may quote the value: a key.
    let said: Written = serde_json::from_slice(&fs::read(path)?).map_err(|e| {
        io::Error::other(format!(
            "line {}, column {}: not as it was written",
            e.line(),
            e.column()
        ))
    })?;
    if said.version != VERSION {
        return Err(io::Error::other(format!(
            "version {}, not {VERSION}",
            said.version
        )));
    }
    said.devices
        .into_iter()
        .map(|(id, d)| {
            let device = Device {
                // With a key it is old no more, whatever the file says.
                old: d.old && d.key.is_none(),
                key: d.key.map(TryInto::try_into).transpose()?,
                pending: d.pending.map(TryInto::try_into).transpose()?,
            };
            Ok((id, device))
        })
        .collect()
}

/// Writes `bytes` whole beside `path`, only for its owner, and then `place`s it there.
fn put(
    path: &Path,
    bytes: &[u8],
    place: impl FnOnce(&Path, &Path) -> io::Result<()>,
) -> io::Result<()> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("no folder to write in"))?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)?;
    let tmp = dir.join(format!(".pair-keys.{}.tmp", std::process::id()));
    let _ = fs::remove_file(&tmp);
    let done = (|| {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        place(&tmp, path)?;
        // It is there already: saying it is not would leave what is here and what is there two things.
        if let Err(e) = File::open(dir).and_then(|d| d.sync_all()) {
            tracing::warn!(folder = %dir.display(), error = %e, "not synced: a power cut may undo it");
        }
        Ok(())
    })();
    // Gone already where it was renamed; a link's other name where it was linked.
    let _ = fs::remove_file(&tmp);
    done
}

/// Every device's key, in memory and in the file. Only `lumed` opens it.
#[derive(Debug)]
pub struct PairKeys {
    path: PathBuf,
    devices: Mutex<Devices>,
    /// Counts what changed; told after it did.
    changed: watch::Sender<u64>,
}

impl PairKeys {
    /// What `path` says; every device closed when it says nothing that can be read.
    pub fn open(path: PathBuf) -> Self {
        let devices = match read(&path) {
            Ok(devices) => {
                Self::only_ours(&path);
                devices
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                tracing::warn!(file = %path.display(), "no device's key: every device is closed until its cable");
                Devices::new()
            }
            Err(e) => {
                tracing::error!(file = %path.display(), error = %e, "the devices' keys do not read: every device is closed until its cable");
                Devices::new()
            }
        };
        Self {
            path,
            devices: Mutex::new(devices),
            changed: watch::channel(0).0,
        }
    }

    /// A copy put back by hand may have come with the others' permissions.
    fn only_ours(path: &Path) {
        let open = fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o077 != 0);
        if open {
            tracing::warn!(file = %path.display(), "the devices' keys could be read by others: not any more");
            if let Err(e) = fs::set_permissions(path, fs::Permissions::from_mode(0o600)) {
                tracing::error!(file = %path.display(), error = %e, "and still can");
            }
        }
    }

    fn lock(&self) -> MutexGuard<'_, Devices> {
        self.devices.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn standing(&self, device: &str) -> Standing {
        self.lock()
            .get(device)
            .map_or(Standing::Closed, Device::standing)
    }

    /// Every device of the file and how it stands, and whether a key of it waits to be proved.
    pub fn standings(&self) -> Vec<(String, Standing, bool)> {
        self.lock()
            .iter()
            .map(|(id, d)| (id.clone(), d.standing(), d.pending.is_some()))
            .collect()
    }

    /// The key made for `what` from `device`'s, and that key's id. None unless it is
    /// [`Standing::Keyed`]. Asked for at each use and not kept: the next may be another's.
    pub fn for_use(&self, device: &str, what: Use) -> Option<(KeyId, Bytes32)> {
        let devices = self.lock();
        let k = devices.get(device)?.key.as_ref()?;
        Some((k.id, k.key.for_use(what)))
    }

    /// `device`'s key itself, only to agree on another or prove it: every use has its own.
    pub(crate) fn key(&self, device: &str) -> Option<Keyed> {
        self.lock().get(device)?.key.clone()
    }

    /// Whether `device`'s key is still the one of `id`.
    pub fn is_current(&self, device: &str, id: &KeyId) -> bool {
        self.lock()
            .get(device)
            .and_then(|d| d.key.as_ref())
            .is_some_and(|k| k.id == *id)
    }

    /// The key agreed with `device` and not yet proved by it.
    pub fn pending(&self, device: &str) -> Option<Keyed> {
        self.lock().get(device)?.pending.clone()
    }

    /// Changes one device: first in the file, and only then here.
    fn change<T>(
        &self,
        device: &str,
        how: impl FnOnce(&mut Device) -> io::Result<T>,
    ) -> io::Result<T> {
        let mut devices = self.lock();
        let mut next = devices.clone();
        let done = how(next.entry(device.to_string()).or_default())?;
        put(&self.path, &written(&next), |tmp, path| {
            fs::rename(tmp, path)
        })?;
        *devices = next;
        drop(devices);
        self.changed.send_modify(|n| *n += 1);
        Ok(done)
    }

    /// Both screens agreed on `key`: from here on nothing goes to `device` without one, though
    /// the device may not have kept it yet.
    pub fn agree(&self, device: &str, key: Keyed) -> io::Result<()> {
        self.change(device, |d| {
            d.pending = Some(key);
            Ok(())
        })
    }

    /// `device` proved the pending key of `id`: it is the key now, in the place of any before.
    pub fn promote(&self, device: &str, id: &KeyId) -> io::Result<()> {
        self.change(device, |d| match d.pending.take() {
            Some(k) if k.id == *id => {
                *d = Device {
                    old: false,
                    key: Some(k),
                    pending: None,
                };
                Ok(())
            }
            _ => Err(io::Error::other("no such key waits to be proved")),
        })
    }

    /// `device` never kept the pending key: how it stood before.
    pub fn drop_pending(&self, device: &str) -> io::Result<()> {
        self.change(device, |d| {
            d.pending = None;
            Ok(())
        })
    }

    /// Closes `device` at once, its keys with it, and gives back the one it had. Here even when
    /// the file cannot be written: the error says it would be back with the next start.
    pub fn close(&self, device: &str) -> (Option<Keyed>, io::Result<()>) {
        let mut devices = self.lock();
        let was = devices
            .insert(device.to_string(), Device::default())
            .and_then(|d| d.key);
        let kept = put(&self.path, &written(&devices), |tmp, path| {
            fs::rename(tmp, path)
        });
        drop(devices);
        self.changed.send_modify(|n| *n += 1);
        (was, kept)
    }
}

/// What Universal Control asks at each handshake, and what ends its sessions.
impl lume_universal::net::Keys for PairKeys {
    fn key(&self, peer: &str) -> Option<(KeyId, Bytes32)> {
        self.for_use(peer, Use::Universal)
    }

    fn is_current(&self, peer: &str, id: &KeyId) -> bool {
        PairKeys::is_current(self, peer, id)
    }

    fn changed(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }
}

/// Writes down, once, the devices paired before there were keys: those the settings at
/// `settings` name. Gives back their ids. Nothing is made when there is a file already, whatever
/// is in it, or when the settings do not say.
pub fn migrate_legacy(path: &Path, settings: &Path) -> io::Result<Vec<String>> {
    let said: Value = fs::read(settings)
        .and_then(|raw| serde_json::from_slice(&raw).map_err(io::Error::other))
        .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", settings.display())))?;
    let ids: Vec<String> = LEGACY_IDS
        .iter()
        .filter_map(|k| {
            said.get(k)?
                .as_str()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        })
        .collect();
    if ids.is_empty() {
        return Err(io::Error::other(format!(
            "{}: names no device ({})",
            settings.display(),
            LEGACY_IDS.join(", ")
        )));
    }
    let devices: Devices = ids
        .iter()
        .map(|id| {
            (
                id.clone(),
                Device {
                    old: true,
                    ..Device::default()
                },
            )
        })
        .collect();
    // A link and no rename: it never takes the place of a file that is there.
    put(path, &written(&devices), |tmp, path| {
        fs::hard_link(tmp, path)
    })
    .map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => io::Error::new(
            e.kind(),
            format!("{}: there already, and left as it is", path.display()),
        ),
        _ => e,
    })?;
    Ok(devices.into_keys().collect())
}

/// Holds the runtime folder for one `lumed`, from before it writes anything until it ends. A
/// `lumed` of before this knows no lock: it is told by who answers at `socket`.
pub fn claim(runtime: &Path, socket: &Path) -> io::Result<File> {
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(runtime.join("lumed.lock"))?;
    let taken = || io::Error::new(io::ErrorKind::AddrInUse, "another lumed is running");
    lock.try_lock().map_err(|e| match e {
        fs::TryLockError::WouldBlock => taken(),
        fs::TryLockError::Error(e) => e,
    })?;
    if UnixStream::connect(socket).is_ok() {
        return Err(taken());
    }
    Ok(lock)
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixListener;

    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            let d = std::env::temp_dir().join(format!("lume-keys-{}", uuid::Uuid::new_v4()));
            fs::create_dir_all(&d).unwrap();
            Self(d)
        }

        fn keys(&self) -> PathBuf {
            self.0.join("conf/pair-keys.json")
        }

        fn settings(&self, raw: &str) -> PathBuf {
            let p = self.0.join("settings.json");
            fs::write(&p, raw).unwrap();
            p
        }

        /// The two devices of the person's settings, brought in.
        fn migrated(&self) -> PairKeys {
            let s = self.settings(r#"{"phone_device_id":"s22","tablet_device_id":"tab"}"#);
            assert_eq!(migrate_legacy(&self.keys(), &s).unwrap(), ["s22", "tab"]);
            PairKeys::open(self.keys())
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn key(n: u8) -> Keyed {
        Keyed {
            id: [n; 8],
            key: PairKey::from_bytes([n; 32]),
        }
    }

    #[test]
    fn with_no_file_or_one_that_does_not_read_every_device_is_closed() {
        let d = Dir::new();
        assert_eq!(PairKeys::open(d.keys()).standing("s22"), Standing::Closed);
        assert!(!d.keys().exists(), "reading makes nothing");
        d.migrated();
        let whole = fs::read_to_string(d.keys()).unwrap();
        let short =
            r#"{"version":1,"devices":{"s22":{"key":{"id":"0101010101010101","key":"01"}}}}"#;
        for raw in [
            "",
            "{",
            "[]",
            r#"{"version":2,"devices":{}}"#,
            short,
            &whole[..whole.len() / 2],
        ] {
            fs::write(d.keys(), raw).unwrap();
            let k = PairKeys::open(d.keys());
            assert_eq!(k.standing("s22"), Standing::Closed, "{raw}");
            assert!(k.standings().is_empty(), "{raw}");
        }
    }

    #[test]
    fn what_does_not_read_is_told_without_the_key() {
        let d = Dir::new();
        fs::create_dir_all(d.keys().parent().unwrap()).unwrap();
        for raw in [
            r#"{"version":1,"devices":{"s22":{"key":{"id":"0101010101010101","key":"5ec2e7"}}}}"#,
            r#"{"version":1,"devices":{"s22":{"key":"5ec2e7"}}}"#,
        ] {
            fs::write(d.keys(), raw).unwrap();
            let said = read(&d.keys()).unwrap_err().to_string();
            assert!(!said.contains("5ec2e7"), "{said}");
        }
        let said = format!("{:?}", key(0xAB));
        assert!(
            said.contains("abab") && !said.contains(&"ab".repeat(32)),
            "{said}"
        );
    }

    #[test]
    fn the_settings_say_once_who_is_old() {
        let d = Dir::new();
        let k = d.migrated();
        assert_eq!(
            (k.standing("s22"), k.standing("tab")),
            (Standing::Old, Standing::Old)
        );
        assert_eq!(k.standing("someone-the-relay-says"), Standing::Closed);
        assert_eq!(
            fs::metadata(d.keys()).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Again, with other ids: refused, and nothing changed.
        let before = fs::read(d.keys()).unwrap();
        let other = d.settings(r#"{"phone_device_id":"other"}"#);
        assert_eq!(
            migrate_legacy(&d.keys(), &other).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(d.keys()).unwrap(), before);
        // Not even over one that says nothing.
        fs::write(d.keys(), "").unwrap();
        assert_eq!(
            migrate_legacy(&d.keys(), &other).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            fs::read_dir(d.keys().parent().unwrap()).unwrap().count(),
            1,
            "nothing left beside it"
        );
    }

    #[test]
    fn with_no_settings_that_say_nothing_is_made() {
        let d = Dir::new();
        assert!(migrate_legacy(&d.keys(), &d.0.join("none.json")).is_err());
        for raw in [
            "",
            "{",
            "{}",
            r#"{"phone_device_id":""}"#,
            r#"{"phone_device_id":7,"tablet_device_id":null}"#,
        ] {
            assert!(
                migrate_legacy(&d.keys(), &d.settings(raw)).is_err(),
                "{raw}"
            );
        }
        assert!(!d.keys().exists());
    }

    #[test]
    fn a_key_waits_until_the_device_proves_it() {
        let d = Dir::new();
        let k = d.migrated();
        k.agree("s22", key(1)).unwrap();
        // It may have the key already: nothing without one goes to it, and nothing with one.
        assert_eq!(k.standing("s22"), Standing::Closed);
        assert!(k.for_use("s22", Use::Exec).is_none());
        assert!(k.promote("s22", &[9; 8]).is_err());
        assert_eq!(
            k.pending("s22").unwrap().id,
            [1; 8],
            "another's proof takes nothing away"
        );
        // The device never kept it: as before.
        k.drop_pending("s22").unwrap();
        assert_eq!(k.standing("s22"), Standing::Old);

        k.agree("s22", key(1)).unwrap();
        let k = PairKeys::open(d.keys());
        assert_eq!(
            k.standing("s22"),
            Standing::Closed,
            "it still waits after a restart"
        );
        k.promote("s22", &[1; 8]).unwrap();
        for k in [&k, &PairKeys::open(d.keys())] {
            assert_eq!(k.standing("s22"), Standing::Keyed);
            let made = PairKey::from_bytes([1; 32]).for_use(Use::Universal);
            assert_eq!(k.for_use("s22", Use::Universal), Some(([1; 8], made)));
            assert!(
                k.is_current("s22", &[1; 8])
                    && !k.is_current("s22", &[2; 8])
                    && !k.is_current("tab", &[1; 8])
            );
            assert_eq!(
                k.standing("tab"),
                Standing::Old,
                "the other one is left alone"
            );
        }
    }

    #[test]
    fn the_key_in_use_stays_until_the_next_is_proved() {
        let d = Dir::new();
        let k = d.migrated();
        k.agree("s22", key(1)).unwrap();
        k.promote("s22", &[1; 8]).unwrap();
        k.agree("s22", key(2)).unwrap();
        assert!(k.is_current("s22", &[1; 8]));
        k.drop_pending("s22").unwrap();
        assert!(k.is_current("s22", &[1; 8]));
        k.agree("s22", key(2)).unwrap();
        k.promote("s22", &[2; 8]).unwrap();
        assert!(k.is_current("s22", &[2; 8]) && !k.is_current("s22", &[1; 8]));
    }

    #[test]
    fn a_closed_device_is_never_old_again() {
        let d = Dir::new();
        let k = d.migrated();
        let (was, kept) = k.close("tab");
        assert!(was.is_none());
        kept.unwrap();
        k.agree("s22", key(1)).unwrap();
        k.promote("s22", &[1; 8]).unwrap();
        let (was, kept) = k.close("s22");
        assert_eq!(was.unwrap().id, [1; 8]);
        kept.unwrap();
        for k in [&k, &PairKeys::open(d.keys())] {
            for id in ["s22", "tab"] {
                assert_eq!(k.standing(id), Standing::Closed);
                k.agree(id, key(3)).unwrap();
                k.drop_pending(id).unwrap();
                assert_eq!(k.standing(id), Standing::Closed);
            }
        }
        assert!(
            !fs::read_to_string(d.keys())
                .unwrap()
                .contains(&"01".repeat(32)),
            "its key is gone from the file"
        );
    }

    #[test]
    fn what_cannot_be_written_did_not_happen_but_closing_did() {
        let d = Dir::new();
        let k = d.migrated();
        k.agree("s22", key(1)).unwrap();
        k.promote("s22", &[1; 8]).unwrap();
        // Its folder is a file now: nothing can be written there, whoever runs the test.
        let dir = d.keys().parent().unwrap().to_path_buf();
        fs::rename(&dir, d.0.join("away")).unwrap();
        fs::write(&dir, "").unwrap();
        assert!(k.agree("tab", key(2)).is_err());
        assert_eq!(k.standing("tab"), Standing::Old);
        let (was, kept) = k.close("s22");
        assert!(was.is_some() && kept.is_err());
        assert_eq!(k.standing("s22"), Standing::Closed);
    }

    #[test]
    fn a_file_others_could_read_is_ours_alone_again() {
        let d = Dir::new();
        d.migrated();
        fs::set_permissions(d.keys(), fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(PairKeys::open(d.keys()).standing("s22"), Standing::Old);
        assert_eq!(
            fs::metadata(d.keys()).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn there_is_one_lumed_and_an_older_one_is_told_by_its_socket() {
        let d = Dir::new();
        let sock = d.0.join("lume-connect.sock");
        let held = claim(&d.0, &sock).unwrap();
        assert_eq!(
            claim(&d.0, &sock).unwrap_err().kind(),
            io::ErrorKind::AddrInUse
        );
        drop(held);
        // One that knows no lock answers.
        let old = UnixListener::bind(&sock).unwrap();
        assert_eq!(
            claim(&d.0, &sock).unwrap_err().kind(),
            io::ErrorKind::AddrInUse
        );
        // What it left behind when it ended does not.
        drop(old);
        assert!(sock.exists());
        claim(&d.0, &sock).unwrap();
    }
}
