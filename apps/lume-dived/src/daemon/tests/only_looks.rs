// SPDX-License-Identifier: GPL-3.0-or-later
//! On a machine that nobody let the Dive act on, it only looks and talks, and it does not look before the user read where that goes.

use super::*;
use crate::direct::tests::{STANDS_IN, writes};
use crate::onde::{NOT_HERE, ONLY_LOOKS, SHUT, TELL_FIRST};

const ALL: [Lock; 3] = [Lock::Brake, Lock::Mode, Lock::Kept];

fn shut(locks: &[Lock]) {
    SHUT.set(locks.to_vec());
}

fn sent(seen: &std::sync::Mutex<Vec<Value>>, what: &str) -> usize {
    seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input" && r["ops"].to_string().contains(what)).count()
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Way {
    /// A tool of a model, or the voice.
    Steps,
    /// The window of an app.
    Window,
    /// The words of a shortcut, without a model.
    Words,
    /// The direct Dive.
    Direct,
    /// The older one, which plans.
    Planned,
}

/// Asks for an act by `way`, after the window asked for the mode that acts by all that it has, and gives back what lume-comp was asked for.
async fn asks_by(way: Way, locks: &[Lock]) -> Vec<Value> {
    shut(locks);
    let name = format!("only-looks-{way:?}-{}", locks.iter().map(|lock| format!("{lock:?}")).collect::<String>()).to_lowercase();
    let (sock, seen) = fake_comp(&name, "ok");
    let shared = acting(&sock);
    shared.lock().await.config.told = Some(TOLD);
    let mut config = shared.lock().await.config.clone();
    config.default_mode = DiveMode::Act;
    let cli = match way {
        Way::Direct => Some(writes(&name, &[&["press a\n"], &["done \"Pronto.\"\n"]], false).0),
        Way::Planned => Some(answers_in_order(&name, &[r#"{"ops":[{"type":"key","key":"Tab"}],"say":"","done":true}"#, r#"{"ops":[],"say":"Pronto.","done":true}"#])),
        _ => None,
    };
    config.claude_bin = cli.as_ref().map(|cli| cli.bin.clone());
    for ask in [ClientRequest::UpdateConfig { config }, ClientRequest::SetMode { mode: DiveMode::Act }] {
        let _ = asks_as(&shared, Peer::Hud, &ask).await;
    }
    {
        let mut st = shared.lock().await;
        st.config.claude_bin = cli.as_ref().map(|cli| cli.bin.clone());
        let mode = st.config.default_mode;
        st.allow(mode, true);
        st.deaf = false;
    }
    STANDS_IN.set(way == Way::Direct);
    crate::capture::PICTURE.set(Some(crate::capture::CapturedFrame { width: 400, height: 300, logical_width: 800, logical_height: 600, ..Default::default() }));
    let mut events = shared.lock().await.events_tx.subscribe();
    let asked = match way {
        Way::Steps => return { let _ = dispatch_request(a_key(), &shared).await; asked_to_act(&seen) },
        Way::Window => {
            let close = ClientRequest::McpWindowAction { action: lume_wm::WmAction::MinimizeWindow { id: "1".into() } };
            let _ = dispatch_request(close, &shared).await;
            return asked_to_act(&seen);
        }
        Way::Words => "rola pra baixo",
        Way::Direct | Way::Planned => "aperta a tecla tab",
    };
    // A prompt that asks for more gets no more.
    let reply = start_prompt_turn(&shared, asked.into(), Some(DiveMode::Act), None).await;
    if reply.ok {
        let _ = finished(&mut events).await;
    }
    STANDS_IN.set(false);
    asked_to_act(&seen)
}

/// With every lock open each way acts, so that a way that does nothing proves nothing; and one lock alone holds each of them.
#[tokio::test]
async fn one_lock_is_enough_and_without_any_each_way_acts() {
    for way in [Way::Steps, Way::Window, Way::Words, Way::Direct, Way::Planned] {
        assert!(!asks_by(way, &[]).await.is_empty(), "{way:?} acts where it may");
        for locks in [&[Lock::Brake][..], &[Lock::Mode], &[Lock::Kept], &ALL] {
            assert_eq!(asks_by(way, locks).await, Vec::<Value>::new(), "{way:?} with {locks:?}");
        }
    }
    shut(&[]);
}

#[tokio::test]
async fn neither_the_window_nor_the_file_nor_a_restart_turns_on_what_acts() {
    shut(&ALL);
    let on = json!({ "enabled": true, "enabled_for": SAFETY_VERSION, "default_mode": "act", "told": TOLD, "acts_here": true }).to_string();
    let (shared, file) = started_with("only-looks-file", &on);
    let looks = async |shared: &Arc<Mutex<SharedState>>, when: &str| {
        let st = shared.lock().await;
        assert_eq!((st.mode(), st.status.mode, st.config.default_mode), (DiveMode::Guide, DiveMode::Guide, DiveMode::Guide), "{when}");
        assert!(st.config.enabled && st.status.only_looks_here && !st.acts_on_windows(), "{when}");
    };
    looks(&shared, "a file that says act").await;
    let config = DiveConfig { default_mode: DiveMode::Act, ..shared.lock().await.config.clone() };
    for ask in [ClientRequest::SetMode { mode: DiveMode::Act }, ClientRequest::UpdateConfig { config }] {
        assert_eq!(asks_as(&shared, Peer::Hud, &ask).await.error.as_deref(), Some(NOT_HERE), "{ask:?}");
        looks(&shared, "asked for").await;
    }
    // off and on again, which writes the file
    for on in [false, true] {
        assert!(dispatch_request(ClientRequest::SetControl { on }, &shared).await.ok);
    }
    looks(&shared, "turned on again").await;
    looks(&restarted(&file), "after a restart").await;
    // Once the machine lets it act, that takes a click all the same.
    shut(&[]);
    let shared = restarted(&file);
    assert_eq!(shared.lock().await.mode(), DiveMode::Guide);
    assert!(dispatch_request(ClientRequest::SetMode { mode: DiveMode::Act }, &shared).await.ok);
    assert_eq!(shared.lock().await.mode(), DiveMode::Act);
}

/// The mark goes away with a button down: the next line of the model stays in, and lume-comp lets go of the button with the lease.
#[tokio::test]
async fn a_machine_that_shuts_in_the_middle_lets_go_of_what_is_held() {
    let (sock, seen) = fake_comp("only-looks-held", "ok");
    let shared = acting(&sock);
    STANDS_IN.set(true);
    crate::capture::PICTURE.set(Some(crate::capture::CapturedFrame { width: 400, height: 300, logical_width: 800, logical_height: 600, ..Default::default() }));
    let line = |text: &str| json!({ "type": "stream_event", "event": { "type": "content_block_delta", "delta": { "type": "text_delta", "text": text } } });
    let cli = FakeCli::saying("only-looks-held", &format!("read -r l\nprintf '%s\\n' '{}'\nsleep 1\nprintf '%s\\n' '{}'\nexec sleep 60\n", line("move 100 100\nhold mouse left\n"), line("move 300 200\npress a\n")));
    shared.lock().await.config.claude_bin = Some(cli.bin.clone());
    let mut events = shared.lock().await.events_tx.subscribe();
    assert!(start_prompt_turn(&shared, "arrasta isso".into(), None, None).await.ok);
    let held = async {
        while sent(&seen, "pointer_button") == 0 {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), held).await.expect("the button goes down");
    let before = inputs(&seen);
    shut(&ALL);
    let ended = tokio::time::timeout(Duration::from_secs(20), async {
        while shared.lock().await.lease.is_some() || shared.lock().await.turn_open {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });
    if ended.await.is_err() {
        let _ = dispatch_request(ClientRequest::Stop, &shared).await;
        panic!("it goes on with the machine shut");
    }
    let _ = finished(&mut events).await;
    // What lets go may still go out, and nothing else.
    let after: Vec<Value> = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input" && r["ops"] != json!([])).skip(before).cloned().collect();
    assert!(after.iter().all(|r| r["ops"].to_string().contains("\"pressed\":false")), "{after:?}");
    assert!(shared.lock().await.lease.is_none());
    shut(&[]);
    STANDS_IN.set(false);
}

#[tokio::test]
async fn it_does_not_come_on_before_the_user_read_what_goes_to_the_ai() {
    shut(&ALL);
    let on = json!({ "enabled": true, "enabled_for": SAFETY_VERSION, "default_mode": "guide" }).to_string();
    for (name, text) in [("on", on.as_str()), ("older-text", &on.replace('}', &format!(",\"told\":{}}}", TOLD + 1))), ("new", "{}")] {
        let (shared, file) = started_with(&format!("only-looks-told-{name}"), text);
        let is_off = async |when: &str| {
            let st = shared.lock().await;
            assert!(!st.config.enabled && !st.switch.is_on() && st.status.has_to_tell, "{name} {when}");
            assert!(still_shareable(&WmState::default(), &st.config).is_err(), "{name} {when}: no picture");
        };
        is_off("at the start").await;
        assert_ne!(saved(&file)["enabled"], true, "{name}: lume-comp reads it there");
        assert_eq!(shared.lock().await.status.off_notice.as_deref(), (name != "new").then_some(TELL_FIRST), "{name}");
        let read = |told| ClientRequest::Understood { told };
        let mut config = shared.lock().await.config.clone();
        (config.told, config.enabled) = (Some(TOLD), true);
        // Nobody says it for the user, and no other text counts.
        for (peer, ask) in [(Peer::Other, read(TOLD)), (Peer::Model, read(TOLD)), (Peer::NewHud, read(TOLD)), (Peer::Hud, read(TOLD + 1)), (Peer::Hud, ClientRequest::UpdateConfig { config })] {
            let reply = asks_as(&shared, peer, &ask).await;
            assert!(!reply.ok || matches!(ask, ClientRequest::UpdateConfig { .. }), "{name} {peer:?}");
            assert_eq!(asks_as(&shared, Peer::Hud, &ClientRequest::SetControl { on: true }).await.error.as_deref(), Some(TELL_FIRST), "{name}");
            is_off("nobody read it").await;
        }
        assert!(asks_as(&shared, Peer::Hud, &read(TOLD)).await.ok);
        assert!(!shared.lock().await.config.enabled, "{name}: to read is not to turn it on");
        assert!(asks_as(&shared, Peer::Hud, &ClientRequest::SetControl { on: true }).await.ok);
        for shared in [shared, restarted(&file)] {
            let st = shared.lock().await;
            assert_eq!((st.config.enabled, st.status.has_to_tell, st.mode()), (true, false, DiveMode::Guide), "{name}");
        }
    }
    // a file that cannot be read is no yes
    let (shared, _) = started_with("only-looks-told-broken", "{ \"told\": 1, \"enabled\": tr");
    assert!(!asks_as(&shared, Peer::Hud, &ClientRequest::Understood { told: TOLD }).await.ok);
    assert!(!shared.lock().await.config.enabled && shared.lock().await.mode() == DiveMode::Guide);
    shut(&[]);
}

#[tokio::test]
async fn nothing_private_is_on_a_picture_where_it_only_looks() {
    let config = DiveConfig { told: Some(TOLD), ..DiveConfig::default() };
    let mut wm = alone("1", "firefox", PLACE);
    let mut vault = window("2", "org.keepassxc.KeePassXC", (0, 0, 300, 200), false);
    wm.windows.push(vault.clone());
    assert!(still_shareable(&wm, &config).is_ok(), "one behind is for the user, where the Dive may act");
    shut(&ALL);
    assert!(still_shareable(&wm, &config).unwrap_err().contains("KeePassXC"));
    vault.minimized = true;
    wm.windows[1] = vault;
    assert!(still_shareable(&wm, &config).is_ok(), "away");
    // the screen is locked, or nobody answers
    for (kind, open) in [("ok", true), ("comp25", true), ("refused: session locked", false)] {
        let (sock, _) = fake_comp(&format!("only-looks-open-{}", kind.len()), kind);
        assert_eq!(crate::onde::is_open(&sock).await.is_ok(), open, "{kind}");
    }
    assert!(crate::onde::is_open(Path::new("/dev/null/nobody")).await.is_err());
    shut(&[]);
}

/// The lume-comp of the user is older than this Dive, and to look needs nothing of it.
#[tokio::test]
async fn an_older_lume_comp_is_enough_to_look() {
    for (locks, on) in [(&ALL[..], true), (&[][..], false)] {
        shut(locks);
        for kind in ["comp25", "comp26"] {
            let name = format!("only-looks-{kind}-{on}");
            let (shared, _) = started_with(&name, &json!({ "told": TOLD }).to_string());
            let (sock, seen) = fake_comp(&name, kind);
            shared.lock().await.comp = LumeCompBackend::with_socket(&sock);
            assert_eq!(dispatch_request(ClientRequest::SetControl { on: true }, &shared).await.ok, on, "{kind}");
            if on {
                let (tell, heard) = lume_wm::dive_feed();
                let hears = tokio::spawn({
                    let shared = Arc::clone(&shared);
                    async move { listen(&shared, heard).await }
                });
                tell.tell(DiveStreamEvent::State(alone("1", "firefox", PLACE)));
                let hears_it = async {
                    while shared.lock().await.deaf {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                };
                tokio::time::timeout(Duration::from_secs(5), hears_it).await.expect("it hears the windows");
                assert!(shared.lock().await.config.enabled, "{kind}: and it stays on");
                hears.abort();
            }
            assert_eq!(asked_to_act(&seen), Vec::<Value>::new());
        }
    }
    shut(&[]);
}

#[tokio::test]
async fn nobody_opens_the_microphone_where_it_only_looks() {
    let (sock, _) = fake_comp("only-looks-voice", "ok");
    let shared = acting(&sock);
    assert!(crate::onde::may_hear().is_ok());
    {
        let mut st = shared.lock().await;
        (st.status.voice_reply, st.voice_ready) = (true, true);
    }
    shut(&ALL);
    shared.lock().await.config.told = Some(TOLD);
    for ask in [ClientRequest::VoiceStart, ClientRequest::VoiceToggle] {
        assert_eq!(dispatch_request(ask, &shared).await.error.as_deref(), Some(VOICE_OFF));
    }
    spawn_tts_if_enabled(&shared, "oi".into()).await;
    let st = shared.lock().await;
    assert!(!st.status.voice_listening && st.voice_stop.is_none() && st.tts_cancel.is_none());
    assert_eq!(crate::onde::why_not("x"), ONLY_LOOKS);
    shut(&[]);
}
