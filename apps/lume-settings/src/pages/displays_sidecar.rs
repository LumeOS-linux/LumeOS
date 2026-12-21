//! How each device comes in as a Sidecar display: by cable, by Wi-Fi or
//! whichever answers (lume-sidecar's `transport`, F62).
//!
//! The choice lives in `$XDG_CONFIG_HOME/lume-connect/sidecar.json` (else
//! `~/.config/lume-connect/sidecar.json`), keyed by the pairing's device id:
//! `"transport": {"<device_id>": {"transport": "auto"|"usb"|"wifi",
//! "changed_at_ms": …}}`. The newer of the PC's and the device's choice wins,
//! so a choice made here is stamped with now. That file's existence is the
//! Sidecar opt-in: it is never created here, and every other key in it is
//! kept (lume-sidecar reads and rewrites the whole object too).

use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The way in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transport {
    /// Whichever answers (what holds without a choice).
    Auto,
    /// The cable only (adb reverse).
    Usb,
    /// Wi-Fi only.
    Wifi,
}

impl Transport {
    fn key(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Usb => "usb",
            Self::Wifi => "wifi",
        }
    }

    fn of(key: &str) -> Option<Self> {
        match key {
            "auto" => Some(Self::Auto),
            "usb" => Some(Self::Usb),
            "wifi" => Some(Self::Wifi),
            _ => None,
        }
    }
}

/// `sidecar.json`, where lume-sidecar looks for it.
pub fn path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".config"))
        })?;
    Some(base.join("lume-connect").join("sidecar.json"))
}

/// The choices in `raw`, by device id (`None`: not a JSON object, so the
/// file is not ours to write).
pub fn choices(raw: &str) -> Option<HashMap<String, Transport>> {
    let v: serde_json::Value = if raw.trim().is_empty() {
        serde_json::Value::Object(serde_json::Map::new())
    } else {
        serde_json::from_str(raw).ok()?
    };
    let obj = v.as_object()?;
    Some(
        obj.get("transport")
            .and_then(|t| t.as_object())
            .into_iter()
            .flatten()
            .filter_map(|(id, c)| Some((id.clone(), Transport::of(c.get("transport")?.as_str()?)?)))
            .collect(),
    )
}

/// `raw` with `id`'s choice set to `t` at `now_ms`, every other key kept;
/// `None` when it is not a JSON object (then left alone). Empty counts as `{}`.
pub fn with_choice(raw: &str, id: &str, t: Transport, now_ms: u64) -> Option<String> {
    let mut obj = if raw.trim().is_empty() {
        serde_json::Map::new()
    } else {
        match serde_json::from_str::<serde_json::Value>(raw).ok()? {
            serde_json::Value::Object(m) => m,
            _ => return None,
        }
    };
    let all = obj
        .entry("transport")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()));
    if !all.is_object() {
        *all = serde_json::Value::Object(serde_json::Map::new());
    }
    all.as_object_mut()?.insert(
        id.to_string(),
        serde_json::json!({ "transport": t.key(), "changed_at_ms": now_ms }),
    );
    serde_json::to_string_pretty(&serde_json::Value::Object(obj))
        .ok()
        .map(|s| s + "\n")
}

/// The choices now: `None` when there is no `sidecar.json` (Sidecar off) or
/// it is not an object.
pub fn read() -> Option<HashMap<String, Transport>> {
    read_at(&path()?)
}

fn read_at(path: &Path) -> Option<HashMap<String, Transport>> {
    choices(&std::fs::read_to_string(path).ok()?)
}

/// Why a choice was not written.
#[derive(Debug, PartialEq, Eq)]
pub enum NotWritten {
    /// No `sidecar.json`: the Sidecar is off, and the file is never made here.
    Off,
    /// The file is not a JSON object: left as it is.
    NotAnObject,
}

/// Writes `id`'s choice into the existing `sidecar.json`: a sibling written
/// whole with the file's own mode, then renamed over it, only if the file is
/// still the one read (lume-sidecar may have replaced it meanwhile).
pub fn write(id: &str, t: Transport) -> std::io::Result<Result<(), NotWritten>> {
    let Some(path) = path() else {
        return Ok(Err(NotWritten::Off));
    };
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64);
    write_at(&path, id, t, now)
}

fn write_at(
    path: &Path,
    id: &str,
    t: Transport,
    now_ms: u64,
) -> std::io::Result<Result<(), NotWritten>> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Err(NotWritten::Off)),
        Err(e) => return Err(e),
    };
    let old = std::fs::read_to_string(path)?;
    let Some(new) = with_choice(&old, id, t, now_ms) else {
        return Ok(Err(NotWritten::NotAnObject));
    };
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    let tmp = path.with_extension(format!("json.{}.{nanos}.tmp", std::process::id()));
    let mode = meta.permissions().mode() & 0o777;
    let written = (|| {
        let mut out = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp)?;
        out.set_permissions(std::fs::Permissions::from_mode(mode))?;
        out.write_all(new.as_bytes())?;
        out.sync_all()
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let same =
        std::fs::metadata(path).is_ok_and(|now| now.ino() == meta.ino() && now.dev() == meta.dev());
    if !same {
        // Gone (Sidecar turned off) or replaced: not made again, not overwritten.
        let _ = std::fs::remove_file(&tmp);
        return Ok(Err(NotWritten::Off));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(Ok(()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-f66-sidecar-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_choice_is_set_and_every_other_key_kept() {
        let old = r#"{"width":2560,"height":1600,"scale":2.0,"transport":{"s22":{"transport":"wifi","changed_at_ms":5}}}"#;
        let new = with_choice(old, "tab", Transport::Usb, 42).unwrap();
        let v: serde_json::Value = serde_json::from_str(&new).unwrap();
        assert_eq!(v["width"], 2560);
        assert_eq!(v["scale"], 2.0);
        assert_eq!(
            v["transport"]["tab"],
            serde_json::json!({"transport": "usb", "changed_at_ms": 42})
        );
        assert_eq!(v["transport"]["s22"]["transport"], "wifi");
        let read = choices(&new).unwrap();
        assert_eq!(read.get("tab"), Some(&Transport::Usb));
        assert_eq!(read.get("s22"), Some(&Transport::Wifi));
        assert_eq!(read.len(), 2);
    }

    #[test]
    fn what_is_not_an_object_is_left_alone() {
        assert_eq!(with_choice("[1]", "tab", Transport::Auto, 1), None);
        assert_eq!(with_choice("{broken", "tab", Transport::Auto, 1), None);
        assert_eq!(choices("[1]"), None);
        assert_eq!(choices("").unwrap().len(), 0);
        // An unknown way or a broken entry is skipped, not an error.
        let raw =
            r#"{"transport":{"tab":{"transport":"pigeon"},"s22":7,"px":{"transport":"auto"}}}"#;
        assert_eq!(
            choices(raw).unwrap(),
            HashMap::from([("px".to_string(), Transport::Auto)])
        );
        // `transport` that is not an object is replaced.
        let new = with_choice(r#"{"transport":3,"width":1}"#, "tab", Transport::Wifi, 9).unwrap();
        assert_eq!(choices(&new).unwrap().get("tab"), Some(&Transport::Wifi));
    }

    /// No file: the Sidecar is off, and writing a choice never turns it on.
    #[test]
    fn the_file_is_never_made_here() {
        let d = dir("off");
        let p = d.join("sidecar.json");
        assert_eq!(
            write_at(&p, "tab", Transport::Usb, 1).unwrap(),
            Err(NotWritten::Off)
        );
        assert!(!p.exists());
        assert_eq!(read_at(&p), None);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn written_over_the_file_with_its_mode_and_its_keys() {
        let d = dir("on");
        let p = d.join("sidecar.json");
        std::fs::write(&p, r#"{"width":1280,"height":800}"#).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(write_at(&p, "tab", Transport::Wifi, 7).unwrap(), Ok(()));
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap()).unwrap();
        assert_eq!(v["width"], 1280);
        assert_eq!(v["transport"]["tab"]["changed_at_ms"], 7);
        assert_eq!(
            std::fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(read_at(&p).unwrap().get("tab"), Some(&Transport::Wifi));
        // Nothing left beside it.
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        std::fs::write(&p, "[]").unwrap();
        assert_eq!(
            write_at(&p, "tab", Transport::Usb, 8).unwrap(),
            Err(NotWritten::NotAnObject)
        );
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "[]");
        let _ = std::fs::remove_dir_all(&d);
    }
}
