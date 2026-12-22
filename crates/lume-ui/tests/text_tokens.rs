//! Every lume text takes a style of `lume_ui::text`: this lists the ones
//! that still set a size or a weight of their own, or use libcosmic's presets
//! (whose 14/12/20 px, times the 13/14 text scale, gave 11.14 and 18.57).
//!
//! Strict for the crates in `STRICT` (already migrated: a finding there
//! fails); warning mode for the rest, until their fronts migrate them: the
//! list is printed and the test passes. With `LUME_TEXT_STRICT=1` every
//! finding fails. To read the list:
//! `cargo test -p lume-ui --test text_tokens -- --nocapture`.
//!
//! What counts:
//! - a text (`text(..)`, `widget::text(..)`, `Text::new(..)`, `text!(..)`)
//!   whose method chain sets `.size(..)`;
//! - a weight or a family by hand: `font::bold()`, `font::semibold()`,
//!   `font::light()`, `font::mono()`, `Weight::..`, `Font::MONOSPACE`;
//! - libcosmic's presets: `widget::text::{body, caption, caption_heading,
//!   heading, monotext, title1..4}` and `selectable_text::` alike.
//!
//! Not counted: icons and other widgets' `.size`, comments, `#[cfg(test)]`
//! modules, and the tokens themselves (`lume-ui/src/text.rs`, `lume-ui/src/symbol/`).

mod source;

use std::collections::BTreeMap;

use source::text::{Finding, scan};
use source::{rust_files, workspace};

/// Crates already on `lume_ui::text`: any finding in them fails.
const STRICT: [&str; 5] = ["apps/lume-viewer/", "apps/lume-player/", "apps/lume-calc/", "apps/lume-launcher-ui/", "apps/lume-term/"];

#[test]
fn texts_take_a_style() {
    let root = workspace();
    let mut found = Vec::new();
    for f in &rust_files(&root) {
        let rel = f.strip_prefix(&root).unwrap().to_string_lossy().to_string();
        // The tokens themselves: the text styles and the SF Symbols, which
        // set their size and weight from a style.
        if rel == "crates/lume-ui/src/text.rs" || rel.starts_with("crates/lume-ui/src/symbol/") || rel.contains("/emoji/data.rs") {
            continue;
        }
        let Ok(src) = std::fs::read_to_string(f) else { continue };
        scan(&rel, &src, &mut found);
    }
    let mut by_crate: BTreeMap<String, usize> = BTreeMap::new();
    for f in &found {
        let krate = f.file.split('/').take(2).collect::<Vec<_>>().join("/");
        *by_crate.entry(krate).or_default() += 1;
        println!("{}:{}: {}: {}", f.file, f.line, f.what, f.code);
    }
    println!("\n{} texts outside lume_ui::text:", found.len());
    for (k, n) in &by_crate {
        println!("  {k}: {n}");
    }
    let strict: Vec<&Finding> = found.iter().filter(|f| STRICT.iter().any(|c| f.file.starts_with(c))).collect();
    assert!(
        strict.is_empty(),
        "{} texts outside lume_ui::text in crates that already take it:\n{}",
        strict.len(),
        strict.iter().map(|f| format!("{}:{}: {}: {}", f.file, f.line, f.what, f.code)).collect::<Vec<_>>().join("\n")
    );
    if std::env::var_os("LUME_TEXT_STRICT").is_some_and(|v| v == "1") {
        assert!(found.is_empty(), "{} texts outside lume_ui::text (list above)", found.len());
    }
}

#[test]
fn the_scan_sees_what_it_should() {
    let src = r##"
use cosmic::widget;
fn a() {
    widget::text("x").size(12).font(cosmic::font::bold());
    text(format!("{}", 1))
        .wrapping(Wrapping::None)
        .size(FONT_PX);
    widget::text::caption("y");
    lume_ui::text::body("ok");
    lume_ui::text::caption("bad").size(14);
    icon::from_name("z").size(16);
    let w = Weight::Semibold;
    // text("comment").size(1)
    let s = "text(\"in a string\").size(2)";
    let r = r#"text("raw").size(3)"#;
}
#[cfg(test)]
mod tests { fn t() { text("t").size(9); } }
"##;
    let mut out = Vec::new();
    scan("x.rs", src, &mut out);
    let got: Vec<(usize, &str)> = out.iter().map(|f| (f.line, f.what)).collect();
    assert_eq!(
        got,
        [
            (4, "peso/família à mão"),
            (12, "peso/família à mão"),
            (8, "preset do libcosmic"),
            (4, "tamanho à mão"),
            (7, "tamanho à mão"),
            (10, "tamanho à mão"),
        ]
    );
}

#[test]
fn the_strict_crates_exist() {
    // A renamed or moved crate would leave its prefix matching nothing.
    let root = workspace();
    for c in STRICT {
        assert!(root.join(c).join("src").is_dir(), "{c} is gone: update STRICT");
    }
}

#[test]
fn inside_lume_ui_the_token_is_crate_text() {
    let src = "fn a() {\n    crate::text::body(\"ok\");\n    crate::text::caption(\"bad\").size(14);\n}\n";
    let what = |file: &str| {
        let mut out = Vec::new();
        scan(file, src, &mut out);
        out.iter().map(|f| (f.line, f.what)).collect::<Vec<_>>()
    };
    assert_eq!(what("crates/lume-ui/src/x.rs"), [(3, "tamanho à mão")]);
    // Elsewhere `crate::text` is not ours.
    assert!(what("apps/lume-bar/src/x.rs").contains(&(2, "preset do libcosmic")));
}
