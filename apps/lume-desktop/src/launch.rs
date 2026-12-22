// SPDX-License-Identifier: GPL-3.0-only
//! Opening what is on the desktop, and what is never run by a click.
//!
//! Everything is looked at again when it is opened, not taken from the
//! listing: the file is opened once (never blocking on a FIFO, never
//! following a link for a launcher), and what is decided comes from that
//! open file's own status and bytes, so a file swapped after the listing
//! cannot slip past.
//!
//! - A launcher (`.desktop`, in any case) runs, or opens its address, only
//!   if it is trusted, as other desktops ask: owned by the user, executable,
//!   writable by nobody else, and not a link. Its `Exec` is read from that
//!   same open file, and expanded by the spec (`entry.rs`).
//! - A file opens in its type's default app, started directly (never
//!   through `xdg-open`, which reads a newline in a name as the start of an
//!   address). An app that needs a terminal is skipped.
//! - What is a program, an installer or a script never runs from a click,
//!   whatever its name: its type is a kind of program in shared-mime-info's
//!   hierarchy. A script opens as text, the others not at all. A file with
//!   the execute bit opens only as text or as a picture, sound, video or PDF;
//!   in doubt it is not opened.

use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use cosmic_files::mime_app::{Mime, MimeAppCache};
use cosmic_files::spawn_detached::spawn_detached;
use rustix::fs::{Mode, OFlags};

use lume_shell_core::monitors::lume_wm::{self, lume_comp};

use crate::entry::{self, DesktopFile};

/// A `.desktop` larger than this is not one anyone wrote by hand.
pub const DESKTOP_MAX: u64 = 64 * 1024;
/// What is read of a file to tell its type (more than any magic rule asks).
const HEAD: u64 = 16 * 1024;

/// Why nothing was opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A launcher that is not trusted.
    Untrusted,
    /// A program, an installer, or a file with the execute bit.
    Program,
    /// A launcher with nothing it may do (or `Hidden`).
    Empty,
    /// A launcher whose `Exec` the spec does not allow, or too large.
    Invalid,
    /// `TryExec` names a program that is not installed.
    Missing,
    /// It needs a terminal, and there is none.
    NoTerminal,
    /// Not a regular file nor a folder (a FIFO, a device, a socket).
    Special,
    /// It is gone, or changed while it was looked at.
    Gone,
    /// No app opens its type.
    NoApp,
}

/// Opened for reading: never blocking (a FIFO), never becoming the
/// controlling terminal, and, unless `follow`, refused if it is a link.
fn open_file(path: &Path, follow: bool) -> std::io::Result<File> {
    let mut flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    if !follow {
        flags |= OFlags::NOFOLLOW;
    }
    Ok(File::from(rustix::fs::open(path, flags, Mode::empty())?))
}

/// At most `max` bytes; `None` if there are more (or it cannot be read).
fn read_at_most(file: &File, max: u64) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    file.take(max + 1).read_to_end(&mut out).ok()?;
    (out.len() as u64 <= max).then_some(out)
}

/// The first bytes, for telling the type.
pub fn head(file: &File) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = file.take(HEAD).read_to_end(&mut out);
    out
}

/// A regular file, opened for its first bytes: looked at before it is
/// opened, so that a device is never opened, and checked again once open.
pub fn open_regular(path: &Path) -> Option<File> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let file = open_file(path, true).ok()?;
    let now = file.metadata().ok()?;
    (now.file_type().is_file() && (now.dev(), now.ino()) == (meta.dev(), meta.ino())).then_some(file)
}

/// Whether a launcher may run: a regular file of the user's, executable,
/// that no one else can write.
pub fn trusted(mode: u32, owner: u32, uid: u32, regular: bool) -> bool {
    regular && owner == uid && mode & 0o100 != 0 && mode & 0o022 == 0
}

fn trusted_meta(m: &Metadata) -> bool {
    trusted(m.permissions().mode(), m.uid(), rustix::process::getuid().as_raw(), m.file_type().is_file())
}

/// Whether the name is a launcher's, in any case (`.desktop`, `.DESKTOP`,
/// and the old `.kdelnk`).
pub fn launcher_name(name: &OsStr) -> bool {
    Path::new(name).extension().and_then(OsStr::to_str).is_some_and(|e| e.eq_ignore_ascii_case("desktop") || e.eq_ignore_ascii_case("kdelnk"))
}

/// A launcher, read from the one file that is checked: not a link, a
/// regular file, at most [`DESKTOP_MAX`]. With whether it is trusted.
pub fn read_launcher(path: &Path) -> Result<(DesktopFile, bool), Refusal> {
    let file = match open_file(path, false) {
        Ok(f) => f,
        // A link: never trusted, never read.
        Err(e) if e.raw_os_error() == Some(rustix::io::Errno::LOOP.raw_os_error()) => return Err(Refusal::Untrusted),
        Err(_) => return Err(Refusal::Gone),
    };
    let meta = file.metadata().map_err(|_| Refusal::Gone)?;
    if !meta.file_type().is_file() {
        return Err(Refusal::Special);
    }
    let bytes = read_at_most(&file, DESKTOP_MAX).ok_or(Refusal::Invalid)?;
    let text = String::from_utf8(bytes).map_err(|_| Refusal::Invalid)?;
    Ok((entry::parse(&text), trusted_meta(&meta)))
}

// --- Types -----------------------------------------------------------------

/// Families of types that are programs, installers or launchers: anything
/// that is one of them in shared-mime-info's hierarchy (`text/x-python`,
/// `application/x-iso9660-appimage`, `application/x-nuscript` … are all
/// subclasses of `application/x-executable`).
const PROGRAMS: &[&str] = &[
    "application/x-executable",
    "application/x-sharedlib",
    "application/x-pie-executable",
    "application/x-desktop",
    "application/x-msdownload",
    "application/x-msi",
    "application/x-bat",
    "application/x-powershell",
    "application/x-ms-shortcut",
    "application/java-archive",
    "application/x-java-archive",
    "application/x-java-jnlp-file",
    "application/x-shellscript",
    "application/vnd.flatpak.ref",
    "application/vnd.flatpak.repo",
    "application/vnd.flatpak",
    "application/x-rpm",
    "application/vnd.debian.binary-package",
    "application/vnd.snap",
];

/// What a file is to be opened as.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Open(Mime),
    OpenAsText,
    Refuse(Refusal),
}

/// The decision for a regular file of type `mime` and permission bits
/// `mode`, with `sub(a, b)` telling whether `a` is a kind of `b`.
pub fn verdict(mime: &Mime, mode: u32, sub: &dyn Fn(&Mime, &str) -> bool) -> Verdict {
    let text = sub(mime, "text/plain");
    if PROGRAMS.iter().any(|p| sub(mime, p)) {
        return if text { Verdict::OpenAsText } else { Verdict::Refuse(Refusal::Program) };
    }
    if mode & 0o111 != 0 {
        // Executable, of a type not known to be a program: only what reads
        // as data opens; in doubt, nothing.
        let media = matches!(mime.type_().as_str(), "image" | "audio" | "video") || mime.essence_str() == "application/pdf";
        return if text {
            Verdict::OpenAsText
        } else if media {
            Verdict::Open(mime.clone())
        } else {
            Verdict::Refuse(Refusal::Program)
        };
    }
    Verdict::Open(mime.clone())
}

/// shared-mime-info, as Files has it loaded.
fn db() -> std::sync::MutexGuard<'static, cosmic_files::mime_icon::MimeIconCache> {
    cosmic_files::mime_icon::MIME_ICON_CACHE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn subclass(mime: &Mime, base: &str) -> bool {
    let Ok(base) = base.parse::<Mime>() else { return false };
    db().shared_mime_info.mime_type_subclass(mime, &base)
}

/// The type of an open file: by its name, then by its bytes, as Files tells
/// it, but from what was read, without opening it again.
pub fn mime_of(name: &OsStr, head: &[u8], meta: &Metadata) -> Mime {
    let cache = db();
    let mut gb = cache.shared_mime_info.guess_mime_type();
    gb.zero_size(false).metadata(meta.clone()).data(head);
    if let Some(name) = name.to_str() {
        gb.file_name(name);
    }
    gb.guess().mime_type().clone()
}

/// The type of what is not a regular file.
pub fn special_mime(meta: &Metadata) -> Mime {
    use std::os::unix::fs::FileTypeExt;
    let t = meta.file_type();
    let s = if t.is_dir() {
        "inode/directory"
    } else if t.is_fifo() {
        "inode/fifo"
    } else if t.is_socket() {
        "inode/socket"
    } else if t.is_char_device() {
        "inode/chardevice"
    } else if t.is_block_device() {
        "inode/blockdevice"
    } else {
        "inode/symlink"
    };
    s.parse().expect("a mime type")
}

// --- Opening ---------------------------------------------------------------

/// Opens what is at `path`, deciding now. Blocking: call it off the UI
/// thread.
pub fn open(path: &Path) -> Result<(), Refusal> {
    let name = path.file_name().unwrap_or_default();
    // Looked at before it is opened, so that a device is never opened.
    let meta = std::fs::metadata(path).map_err(|_| Refusal::Gone)?;
    if meta.is_dir() {
        // Even one named `*.desktop`.
        return open_folder(path);
    }
    if launcher_name(name) {
        return run_launcher(path);
    }
    if !meta.file_type().is_file() {
        return Err(Refusal::Special);
    }
    let file = open_file(path, true).map_err(|_| Refusal::Gone)?;
    let now = file.metadata().map_err(|_| Refusal::Gone)?;
    if !now.file_type().is_file() || (now.dev(), now.ino()) != (meta.dev(), meta.ino()) {
        return Err(Refusal::Gone);
    }
    let bytes = head(&file);
    let mime = mime_of(name, &bytes, &now);
    if subclass(&mime, "application/x-desktop") {
        return run_launcher(path);
    }
    match verdict(&mime, now.permissions().mode(), &|m, b| subclass(m, b)) {
        Verdict::Open(mime) => open_with_apps(path, &mime),
        Verdict::OpenAsText => open_with_apps(path, &"text/plain".parse().expect("a mime type")),
        Verdict::Refuse(why) => Err(why),
    }
}

/// A web address a link may open: `http` or `https`, with a host, and no
/// space or control character anywhere.
pub fn web_address(url: &str) -> bool {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"));
    let Some(rest) = rest else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    !host.is_empty() && !host.starts_with('-') && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// What a launcher does, decided from its checked contents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LauncherDoes {
    Run,
    Url(String),
}

pub fn launcher_does(d: &DesktopFile, trusted: bool) -> Result<LauncherDoes, Refusal> {
    if !trusted {
        return Err(Refusal::Untrusted);
    }
    if d.hidden {
        return Err(Refusal::Empty);
    }
    match d.kind.as_str() {
        "Link" => match d.url.as_deref() {
            Some(url) if web_address(url) => Ok(LauncherDoes::Url(url.to_string())),
            _ => Err(Refusal::Empty),
        },
        // `NoDisplay` hides an app from menus; a launcher put on the desktop
        // by its owner is not a menu, so it still runs.
        "Application" if d.exec.is_some() => Ok(LauncherDoes::Run),
        _ => Err(Refusal::Empty),
    }
}

fn run_launcher(path: &Path) -> Result<(), Refusal> {
    let (d, trusted) = read_launcher(path)?;
    match launcher_does(&d, trusted)? {
        LauncherDoes::Url(url) => open::that_detached(&url).map_err(|e| {
            log::warn!("opening {url}: {e}");
            Refusal::NoApp
        }),
        LauncherDoes::Run => run_entry(&d, Some(path), &[], true),
    }
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/".into()))
}

/// One of the LumeOS apps, in `PATH` or in `~/.local/bin` (which the
/// graphical session's `PATH` may not have).
fn lume_app(name: &str) -> Option<PathBuf> {
    entry::find_program(name).or_else(|| {
        let p = home().join(".local/bin").join(name);
        entry::find_program(p.to_str()?)
    })
}

/// The command lines a desktop entry stands for, with `files`, ready to
/// start: `TryExec` checked, in its `Path`, and in the LumeOS terminal when
/// it asks for one (or refused when `terminal` is not allowed).
pub fn entry_commands(
    d: &DesktopFile,
    location: Option<&Path>,
    files: &[PathBuf],
    terminal: bool,
) -> Result<Vec<std::process::Command>, Refusal> {
    if d.hidden {
        return Err(Refusal::Empty);
    }
    if let Some(t) = d.try_exec.as_deref().filter(|t| !t.is_empty())
        && entry::find_program(t).is_none()
    {
        return Err(Refusal::Missing);
    }
    let exec = d.exec.as_deref().ok_or(Refusal::Empty)?;
    let name = d.name.clone().unwrap_or_default();
    let with = entry::Expand { name: &name, icon: d.icon.as_deref(), location, files };
    let argvs = entry::expand(exec, &with).map_err(|e| {
        log::warn!("Exec of {:?} not run: {e:?}", location);
        Refusal::Invalid
    })?;
    let dir = d.path.as_deref().map(PathBuf::from).filter(|p| p.is_absolute() && p.is_dir()).unwrap_or_else(home);
    let term = if d.terminal {
        if !terminal {
            return Err(Refusal::NoTerminal);
        }
        Some(lume_app("lume-term").ok_or(Refusal::NoTerminal)?)
    } else {
        None
    };
    Ok(argvs
        .into_iter()
        .map(|argv| {
            let mut c = match &term {
                Some(t) => {
                    let mut c = std::process::Command::new(t);
                    c.arg("-w").arg(&dir).arg("-e").args(&argv);
                    c
                }
                None => {
                    let mut c = std::process::Command::new(&argv[0]);
                    c.args(&argv[1..]);
                    c
                }
            };
            c.current_dir(&dir);
            c
        })
        .collect())
}

/// `command` as a line of shell for lume-comp, in its folder. None: no such
/// program (lume-comp would not say), or something in it is not UTF-8.
fn comp_line(command: &std::process::Command) -> Option<String> {
    let program = entry::find_program(command.get_program().to_str()?)?;
    let run = lume_comp::shell_command(program.to_str()?, command.get_args())?;
    match command.get_current_dir() {
        Some(dir) => Some(format!("cd {} && {run}", lume_comp::shell_quote_arg(dir.to_str()?)?)),
        None => Some(run),
    }
}

/// By lume-comp, which gives each app a systemd scope of its own, as it does
/// for the bar and the launcher; from here only when it did not take it.
fn start(command: &mut std::process::Command) -> std::io::Result<()> {
    if lume_wm::detect_compositor() == lume_wm::CompositorKind::LumeComp
        && let Some(line) = comp_line(command)
        && lume_comp::try_exec_at(&lume_comp::socket_path(), &line).handled()
    {
        return Ok(());
    }
    spawn_detached(command)
}

fn spawn_all(commands: Vec<std::process::Command>) -> bool {
    let mut ok = false;
    for mut command in commands {
        match start(&mut command) {
            Ok(()) => ok = true,
            Err(e) => log::warn!("starting {:?}: {e}", command.get_program()),
        }
    }
    ok
}

/// Starts one of the LumeOS apps with `args`, found as [`lume_app`] finds
/// it and detached: nothing is left waiting on it, and no zombie. Whether
/// it started. Blocking (it is looked for, and forked): call it off the UI
/// thread.
pub fn start_lume_app(name: &str, args: &[&str]) -> bool {
    let Some(app) = lume_app(name) else { return false };
    let mut c = std::process::Command::new(app);
    c.args(args);
    spawn_all(vec![c])
}

fn run_entry(d: &DesktopFile, location: Option<&Path>, files: &[PathBuf], terminal: bool) -> Result<(), Refusal> {
    let commands = entry_commands(d, location, files, terminal)?;
    if spawn_all(commands) { Ok(()) } else { Err(Refusal::NoApp) }
}

/// The default apps, read again when they are older than this (an app
/// installed meanwhile shows up).
const APPS_FOR: Duration = Duration::from_secs(30);

fn apps() -> Arc<MimeAppCache> {
    static CACHE: Mutex<Option<(Instant, Arc<MimeAppCache>)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match &*cache {
        Some((at, apps)) if at.elapsed() < APPS_FOR => apps.clone(),
        _ => {
            let apps = Arc::new(MimeAppCache::new());
            *cache = Some((Instant::now(), apps.clone()));
            apps
        }
    }
}

/// An app's own launcher, read with the same limit as the desktop's.
fn app_entry(path: &Path) -> Option<DesktopFile> {
    let file = open_file(path, true).ok()?;
    if !file.metadata().ok()?.file_type().is_file() {
        return None;
    }
    String::from_utf8(read_at_most(&file, DESKTOP_MAX)?).ok().map(|t| entry::parse(&t))
}

/// The type and its parents, nearest first.
fn with_parents(mime: &Mime) -> Vec<Mime> {
    let mut out = vec![mime.clone()];
    let mut i = 0;
    while i < out.len() && out.len() < 16 {
        for p in cosmic_files::mime_icon::parent_mime_types(&out[i]).unwrap_or_default() {
            if !out.contains(&p) {
                out.push(p);
            }
        }
        i += 1;
    }
    out
}

/// In the first default app of its type (or of a parent type) that starts
/// without a terminal. None: [`Refusal::NoApp`], never `xdg-open`.
fn open_with_apps(path: &Path, mime: &Mime) -> Result<(), Refusal> {
    let cache = apps();
    let files = [path.to_path_buf()];
    for m in with_parents(mime) {
        for app in cache.get(&m) {
            let Some(d) = app.path.as_deref().and_then(app_entry) else { continue };
            // Started without one, such an app (vim, nano) runs where no one
            // can see it.
            if d.terminal {
                continue;
            }
            match run_entry(&d, app.path.as_deref(), &files, false) {
                Ok(()) => return Ok(()),
                Err(why) => log::warn!("{} not opened with {}: {why:?}", path.display(), app.id),
            }
        }
    }
    Err(Refusal::NoApp)
}

/// A folder opens in Files (`lume-files`); without it, in the folder type's
/// default app.
fn open_folder(dir: &Path) -> Result<(), Refusal> {
    if let Some(files) = lume_app("lume-files") {
        let mut c = std::process::Command::new(files);
        c.arg(dir);
        if spawn_all(vec![c]) {
            return Ok(());
        }
    }
    open_with_apps(dir, &"inode/directory".parse().expect("a mime type"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn an_app_is_handed_over_in_its_folder_with_its_arguments_as_given() {
        let mut c = std::process::Command::new("/bin/sh");
        c.args(["-c", "it's $HOME"]).current_dir("/tmp/a b");
        assert_eq!(comp_line(&c).as_deref(), Some(r"cd '/tmp/a b' && exec '/bin/sh' '-c' 'it'\''s $HOME'"));
        assert_eq!(comp_line(&std::process::Command::new("/nowhere/app")), None);
        let mut odd = std::process::Command::new("/bin/sh");
        odd.arg(std::os::unix::ffi::OsStrExt::from_bytes(b"\xff") as &OsStr);
        assert_eq!(comp_line(&odd), None);
    }

    /// A piece of shared-mime-info's hierarchy, as on the machine
    /// (`/usr/share/mime/subclasses` and `aliases`).
    fn sub(m: &Mime, base: &str) -> bool {
        const PARENTS: &[(&str, &str)] = &[
            ("text/x-python", "application/x-executable"),
            ("text/x-python", "text/plain"),
            ("text/x-python3", "text/x-python"),
            ("text/x-lua", "application/x-executable"),
            ("text/x-lua", "text/plain"),
            ("text/x-csh", "text/x-shellscript"),
            ("text/x-shellscript", "application/x-executable"),
            ("text/x-shellscript", "text/plain"),
            ("application/x-ruby", "application/x-executable"),
            ("application/x-ruby", "text/plain"),
            ("application/x-nuscript", "application/x-executable"),
            ("application/x-fishscript", "application/x-executable"),
            ("application/x-fishscript", "text/plain"),
            ("application/x-iso9660-appimage", "application/x-executable"),
            ("application/vnd.appimage", "application/x-executable"),
            ("application/x-msdownload", "application/x-executable"),
            ("application/vnd.microsoft.portable-executable", "application/x-msdownload"),
            ("application/java-archive", "application/zip"),
            ("application/x-bat", "text/plain"),
            ("application/x-powershell", "text/plain"),
            ("application/x-desktop", "text/plain"),
        ];
        const ALIASES: &[(&str, &str)] =
            &[("application/x-shellscript", "text/x-shellscript"), ("application/x-ms-dos-executable", "application/x-msdownload")];
        fn canon(s: &str) -> &str {
            ALIASES.iter().find(|(a, _)| *a == s).map_or(s, |(_, c)| c)
        }
        fn is(m: &str, base: &str) -> bool {
            let (m, base) = (canon(m), canon(base));
            m == base || (base == "text/plain" && m.starts_with("text/")) || PARENTS.iter().any(|(c, p)| *c == m && is(p, base))
        }
        is(m.essence_str(), base)
    }

    fn mime(s: &str) -> Mime {
        s.parse().unwrap()
    }

    #[test]
    fn programs_are_known_by_the_hierarchy_not_by_a_list() {
        // None of these was in the old fixed list.
        for m in ["application/x-iso9660-appimage", "application/java-archive", "application/x-nuscript", "application/vnd.microsoft.portable-executable", "application/x-ms-dos-executable"] {
            assert_eq!(verdict(&mime(m), 0o644, &sub), Verdict::Refuse(Refusal::Program), "{m}");
        }
        // Scripts of any kind open as text.
        for m in ["text/x-lua", "text/x-csh", "text/x-python3", "application/x-ruby", "application/x-fishscript", "application/x-bat", "application/x-powershell", "application/x-shellscript"] {
            assert_eq!(verdict(&mime(m), 0o644, &sub), Verdict::OpenAsText, "{m}");
        }
        assert_eq!(verdict(&mime("application/pdf"), 0o644, &sub), Verdict::Open(mime("application/pdf")));
    }

    #[test]
    fn an_executable_file_opens_only_as_data() {
        assert_eq!(verdict(&mime("application/octet-stream"), 0o755, &sub), Verdict::Refuse(Refusal::Program));
        assert_eq!(verdict(&mime("application/zip"), 0o700, &sub), Verdict::Refuse(Refusal::Program));
        assert_eq!(verdict(&mime("text/plain"), 0o755, &sub), Verdict::OpenAsText);
        assert_eq!(verdict(&mime("image/png"), 0o755, &sub), Verdict::Open(mime("image/png")));
    }

    #[test]
    fn launchers_are_known_in_any_case() {
        for n in ["a.desktop", "A.DESKTOP", "b.Desktop", "old.kdelnk"] {
            assert!(launcher_name(OsStr::new(n)), "{n}");
        }
        assert!(!launcher_name(OsStr::new("desktop")));
        assert!(!launcher_name(OsStr::new("a.desktop.txt")));
    }

    #[test]
    fn trust_needs_owner_exec_and_no_other_writer() {
        let me = 1000;
        assert!(trusted(0o100755, me, me, true));
        assert!(!trusted(0o100644, me, me, true), "a download has no exec bit");
        assert!(!trusted(0o100775, me, me, true), "the group can write it");
        assert!(!trusted(0o100757, me, me, true), "anyone can write it");
        assert!(!trusted(0o100755, 0, me, true), "someone else's");
        assert!(!trusted(0o120777, me, me, false), "a link to somewhere");
    }

    #[test]
    fn links_need_trust_and_a_clean_web_address() {
        let link = |url: &str| DesktopFile { kind: "Link".into(), url: Some(url.into()), ..Default::default() };
        assert_eq!(launcher_does(&link("https://lumeos.dev"), true), Ok(LauncherDoes::Url("https://lumeos.dev".into())));
        assert_eq!(launcher_does(&link("https://lumeos.dev"), false), Err(Refusal::Untrusted), "a downloaded link");
        for bad in ["file:///home/u/run.sh", "https://", "https://a b", "https://x\nssh://y", "http://-x", "javascript:alert(1)"] {
            assert_eq!(launcher_does(&link(bad), true), Err(Refusal::Empty), "{bad:?}");
        }
        let app = DesktopFile { kind: "Application".into(), exec: Some("true".into()), hidden: true, ..Default::default() };
        assert_eq!(launcher_does(&app, true), Err(Refusal::Empty), "Hidden is deleted");
    }

    #[test]
    fn a_terminal_app_runs_in_the_terminal_or_not_at_all() {
        let d = DesktopFile { kind: "Application".into(), exec: Some("htop".into()), terminal: true, ..Default::default() };
        assert_eq!(entry_commands(&d, None, &[], false).err(), Some(Refusal::NoTerminal));
        if let Ok(cmds) = entry_commands(&d, None, &[], true) {
            let c = &cmds[0];
            assert!(c.get_program().to_string_lossy().ends_with("lume-term"));
            let args: Vec<_> = c.get_args().collect();
            assert_eq!(args[0], "-w");
            assert_eq!(&args[2..], ["-e", "htop"]);
        }
        let missing = DesktopFile { try_exec: Some("/nonexistent/prog".into()), ..d.clone() };
        assert_eq!(entry_commands(&missing, None, &[], true).err(), Some(Refusal::Missing));
        let here = DesktopFile { terminal: false, path: Some("/".into()), ..d };
        assert_eq!(entry_commands(&here, None, &[], false).unwrap()[0].get_current_dir(), Some(Path::new("/")));
    }

    #[test]
    fn an_app_that_is_not_installed_is_not_started() {
        assert!(!start_lume_app("lume-no-such-app", &["x"]));
    }

    fn temp(label: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-desktop-launch-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_launcher_is_read_from_the_checked_file_only() {
        let d = temp("read");
        let app = "[Desktop Entry]\nType=Application\nExec=true\n";
        let mine = d.join("meu.desktop");
        std::fs::write(&mine, app).unwrap();
        std::fs::set_permissions(&mine, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(read_launcher(&mine).unwrap().1);
        // A link to a trusted launcher is not read as one.
        std::os::unix::fs::symlink(&mine, d.join("link.desktop")).unwrap();
        assert_eq!(read_launcher(&d.join("link.desktop")), Err(Refusal::Untrusted));
        // A link to a device or a FIFO neither blocks nor fills memory.
        std::os::unix::fs::symlink("/dev/zero", d.join("zero.desktop")).unwrap();
        assert_eq!(read_launcher(&d.join("zero.desktop")), Err(Refusal::Untrusted));
        rustix::fs::mkfifoat(rustix::fs::CWD, &d.join("fifo.desktop"), Mode::from_raw_mode(0o600)).unwrap();
        assert_eq!(read_launcher(&d.join("fifo.desktop")), Err(Refusal::Special));
        // Too large to be a launcher.
        let big = d.join("big.desktop");
        std::fs::write(&big, format!("{app}#{}", "x".repeat(DESKTOP_MAX as usize))).unwrap();
        std::fs::set_permissions(&big, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(read_launcher(&big), Err(Refusal::Invalid));
        // Swapped after the listing: what counts is the file opened now.
        let swapped = d.join("swap.desktop");
        std::fs::write(&swapped, app).unwrap();
        std::fs::set_permissions(&swapped, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(read_launcher(&swapped).unwrap().1);
        std::fs::remove_file(&swapped).unwrap();
        std::fs::write(&swapped, "[Desktop Entry]\nType=Application\nExec=evil\n").unwrap();
        std::fs::set_permissions(&swapped, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(open(&swapped), Err(Refusal::Untrusted));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn what_is_not_a_regular_file_is_not_opened() {
        let d = temp("special");
        let fifo = d.join("canal.txt");
        rustix::fs::mkfifoat(rustix::fs::CWD, &fifo, Mode::from_raw_mode(0o600)).unwrap();
        assert_eq!(open(&fifo), Err(Refusal::Special));
        std::os::unix::fs::symlink("/dev/null", d.join("nada.txt")).unwrap();
        assert_eq!(open(&d.join("nada.txt")), Err(Refusal::Special));
        assert_eq!(open(&d.join("sumiu.txt")), Err(Refusal::Gone));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_elf_or_a_script_with_any_name_is_not_run() {
        if !Path::new("/usr/share/mime/subclasses").exists() {
            return;
        }
        let d = temp("elf");
        // An ELF header with no name to tell it by.
        let elf = d.join("instalar");
        let mut bytes = b"\x7fELF\x02\x01\x01\0".to_vec();
        bytes.resize(64, 0);
        bytes[16] = 2; // ET_EXEC
        std::fs::write(&elf, &bytes).unwrap();
        for mode in [0o755, 0o644] {
            std::fs::set_permissions(&elf, std::fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(open(&elf), Err(Refusal::Program), "{mode:o}");
        }
        // A folder named like a launcher is a folder.
        std::fs::create_dir(d.join("pasta.desktop")).unwrap();
        assert!(launcher_name(OsStr::new("pasta.desktop")));
        // A downloaded AppImage and a .jar, by name.
        for n in ["app.AppImage", "jogo.jar"] {
            std::fs::write(d.join(n), b"PK\x03\x04 not really").unwrap();
            assert_eq!(open(&d.join(n)), Err(Refusal::Program), "{n}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }
}
