// SPDX-License-Identifier: GPL-3.0-or-later
//! A menu that has the keyboard and that the app does not list ([`crate::brake::POPUP_RULE`]).

use super::*;
use crate::actions::MENU_OPEN;
use crate::actions::tests::{MENUS_ASKED, describe_screen};
use crate::brake::{MENUS_TOLD, POPUP_RULE};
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
