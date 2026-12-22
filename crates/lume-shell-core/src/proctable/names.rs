//! A readable name for a process, as the task manager's sampler
//! (scripts/procmon.py) gives them, and the app it belongs to.

use std::collections::HashSet;
use std::path::Path;
use std::sync::LazyLock;

pub(super) const SHELLS: [&str; 12] =
    ["zsh", "bash", "fish", "sh", "dash", "nu", "xonsh", "elvish", "ksh", "mksh", "tcsh", "csh"];

/// The sampler's own list: a group must be the same one to it.
pub(super) const TERMINALS: [&str; 22] = [
    "kitty", "foot", "alacritty", "wezterm-gui", "ghostty", "konsole", "gnome-terminal-", "xterm", "urxvt", "st", "tilix",
    "terminator", "kgx", "rio", "contour", "tmux: server", "zellij", "ptyxis-agent", "blackbox", "xfce4-terminal",
    "lxterminal", "qterminal",
];

/// A group named after one of these is named after its heaviest other process.
const WRAPPERS: [&str; 35] = [
    "env", "nohup", "setsid", "timeout", "nice", "ionice", "systemd-run", "flatpak-spawn", "bwrap", "uwsm", "uwsm-app",
    "app2unit", "sudo", "doas", "pkexec", "containerd-shim", "containerd-shim-runc-v2", "conmon", "catatonit", "tini",
    "dumb-init", "npm", "npx", "pnpm", "yarn", "uv", "uvx", "make", "start-hyprland", "lume-session-co", "xdg-open",
    "gtk-launch", "dbus-run-session", "script", "watch",
];

const CHROMIUMS: [&str; 14] = [
    "chrome", "chromium", "electron", "brave", "msedge", "vivaldi-bin", "opera", "thorium", "code", "slack", "discord",
    "obsidian", "spotify", "signal-desktop",
];

const GENERIC_SCRIPTS: [&str; 11] =
    ["index", "main", "cli", "server", "app", "start", "bin", "run", "__main__", "entry", "launcher"];

const SKIP_DIRS: [&str; 16] = [
    "dist", "build", "lib", "bin", "src", "out", "esm", "cjs", "node_modules", ".bin", "libexec", "share", "usr", "app",
    "resources", "app.asar",
];

/// Programs that are apps or known pieces, however they were started: the
/// executable, the name shown and the app whose icon is theirs (empty: none).
const KNOWN: [(&str, &str, &str); 31] = [
    ("chrome", "Google Chrome", "google-chrome"),
    ("chromium", "Chromium", "chromium"),
    ("brave", "Brave", "brave-browser"),
    ("msedge", "Microsoft Edge", "microsoft-edge"),
    ("vivaldi-bin", "Vivaldi", "vivaldi"),
    ("opera", "Opera", "opera"),
    ("thorium", "Thorium", "thorium-browser"),
    ("code", "Visual Studio Code", "code"),
    ("lume-files", "Files", "org.lumeos.Files"),
    ("lume-term", "Terminal", "org.lumeos.Term"),
    ("lume-edit", "Editor", "org.lumeos.Edit"),
    ("lume-calc", "Calculator", "org.lumeos.Calc"),
    ("lume-player", "Player", "org.lumeos.Player"),
    ("lume-viewer", "Viewer", "org.lumeos.Viewer"),
    ("lume-settings", "Settings", "org.lumeos.Settings"),
    ("lume-monitor", "Monitor", "org.lumeos.Monitor"),
    ("lume-dive", "Dive", "lume-dive"),
    ("lume-dived", "Dive Helper", "lume-dive"),
    ("lume-bar", "Menu Bar", ""),
    ("lume-desktop", "Desktop", ""),
    ("lume-comp", "Compositor", ""),
    ("lume-launcherd", "Launcher", ""),
    ("lume-launcher-ui", "Launcher", ""),
    ("lume-launchpad", "Launchpad", ""),
    ("asterly-pyxis", "Pyxis", "asterly-pyxis"),
    ("asterly-graphee", "Graphee", "asterly-graphee"),
    ("dockerd", "Docker", "docker"),
    ("containerd", "containerd", "docker"),
    ("tailscaled", "Tailscale", "tailscale"),
    ("virt-manager", "Virtual Machine Manager", "virt-manager"),
    ("libvirtd", "Virtual Machine Service", "virt-manager"),
];

pub(super) fn known(exe: &str) -> Option<(&'static str, &'static str)> {
    let exe = exe.strip_suffix(".appimage").or_else(|| exe.strip_suffix(".AppImage")).unwrap_or(exe);
    KNOWN.iter().find(|(e, ..)| *e == exe).map(|(_, name, icon)| (*name, *icon))
}

pub(super) fn base(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `/proc/<pid>/cmdline` in words. Some programs (Chrome, Electron) rewrite
/// theirs into one string: split back when it starts with a path, unless all
/// of it is one.
pub(super) fn words(raw: &[u8]) -> Vec<String> {
    let mut out: Vec<String> =
        raw.split(|b| *b == 0).filter(|w| !w.is_empty()).map(|w| String::from_utf8_lossy(w).into_owned()).collect();
    if let [one] = out.as_slice()
        && one.starts_with('/')
        && one.contains(' ')
        && !Path::new(one).exists()
    {
        out = one.split(' ').filter(|w| !w.is_empty()).map(str::to_owned).collect();
    }
    out
}

fn first_word(argv: &[String]) -> &str {
    argv.first().map_or("", |a| base(a.split(' ').next().unwrap_or(a)))
}

pub(super) fn is_shell(comm: &str, argv: &[String]) -> bool {
    SHELLS.contains(&comm) || SHELLS.contains(&first_word(argv))
}

pub(super) fn is_wrapper(comm: &str, argv: &[String]) -> bool {
    is_shell(comm, argv) || WRAPPERS.contains(&comm) || WRAPPERS.contains(&first_word(argv))
}

fn is_interpreter(name: &str) -> bool {
    const PLAIN: [&str; 15] = [
        "node", "nodejs", "bun", "deno", "ruby", "perl", "lua", "luajit", "java", "Rscript", "dotnet", "mono", "gjs", "tsx",
        "ts-node",
    ];
    let digits = |rest: &str| rest.chars().all(|c| c.is_ascii_digit() || c == '.');
    PLAIN.contains(&name) || ["python", "pypy", "php"].iter().any(|p| name.strip_prefix(p).is_some_and(digits))
}

/// A readable name for one process.
pub(super) fn pretty(comm: &str, argv: &[String]) -> String {
    let Some(a0) = argv.first() else { return comm.to_string() };
    // A title written in its place: "postgres: checkpointer".
    if argv.len() == 1 && a0.contains(' ') && !a0.starts_with('/') {
        return cut(a0);
    }
    let exe = base(a0);
    if let Some(guest) = guest(exe, argv) {
        return guest;
    }
    if CHROMIUMS.contains(&comm) || CHROMIUMS.contains(&exe) {
        let kind = argv.iter().find_map(|a| a.strip_prefix("--type="));
        return match kind {
            None if exe == "electron" => argv[1..]
                .iter()
                .find(|a| !a.starts_with('-'))
                .map_or_else(|| "Electron".into(), |a| script_label(a)),
            None => known(exe).map_or_else(|| cut(exe), |(name, _)| name.into()),
            Some("renderer") if argv.iter().any(|a| a == "--extension-process") => "Extension".into(),
            Some("renderer") => "Renderer".into(),
            Some("gpu-process") => "GPU process".into(),
            Some("crashpad-handler") => "Crash handler".into(),
            Some("utility") => {
                let sub = argv.iter().find_map(|a| a.strip_prefix("--utility-sub-type=")).unwrap_or("utility");
                service(sub)
            }
            Some(other) => sentence(other),
        };
    }
    if (is_interpreter(exe) || is_interpreter(comm))
        && let Some(script) = script(argv)
    {
        return script;
    }
    if let Some((name, _)) = known(exe) {
        return name.into();
    }
    if exe.is_empty() || exe == "." { comm.to_string() } else { cut(exe) }
}

/// What a title says before its details: "postgres: checkpointer" is
/// postgres.
pub(super) fn plain(title: &str) -> &str {
    title.split(':').next().map(str::trim).filter(|t| !t.is_empty()).unwrap_or(title)
}

/// A virtual machine goes by its guest's name.
fn guest(exe: &str, argv: &[String]) -> Option<String> {
    if !exe.starts_with("qemu-system") {
        return None;
    }
    let at = argv.iter().position(|a| a == "-name")?;
    let name = argv.get(at + 1)?;
    let name = name.split(',').find_map(|p| p.strip_prefix("guest=")).or_else(|| name.split(',').next())?;
    (!name.is_empty()).then(|| cut(name))
}

pub(super) fn is_guest(exe: &str) -> bool {
    exe.starts_with("qemu-system")
}

/// `network.mojom.NetworkService`: "Network".
fn service(sub: &str) -> String {
    match sub.split('.').next().unwrap_or(sub) {
        "network" => "Network service".into(),
        "storage" => "Storage service".into(),
        "audio" => "Audio service".into(),
        other => sentence(other),
    }
}

fn sentence(word: &str) -> String {
    let word = word.replace(['-', '_'], " ");
    let mut chars = word.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

fn cut(name: &str) -> String {
    name.chars().take(60).collect()
}

/// The script an interpreter runs.
fn script(argv: &[String]) -> Option<String> {
    let mut args = argv[1..].iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-m" => return args.next().map(|m| cut(m.split('.').next().unwrap_or(m))),
            "-c" | "-e" | "--eval" => return None,
            // The ones with a value of their own.
            "-r" | "--require" | "--import" | "--loader" | "-X" | "-W" | "--max-old-space-size" | "--inspect-port" | "-cp"
            | "-classpath" => {
                args.next();
            }
            a if a.starts_with('-') => {}
            a => return Some(script_label(a)),
        }
    }
    None
}

fn script_label(path: &str) -> String {
    let path = path.trim_end_matches('/');
    let file = base(path);
    let stem = [".mjs", ".js", ".cjs", ".ts", ".py", ".rb", ".pl", ".php", ".lua", ".jar", ".asar"]
        .iter()
        .find_map(|e| file.strip_suffix(e))
        .unwrap_or(file);
    if !GENERIC_SCRIPTS.contains(&stem.to_lowercase().as_str()) && !SKIP_DIRS.contains(&stem) {
        return cut(stem);
    }
    let dir = path.rsplit('/').skip(1).find(|d| !d.is_empty() && !d.starts_with('.') && !SKIP_DIRS.contains(d));
    cut(dir.unwrap_or(if stem.is_empty() { file } else { stem }))
}

/// The app a systemd unit was made for: `app-com.google.Chrome-23881.scope`
/// is com.google.Chrome's, `app-Hyprland-kitty@a1b2.service` kitty's.
pub(super) fn app_of_unit(unit: &str) -> Option<String> {
    let name = unit.strip_prefix("app-")?;
    let name = name.strip_suffix(".scope").or_else(|| name.strip_suffix(".service"))?;
    let name = name.split('@').next()?;
    let name = match name.rsplit_once('-') {
        Some((head, tail)) if !head.is_empty() && is_number(tail) => head,
        _ => name,
    };
    let name = [
        "Hyprland-", "hyprland-", "lume\\x2dcomp-", "lume-comp-", "niri-", "sway-", "gnome-", "flatpak-", "kde-", "wayland-",
    ]
    .iter()
    .find_map(|p| name.strip_prefix(p).filter(|n| !n.is_empty()))
    .unwrap_or(name);
    Some(name.replace("\\x2d", "-"))
}

/// A process's id, or the random id some launchers write in its place.
fn is_number(tail: &str) -> bool {
    let decimal = !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit());
    decimal || (tail.len() >= 8 && tail.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

/// Whether ending what runs in this unit would end the session: the user
/// manager, the login's own scope, the buses, uwsm's session units (not
/// `wayland-wm@`: the apps a compositor starts live there). The sampler that
/// sends the signals (scripts/procmon.py `SESSION_UNIT`) has the last word:
/// this only greys the button.
pub(super) fn is_session_unit(unit: &str) -> bool {
    matches!(unit, "init.scope" | "dbus.service" | "dbus-broker.service" | "at-spi-dbus-bus.service")
        || (unit.starts_with("session-") && unit.ends_with(".scope"))
        || (unit.starts_with("wayland-") && !unit.starts_with("wayland-wm@"))
}

/// The pieces of the session (the bar, the desktop, the lock screen, the
/// buses...), one a line, as the sampler that sends the signals lists them:
/// cut out of it, so that there is one list.
const PIECES: &str = between(include_str!("../../../../scripts/procmon.py"), "SESSION_PIECES = set(\"\"\"\n", "\"\"\"");

// Nothing is built that would let them be ended: the list moved, or lost them.
const _: () = {
    assert!(find(PIECES.as_bytes(), b"\nlume-bar\n", 0).is_some(), "procmon.py's SESSION_PIECES has no lume-bar");
    assert!(find(PIECES.as_bytes(), b"\nlume-desktop\n", 0).is_some(), "procmon.py's SESSION_PIECES has no lume-desktop");
    assert!(find(PIECES.as_bytes(), b"\nlume-lock\n", 0).is_some(), "procmon.py's SESSION_PIECES has no lume-lock");
};

/// Where `what` is in `text`, from `at` on.
const fn find(text: &[u8], what: &[u8], mut at: usize) -> Option<usize> {
    while at + what.len() <= text.len() {
        let mut same = 0;
        while same < what.len() && text[at + same] == what[same] {
            same += 1;
        }
        if same == what.len() {
            return Some(at);
        }
        at += 1;
    }
    None
}

/// What is between `open` and the next `close`. It does not build without.
const fn between(text: &'static str, open: &str, close: &str) -> &'static str {
    let bytes = text.as_bytes();
    let Some(at) = find(bytes, open.as_bytes(), 0) else { panic!("scripts/procmon.py has no SESSION_PIECES as read here") };
    let from = at + open.len();
    let Some(to) = find(bytes, close.as_bytes(), from) else { panic!("scripts/procmon.py's SESSION_PIECES has no end") };
    match std::str::from_utf8(bytes.split_at(to).0.split_at(from).1) {
        Ok(list) => list,
        Err(_) => panic!("scripts/procmon.py's SESSION_PIECES is no text"),
    }
}

fn pieces() -> &'static HashSet<&'static str> {
    static SET: LazyLock<HashSet<&'static str>> = LazyLock::new(|| PIECES.split_whitespace().collect());
    &SET
}

/// Whether it is one of them, by its name or, run by a shell, by its
/// script's (scripts/procmon.py `piece`).
pub(super) fn is_piece(comm: &str, argv: &[String]) -> bool {
    // As the kernel cuts them, at 15 characters.
    if pieces().iter().any(|p| p.get(..15).unwrap_or(p) == comm) {
        return true;
    }
    let mut words = argv.iter().map(|a| base(a));
    let Some(mut word) = words.next() else { return false };
    if SHELLS.contains(&word) {
        word = words.next().unwrap_or(word);
    }
    pieces().contains(word.strip_suffix(".sh").unwrap_or(word))
}

/// The names it may go by: its own, its executable's and, of a shell, a
/// launcher or an interpreter, what it runs. Another program's first word is
/// a file, and may have any name.
pub(super) fn called<'a>(comm: &'a str, argv: &'a [String]) -> Vec<&'a str> {
    let runs = is_wrapper(comm, argv) || is_interpreter(first_word(argv)) || is_interpreter(comm);
    let words = if runs { 2 } else { 1 };
    std::iter::once(comm).chain(argv.iter().take(words).map(|a| base(a))).collect()
}

/// Which program it is, for a person: None for what only serves another (a
/// shell, a launcher, a browser's own processes).
pub(super) fn program(comm: &str, argv: &[String]) -> Option<String> {
    let exe = argv.first().map_or(comm, |a| base(a));
    let helper = argv.iter().any(|a| a.starts_with("--type=")) || exe.contains("crashpad");
    (!helper && !is_wrapper(comm, argv)).then(|| plain(&pretty(comm, argv)).to_string())
}

/// The process a unit was made for, when its name tells:
/// `app-org.x.Y-23881.scope`.
pub(super) fn pid_of_unit(unit: &str) -> Option<u32> {
    unit.strip_suffix(".scope")?.rsplit_once('-')?.1.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(line: &str) -> Vec<String> {
        line.split('|').map(str::to_owned).collect()
    }

    #[test]
    fn names_are_what_a_person_calls_it() {
        for (comm, line, name) in [
            ("chrome", "/opt/google/chrome/chrome|--x", "Google Chrome"),
            ("chrome", "/opt/google/chrome/chrome|--type=renderer", "Renderer"),
            ("chrome", "/opt/google/chrome/chrome|--type=renderer|--extension-process", "Extension"),
            ("chrome", "/opt/google/chrome/chrome|--type=utility|--utility-sub-type=audio.mojom.AudioService", "Audio service"),
            ("electron", "/usr/lib/electron|--flag|/usr/share/slackish/app.asar", "slackish"),
            ("node", "node|/home/g/.npm/lib/node_modules/@x/claude-code/cli.js", "claude-code"),
            ("python3", "python3|-m|http.server|80", "http"),
            ("python3.12", "/usr/bin/python3.12|-c|print()", "python3.12"),
            ("postgres", "postgres: checkpointer ", "postgres: checkpointer "),
            ("lume-files", "/usr/bin/lume-files|--daemon", "Files"),
            ("qemu-system-x86", "/usr/bin/qemu-system-x86_64|-name|guest=win11,debug-threads=on|-m|8", "win11"),
            ("sleep", "sleep|5", "sleep"),
        ] {
            assert_eq!(pretty(comm, &argv(line)), name, "{line}");
        }
        assert_eq!(pretty("kworker/0:1", &[]), "kworker/0:1");
        assert_eq!((plain("postgres: checkpointer "), plain("node"), plain(":1")), ("postgres", "node", ":1"));
    }

    #[test]
    fn a_rewritten_command_line_is_split_back() {
        assert_eq!(words(b"/opt/x/chrome --type=zygote --y\0\0"), ["/opt/x/chrome", "--type=zygote", "--y"]);
        assert_eq!(words(b"next-server (v15)\0"), ["next-server (v15)"]);
        assert_eq!(words(b""), Vec::<String>::new());
        // A program whose folder has a space, with nothing after it.
        let dir = std::env::temp_dir().join(format!("proctable words {}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tool = dir.join("tool").to_string_lossy().into_owned();
        std::fs::write(&tool, "").unwrap();
        let argv = words(format!("{tool}\0").as_bytes());
        assert_eq!((argv.len(), pretty("tool", &argv).as_str()), (1, "tool"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_pieces_are_procmon_py_s() {
        assert!(pieces().len() > 25, "the list is not where it was");
        for (comm, line, piece) in [
            ("lume-bar", "lume-bar", true),
            ("lume-desktop", "/usr/bin/lume-desktop", true),
            ("lume-lock", "lume-lock", true),
            ("lume-lock-sessi", "/x/lume-lock-session", true),
            ("bash", "bash|/x/lume-lock-session|--_supervise", true),
            ("bash", "bash|/x/lock.sh", true),
            ("dbus-broker-lau", "dbus-broker-launch", true),
            ("bash", "bash|-c|lume-bar", false),
            ("lume-settings", "lume-settings", false),
            ("lume-monitor", "lume-monitor|prewarm", false),
            ("nvim", "nvim|lume-bar", false),
            ("lume-comp", "lume-comp", false),
        ] {
            assert_eq!(is_piece(comm, &argv(line)), piece, "{line}");
        }
    }

    #[test]
    fn a_program_is_not_what_serves_another() {
        let of = |comm: &str, line: &str| program(comm, &argv(line));
        assert_eq!(of("code", "/opt/code/code|--x").as_deref(), Some("Visual Studio Code"));
        assert_eq!(of("node", "node|/x/claude-code/cli.js").as_deref(), Some("claude-code"));
        assert_eq!(of("chrome", "/opt/google/chrome/chrome|--type=renderer"), None);
        assert_eq!(of("chrome_crashpad", "/opt/google/chrome/chrome_crashpad_handler|--x"), None);
        assert_eq!(of("zsh", "-zsh"), None);
        assert_eq!((pid_of_unit("app-lume\\x2dterm-812.scope"), pid_of_unit("app-kitty@a1b2.service")), (Some(812), None));
    }

    #[test]
    fn a_unit_names_its_app() {
        for (unit, app) in [
            ("app-com.google.Chrome-23881.scope", Some("com.google.Chrome")),
            ("app-Hyprland-kitty@a1b2c3d4.service", Some("kitty")),
            ("app-lume\\x2dfiles-812.scope", Some("lume-files")),
            ("app-org.lumeos.Files-1f2e3d4c.scope", Some("org.lumeos.Files")),
            ("app-gnome-org.x.Y-77.scope", Some("org.x.Y")),
            ("dbus.service", None),
            ("session-3.scope", None),
        ] {
            assert_eq!(app_of_unit(unit).as_deref(), app, "{unit}");
        }
    }

    #[test]
    fn the_session_s_units_are_the_ones_procmon_py_protects() {
        for (unit, session) in [
            ("init.scope", true),
            ("session-2.scope", true),
            ("dbus-broker.service", true),
            ("wayland-session-bindpid@9.service", true),
            ("wayland-wm@lume.service", false),
            ("app-x-1.scope", false),
            ("pipewire.service", false),
        ] {
            assert_eq!(is_session_unit(unit), session, "{unit}");
        }
    }
}
