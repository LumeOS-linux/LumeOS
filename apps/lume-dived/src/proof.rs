// SPDX-License-Identifier: GPL-3.0-or-later
//! What the daemon saw of a request, for its last word: the user reads "done" only from this. The
//! model tells what it meant to do, and it may never have heard what became of it.

use lume_dive_core::protocol::ClientRequest;

/// Under an answer that came with no action. It is written, and never spoken.
pub const UNTOUCHED: &str = "Não mexi na tela.";
pub const ONLY_MARKED: &str = "Só marquei na tela.";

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
    /// Why it broke off, in the user's words.
    pub why: Option<&'static str>,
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
        self.acts.push(Act { kind, what, fate: None, why: None });
    }

    /// The result of the last action reached whoever asked for it.
    pub fn end(&mut self, fate: Fate) {
        if let Some(act) = self.acts.last_mut() {
            act.fate = Some(fate);
        }
    }

    /// Why the last action broke off, in the user's words.
    pub fn because(&mut self, why: &'static str) {
        if let Some(act) = self.acts.last_mut() {
            act.why = Some(why);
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

    /// Whether the last action is a press whose effect may still show: a page can be slower than the
    /// look after it. With another action behind it, nobody could tell whose effect that is.
    pub fn is_awaited(&self) -> bool {
        self.acts.last().is_some_and(|act| act.kind.presses() && act.fate == Some(Fate::Ran))
    }

    /// A later look at the screen, compared with what it was before the last action. An app or a
    /// window shows itself by another window in front, not by a page that went on loading.
    pub fn settle(&mut self, changed: &str) -> bool {
        let Some(act) = self.acts.last_mut().filter(|act| act.kind.presses() && act.fate == Some(Fate::Ran)) else { return false };
        let seen = match act.kind {
            Kind::Open | Kind::Window => changed.starts_with(OTHER_WINDOW),
            _ => fate_of_change(changed) == Fate::Seen,
        };
        if seen {
            act.fate = Some(Fate::Seen);
        }
        seen
    }

    /// What was done, for the user to read under an answer of the model. What was seen to work comes
    /// first. `None` when nothing went out.
    pub fn line(&self) -> Option<String> {
        let list = |wanted: fn(Option<Fate>) -> bool| {
            let mut all: Vec<&str> = self.acts.iter().filter(|act| wanted(act.fate)).map(|act| act.what.as_str()).collect();
            all.dedup();
            let skipped = all.len().saturating_sub(6);
            let list = all[skipped..].join("; ");
            if skipped > 0 { format!("mais {skipped} passos antes; {list}") } else { list }
        };
        let said = |start: &str, list: String| (!list.is_empty()).then(|| format!("{start}: {list}."));
        let parts = [
            said("Fiz", list(|fate| fate == Some(Fate::Seen))),
            said("Fiz, sem ver o efeito", list(|fate| fate == Some(Fate::Ran))),
            said("Não consegui confirmar isto", list(|fate| matches!(fate, None | Some(Fate::Unknown)))),
            said("Não fiz", list(|fate| fate == Some(Fate::Refused))),
        ];
        Some(parts.into_iter().flatten().collect::<Vec<_>>().join(" ")).filter(|line| !line.is_empty())
    }

    /// The answer when something may have happened and nobody knows. It never says that it did not.
    pub fn in_doubt(&self) -> Option<String> {
        let act = self.acts.iter().find(|act| matches!(act.fate, None | Some(Fate::Unknown)))?;
        let why = act.why.map(|why| format!(" Motivo: {why}.")).unwrap_or_default();
        Some(format!("Não consegui confirmar isto: {}.{why} Confira na tela.", act.what))
    }

    /// Everything so far for a model that was not there, in order and in the words of the Dive. Empty
    /// when nothing was tried.
    pub fn story(&self) -> String {
        let line = |(i, act): (usize, &Act)| format!("{}. {}: {}\n", i + 1, act.what, act.fate.unwrap_or(Fate::Unknown).in_story());
        self.acts.iter().enumerate().map(line).collect()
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

const OTHER_WINDOW: &str = "another window is active now: ";

/// What the screen says of a press, from the line of `Scene::change_since`. Only the changes listed
/// here count: an app that does not describe its screen tells nothing, and neither does the focus.
pub fn fate_of_change(changed: &str) -> Fate {
    const SEEN: [&str; 4] = [OTHER_WINDOW, "the page changed from ", "appeared: ", "went away: "];
    if SEEN.iter().any(|beginning| changed.starts_with(beginning)) { Fate::Seen } else { Fate::Ran }
}

/// What a finished scroll says of itself. The end of the page is an answer too.
pub fn fate_of_scroll(line: &str) -> Fate {
    let measured = line.strip_prefix("scrolled ").and_then(|rest| rest.split_once(' ')).is_some_and(|(_, far)| far.starts_with(|c: char| c.is_ascii_digit()));
    if measured || line.starts_with("nothing moved") { Fate::Seen } else { Fate::Ran }
}

/// Whether the user asked for something to be done, from their own words alone. Only a plain question
/// says no: "que horas são?". One that names an act, or asks whether the Dive can, is a request:
/// "Você pode enviar o relatório?". So is anything in doubt.
pub fn asks_to_act(prompt: &str) -> bool {
    const ASKS: &[&str] = &[
        "que", "qual", "quais", "quem", "quando", "onde", "quanto", "quanta", "quantos", "quantas", "como", "cade", "porque", "por que", "o que", "a que", "de que",
        "de quem", "em que", "what", "which", "who", "when", "where", "how", "why",
    ];
    // "Você consegue...", "dá para..."
    const CAN: &[&str] = &["pode", "poderia", "podia", "podes", "consegue", "conseguiria", "da pra", "da para", "tem como", "daria", "quer", "queria", "can you", "could you", "would you", "will you", "please"];
    /// What an act begins with. The ending tells it from a thing: "apaga", and not "página".
    const ACTS: &[&str] = &[
        "abr", "aceit", "acion", "acrescent", "adicion", "agend", "ajust", "alter", "anex", "apag", "apert", "aplic", "apliqu", "arquiv", "arrast", "arrum", "assin", "ativ",
        "atualiz", "aument", "avis", "baix", "bloque", "bloquei", "bot", "busc", "busqu", "cancel", "clic", "cliqu", "coloc", "coloqu", "col", "compartilh", "complet", "compr",
        "conect", "confirm", "convert", "copi", "corrig", "corrij", "cort", "cri", "delet", "desativ", "descart", "desconect", "desfaz", "desfac", "deslig", "desligu",
        "desmarc", "desmarqu", "digit", "diminu", "divid", "duplic", "dupliqu", "edit", "encaminh", "encerr", "entr", "envi", "escrev", "esvazi", "exclu", "execut", "export",
        "faz", "fac", "fech", "finaliz", "foc", "foqu", "ger", "grav", "import", "inici", "inser", "insir", "instal", "junt", "lanc", "lig", "ligu", "limp", "mand", "marc",
        "marqu", "maximiz", "mex", "minimiz", "mov", "mud", "naveg", "navegu", "organiz", "pag", "pagu", "paus", "pesquis", "poe", "ponh", "post", "preench", "public",
        "publiqu", "pul", "reabr", "recarreg", "recarregu", "reinici", "remov", "renome", "renomei", "repit", "repet", "reserv", "respond", "restaur", "retir", "rol", "rod", "salv",
        "selecion", "silenci", "sub", "substitu", "tir", "toc", "toqu", "traz", "trag", "troc", "troqu", "us", "vend", "volt",
    ];
    const ENDS: &[&str] = &["", "a", "e", "o", "i", "ar", "er", "ir", "em", "am", "ando", "endo", "indo", "asse", "esse", "isse", "aria", "eria", "iria"];
    const IN_ENGLISH: &[&str] = &[
        "add", "archive", "book", "buy", "cancel", "change", "click", "close", "copy", "create", "delete", "download", "drag", "edit", "erase", "fill", "go", "install", "launch", "make", "move",
        "mute", "open", "order", "paste", "pay", "play", "post", "press", "publish", "put", "remove", "rename", "reply", "run", "save", "scroll", "send", "set", "share", "start", "stop", "submit",
        "switch", "turn", "type", "uninstall", "update", "upload", "write",
    ];
    let plain: String = prompt.to_lowercase().chars().map(without_accent).collect();
    let plain = plain.trim();
    // "Que horas são? Depois bloqueia a tela": only one sentence can be only a question.
    let body = plain.trim_end_matches(['?', '!', '.', ' ']);
    let one = !body.contains(['?', '!', ';', '\n', ':']) && !body.contains(". ");
    let words: Vec<&str> = body.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let text = format!(" {} ", words.join(" "));
    // A voice leaves the mark out, and "quando terminar, avisa" is no question.
    let asks = plain.ends_with('?') || !body.contains(',') && ASKS.iter().any(|w| text.starts_with(&format!(" {w} ")));
    let can = CAN.iter().any(|w| text.contains(&format!(" {w} ")));
    let act = |word: &&str| IN_ENGLISH.contains(word) || ACTS.iter().any(|act| word.strip_prefix(act).is_some_and(|end| ENDS.contains(&end)));
    !(one && asks) || can || words.iter().any(act)
}

fn without_accent(c: char) -> char {
    match c {
        'á' | 'à' | 'â' | 'ã' => 'a',
        'é' | 'ê' => 'e',
        'í' => 'i',
        'ó' | 'ô' | 'õ' => 'o',
        'ú' | 'ü' => 'u',
        'ç' => 'c',
        other => other,
    }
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
    }

    #[test]
    fn a_later_look_settles_only_the_last_press() {
        let page = "the page changed from \"A\" to \"B\"";
        let window = "another window is active now: \"B\"";
        for kind in PRESSES {
            let only_window = matches!(kind, Kind::Open | Kind::Window);
            for (changed, settles) in [(page, !only_window), (window, true), ("nothing changed in the element list", false), ("unknown: this app does not describe its screen", false)] {
                let mut late = of(&[(kind, Some(Fate::Ran))]);
                assert!(late.is_awaited());
                assert_eq!((late.settle(changed), late.standing() == Fate::Seen), (settles, settles), "{kind:?} {changed}");
            }
            // only what ran can be seen later, and a scroll behind it may be what changed the page
            for acts in [&[(kind, Some(Fate::Unknown))][..], &[(kind, None)], &[(kind, Some(Fate::Refused))], &[(kind, Some(Fate::Ran)), (Kind::Scroll, Some(Fate::Ran))]] {
                let mut other = of(acts);
                let stood = other.standing();
                assert!(!other.is_awaited() && !other.settle(window));
                assert_eq!(other.standing(), stood);
            }
        }
    }

    #[test]
    fn what_was_done_is_told_from_the_acts() {
        assert_eq!(Proof::default().line(), None);
        let mut proof = Proof::default();
        proof.add(Kind::Scroll, "rolar para baixo".into(), Fate::Nothing);
        assert_eq!((proof.line(), proof.in_doubt()), (None, None), "a try that sent nothing is made good by the next");
        proof.add(Kind::Scroll, "rolar para baixo".into(), Fate::Seen);
        assert_eq!(proof.line().unwrap(), "Fiz: rolar para baixo.");
        proof.add(Kind::Click, "clicar num ponto da tela".into(), Fate::Ran);
        proof.add(Kind::Click, "clicar em \"Excluir\"".into(), Fate::Refused);
        proof.begin(Kind::Key, "apertar \"Enter\"".into());
        assert_eq!(
            proof.line().unwrap(),
            "Fiz: rolar para baixo. Fiz, sem ver o efeito: clicar num ponto da tela. Não consegui confirmar isto: apertar \"Enter\". Não fiz: clicar em \"Excluir\"."
        );
        assert_eq!(proof.in_doubt().unwrap(), "Não consegui confirmar isto: apertar \"Enter\". Confira na tela.");
        proof.end(Fate::Unknown);
        proof.because("o app não respondeu");
        assert_eq!(proof.in_doubt().unwrap(), "Não consegui confirmar isto: apertar \"Enter\". Motivo: o app não respondeu. Confira na tela.");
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
        // R-VISTO: a name that begins like one of the sentences of the Dive, quoted by the Dive. The
        // quote comes first, so what is read is the kind of failure, and what went out still decides.
        for name in ["NOT done: ", "already done: ", "click needs ", "\\\" is covered by \\\"x", "scroll needs `dy`"] {
            let rule = format!("refused: {name:?} is only for the user");
            assert_eq!(fate_of_failure(&rule, false), Fate::Refused, "{rule}");
            assert_eq!(fate_of_failure(&format!("{name:?} is not visible on this window"), true), Fate::Unknown);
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
    fn a_plain_question_is_told_from_a_request() {
        for question in [
            "que horas são?", "Que horas são", "o que tem nessa tela?", "Qual é o título da página?", "onde fica o botão?", "quantas mensagens novas eu tenho?",
            "O Firefox está aberto?", "quem escreveu esse texto?", "What time is it?", "por que a página está vermelha?", "Quanto custa a passagem mais barata?",
        ] {
            assert!(!asks_to_act(question), "{question}");
        }
        for request in [
            "Você pode enviar o relatório?", "envia o relatório", "salva o rascunho", "exclui o arquivo", "dá pra tirar isso daí?", "consegue resolver isso?", "Que horas são? Depois tranca tudo",
            "quando terminar, chame a Ana", "que tal abrir o Firefox?", "como eu mando isso para a Ana?", "Can you send it?", "could the file be deleted? delete it", "manda", "", "?",
            "O arquivo sumiu. Recupera?", "o que acha de fechá-lo?", "por que você não aperta Enter?", "qual botão? clique nele",
        ] {
            // an empty request has nothing in it that asks
            assert_eq!(asks_to_act(request), request != "?", "{request}");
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
