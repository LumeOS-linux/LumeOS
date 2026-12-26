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
    Locked,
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

async fn has_the_controls(shared: &Arc<Mutex<SharedState>>) {
    let leased = async {
        while shared.lock().await.lease.is_none() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), leased).await.expect("it has the controls");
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
            // A drawing is done once something went out.
            How::Done => writes(&name, &[&["press a\n"], &["done \"Pronto.\"\n"]], false).0,
            // With a done in it the request would be over two milliseconds after it has the controls.
            _ => writes(&name, &[&["say \"Já vou\"\n"]], hangs).0,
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
            has_the_controls(&shared).await;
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

/// The user reads the Esc that lume-comp hears, for what is under way and once it stopped.
#[tokio::test]
async fn the_user_reads_how_many_escapes_it_takes() {
    stands_in();
    for (name, acquire, known, said, stops) in [
        ("turn-direct-two", "ok", false, "Parei: você apertou Esc duas vezes.", "Esc duas vezes para"),
        ("turn-direct-one", "one_escape", false, "Parei: você apertou Esc.", "Esc para"),
        // what the request before knew does not count for this one
        ("turn-direct-two-again", "ok", true, "Parei: você apertou Esc duas vezes.", "Esc duas vezes para"),
    ] {
        let (sock, _seen) = fake_comp(name, acquire);
        let shared = acting(&sock);
        let cli = writes(name, &[&[""]], true).0;
        let mut events = {
            let mut st = shared.lock().await;
            st.status.one_escape = known;
            st.config.claude_bin = Some(cli.bin.clone());
            st.events_tx.subscribe()
        };
        assert!(start_prompt_turn(&shared, "desenha uma caixa".into(), None, None).await.ok);
        has_the_controls(&shared).await;
        assert_eq!(how_to_stop(&shared).await, stops, "{name}");
        {
            let mut st = shared.lock().await;
            assert_eq!(st.status.one_escape, acquire == "one_escape", "{name}: the pill is told");
            let (lease, turn) = (st.lease.as_ref().unwrap().lease_id(), st.comp_turn.as_ref().unwrap().number);
            on_aborted(&mut st, lease, DiveAbortReason::DoubleEscape, Some(turn));
        }
        assert_eq!(finished(&mut events).await, (false, said.to_string()), "{name}");
    }
}

/// A button takes the space as the key comes up. So whoever stops a text with it down has the keyboard go on first, and nothing more
/// goes out, whatever is left of the text. With the key up, or once lume-comp took the controls, nothing goes out at all.
#[tokio::test]
async fn a_stop_with_the_space_down_presses_no_button() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Space {
        Down,
        /// lume-comp did not say yet that it is down.
        OnItsWay,
        Up,
    }
    stands_in();
    for (at, (space, how)) in [
        (Space::Down, How::Stopped),
        (Space::OnItsWay, How::Stopped),
        (Space::Up, How::Stopped),
        // a new request over it
        (Space::Down, How::Asks),
        (Space::Down, How::TurnedOff),
        (Space::Down, How::Escaped),
        // nobody stops it, and the window does not answer: it is not held for that either
        (Space::OnItsWay, How::Fails),
    ]
    .into_iter()
    .enumerate()
    {
        let what = format!("{space:?}, {how:?}");
        let name = format!("turn-stop-space-{at}");
        let (sock, seen) = fake_comp(&name, "ok");
        let shared = acting(&sock);
        {
            let mut st = shared.lock().await;
            st.wm_state.windows[0].id = "slow-space".into();
            st.wm_state.focused_window = Some("slow-space".into());
        }
        let text = if space == Space::Up { "type \"a b\"\n" } else { "type \"a b c d e f g h i j k l m n o p\"\n" };
        let cli = writes(&name, &[&[text]], true).0;
        shared.lock().await.config.claude_bin = Some(cli.bin.clone());
        assert!(start_prompt_turn(&shared, "escreve isso".into(), None, None).await.ok);
        let of = |lease: u64| -> Vec<Value> {
            let seen = seen.lock().unwrap();
            seen.iter().filter(|r| r["op"] == "dive_input" && r["lease_id"] == lease).flat_map(|r| r["ops"].as_array().cloned().unwrap()).collect()
        };
        let there = async {
            loop {
                let st = shared.lock().await;
                let lease = st.lease.as_ref().map(DiveLeaseClient::lease_id);
                let ready = match space {
                    Space::Down => lease.filter(|_| st.space_in.is_some()),
                    Space::OnItsWay => st.lent().filter(|id| of(*id).last().is_some_and(|op| op["keysym"] == "space" && op["pressed"] == true)),
                    Space::Up => lease.filter(|id| of(*id).last().is_some_and(|op| op["text"] == "b")),
                };
                if let Some(id) = ready {
                    return (st, id);
                }
                drop(st);
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let (mut st, id) = tokio::time::timeout(Duration::from_secs(20), there).await.unwrap_or_else(|_| panic!("{what}: {:?}", seen.lock().unwrap()));
        assert_eq!(st.space_in.is_some(), space == Space::Down, "{what}");
        let before = of(id).len();
        match how {
            How::Escaped => {
                let turn = st.comp_turn.as_ref().unwrap().number;
                on_aborted(&mut st, id, DiveAbortReason::DoubleEscape, Some(turn));
            }
            How::TurnedOff => st.go_dark(),
            How::Asks => {}
            How::Fails => slow(&sock, Duration::from_secs(1)),
            _ => st.cancel_turn_and_drop_lease(DivePhase::Idle, None),
        }
        drop(st);
        if how == How::Asks {
            assert!(start_prompt_turn(&shared, "outra coisa".into(), None, None).await.ok);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let after = of(id).split_off(before);
        let wanted = if space == Space::Up || how == How::Escaped { vec![] } else { vec![json!({ "type": "key_combo", "keys": ["Tab"] }), json!({ "type": "key_sym", "keysym": "space", "pressed": false })] };
        assert_eq!(after, wanted, "{what}");
        {
            // lume-comp takes nothing of a turn that is over.
            let seen = seen.lock().unwrap();
            let last = seen.iter().rposition(|r| r["op"] == "dive_input" && r["lease_id"] == id).unwrap();
            let turn = seen.iter().find(|r| r["took"] == id).map(|r| r["turn"].clone()).unwrap();
            let over = seen.iter().position(|r| r["op"] == "turn_over" && r["turn"] == turn);
            assert!(wanted.is_empty() || over.is_none_or(|over| over > last), "{what}: it was over before: {seen:?}");
        }
        let mut st = shared.lock().await;
        assert!(matches!(how, How::Asks | How::Fails) || st.space_in.is_none() && st.lease.is_none() && !st.turn_open, "{what}");
        st.cancel_turn_and_drop_lease(DivePhase::Idle, None);
    }
}

/// A box may keep the keyboard on its one button. So a stop has the page take it in between, and a page that does not answer holds up neither
/// the key nor, for long, the next request. With no space down no page is asked.
#[tokio::test]
async fn a_stop_with_the_space_down_has_the_page_take_the_keyboard() {
    use crate::scene::tests::TAKES;
    stands_in();
    for (name, is_down, answers) in [("answers", true, true), ("mute", true, false), ("up", false, true)] {
        let name = format!("turn-stop-page-{name}");
        let (sock, seen) = fake_comp(&name, "ok");
        let shared = acting(&sock);
        {
            let mut st = shared.lock().await;
            (st.wm_state.windows[0].id, st.wm_state.windows[0].app_id) = ("slow-space".into(), "chromium".into());
            st.wm_state.focused_window = Some("slow-space".into());
        }
        let ops = |seen: &std::sync::Mutex<Vec<Value>>| -> Vec<Value> { seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().cloned().unwrap()).collect() };
        let (asks, sent) = (std::rc::Rc::new(std::cell::Cell::new(0)), Arc::clone(&seen));
        let count = std::rc::Rc::clone(&asks);
        TAKES.set(Some(Box::new(move || {
            count.set(count.get() + 1);
            assert!(ops(&sent).last().is_some_and(|op| op["keys"] == json!(["Tab"])), "after the Tab, and with the space down");
            answers.then_some(true)
        })));
        let text = if is_down { "type \"a b c d e f g h i j k l m n o p\"\n" } else { "type \"a b\"\n" };
        let cli = writes(&name, &[&[text]], true).0;
        shared.lock().await.config.claude_bin = Some(cli.bin.clone());
        assert!(start_prompt_turn(&shared, "escreve isso".into(), None, None).await.ok);
        let ready = async {
            loop {
                let st = shared.lock().await;
                if st.lease.is_some() && if is_down { st.space_in.is_some() } else { ops(&seen).last().is_some_and(|op| op["text"] == "b") } {
                    return st;
                }
                drop(st);
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let mut st = tokio::time::timeout(Duration::from_secs(20), ready).await.unwrap_or_else(|_| panic!("{name}"));
        let before = seen.lock().unwrap().len();
        st.cancel_turn_and_drop_lease(DivePhase::Idle, None);
        drop(st);
        let began = Instant::now();
        // Whoever asks for the controls right away gets them once the space is up.
        assert!(start_prompt_turn(&shared, "outra coisa".into(), None, None).await.ok);
        has_the_controls(&shared).await;
        let took = began.elapsed();
        let after: Vec<String> = seen.lock().unwrap()[before..].iter().filter(|r| ["dive_input", "dive_acquire"].iter().any(|op| r["op"] == *op)).flat_map(|r| r["ops"].as_array().map_or_else(|| vec!["controls".into()], |ops| ops.iter().map(|op| op["keys"][0].as_str().or(op["keysym"].as_str()).unwrap_or("text").to_string()).collect())).collect();
        shared.lock().await.cancel_turn_and_drop_lease(DivePhase::Idle, None);
        TAKES.take();
        assert_eq!((after.iter().map(String::as_str).collect::<Vec<_>>(), asks.get()), if is_down { (vec!["Tab", "space", "controls"], 1) } else { (vec!["controls"], 0) }, "{name}");
        assert!(took < Duration::from_millis(400), "{name}: {took:?}");
    }
}

/// Whatever ended a request with a key down, and whoever let go of it: the next one clicks on a field and writes in it.
#[tokio::test]
async fn the_request_after_one_that_ended_with_a_key_down_writes() {
    use crate::scene::tests::campo;
    use crate::scene::{Element, Scene};
    stands_in();
    const TEXT: &str = "type \"a b c d e f g h i j k l m n o p\"\n";
    for (at, (text, how)) in [
        (TEXT, How::Stopped),
        (TEXT, How::Asks),
        (TEXT, How::Escaped),
        (TEXT, How::Lost),
        (TEXT, How::Locked),
        (TEXT, How::Fails),
        ("hold ctrl\n", How::Stopped),
        ("hold shift\n", How::Escaped),
    ]
    .into_iter()
    .enumerate()
    {
        let what = format!("{text:?}, {how:?}");
        let name = format!("turn-key-down-{at}");
        let (sock, seen) = fake_comp(&name, "ok");
        let shared = acting(&sock);
        let mut scene = {
            let mut st = shared.lock().await;
            st.wm_state.windows[0].id = "slow-space".into();
            st.wm_state.focused_window = Some("slow-space".into());
            Scene::empty(1, Some(&st.wm_state.windows[0]), "")
        };
        scene.elements = vec![Element { id: 1, role: "entry", ..campo() }];
        crate::actions::tests::describe_screen(Some(scene));
        let (first, second) = (writes(&name, &[&[text]], true).0, writes(&format!("{name}-next"), &[&["press #1\ntype \"oi\"\n"], &["done \"Escrevi.\"\n"]], false).0);
        shared.lock().await.config.claude_bin = Some(first.bin.clone());
        assert!(start_prompt_turn(&shared, "escreve isso".into(), None, None).await.ok);
        let is_down = async {
            loop {
                let st = shared.lock().await;
                if let Some(id) = st.lease.as_ref().map(DiveLeaseClient::lease_id).filter(|_| !st.presas.teclas.is_empty()) {
                    return (st, id);
                }
                drop(st);
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        };
        let (mut st, id) = tokio::time::timeout(Duration::from_secs(20), is_down).await.unwrap_or_else(|_| panic!("{what}: {:?}", seen.lock().unwrap()));
        st.config.claude_bin = Some(second.bin.clone());
        let turn = st.comp_turn.as_ref().unwrap().number;
        match how {
            How::Escaped => on_aborted(&mut st, id, DiveAbortReason::DoubleEscape, Some(turn)),
            How::Lost => on_aborted(&mut st, id, DiveAbortReason::Superseded, None),
            How::Locked => on_aborted(&mut st, id, DiveAbortReason::SessionLocked, Some(turn)),
            How::Fails => slow(&sock, Duration::from_secs(1)),
            How::Asks => {}
            _ => st.cancel_turn_and_drop_lease(DivePhase::Idle, None),
        }
        let mut events = st.events_tx.subscribe();
        drop(st);
        if how == How::Fails {
            assert!(!finished(&mut events).await.0, "{what}");
        } else if how != How::Asks {
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let before = seen.lock().unwrap().len();
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(start_prompt_turn(&shared, "escreve oi".into(), None, None).await.ok, "{what}");
        let end = finished(&mut events).await;
        let typed: String = seen.lock().unwrap()[before..].iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().cloned().unwrap()).filter_map(|op| op["text"].as_str().map(String::from)).collect();
        assert_eq!((end, typed.as_str()), ((true, "Escrevi.".to_string()), "oi"), "{what}");
    }
    crate::actions::tests::describe_screen(None);
}

/// The user stops it while the model still writes: what it writes then is of no request, and the next one has its own answer.
#[tokio::test]
async fn what_a_stopped_request_was_still_told_does_nothing_in_the_next_one() {
    use crate::direct::tests::{Does, does};
    stands_in();
    let (sock, seen) = fake_comp("turn-stop-answer", "ok");
    let shared = acting(&sock);
    let keys = || -> Vec<String> { seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").flat_map(|r| r["ops"].as_array().cloned().unwrap()).filter_map(|op| op["keys"][0].as_str().map(String::from)).collect() };
    let first = does("stop-answer", &[&[Does::Says("press a\n"), Does::Waits(300), Does::Says("press z\n"), Does::Ends]]).0;
    let next = does("stop-answer-next", &[&[Does::Says("press b\n"), Does::Waits(600), Does::Ends], &[Does::Says("done \"Fim.\"\n"), Does::Ends]]).0;
    shared.lock().await.config.claude_bin = Some(first.bin.clone());
    assert!(start_prompt_turn(&shared, "aperta a".into(), None, None).await.ok);
    let pressed = async {
        while keys().is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), pressed).await.expect("it presses the first one");
    let mut events = {
        let mut st = shared.lock().await;
        st.config.claude_bin = Some(next.bin.clone());
        st.cancel_turn_and_drop_lease(DivePhase::Idle, None);
        st.events_tx.subscribe()
    };
    assert!(start_prompt_turn(&shared, "aperta b".into(), None, None).await.ok);
    assert_eq!((finished(&mut events).await, keys()), ((true, "Fim.".to_string()), vec!["a".to_string(), "b".into()]));
}
