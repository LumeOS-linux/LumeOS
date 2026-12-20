// SPDX-License-Identifier: GPL-3.0-or-later
//! Smart multi-monitor ergonomics: DPI-matched fractional scaling, primary
//! display scoring, deterministic numbering, and ergonomic initial placement.
//!
//! Every placement produced here is finalized through
//! [`crate::monitor_solver::solve_layout`] so Zero-Overlap, Connected (`>= 16`
//! px seam), and `(0, 0)` origin normalization always hold.

use crate::hypr;
use crate::monitor_solver::{self, MonitorBox};
use crate::monitors::Monitor;

/// Target effective PPI for built-in laptop panels (`eDP-*`, `LVDS-*`, `DSI-*`),
/// viewed closer than desktop monitors.
pub const TARGET_PPI_INTERNAL: f64 = 125.0;

/// Target effective PPI for external desktop monitors.
pub const TARGET_PPI_EXTERNAL: f64 = 100.0;

/// Canonical scale steps preferred when snapping a DPI recommendation.
const PREFERRED_SCALE_STEPS: [f64; 11] = [
    1.0,
    1.125,
    1.25,
    4.0 / 3.0,
    1.5,
    1.6,
    1.75,
    2.0,
    2.25,
    2.5,
    3.0,
];

/// True when `connector` refers to a laptop's built-in display panel.
pub fn is_internal_connector(connector: &str) -> bool {
    let lower = connector.to_ascii_lowercase();
    lower.starts_with("edp-") || lower.starts_with("lvds-") || lower.starts_with("dsi-")
}

/// True when `connector` is a virtual/synthetic output that should never be
/// treated as a physical display for heuristics or profile keys.
pub fn is_virtual_connector(connector: &str) -> bool {
    connector == "FALLBACK" || connector.starts_with("HEADLESS-")
}

/// Recommends a DPI-matched fractional scale on Hyprland's `1/120` grid:
/// targets `125 PPI` for internal laptop panels (`eDP-*`) and `100 PPI` for
/// external displays, falling back cleanly when EDID physical dimensions are
/// missing or bogus.
pub fn recommended_scale(
    connector: &str,
    phys_w: u32,
    phys_h: u32,
    phys_w_mm: u32,
    phys_h_mm: u32,
) -> f64 {
    if phys_w == 0 || phys_h == 0 {
        return 1.0;
    }

    let internal = is_internal_connector(connector);
    let raw_scale = if (80..=3000).contains(&phys_w_mm) && (50..=2000).contains(&phys_h_mm) {
        let diag_px = f64::from(phys_w).hypot(f64::from(phys_h));
        let diag_in = f64::from(phys_w_mm).hypot(f64::from(phys_h_mm)) / 25.4;
        let ppi = diag_px / diag_in.max(1.0);
        let target_ppi = if internal { TARGET_PPI_INTERNAL } else { TARGET_PPI_EXTERNAL };
        (ppi / target_ppi).clamp(1.0, 3.0)
    } else if phys_w >= 3840 {
        if internal { 2.0 } else { 1.5 }
    } else if phys_w >= 2560 {
        if internal { 1.5 } else { 1.25 }
    } else if phys_w >= 1920 && internal {
        1.25
    } else {
        1.0
    };

    let valid = monitor_solver::valid_scales(phys_w, phys_h);
    let candidates: Vec<f64> = valid
        .iter()
        .copied()
        .filter(|&s| PREFERRED_SCALE_STEPS.iter().any(|&p| (s - p).abs() < 1e-4))
        .collect();
    let pool = if candidates.is_empty() { &valid } else { &candidates };

    let mut best = 1.0;
    let mut best_diff = f64::INFINITY;
    for &s in pool {
        let d = (s - raw_scale).abs();
        if d < best_diff {
            best_diff = d;
            best = s;
        }
    }
    monitor_solver::snap_scale_exact(best)
}

/// Primary-display suitability score:
/// - External displays strongly outrank internal panels when docked (multiple
///   active displays), so plugging in an external desk monitor automatically
///   makes it primary.
/// - Higher physical pixel area breaks ties among externals.
/// - Higher refresh rate breaks ties at equal resolution (e.g. 144 Hz > 60 Hz).
pub fn primary_score(m: &Monitor, docked: bool) -> i64 {
    if m.disabled || m.mirror.is_some() || is_virtual_connector(&m.name) {
        return i64::MIN;
    }
    let ext_bonus: i64 = if docked && !is_internal_connector(&m.name) {
        1_000_000_000
    } else {
        0
    };
    let (w, h) = if m.width > 0 && m.height > 0 {
        (i64::from(m.width), i64::from(m.height))
    } else {
        (1920, 1080)
    };
    let area_term = (w * h) / 100; // ~82,944 for 4K, ~36,864 for 1440p, ~20,736 for 1080p
    let hz_term = if m.refresh.is_finite() && m.refresh > 0.0 {
        (m.refresh.round() as i64) * 50
    } else {
        0
    };
    ext_bonus + area_term + hz_term
}

/// Primary-display suitability score for live [`hypr::Monitor`] entries.
pub fn primary_score_hypr(m: &hypr::Monitor, docked: bool) -> i64 {
    if is_virtual_connector(&m.name) {
        return i64::MIN;
    }
    let ext_bonus: i64 = if docked && !is_internal_connector(&m.name) {
        1_000_000_000
    } else {
        0
    };
    let w = i64::from(m.width.max(1));
    let h = i64::from(m.height.max(1));
    let area_term = (w * h) / 100;
    let hz_term = if m.refresh.is_finite() && m.refresh > 0.0 {
        (m.refresh.round() as i64) * 50
    } else {
        0
    };
    ext_bonus + area_term + hz_term
}

/// Index of the best primary display among active standalone `monitors`.
pub fn pick_primary_index(monitors: &[Monitor]) -> Option<usize> {
    let active_count = monitors
        .iter()
        .filter(|m| !m.disabled && m.mirror.is_none() && !is_virtual_connector(&m.name))
        .count();
    let docked = active_count > 1;
    monitors
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.disabled && m.mirror.is_none() && !is_virtual_connector(&m.name))
        .max_by(|(ia, a), (ib, b)| {
            primary_score(a, docked)
                .cmp(&primary_score(b, docked))
                .then_with(|| ib.cmp(ia))
        })
        .map(|(i, _)| i)
}

/// Connector name of the best primary display among active standalone `monitors`.
pub fn pick_primary_name(monitors: &[Monitor]) -> Option<&str> {
    pick_primary_index(monitors).map(|i| monitors[i].name.as_str())
}

/// Connector name of the best primary display among live [`hypr::Monitor`]s.
pub fn pick_primary_hypr_name(monitors: &[hypr::Monitor]) -> Option<&str> {
    let active_count = monitors.iter().filter(|m| !is_virtual_connector(&m.name)).count();
    let docked = active_count > 1;
    monitors
        .iter()
        .enumerate()
        .filter(|(_, m)| !is_virtual_connector(&m.name))
        .max_by(|(ia, a), (ib, b)| {
            primary_score_hypr(a, docked)
                .cmp(&primary_score_hypr(b, docked))
                .then_with(|| ib.cmp(ia))
        })
        .map(|(_, m)| m.name.as_str())
}

/// Deterministic 1-based display numbers matching across Settings and Identify
/// overlays: ordered left-to-right, top-to-bottom, then by connector name.
pub fn display_number_map(monitors: &[Monitor]) -> Vec<(String, usize)> {
    let mut active: Vec<&Monitor> = monitors
        .iter()
        .filter(|m| !m.disabled && m.mirror.is_none() && !is_virtual_connector(&m.name))
        .collect();
    active.sort_by(|a, b| (a.x, a.y, &a.name).cmp(&(b.x, b.y, &b.name)));
    active
        .into_iter()
        .enumerate()
        .map(|(i, m)| (m.name.clone(), i + 1))
        .collect()
}

fn monitor_logical_dims(m: &Monitor) -> (i32, i32) {
    let (w, h) = if m.width > 0 && m.height > 0 {
        (m.width, m.height)
    } else if let Some(pm) = crate::monitors::parse_mode(&m.mode) {
        (pm.width, pm.height)
    } else {
        (1920, 1080)
    };
    let (lw, lh) = monitor_solver::logical_size(w, h, m.scale, m.transform);
    (lw.max(1), lh.max(1))
}

/// Ergonomic automatic placement for active standalone displays:
/// - **Laptop + large external**: laptop centered directly beneath the external
///   monitor (`x = (ext_w - int_w) / 2, y = ext_h`), matching a standard desk
///   riser/monitor setup.
/// - **Laptop + similar-size external** (or **2 externals**): side-by-side with
///   aligned vertical midlines (`y = (primary_h - other_h) / 2`).
/// - **3+ externals**: primary centered at `(0, 0)`, second highest-scored
///   external to its right, third to its left, alternating outward, all
///   midline-aligned (with an internal panel placed centered beneath primary).
///
/// Final coordinates are ALWAYS passed through [`monitor_solver::solve_layout`]
/// to guarantee Zero-Overlap, Connected (`seam >= 16` px), and `(0, 0)` origin.
pub fn auto_arrange(monitors: &[Monitor]) -> Vec<Monitor> {
    let mut out = monitors.to_vec();
    let active_indices: Vec<usize> = out
        .iter()
        .enumerate()
        .filter(|(_, m)| !m.disabled && m.mirror.is_none() && !is_virtual_connector(&m.name))
        .map(|(i, _)| i)
        .collect();

    if active_indices.is_empty() {
        return out;
    }
    if active_indices.len() == 1 {
        let i = active_indices[0];
        out[i].x = 0;
        out[i].y = 0;
        return out;
    }

    let primary_global = pick_primary_index(&out).unwrap_or(active_indices[0]);
    let primary_local = active_indices
        .iter()
        .position(|&i| i == primary_global)
        .unwrap_or(0);

    let dims: Vec<(i32, i32)> = active_indices.iter().map(|&i| monitor_logical_dims(&out[i])).collect();
    let (pw, ph) = dims[primary_local];

    let mut boxes: Vec<MonitorBox> = dims
        .iter()
        .map(|&(w, h)| MonitorBox::new(0, 0, w, h))
        .collect();

    let internal_locals: Vec<usize> = active_indices
        .iter()
        .enumerate()
        .filter(|&(_, &gi)| is_internal_connector(&out[gi].name))
        .map(|(li, _)| li)
        .collect();

    if active_indices.len() == 2 {
        let other_local = 1 - primary_local;
        let (ow, oh) = dims[other_local];
        let other_is_internal = is_internal_connector(&out[active_indices[other_local]].name);
        let primary_m = &out[active_indices[primary_local]];
        let primary_is_large = primary_m.width >= 2560
            || primary_m.physical_width >= 500
            || f64::from(pw) >= f64::from(ow) * 1.35;

        if other_is_internal && primary_is_large {
            // Laptop centered below large external monitor.
            boxes[other_local].x = (pw - ow) / 2;
            boxes[other_local].y = ph;
        } else {
            // Side-by-side aligned by vertical midline (internal on left when present).
            if other_is_internal {
                boxes[other_local].x = -ow;
            } else {
                boxes[other_local].x = pw;
            }
            boxes[other_local].y = (ph - oh) / 2;
        }
    } else {
        // 3+ displays: primary centered at (0, 0).
        // Sort remaining externals by primary score descending, alternating Right / Left.
        let docked = true;
        let mut ext_others: Vec<usize> = (0..active_indices.len())
            .filter(|&li| li != primary_local && !internal_locals.contains(&li))
            .collect();
        ext_others.sort_by(|&a, &b| {
            primary_score(&out[active_indices[b]], docked)
                .cmp(&primary_score(&out[active_indices[a]], docked))
                .then_with(|| out[active_indices[a]].name.cmp(&out[active_indices[b]].name))
        });

        let mut right_edge = pw;
        let mut left_edge = 0;
        for (rank, &li) in ext_others.iter().enumerate() {
            let (w, h) = dims[li];
            let mid_y = (ph - h) / 2;
            if rank % 2 == 0 {
                boxes[li].x = right_edge;
                boxes[li].y = mid_y;
                right_edge += w;
            } else {
                left_edge -= w;
                boxes[li].x = left_edge;
                boxes[li].y = mid_y;
            }
        }

        // Any built-in panel (when not itself primary) sits centered beneath primary.
        let mut below_y = ph;
        for &li in &internal_locals {
            if li == primary_local {
                continue;
            }
            let (w, h) = dims[li];
            boxes[li].x = (pw - w) / 2;
            boxes[li].y = below_y;
            below_y += h;
        }
    }

    let solved = monitor_solver::solve_layout(&boxes, primary_local);
    for (&gi, (x, y)) in active_indices.iter().zip(solved) {
        out[gi].x = x;
        out[gi].y = y;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_mon(name: &str, w: u32, h: u32, mm_w: u32, mm_h: u32, hz: f64, scale: f64) -> Monitor {
        Monitor {
            name: name.into(),
            description: name.into(),
            label: name.into(),
            make: String::new(),
            model: String::new(),
            serial: String::new(),
            physical_width: mm_w,
            physical_height: mm_h,
            x: 0,
            y: 0,
            scale,
            transform: 0,
            width: w,
            height: h,
            refresh: hz,
            mode: format!("{w}x{h}@{hz:.2}Hz"),
            modes: vec![format!("{w}x{h}@{hz:.2}Hz")],
            disabled: false,
            mirror: None,
        }
    }

    #[test]
    fn recommended_scale_matches_dpi_targets() {
        // 14" 1920x1200 laptop (~161 PPI, target 125 PPI -> ~1.29 -> snaps to 1.25x or 1.33x).
        let laptop = recommended_scale("eDP-1", 1920, 1200, 302, 189);
        assert!((laptop - 1.25).abs() < 0.1, "got {laptop}");

        // 27" 3840x2160 external (~163 PPI, target 100 PPI -> ~1.63 -> snaps to 1.6x or 1.5x/1.75x).
        let uhd27 = recommended_scale("DP-1", 3840, 2160, 597, 336);
        assert!((1.5..=1.75).contains(&uhd27), "got {uhd27}");

        // 27" 2560x1440 external (~109 PPI, target 100 PPI -> ~1.09 -> 1.0x or 1.125x).
        let qhd27 = recommended_scale("HDMI-A-1", 2560, 1440, 597, 336);
        assert!((1.0..=1.125).contains(&qhd27), "got {qhd27}");

        // 24" 1920x1080 external (~92 PPI, target 100 PPI -> clamped to 1.0x).
        assert_eq!(recommended_scale("HDMI-A-1", 1920, 1080, 527, 296), 1.0);
    }

    #[test]
    fn primary_scoring_prefers_external_when_docked_and_uses_area_and_hz() {
        let edp = mk_mon("eDP-1", 2880, 1800, 302, 189, 120.0, 2.0);
        let hdmi = mk_mon("HDMI-A-1", 2560, 1440, 597, 336, 60.0, 1.0);
        let dp = mk_mon("DP-1", 2560, 1440, 597, 336, 144.0, 1.0);

        // External beats internal when docked, and 144 Hz beats 60 Hz at equal resolution.
        assert_eq!(pick_primary_name(&[edp.clone(), hdmi.clone()]), Some("HDMI-A-1"));
        assert_eq!(pick_primary_name(&[edp, hdmi, dp]), Some("DP-1"));
    }

    #[test]
    fn auto_arrange_laptop_below_large_external_and_three_externals_primary_centered() {
        // Laptop + 28" 4K external: laptop centered beneath external.
        let mons = vec![
            mk_mon("eDP-1", 1920, 1200, 300, 190, 60.0, 1.25), // 1536x960
            mk_mon("HDMI-A-1", 3840, 2160, 630, 360, 60.0, 1.6), // 2400x1350
        ];
        let arranged = auto_arrange(&mons);
        let boxes: Vec<MonitorBox> = arranged
            .iter()
            .map(|m| {
                let (w, h) = m.logical_size();
                MonitorBox::new(m.x, m.y, w, h)
            })
            .collect();
        monitor_solver::verify_invariants(&boxes).unwrap();
        // HDMI-A-1 at top (0, 0), eDP-1 centered below at (432, 1350).
        assert_eq!((arranged[1].x, arranged[1].y), (0, 0));
        assert_eq!((arranged[0].x, arranged[0].y), ((2400 - 1536) / 2, 1350));

        // 3 externals: primary (4K) centered between the other two.
        let triple = vec![
            mk_mon("DP-1", 1920, 1080, 527, 296, 60.0, 1.0),
            mk_mon("DP-2", 3840, 2160, 630, 360, 144.0, 1.5), // primary (2560x1440 logical)
            mk_mon("HDMI-A-1", 2560, 1440, 597, 336, 75.0, 1.0),
        ];
        let arranged3 = auto_arrange(&triple);
        let boxes3: Vec<MonitorBox> = arranged3
            .iter()
            .map(|m| {
                let (w, h) = m.logical_size();
                MonitorBox::new(m.x, m.y, w, h)
            })
            .collect();
        monitor_solver::verify_invariants(&boxes3).unwrap();
        // Primary (index 1) should lie strictly between left and right monitors in X.
        let xs: Vec<i32> = arranged3.iter().map(|m| m.x).collect();
        assert!(xs[1] > xs.iter().copied().min().unwrap() && xs[1] < xs.iter().copied().max().unwrap());
    }
}
