// SPDX-License-Identifier: GPL-3.0-or-later
//! What of the user's windows may leave this program: to a model, the HUD, the trace or a message.
//!
//! A private window is one from the blocklist, one that shows something from it, or one whose
//! program nobody can tell. For everybody outside it is not there: no title, no app, no count.
//! [`screen`] is the one door: whoever writes windows into anything takes them from it, and
//! `titles_only_leave_through_privacy` fails when new code reads a title by itself. What the Dive
//! may *do* to a window is for `brake.rs`.

use std::collections::BTreeMap;
use std::sync::Mutex;

use lume_dive_core::config::DiveConfig;
use lume_dive_core::safety::{UNKNOWN_PROGRAM, is_window_blocked};
use lume_wm::{WmAction, WmState, WmWindow};
use serde_json::Value;

use crate::daemon::names_of;

/// Why there is no looking, clicking or typing, for the user. It does not say which window.
pub(crate) const PRIVATE: &str = "A private window is on screen";
/// The same for a window of a browser that nobody could tell from an incognito one.
pub(crate) const NOT_SURE: &str = "Dive cannot tell yet whether a browser window on screen is private";
/// What everybody but the user is told in their place: that something private is there is told to no
/// model and no other program.
pub(crate) const NEUTRAL: &str = "refused: this cannot be done with the screen as it is";

/// The names `w` goes by, or `None` when nobody can tell its program. One that is told, though anybody
/// could have changed it (an app in the folder of the user), is not that: it gets no clicks, and it
/// is no secret.
fn names(w: &WmWindow) -> Option<Vec<String>> {
    let (names, why) = names_of(w);
    (why != Some(UNKNOWN_PROGRAM)).then_some(names)
}

/// Why `w` is private, if it is. This is the one answer for the lists, the pictures, what is read, and
/// what is clicked, typed or focused. What cannot be told counts as private.
pub(crate) fn why_private(w: &WmWindow, config: &DiveConfig) -> Option<&'static str> {
    if is_window_blocked(&w.app_id, &w.title, config) || is_private_name(&w.title, config) {
        return Some(PRIVATE);
    }
    let Some(names) = names(w).filter(|_| !w.app_id.trim().is_empty()) else { return Some(UNKNOWN_PROGRAM) };
    if names.iter().any(|name| is_window_blocked(name, &w.title, config)) {
        return Some(PRIVATE);
    }
    let is_one_of = |list: &[&str]| names.iter().any(|n| list.iter().any(|b| n.to_ascii_lowercase().contains(b)));
    let chromium = is_one_of(&CHROMIUM);
    if (chromium || is_one_of(&GECKO)) && (says_private(&w.title) || started_private(w.pid)) {
        return Some(PRIVATE);
    }
    match browser_window(w) {
        _ if !chromium => None,
        Some(incognito) => incognito.then_some(PRIVATE),
        None => Some(NOT_SURE),
    }
}

/// Whether nothing of `w` may be shown.
pub(crate) fn is_private(w: &WmWindow, config: &DiveConfig) -> bool {
    why_private(w, config).is_some()
}

const CHROMIUM: [&str; 8] = ["chrome", "chromium", "brave", "vivaldi", "msedge", "microsoft-edge", "opera", "thorium"];
const GECKO: [&str; 6] = ["firefox", "librewolf", "waterfox", "zen-browser", "floorp", "mullvad"];

/// Whether the title of a browser window says that it is a private one. The browser ends the title
/// with its own words, so what a page writes before them does not count. Firefox adds the mode to its
/// name, in any language: `Mozilla Firefox Private Browsing`. Chromium does not say it here at all.
fn says_private(title: &str) -> bool {
    const FIREFOX: [&str; 4] = ["mozilla firefox", "firefox developer edition", "firefox nightly", "firefox"];
    const MODES: [&str; 11] = [
        "incognito", "inprivate", "private browsing", "private window", "anônim", "anonim", "anónim", "privativ", "navegação privada",
        "navegacao privada", "navegación privada",
    ];
    let title = title.to_lowercase();
    let own = title.rsplit(['—', '–', '-']).next().unwrap_or_default().trim();
    let named = FIREFOX.iter().find(|name| own.contains(*name));
    named.is_some_and(|name| own.len() > name.len()) || MODES.iter().any(|mode| own.contains(mode)) || title.contains("[inprivate]")
}

/// A browser that was started for private windows only.
fn started_private(pid: u32) -> bool {
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let line = String::from_utf8_lossy(&line);
    ["--incognito", "-private-window", "-private ", "-private\0", "--inprivate"].iter().any(|flag| line.contains(flag))
}

/// The windows of Chromium browsers that were told apart: whether each one, by its process and id, is
/// incognito. That never changes while the window lives.
static BROWSER_WINDOWS: Mutex<BTreeMap<(u32, String), bool>> = Mutex::new(BTreeMap::new());

fn browser_window(w: &WmWindow) -> Option<bool> {
    BROWSER_WINDOWS.lock().ok()?.get(&(w.pid, w.id.clone())).copied()
}

/// Whether a window of `wm` still has to be told apart from an incognito one.
pub(crate) fn has_new_browser(wm: &WmState) -> bool {
    wm.windows.iter().any(|w| is_chromium(w) && browser_window(w).is_none())
}

fn is_chromium(w: &WmWindow) -> bool {
    let app = w.app_id.to_ascii_lowercase();
    CHROMIUM.iter().any(|name| app.contains(name))
        || names(w).is_some_and(|names| names.iter().any(|n| CHROMIUM.iter().any(|name| n.to_ascii_lowercase().contains(name))))
}

/// Tells the browser windows of `wm` apart by the names the accessibility tree has for the windows.
pub(crate) fn learn(wm: &WmState, frames: &[&str]) {
    let browsers: Vec<&WmWindow> = wm.windows.iter().filter(|w| is_chromium(w)).collect();
    for w in &browsers {
        let same = browsers.iter().filter(|other| other.title == w.title).count();
        if let Some(incognito) = is_incognito(&w.title, same, frames)
            && let Ok(mut known) = BROWSER_WINDOWS.lock()
        {
            known.insert((w.pid, w.id.clone()), incognito);
        }
    }
}

/// Whether the window called `title` is incognito. Its title is that of any other, and only the name
/// it has for a screen reader ends with the mode, in the language of the browser: `Page - Chromium
/// (Incognito)`. `None` when no name is of this window, or when there are fewer than the `same`
/// windows of that title: one that is not told yet may be the private one.
fn is_incognito(title: &str, same: usize, frames: &[&str]) -> Option<bool> {
    let mode = |name: &str| {
        let name = name.trim();
        let from = name.ends_with([')', '）']).then(|| name.rfind(['(', '（'])).flatten()?;
        Some(name[from..].to_string())
    };
    // The browser may write more in the middle, as that the page plays a sound.
    let page = title.rsplit_once(" - ").map_or(title, |(page, _)| page).trim();
    let named: Vec<&&str> = frames.iter().filter(|name| !page.is_empty() && name.contains(page)).collect();
    if named.iter().any(|name| mode(name).is_some_and(|mode| !title.trim().ends_with(&mode))) {
        return Some(true);
    }
    (named.len() >= same).then_some(false)
}

/// Whether the name of a tab, or a title, is of something private, as a password manager in a browser.
pub(crate) fn is_private_name(name: &str, config: &DiveConfig) -> bool {
    is_window_blocked(name, name, config)
}

/// What a model is told below a list of windows.
pub(crate) const NO_TITLES: &str = "(Titles are not listed. If you cannot tell which window is meant, ask the user.)\n";

/// The windows as anybody outside may know them: the private ones were never there, and no title is
/// told, for it says what a mail is about or who one talks to. The one in front is told with its
/// screen (`scene.rs`).
pub(crate) fn screen(wm: &WmState, config: &DiveConfig) -> WmState {
    let windows: Vec<WmWindow> = wm
        .windows
        .iter()
        .filter(|w| !is_private(w, config))
        .map(|w| WmWindow { title: String::new(), ..w.clone() })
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
            // Written without a scheme: `site.com/reset?token=...`, maybe right after `url:`.
            let authority = word.split(['/', '?', '#']).next().unwrap_or_default();
            let port = authority.rfind(':').filter(|at| authority[at + 1..].chars().all(|c| c.is_ascii_digit()));
            let host = &authority[..port.unwrap_or(authority.len())];
            let from = host.rfind([':', '@', '(', '[', '=', ',', ';', '\'']).map_or(0, |at| at + 1);
            let bare = &host[from..];
            let is_host = bare == "localhost" || bare.contains('.') && bare.chars().any(|c| c.is_ascii_alphabetic());
            // A user and a password stand before the host.
            let keep = if authority[..from].contains('@') { 0 } else { from };
            if is_host && authority.len() < word.len() { format!("{}{}{end}", &word[..keep], site(&word[from..])) } else { format!("{word}{end}") }
        })
        .collect()
}

/// Every text in `v`, as `told` writes it.
fn texts(v: Value, told: &dyn Fn(&str) -> String) -> Value {
    match v {
        Value::String(text) => Value::String(told(&text)),
        Value::Array(items) => Value::Array(items.into_iter().map(|v| texts(v, told)).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, texts(v, told))).collect()),
        other => other,
    }
}

/// [`without_addresses`] for every text in `v`.
pub(crate) fn in_json(v: Value) -> Value {
    texts(v, &without_addresses)
}

/// What leaves the daemon on its socket or for a model. Only the user, in the HUD, reads that
/// something private is on the screen.
pub(crate) fn outside(v: Value, to_the_user: bool) -> Value {
    let v = in_json(v);
    if to_the_user {
        return v;
    }
    texts(v, &|text| [PRIVATE, NOT_SURE, UNKNOWN_PROGRAM].iter().fold(text.to_string(), |text, why| text.replace(why, NEUTRAL)))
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
        assert_eq!(why_private(&window("firefox", "Bitwarden Web Vault"), &config), Some(PRIVATE));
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
        let dir = std::env::temp_dir().join(format!("lume-dived-seen-{}", std::process::id()));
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
        for (text, told) in [
            ("url:segredo.banco.com.br/extrato?token=1", "url:banco.com.br"),
            ("Abrir:loja.com/reset?token=1", "Abrir:loja.com"),
            ("url:a.b.com:8080/x?token=1", "url:b.com"),
            ("(conta.loja.com/x?t=1,2;3)", "(loja.com"),
            ("ana:senha@conta.loja.com/x", "loja.com"),
            ("u=conta.loja.com/x", "u=loja.com"),
        ] {
            assert_eq!(without_addresses(text), told, "{text}");
        }
        assert_eq!(without_addresses("localhost:3000/x?token=1"), "localhost");
    }

    #[test]
    fn a_private_window_of_a_browser_is_private_in_any_language() {
        let config = DiveConfig::default();
        // seen in a VM: Firefox says it in the title
        for title in [
            "Mozilla Firefox Private Browsing", "Exame — Mozilla Firefox Private Browsing", "Exame — Mozilla Firefox Navegação privativa",
            "Exame — Navigation privée de Mozilla Firefox", "Exame - [InPrivate] - Microsoft Edge",
        ] {
            assert_eq!(why_private(&window("firefox", title), &config), Some(PRIVATE), "{title}");
        }
        for title in ["Mozilla Firefox", "How private browsing works — Mozilla Firefox", "Modo anônimo - Wikipédia — Firefox Nightly", "x - y"] {
            assert_eq!(why_private(&window("firefox", title), &config), None, "{title}");
        }
        // and Chromium only to a screen reader
        let normal = "Pagina7 - Chromium";
        for frame in ["Pagina7 - Chromium (Incognito)", "Pagina7 - Chromium (Modo anônimo)", "Pagina7 - Chromium（シークレット モード）", "Pagina7 - Playing audio - Chromium (Incognito)"] {
            assert_eq!(is_incognito(normal, 1, &[frame]), Some(true), "{frame}");
            assert_eq!(is_incognito(normal, 2, &[normal, frame]), Some(true), "nobody knows which of the two is which");
        }
        assert_eq!(is_incognito(normal, 1, &["Outra - Chromium (Incognito)", normal]), Some(false));
        assert_eq!(is_incognito("Lista (3)", 1, &["Lista (3)"]), Some(false), "an app of a site");
        assert_eq!(is_incognito(normal, 2, &[normal]), None, "one of the two is not told yet");
        assert_eq!(is_incognito(normal, 1, &["Outra - Chromium"]), None);
    }

    #[test]
    fn a_chromium_window_is_private_until_it_is_told_apart() {
        let config = DiveConfig::default();
        let w = |id: &str, title: &str| WmWindow { id: id.into(), ..window("chromium", title) };
        let wm = WmState { windows: vec![w("told-1", "Loja - Chromium"), w("told-2", "Exame - Chromium")], ..WmState::default() };
        assert!(has_new_browser(&wm) && screen(&wm, &config).windows.is_empty());
        assert_eq!(why_private(&wm.windows[0], &config), Some(NOT_SURE));
        learn(&wm, &["Loja - Chromium", "Exame - Chromium (Incognito)"]);
        assert_eq!([0, 1].map(|at| why_private(&wm.windows[at], &config)), [None, Some(PRIVATE)]);
        assert!(!has_new_browser(&wm));
        // it goes on to another page, whose name nobody read yet
        assert_eq!(why_private(&w("told-2", "Outra - Chromium"), &config), Some(PRIVATE));
    }

    #[test]
    fn only_the_user_reads_that_something_private_is_there() {
        let reply = serde_json::json!({ "error": format!("no picture: {PRIVATE}"), "payload": [NOT_SURE, UNKNOWN_PROGRAM, "https://a.b.com/x"] });
        let (user, others) = (outside(reply.clone(), true), outside(reply, false));
        assert_eq!(user["error"], format!("no picture: {PRIVATE}"));
        assert_eq!(others, serde_json::json!({ "error": format!("no picture: {NEUTRAL}"), "payload": [NEUTRAL, NEUTRAL, "b.com"] }));
    }

    /// Who reads a title outside this file, and how many times. None of them tells it as it is:
    const TITLES: [(&str, usize); 3] = [
        // compares scenes, whose titles come from `title`; the trace of a scene
        ("actions.rs", 6),
        // the app a shortcut names
        ("daemon.rs", 1),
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
