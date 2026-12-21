//! The page language, by the rule the rest of LumeOS already follows
//! (`power.rs`, lume-desktop): the first of LC_ALL, LC_MESSAGES and LANG
//! that is set decides, and Portuguese is any `pt*` locale. English
//! otherwise (the gr08 runs en_GB: the Settings are English there).

use std::sync::LazyLock;

static PT: LazyLock<bool> = LazyLock::new(|| {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        .is_some_and(|l| l.starts_with("pt"))
});

/// The harness's pictures pick a language whatever the build machine runs
/// (0: by the rule, 1: Portuguese, 2: English).
#[cfg(test)]
pub static FORCE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

pub fn pt() -> bool {
    #[cfg(test)]
    match FORCE.load(std::sync::atomic::Ordering::Relaxed) {
        1 => return true,
        2 => return false,
        _ => {}
    }
    *PT
}

pub fn tr(pt: &'static str, en: &'static str) -> &'static str {
    if self::pt() { pt } else { en }
}
