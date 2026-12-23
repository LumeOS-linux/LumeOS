// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Launchpad was asked and why it closed, each time, in
//! `~/.local/state/lumeos/launchpad-closes.log`. Never what was opened,
//! searched or shown, nor who asked when it is no part of LumeOS.
//!
//! ```text
//! 1798012345.120 started
//! 1798012360.004 asked toggle, by the bar
//! 1798012360.391 asked toggle, by the bar, 387 ms after the last
//! 1798012360.392 closed: toggle, open for 386 ms
//! ```
//!
//! The Dock and the gesture both come from the bar; the shortcut runs
//! `lume-launchpad toggle`, a command. `started` with no `ending` before it:
//! the program before that one ended on its own, or was made to.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Past this the older half goes.
const LIMIT: u64 = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// The Dock, the shortcut and the gesture.
    Toggle,
    Asked,
    Quit,
    /// Left alone, hidden, for as long as the settings say.
    Idle,
    Escape,
    EmptySpace,
    Pinch,
    /// An app was opened.
    App,
    ShowFile,
    /// The surface was closed from outside: lume-comp does so on a press
    /// beside it, or when its output goes.
    Compositor,
}

impl Reason {
    fn name(self) -> &'static str {
        match self {
            Reason::Toggle => "toggle",
            Reason::Asked => "asked",
            Reason::Quit => "quit",
            Reason::Idle => "idle",
            Reason::Escape => "escape",
            Reason::EmptySpace => "empty-space",
            Reason::Pinch => "pinch",
            Reason::App => "app",
            Reason::ShowFile => "show-file",
            Reason::Compositor => "compositor",
        }
    }
}

fn path() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    let state = state.or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".local/state")))?;
    Some(state.join("lumeos/launchpad-closes.log"))
}

fn line(at: SystemTime, what: &str) -> String {
    let at = at.duration_since(UNIX_EPOCH).unwrap_or_default();
    format!("{}.{:03} {what}\n", at.as_secs(), at.subsec_millis())
}

/// The Dock and the gesture.
const BAR: &str = "the bar";

/// Only what the control socket knows is told by its name.
fn asked_line(cmd: &str, by: &str, since: Option<Duration>) -> String {
    let known = ["toggle", "open", "close", "hide", "quit", "reload", "next", "previous"];
    let cmd = known.into_iter().find(|k| *k == cmd).unwrap_or("something else");
    let since = since.map_or(String::new(), |d| format!(", {} ms after the last", d.as_millis()));
    format!("asked {cmd}, by {by}{since}")
}

/// Who is at the other end, from the name of its process.
fn who(comm: Option<&str>) -> &'static str {
    match comm.map(str::trim) {
        Some("lume-bar") => BAR,
        Some("lume-launchpad") => "a command",
        Some("lume-comp") => "the compositor",
        Some(_) => "another program",
        None => "someone gone by now",
    }
}

fn append(path: &Path, line: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    if std::fs::metadata(path).is_ok_and(|m| m.len() > LIMIT) {
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let half = text.len() / 2;
        let from = text.bytes().skip(half).position(|b| b == b'\n').map_or(text.len(), |i| half + i + 1);
        std::fs::write(path, &text.as_bytes()[from..])?;
    }
    std::fs::OpenOptions::new().create(true).append(true).open(path)?.write_all(line.as_bytes())
}

type Job = (String, Option<Sender<()>>);

/// One thread writes, away from the one that draws, in the order it is told.
static WRITER: LazyLock<Mutex<Sender<Job>>> = LazyLock::new(|| {
    let (tx, rx) = channel::<Job>();
    let _ = std::thread::Builder::new().name("lp-closes".into()).spawn(move || {
        let path = path();
        for (line, done) in rx {
            if let Some(path) = &path {
                let _ = append(path, &line);
            }
            if let Some(done) = done {
                let _ = done.send(());
            }
        }
    });
    Mutex::new(tx)
});

fn note(what: &str, done: Option<Sender<()>>) {
    // The tests' are nobody's.
    if cfg!(test) {
        return;
    }
    let job = (line(SystemTime::now(), what), done);
    let _ = WRITER.lock().unwrap_or_else(|e| e.into_inner()).send(job);
}

pub fn started() {
    note("started", None);
}

/// The program ends after this: what was told is on disk, or late.
pub fn ending(why: Reason) {
    let (tx, rx) = channel();
    note(&format!("ending: {}", why.name()), Some(tx));
    let _ = rx.recv_timeout(Duration::from_millis(100));
}

pub fn closed(why: Reason, open: Option<Duration>) {
    let open = open.map_or(String::new(), |d| format!(", open for {} ms", d.as_millis()));
    note(&format!("closed: {}{open}", why.name()), None);
}

/// What came to nothing, being the other half of a double click.
pub fn double_click(half: &str) {
    note(&format!("not counted: {half} of a double click"), None);
}

/// One line of the control socket.
#[derive(Debug, Clone)]
pub struct Ask {
    pub cmd: String,
    pub at: Instant,
    /// By the Dock, or the gesture.
    pub by_bar: bool,
}

/// A line of the control socket, from the process `pid`, as it comes.
pub fn asked(cmd: String, pid: Option<i32>) -> Ask {
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let since = LAST.lock().unwrap_or_else(|e| e.into_inner()).replace(Instant::now()).map(|at| at.elapsed());
    let comm = pid.and_then(|pid| std::fs::read_to_string(format!("/proc/{pid}/comm")).ok());
    let by = who(comm.as_deref());
    note(&asked_line(cmd.trim(), by, since), None);
    Ask { cmd, at: Instant::now(), by_bar: by == BAR }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_says_when_who_and_what_but_no_name_of_others() {
        let at = UNIX_EPOCH + Duration::from_millis(1_798_012_360_004);
        assert_eq!(line(at, "started"), "1798012360.004 started\n");
        assert_eq!(asked_line("toggle", who(Some("lume-bar\n")), None), "asked toggle, by the bar");
        let second = asked_line("toggle", who(Some("lume-launchpad")), Some(Duration::from_millis(387)));
        assert_eq!(second, "asked toggle, by a command, 387 ms after the last");
        let stranger = asked_line("open my-secret", who(Some("firefox")), None);
        assert_eq!(stranger, "asked something else, by another program");
    }

    #[test]
    fn the_log_never_grows_past_its_limit_and_keeps_the_latest_whole() {
        let dir = std::env::temp_dir().join(format!("lp-closes-{}", std::process::id()));
        let file = dir.join("deep/launchpad-closes.log");
        for n in 0..4000 {
            append(&file, &format!("{} escape 10 ms\n", 1_798_000_000 + n)).unwrap();
        }
        let text = std::fs::read_to_string(&file).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(text.len() as u64 <= LIMIT + 64, "{}", text.len());
        assert!(text.ends_with("1798003999 escape 10 ms\n"));
        assert!(text.lines().all(|l| l.starts_with("1798") && l.ends_with(" escape 10 ms")), "no line is cut");
    }
}
