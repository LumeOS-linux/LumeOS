// SPDX-License-Identifier: GPL-3.0-or-later
//! The other parts of LumeOS that the Dive relies on, and what happens when one of them is older than it.
//!
//! An older bar or an older Settings shows a password and tells nobody; an older lume-comp lets a click fall into
//! another window; an older window of the Dive does not say what turning it on means. With one of them the Dive is on
//! hold: it reads nothing and does nothing, as when it is off, and says which part it is. That the user turned it on
//! stays in `dive.json`, and it goes on by itself once the part is there. `lume-dived` itself cannot tell on itself:
//! its window does (`DiveStatus::tells_parts`).

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use lume_dive_core::protocol::Hold;
use lume_wm::DiveLeaseClient;
use lume_wm::part::can;
use serde_json::json;
use tokio::sync::Mutex;

use crate::daemon::{SharedState, hold, release};
use crate::trace;

/// How old a bar gets before it has to say that it tells of a password. The bar and the Dive come up with the session,
/// so one that says nothing yet may only be young. By its own age, and not by the one of the Dive: it may start again.
const TELLS_WITHIN: Duration = Duration::from_secs(5);

/// How soon the parts are looked at again while one of them holds the Dive up.
const AGAIN: Duration = if cfg!(test) { Duration::from_millis(20) } else { Duration::from_secs(1) };
const SOON: Duration = if cfg!(test) { Duration::from_millis(10) } else { Duration::from_millis(100) };

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Part {
    Compositor,
    Bar,
    Settings,
    Window,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Held {
    /// The bar is young and has not said anything yet.
    WaitsForBar,
    Old(Part),
}

impl Held {
    pub fn kind(self) -> Hold {
        if self == Self::WaitsForBar { Hold::Waits } else { Hold::Old }
    }

    /// For the window of the Dive: which part it is, and what to do.
    pub fn notice(self) -> Option<&'static str> {
        Some(match self {
            // It passes, and nobody has to read of it at every login.
            Self::WaitsForBar => return None,
            Self::Old(Part::Compositor) => "This session still runs an older lume-comp (the screen of LumeOS). Sign out and sign in again. If this stays, reinstall LumeOS.",
            Self::Old(Part::Bar) => "The top bar (lume-bar) is older than Dive and does not tell when it shows a password. Sign out and sign in again. If this stays, reinstall LumeOS.",
            Self::Old(Part::Settings) => "Settings (lume-settings) is older than Dive and does not tell when it shows a password. Close its window. If this stays, reinstall LumeOS.",
            Self::Old(Part::Window) => "The window of Dive (lume-dive) is older than its service. Sign out and sign in again. If this stays, reinstall LumeOS.",
        })
    }

    /// For whoever asks the Dive for something meanwhile.
    pub fn says(self) -> &'static str {
        match self {
            Self::WaitsForBar => "O Dive espera a barra do LumeOS terminar de abrir. Tente de novo em alguns segundos.",
            Self::Old(Part::Compositor) => "O Dive está em espera: esta sessão ainda usa um lume-comp antigo. Saia da sessão e entre de novo; se continuar, reinstale o LumeOS.",
            Self::Old(Part::Bar) => "O Dive está em espera: a barra (lume-bar) é antiga. Saia da sessão e entre de novo; se continuar, reinstale o LumeOS.",
            Self::Old(Part::Settings) => "O Dive está em espera: o Settings (lume-settings) é antigo. Feche a janela dele; se continuar, reinstale o LumeOS.",
            Self::Old(Part::Window) => "O Dive está em espera: a janela dele (lume-dive) é antiga. Saia da sessão e entre de novo; se continuar, reinstale o LumeOS.",
        }
    }
}

/// What the bar, Settings and the window of the Dive are like: `bar` is how old the youngest one is that runs.
fn judge(bar: Option<Duration>, tells: impl FnOnce() -> bool, settings_old: bool, window_old: bool) -> Option<Held> {
    // Without a bar there is none that shows a password.
    let bar = bar.filter(|_| !tells());
    if bar.is_some_and(|age| age >= TELLS_WITHIN) {
        Some(Held::Old(Part::Bar))
    } else if settings_old {
        Some(Held::Old(Part::Settings))
    } else if window_old {
        Some(Held::Old(Part::Window))
    } else {
        bar.map(|_| Held::WaitsForBar)
    }
}

/// One that is not installed does no harm. One that cannot be read counts as old.
fn is_old(file: &Path, what: &str) -> bool {
    file.try_exists().unwrap_or(true) && !can(file, what)
}

/// Looks at the files beside this program and at what runs, which may be an older one than the file. lume-comp is asked
/// elsewhere, for only its answer tells.
fn look() -> Option<Held> {
    #[cfg(test)]
    return tests::FOUND.get();
    #[cfg(not(test))]
    {
        const PARTS: [(&str, &str); 2] = [("lume-settings", "settings-private"), ("lume-dive", "dive-parts")];
        let own = crate::peer::own_exe();
        let mut old = PARTS.map(|(name, what)| own.as_ref().is_some_and(|own| is_old(&own.with_file_name(name), what)));
        let mut bar: Option<Duration> = None;
        for pid in std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|entry| entry.file_name().to_str()?.parse::<u32>().ok()) {
            // Only what this user runs can be read.
            let Some(exe) = crate::peer::exe_of(pid) else { continue };
            let Some(name) = exe.file_name().and_then(|name| name.to_str()) else { continue };
            if name == "lume-bar" {
                let age = age_of(pid).unwrap_or_default();
                bar = Some(bar.map_or(age, |other| other.min(age)));
            } else if let Some(at) = PARTS.iter().position(|(part, _)| *part == name) {
                let running = format!("/proc/{pid}/exe");
                // It may have ended since.
                old[at] |= is_old(Path::new(&running), PARTS[at].1) && crate::peer::exe_of(pid).is_some();
            }
        }
        judge(bar, tells_secrets, old[0], old[1])
    }
}

/// How long the program `pid` runs.
#[cfg_attr(test, allow(dead_code))]
fn age_of(pid: u32) -> Option<Duration> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name of the program may hold spaces and brackets.
    let began: u64 = stat.rsplit_once(") ")?.1.split(' ').nth(19)?.parse().ok()?;
    let up: f64 = std::fs::read_to_string("/proc/uptime").ok()?.split(' ').next()?.parse().ok()?;
    // Linux counts in hundredths for every program, whatever the kernel ticks at.
    Duration::try_from_secs_f64((up - began as f64 / 100.0).max(0.0)).ok()
}

/// Before anything of the screen is read: at the start of the daemon. Whether the Dive may begin.
pub(crate) async fn at_start(shared: &Arc<Mutex<SharedState>>) {
    if !shared.lock().await.config.enabled {
        return;
    }
    if let Some(held) = look() {
        put_on_hold(shared, held).await;
        if held == Held::WaitsForBar {
            // The apps that open with the session wait for nobody, and this reads nothing.
            let shared = Arc::clone(shared);
            tokio::spawn(async move { crate::a11y::light_up(&shared).await });
        }
    }
}

/// The user clicked: which part keeps it from coming on. A bar that is only young does not.
pub(crate) fn at_the_click() -> Option<Held> {
    look().filter(|held| *held != Held::WaitsForBar)
}

/// It came on by a click, or something is asked of it: a part may have changed since. A bar that fell and is up again is
/// waited for by whoever takes a picture, and is no reason to stop.
pub(crate) async fn check(shared: &Arc<Mutex<SharedState>>) {
    // `hold` leaves a Dive that is off alone.
    if let Some(held) = at_the_click() {
        put_on_hold(shared, held).await;
    }
}

pub(crate) async fn put_on_hold(shared: &Arc<Mutex<SharedState>>, held: Held) {
    if !hold(shared, held).await {
        return;
    }
    let shared = Arc::clone(shared);
    tokio::spawn(async move {
        loop {
            let Some(held) = shared.lock().await.held else { return };
            tokio::time::sleep(if held == Held::WaitsForBar { SOON } else { AGAIN }).await;
            let socket = shared.lock().await.comp.socket_path().to_path_buf();
            // Not to be reached is no answer: a session that ends takes lume-comp along first.
            let comp = if held == Held::Old(Part::Compositor) && !matches!(DiveLeaseClient::can_act_at(&socket).await, Ok(true)) { Some(held) } else { None };
            let now = comp.or_else(look);
            if now == Some(held) {
                continue;
            }
            trace::emit("parts.changed", json!({ "was": format!("{held:?}"), "now": format!("{now:?}") }));
            match now {
                Some(now) => { hold(&shared, now).await; }
                None => return release(&shared).await,
            }
        }
    });
}

/// Whether the bar that runs says when it shows a password: it leaves its PID in this file.
#[cfg_attr(test, allow(dead_code))]
fn tells_secrets() -> bool {
    let mark = std::env::var_os("XDG_RUNTIME_DIR").map(|dir| Path::new(&dir).join("lumeos/bar-secret-mark"));
    let pid = mark.and_then(|mark| std::fs::read_to_string(mark).ok()).and_then(|text| text.trim().parse::<u32>().ok());
    pid.and_then(crate::peer::exe_of).is_some_and(|exe| exe.file_name().is_some_and(|name| name == "lume-bar"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    thread_local! {
        /// What the Dive of a test finds.
        pub(crate) static FOUND: std::cell::Cell<Option<Held>> = const { std::cell::Cell::new(None) };
    }

    #[test]
    fn each_part_that_is_old_is_named_and_a_young_bar_is_only_waited_for() {
        let (young, grown) = (Some(Duration::from_millis(300)), Some(TELLS_WITHIN));
        for (name, bar, tells, settings_old, window_old, held) in [
            ("all new", grown, true, false, false, None),
            ("all new, just started", young, true, false, false, None),
            ("no bar", None, false, false, false, None),
            ("slow bar", young, false, false, false, Some(Held::WaitsForBar)),
            ("old bar", grown, false, false, false, Some(Held::Old(Part::Bar))),
            ("old settings", grown, true, true, false, Some(Held::Old(Part::Settings))),
            ("old window", grown, true, false, true, Some(Held::Old(Part::Window))),
            // what does not pass by itself is said at once
            ("slow bar, old settings", young, false, true, false, Some(Held::Old(Part::Settings))),
        ] {
            assert_eq!(judge(bar, || tells, settings_old, window_old), held, "{name}");
        }
    }

    #[test]
    fn a_file_without_the_mark_is_old_and_one_that_is_not_there_is_not() {
        let dir = std::env::temp_dir().join(format!("lume-dived-parts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("text"), "#!/bin/sh\n").unwrap();
        assert!(is_old(&dir.join("text"), "settings-private") && is_old(Path::new("/bin/sh"), "settings-private"));
        assert!(!is_old(&dir.join("none"), "settings-private"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_age_of_a_program_is_its_own() {
        let mut child = std::process::Command::new("sleep").arg("20").spawn().unwrap();
        let age = age_of(child.id()).unwrap();
        let _ = (child.kill(), child.wait());
        assert!(age < Duration::from_secs(5), "{age:?}");
        assert!(age_of(1).unwrap() >= age && age_of(u32::MAX).is_none());
    }

    #[test]
    fn every_hold_says_which_part_it_is_and_what_to_do() {
        for (part, name) in [(Part::Compositor, "lume-comp"), (Part::Bar, "lume-bar"), (Part::Settings, "lume-settings"), (Part::Window, "lume-dive")] {
            let held = Held::Old(part);
            let notice = held.notice().unwrap();
            assert!(notice.contains(name) && notice.contains("reinstall LumeOS"), "{notice}");
            assert!(held.says().contains(name) && held.says().contains("reinstale"), "{}", held.says());
        }
        assert_eq!(Held::WaitsForBar.notice(), None);
    }
}
