// SPDX-License-Identifier: GPL-3.0-or-later
//! The hand of the user in a window where the Dive writes, or where it asked about something that sends. They may go on to another conversation while
//! the text is under way, and none of what comes next is for that one. So a click or a key of theirs in that window ends what the Dive does there, and
//! nothing of it goes on by itself. To move the mouse ends nothing, and neither does what they press elsewhere, as in the question of the Dive.
//!
//! lume-comp counts how often that was, and turns down what goes out for another count, so nothing comes in between. It tells no key.

use std::sync::Arc;

use lume_wm::DiveInputOp;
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

/// It went out, so it does not say that nothing was done.
const UNSURE: &str = "the user clicked or typed in that window while the text went out, so nobody knows where the last of it is";

const SAYS_UNSURE: &str = "Parei: você clicou ou escreveu nessa janela enquanto eu escrevia. O último trecho pode ter caído noutro sítio. Não o escrevi outra vez nem enviei nada. Confira na tela.";
const SAYS_BEFORE: &str = "Parei: você clicou ou escreveu nessa janela, e não fiz lá o que ia fazer. Confira na tela e, quando quiser que eu siga, peça de novo.";
const SAYS_PART: &str = "Parei: você clicou ou escreveu nessa janela enquanto eu escrevia. Só o começo do texto entrou, no campo onde eu estava, e eu não o enviei. Confira na tela.";
const SAYS_ALL: &str = "Parei: você clicou ou escreveu nessa janela. O texto que eu já tinha escrito ficou no campo onde eu estava, e não fiz mais nada lá. Confira na tela.";

/// A window, and how often the hand of the user was in it when the Dive began there.
pub(crate) struct Mao {
    turn: u64,
    window: String,
    hand: u64,
    /// Something was written there.
    wrote: bool,
    /// The user was asked about what goes there next, so the count is of that question.
    asked: bool,
}

fn of<'a>(st: &'a mut SharedState, id: &str) -> Option<&'a mut Mao> {
    let turn = st.turns;
    st.maos.retain(|one| one.turn == turn);
    st.maos.iter_mut().find(|one| one.window == id)
}

/// The count that `ops` go out for, which begins with the first part of a text. `None`: whatever the user does there, they go.
pub(crate) async fn antes(shared: &Arc<Mutex<SharedState>>, lease: &mut HeldLease, ops: &[DiveInputOp], id: &str, de: De<'_>) -> Result<Option<u64>, String> {
    // What only lets go has to go out always, and a scene has its own rules.
    if id == SCREEN || !matches!(de, De::Ia | De::Texto(_)) || crate::porta::solta(ops) {
        return Ok(None);
    }
    let known = of(&mut *shared.lock().await, id).map(|one| one.hand);
    if known.is_some() || !matches!(de, De::Texto(_)) || !lease.client().counts_hands() {
        return Ok(known);
    }
    // The model chose it by a picture, and what they did there since makes another place of it.
    let seen = {
        let st = shared.lock().await;
        st.mao_na_foto.as_ref().filter(|(turn, window, _)| *turn == st.turns && window == id).map(|(.., hand)| *hand)
    };
    let hand = match seen {
        Some(hand) => hand,
        None => lease.hand_in(id).await.map_err(|err| err.to_string())?,
    };
    let mut st = shared.lock().await;
    let turn = st.turns;
    st.maos.push(Mao { turn, window: id.into(), hand, wrote: false, asked: false });
    Ok(Some(hand))
}

/// To call right before a picture for the model is taken.
pub(crate) async fn olha(shared: &Arc<Mutex<SharedState>>) {
    let front = {
        let mut st = shared.lock().await;
        st.mao_na_foto = None;
        // The lease is there from the beginning of the request on, and none is asked for only for this.
        if !st.lease.as_ref().is_some_and(lume_wm::lume_comp::DiveLeaseClient::counts_hands) {
            return;
        }
        daemon::in_front(&st.wm_state).map(|window| window.id.clone())
    };
    let Some(id) = front else { return };
    if let Ok(Some(hand)) = now_in(shared, &id).await {
        let mut st = shared.lock().await;
        st.mao_na_foto = Some((st.turns, id, hand));
    }
}

/// To call when something of `de` went out to `id`.
pub(crate) fn foi(st: &mut SharedState, id: &str, de: De<'_>) {
    let Some(one) = of(st, id) else { return };
    one.asked = false;
    one.wrote |= matches!(de, De::Texto(_));
    if !one.wrote {
        // It was there for the question alone.
        st.maos.retain(|one| one.window != id);
    }
}

/// Why the text ends when their hand was there between the moment that a part of it went out and the one that the field showed it.
pub(crate) fn no_meio() -> String {
    trace::emit("direct.hand", json!({ "wrote": true, "unsure": true }));
    UNSURE.into()
}

/// Why nothing goes to `id` any more, once lume-comp turned something down for the hand of the user. `in_part`: some of that one went out.
pub(crate) async fn parou(shared: &Arc<Mutex<SharedState>>, id: &str, in_part: bool) -> String {
    let wrote = in_part || of(&mut *shared.lock().await, id).is_some_and(|one| one.wrote);
    trace::emit("direct.hand", json!({ "wrote": wrote }));
    if wrote { SINCE } else { BEFORE }.into()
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
            st.maos.push(Mao { turn, window: id.into(), hand, wrote: false, asked: true });
            return Ok(());
        }
    }
    drop(st);
    Err(parou(shared, id, false).await)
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
            foi(&mut *shared.lock().await, "1", De::Ia);
            assert!(shared.lock().await.maos.is_empty(), "it was for that act alone");
            // Of a text it stays.
            {
                let mut st = shared.lock().await;
                let turn = st.turns;
                st.maos.push(Mao { turn, window: "1".into(), hand: 1, wrote: true, asked: false });
            }
            pergunta(&shared, "1").await.unwrap();
            foi(&mut *shared.lock().await, "1", De::Ia);
            hand_in(&sock, "1");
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
            (format!("only the first 3 of 9 characters were typed, and then: {SINCE}"), Some(SAYS_PART)),
            (format!("only the first 8 of 9 characters were typed, and then: {SINCE}"), Some(SAYS_ALL)),
            (format!("only the first 3 of 9 characters were typed, and then: {UNSURE}"), Some(SAYS_UNSURE)),
            ("the window closed".into(), None),
        ] {
            assert_eq!(ends_with(&why), reads, "{why}");
        }
        assert!([SAYS_BEFORE, SAYS_PART, SAYS_ALL, SAYS_UNSURE].iter().all(|says| says.contains("na tela") && says.starts_with("Parei")));
    }

    /// What a [`with_a_hand`] let through, in order, and `HAND` where the user pressed something.
    type Went = Arc<std::sync::Mutex<Vec<String>>>;
    const HAND: &str = "HAND";

    /// The lume-comp at `behind`, where the user presses something in the window 1 as soon as it answered the request number `nth` that says `what`,
    /// and before anybody reads that answer. 0 is never.
    fn with_a_hand(behind: &std::path::Path, what: &'static str, nth: usize) -> (std::path::PathBuf, Went) {
        use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let path = behind.with_file_name("hand.sock");
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let (went, left, behind) = (Went::default(), Arc::new(AtomicUsize::new(nth)), behind.to_path_buf());
        let all = Arc::clone(&went);
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let Ok(inner) = tokio::net::UnixStream::connect(&behind).await else { return };
                let (went, left, behind) = (Arc::clone(&all), Arc::clone(&left), behind.clone());
                tokio::spawn(async move {
                    let ((asks, mut answers), (says, mut takes)) = (stream.into_split(), inner.into_split());
                    let (mut asks, mut says) = (BufReader::new(asks).lines(), BufReader::new(says).lines());
                    let (mut asked, mut touches) = (serde_json::Value::Null, false);
                    loop {
                        tokio::select! {
                            line = asks.next_line() => {
                                let Ok(Some(line)) = line else { return };
                                asked = serde_json::from_str(&line).unwrap();
                                touches = line.contains(what) && left.fetch_update(Relaxed, Relaxed, |left| left.checked_sub(1)) == Ok(1);
                                if takes.write_all(format!("{line}\n").as_bytes()).await.is_err() {
                                    return;
                                }
                            }
                            line = says.next_line() => {
                                let Ok(Some(line)) = line else { return };
                                let said: serde_json::Value = serde_json::from_str(&line).unwrap();
                                if said["ok"] == true && asked["op"] == "dive_input" {
                                    let ops = asked["ops"].as_array().cloned().unwrap_or_default();
                                    went.lock().unwrap().extend(ops.iter().map(|op| if let Some(text) = op["text"].as_str() { format!("text {text}") } else { op["type"].as_str().unwrap().to_string() }));
                                }
                                if std::mem::take(&mut touches) {
                                    hand_in(&behind, "1");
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

    /// What a request with these replies of the model comes to, with the hand of the user in it: how it ends, what went out, and how often the model was heard.
    async fn request(name: &str, replies: &[&[&str]], (what, nth): (&'static str, usize)) -> (bool, String, Vec<String>, usize) {
        let name = format!("mao-{name}-{COUNTS_HANDS}");
        let (cli, mind) = crate::direct::tests::writes(&name, replies, false);
        let (shared, _seen, task) = crate::direct::tests::turn_of(&name, "escreve para a Ana", mind).await;
        let went = {
            let mut st = shared.lock().await;
            let (path, went) = with_a_hand(st.comp.socket_path(), what, nth);
            st.comp = lume_wm::lume_comp::LumeCompBackend::with_socket(path);
            went
        };
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        let trips = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap().lines().filter(|line| !line.is_empty()).count();
        let went = went.lock().unwrap().clone();
        (ok, summary, went, trips)
    }

    /// As it was seen on 26 December: they went on to another conversation while the click of the Dive was on its way, and lume-comp turned that click
    /// down, for they had the pointer. The model saw the other conversation in the next picture, and wrote there what was for the first one.
    #[tokio::test]
    async fn a_new_picture_forgives_no_hand() {
        const DONE: &[&str] = &["done \"Enviei.\"\n"];
        let grabbed = json!({ "ok": false, "error": "refused: pointer grabbed by the user", "reason": "pointer_grabbed", "ops_done": 0, "typed": 0 });
        crate::daemon::tests::refuses(&format!("mao-grabbed-{COUNTS_HANDS}"), "pointer_click", grabbed);
        let mut wrong = Vec::new();
        for (name, first) in [("grabbed", "click 100 50\ntype \"abcdef\"\n"), ("between", "click 100 50\n")] {
            let (ok, summary, went, trips) = request(name, &[&[first], &["type \"abcdef\"\n"], DONE, DONE], ("pointer_click", 1)).await;
            let after: Vec<_> = went.iter().skip_while(|one| *one != HAND).skip(1).collect();
            if ok || !summary.starts_with("Parei: você clicou ou escreveu nessa janela") || !went.contains(&HAND.to_string()) || !after.is_empty() || trips != 1 {
                wrong.push(format!("{name}: {ok} {summary}: {went:?}, {trips}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
