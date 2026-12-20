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

/// Platform entry identity (`lstat` device, inode, file type, size, mtime, and optional ctime on Unix).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntryId {
    pub dev: u64,
    pub ino: u64,
    pub file_type: u32,
    pub size: u64,
    pub mtime_sec: i64,
    pub mtime_nsec: i64,
    /// Optional change time `(tv_sec, tv_nsec)`. Checked when present so even
    /// an in-place edit that preserves both byte size and `mtime` is detected;
    /// cleared via [`Self::without_ctime`] on paths whose `ctime` is changed by
    /// our own subsequent `rename` / `hard_link` / multi-link `unlink`.
    pub ctime: Option<(i64, i64)>,
}

impl EntryId {
    /// Strict `(dev, ino)` match.
    pub const fn same_dev_ino(self, other: Self) -> bool {
        self.dev == other.dev && self.ino == other.ino
    }

    /// Returns `true` when this entry is a directory.
    pub const fn is_dir(self) -> bool {
        #[cfg(unix)]
        {
            self.file_type == libc::S_IFDIR
        }
        #[cfg(not(unix))]
        {
            false
        }
    }

    /// Returns a copy with `ctime` cleared (for entries whose `ctime` is
    /// legitimately changed by our own `rename`, `hard_link`, or sibling unlink).
    pub const fn without_ctime(mut self) -> Self {
        self.ctime = None;
        self
    }

    /// Returns a copy with `ctime` replaced (e.g. with the exact `ctime`
    /// observed immediately after our own `restore_backup_to_dest` rename).
    pub const fn with_ctime(mut self, ctime: Option<(i64, i64)>) -> Self {
        self.ctime = ctime;
        self
    }

    /// Strict identity + content-metadata match (`dev`, `ino`, `file_type`,
    /// `size`, `mtime` with nanoseconds, and `ctime` when recorded on both).
    /// Prevents rollback or source cleanup from ever deleting a file that was
    /// edited in place on the same inode.
    pub const fn same_exact_content(self, other: Self) -> bool {
        let ctime_ok = match (self.ctime, other.ctime) {
            (Some(a), Some(b)) => a.0 == b.0 && a.1 == b.1,
            _ => true,
        };
        self.same_dev_ino(other)
            && self.file_type == other.file_type
            && self.size == other.size
            && self.mtime_sec == other.mtime_sec
            && self.mtime_nsec == other.mtime_nsec
            && ctime_ok
    }

    /// Fallback metadata match (same device, file type, byte size, and mtime)
    /// used ONLY on unstable-inode filesystems (`vfat`/`exfat`) for this
    /// process's own `.cosmic-bak-<pid>-<seq>` backup filenames.
    pub const fn same_metadata_signature(self, other: Self) -> bool {
        self.dev == other.dev
            && self.file_type == other.file_type
            && self.size == other.size
            && self.mtime_sec == other.mtime_sec
            && self.mtime_nsec == other.mtime_nsec
    }
}

/// Linux `statfs::f_type` magic values for filesystems whose synthetic inode
/// numbers can change after inode-cache eviction (`vfat`/`msdos` and `exfat`).
pub const MSDOS_SUPER_MAGIC: u64 = 0x4d44;
pub const EXFAT_SUPER_MAGIC: u64 = 0x2011_bab0;

/// FAT (`vfat`/`msdos`) stores mtime at 2-second granularity, and Linux keeps
/// `ctime` identical to that truncated mtime (measured on kernel 7.3.9: an
/// in-place rewrite in the same window keeps ino, mtime AND ctime). Any source
/// file whose mtime falls within `[read_started_sec - 2, +inf)` could therefore
/// have been edited after we started reading it without any metadata change.
pub const VFAT_MTIME_WINDOW_SECS: i64 = 2;

pub const fn is_unstable_inode_magic(fs_magic: u64) -> bool {
    fs_magic == MSDOS_SUPER_MAGIC || fs_magic == EXFAT_SUPER_MAGIC
}

/// Source identity and optional content digest captured while reading `from`
/// so post-copy move cleanup never deletes an edited source file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceCheck {
    pub id: EntryId,
    /// SHA-256 digest of the bytes read from `from`, populated ONLY when moving
    /// from a `vfat` filesystem (zero cost on all other mounts and on Copy).
    pub content_sha256: Option<[u8; 32]>,
    /// Wall-clock Unix seconds (rounded down) right before reading `from`
    /// started, used to detect `vfat`'s 2-second mtime quantization window:
    /// any edit made after this instant has `mtime >= read_started_sec - 2`.
    pub read_started_sec: Option<i64>,
}

impl SourceCheck {
    pub const fn from_id(id: EntryId) -> Self {
        Self {
            id,
            content_sha256: None,
            read_started_sec: None,
        }
    }
}

/// Validates a short ASCII alphanumeric extension body (1..=16 bytes, no dots)
/// preserved after `.cosmic-bak-<pid>-<seq>` (e.g. `jpg` in `IMG_0228.cosmic-bak-123-0.jpg`).
pub(crate) fn is_valid_backup_ext_body(ext_body: &[u8]) -> bool {
    !ext_body.is_empty()
        && ext_body.len() <= 16
        && ext_body.iter().all(|b| b.is_ascii_alphanumeric())
}

/// Returns `true` when `name` contains `.cosmic-bak-<this_pid>-<digits>`
/// either at the end (`README.cosmic-bak-<pid>-<seq>`) or immediately before a
/// preserved extension (`IMG_0228.cosmic-bak-<pid>-<seq>.jpg`).
pub fn is_own_backup_name(name: &std::ffi::OsStr) -> bool {
    let marker = format!(".cosmic-bak-{}-", std::process::id());
    #[cfg(unix)]
    let bytes = {
        use std::os::unix::ffi::OsStrExt;
        name.as_bytes()
    };
    #[cfg(not(unix))]
    let owned = name.to_string_lossy();
    #[cfg(not(unix))]
    let bytes = owned.as_bytes();

    let needle = marker.as_bytes();
    let Some(pos) = bytes
        .windows(needle.len())
        .rposition(|window| window == needle)
    else {
        return false;
    };
    let tail = &bytes[pos + needle.len()..];
    match tail.iter().position(|&b| b == b'.') {
        None => !tail.is_empty() && tail.iter().all(|b| b.is_ascii_digit()),
        Some(dot) => {
            let seq = &tail[..dot];
            let ext_body = &tail[dot + 1..];
            !seq.is_empty()
                && seq.iter().all(|b| b.is_ascii_digit())
                && is_valid_backup_ext_body(ext_body)
        }
    }
}

/// Checks whether a source entry being cleaned up after a cross-device move
/// still matches `expected` by metadata:
/// - when the inode is UNCHANGED (`same_dev_ino`), always require strict
///   `same_exact_content` (including `ctime` when recorded);
/// - ONLY when the inode CHANGED on an unstable-inode filesystem (`vfat`/`exfat`)
///   allow matching `(dev, file_type, size, mtime)`.
///
/// On `vfat` metadata alone cannot see a same-size edit inside the 2-second
/// window (not even with the same inode, since `ctime == mtime` there):
/// callers must also apply `vfat_needs_content_check`.
pub const fn entry_matches_source(
    actual: EntryId,
    expected: EntryId,
    unstable_inode_fs: bool,
) -> bool {
    if actual.same_dev_ino(expected) {
        return actual.same_exact_content(expected);
    }
    unstable_inode_fs && actual.same_metadata_signature(expected)
}

/// Returns `true` when a `vfat` regular source file (same inode or not) has an
/// mtime inside (or after) the 2-second FAT window that began when reading it
/// started, and therefore must match the copy-time SHA-256 before unlinking.
/// Files saved earlier than that cannot hide a later edit behind an unchanged
/// mtime and skip the read-back.
pub const fn vfat_needs_content_check(
    actual: EntryId,
    read_started_sec: Option<i64>,
    is_vfat: bool,
) -> bool {
    if !is_vfat {
        return false;
    }
    #[cfg(unix)]
    if actual.file_type != libc::S_IFREG {
        return false;
    }
    match read_started_sec {
        Some(t) => actual.mtime_sec >= t.saturating_sub(VFAT_MTIME_WINDOW_SECS),
        None => true,
    }
}

/// Checks whether an operation-private backup entry still matches `expected`:
/// exact `(dev, ino, file_type, size, mtime)` everywhere, plus
/// `(dev, file_type, size, mtime)` on `vfat`/`exfat` when the filename belongs
/// to this process's `.cosmic-bak-<pid>-<seq>`.
pub const fn entry_matches_backup(
    actual: EntryId,
    expected: EntryId,
    unstable_inode_fs: bool,
    own_backup_name: bool,
) -> bool {
    if actual.same_dev_ino(expected) && actual.same_metadata_signature(expected) {
        return true;
    }
    unstable_inode_fs && own_backup_name && actual.same_metadata_signature(expected)
}

/// Reads the entry identity and metadata signature of `path` without following symlinks.
pub fn entry_id(path: &Path) -> Option<EntryId> {
    entry_id_and_nlink(path).map(|(id, _)| id)
}

/// Reads `(EntryId, nlink)` of `path` without following symlinks.
pub fn entry_id_and_nlink(path: &Path) -> Option<(EntryId, u64)> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = fs::symlink_metadata(path).ok()?;
        Some((
            EntryId {
                dev: meta.dev(),
                ino: meta.ino(),
                file_type: meta.mode() & libc::S_IFMT,
                size: meta.size(),
                mtime_sec: meta.mtime(),
                mtime_nsec: meta.mtime_nsec(),
                ctime: Some((meta.ctime(), meta.ctime_nsec())),
            },
            meta.nlink(),
        ))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Reads `(EntryId, nlink)` directly from an already-open Unix file descriptor
/// via `fstat`, immune to concurrent path swaps.
#[cfg(unix)]
pub fn entry_id_from_fd(fd: std::os::unix::io::RawFd) -> Option<(EntryId, u64)> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(fd, &mut st) } != 0 {
        return None;
    }
    Some((
        EntryId {
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
            file_type: (st.st_mode & libc::S_IFMT) as u32,
            size: st.st_size as u64,
            mtime_sec: st.st_mtime as i64,
            mtime_nsec: st.st_mtime_nsec as i64,
            ctime: Some((st.st_ctime as i64, st.st_ctime_nsec as i64)),
        },
        st.st_nlink as u64,
    ))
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
fn dirfd_id(dirfd: std::os::unix::io::RawFd) -> Option<(u64, u64)> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstat(dirfd, &mut st) } != 0 {
        return None;
    }
    Some((st.st_dev as u64, st.st_ino as u64))
}

#[cfg(unix)]
fn dirfd_has_unstable_inodes(dirfd: std::os::unix::io::RawFd) -> bool {
    #[cfg(target_os = "linux")]
    {
        let mut stfs: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatfs(dirfd, &mut stfs) } != 0 {
            return false;
        }
        is_unstable_inode_magic(stfs.f_type as u64)
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = dirfd;
        false
    }
}

/// Returns `true` when `fd` resides on a `vfat`/`msdos` filesystem (2-second
/// mtime granularity). Returns `false` for `exfat` and all other mounts.
#[cfg(unix)]
pub fn fd_is_vfat(fd: std::os::unix::io::RawFd) -> bool {
    #[cfg(target_os = "linux")]
    {
        let mut stfs: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstatfs(fd, &mut stfs) } != 0 {
            return false;
        }
        stfs.f_type as u64 == MSDOS_SUPER_MAGIC
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = fd;
        false
    }
}

#[cfg(unix)]
fn verify_entry_sha256_at(
    entry: &DirEntry,
    expected_stat: EntryId,
    expected_hash: [u8; 32],
) -> bool {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    use std::os::unix::io::{AsRawFd, FromRawFd, OwnedFd};

    let fd = unsafe {
        libc::openat(
            entry.dirfd.as_raw_fd(),
            entry.name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return false;
    }
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    let Some((fd_id, _)) = entry_id_from_fd(owned.as_raw_fd()) else {
        return false;
    };
    if !fd_id.same_dev_ino(expected_stat) || !fd_id.same_metadata_signature(expected_stat) {
        return false;
    }
    let mut file = fs::File::from(owned);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                total = total.saturating_add(n as u64);
                if total > expected_stat.size {
                    return false;
                }
                hasher.update(&buf[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return false,
        }
    }
    if total != expected_stat.size {
        return false;
    }
    let digest: [u8; 32] = hasher.finalize().into();
    digest == expected_hash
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
            let file_type = u32::from(stx.stx_mode) & libc::S_IFMT;
            let is_dir = file_type == libc::S_IFDIR;
            let mnt_id = ((stx.stx_mask & libc::STATX_MNT_ID) != 0).then_some(stx.stx_mnt_id);
            return Some(EntryStat {
                id: EntryId {
                    dev,
                    ino: stx.stx_ino,
                    file_type,
                    size: stx.stx_size,
                    mtime_sec: stx.stx_mtime.tv_sec,
                    mtime_nsec: i64::from(stx.stx_mtime.tv_nsec),
                    ctime: Some((stx.stx_ctime.tv_sec, i64::from(stx.stx_ctime.tv_nsec))),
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
    let file_type = (st.st_mode & libc::S_IFMT) as u32;
    let is_dir = file_type == libc::S_IFDIR;
    Some(EntryStat {
        id: EntryId {
            dev: st.st_dev as u64,
            ino: st.st_ino as u64,
            file_type,
            size: st.st_size as u64,
            mtime_sec: st.st_mtime as i64,
            mtime_nsec: st.st_mtime_nsec as i64,
            ctime: Some((st.st_ctime as i64, st.st_ctime_nsec as i64)),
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
    if !ks.id.same_dev_ino(rs.id) || rs.nlink < 2 {
        return false;
    }
    if let Some(exp) = expected_rem
        && !rs.id.same_exact_content(exp)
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

/// Unlinks `remove` via its parent directory fd only if it still matches
/// `expected` by strict `(dev, ino, file_type, size, mtime, ctime?)` identity
/// (never deleting an entry that was edited in place on the same inode or
/// swapped by a concurrent writer). Returns `true` if the entry was unlinked.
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
        if st.is_dir || !st.id.same_exact_content(expected) {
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

/// Unlinks a moved source entry via its parent directory fd if it still
/// matches `expected`:
/// - when the inode is unchanged, strictly by `same_exact_content` (including `ctime`);
/// - when the inode changed on `vfat`/`exfat` (`fstatfs` or `assume_unstable_inodes`),
///   by matching `(dev, file_type, size, mtime)`;
/// - on `vfat`, with the same inode or not, whenever `mtime` falls within 2 s
///   before reading started (or after it), also by verifying the content against
///   the SHA-256 digest computed during the copy (missing digest or unreadable
///   file: kept).
pub fn unlink_source_if_matches(
    remove: &Path,
    expected: SourceCheck,
    assume_unstable_inodes: bool,
) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;

        let Some(entry) = open_parent_dir(remove) else {
            return false;
        };
        let Some(st) = stat_entry_at(&entry) else {
            return false;
        };
        if st.is_dir {
            return false;
        }
        let unstable =
            assume_unstable_inodes || dirfd_has_unstable_inodes(entry.dirfd.as_raw_fd());
        let is_vfat = assume_unstable_inodes || fd_is_vfat(entry.dirfd.as_raw_fd());
        if !entry_matches_source(st.id, expected.id, unstable) {
            return false;
        }
        if vfat_needs_content_check(st.id, expected.read_started_sec, is_vfat) {
            let Some(expected_hash) = expected.content_sha256 else {
                return false;
            };
            if !verify_entry_sha256_at(&entry, st.id, expected_hash) {
                return false;
            }
        }
        unsafe { libc::unlinkat(entry.dirfd.as_raw_fd(), entry.name.as_ptr(), 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = (remove, expected, assume_unstable_inodes);
        false
    }
}

/// Unlinks an operation-private `.cosmic-bak-<pid>-<seq>` backup via its parent
/// directory fd if it matches `expected` strictly by `(dev, ino)`, or — on
/// unstable-inode filesystems (`vfat`/`exfat` via `fstatfs`, or when
/// `assume_unstable_inodes` is set by tests) — by matching `(dev, file_type,
/// size, mtime)`.
pub fn unlink_backup_if_matches(
    backup: &Path,
    expected: EntryId,
    assume_unstable_inodes: bool,
) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;

        let Some(entry) = open_parent_dir(backup) else {
            return false;
        };
        let Some(st) = stat_entry_at(&entry) else {
            return false;
        };
        if st.is_dir {
            return false;
        }
        let unstable = assume_unstable_inodes || dirfd_has_unstable_inodes(entry.dirfd.as_raw_fd());
        let own_backup = backup.file_name().is_some_and(is_own_backup_name);
        if !entry_matches_backup(st.id, expected, unstable, own_backup) {
            return false;
        }
        unsafe { libc::unlinkat(entry.dirfd.as_raw_fd(), entry.name.as_ptr(), 0) == 0 }
    }
    #[cfg(not(unix))]
    {
        let _ = (backup, expected, assume_unstable_inodes);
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

/// Moves `from` to `to` without overwriting only if `from` still matches
/// `expected`:
/// - for directories: strict `(dev, ino, file_type)` so a quick-moved folder
///   returns intact together with any edits made inside it;
/// - for non-directories: strict `same_exact_content` (`dev`, `ino`,
///   `file_type`, `size`, `mtime`, and `ctime?`) so an in-place edited file is
///   never silently moved away from under the editor.
/// Returns `Ok(true)` if moved, `Ok(false)` if `from` changed or vanished, or
/// `Err` on rename failure.
pub fn rename_noreplace_if_entry_id(
    from: &Path,
    to: &Path,
    expected: EntryId,
) -> io::Result<bool> {
    let matches = entry_id(from).is_some_and(|actual| {
        if expected.is_dir() {
            actual.same_dev_ino(expected) && actual.file_type == expected.file_type
        } else {
            actual.same_exact_content(expected)
        }
    });
    if !matches {
        return Ok(false);
    }
    rename_noreplace(from, to)?;
    Ok(true)
}

/// Restores an operation-private `.cosmic-bak-<pid>-<seq>` backup to `to`
/// without overwriting, verifying strict `(dev, ino)` or — on `vfat`/`exfat`
/// (`fstatfs`, or when `assume_unstable_inodes` is set by tests) — matching
/// `(dev, file_type, size, mtime)`.
pub fn rename_noreplace_backup_if_matches(
    backup: &Path,
    to: &Path,
    expected: EntryId,
    assume_unstable_inodes: bool,
) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;

        let Some(entry) = open_parent_dir(backup) else {
            return Ok(false);
        };
        let Some(st) = stat_entry_at(&entry) else {
            return Ok(false);
        };
        let unstable = assume_unstable_inodes || dirfd_has_unstable_inodes(entry.dirfd.as_raw_fd());
        let own_backup = backup.file_name().is_some_and(is_own_backup_name);
        if !entry_matches_backup(st.id, expected, unstable, own_backup) {
            return Ok(false);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (expected, assume_unstable_inodes);
    }
    rename_noreplace(backup, to)?;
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

/// Linux `statfs::f_type` magic values for removable, FUSE, or network
/// filesystems that should always use chunked writeback on large copies.
pub const NTFS3_SUPER_MAGIC: u64 = 0x7366_746e;
pub const FUSE_SUPER_MAGIC: u64 = 0x6573_5546;
pub const CIFS_SUPER_MAGIC: u64 = 0xff53_4d42;
pub const SMB2_SUPER_MAGIC: u64 = 0xfe53_4d42;
pub const NFS_SUPER_MAGIC: u64 = 0x6969;
pub const UDF_SUPER_MAGIC: u64 = 0x1501_3346;
pub const ISOFS_SUPER_MAGIC: u64 = 0x9660;

/// Returns `true` for filesystem types that are typically removable, slow,
/// FUSE-backed, or networked and should always sync large copies in chunks.
pub const fn is_always_chunk_fs_magic(fs_magic: u64) -> bool {
    matches!(
        fs_magic,
        MSDOS_SUPER_MAGIC
            | EXFAT_SUPER_MAGIC
            | NTFS3_SUPER_MAGIC
            | FUSE_SUPER_MAGIC
            | CIFS_SUPER_MAGIC
            | SMB2_SUPER_MAGIC
            | NFS_SUPER_MAGIC
            | UDF_SUPER_MAGIC
            | ISOFS_SUPER_MAGIC
    )
}

/// Sustained writeback throughput threshold (150 MiB/s) above which a
/// non-removable local filesystem is classified as a fast NVMe/SSD and skips
/// mid-copy chunk waits so 4 GB copies stay within <= 3% of baseline.
pub const FAST_DISK_THRESHOLD_BPS: u64 = 150 * 1024 * 1024;

/// Returns `true` when flushing `bytes` took `elapsed` at or above
/// [`FAST_DISK_THRESHOLD_BPS`].
pub const fn is_fast_chunk_sync(bytes: u64, elapsed: std::time::Duration) -> bool {
    let nanos = elapsed.as_nanos();
    if nanos == 0 {
        return true;
    }
    (bytes as u128).saturating_mul(1_000_000_000)
        >= (FAST_DISK_THRESHOLD_BPS as u128).saturating_mul(nanos)
}

/// Policy deciding whether large streaming copies to a destination device use
/// 32 MiB chunked writeback or native OS writeback.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevSyncPolicy {
    /// Always use 32 MiB chunked sync (removable/USB/MMC media, FAT/exFAT/NTFS/FUSE/network FS,
    /// or a local drive whose measured chunk writeback fell below `FAST_DISK_THRESHOLD_BPS`).
    AlwaysChunk,
    /// Fast non-removable local disk (`ext4`/`btrfs`/`xfs` on NVMe/SSD): skip mid-copy waits.
    Fast,
    /// Not yet measured: probe the first 2 chunks (~64 MiB); promote to `Fast` if sustained
    /// writeback reaches `FAST_DISK_THRESHOLD_BPS`, otherwise lock to `AlwaysChunk`.
    Probe,
}

/// Linux `dev_t` major/minor extraction matching `<bits/sysmacros.h>`.
#[cfg(target_os = "linux")]
pub const fn dev_major(dev: u64) -> u32 {
    (((dev & 0x0000_0000_000f_ff00) >> 8) | ((dev & 0xffff_f000_0000_0000) >> 32)) as u32
}

#[cfg(target_os = "linux")]
pub const fn dev_minor(dev: u64) -> u32 {
    ((dev & 0x0000_0000_0000_00ff) | ((dev & 0x0000_0fff_fff0_0000) >> 12)) as u32
}

/// Returns `true` when a canonicalized `/sys/devices/...` block device path
/// sits on a USB or MMC/SD bus (covers USB flash drives, SD cards, and external
/// USB enclosures that report `removable == 0` in SCSI inquiry).
pub fn is_removable_sysfs_realpath(real: &Path) -> bool {
    real.components().any(|c| {
        let Some(s) = c.as_os_str().to_str() else {
            return false;
        };
        s.starts_with("usb") || s.starts_with("mmc")
    })
}

/// Parses `/proc/self/mountinfo` content to find the `/dev/...` mount source
/// backing `major:minor` (needed for anonymous superblocks such as `btrfs`
/// where `st_dev` is `0:<minor>`).
pub fn parse_mountinfo_device_for_dev(mountinfo: &str, major: u32, minor: u32) -> Option<String> {
    let needle = format!("{major}:{minor}");
    for line in mountinfo.lines() {
        let mut fields = line.split(' ');
        let Some(_mnt_id) = fields.next() else { continue };
        let Some(_parent_id) = fields.next() else { continue };
        let Some(dev) = fields.next() else { continue };
        if dev != needle {
            continue;
        }
        let mut found_sep = false;
        for f in &mut fields {
            if f == "-" {
                found_sep = true;
                break;
            }
        }
        if !found_sep {
            continue;
        }
        let Some(_fs_type) = fields.next() else { continue };
        let Some(source) = fields.next() else { continue };
        if source.starts_with("/dev/") {
            return Some(source.replace("\\040", " "));
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn sysfs_block_dir_is_removable(block_dir: &Path, depth: u8) -> bool {
    let real = fs::canonicalize(block_dir).unwrap_or_else(|_| block_dir.to_path_buf());
    if is_removable_sysfs_realpath(&real) {
        return true;
    }
    let read_rem = |p: PathBuf| {
        fs::read_to_string(p)
            .ok()
            .is_some_and(|s| s.trim() == "1")
    };
    if read_rem(real.join("removable"))
        || real.parent().is_some_and(|p| read_rem(p.join("removable")))
    {
        return true;
    }
    if depth > 0
        && let Ok(entries) = fs::read_dir(real.join("slaves"))
    {
        for entry in entries.flatten() {
            if sysfs_block_dir_is_removable(&entry.path(), depth - 1) {
                return true;
            }
        }
    }
    false
}

/// Determines the initial chunk-sync policy for the destination file's
/// filesystem and backing block device (called at most once per `st_dev` per
/// copy operation).
#[cfg(target_os = "linux")]
pub fn initial_dev_sync_policy_for_fd(fd: std::os::unix::io::RawFd, st_dev: u64) -> DevSyncPolicy {
    use std::os::unix::fs::MetadataExt;

    let mut stfs: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatfs(fd, &mut stfs) } == 0
        && is_always_chunk_fs_magic(stfs.f_type as u64)
    {
        return DevSyncPolicy::AlwaysChunk;
    }

    let (mut maj, mut min) = (dev_major(st_dev), dev_minor(st_dev));
    if maj == 0
        && let Ok(mountinfo) = fs::read_to_string("/proc/self/mountinfo")
        && let Some(source) = parse_mountinfo_device_for_dev(&mountinfo, maj, min)
        && let Ok(meta) = fs::metadata(&source)
    {
        let rdev = meta.rdev();
        maj = dev_major(rdev);
        min = dev_minor(rdev);
    }

    if maj != 0 {
        let sys_path = PathBuf::from(format!("/sys/dev/block/{maj}:{min}"));
        if sysfs_block_dir_is_removable(&sys_path, 4) {
            return DevSyncPolicy::AlwaysChunk;
        }
    }

    DevSyncPolicy::Probe
}

#[cfg(not(target_os = "linux"))]
pub fn initial_dev_sync_policy_for_fd(_fd: i32, _st_dev: u64) -> DevSyncPolicy {
    DevSyncPolicy::Probe
}
