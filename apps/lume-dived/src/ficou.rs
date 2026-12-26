// SPDX-License-Identifier: GPL-3.0-or-later
//! What became of a text that broke off, for the Enter that may send it and for what the user reads at the end. As long as the Dive does not know
//! that all of it is in its field, no Enter goes there; and where it does not know that it was sent, the user reads so, whatever the model says.
//!
//! What a field holds is compared and nowhere kept, as in `escrito.rs`.

use std::sync::Arc;

use tokio::sync::Mutex;

use crate::daemon::SharedState;
use crate::scene::Olhar;
use crate::trava::Antes;
use crate::{continua, escrito};

/// How much of the text is there, as far as the Dive knows.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tem {
    /// No text broke off.
    #[default]
    Nada,
    Parte,
    /// More was written since, or only its Enter was missing, and nothing proves that it is as it was meant.
    Talvez,
    /// What was missing went out, and the field has each letter of it.
    Inteiro,
    /// The field had all of it already.
    Estava,
}

#[derive(Default)]
pub(crate) struct Ficou {
    tem: Tem,
    /// Its window, and its field where the app tells.
    janela: Option<String>,
    field: Option<Olhar>,
    /// What the Dive has to have written there once all of it is.
    wants: String,
    /// It was to be sent with an Enter, and none went out since.
    enter: bool,
    /// Something went out since that may have sent it.
    clicked: bool,
    /// The Enter that comes next is for it.
    is_its: bool,
}

/// What the user reads. All of these say «na tela», so that `daemon::end_turn` adds nothing.
pub(crate) const HALF: &str = "Parei: só escrevi parte do texto, e não enviei esta mensagem. Confira na tela antes de enviar.";
pub(crate) const HALF_CLICKED: &str = "Parei: só escrevi parte do texto. Confira na tela se a mensagem foi enviada.";
pub(crate) const NO_ENTER: &str = "Escrevi o que faltava do texto, mas não apertei Enter, e não enviei esta mensagem. Confira na tela e envie.";
pub(crate) const NO_ENTER_MAYBE: &str = "Não apertei Enter, e não enviei esta mensagem. Confira na tela se o texto está inteiro antes de enviar.";
pub(crate) const CLICKED: &str = "Não apertei Enter: confira na tela se a mensagem foi enviada.";
pub(crate) const CLICKED_MAYBE: &str = "Não apertei Enter, e não sei se o texto está inteiro. Confira na tela se a mensagem foi enviada.";
pub(crate) const WROTE_REST: &str = "Escrevi o que faltava do texto, e não apertei Enter.";
pub(crate) const WAS_THERE: &str = "O texto já estava inteiro no campo, e não apertei Enter.";
pub(crate) const MAYBE: &str = "O texto parou a meio enquanto eu escrevia, e não sei se ficou inteiro. Confira na tela.";
/// Of the request before, of which this one wrote nothing.
pub(crate) const LEFT: &str = "O texto do pedido anterior ficou a meio. Agora não escrevi nada nem o enviei. Confira na tela.";
pub(crate) const LEFT_CLICKED: &str = "O texto do pedido anterior ficou a meio, e não o acabei. Confira na tela se a mensagem foi enviada.";

/// Why no Enter went out. With it the request ends: the user may have written in that field too, so nothing in it is erased to begin anew.
pub(crate) const HELD_BACK: &str = "não foi feito: a text broke off in this field, and nothing proves that all of it is there now";

impl Ficou {
    /// After `text` broke off for `why`. `None`: not a letter of it went out, or nobody counted them.
    pub(crate) async fn parou(shared: &Arc<Mutex<SharedState>>, text: &str, why: &str) -> Option<Self> {
        let tem = has(text, why)?;
        let st = shared.lock().await;
        let (janela, wants) = st.meio.as_ref().map(continua::Meio::wanted).unwrap_or_default();
        Some(Self { tem, janela, field: st.escrito.as_ref().and_then(|one| one.field(st.turns)), wants, enter: text.ends_with('\n'), ..Self::default() })
    }

    /// The one of the request before, of which only what is missing goes out now.
    pub(crate) fn segue(was: &Antes, field: &Olhar, enter: bool) -> Self {
        Self { tem: Tem::Parte, janela: was.janela().map(String::from), field: Some(field.clone()), enter, ..Self::default() }
    }

    /// The field has all of it, and it was not written again.
    pub(crate) fn estava(now: &Antes, field: &Olhar, enter: bool) -> Self {
        Self { tem: Tem::Estava, ..Self::segue(now, field, enter) }
    }

    /// The field was seen to hold all that went out, and nothing but the Enter is missing.
    pub(crate) fn is_there(&mut self) {
        self.tem = Tem::Estava;
    }

    /// The model wrote an Enter for it that does not go out.
    pub(crate) fn wants_an_enter(&mut self) {
        self.enter |= self.tem != Tem::Nada;
    }

    /// A click or a key went out, or may have, that may be on what sends it.
    pub(crate) fn was_clicked(&mut self) {
        self.clicked = true;
    }

    /// Everything in the field that [`Self::looks`] saw was selected, and is gone or written anew.
    pub(crate) fn anew(&mut self) {
        if self.is_its {
            *self = Self::default();
        }
    }

    /// All that was missing went out, and the field has it.
    pub(crate) fn is_whole(&mut self) {
        (self.tem, self.clicked) = (Tem::Inteiro, false);
    }

    /// Another text went out. It may have been for something else.
    pub(crate) async fn wrote(&mut self, shared: &Arc<Mutex<SharedState>>) {
        if matches!(self.tem, Tem::Parte | Tem::Talvez) && self.is_here(shared).await {
            (self.tem, self.clicked) = (if self.is_proved(shared).await { Tem::Inteiro } else { Tem::Talvez }, false);
        }
    }

    /// To ask before a text goes out, or a key that sends: whether that is for the field of this one.
    pub(crate) async fn looks(&mut self, shared: &Arc<Mutex<SharedState>>) {
        self.is_its = self.tem != Tem::Nada && self.is_here(shared).await;
    }

    /// The same for an Enter, by itself or in a text. Where one would send what may be a part, what the user reads.
    pub(crate) async fn lets_an_enter(&mut self, shared: &Arc<Mutex<SharedState>>) -> Result<(), &'static str> {
        self.looks(shared).await;
        if !matches!(self.tem, Tem::Parte | Tem::Talvez) || !self.is_its {
            return Ok(());
        }
        if self.is_proved(shared).await {
            self.tem = Tem::Inteiro;
            return Ok(());
        }
        Err(match (self.tem, self.clicked) {
            (Tem::Parte, false) => HALF,
            (Tem::Parte, true) => HALF_CLICKED,
            (_, false) => NO_ENTER_MAYBE,
            (_, true) => CLICKED_MAYBE,
        })
    }

    /// An Enter went out. One for something else is not the one that sends this text.
    pub(crate) fn entered(&mut self) {
        if self.is_its {
            *self = Self::default();
        } else {
            self.clicked = true;
        }
    }

    /// Whether the keyboard is, or may be, in the field of that text.
    async fn is_here(&self, shared: &Arc<Mutex<SharedState>>) -> bool {
        let now = Antes::le(shared).await;
        self.janela.as_deref() == now.janela() && self.field.as_ref().zip(now.olhar_ref()).is_none_or(|(field, now)| !now.has_a_keyboard() || field.same_field(now))
    }

    async fn is_proved(&self, shared: &Arc<Mutex<SharedState>>) -> bool {
        let is_so = {
            let st = shared.lock().await;
            !self.wants.is_empty() && st.escrito.as_ref().is_some_and(|one| one.so_far(st.turns) == self.wants)
        };
        is_so && escrito::prova(shared).await.is_some()
    }

    /// What the user reads of a text that is there only in part, or may be, where the model says nothing more.
    pub(crate) fn is_in_part(&self) -> Option<String> {
        matches!(self.tem, Tem::Parte | Tem::Talvez).then(|| self.ends("", true, true)).flatten().map(|(_, so)| so)
    }

    /// Whether the request is done and what the user reads, where that is not what the model says at the end. `bare`: it says no more than that all is
    /// done.
    pub(crate) fn ends(&self, said: &str, is_done: bool, bare: bool) -> Option<(bool, String)> {
        let its = quotes(said, bare);
        // Of a `done` nothing is left where it is known to be wrong.
        let known = if is_done { "" } else { &*its };
        let (ok, so, more) = match (self.tem, self.enter, self.clicked) {
            (Tem::Nada, ..) | (Tem::Inteiro | Tem::Estava, false, true) => return None,
            (Tem::Parte, _, false) => (false, HALF, known),
            (Tem::Parte, _, true) => (false, HALF_CLICKED, known),
            (Tem::Inteiro, true, false) => (false, NO_ENTER, known),
            (Tem::Talvez | Tem::Estava, true, false) => (false, NO_ENTER_MAYBE, known),
            (Tem::Inteiro | Tem::Estava, true, true) => (true, CLICKED, &*its),
            (Tem::Talvez, true, true) => (false, CLICKED_MAYBE, &*its),
            (Tem::Talvez, false, _) => (false, MAYBE, &*its),
            (Tem::Inteiro, false, false) if bare => return None,
            (Tem::Inteiro, false, false) => (true, WROTE_REST, &*its),
            (Tem::Estava, false, false) => (true, WAS_THERE, &*its),
        };
        Some((ok, format!("{so}{more}")))
    }
}

/// Whether `request` is about what the one before left half done. `wrote`: a text went somewhere else, and one to send may well be about that.
fn goes_on(request: &str, wrote: bool) -> bool {
    const THE_SAME: &[&str] = &["continu", "prosseg"];
    const GOES_ON: &[&str] = &["continu", "acab", "termin", "complet", "finaliz", "prosseg", "segue", "envi", "mand", "send", "finish"];
    let names = if wrote { THE_SAME } else { GOES_ON };
    crate::router::normalize_pt(request).split(' ').any(|word| names.iter().any(|one| word.starts_with(one)))
}

/// What the user reads where a text of the request before is half there, and this one neither wrote in its field nor pressed Enter there. `wrote`: it
/// did somewhere else. `None`: it was about something else.
pub(crate) fn of_before(request: &str, said: &str, is_done: bool, bare: bool, acted: bool, wrote: bool) -> Option<String> {
    let orders = || !acted && crate::proof::asks_to_act(request) && (is_done || crate::proof::Orders::of(request).acts > 0);
    (goes_on(request, wrote) || orders()).then(|| format!("{}{}", if acted { LEFT_CLICKED } else { LEFT }, quotes(said, bare)))
}

fn quotes(said: &str, bare: bool) -> String {
    if bare { String::new() } else { format!(" A IA disse: «{}»", said.trim()) }
}

/// How much of `text` is there, from what `direct::write` says of it.
fn has(text: &str, why: &str) -> Option<Tem> {
    let (went, why) = why.strip_prefix("only the first ")?.split_once(" of ")?;
    let (all, _) = why.split_once(" characters were typed, and then: ")?;
    let (went, all): (usize, usize) = (went.parse().ok()?, all.parse().ok()?);
    Some(if went + usize::from(text.ends_with('\n')) < all { Tem::Parte } else { Tem::Talvez })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every state that a text can be in at the end, and what the user reads. None of them says that it was sent but by the words of the model.
    #[test]
    fn what_the_user_reads_of_a_text_that_broke_off() {
        const ITS: &str = " A IA disse: «Enviei.»";
        let all = |so: &str| format!("{so}{ITS}");
        for (tem, enter, clicked, ok, reads) in [
            (Tem::Parte, true, false, false, HALF.into()),
            (Tem::Parte, false, false, false, HALF.into()),
            (Tem::Parte, true, true, false, HALF_CLICKED.into()),
            (Tem::Parte, false, true, false, HALF_CLICKED.into()),
            (Tem::Inteiro, true, false, false, NO_ENTER.into()),
            (Tem::Inteiro, true, true, true, all(CLICKED)),
            (Tem::Inteiro, false, false, true, all(WROTE_REST)),
            (Tem::Talvez, true, false, false, NO_ENTER_MAYBE.into()),
            (Tem::Talvez, true, true, false, all(CLICKED_MAYBE)),
            (Tem::Talvez, false, false, false, all(MAYBE)),
            (Tem::Talvez, false, true, false, all(MAYBE)),
            (Tem::Estava, true, false, false, NO_ENTER_MAYBE.into()),
            (Tem::Estava, true, true, true, all(CLICKED)),
            (Tem::Estava, false, false, true, all(WAS_THERE)),
        ] {
            let ficou = Ficou { tem, enter, clicked, ..Ficou::default() };
            assert_eq!(ficou.ends("Enviei.", true, false), Some((ok, reads)), "{tem:?} {enter} {clicked}");
            assert!(ok || ficou.ends("Enviei.", true, false).unwrap().1.contains("Confira na tela"), "{tem:?} {enter} {clicked}");
        }
        assert_eq!(Ficou::default().ends("Enviei.", true, false), None);
        assert_eq!(Ficou { tem: Tem::Inteiro, ..Ficou::default() }.ends("Pronto.", true, true), None);
        assert_eq!(Ficou { tem: Tem::Parte, ..Ficou::default() }.ends("Enviei.", false, false), Some((false, all(HALF))));
    }

    #[test]
    fn a_text_of_the_request_before_is_told_where_this_one_is_about_it() {
        for (request, said, is_done, acted, wrote, reads) in [
            ("continua", "Enviei.", true, false, false, Some(LEFT)),
            ("continua", "Enviei.", false, false, false, Some(LEFT)),
            ("continua, por favor", "Enviei.", true, true, false, Some(LEFT_CLICKED)),
            ("continua", "Enviei.", true, true, true, Some(LEFT_CLICKED)),
            ("envia a mensagem", "Enviei.", true, true, false, Some(LEFT_CLICKED)),
            ("manda oi para a Ana", "Enviei.", true, true, true, None),
            ("que horas são?", "São 19h20.", false, false, false, None),
            ("que horas são?", "São 19h20.", true, false, false, None),
            ("abre o Spotify", "Abri o Spotify.", true, true, false, None),
        ] {
            assert_eq!(of_before(request, said, is_done, false, acted, wrote), reads.map(|so| format!("{so} A IA disse: «{said}»")), "{request} {said} {is_done} {acted} {wrote}");
        }
    }

    #[test]
    fn how_much_of_a_text_is_there() {
        for (text, why, is) in [
            ("abcdefghi", "only the first 6 of 9 characters were typed, and then: x", Some(Tem::Parte)),
            ("abcdef\n", "only the first 6 of 7 characters were typed, and then: x", Some(Tem::Talvez)),
            ("abcdef\n", "only the first 5 of 7 characters were typed, and then: x", Some(Tem::Parte)),
            ("abcdef", "não foi feito: x", None),
            // No field of a window has a part of that one.
            ("abcdef", "only the first 3 of 6 characters were typed in the launcher, and then: x", None),
        ] {
            assert_eq!(has(text, why), is, "{text:?} {why}");
        }
    }

    /// Where the Enter goes, for a text that is half there and for one that is whole: only the one in its field is of it.
    #[tokio::test]
    async fn an_enter_is_held_back_in_the_field_of_a_half_text_and_nowhere_else() {
        use crate::scene::tests::{OLHAR, campo, element, mostra};
        let mut wrong = Vec::new();
        for (name, tem, window, same, told, goes, reads) in [
            ("half", Tem::Parte, "1", true, true, false, HALF),
            ("half-untold", Tem::Parte, "1", true, false, false, HALF),
            ("half-other-field", Tem::Parte, "1", false, true, true, HALF_CLICKED),
            ("half-other-window", Tem::Parte, "2", true, true, true, HALF_CLICKED),
            ("maybe", Tem::Talvez, "1", true, true, false, NO_ENTER_MAYBE),
            ("whole-other-field", Tem::Inteiro, "1", false, true, true, CLICKED),
            ("whole", Tem::Inteiro, "1", true, true, true, ""),
        ] {
            let (sock, _seen) = crate::daemon::tests::fake_comp(&format!("ficou-{name}"), "ok");
            let shared = crate::daemon::tests::acting(&sock);
            let other = crate::scene::Element { states: campo().states, ..element("Procurar", 10.0, 10.0, false) };
            let there = move |field: &crate::scene::Element, told: bool| mostra("1", Some("https://chat.com/c/1"), told.then_some(field), &[]);
            let its = there(&campo(), true);
            let has_it = if same { campo() } else { other };
            OLHAR.set(Some(Box::new(move |_| Some(there(&has_it, told)))));
            let mut ficou = Ficou { tem, janela: Some(window.into()), field: Some(its), enter: true, ..Ficou::default() };
            let went = ficou.lets_an_enter(&shared).await;
            assert!(went.is_ok() || went == Err(reads), "{name}: {went:?}");
            let went = went.is_ok();
            if went {
                ficou.entered();
            }
            let said = ficou.ends("Pronto.", true, true).map_or(String::new(), |(_, so)| so);
            if (went, said.as_str()) != (goes, reads) {
                wrong.push(format!("{name}: {went} {said}"));
            }
            OLHAR.take();
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// An Enter for this field that did not go out, and then all of another field written anew with an Enter in it: that is another text.
    #[tokio::test]
    async fn what_is_written_anew_in_another_field_makes_no_text_whole() {
        use crate::scene::tests::{OLHAR, campo, element, mostra};
        let (sock, _seen) = crate::daemon::tests::fake_comp("ficou-anew", "ok");
        let shared = crate::daemon::tests::acting(&sock);
        let there = |field: &crate::scene::Element| mostra("1", Some("https://chat.com/c/1"), Some(field), &[]);
        for (same, reads) in [(false, CLICKED), (true, "")] {
            let mut ficou = Ficou { tem: Tem::Inteiro, janela: Some("1".into()), field: Some(there(&campo())), enter: true, ..Ficou::default() };
            OLHAR.set(Some(Box::new(move |_| Some(there(&campo())))));
            assert!(ficou.lets_an_enter(&shared).await.is_ok());
            let next = if same { campo() } else { crate::scene::Element { states: campo().states, ..element("Procurar", 10.0, 10.0, false) } };
            OLHAR.set(Some(Box::new(move |_| Some(there(&next)))));
            ficou.looks(&shared).await;
            ficou.anew();
            ficou.entered();
            assert_eq!(ficou.ends("Pronto.", true, true).map_or(String::new(), |(_, so)| so), reads, "{same}");
        }
        OLHAR.take();
    }
}
