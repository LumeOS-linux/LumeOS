//! libcosmic's `theme::glass_menus`, through its public API, from a crate of the workspace: the
//! opacity of the menus on popups follows Shell transparency and Blur like `popup_alpha`, and
//! only for the applications of LumeOS. (libcosmic is not a member of the workspace, so the tests
//! in its own module are not run by `cargo test`.)

use std::{fs, thread, time::Duration};

use cosmic::theme::glass_menus::{is_glass_app, menu_alpha, set_app_id};

/// Writes settings.json and waits past the 250 ms the opacity is kept for.
fn settings(dir: &std::path::Path, json: &str) {
    fs::write(dir.join("lumeos/settings.json"), json).unwrap();
    thread::sleep(Duration::from_millis(320));
}

#[test]
fn menus_follow_the_shell() {
    let dir = std::env::temp_dir().join(format!("lume-glass-menus-{}", std::process::id()));
    fs::create_dir_all(dir.join("lumeos")).unwrap();
    // SAFETY: the only test of this binary, before anything reads the environment.
    unsafe { std::env::set_var("XDG_CONFIG_HOME", &dir) };

    set_app_id("com.system76.CosmicPlayer");
    assert!(!is_glass_app());
    assert_eq!(menu_alpha(), None);

    set_app_id("org.lumeos.Files.Chooser");
    assert!(is_glass_app());
    settings(&dir, r#"{"shell_opacity":0.83,"blur_enabled":true}"#);
    assert_eq!(menu_alpha(), Some(0.83));
    // Like lume_ui::palette::popup_alpha.
    assert_eq!(menu_alpha(), Some(lume_ui::palette::popup_alpha(0.83, true)));

    settings(&dir, r#"{"shell_opacity":0.5,"blur_enabled":true}"#);
    assert_eq!(menu_alpha(), Some(0.68));

    settings(&dir, r#"{"shell_opacity":0.83,"blur_enabled":false}"#);
    assert_eq!(menu_alpha(), Some(1.0));

    // Broken or missing: opaque, as lume-ui reads it.
    settings(&dir, "{");
    assert_eq!(menu_alpha(), Some(1.0));
    fs::remove_file(dir.join("lumeos/settings.json")).unwrap();
    thread::sleep(Duration::from_millis(320));
    assert_eq!(menu_alpha(), Some(1.0));

    set_app_id("dev.lumeos.Lock");
    assert_eq!(menu_alpha(), None);
    let _ = fs::remove_dir_all(dir);
}
