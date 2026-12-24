// SPDX-License-Identifier: GPL-3.0-or-later
//! Nothing goes out unless lume-comp heard Esc since the request was taken (`accept.rs`), whoever asked and however it goes out.

use super::*;
use crate::accept::{NOT_HEARD, REQUEST};

/// One that wants a turn for everything, as outside tests, and what its lume-comp was sent.
async fn strict(name: &str) -> (Arc<Mutex<SharedState>>, Arc<std::sync::Mutex<Vec<Value>>>, PathBuf) {
    let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(alone("1", "firefox", PLACE))]);
    let shared = acting(&sock);
    {
        let mut st = shared.lock().await;
        st.needs_a_turn = true;
        st.config.claude_bin = Some(FakeCli::mute(name).bin);
    }
    (shared, seen, sock)
}

fn turns(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<(u64, u64)> {
    let all = seen.lock().unwrap();
    all.iter().filter(|r| r["op"] == "dive_turn").map(|r| (r["turn"].as_u64().unwrap(), r["since_ms"].as_u64().expect("since when"))).collect()
}

fn asked(at: Accepted, stops: u64, beside: Beside) -> Arc<Asked> {
    Arc::new(Asked::new(at, stops, beside))
}

/// Starts a request whose model never answers, taken now, and gives its turn.
async fn begins(shared: &Arc<Mutex<SharedState>>) -> u64 {
    let taken = asked(Accepted::now(), shared.lock().await.stops, Beside::default());
    assert!(REQUEST.scope(Arc::clone(&taken), start_prompt_turn(shared, "compara os dois projetos".into(), None, None)).await.ok);
    assert!(shared.lock().await.active_cancel.is_some(), "it goes on");
    taken.turn().expect("it began")
}

#[test]
fn nothing_goes_out_without_a_turn_outside_the_tests() {
    assert!(NEEDS_A_TURN);
}

/// What nobody gave a moment to: a new way to act, the voice, and what the daemon would do by itself.
#[tokio::test]
async fn what_nobody_can_say_since_when_esc_was_heard_of_does_not_go_out() {
    let (shared, seen, _) = strict("turn-since-none").await;
    let focus = lume_wm::WmAction::FocusWindow { id: "1".into() };
    for action in [Action::Window(&focus, None), Action::Shortcut(&focus, None), Action::Open(None, None)] {
        assert_eq!(as_task(&shared, Brake::admit(&shared, &action)).await.err().as_deref(), Some(NOT_HEARD), "{action:?}");
    }
    let held = as_task(&shared, take_lease(&shared)).await;
    assert_eq!(held.err().map(|err| err.to_string()).as_deref(), Some(NOT_HEARD));
    // the voice has no such moment yet: with VOICE_READY on it would do nothing, until it says when the user began to speak
    shared.lock().await.voice_ready = true;
    for (tool, with) in [("dive_open", json!({ "app": "firefox" })), ("dive_act", json!({ "ops": [{ "type": "key_combo", "keys": ["Down"] }] }))] {
        let said = as_task(&shared, run_voice_tool(&shared, tool, &with)).await.output;
        assert!(said.contains(NOT_HEARD), "{tool}: {said}");
    }
    assert!(turns(&seen).is_empty() && carried_out(&seen).is_empty(), "{:?}", seen.lock().unwrap());
    assert!(!in_plain_words(NOT_HEARD).contains("refused"));
}

/// A request that is of no turn, of the window or of a program outside once those may act: it has one of its own, as of when
/// it was taken.
#[tokio::test]
async fn a_request_of_no_turn_is_listened_for_since_it_was_taken() {
    for (name, peer) in [("hud", Peer::Hud), ("outside", Peer::Other)] {
        for escaped in [false, true] {
            let (shared, seen, sock) = strict(&format!("turn-since-{name}-{escaped}")).await;
            shared.lock().await.outside_may_act = peer == Peer::Other;
            // it stands in line for the controls, and Esc comes meanwhile
            let gate = { Arc::clone(&shared.lock().await.lease_gate) };
            let held = gate.lock().await;
            let (mut lines, mut write) = connect_as(&shared, peer);
            let before = Accepted::now();
            send_line(&mut write, &focus_on("1")).await;
            tokio::time::sleep(Duration::from_millis(60)).await;
            if escaped {
                ESCAPES.lock().unwrap().push((sock, Accepted::now().ms(), ESCAPED_SINCE));
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
            let after = Accepted::now();
            drop(held);
            let said: DaemonReply = serde_json::from_str(&answer(&mut lines).await).unwrap();
            assert_eq!((said.ok, carried_out(&seen).len()), (!escaped, usize::from(!escaped)), "{name}, {escaped}: {:?}", said.error);
            let turns = turns(&seen);
            assert!(matches!(turns[..], [(number, since)] if number > EARS && since >= before.ms() && since < after.ms()), "{name}: {turns:?}");
            if !escaped {
                assert_eq!(carried_out(&seen)[0]["turn"], turns[0].0, "{name}: it goes out for that turn");
            }
        }
    }
}

/// The window says when the user asked, and the request may have waited in the socket since.
#[tokio::test]
async fn the_moment_the_user_asked_counts_when_it_is_the_older_one() {
    let (shared, seen, sock) = strict("turn-since-asked").await;
    let now = Accepted::now().ms();
    let said = async |asked_ms: Option<u64>| {
        let mut events = shared.lock().await.events_tx.subscribe();
        let (mut lines, mut write) = connect_as(&shared, Peer::Hud);
        let line = Beside { asked_ms, of_turn: None }.line(&a_prompt("rola pra baixo")).unwrap() + "\n";
        write.write_all(line.as_bytes()).await.unwrap();
        let reply: DaemonReply = serde_json::from_str(&answer(&mut lines).await).unwrap();
        (finished(&mut events).await.0, reply.turn)
    };
    assert_eq!(said(Some(now - 4000)).await, (true, Some(1)));
    assert_eq!(said(None).await, (true, Some(2)));
    assert_eq!(said(Some(u64::MAX)).await, (true, Some(3)), "a moment that is still to come changes nothing");
    let since: Vec<u64> = turns(&seen).iter().map(|turn| turn.1).collect();
    assert!(since[0] == now - 4000 && since[1..].iter().all(|ms| (now..=Accepted::now().ms()).contains(ms)), "{now}: {since:?}");
    // Esc came before the daemon read it, and after the user asked
    ESCAPES.lock().unwrap().push((sock, now - 1000, ESCAPED_SINCE));
    let before = inputs(&seen);
    assert!(!said(Some(now - 4000)).await.0);
    assert_eq!(inputs(&seen), before);
    assert!(said(None).await.0, "what is asked after it goes on");
}

/// The next request of a client may be there already while the first is carried out.
#[tokio::test]
async fn a_request_that_stands_in_line_behind_another_is_stopped_with_it() {
    let (shared, seen, _) = strict("turn-since-line").await;
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let held = gate.lock().await;
    let (mut lines, mut write) = connect_as(&shared, Peer::Hud);
    send_line(&mut write, &focus_on("1")).await;
    send_line(&mut write, &focus_on("1")).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(asks_as(&shared, Peer::Hud, &ClientRequest::Stop).await.ok);
    drop(held);
    for which in ["first", "second"] {
        let said: DaemonReply = serde_json::from_str(&answer(&mut lines).await).unwrap();
        assert_eq!(said.error.as_deref(), Some(STOPPED), "{which}");
    }
    assert!(carried_out(&seen).is_empty());
}

/// The turn began while the Dive only looked, so lume-comp was not told of it, and then the user let the Dive act.
#[tokio::test]
async fn a_turn_that_may_act_only_later_is_listened_for_since_it_was_asked_for() {
    for escaped in [false, true] {
        let (shared, seen, sock) = strict(&format!("turn-since-guide-{escaped}")).await;
        shared.lock().await.status.mode = DiveMode::Guide;
        begins(&shared).await;
        assert!(turns(&seen).is_empty(), "what only looks needs nobody to hear Esc");
        let (epoch, since) = {
            let mut st = shared.lock().await;
            st.allow(DiveMode::Act, true);
            (st.turn_gen, st.accepted.expect("when it was taken").ms())
        };
        if escaped {
            ESCAPES.lock().unwrap().push((sock, Accepted::now().ms(), ESCAPED_SINCE));
        }
        let focus = lume_wm::WmAction::FocusWindow { id: "1".into() };
        let said = in_task(epoch, window_action(&shared, epoch, &focus, false)).await;
        assert_eq!(turns(&seen).iter().map(|turn| turn.1).collect::<Vec<_>>(), [since], "as of when it was asked for");
        assert_eq!((said.is_ok(), carried_out(&seen).len()), (!escaped, usize::from(!escaped)), "{said:?}");
        assert_eq!(shared.lock().await.active_cancel.is_none(), escaped, "the request ends with Esc");
    }
}

/// lume-comp stopped the turn, and the daemon did not hear of it yet.
#[tokio::test]
async fn an_app_does_not_open_once_lume_comp_stopped_the_turn() {
    let (shared, seen, _) = strict("turn-since-open").await;
    begins(&shared).await;
    let epoch = shared.lock().await.turn_gen;
    let admitted = in_task(epoch, Brake::admit(&shared, &Action::Open(None, None))).await.unwrap();
    assert!(admitted.clear().await.is_ok(), "while the turn goes on");
    seen.lock().unwrap().push(json!({ "op": "esc_twice" }));
    assert_eq!(admitted.clear().await.err().as_deref(), Some(STOPPED));
    let checked: Vec<Value> = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_turn_check").map(|r| r["turn"].clone()).collect();
    assert_eq!(checked, [json!(admitted.turn); 2]);
}

/// The first of two requests was stopped while both waited for the Dive to wake up, and it comes second.
#[tokio::test]
async fn a_stopped_request_takes_the_place_of_nobody() {
    let (shared, seen, _) = strict("turn-since-overtaken").await;
    let (at, stops) = (Accepted::now(), shared.lock().await.stops);
    assert!(dispatch_request(ClientRequest::Stop, &shared).await.ok);
    assert_ne!(shared.lock().await.stops, stops);
    // what is asked for in the same moment as the stop would be stopped too
    tokio::time::sleep(Duration::from_millis(5)).await;
    let first = begins(&shared).await;
    let mut events = shared.lock().await.events_tx.subscribe();
    let late = asked(at, stops, Beside::default());
    let said = REQUEST.scope(Arc::clone(&late), start_prompt_turn(&shared, "rola pra baixo".into(), None, None)).await;
    assert!(said.ok && late.turn().is_none(), "{:?}", said.error);
    {
        let st = shared.lock().await;
        assert!(st.turns == first && st.turn_open && st.active_cancel.is_some() && st.comp_turn.is_some(), "the other one goes on");
    }
    assert_eq!(inputs(&seen), 0);
    while let Ok(event) = events.try_recv() {
        assert!(!matches!(event, DaemonEvent::TurnFinished { .. }), "nor is it said to have ended");
    }
}

/// The window repeats a stop for the turn that it was meant for, and another one may have begun since.
#[tokio::test]
async fn a_stop_for_one_turn_leaves_the_next_one_alone() {
    let (shared, _, _) = strict("turn-since-of").await;
    let turn = begins(&shared).await;
    for (of_turn, goes_on) in [(turn - 1, true), (turn, false)] {
        let (mut lines, mut write) = connect_as(&shared, Peer::Hud);
        let line = Beside { asked_ms: None, of_turn: Some(of_turn) }.line(&ClientRequest::Stop).unwrap() + "\n";
        write.write_all(line.as_bytes()).await.unwrap();
        let said: DaemonReply = serde_json::from_str(&answer(&mut lines).await).unwrap();
        assert!(said.ok);
        assert_eq!(shared.lock().await.active_cancel.is_some(), goes_on, "{of_turn}");
    }
}

/// The daemon reads the stop before the prompt that it is for. A shortcut would be over by the time anybody could stop it again.
#[tokio::test]
async fn a_stop_that_is_read_first_holds_the_prompt_that_it_is_for() {
    let (shared, seen, _) = strict("turn-since-stop-first").await;
    let ask = async |beside: Beside, req: ClientRequest| {
        let (mut lines, mut write) = connect_as(&shared, Peer::Hud);
        write.write_all((beside.line(&req).unwrap() + "\n").as_bytes()).await.unwrap();
        serde_json::from_str::<DaemonReply>(&answer(&mut lines).await).unwrap()
    };
    let when = |ms| Beside { asked_ms: Some(ms), of_turn: None };
    let scrolls = || a_prompt("rola pra baixo");
    // This one is there already, and is gone to. One that is not would start, which no test does: there only the hold is seen.
    let opens = || a_prompt("abre o firefox");
    let pressed = Accepted::now().ms() - 100;
    assert!(ask(when(pressed), ClientRequest::Stop).await.ok);
    // the last one in the very same moment
    for (name, prompt, ms) in [("scroll", scrolls(), pressed - 50), ("open", opens(), pressed - 50), ("launch", a_prompt("abre a calculadora"), pressed - 50), ("tie", scrolls(), pressed)] {
        let mut events = shared.lock().await.events_tx.subscribe();
        let said = ask(when(ms), prompt).await;
        assert!(said.ok && said.turn.is_none(), "{name}: {:?}", said.error);
        assert!(!finished(&mut events).await.0, "{name}: the window says that it did not go on");
    }
    assert_eq!(ask(when(pressed - 50), focus_on("1")).await.error.as_deref(), Some(STOPPED));
    assert!(carried_out(&seen).is_empty() && turns(&seen).is_empty(), "{:?}", seen.lock().unwrap());
    // one that comes late and was pressed earlier takes nothing back, and one that is repeated for a turn says nothing of the next
    assert!(ask(when(pressed - 80), ClientRequest::Stop).await.ok);
    let turn = shared.lock().await.turns;
    assert!(ask(Beside { asked_ms: None, of_turn: Some(turn) }, ClientRequest::Stop).await.ok);
    assert_eq!(shared.lock().await.stop_pressed.map(Accepted::ms), Some(pressed));
    // what the user asks for after it goes on
    for (name, prompt) in [("scroll", scrolls()), ("open", opens())] {
        let before = carried_out(&seen).len();
        let mut events = shared.lock().await.events_tx.subscribe();
        assert!(ask(when(pressed + 1), prompt).await.turn.is_some(), "{name}");
        let (ok, summary) = finished(&mut events).await;
        assert!(ok && carried_out(&seen).len() > before, "{name}: {summary}");
    }
}
