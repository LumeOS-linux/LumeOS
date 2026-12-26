// SPDX-License-Identifier: GPL-3.0-or-later
//! What typing has to keep whoever writes it: a text goes whole, once and to one window, and the Enter only
//! after all of it is in sight. It asks the steps themselves, as the socket does, and knows nothing of how
//! the text is cut or watched.

use super::*;
use crate::actions::tests::{WHILE_READING, describe_screen};
use crate::proof::{GIVEN, GIVEN_AND_TOLD};
use crate::scene::tests::{ADDRESS, FIELD, WORDS, element, says};
use crate::scene::{Element, Scene};

const PLACE: (i32, i32, i32, i32) = (0, 0, 800, 600);

fn in_front_is(id: &str) -> WmState {
    titled(id, "Conversa")
}

fn titled(id: &str, title: &str) -> WmState {
    let shown = lume_wm::WmWindow { title: title.into(), ..window(id, "firefox", PLACE, true) };
    WmState { windows: vec![shown], focused_window: Some(id.into()), ..WmState::default() }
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
    after: AfterEnter,
    /// What its field is called. Only the one of a message is an editor.
    field: &'static str,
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

/// What becomes of a text once Enter went out.
#[derive(Debug, Clone, Copy, PartialEq)]
enum AfterEnter {
    Stays,
    Leaves,
    /// The page puts it back a moment later.
    ComesBack,
    /// Another batch went out, and it may be what emptied the field.
    AnotherBatch,
    /// The field goes too, and the window has the same title.
    FieldLeaves,
    /// Another window takes the front.
    OtherWindow,
    /// The page asks to sign in.
    SignIn,
    /// This comes up, as a notice or in the page.
    Says(&'static str, bool),
    /// The status bar, which was there, said the first and now says the second.
    Status(&'static str, &'static str),
    /// A second later the text comes back, or this is said, as a notice or in the page.
    Later(Option<(&'static str, bool)>),
    /// A button of this name comes up.
    Button(&'static str),
}

const SLOW: App = App { pace: 6.0, most: usize::MAX, silent: Duration::ZERO, moves: None, empties: false, after: AfterEnter::Stays, field: "Mensagem" };

fn status(said: &str) -> crate::scene::Words {
    crate::scene::Words { said: said.into(), ..says("status", true) }
}

struct Typing {
    shared: Arc<Mutex<SharedState>>,
    seen: Arc<std::sync::Mutex<Vec<Value>>>,
    sock: std::path::PathBuf,
}

impl Typing {
    fn into_an(app: App, name: &str) -> Self {
        let (sock, seen) = fake_comp_showing(&format!("typing-{name}"), "ok", vec![Some(in_front_is("1"))]);
        let shared = acting(&sock);
        let mut scene = Scene::empty(1, Some(&in_front_is("1").windows[0]), "");
        // an editor that has the keyboard, or a field of one line, which is typed again when it shows something else
        let line = if app.moves == Some(Moves::BeforeTheSecondTry) || app.field != SLOW.field { 1 << 26 } else { 1 << 17 };
        scene.elements = vec![Element { id: 8, role: "text", states: 1 << 7 | 1 << 12 | line, ..element(app.field, 80.0, 200.0, false) }];
        describe_screen(Some(scene.clone()));
        let way_out = shared.try_lock().unwrap().way_out();
        let mut entered: Option<Instant> = None;
        if app.moves == Some(Moves::AfterTheClick) {
            after_inputs(&sock, 1, in_front_is("2"));
        }
        let (sent, mut began, socket) = (Arc::clone(&seen), None, sock.clone());
        let moves_at = move |when| if app.moves == Some(when) { after_inputs(&socket, 0, in_front_is("2")) };
        WORDS.set(Some(Box::new(move || match app.after {
            AfterEnter::Status(before, _) => vec![says("Bom dia!", false), status(before)],
            _ => vec![says("Bom dia!", false)],
        })));
        FIELD.set(Some(Box::new(move || {
            let all = typed(&sent).concat();
            if app.after != AfterEnter::Stays && enters(&sent) > 0 {
                let first = entered.is_none();
                let since = entered.get_or_insert_with(Instant::now).elapsed();
                let mut now = scene.clone();
                match app.after {
                    AfterEnter::Later(None) if since > Duration::from_millis(1000) => return Some(all),
                    AfterEnter::Later(Some((said, notice))) if since > Duration::from_millis(1000) => WORDS.set(Some(Box::new(move || vec![says("Bom dia!", false), says(said, notice)]))),
                    AfterEnter::ComesBack if since > Duration::from_millis(100) => return Some(all),
                    AfterEnter::AnotherBatch if first => _ = way_out.fetch_add(1, Ordering::AcqRel),
                    AfterEnter::FieldLeaves => now.elements.clear(),
                    AfterEnter::OtherWindow => now.window_id = "2".into(),
                    AfterEnter::SignIn => now.elements.push(Element { id: 9, role: "password", ..element("Senha", 80.0, 300.0, false) }),
                    AfterEnter::Status(_, now) if first => WORDS.set(Some(Box::new(move || vec![says("Bom dia!", false), status(now)]))),
                    AfterEnter::Button(name) => now.elements.push(Element { id: 9, ..element(name, 80.0, 300.0, false) }),
                    AfterEnter::Says(said, notice) if first => WORDS.set(Some(Box::new(move || vec![says("Bom dia!", false), says(said, notice)]))),
                    _ => {}
                }
                describe_screen(Some(now));
                return Some(String::new());
            }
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
        WORDS.set(None);
        describe_screen(None);
        reply
    }

    fn enters(&self) -> usize {
        enters(&self.seen)
    }

    fn sent(&self) -> Vec<Value> {
        batches(&self.seen)
    }
}

fn batches(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<Value> {
    seen.lock().unwrap().iter().filter(|r| r["op"] == "dive_input").cloned().collect()
}

fn enters(seen: &std::sync::Mutex<Vec<Value>>) -> usize {
    batches(seen).iter().flat_map(|r| r["ops"].as_array().unwrap().clone()).filter(|op| op["keys"][0] == "Return").count()
}

/// The pieces of text that went out, in order.
fn typed(seen: &std::sync::Mutex<Vec<Value>>) -> Vec<String> {
    let ops = batches(seen).into_iter().flat_map(|r| r["ops"].as_array().unwrap().clone());
    ops.filter_map(|op| op["text"].as_str().map(String::from)).collect()
}

/// More than one batch of lume-comp takes, with letters of more than one byte.
fn long() -> String {
    format!("Início {} fim", "ação ".repeat(2000))
}

#[test]
fn a_long_text_goes_once_and_its_enter_waits_for_all_of_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_long_text_goes_once_and_its_enter_waits_for_all_of_it", a_long_text_goes_once_and_its_enter_waits_for_all_of_it_now);
}

async fn a_long_text_goes_once_and_its_enter_waits_for_all_of_it_now() {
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

#[test]
fn half_a_text_is_never_sent_nor_typed_again() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::half_a_text_is_never_sent_nor_typed_again", half_a_text_is_never_sent_nor_typed_again_now);
}

async fn half_a_text_is_never_sent_nor_typed_again_now() {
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

#[test]
fn a_short_text_does_not_send_the_one_in_doubt_that_it_was_added_to() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_short_text_does_not_send_the_one_in_doubt_that_it_was_added_to", a_short_text_does_not_send_the_one_in_doubt_that_it_was_added_to_now);
}

async fn a_short_text_does_not_send_the_one_in_doubt_that_it_was_added_to_now() {
    // the first one is still coming in when nobody waits for it any more, and what is added is read at once
    for (empties, enters) in [(false, 0), (true, 1)] {
        let typing = Typing::into_an(App { pace: 0.05, empties, ..SLOW }, &format!("added-{empties}"));
        let text = |text: &str, submit: bool| json!({ "type": "type_text", "text": text, "submit": submit });
        let reply = typing.does(vec![text(&"ação ".repeat(120), false), text("a", true)]).await;
        assert_eq!((typed(&typing.seen).len(), typing.enters(), reply.ok), (2, enters, empties), "{empties}: {:?}", reply.error);
    }
}

#[test]
fn the_window_that_took_its_place_gets_neither_the_rest_nor_the_enter() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::the_window_that_took_its_place_gets_neither_the_rest_nor_the_enter", the_window_that_took_its_place_gets_neither_the_rest_nor_the_enter_now);
}

async fn the_window_that_took_its_place_gets_neither_the_rest_nor_the_enter_now() {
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

#[test]
fn whatever_was_to_come_next_never_goes_to_another_window() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::whatever_was_to_come_next_never_goes_to_another_window", whatever_was_to_come_next_never_goes_to_another_window_now);
}

async fn whatever_was_to_come_next_never_goes_to_another_window_now() {
    for (moves, texts) in [(Moves::BeforeTheText, 0), (Moves::BeforeTheSecondTry, 1), (Moves::BeforeTheEnter, 1)] {
        let most = if moves == Moves::BeforeTheSecondTry { 3 } else { usize::MAX };
        let typing = Typing::into_an(App { most, moves: Some(moves), ..SLOW }, &format!("{moves:?}"));
        let reply = typing.types("bom dia").await;
        assert!(!reply.ok, "{moves:?}");
        assert_eq!((typed(&typing.seen).len(), typing.enters()), (texts, 0), "{moves:?}: {:?}", reply.error);
        assert!(typing.sent().iter().all(|r| r["target_window_id"] == "1"), "{moves:?}: nothing for the other window");
    }
}

#[test]
fn a_text_after_a_click_stays_in_the_window_of_the_click() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_text_after_a_click_stays_in_the_window_of_the_click", a_text_after_a_click_stays_in_the_window_of_the_click_now);
}

async fn a_text_after_a_click_stays_in_the_window_of_the_click_now() {
    let click = || json!({ "type": "click", "target": "Mensagem" });
    let text = || json!({ "type": "type_text", "text": "bom dia", "submit": true });
    for (moves, texts, enters) in [(None, 1, 1), (Some(Moves::AfterTheClick), 0, 0), (Some(Moves::BeforeTheText), 0, 0), (Some(Moves::BeforeTheEnter), 1, 0)] {
        let typing = Typing::into_an(App { moves, ..SLOW }, &format!("clicked-{moves:?}"));
        let reply = typing.does(vec![click(), text()]).await;
        assert_eq!((typed(&typing.seen).len(), typing.enters(), reply.ok), (texts, enters, moves.is_none()), "{moves:?}: {:?}", reply.error);
        assert!(typing.sent().iter().all(|r| r["target_window_id"] == "1"), "{moves:?}: nothing for the other window");
    }
}

#[test]
fn nobody_waits_for_a_field_of_a_window_that_is_not_in_front() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::nobody_waits_for_a_field_of_a_window_that_is_not_in_front", nobody_waits_for_a_field_of_a_window_that_is_not_in_front_now);
}

async fn nobody_waits_for_a_field_of_a_window_that_is_not_in_front_now() {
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

#[test]
fn a_stop_while_it_comes_in_leaves_the_enter_out() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_stop_while_it_comes_in_leaves_the_enter_out", a_stop_while_it_comes_in_leaves_the_enter_out_now);
}

async fn a_stop_while_it_comes_in_leaves_the_enter_out_now() {
    let typing = Typing::into_an(SLOW, "stop");
    let (shared, seen) = (Arc::clone(&typing.shared), Arc::clone(&typing.seen));
    let stop = async {
        until_sent(&seen, 1).await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        shared.lock().await.halt_motion();
        Instant::now()
    };
    let text = long();
    let (reply, stopped) = tokio::join!(Box::pin(typing.types(&text)), stop);
    assert!(!reply.ok && typing.enters() == 0, "{:?}", reply.error);
    assert!(stopped.elapsed() < Duration::from_secs(2), "it does not go on looking: {:?}", stopped.elapsed());
}

/// What the steps say of a text whose field did `after` once Enter went out, and how long all of it took.
async fn after_enter(after: AfterEnter, text: &str) -> (String, Duration) {
    // a name of its own, for a socket has room for few letters
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let typing = Typing::into_an(App { after, ..SLOW }, &format!("enter-{}", NEXT.fetch_add(1, Ordering::SeqCst)));
    let began = Instant::now();
    let reply = typing.types(text).await;
    assert!(reply.ok && typing.enters() == 1, "{after:?}: {:?}", reply.error);
    (reply.payload.unwrap()["changed"].as_str().unwrap().to_string(), began.elapsed())
}

#[test]
fn a_field_that_gave_the_text_away_says_that_it_was_sent() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_field_that_gave_the_text_away_says_that_it_was_sent", a_field_that_gave_the_text_away_says_that_it_was_sent_now);
}

async fn a_field_that_gave_the_text_away_says_that_it_was_sent_now() {
    let (changed, took) = after_enter(AfterEnter::Leaves, "bom dia").await;
    assert_eq!(changed, GIVEN);
    assert!(took < Duration::from_millis(1500), "the wait ends with it: {took:?}");
    // the message is now in the conversation, whatever it is about
    for said in ["bom dia", "Lida às 10:32"] {
        assert_eq!(after_enter(AfterEnter::Says(said, false), "bom dia").await.0, GIVEN, "{said}");
    }
    assert_eq!(after_enter(AfterEnter::Says("deu erro aqui", false), "deu erro aqui").await.0, GIVEN);
    // a piece of it, words that only look like a refusal, a notice that says that it went, and the status of always
    let fine = [
        (AfterEnter::Says("deu erro aqui", false), "olha, deu erro aqui de novo"),
        (AfterEnter::Says("A loja encerrou às 18h, vou entrar agora", false), "bom dia"),
        (AfterEnter::Says("Mensagem enviada", true), "bom dia"),
        (AfterEnter::Status("Pronto", "Pronto"), "bom dia"),
        (AfterEnter::Status("Pronto", "Mensagem enviada"), "bom dia"),
        (AfterEnter::Button("Reagir"), "bom dia"),
    ];
    for (after, text) in fine {
        assert_eq!(after_enter(after, text).await.0, GIVEN, "{after:?}");
    }
}

#[test]
fn an_empty_field_beside_a_refusal_is_not_a_text_that_was_sent() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::an_empty_field_beside_a_refusal_is_not_a_text_that_was_sent", an_empty_field_beside_a_refusal_is_not_a_text_that_was_sent_now);
}

async fn an_empty_field_beside_a_refusal_is_not_a_text_that_was_sent_now() {
    let refusals = [("Não foi possível enviar", false), ("Mensagem inválida: tente de novo", false), ("Message not sent", false), ("Erro", false), ("Confira os dados", true)];
    for (said, notice) in refusals {
        let (changed, _) = after_enter(AfterEnter::Says(said, notice), "bom dia").await;
        assert_eq!(changed, GIVEN_AND_TOLD, "{said}");
    }
    assert_eq!(after_enter(AfterEnter::Says("Erro ao enviar: deu erro aqui", false), "deu erro aqui").await.0, GIVEN_AND_TOLD);
    assert_eq!(after_enter(AfterEnter::SignIn, "bom dia").await.0, GIVEN_AND_TOLD);
    // in the status bar that was there, or there since before the Enter, and a button for another try
    for after in [
        AfterEnter::Status("Pronto", "Falha ao enviar"),
        AfterEnter::Status("Pronto", "Somente leitura"),
        AfterEnter::Status("Sem conexão", "Sem conexão"),
        AfterEnter::Says("Mensagem não enviada", true),
        AfterEnter::Button("Reenviar"),
    ] {
        assert_eq!(after_enter(after, "bom dia").await.0, GIVEN_AND_TOLD, "{after:?}");
    }
    assert_eq!(crate::proof::fate_of_change(GIVEN_AND_TOLD), Fate::Ran, "nobody saw it work");
}

#[test]
fn a_field_that_this_enter_did_not_empty_says_nothing() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_field_that_this_enter_did_not_empty_says_nothing", a_field_that_this_enter_did_not_empty_says_nothing_now);
}

async fn a_field_that_this_enter_did_not_empty_says_nothing_now() {
    for after in [AfterEnter::Stays, AfterEnter::ComesBack, AfterEnter::AnotherBatch, AfterEnter::FieldLeaves, AfterEnter::OtherWindow] {
        let (changed, _) = after_enter(after, "bom dia").await;
        assert!(!changed.starts_with(GIVEN) && !changed.starts_with(GIVEN_AND_TOLD), "{after:?}: {changed}");
    }
    // nothing was in it, so nothing left it
    let (changed, _) = after_enter(AfterEnter::Leaves, " ").await;
    assert!(!changed.starts_with(GIVEN), "{changed}");
}

#[test]
fn a_password_is_never_read_and_its_empty_field_says_nothing() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_password_is_never_read_and_its_empty_field_says_nothing", a_password_is_never_read_and_its_empty_field_says_nothing_now);
}

async fn a_password_is_never_read_and_its_empty_field_says_nothing_now() {
    let typing = Typing::into_an(SLOW, "password");
    let mut scene = Scene::empty(1, Some(&window("1", "firefox", PLACE, true)), "");
    scene.elements = vec![Element { id: 8, role: "password", states: 1 << 7 | 1 << 12 | 1 << 26, ..element("Senha", 80.0, 200.0, false) }];
    describe_screen(Some(scene));
    let reads = std::rc::Rc::new(std::cell::Cell::new(0));
    let count = std::rc::Rc::clone(&reads);
    FIELD.set(Some(Box::new(move || {
        count.set(count.get() + 1);
        Some(String::new())
    })));
    let reply = typing.types("segredo").await;
    assert_eq!(reads.get(), 0, "{:?}", reply.error);
    assert!(reply.payload.is_none_or(|p| !p["changed"].as_str().unwrap_or_default().starts_with(GIVEN)));
}

/// How often the model was asked, and what the user read, when the field did `after`.
async fn request(name: &str, after: AfterEnter) -> (usize, bool, String) {
    let typing = Typing::into_an(App { after, ..SLOW }, name);
    let asked = typing.sock.with_file_name("asked");
    let _ = fs::remove_file(&asked);
    let line = |plan: Value| format!("cat <<'END'\n{}\nEND\n", json!({ "type": "result", "result": plan.to_string() }));
    let act = line(json!({ "ops": [{ "type": "type_text", "text": "bom dia", "submit": true }] }));
    let model = format!(
        "while IFS= read -r l; do\necho >> '{0}'\nif [ $(wc -l < '{0}') = 1 ]; then {act}else {1}fi\ndone",
        asked.display(),
        line(json!({ "done": true }))
    );
    let claude = FakeCli::saying(name, &model);
    let mut events = {
        let mut st = typing.shared.lock().await;
        st.config.claude_bin = Some(claude.bin.clone());
        st.events_tx = broadcast::channel(4096).0;
        st.events_tx.subscribe()
    };
    picture_taken(&typing.shared).await;
    assert!(start_prompt_turn(&typing.shared, "manda bom dia na conversa".into(), None, None).await.ok);
    let (ok, summary) = finished(&mut events).await;
    FIELD.set(None);
    WORDS.set(None);
    describe_screen(None);
    assert_eq!(typing.enters(), 1, "{summary}");
    (fs::read_to_string(&asked).unwrap().lines().count(), ok, summary)
}

#[test]
fn a_message_that_left_its_field_takes_one_question() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_message_that_left_its_field_takes_one_question", a_message_that_left_its_field_takes_one_question_now);
}

async fn a_message_that_left_its_field_takes_one_question_now() {
    let (asked, ok, said) = request("sent-once", AfterEnter::Leaves).await;
    assert_eq!((asked, ok, said.as_str()), (1, true, "Enviei o texto. O campo ficou vazio depois do Enter."));
    // The other way round nobody says that it was sent. The model says that it is done, and the user reads that nobody could tell.
    for (name, after) in [("sent-refused", AfterEnter::Says("Não foi possível enviar", false)), ("sent-stays", AfterEnter::Stays)] {
        let (asked, ok, said) = request(name, after).await;
        assert_eq!((asked, ok), (2, true), "{name}: {said}");
        assert!(!said.contains("nviei") && said.ends_with("não consegui conferir."), "{name}: {said}");
    }
}

/// A compositor that carries out the Enter and never says so, and the request after it.
#[test]
fn an_enter_nobody_confirmed_is_told_to_the_user_and_to_the_next_request() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::an_enter_nobody_confirmed_is_told_to_the_user_and_to_the_next_request", an_enter_nobody_confirmed_is_told_to_the_user_and_to_the_next_request_now);
}

async fn an_enter_nobody_confirmed_is_told_to_the_user_and_to_the_next_request_now() {
    let typing = Typing::into_an(SLOW, "enter-lost");
    SILENT_ENTER.lock().unwrap().push(typing.sock.clone());
    let asked = typing.sock.with_file_name("asked");
    let _ = fs::remove_file(&asked);
    let line = |plan: Value| format!("cat <<'END'\n{}\nEND\n", json!({ "type": "result", "result": plan.to_string() }));
    let act = line(json!({ "ops": [{ "type": "type_text", "text": "bom dia", "submit": true }] }));
    let model = format!(
        "while IFS= read -r l; do\nprintf '%s\\n' \"$l\" >> '{0}'\nn=$(wc -l < '{0}')\nif [ $n = 1 ]; then {act}elif [ $n = 2 ]; then sleep 5; else {1}fi\ndone",
        asked.display(),
        line(json!({ "say": "Não sei." }))
    );
    let claude = FakeCli::saying("enter-lost", &model);
    let mut events = {
        let mut st = typing.shared.lock().await;
        st.config.claude_bin = Some(claude.bin.clone());
        st.events_tx = broadcast::channel(4096).0;
        st.events_tx.subscribe()
    };
    let mut said = Vec::new();
    for prompt in ["manda bom dia na conversa", "manda boa tarde pro Pedro", "manda boa noite pro Pedro", "e agora?"] {
        picture_taken(&typing.shared).await;
        assert!(start_prompt_turn(&typing.shared, prompt.into(), None, None).await.ok);
        if prompt.contains("boa tarde") {
            // before the model has answered: the next one still has to know
            while fs::read_to_string(&asked).unwrap().lines().count() < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(dispatch_request(ClientRequest::Stop, &typing.shared).await.ok);
        }
        said.push(finished(&mut events).await);
    }
    FIELD.set(None);
    WORDS.set(None);
    describe_screen(None);
    assert_eq!(typing.enters(), 1);
    assert_eq!(said[0], (false, "Mandei o Enter e perdi o controle antes de confirmar: confira na tela antes de pedir de novo.".into()));
    let asked = fs::read_to_string(&asked).unwrap();
    let asked: Vec<&str> = asked.lines().collect();
    assert_eq!(asked.len(), 4, "{said:?}");
    let knows = |question: &str| question.contains("lost the controls in its last action (digitar o texto e apertar Enter). It is UNKNOWN: it may have happened");
    assert_eq!(asked.iter().map(|question| knows(question)).collect::<Vec<_>>(), [false, true, true, false], "until one was answered");
    // another message is not held back for the one that was lost
    assert!(asked[1].contains("you may do it, also when it is alike or the same") && !asked[1].contains("Do NOT do it again"), "{}", asked[1]);
}

#[test]
fn a_field_that_took_only_a_part_is_told_as_written_and_not_sent() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_field_that_took_only_a_part_is_told_as_written_and_not_sent", a_field_that_took_only_a_part_is_told_as_written_and_not_sent_now);
}

async fn a_field_that_took_only_a_part_is_told_as_written_and_not_sent_now() {
    for (submit, told) in [
        (true, "Escrevi o texto, mas não enviei, porque o campo não mostra tudo o que escrevi. Confira e envie você mesmo."),
        // nobody asked to send it
        (false, "Escrevi o texto, mas o campo não mostra tudo o que escrevi. Confira na tela."),
    ] {
        let name = format!("part-{submit}");
        let typing = Typing::into_an(App { most: 3, ..SLOW }, &name);
        let plan = json!({ "ops": [{ "type": "type_text", "text": "bom dia", "submit": submit }] }).to_string();
        let claude = FakeCli::saying(&name, &format!("while read -r l; do cat <<'END'\n{}\nEND\ndone", json!({ "type": "result", "result": plan })));
        let mut events = {
            let mut st = typing.shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx.subscribe()
        };
        picture_taken(&typing.shared).await;
        assert!(start_prompt_turn(&typing.shared, if submit { "manda bom dia na conversa" } else { "escreve bom dia na conversa" }.into(), None, None).await.ok);
        let (ok, said) = finished(&mut events).await;
        FIELD.set(None);
        WORDS.set(None);
        describe_screen(None);
        assert_eq!((typing.enters(), typed(&typing.seen).len(), ok, said.as_str()), (0, 1, false, told), "typed once");
    }
}

#[test]
fn a_text_of_many_lines_is_not_sent_in_pieces() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_text_of_many_lines_is_not_sent_in_pieces", a_text_of_many_lines_is_not_sent_in_pieces_now);
}

async fn a_text_of_many_lines_is_not_sent_in_pieces_now() {
    let keys = |typing: &Typing| -> Vec<Vec<String>> {
        let ops = typing.sent().into_iter().flat_map(|r| r["ops"].as_array().unwrap().clone());
        ops.filter(|op| op["type"] == "key_combo").map(|op| serde_json::from_value(op["keys"].clone()).unwrap()).collect()
    };
    let breaks = |keys: &[String]| keys.iter().any(|key| key.to_lowercase().starts_with("shift")) && keys.iter().any(|key| key == "Return");
    for (i, submit) in [true, false].into_iter().enumerate() {
        let typing = Typing::into_an(SLOW, &format!("lines-{i}"));
        let reply = typing.does(vec![json!({ "type": "type_text", "text": "arroz\nfeijão\ncafé", "submit": submit })]).await;
        assert!(reply.ok, "{:?}", reply.error);
        assert_eq!(typed(&typing.seen), ["arroz", "feijão", "café"]);
        // Shift+Enter between the lines, and a plain one only at the end, for who asked for it
        let keys = keys(&typing);
        assert!(keys.len() == 2 + usize::from(submit) && keys[..2].iter().all(|keys| breaks(keys)) && keys[2..].iter().all(|keys| keys == &["Return"]), "{keys:?}");
    }
    // where a line break sends after all, the first line is gone from the field: nothing goes after it
    let typing = Typing::into_an(App { most: 0, ..SLOW }, "lines-gone");
    let reply = typing.does(vec![json!({ "type": "type_text", "text": "arroz\nfeijão\ncafé", "submit": true })]).await;
    assert!(reply.error.as_ref().unwrap().starts_with("the first line was typed"), "{:?}", reply.error);
    assert_eq!((typed(&typing.seen).concat(), keys(&typing).len()), ("arroz".to_string(), 1));
}

/// All that the user reads up to 3 s after the answer, how many Enters went out, and whether the screen was read again.
async fn reads_last(name: &str, prompt: &str, after: AfterEnter, then: impl AsyncFnOnce(&Typing)) -> (Vec<(bool, String)>, usize, bool) {
    // A list of tags, or the message of a conversation.
    let field = if prompt.contains("etiquetas") { "Etiquetas" } else { SLOW.field };
    let typing = Typing::into_an(App { after, field, ..SLOW }, name);
    let plan = json!({ "ops": [{ "type": "type_text", "text": "bom dia", "submit": true }] }).to_string();
    let claude = FakeCli::saying(name, &format!("while read -r l; do cat <<'END'\n{}\nEND\ndone", json!({ "type": "result", "result": plan })));
    let mut events = {
        let mut st = typing.shared.lock().await;
        st.config.claude_bin = Some(claude.bin.clone());
        st.events_tx = broadcast::channel(4096).0;
        st.events_tx.subscribe()
    };
    // A list of tags in a program of messages: nobody said to send, so the user is asked about its Enter.
    let asks = field == "Etiquetas";
    let read = if asks { says_yes(&typing.shared).await } else { Arc::default() };
    ADDRESS.set(asks.then_some(SHOP));
    picture_taken(&typing.shared).await;
    assert!(start_prompt_turn(&typing.shared, prompt.into(), None, None).await.ok);
    let mut said = vec![finished(&mut events).await];
    ADDRESS.set(None);
    assert_eq!(*read.lock().unwrap(), vec!["Envio «bom dia» em «Etiquetas»? · loja.test"; usize::from(asks)], "{name}: {said:?}");
    assert!(!typing.shared.lock().await.turn_open, "the answer holds nobody");
    then(&typing).await;
    let looked = std::rc::Rc::new(std::cell::Cell::new(false));
    let seen = std::rc::Rc::clone(&looked);
    WHILE_READING.set(Some(Box::new(move || seen.set(true))));
    let more = async {
        loop {
            if let DaemonEvent::TurnFinished { ok, summary } = events.recv().await.unwrap() {
                said.push((ok, summary));
            }
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(3), more).await;
    FIELD.set(None);
    WORDS.set(None);
    describe_screen(None);
    WHILE_READING.set(None);
    (said, typing.enters(), looked.get())
}

#[test]
fn a_refusal_that_comes_after_the_answer_takes_it_back() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_refusal_that_comes_after_the_answer_takes_it_back", a_refusal_that_comes_after_the_answer_takes_it_back_now);
}

async fn a_refusal_that_comes_after_the_answer_takes_it_back_now() {
    let sent = (true, "Enviei o texto. O campo ficou vazio depois do Enter.".to_string());
    let back = (false, "Parece que não foi enviado: confira na tela.".to_string());
    let later = |said, notice| AfterEnter::Later(Some((said, notice)));
    for (name, after) in [("later-back", AfterEnter::Later(None)), ("later-says", later("Falha ao enviar", false)), ("later-tells", later("Algo deu errado", true))] {
        assert_eq!(reads_last(name, MESSAGE, after, async |_| {}).await, (vec![sent.clone(), back.clone()], 1, true), "{name}");
    }
    // nothing came of it, or only what comes up in any conversation
    for (name, after) in [
        ("later-none", AfterEnter::Leaves), ("later-talk", later("Lida às 10:32", false)), ("later-types", later("Ana está digitando…", true)),
        ("later-friend", later("espere, deu problema aqui", false)), ("later-count", later("0/280", true)), ("later-news", later("Nova mensagem de João", true)),
        ("later-stuck", later("não enviei ainda, tô no trânsito", false)),
    ] {
        assert_eq!(reads_last(name, MESSAGE, after, async |_| {}).await, (vec![sent.clone()], 1, true), "{name}");
    }
    // the count of what is new in its title makes it no other window
    let news = async |typing: &Typing| after_inputs(&typing.sock, 0, titled("1", "(1) Conversa"));
    assert_eq!(reads_last("later-title", MESSAGE, AfterEnter::Later(None), news).await, (vec![sent, back], 1, true));
}

const MESSAGE: &str = "manda bom dia na conversa";

#[test]
fn nobody_looks_at_a_screen_that_the_user_went_away_from() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::nobody_looks_at_a_screen_that_the_user_went_away_from", nobody_looks_at_a_screen_that_the_user_went_away_from_now);
}

async fn nobody_looks_at_a_screen_that_the_user_went_away_from_now() {
    let sent = || vec![(true, "Enviei o texto. O campo ficou vazio depois do Enter.".to_string())];
    let back = AfterEnter::Later(None);
    let stop = async |typing: &Typing| assert!(dispatch_request(ClientRequest::Stop, &typing.shared).await.ok);
    assert_eq!(reads_last("away-stop", MESSAGE, back, stop).await, (sent(), 1, false));
    let elsewhere = async |typing: &Typing| after_inputs(&typing.sock, 0, in_front_is("2"));
    assert_eq!(reads_last("away-window", MESSAGE, back, elsewhere).await, (sent(), 1, false));
    for (name, why) in [("away-esc", DiveAbortReason::DoubleEscape), ("away-lock", DiveAbortReason::SessionLocked)] {
        let pressed = async |typing: &Typing| aborted(&mut *typing.shared.lock().await, 0, why);
        assert_eq!(reads_last(name, MESSAGE, back, pressed).await, (sent(), 1, false), "{name}");
    }
    // it was locked before anybody could be told
    let locked = async |typing: &Typing| LOCKED_SCREENS.lock().unwrap().push(typing.sock.clone());
    assert_eq!(reads_last("away-locked", MESSAGE, back, locked).await, (sent(), 1, false));
}

#[test]
fn a_correction_denies_only_what_was_said() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_correction_denies_only_what_was_said", a_correction_denies_only_what_was_said_now);
}

async fn a_correction_denies_only_what_was_said_now() {
    let said = vec![
        (true, "Digitei o texto e apertei Enter. O campo aceitou o texto.".to_string()),
        (false, "Parece que o campo não aceitou o texto: confira na tela.".to_string()),
    ];
    assert_eq!(reads_last("later-tag", "põe urgente nas etiquetas", AfterEnter::Later(None), async |_| {}).await, (said, 1, true));
}

#[test]
fn a_field_that_turns_a_text_into_a_tag_did_not_send_it() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_field_that_turns_a_text_into_a_tag_did_not_send_it", a_field_that_turns_a_text_into_a_tag_did_not_send_it_now);
}

async fn a_field_that_turns_a_text_into_a_tag_did_not_send_it_now() {
    let plan = |text: &str| line_of(json!({ "ops": [{ "type": "type_text", "text": text, "submit": true }] }));
    for (i, (prompt, text)) in [("põe urgente nas etiquetas", "urgente"), ("manda oi pra ana", "ana@loja.test")].into_iter().enumerate() {
        let typing = Typing::into_an(App { after: AfterEnter::Leaves, field: "Etiquetas", ..SLOW }, &format!("tag-field-{i}"));
        let name = format!("tag-{i}");
        let claude = FakeCli::saying(&name, &format!("while read -r l; do {}done", plan(text)));
        let mut events = {
            let mut st = typing.shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx = broadcast::channel(4096).0;
            st.events_tx.subscribe()
        };
        // whom a text in a list of tags goes to is not known: the user is asked about its Enter
        let read = says_yes(&typing.shared).await;
        ADDRESS.set(Some(SHOP));
        picture_taken(&typing.shared).await;
        assert!(start_prompt_turn(&typing.shared, prompt.into(), None, None).await.ok);
        assert_eq!(finished(&mut events).await, (true, "Digitei o texto e apertei Enter. O campo aceitou o texto.".to_string()), "{prompt}");
        ADDRESS.set(None);
        assert_eq!(*read.lock().unwrap(), [format!("Envio «{text}» em «Etiquetas»? · loja.test")], "{prompt}");
        FIELD.set(None);
        WORDS.set(None);
        describe_screen(None);
    }
}

fn line_of(plan: Value) -> String {
    format!("cat <<'END'\n{}\nEND\n", json!({ "type": "result", "result": plan.to_string() }))
}

#[test]
fn an_enter_by_shortcut_that_nobody_confirmed_is_told_too() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::an_enter_by_shortcut_that_nobody_confirmed_is_told_too", an_enter_by_shortcut_that_nobody_confirmed_is_told_too_now);
}

async fn an_enter_by_shortcut_that_nobody_confirmed_is_told_too_now() {
    // where nobody has to be asked about an Enter
    let typing = Typing::into_an(App { field: "Buscar", ..SLOW }, "reflex-lost");
    SILENT_ENTER.lock().unwrap().push(typing.sock.clone());
    let mut events = typing.shared.lock().await.events_tx.subscribe();
    typing.shared.lock().await.wm_state = in_front_is("1");
    start_prompt_turn(&typing.shared, "aperta enter".into(), None, None).await;
    let (ok, said) = finished(&mut events).await;
    FIELD.set(None);
    WORDS.set(None);
    describe_screen(None);
    assert_eq!(typing.enters(), 1);
    assert_eq!((ok, said.as_str()), (false, "Perdi o controle da tela antes de confirmar isto: apertar Enter. Confira na tela antes de pedir de novo."));
    assert!(typing.shared.lock().await.unsettled.is_some(), "the next request knows");
}

/// What the VM showed: the button is looked for by its name, on whatever window is in front by then.
#[test]
fn a_button_that_was_pressed_is_not_pressed_when_the_user_comes_back() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_button_that_was_pressed_is_not_pressed_when_the_user_comes_back", a_button_that_was_pressed_is_not_pressed_when_the_user_comes_back_now);
}

async fn a_button_that_was_pressed_is_not_pressed_when_the_user_comes_back_now() {
    let typing = Typing::into_an(SLOW, "pressed-twice");
    FIELD.set(None);
    let mut scene = Scene::empty(1, Some(&in_front_is("1").windows[0]), "");
    scene.elements = vec![Element { id: 8, ..element("Enviar", 80.0, 200.0, false) }];
    describe_screen(Some(scene));
    let away = r#"{"ops":[{"type":"click","target":"Enviar"}],"continue_loop":true}"#;
    let claude = FakeCli::saying("pressed-twice", &format!("while read -r l; do {}done", line_of(serde_json::from_str(away).unwrap())));
    let mut events = {
        let mut st = typing.shared.lock().await;
        st.config.claude_bin = Some(claude.bin.clone());
        st.events_tx = broadcast::channel(4096).0;
        st.events_tx.subscribe()
    };
    // the page shows no order, so the first press is asked about; the ones after it are not even that
    let read = says_yes(&typing.shared).await;
    ADDRESS.set(Some(SHOP));
    picture_taken(&typing.shared).await;
    assert!(start_prompt_turn(&typing.shared, "envia o pedido".into(), None, None).await.ok);
    let (ok, said) = finished(&mut events).await;
    ADDRESS.set(None);
    WORDS.set(None);
    describe_screen(None);
    let clicks = typing.sent().iter().filter(|batch| batch["ops"].to_string().contains("pointer_click")).count();
    assert_eq!((ok, clicks), (false, 1), "{said}");
    assert_eq!(*read.lock().unwrap(), ["Clico em «Enviar»? · loja.test"], "{said}");
}

/// The model decided while another window was in front, so nothing before the button is found could tell that it was pressed.
#[test]
fn a_button_that_was_pressed_is_known_when_it_is_found_again() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_button_that_was_pressed_is_known_when_it_is_found_again", a_button_that_was_pressed_is_known_when_it_is_found_again_now);
}

async fn a_button_that_was_pressed_is_known_when_it_is_found_again_now() {
    for (name, there, clicks) in [("found-again", "Enviar", 0), ("found-other", "Ver detalhes", 1)] {
        let typing = Typing::into_an(SLOW, name);
        FIELD.set(None);
        let mut scene = Scene::empty(1, Some(&in_front_is("1").windows[0]), "");
        scene.elements = vec![Element { id: 8, ..element("Enviar", 80.0, 200.0, false) }, Element { id: 9, ..element("Ver detalhes", 80.0, 400.0, false) }];
        describe_screen(Some(scene.clone()));
        let button = &scene.elements[0];
        typing.shared.lock().await.ran_once.push(Once::clicked(&Aim {
            point: button.rect.center(), role: button.role, name: button.name.clone(), area: Some(button.rect), window: "1".into(), page: in_front_is("1").windows[0].title.clone(), ..Aim::default()
        }));
        let reply = typing.does(vec![json!({ "type": "click", "target": there })]).await;
        let pressed = typing.sent().iter().filter(|batch| batch["ops"].to_string().contains("pointer_click")).count();
        assert_eq!((pressed, reply.error.is_some_and(|error| error.contains(REPEATED))), (clicks, clicks == 0), "{there}");
    }
}

/// The page takes the text and empties its field, as a race or a chat that sends by itself. Typed again it would be there
/// twice, so the model is told, and one that insists does not get it typed either.
#[test]
fn a_field_that_went_empty_is_not_typed_into_again() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_field_that_went_empty_is_not_typed_into_again", a_field_that_went_empty_is_not_typed_into_again_now);
}

async fn a_field_that_went_empty_is_not_typed_into_again_now() {
    for (name, shows, times) in [
        ("gone-at-once", &[""][..], 1), ("gone-half", &["bom", "bom d", ""], 1), ("gone-part", &["bom dia a tod", "bom"], 1),
        // it empties in the middle, at every comma, and the last word is left in it; or it sends at the sixth number
        ("gone-commas", &["bom", "", "dia", "", "a todos"], 1), ("gone-sends", &["bom dia a tod", "", ""], 1),
        // the tree shows all of it before the page has done anything with it
        ("gone-after-all", &["bom dia a todos", ""], 1),
        // or it says something of its own by then, longer than the text; or the page is slow, and shows it for a moment only
        ("gone-part-other", &["bom dia a todos", "uma coisa bem mais comprida que o texto"], 1),
        ("gone-late", &["", "", "", "", "", "", "", "", "", "", "bom dia a todos", ""], 1),
        // what was there before, for as long as anybody waits: the page may show it later still
        ("other-rest", &["antigo"], 1),
        // it lost a word in the middle: the page may have taken that one
        ("lost-middle", &["bom a todos"], 1),
        // the letters come so slowly that nobody saw all of them
        ("slow", &["b", "b", "b", "b", "b", "bo", "bo", "bo", "bo", "bo", "bom", "bom", "bom", "bom", "bom", "bom d", "bom d", "bom d", "bom d", "bom d", "bom di", "bom di", "bom di", "bom di", "bom di", "bom dia", "bom dia", "bom dia", "bom dia", "bom dia", "bom dia a", "bom dia a", "bom dia a", "bom dia a", "bom dia a", "bom dia a t"], 1),
    ] {
        for insists in [false, true] {
            let name = format!("{name}-{insists}");
            let typing = Typing::into_an(App { moves: Some(Moves::BeforeTheSecondTry), ..SLOW }, &name);
            let (sent, mut at) = (Arc::clone(&typing.seen), 0);
            FIELD.set(Some(Box::new(move || {
                if typed(&sent).is_empty() {
                    return Some("antigo".into());
                }
                at += 1;
                Some(shows[(at - 1).min(shows.len() - 1)].to_string())
            })));
            let step = json!({ "type": "type_text", "text": "bom dia a todos", "submit": true });
            if !insists {
                let reply = typing.does(vec![step]).await;
                assert!(!reply.ok && typed(&typing.seen).len() == times && typing.enters() == 0, "{name}: {:?} {:?}", reply.error, typed(&typing.seen));
                continue;
            }
            let claude = FakeCli::saying(&name, &format!("while read -r l; do {}done", line_of(json!({ "ops": [step], "continue_loop": true }))));
            let mut events = {
                let mut st = typing.shared.lock().await;
                st.config.claude_bin = Some(claude.bin.clone());
                st.events_tx = broadcast::channel(4096).0;
                st.events_tx.subscribe()
            };
            // the user would say yes to the Enter, and it never comes to that
            let read = says_yes(&typing.shared).await;
            ADDRESS.set(Some(SHOP));
            picture_taken(&typing.shared).await;
            assert!(start_prompt_turn(&typing.shared, "manda bom dia a todos".into(), None, None).await.ok);
            let (_, said) = finished(&mut events).await;
            ADDRESS.set(None);
            FIELD.set(None);
            describe_screen(None);
            assert_eq!(*read.lock().unwrap(), Vec::<String>::new(), "{name}: {said}");
            assert_eq!((typed(&typing.seen).len(), typing.enters()), (times, 0), "{name}: {said}");
            assert!(!said.starts_with("Pronto") && !said.starts_with("Enviei"), "{name}: {said}");
            if times == 1 && !["slow", "other-rest"].iter().any(|other| name.starts_with(other)) {
                let left = if ["gone-part", "gone-commas", "lost-middle"].iter().any(|part| name.starts_with(part)) { "só mostra uma parte dele" } else { "está vazio" };
                assert!(said.contains(&format!("o campo {left} agora; confira se foi enviado")) && !said.contains("não mostra"), "{name}: {said}");
            }
        }
    }
}

/// A text that was there and is not of this request does not go to anybody. The hint of a field is none, and is gone with the
/// first letter; what the request asks to go on with, or wrote itself, goes.
#[test]
fn a_draft_that_nobody_asked_for_is_not_sent() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_draft_that_nobody_asked_for_is_not_sent", a_draft_that_nobody_asked_for_is_not_sent_now);
}

async fn a_draft_that_nobody_asked_for_is_not_sent_now() {
    #[derive(Clone, Copy, PartialEq)]
    enum Old { Draft, Hint, Late }
    const LINES: u64 = 1 << 17;
    const KEPT: &str = "crescentei o texto ao que já estava escrito e não enviei. Confira antes de mandar.";
    let write = |text: &str, submit: bool| json!({ "type": "type_text", "text": text, "submit": submit });
    let sends = |prompt, old, kind, lines| (prompt, old, kind, lines, vec![write("até já", true)]);
    let enter = json!({ "type": "key", "key": "Return" });
    for (name, (prompt, old, kind, lines, steps), sent, told) in [
        ("draft-kept", sends("manda até já", "oi, tudo bem?", Old::Draft, LINES), 0, KEPT),
        ("draft-emoji", sends("manda até já", "👍", Old::Draft, LINES), 0, KEPT),
        ("draft-said", sends("manda: já terminei, até já", "oi, tudo bem?", Old::Draft, LINES), 0, KEPT),
        // one line of a program that says nothing of its lines: what is there is neither erased nor sent
        ("draft-qt", sends("manda até já", "oi, tudo bem?", Old::Draft, 0), 0, KEPT),
        ("draft-key", ("manda até já", "oi, tudo bem?", Old::Draft, LINES, vec![write("até já", false), enter]), 0, KEPT),
        // what is to be written speaks of a text that is there, and the request does not
        ("draft-words", ("manda: está escrito", "oi, tudo bem?", Old::Draft, LINES, vec![write("está escrito", true)]), 0, KEPT),
        ("draft-asked", sends("completa a mensagem com até já e manda", "oi, tudo bem?", Old::Draft, LINES), 1, "junto com o que já estava escrito"),
        ("draft-own", ("manda oi e até já", "", Old::Draft, LINES, vec![write("oi", false), write("até já", true)]), 1, "nviei o texto"),
        ("draft-hint", sends("manda até já", "Digite uma mensagem", Old::Hint, LINES), 1, "nviei o texto"),
        ("draft-empty", sends("manda até já", "", Old::Draft, LINES), 1, "nviei o texto"),
        ("draft-whom", sends("responde o comentário com até já", "@ana ", Old::Draft, LINES), 1, "nviei o texto"),
        ("draft-search", sends("procura até já", "receita de bolo ", Old::Draft, LINES), 1, "crescentei o texto"),
        // what could not be read before may be a draft: it stays
        ("draft-late", sends("manda até já", "oi, tudo bem?", Old::Late, LINES), 0, "não enviei"),
    ] {
        let typing = Typing::into_an(SLOW, name);
        let mut scene = Scene::empty(1, Some(&in_front_is("1").windows[0]), "");
        let mut field = Element { id: 8, role: "entry", states: 1 << 7 | 1 << 12 | lines, ..element(if name == "draft-search" { "Buscar" } else { "Mensagem" }, 80.0, 200.0, false) };
        field.rect.h = 24.0;
        scene.elements = vec![field];
        describe_screen(Some(scene));
        let seen = Arc::clone(&typing.seen);
        FIELD.set(Some(Box::new(move || {
            let new = typed(&seen).concat();
            if enters(&seen) > 0 {
                return Some(String::new());
            }
            match kind {
                Old::Late if new.is_empty() => None,
                Old::Hint if !new.is_empty() => Some(new),
                _ => Some(format!("{old}{new}")),
            }
        })));
        let claude = FakeCli::saying(name, &format!("while read -r l; do {}done", line_of(json!({ "ops": steps, "done": true }))));
        let mut events = {
            let mut st = typing.shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx = broadcast::channel(4096).0;
            st.events_tx.subscribe()
        };
        // "Até já" does not say to whom, so its Enter is asked about where it goes, and the user says yes
        let read = says_yes(&typing.shared).await;
        ADDRESS.set(Some(SHOP));
        picture_taken(&typing.shared).await;
        assert!(start_prompt_turn(&typing.shared, prompt.into(), None, None).await.ok);
        let (_, said) = finished(&mut events).await;
        ADDRESS.set(None);
        FIELD.set(None);
        describe_screen(None);
        let erased = batches(&typing.seen).iter().any(|batch| batch["ops"].to_string().contains(r#"["Control_L","a"]"#));
        assert_eq!((typing.enters(), erased), (sent, false), "{name}: {said}");
        let read = read.lock().unwrap().clone();
        assert!(read.len() <= sent, "{name}: nobody is asked about a draft that stays: {read:?}");
        // the yes is to all that goes, so the line shows what was there before too, and not only what was written now
        let new = typed(&typing.seen).concat();
        let goes = if kind == Old::Hint { new } else { format!("{old}{new}") };
        let shows = format!("Envio «{}» em «Mensagem»? · loja.test", goes.split_whitespace().collect::<Vec<_>>().join(" "));
        assert!(read.iter().all(|line| *line == shows), "{name}: {shows}: {read:?}");
        let spent = typing.shared.lock().await.turn_guard.told.iter().any(|told| told == crate::actions::SENT_AS_ORDERED);
        assert!(sent > 0 || !spent, "{name}: what was held back for the draft spends no order");
        assert!(said.contains(told), "{name}: {said}");
    }
}

/// C2: an Enter that is a step of its own does not go after a text that the page took either.
#[test]
fn the_enter_of_the_next_step_waits_for_the_text_to_stay() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::the_enter_of_the_next_step_waits_for_the_text_to_stay", the_enter_of_the_next_step_waits_for_the_text_to_stay_now);
}

async fn the_enter_of_the_next_step_waits_for_the_text_to_stay_now() {
    for (name, shows, enters) in [("key-gone", &["bom dia a todos", ""][..], 0), ("key-stays", &["bom dia a todos"], 1)] {
        let typing = Typing::into_an(App { moves: Some(Moves::BeforeTheSecondTry), ..SLOW }, name);
        let (sent, mut at) = (Arc::clone(&typing.seen), 0);
        FIELD.set(Some(Box::new(move || {
            at += usize::from(!typed(&sent).is_empty());
            Some(if at == 0 { String::new() } else { shows[(at - 1).min(shows.len() - 1)].to_string() })
        })));
        let steps = vec![json!({ "type": "type_text", "text": "bom dia a todos" }), json!({ "type": "key", "key": "Return" })];
        let reply = typing.does(steps).await;
        assert_eq!((typed(&typing.seen).len(), typing.enters()), (1, enters), "{name}: {:?}", reply.error);
    }
}

/// The user drags the window as the Enter comes. It goes once the window is let go, and only while the field still shows what was
/// read back: a text that changed meanwhile, or that nobody can read, is not sent.
#[test]
fn an_enter_that_waited_for_the_window_goes_only_after_the_same_text() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::an_enter_that_waited_for_the_window_goes_only_after_the_same_text", an_enter_that_waited_for_the_window_goes_only_after_the_same_text_now);
}

async fn an_enter_that_waited_for_the_window_goes_only_after_the_same_text_now() {
    const TEXT: &str = "bom dia a todos";
    for (name, meanwhile, enters) in [("same", Some(TEXT), 4), ("more", Some("bom dia a todos e a mais alguém"), 1), ("empty", Some(""), 1), ("unread", None, 1)] {
        for apart in [false, true] {
            let name = format!("in-hand-{name}-{apart}");
            let typing = Typing::into_an(SLOW, &name);
            DRAGGED_AT_ENTER.lock().unwrap().push(typing.sock.clone());
            let sent = Arc::clone(&typing.seen);
            FIELD.set(Some(Box::new(move || match self::enters(&sent) {
                0 => Some(typed(&sent).concat()),
                1..4 => meanwhile.map(String::from),
                _ => Some(String::new()),
            })));
            let mut steps = vec![json!({ "type": "type_text", "text": TEXT, "submit": !apart })];
            if apart {
                steps.push(json!({ "type": "key", "key": "Return" }));
            }
            let reply = typing.does(steps).await;
            assert_eq!((typed(&typing.seen).len(), typing.enters()), (1, enters), "{name}: {:?}", reply.error);
            let left = reply.error.as_deref().is_some_and(|said| said.contains(crate::actions::CHANGED_IN_HAND));
            assert_eq!(left, enters == 1, "{name}: {:?}", reply.error);
        }
    }
    // an Enter alone: nobody knows what it would send
    let typing = Typing::into_an(SLOW, "in-hand-alone");
    DRAGGED_AT_ENTER.lock().unwrap().push(typing.sock.clone());
    let reply = typing.does(vec![json!({ "type": "key", "key": "Return" })]).await;
    assert!(!reply.ok && typing.enters() == 1, "{:?}", reply.error);
    assert!(in_plain_words(crate::actions::CHANGED_IN_HAND).starts_with("não apertei Enter"));
}

/// A field that has something already. One line of a program of its own that says nothing of its lines, as Qt does, gets the
/// new value alone. A document, a field of a page and a draft are never emptied, and what stuck to them is told so.
#[test]
fn a_text_that_was_added_is_not_told_as_the_only_one() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_text_that_was_added_is_not_told_as_the_only_one", a_text_that_was_added_is_not_told_as_the_only_one_now);
}

async fn a_text_that_was_added_is_not_told_as_the_only_one_now() {
    const LINE: u64 = 1 << 26;
    const LINES: u64 = 1 << 17;
    for (name, lines, high, page, old, replaced) in [
        ("fill-line", LINE, 20.0, Some(1.0), "Toninho", true), ("fill-qt", 0, 24.0, None, "Toninho", true),
        ("fill-draft", LINES, 24.0, None, "oi, tudo bem?", false), ("fill-both", LINES | LINE, 24.0, None, "oi", false), ("fill-document", 0, 300.0, None, "Querida Ana", false),
        ("fill-chat-page", 0, 24.0, Some(1.0), "oi, tudo bem?", false), ("fill-rows", 0, 24.0, None, "a\nb", false), ("fill-sheet", 0, 24.0, None, "1200", false),
    ] {
        let typing = Typing::into_an(SLOW, name);
        let mut scene = Scene::empty(1, Some(&in_front_is("1").windows[0]), "");
        crate::scene::tests::TABLE.set(Some(name == "fill-sheet"));
        let mut field = Element { id: 8, role: "entry", states: 1 << 7 | 1 << 12 | lines, page, ..element("Apelido", 80.0, 200.0, false) };
        field.rect.h = high;
        scene.elements = vec![field];
        describe_screen(Some(scene));
        let sent = Arc::clone(&typing.seen);
        let selects = |seen: &std::sync::Mutex<Vec<Value>>| batches(seen).iter().any(|batch| batch["ops"].to_string().contains(r#"["Control_L","a"]"#));
        FIELD.set(Some(Box::new(move || {
            let new = typed(&sent).concat();
            Some(if new.is_empty() { old.to_string() } else if selects(&sent) { new } else { format!("{old}{new}") })
        })));
        let claude = FakeCli::saying(name, &format!("while read -r l; do {}done", line_of(json!({ "ops": [{ "type": "type_text", "text": "Vô Tonho" }] }))));
        let mut events = {
            let mut st = typing.shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx.subscribe()
        };
        picture_taken(&typing.shared).await;
        assert!(start_prompt_turn(&typing.shared, "troca o apelido pra Vô Tonho".into(), None, None).await.ok);
        let (_, said) = finished(&mut events).await;
        FIELD.set(None);
        describe_screen(None);
        let added = said.to_lowercase().contains("acrescentei o texto ao que já estava escrito");
        assert_eq!((typed(&typing.seen).len(), selects(&typing.seen), added), (1, replaced, !replaced), "{name}: {said}");
        assert_eq!(said.to_lowercase().contains("troquei o que estava escrito"), replaced, "{name}: {said}");
    }
}

/// What is left is the first box of a code, a mask, or a word that the text also begins with.
#[test]
fn what_a_field_shows_after_it_took_the_text_is_no_reason_to_type_again() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::what_a_field_shows_after_it_took_the_text_is_no_reason_to_type_again", what_a_field_shows_after_it_took_the_text_is_no_reason_to_type_again_now);
}

async fn what_a_field_shows_after_it_took_the_text_is_no_reason_to_type_again_now() {
    for (name, text, shows) in [
        ("box", "123456", &["1"][..]), ("mask", "123456", &["___-___"]), ("mask-seen", "123456", &["12_-___", "___-___"]), ("money", "50,00", &["R$ 0,00"]), ("commas", "sim, sim", &["sim"]),
    ] {
        let typing = Typing::into_an(App { moves: Some(Moves::BeforeTheSecondTry), ..SLOW }, &format!("left-{name}"));
        let (sent, mut at) = (Arc::clone(&typing.seen), 0);
        FIELD.set(Some(Box::new(move || {
            at += usize::from(!typed(&sent).is_empty());
            Some(if at == 0 { String::new() } else { shows[(at - 1).min(shows.len() - 1)].to_string() })
        })));
        let reply = typing.does(vec![json!({ "type": "type_text", "text": text, "submit": true })]).await;
        assert_eq!((reply.ok, typed(&typing.seen).len(), typing.enters()), (false, 1, 0), "{name}: {:?}", reply.error);
    }
}

/// The first letter takes longer than most texts do, and the last one longer still: it is waited for, and typed once.
#[test]
fn a_short_text_that_comes_late_is_waited_for() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_short_text_that_comes_late_is_waited_for", a_short_text_that_comes_late_is_waited_for_now);
}

async fn a_short_text_that_comes_late_is_waited_for_now() {
    for (name, first, each) in [("late", 600, 0), ("late-slow", 0, 60)] {
        let typing = Typing::into_an(App { moves: Some(Moves::BeforeTheSecondTry), ..SLOW }, name);
        let (sent, mut began) = (Arc::clone(&typing.seen), None);
        FIELD.set(Some(Box::new(move || {
            let all = typed(&sent).concat();
            if all.is_empty() {
                return Some(String::new());
            }
            let since = began.get_or_insert_with(Instant::now).elapsed().as_millis() as usize;
            Some(all.chars().take(if since < first { 0 } else if each == 0 { usize::MAX } else { since / each }).collect())
        })));
        let reply = typing.types("oi, tudo bem?").await;
        assert_eq!((reply.ok, typed(&typing.seen).len(), typing.enters()), (true, 1, 1), "{name}: {:?}", reply.error);
    }
}

/// To type "in" a button presses it too, and what did run is not told as undone.
#[test]
fn a_button_that_was_pressed_is_not_pressed_to_type() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_button_that_was_pressed_is_not_pressed_to_type", a_button_that_was_pressed_is_not_pressed_to_type_now);
}

async fn a_button_that_was_pressed_is_not_pressed_to_type_now() {
    for (name, steps, told) in [
        ("types-in", vec![json!({ "type": "type_text", "text": "oi", "target": "Comentar" })], 0),
        ("after-one", vec![json!({ "type": "click", "target": "Ver detalhes" }), json!({ "type": "click", "target": "Comentar" })], 1),
    ] {
        let typing = Typing::into_an(SLOW, name);
        FIELD.set(None);
        let mut scene = Scene::empty(1, Some(&in_front_is("1").windows[0]), "");
        scene.elements = vec![Element { id: 8, ..element("Comentar", 80.0, 200.0, false) }, Element { id: 9, ..element("Ver detalhes", 80.0, 400.0, false) }];
        describe_screen(Some(scene.clone()));
        let at = Target { text: Some("Comentar".into()), ..Target::default() };
        let mut old = Once::click(&at, &scene, None).unwrap();
        let Once::Click { on, .. } = &mut old else { panic!() };
        (on.window, on.title) = ("1".into(), in_front_is("1").windows[0].title.clone());
        typing.shared.lock().await.ran_once.push(old);
        let reply = typing.does(steps).await;
        let pressed = typing.sent().iter().filter(|batch| batch["ops"].to_string().contains("pointer_click")).count();
        let error = reply.error.unwrap_or_default();
        assert!(pressed == told && error.contains("already ran for this request"), "{name}: {pressed} {error}");
        assert_eq!(error.contains("nothing of the plan ran"), told == 0, "{name}: {error}");
    }
}

/// A site calls both of them "Comentar": the one that brings up the field, and the one that sends what is written in it. Only
/// what is known to have done no more than that is pressed once more, for a text, and then never again.
#[test]
fn a_button_that_only_opened_the_field_is_pressed_once_more_for_its_text() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_button_that_only_opened_the_field_is_pressed_once_more_for_its_text", a_button_that_only_opened_the_field_is_pressed_once_more_for_its_text_now);
}

async fn a_button_that_only_opened_the_field_is_pressed_once_more_for_its_text_now() {
    let (opened, sent) = (crate::actions::opened_by(&crate::risk::plain("Comentar")), crate::risk::plain("Comentar"));
    for (name, told, writes, goes) in [
        ("opened", vec![opened.clone()], Some("1"), true),
        ("without-text", vec![opened.clone()], None, false),
        ("text-elsewhere", vec![opened.clone()], Some("2"), false),
        ("may-have-sent", vec![], Some("1"), false),
        ("both", vec![opened, sent.clone()], Some("1"), false),
    ] {
        let (sock, _) = fake_comp(&format!("only-opened-{name}"), "ok");
        let shared = acting(&sock);
        let turn = {
            let mut st = shared.lock().await;
            st.turn_guard.told = told;
            st.turns
        };
        let button = element("Comentar", 80.0, 200.0, false);
        let aim = Aim { point: button.rect.center(), role: button.role, name: button.name.clone(), area: Some(button.rect), window: "1".into(), page: "Conversa".into(), ..Aim::default() };
        spend(&shared, turn, vec![Once::clicked(&aim)], false).await;
        assert!(shared.lock().await.was_pressed_for_good(&aim), "{name}: there is nothing to send yet");
        if let Some(window) = writes {
            let on = Page { window: window.into(), ..Page::default() };
            spend(&shared, turn, vec![Once::Text { text: "oi".into(), field: Some("chat".into()), sent: false, on }], false).await;
        }
        assert_eq!(!shared.lock().await.was_pressed_for_good(&aim), goes, "{name}");
        assert!(shared.lock().await.was_pressed(&aim), "{name}: not to give anything the keyboard");
        // now it sent
        shared.lock().await.turn_guard.told.push(sent.clone());
        spend(&shared, turn, vec![Once::clicked(&aim)], false).await;
        assert!(shared.lock().await.was_pressed_for_good(&aim), "{name}: not a third time");
    }
}

/// The text is meant for a field, and its place turns out to be that button: pressed for the keyboard, it would send what is
/// written already.
#[test]
fn a_button_that_only_opened_the_field_is_not_pressed_to_type() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_button_that_only_opened_the_field_is_not_pressed_to_type", a_button_that_only_opened_the_field_is_not_pressed_to_type_now);
}

async fn a_button_that_only_opened_the_field_is_not_pressed_to_type_now() {
    let typing = Typing::into_an(SLOW, "opened-types-in");
    FIELD.set(None);
    let mut scene = Scene::empty(1, Some(&in_front_is("1").windows[0]), "");
    scene.elements = vec![Element { id: 8, ..element("Comentar", 80.0, 200.0, false) }];
    describe_screen(Some(scene.clone()));
    let button = &scene.elements[0];
    let mut old = Once::clicked(&Aim {
        point: button.rect.center(), role: button.role, name: button.name.clone(), area: Some(button.rect), window: "1".into(), page: "Conversa".into(), ..Aim::default()
    });
    let Once::Click { on, .. } = &mut old else { panic!() };
    (on.opened, on.written) = (true, true);
    typing.shared.lock().await.ran_once.push(old);
    let reply = typing.does(vec![json!({ "type": "type_text", "text": "outra coisa", "target": "Comentar" })]).await;
    assert!(typing.sent().is_empty() && reply.error.as_deref().is_some_and(|error| error.contains(REPEATED)), "{:?}", reply.error);
}

/// A press that comes after a text may have sent it, also where the tree lists no field that holds it.
#[test]
fn a_button_that_is_pressed_after_a_text_did_not_only_open_the_field() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::a_button_that_is_pressed_after_a_text_did_not_only_open_the_field", a_button_that_is_pressed_after_a_text_did_not_only_open_the_field_now);
}

async fn a_button_that_is_pressed_after_a_text_did_not_only_open_the_field_now() {
    for (sent, opened) in [(false, false), (true, true)] {
        let (sock, _) = fake_comp(&format!("opened-after-{sent}"), "ok");
        let shared = acting(&sock);
        let turn = {
            let mut st = shared.lock().await;
            st.turn_guard.told = vec![crate::actions::opened_by(&crate::risk::plain("Comentar"))];
            st.turns
        };
        let button = element("Comentar", 80.0, 200.0, false);
        let aim = Aim { point: button.rect.center(), role: button.role, name: button.name.clone(), area: Some(button.rect), window: "1".into(), page: "Conversa".into(), ..Aim::default() };
        let text = |text: &str, sent| Once::Text { text: text.into(), field: None, sent, on: Page { window: "1".into(), ..Page::default() } };
        spend(&shared, turn, vec![text("ana", sent), Once::clicked(&aim), text("oi", false)], false).await;
        assert_eq!(!shared.lock().await.was_pressed_for_good(&aim), opened, "a search that went with its Enter waits for nothing: {sent}");
    }
}

/// Pointing at something is for what it shows: a tip, which is no control, or a menu.
#[test]
fn pointing_at_something_says_whether_anything_came_up() {
    crate::daemon::tests::stack::stays_within("daemon::tests::typing_together::pointing_at_something_says_whether_anything_came_up", pointing_at_something_says_whether_anything_came_up_now);
}

async fn pointing_at_something_says_whether_anything_came_up_now() {
    let tip = || WORDS.set(Some(Box::new(|| vec![says("Bom dia!", false), says("Salva o rascunho", false)])));
    let menu = || {
        let mut scene = Scene::empty(1, Some(&window("1", "firefox", PLACE, true)), "");
        scene.elements = vec![element("Salvar", 80.0, 200.0, false), Element { id: 9, ..element("Salvar como", 80.0, 230.0, false) }];
        describe_screen(Some(scene));
    };
    let nothing = || ();
    let shows: [(&str, &(dyn Fn() + Sync), &str); 4] = [
        ("tip", &tip, "Apontei para \"Salvar\"."),
        ("menu", &menu, "Apontei para \"Salvar\". Algo novo apareceu na tela."),
        ("nothing", &nothing, "Apontei para \"Salvar\", mas não vi nada aparecer."),
        // its texts cannot be read, so nobody knows
        ("unread", &nothing, "Apontei para \"Salvar\"."),
    ];
    for (name, comes, told) in shows {
        let typing = Typing::into_an(SLOW, &format!("points-{name}"));
        FIELD.set(None);
        if name == "unread" {
            WORDS.set(None);
        }
        let mut scene = Scene::empty(1, Some(&window("1", "firefox", PLACE, true)), "");
        scene.elements = vec![Element { id: 8, ..element("Salvar", 80.0, 200.0, false) }];
        describe_screen(Some(scene));
        let claude = FakeCli::saying(&format!("points-{name}"), &format!("while read -r l; do {}done", line_of(json!({ "ops": [{ "type": "hover", "target": "Salvar" }] }))));
        let mut events = {
            let mut st = typing.shared.lock().await;
            st.config.claude_bin = Some(claude.bin.clone());
            st.events_tx.subscribe()
        };
        picture_taken(&typing.shared).await;
        assert!(start_prompt_turn(&typing.shared, "aponta para Salvar".into(), None, None).await.ok);
        let end = async {
            while batches(&typing.seen).is_empty() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            let pointed = Instant::now();
            // a menu takes a moment, and a tip ends the wait
            tokio::time::sleep(Duration::from_millis(if name == "tip" { 100 } else { 300 })).await;
            comes();
            pointed
        };
        let ((end, ended), came) = tokio::join!(async { (finished(&mut events).await, Instant::now()) }, end);
        let ((ok, said), took) = (end, ended.saturating_duration_since(came));
        assert!(took < Duration::from_millis(if name == "tip" { 600 } else { 750 }), "{name}: {took:?}");
        WORDS.set(None);
        describe_screen(None);
        assert_eq!((ok, said.as_str()), (true, told), "{name}");
    }
}
