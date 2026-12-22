// SPDX-License-Identifier: GPL-3.0-or-later
//! What of the shell is on the screen for the user alone: the dialog that asks for a password, a password or the
//! list of what was copied in sight, the lock screen. None of it is a window, so `lume-comp` is asked by the names
//! of the layers. While it asks for a password nothing goes out and nothing is looked at; the rest is not looked at.
//!
//! No answer is a no. What was found goes into no log beyond which of the reasons it was.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use lume_dive_core::config::DiveConfig;
use lume_dive_core::safety::is_window_blocked;
use lume_wm::WmWindow;
use lume_wm::lume_comp::{Above, LumeCompBackend};
use serde_json::json;
use tokio::sync::Mutex;

use crate::daemon::{OLD_SESSION, SharedState, names_of, task_gen};
use crate::trace;

/// How long `lume-comp` has to say what is there. The usual answer takes less than a millisecond.
const WITHIN: Duration = Duration::from_millis(500);

/// The dialog of `lume-polkit-agent`, and what it darkens the screen with.
const ASKS: [&str; 2] = ["lume_polkit_popover", "lume_polkit_scrim"];
/// What the bar shows of the clipboard.
const COPIED: [&str; 2] = ["lume_clipboard", "lume_clipsync_island"];
const NOTICES: &str = "lume_notification_center";
/// The bar has it up while a password is in sight on it.
const SECRET: &str = "lume_secret_shown";
/// The bar itself.
const ISLAND: &str = "lume_island";
/// All that a picture is asked about.
const IN_A_PICTURE: [&str; 7] = [ASKS[0], ASKS[1], COPIED[0], COPIED[1], NOTICES, SECRET, ISLAND];

pub(crate) const PASSWORD_ASKED: &str =
    "refused: the system is asking the user for a password, and that part is theirs alone; stop here, do not try again or another way";
pub(crate) const LOCKED: &str = "refused: the screen is locked";
pub(crate) const COPIED_SHOWN: &str = "refused: the list of what the user copied is on the screen, so Dive does not look";
pub(crate) const NOTICES_SHOWN: &str = "refused: the list of notifications is on the screen, so Dive does not look";
pub(crate) const SECRET_SHOWN: &str = "refused: a password is in sight on the screen, so Dive does not look";
pub(crate) const OLD_BAR: &str = "refused: the bar of this session does not tell when a password is in sight; the user has to sign out and in again";
pub(crate) const UNSAID: &str = "refused: lume-comp did not say whether the system is asking for a password, so nothing was done";

/// What the user reads when the request ends for it.
pub(crate) const PASSWORD_STOPS: &str = "Parei aqui: o sistema está pedindo a sua senha, e essa parte é só com você. Depois de responder, peça de novo.";

/// Whether the Dive may act now, as far as the shell goes.
pub(crate) async fn may_act(comp: &LumeCompBackend) -> Result<(), String> {
    asked(comp, &ASKS, |_| Ok(())).await
}

/// Whether a picture of the screen may be taken now, or kept that was just taken.
pub(crate) async fn may_look(comp: &LumeCompBackend) -> Result<(), String> {
    asked(comp, &IN_A_PICTURE, |above| in_sight(above, tells_secrets)).await
}

async fn asked(comp: &LumeCompBackend, layers: &[&str], more: impl Fn(&Above) -> Result<(), &'static str>) -> Result<(), String> {
    let started = Instant::now();
    let answer = tokio::time::timeout(WITHIN, comp.above(layers)).await;
    let found = match answer {
        Ok(Ok(above)) if above.layers.iter().any(|layer| ASKS.contains(&layer.as_str())) => Err(PASSWORD_ASKED),
        Ok(Ok(above)) if above.locked => Err(LOCKED),
        Ok(Ok(above)) => more(&above),
        Ok(Err(err)) if err.to_string().contains("unknown variant") => Err(OLD_SESSION),
        Ok(Err(_)) | Err(_) => Err(UNSAID),
    };
    trace::emit("private.asked", json!({ "us": started.elapsed().as_micros() as u64, "layers": layers.len(), "why": found.err() }));
    found.map_err(String::from)
}

fn in_sight(above: &Above, tells: impl Fn() -> bool) -> Result<(), &'static str> {
    let there = |layer: &str| above.layers.iter().any(|l| l == layer);
    if there(SECRET) {
        Err(SECRET_SHOWN)
    } else if COPIED.iter().any(|layer| there(layer)) {
        Err(COPIED_SHOWN)
    } else if there(NOTICES) {
        Err(NOTICES_SHOWN)
    } else if there(ISLAND) && !tells() {
        // An older one shows a password and says nothing.
        Err(OLD_BAR)
    } else {
        Ok(())
    }
}

/// Whether the bar that runs puts [`SECRET`] up: it leaves its PID in this file.
fn tells_secrets() -> bool {
    let mark = std::env::var_os("XDG_RUNTIME_DIR").map(|dir| PathBuf::from(dir).join("lumeos/bar-secret-mark"));
    mark.is_some_and(|mark| marked_by(&mark, "lume-bar"))
}

fn marked_by(mark: &Path, program: &str) -> bool {
    let pid = std::fs::read_to_string(mark).ok().and_then(|text| text.trim().parse::<u32>().ok());
    pid.and_then(crate::peer::exe_of).is_some_and(|exe| exe.file_name().is_some_and(|name| name == program))
}

/// Ends the request when it met the dialog of a password: nothing of it goes on, not even a model that would try
/// another way.
pub(crate) async fn ends_for<T>(shared: &Arc<Mutex<SharedState>>, met: Result<T, String>) -> Result<T, String> {
    if met.as_ref().is_err_and(|why| why == PASSWORD_ASKED) {
        let epoch = task_gen(shared).await;
        shared.lock().await.password_asked(epoch);
    }
    met
}

/// Whether a window is private: by its `app_id` and title, or by the program behind it, whatever those say.
pub(crate) fn is_private(w: &WmWindow, config: &DiveConfig) -> bool {
    is_window_blocked(&w.app_id, &w.title, config) || names_of(w).0.iter().any(|name| is_window_blocked(name, "", config))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn above(layers: &[&str]) -> Above {
        Above { layers: layers.iter().map(ToString::to_string).collect(), locked: false }
    }

    #[test]
    fn a_bar_that_does_not_tell_counts_as_a_password_in_sight() {
        assert_eq!(in_sight(&above(&[]), || false), Ok(()), "no bar, nothing on it");
        assert_eq!(in_sight(&above(&[ISLAND]), || true), Ok(()));
        assert_eq!(in_sight(&above(&[ISLAND]), || false), Err(OLD_BAR));
        assert_eq!(in_sight(&above(&[ISLAND, SECRET]), || true), Err(SECRET_SHOWN));
    }

    #[test]
    fn only_the_bar_that_runs_makes_its_mark_good() {
        let dir = std::env::temp_dir().join(format!("lume-dived-mark-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mark = dir.join("bar-secret-mark");
        assert!(!marked_by(&mark, "lume-bar"), "there is none");
        let me = exe_name();
        for (text, program, good) in [
            (std::process::id().to_string(), me.as_str(), true),
            (format!("{}\n", std::process::id()), me.as_str(), true),
            // another program has that PID by now
            (std::process::id().to_string(), "lume-bar", false),
            (u32::MAX.to_string(), me.as_str(), false),
            (String::new(), me.as_str(), false),
            ("lume-bar".into(), me.as_str(), false),
        ] {
            std::fs::write(&mark, &text).unwrap();
            assert_eq!(marked_by(&mark, program), good, "{text:?} {program}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn exe_name() -> String {
        crate::peer::own_exe().unwrap().file_name().unwrap().to_string_lossy().into_owned()
    }
}
