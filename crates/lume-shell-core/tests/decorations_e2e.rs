// SPDX-License-Identifier: GPL-3.0-or-later
//! lume:decorations-opaque (Super+W) end to end, against fakes only:
//! Hyprland's two sockets are the test's own (every request recorded,
//! `getoption decoration:active_opacity` answered 0.8, `configreloaded`
//! written by hand), HOME and XDG_RUNTIME_DIR temporary. Its own test
//! binary: it sets the process environment.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lume_shell_core::decorations;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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

/// What `active_opacity` the eval carried, if any.
fn active(eval: &str) -> Option<String> {
    let at = eval.find("active_opacity")?;
    let rest = eval[at..].split_once('=')?.1.trim_start();
    Some(rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect())
}

#[tokio::test]
async fn super_w_toggles_gives_back_and_survives_reloads() {
    let t: PathBuf = std::env::temp_dir().join(format!("lume-deco-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&t);
    for d in ["home/.config/lumeos", "run/hypr/sig"] {
        std::fs::create_dir_all(t.join(d)).unwrap();
    }
    let settings = t.join("home/.config/lumeos/settings.json");
    std::fs::write(&settings, r#"{"hypr_decorations":{"rounding":15}}"#).unwrap();
    // A bar restarted inside the same Hyprland: the mode was on.
    let mirror = t.join("run/lumeos-opaque-sig.json");
    std::fs::write(&mirror, r#"{"active":true,"restore":0.8}"#).unwrap();
    // SAFETY: this test binary has this one test; nothing else reads the
    // environment concurrently yet.
    unsafe {
        std::env::set_var("HOME", t.join("home"));
        std::env::set_var("XDG_CONFIG_HOME", t.join("home/.config"));
        std::env::set_var("XDG_RUNTIME_DIR", t.join("run"));
        std::env::set_var("HYPRLAND_INSTANCE_SIGNATURE", "sig");
        // Ensure a running lume-comp session in the environment cannot hijack
        // compositor detection away from the fake Hyprland sockets above.
        std::env::remove_var("LUME_COMP_SOCK");
    }

    let socket2 = tokio::net::UnixListener::bind(t.join("run/hypr/sig/.socket2.sock")).unwrap();
    let requests = tokio::net::UnixListener::bind(t.join("run/hypr/sig/.socket.sock")).unwrap();
    let evals: Arc<Mutex<Vec<String>>> = Arc::default();
    let log = evals.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = requests.accept().await {
            let mut buf = vec![0u8; 65536];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            let answer = if req.contains("getoption decoration:active_opacity") {
                r#"{"option": "decoration:active_opacity", "float": 0.800000, "set": true }"#
            } else {
                "ok"
            };
            // `apply_blur` sends its own independent `eval` (e.g. `shell-only-blur`
            // when `BLUR_LOCKED_OFF` is enabled) right after `apply`. Record only
            // decoration `eval`s here so `count()` and `last()` track `apply`
            // deterministically regardless of scheduler timing.
            if req.starts_with("eval") && !req.contains("shell-only-blur") {
                log.lock().unwrap().push(req);
            }
            let _ = s.write_all(answer.as_bytes()).await;
        }
    });
    let count = || evals.lock().unwrap().len();
    let last = || evals.lock().unwrap().last().cloned().unwrap_or_default();
    let mode = || std::fs::read_to_string(&mirror).unwrap_or_default();

    let mut rx = decorations::spawn();
    let (mut hypr, _) = socket2.accept().await.unwrap();

    // Resumed: the stored values, the focused window opaque.
    until("first apply", || count() == 1).await;
    assert!(last().contains("rounding"), "{}", last());
    assert_eq!(active(&last()).as_deref(), Some("1.000"), "{}", last());
    until("state", || rx.borrow_and_update().opaque).await;

    // Super+W: what was in effect comes back; the mirror says so.
    decorations::toggle_opaque();
    until("left", || count() == 2).await;
    assert_eq!(active(&last()).as_deref(), Some("0.800"), "{}", last());
    until("mirror off", || mode().contains(r#""active":false"#)).await;
    until("state", || !rx.borrow_and_update().opaque).await;

    // A reload with the mode off: the stored values, decorations.lua's opacity.
    hypr.write_all(b"configreloaded>>\n").await.unwrap();
    until("reapplied", || count() == 3).await;
    assert_eq!(active(&last()), None, "{}", last());

    // Super+W again: 1.0, the effective 0.8 kept to give back.
    decorations::toggle_opaque();
    until("opaque", || count() == 4).await;
    assert_eq!(active(&last()).as_deref(), Some("1.000"), "{}", last());
    until("mirror on", || mode().contains(r#""active":true"#) && mode().contains("0.8")).await;

    // A reload with the mode on: still opaque.
    hypr.write_all(b"configreloaded>>\n").await.unwrap();
    until("reapplied", || count() == 5).await;
    assert_eq!(active(&last()).as_deref(), Some("1.000"), "{}", last());

    // The slider moved (here or in Settings): it wins over the mode.
    std::fs::write(&settings, r#"{"hypr_decorations":{"rounding":15,"activeOpacity":0.7}}"#).unwrap();
    until("slider", || active(&last()).as_deref() == Some("0.700")).await;
    until("mirror off", || mode().contains(r#""active":false"#)).await;
    until("state", || !rx.borrow_and_update().opaque).await;

    drop(rx);
    let _ = std::fs::remove_dir_all(&t);
}
