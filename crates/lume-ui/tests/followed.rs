//! What the log says of a token changed live is what the code does: which
//! popups' colours are not the palette's, and which apps take a constant.

mod source;

use std::collections::{BTreeMap, BTreeSet};

use cosmic::iced::Color;
use lume_tokens::live::{kept, paths, tried};
use lume_ui::palette::Palette;
use source::{Source, rust_files, workspace};

const GLASS: &str = "in the popups of the glass material";
/// The programs that may keep one, as the log calls them. One that is not
/// here goes by its crate's name, and the test fails until the log says it.
const APPS: [(&str, &str); 3] = [("lume-settings", "Settings"), ("lume-calc", "the Calculator"), ("lume-edit", "the Editor")];

#[test]
fn the_popups_of_the_glass_material_keep_what_the_log_says() {
    // A window's bar is in no popup: its colours count for its own tokens only.
    let bar = Palette::of(&tried("").unwrap().set, true, Color::BLACK, 0.8, true).window;
    let looks = |tuning: &str| {
        let set = tried(tuning).unwrap_or_else(|e| panic!("{tuning}: {e}")).set;
        // Everything a popup draws, on both tones, the card's frame too.
        [(true, false), (false, false), (true, true), (false, true)].map(|(dark, chosen)| {
            // Without a choice in Settings, and with one.
            let lume_tokens::Paint::Color { opaque: a, .. } = set.palette.accent.get(dark) else { panic!() };
            let accent = if chosen { Color::from_rgb8(0x33, 0x74, 0xEE) } else { Color::from_rgb(a.r, a.g, a.b) };
            let p = Palette::of(&set, dark, accent, 0.8, true);
            let mut glass = p;
            glass.popup_opacity = Some(0.55);
            let mut look = glass.popup_look_of(&set, if dark { 1.0 } else { 0.0 });
            if !tuning.contains("[tokens.palette.window]") {
                look.window = bar;
            }
            (p, format!("{look:?}"))
        })
    };
    let (built, with_bar) = (looks(""), looks("[tokens.palette.window]"));
    for path in paths().iter().filter(|p| p.starts_with("palette.")) {
        let (table, name) = path.rsplit_once('.').unwrap();
        let value = match name {
            "rim" => "{ dark = 0.77, light = 0.77 }",
            // One that reads on both accents: it gives way to another if not.
            "on_accent" => "{ dark = \"#000000\", light = \"#000000\" }",
            _ => "{ dark = \"#13579B\", light = \"#13579B\" }",
        };
        let now = looks(&format!("[tokens.{table}]\n{name} = {value}\n"));
        let glass_follows = (0..4).any(|i| now[i].1 != if table == "palette.window" { &with_bar } else { &built }[i].1);
        // `popup` is another surface's (PopupSurface).
        let says = kept(path).is_some_and(|n| n.contains(GLASS));
        if path == "palette.popup.edge" {
            assert!(!says, "{path}");
            continue;
        }
        assert!((0..4).any(|i| now[i].0 != built[i].0), "{path} changes nothing in the palette");
        assert_eq!(says, !glass_follows, "{path}: the log {} it stays in the popups", if says { "says" } else { "does not say" });
    }
}

/// `code` has the word `name`, with a path before it or without.
fn says(code: &str, name: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || c == '_';
    code.match_indices(name).any(|(at, _)| !code[..at].ends_with(part) && !code[at + name.len()..].starts_with(part))
}

/// The constants of `palette.rs` that are a token of `[palette]` as built,
/// each with its token: `DARK_FG`, `palette.fg`. One made of another of them
/// too.
fn built_in(palette: &str) -> BTreeMap<String, String> {
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    for item in palette.split("const ").skip(1) {
        let Some((name, value)) = item.split(';').next().and_then(|i| i.split_once(':')) else { continue };
        let token = if let Some((before, path)) = value.split_once("values::") {
            if before.ends_with("lume_tokens::") {
                // Another table's, never followed.
                continue;
            }
            let path: String = path.chars().take_while(|c| c.is_alphanumeric() || matches!(c, '_' | ':')).collect();
            format!("palette.{}", path.replace("::", ".").to_lowercase())
        } else if let Some((_, token)) = found.iter().find(|(known, _)| says(value, known)) {
            String::clone(token)
        } else {
            continue;
        };
        found.insert(name.trim().to_string(), token);
    }
    found
}

#[test]
fn a_new_constant_is_found_however_it_is_imported() {
    let found = built_in(
        "pub const DARK_FG: Color = plain(values::FG.dark);\npub const LINK_DARK: Color =\n    plain(values::LINK.dark);\n\
         pub const LINE: Color = plain(values::frame::LINE.dark);\npub const URL: Color = LINK_DARK;\n\
         pub const OPACITY: f32 = lume_tokens::values::popup_glass::OPACITY;\npub const MAX: u8 = 10;\n",
    );
    let found: Vec<_> = found.iter().map(|(name, token)| (name.as_str(), token.as_str())).collect();
    let want = [("DARK_FG", "palette.fg"), ("LINE", "palette.frame.line"), ("LINK_DARK", "palette.link"), ("URL", "palette.link")];
    assert_eq!(found, want);
    assert!(says("use lume_ui::palette::{DARK_FG, LINK_DARK};", "LINK_DARK") && says("palette::DARK_FG", "DARK_FG"));
    assert!(!says("palette::DARK_FG_SUBTLE", "DARK_FG"));
}

#[test]
fn the_apps_that_take_an_ink_built_in_are_the_ones_the_log_names() {
    let root = workspace();
    let read = |f: &std::path::Path| Source::new(&std::fs::read_to_string(f).unwrap()).code;
    let own = root.join("crates/lume-ui/src/palette.rs");
    let constants = built_in(&read(&own));
    assert!(constants.contains_key("DARK_FG") && constants.contains_key("FRAME_LINE_DARK"), "{constants:?}");
    let mut kept_by: BTreeMap<&str, BTreeSet<String>> = BTreeMap::new();
    for f in rust_files(&root).into_iter().filter(|f| *f != own) {
        let code = read(&f);
        let program = f.strip_prefix(&root).unwrap().iter().nth(1).unwrap().to_string_lossy().to_string();
        for (_, token) in constants.iter().filter(|(name, _)| says(&code, name)) {
            kept_by.entry(token).or_default().insert(program.clone());
        }
    }
    for path in paths() {
        let note = kept(&path).unwrap_or_default();
        let named: BTreeSet<String> = APPS.iter().filter(|(_, name)| note.contains(name)).map(|(program, _)| program.to_string()).collect();
        assert_eq!(kept_by.get(path.as_str()).cloned().unwrap_or_default(), named, "{path}: who keeps it, and who the log names");
    }
}

/// The segmented control of before `shell::segmented` takes constants: the
/// log says so of each one it takes, while a program still has it.
#[test]
fn the_old_segmented_control_is_named_while_a_program_has_it() {
    const TERMINAL: &str = "in the Terminal";
    let root = workspace();
    let read = |f: &std::path::Path| Source::new(&std::fs::read_to_string(f).unwrap()).code;
    let who: BTreeSet<String> = rust_files(&root)
        .into_iter()
        .filter(|f| read(f).contains("lume_ui::segmented("))
        .map(|f| f.strip_prefix(&root).unwrap().iter().nth(1).unwrap().to_string_lossy().to_string())
        .collect();
    assert!(who.iter().all(|w| w == "lume-term"), "the log names only the Terminal: {who:?}");
    let code = read(&root.join("crates/lume-ui/src/lib.rs"));
    let taken: BTreeSet<String> = code
        .split("tokens::segmented::")
        .skip(1)
        .map(|rest| rest.chars().take_while(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == '_').collect::<String>())
        .map(|name| format!("segmented.{}", name.to_lowercase()))
        .collect();
    let named: BTreeSet<String> = paths().into_iter().filter(|p| kept(p).is_some_and(|n| n.contains(TERMINAL))).collect();
    assert_eq!(named, if who.is_empty() { BTreeSet::new() } else { taken });
}
