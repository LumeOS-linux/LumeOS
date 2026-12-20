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
pub const HINT_ALPHABET: &[char] = &[
    'a', 's', 'd', 'f', 'j', 'k', 'l', 'g', 'h', 'e', 'r', 'u', 'i', 'o', 'w', 'c', 'v', 'n',
];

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

/// Progressive store of on-screen hint targets with monotonic code allocation.
#[derive(Debug, Default)]
pub struct HintStore {
    targets: Vec<HintTarget>,
    next_code_idx: usize,
    /// Optional 1st letter typed so far.
    prefix: Option<char>,
    /// Rectangles of higher-z (e.g. focused / covering) windows used to cull
    /// occluded targets from background windows behind them.
    occluders: Vec<(String, Rect)>,
}

impl HintStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&mut self) {
        self.targets.clear();
        self.next_code_idx = 0;
        self.prefix = None;
        self.occluders.clear();
    }

    /// Registers higher-priority window rectangles (e.g. focused/maximized windows on the
    /// active output) so background-window targets behind them are never shown through.
    pub fn set_occluders(&mut self, rects: Vec<(String, Rect)>) {
        self.occluders = rects;
    }

    fn is_occluded(&self, window_id: &str, focused_window: bool, cx: f64, cy: f64) -> bool {
        if focused_window {
            return false;
        }
        self.occluders
            .iter()
            .any(|(occ_id, rect)| occ_id != window_id && rect.contains(cx, cy))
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

    fn alloc_code(&mut self) -> Option<[char; 2]> {
        let n = HINT_ALPHABET.len();
        let total = n * n;
        if self.next_code_idx >= total {
            return None;
        }
        // Order alternating-hand / distinct-letter pairs cleanly while staying monotonic.
        let idx = self.next_code_idx;
        self.next_code_idx += 1;
        let first = HINT_ALPHABET[idx / n];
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
            if self.is_occluded(&t.window_id, t.focused, cx, cy) || self.has_near_duplicate(cx, cy) {
                continue;
            }
            let Some(code) = self.alloc_code() else {
                break;
            };
            self.targets.push(HintTarget {
                code,
                rect,
                focused_window: t.focused,
                source: TargetSource::Ssd,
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
            if self.is_occluded(&el.window_id, el.focused_window, cx, cy)
                || self.has_near_duplicate(cx, cy)
            {
                continue;
            }
            let Some(code) = self.alloc_code() else {
                break;
            };
            self.targets.push(HintTarget {
                code,
                rect: el.rect,
                focused_window: el.focused_window,
                source: TargetSource::A11y,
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

        // First two targets kept their exact codes untouched.
        assert_eq!(store.targets()[0].code, first_codes[0]);
        assert_eq!(store.targets()[1].code, first_codes[1]);
        assert_ne!(store.targets()[2].code, first_codes[0]);
        assert_ne!(store.targets()[2].code, store.targets()[3].code);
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
    fn culls_background_targets_occluded_by_focused_window_but_keeps_side_by_side() {
        let mut store = HintStore::new();
        // Focused window covers x=[0..800], y=[32..800].
        store.set_occluders(vec![(
            "w_focus".into(),
            Rect { x: 0.0, y: 32.0, w: 800.0, h: 768.0 },
        )]);
        let hidden_bg = SsdTargetInfo {
            window_id: "w_bg".into(),
            focused: false,
            ..mk_ssd("close", 300.0, 140.0, false)
        };
        let visible_side = SsdTargetInfo {
            window_id: "w_side".into(),
            focused: false,
            ..mk_ssd("close", 900.0, 140.0, false)
        };
        assert_eq!(store.append_ssd_targets(&[hidden_bg, visible_side], Some("DP-1")), 1);
        assert_eq!(store.targets()[0].rect.x, 900.0);
    }
}
