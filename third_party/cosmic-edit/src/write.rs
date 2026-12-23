// SPDX-License-Identifier: GPL-3.0-only

//! Writing a file so that what it had is there, whole, until what it will
//! have is: a full disk, or a process killed half way, takes nothing away.
//!
//! The text goes to a new file in the same folder, which takes the place of
//! the other once it is on the disk. The owner, the permissions, the ACL and
//! the attributes go along, and a link still leads to it. A file of more than
//! one name, or that no other can take the place of (its folder is not ours,
//! something is mounted on it), is written where it is, with a copy of what it
//! had kept meanwhile ([`kept`] finds the one a crash left).
//!
//! Only a file that may not be written itself asks for a password, and only
//! where nobody but the administrator could change what is written meanwhile.

use std::{
    ffi::{OsStr, OsString},
    fmt,
    fs::{self, File, Metadata, OpenOptions},
    io::{self, Read, Seek, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        },
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use rustix::fs::{
    AtFlags, CWD, FallocateFlags, FlockOperation, Gid, IFlags, Mode, OFlags, Uid, XattrFlags,
    fallocate, fchmod, fchown, fgetxattr, flistxattr, flock, fremovexattr, fsetxattr, fstatvfs,
    ioctl_getflags, ioctl_setflags, linkat, open,
};

/// Why a text is not written where the system itself would say nothing of it.
#[derive(Debug)]
pub enum Refusal {
    /// Another program wrote the file as it was being saved.
    Changed,
    /// A pipe, a socket or a device.
    Special,
    /// It may be written and not read: nothing of it could be kept.
    Unreadable,
    /// Only the administrator may write it, and others may change its folder.
    Shared,
    /// Another is being written there, or in the same folder, and does not get
    /// done.
    Busy,
    /// It is not whole, and what it had is in this file.
    Kept(PathBuf),
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Changed => write!(f, "another program changed it meanwhile"),
            Self::Special => write!(f, "it’s a pipe or a device, not a file"),
            Self::Unreadable => write!(f, "it can’t be read, so what it has couldn’t be kept"),
            Self::Shared => write!(f, "only the administrator may write it, and it has other names or isn’t in a folder of the system"),
            Self::Busy => write!(f, "something else is still being saved there"),
            Self::Kept(copy) => write!(f, "it’s only partly written. What it had is in {}", copy.display()),
        }
    }
}

impl std::error::Error for Refusal {}

impl From<Refusal> for io::Error {
    fn from(refusal: Refusal) -> Self {
        Self::other(refusal)
    }
}

/// The refusal `err` stands for, if one.
pub fn refusal(err: &io::Error) -> Option<&Refusal> {
    err.get_ref()?.downcast_ref()
}

/// Puts `text` in `path`; what was written is where the links of it lead, and
/// as is said. On an error what was there is there still.
pub fn write(path: &Path, text: &[u8]) -> io::Result<(PathBuf, Metadata)> {
    let path = target(path)?;
    let meta = match write_as_user(&path, text) {
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            let old = safe_as_root(&path)?;
            log::warn!("Permission denied. Attempting to save with pkexec.");
            let mut pkexec = Command::new("pkexec");
            pkexec.arg("/bin/sh");
            write_elevated(pkexec, &path, old.as_ref(), text)?;
            fs::symlink_metadata(&path)?
        }
        done => done?,
    };
    Ok((path, meta))
}

fn write_as_user(path: &Path, text: &[u8]) -> io::Result<Metadata> {
    let Some(meta) = plain(path)? else {
        return replace(path, None, text, true)?.ok_or_else(|| io::ErrorKind::PermissionDenied.into());
    };
    // Opened to be written, and left as it is: whether it may be is asked of
    // the file itself, as putting another in its place asks only the folder.
    // Never through a link or waiting for a pipe that took its place.
    let flags = (OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32;
    let open = |read| OpenOptions::new().read(read).write(true).custom_flags(flags).open(path);
    let (old, readable) = match open(true) {
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => (open(false)?, false),
        old => (old?, true),
    };
    let now = old.metadata()?;
    if !same(&meta, &now) {
        return Err(Refusal::Changed.into());
    }
    if meta.nlink() == 1
        && let Some(meta) = replace(path, Some((&old, &meta)), text, true)?
    {
        return Ok(meta);
    }
    // It may be written: whatever the folder says, no password is asked for.
    if !readable {
        return Err(Refusal::Unreadable.into());
    }
    write_in_place(path, (&old, &meta), text)?;
    old.metadata()
}

/// What is said of the file at `path`, if there is one.
fn plain(path: &Path) -> io::Result<Option<Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(meta)),
        Ok(meta) if meta.is_dir() => Err(io::ErrorKind::IsADirectory.into()),
        Ok(_) => Err(Refusal::Special.into()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

/// Whether nothing was written between the two.
fn same(a: &Metadata, b: &Metadata) -> bool {
    let of = |m: &Metadata| (m.dev(), m.ino(), m.len(), m.mtime(), m.mtime_nsec());
    of(a) == of(b)
}

/// Where the links lead, to a file that may not be there yet.
pub fn target(path: &Path) -> io::Result<PathBuf> {
    let mut path = path.to_path_buf();
    for _ in 0..40 {
        match fs::read_link(&path) {
            Ok(to) => path = path.parent().unwrap_or(Path::new("")).join(to),
            Err(_) => {
                let (Some(folder), Some(name)) = (path.parent(), path.file_name()) else {
                    return Err(io::ErrorKind::IsADirectory.into());
                };
                let folder = if folder.as_os_str().is_empty() { Path::new(".") } else { folder };
                return Ok(fs::canonicalize(folder)?.join(name));
            }
        }
    }
    Err(io::Error::from_raw_os_error(rustix::io::Errno::LOOP.raw_os_error()))
}

/// Syncthing passes over files of this name, and takes away the old ones.
const TEMPORARY: &str = ".syncthing.lume-edit.";
/// And then this, where a file cannot be made without a name.
const NAMED: &str = "n-";

/// A name nobody else takes, here or in another process.
fn unique() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let time = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_nanos());
    format!("{time:x}-{:x}-{:x}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))
}

/// Takes away the new files that who made them left behind in the folder of
/// `path`, killed at the wrong moment. Those being written are locked.
pub fn tidy(path: &Path) {
    for entry in path.parent().and_then(|folder| fs::read_dir(folder).ok()).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let Some(name) = name.as_bytes().strip_prefix(TEMPORARY.as_bytes()) else { continue };
        let Ok(file) = File::open(entry.path()) else { continue };
        // Some had their name before they were locked.
        let age = || file.metadata().ok()?.modified().ok()?.elapsed().ok();
        if name.starts_with(NAMED.as_bytes()) && age().is_none_or(|age| age < Duration::from_secs(5)) {
            continue;
        }
        if name.ends_with(b".tmp") && flock(&file, FlockOperation::NonBlockingLockExclusive).is_ok() {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Takes a file away when it goes, unless it was moved by then.
struct Named(PathBuf);

impl Drop for Named {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Until it is dropped, no other of us puts a file in `folder`, here, in another
/// process or as root: of two that wait for the same disk, each would find the
/// file as it was, and the last one would win unasked. Where folders cannot be
/// locked, or not be read, it is as if none were there.
fn one_at_a_time(folder: &Path) -> io::Result<Option<File>> {
    let Ok(lock) = File::open(folder) else { return Ok(None) };
    Ok(lock_within(&lock, PATIENCE)?.then_some(lock))
}

/// How long to wait for another to get done.
const PATIENCE: Duration = Duration::from_secs(60);

/// Whether `file` is locked, for as long as it is open. An error if another
/// holds it for longer than `patience`.
fn lock_within(file: &File, patience: Duration) -> io::Result<bool> {
    let since = Instant::now();
    loop {
        match flock(file, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(true),
            Err(rustix::io::Errno::WOULDBLOCK) if since.elapsed() < patience => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(rustix::io::Errno::WOULDBLOCK) => return Err(Refusal::Busy.into()),
            Err(_) => return Ok(false),
        }
    }
}

/// Puts a new file in the place of `old`. None, with nothing done, if there is
/// an old one and no other can take its place.
fn replace(path: &Path, old: Option<(&File, &Metadata)>, text: &[u8], unnamed: bool) -> io::Result<Option<Metadata>> {
    let folder = path.parent().unwrap_or(Path::new("/"));
    let in_place = |what: &str, err: io::Error| match old {
        Some(_) => {
            log::info!("{path:?} is written where it is, {what}: {err}");
            Ok(None)
        }
        None => Err(err),
    };
    let name = |kind| folder.join(format!("{TEMPORARY}{kind}{}.tmp", unique()));
    // Without a name, nothing is left of it when the process is killed. Not
    // every file system has these.
    let mode = Mode::from_raw_mode(if old.is_some() { 0o600 } else { 0o666 });
    let flags = OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC;
    let new = if unnamed { open(folder, flags, mode).ok().map(File::from) } else { None };
    let (new, mut named) = match new {
        Some(new) => (new, None),
        None => {
            let name = name(NAMED);
            match OpenOptions::new().write(true).read(true).create_new(true).mode(mode.as_raw_mode()).open(&name) {
                Ok(new) => (new, Some(Named(name))),
                Err(err) => return in_place("no other can be made", err),
            }
        }
    };
    let _ = flock(&new, FlockOperation::LockExclusive);
    if let Some((old, _)) = old {
        keep_flags(&new, old);
    }
    (&new).write_all(text)?;
    if let Some((old, meta)) = old
        && let Err(err) = make_like(&new, old, meta)
    {
        return in_place("another cannot be like it", err);
    }
    new.sync_all()?;
    if named.is_none() {
        let name = name("");
        let unnamed = format!("/proc/self/fd/{}", new.as_raw_fd());
        if linkat(CWD, unnamed.as_str(), CWD, &name, AtFlags::SYMLINK_FOLLOW).is_err() {
            return replace(path, old, text, false);
        }
        named = Some(Named(name));
    }
    let _one = one_at_a_time(folder)?;
    let unchanged = match (plain(path)?, old) {
        (None, None) => true,
        (Some(now), Some((_, meta))) => same(&now, meta),
        _ => false,
    };
    if !unchanged {
        return Err(Refusal::Changed.into());
    }
    if let Some(name) = named {
        if let Err(err) = fs::rename(&name.0, path) {
            return in_place("no other can take its place", err);
        }
        std::mem::forget(name);
    }
    // It is there; that it stays after a power cut is up to the folder.
    let _ = File::open(folder).and_then(|folder| folder.sync_all());
    tidy(path);
    new.metadata().map(Some)
}

/// The file system's own flags that say how a file is kept: they count for
/// what is written after them.
fn keep_flags(new: &File, old: &File) {
    let kept = IFlags::COMPRESSED | IFlags::NOCOW | IFlags::NODUMP | IFlags::NOATIME | IFlags::SYNC;
    if let (Ok(from), Ok(to)) = (ioctl_getflags(old), ioctl_getflags(new))
        && (from ^ to).intersects(kept)
    {
        let _ = ioctl_setflags(new, (to - kept) | (from & kept));
    }
}

/// Gives `new` all that `old` has but what is in it, and the bits that run a
/// program as its owner: another text is another program.
fn make_like(new: &File, old: &File, meta: &Metadata) -> io::Result<()> {
    let ours = new.metadata()?;
    if (ours.uid(), ours.gid()) != (meta.uid(), meta.gid()) {
        fchown(new, Some(Uid::from_raw(meta.uid())), Some(Gid::from_raw(meta.gid())))?;
    }
    let attributes = attributes(old)?;
    // The folder may give new files an ACL the old one does not have.
    for (name, _) in self::attributes(new)? {
        if !attributes.iter().any(|(kept, _)| *kept == name) {
            match fremovexattr(new, name.as_os_str()) {
                Err(err) if name.to_string_lossy().starts_with("system.") => return Err(err.into()),
                _ => {}
            }
        }
    }
    fchmod(new, Mode::from_raw_mode(meta.mode() & 0o1777))?;
    for (name, value) in attributes {
        // Writing to a file takes its capabilities away, in any case.
        if name == "security.capability" {
            continue;
        }
        if fgetxattr_all(new, &name).is_ok_and(|ours| ours == value) {
            continue;
        }
        fsetxattr(new, name.as_os_str(), &value, XattrFlags::empty())?;
    }
    Ok(())
}

fn attributes(file: &File) -> io::Result<Vec<(OsString, Vec<u8>)>> {
    let mut names = vec![0; 64 * 1024];
    let len = match flistxattr(file, &mut names[..]) {
        Ok(len) => len,
        Err(rustix::io::Errno::NOTSUP) => 0,
        Err(err) => return Err(err.into()),
    };
    names[..len]
        .split(|&b| b == 0)
        .filter(|name| !name.is_empty())
        .map(|name| {
            let name = OsString::from_vec(name.to_vec());
            let value = fgetxattr_all(file, &name)?;
            Ok((name, value))
        })
        .collect()
}

fn fgetxattr_all(file: &File, name: &OsStr) -> io::Result<Vec<u8>> {
    let mut value = vec![0; 64 * 1024];
    let len = fgetxattr(file, name, &mut value[..])?;
    value.truncate(len);
    Ok(value)
}

/// Writes over what `file` has. Nothing is touched before there is room for
/// all of it and a copy of what was there is on the disk; that is put back if
/// it fails, and stays if even that does, or the process is killed half way.
fn write_in_place(path: &Path, (file, was): (&File, &Metadata), text: &[u8]) -> io::Result<()> {
    // Another may be here too: one after the other, and the second is told.
    lock_within(file, PATIENCE)?;
    if !same(was, &file.metadata()?) {
        return Err(Refusal::Changed.into());
    }
    let mut old = Vec::new();
    (&*file).rewind()?;
    (&*file).read_to_end(&mut old)?;
    let copy = keep_copy(path, &old)?;
    let was = file.metadata()?.modified();
    room_for(file, text.len() as u64)?;
    let Err(err) = overwrite(file, text) else { return Ok(()) };
    if let Err(back) = overwrite(file, &old) {
        log::error!("{path:?} is not whole, what it had is in {:?}: {err}, {back}", copy.copy);
        let kept = copy.copy.clone();
        std::mem::forget(copy);
        return Err(Refusal::Kept(kept).into());
    }
    // As it was: not to be taken for changed by another program.
    let _ = was.and_then(|was| file.set_modified(was));
    Err(err)
}

fn overwrite(mut file: &File, text: &[u8]) -> io::Result<()> {
    file.rewind()?;
    file.write_all(text)?;
    // The files of /proc and /sys have no length to set, nor a disk.
    if file.metadata()?.len() > text.len() as u64
        && let Err(err) = file.set_len(text.len() as u64)
        && fstatvfs(file)?.f_blocks > 0
    {
        return Err(err);
    }
    match file.sync_all() {
        Err(err) if err.kind() == io::ErrorKind::InvalidInput => Ok(()),
        done => done,
    }
}

/// Room for `len` bytes in the file, and as many again, for the file systems
/// that write elsewhere what is written over.
fn room_for(file: &File, len: u64) -> io::Result<()> {
    let disk = fstatvfs(file)?;
    // Some do not say how large they are.
    if disk.f_blocks > 0 && disk.f_bavail.saturating_mul(disk.f_frsize) < len {
        return Err(io::ErrorKind::StorageFull.into());
    }
    match fallocate(file.as_fd(), FallocateFlags::KEEP_SIZE, 0, len.max(1)).map_err(io::Error::from) {
        Err(err)
            if matches!(
                err.kind(),
                io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::FileTooLarge
            ) =>
        {
            Err(err)
        }
        // Or cannot tell.
        _ => Ok(()),
    }
}

/// What a file had, kept while it is written over: the copy, and beside it a
/// file with the path it is of. Locked while the one who made it is there.
struct Copy {
    copy: PathBuf,
    of: PathBuf,
    _lock: File,
}

impl Drop for Copy {
    fn drop(&mut self) {
        discard(&self.copy);
    }
}

/// Out of the folder of the file, which may be shared or not be ours to write in.
fn copies() -> PathBuf {
    dirs::state_dir().unwrap_or_else(std::env::temp_dir).join("lume-edit/kept")
}

fn path_of(copy: &Path) -> PathBuf {
    copy.with_extension("path")
}

fn mode_of(path: &Path, mode: u32) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

fn keep_copy(path: &Path, old: &[u8]) -> io::Result<Copy> {
    let folder = copies();
    fs::DirBuilder::new().recursive(true).mode(0o700).create(&folder)?;
    mode_of(&folder, 0o700)?;
    let new = |path: &Path| OpenOptions::new().write(true).create_new(true).mode(0o600).open(path);
    let name = folder.join(unique());
    let mut lock = new(&name)?;
    let copy = Copy { of: path_of(&name), copy: name, _lock: lock.try_clone()? };
    let _ = flock(&lock, FlockOperation::LockExclusive);
    lock.write_all(old)?;
    lock.sync_all()?;
    let mut of = new(&copy.of)?;
    of.write_all(path.as_os_str().as_bytes())?;
    of.sync_all()?;
    File::open(folder)?.sync_all()?;
    Ok(copy)
}

/// The newest copy of what `path` had, of a write that was cut half way. One
/// that says the same as the file is of no use, and is taken away.
pub fn kept(path: &Path) -> Option<PathBuf> {
    let path = target(path).ok()?;
    let _one = COPIES.lock().unwrap_or_else(|e| e.into_inner());
    let mut copies = left_of(&path);
    let has = fs::read(&path).ok();
    while let Some(copy) = copies.pop() {
        if fs::read(&copy).ok() != has {
            let _ = fs::remove_file(count_of(&copy));
            return Some(copy);
        }
        discard(&copy);
    }
    None
}

/// The copies of what `path` had, the newest last.
fn left_of(path: &Path) -> Vec<PathBuf> {
    let mut copies: Vec<_> = fs::read_dir(copies())
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|of| of.extension().is_some_and(|e| e == "path"))
        .filter(|of| fs::read(of).is_ok_and(|kept| OsString::from_vec(kept) == path.as_os_str()))
        .map(|of| of.with_extension(""))
        .filter(|copy| left(copy))
        .collect();
    copies.sort();
    copies
}

/// Whether the one who made it is gone, and not writing still.
fn left(copy: &Path) -> bool {
    File::open(copy).is_ok_and(|file| flock(&file, FlockOperation::NonBlockingLockShared).is_ok())
}

/// On how many days of use a copy may be found by [`expire`] and by nobody else.
const COPY_LASTS: u32 = 30;

/// Between the two that take copies away and the one that finds them.
static COPIES: Mutex<()> = Mutex::new(());

/// Takes away the copies nobody came back for. To be called once the files that
/// are opened at first were: [`kept`] starts the count of theirs over.
/// Days are counted, one at each call at most, and never told from the age of a
/// file: a clock that was wrong when it was made is worth one day.
pub fn expire() {
    let today = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |t| t.as_secs() / (24 * 60 * 60));
    expire_on(today);
}

fn expire_on(today: u64) {
    let _one = COPIES.lock().unwrap_or_else(|e| e.into_inner());
    let there = fs::read_dir(copies()).into_iter().flatten().flatten().map(|entry| entry.path());
    // What is left of a copy without the text has nothing to lose.
    for path in there {
        let copy = path.with_extension("");
        if path != copy {
            if !copy.exists() {
                let _ = fs::remove_file(path);
            }
        } else if left(&copy) {
            let (last, days) = days_of(&copy).unwrap_or_default();
            if days >= COPY_LASTS && last != today {
                discard(&copy);
            } else if last != today || days == 0 {
                let _ = fs::write(count_of(&copy), format!("{today} {}", days + 1));
            }
        }
    }
}

/// The last day it was found on, and how many there were.
fn days_of(copy: &Path) -> Option<(u64, u32)> {
    let count = fs::read_to_string(count_of(copy)).ok()?;
    let (last, days) = count.split_once(' ')?;
    Some((last.parse().ok()?, days.parse().ok()?))
}

fn count_of(copy: &Path) -> PathBuf {
    copy.with_extension("days")
}

/// Takes a copy away.
pub fn discard(copy: &Path) {
    let _ = fs::remove_file(copy);
    let _ = fs::remove_file(path_of(copy));
    let _ = fs::remove_file(count_of(copy));
}

/// Whether `path` may be written as root: a file of one name, or none, in
/// folders that are root's from the top on, and that no one else may write in.
/// Then nobody can put something else there meanwhile. What is there is said.
fn safe_as_root(path: &Path) -> io::Result<Option<Metadata>> {
    let theirs = |folder: &Path| {
        fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir() && m.uid() == 0 && m.mode() & 0o022 == 0)
    };
    let old = plain(path)?;
    if !path.is_absolute() || !path.ancestors().skip(1).all(theirs) || old.as_ref().is_some_and(|m| m.nlink() > 1) {
        return Err(Refusal::Shared.into());
    }
    Ok(old)
}

/// The same again, by root and after the password was given: `$1` the file,
/// `$2` how long the text is, `$3` what the file was like. The text goes to a
/// file that is root's alone, and is that until it is all there; what comes
/// shorter, as when the editor is killed, is not taken.
const ELEVATED: &str = r#"
set -eu
umask 077
export LC_ALL=C PATH=/usr/bin:/bin
f=$1 len=$2 was=$3 t=
trap '[ -z "$t" ] || rm -f -- "$t"' EXIT
trap 'exit 1' HUP INT TERM
no() { echo "$2" >&2; exit "$1"; }
theirs() {
    [ ! -L "$1" ] && [ -d "$1" ] && [ "$(stat -c %u -- "$1")" = 0 ] || no 3 "not root's alone: $1"
    case $(stat -c %A -- "$1") in ?????w*|????????w*) no 3 "others may write in $1";; esac
}
case $f in /*) ;; *) no 3 "not a whole path";; esac
d= rest=${f#/}
theirs /
while [ "$rest" != "${rest#*/}" ]; do
    d=$d/${rest%%/*} rest=${rest#*/}
    theirs "$d"
done
[ ! -L "$f" ] || no 3 "a link"
if [ -e "$f" ]; then
    [ -f "$f" ] && [ "$(stat -c %h -- "$f")" = 1 ] || no 3 "not a file of one name"
    [ "$(stat -c '%i %s %.9Y' -- "$f")" = "$was" ] || no 4 "changed"
else
    [ -z "$was" ] || no 4 "gone"
fi
find "$d/" -maxdepth 1 -type f -name '.syncthing.lume-edit.*.tmp' -mmin +60 -delete || true
t=$(mktemp --suffix=.tmp -- "$d/.syncthing.lume-edit.XXXXXXXXXX")
cat > "$t"
[ "$(stat -c %s -- "$t")" = "$len" ] || no 5 "cut short"
setfacl -b -- "$t" 2>/dev/null || true
if [ -n "$was" ]; then
    cp --attributes-only --no-dereference --preserve=all -- "$f" "$t"
    chmod ug-s -- "$t"
    touch -- "$t"
else
    chmod 644 -- "$t"
fi
sync -- "$t"
# One at a time from here on: of two that wait for the same disk, each would
# find the file as it was, and the last one would win unasked. The other may be
# of an editor that was closed meanwhile.
exec 9< "$d/"
flock -w 60 -E 75 9 || [ $? != 75 ] || no 6 "another is being saved"
# Once more: a long text takes a while to be on the disk.
if [ -n "$was" ]; then
    [ ! -L "$f" ] && [ "$(stat -c '%i %s %.9Y' -- "$f" 2>/dev/null)" = "$was" ] || no 4 "changed"
else
    [ ! -e "$f" ] && [ ! -L "$f" ] || no 4 "made meanwhile"
fi
mv -fT -- "$t" "$f"
t=
sync -- "$d/" || true
"#;

fn write_elevated(mut shell: Command, path: &Path, old: Option<&Metadata>, text: &[u8]) -> io::Result<()> {
    let was = old.map_or(String::new(), |m| format!("{} {} {}.{:09}", m.ino(), m.len(), m.mtime(), m.mtime_nsec()));
    let mut child = shell
        .args(["-c", ELEVATED, "lume-edit-save"])
        .arg(path)
        .arg(text.len().to_string())
        .arg(was)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()?;
    // Closed when written; the process is waited for either way.
    let written = child.stdin.take().map_or(Ok(()), |mut stdin| stdin.write_all(text));
    let out = child.wait_with_output()?;
    if out.status.success() {
        return written;
    }
    let said = String::from_utf8_lossy(&out.stderr);
    log::error!("failed to save {path:?} with pkexec: {}: {}", out.status, said.trim());
    Err(match out.status.code() {
        // Dismissed, or not allowed.
        Some(126 | 127) => io::ErrorKind::PermissionDenied.into(),
        Some(3) => Refusal::Shared.into(),
        Some(4) => Refusal::Changed.into(),
        Some(6) => Refusal::Busy.into(),
        _ if said.contains("No space left") => io::ErrorKind::StorageFull.into(),
        _ if said.contains("quota exceeded") => io::ErrorKind::QuotaExceeded.into(),
        _ if said.contains("Read-only file system") => io::ErrorKind::ReadOnlyFilesystem.into(),
        // What it said is in the log: it is not for who writes a text.
        _ => io::Error::other("something went wrong while writing it"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cosmic-edit-write-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> =
            fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    fn write(path: &Path, text: &[u8]) -> io::Result<()> {
        write_as_user(&target(path)?, text).map(drop)
    }

    fn mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn root() -> bool {
        // Who may write everything.
        rustix::process::geteuid().is_root()
    }

    /// The copies left of `path`, which none should be.
    fn copies_of(path: &Path) -> usize {
        fs::read_dir(copies())
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| fs::read(e.path()).is_ok_and(|p| p == path.as_os_str().as_bytes()))
            .count()
    }

    #[test]
    fn a_file_is_replaced_whole_and_keeps_all_it_had() {
        {
            let dir = folder("whole");
            let path = dir.join("a b'\".txt");
            write(&path, b"new\n").unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"new\n");
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o600, 0o600);

            fs::set_permissions(&path, fs::Permissions::from_mode(0o6640)).unwrap();
            let file = File::open(&path).unwrap();
            // Not every file system the tests run on has these.
            let tagged = fsetxattr(&file, "user.tag", b"kept", XattrFlags::empty()).is_ok();
            // user::rw-, user:1:rw-, group::r--, mask::rw-, other::---
            let acl: Vec<u8> = [2u32.to_le_bytes().to_vec()]
                .into_iter()
                .chain([(1u16, 6u16, u32::MAX), (2, 6, 1), (4, 4, u32::MAX), (16, 6, u32::MAX), (32, 0, u32::MAX)].map(
                    |(tag, perm, id)| [&tag.to_le_bytes()[..], &perm.to_le_bytes(), &id.to_le_bytes()].concat(),
                ))
                .flatten()
                .collect();
            let listed = fsetxattr(&file, "system.posix_acl_access", &acl, XattrFlags::empty()).is_ok();
            let before = (fs::metadata(&path).unwrap(), attributes(&file).unwrap());
            assert_eq!(before.1.len(), usize::from(tagged) + usize::from(listed));
            write(&path, b"other").unwrap();
            let file = File::open(&path).unwrap();
            let after = (file.metadata().unwrap(), attributes(&file).unwrap());
            assert_eq!(fs::read(&path).unwrap(), b"other");
            assert_ne!(after.0.ino(), before.0.ino());
            // But not what runs it as its owner.
            assert_eq!(after.0.mode() & 0o7777, before.0.mode() & 0o777);
            assert_eq!((after.0.uid(), after.0.gid()), (before.0.uid(), before.0.gid()));
            assert_eq!(after.1, before.1);

            // A folder that gives an ACL to what is made in it: not to this.
            let plain = dir.join("plain");
            fs::write(&plain, "").unwrap();
            if fsetxattr(File::open(&dir).unwrap(), "system.posix_acl_default", &acl, XattrFlags::empty()).is_ok() {
                write(&plain, b"x").unwrap();
                assert_eq!(attributes(&File::open(&plain).unwrap()).unwrap(), []);
            }
            assert_eq!(names(&dir), ["a b'\".txt", "plain"]);
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn links_stay_links() {
        {
            let dir = folder("links");
            fs::create_dir(dir.join("in")).unwrap();
            let (real, link, far) = (dir.join("in/real"), dir.join("link"), dir.join("far"));
            fs::write(&real, "old").unwrap();
            symlink("in/real", &link).unwrap();
            symlink("link", &far).unwrap();
            write(&far, b"new").unwrap();
            assert_eq!(fs::read(&real).unwrap(), b"new");
            assert!(fs::symlink_metadata(&link).unwrap().is_symlink() && fs::symlink_metadata(&far).unwrap().is_symlink());
            // To what is not there yet, it is made.
            symlink("in/later", dir.join("lost")).unwrap();
            write(&dir.join("lost"), b"here").unwrap();
            assert_eq!(fs::read(dir.join("in/later")).unwrap(), b"here");
            symlink("round", dir.join("round")).unwrap();
            assert!(write(&dir.join("round"), b"x").is_err());

            // Another name of the same file sees the same, shorter or longer.
            let other = dir.join("other");
            fs::hard_link(&real, &other).unwrap();
            for text in ["much longer than it was", "short", ""] {
                write(&real, text.as_bytes()).unwrap();
                assert_eq!(fs::read_to_string(&other).unwrap(), text);
                assert_eq!(fs::metadata(&real).unwrap().nlink(), 2);
            }
            assert_eq!(names(&dir), ["far", "in", "link", "lost", "other", "round"]);
            assert_eq!(names(&dir.join("in")), ["later", "real"]);
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn what_may_not_be_written_is_left_as_it_is() {
        let dir = folder("may-not");
        let path = dir.join("a");
        assert_eq!(write(&dir, b"x").unwrap_err().kind(), io::ErrorKind::IsADirectory);
        assert_eq!(write(&dir.join("no/a"), b"x").unwrap_err().kind(), io::ErrorKind::NotFound);
        fs::write(&path, "old").unwrap();
        if !root() {
            // Its folder may be written, but the file may not: refused, as
            // anyone could change what is there while a password is typed.
            mode(&path, 0o444);
            assert!(matches!(refusal(&super::write(&path, b"x").unwrap_err()), Some(Refusal::Shared)));
            // It may, and not be read.
            mode(&path, 0o200);
            write(&path, b"new").unwrap();
            mode(&path, 0o644);
            assert_eq!(fs::read(&path).unwrap(), b"new");
        }
        fs::write(&path, "old").unwrap();
        // By root it is told again: here others may write, and links lead on.
        symlink(&path, dir.join("link")).unwrap();
        for path in [&path, &dir.join("link"), &dir.join("new")] {
            let old = fs::metadata(path).ok();
            let err = write_elevated(Command::new("/bin/sh"), path, old.as_ref(), b"x").unwrap_err();
            assert!(matches!(refusal(&err), Some(Refusal::Shared)), "{err}");
        }
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(names(&dir), ["a", "link"]);
        assert!(safe_as_root(Path::new("/etc/not-there")).unwrap().is_none());
        assert!(safe_as_root(Path::new("/tmp/not-there")).is_err());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_may_be_written_asks_for_no_password() {
        let dir = folder("may");
        let path = dir.join("a");
        // The folder is not ours to write in: where it is, and nothing left.
        for text in [&b"longer than it was"[..], b"short", b""] {
            fs::write(&path, "old text").unwrap();
            let ino = fs::metadata(&path).unwrap().ino();
            mode(&dir, 0o555);
            let done = write(&path, text);
            mode(&dir, 0o755);
            done.unwrap();
            assert_eq!(fs::read(&path).unwrap(), text);
            assert!(root() || fs::metadata(&path).unwrap().ino() == ino);
        }
        assert_eq!((names(&dir), copies_of(&path)), (vec!["a".to_string()], 0));
        // No file can be made there, nor has it a length or a disk.
        let name = Path::new("/proc/self/comm");
        let was = fs::read(name).unwrap();
        write(name, b"lume-edit-test").unwrap();
        assert_eq!(fs::read(name).unwrap(), b"lume-edit-test\n");
        fs::write(name, was).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_pipe_is_refused_at_once() {
        let dir = folder("pipe");
        let path = dir.join("pipe");
        assert!(Command::new("mkfifo").arg(&path).status().unwrap().success());
        let _socket = std::os::unix::net::UnixListener::bind(dir.join("socket")).unwrap();
        for path in [path, dir.join("socket"), "/dev/null".into()] {
            let (done, wait) = std::sync::mpsc::channel();
            // More than a pipe holds.
            std::thread::spawn(move || done.send(super::write(&path, &[b'x'; 1 << 20])));
            let err = wait.recv_timeout(Duration::from_secs(10)).expect("it waits for a reader").unwrap_err();
            assert!(matches!(refusal(&err), Some(Refusal::Special)), "{err}");
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn two_at_once_leave_one_whole_text() {
        // With files of no name, and as where there are none.
        for unnamed in [true, false] {
            let dir = folder(&format!("two-{unnamed}"));
            let path = dir.join("a");
            fs::write(&path, "").unwrap();
            let stop = std::sync::atomic::AtomicBool::new(false);
            let (saved, whole) = std::thread::scope(|s| {
                let writers: Vec<_> = (b'a'..b'e')
                    .map(|letter| {
                        let (path, text) = (&path, vec![letter; 300_000 + letter as usize]);
                        s.spawn(move || {
                            let mut saved = 0;
                            for _ in 0..100 {
                                let old = File::open(path).unwrap();
                                let meta = old.metadata().unwrap();
                                match replace(path, Some((&old, &meta)), &text, unnamed) {
                                    Ok(done) => saved += usize::from(done.is_some()),
                                    // The other was first.
                                    Err(err) => assert!(matches!(refusal(&err), Some(Refusal::Changed)), "{err}"),
                                }
                            }
                            saved
                        })
                    })
                    .collect();
                let reader = s.spawn(|| {
                    let mut whole = true;
                    while !stop.load(Ordering::Relaxed) {
                        let text = fs::read(&path).unwrap();
                        whole &= text.is_empty()
                            || text.len() == 300_000 + text[0] as usize && text.iter().all(|&b| b == text[0]);
                    }
                    whole
                });
                let saved: usize = writers.into_iter().map(|w| w.join().unwrap()).sum();
                stop.store(true, Ordering::Relaxed);
                (saved, reader.join().unwrap())
            });
            assert!(whole && saved > 0, "{unnamed}: {saved}");
            assert_eq!(names(&dir), ["a"]);
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn of_two_saves_that_wait_for_the_same_disk_the_second_is_told() {
        let dir = folder("two");
        for (name, links) in [("a", 1), ("b", 2)] {
            let path = dir.join(name);
            fs::write(&path, "old").unwrap();
            if links == 2 {
                fs::hard_link(&path, dir.join("other")).unwrap();
            }
            // Both have looked at the file by the time the first may go on.
            let file = File::open(&path).unwrap();
            let held = [one_at_a_time(&dir).unwrap().unwrap(), file];
            flock(&held[1], FlockOperation::LockExclusive).unwrap();
            let save = |text: &'static [u8]| {
                let path = path.clone();
                std::thread::spawn(move || write_as_user(&path, text))
            };
            let both = [save(b"first"), save(b"second")];
            std::thread::sleep(Duration::from_millis(300));
            assert!(both.iter().all(|save| !save.is_finished()), "{name}: one did not wait");
            // Nor do they for ever.
            let other = File::open(if links == 2 { &path } else { &dir }).unwrap();
            let busy = lock_within(&other, Duration::from_millis(50)).unwrap_err();
            assert!(matches!(refusal(&busy), Some(Refusal::Busy)));
            drop(held);
            let done = both.map(|save| save.join().unwrap());
            let told = |done: &io::Result<_>| done.as_ref().is_err_and(|e| matches!(refusal(e), Some(Refusal::Changed)));
            assert_eq!((done.iter().filter(|d| d.is_ok()).count(), done.iter().filter(|d| told(d)).count()), (1, 1), "{name}");
            let there: &[u8] = if done[0].is_ok() { b"first" } else { b"second" };
            assert_eq!(fs::read(&path).unwrap(), there);
        }
        assert_eq!(names(&dir), ["a", "b", "other"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_file_written_meanwhile_is_not_written_over() {
        let dir = folder("meanwhile");
        let path = dir.join("a");
        fs::write(&path, "old").unwrap();
        let (old, meta) = (File::open(&path).unwrap(), fs::metadata(&path).unwrap());
        fs::write(&path, "theirs").unwrap();
        let err = replace(&path, Some((&old, &meta)), b"x", true).unwrap_err();
        assert!(matches!(refusal(&err), Some(Refusal::Changed)));
        // Or made, where there was none; or a link put in its place.
        let err = replace(&path, None, b"x", true).unwrap_err();
        assert!(matches!(refusal(&err), Some(Refusal::Changed)));
        assert_eq!(fs::read(&path).unwrap(), b"theirs");
        let meta = fs::metadata(&path).unwrap();
        fs::rename(&path, dir.join("b")).unwrap();
        symlink("b", &path).unwrap();
        assert!(replace(&path, Some((&old, &meta)), b"x", true).is_err());
        assert_eq!((fs::read(dir.join("b")).unwrap().as_slice(), names(&dir).len()), (&b"theirs"[..], 2));
        fs::remove_dir_all(dir).unwrap();
    }

    /// The copies of all tests are in one folder, and time flies in one of them.
    static CRASHED: Mutex<()> = Mutex::new(());

    #[test]
    fn a_copy_left_by_a_crash_is_found_until_taken_away() {
        let _one = CRASHED.lock().unwrap_or_else(|e| e.into_inner());
        let dir = folder("kept");
        let (path, link) = (dir.join("a"), dir.join("link"));
        fs::write(&path, "half").unwrap();
        symlink("a", &link).unwrap();
        assert_eq!(kept(&path), None);
        let copy = keep_copy(&path, b"what it had").unwrap();
        // Not while it is being written.
        assert_eq!(kept(&path), None);
        let left = copy.copy.clone();
        // Nobody else's to read, whatever the file is.
        for (path, mode) in [(copies(), 0o700), (left.clone(), 0o600), (path_of(&left), 0o600)] {
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, mode);
        }
        // As if killed: the lock goes, the files stay.
        let Copy { _lock, .. } = &copy;
        flock(_lock, FlockOperation::Unlock).unwrap();
        std::mem::forget(copy);
        assert_eq!((kept(&path), kept(&link)), (Some(left.clone()), Some(left.clone())));
        assert_eq!(fs::read(&left).unwrap(), b"what it had");
        // The file has the same: nothing was lost.
        fs::write(&path, "what it had").unwrap();
        assert_eq!((kept(&path), left.exists(), copies_of(&path)), (None, false, 0));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_copy_nobody_came_back_for_goes_after_thirty_days_of_use() {
        let _one = CRASHED.lock().unwrap_or_else(|e| e.into_inner());
        let dir = folder("expire");
        // As if killed, with a clock that was in 1970 then.
        let killed = |name: &str| {
            let copy = keep_copy(&dir.join(name), b"had").unwrap();
            for path in [&copy.copy, &copy.of] {
                File::open(path).unwrap().set_modified(UNIX_EPOCH).unwrap();
            }
            flock(&copy._lock, FlockOperation::Unlock).unwrap();
            let name = copy.copy.clone();
            std::mem::forget(copy);
            name
        };
        let there = |copy: &Path| (copy.exists(), path_of(copy).exists(), count_of(copy).exists());
        let writing = keep_copy(&dir.join("writing"), b"had").unwrap();
        let (left, opened, alone) = (killed("left"), killed("opened"), killed("alone"));
        fs::remove_file(&alone).unwrap();
        // However often on a day, and whatever day the clock says it is.
        for day in [9, 9, 9, 99_999, 3].into_iter().chain(100..127) {
            assert_eq!(there(&left).0, true, "{day}");
            expire_on(day);
        }
        assert_eq!((there(&left), there(&alone)), ((true, true, true), (false, false, false)));
        // Its file is opened, however late: it is offered, and counted anew.
        assert_eq!(kept(&dir.join("opened")), Some(opened.clone()));
        expire_on(127);
        assert_eq!((there(&left), there(&opened)), ((false, false, false), (true, true, true)));
        assert_eq!(there(&writing.copy), (true, true, false));
        discard(&opened);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn what_a_killed_editor_left_is_taken_away_and_nothing_else() {
        let dir = folder("leftovers");
        let made = |name: &str, seconds: u64| {
            let file = File::create(dir.join(name)).unwrap();
            file.set_modified(SystemTime::now() - Duration::from_secs(seconds)).unwrap();
            file
        };
        drop(made(".syncthing.lume-edit.1.tmp", 0));
        drop(made(".syncthing.lume-edit.n-1.tmp", 9));
        // Another one is writing these, or may be; and these are not ours.
        let writing = made(".syncthing.lume-edit.2.tmp", 9);
        flock(&writing, FlockOperation::LockExclusive).unwrap();
        drop(made(".syncthing.lume-edit.n-2.tmp", 0));
        drop(made(".syncthing.other.tmp", 9));
        write(&dir.join("a"), b"x").unwrap();
        let left = [".syncthing.lume-edit.2.tmp", ".syncthing.lume-edit.n-2.tmp", ".syncthing.other.tmp", "a"];
        assert_eq!(names(&dir), left);
        fs::remove_dir_all(dir).unwrap();
    }
}
