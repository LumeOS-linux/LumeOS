// SPDX-License-Identifier: GPL-3.0-or-later
//! What of the user's windows may leave this program: to a model, the HUD, the trace or a message.
//!
//! A private window is one from the blocklist, one that shows something from it, or one whose
//! program nobody can tell. For everybody outside it is not there: no title, no app, no count.
//! [`screen`] is the one door: whoever writes windows into anything takes them from it, and
//! `titles_only_leave_through_privacy` fails when new code reads a title by itself. What the Dive
//! may *do* to a window is for `brake.rs`.

use std::collections::BTreeMap;
#[cfg(not(test))]
use std::sync::LazyLock;
use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::Mutex;
use std::time::{Duration, Instant};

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
pub(crate) const OPEN_AGAIN: &str = "To let Dive see this browser, close it and open it again";
/// The same for a browser whose private windows nobody tried to tell from the others.
pub(crate) const UNTRIED_BROWSER: &str = "Dive cannot tell the private windows of this browser yet, so it leaves all of them alone";
/// The same for every window, in a session whose compositor does not say which program each one is of.
pub(crate) const OLD_COMPOSITOR: &str = "To let Dive see your windows, sign out and in again: this session is older than the Dive";
/// What the user reads while a new browser window is told apart, which takes a moment.
pub(crate) const STILL_READING: &str = "Dive is reading a window that just opened, one moment";
/// Why the user gets an answer without a picture. It does not say which window is the reason.
pub(crate) const NOT_SEEN: &str = "Dive did not see the screen this time.";
/// The same when the window in front is itself one of those.
pub(crate) const NOT_LOOKED_AT: &str = "Dive neither looks at nor reads terminals, Pyxis and code editors: what is on them may be a secret";
/// The one answer to a model that gets no picture, whatever the reason: the rest it could work out.
pub(crate) const NO_PICTURE: &str =
    "no picture of the screen this time: go by the elements of the window in front, and never say that you saw the screen";
/// Why nothing goes out with no window in front, or to a point without one: whoever may not know that a
/// private one is there gets the same answer for both.
pub(crate) const NO_WINDOW: &str = "There is no window there for Dive to use";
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
    if w.pid == 0 && kept(|k| k.old_session) {
        return Some(OLD_COMPOSITOR);
    }
    if is_window_blocked(&w.app_id, &w.title, config) || is_private_name(&w.title, config) {
        return Some(PRIVATE);
    }
    let Some(names) = names(w).filter(|_| !w.app_id.trim().is_empty()) else { return Some(UNKNOWN_PROGRAM) };
    if names.iter().any(|name| is_window_blocked(name, &w.title, config)) {
        return Some(PRIVATE);
    }
    if is_of_the_portal(w.pid, portals().as_deref()) || PORTAL.lock().map_or(true, |portal| *portal == Some(w.pid)) {
        return Some(PRIVATE);
    }
    let browser = browser_of(&names)?;
    if says_private(&w.title, browser) || started_private(w.pid) {
        return Some(PRIVATE);
    }
    // Only a proof makes it a common one. What says nothing, as a window without a title yet, may be any.
    match browser {
        Browser::Untried => Some(UNTRIED_BROWSER),
        Browser::Gecko => (!is_common_gecko(w)).then_some(NOT_SURE),
        Browser::Chromium => kept(|k| match k.windows.get(&key(w)) {
            Some(seen) if seen.private => Some(PRIVATE),
            Some(seen) if seen.common && seen.title == w.title => None,
            _ if k.mute.contains(&w.pid) => Some(OPEN_AGAIN),
            _ => Some(NOT_SURE),
        }),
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

/// The entry of `DiveConfig::command_pages` for the page that the browser window `w` shows now, by
/// its title or by the address that was read under that title. It is all that is told of the page.
pub(crate) fn command_page(w: &WmWindow, config: &DiveConfig) -> Option<String> {
    if !is_browser(w) {
        return None;
    }
    command_entry(&w.title, config).or_else(|| {
        let (title, entry) = kept(|k| k.pages.get(&key(w)).cloned())?;
        (title == w.title && config.command_pages.contains(&entry)).then_some(entry)
    })
}

/// Whether a page called `name`, the way its tab is, is one of those.
pub(crate) fn is_command_page(name: &str, config: &DiveConfig) -> bool {
    command_entry(name, config).is_some()
}

/// The entry of `DiveConfig::command_pages` that a page called `title` is of.
fn command_entry(title: &str, config: &DiveConfig) -> Option<String> {
    let parts: Vec<&str> = title.split(['—', '–', '|', '·', '•', '●']).flat_map(|part| part.split(" - ")).map(str::trim).collect();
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
    config.command_pages.iter().find(titled).cloned()
}

fn is_address(entry: &str) -> bool {
    entry.contains(['.', ':'])
}

/// Remembers what the addresses of the pages in `w`, as its tree has them, say of it.
pub(crate) fn know_page(w: &WmWindow, addresses: &[String], config: &DiveConfig) {
    let found = config.command_pages.iter().find(|entry| is_address(entry) && addresses.iter().any(|address| is_at(address, entry)));
    kept(|k| match found {
        Some(entry) => drop(k.pages.insert(key(w), (w.title.clone(), entry.clone()))),
        None => drop(k.pages.remove(&key(w))),
    });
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
/// The process that answers for the portal itself. It opens links too, so only its own windows count.
static PORTAL: Mutex<Option<u32>> = Mutex::new(None);
/// The processes that had a window when [`PORTALS`] was read.
static PROGRAMS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// Whether a program in `wm` had no window yet when the portals were read: it may be a new one.
pub(crate) fn has_new_program(wm: &WmState) -> bool {
    let known = PROGRAMS.lock().map(|known| known.clone()).unwrap_or_default();
    portals().is_none() || wm.windows.iter().any(|w| !known.contains(&w.pid))
}

/// `programs` are the processes that show the dialogs, and the one of the portal itself.
pub(crate) fn know_portals(wm: &WmState, programs: Option<(Vec<u32>, Option<u32>)>) {
    if let (Ok(mut known), Ok(mut seen), Ok(mut portal)) = (PORTALS.lock(), PROGRAMS.lock(), PORTAL.lock()) {
        let (programs, itself) = programs.map_or((None, None), |(programs, itself)| (Some(programs), itself));
        *portal = itself;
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

/// The browsers whose windows say to a screen reader that they are incognito, each one tried in a VM.
const CHROMIUM: [&str; 2] = ["chrome", "chromium"];
/// More of that family. What their private windows say nobody tried yet, so every window may be one.
const UNTRIED: [&str; 6] = ["brave", "vivaldi", "msedge", "microsoft-edge", "opera", "thorium"];
const GECKO: [&str; 9] = ["firefox", "librewolf", "waterfox", "zen-browser", "zen_browser", "zen-bin", "floorp", "mullvad", "torbrowser"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Browser {
    Chromium,
    Untried,
    Gecko,
}

fn browser_of(names: &[String]) -> Option<Browser> {
    let names: Vec<String> = names.iter().map(|name| name.to_ascii_lowercase()).collect();
    let is_one_of = |list: &[&str]| names.iter().any(|n| list.iter().any(|b| n.contains(b)));
    if is_one_of(&UNTRIED) {
        Some(Browser::Untried)
    } else if is_one_of(&CHROMIUM) {
        Some(Browser::Chromium)
    } else {
        (is_one_of(&GECKO) || names.iter().any(|n| n == "zen" || n == "tor-browser")).then_some(Browser::Gecko)
    }
}

/// Whether the title of a browser window says that it is a private one. The browser ends the title
/// with its own words, so what a page writes before them does not count. Firefox adds the mode to its
/// name, in any language: `Mozilla Firefox Private Browsing`. Chromium does not say it here at all.
fn says_private(title: &str, browser: Browser) -> bool {
    const MODES: [&str; 11] = [
        "incognito", "inprivate", "private browsing", "private window", "anônim", "anonim", "anónim", "privativ", "navegação privada",
        "navegacao privada", "navegación privada",
    ];
    let own = own_words(title);
    let longer = browser == Browser::Gecko && GECKO_NAMES.iter().any(|name| own.contains(name)) && !GECKO_NAMES.contains(&own.as_str());
    longer || MODES.iter().any(|mode| own.contains(mode)) || title.to_lowercase().contains("[inprivate]")
}

/// How the common windows of Firefox and what is made of it end their titles. Tor and Mullvad are not
/// here: all their windows are private.
const GECKO_NAMES: [&str; 14] = [
    "mozilla firefox", "firefox", "firefox developer edition", "firefox nightly", "nightly", "firefox beta", "mozilla firefox beta",
    "firefox esr", "mozilla firefox esr", "librewolf", "waterfox", "zen browser", "floorp", "ablaze floorp",
];

/// The last part of a title, which a browser of the Firefox family writes itself.
fn own_words(title: &str) -> String {
    title.to_lowercase().rsplit(['—', '–', '-']).next().unwrap_or_default().trim().to_string()
}

/// Whether the window `w` of the Firefox family says that it is a common one: it ends with the plain name of
/// the browser. A new private window has that name alone for a moment, before it knows what it is.
fn is_common_gecko(w: &WmWindow) -> bool {
    const NEWBORN: Duration = Duration::from_millis(500);
    let own = own_words(&w.title);
    let bare = w.title.trim().to_lowercase() == own;
    GECKO_NAMES.contains(&own.as_str())
        && (!bare || kept(|k| k.windows.get(&key(w)).is_some_and(|seen| seen.since.elapsed() >= NEWBORN)))
}

/// A browser that was started for private windows only.
fn started_private(pid: u32) -> bool {
    let line = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let line = String::from_utf8_lossy(&line);
    ["--incognito", "-private-window", "-private ", "-private\0", "--inprivate"].iter().any(|flag| line.contains(flag))
}

/// A window by its process and id.
type Key = (u32, String);

fn key(w: &WmWindow) -> Key {
    (w.pid, w.id.clone())
}

struct Seen {
    since: Instant,
    title: String,
    /// The last reading proved that it is a common one, under this title. Every reading proves it again.
    common: bool,
    /// It was proved to be a private one, which it is until it closes.
    private: bool,
}

/// What is known of the windows that are open. It goes with the window, see [`note`].
#[derive(Default)]
struct Kept {
    windows: BTreeMap<Key, Seen>,
    /// The titles that windows had before, whose names in the tree may be late: who, which, and until when.
    past: Vec<(Key, String, Instant)>,
    /// The pages whose address said what they are: their title then, and their entry in the list of the user.
    pages: BTreeMap<Key, (String, String)>,
    /// The browsers that show no window at all in the accessibility tree, not even a common one.
    mute: Vec<u32>,
    /// The windows that a request waited for: each one only once, for one that never says what it is would
    /// slow down every request.
    waited: Vec<Key>,
    /// The compositor tells the process of no window: it is one from before that was possible.
    old_session: bool,
}

#[cfg(not(test))]
fn kept<R>(look: impl FnOnce(&mut Kept) -> R) -> R {
    static KEPT: LazyLock<Mutex<Kept>> = LazyLock::new(Mutex::default);
    look(&mut KEPT.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
}

/// Each test has windows of its own.
#[cfg(test)]
fn kept<R>(look: impl FnOnce(&mut Kept) -> R) -> R {
    thread_local!(static KEPT: std::cell::RefCell<Kept> = std::cell::RefCell::default());
    KEPT.with(|kept| look(&mut kept.borrow_mut()))
}

/// How late the name of a window in the accessibility tree may be, at the very most.
const LATE: Duration = Duration::from_secs(10);

/// Takes note of the windows that are open now, and forgets those that are not.
pub(crate) fn note(wm: &WmState) {
    let now = Instant::now();
    let open: Vec<Key> = wm.windows.iter().map(key).collect();
    kept(|k| {
        let gone = |(at, seen): (&Key, &Seen)| (!open.contains(at)).then(|| (at.clone(), seen.title.clone(), now));
        let gone: Vec<_> = k.windows.iter().filter_map(gone).collect();
        k.past.extend(gone);
        k.windows.retain(|at, _| open.contains(at));
        k.pages.retain(|at, _| open.contains(at));
        k.waited.retain(|at| open.contains(at));
        for (w, at) in wm.windows.iter().zip(open) {
            let new = || Seen { since: now, title: w.title.clone(), common: false, private: false };
            let seen = k.windows.entry(at.clone()).or_insert_with(new);
            if seen.title != w.title {
                k.past.push((at, std::mem::replace(&mut seen.title, w.title.clone()), now));
                seen.common = false;
            }
        }
        k.past.retain(|(_, _, at)| at.elapsed() < LATE);
        k.old_session = !wm.windows.is_empty() && wm.windows.iter().all(|w| w.pid == 0);
    });
}

/// Forgets every window: the list of private apps changed, or the compositor went away.
pub(crate) fn forget_windows() {
    kept(|k| *k = Kept { past: std::mem::take(&mut k.past), ..Kept::default() });
}

fn is_untold(w: &WmWindow, config: &DiveConfig) -> bool {
    why_private(w, config).is_some_and(|why| why == NOT_SURE || why == OPEN_AGAIN)
}

/// Whether it is worth waiting a moment for a browser window of `wm` that is still to be told apart.
pub(crate) fn may_soon_be_told(wm: &WmState, config: &DiveConfig) -> bool {
    wm.windows.iter().any(|w| is_untold(w, config) && !kept(|k| k.waited.contains(&key(w))))
}

pub(crate) fn waited_for(wm: &WmState, config: &DiveConfig) {
    let untold: Vec<Key> = wm.windows.iter().filter(|w| is_untold(w, config)).map(key).collect();
    kept(|k| k.waited.extend(untold));
}

/// The processes with a window in `wm` that only the accessibility tree tells from an incognito one.
pub(crate) fn browsers_to_tell(wm: &WmState) -> Vec<u32> {
    let to_tell = |w: &&WmWindow| !kept(|k| k.windows.get(&key(w)).is_some_and(|seen| seen.private)) && is_chromium(w);
    let mut pids: Vec<u32> = wm.windows.iter().filter(to_tell).map(|w| w.pid).collect();
    pids.dedup();
    pids
}

fn is_chromium(w: &WmWindow) -> bool {
    names(w).is_some_and(|names| browser_of(&names) == Some(Browser::Chromium))
}

/// Whether `w` is of a browser: a page or a side bar in it may be private, and only its tree tells.
pub(crate) fn is_browser(w: &WmWindow) -> bool {
    browser_of(&names_of(w).0).is_some()
}

/// Tells the browser windows of `wm` apart by the names the accessibility tree has for the windows of
/// each process, or by `None` when it could not be read. That one is common holds until the next time.
pub(crate) fn learn(wm: &WmState, frames: Option<&[(u32, &str)]>) {
    let browsers: Vec<&WmWindow> = wm.windows.iter().filter(|w| is_chromium(w)).collect();
    let past = kept(|k| k.past.iter().map(|(at, title, _)| (at.clone(), title.clone())).collect::<Vec<_>>());
    let told: Vec<(Key, Option<bool>)> = browsers
        .iter()
        .map(|w| {
            let of_it: Vec<&&WmWindow> = browsers.iter().filter(|o| same_app(w.pid, o.pid)).collect();
            let windows: Vec<Open> = of_it.iter().map(|o| Open::of(o)).collect();
            let own: Vec<&str> = frames.unwrap_or_default().iter().filter(|(pid, _)| same_app(w.pid, *pid)).map(|(_, name)| *name).collect();
            let at = of_it.iter().position(|o| o.id == w.id).unwrap_or(0);
            let before: Vec<&str> = past.iter().filter(|(of, _)| of.1 != w.id && same_app(w.pid, of.0)).map(|(_, title)| title.as_str()).collect();
            (key(w), is_incognito(at, &windows, &own, &before))
        })
        .collect();
    kept(|k| {
        if let Some(frames) = frames {
            k.mute = browsers.iter().filter(|w| !frames.iter().any(|(pid, _)| same_app(w.pid, *pid))).map(|w| w.pid).collect();
        }
        for (w, (at, incognito)) in browsers.iter().zip(told) {
            let new = || Seen { since: Instant::now(), title: w.title.clone(), common: false, private: false };
            let seen = k.windows.entry(at).or_insert_with(new);
            seen.private |= incognito == Some(true);
            // Somebody may have noted another title since the tree was read.
            seen.common = incognito == Some(false) && !seen.private && seen.title == w.title;
        }
    });
}

/// A window of Chromium as its title has it: the page, and the name of the browser after it.
#[derive(Debug, Clone, PartialEq)]
struct Open<'a> {
    page: &'a str,
    /// `None` for the window of one site, which has none.
    browser: Option<&'a str>,
}

/// What the name of a window in the accessibility tree says of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Says {
    Common,
    Incognito,
    /// `Shop - Chromium - Ana (work)` is of a profile with a name like that, or of an incognito window.
    Either,
}

impl<'a> Open<'a> {
    /// One that is neither fits no name at all, so nobody ever proves what it is.
    fn of(w: &'a WmWindow) -> Self {
        const TABS: [&str; 7] =
            ["google-chrome", "google-chrome-stable", "com.google.chrome", "chromium", "chromium-browser", "org.chromium.chromium", "chromium-freeworld"];
        let (app, title) = (w.app_id.to_ascii_lowercase(), w.title.trim());
        let named = title.rsplit_once(" - ").filter(|(_, browser)| matches!(*browser, "Google Chrome" | "Chromium"));
        match named {
            Some((page, browser)) if TABS.contains(&app.as_str()) => Self { page: page.trim(), browser: Some(browser) },
            _ if app.starts_with("chrome-") || app.starts_with("chromium-") && !TABS.contains(&app.as_str()) => Self { page: title, browser: None },
            _ => Self { page: "", browser: None },
        }
    }

    /// What `name` says when it is the name of this window. In every language Chromium comes in it begins with
    /// the page, and ends with the mode in parentheses; between them it may say that the page plays a sound.
    fn said_by(&self, name: &str) -> Option<Says> {
        let rest = name.trim().strip_prefix(self.page).filter(|_| !self.page.is_empty())?;
        let begins = |rest: &str| rest.is_empty() || rest.starts_with(" - ") || rest.trim_start().starts_with(['(', '（']);
        let end = match self.browser {
            None => rest,
            Some(browser) => {
                let found = rest.match_indices(" - ").map(|(at, _)| &rest[at + 3..]).filter_map(|rest| rest.strip_prefix(browser));
                found.filter(|rest| begins(rest)).last()?
            }
        };
        if !begins(end) {
            return None;
        }
        let end = end.trim();
        let count = end.trim_matches(['(', ')']);
        Some(if !end.contains(['(', ')', '（', '）']) {
            Says::Common
        } else if end.starts_with(['(', '（']) && !count.chars().all(|c| c.is_ascii_digit() || c == '+') {
            Says::Incognito
        } else {
            // `Mail (1)` is what a page writes, which its title no longer has
            Says::Either
        })
    }
}

/// Whether the window `at` of `windows`, all those of one browser, is incognito, or of a guest. Its title is
/// that of any other, and only its name in the accessibility tree says so. `frames` are all the names there,
/// in no order, and any of them may still be that of the page before; `past` are the titles that other windows
/// had until a moment ago. There is an answer only with a proof: every name found its window and every window
/// its name. In any doubt it is `None`.
fn is_incognito(at: usize, windows: &[Open], frames: &[&str], past: &[&str]) -> Option<bool> {
    let frames: Vec<&str> = frames.iter().copied().filter(|name| !name.trim().is_empty()).collect();
    // The windows each name may be of, and what it says. When it fits `Shop` and `Shop - offers`, it is of the
    // one with the longer page.
    let owners: Vec<Vec<(usize, Says)>> = frames
        .iter()
        .map(|name| {
            let fits: Vec<(usize, Says)> = windows.iter().enumerate().filter_map(|(i, w)| Some((i, w.said_by(name)?))).collect();
            let longest = fits.iter().map(|(i, _)| windows[*i].page.len()).max().unwrap_or(0);
            fits.into_iter().filter(|(i, _)| windows[*i].page.len() == longest).collect()
        })
        .collect();
    let of = |window: usize| owners.iter().filter(move |fits| fits.iter().any(|(i, _)| *i == window));
    let says: Vec<Says> = of(at).flatten().filter(|(i, _)| *i == at).map(|(_, says)| *says).collect();
    let first = *says.first()?;
    if first == Says::Either || says.iter().any(|says| *says != first) {
        return None;
    }
    // As many names as windows they may be of: otherwise one of those has no name yet, or an old one.
    let sharing = |window: usize| {
        let mut others: Vec<usize> = of(window).flatten().map(|(i, _)| *i).collect();
        others.sort_unstable();
        others.dedup();
        others.len()
    };
    if frames.len() < windows.len() || says.len() < sharing(at) {
        return None;
    }
    // Where all the windows are common, it does not matter whose name is late.
    let all_common = owners.iter().zip(&frames).all(|(fits, name)| match fits.first() {
        Some(_) => fits.iter().all(|(_, says)| *says == Says::Common),
        None => !name.contains(['(', ')', '（', '）']),
    });
    if !all_common {
        let told = owners.iter().all(|fits| !fits.is_empty()) && (0..windows.len()).all(|i| of(i).count() == sharing(i));
        let took_over = past.iter().any(|title| windows[at].said_by(title).is_some());
        if !told || took_over {
            return None;
        }
    }
    Some(first == Says::Incognito)
}

/// Whether the name of a tab, or a title, is of something private, as a password manager in a browser.
pub(crate) fn is_private_name(name: &str, config: &DiveConfig) -> bool {
    is_window_blocked(name, name, config)
}

/// What a model is told below a list of windows.
pub(crate) const NO_TITLES: &str = "(Titles are not listed. If you cannot tell which window is meant, ask the user.)\n";

/// Whether the two readings have the same windows, with the same titles.
pub(crate) fn has_same_titles(before: &WmState, after: &WmState) -> bool {
    let told = |wm: &WmState| wm.windows.iter().map(|w| (key(w), w.title.clone())).collect::<Vec<_>>();
    told(before) == told(after)
}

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
    const REASONS: [&str; 9] = [NO_SUCH_WINDOW, PRIVATE, NOT_SURE, OPEN_AGAIN, UNTRIED_BROWSER, OLD_COMPOSITOR, STILL_READING, NO_WINDOW, UNKNOWN_PROGRAM];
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
        assert!(!is_private(&window("firefox", "Rust docs — Mozilla Firefox"), &config));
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
            if title.ends_with("Mozilla Firefox") {
                assert_eq!(why_unseen(&window("firefox", title), &config), Some(NOT_LOOKED_AT), "{title}");
            }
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
            assert_eq!(why_unseen(&window(app, "x — Mozilla Firefox"), &config), None, "{app}");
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
        for title in ["How private browsing works — Mozilla Firefox", "Modo anônimo - Wikipédia — Firefox Nightly", "x — Firefox Beta", "x — Mozilla Firefox ESR"] {
            assert_eq!(why_private(&window("firefox", title), &config), None, "{title}");
        }
        // R-F87 B3: what does not say that it is a common one may be private, in any browser of the family
        for (app, title) in [
            ("firefox", ""), ("firefox", "x - y"), ("firefox", "Picture-in-Picture"), ("librewolf", "Exame — Navigation privée de LibreWolf"),
            ("librewolf", "Exame — LibreWolf (Privater Modus)"), ("firefox", "Mozilla Firefox — Yksityinen selaus"), ("app.zen_browser.zen", "Exame"),
            ("zen", "Exame — Zen Browser (qualquer coisa)"), ("firefoxpwa", "Exame"), ("mullvad-browser", "Exame — Mullvad Browser"),
        ] {
            assert!(is_private(&window(app, title), &config), "{app} {title:?}");
        }
        for (app, title) in [("librewolf", "x — LibreWolf"), ("app.zen_browser.zen", "x — Zen Browser")] {
            assert_eq!(why_private(&window(app, title), &config), None, "{title}");
        }
        for app in ["brave-browser", "vivaldi-stable", "com.opera.Opera", "microsoft-edge", "thorium-browser"] {
            let w = window(app, "x - Google Chrome");
            learn(&WmState { windows: vec![w.clone()], ..WmState::default() }, Some(&[(w.pid, "x - Google Chrome")]));
            assert_eq!(why_private(&w, &config), Some(UNTRIED_BROWSER), "{app}");
        }
    }

    #[test]
    fn a_new_window_of_firefox_is_private_until_it_knows_what_it_is() {
        // a private one has the plain name of the browser for a moment
        let config = DiveConfig::default();
        let new = WmState { windows: vec![window("firefox", "Mozilla Firefox")], ..WmState::default() };
        note(&new);
        assert_eq!(why_private(&new.windows[0], &config), Some(NOT_SURE));
        std::thread::sleep(Duration::from_millis(550));
        note(&new);
        assert_eq!(why_private(&new.windows[0], &config), None);
    }

    /// What the window `at` of `titles` is by `frames`. Those called `site` have no name of a browser.
    fn told(at: usize, titles: &[&str], frames: &[&str], past: &[&str]) -> Option<bool> {
        let windows: Vec<WmWindow> = titles.iter().map(|t| if t.contains(" - Google Chrome") || t.contains(" - Chromium") { window("google-chrome", t) } else { window("chrome-site-Default", t) }).collect();
        is_incognito(at, &windows.iter().map(Open::of).collect::<Vec<_>>(), frames, past)
    }

    #[test]
    fn a_window_is_common_only_with_a_proof() {
        let loja = "Loja - Chromium";
        for frame in [
            "Loja - Chromium (Incognito)", "Loja - Chromium (Modo anônimo)", "Loja - Chromium（シークレット モード）", "Loja - Chromium(ছদ্মবেশী)",
            "Loja - Playing audio - Chromium (Incognito)", "Loja - Chromium (Guest)",
        ] {
            assert_eq!(told(0, &[loja], &[frame], &[]), Some(true), "{frame}");
            assert_eq!(told(0, &[loja, loja], &[loja, frame], &[]), None, "nobody knows which of the two is which");
            assert_eq!(told(0, &[loja, loja], &[frame, frame], &[]), Some(true), "both are");
        }
        // R-F87 B1: a state after the name of the browser, or a profile, or an incognito one
        for (title, frame) in [
            ("Radio - Google Chrome", "Radio - Google Chrome - Playing audio (Incognito)"),
            ("Radio - Google Chrome", "Radio - Google Chrome - Reproduzindo áudio (Anônima)"),
            ("Radio - Google Chrome", "Radio - Google Chrome - Ana (vfr.com.br)"),
            ("Radio - Google Chrome", "Radio - Google Chrome - Casa (Incognito)"),
        ] {
            assert_eq!(told(0, &[title], &[frame], &[]), None, "{frame}");
        }
        assert_eq!(told(0, &[loja], &["Loja - Chromium - Ana"], &[]), Some(false), "a plain profile");
        assert_eq!(told(0, &[loja, "Outra - Chromium"], &["Outra - Chromium (Incognito)", loja], &[]), Some(false));
        assert_eq!(told(0, &[loja, loja], &[loja], &[]), None, "one of the two is not told yet");
        assert_eq!(told(0, &[loja], &["Outra - Chromium"], &[]), None);
        // R-F87 B2: the name of an incognito window is late, and the window of a site has a page that begins alike
        let windows = ["Banco - Google Chrome", "New Tab - Google Chrome", "Banco - Conta"];
        let frames = ["New Tab - Google Chrome", "Banco - Conta", "New Tab - Google Chrome (Incognito)"];
        assert_eq!(told(0, &windows, &frames, &["New Tab - Google Chrome"]), None);
        assert_eq!(told(0, &["Banco - Extrato", "Banco - Conta"], &["Banco - Extrato", "Banco - Conta (Incognito)"], &[]), Some(false));
        // R-F87 M3: a site counts what is new
        assert_eq!(told(0, &["Mail"], &["Mail (1)"], &[]), None);
        assert_eq!(told(0, &["Mail (1)"], &["Mail (1)"], &[]), Some(false));
        assert_eq!(told(0, &["Lista"], &["Lista (Incognito)"], &[]), Some(true));
        for longer in ["Loja de webcams", "Loja - ofertas"] {
            let (other, private) = (format!("{longer} - Chromium"), format!("{longer} - Chromium (Incognito)"));
            assert_eq!(told(0, &[loja, &other], &[loja, &private], &[]), Some(false), "{longer}");
            assert_eq!(told(1, &[loja, &other], &[loja, &private], &[]), Some(true), "{longer}");
        }
        // what a page calls itself changes nothing
        for page in ["Google Chrome - dicas", "x - Google Chrome", "x - Google Chrome - Ana", "x (Incognito) - y", "x - Google Chrome (Incognito) - y"] {
            let title = format!("{page} - Google Chrome");
            assert_eq!(told(0, &[&title], &[&format!("{title} (Incognito)")], &[]), Some(true), "{title}");
            assert_eq!(told(0, &[&title], &[&title], &[]), Some(false), "{title}");
        }
    }

    #[test]
    fn no_incognito_window_is_ever_taken_for_a_common_one() {
        // every order of names, with the modes of some languages as Chrome writes them
        const MODES: [&str; 8] = [" (Incognito)", " (Modo anônimo)", "（シークレット モード）", "(ছদ্মবেশী)", " (Navigation privée)", " (Guest)", "(게스트)", "（访客）"];
        const STATES: [&str; 5] = ["", "Playing audio", "Muted", "Câmera em uso", "Compartilhando esta guia"];
        const PROFILES: [&str; 5] = ["", "Ana", "Ana (vfr.com.br)", "Casa (Incognito)", "Chromium"];
        const PAGES: [&str; 9] = [
            "Loja", "Loja - ofertas", "Loja - Chromium", "Loja - Chromium - Ana", "Loja (Incognito)", "Loja - Playing audio", "Mail (1)", "Mail", "Chromium",
        ];
        let title = |page: &str, tabs: bool| if tabs { format!("{page} - Chromium") } else { page.to_string() };
        let name = |page: &str, tabs: bool, state: &str, profile: &str, mode: Option<&str>, after: bool| {
            let page = if state.is_empty() || after { page.to_string() } else { format!("{page} - {state}") };
            let mut name = title(&page, tabs);
            if !state.is_empty() && after {
                name = format!("{name} - {state}");
            }
            match mode {
                Some(mode) => format!("{name}{mode}"),
                None if profile.is_empty() => name,
                None => format!("{name} - {profile}"),
            }
        };
        let (mut asked, mut common, mut told_common) = (0, 0, 0);
        for (i, mode) in MODES.iter().enumerate() {
            for state in STATES {
                for profile in PROFILES {
                    for a in PAGES {
                        for b in PAGES {
                            // two tabs, or either the window of a site; the state before or after the browser
                            for (tabs_a, tabs_b, after) in [(true, true, false), (true, true, true), (true, false, false), (false, true, i % 2 == 0)] {
                                // the pages both had before: none, the other one's, or anything else; whose name is late
                                for (old_a, old_b) in [(a, b), (b, a), ("Outra", "Outra"), (a, "Outra"), ("Outra", b), (a, a), (b, b)] {
                                    for blank in [false, true] {
                                        let windows = [title(a, tabs_a), title(b, tabs_b)];
                                        // the first one is common and the second incognito, and the tree has their old names
                                        let frames = [name(old_a, tabs_a, state, profile, None, after), if blank { String::new() } else { name(old_b, tabs_b, state, "", Some(mode), after) }];
                                        let past = |old: &str, new: &str, tabs: bool| (old != new).then(|| title(old, tabs));
                                        let (past_a, past_b) = (past(old_a, a, tabs_a), past(old_b, b, tabs_b));
                                        let windows: Vec<&str> = windows.iter().map(String::as_str).collect();
                                        for frames in [[&*frames[0], &*frames[1]], [&*frames[1], &*frames[0]]] {
                                            let of_b = told(1, &windows, &frames, &past_a.iter().map(String::as_str).collect::<Vec<_>>());
                                            assert_ne!(of_b, Some(false), "{windows:?} {frames:?}");
                                            asked += 1;
                                            if (old_a, old_b) == (a, b) && !blank && a != b {
                                                common += 1;
                                                let of_a = told(0, &windows, &frames, &past_b.iter().map(String::as_str).collect::<Vec<_>>());
                                                told_common += usize::from(of_a == Some(false));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        println!("{asked} incognito windows, none told as common; {told_common} of {common} common ones next to them told");
        assert!(asked > 100_000 && told_common * 3 > common, "{told_common} of {common}");
    }

    #[test]
    fn a_chromium_window_is_private_until_it_is_told_apart() {
        let config = DiveConfig::default();
        let w = |id: &str, title: &str| WmWindow { id: id.into(), ..window("chromium", title) };
        let wm = WmState { windows: vec![w("told-1", "Loja - Chromium"), w("told-2", "Exame - Chromium")], ..WmState::default() };
        note(&wm);
        assert!(!browsers_to_tell(&wm).is_empty() && screen(&wm, &config).windows.is_empty());
        assert_eq!(why_private(&wm.windows[0], &config), Some(NOT_SURE));
        assert!(may_soon_be_told(&wm, &config));
        let me = std::process::id();
        learn(&wm, Some(&[(me + 1, "Loja - Chromium"), (me + 1, "Exame - Chromium")]));
        assert_eq!(why_private(&wm.windows[0], &config), Some(OPEN_AGAIN), "these are of another program: it shows nothing at all");
        learn(&wm, Some(&[(me, "Outra - Chromium")]));
        assert_eq!(why_private(&wm.windows[1], &config), Some(NOT_SURE));
        // what goes to a model or the trace is the same for both
        assert_eq!(outside(OPEN_AGAIN.into(), false), outside(NOT_SURE.into(), false));
        let proof = [(me, "Loja - Chromium"), (me, "Exame - Chromium (Incognito)")];
        learn(&wm, Some(&proof));
        assert_eq!([0, 1].map(|at| why_private(&wm.windows[at], &config)), [None, Some(PRIVATE)]);
        assert!(!may_soon_be_told(&wm, &config));
        // common holds for that reading and that title alone
        learn(&wm, None);
        assert_eq!([0, 1].map(|at| why_private(&wm.windows[at], &config)), [Some(NOT_SURE), Some(PRIVATE)]);
        learn(&wm, Some(&proof));
        let went_on = WmState { windows: vec![w("told-1", "Banco - Chromium"), w("told-2", "Outra - Chromium")], ..WmState::default() };
        note(&went_on);
        assert_eq!([0, 1].map(|at| why_private(&went_on.windows[at], &config)), [Some(NOT_SURE), Some(PRIVATE)]);
        assert_eq!(why_private(&wm.windows[0], &config), Some(NOT_SURE), "nor does it come back with the title");
        // the window closed, and its id is that of another one: the compositor started again
        note(&WmState::default());
        note(&wm);
        assert_eq!([0, 1].map(|at| why_private(&wm.windows[at], &config)), [Some(NOT_SURE); 2]);
        learn(&wm, Some(&proof));
        forget_windows();
        assert_eq!([0, 1].map(|at| why_private(&wm.windows[at], &config)), [Some(NOT_SURE); 2]);
        // one that never says what it is is waited for once, and stays hidden
        let silent = WmState { windows: vec![w("silent", "Loja - Chromium")], ..WmState::default() };
        note(&silent);
        assert!(may_soon_be_told(&silent, &config));
        waited_for(&silent, &config);
        assert!(!may_soon_be_told(&silent, &config) && is_private(&silent.windows[0], &config));
    }

    #[test]
    fn in_a_session_from_before_the_user_reads_what_to_do() {
        let old = WmState { windows: vec![WmWindow { pid: 0, ..window("firefox", "x") }, WmWindow { pid: 0, id: "2".into(), ..window("foot", "y") }], ..WmState::default() };
        note(&old);
        assert_eq!(why_private(&old.windows[0], &DiveConfig::default()), Some(OLD_COMPOSITOR));
        let one = WmState { windows: vec![old.windows[0].clone(), WmWindow { id: "2".into(), ..window("foot", "y") }], ..WmState::default() };
        note(&one);
        assert_eq!(why_private(&one.windows[0], &DiveConfig::default()), Some(UNKNOWN_PROGRAM), "only that one");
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
