//! Which paired device (its `device_id` in Lume Connect) a configured one (its `adb` serial) is.
//! Without it a device seen only on the cable has no way to come in without it. Never guessed
//! by name: over the cable the app is asked who it is ([`ask_app`]); without it, each paired
//! device online is asked, through `lumed`, for its serial ([`ask_paired`]).
//!
//! What was learnt is kept beside the configuration, in `universal-peers.json`: Settings
//! writes the configuration itself, and has it in memory while it is open.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use crate::adb;

const RECEIVER: &str = "com.lume.connect/.service.IdentityReceiver";
const WAIT: Duration = Duration::from_secs(12);

/// serial → pairing id.
pub type Known = BTreeMap<String, String>;

pub fn path_beside(config: &Path) -> PathBuf {
    config.with_file_name("universal-peers.json")
}

pub fn load(path: &Path) -> Known {
    std::fs::read(path)
        .ok()
        .and_then(|raw| serde_json::from_slice(&raw).ok())
        .unwrap_or_default()
}

pub fn save(path: &Path, known: &Known) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(known).map_err(std::io::Error::other)?)?;
    std::fs::rename(tmp, path)
}

/// `am broadcast` prints `Broadcast completed: result=0, data="phone"`.
fn parse_identity(out: &str) -> Option<String> {
    let at = out.find("Broadcast completed:")?;
    let data = out[at..].split_once("data=\"")?.1;
    let id = &data[..data.find('"')?];
    (!id.is_empty() && id.len() <= 128).then(|| id.to_string())
}

/// The pairing id of the Lume app on the device on the cable; `None` without the app (or with
/// one from before it could say).
pub async fn ask_app(serial: &str) -> Option<String> {
    let mut cmd = tokio::process::Command::new(adb::adb());
    cmd.args(["-s", serial, "shell", "am", "broadcast", "-n", RECEIVER])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    let out = tokio::time::timeout(WAIT, cmd.output()).await.ok()?.ok()?;
    parse_identity(&String::from_utf8_lossy(&out.stdout))
}

async fn request(lumed: &Path, req: &Value) -> Option<Value> {
    let asked = async {
        let mut s = tokio::net::UnixStream::connect(lumed).await.ok()?;
        s.write_all((req.to_string() + "\n").as_bytes()).await.ok()?;
        let mut line = String::new();
        BufReader::new(&mut s).read_line(&mut line).await.ok()?;
        serde_json::from_str::<Value>(&line).ok()
    };
    tokio::time::timeout(WAIT, asked).await.ok()?
}

/// Every paired Android device online that runs commands (it has Shizuku) and is not in `taken`,
/// asked for its serial: serial → pairing id.
pub async fn ask_paired(lumed: &Path, taken: &BTreeSet<String>) -> Known {
    let mut found = Known::new();
    let Some(list) = request(lumed, &json!({ "cmd": "devices" })).await else {
        return found;
    };
    for id in online_android(&list) {
        if taken.contains(&id) {
            continue;
        }
        let req = json!({ "cmd": "exec", "device": id, "command": "getprop ro.serialno", "timeout_ms": 5000 });
        if let Some(serial) = request(lumed, &req).await.as_ref().and_then(serial_of) {
            found.insert(serial, id);
        }
    }
    found
}

fn online_android(answer: &Value) -> Vec<String> {
    let data = &answer["data"];
    let list = data.as_array().or_else(|| data["online"].as_array()).or_else(|| data["devices"].as_array());
    list.into_iter()
        .flatten()
        .filter(|d| d["role"] == "android")
        .filter(|d| d["capabilities"].as_array().is_some_and(|c| c.iter().any(|c| c == "shell")))
        .filter_map(|d| d["device_id"].as_str().map(str::to_string))
        .collect()
}

fn serial_of(answer: &Value) -> Option<String> {
    let d = &answer["data"];
    let s = d["stdout"].as_str()?.trim();
    (d["ok"] == true && !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_graphic())).then(|| s.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_app_says_who_it_is() {
        let out = "Broadcasting: Intent { flg=0x400000 cmp=com.lume.connect/.service.IdentityReceiver }\nBroadcast completed: result=0, data=\"s22\"\n";
        assert_eq!(parse_identity(out).as_deref(), Some("s22"));
        // An app without it, or not there.
        assert_eq!(parse_identity("Broadcast completed: result=0\n"), None);
        assert_eq!(parse_identity("Broadcast completed: result=0, data=\"\"\n"), None);
        assert_eq!(parse_identity("Error: x data=\"s22\""), None);
    }

    #[test]
    fn answers_of_lumed_are_read() {
        let list = json!({"ok": true, "data": [
            {"device_id": "s22", "role": "android", "capabilities": ["shell"]},
            {"device_id": "old", "role": "android", "capabilities": []},
            {"device_id": "gr08", "role": "desktop", "capabilities": ["shell"]}]});
        assert_eq!(online_android(&list), ["s22"]);
        assert_eq!(serial_of(&json!({"ok": true, "data": {"ok": true, "stdout": "RXCT\n"}})).as_deref(), Some("RXCT"));
        assert_eq!(serial_of(&json!({"ok": true, "data": {"ok": false, "stdout": "ERROR: x"}})), None);
        assert_eq!(serial_of(&json!({"ok": true, "data": {"ok": true, "stdout": "two words"}})), None);
        assert_eq!(serial_of(&json!({"ok": false})), None);
    }

    #[test]
    fn what_was_learnt_is_kept() {
        let p = std::env::temp_dir().join(format!("lume-peers-{}.json", std::process::id()));
        assert!(load(&p).is_empty());
        let k = Known::from([("RXCT".to_string(), "s22".to_string())]);
        save(&p, &k).unwrap();
        assert_eq!(load(&p), k);
        let _ = std::fs::remove_file(&p);
    }
}
