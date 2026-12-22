// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Dive turns on in the session, and how the user gets it back (`a11y.rs`).

use std::os::unix::fs::PermissionsExt;

use lume_dive_core::protocol::Accessibility;

use super::*;
use crate::a11y::tests::{NOW, READER, STUCK};
use crate::a11y::{self, State};
use crate::scene::tests::A11Y_ASKED;

const ALL_OFF: State = State { enabled: false, setting: Some(false) };
const ALL_ON: State = State { enabled: true, setting: Some(true) };

fn session(now: State) {
    (NOW.set(Some(now)), READER.set(false), STUCK.set(false), A11Y_ASKED.set(0));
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
        assert!(NOW.get().unwrap().enabled && !note.exists(), "{name}: it was not the Dive");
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
    assert_eq!(told(&shared).await, Some(Accessibility::StillOn));
    // who writes dive.json anew takes nothing of it away
    fs::write(&file, r#"{"enabled": false}"#).unwrap();
    let shared = restarted(&file);
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(told(&shared).await, Some(Accessibility::StillOn), "and at the next login it is offered again");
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
    assert_eq!((told(&shared).await, note.exists()), (None, false), "and does not take its own for what was there before");
    // turned off by hand, it begins anew
    turn(&shared, false).await;
    session(ALL_OFF);
    turn(&shared, true).await;
    assert_eq!((NOW.get(), told(&shared).await, note.exists()), (Some(ALL_ON), None, true));
}

#[tokio::test]
async fn a_screen_reader_keeps_it_on() {
    session(ALL_OFF);
    let (shared, note) = off("a11y-reader");
    turn(&shared, true).await;
    READER.set(true);
    turn(&shared, false).await;
    assert_eq!(told(&shared).await, None, "not offered");
    // it came on after the offer
    READER.set(false);
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(told(&shared).await, Some(Accessibility::StillOn));
    READER.set(true);
    let reply = dispatch_request(ClientRequest::GiveAccessibilityBack, &shared).await;
    assert_eq!((reply.error.as_deref(), NOW.get(), told(&shared).await), (Some(a11y::READER_IS_ON), Some(ALL_ON), None));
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
    assert_eq!((reply.error.as_deref(), note.exists()), (Some(a11y::NOT_BACK), true));
    assert_eq!(told(&shared).await, Some(Accessibility::StillOn), "the offer stays");
    // somebody else turned it off: nothing is left to offer
    session(ALL_OFF);
    offer_soon(&shared);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(told(&shared).await, None);
}
