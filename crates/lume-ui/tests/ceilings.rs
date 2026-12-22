//! The values written by hand only go down: every colour, radius, letter and
//! shadow outside the tokens is counted, by crate, against the ceilings of
//! `tests/ceilings/<crate>.toml` (a crate without its file has none to spare).
//!
//! Above the ceiling fails. Below it only says so, so that two branches of
//! the same crate never fight over the number: whoever merges lowers it, with
//! `cargo test -p lume-ui --test ceilings -- --ignored --nocapture lower_the_ceilings`
//! (it only lowers). A branch opened before this test came to main may raise
//! its crate's once, by hand, in the merge's commit, with the count and why.
//! To read the whole list:
//! `cargo test -p lume-ui --test ceilings -- --nocapture`.
//!
//! What counts, once each:
//! - color: a constructor whose channels are numbers (`Color::from_rgb8(..)`,
//!   `Srgb::new(..)`, `Color { r: 1.0, .. }`), white and black, an opacity
//!   chosen by hand (`Color { a: 0.4, ..ink }`, `over(base, ink, 0.1)`, a
//!   `fn` that returns a colour called with a number), a part over 255, an
//!   array of hex bytes, and `#rrggbb` or `rgb(..)` inside a string;
//! - radius: a number given to something named a radius or a corner;
//! - letter: what `text_tokens` lists, and the sizes of the canvas's texts,
//!   of the inputs and of the SVGs' texts;
//! - shadow: a `Shadow { .. }` or a `blur_radius` with a number in it.
//!
//! A number counts where it is written, also behind a `const` or a `let`
//! whose name says nothing. Not counted: zero, a pill's end (500 and up), and
//! arithmetic on a value from elsewhere (`height / 2.0`, `CARD_RADIUS - PAD`).
//!
//! It reads text: it finds a number written by hand, never a token used in
//! the wrong place. What is no part of the interface's look is in
//! `tests/ceilings/exceptions.toml`, each with its name and its reason.

mod source;

use std::collections::BTreeMap;
use std::path::PathBuf;

use source::hand::{Finding, Kind, Names, makers, scan};
use source::{rust_files, workspace};

/// The tokens themselves: their file's reader, the text styles, and the SF
/// Symbols, which set their size and weight from a style.
const TOKENS: [(&str, &[Kind]); 3] = [
    ("crates/lume-tokens/", &Kind::ALL),
    ("crates/lume-ui/src/text.rs", &[Kind::Letter]),
    ("crates/lume-ui/src/symbol/", &[Kind::Letter]),
];

#[derive(Debug)]
struct Exception {
    name: String,
    file: String,
    kinds: Vec<String>,
    reason: String,
}

fn ceilings_dir() -> PathBuf {
    workspace().join("crates/lume-ui/tests/ceilings")
}

fn read_toml(path: &std::path::Path) -> toml::Table {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    text.parse().unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn exceptions() -> Vec<Exception> {
    let table = read_toml(&ceilings_dir().join("exceptions.toml"));
    let field = |t: &toml::Value, k: &str| t.get(k).and_then(|v| v.as_str()).unwrap_or_default().trim().to_string();
    let list = table.get("exception").and_then(|v| v.as_array()).cloned().unwrap_or_default();
    list.iter()
        .map(|t| Exception {
            name: field(t, "name"),
            file: field(t, "file"),
            kinds: t.get("kinds").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|k| k.as_str().map(str::to_string)).collect(),
            reason: field(t, "reason"),
        })
        .collect()
}

fn crate_of(file: &str) -> &str {
    file.split('/').nth(1).unwrap_or(file)
}

type Crates = BTreeMap<String, Vec<(String, String)>>;

fn crates() -> Crates {
    let root = workspace();
    let mut out = Crates::new();
    for f in rust_files(&root) {
        let rel = f.strip_prefix(&root).unwrap().to_string_lossy().to_string();
        if let Ok(src) = std::fs::read_to_string(&f) {
            out.entry(crate_of(&rel).to_string()).or_default().push((rel, src));
        }
    }
    out
}

/// Every finding of the workspace, the exceptions' too.
fn findings() -> Vec<Finding> {
    let crates = crates();
    let shared = makers(&crates["lume-ui"]);
    let token = |f: &Finding| TOKENS.iter().any(|(path, kinds)| f.file.starts_with(path) && kinds.contains(&f.kind));
    crates.values().flat_map(|files| scan(files, &shared)).filter(|f| !token(f)).collect()
}

fn excepted(list: &[Exception], f: &Finding) -> bool {
    list.iter().any(|e| e.file == f.file && e.kinds.iter().any(|k| k == f.kind.name()))
}

type Counts = BTreeMap<String, BTreeMap<&'static str, i64>>;

fn count(found: &[Finding]) -> Counts {
    let mut out = Counts::new();
    for f in found {
        *out.entry(crate_of(&f.file).to_string()).or_default().entry(f.kind.name()).or_default() += 1;
    }
    out
}

fn ceilings() -> Counts {
    let mut out = Counts::new();
    for e in std::fs::read_dir(ceilings_dir()).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let Some(krate) = name.strip_suffix(".toml").filter(|n| *n != "exceptions") else { continue };
        let table = read_toml(&e.path());
        for k in table.keys() {
            assert!(Kind::ALL.iter().any(|kind| kind.name() == k), "{name}: no kind is called {k}");
        }
        let of = |k: Kind| (k.name(), table.get(k.name()).and_then(toml::Value::as_integer).unwrap_or(0));
        out.insert(krate.to_string(), Kind::ALL.map(of).into());
    }
    out
}

/// What is over its ceiling, and what is under it: (crate, kind, count, ceiling).
fn compare(counts: &Counts, ceilings: &Counts) -> [Vec<(String, &'static str, i64, i64)>; 2] {
    let mut out = [Vec::new(), Vec::new()];
    let names: std::collections::BTreeSet<_> = counts.keys().chain(ceilings.keys()).collect();
    for krate in names {
        for kind in Kind::ALL.map(Kind::name) {
            let of = |c: &Counts| c.get(krate).and_then(|k| k.get(kind)).copied().unwrap_or(0);
            let (n, max) = (of(counts), of(ceilings));
            if n != max {
                out[usize::from(n < max)].push((krate.clone(), kind, n, max));
            }
        }
    }
    out
}

/// The ceilings after a merge: each at its count, never higher than it was.
fn lowered(counts: &Counts, ceilings: &Counts) -> Counts {
    let mut out = ceilings.clone();
    for (krate, kinds) in &mut out {
        for (kind, max) in kinds {
            *max = (*max).min(counts.get(krate).and_then(|k| k.get(kind)).copied().unwrap_or(0));
        }
    }
    out
}

const LOWER: &str = "cargo test -p lume-ui --test ceilings -- --ignored --nocapture lower_the_ceilings";

#[test]
fn values_by_hand_stay_under_their_ceilings() {
    let list = exceptions();
    let found: Vec<Finding> = findings().into_iter().filter(|f| !excepted(&list, f)).collect();
    for f in &found {
        println!("{}:{}: {}: {}", f.file, f.line, f.kind.name(), f.code);
    }
    let counts = count(&found);
    println!("\n{:<20}{:>8}{:>8}{:>8}{:>8}", "by hand", "color", "radius", "letter", "shadow");
    let mut total = [0; 4];
    for (krate, kinds) in &counts {
        let n = Kind::ALL.map(|k| kinds.get(k.name()).copied().unwrap_or(0));
        println!("{krate:<20}{:>8}{:>8}{:>8}{:>8}", n[0], n[1], n[2], n[3]);
        total = std::array::from_fn(|i| total[i] + n[i]);
    }
    println!("{:<20}{:>8}{:>8}{:>8}{:>8}", "total", total[0], total[1], total[2], total[3]);
    let [over, under] = compare(&counts, &ceilings());
    for (krate, kind, n, max) in &under {
        println!("{krate}: {n} {kind}, under its ceiling of {max}");
    }
    if !under.is_empty() {
        println!("whoever merges lowers them: {LOWER}");
    }
    let mut message = String::new();
    for (krate, kind, n, max) in &over {
        message += &format!("\n{krate}: {n} {kind} by hand, over its ceiling of {max}. Take a token of lume_ui (a branch older than this test: see the top of tests/ceilings.rs); all of them:\n");
        for f in found.iter().filter(|f| crate_of(&f.file) == krate && f.kind.name() == *kind) {
            message += &format!("  {}:{}: {}\n", f.file, f.line, f.code);
        }
    }
    assert!(over.is_empty(), "{message}");
}

#[test]
#[ignore = "writes the ceilings: run it by name when merging"]
fn lower_the_ceilings() {
    let list = exceptions();
    let found: Vec<Finding> = findings().into_iter().filter(|f| !excepted(&list, f)).collect();
    let (counts, before) = (count(&found), ceilings());
    for (krate, kinds) in &lowered(&counts, &before) {
        if kinds == &before[krate] {
            continue;
        }
        let path = ceilings_dir().join(format!("{krate}.toml"));
        let text: String = Kind::ALL.iter().map(|k| format!("{} = {}\n", k.name(), kinds[k.name()])).collect();
        // Printed too, for a build machine whose files stay there.
        println!("ceiling>{krate}.toml\n{text}ceiling<");
        std::fs::write(&path, text).unwrap();
    }
    let [over, _] = compare(&counts, &before);
    assert!(over.is_empty(), "over the ceiling, which this never raises: {over:?}");
}

#[test]
fn every_exception_has_a_name_a_reason_and_something_to_except() {
    let found = findings();
    for e in exceptions() {
        assert!(!e.name.is_empty() && e.reason.len() > 20, "{e:?}: give it a name and say why");
        assert!(!e.kinds.is_empty(), "{e:?}: say its kinds");
        for k in &e.kinds {
            assert!(
                found.iter().any(|f| f.file == e.file && f.kind.name() == k),
                "{}: no {k} by hand in {} any more, take the exception out",
                e.name,
                e.file
            );
        }
    }
}

#[test]
fn above_fails_below_only_says_and_lowering_never_raises() {
    let of = |n: i64| Counts::from([("a".to_string(), BTreeMap::from([("color", n)]))]);
    let [over, under] = compare(&of(6), &of(5));
    assert_eq!((over.len(), under.len()), (1, 0));
    let [over, under] = compare(&of(4), &of(5));
    assert_eq!((over.len(), under.len()), (0, 1));
    // A crate without its file has a ceiling of zero.
    let [over, _] = compare(&of(1), &Counts::new());
    assert_eq!(over, [("a".to_string(), "color", 1, 0)]);
    assert_eq!(lowered(&of(4), &of(5)), of(4));
    assert_eq!(lowered(&of(6), &of(5)), of(5));
    // Two branches took 10 and 5 from 100: either number, then lowered, is right.
    assert_eq!(lowered(&of(85), &of(90)), of(85));
    assert_eq!(lowered(&of(85), &of(95)), of(85));
}

// ---------------------------------------------------------------------------
// What the scan sees and what it does not, on planted sources.

fn planted(src: &str) -> Vec<(usize, &'static str)> {
    let files = [("apps/x/src/x.rs".to_string(), src.to_string())];
    scan(&files, &Names::default()).iter().map(|f| (f.line, f.kind.name())).collect()
}

#[track_caller]
fn caught(kind: &'static str, code: &str) {
    assert_eq!(planted(&format!("fn f() {{\n{code}\n}}\n")), [(2, kind)], "{code}");
}

#[track_caller]
fn left_alone(code: &str) {
    assert_eq!(planted(&format!("fn f() {{\n{code}\n}}\n")), [], "{code}");
}

#[test]
fn colours_by_hand_are_caught() {
    for code in [
        "let c = Color::from_rgb8(0x25, 0x28, 0x32);",
        "let c = cosmic::iced::Color::from_rgba(0.1, 0.2, 0.3, 0.4);",
        "let c = Color::from_rgba(0.0, 0.0, 0.0, alpha);",
        "let c = Color::from_rgba(246.0 / 255.0, 246.0 / 255.0, 246.0 / 255.0, op);",
        "let c = Color { r: 0.1, g: 0.2, b: 0.3, a: 1.0 };",
        "let c = Color { a: 0.46, ..look.fg };",
        "let c = Color { a: if dark { 0.2 } else { 0.1 }, ..fg };",
        "let c = Color::WHITE;",
        "let c = over(bg, Color::WHITE, 0.16);",
        "let c = palette::over(bg, fg, 0.08);",
        "let c = Srgb::<u8>::new(1, 2, 3);",
        "let c = Rgba([0, 0, 0, 255]);",
        "let c = tiny_skia::Color::from_rgba8(1, 2, 3, 4);",
        "let grey = if dark { 34.0 / 255.0 } else { x };",
        "const INK: [u8; 3] = [0x25, 0x28, 0x32];",
        "let c = parse(\"#7AA2F7\");",
        "let c = parse(\"#fff\");",
        "let c = parse(\"#7AA2F7CC\");",
        "let c = r##\"<path fill=\"#0088ff\"/>\"##;",
        "let c = br##\"<path fill='#000'/>\"##;",
        "let c = \"rgba(255, 0, 0, 0.4)\";",
    ] {
        caught("color", code);
    }
    // Two in one string, one line.
    assert_eq!(planted("const A: &str = \"#112233 #445566\";"), [(1, "color"), (1, "color")]);
    // Behind a function of the file's own.
    let helper = "const fn hex(v: u32) -> Color {\n    Color::from_rgb8((v >> 16) as u8, (v >> 8) as u8, v as u8)\n}\nconst A: Color = hex(0x252832);\n";
    assert_eq!(planted(helper), [(4, "color")]);
}

#[test]
fn colours_from_elsewhere_are_left_alone() {
    for code in [
        "let c = Color::from_rgb(r, g, b);",
        "let c = Color::from_rgba8(px[0], px[1], px[2], px[3] as f32 / 255.0);",
        "let c = Color { a: 1.0, ..bg };",
        "let c = Color { a: 0.0, ..plate };",
        "let c = Color { a: fg.a * alpha, ..fg };",
        "let c = Color::TRANSPARENT;",
        "let c = over(bg, fg, tokens::list::DIVIDER);",
        "let c = p.accent;",
        "// Color::from_rgb8(1, 2, 3) and \"#112233\"",
        "/* outer /* Color::WHITE */ \"#112233\" */",
        "log(\"see #123 and issue #4567\");",
        "let id = \"url(#fade)\";",
        "let id = r##\"<use href=\"#add\"/>\"##;",
        "let s = \"Color::from_rgb8(1, 2, 3)\";",
        "let b = [0x89, 0x50, 0x4E, 0x47, 0x0D];",
    ] {
        left_alone(code);
    }
}

#[test]
fn radii_by_hand_are_caught() {
    for code in [
        "let b = Border { radius: 8.0.into(), ..b };",
        "let b = Border { radius: [10.0, 10.0, 0.0, 0.0].into(), ..b };",
        "style.border_radius = 7.0.into();",
        "let radius: f32 = 12.0;",
        "const CARD_RADIUS: f32 = 18.0;",
        "const GLASS_RADIUS: f32 = if Self::MENU { 18.0 } else { 24.0 };",
        "let radius = match kind { Kind::A => 8.0, _ => size / 2.0 };",
        "let b = Border { radius: (8.0 * scale).into(), ..b };",
        "let b = border::rounded(9.0);",
        "let r = Radius::from(9.0);",
    ] {
        caught("radius", code);
    }
    // Behind a name that says nothing: where the number is.
    assert_eq!(planted("const R: f32 = 12.0;\nfn f() {\n    b(Border { radius: R.into() });\n}\n"), [(1, "radius")]);
    assert_eq!(planted("fn f() {\n    let r = 12.0;\n    b(Border { radius: r.into() });\n}\n"), [(2, "radius")]);
    // Twice used, once written.
    assert_eq!(planted("const R: f32 = 12.0;\nfn f() {\n    b(Border { radius: R.into() });\n    c(Border { radius: R.into() });\n}\n"), [(1, "radius")]);
}

#[test]
fn geometry_and_tokens_are_no_radius_by_hand() {
    for code in [
        "let b = Border { radius: 0.0.into(), ..b };",
        "let b = Border { radius: 999.0.into(), ..b };",
        "let b = Border { radius: (height / 2.0).into(), ..b };",
        "let b = Border { radius: (size * 0.5).into(), ..b };",
        "let b = Border { radius: tokens::RADIUS_CTL.into(), ..b };",
        "let b = Border { radius: (tokens::RADIUS_POPOVER - 6.0).into(), ..b };",
        "const INNER_RADIUS: f32 = CARD_RADIUS - PAD;",
        "fn g(radius: [f32; 4], corner_radius: f32) {}",
        "if radius > 8.0 { g() }",
        "let r = radii[2];",
        "let c = Path::circle(centre, 3.0);",
    ] {
        left_alone(code);
    }
}

#[test]
fn shadows_by_hand_are_caught_once() {
    caught("shadow", "let s = Shadow { color: c, offset: Vector::new(0.0, 4.0), blur_radius: 24.0 };");
    caught("shadow", "style.shadow.blur_radius = 12.0;");
    left_alone("let s = Shadow { color: c, offset: Vector::new(0.0, tokens::card::SHADOW_Y), blur_radius: tokens::card::SHADOW_BLUR };");
    left_alone("let s = Shadow { color: c, offset: Vector::ZERO, blur_radius: 0.0 };");
    left_alone("let s = Shadow::default();");
    assert_eq!(planted("struct Shadow {\n    blur_radius: f32,\n}\nfn f() -> Shadow {\n    let n = 3.0;\n    g(n)\n}\n"), []);
    // Its colour is one more, a colour.
    assert_eq!(
        planted("fn f() {\n    s(Shadow { color: Color::BLACK, offset: Vector::new(0.0, 4.0), blur_radius: 24.0 });\n}\n"),
        [(2, "color"), (2, "shadow")]
    );
}

#[test]
fn letters_by_hand_are_caught() {
    for code in [
        "widget::text(\"x\").size(12);",
        "let w = Weight::Semibold;",
        "let t = canvas::Text { content: s, size: 12.0.into(), ..t };",
        "text_input(\"\", v).padding(4).size(13);",
        "let p = Pixels(10.5);",
        "let m = Metrics::new(13.0, 18.0);",
        "let s = \"<text font-size=\\\"12\\\">\";",
    ] {
        caught("letter", code);
    }
    left_alone("icon::from_name(\"z\").size(16);");
    left_alone("let t = canvas::Text { size: Style::Body.px().into(), ..t };");
}

#[test]
fn a_test_in_the_middle_hides_only_itself() {
    let src = r##"
const A: Color = Color::from_rgb8(1, 2, 3);
#[cfg(test)]
mod early {
    const B: Color = Color::from_rgb8(1, 2, 3);
    const S: &str = "#112233 }";
}
const C: Color = Color::from_rgb8(1, 2, 3);
#[cfg(test)]
use x::{y, z};
#[cfg(all(test, unix))]
#[allow(dead_code)]
fn only_tests<T, U>(t: T) -> [u8; 3] {
    [0x11, 0x22, 0x33]
}
#[cfg(any(test, unix))]
const D: Color = Color::from_rgb8(1, 2, 3);
#[cfg(not(test))]
const E: Color = Color::from_rgb8(1, 2, 3);
struct F {
    #[cfg(test)]
    seen: Vec<Color>,
    radius: f32,
}
#[test]
fn t() {
    let c = Color::WHITE;
}
fn g() {
    #[cfg(test)]
    let c = if x { Color::WHITE } else { Color::BLACK };
    let d = Color::WHITE;
}
const G: &str = "#112233";
"##;
    let lines: Vec<usize> = planted(src).iter().map(|f| f.0).collect();
    assert_eq!(lines, [2, 8, 17, 19, 32, 34]);
}

#[test]
fn a_module_only_the_tests_compile_is_known() {
    use source::{Source, TestMod};
    let src = "#[cfg(test)]\nmod tests;\nmod real;\n#[cfg(test)]\n#[path = \"elsewhere/t.rs\"]\npub(crate) mod t;\n#[cfg(test)]\nmod inline { }\n";
    assert_eq!(Source::new(src).test_mods, [TestMod::Name("tests".into()), TestMod::Path("elsewhere/t.rs".into())]);
}

#[test]
fn quotes_and_lifetimes_do_not_swallow_the_code() {
    let src = "fn f<'a>(x: &'a str) {\n    let q = '\"';\n    let e = '\\'';\n    let u = 'é';\n    let b = br#\"<svg xmlns=\"http://www.w3.org/2000/svg\"/>\"#;\n    let c = Color::WHITE;\n    let d = \"\\\"\"; let e = Color::BLACK;\n}\n";
    assert_eq!(planted(src), [(6, "color"), (7, "color")]);
}
