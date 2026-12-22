//! settings.json without a word on the look: every value is the token's, and
//! nothing is written there. Alone in its process, for its environment.

use lume_ui::{palette, theme, tokens};

#[test]
fn an_empty_settings_file_means_the_tokens() {
    let dir = std::env::temp_dir().join(format!("lume-no-choice-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lumeos")).unwrap();
    std::fs::create_dir_all(dir.join("cosmic/com.system76.CosmicTheme.Mode/v1")).unwrap();
    // SAFETY: the only test of this process.
    unsafe { std::env::set_var("XDG_CONFIG_HOME", &dir) };
    let file = dir.join("lumeos/settings.json");
    for dark in [true, false] {
        std::fs::write(dir.join("cosmic/com.system76.CosmicTheme.Mode/v1/is_dark"), dark.to_string()).unwrap();
        for text in [None, Some("{}"), Some("{\"accent\":\"\"}"), Some("{ half")] {
            let _ = std::fs::remove_file(&file);
            if let Some(text) = text {
                std::fs::write(&file, text).unwrap();
            }
            let i = theme::read();
            assert_eq!((i.dark, i.accent, i.shell_opacity), (dark, theme::accent(None, dark), tokens::shell::OPACITY), "{text:?}");
            assert_eq!(theme::current().accent, i.accent);
            assert_eq!(palette::popup_opacity_of(theme::settings().as_ref()), Some(palette::POPUP_OPACITY_DEFAULT), "{text:?}");
            assert_eq!(std::fs::read_to_string(&file).ok().as_deref(), text, "left as it was");
        }
        std::fs::write(&file, "{\"accent\":\"#006ECE\"}").unwrap();
        assert_eq!(theme::read().accent, cosmic::iced::Color::from_rgb8(0x00, 0x6E, 0xCE), "a choice wins");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
