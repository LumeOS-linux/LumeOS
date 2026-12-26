// SPDX-License-Identifier: GPL-3.0-or-later
//! A lume-comp that turns down all of the Dive while `dive.json` says that it is off, also the lease that only looks. It
//! begins to listen for Esc twice only once the file says on, so the Dive is on, and says so, only after that.

use super::*;

const NAMES: &[&str] = &[
    "pinned_target", "dive_turn", "pointer_confirmed", "popup_window", "pointer_settled", "window_id_lives", "action_turn", "dive_turn_since",
    "dive_turn_check",
];
const NEVER: usize = usize::MAX;
/// More than the Dive waits for lume-comp to begin.
const LONG: Duration = Duration::from_secs(6);

/// A Dive that is off, with a lume-comp that goes by its file, turns down the first `late` asks after that says on, and
/// names `names` as it does.
async fn off_with(name: &str, late: usize, names: Value) -> (Arc<Mutex<SharedState>>, PathBuf, Arc<std::sync::Mutex<Vec<Value>>>) {
    let (shared, file) = started_with(name, r#"{"enabled": false, "default_mode": "act"}"#);
    let (sock, seen) = goes_by(name, &file, late, names);
    shared.lock().await.comp = LumeCompBackend::with_socket(&sock);
    (shared, file, seen)
}

fn goes_by(name: &str, file: &Path, late: usize, names: Value) -> (PathBuf, Arc<std::sync::Mutex<Vec<Value>>>) {
    let (sock, seen) = fake_comp(name, "ok");
    let mut all = BY_FILE.lock().unwrap();
    all.retain(|comp| comp.socket != sock);
    all.push(ByFile { socket: sock.clone(), file: file.to_path_buf(), late, left: late, names, since: None });
    (sock, seen)
}

fn asks(seen: &std::sync::Mutex<Vec<Value>>) -> usize {
    seen.lock().unwrap().iter().filter(|r| r["op"] == "can_act").count()
}

fn clicks(shared: &Arc<Mutex<SharedState>>, on: bool) -> tokio::task::JoinHandle<DaemonReply> {
    let shared = Arc::clone(shared);
    tokio::spawn(async move { dispatch_request(ClientRequest::SetControl { on }, &shared).await })
}

/// Until the file says on, which it does before the Dive is.
async fn is_waiting(file: &Path) {
    let waits = async {
        while saved(file)["enabled"] != true {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(LONG, waits).await.expect("lume-comp has to read it there");
}

fn a_prompt() -> ClientRequest {
    ClientRequest::Prompt { text: "minimiza a janela".into(), mode: None, engine: None }
}

#[test]
fn it_is_on_only_once_lume_comp_listens() {
    crate::daemon::tests::stack::stays_within("daemon::tests::comes_on::it_is_on_only_once_lume_comp_listens", it_is_on_only_once_lume_comp_listens_now);
}

async fn it_is_on_only_once_lume_comp_listens_now() {
    let (shared, file, seen) = off_with("comes-late", 3, json!(NAMES)).await;
    let mut events = shared.lock().await.events_tx.subscribe();
    let on = clicks(&shared, true);
    is_waiting(&file).await;
    let reply = tokio::time::timeout(LONG, on).await.expect("it ends").unwrap();
    assert!(reply.ok, "{:?}", reply.error);
    // once for what it can do, three times too soon, and the one that is given
    assert_eq!(asks(&seen), 5);
    let st = shared.lock().await;
    assert!(st.config.enabled && st.switch.is_on() && st.status.off_notice.is_none());
    assert_eq!((&saved(&file)["enabled"], &saved(&file)["enabled_for"]), (&json!(true), &json!(SAFETY_VERSION)));
    let told: Vec<bool> = all_of(&mut events).iter().filter_map(|e| if let DaemonEvent::ConfigUpdated { config } = e { Some(config.enabled) } else { None }).collect();
    assert_eq!(told, [true], "said once, and only then");
    assert_eq!(asked_to_act(&seen), Vec::<Value>::new());
}

#[test]
fn what_is_asked_while_it_comes_on_is_told_to_ask_again() {
    crate::daemon::tests::stack::stays_within("daemon::tests::comes_on::what_is_asked_while_it_comes_on_is_told_to_ask_again", what_is_asked_while_it_comes_on_is_told_to_ask_again_now);
}

async fn what_is_asked_while_it_comes_on_is_told_to_ask_again_now() {
    let (shared, file, seen) = off_with("comes-asked", NEVER, json!(NAMES)).await;
    let on = clicks(&shared, true);
    is_waiting(&file).await;
    {
        let st = shared.lock().await;
        assert!(!st.config.enabled && !st.switch.is_on(), "nobody hears Esc yet");
    }
    let began = Instant::now();
    assert_eq!(dispatch_request(a_prompt(), &shared).await.error.as_deref(), Some(WAKING), "not that it is off: the user has just turned it on");
    assert_eq!(dispatch_request(focus_on("1"), &shared).await.error.as_deref(), Some(WAKING));
    assert!(began.elapsed() < Duration::from_millis(500), "and at once");
    assert!(!tokio::time::timeout(LONG, on).await.expect("it ends").unwrap().ok);
    assert_eq!(dispatch_request(a_prompt(), &shared).await.error.as_deref(), Some(switch::OFF));
    assert_eq!((shared.lock().await.turns, asked_to_act(&seen)), (0, Vec::<Value>::new()), "nothing of it is left for later");
}

#[test]
fn the_first_request_after_it_came_on_is_carried_out() {
    crate::daemon::tests::stack::stays_within("daemon::tests::comes_on::the_first_request_after_it_came_on_is_carried_out", the_first_request_after_it_came_on_is_carried_out_now);
}

async fn the_first_request_after_it_came_on_is_carried_out_now() {
    let (shared, file, seen) = off_with("comes-first", 2, json!(NAMES)).await;
    let socket = shared.lock().await.comp.socket_path().to_path_buf();
    MIRRORED.lock().unwrap().push((socket.clone(), Arc::downgrade(&shared)));
    assert!(clicks(&shared, true).await.unwrap().ok);
    let asked = Accepted::now().ms();
    let since = BY_FILE.lock().unwrap().iter().find(|comp| comp.socket == socket).unwrap().since;
    assert!(since.is_some_and(|since| since < asked), "in the same millisecond lume-comp turns it down: {since:?} {asked}");
    assert_eq!(saved(&file)["enabled"], true);
    let first = tokio::spawn({
        let shared = Arc::clone(&shared);
        async move { dispatch_request(focus_on("1"), &shared).await }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!first.is_finished(), "it waits for the first word of lume-comp");
    let (tell, heard) = lume_wm::dive_feed();
    let listens = tokio::spawn({
        let shared = Arc::clone(&shared);
        async move { listen(&shared, heard).await }
    });
    tell.tell(DiveStreamEvent::State(alone("1", "firefox", PLACE)));
    let reply = tokio::time::timeout(LONG, first).await.expect("it goes on").unwrap();
    assert!(reply.ok, "{:?}", reply.error);
    assert_eq!(carried_out(&seen).len(), 1);
    listens.abort();
}

#[test]
fn it_stays_off_where_lume_comp_does_not_begin_to_listen() {
    crate::daemon::tests::stack::stays_within("daemon::tests::comes_on::it_stays_off_where_lume_comp_does_not_begin_to_listen", it_stays_off_where_lume_comp_does_not_begin_to_listen_now);
}

async fn it_stays_off_where_lume_comp_does_not_begin_to_listen_now() {
    let (shared, file, seen) = off_with("comes-never", NEVER, json!(NAMES)).await;
    let began = Instant::now();
    let reply = tokio::time::timeout(LONG, clicks(&shared, true)).await.expect("not for long").unwrap();
    let why = reply.error.expect("it is not on");
    assert!(why.contains("did not begin to listen") && why.contains("Turn on"), "{why}");
    assert!(began.elapsed() < Duration::from_secs(4), "{:?}", began.elapsed());
    {
        let st = shared.lock().await;
        assert!(!st.config.enabled && !st.switch.is_on());
        assert_eq!(st.status.off_notice.as_deref(), Some(&*why), "and the window says why");
    }
    assert_eq!(saved(&file)["enabled"], false, "nor does it come on later");
    let asked = asks(&seen);
    assert!(asked > 2, "it was asked more than once: {asked}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(asks(&seen), asked, "off, nobody asks");
}

/// The refusal says what lume-comp can do, and only the click turns the Dive on.
#[test]
fn a_refusal_that_does_not_name_all_turns_nothing_on() {
    crate::daemon::tests::stack::stays_within("daemon::tests::comes_on::a_refusal_that_does_not_name_all_turns_nothing_on", a_refusal_that_does_not_name_all_turns_nothing_on_now);
}

async fn a_refusal_that_does_not_name_all_turns_nothing_on_now() {
    let mut lacks = NAMES.to_vec();
    lacks.retain(|name| *name != "dive_turn_since");
    for (name, names, said) in [
        ("comes-lacks", json!(lacks), NEEDS_UPDATE),
        ("comes-empty", json!([]), NEEDS_UPDATE),
        ("comes-unsaid", Value::Null, NOT_ASKED),
        ("comes-no-list", json!("pinned_target dive_turn"), NOT_ASKED),
    ] {
        let (shared, file, seen) = off_with(name, 0, names).await;
        let before = fs::read_to_string(&file).unwrap();
        assert_eq!(clicks(&shared, true).await.unwrap().error.as_deref(), Some(said), "{name}");
        assert!(!shared.lock().await.config.enabled, "{name}");
        assert_eq!(fs::read_to_string(&file).unwrap(), before, "{name}: lume-comp reads on in no moment");
        assert_eq!(asks(&seen), 1, "{name}");
    }
    // and with all of the names nothing is on without the click
    let (shared, file, seen) = off_with("comes-by-itself", 0, json!(NAMES)).await;
    spawn_compositor_watcher(Arc::clone(&shared), shared.lock().await.comp.socket_path().to_path_buf());
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(!shared.lock().await.config.enabled && saved(&file)["enabled"] == false && seen.lock().unwrap().is_empty());
}

#[test]
fn off_does_not_wait_for_it_and_the_last_click_counts() {
    crate::daemon::tests::stack::stays_within("daemon::tests::comes_on::off_does_not_wait_for_it_and_the_last_click_counts", off_does_not_wait_for_it_and_the_last_click_counts_now);
}

async fn off_does_not_wait_for_it_and_the_last_click_counts_now() {
    let (shared, file, _) = off_with("comes-off", NEVER, json!(NAMES)).await;
    let on = clicks(&shared, true);
    is_waiting(&file).await;
    let began = Instant::now();
    assert!(dispatch_request(ClientRequest::SetControl { on: false }, &shared).await.ok);
    assert!(began.elapsed() < Duration::from_millis(500), "{:?}", began.elapsed());
    assert_eq!(saved(&file)["enabled"], false, "at once");
    assert!(tokio::time::timeout(Duration::from_millis(500), on).await.expect("nor does the other one go on").unwrap().ok);
    assert!(shared.lock().await.status.off_notice.is_none(), "it says nothing of the click that no longer counts");

    // many of them, one before the other ended
    for last in [true, false] {
        let name = format!("comes-many-{last}");
        let (shared, file, _) = off_with(&name, 4, json!(NAMES)).await;
        let mut all = Vec::new();
        for on in [true, false, true, true, false, true, false, last] {
            let clicked = shared.lock().await.clicks;
            all.push(clicks(&shared, on));
            // in this order
            while shared.lock().await.clicks == clicked {
                tokio::task::yield_now().await;
            }
            tokio::time::sleep(Duration::from_millis(7)).await;
        }
        for one in all {
            let reply = tokio::time::timeout(LONG, one).await.expect("each ends").unwrap();
            assert!(reply.ok, "{last}: {:?}", reply.error);
        }
        let st = shared.lock().await;
        assert_eq!((st.config.enabled, st.switch.is_on(), saved(&file)["enabled"].as_bool()), (last, last, Some(last)));
    }
}

/// The settings are saved whole, and there the Dive is still off.
#[test]
fn a_setting_that_changes_meanwhile_does_not_turn_it_off() {
    crate::daemon::tests::stack::stays_within("daemon::tests::comes_on::a_setting_that_changes_meanwhile_does_not_turn_it_off", a_setting_that_changes_meanwhile_does_not_turn_it_off_now);
}

async fn a_setting_that_changes_meanwhile_does_not_turn_it_off_now() {
    let (shared, file, _) = off_with("comes-setting", 8, json!(NAMES)).await;
    let on = clicks(&shared, true);
    is_waiting(&file).await;
    let config = DiveConfig { voice_language: "en".into(), ..shared.lock().await.config.clone() };
    assert!(dispatch_request(ClientRequest::UpdateConfig { config }, &shared).await.ok);
    assert!(dispatch_request(ClientRequest::SetVoiceReply { enabled: false }, &shared).await.ok);
    assert!(tokio::time::timeout(LONG, on).await.expect("it ends").unwrap().ok);
    let st = shared.lock().await;
    assert!(st.config.enabled && st.config.voice_language == "en");
    assert_eq!((&saved(&file)["enabled"], &saved(&file)["voice_language"]), (&json!(true), &json!("en")));
}

/// Somebody wrote "off" in the file, or lume-comp cannot read it: the Dive does not ask for ever, and says that it is off.
#[test]
fn a_dive_that_lume_comp_has_as_off_goes_off_and_asks_no_more() {
    crate::daemon::tests::stack::stays_within("daemon::tests::comes_on::a_dive_that_lume_comp_has_as_off_goes_off_and_asks_no_more", a_dive_that_lume_comp_has_as_off_goes_off_and_asks_no_more_now);
}

async fn a_dive_that_lume_comp_has_as_off_goes_off_and_asks_no_more_now() {
    let on = json!({ "enabled": true, "enabled_for": SAFETY_VERSION, "default_mode": "act" }).to_string();
    let (shared, file) = started_with("comes-went", &on);
    let (sock, seen) = goes_by("comes-went", &file, NEVER, json!(NAMES));
    shared.lock().await.comp = LumeCompBackend::with_socket(&sock);
    let (tell, heard) = lume_wm::dive_feed();
    let switch = shared.lock().await.switch.clone();
    let listens = tokio::spawn({
        let shared = Arc::clone(&shared);
        async move { switch.while_on(listen(&shared, heard)).await }
    });
    tell.tell(DiveStreamEvent::State(alone("1", "firefox", PLACE)));
    tokio::time::timeout(LONG, listens).await.expect("it does not ask for ever").unwrap();
    {
        let st = shared.lock().await;
        assert!(!st.config.enabled && !st.switch.is_on() && st.status.off_notice.is_some());
    }
    assert_eq!(saved(&file)["enabled"], false);
    let asked = asks(&seen);
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!((asks(&seen), asked_to_act(&seen)), (asked, Vec::new()));
}

/// The daemon dies, or the computer goes off, after the file says on and before lume-comp listens. What comes up then is on
/// only with a lume-comp that listens: until that says so nothing acts, and one that does not turns the Dive off.
#[test]
fn a_daemon_that_died_while_it_came_on_comes_back_on_for_real_or_off() {
    crate::daemon::tests::stack::stays_within("daemon::tests::comes_on::a_daemon_that_died_while_it_came_on_comes_back_on_for_real_or_off", a_daemon_that_died_while_it_came_on_comes_back_on_for_real_or_off_now);
}

async fn a_daemon_that_died_while_it_came_on_comes_back_on_for_real_or_off_now() {
    for (name, late, stays) in [("comes-back", 0, true), ("comes-back-late", 2, true), ("comes-back-never", NEVER, false)] {
        let (shared, file, _) = off_with(name, NEVER, json!(NAMES)).await;
        let on = clicks(&shared, true);
        is_waiting(&file).await;
        on.abort();
        assert!(on.await.unwrap_err().is_cancelled(), "{name}: it never got to say that it is on");
        assert!(!shared.lock().await.config.enabled, "{name}");
        drop(shared);

        let shared = restarted(&file);
        let (sock, seen) = goes_by(name, &file, late, json!(NAMES));
        shared.lock().await.comp = LumeCompBackend::with_socket(&sock);
        assert!(shared.lock().await.deaf, "{name}");
        assert_eq!(carry_out(focus_on("1"), &shared).await.error.as_deref(), Some(DEAF), "{name}: nobody hears Esc yet");
        let (tell, heard) = lume_wm::dive_feed();
        let switch = shared.lock().await.switch.clone();
        let listens = tokio::spawn({
            let shared = Arc::clone(&shared);
            async move { switch.while_on(listen(&shared, heard)).await }
        });
        tell.tell(DiveStreamEvent::State(alone("1", "firefox", PLACE)));
        let settles = async {
            loop {
                {
                    let st = shared.lock().await;
                    if !st.deaf || !st.config.enabled {
                        return (st.config.enabled, st.deaf, st.status.off_notice.is_some());
                    }
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        };
        let is = tokio::time::timeout(LONG, settles).await.expect("one or the other, and soon");
        assert_eq!((is, saved(&file)["enabled"] == true), ((stays, !stays, !stays), stays), "{name}");
        assert_eq!(asked_to_act(&seen), Vec::<Value>::new(), "{name}");
        listens.abort();
    }
}

/// What the window was told of it, each time that it changed from what it showed, which is `shown`. It is told of all that the Dive does,
/// so the same may come again with something else.
fn told_of_coming(events: &mut broadcast::Receiver<DaemonEvent>, shown: &mut bool) -> Vec<bool> {
    let mut changes = Vec::new();
    for event in all_of(events) {
        let DaemonEvent::Status { status } = event else { continue };
        if std::mem::replace(shown, status.coming_on) != status.coming_on {
            changes.push(status.coming_on);
        }
    }
    changes
}

#[test]
fn the_window_is_told_that_it_comes_on_until_it_is_on_or_off() {
    crate::daemon::tests::stack::stays_within("daemon::tests::comes_on::the_window_is_told_that_it_comes_on_until_it_is_on_or_off", the_window_is_told_that_it_comes_on_until_it_is_on_or_off_now);
}

async fn the_window_is_told_that_it_comes_on_until_it_is_on_or_off_now() {
    for (name, late, last) in [("coming-on", 3, None), ("coming-never", NEVER, None), ("coming-off", NEVER, Some(false))] {
        let (shared, file, _) = off_with(name, late, json!(NAMES)).await;
        assert!(!shared.lock().await.status.coming_on, "{name}: off is off");
        let (mut events, mut shown) = { let st = shared.lock().await; (st.events_tx.subscribe(), st.status.coming_on) };
        let on = clicks(&shared, true);
        is_waiting(&file).await;
        if late == NEVER {
            let st = shared.lock().await;
            assert!(st.status.coming_on && !st.config.enabled, "{name}");
        }
        if let Some(last) = last {
            assert!(clicks(&shared, last).await.unwrap().ok);
            assert!(!shared.lock().await.status.coming_on, "{name}: at once");
        }
        let ok = tokio::time::timeout(LONG, on).await.expect("it ends").unwrap().ok;
        assert_eq!(ok, late != NEVER || last.is_some(), "{name}");
        let told = told_of_coming(&mut events, &mut shown);
        if late == NEVER {
            assert_eq!(told, [true, false], "{name}");
            continue;
        }
        // on, and lume-comp has not spoken to the one that hears it all along yet
        assert_eq!(told, [true], "{name}");
        let (tell, heard) = lume_wm::dive_feed();
        let listens = tokio::spawn({
            let shared = Arc::clone(&shared);
            async move { listen(&shared, heard).await }
        });
        for (event, coming) in [(DiveStreamEvent::State(alone("1", "firefox", PLACE)), false), (DiveStreamEvent::Disconnected, true), (DiveStreamEvent::State(alone("1", "firefox", PLACE)), false)] {
            tell.tell(event);
            let says = async {
                while shared.lock().await.status.coming_on != coming {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(LONG, says).await.expect("it says so");
            assert_eq!(shared.lock().await.deaf, coming, "{name}: it says what it does");
        }
        assert_eq!(told_of_coming(&mut events, &mut shown), [false, true, false], "{name}: and tells the window");
        listens.abort();
    }
}

/// A session that begins with the screen locked: the Dive is on in its file, and nobody can say yet that Esc is heard.
#[test]
fn a_dive_that_begins_on_a_locked_screen_says_that_it_comes_on() {
    crate::daemon::tests::stack::stays_within("daemon::tests::comes_on::a_dive_that_begins_on_a_locked_screen_says_that_it_comes_on", a_dive_that_begins_on_a_locked_screen_says_that_it_comes_on_now);
}

async fn a_dive_that_begins_on_a_locked_screen_says_that_it_comes_on_now() {
    let on = json!({ "enabled": true, "enabled_for": SAFETY_VERSION, "default_mode": "act" }).to_string();
    let (shared, file) = started_with("coming-locked", &on);
    let (sock, seen) = fake_comp("coming-locked", "refused: session locked");
    shared.lock().await.comp = LumeCompBackend::with_socket(&sock);
    assert!(shared.lock().await.status.coming_on, "from the first word to the window");
    let (tell, heard) = lume_wm::dive_feed();
    let listens = tokio::spawn({
        let shared = Arc::clone(&shared);
        async move { listen(&shared, heard).await }
    });
    tell.tell(DiveStreamEvent::State(alone("1", "firefox", PLACE)));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    {
        let st = shared.lock().await;
        assert!(st.status.coming_on && st.config.enabled && st.status.off_notice.is_none());
    }
    assert!((1..=4).contains(&asks(&seen)), "less and less often: {}", asks(&seen));
    assert_eq!(carry_out(focus_on("1"), &shared).await.error.as_deref(), Some(DEAF));
    // unlocked, it says so by itself
    let _ = fake_comp("coming-locked", "ok");
    let on = async {
        while shared.lock().await.status.coming_on {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(LONG, on).await.expect("nobody has to click for that");
    assert!(!shared.lock().await.deaf && saved(&file)["enabled"] == true);
    listens.abort();
}
