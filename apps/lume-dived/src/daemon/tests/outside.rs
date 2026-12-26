// SPDX-License-Identifier: GPL-3.0-or-later
//! In this version no program outside acts: only the user, in the window or by voice, and the models of their request.

use super::*;
use crate::peer::NOT_FROM_OUTSIDE;

fn begins(name: &str) -> (Arc<Mutex<SharedState>>, Arc<std::sync::Mutex<Vec<Value>>>) {
    let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(alone("1", "firefox", PLACE))]);
    (acting(&sock), seen)
}

#[test]
fn no_program_outside_acts_and_it_reads_why() {
    crate::daemon::tests::stack::stays_within("daemon::tests::outside::no_program_outside_acts_and_it_reads_why", no_program_outside_acts_and_it_reads_why_now);
}

async fn no_program_outside_acts_and_it_reads_why_now() {
    let (shared, seen) = begins("outside-acts");
    let steps = |step: Value| ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: Some("global".into()) };
    for act in [
        a_key(),
        steps(json!({ "type": "click", "x": 100, "y": 100 })),
        steps(json!({ "type": "scroll", "dy": 300 })),
        ClientRequest::McpOpen { url: Some("https://exemplo.com.br".into()), app: None, args: vec![] },
        ClientRequest::McpWindowAction { action: lume_wm::WmAction::CloseWindow { id: "1".into() } },
        a_prompt("fecha essa janela"),
        ClientRequest::Prompt { text: "o que tem aqui?".into(), mode: Some(DiveMode::Guide), engine: None },
    ] {
        assert_eq!(asks_as(&shared, Peer::Other, &act).await.error.as_deref(), Some(NOT_FROM_OUTSIDE), "{act:?}");
    }
    assert!(asked_to_act(&seen).is_empty() && shared.lock().await.turns == 0);
    for part in ["no program outside Lume Dive may act", "no setting changes that", "Trying again does not help", "Reading the screen still works"] {
        assert!(NOT_FROM_OUTSIDE.contains(part), "{part}");
    }
    // looking goes on, and so does what stops
    for req in [ClientRequest::McpContext { include_a11y: false }, ClientRequest::GetStatus, ClientRequest::Stop] {
        assert!(asks_as(&shared, Peer::Other, &req).await.ok, "{req:?}");
    }
}

#[test]
fn nothing_in_the_settings_lets_a_program_act() {
    crate::daemon::tests::stack::stays_within("daemon::tests::outside::nothing_in_the_settings_lets_a_program_act", nothing_in_the_settings_lets_a_program_act_now);
}

async fn nothing_in_the_settings_lets_a_program_act_now() {
    let (shared, seen) = begins("outside-settings");
    // whatever is in the file, and whoever writes there
    let written = json!({ "enabled": true, "enabled_for": 1, "default_mode": "act", "outside_may_act": true, "allow_outside": true });
    shared.lock().await.config = serde_json::from_value(written).unwrap();
    let on = ClientRequest::SetControl { on: true };
    for req in [on.clone(), ClientRequest::SetMode { mode: DiveMode::Act }] {
        let _ = asks_as(&shared, Peer::Other, &req).await;
    }
    // nor does the user turning the Dive on
    let _ = asks_as(&shared, Peer::Hud, &on).await;
    assert_eq!(asks_as(&shared, Peer::Other, &a_key()).await.error.as_deref(), Some(NOT_FROM_OUTSIDE));
    assert_eq!(inputs(&seen), 0);
}

#[test]
fn the_window_and_the_voice_of_the_user_act() {
    crate::daemon::tests::stack::stays_within("daemon::tests::outside::the_window_and_the_voice_of_the_user_act", the_window_and_the_voice_of_the_user_act_now);
}

async fn the_window_and_the_voice_of_the_user_act_now() {
    let (shared, seen) = begins("outside-window");
    assert!(asks_as(&shared, Peer::Hud, &a_prompt("rola pra baixo")).await.ok);
    until_sent(&seen, 1).await;
    let ends = async {
        while shared.lock().await.turn_open {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), ends).await.expect("it ends");
    let before = inputs(&seen);
    assert!(start_prompt_turn(&shared, "rola pra baixo".into(), None, None).await.ok);
    until_sent(&seen, before + 1).await;
    // the shortcut and the tray are programs outside, and what they open is the microphone
    for toggle in [ClientRequest::VoiceToggle, ClientRequest::VoiceStop, ClientRequest::HudToggle] {
        assert_ne!(asks_as(&shared, Peer::Other, &toggle).await.error.as_deref(), Some(NOT_FROM_OUTSIDE), "{toggle:?}");
    }
}

#[test]
fn the_model_of_the_turn_acts_and_only_while_it_goes_on() {
    crate::daemon::tests::stack::stays_within("daemon::tests::outside::the_model_of_the_turn_acts_and_only_while_it_goes_on", the_model_of_the_turn_acts_and_only_while_it_goes_on_now);
}

async fn the_model_of_the_turn_acts_and_only_while_it_goes_on_now() {
    let (shared, seen) = begins("outside-model");
    shared.lock().await.config.claude_bin = Some(FakeCli::mute("outside-model").bin);
    turn_that_waits(&shared).await;
    let turn = shared.lock().await.turn_gen;
    let asks = async |of: Option<u64>| {
        let (client, server) = UnixStream::pair().unwrap();
        tokio::spawn(serve(server, Arc::clone(&shared), Peer::Model, of));
        let (read, mut write) = client.into_split();
        send_line(&mut write, &a_key()).await;
        serde_json::from_str::<DaemonReply>(&answer(&mut BufReader::new(read).lines()).await).unwrap()
    };
    assert!(asks(Some(turn)).await.ok && inputs(&seen) == 1);
    // one that copied the mark has no turn, and neither has one of the turn before
    for other in [None, Some(turn - 1)] {
        assert_eq!(asks(other).await.error.as_deref(), Some("refused: that task is over"), "{other:?}");
    }
    shared.lock().await.cancel_turn_and_drop_lease(DivePhase::Idle, None);
    assert_eq!(asks(Some(turn)).await.error.as_deref(), Some("refused: that task is over"));
    assert_eq!(inputs(&seen), 1);
}

/// There is nobody to stop, so the window says nothing of it, and nothing is listened for.
#[test]
fn esc_twice_leaves_no_word_about_programs_that_could_not_act() {
    crate::daemon::tests::stack::stays_within("daemon::tests::outside::esc_twice_leaves_no_word_about_programs_that_could_not_act", esc_twice_leaves_no_word_about_programs_that_could_not_act_now);
}

async fn esc_twice_leaves_no_word_about_programs_that_could_not_act_now() {
    let (shared, _) = begins("outside-esc");
    on_aborted(&mut *shared.lock().await, 0, DiveAbortReason::DoubleEscape, None);
    let st = shared.lock().await;
    assert!(!st.status.outside_shut && st.ear.is_none());
}
