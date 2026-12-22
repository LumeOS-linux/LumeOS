// SPDX-License-Identifier: GPL-3.0-or-later
//! What the daemon saw of a request, for its last word: the user reads "done" only from this. The
//! model tells what it meant to do, and it may never have heard what became of it.

use lume_dive_core::protocol::{ClientRequest, DaemonReply};
use lume_dive_core::safety::{AGENTS_OFF, TERMINALS_OFF, UNKNOWN_PROGRAM};

use crate::daemon::DIVE_OFF;

const NOT_CONFIRMED: &str = "Não consegui confirmar que o pedido foi feito. Confira na tela.";
pub const NOTHING_DONE: &str = "Não fiz nada na tela: o modelo disse que fez, mas não pediu nenhuma ação.";

/// What became of one action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// It ran, and something changed because of it.
    Seen,
    /// It ran, and what it changes cannot be seen from here, as on a drawing.
    Ran,
    /// It did not go out, for a reason another try may not meet: the only one that may be tried again.
    Nothing,
    /// A rule, the user's no or a stop. The request ends there: it is not tried some other way.
    Refused,
    /// It may have gone out, whole or in part. It is not repeated, and not told as done.
    Unknown,
}

impl Fate {
    fn in_story(self) -> &'static str {
        match self {
            Self::Seen => "done, and its effect was seen",
            Self::Ran => "sent, and no effect of it was seen: do NOT do it again",
            Self::Nothing => "NOT done: nothing was sent",
            Self::Refused => "REFUSED: do not try it some other way",
            Self::Unknown => "UNKNOWN: it may have happened. Do NOT do it again, by any way",
        }
    }
}

/// What kind of action it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Click,
    Hover,
    Scroll,
    Type,
    /// The text and the Enter after it.
    TypeAndEnter,
    Key,
    Open,
    Window,
    /// Several steps at once, as the model asks for them on the socket.
    Steps,
}

/// One action of the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Act {
    pub kind: Kind,
    /// In the user's words, and nothing a page wrote: see `step_words`.
    pub what: String,
    /// `None` while nobody heard its end.
    pub fate: Option<Fate>,
}

/// The actions of one request, in the order they came. It is of the turn: a request that climbs to a
/// slower model takes it along.
#[derive(Debug, Default)]
pub struct Proof {
    acts: Vec<Act>,
}

impl Proof {
    /// An action begins. Until [`Proof::end`] its result counts as lost.
    pub fn begin(&mut self, kind: Kind, what: String) {
        self.acts.push(Act { kind, what, fate: None });
    }

    /// The result of the last action reached whoever asked for it.
    pub fn end(&mut self, fate: Fate) {
        if let Some(act) = self.acts.last_mut() {
            act.fate = Some(fate);
        }
    }

    /// An action whose end is known already.
    pub fn add(&mut self, kind: Kind, what: String, fate: Fate) {
        self.begin(kind, what);
        self.end(fate);
    }

    /// The last action was only asked for: what became of it is told by others that follow.
    pub fn take_back(&mut self) {
        self.acts.pop();
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "for whoever climbs to the slow tier, see `D7.md`"))]
    pub fn acts(&self) -> &[Act] {
        &self.acts
    }

    /// One was lost, refused or failed, and nothing that came later was seen to work.
    pub fn in_doubt(&self) -> bool {
        let settled = |act: &&Act| !matches!(act.fate, Some(Fate::Ran));
        self.acts.iter().rev().find(settled).is_some_and(|act| act.fate != Some(Fate::Seen))
    }

    /// The last thing it did was seen to work, and nothing is in doubt.
    pub fn is_seen(&self) -> bool {
        self.acts.last().is_some_and(|act| act.fate == Some(Fate::Seen))
    }

    /// Everything so far for a model that was not there, in order and in the words of the Dive. Empty
    /// when nothing was tried.
    #[cfg_attr(not(test), expect(dead_code, reason = "for whoever climbs to the slow tier, see `D7.md`"))]
    pub fn story(&self) -> String {
        let line = |(i, act): (usize, &Act)| format!("{}. {}: {}\n", i + 1, act.what, act.fate.unwrap_or(Fate::Unknown).in_story());
        self.acts.iter().enumerate().map(line).collect()
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "the socket asks for it, see `D7.md`"))]
    /// Whether `answer` may be the last word, or what the user reads in its place.
    pub fn allows(&self, answer: &str) -> Result<(), &'static str> {
        if self.in_doubt() {
            Err(NOT_CONFIRMED)
        } else if self.acts.is_empty() && claims(answer) {
            Err(NOTHING_DONE)
        } else {
            Ok(())
        }
    }
}

/// Whether the request acts on something. The others look, mark or ask.
#[cfg_attr(not(test), expect(dead_code, reason = "the socket writes it down, see `D7.md`"))]
pub fn acts(request: &ClientRequest) -> bool {
    matches!(request, ClientRequest::McpSteps { .. } | ClientRequest::McpWindowAction { .. } | ClientRequest::McpOpen { .. })
}

/// What the answer to an action says of it. Only the fixed words of the Dive count, at the beginning
/// of each text: the rest may be of a page.
pub fn fate_of(reply: &DaemonReply) -> Fate {
    if let Some(error) = &reply.error {
        // The same thing worked a moment ago, and was not repeated.
        return if error.starts_with("already done: ") { Fate::Ran } else { fate_of_error(error) };
    }
    if !reply.ok {
        return Fate::Unknown;
    }
    // Windows and apps: the daemon itself had the answer of who did it.
    let Some(changed) = reply.payload.as_ref().and_then(|p| p.get("changed")) else {
        return Fate::Seen;
    };
    let changed = changed.as_str().unwrap_or_default();
    let done = reply.payload.as_ref().and_then(|p| p["done"].as_array());
    let scrolled = done.is_some_and(|lines| lines.iter().any(|l| l.as_str().is_some_and(|l| l.starts_with("scrolled "))));
    if changed.starts_with("NOTHING happened after Enter") {
        Fate::Unknown
    } else if changed.is_empty() || changed.starts_with("nothing changed ") {
        if scrolled { Fate::Seen } else { Fate::Ran }
    } else {
        Fate::Seen
    }
}

/// What an error of an action means for it. The list of what did not go out is closed, and so is that
/// of the rules: anything else is unknown. What is on the screen can be part of an error, so only its
/// beginning and its end count.
pub fn fate_of_error(error: &str) -> Fate {
    const DID_NOT_GO_OUT: [&str; 19] = [
        "ops must have ",
        "click needs ",
        "hover needs ",
        "scroll needs ",
        "scroll cannot go ",
        "type_text needs ",
        "key needs ",
        "key_combo needs ",
        "unknown step type ",
        "step has no target",
        "element no longer exists",
        "element vanished while scrolling",
        "element has no on-screen area",
        "element is outside the visible window",
        "lume-comp input batch rejected: unknown keysym '",
        "refused: no known element is at that point",
        "refused: the target changed or went away since the screen was read",
        "refused: no text field has the keyboard, so this key ",
        "no text field has the keyboard, so ",
    ];
    const RULES: [&str; 10] = [
        "refused: ",
        "stopped",
        "lume-comp refused ",
        "lume-comp input batch rejected: refused: ",
        "Guide mode is on",
        "window actions need Act mode",
        "dive_open ",
        "the Dive only focuses, moves, ",
        "keyboard shortcuts are off ",
        "a private ",
    ];
    // `"Save" is covered by "Notice"`: the click was never sent.
    let of_a_target = error.starts_with('"')
        && !error.contains("\" lost the keyboard while the text was typed")
        && !error.contains("\" does not show the requested text (")
        && (error.contains("\" is covered by \"") || error.ends_with("\" is not visible on this window"));
    let listed = error.strip_prefix("element ").is_some_and(|rest| {
        rest.starts_with(|c: char| c.is_ascii_digit()) && rest.trim_start_matches(|c: char| c.is_ascii_digit()).starts_with(" is ")
    });
    if of_a_target || listed || DID_NOT_GO_OUT.iter().any(|b| error.starts_with(b)) {
        Fate::Nothing
    } else if [TERMINALS_OFF, AGENTS_OFF, UNKNOWN_PROGRAM, DIVE_OFF].contains(&error)
        || RULES.iter().any(|b| error.starts_with(b))
        || ["is on the sensitive-app blocklist", "is not installed", "does not take an address", "or an alias the user saved"]
            .iter()
            .any(|end| error.ends_with(end))
    {
        Fate::Refused
    } else {
        Fate::Unknown
    }
}

/// Whether the text says that whoever wrote it did something: "Pronto!", "Enviei a mensagem". What it
/// quotes, what it did in an earlier request and what it says it did not do are no claims.
pub fn claims(text: &str) -> bool {
    const DONE: [&str; 5] = ["pronto", "prontinho", "feito", "concluído", "done"];
    const OF_SOMETHING: [&str; 7] = ["para", "por", "de", "em", "com", "pela", "pelo"];
    const DID: &[&str] = &[
        "enviei", "mandei", "cliquei", "abri", "fechei", "apaguei", "excluí", "salvei", "digitei", "escrevi", "apertei", "movi", "criei",
        "preenchi", "baixei", "comprei", "paguei", "publiquei", "postei", "adicionei", "removi", "mudei", "alterei", "liguei", "desliguei",
        "copiei", "colei", "selecionei", "minimizei", "maximizei", "rolei", "troquei", "editei", "renomeei", "desenhei", "coloquei",
        "respondi", "cancelei", "confirmei", "ativei", "desativei", "instalei", "arrastei", "organizei", "pesquisei", "busquei", "fiz",
    ];
    const NO: [&str; 6] = ["não", "nada", "nunca", "nem", "not", "sem"];
    const EARLIER: [&str; 8] = ["ontem", "antes", "anterior", "anteriormente", "semana", "mês", "passado", "passada"];
    let mut quoted = false;
    let plain: String = text
        .chars()
        .map(|c| {
            match c {
                '«' | '“' => quoted = true,
                '»' | '”' => quoted = false,
                '"' => quoted = !quoted,
                _ => return if quoted { ' ' } else { c },
            }
            ' '
        })
        .collect();
    let lower = plain.to_lowercase();
    // "Pronto" opens long answers too: only a short one is all about being done.
    let words: Vec<&str> = lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    if words.first().is_some_and(|w| DONE.contains(w)) && words.len() <= 5 && !words.get(1).is_some_and(|w| OF_SOMETHING.contains(w)) {
        return true;
    }
    lower.split(['.', '!', '?', ';', '\n']).any(|sentence| {
        // "Na tela está escrito: enviei o relatório"
        let sentence = sentence.split(':').next().unwrap_or_default();
        let words: Vec<&str> = sentence.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        !words.iter().any(|w| EARLIER.contains(w)) && words.iter().enumerate().any(|(i, word)| DID.contains(word) && !words[..i].iter().any(|w| NO.contains(w)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn steps(changed: &str, done: &str) -> DaemonReply {
        DaemonReply::ok_payload(json!({ "ok": true, "done": [done], "changed": changed, "error": null }))
    }

    /// Whether "Pronto." may be shown after these actions.
    fn done_after(actions: &[Option<DaemonReply>]) -> bool {
        let mut proof = Proof::default();
        for reply in actions {
            proof.begin(Kind::Steps, "seguir com o passo".into());
            if let Some(reply) = reply {
                proof.end(fate_of(reply));
            }
        }
        proof.allows("Pronto, enviei!").is_ok()
    }

    const NOTHING: &str = "nothing changed in the element list. Games, drawings and plain text are not in it: look at the window to see them";

    #[test]
    fn a_result_that_was_lost_is_not_done() {
        let page = || Some(steps("the page changed from \"A\" to \"B\"", "clicked \"Enviar\""));
        assert!(done_after(&[page()]));
        // the helper of the model died before the answer
        assert!(!done_after(&[None]) && !done_after(&[page(), None]));
        // what came later and could not be seen says nothing of it
        assert!(!done_after(&[None, Some(steps(NOTHING, "clicked (5, 5)"))]));
        assert!(done_after(&[None, page()]));
    }

    #[test]
    fn the_story_loses_nothing() {
        let mut proof = Proof::default();
        assert!(proof.story().is_empty() && !proof.in_doubt() && !proof.is_seen());
        proof.add(Kind::Open, "abrir o app".into(), Fate::Seen);
        proof.add(Kind::Click, "clicar num ponto da tela".into(), Fate::Ran);
        assert!(!proof.in_doubt() && !proof.is_seen());
        proof.add(Kind::Click, "clicar em \"Excluir\"".into(), Fate::Refused);
        proof.add(Kind::Scroll, "rolar a página".into(), Fate::Nothing);
        proof.begin(Kind::Key, "apertar \"enter\"".into());
        let story = proof.story();
        let lines: Vec<&str> = story.lines().collect();
        assert_eq!(lines.len(), 5);
        for (line, words) in lines.iter().zip(["1. abrir o app: done", "2. clicar num ponto da tela: sent", "3. clicar em \"Excluir\": REFUSED", "4. rolar a página: NOT done", "5. apertar \"enter\": UNKNOWN"]) {
            assert!(line.starts_with(words), "{line}");
        }
        assert_eq!(proof.acts()[4].fate, None);
        assert!(proof.in_doubt());
        proof.end(Fate::Seen);
        assert!(!proof.in_doubt() && proof.is_seen());
    }

    #[test]
    fn only_what_did_not_go_out_may_be_tried_again() {
        for error in [
            "\"Salvar\" is covered by \"Aviso\"", "\"Salvar\" is not visible on this window", "element no longer exists (page changed)",
            "element 12 is \"Abrir\", not \"Salvar\". Choose again from the list", "scroll needs `dy` in pixels",
            "refused: the target changed or went away since the screen was read, so nothing was clicked",
        ] {
            assert_eq!(fate_of_error(error), Fate::Nothing, "{error}");
        }
        for error in [
            TERMINALS_OFF, AGENTS_OFF, UNKNOWN_PROGRAM, DIVE_OFF, crate::daemon::STOPPED,
            "refused: this is for the user to press (sends something), so the Dive did not press it",
            "refused: another window came to the front during this step", "refused: the user did not allow it on the HUD",
            "stopped before this step: the user spoke or took the controls back", "lume-comp refused the input: refused: session locked",
            "'x' is on the sensitive-app blocklist", "refused: the window in front changed after the user asked, so nothing was sent",
        ] {
            assert_eq!(fate_of_error(error), Fate::Refused, "{error}");
        }
        for error in [
            "lume-comp input batch rejected: timed out", "\"Nome\" lost the keyboard while the text was typed, so part of it may be elsewhere",
            "\"Nome\" does not show the requested text (3 characters there); Enter was not pressed", "\"Nome\" did not receive keyboard focus",
            "the text was typed but not read back, so Enter was not pressed", "lume-comp window action failed: x", "something nobody thought of",
        ] {
            assert_eq!(fate_of_error(error), Fate::Unknown, "{error}");
        }
    }

    #[test]
    fn a_refused_action_is_not_done_whatever_the_model_says() {
        let refused = || Some(DaemonReply::err("refused: this is for the user to press (sends something), so the Dive did not press it"));
        let seen = || Some(steps("went away: \"Aviso\"", "clicked \"Fechar\""));
        assert!(!done_after(&[refused()]) && !done_after(&[seen(), refused()]));
        assert!(done_after(&[refused(), seen()]));
        let unsent = steps("NOTHING happened after Enter, so the search or form was probably not sent", "typed the text and pressed Enter");
        assert!(!done_after(&[Some(unsent)]));
        // a page cannot pass for the words of the Dive
        let named = DaemonReply::err("\"already done: x\" is covered by \"y\"");
        assert!(!done_after(&[Some(named)]));
    }

    #[test]
    fn what_was_done_raises_no_false_alarm() {
        let ok = DaemonReply::ok;
        let kinds: [(&str, Vec<DaemonReply>); 12] = [
            ("click", vec![steps("appeared: \"Menu\"", "clicked \"Abrir\"")]),
            ("click on a drawing", vec![steps(NOTHING, "clicked (5, 5)")]),
            ("tick a box", vec![steps("only the state of some elements changed (focus, selection)", "clicked \"Aceito\"")]),
            ("hover", vec![steps(NOTHING, "pointed at \"Ajuda\"")]),
            ("scroll", vec![steps(NOTHING, "scrolled down 300 px")]),
            ("type", vec![steps(NOTHING, "typed the text")]),
            ("type and Enter", vec![steps("the page changed from \"A\" to \"B\"", "typed the text and pressed Enter")]),
            ("key", vec![steps(NOTHING, "pressed Tab")]),
            ("window", vec![ok()]),
            ("open", vec![DaemonReply::ok_payload(json!({ "launched": "Opened firefox" }))]),
            ("the same twice", vec![steps(NOTHING, "clicked (5, 5)"), DaemonReply::err("already done: this exact action ran a moment ago")]),
            ("covered, then not", vec![DaemonReply::err("\"Salvar\" is covered by \"Aviso\""), steps("went away: \"Aviso\"", "clicked \"Salvar\"")]),
        ];
        let alarms: Vec<&str> = kinds.iter().filter(|(_, r)| !done_after(&r.iter().cloned().map(Some).collect::<Vec<_>>())).map(|(k, _)| *k).collect();
        assert_eq!(alarms, [""; 0]);
        // The known false alarm: a second try that works where nothing can be seen, as on a drawing.
        let second = [DaemonReply::err("\"Tela\" is not visible on this window"), steps(NOTHING, "clicked (5, 5)")];
        assert!(!done_after(&second.map(Some)));
    }

    #[test]
    fn an_answer_to_a_question_is_left_alone() {
        let nothing = Proof::default();
        for answer in [
            "Está escrito \"Enviei o relatório ontem\".",
            "O texto diz: «Pronto, comprei!»",
            "São 10 horas.",
            "Não enviei nada: o envio é seu.",
            "O pacote foi enviado ontem, segundo a página.",
            "Pronto para envio: 3 itens, todos com nota e endereço conferidos.",
            "A página fala de um pedido que já foi pago.",
            // of somebody else, of another day, or read from the screen
            "Ela enviou ontem.",
            "A Ana enviou o contrato e pediu resposta até sexta.",
            "Ontem abri três arquivos a seu pedido.",
            "No pedido anterior, cliquei em Salvar e a página mudou.",
            "Na tela está escrito: enviei o relatório, pode conferir.",
            "O e-mail já foi enviado: aparece em Enviados.",
            "A última mensagem dela diz “já paguei”.",
            "Você enviou três mensagens hoje.",
            "Feito por Ana, em 2020.",
            "Pronto para envio.",
            "Ok, são 10 horas.",
            "O botão Pronto fica no canto direito.",
            "",
        ] {
            assert_eq!(nothing.allows(answer), Ok(()), "{answer}");
        }
        for claim in ["Pronto, enviei!", "Feito.", "Cliquei em Enviar.", "Excluí o arquivo.", "Ok! Abri o Firefox.", "O aviso sumiu. Salvei o rascunho.", "Pronto: enviei a mensagem."] {
            assert_eq!(nothing.allows(claim), Err(NOTHING_DONE), "{claim}");
        }
    }

    #[test]
    fn only_what_acts_needs_proof() {
        assert!(!acts(&ClientRequest::McpContext { include_a11y: true }));
        assert!(!acts(&ClientRequest::McpCapture { window_id: None, max_dim: None }));
        assert!(!acts(&ClientRequest::OverlayClear));
        assert!(acts(&ClientRequest::McpSteps { steps: vec![], reason: None, coord_space: None }));
        assert!(acts(&ClientRequest::McpWindowAction { action: lume_wm::WmAction::FocusWindow { id: "1".into() } }));
        assert!(acts(&ClientRequest::McpOpen { url: None, app: None, args: vec![] }));
    }
}
