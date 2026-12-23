//! F11 does one thing in an app. libcosmic maximizes the window with it; an
//! app that goes to full screen with it says so, or the window gets both, in
//! any order, and comes back from full screen maximized.

mod source;

use std::collections::BTreeMap;

use source::{Source, rust_files, workspace};

/// Whether `code`, an app's, has the key for its full screen and leaves
/// libcosmic's in place.
fn twice(code: &str) -> bool {
    code.contains("Named::F11") && code.contains("window::set_mode(") && !code.contains("set_f11_maximizes(false)")
}

#[test]
fn an_app_with_its_own_f11_has_only_that_one() {
    let root = workspace();
    let mut apps: BTreeMap<String, String> = BTreeMap::new();
    for file in rust_files(&root) {
        let path = file.strip_prefix(&root).unwrap().to_string_lossy().into_owned();
        let Some(app) = path.strip_prefix("apps/").and_then(|p| p.split('/').next()) else { continue };
        let code = Source::new(&std::fs::read_to_string(&file).unwrap()).code;
        apps.entry(app.to_string()).or_default().push_str(&code);
    }
    assert!(apps.len() > 10, "the apps are found: {}", apps.len());
    // The two there are: with neither, the test would look at nothing.
    for app in ["lume-viewer", "lume-player"] {
        assert!(apps[app].contains("Named::F11") && apps[app].contains("window::set_mode("), "{app} has its own F11");
    }
    let wrong: Vec<&str> = apps.iter().filter(|(_, code)| twice(code)).map(|(app, _)| app.as_str()).collect();
    assert!(wrong.is_empty(), "F11 maximizes and goes to full screen: {}", wrong.join(", "));
}

#[test]
fn the_two_are_told_apart() {
    assert!(twice("named(Named::F11) window::set_mode(id, mode)"));
    assert!(!twice("named(Named::F11) window::set_mode(id, mode) core.set_f11_maximizes(false)"));
    // A key that only goes through, as the Terminal's; and none.
    assert!(!twice("Named::F11"));
    assert!(!twice("window::set_mode(id, mode)"));
    // The Settings: the key's name, and the wallpaper's way to fit.
    assert!(!twice("Named::F11 => \"F11\" wallpapers::set_mode(mode)"));
}
