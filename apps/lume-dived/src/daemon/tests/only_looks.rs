// SPDX-License-Identifier: GPL-3.0-or-later
//! On a machine that nobody let the Dive act on, it only looks and talks, and it does not look before the user read where that goes.

use super::*;
use crate::direct::tests::{STANDS_IN, writes};
use crate::onde::{AWAY, NOT_HERE, ONLY_LOOKS, SENT_NOTHING, SHUT, TELL_FIRST};
use lume_dive_core::protocol::Accessibility;

const ALL: [Lock; 3] = [Lock::Brake, Lock::Mode, Lock::Kept];

fn shut(locks: &[Lock]) {
    SHUT.set(locks.to_vec());
}

/// A picture with something in it: without one a long request says nothing to the model.
fn taken() -> crate::capture::CapturedFrame {
    crate::capture::CapturedFrame { mime_type: "image/jpeg".into(), base64: "Rm90bw==".into(), ..blank() }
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
#[test]
fn one_lock_is_enough_and_without_any_each_way_acts() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::one_lock_is_enough_and_without_any_each_way_acts", one_lock_is_enough_and_without_any_each_way_acts_now);
}

async fn one_lock_is_enough_and_without_any_each_way_acts_now() {
    for way in [Way::Steps, Way::Window, Way::Words, Way::Direct, Way::Planned] {
        assert!(!asks_by(way, &[]).await.is_empty(), "{way:?} acts where it may");
        for locks in [&[Lock::Brake][..], &[Lock::Mode], &[Lock::Kept], &ALL] {
            assert_eq!(asks_by(way, locks).await, Vec::<Value>::new(), "{way:?} with {locks:?}");
        }
    }
    shut(&[]);
}

#[test]
fn neither_the_window_nor_the_file_nor_a_restart_turns_on_what_acts() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::neither_the_window_nor_the_file_nor_a_restart_turns_on_what_acts", neither_the_window_nor_the_file_nor_a_restart_turns_on_what_acts_now);
}

async fn neither_the_window_nor_the_file_nor_a_restart_turns_on_what_acts_now() {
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
#[test]
fn a_machine_that_shuts_in_the_middle_lets_go_of_what_is_held() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::a_machine_that_shuts_in_the_middle_lets_go_of_what_is_held", a_machine_that_shuts_in_the_middle_lets_go_of_what_is_held_now);
}

async fn a_machine_that_shuts_in_the_middle_lets_go_of_what_is_held_now() {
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

#[test]
fn it_does_not_come_on_before_the_user_read_what_goes_to_the_ai() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::it_does_not_come_on_before_the_user_read_what_goes_to_the_ai", it_does_not_come_on_before_the_user_read_what_goes_to_the_ai_now);
}

async fn it_does_not_come_on_before_the_user_read_what_goes_to_the_ai_now() {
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

#[test]
fn nothing_private_is_on_a_picture_where_it_only_looks() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::nothing_private_is_on_a_picture_where_it_only_looks", nothing_private_is_on_a_picture_where_it_only_looks_now);
}

async fn nothing_private_is_on_a_picture_where_it_only_looks_now() {
    let config = DiveConfig { told: Some(TOLD), ..DiveConfig::default() };
    assert!(config.keep_pictures && crate::onde::keeps_pictures(&config));
    let mut wm = alone("1", "firefox", PLACE);
    let mut vault = window("2", "org.keepassxc.KeePassXC", (0, 0, 300, 200), false);
    wm.windows.push(vault.clone());
    assert!(still_shareable(&wm, &config).is_ok(), "one behind is for the user, where the Dive may act");
    shut(&ALL);
    assert!(still_shareable(&wm, &config).unwrap_err().contains("KeePassXC"));
    // whatever the file lists
    let emptied = DiveConfig { blocked_app_ids: Vec::new(), ..config.clone() };
    assert!(still_shareable(&wm, &emptied).unwrap_err().contains("KeePassXC"));
    // the vault of a browser is a page of it
    for (title, private) in [("Cofre | Bitwarden Web", true), ("Senhas.kdbx", true), ("1Password", true), ("Senhas e Chaves", true), ("Notícias", false)] {
        let mut wm = alone("1", "firefox", PLACE);
        wm.windows.push(WmWindow { title: title.into(), ..window("2", "chromium", (0, 0, 300, 200), false) });
        assert_eq!(still_shareable(&wm, &emptied).is_err(), private, "{title}");
        assert_eq!(crate::onde::told_of(wm.clone(), &emptied).windows.len(), if private { 1 } else { 2 }, "{title}");
        // The file only adds to it.
        let more = DiveConfig { blocked_app_ids: vec!["notícias".into()], ..config.clone() };
        assert!(still_shareable(&wm, &more).is_err(), "{title}");
        shut(&[]);
        assert!(still_shareable(&wm, &config).is_ok(), "{title}: where it may act only the program counts");
        shut(&ALL);
    }
    // the phone and the tablet: by the program, by the title of who shows them without a name, and a page about one is no screen of it
    for (app, title, private) in [
        ("scrcpy", "SM-S908E", true),
        ("com.genymobile.scrcpy", "Tab S7 Lite", true),
        ("", "Galaxy S22 Ultra", true),
        ("", "Tab S7 Lite", true),
        ("org.lumeos.Mirror", "S22", true),
        ("lume-sidecar", "Tablet", true),
        ("chromium", "Galaxy S22 Ultra: preço e ficha", false),
    ] {
        let mut wm = alone("1", "firefox", PLACE);
        wm.windows.push(WmWindow { title: title.into(), ..window("2", app, (0, 0, 300, 200), false) });
        assert_eq!(still_shareable(&wm, &emptied).is_err(), private, "{app}: {title}");
        assert_eq!(crate::onde::told_of(wm, &emptied).windows.len(), if private { 1 } else { 2 }, "{app}: {title}");
    }
    vault.minimized = true;
    wm.windows[1] = vault;
    assert!(still_shareable(&wm, &config).is_ok(), "away");
    assert_eq!(crate::onde::told_of(wm.clone(), &config).windows.len(), 1, "and its title is not told either");
    assert!(still_shareable(&WmState::default(), &config).is_err(), "nobody said which windows there are");
    assert!(!crate::onde::keeps_pictures(&config), "whatever the file says");
    // the screen is locked, or nobody answers
    for (kind, open, given) in [("ok", true, false), ("comp25", true, true), ("refused: session locked", false, false), ("invalid request: unknown variant `dive_acquire`", false, false), ("refused: the turn is over now", false, false)] {
        let (sock, seen) = fake_comp(&format!("only-looks-open-{}", kind.len()), kind);
        assert_eq!(crate::onde::is_open(&sock).await.is_ok(), open, "{kind}");
        // One that is given takes the place of another, and lume-comp tells everybody of each: only one of before `dive_turn` gives it.
        for _ in 0..if given { 200 } else { 10 } {
            if seen.lock().unwrap().iter().any(|r| r["op"] == "can_act_over") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let asked = seen.lock().unwrap().clone();
        assert!(asked[0]["turn"] == lume_wm::lume_comp::ONLY_ASKS && asked[0]["mode"] == "guide", "{kind}: {asked:?}");
        assert_eq!(asked.iter().any(|r| r["op"] == "can_act_over"), given, "{kind}: and it is given back");
    }
    assert!(crate::onde::is_open(Path::new("/dev/null/nobody")).await.is_err());
    let mute = std::env::temp_dir().join(format!("lume-dived-mute-comp-{}.sock", std::process::id()));
    let _ = fs::remove_file(&mute);
    let _mute = UnixListener::bind(&mute).unwrap();
    assert!(crate::onde::is_open(&mute).await.is_err(), "it takes the question and says nothing");
    let _ = fs::remove_file(&mute);
    shut(&[]);
}

/// The window says nothing of what it shows: the program that runs does. One that nobody can read of goes by what the window says.
#[test]
fn a_window_with_another_title_is_told_by_its_program() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::a_window_with_another_title_is_told_by_its_program", a_window_with_another_title_is_told_by_its_program_now);
}

async fn a_window_with_another_title_is_told_by_its_program_now() {
    let dir = std::env::temp_dir().join(format!("lume-dived-programs-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let config = DiveConfig { told: Some(TOLD), blocked_app_ids: Vec::new(), ..DiveConfig::default() };
    for (program, private) in [("scrcpy", true), ("lume-mirror", true), ("lume-sidecar", true), ("keepassxc", true), ("caderno", false)] {
        let at = dir.join(program);
        crate::model_cli::tests::program_at(&at, "/bin/sleep");
        let mut runs = idles(&at).await;
        let mut wm = alone("1", "firefox", PLACE);
        wm.windows.push(WmWindow { title: "Sala".into(), pid: runs.id(), ..window("2", "org.example.Sala", (0, 0, 300, 200), false) });
        shut(&ALL);
        let (goes, told) = (still_shareable(&wm, &config).is_ok(), crate::onde::told_of(wm.clone(), &config).windows.len());
        shut(&[]);
        let acts = still_shareable(&wm, &config).is_ok();
        let _ = (runs.kill(), runs.wait());
        assert_eq!((goes, told), (!private, if private { 1 } else { 2 }), "{program}");
        assert!(acts, "{program}: where it may act only the window in front counts");
        // it is gone, so nobody can say what it was
        shut(&ALL);
        assert!(still_shareable(&wm, &config).is_ok(), "{program}");
        wm.windows[1].title = "Galaxy S22 Ultra".into();
        assert!(still_shareable(&wm, &config).is_err(), "{program}: the title still counts");
        shut(&[]);
    }
    let _ = fs::remove_dir_all(&dir);
}

/// The lume-comp of the user is older than this Dive, and to look needs nothing of it.
#[test]
fn an_older_lume_comp_is_enough_to_look() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::an_older_lume_comp_is_enough_to_look", an_older_lume_comp_is_enough_to_look_now);
}

async fn an_older_lume_comp_is_enough_to_look_now() {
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

/// The user lets it act on their own computer: that opens no more than what acts. All that a machine of tests is let off is held there.
#[test]
fn where_the_user_lets_it_act_all_that_is_theirs_is_kept_as_before() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::where_the_user_lets_it_act_all_that_is_theirs_is_kept_as_before", where_the_user_lets_it_act_all_that_is_theirs_is_kept_as_before_now);
}

async fn where_the_user_lets_it_act_all_that_is_theirs_is_kept_as_before_now() {
    use crate::onde::{LET, is_for_tests, may_act};
    assert!(may_act() && is_for_tests());
    LET.set(true);
    assert!(may_act() && !is_for_tests(), "it may act, and it is no machine of tests");
    assert_eq!((crate::onde::mode(Lock::Kept, DiveMode::Act), crate::onde::why_not("x")), (DiveMode::Act, "x"));
    let (sock, _) = fake_comp("let-to-act-keeps", "ok");
    let shared = acting(&sock);
    assert!(!shared.lock().await.status.only_looks_here);
    // what goes to the AI
    let config = DiveConfig { told: Some(TOLD), ..DiveConfig::default() };
    let mut wm = alone("1", "firefox", PLACE);
    wm.windows.push(window("2", "org.keepassxc.KeePassXC", (0, 0, 300, 200), false));
    assert!(still_shareable(&wm, &config).unwrap_err().contains("KeePassXC"));
    assert_eq!(crate::onde::told_of(wm, &config).windows.len(), 1);
    assert!(crate::onde::has_to_tell(&DiveConfig { told: None, ..config.clone() }), "and only once the user read of it");
    assert!(crate::onde::may_help().is_err() && crate::onde::may_send(None, &config).await.is_err());
    crate::onde::AWAY.set(true);
    assert!(crate::onde::is_open(&sock).await.is_err(), "a locked screen");
    crate::onde::AWAY.set(false);
    let cache = shared.lock().await.screen_cache.clone();
    cache.store(taken()).await;
    assert!(cache.get_fresh(Duration::from_secs(60)).await.is_none(), "no picture of before");
    assert!(crate::onde::other_ai(&DiveConfig { engine: DiveEngine::Gemini, ..config.clone() }).is_some());
    // what is heard, and what is written down
    assert!(crate::onde::may_hear().is_err());
    assert!(!crate::onde::keeps_pictures(&config));
    crate::trace::tests::noted();
    crate::trace::emit("x", json!({ "text": "abacaxi" }));
    assert!(!crate::trace::tests::noted().concat().contains("abacaxi"));
    // who may ask
    let ask = ClientRequest::Prompt { text: "oi".into(), mode: None, engine: None };
    assert!(Peer::Other.refusal(&ask).is_some() && Peer::Hud.refusal(&ask).is_none());
    LET.set(false);
    assert!(Peer::Other.refusal(&ask).is_none());
}

#[test]
fn nobody_opens_the_microphone_where_it_only_looks() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::nobody_opens_the_microphone_where_it_only_looks", nobody_opens_the_microphone_where_it_only_looks_now);
}

async fn nobody_opens_the_microphone_where_it_only_looks_now() {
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

/// Both ways to the model, with a vault behind the window in front, in sight or away: what it was asked is all that it got.
#[test]
fn with_a_private_window_in_sight_nothing_goes_to_the_model() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::with_a_private_window_in_sight_nothing_goes_to_the_model", with_a_private_window_in_sight_nothing_goes_to_the_model_now);
}

async fn with_a_private_window_in_sight_nothing_goes_to_the_model_now() {
    const TITLE: &str = "cofre-da-ana Bitwarden";
    const KEEPASS: &str = "org.keepassxc.KeePassXC";
    for (way, prompt) in [("short", "o que tem nessa tela?"), ("long", "compara os dois projetos")] {
        for (place, app, locks, minimized, goes) in [
            ("sight", KEEPASS, &ALL[..], false, false),
            ("page", "chromium", &ALL, false, false),
            ("phone", "scrcpy", &ALL, false, false),
            ("away", KEEPASS, &ALL, true, true),
            ("page-away", "chromium", &ALL, true, true),
            ("open", KEEPASS, &[], false, true),
        ] {
            shut(locks);
            let name = format!("only-looks-vault-{way}-{place}");
            let mut wm = alone("1", "firefox", PLACE);
            wm.windows.push(WmWindow { title: TITLE.into(), minimized, ..window("2", app, (0, 0, 300, 200), false) });
            let (sock, _) = fake_comp_showing(&name, "ok", vec![Some(wm.clone())]);
            let shared = acting(&sock);
            let (cli, heard) = listening(&name, r#"printf '%s\n' '{"type":"result","result":"{\"say\":\"Pronto.\",\"done\":true}"}'"#);
            {
                let mut st = shared.lock().await;
                (st.wm_state, st.config.told, st.config.claude_bin) = (wm, Some(TOLD), Some(cli.bin.clone()));
                st.status.mode = DiveMode::Guide;
                // An old file lists none.
                st.config.blocked_app_ids.clear();
            }
            crate::capture::PICTURE.set(Some(taken()));
            let mut events = shared.lock().await.events_tx.subscribe();
            assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok, "{name}");
            let (_, summary) = finished(&mut events).await;
            let got = fs::read_to_string(&heard).unwrap_or_default();
            assert_eq!(!got.is_empty(), goes, "{name}: {summary}: {got}");
            assert_eq!(summary.contains("gerenciador de senhas"), !goes, "{name}: {summary}");
            assert!(goes || summary == SENT_NOTHING || summary.starts_with("Parei"), "{name}: {summary}");
            assert!(goes || summary.contains("celular"), "{name}: {summary}");
            // Where the Dive may act it is told of it, to leave it alone.
            assert_eq!(got.contains(TITLE), place == "open", "{name}");
            // What the tools say to a model goes by the same rule.
            let told = dispatch_request(ClientRequest::McpContext { include_a11y: false }, &shared).await;
            assert_eq!(told.ok, goes, "{name}");
            assert_eq!(serde_json::to_string(&told).unwrap().contains(TITLE), place == "open", "{name}");
        }
    }
    shut(&[]);
}

/// An answer about a screen that nobody saw would be a guess: nothing goes to the model, and the user reads why.
#[test]
fn without_a_picture_nothing_is_asked() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::without_a_picture_nothing_is_asked", without_a_picture_nothing_is_asked_now);
}

async fn without_a_picture_nothing_is_asked_now() {
    use crate::capture::{CAMERA_FAILS, PICTURE};
    const NO_GRIM: &str = "failed to spawn grim: No such file or directory (os error 2)";
    shut(&ALL);
    for (way, prompt) in [("short", "o que tem nessa tela?"), ("long", "compara os dois projetos")] {
        for (what, fails, shares, reads) in
            [("off", None, false, "olhar a tela está desligado"), ("grim", Some(NO_GRIM), true, "falta o programa grim"), ("late", Some("screen capture timed out (grim)"), true, "consegui ver a tela")]
        {
            let name = format!("only-looks-unseen-{way}-{what}");
            let (sock, _) = fake_comp(&name, "ok");
            let shared = acting(&sock);
            let (cli, heard) = listening(&name, r#"printf '%s\n' '{"type":"result","result":"{\"say\":\"Pronto.\",\"done\":true}"}'"#);
            {
                let mut st = shared.lock().await;
                (st.config.told, st.config.claude_bin, st.status.mode) = (Some(TOLD), Some(cli.bin.clone()), DiveMode::Guide);
                st.config.share_pictures = shares;
            }
            PICTURE.set(Some(taken()));
            CAMERA_FAILS.set(fails);
            let mut events = shared.lock().await.events_tx.subscribe();
            assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok, "{name}");
            let (ok, summary) = finished(&mut events).await;
            let got = fs::read_to_string(&heard).unwrap_or_default();
            println!("{name}: the user reads «{summary}», and the model got {} bytes", got.len());
            assert!(!ok && got.is_empty() && summary.contains(reads), "{name}: {ok}: {summary}: {got}");
            CAMERA_FAILS.set(None);
        }
    }
    shut(&[]);
}

#[test]
fn without_the_windows_of_before_and_after_there_is_no_picture() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::without_the_windows_of_before_and_after_there_is_no_picture", without_the_windows_of_before_and_after_there_is_no_picture_now);
}

async fn without_the_windows_of_before_and_after_there_is_no_picture_now() {
    crate::capture::PICTURE.set(Some(taken()));
    let config = DiveConfig { told: Some(TOLD), ..DiveConfig::default() };
    let wm = alone("1", "firefox", PLACE);
    for (locks, comes) in [(&[][..], true), (&ALL[..], false)] {
        shut(locks);
        let nobody = LumeCompBackend::with_socket("/dev/null/nobody");
        assert_eq!(picture_of_now(&nobody, &Arrivals::default(), &wm, &config, None, None).await.is_ok(), comes);
    }
    let (sock, _) = fake_comp_showing("only-looks-both", "ok", vec![Some(wm.clone())]);
    assert!(picture_of_now(&LumeCompBackend::with_socket(&sock), &Arrivals::default(), &wm, &config, None, None).await.is_ok());
    shut(&[]);
}

/// lume-comp takes a window off its list before it is done drawing it. The Dive itself tells the user to minimize a vault and ask again.
#[tokio::test]
async fn a_picture_waits_until_a_private_window_that_went_away_is_drawn_no_more() {
    use crate::capture::{AFTER_SHOT, FADES_FOR, PICTURE};
    shut(&ALL);
    let with = |other: Option<WmWindow>| {
        let mut wm = alone("1", "firefox", PLACE);
        wm.workspaces = [1, 2].map(|id| lume_wm::WmWorkspace { id, active: id == 1, ..Default::default() }).into();
        wm.windows[0].workspace_id = 1;
        wm.windows.extend(other);
        wm
    };
    let vault = || WmWindow { workspace_id: 1, ..window("2", "org.keepassxc.KeePassXC", (0, 0, 300, 200), false) };
    let page = || WmWindow { workspace_id: 1, ..window("2", "chromium", (0, 0, 300, 200), false) };
    for (name, before, after, waits) in [
        ("closed", vault(), None, true),
        ("minimized", vault(), Some(WmWindow { minimized: true, ..vault() }), true),
        ("on-another-desktop", vault(), Some(WmWindow { workspace_id: 2, ..vault() }), true),
        ("only-the-picture-knows", vault(), None, true),
        ("nothing-private", page(), None, false),
    ] {
        let (sock, _) = fake_comp_showing(&format!("only-looks-fades-{name}"), "ok", vec![Some(with(after.clone()))]);
        let shared = acting(&sock);
        shared.lock().await.config.told = Some(TOLD);
        update_wm_state(&mut *shared.lock().await, with(Some(before)));
        // The request itself is the first to hear that it is gone, or even the picture.
        assert!(name == "only-the-picture-knows" || refresh_windows(&shared).await, "{name}");
        let went = Instant::now();
        PICTURE.set(Some(taken()));
        let shot = std::rc::Rc::new(std::cell::Cell::new(None));
        let at = std::rc::Rc::clone(&shot);
        AFTER_SHOT.set(Some(Box::new(move || at.set(Some(Instant::now())))));
        let (comp, arrivals, wm, config) = {
            let st = shared.lock().await;
            (st.comp.clone(), st.arrivals.clone(), st.wm_state.clone(), st.config.clone())
        };
        assert!(picture_of_now(&comp, &arrivals, &wm, &config, None, None).await.is_ok(), "{name}");
        let after = shot.get().unwrap().duration_since(went);
        assert_eq!(after >= FADES_FOR - Duration::from_millis(50), waits, "{name}: {after:?}");
        // Once it is gone nobody waits again.
        let again = Instant::now();
        assert!(picture_of_now(&comp, &arrivals, &wm, &config, None, None).await.is_ok(), "{name}");
        assert!(again.elapsed() < FADES_FOR / 2, "{name}: {:?}", again.elapsed());
    }
    // It comes back while the picture waits for it: there is none.
    let (sock, _) = fake_comp_showing("only-looks-fades-back", "ok", vec![Some(with(Some(vault())))]);
    let shared = acting(&sock);
    shared.lock().await.config.told = Some(TOLD);
    let gone = with(None);
    {
        let mut st = shared.lock().await;
        update_wm_state(&mut st, with(Some(vault())));
        update_wm_state(&mut st, gone.clone());
    }
    let (comp, arrivals, config) = {
        let st = shared.lock().await;
        (st.comp.clone(), st.arrivals.clone(), st.config.clone())
    };
    let refused = picture_of_now(&comp, &arrivals, &gone, &config, None, None).await;
    assert!(refused.unwrap_err().contains("KeePassXC"));
    AFTER_SHOT.set(None);
    shut(&[]);
}

/// The user reads why nothing happens yet, and a stop does not wait for it. The same when lume-comp was not heard for a while: nobody
/// knows what was there.
#[tokio::test]
async fn the_wait_for_a_private_window_is_told_and_a_stop_ends_it() {
    use crate::capture::{AFTER_SHOT, FADES_FOR, PICTURE};
    use crate::doing::{FOR_THE_PRIVATE, WAIT};
    shut(&ALL);
    for (way, prompt) in [("short", "o que tem nessa tela?"), ("long", "compara os dois projetos")] {
        for (what, stops) in [("vault", false), ("unheard", false), ("vault", true), ("nothing", false)] {
            let name = format!("only-looks-fades-{way}-{what}-{stops}");
            let (sock, _) = fake_comp(&name, "ok");
            let shared = acting(&sock);
            let (cli, heard) = listening(&name, r#"printf '%s\n' '{"type":"result","result":"{\"say\":\"Pronto.\",\"done\":true}"}'"#);
            {
                let mut st = shared.lock().await;
                (st.config.told, st.config.claude_bin, st.status.mode) = (Some(TOLD), Some(cli.bin.clone()), DiveMode::Guide);
            }
            PICTURE.set(Some(taken()));
            let is_shot = std::rc::Rc::new(std::cell::Cell::new(false));
            let shoots = std::rc::Rc::clone(&is_shot);
            AFTER_SHOT.set(Some(Box::new(move || shoots.set(true))));
            let mut events = shared.lock().await.events_tx.subscribe();
            match what {
                "vault" => [true, false].map(|is_in_sight| shared.try_lock().unwrap().arrivals.private(is_in_sight)).into_iter().collect(),
                "unheard" => shared.lock().await.arrivals.lost(),
                _ => {}
            }
            let began = Instant::now();
            assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok, "{name}");
            let mut told = false;
            loop {
                let event = tokio::time::timeout(Duration::from_secs(20), events.recv()).await.expect("the turn ends").unwrap();
                match event {
                    DaemonEvent::StepLog { step } if step.kind == WAIT && step.detail == FOR_THE_PRIVATE => {
                        told = true;
                        assert!(!heard.exists(), "{name}: nothing went out yet");
                        if stops {
                            assert!(dispatch_request(ClientRequest::Stop, &shared).await.ok, "{name}");
                        }
                    }
                    DaemonEvent::TurnFinished { .. } => break,
                    _ => {}
                }
            }
            let took = began.elapsed();
            assert_eq!(told, what != "nothing", "{name}");
            if stops {
                assert!(took < FADES_FOR, "{name}: {took:?}");
                tokio::time::sleep(FADES_FOR * 2).await;
            } else if told {
                assert!(took >= FADES_FOR - Duration::from_millis(50), "{name}: {took:?}");
            }
            assert_eq!((heard.exists(), is_shot.get()), (!stops, !stops), "{name}");
        }
    }
    // A model at work asks for another one.
    let (sock, _) = fake_comp("only-looks-fades-tool", "ok");
    let shared = acting(&sock);
    shared.lock().await.config.told = Some(TOLD);
    for stops in [true, false] {
        let is_shot = std::rc::Rc::new(std::cell::Cell::new(false));
        let shoots = std::rc::Rc::clone(&is_shot);
        AFTER_SHOT.set(Some(Box::new(move || shoots.set(true))));
        shared.lock().await.arrivals.lost();
        let stop = async {
            tokio::time::sleep(Duration::from_millis(100)).await;
            if stops {
                assert!(Box::pin(dispatch_request(ClientRequest::Stop, &shared)).await.ok);
            }
        };
        let (look, ()) = tokio::join!(Box::pin(dispatch_request(a_look(), &shared)), stop);
        assert_eq!((look.ok, is_shot.get()), (!stops, !stops), "{stops}: {:?}", look.error);
    }
    AFTER_SHOT.set(None);
    shut(&[]);
}

/// The name in the notice is of the one AI that answers.
#[test]
fn it_does_not_come_on_for_another_ai() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::it_does_not_come_on_for_another_ai", it_does_not_come_on_for_another_ai_now);
}

async fn it_does_not_come_on_for_another_ai_now() {
    shut(&ALL);
    let on = json!({ "enabled": true, "enabled_for": SAFETY_VERSION, "told": TOLD, "engine": "gemini" }).to_string();
    let (shared, _) = started_with("only-looks-ai", &on);
    let why = shared.lock().await.status.off_notice.clone().unwrap();
    assert!(!shared.lock().await.config.enabled && why.contains("Claude"), "{why}");
    let click = || ClientRequest::SetControl { on: true };
    assert_eq!(dispatch_request(click(), &shared).await.error.as_deref(), Some(why.as_str()));
    assert!(dispatch_request(ClientRequest::SetEngine { engine: DiveEngine::Claude }, &shared).await.ok);
    assert!(dispatch_request(click(), &shared).await.ok);
    let config = DiveConfig { engine: DiveEngine::Gemini, ..shared.lock().await.config.clone() };
    for ask in [ClientRequest::SetEngine { engine: DiveEngine::Gemini }, ClientRequest::UpdateConfig { config }] {
        assert_eq!(dispatch_request(ask, &shared).await.error.as_deref(), Some(why.as_str()));
        assert_eq!(shared.lock().await.config.engine, DiveEngine::Claude);
    }
    shut(&[]);
}

/// The button of the window that changes the AI asks for this, with the settings as the window has them.
#[test]
fn to_change_the_ai_turns_nothing_on_and_changes_nothing_else() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::to_change_the_ai_turns_nothing_on_and_changes_nothing_else", to_change_the_ai_turns_nothing_on_and_changes_nothing_else_now);
}

async fn to_change_the_ai_turns_nothing_on_and_changes_nothing_else_now() {
    shut(&ALL);
    let old = json!({ "engine": "gemini", "voice_language": "pt", "blocked_app_ids": ["meu-banco"], "keep_pictures": false }).to_string();
    let (shared, file) = started_with("only-looks-changes-ai", &old);
    let _ = dispatch_request(ClientRequest::GetStatus, &shared).await;
    let _ = dispatch_request(ClientRequest::SetControl { on: true }, &shared).await;
    assert_eq!(fs::read_to_string(&file).unwrap(), old, "without the click the file is as it was");
    let was = shared.lock().await.config.clone();
    let config = DiveConfig { engine: DiveEngine::Claude, ..was.clone() };
    assert!(dispatch_request(ClientRequest::UpdateConfig { config }, &shared).await.ok);
    let now = saved(&file);
    assert_eq!(now["engine"], "claude");
    assert!(now["enabled"] != true && now["told"].is_null() && !shared.lock().await.config.enabled, "{now}");
    let mut before = serde_json::to_value(&was).unwrap();
    before["engine"] = json!("claude");
    assert_eq!(serde_json::to_value(DiveConfig::load_from(&file)).unwrap(), before, "and the rest says what it said");
    assert_eq!(dispatch_request(ClientRequest::SetControl { on: true }, &shared).await.error.as_deref(), Some(TELL_FIRST), "the user still has to read");
    // One that was on for the other AI says why it is off, and no longer than that is so.
    let on = json!({ "enabled": true, "enabled_for": SAFETY_VERSION, "told": TOLD, "engine": "gemini" }).to_string();
    let (shared, _) = started_with("only-looks-changed-ai", &on);
    let config = DiveConfig { engine: DiveEngine::Claude, ..shared.lock().await.config.clone() };
    assert!(shared.lock().await.status.off_notice.is_some());
    assert!(dispatch_request(ClientRequest::UpdateConfig { config }, &shared).await.ok);
    assert_eq!(shared.lock().await.status.off_notice, None);
    shut(&[]);
}

/// What the Dive turned on goes off with it, and what others need stays.
#[test]
fn accessibility_goes_off_with_the_dive_that_turned_it_on() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::accessibility_goes_off_with_the_dive_that_turned_it_on", accessibility_goes_off_with_the_dive_that_turned_it_on_now);
}

async fn accessibility_goes_off_with_the_dive_that_turned_it_on_now() {
    use crate::a11y::State;
    use crate::a11y::tests::{NOW, READER};
    let off = State { enabled: false, setting: Some(false) };
    let on = State { enabled: true, setting: Some(true) };
    shut(&ALL);
    for (name, was, reader, then) in [("ours", off, false, off), ("theirs", on, false, on), ("reader", off, true, on)] {
        (NOW.set(Some(was)), READER.set(Some(false)));
        let (shared, _) = started_with(&format!("only-looks-a11y-{name}"), &json!({ "told": TOLD }).to_string());
        shared.lock().await.config.claude_bin = Some(FakeCli::mute(&format!("only-looks-a11y-{name}")).bin);
        for turns_on in [true, false] {
            assert!(dispatch_request(ClientRequest::SetControl { on: turns_on }, &shared).await.ok);
            tokio::time::sleep(Duration::from_millis(200)).await;
            if turns_on {
                assert_eq!(NOW.get(), Some(on), "{name}");
                READER.set(Some(reader));
            }
        }
        assert_eq!(NOW.get(), Some(then), "{name}");
        assert!(!matches!(shared.lock().await.status.accessibility, Some(Accessibility::StillOn)), "{name}");
    }
    shut(&[]);
}

/// Killed with the Dive on, it left its note: the next start with the Dive off gives accessibility back, and no start in between takes what
/// it finds on for what was there before.
#[test]
fn accessibility_goes_off_at_the_next_start_after_a_crash() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::accessibility_goes_off_at_the_next_start_after_a_crash", accessibility_goes_off_at_the_next_start_after_a_crash_now);
}

async fn accessibility_goes_off_at_the_next_start_after_a_crash_now() {
    use crate::a11y::State;
    use crate::a11y::tests::{NOW, READER};
    let off = State { enabled: false, setting: Some(false) };
    let on = State { enabled: true, setting: Some(true) };
    shut(&ALL);
    (NOW.set(Some(off)), READER.set(Some(false)));
    let (shared, file) = started_with("only-looks-crash", &json!({ "told": TOLD }).to_string());
    let note = crate::a11y::note_beside(&file);
    shared.lock().await.config.claude_bin = Some(FakeCli::mute("only-looks-crash").bin);
    assert!(dispatch_request(ClientRequest::SetControl { on: true }, &shared).await.ok);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let first = fs::read_to_string(&note).unwrap();
    // It is up again twice, on, and dies each time.
    for _ in 0..2 {
        let shared = restarted(&file);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute("only-looks-crash").bin);
        wake_soon(&shared).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!((NOW.get(), fs::read_to_string(&note).unwrap()), (Some(on), first.clone()));
    }
    let mut text = saved(&file);
    text["enabled"] = json!(false);
    fs::write(&file, text.to_string()).unwrap();
    let looks = file.clone();
    let _shared = start_from(&file, || {}, |st| {
        st.settings_file = looks;
        st.comp = LumeCompBackend::with_socket(&fake_comp("only-looks-crash-off", "ok").0);
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!((NOW.get(), note.exists()), (Some(off), false));
    shut(&[]);
}

/// Locked, on another terminal, or with a vault brought up while the AI was waited for: the question stays in, short or long.
#[test]
fn what_changes_while_the_ai_is_waited_for_holds_the_question_back() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::what_changes_while_the_ai_is_waited_for_holds_the_question_back", what_changes_while_the_ai_is_waited_for_holds_the_question_back_now);
}

async fn what_changes_while_the_ai_is_waited_for_holds_the_question_back_now() {
    shut(&ALL);
    for (way, prompt) in [("short", "o que tem nessa tela?"), ("long", "compara os dois projetos")] {
        for what in ["nothing", "away", "vault"] {
            let name = format!("only-looks-waits-{way}-{what}");
            let (sock, _) = fake_comp(&name, "ok");
            let shared = acting(&sock);
            let (cli, heard) = listening(&name, r#"printf '%s\n' '{"type":"result","result":"{\"say\":\"Pronto.\",\"done\":true}"}'"#);
            {
                let mut st = shared.lock().await;
                (st.config.told, st.config.claude_bin, st.status.mode) = (Some(TOLD), Some(cli.bin.clone()), DiveMode::Guide);
            }
            crate::capture::PICTURE.set(Some(taken()));
            // The tunnel is down for a second.
            crate::session::KEYPER_MISSES.set(4);
            let mut events = shared.lock().await.events_tx.subscribe();
            assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok, "{name}");
            tokio::time::sleep(Duration::from_millis(400)).await;
            assert!(!heard.exists(), "{name}: it waits still");
            match what {
                "away" => AWAY.set(true),
                "vault" => shared.lock().await.wm_state.windows.push(window("2", "org.keepassxc.KeePassXC", (0, 0, 300, 200), false)),
                _ => {}
            }
            let (_, summary) = finished(&mut events).await;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            assert_eq!(heard.exists(), what == "nothing", "{name}: {summary}");
            assert_eq!(summary.contains("não enviei"), what != "nothing", "{name}: {summary}");
            AWAY.set(false);
            crate::session::KEYPER_MISSES.set(0);
        }
    }
    shut(&[]);
}

/// A model at work sends the whole conversation again with each answer of a tool. Locked in between, it gets none, and it ends.
#[test]
fn a_long_request_ends_when_the_screen_is_locked_between_two_tools() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::a_long_request_ends_when_the_screen_is_locked_between_two_tools", a_long_request_ends_when_the_screen_is_locked_between_two_tools_now);
}

async fn a_long_request_ends_when_the_screen_is_locked_between_two_tools_now() {
    shut(&ALL);
    let (sock, _) = fake_comp("only-looks-tools", "ok");
    let shared = acting(&sock);
    shared.lock().await.config.told = Some(TOLD);
    // Each writes down what it was asked, and never answers. One more is started once a request is over, for the next one: it is there, and was
    // asked nothing.
    let cli = FakeCli::saying("only-looks-tools", "cat > $d/heard\nexec sleep 60");
    let asked = || -> Vec<String> {
        let all = fs::read_dir(&cli.calls).unwrap().flatten().filter(|call| fs::metadata(call.path().join("heard")).is_ok_and(|heard| heard.len() > 0));
        all.map(|call| call.file_name().to_string_lossy().into_owned()).collect()
    };
    shared.lock().await.config.claude_bin = Some(cli.bin.clone());
    let at_work = async |many: usize| {
        for _ in 0..400 {
            if asked().len() == many {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("{:?} were asked, and not {many}", asked());
    };
    let gone = async || {
        for _ in 0..80 {
            if asked().iter().all(|pid| !Path::new("/proc").join(pid).exists()) {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        false
    };
    crate::capture::PICTURE.set(Some(taken()));
    let mut events = shared.lock().await.events_tx.subscribe();
    assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok);
    at_work(1).await;
    assert!(asked().iter().all(|pid| lives(pid)), "it is at work");
    let turn = shared.lock().await.turn_gen;
    let look = async |shared: &Arc<Mutex<SharedState>>| {
        let (client, server) = UnixStream::pair().unwrap();
        tokio::spawn(serve(server, Arc::clone(shared), Peer::Model, Some(turn)));
        let (read, mut write) = client.into_split();
        send_line(&mut write, &ClientRequest::McpContext { include_a11y: false }).await;
        let mut lines = BufReader::new(read).lines();
        tokio::time::timeout(Duration::from_secs(10), lines.next_line()).await.expect("the daemon goes on").ok().flatten()
    };
    let first = look(&shared).await.expect("it is told");
    assert!(serde_json::from_str::<DaemonReply>(&first).unwrap().ok, "{first}");
    AWAY.set(true);
    assert_eq!(look(&shared).await, None, "no answer, so nothing for it to send");
    let (ok, summary) = finished(&mut events).await;
    assert!(!ok && summary.contains("a tela foi bloqueada"), "{summary}");
    assert!(!shared.lock().await.turn_open);
    assert!(gone().await, "the program of the AI goes with it");
    AWAY.set(false);
    // And with no tool at all, by the look that each request has beside it.
    assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok);
    at_work(2).await;
    AWAY.set(true);
    let (ok, summary) = tokio::time::timeout(Duration::from_secs(5), finished(&mut events)).await.expect("it does not wait for the model");
    assert!(!ok && summary.contains("não enviei mais nada"), "{summary}");
    assert!(gone().await && asked().len() == 2, "and here too");
    AWAY.set(false);
    shut(&[]);
}

/// Nothing acts, and Esc twice ends the answer all the same: lume-comp listens for as long as the request runs. One that does not know of
/// turns hears nothing, and then the window does not say that it does.
#[test]
fn esc_twice_ends_an_answer_where_it_only_looks() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::esc_twice_ends_an_answer_where_it_only_looks", esc_twice_ends_an_answer_where_it_only_looks_now);
}

async fn esc_twice_ends_an_answer_where_it_only_looks_now() {
    shut(&ALL);
    for (name, listens) in [("turn-only-looks-esc", true), ("only-looks-no-esc", false)] {
        let (sock, seen) = fake_comp(name, "ok");
        let shared = acting(&sock);
        shared.lock().await.config.told = Some(TOLD);
        let cli = FakeCli::saying(name, "cat > $d/heard\nexec sleep 60");
        shared.lock().await.config.claude_bin = Some(cli.bin.clone());
        let asked = || fs::read_dir(&cli.calls).unwrap().flatten().find(|call| fs::metadata(call.path().join("heard")).is_ok_and(|heard| heard.len() > 0));
        crate::capture::PICTURE.set(Some(taken()));
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "compara os dois projetos".into(), None, None).await.ok, "{name}");
        for _ in 0..400 {
            if asked().is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let model = asked().expect("the model is at work").file_name().to_string_lossy().into_owned();
        let turn = {
            let st = shared.lock().await;
            assert_eq!((st.comp_turn.is_some(), st.status.esc_ends_the_look), (listens, listens), "{name}");
            st.turns
        };
        // Of a request that is over already it is not.
        on_aborted(&mut *shared.lock().await, 0, DiveAbortReason::DoubleEscape, Some(turn + 7));
        assert_eq!(shared.lock().await.stopped_by.is_none(), listens, "{name}: with a turn of its own it knows which one was meant");
        if listens {
            on_aborted(&mut *shared.lock().await, 0, DiveAbortReason::DoubleEscape, Some(turn));
        }
        let (ok, summary) = tokio::time::timeout(Duration::from_secs(5), finished(&mut events)).await.expect("it ends");
        assert!(!ok && summary.contains("você apertou Esc duas vezes"), "{name}: {summary}");
        for _ in 0..80 {
            if !Path::new("/proc").join(&model).exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert!(!Path::new("/proc").join(&model).exists(), "{name}: the program of the AI goes with it");
        let st = shared.lock().await;
        assert!(st.comp_turn.is_none() && !st.status.esc_ends_the_look, "{name}: and the next Esc is for the app");
        drop(st);
        assert_eq!(asked_to_act(&seen), Vec::<Value>::new(), "{name}");
    }
    // Where it may act a request that only looks is as before.
    shut(&[]);
    let (sock, seen) = fake_comp("turn-looks-where-it-acts", "ok");
    let shared = acting(&sock);
    shared.lock().await.status.mode = DiveMode::Guide;
    let turn = { let mut st = shared.lock().await; st.turns += 1; st.turn_open = true; st.turns };
    open_comp_turn(&shared, turn, Accepted::now()).await;
    assert!(shared.lock().await.comp_turn.is_none() && !seen.lock().unwrap().iter().any(|r| r["op"] == "dive_turn"));
}

/// The title of the window says nothing of the vault that is open in a tab of it: a tool tells neither the tab nor the rest.
#[test]
fn a_private_tab_keeps_all_of_the_window_from_a_tool() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::a_private_tab_keeps_all_of_the_window_from_a_tool", a_private_tab_keeps_all_of_the_window_from_a_tool_now);
}

async fn a_private_tab_keeps_all_of_the_window_from_a_tool_now() {
    const SELECTED: u64 = 1 << 23;
    for (tab, states, locks, goes) in
        [("Bitwarden", SELECTED, &ALL[..], false), ("Notícias", SELECTED, &ALL, true), ("Bitwarden", SELECTED, &[], true)]
    {
        shut(locks);
        let (sock, _) = fake_comp(&format!("only-looks-tab-{tab}-{}", locks.len()), "ok");
        let shared = acting(&sock);
        shared.lock().await.config.told = Some(TOLD);
        let wm = shared.lock().await.wm_state.clone();
        let mut scene = crate::scene::Scene::empty(1, Some(&wm.windows[0]), "");
        let named = |name: &str| crate::scene::tests::element(name, 40.0, 40.0, false);
        scene.elements = vec![crate::scene::Element { id: 7, role: "tab", states, ..named(tab) }, crate::scene::Element { id: 8, ..named("saldo-da-ana") }];
        crate::actions::tests::describe_screen(Some(scene));
        let told = dispatch_request(ClientRequest::McpContext { include_a11y: true }, &shared).await;
        assert_eq!(told.ok, goes, "{tab} with {locks:?}: {:?}", told.error);
        let said = serde_json::to_string(&told).unwrap();
        assert_eq!((said.contains(tab), said.contains("saldo-da-ana")), (goes, goes), "{tab} with {locks:?}");
        crate::actions::tests::describe_screen(None);
    }
    shut(&[]);
}

/// What was asked, what was answered, a title and a text, looked for in all that would be written down.
#[test]
fn nothing_that_was_said_or_seen_is_written_down_where_it_only_looks() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::nothing_that_was_said_or_seen_is_written_down_where_it_only_looks", nothing_that_was_said_or_seen_is_written_down_where_it_only_looks_now);
}

async fn nothing_that_was_said_or_seen_is_written_down_where_it_only_looks_now() {
    use crate::trace::tests::noted;
    const WORDS: [&str; 4] = ["abacaxi-do-pedido", "abacaxi-da-resposta", "abacaxi-do-titulo", "abacaxi-do-erro"];
    for (locks, clean) in [(&ALL[..], true), (&[][..], false)] {
        shut(locks);
        let mut all = Vec::new();
        for (name, answer) in [
            ("goes", r#"printf '%s\n' '{"type":"result","result":"{\"say\":\"abacaxi-da-resposta\",\"done\":true}"}'"#),
            ("fails", r#"printf '%s\n' '{"type":"result","is_error":true,"subtype":"abacaxi-do-erro","result":"abacaxi-do-erro"}'"#),
        ] {
            for prompt in ["o que é abacaxi-do-pedido?", "compara abacaxi-do-pedido nos dois projetos"] {
                let name = format!("only-looks-record-{name}-{clean}-{}", prompt.len());
                let (sock, _) = fake_comp(&name, "ok");
                let shared = acting(&sock);
                let (cli, _) = listening(&name, answer);
                {
                    let mut st = shared.lock().await;
                    (st.config.told, st.config.claude_bin, st.status.mode) = (Some(TOLD), Some(cli.bin.clone()), DiveMode::Guide);
                    st.wm_state.windows[0].title = "abacaxi-do-titulo".into();
                }
                crate::capture::PICTURE.set(Some(taken()));
                let mut events = shared.lock().await.events_tx.subscribe();
                assert!(start_prompt_turn(&shared, prompt.into(), None, None).await.ok, "{name}");
                let _ = finished(&mut events).await;
                all.extend(noted());
            }
        }
        // whatever else a field may hold
        crate::trace::emit("x", json!({ "text": WORDS[0], "why": format!("failed in '{}'", WORDS[2]), "error": WORDS[3], "op": WORDS[1].repeat(3), "n": 7, "list": [WORDS[0], 3], "in": { "title": WORDS[2] } }));
        all.extend(noted());
        let found = |word: &str| all.iter().any(|line| line.contains(word));
        assert!(all.iter().any(|line| line.contains("prompt.received")) && all.iter().any(|line| line.contains("\"n\":7")), "that it was asked is there");
        assert_eq!(WORDS.iter().any(|word| found(word)), !clean, "{all:#?}");
        // The journal says where it is from, and not what it says.
        let mut out = Vec::new();
        crate::onde::logged(&mut out, &log::Record::builder().args(format_args!("failed: {}", WORDS[1])).level(log::Level::Warn).target("x").file(Some("a.rs")).line(Some(3)).build()).unwrap();
        let out = String::from_utf8(out).unwrap();
        assert_eq!((out.contains(WORDS[1]), out.contains("a.rs:3")), (!clean, clean), "{out}");
    }
    shut(&[]);
}

#[test]
fn only_its_window_asks_or_reads_where_it_only_looks() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::only_its_window_asks_or_reads_where_it_only_looks", only_its_window_asks_or_reads_where_it_only_looks_now);
}

async fn only_its_window_asks_or_reads_where_it_only_looks_now() {
    let (sock, seen) = fake_comp("only-looks-outside", "ok");
    let shared = acting(&sock);
    shut(&ALL);
    {
        let mut st = shared.lock().await;
        (st.config.told, st.status.last_message, st.status.active_window_title) = (Some(TOLD), Some("abacaxi".into()), Some("abacaxi".into()));
    }
    let config = shared.lock().await.config.clone();
    for peer in [Peer::Other, Peer::NewHud] {
        for ask in [
            ClientRequest::McpContext { include_a11y: true }, ClientRequest::McpCapture { window_id: None, max_dim: None }, a_prompt("o que tem aqui?"),
            ClientRequest::Prompt { text: "o que tem aqui?".into(), mode: Some(DiveMode::Guide), engine: None }, ClientRequest::Subscribe, ClientRequest::GetConfig,
            ClientRequest::SetControl { on: true }, ClientRequest::Understood { told: TOLD }, ClientRequest::UpdateConfig { config: config.clone() }, ClientRequest::VoiceToggle,
        ] {
            let reply = asks_as(&shared, peer, &ask).await;
            assert!(!reply.ok && !serde_json::to_string(&reply).unwrap().contains("abacaxi"), "{peer:?} {ask:?}: {reply:?}");
        }
        // It stops it all the same, and learns how it stands.
        assert!(asks_as(&shared, peer, &ClientRequest::Stop).await.ok);
        let how = asks_as(&shared, peer, &ClientRequest::GetStatus).await;
        assert!(how.ok && how.status.as_ref().unwrap().only_looks_here && !serde_json::to_string(&how).unwrap().contains("abacaxi"), "{peer:?}: {how:?}");
    }
    // One that calls itself a model of the Dive has no request that goes on.
    assert!(!asks_as(&shared, Peer::Model, &ClientRequest::McpContext { include_a11y: true }).await.ok);
    assert!(shared.lock().await.turns == 0 && asked_to_act(&seen).is_empty());
    // A stop says so in the place of what was there.
    shared.lock().await.status.last_message = Some("abacaxi".into());
    let own = asks_as(&shared, Peer::Hud, &ClientRequest::GetStatus).await;
    assert_eq!(own.status.unwrap().last_message.as_deref(), Some("abacaxi"), "its window shows it");
    shut(&[]);
}

/// Every action of the Dive of before.
fn each_of_before<'a>(ops: &'a [DiveInputOp], only: &'a Pinned, seen: &'a crate::actions::Seen, focus: &'a lume_wm::WmAction, field: &'a crate::scene::Element) -> [(&'static str, Action<'a>); 7] {
    [
        ("input", Action::Input { ops, only }),
        ("aim", Action::Aim { ops, only }),
        ("seen", Action::Seen { ops, only, seen, yes: None }),
        ("window", Action::Window(focus, None)),
        ("shortcut", Action::Shortcut(focus, None)),
        ("open", Action::Open(None, None)),
        ("element", Action::Element { element: field, on: "1", touch: Touch::Reveal }),
    ]
}

/// What the user lets act on their computer is the direct Dive. The one of before presses what a model asks for, and goes by no lock of what
/// is on the screen and by no question: none of its ways goes out, at the brake itself and wherever it is asked for.
#[test]
fn nothing_of_the_dive_of_before_goes_out_where_the_user_lets_it_act() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::nothing_of_the_dive_of_before_goes_out_where_the_user_lets_it_act", nothing_of_the_dive_of_before_goes_out_where_the_user_lets_it_act_now);
}

async fn nothing_of_the_dive_of_before_goes_out_where_the_user_lets_it_act_now() {
    use crate::brake::OLD_WAY;
    use crate::onde::LET;
    let (sock, seen) = fake_comp("one-way-brake", "ok");
    let (ops, only, focus) = (vec![DiveInputOp::PointerScroll { dx: 0.0, dy: 10.0 }], Pinned::anywhere("1"), lume_wm::WmAction::FocusWindow { id: "1".into() });
    let (looked, field) = (crate::actions::Seen::of("1"), crate::scene::tests::element("Nome", 0.0, 0.0, false));
    let all = each_of_before(&ops, &only, &looked, &focus, &field);
    for (name, action) in &all {
        let shared = acting(&sock);
        assert!(Brake::admit(&shared, action).await.is_ok(), "{name}: it goes out in its own tests");
    }
    LET.set(true);
    for (name, action) in &all {
        let shared = acting(&sock);
        assert_eq!(Brake::admit(&shared, action).await.map(|_| ()), Err(OLD_WAY.into()), "{name}");
    }
    // The direct one does, each act by the pass that the door made for it. The fake shows the windows of the daemon that came last.
    let shared = acting(&sock);
    let passe = porta::passes(&shared, &porta::Vai::Janela(&focus)).await.unwrap();
    for (name, action) in [("window", Action::Direct(&focus, &passe)), ("program", Action::Program(&passe)), ("open", Action::Opens(None, None, &passe)), ("controls", Action::Lease)] {
        assert_eq!(Brake::admit(&shared, &action).await.map(|_| ()), Ok(()), "{name}");
    }
    // A window comes back after a question, and nothing else is done to it by that word.
    let close = lume_wm::WmAction::CloseWindow { id: "1".into() };
    assert_eq!(Brake::admit(&shared, &Action::Back(&focus)).await.map(|_| ()), Ok(()));
    let why = Brake::admit(&shared, &Action::Back(&close)).await.map(|_| ()).unwrap_err();
    assert!(why.contains("only comes back to the front"), "{why}");
    // «Não é para você salvar», and a model that saves all the same.
    shared.lock().await.asked = "não é para você salvar".into();
    let before = asked_to_act(&seen).len();
    let save = ClientRequest::McpSteps { steps: vec![json!({ "type": "key", "keys": ["ctrl", "s"] })], reason: None, coord_space: None };
    let open = ClientRequest::McpOpen { url: Some("https://example.com".into()), app: None, args: Vec::new() };
    for ask in [save, ClientRequest::McpWindowAction { action: close }, open] {
        let reply = dispatch_request(ask.clone(), &shared).await;
        assert_eq!(reply.error.as_deref(), Some(OLD_WAY), "{ask:?}");
    }
    assert_eq!(asked_to_act(&seen).len(), before);
    for way in [Way::Steps, Way::Window, Way::Words, Way::Planned] {
        assert_eq!(asks_by(way, &[]).await, Vec::<Value>::new(), "{way:?}");
    }
    LET.set(false);
}

/// The picture of a Dive that acts goes as the screen is, and nothing else of the user loosens with it.
#[test]
fn only_the_picture_of_the_direct_dive_shows_a_private_window() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::only_the_picture_of_the_direct_dive_shows_a_private_window", only_the_picture_of_the_direct_dive_shows_a_private_window_now);
}

async fn only_the_picture_of_the_direct_dive_shows_a_private_window_now() {
    use crate::onde::{LET, is_private_window, told_of};
    let config = DiveConfig { told: Some(TOLD), ..DiveConfig::default() };
    let acts = crate::direct::open_eyed(&config);
    let mut wm = alone("1", "firefox", PLACE);
    wm.windows.push(window("2", "org.keepassxc.KeePassXC", (0, 0, 300, 200), false));
    let vault = wm.windows[1].clone();
    LET.set(true);
    assert!(still_shareable(&wm, &acts).is_ok() && still_shareable(&wm, &config).is_err());
    assert!(!is_private_window(&vault, &acts) && is_private_window(&vault, &config));
    assert_eq!(told_of(wm.clone(), &config).windows.len(), 1);
    // Still not before the user read of it, nor without the windows, nor with the switch for pictures off.
    assert!(still_shareable(&wm, &DiveConfig { told: None, ..acts.clone() }).is_err());
    assert!(still_shareable(&WmState::default(), &acts).is_err());
    assert!(still_shareable(&wm, &DiveConfig { share_pictures: false, ..acts.clone() }).is_err());
    LET.set(false);
    // Where it only looks the same word opens nothing.
    shut(&ALL);
    assert!(still_shareable(&wm, &acts).is_err() && is_private_window(&vault, &acts));
    assert!(crate::onde::may_ask_to_act().is_err());
    shut(&[]);
    // It is neither written down nor sent by anybody.
    let said = serde_json::to_string(&acts).unwrap();
    assert!(!said.contains("shows_all"));
    let sent = said.replacen('{', "{\"shows_all\":true,", 1);
    assert!(!serde_json::from_str::<DiveConfig>(&sent).is_ok_and(|config| config.shows_all));
}

/// Two files change how the Dive thinks and drags, for whoever measures it. On the computer of the user nobody measures.
#[test]
fn the_files_of_who_measures_count_in_a_machine_of_tests_alone() {
    use crate::{onde::LET, worker_pool::Thinks};
    use lume_wm::drag::Pace;
    let home = std::env::temp_dir().join(format!("lume-dived-measured-{}", std::process::id()));
    fs::create_dir_all(home.join(".config/lumeos")).unwrap();
    fs::write(home.join(".config/lumeos/dive-direto-pensar"), "desligado").unwrap();
    fs::write(home.join(".config/lumeos/dive-direto-maos"), "before=99").unwrap();
    super::HOME.set(Some(home.clone()));
    STANDS_IN.set(true);
    let read = || (crate::direct::thinks(), crate::direct::pace());
    assert_eq!(read(), (Thinks::read("desligado"), Pace::read("before=99")));
    assert_ne!(read(), (Thinks::read(""), Pace::SURE));
    LET.set(true);
    assert_eq!(read(), (Thinks::read(""), Pace::SURE));
    LET.set(false);
    STANDS_IN.set(false);
    super::HOME.set(None);
    fs::remove_dir_all(&home).unwrap();
}

/// The user let it, and the lume-comp that runs cannot do it yet: it only looks, it stays on, and nothing that they said is taken back.
#[test]
fn with_an_older_lume_comp_a_dive_that_may_act_only_looks_until_there_is_a_new_one() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::with_an_older_lume_comp_a_dive_that_may_act_only_looks_until_there_is_a_new_one", with_an_older_lume_comp_a_dive_that_may_act_only_looks_until_there_is_a_new_one_now);
}

async fn with_an_older_lume_comp_a_dive_that_may_act_only_looks_until_there_is_a_new_one_now() {
    use crate::onde::{LET, may_act, mode, serves};
    LET.set(true);
    let (old, _) = fake_comp("let-comp-old", "comp26");
    assert_eq!(serves(&old).await.unwrap(), Serves::Listens, "nothing is turned off for it");
    assert!(!may_act());
    assert_eq!((mode(Lock::Kept, DiveMode::Act), mode(Lock::Mode, DiveMode::Act)), (DiveMode::Act, DiveMode::Guide));
    let shared = acting(&old);
    assert!(shared.lock().await.status.only_looks_here && !shared.lock().await.acts_on_windows());
    assert_eq!(Brake::admit(&shared, &Action::Lease).await.map(|_| ()), Err(ONLY_LOOKS.into()));
    // One that does not answer says nothing new.
    assert!(serves(std::path::Path::new("/dev/null/no-comp")).await.is_err() && !may_act());
    let (new, _) = fake_comp("let-comp-new", "ok");
    assert_eq!(serves(&new).await.unwrap(), Serves::Listens);
    assert!(may_act());
    LET.set(false);
}

/// Where the user let it act such a window is sent as it acts, so no answer says that it never is.
#[test]
fn where_it_may_act_no_answer_promises_what_is_so_only_where_it_looks() {
    crate::daemon::tests::stack::stays_within("daemon::tests::only_looks::where_it_may_act_no_answer_promises_what_is_so_only_where_it_looks", where_it_may_act_no_answer_promises_what_is_so_only_where_it_looks_now);
}

async fn where_it_may_act_no_answer_promises_what_is_so_only_where_it_looks_now() {
    use crate::onde::{LET, PRIVATE_IN_SIGHT, held_back};
    let says = || [not_done(PRIVATE_IN_SIGHT, None), held_back(PRIVATE_IN_SIGHT).unwrap().to_string()];
    assert!(says().iter().all(|said| said.contains("nunca envio")));
    LET.set(true);
    assert!(says().iter().all(|said| !said.contains("nunca") && said.contains("não envio quando só olho") && said.contains("Minimize-a")));
    LET.set(false);
}
