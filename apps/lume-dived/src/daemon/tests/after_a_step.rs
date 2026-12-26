// SPDX-License-Identifier: GPL-3.0-or-later
//! What comes after a step that opened a window, closed one, or left the keyboard where it was.

use super::*;

/// The windows `ids` of one program, with `front` in front.
fn windows(ids: &[&str], front: &str) -> WmState {
    let windows = ids.iter().map(|id| window(id, "firefox", PLACE, *id == front)).collect();
    WmState { windows, focused_window: Some(front.into()), ..WmState::default() }
}

/// The same, of a program whose own rule lets everything go. What holds a step back is the window then.
fn all_ruled(ids: &[&str], front: &str) -> WmState {
    ruled(windows(ids, front), ids)
}

fn press(keys: &[&str]) -> Value {
    json!({ "type": "key_combo", "keys": keys })
}

fn write(text: &str, submit: bool) -> Value {
    json!({ "type": "type_text", "text": text, "submit": submit })
}

fn ask(steps: Vec<Value>) -> ClientRequest {
    ClientRequest::McpSteps { steps, reason: None, coord_space: Some("global".into()) }
}

/// R-FREIO4, N1: another window came in front after the look, and the batch begins by pointing at the one that was seen.
#[test]
fn a_key_after_pointing_is_for_the_window_that_was_seen() {
    crate::daemon::tests::stack::stays_within("daemon::tests::after_a_step::a_key_after_pointing_is_for_the_window_that_was_seen", a_key_after_pointing_is_for_the_window_that_was_seen_now);
}

async fn a_key_after_pointing_is_for_the_window_that_was_seen_now() {
    let at = |kind: &str| json!({ "type": kind, "x": 100, "y": 100, "dy": 300 });
    describes_nothing("1");
    for (name, first) in [("hover", vec![at("hover")]), ("scroll", vec![at("scroll")]), ("both", vec![at("hover"), at("scroll")])] {
        for last in [press(&["Return"]), write("oi", true)] {
            for front in ["1", "2"] {
                let (sock, seen) = fake_comp_showing(&format!("points-{name}-{front}"), "ok", vec![Some(all_ruled(&["1", "2"], front))]);
                let steps = first.iter().cloned().chain([last.clone()]).collect();
                let reply = dispatch_request(ask(steps), &acting(&sock)).await;
                if front == "1" {
                    assert!(reply.ok && targets(&seen).iter().all(|to| to == "1"), "{name}: {reply:?}");
                } else {
                    assert_eq!((reply.error.as_deref(), inputs(&seen)), (Some(LOOK_AGAIN), 0), "{name}");
                }
            }
        }
    }
    // a click says by itself which window comes next
    let (sock, seen) = fake_comp_showing("points-click", "ok", vec![Some(all_ruled(&["1", "2"], "2"))]);
    let reply = dispatch_request(ask(vec![at("hover"), at("click"), press(&["Return"])]), &acting(&sock)).await;
    assert!(reply.ok && targets(&seen) == ["2"; 3], "{reply:?} {:?}", targets(&seen));
    crate::actions::tests::describe_screen(None);
}

/// N2: a call comes in right as the address bar is asked for.
#[test]
fn a_window_that_comes_up_after_a_shortcut_of_the_page_gets_nothing() {
    crate::daemon::tests::stack::stays_within("daemon::tests::after_a_step::a_window_that_comes_up_after_a_shortcut_of_the_page_gets_nothing", a_window_that_comes_up_after_a_shortcut_of_the_page_gets_nothing_now);
}

async fn a_window_that_comes_up_after_a_shortcut_of_the_page_gets_nothing_now() {
    for (name, keys, opens) in [
        ("address", vec!["ctrl", "l"], false),
        ("find", vec!["Control", "F"], false),
        ("all", vec!["ctrl", "a"], false),
        ("copy", vec!["ctrl", "c"], false),
        ("paste-plain", vec!["ctrl", "shift", "v"], false),
        ("open", vec!["ctrl", "o"], true),
        ("closed-window", vec!["ctrl", "shift", "t"], true),
        ("enter", vec!["Return"], true),
    ] {
        describes_nothing("3");
        let (sock, seen) = fake_comp_showing(&format!("comes-up-{name}"), "ok", vec![Some(all_ruled(&["1"], "1"))]);
        after_inputs(&sock, 1, all_ruled(&["1", "3"], "3"));
        let reply = dispatch_request(ask(vec![press(&keys), write("oi", true)]), &acting(&sock)).await;
        let to = if opens { vec!["1", "3", "3"] } else { vec!["1"] };
        assert_eq!((reply.ok, targets(&seen)), (opens, to.iter().map(|to| json!(to)).collect()), "{name}: {reply:?}");
    }
    crate::actions::tests::describe_screen(None);
}

/// n1: nothing is waited for after a stop.
#[test]
fn a_stop_ends_the_wait_for_a_window() {
    crate::daemon::tests::stack::stays_within("daemon::tests::after_a_step::a_stop_ends_the_wait_for_a_window", a_stop_ends_the_wait_for_a_window_now);
}

async fn a_stop_ends_the_wait_for_a_window_now() {
    describes_nothing("1");
    // the dialog never comes; and another window came in front, so the one of the shortcut is waited for
    for (name, now, after) in [("dialog", all_ruled(&["1", "2"], "1"), 300), ("back", all_ruled(&["1", "2"], "2"), 60)] {
        let (sock, seen) = fake_comp_showing(&format!("stop-wait-{name}"), "ok", vec![Some(all_ruled(&["1", "2"], "1"))]);
        after_inputs(&sock, 1, now);
        let shared = acting(&sock);
        let stop = async {
            until_sent(&seen, 1).await;
            tokio::time::sleep(Duration::from_millis(after)).await;
            shared.lock().await.halt_motion();
            Instant::now()
        };
        let first = if name == "dialog" { press(&["ctrl", "o"]) } else { press(&["Down"]) };
        let step = async { (dispatch_request(ask(vec![first, press(&["Tab"])]), &shared).await, Instant::now()) };
        let ((reply, ended), stopped) = tokio::join!(step, stop);
        assert_eq!((reply.error.as_deref(), inputs(&seen)), (Some(STOPPED), 1), "{name}");
        // what is left is the last look at the screen
        println!("{name}: {:?}", ended.saturating_duration_since(stopped));
        assert!(ended.saturating_duration_since(stopped) < Duration::from_millis(if name == "dialog" { 450 } else { 250 }), "{name}");
    }
    crate::actions::tests::describe_screen(None);
}

/// n2: it came up while the text was typed, and got the keyboard after its Enter.
#[test]
fn a_window_from_before_the_enter_is_not_opened_by_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::after_a_step::a_window_from_before_the_enter_is_not_opened_by_it", a_window_from_before_the_enter_is_not_opened_by_it_now);
}

async fn a_window_from_before_the_enter_is_not_opened_by_it_now() {
    for (name, typed, opens) in [("before", all_ruled(&["1", "3"], "1"), false), ("by-it", all_ruled(&["1"], "1"), true)] {
        describes_nothing("1");
        let (sock, seen) = fake_comp_showing(&format!("enter-opens-{name}"), "ok", vec![Some(all_ruled(&["1"], "1"))]);
        after_inputs(&sock, 1, typed);
        after_inputs(&sock, 2, all_ruled(&["1", "3"], "3"));
        let reply = dispatch_request(ask(vec![write("oi", true), press(&["Tab"])]), &acting(&sock)).await;
        let to = if opens { vec!["1", "1", "3"] } else { vec!["1", "1"] };
        assert_eq!((reply.ok, targets(&seen)), (opens, to.iter().map(|to| json!(to)).collect()), "{name}: {reply:?}");
    }
    crate::actions::tests::describe_screen(None);
}

/// n3: the Enter closes the dialog that the batch opened, and the window it came from has the keyboard again.
#[test]
fn a_dialog_that_closes_leaves_the_keyboard_to_the_window_it_came_from() {
    crate::daemon::tests::stack::stays_within("daemon::tests::after_a_step::a_dialog_that_closes_leaves_the_keyboard_to_the_window_it_came_from", a_dialog_that_closes_leaves_the_keyboard_to_the_window_it_came_from_now);
}

async fn a_dialog_that_closes_leaves_the_keyboard_to_the_window_it_came_from_now() {
    for (name, now, back) in [
        ("closed", all_ruled(&["1", "2"], "1"), true),
        ("still-there", all_ruled(&["1", "2", "3"], "1"), false),
        ("another", all_ruled(&["1", "2"], "2"), false),
    ] {
        for last in [press(&["Tab"]), write("b", false)] {
            describes_nothing("3");
            let (sock, seen) = fake_comp_showing(&format!("dialog-closes-{name}"), "ok", vec![Some(all_ruled(&["1", "2"], "1"))]);
            after_inputs(&sock, 1, all_ruled(&["1", "2", "3"], "3"));
            after_inputs(&sock, 3, now.clone());
            let steps = vec![press(&["ctrl", "o"]), write("nome", true), last];
            let reply = dispatch_request(ask(steps), &acting(&sock)).await;
            let to = if back { vec!["1", "3", "3", "1"] } else { vec!["1", "3", "3"] };
            assert_eq!((reply.ok, targets(&seen)), (back, to.iter().map(|to| json!(to)).collect()), "{name}: {reply:?}");
        }
    }
    crate::actions::tests::describe_screen(None);
}
