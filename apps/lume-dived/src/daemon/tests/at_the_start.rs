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

/// The `dive.json` of a session that is about to begin, and where its lume-comp is going to be.
fn session_with(name: &str, text: &str) -> (PathBuf, PathBuf) {
    let file = started_with(name, "{}").1;
    fs::write(&file, text).unwrap();
    let socket = file.with_file_name("comp.sock");
    (file, socket)
}

/// The daemon as `run_daemon` starts it, with that file and that lume-comp.
async fn go(name: &str, file: &Path, socket: &Path) -> Arc<Mutex<SharedState>> {
    A11Y_ASKED.set(0);
    // a session that answers, or it is asked a second time
    crate::a11y::tests::NOW.set(Some(crate::a11y::State { enabled: false, setting: Some(false) }));
    start_from(file, || {}, |st| {
        st.settings_file = file.to_path_buf();
        st.comp = LumeCompBackend::with_socket(socket);
        st.config.claude_bin = Some(FakeCli::mute(name).bin);
    })
    .await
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

#[test]
fn a_file_that_says_on_brings_the_dive_up_on_with_no_click_and_the_apps_are_asked_to_describe_themselves() {
    crate::daemon::tests::stack::stays_within("daemon::tests::at_the_start::a_file_that_says_on_brings_the_dive_up_on_with_no_click_and_the_apps_are_asked_to_describe_themselves", a_file_that_says_on_brings_the_dive_up_on_with_no_click_and_the_apps_are_asked_to_describe_themselves_now);
}

async fn a_file_that_says_on_brings_the_dive_up_on_with_no_click_and_the_apps_are_asked_to_describe_themselves_now() {
    let (file, socket) = session_with("start-on", &on_now());
    comp_at(&socket, &lume_wm::lume_comp::NEEDED);
    let shared = go("start-on", &file, &socket).await;
    assert!(in_time(&shared, |st| !st.deaf && !st.wm_state.windows.is_empty()).await, "it hears lume-comp and sees the windows");
    let st = shared.lock().await;
    assert_eq!((st.config.enabled, st.switch.is_on(), st.status.off_notice.as_deref(), st.mode()), (true, true, None, DiveMode::Act));
    assert_eq!((saved(&file)["enabled"].clone(), A11Y_ASKED.get()), (json!(true), 1));
    drop(st);
    // a yes given under other safety rules, or a no: it is off, and asks no app for anything
    for (name, text) in [("start-old-yes", r#"{"enabled": true, "default_mode": "act"}"#), ("start-no", r#"{"enabled": false}"#)] {
        let (file, socket) = session_with(name, text);
        comp_at(&socket, &lume_wm::lume_comp::NEEDED);
        let shared = go(name, &file, &socket).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(!shared.lock().await.config.enabled, "{name}");
        assert_eq!((saved(&file)["enabled"].clone(), A11Y_ASKED.get()), (json!(false), 0), "{name}");
    }
}

#[test]
fn a_daemon_that_starts_before_lume_comp_stays_on_and_needs_no_click_once_it_is_there() {
    crate::daemon::tests::stack::stays_within("daemon::tests::at_the_start::a_daemon_that_starts_before_lume_comp_stays_on_and_needs_no_click_once_it_is_there", a_daemon_that_starts_before_lume_comp_stays_on_and_needs_no_click_once_it_is_there_now);
}

async fn a_daemon_that_starts_before_lume_comp_stays_on_and_needs_no_click_once_it_is_there_now() {
    let (file, socket) = session_with("start-first", &on_now());
    let shared = go("start-first", &file, &socket).await;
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

#[test]
fn a_file_that_says_on_with_an_older_lume_comp_there_already_is_turned_off_and_says_why() {
    crate::daemon::tests::stack::stays_within("daemon::tests::at_the_start::a_file_that_says_on_with_an_older_lume_comp_there_already_is_turned_off_and_says_why", a_file_that_says_on_with_an_older_lume_comp_there_already_is_turned_off_and_says_why_now);
}

async fn a_file_that_says_on_with_an_older_lume_comp_there_already_is_turned_off_and_says_why_now() {
    for (name, features) in [("start-comp26", &["pinned_target", "dive_turn"][..]), ("start-comp25", &[][..])] {
        let (file, socket) = session_with(name, &on_now());
        comp_at(&socket, features);
        let shared = go(name, &file, &socket).await;
        assert!(in_time(&shared, |st| !st.config.enabled).await, "{name}");
        let st = shared.lock().await;
        assert_eq!((st.switch.is_on(), st.deaf, st.status.off_notice.as_deref()), (false, true, Some(NEEDS_UPDATE)), "{name}");
        assert_eq!(saved(&file)["enabled"], false, "{name}: and so does the next start");
    }
}
