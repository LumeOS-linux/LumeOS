//! What the log says of a token changed live is what the code does: which
//! popups' colours are not the palette's, and which apps take a constant.

mod source;

use std::collections::BTreeSet;

use cosmic::iced::Color;
use lume_tokens::live::{kept, paths, tried};
use lume_ui::palette::Palette;
use source::{Source, rust_files, workspace};

const GLASS: &str = "in the popups of the glass material";
const APPS: &str = "in Settings, the Calculator and the Editor";

#[test]
fn the_popups_of_the_glass_material_keep_what_the_log_says() {
    let looks = |tuning: &str| {
        let set = tried(tuning).unwrap_or_else(|e| panic!("{tuning}: {e}")).set;
        // Everything a popup draws, on both tones, the card's frame too.
        [true, false].map(|dark| {
            // Without a choice in Settings.
            let lume_tokens::Paint::Color { opaque: a, .. } = set.palette.accent.get(dark) else { panic!() };
            let accent = Color::from_rgb(a.r, a.g, a.b);
            let p = Palette::of(&set, dark, accent, 0.8, true);
            let mut glass = p;
            glass.popup_opacity = Some(0.55);
            (p, format!("{:?}", glass.popup_look(if dark { 1.0 } else { 0.0 })))
        })
    };
    let built = looks("");
    for path in paths().iter().filter(|p| p.starts_with("palette.")) {
        let (table, name) = path.rsplit_once('.').unwrap();
        let value = if name == "rim" { "{ dark = 0.77, light = 0.77 }" } else { "{ dark = \"#13579B\", light = \"#13579B\" }" };
        let now = looks(&format!("[tokens.{table}]\n{name} = {value}\n"));
        let glass_follows = (0..2).any(|i| now[i].1 != built[i].1);
        // `popup` is another surface's (PopupSurface).
        let says = kept(path).is_some_and(|n| n.contains(GLASS));
        if path == "palette.popup.edge" {
            assert!(!says, "{path}");
            continue;
        }
        assert!((0..2).any(|i| now[i].0 != built[i].0), "{path} changes nothing in the palette");
        assert_eq!(says, !glass_follows, "{path}: the log {} it stays in the popups", if says { "says" } else { "does not say" });
    }
}

#[test]
fn the_apps_that_take_an_ink_built_in_are_the_ones_the_log_names() {
    let root = workspace();
    let mut apps = BTreeSet::new();
    for f in rust_files(&root) {
        let rel = f.strip_prefix(&root).unwrap().to_string_lossy().to_string();
        if rel.starts_with("crates/lume-ui/") {
            continue;
        }
        let code = Source::new(&std::fs::read_to_string(&f).unwrap()).code;
        if ["palette::DARK_FG", "palette::LIGHT_FG", "palette::FRAME_LINE"].iter().any(|c| code.contains(c)) {
            apps.insert(rel.split('/').nth(1).unwrap().to_string());
        }
    }
    assert_eq!(apps.into_iter().collect::<Vec<_>>(), ["lume-calc", "lume-edit", "lume-settings"]);
    for path in paths() {
        assert_eq!(kept(&path).is_some_and(|n| n.contains(APPS)), ["palette.fg", "palette.fg_subtle"].contains(&path.as_str()), "{path}");
    }
}
