// SPDX-License-Identifier: GPL-3.0-only

//! One authentication request as the dialog shows it: who asks (read by the
//! agent from /proc, not taken from the asking program), the action, polkit's
//! sentence and the users that may answer.
//!
//! An app is named in the title (with its icon) only when that is certain:
//! the real executable of the process (`/proc/<pid>/exe`) is the very file a
//! desktop entry of the system runs, in places only root can write. Anything
//! else, a program in /tmp named like an app, an entry in the user's own
//! ~/.local/share/applications, is shown neutrally, by its full path.

use std::collections::HashMap;
use std::ffi::CStr;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

/// A user polkit accepts for this request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub uid: u32,
    /// The login name (what the helper is given).
    pub name: String,
    /// The GECOS full name, or the login name.
    pub real_name: String,
}

impl Identity {
    /// The user with `uid`, from the password database.
    pub fn for_uid(uid: u32) -> Option<Identity> {
        let mut pwd: libc::passwd = unsafe { std::mem::zeroed() };
        let mut buf = vec![0u8; 4096];
        let mut out: *mut libc::passwd = std::ptr::null_mut();
        loop {
            let rc = unsafe {
                libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr().cast(), buf.len(), &mut out)
            };
            if rc == libc::ERANGE && buf.len() < 1 << 20 {
                buf.resize(buf.len() * 4, 0);
                continue;
            }
            if rc != 0 || out.is_null() {
                return None;
            }
            break;
        }
        if pwd.pw_name.is_null() {
            return None;
        }
        let name = unsafe { CStr::from_ptr(pwd.pw_name) }
            .to_string_lossy()
            .into_owned();
        let gecos = if pwd.pw_gecos.is_null() {
            String::new()
        } else {
            unsafe { CStr::from_ptr(pwd.pw_gecos) }
                .to_string_lossy()
                .into_owned()
        };
        let full = gecos.split(',').next().unwrap_or("").trim();
        let real_name = if full.is_empty() {
            name.clone()
        } else {
            clean(full, 64)
        };
        Some(Identity {
            uid,
            name,
            real_name,
        })
    }

    /// The letter in the avatar.
    pub fn initial(&self) -> String {
        self.real_name
            .chars()
            .find(|c| c.is_alphanumeric())
            .map(|c| c.to_uppercase().collect())
            .unwrap_or_default()
    }
}

/// The users of polkit's `a(sa{sv})`: `unix-user` with a `uid`, known to the
/// system and with a name that fits on the helper's line. polkitd expands
/// groups to users itself; anything else is skipped. The current user goes
/// first (as polkit-gnome picks it).
pub fn identities_from(kinds: &[(String, Option<u32>)], me: u32) -> Vec<Identity> {
    let mut out: Vec<Identity> = Vec::new();
    for (kind, uid) in kinds {
        let (true, Some(uid)) = (kind == "unix-user", *uid) else {
            continue;
        };
        if out.iter().any(|i| i.uid == uid) {
            continue;
        }
        if let Some(id) =
            Identity::for_uid(uid).filter(|i| crate::helper::fits_a_line(&i.name, 256))
        {
            out.push(id);
        }
    }
    if let Some(at) = out.iter().position(|i| i.uid == me) {
        let mine = out.remove(at);
        out.insert(0, mine);
    }
    out
}

/// Text from elsewhere made safe to show: no control characters (a newline
/// could fake a second line), no bidirectional overrides (they can reverse
/// what a name seems to say), spaces folded, at most `max` characters.
pub fn clean(s: &str, max: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max * 4));
    let mut n = 0;
    let mut space = false;
    for c in s.chars() {
        let c = if c.is_whitespace() { ' ' } else { c };
        if c.is_control() || is_invisible_format(c) {
            continue;
        }
        if c == ' ' {
            if space || out.is_empty() {
                continue;
            }
            space = true;
        } else {
            space = false;
        }
        if n == max {
            out.truncate(out.trim_end().len());
            out.push('…');
            return out;
        }
        out.push(c);
        n += 1;
    }
    out.truncate(out.trim_end().len());
    out
}

fn is_invisible_format(c: char) -> bool {
    matches!(c,
        '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2069}' | '\u{FEFF}' | '\u{061C}' | '\u{00AD}')
}

/// A process as the kernel describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    /// The executable's real path (`/proc/<pid>/exe`), when readable.
    pub exe: Option<PathBuf>,
    /// The kernel's short name (`comm`).
    pub comm: String,
    pub ppid: Option<u32>,
}

impl Process {
    pub fn read(pid: u32) -> Option<Process> {
        Self::read_in(Path::new("/proc"), pid)
    }

    fn read_in(proc_root: &Path, pid: u32) -> Option<Process> {
        if pid == 0 {
            return None;
        }
        let dir = proc_root.join(pid.to_string());
        let stat = std::fs::read_to_string(dir.join("stat")).ok()?;
        // "pid (comm) state ppid ...": comm may hold spaces and parentheses.
        let open = stat.find('(')?;
        let close = stat.rfind(')').filter(|&c| c > open)?;
        let comm = clean(&stat[open + 1..close], 32);
        let ppid = stat[close + 1..]
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok());
        let exe = std::fs::read_link(dir.join("exe")).ok();
        Some(Process {
            pid,
            exe,
            comm,
            ppid,
        })
    }

    /// How Details shows it: the executable's full path (a copy in /tmp
    /// does not pass for the real one), else the kernel's name for it.
    pub fn shown(&self) -> String {
        self.exe
            .as_deref()
            .map(|p| clean(&p.to_string_lossy(), 120))
            .unwrap_or_else(|| self.comm.clone())
    }

    /// The executable's file name, when it is readable.
    fn file_name(&self) -> Option<String> {
        self.exe
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| n.to_string_lossy().into_owned())
    }
}

/// Programs that only stand between an app and polkit (a shell, a launcher):
/// the app is above them. They count only as the system's own files (see
/// [`AppLookup::is_system`]). Interpreters are not here: a script asks for
/// itself, not for whoever started it.
const GO_BETWEENS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "tcsh",
    "nu",
    "env",
    "sudo",
    "pkexec",
    "systemd-run",
    "flatpak-spawn",
    "timeout",
    "nohup",
    "setsid",
    "lume-update-helper",
];

/// Who asked: the app shown in the title (with its icon) and the processes
/// listed in Details.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Requester {
    /// The app's name ("Settings", "Foot"), only when it is certain (see the
    /// module); empty otherwise, and the title says "An application".
    pub name: String,
    /// The app's icon (theme name or path), with the name.
    pub icon: Option<String>,
    /// "/usr/bin/lume-settings (pid 4312)", and for pkexec
    /// "pkexec (pid 9), from /usr/bin/zsh (pid 8)".
    pub chain: String,
}

/// The apps of the system, known by their executable.
pub trait AppLookup {
    /// (name, icon) of the system desktop entry that runs exactly `exe` (a
    /// real path, as /proc gives it), when `exe` is a file of the system.
    fn app_for(&self, exe: &Path) -> Option<(String, String)>;
    /// Whether `exe` is the system's: it and every directory above it are
    /// root's and nobody else can write them.
    fn is_system(&self, exe: &Path) -> bool;
}

impl Requester {
    /// From polkitd's own details (`polkit.subject-pid`, `polkit.caller-pid`;
    /// polkitd writes them over anything a caller sent), walking up from the
    /// subject to the first program that is an app.
    pub fn find(details: &HashMap<String, String>, apps: &dyn AppLookup) -> Requester {
        Self::find_with(details, apps, &Process::read)
    }

    fn find_with(
        details: &HashMap<String, String>,
        apps: &dyn AppLookup,
        read: &dyn Fn(u32) -> Option<Process>,
    ) -> Requester {
        let pid = |k: &str| {
            details
                .get(k)
                .and_then(|v| v.trim().parse::<u32>().ok())
                .filter(|&p| p > 0)
        };
        let subject = pid("polkit.subject-pid").and_then(read);
        let caller = pid("polkit.caller-pid").and_then(read);
        let label = |p: &Process| format!("{} (pid {})", p.shown(), p.pid);

        let chain = match (&caller, &subject) {
            (Some(c), Some(s)) if c.pid != s.pid => format!("{}, from {}", label(c), label(s)),
            (_, Some(s)) => label(s),
            (Some(c), None) => label(c),
            (None, None) => String::new(),
        };

        // The app: the subject, or above it through go-betweens of the system
        // only. The first process that is neither ends the search unnamed.
        let mut seen = subject.or(caller);
        let mut found = None;
        for _ in 0..8 {
            let Some(p) = seen.take() else { break };
            let Some(exe) = p.exe.as_deref() else { break };
            if let Some((name, icon)) = apps.app_for(exe) {
                found = Some((clean(&name, 40), icon));
                break;
            }
            let go_between = p
                .file_name()
                .is_some_and(|n| GO_BETWEENS.contains(&n.as_str()))
                && apps.is_system(exe);
            if !go_between || p.pid <= 1 {
                break;
            }
            seen = p.ppid.filter(|&pp| pp > 1).and_then(read);
        }
        match found {
            Some((name, icon)) => Requester {
                name,
                icon: Some(icon),
                chain,
            },
            None => Requester {
                name: String::new(),
                icon: None,
                chain,
            },
        }
    }
}

/// Where the system's desktop entries are: root's directories only, never
/// the user's (~/.local/share/applications) nor `$XDG_DATA_DIRS`.
const SYSTEM_APPLICATIONS: &[&str] = &["/usr/share/applications", "/usr/local/share/applications"];
/// Where an `Exec=` without a path is looked for: the system's own `PATH`.
const SYSTEM_PATH: &[&str] = &[
    "/usr/local/sbin",
    "/usr/local/bin",
    "/usr/sbin",
    "/usr/bin",
    "/sbin",
    "/bin",
];

/// Whether `path` and every directory above it belong to root and only root
/// may write them (a group or world writable directory lets others swap
/// what is inside).
pub fn system_owned(path: &Path) -> bool {
    let mut at = Some(path);
    while let Some(p) = at {
        match std::fs::symlink_metadata(p) {
            Ok(m) if m.uid() == 0 && m.mode() & 0o022 == 0 => {}
            _ => return false,
        }
        at = p.parent();
    }
    true
}

/// The system's desktop entries, by the real path of what their `Exec=`
/// runs.
pub struct DesktopApps {
    by_exe: HashMap<PathBuf, (String, String)>,
}

impl DesktopApps {
    pub fn load() -> DesktopApps {
        let dirs: Vec<PathBuf> = SYSTEM_APPLICATIONS
            .iter()
            .map(PathBuf::from)
            .filter(|d| system_owned(d))
            .collect();
        let index = lume_shell_core::notifications::apps::Index::load_from(&dirs);
        let mut by_exe = HashMap::new();
        // Visible entries win over hidden ones for the same program.
        let mut entries: Vec<_> = index.entries().iter().collect();
        entries.sort_by_key(|e| e.no_display);
        for e in entries {
            if let Some(exe) = exec_path(&e.exec) {
                by_exe
                    .entry(exe)
                    .or_insert_with(|| (e.name.clone(), e.icon.clone()));
            }
        }
        DesktopApps { by_exe }
    }

    /// Loaded once, and again only when an applications directory changed
    /// (a package added or removed an entry).
    pub fn cached() -> Arc<DesktopApps> {
        type Cache = Option<(Vec<Option<SystemTime>>, Arc<DesktopApps>)>;
        static CACHE: Mutex<Cache> = Mutex::new(None);
        let stamps: Vec<Option<SystemTime>> = SYSTEM_APPLICATIONS
            .iter()
            .map(|d| std::fs::metadata(d).and_then(|m| m.modified()).ok())
            .collect();
        let mut cache = CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((at, apps)) = cache.as_ref()
            && *at == stamps
        {
            return apps.clone();
        }
        let apps = Arc::new(DesktopApps::load());
        *cache = Some((stamps, apps.clone()));
        apps
    }
}

impl AppLookup for DesktopApps {
    fn app_for(&self, exe: &Path) -> Option<(String, String)> {
        let app = self.by_exe.get(exe)?;
        self.is_system(exe).then(|| app.clone())
    }

    fn is_system(&self, exe: &Path) -> bool {
        system_owned(exe)
    }
}

/// The word an `Exec=` line runs (unquoted), skipping `env VAR=x` prefixes.
fn exec_word(exec: &str) -> Option<&str> {
    let mut words = exec.split_whitespace().map(|w| w.trim_matches('"'));
    let mut w = words.next()?;
    if w.rsplit('/').next() == Some("env") {
        w = words.find(|w| !w.contains('=') && !w.starts_with('-'))?;
    }
    (!w.is_empty()).then_some(w)
}

/// The program an `Exec=` line runs (its file name).
#[cfg(test)]
fn exec_program(exec: &str) -> Option<&str> {
    exec_word(exec)?
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
}

/// The real path of what an `Exec=` line runs: an absolute path as it is,
/// a bare name through the system's `PATH`; symlinks resolved, as
/// `/proc/<pid>/exe` shows them.
pub fn exec_path(exec: &str) -> Option<PathBuf> {
    let w = exec_word(exec)?;
    let p = if w.starts_with('/') {
        PathBuf::from(w)
    } else if w.contains('/') {
        return None;
    } else {
        SYSTEM_PATH
            .iter()
            .map(|d| Path::new(d).join(w))
            .find(|p| p.is_file())?
    };
    std::fs::canonicalize(p).ok()
}

/// pkexec's action.
pub const PKEXEC_ACTION: &str = "org.freedesktop.policykit.exec";

/// What the dialog shows of one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub action_id: String,
    /// polkit's sentence (from the installed policy, or what a root caller
    /// such as pkexec passed).
    pub message: String,
    /// The action's icon name.
    pub icon_name: String,
    pub requester: Requester,
    /// The vendor of the action, when the policy is installed.
    pub vendor: Option<String>,
    /// What runs, for pkexec ("program", "command_line").
    pub program: Option<String>,
    pub identities: Vec<Identity>,
}

impl Shown {
    pub fn new(
        action_id: &str,
        message: &str,
        icon_name: &str,
        details: &HashMap<String, String>,
        identities: Vec<Identity>,
        requester: Requester,
    ) -> Shown {
        // pkexec's own details. Any caller may send details with these
        // names for other actions (only "polkit."-prefixed ones are polkitd's
        // to write), so they are not shown as what runs there.
        let program = (action_id == PKEXEC_ACTION)
            .then(|| {
                details
                    .get("command_line")
                    .or_else(|| details.get("program"))
            })
            .flatten()
            .map(|s| clean(s, 200))
            .filter(|s| !s.is_empty());
        Shown {
            action_id: clean(action_id, 120),
            message: clean(message, 300),
            icon_name: clean(icon_name, 120),
            requester,
            vendor: vendor_of(action_id),
            program,
            identities,
        }
    }

    /// "Settings wants to make changes."
    pub fn title(&self) -> String {
        if self.requester.name.is_empty() {
            "An application wants to make changes.".to_string()
        } else {
            format!("{} wants to make changes.", self.requester.name)
        }
    }
}

/// The vendor of `action_id`, from the policy file that declares it.
fn vendor_of(action_id: &str) -> Option<String> {
    let dirs = ["/usr/share/polkit-1/actions", "/etc/polkit-1/actions"];
    for dir in dirs {
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()) != Some("policy") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&p) else {
                continue;
            };
            if let Some(v) = vendor_in(&text, action_id) {
                return Some(v);
            }
        }
    }
    None
}

/// In a policy file: the `<vendor>` of the `<action>` with `action_id`, else
/// the file's own (the one before its first action). None when the file
/// does not declare that action.
fn vendor_in(policy: &str, action_id: &str) -> Option<String> {
    let tag = |s: &str| -> Option<String> {
        let v = s.split("<vendor>").nth(1)?.split("</vendor>").next()?;
        let v = clean(v, 60);
        (!v.is_empty()).then_some(v)
    };
    let head = policy.split("<action").next().unwrap_or("");
    for block in policy.split("<action").skip(1) {
        let block = block.split("</action>").next().unwrap_or("");
        let attrs = block.split('>').next().unwrap_or("");
        let id = attrs
            .split("id=")
            .nth(1)
            .and_then(|r| r.trim_start().strip_prefix('"'))
            .and_then(|r| r.split('"').next());
        if id == Some(action_id) {
            return tag(block).or_else(|| tag(head));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_keeps_one_line_and_no_tricks() {
        assert_eq!(
            clean("Settings\nAuthenticated! ", 80),
            "Settings Authenticated!"
        );
        assert_eq!(clean("evil\u{202E}txt.exe", 80), "eviltxt.exe");
        assert_eq!(clean("a\u{200B}b\u{FEFF}c", 80), "abc");
        assert_eq!(clean("  lots   of\tspace ", 80), "lots of space");
        assert_eq!(clean("abcdef", 3), "abc…");
        assert_eq!(clean("", 3), "");
    }

    #[test]
    fn the_current_user_resolves_and_goes_first() {
        let me = unsafe { libc::getuid() };
        let kinds = vec![
            ("unix-user".to_string(), Some(0)),
            ("unix-group".to_string(), Some(10)),
            ("unix-user".to_string(), Some(me)),
            ("unix-user".to_string(), Some(me)),
            ("unix-user".to_string(), Some(4_000_000_000)),
        ];
        let ids = identities_from(&kinds, me);
        assert_eq!(ids[0].uid, me);
        assert!(ids.iter().all(|i| i.uid != 4_000_000_000));
        assert_eq!(ids.iter().filter(|i| i.uid == me).count(), 1);
        if me != 0 {
            assert!(ids.iter().any(|i| i.uid == 0 && i.name == "root"));
        }
    }

    #[test]
    fn exec_lines() {
        assert_eq!(exec_program("lume-settings %U"), Some("lume-settings"));
        assert_eq!(exec_program("/usr/bin/lume-term"), Some("lume-term"));
        assert_eq!(
            exec_program("env GDK_BACKEND=x11 /opt/app/bin/app --x"),
            Some("app")
        );
        assert_eq!(exec_program("\"/usr/bin/foo\" %F"), Some("foo"));
        assert_eq!(exec_program(""), None);
    }

    /// The system's apps: Settings and Terminal; the system's files are
    /// those under /usr.
    struct Apps;
    impl AppLookup for Apps {
        fn app_for(&self, exe: &Path) -> Option<(String, String)> {
            match exe.to_str()? {
                "/usr/bin/lume-settings" => Some(("Settings".into(), "preferences-system".into())),
                "/usr/bin/lume-term" => Some(("Terminal".into(), "utilities-terminal".into())),
                _ => None,
            }
        }
        fn is_system(&self, exe: &Path) -> bool {
            exe.starts_with("/usr")
        }
    }

    fn table<'a>(list: &'a [(u32, &'a str, Option<u32>)]) -> impl Fn(u32) -> Option<Process> + 'a {
        move |pid| {
            list.iter().find(|p| p.0 == pid).map(|p| Process {
                pid: p.0,
                exe: Some(PathBuf::from(p.1)),
                comm: p.1.rsplit('/').next().unwrap_or("").into(),
                ppid: p.2,
            })
        }
    }

    fn asked_by(
        procs: &[(u32, &str, Option<u32>)],
        subject: u32,
        caller: Option<u32>,
    ) -> Requester {
        let read = table(procs);
        let mut d = HashMap::from([("polkit.subject-pid".to_string(), subject.to_string())]);
        if let Some(c) = caller {
            d.insert("polkit.caller-pid".into(), c.to_string());
        }
        Requester::find_with(&d, &Apps, &read)
    }

    #[test]
    fn pkexec_from_a_terminal_names_the_terminal() {
        let procs = [
            (2210, "/usr/bin/lume-term", Some(1000)),
            (8, "/usr/bin/zsh", Some(2210)),
            (9, "/usr/bin/pkexec", Some(8)),
        ];
        let r = asked_by(&procs, 8, Some(9));
        assert_eq!(r.name, "Terminal");
        assert_eq!(r.icon.as_deref(), Some("utilities-terminal"));
        assert_eq!(
            r.chain,
            "/usr/bin/pkexec (pid 9), from /usr/bin/zsh (pid 8)"
        );
    }

    #[test]
    fn a_copy_named_like_an_app_is_not_the_app() {
        // R-F74: /tmp/lume-settings passed for Settings by its file name.
        let r = asked_by(&[(50, "/tmp/lume-settings", Some(1))], 50, None);
        assert_eq!(r.name, "");
        assert_eq!(r.icon, None);
        assert_eq!(r.chain, "/tmp/lume-settings (pid 50)");
        let s = Shown::new("a.b", "msg", "", &HashMap::new(), vec![], r);
        assert_eq!(s.title(), "An application wants to make changes.");
    }

    #[test]
    fn only_the_systems_go_betweens_lead_up_to_the_app() {
        let term = (2210, "/usr/bin/lume-term", Some(1));
        // A "bash" of the user's under a terminal: it asks, not the terminal.
        let r = asked_by(&[term, (60, "/home/u/bin/bash", Some(2210))], 60, None);
        assert_eq!(r.name, "");
        // An interpreter runs a script that asks for itself.
        let r = asked_by(&[term, (70, "/usr/bin/python3", Some(2210))], 70, None);
        assert_eq!(r.name, "");
        // An unknown program of the system is not the terminal above it.
        let r = asked_by(&[term, (80, "/usr/bin/mystery", Some(2210))], 80, None);
        assert_eq!(r.name, "");
        // The system's shell is.
        let r = asked_by(&[term, (90, "/usr/bin/bash", Some(2210))], 90, None);
        assert_eq!(r.name, "Terminal");
    }

    #[test]
    fn an_unreadable_executable_is_not_named() {
        let read = |pid: u32| {
            (pid == 5).then(|| Process {
                pid: 5,
                exe: None,
                comm: "lume-settings".into(),
                ppid: Some(1),
            })
        };
        let d = HashMap::from([("polkit.subject-pid".to_string(), "5".to_string())]);
        let r = Requester::find_with(&d, &Apps, &read);
        assert_eq!(r.name, "");
        assert_eq!(r.chain, "lume-settings (pid 5)");
    }

    #[test]
    fn no_pid_no_name() {
        let read = table(&[]);
        let r = Requester::find_with(&HashMap::new(), &Apps, &read);
        assert_eq!(r, Requester::default());
        let s = Shown::new("a.b", "msg", "", &HashMap::new(), vec![], r);
        assert_eq!(s.title(), "An application wants to make changes.");
    }

    #[test]
    fn what_runs_is_shown_for_pkexec_only() {
        let d = HashMap::from([("command_line".to_string(), "/usr/bin/true".to_string())]);
        let s = Shown::new(PKEXEC_ACTION, "m", "", &d, vec![], Requester::default());
        assert_eq!(s.program.as_deref(), Some("/usr/bin/true"));
        let s = Shown::new(
            "org.example.other",
            "m",
            "",
            &d,
            vec![],
            Requester::default(),
        );
        assert_eq!(s.program, None);
    }

    #[test]
    fn the_vendor_of_the_action_itself() {
        let policy = r#"<policyconfig>
  <vendor>The Project</vendor>
  <action id="org.example.one">
    <description>One</description>
  </action>
  <action id="org.example.two">
    <vendor>Someone Else</vendor>
  </action>
  <action id="org.example.one.more"/>
</policyconfig>"#;
        assert_eq!(
            vendor_in(policy, "org.example.one").as_deref(),
            Some("The Project")
        );
        assert_eq!(
            vendor_in(policy, "org.example.two").as_deref(),
            Some("Someone Else")
        );
        assert_eq!(vendor_in(policy, "org.example"), None);
        assert_eq!(vendor_in(policy, "org.example.three"), None);
    }

    #[test]
    fn exec_paths_are_real_paths_of_the_system() {
        assert!(!system_owned(Path::new("/tmp")));
        let sh = exec_path("sh -c 'x'").expect("sh is on the system PATH");
        assert!(sh.is_absolute() && sh.is_file());
        assert_eq!(exec_path("bin/relative --x"), None);
        assert_eq!(exec_path("no-such-program-anywhere"), None);
    }

    #[test]
    fn reads_this_process() {
        let me = Process::read(std::process::id()).unwrap();
        assert!(me.exe.is_some());
        assert!(me.ppid.is_some());
    }
}
