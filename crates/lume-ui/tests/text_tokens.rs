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

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const PRESETS: [&str; 9] = [
    "body", "caption", "caption_heading", "heading", "monotext", "title1", "title2", "title3", "title4",
];
/// Crates already on `lume_ui::text`: any finding in them fails.
const STRICT: [&str; 5] = ["apps/lume-viewer/", "apps/lume-player/", "apps/lume-calc/", "apps/lume-launcher-ui/", "apps/lume-term/"];

/// lume_ui::text's constructors.
const LUME_TEXT_FNS: [&str; 14] = [
    "large_title", "title1", "title2", "title3", "headline", "body", "callout", "subheadline", "footnote", "caption", "text",
    "emphasized", "styled", "mono",
];

const WEIGHTS: [&str; 6] = ["font::bold()", "font::semibold()", "font::light()", "font::mono()", "Weight::", "Font::MONOSPACE"];

#[derive(Debug)]
struct Finding {
    file: String,
    line: usize,
    what: &'static str,
    code: String,
}

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").canonicalize().unwrap()
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if !matches!(p.file_name().and_then(|n| n.to_str()), Some("target" | "tests" | ".git")) {
                rust_files(&p, out);
            }
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// The source without its comments and string contents (same length, so
/// offsets and lines still match), and without a trailing test module.
fn code_only(src: &str) -> String {
    let b = src.as_bytes();
    let mut out = b.to_vec();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    out[i] = b' ';
                    i += 1;
                }
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                while i + 1 < b.len() && !(b[i] == b'*' && b[i + 1] == b'/') {
                    if b[i] != b'\n' {
                        out[i] = b' ';
                    }
                    i += 1;
                }
                out[i] = b' ';
                if i + 1 < b.len() {
                    out[i + 1] = b' ';
                }
                i += 2;
            }
            // a raw string: r"..", r#".."#
            b'r' if (i == 0 || !(b[i - 1].is_ascii_alphanumeric() || b[i - 1] == b'_'))
                && b[i + 1..].iter().position(|&c| c != b'#').is_some_and(|k| b[i + 1 + k] == b'"') =>
            {
                let hashes = b[i + 1..].iter().take_while(|&&c| c == b'#').count();
                let mut j = i + 2 + hashes;
                let close: Vec<u8> = std::iter::once(b'"').chain(std::iter::repeat_n(b'#', hashes)).collect();
                while j < b.len() && !b[j..].starts_with(&close) {
                    if b[j] != b'\n' {
                        out[j] = b' ';
                    }
                    j += 1;
                }
                i = j + close.len();
            }
            b'"' => {
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        out[i] = b' ';
                        i += 1;
                    }
                    if i < b.len() && b[i] != b'\n' {
                        out[i] = b' ';
                    }
                    i += 1;
                }
                i += 1;
            }
            // a char literal, not a lifetime
            b'\'' if b.get(i + 2) == Some(&b'\'') || (b.get(i + 1) == Some(&b'\\') && b.get(i + 3) == Some(&b'\'')) => {
                let end = if b[i + 1] == b'\\' { i + 3 } else { i + 2 };
                for c in out.iter_mut().take(end).skip(i + 1) {
                    *c = b' ';
                }
                i = end + 1;
            }
            _ => i += 1,
        }
    }
    let mut s = String::from_utf8(out).unwrap_or_default();
    if let Some(at) = s.find("#[cfg(test)]") {
        s.truncate(at);
    }
    s
}

fn close_paren(b: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    for (j, &c) in b.iter().enumerate().skip(open) {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(j);
                }
            }
            _ => {}
        }
    }
    None
}

fn ident_before(b: &[u8], at: usize) -> bool {
    at > 0 && (b[at - 1].is_ascii_alphanumeric() || b[at - 1] == b'_' || b[at - 1] == b'.')
}

/// The path written right before `at` (`cosmic::widget::`), if any.
fn path_before(s: &str, at: usize) -> &str {
    let head = &s[..at];
    let start = head.rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == ':')).map_or(0, |i| i + 1);
    &head[start..]
}

fn line_of(s: &str, at: usize) -> usize {
    s[..at].bytes().filter(|&c| c == b'\n').count() + 1
}

fn scan(file: &str, src: &str, out: &mut Vec<Finding>) {
    let code = code_only(src);
    let b = code.as_bytes();
    let lume_text_imported = code.contains("use lume_ui::text;") || code.contains("use lume_ui::text::{self");
    // Inside lume-ui the token is `crate::text`.
    let in_lume_ui = file.starts_with("crates/lume-ui/");
    let lines: Vec<&str> = src.lines().collect();
    let mut push = |at: usize, what: &'static str| {
        let line = line_of(&code, at);
        let text = lines.get(line - 1).map(|l| l.trim().chars().take(100).collect()).unwrap_or_default();
        if !out.iter().any(|f| f.file == file && f.line == line && f.what == what) {
            out.push(Finding { file: file.to_string(), line, what, code: text });
        }
    };
    // weights and families by hand
    for w in WEIGHTS {
        let mut from = 0;
        while let Some(i) = code[from..].find(w) {
            let at = from + i;
            from = at + w.len();
            if ident_before(b, at) && !w.starts_with("font::") && !w.starts_with("Font::") {
                continue;
            }
            push(at, "peso/família à mão");
        }
    }
    // libcosmic's presets
    for p in PRESETS {
        for prefix in ["text::", "selectable_text::"] {
            let pat = format!("{prefix}{p}(");
            let mut from = 0;
            while let Some(i) = code[from..].find(&pat) {
                let at = from + i;
                from = at + pat.len();
                let path = path_before(&code, at);
                let ours = path.ends_with("lume_ui::")
                    || (in_lume_ui && path.ends_with("crate::"))
                    || (path.is_empty() && prefix == "text::" && lume_text_imported);
                if !ours && !(path.is_empty() && ident_before(b, at)) {
                    push(at, "preset do libcosmic");
                }
            }
        }
    }
    // texts with a size of their own: a text's constructor, or one of
    // lume_ui::text's own (a style with its size changed after it), then
    // its `.method(..)` chain
    let mut calls: Vec<usize> = Vec::new(); // offsets of the calls' `(`
    for f in LUME_TEXT_FNS {
        let pat = format!("{f}(");
        let mut from = 0;
        while let Some(i) = code[from..].find(&pat) {
            let at = from + i;
            from = at + pat.len();
            if ident_before(b, at) {
                continue;
            }
            let path = path_before(&code, at);
            if path.ends_with("lume_ui::text::")
                || (in_lume_ui && path.ends_with("crate::text::"))
                || (path == "text::" && lume_text_imported)
            {
                calls.push(at + pat.len() - 1);
            }
        }
    }
    for ctor in ["text(", "Text::new(", "text!("] {
        let mut from = 0;
        while let Some(i) = code[from..].find(ctor) {
            let at = from + i;
            from = at + ctor.len();
            if ident_before(b, at) {
                continue;
            }
            let path = path_before(&code, at);
            if !(path.is_empty() || path.ends_with("widget::") || path.ends_with("iced::") || path == "cosmic::") {
                continue;
            }
            if code[..at].trim_end().ends_with("fn") {
                continue;
            }
            calls.push(at + ctor.len() - 1);
        }
    }
    calls.sort_unstable();
    calls.dedup();
    for open in calls {
        {
            let Some(mut end) = close_paren(b, open) else { continue };
            loop {
                let rest = &code[end + 1..];
                let trimmed = rest.trim_start();
                let skip = rest.len() - trimmed.len();
                if !trimmed.starts_with('.') {
                    break;
                }
                let name_start = end + 1 + skip + 1;
                let name_len = code[name_start..].find(|c: char| !(c.is_ascii_alphanumeric() || c == '_')).unwrap_or(0);
                let name = &code[name_start..name_start + name_len];
                let after = code[name_start + name_len..].trim_start();
                let Some(after) = after.strip_prefix("::<").map_or(Some(after), |a| a.find('>').map(|k| a[k + 1..].trim_start())) else {
                    break;
                };
                if !after.starts_with('(') {
                    break;
                }
                let open = code.len() - after.len();
                let Some(close) = close_paren(b, open) else { break };
                if name == "size" {
                    push(name_start, "tamanho à mão");
                }
                end = close;
            }
        }
    }
}

#[test]
fn texts_take_a_style() {
    let root = workspace();
    let mut files = Vec::new();
    for top in ["apps", "crates"] {
        rust_files(&root.join(top), &mut files);
    }
    files.sort();
    let mut found = Vec::new();
    for f in &files {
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
