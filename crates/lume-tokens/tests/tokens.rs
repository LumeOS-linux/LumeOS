//! `tokens.toml` as a file: what the build refuses, and what it cannot see.

#[path = "../generate.rs"]
mod generate;

use generate::generate;

const FILE: &str = include_str!("../tokens.toml");

#[test]
fn the_constants_are_the_file_s() {
    let rust = generate(FILE, option_env!("LUME_VISUAL").filter(|v| !v.is_empty())).unwrap();
    assert!(rust.contains(lume_tokens::values::STAMP), "the program was built with other tokens");
    assert!(lume_tokens::values::STAMP.starts_with("lume-tokens "));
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
        ("edge = { dark = 0.3, light = 0.24 }", "pub const EDGE: Pair<f32> = Pair { dark: 0.3, light: 0.24 };"),
        ("fill = \"white\"", "pub const FILL: Color = Color::new(1.0, 1.0, 1.0, 1.0);"),
        ("veil = { color = \"black\", alpha = 0.5 }", "pub const VEIL: Color = Color::new(0.0, 0.0, 0.0, 0.5);"),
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
    ] {
        let e = small(line).unwrap_err();
        assert!(e.contains(says), "{line} said {e}");
    }
    let with = |base: &str, palette: &str| generate(&format!("visual = \"hoje\"\n[base]\n{base}\n[palette]\n{palette}\n"), None).unwrap_err();
    assert!(with("ink = \"#010203\"", "").contains("base.ink: no token takes it"));
    assert!(with("", "a = { dark = \"b\", light = \"b\" }\nb = { dark = \"a\", light = \"a\" }").contains("itself another colour's name"));
    assert!(with("", "a = { dark = { over = \"sky\", with = \"white\", amount = 0.1 }, light = \"white\" }").contains("palette.a: dark: `over` is"));
}

#[test]
fn a_set_that_is_not_there_stops_the_build() {
    assert_eq!(generate(FILE, Some("azul")).unwrap_err(), "there is no set called `azul`");
}

#[test]
fn a_comment_changes_no_stamp_and_a_value_does() {
    let stamp = |s: &str| generate(s, None).unwrap().lines().last().unwrap().to_string();
    assert_eq!(stamp(FILE), stamp(&format!("# one more\n{FILE}")));
    let other = FILE.replacen("radius_ctl = 10.0", "radius_ctl = 11.0", 1);
    assert_ne!(other, FILE);
    assert_ne!(stamp(FILE), stamp(&other));
}
