//! The page language, by the rule the rest of LumeOS already follows
//! (`power.rs`, lume-desktop): the first of LC_ALL, LC_MESSAGES and LANG
//! that is set decides, and Portuguese is any `pt*` locale.

use std::sync::LazyLock;

static PT: LazyLock<bool> = LazyLock::new(|| {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|s| !s.is_empty()))
        .is_some_and(|l| l.starts_with("pt"))
});

pub fn pt() -> bool {
    *PT
}

pub fn tr(pt: &'static str, en: &'static str) -> &'static str {
    if *PT { pt } else { en }
}
