// SPDX-License-Identifier: GPL-3.0-or-later
//! The devices' routines, from the files `lumed` keeps: read again when one
//! changes, never by a clock.

use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use lume_shell_core::file_watch;
use serde::Deserialize;
use tokio::sync::{mpsc, watch};

/// Why a device's routines cannot be turned on or off now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Why {
    NoShizuku,
    /// The app from before is still the owner of them.
    NotOurs,
    /// Never paired by the cable, so nothing can be asked of it.
    NoPairKey,
    /// Its app knows of no routines.
    OldApp,
    /// One this version does not know.
    Other,
}

impl Why {
    pub fn of(word: &str) -> Why {
        match word {
            "no_shizuku" => Why::NoShizuku,
            "not_ours" => Why::NotOurs,
            "no_pair_key" => Why::NoPairKey,
            "old_app" => Why::OldApp,
            _ => Why::Other,
        }
    }
}

/// What a routine waits for to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Wait {
    Mirror,
    Sidecar,
    Universal,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Routine {
    pub id: String,
    /// The one he gave it; the ones that come with the app have none.
    pub name: Option<String>,
    pub enabled: bool,
    /// It is changing something now, and owes it back.
    pub active: bool,
    pub waiting: Vec<Wait>,
}

/// A device, and its routines as last known of.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Device {
    pub id: String,
    pub name: String,
    pub reachable: bool,
    /// None while they can be turned on and off.
    pub why: Option<Why>,
    pub routines: Vec<Routine>,
}

/// Every device's, by the device's id.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct State {
    pub devices: Vec<Device>,
}

impl State {
    pub fn device(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|d| d.id == id)
    }
}

/// A file as it is written; what is not known of is left out.
#[derive(Deserialize)]
struct Written {
    v: u32,
    #[serde(default)]
    device: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    reachable: bool,
    #[serde(default = "yes")]
    available: bool,
    #[serde(default)]
    why: Option<String>,
    #[serde(default)]
    routines: Vec<WrittenRoutine>,
}

#[derive(Deserialize)]
struct WrittenRoutine {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    enabled: bool,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    waiting: Vec<String>,
}

fn yes() -> bool {
    true
}

/// The ids of the contract: they are in paths and in settings.json's keys.
fn is_id(id: &str, extra: impl Fn(char) -> bool) -> bool {
    (1..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_digit() || c == '_' || c == '-' || extra(c))
}

pub fn is_device_id(id: &str) -> bool {
    is_id(id, |c| c.is_ascii_alphabetic())
}

pub fn is_routine_id(id: &str) -> bool {
    is_id(id, |c| c.is_ascii_lowercase())
}

/// The routines `raw` tells of, of the device `id`; None if it is not a file
/// of this version, or it is another device's.
pub fn parse(id: &str, raw: &str) -> Option<Device> {
    let w: Written = serde_json::from_str(raw).ok()?;
    if w.v != crate::VERSION || w.device != id || !is_device_id(id) {
        return None;
    }
    let why = (!w.available).then(|| w.why.as_deref().map_or(Why::Other, Why::of));
    let routines = w.routines.into_iter().filter(|r| is_routine_id(&r.id)).map(|r| Routine {
        id: r.id,
        name: r.name.map(|n| n.trim().to_string()).filter(|n| !n.is_empty()),
        enabled: r.enabled,
        active: r.active,
        waiting: r
            .waiting
            .iter()
            .map(|x| match x.as_str() {
                "mirror" => Wait::Mirror,
                "sidecar" => Wait::Sidecar,
                "universal" => Wait::Universal,
                _ => Wait::Other,
            })
            .collect(),
    });
    let name = if w.name.trim().is_empty() { id.to_string() } else { w.name.trim().to_string() };
    Some(Device { id: id.to_string(), name, reachable: w.reachable, why, routines: routines.collect() })
}

/// Where `lumed` keeps them. None outside a session.
pub fn dir() -> Option<PathBuf> {
    std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()).map(|v| PathBuf::from(v).join("lume-routines"))
}

/// Everything there now. One that cannot be read, or is not of this version,
/// is as if it was not there.
pub fn read(dir: &Path) -> State {
    let Ok(entries) = std::fs::read_dir(dir) else { return State::default() };
    let mut devices: Vec<Device> = entries
        .filter_map(|e| {
            let path = e.ok()?.path();
            let id = path.file_name()?.to_str()?.strip_suffix(".json")?.to_string();
            let device = is_device_id(&id).then(|| std::fs::read_to_string(&path).ok()).flatten().and_then(|raw| parse(&id, &raw));
            if device.is_none() {
                log::warn!("routines: {} is not told of", path.display());
            }
            device
        })
        .collect();
    devices.sort_by(|a, b| a.id.cmp(&b.id));
    State { devices }
}

/// The watcher has to have a folder to watch, and `lumed` may not have
/// started yet: made as it would make it.
fn make(dir: &Path) -> io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => Err(e),
        _ => Ok(()),
    }
}

/// Publishes them at each change, until the receiver is let go.
pub fn spawn() -> watch::Receiver<State> {
    let dir = dir();
    // As they are from the start: none is never told of for a moment.
    let (tx, rx) = watch::channel(dir.as_deref().map(read).unwrap_or_default());
    let Some(dir) = dir else { return rx };
    tokio::spawn(async move {
        if let Err(e) = make(&dir) {
            log::warn!("routines: {}: {e}", dir.display());
        }
        let (ev_tx, mut ev_rx) = mpsc::unbounded_channel();
        let watch = tokio::spawn(file_watch::watch_dir_to_channel("routines", dir.clone(), ev_tx, || ()));
        publish(&tx, read(&dir));
        loop {
            tokio::select! {
                _ = tx.closed() => break,
                ev = ev_rx.recv() => if ev.is_none() { break },
            }
            while ev_rx.try_recv().is_ok() {}
            publish(&tx, read(&dir));
        }
        watch.abort();
    });
    rx
}

fn publish(tx: &watch::Sender<State>, state: State) {
    tx.send_if_modified(|s| {
        let new = *s != state;
        if new {
            *s = state;
        }
        new
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const S22: &str = include_str!("../tests/state-s22.json");

    #[test]
    fn the_contracts_example_is_read() {
        let d = parse("s22", S22).unwrap();
        assert_eq!((d.name.as_str(), d.reachable, d.why, d.routines.len()), ("S22 Ultra", true, None, 4));
        assert_eq!(d.routines[0].waiting, [Wait::Mirror]);
        assert!(d.routines[2].active && !d.routines[3].enabled);
    }

    #[test]
    fn what_is_not_of_this_version_or_of_this_device_is_not_read() {
        assert_eq!(parse("s22", &S22.replace("\"v\": 1", "\"v\": 2")), None);
        assert_eq!(parse("tab", S22), None);
        assert_eq!(parse("s22", "{"), None);
        assert!(!is_device_id("../s22") && !is_device_id("") && !is_routine_id("Screen"));
    }

    #[test]
    fn a_reason_not_known_of_is_still_one() {
        let off = S22.replace("\"available\": true, \"why\": null", "\"available\": false, \"why\": \"later\"");
        assert_eq!(parse("s22", &off).unwrap().why, Some(Why::Other));
    }
}
