// SPDX-License-Identifier: GPL-3.0-or-later
//! The user lets the Dive act on their computer, and takes that back.

use super::stop_button::wire;
use super::*;
use crate::onde::{ABLE, LET, may_act};
use crate::pressed::tests::OF_THE_SERVICE;
use lume_dive_core::clock::now_ms;
use lume_dive_core::let_act::{self, Lets, TOLD_OF_ACTS};
use lume_dive_core::protocol::Spot;

const BUTTON: Spot = Spot { x: 40.0, y: 300.0, width: 200.0, height: 40.0 };
const HERE: Option<&str> = Some("0123456789abcdef0123456789abcdef");

/// The computer of a user that let nothing yet, with the Dive on.
async fn at_home(name: &str) -> (Arc<Mutex<SharedState>>, PathBuf, PathBuf, Arc<std::sync::Mutex<Vec<Value>>>) {
    let (sock, seen) = fake_comp(name, "ok");
    let on = json!({ "enabled": true, "enabled_for": SAFETY_VERSION, "told": TOLD }).to_string();
    let (shared, file) = started_with(name, &on);
    {
        let mut st = shared.lock().await;
        st.comp = LumeCompBackend::with_socket(&sock);
        st.deaf = false;
    }
    (shared, file, sock, seen)
}

/// The window says that its button was pressed, over the socket, and `press` is what lume-comp saw.
async fn clicks(shared: &Arc<Mutex<SharedState>>, sock: &Path, press: Value, told: u32) -> Result<(), String> {
    PRESSED.lock().unwrap().retain(|(at, _)| at != sock);
    PRESSED.lock().unwrap().push((sock.to_path_buf(), press));
    let ours = sock.with_extension("dived");
    let _ = fs::remove_file(&ours);
    let listener = tokio::net::UnixListener::bind(&ours).unwrap();
    let ask = ClientRequest::LetAct { told: Some(told), at: Some(BUTTON), since_ms: now_ms() - 50 };
    let daemon = async {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = serve(stream, Arc::clone(shared), Peer::Hud, None).await;
    };
    let (said, ()) = tokio::join!(wire::says_yes(&ours, &ask), daemon);
    let _ = fs::remove_file(&ours);
    said
}

fn a_click() -> Value {
    let now = now_ms();
    json!({ "ok": true, "counts": true, "pressed": [now, 100.0, 320.0], "released": [now, 100.0, 320.0] })
}

#[test]
fn a_click_of_the_user_lets_it_act_and_another_takes_that_back() {
    crate::daemon::tests::stack::stays_within("daemon::tests::letting::a_click_of_the_user_lets_it_act_and_another_takes_that_back", a_click_of_the_user_lets_it_act_and_another_takes_that_back_now);
}

async fn a_click_of_the_user_lets_it_act_and_another_takes_that_back_now() {
    use crate::onde::SHUT;
    OF_THE_SERVICE.set(Some(true));
    // Nobody let anything, and it is no machine of tests: the click finds it so.
    SHUT.set(vec![Lock::Brake, Lock::Mode, Lock::Kept]);
    let (shared, file, sock, _) = at_home("letting-both").await;
    assert_eq!(shared.lock().await.mode(), DiveMode::Guide);
    ABLE.set(true);
    assert!(!may_act() && !LET.get());
    assert_eq!(clicks(&shared, &sock, a_click(), TOLD_OF_ACTS).await, Ok(()));
    {
        let st = shared.lock().await;
        assert_eq!((st.mode(), st.status.mode, st.config.default_mode), (DiveMode::Act, DiveMode::Act, DiveMode::Act));
        assert!(st.status.let_to_act && !st.status.only_looks_here);
    }
    assert_eq!(let_act::read(&file, HERE), Lets::Yes);
    assert_eq!(DiveConfig::load_from(&file).default_mode, DiveMode::Act, "and after a restart it goes on so");
    // To take it back needs no click that anybody saw, and ends what runs.
    let before = {
        let mut st = shared.lock().await;
        st.turn_open = true;
        st.halt.load(Ordering::Acquire)
    };
    let _ = fs::remove_file(&sock);
    assert!(asks_as(&shared, Peer::Hud, &ClientRequest::LetAct { told: None, at: None, since_ms: 0 }).await.ok);
    {
        let st = shared.lock().await;
        assert!(st.halt.load(Ordering::Acquire) != before && st.stopped_by == Some(LOOKS_ONLY), "what ran is over");
        assert_eq!((may_act(), st.status.only_looks_here, st.status.let_to_act), (false, true, false));
        assert_eq!((st.mode(), st.config.default_mode), (DiveMode::Guide, DiveMode::Guide));
        assert!(st.config.enabled, "it still looks");
    }
    assert_eq!(let_act::read(&file, HERE), Lets::No);
    SHUT.set(Vec::new());
    OF_THE_SERVICE.set(None);
}

#[test]
fn nothing_but_a_click_on_that_button_with_nothing_running_lets_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::letting::nothing_but_a_click_on_that_button_with_nothing_running_lets_it", nothing_but_a_click_on_that_button_with_nothing_running_lets_it_now);
}

async fn nothing_but_a_click_on_that_button_with_nothing_running_lets_it_now() {
    OF_THE_SERVICE.set(Some(true));
    LET.set(true);
    ABLE.set(true);
    let program = json!({ "ok": true, "counts": false, "why": "program" });
    let old = json!({ "ok": false, "error": "invalid request: unknown variant `dive_last_press`" });
    let beside = { let now = now_ms(); json!({ "ok": true, "counts": true, "pressed": [now, 10.0, 320.0], "released": [now, 10.0, 320.0] }) };
    for (name, press, told, says) in [
        ("program", program, TOLD_OF_ACTS, "not counted: program"),
        ("old", old, TOLD_OF_ACTS, "not counted: too_old"),
        ("beside", beside, TOLD_OF_ACTS, "not counted: outside"),
        ("text", a_click(), TOLD_OF_ACTS + 1, "o texto agora é outro"),
        ("off", a_click(), TOLD_OF_ACTS, "ligue o Dive primeiro"),
        ("turn", a_click(), TOLD_OF_ACTS, "há um pedido em curso"),
        ("comp", a_click(), TOLD_OF_ACTS, "o sistema em uso ainda não sabe"),
        ("gone", a_click(), TOLD_OF_ACTS, "não consegui gravar"),
    ] {
        let (shared, file, sock, _) = at_home(&format!("letting-{name}")).await;
        match name {
            "off" => shared.lock().await.config.enabled = false,
            "turn" => shared.lock().await.turn_open = true,
            "comp" => shared.lock().await.comp = LumeCompBackend::with_socket(fake_comp("letting-comp-old", "comp26").0),
            "gone" => fs::write(&file, "{not json").unwrap(),
            _ => {}
        }
        let before = fs::read_to_string(&file).unwrap();
        let said = clicks(&shared, &sock, press, told).await.unwrap_err();
        assert!(said.contains(says), "{name}: {said}");
        assert_eq!(fs::read_to_string(&file).unwrap(), before, "{name}: nothing is written");
        LET.set(true);
        ABLE.set(true);
    }
    // Nor does anybody else, whatever they send, nor the settings.
    let (shared, file, ..) = at_home("letting-others").await;
    let ask = ClientRequest::LetAct { told: Some(TOLD_OF_ACTS), at: Some(BUTTON), since_ms: 0 };
    for peer in [Peer::Other, Peer::Model, Peer::NewHud] {
        assert!(peer.refusal(&ask).is_some(), "{peer:?}");
    }
    assert!(!dispatch_request(ask, &shared).await.ok);
    // As on the computer of somebody who let nothing. To act is refused whole, and what may be saved takes no word of the user along.
    LET.set(false);
    crate::onde::SHUT.set(vec![Lock::Brake, Lock::Mode, Lock::Kept]);
    let forged = |mode: &str| -> ClientRequest {
        let let_act = json!({ "machine": "x", "told": TOLD_OF_ACTS, "asks": "always_never_terminal" });
        serde_json::from_value(json!({ "op": "update_config", "config": { "let_act": let_act, "default_mode": mode } })).unwrap()
    };
    let before = fs::read_to_string(&file).unwrap();
    assert_eq!(asks_as(&shared, Peer::Hud, &forged("act")).await.error.as_deref(), Some(crate::onde::NOT_HERE));
    assert_eq!(fs::read_to_string(&file).unwrap(), before);
    let said = asks_as(&shared, Peer::Hud, &forged("guide")).await;
    assert!(said.ok, "{:?}", said.error);
    let now = saved(&file);
    assert_eq!(now["default_mode"], "guide", "the settings were saved: {now}");
    assert_eq!(now.get(let_act::FIELD), None, "and what they said of this was not");
    assert_eq!(let_act::read(&file, HERE), Lets::No);
    crate::onde::SHUT.set(Vec::new());
    OF_THE_SERVICE.set(None);
}
