// SPDX-License-Identifier: GPL-3.0-only

//! lume-lib: the COSMIC Text Editor backend as a library, for lumeos'
//! lume-edit. The binary keeps declaring its own modules from main.rs and is
//! unchanged.
//!
//! Exposed: the editor tab (load/save, syntax, git diff), the text box
//! widget with its line numbers, the config, project tree and project
//! search, and the localizer. Left out: main.rs' app, its menu and key
//! bindings (they are built on the app's `Action` and `Message`).
//!
//! The few crate-root items those files use are provided here: the global
//! caches and the syntax system (statics copied from main.rs, filled by
//! [`init`]), `monospace_attrs` and `icon_cache_get`.

use std::io;
use std::sync::{Mutex, OnceLock};

use cosmic::widget::icon;
use cosmic_text::{Family, SwashCache, SyntaxSystem};

pub use config::{AppTheme, CONFIG_VERSION, Config, ConfigState};
pub mod config;
pub mod git;
use icon_cache::IconCache;
pub mod icon_cache;
use line_number::LineNumberCache;
pub mod line_number;
pub mod localize;
pub mod project;
pub mod search;
pub mod tab;
pub mod text_box;
pub mod write;

pub static ICON_CACHE: OnceLock<Mutex<IconCache>> = OnceLock::new();
pub static LINE_NUMBER_CACHE: OnceLock<Mutex<LineNumberCache>> = OnceLock::new();
pub static SWASH_CACHE: OnceLock<Mutex<SwashCache>> = OnceLock::new();
pub static SYNTAX_SYSTEM: OnceLock<SyntaxSystem> = OnceLock::new();

pub fn icon_cache_get(name: &'static str, size: u16) -> icon::Icon {
    let mut icon_cache = ICON_CACHE.get().unwrap().lock().unwrap();
    icon_cache.get(name, size)
}

/// Creates monospace attributes for text rendering.
pub fn monospace_attrs() -> cosmic_text::Attrs<'static> {
    cosmic_text::Attrs::new().family(Family::Monospace)
}

/// Fills the global caches and the syntax system, as main.rs' `main` does.
/// Call once before any tab or text box is made.
pub fn init() {
    ICON_CACHE.get_or_init(|| Mutex::new(IconCache::new()));
    LINE_NUMBER_CACHE.get_or_init(|| Mutex::new(LineNumberCache::new()));
    SWASH_CACHE.get_or_init(|| Mutex::new(SwashCache::new()));
    SYNTAX_SYSTEM.get_or_init(|| {
        let lazy_theme_set = two_face::theme::LazyThemeSet::from(two_face::theme::extra());
        let mut theme_set = syntect::highlighting::ThemeSet::from(&lazy_theme_set);
        // Hardcoded COSMIC themes
        for (theme_name, theme_data) in &[
            ("COSMIC Dark", cosmic_syntax_theme::COSMIC_DARK_TM_THEME),
            ("COSMIC Light", cosmic_syntax_theme::COSMIC_LIGHT_TM_THEME),
            ("Lume Dark", include_str!("../res/themes/lume-dark.tmTheme")),
            ("Lume Light", include_str!("../res/themes/lume-light.tmTheme")),
        ] {
            let mut cursor = io::Cursor::new(theme_data);
            match syntect::highlighting::ThemeSet::load_from_reader(&mut cursor) {
                Ok(mut theme) => {
                    // Use libcosmic theme for background and gutter
                    theme.settings.background = Some(syntect::highlighting::Color {
                        r: 0,
                        g: 0,
                        b: 0,
                        a: 0,
                    });
                    theme.settings.gutter = Some(syntect::highlighting::Color {
                        r: 0,
                        g: 0,
                        b: 0,
                        a: 0,
                    });
                    theme_set.themes.insert(theme_name.to_string(), theme);
                }
                Err(err) => {
                    eprintln!("failed to load {:?} syntax theme: {}", theme_name, err);
                }
            }
        }
        SyntaxSystem {
            //TODO: store newlines in buffer
            syntax_set: two_face::syntax::extra_no_newlines(),
            theme_set,
        }
    });
}

#[cfg(test)]
mod tests {
    use cosmic::iced::advanced::graphics::text::font_system;
    use cosmic_text::{Cursor, Edit, Scroll};

    use crate::text_box::shape_sized;

    #[test]
    fn a_cursor_set_before_the_first_draw_does_not_scroll_the_text_sideways() {
        crate::init();
        let tab = crate::tab::EditorTab::new(&crate::Config::default());
        let mut editor = tab.editor.lock().unwrap();
        let mut font_system = font_system().write().unwrap();
        let end = editor.insert_at(Cursor::new(0, 0), "one\nand another line", None);
        editor.set_cursor(end);

        // Laid out, and only then drawn.
        shape_sized(&mut editor.borrow_with(font_system.raw()));
        editor.with_buffer_mut(|buffer| buffer.set_size(Some(800.0), Some(600.0)));
        editor.shape_as_needed(font_system.raw(), true);
        assert_eq!(editor.with_buffer(|buffer| buffer.scroll()), Scroll::default());

        // Nor when the cursor goes back to the start, as a restored one may.
        editor.set_cursor(Cursor::new(0, 1));
        shape_sized(&mut editor.borrow_with(font_system.raw()));
        assert_eq!(editor.with_buffer(|buffer| buffer.scroll()), Scroll::default());
    }
}
