// SPDX-License-Identifier: GPL-3.0-or-later
//! Esc twice between two batches of a program outside, when the Dive has no controls: see [`Ear`].

use super::*;

/// The Dive with a lume-comp that knows turns, the file that says that programs may not act, and what was sent.
fn begins(name: &str, hears_for: Duration) -> (Arc<Mutex<SharedState>>, Arc<std::sync::Mutex<Vec<Value>>>, PathBuf) {
    let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(alone("1", "firefox", PLACE))]);
    let shared = acting(&sock);
    let mark = sock.with_file_name("esc");
    let _ = fs::remove_file(&mark);
    {
        let mut st = shared.try_lock().unwrap();
        (st.esc_mark, st.hears_outside_for, st.outside_may_act) = (mark.clone(), hears_for, true);
    }
    (shared, seen, mark)
}

const LONG: Duration = Duration::from_secs(60);

fn turned_down() -> ClientRequest {
    let keys = json!(["fails: refused: the keyboard is elsewhere"]);
    ClientRequest::McpSteps { steps: vec![json!({ "type": "key_combo", "keys": keys })], reason: None, coord_space: None }
}

/// The number of the turn that listens.
async fn ear(shared: &Arc<Mutex<SharedState>>) -> Option<u64> {
    shared.lock().await.ear.as_ref().map(|ear| ear.turn.number)
}

/// The turns that lume-comp was told of, and the ones that are over.
fn turns(seen: &std::sync::Mutex<Vec<Value>>) -> (Vec<u64>, Vec<u64>) {
    let all = |op: &str| seen.lock().unwrap().iter().filter(|r| r["op"] == op).map(|r| r["turn"].as_u64().unwrap()).collect();
    (all("dive_turn"), all("turn_over"))
}

async fn until(what: &str, mut done: impl AsyncFnMut() -> bool) {
    let waits = async {
        while !done().await {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    assert!(tokio::time::timeout(Duration::from_secs(5), waits).await.is_ok(), "{what}");
}

#[test]
fn esc_twice_between_two_batches_turns_the_second_down() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_between::esc_twice_between_two_batches_turns_the_second_down", esc_twice_between_two_batches_turns_the_second_down_now);
}

async fn esc_twice_between_two_batches_turns_the_second_down_now() {
    let (shared, seen, mark) = begins("turn-between", LONG);
    assert!(asks_as(&shared, Peer::Other, &a_key()).await.ok);
    let number = ear(&shared).await.expect("it listens");
    assert!(shared.lock().await.lease.is_none() && turns(&seen) == (vec![number], vec![]));
    // there is no moment in between in which nobody listens
    let at = |op: &str| seen.lock().unwrap().iter().position(|r| r["op"] == op);
    until("the controls go back", async || at("let_go").is_some()).await;
    assert!(at("dive_turn") < at("let_go"), "{:?}", seen.lock().unwrap());
    on_aborted(&mut *shared.lock().await, 0, DiveAbortReason::DoubleEscape, Some(number));
    assert!(shared.lock().await.status.outside_shut && ear(&shared).await.is_none() && mark.exists());
    for act in [a_key(), a_prompt("fecha essa janela")] {
        assert_eq!(asks_as(&shared, Peer::Other, &act).await.error.as_deref(), Some(crate::peer::OUTSIDE_SHUT));
    }
    assert_eq!(inputs(&seen), 1);
}

/// The next batch is there before the daemon hears of it: lume-comp turns it down by the turn it is asked for with.
#[test]
fn esc_twice_that_the_daemon_did_not_hear_of_yet_turns_the_next_batch_down() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_between::esc_twice_that_the_daemon_did_not_hear_of_yet_turns_the_next_batch_down", esc_twice_that_the_daemon_did_not_hear_of_yet_turns_the_next_batch_down_now);
}

async fn esc_twice_that_the_daemon_did_not_hear_of_yet_turns_the_next_batch_down_now() {
    let (shared, seen, _) = begins("turn-unheard", LONG);
    for sent in 1..=2 {
        assert!(asks_as(&shared, Peer::Other, &a_key()).await.ok && inputs(&seen) == sent);
    }
    let number = ear(&shared).await.expect("it listens");
    let asked: Vec<Value> = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_acquire").map(|r| r["turn"].clone()).collect();
    assert_eq!((asked, turns(&seen).0), (vec![Value::Null, json!(number)], vec![number]));
    seen.lock().unwrap().push(json!({ "op": "esc_twice" }));
    assert!(asks_as(&shared, Peer::Other, &a_key()).await.error.is_some_and(|why| why.contains(STOPPED)));
    assert!(shared.lock().await.status.outside_shut && inputs(&seen) == 2);
}

#[test]
fn a_request_of_the_user_begins_while_esc_is_listened_for() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_between::a_request_of_the_user_begins_while_esc_is_listened_for", a_request_of_the_user_begins_while_esc_is_listened_for_now);
}

async fn a_request_of_the_user_begins_while_esc_is_listened_for_now() {
    let (shared, seen, _) = begins("turn-users", LONG);
    assert!(asks_as(&shared, Peer::Other, &a_key()).await.ok);
    let number = ear(&shared).await.expect("it listens");
    for way in ["window", "voice"] {
        let before = inputs(&seen);
        let reply = match way {
            "window" => asks_as(&shared, Peer::Hud, &a_prompt("rola pra baixo")).await,
            _ => start_prompt_turn(&shared, "rola pra baixo".into(), None, None).await,
        };
        assert!(reply.ok, "{way}: {reply:?}");
        until_sent(&seen, before + 1).await;
        let turn = shared.lock().await.turns;
        until("it ends", async || !shared.lock().await.turn_open).await;
        assert_eq!(shared.lock().await.status.phase, DivePhase::Idle, "{way}");
        // it has a turn of its own, and the other one is still there
        let (begun, over) = turns(&seen);
        assert!(begun.last() == Some(&turn) && !over.contains(&number) && ear(&shared).await == Some(number), "{way}: {begun:?} {over:?}");
        let lease = seen.lock().unwrap().iter().rfind(|r| r["op"] == "dive_acquire").map(|r| r["turn"].clone());
        assert_eq!(lease, Some(json!(turn)), "{way}");
    }
    // Esc twice in a request of the user stops both
    let turn = {
        let mut st = shared.lock().await;
        open_turn(&mut st);
        st.turns
    };
    open_comp_turn(&shared, turn, Accepted::now()).await;
    let mut st = shared.lock().await;
    on_aborted(&mut st, 0, DiveAbortReason::DoubleEscape, Some(number));
    assert!(st.status.outside_shut && st.stopped_by.is_none(), "this one is of the programs outside");
    on_aborted(&mut st, 0, DiveAbortReason::DoubleEscape, Some(turn));
    assert_eq!(st.stopped_by, Some(ESCAPED));
}

#[test]
fn after_a_while_without_an_act_it_is_over_and_nothing_is_left() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_between::after_a_while_without_an_act_it_is_over_and_nothing_is_left", after_a_while_without_an_act_it_is_over_and_nothing_is_left_now);
}

async fn after_a_while_without_an_act_it_is_over_and_nothing_is_left_now() {
    let (shared, seen, mark) = begins("turn-ends", Duration::from_millis(250));
    assert!(asks_as(&shared, Peer::Other, &a_key()).await.ok);
    let number = ear(&shared).await.expect("it listens");
    // a daemon that broke off now does not know whether Esc came
    assert!(comes_up_shut(&mark));
    // another act makes it longer, on the same connection
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(asks_as(&shared, Peer::Other, &a_key()).await.ok);
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert_eq!(ear(&shared).await, Some(number));
    until("it ends", async || ear(&shared).await.is_none()).await;
    until("lume-comp is told", async || turns(&seen) == (vec![number], vec![number])).await;
    assert!(!comes_up_shut(&mark) && !shared.lock().await.status.outside_shut);
    assert!(asks_as(&shared, Peer::Other, &a_key()).await.ok);
}

#[test]
fn only_what_went_out_is_listened_after_and_no_program_ends_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_between::only_what_went_out_is_listened_after_and_no_program_ends_it", only_what_went_out_is_listened_after_and_no_program_ends_it_now);
}

async fn only_what_went_out_is_listened_after_and_no_program_ends_it_now() {
    let (shared, seen, _) = begins("turn-only-acts", LONG);
    let quiet = [turned_down(), ClientRequest::McpContext { include_a11y: false }, ClientRequest::GetStatus];
    for req in &quiet {
        let _ = asks_as(&shared, Peer::Other, req).await;
        assert_eq!(ear(&shared).await, None, "{req:?}");
    }
    assert!(asks_as(&shared, Peer::Other, &a_key()).await.ok);
    let until = async || shared.lock().await.ear.as_ref().map(|ear| (ear.turn.number, ear.until));
    let first = until().await;
    assert!(first.is_some());
    // neither what is turned down nor what only looks makes it longer, and what stops or turns something off does not end it
    for req in quiet.iter().chain(&[ClientRequest::Stop, ClientRequest::SetControl { on: false }, ClientRequest::HudHide]) {
        let _ = asks_as(&shared, Peer::Other, req).await;
        assert_eq!(until().await, first, "{req:?}");
    }
    assert!(turns(&seen).1.is_empty());
    // what is asked for in the same moment as the stop would be stopped too
    tokio::time::sleep(Duration::from_millis(5)).await;
    // each thing that acts
    for act in [
        ClientRequest::McpWindowAction { action: lume_wm::WmAction::FocusWindow { id: "1".into() } },
        ClientRequest::McpSteps { steps: vec![json!({ "type": "scroll", "dy": 300 })], reason: None, coord_space: None },
    ] {
        shared.lock().await.ear = None;
        assert!(asks_as(&shared, Peer::Other, &act).await.ok, "{act:?}");
        assert!(ear(&shared).await.is_some(), "{act:?}");
    }
}

/// Where nobody would hear Esc no program outside acts until the user lets it.
#[test]
fn what_cannot_be_listened_to_counts_as_stopped() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_between::what_cannot_be_listened_to_counts_as_stopped", what_cannot_be_listened_to_counts_as_stopped_now);
}

async fn what_cannot_be_listened_to_counts_as_stopped_now() {
    // lume-comp turns it down, as with the screen locked, or goes away a moment later
    for name in ["turn-refused", "turn-cut"] {
        let (shared, seen, mark) = begins(name, LONG);
        assert!(asks_as(&shared, Peer::Other, &a_key()).await.ok, "{name}");
        until(name, async || shared.lock().await.status.outside_shut).await;
        assert_eq!(asks_as(&shared, Peer::Other, &a_key()).await.error.as_deref(), Some(crate::peer::OUTSIDE_SHUT), "{name}");
        assert!(ear(&shared).await.is_none() && mark.exists() && inputs(&seen) == 1, "{name}");
        // and the window lets them, as after Esc
        shared.lock().await.shut_outside(false);
        assert!(!mark.exists(), "{name}");
    }
    for name in ["turn-locked", "turn-missed"] {
        let (shared, seen, _) = begins(name, LONG);
        assert!(asks_as(&shared, Peer::Other, &a_key()).await.ok, "{name}");
        let number = ear(&shared).await;
        {
            let mut st = shared.lock().await;
            if name == "turn-locked" { on_aborted(&mut st, 0, DiveAbortReason::SessionLocked, number) } else { missed(&mut st) }
        }
        assert_eq!(asks_as(&shared, Peer::Other, &a_key()).await.error.as_deref(), Some(crate::peer::OUTSIDE_SHUT), "{name}");
        assert_eq!(inputs(&seen), 1, "{name}");
    }
}

#[test]
fn a_dive_turned_off_listens_to_nothing() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_between::a_dive_turned_off_listens_to_nothing", a_dive_turned_off_listens_to_nothing_now);
}

async fn a_dive_turned_off_listens_to_nothing_now() {
    let (shared, _, mark) = begins("turn-off", LONG);
    assert!(asks_as(&shared, Peer::Other, &a_key()).await.ok && ear(&shared).await.is_some());
    shared.lock().await.allow(DiveMode::Act, false);
    assert!(ear(&shared).await.is_none() && !mark.exists());
}

/// A program may ask through the Dive itself, one request after the other.
#[test]
fn a_request_that_a_program_makes_is_listened_after_as_well() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_between::a_request_that_a_program_makes_is_listened_after_as_well", a_request_that_a_program_makes_is_listened_after_as_well_now);
}

async fn a_request_that_a_program_makes_is_listened_after_as_well_now() {
    for (peer, listens) in [(Peer::Other, true), (Peer::Hud, false)] {
        let (shared, seen, _) = begins(&format!("turn-asked-{listens}"), LONG);
        assert!(asks_as(&shared, peer, &a_prompt("rola pra baixo")).await.ok);
        until_sent(&seen, 1).await;
        until("it ends", async || !shared.lock().await.turn_open).await;
        let turn = shared.lock().await.turns;
        assert_eq!(ear(&shared).await, listens.then_some(turn), "{peer:?}");
        // the connection is the one that the turn had
        assert_eq!(turns(&seen).0, [turn], "{peer:?}");
        if listens {
            assert!(turns(&seen).1.is_empty());
            on_aborted(&mut *shared.lock().await, 0, DiveAbortReason::DoubleEscape, Some(turn));
            assert_eq!(asks_as(&shared, peer, &a_prompt("rola pra baixo")).await.error.as_deref(), Some(crate::peer::OUTSIDE_SHUT));
        }
    }
}

/// R-PILHA, N1: however the request of a program ends, Esc twice after it is heard, or nobody outside acts.
#[test]
fn a_request_of_a_program_that_is_cut_short_is_listened_after_as_well() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_between::a_request_of_a_program_that_is_cut_short_is_listened_after_as_well", a_request_of_a_program_that_is_cut_short_is_listened_after_as_well_now);
}

async fn a_request_of_a_program_that_is_cut_short_is_listened_after_as_well_now() {
    for (name, shuts) in [("stop", false), ("replaced", false), ("users", false), ("left", false), ("locked", true), ("lost", true), ("on-its-way", false)] {
        let (shared, seen, _) = begins(&format!("turn-short-{name}"), LONG);
        let slow = FakeCli::mute(&format!("turn-short-{name}"));
        shared.lock().await.config.claude_bin = Some(slow.bin.clone());
        assert!(asks_as(&shared, Peer::Other, &a_prompt("compara os dois projetos")).await.ok, "{name}");
        until("it has the controls", async || shared.lock().await.lease.is_some()).await;
        let (turn, epoch) = {
            let st = shared.lock().await;
            (st.turns, st.turn_gen)
        };
        assert!(shared.lock().await.turn_of_outside.is_some(), "{name}");
        if name == "on-its-way" {
            // its answer did not come yet, so nobody counted it
            shared.lock().await.lent_to = Some((1, epoch));
        } else {
            in_task(epoch, dispatch_ops(&shared, &key())).await.unwrap();
        }
        match name {
            "stop" | "on-its-way" => assert!(asks_as(&shared, Peer::Other, &ClientRequest::Stop).await.ok),
            "replaced" => assert!(asks_as(&shared, Peer::Other, &a_prompt("compara os outros dois projetos")).await.ok),
            "users" => assert!(asks_as(&shared, Peer::Hud, &a_prompt("compara os outros dois projetos")).await.ok),
            "left" => shared.lock().await.end_what_runs(FRONT_MOVED),
            "locked" => on_aborted(&mut *shared.lock().await, 0, DiveAbortReason::SessionLocked, Some(turn)),
            _ => unheard(&mut *shared.lock().await),
        }
        if shuts {
            assert!(shared.lock().await.status.outside_shut && ear(&shared).await.is_none(), "{name}");
        } else {
            assert_eq!(ear(&shared).await, Some(turn), "{name}: on the connection that it had");
            assert!(!turns(&seen).1.contains(&turn), "{name}");
            // two presses for one that was replaced and the one that runs
            on_aborted(&mut *shared.lock().await, 0, DiveAbortReason::DoubleEscape, Some(turn));
        }
        let before = inputs(&seen);
        for act in [a_key(), a_prompt("rola pra baixo")] {
            assert_eq!(asks_as(&shared, Peer::Other, &act).await.error.as_deref(), Some(crate::peer::OUTSIDE_SHUT), "{name}");
        }
        assert_eq!(inputs(&seen), before, "{name}");
    }
    // one that did nothing leaves nothing
    let (shared, _, _) = begins("turn-short-quiet", LONG);
    let slow = FakeCli::mute("turn-short-quiet");
    shared.lock().await.config.claude_bin = Some(slow.bin.clone());
    assert!(asks_as(&shared, Peer::Other, &a_prompt("compara os dois projetos")).await.ok);
    until("it has the controls", async || shared.lock().await.lease.is_some()).await;
    assert!(asks_as(&shared, Peer::Other, &ClientRequest::Stop).await.ok);
    assert!(ear(&shared).await.is_none() && !shared.lock().await.status.outside_shut);
}

/// R-PILHA, m1.
#[test]
fn a_program_that_takes_pictures_all_along_does_not_make_it_longer() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_between::a_program_that_takes_pictures_all_along_does_not_make_it_longer", a_program_that_takes_pictures_all_along_does_not_make_it_longer_now);
}

async fn a_program_that_takes_pictures_all_along_does_not_make_it_longer_now() {
    let (shared, _, _) = begins("turn-pictures", Duration::from_millis(250));
    assert!(asks_as(&shared, Peer::Other, &a_key()).await.ok);
    let began = Instant::now();
    // a picture that takes its time is there as it runs out
    shared.lock().await.holders += 1;
    until("it ends", async || ear(&shared).await.is_none()).await;
    assert!(began.elapsed() < Duration::from_millis(400), "{:?}", began.elapsed());
}
