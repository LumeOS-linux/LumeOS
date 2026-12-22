// SPDX-License-Identifier: GPL-3.0-or-later
//! What of the user's windows may leave this program: to a model, the HUD, the trace or a message.
//!
//! A private window is one from the blocklist, one that shows something from it, or one whose
//! program nobody can tell. For everybody outside it is not there: no title, no app, no count.
//! [`screen`] is the one door: whoever writes windows into anything takes them from it, and
//! `titles_only_leave_through_privacy` fails when new code reads a title by itself. What the Dive
//! may *do* to a window is for `brake.rs`.

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;

use lume_dive_core::config::DiveConfig;
use lume_dive_core::safety::{AGENTS_OFF, UNKNOWN_PROGRAM, commands_agents, is_terminal, is_window_blocked};
use lume_wm::{WmAction, WmState, WmWindow};
use reqwest::Url;
use serde_json::Value;

use crate::daemon::{hands_off, names_of};
use crate::peer::{comes_from, same_app};

/// Why there is no looking, clicking or typing, for the user. It does not say which window.
pub(crate) const PRIVATE: &str = "A private window is on screen";
/// The same for a window of a browser that nobody could tell from an incognito one.
pub(crate) const NOT_SURE: &str = "Dive could not read a window on screen this time, so it left it alone";
/// The same for a browser with no tree at all: Chromium only looks at its start whether anybody wants
/// one. It says nothing of an incognito window, for then the common ones have no tree either.
pub(crate) const OPEN_AGAIN: &str = "Para eu ver este navegador, feche e abra ele de novo";
/// What the user reads while a new browser window is told apart, which takes a moment.
pub(crate) const STILL_READING: &str = "Dive is reading a window that just opened, one moment";
/// Why the user gets an answer without a picture. It does not say which window is the reason.
pub(crate) const NOT_SEEN: &str = "Dive did not see the screen this time.";
/// The same when the window in front is itself one of those.
pub(crate) const NOT_LOOKED_AT: &str = "Dive neither looks at nor reads terminals, Pyxis and code editors: what is on them may be a secret";
/// The one answer to a model that gets no picture, whatever the reason: the rest it could work out.
pub(crate) const NO_PICTURE: &str =
    "no picture of the screen this time: go by the elements of the window in front, and never say that you saw the screen";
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
    if is_of_the_portal(w.pid, portals().as_deref()) {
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
        None if MUTE.lock().is_ok_and(|mute| mute.contains(&w.pid)) => Some(OPEN_AGAIN),
        None => Some(NOT_SURE),
    }
}

/// Whether nothing of `w` may be shown.
pub(crate) fn is_private(w: &WmWindow, config: &DiveConfig) -> bool {
    why_private(w, config).is_some()
}

/// Whether `w` shows what one runs or orders: a terminal, Pyxis, a code editor. What is on it is neither
/// seen nor read, and the Dive may still open it and bring it up. This is the one place that tells.
pub(crate) fn runs_commands(w: &WmWindow, config: &DiveConfig) -> bool {
    names_of(w).0.iter().any(|name| is_terminal(name) || commands_agents(name)) || command_page(w, config).is_some()
}

/// The pages whose address said what they are: the window, by its process and id, its title then, and
/// their entry in the list of the user.
type Pages = BTreeMap<(u32, String), (String, String)>;
static PAGES: Mutex<Pages> = Mutex::new(BTreeMap::new());

/// The entry of `DiveConfig::command_pages` for the page that the browser window `w` shows now, by
/// its title or by the address that was read under that title. It is all that is told of the page.
pub(crate) fn command_page(w: &WmWindow, config: &DiveConfig) -> Option<String> {
    if !is_browser(w) {
        return None;
    }
    let parts: Vec<&str> = w.title.split(['—', '–', '|', '·', '•', '●']).flat_map(|part| part.split(" - ")).map(str::trim).collect();
    // `(3) Pyxis`: a page counts what is new in front of its name
    let name = |part: &str| part.strip_prefix('(').and_then(|rest| rest.split_once(") ")).map_or(part, |(_, name)| name).to_lowercase();
    let shell = |part: &&str| {
        const SHELLS: [&str; 12] = ["bash", "zsh", "fish", "sh", "dash", "ksh", "nu", "tmux", "screen", "login", "ssh", "su"];
        let program = part.split(' ').next().unwrap_or_default();
        part.ends_with(')') && part.contains(" (") && SHELLS.contains(&program.rsplit('/').next().unwrap_or_default())
    };
    let titled = |entry: &&String| {
        !is_address(entry) && (parts.iter().any(|part| name(part) == entry.trim().to_lowercase()) || **entry == "ttyd" && parts.iter().any(shell))
    };
    config.command_pages.iter().find(titled).cloned().or_else(|| {
        let pages = PAGES.lock().ok()?;
        let (title, entry) = pages.get(&(w.pid, w.id.clone()))?;
        (*title == w.title && config.command_pages.contains(entry)).then(|| entry.clone())
    })
}

fn is_address(entry: &str) -> bool {
    entry.contains(['.', ':'])
}

/// Remembers what the addresses of the pages in `w`, as its tree has them, say of it.
pub(crate) fn know_page(w: &WmWindow, addresses: &[String], config: &DiveConfig) {
    let found = config.command_pages.iter().find(|entry| is_address(entry) && addresses.iter().any(|address| is_at(address, entry)));
    if let Ok(mut pages) = PAGES.lock() {
        let window = (w.pid, w.id.clone());
        match found {
            Some(entry) => drop(pages.insert(window, (w.title.clone(), entry.clone()))),
            None => drop(pages.remove(&window)),
        }
    }
}

/// Whether `address` is of what an extension opened, a popup or a side bar: it says of no name what it
/// shows, and a password manager is one. The one that comes with Chromium shows the PDFs.
pub(crate) fn is_an_extension(address: &str) -> bool {
    const PDF: &str = "mhjfbmdgcfjbbpaeojofohoefgiehjai";
    let of = ["chrome-extension://", "moz-extension://", "extension://"].iter().find_map(|scheme| address.strip_prefix(scheme));
    of.is_some_and(|rest| !rest.starts_with(PDF))
}

/// Whether `address` is at `place`: `site.com`, `*.site.com`, or either with a port.
fn is_at(address: &str, place: &str) -> bool {
    let Some((scheme, rest)) = address.split_once("://") else { return false };
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or_default().rsplit('@').next().unwrap_or_default().to_lowercase();
    let port_of = |at: &str| at.rsplit_once(':').filter(|(_, port)| !port.is_empty() && port.chars().all(|c| c.is_ascii_digit())).map(|(host, port)| (host.to_string(), port.to_string()));
    let (host, port) = port_of(&authority).unwrap_or((authority, if scheme.eq_ignore_ascii_case("https") { "443" } else { "80" }.into()));
    let place = place.trim().to_lowercase();
    let (wanted, wanted_port) = port_of(&place).map_or((place, None), |(host, port)| (host, Some(port)));
    let host = host.trim_end_matches('.');
    let here = matches!(host, "127.0.0.1" | "[::1]" | "0.0.0.0") && wanted == "localhost";
    let named = here || host == wanted || wanted.strip_prefix("*.").is_some_and(|site| host.strip_suffix(site).is_some_and(|sub| sub.ends_with('.')));
    named && wanted_port.is_none_or(|wanted| wanted == port)
}

/// Why the Dive neither clicks nor types in `w`, if so: `hands_off` goes by the program, and this by
/// the page too.
pub(crate) fn why_hands_off(w: &WmWindow, config: &DiveConfig) -> Option<&'static str> {
    hands_off(w).or_else(|| command_page(w, config).map(|_| AGENTS_OFF))
}

/// Why nothing on `w` is looked at or read, if so. One that is not private is still told of.
pub(crate) fn why_unseen(w: &WmWindow, config: &DiveConfig) -> Option<&'static str> {
    why_private(w, config).or_else(|| runs_commands(w, config).then_some(NOT_LOOKED_AT))
}

/// The processes that show the file dialogs of the desktop for other apps. `None` while nobody knows.
static PORTALS: Mutex<Option<Vec<u32>>> = Mutex::new(if cfg!(test) { Some(Vec::new()) } else { None });
/// The processes that had a window when [`PORTALS`] was read.
static PROGRAMS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Whether a program in `wm` had no window yet when the portals were read: it may be a new one.
pub(crate) fn has_new_program(wm: &WmState) -> bool {
    let known = PROGRAMS.lock().map(|known| known.clone()).unwrap_or_default();
    portals().is_none() || wm.windows.iter().any(|w| !known.contains(&w.pid))
}

pub(crate) fn know_portals(wm: &WmState, programs: Option<Vec<u32>>) {
    if let (Ok(mut known), Ok(mut seen)) = (PORTALS.lock(), PROGRAMS.lock()) {
        *known = programs;
        *seen = wm.windows.iter().map(|w| w.pid).collect();
    }
}

fn portals() -> Option<Vec<u32>> {
    PORTALS.lock().ok()?.clone()
}

/// Whether the window of `pid` may be a file dialog of the portal: it says nothing of the app it is
/// for, which may be a private one.
fn is_of_the_portal(pid: u32, portals: Option<&[u32]>) -> bool {
    pid == 0 || portals.is_none_or(|programs| comes_from(pid, programs))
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

/// The browsers that show no window at all in the accessibility tree, not even a common one.
static MUTE: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn browser_window(w: &WmWindow) -> Option<bool> {
    BROWSER_WINDOWS.lock().ok()?.get(&(w.pid, w.id.clone())).copied()
}

/// The windows that a request waited for, by their process and id: each one only once, for one that never
/// says what it is would slow down every request.
static WAITED: Mutex<Vec<(u32, String)>> = Mutex::new(Vec::new());

fn is_untold(w: &WmWindow, config: &DiveConfig) -> bool {
    why_private(w, config).is_some_and(|why| why == NOT_SURE || why == OPEN_AGAIN)
}

/// Whether it is worth waiting a moment for a browser window of `wm` that is still to be told apart.
pub(crate) fn may_soon_be_told(wm: &WmState, config: &DiveConfig) -> bool {
    let waited = WAITED.lock().map(|waited| waited.clone()).unwrap_or_default();
    wm.windows.iter().any(|w| is_untold(w, config) && !waited.contains(&(w.pid, w.id.clone())))
}

pub(crate) fn waited_for(wm: &WmState, config: &DiveConfig) {
    if let Ok(mut waited) = WAITED.lock() {
        waited.extend(wm.windows.iter().filter(|w| is_untold(w, config)).map(|w| (w.pid, w.id.clone())));
    }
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

/// Whether `w` is of a browser: a page or a side bar in it may be private, and only its tree tells.
pub(crate) fn is_browser(w: &WmWindow) -> bool {
    names_of(w).0.iter().any(|n| CHROMIUM.iter().chain(&GECKO).any(|name| n.to_ascii_lowercase().contains(name)))
}

/// Tells the browser windows of `wm` apart by the names the accessibility tree has for the windows of
/// each process.
pub(crate) fn learn(wm: &WmState, frames: &[(u32, &str)]) {
    let browsers: Vec<&WmWindow> = wm.windows.iter().filter(|w| is_chromium(w)).collect();
    if let Ok(mut mute) = MUTE.lock() {
        let has_tree = |w: &&&WmWindow| frames.iter().any(|(pid, _)| same_app(w.pid, *pid));
        *mute = browsers.iter().filter(|w| !has_tree(w)).map(|w| w.pid).collect();
    }
    for w in &browsers {
        let own: Vec<&str> = frames.iter().filter(|(pid, _)| same_app(w.pid, *pid)).map(|(_, name)| *name).collect();
        let others: Vec<&str> = browsers.iter().filter(|o| o.pid == w.pid && o.id != w.id).map(|o| o.title.as_str()).collect();
        if let Some(incognito) = is_incognito(&w.title, &others, &own, has_tabs(w))
            && let Ok(mut known) = BROWSER_WINDOWS.lock()
        {
            known.insert((w.pid, w.id.clone()), incognito);
        }
    }
}

/// Whether `w` is a window with tabs, and not that of one site, which has another `app_id`.
fn has_tabs(w: &WmWindow) -> bool {
    const BROWSERS: [&str; 14] = [
        "google-chrome", "google-chrome-stable", "google-chrome-beta", "google-chrome-unstable", "com.google.chrome", "chromium", "chromium-browser",
        "org.chromium.chromium", "brave-browser", "com.brave.browser", "microsoft-edge", "com.microsoft.edge", "vivaldi-stable", "opera",
    ];
    BROWSERS.contains(&w.app_id.to_ascii_lowercase().as_str())
}

/// Whether the window called `title` is incognito, or of a guest. Its title is that of any other, and
/// only the name it has for a screen reader ends with the mode, in the language of the browser: `Page
/// - Chromium (Incognito)`. `others` are the titles of the other windows of its process and `frames`
/// all the names in its tree, which may be a beat late. The answer is for as long as the window lives,
/// so `None` while one of them has no name yet, or a name with a mode is of no other window for sure.
fn is_incognito(title: &str, others: &[&str], frames: &[&str], has_tabs: bool) -> Option<bool> {
    let browser = title.rsplit(" - ").next().unwrap_or_default().trim();
    let with_mode = |name: &str| {
        let name = name.trim();
        let Some(from) = name.ends_with([')', '）']).then(|| name.rfind(['(', '（'])).flatten() else { return false };
        // `Page - Google Chrome - Ana (work)` is of a profile with a name like that.
        let mut parts = name[..from].rsplit(" - ").map(str::trim);
        let (last, before) = (parts.next().unwrap_or_default(), parts.next());
        !(has_tabs && before == Some(browser) && !last.starts_with(browser))
    };
    // The name begins with the page, and more may follow, as that it plays a sound. When it fits two
    // windows, `Shop` and `Shop - offers`, it is of the one with the longer page.
    let page = |title: &str| title.rsplit_once(" - ").map_or(title, |(page, _)| page).trim().to_string();
    let begins = |name: &str, page: &str| {
        let rest = name.trim().strip_prefix(page).filter(|_| !page.is_empty());
        rest.is_some_and(|rest| rest.is_empty() || rest.trim_start().starts_with(['-', '(', '（']))
    };
    let title = title.trim();
    let pages: Vec<String> = std::iter::once(&title).chain(others).map(|title| page(title)).collect();
    let is_of = |name: &str, title: &str| {
        let own = page(title);
        begins(name, &own) && !pages.iter().any(|other| other.len() > own.len() && begins(name, other))
    };
    let (private, common): (Vec<&str>, Vec<&str>) =
        frames.iter().filter(|name| !name.trim().is_empty()).partition(|name| with_mode(name) && !title.ends_with(name.trim()));
    let same = 1 + others.iter().filter(|other| other.trim() == title).count();
    match private.iter().filter(|name| is_of(name, title)).count() {
        0 => {}
        // With a common one of the same title nobody knows which is which, until one goes on.
        some => return (some >= same).then_some(true),
    }
    let all_named = private.len() + common.len() > others.len();
    let told = common.iter().filter(|name| is_of(name, title)).count() >= same;
    let of_others = private.iter().all(|name| others.iter().any(|other| other.trim() != title && is_of(name, other)));
    (all_named && told && of_others).then_some(false)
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

/// What is written where an address was and its domain could not be told for certain.
const NO_DOMAIN: &str = "…";
/// Schemes that are of no site, told by themselves. Any other could be anything, so it is not.
const NO_SITE: [&str; 12] =
    ["data", "file", "blob", "javascript", "about", "chrome", "view-source", "magnet", "tel", "sms", "intent", "content"];

/// All that is told of an address: the domain somebody registered. No user, password, subdomain,
/// port, path or parameter; for anything but a site, only its scheme. Nothing when the address does
/// not read whole: what is left of one that was cut by hand may be the secret.
pub(crate) fn site(address: &str) -> Option<String> {
    let (scheme, rest) = address.split_once("://").unwrap_or(("http", address));
    let scheme = scheme.to_ascii_lowercase();
    if !matches!(scheme.as_str(), "http" | "https" | "ws" | "wss" | "ftp") {
        return NO_SITE.contains(&scheme.as_str()).then(|| format!("{scheme}:"));
    }
    let read = Url::parse(&format!("{scheme}://{rest}")).ok()?;
    // The library decodes and folds a host, so one with anything else in it is told by nobody: it must
    // be written as it reads. A name only this network knows is not a domain.
    let authority = rest.split(['/', '\\', '?', '#']).next()?.rsplit('@').next()?;
    if let Some((ip, _)) = authority.strip_prefix('[').and_then(|host| host.split_once(']')) {
        let ip: Ipv6Addr = ip.parse().ok()?;
        return (read.host_str()? == format!("[{ip}]")).then(|| format!("[{ip}]"));
    }
    let host = authority.split(':').next()?.trim_end_matches('.');
    if host.is_empty() || !host.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_')) {
        return None;
    }
    if host.eq_ignore_ascii_case("localhost") {
        return Some("localhost".into());
    }
    let same = Url::parse(&format!("{scheme}://{host}")).ok()?;
    if same.host_str()? != read.host_str()?.trim_end_matches('.') {
        return None;
    }
    // `http://12345678/` reads as an address of numbers too
    if read.host_str()?.parse::<Ipv4Addr>().is_ok() {
        return host.parse::<Ipv4Addr>().ok().map(|ip| ip.to_string());
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 || labels.iter().any(|label| label.is_empty()) {
        return None;
    }
    // `com.br`, `co.uk`: below a country a short name, or one of these, is not somebody's yet.
    let shared = |name: &str| name.chars().count() <= 3 || matches!(name, "info" | "blog" | "mobi" | "coop" | "asso");
    let country = labels.last().is_some_and(|l| l.chars().count() == 2);
    let keep = if country && labels.len() > 2 && shared(labels[labels.len() - 2]) { 3 } else { 2 };
    Some(labels[labels.len().saturating_sub(keep)..].join("."))
}

/// `text` without the addresses in it. A word goes as it is only when it is clearly plain text or a
/// bare domain. Any other, with a scheme, an `@`, a slash or a colon inside, leaves the [`site`] that is
/// in it, or nothing at all. An address ends only at a space: what follows it is taken for a part of it.
pub(crate) fn without_addresses(text: &str) -> String {
    // The words of a JSON are its strings: read as one text, a comma would be a part of the address.
    if text.starts_with(['{', '['])
        && let Ok(v) = serde_json::from_str::<Value>(text)
        && keys_are_plain(&v)
    {
        let told = texts(v.clone(), &without_addresses);
        return if told == v { text.to_string() } else { told.to_string() };
    }
    let around = |c: char| c.is_ascii_punctuation() && !matches!(c, '[' | ']' | '/' | '\\' | '@' | '%' | '=') || "«»“”‘’…".contains(c);
    text.split_inclusive(char::is_whitespace)
        .map(|word| {
            let word_only = word.trim_end_matches(char::is_whitespace);
            let core = word_only.trim_matches(around);
            if is_plain(core) || is_plain(core.trim_matches(['[', ']'])) || is_plain_quoted(core) {
                return word.to_string();
            }
            let at = word_only.find(core).unwrap_or(0);
            format!("{}{}{}", &word_only[..at], what_is_left(core), &word[at + core.len()..])
        })
        .collect()
}

fn keys_are_plain(v: &Value) -> bool {
    match v {
        Value::Array(items) => items.iter().all(keys_are_plain),
        Value::Object(map) => map.iter().all(|(key, v)| without_addresses(key) == *key && keys_are_plain(v)),
        _ => true,
    }
}

/// Words of the Dive itself that look like an address.
const OWN_WORDS: [&str; 9] = [
    "look:mark", "look:cell", "coords:auto", "coords:global", "coords:capture", "coords:norm1000", "vision:haiku", "vision:haiku+snap",
    "vision:haiku+snap+scroll",
];

/// Whether `word` has a separator that is not written as one: encoded, once or more, or in one of the
/// characters that look like it. Nobody can tell what is the host there.
fn hides_a_separator(word: &str) -> bool {
    let encoded = word.as_bytes().windows(3).any(|w| w[0] == b'%' && w[1].is_ascii_hexdigit() && w[2].is_ascii_hexdigit());
    encoded || word.contains(['／', '＼', '⁄', '∕', '⧸', '⟋', '╱', '：', '∶', '＠', '？', '＃', '＆', '＝', '；', '％'])
}

/// Whether nothing in `word` can be more of an address than its domain.
fn is_plain(word: &str) -> bool {
    let digits = |part: &str| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ','));
    let letters = |part: &str| !part.is_empty() && part.chars().all(char::is_alphabetic);
    // the file of a kept picture, in the trace
    let picture = word.strip_prefix("pictures/").and_then(|name| name.strip_suffix(".jpg"));
    if picture.is_some_and(|name| name.chars().all(|c| c.is_ascii_digit() || c == '-')) {
        return true;
    }
    if !word.contains(char::is_alphanumeric) || word.parse::<std::net::IpAddr>().is_ok() || OWN_WORDS.contains(&word) {
        return true;
    }
    if word.contains('\\') || hides_a_separator(word) {
        return false;
    }
    // the name of a person on a site
    let word = word.strip_prefix('@').filter(|name| !name.contains('.')).unwrap_or(word);
    if word.contains('@') {
        return false;
    }
    if word.contains(':') {
        // 10:30, 16:9, 2026-12-22T10:30:15.123-03:00
        let clock = |time: &str| time.split(':').all(|part| digits(part) && part.split(['.', ',']).all(|n| n.len() <= 3));
        let stamp = word.split_once('T').filter(|(day, _)| day.len() == 10 && day.chars().all(|c| c.is_ascii_digit() || c == '-'));
        return clock(word) || stamp.is_some_and(|(_, time)| time.chars().all(|c| c.is_ascii_digit() || ":.+-Z".contains(c)));
    }
    if word.contains('/') {
        // e/ou, km/h, 22/12/2026
        return word.split('/').count() <= 3 && word.split('/').all(|part| digits(part) && part.len() <= 4 || letters(part) && part != "localhost");
    }
    if !word.contains('.') && !word.to_ascii_lowercase().contains("localhost") {
        return true;
    }
    // With a dot it may be a host, and then nothing but a name may be there: `site.com`, `notas.txt`,
    // `v1.2.3`, and not `site.com?token=...`. Or it is a number: `R$3.50`, `99.9%`.
    word.chars().all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_')) || digits(word.trim_matches(['R', '$', '€', '£', '%', '+', '-', '~', '±']))
}

/// The same for pieces of a JSON or of HTML that lost its end, as `"notas.txt","type":"click"`. A quote
/// may also be inside an address, so nothing may come after a domain that could go on from it.
fn is_plain_quoted(word: &str) -> bool {
    let quote = |c: char| matches!(c, '"' | '<' | '>' | '`');
    let mut host = None;
    word.contains(quote)
        && word.split(quote).enumerate().all(|(at, piece)| {
            let goes_on = host.is_some_and(|host| {
                piece.contains(['?', '#', '&', '=', ';', '/']) || at == host + 1 && piece.starts_with(char::is_alphanumeric)
            });
            if piece.contains('.') {
                host = Some(at);
            }
            !goes_on && is_plain(piece.trim_matches([',', ':', '{', '}', '[', ']', '(', ')', '=', ' ']))
        })
}

/// What is told of an address: its site, the scheme when it is of no site, or that there was one.
fn what_is_left(word: &str) -> String {
    let named = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.');
    if let Some(at) = word.find("://") {
        let from = word[..at].rfind(|c: char| !named(c)).map_or(0, |i| i + word[i..].chars().next().map_or(1, char::len_utf8));
        return site(&word[from..]).unwrap_or_else(|| NO_DOMAIN.into());
    }
    if let Some((scheme, _)) = word.split_once(':')
        && NO_SITE.contains(&scheme.to_ascii_lowercase().as_str())
    {
        return format!("{scheme}:");
    }
    if hides_a_separator(word) {
        return NO_DOMAIN.into();
    }
    let rest = word.strip_prefix("//").unwrap_or(word);
    let authority = rest.split(['/', '\\', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    if let Some((ip, _)) = host.trim_start_matches('[').split_once(']').filter(|(ip, _)| ip.parse::<Ipv6Addr>().is_ok()) {
        return format!("[{ip}]");
    }
    // a word before the host, as in `url:site.com`, or a port after it
    let is_host = |part: &&str| {
        let named = part.contains('.') && part.split('.').all(|label| !label.is_empty() && label.chars().all(|c| c.is_alphanumeric() || c == '-' || c == '_'));
        named || *part == "localhost"
    };
    let mut hosts = host.split([':', '=', '(', '[', ',', ';', '&', '"', '<', '>', '`', '\'']).filter(is_host);
    // with two, nobody can tell which of them is the host
    let only = hosts.next().filter(|_| hosts.next().is_none());
    only.and_then(site).unwrap_or_else(|| NO_DOMAIN.into())
}

/// Every text in `v`, as `told` writes it.
fn texts(v: Value, told: &dyn Fn(&str) -> String) -> Value {
    match v {
        Value::String(text) => Value::String(told(&text)),
        Value::Array(items) => Value::Array(items.into_iter().map(|v| texts(v, told)).collect()),
        Value::Object(map) => {
            // a picture is no text
            Value::Object(map.into_iter().map(|(k, v)| if k == "base64" { (k, v) } else { let v = texts(v, told); (k, v) }).collect())
        }
        other => other,
    }
}

/// Every text in `v` as anybody but the user may read it, in the trace too, which a model reviews: no
/// address, and nothing that says that a private window is there.
pub(crate) fn in_json(v: Value) -> Value {
    const REASONS: [&str; 4] = [PRIVATE, NOT_SURE, OPEN_AGAIN, UNKNOWN_PROGRAM];
    texts(v, &|text| REASONS.iter().fold(without_addresses(text), |text, why| text.replace(why, NEUTRAL)))
}

/// What leaves the daemon on its socket or for a model. Only the user, in the HUD, reads that
/// something private is on the screen.
pub(crate) fn outside(v: Value, to_the_user: bool) -> Value {
    if to_the_user { texts(v, &without_addresses) } else { in_json(v) }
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
            assert_eq!(site(address).as_deref(), Some(told), "{address}");
            assert_eq!(without_addresses(&format!("abre \"{address}\" já")), format!("abre \"{told}\" já"));
        }
        assert_eq!(without_addresses("vê loja.com/a?chave=1\ne x@loja.com e/ou 22/12, 3.5/2"), "vê loja.com\ne loja.com e/ou 22/12, 3.5/2");
        assert_eq!(without_addresses("é:https://a.com/x"), "a.com");
        for (text, told) in [
            ("url:segredo.banco.com.br/extrato?token=1", "banco.com.br"),
            ("Abrir:loja.com/reset?token=1", "loja.com"),
            ("url:a.b.com:8080/x?token=1", "b.com"),
            ("(conta.loja.com/x?t=1,2;3)", "(loja.com)"),
            ("ana:senha@conta.loja.com/x", "loja.com"),
            ("u=conta.loja.com/x", "loja.com"),
        ] {
            assert_eq!(without_addresses(text), told, "{text}");
        }
        assert_eq!(without_addresses("localhost:3000/x?token=1"), "localhost");
    }

    #[test]
    fn a_word_passes_only_when_it_is_plain_text() {
        // R-SAIDAS A3, and what is left of each
        for (address, told) in [
            ("data:text/plain,segredo-123", "data:"),
            ("data:text/html;base64,c2VncmVkby0xMjM=", "data:"),
            ("file:/home/ana/segredo-123.txt", "file:"),
            ("blob:null/segredo-123", "blob:"),
            ("//conta.banco.com.br/extrato?token=segredo-123", "banco.com.br"),
            ("192.168.1.10/admin?token=segredo-123", "192.168.1.10"),
            ("[::1]:3000/admin?token=segredo-123", "[::1]"),
            ("яндекс.рф/mail?token=segredo-123", "яндекс.рф"),
            ("银行.中国/conta?token=segredo-123", "银行.中国"),
            ("ver:site.com/reset?token=segredo-123", "site.com"),
            ("url:banco.com.br/extrato?conta=segredo-123", "banco.com.br"),
            ("ana:segredo-123@banco.com.br", "banco.com.br"),
            ("banco.com.br\\conta\\segredo-123", "banco.com.br"),
            // a bare domain goes as it is: the limit that was accepted
            ("loja.banco.com.br", "loja.banco.com.br"),
            ("banco.com.br?token=segredo-123", "banco.com.br"),
            ("ana@banco.com.br", "banco.com.br"),
            ("ana:segredo-123", "…"),
            ("/home/ana/segredo-123.txt", "…"),
            ("C:\\Users\\ana\\segredo-123", "…"),
            ("conta/segredo-123", "…"),
            ("banco.com.br%2Freset%3Ftoken%3Dsegredo-123", "…"),
            ("mailto:ana@banco.com.br?body=segredo-123", "banco.com.br"),
            ("view-source:https://banco.com.br/segredo-123", "banco.com.br"),
            ("localhost/segredo-123", "localhost"),
        ] {
            let text = without_addresses(&format!("vê ({address}), já"));
            assert_eq!(text, format!("vê ({told}), já"), "{address}");
            assert_eq!(without_addresses(&text), text, "and again changes nothing");
        }
        let plain = "Olá, @ana! Reunião às 10:30 (16:9) e/ou 22/12/2026; km/h, TCP/IP. C# é nº 1: \"notas.txt\" v1.2.3 192.168.0.1 50% a+b=c R$ 3,50 «sim» / … 2026-12-22T06:28:33.123-03:00";
        assert_eq!(without_addresses(plain), plain);
    }

    #[test]
    fn an_address_that_does_not_read_whole_leaves_nothing() {
        // R-SAIDAS2 S2: the five of the review, and what else hides where the host ends
        for (address, told) in [
            ("https://conta.banco.com.br%2Fextrato%3Ftoken%3Dsegredo-123", "…"),
            ("https://conta.banco.com.br／extrato？token=segredo-123", "…"),
            ("https://conta.banco.com.br？token=segredo-123", "…"),
            ("http://[segredo-123]/x", "…"),
            ("https://banco.com.br/a\"b/segredo", "banco.com.br"),
            ("https://banco.com.br%252Fsegredo", "…"),
            ("https%253A%252F%252Fbanco.com.br%252Fsegredo", "…"),
            ("https://banco.com.br:segredo/x", "…"),
            ("https://ana:segredo/123@banco.com.br/x", "…"),
            ("https://segredo-123/x", "…"),
            ("https://123456789/x", "…"),
            ("https://banco.com.br⁄segredo-123", "…"),
            ("segredo-123://banco.com.br/x", "…"),
            ("banco.com.br;token=segredo.abc", "…"),
            ("https://banco.com.br/x\",\"segredo\":\"y", "banco.com.br"),
        ] {
            assert_eq!(without_addresses(&format!("vê ({address}), já")), format!("vê ({told}), já"), "{address}");
        }
        // JSON is read as such, with nothing lost after an address
        let json = r#"{"act":[{"type":"click","name":"https://a.banco.com.br/segredo"}],"why":"abrir notas.txt"}"#;
        let read = |text: &str| serde_json::from_str::<Value>(text).unwrap();
        assert_eq!(read(&without_addresses(json)), read(&json.replace("https://a.banco.com.br/segredo", "banco.com.br")));
        assert_eq!(without_addresses(r#"{"https://a.com/segredo":1}"#).find("segredo"), None);
        for plain in [r#"{"act":[{"type":"click","element":7,"name":"notas.txt"},{"ty"#, "R$3.50 99.9% v1.2.3 1.234,56 loja.com.br U.S.A."] {
            assert_eq!(without_addresses(plain), plain);
        }
    }

    #[test]
    fn what_common_text_loses() {
        // titles and buttons as people write them: these stay whole
        for text in [
            "Abrir/Fechar", "Aceitar e/ou recusar", "Salvar como…", "Página 1/10", "Reunião 22/12/2026 às 14:30", "Windows/Linux/macOS",
            "Relatório final.docx - LibreOffice Writer", "Re: Proposta comercial", "Preço: R$ 1.299,90 (10% off)", "Tela cheia (F11)", "Wi-Fi: conectado",
            "\"O Hobbit\" - Wikipédia", "Você tem 3 mensagens!", "Atendimento 24/7", "50 km/h", "Dr. João, S.A.", "Loja – Ofertas | Início", "Curtir · Comentar · Compartilhar",
        ] {
            assert_eq!(without_addresses(text), text);
        }
        // and these lose a word, for it could be a part of an address
        for (text, told) in [
            ("Atalho Ctrl/Cmd+K", "Atalho …"),
            ("Wi-Fi/Bluetooth", "…"),
            ("C++/Rust para iniciantes", "… para iniciantes"),
            ("R$/kg", "…"),
            ("Assunto:Proposta comercial", "… comercial"),
            ("Aberto das 12:30–13:00", "Aberto das …"),
            ("Nome/CPF/E-mail/Telefone", "…"),
            ("Início/Vendas/Relatórios/2026", "…"),
            ("Contato: ana@loja.com.br", "Contato: loja.com.br"),
            ("main.rs:42 - Editor", "main.rs - Editor"),
            ("Desconto%20especial.pdf", "…"),
        ] {
            assert_eq!(without_addresses(text), told, "{text}");
        }
    }

    #[test]
    fn no_secret_leaves_in_any_mix_of_scheme_separator_and_encoding() {
        const SECRET: &str = "girafa-9137";
        let code = |text: &str| text.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect::<String>();
        let schemes = ["", "//", "url:", "http://", "https://", "HTTPS://", "wss://", "ftp://", "view-source:https://", "x-app://", "https:／／"];
        let users = [String::new(), format!("{SECRET}@"), format!("ana:{SECRET}@"), format!("{SECRET}:{SECRET}@"), format!("a@{SECRET}@")];
        let hosts = ["banco.com.br", "conta.banco.com.br", "banco.com.br.", "localhost", "192.168.0.1", "[::1]", "яндекс.рф"];
        let separators = [
            "/", "\\", "?", "#", ":", ";", "&", "=", "//", "/a\"", "/a<", "/a'", "／", "＼", "？", "＃", "：", "＆", "＝", "；", "⁄", "∕", "⧸", "?t=", "/?t=", ":80/", ";t=", ":443?t=",
        ];
        let mut tried = 0;
        for scheme in schemes {
            for user in &users {
                for host in hosts {
                    for separator in separators {
                        let plain = format!("{scheme}{user}{host}{separator}{SECRET}");
                        // only the separator, encoded once and twice, and then all of it
                        let (once, twice) = (code(separator), code(&code(separator)));
                        let mixes = [
                            format!("{scheme}{user}{host}{once}{SECRET}"),
                            format!("{scheme}{user}{host}{twice}{SECRET}"),
                            code(&plain),
                            code(&code(&plain)),
                            plain,
                        ];
                        for address in mixes {
                            for text in [address.clone(), format!("abre \"{address}\", já"), format!("<a href=\"{address}\">x</a>"), serde_json::json!({ "url": address }).to_string()] {
                                let told = without_addresses(&text);
                                assert!(!told.contains("girafa") && !told.contains("9137"), "{text} -> {told}");
                                tried += 1;
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(tried, schemes.len() * users.len() * hosts.len() * separators.len() * 5 * 4);
    }

    #[test]
    fn a_file_dialog_of_the_portal_is_private() {
        let me = std::process::id();
        let mut other = std::process::Command::new("sleep").arg("20").spawn().unwrap();
        assert!(is_of_the_portal(other.id(), Some(&[me])), "the dialog was started by it");
        assert!(is_of_the_portal(me, None), "nobody knows");
        assert!(is_of_the_portal(0, Some(&[])));
        assert!(!is_of_the_portal(me, Some(&[])) && !is_of_the_portal(me, Some(&[other.id()])));
        let _ = other.kill();
        let _ = other.wait();
    }

    #[test]
    fn a_page_that_is_a_terminal_or_pyxis_is_known_by_its_name() {
        let config = DiveConfig::default();
        let page = |app: &str, title: &str| command_page(&window(app, title), &config);
        for (app, title, name) in [
            ("firefox", "Pyxis — Mozilla Firefox", "Pyxis"),
            ("google-chrome", "PyxisAI - Google Chrome", "PyxisAI"),
            ("chrome-abcdef-Default", "Pyxis", "Pyxis"),
            ("google-chrome", "(3) Pyxis - Google Chrome", "Pyxis"),
            ("google-chrome", "Conversa secreta - Pyxis - Google Chrome", "Pyxis"),
            ("firefox", "● main.rs - cofre - code-server — Mozilla Firefox", "code-server"),
            ("firefox", "bash (gr08) — Mozilla Firefox", "ttyd"),
            ("firefox", "vim segredo | /bin/zsh -l (gr08) — Mozilla Firefox", "ttyd"),
            ("firefox", "Untitled.ipynb - JupyterLab — Mozilla Firefox", "JupyterLab"),
        ] {
            assert_eq!(page(app, title).as_deref(), Some(name), "{title}");
            assert_eq!(why_unseen(&window("firefox", title), &config), Some(NOT_LOOKED_AT), "{title}");
            assert!(why_hands_off(&window("firefox", title), &config).is_some(), "{title}");
        }
        // the names in the text of a page, and the same title in an app that is no browser
        for (app, title) in [
            ("firefox", "Como instalar o Pyxis no Linux — Mozilla Firefox"), ("firefox", "Loja (Brasil) — Mozilla Firefox"),
            ("firefox", "fish tacos (receita) e mais — Mozilla Firefox"), ("lume-files", "Pyxis"),
        ] {
            assert_eq!(page(app, title), None, "{title}");
        }
        // the list is the user's
        let own = DiveConfig { command_pages: vec!["Grafana".into()], ..DiveConfig::default() };
        assert_eq!(command_page(&window("firefox", "Pyxis"), &own), None);
        assert_eq!(command_page(&window("firefox", "Discos - Grafana"), &own).as_deref(), Some("Grafana"));
    }

    #[test]
    fn a_page_is_known_by_its_address_while_it_is_there() {
        for (address, place, is) in [
            ("https://pyxis.asterly.dev/chat/1", "pyxis.asterly.dev", true),
            ("https://ana.pyxishub.app/", "*.pyxishub.app", true),
            ("https://pyxishub.app.golpe.com/", "*.pyxishub.app", false),
            ("https://golpe.com/pyxis.asterly.dev", "pyxis.asterly.dev", false),
            ("http://localhost:4751/x", "localhost:4751", true),
            ("http://127.0.0.1:4751/", "localhost:4751", true),
            ("http://[::1]:4747/", "localhost:4747", true),
            ("http://localhost:3000/", "localhost:4751", false),
            ("http://localhost/", "localhost:4751", false),
        ] {
            assert_eq!(is_at(address, place), is, "{address} {place}");
        }
        let config = DiveConfig::default();
        let at = |title: &str| WmWindow { id: "by-address".into(), ..window("firefox", title) };
        assert_eq!(command_page(&at("Conversa"), &config), None);
        know_page(&at("Conversa"), &["https://loja.com/".into(), "http://localhost:4751/c/9".into()], &config);
        assert_eq!(command_page(&at("Conversa"), &config).as_deref(), Some("localhost:4751"));
        assert_eq!(command_page(&at("Loja"), &config), None, "another tab");
        know_page(&at("Conversa"), &["https://loja.com/".into()], &config);
        assert_eq!(command_page(&at("Conversa"), &config), None);
    }

    #[test]
    fn terminals_and_apps_that_command_agents_are_told_and_not_seen() {
        let config = DiveConfig::default();
        for app in ["foot", "com.gr08.Term", "herdr", "asterly-pyxis", "code", "t3code"] {
            let w = window(app, "x");
            assert_eq!((why_private(&w, &config), why_unseen(&w, &config)), (None, Some(NOT_LOOKED_AT)), "{app}");
        }
        for app in ["firefox", "lume-edit", "gr08-edit", "lume-files"] {
            assert_eq!(why_unseen(&window(app, "x"), &config), None, "{app}");
        }
        assert_eq!(why_unseen(&window("org.keepassxc.KeePassXC", "x"), &config), Some(PRIVATE));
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
        let tabs = |title: &str, others: &[&str], frames: &[&str]| is_incognito(title, others, frames, true);
        for frame in ["Pagina7 - Chromium (Incognito)", "Pagina7 - Chromium (Modo anônimo)", "Pagina7 - Chromium（シークレット モード）", "Pagina7 - Playing audio - Chromium (Incognito)", "Pagina7 - Chromium (Guest)"] {
            assert_eq!(tabs(normal, &[], &[frame]), Some(true), "{frame}");
            assert_eq!(tabs(normal, &[normal], &[normal, frame]), None, "nobody knows which of the two is which");
            assert_eq!(tabs(normal, &[normal], &[frame, frame]), Some(true), "both are");
        }
        assert_eq!(tabs(normal, &["Outra - Chromium"], &["Outra - Chromium (Incognito)", normal]), Some(false));
        assert_eq!(tabs(normal, &[normal], &[normal]), None, "one of the two is not told yet");
        assert_eq!(tabs(normal, &[], &["Outra - Chromium"]), None);
        // its own name is still that of the page before, and another window has a page that begins alike
        assert_eq!(tabs("Banco - Chromium", &["Banco do Brasil - Chromium"], &["New Tab - Chromium (Incognito)", "Banco do Brasil - Chromium"]), None);
        assert_eq!(tabs("Banco - Chromium", &["Banco do Brasil - Chromium"], &["Banco do Brasil - Chromium"]), None, "or it has none at all");
        // a common one is not taken for an incognito one with a longer name, for that would last
        for longer in ["Loja de webcams", "Loja - ofertas"] {
            let other = format!("{longer} - Chromium");
            let private = format!("{other} (Incognito)");
            assert_eq!(tabs("Loja - Chromium", &[&other], &["Loja - Chromium", &private]), Some(false), "{longer}");
            assert_eq!(tabs(&other, &["Loja - Chromium"], &["Loja - Chromium", &private]), Some(true), "{longer}");
        }
        // the window of one site
        let site = |title: &str, frames: &[&str]| is_incognito(title, &[], frames, false);
        assert_eq!(site("Lista (3)", &["Lista (3)"]), Some(false));
        assert_eq!(site("Lista", &["Lista (Incognito)"]), Some(true));
        assert_eq!(site("Radio - Google Chrome", &["Radio - Google Chrome - Playing audio (Incognito)"]), Some(true));
        // a profile of Chrome has its name after that of the browser, and only a common window tells it
        let page = "Exame - Google Chrome";
        for (name, incognito) in [
            ("Exame - Google Chrome - Ana (vfr.com.br)", false),
            ("Exame - Google Chrome - Ana (Incognito)", false),
            ("Exame - Google Chrome (Incognito)", true),
            ("Exame - Google Chrome Beta (Incognito)", true),
        ] {
            assert_eq!(tabs(page, &[], &[name]), Some(incognito), "{name}");
        }
        // what a page calls itself changes nothing
        for page in ["Google Chrome - dicas", "x - Google Chrome", "x - Google Chrome - Ana", "x (Incognito) - y", "x - Google Chrome (Incognito) - y"] {
            let title = format!("{page} - Google Chrome");
            assert_eq!(tabs(&title, &[], &[&format!("{title} (Incognito)")]), Some(true), "{title}");
            assert_eq!(tabs(&title, &[], &[&title]), Some(false), "{title}");
        }
    }

    #[test]
    fn a_chromium_window_is_private_until_it_is_told_apart() {
        let config = DiveConfig::default();
        let w = |id: &str, title: &str| WmWindow { id: id.into(), ..window("chromium", title) };
        let wm = WmState { windows: vec![w("told-1", "Loja - Chromium"), w("told-2", "Exame - Chromium")], ..WmState::default() };
        assert!(has_new_browser(&wm) && screen(&wm, &config).windows.is_empty());
        assert_eq!(why_private(&wm.windows[0], &config), Some(NOT_SURE));
        assert!(may_soon_be_told(&wm, &config));
        let me = std::process::id();
        learn(&wm, &[(me + 1, "Loja - Chromium"), (me + 1, "Exame - Chromium")]);
        assert!(has_new_browser(&wm), "these are of another program");
        assert_eq!(why_private(&wm.windows[0], &config), Some(OPEN_AGAIN), "it shows nothing at all");
        // with one common window in the tree, of the other nobody but the user reads that it is there
        learn(&wm, &[(me, "Outra - Chromium")]);
        assert_eq!(why_private(&wm.windows[1], &config), Some(NOT_SURE));
        // what goes to a model or the trace is the same for both
        assert_eq!(outside(OPEN_AGAIN.into(), false), outside(NOT_SURE.into(), false));
        learn(&wm, &[(me, "Loja - Chromium"), (me, "Exame - Chromium (Incognito)")]);
        assert_eq!([0, 1].map(|at| why_private(&wm.windows[at], &config)), [None, Some(PRIVATE)]);
        assert!(!has_new_browser(&wm));
        assert!(!may_soon_be_told(&wm, &config));
        // one that never says what it is is waited for once, and stays hidden
        let silent = WmState { windows: vec![w("silent", "Loja - Chromium")], ..WmState::default() };
        assert!(may_soon_be_told(&silent, &config));
        waited_for(&silent, &config);
        assert!(!may_soon_be_told(&silent, &config) && is_private(&silent.windows[0], &config));
        // it goes on to another page, whose name nobody read yet
        assert_eq!(why_private(&w("told-2", "Outra - Chromium"), &config), Some(PRIVATE));
    }

    #[test]
    fn only_the_user_reads_that_something_private_is_there() {
        let reply = serde_json::json!({ "error": format!("no picture: {PRIVATE}"), "payload": [NOT_SURE, OPEN_AGAIN, UNKNOWN_PROGRAM, "https://a.b.com/x"] });
        let (user, others) = (outside(reply.clone(), true), outside(reply, false));
        assert_eq!(user["error"], format!("no picture: {PRIVATE}"));
        assert_eq!(others, serde_json::json!({ "error": format!("no picture: {NEUTRAL}"), "payload": [NEUTRAL, NEUTRAL, NEUTRAL, "b.com"] }));
    }

    /// Who reads a title outside this file, and how many times. None of them tells it as it is:
    const TITLES: [(&str, usize); 3] = [
        // compares scenes, whose titles come from `title`; the trace of a scene
        ("actions.rs", 6),
        // the app a shortcut names
        ("daemon.rs", 1),
        // scenes, and looking for the window of a title
        ("scene.rs", 15),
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
    fn only_one_function_tells_what_is_private() {
        let around = |code: &str| code.contains("is_window_blocked") || code.contains("blocked_app_ids.iter()") || code.contains("default_blocked_app_ids");
        for (name, code) in code_in("src").iter().filter(|(name, _)| name != "privacy.rs") {
            assert!(!around(code), "{name}: ask privacy::why_private");
        }
        assert!(around("if is_window_blocked(&w.app_id, &w.title, config) {"));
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
