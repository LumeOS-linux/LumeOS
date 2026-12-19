// SPDX-License-Identifier: GPL-3.0-or-later
//! 3-tier Skydive-speed execution router:
//! - **Tier 0 (Reflex, <30 ms, zero LLM):** unambiguous direct physical desktop commands:
//!   - Instant open/focus app (using user's spoken `app_aliases` like `graphee, grafi -> asterly-graphee`)
//!   - Scroll down/up/top/bottom
//!   - Browser & window shortcuts (back, forward, reload, new tab, close tab, maximize, close window,
//!     enter, copy, paste, undo)
//! - **Tier 1 (Fast Vision/Action):** pre-warmed persistent worker (~1.9s on Claude Haiku inline vision;
//!   ~4-5s on warm Gemini Hydrogen) for direct UI clicks, typing, browsing, and visual interactions.
//! - **Tier 2 (Deep Planner):** higher-capability reasoning model (`gemini-4-neon-medium` / `sonnet`)
//!   with full MCP access for Excalidraw/diagrams, VFR/Omni/Jira/KB research, comparisons, and multi-step workflows.

use lume_dive_core::config::AppAlias;
use lume_wm::DiveInputOp;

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
    let mentions_scroll = lower.contains("scroll")
        || lower.contains("rola")
        || lower.contains("role")
        || lower.contains("desce")
        || lower.contains("desca")
        || lower.contains("sobe")
        || lower.contains("suba");

    if mentions_scroll
        && (lower.contains("fim")
            || lower.contains("final")
            || lower.contains("tudo")
            || lower.contains("bottom")
            || lower.contains("ultimo"))
    {
        return Some(ReflexAction::Input {
            focus_click: true,
            ops: vec![DiveInputOp::KeyCombo {
                keys: vec!["End".into()],
            }],
            badge: "Scroll to bottom".into(),
            reply: "Rolei até o final.".into(),
        });
    }

    if mentions_scroll
        && (lower.contains("topo")
            || lower.contains("inicio")
            || lower.contains("comeco")
            || lower.contains("top"))
    {
        return Some(ReflexAction::Input {
            focus_click: true,
            ops: vec![DiveInputOp::KeyCombo {
                keys: vec!["Home".into()],
            }],
            badge: "Scroll to top".into(),
            reply: "Voltei ao topo.".into(),
        });
    }

    if matches!(
        lower,
        "desce"
            | "desce mais"
            | "desce a pagina"
            | "rola pra baixo"
            | "rola para baixo"
            | "scroll pra baixo"
            | "scroll para baixo"
            | "scrolla pra baixo"
            | "scrolla para baixo"
            | "scroll down"
    ) {
        return Some(ReflexAction::Input {
            focus_click: true,
            ops: vec![DiveInputOp::PointerScroll { dx: 0.0, dy: 520.0 }],
            badge: "Scrolling down".into(),
            reply: "Rolei para baixo.".into(),
        });
    }

    if matches!(
        lower,
        "sobe"
            | "sobe mais"
            | "sobe a pagina"
            | "rola pra cima"
            | "rola para cima"
            | "scroll pra cima"
            | "scroll para cima"
            | "scrolla pra cima"
            | "scrolla para cima"
            | "scroll up"
    ) {
        return Some(ReflexAction::Input {
            focus_click: true,
            ops: vec![DiveInputOp::PointerScroll { dx: 0.0, dy: -520.0 }],
            badge: "Scrolling up".into(),
            reply: "Rolei para cima.".into(),
        });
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
        "terminal" | "term" | "console" => {
            Some(("Terminal", "terminal", &["lume-term", "ghostty", "kitty", "alacritty"]))
        }
        "arquivos" | "files" | "gerenciador de arquivos" => {
            Some(("Files", "files", &["lume-files", "nautilus", "dolphin"]))
        }
        "configuracoes" | "settings" => Some(("Settings", "settings", &["lume-settings"])),
        "calculadora" | "calc" => Some(("Calculator", "calculator", &["lume-calc"])),
        "code" | "vscode" | "vs code" => Some(("VS Code", "code", &["code"])),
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
        assert!(matches!(
            route_prompt("scrolla até o fim", true, &aliases),
            RouteDecision::Reflex(ReflexAction::Input { .. })
        ));
        assert!(matches!(
            route_prompt("rola pra baixo", true, &aliases),
            RouteDecision::Reflex(ReflexAction::Input { .. })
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
}
