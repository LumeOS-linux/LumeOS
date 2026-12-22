//! What the Settings ask of the running service, on `$XDG_RUNTIME_DIR/lume-sidecar/control.sock`
//! (0600): a line of JSON in, a line out.
//!
//! - `{"op":"status"}`: who is known, and which networks are listened on or left out, and why.
//! - `{"op":"forget","device_id":"…","addr":null}`: answers once all that device has here ended.
//! - `{"op":"allow_new"}`: asks about new devices for two minutes.
//!
//! The service holds `lock` in the same folder while it runs. Who finds it free knows there is no
//! session to end, and may change the list of known devices itself; who finds it held has to be
//! told by the service that it is done.

use std::net::IpAddr;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::watch;
use tracing::{debug, warn};

use crate::door::{self, Door};
use crate::nets::Nets;

const MAX_LINE: u64 = 4096;
/// Longer than the service gives a session to end.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Request {
    Status,
    Forget {
        device_id: String,
        #[serde(default)]
        addr: Option<IpAddr>,
    },
    AllowNew,
}

/// `$XDG_RUNTIME_DIR/lume-sidecar`, made for this user alone.
pub fn dir() -> std::io::Result<PathBuf> {
    let dir = crate::presence::sessions_path()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .ok_or_else(|| std::io::Error::other("no XDG_RUNTIME_DIR"))?;
    std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&dir)?;
    Ok(dir)
}

/// Held for as long as the service runs.
pub struct Lock(#[allow(dead_code)] std::fs::File);

/// The lock of the service, `None` while another process has it.
pub fn lock(dir: &Path) -> std::io::Result<Option<Lock>> {
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(dir.join("lock"))?;
    match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(Some(Lock(file))),
        Err(rustix::io::Errno::WOULDBLOCK) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Answers the Settings until the service ends. Only with the [`lock`]: a socket already there is
/// of a service that ended.
pub fn serve(dir: &Path, door: Door, nets: Option<watch::Receiver<Nets>>) -> std::io::Result<()> {
    let path = dir.join("control.sock");
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((sock, _)) => {
                    let (door, nets) = (door.clone(), nets.clone());
                    tokio::spawn(async move {
                        if let Err(e) = answer(sock, &door, nets.as_ref()).await {
                            debug!(error = %e, "a request of the Settings was not answered");
                        }
                    });
                }
                Err(e) => {
                    warn!(error = %e, "accept failed on the control socket");
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            }
        }
    });
    Ok(())
}

async fn answer(sock: UnixStream, door: &Door, nets: Option<&watch::Receiver<Nets>>) -> std::io::Result<()> {
    let (r, mut w) = sock.into_split();
    let mut line = String::new();
    BufReader::new(r.take(MAX_LINE)).read_line(&mut line).await?;
    let reply = match serde_json::from_str(&line) {
        Ok(Request::Status) => status(true, &door.known(), nets.map(|n| n.borrow().clone())),
        Ok(Request::Forget { device_id, addr }) => match door.forget(&device_id, addr).await {
            Ok(n) => json!({ "ok": true, "forgotten": n }),
            Err(e) => json!({ "ok": false, "error": e }),
        },
        Ok(Request::AllowNew) => {
            door.allow_new();
            json!({ "ok": true })
        }
        Err(_) => json!({ "ok": false, "error": "unknown request" }),
    };
    w.write_all(format!("{reply}\n").as_bytes()).await
}

fn status(running: bool, known: &[door::Known], nets: Option<Nets>) -> Value {
    json!({ "ok": true, "running": running, "known": known, "networks": nets })
}

/// Asks the running service, or does it here when there is none. `Err` says what did not happen:
/// for a [`Request::Forget`], that the device may still be in.
pub async fn ask(dir: &Path, known: &Path, request: Request) -> Result<Value, String> {
    if let Some(_alone) = lock(dir).map_err(|e| e.to_string())? {
        return match request {
            Request::Status => Ok(status(false, &door::known_in(known), None)),
            Request::Forget { device_id, addr } => door::forget_in(known, &device_id, addr)
                .map(|n| json!({ "ok": true, "forgotten": n }))
                .map_err(|e| format!("the list could not be written: {e}")),
            Request::AllowNew => Err("the Sidecar is not running".into()),
        };
    }
    let asked = async {
        let mut sock = UnixStream::connect(dir.join("control.sock")).await?;
        sock.write_all((serde_json::to_string(&request)? + "\n").as_bytes()).await?;
        let mut line = String::new();
        BufReader::new(sock).read_line(&mut line).await?;
        Ok::<Value, std::io::Error>(serde_json::from_str(&line)?)
    };
    let reply = tokio::time::timeout(ANSWER_LIMIT, asked)
        .await
        .map_err(|_| "the Sidecar is running and did not answer".to_string())?
        .map_err(|e| format!("the Sidecar is running and could not be asked: {e}"))?;
    if reply["ok"] == true {
        Ok(reply)
    } else {
        Err(reply["error"].as_str().unwrap_or("the Sidecar refused").to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::door::{Answer, Caller};
    use crate::nets::Way;
    use std::sync::Arc;

    fn bench(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-f92-control-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn forget() -> Request {
        Request::Forget { device_id: "tab".into(), addr: None }
    }

    #[tokio::test]
    async fn the_running_service_ends_the_session_and_says_so() {
        let d = bench("runs");
        let list = d.join("sidecar-known.json");
        let held = lock(&d).unwrap().unwrap();
        let door = Door::new(Some(list.clone()), Arc::new(|_| Box::pin(async { Answer::Allow })));
        serve(&d, door.clone(), None).unwrap();
        assert_eq!(std::fs::metadata(d.join("control.sock")).unwrap().permissions().mode() & 0o777, 0o600);
        let tab = Caller { device_id: "tab".into(), addr: "192.168.0.20".parse().unwrap(), way: Way::Wifi };
        let _ = door.enter(tab.clone(), "Tab").await;
        door.enter(tab.clone(), "Tab").await.unwrap();
        let on = door.connected(&tab);
        let session = tokio::spawn(async move { on.ended().await });

        assert_eq!(ask(&d, &list, Request::Status).await.unwrap()["known"][0]["device_id"], "tab");
        assert_eq!(ask(&d, &list, forget()).await.unwrap()["forgotten"], 1);
        session.await.unwrap();
        assert!(door.known().is_empty());
        ask(&d, &list, Request::AllowNew).await.unwrap();
        drop(held);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[tokio::test]
    async fn stopped_only_the_list_changes_and_alive_but_mute_is_not_done() {
        let d = bench("stopped");
        let list = d.join("sidecar-known.json");
        std::fs::write(
            &list,
            r#"{"v":1,"devices":[{"device_id":"tab","name":"Tab","addr":"192.168.0.20","way":"wifi","last_seen":99999999999}]}"#,
        )
        .unwrap();
        // Alive: it holds the lock, and nobody answers on its socket.
        let held = lock(&d).unwrap().unwrap();
        assert!(ask(&d, &list, forget()).await.unwrap_err().contains("is running"));
        assert_eq!(door::known_in(&list).len(), 1);
        drop(held);
        assert!(ask(&d, &list, Request::AllowNew).await.is_err());
        assert_eq!(ask(&d, &list, forget()).await.unwrap()["forgotten"], 1);
        assert!(door::known_in(&list).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }
}
