// SPDX-License-Identifier: MIT OR Apache-2.0

use alloc::borrow::ToOwned;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::{mem, ops::Range};
use fontdb::Family;
use unicode_script::Script;

use crate::{Attrs, BuildHasher, Font, FontMatchKey, FontSystem, HashMap, ShapeBuffer};

#[cfg(not(any(all(unix, not(target_os = "android")), target_os = "windows")))]
#[path = "other.rs"]
mod platform;

#[cfg(target_os = "macos")]
#[path = "macos.rs"]
mod platform;

#[cfg(all(unix, not(any(target_os = "android", target_os = "macos"))))]
#[path = "unix.rs"]
mod platform;

#[cfg(target_os = "windows")]
#[path = "windows.rs"]
mod platform;

/// The `Fallback` trait allows for configurable font fallback lists to be set during construction of the [`FontSystem`].
///
/// A custom fallback list can be added via the [`FontSystem::new_with_locale_and_db_and_fallback`] constructor.
///
/// A default implementation is provided by the [`PlatformFallback`] struct, which encapsulates the target platform's pre-configured fallback lists.
///
/// ```rust
/// # use unicode_script::Script;
/// # use cosmic_text::{Fallback, FontSystem};
/// struct MyFallback;
/// impl Fallback for MyFallback {
///     fn common_fallback(&self) -> &[&'static str] {
///         &[
///             "Segoe UI",
///             "Segoe UI Emoji",
///             "Segoe UI Symbol",
///             "Segoe UI Historic",
///         ]
///     }
///
///     fn forbidden_fallback(&self) -> &[&'static str] {
///         &[]
///     }
///
///     fn script_fallback(&self, script: Script, locale: &str) -> &[&'static str] {
///         match script {
///             Script::Adlam => &["Ebrima"],
///             Script::Bengali => &["Nirmala UI"],
///             Script::Canadian_Aboriginal => &["Gadugi"],
///             // ...
///             _ => &[],
///        }
///     }
/// }
///
/// let locale = "en-US".to_string();
/// let db = fontdb::Database::new();
/// let font_system = FontSystem::new_with_locale_and_db_and_fallback(locale, db, MyFallback);
/// ```
pub trait Fallback: Send + Sync {
    /// Fallbacks to use after any script specific fallbacks
    fn common_fallback(&self) -> &[&'static str];

    /// Fallbacks to never use
    fn forbidden_fallback(&self) -> &[&'static str];

    /// Fallbacks to use per script
    fn script_fallback(&self, script: Script, locale: &str) -> &[&'static str];
}

#[derive(Debug, Default)]
pub struct Fallbacks {
    lists: Vec<&'static str>,
    common_fallback_range: Range<usize>,
    forbidden_fallback_range: Range<usize>,
    // PERF: Consider using NoHashHasher since Script is just an integer
    script_fallback_ranges: HashMap<Script, Range<usize>>,
    locale: String,
}

impl Fallbacks {
    pub(crate) fn new(fallbacks: &dyn Fallback, scripts: &[Script], locale: &str) -> Self {
        let common_fallback = fallbacks.common_fallback();

        let forbidden_fallback = fallbacks.forbidden_fallback();

        let mut lists =
            Vec::with_capacity(common_fallback.len() + forbidden_fallback.len() + scripts.len());

        let mut index = lists.len();
        let mut new_range = |lists: &Vec<&str>| {
            let old_index = index;
            index = lists.len();
            old_index..index
        };

        lists.extend_from_slice(common_fallback);
        let common_fallback_range = new_range(&lists);

        lists.extend_from_slice(forbidden_fallback);
        let forbidden_fallback_range = new_range(&lists);

        let mut script_fallback_ranges =
            HashMap::with_capacity_and_hasher(scripts.len(), BuildHasher::default());
        for &script in scripts {
            let script_fallback = fallbacks.script_fallback(script, locale);
            lists.extend_from_slice(script_fallback);
            let script_fallback_range = new_range(&lists);
            script_fallback_ranges.insert(script, script_fallback_range);
        }

        let locale = locale.to_owned();
        Self {
            lists,
            common_fallback_range,
            forbidden_fallback_range,
            script_fallback_ranges,
            locale,
        }
    }

    pub(crate) fn extend(&mut self, fallbacks: &dyn Fallback, scripts: &[Script]) {
        self.lists.reserve(scripts.len());

        let mut index = self.lists.len();
        let mut new_range = |lists: &Vec<&str>| {
            let old_index = index;
            index = lists.len();
            old_index..index
        };

        for &script in scripts {
            self.script_fallback_ranges
                .entry(script)
                .or_insert_with_key(|&script| {
                    let script_fallback = fallbacks.script_fallback(script, &self.locale);
                    self.lists.extend_from_slice(script_fallback);
                    new_range(&self.lists)
                });
        }
    }

    pub(crate) fn common_fallback(&self) -> &[&'static str] {
        &self.lists[self.common_fallback_range.clone()]
    }

    pub(crate) fn forbidden_fallback(&self) -> &[&'static str] {
        &self.lists[self.forbidden_fallback_range.clone()]
    }

    pub(crate) fn script_fallback(&self, script: Script) -> &[&'static str] {
        self.script_fallback_ranges
            .get(&script)
            .map_or(&[], |range| &self.lists[range.clone()])
    }
}

pub use platform::PlatformFallback;

#[cfg(not(feature = "warn_on_missing_glyphs"))]
use log::debug as missing_warn;
#[cfg(feature = "warn_on_missing_glyphs")]
use log::warn as missing_warn;

// Match on lowest font_weight_diff, then script_non_matches, then font_weight
// Default font gets None for both `weight_offset` and `script_non_matches`, and thus, it is
// always the first to be popped from the set.
#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
#[allow(dead_code)]
pub struct MonospaceFallbackInfo {
    font_weight_diff: Option<u16>,
    codepoint_non_matches: Option<usize>,
    font_weight: u16,
    id: fontdb::ID,
}

/// Unicode Supplementary Private Use Area-B (Plane 16, `U+100000..=U+10FFFD`).
/// Apple's SF Symbols live exclusively in Plane 16; codepoints here are
/// font-specific and must never trigger a system-wide fallback scan across
/// unrelated fonts. BMP PUA (`U+E000..=U+F8FF`) and Plane 15
/// (`U+F0000..=U+FFFFD`) hold Nerd Fonts and Powerline icons and continue to
/// resolve via fallback fonts.
#[inline]
pub(crate) fn is_plane16_pua(c: char) -> bool {
    matches!(c as u32, 0x100000..=0x10FFFD)
}

/// BMP PUA (`U+E000..=U+F8FF`) and Plane 15 (`U+F0000..=U+FFFFD`), used by
/// Nerd Fonts, Powerline and icon fonts that rely on fallback lookup.
#[inline]
pub(crate) fn is_icon_pua(c: char) -> bool {
    matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD)
}

#[inline]
pub(crate) fn pua_cache_key(c: char, attrs: &Attrs<'_>) -> (char, u16, u8, u16, bool) {
    let style = match attrs.style {
        fontdb::Style::Normal => 0,
        fontdb::Style::Italic => 1,
        fontdb::Style::Oblique => 2,
    };
    (
        c,
        attrs.weight.0,
        style,
        attrs.stretch.to_number(),
        attrs.family == Family::Monospace,
    )
}

const PUA_FALLBACK_CACHE_LIMIT: usize = 4096;

#[derive(Debug)]
pub struct FontFallbackIter<'a> {
    font_system: &'a mut FontSystem,
    font_match_keys: &'a [FontMatchKey],
    default_families: &'a [&'a Family<'a>],
    default_i: usize,
    default_font_id: Option<fontdb::ID>,
    is_mono_family: bool,
    scripts: &'a [Script],
    word: &'a str,
    script_i: (usize, usize),
    common_mono_i: usize,
    common_i: usize,
    emoji_i: usize,
    relaxed_script_i: (usize, usize),
    relaxed_common_mono_i: usize,
    relaxed_common_i: usize,
    mono_other_i: usize,
    other_i: usize,
    end: bool,
    yielded: bool,
    ideal_weight: fontdb::Weight,
}

impl<'a> FontFallbackIter<'a> {
    pub fn new(
        font_system: &'a mut FontSystem,
        font_match_keys: &'a [FontMatchKey],
        default_families: &'a [&'a Family<'a>],
        scripts: &'a [Script],
        word: &'a str,
        ideal_weight: fontdb::Weight,
    ) -> Self {
        font_system
            .fallbacks
            .extend(font_system.dyn_fallback.as_ref(), scripts);
        let is_mono_family = default_families
            .iter()
            .any(|family| **family == Family::Monospace);
        Self {
            font_system,
            font_match_keys,
            default_families,
            default_i: 0,
            default_font_id: None,
            is_mono_family,
            scripts,
            word,
            script_i: (0, 0),
            common_mono_i: 0,
            common_i: 0,
            emoji_i: 0,
            relaxed_script_i: (0, 0),
            relaxed_common_mono_i: 0,
            relaxed_common_i: 0,
            mono_other_i: 0,
            other_i: 0,
            end: false,
            yielded: false,
            ideal_weight,
        }
    }

    pub fn check_missing(&self, word: &str) {
        let defer_prop_common = self.is_mono_family && self.scripts.contains(&Script::Braille);
        if self.end {
            missing_warn!(
                "Failed to find any fallback for {:?} locale '{}': '{}'",
                self.scripts,
                self.font_system.locale(),
                word
            );
        } else if self.other_i > 0 {
            missing_warn!(
                "Failed to find preset fallback for {:?} locale '{}', used '{}': '{}'",
                self.scripts,
                self.font_system.locale(),
                self.face_name(self.font_match_keys[self.other_i - 1].id),
                word
            );
        } else if self.mono_other_i > 0
            && !(defer_prop_common && (self.common_i > 0 || self.relaxed_common_i > 0))
        {
            missing_warn!(
                "Failed to find preset fallback for {:?} locale '{}', used '{}': '{}'",
                self.scripts,
                self.font_system.locale(),
                self.face_name(self.font_match_keys[self.mono_other_i - 1].id),
                word
            );
        } else if !self.scripts.is_empty()
            && (self.common_i > 0
                || self.common_mono_i > 0
                || self.relaxed_common_i > 0
                || self.relaxed_common_mono_i > 0)
        {
            let idx = self
                .relaxed_common_i
                .max(self.relaxed_common_mono_i)
                .max(self.common_i)
                .max(self.common_mono_i)
                - 1;
            if let Some(family) = self.font_system.fallbacks.common_fallback().get(idx) {
                missing_warn!(
                    "Failed to find script fallback for {:?} locale '{}', used '{}': '{}'",
                    self.scripts,
                    self.font_system.locale(),
                    family,
                    word
                );
            }
        }
    }

    pub(crate) fn is_exhausted(&self) -> bool {
        self.end
    }

    pub(crate) fn pua_cached(&self, key: (char, u16, u8, u16, bool)) -> Option<Option<fontdb::ID>> {
        self.font_system.pua_fallback_cache.get(&key).copied()
    }

    pub(crate) fn pua_cache_insert_if_vacant(
        &mut self,
        key: (char, u16, u8, u16, bool),
        val: Option<fontdb::ID>,
    ) {
        if self.font_system.pua_fallback_cache.len() >= PUA_FALLBACK_CACHE_LIMIT {
            self.font_system.pua_fallback_cache.clear();
        }
        self.font_system
            .pua_fallback_cache
            .entry(key)
            .or_insert(val);
    }

    pub(crate) fn get_font(&mut self, id: fontdb::ID) -> Option<Arc<Font>> {
        self.font_system.get_font(id, self.ideal_weight)
    }

    pub fn face_name(&self, id: fontdb::ID) -> &str {
        self.font_system
            .db()
            .face(id)
            .map_or("invalid font id", |face| {
                if let Some((name, _)) = face.families.first() {
                    name
                } else {
                    &face.post_script_name
                }
            })
    }

    pub fn shape_caches(&mut self) -> &mut ShapeBuffer {
        &mut self.font_system.shape_buffer
    }

    fn face_contains_family(&self, id: fontdb::ID, family_name: &str) -> bool {
        self.font_system
            .db()
            .face(id)
            .is_some_and(|face| face.families.iter().any(|(name, _)| name == family_name))
    }

    /// Exact or variable weight match for `family_name` (Pass 1, identical to
    /// stock `cosmic-text`).
    fn match_exact_family_key(&self, family_name: &str) -> Option<&FontMatchKey> {
        self.font_match_keys
            .iter()
            .filter(|m_key| m_key.font_weight_diff == 0 || m_key.variable_weight_match)
            .find(|m_key| self.face_contains_family(m_key.id, family_name))
    }

    /// Best match for `family_name`: exact or variable weight first, then the
    /// closest weight with matching style (e.g. static weight-400/700 fallback
    /// fonts such as DejaVu Sans when shaping Medium/Semibold text), then any
    /// remaining face of that family.
    fn match_family_key(&self, family_name: &str) -> Option<&FontMatchKey> {
        self.match_exact_family_key(family_name)
            .or_else(|| {
                self.font_match_keys
                    .iter()
                    .filter(|m_key| m_key.font_style_diff == 0)
                    .find(|m_key| self.face_contains_family(m_key.id, family_name))
            })
            .or_else(|| {
                self.font_match_keys
                    .iter()
                    .find(|m_key| self.face_contains_family(m_key.id, family_name))
            })
    }

    fn default_font_match_key(&self) -> Option<&FontMatchKey> {
        let default_family = self.default_families[self.default_i - 1];
        let default_family_name = self.font_system.db().family_name(default_family);
        self.match_family_key(default_family_name)
    }

    fn next_item(&mut self, fallbacks: &Fallbacks) -> Option<<Self as Iterator>::Item> {
        // Yield the requested default family directly without eagerly scanning
        // other monospace faces in `db`. This keeps fallback order and opened
        // font count identical whether `monospace_fallback` is enabled or not.
        while self.default_i < self.default_families.len() {
            self.default_i += 1;
            match self.default_font_match_key().copied() {
                None => {
                    missing_warn!(
                        "No default font match for {:?} at weight {}",
                        self.default_families[self.default_i - 1],
                        self.ideal_weight.0,
                    );
                }
                Some(m_key) => {
                    if let Some(font) = self.font_system.get_font(m_key.id, self.ideal_weight) {
                        if self.default_font_id.is_none() {
                            self.default_font_id = Some(m_key.id);
                        }
                        return Some(font);
                    }
                }
            }
        }

        // Pass 1: exact or variable weight matches in script_fallback and
        // common_fallback, preserving stock cosmic-text priority for exact
        // weights (e.g. Noto Sans Mono/Symbols 500 over DejaVu Sans 400).
        while self.script_i.0 < self.scripts.len() {
            let script = self.scripts[self.script_i.0];

            let script_families = fallbacks.script_fallback(script);

            while self.script_i.1 < script_families.len() {
                let script_family = script_families[self.script_i.1];
                self.script_i.1 += 1;
                if let Some(id) = self.match_exact_family_key(script_family).map(|k| k.id) {
                    if Some(id) != self.default_font_id {
                        if let Some(font) = self.font_system.get_font(id, self.ideal_weight) {
                            return Some(font);
                        }
                    }
                }
                log::debug!(
                    "failed to find exact-weight family '{}' for script {:?} and locale '{}'",
                    script_family,
                    script,
                    self.font_system.locale(),
                );
            }

            self.script_i.0 += 1;
            self.script_i.1 = 0;
        }

        let common_families = fallbacks.common_fallback();
        // In `Family::Monospace`, keep Braille cells aligned by scanning
        // monospace faces lazily before falling back to proportional `DejaVu Sans`.
        let defer_prop_common = self.is_mono_family && self.scripts.contains(&Script::Braille);

        // Pass 1b (mono): for `Family::Monospace`, try monospace families in
        // `common_fallback` before proportional ones.
        if self.is_mono_family {
            while self.common_mono_i < common_families.len() {
                let common_family = common_families[self.common_mono_i];
                self.common_mono_i += 1;
                if let Some(id) = self.match_exact_family_key(common_family).map(|k| k.id) {
                    if Some(id) != self.default_font_id && self.font_system.is_monospace(id) {
                        if let Some(font) = self.font_system.get_font(id, self.ideal_weight) {
                            return Some(font);
                        }
                    }
                }
            }
        }

        if !defer_prop_common {
            while self.common_i < common_families.len() {
                let common_family = common_families[self.common_i];
                self.common_i += 1;
                if let Some(id) = self.match_exact_family_key(common_family).map(|k| k.id) {
                    if Some(id) != self.default_font_id
                        && !(self.is_mono_family && self.font_system.is_monospace(id))
                    {
                        if let Some(font) = self.font_system.get_font(id, self.ideal_weight) {
                            return Some(font);
                        }
                    }
                }
                log::debug!("failed to find exact-weight family '{common_family}'");
            }
        }

        // Never scan emoji or system fonts for Plane 16 PUA codepoints
        // (SF Symbols) once a primary font has been yielded.
        if self.yielded
            && !self.word.is_empty()
            && self.word.chars().all(is_plane16_pua)
        {
            self.end = true;
            return None;
        }

        let forbidden_families = fallbacks.forbidden_fallback();

        // Pass 2a: emoji faces (`not_emoji == false`) sort at the front of
        // `font_match_keys` (right after index 0 if `db.query` moved a face
        // there). Trying them before relaxed-weight named fallbacks preserves
        // color emoji selection at weights 500/600 instead of falling back to
        // monochrome glyphs in static weight-400/700 DejaVu Sans.
        while self.emoji_i < self.font_match_keys.len() {
            let m_key = self.font_match_keys[self.emoji_i];
            self.emoji_i += 1;
            if !m_key.not_emoji {
                if Some(m_key.id) != self.default_font_id
                    && forbidden_families
                        .iter()
                        .all(|family_name| !self.face_contains_family(m_key.id, family_name))
                {
                    if let Some(font) = self.font_system.get_font(m_key.id, self.ideal_weight) {
                        return Some(font);
                    }
                }
            } else if self.emoji_i > 1 {
                self.emoji_i = self.font_match_keys.len();
                break;
            }
        }

        // Pass 2b: relaxed-weight matches in script_fallback and
        // common_fallback before falling back to a full system scan.
        while self.relaxed_script_i.0 < self.scripts.len() {
            let script = self.scripts[self.relaxed_script_i.0];
            let script_families = fallbacks.script_fallback(script);

            while self.relaxed_script_i.1 < script_families.len() {
                let script_family = script_families[self.relaxed_script_i.1];
                self.relaxed_script_i.1 += 1;
                if self.match_exact_family_key(script_family).is_none() {
                    if let Some(m_key) = self.match_family_key(script_family) {
                        if m_key.not_emoji && Some(m_key.id) != self.default_font_id {
                            let id = m_key.id;
                            if let Some(font) = self.font_system.get_font(id, self.ideal_weight) {
                                return Some(font);
                            }
                        }
                    }
                }
            }

            self.relaxed_script_i.0 += 1;
            self.relaxed_script_i.1 = 0;
        }

        if self.is_mono_family {
            while self.relaxed_common_mono_i < common_families.len() {
                let common_family = common_families[self.relaxed_common_mono_i];
                self.relaxed_common_mono_i += 1;
                if self.match_exact_family_key(common_family).is_none() {
                    if let Some(m_key) = self.match_family_key(common_family) {
                        if m_key.not_emoji
                            && Some(m_key.id) != self.default_font_id
                            && self.font_system.is_monospace(m_key.id)
                        {
                            let id = m_key.id;
                            if let Some(font) = self.font_system.get_font(id, self.ideal_weight) {
                                return Some(font);
                            }
                        }
                    }
                }
            }
        }

        if !defer_prop_common {
            while self.relaxed_common_i < common_families.len() {
                let common_family = common_families[self.relaxed_common_i];
                self.relaxed_common_i += 1;
                if self.match_exact_family_key(common_family).is_none() {
                    if let Some(m_key) = self.match_family_key(common_family) {
                        if m_key.not_emoji
                            && Some(m_key.id) != self.default_font_id
                            && !(self.is_mono_family && self.font_system.is_monospace(m_key.id))
                        {
                            let id = m_key.id;
                            if let Some(font) = self.font_system.get_font(id, self.ideal_weight) {
                                return Some(font);
                            }
                        }
                    }
                }
            }
        }

        // Pass 3a: for `Family::Monospace`, lazily try remaining monospace
        // faces in `font_match_keys` order before proportional system faces.
        // Faces are opened one by one only until `shape_run` resolves all
        // missing glyphs.
        if self.is_mono_family {
            while self.mono_other_i < self.font_match_keys.len() {
                let m_key = self.font_match_keys[self.mono_other_i];
                self.mono_other_i += 1;
                if !m_key.not_emoji
                    || Some(m_key.id) == self.default_font_id
                    || !self.font_system.is_monospace(m_key.id)
                {
                    continue;
                }
                if forbidden_families
                    .iter()
                    .all(|family_name| !self.face_contains_family(m_key.id, family_name))
                {
                    if let Some(font) = self.font_system.get_font(m_key.id, self.ideal_weight) {
                        return Some(font);
                    }
                }
            }
        }

        // If `Family::Monospace` deferred proportional `common_fallback` for
        // Braille and no monospace face covered it, check those named families
        // now before scanning arbitrary system faces.
        if defer_prop_common {
            while self.common_i < common_families.len() {
                let common_family = common_families[self.common_i];
                self.common_i += 1;
                if let Some(id) = self.match_exact_family_key(common_family).map(|k| k.id) {
                    if Some(id) != self.default_font_id && !self.font_system.is_monospace(id) {
                        if let Some(font) = self.font_system.get_font(id, self.ideal_weight) {
                            return Some(font);
                        }
                    }
                }
            }
            while self.relaxed_common_i < common_families.len() {
                let common_family = common_families[self.relaxed_common_i];
                self.relaxed_common_i += 1;
                if self.match_exact_family_key(common_family).is_none() {
                    if let Some(m_key) = self.match_family_key(common_family) {
                        if m_key.not_emoji
                            && Some(m_key.id) != self.default_font_id
                            && !self.font_system.is_monospace(m_key.id)
                        {
                            let id = m_key.id;
                            if let Some(font) = self.font_system.get_font(id, self.ideal_weight) {
                                return Some(font);
                            }
                        }
                    }
                }
            }
        }

        //TODO: do we need to do this?
        //TODO: do not evaluate fonts more than once!
        while self.other_i < self.font_match_keys.len() {
            let m_key = self.font_match_keys[self.other_i];
            self.other_i += 1;
            if !m_key.not_emoji
                || Some(m_key.id) == self.default_font_id
                || (self.is_mono_family && self.font_system.is_monospace(m_key.id))
            {
                continue;
            }
            if forbidden_families
                .iter()
                .all(|family_name| !self.face_contains_family(m_key.id, family_name))
            {
                if let Some(font) = self.font_system.get_font(m_key.id, self.ideal_weight) {
                    return Some(font);
                }
            }
        }

        self.end = true;
        None
    }
}

impl Iterator for FontFallbackIter<'_> {
    type Item = Arc<Font>;
    fn next(&mut self) -> Option<Self::Item> {
        let mut fallbacks = mem::take(&mut self.font_system.fallbacks);
        let item = self.next_item(&fallbacks);
        mem::swap(&mut fallbacks, &mut self.font_system.fallbacks);
        if item.is_some() {
            self.yielded = true;
        }
        item
    }
}
