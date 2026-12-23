//! `tokens.toml` as a file: what the build refuses, and what it cannot see.
//! `tests/live.rs` has what is tried out with the program open.

#[path = "../emit.rs"]
#[allow(dead_code)]
mod emit;
#[path = "../src/read.rs"]
#[allow(dead_code)]
mod read;
#[path = "../src/types.rs"]
#[allow(dead_code)]
mod types;

use lume_tokens::values::{STAMP, VISUAL};

const FILE: &str = include_str!("../tokens.toml");

fn generate(text: &str, visual: Option<&str>) -> Result<String, String> {
    read::read(text, visual, None).map(|r| emit::values(&r))
}

#[test]
fn the_constants_are_the_file_s() {
    let rust = generate(FILE, Some(VISUAL)).unwrap();
    assert!(rust.contains(STAMP), "the program was built with other tokens");
    assert!(STAMP.starts_with(&format!("lume-tokens {VISUAL} ")));
    // The set asked for is the one built in, not the file's own in its place.
    let asked = std::env::var("LUME_VISUAL").unwrap_or_default();
    println!("{STAMP}, asked for: {asked:?}");
    if !asked.is_empty() {
        assert_eq!(VISUAL, asked);
    }
}

/// A small file with `lines` in it.
fn small(lines: &str) -> Result<String, String> {
    generate(&format!("visual = \"hoje\"\n{lines}\n[base]\nink = \"#010203\"\n[palette]\nfg = {{ dark = \"ink\", light = \"ink\" }}\n"), None)
}

#[test]
fn a_value_becomes_a_constant_of_its_type() {
    for (line, rust) in [
        ("row_h = 27.0", "pub const ROW_H: f32 = 27.0;"),
        ("icon = 16", "pub const ICON: u16 = 16;"),
        ("pad = [8.0, 14.0]", "pub const PAD: [f32; 2] = [8.0, 14.0];"),
        ("size = { w = 36.0, h = 20.0 }", "pub const SIZE: (f32, f32) = (36.0, 20.0);"),
        ("edge = { dark = 0.3, light = 0.24 }", "pub const EDGE: crate::Pair<f32> = Pair { dark: 0.3, light: 0.24 };"),
        ("fill = \"white\"", "pub const FILL: crate::Color = Color { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };"),
        ("veil = { color = \"black\", alpha = 0.5 }", "pub const VEIL: crate::Color = Color { r: 0.0, g: 0.0, b: 0.0, a: 0.5 };"),
    ] {
        let out = small(line).unwrap();
        assert!(out.contains(rust), "{line} gave\n{out}");
    }
}

#[test]
fn a_wrong_value_stops_the_build_and_says_where() {
    for (line, says) in [
        ("row_h = \"27\"", "row_h: no colour is called `27`"),
        ("fill = \"#12\"", "fill: \"#12\" is no #RRGGBB"),
        ("fill = \"inc\"", "fill: no colour is called `inc`"),
        ("edge = { dark = 0.3 }", "edge: `light` is missing"),
        ("edge = { dark = 0.3, light = 1 }", "edge: dark is a f32 and light a u16"),
        ("veil = { color = \"ink\", alpha = 1.5 }", "veil: an alpha of 1.5"),
        ("veil = { color = \"ink\", alfa = 0.5 }", "veil: `alfa` means nothing here"),
        ("Row = 1.0", "Row: a name is lower case"),
        ("a = 1.0\na = 2.0", "duplicate key"),
        ("row_h = 1e300", "row_h: `row_h` is 1e300, no number to draw with"),
        ("row_h = -1.0", "row_h: a measure of -1.0, out of 0.0 to 1000.0"),
        ("body = { size = 13.0, line = 0.0, weight = \"bold\", emphasized = \"bold\" }", "body: a line of 0.0, out of 4.0 to 200.0"),
    ] {
        let e = small(line).unwrap_err();
        assert!(e.contains(says), "{line} said {e}");
    }
    let with = |base: &str, palette: &str| generate(&format!("visual = \"hoje\"\n[base]\n{base}\n[palette]\n{palette}\n"), None).unwrap_err();
    assert!(with("ink = \"#010203\"", "").contains("base.ink: no token takes it"));
    assert!(with("", "a = { dark = \"b\", light = \"b\" }\nb = { dark = \"a\", light = \"a\" }").contains("itself another colour's name"));
    assert!(with("", "a = { dark = { over = \"sky\", with = \"white\", amount = 0.1 }, light = \"white\" }").contains("palette.a: dark: `over` is"));
    assert!(with("", "panel = { dark = { accent = 1.0 }, light = \"white\" }").contains("palette.panel: this one is a plain colour"));
}

#[test]
fn a_set_only_changes_what_is_there() {
    assert_eq!(generate(FILE, Some("azul")).unwrap_err(), "there is no set called `azul`");
    let set = |lines: &str| generate(&FILE.replacen("\n[nevoa.menu]\n", &format!("\n[nevoa.menu]\n{lines}\n"), 1), None);
    // Wrong in the set that is not in use, and the build stops all the same.
    assert!(set("row_hh = 28.0").unwrap_err().contains("nevoa: menu.row_hh: no token is called this"));
    assert!(set("row_h = 28").unwrap_err().contains("nevoa: menu.row_h: it is a f32, not a u16"));
    assert_eq!(set("row_h = 28.0").unwrap(), generate(FILE, None).unwrap(), "today's stay as they are");
}

#[test]
fn nevoa_takes_its_own_and_today_s_for_the_rest() {
    let (today, nevoa) = (read::read(FILE, Some("hoje"), None).unwrap(), read::read(FILE, Some("nevoa"), None).unwrap());
    assert!(today.values.keys().eq(nevoa.values.keys()));
    let differ: Vec<&str> = today.values.iter().filter(|(k, v)| nevoa.values[*k] != **v).map(|(k, _)| k.as_str()).collect();
    for path in ["palette.danger", "palette.fg", "palette.track_filled", "palette.card.row_hover", "unified.title_dark"] {
        assert!(differ.contains(&path), "{path} is the same in both: {differ:?}");
    }
    assert!(!differ.iter().any(|p| p.starts_with("menu.row_") || p.starts_with("text.style.")), "{differ:?}");
}

#[test]
fn a_comment_changes_no_stamp_and_a_value_does() {
    let stamp = |s: &str| generate(s, None).unwrap().lines().last().unwrap().to_string();
    assert_eq!(stamp(FILE), stamp(&format!("# one more\n{FILE}")));
    let other = FILE.replacen("radius_ctl = 10.0", "radius_ctl = 11.0", 1);
    assert_ne!(other, FILE);
    assert_ne!(stamp(FILE), stamp(&other));
}

/// The hash of `[popup_glass]` in `text`, with `visual` built in.
fn glass_stamp(text: &str, visual: &str) -> String {
    let rust = generate(text, Some(visual)).unwrap();
    let glass = &rust[rust.find("pub mod popup_glass").unwrap()..];
    glass.split("STAMP: &str = \"").nth(1).unwrap()[..16].to_string()
}

/// lume-comp has the same test with the same two. A program of another hash
/// than the compositor's has solid popups.
#[test]
fn the_glass_is_the_one_lume_comp_draws() {
    let stamps = ["hoje", "nevoa"].map(|v| glass_stamp(FILE, v));
    assert_eq!(
        stamps,
        ["61ef4dfd90195b52", "f3bdd2fcedddc83b"],
        "[popup_glass] is another: until lume-comp has the same values, and every program is built again, the popups are \
         solid. If it is meant, change these two here and in lume-comp's test, in the same batch."
    );
}

/// The hash told to lume-comp is of its table alone, and of all of it.
#[test]
fn the_glass_has_a_hash_of_its_own() {
    let stamp = glass_stamp;
    let [today, nevoa] = ["hoje", "nevoa"].map(|v| stamp(FILE, v));
    assert_ne!(today, nevoa);
    assert_eq!(lume_tokens::values::popup_glass::STAMP, if VISUAL == "hoje" { &today } else { &nevoa });
    assert_eq!(stamp(&FILE.replace("\nradius_ctl = 10.0", "\nradius_ctl = 11.0"), "hoje"), today, "another table's");
    for (was, is) in [("\nfloor = 0.52", "\nfloor = 0.53"), ("gray = { dark = 34.0", "gray = { dark = 35.0"), ("\ngrain = 0.03", "\ngrain = 0.04")] {
        assert!(FILE.contains(was), "{was}");
        assert_ne!(stamp(&FILE.replace(was, is), "hoje"), today, "{was}");
    }
}
