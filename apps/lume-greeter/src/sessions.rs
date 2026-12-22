// SPDX-License-Identifier: GPL-3.0-only
//! Discovery, sorting, command parsing, and persistence for Wayland & X11 sessions.

use std::collections::HashSet;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Display server kind for a desktop session entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionKind {
    Wayland,
    X11,
}

impl SessionKind {
    pub fn xdg_session_type(self) -> &'static str {
        match self {
            Self::Wayland => "wayland",
            Self::X11 => "x11",
        }
    }
}

/// A parsed desktop session from `/usr/share/wayland-sessions` or `/usr/share/xsessions`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionEntry {
    /// Desktop file stem (e.g. `"lumeos-comp"` or `"hyprland"`).
    pub id: String,
    /// Human-readable session name (e.g. `"LumeOS (lume-comp)"`).
    pub name: String,
    /// Optional description from `Comment=`.
    pub comment: Option<String>,
    /// Raw `Exec=` line.
    pub exec: String,
    /// Tokenized argv ready for `greetd` `StartSession.cmd`.
    pub cmd: Vec<String>,
    /// Desktop names from `DesktopNames=`.
    pub desktop_names: Vec<String>,
    /// Wayland or X11.
    pub kind: SessionKind,
}

impl SessionEntry {
    /// Returns true if this entry represents LumeOS (prioritized first in the switcher).
    pub fn is_lumeos(&self) -> bool {
        self.name.to_ascii_lowercase().contains("lumeos")
            || self.id.to_ascii_lowercase().contains("lumeos")
            || self
                .desktop_names
                .iter()
                .any(|d| d.to_ascii_lowercase().contains("lumeos"))
    }

    /// Builds standard `XDG_*` environment variables for `greetd` `StartSession.env`.
    pub fn session_env(&self) -> Vec<String> {
        let mut env = vec![format!("XDG_SESSION_TYPE={}", self.kind.xdg_session_type())];
        if !self.desktop_names.is_empty() {
            let joined = self.desktop_names.join(":");
            env.push(format!("XDG_CURRENT_DESKTOP={joined}"));
            if let Some(first) = self.desktop_names.first() {
                env.push(format!("XDG_SESSION_DESKTOP={first}"));
            }
        }
        env.push(format!("DESKTOP_SESSION={}", self.id));
        env
    }

    /// The command for `StartSession`: the session through the login-shell
    /// wrapper when it is installed. greetd joins the words with spaces and
    /// hands them to `/bin/sh -c`, so each one is quoted here.
    pub fn launch_cmd(&self, wrapper: &Path) -> Vec<String> {
        let wrapped = wrapper.is_file().then(|| wrapper.to_string_lossy().into_owned());
        wrapped.iter().chain(self.cmd.iter()).map(|w| shell_quote(w)).collect()
    }

    /// Its name without what is in parentheses: "LumeOS (lume-comp)" is
    /// "LumeOS" on the screen.
    pub fn menu_label(&self) -> &str {
        self.name.split(" (").next().filter(|s| !s.is_empty()).unwrap_or(&self.name)
    }
}

/// Runs the session as SDDM does (the user's login shell, output to a log).
pub const LOGIN_WRAPPER: &str = "/usr/local/lib/lumeos/lume-login-session";

fn shell_quote(word: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-+=:@%,".contains(c);
    if !word.is_empty() && word.chars().all(plain) {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// Standard Linux session directories in priority order.
pub fn default_session_dirs() -> Vec<(PathBuf, SessionKind)> {
    vec![
        (PathBuf::from("/usr/share/wayland-sessions"), SessionKind::Wayland),
        (
            PathBuf::from("/usr/local/share/wayland-sessions"),
            SessionKind::Wayland,
        ),
        (PathBuf::from("/usr/share/xsessions"), SessionKind::X11),
    ]
}

/// Discovers sessions across standard system directories, falling back to a default
/// LumeOS entry if none exist (e.g. minimal container or demo environment).
pub fn discover_sessions() -> Vec<SessionEntry> {
    let mut sessions = discover_sessions_in(&default_session_dirs());
    if sessions.is_empty() {
        sessions.push(SessionEntry {
            id: "lumeos".to_string(),
            name: "LumeOS".to_string(),
            comment: Some("LumeOS Wayland Session".to_string()),
            exec: "lume-session-comp".to_string(),
            cmd: vec!["lume-session-comp".to_string()],
            desktop_names: vec!["LumeOS".to_string()],
            kind: SessionKind::Wayland,
        });
    }
    sessions
}

/// Discovers, deduplicates, and sorts sessions from the specified directories.
pub fn discover_sessions_in(dirs: &[(PathBuf, SessionKind)]) -> Vec<SessionEntry> {
    let mut entries = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    let mut seen_keys: HashSet<(String, String)> = HashSet::new();

    for (dir, kind) in dirs {
        let Ok(read_dir) = fs::read_dir(dir) else {
            continue;
        };
        let mut files: Vec<PathBuf> = read_dir
            .filter_map(|e| e.ok().map(|entry| entry.path()))
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("desktop"))
            .collect();
        files.sort();

        for file in files {
            let Ok(content) = fs::read_to_string(&file) else {
                continue;
            };
            let id = file
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("session")
                .to_string();
            let Some(entry) = parse_desktop_session(&id, &content, *kind) else {
                continue;
            };

            let id_key = format!("{}:{:?}", entry.id.to_ascii_lowercase(), entry.kind);
            let pair_key = (
                entry.name.to_ascii_lowercase(),
                entry.exec.trim().to_string(),
            );
            if seen_ids.contains(&id_key) || seen_keys.contains(&pair_key) {
                continue;
            }
            seen_ids.insert(id_key);
            seen_keys.insert(pair_key);
            entries.push(entry);
        }
    }

    entries.sort_by(|a, b| {
        b.is_lumeos()
            .cmp(&a.is_lumeos())
            .then_with(|| (a.kind != SessionKind::Wayland).cmp(&(b.kind != SessionKind::Wayland)))
            .then_with(|| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });

    entries
}

/// Parses a `.desktop` session entry string.
pub fn parse_desktop_session(
    id: &str,
    content: &str,
    kind: SessionKind,
) -> Option<SessionEntry> {
    let mut in_desktop_entry = false;
    let mut name: Option<String> = None;
    let mut comment: Option<String> = None;
    let mut exec: Option<String> = None;
    let mut try_exec: Option<String> = None;
    let mut desktop_names: Vec<String> = Vec::new();
    let mut hidden = false;
    let mut no_display = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match key {
            "Name" => name = Some(val.to_string()),
            "Comment" => {
                if !val.is_empty() {
                    comment = Some(val.to_string());
                }
            }
            "Exec" => exec = Some(val.to_string()),
            "TryExec" => {
                if !val.is_empty() {
                    try_exec = Some(val.to_string());
                }
            }
            "DesktopNames" => {
                desktop_names = val
                    .split(';')
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect();
            }
            "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
            "NoDisplay" => no_display = val.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    if hidden || no_display {
        return None;
    }

    if let Some(ref binary) = try_exec
        && !executable_exists(binary)
    {
        return None;
    }

    let name = name.filter(|s| !s.is_empty())?;
    let exec = exec.filter(|s| !s.is_empty())?;
    let cmd = split_exec_command(&exec);
    if cmd.is_empty() {
        return None;
    }

    Some(SessionEntry {
        id: id.to_string(),
        name,
        comment,
        exec,
        cmd,
        desktop_names,
        kind,
    })
}

fn executable_exists(bin: &str) -> bool {
    let p = Path::new(bin);
    if p.is_absolute() {
        return p.is_file();
    }
    let Some(path_var) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path_var).any(|dir| dir.join(bin).is_file())
}

/// Splits a Desktop Entry `Exec=` value into argv tokens, handling quotes and stripping
/// desktop field codes (`%u`, `%F`, etc.).
pub fn split_exec_command(exec: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;

    for ch in exec.chars() {
        if escape {
            current.push(ch);
            escape = false;
            continue;
        }
        match ch {
            '\\' if !in_single => escape = true,
            '\'' if !in_double => in_single = !in_single,
            '"' if !in_single => in_double = !in_double,
            c if c.is_whitespace() && !in_single && !in_double => {
                if !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                }
            }
            other => current.push(other),
        }
    }
    if !current.is_empty() {
        args.push(current);
    }

    args.into_iter()
        .filter(|arg| !is_desktop_field_code(arg))
        .collect()
}

fn is_desktop_field_code(token: &str) -> bool {
    let bytes = token.as_bytes();
    bytes.len() == 2
        && bytes[0] == b'%'
        && matches!(
            bytes[1],
            b'f' | b'F' | b'u' | b'U' | b'd' | b'D' | b'n' | b'N' | b'i' | b'c' | b'k' | b'v' | b'm'
        )
}

/// Returns the state file path used to persist the last selected session ID.
/// (`$LUME_GREETER_LAST_SESSION`, from lume-greeter-session, first).
pub fn last_session_state_path() -> PathBuf {
    if let Some(path) = std::env::var_os("LUME_GREETER_LAST_SESSION").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    if let Ok(state_home) = std::env::var("XDG_STATE_HOME")
        && !state_home.trim().is_empty()
    {
        return PathBuf::from(state_home).join("lume-greeter/last-session");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return PathBuf::from(home).join(".local/state/lume-greeter/last-session");
    }
    PathBuf::from("/var/cache/lume-greeter/last-session")
}

/// Loads the last selected session ID from the default state path.
pub fn load_last_session() -> Option<String> {
    load_last_session_at(&last_session_state_path())
}

/// More than any account or session is called.
const MAX_NAME_BYTES: u64 = 256;

/// Loads the last selected session ID from a specific path. What is damaged counts as nothing.
pub fn load_last_session_at(path: &Path) -> Option<String> {
    // Only the file itself: no link, and no pipe, which would hold the login screen.
    let flags = libc::O_NOFOLLOW | libc::O_NONBLOCK;
    let file = fs::OpenOptions::new().read(true).custom_flags(flags).open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut raw = String::new();
    if file.take(MAX_NAME_BYTES + 1).read_to_string(&mut raw).ok()? as u64 > MAX_NAME_BYTES {
        return None;
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Persists the selected session ID to the default state path (best-effort).
pub fn save_last_session(session_id: &str) {
    let _ = save_last_session_at(&last_session_state_path(), session_id);
}

/// Who logged in last, kept next to the session: the account the login screen
/// starts on.
pub fn load_last_user() -> Option<String> {
    load_last_session_at(&last_session_state_path().with_file_name("last-user"))
}

/// A session that is over sooner than this never got to a desktop.
const NO_SESSION: Duration = Duration::from_secs(10);

/// Who is logging in now. Whether they are the last one, [`settle_login`] says when they are back.
pub fn save_login(username: &str) {
    let _ = save_last_session_at(&last_session_state_path().with_file_name("login"), username);
}

/// To be called once, as the login screen starts. Returns whose session ended as soon as it began:
/// an account without a desktop here. It doesn't become the one the login screen starts on.
pub fn settle_login() -> Option<String> {
    settle_login_at(&last_session_state_path().with_file_name("login"), SystemTime::now())
}

fn settle_login_at(login: &Path, now: SystemTime) -> Option<String> {
    let name = load_last_session_at(login);
    let began = fs::symlink_metadata(login).and_then(|m| m.modified()).ok();
    let _ = fs::remove_file(login);
    let name = name?;
    // A clock that was set back says nothing about the session.
    if began.and_then(|t| now.duration_since(t).ok()).is_some_and(|lasted| lasted < NO_SESSION) {
        return Some(name);
    }
    let _ = save_last_session_at(&login.with_file_name("last-user"), &name);
    None
}

/// Persists the selected session ID to a specific path, whole or not at all.
pub fn save_last_session_at(path: &Path, session_id: &str) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let new = path.with_extension("new");
    let _ = fs::remove_file(&new);
    let saved = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&new)
        .and_then(|mut file| file.write_all(format!("{session_id}\n").as_bytes()))
        .and_then(|()| fs::rename(&new, path));
    if saved.is_err() {
        let _ = fs::remove_file(&new);
    }
    saved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_entry_and_builds_env() {
        let doc = r#"
[Desktop Entry]
Name=LumeOS (lume-comp)
Comment=LumeOS native Rust Wayland compositor
Exec=/usr/local/bin/lume-session-comp --profile "default" %u
DesktopNames=LumeOS;Wayland
Type=Application
"#;
        let entry = parse_desktop_session("lumeos-comp", doc, SessionKind::Wayland)
            .expect("should parse valid desktop entry");
        assert_eq!(entry.id, "lumeos-comp");
        assert_eq!(entry.name, "LumeOS (lume-comp)");
        assert!(entry.is_lumeos());
        assert_eq!(
            entry.cmd,
            vec!["/usr/local/bin/lume-session-comp", "--profile", "default"]
        );
        assert_eq!(
            entry.session_env(),
            vec![
                "XDG_SESSION_TYPE=wayland",
                "XDG_CURRENT_DESKTOP=LumeOS:Wayland",
                "XDG_SESSION_DESKTOP=LumeOS",
                "DESKTOP_SESSION=lumeos-comp",
            ]
        );
    }

    #[test]
    fn skips_hidden_entries() {
        let doc = "[Desktop Entry]\nName=Hidden\nExec=/bin/sh\nHidden=true\n";
        assert!(parse_desktop_session("hidden", doc, SessionKind::Wayland).is_none());
    }

    #[test]
    fn discovers_deduplicates_and_prioritizes_lumeos_first() {
        let root = std::env::temp_dir().join(format!(
            "lume-greeter-sessions-test-{}",
            std::process::id()
        ));
        let wl1 = root.join("wl1");
        let wl2 = root.join("wl2");
        let x11 = root.join("x11");
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&wl1).unwrap();
        fs::create_dir_all(&wl2).unwrap();
        fs::create_dir_all(&x11).unwrap();

        fs::write(
            wl1.join("hyprland.desktop"),
            "[Desktop Entry]\nName=Hyprland\nExec=/usr/bin/start-hyprland\nDesktopNames=Hyprland\n",
        )
        .unwrap();
        fs::write(
            wl1.join("weston.desktop"),
            "[Desktop Entry]\nName=Weston\nExec=/usr/bin/weston\n",
        )
        .unwrap();
        fs::write(
            wl2.join("lumeos-comp.desktop"),
            "[Desktop Entry]\nName=LumeOS (lume-comp)\nExec=/usr/bin/lume-session-comp\nDesktopNames=LumeOS\n",
        )
        .unwrap();
        // Duplicate of Hyprland in wl2
        fs::write(
            wl2.join("hyprland-dup.desktop"),
            "[Desktop Entry]\nName=Hyprland\nExec=/usr/bin/start-hyprland\n",
        )
        .unwrap();
        fs::write(
            x11.join("awesome.desktop"),
            "[Desktop Entry]\nName=Awesome\nExec=/usr/bin/awesome\n",
        )
        .unwrap();

        let list = discover_sessions_in(&[
            (wl1, SessionKind::Wayland),
            (wl2, SessionKind::Wayland),
            (x11, SessionKind::X11),
        ]);
        let _ = fs::remove_dir_all(&root);

        let names: Vec<&str> = list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, vec!["LumeOS (lume-comp)", "Hyprland", "Weston", "Awesome"]);
    }

    #[test]
    fn persists_and_reads_last_session() {
        let path = std::env::temp_dir().join(format!(
            "lume-greeter-last-session-{}/state",
            std::process::id()
        ));
        save_last_session_at(&path, "lumeos-comp").unwrap();
        assert_eq!(load_last_session_at(&path).as_deref(), Some("lumeos-comp"));
        assert!(!path.with_extension("new").exists());

        // Damaged: too long, not text, not a file.
        std::fs::write(&path, "a".repeat(1 << 20)).unwrap();
        assert_eq!(load_last_session_at(&path), None);
        std::fs::write(&path, [0xff, 0xfe, 0]).unwrap();
        assert_eq!(load_last_session_at(&path), None);
        assert_eq!(load_last_session_at(path.parent().unwrap()), None);

        // A link, even to a good one, and a pipe, which nobody writes to.
        let dir = path.parent().unwrap();
        let (good, link, pipe) = (dir.join("good"), dir.join("link"), dir.join("pipe"));
        save_last_session_at(&good, "lumeos-comp").unwrap();
        std::os::unix::fs::symlink(&good, &link).unwrap();
        assert_eq!(load_last_session_at(&link), None);
        let name = std::ffi::CString::new(pipe.to_str().unwrap()).unwrap();
        // SAFETY: a path that lives for the whole call.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let (sender, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || sender.send(load_last_session_at(&pipe)));
        assert_eq!(ended.recv_timeout(std::time::Duration::from_secs(10)), Ok(None));

        // What can't be saved leaves nothing behind.
        let taken = dir.join("taken");
        fs::create_dir_all(taken.join("full")).unwrap();
        assert!(save_last_session_at(&taken, "x").is_err());
        assert!(!taken.with_extension("new").exists());
        let _ = fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn a_session_that_ends_at_once_is_not_the_last_one() {
        let dir = std::env::temp_dir().join(format!("lume-greeter-settle-{}", std::process::id()));
        let (login, last) = (dir.join("login"), dir.join("last-user"));
        save_last_session_at(&last, "ana").unwrap();
        let back_after = |secs: i64| {
            save_last_session_at(&login, "bia").unwrap();
            let began = fs::metadata(&login).unwrap().modified().unwrap();
            let gap = Duration::from_secs(secs.unsigned_abs());
            let ended = settle_login_at(&login, if secs < 0 { began - gap } else { began + gap });
            assert!(!login.exists());
            (ended, load_last_session_at(&last).unwrap())
        };
        assert_eq!(back_after(1), (Some("bia".into()), "ana".into()));
        assert_eq!(back_after(9), (Some("bia".into()), "ana".into()));
        assert_eq!(back_after(10), (None, "bia".into()));
        save_last_session_at(&last, "ana").unwrap();
        assert_eq!(back_after(-60), (None, "bia".into()));
        // Nobody logged in since.
        assert_eq!(settle_login_at(&login, SystemTime::now()), None);
        assert_eq!(load_last_session_at(&last).as_deref(), Some("bia"));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn launch_command_is_quoted_and_wrapped_only_when_installed() {
        let e = parse_desktop_session("x", "[Desktop Entry]\nName=X\nExec=/opt/my\\ app --a='b;c'\n", SessionKind::Wayland).unwrap();
        assert_eq!(e.launch_cmd(Path::new("/nonexistent")), ["'/opt/my app'", "'--a=b;c'"]);
        let me = std::env::current_exe().unwrap();
        assert_eq!(e.launch_cmd(&me).len(), 3);
        assert_eq!(shell_quote("it's"), "'it'\\''s'");
        assert!(e.session_env().contains(&"DESKTOP_SESSION=x".to_string()));
    }
}
