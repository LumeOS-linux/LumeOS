// SPDX-License-Identifier: GPL-3.0-or-later
//! The hand of the user in a window where the Dive writes, or where it asked about something that sends. They may go on to another conversation while
//! the text is under way, and none of what comes next is for that one. So a click or a key of theirs in that window ends what the Dive does there, and
//! nothing of it goes on by itself. To move the mouse ends nothing, and neither does what they press elsewhere, as in the question of the Dive.
//!
//! lume-comp counts how often that was, and turns down what goes out for another count, so nothing comes in between. It tells no key.
//!
//! The count of a window is the one from right before the first picture of the request with it in front: that is where the model chose. A new picture
//! shows where they went and forgives nothing. Only their yes to a question does, for that was about what they left there. Every window has its count
//! from before the picture, for the model may choose one beside that in front. One that has none gets none when the act goes out. But one that came up
//! since, as what the Dive opens does, was touched by nobody before that: it begins at nothing, and all that they do there counts.
//!
//! What lume-comp turns down it also lets go of, right where the pointer is. So nothing that carries something goes out for a count: their hand is asked
//! for before, and then the thing goes back to where it was taken.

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
    /// It was in front in a picture, or something went there: no picture gives it another count.
    fixed: bool,
}

fn of<'a>(st: &'a mut SharedState, id: &str) -> Option<&'a mut Mao> {
    let turn = st.turns;
    st.maos.retain(|one| one.turn == turn);
    st.maos.iter_mut().find(|one| one.window == id)
}

/// The count that a window without one begins at, for what goes there. lume-comp begins at nothing for each window. So one that came up after the
/// picture has a count without anybody being asked, and to ask would forgive what they did there since. `Err`: it was there, and did not tell. `None`:
/// there was no picture in this request.
fn begins_at(st: &SharedState, id: &str) -> Option<Result<u64, ()>> {
    let (_, asked) = st.mao_vista.as_ref().filter(|(turn, _)| *turn == st.turns)?;
    Some(if asked.iter().any(|one| one == id) { Err(()) } else { Ok(0) })
}

/// The count that `ops` go out for. `None`: whatever the user does there, they go.
pub(crate) async fn antes(shared: &Arc<Mutex<SharedState>>, lease: &mut HeldLease, ops: &[DiveInputOp], id: &str, de: De<'_>) -> Result<Option<u64>, String> {
    // What only lets go has to go out always.
    if id == SCREEN || matches!(de, De::Larga(_)) || crate::porta::solta(ops) {
        return Ok(None);
    }
    let (known, carries, begins) = {
        let mut st = shared.lock().await;
        let (carries, begins) = (st.presas.botao, begins_at(&st, id));
        let known = of(&mut st, id).map(|one| {
            one.fixed = true;
            one.hand
        });
        (known, carries, begins)
    };
    // `Hands::go` asked for their hand, and the way back goes always.
    if carries && !ops.is_empty() && ops.iter().all(|op| matches!(op, DiveInputOp::PointerMoveAbs { .. })) {
        return Ok(None);
    }
    let is_of_a_scene = matches!(de, De::Cena | De::TextoDaCena(_));
    let hand = match known {
        Some(hand) => hand,
        None if !lease.client().counts_hands() => return Ok(None),
        None => {
            let hand = match begins {
                Some(Ok(hand)) => hand,
                Some(Err(())) => return Err(nao_se_sabe()),
                None => lease.hand_in(id).await.map_err(|err| err.to_string())?,
            };
            let mut st = shared.lock().await;
            let turn = st.turns;
            st.maos.push(Mao { turn, window: id.into(), hand, did: Did::Nothing, asked: false, fixed: true });
            hand
        }
    };
    if carries {
        match lease.hand_in(id).await {
            Ok(now) if now != hand => return Err(parou(shared, id, Did::Nothing).await),
            Ok(_) => {}
            Err(_) if is_gone(shared, id).await => {}
            Err(_) => return Err(nao_se_sabe()),
        }
        if !matches!(de, De::Texto(_) | De::TextoDaCena(_)) {
            return Ok(None);
        }
    }
    if !is_of_a_scene {
        trace::emit("direct.hand_sent", json!({ "window": id, "hand": hand }));
    }
    Ok(Some(hand))
}

/// To call right before a picture for the model is taken: from here on each window has its count. `Err`: they were in the one in front since its first
/// picture, and the request is over.
pub(crate) async fn olha(shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
    // The window may close right then, and another one is in front. More than once nobody waits for that.
    for tries in 0..2 {
        let (windows, front) = {
            let mut st = shared.lock().await;
            let turn = st.turns;
            st.maos.retain(|one| one.turn == turn);
            // It is there from the beginning of the request on, and a drag that broke off ends it.
            let counts = st.lease.as_ref().map_or(!st.maos.is_empty(), lume_wm::lume_comp::DiveLeaseClient::counts_hands);
            if !counts {
                return Ok(());
            }
            let windows: Vec<String> = st.wm_state.windows.iter().map(|window| window.id.clone()).collect();
            st.mao_vista = Some((turn, windows.clone()));
            (windows, daemon::in_front(&st.wm_state).map(|window| window.id.clone()))
        };
        let read = now_in_all(shared, windows).await;
        let mut hers = false;
        let mut is_told = front.is_none();
        {
            let mut st = shared.lock().await;
            let turn = st.turns;
            for (id, hand) in read {
                let is_front = front.as_ref() == Some(&id);
                // Of one that is not in front it is enough that nothing goes there.
                let Some(hand) = hand else { continue };
                is_told |= is_front;
                let was = of(&mut st, &id).map(|one| {
                    let was = one.hand;
                    if !one.fixed {
                        one.hand = hand;
                    }
                    hers |= is_front && one.hand != hand;
                    one.fixed |= is_front;
                    was
                });
                if was.is_none() {
                    st.maos.push(Mao { turn, window: id.clone(), hand, did: Did::Nothing, asked: false, fixed: is_front });
                }
                if is_front || was != Some(hand) {
                    trace::emit("direct.hand_seen", json!({ "window": id, "hand": hand, "was": was, "front": is_front }));
                }
            }
        }
        match front {
            Some(id) if hers => return Err(parou(shared, &id, Did::Nothing).await),
            _ if is_told => return Ok(()),
            _ if tries == 0 => {
                daemon::refresh_windows(shared).await;
            }
            _ => {}
        }
    }
    // Before the first act there is nothing that they could have changed for it.
    let has_begun = shared.lock().await.maos.iter().any(|one| one.did != Did::Nothing);
    if has_begun { Err(nao_se_sabe()) } else { Ok(()) }
}

/// To call with the windows of a picture once it was taken. Another one may have come to the front since [`olha`], and what they do there counts from
/// this picture on. `false`: one came up since, and nobody counted there before the picture.
pub(crate) async fn viu(shared: &Arc<Mutex<SharedState>>, wm: &lume_wm::WmState) -> bool {
    let mut st = shared.lock().await;
    let turn = st.turns;
    let Some((_, asked)) = st.mao_vista.clone().filter(|(of, _)| *of == turn) else { return true };
    let fronts: Vec<String> = [daemon::in_front(wm), daemon::in_front(&st.wm_state)].into_iter().flatten().map(|window| window.id.clone()).collect();
    for id in fronts {
        if let Some(one) = of(&mut st, &id) {
            one.fixed = true;
        }
    }
    wm.windows.iter().chain(&st.wm_state.windows).all(|window| asked.contains(&window.id))
}

/// Whether the window is there no more. Then nobody presses anything in it, and that it does not say how often they did tells nothing.
async fn is_gone(shared: &Arc<Mutex<SharedState>>, id: &str) -> bool {
    daemon::refresh_windows(shared).await && !shared.lock().await.wm_state.windows.iter().any(|window| window.id == id)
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
    // It closed. The model hears so, and looks again.
    if refused.reason == Some(DiveReason::TargetGone) {
        return None;
    }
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
        (_, None) if is_gone(shared, id).await => None,
        (_, None) => Some(nao_se_sabe()),
    }
}

pub(crate) fn is_untold(why: &str) -> bool {
    why.contains(UNTOLD)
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

/// The same of each of `windows`. `None` where it is not known.
async fn now_in_all(shared: &Arc<Mutex<SharedState>>, windows: Vec<String>) -> Vec<(String, Option<u64>)> {
    let gate = { Arc::clone(&shared.lock().await.lease_gate) };
    let _turn = gate.lock().await;
    let Ok(mut lease) = daemon::take_lease(shared).await else { return Vec::new() };
    let mut all = Vec::with_capacity(windows.len());
    for id in windows {
        let hand = if lease.client().counts_hands() { lease.hand_in(&id).await.ok() } else { None };
        all.push((id, hand));
    }
    daemon::return_lease(shared, Some(lease)).await;
    all
}

/// To call right before the user is asked about something that sends in `id`: what they do there from now on makes their yes a yes to something else.
pub(crate) async fn pergunta(shared: &Arc<Mutex<SharedState>>, id: &str) -> Result<(), String> {
    let Some(hand) = now_in(shared, id).await? else { return Ok(()) };
    let mut st = shared.lock().await;
    let turn = st.turns;
    let begins = begins_at(&st, id);
    match of(&mut st, id) {
        // They were there since the text began, and before anything was asked.
        Some(one) if one.hand != hand && !one.asked => {}
        Some(one) => {
            (one.hand, one.asked, one.fixed) = (hand, true, true);
            return Ok(());
        }
        // It came up since the picture, and they were there already.
        None if hand != 0 && begins == Some(Ok(0)) => {}
        None => {
            st.maos.push(Mao { turn, window: id.into(), hand, did: Did::Nothing, asked: true, fixed: true });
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
        /// Then nobody presses anything: another window comes up, in front of the one that was there.
        comes_up: bool,
    }

    const fn when(what: &'static str, nth: usize) -> When {
        When { what, nth, after_a_text: false, untold: false, comes_up: false }
    }

    /// The window 2 is there as well, and which of them is in front.
    fn two(front: &str) -> lume_wm::WmState {
        let window = |id: &str| daemon::tests::window(id, "firefox", (0, 0, 800, 600), id == front);
        lume_wm::WmState { windows: vec![window("1"), window("2")], focused_window: Some(front.into()), ..lume_wm::WmState::default() }
    }

    /// The lume-comp at `behind`, where the user presses something in the window 1 then.
    fn with_a_hand(behind: &std::path::Path, When { what, nth, after_a_text, untold, comes_up }: When) -> (std::path::PathBuf, Went) {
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
                                    went.lock().unwrap().extend(ops.iter().map(|op| match (op["text"].as_str(), op["type"].as_str().unwrap()) {
                                        (Some(text), _) => format!("text {text}"),
                                        (None, kind) if op["pressed"] == false => format!("{kind} up"),
                                        (None, kind) => kind.into(),
                                    }));
                                }
                                if std::mem::take(&mut touches) {
                                    if untold {
                                        is_silent.store(true, Relaxed);
                                    } else if comes_up {
                                        daemon::tests::after_inputs(&behind, 0, two("2"));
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
        /// Where the pointer went.
        places: Vec<(f64, f64)>,
        /// The windows that something went to.
        to: Vec<String>,
    }

    fn places(seen: &std::sync::Mutex<Vec<serde_json::Value>>) -> Vec<(f64, f64)> {
        crate::direct::tests::sent(seen).iter().filter(|op| op["type"] == "pointer_move_abs").map(|op| (op["x"].as_f64().unwrap(), op["y"].as_f64().unwrap())).collect()
    }

    fn to(seen: &std::sync::Mutex<Vec<serde_json::Value>>) -> Vec<String> {
        seen.lock().unwrap().iter().filter(|req| req["op"] == "dive_input").map(|req| req["target_window_id"].as_str().unwrap().to_string()).collect()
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
        let (shared, seen, task) = direct::tests::turn_of(&name, "escreve para a Ana", mind).await;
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
        End { ok, summary, went, lines, trips, places: places(&seen), to: to(&seen) }
    }

    /// The same of a plain window, where nobody is asked.
    async fn request(name: &str, replies: &[&[&str]], at: When) -> End {
        request_by(lume_dive_core::config::Asks::Never, name, replies, at).await
    }

    async fn request_by(asks: lume_dive_core::config::Asks, name: &str, replies: &[&[&str]], at: When) -> End {
        let name = format!("mao-{name}-{COUNTS_HANDS}");
        let (cli, mind) = crate::direct::tests::writes(&name, replies, false);
        let (shared, seen, task) = crate::direct::tests::turn_of(&name, "escreve para a Ana", mind).await;
        let went = {
            let mut st = shared.lock().await;
            st.config.asks = asks;
            let (path, went) = with_a_hand(st.comp.socket_path(), at);
            st.comp = lume_wm::lume_comp::LumeCompBackend::with_socket(path);
            went
        };
        let (_, ok, summary) = crate::direto::tests::ends(&shared, task).await;
        let trips = std::fs::read_to_string(format!("{}.asked", cli.bin)).unwrap().lines().filter(|line| !line.is_empty()).count();
        let went = went.lock().unwrap().clone();
        End { ok, summary, went, lines: Vec::new(), trips, places: places(&seen), to: to(&seen) }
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
            // Whether the key went down is not asked: it is let go of always.
            let after: &[&str] = if name == "held" { &["key_sym up"] } else { &[] };
            if end.ok || end.summary != SAYS_BEFORE || end.went.first().is_none_or(|one| one != HAND) || end.after() != after || end.trips != 1 {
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

    /// The model may choose a window beside the one in front, and one may come to the front right before the picture. What they do there after the picture
    /// counts, and in one that came up since all that they did.
    #[tokio::test]
    async fn every_window_of_the_picture_has_its_count() {
        for (name, theirs, front, comes, says) in [
            ("nobody", None, false, false, None),
            ("there", Some("2"), false, false, Some(BEFORE)),
            ("in-front", Some("1"), false, false, None),
            ("came-up", None, false, true, None),
            ("came-up-there", Some("2"), false, true, Some(BEFORE)),
            ("passes", Some("2"), true, false, Some(BEFORE)),
        ] {
            let (sock, seen) = fake_comp(&format!("mao-every-{name}-{COUNTS_HANDS}"), "ok");
            let shared = acting(&sock);
            shared.lock().await.wm_state = two("1");
            daemon::as_task(&shared, async {
                now_in(&shared, "1").await.unwrap();
                if comes {
                    // Until right after the count there was one window.
                    shared.lock().await.wm_state.windows.truncate(1);
                }
                assert_eq!(olha(&shared).await, Ok(()), "{name}: before the picture");
                // The windows of the picture itself.
                assert_eq!(viu(&shared, &two(if front { "2" } else { "1" })).await, !comes, "{name}");
                if let Some(id) = theirs {
                    hand_in(&sock, id);
                }
                shared.lock().await.wm_state = two(if front { "2" } else { "1" });
                if front {
                    // It was in front in that one, so the next one forgives nothing.
                    assert_eq!(olha(&shared).await, Err(BEFORE.into()), "{name}: the next picture");
                }
                let passe = crate::porta::passes(&shared, &crate::porta::Vai::Brilho).await.unwrap();
                let click = vec![DiveInputOp::PointerClick { button: lume_wm::DiveMouseButton::Left, x: Some(300.0), y: Some(200.0), count: 1 }];
                let (went, _) = daemon::send_direct(&shared, click, "2", &passe, De::Ia).await;
                assert_eq!(went.as_ref().err().map(String::as_str), says, "{name}");
                // What lume-comp turned down is among it.
                assert_eq!(to(&seen), ["2"], "{name}");
            })
            .await;
        }
    }

    /// One that was there and did not tell its count gets nothing: to ask again when the act goes out would forgive what they did meanwhile.
    #[tokio::test]
    async fn a_window_that_did_not_tell_its_count_gets_nothing() {
        let (sock, seen) = fake_comp(&format!("mao-mute-{COUNTS_HANDS}"), "ok");
        let shared = acting(&sock);
        shared.lock().await.wm_state = two("1");
        // The first one is asked before, and then both in turn.
        let (path, _went) = with_a_hand(&sock, When { untold: true, ..when("dive_hand", 2) });
        shared.lock().await.comp = lume_wm::lume_comp::LumeCompBackend::with_socket(path);
        daemon::as_task(&shared, async {
            now_in(&shared, "1").await.unwrap();
            assert_eq!(olha(&shared).await, Ok(()));
            let passe = crate::porta::passes(&shared, &crate::porta::Vai::Brilho).await.unwrap();
            for de in [De::Ia, De::Cena] {
                let click = vec![DiveInputOp::PointerClick { button: lume_wm::DiveMouseButton::Left, x: Some(300.0), y: Some(200.0), count: 1 }];
                let (went, _) = daemon::send_direct(&shared, click, "2", &passe, de).await;
                assert_eq!(went, Err(UNTOLD.into()));
            }
            assert!(to(&seen).is_empty(), "{:?}", to(&seen));
        })
        .await;
    }

    /// The box for a file that an act of the Dive opens gets the text that comes next in the same reply, and nothing once they were there.
    #[tokio::test]
    async fn the_box_for_a_file_gets_its_text_unless_they_were_there() {
        for theirs in [false, true] {
            let (sock, seen) = fake_comp(&format!("mao-file-box-{theirs}-{COUNTS_HANDS}"), "ok");
            let shared = acting(&sock);
            daemon::as_task(&shared, async {
                now_in(&shared, "1").await.unwrap();
                assert_eq!(olha(&shared).await, Ok(()));
                {
                    let mut st = shared.lock().await;
                    st.pictured = Some(crate::direct::Pictured::of(st.turns, ["1".to_string()].into()));
                }
                crate::direct::send(&shared, vec![DiveInputOp::KeyCombo { keys: vec!["Control_L".into(), "o".into()] }], None).await.unwrap();
                // It is of the same program.
                shared.lock().await.wm_state = two("2");
                if theirs {
                    hand_in(&sock, "2");
                }
                let went = crate::direct::write(&shared, "abcd", None, false).await;
                let typed: String = crate::direct::tests::sent(&seen).iter().filter_map(crate::direct::tests::typed).collect();
                if theirs {
                    assert!(went.as_ref().is_err_and(|why| ends_with(why) == Some(SAYS_BEFORE)), "{went:?}");
                } else {
                    assert!(went.is_ok() && typed == "abcd" && to(&seen)[1..].iter().all(|to| to == "2"), "{went:?} {typed}");
                }
            })
            .await;
        }
    }

    /// Nor is the user asked about anything in a window that came up since the picture, once they were there.
    #[tokio::test]
    async fn no_question_comes_up_in_a_new_window_where_they_were() {
        for theirs in [false, true] {
            let (sock, _seen) = fake_comp(&format!("mao-asks-{theirs}-{COUNTS_HANDS}"), "ok");
            let shared = acting(&sock);
            daemon::as_task(&shared, async {
                now_in(&shared, "1").await.unwrap();
                assert_eq!(olha(&shared).await, Ok(()));
                shared.lock().await.wm_state = two("2");
                if theirs {
                    hand_in(&sock, "2");
                }
                assert_eq!(pergunta(&shared, "2").await, if theirs { Err(BEFORE.into()) } else { Ok(()) });
            })
            .await;
        }
    }

    /// The board that the Dive opened for a drawing came up after the picture. What they do there before the first stroke ends it.
    #[tokio::test]
    async fn a_drawing_does_not_begin_on_a_board_where_they_were() {
        for theirs in [false, true] {
            let (sock, _seen) = fake_comp(&format!("mao-board-{theirs}-{COUNTS_HANDS}"), "ok");
            let shared = acting(&sock);
            // It writes down what went out, and nobody presses anything by it.
            let (path, went) = with_a_hand(&sock, when("", 0));
            shared.lock().await.comp = lume_wm::lume_comp::LumeCompBackend::with_socket(path);
            daemon::as_task(&shared, async {
                now_in(&shared, "1").await.unwrap();
                assert_eq!(olha(&shared).await, Ok(()));
                shared.lock().await.wm_state = two("2");
                if theirs {
                    hand_in(&sock, "2");
                }
                let passe = crate::porta::passes(&shared, &crate::porta::Vai::Brilho).await.unwrap();
                let points = [(100.0, 100.0), (300.0, 200.0), (500.0, 100.0)];
                let (drew, _) = daemon::drag_direct(&shared, &points, None, "2", lume_wm::drag::Pace::SURE, &passe, De::Cena).await;
                let went = went.lock().unwrap().clone();
                assert_eq!((drew.is_err_and(|why| ends_with(&why) == Some(SAYS_BEFORE)), went.is_empty()), (theirs, theirs), "{went:?}");
            })
            .await;
        }
    }

    /// One that comes up between the count and the picture gets its count, and another picture is taken.
    #[tokio::test]
    async fn a_window_that_comes_up_before_the_picture_is_counted_in_too() {
        let end = request("late-window", &[&["click 100 50\n"], DONE_SO, DONE_SO], When { comes_up: true, ..when("dive_hand", 1) }).await;
        assert!(end.ok && end.has("pointer_click") == 1 && end.to.iter().all(|id| id == "2") && end.trips == 2, "{end:?}");
    }

    /// With a button down lume-comp would drop what is dragged right where it is. So a drag goes on to its place, and the request ends after it.
    #[tokio::test]
    async fn a_drag_goes_to_its_place_and_the_request_ends_there() {
        const DRAGS: &[&[&str]] = &[&["drag 100 50 200 150\n", "done \"Movi.\"\n"], DONE_SO, DONE_SO];
        let alone = request("drag-alone", DRAGS, when("dive_input", 0)).await;
        assert!(alone.ok && alone.places.last() == Some(&(400.0, 300.0)), "{alone:?}");
        let end = request("drag-mid", DRAGS, when("dive_input", 2)).await;
        assert!(!end.ok && end.places == alone.places && end.went.last().is_some_and(|last| last == "pointer_button up"), "{end:?}");
        assert!(end.summary == SAYS_DONE && end.trips == 1, "{end:?}");
    }

    /// What is held goes to no new place once their hand was there. It goes back to where it was taken, also from a place where a drop needs no yes.
    #[tokio::test]
    async fn what_is_held_goes_back_once_their_hand_was_there() {
        use crate::scene::tests::element;
        let mut wrong = Vec::new();
        for (name, y, nth, moves) in [("trash", 105, 6, 6), ("trash-on-the-way", 105, 4, 4), ("table", 155, 9, 9), ("table-on-the-way", 155, 5, 5)] {
            let item = |name, y| crate::scene::Element { role: "item", ..element(name, 100.0, y, false) };
            let mut there = crate::scene::Scene::empty(1, None, "");
            (there.window_id, there.elements) = ("1".into(), vec![item("Foto", 100.0), item("Lixeira", 200.0), item("Mesa", 300.0)]);
            crate::actions::tests::describe_screen(Some(there));
            let reply = format!("move 60 55\nhold mouse\nmove 60 {y}\nrelease mouse\n");
            let end = request_by(lume_dive_core::config::Asks::Always, &format!("held-{name}"), &[&[reply.as_str()], DONE_SO, DONE_SO], when("pointer_move_abs", nth)).await;
            crate::actions::tests::describe_screen(None);
            let after: Vec<&str> = end.after().iter().map(|one| one.as_str()).collect();
            let moved = end.went.iter().take_while(|one| *one != HAND).filter(|one| *one == "pointer_move_abs").count();
            if end.ok || after != ["pointer_move_abs", "pointer_button up"] || end.places.last() != Some(&(120.0, 110.0)) || moved < moves || end.summary != SAYS_DONE || end.trips != 1 {
                wrong.push(format!("{name}: {end:?}"));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// A box that closed by itself between two acts says nothing of their hand, though nobody can ask there any more how often they pressed something.
    #[tokio::test]
    async fn a_window_that_closed_ends_nothing() {
        let name = format!("mao-closed-{COUNTS_HANDS}");
        let gone = json!({ "ok": false, "error": "refused: the target window is gone", "reason": "target_gone", "ops_done": 0, "typed": 0 });
        daemon::tests::refuses(&name, "pointer_click", gone);
        let end = request("closed", &[&["click 100 50\n"], &["type \"abcdef\"\n"], DONE_SO, DONE_SO], When { untold: true, ..when("pointer_click", 0) }).await;
        assert!(end.ok && end.went.concat() == "text abtext cdtext ef" && end.trips == 3, "{end:?}");
        // Turned down for something else, and closed by the time that it is asked for their hand.
        for (name, closes) in [("closes", true), ("stays", false)] {
            grabs(name);
            let (sock, _seen) = fake_comp(&format!("mao-{name}-{COUNTS_HANDS}"), "ok");
            let shared = acting(&sock);
            shared.lock().await.wm_state = two("1");
            let (path, _went) = with_a_hand(&sock, When { untold: true, ..when("pointer_click", 1) });
            shared.lock().await.comp = lume_wm::lume_comp::LumeCompBackend::with_socket(path);
            daemon::as_task(&shared, async {
                now_in(&shared, "2").await.unwrap();
                assert_eq!(olha(&shared).await, Ok(()), "{name}");
                let mut left = two("1");
                left.windows.truncate(if closes { 1 } else { 2 });
                daemon::tests::after_inputs(&sock, 0, left);
                let passe = crate::porta::passes(&shared, &crate::porta::Vai::Brilho).await.unwrap();
                let click = vec![DiveInputOp::PointerClick { button: lume_wm::DiveMouseButton::Left, x: Some(300.0), y: Some(200.0), count: 1 }];
                let (went, _) = daemon::send_direct(&shared, click, "2", &passe, De::Ia).await;
                assert_eq!(went.is_err_and(|why| ends_with(&why).is_some()), !closes, "{name}");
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
