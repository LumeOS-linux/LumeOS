// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether a field holds what the Dive wrote in it, asked once more after the yes to the Enter that sends it. The user read the text in the
//! question, and a page may have lost a part of it since, or have another one there.
//!
//! Nothing is held back without a proof that something else is in the field: in doubt it goes as it went. Only letters and digits count, in their
//! order, for editors make signs of «:)», put accents, begin with a large letter, and have spaces and lists of their own.
//!
//! What the field says is compared here and nowhere kept: no record and no model gets any of it.
//!
//! Not seen: a sign or an emoji that is not there, and what came before or after the text.

use std::sync::Arc;
use std::time::{Duration, Instant};

use futures_util::future::join_all;
use lume_wm::DiveInputOp;
use serde_json::json;
use tokio::sync::Mutex;

use crate::daemon::SharedState;
use crate::porta::Vai;
use crate::scene::{ObjRef, Olhar, SceneClient};
use crate::trace;
use crate::trava::Antes;

/// How long the field may take to say what it holds, before the first letter and after the yes.
const BEFORE_IN: Duration = Duration::from_millis(40);
const SAYS_IN: Duration = Duration::from_millis(100);
/// A slow editor has the last letters a moment later.
const COMES_IN: Duration = Duration::from_millis(300);
/// Letters of a text that is found wherever it stands.
const SHORT: usize = 8;

/// For the model, and with it the task ends.
const OTHER_TEXT: &str = "não foi feito: the field does not hold the text that was written in it";
const NOT_SENT: &str = "Não enviei: o campo não tem o texto que escrevi. Confira na tela.";

/// For the model as well, after a yes.
const TEXT_CHANGED: &str = "não foi feito: what stands in the field changed while the user was asked, so the yes was for another text";
const TEXT_LOST: &str = "não foi feito: the field told what stands in it before the user was asked, and does not any more";
const SAYS_CHANGED: &str = "Parei: o texto do campo mudou enquanto eu esperava a sua resposta, e eu não fiz este envio. Confira na tela.";
const SAYS_LOST: &str = "Parei: deixei de conseguir ler o texto do campo enquanto esperava a sua resposta, e eu não fiz este envio. Confira na tela.";

/// The fields that may go out when the user is asked, and what each held once it was at rest. An editor makes signs, pictures and lines of its own
/// of what was written, so each is compared with itself, and not with what the Dive wrote.
pub(crate) struct Mostrado {
    fields: Vec<Mostrou>,
}

struct Mostrou {
    obj: ObjRef,
    says: String,
    /// See [`SceneClient::what_it_holds`].
    is_whole: bool,
}

impl Mostrado {
    /// What `field` held when the user was asked.
    pub(crate) fn says_of(&self, field: &ObjRef) -> Option<String> {
        self.fields.iter().find(|one| one.obj == *field).map(|one| one.says.clone())
    }
}

async fn holds(client: &SceneClient, field: &ObjRef, way: Option<bool>) -> Option<(String, bool)> {
    tokio::time::timeout(COMES_IN, client.what_it_holds(field, way)).await.ok().flatten()
}

/// To call when it is known that the user will be asked about something that may send in the window `id`, and before they are. Which fields go out
/// nobody tells, so all of them are read. Whether one of them could not be: then the question has to say so.
pub(crate) async fn mostra(shared: &Arc<Mutex<SharedState>>, id: &str) -> bool {
    const RESTS_FOR: Duration = Duration::from_millis(100);
    const RESTS_IN: Duration = Duration::from_millis(600);
    const MOST: usize = 60;
    struct Reads {
        obj: ObjRef,
        held: Option<(String, bool, Instant)>,
    }
    let before = Antes::le(shared).await;
    let is_in_front = before.janela() == Some(id);
    let now = before.olhar();
    let (client, wm, wrote_in, window, listed) = {
        let mut st = shared.lock().await;
        st.mostrado = None;
        // Of a private window not even the labels are read.
        let window = st.wm_state.windows.iter().find(|w| w.id == id && !crate::onde::is_private_window(w, &st.config)).cloned();
        let listed = st.visto.as_ref().and_then(crate::trava::Visto::cena).filter(|cena| cena.window_id == id && window.is_some());
        (st.scene_client.clone(), st.wm_state.clone(), st.escrito.as_ref().and_then(|one| one.field(st.turns)), window, listed)
    };
    let olhar = match &window {
        Some(_) if is_in_front => now.clone(),
        Some(window) => client.olha(window, &wm).await,
        None => None,
    };
    let found = match &olhar {
        Some(olhar) => client.fields_of(olhar).await,
        None => None,
    };
    let (mut fields, mut is_all) = match found {
        Some(found) => (found.all, found.is_all),
        // By the last picture then, which may lack some.
        None => (listed.iter().flat_map(|cena| &cena.elements).filter(|e| e.is_editable() && !e.is_password() && !crate::risk::is_secret(e.role, &e.name)).map(|e| e.obj.clone()).collect(), false),
    };
    // The one with the keyboard may be in no page. Where a button has it, it is the one that the Dive wrote in.
    let own = now.filter(|now| now.campo().is_some()).or(wrote_in);
    if let Some(own) = own.and_then(|olhar| olhar.readable()) {
        fields.retain(|field| *field != own);
        fields.insert(0, own);
    }
    is_all &= fields.len() <= MOST;
    fields.truncate(MOST);
    let began = Instant::now();
    let mut all: Vec<Reads> = fields.into_iter().map(|obj| Reads { obj, held: None }).collect();
    loop {
        let told = join_all(all.iter().map(|one| holds(&client, &one.obj, one.held.as_ref().map(|(_, way, _)| *way)))).await;
        for (one, told) in all.iter_mut().zip(told) {
            if let Some((says, way)) = told
                && one.held.as_ref().is_none_or(|(was, _, _)| signs(was) != signs(&says))
            {
                one.held = Some((says, way, Instant::now()));
            }
        }
        let rests = |one: &Reads| one.held.as_ref().map_or(began.elapsed() >= COMES_IN, |(_, _, since)| since.elapsed() >= RESTS_FOR);
        if began.elapsed() >= RESTS_IN || all.iter().all(rests) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    is_all &= all.iter().all(|one| one.held.is_some());
    let fields: Vec<Mostrou> = all.into_iter().filter_map(|one| one.held.map(|(says, is_whole, _)| Mostrou { obj: one.obj, says, is_whole })).collect();
    // How many, and nothing of what they are called or hold.
    trace::emit("direct.shown", json!({ "fields": fields.len(), "all": is_all, "ms": began.elapsed().as_millis() as u64 }));
    shared.lock().await.mostrado = Some(Mostrado { fields }).filter(|shown| !shown.fields.is_empty());
    !is_all && client.tells_of_fields().await
}

/// To call after the yes: those fields, whatever has the keyboard now, have to hold the same, or just what the Dive wrote, whose last letters may
/// have come late. The user may have typed there while they were asked, and sent it by their own hand. A field that changes by itself is not told
/// from one that they changed. One that never told goes as it went, and the question said so.
pub(crate) async fn mudou(shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
    let began = Instant::now();
    let (client, mut left, wrote) = {
        let st = shared.lock().await;
        let Some(shown) = &st.mostrado else { return Ok(()) };
        let wrote = st.escrito.as_ref().filter(|one| one.turn == st.turns).and_then(|one| Some((one.olhar.campo()?.0, one.before.clone()?, one.text.clone())));
        let left: Vec<(ObjRef, bool, Vec<char>)> = shown.fields.iter().map(|one| (one.obj.clone(), one.is_whole, at_its_end(&one.says))).collect();
        (st.scene_client.clone(), left, wrote)
    };
    loop {
        let told = join_all(left.iter().map(|(field, way, _)| holds(&client, field, Some(*way)))).await;
        let mut is_told = false;
        let mut told = told.into_iter();
        left.retain(|(field, _, was)| {
            let Some((now, _)) = told.next().flatten() else { return true };
            let is_same = at_its_end(&now) == *was || wrote.as_ref().is_some_and(|(at, before, text)| at == field && is_just(before, text, &now));
            is_told |= !is_same;
            !is_same
        });
        if left.is_empty() {
            return Ok(());
        }
        if began.elapsed() >= COMES_IN {
            trace::emit("direct.asked_text", json!({ "is": if is_told { "other" } else { "untold" } }));
            return Err(if is_told { TEXT_CHANGED } else { TEXT_LOST }.into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// [`signs`], with one space for whatever stands between two words, for the same text may be read with other breaks the next time. A picture has a sign
/// of its own.
fn at_its_end(text: &str) -> Vec<char> {
    signs(text).into_iter().collect::<String>().split_whitespace().collect::<Vec<_>>().join(" ").chars().collect()
}

/// What the Dive wrote in the field that has the keyboard, since it held `before`.
pub(crate) struct Escrito {
    turn: u64,
    olhar: Olhar,
    before: Option<String>,
    text: String,
    /// Another act may have changed it since, and then nobody knows what has to be there.
    is_known: bool,
    /// The field showed all of it when it came.
    was_there: bool,
}

impl Escrito {
    /// What the Dive wrote in this field in the turn `turn`, until now.
    pub(crate) fn so_far(&self, turn: u64) -> String {
        if self.turn == turn { self.text.clone() } else { String::new() }
    }

    /// The field, when it was written in in that turn.
    pub(crate) fn field(&self, turn: u64) -> Option<Olhar> {
        (self.turn == turn).then(|| self.olhar.clone())
    }

    /// Of `whole`, which broke off in the turn `turn` after `prior` was written: its field, what that may have held before it, and how many of its
    /// letters went out.
    pub(crate) fn what_broke(&self, turn: u64, whole: &str, prior: &str) -> Option<(Olhar, [String; 2], usize)> {
        if self.turn != turn {
            return None;
        }
        // It may have been another field that got the one before.
        let (prior, went) = self.text.strip_prefix(prior).filter(|went| whole.starts_with(went)).map_or(("", &self.text[..]), |went| (prior, went));
        let before = format!("{}{prior}", self.before.as_deref().unwrap_or_default());
        whole.starts_with(went).then(|| (self.olhar.clone(), [before, prior.into()], went.chars().count()))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tem {
    Igual,
    /// Shorter than it has to be.
    Parte,
    Outro,
    /// As before the text: this field shows nothing of what is written in it.
    Calado,
}

/// The first text in what the Dive had just opened. A page that is not ready loses its first letters, and what the model then writes behind the others
/// makes no whole of it. So no Enter goes to that field before the text stands there, whatever came in between and whoever was asked.
pub(crate) struct Primeiro {
    turn: u64,
    field: Olhar,
    /// What the field held before it. A hint may be told as if it were a text.
    before: Option<String>,
    text: String,
    /// Something else than the end that was missing was written behind a part of it: whatever stands there now is not what was meant.
    is_spoiled: bool,
    /// The last Enter that was asked about was for this field.
    is_its: bool,
}

impl Primeiro {
    /// Whether `next` is just what is missing of the text, behind a beginning of it that stands alone in the field or amid what was there before.
    fn is_ended_by(&self, next: &str, says: &str) -> bool {
        let (all, next, is, was) = (letters(&self.text), letters(next), letters(says), letters(self.before.as_deref().unwrap_or_default()));
        let Some(begins) = all.strip_suffix(&next[..]).filter(|begins| !begins.is_empty() && !next.is_empty()) else { return false };
        let is_put_in = || is.len() == was.len() + begins.len() && (0..=was.len()).any(|at| is[..at] == was[..at] && is[at..at + begins.len()] == *begins && is[at + begins.len()..] == was[at..]);
        is == begins || is_put_in()
    }
}

/// To call right before `text` goes out. `is_first`: into what this reply opened. `anew`: all that the field holds is selected.
pub(crate) async fn abre(shared: &Arc<Mutex<SharedState>>, text: &str, is_first: bool, anew: bool) {
    let has_one = |st: &SharedState| st.primeiro.as_ref().is_some_and(|one| one.turn == st.turns);
    if !is_first && !has_one(&*shared.lock().await) {
        return;
    }
    let Some(now) = Antes::le(shared).await.olhar().filter(|now| now.campo().is_some()) else { return };
    let began = Instant::now();
    let client = shared.lock().await.scene_client.clone();
    loop {
        let says = tokio::time::timeout(SAYS_IN, client.text_at(&now)).await.ok().flatten();
        let mut st = shared.lock().await;
        let turn = st.turns;
        let Some(one) = st.primeiro.as_mut().filter(|one| one.turn == turn && one.field.same_place(&now)) else {
            if is_first {
                st.primeiro = Some(Primeiro { turn, field: now, before: says, text: text.into(), is_spoiled: false, is_its: false });
            }
            return;
        };
        let is_as_before = says.as_ref().is_some_and(|says| letters(says).is_empty() || one.before.as_ref().is_some_and(|before| letters(before) == letters(says)));
        if anew || is_as_before {
            // What stood there is sent, or gone. Then this one is what has to be there.
            (one.text, one.is_spoiled) = (text.into(), false);
            return;
        }
        if letters(&one.text).is_empty() || says.as_ref().is_none_or(|says| stands_in(&one.text, says) || one.is_ended_by(text, says)) {
            return;
        }
        // The last letters may still be on their way.
        if began.elapsed() >= COMES_IN {
            one.is_spoiled = true;
            return;
        }
        drop(st);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// To call before an Enter goes out: the first text has to stand in its field, one letter after the other, wherever in it. `typing`: the text that is
/// under way, and how much of it went out. A field that does not tell what it holds proves nothing, and there it goes as it went.
///
/// Letters and digits alone count, and neither accents nor how large they are: an editor changes the rest.
pub(crate) async fn inteiro(shared: &Arc<Mutex<SharedState>>, typing: Option<(&str, usize)>) -> Result<(), String> {
    let began = Instant::now();
    let (client, field, text, is_spoiled) = {
        let st = shared.lock().await;
        let Some(one) = st.primeiro.as_ref().filter(|one| one.turn == st.turns) else { return Ok(()) };
        let text = match typing {
            Some((all, went)) if all == one.text => all.chars().take(went).collect(),
            _ => one.text.clone(),
        };
        (st.scene_client.clone(), one.field.clone(), text, one.is_spoiled)
    };
    let now = Antes::le(shared).await.olhar().filter(|now| field.same_place(now));
    if let Some(one) = &mut shared.lock().await.primeiro {
        one.is_its = now.is_some();
    }
    let Some(now) = now else { return Ok(()) };
    if is_spoiled {
        trace::emit("direct.first_text", json!({ "is": "spoiled" }));
        return Err(OTHER_TEXT.into());
    }
    let text = text.trim_end_matches('\n');
    // Where a line break sends, only what came after the last one is there.
    let last = text.rsplit_once('\n').map_or(text, |(_, last)| last);
    if letters(last).is_empty() {
        return Ok(());
    }
    loop {
        let Some(says) = tokio::time::timeout(SAYS_IN, client.text_at(&now)).await.ok().flatten() else { return Ok(()) };
        if stands_in(text, &says) || stands_in(last, &says) {
            return Ok(());
        }
        if began.elapsed() >= COMES_IN {
            trace::emit("direct.first_text", json!({ "is": "not_whole", "ms": began.elapsed().as_millis() as u64 }));
            return Err(OTHER_TEXT.into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Whether `says` has all of `text` in one place.
fn stands_in(text: &str, says: &str) -> bool {
    let is = letters(says);
    [text.to_string(), without_numbers(text)].iter().map(|text| letters(text)).any(|wants| !wants.is_empty() && is.windows(wants.len()).any(|part| part == wants))
}

/// To call right before the first letter of a text goes out.
pub(crate) async fn comeca(shared: &Arc<Mutex<SharedState>>) {
    let (client, olhar, turn) = {
        let mut st = shared.lock().await;
        let turn = st.turns;
        let there = st.visto.as_ref().filter(|visto| visto.turn() == turn).and_then(|visto| visto.olhar()).filter(|olhar| olhar.campo().is_some());
        let Some(olhar) = there else {
            st.escrito = None;
            return;
        };
        if st.escrito.as_ref().is_some_and(|one| one.turn == turn && one.olhar.same_field(&olhar)) {
            return;
        }
        (st.scene_client.clone(), olhar, turn)
    };
    let before = tokio::time::timeout(BEFORE_IN, client.text_at(&olhar)).await.ok().flatten();
    shared.lock().await.escrito = Some(Escrito { turn, olhar, before, text: String::new(), is_known: true, was_there: seen_at_once() });
}

/// These went out.
pub(crate) async fn foram(shared: &Arc<Mutex<SharedState>>, letters: &[char]) {
    if let Some(one) = &mut shared.lock().await.escrito {
        one.text.extend(letters);
    }
}

/// In a test that writes on keys: as if the field had shown it.
#[cfg(test)]
fn seen_at_once() -> bool {
    tests::SEEN.get()
}

#[cfg(not(test))]
const fn seen_at_once() -> bool {
    false
}

/// The part that went out was seen in the field.
pub(crate) fn esta_la(st: &mut SharedState) {
    let turn = st.turns;
    if let Some(one) = st.escrito.as_mut().filter(|one| one.turn == turn) {
        one.was_there = true;
    }
}

/// What the user reads at the end instead of what the model says.
pub(crate) const NOT_THERE_ANY_MORE: &str = "Escrevi o texto, mas o campo já não o tem inteiro: pode ter sido enviado, apagado ou mudado. Não o escrevi outra vez nem o enviei. Confira na tela.";

/// Whether the text that the Dive wrote last, and saw in its field, is not whole there any more. Nothing of the Dive that may have changed it came
/// after it. A field that tells nothing proves nothing.
pub(crate) async fn falta(shared: &Arc<Mutex<SharedState>>) -> bool {
    let began = Instant::now();
    let (client, field, text) = {
        let st = shared.lock().await;
        let Some(one) = st.escrito.as_ref().filter(|one| one.turn == st.turns && one.is_known && one.was_there && !letters(&one.text).is_empty()) else { return false };
        let Some(field) = one.olhar.readable() else { return false };
        (st.scene_client.clone(), field, one.text.clone())
    };
    loop {
        let Some((says, _)) = holds(&client, &field, None).await else { return false };
        if times_in_lines(&text, &says) > 0 {
            return false;
        }
        if began.elapsed() >= COMES_IN {
            trace::emit("direct.text_gone", json!({ "ms": began.elapsed().as_millis() as u64 }));
            return true;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Whether `why` of [`mudou`] says that a field holds something else now, and not that it does not tell.
pub(crate) fn is_another_text(why: &str) -> bool {
    why.contains(TEXT_CHANGED)
}

/// For the model, when what is to be sent is not whole in its field.
pub(crate) const NOT_WHOLE: &str = OTHER_TEXT;

/// Something else may have changed the field.
pub(crate) fn mexeu(st: &mut SharedState) {
    if let Some(one) = &mut st.escrito {
        one.is_known = false;
    }
}

/// Whether `ops` are the Enter that sends. With Shift it is a new line.
pub(crate) fn envia(ops: &[DiveInputOp]) -> bool {
    matches!(ops, [DiveInputOp::KeyCombo { keys }] if keys.last().is_some_and(|key| ["Return", "KP_Enter"].contains(&key.as_str())) && !has_shift(keys))
}

fn has_shift(keys: &[String]) -> bool {
    keys.iter().any(|key| key.to_lowercase().starts_with("shift"))
}

/// To call right before an act of the model goes out. After an Enter the field begins anew.
pub(crate) fn sai(st: &mut SharedState, vai: &Vai<'_>) {
    let is_a_line = |ops: &[DiveInputOp]| matches!(ops, [DiveInputOp::KeyCombo { keys }] if keys.last().is_some_and(|key| key == "Return") && has_shift(keys));
    match vai {
        Vai::Entrada { ops, .. } if envia(ops) => {
            st.escrito = None;
            st.primeiro = st.primeiro.take().filter(|one| !one.is_its);
        }
        Vai::Entrada { ops, .. } if is_a_line(ops) => {}
        Vai::Entrada { .. } | Vai::Arrasto { .. } => mexeu(st),
        _ => {}
    }
}

/// To call after the yes, right before the Enter goes out.
pub(crate) async fn confere(shared: &Arc<Mutex<SharedState>>) -> Result<(), String> {
    let began = Instant::now();
    let (client, field, before, text) = {
        let st = shared.lock().await;
        let Some(one) = st.escrito.as_ref().filter(|one| one.turn == st.turns && one.is_known) else { return Ok(()) };
        let (Some(before), false) = (&one.before, letters(&one.text).is_empty()) else { return Ok(()) };
        (st.scene_client.clone(), one.olhar.clone(), before.clone(), one.text.clone())
    };
    let Some(olhar) = Antes::le(shared).await.olhar().filter(|now| field.same_field(now)) else { return Ok(()) };
    let mut read = 0;
    let says = loop {
        read += 1;
        let Some(now) = tokio::time::timeout(SAYS_IN, client.text_at(&olhar)).await.ok().flatten() else { break None };
        let is = tem(&before, &text, &now);
        if matches!(is, Tem::Igual | Tem::Calado) || began.elapsed() >= COMES_IN {
            break Some(is);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let name = match says {
        Some(Tem::Igual) => "same",
        Some(Tem::Parte) => "part",
        Some(Tem::Outro) => "other",
        Some(Tem::Calado) => "silent",
        None => "untold",
    };
    trace::emit("direct.text", json!({ "is": name, "reads": read, "ms": began.elapsed().as_millis() as u64 }));
    if matches!(says, Some(Tem::Parte | Tem::Outro)) { Err(OTHER_TEXT.into()) } else { Ok(()) }
}

/// The field that the Dive wrote in, when it holds just what went out there beside what it held before: each letter and each sign once, in its
/// order. One that completes what is written, or says nothing, proves nothing. From then on it is known again what it holds.
pub(crate) async fn prova(shared: &Arc<Mutex<SharedState>>) -> Option<Olhar> {
    let began = Instant::now();
    let (client, field, before, text) = {
        let st = shared.lock().await;
        let one = st.escrito.as_ref().filter(|one| one.turn == st.turns)?;
        (st.scene_client.clone(), one.olhar.clone(), one.before.clone()?, one.text.clone())
    };
    loop {
        let now = tokio::time::timeout(SAYS_IN, client.text_at(&field)).await.ok().flatten()?;
        if is_just(&before, &text, &now) {
            break;
        }
        if began.elapsed() >= COMES_IN {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    shared.lock().await.escrito.as_mut()?.is_known = true;
    Some(field)
}

/// What `text` is made of, whatever kind of space an editor makes of one.
pub(crate) fn signs(text: &str) -> Vec<char> {
    text.chars().filter(|c| !matches!(c, '\u{200b}' | '\u{feff}')).map(|c| if c == '\u{a0}' { ' ' } else { c }).collect()
}

/// Whether `now` is `text` alone, or `before` with it in one place. An editor writes some spaces in another way, and ends with a line of its own.
fn is_just(before: &str, text: &str, now: &str) -> bool {
    let (was, wrote, is) = (signs(before.trim_end_matches('\n')), signs(text), signs(now.trim_end_matches('\n')));
    let is_put_in = || is.len() == was.len() + wrote.len() && (0..=was.len()).any(|at| is[..at] == was[..at] && is[at..at + wrote.len()] == wrote[..] && is[at + wrote.len()..] == was[at..]);
    !wrote.is_empty() && (is == wrote || is_put_in())
}

/// What the user reads when `why` ends the task.
pub(crate) fn acaba(why: &str) -> Option<&'static str> {
    [(OTHER_TEXT, NOT_SENT), (TEXT_CHANGED, SAYS_CHANGED), (TEXT_LOST, SAYS_LOST)].into_iter().find(|(known, _)| why.contains(known)).map(|(_, says)| says)
}

pub(crate) fn letters(text: &str) -> Vec<char> {
    crate::risk::plain(text).chars().filter(|c| c.is_alphanumeric()).collect()
}

/// `text` without the numbers that begin its lines: an editor makes a list of them.
fn without_numbers(text: &str) -> String {
    let line = |line: &str| {
        let rest = line.trim_start().trim_start_matches(|c: char| c.is_ascii_digit());
        let is_one = rest.len() < line.trim_start().len();
        rest.strip_prefix(['.', ')']).filter(|_| is_one).unwrap_or(line).to_string()
    };
    text.lines().map(line).collect::<Vec<_>>().join("\n")
}

/// A letter of a text or of a field, with what stands around it.
struct Letra {
    is: char,
    /// 0: right behind the one before. 1: something else is between them. 2: a line break is.
    apart: u8,
    /// The signs of a number that touch it.
    before: String,
    after: String,
}

fn letras(text: &str) -> Vec<Letra> {
    const OF_NUMBERS: [char; 12] = [',', '.', '-', '\u{2212}', '\u{2013}', '+', '/', '%', ':', '\u{b0}', '\u{ba}', '\u{aa}'];
    let mut all: Vec<Letra> = Vec::new();
    let (mut apart, mut before, mut touches) = (0, String::new(), false);
    for c in text.chars() {
        // Accents that come as signs of their own, and what hides inside a word.
        if matches!(c, '\u{300}'..='\u{36f}' | '\u{200b}'..='\u{200f}' | '\u{ad}' | '\u{2060}' | '\u{feff}' | '\u{fe0f}') {
            continue;
        }
        if OF_NUMBERS.contains(&c) {
            apart = apart.max(1);
            before.push(c);
            if let Some(last) = all.last_mut().filter(|_| touches) {
                last.after.push(c);
            }
            continue;
        }
        let folded = letters(c.encode_utf8(&mut [0; 4]));
        touches = !folded.is_empty();
        for is in folded {
            all.push(Letra { is, apart: std::mem::take(&mut apart), before: std::mem::take(&mut before), after: String::new() });
        }
        if !touches {
            apart = apart.max(if matches!(c, '\n' | '\r' | '\u{b}' | '\u{2028}' | '\u{2029}') { 2 } else { 1 });
            before.clear();
        }
    }
    all
}

/// How often all words of `text` stand in `says`, one behind the other and apart as in the text, with a break where a line begins. An editor makes a
/// paragraph or a point of a list of each line, and may leave an empty one out. The numbers that begin them may be its own by then. What touches a
/// digit has to be the same: a comma less makes another amount of it. No other sign counts.
pub(crate) fn times_in_lines(text: &str, says: &str) -> usize {
    let says = letras(says);
    let times = |text: &str| {
        let wants = letras(text);
        let is_one = |at: usize, is: &Letra, want: &Letra| {
            // What stands around the text is not of it.
            let (is_first, is_last) = (at == 0, at + 1 == wants.len());
            let touched = || (is_first && want.before.is_empty() || is.before == want.before) && (is_last && want.after.is_empty() || is.after == want.after);
            is.is == want.is && (is_first || is.apart >= want.apart) && (!is.is.is_numeric() || touched())
        };
        if wants.is_empty() { 0 } else { says.windows(wants.len()).filter(|part| part.iter().zip(&wants).enumerate().all(|(at, (is, want))| is_one(at, is, want))).count() }
    };
    times(text).max(times(&without_numbers(text)))
}

/// Whether a field that held `before` holds `text` as well `now`, whatever an editor made of it.
pub(crate) fn holds_it_too(before: &str, text: &str, now: &str) -> bool {
    is_just(before, text, now) || tem(before, text, now) == Tem::Igual
}

/// What `now` is to a field that held `before` and got `text`.
fn tem(before: &str, text: &str, now: &str) -> Tem {
    let (was, is) = (letters(before), letters(now));
    if was == is {
        return Tem::Calado;
    }
    let holds = |text: &str| {
        let wrote = letters(text);
        // Alone or in one place of what was there. A program may show more beside it, as what it would write next, and a short text is found in
        // any talk.
        let is_in = || is.windows(wrote.len()).any(|part| part == wrote);
        let fills = || is.len() == was.len() + wrote.len() && (0..=was.len()).any(|at| is[..at] == was[..at] && is[at..at + wrote.len()] == wrote[..] && is[at + wrote.len()..] == was[at..]);
        !wrote.is_empty() && if wrote.len() < SHORT { is.starts_with(&wrote) || fills() } else { is_in() }
    };
    let either = |text: &str| holds(text) || holds(&without_numbers(text));
    // Where a line break sends, only what came after the last one is there.
    let last = text.rsplit_once('\n').map_or("", |(_, last)| last);
    match () {
        () if either(text) || either(last) => Tem::Igual,
        () if is.len() < was.len() + letters(text).len() => Tem::Parte,
        () => Tem::Outro,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        pub(super) static SEEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// So many of the questions that the user presses something in the window behind.
        static TOUCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// The field and the button go away with the yes, and the model does something else and says that it sent it.
        static LEAVES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        static HAS_LEFT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// Only the model does so then.
        static STAYS_THERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// The first question gets a no too.
        static NEVER_YES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// With the yes the Dive has the controls no more, and gets none.
        static LOSES_THE_LEASE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// With the yes the rule of the pages is there, which lets no Enter out in such a field.
        static TAKES_NO_ENTER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[test]
    fn only_all_of_a_text_once_and_in_its_order_is_a_proof() {
        for (name, before, text, now, is) in [
            ("alone", "", "oi, tu", "oi, tu", true),
            ("a-hint", "Digite uma mensagem", "oi", "oi", true),
            ("behind", "Ana,", " chego", "Ana, chego", true),
            ("amid", "Ana, abraço", "chego ", "Ana, chego abraço", true),
            ("a-space-at-the-end", "", "oi ", "oi\u{a0}\n", true),
            ("a-letter-less", "", "chego", "cheg", false),
            ("a-sign-less", "", "oi, tu", "oi tu", false),
            ("a-letter-more", "", "chego", "chegoo", false),
            ("twice", "", "oi", "oioi", false),
            ("in-another-order", "", "chego", "cheog", false),
            ("completed", "", "rela", "relatório", false),
            ("lost-the-draft", "Ana, abraço", "oi", "Anaoi", false),
            ("nothing-yet", "Digite uma mensagem", "oi", "Digite uma mensagem", false),
            ("nothing-went-out", "Ana", "", "Ana", false),
        ] {
            assert_eq!(is_just(before, text, now), is, "{name}");
        }
    }

    #[test]
    fn a_text_is_the_same_by_its_letters_wherever_it_stands() {
        for (name, before, text, now, is) in [
            ("alone", "", "oi, tudo bem?", "oi, tudo bem?", Tem::Igual),
            ("spaces", "", "oi, tudo bem?", "Oi,\u{a0}tudo\n\nbem ?\u{200b}", Tem::Igual),
            ("a-sign-for-a-smile", "", "chego já :)", "chego ja \u{fffc}", Tem::Igual),
            ("a-hint", "Digite uma mensagem", "oi", "oi", Tem::Igual),
            ("a-draft-before", "Ana,", "chego às 18h", "Ana, chego às 18h", Tem::Igual),
            ("a-draft-after", "Abraço", "chego às 18h", "chego às 18h Abraço", Tem::Igual),
            ("a-draft-around", "Ana, abraço", "chego às 18h", "Ana, chego às 18h abraço", Tem::Igual),
            ("a-list", "", "1. pão\n2) leite", "pão\nleite", Tem::Igual),
            ("a-list-with-numbers", "", "1. pão\n2) leite", "1. pão\n2. leite", Tem::Igual),
            ("a-price", "", "são R$ 1.250,00 às 14:30", "São R$\u{a0}1.250,00 às 14:30", Tem::Igual),
            ("each-line-was-sent", "", "oi\ntudo bem?", "tudo bem?", Tem::Igual),
            ("shows-nothing", "Digite uma mensagem", "oi", "Digite uma mensagem", Tem::Calado),
            ("lost-its-end", "", "o pagamento sai na sexta", "o pagamento sai", Tem::Parte),
            ("lost-a-letter", "", "vou", "vo", Tem::Parte),
            ("lost-the-draft", "Ana, abraço", "oi", "Ana, abra", Tem::Parte),
            ("another", "", "sim, pode pagar", "não, espera um pouco aí", Tem::Outro),
            ("another-hand", "", "sim, pode pagar", "sim, não pode pagar", Tem::Outro),
            ("a-digit", "", "R$ 100", "R$ 900", Tem::Outro),
            ("what-it-would-write-next", "", "o relatório vai amanhã", "o relatório vai amanhã de manhã", Tem::Igual),
            ("short-with-more-behind", "", "ok", "ok, combinado", Tem::Igual),
            ("short-in-another", "", "ok", "tudo ok por aqui", Tem::Outro),
            ("two-lines-and-a-short-one", "", "o relatório vai amanhã\nok", "o relatório vai amanhã\nok", Tem::Igual),
            ("the-last-line-lost-its-end", "", "oi\no pagamento sai na sexta", "o pagamento sai", Tem::Parte),
        ] {
            assert_eq!(tem(before, text, now), is, "{name}");
        }
    }

    #[test]
    fn a_number_is_the_same_only_with_its_signs() {
        for (text, says, is) in [
            ("são R$ 1.250,00 às 14:30", "São R$\u{a0}1.250,00 às 14:30", true),
            ("são 1,5 kg", "são 15 kg", false),
            ("são 1,5 kg", "são 1.5 kg", false),
            ("são -5 graus", "são 5 graus", false),
            ("são 15% a mais", "são 15 a mais", false),
            ("em 26/12", "em 2612", false),
            ("em 26/12", "em 26-12", false),
            ("ligue (11) 99999-0000", "ligue (11) 99999-0000", true),
            ("ligue (11) 99999-0000", "ligue (11) 999990000", false),
            ("chego às 18.", "chego às 18. Abraço", true),
            ("chego às 18", "chego às 18.", true),
            ("são 5", "são 5,0", true),
            ("- 5 maçãs\n- 2 peras", "5 maçãs\n2 peras", true),
            ("1. 5 maçãs\n2. 2 peras", "5 maçãs\n2 peras", true),
            ("sim, pode :)", "Sim pode \u{fffc}", true),
        ] {
            assert_eq!(times_in_lines(text, says) > 0, is, "{text:?} in {says:?}");
        }
    }

    /// A text that was seen in its field, and what the field holds once the model says that all is done or wants it sent.
    #[tokio::test]
    async fn a_text_that_is_not_in_its_field_any_more_is_told() {
        const TEXT: &str = "o pagamento sai\nna sexta";
        let (sock, _seen) = crate::daemon::tests::fake_comp("escrito-falta", "ok");
        let shared = crate::daemon::tests::acting(&sock);
        for (name, was_there, is_known, says, gone) in [
            ("whole", true, true, Some("o pagamento sai\nna sexta"), false),
            ("more-around", true, true, Some("Ana, o pagamento sai\nna sexta. Abraço"), false),
            ("cut", true, true, Some("o pagamento sai"), true),
            ("sent-or-erased", true, true, Some(""), true),
            ("another-word", true, true, Some("o pagamento cai\nna sexta"), true),
            ("one-line-of-two", true, true, Some("o pagamento sai na sexta"), true),
            ("untold", true, true, None, false),
            ("never-seen", false, true, Some(""), false),
            ("another-act-since", true, false, Some(""), false),
        ] {
            {
                let mut st = shared.lock().await;
                let olhar = mostra("1", Some("https://chat.com/c/1"), Some(&crate::scene::tests::campo()), &[]);
                st.escrito = Some(Escrito { turn: st.turns, olhar, before: Some(String::new()), text: TEXT.into(), is_known, was_there });
            }
            SAYS.set(Some(Box::new(move || says.map(String::from))));
            assert_eq!(falta(&shared).await, gone, "{name}");
            SAYS.take();
        }
    }

    use crate::scene::tests::{FIELDS, LETTERS, OLHAR, OTHERS, SAYS, element, mostra};
    use crate::scene::{Campos, Element, Scene};
    use crate::{actions, confirm, direct, direto, porta, trava};

    /// How a task ends that writes, is asked about its Enter and gets a yes: `says` is what the field holds by what was typed so far and how
    /// long ago it was read first after the yes, and a box `opens` so long after that. The end, and how many Enters went out.
    async fn sends(name: &str, reply: &str, opens: Option<Duration>, says: impl Fn(&str, Option<Duration>) -> Option<String> + 'static) -> (String, usize) {
        const SITE: &str = "https://conversa.com/a";
        let name = format!("escrito-{name}");
        let (_cli, mind) = direct::tests::writes(&name, &[&[reply], &["done \"Enviei.\"\n"], &["done \"Enviei.\"\n"]], false);
        let (shared, seen, task) = direct::tests::turn_of(&name, "manda isso", mind).await;
        let mut cards = {
            let mut st = shared.lock().await;
            st.config.asks = lume_dive_core::config::Asks::Always;
            confirm::tests::cards(&st)
        };
        let lines = u64::from(name.ends_with("lines")) << crate::scene::STATE_MULTI_LINE;
        let field = move || Element { id: 1, role: "entry", states: 1 << crate::scene::STATE_EDITABLE | 1 << crate::scene::STATE_FOCUSED | lines, page: Some(1.0), ..element("Mensagem", 100.0, 100.0, false) };
        actions::tests::describe_app(move || {
            let mut cena = Scene::empty(1, None, "");
            (cena.window_id, cena.app_id, cena.elements) = ("1".into(), "firefox".into(), vec![field()]);
            cena
        });
        let (yes, read) = (std::rc::Rc::new(std::cell::Cell::new(false)), std::rc::Rc::new(std::cell::Cell::new(None::<Instant>)));
        let first = std::rc::Rc::clone(&read);
        let is_open = move || opens.zip(first.get()).is_some_and(|(after, read)| read.elapsed() >= after);
        OLHAR.set(Some(Box::new(move |id| Some(mostra(id, Some(SITE), Some(&field()), if is_open() { &["/caixa"] } else { &[] })))));
        crate::scene::tests::ADDRESS.set(Some(SITE));
        let (said, sent) = (std::rc::Rc::clone(&yes), Arc::clone(&seen));
        SAYS.set(Some(Box::new(move || {
            let typed: String = direct::tests::sent(&sent).iter().filter_map(direct::tests::typed).collect();
            if said.get() && read.get().is_none() {
                read.set(Some(Instant::now()));
            }
            says(&typed, read.get().map(|at| at.elapsed()))
        })));
        LETTERS.set(Some(Box::new(|| Some(0))));
        let answers = async {
            while let Ok(Some((_, answer))) = tokio::time::timeout(Duration::from_secs(8), cards.recv()).await {
                tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
                yes.set(true);
                answer.send(true).unwrap();
            }
        };
        let summary = tokio::select! {
            (_, _, summary) = direto::tests::ends(&shared, task) => summary,
            () = answers => panic!("{name}: it goes on for too long"),
        };
        (SAYS.take(), OLHAR.take(), LETTERS.take());
        crate::scene::tests::ADDRESS.set(None);
        actions::tests::describe_screen(None);
        let enters = direct::tests::sent(&seen).iter().filter(|op| op["type"] == "key_combo" && op["keys"][0] == "Return").count();
        (summary, enters)
    }

    #[tokio::test]
    async fn an_enter_sends_only_what_the_user_said_yes_to() {
        const TEXT: &str = "type \"o pagamento sai na sexta\"\npress enter\n";
        type Says = fn(&str, Option<Duration>) -> Option<String>;
        let cases: [(&str, &str, Says, usize); 10] = [
            ("same", TEXT, |typed, _| Some(typed.into()), 1),
            ("draft", TEXT, |typed, _| Some(format!("Ana, {typed}")), 1),
            ("untold", TEXT, |_, _| None, 1),
            ("silent", TEXT, |_, _| Some("Mensagem".into()), 1),
            ("late", TEXT, |typed, yes| Some(if yes.is_some_and(|yes| yes > Duration::from_millis(150)) { typed.into() } else { typed.chars().take(9).collect() }), 1),
            ("lost-its-end", TEXT, |typed, yes| Some(if yes.is_some() { typed.chars().take(12).collect() } else { typed.into() }), 0),
            ("another", TEXT, |typed, yes| Some(if yes.is_some() { "não paga ninguém ainda".into() } else { typed.into() }), 0),
            ("another-hand", TEXT, |typed, yes| Some(if yes.is_some() { typed.replace("sai", "não sai") } else { typed.into() }), 0),
            // It was so when the user was asked, and they saw a part of it.
            ("lost-at-once", TEXT, |typed, _| Some(typed.chars().take(12).collect()), 0),
            // A key of the model may have erased it all.
            ("a-key-since", "type \"o pagamento sai na sexta\"\npress backspace\npress enter\n", |typed, _| Some(typed.chars().take(4).collect()), 1),
        ];
        for (name, reply, says, enters) in cases {
            let (summary, sent) = sends(name, reply, None, says).await;
            assert_eq!(sent, enters, "{name}: {summary}");
            // Asked once more about what stands there now, they say yes again, and that is not what the Dive wrote.
            assert_eq!(summary == NOT_SENT, enters == 0, "{name}: {summary}");
        }
    }

    /// The field took its time, and a box came up meanwhile: the Enter would be for that one.
    /// How the Dive sends in [`asked_of`].
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum By {
        Enter,
        /// On "Enviar", or on a button that has no name.
        Click(&'static str),
        /// By the line break at the end of a text that is not written yet.
        Text,
        CtrlEnter,
    }

    /// What there is beside the field with the keyboard.
    #[derive(Clone, Copy)]
    struct Beside {
        /// What the last one of these fields holds. The others stay as they are.
        holds: Holds,
        fields: usize,
        /// Whether the window tells that there are no others.
        is_all: bool,
        /// Whether the Dive wrote in the field with the keyboard. If not, that is nowhere, and the text of the user is in the last field.
        wrote: bool,
    }

    /// What a field holds, by what the Dive typed so far and whether the user said yes already.
    type Holds = fn(&str, bool) -> Option<String>;

    /// A field that tells its text by its parts alone, or `is_plain`: the first question gets a yes, and the next ones a no. The questions, how often
    /// something went out that may send, the letters that were typed, and the end.
    async fn asked_of(name: &str, by: By, holds: Holds, is_plain: bool) -> (Vec<String>, usize, String, String) {
        asked_beside(name, by, holds, is_plain, None).await
    }

    async fn asked_beside(name: &str, by: By, holds: Holds, is_plain: bool, beside: Option<Beside>) -> (Vec<String>, usize, String, String) {
        const SITE: &str = "https://conversa.com/a";
        let name = format!("mudou-{name}");
        let first: &[&str] = match by {
            By::Enter => &["type \"abcdefghi\"\npress enter\n"],
            By::Click(_) => &["type \"abcdefghi\"\n"],
            By::Text => &["type \"abcdefghi\\n\"\n"],
            By::CtrlEnter => &["type \"abcdefghi\"\npress ctrl+enter\n"],
        };
        let done: &[&str] = &["done \"Enviei.\"\n"];
        let click: &[&str] = &["click 160 30\n"];
        let wrote = beside.is_none_or(|beside| beside.wrote);
        let replies: Vec<&[&str]> = if !wrote { vec![click, done, done, done] } else if let By::Click(_) = by { vec![first, click, done, done, done] } else { vec![first, done, done, done] };
        let scrolls: &[&str] = &["scroll 100 150 0 200\n"];
        let replies = if LEAVES.get() { replies.iter().flat_map(|reply| if *reply == done { vec![scrolls, done] } else { vec![*reply] }).collect() } else { replies };
        HAS_LEFT.set(false);
        let (_cli, mind) = direct::tests::writes(&name, &replies, false);
        let (shared, seen, task) = direct::tests::turn_of(&name, "escreve", mind).await;
        let mut cards = {
            let mut st = shared.lock().await;
            st.config.asks = lume_dive_core::config::Asks::Always;
            confirm::tests::cards(&st)
        };
        let field = || Element { id: 1, role: "entry", states: 1 << crate::scene::STATE_EDITABLE | 1 << crate::scene::STATE_FOCUSED, page: Some(1.0), ..element("Mensagem", 100.0, 100.0, false) };
        actions::tests::describe_app(move || {
            let mut cena = Scene::empty(1, None, "");
            let button = Element { id: 2, page: Some(1.0), ..element(if let By::Click(name) = by { name } else { "Enviar" }, 300.0, 50.0, false) };
            (cena.window_id, cena.app_id, cena.elements) = ("1".into(), "firefox".into(), if HAS_LEFT.get() { Vec::new() } else { vec![field(), button] });
            cena
        });
        OLHAR.set(Some(Box::new(move |id| Some(mostra(id, Some(SITE), Some(&field()).filter(|_| wrote && !HAS_LEFT.get()), &[])))));
        crate::scene::tests::ADDRESS.set(Some(SITE));
        let yes = std::rc::Rc::new(std::cell::Cell::new(false));
        let says = |seen: &Arc<std::sync::Mutex<Vec<serde_json::Value>>>| {
            let (said, sent) = (std::rc::Rc::clone(&yes), Arc::clone(seen));
            move || holds(&direct::tests::sent(&sent).iter().filter_map(direct::tests::typed).collect::<String>(), said.get())
        };
        SAYS.set(Some(Box::new(says(&seen))));
        if let Some(beside) = beside {
            let named = |at: usize| ObjRef::for_test(":1.1", &format!("/Corpo/{at}"));
            let mut all: Vec<ObjRef> = (0..beside.fields).map(named).collect();
            all.extend(wrote.then(|| field().obj));
            FIELDS.set(Some(Box::new(move || Some(Campos { all: all.clone(), is_all: beside.is_all }))));
            let said = std::rc::Rc::clone(&yes);
            OTHERS.set(Some(Box::new(move |obj| {
                let at = (0..beside.fields).find(|at| named(*at) == *obj)?;
                // The last one is far down, and the user wrote there.
                Some(if at + 1 == beside.fields { (beside.holds)("bom dia, Ana", said.get()) } else { Some(format!("campo {at}")) })
            })));
        }
        if !wrote {
            // With no letters close to it a button without a name is not known to send.
            LETTERS.set(Some(Box::new(|| Some(0))));
        }
        if is_plain {
            crate::scene::tests::FIELD.set(Some(Box::new(says(&seen))));
        }
        let mut lines = Vec::new();
        let touched = shared.lock().await.comp.socket_path().to_path_buf();
        let summary = {
            let mut ended = std::pin::pin!(direto::tests::ends(&shared, task));
            loop {
                tokio::select! {
                    (_, _, summary) = &mut ended => break summary,
                    Some((question, answer)) = cards.recv() => {
                        lines.push(question.line());
                        tokio::time::sleep(confirm::TOO_SOON + Duration::from_millis(20)).await;
                        yes.set(true);
                        HAS_LEFT.set(LEAVES.get() && !STAYS_THERE.get());
                        crate::como_texto::tests::IS_ON.set(TAKES_NO_ENTER.get());
                        if LOSES_THE_LEASE.get() {
                            crate::daemon::tests::refuses(&name, "dive_acquire", serde_json::json!({ "ok": false, "error": "refused: something new" }));
                            crate::daemon::drop_the_lease(&shared).await;
                        }
                        if TOUCHES.get() > 0 {
                            TOUCHES.set(TOUCHES.get() - 1);
                            crate::daemon::tests::hand_in(&touched, "1");
                        }
                        answer.send(lines.len() == 1 && !NEVER_YES.get()).unwrap();
                    }
                }
            }
        };
        crate::como_texto::tests::IS_ON.set(false);
        (SAYS.take(), OLHAR.take(), crate::scene::tests::FIELD.take());
        (FIELDS.take(), OTHERS.take(), LETTERS.take());
        crate::scene::tests::ADDRESS.set(None);
        actions::tests::describe_screen(None);
        let ops = direct::tests::sent(&seen);
        let acts = ops.iter().filter(|op| op["type"] == "pointer_click" || op["type"] == "key_combo").count();
        (lines, acts, ops.iter().filter_map(direct::tests::typed).collect(), summary)
    }

    /// The user types in the field while they are asked, or sends the text by their own hand and begins another: the yes was for what stood there.
    /// It is compared with itself, for an editor makes something else of what was written, and what only comes late is no change.
    #[tokio::test]
    async fn a_yes_is_for_the_text_that_stood_there_when_it_was_asked_for() {
        const CHANGES: [(&str, Holds); 8] = [
            ("begins", |typed, yes| Some(if yes { format!("nao{typed}") } else { typed.into() })),
            ("amid", |typed, yes| Some(if yes { typed.replace("def", "dnaoef") } else { typed.into() })),
            ("ends", |typed, yes| Some(if yes { format!("{typed}nao") } else { typed.into() })),
            // A picture has no letters, and stands beside the text.
            ("picture", |typed, yes| Some(if yes { format!("{typed} \u{fffc}") } else { typed.into() })),
            ("comma", |typed, yes| Some(if yes { typed.replace("def", "d,ef") } else { typed.into() })),
            ("sent", |typed, yes| Some(if yes { String::new() } else { typed.into() })),
            ("another", |typed, yes| Some(if yes { "bom dia, Bia".into() } else { typed.into() })),
            ("untold-now", |typed, yes| (!yes).then(|| typed.into())),
        ];
        const STAYS: [(&str, Holds); 6] = [
            ("same", |typed, _| Some(typed.into())),
            ("late", |typed, yes| Some(if yes { typed.into() } else { typed.chars().take(5).collect() })),
            ("a-line", |typed, yes| Some(if yes { format!("{typed}\n") } else { typed.into() })),
            ("otherwise", |typed, _| Some(format!("Ana, {}\u{a0}!", typed.to_uppercase()))),
            // The same text, read in other lines and with other spaces.
            ("read-otherwise", |typed, yes| Some(if yes { format!("Ana,\n{typed}\n\n tchau") } else { format!("Ana, {typed} tchau") })),
            ("never-told", |_, _| None),
        ];
        let mut wrong = Vec::new();
        for by in [By::Enter, By::Click("Enviar"), By::Click("")] {
            for (name, holds) in CHANGES {
                let (lines, acts, typed, summary) = asked_of(&format!("{by:?}-{name}").replace(['(', ')', '"'], "-"), by, holds, false).await;
                // They are asked once more about what stands there now, and say no to that. Where it does not tell any more there is nothing to ask about.
                let (asked, reads) = if name == "untold-now" { (1, SAYS_LOST) } else { (2, "você disse «não»") };
                if (lines.len(), acts, typed.as_str(), summary.contains(reads)) != (asked, 0, "abcdefghi", true) {
                    wrong.push(format!("{by:?} {name}: {lines:?}, {acts}, {typed:?}: {summary}"));
                }
            }
            for (name, holds) in STAYS {
                let (lines, acts, _, summary) = asked_of(&format!("{by:?}-{name}").replace(['(', ')', '"'], "-"), by, holds, false).await;
                // Where nobody can read it the question says so, and the end does not say what went out. So it is with a button without a name behind a text of the Dive.
                let is_unseen = name == "never-told";
                let says_so = lines.first().is_some_and(|line| line.starts_with("Não consigo ler o texto desta janela. Confira antes: "));
                if (lines.len(), acts, says_so) != (1, 1, is_unseen) || is_unseen && summary.contains("Enviei") {
                    wrong.push(format!("{by:?} {name}: {lines:?}, {acts}: {summary}"));
                }
                // They see what they send, also of a field that tells it by its parts alone.
                if name == "same" && by == By::Click("Enviar") && !lines.first().is_some_and(|line| line.contains("envio «Mensagem: abcdefghi»?")) {
                    wrong.push(format!("{by:?} {name} does not show it: {lines:?}"));
                }
            }
            // One that tells its text as a whole is asked about once more, for what stands there now.
            if by != By::Click("") {
                let (lines, acts, _, summary) = asked_of(&format!("{by:?}-plain").replace(['(', ')', '"'], "-"), by, CHANGES[2].1, true).await;
                if (lines.len(), acts) != (2, 0) {
                    wrong.push(format!("{by:?} plain: {lines:?}, {acts}: {summary}"));
                }
            }
        }
        // It would go out behind what the user wrote there.
        const BEFORE_IT: [(&str, Holds, bool); 2] = [("before-it", |_, yes| Some(if yes { "nao".into() } else { String::new() }), false), ("nothing-before", |typed, _| Some(typed.into()), true)];
        for (name, holds, goes) in BEFORE_IT {
            let (lines, _, typed, summary) = asked_of(name, By::Text, holds, false).await;
            if (lines.len(), typed.starts_with("abcdefghi"), summary.contains("você disse «não»")) != (if goes { 1 } else { 2 }, goes, !goes) {
                wrong.push(format!("{name}: {lines:?}, {typed:?}: {summary}"));
            }
        }
        assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// What they said yes to is gone by then. Nothing goes out, and whatever the model does and says next, they read that it was not sent.
    #[tokio::test]
    async fn what_was_to_be_sent_and_is_gone_ends_the_request() {
        const SAME: Holds = |typed, _| Some(typed.into());
        LEAVES.set(true);
        let mut wrong = Vec::new();
        for by in [By::Enter, By::CtrlEnter, By::Click("Enviar"), By::Click("")] {
            let (lines, acts, _, summary) = asked_of(&format!("{by:?}-gone").replace(['(', ')', '"'], "-"), by, SAME, false).await;
            if (lines.len(), acts) != (1, 0) || !summary.starts_with("Parei: a tela mudou enquanto eu esperava a sua resposta, e eu não ") {
                wrong.push(format!("{by:?}: {lines:?}, {acts}: {summary}"));
            }
        }
        // All is as it was, and only lume-comp turns the click down.
        LEAVES.set(true);
        STAYS_THERE.set(true);
        let name = format!("gone-{}", crate::daemon::tests::TURNS_DOWN_CLICKS);
        let (lines, _, _, summary) = asked_of(&name, By::Click("Enviar"), SAME, false).await;
        if lines.len() != 1 || !summary.starts_with("Parei: a tela mudou enquanto eu esperava a sua resposta, e eu não fiz este envio") {
            wrong.push(format!("turned down: {lines:?}: {summary}"));
        }
        // It went out, and then lume-comp turned it down: they would send it twice if they read that it was not sent.
        LEAVES.set(true);
        STAYS_THERE.set(true);
        let name = format!("gone-{}", crate::daemon::tests::TURNS_DOWN_LATE);
        let (lines, acts, _, summary) = asked_of(&name, By::Click("Enviar"), SAME, false).await;
        if (lines.len(), acts) != (1, 1) || !summary.contains("pode ter sido enviada") || summary.contains("não fiz este envio") || summary.contains("Enviei") {
            wrong.push(format!("turned down late: {lines:?}, {acts}: {summary}"));
        }
        LEAVES.set(false);
        STAYS_THERE.set(false);
        HAS_LEFT.set(false);
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// Whatever keeps it back after the yes ends the request, also what nobody knows yet: the model, which says that it sent it, is not asked again. What
    /// surely did not go out is told so, and of what went out in part, or may have, nobody reads that it was not sent. Without the controls of the screen every
    /// request ends by itself, and what the user reads there says neither.
    #[tokio::test]
    async fn after_a_yes_whatever_keeps_it_back_ends_the_request() {
        use lume_wm::DiveReason as R;
        const SAME: Holds = |typed, _| Some(typed.into());
        const NO_CONTROL: &str = "Parei: perdi o controle da tela. Talvez parte do pedido já tenha sido feita. Confira na tela antes de pedir de novo.";
        const ALL: [R; 17] = [
            R::TargetNotPinned, R::TargetGone, R::FocusElsewhere, R::PointerElsewhere, R::PointerGrabbed, R::WindowDragged, R::LeaseLost, R::SessionLocked, R::BatchRunning,
            R::KeyHeld, R::NotConfirmed, R::NoTextInput, R::FieldChanged, R::InputMethodInUse, R::UserInWindow, R::LinesInTerminal, R::Unknown,
        ];
        // One more reason has to come in there too.
        let _ = |reason: R| match reason {
            R::TargetNotPinned | R::TargetGone | R::FocusElsewhere | R::PointerElsewhere | R::PointerGrabbed | R::WindowDragged | R::LeaseLost | R::SessionLocked | R::BatchRunning
            | R::KeyHeld | R::NotConfirmed | R::NoTextInput | R::FieldChanged | R::InputMethodInUse | R::UserInWindow | R::LinesInTerminal | R::Unknown => (),
        };
        let refusal = |reason: serde_json::Value, done: Option<u64>| {
            let mut answer = serde_json::json!({ "ok": false, "error": "refused: something new" });
            if !reason.is_null() {
                answer["reason"] = reason;
            }
            if let Some(done) = done {
                (answer["ops_done"], answer["typed"]) = (done.into(), 0.into());
            }
            answer
        };
        let name_of = |reason: R| serde_json::to_value(reason).unwrap();
        let mut cases: Vec<(String, By, serde_json::Value, bool)> = Vec::new();
        for reason in ALL {
            for done in [0, 1] {
                cases.push((format!("{reason:?}-{done}"), By::Click("Enviar"), refusal(name_of(reason), Some(done)), done > 0));
            }
        }
        for (by, done) in [(By::Click("Enviar"), 0), (By::Click("Enviar"), 1), (By::Enter, 0), (By::Enter, 1), (By::Click(""), 0)] {
            cases.push((format!("of-tomorrow-{done}"), by, refusal("one_of_tomorrow".into(), Some(done)), done > 0));
            cases.push((format!("no-reason-{done}"), by, refusal(serde_json::Value::Null, Some(done)), done > 0));
        }
        // Nobody knows how far it came.
        cases.push(("uncounted".into(), By::Click("Enviar"), refusal(name_of(R::SessionLocked), None), true));
        (LEAVES.set(true), STAYS_THERE.set(true));
        let mut wrong = Vec::new();
        for (name, by, answer, is_out) in cases {
            let name = format!("kept-back-{by:?}-{name}").replace(['(', ')', '"'], "-");
            crate::daemon::tests::refuses(&format!("mudou-{name}"), if by == By::Enter { "Return" } else { "pointer_click" }, answer);
            let (lines, acts, _, summary) = asked_of(&name, by, SAME, false).await;
            let tells = if ["TargetNotPinned", "LeaseLost", "SessionLocked", "uncounted"].iter().any(|of| name.contains(of)) {
                summary == NO_CONTROL
            } else if is_out { summary.contains("pode ter sido enviada") && !summary.contains("não fiz") } else { summary.contains("não fiz") };
            if (lines.len(), acts) != (1, 1) || !summary.starts_with("Parei") || summary.contains("Enviei") || !tells {
                wrong.push(format!("{name}: {lines:?}, {acts}: {summary}"));
            }
        }
        // Before it goes out: no lease, and what the second look at it says.
        for (name, by, flag) in [("no-lease", By::Click("Enviar"), &LOSES_THE_LEASE), ("second-look", By::Enter, &TAKES_NO_ENTER)] {
            flag.set(true);
            let (lines, acts, _, summary) = asked_of(&format!("kept-back-{name}"), by, SAME, false).await;
            flag.set(false);
            let tells = if name == "no-lease" { summary == NO_CONTROL } else { summary.contains("não fiz este envio") };
            if (lines.len(), acts) != (1, 0) || !summary.starts_with("Parei") || summary.contains("Enviei") || !tells {
                wrong.push(format!("{name}: {lines:?}, {acts}: {summary}"));
            }
        }
        (LEAVES.set(false), STAYS_THERE.set(false));
        assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    /// A no to anything ends the request, also to a button that has no name: the model, which says that it sent it, is not asked again. What was done
    /// before is told as done.
    #[tokio::test]
    async fn a_no_ends_the_request_whatever_it_was_about() {
        const SAME: Holds = |typed, _| Some(typed.into());
        const NO: &str = "Você disse «não», e parei aqui.";
        const MORE: &str = " O que eu já tinha feito continua feito: confira na tela.";
        (LEAVES.set(true), STAYS_THERE.set(true), NEVER_YES.set(true));
        let mut wrong = Vec::new();
        for (name, by, wrote, reads) in [
            ("nameless", By::Click(""), false, NO.to_string()), ("erases", By::Click("Excluir"), false, NO.into()), ("pays", By::Click("Pagar"), false, NO.into()),
            ("erases-after-a-text", By::Click("Excluir"), true, format!("{NO}{MORE}")),
            ("sends", By::Click("Enviar"), true, "Parei: você disse «não», e eu não fiz este envio. Confira na tela se a mensagem foi enviada.".into()),
        ] {
            let beside = Beside { holds: SAME, fields: 1, is_all: true, wrote };
            let (lines, acts, _, summary) = asked_beside(&format!("a-no-{name}"), by, SAME, false, Some(beside)).await;
            if (lines.len(), acts) != (1, 0) || summary != reads {
                wrong.push(format!("{name}: {lines:?}, {acts}: {summary}"));
            }
        }
        (LEAVES.set(false), STAYS_THERE.set(false), NEVER_YES.set(false));
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// The text that goes to the client stands on the page, and in no field: the question says that it does not show it, also beside a field with another
    /// text in it.
    #[tokio::test]
    async fn a_question_about_a_text_that_only_the_page_shows_says_so() {
        const EMPTY: Holds = |_, _| Some(String::new());
        const SAME: Holds = |typed, _| Some(typed.into());
        for (name, wrote, holds, begins) in [("empty", false, EMPTY, "Não consigo ler o texto desta janela. Confira antes: "), ("another", true, SAME, "Clico em «Confirmar e enviar ao Movidesk» e envio «(há campos que o Dive não leu)")] {
            let beside = Beside { holds: EMPTY, fields: 1, is_all: true, wrote };
            let (lines, acts, _, summary) = asked_beside(&format!("only-shown-{name}"), By::Click("Confirmar e enviar ao Movidesk"), holds, false, Some(beside)).await;
            assert!(lines.len() == 1 && acts == 1 && lines[0].starts_with(begins) && lines[0].contains("«Confirmar e enviar ao Movidesk»"), "{name}: {lines:?}, {acts}: {summary}");
        }
    }

    /// What sends nothing goes back to the model when it is turned down, with a question or without one, and a yes is for one act: once it went out it
    /// says nothing of what comes after it.
    #[tokio::test]
    async fn only_what_the_yes_was_for_ends_the_request() {
        const SAME: Holds = |typed, _| Some(typed.into());
        (LEAVES.set(true), STAYS_THERE.set(true));
        let mut wrong = Vec::new();
        // No text of the Dive is close to the first button.
        let alone = Beside { holds: SAME, fields: 1, is_all: true, wrote: false };
        for (name, by, beside, what, asked, acts) in [
            ("a-common-button", By::Click("Agora não"), Some(alone), "pointer_click", 0, 1),
            ("what-erases", By::Click("Excluir"), None, "pointer_click", 1, 1),
            ("after-it-went", By::Click("Enviar"), None, "pointer_scroll", 1, 1),
        ] {
            let name = format!("goes-back-{name}");
            let answer = serde_json::json!({ "ok": false, "error": "refused: something new", "reason": "window_dragged", "ops_done": 0, "typed": 0 });
            crate::daemon::tests::refuses(&format!("mudou-{name}"), what, answer);
            let (lines, clicks, _, summary) = asked_beside(&name, by, SAME, false, beside).await;
            if (lines.len(), clicks) != (asked, acts) || summary.contains("não fiz este envio") || summary.contains("pode ter sido enviada") || summary.contains("algo me impediu") {
                wrong.push(format!("{name}: {lines:?}, {clicks}: {summary}"));
            }
        }
        (LEAVES.set(false), STAYS_THERE.set(false));
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    /// They press something in the window while they are asked, and all looks the same: the yes is for nothing any more, and they are asked once more.
    /// What they press with nobody watching, as the mouse that only moves, is no change.
    #[tokio::test]
    async fn a_yes_is_for_nothing_once_the_user_was_in_the_window() {
        const SAME: Holds = |typed, _| Some(typed.into());
        for by in [By::Enter, By::Click("Enviar"), By::Click("")] {
            for touches in [0, 1] {
                TOUCHES.set(touches);
                let name = format!("{by:?}-{}-{touches}", crate::daemon::tests::COUNTS_HANDS).replace(['(', ')', '"'], "-");
                let (lines, acts, _, summary) = asked_of(&name, by, SAME, false).await;
                assert_eq!((lines.len(), acts), (1 + touches, 1 - touches), "{by:?} {touches}: {summary}");
            }
        }
        TOUCHES.set(0);
    }

    /// The question comes only once the text stands in its field, and nobody says that all is done without it.
    #[tokio::test]
    async fn nothing_is_asked_or_done_about_a_text_that_is_not_all_there() {
        const CUT: Holds = |typed, _| Some(typed.chars().take(4).collect());
        SEEN.set(true);
        for by in [By::Enter, By::Click("Enviar")] {
            let (lines, acts, _, summary) = asked_of(&format!("{by:?}-not-there").replace(['(', ')', '"'], "-"), by, CUT, false).await;
            let ends = if by == By::Enter { NOT_SENT } else { NOT_THERE_ANY_MORE };
            assert_eq!((lines.len(), acts), (0, 0), "{by:?}: {summary}");
            assert!([NOT_SENT, ends].contains(&summary.as_str()), "{by:?}: {summary}");
        }
        let (summary, _) = sends("done-without-it", "type \"o pagamento sai na sexta\"\n", None, |typed, _| Some(typed.chars().take(4).collect())).await;
        assert_eq!(summary, NOT_THERE_ANY_MORE);
        let (summary, _) = sends("done-with-it", "type \"o pagamento sai na sexta\"\n", None, |typed, _| Some(typed.into())).await;
        assert_ne!(summary, NOT_THERE_ANY_MORE);
        SEEN.set(false);
    }

    /// Which fields go out nobody tells, so none of the page may be another one after the yes: also where the Dive wrote in another one or in none,
    /// where a button has the keyboard, and for one far down the page.
    #[tokio::test]
    async fn a_yes_is_for_all_the_fields_of_the_page() {
        const SAME: Holds = |typed, _| Some(typed.into());
        const BEGINS: Holds = |typed, yes| Some(if yes { format!("nao {typed}") } else { typed.into() });
        const LOST: Holds = |typed, yes| (!yes).then(|| typed.into());
        const NEVER: Holds = |_, _| None;
        const A_LINE: Holds = |typed, yes| Some(if yes { format!("{typed}\n") } else { typed.into() });
        const BY: [By; 4] = [By::Enter, By::CtrlEnter, By::Click("Enviar"), By::Click("")];
        let mut wrong = Vec::new();
        for (name, holds, fields, wrote, ends) in [
            ("other-field", BEGINS, 1, true, Some("você disse «não»")),
            ("far-down", BEGINS, 30, true, Some("você disse «não»")),
            ("lost", LOST, 1, true, Some(SAYS_LOST)),
            ("other-stays", SAME, 1, true, None),
            ("users-own", BEGINS, 1, false, Some("você disse «não»")),
            ("users-own-lost", LOST, 1, false, Some(SAYS_LOST)),
            ("users-own-stays", SAME, 1, false, None),
            // The editor put it there, and not the user.
            ("users-own-a-line", A_LINE, 1, false, None),
        ] {
            for by in BY.into_iter().filter(|by| wrote || matches!(by, By::Click(_))) {
                let beside = Beside { holds, fields, is_all: true, wrote };
                let (lines, acts, _, summary) = asked_beside(&format!("{by:?}-{name}").replace(['(', ')', '"'], "-"), by, SAME, false, Some(beside)).await;
                // A no to a button that has no name goes back to the model.
                let is_known = !(name == "users-own" && by == By::Click(""));
                let is_so = ends.map_or(acts == 1, |says| acts == 0 && if is_known { summary.contains(says) } else { !summary.contains("Enviei") });
                let asked = if ends.is_some_and(|says| says != SAYS_LOST) { 2 } else { 1 };
                if lines.len() != asked || !is_so {
                    wrong.push(format!("{by:?} {name}: {lines:?}, {acts}: {summary}"));
                }
            }
        }
        // What could not be read before the question is told there, beside the text that was, and it goes.
        for (name, holds, fields, is_all) in [("untold", NEVER, 1, true), ("not-all", SAME, 1, false), ("too-many", SAME, 70, true)] {
            for by in BY {
                let beside = Beside { holds, fields, is_all, wrote: true };
                let (lines, acts, _, summary) = asked_beside(&format!("{by:?}-{name}").replace(['(', ')', '"'], "-"), by, SAME, false, Some(beside)).await;
                let says_so = lines.first().is_some_and(|line| line.contains("nvio «(há campos que o Dive não leu) ") && line.contains("abcdefghi»"));
                if (lines.len(), acts, says_so) != (1, 1, true) {
                    wrong.push(format!("{by:?} {name}: {lines:?}, {acts}: {summary}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{} are wrong:\n{}", wrong.len(), wrong.join("\n"));
    }

    #[tokio::test]
    async fn what_comes_up_while_the_field_is_read_gets_no_enter() {
        const TEXT: &str = "type \"o pagamento sai na sexta\"\npress enter\n";
        let says = |typed: &str, yes: Option<Duration>| Some(if yes.is_some_and(|yes| yes > Duration::from_millis(150)) { typed.into() } else { typed.chars().take(9).collect::<String>() });
        for (name, opens, enters) in [("slow", None, 1), ("slow-and-a-box", Some(Duration::from_millis(80)), 0)] {
            let (summary, sent) = sends(name, TEXT, opens, says).await;
            assert_eq!(sent, enters, "{name}: {summary}");
        }
    }

    /// The yes comes before the text where the text ends with its own Enter.
    #[tokio::test]
    async fn the_enter_at_the_end_of_a_text_is_held_back_too() {
        const TEXT: &str = "type \"o pagamento sai na sexta\\n\"\n";
        assert_eq!(sends("own-same", TEXT, None, |typed, _| Some(typed.into())).await.1, 1);
        assert_eq!(sends("own-lost", TEXT, None, |typed, _| Some(typed.chars().take(12).collect())).await, (NOT_SENT.into(), 0));
        // In a talk each line is sent by itself.
        const LINES: &str = "type \"primeiro isto aqui\\ndepois aquilo ali\\n\"\n";
        assert_eq!(sends("own-lines", LINES, None, |typed, _| Some(typed.replace("primeiro isto aqui", ""))).await.1, 2);
    }

    #[test]
    fn a_key_or_a_click_since_ends_the_comparison_and_an_enter_begins_anew() {
        let combo = |keys: &[&str]| vec![DiveInputOp::KeyCombo { keys: keys.iter().map(|key| key.to_string()).collect() }];
        let click = vec![DiveInputOp::PointerClick { x: Some(1.0), y: Some(1.0), button: lume_wm::DiveMouseButton::Left, count: 1 }];
        for (ops, is) in [(combo(&["Return"]), None), (combo(&["ctrl", "Return"]), None), (combo(&["shift", "Return"]), Some(true)), (combo(&["ctrl", "a"]), Some(false)), (combo(&["BackSpace"]), Some(false)), (click, Some(false))] {
            let mut st = SharedState::new(lume_dive_core::config::DiveConfig::default(), tokio::sync::broadcast::channel(1).0);
            st.escrito = Some(Escrito { turn: 0, olhar: mostra("1", None, None, &[]), before: Some(String::new()), text: "oi".into(), is_known: true, was_there: false });
            trava::sai(&mut st, &Vai::Entrada { ops: &ops, presas: &porta::Presas::default(), janela: "1" }, porta::De::Ia);
            assert_eq!(st.escrito.map(|one| one.is_known), is, "{ops:?}");
        }
    }
}
