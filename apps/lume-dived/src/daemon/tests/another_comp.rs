// SPDX-License-Identifier: GPL-3.0-or-later
//! A lume-comp that cannot do what the Dive needs: it does not turn on there, and it turns off when one takes the
//! place of the one it was turned on with. And a click that lume-comp turns down because the pointer is elsewhere.

use super::*;
use crate::actions::{Actor, POINTER_ELSEWHERE, POINTER_LEFT, Report};
use crate::actions::tests::describe_screen;
use crate::scene::tests::element;
use crate::scene::{Element, Scene};

const ON_NOW: &str = r#"{"enabled": true, "enabled_for": VERSION, "default_mode": "act"}"#;

fn on_now() -> String {
    ON_NOW.replace("VERSION", &SAFETY_VERSION.to_string())
}

fn asked_what_it_can(seen: &std::sync::Mutex<Vec<Value>>) -> usize {
    seen.lock().unwrap().iter().filter(|r| r["op"] == "can_act").count()
}

/// Until `is` says so, for 5 s at most.
async fn in_time(shared: &Arc<Mutex<SharedState>>, is: impl Fn(&SharedState) -> bool) -> bool {
    for _ in 0..500 {
        if is(&*shared.lock().await) {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

#[test]
fn the_click_turns_it_on_only_where_lume_comp_can_do_all_that_it_needs() {
    crate::daemon::tests::stack::stays_within("daemon::tests::another_comp::the_click_turns_it_on_only_where_lume_comp_can_do_all_that_it_needs", the_click_turns_it_on_only_where_lume_comp_can_do_all_that_it_needs_now);
}

async fn the_click_turns_it_on_only_where_lume_comp_can_do_all_that_it_needs_now() {
    for (kind, said) in [
        ("comp25", Some(NEEDS_UPDATE)),
        ("comp26", Some(NEEDS_UPDATE)),
        ("invalid request: unknown variant `dive_acquire`", Some(NEEDS_UPDATE)),
        ("refused: session locked", Some(NOT_ASKED)),
        ("refused: not the installed lume-dived", Some(REPLACED)),
        ("ok", None),
    ] {
        for mode in ["act", "guide"] {
            let name = format!("needs-{}-{mode}", kind.len());
            let (shared, file) = started_with(&name, &json!({ "enabled": false, "default_mode": mode }).to_string());
            let (sock, seen) = fake_comp(&name, kind);
            shared.lock().await.comp = LumeCompBackend::with_socket(&sock);
            let reply = dispatch_request(ClientRequest::SetControl { on: true }, &shared).await;
            assert_eq!(reply.error.as_deref(), said, "{kind} {mode}");
            let st = shared.lock().await;
            assert_eq!((st.config.enabled, st.switch.is_on()), (said.is_none(), said.is_none()), "{kind} {mode}");
            assert_eq!(st.status.off_notice.as_deref(), said, "and the window says why");
            assert_eq!(saved(&file)["enabled"], said.is_none(), "{kind} {mode}");
            assert_eq!(asked_what_it_can(&seen), 1, "{kind} {mode}");
            assert_eq!(asked_to_act(&seen), Vec::<Value>::new(), "nothing is taken for that");
        }
    }
    // nobody there to ask
    let (shared, file) = started_with("needs-nobody", "{}");
    shared.lock().await.comp = LumeCompBackend::with_socket("/dev/null/nobody");
    assert_eq!(dispatch_request(ClientRequest::SetControl { on: true }, &shared).await.error.as_deref(), Some(NOT_ASKED));
    assert!(!shared.lock().await.config.enabled && saved(&file).get("enabled_for").is_none());
    for words in [NEEDS_UPDATE, NOT_ASKED, REPLACED] {
        assert!(!words.contains('_') && !words.contains("lume-comp"), "{words}");
    }
    assert!(NEEDS_UPDATE.contains("Update LumeOS") && NEEDS_UPDATE.contains("Turn on"));
}

#[test]
fn the_last_click_counts_when_lume_comp_takes_its_time() {
    crate::daemon::tests::stack::stays_within("daemon::tests::another_comp::the_last_click_counts_when_lume_comp_takes_its_time", the_last_click_counts_when_lume_comp_takes_its_time_now);
}

async fn the_last_click_counts_when_lume_comp_takes_its_time_now() {
    let (shared, file) = started_with("last-click", "{}");
    let socket = file.with_file_name("slow.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    shared.lock().await.comp = LumeCompBackend::with_socket(&socket);
    let on = tokio::spawn({
        let shared = Arc::clone(&shared);
        async move { dispatch_request(ClientRequest::SetControl { on: true }, &shared).await }
    });
    // it is asked, and the user turns the Dive off before it answers
    let (stream, _) = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await.unwrap().unwrap();
    assert!(dispatch_request(ClientRequest::SetControl { on: false }, &shared).await.ok);
    let (read, mut write) = stream.into_split();
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(_)) = lines.next_line().await {
        let yes = json!({ "ok": true, "lease_id": 1, "features": lume_wm::lume_comp::NEEDED });
        let _ = write.write_all(format!("{yes}\n").as_bytes()).await;
    }
    assert!(on.await.unwrap().ok);
    assert!(!shared.lock().await.config.enabled);
    assert_ne!(saved(&file)["enabled"], true);
}

#[test]
fn an_older_lume_comp_in_the_place_of_the_one_it_was_turned_on_with_turns_it_off() {
    crate::daemon::tests::stack::stays_within("daemon::tests::another_comp::an_older_lume_comp_in_the_place_of_the_one_it_was_turned_on_with_turns_it_off", an_older_lume_comp_in_the_place_of_the_one_it_was_turned_on_with_turns_it_off_now);
}

async fn an_older_lume_comp_in_the_place_of_the_one_it_was_turned_on_with_turns_it_off_now() {
    let state = || DiveStreamEvent::State(alone("1", "firefox", PLACE));
    for (after, stays) in [("ok", true), ("comp26", false), ("comp25", false)] {
        let name = format!("swapped-{after}");
        let (shared, file) = started_with(&name, &on_now());
        let (sock, seen) = fake_comp(&name, "ok");
        {
            let mut st = shared.lock().await;
            assert!(st.config.enabled && st.deaf, "{after}");
            st.comp = LumeCompBackend::with_socket(&sock);
        }
        let (tell, heard) = lume_wm::dive_feed();
        let switch = shared.lock().await.switch.clone();
        let listens = tokio::spawn({
            let shared = Arc::clone(&shared);
            async move { switch.while_on(listen(&shared, heard)).await }
        });
        tell.tell(state());
        assert!(in_time(&shared, |st| !st.deaf).await, "{after}");
        tell.tell(state());
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(asked_what_it_can(&seen), 1, "once for each connection");
        // it goes away: only that is no reason to turn the Dive off
        let (_, seen) = fake_comp(&name, after);
        tell.tell(DiveStreamEvent::Disconnected);
        assert!(in_time(&shared, |st| st.deaf).await, "{after}");
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(shared.lock().await.config.enabled && asked_what_it_can(&seen) == 0, "{after}");
        // and another one speaks
        tell.tell(state());
        if stays {
            assert!(in_time(&shared, |st| !st.deaf).await);
            let st = shared.lock().await;
            assert_eq!((st.config.enabled, st.status.off_notice.as_deref()), (true, None));
            assert_eq!(saved(&file)["enabled"], true);
            listens.abort();
            continue;
        }
        assert!(in_time(&shared, |st| !st.config.enabled).await, "{after}");
        assert!(tokio::time::timeout(Duration::from_secs(5), listens).await.expect("nobody listens any more").unwrap().is_none());
        let st = shared.lock().await;
        assert_eq!((st.switch.is_on(), st.deaf, st.status.off_notice.as_deref()), (false, true, Some(NEEDS_UPDATE)));
        assert_eq!(saved(&file)["enabled"], false, "and the next start knows");
        assert_eq!(asked_to_act(&seen), Vec::<Value>::new());
    }
}

#[test]
fn a_lume_comp_that_does_not_say_what_it_can_do_is_asked_again_and_nothing_acts_meanwhile() {
    crate::daemon::tests::stack::stays_within("daemon::tests::another_comp::a_lume_comp_that_does_not_say_what_it_can_do_is_asked_again_and_nothing_acts_meanwhile", a_lume_comp_that_does_not_say_what_it_can_do_is_asked_again_and_nothing_acts_meanwhile_now);
}

async fn a_lume_comp_that_does_not_say_what_it_can_do_is_asked_again_and_nothing_acts_meanwhile_now() {
    let (shared, file) = started_with("unsaid", &on_now());
    let (sock, seen) = fake_comp("unsaid", "refused: session locked");
    shared.lock().await.comp = LumeCompBackend::with_socket(&sock);
    let (tell, heard) = lume_wm::dive_feed();
    let listens = tokio::spawn({
        let shared = Arc::clone(&shared);
        async move { listen(&shared, heard).await }
    });
    tell.tell(DiveStreamEvent::State(alone("1", "firefox", PLACE)));
    let began = Instant::now();
    while asked_what_it_can(&seen) < 2 {
        assert!(began.elapsed() < Duration::from_secs(5), "it is asked again, and lume-comp said nothing new");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    // not off, and it does not act
    assert!(shared.lock().await.config.enabled && shared.lock().await.deaf);
    assert_eq!(saved(&file)["enabled"], true);
    let step = ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "x": 5, "y": 5 })], reason: None, coord_space: None };
    assert_eq!(carry_out(step, &shared).await.error.as_deref(), Some(DEAF));
    // the same one answers now
    let (_, seen) = fake_comp("unsaid", "ok");
    assert!(in_time(&shared, |st| !st.deaf).await);
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(asked_what_it_can(&seen), 1, "and it is not asked any more");
    listens.abort();
}

#[test]
fn asking_what_lume_comp_can_do_does_not_look_like_acting() {
    crate::daemon::tests::stack::stays_within("daemon::tests::another_comp::asking_what_lume_comp_can_do_does_not_look_like_acting", asking_what_lume_comp_can_do_does_not_look_like_acting_now);
}

async fn asking_what_lume_comp_can_do_does_not_look_like_acting_now() {
    let (sock, _) = fake_comp("looks-like", "ok");
    let shared = acting(&sock);
    let mut st = shared.lock().await;
    let lease = |mode| DiveStreamEvent::Lease(lume_wm::DiveLeaseSnapshot { active: true, mode: Some(mode), lease_id: Some(1), holder: None });
    hear(&mut st, lease(DiveMode::Guide));
    assert!(!st.status.lease_active);
    hear(&mut st, lease(DiveMode::Act));
    assert!(st.status.lease_active);
}

fn on(id: &str) -> WmState {
    alone(id, "firefox", PLACE)
}

fn ask(step: Value) -> ClientRequest {
    ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: Some("global".into()) }
}

/// F88: lume-comp looks where the pointer really is, right before it presses or scrolls.
#[test]
fn a_click_over_something_else_is_no_act_of_the_dive_and_may_be_tried_again() {
    crate::daemon::tests::stack::stays_within("daemon::tests::another_comp::a_click_over_something_else_is_no_act_of_the_dive_and_may_be_tried_again", a_click_over_something_else_is_no_act_of_the_dive_and_may_be_tried_again_now);
}

async fn a_click_over_something_else_is_no_act_of_the_dive_and_may_be_tried_again_now() {
    let down = json!({ "type": "scroll", "x": 100, "y": 100, "dy": 300 });
    for (id, step) in [("astray", json!({ "type": "click", "x": 100, "y": 100 })), ("astray", json!({ "type": "hover", "x": 100, "y": 100 })), ("astray", down.clone()), ("slips", down.clone())] {
        let name = format!("nothing-{id}-{}", step["type"]).replace('"', "");
        let (sock, _) = fake_comp_showing(&name, "ok", vec![Some(on(id))]);
        let shared = acting(&sock);
        // the front is followed only in a turn
        shared.lock().await.config.claude_bin = Some(FakeCli::mute(&name).bin);
        turn_that_waits(&shared).await;
        let (before, epoch) = { let st = shared.lock().await; (st.sent(), st.turn_gen) };
        let reply = in_task(epoch, dispatch_request(ask(step.clone()), &shared)).await;
        assert_eq!(reply.error.as_deref(), Some(POINTER_ELSEWHERE), "{name}");
        let st = shared.lock().await;
        assert_eq!(st.sent(), before, "{name}: nothing went out");
        assert!(st.front.acted.is_none(), "{name}: a window that comes to the front now is not the Dive's");
    }
    // the same one again, and it has an end in the request, whatever works in between
    let (sock, seen) = fake_comp_showing("three-times", "ok", vec![Some(on("astray"))]);
    let shared = acting(&sock);
    // a key goes only to the window that was looked at
    shared.lock().await.looked = Some("astray".into());
    let click = json!({ "type": "click", "x": 100, "y": 100 });
    for _ in 0..3 {
        // a step that works
        let tab = dispatch_request(ask(json!({ "type": "key", "key": "Tab" })), &shared).await;
        assert!(tab.ok, "{tab:?}");
        assert_eq!(dispatch_request(ask(click.clone()), &shared).await.error.as_deref(), Some(POINTER_ELSEWHERE));
    }
    let reply = dispatch_request(ask(click.clone()), &shared).await;
    assert!(reply.error.as_deref().is_some_and(|err| err.starts_with("stopped: 3 times in this request")), "{reply:?}");
    assert_eq!(sent(&seen).iter().filter(|r| r["ops"].to_string().contains("click")).count(), 3);
    // a click that shows on the screen says that it gets somewhere, and one that shows nothing does not
    for (name, shows, left) in [("missed-shown", true, 0), ("missed-silent", false, 2)] {
        let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(on("1"))]);
        let shared = acting(&sock);
        let screen = |more: bool| {
            let mut screen = Scene::empty(1, in_front(&on("1")), "");
            // the page describes itself, and says nothing of that point
            screen.has_page = true;
            screen.elements = vec![element("Enviar", 20.0, 80.0, false)];
            screen.elements.extend(more.then(|| Element { id: 2, ..element("Enviado", 300.0, 300.0, false) }));
            screen
        };
        shared.lock().await.guard(Actor::Agent).missed = 2;
        describe_screen(Some(screen(false)));
        let press = async { dispatch_request(ask(click.clone()), &shared).await };
        let answers = async {
            until_sent(&seen, 1).await;
            describe_screen(Some(screen(shows)));
        };
        let (reply, ()) = tokio::join!(press, answers);
        assert!(reply.ok, "{name}: {:?}", reply.error);
        assert_eq!(shared.lock().await.guard(Actor::Agent).missed, left, "{name}");
        describe_screen(None);
    }
    // without a number nobody says that nothing went out
    let (sock, _) = fake_comp_showing("no-number", "ok", vec![Some(on("uncounted"))]);
    let reply = dispatch_request(ask(json!({ "type": "click", "x": 100, "y": 100 })), &acting(&sock)).await;
    assert!(reply.error.as_deref().is_some_and(|err| err != POINTER_ELSEWHERE && err != POINTER_LEFT), "{reply:?}");
    // some of the scroll went out
    let (sock, _) = fake_comp_showing("some-of-it", "ok", vec![Some(on("slips-late"))]);
    let shared = acting(&sock);
    shared.lock().await.config.claude_bin = Some(FakeCli::mute("some-of-it").bin);
    turn_that_waits(&shared).await;
    let (before, epoch) = { let st = shared.lock().await; (st.sent(), st.turn_gen) };
    assert_eq!(in_task(epoch, dispatch_request(ask(down), &shared)).await.error.as_deref(), Some(POINTER_LEFT));
    assert!(shared.lock().await.sent() > before && shared.lock().await.front.acted.is_some());
    assert_eq!(proof::fate_of_failure(POINTER_ELSEWHERE, false), Fate::Nothing);
    for (error, words) in [(POINTER_ELSEWHERE, "não clicou"), (POINTER_LEFT, "parte do passo")] {
        assert!(in_plain_words(error).contains(words), "{error}");
    }
}

#[test]
fn after_a_click_over_something_else_the_model_looks_again_and_never_says_that_it_is_done() {
    stack::stays_within("a click the old way", looks_again_after_a_click_over_something_else);
}

async fn looks_again_after_a_click_over_something_else() {
    let click = |x: i32| json!({ "type": "click", "x": x, "y": 200 });
    let plan = |x: i32| json!({ "say": "Pronto.", "ops": [click(x)], "continue_loop": false }).to_string();
    // nothing went out: the same click again, until the tries are over
    let (ok, said, asked, to) = interrupted_by("astray-ever", &[&plan(200)], vec![Some(on("astray"))], vec![]).await;
    assert!(!ok && !said.contains("Pronto"), "{said}");
    assert!((2..=6).contains(&asked) && to.len() == asked, "one try for each look: {asked} {to:?}");
    // the window is there at the second look
    let (_, _, asked, to) = interrupted_by("astray-once", &[&plan(200)], vec![Some(on("astray"))], vec![on("astray"), on("1")]).await;
    assert!(asked >= 2 && to.iter().filter(|at| *at == "1").count() == 1, "{asked} {to:?}");
    // part of it went out: the model looks again, and the same step does not go out twice
    let (ok, said, asked, to) = interrupted_by("half-of-it", &[&plan(200)], vec![Some(on("half"))], vec![]).await;
    assert!(!ok && !said.contains("Pronto") && !said.is_empty(), "{said}");
    assert!(asked >= 2 && to.len() == 1, "{asked} {to:?}");
    // nor as a part of another plan
    let more = json!({ "say": "Pronto.", "ops": [click(200), click(300)], "continue_loop": false }).to_string();
    let (ok, said, asked, to) = interrupted_by("half-and-more", &[&plan(200), &more], vec![Some(on("half"))], vec![]).await;
    assert!(!ok && !said.contains("Pronto") && asked >= 2 && to.len() == 1, "{said} {asked} {to:?}");
    // lume-comp does not say how much went out: it may have been all
    let (ok, said, _, to) = interrupted_by("not-told", &[&plan(200)], vec![Some(on("uncounted"))], vec![]).await;
    assert!(!ok && !said.contains("Pronto") && !said.is_empty() && to.len() == 1, "{said} {to:?}");
}

/// The first click of a plan went out ("Enviar"), and the next one was turned down with nothing sent.
#[test]
fn a_click_that_went_out_is_not_repeated_for_the_next_one_that_did_not() {
    crate::daemon::tests::stack::stays_within("daemon::tests::another_comp::a_click_that_went_out_is_not_repeated_for_the_next_one_that_did_not", a_click_that_went_out_is_not_repeated_for_the_next_one_that_did_not_now);
}

async fn a_click_that_went_out_is_not_repeated_for_the_next_one_that_did_not_now() {
    let click = |x: i32| json!({ "type": "click", "x": x, "y": 200 });
    let both = json!({ "say": "Pronto.", "ops": [click(200), click(300)], "continue_loop": false }).to_string();
    let next = json!({ "say": "Pronto.", "ops": [click(300)], "continue_loop": false }).to_string();
    // the same plan again is held back whole, for its first click ran
    let (ok, said, asked, to) = interrupted_by("next-both", &[&both], vec![Some(on("slips-next"))], vec![]).await;
    assert!(!ok && !said.contains("Pronto") && asked >= 2, "{said} {asked}");
    assert_eq!(to.len(), 2, "each click once: {to:?}");
    // what is left may be tried again, and that has an end
    let (ok, said, asked, to) = interrupted_by("next-left", &[&both, &next], vec![Some(on("slips-next"))], vec![]).await;
    assert!(!ok && !said.contains("Pronto") && asked >= 2, "{said} {asked}");
    assert!((3..=4).contains(&to.len()), "{to:?}");
}

#[test]
fn only_a_step_of_which_nothing_went_out_may_be_the_same_one_again() {
    let report = |done: &[&str], error: &str, fates: &[Fate]| Report {
        done: done.iter().map(|d| (*d).to_string()).collect(),
        error: Some(error.into()),
        fates: fates.to_vec(),
        ..Report::default()
    };
    assert!(report(&[], POINTER_ELSEWHERE, &[Fate::Nothing]).missed_whole());
    for other in [
        // something of the step had gone out before
        report(&[], POINTER_ELSEWHERE, &[Fate::Unknown]),
        report(&["clicked \"Enviar\""], POINTER_ELSEWHERE, &[Fate::Ran, Fate::Nothing]),
        report(&[], POINTER_LEFT, &[Fate::Unknown]),
        report(&[], "lume-comp input batch rejected: refused: the pointer is not on the target window", &[Fate::Unknown]),
    ] {
        assert!(!other.missed_whole(), "{other:?}");
    }
}

/// What an order or a yes let out is given back only when lume-comp says that nothing of it went out, and counts it. In
/// doubt, without an answer, and where some of it went, the message may be sent, and the next one is asked about.
#[test]
fn only_what_surely_never_went_out_gives_the_order_back() {
    crate::daemon::tests::stack::stays_within("daemon::tests::another_comp::only_what_surely_never_went_out_gives_the_order_back", only_what_surely_never_went_out_gives_the_order_back_now);
}

async fn only_what_surely_never_went_out_gives_the_order_back_now() {
    let click = a_click();
    // no count, a count of zero with a doubt, a part, a reason of tomorrow, and nobody that answers
    for (id, back) in [("astray", true), ("uncounted", false), ("unsure-zero", false), ("half", false), ("unsure-new", false), ("hangs-up", false)] {
        let (sock, seen) = fake_comp_showing(&format!("gives-back-{id}"), "ok", vec![Some(alone(id, "firefox", (0, 0, 800, 600)))]);
        let shared = acting(&sock);
        let before = shared.lock().await.turn_guard.told.len();
        let sent = dispatch_to(&shared, &click, &Pinned::anywhere(id)).await;
        assert!(sent.is_err() && inputs(&seen) == 1, "{id}: {sent:?}");
        assert_eq!(shared.lock().await.turn_guard.told.len() == before, back, "{id}: {sent:?}");
    }
}
