// SPDX-License-Identifier: GPL-3.0-or-later
//! The daemon starts with the session, and `dive.json` may say already that the Dive is on.

use super::*;
use crate::scene::tests::A11Y_ASKED;

/// A lume-comp at `path` that says what is on the screen, and names `features`.
fn comp_at(path: &Path, features: &'static [&'static str]) -> tokio::task::JoinHandle<()> {
    let _ = fs::remove_file(path);
    let listener = UnixListener::bind(path).unwrap();
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let (read, mut write) = stream.into_split();
                let mut lines = BufReader::new(read).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    let req: Value = serde_json::from_str(&line).unwrap();
                    let state = alone("1", "firefox", PLACE);
                    let answer = match req["op"].as_str() {
                        Some("subscribe") => json!({ "event": "state", "state": state }),
                        Some("snapshot") => json!({ "ok": true, "state": state }),
                        Some("dive_acquire") => json!({ "ok": true, "lease_id": 1, "features": features }),
                        _ => json!({ "ok": true }),
                    };
                    let _ = write.write_all(format!("{answer}\n").as_bytes()).await;
                }
            });
        }
    })
}

/// What `run_daemon` does with the file and with lume-comp, in the same order.
async fn start(name: &str, text: &str) -> (Arc<Mutex<SharedState>>, PathBuf, PathBuf) {
    A11Y_ASKED.set(0);
    let (shared, file) = started_with(name, text);
    let socket = file.with_file_name("comp.sock");
    {
        let mut st = shared.lock().await;
        st.comp = LumeCompBackend::with_socket(&socket);
        st.config.claude_bin = Some(FakeCli::mute(name).bin);
    }
    (shared, file, socket)
}

async fn go(shared: &Arc<Mutex<SharedState>>, socket: &Path) {
    wake_soon(shared).await;
    spawn_compositor_watcher(Arc::clone(shared), socket.to_path_buf());
}

fn on_now() -> String {
    json!({ "enabled": true, "enabled_for": SAFETY_VERSION, "default_mode": "act" }).to_string()
}

async fn in_time(shared: &Arc<Mutex<SharedState>>, is: impl Fn(&SharedState) -> bool) -> bool {
    for _ in 0..500 {
        if is(&*shared.lock().await) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

#[tokio::test]
async fn a_file_that_says_on_brings_the_dive_up_on_with_no_click_and_the_apps_are_asked_to_describe_themselves() {
    let (shared, file, socket) = start("start-on", &on_now()).await;
    comp_at(&socket, &lume_wm::lume_comp::NEEDED);
    go(&shared, &socket).await;
    assert!(in_time(&shared, |st| !st.deaf && !st.wm_state.windows.is_empty()).await, "it hears lume-comp and sees the windows");
    let st = shared.lock().await;
    assert_eq!((st.config.enabled, st.switch.is_on(), st.status.off_notice.as_deref(), st.mode()), (true, true, None, DiveMode::Act));
    assert_eq!((saved(&file)["enabled"].clone(), A11Y_ASKED.get()), (json!(true), 1));
    drop(st);
    // a yes given under other safety rules, or a no: it is off, and asks no app for anything
    for (name, text) in [("start-old-yes", r#"{"enabled": true, "default_mode": "act"}"#), ("start-no", r#"{"enabled": false}"#)] {
        let (shared, file, socket) = start(name, text).await;
        comp_at(&socket, &lume_wm::lume_comp::NEEDED);
        go(&shared, &socket).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!shared.lock().await.config.enabled, "{name}");
        assert_eq!((saved(&file)["enabled"].clone(), A11Y_ASKED.get()), (json!(false), 0), "{name}");
    }
}

#[tokio::test]
async fn a_daemon_that_starts_before_lume_comp_stays_on_and_needs_no_click_once_it_is_there() {
    let (shared, file, socket) = start("start-first", &on_now()).await;
    go(&shared, &socket).await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    {
        let st = shared.lock().await;
        assert!(st.config.enabled && st.deaf && st.status.off_notice.is_none());
        assert_eq!(A11Y_ASKED.get(), 1, "the apps are asked at once, and not once lume-comp is there");
    }
    let click = ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "x": 5, "y": 5 })], reason: None, coord_space: None };
    assert_eq!(carry_out(click, &shared).await.error.as_deref(), Some(DEAF), "nothing acts meanwhile");
    comp_at(&socket, &lume_wm::lume_comp::NEEDED);
    assert!(in_time(&shared, |st| !st.deaf && !st.wm_state.windows.is_empty()).await);
    assert!(shared.lock().await.config.enabled && saved(&file)["enabled"] == true);
}

#[tokio::test]
async fn a_file_that_says_on_with_an_older_lume_comp_there_already_is_on_hold_and_says_why() {
    for (name, features) in [("start-comp26", &["pinned_target", "dive_turn"][..]), ("start-comp25", &[][..])] {
        let (shared, file, socket) = start(name, &on_now()).await;
        comp_at(&socket, features);
        go(&shared, &socket).await;
        assert!(in_time(&shared, |st| !st.config.enabled).await, "{name}");
        let st = shared.lock().await;
        let held = Held::Old(LumePart::Compositor);
        assert_eq!((st.switch.is_on(), st.deaf, st.held, st.status.off_notice.as_deref()), (false, true, Some(held), held.notice()), "{name}");
        assert_eq!(saved(&file)["enabled"], true, "{name}: it is still what the user chose");
    }
}

/// The first start of this version: whatever the file says from before, only the hand of the user turns the Dive on.
#[tokio::test]
async fn only_a_yes_given_to_these_rules_brings_the_dive_up_on() {
    // 1 was given out before the other parts were looked at
    assert_ne!(SAFETY_VERSION, 1);
    for (version, counts) in [(None, false), (Some(SAFETY_VERSION - 1), false), (Some(SAFETY_VERSION), true)] {
        for (comp, features) in [("new", &lume_wm::lume_comp::NEEDED[..]), ("old", &["pinned_target", "dive_turn"][..])] {
            let name = format!("rules-{version:?}-{comp}").replace(['(', ')'], "-");
            let mut text = json!({ "enabled": true, "default_mode": "act" });
            if let Some(version) = version {
                text["enabled_for"] = json!(version);
            }
            let (shared, file, socket) = start(&name, &text.to_string()).await;
            comp_at(&socket, features);
            go(&shared, &socket).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let st = shared.lock().await;
            assert_eq!(st.config.enabled, counts && comp == "new", "{name}");
            assert_eq!(st.held.is_some(), counts && comp == "old", "{name}: what was never on is not on hold");
            assert_eq!(saved(&file)["enabled"], counts, "{name}");
            if !counts {
                assert_eq!((st.status.off_notice.as_deref(), A11Y_ASKED.get()), (Some(OFF_SINCE_UPDATE), 0), "{name}");
                assert!(OFF_SINCE_UPDATE.contains("Click Turn on once"));
            }
        }
    }
}
