// SPDX-License-Identifier: GPL-3.0-or-later
//! `lume-idle`: the LumeOS idle daemon.
//!
//! - Timeouts from `~/.config/lumeos/idle.toml` (lock, screens off, suspend
//!   on battery / plugged in, extra listeners), one `ext_idle_notification_v1`
//!   each. The compositor holds them back while a surface inhibits idle
//!   (`zwp_idle_inhibit_manager_v1`: video players, fullscreen games).
//! - `org.freedesktop.ScreenSaver.Inhibit` (browsers, video players)
//!   disarms every timeout; a logind "idle" lock skips the action.
//! - Always Active (`always_active` in `settings.json`, the bar's coffee
//!   cup and Settings → Power) disarms every timeout too and keeps the lid
//!   from suspending (logind `handle-lid-switch` lock), with or without the
//!   bar running.
//! - logind: the session's `Lock` runs the lock command; before sleep the
//!   lock runs under a sleep delay lock, so the screen is locked before the
//!   machine sleeps; after sleep the screens come back on.
//! - Both files are reloaded when they change and on SIGHUP (Settings →
//!   Power writes `idle.toml` and then sends SIGHUP).
//!
//! Its own binary, not inside another daemon: it is the one process the
//! session must keep alive for the screen to lock, so it carries nothing
//! else that could take it down.

mod logind;
mod screensaver;
mod wl;

use std::path::Path;
use std::time::Duration;

use lume_settings_core::idle::{self, Config, Origin};
use lume_settings_core::store::{self, Store};
use tokio::process::{Child, Command};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::mpsc;

/// How long the lock may take before sleep goes ahead anyway, whatever
/// logind allows.
const BEFORE_SLEEP_MAX: Duration = Duration::from_secs(10);
/// What logind allows when it doesn't say: its default for InhibitDelayMaxSec.
const LOGIND_DELAY_MAX: Duration = Duration::from_secs(5);
/// Left of what logind allows: to let go of the delay lock in time.
const BEFORE_SLEEP_SPARE: Duration = Duration::from_millis(250);

/// logind answers at once, or something is wrong with it: sleep doesn't wait for that.
const LOGIND_ANSWER_MAX: Duration = Duration::from_millis(500);

/// Whether the session is locked, as far as logind says so by `deadline`.
async fn locked_by(l: &logind::Logind, deadline: tokio::time::Instant) -> bool {
    let answer = deadline.min(tokio::time::Instant::now() + LOGIND_ANSWER_MAX);
    tokio::time::timeout_at(answer, l.locked_hint()).await.unwrap_or(false)
}

/// How long to wait for the lock. Past `delay_max` (InhibitDelayMaxSec)
/// logind sleeps without asking, and an event loop that still waits then
/// hears only later that the computer woke up.
fn before_sleep_max(delay_max: Option<Duration>) -> Duration {
    delay_max.unwrap_or(LOGIND_DELAY_MAX).saturating_sub(BEFORE_SLEEP_SPARE).min(BEFORE_SLEEP_MAX)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    Battery,
    Ac,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Lock,
    ScreensOff,
    /// Suspend, only on this power source when given.
    Suspend(Option<Source>),
    Custom { on_timeout: String, on_resume: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Slot {
    pub ms: u32,
    pub kind: Kind,
}

fn minutes_ms(m: i64) -> u32 {
    (m.max(0) as u64 * 60_000).min(u32::MAX as u64) as u32
}

/// The notifications to ask for. With a battery and two different suspend
/// timeouts there is one per source, each acting only on its source.
pub fn slots(cfg: &Config, has_battery: bool) -> Vec<Slot> {
    let i = cfg.idle;
    let mut v = Vec::new();
    if i.lock > 0 {
        v.push(Slot { ms: minutes_ms(i.lock), kind: Kind::Lock });
    }
    if i.dpms > 0 {
        v.push(Slot { ms: minutes_ms(i.dpms), kind: Kind::ScreensOff });
    }
    if !has_battery {
        if i.suspend_ac > 0 {
            v.push(Slot { ms: minutes_ms(i.suspend_ac), kind: Kind::Suspend(None) });
        }
    } else if i.suspend_battery == i.suspend_ac {
        if i.suspend_ac > 0 {
            v.push(Slot { ms: minutes_ms(i.suspend_ac), kind: Kind::Suspend(None) });
        }
    } else {
        if i.suspend_battery > 0 {
            v.push(Slot { ms: minutes_ms(i.suspend_battery), kind: Kind::Suspend(Some(Source::Battery)) });
        }
        if i.suspend_ac > 0 {
            v.push(Slot { ms: minutes_ms(i.suspend_ac), kind: Kind::Suspend(Some(Source::Ac)) });
        }
    }
    for l in &cfg.listeners {
        let ms = (l.timeout.saturating_mul(1000)).min(u32::MAX as u64) as u32;
        v.push(Slot { ms, kind: Kind::Custom { on_timeout: l.on_timeout.clone(), on_resume: l.on_resume.clone() } });
    }
    v
}

/// Plugged in: any Mains supply online (a wireless mouse's battery is not
/// one, hence the type filter).
pub fn source_in(dir: &Path) -> Source {
    let Ok(rd) = std::fs::read_dir(dir) else { return Source::Ac };
    for e in rd.flatten() {
        let p = e.path();
        let read = |n: &str| std::fs::read_to_string(p.join(n)).map(|s| s.trim().to_string()).unwrap_or_default();
        if read("type") == "Mains" && read("online") == "1" {
            return Source::Ac;
        }
    }
    if lume_settings_core::power::battery_dir().is_some() { Source::Battery } else { Source::Ac }
}

/// Characters that make a command shell syntax (pipes, lists,
/// redirections, quotes, expansions, globs, `VAR=value`, `~`, comments).
const SHELL_SYNTAX: &[char] = &[
    '|', '&', ';', '<', '>', '(', ')', '$', '`', '\\', '"', '\'', '*', '?', '[', ']', '{', '}', '~', '#', '=', '%', '!', '\n',
];

/// How a command of idle.toml runs. A plain `program arg arg` runs as argv,
/// with no shell in between; only a command written in shell syntax goes
/// through `sh -c` (it is the user's own file, and that is what they wrote).
fn command(cmd: &str) -> Option<Command> {
    let cmd = cmd.trim();
    if cmd.is_empty() {
        return None;
    }
    let mut c = if cmd.contains(SHELL_SYNTAX) {
        let mut c = Command::new("sh");
        c.arg("-c").arg(cmd);
        c
    } else {
        let mut words = cmd.split_whitespace();
        let mut c = Command::new(words.next()?);
        c.args(words);
        c
    };
    c.stdin(std::process::Stdio::null());
    Some(c)
}

fn shell(cmd: &str) -> Option<Child> {
    command(cmd)?.spawn().inspect_err(|e| eprintln!("lume-idle: {cmd}: {e}")).ok()
}

/// Runs `cmd` and reaps it in the background.
fn fire(cmd: &str) {
    if let Some(mut child) = shell(cmd) {
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
    }
}

struct Daemon {
    cfg: Config,
    slots: Vec<Slot>,
    has_battery: bool,
    wl: wl::Handle,
    logind: Option<logind::Logind>,
    inhibits: usize,
    /// `always_active` in settings.json.
    always_active: bool,
    lid_block: Option<zbus::zvariant::OwnedFd>,
    screens_off: bool,
    lock_child: Option<Child>,
    sleep_delay: Option<zbus::zvariant::OwnedFd>,
    /// A timeout fired while a logind "idle" lock was held: its notification
    /// stays idle until input, so it is re-armed once the lock goes.
    skipped_for_logind: bool,
    /// Between PrepareForSleep(true) and (false): the sleep delay lock was
    /// let go on purpose, and logind refuses a new one until wake-up.
    sleeping: bool,
}

impl Daemon {
    fn inhibited(&self) -> bool {
        self.always_active || (self.inhibits > 0 && !self.cfg.ignore_dbus_inhibit)
    }

    /// Applies `always_active`: timeouts paused and the lid held, or both let go.
    async fn set_always_active(&mut self, on: bool) {
        if self.always_active == on {
            return;
        }
        let was = self.inhibited();
        self.always_active = on;
        eprintln!("lume-idle: Always Active {}", if on { "on" } else { "off" });
        self.lid_block = match (on, &self.logind) {
            (true, Some(l)) => l.lid_block().await,
            _ => None,
        };
        if was != self.inhibited() {
            eprintln!("lume-idle: {}", if self.inhibited() { "inhibited: timeouts paused" } else { "no inhibits left: timeouts armed" });
            self.arm();
        }
    }

    fn arm(&self) {
        let ms = if self.inhibited() { Vec::new() } else { self.slots.iter().map(|s| s.ms).collect() };
        self.wl.send(wl::Cmd::Arm(ms));
    }

    fn set_config(&mut self, cfg: Config) {
        self.slots = slots(&cfg, self.has_battery);
        self.cfg = cfg;
        eprintln!(
            "lume-idle: lock {} min, screens off {} min, suspend {} min on battery / {} min plugged in, {} extra",
            self.cfg.idle.lock,
            self.cfg.idle.dpms,
            self.cfg.idle.suspend_battery,
            self.cfg.idle.suspend_ac,
            self.cfg.listeners.len()
        );
        self.arm();
    }

    /// The lock command, unless the last one still runs (it returns once
    /// the screen is locked, or right away when it already is).
    fn lock(&mut self) {
        if let Some(child) = self.lock_child.as_mut()
            && matches!(child.try_wait(), Ok(None))
        {
            return;
        }
        self.lock_child = shell(&self.cfg.lock_cmd);
    }

    fn screens(&mut self, on: bool) {
        if self.screens_off == !on {
            return;
        }
        self.screens_off = !on;
        self.wl.send(if on { wl::Cmd::ScreensOn } else { wl::Cmd::ScreensOff });
    }

    async fn on_idle(&mut self, i: usize) {
        let Some(slot) = self.slots.get(i).cloned() else { return };
        if !self.cfg.ignore_systemd_inhibit
            && let Some(l) = &self.logind
            && l.idle_blocked().await
        {
            eprintln!("lume-idle: a logind idle lock is held; skipping {:?} (re-armed when it goes)", slot.kind);
            self.skipped_for_logind = true;
            return;
        }
        match slot.kind {
            Kind::Lock => {
                eprintln!("lume-idle: idle {} s: locking", slot.ms / 1000);
                self.lock();
            }
            Kind::ScreensOff => {
                eprintln!("lume-idle: idle {} s: screens off", slot.ms / 1000);
                self.screens(false);
            }
            Kind::Suspend(only) => {
                let now = source_in(Path::new("/sys/class/power_supply"));
                if only.is_some_and(|s| s != now) {
                    return;
                }
                eprintln!("lume-idle: idle {} s: suspending", slot.ms / 1000);
                if let Some(l) = &self.logind {
                    l.suspend().await;
                }
            }
            Kind::Custom { on_timeout, .. } => fire(&on_timeout),
        }
    }

    fn on_resumed(&mut self, i: usize) {
        if let Some(Slot { kind: Kind::Custom { on_resume, .. }, .. }) = self.slots.get(i) {
            fire(&on_resume.clone());
        }
        self.screens(true);
    }

    /// Periodic chores: re-arm after a logind idle lock went away, and
    /// retry the sleep delay lock if taking it failed.
    async fn tick(&mut self) {
        let Some(l) = self.logind.clone() else { return };
        if self.skipped_for_logind && !l.idle_blocked().await {
            eprintln!("lume-idle: the logind idle lock went away: timeouts re-armed");
            self.skipped_for_logind = false;
            self.arm();
        }
        if self.sleep_delay.is_none() && !self.sleeping {
            self.sleep_delay = l.sleep_delay().await;
        }
    }

    async fn before_sleep(&mut self) {
        eprintln!("lume-idle: going to sleep: locking first");
        self.sleeping = true;
        let start = tokio::time::Instant::now();
        let delay_max = match &self.logind {
            Some(l) => tokio::time::timeout(LOGIND_ANSWER_MAX, l.delay_max()).await.ok().flatten(),
            None => None,
        };
        let max = before_sleep_max(delay_max);
        let deadline = start + max;
        let cmd = self.cfg.before_sleep_cmd.clone();
        if let Some(mut child) = shell(&cmd) {
            match tokio::time::timeout_at(deadline, child.wait()).await {
                Ok(Ok(st)) if !st.success() => eprintln!("lume-idle: before_sleep_cmd exited {st}"),
                Ok(_) => {}
                Err(_) => {
                    eprintln!("lume-idle: before_sleep_cmd still running after {max:?}; letting sleep go on");
                    tokio::spawn(async move {
                        let _ = child.wait().await;
                    });
                }
            }
        }
        // A lock command may return before the screen is locked
        // (`loginctl lock-session` only asks, and the Lock it sends is ours
        // to answer, which this loop would hold up): when the session is
        // not locked yet, lume-idle runs its own lock command, and sleep
        // waits for the session's LockedHint, up to the same cap.
        if cmd.contains("lock")
            && let Some(l) = self.logind.clone()
        {
            if !locked_by(&l, deadline).await {
                self.lock();
            }
            while !locked_by(&l, deadline).await {
                if tokio::time::Instant::now() >= deadline {
                    eprintln!("lume-idle: the session is still not locked after {max:?}; letting sleep go on");
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        // Sleep may go on now.
        self.sleep_delay = None;
    }

    async fn after_sleep(&mut self) {
        eprintln!("lume-idle: woke up");
        self.sleeping = false;
        self.screens_off = true;
        self.screens(true);
        fire(&self.cfg.after_sleep_cmd.clone());
        if let Some(l) = &self.logind {
            self.sleep_delay = l.sleep_delay().await;
        }
    }
}

/// `always_active` in settings.json (missing or unreadable: off).
fn always_active(settings: &Path) -> bool {
    Store::open(settings.to_path_buf()).bool("always_active", false)
}

fn print_help() {
    println!(
        "lume-idle - LumeOS idle daemon (ext-idle-notify-v1)\n\n\
         USAGE:\n  lume-idle\n\n\
         Reads ~/.config/lumeos/idle.toml (created from ~/.config/hypr/hypridle.conf\n\
         and settings.json the first time) and reloads it when it changes or\n\
         on SIGHUP. Always Active (always_active in settings.json) pauses it.\n\
         Owns org.freedesktop.ScreenSaver on the session bus for inhibits."
    );
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--help" | "-h") => return print_help(),
        Some("--version" | "-v") => return println!("lume-idle {}", env!("CARGO_PKG_VERSION")),
        Some(other) => {
            eprintln!("lume-idle: unknown argument: {other}");
            std::process::exit(2);
        }
        None => {}
    }

    let store_idle = idle::store_idle(&Store::open(store::default_path()));
    let (cfg, origin) = idle::load_or_create(store_idle);
    match origin {
        Origin::File => {}
        Origin::MigratedHypridle => eprintln!("lume-idle: created {} from hypridle.conf", idle::path().display()),
        Origin::MigratedSettings => eprintln!("lume-idle: created {} from settings.json", idle::path().display()),
        Origin::Defaults => eprintln!("lume-idle: created {} with the defaults", idle::path().display()),
    }
    let cfg = cfg.unwrap_or_else(|e| {
        eprintln!("lume-idle: {e}; using the defaults until the file is fixed");
        Config::default()
    });

    let (wl_tx, mut wl_rx) = mpsc::unbounded_channel();
    let wl = match wl::start(wl_tx) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("lume-idle: {e}");
            std::process::exit(1);
        }
    };

    let screensaver = screensaver::serve().await;
    let (_ss_conn, mut inhibits) = match screensaver {
        Some((c, rx)) => (Some(c), Some(rx)),
        None => (None, None),
    };

    let logind = logind::Logind::connect().await;
    let (lg_tx, mut lg_rx) = mpsc::unbounded_channel();
    if let Some(l) = logind.clone() {
        tokio::spawn(l.listen(lg_tx));
    }
    let sleep_delay = match &logind {
        Some(l) => l.sleep_delay().await,
        None => None,
    };

    let (file_tx, mut file_rx) = mpsc::unbounded_channel();
    let path = idle::path();
    let watch_path = path.clone();
    let _ = std::thread::Builder::new().name("lume-idle-conf".into()).spawn(move || {
        if let Err(e) = lume_settings_core::watch::watch_file(&watch_path, || {
            let _ = file_tx.send(());
        }) {
            eprintln!("lume-idle: watching {}: {e}", watch_path.display());
        }
    });

    let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
    let mut int = signal(SignalKind::interrupt()).expect("SIGINT handler");
    let mut hup = signal(SignalKind::hangup()).expect("SIGHUP handler");

    let mut d = Daemon {
        cfg: Config::default(),
        slots: Vec::new(),
        has_battery: lume_settings_core::power::battery_dir().is_some(),
        wl,
        logind,
        inhibits: 0,
        always_active: false,
        lid_block: None,
        screens_off: false,
        lock_child: None,
        sleep_delay,
        skipped_for_logind: false,
        sleeping: false,
    };
    let mut chores = tokio::time::interval(Duration::from_secs(5));
    chores.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    d.set_config(cfg);
    let settings = store::default_path();
    d.set_always_active(always_active(&settings)).await;

    let (set_tx, mut set_rx) = mpsc::unbounded_channel();
    let watch_settings = settings.clone();
    let _ = std::thread::Builder::new().name("lume-idle-settings".into()).spawn(move || {
        if let Err(e) = lume_settings_core::watch::watch_file(&watch_settings, || {
            let _ = set_tx.send(());
        }) {
            eprintln!("lume-idle: watching {}: {e}", watch_settings.display());
        }
    });

    loop {
        tokio::select! {
            ev = wl_rx.recv() => match ev {
                Some(wl::Event::Idle(i)) => d.on_idle(i).await,
                Some(wl::Event::Resumed(i)) => d.on_resumed(i),
                Some(wl::Event::Gone) | None => {
                    eprintln!("lume-idle: the compositor went away");
                    std::process::exit(1);
                }
            },
            ev = lg_rx.recv() => match ev {
                Some(logind::Event::Lock) => {
                    eprintln!("lume-idle: logind asked to lock");
                    d.lock();
                }
                Some(logind::Event::PrepareForSleep(true)) => d.before_sleep().await,
                Some(logind::Event::PrepareForSleep(false)) => d.after_sleep().await,
                None => {}
            },
            changed = async { match inhibits.as_mut() { Some(rx) => rx.changed().await.map(|_| *rx.borrow()), None => std::future::pending().await } } => {
                match changed {
                    Ok(n) => {
                        let was = d.inhibited();
                        d.inhibits = n;
                        if was != d.inhibited() {
                            eprintln!("lume-idle: {}", if d.inhibited() { "inhibited: timeouts paused" } else { "no inhibits left: timeouts armed" });
                            d.arm();
                        }
                    }
                    Err(_) => inhibits = None,
                }
            }
            Some(()) = file_rx.recv() => {
                // Settings writes atomically; a few events may come in a row.
                tokio::time::sleep(Duration::from_millis(100)).await;
                while file_rx.try_recv().is_ok() {}
                match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|s| idle::parse(&s)) {
                    Ok(cfg) if cfg != d.cfg => d.set_config(cfg),
                    Ok(_) => {}
                    Err(e) => eprintln!("lume-idle: {e}; keeping the previous settings"),
                }
            }
            Some(()) = set_rx.recv() => {
                tokio::time::sleep(Duration::from_millis(100)).await;
                while set_rx.try_recv().is_ok() {}
                d.set_always_active(always_active(&settings)).await;
            }
            _ = hup.recv() => {
                eprintln!("lume-idle: SIGHUP: reloading");
                match std::fs::read_to_string(&path).map_err(|e| e.to_string()).and_then(|s| idle::parse(&s)) {
                    Ok(cfg) if cfg != d.cfg => d.set_config(cfg),
                    Ok(_) => {}
                    Err(e) => eprintln!("lume-idle: {e}; keeping the previous settings"),
                }
                d.set_always_active(always_active(&settings)).await;
            }
            _ = chores.tick(), if d.skipped_for_logind || (d.sleep_delay.is_none() && d.logind.is_some() && !d.sleeping) => d.tick().await,
            _ = term.recv() => break,
            _ = int.recv() => break,
        }
    }
    // Never leave the screens dark behind us.
    d.screens(true);
    tokio::time::sleep(Duration::from_millis(50)).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_settings_core::idle::Listener;
    use lume_settings_core::power::Idle;

    #[test]
    fn it_does_not_wait_longer_than_logind_does() {
        let max = |secs| before_sleep_max(Some(Duration::from_secs(secs)));
        assert_eq!(max(5), Duration::from_millis(4750));
        assert_eq!(max(60), BEFORE_SLEEP_MAX);
        assert_eq!(max(0), Duration::ZERO);
        // It doesn't say.
        assert_eq!(before_sleep_max(None), max(5));
    }

    fn cfg(lock: i64, dpms: i64, bat: i64, ac: i64) -> Config {
        Config { idle: Idle { lock, dpms, suspend_battery: bat, suspend_ac: ac }, ..Config::default() }
    }

    #[test]
    fn plain_commands_run_without_a_shell() {
        let c = command("lume-lock-session --now --detach").unwrap();
        assert_eq!(c.as_std().get_program(), "lume-lock-session");
        assert_eq!(c.as_std().get_args().collect::<Vec<_>>(), ["--now", "--detach"]);
        let c = command("  brightnessctl -s set 10 ").unwrap();
        assert_eq!(c.as_std().get_program(), "brightnessctl");
        // Shell syntax is the user's choice: it goes through sh.
        for cmd in ["pidof x || lock", "notify-send 'a b'", "echo $HOME", "FOO=1 cmd", "cmd > /tmp/f"] {
            let c = command(cmd).unwrap();
            assert_eq!(c.as_std().get_program(), "sh", "{cmd}");
        }
        assert!(command("   ").is_none());
    }

    #[test]
    fn one_slot_per_timeout() {
        let s = slots(&cfg(5, 6, 15, 0), true);
        assert_eq!(
            s,
            vec![
                Slot { ms: 300_000, kind: Kind::Lock },
                Slot { ms: 360_000, kind: Kind::ScreensOff },
                Slot { ms: 900_000, kind: Kind::Suspend(Some(Source::Battery)) },
            ]
        );
        // A desktop only has the plugged-in suspend.
        assert_eq!(slots(&cfg(5, 6, 15, 0), false).len(), 2);
        assert_eq!(slots(&cfg(0, 0, 0, 30), false), vec![Slot { ms: 1_800_000, kind: Kind::Suspend(None) }]);
        // Same timeout on both sources: one unconditional suspend.
        assert_eq!(slots(&cfg(0, 0, 20, 20), true), vec![Slot { ms: 1_200_000, kind: Kind::Suspend(None) }]);
        assert_eq!(slots(&cfg(0, 0, 10, 30), true).len(), 2);
        assert!(slots(&cfg(0, 0, 0, 0), true).is_empty());
    }

    #[test]
    fn extra_listeners_follow() {
        let mut c = cfg(0, 0, 0, 0);
        c.listeners.push(Listener { timeout: 90, on_timeout: "a".into(), on_resume: "b".into() });
        assert_eq!(
            slots(&c, false),
            vec![Slot { ms: 90_000, kind: Kind::Custom { on_timeout: "a".into(), on_resume: "b".into() } }]
        );
    }

    #[test]
    fn power_source_from_sysfs() {
        let d = std::env::temp_dir().join(format!("lume-idle-ps-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("AC")).unwrap();
        std::fs::write(d.join("AC/type"), "Mains\n").unwrap();
        std::fs::write(d.join("AC/online"), "1\n").unwrap();
        assert_eq!(source_in(&d), Source::Ac);
        std::fs::write(d.join("AC/online"), "0\n").unwrap();
        // Unplugged: battery only when this machine has one.
        let want = if lume_settings_core::power::battery_dir().is_some() { Source::Battery } else { Source::Ac };
        assert_eq!(source_in(&d), want);
    }
}
