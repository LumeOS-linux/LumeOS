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

#[tokio::test]
async fn wherever_esc_finds_a_request_nothing_of_it_goes_out() {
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
                // It was sent before Esc, and lume-comp is the one to stop it.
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

/// The Dive was turned on just now, and a request in its window waits until it is awake. Stopped meanwhile, it never
/// begins; the next one does.
#[tokio::test]
async fn a_request_that_waits_for_the_dive_to_wake_up_can_be_stopped() {
    stopped_while_it_waits().await;
}

async fn stopped_while_it_waits() {
    for (name, how) in [("button", 0), ("esc", 1), ("nobody", 2)] {
        let (sock, seen) = fake_comp(&format!("esc-asleep-{name}"), "ok");
        let shared = acting(&sock);
        shared.lock().await.awake.send_replace(false);
        let mut events = shared.lock().await.events_tx.subscribe();
        let (mut lines, mut write) = connect_as(&shared, Peer::Hud);
        send_line(&mut write, &a_prompt("rola pra baixo")).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!shared.lock().await.turn_open, "{name}: it waits");
        match how {
            0 => assert!(asks_as(&shared, Peer::Hud, &ClientRequest::Stop).await.ok),
            1 => on_aborted(&mut *shared.lock().await, 0, DiveAbortReason::DoubleEscape, None),
            _ => {}
        }
        shared.lock().await.awake.send_replace(true);
        let _ = answer(&mut lines).await;
        let (ok, summary) = finished(&mut events).await;
        assert_eq!((ok, inputs(&seen) > 0), (how == 2, how == 2), "{name}: {summary}");
        if how < 2 {
            assert!(asks_as(&shared, Peer::Hud, &a_prompt("rola pra baixo")).await.ok);
            assert!(finished(&mut events).await.0 && inputs(&seen) > 0, "{name}: what is asked after the stop goes on");
        }
    }
}

/// BANCADA: the test as it is on main, over and over beside the whole suite. What was it told, and what went out?
#[tokio::test(flavor = "current_thread")]
async fn bancada_the_old_test_over_and_over() {
    let mut told = std::collections::BTreeMap::<(String, usize, bool), usize>::new();
    let began = Instant::now();
    let mut rounds = 0;
    while began.elapsed() < Duration::from_secs(100) {
        let (sock, seen) = fake_comp_showing(&format!("esc-old-{}", rounds % 50), "ok", vec![Some(alone("1", "firefox", PLACE))]);
        let shared = acting(&sock);
        shared.lock().await.outside_may_act = true;
        let gate = { Arc::clone(&shared.lock().await.lease_gate) };
        let held = gate.lock().await;
        let ours = Arc::strong_count(&gate);
        let (mut lines, mut write) = connect_as(&shared, Peer::Other);
        send_line(&mut write, &a_key()).await;
        let waits = async {
            while shared.lock().await.holders == 0 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        };
        tokio::time::timeout(Duration::from_secs(5), waits).await.expect("it waits for the controls");
        on_aborted(&mut *shared.lock().await, 0, DiveAbortReason::DoubleEscape, None);
        let in_line = Arc::strong_count(&gate) > ours;
        shared.lock().await.shut_outside(false);
        drop(held);
        let said: DaemonReply = serde_json::from_str(&answer(&mut lines).await).unwrap();
        *told.entry((said.error.unwrap_or_else(|| "OK".into()), inputs(&seen), in_line)).or_default() += 1;
        rounds += 1;
    }
    println!("ANTIGO {rounds} voltas");
    for ((said, went, in_line), n) in told {
        println!("ANTIGO {n}x entradas={went} na_fila={in_line} «{said}»");
    }
}

/// BANCADA: with the defect planted, where does Esc let something through?
#[tokio::test]
async fn bancada_with_the_defect_something_goes_out() {
    let cases = [
        ("outside-key", Asks::Outside, a_key()),
        ("outside-window", Asks::Outside, focus_on("1")),
        ("model-key", Asks::Model, a_key()),
        ("model-window", Asks::Model, focus_on("1")),
    ];
    for planted in [false, true] {
        PLANT.set(planted);
        for (name, asks, ask) in &cases {
            let (mut all, mut through) = (Vec::new(), Vec::new());
            for at in 0.. {
                let told = esc_at(&format!("esc-p{planted}-{name}-{at}"), *asks, ask, Some(at)).await;
                if told.over || told.late {
                    break;
                }
                all.push((at, told.counted, told.in_line, told.went, told.said.error.clone()));
                if told.went > 0 {
                    through.push(at);
                }
            }
            println!("PLANTADO={planted} {name}: {} pontos, passou em {through:?}", all.len());
            for one in all {
                println!("  PONTO {one:?}");
            }
        }
    }
}

/// BANCADA: without the fix, a request stopped while it waited begins. It has to fail.
#[tokio::test]
#[should_panic(expected = "button")]
async fn bancada_without_the_fix_the_stopped_request_begins() {
    PLANT.set(true);
    stopped_while_it_waits().await;
}
