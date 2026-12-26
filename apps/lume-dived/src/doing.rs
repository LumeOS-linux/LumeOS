// SPDX-License-Identifier: GPL-3.0-or-later
//! The one line of the pill that says what goes on right now, and at the end what was done and what was not. It is in the
//! user's language and never holds what is typed. What the model says of its own steps goes through [`phrase`].

use std::sync::Arc;

use lume_dive_core::protocol::{ClientRequest, DaemonEvent, StepEntry};
use tokio::sync::Mutex;

use crate::actions::Step;
use crate::daemon::{SharedState, element_of, host_of, key_words};
use crate::scene::Scene;

/// The kinds of a [`StepEntry`] for the pill. It counts the seconds of a wait by itself. An empty one of the last two takes away
/// what was there.
pub(crate) const DOING: &str = "doing";
pub(crate) const WAIT: &str = "wait";
pub(crate) const PHRASE: &str = "phrase";
pub(crate) const NEXT: &str = "next";

pub(crate) const FOR_THE_MODEL: &str = "Esperando a IA";
pub(crate) const FOR_THE_PAGE: &str = "Esperando a página";
pub(crate) const LOOKS: &str = "Olhando a tela";
/// Said also when nobody knows whether there was one, as right after the Dive comes on.
pub(crate) const FOR_THE_PRIVATE: &str = "Esperando janelas privadas saírem da tela";

const MOST_WORDS: usize = 8;
const MOST_LETTERS: usize = 60;

/// Whether it is told as what goes on, or as what comes next and what was done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum As {
    Now,
    Act,
}

/// A name of the page, cut short and on one line.
pub(crate) fn name(raw: &str) -> Option<String> {
    let safe = crate::proof::of_the_page(raw);
    let safe = safe.trim_matches('"').trim();
    let mut short: String = safe.chars().take(24).collect();
    if safe.chars().count() > 24 {
        short = format!("{}…", short.trim_end());
    }
    (!short.is_empty()).then_some(short)
}

/// A step in the user's words, with the name of what it is for. Of a text only that it is typed.
pub(crate) fn of(step: &Step, scene: &Scene, way: As) -> String {
    let says = |now: &str, act: &str| if way == As::Now { now.to_string() } else { act.to_string() };
    let target = |at: &crate::actions::Target| element_of(at, scene).map(|e| e.name.as_str()).or(at.name.as_deref()).or(at.text.as_deref()).and_then(name);
    let on = |now: &str, act: &str, at, else_now: &str, else_act: &str| match target(at) {
        Some(name) => format!("{} {name}", says(now, act)),
        None => says(else_now, else_act),
    };
    match step {
        Step::Click { at, .. } => on("Clicando em", "clicar em", at, "Clicando na tela", "clicar na tela"),
        Step::Hover { at } => on("Apontando para", "apontar para", at, "Movendo o ponteiro", "mover o ponteiro"),
        Step::Scroll { .. } => says("Rolando a página", "rolar a página"),
        Step::Type { at, .. } => on("Digitando em", "digitar em", at, "Digitando…", "digitar o texto"),
        Step::Keys { keys } => match key_words(keys) {
            Some(keys) => format!("{} {}", says("Apertando", "apertar"), keys.trim_matches(|c: char| !c.is_alphanumeric())),
            None => says("Apertando uma tecla", "apertar uma tecla"),
        },
    }
}

/// What the model says of its steps, when it may be shown: short, on one line, no claim that something is done, and nothing of
/// what the steps type.
pub(crate) fn phrase(raw: &str, steps: &[Step], secret: bool) -> Option<String> {
    const CLAIMS: &[&str] = &["pronto", "pronta", "feito", "feita", "concluido", "concluida", "enviado", "enviada", "salvo", "salva", "terminado", "terminada", "done", "sent", "saved", "finished"];
    let line = crate::proof::of_the_page(raw);
    let line = line.trim_matches('"').trim().trim_end_matches('.');
    let words = |text: &str| crate::router::normalize_pt(text).split(' ').filter(|word| !word.is_empty()).map(String::from).collect::<Vec<_>>();
    let said = words(line);
    // "Enviei", "cliquei": of the past only the Dive speaks.
    let claims = said.iter().any(|word| CLAIMS.contains(&word.as_str()) || word.len() > 4 && word.ends_with("ei"));
    let typed = steps.iter().filter_map(|step| if let Step::Type { text, .. } = step { Some(words(text)) } else { None });
    let repeats = typed.flatten().any(|word| (word.chars().count() > 3 || word.chars().any(|c| c.is_ascii_digit())) && said.contains(&word));
    if said.is_empty() || secret || claims || repeats {
        return None;
    }
    let all: Vec<&str> = line.split_whitespace().collect();
    let mut short = all.iter().take(MOST_WORDS).copied().collect::<Vec<_>>().join(" ");
    let cut = all.len() > MOST_WORDS || short.chars().count() > MOST_LETTERS;
    short = short.chars().take(MOST_LETTERS).collect();
    Some(if cut { format!("{}…", short.trim_end()) } else { short })
}

/// Only of a request of the user: what a program outside does is not told as theirs.
fn sends(st: &SharedState, kind: &str, detail: String) {
    if !st.turn_open {
        return;
    }
    let _ = st.events_tx.send(DaemonEvent::StepLog { step: StepEntry { kind: kind.into(), detail } });
}

/// What a tool of the slower model does, but the steps, which tell of themselves one by one. Now, and for the end.
pub(crate) fn of_a_tool(req: &ClientRequest) -> Option<(String, Option<String>)> {
    Some(match req {
        ClientRequest::McpContext { .. } | ClientRequest::McpCapture { .. } => (LOOKS.into(), None),
        ClientRequest::McpWindowAction { .. } => ("Mexendo na janela".into(), Some("mexer na janela".into())),
        ClientRequest::McpOpen { url, app, .. } => {
            let (now, act) = opens(app.as_deref(), url.as_deref());
            (now, Some(act))
        }
        _ => return None,
    })
}

/// Of an address only its host.
pub(crate) fn opens(app: Option<&str>, url: Option<&str>) -> (String, String) {
    let host = url.map(host_of);
    let what = host.as_deref().map(|host| host.trim_start_matches("www.")).or(app).and_then(name).unwrap_or_else(|| "o programa".into());
    (format!("Abrindo {what}"), format!("abrir {what}"))
}

pub(crate) async fn now(shared: &Arc<Mutex<SharedState>>, line: String) {
    let st = shared.lock().await;
    sends(&st, DOING, line);
    sends(&st, NEXT, String::new());
}

/// Shows step `i` and the one after it.
pub(crate) async fn step(shared: &Arc<Mutex<SharedState>>, steps: &[Step], i: usize, scene: &Scene) {
    let next = steps.get(i + 1).map(|next| of(next, scene, As::Act));
    let next = next.or_else(|| matches!(steps[i], Step::Type { submit: true, .. }).then(|| "apertar Enter".into()));
    let st = shared.lock().await;
    sends(&st, DOING, of(&steps[i], scene, As::Now));
    sends(&st, NEXT, next.unwrap_or_default());
}

pub(crate) async fn waits(shared: &Arc<Mutex<SharedState>>, line: &str) {
    let st = shared.lock().await;
    sends(&st, WAIT, line.into());
    sends(&st, NEXT, String::new());
}

/// What the model says of `steps`, or nothing.
pub(crate) async fn says(shared: &Arc<Mutex<SharedState>>, raw: Option<&str>, steps: &[Step]) {
    let mut st = shared.lock().await;
    let secret = st.wm_state.windows.iter().filter(|w| w.focused).any(|w| crate::risk::tells_of_a_password(&st.asked, &w.app_id, &w.title));
    let line = raw.and_then(|raw| phrase(raw, steps, secret)).unwrap_or_default();
    st.way.step(&line);
    sends(&st, PHRASE, line);
}

/// What a request with tools did, in order, for its last word: the model may tell only a part of it.
#[derive(Debug, Default)]
pub(crate) struct Deeds {
    done: Vec<String>,
    /// What failed since the last thing that ran: before that another way was found.
    failed: Vec<String>,
    /// The texts that were typed, which nothing keeps after the request. See `trace::told`.
    pub(crate) typed: Vec<String>,
}

impl Deeds {
    pub(crate) fn did(&mut self, what: String) {
        self.failed.clear();
        self.done.push(what);
    }

    pub(crate) fn failed(&mut self, what: String) {
        if !self.failed.contains(&what) {
            self.failed.push(what);
        }
    }

    /// The steps of one batch, of which the first `ran` ran. Scrolls that follow each other are one.
    pub(crate) fn batch(&mut self, mut words: Vec<String>, ran: usize) {
        words.dedup_by(|a, b| a == b && a.starts_with("rolar"));
        for (i, what) in words.into_iter().enumerate() {
            if i < ran { self.did(what) } else { self.failed(what) }
        }
    }

    pub(crate) fn line(&self) -> Option<String> {
        const MOST: usize = 4;
        let list = |all: &[String]| {
            let mut all: Vec<&str> = all.iter().map(String::as_str).collect();
            all.dedup();
            let skipped = all.len().saturating_sub(MOST);
            let list = all[skipped..].join("; ");
            if skipped > 0 { format!("mais {skipped} passos antes; {list}") } else { list }
        };
        let did = (!self.done.is_empty()).then(|| format!("Fiz: {}.", list(&self.done)));
        let left = (!self.failed.is_empty()).then(|| format!("Não fiz: {}.", list(&self.failed)));
        Some([did, left].into_iter().flatten().collect::<Vec<_>>().join(" ")).filter(|line| !line.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::actions::parse_step;

    fn steps(raw: serde_json::Value) -> Vec<Step> {
        raw.as_array().unwrap().iter().map(|step| parse_step(step).unwrap()).collect()
    }

    #[test]
    fn each_kind_of_step_has_a_line_and_none_has_the_text() {
        let scene = Scene::empty(1, None, "");
        for (raw, now, act) in [
            (json!({ "type": "click", "target": "Inserir" }), "Clicando em Inserir", "clicar em Inserir"),
            (json!({ "type": "click", "x": 5, "y": 5 }), "Clicando na tela", "clicar na tela"),
            (json!({ "type": "hover", "target": "Ajuda" }), "Apontando para Ajuda", "apontar para Ajuda"),
            (json!({ "type": "scroll", "dy": 300 }), "Rolando a página", "rolar a página"),
            (json!({ "type": "type_text", "text": "hunter2" }), "Digitando…", "digitar o texto"),
            (json!({ "type": "type_text", "target": "Senha", "text": "hunter2" }), "Digitando em Senha", "digitar em Senha"),
            (json!({ "type": "key", "key": "Enter" }), "Apertando Enter", "apertar Enter"),
            // a letter may be a part of a password
            (json!({ "type": "key", "key": "h" }), "Apertando uma tecla", "apertar uma tecla"),
        ] {
            let step = parse_step(&raw).unwrap();
            assert_eq!((of(&step, &scene, As::Now).as_str(), of(&step, &scene, As::Act).as_str()), (now, act), "{raw}");
        }
        let long = parse_step(&json!({ "type": "click", "target": "Um botão com um nome comprido demais\npara uma linha" })).unwrap();
        let line = of(&long, &scene, As::Now);
        assert!(line.ends_with('…') && !line.contains('\n') && line.chars().count() < 40, "{line}");
    }

    #[test]
    fn what_the_model_says_is_short_and_claims_nothing() {
        let types = steps(json!([{ "type": "type_text", "text": "maria 2024 hunter2" }]));
        for (raw, shown) in [
            ("Abrindo o quadro para desenhar", Some("Abrindo o quadro para desenhar")),
            ("Escrevendo o nome.", Some("Escrevendo o nome")),
            ("um dois três quatro cinco seis sete oito nove dez", Some("um dois três quatro cinco seis sete oito…")),
            ("  ", None),
            ("Pronto, enviei a mensagem", None),
            ("Cliquei em salvar", None),
            ("Digitando hunter2 no campo", None),
            ("Escrevendo Maria", None),
        ] {
            assert_eq!(phrase(raw, &types, false).as_deref(), shown, "{raw}");
        }
        assert_eq!(phrase("Entrando na conta", &types, true), None, "nothing of a password");
        assert!(!phrase("linha um\nlinha dois", &[], false).unwrap().contains('\n'));
    }

    #[test]
    fn a_tool_of_the_slower_model_has_a_line_too() {
        let open = |app: Option<&str>, url: Option<&str>| ClientRequest::McpOpen { url: url.map(Into::into), app: app.map(Into::into), args: vec![] };
        for (req, now, act) in [
            (ClientRequest::McpContext { include_a11y: true }, "Olhando a tela", None),
            (ClientRequest::McpCapture { window_id: None, max_dim: None }, "Olhando a tela", None),
            (open(Some("Excalidraw"), None), "Abrindo Excalidraw", Some("abrir Excalidraw")),
            // of an address only its host: the rest may hold a key
            (open(Some("chrome"), Some("https://www.excalidraw.com/#room=segredo")), "Abrindo excalidraw.com", Some("abrir excalidraw.com")),
        ] {
            assert_eq!(of_a_tool(&req), Some((now.into(), act.map(String::from))), "{req:?}");
        }
        assert_eq!(of_a_tool(&ClientRequest::McpSteps { steps: vec![], reason: None, coord_space: None }), None);
    }

    #[test]
    fn the_end_says_what_was_done_and_what_was_not() {
        let mut deeds = Deeds::default();
        assert_eq!(deeds.line(), None);
        deeds.did("abrir o Excalidraw".into());
        deeds.batch(vec!["clicar em Retângulo".into(), "clicar em Inserir".into()], 1);
        assert_eq!(deeds.line().unwrap(), "Fiz: abrir o Excalidraw; clicar em Retângulo. Não fiz: clicar em Inserir.");
        // another way was found
        deeds.did("clicar em Mais".into());
        assert_eq!(deeds.line().unwrap(), "Fiz: abrir o Excalidraw; clicar em Retângulo; clicar em Mais.");
        for i in 0..6 {
            deeds.did(format!("passo {i}"));
        }
        assert!(deeds.line().unwrap().starts_with("Fiz: mais 5 passos antes; passo 2;"), "{:?}", deeds.line());
        let mut nothing = Deeds::default();
        nothing.failed("clicar em Salvar".into());
        assert_eq!(nothing.line().unwrap(), "Não fiz: clicar em Salvar.");
    }
}
