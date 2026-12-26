// SPDX-License-Identifier: GPL-3.0-or-later
//! Nothing goes out unless lume-comp heard Esc since the request was taken (`accept.rs`), whoever asked and however it goes out.

use super::*;
use crate::accept::{NOT_HEARD, REQUEST, TOO_LATE};

/// One that wants a turn for everything, as outside tests, and what its lume-comp was sent. That one listens for Esc only when
/// `name` begins with "turn-": see `fake_comp_showing`.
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

/// The tests may do without a turn, and nothing else has a say in it.
#[test]
fn nothing_goes_out_without_a_turn_outside_the_tests() {
    let code: String = include_str!("../../daemon.rs").split_whitespace().collect();
    let always = ["#[cfg(not(test))]pub(crate)fn", "needs_a_turn(&self)->bool{true}"].concat();
    let field = ["#[cfg(test)]pub(crate)", "needs_a_turn:bool,"].concat();
    assert!(code.contains(&always) && code.contains(&field));
}

/// The numbers of the turns that `op` was asked for with.
fn numbers(seen: &std::sync::Mutex<Vec<Value>>, op: &str) -> Vec<Value> {
    seen.lock().unwrap().iter().filter(|r| r["op"] == op).map(|r| r["turn"].clone()).collect()
}

fn a_scroll() -> ClientRequest {
    let steps = vec![json!({ "type": "scroll", "dy": 300, "x": 100, "y": 100 })];
    ClientRequest::McpSteps { steps, reason: None, coord_space: Some("global".into()) }
}

/// What nobody gave a moment to: a new way to act, the voice, and what the daemon would do by itself.
#[test]
fn what_nobody_can_say_since_when_esc_was_heard_of_does_not_go_out() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::what_nobody_can_say_since_when_esc_was_heard_of_does_not_go_out", what_nobody_can_say_since_when_esc_was_heard_of_does_not_go_out_now);
}

async fn what_nobody_can_say_since_when_esc_was_heard_of_does_not_go_out_now() {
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
    // lume-comp goes on listening after the request of somebody else, and that says nothing of these
    assert!(asks_as(&shared, Peer::Hud, &focus_on("1")).await.ok);
    assert!(shared.lock().await.ear.is_some() && carried_out(&seen).len() == 1);
    for action in [Action::Window(&focus, None), Action::Shortcut(&focus, None), Action::Open(None, None)] {
        assert_eq!(as_task(&shared, Brake::admit(&shared, &action)).await.err().as_deref(), Some(NOT_HEARD), "{action:?}");
    }
    let held = as_task(&shared, take_lease(&shared)).await;
    assert_eq!(held.err().map(|err| err.to_string()).as_deref(), Some(NOT_HEARD));
    // whoever may ask for the controls is told so before they have a turn, and gets nothing else with that
    let only_asks = as_task(&shared, Brake::rules(&shared, &Action::Lease)).await.unwrap();
    assert_eq!(only_asks.clear().await.err().as_deref(), Some(NOT_HEARD));
    assert_eq!(only_asks.window(focus.clone()).await.err().map(|err| err.to_string()).as_deref(), Some(NOT_HEARD));
    assert_eq!(carried_out(&seen).len(), 1);
}

/// To look does nothing, so nobody has to hear Esc for it, and no controls are taken.
#[test]
fn a_look_of_no_turn_asks_nobody_to_listen() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::a_look_of_no_turn_asks_nobody_to_listen", a_look_of_no_turn_asks_nobody_to_listen_now);
}

async fn a_look_of_no_turn_asks_nobody_to_listen_now() {
    let (shared, seen, _) = strict("turn-since-look").await;
    a_picture();
    let said = asks_as(&shared, Peer::Hud, &a_look()).await;
    assert!(said.ok, "{:?}", said.error);
    let said = as_task(&shared, run_voice_tool(&shared, "dive_look", &json!({}))).await.output;
    assert!(said.contains("needs a `question`"), "{said}");
    assert!(turns(&seen).is_empty() && acquired(&seen) == 0 && shared.lock().await.ear.is_none());
}

/// lume-comp turns down what comes with a turn that it stopped, however late the daemon hears of it: so the controls and the
/// windows are asked for with the number that it listens under, whoever asks and whatever for.
#[test]
fn whatever_goes_out_goes_out_by_the_turn_that_was_opened_for_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::whatever_goes_out_goes_out_by_the_turn_that_was_opened_for_it", whatever_goes_out_goes_out_by_the_turn_that_was_opened_for_it_now);
}

async fn whatever_goes_out_goes_out_by_the_turn_that_was_opened_for_it_now() {
    for (name, ask) in [("key", a_key()), ("mouse", a_scroll()), ("window", focus_on("1"))] {
        for model in [false, true] {
            let what = format!("{name}, {model}");
            let (shared, seen, _) = strict(&format!("turn-number-{name}-{model}")).await;
            let (peer, of) = if model {
                begins(&shared).await;
                let mut st = shared.lock().await;
                st.turn_guard.told = agreed();
                (Peer::Model, Some(st.turn_gen))
            } else {
                (Peer::Hud, None)
            };
            let asks = async || {
                let (client, server) = UnixStream::pair().unwrap();
                tokio::spawn(serve(server, Arc::clone(&shared), peer, of));
                let (read, mut write) = client.into_split();
                send_line(&mut write, &ask).await;
                serde_json::from_str::<DaemonReply>(&answer(&mut BufReader::new(read).lines()).await).unwrap()
            };
            let said = asks().await;
            assert!(said.ok, "{what}: {:?}", said.error);
            let went = carried_out(&seen).len();
            assert!(went > 0, "{what}");
            let opened = numbers(&seen, "dive_turn");
            assert_eq!(opened.len(), 1, "{what}: {opened:?}");
            let leases = numbers(&seen, "dive_acquire");
            assert!(!leases.is_empty() && leases.iter().all(|turn| *turn == opened[0]), "{what}: {leases:?}");
            assert!(numbers(&seen, "action").iter().all(|turn| *turn == opened[0]), "{what}");
            if name == "window" {
                // the user stops it there, and the daemon did not hear of it yet
                seen.lock().unwrap().push(json!({ "op": "esc_twice" }));
                assert!(!asks().await.ok, "{what}");
            }
        }
    }
}

/// It takes longer than lume-comp is asked to listen for, and it is one act all the same.
#[test]
fn a_long_scroll_goes_on_under_the_turn_it_began_with() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::a_long_scroll_goes_on_under_the_turn_it_began_with", a_long_scroll_goes_on_under_the_turn_it_began_with_now);
}

async fn a_long_scroll_goes_on_under_the_turn_it_began_with_now() {
    let (shared, seen, _) = strict("turn-since-scroll").await;
    shared.lock().await.hears_outside_for = Duration::from_millis(30);
    let (mut lines, mut write) = connect_as(&shared, Peer::Hud);
    send_line(&mut write, &slow_scroll()).await;
    until_sent(&seen, 5).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let so_far = inputs(&seen);
    until_sent(&seen, so_far + 3).await;
    assert_eq!((turns(&seen).len(), acquired(&seen)), (1, 1));
    assert!(shared.lock().await.ear.is_some(), "lume-comp listens all along");
    assert!(asks_as(&shared, Peer::Hud, &ClientRequest::Stop).await.ok);
    let said: DaemonReply = serde_json::from_str(&answer(&mut lines).await).unwrap();
    let stopped = inputs(&seen);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!said.ok && inputs(&seen) == stopped, "{:?}", said.error);
}

/// The answer to a question comes from another client, and the window that it was about is brought back for the request.
#[test]
fn a_window_comes_back_after_the_answer_by_the_turn_of_the_request() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::a_window_comes_back_after_the_answer_by_the_turn_of_the_request", a_window_comes_back_after_the_answer_by_the_turn_of_the_request_now);
}

async fn a_window_comes_back_after_the_answer_by_the_turn_of_the_request_now() {
    let (sock, seen) = fake_comp("turn-since-answer", "ok");
    let shared = acting(&sock);
    {
        let mut st = shared.lock().await;
        st.needs_a_turn = true;
        st.wm_state.windows.push(window("2", "firefox", (800, 0, 800, 600), false));
    }
    let mut hud = confirm::tests::cards(&*shared.lock().await);
    // What the daemon read a moment ago may put the other one back.
    let keeps = async |front: &str, times: usize| {
        for _ in 0..times {
            {
                let mut st = shared.lock().await;
                st.wm_state.focused_window = Some(front.into());
                st.wm_state.windows.iter_mut().for_each(|w| w.focused = w.id == front);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let user = async {
        let (_, answer) = hud.recv().await.unwrap();
        keeps("2", 60).await;
        answer.send(true).unwrap();
        while carried_out(&seen).is_empty() {
            keeps("2", 1).await;
        }
        keeps("1", 2000).await;
    };
    let request = asked(Accepted::now(), shared.lock().await.stops, Beside::default());
    let work = REQUEST.scope(
        request,
        confirm::until_done(&shared, |yes: Option<Yes>| async move {
            Ok::<_, String>(if yes.is_some() { Try::Done(()) } else { Try::Asks(confirm::tests::delete_album()) })
        }),
    );
    let done = tokio::select! {
        done = work => done,
        () = user => panic!("it never ends"),
    };
    assert_eq!(done, Ok(()));
    let (opened, went) = (turns(&seen), carried_out(&seen));
    assert_eq!((opened.len(), went.len()), (1, 1), "{went:?}");
    assert_eq!((&went[0]["action"]["type"], &went[0]["turn"]), (&json!("focus_window"), &json!(opened[0].0)));
}

/// A request that is of no turn, of the window or of a program outside once those may act: it has one of its own, as of when
/// it was taken.
#[test]
fn a_request_of_no_turn_is_listened_for_since_it_was_taken() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::a_request_of_no_turn_is_listened_for_since_it_was_taken", a_request_of_no_turn_is_listened_for_since_it_was_taken_now);
}

async fn a_request_of_no_turn_is_listened_for_since_it_was_taken_now() {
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
#[test]
fn the_moment_the_user_asked_counts_when_it_is_the_older_one() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::the_moment_the_user_asked_counts_when_it_is_the_older_one", the_moment_the_user_asked_counts_when_it_is_the_older_one_now);
}

async fn the_moment_the_user_asked_counts_when_it_is_the_older_one_now() {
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
#[test]
fn a_request_that_stands_in_line_behind_another_is_stopped_with_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::a_request_that_stands_in_line_behind_another_is_stopped_with_it", a_request_that_stands_in_line_behind_another_is_stopped_with_it_now);
}

async fn a_request_that_stands_in_line_behind_another_is_stopped_with_it_now() {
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

/// The same behind a prompt, which waits for the Dive to wake up, and lume-comp heard Esc meanwhile.
#[test]
fn a_request_that_stands_in_line_behind_a_prompt_is_stopped_with_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::a_request_that_stands_in_line_behind_a_prompt_is_stopped_with_it", a_request_that_stands_in_line_behind_a_prompt_is_stopped_with_it_now);
}

async fn a_request_that_stands_in_line_behind_a_prompt_is_stopped_with_it_now() {
    let (shared, seen, sock) = strict("turn-since-behind").await;
    shared.lock().await.awake.send_replace(false);
    let (mut lines, mut write) = connect_as(&shared, Peer::Hud);
    send_line(&mut write, &a_prompt("rola pra baixo")).await;
    send_line(&mut write, &focus_on("1")).await;
    waits_to_wake(&shared).await;
    tokio::time::sleep(Duration::from_millis(60)).await;
    ESCAPES.lock().unwrap().push((sock, Accepted::now().ms(), ESCAPED_SINCE));
    tokio::time::sleep(Duration::from_millis(5)).await;
    shared.lock().await.awake.send_replace(true);
    let _ = answer(&mut lines).await;
    let said: DaemonReply = serde_json::from_str(&answer(&mut lines).await).unwrap();
    assert!(!said.ok && carried_out(&seen).is_empty(), "{:?}", said.error);
    assert!(asks_as(&shared, Peer::Hud, &focus_on("1")).await.ok, "what is asked after it goes on");
}

/// However many stand there: what is not kept is not carried out later either, and each has its answer.
#[test]
fn no_request_is_too_far_behind_to_be_stopped() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::no_request_is_too_far_behind_to_be_stopped", no_request_is_too_far_behind_to_be_stopped_now);
}

async fn no_request_is_too_far_behind_to_be_stopped_now() {
    let (shared, seen, _) = strict("turn-since-crowd").await;
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let held = gate.lock().await;
    let (mut lines, mut write) = connect_as(&shared, Peer::Hud);
    for _ in 0..AHEAD + 4 {
        send_line(&mut write, &focus_on("1")).await;
    }
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(asks_as(&shared, Peer::Hud, &ClientRequest::Stop).await.ok);
    drop(held);
    for which in 0..AHEAD + 4 {
        let said: DaemonReply = serde_json::from_str(&answer(&mut lines).await).unwrap();
        // the first is the one that is carried out
        assert_eq!(said.error.as_deref(), Some(if which <= AHEAD { STOPPED } else { TOO_MANY }), "{which}");
    }
    assert!(carried_out(&seen).is_empty());
    // what is asked for in the same moment as the stop would be stopped too
    tokio::time::sleep(Duration::from_millis(5)).await;
    assert!(asks_as(&shared, Peer::Hud, &focus_on("1")).await.ok);
}

/// The turn began while the Dive only looked, so lume-comp was not told of it, and then the user let the Dive act.
#[test]
fn a_turn_that_may_act_only_later_is_listened_for_since_it_was_asked_for() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::a_turn_that_may_act_only_later_is_listened_for_since_it_was_asked_for", a_turn_that_may_act_only_later_is_listened_for_since_it_was_asked_for_now);
}

async fn a_turn_that_may_act_only_later_is_listened_for_since_it_was_asked_for_now() {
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
#[test]
fn an_app_does_not_open_once_lume_comp_stopped_the_turn() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::an_app_does_not_open_once_lume_comp_stopped_the_turn", an_app_does_not_open_once_lume_comp_stopped_the_turn_now);
}

async fn an_app_does_not_open_once_lume_comp_stopped_the_turn_now() {
    let (shared, seen, _) = strict("turn-since-open").await;
    begins(&shared).await;
    let epoch = shared.lock().await.turn_gen;
    let admitted = in_task(epoch, Brake::admit(&shared, &Action::Open(None, None))).await.unwrap();
    assert!(admitted.clear().await.is_ok(), "while the turn goes on");
    seen.lock().unwrap().push(json!({ "op": "esc_twice" }));
    assert_eq!(admitted.clear().await.err().as_deref(), Some(STOPPED));
    let checked: Vec<Value> = seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_turn_check").map(|r| r["turn"].clone()).collect();
    assert_eq!(checked, vec![json!(admitted.turn); 2]);
}

/// Between the answer of lume-comp and the act somebody else had the state for too long: the user may have pressed Esc since.
#[test]
fn an_old_answer_of_lume_comp_lets_nothing_out() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::an_old_answer_of_lume_comp_lets_nothing_out", an_old_answer_of_lume_comp_lets_nothing_out_now);
}

async fn an_old_answer_of_lume_comp_lets_nothing_out_now() {
    let (shared, _, _) = strict("turn-since-late").await;
    begins(&shared).await;
    let epoch = shared.lock().await.turn_gen;
    let admitted = in_task(epoch, Brake::admit(&shared, &Action::Open(None, None))).await.unwrap();
    let (fresh, late, later) = (admitted.clear().await.unwrap(), admitted.clear().await.unwrap(), admitted.clear().await.unwrap());
    assert_eq!(fresh.touch(async { 7 }).await, Ok(7));
    tokio::time::sleep(crate::brake::CLEAR_FOR + Duration::from_millis(20)).await;
    let touched = AtomicBool::new(false);
    let said = late.touch(async { touched.store(true, Ordering::Release) }).await;
    assert_eq!((said, touched.load(Ordering::Acquire)), (Err(TOO_LATE.to_string()), false));
    // it is not there, and to start it would say so
    let mut nothing = to_nowhere();
    assert!(later.is_late());
    assert_eq!(later.start(&mut nothing).err().as_deref(), Some(TOO_LATE));
}

/// It is asked once more, for whoever waits for an app has nothing to do with who had the state.
#[test]
fn an_app_opens_by_a_second_answer_when_the_first_one_is_old() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::an_app_opens_by_a_second_answer_when_the_first_one_is_old", an_app_opens_by_a_second_answer_when_the_first_one_is_old_now);
}

async fn an_app_opens_by_a_second_answer_when_the_first_one_is_old_now() {
    let (shared, seen, _) = strict("turn-since-again").await;
    begins(&shared).await;
    let epoch = shared.lock().await.turn_gen;
    let asked = || numbers(&seen, "dive_turn_check").len();
    let holds = async {
        // it is logged before the answer goes out
        while asked() == 0 {
            tokio::task::yield_now().await;
        }
        let _state = shared.lock().await;
        tokio::time::sleep(crate::brake::CLEAR_FOR + Duration::from_millis(50)).await;
    };
    // `holds` is always looked at first, so it has the state before the first answer is read
    let program = own_true("again");
    let opens = Box::pin(launch(&shared, epoch, (&program, None), &[], (None, None), || Ok(())));
    let both = futures_util::future::join(holds, opens);
    let ((), opened) = tokio::time::timeout(Duration::from_secs(5), both).await.expect("lume-comp is asked, and it opens");
    assert_eq!((opened, asked()), (Ok(()), 2));
}

/// The first of two requests was stopped while both waited for the Dive to wake up, and it comes second.
#[test]
fn a_stopped_request_takes_the_place_of_nobody() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::a_stopped_request_takes_the_place_of_nobody", a_stopped_request_takes_the_place_of_nobody_now);
}

async fn a_stopped_request_takes_the_place_of_nobody_now() {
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
#[test]
fn a_stop_for_one_turn_leaves_the_next_one_alone() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::a_stop_for_one_turn_leaves_the_next_one_alone", a_stop_for_one_turn_leaves_the_next_one_alone_now);
}

async fn a_stop_for_one_turn_leaves_the_next_one_alone_now() {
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
    // told once more when that one is over already, it is of nothing: what comes next goes on
    let over = async {
        while shared.lock().await.turn_open {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(20), over).await.expect("the turn ends");
    let before = shared.lock().await.stops;
    let line = Beside { asked_ms: None, of_turn: Some(turn) }.line(&ClientRequest::Stop).unwrap() + "\n";
    let (mut lines, mut write) = connect_as(&shared, Peer::Hud);
    write.write_all(line.as_bytes()).await.unwrap();
    assert!(serde_json::from_str::<DaemonReply>(&answer(&mut lines).await).unwrap().ok);
    assert_eq!(shared.lock().await.stops, before);
}

/// R-G4, A3: whichever way the user stops, a question about a name is not answered by what is said after it.
#[test]
fn a_stop_takes_back_the_question_about_a_name() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::a_stop_takes_back_the_question_about_a_name", a_stop_takes_back_the_question_about_a_name_now);
}

async fn a_stop_takes_back_the_question_about_a_name_now() {
    let (shared, _, _) = strict("stop-and-name").await;
    let turn = shared.lock().await.turns;
    for (how, of_turn, forgets) in [("escape", 0, true), ("off", 0, true), ("cancel", 0, true), ("button", turn, true), ("button", turn + 1, false)] {
        {
            let mut st = shared.lock().await;
            st.name_asked.ask(Instant::now());
            match how {
                "escape" => st.user_stopped(DiveAbortReason::DoubleEscape),
                "off" => st.go_dark(),
                "cancel" => st.cancel_turn_and_drop_lease(DivePhase::Idle, None),
                _ => {}
            }
        }
        if how == "button" {
            // the turn is over, and its question is still on the screen
            let (mut lines, mut write) = connect_as(&shared, Peer::Hud);
            let line = Beside { asked_ms: None, of_turn: Some(of_turn) }.line(&ClientRequest::Stop).unwrap() + "\n";
            write.write_all(line.as_bytes()).await.unwrap();
            assert!(serde_json::from_str::<DaemonReply>(&answer(&mut lines).await).unwrap().ok);
        }
        assert_eq!(shared.lock().await.name_asked.take(Instant::now()).is_none(), forgets, "{how} {of_turn}");
    }
}

/// The request is over once it asks "Qual abro?", and lume-comp tells of Esc only for a turn: it goes on listening for as long as the
/// question stands, and the next request is not touched.
#[test]
fn esc_twice_is_heard_while_a_question_about_a_name_stands() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::esc_twice_is_heard_while_a_question_about_a_name_stands", esc_twice_is_heard_while_a_question_about_a_name_stands_now);
}

async fn esc_twice_is_heard_while_a_question_about_a_name_stands_now() {
    let home = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("lume-dived-esc-name-{}", std::process::id()));
    for folder in ["a", "b"] {
        fs::create_dir_all(home.join("Documents").join(folder)).unwrap();
        fs::write(home.join("Documents").join(folder).join("ata.pdf"), "%PDF").unwrap();
    }
    HOME.set(Some(home.clone()));
    let (shared, _, _) = strict("turn-esc-and-name").await;
    let mut events = shared.lock().await.events_tx.subscribe();
    let mut ends = async |prompt: &str| {
        let taken = asked(Accepted::now(), shared.lock().await.stops, Beside::default());
        assert!(REQUEST.scope(Arc::clone(&taken), start_prompt_turn(&shared, prompt.into(), None, None)).await.ok);
        (taken.turn().unwrap(), finished(&mut events).await.1)
    };
    // The search has 300 ms, and the machine of the tests may be busy.
    let mut said = (0, String::new());
    for _ in 0..20 {
        said = ends("abre ata.pdf").await;
        if said.1.contains("Qual abro?") {
            break;
        }
    }
    assert!(said.1.contains("Qual abro?"), "{said:?}");
    let heard = async || shared.lock().await.ear.as_ref().map(|ear| ear.turn.number);
    assert_eq!((heard().await, shared.lock().await.turn_open), (Some(said.0), false), "somebody listens");
    on_aborted(&mut *shared.lock().await, 0, DiveAbortReason::DoubleEscape, Some(said.0));
    assert!(shared.lock().await.name_asked.take(Instant::now()).is_none());
    assert_eq!(heard().await, None);
    // and without a question nobody does
    assert!(ends("abre nada.pdf").await.1.contains("nada.pdf"));
    assert_eq!(heard().await, None);
    HOME.set(None);
    let _ = fs::remove_dir_all(home);
}

/// lume-comp may tell of Esc for the turn that ended with a question when the next request has begun. That one goes on.
#[test]
fn esc_twice_on_a_question_does_not_stop_the_request_after_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::esc_twice_on_a_question_does_not_stop_the_request_after_it", esc_twice_on_a_question_does_not_stop_the_request_after_it_now);
}

async fn esc_twice_on_a_question_does_not_stop_the_request_after_it_now() {
    let (shared, _, _) = strict("turn-esc-late-name").await;
    let old = begins(&shared).await;
    {
        let mut st = shared.lock().await;
        st.name_asked.ask(Instant::now());
        end_turn(&mut st, old, false, "Qual abro?");
        assert_eq!(st.ear.as_ref().map(|ear| ear.turn.number), Some(old), "it is listened for");
    }
    let new = begins(&shared).await;
    let mut st = shared.lock().await;
    let (stops, epoch) = (st.stops, st.turn_gen);
    assert_eq!((new > old, st.comp_turn.as_ref().map(|turn| turn.number)), (true, Some(new)));
    on_aborted(&mut st, 0, DiveAbortReason::DoubleEscape, Some(old));
    assert!(st.turn_open && st.active_cancel.is_some() && st.stopped_by.is_none() && st.may_act(epoch));
    assert_eq!((st.stops, st.turns, st.comp_turn.as_ref().map(|turn| turn.number)), (stops, new, Some(new)), "lume-comp still listens for it");
    // and its own stops it
    on_aborted(&mut st, 0, DiveAbortReason::DoubleEscape, Some(new));
    assert!(st.active_cancel.is_none() && st.stops > stops && !st.may_act(epoch));
}

/// The daemon reads the stop before the prompt that it is for. A shortcut would be over by the time anybody could stop it again.
#[test]
fn a_stop_that_is_read_first_holds_the_prompt_that_it_is_for() {
    crate::daemon::tests::stack::stays_within("daemon::tests::since_accepted::a_stop_that_is_read_first_holds_the_prompt_that_it_is_for", a_stop_that_is_read_first_holds_the_prompt_that_it_is_for_now);
}

async fn a_stop_that_is_read_first_holds_the_prompt_that_it_is_for_now() {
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
