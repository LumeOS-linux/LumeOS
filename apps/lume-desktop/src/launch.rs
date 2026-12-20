// SPDX-License-Identifier: GPL-3.0-only
//! Opening what is on the desktop, and what is never run by a click.
//!
//! A file opens in its type's default app, as in Files (`cosmic_files`'s
//! cache of default apps, then `xdg-open`). A launcher (`.desktop`) runs only
//! if it is trusted, as other desktops ask: owned by the user, executable,
//! and writable by nobody else. A link launcher opens only web addresses.
//! Programs, installers and scripts never run from a click: a script opens
//! as text, the others not at all. A downloaded file has none of the marks
//! of trust, so it cannot run.

use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use cosmic_files::mime_app::{Mime, MimeAppCache, exec_to_command};
use cosmic_files::mime_icon;
use cosmic_files::spawn_detached::spawn_detached;

/// What a `.desktop` file says, from its `[Desktop Entry]` group.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesktopFile {
    pub kind: String,
    pub name: Option<String>,
    pub icon: Option<String>,
    pub exec: Option<String>,
    pub url: Option<String>,
    /// `Terminal=true`: the program needs a terminal to show anything.
    pub terminal: bool,
}

pub fn parse_desktop(text: &str) -> DesktopFile {
    let mut out = DesktopFile::default();
    let mut inside = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
            continue;
        }
        if !inside || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else { continue };
        let value = value.trim().to_string();
        match key.trim() {
            "Type" => out.kind = value,
            "Name" => out.name = Some(value),
            "Icon" => out.icon = Some(value),
            "Exec" => out.exec = Some(value),
            "URL" => out.url = Some(value),
            "Terminal" => out.terminal = value.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }
    out
}

/// Whether a launcher may run: a regular file of the user's, executable,
/// that no one else can write.
pub fn trusted(mode: u32, owner: u32, uid: u32, regular: bool) -> bool {
    regular && owner == uid && mode & 0o100 != 0 && mode & 0o022 == 0
}

pub fn trusted_path(path: &Path) -> bool {
    std::fs::symlink_metadata(path)
        .is_ok_and(|m| trusted(m.permissions().mode(), m.uid(), rustix::process::getuid().as_raw(), m.file_type().is_file()))
}

/// Types that are programs, whatever their name: never opened by a click.
const PROGRAMS: [&str; 9] = [
    "application/x-executable",
    "application/x-pie-executable",
    "application/x-sharedlib",
    "application/vnd.appimage",
    "application/x-ms-dos-executable",
    "application/x-msdownload",
    "application/x-msi",
    "application/vnd.microsoft.portable-executable",
    "application/x-elf",
];

/// Scripts: opened as text, never run.
fn is_script(mime: &str) -> bool {
    matches!(
        mime,
        "application/x-shellscript" | "text/x-shellscript" | "application/x-perl" | "text/x-python" | "text/x-python3"
    ) || mime.ends_with("-script")
}

/// What a double click does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Open these files in their default apps.
    Open(PathBuf),
    /// Open this file as text.
    OpenAsText(PathBuf),
    /// Run a trusted launcher.
    Run(PathBuf, String),
    /// Open a web address.
    Url(String),
    /// Nothing, and why.
    Refuse(Refusal),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// A launcher that is not trusted.
    Untrusted,
    /// A program.
    Program,
    /// A launcher with nothing it may do.
    Empty,
}

pub fn decide(path: &Path, mime: &str, desktop: Option<&DesktopFile>, trusted: bool) -> Action {
    if mime == "application/x-desktop" || path.extension().is_some_and(|e| e == "desktop") {
        let Some(d) = desktop else { return Action::Refuse(Refusal::Empty) };
        return match d.kind.as_str() {
            "Link" => match d.url.as_deref() {
                Some(url) if url.starts_with("https://") || url.starts_with("http://") => Action::Url(url.to_string()),
                _ => Action::Refuse(Refusal::Empty),
            },
            "Application" if !trusted => Action::Refuse(Refusal::Untrusted),
            "Application" => match &d.exec {
                Some(exec) => Action::Run(path.to_path_buf(), exec.clone()),
                None => Action::Refuse(Refusal::Empty),
            },
            _ => Action::Refuse(Refusal::Empty),
        };
    }
    if PROGRAMS.contains(&mime) {
        return Action::Refuse(Refusal::Program);
    }
    if is_script(mime) {
        return Action::OpenAsText(path.to_path_buf());
    }
    Action::Open(path.to_path_buf())
}

/// The default apps, loaded once, off the UI thread (the first open waits).
fn apps() -> Arc<MimeAppCache> {
    static CACHE: Mutex<Option<Arc<MimeAppCache>>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    cache.get_or_insert_with(|| Arc::new(MimeAppCache::new())).clone()
}

/// Whether an app's launcher asks for a terminal. Started without one, such
/// an app (vim, nano) runs where no one can see it.
fn needs_terminal(app: &cosmic_files::mime_app::MimeApp) -> bool {
    app.path.as_deref().and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|t| parse_desktop(&t).terminal)
}

fn launch_with(cache: &MimeAppCache, mime: &Mime, path: &Path) -> bool {
    for app in cache.get(mime) {
        if needs_terminal(&app) {
            continue;
        }
        let Some(commands) = app.command(&[path]) else { continue };
        let mut ok = false;
        for mut command in commands {
            match spawn_detached(&mut command) {
                Ok(()) => ok = true,
                Err(e) => log::warn!("launching {:?}: {e}", app.id),
            }
        }
        if ok {
            return true;
        }
    }
    false
}

fn open_default(path: &Path, mime: &Mime) -> bool {
    let cache = apps();
    if launch_with(&cache, mime, path) {
        return true;
    }
    for parent in mime_icon::parent_mime_types(mime).unwrap_or_default() {
        if launch_with(&cache, &parent, path) {
            return true;
        }
    }
    match open::that_detached(path) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("opening {}: {e}", path.display());
            false
        }
    }
}

/// Does `action`; false when nothing was started for it. Blocking: call it
/// off the UI thread.
pub fn perform(action: Action) -> bool {
    match action {
        Action::Open(path) => {
            let mime = mime_icon::mime_for_path(&path, None, false);
            open_default(&path, &mime)
        }
        Action::OpenAsText(path) => {
            let text: Mime = "text/plain".parse().expect("a mime type");
            let cache = apps();
            let ok = launch_with(&cache, &text, &path);
            if !ok {
                log::warn!("no app opens {} as text", path.display());
            }
            ok
        }
        Action::Run(path, exec) => {
            let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            let mut ok = false;
            for mut command in exec_to_command(&exec, &name, Some(&path), &[] as &[&str]).unwrap_or_default() {
                match spawn_detached(&mut command) {
                    Ok(()) => ok = true,
                    Err(e) => log::warn!("running {}: {e}", path.display()),
                }
            }
            ok
        }
        Action::Url(url) => match open::that_detached(&url) {
            Ok(()) => true,
            Err(e) => {
                log::warn!("opening {url}: {e}");
                false
            }
        },
        Action::Refuse(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const APP: &str = "[Desktop Entry]\nType=Application\nName=Editor\nExec=lume-edit %F\nIcon=text-editor\n[Desktop Action new]\nExec=rm -rf ~\n";

    #[test]
    fn only_the_entry_group_counts() {
        let d = parse_desktop(APP);
        assert!(!d.terminal);
        assert!(parse_desktop("[Desktop Entry]\nType=Application\nExec=nvim %F\nTerminal=true\n").terminal);
        assert_eq!(d.kind, "Application");
        assert_eq!(d.exec.as_deref(), Some("lume-edit %F"));
        assert_eq!(d.name.as_deref(), Some("Editor"));
    }

    #[test]
    fn a_launcher_runs_only_when_trusted() {
        let d = parse_desktop(APP);
        let p = Path::new("/home/u/Desktop/editor.desktop");
        assert_eq!(decide(p, "application/x-desktop", Some(&d), false), Action::Refuse(Refusal::Untrusted));
        assert_eq!(decide(p, "application/x-desktop", Some(&d), true), Action::Run(p.into(), "lume-edit %F".into()));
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
    fn links_open_only_web_addresses() {
        let p = Path::new("/home/u/Desktop/site.desktop");
        let link = |url: &str| DesktopFile { kind: "Link".into(), url: Some(url.into()), ..Default::default() };
        assert_eq!(decide(p, "application/x-desktop", Some(&link("https://lumeos.dev")), false), Action::Url("https://lumeos.dev".into()));
        assert_eq!(decide(p, "application/x-desktop", Some(&link("file:///home/u/run.sh")), true), Action::Refuse(Refusal::Empty));
    }

    #[test]
    fn programs_never_run_and_scripts_open_as_text() {
        let p = Path::new("/home/u/Desktop/setup");
        assert_eq!(decide(p, "application/x-executable", None, true), Action::Refuse(Refusal::Program));
        assert_eq!(decide(p, "application/vnd.appimage", None, true), Action::Refuse(Refusal::Program));
        assert_eq!(decide(p, "application/x-ms-dos-executable", None, true), Action::Refuse(Refusal::Program));
        assert_eq!(decide(p, "application/x-shellscript", None, true), Action::OpenAsText(p.into()));
        assert_eq!(decide(p, "application/pdf", None, false), Action::Open(p.into()));
    }
}
