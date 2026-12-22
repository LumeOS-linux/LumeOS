// SPDX-License-Identifier: GPL-3.0-or-later
//! What typing has to keep whoever writes it: a text goes whole, once and to one window, and the Enter only
//! after all of it is in sight. It asks the steps themselves, as the socket does, and knows nothing of how
//! the text is cut or watched.

use super::*;
use crate::actions::tests::describe_screen;
use crate::scene::tests::{FIELD, element};
use crate::scene::{Element, Scene};

const PLACE: (i32, i32, i32, i32) = (0, 0, 800, 600);

fn in_front_is(id: &str) -> WmState {
    WmState { windows: vec![window(id, "firefox", PLACE, true)], focused_window: Some(id.into()), ..WmState::default() }
}

/// An app that takes in what it is sent at its own pace.
#[derive(Clone, Copy)]
struct App {
    /// Letters on the screen for each millisecond since the first of them went out.
    pace: f64,
    /// It never shows more than these.
    most: usize,
    /// It does not answer for this long, once it has begun.
    silent: Duration,
    /// Another window, which the Dive may use too, takes the keyboard.
    moves: Option<Moves>,
    /// Each text finds the field empty, as in a chat that was just opened.
    empties: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Moves {
    /// Between the click on the field and the text, which are two steps.
    AfterTheClick,
    BeforeTheText,
    /// The field shows something else, and it would be typed again.
    BeforeTheSecondTry,
    BeforeTheEnter,
}

const SLOW: App = App { pace: 6.0, most: usize::MAX, silent: Duration::ZERO, moves: None, empties: false };

struct Typing {
    shared: Arc<Mutex<SharedState>>,
    seen: Arc<std::sync::Mutex<Vec<Value>>>,
    sock: std::path::PathBuf,
}

impl Typing {
    fn into_an(app: App, name: &str) -> Self {
        let (sock, seen) = fake_comp_showing(&format!("typing-{name}"), "ok", vec![Some(in_front_is("1"))]);
        let shared = acting(&sock);
        let mut scene = Scene::empty(1, Some(&window("1", "firefox", PLACE, true)), "");
        // an editor that has the keyboard, or a field of one line, which is typed again when it shows something else
        let line = if app.moves == Some(Moves::BeforeTheSecondTry) { 1 << 26 } else { 1 << 17 };
        scene.elements = vec![Element { id: 8, role: "text", states: 1 << 7 | 1 << 12 | line, ..element("Mensagem", 80.0, 200.0, false) }];
        describe_screen(Some(scene));
        if app.moves == Some(Moves::AfterTheClick) {
            after_inputs(&sock, 1, in_front_is("2"));
        }
        let (sent, mut began, socket) = (Arc::clone(&seen), None, sock.clone());
        let moves_at = move |when| if app.moves == Some(when) { after_inputs(&socket, 0, in_front_is("2")) };
        FIELD.set(Some(Box::new(move || {
            let all = typed(&sent).concat();
            if all.is_empty() {
                moves_at(Moves::BeforeTheText);
                return Some(String::new());
            }
            let since = began.get_or_insert_with(Instant::now).elapsed();
            if since < app.silent {
                return None;
            }
            if app.empties && typed(&sent).len() > 1 {
                return typed(&sent).pop();
            }
            let shown: String = all.chars().take(((since.as_millis() as f64 * app.pace) as usize).min(app.most)).collect();
            if shown == all {
                moves_at(Moves::BeforeTheEnter);
            } else if !shown.is_empty() {
                moves_at(Moves::BeforeTheSecondTry);
            }
            Some(shown)
        })));
        Self { shared, seen, sock }
    }

    async fn types(&self, text: &str) -> DaemonReply {
        self.does(vec![json!({ "type": "type_text", "text": text, "submit": true })]).await
    }

    async fn does(&self, steps: Vec<Value>) -> DaemonReply {
        let ask = ClientRequest::McpSteps { steps, reason: None, coord_space: None };
        let reply = tokio::time::timeout(Duration::from_secs(60), dispatch_request(ask, &self.shared)).await.expect("it ends");
        FIELD.set(None);
        describe_screen(None);
        reply
    }

    fn enters(&self) -> usize {
        self.sent().iter().flat_map(|r| r["ops"].as_array().unwrap().clone()).filter(|op| op["keys"][0] == "Return").count()
    }

    fn sent(&self) -> Vec<Value> {
        batches(&self.seen)
    }
}

fn batches(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<Value> {
    seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").cloned().collect()
}

/// The pieces of text that went out, in order.
fn typed(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<String> {
    let ops = batches(seen).into_iter().flat_map(|r| r["ops"].as_array().unwrap().clone());
    ops.filter_map(|op| op["text"].as_str().map(String::from)).collect()
}

/// More than one batch of lume-comp takes, with letters of more than one byte.
fn long() -> String {
    format!("Início {} fim", "ação ".repeat(2500))
}

#[tokio::test]
async fn a_long_text_goes_once_and_its_enter_waits_for_all_of_it() {
    // it still grows long after a short text would be there, and it is silent for a while
    for (name, app) in [("grows", SLOW), ("silent", App { silent: Duration::from_millis(1500), ..SLOW })] {
        let text = long();
        let typing = Typing::into_an(app, name);
        let began = Instant::now();
        let reply = typing.types(&text).await;
        assert!(reply.ok, "{name}: {:?}", reply.error);
        assert!(typed(&typing.seen).concat() == text, "{name}: all of it, once, in order");
        let last = typing.sent().last().unwrap().clone();
        assert_eq!((typing.enters(), &last["ops"][last["ops"].as_array().unwrap().len() - 1]["keys"][0]), (1, &json!("Return")), "{name}");
        let shown = Duration::from_millis((text.chars().count() as f64 / app.pace) as u64);
        assert!(began.elapsed() >= shown, "{name}: Enter went out before all of it was in sight");
    }
}

#[tokio::test]
async fn half_a_text_is_never_sent_nor_typed_again() {
    let text = long();
    // it stops in the middle, or it is so slow that nobody can wait for it
    for (name, app) in [("stops", App { most: 9000, ..SLOW }), ("crawls", App { pace: 0.05, ..SLOW })] {
        let typing = Typing::into_an(app, name);
        let reply = typing.types(&text).await;
        assert!(!reply.ok, "{name}");
        assert_eq!(typing.enters(), 0, "{name}: {:?}", reply.error);
        assert!(typed(&typing.seen).concat() == text, "{name}: not typed over what is there");
    }
}

#[tokio::test]
async fn a_short_text_does_not_send_the_one_in_doubt_that_it_was_added_to() {
    // the first one is still coming in when nobody waits for it any more, and what is added is read at once
    for (empties, enters) in [(false, 0), (true, 1)] {
        let typing = Typing::into_an(App { pace: 0.05, empties, ..SLOW }, &format!("added-{empties}"));
        let text = |text: &str, submit: bool| json!({ "type": "type_text", "text": text, "submit": submit });
        let reply = typing.does(vec![text(&"ação ".repeat(120), false), text("a", true)]).await;
        assert_eq!((typed(&typing.seen).len(), typing.enters(), reply.ok), (2, enters, empties), "{empties}: {:?}", reply.error);
    }
}

#[tokio::test]
async fn the_window_that_took_its_place_gets_neither_the_rest_nor_the_enter() {
    let typing = Typing::into_an(SLOW, "moved");
    after_inputs(&typing.sock, 1, in_front_is("2"));
    let text = long();
    let reply = typing.types(&text).await;
    assert!(!reply.ok);
    let parts = typed(&typing.seen);
    assert!(!parts.is_empty() && text.starts_with(&parts.concat()), "what went out is the beginning of it, once");
    assert_eq!(typing.enters(), 0, "{:?}", reply.error);
    assert!(typing.sent().iter().all(|r| r["target_window_id"] == "1"), "nothing for the other window");
}

#[tokio::test]
async fn whatever_was_to_come_next_never_goes_to_another_window() {
    for (moves, texts) in [(Moves::BeforeTheText, 0), (Moves::BeforeTheSecondTry, 1), (Moves::BeforeTheEnter, 1)] {
        let most = if moves == Moves::BeforeTheSecondTry { 3 } else { usize::MAX };
        let typing = Typing::into_an(App { most, moves: Some(moves), ..SLOW }, &format!("{moves:?}"));
        let reply = typing.types("bom dia").await;
        assert!(!reply.ok, "{moves:?}");
        assert_eq!((typed(&typing.seen).len(), typing.enters()), (texts, 0), "{moves:?}: {:?}", reply.error);
        assert!(typing.sent().iter().all(|r| r["target_window_id"] == "1"), "{moves:?}: nothing for the other window");
    }
}

#[tokio::test]
async fn a_text_after_a_click_stays_in_the_window_of_the_click() {
    let click = || json!({ "type": "click", "target": "Mensagem" });
    let text = || json!({ "type": "type_text", "text": "bom dia", "submit": true });
    for (moves, texts, enters) in [(None, 1, 1), (Some(Moves::AfterTheClick), 0, 0), (Some(Moves::BeforeTheText), 0, 0), (Some(Moves::BeforeTheEnter), 1, 0)] {
        let typing = Typing::into_an(App { moves, ..SLOW }, &format!("clicked-{moves:?}"));
        let reply = typing.does(vec![click(), text()]).await;
        assert_eq!((typed(&typing.seen).len(), typing.enters(), reply.ok), (texts, enters, moves.is_none()), "{moves:?}: {:?}", reply.error);
        assert!(typing.sent().iter().all(|r| r["target_window_id"] == "1"), "{moves:?}: nothing for the other window");
    }
}

#[tokio::test]
async fn nobody_waits_for_a_field_of_a_window_that_is_not_in_front() {
    let steps = || vec![json!({ "type": "click", "target": "Mensagem" }), json!({ "type": "type_text", "text": "bom dia" })];
    for (moves, said) in [(Some(Moves::AfterTheClick), FRONT_CHANGED), (None, "\"Mensagem\" did not receive keyboard focus")] {
        let typing = Typing::into_an(App { moves, ..SLOW }, &format!("waits-{moves:?}"));
        // the field never gets the keyboard
        FIELD.set(None);
        let reply = typing.does(steps()).await;
        assert!(reply.error.as_deref().is_some_and(|error| error.contains(said)), "{moves:?}: {:?}", reply.error);
        assert!(typed(&typing.seen).is_empty(), "{moves:?}");
    }
}

#[tokio::test]
async fn a_stop_while_it_comes_in_leaves_the_enter_out() {
    let typing = Typing::into_an(SLOW, "stop");
    let (shared, seen) = (Arc::clone(&typing.shared), Arc::clone(&typing.seen));
    let stop = async {
        while batches(&seen).is_empty() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        shared.lock().await.halt_motion();
        Instant::now()
    };
    let text = long();
    let (reply, stopped) = tokio::join!(Box::pin(typing.types(&text)), stop);
    assert!(!reply.ok && typing.enters() == 0, "{:?}", reply.error);
    assert!(stopped.elapsed() < Duration::from_secs(2), "it does not go on looking: {:?}", stopped.elapsed());
}
