//! Compositor state & actions: talks to Hyprland over its Unix sockets by
//! default, or seamlessly to `lume-comp` via `lume-wm` when `LUME_COMP_SOCK`
//! is set or `HYPRLAND_INSTANCE_SIGNATURE` is absent and
//! `$XDG_RUNTIME_DIR/lume-comp.sock` exists.
//!
//! No hyprctl processes: both sockets are read directly.

use std::collections::BTreeMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use lume_wm::{CompositorKind, WmAction, WmState};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;
use tokio::time::Instant;

pub fn is_lume_comp() -> bool {
    lume_wm::detect_compositor() == CompositorKind::LumeComp
}

pub(crate) fn socket_dir() -> String {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default();
    format!("{runtime}/hypr/{sig}")
}

/// One request (`j/monitors`, `dispatch ...`) and its whole answer.
pub async fn request(req: &str) -> std::io::Result<String> {
    if is_lume_comp() {
        return request_lume_comp(req).await;
    }
    let mut s = UnixStream::connect(format!("{}/.socket.sock", socket_dir())).await?;
    s.write_all(req.as_bytes()).await?;
    let mut out = String::new();
    s.read_to_string(&mut out).await?;
    Ok(out)
}

/// The Dock's bottom-edge barrier on an output with another right below it:
/// the part `[a, b]` (% of the upper output's width, or everything but it
/// when `inside` is false) holds the pointer so that resting there reveals
/// the Dock. `mode` is 0 off, 1 soft, 2 firm. Hyprland does it in the
/// `lume_winanim` plugin (when it is loaded), lume-comp by itself.
///
/// Returns whether the compositor took it. On lume-comp the barrier lasts as
/// long as this process (`edge_barrier` keeps a connection for it, and sends
/// it again when lume-comp comes back); the plugin keeps the last one.
pub async fn set_edge_barrier(barrier: crate::edge_barrier::Barrier) -> bool {
    if is_lume_comp() {
        return crate::edge_barrier::keep(barrier, Duration::from_secs(2)).await;
    }
    let crate::edge_barrier::Barrier { enabled, a, b, inside, mode, .. } = barrier;
    request(&edge_barrier_lua(enabled, a, b, inside, mode)).await.is_ok()
}

fn edge_barrier_lua(enabled: bool, a: f64, b: f64, inside: bool, mode: u8) -> String {
    format!(
        "eval if hl.get_config(\"plugin.lume_winanim.edge_barrier_enabled\") ~= nil then \
         hl.config({{ plugin = {{ lume_winanim = {{ edge_barrier_enabled = {enabled}, \
         edge_barrier_a = {a:.1}, edge_barrier_b = {b:.1}, \
         edge_barrier_inside = {inside}, edge_barrier_mode = {mode} }} }} }}) end"
    )
}

async fn request_lume_comp(req: &str) -> std::io::Result<String> {
    if let Some(expr) = req.strip_prefix("dispatch ") {
        dispatch_lume_comp(expr).await?;
        return Ok("ok".into());
    }
    match req {
        "j/monitors" | "j/monitors all" => {
            let wm = lume_wm::lume_comp::snapshot().await?;
            let state = state_from_wm(&wm);
            serde_json::to_string(&state.monitors).map_err(std::io::Error::other)
        }
        "j/workspaces" => {
            let wm = lume_wm::lume_comp::snapshot().await?;
            let mut state = state_from_wm(&wm);
            state.workspaces.extend(state.specials);
            serde_json::to_string(&state.workspaces).map_err(std::io::Error::other)
        }
        "j/clients" => {
            let wm = lume_wm::lume_comp::snapshot().await?;
            let state = state_from_wm(&wm);
            serde_json::to_string(&state.clients).map_err(std::io::Error::other)
        }
        "j/activeworkspace" => {
            let wm = lume_wm::lume_comp::snapshot().await?;
            let state = state_from_wm(&wm);
            let name = state
                .workspace(state.active)
                .map(|w| w.name.clone())
                .unwrap_or_else(|| if state.active > 0 { state.active.to_string() } else { String::new() });
            serde_json::to_string(&WorkspaceRef { id: state.active, name }).map_err(std::io::Error::other)
        }
        "j/activewindow" => {
            let wm = lume_wm::lume_comp::snapshot().await?;
            let state = state_from_wm(&wm);
            match state.clients.into_iter().find(|c| c.focus_history_id == 0) {
                Some(client) => serde_json::to_string(&client).map_err(std::io::Error::other),
                None => Ok("{}".into()),
            }
        }
        "j/workspacerules" => Ok("[]".into()),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            format!("hypr request `{req}` is not supported on lume-comp"),
        )),
    }
}

/// A dispatch on `lume-comp`: an error for one it has no [`WmAction`] for, which is not
/// done, as well as for one it refused.
async fn dispatch_lume_comp(expr: &str) -> std::io::Result<()> {
    let Some(mut action) = parse_lua_dispatch(expr) else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            format!("no lume-comp action for the dispatch `{expr}`"),
        ));
    };
    // Resolve implicit focused window target when Lua omitted an explicit address.
    let needs_focused = match &action {
        WmAction::CloseWindow { id }
        | WmAction::MinimizeWindow { id }
        | WmAction::ToggleFloat { id }
        | WmAction::ToggleFullscreen { id } => id.is_empty(),
        _ => false,
    };
    if needs_focused
        && let Ok(wm) = lume_wm::lume_comp::snapshot().await
        && let Some(focused) = wm.focused_window.filter(|s| !s.is_empty()).or_else(|| {
            wm.windows.iter().find(|w| w.focused).map(|w| w.id.clone())
        })
    {
        match &mut action {
            WmAction::CloseWindow { id }
            | WmAction::MinimizeWindow { id }
            | WmAction::ToggleFloat { id }
            | WmAction::ToggleFullscreen { id } => *id = focused,
            _ => {}
        }
    }
    lume_wm::lume_comp::send_action(action).await
}

/// A dispatch: Hyprland 0.57 takes a Lua expression (`hl.dsp.focus({ workspace = 3 })`).
/// On `lume-comp`, common Lua expressions are translated into [`WmAction`]s; one that is not is
/// not done, and said so in the log.
pub async fn dispatch(expr: &str) {
    if is_lume_comp() {
        if let Err(err) = dispatch_lume_comp(expr).await {
            log::warn!("lume-comp dispatch failed: {err}");
        }
        return;
    }
    if let Err(err) = request(&format!("dispatch {expr}")).await {
        log::warn!("hyprland dispatch failed: {err}");
    }
}

/// Ends the session: on `lume-comp` its `end_session`, as Super+Shift+E does; on Hyprland its
/// `exit` dispatch. The error says why it could not, in words for the screen.
pub async fn end_session() -> Result<(), String> {
    if is_lume_comp() {
        return lume_wm::lume_comp::send_action(WmAction::EndSession)
            .await
            .map_err(|err| end_session_error(&err.to_string()));
    }
    request("dispatch hl.dsp.exit()").await.map(|_| ()).map_err(|err| err.to_string())
}

/// What to say when `lume-comp` did not end the session: one from before `end_session` refuses
/// it as an unknown request.
fn end_session_error(err: &str) -> String {
    if err.contains("unknown variant") {
        "this lume-comp is too old for it. Super+Shift+E logs out.".to_string()
    } else {
        err.to_string()
    }
}

/// Normalizes a window identifier for `lume-comp` IPC (`"win-2"`),
/// trimming whitespace and stripping any accidental `"0x"` / `"0X"` prefix
/// (matching `lume-comp`'s `LumeState::normalize_window_id`).
pub fn normalize_lume_comp_id(address: &str) -> String {
    let trimmed = address.trim();
    if trimmed.is_empty() || trimmed == "0x0" || trimmed == "0X0" {
        return String::new();
    }
    trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed)
        .to_string()
}

/// Focuses a workspace by number.
pub async fn focus_workspace(id: i32) {
    if is_lume_comp() {
        if let Err(err) = lume_wm::lume_comp::send_action(WmAction::FocusWorkspace { id }).await {
            log::warn!("lume-comp focus_workspace({id}) failed: {err}");
        }
        return;
    }
    dispatch(&format!("hl.dsp.focus({{ workspace = {id} }})")).await;
}

/// Focuses (and raises) a window by address ("0x..." or `lume-comp` window id).
pub async fn focus_window(address: &str) {
    if is_lume_comp() {
        let id = normalize_lume_comp_id(address);
        if id.is_empty() {
            return;
        }
        if let Err(err) = lume_wm::lume_comp::send_action(WmAction::FocusWindow { id }).await {
            log::warn!("lume-comp focus_window({address}) failed: {err}");
        }
        return;
    }
    dispatch(&format!("hl.dsp.focus({{ window = \"address:{address}\" }})")).await;
}

/// Restores a minimized window on `lume-comp` (or moves it back on Hyprland).
pub async fn restore_window(address: &str, workspace: i32) {
    if is_lume_comp() {
        let id = normalize_lume_comp_id(address);
        if id.is_empty() {
            return;
        }
        if let Err(err) = lume_wm::lume_comp::send_action(WmAction::RestoreWindow { id }).await {
            log::warn!("lume-comp restore_window({address}) failed: {err}");
        }
        return;
    }
    let ws = workspace.max(1);
    dispatch(&format!(
        "hl.dsp.window.move({{ window = 'address:{address}', workspace = {ws}, follow = true }})"
    ))
    .await;
}

/// Activates a window from the window switcher: restores it first if minimized,
/// then focuses and raises it (and switches workspace if needed).
pub async fn activate_window(address: &str, minimized_origin: Option<i32>) {
    if is_lume_comp() {
        let id = normalize_lume_comp_id(address);
        if id.is_empty() {
            return;
        }
        if minimized_origin.is_some()
            && let Err(err) = lume_wm::lume_comp::send_action(WmAction::RestoreWindow { id: id.clone() }).await
        {
            log::warn!("lume-comp restore_window({address}) failed: {err}");
        }
        if let Err(err) = lume_wm::lume_comp::send_action(WmAction::FocusWindow { id }).await {
            log::warn!("lume-comp focus_window({address}) failed: {err}");
        }
        return;
    }
    let sel = format!("'address:{address}'");
    let back = minimized_origin
        .map(|n| format!("hl.dispatch(hl.dsp.window.move({{window={sel}, workspace={n}, follow=false}})) "))
        .unwrap_or_default();
    let body = format!(
        "{back}hl.dispatch(hl.dsp.focus({{window={sel}}})) hl.dispatch(hl.dsp.window.alter_zorder({{mode='top', window={sel}}})) "
    );
    let cmd = format!("function() if WithoutWorkspaceAnim then WithoutWorkspaceAnim(function() {body}end) else {body}end end");
    dispatch(&cmd).await;
}

/// Closes a window by address ("0x..." or `lume-comp` window id).
pub async fn close_window(address: &str) {
    if is_lume_comp() {
        let id = normalize_lume_comp_id(address);
        if id.is_empty() {
            return;
        }
        if let Err(err) = lume_wm::lume_comp::send_action(WmAction::CloseWindow { id }).await {
            log::warn!("lume-comp close_window({address}) failed: {err}");
        }
        return;
    }
    dispatch(&format!("hl.dsp.window.close({{ window = 'address:{address}' }})")).await;
}

/// Minimizes a window by address ("0x..." or `lume-comp` window id).
pub async fn minimize_window(address: &str, workspace: i32) {
    if is_lume_comp() {
        let id = normalize_lume_comp_id(address);
        if id.is_empty() {
            return;
        }
        if let Err(err) = lume_wm::lume_comp::send_action(WmAction::MinimizeWindow { id }).await {
            log::warn!("lume-comp minimize_window({address}) failed: {err}");
        }
        return;
    }
    let ws = workspace.max(1);
    let sel = format!("'address:{address}'");
    dispatch(&format!(
        "function() if MinimizeWindow then MinimizeWindow({sel}) else hl.dispatch(hl.dsp.window.move({{window={sel}, workspace='special:min{ws}', follow=false}})) end end"
    ))
    .await;
}

/// Brings a window forward as the QML shell does: back from its minimized
/// workspace (special:min<N>) when there, then focused and raised, in one
/// dispatch (two would race on the socket).
pub async fn raise_window(address: &str, workspace: &str) {
    if is_lume_comp() {
        let origin = workspace.strip_prefix("special:min").and_then(|n| n.parse::<i32>().ok());
        activate_window(address, origin).await;
        return;
    }
    dispatch(&format!("function() {} end", raise_lua(address, workspace))).await;
}

/// `raise_window` with the pointer left where it is, whatever the config
/// says of warping: the dock's clicks.
pub async fn raise_window_in_place(address: &str, workspace: &str) {
    if is_lume_comp() {
        let origin = workspace.strip_prefix("special:min").and_then(|n| n.parse::<i32>().ok());
        activate_window(address, origin).await;
        return;
    }
    dispatch(&in_place_lua(&raise_lua(address, workspace))).await;
}

/// `body` run with every way the focus has of moving the pointer off, and
/// put back as it was read, an error or not. `focus` warps as it runs
/// (Hyprland 0.57.2, `Actions::focus`, `changeWorkspace`), so one call is
/// enough; a warp set to 2 (force) ignores `no_warps`, hence all of them.
fn in_place_lua(body: &str) -> String {
    format!(
        "function() local was, off = {{}}, {{}} \
         for k, v in pairs({{ no_warps = true, warp_on_change_workspace = 0, warp_on_monitor_change = 0, warp_on_toggle_special = 0 }}) do \
         local now = hl.get_config('cursor.' .. k) if now ~= nil then was[k] = now off[k] = v end end \
         hl.config({{ cursor = off }}) \
         local ok, err = pcall(function() {body} end) \
         hl.config({{ cursor = was }}) \
         if not ok then error(err, 0) end end"
    )
}

fn raise_lua(address: &str, workspace: &str) -> String {
    let sel = format!("'address:{address}'");
    let back = workspace
        .strip_prefix("special:min")
        .and_then(|n| n.parse::<i32>().ok())
        .map(|n| format!("hl.dispatch(hl.dsp.window.move({{window={sel}, workspace={n}, follow=false}})) "))
        .unwrap_or_default();
    format!(
        "{back}hl.dispatch(hl.dsp.focus({{window={sel}}})) hl.dispatch(hl.dsp.window.alter_zorder({{mode='top', window={sel}}}))"
    )
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Monitor {
    #[serde(default, deserialize_with = "null_as_default")]
    pub id: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub description: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub x: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub y: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub width: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub height: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub scale: f64,
    #[serde(default, deserialize_with = "null_as_default")]
    pub transform: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub reserved: [i32; 4],
    #[serde(default, deserialize_with = "null_as_default")]
    pub focused: bool,
    #[serde(rename = "activeWorkspace", default, deserialize_with = "null_as_default")]
    pub active_workspace: WorkspaceRef,
    /// The EDID's model ("U28E590"), "" when it has none.
    #[serde(default, deserialize_with = "null_as_default")]
    pub model: String,
    /// Hz.
    #[serde(rename = "refreshRate", default, deserialize_with = "null_as_default")]
    pub refresh: f64,
    /// The maker ("Samsung Electric Company"), "" for a laptop panel.
    #[serde(default, deserialize_with = "null_as_default")]
    pub make: String,
    #[serde(rename = "specialWorkspace", default, deserialize_with = "null_as_default")]
    pub special_workspace: WorkspaceRef,
}

impl Monitor {
    /// Logical layout size with snapped scale, rounding, and rotation applied;
    /// falls back to 1920x1080 while a new monitor still has no size or scale
    /// (`Hypr.logicalSize`).
    pub fn logical_size(&self) -> (f32, f32) {
        if !self.scale.is_finite() || self.scale <= 0.0 || self.width <= 0 || self.height <= 0 {
            return (1920.0, 1080.0);
        }
        let rotated = self.transform.rem_euclid(2) == 1;
        let (w, h) = if rotated { (self.height, self.width) } else { (self.width, self.height) };
        let sc = crate::monitors::snap_scale(self.scale);
        ((f64::from(w) / sc).round() as f32, (f64::from(h) / sc).round() as f32)
    }
}

/// Hyprland reports a special workspace (`special:min7`) with `"id": null`:
/// one such entry failed the whole `workspaces` parse, and the bar lost
/// every workspace pill as soon as a window was minimized. Null reads as 0,
/// which `retain(|w| w.id > 0)` drops after specials are split out.
pub(crate) fn null_as_default<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceRef {
    #[serde(default, deserialize_with = "null_as_default")]
    pub id: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    #[serde(default, deserialize_with = "null_as_default")]
    pub id: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub monitor: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub windows: u32,
    /// The workspace's last focused window ("0x0" for none).
    #[serde(rename = "lastwindow", default, deserialize_with = "null_as_default")]
    pub last_window: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Client {
    pub address: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub class: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub title: String,
    #[serde(default, deserialize_with = "null_as_default")]
    pub workspace: WorkspaceRef,
    #[serde(default, deserialize_with = "null_as_default")]
    pub at: [i32; 2],
    #[serde(default, deserialize_with = "null_as_default")]
    pub size: [i32; 2],
    #[serde(default, deserialize_with = "null_as_default")]
    pub floating: bool,
    /// On every desktop of its monitor.
    #[serde(default, deserialize_with = "null_as_default")]
    pub pinned: bool,
    /// Its monitor's id.
    #[serde(default, deserialize_with = "null_as_default")]
    pub monitor: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub mapped: bool,
    #[serde(default, deserialize_with = "null_as_default")]
    pub hidden: bool,
    #[serde(rename = "focusHistoryID", default, deserialize_with = "null_as_default")]
    pub focus_history_id: i32,
}

#[derive(Debug, Clone, Deserialize)]
struct Rule {
    #[serde(rename = "workspaceString", default, deserialize_with = "null_as_default")]
    workspace: String,
    #[serde(default, deserialize_with = "null_as_default")]
    monitor: String,
}

/// Everything the bar shows of Hyprland.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub monitors: Vec<Monitor>,
    pub workspaces: Vec<Workspace>,
    /// Special workspaces (`special:...`), separated before filtering numbered ones.
    pub specials: Vec<Workspace>,
    pub clients: Vec<Client>,
    /// The focused workspace's id.
    pub active: i32,
    /// Each numbered workspace's home monitor (the workspace rules: three
    /// screens 1-6 | 7-12 | 13-18, two 1-7 | 8-14, or whatever the split is).
    pub homes: BTreeMap<i32, String>,
}

impl State {
    /// The highest workspace number the monitor split gives a home.
    pub fn limit(&self) -> i32 {
        self.homes.keys().copied().max().unwrap_or(10)
    }

    pub fn workspace(&self, id: i32) -> Option<&Workspace> {
        self.workspaces.iter().find(|w| w.id == id)
    }

    /// The monitor a workspace number belongs to: its home, else where it is.
    pub fn monitor_of(&self, id: i32) -> Option<&str> {
        self.homes
            .get(&id)
            .filter(|m| self.monitors.iter().any(|x| &x.name == *m))
            .map(String::as_str)
            .or_else(|| self.workspace(id).map(|w| w.monitor.as_str()))
    }

    /// The windows of workspace `id`, minimized ones (in `special:min<id>`)
    /// included, left to right; the flag is true for minimized ones.
    pub fn windows_of(&self, id: i32) -> Vec<(&Client, bool)> {
        let min = format!("special:min{id}");
        let mut out: Vec<(&Client, bool)> = self
            .clients
            .iter()
            .filter(|c| c.mapped && (c.workspace.id == id || c.workspace.name == min))
            .map(|c| (c, c.workspace.name == min))
            .collect();
        out.sort_by_key(|(c, min)| (*min, c.at[0], c.at[1]));
        out
    }

    /// The mapped windows currently in the default special workspace (`special:special`).
    pub fn special_windows(&self) -> Vec<(&Client, bool)> {
        let mut out: Vec<(&Client, bool)> = self
            .clients
            .iter()
            .filter(|c| c.mapped && c.workspace.name == "special:special")
            .map(|c| (c, false))
            .collect();
        out.sort_by_key(|(c, _)| (c.at[0], c.at[1]));
        out
    }

    /// Whether the default special workspace (`special:special`) is open on any monitor.
    pub fn special_open(&self) -> bool {
        self.monitors.iter().any(|m| m.special_workspace.name == "special:special")
    }

    /// The numbers the bar shows, grouped by monitor left to right: every
    /// home number with several screens; with one, only those in use. A
    /// number past the split shows while something is on it.
    pub fn slots(&self) -> Vec<(String, Vec<i32>)> {
        let single = self.monitors.len() <= 1;
        let in_use = |id: i32| {
            self.workspace(id).is_some()
                || self.clients.iter().any(|c| c.workspace.name == format!("special:min{id}"))
        };
        let mut ids: Vec<i32> = (1..=self.limit()).filter(|&id| !single || in_use(id) || id == self.active).collect();
        for w in &self.workspaces {
            if w.id > self.limit() && !ids.contains(&w.id) {
                ids.push(w.id);
            }
        }
        let mut monitors: Vec<&Monitor> = self.monitors.iter().collect();
        monitors.sort_by_key(|m| (m.x, m.y));
        let mut groups: Vec<(String, Vec<i32>)> = monitors.iter().map(|m| (m.name.clone(), Vec::new())).collect();
        let mut loose = Vec::new();
        for id in ids {
            match self.monitor_of(id).and_then(|m| groups.iter_mut().find(|(n, _)| n == m)) {
                Some((_, list)) => list.push(id),
                None => loose.push(id),
            }
        }
        groups.retain(|(_, l)| !l.is_empty());
        if !loose.is_empty() {
            groups.push((String::new(), loose));
        }
        for (_, list) in &mut groups {
            list.sort();
        }
        groups
    }
}

/// Where the pointer is, in the layout's logical pixels.
pub async fn cursor() -> Option<(i32, i32)> {
    if is_lume_comp() {
        return None;
    }
    #[derive(Deserialize)]
    struct Cursor {
        x: i32,
        y: i32,
    }
    let at: Cursor = serde_json::from_str(&request("j/cursorpos").await.ok()?).ok()?;
    Some((at.x, at.y))
}

/// The windows now, titles included (the bar's state reads them again only
/// on the events that change what it shows; a title change is not one).
pub async fn clients() -> Vec<Client> {
    if is_lume_comp() {
        return match lume_wm::lume_comp::snapshot().await {
            Ok(wm) => state_from_wm(&wm).clients,
            Err(err) => {
                log::warn!("lume-comp clients snapshot failed: {err}");
                Vec::new()
            }
        };
    }
    let Ok(out) = request("j/clients").await else { return Vec::new() };
    let all: Vec<serde_json::Value> = serde_json::from_str(&out).unwrap_or_default();
    all.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect()
}

/// Maps a [`WmState`] snapshot from `lume-comp` into [`State`] preserving the
/// exact field semantics expected by `lume-bar`, Dock, Topbar, Workspaces,
/// Overview, and Switcher.
pub fn state_from_wm(wm: &WmState) -> State {
    let ws_name = |id: i32| -> String {
        wm.workspaces
            .iter()
            .find(|w| w.id == id && !w.name.is_empty())
            .map(|w| w.name.clone())
            .unwrap_or_else(|| if id > 0 { id.to_string() } else { String::new() })
    };

    let output_id = |name: &str| -> i32 {
        wm.outputs.iter().find(|o| o.name == name).map(|o| o.id).unwrap_or(0)
    };

    let any_output_focused = wm.outputs.iter().any(|o| o.focused);
    let monitors: Vec<Monitor> = wm
        .outputs
        .iter()
        .map(|o| {
            let description = match (o.make.trim().is_empty(), o.model.trim().is_empty()) {
                (false, false) => format!("{} {}", o.make.trim(), o.model.trim()),
                (false, true) => o.make.trim().to_string(),
                (true, false) => o.model.trim().to_string(),
                (true, true) => o.name.clone(),
            };
            let focused =
                o.focused || (!any_output_focused && !wm.focused_output.is_empty() && o.name == wm.focused_output);
            Monitor {
                id: o.id,
                name: o.name.clone(),
                description,
                x: o.x,
                y: o.y,
                width: o.width,
                height: o.height,
                scale: if o.scale.is_finite() && o.scale > 0.0 { o.scale } else { 1.0 },
                transform: o.transform,
                reserved: [0; 4],
                focused,
                active_workspace: WorkspaceRef {
                    id: o.active_workspace,
                    name: ws_name(o.active_workspace),
                },
                model: o.model.clone(),
                refresh: o.refresh_hz,
                make: o.make.clone(),
                special_workspace: WorkspaceRef::default(),
            }
        })
        .collect();

    let mut next_history_id = 1i32;
    let clients: Vec<Client> = wm
        .windows
        .iter()
        .map(|w| {
            let is_focused = !w.minimized
                && (w.focused || wm.focused_window.as_deref() == Some(w.id.as_str()));
            let focus_history_id = if is_focused {
                0
            } else {
                let id = next_history_id;
                next_history_id += 1;
                id
            };
            let workspace = if w.minimized {
                WorkspaceRef { id: 0, name: format!("special:min{}", w.workspace_id.max(1)) }
            } else {
                WorkspaceRef { id: w.workspace_id, name: ws_name(w.workspace_id) }
            };
            Client {
                address: w.id.clone(),
                class: w.app_id.clone(),
                title: w.title.clone(),
                workspace,
                at: [w.x, w.y],
                size: [w.width, w.height],
                floating: w.floating,
                pinned: false,
                monitor: output_id(&w.output),
                mapped: true,
                hidden: w.minimized,
                focus_history_id,
            }
        })
        .collect();

    let mut workspaces: Vec<Workspace> = wm
        .workspaces
        .iter()
        .map(|ws| {
            let name = if ws.name.is_empty() { ws.id.to_string() } else { ws.name.clone() };
            let last_window = wm
                .windows
                .iter()
                .find(|w| w.workspace_id == ws.id && !w.minimized && w.focused)
                .or_else(|| wm.windows.iter().find(|w| w.workspace_id == ws.id && !w.minimized))
                .map(|w| w.id.clone())
                .unwrap_or_else(|| "0x0".to_string());
            Workspace {
                id: ws.id,
                name,
                monitor: ws.output.clone(),
                windows: ws.windows.max(0) as u32,
                last_window,
            }
        })
        .collect();
    let specials: Vec<Workspace> =
        workspaces.iter().filter(|w| w.name.starts_with("special:")).cloned().collect();
    workspaces.retain(|w| w.id > 0);

    let active = monitors
        .iter()
        .find(|m| m.focused && m.active_workspace.id > 0)
        .map(|m| m.active_workspace.id)
        .or_else(|| wm.workspaces.iter().find(|w| w.active && w.id > 0).map(|w| w.id))
        .or_else(|| monitors.first().map(|m| m.active_workspace.id).filter(|&id| id > 0))
        .unwrap_or(-1);

    let homes: BTreeMap<i32, String> = wm
        .workspaces
        .iter()
        .filter(|w| w.id > 0 && !w.output.is_empty())
        .map(|w| (w.id, w.output.clone()))
        .collect();

    State { monitors, workspaces, specials, clients, active, homes }
}

/// Translates common Hyprland Lua dispatch expressions used by the Dock,
/// window menu, overview, and keybinds into [`WmAction`]s for `lume-comp`.
pub fn parse_lua_dispatch(expr: &str) -> Option<WmAction> {
    let trimmed = expr.trim();

    if let Some(idx) = trimmed.find("hl.dsp.exec_cmd(") {
        let rest = &trimmed[idx + "hl.dsp.exec_cmd(".len()..];
        let cmd = extract_lua_string(rest)?;
        return Some(WmAction::Exec { cmd });
    }

    if trimmed.contains("hl.dsp.window.close(") || trimmed.contains("hl.dsp.close(") {
        let id = extract_window_address(trimmed).unwrap_or_default();
        return Some(WmAction::CloseWindow { id });
    }

    if trimmed.contains("MinimizeWindow(")
        || (trimmed.contains("hl.dsp.window.move(") && trimmed.contains("special:min"))
    {
        let id = extract_window_address(trimmed).unwrap_or_default();
        return Some(WmAction::MinimizeWindow { id });
    }

    if trimmed.contains("hl.dsp.window.move(")
        && let Some(workspace) = extract_workspace_id(trimmed)
        && workspace > 0
    {
        let id = extract_window_address(trimmed).unwrap_or_default();
        // Combined move-to-workspace + focus is the Hyprland restore-from-minimized pattern.
        if trimmed.contains("hl.dsp.focus(") && !id.is_empty() {
            return Some(WmAction::RestoreWindow { id });
        }
        return Some(WmAction::MoveWindowToWorkspace { id, workspace });
    }

    if trimmed.contains("hl.dsp.window.fullscreen(") {
        let id = extract_window_address(trimmed).unwrap_or_default();
        return Some(WmAction::ToggleFullscreen { id });
    }

    if trimmed.contains("hl.dsp.window.float(") || trimmed.contains("FloatToggle(") {
        let id = extract_window_address(trimmed).unwrap_or_default();
        return Some(WmAction::ToggleFloat { id });
    }

    if trimmed.contains("hl.dsp.exit(") {
        return Some(WmAction::EndSession);
    }

    if trimmed.contains("hl.dsp.focus(") {
        if let Some(id) = extract_window_address(trimmed) {
            return Some(WmAction::FocusWindow { id });
        }
        if let Some(id) = extract_workspace_id(trimmed) {
            return Some(WmAction::FocusWorkspace { id });
        }
    }

    None
}

fn extract_lua_string(s: &str) -> Option<String> {
    let rest = s.trim_start();
    let quote = rest.chars().next()?;
    if quote != '"' && quote != '\'' {
        return None;
    }
    let mut out = String::new();
    let mut chars = rest[quote.len_utf8()..].chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next()? {
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                other => out.push(other),
            }
        } else if ch == quote {
            return Some(out);
        } else {
            out.push(ch);
        }
    }
    None
}

fn extract_window_address(expr: &str) -> Option<String> {
    for marker in ["\"address:", "'address:"] {
        if let Some(idx) = expr.find(marker) {
            let quote = marker.as_bytes()[0] as char;
            let rest = &expr[idx + marker.len()..];
            if let Some(end) = rest.find(quote) {
                let raw = &rest[..end];
                // Defensively strip accidental `0x` prepended to `lume-comp` IDs like `win-2`.
                let cleaned = raw.strip_prefix("0x").filter(|r| r.starts_with("win-")).unwrap_or(raw);
                return Some(cleaned.to_string());
            }
        }
    }
    None
}

fn extract_workspace_id(expr: &str) -> Option<i32> {
    let bytes = expr.as_bytes();
    let key = "workspace";
    let mut start = 0;
    while let Some(rel) = expr[start..].find(key) {
        let idx = start + rel;
        let prev_ok = idx == 0 || {
            let b = bytes[idx - 1];
            !(b.is_ascii_alphanumeric() || b == b'_')
        };
        let after = idx + key.len();
        if prev_ok {
            let rest = expr[after..].trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let rest = rest.trim_start().trim_start_matches(['"', '\'']);
                let num_len = rest
                    .bytes()
                    .enumerate()
                    .take_while(|&(i, b)| b.is_ascii_digit() || (i == 0 && b == b'-'))
                    .count();
                if num_len > 0
                    && let Ok(id) = rest[..num_len].parse::<i32>()
                {
                    return Some(id);
                }
            }
        }
        start = after;
    }
    None
}

async fn read_state() -> std::io::Result<State> {
    let (monitors, workspaces, clients, active, rules) = tokio::try_join!(
        request("j/monitors"),
        request("j/workspaces"),
        request("j/clients"),
        request("j/activeworkspace"),
        request("j/workspacerules"),
    )?;
    /// A list, one entry at a time: an entry Hyprland reports in a shape we
    /// do not read is dropped alone, not with the whole list (a single
    /// special workspace once emptied the bar).
    fn parse<T: serde::de::DeserializeOwned>(s: &str) -> std::io::Result<Vec<T>> {
        let all: Vec<serde_json::Value> = serde_json::from_str(s).map_err(std::io::Error::other)?;
        Ok(all.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect())
    }
    let rules: Vec<Rule> = serde_json::from_str(&rules).unwrap_or_default();
    let mut workspaces: Vec<Workspace> = parse(&workspaces)?;
    let specials: Vec<Workspace> =
        workspaces.iter().filter(|w| w.name.starts_with("special:")).cloned().collect();
    workspaces.retain(|w| w.id > 0);
    Ok(State {
        monitors: parse(&monitors)?,
        workspaces,
        specials,
        clients: parse(&clients)?,
        active: serde_json::from_str::<WorkspaceRef>(&active).map(|w| w.id).unwrap_or(-1),
        homes: rules
            .into_iter()
            .filter(|r| !r.monitor.is_empty())
            .filter_map(|r| Some((r.workspace.parse().ok()?, r.monitor)))
            .collect(),
    })
}

/// `lume-comp`'s live state, one subscription for the whole process: every
/// service reading it shares the same socket and the same decoded messages.
pub(crate) fn wm_states() -> watch::Receiver<WmState> {
    static SHARED: Mutex<Option<watch::Receiver<WmState>>> = Mutex::new(None);
    let mut shared = SHARED.lock().unwrap_or_else(PoisonError::into_inner);
    // An error means its task is gone (with the runtime that had it).
    if let Some(rx) = shared.as_ref().filter(|rx| rx.has_changed().is_ok()) {
        return rx.clone();
    }
    let rx = lume_wm::lume_comp::subscribe();
    *shared = Some(rx.clone());
    rx
}

/// How a state differs from the one on screen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    None,
    /// Only where windows are, how big, or what they are titled.
    Quiet,
    Now,
}

/// `lume-comp` sends its state once per frame while a window is dragged or
/// resized, and for every title a terminal's spinner sets. Each state
/// published redraws every window of the bar, which shows neither at rest (the
/// overview, previews and switcher read them when open).
fn change(shown: &State, next: &State) -> Change {
    if shown == next {
        return Change::None;
    }
    let State { monitors, workspaces, specials, clients, active, homes } = next;
    let same_but_clients = *monitors == shown.monitors
        && *workspaces == shown.workspaces
        && *specials == shown.specials
        && *active == shown.active
        && *homes == shown.homes
        && clients.len() == shown.clients.len();
    if same_but_clients && clients.iter().zip(&shown.clients).all(|(a, b)| same_but_place(a, b)) {
        Change::Quiet
    } else {
        Change::Now
    }
}

fn same_but_place(a: &Client, b: &Client) -> bool {
    let Client {
        address,
        class,
        title,
        workspace,
        at: _,
        size: _,
        floating,
        pinned,
        monitor,
        mapped,
        hidden,
        focus_history_id,
    } = a;
    *address == b.address
        && *class == b.class
        // A window without a class goes by its title in the bar.
        && (!class.trim().is_empty() || *title == b.title)
        && *workspace == b.workspace
        && *floating == b.floating
        && *pinned == b.pinned
        && *monitor == b.monitor
        && *mapped == b.mapped
        && *hidden == b.hidden
        && *focus_history_id == b.focus_history_id
}

/// A quiet change is published once no other came for this long...
const QUIET: Duration = Duration::from_millis(150);
/// ...or this long after the first one held back.
const QUIET_MAX: Duration = Duration::from_secs(2);

struct Held {
    state: State,
    since: Instant,
    last: Instant,
}

impl Held {
    fn due(&self) -> Instant {
        (self.last + QUIET).min(self.since + QUIET_MAX)
    }
}

async fn follow_lume_comp(tx: watch::Sender<State>, mut wm: watch::Receiver<WmState>) {
    let mut held: Option<Held> = None;
    let mut first = true;
    loop {
        if !std::mem::take(&mut first) {
            let due = held.as_ref().map(Held::due);
            tokio::select! {
                () = tx.closed() => return,
                res = wm.changed() => if res.is_err() { return },
                () = async { tokio::time::sleep_until(due.unwrap()).await }, if due.is_some() => {
                    if let Some(h) = held.take() {
                        publish(&tx, h.state);
                    }
                    continue;
                }
            }
        }
        let next = {
            let wm = wm.borrow_and_update();
            if wm.compositor.is_empty() && wm.outputs.is_empty() {
                // Nothing heard from the compositor yet.
                continue;
            }
            state_from_wm(&wm)
        };
        let change = change(&tx.borrow(), &next);
        match change {
            Change::None => held = None,
            Change::Now => {
                held = None;
                publish(&tx, next);
            }
            Change::Quiet => {
                let now = Instant::now();
                let since = held.as_ref().map_or(now, |h| h.since);
                held = Some(Held { state: next, since, last: now });
            }
        }
    }
}

/// Starts the watcher: the state now, then again after every burst of
/// events (coalesced over 12 ms). Reconnects when the compositor goes away.
pub fn spawn() -> watch::Receiver<State> {
    if is_lume_comp() {
        let (tx, rx) = watch::channel(State::default());
        tokio::spawn(follow_lume_comp(tx, wm_states()));
        return rx;
    }

    let (tx, rx) = watch::channel(State::default());
    tokio::spawn(async move {
        loop {
            if let Ok(state) = read_state().await {
                publish(&tx, state);
            }
            let Ok(stream) = UnixStream::connect(format!("{}/.socket2.sock", socket_dir())).await else {
                tokio::time::sleep(Duration::from_secs(1)).await;
                continue;
            };
            let mut lines = BufReader::new(stream).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) if relevant(&line) => {}
                    Ok(Some(_)) => continue,
                    _ => break,
                }
                // Many events come together (a window moving fires several).
                let deadline = tokio::time::sleep(Duration::from_millis(12));
                tokio::pin!(deadline);
                loop {
                    tokio::select! {
                        _ = &mut deadline => break,
                        line = lines.next_line() => if !matches!(line, Ok(Some(_))) { break },
                    }
                }
                match read_state().await {
                    Ok(state) => publish(&tx, state),
                    Err(err) => log::warn!("hyprland state: {err}"),
                }
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    });
    rx
}

/// Sends `state` when it differs from the last one.
pub(crate) fn publish<T: PartialEq>(tx: &watch::Sender<T>, state: T) {
    tx.send_if_modified(|s| {
        if *s == state {
            false
        } else {
            *s = state;
            true
        }
    });
}

/// Events that change what the bar shows (focus changes update the active app
/// chip immediately; pure title/layout/submap churn does not).
fn relevant(line: &str) -> bool {
    let name = line.split(">>").next().unwrap_or("");
    !matches!(name, "windowtitle" | "windowtitlev2" | "activelayout" | "submap")
}

#[cfg(test)]
mod null_id_tests {
    use super::*;

    #[test]
    fn a_window_raised_in_place_puts_the_cursor_options_back() {
        let lua = in_place_lua(&raise_lua("0xab", "special:min3"));
        let at = |what: &str| lua.find(what).unwrap_or_else(|| panic!("{what} in {lua}"));
        // Read, off, the body guarded, back, and only then the error.
        let steps = ["hl.get_config", "cursor = off", "pcall(", "workspace=3", "hl.dsp.focus", "alter_zorder", "cursor = was", "error("];
        assert!(steps.windows(2).all(|w| at(w[0]) < at(w[1])), "{lua}");
        assert!(!raise_lua("0xab", "3").contains("window.move"));
    }

    #[test]
    fn special_workspace_with_null_id_parses() {
        let json = r#"[{"id":1,"name":"1","monitor":"eDP-1","windows":1},
                      {"id":null,"name":"special:min7","monitor":"HDMI-A-1","windows":2}]"#;
        let ws: Vec<Workspace> = serde_json::from_str(json).unwrap();
        assert_eq!(ws.len(), 2);
        assert_eq!(ws[1].id, 0);
        // Any field null, and a client without its address (dropped alone).
        let json = r#"[{"address":"0x1","class":null,"title":null,"workspace":{"id":null,"name":null},
                        "at":null,"size":[1,2],"floating":null,"focusHistoryID":null},
                       {"class":"x"}]"#;
        let all: Vec<serde_json::Value> = serde_json::from_str(json).unwrap();
        let clients: Vec<Client> = all.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect();
        assert_eq!(clients.len(), 1);
        assert_eq!(clients[0].class, "");
        assert_eq!(clients[0].size, [1, 2]);
        let r: WorkspaceRef = serde_json::from_str(r#"{"address":"special:min7","type":"special","name":"special:min7"}"#).unwrap();
        assert_eq!(r.id, 0);
    }

    #[test]
    fn monitor_logical_size_snaps_scale_rounds_and_swaps_rotated() {
        let m = Monitor { width: 3840, height: 2160, scale: 1.33, transform: 0, ..Default::default() };
        assert_eq!(m.logical_size(), (2880.0, 1620.0));
        let rot = Monitor { width: 3840, height: 2160, scale: 1.33, transform: 1, ..Default::default() };
        assert_eq!(rot.logical_size(), (1620.0, 2880.0));
        let eighth = Monitor { width: 3840, height: 2160, scale: 1.88, transform: 3, ..Default::default() };
        assert_eq!(eighth.logical_size(), (1152.0, 2048.0));
        let qhd = Monitor { width: 2560, height: 1440, scale: 1.5, transform: 0, ..Default::default() };
        assert_eq!(qhd.logical_size(), (1707.0, 960.0));
    }

    #[test]
    fn the_edge_barrier_lua_is_what_the_plugin_reads() {
        assert_eq!(
            edge_barrier_lua(true, 30.0, 70.5, false, 2),
            "eval if hl.get_config(\"plugin.lume_winanim.edge_barrier_enabled\") ~= nil then \
             hl.config({ plugin = { lume_winanim = { edge_barrier_enabled = true, \
             edge_barrier_a = 30.0, edge_barrier_b = 70.5, \
             edge_barrier_inside = false, edge_barrier_mode = 2 } } }) end"
        );
    }

    #[test]
    fn state_from_wm_maps_outputs_workspaces_clients_and_minimized() {
        let wm = WmState {
            compositor: "lume-comp".into(),
            outputs: vec![lume_wm::WmOutput {
                id: 1,
                name: "eDP-1".into(),
                make: "BOE".into(),
                model: "NV140".into(),
                serial: "S1".into(),
                x: 0,
                y: 0,
                width: 2880,
                height: 1800,
                refresh_hz: 120.0,
                scale: 2.0,
                transform: 0,
                focused: true,
                active_workspace: 2,
                modes: vec![],
                mirror: None,
            }],
            workspaces: vec![
                lume_wm::WmWorkspace { id: 1, name: "1".into(), output: "eDP-1".into(), active: false, windows: 1 },
                lume_wm::WmWorkspace { id: 2, name: "2".into(), output: "eDP-1".into(), active: true, windows: 2 },
            ],
            windows: vec![
                lume_wm::WmWindow {
                    id: "w-1".into(),
                    app_id: "kitty".into(),
                    title: "shell".into(),
                    workspace_id: 2,
                    output: "eDP-1".into(),
                    x: 10,
                    y: 20,
                    width: 800,
                    height: 600,
                    focused: true,
                    floating: false,
                    fullscreen: false,
                    minimized: false,
                    pid: 0,
                },
                lume_wm::WmWindow {
                    id: "w-2".into(),
                    app_id: "firefox".into(),
                    title: "Browser".into(),
                    workspace_id: 2,
                    output: "eDP-1".into(),
                    x: 50,
                    y: 60,
                    width: 1000,
                    height: 700,
                    focused: false,
                    floating: true,
                    fullscreen: false,
                    minimized: true,
                    pid: 0,
                },
            ],
            focused_output: "eDP-1".into(),
            focused_window: Some("w-1".into()),
            ..Default::default()
        };

        let st = state_from_wm(&wm);
        assert_eq!(st.active, 2);
        assert_eq!(st.monitors.len(), 1);
        assert!(st.monitors[0].focused);
        assert_eq!(st.monitors[0].active_workspace.id, 2);
        assert_eq!(st.homes.get(&1).map(String::as_str), Some("eDP-1"));
        assert_eq!(st.homes.get(&2).map(String::as_str), Some("eDP-1"));
        assert_eq!(st.clients.len(), 2);
        assert_eq!(st.clients[0].focus_history_id, 0);
        assert_eq!(st.clients[0].workspace.id, 2);
        assert!(st.clients[0].mapped && !st.clients[0].hidden);
        assert!(st.clients[1].focus_history_id > 0);
        assert_eq!(st.clients[1].workspace.name, "special:min2");
        assert!(st.clients[1].hidden);
        let ws2 = st.windows_of(2);
        assert_eq!(ws2.len(), 2);
        assert!(!ws2[0].1);
        assert!(ws2[1].1);
    }

    /// The System Menu's Log Out, also as Hyprland's own dispatch: lume-comp's `end_session`.
    #[test]
    fn exit_is_the_end_of_the_session_on_lume_comp() {
        assert_eq!(parse_lua_dispatch("hl.dsp.exit()"), Some(WmAction::EndSession));
        assert_eq!(
            serde_json::to_string(&WmAction::EndSession).unwrap(),
            r#"{"type":"end_session"}"#
        );
    }

    /// An older lume-comp refuses `end_session` as a request it does not know: said in words.
    #[test]
    fn an_older_lume_comp_says_so_on_the_screen() {
        let old = "invalid request: unknown variant `end_session`, expected one of `focus_workspace`";
        assert!(end_session_error(old).contains("too old"));
        assert!(end_session_error(old).contains("Super+Shift+E"));
        assert_eq!(end_session_error("connection refused"), "connection refused");
    }

    /// A dispatch lume-comp has no action for is not done, and is an error, not silence.
    #[tokio::test]
    async fn a_dispatch_without_an_action_is_an_error() {
        let err = dispatch_lume_comp("hl.dsp.workspace.toggle_special()").await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        assert!(err.to_string().contains("toggle_special"));
    }

    #[test]
    fn parse_lua_dispatch_translates_common_expressions() {
        assert_eq!(
            parse_lua_dispatch(r#"hl.dsp.exec_cmd("kitty --title \"hi\"")"#),
            Some(WmAction::Exec { cmd: r#"kitty --title "hi""#.into() })
        );
        assert_eq!(
            parse_lua_dispatch("hl.dsp.exec_cmd('/usr/bin/lume-settings')"),
            Some(WmAction::Exec { cmd: "/usr/bin/lume-settings".into() })
        );
        assert_eq!(
            parse_lua_dispatch("hl.dsp.focus({ workspace = 4 })"),
            Some(WmAction::FocusWorkspace { id: 4 })
        );
        assert_eq!(
            parse_lua_dispatch(r#"hl.dsp.focus({ window = "address:0xabc" })"#),
            Some(WmAction::FocusWindow { id: "0xabc".into() })
        );
        assert_eq!(
            parse_lua_dispatch("hl.dsp.window.close()"),
            Some(WmAction::CloseWindow { id: String::new() })
        );
        assert_eq!(
            parse_lua_dispatch(r#"function() hl.dispatch(hl.dsp.window.close({ window = "address:win-7" })) end"#),
            Some(WmAction::CloseWindow { id: "win-7".into() })
        );
        assert_eq!(
            parse_lua_dispatch(r#"function() hl.dispatch(hl.dsp.focus({ window = "address:win-7" })) hl.dispatch(hl.dsp.window.fullscreen()) end"#),
            Some(WmAction::ToggleFullscreen { id: "win-7".into() })
        );
        assert_eq!(
            parse_lua_dispatch(r#"function() hl.dispatch(hl.dsp.focus({ window = "address:win-7" })) if FloatToggle then FloatToggle() else hl.dispatch(hl.dsp.window.float({ action = "toggle" })) end end"#),
            Some(WmAction::ToggleFloat { id: "win-7".into() })
        );
        assert_eq!(
            parse_lua_dispatch(r#"function() if MinimizeWindow then MinimizeWindow("address:win-7") else hl.dispatch(hl.dsp.window.move({ workspace = "special:min3", follow = false, window = "address:win-7" })) end end"#),
            Some(WmAction::MinimizeWindow { id: "win-7".into() })
        );
        assert_eq!(
            parse_lua_dispatch(r#"function() hl.dispatch(hl.dsp.window.move({window='address:win-7', workspace=2, follow=false})) hl.dispatch(hl.dsp.focus({window='address:win-7'})) end"#),
            Some(WmAction::RestoreWindow { id: "win-7".into() })
        );
        assert_eq!(normalize_lume_comp_id("win-7"), "win-7");
        assert_eq!(normalize_lume_comp_id("0xwin-7"), "win-7");
        assert_eq!(normalize_lume_comp_id("0X42"), "42");
        assert_eq!(normalize_lume_comp_id("0x0"), "");
        assert_eq!(normalize_lume_comp_id("  "), "");
    }
}

#[cfg(test)]
mod quiet_tests {
    use super::*;

    fn wm(windows: &[(&str, &str, &str, i32)]) -> WmState {
        WmState {
            compositor: "lume-comp".into(),
            outputs: vec![lume_wm::WmOutput { id: 1, name: "eDP-1".into(), focused: true, ..Default::default() }],
            windows: windows
                .iter()
                .map(|&(id, app_id, title, x)| lume_wm::WmWindow {
                    id: id.into(),
                    app_id: app_id.into(),
                    title: title.into(),
                    workspace_id: 1,
                    output: "eDP-1".into(),
                    x,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn only_places_and_titles_are_quiet() {
        let shown = state_from_wm(&wm(&[("win-1", "kitty", "a", 0), ("win-2", "", "b", 0)]));
        let to = |windows: &[(&str, &str, &str, i32)]| change(&shown, &state_from_wm(&wm(windows)));
        assert_eq!(to(&[("win-1", "kitty", "a", 0), ("win-2", "", "b", 0)]), Change::None);
        assert_eq!(to(&[("win-1", "kitty", "a", 9), ("win-2", "", "b", 0)]), Change::Quiet);
        assert_eq!(to(&[("win-1", "kitty", "z", 0), ("win-2", "", "b", 5)]), Change::Quiet);
        // The title stands in for the name of a window without a class.
        assert_eq!(to(&[("win-1", "kitty", "a", 0), ("win-2", "", "z", 0)]), Change::Now);
        assert_eq!(to(&[("win-1", "kitty", "a", 9)]), Change::Now);
        let mut focused = wm(&[("win-1", "kitty", "a", 0), ("win-2", "", "b", 0)]);
        focused.focused_window = Some("win-2".into());
        assert_eq!(change(&shown, &state_from_wm(&focused)), Change::Now);
        focused.focused_window = None;
        focused.windows[1].minimized = true;
        assert_eq!(change(&shown, &state_from_wm(&focused)), Change::Now);
    }

    #[test]
    fn a_held_change_waits_for_quiet_but_not_for_ever() {
        let start = Instant::now();
        let mut held = Held { state: State::default(), since: start, last: start };
        assert_eq!(held.due(), start + QUIET);
        held.last = start + Duration::from_secs(1);
        assert_eq!(held.due(), start + Duration::from_secs(1) + QUIET);
        held.last = start + QUIET_MAX;
        assert_eq!(held.due(), start + QUIET_MAX);
    }

    #[tokio::test]
    async fn a_held_change_arrives_alone_or_with_the_next_real_one() {
        let (wm_tx, wm_rx) = watch::channel(WmState::default());
        let (tx, mut rx) = watch::channel(State::default());
        tokio::spawn(follow_lume_comp(tx, wm_rx));
        let shown = async |rx: &mut watch::Receiver<State>| {
            tokio::time::timeout(Duration::from_secs(5), rx.changed()).await.expect("published").expect("running");
            rx.borrow_and_update().clients.iter().map(|c| c.at[0]).collect::<Vec<_>>()
        };
        wm_tx.send_replace(wm(&[("win-1", "kitty", "a", 0)]));
        assert_eq!(shown(&mut rx).await, [0]);
        wm_tx.send_replace(wm(&[("win-1", "kitty", "a", 40)]));
        assert_eq!(shown(&mut rx).await, [40]);
        wm_tx.send_replace(wm(&[("win-1", "kitty", "a", 80)]));
        wm_tx.send_replace(wm(&[("win-1", "kitty", "a", 80), ("win-2", "firefox", "b", 5)]));
        assert_eq!(shown(&mut rx).await, [80, 5]);
    }
}
