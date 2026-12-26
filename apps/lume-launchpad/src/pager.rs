// SPDX-License-Identifier: GPL-3.0-or-later
//! Horizontal paging physics, touchpad/wheel gesture handling, keyboard grid
//! navigation, viewport culling, drag-and-drop dual-zone reorder/folder-merge
//! state machine, elongating page indicator dots, and hover chevrons.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::core::svg::Renderer as _;
use cosmic::iced::core::widget::{Tree, tree};
use cosmic::iced::core::{Clipboard, Layout, Renderer as _, Shell, Widget, layout, renderer};
use cosmic::iced::gradient::Linear;
use cosmic::iced::{
    Background, Border, Color, Event, Gradient, Length, Point, Radians, Rectangle, Shadow, Size, Vector, mouse, touch,
    window,
};
use cosmic::widget::svg;
use lume_shell_core::launchpad::GridMetrics;

use crate::Look;
use crate::motion::{FrameClock, Level, critically_damped};
use crate::tile::{faded, mix};

/// Touchpad pixel-scroll idle timeout (ms) before snapping to nearest page.
pub const SWIPE_IDLE_MS: u64 = 85;
/// Mouse wheel / tilt-wheel detent debounce (ms).
pub const WHEEL_DEBOUNCE_MS: u64 = 150;
/// How much of a notch turns the page, for wheels that report parts of one.
const WHEEL_TURN: f32 = 0.5;
/// A wheel that rests this long (ms) starts a new notch.
const WHEEL_REST_MS: u64 = 250;
/// Pointer drag activation distance (logical px).
pub const DRAG_THRESHOLD_PX: f32 = 8.0;
/// Inner center dwell duration (ms) to trigger folder creation/merge halo.
pub const MERGE_DWELL_MS: u64 = 220;
/// Position snap threshold (logical px) for spring settle.
const SETTLE_POS_EPS: f32 = 0.5;
/// Velocity snap threshold (logical px/s) for spring settle.
const SETTLE_VEL_EPS: f32 = 8.0;

static ICON_CHEVRON_LEFT: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    let doc = r#"<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="15 18 9 12 15 6"/></svg>"#;
    svg::Handle::from_memory(doc.as_bytes().to_vec())
});

static ICON_CHEVRON_RIGHT: std::sync::LazyLock<svg::Handle> = std::sync::LazyLock::new(|| {
    let doc = r#"<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><polyline points="9 18 15 12 9 6"/></svg>"#;
    svg::Handle::from_memory(doc.as_bytes().to_vec())
});

/// Horizontal page scrolling & spring-snap controller.
#[derive(Debug, Clone)]
pub struct PagerState {
    /// Active snapped page index (`0..page_count`).
    pub page: usize,
    /// Continuous horizontal scroll offset in logical px (`page * page_stride`).
    pub offset: f32,
    /// Horizontal velocity (logical px / s) carried into the damped spring.
    pub velocity: f32,
    /// True while a 1:1 touchpad pixel-swipe gesture is actively moving.
    pub swiping: bool,
    /// Last touchpad scroll event timestamp (drives the 85 ms settle timer).
    pub last_swipe_at: Option<Instant>,
    /// Exponential moving average of swipe velocity (px/s).
    swipe_vx: f32,
    /// Peak absolute per-event delta in current gesture (for kinetic tail detection).
    swipe_peak_dx: f32,
    /// Last discrete wheel page flip timestamp (150 ms detent debounce).
    last_wheel_at: Option<Instant>,
    /// Last time the wheel moved at all.
    wheel_seen_at: Option<Instant>,
    /// What the wheel has turned towards the next page, in notches. Below 0:
    /// what is left of the notch that turned the last one.
    wheel: f32,
    /// Which way `wheel` counts.
    wheel_dir: isize,
    /// What the spring is stepped by.
    clock: FrameClock,
}

impl Default for PagerState {
    fn default() -> Self {
        Self {
            page: 0,
            offset: 0.0,
            velocity: 0.0,
            swiping: false,
            last_swipe_at: None,
            swipe_vx: 0.0,
            swipe_peak_dx: 0.0,
            last_wheel_at: None,
            wheel_seen_at: None,
            wheel: 0.0,
            wheel_dir: 0,
            clock: FrameClock::default(),
        }
    }
}

/// Edge-hover dwell duration (ms) to flip pages while dragging.
pub const EDGE_FLIP_DWELL_MS: u64 = 480;

impl PagerState {
    /// Clamps `page` and `offset` when `page_count` or `stride` changes.
    pub fn clamp_to(&mut self, page_count: usize, stride: f32) {
        let max_page = page_count.saturating_sub(1);
        if self.page > max_page {
            self.page = max_page;
        }
        let max_offset = max_page as f32 * stride;
        if !self.swiping && !self.is_animating(stride) {
            self.offset = self.page as f32 * stride;
            self.velocity = 0.0;
        } else {
            self.offset = self.offset.clamp(-stride * 0.45, max_offset + stride * 0.45);
        }
    }

    /// The pages are `to` px wide now, not `from`: what is on screen stays in
    /// the same place between the same two pages.
    pub fn restride(&mut self, from: f32, to: f32) {
        if from <= 1.0 || to <= 1.0 || from == to {
            return;
        }
        self.offset *= to / from;
        self.velocity *= to / from;
        self.swipe_vx *= to / from;
    }

    /// A page per notch, whole or in parts, and not more than one every
    /// [`WHEEL_DEBOUNCE_MS`]: the way to go, if it is time.
    fn turn_wheel(&mut self, x: f32, y: f32, now: Instant) -> Option<isize> {
        let lines = if x.abs() > 0.001 { x } else { y };
        if lines.abs() <= 0.001 {
            return None;
        }
        let dir = if lines < 0.0 { 1 } else { -1 };
        let within = |since: Option<Instant>, ms| {
            since.is_some_and(|t| now.saturating_duration_since(t) < Duration::from_millis(ms))
        };
        if dir != self.wheel_dir || !within(self.wheel_seen_at, WHEEL_REST_MS) {
            self.wheel = 0.0;
            self.wheel_dir = dir;
        }
        self.wheel_seen_at = Some(now);
        self.wheel += lines.abs();
        if within(self.last_wheel_at, WHEEL_DEBOUNCE_MS) {
            self.wheel = self.wheel.min(0.0);
            return None;
        }
        if self.wheel < WHEEL_TURN {
            return None;
        }
        self.wheel = (self.wheel - 1.0).min(0.0);
        self.last_wheel_at = Some(now);
        Some(dir)
    }

    /// Smoothly animates to `target_page`. From rest the clock starts with the
    /// first frame that moves, so building the new page is not skipped over;
    /// already moving, it goes on at the speed it has.
    pub fn go_to(&mut self, target_page: usize, page_count: usize, stride: f32, animate: bool) {
        let max_page = page_count.saturating_sub(1);
        let next = target_page.min(max_page);
        self.page = next;
        self.swiping = false;
        self.last_swipe_at = None;
        if !animate {
            self.offset = next as f32 * stride;
            self.velocity = 0.0;
            self.clock.stop();
        }
    }

    /// Moves relative to the current page (`-1` or `+1`).
    pub fn step(&mut self, delta: isize, page_count: usize, stride: f32, animate: bool) -> bool {
        if page_count <= 1 {
            return false;
        }
        let max_page = (page_count - 1) as isize;
        let next = (self.page as isize + delta).clamp(0, max_page) as usize;
        if next == self.page && !self.swiping {
            return false;
        }
        self.go_to(next, page_count, stride, animate);
        true
    }

    /// Processes mouse wheel or touchpad scroll events.
    ///
    /// - `ScrollDelta::Pixels`: 1:1 direct horizontal tracking with rubber-band
    ///   overscroll and 85 ms idle velocity snap.
    ///   Its end comes as a movement of nothing.
    /// - `ScrollDelta::Lines`: vertical-to-horizontal or tilt horizontal paging,
    ///   a page per notch.
    pub fn on_scroll(
        &mut self,
        delta: mouse::ScrollDelta,
        page_count: usize,
        stride: f32,
        animate: bool,
        now: Instant,
    ) {
        if page_count <= 1 || stride <= 1.0 {
            return;
        }
        match delta {
            mouse::ScrollDelta::Lines { x, y } => {
                if let Some(dir) = self.turn_wheel(x, y, now) {
                    self.step(dir, page_count, stride, animate);
                }
            }
            // The fingers left the touchpad: the page goes on from here, with
            // no wait to see whether they rest.
            mouse::ScrollDelta::Pixels { x, y } if x == 0.0 && y == 0.0 => {
                self.finish_swipe(page_count, stride, now);
            }
            mouse::ScrollDelta::Pixels { x, y } => {
                // Choose dominant axis: horizontal swipe directly, or vertical
                // fallback if user scrolls strictly vertically on a trackpad/mouse.
                let primary = if x.abs() >= y.abs() * 0.55 {
                    -x
                } else if !self.swiping && y.abs() > 0.0 {
                    -y
                } else {
                    -x
                };
                if primary.abs() < 0.01 {
                    return;
                }

                let dt = self
                    .last_swipe_at
                    .map(|t| now.saturating_duration_since(t).as_secs_f32().clamp(0.004, 0.05))
                    .unwrap_or(1.0 / 120.0);

                // Rubber-band damping beyond the first/last page bounds.
                let max_offset = (page_count - 1) as f32 * stride;
                let damped = if (self.offset < 0.0 && primary < 0.0)
                    || (self.offset > max_offset && primary > 0.0)
                {
                    let over = if self.offset < 0.0 {
                        -self.offset
                    } else {
                        self.offset - max_offset
                    };
                    let resistance = 1.0 / (1.0 + (over / (stride * 0.28)).powf(1.25));
                    primary * resistance.clamp(0.08, 0.55)
                } else {
                    primary
                };

                if !self.swiping {
                    self.swiping = true;
                    self.velocity = 0.0;
                    self.swipe_vx = 0.0;
                    self.swipe_peak_dx = 0.0;
                }

                self.offset = (self.offset + damped).clamp(-stride * 0.36, max_offset + stride * 0.36);
                let inst_vx = damped / dt;
                self.swipe_vx = self.swipe_vx * 0.55 + inst_vx * 0.45;
                self.swipe_peak_dx = self.swipe_peak_dx.max(damped.abs());
                self.last_swipe_at = Some(now);
                self.clock = FrameClock::from(now);

                // Kinetic tail detection: if user flicked hard and deltas drop
                // below 12% of peak while well past midpoint, allow quick settle.
                if self.swipe_peak_dx > 14.0 && damped.abs() < self.swipe_peak_dx * 0.10 {
                    let frac = (self.offset / stride) - self.page as f32;
                    if frac.abs() > 0.42 {
                        self.finish_swipe(page_count, stride, now);
                    }
                }
            }
        }
    }

    /// Ends an active touchpad swipe and snaps to the projected target page
    /// with residual velocity carried into the spring.
    pub fn finish_swipe(&mut self, page_count: usize, stride: f32, now: Instant) {
        if !self.swiping || stride <= 1.0 {
            return;
        }
        self.swiping = false;
        self.last_swipe_at = None;
        let max_page = page_count.saturating_sub(1);

        // Project 130 ms ahead using current velocity (macOS momentum feel).
        let projected = self.offset + self.swipe_vx * 0.13;
        let delta_px = projected - self.page as f32 * stride;
        let target = if delta_px > stride * 0.28 || self.swipe_vx > 340.0 {
            (self.page + 1).min(max_page)
        } else if delta_px < -stride * 0.28 || self.swipe_vx < -340.0 {
            self.page.saturating_sub(1)
        } else {
            (self.offset / stride).round().clamp(0.0, max_page as f32) as usize
        };

        self.page = target;
        self.velocity = landing_velocity(self.offset - target as f32 * stride, self.swipe_vx);
        self.swipe_vx = 0.0;
        self.swipe_peak_dx = 0.0;
        self.clock = FrameClock::from(now);
    }

    /// Advances the spring physics & checks the 85 ms touchpad swipe settle timer.
    pub fn tick(&mut self, page_count: usize, stride: f32, animate: bool, now: Instant) {
        if self.swiping {
            match self.last_swipe_at {
                Some(last) if now.saturating_duration_since(last) >= Duration::from_millis(SWIPE_IDLE_MS) => {
                    self.finish_swipe(page_count, stride, now);
                }
                Some(_) => return,
                None => {
                    self.finish_swipe(page_count, stride, now);
                }
            }
        }

        let target = self.page as f32 * stride;
        if !animate || stride <= 1.0 || !self.offset.is_finite() || !self.velocity.is_finite() {
            self.offset = target;
            self.velocity = 0.0;
            self.clock.stop();
            return;
        }

        let dt = self.clock.step(now);
        let (x, v) = critically_damped(self.offset - target, self.velocity, crate::feel::now().page_omega, dt);
        self.offset = target + x;
        self.velocity = v;

        if (self.offset - target).abs() < SETTLE_POS_EPS && self.velocity.abs() < SETTLE_VEL_EPS {
            self.offset = target;
            self.velocity = 0.0;
            self.clock.stop();
        }
    }

    /// True while animation frames are needed (active swipe or settling spring).
    pub fn is_animating(&self, stride: f32) -> bool {
        if stride <= 1.0 {
            return false;
        }
        if self.swiping {
            return true;
        }
        let target = self.page as f32 * stride;
        !self.offset.is_finite()
            || !self.velocity.is_finite()
            || (self.offset - target).abs() >= SETTLE_POS_EPS
            || self.velocity.abs() >= SETTLE_VEL_EPS
    }

    /// The pages in sight (two at most), and in any case one.
    pub fn visible_pages(&self, page_count: usize, stride: f32) -> Vec<usize> {
        if page_count == 0 || stride <= 1.0 {
            return Vec::new();
        }
        let mut out: Vec<usize> =
            (0..page_count).filter(|p| self.page_x(*p, stride).abs() < stride).collect();
        if out.is_empty() {
            out.push(self.page.min(page_count - 1));
        }
        out
    }

    /// Where the left edge of page `index` is, in whole physical pixels.
    pub fn page_x(&self, index: usize, stride: f32) -> f32 {
        use lume_ui::scroll::snap_offset;
        snap_offset(index as f32 * stride - snap_offset(self.offset))
    }

    /// The pages the view should hold: those in sight and, of a slide that has
    /// further to go, the one that comes next.
    pub fn near_pages(&self, page_count: usize, stride: f32) -> Vec<usize> {
        if page_count == 0 || stride <= 1.0 {
            return Vec::new();
        }
        let here = lume_ui::scroll::snap_offset(self.offset);
        let target = (self.page as f32 * stride).clamp(here - stride, here + stride);
        let sight = here.min(target) - stride..here.max(target) + stride;
        let mut near: Vec<usize> = (0..page_count)
            .filter(|p| {
                let x = *p as f32 * stride;
                x > sight.start && x < sight.end
            })
            .collect();
        if near.is_empty() {
            near.push(self.page.min(page_count - 1));
        }
        near
    }

    /// The page it is on and the ones a turn away from it.
    pub fn beside(&self, page_count: usize) -> Vec<usize> {
        (self.page.saturating_sub(1)..page_count.min(self.page + 2)).collect()
    }

    /// The tiles are running past: under the finger, or not yet next to where
    /// they will stop.
    pub fn is_passing(&self, stride: f32) -> bool {
        self.swiping || (self.offset - self.page as f32 * stride).abs() > stride * 0.02
    }

    /// When the slide has to be looked at again, if it is not over.
    pub fn next_tick(&self, stride: f32) -> Option<window::RedrawRequest> {
        match self.last_swipe_at {
            // Under the finger it only moves with the finger, until that rests.
            Some(last) if self.swiping => {
                Some(window::RedrawRequest::At(last + Duration::from_millis(SWIPE_IDLE_MS)))
            }
            _ => self.is_animating(stride).then_some(window::RedrawRequest::NextFrame),
        }
    }

    /// Fractional progress across pages (`0.0 ..= (page_count - 1) as f32`) for
    /// smoothly elongating the active page indicator dot.
    pub fn fractional_page(&self, page_count: usize, stride: f32) -> f32 {
        if page_count <= 1 || stride <= 1.0 {
            return 0.0;
        }
        (self.offset / stride).clamp(0.0, (page_count - 1) as f32)
    }
}

/// The pager as the app and the widgets that show it share it: a slide goes on
/// in the widgets' own frames, with no message and no new view per frame.
#[derive(Debug, Clone, Default)]
pub struct Pager(Rc<RefCell<PagerState>>);

impl Pager {
    /// The page it is on, or on its way to.
    pub fn page(&self) -> usize {
        self.0.borrow().page
    }

    pub fn clamp_to(&self, page_count: usize, stride: f32) {
        self.0.borrow_mut().clamp_to(page_count, stride);
    }

    pub fn restride(&self, from: f32, to: f32) {
        self.0.borrow_mut().restride(from, to);
    }

    pub fn go_to(&self, page: usize, page_count: usize, stride: f32, animate: bool) {
        self.0.borrow_mut().go_to(page, page_count, stride, animate);
    }

    pub fn step(&self, delta: isize, page_count: usize, stride: f32, animate: bool) -> bool {
        self.0.borrow_mut().step(delta, page_count, stride, animate)
    }

    pub fn on_scroll(&self, delta: mouse::ScrollDelta, page_count: usize, stride: f32, animate: bool, now: Instant) {
        self.0.borrow_mut().on_scroll(delta, page_count, stride, animate, now);
    }

    pub fn tick(&self, page_count: usize, stride: f32, animate: bool, now: Instant) {
        self.0.borrow_mut().tick(page_count, stride, animate, now);
    }

    pub fn is_passing(&self, stride: f32) -> bool {
        self.0.borrow().is_passing(stride)
    }

    pub fn next_tick(&self, stride: f32) -> Option<window::RedrawRequest> {
        self.0.borrow().next_tick(stride)
    }

    pub fn page_x(&self, index: usize, stride: f32) -> f32 {
        self.0.borrow().page_x(index, stride)
    }

    pub fn near_pages(&self, page_count: usize, stride: f32) -> Vec<usize> {
        self.0.borrow().near_pages(page_count, stride)
    }

    pub fn beside(&self, page_count: usize) -> Vec<usize> {
        self.0.borrow().beside(page_count)
    }

    pub fn visible_pages(&self, page_count: usize, stride: f32) -> Vec<usize> {
        self.0.borrow().visible_pages(page_count, stride)
    }

    pub fn fractional_page(&self, page_count: usize, stride: f32) -> f32 {
        self.0.borrow().fractional_page(page_count, stride)
    }
}

/// The speed a swipe hands to the spring, `x` px away from the page it lands
/// on: as fast as it can go without running past the page, and none of it
/// when it was pulling further away (past the last page).
fn landing_velocity(x: f32, v: f32) -> f32 {
    if v * x >= 0.0 {
        return 0.0;
    }
    let most = crate::feel::now().page_omega * x.abs();
    v.clamp(-most, most)
}

// ---------------------------------------------------------------------------
// Drag-and-Drop Dual-Zone State Machine
// ---------------------------------------------------------------------------

/// What is being dragged on the Launchpad grid.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DragPayload {
    /// A top-level item from `(page, index)` on the grid.
    GridItem {
        page: usize,
        index: usize,
        is_folder: bool,
        label: String,
        app_id: Option<String>,
    },
    /// An app dragged out of an open folder modal.
    FolderApp {
        folder_id: String,
        app_id: String,
        label: String,
    },
}

/// Active drop preview intent computed from dual-zone hit testing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DropIntent {
    /// Outer 28% zone (or empty slot): reorder tile to `(page, index)`.
    Reorder { page: usize, index: usize },
    /// Inner 44% center zone held for `>= 220 ms`: create/merge into folder.
    MergeFolder { page: usize, index: usize },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeDir {
    Prev,
    Next,
}

/// Live pointer drag state across pages and folders.
#[derive(Debug, Clone)]
pub struct DragState {
    pub payload: DragPayload,
    pub origin: Point,
    pub cursor: Point,
    /// Becomes `true` once pointer moves more than [`DRAG_THRESHOLD_PX`].
    pub active: bool,
    /// Current dual-zone target while dragging on the grid.
    pub intent: Option<DropIntent>,
    /// Candidate inner-zone cell waiting to reach 220 ms dwell.
    merge_candidate: Option<(usize, usize, Instant)>,
    /// Edge-hover timer waiting to reach 480 ms dwell to flip pages.
    edge_dwell: Option<(EdgeDir, Instant)>,
    /// Dwell timer when dragging a folder app outside the modal bounds (240 ms).
    pub eject_dwell: Option<Instant>,
}

impl DragState {
    pub fn begin(payload: DragPayload, origin: Point) -> Self {
        Self {
            payload,
            origin,
            cursor: origin,
            active: false,
            intent: None,
            merge_candidate: None,
            edge_dwell: None,
            eject_dwell: None,
        }
    }

    /// Updates cursor coordinates and activates drag once threshold is crossed.
    pub fn move_to(&mut self, pos: Point) -> bool {
        self.cursor = pos;
        if !self.active {
            let dx = pos.x - self.origin.x;
            let dy = pos.y - self.origin.y;
            if (dx * dx + dy * dy).sqrt() >= DRAG_THRESHOLD_PX {
                self.active = true;
            }
        }
        self.active
    }

    /// Evaluates dual-zone hit testing (inner 44% center dwell vs outer 28%
    /// reorder) and 480 ms edge-hover page flip.
    ///
    /// Returns `Some(EdgeDir)` when an edge dwell completes and the pager
    /// should flip one page.
    pub fn evaluate_grid(
        &mut self,
        metrics: &GridMetrics,
        screen_w: f32,
        current_page: usize,
        page_item_count: usize,
        page_count: usize,
        can_merge_into: impl Fn(usize, usize) -> bool,
        now: Instant,
    ) -> Option<EdgeDir> {
        if !self.active {
            return None;
        }

        // 1. Edge-hover 480 ms page flip detection.
        let edge_zone = (metrics.side_pad * 0.90).clamp(44.0, 120.0);
        let dir = if self.cursor.x <= edge_zone && current_page > 0 {
            Some(EdgeDir::Prev)
        } else if self.cursor.x >= screen_w - edge_zone && current_page < page_count {
            Some(EdgeDir::Next)
        } else {
            None
        };

        let mut flip = None;
        match dir {
            Some(d) => match self.edge_dwell {
                Some((prev_d, since)) if prev_d == d => {
                    if now.saturating_duration_since(since) >= Duration::from_millis(EDGE_FLIP_DWELL_MS) {
                        flip = Some(d);
                        // Reset dwell timer so continuous holding flips once per 480 ms.
                        self.edge_dwell = Some((d, now));
                    }
                }
                _ => {
                    self.edge_dwell = Some((d, now));
                }
            },
            None => self.edge_dwell = None,
        }

        // 2. Dual-zone cell hit testing inside the grid content rect.
        let gx = self.cursor.x - metrics.side_pad;
        let gy = self.cursor.y - metrics.top_pad;
        let Some((cell_idx, rx, ry)) = metrics.hit_cell(gx, gy) else {
            self.merge_candidate = None;
            return flip;
        };

        let is_source_self = matches!(
            &self.payload,
            DragPayload::GridItem { page, index, .. } if *page == current_page && *index == cell_idx
        );
        let dragging_folder = matches!(
            &self.payload,
            DragPayload::GridItem { is_folder: true, .. }
        );

        // Inner 44% center zone: [0.28 ..= 0.72] on both axes.
        let in_center = (0.28..=0.72).contains(&rx) && (0.28..=0.72).contains(&ry);

        if in_center
            && !dragging_folder
            && !is_source_self
            && cell_idx < page_item_count
            && can_merge_into(current_page, cell_idx)
        {
            match self.merge_candidate {
                Some((p, i, since)) if p == current_page && i == cell_idx => {
                    if now.saturating_duration_since(since) >= Duration::from_millis(MERGE_DWELL_MS) {
                        self.intent = Some(DropIntent::MergeFolder {
                            page: current_page,
                            index: cell_idx,
                        });
                    }
                }
                _ => {
                    self.merge_candidate = Some((current_page, cell_idx, now));
                }
            }
        } else {
            self.merge_candidate = None;
            let insert_idx = if cell_idx >= page_item_count {
                page_item_count
            } else if rx > 0.72 {
                (cell_idx + 1).min(page_item_count)
            } else {
                cell_idx
            };
            self.intent = Some(DropIntent::Reorder {
                page: current_page,
                index: insert_idx,
            });
        }

        flip
    }

    /// True when any dwell timer (merge or edge-flip or folder-eject) is still
    /// counting down and needs frames to fire promptly.
    pub fn has_pending_timer(&self) -> bool {
        if !self.active {
            return false;
        }
        let merge_waiting = self.merge_candidate.is_some_and(|(p, i, _)| {
            !matches!(self.intent, Some(DropIntent::MergeFolder { page, index }) if page == p && index == i)
        });
        merge_waiting || self.edge_dwell.is_some() || self.eject_dwell.is_some()
    }
}

// ---------------------------------------------------------------------------
// Keyboard Navigation Helper
// ---------------------------------------------------------------------------

/// Computes the next `(page, cell_idx)` for grid arrow navigation, wrapping
/// seamlessly across adjacent pages when moving past the left or right edge.
pub fn navigate_grid(
    current_page: usize,
    current_idx: usize,
    dx: isize,
    dy: isize,
    cols: usize,
    page_lengths: &[usize],
) -> (usize, usize) {
    if page_lengths.is_empty() || cols == 0 {
        return (0, 0);
    }
    let page = current_page.min(page_lengths.len() - 1);
    let len = page_lengths[page];
    if len == 0 {
        return (page, 0);
    }
    let idx = current_idx.min(len - 1);
    let col = idx % cols;
    let r = idx / cols;

    if dx != 0 {
        if dx < 0 {
            if col > 0 {
                return (page, idx - 1);
            } else if page > 0 {
                let prev_len = page_lengths[page - 1];
                if prev_len > 0 {
                    let target_row_end = ((r + 1) * cols).min(prev_len) - 1;
                    return (page - 1, target_row_end.min(prev_len - 1));
                }
            }
            return (page, idx);
        } else {
            let next_in_row = idx + 1;
            if col + 1 < cols && next_in_row < len {
                return (page, next_in_row);
            } else if page + 1 < page_lengths.len() {
                let next_len = page_lengths[page + 1];
                if next_len > 0 {
                    let target = (r * cols).min(next_len - 1);
                    return (page + 1, target);
                }
            }
            return (page, idx);
        }
    }

    if dy != 0 {
        let next = idx as isize + dy * cols as isize;
        if next >= 0 && (next as usize) < len {
            return (page, next as usize);
        }
    }

    (page, idx)
}

// ---------------------------------------------------------------------------
// UI Controls: Clickable Elongating Page Dots & Hover Chevrons
// ---------------------------------------------------------------------------

const DOT: f32 = 7.0;
/// What the dot of the current page has over the others.
const DOT_STRETCH: f32 = 15.0;
/// What a dot answers to around itself, on each side.
const DOT_REACH: f32 = 4.0;
const DOT_GAP: f32 = 2.0;
const DOTS_PAD: f32 = 10.0;
const DOTS_HEIGHT: f32 = 26.0;

/// macOS-style page dots: the current one stretches (7 px dot, 22 px pill),
/// handing its length over to the next as the pages slide. It reads the slide
/// as it draws; its own size never changes.
pub struct PageDots<M> {
    pager: Pager,
    page_count: usize,
    stride: f32,
    paint: DotsPaint,
    on_select: fn(usize) -> M,
}

#[derive(Debug, Clone, Copy)]
pub struct DotsPaint {
    /// A dot, and that of the current page.
    pub rest: Color,
    pub current: Color,
    /// What they are on, and its edge.
    pub capsule: Option<(Color, Color)>,
}

impl DotsPaint {
    pub fn today(look: &Look) -> Self {
        let (ink, fill, edge) = if look.dark {
            (Color::WHITE, Color::from_rgba(0.0, 0.0, 0.0, 0.22), Color::from_rgba(1.0, 1.0, 1.0, 0.12))
        } else {
            (
                Color::from_rgb(0.10, 0.12, 0.16),
                look.pill_bg,
                Color::from_rgba(0.08, 0.10, 0.16, 0.10),
            )
        };
        Self { rest: ink.scale_alpha(0.30), current: ink.scale_alpha(0.96), capsule: Some((fill, edge)) }
    }
}

impl<M> PageDots<M> {
    pub fn new(pager: Pager, page_count: usize, stride: f32, paint: DotsPaint, on_select: fn(usize) -> M) -> Self {
        Self { pager, page_count, stride, paint, on_select }
    }

    /// What each dot answers to, and how much it is the current one (0..=1).
    fn dots(&self, bounds: Rectangle) -> impl Iterator<Item = (Rectangle, f32)> {
        let at = self.pager.fractional_page(self.page_count, self.stride);
        let mut x = bounds.x + DOTS_PAD;
        (0..self.page_count).map(move |i| {
            let active = (1.0 - (at - i as f32).abs()).clamp(0.0, 1.0);
            let width = DOT + DOT_STRETCH * active + 2.0 * DOT_REACH;
            let dot = Rectangle { x, width, ..bounds };
            x += width + DOT_GAP;
            (dot, active)
        })
    }

    fn pointed(&self, bounds: Rectangle, cursor: mouse::Cursor) -> Option<usize> {
        let point = cursor.position()?;
        self.dots(bounds).position(|(dot, _)| dot.contains(point))
    }
}

/// `n` dots are as long wherever the slide is: what one loses, the next gains.
fn dots_width(n: usize) -> f32 {
    let n = n as f32;
    2.0 * DOTS_PAD + n * (DOT + 2.0 * DOT_REACH) + DOT_STRETCH + (n - 1.0) * DOT_GAP
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for PageDots<M> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, _limits: &layout::Limits) -> layout::Node {
        layout::Node::new(if self.page_count > 1 {
            Size::new(dots_width(self.page_count), DOTS_HEIGHT)
        } else {
            Size::ZERO
        })
    }

    fn update(
        &mut self,
        _tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
        | Event::Touch(touch::Event::FingerPressed { .. }) = event
            && let Some(page) = self.pointed(layout.bounds(), cursor)
        {
            shell.publish((self.on_select)(page));
            shell.capture_event();
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        match self.pointed(layout.bounds(), cursor) {
            Some(_) => mouse::Interaction::Pointer,
            None => mouse::Interaction::None,
        }
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        if self.page_count < 2 {
            return;
        }
        let DotsPaint { rest, current, capsule } = self.paint;
        let bounds = layout.bounds();
        if let Some((fill, edge)) = capsule {
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: Border { radius: (DOTS_HEIGHT / 2.0).into(), width: 1.0, color: edge },
                    ..Default::default()
                },
                Background::Color(fill),
            );
        }
        // As one grows the others give way, by parts of a pixel.
        let y = lume_ui::scroll::snap_offset(bounds.center_y() - DOT / 2.0);
        renderer.with_motion(true, |renderer| {
            for (dot, active) in self.dots(bounds) {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: Rectangle {
                            x: dot.x + DOT_REACH,
                            y,
                            width: dot.width - 2.0 * DOT_REACH,
                            height: DOT,
                        },
                        border: Border { radius: (DOT / 2.0).into(), ..Default::default() },
                        ..Default::default()
                    },
                    Background::Color(mix(rest, current, active)),
                );
            }
        });
    }
}

impl<'a, M: 'a> From<PageDots<M>> for Element<'a, M> {
    fn from(dots: PageDots<M>) -> Self {
        Element::new(dots)
    }
}

/// A subtle frosted left/right page button. It senses the pointer itself and
/// fades in and out with the pages there are to turn to, so it stays in the
/// view: [`Chevron::shown`] says whether it is of use.
pub struct Chevron<M> {
    is_next: bool,
    shown: bool,
    paint: ChevronPaint,
    animate: bool,
    on_press: M,
}

/// How an arrow is drawn: its plate from top to bottom, at rest, under the
/// pointer and pressed, and what is cast around it.
#[derive(Debug, Clone, Copy)]
pub struct ChevronPaint {
    pub side: f32,
    pub radius: f32,
    pub glyph: f32,
    pub rest: [Color; 2],
    pub hover: [Color; 2],
    pub pressed: [Color; 2],
    pub ink: Color,
    pub shadows: [Shadow; 2],
    /// Its edge and its glyph's opacity, each at rest and under the pointer,
    /// when it is a faint disc.
    pub faint: Option<([Color; 2], [f32; 2])>,
}

impl ChevronPaint {
    pub fn today(look: &Look) -> Self {
        const SIDE: f32 = 40.0;
        let white = |a: f32| Color::from_rgba(1.0, 1.0, 1.0, a);
        let ink = |a: f32| Color::from_rgba(0.08, 0.10, 0.16, a);
        let (rest, hover, edge, mark, marked) = if look.dark {
            (white(0.08), white(0.20), [white(0.10), white(0.26)], white(1.0), [0.52, 0.96])
        } else {
            (look.tile_hover, white(0.72), [ink(0.08), ink(0.18)], ink(1.0), [0.45, 0.90])
        };
        let shadow = Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, 0.24), offset: Vector::new(0.0, 4.0), blur_radius: 12.0 };
        Self {
            side: SIDE,
            radius: SIDE / 2.0,
            glyph: SIDE - 20.0,
            rest: [rest; 2],
            hover: [hover; 2],
            pressed: [hover; 2],
            ink: mark,
            shadows: [shadow, Shadow::default()],
            faint: Some((edge, marked)),
        }
    }
}

impl<M> Chevron<M> {
    pub fn new(is_next: bool, paint: ChevronPaint, animate: bool, on_press: M) -> Self {
        Self { is_next, shown: true, paint, animate, on_press }
    }

    pub fn shown(mut self, shown: bool) -> Self {
        self.shown = shown;
        self
    }
}

#[derive(Debug)]
struct ChevronState {
    shown: Level,
    hover: Level,
    press: Level,
    now: Instant,
}

impl<M: Clone> Widget<M, cosmic::Theme, cosmic::Renderer> for Chevron<M> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<ChevronState>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(ChevronState {
            shown: Level::hover(self.shown),
            hover: Level::hover(false),
            press: Level::press(),
            now: Instant::now(),
        })
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.paint.side), Length::Fixed(self.paint.side))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, _limits: &layout::Limits) -> layout::Node {
        layout::Node::new(Size::new(self.paint.side, self.paint.side))
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _renderer: &cosmic::Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_mut::<ChevronState>();
        let over = self.shown && cursor.is_over(layout.bounds());
        match event {
            Event::Window(window::Event::RedrawRequested(now)) => {
                let now = *now;
                state.now = now;
                state.shown.set(self.shown, now, self.animate);
                state.hover.set(over, now, self.animate);
                if !over {
                    state.press.set(false, now, self.animate);
                }
                if [&state.shown, &state.hover, &state.press].iter().any(|l| l.running(now)) {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::CursorMoved { .. } | mouse::Event::CursorLeft) => {
                if state.hover.set(over, Instant::now(), self.animate) {
                    shell.request_redraw();
                }
            }
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerPressed { .. })
                if over =>
            {
                state.press.set(true, Instant::now(), self.animate);
                shell.request_redraw();
                shell.publish(self.on_press.clone());
                shell.capture_event();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Touch(touch::Event::FingerLifted { .. } | touch::Event::FingerLost { .. }) => {
                if state.press.set(false, Instant::now(), self.animate) {
                    shell.request_redraw();
                }
            }
            _ => {}
        }
    }

    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        if self.shown && cursor.is_over(layout.bounds()) {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::None
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<ChevronState>();
        let hover = state.hover.value(state.now);
        let press = state.press.value(state.now);
        let ChevronPaint { side, radius, glyph, rest, hover: lit, pressed, ink, shadows, faint } = self.paint;
        let between = |[a, b]: [f32; 2]| a + (b - a) * hover;
        let plate: [Color; 2] = std::array::from_fn(|i| mix(mix(rest[i], lit[i], hover), pressed[i], press));
        let edge = faint.map_or(Color::TRANSPARENT, |(edge, _)| mix(edge[0], edge[1], hover));
        let bounds = layout.bounds().shrink(side * 0.03 * press);
        faded(renderer, state.shown.value(state.now), |renderer| {
            // Today's casts its shadow under the pointer only.
            let cast = if faint.is_some() { hover } else { 1.0 };
            let mut quad = |mut shadow: Shadow, border: f32, fill: Background| {
                shadow.color = shadow.color.scale_alpha(cast);
                renderer.fill_quad(
                    renderer::Quad {
                        bounds,
                        border: Border { radius: radius.into(), width: border, color: edge },
                        shadow,
                        ..Default::default()
                    },
                    fill,
                );
            };
            if shadows[1].color.a > 0.0 {
                quad(shadows[1], 0.0, Background::Color(Color::TRANSPARENT));
            }
            let fill = if plate[0] == plate[1] {
                Background::Color(plate[0])
            } else {
                let down = Linear::new(Radians(std::f32::consts::PI)).add_stop(0.0, plate[0]).add_stop(1.0, plate[1]);
                Background::Gradient(Gradient::Linear(down))
            };
            quad(shadows[0], if faint.is_some() { 1.0 } else { 0.0 }, fill);
            let glyph = layout.bounds().shrink((side - glyph) / 2.0);
            let handle = if self.is_next { ICON_CHEVRON_RIGHT.clone() } else { ICON_CHEVRON_LEFT.clone() };
            // Lit by opacity: the tint is part of the key of its raster.
            let opacity = faint.map_or(1.0, |(_, marked)| between(marked));
            renderer.draw_svg(cosmic::iced::core::svg::Svg::new(handle).color(ink).opacity(opacity), glyph, glyph);
        });
    }
}

impl<'a, M: Clone + 'a> From<Chevron<M>> for Element<'a, M> {
    fn from(chevron: Chevron<M>) -> Self {
        Element::new(chevron)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pager_spring_settles_cleanly_to_zero_frames() {
        let mut p = PagerState::default();
        let stride = 1920.0;
        p.go_to(1, 3, stride, true);
        assert!(p.is_animating(stride));

        let mut now = Instant::now();
        for _ in 0..120 {
            now += Duration::from_millis(16);
            p.tick(3, stride, true, now);
            if !p.is_animating(stride) {
                break;
            }
        }
        assert!(!p.is_animating(stride), "spring must stop animating once settled");
        assert_eq!(p.offset, stride);
        assert_eq!(p.velocity, 0.0);
    }

    /// Runs to rest at 120 Hz; the offsets it went through.
    fn settle(p: &mut PagerState, count: usize, stride: f32, mut now: Instant) -> Vec<f32> {
        let mut path = vec![p.offset];
        for _ in 0..400 {
            if !p.is_animating(stride) {
                return path;
            }
            now += Duration::from_micros(8333);
            p.tick(count, stride, true, now);
            path.push(p.offset);
        }
        panic!("never settled");
    }

    #[test]
    fn a_page_turn_starts_gently_and_never_runs_past_its_page() {
        let stride = 1920.0;
        let mut p = PagerState::default();
        p.go_to(1, 3, stride, true);
        // Building the new page held the first frame back.
        let late = Instant::now() + Duration::from_millis(400);
        p.tick(3, stride, true, late);
        assert!(p.offset < stride * 0.06, "the first frame jumped to {}", p.offset);
        let path = settle(&mut p, 3, stride, late);
        assert!(path.windows(2).all(|w| w[1] >= w[0] - 1e-2), "{path:?}");
        assert!(path.iter().all(|x| *x <= stride));
        assert_eq!(p.offset, stride);
    }

    #[test]
    fn a_turn_changed_halfway_goes_on_from_where_it_is() {
        let stride = 1920.0;
        let mut now = Instant::now();
        let mut p = PagerState::default();
        p.go_to(1, 3, stride, true);
        for _ in 0..10 {
            now += Duration::from_micros(8333);
            p.tick(3, stride, true, now);
        }
        let (offset, velocity) = (p.offset, p.velocity);
        assert!(offset > 0.0 && offset < stride && velocity > 0.0);
        p.go_to(2, 3, stride, true);
        assert_eq!((p.offset, p.velocity), (offset, velocity));
        let path = settle(&mut p, 3, stride, now);
        assert!(path.iter().all(|x| *x <= 2.0 * stride));
        assert_eq!(p.offset, 2.0 * stride);
    }

    #[test]
    fn a_hard_flick_lands_without_a_bounce() {
        let stride = 1920.0;
        let now = Instant::now();
        // A fling that is nearly there, and one past the last page.
        for (page, offset, vx) in [(0, 1500.0, 9000.0), (2, 2.0 * 1920.0 + 300.0, 4000.0)] {
            let mut p = PagerState {
                page,
                offset,
                swiping: true,
                swipe_vx: vx,
                last_swipe_at: Some(now),
                ..Default::default()
            };
            p.finish_swipe(3, stride, now);
            let target = p.page as f32 * stride;
            let side = (p.offset - target).signum();
            let path = settle(&mut p, 3, stride, now);
            assert!(path.iter().all(|x| (x - target) * side >= 0.0), "ran past {target}: {path:?}");
            assert!(path.windows(2).all(|w| (w[1] - target).abs() <= (w[0] - target).abs() + 1e-2));
        }
    }

    #[test]
    fn a_settled_pager_is_left_alone() {
        let mut p = PagerState::default();
        assert!(!p.is_animating(1920.0));
        p.tick(3, 1920.0, true, Instant::now());
        assert_eq!((p.offset, p.velocity), (0.0, 0.0));
        assert!(!p.is_animating(1920.0));
        // With the animations off the page is simply there.
        p.go_to(2, 3, 1920.0, false);
        assert_eq!(p.offset, 3840.0);
        assert!(!p.is_animating(1920.0));
    }

    #[test]
    fn the_view_holds_what_is_in_sight_and_what_comes_next() {
        let stride = 1920.0;
        let mut p = PagerState::default();
        assert_eq!(p.near_pages(6, stride), [0], "at rest, one page");
        p.go_to(1, 6, stride, true);
        assert_eq!(p.near_pages(6, stride), [0, 1], "built before it shows");
        p.go_to(5, 6, stride, true);
        assert_eq!(p.near_pages(6, stride), [0, 1], "a long way goes page by page");
        assert!(p.is_passing(stride));
        let mut now = Instant::now();
        while p.is_animating(stride) {
            now += Duration::from_micros(8333);
            p.tick(6, stride, true, now);
            let near = p.near_pages(6, stride);
            assert!(p.visible_pages(6, stride).iter().all(|v| near.contains(v)), "at {}", p.offset);
            assert!(near.len() <= 4);
        }
        assert_eq!(p.near_pages(6, stride), [5]);
        assert!(!p.is_passing(stride));
        assert!(p.next_tick(stride).is_none());
    }

    #[test]
    fn a_finger_at_rest_is_checked_once_not_every_frame() {
        let stride = 1920.0;
        let t0 = Instant::now();
        let mut p = PagerState::default();
        p.on_scroll(mouse::ScrollDelta::Pixels { x: -40.0, y: 0.0 }, 3, stride, true, t0);
        assert_eq!(p.offset, 40.0);
        let idle = t0 + Duration::from_millis(SWIPE_IDLE_MS);
        assert_eq!(p.next_tick(stride), Some(window::RedrawRequest::At(idle)));
        p.tick(3, stride, true, idle);
        assert!(!p.swiping);
        assert_eq!(p.next_tick(stride), Some(window::RedrawRequest::NextFrame));
    }

    #[test]
    fn a_swipe_lands_as_soon_as_the_fingers_leave() {
        let stride = 1920.0;
        let mut now = Instant::now();
        let mut p = PagerState::default();
        for _ in 0..10 {
            now += Duration::from_millis(8);
            p.on_scroll(mouse::ScrollDelta::Pixels { x: -60.0, y: 0.0 }, 3, stride, true, now);
        }
        assert!(p.swiping);
        now += Duration::from_millis(8);
        p.on_scroll(mouse::ScrollDelta::Pixels { x: 0.0, y: 0.0 }, 3, stride, true, now);
        assert!(!p.swiping && p.page == 1 && p.velocity > 0.0, "{p:?}");
        assert_eq!(p.next_tick(stride), Some(window::RedrawRequest::NextFrame));
        // Said twice (once per axis), it is heard once.
        let (page, offset, velocity) = (p.page, p.offset, p.velocity);
        p.on_scroll(mouse::ScrollDelta::Pixels { x: 0.0, y: 0.0 }, 3, stride, true, now);
        assert_eq!((p.page, p.offset, p.velocity), (page, offset, velocity));
    }

    #[test]
    fn a_wheel_notch_turns_one_page_whole_or_in_parts() {
        let stride = 1920.0;
        let turn = |p: &mut PagerState, y: f32, now: Instant| {
            p.on_scroll(mouse::ScrollDelta::Lines { x: 0.0, y }, 6, stride, true, now);
        };
        for parts in [1, 2, 8, 15] {
            let mut p = PagerState::default();
            let mut now = Instant::now();
            for notch in 1..=3 {
                // Slow enough for the last parts to come after the debounce.
                for _ in 0..parts {
                    now += Duration::from_millis(240 / parts);
                    turn(&mut p, -1.0 / parts as f32, now);
                }
                assert_eq!(p.page, notch, "{parts} parts a notch");
            }
            // And back, at the first notch the other way.
            for _ in 0..parts {
                now += Duration::from_millis(240 / parts);
                turn(&mut p, 1.0 / parts as f32, now);
            }
            assert_eq!(p.page, 2, "{parts} parts a notch");
        }
        // A spin is one page per debounce, not one per notch.
        let mut p = PagerState::default();
        let t0 = Instant::now();
        for n in 0..6 {
            turn(&mut p, -1.0, t0 + Duration::from_millis(20 * n));
        }
        assert_eq!(p.page, 1);
    }

    #[test]
    fn a_page_keeps_its_place_when_its_width_changes() {
        let mut p = PagerState::default();
        p.go_to(2, 4, 2560.0, false);
        p.restride(2560.0, 1920.0);
        assert_eq!(p.offset, 3840.0);
        assert!(!p.is_animating(1920.0), "at rest before, at rest after");
        assert_eq!(p.visible_pages(4, 1920.0), [2]);
    }

    #[test]
    fn the_dots_take_the_same_room_all_along_a_slide() {
        let pager = Pager::default();
        let dots = PageDots::new(pager.clone(), 4, 1000.0, DotsPaint::today(&Look::today(&Default::default())), |page| page);
        let bounds = Rectangle { x: 100.0, y: 0.0, width: dots_width(4), height: DOTS_HEIGHT };
        for offset in [0.0, 250.0, 1500.0, 2999.0, 3000.0] {
            pager.0.borrow_mut().offset = offset;
            let (last, _) = dots.dots(bounds).last().unwrap();
            let end = last.x + last.width + DOTS_PAD;
            assert!((end - (bounds.x + bounds.width)).abs() < 1e-2, "{offset}: {end}");
        }
        pager.0.borrow_mut().offset = 1000.0;
        let on = |x: f32| dots.pointed(bounds, mouse::Cursor::Available(Point::new(x, 13.0)));
        assert_eq!((on(112.0), on(140.0), on(102.0)), (Some(0), Some(1), None));
    }

    #[test]
    fn drag_merge_timer_stops_spinning_once_intent_triggered() {
        let metrics = GridMetrics::compute(1920.0, 1080.0, 1.0, lume_shell_core::launchpad::LaunchpadDensity::Standard);
        let (cx, cy) = metrics.cell_origin(1);
        let center = Point::new(metrics.side_pad + cx + metrics.cell_w * 0.5, metrics.top_pad + cy + metrics.cell_h * 0.5);
        let mut drag = DragState::begin(
            DragPayload::GridItem {
                page: 0,
                index: 0,
                is_folder: false,
                label: "App".into(),
                app_id: Some("a".into()),
            },
            Point::new(metrics.side_pad + 10.0, metrics.top_pad + 10.0),
        );
        assert!(drag.move_to(center));
        let t0 = Instant::now();
        drag.evaluate_grid(&metrics, 1920.0, 0, 5, 1, |_, _| true, t0);
        assert!(drag.has_pending_timer(), "waiting for 220ms merge dwell");

        let t1 = t0 + Duration::from_millis(MERGE_DWELL_MS + 10);
        drag.evaluate_grid(&metrics, 1920.0, 0, 5, 1, |_, _| true, t1);
        assert_eq!(drag.intent, Some(DropIntent::MergeFolder { page: 0, index: 1 }));
        assert!(!drag.has_pending_timer(), "must stop requesting frames after merge intent triggered");
    }
}
