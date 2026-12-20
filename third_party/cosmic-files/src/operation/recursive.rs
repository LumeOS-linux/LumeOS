// Copyright 2023 System76 <info@system76.com>
// SPDX-License-Identifier: GPL-3.0-only

use super::{Controller, ControllerPhase, OperationSelection, ReplaceResult, copy_unique_path, fs_safe};
use crate::operation::{OperationError, SYNC_BATCH, sync_to_disk_with_controller};
use anyhow::Context as AnyhowContext;
use compio::BufResult;
use compio::buf::{IntoInner, IoBuf};
use compio::driver::ToSharedFd;
use compio::driver::op::AsyncifyFd;
use compio::io::{AsyncReadAt, AsyncWriteAtExt};
use cosmic::iced::futures;
use futures::{FutureExt, StreamExt};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::future::Future;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;
use walkdir::WalkDir;

static STAGING_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Default per-chunk data flush interval (16 MiB) for large streaming copies.
/// Bounds dirty page buildup on slow removable drives so progress reflects
/// real disk writes, cancellation reacts within ~1.6 s at 10 MB/s (~3.2 s at
/// 5 MB/s, safely under the 6 s normal stall threshold), and `CloseStallTracker`
/// receives frequent liveness without hurting fast NVMe.
pub const CHUNK_SYNC_BYTES: u64 = 16 * 1024 * 1024;

/// Minimum file size eligible for Linux `FICLONE` reflink.
///
/// Measured on btrfs (kernel 7.3.9, test VM, 3 alternated repetitions per
/// point, source at rest and freshly written): cloning was faster than the
/// streaming copy at every size from 200 B to 4 MiB (-10% at 1-2 KB, -27% at
/// 4 KiB, -41% at 128 KiB, -84% at 4 MiB), and 5,000 x 1 KB went from 10.3 s
/// to 8.7 s. Any cutoff above 1 byte only made copies slower there, so every
/// non-empty file is tried.
///
/// This gain is specific to kernel 7.x, which LumeOS ships. On kernel 6.8
/// (Ubuntu build VM, real disk) the review measured the opposite for small
/// files: `FICLONE` plus the per-file `fsync` cost +14% to +48% up to 16 KiB
/// and up to +13% at 128 KiB. Raise this knob (`reflink_min_bytes_for_test`
/// in tests) if the target kernel changes.
pub const REFLINK_MIN_BYTES: u64 = 1;

#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReflinkErrorClass {
    /// Filesystem/device pair does not support reflink (cache in `no_reflink_devs`).
    UnsupportedFs,
    /// Transient or per-file error: fall back to streaming copy without caching.
    Fallback,
    /// Fatal storage/memory error (`EIO`, `ENOMEM`, `ENOSPC`, `EDQUOT`): abort op.
    Fatal,
}

/// Classifies a Linux `ioctl(FICLONE)` errno:
/// - `EOPNOTSUPP`/`EXDEV`/`ENOTTY`/`ENOSYS`: filesystem pair unsupported (cache + fallback);
/// - `EIO`/`ENOMEM`/`ENOSPC`/`EDQUOT`: hard I/O/space/memory error (abort);
/// - everything else (`EINTR`, `EAGAIN`, `EBUSY`, `EROFS`, `ETIMEDOUT`, `ESTALE`,
///   `EINVAL`, `EPERM`, `EACCES`, `ETXTBSY`, `EBADF`, `EISDIR`, etc.): fall back
///   to regular streaming copy without blacklisting the device pair.
#[cfg(target_os = "linux")]
pub const fn classify_reflink_errno(errno: Option<i32>) -> ReflinkErrorClass {
    match errno {
        Some(libc::EOPNOTSUPP | libc::EXDEV | libc::ENOTTY | libc::ENOSYS) => {
            ReflinkErrorClass::UnsupportedFs
        }
        Some(libc::EIO | libc::ENOMEM | libc::ENOSPC | libc::EDQUOT) => ReflinkErrorClass::Fatal,
        _ => ReflinkErrorClass::Fallback,
    }
}

#[cfg(target_os = "linux")]
enum ReflinkOutcome {
    Cloned,
    /// Filesystem/device pair does not support reflink (cache in `no_reflink_devs`).
    UnsupportedFs,
    /// Only this file/attempt could not be reflinked (fall back to streaming copy).
    UnsupportedFile,
    Err(std::io::Error),
}

#[cfg(target_os = "linux")]
async fn try_reflink(
    from_file: &compio::fs::File,
    to_file: &compio::fs::File,
    test_delay: Option<std::time::Duration>,
) -> ReflinkOutcome {
    use std::os::fd::{AsRawFd, BorrowedFd};

    // Clone the source fd (`F_DUPFD_CLOEXEC`) into a `Send + 'static` `OwnedFd`
    // so the blocking `FICLONE` ioctl keeps the source alive safely across threads.
    let from_owned = match unsafe { BorrowedFd::borrow_raw(from_file.as_raw_fd()) }
        .try_clone_to_owned()
    {
        Ok(fd) => fd,
        Err(_) => return ReflinkOutcome::UnsupportedFile,
    };
    let op = AsyncifyFd::new(to_file.to_shared_fd(), move |dst: &std::fs::File| {
        if let Some(delay) = test_delay {
            std::thread::sleep(delay);
        }
        let src_fd = from_owned.as_raw_fd();
        let dst_fd = dst.as_raw_fd();
        let rc = unsafe { libc::ioctl(dst_fd, libc::FICLONE, src_fd as libc::c_int) };
        if rc == 0 {
            BufResult(Ok(0), ())
        } else {
            BufResult(Err(std::io::Error::last_os_error()), ())
        }
    });
    match compio::runtime::submit(op).await.0 {
        Ok(_) => ReflinkOutcome::Cloned,
        Err(err) => match classify_reflink_errno(err.raw_os_error()) {
            ReflinkErrorClass::UnsupportedFs => ReflinkOutcome::UnsupportedFs,
            ReflinkErrorClass::Fallback => ReflinkOutcome::UnsupportedFile,
            ReflinkErrorClass::Fatal => ReflinkOutcome::Err(err),
        },
    }
}

#[cfg(target_os = "linux")]
enum ChunkFlushOutcome {
    Synced,
    Unsupported,
    Err(std::io::Error),
}

#[cfg(target_os = "linux")]
async fn sync_file_range_async(
    file: &compio::fs::File,
    offset: u64,
    nbytes: u64,
    flags: libc::c_uint,
) -> ChunkFlushOutcome {
    use std::os::fd::AsRawFd;

    let op = AsyncifyFd::new(file.to_shared_fd(), move |f: &std::fs::File| {
        let rc = unsafe { libc::sync_file_range(f.as_raw_fd(), offset as _, nbytes as _, flags) };
        if rc == 0 {
            BufResult(Ok(0), ())
        } else {
            BufResult(Err(std::io::Error::last_os_error()), ())
        }
    });
    match compio::runtime::submit(op).await.0 {
        Ok(_) => ChunkFlushOutcome::Synced,
        Err(err) => match err.raw_os_error() {
            Some(libc::ENOSYS | libc::EINVAL | libc::EOPNOTSUPP | libc::ESPIPE) => {
                ChunkFlushOutcome::Unsupported
            }
            _ => ChunkFlushOutcome::Err(err),
        },
    }
}

/// Starts asynchronous kernel writeback for `range` when Linux
/// `sync_file_range` is available. Returns `Ok(true)` if writeback was kicked
/// asynchronously, or `Ok(false)` if the caller should fall back to
/// `sync_data()`.
async fn kick_chunk_writeback(
    to_file: &compio::fs::File,
    range: (u64, u64),
    use_sync_file_range: &mut bool,
) -> std::io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        if *use_sync_file_range {
            match sync_file_range_async(to_file, range.0, range.1, libc::SYNC_FILE_RANGE_WRITE)
                .await
            {
                ChunkFlushOutcome::Synced => return Ok(true),
                ChunkFlushOutcome::Unsupported => {
                    *use_sync_file_range = false;
                    return Ok(false);
                }
                ChunkFlushOutcome::Err(err) => return Err(err),
            }
        }
    }
    #[cfg(not(target_os = "linux"))]
    let _ = (to_file, range, use_sync_file_range);
    Ok(false)
}

/// Waits for `range` to reach the backing block device (falling back to
/// `sync_data()` if `sync_file_range` is unsupported), temporarily marking
/// `ControllerPhase::Syncing` so very slow drives use the 60 s slow-phase
/// stall ceiling while keeping the normal progress text, and bumps
/// `Controller::activity()` when done.
async fn wait_chunk_sync(
    to_file: &compio::fs::File,
    range: (u64, u64),
    use_sync_file_range: &mut bool,
    controller: &Controller,
) -> std::io::Result<()> {
    let prev_phase = controller.phase();
    controller.set_phase(ControllerPhase::Syncing);
    let res = {
        #[cfg(target_os = "linux")]
        {
            if *use_sync_file_range {
                let flags = libc::SYNC_FILE_RANGE_WAIT_BEFORE
                    | libc::SYNC_FILE_RANGE_WRITE
                    | libc::SYNC_FILE_RANGE_WAIT_AFTER;
                match sync_file_range_async(to_file, range.0, range.1, flags).await {
                    ChunkFlushOutcome::Synced => Ok(()),
                    ChunkFlushOutcome::Unsupported => {
                        *use_sync_file_range = false;
                        to_file.sync_data().await
                    }
                    ChunkFlushOutcome::Err(err) => Err(err),
                }
            } else {
                to_file.sync_data().await
            }
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (range, use_sync_file_range);
            to_file.sync_data().await
        }
    };
    if controller.phase() == ControllerPhase::Syncing {
        controller.set_phase(prev_phase);
    }
    controller.bump_activity();
    res
}

/// Closes both descriptors and removes the operation-private staging file
/// `.cosmic-tmp-*` when a copy is cancelled mid-transfer. If the staging file
/// cannot be removed (for example because the destination directory became
/// read-only), returns a typed `OperationError::incomplete` warning naming the
/// leftover path instead of silently reporting clean cancellation.
async fn cleanup_staged_on_cancel(
    from_file: compio::fs::File,
    to_file: compio::fs::File,
    write_path: &Path,
    state: super::ControllerState,
    controller: &Controller,
) -> Box<dyn Error> {
    _ = futures::future::join(from_file.close(), to_file.close()).await;
    if let Err(rm_err) = compio::fs::remove_file(write_path).await
        && rm_err.kind() != std::io::ErrorKind::NotFound
    {
        // Build the typed error WITHOUT `OperationError::incomplete`, which
        // flips the controller to `Failed`: the caller must still see
        // `is_cancelled()` so it takes the cancel rollback path (which keeps
        // this warning typed) instead of `rollback_on_err` (which would wrap
        // it as a plain string and lose `Incomplete`).
        return OperationError {
            kind: super::OperationErrorType::Incomplete(format!(
                "Operation cancelled, but temporary file could not be removed: {} ({rm_err})",
                write_path.display()
            )),
        }
        .into();
    }
    OperationError::from_state(state, controller).into()
}

/// A moved source file left in place on purpose because its filesystem
/// (`vfat`/`exfat`) cannot prove it was not edited during the move.
#[derive(Debug)]
struct SourceKeptUnverifiable(PathBuf);

impl std::fmt::Display for SourceKeptUnverifiable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "source file {} kept: FAT/exFAT cannot prove it unchanged", self.0.display())
    }
}

impl Error for SourceKeptUnverifiable {}

fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn truncate_name_bytes(name: &OsStr, max_bytes: usize) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        let bytes = name.as_bytes();
        if bytes.len() <= max_bytes {
            return name.to_os_string();
        }
        if let Ok(s) = std::str::from_utf8(bytes) {
            return OsString::from(truncate_utf8_bytes(s, max_bytes));
        }
        OsString::from_vec(bytes[..max_bytes].to_vec())
    }
    #[cfg(not(unix))]
    {
        let raw = name.to_string_lossy();
        OsString::from(truncate_utf8_bytes(&raw, max_bytes))
    }
}

pub(crate) fn unique_staging_path(dest: &Path) -> PathBuf {
    let dir = dest.parent().unwrap_or(Path::new("."));
    let pid = std::process::id();
    let seq = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    let suffix = format!(".cosmic-tmp-{pid}-{seq}");
    // Stay safely below Linux NAME_MAX (255 bytes) even for long or non-UTF-8 filenames.
    let max_prefix = 240usize.saturating_sub(suffix.len() + 1);
    let prefix = dest
        .file_name()
        .map(|n| truncate_name_bytes(n, max_prefix))
        .unwrap_or_default();
    let mut out = OsString::from(".");
    if prefix.is_empty() {
        out.push("file");
    } else {
        out.push(prefix);
    }
    out.push(&suffix);
    dir.join(out)
}

fn truncate_bytes_raw(bytes: &[u8], max_bytes: usize) -> OsString {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        if bytes.len() <= max_bytes {
            return OsString::from_vec(bytes.to_vec());
        }
        if let Ok(s) = std::str::from_utf8(bytes) {
            return OsString::from(truncate_utf8_bytes(s, max_bytes));
        }
        OsString::from_vec(bytes[..max_bytes].to_vec())
    }
    #[cfg(not(unix))]
    {
        let raw = String::from_utf8_lossy(bytes);
        OsString::from(truncate_utf8_bytes(&raw, max_bytes))
    }
}

fn split_name_extension_bytes(bytes: &[u8]) -> (&[u8], &[u8]) {
    if let Some(dot) = bytes.iter().rposition(|&b| b == b'.')
        && dot > 0
        && fs_safe::is_valid_backup_ext_body(&bytes[dot + 1..])
    {
        return (&bytes[..dot], &bytes[dot..]);
    }
    (bytes, &[])
}

/// Adjacent visible backup path for an existing destination entry being
/// replaced: keeps the original filename up front and preserves any short file
/// extension at the end (`IMG_0228.cosmic-bak-<pid>-<seq>.jpg`, preserving
/// non-UTF-8 bytes verbatim) so if the process is killed mid-operation the
/// replaced file remains recognizable and directly openable in the same folder.
pub fn unique_backup_path(dest: &Path) -> PathBuf {
    let dir = dest.parent().unwrap_or(Path::new("."));
    let pid = std::process::id();
    let seq = STAGING_COUNTER.fetch_add(1, Ordering::Relaxed);
    let suffix = format!(".cosmic-bak-{pid}-{seq}");
    let mut out = OsString::new();
    match dest.file_name() {
        Some(name) if !name.is_empty() => {
            #[cfg(unix)]
            let raw_bytes = {
                use std::os::unix::ffi::OsStrExt;
                name.as_bytes()
            };
            #[cfg(not(unix))]
            let owned = name.to_string_lossy();
            #[cfg(not(unix))]
            let raw_bytes = owned.as_bytes();

            let (stem_bytes, ext_bytes) = split_name_extension_bytes(raw_bytes);
            let max_stem = 240usize.saturating_sub(suffix.len() + ext_bytes.len());
            let stem = truncate_bytes_raw(stem_bytes, max_stem);
            if stem.is_empty() {
                out.push("file");
            } else {
                out.push(stem);
            }
            out.push(&suffix);
            if !ext_bytes.is_empty() {
                out.push(truncate_bytes_raw(ext_bytes, ext_bytes.len()));
            }
        }
        _ => {
            out.push("file");
            out.push(&suffix);
        }
    }
    dir.join(out)
}

#[cfg(unix)]
fn file_entry_id(file: &compio::fs::File) -> Option<(fs_safe::EntryId, u64)> {
    use std::os::fd::AsRawFd;
    fs_safe::entry_id_from_fd(file.as_raw_fd())
}

#[cfg(not(unix))]
fn file_entry_id(_file: &compio::fs::File) -> Option<(fs_safe::EntryId, u64)> {
    None
}

fn record_preserved_ancestors(
    entry: &Path,
    stop_root: &Path,
    preserved: &mut HashSet<PathBuf>,
) {
    for anc in entry.ancestors().skip(1) {
        preserved.insert(anc.to_path_buf());
        if anc == stop_root {
            break;
        }
    }
}

enum RollbackEntry {
    /// A newly created destination entry (same-device move hard link, copy, or symlink).
    CreatedNew {
        to: PathBuf,
        new_id: Option<fs_safe::EntryId>,
        move_source: Option<PathBuf>,
    },
    /// A destination entry replaced after saving the old entry into `backup`.
    Replaced {
        to: PathBuf,
        backup: PathBuf,
        new_id: Option<fs_safe::EntryId>,
        backup_id: Option<fs_safe::EntryId>,
        /// `ctime` observed on `to` right BEFORE moving it into `backup`.
        pre_backup_ctime: Option<(i64, i64)>,
        move_source: Option<PathBuf>,
    },
    /// An entry moved directly by rename (quick-rename or no-hardlink fallback).
    MovedDirect {
        from: PathBuf,
        to: PathBuf,
        backup: Option<(PathBuf, Option<fs_safe::EntryId>, Option<(i64, i64)>)>,
        new_id: Option<fs_safe::EntryId>,
    },
    /// A newly created destination directory, recorded in exact chronological
    /// order so rollback removes nested empty folders BEFORE moving back any
    /// quick-moved parent folder.
    CreatedDir { path: PathBuf },
}

impl RollbackEntry {
    fn set_new_id(&mut self, id: Option<fs_safe::EntryId>) {
        match self {
            Self::CreatedNew { new_id, .. }
            | Self::Replaced { new_id, .. }
            | Self::MovedDirect { new_id, .. } => *new_id = id,
            Self::CreatedDir { .. } => {}
        }
    }
}

struct ReplaceBackup {
    path: PathBuf,
    id: Option<fs_safe::EntryId>,
}

/// Atomically publishes `staged` at `to`. When `replace_existing` is true, any
/// pre-existing entry at `to` is first moved to an adjacent recognizable backup
/// path (`<stem>.cosmic-bak-<pid>-<seq>[.<ext>]`) via `rename_noreplace` and
/// only deleted once the entire operation passes the point of no return.
///
/// Captures `staged`'s entry id BEFORE renaming into `to` so a concurrent
/// writer replacing `to` right after the rename can never have its file
/// misidentified as ours during rollback. Callers without an open fd pass
/// `pre_id = None` (clearing `ctime`, since `rename` updates `ctime`).
fn publish_staged_with_backup(
    staged: &Path,
    to: &Path,
    replace_existing: bool,
    move_source: Option<PathBuf>,
    pre_id: Option<fs_safe::EntryId>,
) -> std::io::Result<(RollbackEntry, Option<ReplaceBackup>)> {
    let new_id = pre_id.or_else(|| fs_safe::entry_id(staged).map(|id| id.without_ctime()));
    if !replace_existing {
        fs_safe::rename_noreplace(staged, to)?;
        return Ok((
            RollbackEntry::CreatedNew {
                to: to.to_path_buf(),
                new_id,
                move_source,
            },
            None,
        ));
    }

    let pre_backup_ctime = fs_safe::entry_id(to).and_then(|id| id.ctime);
    let backup = unique_backup_path(to);
    let backup_info = match fs_safe::rename_noreplace(to, &backup) {
        Ok(()) => Some((
            backup.clone(),
            fs_safe::entry_id(&backup).map(|id| id.without_ctime()),
            pre_backup_ctime,
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };

    if let Err(err) = fs_safe::rename_noreplace(staged, to) {
        if let Some((ref bak, bak_id, _)) = backup_info {
            let _ = match bak_id {
                Some(id) => fs_safe::rename_noreplace_backup_if_matches(bak, to, id, false).map(|_| ()),
                None => fs_safe::rename_noreplace(bak, to),
            };
        }
        return Err(err);
    }

    match backup_info {
        Some((bak, backup_id, pre_backup_ctime)) => Ok((
            RollbackEntry::Replaced {
                to: to.to_path_buf(),
                backup: bak.clone(),
                new_id,
                backup_id,
                pre_backup_ctime,
                move_source,
            },
            Some(ReplaceBackup {
                path: bak,
                id: backup_id,
            }),
        )),
        None => Ok((
            RollbackEntry::CreatedNew {
                to: to.to_path_buf(),
                new_id,
                move_source,
            },
            None,
        )),
    }
}

/// Moves `from` directly to `to` (for filesystems without hard links), saving
/// any replaced destination into an adjacent visible backup first.
///
/// Captures `from`'s entry id BEFORE renaming into `to` to avoid adopting a
/// concurrent writer's file if `to` is swapped immediately after the rename.
fn rename_direct_with_backup(
    from: &Path,
    to: &Path,
    replace_existing: bool,
) -> std::io::Result<(RollbackEntry, Option<ReplaceBackup>)> {
    let new_id = fs_safe::entry_id(from).map(|id| id.without_ctime());
    if !replace_existing {
        fs_safe::rename_noreplace(from, to)?;
        return Ok((
            RollbackEntry::MovedDirect {
                from: from.to_path_buf(),
                to: to.to_path_buf(),
                backup: None,
                new_id,
            },
            None,
        ));
    }

    let pre_backup_ctime = fs_safe::entry_id(to).and_then(|id| id.ctime);
    let backup = unique_backup_path(to);
    let backup_info = match fs_safe::rename_noreplace(to, &backup) {
        Ok(()) => Some((
            backup.clone(),
            fs_safe::entry_id(&backup).map(|id| id.without_ctime()),
            pre_backup_ctime,
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err),
    };

    if let Err(err) = fs_safe::rename_noreplace(from, to) {
        if let Some((ref bak, bak_id, _)) = backup_info {
            let _ = match bak_id {
                Some(id) => fs_safe::rename_noreplace_backup_if_matches(bak, to, id, false).map(|_| ()),
                None => fs_safe::rename_noreplace(bak, to),
            };
        }
        return Err(err);
    }

    let backup_record = backup_info.as_ref().map(|(bak, bid, _)| ReplaceBackup {
        path: bak.clone(),
        id: *bid,
    });
    Ok((
        RollbackEntry::MovedDirect {
            from: from.to_path_buf(),
            to: to.to_path_buf(),
            backup: backup_info,
            new_id,
        },
        backup_record,
    ))
}

fn restore_backup_to_dest(
    backup: &Path,
    to: &Path,
    backup_id: Option<fs_safe::EntryId>,
    assume_unstable_inodes: bool,
) -> bool {
    match backup_id {
        Some(bid) => fs_safe::rename_noreplace_backup_if_matches(
            backup,
            to,
            bid,
            assume_unstable_inodes,
        )
        .unwrap_or(false),
        None => fs_safe::rename_noreplace(backup, to).is_ok(),
    }
}

/// Tracks exact `ctime` transitions for an inode we ourselves moved into a
/// `.cosmic-bak-*` backup during an intra-batch Replace and just renamed back
/// via `restore_backup_to_dest`. Instead of dropping `ctime` checking on the
/// earlier entry, we verify both that `ctime` had not changed BEFORE the
/// backup rename and that it still matches the `ctime` observed immediately
/// AFTER the restore rename.
#[derive(Clone, Copy)]
struct RestoredInode {
    pre_backup_ctime: Option<(i64, i64)>,
    post_restore_ctime: Option<(i64, i64)>,
}

/// Records `ctime` transitions for an inode restored from a `.cosmic-bak-*`
/// backup during rollback. When `nlink > 1`, another hard link to the same
/// inode may be renamed or unlinked later during the same rollback (updating
/// the shared inode's `ctime`), so `ctime` tracking is cleared while strict
/// `(dev, ino, file_type, size, mtime)` verification stays enforced.
fn record_restored_inode(
    restored_inodes: &mut HashMap<(u64, u64), RestoredInode>,
    to: &Path,
    backup_id: Option<fs_safe::EntryId>,
    pre_backup_ctime: Option<(i64, i64)>,
) {
    let cur = fs_safe::entry_id_and_nlink(to);
    let info = match cur {
        Some((_, nlink)) if nlink > 1 => RestoredInode {
            pre_backup_ctime: None,
            post_restore_ctime: None,
        },
        Some((c, _)) => RestoredInode {
            pre_backup_ctime,
            post_restore_ctime: c.ctime,
        },
        None => RestoredInode {
            pre_backup_ctime,
            post_restore_ctime: None,
        },
    };
    if let Some(bid) = backup_id {
        restored_inodes.insert((bid.dev, bid.ino), info);
    }
    if let Some((c, _)) = cur {
        restored_inodes.insert((c.dev, c.ino), info);
    }
}

/// Adjusts `new_id` when `(dev, ino)` was just restored from an intra-batch
/// backup. Returns `None` if an edit was already detected before the backup
/// rename (`id.ctime != pre_backup_ctime`), refusing to delete/move the file.
fn expected_id_after_restore(
    new_id: Option<fs_safe::EntryId>,
    restored_inodes: &HashMap<(u64, u64), RestoredInode>,
) -> Option<Option<fs_safe::EntryId>> {
    let Some(id) = new_id else {
        return Some(None);
    };
    let Some(restored) = restored_inodes.get(&(id.dev, id.ino)) else {
        return Some(Some(id));
    };
    if let (Some(orig), Some(pre_bak)) = (id.ctime, restored.pre_backup_ctime)
        && orig != pre_bak
    {
        return None;
    }
    Some(Some(id.with_ctime(restored.post_restore_ctime)))
}

/// Rolls back all changes recorded before the point of no return in reverse
/// order and returns descriptions (with paths) of every item that could not be
/// cleanly restored so callers report an explicit error instead of silent `Ok`.
fn rollback_journal(
    entries: &mut Vec<RollbackEntry>,
    assume_unstable_inodes: bool,
    controller: &Controller,
) -> Vec<String> {
    if !entries.is_empty() {
        controller.set_phase(ControllerPhase::RollingBack);
    }
    let mut failures = Vec::new();
    let mut restored_inodes: HashMap<(u64, u64), RestoredInode> = HashMap::new();
    for entry in entries.drain(..).rev() {
        controller.bump_activity();
        match entry {
            RollbackEntry::CreatedNew {
                to,
                new_id,
                move_source,
            } => {
                if !fs_safe::path_exists_no_follow(&to) {
                    continue;
                }
                let removed = match expected_id_after_restore(new_id, &restored_inodes) {
                    None => false,
                    Some(expected) => {
                        if let Some(ref src) = move_source {
                            fs_safe::unlink_duplicate_hard_link(src, &to, expected)
                        } else if let Some(id) = expected {
                            // Strict identity + content metadata match on user-visible
                            // destination name: on doubt, do not delete and report.
                            fs_safe::unlink_if_entry_id(&to, id)
                        } else {
                            false
                        }
                    }
                };
                if !removed {
                    failures.push(format!("{} (could not remove new file)", to.display()));
                }
            }
            RollbackEntry::Replaced {
                to,
                backup,
                new_id,
                backup_id,
                pre_backup_ctime,
                move_source,
            } => {
                let to_cleared = if !fs_safe::path_exists_no_follow(&to) {
                    true
                } else {
                    match expected_id_after_restore(new_id, &restored_inodes) {
                        None => false,
                        Some(expected) => {
                            if let Some(ref src) = move_source {
                                fs_safe::unlink_duplicate_hard_link(src, &to, expected)
                            } else if let Some(id) = expected {
                                // Strict identity + content metadata match on user-visible
                                // destination name: on doubt, keep it and report the backup.
                                fs_safe::unlink_if_entry_id(&to, id)
                            } else {
                                false
                            }
                        }
                    }
                };
                if to_cleared {
                    if restore_backup_to_dest(&backup, &to, backup_id, assume_unstable_inodes) {
                        record_restored_inode(
                            &mut restored_inodes,
                            &to,
                            backup_id,
                            pre_backup_ctime,
                        );
                    } else {
                        failures.push(format!(
                            "{} (previous file saved at {})",
                            to.display(),
                            backup.display()
                        ));
                    }
                } else {
                    failures.push(format!(
                        "{} (previous file saved at {})",
                        to.display(),
                        backup.display()
                    ));
                }
            }
            RollbackEntry::MovedDirect {
                from,
                to,
                backup,
                new_id,
            } => {
                // Strict identity + content metadata match on user-visible destination name.
                let moved_back = match expected_id_after_restore(new_id, &restored_inodes) {
                    None => false,
                    Some(Some(id)) => {
                        fs_safe::rename_noreplace_if_entry_id(&to, &from, id).unwrap_or(false)
                    }
                    Some(None) => fs_safe::rename_noreplace(&to, &from).is_ok(),
                };
                if moved_back || !fs_safe::path_exists_no_follow(&to) {
                    if !moved_back {
                        failures.push(format!(
                            "{} (could not return to {})",
                            to.display(),
                            from.display()
                        ));
                    }
                    if let Some((bak, bak_id, pre_backup_ctime)) = backup {
                        if restore_backup_to_dest(&bak, &to, bak_id, assume_unstable_inodes) {
                            record_restored_inode(
                                &mut restored_inodes,
                                &to,
                                bak_id,
                                pre_backup_ctime,
                            );
                        } else {
                            failures.push(format!(
                                "{} (previous file saved at {})",
                                to.display(),
                                bak.display()
                            ));
                        }
                    }
                } else if let Some((bak, _, _)) = backup {
                    failures.push(format!(
                        "{} (could not return to {}; previous file saved at {})",
                        to.display(),
                        from.display(),
                        bak.display()
                    ));
                } else {
                    failures.push(format!(
                        "{} (could not return to {})",
                        to.display(),
                        from.display()
                    ));
                }
            }
            RollbackEntry::CreatedDir { path } => match fs::remove_dir(&path) {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => {
                    failures.push(format!(
                        "{} (could not remove created folder)",
                        path.display()
                    ));
                }
            },
        }
    }
    failures
}

pub(super) fn format_rollback_failures(prefix: &str, failures: &[String]) -> String {
    const MAX_SHOWN: usize = 5;
    let shown = failures
        .iter()
        .take(MAX_SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join("; ");
    if failures.len() > MAX_SHOWN {
        format!(
            "{prefix} ({} items): {shown} (+{} more)",
            failures.len(),
            failures.len() - MAX_SHOWN
        )
    } else {
        format!("{prefix}: {shown}")
    }
}

/// Removes saved Replace backups once the operation has committed past the
/// point of no return (verified by entry id, with metadata fallback on
/// vfat/exfat for this process's `.cosmic-bak-<pid>-<seq>` names).
fn delete_replace_backups(
    backups: &mut Vec<ReplaceBackup>,
    assume_unstable_inodes: bool,
    controller: &Controller,
) {
    for ReplaceBackup { path, id } in backups.drain(..) {
        match id {
            Some(entry_id) => {
                let _ = fs_safe::unlink_backup_if_matches(&path, entry_id, assume_unstable_inodes);
            }
            None => {
                let _ = fs::remove_file(&path);
            }
        }
        controller.bump_activity();
    }
}

struct ReplaceTarget {
    path: PathBuf,
    replace_existing: bool,
}

#[cfg(feature = "gvfs")]
use gio::prelude::FileExtManual;

#[derive(thiserror::Error, Debug)]
pub enum GioCopyError {
    #[error("controller state")]
    Controller(OperationError),
    #[cfg(feature = "gvfs")]
    #[error("gio copy failed")]
    GLib(#[from] glib::Error),
}

#[cfg(feature = "gvfs")]
fn is_gvfs_fuse_path(path: &std::path::Path) -> bool {
    dirs::runtime_dir().is_some_and(|dir| path.starts_with(dir.join("gvfs")))
}

pub enum Method {
    Copy,
    Move { cross_device_copy: bool },
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OpFlow {
    Continue,
    Skip,
    Cancelled,
}

struct OpResult {
    flow: OpFlow,
    sync_file: Option<compio::fs::File>,
    rollback: Option<RollbackEntry>,
    backup: Option<ReplaceBackup>,
    created_dir: bool,
}

impl OpResult {
    const fn continue_with(file: Option<compio::fs::File>) -> Self {
        Self {
            flow: OpFlow::Continue,
            sync_file: file,
            rollback: None,
            backup: None,
            created_dir: false,
        }
    }

    const fn continue_journaled(
        file: Option<compio::fs::File>,
        rollback: RollbackEntry,
        backup: Option<ReplaceBackup>,
    ) -> Self {
        Self {
            flow: OpFlow::Continue,
            sync_file: file,
            rollback: Some(rollback),
            backup,
            created_dir: false,
        }
    }

    const fn continue_dir(created: bool) -> Self {
        Self {
            flow: OpFlow::Continue,
            sync_file: None,
            rollback: None,
            backup: None,
            created_dir: created,
        }
    }

    const fn skip() -> Self {
        Self {
            flow: OpFlow::Skip,
            sync_file: None,
            rollback: None,
            backup: None,
            created_dir: false,
        }
    }

    const fn cancelled() -> Self {
        Self {
            flow: OpFlow::Cancelled,
            sync_file: None,
            rollback: None,
            backup: None,
            created_dir: false,
        }
    }
}

pub struct Context {
    buf: Vec<u8>,
    controller: Controller,
    on_progress: Box<dyn OnProgress>,
    on_replace: Pin<Box<dyn OnReplace>>,
    pub(crate) op_sel: OperationSelection,
    /// Cached "Apply to all" response for pre-existing destination conflicts.
    replace_result_opt: Option<ReplaceResult>,
    /// Separate cached "Apply to all" response for conflicts against targets
    /// created by this very same operation (intra-batch duplicates / twin dirs).
    intra_batch_replace_opt: Option<ReplaceResult>,
    remaining_conflicts: usize,
    created_dests: HashSet<PathBuf>,
    /// Pre-seeded rollback entries (e.g. quick renames completed in `copy_or_move`
    /// before falling back to recursive operations).
    initial_rollback: Vec<RollbackEntry>,
    /// Test-only flush batch failure injection (0-based batch index).
    flush_batch_count: Cell<usize>,
    fail_flush_on_batch: Option<usize>,
    /// Test-only cancellation triggered during a given 0-based `flush` call.
    cancel_on_flush_batch: Option<usize>,
    /// Test-only override to exercise vfat/exfat unstable-inode fallback on tmpfs/ext4.
    assume_unstable_inodes: bool,
    /// Per-chunk data sync cadence during large-file copies (`0` disables chunked sync).
    chunk_sync_bytes: u64,
    /// When `true` (test-only), bypasses the fast-disk probe so chunked sync
    /// always runs even on fast local tmpfs/NVMe test filesystems.
    force_chunk_sync: bool,
    /// Cached chunk-sync policy per destination `st_dev` (`AlwaysChunk`, `Fast`, or `Probe`).
    chunk_sync_devs: HashMap<u64, fs_safe::DevSyncPolicy>,
    /// `(from_dev, to_dev)` pairs already known not to support Linux `FICLONE`.
    #[cfg(target_os = "linux")]
    no_reflink_devs: HashSet<(u64, u64)>,
    /// Minimum file size eligible for `FICLONE` reflink (`REFLINK_MIN_BYTES` by default).
    #[cfg(target_os = "linux")]
    reflink_min_bytes: u64,
    /// Test-only artificial delay injected inside `try_reflink` to simulate
    /// a slow `FICLONE` flush on a newly written large file.
    #[cfg(target_os = "linux")]
    reflink_delay: Option<std::time::Duration>,
}

pub trait OnProgress: Fn(&Op, &Progress) + 'static {}
impl<F> OnProgress for F where F: Fn(&Op, &Progress) + 'static {}

pub trait OnReplace:
    for<'a> Fn(&'a Op, usize) -> Pin<Box<dyn Future<Output = ReplaceResult> + 'a>> + 'static
{
}
impl<F> OnReplace for F where
    F: for<'a> Fn(&'a Op, usize) -> Pin<Box<dyn Future<Output = ReplaceResult> + 'a>> + 'static
{
}

impl Context {
    pub fn new(controller: Controller) -> Self {
        Self {
            // 128K is the optimal upper size of a buffer.
            buf: vec![0u8; 128 * 1024],
            controller,
            on_progress: Box::new(|_op, _progress| {}),
            on_replace: Box::pin(|_op, _count| Box::pin(async { ReplaceResult::Cancel })),
            op_sel: OperationSelection::default(),
            replace_result_opt: None,
            intra_batch_replace_opt: None,
            remaining_conflicts: 0,
            created_dests: HashSet::new(),
            initial_rollback: Vec::new(),
            flush_batch_count: Cell::new(0),
            fail_flush_on_batch: None,
            cancel_on_flush_batch: None,
            assume_unstable_inodes: false,
            chunk_sync_bytes: CHUNK_SYNC_BYTES,
            force_chunk_sync: false,
            chunk_sync_devs: HashMap::new(),
            #[cfg(target_os = "linux")]
            no_reflink_devs: HashSet::new(),
            #[cfg(target_os = "linux")]
            reflink_min_bytes: REFLINK_MIN_BYTES,
            #[cfg(target_os = "linux")]
            reflink_delay: None,
        }
    }

    /// Test helper: overrides the per-chunk data flush size used during `Op::copy`
    /// and forces chunked writeback regardless of destination disk speed.
    #[doc(hidden)]
    pub fn chunk_sync_bytes_for_test(mut self, bytes: u64) -> Self {
        self.chunk_sync_bytes = bytes;
        self.force_chunk_sync = bytes > 0;
        self
    }

    /// Test helper: injects an I/O error on the given 0-based `flush` call
    /// (e.g. `0` fails on the first 64-file `SYNC_BATCH` flush).
    #[doc(hidden)]
    pub fn fail_flush_on_batch(mut self, batch_index: usize) -> Self {
        self.fail_flush_on_batch = Some(batch_index);
        self
    }

    /// Test helper: cancels `self.controller` inside the given 0-based `flush`
    /// call (simulating a user clicking Cancel during the final `sync`).
    #[doc(hidden)]
    pub fn cancel_on_flush_batch(mut self, batch_index: usize) -> Self {
        self.cancel_on_flush_batch = Some(batch_index);
        self
    }

    /// Test helper: forces the `vfat`/`exfat` unstable-inode backup fallback
    /// regardless of the backing test filesystem's `statfs` magic.
    #[doc(hidden)]
    pub fn assume_unstable_inodes_for_test(mut self, yes: bool) -> Self {
        self.assume_unstable_inodes = yes;
        self
    }

    /// Test helper: overrides the minimum file size threshold for attempting
    /// Linux `FICLONE` reflink (`u64::MAX` disables reflink altogether).
    #[doc(hidden)]
    #[cfg(target_os = "linux")]
    pub fn reflink_min_bytes_for_test(mut self, bytes: u64) -> Self {
        self.reflink_min_bytes = bytes;
        self
    }

    /// Test helper: injects a sleep inside `try_reflink` to simulate a slow
    /// `FICLONE` flushing dirty pages on a slow filesystem.
    #[doc(hidden)]
    #[cfg(target_os = "linux")]
    pub fn reflink_delay_for_test(mut self, delay: std::time::Duration) -> Self {
        self.reflink_delay = Some(delay);
        self
    }

    fn rollback_on_cancel(
        &self,
        rollback_log: &mut Vec<RollbackEntry>,
        state: Option<super::ControllerState>,
    ) -> Result<OpFlow, OperationError> {
        let failures = rollback_journal(rollback_log, self.assume_unstable_inodes, &self.controller);
        if !failures.is_empty() {
            return Err(OperationError::incomplete(
                format_rollback_failures(
                    "Operation cancelled, but some items could not be restored",
                    &failures,
                ),
                &self.controller,
            ));
        }
        match state {
            Some(s) => Err(OperationError::from_state(s, &self.controller)),
            None => Ok(OpFlow::Cancelled),
        }
    }

    fn rollback_on_err(
        &self,
        rollback_log: &mut Vec<RollbackEntry>,
        base_err: String,
    ) -> OperationError {
        let failures = rollback_journal(rollback_log, self.assume_unstable_inodes, &self.controller);
        if !failures.is_empty() {
            OperationError::incomplete(
                format!(
                    "{base_err}; {}",
                    format_rollback_failures("could not fully restore destination", &failures)
                ),
                &self.controller,
            )
        } else {
            OperationError::from_err(base_err, &self.controller)
        }
    }

    /// Marks `path` (file or newly created/moved folder) as written by this
    /// operation so an earlier pre-existing "Apply to all" Replace answer will
    /// prompt again before overwriting anything inside this batch.
    pub fn record_created_dest(&mut self, path: &Path) {
        self.created_dests.insert(fs_safe::normalize_path(path));
    }

    /// Records a quick-renamed top-level entry so cancelling or failing before
    /// the point of no return rolls it back to `from`.
    pub(crate) fn record_quick_move(
        &mut self,
        from: PathBuf,
        to: PathBuf,
        new_id: Option<fs_safe::EntryId>,
    ) {
        self.initial_rollback.push(RollbackEntry::MovedDirect {
            from,
            to,
            backup: None,
            new_id,
        });
    }

    fn is_target_created_by_op(&self, path: &Path) -> bool {
        let norm = fs_safe::normalize_path(path);
        norm.ancestors().any(|anc| self.created_dests.contains(anc))
    }

    pub async fn recursive_copy_or_move(
        &mut self,
        from_to_pairs: impl IntoIterator<Item = (PathBuf, PathBuf)>,
        method: Method,
    ) -> Result<OpFlow, OperationError> {
        let mut ops = Vec::new();
        let mut cleanup_ops = Vec::new();
        let mut dirty_fds = Vec::new();
        let mut dirty_dirs = HashSet::new();
        let mut preserved_source_dirs = HashSet::new();
        let mut top_level_froms = HashSet::new();
        let mut rollback_log = std::mem::take(&mut self.initial_rollback);
        let mut replace_backups: Vec<ReplaceBackup> = Vec::new();
        for (from_parent, to_parent) in from_to_pairs {
            if let Err(s) = self.controller.check().await {
                return self.rollback_on_cancel(&mut rollback_log, Some(s));
            }

            if from_parent == to_parent || fs_safe::is_same_entry_alias(&from_parent, &to_parent) {
                // Skip matching source and destination (including symlinked dirs and bind mounts)
                continue;
            }

            if to_parent
                .parent()
                .is_some_and(|dst_dir| fs_safe::is_dir_into_self(&from_parent, dst_dir))
            {
                let verb = match method {
                    Method::Copy => "copy",
                    Method::Move { .. } => "move",
                };
                return Err(self.rollback_on_err(
                    &mut rollback_log,
                    format!(
                        "Cannot {verb} folder {} into itself ({})",
                        from_parent.display(),
                        to_parent.display()
                    ),
                ));
            }

            // When `cross_device_copy` is enabled and this top-level item crosses
            // filesystem boundaries, switch the entire item (files, symlinks, and
            // directories) to a non-destructive copy so nothing is deleted from source.
            let pair_cross_device = matches!(method, Method::Move { cross_device_copy: true })
                && fs_safe::same_device(&from_parent, &to_parent) == Some(false);
            let pair_method = if pair_cross_device {
                Method::Copy
            } else {
                match method {
                    Method::Copy => Method::Copy,
                    Method::Move { cross_device_copy } => Method::Move { cross_device_copy },
                }
            };

            for entry in WalkDir::new(&from_parent).follow_root_links(false) {
                if let Err(s) = self.controller.check().await {
                    return self.rollback_on_cancel(&mut rollback_log, Some(s));
                }

                let entry = match entry {
                    Ok(e) => e,
                    Err(err) => {
                        return Err(self.rollback_on_err(
                            &mut rollback_log,
                            format!(
                                "failed to walk directory {}: {}",
                                from_parent.display(),
                                err
                            ),
                        ));
                    }
                };
                let file_type = entry.file_type();
                let from = entry.into_path();
                let to = if from == from_parent {
                    // When copying a file, from matches from_parent, and to_parent must be used
                    to_parent.clone()
                } else {
                    let relative = match from.strip_prefix(&from_parent) {
                        Ok(r) => r,
                        Err(err) => {
                            return Err(self.rollback_on_err(
                                &mut rollback_log,
                                format!(
                                    "failed to remove prefix {} from {}: {}",
                                    from_parent.display(),
                                    from.display(),
                                    err
                                ),
                            ));
                        }
                    };
                    //TODO: ensure to is inside of to_parent?
                    to_parent.join(relative)
                };

                if from == to || fs_safe::is_same_entry_alias(&from, &to) {
                    record_preserved_ancestors(&from, &from_parent, &mut preserved_source_dirs);
                    continue;
                }

                // Also handle nested mount points inside a directory tree when
                // `cross_device_copy` is set.
                let entry_cross_device =
                    matches!(pair_method, Method::Move { cross_device_copy: true })
                        && fs_safe::same_device(&from, &to) == Some(false);
                let entry_method = if entry_cross_device {
                    record_preserved_ancestors(&from, &from_parent, &mut preserved_source_dirs);
                    Method::Copy
                } else {
                    match pair_method {
                        Method::Copy => Method::Copy,
                        Method::Move { cross_device_copy } => Method::Move { cross_device_copy },
                    }
                };

                let mut initial_source_id = None;
                let kind = if file_type.is_dir() {
                    OpKind::Mkdir
                } else if file_type.is_file() {
                    match entry_method {
                        Method::Copy => OpKind::Copy,
                        Method::Move { cross_device_copy } => OpKind::Move { cross_device_copy },
                    }
                } else if file_type.is_symlink() {
                    initial_source_id = fs_safe::entry_id(&from).map(|id| id.without_ctime());
                    let target = match fs::read_link(&from) {
                        Ok(t) => t,
                        Err(err) => {
                            return Err(self.rollback_on_err(
                                &mut rollback_log,
                                format!("failed to read link {}: {}", from_parent.display(), err),
                            ));
                        }
                    };
                    OpKind::Symlink { target }
                } else {
                    //TODO: present dialog and allow continue
                    return Err(self.rollback_on_err(
                        &mut rollback_log,
                        format!("{} is not a known file type", from.display()),
                    ));
                };
                let op = Op {
                    kind,
                    from,
                    to,
                    skipped: Rc::new(Skip {
                        normal: Cell::new(false),
                        cleanup: Cell::new(false),
                    }),
                    source_id: Rc::new(Cell::new(initial_source_id)),
                    is_cleanup: false,
                };
                if matches!(entry_method, Method::Move { .. })
                    && let Some(cleanup_op) = op.move_cleanup_op()
                {
                    cleanup_ops.push(cleanup_op);
                }
                if let Some(parent) = op.to.parent() {
                    dirty_dirs.insert(parent.to_path_buf());
                }
                ops.push(op);
            }

            top_level_froms.insert(from_parent.clone());
            self.op_sel.ignored.push(from_parent);
        }

        // Add cleanup ops after standard ops, in reverse
        cleanup_ops.reverse();
        ops.append(&mut cleanup_ops);

        // Count potential conflicts (existing entries including dangling symlinks,
        // plus intra-batch duplicate destinations).
        let mut seen_dests = HashSet::new();
        self.remaining_conflicts = ops
            .iter()
            .filter(|op| {
                matches!(
                    op.kind,
                    OpKind::Copy | OpKind::Move { .. } | OpKind::Symlink { .. }
                ) && (fs_safe::is_replaceable_entry(&op.to) || !seen_dests.insert(op.to.clone()))
            })
            .count();

        let mut cleanup_started = false;
        let mut cleanup_failed: usize = 0;
        let mut first_cleanup_err: Option<String> = None;
        let mut kept_unverifiable: usize = 0;
        let mut first_kept_unverifiable: Option<PathBuf> = None;

        let total_ops = ops.len();
        for (current_ops, mut op) in ops.into_iter().enumerate() {
            // Once cleanup begins (past the point of no return), every file is
            // already safely synced at the destination; ignore cancellation so
            // source links are cleanly removed instead of stranded behind.
            if !cleanup_started {
                if let Err(s) = self.controller.check().await {
                    dirty_fds.clear();
                    return self.rollback_on_cancel(&mut rollback_log, Some(s));
                }
            }

            let progress = Progress {
                current_ops,
                total_ops,
                current_bytes: 0,
                total_bytes: None,
            };

            if op.is_cleanup && !cleanup_started {
                if !(dirty_fds.is_empty() && dirty_dirs.is_empty()) {
                    if let Err(err) = self.sync(&mut dirty_fds, &mut dirty_dirs).await {
                        dirty_fds.clear();
                        return Err(self.rollback_on_err(&mut rollback_log, err.to_string()));
                    }
                }
                // Check cancellation AFTER the final `sync` finishes and BEFORE
                // passing the point of no return (`set_finishing()`).
                if let Err(s) = self.controller.check().await {
                    dirty_fds.clear();
                    self.op_sel.selected.clear();
                    self.op_sel.ignored.clear();
                    return self.rollback_on_cancel(&mut rollback_log, Some(s));
                }
                // Commit point (point of no return): all destination entries
                // are in place and synced. Enter the non-cancellable finishing
                // phase, remove saved Replace backups, and clean up source.
                self.controller.set_finishing();
                delete_replace_backups(
                    &mut replace_backups,
                    self.assume_unstable_inodes,
                    &self.controller,
                );
                rollback_log.clear();
                cleanup_started = true;
            }

            (self.on_progress)(&op, &progress);

            self.controller.bump_activity();

            if op.is_cleanup
                && matches!(op.kind, OpKind::Rmdir)
                && preserved_source_dirs.contains(&op.from)
            {
                continue;
            }

            let result = match op.run(self, progress).await {
                Ok(res) => res,
                Err(err) => {
                    if cleanup_started {
                        // Continue cleaning the remaining source items and
                        // report the failure count at the end.
                        if let Some(kept) = err.downcast_ref::<SourceKeptUnverifiable>() {
                            kept_unverifiable += 1;
                            first_kept_unverifiable.get_or_insert_with(|| kept.0.clone());
                        } else {
                            cleanup_failed += 1;
                            first_cleanup_err.get_or_insert_with(|| {
                                format!("failed to {:?} {}: {err}", op.kind, op.from.display())
                            });
                        }
                        if matches!(op.kind, OpKind::Remove) {
                            for anc in op.from.ancestors().skip(1) {
                                if !preserved_source_dirs.insert(anc.to_path_buf()) {
                                    break;
                                }
                            }
                        }
                        continue;
                    }
                    dirty_fds.clear();
                    if self.controller.is_cancelled() {
                        self.op_sel.selected.clear();
                        self.op_sel.ignored.clear();
                        let incomplete_msg = err
                            .downcast_ref::<OperationError>()
                            .filter(|oe| oe.is_incomplete())
                            .map(ToString::to_string);
                        let res = self.rollback_on_cancel(
                            &mut rollback_log,
                            Some(super::ControllerState::Cancelled),
                        );
                        if let Some(msg) = incomplete_msg {
                            return match res {
                                Err(rb_err) if rb_err.is_incomplete() => {
                                    Err(OperationError::incomplete(
                                        format!("{rb_err}; {msg}"),
                                        &self.controller,
                                    ))
                                }
                                _ => Err(OperationError::incomplete(msg, &self.controller)),
                            };
                        }
                        return res;
                    }
                    let op_incomplete = err
                        .downcast_ref::<OperationError>()
                        .is_some_and(OperationError::is_incomplete);
                    let rb_err = self.rollback_on_err(
                        &mut rollback_log,
                        format!(
                            "failed to {:?} {} to {}: {}",
                            op.kind,
                            op.from.display(),
                            op.to.display(),
                            err
                        ),
                    );
                    // A leftover reported by the failing op itself (e.g. an
                    // unremovable `.cosmic-tmp-*`) must stay typed `Incomplete`
                    // even when the rollback that follows is clean.
                    if op_incomplete && !rb_err.is_incomplete() {
                        return Err(OperationError::incomplete(rb_err, &self.controller));
                    }
                    return Err(rb_err);
                }
            };
            let OpResult {
                flow,
                sync_file,
                rollback,
                backup,
                created_dir,
            } = result;

            if !op.is_cleanup
                && (flow == OpFlow::Skip
                    || (op.skipped.cleanup.get() && fs_safe::path_exists_no_follow(&op.from)))
            {
                // Preserve every ancestor source directory so cleanup `Rmdir`
                // does not fail with ENOTEMPTY on skipped or kept children.
                for anc in op.from.ancestors().skip(1) {
                    if !preserved_source_dirs.insert(anc.to_path_buf()) {
                        break;
                    }
                }
            }

            // Record rollback/backup entries BEFORE any batch `flush` so an
            // I/O failure on the 64th file rolls back this item as well.
            match flow {
                OpFlow::Continue => {
                    if !op.is_cleanup {
                        if let Some(entry) = rollback {
                            rollback_log.push(entry);
                        }
                        if let Some(bak) = backup {
                            replace_backups.push(bak);
                        }
                        if created_dir {
                            rollback_log.push(RollbackEntry::CreatedDir {
                                path: op.to.clone(),
                            });
                            // Newly created directories belong to this batch so
                            // twin folders in the same batch re-prompt on conflict.
                            self.record_created_dest(&op.to);
                        }
                        if matches!(
                            op.kind,
                            OpKind::Copy | OpKind::Move { .. } | OpKind::Symlink { .. }
                        ) {
                            self.record_created_dest(&op.to);
                        }
                        if top_level_froms.contains(&op.from) {
                            self.op_sel.selected.push(op.to.clone());
                        }
                    }
                }
                OpFlow::Skip => {}
                OpFlow::Cancelled => {
                    if !cleanup_started {
                        dirty_fds.clear();
                        self.op_sel.selected.clear();
                        self.op_sel.ignored.clear();
                        return self.rollback_on_cancel(&mut rollback_log, None);
                    }
                    return Ok(OpFlow::Cancelled);
                }
            }

            if let Some(file) = sync_file {
                dirty_fds.push((file, op.to.clone()));
                if dirty_fds.len() >= SYNC_BATCH {
                    if let Err(err) = self.flush(std::mem::take(&mut dirty_fds)).await {
                        if !cleanup_started {
                            dirty_fds.clear();
                            return Err(self.rollback_on_err(&mut rollback_log, err.to_string()));
                        }
                        return Err(err);
                    }
                }
            }
        }

        if !cleanup_started {
            if let Err(s) = self.controller.check().await {
                dirty_fds.clear();
                return self.rollback_on_cancel(&mut rollback_log, Some(s));
            }
            if let Err(err) = self.sync(&mut dirty_fds, &mut dirty_dirs).await {
                dirty_fds.clear();
                return Err(self.rollback_on_err(&mut rollback_log, err.to_string()));
            }
            // Honor cancellation requested while the final `sync` was in flight
            // before crossing the point of no return (`set_finishing()`).
            if let Err(s) = self.controller.check().await {
                dirty_fds.clear();
                self.op_sel.selected.clear();
                self.op_sel.ignored.clear();
                return self.rollback_on_cancel(&mut rollback_log, Some(s));
            }
            // Commit point for operations without source cleanup (Copy,
            // cross-device Move in copy mode, etc.).
            self.controller.set_finishing();
            delete_replace_backups(
                &mut replace_backups,
                self.assume_unstable_inodes,
                &self.controller,
            );
            rollback_log.clear();
        } else if cleanup_failed > 0 || kept_unverifiable > 0 {
            let mut parts = Vec::new();
            if let Some(first) = first_kept_unverifiable {
                parts.push(format!(
                    "Copied to destination; {kept_unverifiable} original file(s) were kept on the \
                     source drive (first: {}) because FAT/exFAT cannot prove a file was not \
                     edited during the move. Delete them yourself once you have checked the copy.",
                    first.display()
                ));
            }
            if cleanup_failed > 0 {
                parts.push(format!(
                    "Moved files to destination, but failed to remove {cleanup_failed} source item(s): {}",
                    first_cleanup_err.unwrap_or_default()
                ));
            }
            return Err(OperationError::incomplete(parts.join(" "), &self.controller));
        }

        Ok(OpFlow::Continue)
    }

    async fn sync(
        &self,
        dirty_fds: &mut Vec<(compio::fs::File, PathBuf)>,
        dirty_dirs: &mut HashSet<PathBuf>,
    ) -> Result<(), OperationError> {
        self.flush(std::mem::take(dirty_fds)).await?;
        let dirs: Vec<_> = dirty_dirs.drain().collect();
        for chunk in dirs.chunks(SYNC_BATCH) {
            let mut fds = Vec::with_capacity(chunk.len());
            for path in chunk {
                let dir = compio::fs::OpenOptions::new()
                    .read(true)
                    .open(path)
                    .await
                    .map_err(|err| {
                        OperationError::from_err(
                            format!(
                                "failed to open parent directory to sync {}: {}",
                                path.display(),
                                err
                            ),
                            &self.controller,
                        )
                    })?;
                fds.push((dir, path.clone()));
            }
            self.flush(fds).await?;
        }
        Ok(())
    }

    async fn flush(&self, fds: Vec<(compio::fs::File, PathBuf)>) -> Result<(), OperationError> {
        let batch = self.flush_batch_count.get();
        self.flush_batch_count.set(batch + 1);
        if self.fail_flush_on_batch == Some(batch) {
            return Err(OperationError::from_err(
                format!("injected flush I/O error on batch {batch}"),
                &self.controller,
            ));
        }
        let prev_phase = self.controller.phase();
        self.controller.set_phase(ControllerPhase::Syncing);
        if self.cancel_on_flush_batch == Some(batch) {
            self.controller.cancel();
        }
        let res = sync_to_disk_with_controller(fds, Some(&self.controller))
            .await
            .map_err(|e| OperationError::from_err(e, &self.controller));
        if self.controller.phase() == ControllerPhase::Syncing {
            self.controller.set_phase(prev_phase);
        }
        res
    }

    pub fn on_progress<F: OnProgress>(mut self, f: F) -> Self {
        self.on_progress = Box::new(f);
        self
    }

    pub fn on_replace(mut self, f: impl OnReplace + 'static) -> Self {
        self.on_replace = Box::pin(f);
        self
    }

    async fn replace(
        &mut self,
        op: &Op,
    ) -> Result<ControlFlow<OpResult, ReplaceTarget>, Box<dyn Error>> {
        // Check both `op.to` and every ancestor directory against `created_dests`
        // so twin folders moved/copied in the same batch cannot silently
        // overwrite one another via an earlier pre-existing "Apply to all".
        // `Skip(apply_to_all = true)` never loses data so it applies everywhere;
        // `Replace(apply_to_all = true)` on intra-batch targets is prompted once
        // and cached separately from pre-existing targets.
        let target_created_by_op = self.is_target_created_by_op(&op.to);
        let cached = if target_created_by_op {
            match (self.intra_batch_replace_opt, self.replace_result_opt) {
                (Some(res), _) => Some(res),
                (None, Some(res @ ReplaceResult::Skip(true))) => Some(res),
                _ => None,
            }
        } else {
            self.replace_result_opt
        };
        let replace_result = match cached {
            Some(result) => result,
            None => (self.on_replace)(op, self.remaining_conflicts).await,
        };

        match replace_result {
            ReplaceResult::Replace(apply_to_all) => {
                if apply_to_all {
                    if target_created_by_op {
                        self.intra_batch_replace_opt = Some(replace_result);
                    } else {
                        self.replace_result_opt = Some(replace_result);
                    }
                }
                // Do not delete `op.to` up front: move the old target to an
                // adjacent visible backup and publish the new staged entry
                // atomically, restoring the old entry on cancel/failure.
                Ok(ControlFlow::Continue(ReplaceTarget {
                    path: op.to.clone(),
                    replace_existing: true,
                }))
            }
            ReplaceResult::KeepBoth => match op.to.parent() {
                Some(to_parent) => Ok(ControlFlow::Continue(ReplaceTarget {
                    path: copy_unique_path(&op.from, to_parent),
                    replace_existing: false,
                })),
                None => Err(format!("failed to get parent of {}", op.to.display()).into()),
            },
            ReplaceResult::Skip(apply_to_all) => {
                if apply_to_all {
                    self.replace_result_opt = Some(replace_result);
                    self.intra_batch_replace_opt = Some(replace_result);
                }
                op.skipped.normal.set(true);
                Ok(ControlFlow::Break(OpResult::skip()))
            }
            ReplaceResult::Cancel => Ok(ControlFlow::Break(OpResult::cancelled())),
        }
    }
}

#[derive(Debug)]
pub struct Progress {
    pub current_ops: usize,
    pub total_ops: usize,
    pub current_bytes: u64,
    pub total_bytes: Option<u64>,
}

#[derive(Debug)]
pub enum OpKind {
    Copy,
    Move { cross_device_copy: bool },
    Mkdir,
    Remove,
    Rmdir,
    Symlink { target: PathBuf },
}

#[derive(Debug)]
pub struct Skip {
    /// Normal operation should be skipped
    pub normal: Cell<bool>,
    /// Cleanup operation should be skipped
    pub cleanup: Cell<bool>,
}

#[derive(Debug)]
pub struct Op {
    pub kind: OpKind,
    pub from: PathBuf,
    pub to: PathBuf,
    pub skipped: Rc<Skip>,
    /// Source entry identity captured while reading/linking `from`, shared with the paired
    /// `OpKind::Remove` cleanup op so source files edited during or after copy
    /// are never silently deleted during cleanup.
    source_id: Rc<Cell<Option<fs_safe::EntryId>>>,
    pub is_cleanup: bool,
}

impl Op {
    fn move_cleanup_op(&self) -> Option<Self> {
        let kind = match self.kind {
            OpKind::Copy | OpKind::Move { .. } | OpKind::Symlink { .. } => OpKind::Remove,
            OpKind::Mkdir => OpKind::Rmdir,
            OpKind::Remove | OpKind::Rmdir => return None,
        };
        Some(Self {
            kind,
            from: self.from.clone(),
            //TODO: it is strange to have `to` here
            to: self.to.clone(),
            skipped: self.skipped.clone(),
            source_id: self.source_id.clone(),
            is_cleanup: true,
        })
    }

    async fn run(
        &mut self,
        ctx: &mut Context,
        progress: Progress,
    ) -> Result<OpResult, Box<dyn Error>> {
        if self.skipped.normal.get() || (self.is_cleanup && self.skipped.cleanup.get()) {
            return Ok(OpResult::skip());
        }

        let result = self.run_inner(ctx, progress).await;
        if result.is_err() {
            self.skipped.cleanup.set(true);
        }

        result
    }

    async fn run_inner(
        &mut self,
        ctx: &mut Context,
        progress: Progress,
    ) -> Result<OpResult, Box<dyn Error>> {
        match self.kind {
            OpKind::Copy => return self.run_inner_copy(ctx, progress, None).await,
            OpKind::Move { cross_device_copy } => {
                if self.from == self.to || fs_safe::is_same_entry_alias(&self.from, &self.to) {
                    self.skipped.cleanup.set(true);
                    return Ok(OpResult::skip());
                }
                let mut replace_existing = false;
                if fs_safe::is_replaceable_entry(&self.to) {
                    match ctx.replace(self).await? {
                        ControlFlow::Continue(target) => {
                            self.to = target.path;
                            replace_existing = target.replace_existing;
                        }
                        ControlFlow::Break(flow) => return Ok(flow),
                    }
                }
                // When source and destination are already distinct hard links
                // to the same inode on the same mount (e.g. retrying a move
                // after a cleanup failure) and the user accepted Replace, the
                // destination already holds the exact file; leave `self.to`
                // untouched and let the cleanup phase unlink `self.from`.
                let src_id = fs_safe::entry_id(&self.from).map(|id| id.without_ctime());
                self.source_id.set(src_id);
                if replace_existing && fs_safe::is_safe_duplicate_hard_link(&self.from, &self.to) {
                    return Ok(OpResult::continue_with(None));
                }
                // Link to a sibling staging path when replacing an existing file so
                // `self.to` is moved to a recognizable backup rather than destroyed
                // before the point of no return.
                let link_target = if replace_existing {
                    unique_staging_path(&self.to)
                } else {
                    self.to.clone()
                };
                match compio::fs::hard_link(&self.from, &link_target).await {
                    Ok(()) => {
                        if replace_existing {
                            let staged = link_target.clone();
                            let dst = self.to.clone();
                            let src = self.from.clone();
                            let pub_res = compio::runtime::spawn_blocking(move || {
                                publish_staged_with_backup(&staged, &dst, true, Some(src), src_id)
                            })
                            .await
                            .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
                            match pub_res {
                                Ok((entry, bak)) => {
                                    return Ok(OpResult::continue_journaled(None, entry, bak));
                                }
                                Err(err) => {
                                    _ = compio::fs::remove_file(&link_target).await;
                                    return Err(err.into());
                                }
                            }
                        }
                        return Ok(OpResult::continue_journaled(
                            None,
                            RollbackEntry::CreatedNew {
                                to: self.to.clone(),
                                new_id: src_id,
                                move_source: Some(self.from.clone()),
                            },
                            None,
                        ));
                    }
                    Err(err) => {
                        // https://docs.rs/windows-sys/latest/windows_sys/Win32/Foundation/constant.ERROR_NOT_SAME_DEVICE.html
                        #[cfg(windows)]
                        const EXDEV: i32 = 17;
                        #[cfg(unix)]
                        const EXDEV: i32 = libc::EXDEV as _;

                        if err.raw_os_error() == Some(EXDEV) {
                            if cross_device_copy {
                                // Do not clean up if cross_device_copy is set
                                self.skipped.cleanup.set(true);
                            }

                            // Try standard copy if hard link fails with cross device error
                            return self
                                .run_inner_copy(ctx, progress, Some(replace_existing))
                                .await;
                        }

                        // Filesystems without hard-link support (e.g. FAT32/exFAT,
                        // GVFS FUSE, SMB) reject `hard_link` with EPERM/EOPNOTSUPP/
                        // ENOSYS/EMLINK even on the same device.
                        #[cfg(unix)]
                        if matches!(
                            err.raw_os_error(),
                            Some(libc::EPERM | libc::EOPNOTSUPP | libc::ENOSYS | libc::EMLINK)
                        ) {
                            if fs_safe::same_device(&self.from, &self.to) == Some(true) {
                                let from_c = self.from.clone();
                                let to_c = self.to.clone();
                                let rename_res = compio::runtime::spawn_blocking(move || {
                                    rename_direct_with_backup(&from_c, &to_c, replace_existing)
                                })
                                .await
                                .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
                                match rename_res {
                                    Ok((entry, bak)) => {
                                        self.skipped.cleanup.set(true);
                                        return Ok(OpResult::continue_journaled(None, entry, bak));
                                    }
                                    Err(rerr) if rerr.raw_os_error() == Some(EXDEV) => {
                                        if cross_device_copy {
                                            self.skipped.cleanup.set(true);
                                        }
                                        return self
                                            .run_inner_copy(ctx, progress, Some(replace_existing))
                                            .await;
                                    }
                                    Err(rerr) => return Err(rerr.into()),
                                }
                            } else {
                                if cross_device_copy {
                                    self.skipped.cleanup.set(true);
                                }
                                return self
                                    .run_inner_copy(ctx, progress, Some(replace_existing))
                                    .await;
                            }
                        }
                        return Err(err.into());
                    }
                }
            }
            OpKind::Mkdir => {
                let existed = fs_safe::path_exists_no_follow(&self.to);
                compio::fs::create_dir_all(&self.to).await?;
                return Ok(OpResult::continue_dir(!existed));
            }
            OpKind::Remove => {
                if fs_safe::same_inode(&self.from, &self.to) {
                    let keep = self.to.clone();
                    let rem = self.from.clone();
                    let removed = compio::runtime::spawn_blocking(move || {
                        fs_safe::unlink_duplicate_hard_link(&keep, &rem, None)
                    })
                    .await
                    .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
                    if !removed && fs_safe::path_exists_no_follow(&self.from) {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            format!("failed to remove duplicate source link {}", self.from.display()),
                        )
                        .into());
                    }
                } else {
                    let expected = self.source_id.get();
                    let rem = self.from.clone();
                    let assume_unstable = ctx.assume_unstable_inodes;
                    let outcome = compio::runtime::spawn_blocking(move || match expected {
                        Some(id) => fs_safe::unlink_source_if_matches(&rem, id, assume_unstable),
                        None => fs_safe::SourceUnlink::Changed,
                    })
                    .await
                    .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
                    match outcome {
                        fs_safe::SourceUnlink::Removed => {}
                        fs_safe::SourceUnlink::Unverifiable => {
                            return Err(Box::new(SourceKeptUnverifiable(self.from.clone())));
                        }
                        fs_safe::SourceUnlink::Changed => {
                            if fs_safe::path_exists_no_follow(&self.from) {
                                return Err(std::io::Error::other(format!(
                                    "source file {} changed after copy and was kept",
                                    self.from.display()
                                ))
                                .into());
                            }
                        }
                    }
                }
            }
            OpKind::Rmdir => {
                compio::fs::remove_dir(&self.from).await?;
            }
            OpKind::Symlink { ref target } => {
                if self.from == self.to || fs_safe::is_same_entry_alias(&self.from, &self.to) {
                    self.skipped.cleanup.set(true);
                    return Ok(OpResult::skip());
                }
                let mut replace_existing = false;
                if fs_safe::is_replaceable_entry(&self.to) {
                    match ctx.replace(self).await? {
                        ControlFlow::Continue(rep) => {
                            self.to = rep.path;
                            replace_existing = rep.replace_existing;
                        }
                        ControlFlow::Break(flow) => return Ok(flow),
                    }
                }
                let link_path = unique_staging_path(&self.to);
                #[cfg(unix)]
                {
                    std::os::unix::fs::symlink(target, &link_path)?;
                }
                #[cfg(windows)]
                {
                    if target.is_dir() {
                        std::os::windows::fs::symlink_dir(target, &link_path)?;
                    } else {
                        std::os::windows::fs::symlink_file(target, &link_path)?;
                    }
                }
                let staged = link_path.clone();
                let dst = self.to.clone();
                let pub_res = compio::runtime::spawn_blocking(move || {
                    publish_staged_with_backup(&staged, &dst, replace_existing, None, None)
                })
                .await
                .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
                match pub_res {
                    Ok((entry, bak)) => {
                        return Ok(OpResult::continue_journaled(None, entry, bak));
                    }
                    Err(err) => {
                        _ = compio::fs::remove_file(&link_path).await;
                        return Err(err.into());
                    }
                }
            }
        }
        Ok(OpResult::continue_with(None))
    }

    async fn run_inner_copy(
        &mut self,
        ctx: &mut Context,
        progress: Progress,
        resolved_replace: Option<bool>,
    ) -> Result<OpResult, Box<dyn Error>> {
        let tracked = self.to.clone();
        crate::operation::actively_writing_add(tracked.clone());
        let result = self.copy(ctx, progress, resolved_replace).await;
        crate::operation::actively_writing_remove(&tracked);
        result
    }

    async fn copy(
        &mut self,
        ctx: &mut Context,
        mut progress: Progress,
        resolved_replace: Option<bool>,
    ) -> Result<OpResult, Box<dyn Error>> {
        if self.from == self.to || fs_safe::is_same_entry_alias(&self.from, &self.to) {
            return Ok(OpResult::skip());
        }

        let replace_existing = match resolved_replace {
            Some(r) => r,
            None if fs_safe::is_replaceable_entry(&self.to) => match ctx.replace(self).await? {
                ControlFlow::Continue(target) => {
                    self.to = target.path;
                    target.replace_existing
                }
                ControlFlow::Break(flow) => return Ok(flow),
            },
            None => false,
        };

        // Always write into a sibling temporary file first and atomically move
        // it to `self.to` only once the transfer completes, so interrupting or
        // killing the process mid-copy never leaves a partial file under the
        // final filename, and non-replace copies never silently overwrite.
        let write_path = unique_staging_path(&self.to);

        let (from_file_open_result, metadata, to_file_open_result) = cosmic::iced::futures::join!(
            async {
                compio::fs::OpenOptions::new()
                    .read(true)
                    .open(&self.from)
                    .await
                    .with_context(|| format!("failed to open {} for reading", self.from.display(),))
            },
            async { compio::fs::metadata(&self.from).await.ok() },
            // This is atomic and ensures `write_path` is not created by any other process
            async {
                compio::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .open(&write_path)
                    .await
            }
        );

        let from_file = match from_file_open_result {
            Ok(file) => file,
            Err(why) => {
                if let Ok(to_file) = to_file_open_result {
                    _ = to_file.close().await;
                    _ = compio::fs::remove_file(&write_path).await;
                }
                return Err(why.into());
            }
        };

        let from_pre = file_entry_id(&from_file);

        let mut to_file = match to_file_open_result {
            Ok(file) => file,
            Err(why) => {
                _ = from_file.close().await;
                #[cfg(feature = "gvfs")]
                if is_gvfs_fuse_path(&self.to)
                    || matches!(why.kind(), std::io::ErrorKind::Unsupported)
                {
                    return self
                        .gio_file_copy_tracked(ctx, progress, replace_existing)
                        .await
                        .map(|()| OpResult::continue_with(None))
                        .map_err(Into::into);
                }
                return Err(why)
                    .with_context(|| format!("failed to open {} for writing", write_path.display()))
                    .map_err(Into::into);
            }
        };
        progress.total_bytes = metadata.as_ref().map(|m| m.len());
        (ctx.on_progress)(self, &progress);

        if let Some(metadata) = metadata.as_ref()
            && let Err(why) = to_file.set_permissions(metadata.permissions()).await
        {
            // This error is not propagated upwards as some filesystems do not support setting permissions
            if !matches!(why.kind(), std::io::ErrorKind::Unsupported) {
                tracing::warn!(?why, "failed to set permissions for {}", self.to.display(),);
            }
        }

        let to_open_dev = file_entry_id(&to_file).map(|(id, _)| id.dev);

        // Try O(1) server/filesystem CoW reflink first (`FICLONE` on Linux,
        // e.g. btrfs / xfs / bcachefs, including across btrfs subvolumes) so
        // chunked writeback never degrades a reflink into a regular copy.
        let mut reflinked = false;
        #[cfg(target_os = "linux")]
        {
            let skip_gvfs = {
                #[cfg(feature = "gvfs")]
                {
                    is_gvfs_fuse_path(&self.from) || is_gvfs_fuse_path(&self.to)
                }
                #[cfg(not(feature = "gvfs"))]
                {
                    false
                }
            };
            if !skip_gvfs
                && progress
                    .total_bytes
                    .is_some_and(|t| t > 0 && t >= ctx.reflink_min_bytes)
            {
                let reflink_pair = from_pre.map(|(id, _)| id.dev).zip(to_open_dev);
                if reflink_pair.is_none_or(|pair| !ctx.no_reflink_devs.contains(&pair)) {
                    // `FICLONE` on btrfs flushes dirty source pages before
                    // sharing extents, which can hold progress at 0% for tens
                    // of seconds on a slow drive. Mark `Syncing` so the UI
                    // stall detector uses its 60 s slow-phase threshold while
                    // keeping normal progress text.
                    let prev_phase = ctx.controller.phase();
                    ctx.controller.set_phase(ControllerPhase::Syncing);
                    let outcome = try_reflink(&from_file, &to_file, ctx.reflink_delay).await;
                    if ctx.controller.phase() == ControllerPhase::Syncing {
                        ctx.controller.set_phase(prev_phase);
                    }
                    ctx.controller.bump_activity();
                    match outcome {
                        ReflinkOutcome::Cloned => {
                            reflinked = true;
                            if let Some(total) = progress.total_bytes {
                                progress.current_bytes = total;
                            }
                            (ctx.on_progress)(self, &progress);
                        }
                        ReflinkOutcome::UnsupportedFs => {
                            if let Some(pair) = reflink_pair {
                                ctx.no_reflink_devs.insert(pair);
                            }
                        }
                        ReflinkOutcome::UnsupportedFile => {}
                        ReflinkOutcome::Err(why) => {
                            _ = futures::future::join(from_file.close(), to_file.close()).await;
                            _ = compio::fs::remove_file(&write_path).await;
                            return Err(why).context("failed to clone file")?;
                        }
                    }
                    // A clone that failed part-way may have changed the
                    // staging file's size; stream into an empty file.
                    if !reflinked && let Err(why) = to_file.set_len(0).await {
                        _ = futures::future::join(from_file.close(), to_file.close()).await;
                        _ = compio::fs::remove_file(&write_path).await;
                        return Err(why).context("failed to reset staging file")?;
                    }
                }
            }
        }

        // A cancel requested while a slow `FICLONE` was running is honoured
        // here, before publishing a clone or starting the streaming copy.
        {
            if let Err(state) = ctx.controller.check().await {
                tracing::warn!(
                    "operation to copy from {:?} to {:?} cancelled",
                    self.from,
                    self.to
                );
                return Err(cleanup_staged_on_cancel(
                    from_file,
                    to_file,
                    &write_path,
                    state,
                    &ctx.controller,
                )
                .await);
            }
        }
        if !reflinked {
            // Prevent spamming the progress callbacks.
            let mut last_progress_update = Instant::now();
            // io_uring/IOCP requires transferring ownership of the buffer to the kernel.
            let mut buf_in = std::mem::take(&mut ctx.buf);
            // Track where the current read/write position is at.
            let mut pos: u64 = 0;

            let chunk_bytes = ctx.chunk_sync_bytes;
            let mut dev_policy = if chunk_bytes == 0 {
                fs_safe::DevSyncPolicy::Fast
            } else if ctx.force_chunk_sync {
                fs_safe::DevSyncPolicy::AlwaysChunk
            } else if progress.total_bytes.is_some_and(|t| t < chunk_bytes) {
                // Small files never hit the chunk threshold; skip mountinfo/sysfs lookup.
                fs_safe::DevSyncPolicy::Fast
            } else if let Some(dev) = to_open_dev {
                if let Some(&cached) = ctx.chunk_sync_devs.get(&dev) {
                    cached
                } else {
                    #[cfg(target_os = "linux")]
                    let detected = {
                        use std::os::fd::AsRawFd;
                        fs_safe::initial_dev_sync_policy_for_fd(to_file.as_raw_fd(), dev)
                    };
                    #[cfg(not(target_os = "linux"))]
                    let detected = fs_safe::DevSyncPolicy::Probe;
                    ctx.chunk_sync_devs.insert(dev, detected);
                    detected
                }
            } else {
                fs_safe::DevSyncPolicy::AlwaysChunk
            };
            let mut fast_probe_streak: u8 = 0;
            let mut use_sync_file_range = cfg!(target_os = "linux");
            let mut synced_bytes: u64 = 0;
            let mut next_kick_start: u64 = 0;
            let mut in_flight: Option<(u64, u64, Instant)> = None;
            let mut chunked_active = false;

            loop {
                let BufResult(result, buf_out) = from_file.read_at(buf_in, pos).await;

                let count = match result {
                    Ok(0) => {
                        buf_in = buf_out;
                        break;
                    }
                    Ok(count) => count,
                    Err(why) => {
                        ctx.buf = buf_out;
                        _ = futures::future::join(from_file.close(), to_file.close()).await;
                        _ = compio::fs::remove_file(&write_path).await;

                        #[cfg(feature = "gvfs")]
                        if is_gvfs_fuse_path(&self.from) {
                            tracing::warn!(
                                ?why,
                                "read failed on gvfs FUSE path {}, falling back to gio copy",
                                self.from.display()
                            );
                            return self
                                .gio_file_copy_tracked(ctx, progress, replace_existing)
                                .await
                                .map(|()| OpResult::continue_with(None))
                                .map_err(Into::into);
                        }

                        tracing::error!("failed to read: {:?}", why);
                        return Err(why).context("failed to read")?;
                    }
                };

                let BufResult(result, buf_out_slice) =
                    to_file.write_all_at(buf_out.slice(..count), pos).await;
                let buf_out = buf_out_slice.into_inner();

                if let Err(why) = result {
                    #[cfg(feature = "gvfs")]
                    if let std::io::ErrorKind::Unsupported = why.kind() {
                        ctx.buf = buf_out;
                        _ = futures::future::join(from_file.close(), to_file.close()).await;
                        _ = compio::fs::remove_file(&write_path).await;
                        // XXX: Needs updating for flushing data to disk.
                        return self
                            .gio_file_copy_tracked(ctx, progress, replace_existing)
                            .await
                            .map(|_| OpResult::continue_with(None))
                            .map_err(Into::into);
                    }

                    tracing::error!("failed to write: {:?}", why);
                    ctx.buf = buf_out;
                    _ = futures::future::join(from_file.close(), to_file.close()).await;
                    _ = compio::fs::remove_file(&write_path).await;
                    return Err(why).context("failed to write")?;
                }

                pos += count as u64;
                let honest_progress = chunk_bytes > 0
                    && dev_policy != fs_safe::DevSyncPolicy::Fast
                    && (progress.total_bytes.is_some_and(|t| t >= chunk_bytes) || chunked_active);
                let reported = if honest_progress {
                    synced_bytes.saturating_add(pos) / 2
                } else {
                    pos
                };
                progress.current_bytes = progress.current_bytes.max(reported);

                // Avoid spamming progress messages too early.
                let current = Instant::now();
                if current.duration_since(last_progress_update).as_millis() > 49 {
                    last_progress_update = current;
                    (ctx.on_progress)(self, &progress);

                    // Also check if the progress was cancelled.
                    if let Err(state) = ctx.controller.check().await {
                        ctx.buf = buf_out;
                        tracing::warn!(
                            "operation to copy from {:?} to {:?} cancelled",
                            self.from,
                            self.to
                        );
                        return Err(cleanup_staged_on_cancel(
                            from_file,
                            to_file,
                            &write_path,
                            state,
                            &ctx.controller,
                        )
                        .await);
                    }
                }

                buf_in = buf_out;

                // Double-buffered chunked writeback for large files on removable
                // or slow drives: keeps dirty pages bounded to <= 2 chunks so
                // progress is truthful, cancel reacts within one chunk, and
                // `CloseStallTracker` gets periodic liveness. On fast non-removable
                // NVMe/SSD (`Probe`), 2 consecutive chunks >= 150 MiB/s promote
                // the device to `Fast` so 4 GB copies stay within <= 3% of baseline.
                if chunk_bytes > 0
                    && dev_policy != fs_safe::DevSyncPolicy::Fast
                    && pos.saturating_sub(next_kick_start) >= chunk_bytes
                {
                    if let Err(state) = ctx.controller.check().await {
                        ctx.buf = buf_in;
                        tracing::warn!(
                            "operation to copy from {:?} to {:?} cancelled",
                            self.from,
                            self.to
                        );
                        return Err(cleanup_staged_on_cancel(
                            from_file,
                            to_file,
                            &write_path,
                            state,
                            &ctx.controller,
                        )
                        .await);
                    }

                    let cur_range = (next_kick_start, pos - next_kick_start);

                    // On the 2nd probe chunk, wait for the already-kicked chunk
                    // BEFORE kicking another so a fast NVMe/btrfs drive promotes
                    // straight to `Fast` with zero extra in-flight writeback.
                    if dev_policy == fs_safe::DevSyncPolicy::Probe
                        && fast_probe_streak >= 1
                        && let Some((prev_off, prev_len, prev_kicked_at)) = in_flight.take()
                    {
                        if let Err(why) = wait_chunk_sync(
                            &to_file,
                            (prev_off, prev_len),
                            &mut use_sync_file_range,
                            &ctx.controller,
                        )
                        .await
                        {
                            ctx.buf = buf_in;
                            _ = futures::future::join(from_file.close(), to_file.close()).await;
                            _ = compio::fs::remove_file(&write_path).await;
                            return Err(why).context("failed to sync copied chunk")?;
                        }
                        let chunk_elapsed = prev_kicked_at.elapsed();
                        synced_bytes = if use_sync_file_range {
                            prev_off + prev_len
                        } else {
                            pos
                        };
                        if fs_safe::is_fast_chunk_sync(prev_len, chunk_elapsed) {
                            dev_policy = fs_safe::DevSyncPolicy::Fast;
                            if let Some(dev) = to_open_dev {
                                ctx.chunk_sync_devs.insert(dev, fs_safe::DevSyncPolicy::Fast);
                            }
                            chunked_active = false;
                            next_kick_start = pos;
                            progress.current_bytes = progress.current_bytes.max(pos);
                            last_progress_update = Instant::now();
                            (ctx.on_progress)(self, &progress);
                            if let Err(state) = ctx.controller.check().await {
                                ctx.buf = buf_in;
                                tracing::warn!(
                                    "operation to copy from {:?} to {:?} cancelled",
                                    self.from,
                                    self.to
                                );
                                return Err(cleanup_staged_on_cancel(
                                    from_file,
                                    to_file,
                                    &write_path,
                                    state,
                                    &ctx.controller,
                                )
                                .await);
                            }
                            continue;
                        }
                        // Slow disk detected on 2nd probe chunk: lock into AlwaysChunk
                        // and kick `cur_range` below.
                        dev_policy = fs_safe::DevSyncPolicy::AlwaysChunk;
                        if let Some(dev) = to_open_dev {
                            ctx.chunk_sync_devs
                                .insert(dev, fs_safe::DevSyncPolicy::AlwaysChunk);
                        }
                        progress.current_bytes =
                            progress.current_bytes.max(synced_bytes.saturating_add(pos) / 2);
                        last_progress_update = Instant::now();
                        (ctx.on_progress)(self, &progress);
                        if let Err(state) = ctx.controller.check().await {
                            ctx.buf = buf_in;
                            tracing::warn!(
                                "operation to copy from {:?} to {:?} cancelled",
                                self.from,
                                self.to
                            );
                            return Err(cleanup_staged_on_cancel(
                                from_file,
                                to_file,
                                &write_path,
                                state,
                                &ctx.controller,
                            )
                            .await);
                        }
                    }

                    let kicked_at = Instant::now();
                    let kicked =
                        match kick_chunk_writeback(&to_file, cur_range, &mut use_sync_file_range)
                            .await
                        {
                            Ok(kicked) => kicked,
                            Err(why) => {
                                ctx.buf = buf_in;
                                _ = futures::future::join(from_file.close(), to_file.close()).await;
                                _ = compio::fs::remove_file(&write_path).await;
                                return Err(why).context("failed to start chunk writeback")?;
                            }
                        };

                    chunked_active = true;
                    next_kick_start = pos;

                    if kicked {
                        if let Some((prev_off, prev_len, prev_kicked_at)) =
                            in_flight.replace((cur_range.0, cur_range.1, kicked_at))
                        {
                            if let Err(why) = wait_chunk_sync(
                                &to_file,
                                (prev_off, prev_len),
                                &mut use_sync_file_range,
                                &ctx.controller,
                            )
                            .await
                            {
                                ctx.buf = buf_in;
                                _ = futures::future::join(from_file.close(), to_file.close()).await;
                                _ = compio::fs::remove_file(&write_path).await;
                                return Err(why).context("failed to sync copied chunk")?;
                            }
                            let chunk_elapsed = prev_kicked_at.elapsed();
                            if use_sync_file_range {
                                synced_bytes = prev_off + prev_len;
                            } else {
                                in_flight = None;
                                synced_bytes = pos;
                            }
                            if dev_policy == fs_safe::DevSyncPolicy::Probe {
                                if fs_safe::is_fast_chunk_sync(prev_len, chunk_elapsed) {
                                    fast_probe_streak = fast_probe_streak.saturating_add(1);
                                } else {
                                    dev_policy = fs_safe::DevSyncPolicy::AlwaysChunk;
                                    if let Some(dev) = to_open_dev {
                                        ctx.chunk_sync_devs
                                            .insert(dev, fs_safe::DevSyncPolicy::AlwaysChunk);
                                    }
                                }
                            }
                            progress.current_bytes =
                                progress.current_bytes.max(synced_bytes.saturating_add(pos) / 2);
                            last_progress_update = Instant::now();
                            (ctx.on_progress)(self, &progress);

                            if let Err(state) = ctx.controller.check().await {
                                ctx.buf = buf_in;
                                tracing::warn!(
                                    "operation to copy from {:?} to {:?} cancelled",
                                    self.from,
                                    self.to
                                );
                                return Err(cleanup_staged_on_cancel(
                                    from_file,
                                    to_file,
                                    &write_path,
                                    state,
                                    &ctx.controller,
                                )
                                .await);
                            }
                        }
                    } else {
                        in_flight = None;
                        let t_sync = Instant::now();
                        if let Err(why) = wait_chunk_sync(
                            &to_file,
                            cur_range,
                            &mut use_sync_file_range,
                            &ctx.controller,
                        )
                        .await
                        {
                            ctx.buf = buf_in;
                            _ = futures::future::join(from_file.close(), to_file.close()).await;
                            _ = compio::fs::remove_file(&write_path).await;
                            return Err(why).context("failed to sync copied chunk")?;
                        }
                        let chunk_elapsed = t_sync.elapsed();
                        synced_bytes = pos;
                        if dev_policy == fs_safe::DevSyncPolicy::Probe {
                            if fs_safe::is_fast_chunk_sync(cur_range.1, chunk_elapsed) {
                                fast_probe_streak = fast_probe_streak.saturating_add(1);
                                if fast_probe_streak >= 2 {
                                    dev_policy = fs_safe::DevSyncPolicy::Fast;
                                    if let Some(dev) = to_open_dev {
                                        ctx.chunk_sync_devs
                                            .insert(dev, fs_safe::DevSyncPolicy::Fast);
                                    }
                                    chunked_active = false;
                                }
                            } else {
                                dev_policy = fs_safe::DevSyncPolicy::AlwaysChunk;
                                if let Some(dev) = to_open_dev {
                                    ctx.chunk_sync_devs
                                        .insert(dev, fs_safe::DevSyncPolicy::AlwaysChunk);
                                }
                            }
                        }
                        progress.current_bytes =
                            progress.current_bytes.max(synced_bytes.saturating_add(pos) / 2);
                        last_progress_update = Instant::now();
                        (ctx.on_progress)(self, &progress);

                        if let Err(state) = ctx.controller.check().await {
                            ctx.buf = buf_in;
                            tracing::warn!(
                                "operation to copy from {:?} to {:?} cancelled",
                                self.from,
                                self.to
                            );
                            return Err(cleanup_staged_on_cancel(
                                from_file,
                                to_file,
                                &write_path,
                                state,
                                &ctx.controller,
                            )
                            .await);
                        }
                    }
                }
            }

            ctx.buf = buf_in;

            if chunked_active {
                if let Some((prev_off, prev_len, _)) = in_flight.take() {
                    if let Err(why) = wait_chunk_sync(
                        &to_file,
                        (prev_off, prev_len),
                        &mut use_sync_file_range,
                        &ctx.controller,
                    )
                    .await
                    {
                        _ = futures::future::join(from_file.close(), to_file.close()).await;
                        _ = compio::fs::remove_file(&write_path).await;
                        return Err(why).context("failed to sync copied chunk")?;
                    }
                    synced_bytes = if use_sync_file_range {
                        prev_off + prev_len
                    } else {
                        pos
                    };
                    progress.current_bytes =
                        progress.current_bytes.max(synced_bytes.saturating_add(pos) / 2);
                    (ctx.on_progress)(self, &progress);

                    if let Err(state) = ctx.controller.check().await {
                        tracing::warn!(
                            "operation to copy from {:?} to {:?} cancelled",
                            self.from,
                            self.to
                        );
                        return Err(cleanup_staged_on_cancel(
                            from_file,
                            to_file,
                            &write_path,
                            state,
                            &ctx.controller,
                        )
                        .await);
                    }
                }

                if synced_bytes < pos {
                    let tail = (synced_bytes, pos - synced_bytes);
                    if let Err(why) = wait_chunk_sync(
                        &to_file,
                        tail,
                        &mut use_sync_file_range,
                        &ctx.controller,
                    )
                    .await
                    {
                        _ = futures::future::join(from_file.close(), to_file.close()).await;
                        _ = compio::fs::remove_file(&write_path).await;
                        return Err(why).context("failed to sync final copy chunk")?;
                    }
                    progress.current_bytes = progress.current_bytes.max(pos);
                    (ctx.on_progress)(self, &progress);

                    if let Err(state) = ctx.controller.check().await {
                        tracing::warn!(
                            "operation to copy from {:?} to {:?} cancelled",
                            self.from,
                            self.to
                        );
                        return Err(cleanup_staged_on_cancel(
                            from_file,
                            to_file,
                            &write_path,
                            state,
                            &ctx.controller,
                        )
                        .await);
                    }
                }
            }
        }

        // Verify source file did not change while we were reading it and record
        // its identity for source cleanup (`OpKind::Remove`). Single-link files
        // retain `ctime` so even same-size + preserved-mtime edits to the source
        // before cleanup are detected; multi-link files clear `ctime` because
        // unlinking a sibling hard link in the same batch legitimately updates `ctime`.
        let from_post = file_entry_id(&from_file);
        let verified_src = match (from_pre, from_post) {
            (Some((pre_id, _)), Some((post_id, nlink))) if pre_id.same_exact_content(post_id) => {
                let id = if nlink <= 1 {
                    post_id
                } else {
                    post_id.without_ctime()
                };
                Some(id)
            }
            _ => None,
        };
        self.source_id.set(verified_src);
        _ = from_file.close().await;

        if let Some(metadata) = metadata.as_ref() {
            let mut times = fs::FileTimes::new();
            if let Ok(time) = metadata.modified() {
                times = times.set_modified(time);
            }
            if let Ok(time) = metadata.accessed() {
                times = times.set_accessed(time);
            }
            //TODO: upstream set_times implementation to compio?
            let op = AsyncifyFd::new(to_file.to_shared_fd(), move |file: &std::fs::File| {
                BufResult(file.set_times(times).map(|_| 0), ())
            });
            match compio::runtime::submit(op).await.0.map(|_| ()) {
                Ok(()) => {
                    tracing::info!("set times for {} to {:?}", self.to.display(), times);
                }
                Err(why) => {
                    if !matches!(why.kind(), std::io::ErrorKind::Unsupported) {
                        tracing::error!(?why, "failed to set times for {}", self.to.display());
                    }
                }
            }
        }

        let to_pre = file_entry_id(&to_file).map(|(id, _)| id);
        let src = write_path.clone();
        let dst = self.to.clone();
        let pre_no_ctime = to_pre.map(|id| id.without_ctime());
        let publish_res = compio::runtime::spawn_blocking(move || {
            publish_staged_with_backup(&src, &dst, replace_existing, None, pre_no_ctime)
        })
        .await
        .map_err(|e| std::io::Error::other(format!("{e:?}")))?;
        let (mut entry, bak) = match publish_res {
            Ok(pair) => pair,
            Err(why) => {
                _ = to_file.close().await;
                _ = compio::fs::remove_file(&write_path).await;
                return Err(why)
                    .with_context(|| {
                        format!(
                            "failed to move staged copy {} into place at {}",
                            write_path.display(),
                            self.to.display()
                        )
                    })
                    .map_err(Into::into);
            }
        };
        // Capture post-rename `ctime` directly from our still-open `to_file` fd
        // (immune to concurrent path swaps at `self.to`). Only adopt it when
        // `(dev, ino, type, size, mtime)` still match `to_pre`, so any edit
        // made right after rename (even preserving size + mtime) prevents
        // rollback from deleting the user's file.
        if let (Some(pre), Some((post, _))) = (to_pre, file_entry_id(&to_file))
            && post.same_dev_ino(pre)
            && post.same_metadata_signature(pre)
        {
            entry.set_new_id(Some(post));
        }

        Ok(OpResult::continue_journaled(Some(to_file), entry, bak))
    }

    #[cfg(feature = "gvfs")]
    async fn gio_file_copy_tracked(
        &self,
        ctx: &mut Context,
        progress: Progress,
        replace_existing: bool,
    ) -> Result<(), GioCopyError> {
        let gio_pre = fs_safe::entry_id(&self.from).map(|id| id.without_ctime());
        let res = self.gio_file_copy(ctx, progress, replace_existing).await;
        if res.is_ok() {
            let gio_post = fs_safe::entry_id(&self.from).map(|id| id.without_ctime());
            let kept = match (gio_pre, gio_post) {
                (Some(a), Some(b)) if a.same_exact_content(b) => Some(b),
                _ => None,
            };
            self.source_id.set(kept);
        }
        res
    }

    /// Fallback mechanism in the event that unsupported I/O error errors occur.
    /// Fixes unsupported errors when copying large files over MTP.
    /// TODO: Find what Gio.File does to work around this.
    #[cfg(feature = "gvfs")]
    async fn gio_file_copy(
        &self,
        ctx: &mut Context,
        mut progress: Progress,
        replace_existing: bool,
    ) -> Result<(), GioCopyError> {
        let from = gio::File::for_path(&self.from);
        let to = gio::File::for_path(&self.to);
        let copy_flags = if replace_existing {
            gio::FileCopyFlags::OVERWRITE | gio::FileCopyFlags::ALL_METADATA
        } else {
            gio::FileCopyFlags::ALL_METADATA
        };
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let (pause_tx, mut pause_rx) = tokio::sync::watch::channel(false);

        let task = compio::runtime::spawn_blocking(move || {
            let glib_context = glib::MainContext::new();
            let glib_loop = glib::MainLoop::new(Some(&glib_context), false);
            glib_context.with_thread_default(move || {
                let glib_loop2 = glib_loop.clone();
                glib::MainContext::ref_thread_default().spawn_local(async move {
                    // Create a future for copying the file with `gio::File`. This also creates a progress stream.
                    let (gio_copy_fut, mut progress_stream) = from.copy_future(
                        &to,
                        copy_flags,
                        glib::Priority::LOW,
                    );

                    let mut copy_fut = gio_copy_fut
                        .map(|result| result.map_err(GioCopyError::GLib))
                        .fuse();

                    let progress_fut = std::pin::pin!(async {
                        while let Some((current_bytes, _)) = progress_stream.next().await {
                            _ = progress_tx.send(current_bytes);
                        }

                        drop(progress_tx);
                        futures::future::pending::<()>().await;
                    });

                    let mut progress_fut = progress_fut.fuse();
                    let mut pause_rx2 = pause_rx.clone();

                    loop {
                        let until_paused = std::pin::pin!(pause_rx.wait_for(|paused| *paused));
                        futures::select! {
                            _ = &mut progress_fut => {},

                            result = &mut copy_fut => {
                                _ = tx.send(result.map(|_| ()));
                                glib_loop2.quit();
                                return;
                            }

                            _ = until_paused.fuse() => {
                                _ = pause_rx2.wait_for(|paused| !*paused).await;
                            }
                        }
                    }
                });

                glib_loop.run();
            })
        });

        let mut last_progress_update = Instant::now();
        let mut task = task.fuse();
        let mut rx = rx.fuse();

        loop {
            let until_paused = std::pin::pin!(ctx.controller.until_paused());
            futures::select! {
                value = progress_rx.recv().fuse() => {
                    if let Some(current_bytes) = value {
                        progress.current_bytes = current_bytes as u64;
                        ctx.controller.bump_activity();
                        let current = Instant::now();
                        if current.duration_since(last_progress_update).as_millis() > 49 {
                            last_progress_update = current;
                            (ctx.on_progress)(self, &progress);
                            // Also check if the progress was cancelled.
                            if let Err(state) = ctx.controller.check().await {
                                tracing::warn!(
                                    "operation to copy from {:?} to {:?} cancelled",
                                    self.from,
                                    self.to
                                );
                                return Err::<(), GioCopyError>(GioCopyError::Controller(
                                    OperationError::from_state(state, &ctx.controller),
                                ));
                            }
                        }
                    }
                }

                result = rx => return result.unwrap(),

                _ = task => (),

                _ = until_paused.fuse() => {
                    // Pauses an active copy while the controller state is paused.
                    _ = pause_tx.send(true);
                    ctx.controller.until_unpaused().await;
                    _ = pause_tx.send(false);
                }
            }
        }
    }
}
