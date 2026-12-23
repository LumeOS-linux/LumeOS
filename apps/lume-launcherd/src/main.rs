//! lume-launcherd: the search backend of the lumeos launcher.
//!
//! The launcher's window stays in the shell (QML); what it used to compute on
//! the shell's one GUI thread (app ranking, the file search, the frequency,
//! the open windows) is answered here, in a process of its own.
//!
//!   lume-launcherd serve [--socket PATH]     the daemon (JSON lines on a Unix socket)
//!   lume-launcherd query MODE [TEXT]         one answer on stdout, no daemon needed
//!   lume-launcherd fuzzy TEXT                the raw fuzzy matches of the file index
//!   lume-launcherd bench MODE TEXT [N]       average time of N answers
//!   lume-launcherd icons [--render]          where each app icon comes from, and its PNG
//!
//! Protocol, one JSON object per line, each answered by one line with the same `id`:
//!   {"id":1,"op":"query","mode":"apps"|"files"|"running","q":"text"}
//!       -> {"id":1,"mode":..,"q":..,"rows":[..],"parent":".."|null,"ms":0.3}
//!   {"id":2,"op":"opened","kind":"apps"|"files","key":".."}     records one open
//!   {"id":3,"op":"prewarm"}       refreshes the file index and the recents, off the request path
//!   {"id":4,"op":"shell_entries","entries":[{name,sub,icon,appIcon,section,keywords}]}
//!   {"id":5,"op":"stats"}
//!   {"id":6,"op":"icon_theme","name":".."}      the icon theme the shell paints with
//!   {"id":7,"op":"subscribe"}                   receive push events (`{"event":"icons_changed","theme":".."}`)
//!
//! An app or shell row carries `iconFile` when its icon has a PNG on disk (icons.rs).
//! App rows also emit additive metadata fields (`categories`, `wmClass`, `desktopFile`)
//! used by LumeOS Launchpad while staying 100% backwards-compatible with `lume-launcher-ui`.

mod apps;
mod files;
mod fzf;
mod fzf_normalize;
mod icons;
mod usage;
mod util;
mod windows;

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::{Duration, Instant};

const INDEX_SCRIPT: &str = include_str!("../assets/launcher-file-index.sh");
const DCONF_ICON_THEME_PATH: &str = "/org/gnome/desktop/interface/icon-theme";

/// How long an icon pass stays good while nothing else changed: an icon
/// replaced on disk is picked up by the first apps query after this.
const ICON_TTL: Duration = Duration::from_secs(30);

struct State {
    apps: Mutex<apps::Apps>,
    usage: Mutex<usage::Usage>,
    files: RwLock<files::Files>,
    building: AtomicBool,
    recents_running: AtomicBool,
    trim_running: AtomicBool,
    trim_again: AtomicBool,
    /// Queries answered since the start (what `stats` reports).
    queries: AtomicU64,
    /// The theme the icons are resolved under (the shell's; "" = not known,
    /// and then no row carries an `iconFile`).
    icon_theme: Mutex<String>,
    icons_running: AtomicBool,
    icons_again: AtomicBool,
    /// The last finished pass: when, for which scan of the apps, under which theme.
    icons_done: Mutex<Option<(Instant, u64, String)>>,
    /// Subscribed client socket writers notified when resolved icons change.
    subscribers: Mutex<Vec<Weak<Mutex<UnixStream>>>>,
    #[cfg(test)]
    icon_bases: Option<Vec<PathBuf>>,
    #[cfg(test)]
    icon_cache: Option<PathBuf>,
}

impl State {
    fn new() -> Arc<Self> {
        Arc::new(State {
            apps: Mutex::new(apps::Apps::new()),
            usage: Mutex::new(usage::Usage::open(usage::Usage::default_path())),
            files: RwLock::new(files::Files::new(files::Files::default_index())),
            building: AtomicBool::new(false),
            recents_running: AtomicBool::new(false),
            trim_running: AtomicBool::new(false),
            trim_again: AtomicBool::new(false),
            queries: AtomicU64::new(0),
            icon_theme: Mutex::new(icons::theme_from_env()),
            icons_running: AtomicBool::new(false),
            icons_again: AtomicBool::new(false),
            icons_done: Mutex::new(None),
            subscribers: Mutex::new(Vec::new()),
            #[cfg(test)]
            icon_bases: None,
            #[cfg(test)]
            icon_cache: None,
        })
    }

    /// One icon pass, here and now: what `query` and `icons` on the command
    /// line use (the daemon runs it on a thread, see refresh_icons).
    fn icon_pass(&self, write: bool) -> icons::Pass {
        let theme = self.icon_theme.lock().unwrap().clone();
        let (names, generation) = {
            let apps = self.apps.lock().unwrap();
            (apps.icon_names(), apps.generation())
        };
        #[cfg(test)]
        let (bases, cache) = (
            self.icon_bases.clone().unwrap_or_else(icons::base_dirs),
            self.icon_cache.clone().unwrap_or_else(icons::cache_dir),
        );
        #[cfg(not(test))]
        let (bases, cache) = (icons::base_dirs(), icons::cache_dir());
        let pass = icons::pass(&theme, &names, bases, &cache, write);
        let changed = self.apps.lock().unwrap().set_icon_files(pass.files.clone());
        *self.icons_done.lock().unwrap() = Some((Instant::now(), generation, theme.clone()));
        if changed {
            self.broadcast_icons_changed(&theme);
        }
        pass
    }

    fn set_icon_theme(self: &Arc<Self>, name: String) -> bool {
        let name = name.trim().to_string();
        let changed = {
            let mut theme = self.icon_theme.lock().unwrap();
            let changed = !name.is_empty() && *theme != name;
            if changed {
                *theme = name;
            }
            changed
        };
        if changed {
            self.refresh_icons(true);
        }
        changed
    }

    fn subscribe(&self, writer: &Arc<Mutex<UnixStream>>) {
        let mut subs = self.subscribers.lock().unwrap();
        subs.retain(|w| w.strong_count() > 0);
        let weak = Arc::downgrade(writer);
        if !subs.iter().any(|w| w.ptr_eq(&weak)) {
            subs.push(weak);
        }
    }

    fn broadcast_icons_changed(&self, theme: &str) {
        let live: Vec<Arc<Mutex<UnixStream>>> = {
            let mut subs = self.subscribers.lock().unwrap();
            subs.retain(|w| w.strong_count() > 0);
            subs.iter().filter_map(Weak::upgrade).collect()
        };
        if live.is_empty() {
            return;
        }
        let line = format!("{}\n", json!({ "event": "icons_changed", "theme": theme }));
        for writer in live {
            if let Ok(mut stream) = writer.lock() {
                let _ = stream.write_all(line.as_bytes());
            }
        }
    }

    /// Resolves the app icons again, off the request path, when the apps were
    /// rescanned, the theme changed or the last pass is older than ICON_TTL.
    /// The first run after an install renders the theme's SVGs (about a
    /// second of a niced core); after that a pass only stats files.
    fn refresh_icons(self: &Arc<Self>, force: bool) {
        if !force {
            let theme = self.icon_theme.lock().unwrap().clone();
            let generation = self.apps.lock().unwrap().generation();
            let fresh = self.icons_done.lock().unwrap().as_ref().is_some_and(|(at, g, t)| {
                *g == generation && *t == theme && at.elapsed() < ICON_TTL
            });
            if fresh {
                return;
            }
        }
        if self.icons_running.swap(true, Ordering::SeqCst) {
            // The pass under way may have read the old theme or app list.
            self.icons_again.store(true, Ordering::SeqCst);
            return;
        }
        let st = self.clone();
        std::thread::spawn(move || {
            loop {
                st.icon_pass(true);
                if !st.icons_again.swap(false, Ordering::SeqCst) {
                    break;
                }
            }
            st.icons_running.store(false, Ordering::SeqCst);
            // Asked again between the last check and the line above.
            if st.icons_again.swap(false, Ordering::SeqCst) {
                st.refresh_icons(true);
            }
        });
    }

    fn query(self: &Arc<Self>, mode: &str, q: &str) -> Value {
        match mode {
            "running" => {
                // Asked first: the apps are not held while the compositor answers.
                let open = windows::clients().unwrap_or_default();
                let apps = self.apps.lock().unwrap();
                json!({ "rows": windows::results(open, q, |class| apps.of_class(class)), "parent": null })
            }
            "files" => {
                if self.files.read().unwrap().index_changed() && self.reload_files_if_changed() {
                    self.refresh_recents(true);
                }
                let mut usage = self.usage.lock().unwrap();
                usage.reload_if_changed();
                let files = self.files.read().unwrap();
                let a = files.results(q, &usage);
                let home = files.home().to_string();
                json!({
                    "rows": a.rows.iter().map(|r| r.json(&home)).collect::<Vec<_>>(),
                    "parent": a.parent, "isPath": a.is_path,
                })
            }
            _ => {
                let mut apps = self.apps.lock().unwrap();
                apps.refresh();
                let mut usage = self.usage.lock().unwrap();
                usage.reload_if_changed();
                json!({ "rows": apps.results(q, &usage), "parent": null })
            }
        }
    }

    /// The recents, re-read on a thread of their own (a walk of the home,
    /// ~0.3 s); the previous list answers meanwhile.
    fn refresh_recents(self: &Arc<Self>, force: bool) {
        if !force && !self.files.read().unwrap().recents_stale() {
            return;
        }
        if self.recents_running.swap(true, Ordering::SeqCst) {
            return;
        }
        let st = self.clone();
        std::thread::spawn(move || {
            let index = st.files.read().unwrap().index_path().to_path_buf();
            let recents = script_recents(&index);
            st.files.write().unwrap().set_recents(recents);
            st.recents_running.store(false, Ordering::SeqCst);
        });
    }

    /// Rebuilds the file index in the background when it is older than its
    /// TTL (the walk rules live in the script; a search never waits for it).
    fn refresh_index(self: &Arc<Self>) {
        let (age, index) = {
            let f = self.files.read().unwrap();
            (f.index_age(), f.index_path().to_path_buf())
        };
        if age.is_some_and(|a| a < files::INDEX_TTL) || self.building.swap(true, Ordering::SeqCst) {
            return;
        }
        let st = self.clone();
        std::thread::spawn(move || {
            if let Some(script) = write_script() {
                let _ = std::process::Command::new("nice")
                    .args(["-n", "19", "ionice", "-c", "3", "bash"])
                    .arg(&script)
                    .arg("build")
                    .arg(&index)
                    .arg(files::INDEX_TTL.as_secs().to_string())
                    .args(user_excludes())
                    .stdin(std::process::Stdio::null())
                    .status();
            }
            if st.reload_files_if_changed() {
                st.refresh_recents(true);
            }
            st.building.store(false, Ordering::SeqCst);
        });
    }

    /// Reloads the file index when its mtime changed, doing disk I/O, dropping
    /// the previous index, and running `malloc_trim(0)` outside `self.files.write()`.
    fn reload_files_if_changed(self: &Arc<Self>) -> bool {
        let (path, prev_mtime) = {
            let f = self.files.read().unwrap();
            (f.index_path().to_path_buf(), f.index_mtime())
        };
        let next_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        if next_mtime == prev_mtime {
            return false;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            self.files.write().unwrap().set_index_mtime(next_mtime);
            return false;
        };
        let next = files::PathIndex::from_bytes(bytes);
        let old = {
            let mut f = self.files.write().unwrap();
            if f.index_mtime() == next_mtime {
                return false;
            }
            f.swap_index(next, next_mtime)
        };
        drop(old);
        self.trim_heap();
        true
    }

    /// Calls `malloc_trim(0)` on its own thread after an index swap so queries
    /// never wait on arena trimming.
    fn trim_heap(self: &Arc<Self>) {
        if self.trim_running.swap(true, Ordering::SeqCst) {
            self.trim_again.store(true, Ordering::SeqCst);
            return;
        }
        let st = self.clone();
        let spawned = std::thread::Builder::new().name("lume-trim".into()).spawn(move || {
            loop {
                files::trim_heap_now();
                if !st.trim_again.swap(false, Ordering::SeqCst) {
                    break;
                }
            }
            st.trim_running.store(false, Ordering::SeqCst);
            if st.trim_again.swap(false, Ordering::SeqCst) {
                st.trim_heap();
            }
        });
        if spawned.is_err() {
            self.trim_running.store(false, Ordering::SeqCst);
        }
    }

    fn handle(self: &Arc<Self>, req: &Value, writer: Option<&Arc<Mutex<UnixStream>>>) -> Value {
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let t0 = Instant::now();
        let mut out = match req["op"].as_str().unwrap_or("") {
            "query" => {
                let mode = req["mode"].as_str().unwrap_or("apps");
                let q = req["q"].as_str().unwrap_or("");
                self.queries.fetch_add(1, Ordering::Relaxed);
                let mut v = self.query(mode, q);
                v["mode"] = json!(mode);
                v["q"] = json!(q);
                if mode == "apps" {
                    // After the answer is built: this one never waits for icons.
                    self.refresh_icons(false);
                }
                v
            }
            "opened" => {
                let (kind, key) = (req["kind"].as_str().unwrap_or(""), req["key"].as_str().unwrap_or(""));
                self.usage.lock().unwrap().record(kind, key);
                json!({ "ok": true })
            }
            "prewarm" => {
                self.refresh_index();
                self.refresh_recents(false);
                let st = self.clone();
                std::thread::spawn(move || st.usage.lock().unwrap().prune_missing_files());
                json!({ "ok": true })
            }
            "shell_entries" => match serde_json::from_value::<Vec<apps::ShellEntry>>(req["entries"].clone()) {
                Ok(e) => {
                    self.apps.lock().unwrap().set_shell_entries(e);
                    self.refresh_icons(true);
                    json!({ "ok": true })
                }
                Err(e) => json!({ "error": e.to_string() }),
            },
            // The shell reads its icon theme once, at its start; a daemon that
            // outlived it may have been started under another one.
            "icon_theme" => {
                let name = req["name"].as_str().unwrap_or("").to_string();
                self.set_icon_theme(name);
                json!({ "ok": true })
            }
            "subscribe" => {
                if let Some(w) = writer {
                    self.subscribe(w);
                }
                json!({ "ok": true })
            }
            // The raw matcher answer, without frequency: what the parity check
            // against fzf reads.
            "fuzzy" => json!({ "paths": self.files.read().unwrap().fuzzy_top(req["q"].as_str().unwrap_or("")) }),
            "stats" => {
                let f = self.files.read().unwrap();
                let (apps, icon_files) = {
                    let a = self.apps.lock().unwrap();
                    (a.count(), a.icon_file_count())
                };
                json!({
                    "apps": apps,
                    "iconTheme": self.icon_theme.lock().unwrap().clone(),
                    "iconFiles": icon_files,
                    "files": f.len(),
                    "queries": self.queries.load(Ordering::Relaxed),
                    "indexAgeSeconds": f.index_age().map(|a| a.as_secs()),
                    "version": env!("CARGO_PKG_VERSION"),
                })
            }
            other => json!({ "error": format!("unknown op {other:?}") }),
        };
        out["id"] = id;
        out["ms"] = json!((t0.elapsed().as_secs_f64() * 1000.0 * 100.0).round() / 100.0);
        out
    }
}

/// The index script, written next to the socket (the binary carries it).
fn write_script() -> Option<PathBuf> {
    let dir = PathBuf::from(std::env::var("XDG_RUNTIME_DIR").ok()?).join("lume-launcher");
    std::fs::create_dir_all(&dir).ok()?;
    let p = dir.join("launcher-file-index.sh");
    if std::fs::read_to_string(&p).ok().as_deref() != Some(INDEX_SCRIPT) {
        std::fs::write(&p, INDEX_SCRIPT).ok()?;
    }
    Some(p)
}

/// The files modified in the last 14 days, newest first (30 at most): the
/// script's own walk, with the exclude set the index was built with.
fn script_recents(index: &std::path::Path) -> Vec<String> {
    let Some(script) = write_script() else { return Vec::new() };
    let out = std::process::Command::new("bash")
        .arg(&script)
        .arg("recent")
        .arg(index)
        .args(user_excludes())
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output();
    match out {
        Ok(o) => o
            .stdout
            .split(|b| *b == 0)
            .filter(|p| !p.is_empty())
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// A line for stdout; a closed pipe (`| head`) ends the command quietly.
fn say(line: std::fmt::Arguments) {
    use std::io::Write as _;
    if writeln!(std::io::stdout().lock(), "{line}").is_err() {
        std::process::exit(0);
    }
}

/// `launcher_files_exclude` of the shell's settings.json.
fn user_excludes() -> Vec<String> {
    let base = std::env::var("XDG_CONFIG_HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("{}/.config", util::home()));
    std::fs::read_to_string(format!("{base}/lumeos/settings.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["launcher_files_exclude"].as_array().cloned())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

fn default_socket() -> PathBuf {
    let run = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    PathBuf::from(run).join("lume-launcher.sock")
}

/// Spawns `cmd` tied to the calling thread via `PR_SET_PDEATHSIG(SIGTERM)` so
/// the child exits immediately if this daemon exits or is killed with SIGKILL.
/// Callers must keep the spawning thread alive for the child's lifetime.
fn spawn_tied(cmd: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        const PR_SET_PDEATHSIG: std::ffi::c_int = 1;
        const SIGTERM: std::ffi::c_int = 15;
        unsafe extern "C" {
            fn prctl(option: std::ffi::c_int, ...) -> std::ffi::c_int;
            fn getppid() -> std::ffi::c_int;
            fn _exit(status: std::ffi::c_int) -> !;
        }
        let parent_pid = std::process::id() as std::ffi::c_int;
        // SAFETY: `prctl`, `getppid`, and `_exit` are async-signal-safe; this
        // only arms parent-death signal delivery for the newly forked child.
        unsafe {
            cmd.pre_exec(move || {
                prctl(PR_SET_PDEATHSIG, SIGTERM);
                if getppid() != parent_pid {
                    _exit(0);
                }
                Ok(())
            });
        }
    }
    cmd.spawn()
}

/// Watches GSettings/dconf for live icon-theme changes with zero polling.
/// Blocks on `dconf watch /org/gnome/desktop/interface/icon-theme`.
fn watch_icon_theme_with<F>(state: Arc<State>, dconf_program: &str, read_theme: F)
where
    F: Fn() -> Option<String>,
{
    // Sync once from live GSettings unless explicitly overridden via LUME_ICON_THEME
    // (QS_ICON_THEME is frozen at login and goes stale after an in-session switch).
    if std::env::var_os("LUME_ICON_THEME").is_none_or(|v| v.is_empty()) {
        if let Some(name) = read_theme() {
            state.set_icon_theme(name);
        }
    }
    let mut cmd = std::process::Command::new(dconf_program);
    cmd.args(["watch", DCONF_ICON_THEME_PATH])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let Ok(mut child) = spawn_tied(&mut cmd) else {
        return;
    };
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return;
    };
    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        if line.trim() == DCONF_ICON_THEME_PATH {
            if let Some(name) = read_theme() {
                state.set_icon_theme(name);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn start_icon_theme_watcher(state: Arc<State>) {
    let _ = std::thread::Builder::new()
        .name("lume-icon-watch".into())
        .spawn(move || watch_icon_theme_with(state, "dconf", icons::theme_from_gsettings));
}

fn handle_connection(conn: UnixStream, state: Arc<State>) {
    let Ok(writer) = conn.try_clone() else { return };
    let _ = writer.set_write_timeout(Some(Duration::from_millis(200)));
    let writer = Arc::new(Mutex::new(writer));
    for line in BufReader::new(conn).lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<Value>(&line) {
            Ok(req) => state.handle(&req, Some(&writer)),
            Err(e) => json!({ "id": null, "error": format!("bad request: {e}") }),
        };
        let ok = writer.lock().is_ok_and(|mut w| writeln!(w, "{answer}").is_ok());
        if !ok {
            break;
        }
    }
}

fn serve(socket: PathBuf) -> std::io::Result<()> {
    if UnixStream::connect(&socket).is_ok() {
        eprintln!("lume-launcherd: already running on {}", socket.display());
        return Ok(());
    }
    let _ = std::fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)?;
    let state = State::new();
    state.refresh_recents(true);
    // The icon files that exist already, before the first answer (a pass that
    // only reads); what is missing is rendered on a thread right after.
    state.icon_pass(false);
    state.refresh_icons(true);
    start_icon_theme_watcher(state.clone());
    eprintln!("lume-launcherd: listening on {}", socket.display());
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        let state = state.clone();
        std::thread::spawn(move || handle_connection(conn, state));
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str).unwrap_or("");
    match arg(0) {
        "serve" => {
            let socket = if arg(1) == "--socket" { PathBuf::from(arg(2)) } else { default_socket() };
            if let Err(e) = serve(socket) {
                eprintln!("lume-launcherd: {e}");
                std::process::exit(1);
            }
        }
        "query" => {
            let state = State::new();
            if arg(1) == "files" && arg(2).trim().chars().count() < 2 {
                let index = state.files.read().unwrap().index_path().to_path_buf();
                state.files.write().unwrap().set_recents(script_recents(&index));
            }
            if arg(1) == "apps" {
                // What is on disk already; rendering is the daemon's job.
                state.icon_pass(false);
            }
            let v = state.query(arg(1), arg(2));
            if args.iter().any(|a| a == "--json") {
                say(format_args!("{v}"));
            } else {
                for r in v["rows"].as_array().into_iter().flatten() {
                    say(format_args!("{}\t{}", r["name"].as_str().unwrap_or(""), r["sub"].as_str().unwrap_or("")));
                }
            }
        }
        "fuzzy" => {
            let f = files::Files::new(files::Files::default_index());
            for p in f.fuzzy_top(arg(1)) {
                say(format_args!("{p}"));
            }
        }
        // Where each app icon comes from. With --render the missing rasters
        // are made now (what the daemon does on its own).
        "icons" => {
            let state = State::new();
            let t0 = Instant::now();
            let pass = state.icon_pass(arg(1) == "--render");
            let mut names: Vec<&String> = pass.sources.keys().collect();
            names.sort();
            for name in &names {
                let src = &pass.sources[*name];
                let png = pass.files.get(*name).map(String::as_str).unwrap_or("(not rendered yet)");
                say(format_args!("{name}\t{}\t{png}", src.path.display()));
            }
            eprintln!(
                "theme {:?}: {} of {} names have a PNG ({} rendered now, {} failed), {:.0} ms",
                state.icon_theme.lock().unwrap(),
                pass.files.len(),
                state.apps.lock().unwrap().icon_names().len(),
                pass.rendered,
                pass.failed,
                t0.elapsed().as_secs_f64() * 1000.0
            );
        }
        // Debugging aid: the sort key of every stdin line for a query.
        "score" => {
            let query = fzf::Query::parse(arg(1));
            let mut slab = fzf::Slab::default();
            for line in std::io::stdin().lines().map_while(Result::ok) {
                match fzf::rank(&query, &line, &mut slab) {
                    Some((s, e, l)) => println!("{}\t{e}\t{l}\t{line}", u16::MAX - s),
                    None => println!("-\t-\t-\t{line}"),
                }
            }
        }
        "bench" => {
            let state = State::new();
            let n: usize = arg(3).parse().unwrap_or(50);
            let _ = state.query(arg(1), arg(2));
            let t0 = Instant::now();
            let mut rows = 0;
            for _ in 0..n {
                rows = state.query(arg(1), arg(2))["rows"].as_array().map_or(0, Vec::len);
            }
            println!(
                "{} {:?}: {:.2} ms per answer ({} rows, {} runs)",
                arg(1),
                arg(2),
                t0.elapsed().as_secs_f64() * 1000.0 / n as f64,
                rows,
                n
            );
        }
        _ => {
            eprintln!("usage: lume-launcherd serve [--socket PATH] | query MODE [TEXT] [--json] | fuzzy TEXT | bench MODE TEXT [N] | icons [--render]");
            std::process::exit(2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_state(index: PathBuf, usage: PathBuf) -> Arc<State> {
        Arc::new(State {
            apps: Mutex::new(apps::Apps::new()),
            usage: Mutex::new(usage::Usage::open(usage)),
            files: RwLock::new(files::Files::new(index)),
            building: AtomicBool::new(false),
            recents_running: AtomicBool::new(false),
            trim_running: AtomicBool::new(false),
            trim_again: AtomicBool::new(false),
            queries: AtomicU64::new(0),
            icon_theme: Mutex::new(String::new()),
            icons_running: AtomicBool::new(false),
            icons_again: AtomicBool::new(false),
            icons_done: Mutex::new(None),
            subscribers: Mutex::new(Vec::new()),
            icon_bases: None,
            icon_cache: None,
        })
    }

    fn write_png(path: &std::path::Path) {
        const PNG_1X1: &[u8] = &[
            0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', 0, 0, 0, 13, b'I', b'H', b'D', b'R',
            0, 0, 0, 64, 0, 0, 0, 64, 8, 6, 0, 0, 0,
        ];
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, PNG_1X1).unwrap();
    }

    fn make_icon_test_state(dir: &std::path::Path) -> (Arc<State>, PathBuf, PathBuf) {
        let bases = dir.join("icons");
        let cache = dir.join("cache");
        for theme in ["theme_a", "theme_b"] {
            let idx = bases.join(theme).join("index.theme");
            std::fs::create_dir_all(idx.parent().unwrap()).unwrap();
            std::fs::write(
                &idx,
                format!("[Icon Theme]\nName={theme}\nDirectories=apps/64\n\n[apps/64]\nSize=64\nType=Fixed\n"),
            )
            .unwrap();
        }
        let png_a = bases.join("theme_a/apps/64/lume-n3-demo.png");
        let png_b = bases.join("theme_b/apps/64/lume-n3-demo.png");
        write_png(&png_a);
        write_png(&png_b);

        let mut apps = apps::Apps::new();
        apps.set_shell_entries(vec![apps::ShellEntry {
            name: "LumeN3Demo".into(),
            sub: String::new(),
            icon: String::new(),
            app_icon: "lume-n3-demo".into(),
            section: String::new(),
            keywords: Vec::new(),
        }]);
        let st = Arc::new(State {
            apps: Mutex::new(apps),
            usage: Mutex::new(usage::Usage::open(dir.join("usage.json"))),
            files: RwLock::new(files::Files::new(dir.join("missing-index"))),
            building: AtomicBool::new(false),
            recents_running: AtomicBool::new(false),
            trim_running: AtomicBool::new(false),
            trim_again: AtomicBool::new(false),
            queries: AtomicU64::new(0),
            icon_theme: Mutex::new("theme_a".into()),
            icons_running: AtomicBool::new(false),
            icons_again: AtomicBool::new(false),
            icons_done: Mutex::new(None),
            subscribers: Mutex::new(Vec::new()),
            icon_bases: Some(vec![bases]),
            icon_cache: Some(cache),
        });
        st.icon_pass(true);
        (st, png_a, png_b)
    }

    fn read_json_line(reader: &mut BufReader<UnixStream>) -> Value {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "unexpected EOF on socket");
        serde_json::from_str(&line).unwrap()
    }

    #[test]
    fn icon_theme_change_broadcasts_only_to_subscribed_clients_and_updates_rows() {
        let dir = std::env::temp_dir().join(format!("lume-n3-sub-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (st, png_a, png_b) = make_icon_test_state(&dir);

        let (mut sub_client, sub_server) = UnixStream::pair().unwrap();
        sub_client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut sub_reader = BufReader::new(sub_client.try_clone().unwrap());
        let st_a = st.clone();
        let h_a = std::thread::spawn(move || handle_connection(sub_server, st_a));

        let (mut plain_client, plain_server) = UnixStream::pair().unwrap();
        plain_client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut plain_reader = BufReader::new(plain_client.try_clone().unwrap());
        let st_b = st.clone();
        let h_b = std::thread::spawn(move || handle_connection(plain_server, st_b));

        // Client A subscribes to push events; Client B stays plain request/response.
        writeln!(sub_client, "{{\"id\":0,\"op\":\"subscribe\"}}").unwrap();
        assert_eq!(read_json_line(&mut sub_reader)["ok"], true);

        // Initial query sees theme_a's PNG.
        writeln!(sub_client, "{{\"id\":1,\"op\":\"query\",\"mode\":\"apps\",\"q\":\"LumeN3Demo\"}}").unwrap();
        let q1 = read_json_line(&mut sub_reader);
        assert_eq!(q1["rows"][0]["iconFile"], png_a.to_str().unwrap());

        // Switching theme triggers background icon_pass and pushes icons_changed to Client A.
        writeln!(sub_client, "{{\"id\":2,\"op\":\"icon_theme\",\"name\":\"theme_b\"}}").unwrap();
        let mut saw_ok = false;
        let mut saw_event = false;
        for _ in 0..2 {
            let msg = read_json_line(&mut sub_reader);
            if msg["event"] == "icons_changed" {
                assert_eq!(msg["theme"], "theme_b");
                saw_event = true;
            } else if msg["id"] == 2 {
                assert_eq!(msg["ok"], true);
                saw_ok = true;
            }
        }
        assert!(saw_ok && saw_event, "expected both ack and icons_changed event");

        // Unsubscribed Client B gets only its own response, never unsolicited events.
        writeln!(plain_client, "{{\"id\":9,\"op\":\"stats\"}}").unwrap();
        let stats = read_json_line(&mut plain_reader);
        assert_eq!(stats["id"], 9);
        assert_eq!(stats["iconTheme"], "theme_b");

        // Subsequent query immediately returns theme_b's PNG.
        writeln!(sub_client, "{{\"id\":3,\"op\":\"query\",\"mode\":\"apps\",\"q\":\"LumeN3Demo\"}}").unwrap();
        let q2 = read_json_line(&mut sub_reader);
        assert_eq!(q2["rows"][0]["iconFile"], png_b.to_str().unwrap());

        drop(sub_reader);
        drop(sub_client);
        drop(plain_reader);
        drop(plain_client);
        h_a.join().unwrap();
        h_b.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dconf_watcher_propagates_theme_changes_and_leaves_no_orphan() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("lume-n3-dconf-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (st, _png_a, png_b) = make_icon_test_state(&dir);

        let (mut sub_client, sub_server) = UnixStream::pair().unwrap();
        sub_client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut sub_reader = BufReader::new(sub_client.try_clone().unwrap());
        let st_c = st.clone();
        let h_c = std::thread::spawn(move || handle_connection(sub_server, st_c));

        writeln!(sub_client, "{{\"id\":0,\"op\":\"subscribe\"}}").unwrap();
        assert_eq!(read_json_line(&mut sub_reader)["ok"], true);

        let pid_file = dir.join("dconf.pid");
        let marker = dir.join("switched");
        let fake_dconf = dir.join("fake-dconf");
        std::fs::write(
            &fake_dconf,
            format!(
                "#!/bin/sh\necho $$ >'{}'\n: >'{}'\nprintf '{}\\n  \\n\\n'\n",
                pid_file.display(),
                marker.display(),
                DCONF_ICON_THEME_PATH
            ),
        )
        .unwrap();
        std::fs::set_permissions(&fake_dconf, std::fs::Permissions::from_mode(0o755)).unwrap();

        let dconf_str = fake_dconf.to_string_lossy().into_owned();
        let marker_r = marker.clone();
        let st_w = st.clone();
        let h_w = std::thread::spawn(move || {
            watch_icon_theme_with(st_w, &dconf_str, move || {
                Some(if marker_r.exists() { "theme_b" } else { "theme_a" }.to_string())
            });
        });

        let ev = read_json_line(&mut sub_reader);
        assert_eq!(ev["event"], "icons_changed");
        assert_eq!(ev["theme"], "theme_b");

        h_w.join().unwrap();
        // Verify child process was reaped and is not alive/zombie.
        if let Ok(pid_txt) = std::fs::read_to_string(&pid_file) {
            if let Ok(pid) = pid_txt.trim().parse::<u32>() {
                assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists(), "dconf child {pid} leaked");
            }
        }

        writeln!(sub_client, "{{\"id\":4,\"op\":\"query\",\"mode\":\"apps\",\"q\":\"LumeN3Demo\"}}").unwrap();
        let q = read_json_line(&mut sub_reader);
        assert_eq!(q["rows"][0]["iconFile"], png_b.to_str().unwrap());

        drop(sub_reader);
        drop(sub_client);
        h_c.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn pss_anon_kb() -> u64 {
        std::fs::read_to_string("/proc/self/smaps_rollup")
            .unwrap_or_default()
            .lines()
            .find_map(|l| l.strip_prefix("Pss_Anon:"))
            .and_then(|v| v.split_whitespace().next())
            .and_then(|s| s.parse().ok())
            .unwrap_or(0)
    }

    #[test]
    fn reloading_132k_file_index_20_times_keeps_rss_bounded() {
        let dir = std::env::temp_dir().join(format!("lume-n1-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let idx = dir.join("launcher-files");
        files::tests::write_synthetic_132k_index(&idx);

        let st = test_state(idx.clone(), dir.join("usage.json"));
        assert_eq!(st.files.read().unwrap().len(), 132_281);
        let base_pss_kb = pss_anon_kb();

        for r in 1..=20usize {
            let tmp = dir.join(format!("launcher-files.tmp.{r}"));
            std::fs::copy(&idx, &tmp).unwrap();
            let t = std::time::SystemTime::now() + Duration::from_secs(r as u64);
            std::fs::File::options().write(true).open(&tmp).unwrap().set_modified(t).unwrap();
            std::fs::rename(&tmp, &idx).unwrap();

            let st_c = st.clone();
            std::thread::spawn(move || {
                assert!(st_c.reload_files_if_changed());
            })
            .join()
            .unwrap();

            // Wait for the background trim thread to finish before the next check.
            let wait_start = Instant::now();
            while st.trim_running.load(Ordering::SeqCst) && wait_start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert!(!st.trim_running.load(Ordering::SeqCst), "trim thread did not complete");
        }

        // Verify queries still work right after the 20 reloads.
        assert!(!st.files.read().unwrap().fuzzy_top("component_item_042").is_empty());

        let after_pss_kb = pss_anon_kb();
        let _ = std::fs::remove_dir_all(&dir);
        // Before the single-buffer + malloc_trim fix, 20 reloads grew Pss_Anon by
        // ~48 MB (from ~16 MB to ~64 MB). With a single buffer and async trim it
        // stays within a few MB of the initial load.
        assert!(
            after_pss_kb <= base_pss_kb + 16 * 1024,
            "Pss_Anon grew too much across 20 reloads: base={} KB, after={} KB (delta={} KB)",
            base_pss_kb,
            after_pss_kb,
            after_pss_kb.saturating_sub(base_pss_kb),
        );
    }
}
