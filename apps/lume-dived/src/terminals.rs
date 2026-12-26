// SPDX-License-Identifier: GPL-3.0-or-later
//! Whether a program has a terminal open, whatever its name: there is always one that no list has.
//!
//! It is read right before the Dive clicks or types, and kept for nothing else: the step before may
//! have opened one. What cannot be told is refused.
//!
//! Not seen: a terminal in a web page (its server has it), one that another process holds for the
//! window (Electron, `footclient`), one of a mount namespace with its `pts` somewhere else, and one
//! that opens after the look, while the same batch is on its way.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use lume_dive_core::safety::{AGENTS_OFF, UNKNOWN_PROGRAM};

/// The most open files looked at in one program, and the longest a look takes.
const MOST_FILES: usize = 4096;
const MOST_TIME: Duration = Duration::from_millis(200);

/// What was seen of a process, which `start` tells from a later one with the same number.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Looked {
    pid: u32,
    start: u64,
    open: bool,
}

/// Looks at `programs`. The answer leaves out those that could not be told, and is empty as soon as
/// `stopped` ends. Nobody may hold the state meanwhile: Esc twice needs it.
pub(crate) async fn look_at(programs: BTreeSet<u32>, stopped: impl Future<Output = ()>) -> Vec<Looked> {
    if programs.is_empty() {
        return Vec::new();
    }
    let until = Instant::now() + MOST_TIME;
    let look = tokio::task::spawn_blocking(move || programs.into_iter().filter_map(|pid| look(pid, until)).collect());
    tokio::select! {
        biased;
        () = stopped => Vec::new(),
        found = tokio::time::timeout(MOST_TIME, look) => found.ok().and_then(Result::ok).unwrap_or_default(),
    }
}

/// Whether the program `pid` has a terminal open right now. `None`: that cannot be told.
pub(crate) async fn has_one(pid: u32) -> Option<bool> {
    look_at(BTreeSet::from([pid]), std::future::pending()).await.first().map(|seen| seen.open)
}

/// Whether the process began less than `ago` before now. One that nobody can tell of may have.
pub(crate) fn is_younger(pid: u32, ago: Duration) -> bool {
    began_within(pid, ago).unwrap_or(true)
}

/// The same, and `None` where nobody can tell.
fn began_within(pid: u32, ago: Duration) -> Option<bool> {
    uptime().zip(started(pid)).map(|(up, start)| up - start as f64 / TICKS <= ago.as_secs_f64())
}

/// Whether the process began since `at`, for the one that `at` is the order to begin of. `None` where nobody can tell.
pub(crate) fn began_since(pid: u32, at: Instant) -> Option<bool> {
    // The clock is read first: what passes until `at` is asked only gives more time.
    let up = uptime()?;
    let ago = at.elapsed();
    Some(is_since(up, started(pid)?, ago))
}

/// A process that began at `start`, by a clock at `up` now: both leave out what is less than a tick, so it looks up to one older than it is.
fn is_since(up: f64, start: u64, ago: Duration) -> bool {
    const LEFT_OUT: f64 = 1.0 / TICKS;
    up - start as f64 / TICKS <= ago.as_secs_f64() + LEFT_OUT
}

/// What the kernel counts in for everybody else, whatever it runs with.
const TICKS: f64 = 100.0;

fn uptime() -> Option<f64> {
    fs::read_to_string("/proc/uptime").ok()?.split_whitespace().next()?.parse().ok()
}

/// Why the Dive neither clicks nor types in one of `programs`, after what was seen of them.
pub(crate) fn refusal(programs: &BTreeSet<u32>, looked: &[Looked]) -> Option<&'static str> {
    programs.iter().find_map(|pid| {
        let seen = looked.iter().find(|seen| seen.pid == *pid && started(*pid) == Some(seen.start));
        match seen {
            Some(seen) => seen.open.then_some(AGENTS_OFF),
            None => Some(UNKNOWN_PROGRAM),
        }
    })
}

fn look(pid: u32, until: Instant) -> Option<Looked> {
    let start = started(pid)?;
    #[cfg(test)]
    tests::while_looking(pid);
    let files = fs::read_dir(format!("/proc/{pid}/fd")).ok()?;
    let open = holds_a_terminal(files.map(|file| fs::read_link(file?.path())), until)?;
    (started(pid) == Some(start)).then_some(Looked { pid, start, open })
}

/// Whether one of the open files is the side of a pseudoterminal that types into a shell. `None` when
/// that cannot be told.
fn holds_a_terminal(files: impl Iterator<Item = io::Result<PathBuf>>, until: Instant) -> Option<bool> {
    for (at, file) in files.enumerate() {
        if at >= MOST_FILES || Instant::now() > until {
            return None;
        }
        match file {
            Ok(to) if to == Path::new("/dev/ptmx") || to == Path::new("/dev/pts/ptmx") => return Some(true),
            Ok(_) => {}
            // closed since the list was read
            Err(err) if err.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }
    }
    Some(false)
}

/// When the process started, in ticks since the computer did, see proc_pid_stat(5).
fn started(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // Its name may have spaces and brackets, and ends at the last one.
    stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use std::collections::BTreeMap;
    use std::sync::{Mutex, PoisonError};

    use super::*;

    type During = Box<dyn FnOnce() + Send>;
    /// What a test does while the open files of its program are read.
    static DURING: Mutex<BTreeMap<u32, During>> = Mutex::new(BTreeMap::new());

    pub(super) fn while_looking(pid: u32) {
        let during = DURING.lock().unwrap_or_else(PoisonError::into_inner).remove(&pid);
        if let Some(during) = during {
            during();
        }
    }

    /// Does `it` during the next look at `pid`.
    pub(crate) fn during_the_look(pid: u32, it: impl FnOnce() + Send + 'static) {
        DURING.lock().unwrap_or_else(PoisonError::into_inner).insert(pid, Box::new(it));
    }

    fn later() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    /// The order goes out at 100.0099 s, and the process begins right then, which the kernel tells as 100.00. One that began 30 ms before is older.
    #[test]
    fn a_process_that_began_with_the_order_is_not_older_than_it() {
        for (up, start, ago, is) in [(100.02, 10000, 10_200, true), (100.05, 10000, 10_100, false), (103.0, 10000, 3_000_000, true), (103.0, 9995, 3_000_000, false)] {
            assert_eq!(is_since(up, start, Duration::from_micros(ago)), is, "{up} {start} {ago}");
        }
    }

    #[test]
    fn what_cannot_be_told_is_no_answer() {
        let file = |path: &str| Ok(PathBuf::from(path));
        let holds = |files: Vec<io::Result<PathBuf>>| holds_a_terminal(files.into_iter(), later());
        assert_eq!(holds(vec![]), Some(false));
        assert_eq!(holds(vec![file("/home/g/ptmx"), file("/dev/pts/3"), file("socket:[1]")]), Some(false));
        assert_eq!(holds(vec![file("/dev/null"), file("/dev/ptmx")]), Some(true));
        assert_eq!(holds(vec![file("/dev/pts/ptmx")]), Some(true));
        assert_eq!(holds(vec![Err(io::ErrorKind::NotFound.into()), file("/dev/null")]), Some(false), "one that closed");
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::Other] {
            assert_eq!(holds(vec![file("/dev/null"), Err(kind.into())]), None, "{kind:?}");
        }
        let many = |n: usize| (0..n).map(|_| file("/dev/null"));
        assert_eq!(holds(many(MOST_FILES).collect()), Some(false));
        assert_eq!(holds(many(MOST_FILES + 1).collect()), None, "too many to look at");
        assert_eq!(holds(many(MOST_FILES).chain([file("/dev/ptmx")]).collect()), None);
        assert_eq!(holds_a_terminal(many(1), Instant::now() - Duration::from_millis(1)), None, "no time left");
    }

    #[test]
    fn only_a_process_that_was_looked_at_gets_through() {
        let pid = std::process::id();
        let me = BTreeSet::from([pid]);
        let seen = look(pid, later()).unwrap();
        assert!(!seen.open);
        assert_eq!(refusal(&me, &[seen]), None);
        assert_eq!(refusal(&me, &[Looked { open: true, ..seen }]), Some(AGENTS_OFF));
        assert_eq!(refusal(&me, &[]), Some(UNKNOWN_PROGRAM), "a window that came after the look");
        assert_eq!(refusal(&me, &[Looked { start: seen.start + 1, ..seen }]), Some(UNKNOWN_PROGRAM), "another one with its number");
        assert_eq!(refusal(&BTreeSet::from([pid, 0]), &[seen]), Some(UNKNOWN_PROGRAM));
        assert_eq!(refusal(&BTreeSet::new(), &[]), None);
        let mut gone = std::process::Command::new("true").spawn().unwrap();
        let _ = gone.wait();
        assert!(look(gone.id(), later()).is_none());
    }
}
