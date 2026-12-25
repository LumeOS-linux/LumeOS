// SPDX-License-Identifier: GPL-3.0-only
//! The engine's files (CONTRATO, 7). Each is written whole to a temporary file,
//! synced and renamed: 0600, in a folder 0700. Only `lume-routined` writes them.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, BufRead, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use lume_routines::routine::{Routines, V};

use crate::engine::{Owed, Record, Store};

/// History older than this is dropped.
pub const KEEP: Duration = Duration::from_secs(30 * 24 * 3600);

fn env_dir(var: &str, home_tail: &str) -> PathBuf {
    std::env::var_os(var)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(home_tail))
}

fn runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{}", unsafe { libc::getuid() })))
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub routines: PathBuf,
    pub owed: PathBuf,
    pub history: PathBuf,
    pub state: PathBuf,
    pub socket: PathBuf,
    pub lock: PathBuf,
}

impl Paths {
    pub fn of_session() -> Self {
        let config = env_dir("XDG_CONFIG_HOME", ".config").join("lumeos");
        let state = env_dir("XDG_STATE_HOME", ".local/state").join("lumeos/routines");
        let run = runtime_dir();
        Self {
            routines: config.join("routines.json"),
            owed: state.join("owed.json"),
            history: state.join("history.jsonl"),
            state: run.join("lume-routines/pc.json"),
            socket: run.join("lume-routined.sock"),
            lock: run.join("lume-routined.lock"),
        }
    }

    /// Every file under one folder (tests).
    pub fn under(dir: &Path) -> Self {
        Self {
            routines: dir.join("config/lumeos/routines.json"),
            owed: dir.join("state/lumeos/routines/owed.json"),
            history: dir.join("state/lumeos/routines/history.jsonl"),
            state: dir.join("run/lume-routines/pc.json"),
            socket: dir.join("run/lume-routined.sock"),
            lock: dir.join("run/lume-routined.lock"),
        }
    }
}

/// Makes `dir` (0700) and what is missing above it, each synced into the one above:
/// a debt in a folder that a power cut forgets is a debt lost.
pub fn make_dir(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    let above = dir.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(above) = above {
        make_dir(above)?;
    }
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    above.map_or(Ok(()), |a| File::open(a)?.sync_all())
}

/// Only one pays and changes at a time: held while the file is open, and gone with the
/// process, killed or not. None: another has it.
pub fn alone(lock: &Path) -> io::Result<Option<File>> {
    use std::os::fd::AsRawFd;
    make_dir(lock.parent().ok_or_else(|| io::Error::other("no folder"))?)?;
    let f = OpenOptions::new().write(true).create(true).truncate(false).mode(0o600).open(lock)?;
    if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
        return Ok(Some(f));
    }
    let e = io::Error::last_os_error();
    if e.kind() == io::ErrorKind::WouldBlock { Ok(None) } else { Err(e) }
}

/// Writes `bytes` whole: a temporary file, synced, renamed over, and the folder synced.
pub fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = path.parent().ok_or_else(|| io::Error::other("no folder"))?;
    make_dir(dir)?;
    let tmp = dir.join(format!(".{}.{}.tmp", path.file_name().unwrap_or_default().to_string_lossy(), std::process::id()));
    let mut f = OpenOptions::new().write(true).create(true).truncate(true).mode(0o600).open(&tmp)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, path)?;
    File::open(dir)?.sync_all()
}

/// `routines.json`. No file: none yet. None: it cannot be read (or is of another `v`):
/// then nothing runs and nothing is written over it.
pub fn load_routines(path: &Path) -> Option<Routines> {
    match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Some(Routines::default()),
        Err(e) => {
            log::error!("{}: {e}", path.display());
            None
        }
        Ok(bytes) => match serde_json::from_slice::<Routines>(&bytes) {
            Ok(r) if r.v == V => Some(r),
            Ok(r) => {
                log::error!("{}: v {} is not {V}", path.display(), r.v);
                None
            }
            Err(e) => {
                log::error!("{}: {e}", path.display());
                None
            }
        },
    }
}

/// `owed.json`. One that cannot be read is kept aside as `owed.json.bad`, never lost.
pub fn load_owed(path: &Path) -> Owed {
    let read = match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Owed { v: 1, owed: Vec::new() },
        read => read.and_then(|bytes| Ok(serde_json::from_slice(&bytes)?)),
    };
    read.unwrap_or_else(|e| {
        log::error!("{}: {e}; kept as owed.json.bad", path.display());
        let _ = fs::rename(path, path.with_extension("json.bad"));
        Owed { v: 1, owed: Vec::new() }
    })
}

/// Drops the history older than [`KEEP`].
pub fn prune_history(path: &Path, now_ms: u64) -> io::Result<()> {
    let Ok(f) = File::open(path) else { return Ok(()) };
    let since = now_ms.saturating_sub(KEEP.as_millis() as u64);
    let lines: Vec<String> = io::BufReader::new(f)
        .lines()
        .map_while(Result::ok)
        .filter(|l| serde_json::from_str::<Record>(l).is_ok_and(|r| r.at_ms >= since))
        .collect();
    let mut out = lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    write_whole(path, out.as_bytes())
}

pub struct FileStore {
    pub paths: Paths,
}

impl Store for FileStore {
    fn save_owed(&mut self, owed: &Owed) -> io::Result<()> {
        write_whole(&self.paths.owed, &serde_json::to_vec_pretty(owed)?)
    }

    fn save_routines(&mut self, routines: &Routines) -> io::Result<()> {
        // Broken by hand since it was read, and not told yet: never written over.
        if load_routines(&self.paths.routines).is_none() {
            return Err(io::Error::other("the file there cannot be read"));
        }
        write_whole(&self.paths.routines, &serde_json::to_vec_pretty(routines)?)
    }

    fn record(&mut self, r: &Record) {
        let write = || -> io::Result<()> {
            make_dir(self.paths.history.parent().unwrap())?;
            let mut f = OpenOptions::new().append(true).create(true).mode(0o600).open(&self.paths.history)?;
            let mut line = serde_json::to_vec(r)?;
            line.push(b'\n');
            f.write_all(&line)
        };
        if let Err(e) = write() {
            log::warn!("history: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-routined-test-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn files_are_whole_private_and_a_bad_one_is_never_written_over() {
        let d = dir("store");
        let p = Paths::under(&d);
        assert_eq!(load_routines(&p.routines), Some(Routines::default()), "no file: none yet");
        let mut s = FileStore { paths: p.clone() };
        s.save_routines(&Routines::default()).unwrap();
        let meta = fs::metadata(&p.routines).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        assert_eq!(fs::metadata(p.routines.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
        fs::write(&p.routines, b"{ not json").unwrap();
        assert_eq!(load_routines(&p.routines), None);
        fs::write(&p.routines, br#"{"v":2,"routines":[]}"#).unwrap();
        assert_eq!(load_routines(&p.routines), None, "another v is refused");

        make_dir(p.owed.parent().unwrap()).unwrap();
        fs::write(&p.owed, b"garbage").unwrap();
        assert!(load_owed(&p.owed).owed.is_empty());
        assert!(p.owed.with_extension("json.bad").exists(), "kept aside");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn one_at_a_time_and_the_next_once_it_is_gone() {
        let d = dir("lock");
        let p = Paths::under(&d);
        let first = alone(&p.lock).unwrap();
        assert!(first.is_some());
        assert!(alone(&p.lock).unwrap().is_none(), "another pays nothing meanwhile");
        drop(first);
        assert!(alone(&p.lock).unwrap().is_some());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn the_history_keeps_thirty_days() {
        let d = dir("history");
        let p = Paths::under(&d);
        let mut s = FileStore { paths: p.clone() };
        let day = 24 * 3600 * 1000;
        let now = 100 * day;
        for at in [now - 40 * day, now - 29 * day, now] {
            s.record(&Record { at_ms: at, routine: "r".into(), what: "start".into(), action: None, by: None, from: None, to: None, code: None, why: None });
        }
        prune_history(&p.history, now).unwrap();
        assert_eq!(fs::read_to_string(&p.history).unwrap().lines().count(), 2);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn the_contracts_owed_reads() {
        let o: Owed = serde_json::from_str(include_str!("../../../crates/lume-routines/tests/contrato/owed.json")).unwrap();
        assert_eq!(o.owed[0].before, "none");
        assert_eq!(o.owed[0].set, "greyscale");
    }
}
