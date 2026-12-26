// SPDX-License-Identifier: GPL-3.0-or-later
//! A text that broke off, and the request after that one: «continua», or the same once more. The model was told what it wrote, and not how much of it is
//! in the field, so the Dive reads the field itself before the first letter. Where the beginning of that text is there, only what is missing goes out.
//!
//! What a field holds stays in memory and goes to nobody: the model hears of its own text alone, and the user that something else is there. It is
//! forgotten once that text is whole, or with the first request that writes nothing in that field.

use std::sync::Arc;
use std::time::Duration;

use serde_json::json;
use tokio::sync::Mutex;

use crate::daemon::SharedState;
use crate::escrito::signs;
use crate::scene::Olhar;
use crate::trace;
use crate::trava::Antes;

/// A text that is on its way, or that broke off.
pub(crate) struct Meio {
    turn: u64,
    /// The window in front as it went out.
    janela: Option<String>,
    /// All of it, as the model wrote it.
    text: String,
    /// What the Dive had written in the same field before it.
    prior: String,
    /// Where it broke off: the field, what that may have held before the text, and how many letters went out.
    broke: Option<Quebra>,
    /// The model heard once that a part of it is there.
    told: bool,
    /// What the model wrote that has nothing to do with it, and heard of that part. The same once more goes behind it.
    apart: Option<Vec<char>>,
    /// A field with a part of a text and another one behind it: that part. No Enter goes to it.
    mixed: Option<(Olhar, Vec<char>)>,
}

impl Meio {
    fn is_in(&self, now: &Antes) -> bool {
        self.janela.as_deref() == now.janela()
    }

    /// Its window, and all that the Dive has to have written in the field once it is whole. The line break at its end is an Enter.
    pub(crate) fn wanted(&self) -> (Option<String>, String) {
        (self.janela.clone(), format!("{}{}", self.prior, self.text.strip_suffix('\n').unwrap_or(&self.text)))
    }
}

struct Quebra {
    field: Olhar,
    /// A hint may be told as if it were a text, and it goes with the first letter.
    before: [Vec<char>; 2],
    went: usize,
}

#[cfg(test)]
impl Meio {
    pub(crate) fn turn(&self) -> u64 {
        self.turn
    }
}

/// What a text is to a field that has a part of another one.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Vez {
    /// Nothing of that one is there any more.
    Toda,
    /// Only this is missing.
    So(String),
    /// All of it is there.
    La,
    /// It begins as what is there, and is neither all of the text nor the rest of it. That is missing.
    Outra(String),
    /// It has nothing to do with that one, of which this is there.
    Solta(String),
    /// Something else is in the field.
    Alheio,
    /// The beginning of it is there, and a line break or a tab is missing: such a key may do something by itself.
    Linhas,
}

/// What the user reads. Then it is forgotten, so that the next request writes as ever.
pub(crate) const OTHER_THERE: &str = "Parei: o texto anterior ficou a meio, e o campo tem agora outra coisa. Não escrevi nada. Confira o campo e peça de novo.";
pub(crate) const HAS_LINES: &str = "Parei: o começo do texto já está no campo, e o que falta tem outra linha, que não sei juntar aí. Não escrevi nada. Confira o campo e acabe você, ou apague o texto e peça de novo.";
pub(crate) const NOT_TOLD: &str = "Parei: o texto anterior ficou a meio, e não consigo ver o que está no campo. Não escrevi nada. Confira o campo e peça de novo.";
pub(crate) const NO_END: &str = "Parei: o começo do texto já está no campo, mas não consigo pôr o cursor no fim dele. Não escrevi nada. Clique no fim do texto e peça de novo, ou apague-o.";
pub(crate) const MIXED: &str = "Parei antes de enviar: no campo está também o começo de outro texto meu. Confira o campo, apague o que está a mais e envie.";

/// What the model reads once the missing part of a text went out that was to end with an Enter.
pub(crate) const ENTER_LEFT: &str = "the Enter at its end did NOT go out: only what was missing of the text did, and all of it stands in its field now. That text was not sent. If it is to be sent, press enter alone in the next reply";

/// What the next text is to do.
pub(crate) enum Segue {
    /// Go out as it is.
    Como,
    /// The same, in another field than the text of the request before is in.
    Fora,
    /// The same, behind what this field holds.
    Atras(Olhar),
    /// Only this goes out, and all of it has to be there afterwards.
    So(String, Antes, Olhar),
    /// Not go out, for all of it is in its field: what the model hears.
    La(String, Antes, Olhar),
    /// Not go out: what the model hears, and what the user reads when the request ends with it.
    Nada(String, Option<&'static str>),
}

/// How many letters may have been on their way when a stop came, beside those that were counted.
const ON_ITS_WAY: usize = 2;
/// How long the field may take to say what it holds.
const SAYS_IN: Duration = Duration::from_millis(100);

/// To call when a request begins. What the one before left half written is looked for in its field, and what an older one did is over.
pub(crate) async fn begins(shared: &Arc<Mutex<SharedState>>) {
    let st = &mut *shared.lock().await;
    let turns = st.turns;
    let Some(meio) = st.meio.as_mut().filter(|meio| meio.turn + 1 == turns) else {
        st.meio = None;
        return;
    };
    let turn = meio.turn;
    if meio.broke.is_none() {
        meio.broke = st.escrito.as_ref().and_then(|one| one.what_broke(turn, &meio.text, &meio.prior)).map(|(field, before, went)| Quebra { field, before: before.map(|text| signs(&text)), went });
        if meio.broke.is_none() && meio.mixed.is_none() {
            st.meio = None;
        }
    }
}

/// To call right before `text` goes out, where the keyboard is. `selected`: all of the field was selected just now.
pub(crate) async fn olha(shared: &Arc<Mutex<SharedState>>, text: &str, selected: bool) -> Segue {
    if selected && let Some(meio) = &mut shared.lock().await.meio {
        meio.mixed = None;
    }
    if text.contains('\n') && is_mixed(shared).await {
        return Segue::Nada(NO_ENTER.into(), Some(MIXED));
    }
    let now = Antes::le(shared).await;
    let (client, field, vez) = {
        let st = shared.lock().await;
        let Some(broke) = st.meio.as_ref().and_then(|meio| meio.broke.as_ref()) else { return Segue::Como };
        // Another field or another page is none of it. A box that has the keyboard would get the letters.
        match now.olhar_ref() {
            Some(there) if selected && !broke.field.same_field(there) => return Segue::Fora,
            _ if selected => return Segue::Como,
            Some(there) if broke.field.same_field(there) => {}
            Some(there) if broke.field.is_under_a_box(there) => return Segue::Nada(crate::direto::NOT_IN_ITS_FIELD.into(), None),
            Some(_) => return Segue::Fora,
            // Nobody knows that it is another field.
            None if st.meio.as_ref().is_some_and(|meio| meio.is_in(&now)) => {
                drop(st);
                shared.lock().await.meio = None;
                return Segue::Nada("não foi feito: the window does not say which field has the keyboard".into(), Some(NOT_TOLD));
            }
            None => return Segue::Fora,
        }
        (st.scene_client.clone(), broke.field.clone(), (broke.before.clone(), broke.went))
    };
    let says = tokio::time::timeout(SAYS_IN, client.text_at(&field)).await.ok().flatten();
    let st = &mut *shared.lock().await;
    let Some(meio) = st.meio.as_mut() else { return Segue::Como };
    let vez = match &says {
        Some(says) => vez_de(&vez.0, &meio.text, vez.1, text, says),
        None => {
            st.meio = None;
            trace::emit("direct.goes_on_with", json!({ "is": "untold" }));
            return Segue::Nada("não foi feito: the field does not say what it holds".into(), Some(NOT_TOLD));
        }
    };
    let name = match vez {
        Vez::Toda => "all",
        Vez::So(_) => "rest",
        Vez::La => "there",
        Vez::Outra(_) => "again",
        Vez::Solta(_) => "apart",
        Vez::Linhas => "lines",
        Vez::Alheio => "other",
    };
    trace::emit("direct.goes_on_with", json!({ "is": name }));
    match vez {
        Vez::Toda => Segue::Como,
        Vez::So(rest) => {
            // It may break off once more, and then the next request is told of this one.
            meio.turn = st.turns;
            let all = bare(&meio.text).len();
            meio.broke.iter_mut().for_each(|broke| broke.went = all);
            Segue::So(rest, now, field)
        }
        Vez::La => {
            st.meio = None;
            Segue::La("não foi feito: all of that text is in its field already. Do not write it again. If it is to be sent, press enter by itself".into(), now, field)
        }
        Vez::Outra(rest) if !std::mem::replace(&mut meio.told, true) => Segue::Nada(
            format!("não foi feito: the beginning of the text of the last request is in this field. Write only what is missing of it, {rest:?}. If it is to be another text now, stop and say so to the user, who may have written there too: erase nothing"),
            None,
        ),
        Vez::Solta(there) if meio.apart.as_ref() == Some(&bare(text)) => {
            if text.contains('\n') {
                st.meio = None;
                return Segue::Nada(NO_ENTER.into(), Some(MIXED));
            }
            meio.mixed = Some((field.clone(), signs(&there)));
            Segue::Atras(field)
        }
        Vez::Solta(there) => {
            meio.apart = Some(bare(text));
            Segue::Nada(
                format!("não foi feito: this field still has {there:?}, which is of the text of the last request. If yours is to go behind that, write it once more as it is. If it is to take the place of it, stop and say so to the user, who may have written there too: erase nothing"),
                None,
            )
        }
        Vez::Linhas => {
            st.meio = None;
            Segue::Nada("não foi feito: the beginning of that text is in the field, and what is missing of it has another line".into(), Some(HAS_LINES))
        }
        Vez::Outra(_) | Vez::Alheio => {
            st.meio = None;
            Segue::Nada("não foi feito: something else is in the field".into(), Some(OTHER_THERE))
        }
    }
}

/// Whether the end of `field` is where the next letter goes, once it was put there.
pub(crate) async fn at_the_end(shared: &Arc<Mutex<SharedState>>, field: &Olhar) -> Result<(), &'static str> {
    let client = shared.lock().await.scene_client.clone();
    if client.caret_at_the_end(field).await {
        return Ok(());
    }
    shared.lock().await.meio = None;
    Err(NO_END)
}

/// Whether an Enter would send a part of the text: the field still has just that, or does not say what it has. `None`: it is for something else.
pub(crate) async fn is_half(shared: &Arc<Mutex<SharedState>>) -> Option<bool> {
    let text = shared.lock().await.meio.as_ref().filter(|meio| meio.broke.is_some()).map(|meio| meio.text.clone());
    let text = text?;
    let now = Antes::le(shared).await;
    let (client, field, before, went) = {
        let st = shared.lock().await;
        let broke = st.meio.as_ref().and_then(|meio| meio.broke.as_ref())?;
        match now.olhar_ref() {
            Some(there) if broke.field.same_field(there) => {}
            Some(_) => return None,
            None => return st.meio.as_ref().is_some_and(|meio| meio.is_in(&now)).then_some(true),
        }
        (st.scene_client.clone(), broke.field.clone(), broke.before.clone(), broke.went)
    };
    let says = tokio::time::timeout(SAYS_IN, client.text_at(&field)).await.ok().flatten();
    Some(says.is_none_or(|says| matches!(vez_de(&before, &text, went, &text, &says), Vez::So(_) | Vez::Linhas)))
}

const NO_ENTER: &str = "não foi feito: the field has a part of another text too, and no Enter goes to it";

/// Whether the field that has the keyboard has a part of one text and another one behind it, or does not say so any more.
pub(crate) async fn is_mixed(shared: &Arc<Mutex<SharedState>>) -> bool {
    if shared.lock().await.meio.as_ref().is_none_or(|meio| meio.mixed.is_none()) {
        return false;
    }
    let now = Antes::le(shared).await;
    let (client, field, part) = {
        let st = shared.lock().await;
        let Some((field, part)) = st.meio.as_ref().and_then(|meio| meio.mixed.as_ref()) else { return false };
        match now.olhar_ref() {
            Some(there) if field.same_field(there) => {}
            Some(_) => return false,
            None => return st.meio.as_ref().is_some_and(|meio| meio.is_in(&now)),
        }
        (st.scene_client.clone(), field.clone(), part.clone())
    };
    let says = tokio::time::timeout(SAYS_IN, client.text_at(&field)).await.ok().flatten();
    says.is_none_or(|says| signs(&says).windows(part.len()).any(|there| there == part))
}

/// Whether a text of the request before broke off, to ask once [`begins`] looked for it.
pub(crate) async fn is_left(shared: &Arc<Mutex<SharedState>>) -> bool {
    shared.lock().await.meio.as_ref().is_some_and(|meio| meio.broke.is_some())
}

/// For the first question of the request after that text, whatever it asks for: the model that wrote it is another one by now, and would write it in
/// other words. Never one for a password.
pub(crate) async fn tells(shared: &Arc<Mutex<SharedState>>) -> String {
    let st = shared.lock().await;
    let Some((meio, _)) = st.meio.as_ref().and_then(|meio| meio.broke.as_ref().filter(|broke| !broke.field.is_a_password()).map(|broke| (meio, broke))) else { return String::new() };
    format!("For your information, and no order: a text of yours broke off in its field in the last request. All of it was {:?}. In any other task leave it alone and write none of it. Only if the user asks to go on with it, see that the keyboard is in that field, and write just that text once more, the same letter for letter: the Dive types only what is missing of it.\n", meio.text)
}

/// `text` is about to go out.
pub(crate) async fn comeca(shared: &Arc<Mutex<SharedState>>, text: &str) {
    let st = &mut *shared.lock().await;
    let prior = st.escrito.as_ref().map(|one| one.so_far(st.turns)).unwrap_or_default();
    let mixed = st.meio.take().and_then(|meio| meio.mixed);
    let janela = crate::daemon::in_front(&st.wm_state).map(|w| w.id.clone());
    st.meio = Some(Meio { turn: st.turns, janela, text: text.replace('\r', ""), prior, broke: None, told: false, apart: None, mixed });
}

/// All of it did.
pub(crate) async fn acaba(shared: &Arc<Mutex<SharedState>>) {
    let st = &mut *shared.lock().await;
    let turn = st.turns;
    st.meio = st.meio.take().filter(|meio| meio.mixed.is_some()).map(|meio| Meio { turn, text: String::new(), ..meio });
}

/// What broke off was for the launcher, and no field has any of it.
pub(crate) async fn esquece(shared: &Arc<Mutex<SharedState>>) {
    let st = &mut *shared.lock().await;
    (st.meio, st.escrito) = (None, None);
}

/// `text` without the line break at its end, which is an Enter of its own.
fn bare(text: &str) -> Vec<char> {
    signs(text.strip_suffix('\n').unwrap_or(text))
}

/// Whether `text` is all of `whole`, the end of it, or begins as what went out of it.
fn is_of(text: &str, whole: &str, went: usize) -> bool {
    let (text, whole) = (bare(text), bare(whole));
    !text.is_empty() && (whole.ends_with(&text) || went > 0 && text.starts_with(&whole[..went.min(whole.len())]))
}

fn vez_de(before: &[Vec<char>; 2], whole: &str, went: usize, text: &str, says: &str) -> Vez {
    let is = signs(says.trim_end_matches('\n'));
    if is.iter().all(|c| c.is_whitespace()) || before.iter().any(|before| *before == is) {
        return Vez::Toda;
    }
    let (wants, all) = (bare(text), bare(whole));
    let there = before.iter().filter_map(|before| is.strip_prefix(&before[..])).find(|there| !there.is_empty() && (there.len() <= went + ON_ITS_WAY && all.starts_with(there) || there[..] == all[..]));
    let Some(there) = there else { return if is_of(text, whole, went) { Vez::Alheio } else { Vez::Toda } };
    let rest = &all[there.len()..];
    let as_text = || rest.iter().collect::<String>();
    match () {
        () if rest.is_empty() && is_of(text, whole, went) => Vez::La,
        () if rest.is_empty() => Vez::Solta(there.iter().collect()),
        // Such a key may send what is there, or go to the next field.
        () if (rest.contains(&'\n') || rest.contains(&'\t')) && is_of(text, whole, went) => Vez::Linhas,
        () if wants == all || wants == rest => Vez::So(as_text()),
        () if wants.starts_with(there) || all.ends_with(&wants) => Vez::Outra(as_text()),
        () => Vez::Solta(there.iter().collect()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The next request reads which text broke off, and nothing of one for a password.
    #[tokio::test]
    async fn the_text_that_broke_off_is_told_unless_it_was_for_a_password() {
        use crate::scene::tests::{campo, mostra, of_a_password};
        let (sock, _seen) = crate::daemon::tests::fake_comp("continua-tells", "ok");
        let shared = crate::daemon::tests::acting(&sock);
        let field = || mostra("1", Some("https://chat.com/c/1"), Some(&campo()), &[]);
        for (name, broke, tells) in [("field", Some(field()), true), ("password", Some(of_a_password(field())), false), ("whole", None, false)] {
            let broke = broke.map(|field| Quebra { field, before: [Vec::new(), Vec::new()], went: 3 });
            shared.lock().await.meio = Some(Meio { turn: 0, janela: Some("1".into()), text: "abacate".into(), prior: String::new(), broke, told: false, apart: None, mixed: None });
            let told = super::tells(&shared).await;
            assert_eq!((told.contains("abacate"), told.is_empty()), (tells, !tells), "{name}: {told}");
        }
    }

    #[test]
    fn only_what_is_missing_of_a_text_goes_out_after_its_beginning() {
        let so = |rest: &str| Vez::So(rest.into());
        // What the field held before, the text, how much of it went out, what the model writes now, and what the field says.
        for (name, before, whole, went, text, says, is) in [
            ("all-again", "", "chego às seis", 7, "chego às seis", "chego à", so("s seis")),
            ("with-its-enter", "", "chego às seis\n", 7, "chego às seis\n", "chego à", so("s seis")),
            ("the-rest", "", "chego às seis", 7, "s seis", "chego à", so("s seis")),
            ("behind-a-draft", "Ana, ", "chego às seis", 7, "chego às seis", "Ana, chego à", so("s seis")),
            ("a-hint", "Digite uma mensagem", "chego às seis", 7, "chego às seis", "chego à", so("s seis")),
            ("less-than-went-out", "", "chego às seis", 7, "chego às seis", "chego", so(" às seis")),
            ("one-on-its-way", "", "chego às seis", 6, "chego às seis", "chego à", so("s seis")),
            ("all-is-there", "", "chego", 5, "chego", "chego", Vez::La),
            // The user wrote the end of it.
            ("all-by-hand", "", "chego às seis", 7, "chego às seis", "chego às seis", Vez::La),
            ("behind-all-by-hand", "", "chego às seis", 7, "bom dia", "chego às seis", Vez::Solta("chego às seis".into())),
            ("begins-as-it", "", "chego às seis", 7, "chego às sete", "chego à", Vez::Outra("s seis".into())),
            ("a-letter-less-of-the-rest", "", "chego às seis", 7, " seis", "chego à", Vez::Outra("s seis".into())),
            ("empty-again", "", "chego às seis", 7, "chego às seis", "", Vez::Toda),
            ("as-before-it", "Ana, ", "chego às seis", 7, "chego às seis", "Ana,\u{a0}", Vez::Toda),
            ("another-text", "", "chego às seis", 7, "bom dia", "chego à", Vez::Solta("chego à".into())),
            ("another-behind-all", "", "chego", 5, "bom dia", "chego", Vez::Solta("chego".into())),
            ("something-else-there", "", "chego às seis", 7, "chego às seis", "não vou", Vez::Alheio),
            ("a-letter-lost", "", "chego às seis", 7, "chego às seis", "cheg à", Vez::Alheio),
            ("a-letter-more", "", "chego às seis", 7, "chego às seis", "chego àx", Vez::Alheio),
            ("completed", "", "chego às seis", 7, "chego às seis", "chego às seis e meia", Vez::Alheio),
            ("else-and-another-text", "", "chego às seis", 7, "bom dia", "não vou", Vez::Toda),
            ("a-line-is-missing", "", "oi\nchego", 1, "oi\nchego", "o", Vez::Linhas),
        ] {
            assert_eq!(vez_de(&[signs(before), Vec::new()], whole, went, text, says), is, "{name}");
        }
    }
}
