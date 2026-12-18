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
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

const INDEX_SCRIPT: &str = include_str!("../assets/launcher-file-index.sh");

/// How long an icon pass stays good while nothing else changed: an icon
/// replaced on disk is picked up by the first apps query after this.
const ICON_TTL: Duration = Duration::from_secs(30);

struct State {
    apps: Mutex<apps::Apps>,
    usage: Mutex<usage::Usage>,
    files: RwLock<files::Files>,
    building: AtomicBool,
    recents_running: AtomicBool,
    /// Queries answered since the start (what `stats` reports).
    queries: AtomicU64,
    /// The theme the icons are resolved under (the shell's; "" = not known,
    /// and then no row carries an `iconFile`).
    icon_theme: Mutex<String>,
    icons_running: AtomicBool,
    icons_again: AtomicBool,
    /// The last finished pass: when, for which scan of the apps, under which theme.
    icons_done: Mutex<Option<(Instant, u64, String)>>,
}

impl State {
    fn new() -> Arc<Self> {
        Arc::new(State {
            apps: Mutex::new(apps::Apps::new()),
            usage: Mutex::new(usage::Usage::open(usage::Usage::default_path())),
            files: RwLock::new(files::Files::new(files::Files::default_index())),
            building: AtomicBool::new(false),
            recents_running: AtomicBool::new(false),
            queries: AtomicU64::new(0),
            icon_theme: Mutex::new(icons::theme_from_env()),
            icons_running: AtomicBool::new(false),
            icons_again: AtomicBool::new(false),
            icons_done: Mutex::new(None),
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
        let pass = icons::pass(&theme, &names, icons::base_dirs(), &icons::cache_dir(), write);
        self.apps.lock().unwrap().set_icon_files(pass.files.clone());
        *self.icons_done.lock().unwrap() = Some((Instant::now(), generation, theme));
        pass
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
            "running" => json!({ "rows": windows::results(q), "parent": null }),
            "files" => {
                if self.files.read().unwrap().index_changed() && self.files.write().unwrap().reload_if_changed() {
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
            if st.files.write().unwrap().reload_if_changed() {
                st.refresh_recents(true);
            }
            st.building.store(false, Ordering::SeqCst);
        });
    }

    fn handle(self: &Arc<Self>, req: &Value) -> Value {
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
    eprintln!("lume-launcherd: listening on {}", socket.display());
    for conn in listener.incoming() {
        let Ok(conn) = conn else { continue };
        let state = state.clone();
        std::thread::spawn(move || {
            let Ok(mut writer) = conn.try_clone() else { return };
            for line in BufReader::new(conn).lines() {
                let Ok(line) = line else { break };
                if line.trim().is_empty() {
                    continue;
                }
                let answer = match serde_json::from_str::<Value>(&line) {
                    Ok(req) => state.handle(&req),
                    Err(e) => json!({ "id": null, "error": format!("bad request: {e}") }),
                };
                if writeln!(writer, "{answer}").is_err() {
                    break;
                }
            }
        });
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
