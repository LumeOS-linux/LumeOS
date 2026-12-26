// SPDX-License-Identifier: GPL-3.0-or-later
//! A right click that the app did not confirm, or that got no answer ([`SharedState::menu_in_doubt`]). With the program stuck, its menu opens
//! where the mouse of the user is once it goes on, so until the request ends nothing but Escape goes to that window.

use super::*;
use crate::actions::{Actor, Seen, run_steps};
use crate::brake::{Action, Brake, Touch};

const SLOW: &str = "slow-menu";

/// The slow app in front, and another window beside it. With `menu` its menu is open and has the keyboard.
fn windows(menu: bool) -> WmState {
    let mut now = alone(SLOW, "gimp", PLACE);
    now.windows.push(window("2", "firefox", (800, 0, 400, 600), false));
    if menu {
        now.focused_window = None;
        now.windows[0].focused = false;
    }
    WmState { popup_window: Some(menu.then(|| SLOW.into())), ..now }
}

fn click(x: f64, button: lume_wm::DiveMouseButton) -> Vec<DiveInputOp> {
    vec![DiveInputOp::PointerClick { x: Some(x), y: Some(200.0), button, count: 1 }]
}

fn right() -> Vec<DiveInputOp> {
    click(200.0, lume_wm::DiveMouseButton::Right)
}

fn left() -> Vec<DiveInputOp> {
    click(260.0, lume_wm::DiveMouseButton::Left)
}

fn escape() -> Vec<DiveInputOp> {
    vec![DiveInputOp::KeyCombo { keys: vec!["Escape".into()] }]
}

/// Whatever the Dive can send a window, but Escape alone.
fn all_else() -> [(&'static str, Vec<DiveInputOp>); 7] {
    let key = |key: &str| DiveInputOp::KeyCombo { keys: vec![key.into()] };
    [
        ("click", left()),
        ("right again", right()),
        ("move", vec![DiveInputOp::PointerMoveAbs { x: 260.0, y: 200.0 }]),
        ("scroll", vec![DiveInputOp::PointerMoveAbs { x: 260.0, y: 200.0 }, DiveInputOp::PointerScroll { dx: 0.0, dy: 60.0 }]),
        ("key", vec![key("Return")]),
        ("escape and more", vec![key("Escape"), key("Return")]),
        ("text", vec![DiveInputOp::TypeText { text: "oi".into() }]),
    ]
}

/// What has a point goes to the window under it, and the rest to the one with the keyboard.
fn on(id: &str, ops: &[DiveInputOp]) -> Pinned {
    Pinned { in_front: first_point(ops).is_none(), ..Pinned::anywhere(id) }
}

async fn now_is(shared: &Arc<Mutex<SharedState>>) -> u64 {
    shared.lock().await.halt.load(Ordering::Acquire)
}

/// A request that sent the right click and was told that nobody knows what became of it.
async fn in_doubt(name: &str) -> (std::path::PathBuf, Arc<Mutex<SharedState>>, Arc<std::sync::Mutex<Vec<Value>>>, u64) {
    let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(windows(false))]);
    let shared = acting(&sock);
    agrees_once(&shared, SLOW).await;
    let request = now_is(&shared).await;
    assert_eq!(in_task(request, dispatch_to(&shared, &right(), &on(SLOW, &right()))).await, Err(UNCONFIRMED.into()), "{name}");
    assert_eq!(inputs(&seen), 1, "{name}");
    (sock, shared, seen, request)
}

#[test]
fn nothing_but_escape_goes_to_a_window_whose_menu_may_be_anywhere() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menu_in_doubt::nothing_but_escape_goes_to_a_window_whose_menu_may_be_anywhere", nothing_but_escape_goes_to_a_window_whose_menu_may_be_anywhere_now);
}

async fn nothing_but_escape_goes_to_a_window_whose_menu_may_be_anywhere_now() {
    for (gesture, ops) in all_else() {
        for menu in [false, true] {
            let name = format!("doubt-{}-{menu}", gesture.replace(' ', "-"));
            let (sock, shared, seen, request) = in_doubt(&name).await;
            after_inputs(&sock, 1, windows(menu));
            let said = in_task(request, dispatch_to(&shared, &ops, &on(SLOW, &ops))).await;
            assert_eq!((said, inputs(&seen)), (Err(MENU_IN_DOUBT.into()), 1), "{name}");
        }
    }
    let told = in_plain_words(MENU_IN_DOUBT);
    assert!(told.contains("clique direito") && told.contains("confira na tela"), "{told}");
    assert_eq!(proof::fate_of_failure(MENU_IN_DOUBT, false), Fate::Refused, "nobody tries again");
}

#[test]
fn escape_goes_out_and_the_window_is_held_all_the_same_after_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menu_in_doubt::escape_goes_out_and_the_window_is_held_all_the_same_after_it", escape_goes_out_and_the_window_is_held_all_the_same_after_it_now);
}

async fn escape_goes_out_and_the_window_is_held_all_the_same_after_it_now() {
    let (_sock, shared, seen, request) = in_doubt("doubt-escape").await;
    assert_eq!(in_task(request, dispatch_to(&shared, &escape(), &on(SLOW, &escape()))).await, Ok("lume-comp"));
    assert_eq!(inputs(&seen), 2);
    // no menu is there now, and one may come yet
    let said = in_task(request, dispatch_to(&shared, &left(), &on(SLOW, &left()))).await;
    assert_eq!((said, inputs(&seen)), (Err(MENU_IN_DOUBT.into()), 2));
}

#[test]
fn another_window_and_another_request_are_as_ever() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menu_in_doubt::another_window_and_another_request_are_as_ever", another_window_and_another_request_are_as_ever_now);
}

async fn another_window_and_another_request_are_as_ever_now() {
    let (_sock, shared, seen, request) = in_doubt("doubt-others").await;
    let beside = click(900.0, lume_wm::DiveMouseButton::Left);
    agrees_once(&shared, "2").await;
    assert_eq!(in_task(request, dispatch_to(&shared, &beside, &on("2", &beside))).await, Ok("lume-comp"));
    assert_eq!(inputs(&seen), 2);
    // which lets nothing out to the first one
    let said = in_task(request, dispatch_to(&shared, &left(), &on(SLOW, &left()))).await;
    assert_eq!((said, inputs(&seen)), (Err(MENU_IN_DOUBT.into()), 2));
    // the user asks for something else, or says it again
    shared.lock().await.halt_motion();
    let next = now_is(&shared).await;
    agrees_once(&shared, SLOW).await;
    assert_eq!(in_task(next, dispatch_to(&shared, &left(), &on(SLOW, &left()))).await, Ok("lume-comp"));
    assert_eq!(inputs(&seen), 3);
}

/// A right click that the app confirmed holds nothing back: the entry is chosen as ever.
#[test]
fn after_a_right_click_that_was_confirmed_the_entry_is_chosen() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menu_in_doubt::after_a_right_click_that_was_confirmed_the_entry_is_chosen", after_a_right_click_that_was_confirmed_the_entry_is_chosen_now);
}

async fn after_a_right_click_that_was_confirmed_the_entry_is_chosen_now() {
    let (sock, seen) = fake_comp_showing("doubt-none", "ok", vec![Some(alone("1", "gimp", PLACE))]);
    let shared = acting(&sock);
    let request = now_is(&shared).await;
    for ops in [right(), left()] {
        assert_eq!(in_task(request, dispatch_to(&shared, &ops, &on("1", &ops))).await, Ok("lume-comp"));
    }
    assert_eq!(inputs(&seen), 2);
}

/// lume-comp went away in the middle, says nothing and whoever waited is gone, or says what this version does not know:
/// the menu may open all the same.
#[test]
fn a_right_click_without_an_answer_that_tells_holds_the_window_as_well() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menu_in_doubt::a_right_click_without_an_answer_that_tells_holds_the_window_as_well", a_right_click_without_an_answer_that_tells_holds_the_window_as_well_now);
}

async fn a_right_click_without_an_answer_that_tells_holds_the_window_as_well_now() {
    for id in ["hangs-up", "silent", "from-the-future"] {
        let (sock, seen) = fake_comp_showing(&format!("doubt-{id}"), "ok", vec![Some(alone(id, "gimp", PLACE))]);
        let shared = acting(&sock);
        agrees_once(&shared, id).await;
        let request = now_is(&shared).await;
        let (ops, pin) = (right(), on(id, &right()));
        let sends = in_task(request, dispatch_to(&shared, &ops, &pin));
        let said = tokio::time::timeout(Duration::from_millis(500), sends).await;
        assert!(!matches!(said, Ok(Ok(_))), "{id}: {said:?}");
        assert_eq!(inputs(&seen), 1, "{id}");
        assert!(shared.lock().await.menu_in_doubt(id, request), "{id}");
        // the request may be over as well, for the controls are lost
        let next = in_task(request, dispatch_to(&shared, &left(), &on(id, &left()))).await;
        assert!(next.as_ref().is_err_and(|why| [MENU_IN_DOUBT, STOPPED].contains(&why.as_str())), "{id}: {next:?}");
        assert_eq!(inputs(&seen), 1, "{id}");
    }
}

/// Whatever comes to the brake: moved, looked at first, sent, or asked of the app itself through the accessibility tree.
#[test]
fn no_way_to_the_window_goes_around_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menu_in_doubt::no_way_to_the_window_goes_around_it", no_way_to_the_window_goes_around_it_now);
}

async fn no_way_to_the_window_goes_around_it_now() {
    let (_sock, shared, seen, request) = in_doubt("doubt-ways").await;
    let looked = Seen::of(SLOW);
    let admitted = async |action: &Action<'_>| in_task(request, Brake::rules(&shared, action)).await.map(|_| ());
    for (gesture, ops) in all_else() {
        let only = on(SLOW, &ops);
        for (way, action) in [
            ("input", Action::Input { ops: &ops, only: &only }),
            ("aim", Action::Aim { ops: &ops, only: &only }),
            ("seen", Action::Seen { ops: &ops, only: &only, seen: &looked, yes: None }),
        ] {
            assert_eq!(admitted(&action).await, Err(MENU_IN_DOUBT.into()), "{gesture}, {way}");
        }
    }
    let field = crate::scene::tests::element("Nome", 200.0, 200.0, true);
    for touch in [Touch::Focus, Touch::Reveal] {
        let action = Action::Element { element: &field, on: SLOW, touch };
        assert_eq!(admitted(&action).await, Err(MENU_IN_DOUBT.into()), "{touch:?}");
    }
    let (ops, only) = (escape(), on(SLOW, &escape()));
    assert_eq!(admitted(&Action::Aim { ops: &ops, only: &only }).await, Ok(()));
    assert_eq!(inputs(&seen), 1);
}

/// lume-comp says for sure that it did not go out: there is no menu to wait for, and it may be tried again.
#[test]
fn a_right_click_that_was_turned_down_leaves_nothing_in_doubt() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menu_in_doubt::a_right_click_that_was_turned_down_leaves_nothing_in_doubt", a_right_click_that_was_turned_down_leaves_nothing_in_doubt_now);
}

async fn a_right_click_that_was_turned_down_leaves_nothing_in_doubt_now() {
    let (sock, seen) = fake_comp_showing("doubt-astray", "ok", vec![Some(alone("astray", "gimp", PLACE))]);
    let shared = acting(&sock);
    let request = now_is(&shared).await;
    for sent in [1, 2] {
        let said = in_task(request, dispatch_to(&shared, &right(), &on("astray", &right()))).await;
        assert!(said.as_ref().is_err_and(|why| why != MENU_IN_DOUBT), "{said:?}");
        assert_eq!(inputs(&seen), sent);
        assert!(shared.lock().await.menus_in_doubt.is_empty());
    }
}

fn act(steps: Vec<Value>) -> ClientRequest {
    ClientRequest::McpSteps { steps, reason: None, coord_space: Some("capture".into()) }
}

/// The model with tools: each call is a task of its own, and all of them are of one request.
#[test]
fn the_model_chooses_nothing_in_that_menu_whatever_way_it_asks() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menu_in_doubt::the_model_chooses_nothing_in_that_menu_whatever_way_it_asks", the_model_chooses_nothing_in_that_menu_whatever_way_it_asks_now);
}

async fn the_model_chooses_nothing_in_that_menu_whatever_way_it_asks_now() {
    let right = || json!({ "type": "click", "x": 200, "y": 200, "button": "right" });
    let entry = || json!({ "type": "click", "x": 260, "y": 200 });
    // in the same answer
    let (sock, seen) = fake_comp_showing("doubt-one-answer", "ok", vec![Some(windows(false))]);
    let shared = acting(&sock);
    shared.lock().await.looked = Some(SLOW.into());
    agrees_once(&shared, SLOW).await;
    let request = now_is(&shared).await;
    let report = in_task(request, run_steps(&shared, &[right(), entry()], None, Some("global"), Actor::Agent, None)).await;
    assert_eq!((report.error.as_deref(), inputs(&seen)), (Some(UNCONFIRMED), 1), "{report:?}");

    // in another call, at once or after a look, and with the menu open or not
    for (looks, menu) in [(false, false), (true, false), (false, true), (true, true)] {
        let name = format!("doubt-call-{looks}-{menu}");
        let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(windows(false))]);
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute(&name).bin);
        turn_that_waits(&shared).await;
        agrees_once(&shared, SLOW).await;
        let (turn, request) = { let st = shared.lock().await; (st.turns, st.turn_gen) };
        a_picture();
        in_task(request, async {
            assert!(dispatch_request(a_look(), &shared).await.ok, "{name}");
            after_inputs(&sock, 1, windows(menu));
            let first = dispatch_request(act(vec![right()]), &shared).await;
            assert_eq!((first.error.as_deref(), inputs(&seen)), (Some(UNCONFIRMED), 1), "{name}");
            // it insists
            for next in [entry(), json!({ "type": "key", "key": "Down" }), json!({ "type": "key", "key": "Return" }), entry()] {
                if looks {
                    dispatch_request(a_look(), &shared).await;
                }
                if next["type"] == "click" {
                    // not even with a yes to it
                    agrees_once(&shared, SLOW).await;
                }
                let said = dispatch_request(act(vec![next.clone()]), &shared).await;
                assert!(!said.ok && said.error.is_some(), "{name}, {next}: {said:?}");
                // it is held for the menu, and not for want of a yes, which the user could give
                assert!(!said.error.as_deref().unwrap_or_default().contains(crate::actions::UNKNOWN_TARGET), "{name}, {next}: {said:?}");
                assert_eq!(inputs(&seen), 1, "{name}, {next}: {:?}", said.error);
            }
        })
        .await;
        // the next prompt begins with nothing in doubt
        end_turn(&mut *shared.lock().await, turn, false, "Não consegui.");
        turn_that_waits(&shared).await;
        let st = shared.lock().await;
        assert!(st.menus_in_doubt.is_empty() && !st.menu_in_doubt(SLOW, st.turn_gen), "{name}");
    }
}
