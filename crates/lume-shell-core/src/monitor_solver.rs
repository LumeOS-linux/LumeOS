// SPDX-License-Identifier: GPL-3.0-or-later
//! Zero-gap, zero-overlap multi-monitor layout solver for Hyprland's integer
//! logical-pixel coordinate model.
//!
//! Guarantees three invariants across all active standalone monitors:
//! 1. **Zero Overlap**: no two monitors share any interior logical pixels.
//! 2. **Connected Seam (`>= 16` px)**: all monitors form a single connected
//!    component under flush edge contact with shared seam length `>= MIN_SEAM`.
//! 3. **Origin Normalized**: `min(x) == 0` and `min(y) == 0`.
//!
//! Includes exact 1/120 scale snapping that preserves Hyprland's `%.2f`-rounded
//! odd `1/8` scales (`1.125`, `1.375`, `1.625`, `1.875`, etc.), exact 1D
//! interval subtraction for interactive dragging, and Prim-MST + BFS flush
//! layout packing for scale/resolution/orientation/hotplug reflow.

use std::collections::VecDeque;

/// Minimum shared flush seam length in logical pixels for two monitors to be
/// considered connected (avoids corner-only or sub-cursor pinholes).
pub const MIN_SEAM: i32 = 16;

/// Magnetic alignment snap distance in logical pixels during interactive drag.
pub const MAGNETIC_SNAP_PX: i32 = 28;

/// Standard fractional scales on Hyprland's 1/120 grid offered across monitors.
const STANDARD_SCALES: [f64; 13] = [
    1.0,
    1.125,
    1.2,
    1.25,
    4.0 / 3.0,
    1.5,
    1.6,
    1.75,
    1.875,
    2.0,
    2.25,
    2.5,
    3.0,
];

/// Axis-aligned monitor rectangle in Hyprland logical pixel coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorBox {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl MonitorBox {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    #[inline]
    pub const fn right(self) -> i32 {
        self.x + self.w
    }

    #[inline]
    pub const fn bottom(self) -> i32 {
        self.y + self.h
    }

    #[inline]
    pub fn center_x(self) -> f64 {
        f64::from(self.x) + f64::from(self.w) * 0.5
    }

    #[inline]
    pub fn center_y(self) -> f64 {
        f64::from(self.y) + f64::from(self.h) * 0.5
    }

    /// Strict interior overlap (touching edges do not overlap).
    #[inline]
    pub const fn overlaps(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }

    /// Shared flush edge length in logical pixels (`0` if not flush-touching or
    /// if overlapping).
    pub fn shared_seam(self, other: Self) -> i32 {
        if self.overlaps(other) {
            return 0;
        }
        if self.right() == other.x || other.right() == self.x {
            return (self.bottom().min(other.bottom()) - self.y.max(other.y)).max(0);
        }
        if self.bottom() == other.y || other.bottom() == self.y {
            return (self.right().min(other.right()) - self.x.max(other.x)).max(0);
        }
        0
    }

    /// True if `self` and `other` touch flush along an edge with seam length
    /// at least `effective_seam(self, other, min_seam)`.
    pub fn touches_with_seam(self, other: Self, min_seam: i32) -> bool {
        let req = effective_min_seam(self, other, min_seam);
        self.shared_seam(other) >= req
    }
}

#[inline]
fn effective_min_seam(a: MonitorBox, b: MonitorBox, min_seam: i32) -> i32 {
    min_seam.min(a.w).min(a.h).min(b.w).min(b.h).max(1)
}

/// Quantizes `scale` to Hyprland's exact `1/120` fractional-scaling grid
/// without mis-snapping `hyprctl -j`'s 2-decimal-rounded odd `1/8` scales
/// (`1.125` → `1.12`/`1.13`, `1.375` → `1.37`/`1.38`, `1.625` → `1.62`/`1.63`,
/// `1.875` → `1.87`/`1.88`, and their `+1.0`/`+2.0` counterparts).
pub fn snap_scale_exact(scale: f64) -> f64 {
    if !scale.is_finite() || scale <= 0.0 {
        return 1.0;
    }

    // Already an exact 1/120 grid value (e.g. 1.125, 4/3, 1.6, 134/120).
    let k120 = (scale * 120.0).round();
    if (scale * 120.0 - k120).abs() < 1e-4 {
        return (k120 / 120.0).max(1.0 / 120.0);
    }

    // Recognize Hyprland's `%.2f`-rounded output for odd 1/8 scales:
    // n.125 -> n.12/n.13, n.375 -> n.37/n.38, n.625 -> n.62/n.63, n.875 -> n.87/n.88.
    let hundredths = (scale * 100.0).round();
    if (scale * 100.0 - hundredths).abs() < 1e-4 {
        let h_int = hundredths as i64;
        let whole = (h_int / 100) as f64;
        let frac = h_int.rem_euclid(100);
        match frac {
            12 | 13 => return whole + 0.125,
            37 | 38 => return whole + 0.375,
            62 | 63 => return whole + 0.625,
            87 | 88 => return whole + 0.875,
            _ => {}
        }
    }

    (k120 / 120.0).max(1.0 / 120.0)
}

/// Exact Hyprland integer logical size `(width, height)` after `snap_scale_exact`
/// and rotation (`transform % 2 == 1` swaps width and height).
pub fn logical_size(phys_w: u32, phys_h: u32, scale: f64, transform: u8) -> (i32, i32) {
    let rot = (transform % 2) == 1;
    let (pw, ph) = if rot { (phys_h, phys_w) } else { (phys_w, phys_h) };
    let sc = snap_scale_exact(scale);
    ((f64::from(pw) / sc).round() as i32, (f64::from(ph) / sc).round() as i32)
}

/// Valid fractional scales on Hyprland's `1/120` grid (`1.0×..=3.0×`) for a
/// display of physical resolution `(phys_w, phys_h)`.
///
/// Combines exact integer divisors on the `1/120` grid with standard fractional
/// scales (`1.0`, `1.125`, `1.2`, `1.25`, `4/3`, `1.5`, `1.6`, `1.75`, `1.875`,
/// `2.0`, `2.25`, `2.5`, `3.0`) whenever the resulting logical size remains
/// usable (`>= 640×360`), ensuring e.g. `1.5×` on `2560×1440` and `1.25×`/`1.5×`
/// on `1366×768` are always available.
pub fn valid_scales(phys_w: u32, phys_h: u32) -> Vec<f64> {
    if phys_w == 0 || phys_h == 0 {
        return vec![1.0, 1.25, 1.5, 1.75, 2.0];
    }

    let w120 = u64::from(phys_w) * 120;
    let h120 = u64::from(phys_h) * 120;
    let mut grid_ks: Vec<u64> = Vec::new();

    // 1. Exact 1/120 integer divisors where logical size stays usable.
    for k in 120u64..=360 {
        if w120 % k == 0 && h120 % k == 0 {
            let lw = w120 / k;
            let lh = h120 / k;
            if lw >= 640 && lh >= 360 {
                grid_ks.push(k);
            }
        }
    }

    // 2. Always include standard fractional scales whose logical size stays usable.
    for &s in &STANDARD_SCALES {
        let k = (s * 120.0).round() as u64;
        let sc = k as f64 / 120.0;
        let lw = (f64::from(phys_w) / sc).round() as u64;
        let lh = (f64::from(phys_h) / sc).round() as u64;
        if (k == 120 || (lw >= 640 && lh >= 360)) && !grid_ks.contains(&k) {
            grid_ks.push(k);
        }
    }

    if grid_ks.is_empty() {
        grid_ks.push(120);
    }
    grid_ks.sort_unstable();
    grid_ks.dedup();
    grid_ks.into_iter().map(|k| k as f64 / 120.0).collect()
}

/// Shifts all boxes so `(min_x, min_y) == (0, 0)`.
pub fn normalize_origin(boxes: &[MonitorBox]) -> Vec<(i32, i32)> {
    if boxes.is_empty() {
        return Vec::new();
    }
    let min_x = boxes.iter().map(|b| b.x).min().unwrap_or(0);
    let min_y = boxes.iter().map(|b| b.y).min().unwrap_or(0);
    boxes.iter().map(|b| (b.x - min_x, b.y - min_y)).collect()
}

/// Checks Zero Overlap and BFS connectivity (`seam >= MIN_SEAM`) without
/// requiring `(min_x, min_y) == (0, 0)`.
pub fn verify_topology(boxes: &[MonitorBox]) -> Result<(), String> {
    if boxes.is_empty() {
        return Ok(());
    }
    for (i, b) in boxes.iter().enumerate() {
        if b.w <= 0 || b.h <= 0 {
            return Err(format!("monitor {i} has non-positive size {}x{}", b.w, b.h));
        }
    }
    for i in 0..boxes.len() {
        for j in (i + 1)..boxes.len() {
            if boxes[i].overlaps(boxes[j]) {
                return Err(format!(
                    "monitors {i} ({:?}) and {j} ({:?}) overlap",
                    boxes[i], boxes[j]
                ));
            }
        }
    }
    if !is_connected(boxes) {
        return Err(format!(
            "monitors are not a single connected component with seam >= {MIN_SEAM} px"
        ));
    }
    Ok(())
}

/// Verifies all three layout invariants:
/// 1. Zero Overlap
/// 2. BFS connectivity with `seam >= MIN_SEAM` (16 px)
/// 3. Origin normalized (`(min_x, min_y) == (0, 0)`)
pub fn verify_invariants(boxes: &[MonitorBox]) -> Result<(), String> {
    verify_topology(boxes)?;
    if !boxes.is_empty() {
        let min_x = boxes.iter().map(|b| b.x).min().unwrap_or(0);
        let min_y = boxes.iter().map(|b| b.y).min().unwrap_or(0);
        if min_x != 0 || min_y != 0 {
            return Err(format!(
                "origin is ({min_x}, {min_y}), expected (0, 0)"
            ));
        }
    }
    Ok(())
}

fn is_connected(boxes: &[MonitorBox]) -> bool {
    if boxes.len() <= 1 {
        return true;
    }
    let mut visited = vec![false; boxes.len()];
    let mut q = VecDeque::new();
    visited[0] = true;
    q.push_back(0usize);
    let mut seen = 1usize;

    while let Some(u) = q.pop_front() {
        for v in 0..boxes.len() {
            if !visited[v] && boxes[u].touches_with_seam(boxes[v], MIN_SEAM) {
                visited[v] = true;
                seen += 1;
                q.push_back(v);
            }
        }
    }
    seen == boxes.len()
}

fn has_any_overlap(boxes: &[MonitorBox]) -> bool {
    for i in 0..boxes.len() {
        for j in (i + 1)..boxes.len() {
            if boxes[i].overlaps(boxes[j]) {
                return true;
            }
        }
    }
    false
}

/// Subtracts closed integer intervals `forbidden` from `[lo, hi]`, returning
/// sorted disjoint closed intervals `[a, b]` with `a <= b`.
fn subtract_intervals(lo: i32, hi: i32, forbidden: &[(i32, i32)]) -> Vec<(i32, i32)> {
    if lo > hi {
        return Vec::new();
    }
    let mut cur = vec![(lo, hi)];
    for &(f_lo, f_hi) in forbidden {
        if f_lo > f_hi {
            continue;
        }
        let mut next = Vec::with_capacity(cur.len() + 1);
        for (a, b) in cur {
            if f_hi < a || f_lo > b {
                next.push((a, b));
            } else {
                if f_lo > a {
                    next.push((a, f_lo - 1));
                }
                if f_hi < b {
                    next.push((f_hi + 1, b));
                }
            }
        }
        cur = next;
        if cur.is_empty() {
            break;
        }
    }
    cur
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Side {
    Left,
    Right,
    Above,
    Below,
}

impl Side {
    const ALL: [Self; 4] = [Self::Left, Self::Right, Self::Above, Self::Below];
}

/// Computes all valid closed intervals along the sliding axis where a monitor
/// of size `(w, h)` can sit flush against `host` on `side` with
/// `seam >= effective_min_seam` and ZERO overlap with every monitor in `statics`.
///
/// Returns `(fixed_coord, is_x_fixed, valid_intervals)`.
fn valid_flush_intervals(
    statics: &[MonitorBox],
    host: MonitorBox,
    side: Side,
    w: i32,
    h: i32,
) -> (i32, bool, Vec<(i32, i32)>) {
    let req_seam = effective_min_seam(host, MonitorBox::new(0, 0, w, h), MIN_SEAM);
    match side {
        Side::Left | Side::Right => {
            let fixed_x = if side == Side::Left { host.x - w } else { host.right() };
            let lo = host.y - h + req_seam;
            let hi = host.bottom() - req_seam;
            let mut forbidden = Vec::new();
            for o in statics {
                // Any static box overlapping horizontally with [fixed_x, fixed_x + w)
                // forbids y in [o.y - h + 1, o.bottom() - 1].
                if fixed_x < o.right() && o.x < fixed_x + w {
                    forbidden.push((o.y - h + 1, o.bottom() - 1));
                }
            }
            (fixed_x, true, subtract_intervals(lo, hi, &forbidden))
        }
        Side::Above | Side::Below => {
            let fixed_y = if side == Side::Above { host.y - h } else { host.bottom() };
            let lo = host.x - w + req_seam;
            let hi = host.right() - req_seam;
            let mut forbidden = Vec::new();
            for o in statics {
                // Any static box overlapping vertically with [fixed_y, fixed_y + h)
                // forbids x in [o.x - w + 1, o.right() - 1].
                if fixed_y < o.bottom() && o.y < fixed_y + h {
                    forbidden.push((o.x - w + 1, o.right() - 1));
                }
            }
            (fixed_y, false, subtract_intervals(lo, hi, &forbidden))
        }
    }
}

/// Applies magnetic edge/center snapping within `[lo, hi]` without ever leaving
/// the valid interval.
fn apply_magnetic_snap(
    raw: i32,
    lo: i32,
    hi: i32,
    statics: &[MonitorBox],
    size: i32,
    vertical_axis: bool,
    threshold: i32,
) -> (i32, bool) {
    let mut best_val = raw;
    let mut best_dist = threshold + 1;
    let mut snapped = false;

    for o in statics {
        let (o_start, o_size) = if vertical_axis { (o.y, o.h) } else { (o.x, o.w) };
        let o_end = o_start + o_size;
        let candidates = [
            o_start,                      // top-to-top / left-to-left
            o_end - size,                 // bottom-to-bottom / right-to-right
            o_start + (o_size - size) / 2, // center-to-center
            o_end,                        // corner-aligned outer
            o_start - size,               // corner-aligned inner
        ];
        for cand in candidates {
            if cand >= lo && cand <= hi {
                let d = (cand - raw).abs();
                if d <= threshold && d < best_dist {
                    best_dist = d;
                    best_val = cand;
                    snapped = true;
                }
            }
        }
    }
    (best_val, snapped)
}

/// Finds the optimal flush position for a monitor of size `(w, h)` against any
/// box in `statics`, closest to `(target_x, target_y)`, guaranteeing ZERO
/// overlap and `seam >= MIN_SEAM`.
fn find_best_flush_position(
    statics: &[MonitorBox],
    w: i32,
    h: i32,
    target_x: i32,
    target_y: i32,
    magnetic_threshold: i32,
) -> (i32, i32) {
    let mut best: Option<(i64, i64, i32, i32)> = None; // (raw_dist2, snap_bonus, x, y)

    for &host in statics {
        for side in Side::ALL {
            let (fixed, is_x_fixed, intervals) = valid_flush_intervals(statics, host, side, w, h);
            for (lo, hi) in intervals {
                let (raw_x, raw_y, snapped_x, snapped_y, snapped) = if is_x_fixed {
                    let ry = target_y.clamp(lo, hi);
                    let (sy, did_snap) = if magnetic_threshold > 0 {
                        apply_magnetic_snap(ry, lo, hi, statics, h, true, magnetic_threshold)
                    } else {
                        (ry, false)
                    };
                    (fixed, ry, fixed, sy, did_snap)
                } else {
                    let rx = target_x.clamp(lo, hi);
                    let (sx, did_snap) = if magnetic_threshold > 0 {
                        apply_magnetic_snap(rx, lo, hi, statics, w, false, magnetic_threshold)
                    } else {
                        (rx, false)
                    };
                    (rx, fixed, sx, fixed, did_snap)
                };

                let dx = i64::from(raw_x) - i64::from(target_x);
                let dy = i64::from(raw_y) - i64::from(target_y);
                let raw_dist2 = dx * dx + dy * dy;
                // Prefer exact magnetic alignment on ties (e.g. inner corners).
                let snap_rank = if snapped { 0 } else { 1 };
                let cand = (raw_dist2, snap_rank, snapped_x, snapped_y);
                if best.is_none_or(|b| cand < b) {
                    best = Some(cand);
                }
            }
        }
    }

    match best {
        Some((_, _, x, y)) => (x, y),
        None => {
            // Mathematically unreachable for non-empty `statics` (the rightmost
            // monitor's right edge is always unblocked), kept as a safe fallback.
            let max_r = statics.iter().map(|b| b.right()).max().unwrap_or(0);
            let y = statics.first().map_or(0, |b| b.y);
            (max_r, y)
        }
    }
}

/// Interactive drag solver: moves `boxes[dragged_idx]` toward
/// `(target_x, target_y)` using exact 1D interval subtraction against all
/// static monitors, guaranteeing ZERO overlap and flush contact (`seam >= 16` px)
/// with 28 px magnetic edge/center snapping.
///
/// If dragging `dragged_idx` disconnects the remaining static monitors (i.e. it
/// was a bridge monitor), the remaining monitors are compacted first while
/// keeping their anchor in place so the layout never splits into islands.
pub fn solve_drag(
    boxes: &[MonitorBox],
    dragged_idx: usize,
    target_x: i32,
    target_y: i32,
) -> Vec<(i32, i32)> {
    let n = boxes.len();
    if n == 0 {
        return Vec::new();
    }
    if n == 1 || dragged_idx >= n {
        return boxes.iter().map(|b| (b.x, b.y)).collect();
    }

    // Collect static monitors (all indices != dragged_idx).
    let mut static_indices: Vec<usize> = (0..n).filter(|&i| i != dragged_idx).collect();
    let mut static_boxes: Vec<MonitorBox> = static_indices.iter().map(|&i| boxes[i]).collect();

    // If dragging a bridge monitor disconnected the remaining monitors (or they
    // had pre-existing overlaps), compact them while preserving an anchor's spot.
    if static_boxes.len() > 1 && (!is_connected(&static_boxes) || has_any_overlap(&static_boxes)) {
        // Choose anchor closest to origin (0, 0) among remaining static monitors.
        let anchor_local = static_boxes
            .iter()
            .enumerate()
            .min_by_key(|(_, b)| (i64::from(b.x).pow(2) + i64::from(b.y).pow(2), b.x, b.y))
            .map_or(0, |(i, _)| i);
        let anchor_orig = (static_boxes[anchor_local].x, static_boxes[anchor_local].y);
        let compacted = solve_layout_internal(&static_boxes, anchor_local, false);
        let dx = anchor_orig.0 - compacted[anchor_local].0;
        let dy = anchor_orig.1 - compacted[anchor_local].1;
        for (b, (cx, cy)) in static_boxes.iter_mut().zip(compacted) {
            b.x = cx + dx;
            b.y = cy + dy;
        }
    }

    let dragged = boxes[dragged_idx];
    let (new_x, new_y) = find_best_flush_position(
        &static_boxes,
        dragged.w,
        dragged.h,
        target_x,
        target_y,
        MAGNETIC_SNAP_PX,
    );

    let mut out = vec![(0, 0); n];
    for (orig_i, sb) in static_indices.drain(..).zip(static_boxes) {
        out[orig_i] = (sb.x, sb.y);
    }
    out[dragged_idx] = (new_x, new_y);
    out
}

/// Edge cost for Prim's MST: favors already-touching pairs first, then smallest
/// gap distance, then closest centers.
fn prim_edge_cost(a: MonitorBox, b: MonitorBox) -> f64 {
    let dx = (b.x - a.right()).max(a.x - b.right()).max(0);
    let dy = (b.y - a.bottom()).max(a.y - b.bottom()).max(0);
    let gap = f64::from(dx).hypot(f64::from(dy));
    let cd = (a.center_x() - b.center_x()).hypot(a.center_y() - b.center_y());

    if gap == 0.0 && a.touches_with_seam(b, MIN_SEAM) {
        return cd * 1e-6;
    }

    let ox = a.right().min(b.right()) - a.x.max(b.x);
    let oy = a.bottom().min(b.bottom()) - a.y.max(b.y);
    let req = effective_min_seam(a, b, MIN_SEAM);
    let corner_penalty = if ox < req && oy < req { 500.0 } else { 0.0 };
    gap * 1000.0 + corner_penalty + cd
}

/// Determines the preferred flush side of `child` relative to `parent` based on
/// their input boxes.
fn preferred_side(parent: MonitorBox, child: MonitorBox, parent_idx: usize, child_idx: usize) -> Side {
    let denom_x = (f64::from(parent.w + child.w) * 0.5).max(1.0);
    let denom_y = (f64::from(parent.h + child.h) * 0.5).max(1.0);
    let dcx = (child.center_x() - parent.center_x()) / denom_x;
    let dcy = (child.center_y() - parent.center_y()) / denom_y;

    if dcx.abs() < 1e-9 && dcy.abs() < 1e-9 {
        return if child_idx >= parent_idx { Side::Right } else { Side::Left };
    }

    if dcx.abs() >= dcy.abs() {
        if dcx >= 0.0 { Side::Right } else { Side::Left }
    } else if dcy >= 0.0 {
        Side::Below
    } else {
        Side::Above
    }
}

/// Preserves top/bottom/left/right/center alignment or relative offset when
/// placing `child` flush against `new_parent`.
fn target_axis_offset(
    orig_parent: MonitorBox,
    orig_child: MonitorBox,
    new_parent: MonitorBox,
    side: Side,
) -> (i32, i32) {
    match side {
        Side::Left | Side::Right => {
            let x = if side == Side::Left {
                new_parent.x - orig_child.w
            } else {
                new_parent.right()
            };
            let y = if (orig_child.y - orig_parent.y).abs() <= 2 {
                new_parent.y
            } else if (orig_child.bottom() - orig_parent.bottom()).abs() <= 2 {
                new_parent.bottom() - orig_child.h
            } else if (orig_child.center_y() - orig_parent.center_y()).abs() <= 2.0 {
                new_parent.y + (new_parent.h - orig_child.h) / 2
            } else {
                new_parent.y + (orig_child.y - orig_parent.y)
            };
            (x, y)
        }
        Side::Above | Side::Below => {
            let y = if side == Side::Above {
                new_parent.y - orig_child.h
            } else {
                new_parent.bottom()
            };
            let x = if (orig_child.x - orig_parent.x).abs() <= 2 {
                new_parent.x
            } else if (orig_child.right() - orig_parent.right()).abs() <= 2 {
                new_parent.right() - orig_child.w
            } else if (orig_child.center_x() - orig_parent.center_x()).abs() <= 2.0 {
                new_parent.x + (new_parent.w - orig_child.w) / 2
            } else {
                new_parent.x + (orig_child.x - orig_parent.x)
            };
            (x, y)
        }
    }
}

fn solve_layout_internal(boxes: &[MonitorBox], anchor_idx: usize, normalize: bool) -> Vec<(i32, i32)> {
    let n = boxes.len();
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return if normalize { vec![(0, 0)] } else { vec![(boxes[0].x, boxes[0].y)] };
    }

    let root = anchor_idx.min(n - 1);

    // 1. Prim's MST rooted at `root`.
    let mut in_tree = vec![false; n];
    let mut parent = vec![usize::MAX; n];
    let mut order = Vec::with_capacity(n);

    in_tree[root] = true;
    order.push(root);

    for _ in 1..n {
        let mut best_edge: Option<(f64, usize, usize)> = None;
        for u in 0..n {
            if !in_tree[u] {
                continue;
            }
            for v in 0..n {
                if in_tree[v] {
                    continue;
                }
                let cost = prim_edge_cost(boxes[u], boxes[v]);
                let cand = (cost, u, v);
                if best_edge.is_none_or(|b| cand.0 < b.0) {
                    best_edge = Some(cand);
                }
            }
        }
        if let Some((_, u, v)) = best_edge {
            in_tree[v] = true;
            parent[v] = u;
            order.push(v);
        }
    }

    // 2. BFS-order flush placement with exact 1D interval subtraction + fallback.
    let mut placed_slots: Vec<Option<MonitorBox>> = vec![None; n];
    let mut placed_list: Vec<MonitorBox> = Vec::with_capacity(n);

    placed_slots[root] = Some(boxes[root]);
    placed_list.push(boxes[root]);

    for &child_idx in order.iter().skip(1) {
        let p_idx = parent[child_idx];
        let orig_p = boxes[p_idx];
        let orig_c = boxes[child_idx];
        let new_p = placed_slots[p_idx].expect("parent placed before child in Prim order");

        let side = preferred_side(orig_p, orig_c, p_idx, child_idx);
        let (want_x, want_y) = target_axis_offset(orig_p, orig_c, new_p, side);

        let (fixed, is_x_fixed, intervals) =
            valid_flush_intervals(&placed_list, new_p, side, orig_c.w, orig_c.h);

        let (cx, cy) = if !intervals.is_empty() {
            // Pick closest point inside valid intervals on the preferred side.
            let mut best: Option<(i64, i32, i32)> = None;
            for (lo, hi) in intervals {
                let (rx, ry) = if is_x_fixed {
                    (fixed, want_y.clamp(lo, hi))
                } else {
                    (want_x.clamp(lo, hi), fixed)
                };
                let dx = i64::from(rx) - i64::from(want_x);
                let dy = i64::from(ry) - i64::from(want_y);
                let d2 = dx * dx + dy * dy;
                if best.is_none_or(|b| d2 < b.0) {
                    best = Some((d2, rx, ry));
                }
            }
            let (_, rx, ry) = best.unwrap();
            (rx, ry)
        } else {
            // Fallback: exact 1D interval search across all 4 sides of all placed boxes.
            find_best_flush_position(&placed_list, orig_c.w, orig_c.h, want_x, want_y, 0)
        };

        let placed = MonitorBox::new(cx, cy, orig_c.w, orig_c.h);
        placed_slots[child_idx] = Some(placed);
        placed_list.push(placed);
    }

    let result_boxes: Vec<MonitorBox> = placed_slots
        .into_iter()
        .map(|b| b.expect("every monitor placed"))
        .collect();

    if normalize {
        normalize_origin(&result_boxes)
    } else {
        result_boxes.into_iter().map(|b| (b.x, b.y)).collect()
    }
}

/// Packs `boxes` into a valid Zero-Overlap, Connected (`seam >= 16` px),
/// Origin-Normalized (`(min_x, min_y) == (0, 0)`) layout rooted at `anchor_idx`,
/// preserving relative sides and edge alignments from the input layout.
pub fn solve_layout(boxes: &[MonitorBox], anchor_idx: usize) -> Vec<(i32, i32)> {
    solve_layout_internal(boxes, anchor_idx, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn apply_positions(boxes: &[MonitorBox], pos: &[(i32, i32)]) -> Vec<MonitorBox> {
        boxes
            .iter()
            .zip(pos)
            .map(|(b, &(x, y))| MonitorBox::new(x, y, b.w, b.h))
            .collect()
    }

    #[test]
    fn snap_scale_exact_preserves_odd_eighths_and_thirds() {
        // Odd 1/8 scales rounded by hyprctl %.2f must not mis-snap.
        for (raw, expected) in [
            (1.12, 1.125),
            (1.13, 1.125),
            (1.125, 1.125),
            (1.37, 1.375),
            (1.38, 1.375),
            (1.375, 1.375),
            (1.62, 1.625),
            (1.63, 1.625),
            (1.625, 1.625),
            (1.87, 1.875),
            (1.88, 1.875),
            (1.875, 1.875),
            (2.12, 2.125),
            (2.88, 2.875),
            (1.33, 4.0 / 3.0),
            (1.67, 5.0 / 3.0),
            (1.25, 1.25),
            (1.5, 1.5),
            (1.6, 1.6),
            (0.0, 1.0),
            (-1.0, 1.0),
            (f64::NAN, 1.0),
        ] {
            let got = snap_scale_exact(raw);
            assert!(
                (got - expected).abs() < 1e-12,
                "snap_scale_exact({raw}) = {got}, expected {expected}"
            );
        }
    }

    #[test]
    fn valid_scales_includes_standard_fractional_scales() {
        // 2560x1440 must include 1.5x (1707x960).
        let qhd = valid_scales(2560, 1440);
        assert!(qhd.iter().any(|&s| (s - 1.5).abs() < 1e-6), "2560x1440 missing 1.5x: {qhd:?}");
        assert!(qhd.iter().any(|&s| (s - 1.25).abs() < 1e-6));

        // 1366x768 must include 1.25x and 1.5x.
        let hd = valid_scales(1366, 768);
        assert!(hd.iter().any(|&s| (s - 1.25).abs() < 1e-6), "1366x768 missing 1.25x: {hd:?}");
        assert!(hd.iter().any(|&s| (s - 1.5).abs() < 1e-6), "1366x768 missing 1.5x: {hd:?}");

        // 3840x2160 includes exact 1.875 and 1.6 as well as 1.5 and 2.0.
        let uhd = valid_scales(3840, 2160);
        assert!(uhd.iter().any(|&s| (s - 1.875).abs() < 1e-6));
        assert!(uhd.iter().any(|&s| (s - 1.6).abs() < 1e-6));
        assert!(uhd.iter().any(|&s| (s - 1.5).abs() < 1e-6));
    }

    #[test]
    fn logical_size_swaps_on_odd_transforms_and_rounds() {
        assert_eq!(logical_size(2560, 1440, 1.5, 0), (1707, 960));
        assert_eq!(logical_size(2560, 1440, 1.5, 1), (960, 1707));
        assert_eq!(logical_size(2560, 1440, 1.5, 2), (1707, 960));
        assert_eq!(logical_size(2560, 1440, 1.5, 3), (960, 1707));
        assert_eq!(logical_size(3840, 2160, 1.88, 0), (2048, 1152));
        assert_eq!(logical_size(3840, 2160, 1.33, 1), (1620, 2880));
    }

    #[test]
    fn solve_drag_two_monitors_zero_overlap_and_magnetic_snap() {
        let boxes = vec![
            MonitorBox::new(0, 0, 1920, 1080),
            MonitorBox::new(1920, 0, 2560, 1440),
        ];

        // Dragging right monitor slightly into left monitor snaps flush to x=1920, y=0 (within 28px).
        let pos = solve_drag(&boxes, 1, 1800, 20);
        let placed = apply_positions(&boxes, &pos);
        assert_eq!(pos[1], (1920, 0));
        verify_invariants(&placed).unwrap();

        // Dragging directly over center of monitor 0 pushes out to nearest valid flush edge.
        let pos2 = solve_drag(&boxes, 1, 200, 900);
        let placed2 = apply_positions(&boxes, &pos2);
        verify_topology(&placed2).unwrap();
        let norm2 = apply_positions(&placed2, &normalize_origin(&placed2));
        verify_invariants(&norm2).unwrap();

        // Magnetic center snap when dragging below monitor 0.
        let center_x = (1920 - 2560) / 2; // -320
        let pos3 = solve_drag(&boxes, 1, center_x + 15, 1100);
        assert_eq!(pos3[1], (center_x, 1080));
        verify_topology(&apply_positions(&boxes, &pos3)).unwrap();
    }

    #[test]
    fn solve_drag_bridge_monitor_compacts_remaining_island() {
        // Three monitors in a row: A -- B -- C. Dragging B below must compact A and C together.
        let boxes = vec![
            MonitorBox::new(0, 0, 1920, 1080),
            MonitorBox::new(1920, 0, 1920, 1080),
            MonitorBox::new(3840, 0, 1920, 1080),
        ];
        let pos = solve_drag(&boxes, 1, 1920, 1200);
        let placed = apply_positions(&boxes, &pos);
        // A stays at (0, 0), C compacts to (1920, 0), B sits flush below!
        assert_eq!(pos[0], (0, 0));
        assert_eq!(pos[2], (1920, 0));
        assert_eq!(pos[1].1, 1080);
        verify_invariants(&placed).unwrap();
    }

    #[test]
    fn solve_layout_reflows_after_scale_change_and_rotation() {
        // Mixed scale reflow: eDP-1 scaled from 1.0 (1920x1200) to 1.25 (1536x960) leaves a 384px gap.
        let (lw0, lh0) = logical_size(1920, 1200, 1.25, 0);
        let (lw1, lh1) = logical_size(3840, 2160, 1.6, 0);
        let boxes_with_gap = vec![
            MonitorBox::new(0, 0, lw0, lh0),
            MonitorBox::new(1920, 0, lw1, lh1),
        ];
        let pos = solve_layout(&boxes_with_gap, 0);
        let placed = apply_positions(&boxes_with_gap, &pos);
        assert_eq!(pos, vec![(0, 0), (1536, 0)]);
        verify_invariants(&placed).unwrap();

        // Rotation reflow: middle monitor rotated 90° creates overlap -> reflows cleanly.
        let (rw, rh) = logical_size(2560, 1440, 1.5, 1); // 960x1707
        let boxes_rotated = vec![
            MonitorBox::new(0, 0, 1920, 1080),
            MonitorBox::new(1920, 0, rw, rh),
            MonitorBox::new(1920 + 1707, 0, 1920, 1080),
        ];
        let pos_rot = solve_layout(&boxes_rotated, 1);
        let placed_rot = apply_positions(&boxes_rotated, &pos_rot);
        verify_invariants(&placed_rot).unwrap();
    }

    #[test]
    fn solve_layout_three_and_four_monitors_stacked_and_overlapping() {
        // 3 monitors all stacked at (0, 0) (e.g. cold boot / disabled re-enable bug).
        let stacked = vec![
            MonitorBox::new(0, 0, 2560, 1440),
            MonitorBox::new(0, 0, 1920, 1080),
            MonitorBox::new(0, 0, 1536, 960),
        ];
        let pos = solve_layout(&stacked, 0);
        let placed = apply_positions(&stacked, &pos);
        verify_invariants(&placed).unwrap();

        // 4-monitor grid with mixed scales & 270° portrait monitor.
        let (pw3, ph3) = logical_size(2560, 1440, 1.25, 3);
        let four = vec![
            MonitorBox::new(500, 400, 2400, 1350),
            MonitorBox::new(3200, 350, 1920, 1080),
            MonitorBox::new(900, 1900, 1536, 960),
            MonitorBox::new(-900, 300, pw3, ph3),
        ];
        let pos4 = solve_layout(&four, 0);
        let placed4 = apply_positions(&four, &pos4);
        verify_invariants(&placed4).unwrap();
    }

    #[test]
    fn randomized_stress_test_layout_and_drag_invariants() {
        // Deterministic LCG PRNG so the stress test is 100% reproducible.
        let mut seed: u64 = 0x5EED_CAFE_1234_5678;
        let mut next_u32 = || -> u32 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            (seed >> 32) as u32
        };

        let sizes = [
            (1536, 960),
            (1920, 1080),
            (2560, 1440),
            (2400, 1350),
            (1707, 960),
            (1080, 1920),
            (1200, 1920),
            (1366, 768),
        ];

        for trial in 0..120 {
            let count = 2 + (next_u32() as usize % 4); // 2..=5 monitors
            let mut boxes = Vec::with_capacity(count);
            for _ in 0..count {
                let (w, h) = sizes[next_u32() as usize % sizes.len()];
                let x = (next_u32() as i32 % 4000) - 2000;
                let y = (next_u32() as i32 % 4000) - 2000;
                boxes.push(MonitorBox::new(x, y, w, h));
            }

            let anchor = next_u32() as usize % count;
            let pos = solve_layout(&boxes, anchor);
            let mut cur = apply_positions(&boxes, &pos);
            verify_invariants(&cur).unwrap_or_else(|e| {
                panic!("trial {trial} solve_layout failed: {e}\nboxes={cur:?}")
            });

            // Follow up with 3 random drags on each solved layout.
            for step in 0..3 {
                let idx = next_u32() as usize % count;
                let tx = (next_u32() as i32 % 5000) - 2500;
                let ty = (next_u32() as i32 % 5000) - 2500;
                let dpos = solve_drag(&cur, idx, tx, ty);
                let dragged = apply_positions(&cur, &dpos);
                verify_topology(&dragged).unwrap_or_else(|e| {
                    panic!("trial {trial} drag {step} failed: {e}\nboxes={dragged:?}")
                });
                let norm = normalize_origin(&dragged);
                cur = apply_positions(&dragged, &norm);
                verify_invariants(&cur).unwrap();
            }
        }
    }
}
