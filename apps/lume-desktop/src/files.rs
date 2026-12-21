// SPDX-License-Identifier: GPL-3.0-only
//! The Desktop folder: what is in it, its icons and thumbnails, and a watch
//! that says when it changes.
//!
//! Listing, icons and thumbnails are `cosmic_files`'s, the library Files
//! stands on (`scan::scan_path`, `item::ItemThumbnail`, the freedesktop
//! thumbnail cache shared with Nautilus). Nothing here writes to the folder.

use std::ffi::OsStr;
use std::mem::MaybeUninit;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, SystemTime};

use cosmic::widget::{icon, image, svg};
use cosmic_files::item::{ItemMetadata, ItemThumbnail};
use cosmic_files::mime_app::Mime;
use cosmic_files::thumbnailer::thumbnailer;
use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
use tokio::io::unix::AsyncFd;
use tokio::sync::Semaphore;

use crate::launch;

/// The icons' nominal size, logical px.
pub const ICON: u16 = 64;
/// The thumbnail asked for: the freedesktop `large` tier, sharp up to scale 2.
const THUMB_PX: u32 = 128;

#[derive(Debug, Clone)]
pub struct Entry {
    /// The file's name: what positions and the selection are kept by (a name
    /// that is not UTF-8 is kept as its lossy text; its path is exact).
    pub name: String,
    /// What is shown under the icon.
    pub label: String,
    pub path: PathBuf,
    pub mime: Mime,
    pub icon: icon::Handle,
    pub metadata: ItemMetadata,
    pub modified: Option<SystemTime>,
    /// For a launcher: whether it may run. Only for how it is shown: what a
    /// click does is decided again, from the file, when it is opened.
    pub trusted: bool,
}

impl Entry {
    /// Whether it is an app's shortcut, that can be taken off the desktop
    /// (`shortcut`): a launcher, a regular file or a link to one, trusted
    /// or not. Asked again of the file when it is taken off.
    pub fn is_shortcut(&self) -> bool {
        self.mime.essence_str() == "application/x-desktop" && launch::launcher_name(OsStr::new(&self.name))
    }

    /// Whether a thumbnail may exist for it.
    pub fn wants_thumbnail(&self) -> bool {
        let kind = self.mime.type_().as_str();
        kind == "image" || kind == "video" || self.mime.essence_str() == "application/pdf" || !thumbnailer(&self.mime).is_empty()
    }
}

/// A launcher's own icon: a file, or a name in the icon theme (as Files
/// shows it).
fn launcher_icon(name: &str) -> icon::Handle {
    let p = Path::new(name);
    if p.is_absolute() && p.is_file() {
        icon::from_path(p.to_path_buf())
    } else {
        icon::from_name(name).prefer_svg(true).size(ICON).handle()
    }
}

/// `.hidden`: names Files and Nautilus leave out, one per line.
fn hidden_list(dir: &Path) -> Vec<String> {
    let Ok(meta) = std::fs::symlink_metadata(dir.join(".hidden")) else { return Vec::new() };
    if !meta.file_type().is_file() || meta.len() > launch::DESKTOP_MAX {
        return Vec::new();
    }
    std::fs::read_to_string(dir.join(".hidden"))
        .map(|t| t.lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect())
        .unwrap_or_default()
}

/// One entry of the folder, looked at without blocking and without reading
/// more than a file's first bytes: a link is followed only to see what it
/// points at, and only a regular file is opened.
fn entry_of(dir: &Path, name: &OsStr) -> Option<Entry> {
    let path = dir.join(name);
    let own = std::fs::symlink_metadata(&path).ok()?;
    let target = if own.file_type().is_symlink() { std::fs::metadata(&path).ok() } else { Some(own.clone()) };
    let text = name.to_string_lossy().into_owned();
    // A newline or another control character in a name is shown, not obeyed.
    let mut label: String = text.chars().map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect();
    let mut trusted = false;
    let (mime, icon, meta) = match &target {
        Some(m) if m.is_dir() => {
            let mime: Mime = "inode/directory".parse().expect("a mime type");
            (mime, cosmic_files::item::folder_icon(&path, ICON), m.clone())
        }
        Some(m) if m.file_type().is_file() && launch::launcher_name(name) => {
            let mime: Mime = "application/x-desktop".parse().expect("a mime type");
            let generic = cosmic_files::mime_icon::mime_icon(mime.clone(), ICON);
            let icon = match launch::read_launcher(&path) {
                Ok((d, true)) if !d.hidden => {
                    trusted = true;
                    if let Some(n) = d.name.filter(|n| !n.trim().is_empty()) {
                        label = n.chars().map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect();
                    }
                    d.icon.as_deref().filter(|i| !i.is_empty()).map_or(generic, launcher_icon)
                }
                // An untrusted launcher shows what it is, not what it says it is.
                _ => generic,
            };
            (mime, icon, m.clone())
        }
        Some(m) if m.file_type().is_file() => {
            let file = launch::open_regular(&path)?;
            let now = file.metadata().ok()?;
            let head = launch::head(&file);
            let mime = launch::mime_of(name, &head, &now);
            (mime.clone(), cosmic_files::mime_icon::mime_icon(mime, ICON), now)
        }
        Some(m) => {
            let mime = launch::special_mime(m);
            (mime.clone(), cosmic_files::mime_icon::mime_icon(mime, ICON), m.clone())
        }
        // A link to nothing: shown, so that it can be seen and removed.
        None => {
            let mime: Mime = "inode/symlink".parse().expect("a mime type");
            (mime.clone(), cosmic_files::mime_icon::mime_icon(mime, ICON), own.clone())
        }
    };
    Some(Entry {
        name: text,
        label,
        path,
        mime,
        icon,
        modified: meta.modified().ok(),
        metadata: ItemMetadata::Path { metadata: meta, children_opt: None },
        trusted,
    })
}

/// What the folder showed, and the filesystem it is on.
#[derive(Debug, Clone)]
pub struct Listing {
    pub entries: Vec<Entry>,
    pub device: u64,
}

pub fn list(dir: &Path) -> Option<Listing> {
    use std::os::unix::fs::MetadataExt;
    let device = std::fs::metadata(dir).ok().filter(|m| m.is_dir())?.dev();
    Some(Listing { entries: scan(dir)?, device })
}

/// The folder's visible entries, sorted as Files sorts them (folders first,
/// then by name in the user's language). `None` when the folder cannot be
/// read, which is not the same as empty.
pub fn scan(dir: &Path) -> Option<Vec<Entry>> {
    let read = std::fs::read_dir(dir).ok()?;
    let hidden = hidden_list(dir);
    let mut out: Vec<Entry> = read
        .filter_map(Result::ok)
        .map(|e| e.file_name())
        .filter(|n| !n.as_bytes().starts_with(b".") && !hidden.iter().any(|h| h.as_bytes() == n.as_bytes()))
        .filter_map(|n| entry_of(dir, &n))
        .collect();
    out.sort_by(|a, b| match (a.metadata.is_dir(), b.metadata.is_dir()) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => cosmic_files::localize::LANGUAGE_SORTER.compare(&a.label, &b.label).then_with(|| a.name.cmp(&b.name)),
    });
    Some(out)
}

#[derive(Debug, Clone)]
pub enum Thumb {
    Image(image::Handle),
    Svg(svg::Handle),
}

/// At most this many thumbnails are made at once (like Files).
static THUMBS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::const_new(2));

/// Its thumbnail, from the shared cache or made now. Off the UI thread.
pub async fn thumbnail(entry: Entry) -> Option<Thumb> {
    let _one = THUMBS.acquire().await.ok()?;
    tokio::task::spawn_blocking(move || {
        let cfg = cosmic_files::config::ThumbCfg::default();
        match ItemThumbnail::new(
            &entry.path,
            entry.metadata.clone(),
            entry.mime.clone(),
            THUMB_PX,
            u64::from(cfg.max_mem_mb.get()),
            usize::from(cfg.jobs.get()),
            u64::from(cfg.max_size_mb.get()),
        ) {
            ItemThumbnail::Image(handle, _) => Some(Thumb::Image(handle)),
            ItemThumbnail::Svg(handle) => Some(Thumb::Svg(handle)),
            _ => None,
        }
    })
    .await
    .ok()
    .flatten()
}

/// The desktop folder (`XDG_DESKTOP_DIR`, else `~/Desktop`). A test points
/// it elsewhere with `LUME_DESKTOP_DIR`.
pub fn desktop_dir() -> PathBuf {
    std::env::var_os("LUME_DESKTOP_DIR").filter(|v| !v.is_empty()).map(PathBuf::from).unwrap_or_else(cosmic_files::desktop_dir)
}

/// Events that change what the folder shows. `ATTRIB` is there for a
/// launcher made executable.
fn folder_flags() -> WatchFlags {
    WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO
        | WatchFlags::CLOSE_WRITE
        | WatchFlags::ATTRIB
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
        | WatchFlags::ONLYDIR
}

/// Changes are told after this much quiet, so a copy of many files is one
/// rescan.
const SETTLE: Duration = Duration::from_millis(150);

/// The nearest of `dir`'s ancestors that is there, to wait in for it.
fn nearest_there(dir: &Path) -> PathBuf {
    dir.ancestors().skip(1).find(|p| p.is_dir()).map_or_else(|| PathBuf::from("/"), Path::to_path_buf)
}

/// Mount changes: `/proc/self/mountinfo` is ready (priority) whenever the
/// mount table changes. A filesystem mounted over the folder, or taken off
/// it, changes what is there with no event in the folder itself.
fn mounts() -> Option<AsyncFd<std::fs::File>> {
    let f = std::fs::File::open("/proc/self/mountinfo").ok()?;
    // SAFETY: `AsyncFd` owns `f` for its entire lifetime.
    unsafe { AsyncFd::register_with_interest(f, tokio::io::Interest::PRIORITY) }.ok()
}

async fn mount_changed(m: &Option<AsyncFd<std::fs::File>>) {
    match m {
        Some(m) => match m.ready(tokio::io::Interest::PRIORITY).await {
            Ok(mut g) => g.clear_ready(),
            // Not pollable after all: never again.
            Err(_) => std::future::pending().await,
        },
        None => std::future::pending().await,
    }
}

fn identity(dir: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(dir).ok().filter(|m| m.is_dir()).map(|m| (m.dev(), m.ino()))
}

/// The events that mean the watched folder itself is gone: watch it anew.
fn lost() -> inotify::ReadFlags {
    inotify::ReadFlags::DELETE_SELF | inotify::ReadFlags::MOVE_SELF | inotify::ReadFlags::IGNORED | inotify::ReadFlags::UNMOUNT
}

/// Calls `changed` once at the start and after every change to `dir`, with
/// no timer while nothing happens; stops when `changed` says false (or when
/// it is dropped). If `dir` is not there, waits for it in its nearest
/// ancestor that is; if it is mounted over or unmounted, or deleted and made
/// again, it is watched anew and `changed` called.
pub async fn watch(dir: PathBuf, mut changed: impl FnMut() -> bool) {
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    let mounts = mounts();
    let mut told: Option<Option<(u64, u64)>> = None;
    loop {
        let now = identity(&dir);
        let waiting = now.is_none();
        let (target, flags) = if waiting {
            (nearest_there(&dir), WatchFlags::CREATE | WatchFlags::MOVED_TO | WatchFlags::DELETE_SELF | WatchFlags::MOVE_SELF | WatchFlags::ONLYDIR)
        } else {
            (dir.clone(), folder_flags())
        };
        let Ok(raw) = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK) else { return };
        if let Err(e) = inotify::add_watch(&raw, &target, flags) {
            // Gone between the look and the watch, or not ours to read: look again
            // after a while rather than never.
            log::warn!("cannot watch {}: {e}", target.display());
            tokio::time::sleep(Duration::from_secs(5)).await;
            continue;
        }
        // SAFETY: `AsyncFd` owns `raw` for its entire lifetime.
        let Ok(fd) = (unsafe { AsyncFd::register(raw) }) else { return };
        // It may have appeared, or changed, between the look and the watch.
        if identity(&dir) != now {
            continue;
        }
        // Told at the start, and whenever the folder became another one (made
        // again, mounted over, unmounted, gone).
        if told != Some(now) {
            told = Some(now);
            if !changed() {
                return;
            }
        }
        if waiting {
            // Anything in the ancestor (a part of the path made) or a mount: look again.
            tokio::select! {
                r = fd.readable() => { if let Ok(mut g) = r { g.clear_ready(); } }
                () = mount_changed(&mounts) => {}
            }
            continue;
        }
        'events: loop {
            let mut again = false;
            tokio::select! {
                r = fd.readable() => {
                    let Ok(mut ready) = r else { return };
                    let mut reader = inotify::Reader::new(fd.get_ref(), &mut buf);
                    loop {
                        match reader.next() {
                            Ok(event) => again |= event.events().intersects(lost()),
                            Err(rustix::io::Errno::AGAIN) => break,
                            Err(_) => return,
                        }
                    }
                    ready.clear_ready();
                }
                () = mount_changed(&mounts) => {
                    if identity(&dir) == now {
                        // Some other mount.
                        continue 'events;
                    }
                    again = true;
                }
            }
            // Let a burst settle: drain whatever comes in the meantime.
            loop {
                tokio::time::sleep(SETTLE).await;
                let mut more = false;
                if let Ok(Ok(mut ready)) = tokio::time::timeout(Duration::ZERO, fd.readable()).await {
                    let mut reader = inotify::Reader::new(fd.get_ref(), &mut buf);
                    while let Ok(event) = reader.next() {
                        more = true;
                        again |= event.events().intersects(lost());
                    }
                    ready.clear_ready();
                }
                if !more {
                    break;
                }
            }
            if again {
                // Watched anew; told there if it became another folder.
                break 'events;
            }
            if !changed() {
                return;
            }
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn temp(label: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-desktop-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn hidden_files_are_left_out_and_launchers_are_checked() {
        use std::os::unix::fs::PermissionsExt;
        let d = temp("scan");
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("nota.txt"), "oi").unwrap();
        std::fs::write(d.join(".oculto"), "").unwrap();
        std::fs::write(d.join("escondido.txt"), "").unwrap();
        std::fs::write(d.join(".hidden"), "escondido.txt\n").unwrap();
        let app = "[Desktop Entry]\nType=Application\nName=Documento.pdf\nExec=sh -c true\n";
        std::fs::write(d.join("baixado.desktop"), app).unwrap();
        std::fs::write(d.join("meu.desktop"), app).unwrap();
        std::fs::set_permissions(d.join("meu.desktop"), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(d.join("baixado.desktop"), std::fs::Permissions::from_mode(0o644)).unwrap();
        let entries = scan(&d).unwrap();
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert!(!names.contains(&".oculto") && !names.contains(&"escondido.txt"), "{names:?}");
        let by = |n: &str| entries.iter().find(|e| e.name == n).unwrap();
        // The download shows its file name, not the name it claims.
        assert_eq!(by("baixado.desktop").label, "baixado.desktop");
        assert!(!by("baixado.desktop").trusted);
        assert!(by("meu.desktop").trusted);
        assert_eq!(by("meu.desktop").label, "Documento.pdf");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_listing_never_blocks_nor_reads_without_end() {
        use std::os::unix::ffi::OsStrExt;
        let d = temp("odd");
        std::fs::create_dir_all(&d).unwrap();
        // Links to a device and to a FIFO named like launchers, a FIFO, a
        // link to nothing, a name that is not UTF-8, a folder named like a
        // launcher: all listed, none read.
        std::os::unix::fs::symlink("/dev/zero", d.join("zero.desktop")).unwrap();
        rustix::fs::mkfifoat(rustix::fs::CWD, &d.join("canal"), rustix::fs::Mode::from_raw_mode(0o600)).unwrap();
        std::os::unix::fs::symlink(d.join("canal"), d.join("canal.desktop")).unwrap();
        std::os::unix::fs::symlink(d.join("nada"), d.join("quebrado")).unwrap();
        std::fs::write(d.join(OsStr::from_bytes(b"latin\xe1.txt")), "x").unwrap();
        std::fs::create_dir(d.join("pasta.desktop")).unwrap();
        let entries = scan(&d).unwrap();
        let mime = |n: &str| entries.iter().find(|e| e.name == n).map(|e| e.mime.essence_str().to_string());
        assert_eq!(mime("zero.desktop").as_deref(), Some("inode/chardevice"));
        assert_eq!(mime("canal").as_deref(), Some("inode/fifo"));
        assert_eq!(mime("canal.desktop").as_deref(), Some("inode/fifo"));
        assert_eq!(mime("quebrado").as_deref(), Some("inode/symlink"));
        assert_eq!(mime("pasta.desktop").as_deref(), Some("inode/directory"));
        assert!(entries.iter().any(|e| e.path.as_os_str().as_bytes().ends_with(b"latin\xe1.txt")));
        assert_eq!(entries[0].name, "pasta.desktop", "folders first");
        // A folder that cannot be read is not an empty one.
        assert!(scan(&d.join("nao-existe")).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The tests that count inotify descriptors run one at a time.
    pub static INOTIFY: std::sync::Mutex<()> = std::sync::Mutex::new(());

    pub fn inotify_fds() -> usize {
        std::fs::read_dir("/proc/self/fd")
            .map(|d| d.filter_map(Result::ok).filter(|e| std::fs::read_link(e.path()).is_ok_and(|l| l.as_os_str() == "anon_inode:inotify")).count())
            .unwrap_or(0)
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_watch_waits_under_a_missing_parent_and_follows_a_folder_made_again() {
        let _one = INOTIFY.lock().unwrap_or_else(|e| e.into_inner());
        let base = temp("deep");
        // Neither the folder nor its parent is there.
        let d = base.join("a").join("Mesa");
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let w = tokio::spawn(watch(d.clone(), move || {
            c.fetch_add(1, Ordering::SeqCst);
            true
        }));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!w.is_finished(), "a missing parent does not end the watch");
        assert_eq!(calls.load(Ordering::SeqCst), 1, "told once at the start, with nothing there");
        std::fs::create_dir_all(&d).unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the folder appeared");
        // Deleted and made again: another folder, watched anew.
        std::fs::remove_dir(&d).unwrap();
        tokio::time::sleep(SETTLE * 3).await;
        std::fs::create_dir(&d).unwrap();
        tokio::time::sleep(SETTLE * 3).await;
        std::fs::write(d.join("novo"), "x").unwrap();
        tokio::time::sleep(SETTLE * 4).await;
        assert!(calls.load(Ordering::SeqCst) >= 4, "gone, back, and a file in the new one: {}", calls.load(Ordering::SeqCst));
        w.abort();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn the_watch_tells_a_burst_once_and_follows_the_folder_coming_back() {
        let _one = INOTIFY.lock().unwrap_or_else(|e| e.into_inner());
        let d = temp("watch");
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let w = tokio::spawn(watch(d.clone(), move || {
            c.fetch_add(1, Ordering::SeqCst);
            true
        }));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "told at the start: no folder yet");
        std::fs::create_dir_all(&d).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "the folder appeared");
        for i in 0..20 {
            std::fs::write(d.join(format!("f{i}")), "x").unwrap();
        }
        tokio::time::sleep(SETTLE * 4).await;
        assert_eq!(calls.load(Ordering::SeqCst), 3, "a burst is one change");
        w.abort();
        let _ = std::fs::remove_dir_all(&d);
    }
}
