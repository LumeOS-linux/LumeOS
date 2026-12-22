// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Dive turns on in the session, and how the user gets it back (`a11y.rs`).

use std::os::unix::fs::PermissionsExt;

use lume_dive_core::protocol::Accessibility;

use super::*;
use crate::a11y::tests::{HANGS, NOW, READER, READS, STUCK};
use crate::a11y::{self, State};
use crate::scene::tests::A11Y_ASKED;

const ALL_OFF: State = State { enabled: false, setting: Some(false) };
const ALL_ON: State = State { enabled: true, setting: Some(true) };

fn session(now: State) {
    (NOW.set(Some(now)), READER.set(Some(false)), STUCK.set(false), A11Y_ASKED.set(0));
    (READS.set(0), HANGS.set(false));
}

/// A Dive that is off, with its settings in a folder of its own, and where the note would be.
fn off(name: &str) -> (Arc<Mutex<SharedState>>, PathBuf) {
    let (shared, file) = started_with(name, r#"{"enabled": false, "default_mode": "act"}"#);
    let note = a11y::note_beside(&file);
    (shared, note)
}

async fn turn(shared: &Arc<Mutex<SharedState>>, on: bool) {
    shared.lock().await.config.claude_bin.get_or_insert_with(|| FakeCli::mute("a11y-turns").bin);
    assert!(dispatch_request(ClientRequest::SetControl { on }, shared).await.ok);
    // what it does next, nobody waits for
    tokio::time::sleep(Duration::from_millis(150)).await;
}

async fn told(shared: &Arc<Mutex<SharedState>>) -> Option<Accessibility> {
    shared.lock().await.status.accessibility
}

fn noted(note: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(note).unwrap()).unwrap()
}

#[tokio::test]
async fn the_dive_turns_it_on_and_off_it_offers_to_take_it_back() {
    session(ALL_OFF);
    let (shared, note) = off("a11y-round");
    turn(&shared, true).await;
    assert_eq!((NOW.get(), told(&shared).await), (Some(ALL_ON), None));
    assert_eq!(noted(&note), json!({ "enabled": false, "setting": false }));
    assert_eq!(fs::metadata(&note).unwrap().permissions().mode() & 0o777, 0o600);
    // with the Dive on nobody takes it back
    let reply = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
    assert_eq!((reply.error.as_deref(), NOW.get()), (Some(a11y::DIVE_IS_ON), Some(ALL_ON)));
    turn(&shared, false).await;
    assert_eq!((NOW.get(), told(&shared).await), (Some(ALL_ON), Some(Accessibility::StillOn)), "an offer, and nothing by itself");
    assert!(dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await.ok);
    assert_eq!((NOW.get(), told(&shared).await, note.exists()), (Some(ALL_OFF), None, false));
}

#[tokio::test]
async fn what_was_on_before_is_left_alone_and_nothing_is_offered() {
    for (name, was) in [("on", ALL_ON), ("setting", State { enabled: false, ..ALL_ON }), ("session", State { enabled: true, ..ALL_OFF })] {
        session(was);
        let (shared, note) = off(&format!("a11y-was-{name}"));
        turn(&shared, true).await;
        assert!(NOW.get().unwrap().enabled, "{name}");
        assert_eq!(noted(&note), serde_json::to_value(was).unwrap(), "{name}: it was not the Dive");
        turn(&shared, false).await;
        assert_eq!(told(&shared).await, None, "{name}");
        // even when asked for it, there is nothing to take back
        let before = NOW.get();
        dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
        assert_eq!(NOW.get(), before, "{name}");
    }
}

#[tokio::test]
async fn after_a_crash_it_still_knows_what_it_was_like() {
    session(ALL_OFF);
    let (shared, note) = off("a11y-crash");
    turn(&shared, true).await;
    let file = note.with_file_name("dive.json");
    // dead with the Dive on, up again, and what is on now is its own
    let shared = restarted(&file);
    shared.lock().await.config.claude_bin = Some(FakeCli::mute("a11y-crash").bin);
    wake_soon(&shared).await;
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(noted(&note)["enabled"], false, "the first note counts");
    // a computer that started again: the session comes up off, and the setting is still there
    NOW.set(Some(State { enabled: false, setting: Some(true) }));
    turn(&shared, false).await;
    assert_eq!(told(&shared).await, Some(Accessibility::SettingOn), "this session does not have it");
    // who writes dive.json anew takes nothing of it away
    fs::write(&file, r#"{"enabled": false}"#).unwrap();
    let shared = restarted(&file);
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(told(&shared).await, Some(Accessibility::SettingOn), "and at the next login it is offered again");
    assert!(dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await.ok);
    assert_eq!((NOW.get(), note.exists()), (Some(ALL_OFF), false));
}

#[tokio::test]
async fn without_a_note_the_dive_works_and_the_user_is_told_what_is_lost() {
    session(ALL_OFF);
    let (shared, note) = off("a11y-no-note");
    // the place of the file that it writes first is taken by a folder
    let tmp = note.with_extension("json.tmp");
    fs::create_dir_all(tmp.join("x")).unwrap();
    turn(&shared, true).await;
    assert_eq!((NOW.get(), told(&shared).await, note.exists()), (Some(ALL_ON), Some(Accessibility::NoWayBack), false));
    // off, it offers nothing: it does not know whose it is
    fs::remove_dir_all(&tmp).unwrap();
    turn(&shared, false).await;
    assert_eq!((NOW.get(), told(&shared).await), (Some(ALL_ON), None));
    turn(&shared, true).await;
    assert_eq!((told(&shared).await, noted(&note)["enabled"].clone()), (None, json!(true)), "and does not know its own any more");
    // turned off by hand, it begins anew
    turn(&shared, false).await;
    session(ALL_OFF);
    turn(&shared, true).await;
    assert_eq!((NOW.get(), told(&shared).await, note.exists()), (Some(ALL_ON), None, true));
    assert_eq!(noted(&note)["enabled"], false);
}

#[tokio::test]
async fn a_screen_reader_keeps_it_on() {
    session(ALL_OFF);
    let (shared, note) = off("a11y-reader");
    turn(&shared, true).await;
    READER.set(Some(true));
    turn(&shared, false).await;
    assert_eq!(told(&shared).await, None, "not offered");
    // it came on after the offer
    READER.set(Some(false));
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(told(&shared).await, Some(Accessibility::StillOn));
    READER.set(Some(true));
    let reply = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
    assert_eq!((reply.ok, NOW.get(), told(&shared).await), (false, Some(ALL_ON), Some(Accessibility::ReaderOn)), "the user reads why");
    // the settings do not say: it counts as if somebody needed it
    READER.set(None);
    let reply = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
    assert_eq!((reply.ok, NOW.get(), told(&shared).await), (false, Some(ALL_ON), Some(Accessibility::ReaderUnknown)));
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(told(&shared).await, Some(Accessibility::ReaderUnknown), "and nothing is offered either");
    assert!(note.exists(), "and it may be offered another day");
}

#[tokio::test]
async fn it_is_not_said_to_be_off_while_it_is_on() {
    session(ALL_OFF);
    let (shared, note) = off("a11y-stuck");
    turn(&shared, true).await;
    turn(&shared, false).await;
    STUCK.set(true);
    let reply = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
    assert_eq!((reply.ok, note.exists()), (false, true));
    assert_eq!(told(&shared).await, Some(Accessibility::NotOff), "the user reads it, and may try again");
    // somebody else turned it off: nothing is left to offer
    session(ALL_OFF);
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!((told(&shared).await, note.exists()), (None, false), "and what comes on from here on is not the Dive's");
    // the user turns it on for something else
    session(ALL_ON);
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(told(&shared).await, None, "it is theirs");
}

/// The daemon as a session starts it: `run_daemon` turns it on and looks for an offer at the same moment.
async fn session_starts(name: &str, on: bool, note: Option<&str>) -> (Arc<Mutex<SharedState>>, PathBuf) {
    let text = if on { json!({ "enabled": true, "enabled_for": SAFETY_VERSION, "default_mode": "act" }) } else { json!({ "enabled": false }) };
    let file = started_with(name, "{}").1;
    fs::write(&file, text.to_string()).unwrap();
    let place = a11y::note_beside(&file);
    let _ = note.map(|note| fs::write(&place, note).unwrap());
    (READS.set(0), A11Y_ASKED.set(0));
    let shared = start_from(&file, |st| {
        st.settings_file = file.clone();
        st.comp = LumeCompBackend::with_socket(&fake_comp(name, "ok").0);
        st.config.claude_bin = Some(FakeCli::mute(name).bin);
    })
    .await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    (shared, place)
}

/// R-INSTALA, M1: Chrome asks once only, as it opens, and the settings of the desktop may take long to answer.
#[tokio::test]
async fn at_a_login_it_is_turned_on_with_nothing_read_before() {
    const OURS: &str = r#"{"enabled": false, "setting": false}"#;
    const THEIRS: &str = r#"{"enabled": false, "setting": true}"#;
    for (name, note) in [("ours", OURS), ("theirs", THEIRS)] {
        session(State { enabled: false, setting: Some(true) });
        // whoever reads it never ends, with the turn of the others in its hands
        HANGS.set(true);
        let (shared, _) = session_starts(&format!("a11y-login-{name}"), true, Some(note)).await;
        assert_eq!((NOW.get(), A11Y_ASKED.get(), READS.get()), (Some(ALL_ON), 1, 0), "{name}");
        assert_eq!(told(&shared).await, None, "{name}");
    }
    // with no note, or one that says nothing, it does not wait either: it says once that it cannot tell
    for (name, note) in [("none", None), ("garbage", Some("{"))] {
        session(State { enabled: false, setting: Some(true) });
        HANGS.set(true);
        let (shared, note) = session_starts(&format!("a11y-login-{name}"), true, note).await;
        assert_eq!((NOW.get(), A11Y_ASKED.get(), READS.get(), told(&shared).await), (Some(ALL_ON), 1, 0, Some(Accessibility::NoWayBack)), "{name}");
        // the next login says nothing, and off, it offers nothing
        let kept = fs::read_to_string(&note).unwrap();
        for on in [true, false] {
            session(ALL_ON);
            let (shared, _) = session_starts(&format!("a11y-login-{name}-{on}"), on, Some(&kept)).await;
            assert_eq!(told(&shared).await, None, "{name} {on}");
        }
    }
    // off, it only looks
    session(State { enabled: false, setting: Some(true) });
    let (shared, _) = session_starts("a11y-login-off", false, Some(OURS)).await;
    assert_eq!((A11Y_ASKED.get(), told(&shared).await), (0, Some(Accessibility::SettingOn)));
    // the user turned it off by hand and the Dive on again: it is written down anew
    session(ALL_OFF);
    let (shared, note) = off("a11y-by-hand");
    fs::write(&note, THEIRS).unwrap();
    turn(&shared, true).await;
    assert_eq!(noted(&note), json!({ "enabled": false, "setting": false }));
}

/// A note that says nothing, or a state that nobody could read: whose it is nobody knows, and the user is told.
#[tokio::test]
async fn what_cannot_be_read_offers_nothing_and_is_not_kept_quiet() {
    for text in ["", "{", r#"{"enabled": "no"}"#] {
        session(ALL_ON);
        let (shared, note) = off("a11y-garbage");
        fs::write(&note, text).unwrap();
        turn(&shared, true).await;
        assert_eq!(told(&shared).await, Some(Accessibility::NoWayBack), "{text:?}");
        assert_eq!(noted(&note)["enabled"], true, "{text:?}: it is told once, and no later login reads anything first");
        turn(&shared, false).await;
        assert_eq!(told(&shared).await, None, "{text:?}");
        dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
        assert_eq!(NOW.get(), Some(ALL_ON), "{text:?}");
    }
    // it is off: what stands there does not matter
    session(ALL_OFF);
    let (shared, note) = off("a11y-garbage-off");
    fs::write(&note, "{").unwrap();
    turn(&shared, true).await;
    assert_eq!((told(&shared).await, noted(&note)["enabled"].clone()), (None, json!(false)));
}

/// The user sees that it goes off, and it has an end.
#[tokio::test]
async fn giving_it_back_shows_that_it_works_and_does_not_take_for_ever() {
    session(ALL_OFF);
    let (shared, _) = off("a11y-slow");
    turn(&shared, true).await;
    turn(&shared, false).await;
    HANGS.set(true);
    let began = Instant::now();
    let asks = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared);
    let looks = async {
        tokio::time::sleep(Duration::from_millis(200)).await;
        told(&shared).await
    };
    let (reply, meanwhile) = tokio::time::timeout(Duration::from_secs(8), async { tokio::join!(asks, looks) }).await.expect("it has an end");
    assert_eq!((reply.ok, meanwhile, told(&shared).await), (false, Some(Accessibility::GoingOff), Some(Accessibility::NotOff)));
    assert!(began.elapsed() < Duration::from_secs(5), "{:?}", began.elapsed());
    HANGS.set(false);
    // turned on meanwhile, it stays on
    turn(&shared, true).await;
    assert_eq!((NOW.get(), told(&shared).await), (Some(ALL_ON), None));
}

/// R-INSTALA, A-M1: the settings of the desktop fail or take too long. That is no "off".
#[tokio::test]
async fn settings_that_do_not_answer_are_not_off() {
    const SILENT: State = State { enabled: false, setting: None };
    const OURS: &str = r#"{"enabled": false, "setting": false}"#;
    const THEIRS: &str = r#"{"enabled": false, "setting": true}"#;
    // the first click: whose it is nobody knows, so nothing is written down and the user is told
    session(SILENT);
    let (shared, note) = off("a11y-silent-first");
    turn(&shared, true).await;
    assert_eq!((A11Y_ASKED.get(), note.exists(), told(&shared).await), (1, false, Some(Accessibility::NoWayBack)));
    // a click over a note, whatever it says, leaves it as it is
    for (name, text) in [("ours", OURS), ("theirs", THEIRS)] {
        session(SILENT);
        let (shared, note) = off(&format!("a11y-silent-{name}"));
        fs::write(&note, text).unwrap();
        turn(&shared, true).await;
        assert_eq!((fs::read_to_string(&note).unwrap().as_str(), told(&shared).await), (text, None), "{name}");
    }
    // off, it neither removes the note nor offers anything
    session(SILENT);
    let (shared, note) = session_starts("a11y-silent-off", false, Some(OURS)).await;
    assert_eq!((note.exists(), told(&shared).await), (true, None));
    // and it is not said to be back
    shared.lock().await.status.accessibility = Some(Accessibility::StillOn);
    let reply = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
    assert_eq!((reply.ok, note.exists(), told(&shared).await), (false, true, Some(Accessibility::NotOff)));
    // a note of a Dive that took it for off
    session(ALL_ON);
    let (shared, _) = session_starts("a11y-silent-note", false, Some(r#"{"enabled": false, "setting": null}"#)).await;
    assert_eq!(told(&shared).await, None);
}
