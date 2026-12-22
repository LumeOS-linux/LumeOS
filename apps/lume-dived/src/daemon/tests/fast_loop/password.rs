// SPDX-License-Identifier: GPL-3.0-or-later
//! The system asks the user for a password, or something of theirs is in sight on the bar: see `private.rs`.

use super::*;
use crate::capture::{AFTER_SHOT, PICTURE};
use crate::private::*;

const DIALOG: [&str; 2] = ["lume_polkit_popover", "lume_polkit_scrim"];

/// What a picture is stopped by and an action is not.
const IN_SIGHT: [(&str, &str); 5] = [
    ("lume_clipboard", COPIED_SHOWN),
    ("lume_clipsync_island", COPIED_SHOWN),
    ("lume_notification_center", NOTICES_SHOWN),
    ("lume_secret_shown", SECRET_SHOWN),
    // without the word of the bar that it tells
    ("lume_island", OLD_BAR),
];

/// Not an answer to whether it is there.
fn no_answers() -> Vec<(Shell, &'static str)> {
    vec![
        (Shell::Silent, UNSAID),
        (Shell::Says("refused: another user"), UNSAID),
        (Shell::Says("no such layer surface today"), UNSAID),
        (Shell::Says("invalid request: unknown variant `layer_geometry`"), OLD_SESSION),
    ]
}

/// The compositor and the daemon of a turn that is on, with a picture to be taken.
async fn on(name: &str) -> (std::path::PathBuf, Arc<std::sync::Mutex<Vec<Value>>>, Arc<Mutex<SharedState>>) {
    let (sock, seen) = fake_comp(&format!("alone-{name}"), "ok");
    let shared = acting(&sock);
    shared.lock().await.turn_open = true;
    a_picture();
    (sock, seen, shared)
}

fn write(text: &str) -> Value {
    json!({ "type": "type_text", "text": text, "submit": true })
}

#[tokio::test]
async fn nothing_goes_out_while_the_system_asks_for_a_password() {
    let mut shells = no_answers();
    shells.extend(DIALOG.map(|layer| (Shell::Shows(vec![layer]), PASSWORD_ASKED)));
    shells.push((Shell::Locked, LOCKED));
    let close = lume_wm::WmAction::Close { id: "1".into() };
    for (i, (shell, why)) in shells.into_iter().enumerate() {
        let asks = [
            ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "x": 5, "y": 5 })], reason: None, coord_space: Some("global".into()) },
            ClientRequest::McpSteps { steps: vec![write("oi")], reason: None, coord_space: None },
            ClientRequest::McpWindowAction { action: close.clone() },
            ClientRequest::McpOpen { url: Some("https://example.com".into()), app: None, args: None },
        ];
        for (j, ask) in asks.into_iter().enumerate() {
            let (sock, seen, shared) = on(&format!("acts-{i}-{j}")).await;
            over_the_windows(&sock, 0, shell.clone());
            describes_nothing("1");
            let reply = dispatch_request(ask, &shared).await;
            assert!(!reply.ok, "{shell:?} {j}");
            if j != 1 || why == PASSWORD_ASKED {
                assert_eq!(reply.error.as_deref(), Some(why), "{shell:?} {j}");
            }
            let out: Vec<Value> = asked_to_act(&seen).into_iter().filter(|r| r["op"] != "dive_acquire").collect();
            assert!(out.is_empty(), "{shell:?} {j}: {out:?}");
            // the request ends, and only for a password
            let st = shared.lock().await;
            assert_eq!(st.stopped_by, (why == PASSWORD_ASKED).then_some(PASSWORD_STOPS), "{shell:?} {j}");
        }
    }
    crate::actions::tests::describe_screen(None);
}

#[tokio::test]
async fn an_app_moves_nothing_by_itself_either() {
    let element = Element::default();
    for touch in [crate::brake::Touch::Focus, crate::brake::Touch::Reveal] {
        let (sock, _, shared) = on(&format!("element-{touch:?}")).await;
        let action = Action::Element { element: &element, on: "1", touch };
        assert!(Brake::rules(&shared, &action).await.is_ok());
        over_the_windows(&sock, 0, Shell::Shows(vec![DIALOG[0]]));
        assert_eq!(Brake::rules(&shared, &action).await.unwrap_err(), PASSWORD_ASKED);
    }
}

#[tokio::test]
async fn what_is_in_sight_on_the_bar_stops_no_click() {
    for (layer, _) in IN_SIGHT {
        let (sock, seen, shared) = on(&format!("click-{layer}")).await;
        over_the_windows(&sock, 0, Shell::Shows(vec![layer]));
        assert_eq!(dispatch_ops(&shared, &key()).await, Ok("lume-comp"), "{layer}");
        assert_eq!(inputs(&seen), 1);
    }
}

/// Every way to a picture, each as whoever wants it asks.
#[tokio::test]
async fn no_picture_has_it_whether_it_came_before_or_meanwhile() {
    let mut shells = no_answers();
    shells.extend(DIALOG.map(|layer| (Shell::Shows(vec![layer]), PASSWORD_ASKED)));
    shells.extend(IN_SIGHT.map(|(layer, why)| (Shell::Shows(vec![layer]), why)));
    shells.push((Shell::Locked, LOCKED));
    for (i, (shell, why)) in shells.into_iter().enumerate() {
        for meanwhile in [false, true] {
            for way in ["model", "eyes", "early", "kept"] {
                let (sock, _, shared) = on(&format!("shot-{i}-{meanwhile}-{way}")).await;
                let cache = shared.lock().await.screen_cache.clone();
                let come = { let (sock, shell) = (sock.clone(), shell.clone()); move || over_the_windows(&sock, 0, shell) };
                if way == "kept" {
                    // one from before it came
                    assert!(dispatch_request(a_look(), &shared).await.ok);
                    assert!(cache.get_fresh(Duration::from_secs(9)).await.is_some());
                    come();
                } else if meanwhile {
                    AFTER_SHOT.set(Some(Box::new(come)));
                } else {
                    come();
                    AFTER_SHOT.set(Some(Box::new(|| panic!("a picture was taken"))));
                }
                let found = match way {
                    "eyes" => crate::actions::eyes_picture(&shared).await.err(),
                    "early" => {
                        let (comp, arrivals, wm, config) = {
                            let st = shared.lock().await;
                            (st.comp.clone(), st.arrivals.clone(), st.wm_state.clone(), st.config.clone())
                        };
                        cache.trigger_speculative(comp, arrivals, wm, config);
                        tokio::time::sleep(Duration::from_millis(if shell == Shell::Silent { 700 } else { 60 })).await;
                        Some(why.to_string())
                    }
                    _ => {
                        let reply = dispatch_request(a_look(), &shared).await;
                        assert!(reply.payload.is_none(), "{shell:?} {way}");
                        reply.error
                    }
                };
                let case = format!("{shell:?} meanwhile: {meanwhile} {way}");
                assert_eq!(found.as_deref(), Some(why), "{case}");
                AFTER_SHOT.set(None);
                if way != "kept" {
                    assert!(cache.get_fresh(Duration::from_secs(9)).await.is_none(), "{case}: it was kept");
                }
                let st = shared.lock().await;
                assert!(st.last_capture.is_none() || way == "kept", "{case}");
                let ends = why == PASSWORD_ASKED && way != "early";
                assert_eq!(st.stopped_by, ends.then_some(PASSWORD_STOPS), "{case}");
            }
        }
    }
    PICTURE.set(None);
}

/// The Fast loop, with every line the model got.
async fn asks(name: &str, answers: &[&str], shell: Option<(usize, Shell)>, meanwhile: bool) -> (bool, String, String, usize) {
    let (sock, seen) = fake_comp(&format!("alone-{name}"), "ok");
    let shared = acting(&sock);
    let script = Script::new(&format!("alone-{name}"), answers);
    describes_nothing("1");
    a_picture();
    PICTURE.with_borrow_mut(|given| given.as_mut().unwrap().base64 = "THE-PICTURE".into());
    if let Some((count, shell)) = shell {
        if meanwhile {
            AFTER_SHOT.set(Some(Box::new(move || over_the_windows(&sock, count, shell))));
        } else {
            over_the_windows(&sock, count, shell);
        }
    }
    let (_keep, cancel) = watch::channel(false);
    turn_on(&shared, &script, vec![], cancel).await;
    AFTER_SHOT.set(None);
    PICTURE.set(None);
    crate::actions::tests::describe_screen(None);
    let st = shared.lock().await;
    let asked = fs::read_to_string(script.0.join("asked")).unwrap();
    (st.status.phase == DivePhase::Idle, st.status.last_message.clone().unwrap_or_default(), asked, inputs(&seen))
}

const TWO: &str = r#"{"ops":[{"type":"click","x":5,"y":5},{"type":"key","key":"Tab"},{"type":"key","key":"Tab"}]}"#;

#[tokio::test]
async fn the_request_stops_there_and_the_model_gets_nothing_of_it() {
    let dialog = || Shell::Shows(DIALOG.to_vec());
    // without it the same request goes on to the end
    let (_, told, asked, sent) = asks("control", &[TWO, GIVES_UP], None, false).await;
    assert!(asked.contains("THE-PICTURE") && sent == 3 && !told.contains("senha"), "{sent} {told}");

    for (name, meanwhile) in [("before", false), ("in-the-picture", true)] {
        let (ok, told, asked, sent) = asks(name, &[TWO, GIVES_UP], Some((0, dialog())), meanwhile).await;
        assert_eq!((ok, asked.as_str(), sent), (false, "", 0), "{name}: {told}");
        assert!(told.contains("senha"), "{name}: {told}");
    }
    // it comes with the first click
    let (ok, told, asked, sent) = asks("between", &[TWO, TWO, GIVES_UP], Some((1, dialog())), false).await;
    assert_eq!((ok, asked.lines().count(), sent), (false, 1, 1), "{told}");
    assert!(told.contains("senha"), "{told}");
    // what the others are is said, too
    for (i, (shell, words)) in [
        (Shell::Shows(vec!["lume_clipboard"]), "histórico de cópias"),
        (Shell::Shows(vec!["lume_secret_shown"]), "senha à vista"),
        (Shell::Shows(vec!["lume_island"]), "saia da sessão e entre de novo"),
        (Shell::Silent, "não consegui saber"),
    ].into_iter().enumerate() {
        let (ok, told, asked, _) = asks(&format!("said-{i}"), &[TWO, GIVES_UP], Some((0, shell)), false).await;
        assert_eq!((ok, asked.as_str()), (false, ""), "{told}");
        assert!(told.contains(words), "{told}");
    }
}

#[test]
fn every_refusal_has_words_and_none_is_tried_again() {
    for why in [PASSWORD_ASKED, LOCKED, COPIED_SHOWN, NOTICES_SHOWN, SECRET_SHOWN, OLD_BAR, UNSAID] {
        assert_ne!(in_plain_words(why), "algo não saiu como o esperado", "{why}");
        assert_eq!(proof::fate_of_failure(why, false), Fate::Refused, "{why}");
    }
}

/// `private.rs` asks by name, so a layer with another one would never be found again.
#[test]
fn the_layers_have_the_names_that_are_asked_for() {
    let apps = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    // `lume_secret_shown` comes with the bar that puts it up
    for (file, line) in [
        ("lume-polkit-agent/src/main.rs", "const NAMESPACE: &str = \"lume_polkit_popover\";"),
        ("lume-polkit-agent/src/main.rs", "const SCRIM_NAMESPACE: &str = \"lume_polkit_scrim\";"),
        ("lume-bar/src/surfaces/clipboard.rs", "const NAMESPACE: &'static str = \"lume_clipboard\";"),
        ("lume-bar/src/surfaces/clipsync.rs", "const NAMESPACE: &'static str = \"lume_clipsync_island\";"),
        ("lume-bar/src/surfaces/notifications.rs", "const NAMESPACE: &'static str = \"lume_notification_center\";"),
    ] {
        let code = fs::read_to_string(apps.join(file)).unwrap();
        assert!(code.contains(line), "{file} has no {line}: the Dive would look at it and type over it");
    }
}

/// There is one place that takes a picture, and one that calls it.
#[test]
fn every_picture_goes_through_the_check() {
    for (name, code) in crate::sources::code_in("src") {
        let times = |what: &str| code.matches(what).count();
        let expected = if name == "capture.rs" { (2, 2) } else { (0, 0) };
        assert_eq!((times("capture_screen("), times("Command::new(\"grim\")")), expected, "{name}");
        assert!(name == "capture.rs" || !["\"grim\"", "zwlr_screencopy", "ext_image_copy", "\"slurp\""].iter().any(|way| code.contains(way)), "{name}");
        if name == "capture.rs" {
            assert!(!code.contains("pub async fn capture_screen") && !code.contains("pub(crate) async fn capture_screen"));
        }
    }
}

/// A program chooses its `app_id`, not its file.
#[test]
fn a_private_program_is_known_whatever_its_window_says() {
    let dir = std::env::temp_dir().join(format!("lume-dived-private-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let config = DiveConfig { blocked_app_ids: vec![], ..DiveConfig::default() };
    for (program, private) in [
        ("keepassxc", true), ("lume-lock", true), ("lume-greeter", true), ("gcr-prompter", true), ("kwalletd6", true), ("proton-pass", true),
        ("dashlane", true), ("lastpass", true), ("nordpass", true), ("keeperpasswordmanager", true), ("buttercup", true),
        ("lume-clock", false), ("volume-lock", false), ("beekeeper-studio", false), ("proton-vpn", false), ("walletd", false),
    ] {
        let bin = dir.join(program);
        fs::copy("/usr/bin/cat", &bin).unwrap();
        let mut app = start(&bin, &[]);
        let w = WmWindow { pid: app.id(), ..window("1", "firefox", (0, 0, 800, 600), true) };
        assert_eq!(is_private(&w, &config), private, "{program}");
        let _ = app.kill();
        let _ = app.wait();
    }
    let _ = fs::remove_dir_all(&dir);
}
