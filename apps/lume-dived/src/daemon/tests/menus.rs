// SPDX-License-Identifier: GPL-3.0-or-later
//! A menu that is open over its window. The app lists its entries from the corner of the menu, so their place on
//! the window is the one of something else (F89: "Reload" at 24,88, wrong 10 times out of 10).

use super::*;
use crate::actions::{BUTTON_HELD, WINDOW_HELD, MENU_OF_ANOTHER, MENU_OPEN, MENU_OPENED};
use crate::actions::tests::{TOUCHED, WHILE_READING, describe_app, describe_screen};
use crate::scene::tests::{element, entry};
use crate::scene::{About, Element, Rect, Scene, WindowMapping};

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
    screen.has_page = true;
    screen.elements = elements.into_iter().zip(1..).map(|(e, id)| Element { id, ..e }).collect();
    screen
}

/// What went out and is no move of the pointer.
fn acts(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<Value> {
    sent(seen).iter().flat_map(|r| r["ops"].as_array().unwrap().clone()).filter(|op| op["type"] != "pointer_move_abs").collect()
}

/// Where the clicks went. Before each of them the pointer comes, and nothing else goes out, nor to another window.
fn only_clicks(seen: &std::sync::Mutex<Vec<Value>>, window: &str) -> Vec<(f64, f64)> {
    assert!(sent(seen).iter().all(|r| r["target_window_id"] == window), "{:?}", sent(seen));
    let acts = acts(seen);
    assert!(acts.iter().all(|op| op["type"] == "pointer_click"), "{acts:?}");
    acts.iter().map(|op| (op["x"].as_f64().unwrap(), op["y"].as_f64().unwrap())).collect()
}

fn texts(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<String> {
    acts(seen).iter().filter_map(|op| op["text"].as_str().map(String::from)).collect()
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

#[test]
fn an_entry_is_clicked_where_the_picture_shows_it_and_never_where_the_list_says() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_entry_is_clicked_where_the_picture_shows_it_and_never_where_the_list_says", an_entry_is_clicked_where_the_picture_shows_it_and_never_where_the_list_says_now);
}

async fn an_entry_is_clicked_where_the_picture_shows_it_and_never_where_the_list_says_now() {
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
            assert_eq!((reply.ok, only_clicks(&seen, "1")), (found, if found { vec![(320.0, 280.0)] } else { vec![] }), "{name}: {:?}", reply.error);
            assert!(TOUCHED.take().is_empty(), "{name}: no element is asked for");
            describe_screen(None);
        }
    }
}

#[test]
fn an_entry_whose_listed_place_is_the_one_of_another_entry_never_opens_that_one() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_entry_whose_listed_place_is_the_one_of_another_entry_never_opens_that_one", an_entry_whose_listed_place_is_the_one_of_another_entry_never_opens_that_one_now);
}

async fn an_entry_whose_listed_place_is_the_one_of_another_entry_never_opens_that_one_now() {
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
    (reply, only_clicks(&seen, "1"), fs::read_to_string(question).unwrap_or_default())
}

#[test]
fn an_entry_is_looked_for_in_the_menu_only() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_entry_is_looked_for_in_the_menu_only", an_entry_is_looked_for_in_the_menu_only_now);
}

async fn an_entry_is_looked_for_in_the_menu_only_now() {
    // the page behind has the same words, and then no name is clear
    let page = || element("Print", 300.0, 300.0, false);
    let all = || listed(vec![page(), entry("Reload", 24.0, 88.0), entry("Print", 24.0, 148.0)]);
    for (name, by) in [("by-name", None), ("by-id", Some(3))] {
        let (reply, clicked, question) = print(&format!("menu-only-{name}"), all(), by).await;
        assert!(reply.ok && clicked == [(60.0, 220.0)], "{name}: {reply:?} {clicked:?}");
        assert!(question.contains("menu that is open") && question.contains("anywhere else do not count"), "{name}: {question}");
    }
    // Chromium: the button of the bar has the exact name, and the entry has its shortcut in it
    let (reply, clicked, question) = print("menu-only-shortcut", listed(vec![page(), entry("Print… Ctrl+P", 24.0, 148.0)]), None).await;
    assert!(reply.ok && clicked == [(60.0, 220.0)] && question.contains("menu that is open"), "{reply:?} {clicked:?} {question}");
    // the one that is called just so
    let exact = listed(vec![page(), entry("Print", 24.0, 88.0), entry("Print… Ctrl+P", 24.0, 148.0)]);
    let (reply, clicked, question) = print("menu-only-exact", exact, None).await;
    assert!(reply.ok && clicked == [(60.0, 220.0)] && question.contains("menu that is open"), "{reply:?} {clicked:?} {question}");
    let two = listed(vec![page(), entry("Print Ctrl+P", 24.0, 88.0), entry("Print… Ctrl+Shift+P", 24.0, 148.0)]);
    let (reply, clicked, question) = print("menu-only-two", two, None).await;
    assert!(!reply.ok && clicked.is_empty() && question.is_empty() && reply.error.unwrap_or_default().contains("Qual delas?"), "{clicked:?} {question}");
    // without a menu nothing is said of one, and the button is the button
    let (reply, clicked, question) = print("menu-only-none", listed(vec![page()]), None).await;
    assert!(reply.ok && clicked == [(320.0, 310.0)] && question.is_empty(), "{reply:?} {clicked:?} {question}");
}

#[test]
fn two_entries_with_the_same_name_are_asked_about() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::two_entries_with_the_same_name_are_asked_about", two_entries_with_the_same_name_are_asked_about_now);
}

async fn two_entries_with_the_same_name_are_asked_about_now() {
    let twice = || listed(vec![entry("Print", 24.0, 88.0), entry("print ", 24.0, 148.0)]);
    for (name, by) in [("by-name", None), ("by-id", Some(1))] {
        let (reply, clicked, question) = print(&format!("menu-twice-{name}"), twice(), by).await;
        let said = reply.error.unwrap_or_default();
        assert!(!reply.ok && clicked.is_empty() && question.is_empty() && said.contains("Qual delas?"), "{name}: {said} {clicked:?} {question}");
    }
}

#[test]
fn a_point_of_the_picture_stays_where_it_is_over_a_button_under_the_menu() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_point_of_the_picture_stays_where_it_is_over_a_button_under_the_menu", a_point_of_the_picture_stays_where_it_is_over_a_button_under_the_menu_now);
}

async fn a_point_of_the_picture_stays_where_it_is_over_a_button_under_the_menu_now() {
    for (name, menu) in [("open", true), ("none", false)] {
        let name = format!("menu-snap-{name}");
        let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(here())]);
        let shared = acting(&sock);
        let cli = sees(&name, &json!({ "found": true, "x": 200, "y": 200 }));
        shared.lock().await.config.claude_bin = Some(cli.bin.clone());
        a_picture();
        let mut all = vec![element("Ver detalhes", 185.0, 185.0, false)];
        // the list puts an entry under the point as well
        all.extend(menu.then(|| entry("Reload", 190.0, 190.0)));
        describe_screen(Some(listed(all)));
        // with the menu open only an entry of it is looked for
        let target = if menu { "Reload" } else { "Recarregar" };
        assert!(dispatch_request(step(json!({ "type": "click", "target": target })), &shared).await.ok);
        assert_eq!(points(&seen), [if menu { (200.0, 200.0) } else { (205.0, 195.0) }], "{name}");
        assert_eq!(TOUCHED.take().len(), usize::from(!menu), "{name}");
        describe_screen(None);
    }
}

#[test]
fn what_is_not_in_an_open_menu_is_still_clicked_by_its_name() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::what_is_not_in_an_open_menu_is_still_clicked_by_its_name", what_is_not_in_an_open_menu_is_still_clicked_by_its_name_now);
}

async fn what_is_not_in_an_open_menu_is_still_clicked_by_its_name_now() {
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

#[test]
fn a_menu_that_left_the_list_leaves_the_click_out() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_menu_that_left_the_list_leaves_the_click_out", a_menu_that_left_the_list_leaves_the_click_out_now);
}

async fn a_menu_that_left_the_list_leaves_the_click_out_now() {
    went_away([("chromium", here(), here(), with_menu(), listed(vec![]), false), ("chromium-open", here(), here(), with_menu(), with_menu(), true)]).await;
}

#[test]
fn a_menu_that_gave_the_keyboard_back_leaves_the_click_out() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_menu_that_gave_the_keyboard_back_leaves_the_click_out", a_menu_that_gave_the_keyboard_back_leaves_the_click_out_now);
}

async fn a_menu_that_gave_the_keyboard_back_leaves_the_click_out_now() {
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

#[test]
fn choosing_in_a_menu_that_the_same_batch_opens_waits_for_a_look() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::choosing_in_a_menu_that_the_same_batch_opens_waits_for_a_look", choosing_in_a_menu_that_the_same_batch_opens_waits_for_a_look_now);
}

async fn choosing_in_a_menu_that_the_same_batch_opens_waits_for_a_look_now() {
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

#[test]
fn a_click_that_took_the_keyboard_away_holds_the_next_point_without_a_wait() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_click_that_took_the_keyboard_away_holds_the_next_point_without_a_wait", a_click_that_took_the_keyboard_away_holds_the_next_point_without_a_wait_now);
}

async fn a_click_that_took_the_keyboard_away_holds_the_next_point_without_a_wait_now() {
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
#[test]
fn a_click_in_an_open_menu_holds_the_next_point_with_no_news_at_all() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_click_in_an_open_menu_holds_the_next_point_with_no_news_at_all", a_click_in_an_open_menu_holds_the_next_point_with_no_news_at_all_now);
}

async fn a_click_in_an_open_menu_holds_the_next_point_with_no_news_at_all_now() {
    no_news([("keyboard", in_a_menu(), listed(vec![]), None), ("listed", here(), with_menu(), None)]).await;
}

#[test]
fn a_key_after_a_click_in_a_menu_goes_no_more_than_the_next_point() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_key_after_a_click_in_a_menu_goes_no_more_than_the_next_point", a_key_after_a_click_in_a_menu_goes_no_more_than_the_next_point_now);
}

async fn a_key_after_a_click_in_a_menu_goes_no_more_than_the_next_point_now() {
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
        let why = if between.is_some() { MENU_OPEN } else { MENU_OPENED };
        let steps = [Some(click(200)), between, Some(click(300))].into_iter().flatten().collect();
        let reply = steps_of(&shared, steps).await;
        assert_eq!((inputs(&seen), reply.error.as_deref()), (1, Some(why)), "{name}");
        describe_screen(None);
    }
}

/// An app that never shows that its menu closed. Each try clicks once, and the tries have an end.
#[test]
fn a_menu_that_never_shows_that_it_closed_is_not_clicked_for_ever() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_menu_that_never_shows_that_it_closed_is_not_clicked_for_ever", a_menu_that_never_shows_that_it_closed_is_not_clicked_for_ever_now);
}

async fn a_menu_that_never_shows_that_it_closed_is_not_clicked_for_ever_now() {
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
#[test]
fn a_button_that_the_user_holds_is_waited_for() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_button_that_the_user_holds_is_waited_for", a_button_that_the_user_holds_is_waited_for_now);
}

async fn a_button_that_the_user_holds_is_waited_for_now() {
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
    assert!(in_plain_words(BUTTON_HELD).contains("usando o mouse ou há um menu aberto em outra janela"));
}

/// A window that the user drags takes no key. The same one goes once it is let go; it is never let go of, or another window has
/// the keyboard by then, and nobody insists.
#[test]
fn a_window_that_the_user_drags_is_waited_for() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_window_that_the_user_drags_is_waited_for", a_window_that_the_user_drags_is_waited_for_now);
}

async fn a_window_that_the_user_drags_is_waited_for_now() {
    let ask = || ClientRequest::McpSteps { steps: vec![json!({ "type": "key", "key": "Tab" })], reason: None, coord_space: None };
    let sent = |seen: &std::sync::Mutex<Vec<Value>>| seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").map(|r| r["ops"].to_string()).collect::<Vec<_>>();
    for (id, tries) in [("dropped-here", Some((true, 4))), ("dropped-behind", Some((false, 4))), ("in-hand", None)] {
        let (sock, seen) = fake_comp_showing(&format!("drags-{id}"), "ok", vec![Some(alone(id, "firefox", PLACE))]);
        let shared = acting(&sock);
        // a key goes only to the window that was looked at
        shared.lock().await.looked = Some(id.into());
        let (before, began) = (shared.lock().await.sent(), Instant::now());
        let reply = tokio::time::timeout(Duration::from_secs(10), dispatch_request(ask(), &shared)).await.expect("the wait has an end");
        let all = sent(&seen);
        assert!(all.len() > 1 && all.iter().all(|ops| *ops == all[0]), "{id}: the same one each time, {all:?}");
        if let Some(tries) = tries {
            assert_eq!((reply.ok, all.len()), tries, "{id}: {reply:?}");
        } else {
            assert_eq!(reply.error.as_deref(), Some(WINDOW_HELD), "{id}");
            assert!((600..2500).contains(&began.elapsed().as_millis()), "{id}: {:?}", began.elapsed());
        }
        assert_eq!(shared.lock().await.sent() > before, reply.ok, "{id}: whether anything went out");
    }
    assert_eq!(proof::fate_of_failure(WINDOW_HELD, false), Fate::Refused);
    for said in [WINDOW_HELD, "lume-comp input batch rejected: refused: the user is dragging the target window"] {
        assert!(in_plain_words(said).contains("arrastando a janela"), "{said}");
    }
}

#[test]
fn a_stop_ends_the_wait_for_a_window_in_the_hand() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_stop_ends_the_wait_for_a_window_in_the_hand", a_stop_ends_the_wait_for_a_window_in_the_hand_now);
}

async fn a_stop_ends_the_wait_for_a_window_in_the_hand_now() {
    let (sock, seen) = fake_comp_showing("drags-stop", "ok", vec![Some(alone("in-hand", "firefox", PLACE))]);
    let shared = acting(&sock);
    shared.lock().await.looked = Some("in-hand".into());
    let stop = async {
        until_sent(&seen, 2).await;
        shared.lock().await.halt_motion();
        (inputs(&seen), Instant::now())
    };
    let request = ClientRequest::McpSteps { steps: vec![json!({ "type": "key", "key": "Tab" })], reason: None, coord_space: None };
    let asks = async {
        let reply = dispatch_request(request, &shared).await;
        (reply, Instant::now())
    };
    let ((reply, over), (by_then, stopped)) = tokio::join!(asks, stop);
    assert!(over.duration_since(stopped) < Duration::from_secs(2), "it does not wait on: {:?}", over.duration_since(stopped));
    assert_eq!(reply.error.as_deref(), Some(STOPPED));
    assert!(inputs(&seen) <= by_then + 1, "{} after {by_then}", inputs(&seen));
}

#[test]
fn a_pointer_that_lume_comp_does_not_give_is_told_by_what_holds_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_pointer_that_lume_comp_does_not_give_is_told_by_what_holds_it", a_pointer_that_lume_comp_does_not_give_is_told_by_what_holds_it_now);
}

async fn a_pointer_that_lume_comp_does_not_give_is_told_by_what_holds_it_now() {
    let ask = |raw: Value| ClientRequest::McpSteps { steps: vec![raw], reason: None, coord_space: Some("global".into()) };
    let steps = [
        json!({ "type": "click", "x": 100, "y": 100 }),
        json!({ "type": "click", "x": 100, "y": 100, "button": "right" }),
        json!({ "type": "hover", "x": 100, "y": 100 }),
    ];
    for (name, popup, why) in [
        ("another", Some(Some("2")), FRONT_CHANGED),
        // closed a moment ago, or a button that is down: which of the two, lume-comp does not say
        ("none", Some(None), BUTTON_HELD),
        ("untold", None, BUTTON_HELD),
    ] {
        for (i, step) in steps.iter().enumerate() {
            let screen = WmState { popup_window: popup.map(|of| of.map(String::from)), ..alone("grabbed", "firefox", PLACE) };
            let (sock, _) = fake_comp_showing(&format!("held-by-{name}-{i}"), "ok", vec![Some(screen)]);
            let shared = acting(&sock);
            let before = shared.lock().await.sent();
            let began = Instant::now();
            let reply = dispatch_request(ask(step.clone()), &shared).await;
            assert!(!reply.ok && reply.error.as_deref() == Some(why), "{name} {i}: {reply:?}");
            assert_eq!(began.elapsed() < Duration::from_millis(500), why == FRONT_CHANGED, "{name} {i}: only a button is waited for, {:?}", began.elapsed());
            assert_eq!(shared.lock().await.sent(), before, "{name} {i}: nothing went out");
            assert!(shared.lock().await.front.acted.is_none(), "{name} {i}");
            if why == FRONT_CHANGED {
                // the menu is still there when it looks again
                assert_eq!(dispatch_request(ask(step.clone()), &shared).await.error.as_deref(), Some(MENU_OF_ANOTHER), "{name} {i}");
            }
        }
    }
}

#[test]
fn a_stop_ends_the_wait_for_a_button() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_stop_ends_the_wait_for_a_button", a_stop_ends_the_wait_for_a_button_now);
}

async fn a_stop_ends_the_wait_for_a_button_now() {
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

#[test]
fn a_window_that_was_dragged_with_the_button_leaves_the_picture_old() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_window_that_was_dragged_with_the_button_leaves_the_picture_old", a_window_that_was_dragged_with_the_button_leaves_the_picture_old_now);
}

async fn a_window_that_was_dragged_with_the_button_leaves_the_picture_old_now() {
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

#[test]
fn an_old_picture_is_not_tried_for_ever() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_old_picture_is_not_tried_for_ever", an_old_picture_is_not_tried_for_ever_now);
}

async fn an_old_picture_is_not_tried_for_ever_now() {
    let [_, out, dropped] = dragged("behind");
    let (sock, seen) = fake_comp_showing("old-ever", "ok", vec![Some(out)]);
    let shared = acting(&sock);
    a_picture();
    assert!(dispatch_request(a_look(), &shared).await.ok);
    after_inputs(&sock, 0, dropped);
    let mut said = Vec::new();
    for _ in 0..5 {
        said.push(dispatch_request(at_200("capture"), &shared).await.error.unwrap());
        // a model that insists; in one answer it would be one try
        shared.lock().await.guard(Actor::Agent).a_while_later();
    }
    assert!(said[..3].iter().all(|said| said == PICTURE_OLD) && said[3..].iter().all(|said| said.starts_with("stopped: the windows changed 3 times")), "{said:?}");
    assert_eq!(inputs(&seen), 0);
}

/// R-INSTALA, P3: three points of one answer, all on a picture that is old by then, and a new picture.
#[test]
fn an_old_picture_in_one_answer_is_one_try_and_a_new_one_goes_on() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_old_picture_in_one_answer_is_one_try_and_a_new_one_goes_on", an_old_picture_in_one_answer_is_one_try_and_a_new_one_goes_on_now);
}

async fn an_old_picture_in_one_answer_is_one_try_and_a_new_one_goes_on_now() {
    let [_, out, dropped] = dragged("behind");
    let (sock, seen) = fake_comp_showing("old-burst", "ok", vec![Some(out)]);
    let shared = acting(&sock);
    a_picture();
    assert!(dispatch_request(a_look(), &shared).await.ok);
    after_inputs(&sock, 0, dropped);
    for _ in 0..5 {
        assert_eq!(dispatch_request(at_200("capture"), &shared).await.error.as_deref(), Some(PICTURE_OLD));
        shared.lock().await.guard(Actor::Agent).at_once_again();
    }
    a_picture();
    assert!(dispatch_request(a_look(), &shared).await.ok);
    let reply = dispatch_request(at_200("capture"), &shared).await;
    assert!(reply.ok && inputs(&seen) == 1, "{reply:?}");
}

/// R-INSTALA, P2: the menus of Chrome, which only the app lists.
#[test]
fn a_menu_that_only_the_app_lists_is_counted_by_looks_and_given_back_too() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_menu_that_only_the_app_lists_is_counted_by_looks_and_given_back_too", a_menu_that_only_the_app_lists_is_counted_by_looks_and_given_back_too_now);
}

async fn a_menu_that_only_the_app_lists_is_counted_by_looks_and_given_back_too_now() {
    let key = |key: &str| json!({ "type": "key", "key": key });
    for told in [None, Some(None)] {
        let name = format!("menu-listed-{}", told.is_some());
        let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(WmState { popup_window: told, ..here() })]);
        let shared = acting(&sock);
        describe_screen(Some(with_menu()));
        for _ in 0..5 {
            assert_eq!(steps_of(&shared, vec![key("Down")]).await.error.as_deref(), Some(MENU_OPEN), "{name}: one try");
            shared.lock().await.guard(Actor::Agent).at_once_again();
        }
        let mut tries = 1;
        while tries < 10 {
            shared.lock().await.looks += 1;
            if steps_of(&shared, vec![key("Down")]).await.error.is_some_and(|why| why.starts_with("stopped: ")) {
                break;
            }
            tries += 1;
        }
        assert_eq!((tries, inputs(&seen)), (3, 0), "{name}: with the menu there all the time it ends");
        // it is gone, and the list says so
        describe_screen(Some(listed(vec![element("Apagar tudo", 20.0, 80.0, false)])));
        assert!(steps_of(&shared, vec![key("Down")]).await.ok && inputs(&seen) == 1, "{name}");
        describe_screen(None);
    }
}

async fn steps_of(shared: &Arc<Mutex<SharedState>>, steps: Vec<Value>) -> DaemonReply {
    dispatch_request(ClientRequest::McpSteps { steps, reason: None, coord_space: Some("capture".into()) }, shared).await
}

/// The menu of the right button takes the first key, and most apps do not list it in time.
#[test]
fn no_key_follows_the_right_button_in_the_same_batch() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::no_key_follows_the_right_button_in_the_same_batch", no_key_follows_the_right_button_in_the_same_batch_now);
}

async fn no_key_follows_the_right_button_in_the_same_batch_now() {
    let right = || json!({ "type": "click", "x": 200, "y": 200, "button": "right" });
    let more = || Element { states: 1 << 42 | 1 << 25, ..element("Mais", 190.0, 190.0, false) };
    let page = || listed(vec![more()]);
    let left = || json!({ "type": "click", "x": 200, "y": 200 });
    let key = |key: &str| json!({ "type": "key", "key": key });
    let text = || json!({ "type": "type_text", "text": "r" });
    for (name, steps, opens, sends) in [
        ("key", vec![right(), key("Down"), key("Return")], false, 1),
        ("text", vec![right(), text()], false, 1),
        ("escape", vec![right(), key("Escape"), key("Down")], false, 3),
        // a button that says that it opens one is looked at
        ("button", vec![left(), key("Down")], true, 1),
        ("button-nothing", vec![left(), key("Down")], false, 2),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("menu-right-{name}"), "ok", vec![Some(here())]);
        let shared = acting(&sock);
        a_picture();
        describe_screen(Some(page()));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        if opens {
            once_sent(Arc::clone(&seen), with_menu());
        }
        let reply = steps_of(&shared, steps).await;
        assert_eq!((inputs(&seen), reply.error.as_deref()), (sends, (sends == 1).then_some(MENU_OPEN)), "{name}");
        WHILE_READING.set(None);
        describe_screen(None);
    }
}

#[test]
fn an_ordinary_click_costs_no_look_and_neither_do_the_keys_after_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_ordinary_click_costs_no_look_and_neither_do_the_keys_after_it", an_ordinary_click_costs_no_look_and_neither_do_the_keys_after_it_now);
}

async fn an_ordinary_click_costs_no_look_and_neither_do_the_keys_after_it_now() {
    let click = |x: u32, button: &str| json!({ "type": "click", "x": x, "y": 200, "button": button });
    let key = |key: &str| json!({ "type": "key", "key": key });
    for (name, steps, reads) in [
        ("plain", vec![click(200, "left"), click(300, "left"), click(200, "left")], 5),
        // no Enter: without a field that has the keyboard none goes out
        ("keys", vec![click(200, "left"), key("Down"), key("Up")], 2),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("menu-fast-{name}"), "ok", vec![Some(here())]);
        let shared = acting(&sock);
        a_picture();
        // How often somebody read the window, by how much went out until then.
        let looks = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let (noted, sent) = (std::rc::Rc::clone(&looks), Arc::clone(&seen));
        describe_app(move || {
            noted.borrow_mut().push(inputs(&sent));
            listed(vec![element("Salvar", 190.0, 190.0, false)])
        });
        assert!(dispatch_request(a_look(), &shared).await.ok);
        let request = ClientRequest::McpSteps { steps, reason: None, coord_space: Some("capture".into()) };
        let reply = dispatch_request(request, &shared).await;
        assert!(reply.ok && inputs(&seen) == 3, "{name}: {:?}", reply.error);
        // What each step reads to go on, and nothing to find out whether a menu came. After the last one it is for the answer.
        assert_eq!(looks.borrow().iter().filter(|sent| (1..3).contains(*sent)).count(), reads, "{name}: {:?}", looks.borrow());
        describe_screen(None);
    }
}

#[test]
fn a_menu_that_only_closed_is_not_said_to_be_done() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_menu_that_only_closed_is_not_said_to_be_done", a_menu_that_only_closed_is_not_said_to_be_done_now);
}

async fn a_menu_that_only_closed_is_not_said_to_be_done_now() {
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

#[test]
fn a_scroll_without_a_place_needs_a_picture_of_windows_that_stand_still() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_scroll_without_a_place_needs_a_picture_of_windows_that_stand_still", a_scroll_without_a_place_needs_a_picture_of_windows_that_stand_still_now);
}

async fn a_scroll_without_a_place_needs_a_picture_of_windows_that_stand_still_now() {
    let scrolls = r#"{"say":"Pronto.","ops":[{"type":"scroll","dy":300}],"continue_loop":false}"#;
    // they stand still from the first answer on: the model decided by a picture of nobody knows which windows
    let ended = interrupted_by("scroll-restless", &[scrolls, scrolls, r#"{"done":true}"#], restless(), vec![here()]).await;
    assert_eq!(ended.2, 3, "{}: it looks again, and then scrolls", ended.1);
    assert!(!ended.3.is_empty());
}

/// With the menu of most apps open no window has the keyboard: that it is back in the window is that the menu closed.
#[test]
fn the_keyboard_that_a_menu_gives_back_is_no_proof_that_the_entry_was_chosen() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::the_keyboard_that_a_menu_gives_back_is_no_proof_that_the_entry_was_chosen", the_keyboard_that_a_menu_gives_back_is_no_proof_that_the_entry_was_chosen_now);
}

async fn the_keyboard_that_a_menu_gives_back_is_no_proof_that_the_entry_was_chosen_now() {
    let of = |id: &str, elements| {
        let mut screen = listed(elements);
        screen.window_id = id.into();
        screen
    };
    let nobody = || of("", vec![]);
    let shown_by = |id: &str| of(id, vec![element("Imprimir", 300.0, 300.0, false)]);
    let dialog = || {
        let mut now = here();
        now.windows[0].focused = false;
        now.windows.push(window("9", "gtk", PLACE, true));
        now.focused_window = Some("9".into());
        now
    };
    for (name, after, now, seen_to_work) in [("closed", shown_by("1"), here(), false), ("dialog", shown_by("9"), dialog(), true), ("submenu", nobody(), in_a_menu(), false)] {
        let (sock, seen) = fake_comp_showing(&format!("menu-back-{name}"), "ok", vec![Some(in_a_menu())]);
        let shared = acting(&sock);
        a_picture();
        describe_screen(Some(nobody()));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        after_inputs(&sock, 1, now);
        once_sent(Arc::clone(&seen), after.clone());
        let steps = [json!({ "type": "click", "x": 200, "y": 200 })];
        let report = run_steps(&shared, &steps, None, Some("capture"), Actor::Voice, None).await;
        assert!(report.ok() && report.unseen != seen_to_work, "{name}: {report:?}");
        assert_eq!(report.fates, [if seen_to_work { Fate::Seen } else { Fate::Ran }], "{name}");
        // nor is it one when a later look finds it so
        let there = in_a_menu().windows.iter().map(|w| (w.id.clone(), w.pid)).collect();
        let mut waiting = Some(Waiting { before: Arc::new(nobody()), app: None, site: false, window: None, there, in_menu: false });
        shared.lock().await.proof.add(crate::proof::Act::new(crate::proof::Kind::Click, "clicar".into(), Some(Fate::Ran)));
        assert_eq!(settle(&shared, &mut waiting, &after).await, seen_to_work, "{name}");
        WHILE_READING.set(None);
        describe_screen(None);
    }
}

/// F89 and R-MENUS, N2: lume-comp takes a point of the window under a menu and a key for the menu itself.
#[test]
fn with_a_menu_open_nothing_but_an_entry_or_escape_goes_out() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::with_a_menu_open_nothing_but_an_entry_or_escape_goes_out", with_a_menu_open_nothing_but_an_entry_or_escape_goes_out_now);
}

async fn with_a_menu_open_nothing_but_an_entry_or_escape_goes_out_now() {
    // a button, and the field that has the keyboard: with the menu closed the user's text and Enter go there
    let page = || {
        let search = Element { states: 1 << 7 | 1 << 12 | 1 << 26, page: Some(1.0), ..element("Buscar", 80.0, 200.0, false) };
        vec![element("Ver detalhes", 20.0, 80.0, false), Element { role: "entry", ..search }]
    };
    let open_menu = || listed([page(), vec![entry("Reload", 24.0, 88.0), entry("Print", 24.0, 148.0)]].concat());
    let global = |step: Value| ClientRequest::McpSteps { steps: vec![step], reason: None, coord_space: Some("global".into()) };
    let key = |keys: Value| json!({ "type": "key_combo", "keys": keys });
    let click = |target: Value| {
        let mut click = json!({ "type": "click" });
        click.as_object_mut().unwrap().extend(target.as_object().unwrap().clone());
        click
    };
    for (name, asked, goes) in [
        ("button", click(json!({ "target": "Ver detalhes" })), false),
        ("not-listed", click(json!({ "target": "Recarregar" })), false),
        ("button-id", click(json!({ "element": 1 })), false),
        ("button-right", click(json!({ "target": "Ver detalhes", "button": "right" })), false),
        ("point", click(json!({ "x": 400, "y": 300 })), false),
        ("arrow", key(json!(["Down"])), false),
        ("enter", key(json!(["Return"])), false),
        ("shortcut", key(json!(["ctrl", "c"])), false),
        ("shift-escape", key(json!(["shift", "Escape"])), false),
        ("text", json!({ "type": "type_text", "text": "r" }), false),
        ("text-at", json!({ "type": "type_text", "text": "r", "target": "Buscar" }), false),
        ("escape", key(json!(["Escape"])), true),
        ("esc", json!({ "type": "key", "key": "esc" }), true),
    ] {
        for open in [true, false] {
            let screen = if open { open_menu() } else { listed(page()) };
            let (sock, seen) = fake_comp_showing(&format!("menu-lock-{name}-{open}"), "ok", vec![Some(here())]);
            let shared = acting(&sock);
            shared.lock().await.scene_client.remember(screen.clone()).await;
            let cli = sees(&format!("menu-lock-{name}-{open}"), &json!({ "found": true, "x": 400, "y": 300 }));
            shared.lock().await.config.claude_bin = Some(cli.bin.clone());
            shared.lock().await.asked = "escreve r na busca e aperta enter".into();
            let written = Arc::clone(&seen);
            crate::scene::tests::FIELD.set(Some(Box::new(move || Some(texts(&written).pop().unwrap_or_default()))));
            a_picture();
            describe_screen(Some(screen));
            let reply = dispatch_request(global(asked.clone()), &shared).await;
            if open && !goes {
                assert_eq!((reply.error.as_deref(), inputs(&seen)), (Some(MENU_OPEN), 0), "{name}");
            } else if name == "shift-escape" {
                // without a menu it is turned down as well, and for its own reason
                assert_eq!((reply.error.as_deref(), inputs(&seen)), (Some(crate::actions::NOT_THIS_SHORTCUT), 0), "{name}");
            } else {
                assert!(inputs(&seen) > 0 && reply.error.as_deref() != Some(MENU_OPEN), "{name} {open}: {reply:?}");
            }
            match name {
                "enter" if !open => assert!(reply.ok && acts(&seen).iter().any(|op| op["keys"] == json!(["Return"])), "{reply:?} {:?}", acts(&seen)),
                "text" | "text-at" if !open => assert!(reply.ok && texts(&seen) == ["r"], "{name}: {reply:?} {:?}", acts(&seen)),
                _ => {}
            }
            crate::scene::tests::FIELD.set(None);
            let _ = TOUCHED.take();
            describe_screen(None);
        }
    }
    // it says what is wrong and what helps, and the request goes on
    assert!(MENU_OPEN.contains("a menu or a list is open") && MENU_OPEN.contains("Escape, which closes it"));
    assert_eq!(proof::fate_of_failure(MENU_OPEN, false), Fate::Nothing);
    assert!(in_plain_words(MENU_OPEN).contains("um menu ou uma lista está aberta") && in_plain_words(MENU_OPENED).contains("ficou aberto"));
}

/// The suggestions of the address bar are a list and no menu, and so is what a page draws by itself.
#[test]
fn a_list_that_is_no_menu_holds_nothing_back() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_list_that_is_no_menu_holds_nothing_back", a_list_that_is_no_menu_holds_nothing_back_now);
}

async fn a_list_that_is_no_menu_holds_nothing_back_now() {
    for role in ["item", "combo", "menuitem", "menu"] {
        let screen = || listed(vec![element("Endereço", 100.0, 20.0, true), Element { role, ..element("mercadolivre.com.br", 100.0, 60.0, false) }]);
        for asked in [json!({ "type": "key", "key": "Down" }), json!({ "type": "click", "target": "mercadolivre.com.br" })] {
            let (sock, seen) = fake_comp_showing(&format!("menu-list-{role}"), "ok", vec![Some(here())]);
            describe_screen(Some(screen()));
            let reply = dispatch_request(step(asked), &acting(&sock)).await;
            assert!(reply.ok && inputs(&seen) == 1, "{role}: {reply:?}");
            let _ = TOUCHED.take();
            describe_screen(None);
        }
    }
}

#[test]
fn escape_closes_the_menu_and_the_rest_of_the_batch_goes_on() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::escape_closes_the_menu_and_the_rest_of_the_batch_goes_on", escape_closes_the_menu_and_the_rest_of_the_batch_goes_on_now);
}

async fn escape_closes_the_menu_and_the_rest_of_the_batch_goes_on_now() {
    let page = || listed(vec![element("Ver detalhes", 20.0, 80.0, false)]);
    let open = || listed(vec![element("Ver detalhes", 20.0, 80.0, false), entry("Reload", 24.0, 88.0), entry("Print", 24.0, 148.0)]);
    for (name, closes, sends) in [("closes", true, 2), ("stays", false, 1)] {
        for last in [json!({ "type": "click", "target": "Ver detalhes" }), json!({ "type": "key", "key": "Down" })] {
            let (sock, seen) = fake_comp_showing(&format!("menu-escape-{name}"), "ok", vec![Some(here())]);
            let shared = acting(&sock);
            describe_screen(Some(open()));
            once_sent(Arc::clone(&seen), if closes { page() } else { open() });
            let reply = steps_of(&shared, vec![json!({ "type": "key", "key": "Escape" }), last.clone()]).await;
            assert_eq!((acts(&seen).len(), reply.error.as_deref()), (sends, (!closes).then_some(MENU_OPEN)), "{name} {last}");
            WHILE_READING.set(None);
            let _ = TOUCHED.take();
            describe_screen(None);
        }
    }
}

/// Where the picture shows the menu there is something else once it is closed.
#[test]
fn a_picture_of_a_menu_is_not_clicked_by_once_escape_closed_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_picture_of_a_menu_is_not_clicked_by_once_escape_closed_it", a_picture_of_a_menu_is_not_clicked_by_once_escape_closed_it_now);
}

async fn a_picture_of_a_menu_is_not_clicked_by_once_escape_closed_it_now() {
    let (sock, seen) = fake_comp_showing("menu-escape-point", "ok", vec![Some(here())]);
    let shared = acting(&sock);
    a_picture();
    describe_screen(Some(with_menu()));
    assert!(dispatch_request(a_look(), &shared).await.ok);
    once_sent(Arc::clone(&seen), listed(vec![element("Apagar tudo", 20.0, 80.0, false)]));
    let steps = vec![json!({ "type": "key", "key": "Escape" }), json!({ "type": "click", "x": 200, "y": 200 })];
    let reply = steps_of(&shared, steps).await;
    assert_eq!((inputs(&seen), reply.error.as_deref()), (1, Some(PICTURE_OLD)));
    WHILE_READING.set(None);
    describe_screen(None);
}

/// A picture of before the menu shows what is under it.
#[test]
fn a_picture_from_before_the_menu_opened_is_not_clicked_by() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_picture_from_before_the_menu_opened_is_not_clicked_by", a_picture_from_before_the_menu_opened_is_not_clicked_by_now);
}

async fn a_picture_from_before_the_menu_opened_is_not_clicked_by_now() {
    let page = || listed(vec![element("Apagar tudo", 20.0, 80.0, false)]);
    let (sock, seen) = fake_comp_showing("menu-older-picture", "ok", vec![Some(here())]);
    let shared = acting(&sock);
    a_picture();
    describe_screen(Some(page()));
    assert!(dispatch_request(a_look(), &shared).await.ok);
    once_sent(Arc::clone(&seen), with_menu());
    let right = json!({ "type": "click", "x": 200, "y": 200, "button": "right" });
    assert!(steps_of(&shared, vec![right]).await.ok);
    WHILE_READING.set(None);
    describe_screen(Some(with_menu()));
    shared.lock().await.scene_client.remember(with_menu()).await;
    assert_eq!((dispatch_request(at_200("capture"), &shared).await.error.as_deref(), only_clicks(&seen, "1").len()), (Some(MENU_OPENED), 1));
    // another look shows it
    assert!(dispatch_request(a_look(), &shared).await.ok);
    let reply = dispatch_request(at_200("capture"), &shared).await;
    assert!(reply.ok && only_clicks(&seen, "1").len() == 2, "{reply:?}");
    describe_screen(None);
}

/// The app of an open menu says nothing of it, and the widget under the point has a place of its own.
#[test]
fn a_point_in_a_menu_that_nobody_lists_is_not_moved_to_the_widget_under_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_point_in_a_menu_that_nobody_lists_is_not_moved_to_the_widget_under_it", a_point_in_a_menu_that_nobody_lists_is_not_moved_to_the_widget_under_it_now);
}

async fn a_point_in_a_menu_that_nobody_lists_is_not_moved_to_the_widget_under_it_now() {
    for (name, windows, at, touched) in [("gtk", in_a_menu(), (200.0, 200.0), 0), ("none", here(), (205.0, 195.0), 1)] {
        let name = format!("menu-snap-silent-{name}");
        let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(windows)]);
        let shared = acting(&sock);
        let cli = sees(&name, &json!({ "found": true, "x": 200, "y": 200 }));
        shared.lock().await.config.claude_bin = Some(cli.bin.clone());
        a_picture();
        describe_screen(Some(listed(vec![element("Ver detalhes", 185.0, 185.0, false)])));
        let reply = dispatch_request(step(json!({ "type": "click", "target": "Recarregar" })), &shared).await;
        assert_eq!((only_clicks(&seen, "1"), TOUCHED.take().len()), (vec![at], touched), "{name}: {:?}", reply.error);
        describe_screen(None);
    }
}

/// R-MENUS, I5: with the menu of most apps open no window is in front, and nobody knows whose the element is.
#[test]
fn an_element_is_not_touched_while_no_window_has_the_keyboard() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_element_is_not_touched_while_no_window_has_the_keyboard", an_element_is_not_touched_while_no_window_has_the_keyboard_now);
}

async fn an_element_is_not_touched_while_no_window_has_the_keyboard_now() {
    let (sock, _) = fake_comp_showing("menu-element", "ok", vec![Some(in_a_menu())]);
    let shared = acting(&sock);
    let field = element("Nome", 100.0, 100.0, true);
    for touch in [crate::brake::Touch::Focus, crate::brake::Touch::Reveal] {
        let action = Action::Element { element: &field, on: "1", touch };
        assert_eq!(Brake::admit(&shared, &action).await.err().as_deref(), Some(NO_FRONT), "{touch:?}");
    }
}

/// The user holds the button and goes to another window: the wait for the button and the one for the window add up to no
/// more than one of each, Esc twice cuts both, and nothing goes to the other window.
#[test]
fn a_button_held_and_a_window_in_doubt_have_one_end() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_button_held_and_a_window_in_doubt_have_one_end", a_button_held_and_a_window_in_doubt_have_one_end_now);
}

async fn a_button_held_and_a_window_in_doubt_have_one_end_now() {
    for esc in [true, false] {
        let name = if esc { "holds-doubt-esc" } else { "holds-doubt" };
        let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(showing(&["grabbed", "2"], Some("grabbed")))]);
        let shared = acting(&sock);
        shared.lock().await.config.claude_bin = Some(FakeCli::mute(name).bin);
        let mut events = shared.lock().await.events_tx.subscribe();
        let lease = turn_that_waits(&shared).await;
        let epoch = shared.lock().await.turn_gen;
        after_inputs(&sock, 3, showing(&["grabbed", "2"], Some("2")));
        // it did something a moment ago; with only tries that were turned down there is no doubt, and it ends at once
        shared.lock().await.front.acted = Some((Instant::now(), Brings::This("grabbed".into())));
        let click = ClientRequest::McpSteps { steps: vec![json!({ "type": "click", "x": 100, "y": 100 })], reason: None, coord_space: Some("global".into()) };
        let step = async { (in_task(epoch, dispatch_request(click, &shared)).await, Instant::now()) };
        let stop = async {
            until_sent(&seen, 3).await;
            tokio::time::sleep(Duration::from_millis(300)).await;
            let mut st = shared.lock().await;
            assert!(st.front.doubt.is_some(), "{name}: it waits for the window");
            if esc {
                aborted(&mut st, lease, DiveAbortReason::DoubleEscape);
            }
            Instant::now()
        };
        let both = async { tokio::join!(step, stop) };
        let ((reply, over), stopped) = tokio::time::timeout(Duration::from_secs(12), both).await.expect("it has an end");
        let took = over.duration_since(stopped);
        println!("{name}: {took:?} {:?}", reply.error);
        assert!(!reply.ok && took < Duration::from_millis(if esc { 400 } else { 4500 }), "{name}: {took:?} {reply:?}");
        let (ok, why) = finished(&mut events).await;
        assert!(!ok && (why == ESCAPED) == esc, "{name}: {why}");
        assert!(targets(&seen).iter().all(|to| to == "grabbed") && inputs(&seen) == 3, "{name}: {:?}", targets(&seen));
    }
}

/// R-PILHA, N2: the second step stays in, and the click before it proves no more for that.
#[test]
fn a_batch_that_stops_after_a_click_in_a_menu_does_not_say_that_it_was_chosen() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_batch_that_stops_after_a_click_in_a_menu_does_not_say_that_it_was_chosen", a_batch_that_stops_after_a_click_in_a_menu_does_not_say_that_it_was_chosen_now);
}

async fn a_batch_that_stops_after_a_click_in_a_menu_does_not_say_that_it_was_chosen_now() {
    let submenu = || listed(vec![element("Apagar tudo", 20.0, 80.0, false), entry("Reload", 24.0, 88.0), entry("Print", 24.0, 148.0), entry("Cor", 200.0, 88.0)]);
    let nobody = || {
        let mut screen = listed(vec![]);
        screen.window_id.clear();
        screen
    };
    let closed = || listed(vec![element("Apagar tudo", 20.0, 80.0, false)]);
    let click = |x: u32| json!({ "type": "click", "x": x, "y": 200 });
    let both = || {
        let mut now = here();
        now.windows.push(window("2", "gimp", (800, 0, 400, 600), true));
        now.windows[0].focused = false;
        now.focused_window = Some("2".into());
        now
    };
    for (name, first, before, now, after, next, why) in [
        ("submenu", here(), with_menu(), here(), submenu(), click(300), MENU_OPENED),
        ("submenu-gtk", in_a_menu(), nobody(), in_a_menu(), nobody(), click(300), MENU_OPENED),
        ("closed", here(), with_menu(), here(), closed(), json!({ "type": "click", "element": 77 }), ""),
        ("closed-gtk", in_a_menu(), nobody(), here(), closed(), json!({ "type": "click", "element": 77 }), ""),
        ("key", here(), with_menu(), here(), submenu(), json!({ "type": "key", "key": "Down" }), MENU_OPEN),
        ("elsewhere", here(), with_menu(), both(), closed(), json!({ "type": "key", "key": "Down" }), FRONT_CHANGED),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("menu-stops-{name}"), "ok", vec![Some(first)]);
        let shared = acting(&sock);
        a_picture();
        describe_screen(Some(before));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        after_inputs(&sock, 1, now);
        once_sent(Arc::clone(&seen), after);
        let report = run_steps(&shared, &[click(200), next], None, Some("capture"), Actor::Voice, None).await;
        let error = report.error.clone().unwrap_or_default();
        assert!(inputs(&seen) == 1 && !error.is_empty() && (why.is_empty() || error == why), "{name}: {report:?}");
        assert!(report.unseen && report.fates[0] == Fate::Ran, "{name}: {report:?}");
        // so no slower model may choose it once more
        let mut proof = Proof::default();
        proof.add(crate::proof::Act::new(crate::proof::Kind::Click, "clicar".into(), Some(report.fates[0])));
        assert!(!proof.may_climb(), "{name}");
        WHILE_READING.set(None);
        describe_screen(None);
    }
}

/// Runs one plan of the quick way through its whole loop, with a list that changes once so many batches went out. The
/// second question is where the entry is. Gives back how it ended, and how often anybody was asked.
async fn whole_loop(name: &str, plan: Value, first: Scene, later: Vec<(usize, Scene)>) -> (bool, String, usize) {
    let found = json!({ "found": true, "x": 200, "y": 200 }).to_string();
    loop_of(name, "exporta o relatório", &[&plan.to_string(), &found, r#"{"say":"O menu ainda está aberto.","done":false}"#], first, later).await
}

/// The same with what is asked and what the model says each time.
async fn loop_of(name: &str, prompt: &str, says: &[&str], first: Scene, later: Vec<(usize, Scene)>) -> (bool, String, usize) {
    loop_over(name, prompt, says, first, later, None).await
}

/// And with the windows as lume-comp tells them once that much was sent.
async fn loop_over(name: &str, prompt: &str, says: &[&str], first: Scene, later: Vec<(usize, Scene)>, turns: Option<(usize, WmState)>) -> (bool, String, usize) {
    let (ok, answer, asked, _) = loop_seen(name, prompt, says, first, later, turns).await;
    (ok, answer, asked)
}

/// And where it clicked.
async fn loop_seen(name: &str, prompt: &str, says: &[&str], first: Scene, later: Vec<(usize, Scene)>, turns: Option<(usize, WmState)>) -> (bool, String, usize, Vec<(f64, f64)>) {
    fn follows(seen: Arc<std::sync::Mutex<Vec<Value>>>, mut later: Vec<(usize, Scene)>) {
        WHILE_READING.set(Some(Box::new(move || {
            while later.first().is_some_and(|(sent, _)| inputs(&seen) >= *sent) {
                describe_screen(Some(later.remove(0).1));
            }
            follows(seen, later);
        })));
    }
    let (sock, seen) = fake_comp_showing(name, "ok", vec![Some(here())]);
    let in_gtk = turns.is_some();
    if let Some((sent, state)) = turns {
        TURNS.lock().unwrap().push((sock.clone(), sent, state));
    }
    let shared = acting(&sock);
    a_picture();
    describe_screen(Some(first));
    follows(Arc::clone(&seen), later);
    let cli = answers_in_order(name, says);
    let mut events = {
        let mut st = shared.lock().await;
        st.config.claude_bin = Some(cli.bin.clone());
        // an app that starts and shows no window
        let app = Path::new(&cli.bin).with_file_name("notas");
        crate::model_cli::tests::script_at(&app, "#!/bin/sh\nexit 0\n");
        st.config.app_aliases = vec![lume_dive_core::config::AppAlias { spoken: "notas".into(), command: app.to_string_lossy().into_owned() }];
        st.events_tx.subscribe()
    };
    assert!(start_prompt_turn(&shared, prompt.into(), None, Some(DiveEngine::Claude)).await.ok);
    if in_gtk {
        // a menu that nobody lists asks for a yes to each point in it, and that is not what is tried here
        shared.lock().await.turn_guard.told = agreed();
    }
    let (ok, answer) = finished(&mut events).await;
    WHILE_READING.set(None);
    let _ = TOUCHED.take();
    describe_screen(None);
    let asked = fs::read_to_string(Path::new(&cli.bin).with_file_name("asked")).unwrap_or_default().trim().parse().unwrap_or(0);
    let clicked = points(&seen);
    (ok, answer, asked, clicked)
}

/// What an entry of a menu is known by, and what is beside the menu.
#[test]
fn an_entry_is_known_by_its_name_and_its_place() {
    let click = |name: &str, at: (f64, f64), menu: bool, right: bool| Once::Click {
        names: Some(known_as(name)).filter(|name| !name.is_empty()).into_iter().collect(), at: Some(at),
        area: Some(Rect { x: at.0 - 40.0, y: at.1 - 10.0, w: 80.0, h: 20.0 }).filter(|_| !menu), unsure: false, to_type: false,
        on: Page { window: "1".into(), title: "Notas".into(), about: Some(About::default()), menu, right, ..Page::default() },
    };
    let (here, beside, far) = ((100.0, 100.0), (110.0, 104.0), (100.0, 200.0));
    for (old, next, kept) in [
        // U1: written otherwise, in the same place
        (click("Exportar", here, true, false), click("Exportar…", beside, true, false), true), (click("Exportar", here, true, false), click("Exportar tudo", far, true, false), false),
        (click("Exportar", here, true, false), click("Renomear", beside, true, false), false),
        (click("Exportar", here, true, false), click("Exportar… Ctrl+E", far, true, false), true), (click("Exportar como PDF", here, true, false), click("Exportar como PNG", beside, true, false), false),
        (click("Excluir…", here, true, false), click("Excluir", far, false, false), false), (click("Renomear…", here, true, false), click("Renomear", beside, false, false), false),
        (click("Exportar", here, true, false), click("Exportar como PDF", beside, true, false), false), (click("Exportar", here, true, false), click("exportar", far, true, false), true),
        // without a name the place tells
        (click("", here, true, false), click("", beside, true, false), true), (click("Exportar", here, true, false), click("", beside, true, false), true), (click("", here, true, false), click("", far, true, false), false),
        // a button beside the open menu, which was pressed before
        (click("Enviar", here, false, false), click("", beside, true, false), true), (click("Enviar", here, false, false), click("", (130.0, 100.0), true, false), true),
        (click("Enviar", here, false, false), click("", far, true, false), false), (click("relatório.pdf", here, false, false), click("", beside, true, false), false),
        // the right button on an entry may choose it
        (click("Excluir", here, true, true), click("Excluir", here, true, false), true), (click("Excluir", here, true, false), click("Excluir", here, true, true), true),
        // U2
        (click("Enviar", here, false, true), click("Enviar", here, false, true), false), (click("Enviar", here, false, true), click("Enviar", here, false, false), false), (click("Enviar", here, false, false), click("Enviar", here, false, false), true),
    ] {
        assert_eq!(old.keeps(&next, "1", "Notas", true), kept, "{old:?} {next:?}");
    }
}

/// The window lost the keyboard, and lume-comp says that no menu is open: what is at that place is the button that was
/// pressed. With a menu of GTK over it, it is an entry.
#[test]
fn a_window_without_the_keyboard_is_no_menu() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_window_without_the_keyboard_is_no_menu", a_window_without_the_keyboard_is_no_menu_now);
}

async fn a_window_without_the_keyboard_is_no_menu_now() {
    let ok = || listed(vec![element("OK", 100.0, 200.0, false)]);
    let (x, y) = ok().elements[0].rect.center();
    let plan = |op: Value| json!({ "ops": [op], "continue_loop": true }).to_string();
    let (first, again) = (plan(json!({ "type": "click", "target": "OK" })), plan(json!({ "type": "click", "x": x, "y": y })));
    let away = || WmState { popup_window: Some(None), ..in_a_menu() };
    for (name, windows, clicks) in [("no-menu", away(), 1), ("listed", away(), 1), ("gtk", gtk(), 2)] {
        let says = [&first[..], &again[..], r#"{"say":"","done":true}"#];
        // with the button still listed its place tells already
        let then = if name == "listed" { ok() } else { hidden() };
        let (_, answer, _, clicked) = loop_seen(&format!("menu-away-{name}"), "fecha o aviso", &says, ok(), vec![(1, then)], Some((1, windows))).await;
        assert_eq!(clicked.len(), clicks, "{name}: {answer} {clicked:?}");
    }
}

/// J1: what a menu covers, or what is beside its opener, is not the entry. The name is, wherever the menu came up.
#[test]
fn an_entry_is_not_what_is_behind_its_menu() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_entry_is_not_what_is_behind_its_menu", an_entry_is_not_what_is_behind_its_menu_now);
}

async fn an_entry_is_not_what_is_behind_its_menu_now() {
    let wide = |y: f64| {
        let mut file = element("relatório.pdf", 20.0, y, false);
        (file.rect.w, file.rect.h) = (400.0, 30.0);
        file
    };
    let bar = || Element { role: "menu", ..element("Arquivo", 20.0, 10.0, false) };
    let plan = |op: Value| json!({ "ops": [op], "continue_loop": true }).to_string();
    let (right, by_name) = (plan(json!({ "type": "click", "button": "right", "target": "relatório.pdf" })), |name: &str| plan(json!({ "type": "click", "target": name })));
    let point = |x: f64, y: f64| plan(json!({ "type": "click", "x": x, "y": y }));
    let found = |x: u32, y: u32| json!({ "found": true, "x": x, "y": y }).to_string();
    let end = || r#"{"say":"","done":true}"#.to_string();
    let open = |y: f64| listed(vec![bar(), wide(y), entry("Renomear", 24.0, 88.0), entry("Exportar", 24.0, 148.0)]);
    let page = |y: f64| listed(vec![bar(), wide(y)]);
    let after = |y: f64| listed(vec![bar(), wide(y), element("Feito", 500.0, 500.0, false)]);
    for (name, prompt, says, first, later, turns, clicks) in [
        // the first entry of a submenu, as high as the one that opened it, in a menu that nobody lists
        ("submenu-gtk", "envia este arquivo pelo menu", vec![right.clone(), point(100.0, 200.0), point(300.0, 200.0), end()], page(400.0), vec![(1, hidden())], Some((1, gtk())), 3),
        // the entry came up over the row that got the right button
        ("over-its-row", "renomeia o arquivo", vec![right.clone(), by_name("Renomear"), found(200, 215), end()], page(200.0), vec![(1, open(200.0)), (2, after(200.0))], None, 2),
        // the same one once more is, and its menu opens again
        ("same-entry", "exporta o arquivo", vec![by_name("Arquivo"), by_name("Exportar"), found(200, 300), by_name("Arquivo"), by_name("Exportar"), found(200, 300), end()], page(400.0), vec![(1, open(400.0)), (2, after(400.0)), (3, open(400.0))], None, 3),
        // the same place of a menu that nobody lists, twice
        ("same-place", "exporta o arquivo", vec![right.clone(), point(100.0, 200.0), point(104.0, 206.0), end()], page(400.0), vec![(1, hidden())], Some((1, gtk())), 2),
        // the right button brings the menu up as often as it takes, and holds no click of the left one back
        ("right-twice", "renomeia e exporta o arquivo", vec![right.clone(), by_name("Renomear"), found(200, 240), right.clone(), by_name("Exportar"), found(200, 300), end()], page(400.0), vec![(1, open(400.0)), (2, after(400.0)), (3, open(400.0)), (4, page(400.0))], None, 4),
        ("right-then-left", "renomeia e abre o arquivo", vec![right.clone(), by_name("Renomear"), found(200, 240), by_name("relatório.pdf"), end()], page(400.0), vec![(1, open(400.0)), (2, after(400.0)), (3, page(400.0))], None, 3),
        // two entries of one menu, each with its own trip
        ("two-entries", "renomeia e exporta o arquivo", vec![by_name("Arquivo"), by_name("Renomear"), found(200, 240), by_name("Arquivo"), by_name("Exportar"), found(200, 300), end()], page(400.0), vec![(1, open(400.0)), (2, after(400.0)), (3, open(400.0)), (4, page(400.0))], None, 4),
    ] {
        let says: Vec<&str> = says.iter().map(String::as_str).collect();
        let (_, answer, _, clicked) = loop_seen(&format!("menu-behind-{name}"), prompt, &says, first, later, turns).await;
        assert_eq!(clicked.len(), clicks, "{name}: {answer} {clicked:?}");
    }
}

/// An entry that ends in "…" opens a box, whose button does what was asked for.
#[test]
fn the_button_of_a_box_is_not_the_entry_that_opened_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::the_button_of_a_box_is_not_the_entry_that_opened_it", the_button_of_a_box_is_not_the_entry_that_opened_it_now);
}

async fn the_button_of_a_box_is_not_the_entry_that_opened_it_now() {
    let plan = |target: &str| json!({ "ops": [{ "type": "click", "target": target }], "continue_loop": true }).to_string();
    for (name, prompt) in [("Excluir", "exclui este arquivo"), ("Renomear", "renomeia este arquivo"), ("Imprimir", "imprime este arquivo")] {
        let bar = || Element { role: "menu", ..element("Arquivo", 20.0, 10.0, false) };
        let asks = format!("{name}…");
        let says = [plan("Arquivo"), plan(&asks), json!({ "found": true, "x": 200, "y": 240 }).to_string(), plan(name), r#"{"say":"","done":true}"#.into()];
        let says: Vec<&str> = says.iter().map(String::as_str).collect();
        let later = vec![
            (1, listed(vec![bar(), entry("Abrir", 24.0, 88.0), entry(&asks, 24.0, 148.0)])),
            (2, listed(vec![bar(), element(name, 500.0, 400.0, false)])),
            (3, listed(vec![bar(), element("Feito", 500.0, 500.0, false)])),
        ];
        let (_, answer, _, clicked) = loop_seen(&format!("menu-box-{name}"), prompt, &says, listed(vec![bar()]), later, None).await;
        assert_eq!(clicked.len(), 3, "{name}: {answer} {clicked:?}");
    }
}

/// R-PILHA2, N3: a menu that is still open is not the request carried out, whoever opened it.
#[test]
fn a_menu_that_is_still_open_ends_no_request_as_done() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_menu_that_is_still_open_ends_no_request_as_done", a_menu_that_is_still_open_ends_no_request_as_done_now);
}

async fn a_menu_that_is_still_open_ends_no_request_as_done_now() {
    const EXPANDED: u64 = 1 << 10;
    let file = |states: u64| Element { role: "menu", states, ..element("Arquivo", 20.0, 80.0, false) };
    let page = || listed(vec![file(0)]);
    let open = |more: Vec<Element>| listed([vec![file(EXPANDED), entry("Abrir", 24.0, 88.0), entry("Exportar", 24.0, 148.0)], more].concat());
    let click = |target: &str| json!({ "type": "click", "target": target });
    let plan = |ops: Value| json!({ "say": "Pronto.", "ops": ops, "continue_loop": false });
    let both = || plan(json!([click("Arquivo"), click("Exportar")]));
    let done = || listed(vec![file(0), element("Relatório exportado", 300.0, 300.0, false)]);
    let expanded = |mut screen: Scene| {
        screen.elements.iter_mut().filter(|e| e.name == "Exportar").for_each(|e| e.states |= EXPANDED);
        screen
    };
    for (name, plan, first, later, works) in [
        ("submenu", both(), page(), vec![(1, open(vec![])), (2, open(vec![entry("PDF", 200.0, 148.0)]))], false),
        ("greyed-out", both(), page(), vec![(1, open(vec![]))], false),
        ("one-click", plan(json!([click("Exportar")])), open(vec![]), vec![(1, expanded(open(vec![entry("PDF", 200.0, 148.0)])))], false),
        ("chosen", both(), page(), vec![(1, open(vec![])), (2, done())], true),
    ] {
        let (ok, answer, asked) = whole_loop(&format!("menu-loop-{name}"), plan, first, later).await;
        assert_eq!(ok, works, "{name}: {asked} {answer}");
        assert!(works || asked > 2 && !answer.contains("Pronto"), "{name}: the model has to look: {asked} {answer}");
    }
}

const OURS: &str = "Abri o menu e não escolhi nenhuma opção. Ele está aberto; o Esc o fecha.";

/// An open menu that nobody lists: that of GTK and Qt, which takes the keyboard from its window.
fn hidden() -> Scene {
    let mut screen = listed(vec![]);
    (screen.window_id, screen.title) = Default::default();
    screen
}

/// The windows with that menu open, as lume-comp tells them.
fn gtk() -> WmState {
    WmState { popup_window: Some(Some("1".into())), ..in_a_menu() }
}

/// What the Dive opened is told of as it is, after one more look, and never as the request carried out. What was asked
/// does not count: the sentences are those of the reviews, and all of them get the same.
#[test]
fn an_open_menu_ends_every_request_in_the_same_way() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_open_menu_ends_every_request_in_the_same_way", an_open_menu_ends_every_request_in_the_same_way_now);
}

async fn an_open_menu_ends_every_request_in_the_same_way_now() {
    let file = || Element { role: "menu", ..element("Arquivo", 20.0, 80.0, false) };
    let open = || listed(vec![file(), entry("Abrir", 24.0, 88.0), entry("Exportar", 24.0, 148.0)]);
    let opens = json!({ "say": "Pronto.", "ops": [{ "type": "click", "target": "Arquivo" }], "continue_loop": false }).to_string();
    for (i, prompt) in [
        "abre o menu Arquivo",
        "clica em Opções no menu Ferramentas",
        "clica em Abrir no menu Arquivo",
        "abre o menu Arquivo e me diz o que tem",
        "abre o menu Arquivo e plimba",
        "no menu exporta",
        "clica com o botão direito no arquivo",
        "mostra as opções",
        "exporta o relatório",
        "open the File menu",
        // neither is the name of a file
        "abre a imagem maior",
    ]
    .into_iter()
    .enumerate()
    {
        for (kind, screen, turns) in [("listed", open(), None), ("gtk", hidden(), Some((1, gtk())))] {
            let name = format!("menu-same-{i}-{kind}");
            let (ok, answer, asked) = loop_over(&name, prompt, &[&opens, r#"{"say":"Exportei.","done":true}"#], listed(vec![file()]), vec![(1, screen)], turns).await;
            assert_eq!((ok, asked, answer), (true, 2, format!("{OURS} O modelo respondeu: Exportei.")), "{kind}: {prompt}");
        }
    }
}

/// The other ways that a request ends with a menu that came up.
#[test]
fn the_look_at_an_open_menu_may_choose_in_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::the_look_at_an_open_menu_may_choose_in_it", the_look_at_an_open_menu_may_choose_in_it_now);
}

async fn the_look_at_an_open_menu_may_choose_in_it_now() {
    let file = || Element { role: "menu", ..element("Arquivo", 20.0, 80.0, false) };
    let open = || listed(vec![file(), entry("Abrir", 24.0, 88.0), entry("Exportar", 24.0, 148.0)]);
    let done = || listed(vec![file(), element("Relatório exportado", 300.0, 300.0, false)]);
    let click = |target: &str| json!({ "say": "Pronto.", "ops": [{ "type": "click", "target": target }], "continue_loop": false }).to_string();
    let (opens, chooses) = (click("Arquivo"), click("Exportar"));
    let found = r#"{"found":true,"x":200,"y":200}"#;
    for (name, says, later, works, told, looks) in [
        ("chooses", vec![&opens[..], &chooses[..], found], vec![(1, open()), (2, done())], true, false, 3),
        ("no-verdict", vec![&opens[..], r#"{"say":"Exportei."}"#], vec![(1, open())], true, true, 2),
        ("cannot", vec![&opens[..], r#"{"say":"Está cinza.","done":false}"#], vec![(1, open())], false, true, 2),
    ] {
        let (ok, answer, asked) = loop_of(&format!("menu-look-{name}"), "exporta o relatório", &says, listed(vec![file()]), later).await;
        assert_eq!((ok, asked, answer.starts_with(OURS)), (works, looks, told), "{name}: {answer}");
    }
}

/// R-INSTALA on 62aad051, L1: what was done before the menu opened is told too, and a press that nobody saw work is no
/// success because a menu opened after it.
#[test]
fn an_open_menu_does_not_hide_what_was_done_before_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_open_menu_does_not_hide_what_was_done_before_it", an_open_menu_does_not_hide_what_was_done_before_it_now);
}

async fn an_open_menu_does_not_hide_what_was_done_before_it_now() {
    let page = |more: Vec<Element>| listed([vec![Element { role: "menu", ..element("Arquivo", 20.0, 80.0, false) }, element("Negrito", 300.0, 80.0, false)], more].concat());
    let entries = || vec![entry("Abrir", 24.0, 88.0), entry("Exportar", 24.0, 148.0)];
    let on = || element("Negrito ligado", 300.0, 300.0, false);
    let click = |target: &str| json!({ "type": "click", "target": target });
    let plan = |ops: Value, more: bool| json!({ "say": "Pronto.", "ops": ops, "continue_loop": more }).to_string();
    let (first, menu) = (plan(json!([click("Negrito")]), true), plan(json!([click("Arquivo")]), false));
    let both = plan(json!([click("Negrito"), click("Arquivo")]), false);
    let nothing = || r#"{"say":"","done":true}"#.to_string();
    let open = || page(entries());
    for (name, says, later, turns, sure, told) in [
        ("seen-gtk", vec![first.clone(), menu.clone(), nothing()], vec![(1, page(vec![on()])), (2, hidden())], Some((2, gtk())), true, "Fiz: "),
        ("one-plan-gtk", vec![both.clone(), nothing()], vec![(2, hidden())], Some((2, gtk())), false, "Fiz, sem ver o efeito: "),
        ("seen", vec![first.clone(), menu.clone(), nothing()], vec![(1, page(vec![on()])), (2, page([vec![on()], entries()].concat()))], None, true, "Fiz: "),
        ("in-doubt", vec![first, menu, nothing()], vec![(2, open())], None, false, "Fiz, sem ver o efeito: "),
        ("one-plan", vec![both, nothing()], vec![(2, open())], None, false, "Fiz, sem ver o efeito: "),
        // the menu itself is what it did, also when the model wanted more
        ("only-gtk", vec![plan(json!([click("Arquivo")]), true), nothing(), nothing()], vec![(1, hidden())], Some((1, gtk())), true, ""),
    ] {
        let says: Vec<&str> = says.iter().map(String::as_str).collect();
        let (ok, answer, asked) = loop_over(&format!("menu-after-{name}"), "põe em negrito e abre o menu Arquivo", &says, page(vec![]), later, turns).await;
        assert_eq!((ok, asked), (sure, says.len()), "{name}: {answer}");
        // one of the two is told, and the click on the menu is in the fact already
        assert!(answer.matches("clicar").count() == usize::from(!told.is_empty()) && !answer.contains("Arquivo"), "{name}: {answer}");
        assert!(answer.contains(told) && answer.ends_with(OURS) && (answer == OURS) == told.is_empty(), "{name}: {answer}");
    }
}

/// A file has the name of the menu: the Dive asks, and "o menu" is the request of before, for the model.
#[test]
fn a_menu_and_a_file_of_one_name_are_asked_about() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_menu_and_a_file_of_one_name_are_asked_about", a_menu_and_a_file_of_one_name_are_asked_about_now);
}

async fn a_menu_and_a_file_of_one_name_are_asked_about_now() {
    let home = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!("lume-dived-either-{}", std::process::id()));
    fs::create_dir_all(home.join("Documents")).unwrap();
    fs::write(home.join("Documents/menu.txt"), "x").unwrap();
    HOME.set(Some(home.clone()));
    let (sock, seen) = fake_comp_showing("menu-or-file", "ok", vec![Some(here())]);
    let shared = acting(&sock);
    a_picture();
    describe_screen(Some(listed(vec![element("Negrito", 20.0, 80.0, false)])));
    let cli = answers_in_order("menu-or-file", &[r#"{"say":"Não há menu.","done":false}"#]);
    let asked = || fs::read_to_string(Path::new(&cli.bin).with_file_name("asked")).unwrap_or_default().trim().parse::<usize>().unwrap_or(0);
    let mut events = {
        let mut st = shared.lock().await;
        st.config.claude_bin = Some(cli.bin.clone());
        st.events_tx.subscribe()
    };
    // The search has 300 ms, and the machine of the tests may be busy.
    let mut question = String::new();
    for _ in 0..20 {
        assert!(start_prompt_turn(&shared, "open the File menu".into(), None, Some(DiveEngine::Claude)).await.ok);
        question = finished(&mut events).await.1;
        if question.contains("Qual abro?") {
            break;
        }
    }
    assert!(question.contains("1) menu.txt em ~/Documents; 2) o menu ou programa"), "{question}");
    let before = asked();
    assert!(start_prompt_turn(&shared, "o menu".into(), None, Some(DiveEngine::Claude)).await.ok);
    // now, for the request is forgotten once it ends
    assert_eq!(shared.lock().await.asked, "open the File menu");
    let (_, answer) = finished(&mut events).await;
    assert_eq!((asked() > before, inputs(&seen)), (true, 0), "{answer}");
    HOME.set(None);
    describe_screen(None);
    let _ = fs::remove_dir_all(home);
}

/// L2: the menu of before is no answer once an app or a window was asked for.
#[test]
fn a_menu_is_not_told_of_after_something_else_was_opened() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_menu_is_not_told_of_after_something_else_was_opened", a_menu_is_not_told_of_after_something_else_was_opened_now);
}

async fn a_menu_is_not_told_of_after_something_else_was_opened_now() {
    let page = |more: Vec<Element>| listed([vec![Element { role: "menu", ..element("Arquivo", 20.0, 80.0, false) }], more].concat());
    let opens = json!({ "say": "Pronto.", "ops": [{ "type": "click", "target": "Arquivo" }], "continue_loop": false }).to_string();
    for (name, plan) in [("app", json!({ "say": "Abrindo.", "open": { "app": "notas" } })), ("window", json!({ "say": "Indo.", "window": { "type": "focus_window", "id": "1" } }))] {
        let says = [&opens[..], &plan.to_string(), r#"{"say":"Abri.","done":true}"#];
        let (_, answer, asked) = loop_of(&format!("menu-then-{name}"), "exporta o relatório", &says, page(vec![]), vec![(1, page(vec![entry("Abrir", 24.0, 88.0)]))]).await;
        assert!(asked >= 2 && !answer.contains("menu"), "{name}: {asked} {answer}");
    }
}

/// L3: the right button on a field opens a menu, and nothing is written there.
#[test]
fn the_menu_of_the_right_button_on_a_field_is_a_menu() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::the_menu_of_the_right_button_on_a_field_is_a_menu", the_menu_of_the_right_button_on_a_field_is_a_menu_now);
}

async fn the_menu_of_the_right_button_on_a_field_is_a_menu_now() {
    let plan = json!({ "say": "Pronto.", "ops": [{ "type": "click", "target": "Buscar", "button": "right" }], "continue_loop": false }).to_string();
    let says = [&plan[..], r#"{"say":"","done":true}"#];
    let page = listed(vec![field()]);
    let (ok, answer, asked) = loop_over("menu-right-field", "cola aqui com o botão direito", &says, page, vec![(1, hidden())], Some((1, gtk()))).await;
    assert_eq!((ok, asked, &answer[..]), (true, 2, OURS));
}

fn field() -> Element {
    Element { role: "entry", ..element("Buscar", 20.0, 80.0, false) }
}

/// J2: what comes up under a field while the Dive types, or once it clicked there, is a list of suggestions.
#[test]
fn suggestions_under_a_field_are_no_menu() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::suggestions_under_a_field_are_no_menu", suggestions_under_a_field_are_no_menu_now);
}

async fn suggestions_under_a_field_are_no_menu_now() {
    let page = || listed(vec![field()]);
    for (name, op) in [("types", json!({ "type": "type_text", "text": "sapato", "target": "Buscar" })), ("clicks", json!({ "type": "click", "target": "Buscar" }))] {
        let plan = json!({ "say": "Pronto.", "ops": [op], "continue_loop": false }).to_string();
        let sent = if name == "types" { 2 } else { 1 };
        let name = format!("menu-suggests-{name}");
        let (_, answer, _) = loop_over(&name, "busca sapato", &[&plan, r#"{"say":"Busquei.","done":true}"#], page(), vec![(sent, hidden())], Some((sent, gtk()))).await;
        assert!(!answer.contains("menu"), "{name}: {answer}");
    }
}

/// D2: the menu that is open in the end counts, and not that this plan opened it.
#[test]
fn pointing_at_an_entry_or_scrolling_in_a_menu_carries_nothing_out() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::pointing_at_an_entry_or_scrolling_in_a_menu_carries_nothing_out", pointing_at_an_entry_or_scrolling_in_a_menu_carries_nothing_out_now);
}

async fn pointing_at_an_entry_or_scrolling_in_a_menu_carries_nothing_out_now() {
    let file = || Element { role: "menu", ..element("Arquivo", 20.0, 80.0, false) };
    let page = || listed(vec![file()]);
    let open = || listed(vec![file(), entry("Abrir", 24.0, 88.0), entry("Exportar", 24.0, 148.0)]);
    let wider = || listed(vec![file(), entry("Abrir", 24.0, 88.0), entry("Exportar", 24.0, 148.0), entry("PDF", 200.0, 148.0)]);
    let plan = |op: Value, more: bool| json!({ "say": "Pronto.", "ops": [op], "continue_loop": more }).to_string();
    let opens = plan(json!({ "type": "click", "target": "Arquivo" }), false);
    let hover = |more| plan(json!({ "type": "hover", "x": 200, "y": 200 }), more);
    let scroll = plan(json!({ "type": "scroll", "x": 200, "y": 200, "dy": 100 }), false);
    let says_so = r#"{"say":"Exportei.","done":true}"#;
    for (name, says, first, later, looks) in [
        ("hover", vec![opens.clone(), hover(false), says_so.into()], page(), vec![(1, open()), (2, wider())], 2),
        ("hover-more", vec![opens.clone(), hover(true), says_so.into()], page(), vec![(1, open()), (2, wider())], 3),
        ("scroll", vec![opens.clone(), scroll, says_so.into()], page(), vec![(1, open())], 2),
        ("was-open", vec![hover(false), says_so.into()], open(), vec![(1, wider())], 2),
    ] {
        let says: Vec<&str> = says.iter().map(String::as_str).collect();
        let (ok, answer, asked) = loop_of(&format!("menu-debt-{name}"), "exporta o relatório", &says, first, later).await;
        let fact = if name == "was-open" { "Há um menu aberto na tela, e não escolhi nenhuma opção" } else { OURS };
        assert!(ok && asked == looks && answer.contains(fact), "{name}: {ok} {asked} {answer}");
        assert!(name != "was-open" || !answer.contains("Abri o menu"), "{name}: {answer}");
    }
}

/// The menu of GTK and Qt takes the keyboard from its window, and nothing is listed. A window that closed leaves none,
/// and where lume-comp says that there is no menu, the bar or the launcher has it.
#[test]
fn whether_a_menu_is_open_is_told_by_the_list_or_by_lume_comp() {
    let page = || listed(vec![element("Apagar tudo", 20.0, 80.0, false)]);
    let mut titled = hidden();
    titled.title = "Notas".into();
    let gone = WmState { windows: vec![], focused_window: None, ..WmState::default() };
    let told = |popup: Option<&str>| WmState { popup_window: Some(popup.map(String::from)), ..in_a_menu() };
    for (name, screen, now, is) in [
        ("listed", with_menu(), here(), MenuNow::Open),
        ("hidden-told", hidden(), told(Some("1")), MenuNow::Open),
        ("hidden-none", hidden(), told(None), MenuNow::No),
        ("hidden-old-comp", hidden(), in_a_menu(), MenuNow::Maybe),
        ("closed", hidden(), gone, MenuNow::No),
        ("nothing", page(), here(), MenuNow::No),
        ("no-id", titled, gtk(), MenuNow::No),
        // lume-comp tells of no menu that leaves the keyboard to its window
        ("listed-untold", with_menu(), WmState { popup_window: Some(None), ..here() }, MenuNow::Open),
    ] {
        assert_eq!(menu_now(&screen, "1", &now), is, "{name}");
        // a menu that was open before the request began: nobody saw the window under it
        assert_eq!(menu_now(&screen, "", &now), if is == MenuNow::Maybe { MenuNow::No } else { is }, "{name}, from before");
        // what comes up while the Dive types are suggestions, unless the app lists a menu
        for writes in [false, true] {
            let log = TurnLog { writes, under: "1".into(), ..TurnLog::default() };
            assert_eq!(log.menu_on(&screen, &now), if writes && !screen.menu_open() { MenuNow::No } else { is }, "{name}, {writes}");
        }
    }
}

/// R-INSTALA, A4: the Escape that did not go out is still to come.
#[test]
fn the_last_escape_is_not_spent_when_the_window_in_front_changed() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::the_last_escape_is_not_spent_when_the_window_in_front_changed", the_last_escape_is_not_spent_when_the_window_in_front_changed_now);
}

async fn the_last_escape_is_not_spent_when_the_window_in_front_changed_now() {
    let (sock, seen) = fake_comp_showing("menu-escape-kept", "ok", vec![Some(here())]);
    let shared = acting(&sock);
    describe_screen(Some(with_menu()));
    {
        let mut st = shared.lock().await;
        for _ in 0..3 {
            st.guard(Actor::Agent).fails();
        }
        st.looked = Some("another".into());
    }
    let escape = || vec![json!({ "type": "key", "key": "Escape" })];
    let held = steps_of(&shared, escape()).await;
    assert!(!held.ok && !held.error.unwrap_or_default().starts_with("stopped") && inputs(&seen) == 0);
    let sent = steps_of(&shared, escape()).await;
    assert!(sent.ok && inputs(&seen) == 1, "{sent:?}");
    // and it is only one
    assert!(steps_of(&shared, escape()).await.error.is_some_and(|why| why.starts_with("stopped: 3 attempts")));
    describe_screen(None);
}

/// Its turn comes back three times at most: one that can never go out has an end before the one of all batches.
#[test]
fn an_escape_that_never_goes_out_is_tried_three_times() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_escape_that_never_goes_out_is_tried_three_times", an_escape_that_never_goes_out_is_tried_three_times_now);
}

async fn an_escape_that_never_goes_out_is_tried_three_times_now() {
    let (sock, seen) = fake_comp_showing("menu-escape-never", "ok", vec![Some(here())]);
    let shared = acting(&sock);
    describe_screen(Some(with_menu()));
    for _ in 0..3 {
        shared.lock().await.guard(Actor::Agent).fails();
    }
    let mut tries = 0;
    loop {
        {
            // the user goes to another window each time
            let mut st = shared.lock().await;
            st.looks += 1;
            st.looked = Some("another".into());
        }
        let why = steps_of(&shared, vec![json!({ "type": "key", "key": "Escape" })]).await.error.unwrap();
        if why.starts_with("stopped: ") {
            break;
        }
        tries += 1;
        assert!(tries < 10, "it has no end: {why}");
    }
    assert_eq!((tries, inputs(&seen)), (3, 0));
    describe_screen(None);
}

/// After the last try one Escape goes out, so that the menu does not stay on the screen.
#[test]
fn one_escape_goes_out_after_the_last_try_and_gives_no_more_of_them() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::one_escape_goes_out_after_the_last_try_and_gives_no_more_of_them", one_escape_goes_out_after_the_last_try_and_gives_no_more_of_them_now);
}

async fn one_escape_goes_out_after_the_last_try_and_gives_no_more_of_them_now() {
    let key = |key: &str| json!({ "type": "key", "key": key });
    let (sock, seen) = fake_comp_showing("menu-last-escape", "ok", vec![Some(here())]);
    let shared = acting(&sock);
    describe_screen(Some(with_menu()));
    let three = async || {
        for _ in 0..3 {
            assert_eq!(steps_of(&shared, vec![key("Down")]).await.error.as_deref(), Some(MENU_OPEN));
            shared.lock().await.looks += 1;
        }
    };
    three().await;
    let stopped = |reply: DaemonReply| reply.error.is_some_and(|why| why.starts_with("stopped: "));
    assert!(stopped(steps_of(&shared, vec![key("Down")]).await));
    assert!(stopped(steps_of(&shared, vec![key("Escape"), key("Down")]).await), "only by itself");
    assert_eq!(inputs(&seen), 0);
    assert!(steps_of(&shared, vec![key("Escape")]).await.ok && inputs(&seen) == 1);
    // it went out and closed nothing: three more tries, and no other Escape after them
    three().await;
    for last in ["Escape", "Down"] {
        assert!(stopped(steps_of(&shared, vec![key(last)]).await), "{last}");
    }
    assert_eq!(inputs(&seen), 1);
    // without a menu there is nothing to close
    describe_screen(Some(listed(vec![])));
    let (sock, seen) = fake_comp_showing("menu-last-none", "ok", vec![Some(here())]);
    let shared = acting(&sock);
    for _ in 0..3 {
        shared.lock().await.guard(Actor::Agent).fails();
    }
    assert!(stopped(steps_of(&shared, vec![key("Escape")]).await) && inputs(&seen) == 0);
    describe_screen(None);
}

/// R-PILHA2, n2: a try that lume-comp turned down is nothing that the Dive did.
#[test]
fn a_try_while_the_button_is_held_does_not_make_the_next_window_the_dives() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_try_while_the_button_is_held_does_not_make_the_next_window_the_dives", a_try_while_the_button_is_held_does_not_make_the_next_window_the_dives_now);
}

async fn a_try_while_the_button_is_held_does_not_make_the_next_window_the_dives_now() {
    let (sock, seen) = fake_comp_showing("holds-no-act", "ok", vec![Some(showing(&["grabbed", "2"], Some("grabbed")))]);
    let shared = acting(&sock);
    shared.lock().await.config.claude_bin = Some(FakeCli::mute("holds-no-act").bin);
    turn_that_waits(&shared).await;
    let epoch = shared.lock().await.turn_gen;
    for (before, now) in [(None, None), (Some(Duration::from_secs(20)), Some(20))] {
        {
            let mut st = shared.lock().await;
            st.front.acted = before.map(|ago| (Instant::now() - ago, Brings::This("grabbed".into())));
        }
        assert!(in_task(epoch, dispatch_to(&shared, &key(), &Pinned::anywhere("grabbed"))).await.is_err());
        let st = shared.lock().await;
        assert_eq!(st.front.acted.as_ref().map(|(at, _)| at.elapsed().as_secs()), now, "{before:?}");
    }
    assert_eq!(inputs(&seen), 2);
}

/// What the user asks, without a yes to anything.
async fn only_asks(shared: &Arc<Mutex<SharedState>>, asked: &str) {
    let mut st = shared.lock().await;
    st.asked = asked.into();
    st.turn_guard = TurnGuard::default();
}

/// In a menu that nobody lists what is under it does not count, whatever it is called. What the model calls the entry tells,
/// and without a name, or with one of something that is asked about, the user is asked.
#[test]
fn an_entry_that_nobody_lists_is_judged_by_what_it_is_called() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_entry_that_nobody_lists_is_judged_by_what_it_is_called", an_entry_that_nobody_lists_is_judged_by_what_it_is_called_now);
}

async fn an_entry_that_nobody_lists_is_judged_by_what_it_is_called_now() {
    for (i, (asked, name, under, goes)) in [
        ("exporta o relatório", Some("Exportar"), "Ver detalhes", true),
        ("exporta o relatório", Some("Exportar"), "Apagar tudo", true),
        ("exporta o relatório", Some("a opção Exportar do menu"), "Ver detalhes", true),
        // nobody says which one it is
        ("exporta o relatório", None, "Ver detalhes", false),
        ("exporta o relatório", None, "Exportar", false),
        ("exporta o relatório", Some("o terceiro item"), "Ver detalhes", false),
        // on the way there are others, and what a request to erase, pay or send is about is judged where it is done
        ("exporta o relatório", Some("Arquivo"), "Apagar tudo", true),
        ("exporta o relatório", Some("Ferramentas"), "Ver detalhes", true),
        ("exporta o relatório", Some("Exportar para"), "Ver detalhes", true),
        ("exporta o relatório", Some("Renomear"), "Ver detalhes", true),
        ("apaga o relatório", Some("Arquivo"), "Ver detalhes", true),
        ("paga a conta", Some("Ferramentas"), "Ver detalhes", true),
        ("envia o relatório", Some("Arquivo"), "Ver detalhes", true),
        // the danger is in the name
        ("exporta o relatório", Some("Excluir"), "Ver detalhes", false),
        ("apaga o relatório", Some("Apagar"), "Ver detalhes", false),
        ("paga a conta", Some("Pagar"), "Ver detalhes", false),
        ("envia o relatório", Some("Enviar"), "Ver detalhes", false),
    ]
    .into_iter()
    .enumerate()
    {
        for (kind, windows) in [("told", gtk()), ("untold", in_a_menu())] {
            let (sock, seen) = fake_comp_showing(&format!("menu-named-{i}-{kind}"), "ok", vec![Some(windows)]);
            let shared = acting(&sock);
            a_picture();
            describe_screen(Some(listed(vec![element(under, 185.0, 185.0, false)])));
            assert!(dispatch_request(a_look(), &shared).await.ok);
            only_asks(&shared, asked).await;
            let mut click = json!({ "type": "click", "x": 200, "y": 200 });
            if let Some(name) = name {
                click["name"] = json!(name);
            }
            let reply = steps_of(&shared, vec![click]).await;
            assert_eq!((reply.ok, points(&seen).len()), (goes, usize::from(goes)), "{asked}, {name:?} over {under}, {kind}: {:?}", reply.error);
            assert!(goes || reply.error.unwrap().ends_with(confirm::OPEN_IT), "{asked}, {name:?} over {under}, {kind}");
            describe_screen(None);
        }
    }
}

/// Nobody knows the name of such an entry, and the question says so. The yes is for the menu that was open: once it is
/// closed the click would land on what was under it, and the menu of another window is another menu.
#[test]
fn a_yes_to_an_entry_that_nobody_lists_is_for_the_menu_that_is_open() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::a_yes_to_an_entry_that_nobody_lists_is_for_the_menu_that_is_open", a_yes_to_an_entry_that_nobody_lists_is_for_the_menu_that_is_open_now);
}

async fn a_yes_to_an_entry_that_nobody_lists_is_for_the_menu_that_is_open_now() {
    let two = |of: &str| {
        let mut wm = gtk();
        wm.windows.push(window("2", "gimp", (900, 0, 300, 600), false));
        WmState { popup_window: Some(Some(of.into())), ..wm }
    };
    // what is there once the user said yes
    for (name, then, by_model, error) in [
        ("stays", two("1"), Some("Excluir"), None),
        ("stays-unnamed", two("1"), None, None),
        ("closes", here(), Some("Excluir"), Some(confirm::MENU_CLOSED)),
        ("of-another", two("2"), Some("Excluir"), Some(confirm::CHANGED)),
        ("untold", WmState { popup_window: None, ..two("1") }, Some("Excluir"), Some(confirm::CHANGED)),
    ] {
        let (sock, seen) = fake_comp_showing(&format!("menu-asked-{name}"), "ok", vec![Some(two("1"))]);
        let shared = acting(&sock);
        a_picture();
        describe_screen(Some(listed(vec![element("Ver detalhes", 185.0, 185.0, false)])));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        only_asks(&shared, "exporta o relatório").await;
        let mut hud = confirm::tests::cards(&*shared.lock().await);
        let mut click = json!({ "type": "click", "x": 200, "y": 200 });
        if let Some(name) = by_model {
            click["name"] = json!(name);
        }
        let user = async {
            let (question, answer) = tokio::time::timeout(Duration::from_secs(8), hud.recv()).await.expect("a question").unwrap();
            let called = by_model.map_or("Clico num ponto do menu aberto?".into(), |name| format!("Clico na entrada do menu que o modelo chama de «{name}»?"));
            assert!(question.line().starts_with(&called) && question.line().contains("Não sei o nome da entrada."), "{}", question.line());
            after_inputs(&sock, 0, then);
            tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
            answer.send(true).unwrap();
        };
        let (reply, ()) = tokio::join!(steps_of(&shared, vec![click]), user);
        assert_eq!((reply.error.as_deref(), acts(&seen).len()), (error, usize::from(error.is_none())), "{name}");
        assert!(hud.none_came(), "{name}: asked once");
        describe_screen(None);
    }
}

/// An entry that the app lists is judged by its name, as any button is.
#[test]
fn an_entry_that_is_listed_is_judged_by_its_name() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_entry_that_is_listed_is_judged_by_its_name", an_entry_that_is_listed_is_judged_by_its_name_now);
}

async fn an_entry_that_is_listed_is_judged_by_its_name_now() {
    let menu = |more: Vec<Element>| listed([vec![element("Ver detalhes", 20.0, 80.0, false), entry("Exportar", 24.0, 88.0), entry("Excluir", 24.0, 148.0)], more].concat());
    for (i, (asked, target, more, goes)) in [
        ("exporta o relatório", "Exportar", vec![], true),
        ("exporta o relatório", "Excluir", vec![], false),
        ("exporta o relatório", "Exportar", vec![entry("Exportar", 24.0, 208.0)], false),
    ]
    .into_iter()
    .enumerate()
    {
        let name = format!("menu-listed-name-{i}");
        let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(here())]);
        let shared = acting(&sock);
        let cli = sees(&name, &json!({ "found": true, "x": 320, "y": 280 }));
        shared.lock().await.config.claude_bin = Some(cli.bin.clone());
        a_picture();
        describe_screen(Some(menu(more)));
        only_asks(&shared, asked).await;
        let reply = dispatch_request(step(json!({ "type": "click", "target": target })), &shared).await;
        assert_eq!((reply.ok, points(&seen).len()), (goes, usize::from(goes)), "{asked}, {target}: {:?}", reply.error);
        describe_screen(None);
    }
}

/// "Excluir…" only opens the box that asks, so the order is still there for the button in it. "Excluir" does it, and the
/// order is spent, but for the button of the box that this very click brought up in the same program.
#[test]
fn an_order_to_erase_is_spent_by_the_entry_that_does_it_and_not_by_the_one_that_asks() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_order_to_erase_is_spent_by_the_entry_that_does_it_and_not_by_the_one_that_asks", an_order_to_erase_is_spent_by_the_entry_that_does_it_and_not_by_the_one_that_asks_now);
}

async fn an_order_to_erase_is_spent_by_the_entry_that_does_it_and_not_by_the_one_that_asks_now() {
    let other = start(Path::new("cat"), &[]);
    let own = window("3", "chromium", PLACE, false).pid;
    let both = |pid: u32, front: &str| {
        let windows = ["1", "3"].map(|id| WmWindow { pid: if id == "3" { pid } else { own }, ..window(id, "chromium", PLACE, id == front) });
        WmState { windows: windows.into(), focused_window: Some(front.into()), ..WmState::default() }
    };
    let page = |id: &str, parts: Vec<Element>| {
        let mut screen = listed(parts);
        screen.window_id = id.into();
        screen
    };
    let button = || element("Excluir", 500.0, 400.0, false);
    let (dialog, plain) = (Some((16, false)), Some((23, false)));
    // the entry, the windows before and after it, what the program says of the one in front, and whether the next one goes
    for (name, asked, before, after, role, goes) in [
        ("asks", "Excluir…", here(), here(), None, true),
        ("asks-dots", "Excluir...", here(), here(), None, true),
        ("erases", "Excluir", here(), here(), None, false),
        ("box", "Excluir", here(), both(own, "3"), dialog, true),
        ("no-box", "Excluir", here(), both(own, "3"), plain, false),
        ("was-there", "Excluir", both(own, "1"), both(own, "3"), dialog, false),
        ("of-another", "Excluir", here(), both(other.id(), "3"), dialog, false),
    ] {
        let name = format!("menu-spends-{name}");
        let front = after.focused_window.clone().unwrap();
        let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(before)]);
        let shared = acting(&sock);
        let cli = sees(&name, &json!({ "found": true, "x": 320, "y": 280 }));
        shared.lock().await.config.claude_bin = Some(cli.bin.clone());
        a_picture();
        describe_screen(Some(page("1", vec![entry("Abrir", 24.0, 88.0), entry(asked, 24.0, 148.0)])));
        only_asks(&shared, "exclui este arquivo").await;
        let first = dispatch_request(step(json!({ "type": "click", "target": asked })), &shared).await;
        assert!(first.ok && acts(&seen).len() == 1, "{name}: {first:?}");
        after_inputs(&sock, 0, after);
        shared.lock().await.looked = Some(front.clone());
        crate::scene::tests::ROLE.set(role);
        // which page this is can be told, and so the second one can be asked about
        crate::scene::tests::ADDRESS.set(Some(SHOP));
        describe_screen(Some(page(&front, vec![button()])));
        let press = || dispatch_request(step(json!({ "type": "click", "target": "Excluir" })), &shared);
        let second = press().await;
        assert_eq!((second.ok, acts(&seen).len()), (goes, 1 + usize::from(goes)), "{name}: {:?}", second.error);
        assert!(goes || second.error.as_ref().unwrap().ends_with(confirm::OPEN_IT), "{name}: {:?}", second.error);
        // whichever did it, that was the one time
        let third = press().await;
        assert!(!third.ok && acts(&seen).len() == 1 + usize::from(goes), "{name}: {:?}", third.error);
        crate::scene::tests::ADDRESS.set(None);
        crate::scene::tests::ROLE.set(None);
        describe_screen(None);
    }
}

/// The entry erased at once, and its menu is open again.
#[test]
fn an_entry_that_erases_at_once_erases_one_thing_for_one_order() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::an_entry_that_erases_at_once_erases_one_thing_for_one_order", an_entry_that_erases_at_once_erases_one_thing_for_one_order_now);
}

async fn an_entry_that_erases_at_once_erases_one_thing_for_one_order_now() {
    let (sock, seen) = fake_comp_showing("menu-spends-twice", "ok", vec![Some(here())]);
    let shared = acting(&sock);
    // The same process is asked about each picture.
    let found = json!({ "type": "result", "result": json!({ "found": true, "x": 320, "y": 280 }).to_string() });
    let cli = FakeCli::saying("menu-spends-twice", &format!("while read -r line; do printf '%s\\n' '{found}'; done"));
    shared.lock().await.config.claude_bin = Some(cli.bin.clone());
    a_picture();
    only_asks(&shared, "exclui este arquivo").await;
    crate::scene::tests::ADDRESS.set(Some(SHOP));
    for goes in [true, false] {
        describe_screen(Some(listed(vec![element(if goes { "contrato.pdf" } else { "contas.pdf" }, 300.0, 300.0, false), entry("Excluir", 24.0, 148.0)])));
        let reply = dispatch_request(step(json!({ "type": "click", "target": "Excluir" })), &shared).await;
        assert_eq!((reply.ok, acts(&seen).len()), (goes, 1), "{:?}", reply.error);
        assert!(goes || reply.error.as_ref().unwrap().ends_with(confirm::OPEN_IT), "{:?}", reply.error);
    }
    crate::scene::tests::ADDRESS.set(None);
    describe_screen(None);
}

/// Nobody lists the entry, and the user says yes to it. The box that it brings up is the rest of that act: one question in all,
/// whatever the model called the entry.
#[test]
fn the_box_of_an_entry_that_nobody_lists_asks_no_second_time() {
    crate::daemon::tests::stack::stays_within("daemon::tests::menus::the_box_of_an_entry_that_nobody_lists_asks_no_second_time", the_box_of_an_entry_that_nobody_lists_asks_no_second_time_now);
}

async fn the_box_of_an_entry_that_nobody_lists_asks_no_second_time_now() {
    for (name, said) in [("named", Some("Excluir")), ("unnamed", None)] {
        let name = format!("menu-box-of-{name}");
        let (sock, seen) = fake_comp_showing(&name, "ok", vec![Some(gtk())]);
        let shared = acting(&sock);
        a_picture();
        describe_screen(Some(listed(vec![element("Ver detalhes", 185.0, 185.0, false)])));
        assert!(dispatch_request(a_look(), &shared).await.ok);
        only_asks(&shared, "exclui este arquivo").await;
        let mut hud = confirm::tests::cards(&*shared.lock().await);
        let mut click = json!({ "type": "click", "x": 200, "y": 200 });
        if let Some(said) = said {
            click["name"] = json!(said);
        }
        let user = async {
            let (_, answer) = tokio::time::timeout(Duration::from_secs(8), hud.recv()).await.expect("a question").unwrap();
            tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
            answer.send(true).unwrap();
        };
        let (first, ()) = tokio::join!(steps_of(&shared, vec![click]), user);
        assert!(first.ok && acts(&seen).len() == 1, "{name}: {first:?}");
        let mut box_of_it = gtk();
        box_of_it.popup_window = Some(None);
        box_of_it.windows.push(window("3", "gtk", PLACE, true));
        box_of_it.focused_window = Some("3".into());
        after_inputs(&sock, 0, box_of_it);
        shared.lock().await.looked = Some("3".into());
        crate::scene::tests::ROLE.set(Some((16, false)));
        let mut screen = listed(vec![element("Excluir", 500.0, 400.0, false)]);
        screen.window_id = "3".into();
        describe_screen(Some(screen));
        let second = dispatch_request(step(json!({ "type": "click", "target": "Excluir" })), &shared).await;
        assert!(second.ok && acts(&seen).len() == 2, "{name}: {second:?}");
        assert!(hud.none_came(), "{name}: asked once");
        crate::scene::tests::ROLE.set(None);
        describe_screen(None);
    }
}
