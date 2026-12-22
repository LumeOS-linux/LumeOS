// SPDX-License-Identifier: GPL-3.0-or-later
//! A menu that is open over its window. The app lists its entries from the corner of the menu, so their place on
//! the window is the one of something else (F89: "Reload" at 24,88, wrong 10 times out of 10).

use super::*;
use crate::actions::{BUTTON_HELD, MENU_OPENED};
use crate::actions::tests::{TOUCHED, WHILE_READING, describe_screen};
use crate::scene::tests::{element, entry};
use crate::scene::{Element, Scene, WindowMapping};

fn here() -> WmState {
    alone("1", "chromium", PLACE)
}

/// No window has the keyboard while a menu of GTK is open.
fn in_a_menu() -> WmState {
    let mut held = alone("1", "gtk", PLACE);
    held.focused_window = None;
    held.windows[0].focused = false;
    held
}

fn listed(elements: Vec<Element>) -> Scene {
    let mut screen = Scene::empty(1, in_front(&here()), "");
    screen.elements = elements.into_iter().zip(1..).map(|(e, id)| Element { id, ..e }).collect();
    screen
}

/// The menu of a page: its entries fall on a button of the page and on each other.
fn with_menu() -> Scene {
    listed(vec![element("Apagar tudo", 20.0, 80.0, false), entry("Reload", 24.0, 88.0), entry("Print", 24.0, 148.0)])
}

fn step(raw: Value) -> ClientRequest {
    ClientRequest::McpSteps { steps: vec![raw], reason: None, coord_space: None }
}

/// Shows `then` from the first reading on that comes after some input.
fn once_sent(seen: Arc<std::sync::Mutex<Vec<Value>>>, then: Scene) {
    WHILE_READING.set(Some(Box::new(move || if inputs(&seen) > 0 { describe_screen(Some(then)) } else { once_sent(seen, then) })));
}

fn points(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<(f64, f64)> {
    let point = |r: &Value| Some((r["ops"][0]["x"].as_f64()?, r["ops"][0]["y"].as_f64()?));
    sent(seen).iter().filter_map(point).collect()
}

#[tokio::test]
async fn an_entry_is_clicked_where_the_picture_shows_it_and_never_where_the_list_says() {
    for (name, raw) in [
        ("id", json!({ "type": "click", "element": 2 })),
        ("name", json!({ "type": "click", "target": "Reload" })),
        ("old-id", json!({ "type": "click", "element": 77, "name": "Reload" })),
        ("wrong-id", json!({ "type": "click", "element": 1, "name": "Reload" })),
    ] {
        for found in [true, false] {
            let name = format!("menu-entry-{name}-{found}");
            let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(here())]);
            let shared = acting(&sock);
            let cli = sees(&name, &json!({ "found": found, "x": 320, "y": 280 }));
            shared.lock().await.config.claude_bin = Some(cli.bin.clone());
            shared.lock().await.scene_client.remember(with_menu()).await;
            a_picture();
            describe_screen(Some(with_menu()));
            let reply = dispatch_request(step(raw.clone()), &shared).await;
            assert_eq!((reply.ok, points(&seen)), (found, if found { vec![(320.0, 280.0)] } else { vec![] }), "{name}: {:?}", reply.error);
            assert!(TOUCHED.take().is_empty(), "{name}: no element is asked for");
            describe_screen(None);
        }
    }
}

#[tokio::test]
async fn an_entry_whose_listed_place_is_the_one_of_another_entry_never_opens_that_one() {
    // F89: told to choose "Print", with the menu near the corner, it clicked "Reload", and said that it was done
    let (print, reload_on_screen) = ((24.0, 148.0), (44.0, 158.0));
    for (name, answer, expected) in [
        ("found", json!({ "found": true, "x": 60, "y": 220 }), vec![(60.0, 220.0)]),
        ("lost", json!({ "found": false }), vec![]),
    ] {
        let name = format!("menu-other-{name}");
        let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(here())]);
        let shared = acting(&sock);
        let cli = sees(&name, &answer);
        shared.lock().await.config.claude_bin = Some(cli.bin.clone());
        a_picture();
        describe_screen(Some(listed(vec![entry("Reload", 24.0, 88.0), entry("Print", print.0, print.1)])));
        let reply = dispatch_request(step(json!({ "type": "click", "target": "Print" })), &shared).await;
        assert_eq!((reply.ok, points(&seen)), (!expected.is_empty(), expected), "{name}: {:?}", reply.error);
        assert!(!points(&seen).contains(&reload_on_screen), "{name}");
        describe_screen(None);
    }
}

/// Asks for "Print" by its name, or by the id `by`, and gives back how it ended, where it clicked and what the model was asked.
async fn print(name: &str, screen: Scene, by: Option<u32>) -> (DaemonReply, Vec<(f64, f64)>, String) {
    let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(here())]);
    let shared = acting(&sock);
    let answer = json!({ "type": "result", "result": json!({ "found": true, "x": 60, "y": 220 }).to_string() });
    let cli = FakeCli::saying(name, &format!("read -r line\nprintf '%s' \"$line\" > \"$(dirname \"$0\")/question\"\nprintf '%s\\n' '{answer}'"));
    let question = Path::new(&cli.bin).with_file_name("question");
    let _ = fs::remove_file(&question);
    shared.lock().await.config.claude_bin = Some(cli.bin.clone());
    shared.lock().await.scene_client.remember(screen.clone()).await;
    a_picture();
    describe_screen(Some(screen));
    let click = by.map_or(json!({ "type": "click", "target": "Print" }), |id| json!({ "type": "click", "element": id }));
    let reply = dispatch_request(step(click), &shared).await;
    describe_screen(None);
    assert!(TOUCHED.take().is_empty() || !reply.ok || by.is_none(), "{name}");
    (reply, points(&seen), fs::read_to_string(question).unwrap_or_default())
}

#[tokio::test]
async fn an_entry_is_looked_for_in_the_menu_only() {
    // the page behind has the same words, and then no name is clear
    let page = || element("Print", 300.0, 300.0, false);
    let all = || listed(vec![page(), entry("Reload", 24.0, 88.0), entry("Print", 24.0, 148.0)]);
    for (name, by) in [("by-name", None), ("by-id", Some(3))] {
        let (reply, clicked, question) = print(&format!("menu-only-{name}"), all(), by).await;
        assert!(reply.ok && clicked == [(60.0, 220.0)], "{name}: {reply:?} {clicked:?}");
        assert!(question.contains("menu that is open") && question.contains("anywhere else do not count"), "{name}: {question}");
    }
    // without a menu nothing is said of one, and the button is the button
    let (reply, clicked, question) = print("menu-only-none", listed(vec![page()]), None).await;
    assert!(reply.ok && clicked == [(320.0, 310.0)] && question.is_empty(), "{reply:?} {clicked:?} {question}");
}

#[tokio::test]
async fn two_entries_with_the_same_name_are_asked_about() {
    let twice = || listed(vec![entry("Print", 24.0, 88.0), entry("print ", 24.0, 148.0)]);
    for (name, by) in [("by-name", None), ("by-id", Some(1))] {
        let (reply, clicked, question) = print(&format!("menu-twice-{name}"), twice(), by).await;
        let said = reply.error.unwrap_or_default();
        assert!(!reply.ok && clicked.is_empty() && question.is_empty() && said.contains("Qual delas?"), "{name}: {said} {clicked:?} {question}");
    }
}

#[tokio::test]
async fn a_point_of_the_picture_stays_where_it_is_over_a_button_under_the_menu() {
    for (name, menu) in [("open", true), ("none", false)] {
        let name = format!("menu-snap-{name}");
        let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(here())]);
        let shared = acting(&sock);
        let cli = sees(&name, &json!({ "found": true, "x": 200, "y": 200 }));
        shared.lock().await.config.claude_bin = Some(cli.bin.clone());
        a_picture();
        let mut all = vec![element("Apagar tudo", 185.0, 185.0, false)];
        // the list puts an entry under the point as well
        all.extend(menu.then(|| entry("Reload", 190.0, 190.0)));
        describe_screen(Some(listed(all)));
        assert!(dispatch_request(step(json!({ "type": "click", "target": "Recarregar" })), &shared).await.ok);
        assert_eq!(points(&seen), [if menu { (200.0, 200.0) } else { (205.0, 195.0) }], "{name}");
        assert_eq!(TOUCHED.take().len(), usize::from(!menu), "{name}");
        describe_screen(None);
    }
}

#[tokio::test]
async fn what_is_not_in_an_open_menu_is_still_clicked_by_its_name() {
    let of = |name: &str, role: &'static str| Element { role, ..element(name, 100.0, 40.0, false) };
    for (name, role) in [("Arquivo", "menu"), ("Editar", "menuitem"), ("Cidade", "combo"), ("Santos", "item")] {
        let (sock, seen) = fake_comp_showing(&format!("menu-bar-{name}"), "ok", vec![Some(here())]);
        describe_screen(Some(listed(vec![of(name, role)])));
        let reply = dispatch_request(step(json!({ "type": "click", "target": name })), &acting(&sock)).await;
        assert_eq!((reply.ok, points(&seen)), (true, vec![(120.0, 50.0)]), "{name}: {:?}", reply.error);
        assert_eq!(TOUCHED.take(), [name]);
        describe_screen(None);
    }
}

#[tokio::test]
async fn a_menu_that_left_the_list_leaves_the_click_out() {
    went_away([("chromium", here(), here(), with_menu(), listed(vec![]), false), ("chromium-open", here(), here(), with_menu(), with_menu(), true)]).await;
}

#[tokio::test]
async fn a_menu_that_gave_the_keyboard_back_leaves_the_click_out() {
    let none = || listed(vec![]);
    went_away([("gtk", in_a_menu(), here(), none(), none(), false), ("gtk-open", in_a_menu(), in_a_menu(), none(), none(), true)]).await;
}

/// Clicks on a point of a picture. Each case has the windows and the list then and now, and whether it goes.
async fn went_away(cases: [(&str, WmState, WmState, Scene, Scene, bool); 2]) {
    for (name, then, now, before, after, goes) in cases {
        let (sock, seen) = fake_comp_showing(&format!("menu-gone-{name}"), "ok", vec![Some(then)]);
        let shared = acting(&sock);
        a_picture();
        describe_screen(Some(before));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        after_inputs(&sock, 0, now);
        // the first reading is for the step itself, the second for its point
        WHILE_READING.set(Some(Box::new(move || WHILE_READING.set(Some(Box::new(move || describe_screen(Some(after))))))));
        let reply = dispatch_request(at_200("capture"), &shared).await;
        let expected = if goes { (None, 1) } else { (Some(PICTURE_OLD), 0) };
        assert_eq!((reply.error.as_deref(), inputs(&seen)), expected, "{name}");
        WHILE_READING.set(None);
        describe_screen(None);
    }
}

#[tokio::test]
async fn choosing_in_a_menu_that_the_same_batch_opens_waits_for_a_look() {
    let click = |x: u32, button: &str| json!({ "type": "click", "x": x, "y": 200, "button": button });
    let more = Element { states: 1 << 42 | 1 << 25, ..element("Mais", 190.0, 190.0, false) };
    let gtk = || listed(vec![]);
    let plain = || element("Salvar", 190.0, 190.0, false);
    for (name, button, then, page, opens, front, sends) in [
        ("right", "right", here(), listed(vec![]), with_menu(), here(), 1),
        ("button", "left", here(), listed(vec![more]), with_menu(), here(), 1),
        ("gtk", "right", here(), gtk(), gtk(), in_a_menu(), 1),
        // an entry that opens another menu, and one that was chosen
        ("submenu", "left", here(), with_menu(), with_menu(), here(), 1),
        ("submenu-gtk", "left", in_a_menu(), gtk(), gtk(), in_a_menu(), 1),
        ("chosen", "left", here(), with_menu(), gtk(), here(), 2),
        ("chosen-gtk", "left", in_a_menu(), gtk(), gtk(), here(), 2),
        // an app that lists nothing: the keyboard left the window
        ("silent", "left", here(), gtk(), gtk(), in_a_menu(), 1),
        ("silent-plain", "left", here(), gtk(), gtk(), here(), 2),
        // a page that makes something else of it, as a game does
        ("game", "right", here(), listed(vec![plain()]), listed(vec![plain()]), here(), 2),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("menu-batch-{name}"), "ok", vec![Some(then)]);
        let shared = acting(&sock);
        a_picture();
        describe_screen(Some(page));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        after_inputs(&sock, 1, front);
        once_sent(Arc::clone(&seen), opens);
        let steps = vec![click(200, button), click(300, "left")];
        let reply = dispatch_request(ClientRequest::McpSteps { steps, reason: None, coord_space: Some("capture".into()) }, &shared).await;
        assert_eq!((inputs(&seen), reply.error.as_deref()), (sends, (sends == 1).then_some(MENU_OPENED)), "{name}");
        WHILE_READING.set(None);
        describe_screen(None);
    }
}

#[tokio::test]
async fn a_click_that_took_the_keyboard_away_holds_the_next_point_without_a_wait() {
    // the app lists the button, and does not say that it opens something
    let two = |front: Option<&str>| {
        let mut both = here();
        both.windows.push(window("2", "gimp", (800, 0, 400, 600), false));
        both.focused_window = front.map(String::from);
        both.windows.iter_mut().for_each(|w| w.focused = Some(w.id.as_str()) == front);
        both
    };
    let click = |x: u32| json!({ "type": "click", "x": x, "y": 200 });
    for (name, first, now, sends, why) in [
        ("menu", click(200), two(None), 1, Some(MENU_OPENED)),
        ("other", click(200), two(Some("2")), 1, Some(PICTURE_OLD)),
        ("same", click(200), two(Some("1")), 2, None),
        // a click on the window beside brings that one in front
        ("beside", json!({ "type": "click", "x": 900, "y": 200 }), two(Some("2")), 2, None),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("menu-taken-{name}"), "ok", vec![Some(two(Some("1")))]);
        let shared = acting(&sock);
        shared.lock().await.last_capture = Some(LastCaptureBounds {
            image_w: 1200.0, image_h: 600.0, logical_x: 0.0, logical_y: 0.0, logical_w: 1200.0, logical_h: 600.0, captured_at: Instant::now(),
        });
        shared.lock().await.last_look = Some(Sight::of(two(Some("1"))));
        describe_screen(Some(listed(vec![element("Opções", 190.0, 190.0, false)])));
        let step = steps_of(&shared, vec![first, click(300)]);
        // lume-comp says it as soon as the click is there
        let news = async {
            while inputs(&seen) == 0 {
                tokio::task::yield_now().await;
            }
            // before the batch goes on: this one is polled first
            after_inputs(&sock, 1, now.clone());
            update_wm_state(&mut *shared.lock().await, now);
        };
        let ((), reply) = tokio::join!(biased; news, step);
        assert_eq!((inputs(&seen), reply.error.as_deref()), (sends, why), "{name}");
        describe_screen(None);
    }
}

/// GTK 4 opens a submenu inside of the same menu: no window comes, the keyboard stays, and lume-comp says nothing.
#[tokio::test]
async fn a_click_in_an_open_menu_holds_the_next_point_with_no_news_at_all() {
    no_news([("keyboard", in_a_menu(), listed(vec![]), None), ("listed", here(), with_menu(), None)]).await;
}

#[tokio::test]
async fn a_key_after_a_click_in_a_menu_does_not_let_the_next_point_go() {
    // a menu that took the keyboard stops at the key, which has no window to go to
    no_news([("key", here(), with_menu(), Some(json!({ "type": "key", "key": "Down" })))]).await;
}

/// A click, maybe a key, and a click, by a picture with a menu in it. Nothing changes.
async fn no_news<const N: usize>(cases: [(&str, WmState, Scene, Option<Value>); N]) {
    let click = |x: u32| json!({ "type": "click", "x": x, "y": 200 });
    for (name, windows, page, between) in cases {
        let (sock, seen) = fake_comp_showing(&format!("menu-no-news-{name}"), "ok", vec![Some(windows)]);
        let shared = acting(&sock);
        a_picture();
        describe_screen(Some(page));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        let goes = 1 + usize::from(between.is_some());
        let steps = [Some(click(200)), between, Some(click(300))].into_iter().flatten().collect();
        let reply = steps_of(&shared, steps).await;
        assert_eq!((inputs(&seen), reply.error.as_deref()), (goes, Some(MENU_OPENED)), "{name}");
        describe_screen(None);
    }
}

/// An app that never shows that its menu closed. Each try clicks once, and the tries have an end.
#[tokio::test]
async fn a_menu_that_never_shows_that_it_closed_is_not_clicked_for_ever() {
    let click = |x: u32| json!({ "type": "click", "x": x, "y": 200 });
    // who asks through MCP, or the slower model
    let (sock, seen) = fake_comp_showing("menu-ever", "ok", vec![Some(in_a_menu())]);
    let shared = acting(&sock);
    a_picture();
    describe_screen(Some(listed(vec![])));
    assert!(dispatch_request(a_look(), &shared).await.ok);
    let mut last = None;
    for _ in 0..6 {
        last = steps_of(&shared, vec![click(200), click(300)]).await.error;
    }
    assert_eq!(inputs(&seen), 3, "{last:?}");
    assert!(last.is_some_and(|said| said.starts_with("stopped: 3 attempts in a row failed")));
    // the quick way, which ends before it repeats
    let plan = json!({ "say": "Pronto.", "ops": [click(200), click(300)], "continue_loop": false }).to_string();
    let (ok, said, asked, to) = interrupted_by("menu-ever-fast", &[&plan], vec![Some(in_a_menu())], vec![]).await;
    assert!(!ok && asked <= 3 && to.len() <= 3 && !said.contains("Pronto"), "{asked} {to:?} {said}");
    describe_screen(None);
}

/// `lets-go` turns down the first three, and `grabbed` all of them.
#[tokio::test]
async fn a_button_that_the_user_holds_is_waited_for() {
    let at = |kind: &str| json!({ "type": kind, "x": 100, "y": 100 });
    let ask = |step: Value| ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: Some("global".into()) };
    for kind in ["click", "hover"] {
        let (sock, seen) = fake_comp_showing(&format!("holds-{kind}"), "ok", vec![Some(alone("lets-go", "firefox", PLACE))]);
        let reply = dispatch_request(ask(at(kind)), &acting(&sock)).await;
        assert!(reply.ok && targets(&seen) == ["lets-go"; 4], "{kind}: {reply:?} {:?}", targets(&seen));
    }
    // it is never let go of: that is told, and nobody tries again
    let (sock, seen) = fake_comp_showing("holds-on", "ok", vec![Some(alone("grabbed", "firefox", PLACE))]);
    let began = Instant::now();
    let reply = dispatch_request(ask(at("click")), &acting(&sock)).await;
    assert_eq!(reply.error.as_deref(), Some(BUTTON_HELD));
    assert!((600..2500).contains(&began.elapsed().as_millis()) && targets(&seen).len() > 1, "{:?}", began.elapsed());
    assert_eq!(proof::fate_of_failure(BUTTON_HELD, false), Fate::Refused);
    assert!(in_plain_words(BUTTON_HELD).contains("botão do mouse"));
}

#[tokio::test]
async fn a_stop_ends_the_wait_for_a_button() {
    let (sock, seen) = fake_comp_showing("holds-stop", "ok", vec![Some(alone("grabbed", "firefox", PLACE))]);
    let shared = acting(&sock);
    let click = json!({ "type": "click", "x": 100, "y": 100 });
    let stop = async {
        until_sent(&seen, 2).await;
        shared.lock().await.halt_motion();
        inputs(&seen)
    };
    let request = ClientRequest::McpSteps { steps: vec![click], reason: None, coord_space: Some("global".into()) };
    let (reply, by_then) = tokio::join!(dispatch_request(request, &shared), stop);
    assert_eq!(reply.error.as_deref(), Some(STOPPED));
    assert!(inputs(&seen) <= by_then + 1, "{} after {by_then}", inputs(&seen));
}

#[tokio::test]
async fn a_window_that_was_dragged_with_the_button_leaves_the_picture_old() {
    // the picture is from the middle of the drag, and the window behind is not what it shows there
    let [_, out, dropped] = dragged("grabbed");
    let (sock, seen) = fake_comp_showing("holds-drag", "ok", vec![Some(out)]);
    let shared = acting(&sock);
    a_picture();
    assert!(dispatch_request(a_look(), &shared).await.ok);
    after_inputs(&sock, 2, dropped);
    let reply = dispatch_request(at_200("capture"), &shared).await;
    assert_eq!((reply.error.as_deref(), targets(&seen).len()), (Some(PICTURE_OLD), 2));
}

#[tokio::test]
async fn an_old_picture_is_not_tried_for_ever() {
    let [_, out, dropped] = dragged("behind");
    let (sock, seen) = fake_comp_showing("old-ever", "ok", vec![Some(out)]);
    let shared = acting(&sock);
    a_picture();
    assert!(dispatch_request(a_look(), &shared).await.ok);
    after_inputs(&sock, 0, dropped);
    let mut said = Vec::new();
    for _ in 0..5 {
        said.push(dispatch_request(at_200("capture"), &shared).await.error.unwrap());
    }
    assert!(said[..3].iter().all(|said| said == PICTURE_OLD) && said[3..].iter().all(|said| said.starts_with("stopped: the windows changed 3 times")), "{said:?}");
    assert_eq!(inputs(&seen), 0);
}

async fn steps_of(shared: &Arc<Mutex<SharedState>>, steps: Vec<Value>) -> DaemonReply {
    dispatch_request(ClientRequest::McpSteps { steps, reason: None, coord_space: Some("capture".into()) }, shared).await
}

#[tokio::test]
async fn an_ordinary_click_costs_no_look_and_the_keys_after_a_menu_go_at_once() {
    let click = |x: u32, button: &str| json!({ "type": "click", "x": x, "y": 200, "button": button });
    let key = |key: &str| json!({ "type": "key", "key": key });
    for (name, steps) in [
        ("plain", vec![click(200, "left"), click(300, "left"), click(200, "left")]),
        ("keys", vec![click(200, "right"), key("Down"), key("Return")]),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("menu-fast-{name}"), "ok", vec![Some(here())]);
        let shared = acting(&sock);
        a_picture();
        describe_screen(Some(listed(vec![element("Salvar", 190.0, 190.0, false)])));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        let last = Arc::new(std::sync::Mutex::new(None));
        let (began, ended, all) = (Instant::now(), Arc::clone(&last), Arc::clone(&seen));
        let watch = async {
            while inputs(&all) < 3 && began.elapsed() < Duration::from_secs(5) {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            *ended.lock().unwrap() = Some(began.elapsed());
        };
        let request = ClientRequest::McpSteps { steps, reason: None, coord_space: Some("capture".into()) };
        let (reply, ()) = tokio::join!(dispatch_request(request, &shared), watch);
        let took = last.lock().unwrap().unwrap();
        assert!(reply.ok && inputs(&seen) == 3 && took < Duration::from_millis(100), "{name}: {took:?} {:?}", reply.error);
        describe_screen(None);
    }
}

#[tokio::test]
async fn a_menu_that_only_closed_is_not_said_to_be_done() {
    let page = || element("Apagar tudo", 20.0, 80.0, false);
    let unseen = "nothing shows that the entry was chosen";
    for (name, before, after, said) in [
        ("closed", with_menu(), listed(vec![page()]), unseen),
        ("chosen", with_menu(), listed(vec![page(), element("Imprimir", 300.0, 300.0, false)]), "appeared: "),
        ("no-menu", listed(vec![page()]), listed(vec![page(), element("Imprimir", 300.0, 300.0, false)]), "appeared: "),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("menu-said-{name}"), "ok", vec![Some(here())]);
        let shared = acting(&sock);
        a_picture();
        describe_screen(Some(before));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        once_sent(Arc::clone(&seen), after);
        let steps = [json!({ "type": "click", "x": 200, "y": 200 })];
        let report = run_steps(&shared, &steps, None, Some("capture"), Actor::Voice, None).await;
        let changed = report.changed.clone().unwrap_or_default();
        assert!(report.ok() && changed.contains(said) && report.unseen == (said == unseen), "{name}: {report:?}");
        assert_eq!(report.fates, [if said == unseen { Fate::Ran } else { Fate::Seen }], "{name}: {changed}");
        WHILE_READING.set(None);
        describe_screen(None);
    }
}

#[test]
fn a_point_on_no_window_with_a_menu_open_says_so_to_the_user() {
    let on = Pinned::for_ops(&in_a_menu(), &DiveConfig::default(), &[DiveInputOp::PointerMoveAbs { x: 900.0, y: 10.0 }]);
    assert_eq!(on.err().as_deref(), Some(NO_FRONT));
}

#[test]
fn the_list_says_that_an_entry_has_no_place() {
    let list = with_menu().to_prompt();
    assert!(list.contains("menu aberto") && list.contains("2 menuitem \"Reload\" [menu]\n"), "{list}");
    assert!(list.contains("1 button \"Apagar tudo\" @"), "{list}");
    assert!(!listed(vec![]).to_prompt().contains("menu aberto"));
}

#[test]
fn a_list_from_before_the_window_moved_is_read_again() {
    let win = |rect| window("1", "chromium", rect, true);
    let mut read = Scene::empty(1, Some(&win((10, 20, 800, 600))), "");
    read.mapping = WindowMapping::derive(&win((10, 20, 800, 600)), (0, 0, 820, 588));
    assert!(read.mapping.is_some_and(|m| m.inset == 10.0 && m.titlebar == 32.0));
    assert!(read.is_of(&win((10, 20, 800, 600))));
    for moved in [(210, 20, 800, 600), (10, 21, 800, 600), (10, 20, 799, 600), (10, 20, 800, 640)] {
        assert!(!read.is_of(&win(moved)), "{moved:?}");
    }
}

#[tokio::test]
async fn a_scroll_without_a_place_needs_a_picture_of_windows_that_stand_still() {
    let scrolls = r#"{"say":"Pronto.","ops":[{"type":"scroll","dy":300}],"continue_loop":false}"#;
    // they stand still from the first answer on: the model decided by a picture of nobody knows which windows
    let ended = interrupted_by("scroll-restless", &[scrolls, scrolls, r#"{"done":true}"#], restless(), vec![here()]).await;
    assert_eq!(ended.2, 3, "{}: it looks again, and then scrolls", ended.1);
    assert!(!ended.3.is_empty());
}
