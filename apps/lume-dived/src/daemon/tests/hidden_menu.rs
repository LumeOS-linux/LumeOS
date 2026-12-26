// SPDX-License-Identifier: GPL-3.0-or-later
//! A menu that has the keyboard and that the app does not list ([`crate::brake::POPUP_RULE`]).

use super::*;
use crate::actions::{Actor, MENU_OF_ANOTHER, MENU_OPEN, MENU_STAYED, run_steps};
use crate::actions::tests::{MENUS_ASKED, describe_screen};
use crate::brake::{MENU_GONE_WITHIN, MENUS_TOLD, POPUP_RULE};
use crate::scene::tests::{element, entry};
use crate::scene::{Element, Scene};

fn screen(elements: Vec<Element>) -> Scene {
    let mut screen = Scene::empty(1, in_front(&alone("1", "firefox", PLACE)), "");
    screen.has_page = true;
    screen.elements = elements.into_iter().zip(1..).map(|(e, id)| Element { id, ..e }).collect();
    screen
}

/// Two windows as lume-comp tells them, with the menu of one that has the keyboard: no window has it then (measured by
/// F88 with menus and lists of GTK 3, GTK 4 and Qt). `None`: lume-comp does not tell of menus.
fn with_popup(of: Option<Option<&str>>) -> WmState {
    let mut now = alone("1", "firefox", PLACE);
    now.windows.push(window("2", "gimp", (800, 0, 400, 600), false));
    if of.flatten().is_some() {
        no_keyboard(&mut now);
    }
    WmState { popup_window: of.map(|of| of.map(String::from)), ..now }
}

fn no_keyboard(now: &mut WmState) {
    now.focused_window = None;
    now.windows[0].focused = false;
}

/// The menu is gone, and its window does not have the keyboard back yet.
fn between() -> WmState {
    let mut now = with_popup(Some(None));
    no_keyboard(&mut now);
    now
}

/// The window behind a menu has a point all the same.
fn pin(ops: &[DiveInputOp]) -> Pinned {
    Pinned { in_front: first_point(ops).is_none(), ..Pinned::anywhere("1") }
}

/// An endless wait fails with its reason, and not by the time of the whole run.
async fn soon<T>(what: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(MENU_GONE_WITHIN * 5, what).await.expect("nobody waits longer for a menu than MENU_GONE_WITHIN")
}

fn press(keys: &[&str]) -> Vec<DiveInputOp> {
    vec![DiveInputOp::KeyCombo { keys: keys.iter().map(|k| (*k).to_string()).collect() }]
}

#[test]
fn it_is_off_and_no_setting_turns_it_on() {
    let config = serde_json::from_str::<DiveConfig>(r#"{"enabled": true, "popup_rule": true}"#).unwrap();
    assert_eq!((POPUP_RULE, SharedState::new(config, broadcast::channel(4).0).popup_rule), (false, false));
}

#[test]
fn a_menu_that_the_app_does_not_list_gets_nothing_once_the_rule_is_on() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::a_menu_that_the_app_does_not_list_gets_nothing_once_the_rule_is_on", a_menu_that_the_app_does_not_list_gets_nothing_once_the_rule_is_on_now);
}

async fn a_menu_that_the_app_does_not_list_gets_nothing_once_the_rule_is_on_now() {
    let click = || vec![DiveInputOp::PointerClick { x: Some(100.0), y: Some(100.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
    let text = || vec![DiveInputOp::TypeText { text: "segredo".into() }];
    let hover = || vec![DiveInputOp::PointerMoveAbs { x: 100.0, y: 100.0 }];
    let bare = || screen(vec![element("Salvar", 20.0, 80.0, false)]);
    let menu = || screen(vec![element("Salvar", 20.0, 80.0, false), entry("Reload", 24.0, 88.0)]);
    // what is sent, whose menu has the keyboard, what the app lists, and what goes into a menu. A key or a text stays in
    // with the rule or without it: no window has the keyboard.
    let cases = [
        ("click", click(), Some("1"), bare(), Some("click")),
        ("key", press(&["Down"]), Some("1"), bare(), None),
        ("escape-and-more", press(&["ctrl", "Escape"]), Some("1"), bare(), None),
        ("text", text(), Some("1"), bare(), None),
        ("escape", press(&["Escape"]), Some("1"), bare(), None),
        ("hover", hover(), Some("1"), bare(), None),
        ("listed", click(), Some("1"), menu(), Some("click")),
        ("listed-text", text(), Some("1"), menu(), None),
        ("no-popup", click(), None, bare(), None),
        ("of-another", click(), Some("2"), bare(), None),
        ("untold", click(), Some("untold"), bare(), None),
    ];
    for on in [false, true] {
        for (name, ops, of, screen, says) in &cases {
            let name = format!("hidden-{name}-{on}");
            let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(with_popup((*of != Some("untold")).then_some(*of)))]);
            let shared = acting(&sock);
            shared.lock().await.popup_rule = on;
            describe_screen(Some(screen.clone()));
            let nowhere = of.is_some_and(|of| of != "untold") && first_point(ops).is_none() && !crate::brake::escapes(ops);
            let refused = nowhere || on && says.is_some() && !screen.menu_open();
            (MENUS_TOLD.take(), MENUS_ASKED.take());
            let sent = dispatch_to(&shared, ops, &pin(ops)).await;
            assert_eq!(sent, if refused { Err(if nowhere { FRONT_CHANGED } else { MENU_OPEN }.to_string()) } else { Ok("lume-comp") }, "{name}");
            assert_eq!(inputs(&seen), usize::from(!refused), "{name}");
            assert_eq!(shared.lock().await.front.acted.is_none(), refused, "{name}: what is turned down is no act");
            let menu = (*of != Some("untold")).then_some(of.is_some());
            // the brake looks before the controls are taken and once more right before it goes out
            let looks = if refused { 1 } else { 2 };
            assert_eq!(MENUS_TOLD.take(), vec![(menu, *says); looks], "{name}: the trace says it, on or off");
            assert_eq!(MENUS_ASKED.take(), if on && says.is_some() { looks } else { 0 }, "{name}: off, the app is asked nothing");
            describe_screen(None);
        }
    }
    // an app that says nothing of its screen
    for on in [false, true] {
        let (sock, seen) = fake_comp_showing(&format!("hidden-mute-{on}"), "ok", vec![Some(with_popup(Some(Some("1"))))]);
        let shared = acting(&sock);
        shared.lock().await.popup_rule = on;
        assert_eq!(dispatch_to(&shared, &click(), &pin(&click())).await.is_ok(), !on);
        assert_eq!((inputs(&seen), MENUS_ASKED.take()), (usize::from(!on), usize::from(on)));
    }
}

#[test]
fn whose_menu_it_is_comes_from_the_snapshot_before_the_input_and_not_from_the_subscription() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::whose_menu_it_is_comes_from_the_snapshot_before_the_input_and_not_from_the_subscription", whose_menu_it_is_comes_from_the_snapshot_before_the_input_and_not_from_the_subscription_now);
}

async fn whose_menu_it_is_comes_from_the_snapshot_before_the_input_and_not_from_the_subscription_now() {
    let click = vec![DiveInputOp::PointerClick { x: Some(100.0), y: Some(100.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
    for (name, heard, now) in [("late", None, Some("1")), ("gone", Some("1"), None)] {
        let (sock, seen) = fake_comp_showing(&format!("hidden-news-{name}"), "ok", vec![Some(with_popup(Some(now)))]);
        let shared = acting(&sock);
        {
            let mut st = shared.lock().await;
            st.popup_rule = true;
            hear(&mut st, DiveStreamEvent::State(with_popup(Some(heard))));
        }
        assert_eq!(dispatch_to(&shared, &click, &pin(&click)).await.is_ok(), now.is_none(), "{name}");
        // before the controls are taken, for what is under the point, and right before it goes out: the last is no older
        let asked: Vec<Value> = seen.lock().unwrap().iter().map(|r| r["op"].clone()).filter(|op| op == "snapshot" || op == "dive_input").collect();
        let all: &[&str] = if now.is_none() { &["snapshot", "snapshot", "snapshot", "dive_input"] } else { &["snapshot"] };
        assert_eq!(asked, all, "{name}");
    }
    // the menu comes up on the way: it is the last look that decides
    let (none, open) = (|| Some(with_popup(Some(None))), Some(with_popup(Some(Some("1")))));
    let (sock, seen) = fake_comp_showing("hidden-news-last", "ok", vec![none(), none(), open]);
    let shared = acting(&sock);
    shared.lock().await.popup_rule = true;
    assert!(dispatch_to(&shared, &click, &pin(&click)).await.is_err());
    assert_eq!((snapshots(&seen), inputs(&seen)), (3, 0));
}

#[test]
fn a_lume_comp_that_does_not_tell_whose_menu_it_is_is_understood() {
    for (raw, of) in [(r"{}", None), (r#"{"popup_window": null}"#, Some(None)), (r#"{"popup_window": "w7"}"#, Some(Some("w7".to_string())))] {
        let state = serde_json::from_str::<WmState>(raw).unwrap();
        assert_eq!(state.popup_window, of, "{raw}");
        // and it goes on as it came
        let again = serde_json::to_value(&state).unwrap();
        assert_eq!(again.get("popup_window"), serde_json::from_str::<Value>(raw).unwrap().get("popup_window"), "{raw}");
    }
    assert!(!lume_wm::lume_comp::NEEDED.contains(&"popup_window"), "the Dive turns on without it");
}

fn a_click() -> Vec<DiveInputOp> {
    vec![DiveInputOp::PointerClick { x: Some(100.0), y: Some(100.0), button: lume_wm::DiveMouseButton::Left, count: 1 }]
}

/// F88: the click came to the menu that the Escape before it had not closed yet, and lume-comp said that all went well.
#[test]
fn what_comes_after_an_escape_waits_until_the_menu_is_gone() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::what_comes_after_an_escape_waits_until_the_menu_is_gone", what_comes_after_an_escape_waits_until_the_menu_is_gone_now);
}

async fn what_comes_after_an_escape_waits_until_the_menu_is_gone_now() {
    let (open, none) = (|| Some(with_popup(Some(Some("1")))), || Some(with_popup(Some(None))));
    let escape = || press(&["Escape"]);
    let hover = || vec![DiveInputOp::PointerMoveAbs { x: 9.0, y: 9.0 }];
    let text = || vec![DiveInputOp::TypeText { text: "oi".into() }];
    let beside = || vec![DiveInputOp::PointerClick { x: Some(140.0), y: Some(100.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
    // Each input looks before the controls are taken, for what is under it, and right before it goes out; a mere move has nothing under
    // it, and looks twice. While the menu is there the first look is repeated.
    let first = |of: fn() -> Option<WmState>, then: Vec<Option<WmState>>| [vec![of(), of(), of()], then].concat();
    // the screen at each question, and the last one from there on; what goes out, and how often lume-comp is asked
    for (name, screens, steps, asked) in [
        ("closes", first(open, vec![open(), open(), none()]), vec![escape(), a_click()], 3 + 2 + 3),
        ("text", first(open, vec![open(), none()]), vec![escape(), text()], 3 + 1 + 3),
        ("over-another", first(open, vec![Some(with_popup(Some(Some("2")))), none()]), vec![escape(), a_click()], 3 + 1 + 3),
        ("hover", first(open, vec![open(), none()]), vec![escape(), hover()], 3 + 1 + 2),
        // nobody waits for nothing
        ("no-menu", vec![none()], vec![escape(), a_click()], 3 + 3),
        ("untold", vec![Some(with_popup(None))], vec![escape(), a_click()], 3 + 3),
        // a menu that leaves the keyboard to its window (Chrome): what comes next goes there as ever
        ("keeps-the-keyboard", vec![Some(WmState { popup_window: Some(Some("1".into())), ..with_popup(Some(None)) })], vec![escape(), press(&["Down"])], 3 + 3),
        ("no-escape", vec![open()], vec![hover(), a_click()], 2 + 3),
        // the menu that opens after an Escape that found none is not one that it did not close
        ("opened-later", first(none, vec![open()]), vec![escape(), a_click()], 3 + 3),
        // the text has nowhere to go until the window has the keyboard back
        ("between", first(open, vec![open(), Some(between()), none()]), vec![escape(), text()], 3 + 2 + 3),
        ("escape-again", vec![open()], vec![escape(), escape()], 3 + 3),
        // once it is gone, the menu that a click opens is another one; the next click is beside it, or both would be a double click
        ("another-menu", first(open, vec![none(), none(), none(), open()]), vec![escape(), a_click(), beside()], 3 + 3 + 3),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("escape-{name}"), "ok", screens);
        let shared = acting(&sock);
        let mut ended = Vec::new();
        for step in &steps {
            // a key goes out only where it is known that no control has the keyboard
            let key = matches!(step[..], [DiveInputOp::KeyCombo { .. }]);
            describe_screen(key.then(|| screen(vec![element("Ver detalhes", 20.0, 80.0, false)])));
            ended.push(soon(dispatch_to(&shared, step, &pin(step))).await);
        }
        describe_screen(None);
        assert!(ended.iter().all(Result::is_ok), "{name}: {ended:?}");
        assert_eq!((snapshots(&seen), inputs(&seen)), (asked, steps.len()), "{name}");
    }
}

#[test]
fn until_a_menu_that_an_escape_did_not_close_is_gone_only_another_escape_goes_out() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::until_a_menu_that_an_escape_did_not_close_is_gone_only_another_escape_goes_out", until_a_menu_that_an_escape_did_not_close_is_gone_only_another_escape_goes_out_now);
}

async fn until_a_menu_that_an_escape_did_not_close_is_gone_only_another_escape_goes_out_now() {
    let (sock, seen) = fake_comp_showing("escape-stays", "ok", vec![Some(with_popup(Some(Some("1"))))]);
    let shared = acting(&sock);
    let window = pin(&a_click());
    dispatch_to(&shared, &press(&["Escape"]), &Pinned::anywhere("1")).await.unwrap();
    let began = Instant::now();
    assert_eq!(soon(dispatch_to(&shared, &a_click(), &window)).await, Err(MENU_STAYED.into()));
    assert!((MENU_GONE_WITHIN..MENU_GONE_WITHIN * 5).contains(&began.elapsed()), "{:?}", began.elapsed());
    assert!(MENU_GONE_WITHIN <= Duration::from_millis(500), "the user waits for it");
    // the second one would be taken by the menu as well: it does not go out either, and nobody waits again
    for (what, ops) in [("click", a_click()), ("key", press(&["Down"])), ("text", vec![DiveInputOp::TypeText { text: "oi".into() }])] {
        let asked = snapshots(&seen);
        assert_eq!(dispatch_to(&shared, &ops, &window).await, Err(MENU_STAYED.into()), "{what}");
        assert_eq!(snapshots(&seen), asked + 1, "{what}: at once");
    }
    assert_eq!(inputs(&seen), 1, "only the Escape went out");
    assert_eq!(proof::fate_of_failure(MENU_STAYED, false), Fate::Nothing, "the model looks again");
    assert!(in_plain_words(MENU_STAYED).contains("um menu ou uma lista continua aberta"));
    // another Escape goes out, and this one closes it
    dispatch_to(&shared, &press(&["Escape"]), &Pinned::anywhere("1")).await.unwrap();
    after_inputs(&sock, 2, with_popup(Some(None)));
    dispatch_to(&shared, &a_click(), &window).await.unwrap();
    assert_eq!(inputs(&seen), 3);
}

#[test]
fn a_menu_that_stayed_holds_nothing_back_once_it_is_gone() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::a_menu_that_stayed_holds_nothing_back_once_it_is_gone", a_menu_that_stayed_holds_nothing_back_once_it_is_gone_now);
}

async fn a_menu_that_stayed_holds_nothing_back_once_it_is_gone_now() {
    // the user closes it, or lume-comp does not tell any more
    for (name, then) in [("gone", Some(None)), ("untold", None)] {
        let (sock, seen) = fake_comp_showing(&format!("escape-then-{name}"), "ok", vec![Some(with_popup(Some(Some("1"))))]);
        let shared = acting(&sock);
        let window = pin(&a_click());
        dispatch_to(&shared, &press(&["Escape"]), &Pinned::anywhere("1")).await.unwrap();
        assert_eq!(soon(dispatch_to(&shared, &a_click(), &window)).await, Err(MENU_STAYED.into()), "{name}");
        after_inputs(&sock, 1, with_popup(then));
        assert!(dispatch_to(&shared, &a_click(), &window).await.is_ok(), "{name}");
        assert_eq!(inputs(&seen), 2, "{name}");
    }
}

#[test]
fn a_stop_does_not_wait_for_a_menu_to_close() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::a_stop_does_not_wait_for_a_menu_to_close", a_stop_does_not_wait_for_a_menu_to_close_now);
}

async fn a_stop_does_not_wait_for_a_menu_to_close_now() {
    let (sock, seen) = fake_comp_showing("escape-stop", "ok", vec![Some(with_popup(Some(Some("1"))))]);
    let shared = acting(&sock);
    dispatch_to(&shared, &press(&["Escape"]), &Pinned::anywhere("1")).await.unwrap();
    let epoch = task_gen(&shared).await;
    let click = tokio::spawn({
        let shared = Arc::clone(&shared);
        in_task(epoch, async move { dispatch_to(&shared, &a_click(), &pin(&a_click())).await })
    });
    tokio::time::sleep(Duration::from_millis(60)).await;
    shared.lock().await.halt_motion();
    let said = tokio::time::timeout(Duration::from_millis(150), click).await.expect("at once").unwrap();
    assert_eq!((said, inputs(&seen)), (Err(STOPPED.into()), 1));
}

/// Everything that a step does with the pointer or the keyboard. There is no drag: a button never stays down.
fn gestures() -> [(&'static str, Value); 6] {
    [
        ("click", json!({ "type": "click", "x": 200, "y": 200 })),
        ("double", json!({ "type": "click", "x": 200, "y": 200, "count": 2 })),
        ("right", json!({ "type": "click", "x": 200, "y": 200, "button": "right" })),
        ("hover", json!({ "type": "hover", "x": 200, "y": 200 })),
        ("scroll", json!({ "type": "scroll", "x": 200, "y": 200, "dy": 100 })),
        ("key", json!({ "type": "key", "key": "Down" })),
    ]
}

fn act(steps: Vec<Value>) -> ClientRequest {
    ClientRequest::McpSteps { steps, reason: None, coord_space: Some("capture".into()) }
}

/// The Dive looks and opens the menu of the window: `sock` shows it from the first input on.
async fn opens_a_menu(sock: &Path) -> Arc<Mutex<SharedState>> {
    after_inputs(sock, 1, with_popup(Some(Some("1"))));
    let shared = acting(sock);
    a_picture();
    assert!(dispatch_request(a_look(), &shared).await.ok);
    let opened = dispatch_request(act(vec![json!({ "type": "click", "x": 200, "y": 200, "button": "right" })]), &shared).await;
    assert!(opened.ok, "{:?}", opened.error);
    shared
}

/// Asks for an Escape and `then`, in one act or in two, and gives back how the last one ended.
async fn escape_and(shared: &Arc<Mutex<SharedState>>, then: &Value, in_one: bool) -> DaemonReply {
    let escape = json!({ "type": "key", "key": "Escape" });
    if in_one {
        return dispatch_request(act(vec![escape, then.clone()]), shared).await;
    }
    let first = dispatch_request(act(vec![escape]), shared).await;
    assert!(first.ok, "{:?}", first.error);
    dispatch_request(act(vec![then.clone()]), shared).await
}

/// The user opened it, by hand, while the Dive went through its steps.
#[test]
fn a_menu_of_another_window_holds_back_what_comes_after_an_escape() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::a_menu_of_another_window_holds_back_what_comes_after_an_escape", a_menu_of_another_window_holds_back_what_comes_after_an_escape_now);
}

async fn a_menu_of_another_window_holds_back_what_comes_after_an_escape_now() {
    for (gesture, step) in gestures() {
        for in_one in [true, false] {
            let name = format!("escape-another-{gesture}-{in_one}");
            let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(with_popup(Some(None)))]);
            let shared = opens_a_menu(&sock).await;
            after_inputs(&sock, 2, with_popup(Some(Some("2"))));
            // the rest of the batch stays in, and the model looks again: whoever opened it may close it at once
            let reply = escape_and(&shared, &step, in_one).await;
            assert!(!reply.ok && reply.error.as_deref().is_some_and(|why| [FRONT_CHANGED, LOOK_AGAIN].contains(&why)), "{name}: {:?}", reply.error);
            // it is still there: that is told, and ends the request
            let again = run_steps(&shared, std::slice::from_ref(&step), None, Some("capture"), Actor::Agent, None).await;
            assert_eq!(again.error.as_deref(), Some(MENU_OF_ANOTHER), "{name}");
            let fate = again.fates.last().copied().unwrap_or_else(|| proof::fate_of_failure(MENU_OF_ANOTHER, false));
            assert_eq!(fate, Fate::Refused, "{name}");
            assert_eq!(batches(&seen).len(), 2, "{name}: only the Escape");
            // and once the user is done with it, the Dive goes on
            after_inputs(&sock, 2, with_popup(Some(None)));
            assert!(dispatch_to(&shared, &a_click(), &Pinned::anywhere("1")).await.is_ok(), "{name}");
        }
    }
    assert_eq!(proof::fate_of_failure(MENU_OF_ANOTHER, false), Fate::Refused, "nobody tries again over the menu of the user");
    assert!(in_plain_words(MENU_OF_ANOTHER).contains("menu aberto em outra janela; feche-o"));
}

fn batches(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<String> {
    sent(seen).iter().map(|r| r["ops"].to_string()).filter(|ops| ops != "[]").collect()
}

#[test]
fn whatever_is_asked_after_an_escape_goes_out_by_itself_once_the_menu_is_gone() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::whatever_is_asked_after_an_escape_goes_out_by_itself_once_the_menu_is_gone", whatever_is_asked_after_an_escape_goes_out_by_itself_once_the_menu_is_gone_now);
}

async fn whatever_is_asked_after_an_escape_goes_out_by_itself_once_the_menu_is_gone_now() {
    for (gesture, step) in gestures() {
        for in_one in [true, false] {
            let name = format!("escape-then-{gesture}-{in_one}");
            let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(with_popup(Some(None)))]);
            let shared = opens_a_menu(&sock).await;
            // a key goes out only where it is known that no control has the keyboard
            describe_screen((gesture == "key").then(|| screen(vec![element("Ver detalhes", 20.0, 80.0, false)])));
            let closes = async {
                until_sent(&seen, 2).await;
                tokio::time::sleep(Duration::from_millis(200)).await;
                let before = batches(&seen);
                after_inputs(&sock, 2, with_popup(Some(None)));
                before
            };
            let (reply, before) = tokio::join!(escape_and(&shared, &step, in_one), closes);
            describe_screen(None);
            assert_eq!(before.len(), 2, "{name}: the menu is there, and {before:?} went out");
            assert!(reply.ok, "{name}: {:?}", reply.error);
            let all = batches(&seen);
            assert!(all.len() > 2 && all[1].contains("Escape"), "{name}: {all:?}");
            assert!(!all[2..].iter().any(|ops| ops.contains("Escape")), "{name}: {all:?}");
        }
    }
}

#[test]
fn nothing_that_is_asked_after_an_escape_goes_out_or_is_said_to_be_done_while_the_menu_stays() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::nothing_that_is_asked_after_an_escape_goes_out_or_is_said_to_be_done_while_the_menu_stays", nothing_that_is_asked_after_an_escape_goes_out_or_is_said_to_be_done_while_the_menu_stays_now);
}

async fn nothing_that_is_asked_after_an_escape_goes_out_or_is_said_to_be_done_while_the_menu_stays_now() {
    for (gesture, step) in gestures() {
        for in_one in [true, false] {
            let name = format!("escape-stays-{gesture}-{in_one}");
            let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(with_popup(Some(None)))]);
            let shared = opens_a_menu(&sock).await;
            let reply = escape_and(&shared, &step, in_one).await;
            assert!(!reply.ok && reply.error.as_ref().is_some_and(|why| why.contains(MENU_STAYED)), "{name}: {:?}", reply.error);
            assert_eq!(batches(&seen).len(), 2, "{name}: only the Escape");
        }
    }
}

#[test]
fn an_escape_never_shares_a_batch() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::an_escape_never_shares_a_batch", an_escape_never_shares_a_batch_now);
}

async fn an_escape_never_shares_a_batch_now() {
    let (sock, seen) = fake_comp_showing("escape-shares", "ok", vec![Some(with_popup(Some(None)))]);
    let shared = acting(&sock);
    for ops in [[press(&["Escape"]), a_click()].concat(), [a_click(), press(&["esc"])].concat(), [press(&["Escape"]), press(&["Escape"])].concat()] {
        assert_eq!(dispatch_to(&shared, &ops, &Pinned::anywhere("1")).await, Err(ESCAPE_ALONE.into()), "{ops:?}");
    }
    assert_eq!(inputs(&seen), 0);
}

fn key(key: &str) -> Value {
    json!({ "type": "key", "key": key })
}

/// R-INSTALA, A2: no window has the keyboard while a menu of GTK or Qt is open, and the Escape that closes it stayed in.
#[test]
fn an_escape_goes_to_the_menu_that_has_the_keyboard_and_nothing_else_does() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::an_escape_goes_to_the_menu_that_has_the_keyboard_and_nothing_else_does", an_escape_goes_to_the_menu_that_has_the_keyboard_and_nothing_else_does_now);
}

async fn an_escape_goes_to_the_menu_that_has_the_keyboard_and_nothing_else_does_now() {
    for (name, then, steps, why, goes_out) in [
        ("escape", Some(Some("1")), vec![key("Escape")], None, 1),
        ("down", Some(Some("1")), vec![key("Down")], Some(MENU_OPEN), 0),
        ("text", Some(Some("1")), vec![json!({ "type": "type", "text": "oi" })], Some(MENU_OPEN), 0),
        ("down-escape", Some(Some("1")), vec![key("Down"), key("Escape")], Some(MENU_OPEN), 0),
        ("shift-escape", Some(Some("1")), vec![json!({ "type": "key_combo", "keys": ["shift", "Escape"] })], Some(MENU_OPEN), 0),
        // it may be the user's
        ("another", Some(Some("2")), vec![key("Escape")], Some(LOOK_AGAIN), 0),
        ("another-down", Some(Some("2")), vec![key("Down")], Some(LOOK_AGAIN), 0),
        ("gone", Some(Some("9")), vec![key("Escape")], Some(LOOK_AGAIN), 0),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("menu-key-{name}"), "ok", vec![Some(with_popup(Some(None)))]);
        let shared = opens_a_menu(&sock).await;
        after_inputs(&sock, 1, with_popup(then));
        let reply = dispatch_request(act(steps.clone()), &shared).await;
        assert_eq!((reply.ok, reply.error.as_deref()), (why.is_none(), why), "{name}");
        if name.starts_with("another") {
            // still there when it looked again
            assert_eq!(dispatch_request(act(steps), &shared).await.error.as_deref(), Some(MENU_OF_ANOTHER), "{name}");
        }
        assert_eq!(batches(&seen).len(), 1 + goes_out, "{name}");
        assert!(sent(&seen).iter().all(|r| r["target_window_id"] == "1"), "{name}: {:?}", sent(&seen));
    }
    // a lume-comp that does not tell: as it was
    let (sock, seen) = fake_comp_showing("menu-key-untold", "ok", vec![Some(with_popup(Some(None)))]);
    let shared = opens_a_menu(&sock).await;
    after_inputs(&sock, 1, WmState { popup_window: None, ..between() });
    let reply = dispatch_request(act(vec![key("Escape")]), &shared).await;
    assert_eq!((reply.error.as_deref(), batches(&seen).len()), (Some(LOOK_AGAIN), 1));
}

#[test]
fn an_escape_goes_to_a_menu_that_the_step_before_it_opened_or_that_was_there_from_the_beginning() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::an_escape_goes_to_a_menu_that_the_step_before_it_opened_or_that_was_there_from_the_beginning", an_escape_goes_to_a_menu_that_the_step_before_it_opened_or_that_was_there_from_the_beginning_now);
}

async fn an_escape_goes_to_a_menu_that_the_step_before_it_opened_or_that_was_there_from_the_beginning_now() {
    let (sock, seen) = fake_comp_showing("menu-key-same", "ok", vec![Some(with_popup(Some(None)))]);
    let shared = acting(&sock);
    after_inputs(&sock, 1, with_popup(Some(Some("1"))));
    a_picture();
    assert!(dispatch_request(a_look(), &shared).await.ok);
    let right = json!({ "type": "click", "x": 200, "y": 200, "button": "right" });
    let reply = dispatch_request(act(vec![right, key("Escape")]), &shared).await;
    assert!(reply.ok && batches(&seen).len() == 2, "{:?}", reply.error);
    // the user asks for it with the menu open
    let (sock, seen) = fake_comp_showing("menu-key-first", "ok", vec![Some(with_popup(Some(Some("1"))))]);
    let shared = acting(&sock);
    shared.lock().await.config.claude_bin = Some(FakeCli::mute("menu-key-first").bin);
    turn_that_waits(&shared).await;
    let epoch = shared.lock().await.turn_gen;
    let reply = in_task(epoch, dispatch_request(act(vec![key("Escape")]), &shared)).await;
    assert!(reply.ok && batches(&seen).len() == 1, "{:?}", reply.error);
}

/// What is left alone is left alone with a menu open too.
#[test]
fn an_escape_goes_to_no_menu_of_a_window_that_the_dive_leaves_alone() {
    let escape = press(&["Escape"]);
    for (app, goes) in [("firefox", true), ("org.keepassxc.KeePassXC", false), ("kitty", false)] {
        let mut now = with_popup(Some(Some("1")));
        now.windows[0].app_id = app.into();
        assert_eq!(input_target(&now, &DiveConfig::default(), &escape).is_ok(), goes, "{app}");
        assert_eq!(input_target(&now, &DiveConfig::default(), &press(&["Down"])), Err(NO_FRONT.into()), "{app}");
    }
}

/// The one after the last try finds the menu of GTK or Qt as well, whose app lists nothing.
#[test]
fn one_escape_goes_out_after_the_last_try_to_a_menu_that_nobody_lists() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::one_escape_goes_out_after_the_last_try_to_a_menu_that_nobody_lists", one_escape_goes_out_after_the_last_try_to_a_menu_that_nobody_lists_now);
}

async fn one_escape_goes_out_after_the_last_try_to_a_menu_that_nobody_lists_now() {
    let (sock, seen) = fake_comp_showing("menu-key-last", "ok", vec![Some(with_popup(Some(None)))]);
    let shared = opens_a_menu(&sock).await;
    for _ in 0..3 {
        shared.lock().await.guard(Actor::Agent).fails();
    }
    let stopped = |reply: &DaemonReply| reply.error.as_deref().is_some_and(|why| why.starts_with("stopped: 3 attempts in a row failed"));
    let down = dispatch_request(act(vec![key("Down")]), &shared).await;
    assert!(stopped(&down), "{:?}", down.error);
    let escape = dispatch_request(act(vec![key("Escape")]), &shared).await;
    assert!(escape.ok && batches(&seen).len() == 2, "{:?}", escape.error);
    let again = dispatch_request(act(vec![key("Escape")]), &shared).await;
    assert!(stopped(&again) && batches(&seen).len() == 2, "{:?}", again.error);
}

/// R-INSTALA, B1: the last Escape of a request says nothing of the menu that the user opens before the next one.
#[test]
fn what_an_escape_left_behind_ends_with_its_request() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::what_an_escape_left_behind_ends_with_its_request", what_an_escape_left_behind_ends_with_its_request_now);
}

async fn what_an_escape_left_behind_ends_with_its_request_now() {
    let (sock, seen) = fake_comp_showing("escape-request", "ok", vec![Some(with_popup(Some(Some("1"))))]);
    let shared = acting(&sock);
    shared.lock().await.config.claude_bin = Some(FakeCli::mute("escape-request").bin);
    dispatch_to(&shared, &press(&["Escape"]), &Pinned::anywhere("1")).await.unwrap();
    assert_eq!(soon(dispatch_to(&shared, &a_click(), &pin(&a_click()))).await, Err(MENU_STAYED.into()));
    turn_that_waits(&shared).await;
    let epoch = shared.lock().await.turn_gen;
    let began = Instant::now();
    assert!(in_task(epoch, dispatch_to(&shared, &a_click(), &pin(&a_click()))).await.is_ok());
    assert!(began.elapsed() < MENU_GONE_WITHIN, "nobody waits: {:?}", began.elapsed());
    assert_eq!(inputs(&seen), 2);
}

/// What the look after a menu came leans on: with no window in front the screen that is read is of none, so the model has
/// seen none, and what it asks next waits for a look.
#[test]
fn a_screen_with_a_menu_open_is_the_screen_of_no_window() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::a_screen_with_a_menu_open_is_the_screen_of_no_window", a_screen_with_a_menu_open_is_the_screen_of_no_window_now);
}

async fn a_screen_with_a_menu_open_is_the_screen_of_no_window_now() {
    let (sock, _) = fake_comp_showing("menu-unread", "ok", vec![Some(with_popup(Some(None)))]);
    let shared = acting(&sock);
    for (now, of) in [(with_popup(Some(None)), "1"), (with_popup(Some(Some("2"))), ""), (with_popup(Some(Some("1"))), ""), (between(), "")] {
        after_inputs(&sock, 0, now);
        let read = crate::actions::scene_now(&shared).await;
        assert_eq!(read.window_id, of);
        let mut st = shared.lock().await;
        st.shows(Some(read.window_id.clone()));
        assert_eq!(st.looked.as_deref(), Some(of).filter(|of| !of.is_empty()));
    }
}

/// R-INSTALA, B5, and D15: the user opens a menu of another app between two steps of a batch.
#[test]
fn a_menu_that_the_user_opens_in_the_middle_of_a_batch_costs_a_look_and_not_the_request() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::a_menu_that_the_user_opens_in_the_middle_of_a_batch_costs_a_look_and_not_the_request", a_menu_that_the_user_opens_in_the_middle_of_a_batch_costs_a_look_and_not_the_request_now);
}

async fn a_menu_that_the_user_opens_in_the_middle_of_a_batch_costs_a_look_and_not_the_request_now() {
    let text = json!({ "type": "type", "text": "oi" });
    for (what, last) in [("key", key("Down")), ("text", text)] {
        for closes in [true, false] {
            let name = format!("menu-middle-{what}-{closes}");
            let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(with_popup(Some(None)))]);
            let shared = acting(&sock);
            a_picture();
            assert!(dispatch_request(a_look(), &shared).await.ok);
            after_inputs(&sock, 1, with_popup(Some(Some("2"))));
            let steps = [json!({ "type": "click", "x": 200, "y": 200 }), last.clone()];
            let report = run_steps(&shared, &steps, None, Some("capture"), Actor::Agent, None).await;
            assert_eq!((report.error.as_deref(), report.fates.last()), (Some(FRONT_CHANGED), Some(&Fate::Nothing)), "{name}: {report:?}");
            assert_eq!(batches(&seen).len(), 1, "{name}: nothing goes into that menu");
            if closes {
                after_inputs(&sock, 1, with_popup(Some(None)));
            }
            let report = run_steps(&shared, &steps[1..], None, Some("capture"), Actor::Agent, None).await;
            assert_eq!(report.error.as_deref(), Some(if closes { LOOK_AGAIN } else { MENU_OF_ANOTHER }), "{name}");
            assert_eq!(batches(&seen).len(), 1, "{name}");
            // one look, and the request goes on. A key goes out only where it is known that no control has the keyboard; the
            // screen is described only now, for while that menu is open no window is in front to be read.
            describe_screen((closes && what == "key").then(|| screen(vec![element("Ver detalhes", 20.0, 80.0, false)])));
            let report = run_steps(&shared, &steps[1..], None, Some("capture"), Actor::Agent, None).await;
            assert_eq!((report.ok(), batches(&seen).len() > 1), (closes, closes), "{name}: {report:?}");
            describe_screen(None);
        }
    }
    // a text with a place of its own: the menu comes between its click and the text
    let (sock, seen) = fake_comp_showing("menu-middle-placed", "ok", vec![Some(with_popup(Some(None)))]);
    let shared = acting(&sock);
    a_picture();
    assert!(dispatch_request(a_look(), &shared).await.ok);
    after_inputs(&sock, 1, with_popup(Some(Some("2"))));
    let placed = [json!({ "type": "type", "x": 200, "y": 200, "text": "oi" })];
    let report = run_steps(&shared, &placed, None, Some("capture"), Actor::Agent, None).await;
    assert!(!report.ok() && report.fates.last() != Some(&Fate::Refused), "{report:?}");
    assert!(batches(&seen).len() == 1 && !batches(&seen)[0].contains("type_text"), "{:?}", batches(&seen));
    // the click opened one of its own: that is what the model reads
    let (sock, seen) = fake_comp_showing("menu-middle-own", "ok", vec![Some(with_popup(Some(None)))]);
    let shared = acting(&sock);
    a_picture();
    assert!(dispatch_request(a_look(), &shared).await.ok);
    after_inputs(&sock, 1, with_popup(Some(Some("1"))));
    let steps = [json!({ "type": "click", "x": 200, "y": 200 }), json!({ "type": "type", "text": "oi" })];
    let report = run_steps(&shared, &steps, None, Some("capture"), Actor::Agent, None).await;
    assert_eq!((report.error.as_deref(), report.fates.last(), batches(&seen).len()), (Some(MENU_OPEN), Some(&Fate::Nothing), 1), "{report:?}");
}

/// R-INSTALA, E-M2 and N1: a menu that stays has an end, and one that closes gives everything back.
#[test]
fn what_a_menu_holds_back_has_an_end_only_while_the_menu_is_there() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::what_a_menu_holds_back_has_an_end_only_while_the_menu_is_there", what_a_menu_holds_back_has_an_end_only_while_the_menu_is_there_now);
}

async fn what_a_menu_holds_back_has_an_end_only_while_the_menu_is_there_now() {
    let click = json!({ "type": "click", "x": 200, "y": 200 });
    let down = || key("Down");
    let stopped = |reply: &DaemonReply| reply.error.as_deref().is_some_and(|why| why.starts_with("stopped: "));
    for (name, now, step) in [
        ("own", with_popup(Some(Some("1"))), down()),
        ("another", with_popup(Some(Some("2"))), down()),
        ("text", with_popup(Some(Some("2"))), json!({ "type": "type", "text": "oi" })),
    ] {
        for looks in [true, false] {
            let name = format!("menu-tries-{name}-{looks}");
            let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(with_popup(Some(None)))]);
            let shared = opens_a_menu(&sock).await;
            after_inputs(&sock, 1, now.clone());
            // the same answer of a model may have many calls, and it saw nothing between them
            for _ in 0..5 {
                assert!(!stopped(&dispatch_request(act(vec![step.clone()]), &shared).await), "{name}: that is one try");
                shared.lock().await.guard(Actor::Agent).at_once_again();
            }
            let mut tries = 1;
            loop {
                if looks {
                    a_picture();
                    assert!(dispatch_request(a_look(), &shared).await.ok);
                } else {
                    shared.lock().await.guard(Actor::Agent).a_while_later();
                }
                let reply = dispatch_request(act(vec![step.clone()]), &shared).await;
                assert!(!reply.ok, "{name}");
                if stopped(&reply) || tries == 10 {
                    break;
                }
                tries += 1;
            }
            assert_eq!((tries, batches(&seen).len()), (3, 1), "{name}: it stops, and nothing went out");
            // the user closes it
            after_inputs(&sock, 1, with_popup(Some(None)));
            a_picture();
            assert!(dispatch_request(a_look(), &shared).await.ok);
            let reply = dispatch_request(act(vec![click.clone()]), &shared).await;
            assert!(reply.ok && batches(&seen).len() == 2, "{name}: {:?}", reply.error);
        }
    }
    // two failures of its own, and one menu, are not three
    let (sock, seen) = fake_comp_showing("menu-tries-mixed", "ok", vec![Some(with_popup(Some(None)))]);
    let shared = opens_a_menu(&sock).await;
    for _ in 0..2 {
        shared.lock().await.guard(Actor::Agent).fails();
    }
    assert_eq!(dispatch_request(act(vec![down()]), &shared).await.error.as_deref(), Some(MENU_OPEN));
    after_inputs(&sock, 1, with_popup(Some(None)));
    let reply = dispatch_request(act(vec![click]), &shared).await;
    assert!(reply.ok && batches(&seen).len() == 2, "{:?}", reply.error);
}

/// Three times turned down, and then the Escape: it goes out once more than the rest, and closes the menu.
#[test]
fn after_three_times_turned_down_an_escape_still_closes_the_menu() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::after_three_times_turned_down_an_escape_still_closes_the_menu", after_three_times_turned_down_an_escape_still_closes_the_menu_now);
}

async fn after_three_times_turned_down_an_escape_still_closes_the_menu_now() {
    let (sock, seen) = fake_comp_showing("menu-tries-escape", "ok", vec![Some(with_popup(Some(None)))]);
    let shared = opens_a_menu(&sock).await;
    for _ in 0..3 {
        shared.lock().await.looks += 1;
        assert_eq!(dispatch_request(act(vec![key("Down")]), &shared).await.error.as_deref(), Some(MENU_OPEN));
    }
    shared.lock().await.looks += 1;
    assert!(dispatch_request(act(vec![key("Down")]), &shared).await.error.is_some_and(|why| why.starts_with("stopped: ")));
    after_inputs(&sock, 2, with_popup(Some(None)));
    assert!(dispatch_request(act(vec![key("Escape")]), &shared).await.ok);
    // a key goes out only where it is known that no control has the keyboard
    describe_screen(Some(screen(vec![element("Ver detalhes", 20.0, 80.0, false)])));
    let reply = dispatch_request(act(vec![key("Down")]), &shared).await;
    assert!(reply.ok && batches(&seen).len() == 3, "{:?}", reply.error);
    describe_screen(None);
}

/// N2: whoever reads a menu of another app for a while does not lose the request, and nobody waits the first time.
#[test]
fn a_menu_of_another_window_has_its_time_to_close_the_second_time() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::a_menu_of_another_window_has_its_time_to_close_the_second_time", a_menu_of_another_window_has_its_time_to_close_the_second_time_now);
}

async fn a_menu_of_another_window_has_its_time_to_close_the_second_time_now() {
    for closes in [true, false] {
        let (sock, seen) = fake_comp_showing(&format!("menu-reads-{closes}"), "ok", vec![Some(with_popup(Some(Some("2"))))]);
        let shared = acting(&sock);
        let ask = || dispatch_request(act(vec![key("Down")]), &shared);
        let began = Instant::now();
        assert_eq!(ask().await.error.as_deref(), Some(LOOK_AGAIN));
        assert!(began.elapsed() < Duration::from_millis(400), "{:?}", began.elapsed());
        let user = async {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if closes {
                after_inputs(&sock, 0, with_popup(Some(None)));
            }
        };
        let began = Instant::now();
        let (reply, ()) = tokio::join!(ask(), user);
        assert_eq!((reply.error.as_deref(), batches(&seen).len()), (Some(if closes { LOOK_AGAIN } else { MENU_OF_ANOTHER }), 0), "{closes}");
        if closes {
            // a key goes out only where it is known that no control has the keyboard
            describe_screen(Some(screen(vec![element("Ver detalhes", 20.0, 80.0, false)])));
            let reply = ask().await;
            assert_eq!((reply.error.as_deref(), batches(&seen).len()), (None, 1), "one look, and it goes on");
            describe_screen(None);
        }
        if !closes {
            assert!(began.elapsed() >= Duration::from_millis(600), "{:?}", began.elapsed());
            // only once for each menu
            let began = Instant::now();
            assert_eq!(ask().await.error.as_deref(), Some(MENU_OF_ANOTHER));
            assert!(began.elapsed() < Duration::from_millis(400), "{:?}", began.elapsed());
        }
    }
    // a stop ends the wait
    let (sock, _) = fake_comp_showing("menu-reads-stop", "ok", vec![Some(with_popup(Some(Some("2"))))]);
    let shared = acting(&sock);
    dispatch_request(act(vec![key("Down")]), &shared).await;
    let began = Instant::now();
    let asks = dispatch_request(act(vec![key("Down")]), &shared);
    let stops = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        shared.lock().await.halt_motion();
    };
    let (reply, ()) = tokio::join!(asks, stops);
    assert!(!reply.ok && began.elapsed() < Duration::from_millis(500), "{:?} {:?}", began.elapsed(), reply.error);
}

/// R-INSTALA, E-m3: after an app was opened, a menu that turns up is of whoever opened it.
#[test]
fn a_menu_is_taken_for_seen_only_from_the_beginning_of_a_request() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::a_menu_is_taken_for_seen_only_from_the_beginning_of_a_request", a_menu_is_taken_for_seen_only_from_the_beginning_of_a_request_now);
}

async fn a_menu_is_taken_for_seen_only_from_the_beginning_of_a_request_now() {
    let (sock, seen) = fake_comp_showing("menu-adopted", "ok", vec![Some(with_popup(Some(Some("2"))))]);
    let shared = acting(&sock);
    {
        let mut st = shared.lock().await;
        (st.looked, st.looked_under) = (None, None);
    }
    a_picture();
    assert!(dispatch_request(a_look(), &shared).await.ok);
    let reply = dispatch_request(act(vec![key("Escape")]), &shared).await;
    assert_eq!((reply.ok, batches(&seen).len()), (false, 0), "{:?}", reply.error);
}

/// R-INSTALA, P1: what was meant for the menu, or for the launcher, does not go to the window underneath.
#[test]
fn a_key_for_what_was_over_the_window_does_not_fall_on_it_once_that_is_gone() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::a_key_for_what_was_over_the_window_does_not_fall_on_it_once_that_is_gone", a_key_for_what_was_over_the_window_does_not_fall_on_it_once_that_is_gone_now);
}

async fn a_key_for_what_was_over_the_window_does_not_fall_on_it_once_that_is_gone_now() {
    let text = json!({ "type": "type", "text": "firefox" });
    // a menu of the window itself, and a layer: no window in front, and no menu told of either
    for (name, over) in [("menu", with_popup(Some(Some("1")))), ("layer", between())] {
        for (what, step) in [("enter", key("Enter")), ("delete", key("Delete")), ("text", text.clone())] {
            for looks in [true, false] {
                let name = format!("fell-{name}-{what}-{looks}");
                let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(with_popup(Some(None)))]);
                let shared = acting(&sock);
                a_picture();
                assert!(dispatch_request(a_look(), &shared).await.ok);
                after_inputs(&sock, 0, over.clone());
                if looks {
                    assert!(dispatch_request(a_look(), &shared).await.ok);
                } else {
                    // it asks once more for what a menu held back
                    assert!(!dispatch_request(act(vec![step.clone()]), &shared).await.ok);
                }
                after_inputs(&sock, 0, with_popup(Some(None)));
                let reply = dispatch_request(act(vec![step.clone()]), &shared).await;
                assert_eq!((reply.error.as_deref(), batches(&seen).len()), (Some(LOOK_AGAIN), 0), "{name}");
            }
        }
    }
}

/// R-INSTALA, Q1 and Q2: a menu of another app held a step back, and the user closed it. What the model asks for next goes
/// out only after a look, whatever came between.
#[test]
fn nothing_goes_by_the_keyboard_without_a_look_after_a_menu_of_another_app() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::nothing_goes_by_the_keyboard_without_a_look_after_a_menu_of_another_app", nothing_goes_by_the_keyboard_without_a_look_after_a_menu_of_another_app_now);
}

async fn nothing_goes_by_the_keyboard_without_a_look_after_a_menu_of_another_app_now() {
    let text = json!({ "type": "type", "text": "Reunião" });
    let of_step = |sent: &str| sent.contains("type_text") || sent.contains("key");
    for between_them in ["nothing", "a click held", "an app opened", "another window focused", "a picture"] {
        for (what, step) in [("enter", key("Enter")), ("text", text.clone())] {
            let name = format!("no-look-{}-{what}", between_them.replace(' ', "-"));
            // lume-comp takes no click for this one, as while a menu holds the pointer
            let named = |mut now: WmState| {
                if between_them == "a click held" {
                    now.windows[0].id = "grabbed".into();
                    now.focused_window = now.focused_window.map(|_| "grabbed".into());
                }
                now
            };
            let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(named(with_popup(Some(None))))]);
            let shared = acting(&sock);
            a_picture();
            assert!(dispatch_request(a_look(), &shared).await.ok, "{name}");
            after_inputs(&sock, 0, named(with_popup(Some(Some("2")))));
            let first = if between_them == "a click held" { json!({ "type": "click", "x": 200, "y": 200 }) } else { step.clone() };
            let held = dispatch_request(act(vec![first]), &shared).await;
            assert!([FRONT_CHANGED, LOOK_AGAIN].contains(&held.error.as_deref().unwrap_or_default()), "{name}: {held:?}");
            match between_them {
                "an app opened" => {
                    let (open, pid) = an_app(&shared, &name).await;
                    let opened = dispatch_request(open, &shared).await;
                    assert!(opened.ok, "{name}: {:?}", opened.error);
                    running(&pid).await;
                }
                "another window focused" => {
                    let focused = dispatch_request(focus_on("2"), &shared).await;
                    assert!(focused.ok, "{name}: {:?}", focused.error);
                }
                "a picture" => {
                    // the launcher is over it by now, and the fast way takes its picture with no other word
                    after_inputs(&sock, 0, between());
                    refresh_windows(&shared).await;
                    let mut st = shared.lock().await;
                    st.last_capture.as_mut().unwrap().captured_at = Instant::now();
                }
                _ => {}
            }
            after_inputs(&sock, 0, named(with_popup(Some(None))));
            let reply = dispatch_request(act(vec![step.clone()]), &shared).await;
            assert_eq!(reply.error.as_deref(), Some(LOOK_AGAIN), "{name}");
            assert!(!batches(&seen).iter().any(|sent| of_step(sent)), "{name}: {:?}", batches(&seen));
        }
    }
}

/// N2: whoever opens a menu in another window mostly goes on there.
#[test]
fn a_menu_of_another_window_that_leaves_that_one_in_front_gets_no_key() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::a_menu_of_another_window_that_leaves_that_one_in_front_gets_no_key", a_menu_of_another_window_that_leaves_that_one_in_front_gets_no_key_now);
}

async fn a_menu_of_another_window_that_leaves_that_one_in_front_gets_no_key_now() {
    let (sock, seen) = fake_comp_showing("menu-there", "ok", vec![Some(with_popup(Some(Some("2"))))]);
    let shared = acting(&sock);
    assert_eq!(dispatch_request(act(vec![key("Down")]), &shared).await.error.as_deref(), Some(LOOK_AGAIN));
    let mut there = with_popup(Some(None));
    no_keyboard(&mut there);
    there.focused_window = Some("2".into());
    there.windows[1].focused = true;
    after_inputs(&sock, 0, there);
    let reply = dispatch_request(act(vec![key("Down")]), &shared).await;
    assert_eq!((reply.error.as_deref(), batches(&seen).len()), (Some(LOOK_AGAIN), 0));
}

/// P4: the model looked, and clicks in the window of that menu. Nobody waits for the menu to close then.
#[test]
fn a_click_in_the_window_of_the_menu_does_not_wait_for_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::a_click_in_the_window_of_the_menu_does_not_wait_for_it", a_click_in_the_window_of_the_menu_does_not_wait_for_it_now);
}

async fn a_click_in_the_window_of_the_menu_does_not_wait_for_it_now() {
    let (sock, seen) = fake_comp_showing("menu-meant", "ok", vec![Some(with_popup(Some(Some("2"))))]);
    let shared = acting(&sock);
    assert_eq!(dispatch_request(act(vec![key("Down")]), &shared).await.error.as_deref(), Some(LOOK_AGAIN));
    let click = ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "x": 900, "y": 200 })], reason: None, coord_space: Some("global".into()) };
    let began = Instant::now();
    let reply = dispatch_request(click, &shared).await;
    assert!(reply.ok && batches(&seen).len() == 1, "{:?}", reply.error);
    assert!(began.elapsed() < Duration::from_millis(550), "{:?}", began.elapsed());
}

/// Every action that is input: each of them has to meet every rule about input.
fn each_input<'a>(ops: &'a [DiveInputOp], only: &'a Pinned, seen: &'a crate::actions::Seen) -> [(&'static str, Action<'a>); 3] {
    [("input", Action::Input { ops, only }), ("aim", Action::Aim { ops, only }), ("seen", Action::Seen { ops, only, seen, yes: None })]
}

/// A click, a key and a text.
fn each_kind() -> [(&'static str, Vec<DiveInputOp>); 3] {
    [("click", a_click()), ("key", press(&["Down"])), ("text", vec![DiveInputOp::TypeText { text: "oi".into() }])]
}

#[test]
fn no_input_of_any_kind_goes_to_a_window_that_is_not_of_the_request() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::no_input_of_any_kind_goes_to_a_window_that_is_not_of_the_request", no_input_of_any_kind_goes_to_a_window_that_is_not_of_the_request_now);
}

async fn no_input_of_any_kind_goes_to_a_window_that_is_not_of_the_request_now() {
    let (sock, _) = fake_comp_showing("each-input-elsewhere", "ok", vec![Some(showing(&["1", "2"], Some("1")))]);
    let shared = acting(&sock);
    shared.lock().await.config.claude_bin = Some(FakeCli::mute("each-input-elsewhere").bin);
    turn_that_waits(&shared).await;
    // The controls may be there before the request has read the window that it began in.
    while shared.lock().await.looks < 2 {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    let epoch = shared.lock().await.turn_gen;
    after_inputs(&sock, 0, showing(&["2"], Some("2")));
    {
        let mut st = shared.lock().await;
        st.puts_away("1");
        st.acts(Brings::Any);
        update_wm_state(&mut st, showing(&["2"], Some("2")));
    }
    let (only, seen) = (Pinned::anywhere("2"), crate::actions::Seen::of("2"));
    let admitted = async |action: &Action<'_>| in_task(epoch, Brake::admit(&shared, action)).await.map(|_| ());
    for (kind, ops) in &each_kind() {
        for (way, action) in each_input(ops, &only, &seen) {
            assert_eq!(admitted(&action).await, Err(GO_FIRST.into()), "{kind}, {way}");
        }
    }
    // it went there on purpose, and what was decided on the window that is gone is not for this one
    shared.lock().await.goes_to("2");
    for (kind, ops) in &each_kind() {
        for (way, action) in each_input(ops, &only, &seen) {
            assert_eq!(admitted(&action).await, Err(LOOK_AGAIN.into()), "{kind}, {way}");
        }
    }
    // once it saw the window, as going there shows it, the same ones pass
    shared.lock().await.shows(Some("2".into()));
    for (kind, ops) in &each_kind() {
        for (way, action) in each_input(ops, &only, &seen).into_iter().skip(1) {
            assert_eq!(admitted(&action).await, Ok(()), "{kind}, {way}");
        }
    }
}

#[test]
fn no_click_of_any_kind_goes_into_a_menu_that_the_app_does_not_list() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::no_click_of_any_kind_goes_into_a_menu_that_the_app_does_not_list", no_click_of_any_kind_goes_into_a_menu_that_the_app_does_not_list_now);
}

async fn no_click_of_any_kind_goes_into_a_menu_that_the_app_does_not_list_now() {
    let (ops, looked) = (a_click(), crate::actions::Seen::of("1"));
    let only = pin(&ops);
    for (way, action) in each_input(&ops, &only, &looked) {
        let (sock, _) = fake_comp_showing(&format!("each-input-menu-{way}"), "ok", vec![Some(with_popup(Some(Some("1"))))]);
        let shared = acting(&sock);
        shared.lock().await.popup_rule = true;
        describe_screen(Some(screen(vec![element("Salvar", 20.0, 80.0, false)])));
        MENUS_TOLD.take();
        assert_eq!(Brake::admit(&shared, &action).await.map(|_| ()), Err(MENU_OPEN.into()), "{way}");
        assert_eq!(MENUS_TOLD.take(), [(Some(true), Some("click"))], "{way}: the trace says it");
        describe_screen(None);
    }
}

#[test]
fn every_input_waits_for_the_menu_that_an_escape_is_to_close() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::every_input_waits_for_the_menu_that_an_escape_is_to_close", every_input_waits_for_the_menu_that_an_escape_is_to_close_now);
}

async fn every_input_waits_for_the_menu_that_an_escape_is_to_close_now() {
    let looked = crate::actions::Seen::of("1");
    for (kind, ops) in &each_kind() {
        let only = pin(ops);
        for (way, action) in each_input(ops, &only, &looked) {
            let (sock, _) = fake_comp_showing(&format!("each-input-escape-{kind}-{way}"), "ok", vec![Some(with_popup(Some(Some("1"))))]);
            let shared = acting(&sock);
            shared.lock().await.escaped = crate::brake::Escaped::Just;
            let began = Instant::now();
            assert_eq!(soon(Brake::admit(&shared, &action)).await.map(|_| ()), Err(MENU_STAYED.into()), "{kind}, {way}");
            assert!(began.elapsed() >= MENU_GONE_WITHIN, "{kind}, {way}: it had its time to close");
        }
    }
}

/// What looks a last time before it goes out ([`crate::actions::gate`]) knows of the menu as the brake does: it took the
/// Escape for one that came after another window did.
#[test]
fn an_escape_passes_the_last_look_for_the_menu_of_its_own_window_alone() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::an_escape_passes_the_last_look_for_the_menu_of_its_own_window_alone", an_escape_passes_the_last_look_for_the_menu_of_its_own_window_alone_now);
}

async fn an_escape_passes_the_last_look_for_the_menu_of_its_own_window_alone_now() {
    let escape = || press(&["Escape"]);
    for (name, of, ops, goes) in [
        ("own", "1", escape(), true),
        ("own-esc", "1", press(&["esc"]), true),
        ("another", "2", escape(), false),
        ("gone", "9", escape(), false),
        ("with-shift", "1", press(&["shift", "Escape"]), false),
        ("another-key", "1", press(&["Down"]), false),
        ("and-more", "1", [escape(), press(&["Down"])].concat(), false),
        ("and-a-text", "1", [escape(), vec![DiveInputOp::TypeText { text: "oi".into() }]].concat(), false),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("last-look-{name}"), "ok", vec![Some(with_popup(Some(Some(of))))]);
        let shared = acting(&sock);
        let only = Pinned::anywhere("1");
        // each by itself: neither may lean on the other
        let looked = crate::actions::gate(&shared, &ops, &only, false).await;
        assert_eq!(looked.is_ok(), goes, "{name}, the look: {:?}", looked.err());
        let braked = Brake::admit(&shared, &Action::Aim { ops: &ops, only: &only }).await;
        assert_eq!(braked.is_ok(), goes, "{name}, the brake: {:?}", braked.err());
        let sent = dispatch_to(&shared, &ops, &only).await;
        assert_eq!((sent.is_ok(), inputs(&seen)), (goes, usize::from(goes)), "{name}: {sent:?}");
    }
}

/// Another window is in front of the one that had the menu, which would get the Escape: lume-comp tells of no menu then, and
/// it is the same if it still did.
#[test]
fn no_escape_goes_out_once_another_window_is_in_front_of_the_menu() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::no_escape_goes_out_once_another_window_is_in_front_of_the_menu", no_escape_goes_out_once_another_window_is_in_front_of_the_menu_now);
}

async fn no_escape_goes_out_once_another_window_is_in_front_of_the_menu_now() {
    let menu = || with_popup(Some(Some("1")));
    let (escape, only) = (press(&["Escape"]), Pinned::anywhere("1"));
    for (told, of) in [("no-menu", None), ("menu", Some("1"))] {
        let taken = || {
            let mut now = with_popup(Some(of));
            now.focused_window = Some("2".into());
            now.windows[0].focused = false;
            now.windows[1].focused = true;
            now
        };
        for (name, screens, looks) in [("before", vec![Some(taken())], false), ("in-between", vec![Some(menu()), Some(taken())], true)] {
            let (sock, seen) = fake_comp_showing(&format!("menu-taken-{told}-{name}"), "ok", screens);
            let shared = acting(&sock);
            if looks {
                // it was all right when it was asked for
                assert!(Brake::admit(&shared, &Action::Aim { ops: &escape, only: &only }).await.is_ok(), "{told}, {name}");
            }
            assert_eq!(crate::actions::gate(&shared, &escape, &only, false).await.err().as_deref(), Some(FRONT_CHANGED), "{told}, {name}, the look");
            assert_eq!(Brake::admit(&shared, &Action::Aim { ops: &escape, only: &only }).await.err().as_deref(), Some(FRONT_CHANGED), "{told}, {name}, the brake");
            assert_eq!((dispatch_to(&shared, &escape, &only).await, inputs(&seen)), (Err(FRONT_CHANGED.into()), 0), "{told}, {name}");
        }
        // and it comes while the Escape is on its way to the last look
        let (sock, seen) = fake_comp_showing(&format!("menu-taken-{told}-on-the-way"), "ok", vec![Some(menu()), Some(taken())]);
        assert_eq!((dispatch_to(&acting(&sock), &escape, &only).await, inputs(&seen)), (Err(FRONT_CHANGED.into()), 0), "{told}");
    }
}

/// The Dive still sees the menu, and lume-comp, which looks at the keyboard before the key, turns the Escape down: nothing
/// went out, and nobody is told that the menu closed.
#[test]
fn an_escape_that_lume_comp_turns_down_closed_no_menu() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::an_escape_that_lume_comp_turns_down_closed_no_menu", an_escape_that_lume_comp_turns_down_closed_no_menu_now);
}

async fn an_escape_that_lume_comp_turns_down_closed_no_menu_now() {
    let late = || {
        let mut now = with_popup(Some(Some("menu-elsewhere")));
        now.windows[0].id = "menu-elsewhere".into();
        now
    };
    let (sock, seen) = fake_comp_showing("menu-elsewhere", "ok", vec![Some(late())]);
    let shared = acting(&sock);
    let before = shared.lock().await.sent();
    let refused = dispatch_to(&shared, &press(&["Escape"]), &Pinned::anywhere("menu-elsewhere")).await;
    let said = "lume-comp input batch rejected: refused: the target window has no keyboard focus";
    assert_eq!(refused, Err(said.to_string()));
    assert_eq!(inputs(&seen), 1, "lume-comp was asked, and it is the one that said no");
    assert_eq!(shared.lock().await.sent(), before);
    assert!(shared.lock().await.escaped == crate::brake::Escaped::No, "nobody waits for a menu to close after it");
    // and what the model is told
    shared.lock().await.looks_at(Some("menu-elsewhere".into()));
    let report = run_steps(&shared, &[key("Escape")], None, None, Actor::Agent, None).await;
    assert!(!report.ok() && report.done.is_empty(), "{report:?}");
    assert_eq!((report.error.as_deref(), &report.fates[..], inputs(&seen)), (Some(said), &[Fate::Refused][..], 2), "{report:?}");
    assert_eq!(shared.lock().await.sent(), before);
}

/// While the Escape is on its way that window became one that is left alone: this is what is said, and not that another came.
#[test]
fn an_escape_that_is_turned_down_with_its_menu_open_says_the_reason() {
    crate::daemon::tests::stack::stays_within("daemon::tests::hidden_menu::an_escape_that_is_turned_down_with_its_menu_open_says_the_reason", an_escape_that_is_turned_down_with_its_menu_open_says_the_reason_now);
}

async fn an_escape_that_is_turned_down_with_its_menu_open_says_the_reason_now() {
    let mut private = with_popup(Some(Some("1")));
    private.windows[0].app_id = "org.keepassxc.KeePassXC".into();
    let own = input_target(&private, &DiveConfig::default(), &press(&["Escape"])).unwrap_err();
    // the look before the controls sees the menu as it was, and one of those after it the other
    let (sock, seen) = fake_comp_showing("last-look-reason", "ok", vec![Some(with_popup(Some(Some("1")))), Some(private)]);
    let shared = acting(&sock);
    assert_eq!(dispatch_to(&shared, &press(&["Escape"]), &Pinned::anywhere("1")).await, Err(own));
    assert_eq!(inputs(&seen), 0);
}
