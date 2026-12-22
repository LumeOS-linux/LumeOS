//! The real `lume-sidecar`: a device with the token that nobody let in changes nothing here.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const TOKEN: &str = "a-token-only-of-this-test";
/// As the Settings write it.
const SIDECAR_JSON: &str = r#"{"width":2560,"height":1600}"#;

struct Host {
    child: Child,
    dir: PathBuf,
    port: u16,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn host(tag: &str, lang: &str) -> Host {
    let dir = std::env::temp_dir().join(format!("lume-f92-host-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for d in ["config/lume-connect", "run", "bin"] {
        std::fs::create_dir_all(dir.join(d)).unwrap();
    }
    std::fs::write(dir.join("config/lume-connect/sidecar.json"), SIDECAR_JSON).unwrap();
    // A tablet on the cable, and nothing that shows a notification.
    for (name, says) in [
        ("adb", "echo 'List of devices attached'; echo 'R5CT device usb:1-2 product:x'"),
        ("notify-send", "echo \"$@\" >> \"$HOME/notified\""),
    ] {
        let p = dir.join("bin").join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{says}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    let child = Command::new(env!("CARGO_BIN_EXE_lume-sidecar"))
        .arg("serve")
        .env_clear()
        .env("PATH", format!("{}:/usr/bin:/bin", dir.join("bin").display()))
        .env("HOME", &dir)
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .env("XDG_RUNTIME_DIR", dir.join("run"))
        .env("LUME_TOKEN", TOKEN)
        .env("LUME_SIDECAR_BIND", format!("127.0.0.1:{port}"))
        .env("LANG", lang)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let h = Host { child, dir, port };
    let until = Instant::now() + Duration::from_secs(20);
    while TcpStream::connect(("127.0.0.1", port)).is_err() {
        assert!(Instant::now() < until, "lume-sidecar did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    h
}

impl Host {
    /// The screen dialled by a device that has the token and asks for «cable only»: the refusal.
    fn dial(&self) -> String {
        use lume_sidecar::auth::{MAC_PLACEHOLDER, client_mac, hello_digest};
        use lume_sidecar::protocol::{FrameType, read_frame, write_frame};
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let mut c = TcpStream::connect(("127.0.0.1", self.port)).unwrap();
        c.write_all(b"LMSC\x03").unwrap();
        c.read_exact(&mut [0u8; 5]).unwrap();
        c.set_nonblocking(true).unwrap();
        rt.block_on(async {
            let mut c = tokio::net::TcpStream::from_std(c).unwrap();
            let ch: serde_json::Value =
                serde_json::from_slice(&read_frame(&mut c).await.unwrap().payload).unwrap();
            let sn = ch["nonce"].as_str().unwrap();
            let cn = "ab".repeat(sn.len() / 2);
            let hello = serde_json::json!({
                "device_id": "stranger", "device_name": "Tab", "width": 1280, "height": 800,
                "transport": {"transport": "usb", "changed_at_ms": 99},
                "auth": { "nonce": cn, "mac": MAC_PLACEHOLDER },
            })
            .to_string();
            let mac = client_mac(TOKEN, sn, &cn, "video", &hello_digest(hello.as_bytes()));
            let hello = hello.replace(MAC_PLACEHOLDER, &mac);
            write_frame(&mut c, FrameType::ClientHello, 0, hello.as_bytes()).await.unwrap();
            read_frame(&mut c).await.unwrap();
            let keys = lume_sidecar::crypt::derive(TOKEN, sn, &cn, "video", hello.as_bytes());
            let mut r = lume_sidecar::crypt::SealedReader::new(c, &keys.server);
            let answer: serde_json::Value =
                serde_json::from_slice(&r.read_frame().await.unwrap().payload).unwrap();
            assert_eq!(answer["ok"], false);
            answer["error"].as_str().unwrap().to_string()
        })
    }

    fn sidecar_json(&self) -> String {
        std::fs::read_to_string(self.dir.join("config/lume-connect/sidecar.json")).unwrap()
    }
}

#[test]
fn a_device_nobody_let_in_changes_nothing() {
    let h = host("nothing", "en_US.UTF-8");
    let why = h.dial();
    assert_eq!(h.sidecar_json(), SIDECAR_JSON, "its choice of cable was kept");
    assert_eq!(why, "This computer can't ask yet: update LumeOS.");
    assert!(!h.dir.join("config/lume-connect/sidecar-known.json").exists());
}

#[test]
fn both_sides_are_told_in_the_language_of_the_desktop() {
    let h = host("told", "pt_BR.UTF-8");
    let why = "Este computador ainda não sabe perguntar: atualize o LumeOS.";
    assert_eq!(h.dial(), why);
    assert_eq!(h.dial(), why);
    std::thread::sleep(Duration::from_millis(500));
    let notified = std::fs::read_to_string(h.dir.join("notified")).unwrap();
    assert_eq!(notified.matches(why).count(), 1, "once, not at every try: {notified}");
}
