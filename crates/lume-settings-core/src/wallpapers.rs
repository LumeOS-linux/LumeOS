//! Wallpapers service: reading, applying, and persisting desktop wallpapers.
//!
//! - On `lume-comp` (and any non-Hyprland Wayland compositor): applies wallpapers
//!   natively via `swaybg` using a flicker-free overlap swap (spawn new `swaybg`
//!   first, wait for it to map its layer-shell surface, then terminate old `swaybg`
//!   instances) and persists state atomically to `~/.config/lumeos/wallpaper.conf`
//!   (migrated once from the Hyprland-era `~/.config/hypr/wallpaper.conf`) and
//!   `~/.config/lumeos/wallpaper`, so `lume-settings`, `lume-bar`,
//!   `lume-session-comp` and the lock screen stay in sync (plus
//!   `~/.config/hypr/hyprlock-wallpaper.conf` only where hyprlock is still set up).
//! - On Hyprland: delegates to `~/.config/hypr/scripts/wallpaper.sh` (`hyprpaper` IPC)
//!   when present, keeping full Hyprland compatibility.

use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use image::ImageReader;
use image::imageops::FilterType;
use lume_wm::CompositorKind;

/// Image fit on screen (`fit_mode`, persisted in `wallpaper.conf`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FitMode {
    #[default]
    Cover,
    Contain,
    Tile,
}

impl FitMode {
    pub const ALL: [FitMode; 3] = [FitMode::Cover, FitMode::Contain, FitMode::Tile];
    pub const LABELS: [&'static str; 3] = ["Fill", "Fit", "Tile"];

    pub fn as_str(self) -> &'static str {
        match self {
            FitMode::Cover => "cover",
            FitMode::Contain => "contain",
            FitMode::Tile => "tile",
        }
    }

    /// Corresponding `swaybg -m <mode>` argument.
    pub fn swaybg_mode(self) -> &'static str {
        match self {
            FitMode::Cover => "fill",
            FitMode::Contain => "fit",
            FitMode::Tile => "tile",
        }
    }

    pub fn parse(s: &str) -> Option<FitMode> {
        match s.trim() {
            "cover" | "fill" => Some(FitMode::Cover),
            "contain" | "fit" => Some(FitMode::Contain),
            "tile" => Some(FitMode::Tile),
            _ => None,
        }
    }

    pub fn index(self) -> usize {
        match self {
            FitMode::Cover => 0,
            FitMode::Contain => 1,
            FitMode::Tile => 2,
        }
    }
}

/// Wallpaper daemon backend selected for the active compositor session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallpaperBackend {
    /// Native Wayland `wlr-layer-shell` background via `swaybg` (`lume-comp` / generic Wayland).
    Swaybg,
    /// Hyprland `hyprpaper` IPC via `~/.config/hypr/scripts/wallpaper.sh`.
    Hyprpaper,
}

/// Persisted wallpaper configuration (shared by `wallpaper.conf`, `lume-bar`, and `lume-session-comp`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WallpaperStatus {
    pub current: String,
    pub mode: FitMode,
    pub per_scheme: bool,
    pub light: String,
    pub dark: String,
}

/// Downscaled RGBA pixels ready for a UI image handle.
#[derive(Debug, Clone)]
pub struct Thumbnail {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Serializes mutating wallpaper operations so rapid clicks (e.g. picking a
/// wallpaper then immediately switching fit mode) do not race on state files or `swaybg`.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

/// How long we wait for a freshly spawned `swaybg` to decode the image and map its
/// `wlr-layer-shell` surface before terminating the previous `swaybg` instance.
const SWAYBG_OVERLAP_POLLS: usize = 4;
const SWAYBG_OVERLAP_STEP: Duration = Duration::from_millis(50);

pub fn home_dir() -> String {
    std::env::var("HOME").unwrap_or_default()
}

pub fn script_path() -> PathBuf {
    PathBuf::from(home_dir()).join(".config/hypr/scripts/wallpaper.sh")
}

/// Primary wallpaper state file watched by `lume-settings` and `lume-bar`
/// (`~/.config/lumeos/wallpaper.conf`; the old `~/.config/hypr/wallpaper.conf`
/// is copied over the first time).
pub fn state_path() -> PathBuf {
    let home = home_dir();
    migrate_legacy_state_in(&home);
    state_path_in(&home)
}

/// Plain-text LumeOS wallpaper path file (`~/.config/lumeos/wallpaper`).
pub fn lume_state_path() -> PathBuf {
    lume_state_path_in(&home_dir())
}

/// Hyprlock wallpaper include file (`~/.config/hypr/hyprlock-wallpaper.conf`).
pub fn lock_wallpaper_path() -> PathBuf {
    lock_wallpaper_path_in(&home_dir())
}

pub fn waypaper_config_path() -> PathBuf {
    PathBuf::from(home_dir()).join(".config/waypaper/config.ini")
}

fn state_path_in(home: &str) -> PathBuf {
    PathBuf::from(home).join(".config/lumeos/wallpaper.conf")
}

/// Where the state lived while LumeOS ran on Hyprland (Hyprland's
/// `wallpaper.sh` still writes it).
fn legacy_state_path_in(home: &str) -> PathBuf {
    PathBuf::from(home).join(".config/hypr/wallpaper.conf")
}

/// Copies the old `~/.config/hypr/wallpaper.conf` to the LumeOS one when
/// that one does not exist yet. The old file is left as it was.
pub fn migrate_legacy_state_in(home: &str) -> bool {
    if home.is_empty() {
        return false;
    }
    let new = state_path_in(home);
    if new.exists() || new.is_symlink() {
        return false;
    }
    match std::fs::read_to_string(legacy_state_path_in(home)) {
        Ok(old) => write_atomic(&new, &old).inspect_err(|e| log::warn!("wallpapers: migrating wallpaper.conf: {e}")).is_ok(),
        Err(_) => false,
    }
}

fn lume_state_path_in(home: &str) -> PathBuf {
    PathBuf::from(home).join(".config/lumeos/wallpaper")
}

fn lock_wallpaper_path_in(home: &str) -> PathBuf {
    PathBuf::from(home).join(".config/hypr/hyprlock-wallpaper.conf")
}

/// Selects the wallpaper backend for `compositor`.
///
/// Only uses `hyprpaper` (`wallpaper.sh`) when actively running inside Hyprland
/// AND the helper script exists. On `lume-comp` (and unknown/generic sessions)
/// always uses native `swaybg` so `hyprpaper` is never spawned uselessly.
pub fn select_backend(compositor: CompositorKind, hypr_script_exists: bool) -> WallpaperBackend {
    match compositor {
        CompositorKind::Hyprland if hypr_script_exists => WallpaperBackend::Hyprpaper,
        _ => WallpaperBackend::Swaybg,
    }
}

/// Returns the wallpaper backend for the live session.
pub fn active_backend() -> WallpaperBackend {
    select_backend(lume_wm::detect_compositor(), script_path().is_file())
}

fn expand_tilde(raw: &str, home: &str) -> String {
    let trimmed = raw.trim();
    if trimmed == "~" {
        return home.to_string();
    }
    if let Some(rest) = trimmed.strip_prefix("~/") {
        return format!("{home}/{rest}");
    }
    trimmed.to_string()
}

/// Parses the 5-line output of `wallpaper.sh status`:
/// current image, fit_mode, per_scheme ("on"/"off"), light image, dark image.
pub fn parse_status(output: &str) -> WallpaperStatus {
    let mut lines = output.lines();
    let next = |it: &mut std::str::Lines<'_>| it.next().unwrap_or("").trim().to_string();
    let current = next(&mut lines);
    let mode = FitMode::parse(&next(&mut lines)).unwrap_or(FitMode::Cover);
    let per_scheme = next(&mut lines) == "on";
    let light = next(&mut lines);
    let dark = next(&mut lines);
    WallpaperStatus { current, mode, per_scheme, light, dark }
}

/// Parses the key-value `wallpaper.conf` format read by `lume-bar`, `lume-session-comp`,
/// and `wallpaper.sh`.
pub fn parse_conf(conf: &str, home: &str) -> WallpaperStatus {
    let mut status = WallpaperStatus::default();
    for line in conf.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((key, value)) = trimmed.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let value = value.trim();
        match key {
            "wallpaper" => status.current = expand_tilde(value, home),
            "fit_mode" => status.mode = FitMode::parse(value).unwrap_or(FitMode::Cover),
            "per_scheme" => status.per_scheme = matches!(value, "on" | "true" | "1"),
            "wallpaper_light" => status.light = expand_tilde(value, home),
            "wallpaper_dark" => status.dark = expand_tilde(value, home),
            _ => {}
        }
    }
    status
}

/// Formats `status` as a `wallpaper.conf` file compatible with `lume-bar`,
/// `lume-session-comp`, `hyprlock`, and `wallpaper.sh`.
pub fn format_conf(status: &WallpaperStatus) -> String {
    format!(
        "# Wallpaper state — managed by LumeOS Settings\n\
         # Compatible with swaybg (lume-comp), lume-bar, hyprlock, and hyprpaper.\n\n\
         wallpaper = {}\n\
         fit_mode = {}\n\
         per_scheme = {}\n\
         wallpaper_light = {}\n\
         wallpaper_dark = {}\n",
        status.current,
        status.mode.as_str(),
        if status.per_scheme { "on" } else { "off" },
        status.light,
        status.dark,
    )
}

/// Reads the persisted wallpaper status under `home`, checking
/// `~/.config/lumeos/wallpaper.conf` first (migrated from the Hyprland-era
/// file when missing) and falling back to `~/.config/lumeos/wallpaper` if
/// `wallpaper` is absent or empty.
pub fn read_status_in(home: &str) -> WallpaperStatus {
    migrate_legacy_state_in(home);
    let mut status = std::fs::read_to_string(state_path_in(home))
        .map(|raw| parse_conf(&raw, home))
        .unwrap_or_default();

    if status.current.is_empty()
        && let Ok(raw) = std::fs::read_to_string(lume_state_path_in(home))
        && let Some(line) = raw.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'))
    {
        status.current = expand_tilde(line, home);
    }

    status
}

/// Reads the current wallpaper state directly from persisted LumeOS/Hypr config files.
pub fn read_status() -> WallpaperStatus {
    read_status_in(&home_dir())
}

/// Suggests a fallback gallery folder when `wallpaper_folder` is not yet set in
/// `settings.json` and no waypaper config exists.
pub fn default_wallpaper_folder(current_wallpaper: &str, home: &str) -> Option<String> {
    if !current_wallpaper.is_empty()
        && let Some(parent) = Path::new(current_wallpaper).parent()
        && parent.is_dir()
    {
        return Some(parent.to_string_lossy().into_owned());
    }
    for rel in ["Pictures/Wallpapers", ".local/share/lumeos/wallpapers"] {
        let candidate = PathBuf::from(home).join(rel);
        if candidate.is_dir() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

/// Atomically writes `content` to `path` via a sibling temp file + `rename` so
/// inotify directory watchers (`lume-settings`, `lume-bar`) observe a complete file.
fn write_atomic(path: &Path, content: &str) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| format!("invalid path: {}", path.display()))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;

    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("state");
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
    let tmp = parent.join(format!(".{name}.tmp.{}.{nanos}", std::process::id()));

    std::fs::write(&tmp, content).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("rename {} -> {}: {e}", tmp.display(), path.display()));
    }
    Ok(())
}

/// Atomically persists `status` to `~/.config/lumeos/wallpaper.conf` and
/// `~/.config/lumeos/wallpaper`, plus `~/.config/hypr/hyprlock-wallpaper.conf`
/// only where a hyprlock config still exists.
pub fn write_state_in(home: &str, status: &WallpaperStatus) -> Result<(), String> {
    write_atomic(&state_path_in(home), &format_conf(status))?;

    let plain = if status.current.is_empty() {
        String::new()
    } else {
        format!("{}\n", status.current)
    };
    write_atomic(&lume_state_path_in(home), &plain)?;

    if !PathBuf::from(home).join(".config/hypr/hyprlock.conf").exists() {
        return Ok(());
    }
    let lock_conf = format!(
        "# Generated by LumeOS Settings — sourced by hyprlock.conf\n$lockwall = {}\n",
        status.current
    );
    if let Err(e) = write_atomic(&lock_wallpaper_path_in(home), &lock_conf) {
        log::warn!("wallpapers: failed to update hyprlock-wallpaper.conf: {e}");
    }
    Ok(())
}

/// Parses the first `folder = ...` entry from waypaper's config.ini and
/// expands a leading `~` to `home`.
pub fn parse_waypaper_folder(ini: &str, home: &str) -> Option<String> {
    for line in ini.lines() {
        if !line.starts_with("folder") {
            continue;
        }
        let Some((_, value)) = line.split_once(" = ") else { continue };
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return None;
        }
        if let Some(rest) = trimmed.strip_prefix('~') {
            return Some(format!("{home}{rest}"));
        }
        return Some(trimmed.to_string());
    }
    None
}

/// Reads the fallback wallpaper folder from `~/.config/waypaper/config.ini`.
pub fn read_waypaper_folder() -> Option<String> {
    let raw = std::fs::read_to_string(waypaper_config_path()).ok()?;
    parse_waypaper_folder(&raw, &home_dir())
}

/// Builds the exact `argv` passed directly to `swaybg` (never via a shell, so
/// filenames containing spaces, quotes, or shell metacharacters are always safe).
pub fn build_swaybg_args(image: &str, mode: FitMode, output: Option<&str>) -> Vec<String> {
    let mut args = Vec::with_capacity(8);
    if let Some(out) = output.map(str::trim).filter(|s| !s.is_empty() && *s != "*") {
        args.push("-o".to_string());
        args.push(out.to_string());
    }
    args.push("-c".to_string());
    args.push("000000".to_string());
    args.push("-m".to_string());
    args.push(mode.swaybg_mode().to_string());
    args.push("-i".to_string());
    args.push(image.to_string());
    args
}

/// Returns whether a running `swaybg` process's `argv` should be replaced when
/// applying a new wallpaper for `target_output` (`None` / `Some("*")` = all outputs).
pub fn swaybg_cmdline_matches_output(argv: &[String], target_output: Option<&str>) -> bool {
    let target = target_output.map(str::trim).filter(|s| !s.is_empty() && *s != "*");
    let Some(want) = target else {
        // Applying to all outputs replaces every existing swaybg instance.
        return true;
    };

    let mut iter = argv.iter().skip(1);
    while let Some(arg) = iter.next() {
        if arg == "-o" || arg == "--output" {
            if let Some(val) = iter.next()
                && val == want
            {
                return true;
            }
        } else if let Some(val) = arg.strip_prefix("--output=")
            && val == want
        {
            return true;
        }
    }
    false
}

/// Locates the `swaybg` executable in `PATH` or standard system bin directories.
fn resolve_swaybg_bin() -> Result<PathBuf, String> {
    if let Ok(path_var) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join("swaybg");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    for fallback in ["/usr/bin/swaybg", "/usr/local/bin/swaybg"] {
        let p = PathBuf::from(fallback);
        if p.is_file() {
            return Ok(p);
        }
    }
    Err("swaybg is not installed (install swaybg to apply wallpapers on lume-comp)".to_string())
}

fn proc_uid_matches(pid: u32, expected_uid: u32) -> bool {
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
        return false;
    };
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            // Fields: real, effective, saved-set, filesystem UID
            let mut parts = rest.split_whitespace();
            let real = parts.next().and_then(|s| s.parse::<u32>().ok());
            let eff = parts.next().and_then(|s| s.parse::<u32>().ok());
            return real == Some(expected_uid) || eff == Some(expected_uid);
        }
    }
    false
}

fn read_proc_cmdline(pid: u32) -> Vec<String> {
    let Ok(bytes) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
        return Vec::new();
    };
    bytes
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .collect()
}

/// Lists PIDs owned by the current effective UID whose `/proc/<pid>/comm` equals `comm_name`.
/// When `output_filter` is `Some(target)`, additionally checks `swaybg_cmdline_matches_output`.
fn find_user_pids(comm_name: &str, exclude_pid: u32, output_filter: Option<Option<&str>>) -> Vec<u32> {
    // SAFETY: `geteuid` has no preconditions and cannot fail.
    let my_uid = unsafe { libc::geteuid() };
    let self_pid = std::process::id();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };

    let mut pids = Vec::new();
    for entry in entries.flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
            continue;
        };
        if pid <= 1 || pid == self_pid || pid == exclude_pid {
            continue;
        }
        let Ok(comm) = std::fs::read_to_string(format!("/proc/{pid}/comm")) else {
            continue;
        };
        if comm.trim() != comm_name {
            continue;
        }
        if !proc_uid_matches(pid, my_uid) {
            continue;
        }
        if let Some(target_output) = output_filter {
            let argv = read_proc_cmdline(pid);
            if !swaybg_cmdline_matches_output(&argv, target_output) {
                continue;
            }
        }
        pids.push(pid);
    }
    pids
}

fn terminate_pids(pids: &[u32]) {
    for &pid in pids {
        if pid > 1 {
            // SAFETY: `pid > 1` ensures we only signal a specific owned process, never a process group.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
    }
}

/// Applies `image` with `mode` using `swaybg` without black-screen flicker:
/// 1. Snapshots existing matching `swaybg` PIDs (and stray `hyprpaper` PIDs on `lume-comp`).
/// 2. Spawns the new detached `swaybg` via argv (never a shell).
/// 3. Waits ~200ms while checking `try_wait()` so the new layer-shell surface is mapped
///    (and aborts cleanly without killing the old wallpaper if `swaybg` exits early).
/// 4. Sends `SIGTERM` to old `swaybg` (and stray `hyprpaper`) PIDs.
/// 5. Hands the child handle to a lightweight reaper thread so it never becomes a zombie
///    inside long-lived callers like `lume-settings prewarm`.
fn apply_swaybg(image: &str, mode: FitMode, output: Option<&str>) -> Result<(), String> {
    let bin = resolve_swaybg_bin()?;
    let old_swaybg = find_user_pids("swaybg", 0, Some(output));
    let stray_hyprpaper = if lume_wm::detect_compositor() == CompositorKind::LumeComp {
        find_user_pids("hyprpaper", 0, None)
    } else {
        Vec::new()
    };

    let args = build_swaybg_args(image, mode, output);
    let use_scope = std::env::var_os("XDG_RUNTIME_DIR").is_some_and(|d| PathBuf::from(d).join("systemd/private").exists())
        && std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d.join("systemd-run").is_file()));
    let mut cmd = if use_scope {
        let mut c = Command::new("systemd-run");
        c.args(["--user", "--scope", "--slice=app.slice", "--collect", "--quiet", "--description=swaybg", "--"]).arg(&bin).args(&args);
        c
    } else {
        let mut c = Command::new(&bin);
        c.args(&args);
        c
    };
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    // SAFETY: `setsid()` is async-signal-safe and detaches `swaybg` into its own session
    // so it survives if `lume-settings` exits.
    unsafe {
        cmd.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }

    let mut child = cmd.spawn().map_err(|e| format!("failed to launch swaybg: {e}"))?;
    let new_pid = child.id();

    for _ in 0..SWAYBG_OVERLAP_POLLS {
        std::thread::sleep(SWAYBG_OVERLAP_STEP);
        match child.try_wait() {
            Ok(Some(status)) => {
                return Err(format!("swaybg exited early with {status}"));
            }
            Ok(None) => {}
            Err(e) => {
                log::warn!("wallpapers: try_wait on swaybg failed: {e}");
                break;
            }
        }
    }

    let to_stop: Vec<u32> = old_swaybg.into_iter().filter(|&pid| pid != new_pid).collect();
    terminate_pids(&to_stop);
    terminate_pids(&stray_hyprpaper);

    let _ = std::thread::Builder::new().name("swaybg-reap".into()).spawn(move || {
        let _ = child.wait();
    });

    Ok(())
}

fn current_scheme_is_dark() -> bool {
    let out = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.interface", "color-scheme"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output();
    match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).contains("dark"),
        _ => false,
    }
}

/// Pure state transition for saving a wallpaper with optional per-scheme tracking.
pub fn apply_save_to_status(
    mut status: WallpaperStatus,
    image: &str,
    mode: FitMode,
    is_dark: bool,
) -> WallpaperStatus {
    status.current = image.to_string();
    status.mode = mode;
    if status.per_scheme {
        if is_dark {
            status.dark = image.to_string();
        } else {
            status.light = image.to_string();
        }
    }
    status
}

/// Pure state transition for toggling light/dark per-scheme wallpapers.
pub fn apply_per_scheme_to_status(
    mut status: WallpaperStatus,
    on: bool,
    is_dark: bool,
) -> WallpaperStatus {
    status.per_scheme = on;
    if on && !status.current.is_empty() {
        if is_dark {
            status.dark = status.current.clone();
        } else {
            status.light = status.current.clone();
        }
    }
    status
}

/// Resolves which wallpaper (if any) `sync_scheme` should switch to for the active color scheme.
pub fn resolve_sync_target(status: &WallpaperStatus, is_dark: bool) -> Option<String> {
    if !status.per_scheme {
        return None;
    }
    let candidate = if is_dark { &status.dark } else { &status.light };
    if candidate.is_empty() || candidate == &status.current {
        return None;
    }
    Some(candidate.clone())
}

fn run_script_locked(args: &[&str]) -> Result<(), String> {
    let out = Command::new(script_path())
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("wallpaper.sh: {e}"))?;
    if out.status.success() {
        // wallpaper.sh (Hyprland) writes the old file: carry it over.
        let home = home_dir();
        if let Ok(conf) = std::fs::read_to_string(legacy_state_path_in(&home)) {
            let _ = write_atomic(&state_path_in(&home), &conf);
        }
        Ok(())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { format!("wallpaper.sh exited with {}", out.status) } else { err })
    }
}

/// Applies and persists a wallpaper across all monitors with `mode`.
pub fn save_wallpaper(path: &str, mode: FitMode) -> Result<(), String> {
    save_wallpaper_for_output(path, mode, None)
}

/// Applies and persists a wallpaper for a specific monitor (`Some("DP-1")`) or all
/// monitors (`None` / `Some("*")`) with `mode`.
pub fn save_wallpaper_for_output(path: &str, mode: FitMode, output: Option<&str>) -> Result<(), String> {
    if path.is_empty() {
        return Ok(());
    }
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    if active_backend() == WallpaperBackend::Hyprpaper && output.is_none() {
        run_script_locked(&["save", path, mode.as_str()])?;
        // Mirror active wallpaper path to ~/.config/lumeos/wallpaper for session portability.
        let home = home_dir();
        if !home.is_empty() {
            let resolved = std::fs::canonicalize(path)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| path.to_string());
            let _ = write_atomic(&lume_state_path_in(&home), &format!("{resolved}\n"));
        }
        return Ok(());
    }

    let p = Path::new(path);
    if !p.is_file() {
        return Err(format!("wallpaper file not found: {path}"));
    }
    let resolved = std::fs::canonicalize(p)
        .map(|c| c.to_string_lossy().into_owned())
        .unwrap_or_else(|_| path.to_string());

    apply_swaybg(&resolved, mode, output)?;

    let home = home_dir();
    let current = read_status_in(&home);
    let next = apply_save_to_status(current, &resolved, mode, current_scheme_is_dark());
    write_state_in(&home, &next)
}

/// Reapplies the current wallpaper with a new fit mode.
pub fn set_mode(mode: FitMode) -> Result<(), String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    if active_backend() == WallpaperBackend::Hyprpaper {
        return run_script_locked(&["mode", mode.as_str()]);
    }

    let home = home_dir();
    let mut status = read_status_in(&home);
    status.mode = mode;

    if !status.current.is_empty() {
        if !Path::new(&status.current).is_file() {
            return Err(format!("saved wallpaper no longer exists: {}", status.current));
        }
        apply_swaybg(&status.current, mode, None)?;
    }

    write_state_in(&home, &status)
}

/// Enables or disables per-scheme (light/dark) wallpapers.
pub fn set_per_scheme(on: bool) -> Result<(), String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    if active_backend() == WallpaperBackend::Hyprpaper {
        return run_script_locked(&["scheme", if on { "on" } else { "off" }]);
    }

    let home = home_dir();
    let current = read_status_in(&home);
    let next = apply_per_scheme_to_status(current, on, current_scheme_is_dark());
    write_state_in(&home, &next)
}

/// Applies the stored wallpaper for the active system color scheme.
pub fn sync_scheme() -> Result<(), String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());

    if active_backend() == WallpaperBackend::Hyprpaper {
        return run_script_locked(&["sync"]);
    }

    let home = home_dir();
    let mut status = read_status_in(&home);
    let is_dark = current_scheme_is_dark();
    let Some(target) = resolve_sync_target(&status, is_dark) else {
        return Ok(());
    };
    if !Path::new(&target).is_file() {
        return Err(format!("saved scheme wallpaper no longer exists: {target}"));
    }

    apply_swaybg(&target, status.mode, None)?;
    status.current = target;
    write_state_in(&home, &status)
}

/// Opens the XDG portal folder chooser via lumeos's `scripts/pick-path.py`,
/// matching the QML page's folder picker.
pub fn pick_folder(current: &str) -> Option<String> {
    let script = crate::shell_ipc::script_path("pick-path.py");
    let start = if !current.is_empty() && Path::new(current).is_dir() {
        current.to_string()
    } else {
        home_dir()
    };
    let out = Command::new("python3")
        .arg("-I")
        .arg(&script)
        .args(["--directory", "--title", "Choose wallpaper folder", "--folder", &start])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let chosen = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if chosen.is_empty() { None } else { Some(chosen) }
}

/// Whether `name` is a non-hidden image filename supported by the gallery.
pub fn is_image_file(name: &str) -> bool {
    if name.starts_with('.') {
        return false;
    }
    let Some(ext) = Path::new(name).extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(ext.to_ascii_lowercase().as_str(), "jpg" | "jpeg" | "png" | "webp")
}

/// Lists non-hidden image files in `folder`, sorted by name as the QML's
/// FolderListModel does (case-sensitive: "Zulu" before "alpha").
pub fn list_wallpapers(folder: &str) -> Vec<PathBuf> {
    if folder.is_empty() {
        return Vec::new();
    }
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut files: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.to_string();
            if !is_image_file(&name) {
                return None;
            }
            let path = e.path();
            if !path.is_file() {
                return None;
            }
            Some((name, path))
        })
        .collect();
    files.sort_by(|a, b| a.0.cmp(&b.0));
    files.into_iter().map(|(_, p)| p).collect()
}

/// Percent-encodes a single URI path segment like JS `encodeURIComponent`,
/// matching the freedesktop thumbnail URI calculation in WallpapersPage.qml.
fn encode_uri_segment(seg: &str) -> String {
    let mut out = String::with_capacity(seg.len());
    for b in seg.bytes() {
        let unreserved = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')');
        if unreserved {
            out.push(b as char);
        } else {
            out.push('%');
            const HEX: &[u8; 16] = b"0123456789ABCDEF";
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

/// Standard RFC 1321 MD5 digest as a 32-char lowercase hex string.
fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22,
        5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20, 5, 9, 14, 20,
        4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23,
        6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    const K: [u32; 64] = [
        0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
        0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
        0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
        0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
        0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
        0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
        0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
        0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
    ];

    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_le_bytes());

    let (mut a0, mut b0, mut c0, mut d0) = (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks_exact(64) {
        let mut m = [0u32; 16];
        for (i, w) in chunk.chunks_exact(4).enumerate() {
            m[i] = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
        }
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i {
                0..=15 => ((b & c) | ((!b) & d), i),
                16..=31 => ((d & b) | ((!d) & c), (5 * i + 1) % 16),
                32..=47 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | (!d)), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(K[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }

    let mut digest = [0u8; 16];
    digest[0..4].copy_from_slice(&a0.to_le_bytes());
    digest[4..8].copy_from_slice(&b0.to_le_bytes());
    digest[8..12].copy_from_slice(&c0.to_le_bytes());
    digest[12..16].copy_from_slice(&d0.to_le_bytes());
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(32);
    for b in digest {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Freedesktop `x-large` (512 px) cached thumbnail path for `path`, if any.
pub fn freedesktop_thumb_path(path: &Path, home: &str) -> PathBuf {
    let raw = path.to_string_lossy();
    let encoded: String = raw.split('/').map(encode_uri_segment).collect::<Vec<_>>().join("/");
    let uri = format!("file://{encoded}");
    PathBuf::from(home)
        .join(".cache/thumbnails/x-large")
        .join(format!("{}.png", md5_hex(uri.as_bytes())))
}

/// Decodes `source` itself (no thumbnail cache) and center-crops it into a
/// `width x height` RGBA thumbnail; None when it is not a readable image.
pub fn decode_cropped(source: &Path, width: u32, height: u32) -> Option<Thumbnail> {
    let img = ImageReader::open(source).ok()?.with_guessed_format().ok()?.decode().ok()?;
    let scaled = img.resize_to_fill(width, height, FilterType::Triangle).into_rgba8();
    let (w, h) = scaled.dimensions();
    Some(Thumbnail { width: w, height: h, rgba: scaled.into_raw() })
}

/// Decodes and center-crops `path` into a `width x height` RGBA thumbnail.
/// Prefers the freedesktop `x-large` cached PNG to avoid decoding 4K-7K originals,
/// falling back to `path` once if the cache entry is absent or unreadable.
pub fn decode_thumbnail(path: &Path, width: u32, height: u32) -> Option<Thumbnail> {
    let home = home_dir();
    if !home.is_empty() {
        let cached = freedesktop_thumb_path(path, &home);
        if cached.is_file()
            && let Some(thumb) = decode_cropped(&cached, width, height)
        {
            return Some(thumb);
        }
    }
    decode_cropped(path, width, height)
}

/// Decodes `path` scaled down to fit in `width x height`, keeping its own
/// proportion (for a caller that crops it itself), preferring the
/// freedesktop `x-large` cached PNG as [`decode_thumbnail`] does.
pub fn decode_fitted(path: &Path, width: u32, height: u32) -> Option<Thumbnail> {
    let fit = |source: &Path| {
        let img = ImageReader::open(source).ok()?.with_guessed_format().ok()?.decode().ok()?;
        let scaled = if img.width() > width || img.height() > height { img.resize(width, height, FilterType::Triangle) } else { img };
        let scaled = scaled.into_rgba8();
        let (w, h) = scaled.dimensions();
        Some(Thumbnail { width: w, height: h, rgba: scaled.into_raw() })
    };
    let home = home_dir();
    if !home.is_empty() {
        let cached = freedesktop_thumb_path(path, &home);
        if cached.is_file()
            && let Some(thumb) = fit(&cached)
        {
            return Some(thumb);
        }
    }
    fit(path)
}

/// What of a wallpaper is under the bar.
#[derive(Debug, Clone, PartialEq)]
pub struct TopBand {
    /// How light it is (0 to 1).
    pub luminance: f64,
    /// Its colours, sampled.
    pub seen: Vec<[u8; 3]>,
}

/// Reads the file, and decodes it: not on the interface's thread.
pub fn top_band(path: &Path) -> Option<TopBand> {
    let img = image::open(path).ok()?;
    let rgb = img.to_rgb8();
    let (w, h) = rgb.dimensions();
    if w == 0 || h == 0 {
        return None;
    }
    // Sample the top 4% band (where the 32px topbar sits) focusing on the left 35% and
    // right 35% where topbar text & icons actually live (center is covered by the Island).
    // Uses true WCAG 2.1 linearized relative luminance so saturated blues/oranges (like
    // macOS Sequoia Light) correctly get crisp white ink + dark scrim, flipping to dark
    // ink only on genuinely pale/white top edges.
    let srgb_to_linear = |c: u8| -> f64 {
        let s = c as f64 / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    let band_h = ((h as f32 * 0.04).round() as u32).clamp(1, h);
    let step_x = (w / 48).max(1);
    let step_y = (band_h / 6).max(1);
    let left_end = (w as f32 * 0.35) as u32;
    let right_start = (w as f32 * 0.65) as u32;
    let mut sum = 0.0_f64;
    let mut seen = Vec::new();
    let mut y = 0;
    while y < band_h {
        let mut x = 0;
        while x < w {
            if x <= left_end || x >= right_start {
                let p = rgb.get_pixel(x, y);
                let lum = 0.2126 * srgb_to_linear(p[0])
                    + 0.7152 * srgb_to_linear(p[1])
                    + 0.0722 * srgb_to_linear(p[2]);
                sum += lum;
                seen.push(p.0);
            }
            x += step_x;
        }
        y += step_y;
    }
    Some(TopBand { luminance: sum / seen.len() as f64, seen })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The top band alone, and of it what is not under the island: the middle
    /// and the rest of the picture say nothing.
    #[test]
    fn the_top_band_is_what_is_under_the_bars_text() {
        let file = std::env::temp_dir().join(format!("lume-top-band-{}.png", std::process::id()));
        image::RgbImage::from_fn(200, 100, |x, y| if y < 4 && !(71..130).contains(&x) { image::Rgb([20, 40, 60]) } else { image::Rgb([255; 3]) })
            .save(&file)
            .unwrap();
        let band = top_band(&file).expect("it opens");
        let _ = std::fs::remove_file(&file);
        assert!(!band.seen.is_empty() && band.seen.iter().all(|c| *c == [20, 40, 60]), "{band:?}");
        assert!(band.luminance > 0.01 && band.luminance < 0.05, "{band:?}");
        assert_eq!(top_band(Path::new("/nowhere/at/all.png")), None);
    }

    fn tmpdir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("lume-wallpapers-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn parses_status_lines() {
        let s = parse_status("/home/u/bg.jpg\ncontain\non\n/home/u/light.png\n/home/u/dark.webp\n");
        assert_eq!(s.current, "/home/u/bg.jpg");
        assert_eq!(s.mode, FitMode::Contain);
        assert!(s.per_scheme);
        assert_eq!(s.light, "/home/u/light.png");
        assert_eq!(s.dark, "/home/u/dark.webp");

        let empty = parse_status("");
        assert_eq!(empty, WallpaperStatus::default());

        let bad_mode = parse_status("/a.jpg\nstretch\noff\n\n\n");
        assert_eq!(bad_mode.mode, FitMode::Cover);
        assert!(!bad_mode.per_scheme);
    }

    #[test]
    fn parses_waypaper_folder() {
        let ini = "[Settings]\nlanguage = en\nfolder = ~/Pictures/My Wallpapers\nmonitors = All\n";
        assert_eq!(parse_waypaper_folder(ini, "/home/alice").as_deref(), Some("/home/alice/Pictures/My Wallpapers"));

        let abs = "[Settings]\nfolder = /mnt/data/walls\nfolder = /ignored/second\n";
        assert_eq!(parse_waypaper_folder(abs, "/home/alice").as_deref(), Some("/mnt/data/walls"));

        assert_eq!(parse_waypaper_folder("[Settings]\nmonitors = All\n", "/home/alice"), None);
    }

    #[test]
    fn filters_image_filenames() {
        assert!(is_image_file("a.jpg"));
        assert!(is_image_file("B.JPEG"));
        assert!(is_image_file("wall.png"));
        assert!(is_image_file("scene.WebP"));
        assert!(!is_image_file(".hidden.png"));
        assert!(!is_image_file("readme.txt"));
        assert!(!is_image_file("noext"));
    }

    #[test]
    fn md5_matches_rfc1321() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"a"), "0cc175b9c0f1b6a831c399e269772661");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        assert_eq!(md5_hex(b"message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        assert_eq!(md5_hex(b"abcdefghijklmnopqrstuvwxyz"), "c3fcd3d76192e4007dfb496cca67e13b");
    }

    #[test]
    fn computes_freedesktop_thumb_path() {
        let p = Path::new("/home/user/Pictures/Wallpapers/sample.png");
        let t = freedesktop_thumb_path(p, "/home/user");
        let expected_sample = md5_hex(b"file:///home/user/Pictures/Wallpapers/sample.png");
        assert_eq!(t, PathBuf::from(format!("/home/user/.cache/thumbnails/x-large/{expected_sample}.png")));

        let spaced = Path::new("/home/u/9. Attachments/my bg.jpg");
        let expected_hash = md5_hex(b"file:///home/u/9.%20Attachments/my%20bg.jpg");
        assert_eq!(
            freedesktop_thumb_path(spaced, "/home/u"),
            PathBuf::from(format!("/home/u/.cache/thumbnails/x-large/{expected_hash}.png"))
        );
    }

    #[test]
    fn lists_and_sorts_wallpapers() {
        let dir = tmpdir("list");
        std::fs::write(dir.join("zebra.jpg"), b"").unwrap();
        std::fs::write(dir.join("Alpha.PNG"), b"").unwrap();
        std::fs::write(dir.join("beta.webp"), b"").unwrap();
        std::fs::write(dir.join("Zulu.jpg"), b"").unwrap();
        std::fs::write(dir.join(".secret.jpg"), b"").unwrap();
        std::fs::write(dir.join("notes.md"), b"").unwrap();
        std::fs::create_dir(dir.join("nested.jpg")).unwrap();

        let listed = list_wallpapers(dir.to_str().unwrap());
        let names: Vec<_> = listed.iter().map(|p| p.file_name().unwrap().to_str().unwrap()).collect();
        assert_eq!(names, ["Alpha.PNG", "Zulu.jpg", "beta.webp", "zebra.jpg"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decodes_and_scales_thumbnail() {
        let dir = tmpdir("thumb");
        let path = dir.join("sample.png");
        let img = image::RgbaImage::from_pixel(40, 20, image::Rgba([10, 20, 30, 255]));
        img.save(&path).unwrap();

        let thumb = decode_cropped(&path, 16, 10).expect("thumbnail should decode");
        assert_eq!((thumb.width, thumb.height), (16, 10));
        assert_eq!(thumb.rgba.len(), 16 * 10 * 4);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn selects_swaybg_on_lume_comp_and_hyprpaper_only_on_hyprland() {
        assert_eq!(select_backend(CompositorKind::LumeComp, true), WallpaperBackend::Swaybg);
        assert_eq!(select_backend(CompositorKind::LumeComp, false), WallpaperBackend::Swaybg);
        assert_eq!(select_backend(CompositorKind::Hyprland, true), WallpaperBackend::Hyprpaper);
        assert_eq!(select_backend(CompositorKind::Hyprland, false), WallpaperBackend::Swaybg);
        assert_eq!(select_backend(CompositorKind::Unknown, true), WallpaperBackend::Swaybg);
        assert_eq!(select_backend(CompositorKind::Unknown, false), WallpaperBackend::Swaybg);
    }

    #[test]
    fn builds_swaybg_argv_safely_with_spaces_and_modes() {
        let spaced = "/home/gabriel/Pictures/Wallpapers/Anime Landscape 4k Ultra HD Wallpaper.png";
        assert_eq!(
            build_swaybg_args(spaced, FitMode::Cover, None),
            vec!["-c", "000000", "-m", "fill", "-i", spaced]
        );
        assert_eq!(
            build_swaybg_args(spaced, FitMode::Contain, Some("*")),
            vec!["-c", "000000", "-m", "fit", "-i", spaced]
        );
        assert_eq!(
            build_swaybg_args("/tmp/weird 'quote' $var.png", FitMode::Tile, Some("HDMI-A-1")),
            vec!["-o", "HDMI-A-1", "-c", "000000", "-m", "tile", "-i", "/tmp/weird 'quote' $var.png"]
        );
    }

    #[test]
    fn matches_swaybg_cmdline_for_output_replacement() {
        let all_cmd: Vec<String> = ["swaybg", "-m", "fill", "-i", "/a.png"].into_iter().map(String::from).collect();
        let dp1_cmd: Vec<String> = ["swaybg", "-o", "DP-1", "-m", "fill", "-i", "/a.png"].into_iter().map(String::from).collect();
        let hdmi_cmd: Vec<String> = ["swaybg", "--output=HDMI-A-1", "-m", "fit", "-i", "/b.png"].into_iter().map(String::from).collect();

        // All-output apply replaces every swaybg instance.
        assert!(swaybg_cmdline_matches_output(&all_cmd, None));
        assert!(swaybg_cmdline_matches_output(&dp1_cmd, None));
        assert!(swaybg_cmdline_matches_output(&hdmi_cmd, Some("*")));

        // Per-output apply replaces only instances targeting that output.
        assert!(!swaybg_cmdline_matches_output(&all_cmd, Some("DP-1")));
        assert!(swaybg_cmdline_matches_output(&dp1_cmd, Some("DP-1")));
        assert!(!swaybg_cmdline_matches_output(&dp1_cmd, Some("HDMI-A-1")));
        assert!(swaybg_cmdline_matches_output(&hdmi_cmd, Some("HDMI-A-1")));
    }

    #[test]
    fn parses_and_formats_wallpaper_conf_roundtrip() {
        let status = WallpaperStatus {
            current: "/home/u/Pictures/Wallpapers/my = wall 4k.png".into(),
            mode: FitMode::Contain,
            per_scheme: true,
            light: "/home/u/Pictures/Wallpapers/day light.jpg".into(),
            dark: "/home/u/Pictures/Wallpapers/night dark.png".into(),
        };
        let conf = format_conf(&status);
        let parsed = parse_conf(&conf, "/home/u");
        assert_eq!(parsed, status);

        let tilde_conf = "wallpaper = ~/Pictures/Wallpapers/bg.png\nfit_mode = tile\nper_scheme = off\n";
        let expanded = parse_conf(tilde_conf, "/home/alice");
        assert_eq!(expanded.current, "/home/alice/Pictures/Wallpapers/bg.png");
        assert_eq!(expanded.mode, FitMode::Tile);
        assert!(!expanded.per_scheme);
    }

    #[test]
    fn persists_and_reads_state_across_lumeos_and_hypr_files() {
        let home_dir = tmpdir("persist");
        let home = home_dir.to_str().unwrap();

        let status = WallpaperStatus {
            current: "/home/gabriel/Pictures/Wallpapers/Anime Landscape 4k Ultra HD Wallpaper.png".into(),
            mode: FitMode::Cover,
            per_scheme: true,
            light: "/home/gabriel/Pictures/Wallpapers/SequoiaLight.png".into(),
            dark: "/home/gabriel/Pictures/Wallpapers/Anime Landscape 4k Ultra HD Wallpaper.png".into(),
        };
        // No hyprlock config: nothing is written under ~/.config/hypr.
        write_state_in(home, &status).expect("state files should write");
        assert!(!lock_wallpaper_path_in(home).exists());
        assert!(!home_dir.join(".config/hypr").exists());
        std::fs::create_dir_all(home_dir.join(".config/hypr")).unwrap();
        std::fs::write(home_dir.join(".config/hypr/hyprlock.conf"), "").unwrap();
        write_state_in(home, &status).expect("state files should write");

        // Primary wallpaper.conf, LumeOS plain wallpaper file, and hyprlock include must all be in sync.
        assert_eq!(read_status_in(home), status);
        assert_eq!(
            std::fs::read_to_string(lume_state_path_in(home)).unwrap().trim(),
            status.current
        );
        assert!(
            std::fs::read_to_string(lock_wallpaper_path_in(home))
                .unwrap()
                .contains(&format!("$lockwall = {}", status.current))
        );

        // Removing wallpaper.conf falls back cleanly to ~/.config/lumeos/wallpaper.
        std::fs::remove_file(state_path_in(home)).unwrap();
        let fallback = read_status_in(home);
        assert_eq!(fallback.current, status.current);
        assert_eq!(fallback.mode, FitMode::Cover);

        let _ = std::fs::remove_dir_all(&home_dir);
    }

    #[test]
    fn migrates_the_hyprland_era_wallpaper_conf_once() {
        let home_dir = tmpdir("migrate");
        let home = home_dir.to_str().unwrap();
        std::fs::create_dir_all(home_dir.join(".config/hypr")).unwrap();
        std::fs::write(home_dir.join(".config/hypr/wallpaper.conf"), "wallpaper = /w/old.png\nfit_mode = contain\n").unwrap();
        let st = read_status_in(home);
        assert_eq!((st.current.as_str(), st.mode), ("/w/old.png", FitMode::Contain));
        assert_eq!(
            std::fs::read_to_string(home_dir.join(".config/lumeos/wallpaper.conf")).unwrap(),
            "wallpaper = /w/old.png\nfit_mode = contain\n"
        );
        // The new file rules from then on; the old one is not touched again.
        std::fs::write(home_dir.join(".config/lumeos/wallpaper.conf"), "wallpaper = /w/new.png\n").unwrap();
        assert_eq!(read_status_in(home).current, "/w/new.png");
        assert!(!migrate_legacy_state_in(home));
        assert!(std::fs::read_to_string(home_dir.join(".config/hypr/wallpaper.conf")).unwrap().contains("old.png"));
        let _ = std::fs::remove_dir_all(&home_dir);
    }

    #[test]
    fn handles_per_scheme_transitions_and_sync_resolution() {
        let initial = WallpaperStatus {
            current: "/walls/a.png".into(),
            mode: FitMode::Cover,
            per_scheme: false,
            light: "/walls/old-light.png".into(),
            dark: String::new(),
        };

        // Turning on per-scheme in dark mode records current wallpaper as dark, keeping light intact.
        let enabled = apply_per_scheme_to_status(initial, true, true);
        assert!(enabled.per_scheme);
        assert_eq!(enabled.dark, "/walls/a.png");
        assert_eq!(enabled.light, "/walls/old-light.png");

        // Saving a new wallpaper in light mode updates current + light, keeping dark intact.
        let saved = apply_save_to_status(enabled, "/walls/sun.jpg", FitMode::Tile, false);
        assert_eq!(saved.current, "/walls/sun.jpg");
        assert_eq!(saved.mode, FitMode::Tile);
        assert_eq!(saved.light, "/walls/sun.jpg");
        assert_eq!(saved.dark, "/walls/a.png");

        // Syncing when switching to dark resolves dark wallpaper; in light mode it's a no-op.
        assert_eq!(resolve_sync_target(&saved, true).as_deref(), Some("/walls/a.png"));
        assert_eq!(resolve_sync_target(&saved, false), None);
    }

    #[test]
    fn resolves_default_wallpaper_folder_fallback() {
        let home_dir = tmpdir("folder-fallback");
        let home = home_dir.to_str().unwrap();
        let pics = home_dir.join("Pictures/Wallpapers");
        std::fs::create_dir_all(&pics).unwrap();
        let custom = home_dir.join("CustomWalls");
        std::fs::create_dir_all(&custom).unwrap();
        let custom_img = custom.join("bg.png");
        std::fs::write(&custom_img, b"").unwrap();

        assert_eq!(
            default_wallpaper_folder(custom_img.to_str().unwrap(), home).as_deref(),
            Some(custom.to_str().unwrap())
        );
        assert_eq!(
            default_wallpaper_folder("", home).as_deref(),
            Some(pics.to_str().unwrap())
        );

        let _ = std::fs::remove_dir_all(&home_dir);
    }
}
