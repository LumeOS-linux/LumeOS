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

/// Calls `changed` once at the start and after every change to `dir`, with
/// no timer while nothing happens. If `dir` does not exist, waits for it to
/// appear in its parent.
pub async fn watch(dir: PathBuf, mut changed: impl FnMut() -> bool) {
    let mut buf = [MaybeUninit::<u8>::uninit(); 4096];
    loop {
        let (target, flags, waiting) = if dir.is_dir() {
            (dir.clone(), folder_flags(), false)
        } else {
            let parent = dir.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("/"));
            (parent, WatchFlags::CREATE | WatchFlags::MOVED_TO | WatchFlags::ONLYDIR, true)
        };
        let Ok(raw) = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK) else { return };
        if inotify::add_watch(&raw, &target, flags).is_err() {
            log::warn!("cannot watch {}", target.display());
            return;
        }
        // SAFETY: `AsyncFd` owns `raw` for its entire lifetime.
        let Ok(fd) = (unsafe { AsyncFd::register(raw) }) else { return };
        if !waiting && !changed() {
            return;
        }
        let name = dir.file_name().map(OsStr::to_owned).unwrap_or_default();
        'events: loop {
            let Ok(mut ready) = fd.readable().await else { return };
            let mut again = false;
            let mut hit = false;
            let mut reader = inotify::Reader::new(fd.get_ref(), &mut buf);
            loop {
                match reader.next() {
                    Ok(event) => {
                        let flags = event.events();
                        if waiting {
                            again |= event.file_name().is_some_and(|n| n.to_bytes() == name.as_bytes());
                        } else {
                            again |= flags.intersects(inotify::ReadFlags::DELETE_SELF | inotify::ReadFlags::MOVE_SELF | inotify::ReadFlags::IGNORED);
                            hit = true;
                        }
                    }
                    Err(rustix::io::Errno::AGAIN) => break,
                    Err(_) => return,
                }
            }
            ready.clear_ready();
            if again && !hit {
                break 'events;
            }
            if hit {
                // Let a burst settle: drain whatever comes in the meantime.
                loop {
                    tokio::time::sleep(SETTLE).await;
                    let mut more = false;
                    if let Ok(Ok(mut ready)) = tokio::time::timeout(Duration::ZERO, fd.readable()).await {
                        let mut reader = inotify::Reader::new(fd.get_ref(), &mut buf);
                        while let Ok(event) = reader.next() {
                            more = true;
                            again |= event.events().intersects(inotify::ReadFlags::DELETE_SELF | inotify::ReadFlags::MOVE_SELF);
                        }
                        ready.clear_ready();
                    }
                    if !more {
                        break;
                    }
                }
                if !changed() {
                    return;
                }
                if again {
                    break 'events;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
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

    #[tokio::test(flavor = "current_thread")]
    async fn the_watch_tells_a_burst_once_and_follows_the_folder_coming_back() {
        let d = temp("watch");
        let calls = Arc::new(AtomicUsize::new(0));
        let c = calls.clone();
        let w = tokio::spawn(watch(d.clone(), move || {
            c.fetch_add(1, Ordering::SeqCst);
            true
        }));
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 0, "no folder yet");
        std::fs::create_dir_all(&d).unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(calls.load(Ordering::SeqCst), 1, "the folder appeared");
        for i in 0..20 {
            std::fs::write(d.join(format!("f{i}")), "x").unwrap();
        }
        tokio::time::sleep(SETTLE * 4).await;
        assert_eq!(calls.load(Ordering::SeqCst), 2, "a burst is one change");
        w.abort();
        let _ = std::fs::remove_dir_all(&d);
    }
}
