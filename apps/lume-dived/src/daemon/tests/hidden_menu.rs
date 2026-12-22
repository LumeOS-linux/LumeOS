// SPDX-License-Identifier: GPL-3.0-or-later
//! A menu that has the keyboard and that the app does not list ([`crate::brake::POPUP_RULE`]).

use super::*;
use crate::actions::{MENU_OF_ANOTHER, MENU_OPEN, MENU_STAYED};
use crate::actions::tests::{MENUS_ASKED, describe_screen};
use crate::brake::{MENU_GONE_WITHIN, MENUS_TOLD, POPUP_RULE};
use crate::scene::tests::{element, entry};
use crate::scene::{Element, Scene};

fn screen(elements: Vec<Element>) -> Scene {
    let mut screen = Scene::empty(1, in_front(&alone("1", "firefox", PLACE)), "");
    screen.elements = elements.into_iter().zip(1..).map(|(e, id)| Element { id, ..e }).collect();
    screen
}

/// `None`: lume-comp does not tell.
fn with_popup(of: Option<Option<&str>>) -> WmState {
    WmState { popup_window: of.map(|of| of.map(String::from)), ..alone("1", "firefox", PLACE) }
}

fn press(keys: &[&str]) -> Vec<DiveInputOp> {
    vec![DiveInputOp::KeyCombo { keys: keys.iter().map(|k| (*k).to_string()).collect() }]
}

#[test]
fn it_is_off_and_no_setting_turns_it_on() {
    let config = serde_json::from_str::<DiveConfig>(r#"{"enabled": true, "popup_rule": true}"#).unwrap();
    assert_eq!((POPUP_RULE, SharedState::new(config, broadcast::channel(4).0).popup_rule), (false, false));
}

#[tokio::test]
async fn a_menu_that_the_app_does_not_list_gets_nothing_once_the_rule_is_on() {
    let click = || vec![DiveInputOp::PointerClick { x: Some(100.0), y: Some(100.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
    let text = || vec![DiveInputOp::TypeText { text: "segredo".into() }];
    let hover = || vec![DiveInputOp::PointerMoveAbs { x: 100.0, y: 100.0 }];
    let bare = || screen(vec![element("Salvar", 20.0, 80.0, false)]);
    let menu = || screen(vec![element("Salvar", 20.0, 80.0, false), entry("Reload", 24.0, 88.0)]);
    // what is sent, whose menu has the keyboard, what the app lists, and what goes into a menu
    let cases = [
        ("click", click(), Some("1"), bare(), Some("click")),
        ("key", press(&["Down"]), Some("1"), bare(), Some("key")),
        ("escape-and-more", press(&["ctrl", "Escape"]), Some("1"), bare(), Some("key")),
        ("text", text(), Some("1"), bare(), Some("text")),
        ("escape", press(&["Escape"]), Some("1"), bare(), None),
        ("hover", hover(), Some("1"), bare(), None),
        ("listed", click(), Some("1"), menu(), Some("click")),
        ("listed-text", text(), Some("1"), menu(), Some("text")),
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
            let refused = on && says.is_some() && !screen.menu_open();
            (MENUS_TOLD.take(), MENUS_ASKED.take());
            let sent = dispatch_to(&shared, ops, &Pinned::anywhere("1")).await;
            assert_eq!(sent, if refused { Err(MENU_OPEN.to_string()) } else { Ok("lume-comp") }, "{name}");
            assert_eq!(inputs(&seen), usize::from(!refused), "{name}");
            assert_eq!(shared.lock().await.front.acted.is_none(), refused, "{name}: what is turned down is no act");
            let menu = (*of != Some("untold")).then_some(of.is_some());
            assert_eq!(MENUS_TOLD.take(), [(menu, *says)], "{name}: the trace says it, on or off");
            assert_eq!(MENUS_ASKED.take(), usize::from(on && says.is_some()), "{name}: off, the app is asked nothing");
            describe_screen(None);
        }
    }
    // an app that says nothing of its screen
    for on in [false, true] {
        let (sock, seen) = fake_comp_showing(&format!("hidden-mute-{on}"), "ok", vec![Some(with_popup(Some(Some("1"))))]);
        let shared = acting(&sock);
        shared.lock().await.popup_rule = on;
        assert_eq!(dispatch_to(&shared, &click(), &Pinned::anywhere("1")).await.is_ok(), !on);
        assert_eq!((inputs(&seen), MENUS_ASKED.take()), (usize::from(!on), usize::from(on)));
    }
}

#[tokio::test]
async fn whose_menu_it_is_comes_from_the_snapshot_before_the_input_and_not_from_the_subscription() {
    let click = vec![DiveInputOp::PointerClick { x: Some(100.0), y: Some(100.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
    for (name, heard, now) in [("late", None, Some("1")), ("gone", Some("1"), None)] {
        let (sock, seen) = fake_comp_showing(&format!("hidden-news-{name}"), "ok", vec![Some(with_popup(Some(now)))]);
        let shared = acting(&sock);
        {
            let mut st = shared.lock().await;
            st.popup_rule = true;
            hear(&mut st, DiveStreamEvent::State(with_popup(Some(heard))));
        }
        assert_eq!(dispatch_to(&shared, &click, &Pinned::anywhere("1")).await.is_ok(), now.is_none(), "{name}");
        assert_eq!((inputs(&seen), snapshots(&seen)), (usize::from(now.is_none()), 1), "{name}");
    }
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
#[tokio::test]
async fn what_comes_after_an_escape_waits_until_the_menu_is_gone() {
    let (open, none) = (|| Some(with_popup(Some(Some("1")))), || Some(with_popup(Some(None))));
    let escape = || press(&["Escape"]);
    // the screen at each question, what goes out, how each ends, and how often lume-comp is asked
    for (name, screens, steps, ends, asked) in [
        ("closes", vec![open(), open(), open(), none()], vec![escape(), a_click()], vec![true, true], 4),
        ("text", vec![open(), open(), none()], vec![escape(), vec![DiveInputOp::TypeText { text: "oi".into() }]], vec![true, true], 3),
        ("over-another", vec![open(), Some(with_popup(Some(Some("2")))), none()], vec![escape(), a_click()], vec![true, true], 3),
        ("hover", vec![open(), open(), none()], vec![escape(), vec![DiveInputOp::PointerMoveAbs { x: 9.0, y: 9.0 }]], vec![true, true], 3),
        // nobody waits for nothing
        ("no-menu", vec![none()], vec![escape(), a_click()], vec![true, true], 2),
        ("untold", vec![Some(with_popup(None))], vec![escape(), a_click()], vec![true, true], 2),
        ("no-escape", vec![open()], vec![press(&["Down"]), a_click()], vec![true, true], 2),
        ("escape-again", vec![open()], vec![escape(), escape()], vec![true, true], 2),
        // once it is gone, the menu that a click opens is another one
        ("another-menu", vec![open(), none(), open()], vec![escape(), a_click(), a_click()], vec![true, true, true], 3),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("escape-{name}"), "ok", screens);
        let shared = acting(&sock);
        let mut ended = Vec::new();
        for step in &steps {
            ended.push(dispatch_to(&shared, step, &Pinned::anywhere("1")).await.is_ok());
        }
        assert_eq!((ended, snapshots(&seen)), (ends, asked), "{name}");
        assert_eq!(inputs(&seen), steps.len(), "{name}");
    }
}

#[tokio::test]
async fn until_a_menu_that_an_escape_did_not_close_is_gone_only_another_escape_goes_out() {
    let (sock, seen) = fake_comp_showing("escape-stays", "ok", vec![Some(with_popup(Some(Some("1"))))]);
    let shared = acting(&sock);
    let window = Pinned::anywhere("1");
    dispatch_to(&shared, &press(&["Escape"]), &window).await.unwrap();
    let began = Instant::now();
    assert_eq!(dispatch_to(&shared, &a_click(), &window).await, Err(MENU_STAYED.into()));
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
    assert!(in_plain_words(MENU_STAYED).contains("menu continua aberto"));
    // another Escape goes out, and this one closes it
    dispatch_to(&shared, &press(&["Escape"]), &window).await.unwrap();
    after_inputs(&sock, 2, with_popup(Some(None)));
    dispatch_to(&shared, &a_click(), &window).await.unwrap();
    assert_eq!(inputs(&seen), 3);
}

#[tokio::test]
async fn a_menu_that_stayed_holds_nothing_back_once_it_is_gone() {
    // the user closes it, or lume-comp does not tell any more
    for (name, then) in [("gone", Some(None)), ("untold", None)] {
        let (sock, seen) = fake_comp_showing(&format!("escape-then-{name}"), "ok", vec![Some(with_popup(Some(Some("1"))))]);
        let shared = acting(&sock);
        let window = Pinned::anywhere("1");
        dispatch_to(&shared, &press(&["Escape"]), &window).await.unwrap();
        assert_eq!(dispatch_to(&shared, &a_click(), &window).await, Err(MENU_STAYED.into()), "{name}");
        after_inputs(&sock, 1, with_popup(then));
        assert!(dispatch_to(&shared, &a_click(), &window).await.is_ok(), "{name}");
        assert_eq!(inputs(&seen), 2, "{name}");
    }
}

#[tokio::test]
async fn a_stop_does_not_wait_for_a_menu_to_close() {
    let (sock, seen) = fake_comp_showing("escape-stop", "ok", vec![Some(with_popup(Some(Some("1"))))]);
    let shared = acting(&sock);
    dispatch_to(&shared, &press(&["Escape"]), &Pinned::anywhere("1")).await.unwrap();
    let epoch = task_gen(&shared).await;
    let click = tokio::spawn({
        let shared = Arc::clone(&shared);
        in_task(epoch, async move { dispatch_to(&shared, &a_click(), &Pinned::anywhere("1")).await })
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

/// Asks for an Escape and `then`, in one act or in two, and gives back how the last one ended.
async fn escape_and(shared: &Arc<Mutex<SharedState>>, then: &Value, in_one: bool) -> DaemonReply {
    let act = |steps: Vec<Value>| ClientRequest::McpSteps { steps, reason: None, coord_space: Some("capture".into()) };
    let escape = json!({ "type": "key", "key": "Escape" });
    a_picture();
    assert!(dispatch_request(a_look(), shared).await.ok);
    if in_one {
        return dispatch_request(act(vec![escape, then.clone()]), shared).await;
    }
    let first = dispatch_request(act(vec![escape]), shared).await;
    assert!(first.ok, "{:?}", first.error);
    dispatch_request(act(vec![then.clone()]), shared).await
}

/// The user opened it, by hand, while the Dive went through its steps.
#[tokio::test]
async fn a_menu_of_another_window_holds_back_what_comes_after_an_escape() {
    for (gesture, step) in gestures() {
        for in_one in [true, false] {
            for from in [Some(None), Some(Some("1"))] {
                let name = format!("escape-another-{gesture}-{in_one}-{}", from.flatten().is_some());
                let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(with_popup(from))]);
                after_inputs(&sock, 1, with_popup(Some(Some("2"))));
                let shared = acting(&sock);
                let reply = escape_and(&shared, &step, in_one).await;
                assert!(!reply.ok && reply.error.as_ref().is_some_and(|why| why.contains(MENU_OF_ANOTHER)), "{name}: {:?}", reply.error);
                assert_eq!(batches(&seen).len(), 1, "{name}: only the Escape");
                // and once the user is done with it, the Dive goes on
                after_inputs(&sock, 1, with_popup(Some(None)));
                assert!(dispatch_to(&shared, &a_click(), &Pinned::anywhere("1")).await.is_ok(), "{name}");
            }
        }
    }
    assert_eq!(proof::fate_of_failure(MENU_OF_ANOTHER, false), Fate::Refused, "nobody tries again over the menu of the user");
    assert!(in_plain_words(MENU_OF_ANOTHER).contains("menu aberto em outra janela; feche-o"));
}

fn batches(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<String> {
    sent(seen).iter().map(|r| r["ops"].to_string()).filter(|ops| ops != "[]").collect()
}

#[tokio::test]
async fn whatever_is_asked_after_an_escape_goes_out_by_itself_once_the_menu_is_gone() {
    for (gesture, step) in gestures() {
        for in_one in [true, false] {
            let name = format!("escape-then-{gesture}-{in_one}");
            let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(with_popup(Some(Some("1"))))]);
            let shared = acting(&sock);
            let closes = async {
                until_sent(&seen, 1).await;
                tokio::time::sleep(Duration::from_millis(200)).await;
                let before = batches(&seen);
                after_inputs(&sock, 1, with_popup(Some(None)));
                before
            };
            let (reply, before) = tokio::join!(escape_and(&shared, &step, in_one), closes);
            assert_eq!(before.len(), 1, "{name}: the menu is there, and {before:?} went out");
            assert!(reply.ok, "{name}: {:?}", reply.error);
            let all = batches(&seen);
            assert!(all.len() > 1 && all[0].contains("Escape"), "{name}: {all:?}");
            assert!(!all[1..].iter().any(|ops| ops.contains("Escape")), "{name}: {all:?}");
        }
    }
}

#[tokio::test]
async fn nothing_that_is_asked_after_an_escape_goes_out_or_is_said_to_be_done_while_the_menu_stays() {
    for (gesture, step) in gestures() {
        for in_one in [true, false] {
            let name = format!("escape-stays-{gesture}-{in_one}");
            let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(with_popup(Some(Some("1"))))]);
            let reply = escape_and(&acting(&sock), &step, in_one).await;
            assert!(!reply.ok && reply.error.as_ref().is_some_and(|why| why.contains(MENU_STAYED)), "{name}: {:?}", reply.error);
            assert_eq!(batches(&seen).len(), 1, "{name}: only the Escape");
        }
    }
}

#[tokio::test]
async fn an_escape_never_shares_a_batch() {
    let (sock, seen) = fake_comp_showing("escape-shares", "ok", vec![Some(with_popup(Some(None)))]);
    let shared = acting(&sock);
    for ops in [[press(&["Escape"]), a_click()].concat(), [a_click(), press(&["esc"])].concat(), [press(&["Escape"]), press(&["Escape"])].concat()] {
        assert_eq!(dispatch_to(&shared, &ops, &Pinned::anywhere("1")).await, Err(ESCAPE_ALONE.into()), "{ops:?}");
    }
    assert_eq!(inputs(&seen), 0);
}
