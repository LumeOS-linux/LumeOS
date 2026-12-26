// SPDX-License-Identifier: GPL-3.0-or-later
//! Who is on the other end of the daemon's socket.
//!
//! A model that obeys a hostile page must not be able to loosen Dive. `model_cli.rs` already keeps
//! it from the socket; this is the second lock. Only the HUD changes the settings, and what a model
//! started gets the tools and nothing else.

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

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
    /// It runs from where the `lume-dive` of this daemon was, and is another file: an update, or somebody put it there.
    NewHud,
}

/// For whoever is not the Dive, in this version.
pub const NOT_FROM_OUTSIDE: &str = "refused: in this version no program outside Lume Dive may act on the screen, and no setting changes that. \
     Trying again does not help. Reading the screen still works. Tell the user, who may ask for it in the Lume Dive window or by voice";

/// The same outside of a machine of tests: what it reads is for the user, in its window.
pub const ONLY_ITS_WINDOW: &str = "refused: on this computer only the window of Lume Dive may ask it something, look at the screen through it or read \
     what it says, and nothing changes that. Tell the user, who may ask there";

/// Whether a program outside may ask for `req` outside of a machine of tests: what stops it or brings up its window, and how it stands.
/// Without a `_`: a new request has to say.
pub fn is_for_all(req: &ClientRequest) -> bool {
    use ClientRequest as R;
    match req {
        R::GetStatus | R::Stop | R::VoiceStop | R::HudToggle | R::HudShow | R::HudSettings | R::HudHide => true,
        R::Prompt { .. }
        | R::McpSteps { .. }
        | R::McpWindowAction { .. }
        | R::McpOpen { .. }
        | R::McpContext { .. }
        | R::McpCapture { .. }
        | R::Answer { .. }
        | R::VoiceStart
        | R::VoiceToggle
        | R::Subscribe
        | R::GetConfig
        | R::UpdateConfig { .. }
        | R::SetControl { .. }
        | R::Understood { .. }
        | R::LetAct { .. }
        | R::GiveAccessibilityBack
        | R::SetMode { .. }
        | R::SetEngine { .. }
        | R::SetVoiceReply { .. }
        | R::OverlayAdd { .. }
        | R::OverlayClear => false,
    }
}

/// The user reads it in the new window.
pub const RESTART: &str = "O Dive foi atualizado e ainda roda a versão antiga. Reinicie-o para continuar: no terminal, \
     `systemctl --user restart lume-dived lume-dive`. Sair da sessão e entrar de novo também resolve.";

pub const NOT_FOR_MODELS: &str = "refused: a model may only use the Dive tools";
pub const ONLY_THE_USER: &str = "refused: only the user answers a question of Lume Dive, on its HUD";
pub const ONLY_THE_HUD: &str = "refused: the settings of Lume Dive only change in its own window";

/// After Esc twice, for whoever is not the Dive.
pub const OUTSIDE_SHUT: &str = "refused: the user pressed Esc twice or locked the screen, or Lume Dive lost it and cannot tell, so no program outside it may act. \
     Trying again does not help, and neither does another program or a restart: only the user lets programs act again, by \
     writing a request in the Lume Dive window or by turning Control off and on there. Tell them that, and stop";

/// Whether `req` acts, or makes the Dive act. What only looks goes on. Without a `_`: a new request has to say.
pub fn acts(req: &ClientRequest) -> bool {
    use ClientRequest as R;
    match req {
        R::Prompt { .. } | R::McpSteps { .. } | R::McpWindowAction { .. } | R::McpOpen { .. } => true,
        // The microphone hears the user, and what they say is a request of theirs. An answer never gets this far, and
        // only the window of the Dive may give one.
        R::Answer { .. }
        | R::VoiceStart
        | R::VoiceToggle
        | R::VoiceStop
        | R::Subscribe
        | R::GetStatus
        | R::GetConfig
        | R::UpdateConfig { .. }
        | R::SetControl { .. }
        | R::Understood { .. }
        | R::LetAct { .. }
        | R::GiveAccessibilityBack
        | R::SetMode { .. }
        | R::SetEngine { .. }
        | R::SetVoiceReply { .. }
        | R::HudToggle
        | R::HudShow
        | R::HudSettings
        | R::HudHide
        | R::Stop
        | R::OverlayAdd { .. }
        | R::OverlayClear
        | R::McpContext { .. }
        | R::McpCapture { .. } => false,
    }
}

impl Peer {
    /// Whether `req` is the user letting programs act again: only what they do in the window of the Dive. A program may
    /// open the microphone and play a sound, or run the command line.
    pub fn lets_programs_act(self, req: &ClientRequest) -> bool {
        self == Self::Hud
            && match req {
                ClientRequest::Prompt { text, .. } => !text.trim().is_empty(),
                ClientRequest::SetControl { on } => *on,
                _ => false,
            }
    }

    pub fn of(pid: Option<i32>) -> Self {
        let Some(pid) = pid.and_then(|p| u32::try_from(p).ok()) else { return Self::Model };
        if from_a_model(pid) {
            return Self::Model;
        }
        match (exe_of(pid), own_exe()) {
            (Some(exe), Some(own)) => match Self::by_name(&exe, &own) {
                Self::Hud if HUD.get().is_some_and(|known| *known != file_of(Path::new(&format!("/proc/{pid}/exe")))) => Self::NewHud,
                peer => peer,
            },
            _ => Self::Other,
        }
    }

    /// Who the program `exe` is to the daemon `own`, once it is known that no model started it.
    fn by_name(exe: &Path, own: &Path) -> Self {
        if exe == own.with_file_name("lume-dive") { Self::Hud } else { Self::Other }
    }

    /// Why this peer may not ask for `req`, if it may not.
    pub fn refusal(self, req: &ClientRequest) -> Option<&'static str> {
        use ClientRequest as R;
        if self == Self::NewHud && matches!(req, R::LetAct { told: None, .. }) {
            // What the user takes back counts at once, by a window that is newer than this daemon too.
            return None;
        }
        if matches!(self, Self::Other | Self::NewHud) && !is_for_all(req) && !crate::onde::is_for_tests() {
            return Some(if self == Self::NewHud { RESTART } else { ONLY_ITS_WINDOW });
        }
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
                | R::McpOpen { .. },
            ) => None,
            (Self::Model, _) => Some(NOT_FOR_MODELS),
            (
                Self::NewHud,
                R::UpdateConfig { .. }
                | R::SetControl { .. }
                | R::Understood { .. }
                | R::LetAct { told: Some(_), .. }
                | R::GiveAccessibilityBack
                | R::SetMode { .. }
                | R::SetEngine { .. }
                | R::SetVoiceReply { .. }
                | R::Prompt { .. }
                | R::McpSteps { .. }
                | R::McpWindowAction { .. }
                | R::McpOpen { .. },
            ) => Some(RESTART),
            (
                Self::Other,
                R::UpdateConfig { .. } | R::SetControl { .. } | R::GiveAccessibilityBack | R::SetMode { .. } | R::SetEngine { .. } | R::SetVoiceReply { .. },
            ) => Some(ONLY_THE_HUD),
            (Self::Other, R::Answer { .. } | R::Understood { .. } | R::LetAct { .. }) => Some(ONLY_THE_USER),
            _ => None,
        }
    }
}

/// A file on the disk, as far as it can be told from another one: where it is, how long, and since when.
type File = Option<(u64, u64, u64, i64, i64)>;

fn file_of(path: &Path) -> File {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino(), m.size(), m.mtime(), m.mtime_nsec()))
}

/// The `lume-dive` that was beside the daemon as it began.
static HUD: OnceLock<File> = OnceLock::new();

/// Call it once, as the daemon begins: a window of another file is not the one of the user from here on.
pub fn know_the_hud() {
    let _ = HUD.set(own_exe().and_then(|own| file_of(&own.with_file_name("lume-dive"))));
}

/// The models that may act: their process, when it began, and the turn.
static ACTING: Mutex<Vec<(u32, u64, u64)>> = Mutex::new(Vec::new());

fn acting() -> MutexGuard<'static, Vec<(u32, u64, u64)>> {
    ACTING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What `pid`, which the daemon has just started, starts may act in `turn`, for as long as this lives.
#[must_use]
pub struct Acts(u32, u64);

pub fn acts_in(pid: u32, turn: u64) -> Option<Acts> {
    let began = began(pid)?;
    acting().push((pid, began, turn));
    Some(Acts(pid, began))
}

impl Drop for Acts {
    fn drop(&mut self) {
        acting().retain(|(pid, began, _)| (*pid, *began) != (self.0, self.1));
    }
}

/// The turn `pid` may act in: the one of the model that the daemon started and `pid` comes from. What a process says
/// of itself counts for nothing, for any program can copy the mark. One that left its parents behind comes from nobody
/// and may not act either; the tools of the model are a plain child of it.
pub fn turn_of(pid: u32) -> Option<u64> {
    let line: Vec<(u32, u64)> = std::iter::successors(Some(pid), |at| parent(*at)).take(64).take_while(|at| *at > 1).map_while(|at| Some((at, began(at)?))).collect();
    acting().iter().find(|(pid, began, _)| line.contains(&(*pid, *began))).map(|(_, _, turn)| *turn)
}

/// When the process began, in ticks since the start of the machine: its number may be given to another one later.
pub fn began(pid: u32) -> Option<u64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

/// Now, in the ticks of [`began`]: a hundred of them are a second.
pub fn ticks_now() -> Option<u64> {
    let uptime = std::fs::read_to_string("/proc/uptime").ok()?;
    let seconds: f64 = uptime.split_whitespace().next()?.parse().ok()?;
    Some((seconds * 100.0) as u64)
}

/// How long this process runs, to ten milliseconds.
pub fn own_age_ms() -> Option<u64> {
    Some(ticks_now()?.saturating_sub(began(std::process::id())?) * 10)
}

/// This binary, also after an update replaced it on disk.
pub fn own_exe() -> Option<PathBuf> {
    exe_of(std::process::id())
}

/// The program that a process runs, also after an update replaced it on disk.
pub fn exe_of(pid: u32) -> Option<PathBuf> {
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
    fn nobody_turns_the_dive_on_by_passing_for_the_hud() {
        let turn_on = ClientRequest::SetControl { on: true };
        // by name: only the HUD installed next to the daemon
        let own = Path::new("/opt/lume/lume-dived");
        assert_eq!(Peer::by_name(Path::new("/opt/lume/lume-dive"), own).refusal(&turn_on), None);
        // the last one but one is `lume-dived --mcp`, for the agents of the user
        for exe in ["/tmp/lume-dive", "/opt/lume/bin/lume-dive", "/opt/lume/lume-dived", "/usr/bin/python3"] {
            assert_eq!(Peer::by_name(Path::new(exe), own).refusal(&turn_on), Some(ONLY_THE_HUD), "{exe}");
        }

        // the very file of the HUD, but a model started it, or it left the daemon behind
        let hud = own_exe().unwrap().with_file_name("lume-dive");
        crate::model_cli::tests::program_at(&hud, "/bin/sh");
        for mark in [Some("7"), Some("none"), None] {
            let mut run = std::process::Command::new(&hud);
            run.args(["-c", "read wait"]).stdin(std::process::Stdio::piped());
            if let Some(mark) = mark {
                run.env(MARK, mark);
            }
            let mut run = run.spawn().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(200));
            let (exe, peer) = (exe_of(run.id()), Peer::of(Some(run.id() as i32)));
            let _ = run.kill();
            let _ = run.wait();
            assert_eq!(exe.as_ref(), Some(&hud), "it does look like the HUD");
            assert_eq!(peer.refusal(&turn_on), Some(NOT_FOR_MODELS), "{mark:?}");
        }
        let _ = std::fs::remove_file(&hud);
    }

    /// A shell that runs `script`, and the number that it says.
    fn says(script: &str, mark: &str) -> (std::process::Child, u32) {
        use std::io::{BufRead, BufReader};
        let mut shell = std::process::Command::new("sh").args(["-c", script]).env(MARK, mark).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let mut line = String::new();
        BufReader::new(shell.stdout.take().unwrap()).read_line(&mut line).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(200));
        (shell, line.trim().parse().unwrap())
    }

    fn ends(mut shell: std::process::Child, other: u32) {
        let _ = std::process::Command::new("kill").arg(other.to_string()).status();
        let _ = shell.kill();
        let _ = shell.wait();
    }

    #[test]
    fn what_a_model_starts_belongs_to_its_turn_and_to_no_other() {
        // it wipes its environment, or says another turn
        for wipe in ["env -i", "env LUME_DIVE_MODEL=7"] {
            let (model, child) = says(&format!("{wipe} sleep 20 & echo $!; wait"), "42");
            assert_eq!((turn_of(model.id()), turn_of(child)), (None, None), "nobody said that it may act");
            let acts = acts_in(model.id(), 42).unwrap();
            assert_eq!((turn_of(model.id()), turn_of(child)), (Some(42), Some(42)), "{wipe}");
            // it outlives the turn
            drop(acts);
            assert_eq!((turn_of(model.id()), turn_of(child)), (None, None), "{wipe}");
            ends(model, child);
        }
        assert_eq!(turn_of(std::process::id()), None);
    }

    /// As the real one starts its tools: node, with a server that it starts with an environment of its own, maybe in a
    /// session of its own and through a shell.
    #[test]
    #[ignore = "needs node: run it by name with --ignored, where there is one"]
    fn the_tools_of_a_model_that_is_node_act_however_deep_they_are() {
        assert!(std::process::Command::new("node").arg("--version").output().is_ok(), "no node here, so this proves nothing");
        for (detached, tool) in [(false, "sleep 20 & echo $!; wait"), (true, "sleep 20 & echo $!; wait"), (true, "sh -c 'sleep 20 & echo $!; wait' & wait")] {
            let start = format!("require('child_process').spawn('sh',['-c',{tool:?}],{{detached:{detached},env:{{PATH:process.env.PATH}},stdio:['ignore','inherit','ignore']}});setTimeout(()=>{{}},20000)");
            use std::io::{BufRead, BufReader};
            let mut model = std::process::Command::new("node").args(["-e", &start]).env(MARK, "42").stdout(std::process::Stdio::piped()).spawn().unwrap();
            let mut line = String::new();
            BufReader::new(model.stdout.take().unwrap()).read_line(&mut line).unwrap();
            let server: u32 = line.trim().parse().unwrap();
            let acts = acts_in(model.id(), 42).unwrap();
            assert_ne!(parent(server), Some(model.id()), "there is a shell in between");
            assert_eq!((turn_of(server), Peer::of(Some(server as i32))), (Some(42), Peer::Model), "{detached} {tool}");
            drop(acts);
            assert_eq!(turn_of(server), None, "the turn is over");
            ends(model, server);
        }
    }

    #[test]
    fn a_program_that_copies_the_mark_and_the_turn_may_not_act() {
        let (model, tool) = says("sleep 20 & echo $!; wait", "42");
        let _acts = acts_in(model.id(), 42).unwrap();
        let (copy, child) = says("sleep 20 & echo $!; wait", "42");
        assert_eq!(turn_of(tool), Some(42));
        assert_eq!((turn_of(copy.id()), turn_of(child)), (None, None));
        // and it gets no more than any other program: it counts as a model of no turn
        assert_eq!(Peer::of(Some(copy.id() as i32)), Peer::Model);
        ends(model, tool);
        ends(copy, child);
    }

    #[test]
    fn what_leaves_the_model_behind_may_not_act() {
        // two forks, and the one in between is gone
        let (model, loose) = says("(setsid sleep 20 >/dev/null 2>&1 & echo $!); sleep 20", "42");
        let _acts = acts_in(model.id(), 42).unwrap();
        assert_ne!(parent(loose), Some(model.id()));
        assert_eq!((turn_of(loose), Peer::of(Some(loose as i32))), (None, Peer::Model));
        ends(model, loose);
    }

    #[test]
    fn a_number_that_was_given_to_another_process_is_not_the_model() {
        let (model, child) = says("sleep 20 & echo $!; wait", "42");
        acting().push((model.id(), began(model.id()).unwrap() - 1, 43));
        assert_eq!(turn_of(child), None);
        acting().retain(|(_, _, turn)| *turn != 43);
        ends(model, child);
    }

    #[test]
    fn another_file_in_the_place_of_the_window_is_not_the_window() {
        let dir = std::env::temp_dir().join(format!("lume-dived-hud-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hud = dir.join("lume-dive");
        crate::model_cli::tests::program_at(&hud, "/bin/sh");
        let was = file_of(&hud);
        assert!(was.is_some() && was == file_of(&hud));
        // an update that puts a new one there, and one that writes over it; the one that runs is still the old one
        let mut run = std::process::Command::new(&hud).args(["-c", "read wait"]).stdin(std::process::Stdio::piped()).spawn().unwrap();
        std::fs::copy("/bin/sh", dir.join("new")).unwrap();
        std::fs::rename(dir.join("new"), &hud).unwrap();
        assert_ne!(file_of(&hud), was);
        assert_eq!(file_of(Path::new(&format!("/proc/{}/exe", run.id()))), was);
        let _ = (run.kill(), run.wait(), std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn a_new_window_with_the_old_daemon_reads_that_it_has_to_begin_again() {
        use ClientRequest as R;
        for req in [R::Prompt { text: "x".into(), mode: None, engine: None }, R::SetControl { on: true }, R::GiveAccessibilityBack, R::SetMode { mode: DiveMode::Act }] {
            assert_eq!(Peer::NewHud.refusal(&req), Some(RESTART), "{req:?}");
            assert!(!Peer::NewHud.lets_programs_act(&req));
        }
        // it still shows how things stand, and stops what runs
        for req in [R::Subscribe, R::GetStatus, R::Stop, R::HudToggle, R::VoiceToggle] {
            assert_eq!(Peer::NewHud.refusal(&req), None, "{req:?}");
        }
        assert!(RESTART.contains("atualizado") && RESTART.contains("systemctl --user restart lume-dived lume-dive"));
    }

    #[test]
    fn only_the_hud_changes_the_settings_and_a_model_only_uses_the_tools() {
        use ClientRequest as R;
        let settings = R::UpdateConfig { config: DiveConfig { enabled: true, ..DiveConfig::default() } };
        assert_eq!(Peer::Hud.refusal(&settings), None);
        assert_eq!(Peer::Other.refusal(&settings), Some(ONLY_THE_HUD));
        for req in [
            R::SetControl { on: true },
            R::SetControl { on: false },
            R::GiveAccessibilityBack,
            R::SetMode { mode: DiveMode::Act },
            R::SetMode { mode: DiveMode::Guide },
            R::SetEngine { engine: DiveEngine::Claude },
            R::SetVoiceReply { enabled: false },
        ] {
            assert_eq!(Peer::Other.refusal(&req), Some(ONLY_THE_HUD), "{req:?}");
        }
        for go in [true, false] {
            let answer = R::Answer { id: 1, go, at: None };
            assert_eq!(Peer::Hud.refusal(&answer), None);
            assert_eq!(Peer::Other.refusal(&answer), Some(ONLY_THE_USER));
            assert_eq!(Peer::Model.refusal(&answer), Some(NOT_FOR_MODELS));
        }
        let ask = R::Prompt { text: "x".into(), mode: None, engine: None };
        assert_eq!(Peer::Other.refusal(&ask), None, "the command line still asks");
        for req in [
            settings,
            R::SetControl { on: true },
            R::GiveAccessibilityBack,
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
        for req in [R::McpContext { include_a11y: true }, R::Stop, R::OverlayClear] {
            assert_eq!(Peer::Model.refusal(&req), None, "{req:?}");
        }
    }
}
