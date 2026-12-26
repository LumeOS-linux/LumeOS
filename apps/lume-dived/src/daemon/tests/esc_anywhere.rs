// SPDX-License-Identifier: GPL-3.0-or-later
//! Esc twice at many moments of a request, from when it is read to when it was carried out, with the controls taken by
//! somebody else for the first part of the way. Whoever wants the state gets it in turn, so a test that asks for it all
//! along comes between the uses the daemon makes of it: also after a request was counted in `holders` and before its
//! task began. Each moment is a run of its own, so on a busy machine one may be left out.

use super::*;

/// Who asks: a program outside, or the model of the turn under way.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Asks {
    Outside,
    Model,
}

struct Told {
    said: DaemonReply,
    /// How many inputs and window actions lume-comp was sent.
    went: usize,
    /// Something was on its way when Esc came: that may be too late.
    late: bool,
    /// It had its answer before Esc came.
    over: bool,
    /// It had been in line for the controls when Esc came, or was in it.
    in_line: bool,
    /// It was counted among those that take the controls when Esc came.
    counted: bool,
}

/// Esc twice comes at the turn `at` of the state. Whoever has the controls lets go of them one turn after the request
/// stands in line for them. With `None` nobody presses it.
async fn esc_at(name: &str, asks: Asks, ask: &ClientRequest, at: Option<usize>) -> Told {
    let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(alone("1", "firefox", PLACE))]);
    let shared = acting(&sock);
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let mut held = Some(gate.lock().await);
    let ours = Arc::strong_count(&gate);

    let mut st = Arc::clone(&shared).lock_owned().await;
    st.outside_may_act = true;
    let (peer, turn) = match asks {
        Asks::Outside => (Peer::Other, None),
        Asks::Model => {
            st.turn_open = true;
            st.active_cancel = Some(watch::channel(false).0);
            st.turn_gen = st.halt.load(Ordering::Acquire);
            (Peer::Model, Some(st.turn_gen))
        }
    };
    let (client, server) = UnixStream::pair().unwrap();
    tokio::spawn(serve(server, Arc::clone(&shared), peer, turn));
    let (read, mut write) = client.into_split();
    let mut lines = BufReader::new(read).lines();
    send_line(&mut write, ask).await;

    let before = st.sent();
    let (mut turns, mut in_line, mut counted) = (0, false, false);
    let over = loop {
        // Whoever wants the state next is in line for it by the end of this.
        tokio::time::sleep(Duration::from_millis(2)).await;
        // Whoever stands in line for the controls has the gate in its hand as well.
        let waits = held.is_some() && Arc::strong_count(&gate) > ours;
        in_line |= waits;
        let over = counted && st.holders == 0;
        counted |= st.holders > 0;
        if over || at == Some(turns) {
            break over;
        }
        turns += 1;
        assert!(turns < 4000, "it never ends");
        if waits {
            // One turn in line, and then the controls are free.
            held = None;
        }
        drop(st);
        st = Arc::clone(&shared).lock_owned().await;
    };
    // It counts as sent only once its answer is there.
    let late = st.sent() != before || !carried_out(&seen).is_empty();
    if at.is_some() && !over {
        on_aborted(&mut st, 0, DiveAbortReason::DoubleEscape, None);
        if counted {
            // The user lets programs act again before it is its turn, and it is of before all the same.
            st.shut_outside(false);
        }
    }
    drop(st);
    drop(held);
    let said = serde_json::from_str(&answer(&mut lines).await).unwrap();
    Told { said, went: carried_out(&seen).len(), late, over, in_line, counted }
}

#[test]
fn wherever_esc_finds_a_request_nothing_of_it_goes_out() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_anywhere::wherever_esc_finds_a_request_nothing_of_it_goes_out", wherever_esc_finds_a_request_nothing_of_it_goes_out_now);
}

async fn wherever_esc_finds_a_request_nothing_of_it_goes_out_now() {
    let cases = [
        ("outside-key", Asks::Outside, a_key()),
        ("outside-window", Asks::Outside, focus_on("1")),
        ("model-key", Asks::Model, a_key()),
        ("model-window", Asks::Model, focus_on("1")),
    ];
    for (name, asks, ask) in cases {
        let free = esc_at(&format!("esc-never-{name}"), asks, &ask, None).await;
        assert!(free.said.ok && free.went == 1, "{name}: without Esc it is carried out: {:?}, {}", free.said, free.went);
        let (mut on_the_way, mut in_line, mut after) = (0, 0, 0);
        for at in 0.. {
            let told = esc_at(&format!("esc-{name}-{at}"), asks, &ask, Some(at)).await;
            if told.over || told.late {
                // It was sent before Esc, and lume-comp is the one to stop it. Once, whatever became of it.
                assert_eq!(told.went, 1, "{name}, {at}: {:?}", told.said);
                assert!(told.said.ok || !told.over, "{name}, {at}: {:?}", told.said);
                break;
            }
            assert_eq!(told.went, 0, "{name}, {at}: {:?}", told.said);
            assert!(!told.said.ok && told.said.error.is_some(), "{name}, {at}: {:?}", told.said);
            match (told.counted, told.in_line) {
                (true, false) => on_the_way += 1,
                (true, true) if in_line == 0 => in_line += 1,
                (true, true) => after += 1,
                (false, _) => {}
            }
        }
        assert!(on_the_way > 0 && in_line > 0 && after > 0, "{name}: {on_the_way} on the way, {in_line} in line, {after} after it");
    }
}

/// The Dive was turned on just now, and a request in its window waits until it is awake. lume-comp knows of Esc all that time.
/// Stopped meanwhile, the request never begins; the next one does.
#[test]
fn a_request_that_waits_for_the_dive_to_wake_up_can_be_stopped() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_anywhere::a_request_that_waits_for_the_dive_to_wake_up_can_be_stopped", a_request_that_waits_for_the_dive_to_wake_up_can_be_stopped_now);
}

async fn a_request_that_waits_for_the_dive_to_wake_up_can_be_stopped_now() {
    for name in ["button", "esc", "locked", "restarted", "gone", "nobody"] {
        let (sock, seen) = fake_comp(&format!("turn-asleep-{name}"), "ok");
        let shared = acting(&sock);
        shared.lock().await.awake.send_replace(false);
        let mut events = shared.lock().await.events_tx.subscribe();
        let (mut lines, mut write) = connect_as(&shared, Peer::Hud);
        send_line(&mut write, &a_prompt("rola pra baixo")).await;
        waits_to_wake(&shared).await;
        assert!(!shared.lock().await.turn_open, "{name}: it waits");
        // lume-comp has no turn to stop, so it tells nobody
        let escapes = |why| ESCAPES.lock().unwrap().push((sock.clone(), Accepted::now().ms(), why));
        match name {
            "button" => assert!(asks_as(&shared, Peer::Hud, &ClientRequest::Stop).await.ok),
            "esc" => escapes(ESCAPED_SINCE),
            "locked" => escapes("refused: the session was locked after the request was accepted"),
            "restarted" => escapes("refused: lume-comp was not listening when the request was accepted"),
            // it went down, and is not back yet
            "gone" => {
                fs::remove_file(&sock).unwrap();
                shared.lock().await.needs_a_turn = true;
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
        shared.lock().await.awake.send_replace(true);
        let _ = answer(&mut lines).await;
        let (ok, summary) = finished(&mut events).await;
        let goes_on = name == "nobody";
        assert_eq!((ok, inputs(&seen) > 0), (goes_on, goes_on), "{name}: {summary}");
        if !goes_on {
            assert!(!seen.lock().unwrap().iter().any(|r| r["op"] == "dive_acquire"), "{name}: nor are the controls asked for");
        }
        if !goes_on && name != "gone" {
            assert!(asks_as(&shared, Peer::Hud, &a_prompt("rola pra baixo")).await.ok);
            assert!(finished(&mut events).await.0 && inputs(&seen) > 0, "{name}: what is asked after the stop goes on");
        }
    }
}

/// lume-comp does not listen as the turn begins: the screen is locked, or it is too busy to answer. The turn does not begin.
#[test]
fn a_request_with_nobody_listening_does_not_begin() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_anywhere::a_request_with_nobody_listening_does_not_begin", a_request_with_nobody_listening_does_not_begin_now);
}

async fn a_request_with_nobody_listening_does_not_begin_now() {
    for name in ["turn-first-locked", "turn-first-busy"] {
        let (sock, seen) = fake_comp(name, "ok");
        let shared = acting(&sock);
        let mut events = shared.lock().await.events_tx.subscribe();
        let asked = |op: &str| seen.lock().unwrap().iter().filter(|r| r["op"] == op).count();
        let _ = asks_as(&shared, Peer::Hud, &a_prompt("rola pra baixo")).await;
        let (ok, summary) = finished(&mut events).await;
        assert!(!ok && inputs(&seen) == 0, "{name}: {summary}");
        assert_eq!((asked("dive_turn"), asked("dive_acquire")), (1, 0), "{name}: nor is another turn opened for it");
        // lume-comp listens again.
        assert!(asks_as(&shared, Peer::Hud, &a_prompt("rola pra baixo")).await.ok);
        assert!(finished(&mut events).await.0 && inputs(&seen) > 0, "{name}: asked again, it is done");
    }
}

/// It went to another terminal between the turn and the controls: the request ends, and nobody asks again by themselves.
#[test]
fn a_lume_comp_that_stopped_listening_gives_no_controls_and_is_not_asked_again() {
    crate::daemon::tests::stack::stays_within("daemon::tests::esc_anywhere::a_lume_comp_that_stopped_listening_gives_no_controls_and_is_not_asked_again", a_lume_comp_that_stopped_listening_gives_no_controls_and_is_not_asked_again_now);
}

async fn a_lume_comp_that_stopped_listening_gives_no_controls_and_is_not_asked_again_now() {
    let (sock, seen) = fake_comp("turn-elsewhere", "refused: lume-comp is not listening");
    let shared = acting(&sock);
    let mut events = shared.lock().await.events_tx.subscribe();
    let _ = asks_as(&shared, Peer::Hud, &a_prompt("rola pra baixo")).await;
    let (ok, summary) = finished(&mut events).await;
    assert_eq!((ok, summary.as_str(), inputs(&seen)), (false, LOST, 0));
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_acquire").count(), 1);
}
