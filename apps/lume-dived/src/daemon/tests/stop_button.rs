// SPDX-License-Identifier: GPL-3.0-or-later
//! The Stop button of the window against the daemon, with what the window itself writes to the socket (`wire.rs` of
//! `lume-dive`): the prompt waits for the Dive to wake up, and the button is pressed meanwhile.

use super::*;

#[allow(dead_code)]
#[path = "../../../../lume-dive/src/wire.rs"]
pub(super) mod wire;

#[test]
fn the_stop_button_ends_a_prompt_that_waits_for_the_dive_to_wake_up() {
    crate::daemon::tests::stack::stays_within("daemon::tests::stop_button::the_stop_button_ends_a_prompt_that_waits_for_the_dive_to_wake_up", the_stop_button_ends_a_prompt_that_waits_for_the_dive_to_wake_up_now);
}

async fn the_stop_button_ends_a_prompt_that_waits_for_the_dive_to_wake_up_now() {
    for pressed in [true, false] {
        let (sock, seen) = fake_comp(&format!("button-{pressed}"), "ok");
        let shared = acting(&sock);
        shared.lock().await.awake.send_replace(false);
        let mut events = shared.lock().await.events_tx.subscribe();
        let ours = sock.with_extension("dived");
        let _ = fs::remove_file(&ours);
        let listener = tokio::net::UnixListener::bind(&ours).unwrap();
        let there = Arc::clone(&shared);
        let daemon = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(serve(stream, Arc::clone(&there), Peer::Hud, None));
            }
        });

        let (writes, written) = watch::channel(false);
        let (to, prompt) = (ours.clone(), a_prompt("rola pra baixo"));
        let answer = tokio::spawn(async move { wire::ask(&to, &prompt, Beside::default(), writes).await });
        waits_to_wake(&shared).await;
        if pressed {
            let stops = shared.lock().await.stops;
            assert_eq!(wire::end(&ours, Some(written), vec![ClientRequest::Stop], Beside::default()).await, Ok(()));
            let heard = async {
                while shared.lock().await.stops == stops {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(20), heard).await.expect("the daemon hears of it");
        }
        assert!(!shared.lock().await.turn_open, "it still waits");
        shared.lock().await.awake.send_replace(true);
        let (ok, summary) = finished(&mut events).await;
        let runs = answer.await.unwrap().unwrap();
        assert_eq!((ok, inputs(&seen) > 0), (!pressed, !pressed), "{summary}");
        assert!(!pressed || runs.is_none(), "the window is told that nothing runs: {runs:?}");
        daemon.abort();
        let _ = fs::remove_file(&ours);
    }
}
