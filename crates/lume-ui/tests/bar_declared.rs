//! A window with lume's bar tells the compositor of its glass: an app that
//! forgets has a solid bar beside one of glass, and nothing says why.

mod source;

use std::collections::BTreeMap;

use source::{Source, rust_files, workspace};

const DECLARES: [&str; 2] = ["sidebar::declare(", "sidebar::declare_bar("];
const FOLLOWS: [&str; 2] = ["sidebar::init(", "sidebar::apply("];

/// What of `code`, an app's, is missing for its bar to be of glass.
fn missing(code: &str) -> Option<&'static str> {
    let has = |of: &[&str]| of.iter().any(|call| code.contains(call));
    if !has(&["window::bar("]) {
        None
    } else if !has(&DECLARES) {
        Some("declares no glass (`lume_ui::sidebar::declare_bar`, or `declare` with a sidebar)")
    } else if !has(&FOLLOWS) {
        Some("does not read how clear it is (`lume_ui::sidebar::init` or `apply`)")
    } else {
        None
    }
}

#[test]
fn every_app_with_the_bar_declares_its_glass() {
    let root = workspace();
    let mut apps: BTreeMap<String, String> = BTreeMap::new();
    for file in rust_files(&root) {
        let path = file.strip_prefix(&root).unwrap().to_string_lossy().into_owned();
        let Some(app) = path.strip_prefix("apps/").and_then(|p| p.split('/').next()) else { continue };
        let code = Source::new(&std::fs::read_to_string(&file).unwrap()).code;
        apps.entry(app.to_string()).or_default().push_str(&code);
    }
    assert!(apps.len() > 10, "the apps are found: {}", apps.len());
    let wrong: Vec<String> = apps.iter().filter_map(|(app, code)| Some(format!("{app} {}", missing(code)?))).collect();
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn what_is_missing_is_said() {
    assert_eq!(missing("header_bar()"), None);
    assert!(missing("window::bar(state)").unwrap().contains("declares no glass"));
    assert!(missing("window::bar(state); sidebar::declare_bar(id, true)").unwrap().contains("how clear"));
    assert_eq!(missing("lume_ui::sidebar::init(ID); window::bar(state); lume_ui::sidebar::declare(id, w, on)"), None);
}
