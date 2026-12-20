#[cfg(not(feature = "std"))]
use alloc::{string::String, vec::Vec};
use core::ops::Range;

use crate::{AttrsOwned, HashMap, ShapeGlyph};

/// Key for caching shape runs.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ShapeRunKey {
    pub text: String,
    pub default_attrs: AttrsOwned,
    pub attrs_spans: Vec<(Range<usize>, AttrsOwned)>,
}

/// Maximum number of cached shaped runs before evicting the oldest entries.
const MAX_ENTRIES: usize = 4096;

/// A helper structure for caching shape runs.
#[derive(Clone, Default)]
pub struct ShapeRunCache {
    age: u64,
    use_clock: u64,
    cache: HashMap<ShapeRunKey, (u64, u64, Vec<ShapeGlyph>)>,
}

impl ShapeRunCache {
    /// Get cache item, updating age if found
    pub fn get(&mut self, key: &ShapeRunKey) -> Option<&Vec<ShapeGlyph>> {
        let use_clock = &mut self.use_clock;
        let current_age = self.age;
        self.cache.get_mut(key).map(|(age, last_used, glyphs)| {
            *use_clock += 1;
            *age = current_age;
            *last_used = *use_clock;
            &*glyphs
        })
    }

    /// Insert cache item with current age
    pub fn insert(&mut self, key: ShapeRunKey, glyphs: Vec<ShapeGlyph>) {
        self.use_clock += 1;
        self.cache.insert(key, (self.age, self.use_clock, glyphs));
        if self.cache.len() > MAX_ENTRIES {
            self.evict_oldest(MAX_ENTRIES / 2);
        }
    }

    /// Remove anything in the cache with an age older than `keep_ages`
    pub fn trim(&mut self, keep_ages: u64) {
        self.cache
            .retain(|_key, (age, _last_used, _glyphs)| *age + keep_ages >= self.age);
        // Increase age
        self.age += 1;
    }

    fn evict_oldest(&mut self, target_len: usize) {
        if self.cache.len() <= target_len {
            return;
        }
        let mut stamps: Vec<(u64, u64)> = self
            .cache
            .values()
            .map(|(age, last_used, _)| (*age, *last_used))
            .collect();
        let drop_count = stamps.len().saturating_sub(target_len);
        let (_, &mut cutoff, _) = stamps.select_nth_unstable(drop_count);
        self.cache
            .retain(|_key, (age, last_used, _glyphs)| (*age, *last_used) >= cutoff);
    }
}

impl core::fmt::Debug for ShapeRunCache {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_tuple("ShapeRunCache").finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Attrs;
    #[cfg(not(feature = "std"))]
    use alloc::format;

    fn key(i: usize) -> ShapeRunKey {
        ShapeRunKey {
            text: format!("word-{i}"),
            default_attrs: AttrsOwned::new(&Attrs::new()),
            attrs_spans: Vec::new(),
        }
    }

    #[test]
    fn insert_caps_cache_at_4096_and_keeps_recently_used() {
        let mut cache = ShapeRunCache::default();
        let hot = key(0);
        cache.insert(hot.clone(), Vec::new());

        for i in 1..MAX_ENTRIES {
            cache.insert(key(i), Vec::new());
        }
        assert_eq!(cache.cache.len(), MAX_ENTRIES);

        // Refresh key 0 right before exceeding MAX_ENTRIES.
        assert!(cache.get(&hot).is_some());

        // Inserting more distinct words triggers age/recency eviction without calling trim().
        for i in MAX_ENTRIES..(MAX_ENTRIES + 500) {
            cache.insert(key(i), Vec::new());
            assert!(
                cache.cache.len() <= MAX_ENTRIES,
                "cache exceeded {MAX_ENTRIES}: {}",
                cache.cache.len()
            );
        }

        assert!(
            cache.get(&hot).is_some(),
            "recently accessed entry must survive eviction"
        );
        assert!(
            cache.get(&key(1)).is_none(),
            "oldest untouched entry must be evicted"
        );
    }
}
