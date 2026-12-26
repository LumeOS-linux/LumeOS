// SPDX-License-Identifier: GPL-3.0-or-later
//! The hand of the user in a window where the Dive writes, or where it asked about something that sends. They may go on to another conversation while
//! the text is under way, and none of what comes next is for that one. So a click or a key of theirs in that window ends what the Dive does there, and
//! nothing of it goes on by itself. To move the mouse ends nothing, and neither does what they press elsewhere, as in the question of the Dive.
//!
//! lume-comp counts how often that was, and turns down what goes out for another count, so nothing comes in between. It tells no key.
//!
//! The count of a window is the one from right before the first picture of the request with it in front: that is where the model chose. A new picture
//! shows where they went and forgives nothing. Only their yes to a question does, for that was about what they left there.

use std::sync::Arc;

use lume_wm::lume_comp::InputRefused;
use lume_wm::{DiveInputOp, DiveReason};
use serde_json::json;
use tokio::sync::Mutex;

use crate::brake::HeldLease;
use crate::daemon::{self, SharedState};
use crate::direct::SCREEN;
use crate::porta::De;
use crate::trace;

/// For the model, and with either the request ends.
const BEFORE: &str = "não foi feito: the user clicked or typed in that window, so nothing goes there";
const SINCE: &str = "não foi feito: the user clicked or typed in that window after the text began, so nothing more goes there";

/// What went out there before is done, and stays so.
const DONE: &str = "the user clicked or typed in that window after something was done there, so nothing more goes there";

/// Whether their hand was there nobody says, and then nothing goes on.
const UNTOLD: &str = "não foi feito: nobody can tell whether the user was in that window, so nothing more goes there";

/// It went out, so it does not say that nothing was done.
const UNSURE: &str = "the user clicked or typed in that window while the text went out, so nobody knows where the last of it is";

const SAYS_UNSURE: &str = "Parei: você clicou ou escreveu nessa janela enquanto eu escrevia. O último trecho pode ter caído noutro sítio. Não o escrevi outra vez nem enviei nada. Confira na tela.";
const SAYS_BEFORE: &str = "Parei: você clicou ou escreveu nessa janela, e não fiz lá o que ia fazer. Confira na tela e, quando quiser que eu siga, peça de novo.";
const SAYS_PART: &str = "Parei: você clicou ou escreveu nessa janela enquanto eu escrevia. Só o começo do texto entrou, no campo onde eu estava, e eu não o enviei. Confira na tela.";
const SAYS_ALL: &str = "Parei: você clicou ou escreveu nessa janela. O texto que eu já tinha escrito ficou no campo onde eu estava, e não fiz mais nada lá. Confira na tela.";

const SAYS_DONE: &str = "Parei: você clicou ou escreveu nessa janela. O que eu já tinha feito lá continua feito, e não fiz mais nada. Confira na tela.";

const SAYS_UNTOLD: &str = "Parei: não consegui saber se você mexeu nessa janela, e não fiz mais nada lá. Confira na tela.";

/// What the Dive did last in a window, as far as the user has to hear of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Did {
    Nothing,
    /// A text of it stands there, and nothing was pressed that may have sent it.
    Wrote,
    Pressed,
}

/// A window, and how often the hand of the user was in it when the Dive began there.
pub(crate) struct Mao {
    turn: u64,
    window: String,
    hand: u64,
    did: Did,
    /// The user was asked about what goes there next, so the count is of that question.
    asked: bool,
}

fn of<'a>(st: &'a mut SharedState, id: &str) -> Option<&'a mut Mao> {
    let turn = st.turns;
    st.maos.retain(|one| one.turn == turn);
    st.maos.iter_mut().find(|one| one.window == id)
}

/// The count that `ops` go out for. `None`: whatever the user does there, they go.
pub(crate) async fn antes(shared: &Arc<Mutex<SharedState>>, lease: &mut HeldLease, ops: &[DiveInputOp], id: &str, de: De<'_>) -> Result<Option<u64>, String> {
    // What only lets go has to go out always.
    if id == SCREEN || matches!(de, De::Larga(_)) || crate::porta::solta(ops) {
        return Ok(None);
    }
    let known = of(&mut *shared.lock().await, id).map(|one| one.hand);
    let hand = match known {
        Some(hand) => hand,
        None if !lease.client().counts_hands() => return Ok(None),
        // It was in front in no picture.
        None => {
            let hand = lease.hand_in(id).await.map_err(|err| err.to_string())?;
            let mut st = shared.lock().await;
            let turn = st.turns;
            st.maos.push(Mao { turn, window: id.into(), hand, did: Did::Nothing, asked: false });
            hand
        }
    };
    if !matches!(de, De::Cena | De::TextoDaCena(_)) {
        trace::emit("direct.hand_sent", json!({ "window": id, "hand": hand }));
    }
    Ok(Some(hand))
}

/// To call right before a picture for the model is taken. `Err`: they were in the window in front since its first picture, and the request is over.
pub(crate) async fn olha(shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
    // The window may close right then, and another one is in front. More than once nobody waits for that.
    for tries in 0..2 {
        let front = {
            let st = shared.lock().await;
            // The lease is there from the beginning of the request on, and none is asked for only for this.
            if !st.lease.as_ref().is_some_and(lume_wm::lume_comp::DiveLeaseClient::counts_hands) {
                return Ok(());
            }
            daemon::in_front(&st.wm_state).map(|window| window.id.clone())
        };
        let Some(id) = front else { return Ok(()) };
        let hand = match now_in(shared, &id).await {
            Ok(Some(hand)) => hand,
            Ok(None) => return Ok(()),
            Err(_) if tries == 0 => {
                daemon::refresh_windows(shared).await;
                continue;
            }
            Err(_) => break,
        };
        let was = {
            let mut st = shared.lock().await;
            let turn = st.turns;
            let was = of(&mut st, &id).map(|one| one.hand);
            if was.is_none() {
                st.maos.push(Mao { turn, window: id.clone(), hand, did: Did::Nothing, asked: false });
            }
            was
        };
        trace::emit("direct.hand_seen", json!({ "window": id, "hand": hand, "was": was }));
        return if was.is_some_and(|was| was != hand) { Err(parou(shared, &id, Did::Nothing).await) } else { Ok(()) };
    }
    // Before the first act there is nothing that they could have changed for it.
    let has_begun = {
        let mut st = shared.lock().await;
        let turn = st.turns;
        st.maos.retain(|one| one.turn == turn);
        st.maos.iter().any(|one| one.did != Did::Nothing)
    };
    if has_begun { Err(nao_se_sabe()) } else { Ok(()) }
}

/// Why nothing goes on once lume-comp does not say how often their hand was there.
fn nao_se_sabe() -> String {
    trace::emit("direct.hand", json!({ "untold": true }));
    UNTOLD.into()
}

/// To call when something of `de` went out to `id`. `presses`: it was more than to move and to scroll. `sim`: the user said yes to it.
pub(crate) fn foi(st: &mut SharedState, id: &str, de: De<'_>, presses: bool, sim: bool) {
    let Some(one) = of(st, id) else { return };
    one.asked = false;
    if matches!(de, De::Texto(_)) {
        one.did = Did::Wrote;
    } else if presses && (sim || one.did != Did::Wrote) {
        one.did = Did::Pressed;
    }
}

/// Why the request ends with `err`, which lume-comp turned down of what went out to `id` for the count `meant`: it says that it was the hand of the
/// user, or that was there since, or nobody can tell. They may hold the button that it found down, and a menu may as well. `in_part`: what of it went
/// out. `None`: it was not their hand.
pub(crate) async fn recusa(shared: &Arc<Mutex<SharedState>>, lease: &mut HeldLease, err: &std::io::Error, id: &str, meant: Option<u64>, in_part: Did) -> Option<String> {
    let refused = InputRefused::of(err)?;
    // These end the request by themselves, and no lease is there to ask with.
    let is_over = matches!(refused.reason, Some(DiveReason::LeaseLost | DiveReason::SessionLocked));
    let now = match meant {
        Some(_) if !is_over => lease.hand_in(id).await.ok(),
        _ => None,
    };
    if meant.is_some() {
        trace::emit("direct.hand_refused", json!({ "window": id, "meant": meant, "now": now, "reason": refused.reason }));
    }
    match (meant, now) {
        _ if refused.reason == Some(DiveReason::UserInWindow) => Some(parou(shared, id, in_part).await),
        (None, _) => None,
        (Some(meant), Some(now)) if meant == now => None,
        (_, Some(_)) => Some(parou(shared, id, in_part).await),
        (_, None) if is_over => None,
        (_, None) => Some(nao_se_sabe()),
    }
}

/// Why the text ends when their hand was there between the moment that a part of it went out and the one that the field showed it.
pub(crate) fn no_meio() -> String {
    trace::emit("direct.hand", json!({ "wrote": true, "unsure": true }));
    UNSURE.into()
}

/// Why nothing goes to `id` any more, once their hand was there. `in_part`: what of the act that ends with it went out.
pub(crate) async fn parou(shared: &Arc<Mutex<SharedState>>, id: &str, in_part: Did) -> String {
    let before = of(&mut *shared.lock().await, id).map_or(Did::Nothing, |one| one.did);
    let did = if in_part == Did::Nothing { before } else { in_part };
    trace::emit("direct.hand", json!({ "wrote": did == Did::Wrote }));
    match did {
        Did::Nothing => BEFORE,
        Did::Wrote => SINCE,
        Did::Pressed => DONE,
    }
    .into()
}

async fn now_in(shared: &Arc<Mutex<SharedState>>, id: &str) -> Result<Option<u64>, String> {
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    let mut lease = daemon::take_lease(shared).await.map_err(|err| err.to_string())?;
    let hand = if lease.client().counts_hands() { lease.hand_in(id).await.map(Some) } else { Ok(None) };
    daemon::return_lease(shared, Some(lease)).await;
    hand.map_err(|err| err.to_string())
}

/// To call right before the user is asked about something that sends in `id`: what they do there from now on makes their yes a yes to something else.
pub(crate) async fn pergunta(shared: &Arc<Mutex<SharedState>>, id: &str) -> Result<(), String> {
    let Some(hand) = now_in(shared, id).await? else { return Ok(()) };
    let mut st = shared.lock().await;
    let turn = st.turns;
    match of(&mut st, id) {
        // They were there since the text began, and before anything was asked.
        Some(one) if one.hand != hand && !one.asked => {}
        Some(one) => {
            (one.hand, one.asked) = (hand, true);
            return Ok(());
        }
        None => {
            st.maos.push(Mao { turn, window: id.into(), hand, did: Did::Nothing, asked: true });
            return Ok(());
        }
    }
    drop(st);
    Err(parou(shared, id, Did::Nothing).await)
}

/// To call once all that the question shows was read, and right before it comes up: they may have gone on to another conversation meanwhile, and the text
/// in it would be of the one before.
pub(crate) async fn ainda(shared: &Arc<Mutex<SharedState>>, id: &str) -> Result<(), String> {
    let Some(asked) = of(&mut *shared.lock().await, id).map(|one| one.hand) else { return Ok(()) };
    if now_in(shared, id).await?.is_some_and(|now| now != asked) { Err(parou(shared, id, Did::Nothing).await) } else { Ok(()) }
}

/// Whether the hand of the user was in `id` since they were asked.
pub(crate) async fn mexeu(shared: &Arc<Mutex<SharedState>>, id: &str) -> Result<bool, String> {
    let Some(asked) = of(&mut *shared.lock().await, id).filter(|one| one.asked).map(|one| one.hand) else { return Ok(false) };
    let is_so = now_in(shared, id).await?.is_some_and(|now| now != asked);
    if is_so {
        trace::emit("direct.hand", json!({ "asked": true }));
    }
    Ok(is_so)
}

/// What the user reads when `why` ends the task.
pub(crate) fn ends_with(why: &str) -> Option<&'static str> {
    if why.contains(UNSURE) {
        return Some(SAYS_UNSURE);
    }
    if why.contains(UNTOLD) {
        return Some(SAYS_UNTOLD);
    }
    if why.contains(DONE) {
        return Some(SAYS_DONE);
    }
    if why.contains(BEFORE) {
        return Some(SAYS_BEFORE);
    }
    if !why.contains(SINCE) {
        return None;
    }
    // As `direct::write` says it. Where only the Enter at the end is missing all of the text is there.
    let went = why.strip_prefix("only the first ").and_then(|rest| {
        let (went, rest) = rest.split_once(" of ")?;
        Some((went.parse::<usize>().ok()?, rest.split_once(' ')?.0.parse::<usize>().ok()?))
    });
    Some(if went.is_some_and(|(went, all)| went + 1 < all) { SAYS_PART } else { SAYS_ALL })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::tests::{COUNTS_HANDS, acting, fake_comp, hand_in};

    /// A mark of a text is over with the first press of the user, and one of a question begins anew with the next question.
    #[tokio::test]
    async fn what_the_user_does_there_counts_from_the_text_or_from_the_question_on() {
        let (sock, _seen) = fake_comp(&format!("mao-{COUNTS_HANDS}"), "ok");
        let shared = acting(&sock);
        daemon::as_task(&shared, async {
            assert_eq!(mexeu(&shared, "1").await, Ok(false), "nobody was asked");
            pergunta(&shared, "1").await.unwrap();
            assert_eq!(mexeu(&shared, "1").await, Ok(false));
            hand_in(&sock, "2");
            assert_eq!(mexeu(&shared, "1").await, Ok(false), "in another window");
            hand_in(&sock, "1");
            assert_eq!(mexeu(&shared, "1").await, Ok(true));
            pergunta(&shared, "1").await.unwrap();
            assert_eq!(mexeu(&shared, "1").await, Ok(false), "asked anew");
            foi(&mut *shared.lock().await, "1", De::Ia, true, true);
            assert_eq!(of(&mut *shared.lock().await, "1").map(|one| (one.hand, one.did, one.asked)), Some((1, Did::Pressed, false)), "the count of the last question stays");
            pergunta(&shared, "1").await.unwrap();
            foi(&mut *shared.lock().await, "1", De::Ia, false, false);
            hand_in(&sock, "1");
            assert_eq!(pergunta(&shared, "1").await, Err(DONE.into()));
            // Of a text that stands there more is told, until something that they said yes to is pressed.
            of(&mut *shared.lock().await, "1").unwrap().did = Did::Wrote;
            foi(&mut *shared.lock().await, "1", De::Ia, true, false);
            assert_eq!(pergunta(&shared, "1").await, Err(SINCE.into()));
            shared.lock().await.turns += 1;
            assert!(of(&mut *shared.lock().await, "1").is_none(), "of another request");
        })
        .await;
    }

    #[test]
    fn the_user_reads_how_far_the_text_came() {
        for (why, reads) in [
            (BEFORE.to_string(), Some(SAYS_BEFORE)),
            (SINCE.into(), Some(SAYS_ALL)),
            (DONE.into(), Some(SAYS_DONE)),
            (UNTOLD.into(), Some(SAYS_UNTOLD)),
            (format!("only the first 3 of 9 characters were typed, and then: {SINCE}"), Some(SAYS_PART)),
            (format!("only the first 8 of 9 characters were typed, and then: {SINCE}"), Some(SAYS_ALL)),
            (format!("only the first 3 of 9 characters were typed, and then: {UNSURE}"), Some(SAYS_UNSURE)),
            ("the window closed".into(), None),
        ] {
            assert_eq!(ends_with(&why), reads, "{why}");
        }
        assert!([SAYS_BEFORE, SAYS_PART, SAYS_ALL, SAYS_UNSURE, SAYS_DONE, SAYS_UNTOLD].iter().all(|says| says.contains("na tela") && says.starts_with("Parei")));
    }

    /// What a [`with_a_hand`] let through, in order, and `HAND` where the user pressed something.
    type Went = Arc<std::sync::Mutex<Vec<String>>>;
    const HAND: &str = "HAND";

    /// As soon as lume-comp answered the request number `nth` that says `what`, and before anybody reads that answer. 0 is never.
    #[derive(Clone, Copy)]
    struct When {
        what: &'static str,
        nth: usize,
        /// Only those count that come after some text.
        after_a_text: bool,
        /// Then it is not the user who presses something: from there on lume-comp does not say how often they did.
        untold: bool,
    }

    const fn when(what: &'static str, nth: usize) -> When {
        When { what, nth, after_a_text: false, untold: false }
    }

    /// The lume-comp at `behind`, where the user presses something in the window 1 then.
    fn with_a_hand(behind: &std::path::Path, When { what, nth, after_a_text, untold }: When) -> (std::path::PathBuf, Went) {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let path = behind.with_file_name("hand.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let (went, left, behind) = (Went::default(), Arc::new(AtomicUsize::new(nth)), behind.to_path_buf());
        let all = Arc::clone(&went);
        let is_silent = Arc::new(std::sync::atomic::AtomicBool::new(false));
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let Ok(inner) = tokio::net::UnixStream::connect(&behind).await else { return };
                let (went, left, behind, is_silent) = (Arc::clone(&all), Arc::clone(&left), behind.clone(), Arc::clone(&is_silent));
                tokio::spawn(async move {
                    let ((asks, mut answers), (says, mut takes)) = (stream.into_split(), inner.into_split());
                    let (mut asks, mut says) = (BufReader::new(asks).lines(), BufReader::new(says).lines());
                    let (mut asked, mut touches) = (serde_json::Value::Null, false);
                    loop {
                        tokio::select! {
                            line = asks.next_line() => {
                                let Ok(Some(line)) = line else { return };
                                asked = serde_json::from_str(&line).unwrap();
                                let counts = !after_a_text || went.lock().unwrap().iter().any(|one| one.starts_with("text"));
                                touches = counts && line.contains(what) && left.fetch_update(Relaxed, Relaxed, |left| left.checked_sub(1)) == Ok(1);
                                if takes.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                                    return;
                                }
                            }
                            line = says.next_line() => {
                                let Ok(Some(mut line)) = line else { return };
                                if is_silent.load(Relaxed) && asked["op"] == "dive_hand" {
                                    line = json!({ "ok": false, "error": "no answer" }).to_string();
                                }
                                let said: serde_json::Value = serde_json::from_str(&line).unwrap();
                                if said["ok"] == true && asked["op"] == "dive_input" {
                                    let ops = asked["ops"].as_array().cloned().unwrap_or_default();
                                    went.lock().unwrap().extend(ops.iter().map(|op| if let Some(text) = op["text"].as_str() { format!("text {text}") } else { op["type"].as_str().unwrap().to_string() }));
                                }
                                if std::mem::take(&mut touches) {
                                    if untold {
                                        is_silent.store(true, Relaxed);
                                    } else {
                                        hand_in(&behind, "1");
                                    }
                                    went.lock().unwrap().push(HAND.into());
                                }
                                if answers.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                });
            }
        });
        (path, went)
    }

    /// How a request ended.
    #[derive(Debug)]
    struct End {
        ok: bool,
        summary: String,
        went: Vec<String>,
        /// What the user was asked.
        lines: Vec<String>,
        /// How often the model was heard.
        trips: usize,
    }

    impl End {
        /// What went out behind the hand of the user.
        fn after(&self) -> Vec<&String> {
            self.went.iter().skip_while(|one| *one != HAND).skip(1).collect()
        }

        fn has(&self, what: &str) -> usize {
            self.went.iter().filter(|one| *one == what).count()
        }
    }

    /// What a request with these replies of the model comes to, with the hand of the user in it. `answers`: what they do with each question, by its
    /// number, at the socket of the fake, and what they say. It may put another text in the field.
    async fn asks(name: &str, replies: &[&[&str]], at: When, answers: impl Fn(usize, &std::path::Path, &std::cell::RefCell<Option<String>>) -> bool) -> End {
        use crate::scene::tests::{ADDRESS, OLHAR, SAYS, element, mostra};
        use crate::scene::{Element, STATE_EDITABLE, STATE_FOCUSED, Scene};
        use crate::{actions, confirm, direct, direto};
        const SITE: &str = "https://conversa.com/a";
        let name = format!("mao-{name}-{COUNTS_HANDS}");
        let (cli, mind) = direct::tests::writes(&name, replies, false);
        let (shared, _seen, task) = direct::tests::turn_of(&name, "escreve para a Ana", mind).await;
        let (went, mut cards, behind) = {
            let mut st = shared.lock().await;
            let behind = st.comp.socket_path().to_path_buf();
            let (path, went) = with_a_hand(&behind, at);
            st.comp = lume_wm::lume_comp::LumeCompBackend::with_socket(path);
            st.config.asks = lume_dive_core::config::Asks::Always;
            (went, confirm::tests::cards(&st), behind)
        };
        let field = || Element { id: 1, role: "entry", states: 1 << STATE_EDITABLE | 1 << STATE_FOCUSED, page: Some(1.0), ..element("Mensagem", 100.0, 100.0, false) };
        actions::tests::describe_app(move || {
            let mut cena = Scene::empty(1, None, "");
            let button = Element { id: 2, page: Some(1.0), ..element("Excluir", 300.0, 50.0, false) };
            (cena.window_id, cena.app_id, cena.elements) = ("1".into(), "firefox".into(), vec![field(), button]);
            cena
        });
        OLHAR.set(Some(Box::new(move |id| Some(mostra(id, Some(SITE), Some(&field()), &[])))));
        ADDRESS.set(Some(SITE));
        let instead = std::rc::Rc::new(std::cell::RefCell::new(None::<String>));
        let (typed, other) = (Arc::clone(&went), std::rc::Rc::clone(&instead));
        SAYS.set(Some(Box::new(move || other.borrow().clone().or_else(|| Some(typed.lock().unwrap().iter().filter_map(|one| one.strip_prefix("text ")).collect())))));
        let mut lines = Vec::new();
        let (ok, summary) = {
            let mut ended = std::pin::pin!(direto::tests::ends(&shared, task));
            loop {
                tokio::select! {
                    (_, ok, summary) = &mut ended => break (ok, summary),
                    Some((question, answer)) = cards.recv() => {
                        lines.push(question.line());
                        tokio::time::sleep(confirm::TOO_SOON + std::time::Duration::from_millis(20)).await;
                        answer.send(answers(lines.len(), &behind, &instead)).unwrap();
                    }
                }
            }
        };
        (SAYS.take(), OLHAR.take());
        ADDRESS.set(None);
        actions::tests::describe_screen(None);
        let trips = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap().lines().filter(|line| !line.is_empty()).count();
        let went = went.lock().unwrap().clone();
        End { ok, summary, went, lines, trips }
    }

    /// The same of a plain window, where nobody is asked.
    async fn request(name: &str, replies: &[&[&str]], at: When) -> End {
        let name = format!("mao-{name}-{COUNTS_HANDS}");
        let (cli, mind) = crate::direct::tests::writes(&name, replies, false);
        let (shared, _seen, task) = crate::direct::tests::turn_of(&name, "escreve para a Ana", mind).await;
        let went = {
            let mut st = shared.lock().await;
            let (path, went) = with_a_hand(st.comp.socket_path(), at);
            st.comp = lume_wm::lume_comp::LumeCompBackend::with_socket(path);
            went
        };
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        let trips = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap().lines().filter(|line| !line.is_empty()).count();
        let went = went.lock().unwrap().clone();
        End { ok, summary, went, lines: Vec::new(), trips }
    }

    const DONE_SO: &[&str] = &["done \"Enviei.\"\n"];

    /// The click of the Dive is turned down, for something has the pointer.
    fn grabs(name: &str) {
        let grabbed = json!({ "ok": false, "error": "refused: pointer grabbed by the user", "reason": "pointer_grabbed", "ops_done": 0, "typed": 0 });
        crate::daemon::tests::refuses(&format!("mao-{name}-{COUNTS_HANDS}"), "pointer_click", grabbed);
    }

    /// As it was seen on 26 December: they went on to another conversation while the click of the Dive was on its way, and lume-comp turned that click
    /// down, for they had the pointer. The model saw the other conversation in the next picture, and wrote there what was for the first one.
    #[tokio::test]
    async fn a_new_picture_forgives_no_hand() {
        grabs("grabbed");
        let mut wrong = Vec::new();
        for (name, first, reads) in [("grabbed", "click 100 50\ntype \"abcdef\"\n", SAYS_BEFORE), ("between", "click 100 50\n", SAYS_DONE)] {
            let end = request(name, &[&[first], &["type \"abcdef\"\n"], DONE_SO, DONE_SO], when("pointer_click", 1)).await;
            if end.ok || end.summary != reads || end.has(HAND) != 1 || !end.after().is_empty() || end.trips != 1 {
                wrong.push(format!("{name}: {end:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Something else has the pointer, as a menu does: the model hears it and goes on, as ever.
    #[tokio::test]
    async fn a_pointer_that_nobody_pressed_ends_nothing() {
        grabs("menu");
        let end = request("menu", &[&["click 100 50\n"], &["type \"abcdef\"\n"], DONE_SO, DONE_SO], when("pointer_click", 0)).await;
        assert!(end.ok && end.went.concat() == "text abtext cdtext ef" && end.trips == 3, "{end:?}");
    }

    /// Whatever the act is, it is for what stood in the picture.
    #[tokio::test]
    async fn no_act_goes_out_behind_the_hand() {
        let mut wrong = Vec::new();
        for (name, act) in [("click", "click 100 50"), ("key", "press ctrl+l"), ("letter", "press a"), ("drag", "drag 100 50 200 150"), ("wheel", "scroll 100 150 0 200"), ("text", "type \"abcdef\""), ("held", "hold shift")] {
            let end = request(&format!("behind-{name}"), &[&[act, "\n"], DONE_SO, DONE_SO], when("dive_hand", 1)).await;
            if end.ok || end.summary != SAYS_BEFORE || end.went != [HAND] || end.trips != 1 {
                wrong.push(format!("{name}: {end:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Where nobody can tell whether it was the hand of the user nothing goes on, and nobody reads that it was.
    #[tokio::test]
    async fn a_hand_that_nobody_can_tell_of_ends_it() {
        grabs("untold");
        let mut wrong = Vec::new();
        for (name, first) in [("untold", "click 100 50\ntype \"abcdef\"\n"), ("untold-picture", "click 100 50\n")] {
            let end = request(name, &[&[first], &["type \"abcdef\"\n"], DONE_SO, DONE_SO], When { untold: true, ..when("pointer_click", 1) }).await;
            if end.ok || end.summary != SAYS_UNTOLD || !end.after().is_empty() || end.trips != 1 {
                wrong.push(format!("{name}: {end:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// The count is of the window, from its first picture on: what they do in another one is for that one, and what they did in this one while the Dive was
    /// elsewhere counts.
    #[tokio::test]
    async fn the_count_is_of_the_window_from_its_first_picture_on() {
        for (name, theirs, goes) in [("beside", "2", true), ("meanwhile", "1", false)] {
            let (sock, _seen) = fake_comp(&format!("mao-{name}-{COUNTS_HANDS}"), "ok");
            let shared = acting(&sock);
            let front = async |id: &str| {
                let mut st = shared.lock().await;
                st.wm_state.windows.iter_mut().for_each(|w| w.focused = w.id == id);
                st.wm_state.focused_window = Some(id.into());
            };
            {
                let mut st = shared.lock().await;
                let other = lume_wm::WmWindow { id: "2".into(), ..st.wm_state.windows[0].clone() };
                st.wm_state.windows.push(other);
            }
            daemon::as_task(&shared, async {
                // The lease of the request.
                now_in(&shared, "1").await.unwrap();
                assert_eq!(olha(&shared).await, Ok(()), "{name}: the first picture");
                // Before its first picture nothing was chosen in it.
                hand_in(&sock, theirs);
                front("2").await;
                assert_eq!(olha(&shared).await, Ok(()), "{name}: the other one");
                front("1").await;
                assert_eq!(olha(&shared).await, if goes { Ok(()) } else { Err(BEFORE.into()) }, "{name}: back");
            })
            .await;
        }
    }

    const ENTER: &[&[&str]] = &[&["type \"abcdef\"\npress enter\n"], DONE_SO, DONE_SO, DONE_SO];

    /// The text of the question was read, and they went on to another conversation before it came up: it would show the text of the one before.
    #[tokio::test]
    async fn no_question_comes_up_behind_the_hand() {
        let end = asks("reads", ENTER, When { after_a_text: true, ..when("dive_hand", 1) }, |_, _, _| true).await;
        assert!(!end.ok && end.lines.is_empty() && end.summary == SAYS_ALL && end.after().is_empty() && end.trips == 1, "{end:?}");
    }

    /// With the question up they change the text and say yes: they are asked about the new one, and their yes to that is for all that they did until then.
    /// The next picture ends nothing. What they do in another window, and in the question, is no change.
    #[tokio::test]
    async fn a_yes_to_what_stands_there_now_forgives_the_hand() {
        let end = asks("changes", ENTER, when("", 0), |nth, sock, field| {
            if nth == 1 {
                hand_in(sock, "1");
                field.replace(Some("abcdef, tchau".into()));
            }
            true
        })
        .await;
        assert!(end.lines.len() == 2 && end.lines[1].contains("abcdef, tchau") && end.has("key_combo") == 1 && end.trips == 2 && !end.summary.contains("você clicou"), "{end:?}");
        let end = asks("elsewhere", ENTER, when("", 0), |_, sock, _| {
            hand_in(sock, "2");
            true
        })
        .await;
        assert!(end.lines.len() == 1 && end.has("key_combo") == 1 && end.trips == 2 && !end.summary.contains("você clicou"), "{end:?}");
    }

    /// They go on to another conversation with the question up. Their yes sends nothing, and nobody shows them the text of the one before again.
    #[tokio::test]
    async fn a_yes_after_another_conversation_sends_nothing() {
        let end = asks("another", ENTER, when("", 0), |nth, sock, field| {
            if nth == 1 {
                hand_in(sock, "1");
                field.replace(Some("bom dia, Bia".into()));
            }
            nth == 1
        })
        .await;
        assert!(!end.ok && end.has("key_combo") == 0 && end.lines.iter().skip(1).all(|line| !line.contains("abcdef")) && end.trips == 1, "{end:?}");
    }

    /// And of what sends nothing: the act is not done, and they read so.
    #[tokio::test]
    async fn what_erases_does_not_go_out_behind_the_hand() {
        let end = asks("erases", &[&["type \"abcdef\"\n"], &["click 160 30\n"], DONE_SO, DONE_SO], when("", 0), |_, sock, _| {
            hand_in(sock, "1");
            true
        })
        .await;
        assert!(!end.ok && end.lines.len() == 1 && end.has("pointer_click") == 0 && end.summary == SAYS_ALL && end.trips == 2, "{end:?}");
    }

    /// A stroke of a drawing that they come into breaks off, and nothing is mended or taken back. Without them all of it goes out.
    #[tokio::test]
    async fn a_stroke_stops_at_the_hand_and_nothing_mends_it() {
        for (name, nth) in [("stroke", 2), ("stroke-alone", 0)] {
            let (sock, _seen) = fake_comp(&format!("mao-{name}-{COUNTS_HANDS}"), "ok");
            let shared = acting(&sock);
            let (path, went) = with_a_hand(&sock, when("dive_input", nth));
            shared.lock().await.comp = lume_wm::lume_comp::LumeCompBackend::with_socket(path);
            daemon::as_task(&shared, async {
                let passe = crate::porta::passes(&shared, &crate::porta::Vai::Brilho).await.unwrap();
                let points = [(100.0, 100.0), (300.0, 200.0), (500.0, 100.0)];
                let (drew, _) = daemon::drag_direct(&shared, &points, None, "1", lume_wm::drag::Pace::SURE, &passe, De::Cena).await;
                let undo = vec![DiveInputOp::KeyCombo { keys: vec!["Control_L".into(), "z".into()] }];
                let (mended, _) = daemon::send_direct(&shared, undo, "1", &passe, De::Cena).await;
                let went = went.lock().unwrap().clone();
                let after = went.iter().skip_while(|one| *one != HAND).count();
                if nth == 0 {
                    assert!(drew.is_ok() && mended.is_ok() && went.len() > 5 && after == 0, "{drew:?} {mended:?} {went:?}");
                } else {
                    let ended = |went: &Result<(), String>| went.as_ref().is_err_and(|why| ends_with(why).is_some());
                    assert!(ended(&drew) && ended(&mended) && after == 1, "{drew:?} {mended:?} {went:?}");
                }
            })
            .await;
        }
    }
}
