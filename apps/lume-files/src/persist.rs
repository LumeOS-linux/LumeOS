// SPDX-License-Identifier: GPL-3.0-only
//! Crash-safe and multi-window-safe file persistence helpers.
//!
//! Multiple `lume-files` windows run as independent OS processes sharing user
//! state files (GTK bookmarks, starred fallback). To prevent both torn writes
//! and lost updates across concurrent windows:
//! 1. Callers wrap each read-modify-write cycle in [`with_lock`] on a dedicated
//!    sibling lockfile whose inode is never replaced by `rename`.
//! 2. [`write_atomic`] writes into a unique per-process/per-call temp file in
//!    the target directory, flushes to storage, and atomically replaces the
//!    destination with `rename` (never truncating the destination in place).

use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{FlockOperation, flock};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns a sibling lockfile path `.<filename>.lock` next to `file`.
pub fn sibling_lock(file: &Path) -> Result<PathBuf, String> {
    let parent = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("invalid target path {}", file.display()))?;
    let stem = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state");
    Ok(parent.join(format!(".{stem}.lock")))
}

/// Acquires an exclusive advisory `flock` on `lock_path` (creating its parent
/// directory and lockfile if needed), runs `f`, and releases the lock on drop.
///
/// Always lock a dedicated sibling lockfile (not the target file itself) when
/// replacing the target via [`write_atomic`], because `rename` swaps the target
/// inode and would allow another process to lock the new inode concurrently.
pub fn with_lock<T>(
    lock_path: &Path,
    f: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    if let Some(parent) = lock_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    }
    let lock_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .open(lock_path)
        .map_err(|err| format!("failed to open lock {}: {err}", lock_path.display()))?;
    loop {
        match flock(&lock_file, FlockOperation::LockExclusive) {
            Ok(()) => break,
            Err(rustix::io::Errno::INTR) => continue,
            Err(err) => {
                return Err(format!("failed to lock {}: {err}", lock_path.display()));
            }
        }
    }
    let result = f();
    drop(lock_file);
    result
}

/// Atomically replaces `file` with `content` via a unique sibling temp file
/// (`create_new`, PID + sequence counter) + `rename`. Cleans up the temp file
/// on error and never falls back to an in-place truncating write.
pub fn write_atomic(file: &Path, content: &[u8]) -> Result<(), String> {
    replace(file, content, true)
}

/// [`write_atomic`] without waiting for the disk, for what a power cut may
/// take: readers still see the old content or the new one, never half.
pub fn write_atomic_unsynced(file: &Path, content: &[u8]) -> Result<(), String> {
    replace(file, content, false)
}

fn replace(file: &Path, content: &[u8], sync: bool) -> Result<(), String> {
    let parent = file
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .ok_or_else(|| format!("invalid target path {}", file.display()))?;
    std::fs::create_dir_all(parent)
        .map_err(|err| format!("failed to create {}: {err}", parent.display()))?;
    let stem = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("state");
    let pid = std::process::id();

    let (tmp_path, mut tmp_file) = loop {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".{stem}.tmp.{pid}.{seq}"));
        match OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(f) => break (candidate, f),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(format!("failed to create temp file {}: {err}", candidate.display()));
            }
        }
    };

    let write_res = tmp_file.write_all(content).and_then(|()| if sync { tmp_file.sync_data() } else { Ok(()) });
    drop(tmp_file);
    if let Err(err) = write_res {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to write {}: {err}", tmp_path.display()));
    }
    if let Err(err) = std::fs::rename(&tmp_path, file) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("failed to replace {}: {err}", file.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn write_atomic_leaves_no_temp_files_and_overwrites_cleanly() {
        let dir = std::env::temp_dir().join(format!("lume-files-persist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("state");
        write_atomic(&file, b"first\n").unwrap();
        write_atomic(&file, b"second\n").unwrap();
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "second\n");
        let temps: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp."))
            .collect();
        assert!(temps.is_empty(), "leftover temp files: {temps:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn with_lock_serializes_read_modify_write_across_threads() {
        let dir = std::env::temp_dir().join(format!("lume-files-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join("lines");
        let lock = sibling_lock(&file).unwrap();

        let mut handles = Vec::new();
        for worker in 0..4usize {
            let file = file.clone();
            let lock = lock.clone();
            handles.push(std::thread::spawn(move || {
                for i in 0..15usize {
                    with_lock(&lock, || {
                        let mut text = std::fs::read_to_string(&file).unwrap_or_default();
                        text.push_str(&format!("w{worker}-{i}\n"));
                        write_atomic(&file, text.as_bytes())
                    })
                    .unwrap();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let lines: Vec<String> = std::fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(str::to_owned)
            .collect();
        assert_eq!(lines.len(), 60, "lost concurrent updates under lock");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
