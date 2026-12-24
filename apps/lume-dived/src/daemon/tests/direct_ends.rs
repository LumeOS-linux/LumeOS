// SPDX-License-Identifier: GPL-3.0-or-later
//! However a request of the direct Dive ends, its turn ends with it for lume-comp, which keeps the Esc of the user from
//! the app for as long as one is open.

use super::*;
use crate::direct::tests::{STANDS_IN, writes};

#[derive(Debug, Clone, Copy, PartialEq)]
enum How {
    Done,
    /// The model asks the user something, and that is its answer.
    Asks,
    /// The Dive itself has a question open by then.
    HasAsked,
    /// The process of the model goes away.
    Fails,
    Stopped,
    Escaped,
    /// lume-comp takes the controls away.
    Lost,
    TurnedOff,
}

/// Until every turn that lume-comp was told of is over, and there was one.
async fn over(seen: &std::sync::Mutex<Vec<Value>>, how: How) {
    let count = |op: &str| seen.lock().unwrap().iter().filter(|r| r["op"] == op).count();
    let all = async {
        while count("dive_turn") == 0 || count("turn_over") < count("dive_turn") {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    // It is no wait of seconds: the user presses Esc for the app right after they read that it is done.
    let ended = tokio::time::timeout(Duration::from_millis(300), all).await;
    assert!(ended.is_ok(), "{how:?}: {} of {} turns are over", count("turn_over"), count("dive_turn"));
}

fn stands_in() {
    STANDS_IN.set(true);
    crate::capture::PICTURE.set(Some(crate::capture::CapturedFrame { width: 400, height: 300, logical_width: 800, logical_height: 600, ..Default::default() }));
}

#[tokio::test]
async fn however_a_direct_request_ends_the_next_esc_is_for_the_app() {
    stands_in();
    for how in [How::Done, How::Asks, How::HasAsked, How::Fails, How::Stopped, How::Escaped, How::Lost, How::TurnedOff] {
        let name = format!("turn-direct-{how:?}").to_lowercase();
        let (sock, seen) = fake_comp(&name, "ok");
        let shared = acting(&sock);
        let hangs = matches!(how, How::Stopped | How::Escaped | How::Lost | How::TurnedOff);
        let cli = match how {
            How::Fails => FakeCli::saying(&name, "read -r l\nexit 1\n"),
            How::Asks | How::HasAsked => writes(&name, &[&["say \"Qual dos dois?\"\n"]], false).0,
            _ => writes(&name, &[&["done \"Pronto.\"\n"]], hangs).0,
        };
        shared.lock().await.config.claude_bin = Some(cli.bin.clone());
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "desenha uma caixa".into(), None, None).await.ok);
        let number = {
            let mut st = shared.lock().await;
            assert!(st.is_direct(), "{how:?}");
            if how == How::HasAsked {
                st.name_asked.ask(Instant::now());
            }
            st.comp_turn.as_ref().expect("lume-comp listens while it runs").number
        };
        if hangs {
            let leased = async {
                while shared.lock().await.lease.is_none() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            };
            tokio::time::timeout(Duration::from_secs(5), leased).await.expect("it has the controls");
            let mut st = shared.lock().await;
            let lease = st.lease.as_ref().unwrap().lease_id();
            match how {
                How::Stopped => st.cancel_turn_and_drop_lease(DivePhase::Idle, None),
                How::Escaped => on_aborted(&mut st, lease, DiveAbortReason::DoubleEscape, Some(number)),
                How::Lost => on_aborted(&mut st, lease, DiveAbortReason::Superseded, None),
                _ => st.go_dark(),
            }
        }
        let (ok, summary) = finished(&mut events).await;
        assert_eq!(ok, matches!(how, How::Done | How::Asks | How::HasAsked), "{how:?}: {summary}");
        over(&seen, how).await;
        let st = shared.lock().await;
        assert!(st.comp_turn.is_none() && st.ear.is_none() && st.lease.is_none(), "{how:?}");
    }
}

/// The task itself breaks off, as in a panic.
#[tokio::test]
async fn a_direct_request_that_breaks_off_ends_its_turn_too() {
    stands_in();
    let (sock, seen) = fake_comp("turn-direct-panics", "ok");
    let shared = acting(&sock);
    let epoch = {
        let mut st = shared.lock().await;
        (st.turns, st.turn_open, st.direct) = (1, true, Some(1));
        st.turn_gen = st.halt.load(Ordering::Acquire);
        st.turn_gen
    };
    open_comp_turn(&shared, 1, Accepted::now()).await;
    let mut events = shared.lock().await.events_tx.subscribe();
    spawn_turn(&shared, 1, epoch, async { panic!("on purpose") });
    assert!(!finished(&mut events).await.0);
    over(&seen, How::Fails).await;
    assert!(shared.lock().await.comp_turn.is_none());
}
