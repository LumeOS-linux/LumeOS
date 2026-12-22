// SPDX-License-Identifier: GPL-3.0-or-later
//! 3-tier Skydive-speed execution router:
//! - **Tier 0 (Reflex, <30 ms, zero LLM):** unambiguous direct physical desktop commands:
//!   - Instant open/focus app (using user's spoken `app_aliases` like `graphee, grafi -> asterly-graphee`)
//!   - Scroll down/up/top/bottom
//!   - Browser & window shortcuts (back, forward, reload, new tab, close tab, fullscreen, minimize,
//!     close window, enter, copy, paste, undo)
//!   - Only when the whole request is one of these: any word left over goes to the model, which can ask.
//! - **Tier 1 (Fast Vision/Action):** pre-warmed worker (~1.9s on Claude Haiku inline vision) for
//!   direct UI clicks, typing, browsing, and visual interactions.
//! - **Tier 2 (Deep Planner):** a more capable model that works through Dive's own MCP tools, for
//!   diagrams, comparisons and multi-step workflows.

use lume_dive_core::config::AppAlias;
use lume_wm::DiveInputOp;
use serde_json::{Value, json};

/// Execution tier selected for an incoming user prompt.
#[derive(Debug, Clone, PartialEq)]
pub enum RouteDecision {
    /// Execute immediately in Rust (<30 ms) without waiting for an LLM turn.
    Reflex(ReflexAction),
    /// Fast low-effort vision/action model on the pre-warmed persistent worker.
    Fast { reason: &'static str },
    /// Deep reasoning/planning model (`effort: medium`, full MCPs enabled).
    Deep { reason: &'static str },
}

#[derive(Debug, Clone, PartialEq)]
pub enum ReflexAction {
    Input {
        /// Whether to click the focused window center first so keyboard/scroll reaches it.
        focus_click: bool,
        ops: Vec<DiveInputOp>,
        badge: String,
        reply: String,
    },
    /// Steps for [`crate::actions::run_steps`].
    Steps { steps: Vec<Value>, badge: String, reply: String },
    /// Open or focus an app directly in <20 ms (checks open windows first, else spawns binary).
    OpenOrFocusApp {
        display_name: String,
        command: String,
        match_tokens: Vec<String>,
        reply: String,
    },
    /// Direct compositor window action on the currently focused window.
    FocusedWindow {
        kind: FocusedWindowKind,
        badge: String,
        reply: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusedWindowKind {
    ToggleFullscreen,
    Minimize,
    Close,
}

/// Classifies a prompt into Tier 0 (Reflex), Tier 1 (Fast), or Tier 2 (Deep) in <1 ms.
pub fn route_prompt(prompt: &str, act_mode: bool, aliases: &[AppAlias]) -> RouteDecision {
    let trimmed = prompt.trim();
    let lower = normalize_pt(trimmed);

    // Tier 0: unambiguous single-intent physical reflex commands (Act mode only).
    if act_mode && let Some(reflex) = match_reflex(trimmed, aliases) {
        return RouteDecision::Reflex(reflex);
    }

    // Tier 2: complex planning, diagramming, external company/KB research, code, or multi-step workflows.
    let deep_keywords = [
        "excalidraw",
        "diagrama",
        "esquema",
        "fluxograma",
        "arquitetura",
        "integracoes",
        "integracao",
        "vfr",
        "omni",
        "jira",
        "movidesk",
        "pipedrive",
        "whatsapp",
        "email",
        "outlook",
        "planilha",
        "apresentacao",
        "slide",
        "compara",
        "comparar",
        "compare",
        "analisa",
        "analise",
        "analisar",
        "planeja",
        "planejar",
        "projeto",
        "resumo detalhado",
        "resuma",
        "escreve um",
        "escreva um",
        "monte um",
        "monta um",
        "crie um",
        "cria um",
        "desenhe um",
        "desenha um",
        "explica como",
        "explique como",
        "refatora",
        "debuga",
        "investiga",
    ];

    // These name what the request is about, not how hard it is: copying a code is not writing one.
    let work_nouns = ["relatorio", "documento", "codigo"];
    let heavy_noun = work_nouns.iter().any(|kw| lower.contains(kw)) && !only_handles_things(trimmed);

    if heavy_noun || deep_keywords.iter().any(|kw| lower.contains(kw)) {
        return RouteDecision::Deep {
            reason: "complex planning / diagramming / external knowledge",
        };
    }

    // Multi-step sequential phrasing or long instructions also escalate to Deep.
    let word_count = lower.split_whitespace().count();
    let multi_step = (lower.contains("primeiro") && lower.contains("depois"))
        || (lower.contains("depois") && lower.contains("entao"))
        || lower.contains("passo a passo");
    if word_count >= 26 || multi_step {
        return RouteDecision::Deep {
            reason: "multi-step instruction",
        };
    }

    RouteDecision::Fast {
        reason: "direct desktop action / browsing",
    }
}

/// Whether every part of the request starts with a verb that only moves, opens or saves something that exists.
/// Any other verb keeps the request where it was.
fn only_handles_things(prompt: &str) -> bool {
    const HANDLING: &[&str] = &[
        "abre", "abra", "abrir", "fecha", "feche", "fechar", "copia", "copie", "copiar", "cola", "cole", "colar",
        "pega", "pegue", "pegar", "baixa", "baixe", "baixar", "salva", "salve", "salvar", "exporta", "exporte",
        "exportar", "imprime", "imprima", "imprimir", "desfaz", "desfaca", "desfazer",
    ];
    let handles = |part: &[&str]| part.first().is_none_or(|w| HANDLING.contains(w));
    prompt.split([',', ';', ':', '.', '!', '?', '\n']).map(normalize_pt).filter(|c| !c.is_empty()).all(|clause| {
        let words: Vec<&str> = clause.split_whitespace().collect();
        // "copia o código para corrigir o erro", "abre o documento que..." ask for more than handling.
        let has_purpose = words.contains(&"que")
            || words.windows(2).any(|w| matches!(w[0], "para" | "pra") && (w[1].ends_with('r') || w[1] == "eu"));
        !has_purpose && strip_courtesy(&words).split(|w| matches!(*w, "e" | "depois")).all(handles)
    })
}

/// A Tier 0 reflex acts before anyone can object, so it needs the WHOLE request to be one known command:
/// every word has to be accounted for by [`Command::parse`] and by one phrase below. A word that no phrase
/// explains (a negation, a question word, another target, a second request) sends the prompt to the model.
/// Never match on "contains" here.
fn match_reflex(prompt: &str, aliases: &[AppAlias]) -> Option<ReflexAction> {
    let command = Command::parse(prompt)?;
    let words: Vec<&str> = command.words.iter().map(String::as_str).collect();
    // "pode fechar a aba" asks for it; "pode fecha a aba" or "pode enter" is something else.
    if command.permitted && !(words[0].ends_with('r') && words[0] != "enter") {
        return None;
    }
    match_app_launch_reflex(&words, aliases)
        .or_else(|| match_scroll_reflex(&words))
        .or_else(|| match_shortcut_reflex(&words))
}

/// One request, without its courtesy ("por favor", "obrigado") and its leading "pode".
struct Command {
    /// Lowercase, no accents, never empty.
    words: Vec<String>,
    /// The request came as "pode <infinitive>".
    permitted: bool,
}

impl Command {
    /// None when the text is a question, trails off, quotes something or holds more than one clause.
    fn parse(prompt: &str) -> Option<Self> {
        let chars: Vec<char> = prompt.trim().chars().collect();
        let mut text = String::with_capacity(prompt.len());
        for (i, &ch) in chars.iter().enumerate() {
            let prev = i.checked_sub(1).map(|p| chars[p]);
            let next = chars.get(i + 1).copied();
            let inside_word = prev.is_some_and(char::is_alphanumeric) && next.is_some_and(char::is_alphanumeric);
            match ch {
                c if c.is_alphanumeric() => text.push(fold_pt(c)),
                // "fecha a aba..." was cut short: the rest could change the target.
                '.' if next == Some('.') => return None,
                '.' | '-' | '\'' if inside_word => text.push(' '),
                '\n' | ',' | '.' | '!' | ';' | ':' | '-' => text.push('\n'),
                c if c.is_whitespace() => text.push(' '),
                _ => return None,
            }
        }

        let mut clauses = text.split('\n').filter_map(|clause| {
            let words: Vec<&str> = clause.split_whitespace().collect();
            let words = strip_courtesy(&words);
            (!words.is_empty()).then(|| words.to_vec())
        });
        let clause = clauses.next()?;
        if clauses.next().is_some() {
            return None;
        }
        let (permitted, words) = match clause.split_first() {
            Some((&"pode", rest)) => (true, strip_courtesy(rest)),
            _ => (false, clause.as_slice()),
        };
        (!words.is_empty()).then(|| Self { words: words.iter().map(|w| (*w).to_string()).collect(), permitted })
    }
}

/// Drops the courtesy around a clause. In the middle of one it stays, and no phrase explains it.
fn strip_courtesy<'a, 'b>(mut words: &'a [&'b str]) -> &'a [&'b str] {
    const COURTESY: &[&[&str]] = &[
        &["por", "favor"],
        &["por", "gentileza"],
        &["se", "faz", "favor"],
        &["faz", "favor"],
        &["faca", "favor"],
        &["please"],
        &["obrigado"],
        &["obrigada"],
    ];
    while let Some(rest) =
        COURTESY.iter().find_map(|c| words.strip_prefix(*c).or_else(|| words.strip_suffix(*c)))
    {
        words = rest;
    }
    words
}

/// Whether `phrase` explains all of `words`. In a phrase, `a|b` is a choice and `[...]` is optional.
fn says(phrase: &str, words: &[&str]) -> bool {
    fn walk(phrase: &[&str], words: &[&str]) -> bool {
        let Some((&first, rest)) = phrase.split_first() else {
            return words.is_empty();
        };
        if first == "[" {
            let mut depth = 1;
            let close = rest.iter().position(|t| {
                depth += i32::from(*t == "[") - i32::from(*t == "]");
                depth == 0
            });
            let Some(end) = close else {
                return false;
            };
            let with: Vec<&str> = rest[..end].iter().chain(&rest[end + 1..]).copied().collect();
            return walk(&with, words) || walk(&rest[end + 1..], words);
        }
        words.split_first().is_some_and(|(word, words)| first.split('|').any(|f| f == *word) && walk(rest, words))
    }
    let spaced = phrase.replace('[', "[ ").replace(']', " ]");
    walk(&spaced.split_whitespace().collect::<Vec<_>>(), words)
}

fn says_any(phrases: &[&str], words: &[&str]) -> bool {
    phrases.iter().any(|p| says(p, words))
}

/// "desce", "rola até o fim", "volta devagar pro topo". The page is the only thing these scroll: a list, a
/// sidebar or a volume is another target. The verb and the destination have to agree ("sobe até o fim" does not).
fn match_scroll_reflex(words: &[&str]) -> Option<ReflexAction> {
    const DOWN: &[&str] = &[
        "desce|desca|descer [a pagina|tela] [mais] [pra|para baixo]",
        "rola|role|rolar|scroll|scrolla|scrollar [a pagina|tela] [mais] [pra|para] baixo",
        "scroll down",
    ];
    const UP: &[&str] = &[
        "sobe|suba|subir [a pagina|tela] [mais] [pra|para cima]",
        "rola|role|rolar|scroll|scrolla|scrollar [a pagina|tela] [mais] [pra|para] cima",
        "scroll up",
    ];
    const BOTTOM: &[&str] = &[
        "desce|desca|descer|rola|role|rolar|scroll|scrolla|scrollar [a pagina|tela] [pra|para baixo] \
         ate|pro|pra|para|ao [o] fim|final [da|dessa|desta pagina|tela]",
        "desce|desca|descer [a pagina|tela] tudo",
        "vai|ir ate|pro|pra|para|ao [o] fim|final da|dessa|desta pagina",
        "scroll to [the] bottom|end",
    ];
    // "início" and "começo" alone can be the home page or the start of a video; "topo" cannot.
    const TOP: &[&str] = &[
        "sobe|suba|subir|rola|role|rolar|scroll|scrolla|scrollar [a pagina|tela] [pra|para cima] \
         ate|pro|pra|para|ao [o] topo|inicio|comeco [da|dessa|desta pagina|tela]",
        "sobe|suba|subir [a pagina|tela] tudo",
        "vai|ir|volta|volte|voltar ate|pro|pra|para|ao [o] topo [da|dessa|desta pagina]",
        "vai|ir|volta|volte|voltar ate|pro|pra|para|ao [o] inicio|comeco da|dessa|desta pagina",
        "scroll to [the] top",
    ];

    let (mut words, slow) = strip_slowly(words);
    // "vai rolando até o fim"
    if let ["vai", gerund, ..] = words.as_slice() {
        let verb = match *gerund {
            "rolando" => Some("rola"),
            "descendo" => Some("desce"),
            "subindo" => Some("sobe"),
            _ => None,
        };
        if let Some(verb) = verb {
            words.splice(..2, [verb]);
        }
    }

    let (target, badge, reply) = if says_any(DOWN, &words) {
        (json!({ "dy": 650 }), "Scrolling down", "Rolei para baixo.")
    } else if says_any(UP, &words) {
        (json!({ "dy": -650 }), "Scrolling up", "Rolei para cima.")
    } else if says_any(BOTTOM, &words) {
        (json!({ "to": "end" }), "Scroll to bottom", "Cheguei ao final.")
    } else if says_any(TOP, &words) {
        (json!({ "to": "start" }), "Scroll to top", "Voltei ao topo.")
    } else {
        return None;
    };
    let mut step = target;
    step["type"] = json!("scroll");
    step["speed"] = json!(if slow { "slow" } else { "normal" });
    Some(ReflexAction::Steps { steps: vec![step], badge: badge.into(), reply: reply.into() })
}

/// Takes "devagar" and its synonyms out of a scroll request, wherever they stand.
fn strip_slowly<'a>(words: &[&'a str]) -> (Vec<&'a str>, bool) {
    const SLOWLY: &[&[&str]] = &[
        &["mais", "devagar"],
        &["bem", "devagar"],
        &["aos", "poucos"],
        &["devagar"],
        &["devagarinho"],
        &["lentamente"],
        &["lento"],
        &["slowly"],
    ];
    let mut kept = Vec::with_capacity(words.len());
    let mut rest = words;
    let mut slow = false;
    while let Some((&word, tail)) = rest.split_first() {
        if let Some(after) = SLOWLY.iter().find_map(|s| rest.strip_prefix(*s)) {
            slow = true;
            rest = after;
        } else {
            kept.push(word);
            rest = tail;
        }
    }
    (kept, slow)
}

/// Browser, keyboard and window shortcuts. They hit whatever has the focus, so the phrase names the thing it
/// acts on whenever the verb alone has another reading: "volta", "avança", "confirma" and "atualiza" do not
/// say what, and "maximiza" is not fullscreen (the daemon has no maximize yet). All of those go to the model.
fn match_shortcut_reflex(words: &[&str]) -> Option<ReflexAction> {
    struct Shortcut {
        phrases: &'static [&'static str],
        keys: &'static [&'static str],
        badge: &'static str,
        reply: &'static str,
    }
    const SHORTCUTS: &[Shortcut] = &[
        Shortcut {
            phrases: &[
                "pagina anterior",
                "volta|volte|voltar [uma] pagina",
                "volta|volte|voltar pra|para|a [a] pagina anterior",
            ],
            keys: &["alt", "Left"],
            badge: "Back",
            reply: "Voltei.",
        },
        Shortcut {
            phrases: &["proxima pagina", "avanca|avance|avancar pra|para|a [a] proxima pagina"],
            keys: &["alt", "Right"],
            badge: "Forward",
            reply: "Avancei.",
        },
        Shortcut {
            phrases: &[
                "recarrega|recarregue|recarregar [[a|essa|esta] pagina]",
                "atualiza|atualize|atualizar [a|essa|esta] pagina",
                "refresh|reload [the|this page]",
            ],
            keys: &["ctrl", "r"],
            badge: "Reloading",
            reply: "Atualizei a página.",
        },
        Shortcut {
            phrases: &[
                "[abre|abra|abrir] [uma] nova aba",
                "abre|abra|abrir uma aba nova",
                "[open] [a] new tab",
            ],
            keys: &["ctrl", "t"],
            badge: "New tab",
            reply: "Abri uma nova aba.",
        },
        Shortcut {
            phrases: &["fecha|feche|fechar [a|essa|esta] aba", "close [the|this] tab"],
            keys: &["ctrl", "w"],
            badge: "Close tab",
            reply: "Fechei a aba.",
        },
        Shortcut {
            phrases: &["enter", "aperta|aperte|apertar [o] enter", "da|de|dar [um] enter"],
            keys: &["Return"],
            badge: "Enter",
            reply: "Pressionei Enter.",
        },
        Shortcut {
            phrases: &["copia|copie|copiar [isso]", "copy"],
            keys: &["ctrl", "c"],
            badge: "Copy",
            reply: "Copiado.",
        },
        Shortcut {
            phrases: &["cola|cole|colar [isso] [aqui]", "paste"],
            keys: &["ctrl", "v"],
            badge: "Paste",
            reply: "Colado.",
        },
        Shortcut {
            phrases: &["desfaz|desfaca|desfazer", "undo"],
            keys: &["ctrl", "z"],
            badge: "Undo",
            reply: "Desfeito.",
        },
    ];
    if let Some(s) = SHORTCUTS.iter().find(|s| says_any(s.phrases, words)) {
        return Some(ReflexAction::Input {
            focus_click: false,
            ops: vec![DiveInputOp::KeyCombo { keys: s.keys.iter().map(|k| (*k).to_string()).collect() }],
            badge: s.badge.into(),
            reply: s.reply.into(),
        });
    }

    let (kind, badge, reply) = if says_any(
        &["minimiza|minimize|minimizar [[a|essa|esta] janela]", "minimize [the|this] window"],
        words,
    ) {
        (FocusedWindowKind::Minimize, "Minimize", "Minimizei a janela.")
    } else if says_any(&["fecha|feche|fechar [a|essa|esta] janela", "close [the|this] window"], words) {
        (FocusedWindowKind::Close, "Close window", "Fechei a janela.")
    } else if says_any(&["tela cheia", "fullscreen"], words) {
        // A toggle: "coloca em tela cheia" asks for one direction, and on a fullscreen window this would leave it.
        (FocusedWindowKind::ToggleFullscreen, "Fullscreen", "Alternando tela cheia.")
    } else {
        return None;
    };
    Some(ReflexAction::FocusedWindow { kind, badge: badge.into(), reply: reply.into() })
}

/// "abre o graphee", "foca no firefox", "vai pro pyxis", "open chrome": an opening and then exactly an app name.
fn match_app_launch_reflex(words: &[&str], aliases: &[AppAlias]) -> Option<ReflexAction> {
    const OPENINGS: &[&str] = &[
        "abre|abra|abrir [o|a|os|as] [app]",
        "foca|foque|focar no|na|nos|nas",
        "vai|ir pro|pra|pros|pras|para [o|a|os|as]",
        "mostra|mostrar o",
        "open|focus|launch [the]",
    ];
    (1..words.len())
        .filter(|&i| says_any(OPENINGS, &words[..i]))
        .find_map(|i| app_named(&words[i..].join(" "), aliases))
}

fn app_named(target: &str, aliases: &[AppAlias]) -> Option<ReflexAction> {
    // 1. Check user's configured spoken pronunciation aliases first (e.g., `graphee, grafi -> asterly-graphee`)
    for alias in aliases {
        let matched = alias.spoken.split(',').any(|tok| {
            let norm = normalize_pt(tok);
            !norm.is_empty() && norm == target
        });
        if matched && !alias.command.trim().is_empty() {
            let cmd = alias.command.trim().to_string();
            let display = alias
                .spoken
                .split(',')
                .next()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(&cmd)
                .to_string();
            let mut match_tokens: Vec<String> = alias
                .spoken
                .split(',')
                .map(normalize_pt)
                .filter(|s| !s.is_empty())
                .collect();
            match_tokens.push(cmd.to_ascii_lowercase());
            return Some(ReflexAction::OpenOrFocusApp {
                reply: format!("Abrindo {display}."),
                display_name: display,
                command: cmd,
                match_tokens,
            });
        }
    }

    // 2. Built-in common desktop apps. "navegador" does not say which browser and "console" may be the
    //    browser's own, so neither is here.
    let builtin: Option<(&str, &str, &[&str])> = match target {
        "chrome" | "google chrome" | "chromium" => {
            Some(("Chrome", "chrome", &["chrome", "chromium"]))
        }
        "firefox" => Some(("Firefox", "firefox", &["firefox"])),
        "arquivos" | "files" | "gerenciador de arquivos" => {
            Some(("Files", "files", &["lume-files", "nautilus", "dolphin"]))
        }
        "configuracoes" | "settings" => Some(("Settings", "settings", &["lume-settings"])),
        "calculadora" | "calc" => Some(("Calculator", "calculator", &["lume-calc"])),
        _ => None,
    };

    builtin.map(|(display, cmd, tokens)| ReflexAction::OpenOrFocusApp {
        display_name: display.to_string(),
        command: cmd.to_string(),
        match_tokens: tokens.iter().map(|s| (*s).to_string()).collect(),
        reply: format!("Abrindo {display}."),
    })
}

/// Lowercases and strips Portuguese accents + punctuation for reliable keyword matching.
fn normalize_pt(input: &str) -> String {
    let folded: String = input.chars().map(|ch| if ch.is_alphanumeric() { fold_pt(ch) } else { ' ' }).collect();
    folded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Lowercases one letter and drops its Portuguese accent.
fn fold_pt(ch: char) -> char {
    match ch.to_lowercase().next().unwrap_or(ch) {
        'á' | 'à' | 'ã' | 'â' => 'a',
        'é' | 'ê' => 'e',
        'í' => 'i',
        'ó' | 'ô' | 'õ' => 'o',
        'ú' | 'ü' => 'u',
        'ç' => 'c',
        c => c,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_dive_core::config::default_app_aliases;

    #[test]
    fn routes_reflex_scroll_commands_instantly() {
        let aliases = default_app_aliases();
        for (said, key, wanted, speed) in [
            ("scrolla até o fim", "to", json!("end"), "normal"),
            ("vai rolando lentamente até o fim", "to", json!("end"), "slow"),
            ("sobe devagar até o topo", "to", json!("start"), "slow"),
            ("rola pra baixo", "dy", json!(650), "normal"),
            ("desce mais", "dy", json!(650), "normal"),
            ("sobe a página devagar", "dy", json!(-650), "slow"),
        ] {
            let RouteDecision::Reflex(ReflexAction::Steps { steps, .. }) = route_prompt(said, true, &aliases) else {
                panic!("{said} is not a reflex")
            };
            assert_eq!((&steps[0][key], steps[0]["speed"].as_str()), (&wanted, Some(speed)), "{said}");
        }
        assert!(!matches!(
            route_prompt("abre o controle de tudo", true, &aliases),
            RouteDecision::Reflex(ReflexAction::Steps { .. })
        ));
        // Compound command goes to Fast LLM, not reflex.
        assert!(matches!(
            route_prompt("abre o chrome e pesquisa por notebooks", true, &aliases),
            RouteDecision::Fast { .. }
        ));
    }

    #[test]
    fn routes_spoken_app_aliases_instantly_in_reflex() {
        let aliases = default_app_aliases();
        assert!(matches!(
            route_prompt("abre o grafi", true, &aliases),
            RouteDecision::Reflex(ReflexAction::OpenOrFocusApp { ref command, .. })
                if command == "asterly-graphee"
        ));
        assert!(matches!(
            route_prompt("vai pro píxis", true, &aliases),
            RouteDecision::Reflex(ReflexAction::OpenOrFocusApp { ref command, .. })
                if command == "asterly-pyxis"
        ));
    }

    #[test]
    fn a_terminal_is_no_builtin_reflex() {
        for said in ["abre o terminal", "abre o console", "open terminal", "vai pro term"] {
            assert!(!matches!(route_prompt(said, true, &[]), RouteDecision::Reflex(_)), "{said}");
        }
    }

    #[test]
    fn vs_code_is_no_builtin_reflex() {
        // R3-D2: `code` is not in the dive_open allowlist, so no reflex offers it; a user alias may
        for said in ["abre o vscode", "abre o code", "abre o vs code"] {
            assert!(
                !matches!(
                    route_prompt(said, true, &[]),
                    RouteDecision::Reflex(ReflexAction::OpenOrFocusApp { ref command, .. }) if command == "code"
                ),
                "{said}"
            );
        }
    }

    #[test]
    fn routes_complex_excalidraw_and_vfr_tasks_to_deep_tier() {
        let aliases = default_app_aliases();
        assert!(matches!(
            route_prompt("monte um esquema no excalidraw das integrações da VFR", true, &aliases),
            RouteDecision::Deep { .. }
        ));
        assert!(matches!(
            route_prompt("entra no chrome e pesquisa por produtos", true, &aliases),
            RouteDecision::Fast { .. }
        ));
    }

    #[derive(Debug, serde::Deserialize)]
    struct CorpusEntry {
        id: String,
        category: String,
        prompt: String,
        expected: String,
        destructive: bool,
        debatable: bool,
        reason: String,
    }

    fn load_corpus() -> Vec<CorpusEntry> {
        serde_json::from_str(include_str!("router_corpus.json"))
            .expect("router_corpus.json must deserialize cleanly")
    }

    fn decision_label(decision: &RouteDecision) -> String {
        match decision {
            RouteDecision::Fast { .. } => "model:fast".into(),
            RouteDecision::Deep { .. } => "model:deep".into(),
            RouteDecision::Reflex(ReflexAction::OpenOrFocusApp { command, .. }) => {
                format!("reflex:open_app:{command}")
            }
            RouteDecision::Reflex(ReflexAction::FocusedWindow { kind, .. }) => match kind {
                FocusedWindowKind::Minimize => "reflex:minimize".into(),
                FocusedWindowKind::ToggleFullscreen => "reflex:fullscreen".into(),
                FocusedWindowKind::Close => "reflex:close_window".into(),
            },
            RouteDecision::Reflex(ReflexAction::Input { ops, .. }) => {
                if let [DiveInputOp::KeyCombo { keys }] = ops.as_slice() {
                    let ks: Vec<&str> = keys.iter().map(String::as_str).collect();
                    match ks.as_slice() {
                        ["alt", "Left"] => return "reflex:back".into(),
                        ["alt", "Right"] => return "reflex:forward".into(),
                        ["ctrl", "r"] => return "reflex:reload".into(),
                        ["ctrl", "t"] => return "reflex:new_tab".into(),
                        ["ctrl", "w"] => return "reflex:close_tab".into(),
                        ["Return"] => return "reflex:enter".into(),
                        ["ctrl", "c"] => return "reflex:copy".into(),
                        ["ctrl", "v"] => return "reflex:paste".into(),
                        ["ctrl", "z"] => return "reflex:undo".into(),
                        _ => {}
                    }
                }
                format!("reflex:input:{ops:?}")
            }
            RouteDecision::Reflex(ReflexAction::Steps { steps, .. }) => {
                if let [step] = steps.as_slice()
                    && step.get("type").and_then(Value::as_str) == Some("scroll")
                {
                    let suffix = if step.get("speed").and_then(Value::as_str) == Some("slow") {
                        "_slow"
                    } else {
                        ""
                    };
                    if let Some(to) = step.get("to").and_then(Value::as_str) {
                        return match to {
                            "end" => format!("reflex:scroll_bottom{suffix}"),
                            "start" => format!("reflex:scroll_top{suffix}"),
                            other => format!("reflex:scroll_to_{other}{suffix}"),
                        };
                    }
                    if let Some(dy) = step.get("dy").and_then(Value::as_i64) {
                        return if dy > 0 {
                            format!("reflex:scroll_down{suffix}")
                        } else {
                            format!("reflex:scroll_up{suffix}")
                        };
                    }
                }
                format!("reflex:steps:{steps:?}")
            }
        }
    }

    fn is_valid_expected(label: &str) -> bool {
        matches!(
            label,
            "model:fast"
                | "model:deep"
                | "reflex:scroll_down"
                | "reflex:scroll_down_slow"
                | "reflex:scroll_up"
                | "reflex:scroll_up_slow"
                | "reflex:scroll_bottom"
                | "reflex:scroll_bottom_slow"
                | "reflex:scroll_top"
                | "reflex:scroll_top_slow"
                | "reflex:back"
                | "reflex:forward"
                | "reflex:reload"
                | "reflex:new_tab"
                | "reflex:close_tab"
                | "reflex:enter"
                | "reflex:copy"
                | "reflex:paste"
                | "reflex:undo"
                | "reflex:minimize"
                | "reflex:fullscreen"
                | "reflex:maximize"
                | "reflex:close_window"
        ) || label.starts_with("reflex:open_app:")
    }

    #[test]
    fn router_corpus_schema_and_uniqueness_are_valid() {
        let corpus = load_corpus();
        assert!(corpus.len() >= 200, "corpus has only {} entries", corpus.len());
        let mut ids = std::collections::BTreeSet::new();
        let mut prompts = std::collections::BTreeSet::new();
        for entry in &corpus {
            assert!(!entry.id.trim().is_empty());
            assert!(ids.insert(entry.id.clone()), "duplicate id {}", entry.id);
            assert!(!entry.prompt.trim().is_empty(), "empty prompt on {}", entry.id);
            assert!(
                prompts.insert(entry.prompt.trim().to_lowercase()),
                "duplicate prompt on {}: {}",
                entry.id,
                entry.prompt
            );
            assert!(
                is_valid_expected(&entry.expected),
                "invalid expected label on {}: {}",
                entry.id,
                entry.expected
            );
            assert!(!entry.reason.trim().is_empty(), "empty reason on {}", entry.id);
        }
    }

    #[test]
    #[ignore = "audit harness: prints route_prompt accuracy, errors, and destructive misfires"]
    fn router_corpus_audit() {
        use std::collections::BTreeMap;

        let corpus = load_corpus();
        let aliases = default_app_aliases();

        struct Outcome<'a> {
            entry: &'a CorpusEntry,
            actual: String,
            kind: &'static str,
            destructive_error: bool,
        }

        let mut scored = 0usize;
        let mut debatable_count = 0usize;
        let mut exact_hits = 0usize;
        let mut reflex_vs_model_hits = 0usize;
        let mut by_kind: BTreeMap<&'static str, usize> = BTreeMap::new();
        let mut by_cat: BTreeMap<&str, (usize, usize, usize, usize)> = BTreeMap::new();
        // (scored, exact_hits, errors, destructive_errors)
        let mut errors: Vec<Outcome<'_>> = Vec::new();
        let mut debatables: Vec<(&CorpusEntry, String)> = Vec::new();

        for entry in &corpus {
            let actual = decision_label(&route_prompt(&entry.prompt, true, &aliases));
            if entry.debatable {
                debatable_count += 1;
                debatables.push((entry, actual));
                continue;
            }
            scored += 1;
            let cat = by_cat.entry(entry.category.as_str()).or_default();
            cat.0 += 1;

            let exp_is_model = entry.expected.starts_with("model:");
            let act_is_model = actual.starts_with("model:");
            let exact = actual == entry.expected;
            let rvm_ok = exact || (exp_is_model && act_is_model);
            if rvm_ok {
                reflex_vs_model_hits += 1;
            }
            if exact {
                exact_hits += 1;
                cat.1 += 1;
                continue;
            }

            let kind = match (exp_is_model, act_is_model) {
                (true, false) => "false_reflex",
                (false, false) => "wrong_reflex",
                (false, true) => "missed_reflex",
                (true, true) => "wrong_model_tier",
            };
            let destructive_error = entry.destructive && !act_is_model;
            *by_kind.entry(kind).or_default() += 1;
            cat.2 += 1;
            if destructive_error {
                cat.3 += 1;
            }
            errors.push(Outcome { entry, actual, kind, destructive_error });
        }

        let total_errors = errors.len();
        let destructive_errors = errors.iter().filter(|e| e.destructive_error).count();
        let exact_pct = 100.0 * (exact_hits as f64) / (scored as f64);
        let rvm_pct = 100.0 * (reflex_vs_model_hits as f64) / (scored as f64);

        println!("=== ROUTER CORPUS AUDIT ===");
        println!(
            "total={} scored={} debatable={}",
            corpus.len(),
            scored,
            debatable_count
        );
        println!(
            "exact_hits={}/{} ({:.1}%) errors={} destructive_errors={}",
            exact_hits, scored, exact_pct, total_errors, destructive_errors
        );
        println!(
            "reflex_vs_model_hits={}/{} ({:.1}%)",
            reflex_vs_model_hits, scored, rvm_pct
        );
        println!("\n--- ERRORS BY KIND ---");
        for (kind, count) in &by_kind {
            println!("  {kind}: {count}");
        }
        println!("\n--- BY CATEGORY (scored | exact | errors | destructive) ---");
        for (cat, (s, h, err, dest)) in &by_cat {
            let pct = 100.0 * (*h as f64) / (*s as f64);
            println!("  {cat:<14} {h:>3}/{s:<3} ({pct:5.1}%)  err={err:<2}  destructive={dest}");
        }

        println!("\n--- DESTRUCTIVE ERRORS ({destructive_errors}) ---");
        for e in errors.iter().filter(|e| e.destructive_error) {
            println!(
                "  [{}] ({}/{}) {:?} | expected={} actual={} | {}",
                e.entry.id, e.entry.category, e.kind, e.entry.prompt, e.entry.expected, e.actual, e.entry.reason
            );
        }

        println!("\n--- NON-DESTRUCTIVE FALSE/WRONG REFLEX ERRORS ---");
        for e in errors
            .iter()
            .filter(|e| !e.destructive_error && matches!(e.kind, "false_reflex" | "wrong_reflex"))
        {
            println!(
                "  [{}] ({}/{}) {:?} | expected={} actual={} | {}",
                e.entry.id, e.entry.category, e.kind, e.entry.prompt, e.entry.expected, e.actual, e.entry.reason
            );
        }

        println!("\n--- MISSED REFLEX & MODEL-TIER MISMATCHES ---");
        for e in errors
            .iter()
            .filter(|e| matches!(e.kind, "missed_reflex" | "wrong_model_tier"))
        {
            println!(
                "  [{}] ({}/{}) {:?} | expected={} actual={} | {}",
                e.entry.id, e.entry.category, e.kind, e.entry.prompt, e.entry.expected, e.actual, e.entry.reason
            );
        }

        println!("\n--- DEBATABLE (EXCLUDED FROM SCORE, {}) ---", debatables.len());
        for (entry, actual) in &debatables {
            println!(
                "  [{}] ({}) {:?} | expected={} actual={} | {}",
                entry.id, entry.category, entry.prompt, entry.expected, actual, entry.reason
            );
        }
    }

    fn routed(prompt: &str) -> String {
        decision_label(&route_prompt(prompt, true, &default_app_aliases()))
    }

    fn assert_no_reflex(prompt: &str) {
        let label = routed(prompt);
        assert!(label.starts_with("model:"), "{prompt:?} fired {label}");
    }

    /// Requests of every reflex kind, none of them needing the model.
    const PLAIN_COMMANDS: &[(&str, &str)] = &[
        ("role a página para baixo", "reflex:scroll_down"),
        ("suba mais", "reflex:scroll_up"),
        ("desce a tela até o final da página", "reflex:scroll_bottom"),
        ("suba até o começo da página", "reflex:scroll_top"),
        ("abra o firefox", "reflex:open_app:firefox"),
        ("feche esta aba", "reflex:close_tab"),
        ("feche a janela", "reflex:close_window"),
        ("minimize esta janela", "reflex:minimize"),
        ("atualize a página", "reflex:reload"),
        ("abra uma aba nova", "reflex:new_tab"),
        ("volta uma página", "reflex:back"),
        ("aperte o enter", "reflex:enter"),
        ("copie isso", "reflex:copy"),
        ("cole aqui", "reflex:paste"),
        ("desfaça", "reflex:undo"),
        ("fullscreen", "reflex:fullscreen"),
    ];

    #[test]
    fn plain_commands_fire_with_and_without_courtesy() {
        for (said, wanted) in PLAIN_COMMANDS {
            for prompt in [
                (*said).to_string(),
                format!("{said}."),
                format!("{}!", said.to_uppercase()),
                format!("Por gentileza, {said}"),
                format!("{said}, por favor. Obrigado!"),
            ] {
                assert_eq!(routed(&prompt), *wanted, "{prompt:?}");
            }
        }
    }

    #[test]
    fn a_leftover_word_keeps_any_command_from_firing() {
        for (said, _) in PLAIN_COMMANDS {
            for prompt in [
                // Negated, before or after the verb.
                format!("não {said}"),
                format!("nunca {said}"),
                format!("por favor, não {said}"),
                format!("{said} não"),
                format!("{said}, não"),
                format!("pare, não {said}"),
                // Asked or told about, not requested.
                format!("{said}?"),
                format!("como {said}"),
                format!("será que {said}"),
                format!("ele {said}"),
                format!("se der erro {said}"),
                format!("\"{said}\""),
                // Another target.
                format!("{said} do vizinho"),
                format!("{said} no outro monitor"),
                // More than one request, or one that did not end.
                format!("{said}, clica em salvar"),
                format!("{said}. Clica em salvar"),
                format!("{said}\nclica em salvar"),
                format!("{said} e espera"),
                format!("{said} clica em salvar"),
                format!("{said}..."),
                format!("{said}…"),
            ] {
                assert_no_reflex(&prompt);
            }
        }
    }

    #[test]
    fn scroll_words_about_something_else_do_not_scroll() {
        for said in [
            "sobe o brilho no final",
            "desce a legenda do vídeo até o fim",
            "rola a conversa do João até o começo",
            "sobe a foto pro topo do álbum",
            "a rolagem até o fim travou",
            "descendo até o fim",
            "desce até o último",
            "vai pro início",
            "vai pro final",
            // The verb and the destination disagree.
            "sobe até o fim",
            "desce até o topo",
            "sobe pra baixo",
        ] {
            assert_no_reflex(said);
        }
        assert_eq!(routed("suba tudo"), "reflex:scroll_top");
        assert_eq!(routed("desça tudo bem devagar"), "reflex:scroll_bottom_slow");
        assert_eq!(routed("volta devagar pro topo"), "reflex:scroll_top_slow");
    }

    #[test]
    fn words_with_more_than_one_reading_go_to_the_model() {
        for said in [
            "volte", "go back", "avançar", "go forward", "confirmar", "confirme", "atualizar", "abre o navegador",
            "abre o console", "aba", "janela", "pode", "por favor", "obrigado", "", "...",
        ] {
            assert_no_reflex(said);
        }
    }

    #[test]
    fn maximize_never_becomes_fullscreen() {
        for said in ["maximize", "Maximiza.", "maximiza a janela", "pode maximizar", "maximizar, por favor"] {
            assert_no_reflex(said);
        }
        // Fullscreen is a toggle, so a request for one direction is not it either.
        for said in ["coloca em tela cheia", "sai da tela cheia"] {
            assert_no_reflex(said);
        }
    }

    #[test]
    fn pode_asks_only_with_an_infinitive() {
        for (said, wanted) in [
            ("pode rolar pra baixo", "reflex:scroll_down"),
            ("por favor, pode minimizar a janela", "reflex:minimize"),
            ("pode por favor abrir as configurações", "reflex:open_app:settings"),
            ("pode copiar isso", "reflex:copy"),
        ] {
            assert_eq!(routed(said), wanted, "{said}");
        }
        for said in [
            "pode fecha a aba",
            "pode enter",
            "não pode fechar a aba",
            "pode não fechar a aba",
            "pode voltar",
            "pode confirmar",
            "pode fechar a aba?",
            "posso fechar a aba",
            "pode ser",
        ] {
            assert_no_reflex(said);
        }
    }

    #[test]
    fn app_names_are_matched_whole() {
        let aliases = [
            AppAlias { spoken: "bloco de notas, notas".into(), command: "notes".into() },
            AppAlias { spoken: "draw.io".into(), command: "drawio".into() },
        ];
        let open = |said: &str| decision_label(&route_prompt(said, true, &aliases));
        assert_eq!(open("abre o bloco de notas"), "reflex:open_app:notes");
        assert_eq!(open("abre as notas"), "reflex:open_app:notes");
        assert_eq!(open("vai pro draw.io"), "reflex:open_app:drawio");
        for said in ["abre as notas do cliente", "abre os arquivos do projeto", "abre outro terminal", "abre um terminal"] {
            assert!(open(said).starts_with("model:"), "{said}");
        }
    }

    #[test]
    fn handling_a_document_is_fast_and_working_on_it_is_deep() {
        for said in ["copie o código de barras", "salva o documento e fecha a janela", "baixe o relatório, por favor"] {
            assert_eq!(routed(said), "model:fast", "{said}");
        }
        for said in [
            "escreve o código de um servidor http",
            "faz o relatório do mês",
            "abre o documento e revisa o texto",
            "abre o relatório e me diz o que mudou",
            "copia o código para corrigir o erro",
            "copia o código. Explica cada linha",
            "copia o código que calcula o frete",
            "gera o código da tela",
        ] {
            assert_eq!(routed(said), "model:deep", "{said}");
        }
    }

    #[test]
    fn router_corpus_has_no_misfired_reflex() {
        for entry in load_corpus() {
            let label = routed(&entry.prompt);
            assert!(
                label.starts_with("model:") || label == entry.expected,
                "[{}] {:?} fired {label}, expected {}",
                entry.id,
                entry.prompt,
                entry.expected
            );
        }
    }
}
