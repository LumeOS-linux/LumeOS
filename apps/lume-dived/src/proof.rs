// SPDX-License-Identifier: GPL-3.0-or-later
//! What the daemon saw of a request, for its last word: the user reads "done" only from this. The
//! model tells what it meant to do, and it may never have heard what became of it.

use lume_dive_core::protocol::ClientRequest;

const NOT_CONFIRMED: &str = "Não consegui confirmar que o pedido foi feito. Confira na tela.";
pub const NOTHING_DONE: &str = "Não fiz nada na tela: o modelo disse que fez, mas não pediu nenhuma ação.";

/// What became of one action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fate {
    /// It ran, and the Dive saw what came of it. The clock of a page may pass for that.
    Seen,
    /// It ran, and what it changes cannot be seen from here, as on a drawing.
    Ran,
    /// Nothing went out, for a reason of how it was tried: the only one that may be tried again.
    Nothing,
    /// Nothing went out by a rule about the action itself, the user's no or a stop. It stays until the
    /// end of the turn, and is not tried some other way.
    Refused,
    /// Something went out, whole or in part, or nobody knows. It stays until the end of the turn: it is
    /// not repeated, and not told as done.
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

impl Kind {
    /// Whether it does something that would be done twice.
    pub fn presses(self) -> bool {
        !matches!(self, Self::Hover | Self::Scroll | Self::Type)
    }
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

    pub fn acts(&self) -> &[Act] {
        &self.acts
    }

    /// Where the request stands. The last press says it: a page that scrolled shows nothing of the click
    /// before it.
    pub fn standing(&self) -> Fate {
        let any = |wanted: fn(&Act) -> bool| self.acts.iter().any(wanted);
        if any(|act| act.fate == Some(Fate::Refused)) {
            return Fate::Refused;
        }
        if any(|act| matches!(act.fate, None | Some(Fate::Unknown))) {
            return Fate::Unknown;
        }
        let last = self.acts.last().and_then(|act| act.fate);
        if last == Some(Fate::Nothing) {
            return Fate::Nothing;
        }
        self.acts.iter().rev().find(|act| act.kind.presses() && act.fate != Some(Fate::Nothing)).and_then(|act| act.fate).or(last).unwrap_or(Fate::Nothing)
    }

    /// Whether a slower model may go on from here. It could reach the same end by another way, so not
    /// while a press, an app or a window has an unknown end: a message would go out twice.
    pub fn may_climb(&self) -> bool {
        let settled = self.acts.iter().rposition(|act| act.kind.presses() && act.fate == Some(Fate::Seen)).map_or(0, |i| i + 1);
        let lost = |act: &Act| act.kind.presses() && matches!(act.fate, None | Some(Fate::Unknown));
        !self.acts.iter().any(|act| act.fate == Some(Fate::Refused) || lost(act))
            && !self.acts[settled..].iter().any(|act| act.kind.presses() && act.fate == Some(Fate::Ran))
    }

    /// The last action was seen to work after all.
    pub fn settle(&mut self) {
        if let Some(act) = self.acts.iter_mut().rfind(|act| act.kind.presses() && act.fate == Some(Fate::Ran)) {
            act.fate = Some(Fate::Seen);
        }
    }

    /// Everything so far for a model that was not there, in order and in the words of the Dive. Empty
    /// when nothing was tried.
    pub fn story(&self) -> String {
        let line = |(i, act): (usize, &Act)| format!("{}. {}: {}\n", i + 1, act.what, act.fate.unwrap_or(Fate::Unknown).in_story());
        self.acts.iter().enumerate().map(line).collect()
    }

    #[cfg_attr(not(test), expect(dead_code, reason = "the socket asks for it, see `D7.md`"))]
    /// Whether `answer` may be the last word, or what the user reads in its place.
    pub fn allows(&self, answer: &str) -> Result<(), &'static str> {
        if !self.acts.is_empty() && !matches!(self.standing(), Fate::Seen | Fate::Ran) {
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

/// What a failure means. `sent` says whether anything went out, as the way out itself counted it: no
/// text tells that, for a name on a page may be in it. When nothing did, the list of what is only
/// about how it was tried is closed, and it holds the fixed beginnings of what the Dive writes. A
/// reason nobody put here is a rule.
pub fn fate_of_failure(error: &str, sent: bool) -> Fate {
    const ABOUT_THE_WAY: [&str; 38] = [
        // the step as the model wrote it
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
        "coordinates need ",
        "missing url or app",
        "mark ",
        "grid ",
        "refused: the Dive opens an app without options",
        "the plan could not be read",
        // the target, which begins with its name in quotes or with its number
        "\"",
        "element ",
        "the target window was closed",
        "window geometry changed",
        "no window has the id ",
        "the window did not come to the front",
        "no focused window to scroll",
        "refused: no known element is at that point",
        "refused: the target changed or went away since the screen was read",
        // where the keyboard is, and keys that have another way
        "refused: no text field has the keyboard, so this key ",
        "no text field has the keyboard, so ",
        "refused: a click or a key before it in the same batch may move the keyboard",
        "the window did not say in time which field has the keyboard",
        "what is typed here cannot be read back",
        "a line break here is an Enter",
        "keyboard shortcuts are off ",
        "the address bar only takes ",
        "lume-comp input batch rejected: unknown keysym '",
        "refused: another window came to the front before this step",
        "a step of this plan already ran for this request",
        "NOT done: ",
        "already done: ",
    ];
    if sent {
        Fate::Unknown
    } else if ABOUT_THE_WAY.iter().any(|beginning| error.starts_with(beginning)) {
        Fate::Nothing
    } else {
        Fate::Refused
    }
}

/// What the screen says of a press, from the line of `Scene::change_since`. Only the changes listed
/// here count: an app that does not describe its screen tells nothing, and neither does the focus.
pub fn fate_of_change(changed: &str) -> Fate {
    const SEEN: [&str; 4] = ["another window is active now: ", "the page changed from ", "appeared: ", "went away: "];
    if SEEN.iter().any(|beginning| changed.starts_with(beginning)) { Fate::Seen } else { Fate::Ran }
}

/// What a finished scroll says of itself. The end of the page is an answer too.
pub fn fate_of_scroll(line: &str) -> Fate {
    let measured = line.strip_prefix("scrolled ").and_then(|rest| rest.split_once(' ')).is_some_and(|(_, far)| far.starts_with(|c: char| c.is_ascii_digit()));
    if measured || line.starts_with("nothing moved") { Fate::Seen } else { Fate::Ran }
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

    fn of(acts: &[(Kind, Option<Fate>)]) -> Proof {
        let mut proof = Proof::default();
        for (kind, fate) in acts {
            proof.begin(*kind, "x".into());
            if let Some(fate) = fate {
                proof.end(*fate);
            }
        }
        proof
    }

    const PRESSES: [Kind; 6] = [Kind::Click, Kind::TypeAndEnter, Kind::Key, Kind::Open, Kind::Window, Kind::Steps];
    const OTHERS: [Kind; 3] = [Kind::Hover, Kind::Scroll, Kind::Type];

    #[test]
    fn a_rule_and_a_lost_result_stay_until_the_end() {
        for kind in PRESSES.into_iter().chain(OTHERS) {
            for (fate, stands) in [(Some(Fate::Refused), Fate::Refused), (Some(Fate::Unknown), Fate::Unknown), (None, Fate::Unknown)] {
                let later = [(kind, fate), (Kind::Click, Some(Fate::Seen)), (Kind::Scroll, Some(Fate::Seen)), (Kind::Window, Some(Fate::Seen))];
                assert_eq!(of(&later).standing(), stands, "{kind:?} {fate:?}");
            }
            // what never went out is made good by the next try
            assert_eq!(of(&[(kind, Some(Fate::Nothing))]).standing(), Fate::Nothing);
            assert_eq!(of(&[(kind, Some(Fate::Nothing)), (Kind::Click, Some(Fate::Seen))]).standing(), Fate::Seen);
            assert_eq!(of(&[(kind, Some(Fate::Nothing)), (Kind::Click, Some(Fate::Ran))]).standing(), Fate::Ran);
        }
    }

    #[test]
    fn a_scroll_shows_nothing_of_the_click_before_it() {
        for kind in PRESSES {
            assert_eq!(of(&[(kind, Some(Fate::Ran)), (Kind::Scroll, Some(Fate::Seen))]).standing(), Fate::Ran, "{kind:?}");
            assert_eq!(of(&[(kind, Some(Fate::Ran)), (Kind::Click, Some(Fate::Seen))]).standing(), Fate::Seen, "{kind:?}");
        }
        assert_eq!(of(&[(Kind::Scroll, Some(Fate::Seen))]).standing(), Fate::Seen);
        assert_eq!(of(&[(Kind::Click, Some(Fate::Seen)), (Kind::Scroll, Some(Fate::Nothing))]).standing(), Fate::Nothing);
        let mut late = of(&[(Kind::Click, Some(Fate::Ran))]);
        late.settle();
        assert_eq!(late.standing(), Fate::Seen);
        let mut lost = of(&[(Kind::Click, Some(Fate::Unknown))]);
        lost.settle();
        assert_eq!(lost.standing(), Fate::Unknown, "only what ran can be seen later");
    }

    #[test]
    fn nothing_climbs_over_a_press_nobody_saw_the_end_of() {
        for kind in PRESSES {
            assert!(of(&[(kind, Some(Fate::Nothing))]).may_climb() && of(&[(kind, Some(Fate::Ran)), (Kind::Click, Some(Fate::Seen))]).may_climb());
            for fate in [Some(Fate::Ran), Some(Fate::Unknown), Some(Fate::Refused), None] {
                assert!(!of(&[(kind, fate)]).may_climb() && !of(&[(kind, fate), (Kind::Scroll, Some(Fate::Seen))]).may_climb(), "{kind:?} {fate:?}");
            }
            for fate in [Some(Fate::Unknown), None] {
                assert!(!of(&[(kind, fate), (Kind::Click, Some(Fate::Seen))]).may_climb(), "{kind:?} {fate:?}");
            }
        }
        for kind in OTHERS {
            assert!([Some(Fate::Ran), Some(Fate::Unknown), None].into_iter().all(|fate| of(&[(kind, fate)]).may_climb()), "{kind:?}");
            assert!(!of(&[(kind, Some(Fate::Refused))]).may_climb());
        }
        assert!(Proof::default().may_climb());
    }

    #[test]
    fn the_story_loses_nothing() {
        let mut proof = Proof::default();
        assert!(proof.story().is_empty());
        proof.add(Kind::Open, "abrir o app".into(), Fate::Seen);
        proof.add(Kind::Click, "clicar num ponto da tela".into(), Fate::Ran);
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
    }

    #[test]
    fn a_failure_is_judged_by_what_went_out_and_not_by_a_name() {
        // a page may name a button anything
        let names = ["Salvar", "x\" is covered by \"y", "refused: stopped by the user", "x\" did not receive keyboard focus"];
        for name in names {
            for error in [format!("\"{name}\" is covered by \"Aviso\""), format!("\"{name}\" did not receive keyboard focus")] {
                assert_eq!(fate_of_failure(&error, false), Fate::Nothing, "{error}");
                assert_eq!(fate_of_failure(&error, true), Fate::Unknown, "{error}");
            }
        }
        // the rules, as the code writes them
        for rule in [
            lume_dive_core::safety::TERMINALS_OFF, lume_dive_core::safety::AGENTS_OFF, lume_dive_core::safety::UNKNOWN_PROGRAM,
            crate::daemon::DIVE_OFF, crate::daemon::STOPPED, "a reason nobody thought of", "",
        ] {
            assert_eq!(fate_of_failure(rule, false), Fate::Refused, "{rule}");
            assert_eq!(fate_of_failure(rule, true), Fate::Unknown, "{rule}");
        }
        let config = lume_dive_core::config::DiveConfig::default();
        for (app, url, fate) in [
            (Some("terminal"), None, Fate::Refused), (Some("some-tool"), None, Fate::Refused),
            (Some("firefox"), Some("file:///etc/passwd"), Fate::Refused), (None, None, Fate::Nothing),
        ] {
            let error = crate::open::plan(app, url, &[], &config, &|_| true).unwrap_err();
            assert_eq!(fate_of_failure(&error, false), fate, "{error}");
        }
    }

    #[test]
    fn only_a_change_that_was_seen_counts_as_one() {
        use crate::scene::{Scene, tests::element};
        let page = |title: &str, names: &[&str]| {
            let mut scene = Scene::empty(1, None, "");
            scene.title = title.into();
            scene.elements = names.iter().enumerate().map(|(i, n)| element(n, 60.0 * i as f64, 0.0, false)).collect();
            scene
        };
        let changed = |after: &Scene, before: &Scene| fate_of_change(&after.change_since(before));
        let (blind, a, b) = (page("", &[]), page("A", &["x"]), page("B", &["x"]));
        assert_eq!(changed(&blind, &blind), Fate::Ran, "an app that does not describe its screen");
        assert_eq!(changed(&a, &a), Fate::Ran);
        assert_eq!(changed(&b, &a), Fate::Seen);
        assert_eq!(changed(&page("A", &["x", "y"]), &a), Fate::Seen);
        assert_eq!(changed(&a, &page("A", &["x", "y"])), Fate::Seen);
        let mut focused = page("A", &["x"]);
        focused.elements[0].states = 1 << 12;
        assert_eq!(changed(&focused, &a), Fate::Ran, "only the focus");
        for (line, fate) in [
            ("scrolled down 300 px", Fate::Seen), ("scrolled up 12 px and reached the start", Fate::Seen), ("scrolled down some way", Fate::Ran),
            ("nothing moved: it is already at the end, or this spot does not scroll", Fate::Seen),
        ] {
            assert_eq!(fate_of_scroll(line), fate, "{line}");
        }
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
