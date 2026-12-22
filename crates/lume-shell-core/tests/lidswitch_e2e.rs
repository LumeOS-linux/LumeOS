// SPDX-License-Identifier: GPL-3.0-or-later
//! The lid policy end to end, against fakes only: UPower on a private
//! dbus-daemon (as the system bus), Hyprland's two sockets listeners of the
//! test's own (`j/monitors all` served from a file, socket2 events written
//! by hand), `hyprctl` a script on PATH that records every `eval`, HOME and
//! XDG_RUNTIME_DIR temporary. Skipped where there is
//! no dbus-daemon. Its own test binary: it sets the process environment.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use lume_shell_core::lidswitch;
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex;

struct FakeUpower {
    closed: bool,
}

#[zbus::interface(name = "org.freedesktop.UPower")]
impl FakeUpower {
    #[zbus(property)]
    fn lid_is_closed(&self) -> bool {
        self.closed
    }
    #[zbus(property)]
    fn lid_is_present(&self) -> bool {
        true
    }
}

struct Bus(std::process::Child);

impl Drop for Bus {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn private_bus() -> Option<(Bus, String)> {
    use std::io::BufRead;
    let mut child = std::process::Command::new("dbus-daemon")
        .args(["--session", "--nofork", "--print-address"])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
    Some((Bus(child), line.trim().to_string()))
}

fn monitors_json(edp_disabled: bool) -> String {
    let (w, h) = if edp_disabled { (0, 0) } else { (1920, 1200) };
    format!(
        r#"[{{"id":0,"name":"eDP-1","description":"Panel","make":"L","model":"P","serial":"","width":{w},"height":{h},
        "refreshRate":60.0,"x":0,"y":0,"scale":1.0,"transform":0,"focused":false,"disabled":{edp_disabled},"mirrorOf":"none",
        "availableModes":["1920x1200@60.00Hz"]}},
        {{"id":1,"name":"HDMI-A-1","description":"Samsung","make":"S","model":"U","serial":"","width":3840,"height":2160,
        "refreshRate":60.0,"x":1920,"y":0,"scale":1.5,"transform":0,"focused":true,"disabled":false,"mirrorOf":"none",
        "availableModes":["3840x2160@60.00Hz"]}}]"#
    )
}

fn lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path).unwrap_or_default().lines().map(str::to_string).collect()
}

/// Waits up to 5 s for `ok`.
async fn until(what: &str, mut ok: impl FnMut() -> bool) {
    for _ in 0..100 {
        if ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for: {what}");
}

#[tokio::test]
async fn lid_closes_and_opens_with_an_external_lit() {
    let Some((_bus, addr)) = private_bus() else { return };
    let t: PathBuf = std::env::temp_dir().join(format!("lume-lid-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&t);
    for d in ["home/.config/lumeos", "run/hypr/sig", "bin"] {
        std::fs::create_dir_all(t.join(d)).unwrap();
    }
    let lock_log = t.join("lock.log");
    let eval_log = t.join("eval.log");
    let mons = t.join("monitors.json");
    std::fs::write(
        t.join("home/.config/lumeos/settings.json"),
        serde_json::json!({
            "turn_off_internal_on_lid": true,
            "lock_on_lid_close": true,
            "lock_cmd": ["sh", "-c", format!("echo locked >> {}", lock_log.display())],
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(&mons, monitors_json(false)).unwrap();
    let hyprctl = t.join("bin/hyprctl");
    std::fs::write(
        &hyprctl,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n eval) printf '%s\\n' \"$2\" | tr '\\n' ' ' >> {}; echo >> {} ;;\nesac\n",
            eval_log.display(),
            eval_log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&hyprctl, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();

    // SAFETY: this test binary has this one test; nothing else reads the
    // environment concurrently yet.
    unsafe {
        std::env::set_var("HOME", t.join("home"));
        std::env::set_var("XDG_RUNTIME_DIR", t.join("run"));
        std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", "sig");
        std::env::set_var("DBUS_SYSTEM_BUS_ADDRESS", &addr);
        // Of the session of whoever runs it, nothing: its lume-comp comes before the fake Hyprland,
        // and closing the lid here would turn its panel off.
        std::env::set_var("DBUS_SESSION_BUS_ADDRESS", &addr);
        std::env::remove_var("LUME_COMP_SOCK");
        std::env::remove_var("WAYLAND_DISPLAY");
        std::env::set_var("PATH", format!("{}:{}", t.join("bin").display(), std::env::var("PATH").unwrap_or_default()));
    }

    let socket2 = tokio::net::UnixListener::bind(t.join("run/hypr/sig/.socket2.sock")).unwrap();
    // Hyprland's request socket: `j/monitors all` answered from the file.
    let requests = tokio::net::UnixListener::bind(t.join("run/hypr/sig/.socket.sock")).unwrap();
    let served = mons.clone();
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        while let Ok((mut s, _)) = requests.accept().await {
            let mut buf = [0u8; 256];
            let n = s.read(&mut buf).await.unwrap_or(0);
            if buf[..n].starts_with(b"j/monitors") {
                let _ = s.write_all(std::fs::read(&served).unwrap_or_default().as_slice()).await;
            }
        }
    });
    let upower = zbus::connection::Builder::address(addr.as_str())
        .unwrap()
        .name("org.freedesktop.UPower")
        .unwrap()
        .serve_at("/org/freedesktop/UPower", FakeUpower { closed: false })
        .unwrap()
        .build()
        .await
        .unwrap();
    let iface = upower.object_server().interface::<_, FakeUpower>("/org/freedesktop/UPower").await.unwrap();
    let set_lid = async |closed: bool| {
        iface.get_mut().await.closed = closed;
        iface.get().await.lid_is_closed_changed(iface.signal_emitter()).await.unwrap();
    };

    let mut rx = lidswitch::spawn();
    let (hypr, _) = socket2.accept().await.unwrap();
    let hypr = Arc::new(Mutex::new(hypr));

    // Read, open, an external lit: nothing to do.
    until("lid read", || rx.borrow_and_update().closed == Some(false)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(lines(&eval_log).is_empty(), "nothing applied with the lid open");
    assert!(lines(&lock_log).is_empty(), "the first read never locks");

    // Close: locks, and only the panel goes off.
    set_lid(true).await;
    until("closed seen", || rx.borrow_and_update().closed == Some(true)).await;
    until("panel off", || lines(&eval_log).len() == 1).await;
    let off = &lines(&eval_log)[0];
    assert!(off.contains("eDP-1") && !off.contains("HDMI-A-1"), "only the panel: {off}");
    until("locked", || lines(&lock_log) == ["locked"]).await;
    until("state", || rx.borrow_and_update().internal_off).await;
    let memory = std::fs::read_to_string(t.join("run/lumeos/lidswitch.json")).unwrap();
    assert!(memory.contains(r#""off_by_us":true"#), "{memory}");

    // Hyprland reports the panel gone: nothing more happens.
    std::fs::write(&mons, monitors_json(true)).unwrap();
    hypr.lock().await.write_all(b"monitorremoved>>eDP-1\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(lines(&eval_log).len(), 1, "idempotent once off");

    // Open: the panel comes back, no second lock.
    set_lid(false).await;
    until("panel on", || lines(&eval_log).len() == 2).await;
    assert!(lines(&eval_log)[1].contains("eDP-1"));
    assert_eq!(lines(&lock_log), ["locked"]);
    until("state", || !rx.borrow_and_update().internal_off).await;

    // The user turns the panel off by hand (Settings > Displays), then the
    // policy stands by: the flag is taken, and opening does not undo it.
    std::fs::write(&mons, monitors_json(true)).unwrap();
    lidswitch::request_override();
    until("flag taken", || !lidswitch::override_flag().exists()).await;
    hypr.lock().await.write_all(b"monitorremoved>>eDP-1\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(lines(&eval_log).len(), 2, "the user's dark panel stays dark");

    drop(rx);
    let _ = std::fs::remove_dir_all(&t);
}
