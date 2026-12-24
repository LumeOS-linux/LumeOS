//! What the devices' own routines are doing, for the programs of this computer: one file for each
//! device in `$XDG_RUNTIME_DIR/lume-routines`, written whole, and turning one on or off.
//!
//! What a device publishes on the `bus` ([`TOPIC`]) is only shown: a relay could make it up, and
//! nothing runs because of it. What this computer asks for goes sealed ([`crate::sealed`]), and
//! says how the routine is to be, never «the other way».
//!
//! Without the device's key nothing could be asked of it, and its file says so ([`NO_KEY`])
//! before anybody tries.

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use serde_json::{Map, Value, json};
use tracing::warn;

pub const TOPIC: &str = "routines";
const VERSION: u64 = 1;
/// Of one device; there are four today.
const MAX_ROUTINES: usize = 64;
const MAX_WAITING: usize = 8;

/// Why a change didn't happen, by the `code` for the one who asked.
pub type Refused = (&'static str, &'static str);

/// The file's `why` while the device has no key in use, ahead of the device's own.
const NO_KEY: &str = "no_pair_key";

pub const TIMEOUT: Refused = ("timeout", "the device didn't answer in time: it may have changed");

/// A file's name, and what a routine goes by.
fn plain(id: &str, upper: bool) -> bool {
    (1..=64).contains(&id.len())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b) || upper && b.is_ascii_uppercase())
}

pub fn is_routine(id: &str) -> bool {
    plain(id, false)
}

/// What a device said, down to what is known of it; none if it is not that.
fn read(said: &Value) -> Option<Map<String, Value>> {
    if said["v"].as_u64() != Some(VERSION) {
        return None;
    }
    let list = said["routines"].as_array().filter(|l| l.len() <= MAX_ROUTINES)?;
    let mut ids = Vec::new();
    let mut routines = Vec::new();
    for r in list {
        let id = r["id"].as_str().filter(|id| is_routine(id) && !ids.contains(id))?;
        ids.push(id);
        let waiting: Vec<&str> = r["waiting"]
            .as_array()
            .map(|w| w.iter().filter_map(Value::as_str).filter(|w| is_routine(w)).take(MAX_WAITING).collect())
            .unwrap_or_default();
        routines.push(json!({
            "id": id,
            "enabled": r["enabled"].as_bool()?,
            "active": r["active"].as_bool()?,
            "waiting": waiting,
            "since_ms": r["since_ms"].as_i64(),
            "error": r["error"].as_str().filter(|e| is_routine(e)),
        }));
    }
    let known = json!({
        "v": VERSION,
        "epoch": said["epoch"].as_i64()?,
        "seq": said["seq"].as_i64()?,
        "available": said["available"].as_bool()?,
        "why": said["why"].as_str().filter(|w| is_routine(w)),
        "paused": said["paused"].as_bool().unwrap_or(false),
        "routines": routines,
    });
    let Value::Object(known) = known else { return None };
    Some(known)
}

fn age(state: &Map<String, Value>) -> (i64, i64) {
    let of = |name: &str| state.get(name).and_then(Value::as_i64).unwrap_or(i64::MIN);
    (of("epoch"), of("seq"))
}

/// What the device answered to a request, or why it refused.
pub fn answer(said: &Value) -> Result<(), Refused> {
    if said["ok"] == true {
        return read(said).map(drop).ok_or(("failed", "the device answered something else"));
    }
    Err(match said["error"].as_str() {
        Some("unknown_routine") => ("unknown_routine", "the device has no such routine"),
        Some("not_ours") => ("not_ours", "Lume Routines still runs them on the device"),
        Some("unavailable") => ("unavailable", "Shizuku is off on the device"),
        Some("unknown_type") => ("old_app", "the app on the device is too old for it"),
        _ => ("failed", "the device could not do it"),
    })
}

/// One device: what it said, whatever its key.
struct Device {
    state: Map<String, Value>,
    /// Whether it had a key when its file was written.
    keyed: bool,
}

/// The files, and what they say.
pub struct Book {
    dir: PathBuf,
    /// Whether a device has a key in use now.
    has_key: Box<dyn Fn(&str) -> bool + Send + Sync>,
    devices: Mutex<HashMap<String, Device>>,
}

/// `state` as the programs are to see it.
fn shown(state: &Map<String, Value>, keyed: bool) -> Map<String, Value> {
    let mut state = state.clone();
    if !keyed {
        state.insert("available".into(), false.into());
        state.insert("why".into(), NO_KEY.into());
        for r in state.get_mut("routines").and_then(Value::as_array_mut).into_iter().flatten() {
            r["active"] = false.into();
            r["waiting"] = json!([]);
        }
    }
    state
}

impl Book {
    pub fn new(runtime_dir: &Path, has_key: impl Fn(&str) -> bool + Send + Sync + 'static) -> Self {
        Self { dir: runtime_dir.join("lume-routines"), has_key: Box::new(has_key), devices: Mutex::default() }
    }

    /// What the last run left is what is known of each device, and none is within reach yet.
    pub fn open(&self) {
        let Ok(files) = std::fs::read_dir(&self.dir) else { return };
        let mut devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        for path in files.flatten().map(|f| f.path()) {
            let Some(id) = path.file_name().and_then(|n| n.to_str()?.strip_suffix(".json")).filter(|id| device(id)) else {
                continue;
            };
            let Some(Value::Object(mut state)) = std::fs::read(&path).ok().and_then(|raw| serde_json::from_slice(&raw).ok()) else {
                continue;
            };
            if state.get("device").and_then(Value::as_str) != Some(id) || read(&Value::Object(state.clone())).is_none() {
                continue;
            }
            state.insert("reachable".into(), false.into());
            let keyed = self.write(id, &state);
            devices.insert(id.to_string(), Device { state, keyed });
        }
    }

    /// `said` by a device that is there. Whether it is news: of two, the later one counts,
    /// whichever way it took.
    pub fn heard(&self, id: &str, name: &str, said: &Value, now_ms: i64) -> bool {
        if !device(id) {
            return false;
        }
        let Some(mut state) = read(said) else {
            // Not what it says.
            warn!(device = id, "its routines are not as this lumed knows them");
            return false;
        };
        let mut devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        let before = devices.get(id);
        if before.is_some_and(|b| age(&state) < age(&b.state)) {
            return false;
        }
        for (k, v) in [("device", json!(id)), ("name", json!(name)), ("reachable", json!(true)), ("seen_ms", json!(now_ms))] {
            state.insert(k.into(), v);
        }
        let keyed = self.write(id, &state);
        devices.insert(id.to_string(), Device { state, keyed });
        true
    }

    /// Who is there now, by id and name.
    pub fn reach(&self, online: &[(&str, &str)], now_ms: i64) {
        let mut devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        for (id, Device { state, keyed }) in devices.iter_mut() {
            let there = online.iter().find(|(o, _)| o == id);
            if state["reachable"] == there.is_some() {
                continue;
            }
            state.insert("reachable".into(), there.is_some().into());
            state.insert("seen_ms".into(), now_ms.into());
            if let Some((_, name)) = there {
                state.insert("name".into(), json!(name));
            }
            *keyed = self.write(id, state);
        }
    }

    /// A key came or went.
    pub fn keys_changed(&self) {
        let mut devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        for (id, Device { state, keyed }) in devices.iter_mut() {
            if (self.has_key)(id) != *keyed {
                *keyed = self.write(id, state);
            }
        }
    }

    pub fn of(&self, id: &str) -> Option<Value> {
        let devices = self.devices.lock().unwrap_or_else(PoisonError::into_inner);
        devices.get(id).map(|d| Value::Object(shown(&d.state, d.keyed)))
    }

    /// Whether it had a key as it was written.
    fn write(&self, id: &str, state: &Map<String, Value>) -> bool {
        let keyed = (self.has_key)(id);
        let state = shown(state, keyed);
        let path = self.dir.join(format!("{id}.json"));
        let whole = || -> std::io::Result<()> {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&self.dir)?;
            let tmp = self.dir.join(format!(".{id}.tmp"));
            let mut f = std::fs::OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
            f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            f.write_all(&serde_json::to_vec(&state)?)?;
            std::fs::rename(&tmp, &path)
        };
        if let Err(e) = whole() {
            warn!(device = id, error = %e, "its routines could not be written down");
        }
        keyed
    }
}

/// `pc` is this computer's own.
fn device(id: &str) -> bool {
    plain(id, true) && id != "pc"
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `phone-bus.json` of the contract, but for what a test changes.
    fn phone(epoch: i64, seq: i64, airplane: bool) -> Value {
        let r = |id: &str, enabled: bool, active: bool, waiting: Value| json!({ "id": id, "enabled": enabled, "active": active, "waiting": waiting });
        json!({ "v": 1, "epoch": epoch, "seq": seq, "available": true, "why": null, "routines": [
            r("screen_off_airplane", airplane, false, json!(["mirror"])),
            r("screen_off_power_save", true, false, json!([])),
            r("apps_faster", true, true, json!([])),
            r("theme_wallpaper", false, false, json!([])),
        ] })
    }

    struct Dir(PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn dir() -> Dir {
        Dir(std::env::temp_dir().join(format!("lume-routines-{}", uuid::Uuid::new_v4())))
    }

    fn file(d: &Dir, id: &str) -> Value {
        serde_json::from_slice(&std::fs::read(d.0.join(format!("lume-routines/{id}.json"))).unwrap()).unwrap()
    }

    #[test]
    fn a_file_is_as_the_contract_has_it() {
        let d = dir();
        let book = Book::new(&d.0, |_| true);
        assert!(book.heard("s22", "S22 Ultra", &phone(1_798_140_000_000, 12, true), 1_798_146_120_000));
        let got = file(&d, "s22");
        let routine = |id: &str, enabled: bool, active: bool, waiting: Value| {
            json!({ "id": id, "enabled": enabled, "active": active, "waiting": waiting, "since_ms": null, "error": null })
        };
        assert_eq!(got, json!({
            "v": 1, "device": "s22", "name": "S22 Ultra", "reachable": true, "seen_ms": 1_798_146_120_000_i64,
            "epoch": 1_798_140_000_000_i64, "seq": 12, "available": true, "why": null, "paused": false,
            "routines": [
                routine("screen_off_airplane", true, false, json!(["mirror"])),
                routine("screen_off_power_save", true, false, json!([])),
                routine("apps_faster", true, true, json!([])),
                routine("theme_wallpaper", false, false, json!([])),
            ],
        }));
        assert_eq!(book.of("s22"), Some(got));
        let mode = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(d.0.join("lume-routines")), mode(d.0.join("lume-routines/s22.json"))), (0o700, 0o600));
    }

    #[test]
    fn the_later_one_counts_and_a_restart_of_the_app_is_later() {
        let d = dir();
        let book = Book::new(&d.0, |_| true);
        let on = |b: &Book| b.of("s22").unwrap()["routines"][0]["enabled"].clone();
        assert!(book.heard("s22", "S22", &phone(5, 9, true), 1));
        assert!(!book.heard("s22", "S22", &phone(5, 8, false), 2), "it took the longer way");
        assert_eq!(on(&book), true);
        assert!(book.heard("s22", "S22", &phone(6, 1, false), 3));
        assert_eq!(on(&book), false);
        // The answer to a request and what is published may be the same one.
        assert!(book.heard("s22", "S22", &phone(6, 1, false), 4));
    }

    #[test]
    fn out_of_reach_it_stays_as_it_was_and_so_after_a_restart() {
        let d = dir();
        let book = Book::new(&d.0, |_| true);
        book.heard("s22", "S22", &phone(5, 9, true), 10);
        book.reach(&[("s22", "S22")], 20);
        assert_eq!(file(&d, "s22")["seen_ms"], 10, "nothing changed");
        book.reach(&[("tab", "Tab")], 30);
        let away = file(&d, "s22");
        assert_eq!((&away["reachable"], &away["seen_ms"], &away["routines"][0]["enabled"]), (&json!(false), &json!(30), &json!(true)));
        book.reach(&[("s22", "S22 Ultra")], 40);
        assert_eq!((&file(&d, "s22")["reachable"], &file(&d, "s22")["name"]), (&json!(true), &json!("S22 Ultra")));
        // This one ends without a word, and another begins.
        std::fs::write(d.0.join("lume-routines/bad.json"), "{").unwrap();
        let next = Book::new(&d.0, |_| true);
        next.open();
        assert_eq!(file(&d, "s22")["reachable"], false);
        assert_eq!(next.of("s22").unwrap()["seq"], 9);
        assert!(next.of("bad").is_none());
        assert!(!next.heard("s22", "S22", &phone(5, 8, false), 50));
    }

    #[test]
    fn without_a_key_the_file_says_so_and_with_one_it_is_as_it_was() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
        let d = dir();
        let key = Arc::new(AtomicBool::new(false));
        let has = key.clone();
        let book = Book::new(&d.0, move |_| has.load(Relaxed));
        book.keys_changed();
        assert!(!d.0.exists(), "it never said a thing");
        book.heard("s22", "S22", &phone(5, 9, true), 10);
        let without = file(&d, "s22");
        assert_eq!((&without["available"], &without["why"], &without["reachable"]), (&json!(false), &json!("no_pair_key"), &json!(true)));
        for r in without["routines"].as_array().unwrap() {
            assert_eq!((&r["active"], &r["waiting"]), (&json!(false), &json!([])));
        }
        assert_eq!((&without["routines"][0]["enabled"], &without["routines"][3]["enabled"]), (&json!(true), &json!(false)));
        assert_eq!(book.of("s22"), Some(without));
        key.store(true, Relaxed);
        book.keys_changed();
        let with = file(&d, "s22");
        assert_eq!((&with["available"], &with["why"]), (&json!(true), &json!(null)));
        assert_eq!((&with["routines"][0]["waiting"], &with["routines"][2]["active"]), (&json!(["mirror"]), &json!(true)));
        key.store(false, Relaxed);
        book.reach(&[], 20);
        assert_eq!((&file(&d, "s22")["why"], &file(&d, "s22")["reachable"]), (&json!("no_pair_key"), &json!(false)));
        // The device lost its own: it says so.
        key.store(true, Relaxed);
        let mut lost = phone(5, 10, true);
        lost["available"] = json!(false);
        lost["why"] = json!("no_pair_key");
        assert!(book.heard("s22", "S22", &lost, 30));
        assert_eq!(file(&d, "s22")["why"], "no_pair_key");
    }

    #[test]
    fn what_is_not_a_list_of_routines_changes_nothing() {
        let d = dir();
        let book = Book::new(&d.0, |_| true);
        let with = |f: fn(&mut Value)| {
            let mut v = phone(5, 9, true);
            f(&mut v);
            v
        };
        for bad in [
            json!(null),
            json!("x"),
            with(|v| v["v"] = json!(2)),
            with(|v| v["seq"] = json!("9")),
            with(|v| v["routines"][1]["id"] = json!("screen_off_airplane")),
            with(|v| v["routines"][1]["id"] = json!("../x")),
            with(|v| v["routines"][1]["enabled"] = json!(1)),
            with(|v| v["routines"] = json!(vec![0; 65])),
        ] {
            assert!(!book.heard("s22", "S22", &bad, 1), "{bad}");
        }
        for id in ["", "pc", "../s22", ".s22", &"a".repeat(65)] {
            assert!(!book.heard(id, "S22", &phone(5, 9, true), 1), "{id}");
        }
        assert!(!d.0.exists());
        // What a later app adds is not passed on.
        assert!(book.heard("s22", "S22", &with(|v| v["routines"][0]["title"] = json!("x")), 1));
        assert!(!file(&d, "s22").to_string().contains("title"));
    }

    #[test]
    fn a_refusal_says_which() {
        let code = |v: Value| answer(&v).map_err(|(code, _)| code);
        let mut fine = phone(5, 9, true);
        fine["ok"] = json!(true);
        assert_eq!(code(fine), Ok(()));
        assert_eq!(code(json!({ "ok": true })), Err("failed"));
        for (said, is) in [
            ("unknown_routine", "unknown_routine"),
            ("not_ours", "not_ours"),
            ("unavailable", "unavailable"),
            ("unknown_type", "old_app"),
            ("anything", "failed"),
        ] {
            assert_eq!(code(json!({ "ok": false, "error": said })), Err(is));
        }
    }
}
