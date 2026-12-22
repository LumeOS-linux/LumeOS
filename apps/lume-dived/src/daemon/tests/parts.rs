// SPDX-License-Identifier: GPL-3.0-or-later
//! One part of LumeOS is older than the Dive, or not there yet (`parts.rs`): it is on hold, and what the user chose stays.

use lume_dive_core::protocol::Hold;

use super::*;
use crate::parts;
use crate::parts::tests::FOUND;
use crate::scene::tests::A11Y_ASKED;

fn on_now() -> String {
    json!({ "enabled": true, "enabled_for": SAFETY_VERSION, "default_mode": "act", "of_the_future": 7 }).to_string()
}

/// A daemon that starts and finds `found`, with a file that says on.
async fn starts(name: &str, found: Option<Held>) -> (Arc<Mutex<SharedState>>, PathBuf) {
    FOUND.set(found);
    A11Y_ASKED.set(0);
    let (shared, file) = started_with(&format!("parts-{name}"), &on_now());
    shared.lock().await.config.claude_bin = Some(FakeCli::mute(&format!("parts-{name}")).bin);
    parts::at_start(&shared).await;
    wake_soon(&shared).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    (shared, file)
}

async fn on(shared: &Arc<Mutex<SharedState>>) -> (bool, Option<Held>) {
    let st = shared.lock().await;
    assert_eq!(st.config.enabled, st.switch.is_on());
    assert_eq!(st.status.held, st.held.map(Held::kind));
    (st.config.enabled, st.held)
}

async fn a_moment() {
    tokio::time::sleep(Duration::from_millis(150)).await;
}

const OLD: [LumePart; 3] = [LumePart::Bar, LumePart::Settings, LumePart::Window];

#[tokio::test]
async fn with_an_old_part_it_is_on_hold_and_goes_on_by_itself_once_the_part_is_there() {
    for part in OLD {
        let held = Held::Old(part);
        let (shared, file) = starts(&format!("old-{part:?}"), Some(held)).await;
        assert_eq!(on(&shared).await, (false, Some(held)));
        assert_eq!(shared.lock().await.status.off_notice.as_deref(), held.notice());
        assert_eq!(A11Y_ASKED.get(), 0, "it asks no app for anything");
        assert!(shared.lock().await.wm_state.windows.is_empty(), "and reads nothing");
        assert_eq!((saved(&file)["enabled"].clone(), saved(&file)["of_the_future"].clone()), (json!(true), json!(7)));
        // whoever asks for something reads which part it is
        let reply = dispatch_request(a_prompt("abre o firefox"), &shared).await;
        assert_eq!(reply.error.as_deref(), Some(held.says()));
        // other settings may change meanwhile, and what the user chose is not lost by that
        let config = shared.lock().await.config.clone();
        assert!(dispatch_request(ClientRequest::UpdateConfig { config: DiveConfig { voice_reply: true, ..config } }, &shared).await.ok);
        assert_eq!((saved(&file)["enabled"].clone(), saved(&file)["voice_reply"].clone()), (json!(true), json!(true)));
        assert_eq!(on(&shared).await, (false, Some(held)));
        FOUND.set(None);
        a_moment().await;
        assert_eq!(on(&shared).await, (true, None), "{part:?}");
        assert_eq!((shared.lock().await.status.off_notice.clone(), A11Y_ASKED.get()), (None, 1));
    }
}

#[tokio::test]
async fn a_slow_bar_is_waited_for_and_nothing_is_written_or_said() {
    let (shared, file) = starts("slow-bar", Some(Held::WaitsForBar)).await;
    let before = fs::metadata(&file).unwrap().modified().unwrap();
    assert_eq!(on(&shared).await, (false, Some(Held::WaitsForBar)));
    let st = shared.lock().await;
    assert_eq!((st.status.held, st.status.off_notice.clone()), (Some(Hold::Waits), None));
    assert!(st.wm_state.windows.is_empty(), "nothing is read meanwhile");
    drop(st);
    assert_eq!(A11Y_ASKED.get(), 1, "the apps that open with the session do not wait");
    FOUND.set(None);
    a_moment().await;
    assert_eq!(on(&shared).await, (true, None));
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), before, "nobody wrote the file");
    // it never says anything: an old one
    let (shared, _) = starts("mute-bar", Some(Held::WaitsForBar)).await;
    FOUND.set(Some(Held::Old(LumePart::Bar)));
    a_moment().await;
    assert_eq!(on(&shared).await, (false, Some(Held::Old(LumePart::Bar))));
    assert_eq!(shared.lock().await.status.off_notice.as_deref(), Held::Old(LumePart::Bar).notice());
}

#[tokio::test]
async fn a_bar_that_falls_and_comes_back_does_not_stop_the_dive_and_an_older_one_does() {
    let (shared, _) = starts("bar-falls", None).await;
    assert_eq!(on(&shared).await, (true, None));
    FOUND.set(Some(Held::WaitsForBar));
    parts::check(&shared).await;
    assert_eq!(on(&shared).await, (true, None), "whoever takes a picture waits for it");
    FOUND.set(Some(Held::Old(LumePart::Bar)));
    let reply = dispatch_request(a_prompt("abre o firefox"), &shared).await;
    assert_eq!(reply.error.as_deref(), Some(Held::Old(LumePart::Bar).says()), "it is seen before anything is asked of a model");
    assert_eq!(on(&shared).await, (false, Some(Held::Old(LumePart::Bar))));
}

#[tokio::test]
async fn the_click_does_not_turn_it_on_with_an_old_part_and_turns_it_off_on_hold() {
    for part in OLD {
        FOUND.set(Some(Held::Old(part)));
        let (shared, file) = started_with(&format!("parts-click-{part:?}"), r#"{"enabled": false, "default_mode": "act"}"#);
        let reply = dispatch_request(ClientRequest::SetControl { on: true }, &shared).await;
        assert_eq!(reply.error.as_deref(), Held::Old(part).notice());
        assert_eq!((on(&shared).await, saved(&file)["enabled"].clone()), ((false, None), json!(false)), "{part:?}");
        FOUND.set(None);
        a_moment().await;
        assert_eq!(on(&shared).await, (false, None), "{part:?}: that was no yes");
    }
    // a young bar is no reason to say no
    FOUND.set(Some(Held::WaitsForBar));
    let (shared, file) = started_with("parts-click-young", r#"{"enabled": false, "default_mode": "act"}"#);
    shared.lock().await.config.claude_bin = Some(FakeCli::mute("parts-click-young").bin);
    assert!(dispatch_request(ClientRequest::SetControl { on: true }, &shared).await.ok);
    assert_eq!((on(&shared).await, saved(&file)["enabled"].clone()), ((true, None), json!(true)));
    // on hold, the user turns it off, and it stays off
    let (shared, file) = starts("off-on-hold", Some(Held::Old(LumePart::Bar))).await;
    assert!(dispatch_request(ClientRequest::SetControl { on: false }, &shared).await.ok);
    assert_eq!((on(&shared).await, saved(&file)["enabled"].clone()), ((false, None), json!(false)));
    FOUND.set(None);
    a_moment().await;
    assert_eq!(on(&shared).await, (false, None));
    assert_eq!(shared.lock().await.status.off_notice, None);
}
