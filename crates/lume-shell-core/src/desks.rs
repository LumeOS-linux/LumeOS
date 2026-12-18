//! What the bar's workspace pills do to desktops (the QML Workspaces.qml):
//! swap two numbers' windows keeping each arrangement, send a number's
//! windows to another monitor, move one window, minimize and restore.
//!
//! The numbers stay where they are and the windows travel. Minimized
//! windows live in `special:min<N>`, N being the desktop they came from.

use std::time::Duration;

use crate::hypr::{self, State};

/// Where a dragged window or desktop goes when it is a special workspace.
const SCRATCH: &str = "special:wsswap";

fn sel(address: &str) -> String {
    let a = if address.starts_with("0x") || !address.bytes().all(|b| b.is_ascii_hexdigit()) {
        address.to_string()
    } else {
        format!("0x{address}")
    };
    format!("'address:{a}'")
}

/// Sends a window to a workspace; `ws` is Lua (a number, or a quoted
/// special name like `'special:min3'`); `follow` takes focus along.
pub async fn move_window(address: &str, ws: &str, follow: bool) {
    if address.is_empty() || address == "0x0" {
        return;
    }
    if hypr::is_lume_comp() {
        if let Ok(ws_id) = ws.trim().parse::<i32>() {
            let _ = lume_wm::lume_comp::send_action(lume_wm::WmAction::MoveWindowToWorkspace {
                id: address.to_string(),
                workspace: ws_id,
            })
            .await;
            if follow {
                let _ = lume_wm::lume_comp::send_action(lume_wm::WmAction::FocusWorkspace { id: ws_id }).await;
            }
        }
        return;
    }
    hypr::dispatch(&format!("hl.dsp.window.move({{window={}, workspace={ws}, follow={follow}}})", sel(address))).await;
}

async fn focus(address: &str) {
    if address.is_empty() || address == "0x0" {
        return;
    }
    if hypr::is_lume_comp() {
        hypr::focus_window(address).await;
        return;
    }
    hypr::dispatch(&format!("hl.dsp.focus({{window={}}})", sel(address))).await;
}

/// A window to its desktop's minimized workspace (runs `MinimizeWindow` Genie
/// GPU animation via `lume-winanim` when available, else silent move).
pub async fn minimize(address: &str, ws: i32) {
    if address.is_empty() || address == "0x0" {
        return;
    }
    if hypr::is_lume_comp() {
        if let Err(err) = lume_wm::lume_comp::send_action(lume_wm::WmAction::MinimizeWindow {
            id: address.to_string(),
        })
        .await
        {
            log::warn!("lume-comp minimize({address}) failed: {err}");
        }
        return;
    }
    let s = sel(address);
    hypr::dispatch(&format!(
        "function() if MinimizeWindow then MinimizeWindow({s}) else hl.dispatch(hl.dsp.window.move({{window={s}, workspace='special:min{ws}', follow=false}})) end end"
    ))
    .await;
}

/// A minimized window back to its desktop, focused.
pub async fn restore(address: &str, ws: i32) {
    if hypr::is_lume_comp() {
        if let Err(err) = lume_wm::lume_comp::send_action(lume_wm::WmAction::RestoreWindow {
            id: address.to_string(),
        })
        .await
        {
            log::warn!("lume-comp restore({address}) failed: {err}");
        }
        return;
    }
    move_window(address, &ws.to_string(), true).await;
}

/// One desktop's windows: the tiled ones with their geometry (the
/// arrangement comes from it), the floating ones apart, and the tiled ones
/// by decreasing area for arrangements that are not a guillotine cut.
struct Snapshot {
    tiled: Vec<Rect>,
    floating: Vec<String>,
    fallback: Vec<String>,
}

#[derive(Clone)]
struct Rect {
    addr: String,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

fn snapshot(state: &State, ws: i32) -> Snapshot {
    let mut tiled = Vec::new();
    let mut floating = Vec::new();
    for c in state.clients.iter().filter(|c| c.mapped && c.workspace.id == ws) {
        if c.floating {
            floating.push(c.address.clone());
        } else {
            tiled.push(Rect { addr: c.address.clone(), x: c.at[0], y: c.at[1], w: c.size[0], h: c.size[1] });
        }
    }
    let mut by_area = tiled.clone();
    by_area.sort_by_key(|r| -(r.w as i64 * r.h as i64));
    Snapshot { fallback: by_area.into_iter().map(|r| r.addr).collect(), tiled, floating }
}

/// The dwindle split tree, rebuilt from the geometry: a tiled arrangement is
/// a recursive guillotine cut. The second half of a split is where the newer
/// window went (right or down).
enum Node {
    Leaf(String),
    Split { first: Box<Node>, second: Box<Node>, dir: &'static str },
}

/// Absorbs the gaps and scale rounding.
const EPS: i32 = 24;

fn tree(rects: &[Rect]) -> Option<Node> {
    match rects {
        [] => None,
        [one] => Some(Node::Leaf(one.addr.clone())),
        _ => cut(rects, true).or_else(|| cut(rects, false)),
    }
}

fn cut(rects: &[Rect], horizontal: bool) -> Option<Node> {
    let key = |r: &Rect| if horizontal { r.x } else { r.y };
    let end = |r: &Rect| if horizontal { r.x + r.w } else { r.y + r.h };
    let mut sorted = rects.to_vec();
    sorted.sort_by_key(key);
    for k in 1..sorted.len() {
        let (a, b) = sorted.split_at(k);
        let cut_a = a.iter().map(end).max().unwrap_or(i32::MIN);
        let min_b = b.iter().map(key).min().unwrap_or(i32::MAX);
        if min_b < cut_a - EPS {
            continue;
        }
        if let (Some(first), Some(second)) = (tree(a), tree(b)) {
            return Some(Node::Split { first: Box::new(first), second: Box::new(second), dir: if horizontal { "r" } else { "d" } });
        }
    }
    None
}

/// A node's original window: the one that kept being split.
fn first_leaf(n: &Node) -> &str {
    match n {
        Node::Leaf(a) => a,
        Node::Split { first, .. } => first_leaf(first),
    }
}

/// The reinsertion steps (insert, splitting, side): a node's own step
/// before its children's.
fn plan<'a>(n: &'a Node, out: &mut Vec<(&'a str, &'a str, &'static str)>) {
    if let Node::Split { first, second, dir } = n {
        out.push((first_leaf(second), first_leaf(first), dir));
        plan(first, out);
        plan(second, out);
    }
}

/// Puts a snapshot into an EMPTY workspace with its arrangement: dwindle
/// splits the last focused window (hence the focus before each move) on the
/// side the pointer is (hence the preselect).
async fn refill(ws: i32, snap: &Snapshot) {
    let id = ws.to_string();
    if let Some(t) = tree(&snap.tiled) {
        move_window(first_leaf(&t), &id, true).await;
        let mut steps = Vec::new();
        plan(&t, &mut steps);
        for (insert, splitting, dir) in steps {
            focus(splitting).await;
            hypr::dispatch(&format!("hl.dsp.layout('preselect {dir}')")).await;
            move_window(insert, &id, true).await;
        }
    } else {
        for a in &snap.fallback {
            move_window(a, &id, true).await;
        }
    }
    for a in &snap.floating {
        move_window(a, &id, false).await;
    }
}

fn minimized(state: &State, ws: i32) -> Vec<String> {
    let name = format!("special:min{ws}");
    state.clients.iter().filter(|c| c.workspace.name == name).map(|c| c.address.clone()).collect()
}

/// Swaps two desktops' windows, each keeping its arrangement and its
/// number's monitor; the minimized ones swap along. Ends on the dragged
/// desktop's last window, at its new number.
pub async fn swap(state: &State, src: i32, dst: i32) {
    if src == dst || src < 1 || dst < 1 {
        return;
    }
    let (src_snap, dst_snap) = (snapshot(state, src), snapshot(state, dst));
    let src_mon = state.monitor_of(src).map(str::to_string);
    let dst_mon = state.monitor_of(dst).map(str::to_string);
    let last = |id: i32| state.workspace(id).map(|w| w.last_window.clone()).unwrap_or_default();
    let (src_last, dst_last) = (last(src), last(dst));
    let (min_src, min_dst) = (minimized(state, src), minimized(state, dst));
    let scratch = format!("'{SCRATCH}'");

    // 1. The source leaves the scene, into a special workspace no monitor shows.
    for a in src_snap.tiled.iter().map(|r| &r.addr).chain(&src_snap.floating) {
        move_window(a, &scratch, false).await;
    }
    // 2. The destination's windows to the source number, on its monitor.
    refill(src, &dst_snap).await;
    if let Some(m) = &src_mon {
        hypr::dispatch(&format!("hl.dsp.workspace.move({{workspace={src}, monitor='{m}'}})")).await;
    }
    focus(&dst_last).await;
    // 3. The held windows to the destination, last so the dragged desktop
    //    ends in focus where it was dropped.
    refill(dst, &src_snap).await;
    if let Some(m) = &dst_mon {
        hypr::dispatch(&format!("hl.dsp.workspace.move({{workspace={dst}, monitor='{m}'}})")).await;
    }
    // 4. The minimized ones swap along.
    for a in &min_src {
        minimize(a, dst).await;
    }
    for a in &min_dst {
        minimize(a, src).await;
    }
    // 5. Focus.
    if !src_last.is_empty() && src_last != "0x0" {
        focus(&src_last).await;
    } else {
        hypr::focus_workspace(dst).await;
    }
    // 6. A move that failed would leave a window in the scratch workspace,
    //    which has no pill: bring stragglers to the destination.
    tokio::time::sleep(Duration::from_millis(450)).await;
    if let Ok(raw) = hypr::request("j/clients").await
        && let Ok(clients) = serde_json::from_str::<Vec<hypr::Client>>(&raw)
    {
        for c in clients.iter().filter(|c| c.workspace.name == SCRATCH) {
            move_window(&c.address, &dst.to_string(), false).await;
        }
    }
}

/// The numbers in use: workspaces, and desktops whose windows are all minimized.
fn used(state: &State) -> Vec<i32> {
    let mut ids: Vec<i32> = state.workspaces.iter().map(|w| w.id).collect();
    ids.extend(state.clients.iter().filter_map(|c| c.workspace.name.strip_prefix("special:min")?.parse::<i32>().ok()));
    ids
}

/// A monitor's first home number nothing uses.
pub fn first_free_home(state: &State, monitor: &str) -> Option<i32> {
    let used = used(state);
    state.homes.iter().filter(|(_, m)| *m == monitor).map(|(id, _)| *id).find(|id| !used.contains(id))
}

/// A number's windows (minimized ones too) to the monitor's first free
/// number. Nothing to send, or no free number there: nothing changes.
pub async fn send_to_monitor(state: &State, ws: i32, monitor: &str) {
    let has = state.clients.iter().any(|c| c.mapped && (c.workspace.id == ws || c.workspace.name == format!("special:min{ws}")));
    if let Some(free) = first_free_home(state, monitor)
        && has
    {
        swap(state, ws, free).await;
    }
}

/// Right click on a pill: its windows to the next monitor, left to right
/// (Super+Up/Down's order).
pub async fn cycle_monitor(state: &State, ws: i32, step: i32) {
    let mut mons: Vec<&hypr::Monitor> = state.monitors.iter().collect();
    if mons.len() < 2 {
        return;
    }
    mons.sort_by_key(|m| (m.x, m.y));
    let here = state.monitor_of(ws).unwrap_or_default();
    let i = mons.iter().position(|m| m.name == here).unwrap_or(0) as i32;
    let n = mons.len() as i32;
    let target = mons[(((i + step) % n + n) % n) as usize].name.clone();
    send_to_monitor(state, ws, &target).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(addr: &str, x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { addr: addr.into(), x, y, w, h }
    }

    fn steps(rects: &[Rect]) -> (String, Vec<(String, String, &'static str)>) {
        let t = tree(rects).expect("a guillotine arrangement");
        let mut out = Vec::new();
        plan(&t, &mut out);
        (first_leaf(&t).to_string(), out.into_iter().map(|(a, b, d)| (a.into(), b.into(), d)).collect())
    }

    #[test]
    fn two_side_by_side() {
        let (first, plan) = steps(&[r("b", 965, 10, 945, 1100), r("a", 10, 10, 945, 1100)]);
        assert_eq!(first, "a");
        assert_eq!(plan, vec![("b".into(), "a".into(), "r")]);
    }

    #[test]
    fn left_then_right_split_down() {
        // a | (b over c): b split a to the right, then c split b downwards.
        let (first, plan) = steps(&[r("a", 10, 10, 945, 1100), r("b", 965, 10, 945, 545), r("c", 965, 565, 945, 545)]);
        assert_eq!(first, "a");
        assert_eq!(plan, vec![("b".into(), "a".into(), "r"), ("c".into(), "b".into(), "d")]);
    }

    #[test]
    fn overlap_is_not_a_tree() {
        assert!(tree(&[r("a", 0, 0, 800, 800), r("b", 400, 400, 800, 800)]).is_none());
    }
}
