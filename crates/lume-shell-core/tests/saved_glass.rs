//! What is saved in settings.json is what is drawn: another look brings
//! other defaults, never another choice.

use lume_settings_core::store::Store;
use lume_shell_core::dock::DockConfig;
use lume_shell_core::island_glass::IslandGlassConfig;
use lume_shell_core::popup_glass::PopupGlassConfig;

const SAVED: &str = r#"{
    "dock_transparency": 0.5, "dock_blur_strength": 4,
    "island_transparency": 0.74, "island_blur_strength": 8,
    "popup_transparency": 0.88, "popup_blur_strength": 7, "spotlight_blur_strength": 9
}"#;

#[test]
fn a_saved_opacity_wins_over_the_looks() {
    let dir = std::env::temp_dir().join(format!("lume-saved-glass-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("settings.json");
    let read = |json: &str| {
        std::fs::write(&path, json).unwrap();
        let store = Store::open(&path);
        let (d, i, p) = (DockConfig::from_store(&store), IslandGlassConfig::from_store(&store), PopupGlassConfig::from_store(&store));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), json, "read, and left as it was");
        (
            (d.transparency, d.blur_strength),
            (i.transparency, i.blur_strength),
            (p.transparency, p.blur_strength, p.spotlight_blur_strength),
        )
    };
    assert_eq!(read(SAVED), ((0.5, 4), (0.74, 8), (Some(0.88), 7, 9)));

    // One that was never chosen is the look's, whatever is saved beside it.
    use lume_tokens::values;
    let ((dock, dock_blur), island, (popups, ..)) = read(r#"{"dock_transparency": 0.5, "island_blur_strength": 8}"#);
    assert_eq!((dock, u32::from(dock_blur)), (0.5, values::dock::BLUR as u32));
    assert_eq!(island, (values::island::OPACITY, 8));
    assert_eq!(popups, Some(values::popup_glass::OPACITY));
    std::fs::remove_dir_all(&dir).unwrap();
}
