// SPDX-License-Identifier: GPL-3.0-only

//! Writing a file so that what it had is there, whole, until what it will
//! have is: a full disk, or a process killed half way, takes nothing away.
//!
//! The text goes to a file with no name in the same folder, which takes the
//! place of the other once it is on the disk. The owner, the permissions, the
//! ACL and the attributes go along, and a link still leads to it. A file of
//! more than one name, or whose owner cannot be given to another, is written
//! where it is, with a copy of what it had kept meanwhile.

use std::{
    ffi::OsString,
    fs::{self, File, Metadata, OpenOptions},
    hash::{DefaultHasher, Hash, Hasher},
    io::{self, Read, Seek, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::fs::{FileExt, MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use rustix::fs::{
    AtFlags, CWD, FallocateFlags, Gid, IFlags, Mode, OFlags, Uid, XattrFlags, fallocate, fchmod,
    fchown, fgetxattr, flistxattr, fremovexattr, fsetxattr, fstatvfs, ioctl_getflags,
    ioctl_setflags, linkat, open,
};

/// Puts `text` in `path`. On an error what was there is there still.
pub fn write(path: &Path, text: &[u8]) -> io::Result<()> {
    let path = &target(path)?;
    match write_as_user(path, text) {
        Err(err) if err.kind() == io::ErrorKind::PermissionDenied => {
            log::warn!("Permission denied. Attempting to save with pkexec.");
            let mut pkexec = Command::new("pkexec");
            pkexec.arg("/bin/sh");
            write_elevated(pkexec, path, text)
        }
        done => done,
    }
}

fn write_as_user(path: &Path, text: &[u8]) -> io::Result<()> {
    // Opened to be written, and left as it is: whether it may be is asked of
    // the file itself, as putting another in its place asks only the folder.
    let old = match OpenOptions::new().read(true).write(true).open(path) {
        Ok(old) => Some(old),
        Err(err) if err.kind() == io::ErrorKind::NotFound => None,
        // It may be written and not read: nothing could be kept of it.
        Err(err) => return Err(err),
    };
    let Some(old) = old else { return replace(path, None, text, true).map(drop) };
    let meta = old.metadata()?;
    if !meta.is_file() {
        // A pipe or a device: there is nothing in it to lose.
        return (&old).write_all(text);
    }
    if meta.nlink() == 1 && replace(path, Some((&old, &meta)), text, true)? {
        return Ok(());
    }
    write_in_place(path, &old, text)
}

/// Where the links lead, to a file that may not be there yet.
fn target(path: &Path) -> io::Result<PathBuf> {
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

/// The name the new file has for a moment, always the same one for `path`:
/// what a crash leaves is taken away the next time.
fn temporary(path: &Path) -> PathBuf {
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    path.with_file_name(format!("{TEMPORARY}{:016x}.tmp", hasher.finish()))
}

/// Takes a file away when it goes, unless it was moved by then.
struct Named(PathBuf);

impl Drop for Named {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Puts a new file in the place of `old`. False, with nothing done, if it
/// could not be made like the old one.
fn replace(path: &Path, old: Option<(&File, &Metadata)>, text: &[u8], unnamed: bool) -> io::Result<bool> {
    let folder = path.parent().unwrap_or(Path::new("/"));
    let name = temporary(path);
    // Without a name, nothing is left of it when the process is killed. Not
    // every file system has these.
    let mode = Mode::from_raw_mode(if old.is_some() { 0o600 } else { 0o666 });
    let unnamed = unnamed.then_some(()).and_then(|()| open(folder, OFlags::TMPFILE | OFlags::RDWR | OFlags::CLOEXEC, mode).ok()).map(File::from);
    let (new, mut named) = match unnamed {
        Some(new) => (new, None),
        None => {
            let _ = fs::remove_file(&name);
            let new = OpenOptions::new().write(true).read(true).create_new(true).mode(mode.as_raw_mode()).open(&name)?;
            (new, Some(Named(name.clone())))
        }
    };
    if let Some((old, meta)) = old
        && let Err(err) = make_like(&new, old, meta)
    {
        log::info!("{path:?} is written where it is: {err}");
        return Ok(false);
    }
    (&new).write_all(text)?;
    new.sync_all()?;
    if named.is_none() {
        let _ = fs::remove_file(&name);
        let unnamed = format!("/proc/self/fd/{}", new.as_raw_fd());
        if linkat(CWD, unnamed.as_str(), CWD, &name, AtFlags::SYMLINK_FOLLOW).is_err() {
            return replace(path, old, text, false);
        }
        named = Some(Named(name.clone()));
    }
    fs::rename(&name, path)?;
    std::mem::forget(named);
    // It is there; that it stays after a power cut is up to the folder.
    let _ = File::open(folder).and_then(|folder| folder.sync_all());
    Ok(true)
}

/// Gives `new`, still empty, all that `old` has but what is in it.
fn make_like(new: &File, old: &File, meta: &Metadata) -> io::Result<()> {
    // Of the file system's own flags, those that say how it is kept.
    let kept = IFlags::COMPRESSED | IFlags::NOCOW | IFlags::NODUMP | IFlags::NOATIME | IFlags::SYNC;
    if let (Ok(from), Ok(to)) = (ioctl_getflags(old), ioctl_getflags(new))
        && (from ^ to).intersects(kept)
    {
        let _ = ioctl_setflags(new, (to - kept) | (from & kept));
    }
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
    fchmod(new, Mode::from_raw_mode(meta.mode() & 0o7777))?;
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
    use std::os::unix::ffi::OsStringExt;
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

fn fgetxattr_all(file: &File, name: &OsString) -> io::Result<Vec<u8>> {
    let mut value = vec![0; 64 * 1024];
    let len = fgetxattr(file, name.as_os_str(), &mut value[..])?;
    value.truncate(len);
    Ok(value)
}

/// Writes over what `file` has. Nothing is touched before there is room for
/// all of it and a copy of what was there is on the disk; that is put back if
/// it fails, and stays if even that does, or the process is killed half way.
fn write_in_place(path: &Path, file: &File, text: &[u8]) -> io::Result<()> {
    let mut old = Vec::new();
    (&*file).rewind()?;
    (&*file).read_to_end(&mut old)?;
    let copy = keep_copy(path, &old)?;
    let done = room_for(file, text.len() as u64)
        .map_err(|err| (err, true))
        .and_then(|()| {
            overwrite(file, text).map_err(|err| {
                let back = overwrite(file, &old);
                if let Err(err) = &back {
                    log::error!("{path:?} is not whole, what it had is in {:?}: {err}", copy.0);
                }
                (err, back.is_ok())
            })
        });
    match done {
        Ok(()) => Ok(()),
        Err((err, whole)) => {
            if !whole {
                std::mem::forget(copy);
            }
            Err(err)
        }
    }
}

fn overwrite(file: &File, text: &[u8]) -> io::Result<()> {
    file.write_all_at(text, 0)?;
    file.set_len(text.len() as u64)?;
    file.sync_all()
}

/// Room for `len` bytes in the file, and as many again, for the file systems
/// that write elsewhere what is written over.
fn room_for(file: &File, len: u64) -> io::Result<()> {
    let disk = fstatvfs(file)?;
    if disk.f_bavail.saturating_mul(disk.f_frsize) < len {
        return Err(io::ErrorKind::StorageFull.into());
    }
    match fallocate(file.as_fd(), FallocateFlags::KEEP_SIZE, 0, len.max(1)) {
        Ok(()) | Err(rustix::io::Errno::NOTSUP | rustix::io::Errno::NOSYS) => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// Out of the folder, which may be shared or not be ours to write in.
fn keep_copy(path: &Path, old: &[u8]) -> io::Result<Named> {
    let folder = dirs::state_dir().unwrap_or_else(std::env::temp_dir).join("lume-edit/kept");
    fs::create_dir_all(&folder)?;
    let mut name = temporary(path).file_name().unwrap_or_default().to_string_lossy().replace(TEMPORARY, "");
    name.truncate(16);
    let time = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |t| t.as_nanos());
    let name = folder.join(format!("{name}-{time:x}"));
    let mut copy = OpenOptions::new().write(true).create_new(true).mode(0o600).open(&name)?;
    let named = Named(name);
    copy.write_all(old)?;
    copy.sync_all()?;
    Ok(named)
}

/// The same as above, by who may: `$1` the file, `$2` how long the text is.
/// What comes shorter, as when the editor is killed, is not taken.
const ELEVATED: &str = r#"
set -eu
export LC_ALL=C PATH=/usr/bin:/bin
f=$1 len=$2 t= b=
trap '[ -z "$t" ] || rm -f -- "$t"; [ -z "$b" ] || rm -f -- "$b"' EXIT
trap 'exit 1' HUP INT TERM
new() { mktemp --suffix=.tmp -- "$(dirname -- "$f")/.syncthing.lume-edit.XXXXXXXXXX"; }
t=$(new)
# The folder may give new files an ACL the old one does not have.
setfacl -b -- "$t" 2>/dev/null || true
if [ -e "$f" ]; then cp --attributes-only --preserve=all -- "$f" "$t"; else chmod 644 -- "$t"; fi
cat > "$t"
[ "$(stat -c %s -- "$t")" = "$len" ] || { echo "cut short" >&2; exit 1; }
sync -- "$t"
if [ -e "$f" ] && [ "$(stat -c %h -- "$f")" -gt 1 ]; then
    b=$(new)
    cp --preserve=all -- "$f" "$b"
    sync -- "$b"
    fallocate --keep-size --length "$((len + 1))" -- "$f"
    put() { dd if="$1" of="$f" bs=1M conv=notrunc,fsync status=none && truncate -s "$(stat -c %s -- "$1")" -- "$f"; }
    put "$t" || { put "$b" || { echo "what it had is in $b" >&2; b=; }; exit 1; }
else
    mv -fT -- "$t" "$f"
    t=
fi
"#;

fn write_elevated(mut shell: Command, path: &Path, text: &[u8]) -> io::Result<()> {
    let mut child = shell
        .args(["-c", ELEVATED, "lume-edit-save"])
        .arg(path)
        .arg(text.len().to_string())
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
        _ if said.contains("No space left") => io::ErrorKind::StorageFull.into(),
        _ if said.contains("quota exceeded") => io::ErrorKind::QuotaExceeded.into(),
        _ if said.contains("Read-only file system") => io::ErrorKind::ReadOnlyFilesystem.into(),
        _ => io::Error::other(said.trim().to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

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

    /// Both ways, the second without who may more: it does the same.
    fn both(each: impl Fn(&str, fn(&Path, &[u8]) -> io::Result<()>)) {
        each("user", |path, text| write_as_user(&target(path)?, text));
        each("shell", |path, text| write_elevated(Command::new("/bin/sh"), &target(path)?, text));
    }

    #[test]
    fn a_file_is_replaced_whole_and_keeps_all_it_had() {
        both(|way, write| {
            let dir = folder(&format!("whole-{way}"));
            let path = dir.join("a b'\".txt");
            write(&path, b"new\n").unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"new\n");
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o600, 0o600);

            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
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
            let kept = |m: &Metadata| (m.mode(), m.uid(), m.gid());
            assert_eq!(kept(&after.0), kept(&before.0));
            assert_eq!(after.1, before.1);

            // A folder that gives an ACL to what is made in it: not to this.
            let plain = dir.join("plain");
            fs::write(&plain, "").unwrap();
            let able = way == "user" || Command::new("setfacl").arg("--version").output().is_ok();
            if able && fsetxattr(File::open(&dir).unwrap(), "system.posix_acl_default", &acl, XattrFlags::empty()).is_ok() {
                write(&plain, b"x").unwrap();
                assert_eq!(attributes(&File::open(&plain).unwrap()).unwrap(), [], "{way}");
            }
            assert_eq!(names(&dir), ["a b'\".txt", "plain"]);
            fs::remove_dir_all(dir).unwrap();
        });
    }

    #[test]
    fn links_stay_links() {
        both(|way, write| {
            let dir = folder(&format!("links-{way}"));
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
        });
    }

    #[test]
    fn what_may_not_be_written_is_left_as_it_is() {
        let dir = folder("may-not");
        let path = dir.join("a");
        assert_eq!(write_as_user(&dir, b"x").unwrap_err().kind(), io::ErrorKind::IsADirectory);
        assert_eq!(write(&dir.join("no/a"), b"x").unwrap_err().kind(), io::ErrorKind::NotFound);
        fs::write(&path, "old").unwrap();
        // Everything may be written by root.
        if !rustix::process::geteuid().is_root() {
            let mode = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
            // Its folder may be, but the file may not.
            mode(&path, 0o444);
            assert_eq!(write_as_user(&path, b"x").unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            mode(&path, 0o644);
            mode(&dir, 0o555);
            assert_eq!(write_as_user(&path, b"x").unwrap_err().kind(), io::ErrorKind::PermissionDenied);
            mode(&dir, 0o755);
        }
        // Half a text, as when the editor is gone: not taken.
        let mut cut = Command::new("/bin/sh")
            .args(["-c", ELEVATED, "save"])
            .arg(&path)
            .arg("100")
            .stdin(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        cut.stdin.take().unwrap().write_all(b"half").unwrap();
        assert!(!cut.wait().unwrap().success());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(names(&dir), ["a"]);
        // What a crash left is taken away.
        fs::write(temporary(&path), "left").unwrap();
        write_as_user(&path, b"new").unwrap();
        assert_eq!((fs::read(&path).unwrap().as_slice(), names(&dir)), (&b"new"[..], vec!["a".to_string()]));
        fs::remove_dir_all(dir).unwrap();
    }
}
