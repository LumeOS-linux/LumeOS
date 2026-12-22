// SPDX-License-Identifier: GPL-3.0-or-later
//! What of the user's windows may leave this program: to a model, the HUD, the trace or a message.
//!
//! A private window is one from the blocklist, one that shows something from it, or one whose
//! program nobody can tell. For everybody outside it is not there: no title, no app, no count.
//! [`screen`] is the one door: whoever writes windows into anything takes them from it, and
//! `titles_only_leave_through_privacy` fails when new code reads a title by itself. What the Dive
//! may *do* to a window is for `brake.rs`.

use lume_dive_core::config::DiveConfig;
use lume_dive_core::safety::is_window_blocked;
use lume_wm::{WmState, WmWindow};
use serde_json::Value;

use crate::daemon::names_of;
use crate::router::normalize_pt;

/// Whether nothing of `w` may be shown. What cannot be told counts as private.
pub(crate) fn is_private(w: &WmWindow, config: &DiveConfig) -> bool {
    let known = names_of(w).filter(|_| !w.app_id.trim().is_empty());
    known.is_none_or(|names| names.iter().any(|name| is_window_blocked(name, &w.title, config)))
        || is_private_name(&w.title, config)
}

/// Whether the name of a tab, or a title, is of something private, as a password manager in a browser.
pub(crate) fn is_private_name(name: &str, config: &DiveConfig) -> bool {
    is_window_blocked(name, name, config)
}

/// The windows as anybody outside may know them: the private ones were never there. The title of a
/// tab tells things too (the subject of a mail, who one talks to), so it only goes when `asked`, the
/// words of the user, names it. The one in front is told with its screen (`scene.rs`).
pub(crate) fn screen(wm: &WmState, config: &DiveConfig, asked: &str) -> WmState {
    let windows: Vec<WmWindow> = wm
        .windows
        .iter()
        .filter(|w| !is_private(w, config))
        .map(|w| WmWindow { title: if names(asked, w) { title(w) } else { String::new() }, ..w.clone() })
        .collect();
    let mut workspaces = wm.workspaces.clone();
    for ws in &mut workspaces {
        ws.windows = windows.iter().filter(|w| w.workspace_id == ws.id).count() as i32;
    }
    let focused_window = wm.focused_window.clone().filter(|id| windows.iter().any(|w| w.id == *id));
    WmState { windows, workspaces, focused_window, ..wm.clone() }
}

/// Whether `asked` has a word of the title of `w`, other than the name of its app.
fn names(asked: &str, w: &WmWindow) -> bool {
    const COMMON: [&str; 14] =
        ["para", "como", "esse", "essa", "este", "esta", "isso", "aqui", "mais", "minha", "with", "from", "this", "that"];
    let (asked, title, app) = (normalize_pt(asked), normalize_pt(&w.title), normalize_pt(&w.app_id));
    let telling = |word: &&str| word.chars().count() > 3 && !COMMON.contains(word) && !app.split(' ').any(|a| a == *word);
    title.split(' ').filter(telling).any(|word| asked.split(' ').any(|said| said == word))
}

/// ` title="..."` for a list of windows, or nothing when it is not told.
pub(crate) fn title_field(w: &WmWindow) -> String {
    if w.title.is_empty() { String::new() } else { format!(" title={:?}", w.title) }
}

/// What a model is told below a list of windows.
pub(crate) const TITLES_LEFT_OUT: &str =
    "(A title is only listed when the request names it. If you cannot tell which window is meant, ask the user.)\n";

/// The title of a window that is not private. While a page loads it is often the whole address.
pub(crate) fn title(w: &WmWindow) -> String {
    without_addresses(&w.title)
}

/// All that is told of an address: the domain somebody registered. No user, password, subdomain,
/// port, path or parameter; for anything but a site, only its scheme.
pub(crate) fn site(address: &str) -> String {
    let (scheme, rest) = address.split_once("://").unwrap_or(("http", address));
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https") {
        return format!("{scheme}:");
    }
    let host = rest.split(['/', '\\', '?', '#']).next().unwrap_or_default();
    let host = host.rsplit('@').next().unwrap_or_default();
    let host = match host.find(']') {
        Some(end) if host.starts_with('[') => &host[..=end],
        _ => host.split(':').next().unwrap_or_default(),
    };
    let host = host.trim_end_matches('.');
    let labels: Vec<&str> = host.split('.').collect();
    if host.starts_with('[') || labels.iter().all(|l| l.chars().all(|c| c.is_ascii_digit())) {
        return host.to_string();
    }
    // `com.br`, `co.uk`: below a country a short name, or one of these, is not somebody's yet.
    let shared = |name: &str| name.len() <= 3 || matches!(name, "info" | "blog" | "mobi" | "coop" | "asso");
    let country = labels.last().is_some_and(|l| l.len() == 2);
    let keep = if country && labels.len() > 2 && shared(labels[labels.len() - 2]) { 3 } else { 2 };
    labels[labels.len().saturating_sub(keep)..].join(".")
}

/// `text` with every address in it cut to its [`site`].
pub(crate) fn without_addresses(text: &str) -> String {
    let ends = |c: char| c.is_whitespace() || matches!(c, '"' | '<' | '>' | '`');
    text.split_inclusive(ends)
        .map(|word| {
            let (word, end) = word.strip_suffix(ends).map_or((word, ""), |bare| (bare, &word[bare.len()..]));
            if let Some(at) = word.find("://") {
                let scheme = word[..at].rfind(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '+' | '-' | '.'));
                let from = scheme.map_or(0, |i| i + word[i..].chars().next().map_or(1, char::len_utf8));
                return format!("{}{}{end}", &word[..from], site(&word[from..]));
            }
            // Written without a scheme: `site.com/reset?token=...`
            let host = word.split(['/', '?', '#']).next().unwrap_or_default();
            let bare = host.rsplit('@').next().unwrap_or_default().split(':').next().unwrap_or_default();
            let is_host = bare == "localhost" || bare.contains('.') && bare.chars().any(|c| c.is_ascii_alphabetic());
            if is_host && host.len() < word.len() { format!("{}{end}", site(word)) } else { format!("{word}{end}") }
        })
        .collect()
}

/// [`without_addresses`] for every text in `v`.
pub(crate) fn in_json(v: Value) -> Value {
    match v {
        Value::String(text) => Value::String(without_addresses(&text)),
        Value::Array(items) => Value::Array(items.into_iter().map(in_json).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, in_json(v))).collect()),
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sources::{code_in, without_tests};

    fn window(app: &str, title: &str) -> WmWindow {
        WmWindow { id: "1".into(), app_id: app.into(), title: title.into(), pid: std::process::id(), ..WmWindow::default() }
    }

    #[test]
    fn what_cannot_be_told_is_private() {
        let config = DiveConfig::default();
        assert!(!is_private(&window("firefox", "Rust docs"), &config));
        for (app, title) in [("org.keepassxc.KeePassXC", "x"), ("firefox", "Bitwarden Web Vault"), ("", "x"), (" ", "x"), ("x", "pinentry")] {
            assert!(is_private(&window(app, title), &config), "{app:?} {title:?}");
        }
        for pid in [0, u32::MAX] {
            assert!(is_private(&WmWindow { pid, ..window("firefox", "x") }, &config), "nobody knows what {pid} is");
        }
        // the user's own list
        let config = DiveConfig { blocked_app_ids: vec!["signal".into()], ..DiveConfig::default() };
        assert!(is_private(&window("org.signal.Signal", "Ana"), &config));
    }

    #[test]
    fn a_title_is_told_when_the_request_names_it() {
        let config = DiveConfig::default();
        let told = |asked: &str, title: &str| {
            let wm = WmState { windows: vec![window("google-chrome", title)], ..WmState::default() };
            screen(&wm, &config, asked).windows[0].title.clone()
        };
        let mail = "Demissão da Ana - Gmail - Google Chrome";
        assert_eq!(told("volta pro gmail", mail), mail);
        assert_eq!(told("vai na janela da DEMISSAO", mail), mail);
        for asked in ["rola pra baixo", "abre o google chrome", "o que tem aqui?", ""] {
            assert_eq!(told(asked, mail), "", "{asked}");
        }
        assert_eq!(told("lê isso para mim", "Como sair para sempre"), "", "a word everybody uses names nothing");
    }

    #[test]
    fn an_address_is_told_by_its_domain() {
        for (address, told) in [
            ("https://ana:senha@conta.banco.com.br:8443/x?token=1#y", "banco.com.br"),
            ("https://exemplo.com", "exemplo.com"),
            ("HTTPS://a.b.exemplo.co.uk/", "exemplo.co.uk"),
            ("https://segredo.exemplo.de/x", "exemplo.de"),
            ("https://a@b@exemplo.com./x", "exemplo.com"),
            ("https://exemplo.com\\@outro.com", "exemplo.com"),
            ("http://localhost:3000/x", "localhost"),
            ("http://192.168.0.1:80/x", "192.168.0.1"),
            ("http://[::1]:3000/x", "[::1]"),
            ("file:///home/ana/senhas.txt", "file:"),
        ] {
            assert_eq!(site(address), told, "{address}");
            assert_eq!(without_addresses(&format!("abre \"{address}\" já")), format!("abre \"{told}\" já"));
        }
        assert_eq!(without_addresses("vê loja.com/a?chave=1\ne x@loja.com e/ou 22/12, 3.5/2"), "vê loja.com\ne x@loja.com e/ou 22/12, 3.5/2");
        assert_eq!(without_addresses("é:https://a.com/x"), "é:a.com");
        assert_eq!(without_addresses("localhost:3000/x?token=1"), "localhost");
    }

    /// Who reads a title outside this file, and how many times. None of them tells it as it is:
    const TITLES: [(&str, usize); 4] = [
        // compares scenes, whose titles come from `title`; the blocklist; the trace of a scene
        ("actions.rs", 7),
        // the blocklist
        ("brake.rs", 1),
        // the blocklist, and the app a shortcut names
        ("daemon.rs", 3),
        // scenes, and looking for the window of a title
        ("scene.rs", 13),
    ];

    /// What in `code` reads a title, or hands over whole windows.
    fn around(name: &str, code: &str) -> Vec<String> {
        let mut found = Vec::new();
        let code: String = code.lines().filter(|line| !line.trim().starts_with("//")).map(|line| format!("{line}\n")).collect();
        let ends = |rest: &str| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_');
        let titles = code.match_indices(".title").filter(|(at, _)| ends(&code[at + 6..])).count();
        let may = TITLES.iter().find(|(file, _)| *file == name).map_or(0, |(_, times)| *times);
        if titles != may {
            found.push(format!("{name}: reads {titles} titles, not {may}"));
        }
        for (at, _) in code.match_indices(".windows") {
            let rest = code[at + 8..].trim_start();
            // `public` is what `screen` returned, see below.
            if ends(&code[at + 8..]) && !code[..at].ends_with("public") && ![".iter()", ".is_empty()", ".len()"].iter().any(|look| rest.starts_with(look)) {
                found.push(format!("{name}: hands over windows{}", rest.lines().next().unwrap_or_default()));
            }
        }
        for whole in ["{wm:?}", "{win:?}", "{w:?}", "{window:?}", "WmWindow { title", "WmWindow { ref title"] {
            if code.contains(whole) {
                found.push(format!("{name}: {whole}"));
            }
        }
        found
    }

    #[test]
    fn titles_only_leave_through_privacy() {
        let found: Vec<String> =
            code_in("src").iter().filter(|(name, _)| name != "privacy.rs").flat_map(|(name, code)| around(name, code)).collect();
        assert!(found.is_empty(), "take the windows from privacy::screen, or count here why not: {found:#?}");
        for (name, code) in code_in("src") {
            assert_eq!(code.matches("let public").count(), code.matches("let public = privacy::screen(").count(), "{name}");
        }
    }

    #[test]
    fn a_title_read_somewhere_else_is_noticed() {
        for bad in ["win.title.clone()", "json!({ \"t\": w.title })", "json!({ \"w\": wm.windows, })", "log::info!(\"{win:?}\")"] {
            let text = format!("#[cfg(test)]\nmod tests {{\n    {bad};\n}}\nfn f() {{\n    {bad};\n}}\n");
            assert_eq!(around("look.rs", &without_tests(&text)).len(), 1, "{bad}");
        }
        assert!(around("look.rs", "wm.windows.iter().find(|w| w.titlebar)").is_empty());
    }
}
