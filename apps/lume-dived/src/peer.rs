// SPDX-License-Identifier: GPL-3.0-or-later
//! Who is on the other end of the daemon's socket.
//!
//! A model that obeys a hostile page must not be able to loosen Dive. `model_cli.rs` already keeps
//! it from the socket; this is the second lock. Only the HUD changes the settings, and what a model
//! started gets the tools and nothing else.

use std::path::{Path, PathBuf};

use lume_dive_core::protocol::ClientRequest;

use crate::model_cli::MARK;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Peer {
    /// The `lume-dive` installed next to this daemon.
    Hud,
    /// A model, or anything one started.
    Model,
    /// Another program of the user: the tray, the command line, an agent of theirs.
    Other,
}

pub const NOT_FOR_MODELS: &str = "refused: a model may only use the Dive tools";
pub const ONLY_IN_A_REQUEST: &str = "refused: a window is only looked for by its title in a request of the user";
pub const ONLY_THE_HUD: &str = "refused: the settings of Lume Dive only change in its own window";

impl Peer {
    pub fn of(pid: Option<i32>) -> Self {
        let Some(pid) = pid.and_then(|p| u32::try_from(p).ok()) else { return Self::Model };
        if from_a_model(pid) {
            return Self::Model;
        }
        match (exe_of(pid), own_exe()) {
            (Some(exe), Some(own)) if exe == own.with_file_name("lume-dive") => Self::Hud,
            _ => Self::Other,
        }
    }

    /// Why this peer may not ask for `req`, if it may not.
    pub fn refusal(self, req: &ClientRequest) -> Option<&'static str> {
        use ClientRequest as R;
        match (self, req) {
            (
                Self::Model,
                R::GetStatus
                | R::Stop
                | R::OverlayAdd { .. }
                | R::OverlayClear
                | R::McpContext { .. }
                | R::McpCapture { .. }
                | R::McpSteps { .. }
                | R::McpWindowAction { .. }
                | R::McpFocusNamed { .. }
                | R::McpOpen { .. },
            ) => None,
            (Self::Model, _) => Some(NOT_FOR_MODELS),
            // The words are of the user and for the model that answers them, not for who comes by.
            (_, R::McpFocusNamed { .. }) => Some(ONLY_IN_A_REQUEST),
            (
                Self::Other,
                R::UpdateConfig { .. } | R::SetMode { .. } | R::SetEngine { .. } | R::SetVoiceReply { .. },
            ) => Some(ONLY_THE_HUD),
            _ => None,
        }
    }
}

/// The turn the model that started `pid` belongs to, by the mark it was given. `None` for a model
/// that only answers.
pub fn turn_of(pid: u32) -> Option<u64> {
    let named = |at: u32| -> Option<String> {
        let environ = std::fs::read(format!("/proc/{at}/environ")).ok()?;
        let var = environ.split(|b| *b == 0).find_map(|var| var.strip_prefix(format!("{MARK}=").as_bytes()))?;
        Some(String::from_utf8_lossy(var).into_owned())
    };
    std::iter::successors(Some(pid), |at| parent(*at)).take(64).take_while(|at| *at > 1).find_map(named)?.parse().ok()
}

/// This binary, also after an update replaced it on disk.
pub fn own_exe() -> Option<PathBuf> {
    exe_of(std::process::id())
}

fn exe_of(pid: u32) -> Option<PathBuf> {
    let exe = std::fs::read_link(format!("/proc/{pid}/exe")).ok()?;
    let path = exe.to_str()?;
    Some(Path::new(path.strip_suffix(" (deleted)").unwrap_or(path)).to_path_buf())
}

/// A model process, or a descendant of one. What cannot be read counts as one.
fn from_a_model(pid: u32) -> bool {
    match marked(pid) {
        Some(false) => {}
        _ => return true,
    }
    if pid != std::process::id() && strayed(pid) {
        return true;
    }
    let mut at = pid;
    for _ in 0..64 {
        match parent(at) {
            Some(0 | 1) => return false,
            Some(up) => at = up,
            None => return true,
        }
        // Processes of other users up there (a login manager) cannot be read, and are no model.
        if marked(at) == Some(true) {
            return true;
        }
    }
    true
}

/// A process in the daemon's own cgroup that does not come from where the daemon came from: one that
/// left a model behind. In `lume-dived.service` that is everything but the daemon itself; started by
/// hand, whoever shares a parent with the daemon (its shell, a test) is let through.
fn strayed(pid: u32) -> bool {
    let me = std::process::id();
    let Some(home) = cgroup(me) else { return true };
    let inside = |pid: u32| cgroup(pid).is_some_and(|c| c == home || c.starts_with(&format!("{}/", home.trim_end_matches('/'))));
    if !inside(pid) {
        return false;
    }
    let line = |from: u32| -> Vec<u32> {
        std::iter::successors(Some(from), |at| parent(*at)).take(64).take_while(|at| *at > 1 && inside(*at)).collect()
    };
    let theirs = line(pid);
    theirs.contains(&me) || !line(me)[1..].iter().any(|up| theirs.contains(up))
}

fn marked(pid: u32) -> Option<bool> {
    let environ = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
    let mark = format!("{MARK}=");
    Some(environ.split(|b| *b == 0).any(|var| var.starts_with(mark.as_bytes())))
}

/// Whether `pid` is one of `programs`, or was started by one.
pub(crate) fn comes_from(pid: u32, programs: &[u32]) -> bool {
    std::iter::successors(Some(pid), |at| parent(*at)).take(64).take_while(|at| *at > 1).any(|at| programs.contains(&at))
}

/// Whether two processes are of one app: the same one, or both in the sandbox of one Flatpak, where
/// the bus only sees the proxy of the app.
pub(crate) fn same_app(a: u32, b: u32) -> bool {
    let sandbox = |pid| cgroup(pid).filter(|group| group.contains("app-flatpak-"));
    a != 0 && (a == b || sandbox(a).is_some_and(|group| sandbox(b) == Some(group)))
}

fn parent(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name comes in parentheses and may hold anything: the fields start after the last one.
    stat.rsplit_once(')')?.1.split_whitespace().nth(1)?.parse().ok()
}

fn cgroup(pid: u32) -> Option<String> {
    let text = std::fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    text.lines().find_map(|l| l.strip_prefix("0::")).map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_dive_core::config::{DiveConfig, DiveEngine};
    use lume_wm::DiveMode;

    #[test]
    fn a_grandchild_of_a_model_is_a_model_even_with_a_clean_environment() {
        use std::io::{BufRead, BufReader};
        // the shell stands for the model; what it starts wipes its own environment
        let mut model = std::process::Command::new("sh")
            .args(["-c", "env -i sleep 20 & echo $!; wait"])
            .env(MARK, "1")
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut line = String::new();
        BufReader::new(model.stdout.take().unwrap()).read_line(&mut line).unwrap();
        let grandchild: i32 = line.trim().parse().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(marked(grandchild as u32), Some(false), "its own environment says nothing");
        assert_eq!(Peer::of(Some(grandchild)), Peer::Model);
        assert_eq!(Peer::of(Some(model.id() as i32)), Peer::Model);
        let _ = std::process::Command::new("kill").arg(grandchild.to_string()).status();
        let _ = model.kill();
        let _ = model.wait();

        assert_eq!(Peer::of(Some(std::process::id() as i32)), Peer::Other, "a program of the user");
        // a neighbour from the same shell is no stray; a child of the daemon that says nothing is
        assert!(!strayed(parent(std::process::id()).unwrap()));
        let mut child = std::process::Command::new("sleep").arg("20").spawn().unwrap();
        assert_eq!(Peer::of(Some(child.id() as i32)), Peer::Model);
        // and so is one that left its parent behind
        let out = std::process::Command::new("sh").args(["-c", "setsid sleep 20 >/dev/null 2>&1 & echo $!"]).output().unwrap();
        let orphan: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        assert_eq!(Peer::of(Some(orphan)), Peer::Model);
        let _ = std::process::Command::new("kill").arg(orphan.to_string()).status();
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(Peer::of(None), Peer::Model, "unknown counts as a model");
        assert_eq!(Peer::of(Some(i32::MAX)), Peer::Model, "gone already counts as one too");
    }

    #[test]
    fn what_a_model_starts_belongs_to_its_turn() {
        use std::io::{BufRead, BufReader};
        for (mark, turn) in [("42", Some(42)), ("none", None)] {
            let mut model = std::process::Command::new("sh")
                .args(["-c", "env -i sleep 20 & echo $!; wait"])
                .env(MARK, mark)
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            let mut line = String::new();
            BufReader::new(model.stdout.take().unwrap()).read_line(&mut line).unwrap();
            let child: u32 = line.trim().parse().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(200));
            assert_eq!((turn_of(model.id()), turn_of(child)), (turn, turn));
            let _ = std::process::Command::new("kill").arg(child.to_string()).status();
            let _ = model.kill();
            let _ = model.wait();
        }
        assert_eq!(turn_of(std::process::id()), None);
    }

    #[test]
    fn only_the_hud_changes_the_settings_and_a_model_only_uses_the_tools() {
        use ClientRequest as R;
        let settings = R::UpdateConfig { config: DiveConfig { enabled: true, ..DiveConfig::default() } };
        assert_eq!(Peer::Hud.refusal(&settings), None);
        assert_eq!(Peer::Other.refusal(&settings), Some(ONLY_THE_HUD));
        for req in [
            R::SetMode { mode: DiveMode::Act },
            R::SetMode { mode: DiveMode::Guide },
            R::SetEngine { engine: DiveEngine::Claude },
            R::SetVoiceReply { enabled: false },
        ] {
            assert_eq!(Peer::Other.refusal(&req), Some(ONLY_THE_HUD), "{req:?}");
        }
        let ask = R::Prompt { text: "x".into(), mode: None, engine: None };
        assert_eq!(Peer::Other.refusal(&ask), None, "the command line still asks");
        for req in [
            settings,
            R::Subscribe,
            R::GetConfig,
            R::SetMode { mode: DiveMode::Act },
            R::SetEngine { engine: DiveEngine::Gemini },
            R::Prompt { text: "x".into(), mode: Some(DiveMode::Act), engine: None },
            R::VoiceStart,
            R::VoiceToggle,
            R::SetVoiceReply { enabled: true },
            R::HudToggle,
            R::HudShow,
            R::HudSettings,
            R::HudHide,
        ] {
            assert_eq!(Peer::Model.refusal(&req), Some(NOT_FOR_MODELS), "{req:?}");
        }
        let named = R::McpFocusNamed { words: "mapa".into() };
        for peer in [Peer::Hud, Peer::Other] {
            assert_eq!(peer.refusal(&named), Some(ONLY_IN_A_REQUEST), "{peer:?}");
        }
        for req in [R::McpContext { include_a11y: true }, R::Stop, R::OverlayClear, named] {
            assert_eq!(Peer::Model.refusal(&req), None, "{req:?}");
        }
    }

    #[test]
    fn what_a_program_starts_comes_from_it() {
        let me = std::process::id();
        let mut child = std::process::Command::new("sleep").arg("20").spawn().unwrap();
        assert!(comes_from(me, &[me]) && comes_from(child.id(), &[me]));
        assert!(!comes_from(me, &[child.id()]) && !comes_from(me, &[]));
        // and it is still another app
        assert!(same_app(me, me) && !same_app(me, child.id()) && !same_app(0, 0));
        let _ = child.kill();
        let _ = child.wait();
    }
}
