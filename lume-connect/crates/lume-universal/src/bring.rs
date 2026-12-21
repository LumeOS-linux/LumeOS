//! Files dragged on the device and brought to the desktop by the pointer.
//!
//! The device app ([`crate::drop::Bridge`], a catch session) offers the drop's
//! files, then sends each over its own connection. They land in an inbox:
//! a new directory under `$XDG_CACHE_HOME/lume-universal/from-device`, every
//! level created by us, owned by us and `0700`, checked without following a
//! link. Each file is created there (`O_CREAT | O_EXCL | O_NOFOLLOW`, `0600`)
//! under a name made safe here (no separator, not hidden, unique in the
//! inbox): nothing the device says can name a path outside it, and nothing
//! already there is written through. A file is complete only when its last
//! chunk says so; a broken one is removed, and the drop gets nothing.
//!
//! A drop no desktop app takes moves the files to the Downloads folder (new
//! names, never overwriting). Inboxes older than [`KEEP`] are swept.

use std::collections::HashSet;
use std::io;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

use crate::drop::{safe_name, unique_name};

/// Most files one drop brings.
pub const MAX_FILES: usize = 64;
/// A file larger than this is not brought.
pub const MAX_FILE: u64 = 4 << 30;
/// One drop brings at most this much.
pub const MAX_TOTAL: u64 = 8 << 30;
/// Largest chunk on the wire.
pub const MAX_CHUNK: usize = 1 << 20;
/// A sender that sends nothing for this long is dropped.
const READ_STALL: Duration = Duration::from_secs(30);
/// Inboxes are swept after this.
pub const KEEP: Duration = Duration::from_secs(24 * 3600);

/// One file of the device's offer, as the app describes it.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Offered {
    pub name: String,
    /// Bytes, when the device knows (`-1` or absent: unknown).
    #[serde(default = "unknown_size")]
    pub size: i64,
    #[serde(default)]
    pub mime: String,
}

fn unknown_size() -> i64 {
    -1
}

/// Whether an offer may be taken: a few files, each and all within limits.
pub fn offer_ok(files: &[Offered]) -> Result<(), String> {
    if files.is_empty() {
        return Err("nothing offered".into());
    }
    if files.len() > MAX_FILES {
        return Err(format!("{} files offered, at most {MAX_FILES}", files.len()));
    }
    let mut total = 0u64;
    for f in files {
        let size = u64::try_from(f.size).unwrap_or(0);
        if size > MAX_FILE {
            return Err(format!("{} is too large", safe_name(&f.name)));
        }
        total += size;
    }
    if total > MAX_TOTAL {
        return Err("the files are too large together".into());
    }
    Ok(())
}

/// `dir` exists as a real directory (not a link), owned by us, `0700`;
/// created so when missing. Our own directory with looser modes is tightened.
fn private_dir(dir: &Path) -> io::Result<()> {
    match std::fs::DirBuilder::new().mode(0o700).create(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    let meta = std::fs::symlink_metadata(dir)?;
    let me = std::fs::metadata("/proc/self")?.uid();
    if !meta.file_type().is_dir() || meta.uid() != me {
        return Err(io::Error::other(format!(
            "{} is not a directory of ours",
            dir.display()
        )));
    }
    if meta.mode() & 0o077 != 0 {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// `$XDG_CACHE_HOME/lume-universal/from-device` (or `~/.cache/…`), private.
pub fn base_dir() -> io::Result<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|v| !v.is_empty())
                .map(|h| PathBuf::from(h).join(".cache"))
        })
        .ok_or_else(|| io::Error::other("no cache directory"))?;
    std::fs::create_dir_all(&cache)?;
    let ours = cache.join("lume-universal");
    private_dir(&ours)?;
    let base = ours.join("from-device");
    private_dir(&base)?;
    Ok(base)
}

/// Where one drop's files land.
#[derive(Debug)]
pub struct Inbox {
    pub dir: PathBuf,
    /// Safe, unique names, in the order offered.
    pub names: Vec<String>,
}

impl Inbox {
    /// A new private directory in `base` for `files`.
    pub fn create(base: &Path, files: &[Offered]) -> io::Result<Self> {
        let dir = base.join(crate::drop::new_token()?);
        // Fails if it exists: a new inbox is always empty.
        std::fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let mut taken = HashSet::new();
        let names = files
            .iter()
            .map(|f| {
                let n = unique_name(&taken, &safe_name(&f.name));
                taken.insert(n.to_lowercase());
                n
            })
            .collect();
        Ok(Self { dir, names })
    }

    /// Creates file `index`, which must not exist yet.
    pub fn create_file(&self, index: usize) -> io::Result<std::fs::File> {
        let name = self
            .names
            .get(index)
            .ok_or_else(|| io::Error::other("no such file"))?;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(self.dir.join(name))
    }

    pub fn remove_file(&self, index: usize) {
        if let Some(name) = self.names.get(index) {
            let _ = std::fs::remove_file(self.dir.join(name));
        }
    }

    pub fn remove(&self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Reads one file in chunks (`u32` big-endian length, then that many bytes;
/// a zero length ends it) into `out`, at most `limit` bytes. `Ok(bytes)` only
/// for a complete file.
pub async fn receive<R: AsyncRead + Unpin>(
    r: &mut R,
    out: std::fs::File,
    limit: u64,
    gone: Arc<AtomicBool>,
) -> Result<u64, String> {
    let mut out = tokio::fs::File::from_std(out);
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        if gone.load(Ordering::Relaxed) {
            return Err("token revoked".into());
        }
        let mut len = [0u8; 4];
        tokio::time::timeout(READ_STALL, r.read_exact(&mut len))
            .await
            .map_err(|_| "sender stalled")?
            .map_err(|e| e.to_string())?;
        let len = u32::from_be_bytes(len) as usize;
        if len == 0 {
            break;
        }
        if len > MAX_CHUNK {
            return Err(format!("chunk of {len} bytes"));
        }
        total += len as u64;
        if total > limit {
            return Err("more than offered".into());
        }
        let mut left = len;
        while left > 0 {
            let n = left.min(buf.len());
            tokio::time::timeout(READ_STALL, r.read_exact(&mut buf[..n]))
                .await
                .map_err(|_| "sender stalled")?
                .map_err(|e| e.to_string())?;
            out.write_all(&buf[..n]).await.map_err(|e| e.to_string())?;
            left -= n;
        }
    }
    out.flush().await.map_err(|e| e.to_string())?;
    out.sync_all().await.map_err(|e| e.to_string())?;
    Ok(total)
}

/// How much file `f` may be: what it said, else what is left of the drop.
pub fn limit_of(f: &Offered, left: u64) -> u64 {
    match u64::try_from(f.size) {
        Ok(s) => s.min(MAX_FILE).min(left),
        Err(_) => MAX_FILE.min(left),
    }
}

/// Removes inboxes older than `keep` from `base` (never through a link).
pub fn sweep(base: &Path, keep: Duration) {
    let Ok(entries) = std::fs::read_dir(base) else {
        return;
    };
    let now = SystemTime::now();
    for e in entries.flatten() {
        let Ok(meta) = e.path().symlink_metadata() else {
            continue;
        };
        let old = meta
            .modified()
            .ok()
            .and_then(|m| now.duration_since(m).ok())
            .is_some_and(|age| age > keep);
        if old && meta.file_type().is_dir() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// The user's Downloads folder (`XDG_DOWNLOAD_DIR` in `user-dirs.dirs`, else
/// `~/Downloads`).
pub fn downloads_dir() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME").filter(|v| !v.is_empty())?);
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join(".config"));
    let text = std::fs::read_to_string(config.join("user-dirs.dirs")).unwrap_or_default();
    Some(download_dir_in(&text, &home).unwrap_or_else(|| home.join("Downloads")))
}

fn download_dir_in(text: &str, home: &Path) -> Option<PathBuf> {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("XDG_DOWNLOAD_DIR="))?;
    let v = line["XDG_DOWNLOAD_DIR=".len()..].trim_matches('"');
    let p = match v.strip_prefix("$HOME") {
        Some(rest) => home.join(rest.trim_start_matches('/')),
        None => PathBuf::from(v),
    };
    (p.is_absolute() && p != home).then_some(p)
}

/// Moves the inbox's files into `dest` under names not taken there (never
/// overwriting). The names they got; the inbox goes only once every file
/// is in `dest` (a file that could not be moved stays where it was).
pub fn move_to(inbox: &Inbox, dest: &Path) -> Vec<String> {
    let _ = std::fs::create_dir_all(dest);
    let mut taken: HashSet<String> = std::fs::read_dir(dest)
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().to_lowercase())
                .collect()
        })
        .unwrap_or_default();
    let mut moved = Vec::new();
    for name in &inbox.names {
        let from = inbox.dir.join(name);
        let mut ok = None;
        // Another filesystem (no hard link across): copied into a new file.
        let mut copy = false;
        for _ in 0..16 {
            let n = unique_name(&taken, name);
            taken.insert(n.to_lowercase());
            let to = dest.join(&n);
            // Neither ever replaces: a name taken meanwhile is skipped.
            let r = if copy {
                copy_new(&from, &to)
            } else {
                std::fs::hard_link(&from, &to)
            };
            match r {
                Ok(()) => {
                    ok = Some(n);
                    break;
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) if !copy && e.kind() != io::ErrorKind::NotFound => copy = true,
                Err(_) => break,
            }
        }
        if let Some(n) = ok {
            let _ = std::fs::remove_file(&from);
            moved.push(n);
        }
    }
    if moved.len() == inbox.names.len() {
        inbox.remove();
    }
    moved
}

/// Copies `from` into a new file `to` (never an existing one, never through
/// a link); a failed copy leaves nothing behind.
fn copy_new(from: &Path, to: &Path) -> io::Result<()> {
    let mut src = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(from)?;
    let mut dst = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(to)?;
    if let Err(e) = io::copy(&mut src, &mut dst).and_then(|_| dst.sync_all()) {
        let _ = std::fs::remove_file(to);
        return Err(e);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "lume-bring-{tag}-{}-{}",
            std::process::id(),
            crate::drop::new_token().unwrap()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn offered(name: &str, size: i64) -> Offered {
        Offered {
            name: name.into(),
            size,
            mime: String::new(),
        }
    }

    fn chunks(parts: &[&[u8]], end: bool) -> Vec<u8> {
        let mut v = Vec::new();
        for p in parts {
            v.extend_from_slice(&(p.len() as u32).to_be_bytes());
            v.extend_from_slice(p);
        }
        if end {
            v.extend_from_slice(&0u32.to_be_bytes());
        }
        v
    }

    #[test]
    fn offers_are_held_to_their_limits() {
        assert!(offer_ok(&[]).is_err());
        assert!(offer_ok(&[offered("a", 10), offered("b", -1)]).is_ok());
        assert!(offer_ok(&[offered("a", (MAX_FILE + 1) as i64)]).is_err());
        let many: Vec<_> = (0..=MAX_FILES).map(|i| offered(&i.to_string(), 1)).collect();
        assert!(offer_ok(&many).is_err());
        let big: Vec<_> = (0..3).map(|i| offered(&i.to_string(), (3u64 << 30) as i64)).collect();
        assert!(offer_ok(&big).is_err());
        assert_eq!(limit_of(&offered("a", 10), 100), 10);
        assert_eq!(limit_of(&offered("a", -1), 100), 100);
    }

    #[test]
    fn names_from_the_device_stay_in_the_inbox() {
        let base = tmp("names");
        let inbox = Inbox::create(
            &base,
            &[
                offered("../../.bashrc", 1),
                offered("/etc/passwd", 1),
                offered("a.txt", 1),
                offered("A.TXT", 1),
                offered("", 1),
            ],
        )
        .unwrap();
        assert_eq!(inbox.dir.parent(), Some(base.as_path()));
        assert_eq!(
            inbox.names,
            ["_.._.bashrc", "_etc_passwd", "a.txt", "A (1).TXT", "file"]
        );
        for (i, n) in inbox.names.iter().enumerate() {
            assert!(!n.contains('/') && !n.starts_with('.'));
            inbox.create_file(i).unwrap();
            assert!(inbox.dir.join(n).is_file());
        }
        // Created once: never written through again.
        assert!(inbox.create_file(2).is_err());
        let mode = std::fs::metadata(&inbox.dir).unwrap().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_link_planted_in_the_inbox_is_not_followed() {
        let base = tmp("link");
        let inbox = Inbox::create(&base, &[offered("x", 1)]).unwrap();
        let victim = base.join("victim");
        std::fs::write(&victim, b"keep").unwrap();
        std::os::unix::fs::symlink(&victim, inbox.dir.join("x")).unwrap();
        assert!(inbox.create_file(0).is_err());
        assert_eq!(std::fs::read(&victim).unwrap(), b"keep");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_base_must_be_a_private_directory_of_ours() {
        let root = tmp("base");
        let real = root.join("real");
        std::fs::create_dir(&real).unwrap();
        let link = root.join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(private_dir(&link).is_err());
        let loose = root.join("loose");
        std::fs::DirBuilder::new().mode(0o755).create(&loose).unwrap();
        private_dir(&loose).unwrap();
        assert_eq!(std::fs::metadata(&loose).unwrap().mode() & 0o777, 0o700);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    async fn only_a_file_whose_end_came_is_complete() {
        let base = tmp("recv");
        let inbox = Inbox::create(&base, &[offered("a", 6), offered("b", 6), offered("c", 3)]).unwrap();
        let gone = Arc::new(AtomicBool::new(false));
        let whole = chunks(&[b"abc", b"def"], true);
        let n = receive(&mut &whole[..], inbox.create_file(0).unwrap(), 6, gone.clone())
            .await
            .unwrap();
        assert_eq!(n, 6);
        assert_eq!(std::fs::read(inbox.dir.join("a")).unwrap(), b"abcdef");
        // Cut short: an error, never a shorter file taken for whole.
        let cut = chunks(&[b"abc"], false);
        assert!(
            receive(&mut &cut[..], inbox.create_file(1).unwrap(), 6, gone.clone())
                .await
                .is_err()
        );
        // More than it said it was.
        let more = chunks(&[b"abcd"], true);
        assert!(
            receive(&mut &more[..], inbox.create_file(2).unwrap(), 3, gone.clone())
                .await
                .is_err()
        );
        let huge = ((MAX_CHUNK + 1) as u32).to_be_bytes();
        let f = std::fs::File::create(base.join("h")).unwrap();
        assert!(receive(&mut &huge[..], f, MAX_FILE, gone).await.is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_drop_nobody_took_lands_in_downloads_without_overwriting() {
        let base = tmp("dl");
        let dest = base.join("Downloads");
        std::fs::create_dir(&dest).unwrap();
        std::fs::write(dest.join("a.txt"), b"old").unwrap();
        let inbox = Inbox::create(&base, &[offered("a.txt", 3), offered("b", 1)]).unwrap();
        for (i, body) in [b"new".as_slice(), b"b"].iter().enumerate() {
            use std::io::Write;
            inbox.create_file(i).unwrap().write_all(body).unwrap();
        }
        let moved = move_to(&inbox, &dest);
        assert_eq!(moved, ["a (1).txt", "b"]);
        assert_eq!(std::fs::read(dest.join("a.txt")).unwrap(), b"old");
        assert_eq!(std::fs::read(dest.join("a (1).txt")).unwrap(), b"new");
        assert!(!inbox.dir.exists());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_file_that_cannot_be_moved_stays_in_the_inbox() {
        let base = tmp("keep");
        let dest = base.join("Downloads");
        std::fs::create_dir(&dest).unwrap();
        let inbox = Inbox::create(&base, &[offered("a", 1), offered("b", 1)]).unwrap();
        {
            use std::io::Write;
            inbox.create_file(0).unwrap().write_all(b"a").unwrap();
        }
        // "b" never came: nothing to move, and the inbox stays.
        let moved = move_to(&inbox, &dest);
        assert_eq!(moved, ["a"]);
        assert!(inbox.dir.exists());
        assert_eq!(std::fs::read(dest.join("a")).unwrap(), b"a");
        assert!(!inbox.dir.join("a").exists());
        // A copy never replaces what is there.
        std::fs::write(dest.join("x"), b"old").unwrap();
        let src = base.join("src-x");
        std::fs::write(&src, b"new").unwrap();
        assert!(copy_new(&src, &dest.join("x")).is_err());
        assert_eq!(std::fs::read(dest.join("x")).unwrap(), b"old");
        copy_new(&src, &dest.join("y")).unwrap();
        assert_eq!(std::fs::read(dest.join("y")).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn the_download_folder_comes_from_user_dirs() {
        let home = Path::new("/home/u");
        let text = "# c\nXDG_DESKTOP_DIR=\"$HOME/Desktop\"\nXDG_DOWNLOAD_DIR=\"$HOME/Transferências\"\n";
        assert_eq!(
            download_dir_in(text, home),
            Some(PathBuf::from("/home/u/Transferências"))
        );
        assert_eq!(download_dir_in("XDG_DOWNLOAD_DIR=\"$HOME/\"", home), None);
        assert_eq!(download_dir_in("", home), None);
    }

    #[test]
    fn old_inboxes_are_swept() {
        let base = tmp("sweep");
        let inbox = Inbox::create(&base, &[offered("a", 1)]).unwrap();
        sweep(&base, Duration::from_secs(3600));
        assert!(inbox.dir.exists());
        sweep(&base, Duration::ZERO);
        std::thread::sleep(Duration::from_millis(5));
        sweep(&base, Duration::ZERO);
        assert!(!inbox.dir.exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
