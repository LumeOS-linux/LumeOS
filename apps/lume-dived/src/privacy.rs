// SPDX-License-Identifier: GPL-3.0-or-later
//! What of the user's windows may leave this program: to a model, the HUD, the trace or a message.
//!
//! A private window is one from the blocklist, one that shows something from it, or one whose
//! program nobody can tell. For everybody outside it is not there: no title, no app, no count.
//! [`screen`] is the one door: whoever writes windows into anything takes them from it, and
//! `titles_only_leave_through_privacy` fails when new code reads a title by itself. What the Dive
//! may *do* to a window is for `brake.rs`.

use lume_dive_core::config::DiveConfig;
use lume_dive_core::safety::{UNKNOWN_PROGRAM, is_window_blocked};
use lume_wm::{WmAction, WmState, WmWindow};
use serde_json::Value;

use crate::daemon::names_of;

/// The names `w` goes by, or `None` when nobody can tell its program. One that is told, though anybody
/// could have changed it (an app in the folder of the user), is not that: it gets no clicks, and it
/// is no secret.
fn names(w: &WmWindow) -> Option<Vec<String>> {
    let (names, why) = names_of(w);
    (why != Some(UNKNOWN_PROGRAM)).then_some(names)
}

/// Whether nothing of `w` may be shown. What cannot be told counts as private.
pub(crate) fn is_private(w: &WmWindow, config: &DiveConfig) -> bool {
    let known = names(w).filter(|_| !w.app_id.trim().is_empty());
    known.is_none_or(|names| names.iter().any(|name| is_window_blocked(name, &w.title, config)))
        || is_private_name(&w.title, config)
}

/// Whether the name of a tab, or a title, is of something private, as a password manager in a browser.
pub(crate) fn is_private_name(name: &str, config: &DiveConfig) -> bool {
    is_window_blocked(name, name, config)
}

/// The windows as anybody outside may know them: the private ones were never there.
pub(crate) fn screen(wm: &WmState, config: &DiveConfig) -> WmState {
    let windows: Vec<WmWindow> = wm
        .windows
        .iter()
        .filter(|w| !is_private(w, config))
        .map(|w| WmWindow { title: title(w), ..w.clone() })
        .collect();
    let mut workspaces = wm.workspaces.clone();
    for ws in &mut workspaces {
        ws.windows = windows.iter().filter(|w| w.workspace_id == ws.id).count() as i32;
    }
    let focused_window = wm.focused_window.clone().filter(|id| windows.iter().any(|w| w.id == *id));
    WmState { windows, workspaces, focused_window, ..wm.clone() }
}

/// The answer to a model or a client that acts on a window nobody told it of, whether there is none
/// or it is private: the two must read the same.
pub(crate) const NO_SUCH_WINDOW: &str = "refused: there is no window with that id";

/// The window `action` is on, by its id.
pub(crate) fn window_of(action: &WmAction) -> Option<&str> {
    use WmAction as A;
    match action {
        A::FocusWindow { id }
        | A::CloseWindow { id }
        | A::MinimizeWindow { id }
        | A::RestoreWindow { id }
        | A::MoveWindowToWorkspace { id, .. }
        | A::ToggleFloat { id }
        | A::ToggleFullscreen { id } => Some(id),
        _ => None,
    }
}

/// Whether the window `action` is on is one that is told of. An action on none always is.
pub(crate) fn is_on_a_told_window(wm: &WmState, config: &DiveConfig, action: &WmAction) -> bool {
    window_of(action).is_none_or(|id| wm.windows.iter().any(|w| w.id == id && !is_private(w, config)))
}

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
    fn an_app_of_the_users_folder_is_not_an_unknown_one() {
        // no clicks there may be decided elsewhere; to call it private would blind the Dive with Pyxis open
        let dir = std::env::temp_dir().join(format!("lume-dived-own-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("notas");
        std::fs::copy("/bin/bash", &bin).unwrap();
        let start = || std::process::Command::new(&bin).stdin(std::process::Stdio::piped()).spawn();
        // another test that forks now may still hold the copy open
        let mut app = (0..50)
            .find_map(|_| start().map_err(|_| std::thread::sleep(std::time::Duration::from_millis(20))).ok())
            .expect("it starts");
        let config = DiveConfig::default();
        let own = WmWindow { pid: app.id(), ..window("notas", "Lista") };
        let (told, unknown) = (!is_private(&own, &config), is_private(&WmWindow { pid: 0, ..own.clone() }, &config));
        let _ = (app.kill(), app.wait(), std::fs::remove_dir_all(&dir));
        assert_eq!((told, unknown), (true, true));
    }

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
    const TITLES: [(&str, usize); 6] = [
        // compares scenes, whose titles come from `title`; the blocklist; the trace of a scene
        ("actions.rs", 7),
        // the blocklist
        ("brake.rs", 1),
        // the blocklist, and the app a shortcut names
        ("daemon.rs", 3),
        // from `screen`
        ("engine.rs", 1),
        // scenes, and looking for the window of a title
        ("scene.rs", 13),
        // from `screen`
        ("worker_pool.rs", 1),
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
