//! Installed applications (.desktop files) and the default app per type
//! (the QML's services/Apps.qml, for Settings → Default Apps and
//! Applications).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// .desktop files the XDG lists but that only pollute an app list (the
/// launcher's list too).
pub const HIDDEN_IDS: &[&str] =
    &["avahi-discover", "bssh", "bvnc", "org.cachyos.KernelManager", "org.cachyos.scx-manager"];

/// The types offered on Default Apps, in display order: (mime, label,
/// glyph in lume-settings assets/icons).
pub const MIME_TYPES: &[(&str, &str, &str)] = &[
    ("x-scheme-handler/http", "Web", "globe"),
    ("x-scheme-handler/mailto", "Mail", "mail"),
    ("text/calendar", "Calendar", "calendar_today"),
    ("audio/mpeg", "Music", "music_note"),
    ("video/mp4", "Video", "movie"),
    ("image/jpeg", "Photos", "camera_fill"),
    ("application/pdf", "PDF Viewer", "picture_as_pdf"),
    ("text/plain", "Text Editor", "edit_note"),
    ("inode/directory", "File Manager", "folder_fill"),
    ("x-scheme-handler/terminal", "Terminal", "chevron_left_slash_chevron_right"),
];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DesktopEntry {
    /// The file name without ".desktop" (subdirectories joined by '-').
    pub id: String,
    pub name: String,
    pub generic_name: String,
    pub icon: String,
    pub exec: String,
    pub comment: String,
    pub categories: Vec<String>,
    pub mime_types: Vec<String>,
    pub no_display: bool,
    pub hidden: bool,
    pub path: PathBuf,
}

fn list(v: &str) -> Vec<String> {
    v.split(';').map(str::trim).filter(|s| !s.is_empty()).map(str::to_string).collect()
}

/// Parses the [Desktop Entry] group (unlocalized keys only).
pub fn parse(id: &str, text: &str) -> DesktopEntry {
    let mut e = DesktopEntry { id: id.to_string(), ..Default::default() };
    let mut in_main = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim();
        match k.trim() {
            "Name" => e.name = v.to_string(),
            "GenericName" => e.generic_name = v.to_string(),
            "Icon" => e.icon = v.to_string(),
            "Exec" => e.exec = v.to_string(),
            "Comment" => e.comment = v.to_string(),
            "Categories" => e.categories = list(v),
            "MimeType" => e.mime_types = list(v),
            "NoDisplay" => e.no_display = v == "true",
            "Hidden" => e.hidden = v == "true",
            _ => {}
        }
    }
    e
}

/// The applications directories, highest precedence first.
pub fn data_dirs() -> Vec<PathBuf> {
    let home = std::env::var("HOME").unwrap_or_default();
    let user = std::env::var("XDG_DATA_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{home}/.local/share"));
    let system = std::env::var("XDG_DATA_DIRS")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "/usr/local/share:/usr/share".into());
    std::iter::once(user)
        .chain(system.split(':').map(str::to_string))
        .filter(|d| !d.is_empty())
        .map(|d| PathBuf::from(d).join("applications"))
        .collect()
}

fn scan(dir: &Path, prefix: &str, out: &mut Vec<(String, PathBuf)>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if p.is_dir() {
            scan(&p, &format!("{prefix}{name}-"), out);
        } else if let Some(stem) = name.strip_suffix(".desktop") {
            out.push((format!("{prefix}{stem}"), p));
        }
    }
}

/// Every application, the first file of each id winning (XDG precedence),
/// including the hidden ones.
pub fn all_entries() -> Vec<DesktopEntry> {
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut out = Vec::new();
    for dir in data_dirs() {
        let mut files = Vec::new();
        scan(&dir, "", &mut files);
        for (id, path) in files {
            if seen.insert(id.clone(), ()).is_some() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let mut e = parse(&id, &text);
            e.path = path;
            out.push(e);
        }
    }
    out
}

/// The visible applications, by name (what lists show).
pub fn entries() -> Vec<DesktopEntry> {
    let mut v: Vec<DesktopEntry> = all_entries()
        .into_iter()
        .filter(|e| !e.no_display && !e.hidden && !e.name.is_empty() && !HIDDEN_IDS.contains(&e.id.as_str()))
        .collect();
    v.sort_by_key(|e| (e.name.to_lowercase(), e.id.clone()));
    v
}

pub fn strip_desktop(s: &str) -> &str {
    let t = s.trim();
    t.strip_suffix(".desktop").unwrap_or(t)
}

fn output(cmd: &str, args: &[&str]) -> String {
    Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

/// The ids under gio's "Recommended applications:" (gio considers type
/// inheritance, which a grep over MimeType= does not).
pub fn parse_gio_recommended(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in text.lines() {
        if line.starts_with("Recommended applications:") {
            inside = true;
            continue;
        }
        if !inside {
            continue;
        }
        // The next section starts at column 0.
        if !line.starts_with(char::is_whitespace) && !line.trim().is_empty() {
            break;
        }
        let t = line.trim();
        if !t.is_empty() {
            out.push(strip_desktop(t).to_string());
        }
    }
    out
}

/// The default app id of `mime` ("" = none).
pub fn default_for(mime: &str) -> String {
    strip_desktop(&output("xdg-mime", &["query", "default", mime])).to_string()
}

/// The apps that declare they open `mime`.
pub fn recommended_for(mime: &str) -> Vec<String> {
    parse_gio_recommended(&output("gio", &["mime", mime]))
}

/// Candidates for a type: gio's recommended; for the terminal handler
/// (registered by nobody) the TerminalEmulator apps; otherwise every app,
/// so a manual choice stays possible.
pub fn candidates_for(mime: &str, recommended: Vec<String>, entries: &[DesktopEntry]) -> Vec<String> {
    if !recommended.is_empty() {
        return recommended;
    }
    if mime == "x-scheme-handler/terminal" {
        let terms: Vec<String> =
            entries.iter().filter(|e| e.categories.iter().any(|c| c == "TerminalEmulator")).map(|e| e.id.clone()).collect();
        if !terms.is_empty() {
            return terms;
        }
    }
    entries.iter().map(|e| e.id.clone()).collect()
}

fn launch_with(program: &str, args: &[&std::ffi::OsStr]) -> std::io::Result<()> {
    crate::app_slice::spawn_reaped(program, args, "apps-launch").map(|_| ())
}

/// Starts the application of this .desktop file, detached in `app.slice`.
pub fn launch(entry: &DesktopEntry) -> std::io::Result<()> {
    launch_with("gio", &[std::ffi::OsStr::new("launch"), entry.path.as_os_str()])
}

/// Makes `id` the default of `mime` (`xdg-mime default <id>.desktop <mime>`).
pub fn set_default(mime: &str, id: &str) -> std::io::Result<()> {
    let status = Command::new("xdg-mime")
        .args(["default", &format!("{}.desktop", strip_desktop(id)), mime])
        .stdin(Stdio::null())
        .status()?;
    if status.success() { Ok(()) } else { Err(std::io::Error::other(format!("xdg-mime: {status}"))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_main_group_only() {
        let t = "[Desktop Entry]\nName=Files\nName[pt_BR]=Arquivos\nIcon=org.gnome.Nautilus\nMimeType=inode/directory;application/x-gnome-saved-search;\nCategories=GNOME;Utility;\nNoDisplay=false\n[Desktop Action new]\nName=New Window\n";
        let e = parse("org.gnome.Nautilus", t);
        assert_eq!(e.name, "Files");
        assert_eq!(e.icon, "org.gnome.Nautilus");
        assert_eq!(e.mime_types, ["inode/directory", "application/x-gnome-saved-search"]);
        assert_eq!(e.categories, ["GNOME", "Utility"]);
        assert!(!e.no_display);
    }

    #[test]
    fn gio_recommended_block() {
        let t = "Default application for “image/jpeg”: org.gnome.Loupe.desktop\nRegistered applications:\n\tgimp.desktop\n\torg.gnome.Loupe.desktop\nRecommended applications:\n\tgimp.desktop\n\torg.gnome.Loupe.desktop\n";
        assert_eq!(parse_gio_recommended(t), ["gimp", "org.gnome.Loupe"]);
        assert!(parse_gio_recommended("No default applications for “x”\n").is_empty());
    }

    #[test]
    fn launch_places_entry_in_app_slice() {
        let out = std::env::temp_dir().join(format!("lume-apps-launch-{}.cg", std::process::id()));
        let _ = std::fs::remove_file(&out);
        launch_with(
            "sh",
            &[
                std::ffi::OsStr::new("-c"),
                std::ffi::OsStr::new("sleep 0.5; cat /proc/self/cgroup > \"$1\""),
                std::ffi::OsStr::new("sh"),
                out.as_os_str(),
            ],
        )
        .unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while (!out.exists() || std::fs::metadata(&out).is_ok_and(|m| m.len() == 0))
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let cg = std::fs::read_to_string(&out).unwrap_or_default();
        let _ = std::fs::remove_file(&out);
        assert!(!cg.is_empty(), "launched process did not write cgroup");
        if crate::app_slice::has_user_manager() {
            assert!(cg.contains("/app.slice/") && !cg.contains("/lume-ui.slice/"), "unexpected cgroup: {cg}");
        }
    }
}
