// SPDX-License-Identifier: GPL-3.0-or-later
//! Overview core: desk state over Hyprland's socket, pure grid geometry
//! (`OverviewGrid.qml`) and Lua dispatch actions (`Hypr.qml`).
//!
//! Nothing here draws; the overview surface reads the geometry and invokes the
//! async actions on user input.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use serde::Deserialize;

use crate::hypr;

/// Default spacing between boxes, rows and desk columns (px).
pub const GAP: f32 = 8.0;
/// Width reserved in front of each row for its monitor/special label (px).
pub const LABEL_W: f32 = 64.0;
/// Width of the single-screen "+" box (px).
pub const NEW_W: f32 = 40.0;
/// Maximum corner radius of a workspace box (px).
pub const BOX_ROUND: f32 = 14.0;
/// Vertical gap between boxes in a desk column, hosting the link toggle (px).
pub const LINK_GAP: f32 = 30.0;
/// Padding of a desk column's card around its boxes (`OverviewGrid.cardPad`).
pub const CARD_PAD: f32 = GAP;
/// Default multi-monitor overview scale (`Config.overview.scale`).
pub const SCALE: f32 = 0.16;
/// Default single-monitor overview scale (`Config.overview.singleScale`).
pub const SINGLE_SCALE: f32 = 0.3;
/// Special workspace shown in the overview's bottom row (`SUPER+A`).
pub const SPECIAL: &str = "special:special";

const DEFAULT_DESK_LIMIT: i32 = 18;
const MONITOR_LABELS: &[&str] = &["HDMI-A-1=Samsung", "DP-2=Baixo"];
const MONITOR_ICONS: &[&str] = &["HDMI-A-1=tv", "DP-2=monitor:small"];

fn default_limit() -> i32 {
    DEFAULT_DESK_LIMIT
}

fn null_as_default_limit<'de, D>(d: D) -> Result<i32, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<i32>::deserialize(d)?.unwrap_or(DEFAULT_DESK_LIMIT))
}

/// Linked desk columns reported by `iilite-desk.lua` (`IILITE.state()`).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct Desk {
    #[serde(default, deserialize_with = "hypr::null_as_default")]
    pub outputs: Vec<String>,
    #[serde(default, deserialize_with = "hypr::null_as_default")]
    pub columns: Vec<Vec<i32>>,
    #[serde(default, deserialize_with = "hypr::null_as_default")]
    pub links: Vec<Vec<bool>>,
    #[serde(default = "default_limit", deserialize_with = "null_as_default_limit")]
    pub limit: i32,
}

impl Default for Desk {
    fn default() -> Self {
        Self { outputs: Vec::new(), columns: Vec::new(), links: Vec::new(), limit: DEFAULT_DESK_LIMIT }
    }
}

/// Parses the `IILITE.state()` reply; `null`, empty or malformed text falls
/// back to the QML default (`limit: 18` and empty lists).
pub fn parse_desk(raw: &str) -> Desk {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Desk::default();
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return Desk::default();
    };
    match val {
        serde_json::Value::Null => Desk::default(),
        // `j/repl` may return the Lua string as a JSON-encoded string literal.
        serde_json::Value::String(inner) => {
            let inner = inner.trim();
            if inner.is_empty() || inner == "null" {
                Desk::default()
            } else {
                serde_json::from_str::<Option<Desk>>(inner).ok().flatten().unwrap_or_default()
            }
        }
        other => serde_json::from_value::<Desk>(other).unwrap_or_default(),
    }
}

/// The socket request that answers the desk state (`hyprctl repl`, without
/// the fork): its reply is `IILITE.state()`'s JSON, or `null`.
pub const DESK_REQUEST: &str = "j/repl IILITE and IILITE.state and IILITE.state() or 'null'";

/// Reads the live desk state from Hyprland over its socket (no `hyprctl` fork).
pub async fn desk() -> Desk {
    match hypr::request(DESK_REQUEST).await {
        Ok(raw) => parse_desk(&raw),
        Err(err) => {
            log::warn!("hyprland desk state failed: {err}");
            Desk::default()
        }
    }
}

/// Identifies a workspace box for lookups and drag-and-drop targets.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Key {
    Num(i32),
    Special(String),
    None,
}

/// What a cell in the overview grid represents.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Ws,
    Home,
    Add,
    Special,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Cell {
    pub kind: Kind,
    pub id: i32,
    pub key: Key,
    pub monitor: String,
    /// True for a live workspace (`Ws`), or a `Special` workspace that exists.
    pub exists: bool,
    pub rect: Rect,
    /// Click and drop area: the box itself, or its band of a desk column's card.
    pub hit: Rect,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub monitor: Option<String>,
    pub special: bool,
    pub rect: Rect,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Column {
    pub index: usize,
    pub rect: Rect,
    pub ids: Vec<i32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Link {
    pub col: usize,
    pub edge: usize,
    pub y: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Grid {
    pub cells: Vec<Cell>,
    pub labels: Vec<Label>,
    pub cols: Vec<Column>,
    pub links: Vec<Link>,
    pub width: f32,
    pub height: f32,
    pub scale: f32,
}

/// What the grid is built from.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    pub hypr: &'a hypr::State,
    pub desk: &'a Desk,
    /// The overview's screen: a special workspace that does not exist yet is drawn like it.
    pub screen: &'a str,
    /// Numbers past the homes, remembered for the monitor they were asked for on (`Hypr.asked`).
    pub asked: &'a BTreeMap<i32, String>,
}

/// JavaScript `Math.round` semantics (ties round toward +infinity, so `-0.5` -> `0.0`).
fn round_js(v: f32) -> f32 {
    (v + 0.5).floor()
}

/// Monitors in strip/overview order: lowest home number first, then monitors
/// without homes left to right, top to bottom (`Hypr.monitors`).
pub fn monitors(st: &hypr::State) -> Vec<&hypr::Monitor> {
    let mut out: Vec<&hypr::Monitor> = st.monitors.iter().collect();
    out.sort_by_key(|m| {
        let first = st.homes.iter().find(|(id, name)| **id > 0 && name.as_str() == m.name).map(|(&id, _)| id);
        (first.is_none(), first.unwrap_or(0), m.x, m.y)
    });
    out
}

/// Area a monitor leaves for windows in logical px (`OverviewGrid.workArea`).
pub fn work_area(m: &hypr::Monitor) -> Rect {
    let (lw, lh) = m.logical_size();
    let [left, top, right, bottom] = m.reserved;
    Rect {
        x: left as f32,
        y: top as f32,
        w: (lw - left as f32 - right as f32).max(1.0),
        h: (lh - top as f32 - bottom as f32).max(1.0),
    }
}

/// Monitor a workspace number belongs to: its configured home, else the monitor
/// it was last asked for on (`Hypr.homeOf`).
pub fn home_of(input: &Input, id: i32) -> Option<String> {
    input
        .hypr
        .homes
        .get(&id)
        .or_else(|| input.asked.get(&id))
        .filter(|m| !m.is_empty())
        .cloned()
}

/// Box corner radius, clamped for small boxes (`OverviewGrid.boxRadius`).
pub fn box_radius(w: f32, h: f32) -> f32 {
    BOX_ROUND.min(h / 6.0).min(w / 6.0).max(0.0)
}

/// True when `m` is a laptop built-in panel (`/(^|-)(edp|lvds|dsi)(-|$)/i`).
pub fn is_built_in(m: &hypr::Monitor) -> bool {
    m.name
        .split('-')
        .any(|p| p.eq_ignore_ascii_case("edp") || p.eq_ignore_ascii_case("lvds") || p.eq_ignore_ascii_case("dsi"))
}

fn monitor_option<'a>(list: &'a [&'a str], m: &hypr::Monitor) -> &'a str {
    for &entry in list {
        if let Some((out, val)) = entry.split_once('=')
            && !out.is_empty()
            && out == m.name
        {
            return val;
        }
    }
    ""
}

/// Short row label: empty when an icon stands for the monitor or for built-in
/// panels, else `MONITOR_LABELS`, else the first word of description/name up to
/// 8 chars (`Hypr.monitorLabel`).
pub fn monitor_label(m: &hypr::Monitor) -> String {
    if !monitor_option(MONITOR_ICONS, m).is_empty() {
        return String::new();
    }
    let configured = monitor_option(MONITOR_LABELS, m);
    if !configured.is_empty() {
        return configured.to_string();
    }
    if is_built_in(m) {
        return String::new();
    }
    let make = m.description.split_whitespace().next().unwrap_or("");
    let base = if make.is_empty() { m.name.as_str() } else { make };
    base.chars().take(8).collect()
}

/// Row glyph name and whether it draws one size smaller (`Hypr.monitorIcon` /
/// `Hypr.monitorIconSmall`).
pub fn monitor_icon(m: &hypr::Monitor) -> (String, bool) {
    let opt = monitor_option(MONITOR_ICONS, m);
    let icon = opt.split(':').next().unwrap_or("");
    let name = if !icon.is_empty() {
        icon
    } else if is_built_in(m) {
        "laptop"
    } else {
        ""
    };
    (name.to_string(), opt.ends_with(":small"))
}

/// Monitor name -> special workspace currently shown on it (`""` for none).
pub fn special_on(st: &hypr::State) -> BTreeMap<String, String> {
    st.monitors.iter().map(|m| (m.name.clone(), m.special_workspace.name.clone())).collect()
}

/// Whether `c` is the focused box (filled): a `special:special` open on the
/// focused monitor steals focus from the numbered workspace beneath it.
pub fn focused_box(st: &hypr::State, c: &Cell) -> bool {
    let focused_mon = st.monitors.iter().find(|m| m.focused);
    let focused_special = focused_mon.map(|m| m.special_workspace.name.as_str()).filter(|&s| s == SPECIAL);
    match c.kind {
        Kind::Special => focused_special.is_some_and(|s| matches!(&c.key, Key::Special(k) if k == s)),
        Kind::Ws => {
            if focused_special.is_some() {
                return false;
            }
            let focused_id = if st.active > 0 {
                st.active
            } else {
                focused_mon.map_or(-1, |m| m.active_workspace.id)
            };
            c.id == focused_id
        }
        Kind::Home | Kind::Add => false,
    }
}

/// Whether `c` is visible on a monitor other than the focused box (ringed).
pub fn shown_box(st: &hypr::State, c: &Cell) -> bool {
    if focused_box(st, c) {
        return false;
    }
    match c.kind {
        Kind::Special => {
            matches!(&c.key, Key::Special(k) if k == SPECIAL)
                && st.monitors.iter().any(|m| m.special_workspace.name == SPECIAL)
        }
        Kind::Ws => st.monitors.iter().any(|m| m.active_workspace.id == c.id),
        Kind::Home | Kind::Add => false,
    }
}

/// True when `edge` of `col` is linked (`OverviewGrid.edgeLinked`).
pub fn edge_linked(desk: &Desk, col: usize, edge: usize) -> bool {
    desk.links.get(col).and_then(|edges| edges.get(edge)).copied().unwrap_or(false)
}

/// True when `col` has at least one active link (`OverviewGrid.columnLinked`).
pub fn column_linked(desk: &Desk, col: usize) -> bool {
    desk.links.get(col).is_some_and(|edges| edges.iter().any(|&on| on))
}

/// True when every number of `col` whose home is a connected desk output is
/// currently shown on screen (`OverviewGrid.columnShown`).
pub fn column_shown(input: &Input, col: &Column) -> bool {
    let mut any = false;
    for &id in &col.ids {
        let Some(home) = home_of(input, id) else { continue };
        if !input.desk.outputs.iter().any(|o| o == &home) {
            continue;
        }
        any = true;
        if !input.hypr.monitors.iter().any(|m| m.active_workspace.id == id) {
            return false;
        }
    }
    any
}

/// Stable identifier for keyboard selection (`"add:<mon>"` or the box's key).
pub fn cell_id(c: &Cell) -> String {
    if c.kind == Kind::Add {
        format!("add:{}", c.monitor)
    } else {
        match &c.key {
            Key::Num(n) => n.to_string(),
            Key::Special(s) => s.clone(),
            Key::None => String::new(),
        }
    }
}

#[derive(Clone, Copy)]
struct Entry {
    id: i32,
    exists: bool,
}

struct Row<'a> {
    mon: &'a hypr::Monitor,
    w: f32,
    h: f32,
    entries: Vec<Entry>,
    add: bool,
}

struct Block {
    from: usize,
    to: usize,
    cols: usize,
    x1: f32,
}

/// Lays out every box, label, desk column and link at scale `s` (`OverviewGrid.geometry`).
pub fn geometry(input: &Input, s: f32) -> Grid {
    let mons = monitors(input.hypr);
    let single_screen = mons.len() == 1;

    let mut row_of: BTreeMap<&str, usize> = BTreeMap::new();
    for (r, m) in mons.iter().enumerate() {
        row_of.insert(m.name.as_str(), r);
    }

    let mut lists: Vec<Vec<Entry>> = (0..mons.len()).map(|_| Vec::new()).collect();
    let mut live: BTreeSet<i32> = BTreeSet::new();
    for ws in &input.hypr.workspaces {
        if ws.id < 1 {
            continue;
        }
        live.insert(ws.id);
        // A brand-new workspace without a monitor falls back to its home row.
        let owner = if !ws.monitor.is_empty() {
            Some(ws.monitor.clone())
        } else {
            home_of(input, ws.id)
        };
        if let Some(name) = owner
            && let Some(&r) = row_of.get(name.as_str())
        {
            lists[r].push(Entry { id: ws.id, exists: true });
        }
    }

    let rows: Vec<Row<'_>> = mons
        .iter()
        .enumerate()
        .map(|(r, m)| {
            let size = work_area(m);
            let free: Vec<i32> = input
                .hypr
                .homes
                .iter()
                .filter(|(id, mon)| **id > 0 && mon.as_str() == m.name && !live.contains(*id))
                .map(|(&id, _)| id)
                .collect();
            let mut entries = std::mem::take(&mut lists[r]);
            if !single_screen {
                entries.extend(free.iter().map(|&id| Entry { id, exists: false }));
            }
            entries.sort_by_key(|e| e.id);
            Row { mon: m, w: size.w, h: size.h, entries, add: single_screen && !free.is_empty() }
        })
        .collect();

    let here = mons
        .iter()
        .copied()
        .find(|m| m.name == input.screen)
        .or_else(|| mons.iter().copied().find(|m| m.focused))
        .or_else(|| mons.first().copied());
    let special_ws = input.hypr.specials.iter().find(|w| w.name == SPECIAL);
    let special_mon = special_ws
        .filter(|w| !w.monitor.is_empty())
        .and_then(|w| mons.iter().copied().find(|m| m.name == w.monitor))
        .or(here);

    let in_columns = |row: &Row<'_>| -> bool {
        input
            .desk
            .columns
            .iter()
            .any(|ids| ids.iter().any(|&id| home_of(input, id).as_deref() == Some(row.mon.name.as_str())))
    };

    let mut g = Grid { width: LABEL_W, scale: s, ..Grid::default() };
    let mut blocks: Vec<Block> = Vec::new();

    let push_cell = |g: &mut Grid, mon: &str, e: Entry, rect: Rect, hit: Rect| {
        g.cells.push(Cell {
            kind: if e.exists { Kind::Ws } else { Kind::Home },
            id: e.id,
            key: Key::Num(e.id),
            monitor: mon.to_string(),
            exists: e.exists,
            rect,
            hit,
        });
    };

    let run = |g: &mut Grid,
               mon: &str,
               entries: &[Entry],
               has_add: bool,
               mut x: f32,
               y: f32,
               w: f32,
               h: f32,
               skip: &BTreeSet<i32>|
     -> f32 {
        for &e in entries {
            if skip.contains(&e.id) {
                continue;
            }
            let rect = Rect { x, y, w, h };
            push_cell(g, mon, e, rect, rect);
            x += w + GAP;
        }
        if has_add {
            let rect = Rect { x, y, w: NEW_W, h };
            g.cells.push(Cell {
                kind: Kind::Add,
                id: -1,
                key: Key::None,
                monitor: mon.to_string(),
                exists: false,
                rect,
                hit: rect,
            });
            x += NEW_W + GAP;
        }
        g.width = g.width.max(x - GAP);
        x - GAP
    };

    let push_label = |g: &mut Grid, mon: &str, y: f32, h: f32| {
        g.labels.push(Label {
            monitor: Some(mon.to_string()),
            special: false,
            rect: Rect { x: 0.0, y, w: LABEL_W - GAP, h },
        });
    };

    let empty_skip: BTreeSet<i32> = BTreeSet::new();
    let first_col_row = rows.iter().position(&in_columns);
    let mut y = 0.0_f32;
    let mut prev = false;

    for (i, row) in rows.iter().enumerate() {
        let columned = first_col_row.is_some() && in_columns(row);
        if columned && Some(i) != first_col_row {
            continue;
        }
        if prev {
            y += GAP;
        }
        if columned {
            // Desk columns: all columned rows stacked vertically inside column cards,
            // followed by each row's remaining unplaced boxes.
            let y0 = y;
            let from = g.cells.len();
            struct SizedRow<'a> {
                row: &'a Row<'a>,
                w: f32,
                h: f32,
                y: f32,
            }
            let mut sized: Vec<SizedRow<'_>> = rows
                .iter()
                .filter(|r| in_columns(r))
                .map(|r| SizedRow { row: r, w: round_js(r.w * s), h: round_js(r.h * s), y: 0.0 })
                .collect();
            let top = y0 + CARD_PAD;
            let mut cy = top;
            for r in &mut sized {
                r.y = cy;
                cy += r.h + LINK_GAP;
            }
            let end = cy - LINK_GAP;
            let col_w = sized.iter().map(|r| r.w).fold(0.0_f32, f32::max);
            let card_w = col_w + 2.0 * CARD_PAD;
            let band_of = |idx: usize| -> (f32, f32) {
                let by0 = if idx == 0 { y0 } else { sized[idx].y - LINK_GAP / 2.0 };
                let by1 = if idx + 1 == sized.len() {
                    end + CARD_PAD
                } else {
                    sized[idx].y + sized[idx].h + LINK_GAP / 2.0
                };
                (by0, by1)
            };

            let mut placed: BTreeSet<i32> = BTreeSet::new();
            for (c, ids) in input.desk.columns.iter().enumerate() {
                let left = LABEL_W + c as f32 * (card_w + GAP);
                let cx = left + CARD_PAD;
                g.cols.push(Column {
                    index: c,
                    rect: Rect { x: cx, y: top, w: col_w, h: end - top },
                    ids: ids.clone(),
                });
                for &id in ids {
                    placed.insert(id);
                }
                for (ri, r) in sized.iter().enumerate() {
                    let at = ids.iter().position(|&n| home_of(input, n).as_deref() == Some(r.row.mon.name.as_str()));
                    if let Some(pos) = at
                        && let Some(&e) = r.row.entries.iter().find(|e| e.id == ids[pos])
                    {
                        let (by0, by1) = band_of(ri);
                        let rect = Rect { x: cx + round_js((col_w - r.w) / 2.0), y: r.y, w: r.w, h: r.h };
                        let hit = Rect { x: left, y: by0, w: card_w, h: by1 - by0 };
                        push_cell(&mut g, &r.row.mon.name, e, rect, hit);
                    }
                    // A link only joins two adjacent monitors in the column.
                    if let Some(below) = sized.get(ri + 1)
                        && let Some(pos) = at
                        && let Some(&next_id) = ids.get(pos + 1)
                        && home_of(input, next_id).as_deref() == Some(below.row.mon.name.as_str())
                    {
                        g.links.push(Link { col: c, edge: pos, y: r.y + r.h + LINK_GAP / 2.0 });
                    }
                }
            }

            let rest = LABEL_W + input.desk.columns.len() as f32 * (card_w + GAP);
            g.width = g.width.max(rest - GAP);
            let mut x1 = rest - GAP;
            for r in &sized {
                x1 = x1.max(run(&mut g, &r.row.mon.name, &r.row.entries, r.row.add, rest, r.y, r.w, r.h, &placed));
                push_label(&mut g, &r.row.mon.name, r.y, r.h);
            }
            blocks.push(Block { from, to: g.cells.len(), cols: input.desk.columns.len(), x1 });
            y = end + CARD_PAD;
        } else {
            // Plain row; on a single screen, wrap into two lines past 4 boxes so
            // each box stays much larger while keeping scale linear.
            let h = round_js(row.h * s);
            let w = round_js(row.w * s);
            let total = row.entries.len() + usize::from(row.add);
            let per_line = if single_screen && total > 4 { total.div_ceil(2) } else { total };
            let mut line_y = y;
            let mut at = 0usize;
            loop {
                let from = g.cells.len();
                let end_idx = (at + per_line).min(row.entries.len());
                let slice = &row.entries[at..end_idx];
                at += per_line;
                let last = at >= row.entries.len();
                let line_add = last && row.add && slice.len() < per_line;
                let x1 = run(&mut g, &row.mon.name, slice, line_add, LABEL_W, line_y, w, h, &empty_skip);
                blocks.push(Block { from, to: g.cells.len(), cols: 0, x1 });
                if last && row.add && !line_add {
                    line_y += h + GAP;
                    let from_add = g.cells.len();
                    let x1_add = run(&mut g, &row.mon.name, &[], true, LABEL_W, line_y, w, h, &empty_skip);
                    blocks.push(Block { from: from_add, to: g.cells.len(), cols: 0, x1: x1_add });
                }
                if !last {
                    line_y += h + GAP;
                }
                if at >= row.entries.len() {
                    break;
                }
            }
            let height = line_y + h - y;
            push_label(&mut g, &row.mon.name, y, height);
            y += height;
        }
        prev = true;
    }

    // Special row (single `special:special` box), always last.
    if prev {
        y += GAP;
    }
    let from = g.cells.len();
    let fallback_mon = hypr::Monitor::default();
    let sm = special_mon.unwrap_or(&fallback_mon);
    let size = work_area(sm);
    let sw = round_js(size.w * s);
    let sh = round_js(size.h * s);
    let rect = Rect { x: LABEL_W, y, w: sw, h: sh };
    g.cells.push(Cell {
        kind: Kind::Special,
        id: -1,
        key: Key::Special(SPECIAL.to_string()),
        monitor: special_mon.map(|m| m.name.clone()).unwrap_or_default(),
        exists: special_ws.is_some(),
        rect,
        hit: rect,
    });
    let special_x1 = LABEL_W + sw;
    g.width = g.width.max(special_x1);
    blocks.push(Block { from, to: g.cells.len(), cols: 0, x1: special_x1 });
    g.labels.push(Label { monitor: None, special: true, rect: Rect { x: 0.0, y, w: LABEL_W - GAP, h: sh } });
    g.height = y + sh;

    // Centre every block on the widest one; row labels stay anchored at x = 0.
    for b in blocks {
        let dx = round_js((g.width - b.x1) / 2.0);
        for cell in &mut g.cells[b.from..b.to] {
            cell.rect.x += dx;
            cell.hit.x += dx;
        }
        for col in g.cols.iter_mut().take(b.cols) {
            col.rect.x += dx;
        }
    }

    g
}

/// Computes the scale that fits `avail_w × avail_h` via two linear measurements
/// (`OverviewGrid.scale`) and returns `geometry(input, scale)`.
pub fn fit(input: &Input, avail_w: f32, avail_h: f32) -> Grid {
    let g0 = geometry(input, 0.0);
    let g1 = geometry(input, 1.0);
    let single = monitors(input.hypr).len() == 1;
    let mut s = if single { SINGLE_SCALE } else { SCALE };
    let kw = g1.width - g0.width;
    let kh = g1.height - g0.height;
    if kw > 0.0 {
        s = s.min((avail_w - g0.width) / kw);
    }
    if kh > 0.0 {
        s = s.min((avail_h - g0.height) / kh);
    }
    geometry(input, s.max(0.03))
}

/// Arrow-key navigation (`OverviewGrid.move`): stays in line (overlapping across
/// the move), nearest first and wrapping to the far end past the edge; steps off
/// line only when nothing overlaps, choosing nearest with sideways distance
/// weighted double.
pub fn step(cells: &[Cell], from: usize, dx: i32, dy: i32) -> Option<usize> {
    if cells.is_empty() {
        return None;
    }
    let cur_idx = if from < cells.len() { from } else { 0 };
    let cur = cells[cur_idx].rect;
    let cx = cur.x + cur.w / 2.0;
    let cy = cur.y + cur.h / 2.0;

    struct Way {
        idx: usize,
        along: f32,
        across: f32,
        overlap: f32,
    }

    let ways: Vec<Way> = cells
        .iter()
        .enumerate()
        .filter(|&(i, _)| i != cur_idx)
        .map(|(idx, c)| {
            let r = c.rect;
            let bx = r.x + r.w / 2.0;
            let by = r.y + r.h / 2.0;
            let (along, across, overlap) = if dx != 0 {
                ((bx - cx) * dx as f32, (by - cy).abs(), (cur.y + cur.h).min(r.y + r.h) - cur.y.max(r.y))
            } else {
                ((by - cy) * dy as f32, (bx - cx).abs(), (cur.x + cur.w).min(r.x + r.w) - cur.x.max(r.x))
            };
            Way { idx, along, across, overlap }
        })
        .collect();

    fn pick<'a>(iter: impl Iterator<Item = &'a Way>, key: impl Fn(&Way) -> f32) -> Option<usize> {
        let mut best: Option<(&Way, f32)> = None;
        for w in iter {
            let k = key(w);
            let better = match best {
                None => true,
                Some((a, ka)) => k < ka || (k == ka && w.overlap > a.overlap),
            };
            if better {
                best = Some((w, k));
            }
        }
        best.map(|(w, _)| w.idx)
    }

    pick(ways.iter().filter(|w| w.overlap > 0.0 && w.along > 1.0), |w| w.along)
        .or_else(|| pick(ways.iter().filter(|w| w.overlap > 0.0 && w.along < -1.0), |w| w.along))
        .or_else(|| pick(ways.iter().filter(|w| w.along > 1.0), |w| w.along + 2.0 * w.across))
}

/// Tab navigation (`OverviewGrid.next`): next box in reading order (top to
/// bottom, left to right), wrapping to the first.
pub fn next(cells: &[Cell], from: usize) -> Option<usize> {
    if cells.is_empty() {
        return None;
    }
    let mut order: Vec<usize> = (0..cells.len()).collect();
    order.sort_by(|&a, &b| {
        cells[a]
            .rect
            .y
            .total_cmp(&cells[b].rect.y)
            .then_with(|| cells[a].rect.x.total_cmp(&cells[b].rect.x))
    });
    let next_pos = order.iter().position(|&i| i == from).map_or(0, |p| (p + 1) % order.len());
    Some(order[next_pos])
}

// ===== Pure workspace-number allocation =====

fn parse_min_id(name: &str) -> Option<i32> {
    let digits = name.strip_prefix("special:min")?;
    if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
        digits.parse().ok()
    } else {
        None
    }
}

/// Numbers in use: live numbered workspaces plus desktops with minimized
/// windows in `special:min<N>` (`Hypr.usedIds`).
pub fn used_ids(st: &hypr::State) -> BTreeSet<i32> {
    let mut used = BTreeSet::new();
    for w in &st.workspaces {
        if w.id > 0 {
            used.insert(w.id);
        }
    }
    for w in &st.specials {
        if let Some(id) = parse_min_id(&w.name) {
            used.insert(id);
        }
    }
    for c in &st.clients {
        if let Some(id) = parse_min_id(&c.workspace.name) {
            used.insert(id);
        }
    }
    used
}

/// Monitor's lowest home number not in use on any monitor (`Hypr.firstFreeHome`).
pub fn first_free_home(st: &hypr::State, monitor: &str) -> Option<i32> {
    let used = used_ids(st);
    st.homes
        .iter()
        .filter(|(id, mon)| **id > 0 && mon.as_str() == monitor)
        .map(|(&id, _)| id)
        .find(|id| !used.contains(id))
}

/// Lowest unused number past all configured homes (`Hypr.freeWorkspaceId`).
pub fn free_workspace_id(st: &hypr::State) -> i32 {
    let used = used_ids(st);
    let home_top = st.homes.keys().copied().filter(|&id| id > 0).max().unwrap_or(0);
    let mut id = home_top + 1;
    while used.contains(&id) {
        id += 1;
    }
    id
}

/// Chooses the target workspace for `go_new`/`move_to_new`: `(id, is_home)`, or
/// `None` when the monitor has no free home and `desk_limit < 18`.
fn pick_new_workspace(st: &hypr::State, desk_limit: i32, monitor: &str) -> Option<(i32, bool)> {
    if let Some(home) = first_free_home(st, monitor) {
        return Some((home, true));
    }
    if desk_limit < DEFAULT_DESK_LIMIT {
        return None;
    }
    Some((free_workspace_id(st), false))
}

// ===== Lua builders and guards =====

/// Strips an optional `0x`/`0X` prefix and verifies the address is non-empty
/// hexadecimal (`Hypr.qml` expects hex without `0x`; `hypr::Client.address`
/// already carries `0x`).
fn hex_address(address: &str) -> Option<&str> {
    let hex = address.strip_prefix("0x").or_else(|| address.strip_prefix("0X")).unwrap_or(address);
    if !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        Some(hex)
    } else {
        None
    }
}

fn is_special_name(name: &str) -> bool {
    name.strip_prefix("special:").is_some_and(|rest| !rest.is_empty())
}

fn is_monitor_name(monitor: &str) -> bool {
    !monitor.is_empty() && monitor.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// Encodes `s` as a Lua string literal, using three-digit decimal escapes for
/// backslashes, quotes and ASCII control bytes so a following digit is never
/// folded into the escape (`Hypr._lua`).
pub(crate) fn lua_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        let code = ch as u32;
        if ch == '\\' || ch == '"' || code <= 0x1f || code == 0x7f {
            let _ = write!(out, "\\{code:03}");
        } else {
            out.push(ch);
        }
    }
    out.push('"');
    out
}

fn still_lua(body: &str) -> String {
    format!(
        "local was = hl.get_config(\"cursor.no_warps\") == true local at = hl.get_cursor_pos() hl.config({{ cursor = {{ no_warps = true }} }}) local ok, err = pcall(function() {body} end) hl.config({{ cursor = {{ no_warps = was }} }}) hl.dispatch(hl.dsp.cursor.move({{ x = at.x, y = at.y }})) if not ok then error(err, 0) end"
    )
}

fn bring_lua(sel: &str) -> String {
    format!(
        "local w = hl.get_window({sel}) if w and w.mapped then local ws = w.workspace if ws and ws.special and ws.active and ws.monitor then hl.dispatch(hl.dsp.focus({{ monitor = ws.monitor.name }})) end hl.dispatch(hl.dsp.focus({{ window = {sel} }})) if w.floating then hl.dispatch(hl.dsp.window.alter_zorder({{ mode = \"top\", window = {sel} }})) end end"
    )
}

fn lua_go(id: i32) -> String {
    format!(
        "function() if IILITE and IILITE.go then IILITE.go({id}) else hl.dispatch(hl.dsp.focus({{ workspace = {id} }})) end end"
    )
}

fn lua_go_still(id: i32) -> String {
    let body = format!(
        "if IILITE and IILITE.go then IILITE.go({id}) else hl.dispatch(hl.dsp.focus({{ workspace = {id} }})) end"
    );
    format!("function() {} end", still_lua(&body))
}

fn lua_still_keyboard(id: i32) -> Option<String> {
    if id == 0 {
        return None;
    }
    let focus = "local ws = w.workspace if ws.special and ws.active and ws.monitor then hl.dispatch(hl.dsp.focus({ monitor = ws.monitor.name })) end hl.dispatch(hl.dsp.focus({ window = w }))";
    Some(format!(
        "function() local w = hl.get_active_window() if not w then local s = hl.get_workspace(\"{id}\") w = s and s.last_window end local m = hl.get_monitor_at_cursor() if w and m and w.monitor and w.monitor.name ~= m.name and w.workspace and w.workspace.visible then {} end end",
        still_lua(focus)
    ))
}

fn lua_show_on(monitor: &str, ws: i32, peek: bool) -> Option<String> {
    if monitor.is_empty() {
        return None;
    }
    let mon = lua_str(monitor);
    let follow_link = !peek;
    Some(format!(
        "function() local m = hl.get_monitor({mon}) if not m then return end local id = \"{ws}\" if IILITE and IILITE.show then IILITE.show({mon}, tostring(id), {follow_link}) elseif hl.get_workspace(tostring(id)) then if m.enabled == nil then m:set_workspace({{ workspace = tostring(id) }}) else m:set_workspace(tostring(id)) end else local F = hl.get_active_monitor() local w, wc = hl.get_config(\"cursor.no_warps\") == true, hl.get_config(\"cursor.warp_on_change_workspace\") hl.config({{ cursor = {{ no_warps = true, warp_on_change_workspace = 0 }} }}) hl.dispatch(hl.dsp.focus({{ monitor = {mon} }})) hl.dispatch(hl.dsp.focus({{ workspace = tonumber(id) }})) if F then hl.dispatch(hl.dsp.focus({{ monitor = F.name }})) end hl.config({{ cursor = {{ no_warps = w, warp_on_change_workspace = wc }} }}) end end"
    ))
}

fn lua_go_special(name: &str, monitor: &str) -> Option<String> {
    let short = name.strip_prefix("special:").filter(|s| !s.is_empty())?;
    let n = lua_str(name);
    let short_lua = lua_str(short);
    let here = if is_monitor_name(monitor) {
        format!("hl.dispatch(hl.dsp.focus({{ monitor = \"{monitor}\" }}))")
    } else {
        String::new()
    };
    Some(format!(
        "function() local s = hl.get_workspace({n}) if s and s.special and s.active and s.monitor then hl.dispatch(hl.dsp.focus({{ monitor = s.monitor.name }})) return end {here} hl.dispatch(hl.dsp.workspace.toggle_special({short_lua})) local t = hl.get_workspace({n}) if not (t and t.active) then return end local aw = hl.get_active_window() if aw and aw.workspace and aw.workspace.name == t.name then return end local w, best = nil, math.huge for _, c in ipairs(hl.get_workspace_windows({n})) do local h = c.focus_history_id if not h or h < 0 then h = 1e9 end if c.mapped and h < best then w, best = c, h end end if not w then return end local was = hl.get_config(\"cursor.no_warps\") == true hl.config({{ cursor = {{ no_warps = true }} }}) hl.dispatch(hl.dsp.focus({{ window = w }})) hl.config({{ cursor = {{ no_warps = was }} }}) end"
    ))
}

fn lua_move_to_special(address: &str, name: &str) -> Option<String> {
    let hex = hex_address(address)?;
    if !is_special_name(name) {
        return None;
    }
    Some(format!(
        "hl.dsp.window.move({{ workspace = {}, follow = false, window = \"address:0x{hex}\" }})",
        lua_str(name)
    ))
}

fn lua_focus_window(address: &str) -> Option<String> {
    let hex = hex_address(address)?;
    Some(format!("hl.dsp.focus({{ window = \"address:0x{hex}\" }})"))
}

fn lua_bring_window(address: &str) -> Option<String> {
    let hex = hex_address(address)?;
    let sel = format!("\"address:0x{hex}\"");
    Some(format!("function() {} end", bring_lua(&sel)))
}

fn lua_close_window(address: &str) -> Option<String> {
    let hex = hex_address(address)?;
    Some(format!("hl.dsp.window.close({{ window = \"address:0x{hex}\" }})"))
}

fn lua_move_window(address: &str, ws: i32) -> Option<String> {
    let hex = hex_address(address)?;
    Some(format!("hl.dsp.window.move({{ workspace = {ws}, follow = false, window = \"address:0x{hex}\" }})"))
}

fn lua_toggle_link(col: usize, edge: usize) -> String {
    let c = col + 1;
    let e = edge + 1;
    format!("function() if IILITE and IILITE.toggle_link then IILITE.toggle_link({c}, {e}) end end")
}

// ===== Actions (one Hyprland Lua dispatch each) =====

/// Switches to workspace `id` (following linked columns; pointer moves along).
pub async fn go(id: i32) {
    if hypr::is_lume_comp() {
        hypr::focus_workspace(id).await;
        return;
    }
    hypr::dispatch(&lua_go(id)).await;
}

/// Switches to workspace `id` without moving the pointer (`Hypr.focusWorkspaceStill`).
/// Follow up with [`still_keyboard`] ~300 ms after the overview closes so the
/// keyboard lands on the target workspace when no window sits under the cursor.
pub async fn go_still(id: i32) {
    if hypr::is_lume_comp() {
        hypr::focus_workspace(id).await;
        return;
    }
    hypr::dispatch(&lua_go_still(id)).await;
}

/// Hands keyboard focus to workspace `id`'s last window after a still switch
/// without warping the pointer (`Hypr._stillKeyboard`).
pub async fn still_keyboard(id: i32) {
    if let Some(expr) = lua_still_keyboard(id) {
        hypr::dispatch(&expr).await;
    }
}

/// Shows workspace `ws` on `monitor` without moving focus or pointer; with
/// `peek == true`, linked column partners stay put (`Hypr.showOn`).
pub async fn show_on(monitor: &str, ws: i32, peek: bool) {
    if let Some(expr) = lua_show_on(monitor, ws, peek) {
        hypr::dispatch(&expr).await;
    }
}

/// The number a new workspace on `monitor` gets (`Hypr.newOn`), as
/// `go_new` and `move_to_new` choose it: the surface records it in `asked`
/// before the dispatch, so its box finds its row at once.
pub fn new_on(st: &hypr::State, desk: &Desk, monitor: &str) -> Option<i32> {
    pick_new_workspace(st, desk.limit, monitor).map(|(id, _)| id)
}

/// Goes to a new workspace on `monitor` (`Hypr.goNew`): its first free home,
/// else the lowest free number past the homes when `desk.limit >= 18`. Returns
/// the chosen workspace number so the surface can record it in `asked`.
pub async fn go_new(st: &hypr::State, desk: &Desk, monitor: &str) -> Option<i32> {
    let (id, is_home) = pick_new_workspace(st, desk.limit, monitor)?;
    if is_home {
        go(id).await;
    } else {
        if monitor.is_empty() {
            return None;
        }
        let mon = lua_str(monitor);
        hypr::dispatch(&format!(
            "function() hl.dispatch(hl.dsp.focus({{ monitor = {mon} }})) hl.dispatch(hl.dsp.focus({{ workspace = {id} }})) end"
        ))
        .await;
    }
    Some(id)
}

/// Sends `address` to a new workspace on `monitor` without following it
/// (`Hypr.moveToNew`). Returns the chosen workspace number so the surface can
/// record it in `asked`.
pub async fn move_to_new(st: &hypr::State, desk: &Desk, address: &str, monitor: &str) -> Option<i32> {
    if hypr::is_lume_comp() {
        if address.is_empty() || address == "0x0" {
            return None;
        }
        let (id, _) = pick_new_workspace(st, desk.limit, monitor)?;
        move_window(address, id).await;
        return Some(id);
    }
    let hex = hex_address(address)?;
    let (id, is_home) = pick_new_workspace(st, desk.limit, monitor)?;
    if is_home {
        move_window(hex, id).await;
    } else {
        if monitor.is_empty() {
            return None;
        }
        let mon = lua_str(monitor);
        hypr::dispatch(&format!(
            "function() hl.dispatch(hl.dsp.window.move({{ workspace = {id}, follow = false, window = \"address:0x{hex}\" }})) hl.dispatch(hl.dsp.workspace.move({{ workspace = {id}, monitor = {mon} }})) end"
        ))
        .await;
    }
    Some(id)
}

/// Focuses an already-open special workspace where it sits, or toggles it open
/// on `monitor` (`""` = focused monitor) and focuses its last window (`Hypr.goSpecial`).
pub async fn go_special(name: &str, monitor: &str) {
    if let Some(expr) = lua_go_special(name, monitor) {
        hypr::dispatch(&expr).await;
    }
}

/// Sends `address` into special workspace `name` without following (`Hypr.moveToSpecial`).
pub async fn move_to_special(address: &str, name: &str) {
    if let Some(expr) = lua_move_to_special(address, name) {
        hypr::dispatch(&expr).await;
    }
}

/// Focuses window `address` (`Hypr.focusWindow`).
pub async fn focus_window(address: &str) {
    if hypr::is_lume_comp() {
        hypr::focus_window(address).await;
        return;
    }
    if let Some(expr) = lua_focus_window(address) {
        hypr::dispatch(&expr).await;
    }
}

/// Activates window `address`, keeping an active special workspace on its
/// monitor and raising floating windows on top (`Hypr.bringWindow`).
pub async fn bring_window(address: &str) {
    if hypr::is_lume_comp() {
        hypr::focus_window(address).await;
        return;
    }
    if let Some(expr) = lua_bring_window(address) {
        hypr::dispatch(&expr).await;
    }
}

/// Closes window `address` (`Hypr.closeWindow`).
pub async fn close_window(address: &str) {
    if hypr::is_lume_comp() {
        if let Err(err) = lume_wm::lume_comp::send_action(lume_wm::WmAction::CloseWindow {
            id: address.to_string(),
        })
        .await
        {
            log::warn!("lume-comp close_window({address}) failed: {err}");
        }
        return;
    }
    if let Some(expr) = lua_close_window(address) {
        hypr::dispatch(&expr).await;
    }
}

/// Moves window `address` to workspace `ws` without following (`Hypr.moveWindow`).
pub async fn move_window(address: &str, ws: i32) {
    if hypr::is_lume_comp() {
        if let Err(err) = lume_wm::lume_comp::send_action(lume_wm::WmAction::MoveWindowToWorkspace {
            id: address.to_string(),
            workspace: ws,
        })
        .await
        {
            log::warn!("lume-comp move_window({address}, {ws}) failed: {err}");
        }
        return;
    }
    if let Some(expr) = lua_move_window(address, ws) {
        hypr::dispatch(&expr).await;
    }
}

/// Toggles the desk link between adjacent monitors in column `col` (0-based -> Lua 1-based).
pub async fn toggle_link(col: usize, edge: usize) {
    hypr::dispatch(&lua_toggle_link(col, edge)).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(
        name: &str,
        w: i32,
        h: i32,
        scale: f64,
        reserved: [i32; 4],
        active_ws: i32,
        focused: bool,
    ) -> hypr::Monitor {
        hypr::Monitor {
            name: name.into(),
            width: w,
            height: h,
            scale,
            reserved,
            focused,
            active_workspace: hypr::WorkspaceRef { id: active_ws, name: active_ws.to_string() },
            ..hypr::Monitor::default()
        }
    }

    fn ws(id: i32, mon: &str) -> hypr::Workspace {
        hypr::Workspace { id, name: id.to_string(), monitor: mon.into(), ..hypr::Workspace::default() }
    }

    /// Real dual-monitor setup: eDP-1 (1-5) + HDMI-A-1 (6-10), workspaces 1, 6, 7.
    fn real_dual_setup() -> (hypr::State, Desk) {
        let mut homes = BTreeMap::new();
        for id in 1..=5 {
            homes.insert(id, "eDP-1".into());
        }
        for id in 6..=10 {
            homes.insert(id, "HDMI-A-1".into());
        }
        let st = hypr::State {
            // Put HDMI-A-1 first to also verify `monitors()` sorts by lowest home.
            monitors: vec![
                monitor("HDMI-A-1", 3840, 2160, 1.6, [0, 38, 0, 0], 6, true),
                monitor("eDP-1", 1920, 1200, 1.25, [0, 0, 0, 0], 1, false),
            ],
            workspaces: vec![ws(1, "eDP-1"), ws(6, "HDMI-A-1"), ws(7, "HDMI-A-1")],
            specials: Vec::new(),
            clients: Vec::new(),
            active: 6,
            homes,
        };
        let desk = Desk {
            outputs: vec!["eDP-1".into(), "HDMI-A-1".into()],
            columns: vec![vec![1, 6], vec![2, 7], vec![3, 8], vec![4, 9], vec![5, 10]],
            links: vec![vec![false]; 5],
            limit: 10,
        };
        (st, desk)
    }

    #[test]
    fn real_dual_monitor_grid_and_fit() {
        let (st, desk) = real_dual_setup();
        let asked = BTreeMap::new();
        let input = Input { hypr: &st, desk: &desk, screen: "HDMI-A-1", asked: &asked };

        // Monitor order follows lowest home: eDP-1 (1) before HDMI-A-1 (6).
        let mons = monitors(&st);
        assert_eq!(mons.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), vec!["eDP-1", "HDMI-A-1"]);
        assert_eq!(work_area(mons[0]), Rect { x: 0.0, y: 0.0, w: 1536.0, h: 960.0 });
        assert_eq!(work_area(mons[1]), Rect { x: 0.0, y: 38.0, w: 2400.0, h: 1312.0 });

        let g = fit(&input, 1800.0, 900.0);
        assert!(g.width > 0.0 && g.height > 0.0);
        assert!(g.scale < SCALE && g.scale >= 0.03);
        // Linear scale (1800 - 176) / 12000 shrinks to fit; per-box integer rounding
        // across 5 columns lands at 1801 px (same as OverviewGrid.qml).
        assert_eq!(g.width, 1801.0);
        assert!(g.height <= 900.0);

        let count = |kind: Kind| g.cells.iter().filter(|c| c.kind == kind).count();
        assert_eq!(count(Kind::Ws), 3);
        assert_eq!(count(Kind::Home), 7);
        assert_eq!(count(Kind::Add), 0);
        assert_eq!(count(Kind::Special), 1);
        assert_eq!(g.cols.len(), 5);
        assert_eq!(g.links.len(), 5);
        assert_eq!(g.labels.len(), 3);

        // Workspaces 1 and 6 share column 0: same hit X/W, 1 above 6.
        let c1 = g.cells.iter().find(|c| c.id == 1).unwrap();
        let c6 = g.cells.iter().find(|c| c.id == 6).unwrap();
        assert_eq!(c1.kind, Kind::Ws);
        assert_eq!(c6.kind, Kind::Ws);
        assert_eq!(c1.hit.x, c6.hit.x);
        assert_eq!(c1.hit.w, c6.hit.w);
        assert!(c1.rect.y < c6.rect.y);
        assert_eq!(g.cols[0].ids, vec![1, 6]);
        assert!(column_shown(&input, &g.cols[0]));
        assert!(!column_shown(&input, &g.cols[1]));
        assert!(!column_linked(&desk, 0));
        assert!(!edge_linked(&desk, 0, 0));

        // Focus & shown states: 6 is focused on HDMI-A-1, 1 is shown on eDP-1.
        assert!(focused_box(&st, c6));
        assert!(!shown_box(&st, c6));
        assert!(!focused_box(&st, c1));
        assert!(shown_box(&st, c1));

        // Special box does not exist yet and inherits the overview's screen.
        let sp = g.cells.iter().find(|c| c.kind == Kind::Special).unwrap();
        assert!(!sp.exists);
        assert_eq!(sp.monitor, "HDMI-A-1");
        assert_eq!(cell_id(sp), SPECIAL);
    }

    #[test]
    fn single_screen_shows_add_button_and_hides_free_homes() {
        let mut homes = BTreeMap::new();
        for id in 1..=5 {
            homes.insert(id, "eDP-1".into());
        }
        let st = hypr::State {
            monitors: vec![monitor("eDP-1", 1920, 1200, 1.25, [0, 0, 0, 0], 1, true)],
            workspaces: vec![ws(1, "eDP-1"), ws(2, "eDP-1"), ws(3, "eDP-1")],
            specials: Vec::new(),
            clients: Vec::new(),
            active: 1,
            homes,
        };
        let desk = Desk::default();
        let asked = BTreeMap::new();
        let input = Input { hypr: &st, desk: &desk, screen: "eDP-1", asked: &asked };

        let g = fit(&input, 1500.0, 900.0);
        let count = |kind: Kind| g.cells.iter().filter(|c| c.kind == kind).count();
        assert_eq!(count(Kind::Ws), 3);
        assert_eq!(count(Kind::Home), 0);
        assert_eq!(count(Kind::Add), 1);
        assert_eq!(count(Kind::Special), 1);

        let add = g.cells.iter().find(|c| c.kind == Kind::Add).unwrap();
        assert_eq!(add.id, -1);
        assert_eq!(add.key, Key::None);
        assert!(!add.exists);
        assert_eq!(add.rect.w, NEW_W);
        assert_eq!(cell_id(add), "add:eDP-1");
        assert!(g.scale <= SINGLE_SCALE);
        assert!(g.width <= 1500.0 && g.height <= 900.0);

        // Past 4 boxes on one screen, the row wraps onto two lines.
        let mut st2 = st.clone();
        st2.workspaces.push(ws(4, "eDP-1"));
        let input2 = Input { hypr: &st2, desk: &desk, screen: "eDP-1", asked: &asked };
        let g2 = geometry(&input2, 0.2);
        let ws1 = g2.cells.iter().find(|c| c.id == 1).unwrap();
        let ws4 = g2.cells.iter().find(|c| c.id == 4).unwrap();
        let add2 = g2.cells.iter().find(|c| c.kind == Kind::Add).unwrap();
        assert!(ws4.rect.y > ws1.rect.y);
        assert_eq!(ws4.rect.y, add2.rect.y);
    }

    #[test]
    fn step_and_next_walk_dual_grid() {
        let (st, desk) = real_dual_setup();
        let asked = BTreeMap::new();
        let input = Input { hypr: &st, desk: &desk, screen: "HDMI-A-1", asked: &asked };
        let g = fit(&input, 1800.0, 900.0);

        let idx = |id: &str| g.cells.iter().position(|c| cell_id(c) == id).unwrap();

        // Horizontal movement stays on the row and wraps at the edges.
        assert_eq!(step(&g.cells, idx("1"), 1, 0), Some(idx("2")));
        assert_eq!(step(&g.cells, idx("5"), 1, 0), Some(idx("1")));
        assert_eq!(step(&g.cells, idx("1"), -1, 0), Some(idx("5")));

        // Vertical movement walks the column and reaches the special box under col 2.
        assert_eq!(step(&g.cells, idx("1"), 0, 1), Some(idx("6")));
        assert_eq!(step(&g.cells, idx("6"), 0, -1), Some(idx("1")));
        assert_eq!(step(&g.cells, idx("8"), 0, 1), Some(idx(SPECIAL)));
        assert_eq!(step(&g.cells, idx(SPECIAL), 0, -1), Some(idx("8")));
        // From the lone special box, Right falls back off-line to the nearest box rightward.
        let right_from_special = step(&g.cells, idx(SPECIAL), 1, 0).unwrap();
        assert_eq!(cell_id(&g.cells[right_from_special]), "9");

        // Tab walks every box in reading order (top row, bottom row, special) and wraps.
        let mut cur = idx("1");
        let mut visited = vec![cell_id(&g.cells[cur])];
        for _ in 0..g.cells.len() {
            cur = next(&g.cells, cur).unwrap();
            visited.push(cell_id(&g.cells[cur]));
        }
        assert_eq!(
            visited,
            vec!["1", "2", "3", "4", "5", "6", "7", "8", "9", "10", SPECIAL, "1"]
        );
    }

    #[test]
    fn desk_parses_null_and_json() {
        let fallback = Desk { outputs: vec![], columns: vec![], links: vec![], limit: 18 };
        assert_eq!(parse_desk("null"), fallback);
        assert_eq!(parse_desk("  null\n"), fallback);
        assert_eq!(parse_desk("\"null\""), fallback);
        assert_eq!(parse_desk(""), fallback);
        assert_eq!(parse_desk("not json"), fallback);

        let raw = r#"{"outputs":["eDP-1","HDMI-A-1"],"columns":[[1,6],[2,7]],"links":[[false],[true]],"limit":10}"#;
        let parsed = parse_desk(raw);
        assert_eq!(parsed.outputs, vec!["eDP-1", "HDMI-A-1"]);
        assert_eq!(parsed.columns, vec![vec![1, 6], vec![2, 7]]);
        assert_eq!(parsed.links, vec![vec![false], vec![true]]);
        assert_eq!(parsed.limit, 10);
        assert!(!column_linked(&parsed, 0));
        assert!(column_linked(&parsed, 1));
        assert!(edge_linked(&parsed, 1, 0));

        // JSON-string-wrapped reply from `j/repl` decodes identically.
        let wrapped = serde_json::to_string(raw).unwrap();
        assert_eq!(parse_desk(&wrapped), parsed);
    }

    #[test]
    fn monitor_metadata_and_rotation() {
        let mut rotated = monitor("DP-1", 2560, 1440, 1.0, [0, 0, 0, 0], 1, false);
        rotated.transform = 1;
        rotated.description = "LG Electronics 25UM58G".into();
        assert_eq!(rotated.logical_size(), (1440.0, 2560.0));
        assert_eq!(monitor_label(&rotated), "LG");
        assert_eq!(monitor_icon(&rotated), ("".into(), false));

        // Invalid dimensions fall back to 1920x1080.
        assert_eq!(hypr::Monitor::default().logical_size(), (1920.0, 1080.0));

        let edp = monitor("eDP-1", 1920, 1200, 1.25, [0, 0, 0, 0], 1, false);
        assert!(is_built_in(&edp));
        assert_eq!(monitor_label(&edp), "");
        assert_eq!(monitor_icon(&edp), ("laptop".into(), false));

        let tv = monitor("HDMI-A-1", 3840, 2160, 1.6, [0, 38, 0, 0], 6, true);
        assert!(!is_built_in(&tv));
        assert_eq!(monitor_label(&tv), "");
        assert_eq!(monitor_icon(&tv), ("tv".into(), false));

        let low = monitor("DP-2", 1920, 1080, 1.0, [0, 0, 0, 0], 11, false);
        assert_eq!(monitor_label(&low), "");
        assert_eq!(monitor_icon(&low), ("monitor".into(), true));
    }

    #[test]
    fn workspace_allocation_and_lua_guards() {
        let (mut st, desk) = real_dual_setup();
        // Workspace 2 is minimized in `special:min2`: must count as used.
        st.specials.push(hypr::Workspace {
            id: -98,
            name: "special:min2".into(),
            monitor: "eDP-1".into(),
            ..hypr::Workspace::default()
        });
        assert_eq!(first_free_home(&st, "eDP-1"), Some(3));
        assert_eq!(first_free_home(&st, "HDMI-A-1"), Some(8));
        assert_eq!(free_workspace_id(&st), 11);

        // Fill all eDP-1 homes; limit 10 stops creation, limit 18 allocates 11.
        for id in [2, 3, 4, 5] {
            st.workspaces.push(ws(id, "eDP-1"));
        }
        assert_eq!(pick_new_workspace(&st, desk.limit, "eDP-1"), None);
        assert_eq!(pick_new_workspace(&st, 18, "eDP-1"), Some((11, false)));

        // Address normalization accepts with or without `0x` and rejects non-hex.
        assert_eq!(hex_address("0x55aB"), Some("55aB"));
        assert_eq!(hex_address("55aB"), Some("55aB"));
        assert_eq!(hex_address("0x"), None);
        assert_eq!(hex_address("0x123g"), None);
        assert_eq!(
            lua_focus_window("0xabc").as_deref(),
            Some("hl.dsp.focus({ window = \"address:0xabc\" })")
        );
        assert_eq!(lua_focus_window("abc"), lua_focus_window("0xabc"));
        assert!(lua_bring_window("not-hex").is_none());

        // Special name validation and Lua escaping.
        assert!(lua_move_to_special("0x1", "special:").is_none());
        assert!(lua_move_to_special("0x1", "regular").is_none());
        assert_eq!(lua_str("a\"b\\c\n1"), "\"a\\034b\\092c\\0101\"");

        // 0-based column/edge -> Lua 1-based.
        assert_eq!(
            lua_toggle_link(0, 0),
            "function() if IILITE and IILITE.toggle_link then IILITE.toggle_link(1, 1) end end"
        );
        assert!(lua_still_keyboard(0).is_none());
        assert!(lua_still_keyboard(6).is_some());
        assert!(lua_go_special(SPECIAL, "HDMI-A-1").unwrap().contains("monitor = \"HDMI-A-1\""));
        assert!(!lua_go_special(SPECIAL, "").unwrap().contains("monitor = \"\""));
    }
}
