// SPDX-License-Identifier: GPL-3.0-or-later
//! 3-tier Skydive-speed execution router:
//! - **Tier 0 (Reflex, <30 ms, zero LLM):** unambiguous direct physical desktop commands:
//!   - Instant open/focus app (using user's spoken `app_aliases` like `graphee, grafi -> asterly-graphee`)
//!   - Scroll down/up/top/bottom
//!   - Browser & window shortcuts (back, forward, reload, new tab, close tab, maximize, close window,
//!     enter, copy, paste, undo)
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
    if act_mode && let Some(reflex) = match_reflex(&lower, aliases) {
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
        "relatorio",
        "documento",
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
        "codigo",
        "refatora",
        "debuga",
        "investiga",
    ];

    if deep_keywords.iter().any(|kw| lower.contains(kw)) {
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

/// "desce", "rola até o fim", "volta devagar pro topo".
fn match_scroll_reflex(lower: &str) -> Option<ReflexAction> {
    let words: Vec<&str> = lower.split_whitespace().collect();
    let says = |options: &[&str]| words.iter().any(|w| options.contains(w));
    let scrolls = words.iter().any(|w| w.starts_with("scroll") || w.starts_with("rola"))
        || says(&["role", "desce", "desca", "descendo", "sobe", "suba", "subindo"]);
    // "sobe e clica no primeiro" is more than a scroll.
    if !scrolls || says(&["e", "depois", "and", "then"]) {
        return None;
    }
    let slow = says(&["devagar", "devagarinho", "lentamente", "lento", "slowly"]) || lower.contains("aos poucos");
    let speed = if slow { "slow" } else { "normal" };
    let go = |step: Value, badge: &str, reply: &str| {
        Some(ReflexAction::Steps { steps: vec![step], badge: badge.into(), reply: reply.into() })
    };
    if says(&["fim", "final", "tudo", "bottom", "ultimo"]) {
        let step = json!({ "type": "scroll", "to": "end", "speed": speed });
        return go(step, "Scroll to bottom", "Cheguei ao final.");
    }
    if says(&["topo", "inicio", "comeco", "top"]) {
        let step = json!({ "type": "scroll", "to": "start", "speed": speed });
        return go(step, "Scroll to top", "Voltei ao topo.");
    }
    let plain = |names: &[&str]| {
        let rest = words.iter().filter(|w| !["mais", "a", "pagina", "pra", "para", "devagar", "lentamente"].contains(*w));
        let rest: Vec<&str> = rest.copied().collect();
        names.contains(&rest.join(" ").as_str())
    };
    if plain(&["desce", "rola baixo", "scroll baixo", "scrolla baixo", "scroll down"]) {
        let step = json!({ "type": "scroll", "dy": 650, "speed": speed });
        return go(step, "Scrolling down", "Rolei para baixo.");
    }
    if plain(&["sobe", "rola cima", "scroll cima", "scrolla cima", "scroll up"]) {
        let step = json!({ "type": "scroll", "dy": -650, "speed": speed });
        return go(step, "Scrolling up", "Rolei para cima.");
    }
    None
}

fn match_reflex(lower: &str, aliases: &[AppAlias]) -> Option<ReflexAction> {
    let words: Vec<&str> = lower.split_whitespace().collect();
    // Only trigger reflex for short, single-intent commands (<= 7 words) with no conjunctions
    // ("abre o chrome e pesquisa..." must go to Fast Vision LLM!).
    if words.is_empty() || words.len() > 7 {
        return None;
    }
    if words.iter().any(|&w| matches!(w, "e" | "and" | "depois" | "then" | "pra" | "para"))
        && !lower.contains("baixo")
        && !lower.contains("cima")
        && !lower.contains("topo")
        && !lower.contains("fim")
        && !lower.contains("final")
        && !lower.starts_with("vai pro ")
        && !lower.starts_with("vai para ")
        && !lower.starts_with("ir para ")
    {
        return None;
    }

    // 1. Instant App Launch / Focus ("abre o graphee", "foca no firefox", "vai pro pyxis", "open chrome")
    if let Some(app_reflex) = match_app_launch_reflex(lower, aliases) {
        return Some(app_reflex);
    }

    // 2. Scroll reflexes
    if let Some(step) = match_scroll_reflex(lower) {
        return Some(step);
    }

    // 3. Instant browser & keyboard shortcuts
    match lower {
        "volta" | "voltar" | "volta pagina" | "pagina anterior" | "go back" => {
            return Some(ReflexAction::Input {
                focus_click: false,
                ops: vec![DiveInputOp::KeyCombo {
                    keys: vec!["alt".into(), "Left".into()],
                }],
                badge: "Back".into(),
                reply: "Voltei.".into(),
            });
        }
        "avanca" | "avancar" | "proxima pagina" | "go forward" => {
            return Some(ReflexAction::Input {
                focus_click: false,
                ops: vec![DiveInputOp::KeyCombo {
                    keys: vec!["alt".into(), "Right".into()],
                }],
                badge: "Forward".into(),
                reply: "Avancei.".into(),
            });
        }
        "atualiza" | "atualizar" | "recarrega" | "recarregar" | "refresh" | "reload" => {
            return Some(ReflexAction::Input {
                focus_click: false,
                ops: vec![DiveInputOp::KeyCombo {
                    keys: vec!["ctrl".into(), "r".into()],
                }],
                badge: "Reloading".into(),
                reply: "Atualizei a página.".into(),
            });
        }
        "nova aba" | "abre nova aba" | "abrir nova aba" | "new tab" => {
            return Some(ReflexAction::Input {
                focus_click: false,
                ops: vec![DiveInputOp::KeyCombo {
                    keys: vec!["ctrl".into(), "t".into()],
                }],
                badge: "New tab".into(),
                reply: "Abri uma nova aba.".into(),
            });
        }
        "fecha aba" | "fechar aba" | "fecha essa aba" | "fechar essa aba" | "close tab" => {
            return Some(ReflexAction::Input {
                focus_click: false,
                ops: vec![DiveInputOp::KeyCombo {
                    keys: vec!["ctrl".into(), "w".into()],
                }],
                badge: "Close tab".into(),
                reply: "Fechei a aba.".into(),
            });
        }
        "aperta enter" | "da enter" | "dar enter" | "enter" | "confirma" => {
            return Some(ReflexAction::Input {
                focus_click: false,
                ops: vec![DiveInputOp::KeyCombo {
                    keys: vec!["Return".into()],
                }],
                badge: "Enter".into(),
                reply: "Pressionei Enter.".into(),
            });
        }
        "copia" | "copiar" | "copy" => {
            return Some(ReflexAction::Input {
                focus_click: false,
                ops: vec![DiveInputOp::KeyCombo {
                    keys: vec!["ctrl".into(), "c".into()],
                }],
                badge: "Copy".into(),
                reply: "Copiado.".into(),
            });
        }
        "cola" | "colar" | "paste" => {
            return Some(ReflexAction::Input {
                focus_click: false,
                ops: vec![DiveInputOp::KeyCombo {
                    keys: vec!["ctrl".into(), "v".into()],
                }],
                badge: "Paste".into(),
                reply: "Colado.".into(),
            });
        }
        "desfaz" | "desfazer" | "undo" => {
            return Some(ReflexAction::Input {
                focus_click: false,
                ops: vec![DiveInputOp::KeyCombo {
                    keys: vec!["ctrl".into(), "z".into()],
                }],
                badge: "Undo".into(),
                reply: "Desfeito.".into(),
            });
        }
        "minimiza" | "minimizar" | "minimize" => {
            return Some(ReflexAction::FocusedWindow {
                kind: FocusedWindowKind::Minimize,
                badge: "Minimize".into(),
                reply: "Minimizei a janela.".into(),
            });
        }
        "tela cheia" | "fullscreen" | "maximiza" | "maximizar" | "maximize" => {
            return Some(ReflexAction::FocusedWindow {
                kind: FocusedWindowKind::ToggleFullscreen,
                badge: "Fullscreen".into(),
                reply: "Alternando tela cheia.".into(),
            });
        }
        "fecha janela" | "fechar janela" | "fecha essa janela" | "close window" => {
            return Some(ReflexAction::FocusedWindow {
                kind: FocusedWindowKind::Close,
                badge: "Close window".into(),
                reply: "Fechei a janela.".into(),
            });
        }
        _ => {}
    }

    None
}

fn match_app_launch_reflex(lower: &str, aliases: &[AppAlias]) -> Option<ReflexAction> {
    let prefixes = [
        "abre o app ",
        "abrir o app ",
        "abre a ",
        "abre o ",
        "abre ",
        "abrir a ",
        "abrir o ",
        "abrir ",
        "abra o ",
        "abra a ",
        "abra ",
        "foca no ",
        "foca na ",
        "focar no ",
        "focar na ",
        "vai pro ",
        "vai pra ",
        "vai para o ",
        "vai para a ",
        "ir para o ",
        "ir para a ",
        "mostra o ",
        "mostrar o ",
        "open ",
        "focus ",
        "launch ",
    ];

    let target = prefixes
        .iter()
        .find_map(|p| lower.strip_prefix(p))?
        .trim();

    if target.is_empty() || target.split_whitespace().count() > 2 {
        return None;
    }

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

    // 2. Built-in common desktop apps
    let builtin: Option<(&str, &str, &[&str])> = match target {
        "chrome" | "google chrome" | "chromium" => {
            Some(("Chrome", "chrome", &["chrome", "chromium"]))
        }
        "firefox" | "navegador" | "browser" => Some(("Firefox", "firefox", &["firefox"])),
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
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        let mapped = match ch.to_ascii_lowercase() {
            'á' | 'à' | 'ã' | 'â' => 'a',
            'é' | 'ê' => 'e',
            'í' => 'i',
            'ó' | 'ô' | 'õ' => 'o',
            'ú' | 'ü' => 'u',
            'ç' => 'c',
            c if c.is_alphanumeric() || c.is_whitespace() => c,
            _ => ' ',
        };
        out.push(mapped);
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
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
}
