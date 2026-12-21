//! `~/.config/lumeos/idle.toml`: what `lume-idle` does after how long.
//!
//! Settings → Power writes the `[timeouts]` table (and leaves the rest of
//! the file as the user wrote it); `lume-idle` reads the whole file and
//! reloads it when it changes. The first time `lume-idle` runs without this
//! file it is created from the old `~/.config/hypr/hypridle.conf` (its
//! listeners, its `general` switches) and the idle keys of `settings.json`.

use std::path::{Path, PathBuf};

use toml_edit::{DocumentMut, Item, Table, value};

use crate::power::Idle;

/// Locks and waits for the lock to be confirmed (`--ready-fd`), then returns.
pub const DEFAULT_LOCK_CMD: &str = "lume-lock-session --now --detach";

/// The shell's defaults (Idle::from_store with an empty settings.json).
pub const DEFAULT_IDLE: Idle = Idle { lock: 5, dpms: 6, suspend_battery: 15, suspend_ac: 0 };

/// An extra listener: commands after `timeout` seconds idle
/// and on the next activity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listener {
    pub timeout: u64,
    pub on_timeout: String,
    pub on_resume: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// Minutes; 0 = never. `dpms` is the screens going off.
    pub idle: Idle,
    pub lock_cmd: String,
    /// Run before suspend; the sleep delay lock is held until it returns.
    /// Empty: nothing.
    pub before_sleep_cmd: String,
    /// Run after waking, once the screens are back on. Empty: nothing.
    pub after_sleep_cmd: String,
    pub ignore_dbus_inhibit: bool,
    pub ignore_systemd_inhibit: bool,
    pub listeners: Vec<Listener>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            idle: DEFAULT_IDLE,
            lock_cmd: DEFAULT_LOCK_CMD.into(),
            before_sleep_cmd: DEFAULT_LOCK_CMD.into(),
            after_sleep_cmd: String::new(),
            ignore_dbus_inhibit: false,
            ignore_systemd_inhibit: false,
            listeners: Vec::new(),
        }
    }
}

fn config_home() -> PathBuf {
    match std::env::var("XDG_CONFIG_HOME") {
        Ok(s) if !s.is_empty() => PathBuf::from(s),
        _ => PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".config"),
    }
}

pub fn path() -> PathBuf {
    config_home().join("lumeos/idle.toml")
}

/// hypridle's file, read once to create `idle.toml`.
pub fn legacy_hypridle_path() -> PathBuf {
    config_home().join("hypr/hypridle.conf")
}

fn int(t: &Table, key: &str, default: i64) -> i64 {
    t.get(key).and_then(Item::as_integer).map(|v| v.max(0)).unwrap_or(default)
}

fn string(t: &Table, key: &str, default: &str) -> String {
    t.get(key).and_then(Item::as_str).map(str::to_string).unwrap_or_else(|| default.to_string())
}

fn boolean(t: &Table, key: &str) -> bool {
    t.get(key).and_then(Item::as_bool).unwrap_or(false)
}

/// Reads `idle.toml`. Missing keys take the defaults; a file that is not
/// TOML is an error (the daemon keeps what it had).
pub fn parse(s: &str) -> Result<Config, String> {
    let doc: DocumentMut = s.parse().map_err(|e| format!("idle.toml: {e}"))?;
    let empty = Table::new();
    let t = doc.get("timeouts").and_then(Item::as_table).unwrap_or(&empty);
    let g = doc.get("general").and_then(Item::as_table).unwrap_or(&empty);
    let d = DEFAULT_IDLE;
    let idle = Idle {
        lock: int(t, "lock", d.lock),
        dpms: int(t, "screen_off", d.dpms),
        suspend_battery: int(t, "suspend_battery", d.suspend_battery),
        suspend_ac: int(t, "suspend_ac", d.suspend_ac),
    };
    let lock_cmd = string(g, "lock_cmd", DEFAULT_LOCK_CMD);
    let mut listeners = Vec::new();
    if let Some(arr) = doc.get("listener").and_then(Item::as_array_of_tables) {
        for l in arr.iter() {
            let timeout = int(l, "timeout", 0) as u64;
            let on_timeout = string(l, "on_timeout", "");
            let on_resume = string(l, "on_resume", "");
            if timeout > 0 && !(on_timeout.is_empty() && on_resume.is_empty()) {
                listeners.push(Listener { timeout, on_timeout, on_resume });
            }
        }
    }
    Ok(Config {
        idle,
        before_sleep_cmd: string(g, "before_sleep_cmd", &lock_cmd),
        lock_cmd,
        after_sleep_cmd: string(g, "after_sleep_cmd", ""),
        ignore_dbus_inhibit: boolean(g, "ignore_dbus_inhibit"),
        ignore_systemd_inhibit: boolean(g, "ignore_systemd_inhibit"),
        listeners,
    })
}

fn quote(s: &str) -> String {
    value(s).to_string().trim().to_string()
}

/// A new `idle.toml`, commented.
pub fn render(cfg: &Config) -> String {
    let i = cfg.idle;
    let mut out = format!(
        "# LumeOS idle daemon (lume-idle).\n\
         # Settings → Power writes the [timeouts] table; the rest is yours to edit.\n\
         # lume-idle reloads this file when it changes.\n\
         \n\
         [timeouts]\n\
         # Minutes without input; 0 = never.\n\
         lock = {}\n\
         screen_off = {}\n\
         suspend_battery = {}  # running on battery\n\
         suspend_ac = {}       # plugged in (a desktop always uses this one)\n\
         \n\
         [general]\n\
         lock_cmd = {}\n\
         # Before suspend; lume-idle holds logind's sleep delay until it returns.\n\
         before_sleep_cmd = {}\n\
         # After waking, once lume-idle turned the screens back on.\n\
         after_sleep_cmd = {}\n\
         # Apps that ask to stay awake: org.freedesktop.ScreenSaver.Inhibit and\n\
         # logind \"idle\" locks. Surfaces with zwp_idle_inhibit are the compositor's.\n\
         ignore_dbus_inhibit = {}\n\
         ignore_systemd_inhibit = {}\n",
        i.lock,
        i.dpms,
        i.suspend_battery,
        i.suspend_ac,
        quote(&cfg.lock_cmd),
        quote(&cfg.before_sleep_cmd),
        quote(&cfg.after_sleep_cmd),
        cfg.ignore_dbus_inhibit,
        cfg.ignore_systemd_inhibit,
    );
    if cfg.listeners.is_empty() {
        out += "\n# Extra listeners (timeout in seconds):\n\
                # [[listener]]\n\
                # timeout = 120\n\
                # on_timeout = \"brightnessctl -s set 10\"\n\
                # on_resume = \"brightnessctl -r\"\n";
    } else {
        for l in &cfg.listeners {
            out += &format!(
                "\n[[listener]]\ntimeout = {}\non_timeout = {}\non_resume = {}\n",
                l.timeout,
                quote(&l.on_timeout),
                quote(&l.on_resume)
            );
        }
    }
    out
}

/// `existing` with its `[timeouts]` set to `idle`, everything else kept
/// (comments too). A file that is not TOML is left alone (error).
pub fn with_timeouts(existing: Option<&str>, idle: Idle) -> Result<String, String> {
    let Some(existing) = existing else {
        return Ok(render(&Config { idle, ..Config::default() }));
    };
    let mut doc: DocumentMut = existing.parse().map_err(|e| format!("idle.toml: {e}"))?;
    if !doc.get("timeouts").is_some_and(Item::is_table) {
        doc["timeouts"] = Item::Table(Table::new());
    }
    let t = doc["timeouts"].as_table_mut().expect("just made a table");
    for (key, v) in [
        ("lock", idle.lock),
        ("screen_off", idle.dpms),
        ("suspend_battery", idle.suspend_battery),
        ("suspend_ac", idle.suspend_ac),
    ] {
        match t.get_mut(key).and_then(Item::as_value_mut) {
            // Keep the key's place and its trailing comment.
            Some(old) => {
                let decor = old.decor().clone();
                *old = v.into();
                *old.decor_mut() = decor;
            }
            None => t[key] = value(v),
        }
    }
    Ok(doc.to_string())
}

/// Settings → Power: writes the timeouts (lume-idle picks them up).
pub fn write_timeouts(idle: Idle) -> std::io::Result<()> {
    let path = path();
    let current = std::fs::read_to_string(&path).ok();
    let next = with_timeouts(current.as_deref(), idle).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if current.as_deref() != Some(next.as_str()) {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        crate::store::write_atomic(&path, next.as_bytes())?;
    }
    Ok(())
}

// ---- migration from hypridle.conf ------------------------------------------

/// hyprlang's comment: `#` to the end of the line, `##` is a literal `#`.
fn strip_comment(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '#' {
            if chars.peek() == Some(&'#') {
                chars.next();
                out.push('#');
                continue;
            }
            break;
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// `(block, key, value)` for every `key = value` inside `block { }`.
fn hypr_entries(conf: &str) -> Vec<(String, usize, String, String)> {
    let mut out = Vec::new();
    let mut block: Option<(String, usize)> = None;
    let mut count = 0usize;
    for raw in conf.lines() {
        let line = strip_comment(raw);
        if line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_suffix('{') {
            count += 1;
            block = Some((name.trim().to_string(), count));
            continue;
        }
        if line == "}" {
            block = None;
            continue;
        }
        if let (Some((name, n)), Some((k, v))) = (&block, line.split_once('=')) {
            out.push((name.clone(), *n, k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

fn is_hypr_lock(cmd: &str) -> bool {
    ["hyprlock", "lock.sh", "lock-session", "lume-lock"].iter().any(|s| cmd.contains(s))
}

fn minutes(secs: u64) -> i64 {
    secs.div_ceil(60) as i64
}

/// A config from the old hypridle.conf. Timeouts: `store_idle` (the idle
/// keys of settings.json, which Settings showed) when given, else what the
/// listeners did. Listeners that are not lock / screen off / suspend are
/// kept, except the ones that only talk to Hyprland.
pub fn from_hypridle(conf: &str, store_idle: Option<Idle>) -> Config {
    let mut cfg = Config::default();
    let mut found = Idle { lock: 0, dpms: 0, suspend_battery: 0, suspend_ac: 0 };
    let mut saw_listener = false;

    let entries = hypr_entries(conf);
    let mut ids: Vec<usize> = entries.iter().filter(|e| e.0 == "listener").map(|e| e.1).collect();
    ids.dedup();
    for id in ids {
        let get = |k: &str| entries.iter().find(|e| e.1 == id && e.2 == k).map(|e| e.3.clone()).unwrap_or_default();
        let Ok(timeout) = get("timeout").parse::<u64>() else { continue };
        if timeout == 0 {
            continue;
        }
        saw_listener = true;
        let on_timeout = get("on-timeout");
        let on_resume = get("on-resume");
        let m = minutes(timeout);
        if is_hypr_lock(&on_timeout) {
            found.lock = m;
        } else if on_timeout.contains("dpms off") {
            found.dpms = m;
        } else if on_timeout.contains("idle-suspend.sh battery") {
            found.suspend_battery = m;
        } else if on_timeout.contains("idle-suspend.sh ac") {
            found.suspend_ac = m;
        } else if on_timeout.contains("systemctl suspend") || on_timeout.contains("loginctl suspend") {
            found.suspend_battery = m;
            found.suspend_ac = m;
        } else if !on_timeout.contains("hyprctl") && !on_resume.contains("hyprctl") {
            cfg.listeners.push(Listener { timeout, on_timeout, on_resume });
        }
    }

    for (block, _, k, v) in &entries {
        if block != "general" {
            continue;
        }
        match k.as_str() {
            "lock_cmd" if !is_hypr_lock(v) && !v.is_empty() => cfg.lock_cmd = v.clone(),
            // `loginctl lock-session` only asks for a lock and returns at
            // once: kept, sleep could start before the screen is locked.
            // Any old lock command becomes lume-idle's own lock.
            "before_sleep_cmd" if !is_hypr_lock(v) && !v.contains("hypr") && !v.is_empty() => {
                cfg.before_sleep_cmd = v.clone()
            }
            "after_sleep_cmd" if !v.contains("dpms on") && !v.contains("hyprctl") => cfg.after_sleep_cmd = v.clone(),
            "ignore_dbus_inhibit" => cfg.ignore_dbus_inhibit = matches!(v.as_str(), "true" | "1" | "yes" | "on"),
            "ignore_systemd_inhibit" => cfg.ignore_systemd_inhibit = matches!(v.as_str(), "true" | "1" | "yes" | "on"),
            _ => {}
        }
    }
    // A before-sleep that only re-ran the old lock follows the new lock.
    if cfg.before_sleep_cmd == DEFAULT_LOCK_CMD {
        cfg.before_sleep_cmd = cfg.lock_cmd.clone();
    }

    cfg.idle = match store_idle {
        Some(i) => i,
        None if saw_listener => found,
        None => DEFAULT_IDLE,
    };
    cfg
}

/// Where the config came from, for the daemon's log.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    File,
    MigratedHypridle,
    MigratedSettings,
    Defaults,
}

/// Reads `idle.toml`, creating it first when missing (from hypridle.conf
/// and `store_idle`). Writing is best effort: the daemon runs either way.
pub fn load_or_create(store_idle: Option<Idle>) -> (Result<Config, String>, Origin) {
    load_or_create_at(&path(), &legacy_hypridle_path(), store_idle)
}

pub fn load_or_create_at(path: &Path, legacy: &Path, store_idle: Option<Idle>) -> (Result<Config, String>, Origin) {
    match std::fs::read_to_string(path) {
        Ok(s) => return (parse(&s), Origin::File),
        // There but unreadable (permissions, a dangling link): never
        // overwritten with a fresh one.
        Err(e) if e.kind() != std::io::ErrorKind::NotFound || path.is_symlink() => {
            return (Err(format!("{}: {e}", path.display())), Origin::File);
        }
        Err(_) => {}
    }
    let (cfg, origin) = match std::fs::read_to_string(legacy) {
        Ok(conf) => (from_hypridle(&conf, store_idle), Origin::MigratedHypridle),
        Err(_) => match store_idle {
            Some(idle) => (Config { idle, ..Config::default() }, Origin::MigratedSettings),
            None => (Config::default(), Origin::Defaults),
        },
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = crate::store::write_atomic(path, render(&cfg).as_bytes()) {
        log::warn!("idle.toml: {e}");
    }
    (Ok(cfg), origin)
}

/// The idle keys of settings.json, only when one of them is set.
pub fn store_idle(store: &crate::store::Store) -> Option<Idle> {
    ["idle_lock", "idle_dpms", "idle_suspend_battery", "idle_suspend_ac", "idle_suspend"]
        .iter()
        .any(|k| store.get(k).is_some())
        .then(|| Idle::from_store(store))
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEGACY: &str = "\
general {
    lock_cmd = pidof hyprlock || ~/.config/hypr/scripts/lock.sh
    inhibit_sleep = 3
    before_sleep_cmd = sh -c 'pidof hyprlock || setsid -f \"$HOME/.config/hypr/scripts/lock.sh\"'
    after_sleep_cmd = hyprctl dispatch dpms on
}

# >>> lume:idle >>>
listener {
    timeout = 300
    on-timeout = loginctl lock-session   # runs the general block's lock_cmd
}
listener {
    timeout = 360
    on-timeout = hyprctl dispatch dpms off
    on-resume = hyprctl dispatch dpms on
}
listener {
    timeout = 900
    on-timeout = /s/idle-suspend.sh battery
}
# <<< lume:idle <<<
listener {
    timeout = 120
    on-timeout = brightnessctl -s set 10 ## dim
    on-resume = brightnessctl -r
}
";

    #[test]
    fn migrates_hypridle_listeners_and_drops_hyprland_commands() {
        let cfg = from_hypridle(LEGACY, None);
        assert_eq!(cfg.idle, Idle { lock: 5, dpms: 6, suspend_battery: 15, suspend_ac: 0 });
        assert_eq!(cfg.lock_cmd, DEFAULT_LOCK_CMD);
        assert_eq!(cfg.before_sleep_cmd, DEFAULT_LOCK_CMD);
        assert_eq!(cfg.after_sleep_cmd, "");
        assert_eq!(
            cfg.listeners,
            vec![Listener { timeout: 120, on_timeout: "brightnessctl -s set 10 # dim".into(), on_resume: "brightnessctl -r".into() }]
        );
        // settings.json wins for the timeouts when it has them.
        let s = Idle { lock: 10, dpms: 0, suspend_battery: 30, suspend_ac: 60 };
        assert_eq!(from_hypridle(LEGACY, Some(s)).idle, s);
    }

    #[test]
    fn an_unreadable_idle_toml_is_not_overwritten() {
        let d = std::env::temp_dir().join(format!("lume-idle-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        // A directory where the file should be: reading fails, not NotFound.
        let path = d.join("idle.toml");
        std::fs::create_dir_all(&path).unwrap();
        let (cfg, origin) = load_or_create_at(&path, &d.join("none.conf"), None);
        assert!(cfg.is_err() && origin == Origin::File);
        assert!(path.is_dir());
        // A dangling link is left alone too.
        let link = d.join("link.toml");
        std::os::unix::fs::symlink(d.join("gone"), &link).unwrap();
        assert!(load_or_create_at(&link, &d.join("none.conf"), None).0.is_err());
        assert!(!d.join("gone").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn lock_session_before_sleep_becomes_a_real_lock() {
        let cfg = from_hypridle("general {\n    before_sleep_cmd = loginctl lock-session  # lock before suspend\n}\n", None);
        assert_eq!(cfg.before_sleep_cmd, DEFAULT_LOCK_CMD);
        let cfg = from_hypridle("general {\n    before_sleep_cmd = loginctl lock-session\n    lock_cmd = mylock\n}\n", None);
        assert_eq!(cfg.before_sleep_cmd, "mylock");
    }

    #[test]
    fn plain_suspend_listener_sets_both_sources() {
        let cfg = from_hypridle("listener {\n timeout = 1500\n on-timeout = systemctl suspend\n}\n", None);
        assert_eq!((cfg.idle.suspend_battery, cfg.idle.suspend_ac, cfg.idle.lock), (25, 25, 0));
    }

    #[test]
    fn custom_general_commands_survive() {
        let cfg = from_hypridle("general {\n lock_cmd = mylock\n after_sleep_cmd = notify-send hi\n ignore_dbus_inhibit = true\n}\n", None);
        assert_eq!(cfg.lock_cmd, "mylock");
        assert_eq!(cfg.before_sleep_cmd, "mylock");
        assert_eq!(cfg.after_sleep_cmd, "notify-send hi");
        assert!(cfg.ignore_dbus_inhibit);
        assert_eq!(cfg.idle, DEFAULT_IDLE);
    }

    #[test]
    fn render_parses_back() {
        let mut cfg = from_hypridle(LEGACY, None);
        cfg.lock_cmd = "say \"hi\" \\ there".into();
        cfg.before_sleep_cmd = cfg.lock_cmd.clone();
        let back = parse(&render(&cfg)).unwrap();
        assert_eq!(back, cfg);
        assert_eq!(parse(&render(&Config::default())).unwrap(), Config::default());
        assert_eq!(parse("").unwrap(), Config::default());
        assert!(parse("[timeouts\n").is_err());
    }

    #[test]
    fn timeouts_are_written_in_place_keeping_the_rest() {
        let file = "# mine\n[general]\nlock_cmd = \"mylock\"  # keep\n\n[timeouts]\nlock = 5  # five\nscreen_off = 6\n\n[[listener]]\ntimeout = 9\non_timeout = \"x\"\n";
        let idle = Idle { lock: 7, dpms: 0, suspend_battery: 20, suspend_ac: 3 };
        let out = with_timeouts(Some(file), idle).unwrap();
        assert!(out.starts_with("# mine\n"));
        assert!(out.contains("lock_cmd = \"mylock\"  # keep"));
        assert!(out.contains("lock = 7  # five"), "{out}");
        let cfg = parse(&out).unwrap();
        assert_eq!(cfg.idle, idle);
        assert_eq!(cfg.lock_cmd, "mylock");
        assert_eq!(cfg.listeners.len(), 1);
        assert!(with_timeouts(Some("[x"), idle).is_err());
        assert_eq!(parse(&with_timeouts(None, idle).unwrap()).unwrap().idle, idle);
    }

    #[test]
    fn creates_the_file_once_from_the_legacy_conf() {
        let d = std::env::temp_dir().join(format!("lume-idle-cfg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("hypr")).unwrap();
        let path = d.join("lumeos/idle.toml");
        let legacy = d.join("hypr/hypridle.conf");
        let (cfg, origin) = load_or_create_at(&path, &legacy, None);
        assert_eq!((cfg.unwrap(), origin), (Config::default(), Origin::Defaults));
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&legacy, LEGACY).unwrap();
        let (cfg, origin) = load_or_create_at(&path, &legacy, None);
        assert_eq!(origin, Origin::MigratedHypridle);
        assert_eq!(cfg.unwrap().listeners.len(), 1);
        // Second run: the file, untouched legacy.
        let (_, origin) = load_or_create_at(&path, &legacy, None);
        assert_eq!(origin, Origin::File);
        assert!(legacy.exists());
    }
}
