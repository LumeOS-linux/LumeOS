// SPDX-License-Identifier: GPL-3.0-only

//! One authentication request as the dialog shows it: who asks (read by the
//! agent from /proc, not taken from the asking program), the action, polkit's
//! sentence and the users that may answer.

use std::collections::HashMap;
use std::ffi::CStr;
use std::path::{Path, PathBuf};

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
        let close = stat.rfind(')')?;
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

    /// The executable's file name, else the kernel's name.
    pub fn program(&self) -> String {
        self.exe
            .as_deref()
            .and_then(Path::file_name)
            .map(|n| clean(&n.to_string_lossy(), 48))
            .unwrap_or_else(|| self.comm.clone())
    }
}

/// Programs that stand between an app and polkit: the app is above them.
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
    "python3",
    "python",
    "perl",
    "node",
    "timeout",
    "nohup",
    "setsid",
    "script",
    "xargs",
    "lume-update-helper",
];

/// Who asked: the app shown in the title (with its icon) and the processes
/// listed in Details.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Requester {
    /// The app's name ("Settings", "Terminal") or the program's.
    pub name: String,
    /// The app's icon (theme name or path), when an app was found.
    pub icon: Option<String>,
    /// "lume-settings (pid 4312)", and for pkexec "pkexec (pid 9), from zsh (pid 8)".
    pub chain: String,
}

/// An app known by its executable.
pub trait AppLookup {
    /// (name, icon) of the desktop entry that runs `program`.
    fn app_for(&self, program: &str) -> Option<(String, String)>;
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
        let label = |p: &Process| format!("{} (pid {})", p.program(), p.pid);

        let chain = match (&caller, &subject) {
            (Some(c), Some(s)) if c.pid != s.pid => format!("{}, from {}", label(c), label(s)),
            (_, Some(s)) => label(s),
            (Some(c), None) => label(c),
            (None, None) => String::new(),
        };

        // The app: the subject or its nearest ancestor that has a desktop entry.
        let mut seen = subject.clone().or_else(|| caller.clone());
        let mut found = None;
        for _ in 0..8 {
            let Some(p) = seen.take() else { break };
            let program = p.program();
            if let Some((name, icon)) = apps.app_for(&program) {
                found = Some((clean(&name, 40), icon));
                break;
            }
            if !GO_BETWEENS.contains(&program.as_str()) && found.is_none() && p.pid > 1 {
                // An unknown program that is not a go-between: it is who asks.
                break;
            }
            seen = p.ppid.filter(|&pp| pp > 1).and_then(read);
        }
        let fallback = subject
            .as_ref()
            .or(caller.as_ref())
            .map(Process::program)
            .unwrap_or_default();
        match found {
            Some((name, icon)) => Requester {
                name,
                icon: Some(icon),
                chain,
            },
            None => Requester {
                name: fallback,
                icon: None,
                chain,
            },
        }
    }
}

/// The desktop entries, matched on the program their `Exec=` runs.
pub struct DesktopApps(lume_shell_core::notifications::apps::Index);

impl DesktopApps {
    pub fn load() -> DesktopApps {
        DesktopApps(lume_shell_core::notifications::apps::Index::load())
    }
}

impl AppLookup for DesktopApps {
    fn app_for(&self, program: &str) -> Option<(String, String)> {
        if program.is_empty() {
            return None;
        }
        self.0
            .entries()
            .iter()
            .filter(|e| exec_program(&e.exec) == Some(program))
            .min_by_key(|e| e.no_display)
            .map(|e| (e.name.clone(), e.icon.clone()))
    }
}

/// The program an `Exec=` line runs (its first word's file name), skipping
/// `env VAR=x` prefixes.
pub fn exec_program(exec: &str) -> Option<&str> {
    let mut words = exec.split_whitespace().map(|w| w.trim_matches('"'));
    let mut w = words.next()?;
    if w.rsplit('/').next() == Some("env") {
        w = words.find(|w| !w.contains('=') && !w.starts_with('-'))?;
    }
    w.rsplit('/').next().filter(|s| !s.is_empty())
}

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
        let program = details
            .get("command_line")
            .or_else(|| details.get("program"))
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

/// The `<vendor>` of the policy file that declares `action_id`.
fn vendor_of(action_id: &str) -> Option<String> {
    let dirs = ["/usr/share/polkit-1/actions", "/etc/polkit-1/actions"];
    let needle = format!("id=\"{action_id}\"");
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
            if !text.contains(&needle) {
                continue;
            }
            let v = text.split("<vendor>").nth(1)?.split("</vendor>").next()?;
            let v = clean(v, 60);
            return (!v.is_empty()).then_some(v);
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

    struct Apps;
    impl AppLookup for Apps {
        fn app_for(&self, program: &str) -> Option<(String, String)> {
            match program {
                "lume-settings" => Some(("Settings".into(), "preferences-system".into())),
                "lume-term" => Some(("Terminal".into(), "utilities-terminal".into())),
                _ => None,
            }
        }
    }

    fn table<'a>(list: &'a [(u32, &'a str, Option<u32>)]) -> impl Fn(u32) -> Option<Process> + 'a {
        move |pid| {
            list.iter().find(|p| p.0 == pid).map(|p| Process {
                pid: p.0,
                exe: Some(PathBuf::from(format!("/usr/bin/{}", p.1))),
                comm: p.1.into(),
                ppid: p.2,
            })
        }
    }

    #[test]
    fn pkexec_from_a_terminal_names_the_terminal() {
        let procs = [
            (2210, "lume-term", Some(1000)),
            (8, "zsh", Some(2210)),
            (9, "pkexec", Some(8)),
        ];
        let read = table(&procs);
        let d = HashMap::from([
            ("polkit.subject-pid".into(), "8".into()),
            ("polkit.caller-pid".into(), "9".into()),
        ]);
        let r = Requester::find_with(&d, &Apps, &read);
        assert_eq!(r.name, "Terminal");
        assert_eq!(r.icon.as_deref(), Some("utilities-terminal"));
        assert_eq!(r.chain, "pkexec (pid 9), from zsh (pid 8)");
    }

    #[test]
    fn an_unknown_program_is_named_as_it_is() {
        let procs = [(2210, "lume-term", Some(1)), (50, "mystery", Some(2210))];
        let read = table(&procs);
        let d = HashMap::from([("polkit.subject-pid".into(), "50".into())]);
        let r = Requester::find_with(&d, &Apps, &read);
        // Not the terminal above it: the program itself asks.
        assert_eq!(r.name, "mystery");
        assert_eq!(r.icon, None);
        assert_eq!(r.chain, "mystery (pid 50)");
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
    fn reads_this_process() {
        let me = Process::read(std::process::id()).unwrap();
        assert!(me.exe.is_some());
        assert!(me.ppid.is_some());
    }
}
