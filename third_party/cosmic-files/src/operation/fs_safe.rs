// SPDX-License-Identifier: GPL-3.0-only
//! Atomic, non-destructive filesystem primitives shared across file operations:
//! - `rename_noreplace`: Linux `renameat2(..., RENAME_NOREPLACE)` with a safe
//!   fallback when the filesystem does not support `RENAME_NOREPLACE`.
//! - `same_inode` / `same_dir_id` / `same_device` / `is_dir_into_self`:
//!   device/inode and canonical-path checks that hold across symlinked folders
//!   and bind mounts.
//! - `is_replaceable_entry` / `path_exists_no_follow`: `lstat`-based checks
//!   that do not miss dangling symlinks.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Platform entry identity (`lstat` device + inode on Unix).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryId {
    pub dev: u64,
    pub ino: u64,
}

/// Reads the `(dev, ino)` identity of `path` without following symlinks.
pub fn entry_id(path: &Path) -> Option<EntryId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path).ok()?;
        Some(EntryId {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Returns `true` if any directory entry exists at `path`, including a broken
/// symlink (`lstat`, never following the final component).
pub fn path_exists_no_follow(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// Returns `true` if `path` exists as a non-directory entry (regular file,
/// symlink to file/dir, or dangling symlink) that can be replaced via a
/// conflict dialog and atomic rename.
pub fn is_replaceable_entry(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|meta| !meta.is_dir())
}

/// Normalizes lexical path components (`./`, redundant separators) without
/// resolving symlinks or touching the filesystem.
pub fn normalize_path(path: &Path) -> PathBuf {
    path.components().collect()
}

#[cfg(unix)]
struct DirEntry {
    dirfd: std::os::unix::io::OwnedFd,
    name: std::ffi::CString,
}

#[cfg(unix)]
struct EntryStat {
    id: EntryId,
    is_dir: bool,
    nlink: u64,
    mnt_id: Option<u64>,
}

#[cfg(unix)]
fn open_parent_dir(path: &Path) -> Option<DirEntry> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::io::{FromRawFd, OwnedFd};

    let name = path.file_name()?;
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let parent_c = CString::new(parent.as_os_str().as_bytes()).ok()?;
    let name_c = CString::new(name.as_bytes()).ok()?;
    let fd = unsafe {
        libc::open(
            parent_c.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return None;
    }
    let dirfd = unsafe { OwnedFd::from_raw_fd(fd) };
    Some(DirEntry {
        dirfd,
        name: name_c,
    })
}

#[cfg(unix)]
fn dirfd_id(dirfd: std::os::unix::io::RawFd) -> Option<EntryId> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(dirfd, &mut st) } != 0 {
        return None;
    }
    Some(EntryId {
        dev: st.st_dev as u64,
        ino: st.st_ino as u64,
    })
}

#[cfg(unix)]
fn stat_entry_at(entry: &DirEntry) -> Option<EntryStat> {
    use std::os::unix::io::AsRawFd;

    #[cfg(target_os = "linux")]
    {
        let mut stx: libc::statx = unsafe { std::mem::zeroed() };
        let rc = unsafe {
            libc::statx(
                entry.dirfd.as_raw_fd(),
                entry.name.as_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
                libc::STATX_BASIC_STATS | libc::STATX_MNT_ID,
                &mut stx,
            )
        };
        if rc == 0 {
            let dev = libc::makedev(stx.stx_dev_major, stx.stx_dev_minor) as u64;
            let is_dir = (u32::from(stx.stx_mode) & libc::S_IFMT) == libc::S_IFDIR;
            let mnt_id = ((stx.stx_mask & libc::STATX_MNT_ID) != 0).then_some(stx.stx_mnt_id);
            return Some(EntryStat {
                id: EntryId {
                    dev,
                    ino: stx.stx_ino,
                },
                is_dir,
                nlink: u64::from(stx.stx_nlink),
                mnt_id,
            });
        }
    }

    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    let rc = unsafe {
        libc::fstatat(
            entry.dirfd.as_raw_fd(),
            entry.name.as_ptr(),
            &mut st,
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc != 0 {
        return None;
    }
    let is_dir = (st.st_mode & libc::S_IFMT) == libc::S_IFDIR;
    Some(EntryStat {
        id: EntryId {
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
        },
        is_dir,
        nlink: st.st_nlink as u64,
        mnt_id: None,
    })
}

#[cfg(unix)]
fn check_duplicate_hard_link_fds(
    keep_entry: &DirEntry,
    rem_entry: &DirEntry,
    expected_rem: Option<EntryId>,
) -> bool {
    use std::os::unix::io::AsRawFd;

    let (Some(ks), Some(rs)) = (stat_entry_at(keep_entry), stat_entry_at(rem_entry)) else {
        return false;
    };
    if ks.is_dir || rs.is_dir {
        return false;
    }
    if ks.id != rs.id || rs.nlink < 2 {
        return false;
    }
    if let Some(exp) = expected_rem
        && rs.id != exp
    {
        return false;
    }
    // Reject file or directory bind mounts (`STATX_MNT_ID` differs across mounts).
    if let (Some(km), Some(rm)) = (ks.mnt_id, rs.mnt_id)
        && km != rm
    {
        return false;
    }
    // Reject the same directory entry seen through a symlinked folder.
    if keep_entry.name == rem_entry.name {
        let (Some(kd), Some(rd)) = (
            dirfd_id(keep_entry.dirfd.as_raw_fd()),
            dirfd_id(rem_entry.dirfd.as_raw_fd()),
        ) else {
            return false;
        };
        if kd == rd {
            return false;
        }
    }
    true
}

/// Returns `true` only when `from` and `to` are distinct non-directory entries
/// on the same mount sharing the same inode with `nlink >= 2`, and not the same
/// entry seen through a symlinked directory or bind mount (directory or file).
pub fn is_safe_duplicate_hard_link(from: &Path, to: &Path) -> bool {
    if from == to {
        return false;
    }
    #[cfg(unix)]
    {
        let (Some(fe), Some(te)) = (open_parent_dir(from), open_parent_dir(to)) else {
            return false;
        };
        check_duplicate_hard_link_fds(&fe, &te, None)
    }
    #[cfg(not(unix))]
    {
        let _ = (from, to);
        false
    }
}

/// Returns `true` when `from` and `to` refer to the exact same directory entry
/// (same path, symlinked folder, bind mount of a folder or single file, same
/// directory, or a single-link entry), as opposed to two distinct hard links
/// on the same mount.
pub fn is_same_entry_alias(from: &Path, to: &Path) -> bool {
    if from == to {
        return true;
    }
    same_inode(from, to) && !is_safe_duplicate_hard_link(from, to)
}

/// Unlinks `remove` via its parent directory fd only if it still refers to
/// `expected` (shrinking the check-to-unlink window and eliminating parent-dir
/// symlink TOCTOU). Returns `true` if the entry was unlinked.
pub fn unlink_if_entry_id(remove: &Path, expected: EntryId) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;

        let Some(entry) = open_parent_dir(remove) else {
            return false;
        };
        let Some(st) = stat_entry_at(&entry) else {
            return false;
        };
        if st.is_dir || st.id != expected {
            return false;
        }
        unsafe { libc::unlinkat(entry.dirfd.as_raw_fd(), entry.name.as_ptr(), 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = (remove, expected);
        false
    }
}

/// Unlinks `remove` via its parent directory fd only if `keep` still exists on
/// the same mount as a distinct hard link to the same inode (`nlink >= 2`) and
/// `remove` matches `expected_remove` (when provided).
pub fn unlink_duplicate_hard_link(
    keep: &Path,
    remove: &Path,
    expected_remove: Option<EntryId>,
) -> bool {
    if keep == remove {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;

        let (Some(ke), Some(re)) = (open_parent_dir(keep), open_parent_dir(remove)) else {
            return false;
        };
        if !check_duplicate_hard_link_fds(&ke, &re, expected_remove) {
            return false;
        }
        unsafe { libc::unlinkat(re.dirfd.as_raw_fd(), re.name.as_ptr(), 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = (keep, remove, expected_remove);
        false
    }
}

/// Moves `from` to `to` without overwriting only if `from` still has `expected`
/// entry identity. Returns `Ok(true)` if moved, `Ok(false)` if `from` changed
/// or vanished, or `Err` on rename failure.
pub fn rename_noreplace_if_entry_id(
    from: &Path,
    to: &Path,
    expected: EntryId,
) -> io::Result<bool> {
    if entry_id(from) != Some(expected) {
        return Ok(false);
    }
    rename_noreplace(from, to)?;
    Ok(true)
}

/// Returns `true` when `a` and `b` refer to the exact same directory entry /
/// inode (`lstat` device + inode match on Unix).
pub fn same_inode(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let (Ok(ma), Ok(mb)) = (fs::symlink_metadata(a), fs::symlink_metadata(b)) else {
            return false;
        };
        ma.dev() == mb.dev() && ma.ino() == mb.ino()
    }
    #[cfg(not(unix))]
    {
        if a == b {
            return true;
        }
        matches!(
            (fs::canonicalize(a), fs::canonicalize(b)),
            (Ok(ca), Ok(cb)) if ca == cb
        )
    }
}

/// Returns `true` when `a` and `b` resolve to the same directory (following
/// symlinks to directories, e.g. `~/link_dir` and `~/real_dir`).
pub fn same_dir_id(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let (Ok(ma), Ok(mb)) = (fs::metadata(a), fs::metadata(b)) {
            return ma.is_dir() && mb.is_dir() && ma.dev() == mb.dev() && ma.ino() == mb.ino();
        }
    }
    a.components().eq(b.components())
}

/// Checks whether `from` (`lstat`) and the nearest existing ancestor of `to`
/// (`stat`) reside on the same filesystem (`st_dev`). Returns `None` if
/// metadata cannot be read or on non-Unix platforms.
pub fn same_device(from: &Path, to: &Path) -> Option<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let from_meta = fs::symlink_metadata(from).ok()?;
        let to_meta = nearest_existing_metadata(to)?;
        Some(from_meta.dev() == to_meta.dev())
    }
    #[cfg(not(unix))]
    {
        let _ = (from, to);
        None
    }
}

#[cfg(unix)]
fn nearest_existing_metadata(path: &Path) -> Option<fs::Metadata> {
    for ancestor in path.ancestors() {
        if let Ok(meta) = fs::metadata(ancestor) {
            return Some(meta);
        }
    }
    None
}

/// Resolves `path` canonically even when trailing components do not yet exist
/// by canonicalizing the nearest existing ancestor and re-appending the rest.
fn canonicalize_existing_prefix(path: &Path) -> Option<PathBuf> {
    let mut tail = Vec::new();
    let mut cur = path;
    loop {
        if let Ok(canon) = fs::canonicalize(cur) {
            let mut out = canon;
            for part in tail.into_iter().rev() {
                out.push(part);
            }
            return Some(out);
        }
        let name = cur.file_name()?;
        tail.push(name.to_os_string());
        cur = cur.parent()?;
    }
}

/// Returns `true` if `from` is a real directory (not a symlink to one) and
/// `to_dir` resolves to `from` itself or any descendant of `from`, including
/// across symlinked path prefixes.
pub fn is_dir_into_self(from: &Path, to_dir: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(from) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    let (Some(from_canon), Some(to_canon)) = (
        fs::canonicalize(from).ok(),
        canonicalize_existing_prefix(to_dir),
    ) else {
        return to_dir == from || to_dir.starts_with(from);
    };
    to_canon == from_canon || to_canon.starts_with(&from_canon)
}

/// Atomically renames `from` to `to` without ever overwriting an existing
/// destination entry (including dangling symlinks).
///
/// On Linux this invokes `renameat2(AT_FDCWD, from, AT_FDCWD, to, RENAME_NOREPLACE)`.
/// When the underlying filesystem or kernel rejects `RENAME_NOREPLACE`
/// (`EINVAL`, `ENOSYS`, or `EOPNOTSUPP` — e.g. FUSE/GVFS daemons without
/// `FUSE_RENAME2`, NFSv2/v3, CIFS/SMB without rename2, ecryptfs, UDF, HFS+,
/// JFS), it falls back to [`rename_noreplace_fallback`].
pub fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        match raw_renameat2_noreplace(from, to) {
            Ok(()) => Ok(()),
            Err(err) if is_noreplace_unsupported(&err) => rename_noreplace_fallback(from, to),
            Err(err) => Err(err),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        rename_noreplace_fallback(from, to)
    }
}

#[cfg(target_os = "linux")]
fn is_noreplace_unsupported(err: &io::Error) -> bool {
    matches!(
        err.raw_os_error(),
        Some(libc::EINVAL | libc::ENOSYS | libc::EOPNOTSUPP)
    )
}

#[cfg(target_os = "linux")]
fn raw_renameat2_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let from_c = CString::new(from.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "source path contains interior NUL byte",
        )
    })?;
    let to_c = CString::new(to.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination path contains interior NUL byte",
        )
    })?;

    let rc = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            from_c.as_ptr(),
            libc::AT_FDCWD,
            to_c.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(unix)]
fn raw_linkat_no_follow(from: &Path, to: &Path) -> io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let from_c = CString::new(from.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "source path contains interior NUL byte",
        )
    })?;
    let to_c = CString::new(to.as_os_str().as_bytes()).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "destination path contains interior NUL byte",
        )
    })?;

    // flags = 0: do not follow symlinks on Linux/POSIX.
    let rc = unsafe {
        libc::linkat(
            libc::AT_FDCWD,
            from_c.as_ptr(),
            libc::AT_FDCWD,
            to_c.as_ptr(),
            0,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Safe fallback for filesystems/kernels that do not support `RENAME_NOREPLACE`:
/// 1. `lstat(to)` refuses immediately with `EEXIST` if any entry (including a
///    dangling symlink) exists at `to`.
/// 2. For non-directories on Unix, tries `linkat(from, to, 0)` (which is atomic
///    and kernel-guaranteed to fail with `EEXIST` if `to` appears concurrently)
///    followed by `unlink(from)` (rolling back `to` if `unlink(from)` fails).
/// 3. For directories or filesystems without hard-link support (FAT/exFAT,
///    GVFS FUSE, SMB/CIFS, protected_hardlinks), re-checks `lstat(to)` and
///    performs `rename(from, to)`.
pub fn rename_noreplace_fallback(from: &Path, to: &Path) -> io::Result<()> {
    match fs::symlink_metadata(to) {
        Ok(_) => {
            #[cfg(unix)]
            return Err(io::Error::from_raw_os_error(libc::EEXIST));
            #[cfg(not(unix))]
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    let from_meta = fs::symlink_metadata(from)?;

    #[cfg(unix)]
    if !from_meta.is_dir() {
        match raw_linkat_no_follow(from, to) {
            Ok(()) => {
                if let Err(err) = fs::remove_file(from) {
                    // Only roll back `to` when `from` still exists on the same
                    // mount and points to the same inode as a distinct link;
                    // unlink via parent dirfd to shrink the check-to-unlink window.
                    if err.kind() != io::ErrorKind::NotFound {
                        let _ = unlink_duplicate_hard_link(from, to, None);
                    }
                    return Err(err);
                }
                return Ok(());
            }
            Err(err)
                if matches!(
                    err.raw_os_error(),
                    Some(
                        libc::EPERM
                            | libc::EOPNOTSUPP
                            | libc::ENOSYS
                            | libc::EINVAL
                            | libc::EMLINK
                            | libc::EACCES
                    )
                ) =>
            {
                // Filesystem does not support hard links (e.g. FAT/exFAT/GVFS/SMB)
                // or protected_hardlinks refused linking another user's file;
                // fall through to re-check + rename.
            }
            Err(err) => return Err(err),
        }
    }

    match fs::symlink_metadata(to) {
        Ok(_) => {
            #[cfg(unix)]
            return Err(io::Error::from_raw_os_error(libc::EEXIST));
            #[cfg(not(unix))]
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    fs::rename(from, to)
}

/// Checks whether renaming `from` to `to` is a case-only rename of the exact
/// same single-link entry on a case-insensitive filesystem (e.g. `foo.txt` ->
/// `Foo.txt` on vfat/exfat/ntfs3, where `RENAME_NOREPLACE` returns `EEXIST`).
pub fn is_case_only_same_file_rename(from: &Path, to: &Path) -> bool {
    if from == to {
        return false;
    }
    let (Some(fp), Some(tp), Some(fn_), Some(tn_)) = (
        from.parent(),
        to.parent(),
        from.file_name().and_then(|s| s.to_str()),
        to.file_name().and_then(|s| s.to_str()),
    ) else {
        return false;
    };
    if fp != tp || fn_ == tn_ || fn_.to_lowercase() != tn_.to_lowercase() {
        return false;
    }
    if !same_inode(from, to) {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::symlink_metadata(from).is_ok_and(|m| m.is_dir() || m.nlink() == 1)
    }
    #[cfg(not(unix))]
    {
        true
    }
}
