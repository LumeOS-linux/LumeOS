//! Hyprland: requests over its socket and the live state of monitors,
//! workspaces and windows, refreshed on every event of socket2.
//!
//! No hyprctl processes: both sockets are read directly.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::watch;

pub(crate) fn socket_dir() -> String {
    let runtime = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let sig = std::env::var("HYPRLAND_INSTANCE_SIGNATURE").unwrap_or_default();
    format!("{runtime}/hypr/{sig}")
}

/// One request (`j/monitors`, `dispatch ...`) and its whole answer.
pub async fn request(req: &str) -> std::io::Result<String> {
    let mut s = UnixStream::connect(format!("{}/.socket.sock", socket_dir())).await?;
    s.write_all(req.as_bytes()).await?;
    let mut out = String::new();
    s.read_to_string(&mut out).await?;
    Ok(out)
}

/// A dispatch: Hyprland 0.57 takes a Lua expression (`hl.dsp.focus({ workspace = 3 })`).
pub async fn dispatch(expr: &str) {
    if let Err(err) = request(&format!("dispatch {expr}")).await {
        log::warn!("hyprland dispatch failed: {err}");
    }
}

/// Focuses a workspace by number.
pub async fn focus_workspace(id: i32) {
    dispatch(&format!("hl.dsp.focus({{ workspace = {id} }})")).await;
}

/// Focuses (and raises) a window by address ("0x...").
pub async fn focus_window(address: &str) {
    dispatch(&format!("hl.dsp.focus({{ window = \"address:{address}\" }})")).await;
}

/// Brings a window forward as the QML shell does: back from its minimized
/// workspace (special:min<N>) when there, then focused and raised, in one
/// dispatch (two would race on the socket).
pub async fn raise_window(address: &str, workspace: &str) {
    dispatch(&format!("function() {} end", raise_lua(address, workspace))).await;
}

/// `raise_window` with the pointer left where it is, whatever the config
/// says of warping: the dock's clicks.
pub async fn raise_window_in_place(address: &str, workspace: &str) {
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

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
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

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct WorkspaceRef {
    #[serde(default, deserialize_with = "null_as_default")]
    pub id: i32,
    #[serde(default, deserialize_with = "null_as_default")]
    pub name: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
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

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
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
    let Ok(out) = request("j/clients").await else { return Vec::new() };
    let all: Vec<serde_json::Value> = serde_json::from_str(&out).unwrap_or_default();
    all.into_iter().filter_map(|v| serde_json::from_value(v).ok()).collect()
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

/// Starts the watcher: the state now, then again after every burst of
/// events (coalesced over 12 ms). Reconnects when Hyprland goes away.
pub fn spawn() -> watch::Receiver<State> {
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
}
