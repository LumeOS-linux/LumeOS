// SPDX-License-Identifier: GPL-3.0-only

//! Stable, prefix-free 2-letter home-row hint allocator and progressive target store.
//!
//! Because AT-SPI elements stream in asynchronously per window after the overlay is already
//! visible (<15 ms), every hint receives a fixed-length 2-letter code from a monotonic pool.
//! That guarantees:
//! 1. **Zero flicker / zero reassignment**: arriving targets never alter a code already shown.
//! 2. **100% prefix-free**: no hint can ever be a prefix of another hint.
//! 3. **Ergonomic ordering**: home-row pairs (`as`, `df`, `jk`, ...) are handed out first to
//!    the focused window's interactive targets.

use lume_a11y::{A11yElement, Rect};

use crate::client::SsdTargetInfo;

/// 18 ergonomic letter keys ordered from home row outward.
/// 18 * 18 = 324 unique 2-letter codes; no punctuation so US and ABNT2 layouts match cleanly.
/// The first 14 prefix letters (`a..=o`, 252 codes) are reserved for AT-SPI targets so the
/// focused window always gets the easiest home-row codes (`AA`, `AS`, `AD`, ...), while the
/// final 4 prefix letters (`w, c, v, n`, 72 codes) are reserved for SSD window-control buttons
/// rendered on frame 0 — guaranteeing zero code reassignment when AT-SPI batches stream in.
pub const HINT_ALPHABET: &[char] = &[
    'a', 's', 'd', 'f', 'j', 'k', 'l', 'g', 'h', 'e', 'r', 'u', 'i', 'o', 'w', 'c', 'v', 'n',
];

const A11Y_PREFIX_COUNT: usize = 14;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetSource {
    Ssd,
    A11y,
}

#[derive(Debug, Clone)]
pub struct HintTarget {
    pub code: [char; 2],
    pub rect: Rect,
    pub focused_window: bool,
    pub source: TargetSource,
    /// Optional semantic role/kind (e.g. `"close"`, `"menu"` for SSD buttons).
    pub kind: String,
}

impl HintTarget {
    pub fn center(&self) -> (f64, f64) {
        self.rect.center()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyMatch {
    /// First letter accepted; waiting for second letter.
    Prefix(char),
    /// Exact 2-letter target matched (index into `HintStore::targets`).
    Matched(usize),
    /// Letter does not match any active target; ignored cleanly.
    NoMatch,
}

/// Visible window rectangle at a given position in top-to-bottom compositor Z-order.
#[derive(Debug, Clone)]
pub struct WindowZRect {
    pub window_id: String,
    pub rect: Rect,
    pub fullscreen: bool,
}

/// Full top-to-bottom compositor occlusion model for the active output:
/// overlay layers, top layers (bar, dock, notifications, popovers), and all visible windows.
#[derive(Debug, Default, Clone)]
pub struct SceneOcclusion {
    pub overlay_occluders: Vec<Rect>,
    pub top_occluders: Vec<Rect>,
    pub windows_top_to_bottom: Vec<WindowZRect>,
}

impl SceneOcclusion {
    pub fn is_occluded(&self, window_id: &str, cx: f64, cy: f64) -> bool {
        if self.overlay_occluders.iter().any(|r| r.contains(cx, cy)) {
            return true;
        }
        if self.windows_top_to_bottom.is_empty() {
            return self.top_occluders.iter().any(|r| r.contains(cx, cy));
        }
        let Some(my_z) = self
            .windows_top_to_bottom
            .iter()
            .position(|w| w.window_id == window_id)
        else {
            // Window is not visible in the active output's Z-order (e.g. inactive stack tab).
            return true;
        };
        if !self.windows_top_to_bottom[my_z].fullscreen
            && self.top_occluders.iter().any(|r| r.contains(cx, cy))
        {
            return true;
        }
        self.windows_top_to_bottom[..my_z]
            .iter()
            .any(|above| above.rect.contains(cx, cy))
    }
}

/// Progressive store of on-screen hint targets with monotonic code allocation.
#[derive(Debug, Default)]
pub struct HintStore {
    targets: Vec<HintTarget>,
    next_a11y_code_idx: usize,
    next_ssd_code_idx: usize,
    /// Optional 1st letter typed so far.
    prefix: Option<char>,
    /// Full compositor Z-order and layer-surface occlusion state for the active output.
    occlusion: SceneOcclusion,
}

impl HintStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.targets.clear();
        self.next_a11y_code_idx = 0;
        self.next_ssd_code_idx = 0;
        self.prefix = None;
        self.occlusion = SceneOcclusion::default();
    }

    /// Sets the compositor-derived Z-order and layer-surface occlusion model for the output.
    pub fn set_occlusion(&mut self, occlusion: SceneOcclusion) {
        self.occlusion = occlusion;
    }

    fn is_occluded(&self, window_id: &str, cx: f64, cy: f64) -> bool {
        self.occlusion.is_occluded(window_id, cx, cy)
    }

    pub fn targets(&self) -> &[HintTarget] {
        &self.targets
    }

    pub fn prefix(&self) -> Option<char> {
        self.prefix
    }

    pub fn clear_prefix(&mut self) -> bool {
        self.prefix.take().is_some()
    }

    pub fn len(&self) -> usize {
        self.targets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }

    fn alloc_a11y_code(&mut self) -> Option<[char; 2]> {
        let n = HINT_ALPHABET.len();
        let total = A11Y_PREFIX_COUNT * n;
        if self.next_a11y_code_idx >= total {
            return None;
        }
        let idx = self.next_a11y_code_idx;
        self.next_a11y_code_idx += 1;
        let first = HINT_ALPHABET[idx / n];
        let second = HINT_ALPHABET[idx % n];
        Some([first, second])
    }

    fn alloc_ssd_code(&mut self) -> Option<[char; 2]> {
        let n = HINT_ALPHABET.len();
        let ssd_prefixes = n - A11Y_PREFIX_COUNT;
        let total = ssd_prefixes * n;
        if self.next_ssd_code_idx >= total {
            return None;
        }
        let idx = self.next_ssd_code_idx;
        self.next_ssd_code_idx += 1;
        let first = HINT_ALPHABET[A11Y_PREFIX_COUNT + (idx / n)];
        let second = HINT_ALPHABET[idx % n];
        Some([first, second])
    }

    fn has_near_duplicate(&self, cx: f64, cy: f64) -> bool {
        self.targets.iter().any(|t| {
            let (px, py) = t.center();
            (cx - px).abs() < 10.0 && (cy - py).abs() < 10.0
        })
    }

    /// Appends compositor SSD titlebar targets (filtered to `output_name` when set).
    /// Existing targets keep their assigned codes unchanged.
    pub fn append_ssd_targets(&mut self, ssd: &[SsdTargetInfo], output_name: Option<&str>) -> usize {
        let mut added = 0;
        // Focused windows first so their close/min/max buttons get convenient codes.
        let mut ordered: Vec<&SsdTargetInfo> = ssd
            .iter()
            .filter(|t| output_name.is_none_or(|o| o == t.output))
            .collect();
        ordered.sort_by_key(|t| (!t.focused, t.y as i64, t.x as i64));

        for t in ordered {
            let rect = Rect {
                x: t.x,
                y: t.y,
                w: t.width,
                h: t.height,
            };
            let (cx, cy) = rect.center();
            if self.is_occluded(&t.window_id, cx, cy) || self.has_near_duplicate(cx, cy) {
                continue;
            }
            let Some(code) = self.alloc_ssd_code() else {
                break;
            };
            self.targets.push(HintTarget {
                code,
                rect,
                focused_window: t.focused,
                source: TargetSource::Ssd,
                kind: t.kind.clone(),
            });
            added += 1;
        }
        added
    }

    /// Appends a streamed batch of AT-SPI elements from one window.
    /// Existing targets NEVER change their assigned codes.
    pub fn append_a11y_elements(
        &mut self,
        elements: &[A11yElement],
        output_name: Option<&str>,
    ) -> usize {
        let mut added = 0;
        for el in elements {
            if el.offscreen {
                continue;
            }
            if output_name.is_some_and(|o| o != el.output) {
                continue;
            }
            let (cx, cy) = el.rect.center();
            if self.is_occluded(&el.window_id, cx, cy) || self.has_near_duplicate(cx, cy) {
                continue;
            }
            let Some(code) = self.alloc_a11y_code() else {
                break;
            };
            self.targets.push(HintTarget {
                code,
                rect: el.rect,
                focused_window: el.focused_window,
                source: TargetSource::A11y,
                kind: el.role.to_string(),
            });
            added += 1;
        }
        added
    }

    /// Processes a typed lowercase letter in Hint Mode.
    pub fn push_char(&mut self, ch: char) -> KeyMatch {
        let ch = ch.to_ascii_lowercase();
        if !HINT_ALPHABET.contains(&ch) {
            return KeyMatch::NoMatch;
        }
        match self.prefix {
            None => {
                let any = self.targets.iter().any(|t| t.code[0] == ch);
                if any {
                    self.prefix = Some(ch);
                    KeyMatch::Prefix(ch)
                } else {
                    KeyMatch::NoMatch
                }
            }
            Some(first) => {
                if let Some(idx) = self
                    .targets
                    .iter()
                    .position(|t| t.code[0] == first && t.code[1] == ch)
                {
                    self.prefix = None;
                    KeyMatch::Matched(idx)
                } else {
                    KeyMatch::NoMatch
                }
            }
        }
    }

    /// Returns the number of targets matching the current typed prefix.
    pub fn matching_count(&self) -> usize {
        match self.prefix {
            None => self.targets.len(),
            Some(p) => self.targets.iter().filter(|t| t.code[0] == p).count(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lume_a11y::{ObjRef, STATE_SHOWING};

    fn mk_ssd(kind: &str, x: f64, y: f64, focused: bool) -> SsdTargetInfo {
        SsdTargetInfo {
            window_id: "w1".into(),
            app_id: "firefox".into(),
            output: "DP-1".into(),
            focused,
            kind: kind.into(),
            x,
            y,
            width: 14.0,
            height: 14.0,
        }
    }

    fn mk_el(name: &str, x: f64, y: f64) -> A11yElement {
        A11yElement {
            role: "button",
            name: name.into(),
            rect: Rect {
                x,
                y,
                w: 80.0,
                h: 28.0,
            },
            window_id: "w1".into(),
            app_id: "firefox".into(),
            output: "DP-1".into(),
            focused_window: true,
            editable: false,
            offscreen: false,
            states: 1 << STATE_SHOWING,
            obj: ObjRef {
                bus: ":1.1".into(),
                path: "/p".into(),
            },
        }
    }

    #[test]
    fn progressive_append_never_mutates_existing_codes() {
        let mut store = HintStore::new();
        assert_eq!(
            store.append_ssd_targets(&[mk_ssd("close", 10.0, 10.0, true), mk_ssd("minimize", 32.0, 10.0, true)], Some("DP-1")),
            2
        );
        let first_codes: Vec<[char; 2]> = store.targets().iter().map(|t| t.code).collect();

        // Stream a batch of AT-SPI elements after initial render.
        let batch = vec![mk_el("Back", 50.0, 80.0), mk_el("Reload", 140.0, 80.0)];
        assert_eq!(store.append_a11y_elements(&batch, Some("DP-1")), 2);

        // First two targets kept their exact codes untouched, and focused AT-SPI elements
        // still receive the first home-row codes ('a', 'a') / ('a', 's') ahead of SSD ('w', *).
        assert_eq!(store.targets()[0].code, first_codes[0]);
        assert_eq!(store.targets()[1].code, first_codes[1]);
        assert_eq!(store.targets()[0].code[0], 'w');
        assert_eq!(store.targets()[2].code, ['a', 'a']);
        assert_eq!(store.targets()[3].code, ['a', 's']);
    }

    #[test]
    fn two_step_prefix_matching_and_backspace() {
        let mut store = HintStore::new();
        store.append_a11y_elements(&[mk_el("One", 10.0, 10.0), mk_el("Two", 100.0, 10.0)], Some("DP-1"));
        let second_code = store.targets()[1].code;

        assert_eq!(store.push_char(second_code[0]), KeyMatch::Prefix(second_code[0]));
        assert_eq!(store.prefix(), Some(second_code[0]));
        assert!(store.clear_prefix());
        assert_eq!(store.prefix(), None);

        assert_eq!(store.push_char(second_code[0]), KeyMatch::Prefix(second_code[0]));
        assert_eq!(store.push_char(second_code[1]), KeyMatch::Matched(1));
        assert_eq!(store.prefix(), None);
    }

    #[test]
    fn deduplicates_overlapping_centers_across_sources() {
        let mut store = HintStore::new();
        store.append_ssd_targets(&[mk_ssd("close", 100.0, 100.0, true)], Some("DP-1"));
        // AT-SPI element centered at almost the same pixel must not create a second overlapping badge.
        let dup = A11yElement {
            rect: Rect { x: 98.0, y: 98.0, w: 18.0, h: 18.0 },
            ..mk_el("Close", 98.0, 98.0)
        };
        assert_eq!(store.append_a11y_elements(&[dup], Some("DP-1")), 0);
        assert_eq!(store.len(), 1);
    }

    #[test]
    fn culls_targets_occluded_by_higher_z_windows_and_top_layers() {
        let mut store = HintStore::new();
        // Top-to-bottom Z-order:
        //   0: sticky/floating window covering (200..600, 100..400)
        //   1: focused tiled window covering (0..800, 32..800)
        //   2: unfocused window covering (600..1280, 32..800)
        //   3: lower unfocused window behind #2 covering (700..1200, 100..600)
        // Top layer: topbar (0..1280, 0..32) + dock (340..940, 740..796).
        store.set_occlusion(SceneOcclusion {
            overlay_occluders: vec![],
            top_occluders: vec![
                Rect { x: 0.0, y: 0.0, w: 1280.0, h: 32.0 },
                Rect { x: 340.0, y: 740.0, w: 600.0, h: 56.0 },
            ],
            windows_top_to_bottom: vec![
                WindowZRect {
                    window_id: "w_sticky".into(),
                    rect: Rect { x: 200.0, y: 100.0, w: 400.0, h: 300.0 },
                    fullscreen: false,
                },
                WindowZRect {
                    window_id: "w_focus".into(),
                    rect: Rect { x: 0.0, y: 32.0, w: 800.0, h: 768.0 },
                    fullscreen: false,
                },
                WindowZRect {
                    window_id: "w_unfocus_top".into(),
                    rect: Rect { x: 600.0, y: 32.0, w: 680.0, h: 768.0 },
                    fullscreen: false,
                },
                WindowZRect {
                    window_id: "w_unfocus_bot".into(),
                    rect: Rect { x: 700.0, y: 100.0, w: 500.0, h: 500.0 },
                    fullscreen: false,
                },
            ],
        });

        let els = vec![
            // Focused window target hidden behind sticky window above it -> culled!
            A11yElement {
                window_id: "w_focus".into(),
                focused_window: true,
                rect: Rect { x: 300.0, y: 200.0, w: 80.0, h: 28.0 },
                ..mk_el("Behind sticky", 300.0, 200.0)
            },
            // Focused window target hidden behind dock (Layer::Top) -> culled!
            A11yElement {
                window_id: "w_focus".into(),
                focused_window: true,
                rect: Rect { x: 500.0, y: 750.0, w: 80.0, h: 28.0 },
                ..mk_el("Behind dock", 500.0, 750.0)
            },
            // Focused window visible target -> kept!
            A11yElement {
                window_id: "w_focus".into(),
                focused_window: true,
                rect: Rect { x: 40.0, y: 120.0, w: 80.0, h: 28.0 },
                ..mk_el("Visible focused", 40.0, 120.0)
            },
            // Unfocused lower window hidden behind unfocused upper window -> culled!
            A11yElement {
                window_id: "w_unfocus_bot".into(),
                focused_window: false,
                rect: Rect { x: 800.0, y: 250.0, w: 80.0, h: 28.0 },
                ..mk_el("Behind unfocused", 800.0, 250.0)
            },
            // Unfocused upper window visible target -> kept!
            A11yElement {
                window_id: "w_unfocus_top".into(),
                focused_window: false,
                rect: Rect { x: 900.0, y: 250.0, w: 80.0, h: 28.0 },
                ..mk_el("Visible unfocused", 900.0, 250.0)
            },
            // Target from an inactive stack tab not in Z-order -> culled!
            A11yElement {
                window_id: "w_inactive_tab".into(),
                focused_window: false,
                rect: Rect { x: 100.0, y: 500.0, w: 80.0, h: 28.0 },
                ..mk_el("Inactive tab", 100.0, 500.0)
            },
        ];

        assert_eq!(store.append_a11y_elements(&els, Some("DP-1")), 2);
        assert_eq!(store.targets()[0].rect.x, 40.0);
        assert_eq!(store.targets()[1].rect.x, 900.0);
    }
}
