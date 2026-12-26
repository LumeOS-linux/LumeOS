// SPDX-License-Identifier: GPL-3.0-only
//! lume-files: the lume file manager.
//!
//! The backend is COSMIC Files', used as a library (fork
//! third_party/cosmic-files, branch lume-lib): scanning folders (local and
//! gvfs), recents and trash, mime types and icons, the default apps, mounts.
//! Everything on screen is ours, in the lume look: a header bar with
//! back/forward and the breadcrumb, a sidebar (places, GTK bookmarks,
//! devices), the folder as a list or a grid, tabs.
//!
//! Keys: arrows or IJKL move (i up, k down, j left, l right; in the list
//! j/l collapse / expand folders), Shift extends, Enter opens, Backspace or
//! Alt+Up goes up, Alt+Left/Right back/forward, Ctrl+L types a path, Ctrl+H
//! hidden files, Ctrl+1/2 list/grid, Ctrl+−/=/0 zoom, Ctrl+T/W tabs.
//!
//!   lume-files [--layout nautilus|finder] [--new-window] [PATH...]

mod aim;
mod anim;
mod chooser;
mod chrome;
mod columns_dialog;
mod dates;
mod dbus;
mod dnd;
mod drop_spot;
mod float;
mod fold_table;
mod groups;
mod gsettings;
mod gtk_icons;
mod icons;
#[cfg(test)]
mod identity_tests;
mod late;
mod layout;
mod look;
mod marquee;
mod motion;
mod menu;
mod menu_ui;
mod open;
mod ops;
mod other;
mod pathbar;
mod persist;
mod phone;
mod places;
mod portal;
mod properties;
mod quicklook;
mod rows;
mod search;
mod starred;
mod tab;
#[cfg(test)]
mod tab_scroll_tests;
mod target;
#[cfg(test)]
mod test_home;
mod thumbs;
mod units;
mod view;
mod viewprefs;
mod watch;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use cosmic::app::{Core, Settings, Task};
use cosmic::iced::keyboard::{Event as KeyEvent, Key, Modifiers, key::Named};
use cosmic::iced::runtime::clipboard;
use cosmic::iced::mouse::PinchPhase;
use cosmic::iced::{self, Alignment, Color, Event, Length, Limits, Point, Size, Subscription, event, window};
use cosmic::widget;
use cosmic::{Application, ApplicationExt, Element, executor};
use cosmic_files::clipboard::{ClipboardCopy, ClipboardKind, ClipboardPaste};
use cosmic_files::config::IconSizes;
use cosmic_files::item::FsKind;
use cosmic_files::location::Location;
use cosmic_files::mounter::{MOUNTERS, MounterItem, MounterItems, MounterKey, MounterMessage};
use cosmic_files::operation::Operation;
use lume_ui::told;

use crate::layout::{Layout, View};
use crate::tab::{FolderScan, FolderScanReq, Scan, ScanTarget, Tab, ToggleExpandOutcome};
use crate::viewprefs::{Column, SortBy, ViewPrefs};

/// Two clicks on the same item this close make a double click.
const DOUBLE_CLICK: Duration = Duration::from_millis(400);

/// Opt-in view rebuild counter (`LUME_FILES_PROFILE=/path`): appends one
/// `<unix_ms> view` line per `App::view()` call; zero cost when unset.
fn profile_mark_view() {
    use std::io::Write as _;
    use std::sync::{Mutex, OnceLock};

    static LOG: OnceLock<Option<Mutex<std::fs::File>>> = OnceLock::new();
    let Some(file) = LOG.get_or_init(|| {
        let path = std::env::var("LUME_FILES_PROFILE").ok().filter(|p| !p.is_empty())?;
        std::fs::OpenOptions::new().create(true).append(true).open(path).ok().map(Mutex::new)
    }) else {
        return;
    };
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    if let Ok(mut f) = file.lock() {
        let _ = writeln!(f, "{ms:.3} view");
    }
}

/// How `lume-files` was launched on the command line.
enum CliMode {
    Normal {
        layout: Option<Layout>,
        new_window: bool,
        paths: Vec<target::Target>,
    },
    Portal,
    Chooser {
        layout: Option<Layout>,
        in_path: Option<PathBuf>,
        out_path: Option<PathBuf>,
    },
}

/// Parsed normal-mode CLI flags and targets.
struct ParsedArgs {
    layout: Option<Layout>,
    new_window: bool,
    paths: Vec<target::Target>,
}

fn main() -> cosmic::iced::Result {
    match parse_cli() {
        CliMode::Portal => {
            if let Err(err) = portal::run() {
                eprintln!("lume-files --portal: {err}");
                std::process::exit(1);
            }
            Ok(())
        }
        CliMode::Chooser { layout, in_path, out_path } => {
            let req = match chooser::load_request(in_path.as_deref()) {
                Ok(r) => r,
                Err(err) => {
                    eprintln!("lume-files --chooser: {err}");
                    std::process::exit(2);
                }
            };
            let nautilus = gsettings::spawn_read();
            cosmic_files::localize::localize();
            let settings = Settings::default()
                .size_limits(Limits::NONE.min_width(600.0).min_height(400.0))
                .size(cosmic::iced::Size::new(980.0, 640.0));
            let settings = lume_ui::settings(settings);
            let nautilus = nautilus.recv_bounded();
            let layout_from_settings = layout.is_none();
            let layout = layout.unwrap_or_default();
            cosmic::app::run::<ChooserApp>(
                settings,
                Flags {
                    layout,
                    layout_from_settings,
                    paths: Vec::new(),
                    settings: nautilus,
                    chooser: Some((req, out_path)),
                },
            )
        }
        CliMode::Normal { layout, new_window, paths } => {
            // Decide multi-window queueing vs single-instance forwarding in
            // parallel with reading Nautilus's settings in-process via GIO.
            let single = dbus::spawn_start_or_forward(&paths, new_window);
            let nautilus = gsettings::spawn_read();
            if single.forwarded() {
                return Ok(());
            }
            cosmic_files::localize::localize();
            lume_ui::sidebar::init(<App as Application>::APP_ID);
            let settings = lume_ui::settings(
                Settings::default()
                    // Opaque all over, but for a glass sidebar (`view`).
                    .transparent(false)
                    .size_limits(Limits::NONE.min_width(520.0).min_height(320.0))
                    .exit_on_close(false),
            );
            let nautilus = nautilus.recv_bounded();
            let (w, h) = nautilus.initial_size;
            let settings = settings.size(cosmic::iced::Size::new(w.max(520.0), h.max(520.0)));
            let layout_from_settings = layout.is_none();
            let layout = layout.unwrap_or_default();
            cosmic::app::run::<App>(
                settings,
                Flags { layout, layout_from_settings, paths, settings: nautilus, chooser: None },
            )
        }
    }
}

fn parse_cli() -> CliMode {
    let env_layout = std::env::var("LUME_FILES_LAYOUT").ok().and_then(|n| Layout::from_name(&n));
    let mut args = std::env::args().skip(1).peekable();
    let mut portal = false;
    let mut chooser = false;
    let mut in_path: Option<PathBuf> = None;
    let mut out_path: Option<PathBuf> = None;
    let mut rest = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--portal" => portal = true,
            "--chooser" => chooser = true,
            "--chooser-in" => in_path = args.next().map(PathBuf::from),
            "--chooser-out" => out_path = args.next().map(PathBuf::from),
            _ => rest.push(arg),
        }
    }
    if portal {
        return CliMode::Portal;
    }
    let parsed = parse_args_from(env_layout, rest.into_iter());
    if chooser {
        return CliMode::Chooser { layout: parsed.layout, in_path, out_path };
    }
    CliMode::Normal { layout: parsed.layout, new_window: parsed.new_window, paths: parsed.paths }
}

/// The command line: `--layout NAME`, `--new-window`, then paths and URIs
/// (the desktop entry's `%U`, any number of them; `target::Target` says which).
fn parse_args_from(mut layout: Option<Layout>, mut args: impl Iterator<Item = String>) -> ParsedArgs {
    let mut new_window = false;
    let mut targets = Vec::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--layout" => layout = args.next().and_then(|n| Layout::from_name(&n)).or(layout),
            "--new-window" => new_window = true,
            other => {
                if let Some(val) = other.strip_prefix("--new-window=") {
                    new_window = true;
                    if !val.is_empty() {
                        match target::Target::parse(val) {
                            Some(t) => targets.push(t),
                            None => log::warn!("ignored argument {other:?}"),
                        }
                    }
                } else {
                    match target::Target::parse(other) {
                        Some(t) => targets.push(t),
                        None => log::warn!("ignored argument {other:?}"),
                    }
                }
            }
        }
    }
    ParsedArgs { layout, new_window, paths: targets }
}


/// Draws icons from GNOME's icon theme, as Nautilus does (its folder, file
/// and symbolic icons alike); libcosmic falls back to its own theme for a
/// name the theme lacks. Did the theme change?
fn follow_icon_theme(s: &gsettings::Settings) -> bool {
    let Some(theme) = s.icon_theme.clone() else { return false };
    if cosmic::icon_theme::default() == theme {
        return false;
    }
    cosmic::icon_theme::set_default(theme);
    true
}

/// A message shortly after libcosmic's own window actions (a state change,
/// the maximized query a resize starts): `update` then drops the 1 px frame
/// they bring back.
fn unframe_later() -> Task<Message> {
    cosmic::task::future(async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        Message::None
    })
}

/// Removes a tab and releases its per-tab thumbnail request tracking.
pub(crate) fn remove_tab(tabs: &mut Vec<Tab>, index: usize) {
    let tab = tabs.remove(index);
    thumbs::forget(&tab);
}

/// Reads a folder's subfolders for the path field, off the UI thread.
fn list_task((listing_gen, dir): pathbar::ListRequest) -> Task<Message> {
    cosmic::task::future(async move {
        let (listing_gen, dir, names) = pathbar::list(listing_gen, dir).await;
        Message::PathListed(listing_gen, dir, names)
    })
}

/// Locates `lume-term` in `PATH`, falling back to `~/.local/bin/lume-term`.
fn find_terminal_bin() -> Option<PathBuf> {
    #[cfg(unix)]
    let is_exec = |p: &Path| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).is_ok_and(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
    };
    #[cfg(not(unix))]
    let is_exec = |p: &Path| p.is_file();

    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("lume-term");
            if is_exec(&candidate) {
                return Some(candidate);
            }
        }
    }
    let fallback = cosmic_files::home_dir().join(".local/bin/lume-term");
    if is_exec(&fallback) {
        return Some(fallback);
    }
    None
}

/// Launches `lume-term -w <dir>` detached in a new session (`setsid -f`).
/// Ctrl+Shift's drop: a link in `to` to each of `paths`, named as it is (or
/// "… alias" when the name is taken). All are tried; returns what failed.
fn make_links(paths: &[PathBuf], to: &Path) -> Vec<String> {
    let mut failed = Vec::new();
    for from in paths {
        let Some(name) = from.file_name() else { continue };
        // Never a link to nothing.
        if from.symlink_metadata().is_err() {
            failed.push(format!("{} is gone", from.display()));
            continue;
        }
        let mut link = to.join(name);
        if link.symlink_metadata().is_ok() {
            match ops::alias_path(&link, |p| p.symlink_metadata().is_ok()) {
                Some(alias) => link = alias,
                None => continue,
            }
        }
        if let Err(err) = std::os::unix::fs::symlink(from, &link) {
            failed.push(format!("{}: {err}", from.display()));
        }
    }
    failed
}

fn unique_new_folder_path(parent: &Path) -> PathBuf {
    let first = parent.join("Untitled Folder");
    if first.symlink_metadata().is_err() {
        return first;
    }
    for n in 2u32..10_000 {
        let candidate = parent.join(format!("Untitled Folder {n}"));
        if candidate.symlink_metadata().is_err() {
            return candidate;
        }
    }
    first
}

fn open_in_terminal(dir: &Path) -> Result<(), String> {
    let bin = find_terminal_bin()
        .ok_or_else(|| "lume-term not found in PATH or ~/.local/bin".to_string())?;
    // In a scope of its own, not in Files'.
    if lume_wm::lume_comp::start(std::process::Command::new(&bin).arg("-w").arg(dir)) {
        return Ok(());
    }
    std::process::Command::new("setsid")
        .arg("-f")
        .arg(&bin)
        .arg("-w")
        .arg(dir)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .map_err(|err| format!("Failed to open terminal: {err}"))?;
    Ok(())
}

/// Converts a tab's current location into a CLI target for `--new-window`.
fn tab_target(tab: &Tab) -> Option<target::Target> {
    if tab.is_starred() {
        return Some(target::Target::Starred);
    }
    if tab.is_other_locations() {
        return Some(target::Target::Network);
    }
    location_target(&tab.location)
}

fn location_target(location: &Location) -> Option<target::Target> {
    match location {
        Location::Path(path) => Some(target::Target::Path(path.clone())),
        Location::Trash => Some(target::Target::Trash),
        Location::Recents => Some(target::Target::Recent),
        Location::Network(uri, ..) => target::Target::parse(uri).or(Some(target::Target::Network)),
        _ => None,
    }
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

#[cfg(unix)]
fn strip_deleted_suffix(path: &Path) -> Option<PathBuf> {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str()
        .as_bytes()
        .strip_suffix(b" (deleted)")
        .map(|bytes| PathBuf::from(OsStr::from_bytes(bytes)))
}

#[cfg(not(unix))]
fn strip_deleted_suffix(_path: &Path) -> Option<PathBuf> {
    None
}

/// Resolves an executable path for launching a new `lume-files` window,
/// recovering cleanly when the running binary was replaced on disk (Linux
/// appends ` (deleted)` to `/proc/self/exe`) by checking the stripped path,
/// `PATH`, and standard install locations.
fn resolve_new_window_exe(
    current_exe: Option<&Path>,
    path_env: Option<&std::ffi::OsStr>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(exe) = current_exe {
        if let Some(stripped) = strip_deleted_suffix(exe) {
            candidates.push(stripped);
        } else {
            candidates.push(exe.to_path_buf());
        }
    }
    if let Some(paths) = path_env {
        for dir in std::env::split_paths(paths) {
            candidates.push(dir.join("lume-files"));
        }
    }
    if let Some(home) = home {
        candidates.push(home.join(".local/bin/lume-files"));
    }
    candidates.push(PathBuf::from("/usr/local/bin/lume-files"));
    candidates.push(PathBuf::from("/usr/bin/lume-files"));

    candidates.into_iter().find(|p| is_executable_file(p))
}

/// Launches a detached `lume-files --new-window [targets...]` process in its
/// own session so closing either window never affects the other and leaves no
/// zombie child behind.
fn spawn_new_window(targets: &[target::Target], layout: Option<Layout>) -> Result<(), String> {
    spawn_new_window_with_token(targets, layout, None)
}

#[cfg(test)]
static TEST_SPAWNED_WINDOWS: std::sync::Mutex<Option<Vec<(Vec<target::Target>, Option<String>)>>> =
    std::sync::Mutex::new(None);

fn spawn_new_window_with_token(
    targets: &[target::Target],
    layout: Option<Layout>,
    activation_token: Option<&str>,
) -> Result<(), String> {
    #[cfg(test)]
    if let Some(log) = TEST_SPAWNED_WINDOWS.lock().unwrap().as_mut() {
        log.push((targets.to_vec(), activation_token.map(str::to_string)));
        return Ok(());
    }
    let current = std::env::current_exe().ok();
    let path_env = std::env::var_os("PATH");
    let home = dirs::home_dir();
    let exe = resolve_new_window_exe(current.as_deref(), path_env.as_deref(), home.as_deref())
        .ok_or_else(|| "Could not locate lume-files executable".to_string())?;

    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("--new-window");
    if let Some(l) = layout {
        cmd.arg("--layout").arg(l.name());
    }
    for target in targets {
        cmd.arg(target.to_arg());
    }
    if let Some(tok) = activation_token.filter(|s| !s.is_empty()) {
        cmd.env("XDG_ACTIVATION_TOKEN", tok);
    }
    cosmic_files::spawn_detached::spawn_detached(&mut cmd)
        .map_err(|err| format!("Failed to open new window: {err}"))
}

/// What a zoom keeps in place.
#[derive(Clone, Copy, Debug)]
struct ZoomHold {
    hold: view::Hold,
    /// The item at its position, and the listing it is of.
    item: usize,
    scope: (u64, u64),
    view: View,
    pointer: Option<Point>,
    cursor: Option<usize>,
    /// The offset it was last held with.
    y: f32,
    /// The zoom goes on.
    live: bool,
}

/// Settings read while a write of ours was on its way are read again.
const SETTINGS_RETRY: Duration = Duration::from_millis(150);

/// The zoom step (1, -1 or none) the wheel's turn makes: one per notch, or
/// per 40 px of a touchpad, high-resolution wheels adding theirs up; one at a
/// time, however far it turned.
fn wheel_step(acc: &mut f32, delta: iced::mouse::ScrollDelta) -> i8 {
    const NOTCH_PX: f32 = 40.0;
    let turned = match delta {
        iced::mouse::ScrollDelta::Lines { y, .. } => y,
        iced::mouse::ScrollDelta::Pixels { y, .. } => y / NOTCH_PX,
    };
    if !turned.is_finite() || turned == 0.0 {
        return 0;
    }
    // Turned back: what it had gathered the other way is gone.
    if *acc * turned < 0.0 {
        *acc = 0.0;
    }
    *acc += turned;
    if acc.abs() < 0.999 {
        return 0;
    }
    let step = if *acc > 0.0 { 1 } else { -1 };
    *acc = 0.0;
    step
}

/// A pinch on the touchpad: one zoom step per 20 % the fingers spread or
/// close, about what a step grows the icons, so these follow the fingers.
#[derive(Default)]
struct Pinch {
    /// The fingers' spread since they came down (1 there). None between
    /// gestures, and for the rest of one that made no sense.
    scale: Option<f32>,
    /// The change (its logarithm) not yet a step.
    acc: f32,
}

impl Pinch {
    /// The steps an event makes. `delta` is what the scale changed by: 1 to 2
    /// and 1 to 0.5 go as far, though by 1 and by 0.5.
    fn step(&mut self, phase: PinchPhase, delta: f32) -> i8 {
        if phase != PinchPhase::Moved {
            *self = Self { scale: (phase == PinchPhase::Started).then_some(1.0), acc: 0.0 };
            return 0;
        }
        let Some(was) = self.scale else { return 0 };
        self.scale = Some(was + delta).filter(|now| now.is_finite() && *now > 0.0);
        let Some(now) = self.scale else { return 0 };
        let turned = (now / was).ln();
        if self.acc * turned < 0.0 {
            self.acc = 0.0;
        }
        let step = 1.2f32.ln();
        let steps = ((self.acc + turned) / step).trunc();
        self.acc += turned - steps * step;
        steps as i8
    }
}

/// Physical-pixel icon sizes for backend scans at the current window `scale`.
fn icon_sizes(layout: &Layout, scale: f32) -> IconSizes {
    let scale = scale.max(1.0);
    let max_pct = u32::from(cosmic_files::config::ICON_SCALE_MAX) * 100;
    let percent = |px: u16, base: u16| {
        let phys = (f32::from(px) * scale).ceil().clamp(1.0, f32::from(u16::MAX)) as u32;
        let pct = (phys * 100).div_ceil(u32::from(base)).clamp(1, max_pct) as u16;
        std::num::NonZeroU16::new(pct).unwrap_or(std::num::NonZeroU16::MIN)
    };
    IconSizes {
        list: percent(layout.list_icon, cosmic_files::config::ICON_SIZE_LIST),
        grid: percent(layout.grid_icon, cosmic_files::config::ICON_SIZE_GRID),
    }
}

pub struct Flags {
    layout: Layout,
    /// No `--layout`: Nautilus's settings pick the default view.
    layout_from_settings: bool,
    paths: Vec<target::Target>,
    /// Nautilus's settings at startup.
    settings: gsettings::Settings,
    /// File chooser mode (`--chooser`): request and optional response file path.
    chooser: Option<(chooser::ChooserRequest, Option<PathBuf>)>,
}

/// What a drag is over, outside the folder pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DropHover {
    /// A sidebar row (its index among the rows).
    Sidebar(usize),
    Tab(usize),
}

/// How long a drag rests on a tab before the tab opens.
const SPRING_DELAY: Duration = Duration::from_millis(700);

#[derive(Clone, Debug)]
pub enum Message {
    Go(Location),
    GoStarred,
    GoOtherLocations,
    OtherRefreshed(u64, other::Snapshot),
    MountUsage(HashMap<PathBuf, other::FsUsage>),
    BookmarksChanged,
    ContextBookmark(PathBuf, String, Option<Point>),
    BookmarkOpenNewTab(PathBuf),
    BookmarkOpenNewWindow(PathBuf),
    BookmarkRenameStart(PathBuf, String),
    BookmarkRenameInput(String),
    BookmarkRenameSubmit,
    BookmarkRemove(PathBuf),
    BookmarkSaved {
        action: &'static str,
        result: Result<Vec<(PathBuf, String)>, String>,
    },
    ConnectServerInput(String),
    ConnectServerSubmit,
    /// A network place asks who connects; the answer goes back on the sender.
    NetworkAuthRequired(MounterKey, String, cosmic_files::mounter::MounterAuth, tokio::sync::mpsc::Sender<cosmic_files::mounter::MounterAuth>),
    NetworkResult(MounterKey, String, Result<bool, String>),
    Back,
    Forward,
    Up,
    Reload,
    Scanned(Scan),
    ToggleExpand(PathBuf),
    FolderScanned(FolderScan),
    /// The items pressed are told by their `tab::key`: the listing may change
    /// before the press is heard.
    Click(PathBuf),
    Key(Modifiers, Key),
    Modifiers(Modifiers),
    Scrolled(u64, f32, f32),
    WindowOpened(window::Id),
    WindowSize(window::Id, f32, f32),
    WindowScale(window::Id, f32),
    WindowFocus(window::Id, bool),
    CloseRequested(window::Id),
    WindowClosed(window::Id),
    PopupClosed(window::Id),
    Quit,
    ClosePromptDismiss,
    CloseWaitForFinish,
    CloseCancelAndExit,
    CloseStallCheck(u64),
    CloseForceExit,
    SetView(View),
    ViewMenuToggle,
    SortBy(SortBy, bool),
    /// The Finder's Use Groups: on (the last Group By) or off.
    UseGroups(bool),
    /// The Finder's Group By.
    GroupBy(groups::GroupBy),
    SortColumn(SortBy),
    /// Nautilus's settings changed (dconf): read them again.
    SettingsChanged,
    SettingsRead(gsettings::Settings),
    /// A folder's sort and columns from its metadata: tab, scan, meta.
    FolderMeta(u64, u64, gsettings::FolderMeta),
    ColumnsDialog(bool),
    ColumnsDialogEvent(columns_dialog::Event),
    ColumnResizeStart(Column),
    ColumnResizeMove(f32),
    /// The left button came up, or a finger, wherever it was.
    PointerUp,
    ZoomIn,
    ZoomOut,
    ZoomReset,
    /// Ctrl and the wheel: with the pointer's place in the pane and the live
    /// scroll offset, if there are items.
    ZoomWheel(iced::mouse::ScrollDelta, Option<(Point, f32)>),
    /// Two fingers on the touchpad: the part of the gesture, the change of
    /// scale, and the same place.
    ZoomPinch(PinchPhase, f32, Point, f32),
    Thumbnail(thumbs::Ready),
    SearchOpen,
    SearchToggle,
    SearchClose,
    SearchInput(String),
    SearchDebounced(u64, u64),
    SearchSubmit,
    SearchEvent(search::Event),
    TabNew,
    NewWindow,
    TabClose(usize),
    TabActivate(usize),
    EditLocation(bool),
    /// `/` or `~` typed over the folder: a path field starting with it.
    PathTyped(String),
    PathInput(String),
    PathComplete,
    PathPick(usize),
    /// The suggestion under the pointer, if any: lit, and Enter does not go there.
    PathPoint(Option<usize>),
    PathSubmit,
    PathListed(u64, PathBuf, Vec<String>),
    Mount(MounterKey, MounterItem),
    Unmount(MounterKey, MounterItem),
    MounterItems(MounterKey, MounterItems),
    MountResult(MounterKey, MounterItem, Result<bool, String>),
    TrashChanged,
    Dbus(dbus::Event),
    SendToPhone,
    StarToggle(Vec<PathBuf>),
    StarToggleSelected,
    Starred(starred::Event),
    Open,
    OpenInNewTab,
    OpenInNewWindow,
    ToggleHidden,
    Copy,
    Cut,
    CopyPath,
    Paste,
    /// The clipboard's items into a folder; moved when true (Move Item Here).
    PasteContents(PathBuf, ClipboardPaste, bool),
    /// The Finder's Move Item Here (Ctrl+Alt+V): the clipboard's items moved.
    PasteMove,
    /// The Finder's Quick Look of the item at the cursor: open or closed.
    QuickLook,
    /// Quick Look of this folder (the ⋯ menu's).
    QuickLookPath(PathBuf),
    /// A Quick Look preview made.
    QuickLookReady(PathBuf, quicklook::Preview),
    /// A frame asked for while Quick Look's image is being allocated.
    QuickLookFrame,
    /// Its image on the GPU: drawn from the next frame on.
    QuickLookAllocated(PathBuf, Option<cosmic::iced::runtime::image::Allocation>),
    /// Quick Look's "Open with …".
    QuickLookOpen,
    /// The Finder's Share › Mail: the selected files attached to a new
    /// message in the default mail app.
    ShareMail,
    /// The Finder's Make Alias: a link to each selected item beside it.
    MakeAlias,
    /// The desktop picture set to this image (lume-settings' Wallpapers way).
    SetDesktopPicture(PathBuf),
    /// Setting it failed.
    DesktopPictureFailed(String),
    Delete,
    PermanentlyDelete,
    Restore,
    DeleteTrash,
    EmptyTrashPrompt,
    NewFolderOpen,
    NewFromTemplate(PathBuf),
    ToggleBookmark,
    OpenInTerminal(PathBuf),
    CopyLocation,
    Properties,
    PropertiesFolder,
    PropertiesSelected,
    PropertiesEvent(properties::Event),
    RenameStart,
    RenameInput(String),
    RenameSubmit,
    ContextItem(PathBuf, Option<Point>),
    ContextEmpty(Option<Point>),
    FolderMenuToggle,
    FolderMenuReady(u64, Vec<menu::Template>),
    /// The template list, read again for a menu already open.
    TemplatesLoaded(Vec<menu::Template>),
    /// The pointer over a menu's card or its submenu's.
    MenuHover(menu::Pane, menu_ui::Hover),
    /// Clicking a submenu row toggles that submenu open or closed.
    MenuSubToggle(menu_ui::Sub),
    /// A double-click on the toolbar's empty part.
    ToggleMaximize,
    /// The window's traffic lights (lume_ui::lights): pressed, hovered,
    /// the window's focus.
    Lights(lume_ui::lights::Event),
    WindowMenu,
    /// Open the selection with the app of this desktop id.
    OpenWith(String),
    /// The Finder's Duplicate and Compress, on the selection.
    Duplicate,
    Compress,
    /// A menu choice made in place: the menu stays open.
    MenuStay(Box<Message>),
    BookmarkMenuHover(menu_ui::Hover),
    MenuAction(Box<Message>),
    MenuClose,
    EmptyClick,
    MarqueeStart(iced::Rectangle),
    MarqueeMove(iced::Rectangle),
    MarqueeAutoScroll(f32, iced::Rectangle),
    MarqueeEnd,
    MarqueeCancel,
    /// A drag of items started at this position (it selects it, if it was not).
    FileDragStart(PathBuf),
    /// Our drag ended, dropped or not.
    FileDragEnd,
    /// Files dropped somewhere in the window, with the compositor's action.
    FileDrop(dnd::DropTo, dnd::Dropped, cosmic::iced::clipboard::dnd::DndAction),
    /// A drag came over a sidebar row or a tab, or left it.
    DropHover(Option<DropHover>),
    /// A drag rested on a tab: it opens (the Finder's spring-loaded tabs),
    /// if the drag has stayed on it since (the hover's generation).
    DropSpring(u64, usize),
    /// What a drop does, decided off the UI's thread (it reads the disk).
    DropPlanned(Option<dnd::Plan>),
    /// Links made by a Ctrl+Shift drop into this folder, with what failed.
    DropLinked(PathBuf, Vec<String>),
    Op(ops::Event),
    Watch(watch::Event),
    Drag,
    /// A window frame while something animates (see `anim`).
    Frame,
    None,
    /// The window's state changed (or its size): libcosmic has just set
    /// its framed look back; take it away again once that has landed.
    Reframe,
    /// What the compositor says a window is: full screen, maximized.
    WindowMode(window::Id, lume_ui::window_state::Mode),
    /// Shell theme or UI font scale changed (`lume_ui::theme::subscription`).
    ThemeChanged,
    /// File chooser sheet actions (`--chooser`).
    Chooser(chooser::Event),
}

/// State of a deferred window close requested while file operations are active.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum CloseMode {
    #[default]
    None,
    /// User chose "Close When Finished": exit automatically once all active
    /// operations succeed (cleared if an operation fails with a real error so
    /// the error banner remains visible).
    WaitForFinish,
    /// User chose "Cancel & Close": cancel all active operations and wait until
    /// they finish rolling back or cleaning up before exiting (no auto-timeout).
    CancellingToClose,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CloseAction {
    KeepOpen,
    CloseNow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DbusClosePolicy {
    /// Open the requested targets in this window and cancel any WaitForFinish close.
    OpenHereAndCancelClose,
    /// Window is cancelling to exit: forward the request to a fresh `--new-window`.
    SpawnNewWindow,
}

fn dbus_policy_for_close_mode(mode: CloseMode) -> DbusClosePolicy {
    match mode {
        CloseMode::None | CloseMode::WaitForFinish => DbusClosePolicy::OpenHereAndCancelClose,
        CloseMode::CancellingToClose => DbusClosePolicy::SpawnNewWindow,
    }
}

fn dbus_event_targets(event: dbus::Event) -> (Vec<target::Target>, Option<String>) {
    match event {
        dbus::Event::Open { targets, activation_token } => (targets, Some(activation_token)),
        dbus::Event::ShowFolders { paths, startup_id }
        | dbus::Event::ShowItems { paths, startup_id }
        | dbus::Event::ShowItemProperties { paths, startup_id } => (
            paths.into_iter().map(target::Target::Path).collect(),
            Some(startup_id),
        ),
    }
}

/// Evaluates whether finishing an operation should now close the window.
/// In BOTH `WaitForFinish` and `CancellingToClose`, a real operation error
/// (including incomplete rollback or cleanup failure) aborts the deferred close
/// so the window stays open and the user sees the persistent error banner.
fn on_op_finished_close_action(
    mode: &mut CloseMode,
    has_remaining_ops: bool,
    errored: bool,
) -> CloseAction {
    match *mode {
        CloseMode::None => CloseAction::KeepOpen,
        CloseMode::WaitForFinish | CloseMode::CancellingToClose => {
            if errored {
                *mode = CloseMode::None;
                CloseAction::KeepOpen
            } else if !has_remaining_ops {
                *mode = CloseMode::None;
                CloseAction::CloseNow
            } else {
                CloseAction::KeepOpen
            }
        }
    }
}

/// Duration with zero progress/activity before offering an explicit "Close
/// Anyway" button during normal transfer. Never auto-exits.
const CLOSE_STALL_THRESHOLD: Duration = Duration::from_secs(6);
/// Longer zero-activity ceiling while an operation is flushing/syncing to slow
/// removable media, rolling back, or finishing source cleanup. Never auto-exits.
const CLOSE_STALL_SLOW_THRESHOLD: Duration = Duration::from_secs(60);
/// Maximum wait on close to let queued `gsettings`/`gio` writes finish (0 ns
/// fast path when no writes are pending).
const CLOSE_SETTINGS_FLUSH_TIMEOUT: Duration = Duration::from_millis(300);

type ProgressSignature = Vec<(u64, u32, u64, u8)>;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct CloseStallTracker {
    /// Generation counter so stale timer callbacks are ignored.
    generation: u64,
    /// Last instant at which any blocking operation made progress/activity (or waiting began).
    last_activity: Option<Instant>,
    /// Snapshot of `(op_id, progress_bits, activity, phase)` at `last_activity`.
    last_signature: ProgressSignature,
    /// Whether a single stall-check timer for `generation` is currently scheduled.
    timer_armed: bool,
    /// True once the active stall threshold elapsed with zero activity; cleared if activity resumes.
    stalled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StallCheck {
    Ignore,
    Rearm { generation: u64, delay: Duration },
    Stalled,
}

impl CloseStallTracker {
    fn reset(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.last_activity = None;
        self.last_signature.clear();
        self.timer_armed = false;
        self.stalled = false;
    }

    fn start(&mut self, now: Instant, signature: ProgressSignature) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.last_activity = Some(now);
        self.last_signature = signature;
        self.timer_armed = true;
        self.stalled = false;
        self.generation
    }

    fn note_activity(&mut self, now: Instant, signature: ProgressSignature) -> Option<u64> {
        self.last_activity = Some(now);
        self.last_signature = signature;
        let was_stalled = self.stalled;
        self.stalled = false;
        if was_stalled || !self.timer_armed {
            self.generation = self.generation.wrapping_add(1);
            self.timer_armed = true;
            Some(self.generation)
        } else {
            None
        }
    }

    fn on_timer(
        &mut self,
        generation: u64,
        now: Instant,
        signature: ProgressSignature,
        waiting_on_user: bool,
        threshold: Duration,
    ) -> StallCheck {
        if generation != self.generation || !self.timer_armed {
            return StallCheck::Ignore;
        }
        self.timer_armed = false;

        // While waiting on an interactive prompt (Replace/Auth) or whenever any
        // blocking op's progress, activity counter, or phase changed, I/O is
        // actively moving and not stalled.
        if waiting_on_user || signature != self.last_signature {
            self.last_activity = Some(now);
            self.last_signature = signature;
            self.stalled = false;
            self.generation = self.generation.wrapping_add(1);
            self.timer_armed = true;
            return StallCheck::Rearm {
                generation: self.generation,
                delay: threshold,
            };
        }

        let elapsed = self
            .last_activity
            .map_or(threshold, |last| now.saturating_duration_since(last));
        if elapsed >= threshold {
            self.stalled = true;
            return StallCheck::Stalled;
        }

        let delay = threshold.saturating_sub(elapsed);
        self.generation = self.generation.wrapping_add(1);
        self.timer_armed = true;
        StallCheck::Rearm {
            generation: self.generation,
            delay,
        }
    }
}

fn schedule_close_stall_check(generation: u64, delay: Duration) -> Task<Message> {
    cosmic::task::future(async move {
        tokio::time::sleep(delay).await;
        Message::CloseStallCheck(generation)
    })
}

pub struct App {
    core: Core,
    layout: Layout,
    /// Set when `--layout` / `LUME_FILES_LAYOUT` explicitly pinned a preset.
    explicit_layout: Option<Layout>,
    /// The traffic lights' state (the window's focus, the pointer on them).
    lights: lume_ui::lights::State,
    sizes: IconSizes,
    tabs: Vec<Tab>,
    active: usize,
    next_tab_id: u64,
    mime_apps: open::LazyMimeApps,
    /// The Finder's Quick Look, when open.
    quick_look: Option<quicklook::QuickLook>,
    /// The item Delete was pressed on under Quick Look, and what it shows once
    /// that one is gone: the ones after it, then those before, nearest first.
    look_next: Option<(PathBuf, Vec<PathBuf>)>,
    /// The listing (tab, scan, size) whose apps the groups last learned.
    apps_learned: Option<(u64, u64, usize)>,
    bookmarks: Vec<(PathBuf, String)>,
    mounts: BTreeMap<MounterKey, MounterItems>,
    mount_usage: HashMap<PathBuf, other::FsUsage>,
    sections: Vec<places::Section>,
    other: other::OtherLocations,
    bookmark_menu: Option<places::BookmarkMenu>,
    bookmark_rename: Option<places::BookmarkRename>,
    modifiers: Modifiers,
    window_w: f32,
    window_h: f32,
    /// As the compositor says: `core.window.is_maximized` is always set here
    /// ([`Application::update`]).
    maximized: bool,
    scale: f32,
    /// The tab, the item (its path, or its name if it has none) and when.
    last_click: Option<(u64, PathBuf, Instant)>,
    /// A drag over a sidebar row or a tab (the pane draws its own).
    drop_hover: Option<DropHover>,
    /// Bumped by each change of `drop_hover`: a tab springs open only for
    /// the hover that asked for it.
    drop_hover_gen: u64,
    /// A drag of ours is going on (from `FileDragStart` to `FileDragEnd`).
    own_drag: bool,
    /// The main window has the keyboard.
    focused: bool,
    /// Ctrl+L: the path being typed.
    path_edit: Option<pathbar::PathEdit>,
    search_id: widget::Id,
    /// Mounting this device: go there when it is mounted.
    pending_mount: Option<String>,
    /// Started with no path (D-Bus activation does that): the home tab it
    /// opened gives way to the first D-Bus request, if still untouched.
    placeholder_tab: bool,
    /// The tab whose items' Properties open once it is scanned
    /// (`FileManager1.ShowItemProperties`).
    properties_after_scan: Option<u64>,
    ops: ops::Ops,
    menu: Option<menu::ContextMenu>,
    templates: Vec<menu::Template>,
    /// The apps for the item menu's Open With, read when it opens.
    open_with: Vec<menu::AppChoice>,
    folder_menu_gen: u64,
    pending_rename: Option<(u64, PathBuf)>,
    prefs: ViewPrefs,
    wheel_zoom_acc: f32,
    pinch: Pinch,
    /// The layout a zoom grows from, and when it started.
    zoom_from: Option<(Layout, Instant)>,
    /// What the zoom keeps in place, and the offset that does it.
    zoom_hold: Option<ZoomHold>,
    zoom_pin: lume_ui::shell::fast_wheel::Pin,
    /// When the last message came: the sizes a zoom draws and the scroll that
    /// goes with them are of the same instant.
    clock: Instant,
    /// The Visible Columns dialog.
    columns_dialog: Option<columns_dialog::ColumnsDialog>,
    /// Its opening, and the closed one fading out.
    columns_pop: Option<anim::Pop>,
    columns_leaving: Option<(columns_dialog::ColumnsDialog, anim::Pop)>,
    /// Active native Wayland `xdg_popup` IDs for the main menu and its
    /// optional nested cascade submenu (so menus can freely overflow outside
    /// the app window over nearby apps, just like macOS).
    menu_popup: Option<window::Id>,
    submenu_popup: Option<(menu_ui::Sub, window::Id)>,
    /// The open menu's and the sidebar bookmark menu's opening, and the
    /// closed one fading out.
    #[allow(dead_code)]
    menu_reveal: Option<lume_ui::anim::Reveal>,
    #[allow(dead_code)]
    menu_leaving: Option<(menu::ContextMenu, lume_ui::anim::Reveal)>,
    #[allow(dead_code)]
    bookmark_menu_reveal: Option<lume_ui::anim::Reveal>,
    #[allow(dead_code)]
    bookmark_menu_leaving: Option<(places::BookmarkMenu, lume_ui::anim::Reveal)>,
    /// A column being resized: which, its width then, the pointer's x then.
    col_resize: Option<(Column, f32, Option<f32>)>,
    /// The sidebar's selection plate.
    plate: motion::PlateMotion,
    /// A tab switch's motion: the pill, the names, the folder's entrance.
    tab_motion: lume_ui::TabMotion,
    watcher: watch::Watcher,
    starred: starred::Starred,
    /// Active when running as an XDG FileChooser dialog (`--chooser`).
    chooser: Option<chooser::ChooserState>,
    /// Deferred close state when closing while file operations are running.
    close_mode: CloseMode,
    /// Tracks zero-progress stalls during deferred close to surface an explicit
    /// "Close Anyway" escape hatch without ever auto-exiting.
    close_stall: CloseStallTracker,
}

impl App {
    fn tab(&self) -> &Tab {
        &self.tabs[self.active]
    }

    fn tab_mut(&mut self) -> &mut Tab {
        &mut self.tabs[self.active]
    }

    fn popup_open(&self) -> bool {
        self.menu.is_some()
            || self.bookmark_menu.is_some()
            || self.columns_dialog.is_some()
            || self.ops.dialog().is_some()
            || self.chooser.as_ref().is_some_and(|c| c.filter_menu_open || c.overwrite_confirm.is_some())
    }

    /// Is anything moving? Window frames are asked for only then. Each
    /// animation adds its own test here.
    fn animating(&self) -> bool {
        let now = Instant::now();
        self.ops.animating(now)
            || self.columns_pop.is_some_and(|p| p.running(now))
            || self.columns_leaving.is_some()
            || self.menu_reveal.is_some_and(|r| r.running())
            || self.menu_leaving.is_some()
            || self.bookmark_menu_reveal.is_some_and(|r| r.running())
            || self.bookmark_menu_leaving.is_some()
            || self.columns_dialog.as_ref().is_some_and(columns_dialog::ColumnsDialog::animating)
            || self.plate.running(now)
            || self.tab_motion.running(now)
            || self.zoom_from.is_some()
            || icons::behind()
            || self.tabs.iter().any(Tab::animating)
    }

    /// After a frame: drop the animations that finished (each animation
    /// adds its own cleanup here).
    fn prune(&mut self, now: Instant) {
        self.ops.prune(now);
        if self.columns_leaving.as_ref().is_some_and(|(_, p)| p.gone(now)) {
            self.columns_leaving = None;
        }
        if self.menu_leaving.as_ref().is_some_and(|(_, r)| r.done_closing()) {
            self.menu_leaving = None;
        }
        if self.bookmark_menu_leaving.as_ref().is_some_and(|(_, r)| r.done_closing()) {
            self.bookmark_menu_leaving = None;
        }
        if let Some(d) = &mut self.columns_dialog {
            d.prune();
        }
        self.plate.prune(now);
        if let Some((_, start)) = self.zoom_from
            && anim::Tween::at(start, 0.0, 1.0, anim::BASE, anim::ease::out_cubic).done(now)
        {
            self.zoom_from = None;
        }
        for tab in &mut self.tabs {
            tab.prune(now);
        }
    }

    /// Points the sidebar's selection plate at the current place's row.
    fn sync_plate(&mut self) {
        let tab = &self.tabs[self.active];
        let row = places::active_row(&self.sections, &tab.location, tab.listing, &self.layout);
        self.plate.sync(row);
    }

    fn handle(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::Go(location) => {
                let scan = self.tab_mut().go(location);
                return self.after_nav(scan);
            }
            Message::GoStarred => {
                let scan = self.tab_mut().go_starred();
                return self.after_nav(scan);
            }
            Message::GoOtherLocations => {
                let scan = self.tab_mut().go_other_locations();
                return self.after_nav(scan);
            }
            Message::OtherRefreshed(refresh_gen, snapshot) => {
                self.other.apply(refresh_gen, snapshot);
            }
            Message::MountUsage(usage) => {
                self.mount_usage = usage;
                self.refresh_places();
            }
            Message::BookmarksChanged => {
                self.bookmarks = places::bookmarks();
                if let Some(rename) = &self.bookmark_rename
                    && !self.bookmarks.iter().any(|(p, _)| places::same_dir(p, &rename.path))
                {
                    self.bookmark_rename = None;
                }
                self.refresh_places();
            }
            Message::ContextBookmark(path, label, point) => {
                self.menu = None;
                self.bookmark_rename = None;
                self.tab_mut().rename = None;
                self.bookmark_menu = Some(places::BookmarkMenu {
                    path,
                    label,
                    point: point.unwrap_or_default(),
                    hover: None,
                });
            }
            Message::BookmarkOpenNewTab(path) => {
                return self.new_tab(Location::Path(path), Vec::new());
            }
            Message::BookmarkOpenNewWindow(path) => {
                if self.chooser.is_some() {
                    return Task::none();
                }
                if let Err(err) = spawn_new_window(&[target::Target::Path(path)], self.explicit_layout) {
                    log::warn!("{err}");
                    return self.ops.show_error(err);
                }
            }
            Message::BookmarkRenameStart(path, label) => {
                self.menu = None;
                self.bookmark_menu = None;
                self.tab_mut().rename = None;
                let id = widget::Id::unique();
                self.bookmark_rename =
                    Some(places::BookmarkRename { path, text: label, id: id.clone() });
                return Task::batch([
                    widget::text_input::focus(id.clone()),
                    widget::text_input::select_all(id),
                ]);
            }
            Message::BookmarkRenameInput(text) => {
                if let Some(rename) = &mut self.bookmark_rename {
                    rename.text = text;
                }
            }
            Message::BookmarkRenameSubmit => {
                let Some(rename) = self.bookmark_rename.take() else {
                    return Task::none();
                };
                let name = rename.text.trim().to_string();
                if name.is_empty() {
                    return Task::none();
                }
                let path = rename.path;
                return cosmic::task::future(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        places::rename_bookmark(&path, &name)?;
                        Ok(places::bookmarks())
                    })
                    .await
                    .unwrap_or_else(|err| Err(format!("bookmark task failed: {err}")));
                    Message::BookmarkSaved { action: "Could not rename bookmark", result }
                });
            }
            Message::BookmarkRemove(path) => {
                if self.bookmark_rename.as_ref().is_some_and(|r| places::same_dir(&r.path, &path)) {
                    self.bookmark_rename = None;
                }
                return cosmic::task::future(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        places::remove_bookmark(&path)?;
                        Ok(places::bookmarks())
                    })
                    .await
                    .unwrap_or_else(|err| Err(format!("bookmark task failed: {err}")));
                    Message::BookmarkSaved { action: "Could not remove bookmark", result }
                });
            }
            Message::BookmarkSaved { action, result } => match result {
                Ok(bookmarks) => {
                    self.bookmarks = bookmarks;
                    self.refresh_places();
                }
                Err(err) => {
                    log::warn!("{action}: {err}");
                    return self.ops.show_error(format!("{action}: {err}"));
                }
            },
            Message::ConnectServerInput(text) => {
                self.other.server_input = text;
            }
            Message::ConnectServerSubmit => {
                let uri = self.other.server_input.trim().to_string();
                if uri.is_empty() || self.other.connecting.is_some() {
                    return Task::none();
                }
                if let Some((mounter_key, mounter)) = MOUNTERS.iter().next() {
                    self.other.connecting = Some((*mounter_key, uri.clone()));
                    self.pending_mount = Some(uri.clone());
                    return mounter.network_drive(uri).map(|_| cosmic::Action::App(Message::None));
                }
                log::warn!("no mounter found for connecting to {uri:?}");
                return self.ops.show_error("No network mounter available".into());
            }
            Message::NetworkAuthRequired(_key, uri, auth, tx) => {
                // The connection waits on the answer: Connect sends it,
                // Cancel drops the sender and gvfs gives up (NetworkResult
                // then says cancelled).
                return self.ops.open_network_auth(uri, auth, tx);
            }
            Message::NetworkResult(key, uri, res) => {
                if self.other.connecting.as_ref().is_some_and(|(m, u)| {
                    *m == key && other::normalize_uri(u) == other::normalize_uri(&uri)
                }) {
                    self.other.connecting = None;
                }
                match res {
                    Ok(true) => {
                        log::info!("connected to {uri:?}");
                        if other::normalize_uri(self.other.server_input.trim())
                            == other::normalize_uri(&uri)
                        {
                            self.other.server_input.clear();
                        }
                        let norm = other::normalize_uri(&uri);
                        let mounted = self
                            .mounts
                            .values()
                            .flat_map(|items| items.iter())
                            .find(|item| {
                                item.is_mounted() && other::normalize_uri(&item.uri()) == norm
                            })
                            .cloned();
                        if let Some(item) = mounted {
                            self.pending_mount = None;
                            let loc = match item.path() {
                                Some(path) => Location::Path(path),
                                None => Location::Network(item.uri(), item.name(), None),
                            };
                            return self.update(Message::Go(loc));
                        }
                    }
                    Ok(false) => {
                        log::info!("cancelled connection to {uri:?}");
                        if self
                            .pending_mount
                            .as_deref()
                            .is_some_and(|p| other::normalize_uri(p) == other::normalize_uri(&uri))
                        {
                            self.pending_mount = None;
                        }
                    }
                    Err(err) => {
                        if self
                            .pending_mount
                            .as_deref()
                            .is_some_and(|p| other::normalize_uri(p) == other::normalize_uri(&uri))
                        {
                            self.pending_mount = None;
                        }
                        log::warn!("failed to connect to {uri:?}: {err}");
                        return self.ops.show_error(format!("Could not connect to {uri}: {err}"));
                    }
                }
            }
            Message::Back => {
                if let Some(scan) = self.tab_mut().back() {
                    return self.after_nav(scan);
                }
            }
            Message::Forward => {
                if let Some(scan) = self.tab_mut().forward() {
                    return self.after_nav(scan);
                }
            }
            Message::Up => {
                if let Some(scan) = self.tab_mut().up() {
                    return self.after_nav(scan);
                }
            }
            Message::Reload => {
                if self.tab().showing_search()
                    && let Some(query) =
                        self.tab().search_query().map(|q| q.trim().to_string()).filter(|q| !q.is_empty())
                {
                    let sizes = self.sizes;
                    self.tab_mut().start_search(query, sizes);
                    return self.update_title();
                }
                let is_starred = self.tab().is_starred();
                let scan = self.tab_mut().rescan();
                let task = self.scan_task(scan);
                if is_starred {
                    return Task::batch([task, self.starred.load()]);
                }
                return task;
            }
            Message::Scanned(scan) => {
                let id = scan.tab;
                let cols = self.tabs.iter().find(|t| t.id == id).map_or(self.prefs.columns, |t| self.columns_for(t));
                let restore = self
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == id)
                    .map(|tab| tab.scanned(scan, cols))
                    .unwrap_or_default();
                self.sync_watcher();
                let mut tasks = Vec::new();
                if !restore.is_empty() {
                    tasks.push(self.folder_scan_tasks(restore));
                }
                if self.tab().id == id {
                    if let Some((tab_id, ref target)) = self.pending_rename
                        && tab_id == id
                        && let Some(pos) = (0..self.tab().visible.len())
                            .find(|&p| self.tab().path_at(p).as_deref() == Some(target.as_path()))
                    {
                        self.pending_rename = None;
                        self.tab_mut().click(pos, false, false);
                        tasks.push(self.start_rename_selected());
                    }
                    tasks.push(self.reveal_cursor());
                    tasks.push(self.request_thumbs());
                    if self.properties_after_scan == Some(id) {
                        self.properties_after_scan = None;
                        tasks.push(if self.tab().selected_items().next().is_some() {
                            self.open_selected_properties()
                        } else {
                            self.open_folder_properties()
                        });
                    }
                }
                return Task::batch(tasks);
            }
            Message::ToggleExpand(folder) => return self.toggle_expand(folder),
            Message::FolderScanned(scan) => {
                let id = scan.tab;
                let cols = self.tabs.iter().find(|t| t.id == id).map_or(self.prefs.columns, |t| self.columns_for(t));
                let outcome = self
                    .tabs
                    .iter_mut()
                    .find(|t| t.id == id)
                    .and_then(|tab| tab.folder_scanned(scan, cols));
                let Some(outcome) = outcome else {
                    return Task::none();
                };
                if outcome.pruned_expanded || !outcome.restore_reqs.is_empty() {
                    self.sync_watcher();
                }
                let mut tasks = Vec::new();
                if !outcome.restore_reqs.is_empty() {
                    tasks.push(self.folder_scan_tasks(outcome.restore_reqs));
                }
                if self.tab().id == id {
                    if outcome.revealed_selection {
                        tasks.push(self.reveal_cursor());
                    }
                    tasks.push(self.request_thumbs());
                }
                return Task::batch(tasks);
            }
            Message::Click(which) => {
                self.menu = None;
                self.bookmark_menu = None;
                self.bookmark_rename = None;
                if let Some(ch) = &mut self.chooser {
                    ch.filter_menu_open = false;
                }
                self.tab_mut().rename = None;
                let id = self.tab().id;
                let now = Instant::now();
                let Some(pos) = self.tab().position_of(&which) else { return Task::none() };
                let double =
                    matches!(&self.last_click, Some((t, w, at)) if *t == id && *w == which && now - *at < DOUBLE_CLICK);
                let allow_multi = self.chooser.as_ref().map_or(true, chooser::ChooserState::allow_multiple);
                let (ctrl, shift) = if allow_multi {
                    (self.modifiers.control(), self.modifiers.shift())
                } else {
                    (false, false)
                };
                if double {
                    self.last_click = None;
                    if !self.tab().selected.contains(&pos) {
                        self.tab_mut().click(pos, false, false);
                    }
                    return self.activate();
                }
                self.last_click = Some((id, which, now));
                self.tab_mut().click(pos, ctrl, shift);
                if let Some(ch) = &mut self.chooser
                    && ch.is_save_file()
                    && let Some(item) = self.tabs[self.active].item_at(pos)
                    && !item.metadata.is_dir()
                {
                    ch.save_name = item.name.clone();
                }
            }
            Message::FileDragStart(path) => {
                self.menu = None;
                self.bookmark_menu = None;
                // The press that started it is not half of a double click.
                self.last_click = None;
                if let Some(pos) = self.tab().position_of(&path)
                    && !self.tab().selected.contains(&pos)
                {
                    self.tab_mut().click(pos, false, false);
                }
                self.own_drag = true;
            }
            Message::FileDragEnd => {
                self.set_drop_hover(None);
                self.own_drag = false;
                // The keys may have been let go in the window the drop went
                // to: what this one last heard of them is stale.
                if !self.focused {
                    self.forget_modifiers();
                }
            }
            Message::FileDrop(to, dropped, action) => {
                self.set_drop_hover(None);
                return self.drop_files(to, dropped, action);
            }
            Message::DropPlanned(plan) => return self.run_drop(plan),
            Message::DropLinked(to, failed) => {
                let rescan = self.rescan_watched(Some(std::slice::from_ref(&to)));
                if failed.is_empty() {
                    return rescan;
                }
                let text = format!("Could not make {} of the links: {}", failed.len(), failed.join("; "));
                return Task::batch([rescan, self.ops.show_error(text)]);
            }
            Message::DropHover(hover) => {
                self.set_drop_hover(hover);
                if let Some(DropHover::Tab(i)) = hover
                    && i != self.active
                {
                    let generation = self.drop_hover_gen;
                    return cosmic::task::future(async move {
                        tokio::time::sleep(SPRING_DELAY).await;
                        Message::DropSpring(generation, i)
                    });
                }
            }
            Message::DropSpring(generation, i) => {
                if generation == self.drop_hover_gen && self.drop_hover == Some(DropHover::Tab(i)) && i != self.active {
                    return self.handle(Message::TabActivate(i));
                }
            }
            Message::Key(mods, key) => return self.on_key(mods, key),
            Message::Modifiers(mods) => {
                if !mods.control() {
                    self.wheel_zoom_acc = 0.0;
                }
                self.modifiers = mods;
                dnd::set_modifiers(mods.control(), mods.shift());
            }
            Message::Scrolled(id, y, h) => {
                if let Some(h) = &mut self.zoom_hold
                    && h.scope.0 == id
                    && (h.y - y).abs() > 0.5
                {
                    // Scrolled by hand meanwhile.
                    h.live = false;
                }
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                    tab.scroll_y = y;
                    tab.viewport_h = h;
                }
                if self.tab().id == id {
                    return self.request_thumbs();
                }
            }
            Message::WindowOpened(id) => {
                if self.core.main_window_id() == Some(id) {
                    self.mime_apps.start_loading();
                    return window::scale_factor(id).map(move |s| cosmic::Action::App(Message::WindowScale(id, s)));
                }
            }
            Message::WindowSize(id, w, h) => {
                if self.core.main_window_id() == Some(id) {
                    self.window_w = w;
                    self.window_h = h;
                    return Task::batch([self.request_thumbs(), unframe_later()]);
                }
            }
            Message::WindowFocus(id, focused) => {
                if self.core.main_window_id() == Some(id) {
                    self.focused = focused;
                    // Keys let go elsewhere are never told here. Not in the
                    // middle of our drag: the drop moves the keyboard to the
                    // window it lands on before that one asks for our data,
                    // which carries the keys (`dnd::DragOut`); its end does it.
                    if !focused && !self.own_drag {
                        self.forget_modifiers();
                    }
                    self.lights.update(lume_ui::lights::Event::Focus(focused));
                    if focused && self.chooser.is_none() {
                        dbus::claim_active_window();
                    }
                }
            }
            Message::CloseRequested(id) => {
                if self.core.main_window_id() == Some(id) {
                    return self.request_close();
                }
                return self.handle_popup_closed(id);
            }
            Message::WindowClosed(id) => {
                if self.core.main_window_id() == Some(id) {
                    if let Some(ch) = &mut self.chooser {
                        ch.finish_cancel();
                    }
                    gsettings::flush_pending_writes(CLOSE_SETTINGS_FLUSH_TIMEOUT);
                    return iced::exit();
                }
                return self.handle_popup_closed(id);
            }
            Message::PopupClosed(id) => {
                if self.core.main_window_id() == Some(id) {
                    if let Some(ch) = &mut self.chooser {
                        ch.finish_cancel();
                    }
                    return Task::none();
                }
                return self.handle_popup_closed(id);
            }
            Message::Quit => return self.request_close(),
            Message::ClosePromptDismiss => {
                self.reset_close_state();
                self.ops.dismiss_close_while_busy();
            }
            Message::CloseWaitForFinish => {
                self.ops.dismiss_close_while_busy();
                if !self.ops.has_close_blocking_operations() {
                    self.reset_close_state();
                    return self.close_window();
                }
                return self.begin_deferred_close(CloseMode::WaitForFinish);
            }
            Message::CloseCancelAndExit => {
                self.ops.dismiss_close_while_busy();
                let cancel_task = self.ops.cancel_all_operations();
                if !self.ops.has_close_blocking_operations() {
                    self.reset_close_state();
                    return Task::batch([cancel_task, self.close_window()]);
                }
                let stall_task = self.begin_deferred_close(CloseMode::CancellingToClose);
                return Task::batch([cancel_task, stall_task]);
            }
            Message::CloseStallCheck(generation) => {
                if self.close_mode == CloseMode::None || !self.ops.has_close_blocking_operations() {
                    self.close_stall.reset();
                    self.sync_close_notice();
                    return Task::none();
                }
                let sig = self.ops.close_blocking_progress_signature();
                let waiting_on_user = self.ops.has_blocking_prompt();
                let threshold = self.close_stall_threshold();
                match self.close_stall.on_timer(
                    generation,
                    Instant::now(),
                    sig,
                    waiting_on_user,
                    threshold,
                ) {
                    StallCheck::Ignore => {}
                    StallCheck::Rearm { generation, delay } => {
                        self.sync_close_notice();
                        return schedule_close_stall_check(generation, delay);
                    }
                    StallCheck::Stalled => {
                        self.sync_close_notice();
                    }
                }
            }
            Message::CloseForceExit => {
                if self.close_mode != CloseMode::None && self.close_stall.stalled {
                    self.reset_close_state();
                    self.ops.dismiss_close_while_busy();
                    return self.close_window();
                }
            }
            Message::Reframe => return unframe_later(),
            Message::WindowMode(id, mode) => {
                if self.core.main_window_id() == Some(id) {
                    lume_ui::sidebar::set_fullscreen(mode.fullscreen);
                    self.maximized = mode.maximized;
                }
                return unframe_later();
            }
            Message::WindowScale(id, scale) => {
                if self.core.main_window_id() != Some(id) {
                    return Task::none();
                }
                lume_ui::scroll::set_display_scale(scale);
                if scale.is_finite() && scale > 0.0 && (self.scale - scale).abs() > 1e-4 {
                    self.scale = scale;
                    let eff = self.effective_layout();
                    self.sizes = icon_sizes(&eff, self.scale);
                    return self.request_thumbs();
                }
            }
            Message::SetView(view) => {
                let tab = self.tab_mut();
                if tab.view != view {
                    let scroll_y = tab.scroll_y;
                    tab.motion.switched(tab.view, scroll_y);
                }
                tab.view = view;
                if view == View::Grid {
                    tab.finish_tree_anims();
                }
                let restore = tab.sync_restored_expanded();
                tab.refilter();
                self.sync_watcher();
                return Task::batch([
                    self.folder_scan_tasks(restore),
                    self.reveal_cursor(),
                    self.request_thumbs(),
                ]);
            }
            Message::ViewMenuToggle => {
                if matches!(self.menu, Some(menu::ContextMenu { kind: menu::Kind::View, .. })) {
                    self.menu = None;
                } else {
                    self.tab_mut().rename = None;
                    self.path_edit = None;
                    self.menu = Some(menu::ContextMenu::new(menu::Kind::View, Point::ORIGIN));
                }
            }
            Message::SortBy(by, ascending) => {
                let tab = self.tab();
                if tab.sort.by != by || tab.sort.ascending != ascending {
                    let mut sort = tab.sort;
                    sort.by = by;
                    sort.ascending = ascending;
                    return self.apply_sort(sort);
                }
            }
            Message::UseGroups(on) => {
                let by = if on { self.prefs.last_group } else { groups::GroupBy::None };
                return self.update(Message::GroupBy(by));
            }
            Message::GroupBy(by) => {
                self.prefs.group = by;
                if by != groups::GroupBy::None {
                    self.prefs.last_group = by;
                }
                self.tab_mut().set_group(by);
                self.learn_default_apps();
                return Task::batch([self.reveal_cursor(), self.request_thumbs()]);
            }
            Message::SortColumn(col) => {
                let mut sort = self.tab().sort;
                sort.toggle_column(col);
                return self.apply_sort(sort);
            }
            Message::SettingsChanged => {
                return cosmic::task::future(async {
                    let s = tokio::task::spawn_blocking(gsettings::read).await.unwrap_or_default();
                    Message::SettingsRead(s)
                });
            }
            Message::SettingsRead(s) => return self.apply_settings(&s),
            Message::FolderMeta(tab_id, scan_gen, meta) => return self.apply_folder_meta(tab_id, scan_gen, meta),
            Message::ColumnsDialog(open) => {
                self.menu = None;
                if open {
                    let tab = self.tab();
                    let place = view::place_of(tab);
                    // A search in a folder with columns of its own shows them:
                    // what is chosen there is that folder's too, or closing
                    // the dialog would make them every folder's.
                    let folder = match place {
                        viewprefs::Place::Folder => true,
                        viewprefs::Place::Search => tab.folder_columns.is_some(),
                        viewprefs::Place::Trash | viewprefs::Place::Recent => false,
                    };
                    let folder = folder.then(|| tab.location.path_opt().cloned()).flatten();
                    self.columns_dialog = Some(columns_dialog::ColumnsDialog::new(
                        self.columns_for(tab),
                        place,
                        folder,
                        tab.folder_columns.is_some(),
                    ));
                    self.columns_pop = Some(anim::Pop::open());
                    self.columns_leaving = None;
                } else {
                    return self.update(Message::ColumnsDialogEvent(columns_dialog::Event::Close));
                }
            }
            Message::ColumnsDialogEvent(event) => {
                let defaults = self.prefs.columns;
                let outcome = self.columns_dialog.as_mut().and_then(|d| d.update(event, defaults));
                if let Some(outcome) = outcome {
                    if let Some(dialog) = self.columns_dialog.take() {
                        let mut pop = self.columns_pop.take().unwrap_or_else(anim::Pop::open);
                        pop.close(Instant::now());
                        self.columns_leaving = Some((dialog, pop));
                    }
                    return self.apply_columns(outcome);
                }
            }
            Message::ColumnResizeStart(col) => {
                let seen = self.columns_seen();
                self.prefs.columns.hold(&seen);
                self.col_resize = Some((col, seen.width(col), None));
            }
            Message::ColumnResizeMove(x) => {
                // The names keep what is theirs: none goes as one is dragged.
                let widest = self.col_resize.as_ref().map_or(f32::INFINITY, |(col, ..)| {
                    let room = view::columns_room(self.tab(), &self.effective_layout(), self.content_w());
                    self.columns_seen().widest(*col, view::place_of(self.tab()), room)
                });
                if let Some((col, start_w, origin)) = &mut self.col_resize {
                    match origin {
                        None => *origin = Some(x),
                        Some(origin) => {
                            // The grip is the column's left edge: left widens.
                            let w = (*start_w - (x - *origin)).min(widest);
                            let col = *col;
                            self.prefs.columns.set_width(col, w);
                        }
                    }
                }
            }
            Message::PointerUp => {
                self.col_resize = None;
                self.prefs.columns.let_go();
                // On a row, the dialog was told already.
                if self.columns_dialog.is_some() {
                    return self.update(Message::ColumnsDialogEvent(columns_dialog::Event::Cancel));
                }
            }
            Message::ZoomIn => {
                let view = self.tab().view;
                let cur = self.prefs.zoom(view);
                return self.apply_zoom(view, cur.saturating_add(1), None);
            }
            Message::ZoomOut => {
                let view = self.tab().view;
                let cur = self.prefs.zoom(view);
                return self.apply_zoom(view, cur.saturating_sub(1), None);
            }
            Message::ZoomReset => {
                let view = self.tab().view;
                return self.apply_zoom(view, Layout::standard_zoom(view), None);
            }
            Message::ZoomWheel(delta, at) => {
                let step = wheel_step(&mut self.wheel_zoom_acc, delta);
                return self.zoom_at(step, at);
            }
            Message::ZoomPinch(phase, delta, at, scroll_y) => {
                let step = self.pinch.step(phase, delta);
                return self.zoom_at(step, Some((at, scroll_y)));
            }
            Message::Thumbnail(ready) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == ready.tab) {
                    tab.set_thumbnail(ready);
                }
            }
            Message::SearchOpen => {
                self.path_edit = None;
                self.menu = None;
                let tab = self.tab_mut();
                if tab.search.is_none() {
                    tab.search = Some(search::Search::new());
                    tab.finish_tree_anims();
                    tab.refilter();
                    self.sync_watcher();
                }
                return widget::text_input::focus(self.search_id.clone());
            }
            Message::SearchToggle => {
                if self.tab().search.is_some() {
                    return self.update(Message::SearchClose);
                }
                return self.update(Message::SearchOpen);
            }
            Message::SearchClose => {
                let scan = self.tab_mut().close_search();
                let mut tasks = vec![self.update_title()];
                if let Some(scan) = scan {
                    self.sync_watcher();
                    tasks.push(self.scan_task(scan));
                } else {
                    let restore = self.tab_mut().sync_restored_expanded();
                    self.tab_mut().refilter();
                    self.sync_watcher();
                    tasks.push(self.folder_scan_tasks(restore));
                    tasks.push(self.request_thumbs());
                }
                return Task::batch(tasks);
            }
            Message::SearchInput(text) => {
                let tab = self.tab_mut();
                let s = tab.search.get_or_insert_with(search::Search::new);
                s.query = text;
                s.debounce_gen += 1;
                let debounce_gen = s.debounce_gen;
                // Cancel any running search immediately on every keystroke.
                s.active = None;
                let empty = s.query.trim().is_empty();
                let tab_id = tab.id;
                if empty {
                    if tab.showing_search() {
                        let scan = tab.restore_folder();
                        let task = self.scan_task(scan);
                        return Task::batch([task, self.update_title()]);
                    }
                    return Task::none();
                }
                return search::debounce(tab_id, debounce_gen);
            }
            Message::SearchDebounced(tab_id, debounce_gen) => {
                let sizes = self.sizes;
                let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
                    return Task::none();
                };
                let Some(query) = tab
                    .search
                    .as_ref()
                    .filter(|s| s.debounce_gen == debounce_gen)
                    .map(|s| s.query.trim().to_string())
                    .filter(|q| !q.is_empty())
                else {
                    return Task::none();
                };
                if tab.start_search(query, sizes) {
                    if self.tab().id == tab_id {
                        return Task::batch([self.update_title(), view::scroll_task(0.0)]);
                    }
                }
            }
            Message::SearchSubmit => {
                let pending_query = self
                    .tab()
                    .search
                    .as_ref()
                    .filter(|s| s.started_gen != s.debounce_gen)
                    .map(|s| s.query.trim().to_string())
                    .filter(|q| !q.is_empty());
                if let Some(query) = pending_query {
                    let sizes = self.sizes;
                    if self.tab_mut().start_search(query, sizes) {
                        let scroll = view::scroll_task(0.0);
                        return Task::batch([self.update_title(), scroll]);
                    }
                    return Task::none();
                }
                if self.tab().selected.is_empty() && !self.tab().visible.is_empty() {
                    self.tab_mut().click(0, false, false);
                }
                if !self.tab().selected.is_empty() {
                    return self.activate();
                }
            }
            Message::SearchEvent(event) => match event {
                search::Event::Batch { tab: tab_id, scan_gen, items } => {
                    let prefs = self.prefs;
                    let added = self
                        .tabs
                        .iter_mut()
                        .find(|t| t.id == tab_id)
                        .is_some_and(|t| t.append_search_items(scan_gen, items, prefs.columns_of(t)));
                    if added && self.tab().id == tab_id {
                        return self.request_thumbs();
                    }
                }
                search::Event::Finished { tab: tab_id, scan_gen } => {
                    if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) {
                        tab.finish_search(scan_gen);
                    }
                }
            },
            Message::TabNew => {
                if self.tab().is_starred() {
                    return self.new_starred_tab();
                }
                if self.tab().is_other_locations() {
                    return self.new_other_locations_tab();
                }
                let location = self.tab().location.clone();
                return self.new_tab(location, Vec::new());
            }
            Message::NewWindow => {
                if self.chooser.is_some() {
                    return Task::none();
                }
                let targets: Vec<target::Target> = tab_target(self.tab()).into_iter().collect();
                if let Err(err) = spawn_new_window(&targets, self.explicit_layout) {
                    log::warn!("{err}");
                    return self.ops.show_error(err);
                }
            }
            Message::TabClose(i) => {
                if self.tabs.len() == 1 {
                    return self.request_close();
                }
                if i < self.tabs.len() {
                    remove_tab(&mut self.tabs, i);
                    if self.active >= self.tabs.len() || self.active > i {
                        self.active = self.active.saturating_sub(1);
                    }
                    self.menu = None;
                    self.bookmark_menu = None;
                    self.bookmark_rename = None;
                    self.sync_watcher();
                    return Task::batch([self.update_title(), self.request_thumbs()]);
                }
            }
            Message::TabActivate(i) => {
                if i < self.tabs.len() {
                    self.active = i;
                    self.menu = None;
                    self.bookmark_menu = None;
                    self.bookmark_rename = None;
                    return Task::batch([self.update_title(), self.request_thumbs()]);
                }
            }
            Message::EditLocation(on) => {
                if !on {
                    self.path_edit = None;
                    return Task::none();
                }
                // The current folder, selected, ending in `/` so its
                // subfolders are suggested right away.
                let text = if self.tab().is_virtual() {
                    String::new()
                } else {
                    match self.tab().location.path_opt() {
                        Some(path) => {
                            let text = path.display().to_string();
                            if text.ends_with('/') { text } else { format!("{text}/") }
                        }
                        None => String::new(),
                    }
                };
                return self.open_path_edit(text, true);
            }
            Message::PathTyped(text) => return self.open_path_edit(text, false),
            Message::PathInput(text) => {
                let cwd = self.cwd();
                if let Some(request) = self.path_edit.as_mut().and_then(|edit| edit.input(text, &cwd)) {
                    return list_task(request);
                }
            }
            Message::PathComplete => {
                let cwd = self.cwd();
                if let Some(edit) = &mut self.path_edit {
                    let request = edit.complete(&cwd);
                    let id = edit.id.clone();
                    let mut tasks =
                        vec![widget::text_input::focus(id.clone()), widget::text_input::move_cursor_to_end(id)];
                    tasks.extend(request.map(list_task));
                    return Task::batch(tasks);
                }
            }
            Message::PathPoint(line) => {
                if let Some(edit) = &mut self.path_edit {
                    edit.pointed = line;
                }
            }
            Message::PathPick(i) => {
                if let Some(edit) = &mut self.path_edit {
                    edit.selected = Some(i);
                }
                return self.update(Message::PathSubmit);
            }
            Message::PathSubmit => {
                let cwd = self.cwd();
                let Some(edit) = &mut self.path_edit else { return Task::none() };
                let target = edit.target(&cwd);
                let target = std::fs::canonicalize(&target).unwrap_or(target);
                if target.is_dir() {
                    self.path_edit = None;
                    return self.update(Message::Go(Location::Path(target)));
                }
                if target.exists() {
                    // A file: open it with its default app, as a double click does.
                    self.path_edit = None;
                    let cache = self.mime_apps.get();
                    open::open(&cache, &[target]);
                    return Task::none();
                }
                // Nothing there: the field stays, with an error border.
                edit.error = true;
            }
            Message::PathListed(listing_gen, dir, names) => {
                let cwd = self.cwd();
                if let Some(edit) = &mut self.path_edit {
                    edit.listed(listing_gen, dir, names, &cwd);
                }
            }
            Message::Mount(key, item) => {
                if let Some(mounter) = MOUNTERS.get(&key) {
                    self.pending_mount = Some(item.uri());
                    return mounter.mount(item).map(|()| cosmic::Action::App(Message::None));
                }
            }
            Message::Unmount(key, item) => {
                if let Some(mounter) = MOUNTERS.get(&key) {
                    return mounter.unmount(item).map(|()| cosmic::Action::App(Message::None));
                }
            }
            Message::MounterItems(key, items) => {
                // A device just mounted on request: go there.
                let pending = self.pending_mount.clone();
                let target = pending.and_then(|uri| {
                    let norm = other::normalize_uri(&uri);
                    items
                        .iter()
                        .find(|i| i.is_mounted() && other::normalize_uri(&i.uri()) == norm)
                        .map(|i| match i.path() {
                            Some(path) => Location::Path(path),
                            None => Location::Network(i.uri(), i.name(), None),
                        })
                });
                self.mounts.insert(key, items);
                let mounted_paths: Vec<PathBuf> = self
                    .mounts
                    .values()
                    .flat_map(|list| list.iter())
                    .filter(|item| item.is_mounted())
                    .filter_map(MounterItem::path)
                    .collect();
                self.mount_usage.retain(|p, _| mounted_paths.contains(p));
                self.refresh_places();
                let mut tasks = vec![self.refresh_mount_usage()];
                if self.tabs.iter().any(Tab::is_other_locations) {
                    tasks.push(self.refresh_other());
                }
                if let Some(location) = target {
                    self.pending_mount = None;
                    tasks.push(self.update(Message::Go(location)));
                }
                return Task::batch(tasks);
            }
            Message::MountResult(_key, item, result) => match result {
                Ok(true) => {
                    if let Some(path) = item.path() {
                        self.pending_mount = None;
                        return self.update(Message::Go(Location::Path(path)));
                    }
                }
                Ok(false) => self.pending_mount = None,
                Err(err) => {
                    self.pending_mount = None;
                    log::warn!("failed to mount {}: {err}", item.name());
                }
            },
            Message::TrashChanged => {
                self.refresh_places();
                let affected = ops::Affected { trash: true, ..Default::default() };
                return self.rescan_affected(&affected, &[], Instant::now());
            }
            Message::Open => return self.activate(),
            Message::OpenInNewTab => {
                let folders: Vec<Location> = self
                    .tab()
                    .selected_items()
                    .filter(|i| i.metadata.is_dir())
                    .filter_map(|i| i.location_opt.clone())
                    .collect();
                return Task::batch(
                    folders.into_iter().map(|l| self.new_tab(l, Vec::new())).collect::<Vec<_>>(),
                );
            }
            Message::OpenInNewWindow => {
                if self.chooser.is_some() {
                    return Task::none();
                }
                let targets: Vec<target::Target> = self
                    .tab()
                    .selected_items()
                    .filter(|i| i.metadata.is_dir())
                    .filter_map(|i| i.location_opt.as_ref().and_then(location_target))
                    .collect();
                if !targets.is_empty()
                    && let Err(err) = spawn_new_window(&targets, self.explicit_layout)
                {
                    log::warn!("{err}");
                    return self.ops.show_error(err);
                }
            }
            Message::ToggleHidden => {
                let sizes = self.sizes;
                let next = !self.tab().show_hidden;
                self.prefs.show_hidden = next;
                gsettings::set_show_hidden(next);
                let active_id = self.tab().id;
                let mut tasks = Vec::new();
                let mut all_restore = Vec::new();
                let mut active_search_restarted = false;
                for tab in &mut self.tabs {
                    tab.show_hidden = next;
                    // Search results come from a walk that skipped (or not) the
                    // hidden files: walk again.
                    if tab.showing_search()
                        && let Some(query) =
                            tab.search_query().map(|q| q.trim().to_string()).filter(|q| !q.is_empty())
                    {
                        tab.start_search(query, sizes);
                        if tab.id == active_id {
                            tasks.push(view::scroll_task(0.0));
                            active_search_restarted = true;
                        }
                        continue;
                    }
                    all_restore.extend(tab.sync_restored_expanded());
                    tab.refilter();
                }
                self.sync_watcher();
                if active_search_restarted {
                    tasks.push(self.update_title());
                }
                if !all_restore.is_empty() {
                    tasks.push(self.folder_scan_tasks(all_restore));
                }
                if !active_search_restarted {
                    tasks.push(self.request_thumbs());
                }
                return Task::batch(tasks);
            }
            Message::Copy => {
                if !self.tab().is_other_locations() && !self.tab().location.is_trash() {
                    let paths = self.tab().selected_paths();
                    if !paths.is_empty() {
                        return clipboard::write_data(ClipboardCopy::new(ClipboardKind::Copy, &paths));
                    }
                }
            }
            Message::Cut => {
                if !self.tab().is_other_locations() && !self.tab().location.is_trash() {
                    let paths = self.tab().selected_paths();
                    if !paths.is_empty() {
                        return clipboard::write_data(ClipboardCopy::new(
                            ClipboardKind::Cut { is_dnd: false },
                            &paths,
                        ));
                    }
                }
            }
            Message::CopyPath => {
                if self.tab().is_other_locations() && !self.tab().showing_search() {
                    return Task::none();
                }
                let paths = self.tab().selected_paths();
                if !paths.is_empty() {
                    let text = paths
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join("\n");
                    return clipboard::write(text);
                }
            }
            Message::Paste | Message::PasteMove => {
                let force_move = matches!(message, Message::PasteMove);
                if !self.tab().is_virtual()
                    && !self.tab().location.is_trash()
                    && let Some(to) = self.tab().location.path_opt().cloned()
                {
                    return clipboard::read_data::<ClipboardPaste>().map(move |contents| match contents {
                        Some(paste) => cosmic::Action::App(Message::PasteContents(to.clone(), paste, force_move)),
                        None => cosmic::Action::None,
                    });
                }
            }
            Message::PasteContents(to, mut contents, force_move) => {
                contents.paths.retain(|p| *p != to);
                if !contents.paths.is_empty() {
                    let op = match contents.kind {
                        ClipboardKind::Copy if force_move => {
                            Operation::Move { paths: contents.paths, to, cross_device_copy: true }
                        }
                        ClipboardKind::Copy => Operation::Copy { paths: contents.paths, to },
                        ClipboardKind::Cut { is_dnd } => Operation::Move {
                            paths: contents.paths,
                            to,
                            cross_device_copy: is_dnd,
                        },
                    };
                    return self.ops.start(op);
                }
            }
            Message::Delete => {
                if self.tab().location.is_trash() {
                    let items = self.tab().selected_trash_items();
                    return self.ops.open_delete_trash(items);
                } else {
                    let paths = self.tab().selected_paths();
                    let mut trash = Vec::new();
                    let mut permanent = Vec::new();
                    for path in paths {
                        let local = std::fs::symlink_metadata(&path)
                            .is_ok_and(|meta| matches!(FsKind::new(&meta), FsKind::Local));
                        if local {
                            trash.push(path);
                        } else {
                            permanent.push(path);
                        }
                    }
                    let mut tasks = Vec::new();
                    if !permanent.is_empty() {
                        tasks.push(self.ops.open_permanently_delete(permanent.into_boxed_slice()));
                    }
                    if !trash.is_empty() {
                        tasks.push(self.ops.start(Operation::Delete { paths: trash }));
                    }
                    return Task::batch(tasks);
                }
            }
            Message::PermanentlyDelete => {
                if self.tab().location.is_trash() {
                    let items = self.tab().selected_trash_items();
                    return self.ops.open_delete_trash(items);
                } else {
                    let paths = self.tab().selected_paths();
                    if !paths.is_empty() {
                        return self.ops.open_permanently_delete(paths.into_boxed_slice());
                    }
                }
            }
            Message::Restore => {
                if self.tab().location.is_trash() {
                    let items = self.tab().selected_trash_items();
                    if !items.is_empty() {
                        return self.ops.start(Operation::Restore { items });
                    }
                }
            }
            Message::DeleteTrash => {
                if self.tab().location.is_trash() {
                    let items = self.tab().selected_trash_items();
                    return self.ops.open_delete_trash(items);
                }
            }
            Message::EmptyTrashPrompt => {
                if self.tab().location.is_trash() && !self.tab().items.is_empty() {
                    return self.ops.open_empty_trash();
                }
            }
            Message::NewFolderOpen => {
                if !self.tab().is_virtual()
                    && !self.tab().location.is_trash()
                    && let Some(parent) = self.tab().location.path_opt().cloned()
                {
                    if self.ops.is_cancelling_to_close() {
                        return self.ops.refuse_while_cancelling();
                    }
                    let dest = unique_new_folder_path(&parent);
                    self.pending_rename = Some((self.tab().id, dest.clone()));
                    return self.ops.start(Operation::NewFolder { path: dest });
                }
            }
            Message::NewFromTemplate(template) => {
                if !self.tab().is_starred()
                    && !self.tab().is_other_locations()
                    && !self.tab().showing_search()
                    && !self.tab().location.is_trash()
                    && let Some(dir) = self.tab().location.path_opt().cloned()
                {
                    if self.ops.is_cancelling_to_close() {
                        return self.ops.refuse_while_cancelling();
                    }
                    if let Some((dest, task)) = self.ops.start_template_copy(template, dir) {
                        self.pending_rename = Some((self.tab().id, dest));
                        return task;
                    }
                }
            }
            Message::ToggleBookmark => {
                if !self.tab().is_starred()
                    && !self.tab().is_other_locations()
                    && !self.tab().showing_search()
                    && let Some(dir) = self.tab().location.path_opt().cloned()
                {
                    return cosmic::task::future(async move {
                        let result = tokio::task::spawn_blocking(move || {
                            places::toggle_bookmark(&dir)?;
                            Ok(places::bookmarks())
                        })
                        .await
                        .unwrap_or_else(|err| Err(format!("bookmark task failed: {err}")));
                        Message::BookmarkSaved { action: "Failed to update bookmarks", result }
                    });
                }
            }
            Message::OpenInTerminal(dir) => {
                if let Err(err) = open_in_terminal(&dir) {
                    return self.ops.show_error(err);
                }
            }
            Message::CopyLocation => {
                if !self.tab().is_starred()
                    && !self.tab().is_other_locations()
                    && !self.tab().showing_search()
                    && let Some(path) = self.tab().location.path_opt()
                {
                    return clipboard::write(path.display().to_string());
                }
            }
            Message::Properties => {
                if self.tab().selected.is_empty() {
                    return self.open_folder_properties();
                }
                return self.open_selected_properties();
            }
            Message::PropertiesFolder => return self.open_folder_properties(),
            Message::PropertiesSelected => return self.open_selected_properties(),
            Message::PropertiesEvent(event) => {
                if let Some(props) = self.ops.properties_mut() {
                    props.update(event);
                }
            }
            Message::RenameStart => return self.start_rename_selected(),
            Message::RenameInput(text) => {
                if let Some(rename) = &mut self.tab_mut().rename {
                    rename.text = text;
                }
            }
            Message::RenameSubmit => {
                let Some(rename) = self.tab().rename.clone() else {
                    return Task::none();
                };
                let name = rename.text.as_str();
                if name.is_empty() {
                    self.tab_mut().rename = None;
                    return Task::none();
                }
                if name == "." || name == ".." || name.contains('/') {
                    return self.ops.show_error("Invalid file name".into());
                }
                let Some(parent) = rename.from.parent() else {
                    self.tab_mut().rename = None;
                    return Task::none();
                };
                let to = parent.join(name);
                if to == rename.from {
                    self.tab_mut().rename = None;
                    return Task::none();
                }
                if to.symlink_metadata().is_ok() {
                    return self.ops.show_error("An item with that name already exists".into());
                }
                if self.ops.is_cancelling_to_close() {
                    // Keep the inline rename input open so the typed name is not lost.
                    return self.ops.refuse_while_cancelling();
                }
                self.tab_mut().rename = None;
                return self.ops.start(Operation::Rename { from: rename.from, to });
            }
            Message::ContextItem(which, point) => {
                self.bookmark_menu = None;
                self.bookmark_rename = None;
                self.tab_mut().rename = None;
                let Some(pos) = self.tab().position_of(&which) else { return Task::none() };
                if !self.tab().selected.contains(&pos) {
                    self.tab_mut().click(pos, false, false);
                }
                // The menu is of these, whatever ends while it is open.
                self.tab_mut().keep_choice();
                let cache = self.mime_apps.get();
                self.open_with = open::apps_for(&cache, &self.tab().selected_paths());
                self.menu = Some(menu::ContextMenu::new(menu::Kind::Item, point.unwrap_or_default()));
            }
            Message::ContextEmpty(point) => {
                self.bookmark_menu = None;
                self.bookmark_rename = None;
                self.tab_mut().rename = None;
                self.menu = Some(menu::ContextMenu::new(menu::Kind::Empty, point.unwrap_or_default()));
                // Its New Document submenu lists the templates as they are now.
                return cosmic::task::future(async move {
                    let templates = tokio::task::spawn_blocking(menu::load_templates).await.unwrap_or_default();
                    Message::TemplatesLoaded(templates)
                });
            }
            Message::FolderMenuToggle => {
                if self.menu.as_ref().is_some_and(|m| m.kind == menu::Kind::Folder) {
                    self.menu = None;
                    self.folder_menu_gen += 1;
                    return Task::none();
                }
                self.tab_mut().rename = None;
                self.folder_menu_gen += 1;
                let menu_gen = self.folder_menu_gen;
                return cosmic::task::future(async move {
                    let templates = tokio::task::spawn_blocking(menu::load_templates)
                        .await
                        .unwrap_or_default();
                    Message::FolderMenuReady(menu_gen, templates)
                });
            }
            Message::FolderMenuReady(menu_gen, templates) => {
                if menu_gen == self.folder_menu_gen {
                    self.tab_mut().keep_choice();
                    self.templates = templates;
                    self.menu = Some(menu::ContextMenu::new(menu::Kind::Folder, Point::ORIGIN));
                }
            }
            Message::TemplatesLoaded(templates) => self.templates = templates,
            Message::MenuHover(pane, hover) => {
                if let Some(menu) = &mut self.menu {
                    menu.hover(pane == menu::Pane::Sub, hover);
                }
            }
            Message::MenuSubToggle(sub) => {
                if let Some(menu) = &mut self.menu {
                    menu.toggle_sub(sub);
                }
            }
            Message::QuickLook => {
                if self.quick_look.take().is_some() {
                    return Task::none();
                }
                self.menu = None;
                let tab = self.tab();
                let at = tab.cursor.or_else(|| tab.selected.first().copied());
                if let Some(item) = at.and_then(|p| tab.item_at(p)).cloned() {
                    return self.quick_look_at(item);
                }
            }
            Message::QuickLookPath(path) => {
                self.menu = None;
                if let Ok(item) = cosmic_files::item::item_from_path(path, self.sizes) {
                    return self.quick_look_at(item);
                }
            }
            Message::QuickLookReady(path, preview) => {
                if let Some(ql) = &mut self.quick_look
                    && ql.path() == Some(&path)
                {
                    let image = match &preview {
                        quicklook::Preview::Image(handle) => Some(handle.clone()),
                        _ => None,
                    };
                    ql.preview = preview;
                    if let Some(handle) = image {
                        // The renderer answers an allocation in a frame; with
                        // nothing else asking for one, a few frames are asked
                        // for (each a message), until it has answered.
                        let frames = quicklook::FRAME_NUDGES.iter().map(|&ms| {
                            cosmic::task::future(async move {
                                tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                                Message::QuickLookFrame
                            })
                        });
                        let allocate = cosmic::iced::runtime::image::allocate(handle).map(move |a| {
                            cosmic::Action::App(Message::QuickLookAllocated(path.clone(), a.ok()))
                        });
                        return Task::batch(std::iter::once(allocate).chain(frames));
                    }
                }
            }
            Message::QuickLookFrame => {}
            Message::QuickLookAllocated(path, allocation) => {
                if let Some(ql) = &mut self.quick_look
                    && ql.path() == Some(&path)
                {
                    ql.allocation = allocation;
                }
            }
            Message::QuickLookOpen => {
                if let Some(path) = self.quick_look.take().and_then(|ql| ql.path().cloned()) {
                    let cache = self.mime_apps.get();
                    open::open(&cache, &[path]);
                }
            }
            Message::ShareMail => {
                let files: Vec<PathBuf> = self.tab().selected_paths().into_iter().filter(|p| p.is_file()).collect();
                if !files.is_empty() {
                    let mut cmd = std::process::Command::new("xdg-email");
                    for f in &files {
                        cmd.arg("--attach").arg(f);
                    }
                    if let Err(err) = open::start(&mut cmd) {
                        return self.ops.show_error(format!("Could not open the mail app: {err}"));
                    }
                }
            }
            Message::MakeAlias => {
                let tab = self.tab();
                if tab.is_virtual() || tab.location.is_trash() {
                    return Task::none();
                }
                for from in tab.selected_paths() {
                    let Some(to) = ops::alias_path(&from, |p| p.symlink_metadata().is_ok()) else { continue };
                    if let Err(err) = std::os::unix::fs::symlink(&from, &to) {
                        return self.ops.show_error(format!("Could not make an alias of {}: {err}", from.display()));
                    }
                }
            }
            Message::SetDesktopPicture(path) => {
                return cosmic::task::future(async move {
                    let set = tokio::task::spawn_blocking(move || {
                        use lume_settings_core::wallpapers;
                        let mode = wallpapers::read_status().mode;
                        wallpapers::save_wallpaper(&path.to_string_lossy(), mode)
                    })
                    .await;
                    match set {
                        Ok(Ok(())) => Message::None,
                        Ok(Err(err)) => Message::DesktopPictureFailed(err),
                        Err(err) => Message::DesktopPictureFailed(err.to_string()),
                    }
                });
            }
            Message::DesktopPictureFailed(err) => {
                return self.ops.show_error(format!("Could not set the desktop picture: {err}"));
            }
            Message::OpenWith(id) => {
                let paths = self.tab().selected_paths();
                let cache = self.mime_apps.get();
                open::open_with(&cache, &id, &paths);
            }
            Message::Duplicate => {
                let tab = self.tab();
                if tab.location.is_trash() {
                    return Task::none();
                }
                let paths = tab.selected_paths();
                let pairs: Vec<(PathBuf, PathBuf)> = paths
                    .iter()
                    .filter_map(|from| {
                        ops::duplicate_path(from, |p| p.symlink_metadata().is_ok()).map(|to| (from.clone(), to))
                    })
                    .collect();
                if pairs.is_empty() {
                    return Task::none();
                }
                let to = pairs[0].1.parent().map(Path::to_path_buf).unwrap_or_default();
                return self.ops.copy_as(pairs, Operation::Copy { paths, to });
            }
            Message::Compress => {
                let tab = self.tab();
                let paths = tab.selected_paths();
                if tab.location.is_trash() || paths.is_empty() {
                    return Task::none();
                }
                let dir = match tab.location.path_opt() {
                    Some(dir) if !tab.showing_search() => dir.clone(),
                    _ => paths[0].parent().map(Path::to_path_buf).unwrap_or_default(),
                };
                if let Some(to) = ops::archive_path(&dir, &paths, |p| p.symlink_metadata().is_ok()) {
                    return self.ops.start(Operation::Compress {
                        paths,
                        to,
                        archive_type: cosmic_files::app::ArchiveType::Zip,
                        password: None,
                    });
                }
            }
            Message::MenuStay(message) => return self.update(*message),
            Message::BookmarkMenuHover(hover) => {
                if let Some(menu) = &mut self.bookmark_menu {
                    menu.hover = match hover {
                        menu_ui::Hover::Enter(row, _) => Some(row),
                        menu_ui::Hover::Exit => None,
                    };
                }
            }
            Message::MenuAction(action) => {
                self.menu = None;
                self.bookmark_menu = None;
                self.folder_menu_gen += 1;
                return self.update(*action);
            }
            Message::MenuClose => {
                self.menu = None;
                self.bookmark_menu = None;
                self.folder_menu_gen += 1;
            }
            Message::EmptyClick => {
                self.bookmark_menu = None;
                self.bookmark_rename = None;
                self.tab_mut().end_marquee();
                let commit = if self.tab().rename.is_some() {
                    self.update(Message::RenameSubmit)
                } else {
                    Task::none()
                };
                self.tab_mut().clear_selection();
                return commit;
            }
            Message::MarqueeStart(rect) => {
                self.menu = None;
                self.bookmark_menu = None;
                self.bookmark_rename = None;
                self.last_click = None;
                if let Some(ch) = &mut self.chooser {
                    ch.filter_menu_open = false;
                }
                self.tab_mut().start_marquee();
                self.apply_marquee_rect(rect);
            }
            Message::MarqueeMove(rect) => {
                self.apply_marquee_rect(rect);
            }
            Message::MarqueeAutoScroll(delta, rect) => {
                let eff = self.effective_layout();
                let content_w = self.content_w();
                let header_h = self.header_h();
                let tab = self.tab_mut();
                let total_h = view::rows(tab, &eff, content_w).height() + view::rows_inset(tab.view, header_h);
                let max_y = (total_h - tab.viewport_h).max(0.0);
                let new_y = (tab.scroll_y + delta).clamp(0.0, max_y);
                let moved = (new_y - tab.scroll_y).abs() >= 0.25;
                tab.scroll_y = new_y;
                self.zoom_hold = None;
                self.apply_marquee_rect(rect);
                if moved {
                    return Task::batch([view::scroll_task(new_y), self.request_thumbs()]);
                }
            }
            Message::MarqueeEnd => {
                self.tab_mut().end_marquee();
            }
            Message::MarqueeCancel => {
                self.tab_mut().cancel_marquee();
            }
            Message::Op(event) => {
                let op_failed = matches!(event, ops::Event::Error(..));
                let op_activity = matches!(
                    event,
                    ops::Event::Progress(..)
                        | ops::Event::Activity(..)
                        | ops::Event::ReplacePrompt(..)
                        | ops::Event::ReplaceAnswer(..)
                );
                let (task, done) = self.ops.update(event);
                if op_failed {
                    self.pending_rename = None;
                }
                if let Some(done) = done {
                    let has_remaining = self.ops.has_close_blocking_operations();
                    if !has_remaining {
                        self.ops.dismiss_close_while_busy();
                    }
                    let action = on_op_finished_close_action(
                        &mut self.close_mode,
                        has_remaining,
                        done.errored,
                    );
                    let stall_task = if self.close_mode == CloseMode::None {
                        self.close_stall.reset();
                        Task::none()
                    } else {
                        let sig = self.ops.close_blocking_progress_signature();
                        let threshold = self.close_stall_threshold();
                        self.close_stall
                            .note_activity(Instant::now(), sig)
                            .map(|g| schedule_close_stall_check(g, threshold))
                            .unwrap_or_else(Task::none)
                    };
                    self.sync_close_notice();
                    let rescan = self.rescan_affected(&done.affected, &done.selection.selected, done.began);
                    return match action {
                        CloseAction::CloseNow => Task::batch([task, rescan, self.close_window()]),
                        CloseAction::KeepOpen => Task::batch([task, stall_task, rescan]),
                    };
                }
                if op_activity && self.close_mode != CloseMode::None {
                    let sig = self.ops.close_blocking_progress_signature();
                    let threshold = self.close_stall_threshold();
                    let stall_task = self
                        .close_stall
                        .note_activity(Instant::now(), sig)
                        .map(|g| schedule_close_stall_check(g, threshold))
                        .unwrap_or_else(Task::none);
                    self.sync_close_notice();
                    return Task::batch([task, stall_task]);
                }
                return task;
            }
            Message::Dbus(event) => {
                match dbus_policy_for_close_mode(self.close_mode) {
                    DbusClosePolicy::SpawnNewWindow => {
                        let (targets, token) = dbus_event_targets(event);
                        if let Err(err) = spawn_new_window_with_token(
                            &targets,
                            self.explicit_layout,
                            token.as_deref(),
                        ) {
                            log::warn!("{err}");
                        }
                        return Task::none();
                    }
                    DbusClosePolicy::OpenHereAndCancelClose => {
                        if self.close_mode != CloseMode::None {
                            self.reset_close_state();
                        }
                    }
                }
                let placeholder = std::mem::take(&mut self.placeholder_tab)
                    && self.tabs.len() == 1
                    && !self.tabs[0].can_back()
                    && !self.tabs[0].can_forward();
                let mut tasks = Vec::new();
                let startup_id = match event {
                    dbus::Event::Open { targets, activation_token } => {
                        if targets.is_empty() {
                            tasks.push(self.new_tab(Location::Path(cosmic_files::home_dir()), Vec::new()));
                        } else {
                            for target in targets {
                                tasks.push(self.open_target(target));
                            }
                        }
                        Some(activation_token)
                    }
                    dbus::Event::ShowFolders { paths, startup_id } => {
                        for path in paths {
                            tasks.push(self.new_tab(Location::Path(path), Vec::new()));
                        }
                        Some(startup_id)
                    }
                    dbus::Event::ShowItems { paths, startup_id } => {
                        tasks.extend(self.show_items(paths));
                        Some(startup_id)
                    }
                    dbus::Event::ShowItemProperties { paths, startup_id } => {
                        // The items' folder, them selected, then their
                        // Properties once the folder is read (for items in
                        // several folders, the last folder's).
                        tasks.extend(self.show_items(paths));
                        self.properties_after_scan = Some(self.tab().id);
                        Some(startup_id)
                    }
                };
                if placeholder && self.tabs.len() > 1 {
                    remove_tab(&mut self.tabs, 0);
                    self.active = self.active.saturating_sub(1);
                    tasks.push(self.update_title());
                }
                // Raise the window. When a non-empty startup_id / xdg-activation
                // token is provided, libcosmic's Action::Activate unminimizes and
                // activates via xdg_activation_v1 on Wayland (or gain_focus on X11).
                // Without a token, Wayland compositors ignore window::gain_focus
                // (a no-op in iced_winit's Wayland backend), so this only raises on X11.
                if let Some(token) = startup_id.filter(|s| !s.is_empty()) {
                    tasks.push(Task::done(cosmic::Action::Cosmic(cosmic::app::Action::Activate(token))));
                } else if let Some(id) = self.core.main_window_id() {
                    tasks.push(window::minimize(id, false).chain(window::gain_focus(id)));
                }
                return Task::batch(tasks);
            }
            Message::SendToPhone => {
                let files: Vec<PathBuf> = self
                    .tab()
                    .selected_items()
                    .filter(|item| !item.metadata.is_dir())
                    .filter_map(|item| item.path_opt().cloned())
                    .filter(|path| path.is_file())
                    .collect();
                phone::send(&files);
            }
            Message::StarToggle(paths) => return self.toggle_starred(paths),
            Message::StarToggleSelected => {
                if !self.tab().is_other_locations() && (self.tab().is_starred() || !self.tab().location.is_trash()) {
                    let paths = self.tab().selected_paths();
                    return self.toggle_starred(paths);
                }
            }
            Message::Starred(event) => {
                let was_loaded = self.starred.is_loaded();
                let (changed, follow_up) = self.starred.update(event);
                if changed || !was_loaded {
                    tab::set_starred_for_sort(self.starred.paths_vec().into_iter().collect());
                }
                let mut tasks = vec![follow_up];
                if changed || !was_loaded {
                    tasks.push(self.rescan_starred_tabs());
                }
                return Task::batch(tasks);
            }
            Message::Watch(event) => match event {
                watch::Event::Ready(handle) => {
                    self.watcher.attach(handle, self.tabs.iter().flat_map(Tab::watched_dirs));
                }
                watch::Event::Changed(paths) => return self.rescan_watched(Some(&paths)),
                watch::Event::RescanAll => return self.rescan_watched(None),
            },
            Message::Drag => return self.core.drag(None),
            Message::Lights(event) => match self.lights.update(event) {
                Some(lume_ui::lights::Light::Close) => return self.request_close(),
                Some(lume_ui::lights::Light::Minimize) => lume_ui::lights::minimize(),
                Some(lume_ui::lights::Light::Zoom) => lume_ui::lights::zoom(),
                None => {}
            },
            Message::Chooser(ev) => return self.handle_chooser(ev),
            Message::WindowMenu => return lume_ui::shell::window::menu(self.core.main_window_id()),
            Message::ToggleMaximize => {
                if let Some(id) = self.core.main_window_id() {
                    return window::toggle_maximize(id);
                }
            }
            Message::Frame => self.prune(Instant::now()),
            Message::ThemeChanged => {
                look::changed();
                lume_ui::sidebar::reload();
            }
            Message::None => {}
        }
        Task::none()
    }

    /// The folder a typed relative path starts from.
    fn cwd(&self) -> PathBuf {
        if self.tab().is_virtual() {
            return cosmic_files::home_dir();
        }
        self.tab().location.path_opt().cloned().unwrap_or_else(cosmic_files::home_dir)
    }

    /// The path field in the header, holding `text`: all of it selected
    /// (Ctrl+L, a click) or the cursor at its end (`/`, `~` typed).
    fn open_path_edit(&mut self, text: String, select: bool) -> Task<Message> {
        let cwd = self.cwd();
        self.menu = None;
        self.bookmark_menu = None;
        self.bookmark_rename = None;
        let mut edit = pathbar::PathEdit::new(String::new());
        let request = edit.input(text, &cwd);
        let id = edit.id.clone();
        self.path_edit = Some(edit);
        let mut tasks = vec![
            widget::text_input::focus(id.clone()),
            if select { widget::text_input::select_all(id) } else { widget::text_input::move_cursor_to_end(id) },
        ];
        tasks.extend(request.map(list_task));
        Task::batch(tasks)
    }

    fn refresh_other(&mut self) -> Task<Message> {
        let refresh_gen = self.other.next_gen();
        let mounts = self.mounts.clone();
        let sizes = self.sizes;
        cosmic::task::future(async move {
            Message::OtherRefreshed(refresh_gen, other::scan(mounts, sizes).await)
        })
    }

    fn refresh_mount_usage(&self) -> Task<Message> {
        let paths: Vec<PathBuf> = self
            .mounts
            .values()
            .flat_map(|items| items.iter())
            .filter(|item| item.is_mounted())
            .filter_map(MounterItem::path)
            .collect();
        if paths.is_empty() {
            return Task::none();
        }
        cosmic::task::future(async move { Message::MountUsage(other::stat_paths(paths).await) })
    }

    fn scan_target_task(
        tab: u64,
        scan_gen: u64,
        target: ScanTarget,
        sizes: IconSizes,
        starred_paths: Vec<PathBuf>,
    ) -> Task<Message> {
        match target {
            ScanTarget::Location(location) => {
                cosmic::task::future(async move { Message::Scanned(tab::scan(tab, scan_gen, location, sizes).await) })
            }
            ScanTarget::Starred => cosmic::task::future(async move {
                Message::Scanned(tab::scan_starred(tab, scan_gen, starred_paths, sizes).await)
            }),
            ScanTarget::OtherLocations => Task::none(),
        }
    }

    fn scan_task(&mut self, (scan_gen, target): (u64, ScanTarget)) -> Task<Message> {
        match target {
            ScanTarget::OtherLocations => self.refresh_other(),
            target => Self::scan_target_task(self.tab().id, scan_gen, target, self.sizes, self.starred.paths_vec()),
        }
    }

    fn rescan_starred_tabs(&mut self) -> Task<Message> {
        let sizes = self.sizes;
        let paths = self.starred.paths_vec();
        let mut tasks = Vec::new();
        for tab in &mut self.tabs {
            if tab.is_starred() && !tab.showing_search() {
                let (scan_gen, target) = tab.rescan();
                tasks.push(Self::scan_target_task(tab.id, scan_gen, target, sizes, paths.clone()));
            }
        }
        Task::batch(tasks)
    }

    fn toggle_starred(&mut self, paths: Vec<PathBuf>) -> Task<Message> {
        let Some((star, changed, task)) = self.starred.toggle(paths) else {
            return Task::none();
        };
        let mut tasks = vec![task];
        if star {
            tasks.push(self.rescan_starred_tabs());
        } else {
            for tab in &mut self.tabs {
                tab.remove_paths(&changed);
            }
        }
        Task::batch(tasks)
    }

    fn folder_scan_tasks(&self, reqs: Vec<FolderScanReq>) -> Task<Message> {
        if reqs.is_empty() {
            return Task::none();
        }
        let sizes = self.sizes;
        Task::batch(
            reqs.into_iter()
                .map(|req| {
                    cosmic::task::future(async move { Message::FolderScanned(tab::scan_folder(req, sizes).await) })
                })
                .collect::<Vec<_>>(),
        )
    }

    fn sync_watcher(&mut self) {
        self.watcher.sync(self.tabs.iter().flat_map(Tab::watched_dirs));
    }

    /// Rescans watched tabs matching `paths`, or every watched tab (and its
    /// expanded tree folders via `sync_restored_expanded`) when `paths` is
    /// `None` after an inotify queue overflow (`RescanAll`).
    fn rescan_watched(&mut self, paths: Option<&[PathBuf]>) -> Task<Message> {
        let sizes = self.sizes;
        let mut tasks = Vec::new();
        for tab in &mut self.tabs {
            // A tab showing search results or a virtual view keeps its
            // state; folder changes do not rescan it.
            if tab.is_search_results || tab.is_virtual() {
                continue;
            }
            let root_hit = match paths {
                None => tab.location.path_opt().is_some(),
                Some(changed) => tab.location.path_opt().is_some_and(|dir| watch::affects_dir(changed, dir)),
            };
            if root_hit {
                let (scan_gen, target) = tab.rescan();
                tasks.push(Self::scan_target_task(tab.id, scan_gen, target, sizes, Vec::new()));
            } else if let Some(changed) = paths
                && tab.use_tree()
            {
                let affected: Vec<PathBuf> = tab
                    .expanded_dirs()
                    .filter(|dir| watch::affects_dir(changed, dir))
                    .map(Path::to_path_buf)
                    .collect();
                for dir in affected {
                    if let Some(req) = tab.rescan_folder(&dir) {
                        tasks.push(cosmic::task::future(async move {
                            Message::FolderScanned(tab::scan_folder(req, sizes).await)
                        }));
                    }
                }
            }
        }
        Task::batch(tasks)
    }

    fn toggle_expand(&mut self, folder: PathBuf) -> Task<Message> {
        self.menu = None;
        self.last_click = None;
        self.tab_mut().rename = None;
        match self.tab_mut().toggle_expand(&folder) {
            ToggleExpandOutcome::Expanded(req) => {
                self.sync_watcher();
                self.folder_scan_tasks(vec![req])
            }
            ToggleExpandOutcome::Collapsed => {
                self.sync_watcher();
                Task::none()
            }
            ToggleExpandOutcome::None => Task::none(),
        }
    }

    /// What the operation that `began` then made is chosen once listed, unless
    /// the person chose since: the next Delete is of what they chose.
    fn rescan_affected(&mut self, affected: &ops::Affected, selected: &[PathBuf], began: Instant) -> Task<Message> {
        let sizes = self.sizes;
        let starred_paths = self.starred.paths_vec();
        let mut tasks = Vec::new();
        for tab in &mut self.tabs {
            if tab.is_other_locations() {
                continue;
            }
            if tab.is_starred() {
                let touches_starred = !tab.showing_search()
                    && (affected.trash
                        || tab.items.iter().any(|item| {
                            item.path_opt()
                                .and_then(|p| p.parent())
                                .is_some_and(|parent| affected.contains_dir(parent))
                        }));
                if touches_starred {
                    let (scan_gen, target) = tab.rescan();
                    tasks.push(Self::scan_target_task(tab.id, scan_gen, target, sizes, starred_paths.clone()));
                }
                continue;
            }
            let root_hit = affected.matches(&tab.location);
            let expanded_hits: Vec<PathBuf> = if !root_hit && tab.use_tree() {
                tab.expanded_dirs()
                    .filter(|dir| affected.contains_dir(dir))
                    .map(Path::to_path_buf)
                    .collect()
            } else {
                Vec::new()
            };
            if !root_hit && expanded_hits.is_empty() {
                continue;
            }
            if !selected.is_empty() && !tab.chose_since(began) {
                let mut tab_dirs = std::collections::HashSet::new();
                if let Some(dir) = tab.location.path_opt() {
                    tab_dirs.insert(ops::normalize_dir(dir));
                }
                for dir in tab.expanded_dirs() {
                    tab_dirs.insert(ops::normalize_dir(dir));
                }
                let matching: Vec<PathBuf> = selected
                    .iter()
                    .filter(|p| {
                        p.parent()
                            .is_some_and(|parent| tab_dirs.contains(&ops::normalize_dir(parent)))
                    })
                    .cloned()
                    .collect();
                if !matching.is_empty() {
                    tab.select_after_scan = matching;
                }
            }
            if root_hit {
                let (scan_gen, target) = tab.rescan();
                tasks.push(Self::scan_target_task(tab.id, scan_gen, target, sizes, Vec::new()));
            } else {
                for dir in expanded_hits {
                    if let Some(req) = tab.rescan_folder(&dir) {
                        tasks.push(cosmic::task::future(async move {
                            Message::FolderScanned(tab::scan_folder(req, sizes).await)
                        }));
                    }
                }
            }
        }
        Task::batch(tasks)
    }

    fn refresh_places(&mut self) {
        self.sections =
            places::sections(places::trash_has_items(), &self.bookmarks, &self.mounts, &self.mount_usage);
    }

    fn update_title(&mut self) -> Task<Message> {
        let title = match &self.chooser {
            Some(ch) => ch.title(),
            None => self.tab().title.clone(),
        };
        match self.core.main_window_id() {
            Some(id) => self.set_window_title(title, id),
            None => Task::none(),
        }
    }

    fn active_chooser_filter(&self) -> Option<tab::ChooserFilter> {
        let ch = self.chooser.as_ref()?;
        Some(tab::ChooserFilter {
            directory_only: ch.is_directory_mode(),
            filter: ch.active_filter.and_then(|i| ch.req.filters.get(i).cloned()),
        })
    }

    fn sync_chooser_filter(&mut self) -> Task<Message> {
        let cf = self.active_chooser_filter();
        for tab in &mut self.tabs {
            tab.chooser_filter = cf.clone();
            tab.refilter();
        }
        self.request_thumbs()
    }

    fn close_window(&self) -> Task<Message> {
        gsettings::flush_pending_writes(CLOSE_SETTINGS_FLUSH_TIMEOUT);
        match self.core.main_window_id() {
            Some(id) => window::close(id).chain(iced::exit()),
            None => iced::exit(),
        }
    }

    fn close_stall_threshold(&self) -> Duration {
        if self.ops.has_slow_phase_operation() {
            CLOSE_STALL_SLOW_THRESHOLD
        } else {
            CLOSE_STALL_THRESHOLD
        }
    }

    fn sync_close_notice(&mut self) {
        let stalled = self.close_stall.stalled;
        let notice = match self.close_mode {
            CloseMode::None => ops::CloseNotice::None,
            CloseMode::WaitForFinish => ops::CloseNotice::WaitForFinish { stalled },
            CloseMode::CancellingToClose => ops::CloseNotice::Cancelling { stalled },
        };
        self.ops.set_close_notice(notice);
    }

    fn reset_close_state(&mut self) {
        self.close_mode = CloseMode::None;
        self.close_stall.reset();
        self.sync_close_notice();
    }

    fn begin_deferred_close(&mut self, mode: CloseMode) -> Task<Message> {
        self.close_mode = mode;
        let sig = self.ops.close_blocking_progress_signature();
        let generation = self.close_stall.start(Instant::now(), sig);
        self.sync_close_notice();
        schedule_close_stall_check(generation, self.close_stall_threshold())
    }

    /// Handles a user-initiated close request (window close button, WM close,
    /// closing the last tab, Ctrl+W, Ctrl+Q): closes immediately when idle,
    /// or asks before closing while file operations are running.
    fn request_close(&mut self) -> Task<Message> {
        if let Some(ch) = &mut self.chooser {
            ch.finish_cancel();
            return self.close_window();
        }
        if !self.ops.has_close_blocking_operations() {
            self.reset_close_state();
            return self.close_window();
        }
        if self.close_mode == CloseMode::CancellingToClose {
            // Already cancelling/restoring; keep waiting so rollback or source
            // cleanup cannot be interrupted. If I/O genuinely stalls, the footer
            // exposes an explicit "Close Anyway" button.
            return Task::none();
        }
        self.ops.open_close_while_busy();
        Task::none()
    }

    fn handle_popup_closed(&mut self, id: window::Id) -> Task<Message> {
        if self.submenu_popup.is_some_and(|(_, sid)| sid == id) {
            self.submenu_popup = None;
            if let Some(m) = &mut self.menu {
                m.sub = None;
                m.sub_hover = None;
            }
        } else if self.menu_popup == Some(id) {
            self.menu_popup = None;
            let sub_close = self
                .submenu_popup
                .take()
                .map(|(_, sid)| cosmic::iced::platform_specific::shell::commands::popup::destroy_popup(sid))
                .unwrap_or_else(Task::none);
            self.menu = None;
            self.bookmark_menu = None;
            self.folder_menu_gen += 1;
            return sub_close;
        }
        Task::none()
    }

    fn chooser_can_confirm(&self) -> bool {
        let Some(ch) = &self.chooser else {
            return false;
        };
        let tab = self.tab();
        match ch.req.kind {
            chooser::ChooserKind::OpenFile if ch.req.directory => {
                tab.selected_items().any(|i| i.metadata.is_dir() && i.path_opt().is_some())
                    || tab.location.path_opt().is_some()
            }
            chooser::ChooserKind::OpenFile => {
                tab.selected_items().any(|i| i.path_opt().is_some())
            }
            chooser::ChooserKind::SaveFiles => {
                tab.selected_items().any(|i| i.metadata.is_dir() && i.path_opt().is_some())
                    || tab.location.path_opt().is_some()
            }
            chooser::ChooserKind::SaveFile => {
                let name = ch.save_name.trim();
                !name.is_empty() && (Path::new(name).is_absolute() || tab.location.path_opt().is_some())
            }
        }
    }

    fn handle_chooser(&mut self, ev: chooser::Event) -> Task<Message> {
        match ev {
            chooser::Event::SaveNameInput(text) => {
                if let Some(ch) = &mut self.chooser {
                    ch.save_name = text;
                }
                Task::none()
            }
            chooser::Event::Cancel => {
                if let Some(ch) = &mut self.chooser {
                    ch.finish_cancel();
                }
                self.close_window()
            }
            chooser::Event::Confirm => self.chooser_confirm(),
            chooser::Event::OverwriteCancel => {
                if let Some(ch) = &mut self.chooser {
                    ch.overwrite_confirm = None;
                }
                Task::none()
            }
            chooser::Event::OverwriteConfirm => {
                let target = self.chooser.as_mut().and_then(|ch| ch.overwrite_confirm.take());
                if let Some(path) = target
                    && let Some(ch) = &mut self.chooser
                {
                    ch.finish_accept(vec![path]);
                    return self.close_window();
                }
                Task::none()
            }
            chooser::Event::ToggleFilterMenu => {
                if let Some(ch) = &mut self.chooser {
                    ch.filter_menu_open = !ch.filter_menu_open;
                    return if ch.filter_menu_open { lume_ui::shell::focus::let_go() } else { ch.after_filter_menu() };
                }
                Task::none()
            }
            chooser::Event::SelectFilter(idx) => {
                if let Some(ch) = &mut self.chooser {
                    ch.active_filter = idx;
                    ch.filter_menu_open = false;
                }
                let back = self.chooser.as_ref().map_or_else(Task::none, chooser::ChooserState::after_filter_menu);
                Task::batch([back, self.sync_chooser_filter()])
            }
            chooser::Event::ToggleChoiceBool(idx, on) => {
                if let Some(ch) = &mut self.chooser
                    && let Some(choice) = ch.choices.get_mut(idx)
                {
                    choice.selected = if on { "true".into() } else { "false".into() };
                }
                Task::none()
            }
            chooser::Event::CycleChoice(idx) => {
                if let Some(ch) = &mut self.chooser
                    && let Some(choice) = ch.choices.get_mut(idx)
                    && !choice.options.is_empty()
                {
                    let cur = choice
                        .options
                        .iter()
                        .position(|(id, _)| *id == choice.selected)
                        .unwrap_or(0);
                    let next = (cur + 1) % choice.options.len();
                    choice.selected = choice.options[next].0.clone();
                }
                Task::none()
            }
        }
    }

    fn chooser_confirm(&mut self) -> Task<Message> {
        let Some(kind) = self.chooser.as_ref().map(|c| c.req.kind) else {
            return Task::none();
        };
        let directory = self.chooser.as_ref().is_some_and(|c| c.req.directory);
        let multiple = self.chooser.as_ref().is_some_and(chooser::ChooserState::allow_multiple);
        if let Some(ch) = &mut self.chooser {
            ch.filter_menu_open = false;
        }

        match kind {
            chooser::ChooserKind::OpenFile if !directory => {
                let mut files: Vec<PathBuf> = Vec::new();
                let mut dirs: Vec<Location> = Vec::new();
                for item in self.tab().selected_items() {
                    if item.metadata.is_dir() {
                        if let Some(loc) = item.location_opt.clone() {
                            dirs.push(loc);
                        }
                    } else if let Some(path) = item.path_opt() {
                        files.push(path.clone());
                    }
                }
                if files.is_empty() && dirs.len() == 1 {
                    let scan = self.tab_mut().go(dirs.remove(0));
                    return self.after_nav(scan);
                }
                if !files.is_empty() {
                    if !multiple {
                        files.truncate(1);
                    }
                    if let Some(ch) = &mut self.chooser {
                        ch.finish_accept(files);
                    }
                    return self.close_window();
                }
                Task::none()
            }
            chooser::ChooserKind::OpenFile => {
                let mut dirs: Vec<PathBuf> = self
                    .tab()
                    .selected_items()
                    .filter(|i| i.metadata.is_dir())
                    .filter_map(|i| i.path_opt().cloned())
                    .collect();
                if dirs.is_empty() {
                    if let Some(cur) = self.tab().location.path_opt().cloned() {
                        dirs.push(cur);
                    }
                } else if !multiple {
                    dirs.truncate(1);
                }
                if !dirs.is_empty() {
                    if let Some(ch) = &mut self.chooser {
                        ch.finish_accept(dirs);
                    }
                    return self.close_window();
                }
                Task::none()
            }
            chooser::ChooserKind::SaveFiles => {
                let selected_dir = self
                    .tab()
                    .selected_items()
                    .find(|i| i.metadata.is_dir())
                    .and_then(|i| i.path_opt().cloned());
                let target_dir = selected_dir.or_else(|| self.tab().location.path_opt().cloned());
                if let Some(dir) = target_dir {
                    if let Some(ch) = &mut self.chooser {
                        let paths = ch.resolve_save_files_paths(&dir);
                        ch.finish_accept(paths);
                    }
                    return self.close_window();
                }
                Task::none()
            }
            chooser::ChooserKind::SaveFile => {
                let raw = self
                    .chooser
                    .as_ref()
                    .map(|c| c.save_name.trim().to_string())
                    .unwrap_or_default();
                if raw.is_empty() {
                    return Task::none();
                }
                let raw_path = PathBuf::from(&raw);
                let target = if raw_path.is_absolute() {
                    raw_path
                } else if let Some(dir) = self.tab().location.path_opt() {
                    dir.join(raw_path)
                } else {
                    return Task::none();
                };
                if target.is_dir() {
                    let scan = self.tab_mut().go(Location::Path(target));
                    return self.after_nav(scan);
                }
                if target.exists() {
                    if let Some(ch) = &mut self.chooser {
                        ch.overwrite_confirm = Some(target);
                    }
                    return Task::none();
                }
                if let Some(ch) = &mut self.chooser {
                    ch.finish_accept(vec![target]);
                }
                self.close_window()
            }
        }
    }

    /// Navigation done: rescan, retitle, back to the top (the scrollable is
    /// the tab's, it would keep the previous folder's offset).
    fn after_nav(&mut self, scan: (u64, ScanTarget)) -> Task<Message> {
        self.path_edit = None;
        self.menu = None;
        self.bookmark_menu = None;
        self.bookmark_rename = None;
        self.pending_rename = None;
        self.sync_watcher();
        let top = view::scroll_task(0.0);
        let scan_task = self.scan_task(scan);
        let tab = self.tab_mut();
        tab.folder_columns = None;
        // Recent and the trash sort as Nautilus does there; a folder takes
        // the default until its metadata says otherwise.
        let default_sort = match view::place_of(tab) {
            viewprefs::Place::Recent => viewprefs::SortSpec { by: viewprefs::SortBy::Recency, ascending: false, ..self.prefs.sort },
            viewprefs::Place::Trash => viewprefs::SortSpec { by: viewprefs::SortBy::TrashedOn, ascending: false, ..self.prefs.sort },
            _ => self.prefs.sort,
        };
        let tab = self.tab_mut();
        if tab.sort != default_sort {
            tab.set_sort(default_sort);
        }
        Task::batch([scan_task, self.update_title(), top, self.folder_meta_task()])
    }

    fn start_rename_selected(&mut self) -> Task<Message> {
        if self.tab().is_other_locations() || self.tab().location.is_trash() || self.tab().selected.len() != 1 {
            return Task::none();
        }
        let target = self.tab().selected_items().next().and_then(|item| {
            Some((item.path_opt()?.clone(), item.name.clone(), item.metadata.is_dir()))
        });
        let Some((from, name, is_dir)) = target else {
            return Task::none();
        };
        let id = widget::Id::unique();
        let select = if !is_dir && name.rfind('.').is_some_and(|i| i > 0) {
            widget::text_input::select_until_last(id.clone(), &name, '.')
        } else {
            widget::text_input::select_all(id.clone())
        };
        self.tab_mut().rename = Some(tab::Rename { from, text: name, id: id.clone(), opened: Instant::now() });
        Task::batch([widget::text_input::focus(id), select])
    }

    fn open_folder_properties(&mut self) -> Task<Message> {
        if self.tab().is_starred() || self.tab().is_other_locations() || self.tab().showing_search() {
            return Task::none();
        }
        if self.tab().location.is_trash() {
            let (props, task) = properties::Properties::for_trash(self.tab().items.len());
            self.ops.open_properties(props);
            return task;
        }
        let Some(dir) = self.tab().location.path_opt().cloned() else {
            return Task::none();
        };
        let (props, task) = properties::Properties::for_folder(dir);
        self.ops.open_properties(props);
        task
    }

    /// One tab per folder of `paths`, each with its items selected (hidden
    /// ones shown when asked for).
    fn show_items(&mut self, paths: Vec<PathBuf>) -> Vec<Task<Message>> {
        let mut tasks = Vec::new();
        for (parent, select) in dbus::group_by_parent(paths) {
            let has_hidden =
                select.iter().any(|p| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with('.')));
            tasks.push(self.new_tab(Location::Path(parent), select));
            if has_hidden {
                self.tab_mut().show_hidden = true;
            }
        }
        tasks
    }

    fn open_selected_properties(&mut self) -> Task<Message> {
        let selected: Vec<&cosmic_files::item::Item> = self.tab().selected_items().collect();
        let Some((props, task)) = properties::Properties::for_items(&selected) else {
            return Task::none();
        };
        self.ops.open_properties(props);
        task
    }

    fn new_tab(&mut self, location: Location, select: Vec<PathBuf>) -> Task<Message> {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let mut tab = Tab::new(id, location.clone(), self.layout.default_view);
        tab.show_hidden = self.prefs.show_hidden;
        tab.sort = self.prefs.sort;
        tab.group = self.prefs.group;
        tab.tree_pref = self.prefs.tree;
        tab.chooser_filter = self.active_chooser_filter();
        let scan = tab.go(location);
        tab.select_after_scan = select;
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.after_nav(scan)
    }

    fn new_starred_tab(&mut self) -> Task<Message> {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let mut tab = Tab::new_starred(id, self.layout.default_view);
        tab.show_hidden = self.prefs.show_hidden;
        tab.sort = self.prefs.sort;
        tab.group = self.prefs.group;
        tab.tree_pref = self.prefs.tree;
        tab.chooser_filter = self.active_chooser_filter();
        let scan = tab.rescan();
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.after_nav(scan)
    }

    fn new_other_locations_tab(&mut self) -> Task<Message> {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let mut tab = Tab::new_other_locations(id, self.layout.default_view);
        let scan = tab.rescan();
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
        self.after_nav(scan)
    }

    /// Opens what the command line or another instance names: a path, a
    /// place of Nautilus's, or a server (Other Locations, connecting).
    fn open_target(&mut self, target: target::Target) -> Task<Message> {
        use target::Target;
        match target {
            Target::Path(path) => self.open_path(path),
            Target::Trash => self.new_tab(Location::Trash, Vec::new()),
            Target::Recent => self.new_tab(Location::Recents, Vec::new()),
            Target::Starred => self.new_starred_tab(),
            Target::Network => self.new_other_locations_tab(),
            Target::Server(uri) => {
                let tab = self.new_other_locations_tab();
                self.other.server_input = uri;
                Task::batch([tab, self.update(Message::ConnectServerSubmit)])
            }
        }
    }

    /// Opens a path from outside (arguments, FileManager1): a folder in a
    /// tab, a file in its folder, selected.
    fn open_path(&mut self, path: PathBuf) -> Task<Message> {
        if path.is_dir() {
            self.new_tab(Location::Path(path), Vec::new())
        } else {
            let parent = path.parent().map(PathBuf::from).unwrap_or_else(cosmic_files::home_dir);
            self.new_tab(Location::Path(parent), vec![path])
        }
    }

    /// Effective layout with the per-view zoom levels applied. Every place that
    /// depends on icon sizes or row heights reads this.
    fn effective_layout(&self) -> Layout {
        let target = self.layout.with_zoom(self.prefs.zoom_list, self.prefs.zoom_grid);
        let mut layout = match &self.zoom_from {
            Some((from, start)) => {
                let p = anim::Tween::at(*start, 0.0, 1.0, anim::BASE, anim::ease::out_cubic).value(self.clock);
                target.zooming_from(from, p)
            }
            None => target,
        };
        let tab = self.tab();
        layout.folder_under = tab.showing_search()
            && self.columns_for(tab).folder_goes(view::columns_room(tab, &layout, self.content_w()));
        layout
    }

    /// The columns `tab` shows: its folder's own, or the defaults (with
    /// this session's widths either way).
    fn columns_for(&self, tab: &Tab) -> viewprefs::Columns {
        self.prefs.columns_of(tab)
    }

    /// Keeps the native Wayland `xdg_popup` surfaces (main menu + optional
    /// nested cascade submenu) in sync with `self.menu` / `self.bookmark_menu`.
    fn sync_menus(&mut self, before: Option<menu::ContextMenu>, bookmark_before: Option<places::BookmarkMenu>) -> Task<Message> {
        use cosmic::cctk::sctk::reexports::protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
        use cosmic::iced::platform_specific::runtime::wayland::popup::{SctkPopupSettings, SctkPositioner};
        use cosmic::iced::platform_specific::shell::commands::popup::{destroy_popup, get_popup};

        let mut tasks: Vec<Task<Message>> = Vec::new();
        let main_same = match (before, self.menu) {
            (Some(b), Some(a)) => b.kind == a.kind && b.point == a.point,
            (None, None) => true,
            _ => false,
        };
        let bm_same = match (&bookmark_before, &self.bookmark_menu) {
            (Some(b), Some(a)) => b.path == a.path && b.point == a.point,
            (None, None) => true,
            _ => false,
        };
        let has_any = self.menu.is_some() || self.bookmark_menu.is_some();

        if !main_same || !bm_same || (has_any && self.menu_popup.is_none()) || (!has_any && self.menu_popup.is_some()) {
            if let Some((_, sid)) = self.submenu_popup.take() {
                tasks.push(destroy_popup(sid));
            }
            if let Some(pid) = self.menu_popup.take() {
                tasks.push(destroy_popup(pid));
            }
            if has_any
                && let Some(parent) = self.core.main_window_id()
            {
                let allow_new_window = self.chooser.is_none();
                let (w, h, anchor_rect, anchor, gravity, offset) = if let Some(m) = self.menu {
                    let built = menu::popup_main(
                        &m,
                        self.tab(),
                        &self.starred,
                        &self.bookmarks,
                        &self.open_with,
                        &self.prefs,
                        self.modifiers.alt(),
                        allow_new_window,
                        look::nevoa() && !self.bar_fit().views,
                    );
                    let w = built.width.round();
                    let h = built.height.round();
                    match m.kind {
                        menu::Kind::View => {
                            let right = self.view_menu_right().round() as i32;
                            let y = (if look::nevoa() { look::bar_h() } else { lume_ui::unified::STRIP_H } - 6.0).round() as i32;
                            (w, h, iced::Rectangle { x: right, y, width: 1, height: 1 }, Anchor::BottomRight, Gravity::BottomLeft, (0, 6))
                        }
                        menu::Kind::Folder => {
                            let right = self.folder_menu_right().round() as i32;
                            let y = (if look::nevoa() { look::bar_h() } else { lume_ui::unified::STRIP_H } - 6.0).round() as i32;
                            (w, h, iced::Rectangle { x: right, y, width: 1, height: 1 }, Anchor::BottomRight, Gravity::BottomLeft, (0, 6))
                        }
                        menu::Kind::Item | menu::Kind::Empty => {
                            let x = m.point.x.round() as i32;
                            let y = m.point.y.round() as i32;
                            (w, h, iced::Rectangle { x, y, width: 1, height: 1 }, Anchor::BottomRight, Gravity::BottomRight, (0, 0))
                        }
                    }
                } else if let Some(bm) = &self.bookmark_menu {
                    let (_, w, h) = places::bookmark_menu(bm, allow_new_window);
                    let x = bm.point.x.round() as i32;
                    let y = bm.point.y.round() as i32;
                    (w.round(), h.round(), iced::Rectangle { x, y, width: 1, height: 1 }, Anchor::BottomRight, Gravity::BottomRight, (0, 0))
                } else {
                    return Task::batch(tasks);
                };

                let popup_id = window::Id::unique();
                let positioner = SctkPositioner {
                    size: Some((w as u32, h as u32)),
                    size_limits: iced::Limits::NONE.min_width(w).max_width(w).min_height(h).max_height(h),
                    anchor_rect,
                    anchor,
                    gravity,
                    offset,
                    // Slide X/Y + Flip X/Y at monitor edges ONLY (free to overflow outside app window).
                    constraint_adjustment: 15,
                    reactive: true,
                };
                tasks.push(get_popup(SctkPopupSettings {
                    parent,
                    id: popup_id,
                    positioner,
                    parent_size: None,
                    grab: true,
                    close_with_children: true,
                    input_zone: None,
                }));
                self.menu_popup = Some(popup_id);
            }
        }

        // Keep optional nested cascade submenu `xdg_popup` synced with `self.menu.sub`.
        let desired_sub = self.menu.and_then(|m| m.sub);
        if self.submenu_popup.map(|(s, _)| s) != desired_sub {
            if let Some((_, old_sid)) = self.submenu_popup.take() {
                tasks.push(destroy_popup(old_sid));
            }
            if let (Some(sub), Some(parent_popup), Some(m)) = (desired_sub, self.menu_popup, self.menu) {
                let main_built = menu::popup_main(
                    &m,
                    self.tab(),
                    &self.starred,
                    &self.bookmarks,
                    &self.open_with,
                    &self.prefs,
                    self.modifiers.alt(),
                    self.chooser.is_none(),
                    look::nevoa() && !self.bar_fit().views,
                );
                let row_y = main_built.sub_row_y.unwrap_or(0.0).round() as i32;
                let main_w = main_built.width.round() as i32;
                let (_, sub_w, sub_h) = menu::popup_sub(sub, m.sub_hover, self.tab(), &self.templates, &self.open_with);
                let sub_w = sub_w.round();
                let sub_h = sub_h.round();
                let sub_id = window::Id::unique();
                let positioner = SctkPositioner {
                    size: Some((sub_w as u32, sub_h as u32)),
                    size_limits: iced::Limits::NONE
                        .min_width(sub_w)
                        .max_width(sub_w)
                        .min_height(sub_h)
                        .max_height(sub_h),
                    anchor_rect: iced::Rectangle {
                        x: 0,
                        y: row_y,
                        width: main_w.max(1),
                        height: menu_ui::metrics::ROW_H.round() as i32,
                    },
                    anchor: Anchor::TopRight,
                    gravity: Gravity::BottomRight,
                    offset: (4, 0),
                    // Flip X automatically puts submenu on the left near the right monitor edge.
                    constraint_adjustment: 15,
                    reactive: true,
                };
                tasks.push(get_popup(SctkPopupSettings {
                    parent: parent_popup,
                    id: sub_id,
                    positioner,
                    parent_size: None,
                    grab: false,
                    close_with_children: false,
                    input_zone: None,
                }));
                self.submenu_popup = Some((sub, sub_id));
            }
        }

        Task::batch(tasks)
    }

    /// Sorts the current folder (and, like Nautilus, keeps the sort in the
    /// folder's metadata).
    fn apply_sort(&mut self, sort: viewprefs::SortSpec) -> Task<Message> {
        let tab = self.tab_mut();
        tab.set_sort(sort);
        if view::place_of(tab) == viewprefs::Place::Folder
            && let Some(dir) = tab.location.path_opt().cloned()
        {
            gsettings::set_folder_sort(dir, sort.by.key(), !sort.ascending);
        }
        self.request_thumbs()
    }

    /// Nautilus's settings, read again after a change in either app.
    fn apply_settings(&mut self, s: &gsettings::Settings) -> Task<Message> {
        if follow_icon_theme(s) {
            self.refresh_places();
        }
        let before = self.prefs;
        let old_layout = self.effective_layout();
        self.prefs.update(s);
        // Hidden files go through their own path (search restarts, etc.).
        self.prefs.show_hidden = before.show_hidden;
        let mut tasks = Vec::new();
        if s.writes.is_none() || s.writes != gsettings::writes_settled() {
            // Read while a write of ours was on its way: it may be of before
            // the zoom on screen. Once more when it has landed.
            (self.prefs.zoom_list, self.prefs.zoom_grid) = (before.zoom_list, before.zoom_grid);
            (self.prefs.trash_columns, self.prefs.recent_columns) = (before.trash_columns, before.recent_columns);
            tasks.push(cosmic::task::future(async {
                tokio::time::sleep(SETTINGS_RETRY).await;
                Message::SettingsChanged
            }));
        } else {
            // A level set in Nautilus: the size kept here is past.
            for (view, px) in [(View::List, s.list_px), (View::Grid, s.grid_px)] {
                let step = self.prefs.zoom(view);
                if px.is_some_and(|px| layout::step_of_px(view, px) != step) {
                    gsettings::keep_zoom(view, step);
                }
            }
        }
        if (self.prefs.zoom_list, self.prefs.zoom_grid) != (before.zoom_list, before.zoom_grid) {
            tasks.push(self.start_zoom(old_layout, None));
        }
        if self.prefs.tree != before.tree {
            let tree = self.prefs.tree;
            for tab in &mut self.tabs {
                tab.tree_pref = tree;
                if !tree {
                    tab.finish_tree_anims();
                }
                tab.refilter();
            }
            self.sync_watcher();
        }
        let columns = |p: &ViewPrefs| [p.columns, p.trash_columns, p.recent_columns];
        if columns(&self.prefs) != columns(&before) {
            self.read_shown_dates();
        }
        if s.show_hidden != self.tab().show_hidden {
            tasks.push(self.update(Message::ToggleHidden));
        }
        Task::batch(tasks)
    }

    /// Reads the folder's metadata after it opens (its sort and columns).
    fn folder_meta_task(&self) -> Task<Message> {
        let tab = self.tab();
        if view::place_of(tab) != viewprefs::Place::Folder {
            return Task::none();
        }
        let Some(dir) = tab.location.path_opt().cloned() else {
            return Task::none();
        };
        let (id, scan_gen) = (tab.id, tab.scan_gen);
        cosmic::task::future(async move {
            let meta = tokio::task::spawn_blocking(move || gsettings::folder_meta(&dir)).await.unwrap_or_default();
            Message::FolderMeta(id, scan_gen, meta)
        })
    }

    fn apply_folder_meta(&mut self, tab_id: u64, scan_gen: u64, meta: gsettings::FolderMeta) -> Task<Message> {
        let defaults = self.prefs.columns;
        let default_sort = self.prefs.sort;
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id && t.scan_gen == scan_gen) else {
            return Task::none();
        };
        tab.folder_columns = match (&meta.visible_columns, &meta.column_order) {
            (None, None) => None,
            (visible, order) => Some(viewprefs::Columns::from_names(
                visible.as_deref().unwrap_or(&defaults.visible_names(viewprefs::Place::Folder)),
                order.as_deref().unwrap_or(&defaults.order_names(viewprefs::Place::Folder)),
            )),
        };
        let mut sort = default_sort;
        if let Some(by) = meta.sort_by.as_deref().and_then(viewprefs::SortBy::from_key) {
            sort.by = by;
            sort.ascending = !meta.sort_reversed.unwrap_or(false);
        }
        if sort != tab.sort {
            tab.set_sort(sort);
        }
        if let Some(c) = tab.folder_columns {
            let (created, accessed) = tab.date_columns(c);
            tab.populate_extra_dates(created, accessed);
        }
        self.request_thumbs()
    }

    /// The dates of the columns each tab shows, where they were not read.
    fn read_shown_dates(&mut self) {
        let prefs = self.prefs;
        for tab in &mut self.tabs {
            let (created, accessed) = tab.date_columns(prefs.columns_of(tab));
            tab.populate_extra_dates(created, accessed);
        }
    }

    /// The Visible Columns dialog closed: its columns go to the folder or
    /// to Nautilus's defaults.
    fn apply_columns(&mut self, outcome: columns_dialog::Outcome) -> Task<Message> {
        use viewprefs::Place;
        match outcome {
            columns_dialog::Outcome::Place(place, cols) => {
                gsettings::keep_columns(place, &cols.visible_names(place), &cols.order_names(place));
                match place {
                    Place::Trash => self.prefs.trash_columns = cols,
                    _ => self.prefs.recent_columns = cols,
                }
            }
            columns_dialog::Outcome::Folder(dir, cols) => {
                gsettings::set_folder_columns(dir.clone(), Some((cols.visible_names(Place::Folder), cols.order_names(Place::Folder))));
                for tab in &mut self.tabs {
                    if tab.location.path_opt() == Some(&dir) {
                        tab.folder_columns = Some(cols);
                    }
                }
            }
            columns_dialog::Outcome::Defaults(cols, dir) => {
                self.prefs.columns = cols.with_widths_of(&self.prefs.columns);
                gsettings::set_columns(&cols.visible_names(Place::Folder), &cols.order_names(Place::Folder));
                if let Some(dir) = dir {
                    let had_own = self.tabs.iter().any(|t| t.location.path_opt() == Some(&dir) && t.folder_columns.is_some());
                    if had_own {
                        gsettings::set_folder_columns(dir.clone(), None);
                    }
                    for tab in &mut self.tabs {
                        if tab.location.path_opt() == Some(&dir) {
                            tab.folder_columns = None;
                        }
                    }
                }
            }
        }
        self.read_shown_dates();
        Task::none()
    }

    /// One step in or out (or none) at the pointer's place in the pane and
    /// the live scroll offset.
    fn zoom_at(&mut self, step: i8, at: Option<(Point, f32)>) -> Task<Message> {
        if step == 0 {
            return Task::none();
        }
        if let Some((_, scroll_y)) = at {
            self.tab_mut().scroll_y = scroll_y;
        }
        let view = self.tab().view;
        let next = self.prefs.zoom(view).saturating_add_signed(step);
        self.apply_zoom(view, next, at.map(|(at, _)| at))
    }

    /// Zooms `view` to `step`; `pointer`: where in the pane the wheel turned.
    fn apply_zoom(&mut self, view: View, step: u8, pointer: Option<Point>) -> Task<Message> {
        let prev = self.prefs.zoom(view);
        let next = step.min(Layout::max_zoom(view));
        if next == prev {
            return Task::none();
        }
        let from = self.effective_layout();
        self.prefs.set_zoom(view, next);
        // Nautilus hears of it when its nearest level changes.
        if layout::nautilus_level(view, next) == layout::nautilus_level(view, prev) {
            gsettings::keep_zoom(view, next);
        } else {
            gsettings::set_zoom(view, next);
        }
        self.start_zoom(from, pointer)
    }

    /// Rows and icons grow (or shrink) from `from` to the zoom in force. The
    /// item at `pointer` stays in place; without one, the selected one if it
    /// is on screen, else the first row.
    fn start_zoom(&mut self, from: Layout, pointer: Option<Point>) -> Task<Message> {
        let inset = self.header_h();
        let content_w = self.content_w();
        let last = self.zoom_hold.take();
        let tab = self.tab();
        // The next notch holds the same item, whatever slid under the
        // pointer meanwhile (the grid's columns change, the ends of the
        // listing stop it): zooming in and out ends where it began.
        let held = last.filter(|h| {
            h.scope == (tab.id, tab.scan_gen)
                && h.view == tab.view
                && tab.visible.get(h.hold.pos) == Some(&h.item)
                && (h.y - tab.scroll_y).abs() < 0.5
                && match (h.pointer, pointer) {
                    (Some(a), Some(b)) => a.distance(b) < 4.0,
                    (None, None) => h.cursor == tab.cursor,
                    _ => false,
                }
        });
        let hold = held.or_else(|| {
            let hold = match pointer {
                Some(at) => view::hold_at(tab, &from, content_w, inset, at),
                None => tab
                    .cursor
                    .filter(|pos| tab.selected.contains(pos))
                    .or_else(|| tab.selected.iter().copied().min())
                    .and_then(|pos| view::hold_item(tab, &from, content_w, inset, pos))
                    .or_else(|| view::hold_top(tab, &from, content_w, inset)),
            }?;
            let item = *tab.visible.get(hold.pos)?;
            Some(ZoomHold {
                hold,
                item,
                scope: (tab.id, tab.scan_gen),
                view: tab.view,
                pointer,
                cursor: tab.cursor,
                y: tab.scroll_y,
                live: true,
            })
        });
        self.zoom_hold = hold.map(|h| ZoomHold { live: true, ..h });
        self.zoom_from = Some((from, self.clock));
        self.zoom_pin.run = self.zoom_pin.run.wrapping_add(1);
        let target = self.layout.with_zoom(self.prefs.zoom_list, self.prefs.zoom_grid);
        self.sizes = icon_sizes(&target, self.scale);
        self.hold_zoom();
        self.request_thumbs()
    }

    /// The scroll that keeps the held item in place at this frame's sizes;
    /// after the zoom's last one, nothing holds any more.
    fn hold_zoom(&mut self) {
        let Some(h) = self.zoom_hold.filter(|h| h.live) else { return };
        let tab = self.tab();
        if h.scope != (tab.id, tab.scan_gen) || h.view != tab.view || tab.visible.get(h.hold.pos) != Some(&h.item) {
            self.zoom_hold = None;
            return;
        }
        let vh = if tab.viewport_h > 0.0 { tab.viewport_h } else { (self.window_h - lume_ui::tokens::HEADER_H).max(300.0) };
        let y = view::held_scroll(tab, &self.effective_layout(), self.content_w(), self.header_h(), vh, &h.hold);
        self.tab_mut().scroll_y = y;
        self.zoom_pin.step = self.zoom_pin.step.wrapping_add(1);
        self.zoom_pin.y = y;
        self.zoom_hold = Some(ZoomHold { y, live: self.zoom_from.is_some(), ..h });
    }

    /// Quick Look of `item`, its preview on its way.
    fn quick_look_at(&mut self, item: cosmic_files::item::Item) -> Task<Message> {
        let app = item.path_opt().and_then(|p| {
            let cache = self.mime_apps.get();
            open::apps_for(&cache, std::slice::from_ref(p)).into_iter().find(|a| a.default).map(|a| a.name)
        });
        let ql = quicklook::QuickLook::new(item, app);
        let task = ql.load();
        self.quick_look = Some(ql);
        task
    }

    /// Delete under Quick Look: of what is chosen, only the item shown goes,
    /// and not again while it is on its way.
    fn quick_look_delete(&mut self, permanently: bool) -> Task<Message> {
        let Some(path) = self.quick_look.as_ref().and_then(|ql| ql.path().cloned()) else { return Task::none() };
        let Ok(meta) = std::fs::symlink_metadata(&path) else { return Task::none() };
        if self.ops.is_deleting(&path) {
            return Task::none();
        }
        let tab = self.tab();
        let all: Vec<PathBuf> = (0..tab.visible.len()).filter_map(|pos| tab.path_at(pos)).collect();
        let chosen = tab.selected_paths();
        let among = if chosen.len() > 1 && chosen.contains(&path) { chosen } else { all };
        let Some(at) = among.iter().position(|p| *p == path) else { return Task::none() };
        // What is inside of it, listed under it in the tree, goes too.
        let near = among[at + 1..].iter().chain(among[..at].iter().rev());
        let next = near.filter(|p| !p.starts_with(&path)).cloned().collect();
        self.look_next = Some((path.clone(), next));
        if permanently || !matches!(FsKind::new(&meta), FsKind::Local) {
            self.ops.open_permanently_delete(Box::new([path]))
        } else {
            self.ops.start(Operation::Delete { paths: vec![path] })
        }
    }

    /// What Quick Look shows was deleted from it and is off the disk: it goes
    /// on to the next one, or closes after the last. A delete that failed, or
    /// was given up, leaves it where it is.
    fn quick_look_past_the_gone(&mut self) -> Option<Task<Message>> {
        let (gone, _) = self.look_next.as_ref()?;
        if self.quick_look.as_ref().and_then(|ql| ql.path()) != Some(gone) {
            self.look_next = None;
            return None;
        }
        if self.ops.is_deleting(gone) {
            // Listed anew before the operation ends: it waits where it is.
            let listed = self.tab().items.iter().any(|item| item.path_opt() == Some(gone));
            return (!listed).then(Task::none);
        }
        if self.ops.has_dialog() {
            return None;
        }
        if std::fs::symlink_metadata(gone).is_ok() {
            self.look_next = None;
            return None;
        }
        let (_, next) = self.look_next.take()?;
        let tab = self.tab();
        let places: HashMap<PathBuf, usize> =
            (0..tab.visible.len()).filter_map(|pos| Some((tab.path_at(pos)?, pos))).collect();
        let Some(pos) = next.iter().find_map(|path| places.get(path).copied()) else {
            self.quick_look = None;
            return Some(Task::none());
        };
        let item = tab.item_at(pos)?.clone();
        let tab = self.tab_mut();
        if tab.selected.contains(&pos) {
            tab.put_cursor(pos);
        } else {
            tab.click(pos, false, false);
        }
        Some(Task::batch([self.reveal_cursor(), self.quick_look_at(item)]))
    }

    /// Quick Look open, the keyboard cursor moved: it follows.
    fn quick_look_follow(&mut self) -> Task<Message> {
        if let Some(task) = self.quick_look_past_the_gone() {
            return task;
        }
        let Some(ql) = &self.quick_look else { return Task::none() };
        let tab = self.tab();
        let Some(item) = tab.cursor.and_then(|p| tab.item_at(p)) else { return Task::none() };
        if item.path_opt() == ql.path() {
            return Task::none();
        }
        let item = item.clone();
        self.quick_look_at(item)
    }

    /// Grouping by Application: the default app of each type the listing
    /// shows that the groups do not know yet, then the listing regrouped.
    /// Checked once per listing.
    fn learn_default_apps(&mut self) {
        let tab = self.tab();
        if tab.group != groups::GroupBy::Application {
            return;
        }
        let seen = (tab.id, tab.scan_gen, tab.items.len());
        if self.apps_learned == Some(seen) {
            return;
        }
        let unknown = groups::unknown_types(tab.items.iter());
        self.apps_learned = Some(seen);
        if unknown.is_empty() {
            return;
        }
        let cache = self.mime_apps.get();
        groups::learn_default_apps(unknown.into_iter().map(|essence| {
            let name = essence
                .parse::<cosmic_files::mime_app::Mime>()
                .ok()
                .and_then(|mime| {
                    let apps = cache.get(&mime);
                    apps.iter().find(|a| a.is_default(&mime)).or(apps.first()).map(|a| a.name.clone())
                })
                .unwrap_or_default();
            (essence, name)
        }));
        self.tab_mut().refilter();
    }

    /// The columns of the tab shown, as they are drawn.
    fn columns_seen(&self) -> viewprefs::Columns {
        view::fitted_columns(self.tab(), self.columns_for(self.tab()), &self.effective_layout(), self.content_w())
    }

    fn content_w(&self) -> f32 {
        (self.window_w - self.content_x()).max(1.0)
    }

    fn header_h(&self) -> f32 {
        let mut h = look::over_items();
        if self.tabs.len() > 1 {
            h += look::tabs_h();
        }
        h
    }

    /// Files dropped onto a folder (or the Trash): copied, moved or linked
    /// there as `dnd::plan` decides, off the UI's thread (it reads the disk,
    /// which may be slow: a network mount).
    fn drop_files(&mut self, to: dnd::DropTo, dropped: dnd::Dropped, action: cosmic::iced::clipboard::dnd::DndAction) -> Task<Message> {
        if self.ops.is_cancelling_to_close() {
            return self.ops.refuse_while_cancelling();
        }
        cosmic::task::future(async move {
            let plan = tokio::task::spawn_blocking(move || dnd::plan(&to, dropped, action)).await.ok().flatten();
            Message::DropPlanned(plan)
        })
    }

    fn run_drop(&mut self, plan: Option<dnd::Plan>) -> Task<Message> {
        if self.ops.is_cancelling_to_close() {
            return self.ops.refuse_while_cancelling();
        }
        match plan {
            None => Task::none(),
            Some(dnd::Plan::Op(op)) => self.ops.start(op),
            Some(dnd::Plan::Link { paths, to }) => cosmic::task::future(async move {
                let dir = to.clone();
                let failed = tokio::task::spawn_blocking(move || make_links(&paths, &dir))
                    .await
                    .unwrap_or_else(|err| vec![err.to_string()]);
                Message::DropLinked(to, failed)
            }),
        }
    }

    /// What this window heard of the keys no longer holds.
    fn forget_modifiers(&mut self) {
        self.modifiers = Modifiers::empty();
        self.wheel_zoom_acc = 0.0;
        dnd::set_modifiers(false, false);
    }

    fn set_drop_hover(&mut self, hover: Option<DropHover>) {
        if self.drop_hover != hover {
            self.drop_hover = hover;
            self.drop_hover_gen = self.drop_hover_gen.wrapping_add(1);
        }
    }

    fn apply_marquee_rect(&mut self, rect: iced::Rectangle) {
        let eff = self.effective_layout();
        let content_w = self.content_w();
        let header_h = self.header_h();
        let ctrl = self.modifiers.control();
        let shift = self.modifiers.shift();
        let hit = view::items_in_rect(self.tab(), &eff, content_w, header_h, rect);
        self.tab_mut().move_marquee(&hit, ctrl, shift);
    }

    fn columns(&self) -> usize {
        let eff = self.effective_layout();
        match self.tab().view {
            View::List => 1,
            View::Grid => view::grid_columns(&eff, self.content_w()),
        }
    }

    fn request_thumbs(&mut self) -> Task<Message> {
        let content_w = self.content_w();
        let layout = self.effective_layout();
        let scale = self.scale;
        let fallback_vh = (self.window_h - lume_ui::tokens::HEADER_H).max(300.0);
        thumbs::request_visible(self.tab_mut(), &layout, content_w, fallback_vh, scale)
    }

    /// Scrolls so the keyboard cursor is in view.
    fn reveal_cursor(&mut self) -> Task<Message> {
        let eff = self.effective_layout();
        let content_w = self.content_w();
        let cols = self.columns();
        // In sight is also clear of what says what is selected.
        let inset = view::rows_inset(self.tab().view, self.header_h()) + view::selection_clear();
        let clear = look::nevoa().then(view::melts);
        let tab = self.tab_mut();
        let Some(cursor) = tab.cursor else { return Task::none() };
        let row = match tab.view {
            // The list's rows are its positions (view::rows places them).
            View::List => cursor,
            View::Grid => tab.grid_row_starts(cols).partition_point(|&s| s <= cursor).saturating_sub(1),
        };
        match tab.scroll_for_row(row, &view::rows(tab, &eff, content_w), inset, clear) {
            Some(y) => {
                tab.scroll_y = y;
                self.zoom_hold = None;
                Task::batch([view::scroll_task(y), self.request_thumbs()])
            }
            None => Task::none(),
        }
    }

    /// Opens what is selected: one folder → go there; several → one tab
    /// each; files → their default apps (or confirms in chooser mode).
    fn activate(&mut self) -> Task<Message> {
        if self.tab().is_other_locations() && !self.tab().showing_search() {
            return Task::none();
        }
        if !self.tab().is_starred() && self.tab().location.is_trash() {
            return Task::none();
        }
        if self.chooser.is_some() {
            let mut folders = Vec::new();
            let mut files = Vec::new();
            for item in self.tab().selected_items() {
                if item.metadata.is_dir() {
                    if let Some(location) = item.location_opt.clone() {
                        folders.push(location);
                    }
                } else if let Some(path) = item.path_opt() {
                    files.push((path.clone(), item.name.clone()));
                }
            }
            // Double-click / Enter on a single folder navigates into it in all chooser modes.
            if folders.len() == 1 && files.is_empty() {
                let scan = self.tab_mut().go(folders.remove(0));
                return self.after_nav(scan);
            }
            if !files.is_empty() {
                if let Some(ch) = &mut self.chooser
                    && ch.is_save_file()
                {
                    ch.save_name = files[0].1.clone();
                }
                return self.chooser_confirm();
            }
            return Task::none();
        }
        let mut folders = Vec::new();
        let mut files = Vec::new();
        for item in self.tab().selected_items() {
            if item.metadata.is_dir() {
                if let Some(location) = item.location_opt.clone() {
                    folders.push(location);
                }
            } else if let Some(path) = item.path_opt() {
                files.push(path.clone());
            }
        }
        if !files.is_empty() {
            let cache = self.mime_apps.get();
            open::open(&cache, &files);
        }
        match folders.len() {
            0 => Task::none(),
            1 if files.is_empty() => {
                let scan = self.tab_mut().go(folders.remove(0));
                self.after_nav(scan)
            }
            _ => Task::batch(folders.into_iter().map(|l| self.new_tab(l, Vec::new())).collect::<Vec<_>>()),
        }
    }

    /// The rows of the menu that is open.
    fn menu_rows<'a>(&self, menu: &menu::ContextMenu) -> Vec<menu_ui::Row<'a>> {
        menu::main_rows(
            menu,
            self.tab(),
            &self.starred,
            &self.bookmarks,
            &self.open_with,
            &self.prefs,
            self.modifiers.alt(),
            self.chooser.is_none(),
            look::nevoa() && !self.bar_fit().views,
        )
    }

    /// The arrows, Home and End go about the menu that is open, Enter and Space
    /// choose, and Right and Left go into the submenu and out. None: the key is
    /// none of these.
    fn on_menu_key(&mut self, key: &Key) -> Option<Task<Message>> {
        use menu_ui::{Row, Step};
        let step = match key.as_ref() {
            Key::Named(Named::ArrowDown) => Some(Step::Down),
            Key::Named(Named::ArrowUp) => Some(Step::Up),
            Key::Named(Named::Home) => Some(Step::First),
            Key::Named(Named::End) => Some(Step::Last),
            _ => None,
        };
        let chooses = matches!(key.as_ref(), Key::Named(Named::Enter) | Key::Character(" "));
        let (into, out) = (*key == Key::Named(Named::ArrowRight), *key == Key::Named(Named::ArrowLeft));
        if step.is_none() && !chooses && !into && !out {
            return None;
        }
        let row_at = |rows: Vec<Row<'static>>, at: Option<u8>| at.and_then(|at| rows.into_iter().nth(usize::from(at)));
        if let Some(menu) = &mut self.bookmark_menu {
            let rows = places::bookmark_menu_rows(menu, self.chooser.is_none());
            if let Some(step) = step {
                menu.hover = menu_ui::step(&rows, menu.hover, step);
            } else if chooses && let Some(Row::Action { message: Some(message), .. }) = row_at(rows, menu.hover) {
                return Some(self.update(menu_ui::chosen(message)));
            }
            return Some(Task::none());
        }
        let mut menu = self.menu?;
        let rows = self.menu_rows(&menu);
        // The one whose submenu is open is lit, with the pointer out of the card.
        let opener = rows.iter().position(|row| matches!(row, Row::Sub { open: true, .. })).and_then(|i| u8::try_from(i).ok());
        let sub = menu.sub.filter(|_| menu.sub_hover.is_some());
        let (pane, rows, lit) = match sub {
            Some(sub) => (menu::Pane::Sub, menu::sub_rows(sub, self.tab(), &self.templates, &self.open_with), menu.sub_hover),
            None => (menu::Pane::Main, rows, menu.hover.or(opener)),
        };
        let mut shows = None;
        if let Some(step) = step {
            let to = menu_ui::step(&rows, lit, step);
            shows = to.and_then(|to| menu_ui::scroll_for(&rows, to, menu::cap_of(&rows)));
            if sub.is_some() {
                menu.sub_hover = to;
            } else {
                (menu.hover, menu.sub, menu.sub_hover) = (to, None, None);
            }
        } else if out {
            if menu.sub.is_some() {
                (menu.hover, menu.sub, menu.sub_hover) = (opener, None, None);
            }
        } else {
            match row_at(rows, lit) {
                Some(Row::Sub { sub, .. }) => {
                    let first = menu_ui::step(&menu::sub_rows(sub, self.tab(), &self.templates, &self.open_with), None, Step::First);
                    (menu.hover, menu.sub, menu.sub_hover) = (lit, Some(sub), first);
                }
                Some(Row::Action { message: Some(message), .. }) if chooses => return Some(self.update(menu_ui::chosen(message))),
                _ => {}
            }
        }
        self.menu = Some(menu);
        Some(shows.map_or_else(Task::none, |y| {
            let to = iced::widget::scrollable::AbsoluteOffset { x: None, y: Some(y) };
            iced::widget::scrollable::scroll_to(pane.scroll_id(), to)
        }))
    }

    fn on_key(&mut self, mods: Modifiers, key: Key) -> Task<Message> {
        // Typing a path: ↑/↓ pick a suggestion (the field lets them through).
        if let Some(edit) = &mut self.path_edit {
            match key.as_ref() {
                Key::Named(Named::ArrowDown) => edit.step(true),
                Key::Named(Named::ArrowUp) => edit.step(false),
                _ => {}
            }
            return Task::none();
        }
        if mods.control()
            && !mods.alt()
            && !mods.logo()
            && matches!(key.as_ref(), Key::Character(k) if k.eq_ignore_ascii_case("q"))
            && !self.ops.front_is_close_while_busy()
        {
            return if self.chooser.is_some() {
                self.update(Message::Chooser(chooser::Event::Cancel))
            } else {
                self.update(Message::Quit)
            };
        }
        // Under a dialog, or with a name being typed, the folder does not hear the keys.
        if self.ops.has_dialog()
            || self.columns_dialog.is_some()
            || self.chooser.as_ref().is_some_and(|c| c.overwrite_confirm.is_some())
            || self.tab().rename.is_some()
            || self.bookmark_rename.is_some()
        {
            return Task::none();
        }
        // Lone modifier keys (Super, Alt, Shift, Control…) and compositor Super chords
        // must never dismiss open menus/popups (e.g. pressing Super for screenshots,
        // launcher, or holding Alt inside a context menu).
        if mods.logo()
            || matches!(
                key.as_ref(),
                Key::Named(
                    Named::Super
                        | Named::Meta
                        | Named::Hyper
                        | Named::Shift
                        | Named::Control
                        | Named::Alt
                        | Named::AltGraph
                        | Named::CapsLock
                        | Named::NumLock
                        | Named::ScrollLock
                )
            )
        {
            return Task::none();
        }
        // Escape comes to `on_escape` too, before or after this, and that one
        // closes what is in front: closed here, it would close the next as well.
        if matches!(key.as_ref(), Key::Named(Named::Escape)) {
            return Task::none();
        }
        // Under a menu, a key goes about it, or closes it and does nothing else.
        if self.menu.is_some() || self.bookmark_menu.is_some() {
            if mods.is_empty()
                && let Some(task) = self.on_menu_key(&key)
            {
                return task;
            }
            self.menu = None;
            self.bookmark_menu = None;
            return Task::none();
        }
        if let Some(ch) = &mut self.chooser
            && ch.filter_menu_open
        {
            // In `nevoa` its rows hear these before; what comes here they did
            // not want.
            use Named::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Enter, Home};
            let of_menu = matches!(key.as_ref(), Key::Named(ArrowDown | ArrowLeft | ArrowRight | ArrowUp | End | Enter | Home));
            if look::nevoa() && mods.is_empty() && of_menu {
                return Task::none();
            }
            ch.filter_menu_open = false;
            return ch.after_filter_menu();
        }

        let ctrl = mods.control();
        let alt = mods.alt();
        let shift = mods.shift();
        let ch = |c: &str| matches!(key.as_ref(), Key::Character(k) if k.eq_ignore_ascii_case(c));
        let named = |n: Named| matches!(key.as_ref(), Key::Named(k) if k == n);

        if ctrl {
            return if shift && ch("n") {
                self.update(Message::NewFolderOpen)
            } else if ch("n") {
                if self.chooser.is_some() {
                    Task::none()
                } else {
                    self.update(Message::NewWindow)
                }
            } else if ch("c") {
                self.update(Message::Copy)
            } else if ch("x") {
                self.update(Message::Cut)
            } else if ch("v") && self.modifiers.alt() {
                self.update(Message::PasteMove)
            } else if ch("v") {
                self.update(Message::Paste)
            } else if ch("l") {
                self.update(Message::EditLocation(true))
            } else if ch("d") {
                self.update(Message::ToggleBookmark)
            } else if ch("f") {
                self.update(Message::SearchOpen)
            } else if ch("h") {
                self.update(Message::ToggleHidden)
            } else if ch("a") {
                if self.chooser.as_ref().map_or(true, chooser::ChooserState::allow_multiple) {
                    self.tab_mut().select_all();
                }
                Task::none()
            } else if ch("r") {
                self.update(Message::Reload)
            } else if ch("1") {
                self.update(Message::SetView(View::List))
            } else if ch("2") {
                self.update(Message::SetView(View::Grid))
            } else if ch("+") || ch("=") {
                self.update(Message::ZoomIn)
            } else if ch("-") || ch("_") || ch("\u{2212}") {
                self.update(Message::ZoomOut)
            } else if ch("0") {
                self.update(Message::ZoomReset)
            } else if ch("t") {
                if self.chooser.is_some() {
                    Task::none()
                } else {
                    self.update(Message::TabNew)
                }
            } else if ch("w") {
                if self.chooser.is_some() {
                    self.update(Message::Chooser(chooser::Event::Cancel))
                } else {
                    self.update(Message::TabClose(self.active))
                }
            } else if shift && ch("p") {
                self.update(Message::SendToPhone)
            } else if named(Named::Tab) || named(Named::PageDown) || named(Named::PageUp) {
                let n = self.tabs.len();
                let back = shift || named(Named::PageUp);
                let to = if back { (self.active + n - 1) % n } else { (self.active + 1) % n };
                self.update(Message::TabActivate(to))
            } else {
                Task::none()
            };
        }
        if alt {
            return if named(Named::ArrowLeft) {
                self.update(Message::Back)
            } else if named(Named::ArrowRight) {
                self.update(Message::Forward)
            } else if named(Named::ArrowUp) {
                self.update(Message::Up)
            } else if named(Named::Home) {
                self.update(Message::Go(Location::Path(cosmic_files::home_dir())))
            } else if named(Named::Enter) {
                self.update(Message::Properties)
            } else {
                Task::none()
            };
        }

        // `/` or `~` over the folder start typing a path, as in Nautilus.
        match key.as_ref() {
            Key::Character("/") => return self.update(Message::PathTyped("/".into())),
            Key::Character("~") => return self.update(Message::PathTyped("~/".into())),
            _ => {}
        }

        if self.tab().is_other_locations() && !self.tab().showing_search() {
            if named(Named::F5) {
                return self.update(Message::Reload);
            }
            return Task::none();
        }

        let grid = self.tab().view == View::Grid;
        let cols = self.columns() as isize;
        let up = named(Named::ArrowUp) || ch("i");
        let down = named(Named::ArrowDown) || ch("k");
        let left = named(Named::ArrowLeft) || ch("j");
        let right = named(Named::ArrowRight) || ch("l");
        let delta = if up {
            Some(-cols)
        } else if down {
            Some(cols)
        } else if grid && left {
            Some(-1)
        } else if grid && right {
            Some(1)
        } else {
            None
        };
        // Grouped, a grid's rows are not all full: up and down go to the
        // row above or below, to the same column or that row's last.
        if grid
            && (up || down)
            && !self.tab().groups.is_empty()
            && let Some(cursor) = self.tab().cursor
        {
            let starts = self.tab().grid_row_starts(cols as usize);
            let row = starts.partition_point(|&s| s <= cursor).saturating_sub(1);
            let col = cursor - starts[row];
            let to = if up { row.checked_sub(1) } else { Some(row + 1).filter(|&r| r + 1 < starts.len()) };
            if let Some(to) = to {
                let pos = (starts[to] + col).min(starts[to + 1] - 1);
                let delta = pos as isize - cursor as isize;
                self.tab_mut().move_cursor(delta, shift);
            }
            return self.reveal_cursor();
        }
        if let Some(delta) = delta {
            self.tab_mut().move_cursor(delta, shift);
            return self.reveal_cursor();
        }
        // In the list tree, j/l (and ←/→) collapse/expand folders or move
        // between a folder and its children/parent.
        if left {
            if !self.tab().use_tree() {
                return Task::none();
            }
            let Some(pos) = self.tab().cursor else {
                return Task::none();
            };
            let expanded_dir = self
                .tab()
                .item_at(pos)
                .filter(|it| it.metadata.is_dir())
                .and_then(|it| it.path_opt().cloned())
                .filter(|p| self.tab().is_expanded(p));
            if let Some(dir) = expanded_dir {
                return self.toggle_expand(dir);
            }
            if let Some(parent_pos) = self.tab().parent_pos(pos) {
                self.tab_mut().click(parent_pos, false, false);
                return self.reveal_cursor();
            }
            return Task::none();
        }
        if right {
            if !self.tab().use_tree() {
                return Task::none();
            }
            let Some(pos) = self.tab().cursor else {
                return Task::none();
            };
            let dir = self
                .tab()
                .item_at(pos)
                .filter(|it| it.metadata.is_dir())
                .and_then(|it| it.path_opt().cloned());
            if let Some(dir) = dir {
                if !self.tab().is_expanded(&dir) {
                    return self.toggle_expand(dir);
                }
                if let Some(child_pos) = self.tab().first_child_pos(pos) {
                    self.tab_mut().click(child_pos, false, false);
                    return self.reveal_cursor();
                }
            }
            return Task::none();
        }
        // The Finder's Quick Look.
        if matches!(key.as_ref(), Key::Character(" ")) {
            return self.update(Message::QuickLook);
        }
        if named(Named::Home) || named(Named::End) {
            self.tab_mut().move_to_end(named(Named::End), shift);
            return self.reveal_cursor();
        }
        if named(Named::Enter) {
            return self.activate();
        }
        if named(Named::Backspace) {
            return self.update(Message::Up);
        }
        if named(Named::Delete) && self.quick_look.is_some() && !self.tab().location.is_trash() {
            return self.quick_look_delete(shift);
        }
        if named(Named::Delete) {
            return self.update(if shift { Message::PermanentlyDelete } else { Message::Delete });
        }
        if named(Named::F2) {
            return self.update(Message::RenameStart);
        }
        if named(Named::F5) {
            return self.update(Message::Reload);
        }
        Task::none()
    }

    /// The sidebar card's width: a fifth of the window, 180 to 260 (the
    /// Finder's is 214 in a 980 window).
    fn sidebar_w(&self) -> f32 {
        let w = (self.window_w * 0.22).clamp(180.0, 260.0);
        // On whole pixels in the new look, glass or not: drawn with no GPU,
        // part of it would be over the line beside the page.
        if look::nevoa() || self.is_glass() { lume_ui::sidebar::whole(w, self.scale) } else { w }
    }

    /// The sidebar is see-through, over the compositor's blur.
    fn is_glass(&self) -> bool {
        self.chooser.is_none() && lume_ui::sidebar::alpha(self.active_window()) < 1.0
    }

    /// Where the content starts: past the floating sidebar and its insets.
    fn content_x(&self) -> f32 {
        self.sidebar_w() + 2.0 * places::INSET
    }

    /// The folder's name, after what the chooser is for.
    fn toolbar_title(&self) -> String {
        let tab = self.tab();
        match &self.chooser {
            Some(ch) => {
                let sheet_title = ch.title();
                if sheet_title.eq_ignore_ascii_case(&tab.title) {
                    tab.title.clone()
                } else {
                    format!("{sheet_title} — {}", tab.title)
                }
            }
            None => tab.title.clone(),
        }
    }

    /// The Finder's unified toolbar (macOS Tahoe) over the content, right
    /// of the floating sidebar: back and forward, the folder's name, and at
    /// the right end the view (list, grid, its options), the folder's
    /// actions and the search, as capsules 16 apart. The window's lights
    /// are over the sidebar, so the strip keeps no room for them.
    fn content_header(&self) -> Element<'_, Message> {
        use lume_ui::glass;
        let tab = self.tab();
        let look = glass::Look::current();
        let sym = |name: &str| toolbar_symbol(name);
        let nav: Element<'_, Message> = {
            use cosmic::iced::font::Weight;
            use cosmic::iced::{Background, Border};
            use lume_ui::symbol::{sym, symbol};
            let dark = look.dark;
            let fg: Color = cosmic::theme::active().cosmic().on_bg_color().into();
            let nav_bg = if dark { Color::from_rgb8(0x25, 0x28, 0x32) } else { Color::WHITE };
            let nav_edge = if dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.12)
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.10)
            };
            let hover_bg = if dark {
                Color::from_rgba(1.0, 1.0, 1.0, 0.09)
            } else {
                Color::from_rgba(0.059, 0.090, 0.165, 0.06)
            };
            let nav_btn = |name: &'static str, s, on: bool, msg: Message| -> Element<'_, Message> {
                let c = if on { fg } else { Color { a: 0.30, ..fg } };
                let glyph = widget::container(symbol(s, 11.5, Weight::Semibold).class(cosmic::style::Text::Color(c)))
                    .width(26)
                    .height(24)
                    .align_x(Alignment::Center)
                    .align_y(Alignment::Center);
                if on {
                    let button = widget::button::custom(glyph)
                        .padding(0)
                        .class(cosmic::style::Button::Custom {
                            active: Box::new(|_, _| widget::button::Style::new()),
                            disabled: Box::new(|_| widget::button::Style::new()),
                            hovered: Box::new(move |_, _| {
                                let mut st = widget::button::Style::new();
                                st.background = Some(Background::Color(hover_bg));
                                st.border_radius = 12.0.into();
                                st
                            }),
                            pressed: Box::new(move |_, _| {
                                let mut st = widget::button::Style::new();
                                st.background = Some(Background::Color(hover_bg));
                                st.border_radius = 12.0.into();
                                st
                            }),
                        })
                        .on_press(msg);
                    told::called(name, button)
                } else {
                    glyph.into()
                }
            };
            widget::container(
                widget::row::with_children(vec![
                    nav_btn("Back", sym::CHEVRON_LEFT, tab.can_back(), Message::Back),
                    nav_btn("Forward", sym::CHEVRON_RIGHT, tab.can_forward(), Message::Forward),
                ])
                .spacing(1)
                .align_y(Alignment::Center),
            )
            .height(30)
            .padding([0, 3])
            .align_y(Alignment::Center)
            .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
                background: Some(Background::Color(nav_bg)),
                border: Border { radius: 15.0.into(), width: 1.0, color: nav_edge },
                shadow: iced::Shadow {
                    color: Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.28 } else { 0.07 }),
                    offset: iced::Vector::new(0.0, 2.0),
                    blur_radius: 6.0,
                },
                ..Default::default()
            })))
            .into()
        };

        let view_menu_open = matches!(self.menu, Some(menu::ContextMenu { kind: menu::Kind::View, .. }));
        let views = glass::group(
            vec![
                told::chosen(tab.view == View::List, told::called("View as a list", glass::toggle_button(sym("list.bullet"), tab.view == View::List, Some(Message::SetView(View::List)), look))),
                told::chosen(tab.view == View::Grid, told::called("View as icons", glass::toggle_button(sym("square.grid.2x2"), tab.view == View::Grid, Some(Message::SetView(View::Grid)), look))),
                told::called("View options", glass::toggle_button(
                    lume_ui::symbol::symbol(
                        symbol_or_dot("chevron.down"),
                        lume_ui::text::Style::Subheadline.size(),
                        lume_ui::text::Style::Subheadline.emphasized_weight(),
                    ),
                    view_menu_open,
                    Some(Message::ViewMenuToggle),
                    look,
                )),
            ],
            look,
        );

        let folder_menu_open = self.menu.as_ref().is_some_and(|m| m.kind == menu::Kind::Folder);
        let more: Element<'_, Message> =
            told::called("Folder actions", glass::toggle_button(sym("ellipsis"), folder_menu_open, Some(Message::FolderMenuToggle), look));
        let actions = glass::capsule(more, look);

        let search: Element<'_, Message> = if let Some(query) = tab.search_query() {
            glass::capsule(
                widget::container(
                    widget::text_input::search_input("Search", query)
                        .id(self.search_id.clone())
                        .on_input(Message::SearchInput)
                        .on_submit(|_| Message::SearchSubmit)
                        .on_clear(Message::SearchInput(String::new()))
                        .width(Length::Fill),
                )
                .width(SEARCH_W - 2.0 * glass::CAPSULE_PAD)
                .center_y(Length::Fill),
                look,
            )
            .into()
        } else {
            let label = widget::row::with_capacity(2)
                .push(lume_ui::symbol::symbol(
                    symbol_or_dot("magnifyingglass"),
                    lume_ui::text::Style::Body.size(),
                    lume_ui::text::Style::Body.weight(),
                ))
                .push(lume_ui::text::body("Search"))
                .spacing(7)
                .align_y(Alignment::Center);
            let dim = Color { a: 0.55, ..look.fg };
            glass::capsule(
                widget::button::custom(
                    widget::container(label).width(Length::Fill).height(Length::Fill).align_y(Alignment::Center).padding([0, 8]),
                )
                .width(SEARCH_W - 2.0 * glass::CAPSULE_PAD)
                .height(glass::ITEM)
                .padding(0)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| plain_button(dim)),
                    disabled: Box::new(move |_| plain_button(dim)),
                    hovered: Box::new(move |_, _| plain_button(look.fg)),
                    pressed: Box::new(move |_, _| plain_button(look.fg)),
                })
                .on_press(Message::SearchToggle),
                look,
            )
            .into()
        };

        let trailing = widget::row::with_capacity(4)
            .push(views)
            .push(actions)
            .push(search)
            .push(lume_ui::lights::window_menu_button(look.dark, Message::WindowMenu))
            .spacing(TOOLBAR_GAP)
            .align_y(Alignment::Center);
        let mut colors = lume_ui::unified::Colors::new(look.dark);
        // Transparent strip so scrolled items pass under the floating toolbar
        // and dissolve through the Tahoe Suave cubic gradient fade.
        colors.strip = Color::TRANSPARENT;
        let bar = lume_ui::Toolbar {
            lights: false,
            start: vec![nav.into()],
            trailing: vec![trailing.into()],
            ..lume_ui::Toolbar::new(self.toolbar_title(), colors)
        };
        lume_ui::unified_toolbar(bar, Message::Drag, Message::ToggleMaximize)
    }

    /// Where the three buttons of the window begin, in the new look.
    fn window_buttons_x(&self) -> f32 {
        self.window_w - lume_ui::shell::window::buttons_w() - lume_ui::tokens::now().window.gap
    }

    /// What the bar has for the title and what is after it, up to the window's
    /// buttons.
    fn bar_room(&self) -> f32 {
        self.window_buttons_x() - lume_ui::shell::window::title_at(NAV_W) - title_clear()
    }

    fn bar_fit(&self) -> BarFit {
        let (room, title) = (self.bar_room(), view::label_w(&self.toolbar_title(), lume_ui::text::Style::Title3, true));
        let fit = BarFit::of(room, title);
        if self.tab().search_query().is_some() { fit.open(room, title) } else { fit }
    }

    /// The search field's width, or its button's.
    fn search_w(&self) -> f32 {
        self.bar_fit().search.unwrap_or(BAR_GLYPH)
    }

    /// The title in the bar, where it fits: a file chooser's says the folder
    /// alone if it is too long with the rest, and a search open over it none,
    /// nor where there is room for less than three of its letters.
    fn bar_title(&self) -> String {
        let fit = self.bar_fit();
        if !fit.title {
            return String::new();
        }
        let title = self.toolbar_title();
        let room = self.bar_room() - fit.tools(self.search_w());
        let width = |title: &str| view::label_w(title, lume_ui::text::Style::Title3, true);
        let title = if self.chooser.is_some() && width(&title) > room { self.tab().title.clone() } else { title };
        // The folder is under the list too: one or two letters of it say nothing.
        let least: String = title.chars().take(3).chain(['…']).collect();
        if width(&title) > room && width(&least) > room { String::new() } else { title }
    }

    /// The bar of the new look, along the whole of the window: the first title
    /// of the sidebar, and from where the folder begins back and forward, the
    /// title, the view and the folder's actions, the search and the window's
    /// buttons.
    fn window_bar(&self) -> Element<'_, Message> {
        use lume_ui::shell::window as frame;
        use lume_ui::symbol::sym;
        use look::glyph;
        let tab = self.tab();
        let p = look::palette();
        let named = |name: &str, size: f32| glyph(symbol_or_dot(name), size);

        let go = |name: &'static str, s, on: bool, message| told::called(name, look::bar_button(glyph(s, 13.0), BAR_GLYPH, false, on.then_some(message)));
        let nav = widget::row::with_capacity(2)
            .push(go("Back", sym::CHEVRON_LEFT, tab.can_back(), Message::Back))
            .push(go("Forward", sym::CHEVRON_RIGHT, tab.can_forward(), Message::Forward))
            .spacing(NAV_GAP);
        let menu_open = |kind| self.menu.as_ref().is_some_and(|m| m.kind == kind);
        let fit = self.bar_fit();
        let views = fit.views.then(|| widget::row::with_capacity(2)
            .push(look::choices(vec![
                told::chosen(tab.view == View::List, told::called("View as a list", look::choice(named("list.bullet", 16.0), tab.view == View::List, Message::SetView(View::List)))),
                told::chosen(tab.view == View::Grid, told::called("View as icons", look::choice(named("square.grid.2x2", 15.0), tab.view == View::Grid, Message::SetView(View::Grid)))),
            ]))
            .push(told::called("View options", look::bar_button(
                glyph(sym::CHEVRON_DOWN, 12.0),
                BAR_GLYPH,
                menu_open(menu::Kind::View),
                Some(Message::ViewMenuToggle),
            )))
            .spacing(2));
        let more = look::bar_button(
            named("ellipsis", 16.0),
            BAR_GLYPH,
            menu_open(menu::Kind::Folder) || !fit.views && menu_open(menu::Kind::View),
            Some(Message::FolderMenuToggle),
        );
        let more = told::called("Folder actions", more);
        let search_w = self.search_w();
        let search: Element<'_, Message> = if let Some(query) = tab.search_query() {
            look::open_field(query, self.search_id.clone(), search_w, !fit.more).into()
        } else if fit.search.is_none() {
            told::called("Search", look::bar_button(look::field_glyph(sym::MAGNIFYINGGLASS), BAR_GLYPH, false, Some(Message::SearchToggle)))
        } else {
            let label = widget::row::with_capacity(2)
                .push(look::field_glyph(sym::MAGNIFYINGGLASS))
                .push(lume_ui::text::body("Search"))
                .spacing(look::FIELD_GAP)
                .align_y(Alignment::Center);
            look::closed_field(label, search_w, Message::SearchToggle)
        };
        // Each has its place whether it is there or not: the search is the same
        // one, with its focus and cursor, as the window changes in size.
        fn slot<'a>(tool: Option<Element<'a, Message>>) -> Element<'a, Message> {
            let gap = if tool.is_some() { TOOLBAR_GAP } else { 0.0 };
            widget::container(tool.unwrap_or_else(|| widget::Space::new().into())).padding([0.0, gap, 0.0, 0.0]).into()
        }
        let tools = widget::row::with_capacity(3)
            .push(slot(views.map(Into::into)))
            .push(slot(fit.more.then(|| more.into())))
            .push(search)
            .align_y(Alignment::Center);

        let lights = lume_ui::lights::State { active: self.active_window(), ..self.lights };
        let bar = frame::bar(lights, p, |event| match event {
            frame::Event::Lights(event) => Message::Lights(event),
            frame::Event::Menu => Message::WindowMenu,
            frame::Event::Drag => Message::Drag,
            frame::Event::Zoom => Message::ToggleMaximize,
        });
        bar.maximized(self.maximized).nav(nav).title(self.bar_title()).end(tools).view()
    }

    /// Whether the window looks like the one in use. Its own menu is a surface
    /// that takes the keyboard from it, and is still of it.
    fn active_window(&self) -> bool {
        self.focused || (look::nevoa() && self.menu_popup.is_some())
    }

    /// Right edge of the `⋯` actions capsule in window coordinates.
    fn folder_menu_right(&self) -> f32 {
        if look::nevoa() {
            return self.window_buttons_x() - self.search_w() - TOOLBAR_GAP;
        }
        self.window_w - TOOLBAR_END - 20.0 - TOOLBAR_GAP - SEARCH_W - TOOLBAR_GAP
    }

    /// Right edge of the view-options capsule in window coordinates.
    fn view_menu_right(&self) -> f32 {
        if look::nevoa() {
            // With no button of its own, it is the folder's menu that opens it.
            let own = if self.bar_fit().views { BAR_GLYPH + TOOLBAR_GAP } else { 0.0 };
            return self.folder_menu_right() - own;
        }
        self.folder_menu_right() - (lume_ui::glass::ITEM + 2.0 * lume_ui::glass::CAPSULE_PAD) - TOOLBAR_GAP
    }
}

/// The toolbar's capsules: 10 apart (LumeOS compact toolbar), search width,
/// strip's right end (`lume_ui::unified`).
const TOOLBAR_GAP: f32 = 10.0;
const SEARCH_W: f32 = 176.0;
/// In the new look's bar: a button that is a glyph, the group of the views
/// with its options.
const BAR_GLYPH: f32 = 30.0;
const VIEWS_W: f32 = 102.0;
/// Back and forward, one beside the other.
const NAV_GAP: f32 = 2.0;
const NAV_W: f32 = 2.0 * BAR_GLYPH + NAV_GAP;
/// What a long title keeps of itself before what is after it gives way.
const TITLE_MIN_W: f32 = 60.0;
/// What an open field has at least, to read what is typed: for it the rest
/// gives way.
const SEARCH_OPEN_W: f32 = 160.0;

/// What the field narrows to for a long title, and for less it is a button: 96
/// px, and with letters larger than 12.5 as much more as they are.
fn search_min_w() -> f32 {
    lume_ui::text::px(99.84).clamp(96.0, SEARCH_W)
}

/// From the end of the title to what is after it, as the bar cuts it.
fn title_clear() -> f32 {
    lume_ui::tokens::now().window.title_end
}

/// What the new look's bar has after the title. It gives way in this order: the
/// field narrows, the title shortens, the field is a button, and the views go
/// into the folder's menu. That one never does but to an open search
/// ([`BarFit::open`]), and back and forward to nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
struct BarFit {
    title: bool,
    views: bool,
    /// The folder's menu.
    more: bool,
    /// The field's width; None: only its button.
    search: Option<f32>,
}

impl BarFit {
    fn of(room: f32, title: f32) -> Self {
        let left = |views, search: f32| room - Self::closed(views, None).tools(search);
        let field = (left(true, 0.0) - title).clamp(search_min_w(), SEARCH_W);
        let keeps = title.min(TITLE_MIN_W);
        if left(true, field) >= keeps {
            Self::closed(true, Some(field))
        } else {
            Self::closed(left(true, BAR_GLYPH) >= keeps, None)
        }
    }

    fn closed(views: bool, search: Option<f32>) -> Self {
        Self { title: true, views, more: true, search }
    }

    /// The same with the search open. For it to be [`SEARCH_OPEN_W`] wide, in
    /// this order: the title shortens, it goes over the title, over the views,
    /// and over all there is up to the window's buttons.
    fn open(self, room: f32, title: f32) -> Self {
        if self.search.is_some_and(|w| w >= SEARCH_OPEN_W) {
            return self;
        }
        let beside = Self { search: Some(SEARCH_OPEN_W), ..self };
        if self.search.is_some() && room - beside.tools(SEARCH_OPEN_W) >= title.min(TITLE_MIN_W) {
            return beside;
        }
        for views in [self.views, false] {
            let over = Self { title: false, views, ..self };
            let field = room - over.tools(0.0);
            if field >= SEARCH_OPEN_W {
                return Self { search: Some(field), ..over };
            }
        }
        Self { title: false, views: false, more: false, search: Some(room + title_clear() - lume_ui::tokens::now().window.gap) }
    }

    /// How wide all of it is, the search being `search`.
    fn tools(self, search: f32) -> f32 {
        let views = if self.views { VIEWS_W + TOOLBAR_GAP } else { 0.0 };
        let more = if self.more { BAR_GLYPH + TOOLBAR_GAP } else { 0.0 };
        views + more + search
    }
}
const TOOLBAR_END: f32 = 14.0;

/// An SF Symbol by name, or a dot where F12's map lacks it.
fn symbol_or_dot(name: &str) -> lume_ui::symbol::Symbol {
    lume_ui::symbol::Symbol::named(name)
        .or_else(|| lume_ui::symbol::Symbol::named("ellipsis"))
        .expect("ellipsis is in the SF Symbols map")
}

/// A toolbar symbol: Body's size and weight, large (the Finder's toolbar).
fn toolbar_symbol<'a>(name: &str) -> cosmic::iced::widget::Text<'a, cosmic::Theme, cosmic::Renderer> {
    use lume_ui::text::Style::Body;
    lume_ui::symbol::scaled(symbol_or_dot(name), Body.size(), Body.weight(), lume_ui::symbol::Scale::Large)
}

/// A symbol greyed when its control does nothing.
fn dim_unless<'a>(
    text: cosmic::iced::widget::Text<'a, cosmic::Theme, cosmic::Renderer>,
    enabled: bool,
    look: lume_ui::glass::Look,
) -> Element<'a, Message> {
    if enabled { text.into() } else { text.class(cosmic::style::Text::Color(Color { a: 0.3, ..look.fg })).into() }
}

/// A button with no plate, its text in `fg`.
fn plain_button(fg: Color) -> widget::button::Style {
    let mut s = widget::button::Style::new();
    s.text_color = Some(fg);
    s.icon_color = Some(fg);
    s
}

impl Application for App {
    type Executor = executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = "org.lumeos.Files";

    fn core(&self) -> &Core {
        &self.core
    }

    fn core_mut(&mut self) -> &mut Core {
        &mut self.core
    }

    fn init(mut core: Core, flags: Flags) -> (Self, Task<Message>) {
        core.window.content_container = false;
        // The header is ours (view), libcosmic's is off.
        core.window.show_headerbar = false;
        // The sidebar's glass is ours (`lume_ui::sidebar`), one per surface.
        core.set_auto_blur(Default::default());
        let layout = flags.layout;
        let prefs = ViewPrefs::from_settings(&flags.settings);
        follow_icon_theme(&flags.settings);
        let mut layout = layout;
        if flags.layout_from_settings {
            layout.default_view = prefs.default_view;
        }
        let eff = layout.with_zoom(prefs.zoom_list, prefs.zoom_grid);
        let sizes = icon_sizes(&eff, 1.0);
        let chooser = flags.chooser.map(|(req, out_path)| chooser::ChooserState::new(req, out_path));
        let is_chooser = chooser.is_some();
        let initial_w = if is_chooser { 980.0 } else { 1000.0 };
        let initial_h = if is_chooser { 640.0 } else { 700.0 };
        let mut app = App {
            core,
            layout,
            explicit_layout: (!flags.layout_from_settings).then_some(layout),
            lights: lume_ui::lights::State::default(),
            sizes,
            tabs: Vec::new(),
            active: 0,
            next_tab_id: 0,
            mime_apps: open::LazyMimeApps::new(),
            quick_look: None,
            look_next: None,
            apps_learned: None,
            bookmarks: places::bookmarks(),
            mounts: BTreeMap::new(),
            mount_usage: HashMap::new(),
            sections: Vec::new(),
            other: other::OtherLocations::new(),
            bookmark_menu: None,
            bookmark_rename: None,
            modifiers: Modifiers::empty(),
            window_w: initial_w,
            window_h: initial_h,
            maximized: false,
            scale: 1.0,
            last_click: None,
            drop_hover: None,
            drop_hover_gen: 0,
            own_drag: false,
            focused: false,
            path_edit: None,
            search_id: widget::Id::unique(),
            pending_mount: None,
            placeholder_tab: !is_chooser && flags.paths.is_empty(),
            properties_after_scan: None,
            ops: ops::Ops::new(),
            menu: None,
            templates: Vec::new(),
            open_with: Vec::new(),
            folder_menu_gen: 0,
            pending_rename: None,
            prefs,
            wheel_zoom_acc: 0.0,
            pinch: Pinch::default(),
            zoom_from: None,
            zoom_hold: None,
            zoom_pin: Default::default(),
            clock: Instant::now(),
            columns_dialog: None,
            columns_pop: None,
            columns_leaving: None,
            menu_popup: None,
            submenu_popup: None,
            menu_reveal: None,
            menu_leaving: None,
            bookmark_menu_reveal: None,
            bookmark_menu_leaving: None,
            col_resize: None,
            plate: motion::PlateMotion::default(),
            tab_motion: lume_ui::TabMotion::new(0, 1, anim::enabled()),
            watcher: watch::Watcher::new(),
            starred: starred::Starred::new(),
            chooser,
            close_mode: CloseMode::None,
            close_stall: CloseStallTracker::default(),
        };
        app.refresh_places();
        let mut tasks = vec![app.starred.load()];
        if let Some(ch) = &app.chooser {
            let dir = ch.initial_dir();
            let select = ch.initial_selected_file().into_iter().collect();
            let focus_save = ch.is_save_file().then(|| ch.save_input_id.clone());
            tasks.push(app.new_tab(Location::Path(dir), select));
            if let Some(id) = focus_save {
                tasks.push(widget::text_input::focus(id));
            }
        } else {
            for target in flags.paths {
                tasks.push(app.open_target(target));
            }
            if app.tabs.is_empty() {
                tasks.push(app.new_tab(Location::Path(cosmic_files::home_dir()), Vec::new()));
            }
        }
        app.active = 0;
        tasks.push(app.update_title());
        if let Some(id) = app.core.main_window_id() {
            tasks.push(window::scale_factor(id).map(move |s| cosmic::Action::App(Message::WindowScale(id, s))));
            // Like Nautilus's window, when its last one was maximized (never for chooser sheets).
            if !is_chooser && flags.settings.maximized {
                tasks.push(window::maximize(id, true));
            }
        }
        (app, Task::batch(tasks))
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        let radius = lume_ui::tokens::RADIUS_DIALOG;
        if let Some(card) = self.chooser.as_ref().and_then(chooser::ChooserState::overwrite_dialog_view) {
            return Some(float::dialog(card, radius, None));
        }
        if let Some(d) = &self.columns_dialog {
            return Some(float::dialog(ops::dialog_card_bare(d.view(), columns_dialog::WIDTH), radius, self.columns_pop));
        }
        if let Some(dialog) = self.ops.dialog() {
            return Some(dialog);
        }
        let (d, pop) = self.columns_leaving.as_ref()?;
        Some(float::deaf(float::dialog(ops::dialog_card_bare(d.view(), columns_dialog::WIDTH), radius, Some(*pop))))
    }

    fn on_escape(&mut self) -> Task<Message> {
        if let Some(ch) = &mut self.chooser {
            if ch.overwrite_confirm.take().is_some() {
                return Task::none();
            }
            if ch.filter_menu_open {
                ch.filter_menu_open = false;
                return ch.after_filter_menu();
            }
        }
        if self.menu.is_some() || self.bookmark_menu.is_some() {
            // Its popup goes with it.
            return self.update(Message::MenuClose);
        }
        if self.columns_dialog.is_some() {
            return self.update(Message::ColumnsDialog(false));
        }
        if self.ops.front_is_close_while_busy() {
            return self.update(Message::ClosePromptDismiss);
        }
        if self.ops.has_dialog() {
            return self.ops.cancel_dialog();
        }
        // Under the dialogs: what it asks before deleting is over it.
        if self.quick_look.take().is_some() {
            return Task::none();
        }
        if self.bookmark_rename.take().is_some() {
            return Task::none();
        }
        if self.tab().rename.is_some() {
            self.tab_mut().rename = None;
            return Task::none();
        }
        if self.path_edit.is_some() {
            self.path_edit = None;
        } else if self.tab().search.is_some() {
            return self.update(Message::SearchClose);
        } else if self.chooser.is_some() {
            return self.update(Message::Chooser(chooser::Event::Cancel));
        } else {
            self.tab_mut().clear_selection();
        }
        Task::none()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        // libcosmic frames a window that is not maximized (a tiled one too)
        // with a 1 px line; Nautilus never draws one, the compositor's
        // decoration is the window's edge.
        self.core.window.is_maximized = true;
        // Whatever has run out of time goes on any message, not only on the
        // next frame: closing rows never outlive their tween.
        self.clock = Instant::now();
        self.prune(self.clock);
        let menu_before = self.menu;
        let bookmark_menu_before = self.bookmark_menu.clone();
        let tab_before = self.tab().id;
        let mut task = self.handle(message);
        if self.tab().id != tab_before {
            if let Some(left) = self.tabs.iter_mut().find(|t| t.id == tab_before) {
                left.land();
            }
            // The widget is where the other tab was.
            task = Task::batch([task, view::scroll_task(self.tab().scroll_y)]);
        }
        self.hold_zoom();
        let task = Task::batch([task, self.quick_look_follow()]);
        if self.tab().group == groups::GroupBy::Application {
            self.learn_default_apps();
        }
        self.sync_plate();
        self.ops.sync_pop();
        let menu_task = self.sync_menus(menu_before, bookmark_menu_before);
        look::focus(self.active_window());
        self.tab_motion.sync(self.active, self.tabs.len(), Instant::now());
        Task::batch([task, menu_task])
    }

    /// The surfaces are cleared to nothing: the window paints its own opaque
    /// ground (`view`), and the menus' popups let lume-comp's glass through.
    /// Without this, `is_maximized` (set in `update`) makes libcosmic clear
    /// every surface, the popups too, to the theme's opaque background.
    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        let fg: cosmic::iced::Color = cosmic::theme::active().cosmic().on_bg_color().into();
        Some(cosmic::iced::theme::Style {
            background_color: cosmic::iced::Color::TRANSPARENT,
            text_color: fg,
            icon_color: fg,
        })
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        let allow_new_window = self.chooser.is_none();
        if self.menu_popup == Some(id) {
            if let Some(m) = &self.menu {
                return menu::popup_main(
                    m,
                    self.tab(),
                    &self.starred,
                    &self.bookmarks,
                    &self.open_with,
                    &self.prefs,
                    self.modifiers.alt(),
                    allow_new_window,
                    look::nevoa() && !self.bar_fit().views,
                )
                .element;
            }
            if let Some(bm) = &self.bookmark_menu {
                return places::bookmark_menu(bm, allow_new_window).0;
            }
        }
        if let Some((sub, sid)) = self.submenu_popup
            && sid == id
            && let Some(m) = &self.menu
        {
            return menu::popup_sub(sub, m.sub_hover, self.tab(), &self.templates, &self.open_with).0;
        }
        widget::Space::new().into()
    }

    fn view(&self) -> Element<'_, Message> {
        profile_mark_view();
        let tab = self.tab();
        let now = Instant::now();
        let popup_open = self.popup_open();
        let new = look::nevoa();
        let mut header_col = widget::column::with_capacity(2);
        if !new {
            header_col = header_col.push(self.content_header());
        }
        let header_h = self.header_h();
        if self.tabs.len() > 1 {
            let tabs = self
                .tabs
                .iter()
                .enumerate()
                .map(|(i, t)| lume_ui::HeaderTab {
                    label: t.title.as_str(),
                    active: i == self.active,
                    glow: self.tab_motion.name(i, now),
                    on_select: Message::TabActivate(i),
                    on_close: Message::TabClose(i),
                })
                .collect();
            let tab_h = look::tabs_h();
            let targets: Vec<Option<dnd::DropTo>> =
                if self.chooser.is_none() { self.tabs.iter().map(view::pane_drop).collect() } else { Vec::new() };
            let hover = self.drop_hover;
            let wrap = move |i: usize, pill| match targets.get(i).cloned().flatten() {
                Some(to) => view::drop_target(pill, to, DropHover::Tab(i), hover == Some(DropHover::Tab(i)), 8.0),
                None => pill,
            };
            let edges = self.tab_motion.edges(now);
            header_col = header_col.push(if new {
                let strip = lume_ui::shell::tabs::tabs(tabs, edges, look::palette()).shared().focused(self.active_window()).wrap(wrap);
                // The items go under it as they scroll.
                widget::container(strip).padding([4, 6]).height(tab_h).width(Length::Fill).class(view::fill(view::content_bg))
            } else {
                widget::container(lume_ui::header_tabs_wrapped(tabs, edges, wrap)).padding([0, 6, 4, 6]).height(tab_h)
            });
        }
        let eff = self.effective_layout();
        icons::begin_view(self.zoom_from.is_some());
        // A tab switch brings the new folder in from the side it was
        // reached by (only the drawing moves).
        let allow_multi = self.chooser.as_ref().map_or(true, chooser::ChooserState::allow_multiple);
        let items = lume_ui::tab_entrance(
            view::items(
                tab,
                &self.starred,
                &self.other,
                &eff,
                self.content_w(),
                self.scale,
                &self.prefs,
                self.modifiers.control(),
                header_h,
                popup_open,
                allow_multi,
                if self.chooser.is_none() { self.core.main_window_id() } else { None },
                self.zoom_pin,
            ),
            self.tab_motion.content(now),
            view::content_bg,
        );
        let mut item_layers = vec![items];
        item_layers.extend(view::selection_bar(tab, self.content_w()));
        item_layers.push(header_col.width(Length::Fill).into());
        let items = iced::widget::Stack::with_children(item_layers).width(Length::Fill).height(Length::Fill);
        let mut main = widget::column::with_capacity(3).push(items);
        if let Some(panel) = self.ops.panel() {
            main = main.push(panel);
        }
        // The Finder's path bar: the toolbar has no path any more.
        main = main.push(view::status_bar(tab, self.content_w()));
        if let Some(ch) = &self.chooser {
            let current_dir = tab.location.path_opt().map(PathBuf::as_path);
            main = main.push(ch.footer_view(current_dir, tab.selected.len(), self.chooser_can_confirm()));
        }
        // The folder pane paints its own opaque fill (the list and the
        // scrollbar's gutter included), as the root does under everything.
        // The new look's page is painted under it (`shell::window::page`).
        let own: fn(&cosmic::Theme) -> cosmic::iced::Color =
            if look::nevoa() { |_| cosmic::iced::Color::TRANSPARENT } else { view::content_bg };
        let pane = widget::container(main.width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .class(view::fill(own));
        let sidebar_w = self.sidebar_w();
        // In the new look the bar goes on over it: before that is made.
        if self.chooser.is_some() {
            lume_ui::sidebar::declare_solid(sidebar_w);
        } else if let Some(id) = self.core.main_window_id() {
            lume_ui::sidebar::declare(id, sidebar_w, self.active_window());
        }
        // The Finder's sidebar: full-bleed left column with matching Settings 8 px horizontal gap.
        let sidebar = places::view(
            &self.sections,
            self.bookmark_rename.as_ref(),
            &self.layout,
            self.plate.at(Instant::now()),
            sidebar_w,
            lume_ui::lights::view(self.lights, lume_ui::glass::Look::current().dark, Message::Lights),
            popup_open,
            self.chooser.is_none(),
            match self.drop_hover {
                Some(DropHover::Sidebar(i)) => Some(i),
                _ => None,
            },
            self.active_window(),
        );
        // Under everything, unless what is under the sidebar is the
        // compositor's glass (the folder has its own ground).
        let under: fn(&cosmic::Theme) -> cosmic::iced::Color =
            if self.is_glass() { |_| cosmic::iced::Color::TRANSPARENT } else { view::content_bg };
        let pane = lume_ui::shell::window::page(pane, true, &look::palette());
        let content = widget::container(pane)
            .padding([look::bar_h(), 0.0, 0.0, self.content_x()])
            .width(Length::Fill)
            .height(Length::Fill);
        let ground = widget::container(widget::Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .class(view::fill(under));
        let mut layers: Vec<Element<'_, Message>> = Vec::with_capacity(6);
        layers.push(ground.into());
        layers.push(float::mute_cursor(content, popup_open));
        if new {
            let ground = places::ground(sidebar_w, self.active_window());
            layers.push(widget::container(ground).padding([look::bar_h(), 0.0, 0.0, 0.0]).into());
            layers.push(float::mute_cursor(self.window_bar(), popup_open));
        }
        // Over the bar, which has the presses it takes nothing of.
        layers.push(float::mute_cursor(widget::container(sidebar).width(Length::Shrink).height(Length::Fill), popup_open));
        // Typing a path (Go to Folder): the field over the toolbar's middle,
        // its suggestions hanging under it over the folder.
        if let Some(edit) = &self.path_edit {
            let field_h = if new { look::bar_control_h() } else { lume_ui::glass::CAPSULE_H };
            let bar_h = if new { look::bar_h() } else { lume_ui::unified::STRIP_H };
            let top = (bar_h - field_h) / 2.0;
            // The new one leaves the window's buttons in sight, and is solid.
            let right = if new { self.window_w - self.window_buttons_x() } else { 0.0 };
            let field = widget::container(edit.field()).height(field_h);
            let field = if new { field.class(view::fill_rounded(view::content_bg, lume_ui::tokens::now().field.radius)) } else { field };
            let mut col = widget::column::with_capacity(2).push(field);
            if let Some(list) = edit.list_view() {
                col = col.push(list);
            }
            layers.push(
                widget::container(widget::container(col).max_width(chrome::PATH_GROUP_MAX_W))
                    .center_x(Length::Fill)
                    .padding([top, right, 0.0, self.content_x()])
                    .into(),
            );
        }
        // Quick Look: over the folder, not a modal dialog (iced drew the
        // dialog layer's images only now and then); a click past the card
        // reaches the folder, and the preview follows the selection, as the
        // Finder's panel does.
        if let Some(ql) = &self.quick_look {
            let window = Size::new(self.window_w, self.window_h);
            let card = float::panel(ql.view(window, self.scale), lume_ui::tokens::RADIUS_DIALOG, None);
            layers.push(
                widget::container(widget::mouse_area(card).only_covers().on_press(Message::None).on_right_press(Message::None))
                    .center(Length::Fill)
                    .into(),
            );
        }
        if self.menu.is_some() || self.bookmark_menu.is_some() {
            layers.push(told::called(
                "Close the menu",
                widget::mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill))
                    .on_press(Message::MenuClose)
                    .on_right_press(Message::MenuClose)
                    .on_middle_press(Message::MenuClose)
                    .on_scroll(|_| Message::None),
            ));
        }
        if let Some(filter_card) = self.chooser.as_ref().and_then(chooser::ChooserState::filter_menu_view) {
            layers.push(told::called(
                "Close the menu",
                widget::mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill))
                    .on_press(Message::Chooser(chooser::Event::ToggleFilterMenu))
                    .on_right_press(Message::Chooser(chooser::Event::ToggleFilterMenu))
                    .on_scroll(|_| Message::None),
            ));
            let left_pad = self.content_x()
                + 16.0
                + if self.chooser.as_ref().is_some_and(chooser::ChooserState::show_new_folder_button) {
                    112.0
                } else {
                    0.0
                };
            layers.push(
                widget::container(widget::mouse_area(filter_card).only_covers().on_press(Message::None))
                    .width(Length::Fill)
                    .height(Length::Fill)
                    .align_x(Alignment::Start)
                    .align_y(Alignment::End)
                    .padding([0.0, 0.0, 52.0, left_pad])
                    .into(),
            );
        }
        let stack = iced::widget::Stack::with_children(layers)
            .width(Length::Fill)
            .height(Length::Fill);
        late::clicks(widget::container(stack).width(Length::Fill).height(Length::Fill).class(view::fill(under)))
    }

    fn subscription(&self) -> Subscription<Message> {
        let mut subscriptions = Vec::with_capacity(8);
        if self.animating() {
            subscriptions.push(window::frames().map(|_| Message::Frame));
        }
        subscriptions.push(event::listen_with(listened));
        for tab in &self.tabs {
            if let Some(active) = tab.search.as_ref().and_then(|s| s.active.as_ref()) {
                subscriptions.push(search::subscription(active).map(Message::SearchEvent));
            }
        }
        subscriptions.extend(MOUNTERS.iter().map(|(key, mounter)| {
            mounter.subscription().with(*key).map(|(key, message)| match message {
                MounterMessage::Items(items) => Message::MounterItems(key, items),
                MounterMessage::MountResult(item, res) => Message::MountResult(key, item, res),
                MounterMessage::TrashChanged => Message::TrashChanged,
                MounterMessage::NetworkAuth(uri, auth, auth_tx) => Message::NetworkAuthRequired(key, uri, auth, auth_tx),
                MounterMessage::NetworkResult(uri, res) => Message::NetworkResult(key, uri, res),
            })
        }));
        subscriptions.push(places::bookmarks_subscription().map(|()| Message::BookmarksChanged));
        if self.chooser.is_none() {
            subscriptions.push(dbus::subscription().map(Message::Dbus));
        }
        subscriptions.push(watch::subscription(!self.tabs.is_empty()).map(Message::Watch));
        subscriptions.push(self.starred.subscription().map(Message::Starred));
        subscriptions.push(gsettings::subscription().map(|()| Message::SettingsChanged));
        subscriptions.push(lume_ui::theme::subscription().map(|_| Message::ThemeChanged));
        if self.col_resize.is_some() {
            subscriptions.push(event::listen_with(|event, _, _| match event {
                Event::Mouse(iced::mouse::Event::CursorMoved { position }) => Some(Message::ColumnResizeMove(position.x)),
                _ => None,
            }));
        }
        Subscription::batch(subscriptions)
    }
}

/// Separate `Application` wrapper with its own Wayland `app_id`
/// (`org.lumeos.Files.Chooser`) so Hyprland can float and size file chooser
/// sheets independently from tiled `org.lumeos.Files` windows.
struct ChooserApp(App);

impl Application for ChooserApp {
    type Executor = executor::Default;
    type Flags = Flags;
    type Message = Message;
    const APP_ID: &'static str = "org.lumeos.Files.Chooser";

    fn core(&self) -> &Core {
        self.0.core()
    }

    fn core_mut(&mut self) -> &mut Core {
        self.0.core_mut()
    }

    fn init(core: Core, flags: Flags) -> (Self, Task<Message>) {
        let (app, task) = App::init(core, flags);
        (Self(app), task)
    }

    fn dialog(&self) -> Option<Element<'_, Message>> {
        self.0.dialog()
    }

    /// The same clear as the Files window: the chooser's menus are popups too.
    fn style(&self) -> Option<cosmic::iced::theme::Style> {
        self.0.style()
    }

    fn on_escape(&mut self) -> Task<Message> {
        self.0.on_escape()
    }

    fn update(&mut self, message: Message) -> Task<Message> {
        self.0.update(message)
    }

    fn view_window(&self, id: window::Id) -> Element<'_, Message> {
        self.0.view_window(id)
    }

    fn view(&self) -> Element<'_, Message> {
        self.0.view()
    }

    fn subscription(&self) -> Subscription<Message> {
        self.0.subscription()
    }
}

/// What the app hears whatever it is at. The button's release is always here:
/// asked for only once the press is known, that of a quick click is gone.
fn listened(event: Event, status: event::Status, window: window::Id) -> Option<Message> {
    match event {
        Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left))
        | Event::Touch(iced::touch::Event::FingerLifted { .. } | iced::touch::Event::FingerLost { .. }) => Some(Message::PointerUp),
        Event::Keyboard(KeyEvent::KeyPressed { key, modifiers, repeat, .. })
            if status == event::Status::Ignored =>
        {
            heard(modifiers, key, repeat)
        }
        Event::Keyboard(KeyEvent::ModifiersChanged(modifiers)) => Some(Message::Modifiers(modifiers)),
        Event::Window(window::Event::Opened { .. }) => Some(Message::WindowOpened(window)),
        Event::Window(window::Event::CloseRequested) => Some(Message::CloseRequested(window)),
        Event::Window(window::Event::Closed) => Some(Message::WindowClosed(window)),
        Event::PlatformSpecific(event::PlatformSpecific::Wayland(event::wayland::Event::Popup(
            event::wayland::PopupEvent::Done,
            _,
            id,
        ))) => Some(Message::PopupClosed(id)),
        Event::Window(window::Event::Resized(size)) => Some(Message::WindowSize(window, size.width, size.height)),
        Event::Window(window::Event::Focused) => Some(Message::WindowFocus(window, true)),
        Event::Window(window::Event::Unfocused) => Some(Message::WindowFocus(window, false)),
        Event::Window(window::Event::Rescaled(scale)) => Some(Message::WindowScale(window, scale)),
        Event::PlatformSpecific(event::PlatformSpecific::Wayland(event::wayland::Event::Window(
            event::wayland::WindowEvent::WindowState(state),
        ))) => Some(Message::WindowMode(window, lume_ui::window_state::Mode::from_state(state))),
        _ => None,
    }
}

/// A key pressed over the folder. Held down, Delete is one press: with Quick
/// Look going from item to item, it would sweep the folder.
fn heard(mods: Modifiers, key: Key, repeat: bool) -> Option<Message> {
    let held = repeat && matches!(key.as_ref(), Key::Named(Named::Delete));
    (!held).then_some(Message::Key(mods, key))
}

#[cfg(test)]
mod args_tests {
    use super::*;

    /// The release as the app hears it with nothing going on, which is how it
    /// is when a click ends before its press is known.
    fn release(app: &mut App) {
        for status in [event::Status::Ignored, event::Status::Captured] {
            let up = Event::Mouse(iced::mouse::Event::ButtonReleased(iced::mouse::Button::Left));
            let message = listened(up, status, window::Id::unique()).expect("the release is heard");
            let _ = app.update(message);
        }
    }

    /// A quick click on the edge between two columns does not leave the
    /// column on the pointer.
    #[test]
    fn a_quick_click_on_a_column_s_edge_lets_it_go() {
        let mut app = make_test_app();
        let was = app.prefs.columns;
        let _ = app.update(Message::ColumnResizeStart(Column::Size));
        for x in [500.0, 480.0] {
            let _ = app.update(Message::ColumnResizeMove(x));
        }
        let held = app.prefs.columns;
        assert_ne!(held, was, "held, it follows the pointer");
        release(&mut app);
        let _ = app.update(Message::ColumnResizeMove(300.0));
        assert_eq!(app.prefs.columns, held, "let go, it does not");
    }

    /// A row of Visible Columns let go outside the dialog is let go.
    #[test]
    fn a_column_dragged_out_of_its_dialog_is_let_go() {
        use columns_dialog::Event::{Over, Press, Release};
        let mut app = make_test_app();
        let _ = app.update(Message::ColumnsDialog(true));
        let was = app.columns_dialog.as_ref().unwrap().cols;
        let _ = app.update(Message::ColumnsDialogEvent(Press(Column::Size)));
        release(&mut app);
        for event in [Over(Column::Modified), Release(Column::Modified)] {
            let _ = app.update(Message::ColumnsDialogEvent(event));
        }
        assert_eq!(app.columns_dialog.as_ref().unwrap().cols, was);
    }

    #[test]
    fn a_search_does_not_make_a_folder_s_columns_every_folder_s() {
        let mut app = make_test_app();
        let dir = PathBuf::from("/tmp/own-columns");
        let mut own = app.prefs.columns;
        own.set(Column::Type, true);
        *app.tab_mut() = Tab::new(9, Location::Path(dir.clone()), View::List);
        app.tab_mut().folder_columns = Some(own);
        assert!(app.tab_mut().start_search("a".into(), IconSizes::default()));
        let _ = app.handle(Message::ColumnsDialog(true));
        let dialog = app.columns_dialog.as_mut().expect("the dialog is open");
        let outcome = dialog.update(columns_dialog::Event::Close, ViewPrefs::default().columns);
        assert!(matches!(outcome, Some(columns_dialog::Outcome::Folder(d, c)) if d == dir && c.get(Column::Type)));
    }

    #[test]
    fn file_uris_and_paths_as_percent_u_passes_them() {
        let args = ["file:///tmp/a%20b", "/etc", "https://example.org/x", "file:///home/u/Docs/c%C3%A1.txt"];
        let parsed = parse_args_from(None, args.iter().map(|s| s.to_string()));
        let path = |p: &str| target::Target::Path(PathBuf::from(p));
        assert!(!parsed.new_window);
        assert_eq!(parsed.paths, [path("/tmp/a b"), path("/etc"), path("/home/u/Docs/cá.txt")]);
        let rel = parse_args_from(None, ["sub/dir".to_string()].into_iter());
        assert_eq!(rel.paths, [target::Target::Path(std::env::current_dir().unwrap().join("sub/dir"))]);
    }

    #[test]
    fn launch_decision_handles_no_path_with_path_and_new_window() {
        let parse = |raw: &[&str]| parse_args_from(None, raw.iter().map(|s| s.to_string()));

        // No path: always opens a new window (launcher, shortcut, bar "New Window").
        let empty = parse(&[]);
        assert_eq!(dbus::launch_action(empty.new_window, !empty.paths.is_empty()), dbus::LaunchAction::NewWindow);
        assert!(empty.paths.is_empty());

        // Path or URI without --new-window: forwards into an existing window as a tab.
        let with_path = parse(&["/etc"]);
        assert_eq!(
            dbus::launch_action(with_path.new_window, !with_path.paths.is_empty()),
            dbus::LaunchAction::ForwardOrOpen
        );
        let with_uri = parse(&["file:///var/log"]);
        assert_eq!(
            dbus::launch_action(with_uri.new_window, !with_uri.paths.is_empty()),
            dbus::LaunchAction::ForwardOrOpen
        );

        // --new-window (with or without path, or --new-window=PATH): never forwards.
        let flag_only = parse(&["--new-window"]);
        assert!(flag_only.new_window);
        assert!(flag_only.paths.is_empty());
        assert_eq!(
            dbus::launch_action(flag_only.new_window, !flag_only.paths.is_empty()),
            dbus::LaunchAction::NewWindow
        );

        let flag_and_path = parse(&["--new-window", "/etc"]);
        assert!(flag_and_path.new_window);
        assert_eq!(flag_and_path.paths, [target::Target::Path(PathBuf::from("/etc"))]);
        assert_eq!(
            dbus::launch_action(flag_and_path.new_window, !flag_and_path.paths.is_empty()),
            dbus::LaunchAction::NewWindow
        );

        let flag_eq = parse(&["--new-window=/var"]);
        assert!(flag_eq.new_window);
        assert_eq!(flag_eq.paths, [target::Target::Path(PathBuf::from("/var"))]);
        assert_eq!(
            dbus::launch_action(flag_eq.new_window, !flag_eq.paths.is_empty()),
            dbus::LaunchAction::NewWindow
        );
    }

    #[test]
    fn tab_target_preserves_folder_and_virtual_views() {
        let folder = Tab::new(1, Location::Path(PathBuf::from("/etc")), View::List);
        assert_eq!(tab_target(&folder), Some(target::Target::Path(PathBuf::from("/etc"))));

        let trash = Tab::new(2, Location::Trash, View::List);
        assert_eq!(tab_target(&trash), Some(target::Target::Trash));

        let recents = Tab::new(3, Location::Recents, View::List);
        assert_eq!(tab_target(&recents), Some(target::Target::Recent));

        let starred = Tab::new_starred(4, View::List);
        assert_eq!(tab_target(&starred), Some(target::Target::Starred));

        let other = Tab::new_other_locations(5, View::List);
        assert_eq!(tab_target(&other), Some(target::Target::Network));
    }

    #[cfg(unix)]
    #[test]
    fn resolve_new_window_exe_recovers_from_deleted_binary_and_falls_back_to_path() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("lume-files-exe-resolve-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let updated_dir = dir.join("updated");
        let path_dir = dir.join("pathbin");
        std::fs::create_dir_all(&updated_dir).unwrap();
        std::fs::create_dir_all(&path_dir).unwrap();

        let make_exec = |p: &Path| {
            std::fs::write(p, b"#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        };

        // 1. Binary replaced in place: `/proc/self/exe` ends with ` (deleted)`,
        //    and the stripped path holds the updated executable.
        let replaced = updated_dir.join("lume-files");
        make_exec(&replaced);
        let deleted_exe = PathBuf::from(format!("{} (deleted)", replaced.display()));
        assert_eq!(
            resolve_new_window_exe(Some(&deleted_exe), Some(path_dir.as_os_str()), Some(&dir)),
            Some(replaced.clone())
        );

        // 2. Old path completely removed: falls back to PATH.
        std::fs::remove_file(&replaced).unwrap();
        let fallback_bin = path_dir.join("lume-files");
        make_exec(&fallback_bin);
        assert_eq!(
            resolve_new_window_exe(Some(&deleted_exe), Some(path_dir.as_os_str()), Some(&dir)),
            Some(fallback_bin)
        );

        // 3. Normal unreplaced executable is returned directly.
        make_exec(&replaced);
        assert_eq!(
            resolve_new_window_exe(Some(&replaced), Some(path_dir.as_os_str()), Some(&dir)),
            Some(replaced)
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn close_mode_transitions_handle_idle_wait_error_and_cancel() {
        let mut mode = CloseMode::None;
        assert_eq!(on_op_finished_close_action(&mut mode, false, false), CloseAction::KeepOpen);
        assert_eq!(mode, CloseMode::None);

        // WaitForFinish: stays open while other ops run, closes when last succeeds.
        mode = CloseMode::WaitForFinish;
        assert_eq!(on_op_finished_close_action(&mut mode, true, false), CloseAction::KeepOpen);
        assert_eq!(mode, CloseMode::WaitForFinish);
        assert_eq!(on_op_finished_close_action(&mut mode, false, false), CloseAction::CloseNow);
        assert_eq!(mode, CloseMode::None);

        // WaitForFinish: aborts deferred close on real error so user sees the error banner.
        mode = CloseMode::WaitForFinish;
        assert_eq!(on_op_finished_close_action(&mut mode, false, true), CloseAction::KeepOpen);
        assert_eq!(mode, CloseMode::None);

        // CancellingToClose: closes when cancelled ops finish cleanly without error.
        mode = CloseMode::CancellingToClose;
        assert_eq!(on_op_finished_close_action(&mut mode, true, false), CloseAction::KeepOpen);
        assert_eq!(mode, CloseMode::CancellingToClose);
        assert_eq!(on_op_finished_close_action(&mut mode, false, false), CloseAction::CloseNow);
        assert_eq!(mode, CloseMode::None);

        // Defect 2: CancellingToClose MUST abort closing and stay open if rollback
        // or cleanup reported a real error (never close over the error message).
        mode = CloseMode::CancellingToClose;
        assert_eq!(on_op_finished_close_action(&mut mode, false, true), CloseAction::KeepOpen);
        assert_eq!(mode, CloseMode::None);
        mode = CloseMode::CancellingToClose;
        assert_eq!(on_op_finished_close_action(&mut mode, true, true), CloseAction::KeepOpen);
        assert_eq!(mode, CloseMode::None);
    }

    #[test]
    fn dbus_open_during_deferred_close_cancels_wait_or_spawns_new_window() {
        assert_eq!(
            dbus_policy_for_close_mode(CloseMode::None),
            DbusClosePolicy::OpenHereAndCancelClose
        );
        assert_eq!(
            dbus_policy_for_close_mode(CloseMode::WaitForFinish),
            DbusClosePolicy::OpenHereAndCancelClose
        );
        assert_eq!(
            dbus_policy_for_close_mode(CloseMode::CancellingToClose),
            DbusClosePolicy::SpawnNewWindow
        );

        let (targets, tok) = dbus_event_targets(dbus::Event::Open {
            targets: vec![target::Target::Path(PathBuf::from("/tmp/folder"))],
            activation_token: "tok-123".into(),
        });
        assert_eq!(targets, vec![target::Target::Path(PathBuf::from("/tmp/folder"))]);
        assert_eq!(tok.as_deref(), Some("tok-123"));
    }

    #[test]
    fn close_stall_tracker_detects_zero_progress_without_auto_exit_and_resets_on_activity() {
        let mut tracker = CloseStallTracker::default();
        let threshold = Duration::from_secs(6);
        let slow_threshold = Duration::from_secs(60);
        let t0 = Instant::now();
        let sig0 = vec![(1, 0.25_f32.to_bits(), 0, 0)];

        let g1 = tracker.start(t0, sig0.clone());
        assert!(!tracker.stalled);

        // Stale timer generation is ignored.
        assert_eq!(
            tracker.on_timer(g1.wrapping_sub(1), t0 + threshold, sig0.clone(), false, threshold),
            StallCheck::Ignore
        );
        assert!(!tracker.stalled);

        // Progress event mid-window updates activity without spawning extra timers.
        let sig1 = vec![(1, 0.30_f32.to_bits(), 1, 0)];
        assert_eq!(tracker.note_activity(t0 + Duration::from_secs(4), sig1.clone()), None);

        // First timer fires at t0 + 6s: only 2s elapsed since activity -> rearm for remaining 4s.
        let check = tracker.on_timer(g1, t0 + threshold, sig1.clone(), false, threshold);
        let StallCheck::Rearm { generation: g2, delay } = check else {
            panic!("expected Rearm, got {check:?}");
        };
        assert_eq!(delay, Duration::from_secs(4));
        assert!(!tracker.stalled);

        // Defect 1: Activity bump (e.g. file synced or rollback step) keeps stall off
        // even when the progress bar float does not move at all.
        let sig2 = vec![(1, 0.30_f32.to_bits(), 2, 1)];
        let check = tracker.on_timer(g2, t0 + Duration::from_secs(10), sig2.clone(), false, slow_threshold);
        let StallCheck::Rearm { generation: g3, delay } = check else {
            panic!("expected Rearm on activity/phase change, got {check:?}");
        };
        assert_eq!(delay, slow_threshold);
        assert!(!tracker.stalled);

        // Defect 1: During Syncing/RollingBack, 25 s with zero activity (e.g. single
        // 200 MB file fsync on 10 MB/s USB stick) does NOT trigger stall yet; rearms
        // for the remaining 35 s of the 60 s window.
        let check = tracker.on_timer(g3, t0 + Duration::from_secs(35), sig2.clone(), false, slow_threshold);
        let StallCheck::Rearm { generation: g4, delay } = check else {
            panic!("expected Rearm at 25 s < 60 s slow threshold, got {check:?}");
        };
        assert_eq!(delay, Duration::from_secs(35));
        assert!(!tracker.stalled);

        // Waiting on an interactive Replace/Auth prompt is not an I/O stall.
        let check = tracker.on_timer(g4, t0 + Duration::from_secs(70), sig2.clone(), true, slow_threshold);
        let StallCheck::Rearm { generation: g5, delay } = check else {
            panic!("expected Rearm while waiting on user prompt, got {check:?}");
        };
        assert_eq!(delay, slow_threshold);
        assert!(!tracker.stalled);

        // Full 60 s threshold with zero activity and no prompt -> Stalled (exposes Close Anyway, never auto-exits).
        let check = tracker.on_timer(g5, t0 + Duration::from_secs(130), sig2.clone(), false, slow_threshold);
        assert_eq!(check, StallCheck::Stalled);
        assert!(tracker.stalled);
        assert!(!tracker.timer_armed);

        // Resuming activity clears stalled state and arms a fresh timer.
        let sig3 = vec![(1, 0.35_f32.to_bits(), 3, 0)];
        let g6 = tracker
            .note_activity(t0 + Duration::from_secs(135), sig3)
            .expect("must re-arm timer after recovering from stall");
        assert!(!tracker.stalled);
        assert!(tracker.timer_armed);

        // Reset invalidates any in-flight timer.
        tracker.reset();
        assert_eq!(
            tracker.on_timer(g6, t0 + Duration::from_secs(145), vec![], false, threshold),
            StallCheck::Ignore
        );
    }

    pub(crate) fn make_test_app() -> App {
        let flags = Flags {
            layout: Layout::default(),
            layout_from_settings: false,
            paths: vec![target::Target::Path(PathBuf::from("/tmp"))],
            settings: gsettings::Settings::default(),
            chooser: None,
        };
        let (app, _init_task) = <App as cosmic::Application>::init(Core::default(), flags);
        app
    }

    /// An app with one folder chosen. It is not on the disk, so Delete asks
    /// before anything, as Shift+Delete does, and touches nothing.
    fn app_with_a_choice() -> App {
        let mut app = make_test_app();
        let mut tab = Tab::new(9, Location::Path("/tmp/lume-files-keys".into()), View::List);
        let item = tab::tests::fake_item("/tmp/lume-files-keys/a", "a", true, 0, "inode/directory");
        let scan = Scan {
            tab: 9,
            scan_gen: tab.scan_gen,
            items: vec![item],
            modified: vec![String::new()],
            modified_full: vec![String::new()],
            free: None,
        };
        tab.scanned(scan, viewprefs::Columns::default());
        tab.select_all();
        *app.tab_mut() = tab;
        app
    }

    /// The keys that act on files: Delete, Shift+Delete, Cut, Paste, Paste to
    /// move, New Folder, Rename and Enter.
    fn acting_keys() -> Vec<(Modifiers, Key)> {
        let ctrl = |c: &str| (Modifiers::CTRL, Key::Character(c.into()));
        vec![
            (Modifiers::empty(), Key::Named(Named::Delete)),
            (Modifiers::SHIFT, Key::Named(Named::Delete)),
            ctrl("x"),
            ctrl("v"),
            (Modifiers::CTRL | Modifiers::ALT, Key::Character("v".into())),
            (Modifiers::CTRL | Modifiers::SHIFT, Key::Character("n".into())),
            (Modifiers::empty(), Key::Named(Named::F2)),
            (Modifiers::empty(), Key::Named(Named::Enter)),
        ]
    }

    /// With `cover` open over the folder, none of those keys does anything.
    fn deaf_under(cover: impl Fn(&mut App)) {
        for (mods, key) in acting_keys() {
            let mut app = app_with_a_choice();
            cover(&mut app);
            let had = (app.ops.has_dialog(), app.tab().rename.is_some());
            let task = app.on_key(mods, key.clone());
            assert_eq!(task.units(), 0, "{mods:?} {key:?}");
            assert_eq!((app.ops.has_dialog(), app.tab().rename.is_some()), had, "{mods:?} {key:?}");
            assert_eq!(app.tab().selected.len(), 1, "{mods:?} {key:?}");
            assert_eq!(app.tab().location.path_opt(), Some(&PathBuf::from("/tmp/lume-files-keys")), "{mods:?} {key:?}");
        }
    }

    #[test]
    fn delete_held_down_is_one_press() {
        let delete = || Key::Named(Named::Delete);
        assert!(heard(Modifiers::empty(), delete(), false).is_some());
        assert!(heard(Modifiers::empty(), delete(), true).is_none());
        assert!(heard(Modifiers::SHIFT, delete(), true).is_none());
        assert!(heard(Modifiers::empty(), Key::Named(Named::ArrowDown), true).is_some());
    }

    /// A folder on the disk with `names`, listed, and Quick Look on `shown`.
    struct Looking {
        app: App,
        dir: PathBuf,
    }

    impl Drop for Looking {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Looking {
        fn new(test: &str, names: &[&str], chosen: &[usize], shown: usize) -> Self {
            let dir = std::env::temp_dir().join(format!("lume-files-look-{test}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).expect("a folder");
            for name in names {
                let path = dir.join(name);
                std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
                std::fs::write(path, "x").expect("a file");
            }
            let mut app = make_test_app();
            *app.tab_mut() = Tab::new(9, Location::Path(dir.clone()), View::List);
            let mut this = Self { app, dir };
            this.scan();
            let tab = this.app.tab_mut();
            chosen.iter().for_each(|&pos| tab.click(pos, true, false));
            tab.put_cursor(shown);
            let _ = this.app.handle(Message::QuickLook);
            this
        }

        /// The folder is listed anew, the folders in it open.
        fn scan(&mut self) {
            fn under(dir: &Path, found: &mut Vec<PathBuf>) {
                for path in std::fs::read_dir(dir).expect("the folder").filter_map(|e| Some(e.ok()?.path())) {
                    if path.is_dir() {
                        under(&path, found);
                    }
                    found.push(path);
                }
            }
            let mut paths = Vec::new();
            under(&self.dir, &mut paths);
            paths.sort();
            let item = |path: &PathBuf| {
                let name = path.strip_prefix(&self.dir).expect("in it").to_str().expect("a name");
                tab::tests::fake_item(path.to_str().expect("a path"), name, false, 1, "text/plain")
            };
            let items: Vec<_> = paths.iter().map(item).collect();
            let dates = vec![String::new(); items.len()];
            let tab = self.app.tab_mut();
            let scan =
                Scan { tab: 9, scan_gen: tab.scan_gen, items, modified: dates.clone(), modified_full: dates, free: None };
            tab.scanned(scan, viewprefs::Columns::default());
            let _ = self.app.quick_look_follow();
        }

        fn delete(&mut self) -> usize {
            let _ = self.app.update(Message::Key(Modifiers::empty(), Key::Named(Named::Delete)));
            self.app.ops.close_blocking_count()
        }

        fn take(&self, name: &str) {
            let path = self.dir.join(name);
            if path.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) }.expect("it was there");
        }

        /// The operation `id` ends, having taken `name` away. The folder is
        /// not listed anew yet, as it is not when that is told.
        fn gone(&mut self, id: u64, name: &str) {
            self.take(name);
            let _ = self.app.update(Message::Op(ops::Event::Complete(id, Default::default())));
        }

        fn shown(&self) -> Option<&str> {
            self.app.quick_look.as_ref()?.path()?.file_name()?.to_str()
        }
    }

    #[test]
    fn quick_look_goes_on_as_what_it_shows_is_deleted() {
        let mut look = Looking::new("next", &["a", "b", "c"], &[1], 1);
        assert_eq!((look.delete(), look.shown()), (1, Some("b")));
        // Pressed again while it goes, or before the folder is listed anew: once.
        assert_eq!(look.delete(), 1);
        look.gone(0, "b");
        assert_eq!(look.shown(), Some("c"));
        look.scan();
        assert_eq!(look.shown(), Some("c"));
        assert_eq!(look.app.tab().selected_paths(), [look.dir.join("c")]);
        // The last one: back to the one before, and then nothing to show.
        assert_eq!(look.delete(), 1);
        look.gone(1, "c");
        look.scan();
        assert_eq!((look.delete(), look.shown()), (1, Some("a")));
        look.gone(2, "a");
        look.scan();
        assert_eq!(look.shown(), None);
    }

    #[test]
    fn what_an_operation_made_does_not_take_the_place_of_what_was_chosen_since() {
        let cases: [(&str, Option<fn(PathBuf) -> Message>); 4] = [
            ("a (Copy)", None),
            ("b", Some(|dir| Message::Click(dir.join("b")))),
            // A menu opened on what was chosen already.
            ("a", Some(|dir| Message::ContextItem(dir.join("a"), None))),
            ("", Some(|_| Message::EmptyClick)),
        ];
        for (i, (want, since)) in cases.into_iter().enumerate() {
            let mut look = Looking::new(&format!("made-{i}"), &["a", "b"], &[0], 0);
            look.app.quick_look = None;
            let to = look.dir.clone();
            let _ = look.app.ops.start(Operation::Copy { paths: vec![look.dir.join("a")], to });
            if let Some(since) = since {
                let _ = look.app.update(since(look.dir.clone()));
            }
            let copy = look.dir.join("a (Copy)");
            std::fs::write(&copy, "x").expect("a file");
            let made = cosmic_files::operation::OperationSelection { selected: vec![copy.clone()], ..Default::default() };
            let _ = look.app.update(Message::Op(ops::Event::Complete(0, made)));
            look.scan();
            let want: Vec<_> = Some(want).filter(|w| !w.is_empty()).map(|w| look.dir.join(w)).into_iter().collect();
            assert_eq!(look.app.tab().selected_paths(), want);
        }
    }

    #[test]
    fn quick_look_stays_on_what_could_not_be_deleted() {
        let mut look = Looking::new("failed", &["a", "b"], &[0], 0);
        assert_eq!(look.delete(), 1);
        let _ = look.app.update(Message::Op(ops::Event::Error(0, "no".into(), false)));
        assert!(look.app.look_next.is_none());
        look.scan();
        assert_eq!(look.shown(), Some("a"));
        // And it can be tried again.
        assert_eq!(look.delete(), 1);
    }

    #[test]
    fn of_many_chosen_quick_look_deletes_the_one_shown() {
        let mut look = Looking::new("many", &["a", "b", "c", "d"], &[0, 2, 3], 0);
        assert_eq!(look.delete(), 1);
        for name in ["b", "c", "d"] {
            assert!(!look.app.ops.is_deleting(&look.dir.join(name)), "{name}");
        }
        assert!(look.app.ops.is_deleting(&look.dir.join("a")));
        look.gone(0, "a");
        look.scan();
        // The next of those chosen, which stay so: not "b".
        assert_eq!(look.shown(), Some("c"));
        assert_eq!(look.app.tab().selected_paths(), [look.dir.join("c"), look.dir.join("d")]);
    }

    #[test]
    fn quick_look_does_not_go_into_the_folder_deleted() {
        let mut look = Looking::new("open", &["a", "b/x", "b/y", "c"], &[1], 1);
        assert_eq!((look.delete(), look.shown()), (1, Some("b")));
        look.gone(0, "b");
        assert_eq!(look.shown(), Some("c"));
        look.scan();
        assert_eq!(look.shown(), Some("c"));
    }

    #[test]
    fn listed_anew_before_the_end_quick_look_waits_for_it() {
        let mut look = Looking::new("early", &["a", "b", "c", "d"], &[0, 2, 3], 2);
        assert_eq!((look.delete(), look.shown()), (1, Some("c")));
        look.take("c");
        look.scan();
        assert_eq!(look.shown(), Some("c"));
        let _ = look.app.update(Message::Op(ops::Event::Complete(0, Default::default())));
        assert_eq!(look.shown(), Some("d"));
    }

    #[test]
    fn deleting_for_good_from_quick_look_asks_of_the_one_shown() {
        let mut look = Looking::new("for-good", &["a", "b"], &[0, 1], 0);
        let _ = look.app.update(Message::Key(Modifiers::SHIFT, Key::Named(Named::Delete)));
        assert!(look.app.ops.has_dialog() && look.app.look_next.is_some());
        let _ = look.app.on_escape();
        assert!(!look.app.ops.has_dialog(), "Escape gives up the question");
        look.scan();
        assert_eq!(look.shown(), Some("a"));
        let _ = look.app.on_escape();
        assert_eq!(look.shown(), None);
    }

    fn a_places_menu() -> places::BookmarkMenu {
        places::BookmarkMenu {
            path: "/tmp/lume-files-keys".into(),
            label: "keys".into(),
            point: Point::ORIGIN,
            hover: None,
        }
    }

    fn chooser_state() -> chooser::ChooserState {
        chooser::ChooserState::new(serde_json::from_str(r#"{"kind":"open_file"}"#).expect("a request"), None)
    }

    #[test]
    fn the_keys_act_on_the_folder_with_nothing_over_it() {
        for (mods, key) in acting_keys() {
            let mut app = app_with_a_choice();
            let task = app.on_key(mods, key.clone());
            let acted = task.units() > 0 || app.ops.has_dialog() || app.tab().rename.is_some();
            assert!(acted, "{mods:?} {key:?}");
        }
    }

    #[test]
    fn no_key_acts_on_the_folder_under_visible_columns() {
        deaf_under(|app| drop(app.handle(Message::ColumnsDialog(true))));
    }

    #[test]
    fn no_key_acts_on_the_folder_under_a_dialog() {
        deaf_under(|app| drop(app.handle(Message::PermanentlyDelete)));
    }

    #[test]
    fn no_key_acts_on_the_folder_under_the_choosers_replace() {
        deaf_under(|app| {
            let mut ch = chooser_state();
            ch.overwrite_confirm = Some("/tmp/lume-files-keys/a".into());
            app.chooser = Some(ch);
        });
    }

    #[test]
    fn a_key_under_a_menu_closes_it_and_no_more() {
        let open = |app: &mut App| app.menu = Some(menu::ContextMenu::new(menu::Kind::Empty, Point::ORIGIN));
        deaf_under(open);
        let mut app = app_with_a_choice();
        open(&mut app);
        let _ = app.on_key(Modifiers::empty(), Key::Named(Named::Delete));
        assert!(app.menu.is_none());
    }

    /// The keys go about the item's menu and choose in it, and the folder hears
    /// none of them.
    #[test]
    fn the_keys_go_about_a_menu() {
        use menu_ui::Row;
        fn press(app: &mut App, key: Named) -> menu::ContextMenu {
            let _ = app.on_key(Modifiers::empty(), Key::Named(key));
            assert!(app.tab().selected.len() == 1 && app.tab().cursor == app_with_a_choice().tab().cursor, "{key:?}: the folder heard it");
            app.menu.expect("it stays open")
        }
        fn label(app: &App) -> String {
            let menu = app.menu.expect("open");
            match app.menu_rows(&menu).into_iter().nth(usize::from(menu.hover.expect("a row"))) {
                Some(Row::Action { label, message: Some(_), .. }) => label.into_owned(),
                Some(Row::Sub { label, .. }) => label.into(),
                _ => panic!("it stops on a row that does nothing"),
            }
        }
        fn go_to(app: &mut App, want: &str) {
            for _ in 0..40 {
                press(app, Named::ArrowDown);
                if label(app) == want {
                    return;
                }
            }
            panic!("no {want}");
        }
        let open = |kind| {
            let mut app = app_with_a_choice();
            app.menu = Some(menu::ContextMenu::new(kind, Point::ORIGIN));
            app
        };
        // Around the ends and back.
        let mut app = open(menu::Kind::Item);
        let first = press(&mut app, Named::ArrowDown).hover;
        assert!(first.is_some());
        let last = press(&mut app, Named::ArrowUp).hover;
        assert!(last > first && press(&mut app, Named::ArrowDown).hover == first);
        assert!(press(&mut app, Named::End).hover == last && press(&mut app, Named::Home).hover == first);
        // Enter with no row lit is nothing; on one it is as a press on it.
        let mut app = open(menu::Kind::Item);
        assert_eq!(press(&mut app, Named::Enter).hover, None);
        go_to(&mut app, "Rename");
        let _ = app.on_key(Modifiers::empty(), Key::Named(Named::Enter));
        assert!(app.menu.is_none() && app.tab().rename.is_some());
        // Into a submenu and out of it, and choosing there.
        let mut app = open(menu::Kind::Folder);
        go_to(&mut app, "Sort By");
        let on = app.menu.unwrap().hover;
        assert!(press(&mut app, Named::ArrowLeft).sub.is_none());
        let inside = press(&mut app, Named::ArrowRight);
        assert_eq!((inside.sub, inside.sub_hover, inside.hover), (Some(menu_ui::Sub::SortBy), Some(0), on));
        assert_eq!(press(&mut app, Named::ArrowRight).sub_hover, Some(0));
        let next = press(&mut app, Named::ArrowDown);
        assert_eq!((next.sub_hover, next.hover), (Some(1), on));
        let back = press(&mut app, Named::ArrowLeft);
        assert_eq!((back.sub, back.sub_hover, back.hover), (None, None, on));
        assert_eq!(press(&mut app, Named::Enter).sub, Some(menu_ui::Sub::SortBy));
        // Escape closes all of it.
        let _ = app.on_escape();
        assert!(app.menu.is_none() && app.tab().selected.len() == 1);
        // One opened with the pointer goes as the arrows leave its row.
        let mut app = open(menu::Kind::Folder);
        go_to(&mut app, "Sort By");
        let _ = app.update(Message::MenuSubToggle(menu_ui::Sub::SortBy));
        let _ = app.update(Message::MenuHover(menu::Pane::Main, menu_ui::Hover::Exit));
        let moved = press(&mut app, Named::ArrowDown);
        assert!(moved.sub.is_none() && moved.hover > on);
        // The other menus too.
        for kind in [menu::Kind::Empty, menu::Kind::Folder, menu::Kind::View] {
            let mut app = open(kind);
            let first = press(&mut app, Named::ArrowDown).hover;
            assert!(first.is_some() && press(&mut app, Named::ArrowDown).hover != first, "{kind:?}");
        }
        let mut app = app_with_a_choice();
        app.bookmark_menu = Some(a_places_menu());
        for _ in 0..3 {
            let _ = app.on_key(Modifiers::empty(), Key::Named(Named::ArrowDown));
        }
        assert_eq!(app.bookmark_menu.as_ref().and_then(|m| m.hover), Some(2));
        let _ = app.on_key(Modifiers::empty(), Key::Named(Named::Enter));
        assert!(app.bookmark_menu.is_none() && app.bookmark_rename.is_some());
    }

    #[test]
    fn a_key_under_a_places_menu_closes_it_and_no_more() {
        deaf_under(|app| app.bookmark_menu = Some(a_places_menu()));
    }

    #[test]
    fn a_key_under_the_choosers_filters_closes_them_and_no_more() {
        deaf_under(|app| {
            let mut ch = chooser_state();
            ch.filter_menu_open = true;
            app.chooser = Some(ch);
        });
    }

    /// In `nevoa` its rows have the arrows and Enter; a letter closes it.
    #[test]
    fn the_arrows_leave_the_choosers_filters_open() {
        let mut app = app_with_a_choice();
        let mut open = |key: Key| {
            let mut ch = chooser_state();
            ch.filter_menu_open = true;
            app.chooser = Some(ch);
            let _ = app.on_key(Modifiers::empty(), key);
            app.chooser.as_ref().is_some_and(|c| c.filter_menu_open)
        };
        for key in [Named::ArrowDown, Named::ArrowUp, Named::Home, Named::End, Named::Enter] {
            assert_eq!(open(Key::Named(key)), look::nevoa(), "{key:?}");
        }
        assert!(!open(Key::Character("a".into())));
    }

    /// Escape is told twice, in either order: one layer closes, and what is
    /// behind it stays.
    #[test]
    fn escape_closes_the_front_layer_alone() {
        fn escape(app: &mut App, key_first: bool) {
            for key in [key_first, !key_first] {
                let _ = if key {
                    app.on_key(Modifiers::empty(), Key::Named(Named::Escape))
                } else {
                    app.on_escape()
                };
            }
        }
        for key_first in [true, false] {
            let mut app = app_with_a_choice();
            app.menu = Some(menu::ContextMenu::new(menu::Kind::Empty, Point::ORIGIN));
            app.menu_popup = Some(window::Id::unique());
            escape(&mut app, key_first);
            assert!(app.menu.is_none() && app.tab().selected.len() == 1, "menu, key first: {key_first}");
            assert!(app.menu_popup.is_none(), "the menu's popup, key first: {key_first}");

            let mut app = app_with_a_choice();
            app.bookmark_menu = Some(a_places_menu());
            app.menu_popup = Some(window::Id::unique());
            escape(&mut app, key_first);
            assert!(app.bookmark_menu.is_none() && app.tab().selected.len() == 1, "places menu, key first: {key_first}");
            assert!(app.menu_popup.is_none(), "the places menu's popup, key first: {key_first}");

            let mut app = app_with_a_choice();
            let _ = app.handle(Message::QuickLook);
            app.menu = Some(menu::ContextMenu::new(menu::Kind::Empty, Point::ORIGIN));
            escape(&mut app, key_first);
            assert!(app.menu.is_none() && app.quick_look.is_some(), "over Quick Look, key first: {key_first}");

            let mut app = app_with_a_choice();
            let mut ch = chooser_state();
            ch.filter_menu_open = true;
            app.chooser = Some(ch);
            let task = app.on_key(Modifiers::empty(), Key::Named(Named::Escape));
            assert_eq!(task.units(), 0);
            assert!(app.chooser.as_ref().is_some_and(|c| c.filter_menu_open), "on_escape closes the filters");
            escape(&mut app, key_first);
            assert!(app.chooser.as_ref().is_some_and(|c| !c.filter_menu_open), "filters, key first: {key_first}");
            assert_eq!(app.tab().selected.len(), 1);
        }
    }

    #[test]
    fn no_key_acts_on_the_folder_while_a_name_or_a_path_is_typed() {
        deaf_under(|app| drop(app.handle(Message::RenameStart)));
        deaf_under(|app| {
            app.bookmark_rename = Some(places::BookmarkRename {
                path: "/tmp/lume-files-keys".into(),
                text: "keys".into(),
                id: cosmic::widget::Id::unique(),
            });
        });
        deaf_under(|app| app.path_edit = Some(pathbar::PathEdit::new("/tmp/".into())));
    }

    #[test]
    fn the_wheel_zooms_a_step_per_notch_and_gathers_the_rest() {
        use iced::mouse::ScrollDelta::{Lines, Pixels};
        let mut acc = 0.0;
        let mut turn = |d| wheel_step(&mut acc, d);
        let lines = |y| Lines { x: 0.0, y };
        let px = |y| Pixels { x: 0.0, y };
        assert_eq!((turn(lines(1.0)), turn(lines(-1.0)), turn(lines(1.0))), (1, -1, 1));
        // A high-resolution wheel: eighths of a notch.
        let eighths: Vec<i8> = (0..16).map(|_| turn(lines(0.125))).collect();
        assert_eq!(eighths.iter().filter(|s| **s == 1).count(), 2);
        assert_eq!((eighths[7], eighths[15]), (1, 1));
        // A touchpad: 40 px a step, one step at a time.
        assert_eq!((turn(px(15.0)), turn(px(15.0)), turn(px(15.0)), turn(px(300.0)), turn(px(5.0))), (0, 0, 1, 1, 0));
        // Turned back, it starts over.
        assert_eq!((turn(px(34.0)), turn(px(-20.0)), turn(px(-20.0))), (0, 0, -1));
        assert_eq!((turn(lines(0.0)), turn(px(f32::NAN))), (0, 0));
    }

    #[test]
    fn a_pinch_zooms_as_far_as_the_fingers_go() {
        use PinchPhase::{Cancelled, Ended, Moved, Started};
        // From one spread to another in 60 moves, as the compositor tells it:
        // the difference from the last one.
        fn moves(pinch: &mut Pinch, from: f32, to: f32) -> i32 {
            let at = |k: i32| from + (to - from) * k as f32 / 60.0;
            (1..=60).map(|k| i32::from(pinch.step(Moved, at(k) - at(k - 1)))).sum()
        }
        fn gesture(pinch: &mut Pinch, to: f32, end: PinchPhase) -> i32 {
            assert_eq!(pinch.step(Started, 0.0), 0);
            let steps = moves(pinch, 1.0, to);
            assert_eq!(pinch.step(end, 0.0), 0);
            steps
        }
        // ln 2.2 / ln 1.2 = 4.3, spreading and closing alike, one gesture
        // right after another.
        let mut pinch = Pinch::default();
        for (to, steps) in [(2.2, 4), (1.0 / 2.2, -4), (1.0 / 2.2, -4), (2.2, 4), (1.15, 0), (1.15, 0), (1.0 / 1.15, 0)] {
            assert_eq!(gesture(&mut pinch, to, Ended), steps, "to {to}");
        }
        // One the compositor took away leaves nothing to the next.
        assert_eq!(gesture(&mut pinch, 2.2, Cancelled), 4);
        assert_eq!(gesture(&mut pinch, 1.0 / 2.2, Ended), -4);
        // There and back without lifting the fingers.
        pinch.step(Started, 0.0);
        assert_eq!((moves(&mut pinch, 1.0, 2.2), moves(&mut pinch, 2.2, 1.0)), (4, -4));
        // Turned back, what was left the other way is gone.
        pinch.step(Started, 0.0);
        assert_eq!([0.19, -0.19, -0.05].map(|d| pinch.step(Moved, d)), [0, 0, -1]);
        // One big move goes as far as many small ones.
        pinch.step(Started, 0.0);
        assert_eq!([1.2, -1.2].map(|d| pinch.step(Moved, d)), [4, -4]);
        // A scale that cannot be: the rest of the gesture does nothing, the
        // next one does.
        for wrong in [-1.0, -1.5, f32::NAN, f32::INFINITY] {
            pinch.step(Started, 0.0);
            assert_eq!([wrong, 1.0, 1.0, -0.5].map(|d| pinch.step(Moved, d)), [0; 4], "{wrong}");
            pinch.step(Ended, 0.0);
            assert_eq!(gesture(&mut pinch, 2.2, Ended), 4);
        }
        // One whose start was not seen (under a menu) does nothing.
        assert_eq!(moves(&mut pinch, 1.0, 2.2), 0);
    }

    #[test]
    fn a_zoom_and_back_ends_where_it_began() {
        let mut app = make_test_app();
        app.window_h = 700.0;
        let items: Vec<_> = (0..300)
            .map(|i| tab::tests::fake_item(&format!("/tmp/f{i:03}"), &format!("f{i:03}"), false, 1, "text/plain"))
            .collect();
        let n = items.len();
        let (tab, scan_gen) = (app.tab().id, app.tab().scan_gen);
        app.tab_mut().scanned(
            tab::Scan {
                tab,
                scan_gen,
                items,
                modified: vec![String::new(); n],
                modified_full: vec![String::new(); n],
                free: None,
            },
            viewprefs::Columns::default(),
        );
        app.tab_mut().viewport_h = 600.0;
        for view in [View::List, View::Grid] {
            app.tab_mut().view = view;
            app.tab_mut().scroll_y = 900.0;
            let at = Some(Point::new(200.0, 400.0));
            // Not by `apply_zoom`: a test writes no settings.
            let mut zoom = |step: u8, at: Option<Point>| {
                app.clock = Instant::now();
                let from = app.effective_layout();
                app.prefs.set_zoom(view, step);
                let _ = app.start_zoom(from, at);
                let run = app.zoom_pin.run;
                // The last frame.
                app.clock += Duration::from_secs(1);
                app.prune(app.clock);
                app.hold_zoom();
                assert_eq!((app.zoom_pin.run, app.zoom_pin.y), (run, app.tab().scroll_y));
                assert!(app.zoom_hold.is_none_or(|h| !h.live));
                app.tab().scroll_y
            };
            let mut seen = Vec::new();
            for step in [5, 6, 7, 8, 7, 6, 5, 4, 0, 4] {
                seen.push(zoom(step, at));
            }
            assert!(seen[0] > 900.0 && seen[3] > seen[2], "{view:?} {seen:?}");
            assert!((seen[7] - 900.0).abs() < 0.6 && (seen[9] - 900.0).abs() < 0.6, "{view:?} {seen:?}");
        }
    }

    /// The menu takes the keyboard from the window, which looks as it did; and
    /// the right button on another file, with it open, opens that one's.
    #[test]
    fn the_window_is_the_one_in_use_while_its_menu_is_open() {
        use cosmic::Application;
        let mut app = make_test_app();
        let id = window::Id::unique();
        app.core.set_main_window_id(Some(id));
        let _ = app.update(Message::WindowFocus(id, true));
        assert!(app.active_window());
        let _ = app.update(Message::ContextEmpty(Some(Point::new(300.0, 300.0))));
        let _ = app.update(Message::WindowFocus(id, false));
        assert!(app.menu_popup.is_some());
        assert_eq!(app.active_window(), look::nevoa());
        let first = app.menu_popup;
        let _ = app.update(Message::ContextEmpty(Some(Point::new(400.0, 500.0))));
        assert!(app.menu_popup.is_some() && app.menu_popup != first, "it opens where the pointer is now");
        assert_eq!(app.active_window(), look::nevoa());
        let _ = app.update(Message::MenuClose);
        assert!(app.menu_popup.is_none() && !app.active_window());
        let _ = app.update(Message::WindowFocus(id, true));
        assert!(app.active_window());
    }

    /// Keys let go in another window are never told here (R-F43 #1): a
    /// Shift held over would move the next drag across disks.
    #[test]
    fn keys_let_go_elsewhere_do_not_stay_held() {
        use cosmic::Application;
        let _turn = dnd::MODS_TURN.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let held = || dnd::Mods::now();
        let mut app = make_test_app();
        let id = window::Id::unique();
        app.core.set_main_window_id(Some(id));

        // Our drag with Shift: the drop gives the keyboard to the window it
        // lands on before that one asks for our data. Still held until the
        // drag ends, then forgotten.
        let _ = app.update(Message::WindowFocus(id, true));
        let _ = app.update(Message::Modifiers(Modifiers::SHIFT));
        app.own_drag = true;
        let _ = app.update(Message::WindowFocus(id, false));
        assert!(app.modifiers.shift());
        assert_eq!(held(), dnd::Mods { ctrl: false, shift: true });
        let _ = app.update(Message::FileDragEnd);
        assert!(app.modifiers.is_empty());
        assert_eq!(held(), dnd::Mods::default());

        // No drag of ours: losing the keyboard forgets them at once.
        let _ = app.update(Message::WindowFocus(id, true));
        let _ = app.update(Message::Modifiers(Modifiers::CTRL));
        assert_eq!(held(), dnd::Mods { ctrl: true, shift: false });
        let _ = app.update(Message::WindowFocus(id, false));
        assert!(app.modifiers.is_empty());
        assert_eq!(held(), dnd::Mods::default());

        // A drag that ends with the window focused keeps what is held.
        let _ = app.update(Message::WindowFocus(id, true));
        let _ = app.update(Message::Modifiers(Modifiers::CTRL));
        app.own_drag = true;
        let _ = app.update(Message::FileDragEnd);
        assert!(app.modifiers.control());
        dnd::set_modifiers(false, false);
    }

    /// Ctrl+Shift's drop (R-F43 #4): every link is tried, none to nothing,
    /// a taken name gets "alias", and what failed is told.
    #[test]
    fn links_are_all_tried_and_never_to_nothing() {
        let dir = std::env::temp_dir().join(format!("lume-files-links-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("to")).unwrap();
        std::fs::write(dir.join("a"), b"a").unwrap();
        std::fs::write(dir.join("b"), b"b").unwrap();
        std::fs::write(dir.join("to/b"), b"taken").unwrap();
        let paths = [dir.join("gone"), dir.join("a"), dir.join("b")];
        let failed = make_links(&paths, &dir.join("to"));
        assert_eq!(failed.len(), 1, "{failed:?}");
        assert!(failed[0].contains("gone"));
        assert!(dir.join("to/gone").symlink_metadata().is_err());
        assert_eq!(std::fs::read_link(dir.join("to/a")).unwrap(), dir.join("a"));
        assert_eq!(std::fs::read_link(dir.join("to/b alias")).unwrap(), dir.join("b"));
        assert_eq!(std::fs::read(dir.join("to/b")).unwrap(), b"taken");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A tab springs open only for the hover that asked (R-F43 #6): left
    /// and come back to, its first timer does not open it early.
    #[test]
    fn a_tab_springs_open_only_for_the_hover_that_asked() {
        use cosmic::Application;
        let mut app = make_test_app();
        app.tabs.push(Tab::new(99, Location::Path(PathBuf::from("/usr")), View::List));
        let gen_of = |app: &App| app.drop_hover_gen;
        let _ = app.update(Message::DropHover(Some(DropHover::Tab(1))));
        let first = gen_of(&app);
        let _ = app.update(Message::DropHover(None));
        let _ = app.update(Message::DropHover(Some(DropHover::Tab(1))));
        let again = gen_of(&app);
        assert_ne!(first, again);
        // The first hover's timer: nothing.
        let _ = app.update(Message::DropSpring(first, 1));
        assert_eq!(app.active, 0);
        // The hover still there: it opens.
        let _ = app.update(Message::DropSpring(again, 1));
        assert_eq!(app.active, 1);
    }

    #[test]
    fn app_dbus_message_enforces_close_policy_on_wait_and_cancelling() {
        use cosmic::Application;
        use cosmic_files::operation::Controller;

        let mut app = make_test_app();
        let ctrl = Controller::default();
        app.ops.insert_test_op(
            1,
            Operation::Copy {
                paths: vec![PathBuf::from("/tmp/src")],
                to: PathBuf::from("/tmp/dst"),
            },
            ctrl,
            0.3,
        );

        // 1. WaitForFinish + Message::Dbus(Open) MUST cancel deferred close and open here.
        let _ = app.begin_deferred_close(CloseMode::WaitForFinish);
        assert_eq!(app.close_mode, CloseMode::WaitForFinish);
        let tabs_before = app.tabs.len();
        let _ = app.update(Message::Dbus(dbus::Event::Open {
            targets: vec![target::Target::Path(PathBuf::from("/usr"))],
            activation_token: String::new(),
        }));
        assert_eq!(
            app.close_mode,
            CloseMode::None,
            "Defect 6: Message::Dbus in WaitForFinish must cancel deferred close"
        );
        assert_eq!(app.tabs.len(), tabs_before + 1, "Message::Dbus must open requested folder here");

        // 2. CancellingToClose + Message::Dbus(Open) MUST spawn a new window with the token
        //    and NOT open a tab in the closing window.
        *TEST_SPAWNED_WINDOWS.lock().unwrap() = Some(Vec::new());
        let _ = app.begin_deferred_close(CloseMode::CancellingToClose);
        let tabs_cancelling = app.tabs.len();
        let _ = app.update(Message::Dbus(dbus::Event::Open {
            targets: vec![target::Target::Path(PathBuf::from("/var"))],
            activation_token: "tok-cancel-1".into(),
        }));
        let spawned = TEST_SPAWNED_WINDOWS.lock().unwrap().take().unwrap();
        assert_eq!(app.close_mode, CloseMode::CancellingToClose);
        assert_eq!(
            app.tabs.len(),
            tabs_cancelling,
            "Defect 6: Message::Dbus in CancellingToClose must not open tab in closing window"
        );
        assert_eq!(
            spawned,
            vec![(
                vec![target::Target::Path(PathBuf::from("/var"))],
                Some("tok-cancel-1".to_string()),
            )],
            "Defect 6: Message::Dbus in CancellingToClose must spawn --new-window with token"
        );
    }

    #[test]
    fn app_close_stall_threshold_and_activity_event_wiring() {
        use cosmic::Application;
        use cosmic_files::operation::{Controller, ControllerPhase};

        let mut app = make_test_app();
        let ctrl = Controller::default();
        app.ops.insert_test_op(
            9,
            Operation::Copy {
                paths: vec![PathBuf::from("/tmp/src")],
                to: PathBuf::from("/tmp/dst"),
            },
            ctrl.clone(),
            0.4,
        );

        assert_eq!(app.close_stall_threshold(), Duration::from_secs(6));
        ctrl.set_phase(ControllerPhase::Syncing);
        assert_eq!(
            app.close_stall_threshold(),
            Duration::from_secs(60),
            "Defect 6: close_stall_threshold must return 60 s in Syncing"
        );
        ctrl.set_phase(ControllerPhase::RollingBack);
        assert_eq!(
            app.close_stall_threshold(),
            Duration::from_secs(60),
            "Defect 6: close_stall_threshold must return 60 s in RollingBack"
        );
        ctrl.set_finishing();
        assert_eq!(
            app.close_stall_threshold(),
            Duration::from_secs(60),
            "Defect 6: close_stall_threshold must return 60 s in Finishing"
        );

        // Event::Activity through App::update clears stall and re-arms timer.
        let _ = app.begin_deferred_close(CloseMode::WaitForFinish);
        app.close_stall.stalled = true;
        app.close_stall.timer_armed = false;
        ctrl.bump_activity();
        let task = app.update(Message::Op(ops::Event::Activity(9)));
        assert!(
            !app.close_stall.stalled,
            "Defect 6: Message::Op(Event::Activity) must clear stalled state"
        );
        assert!(
            task.units() > 0,
            "Defect 6: Message::Op(Event::Activity) must re-arm stall check timer"
        );

        // CloseStallCheck in slow phase must honor the 60 s ceiling (NOT 6 s!).
        let gen1 = app.close_stall.generation;
        app.close_stall.last_activity = Some(Instant::now() - Duration::from_secs(12));
        let rearm_task = app.update(Message::CloseStallCheck(gen1));
        assert!(
            !app.close_stall.stalled,
            "CloseStallCheck at 12 s in slow phase must NOT trip 6 s stall"
        );
        assert!(rearm_task.units() > 0, "CloseStallCheck must re-arm for remaining slow window");

        let gen2 = app.close_stall.generation;
        app.close_stall.last_activity = Some(Instant::now() - Duration::from_secs(61));
        let _ = app.update(Message::CloseStallCheck(gen2));
        assert!(
            app.close_stall.stalled,
            "CloseStallCheck past 60 s in slow phase must surface Close Anyway"
        );
    }

    #[test]
    fn app_rename_submit_preserves_input_and_warns_during_cancelling_to_close() {
        use cosmic::Application;
        use cosmic_files::operation::Controller;

        let mut app = make_test_app();
        app.ops.insert_test_op(
            3,
            Operation::Copy {
                paths: vec![PathBuf::from("/tmp/src")],
                to: PathBuf::from("/tmp/dst"),
            },
            Controller::default(),
            0.5,
        );
        let _ = app.begin_deferred_close(CloseMode::CancellingToClose);
        let dir = std::env::temp_dir().join(format!("lume-rename-cancel-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let orig = dir.join("old.txt");
        let _ = std::fs::write(&orig, b"hi");
        app.tab_mut().rename = Some(tab::Rename {
            from: orig.clone(),
            text: "my-new-name.txt".into(),
            id: widget::Id::unique(),
            opened: Instant::now(),
        });

        let _ = app.update(Message::RenameSubmit);

        assert_eq!(
            app.tab().rename.as_ref().map(|r| r.text.as_str()),
            Some("my-new-name.txt"),
            "Defect 3: RenameSubmit during Cancel & Close must keep the field open with typed text"
        );
        assert!(
            app.ops
                .error_messages()
                .iter()
                .any(|m| m.contains("cannot start a new operation")),
            "Defect 3: RenameSubmit refusal must show a one-line notice, got {:?}",
            app.ops.error_messages()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
