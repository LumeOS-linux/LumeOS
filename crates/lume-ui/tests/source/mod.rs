//! The workspace's Rust sources as the token tests read them: the code
//! without comments, strings' contents and test items, and the strings apart.

// Each test binary uses its own part of it.
#![allow(dead_code)]

pub mod hand;
pub mod text;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub fn workspace() -> PathBuf {
    // Asked for when it runs, never `env!`: worktrees that share a target directory share this test
    // too, and it would read the one it was compiled in.
    let here = std::env::var_os("CARGO_MANIFEST_DIR").expect("run by cargo");
    let root = Path::new(&here).join("../..").canonicalize().unwrap();
    // Straight to the log, past what the test runner keeps to itself.
    static SAID: std::sync::Once = std::sync::Once::new();
    SAID.call_once(|| drop(std::io::Write::write_all(&mut std::io::stderr(), format!("sources read in {}\n", root.display()).as_bytes())));
    root
}

/// Every source under `apps` and `crates` that ends up in a program: no
/// `tests` folder, and no file that a `#[cfg(test)] mod x;` brings in.
pub fn rust_files(root: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                if !matches!(p.file_name().and_then(|n| n.to_str()), Some("target" | "tests" | ".git")) {
                    walk(&p, out);
                }
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    for top in ["apps", "crates"] {
        walk(&root.join(top), &mut files);
    }
    files.sort();
    let mut only_tests = BTreeSet::new();
    for f in &files {
        let Ok(src) = std::fs::read_to_string(f) else { continue };
        let dir = f.parent().unwrap();
        for m in Source::new(&src).test_mods {
            let base = match (f.file_stem().and_then(|s| s.to_str()), &m) {
                (_, TestMod::Path(p)) => {
                    only_tests.insert(dir.join(p));
                    continue;
                }
                (Some("mod" | "lib" | "main"), _) => dir.to_path_buf(),
                (stem, _) => dir.join(stem.unwrap_or_default()),
            };
            let TestMod::Name(name) = m else { continue };
            only_tests.insert(base.join(format!("{name}.rs")));
            only_tests.insert(base.join(name));
        }
    }
    files.retain(|f| !f.ancestors().any(|a| only_tests.contains(a)));
    files
}

/// A module of its own file that only the tests compile.
#[derive(Debug, PartialEq)]
pub enum TestMod {
    Name(String),
    /// `#[path = ".."]`.
    Path(String),
}

pub struct Source {
    /// The source with the comments, the strings' contents and the test
    /// items blanked: same length, so offsets and lines still match.
    pub code: String,
    /// The contents of the strings outside the test items, and where each starts.
    pub strings: Vec<(usize, String)>,
    pub test_mods: Vec<TestMod>,
}

fn is_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_' || c >= 0x80
}

fn blank(out: &mut [u8], from: usize, to: usize) {
    let to = to.min(out.len());
    for c in &mut out[from.min(to)..to] {
        if *c != b'\n' {
            *c = b' ';
        }
    }
}

impl Source {
    pub fn new(src: &str) -> Source {
        let b = src.as_bytes();
        let mut out = b.to_vec();
        let mut strings = Vec::new();
        let mut i = 0;
        while i < b.len() {
            let rest = &b[i..];
            if rest.starts_with(b"//") {
                let end = rest.iter().position(|&c| c == b'\n').map_or(b.len(), |n| i + n);
                blank(&mut out, i, end);
                i = end;
            } else if rest.starts_with(b"/*") {
                let (mut depth, mut j) = (1, i + 2);
                while j < b.len() && depth > 0 {
                    if b[j..].starts_with(b"/*") {
                        depth += 1;
                        j += 2;
                    } else if b[j..].starts_with(b"*/") {
                        depth -= 1;
                        j += 2;
                    } else {
                        j += 1;
                    }
                }
                blank(&mut out, i, j);
                i = j;
            } else if is_ident(b[i]) {
                let word = rest.iter().position(|&c| !is_ident(c)).unwrap_or(rest.len());
                let after = i + word;
                // A raw string: r"..", br#".."#, cr"..".
                if matches!(&b[i..after], b"r" | b"br" | b"cr") {
                    let hashes = b[after..].iter().take_while(|&&c| c == b'#').count();
                    if b.get(after + hashes) == Some(&b'"') {
                        let open = after + hashes + 1;
                        let close = format!("\"{}", "#".repeat(hashes));
                        let end = src[open..].find(&close).map_or(b.len(), |n| open + n);
                        strings.push((open, src[open..end].to_string()));
                        blank(&mut out, open, end);
                        i = (end + close.len()).min(b.len());
                        continue;
                    }
                }
                i = after;
            } else if b[i] == b'"' {
                let open = i + 1;
                let mut j = open;
                while j < b.len() && b[j] != b'"' {
                    j += if b[j] == b'\\' { 2 } else { 1 };
                }
                let end = j.min(b.len());
                strings.push((open, src.get(open..end).unwrap_or_default().to_string()));
                blank(&mut out, open, end);
                i = end + 1;
            } else if b[i] == b'\'' {
                // A char, not a lifetime.
                let end = if b.get(i + 1) == Some(&b'\\') {
                    b.get(i + 3..).and_then(|r| r.iter().position(|&c| c == b'\'')).map(|n| i + 3 + n)
                } else {
                    let len = src[i + 1..].chars().next().map_or(1, char::len_utf8);
                    (b.get(i + 1 + len) == Some(&b'\'')).then_some(i + 1 + len)
                };
                match end {
                    Some(end) => {
                        blank(&mut out, i + 1, end);
                        i = end + 1;
                    }
                    None => i += 1,
                }
            } else {
                i += 1;
            }
        }
        let (gone, test_mods) = test_items(&out, &strings);
        for (from, to) in gone {
            blank(&mut out, from, to);
            strings.retain(|(at, _)| !(from..to).contains(at));
        }
        Source { code: String::from_utf8(out).expect("whole characters were blanked"), strings, test_mods }
    }
}

/// The end of the bracket opened at `open`, one past its close.
fn past_close(b: &[u8], open: usize) -> usize {
    let mut depth = 0i32;
    for (j, c) in b.iter().enumerate().skip(open) {
        match c {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return j + 1;
                }
            }
            _ => {}
        }
    }
    b.len()
}

/// Whether an attribute (without its spaces) leaves its item to the tests
/// alone: `test`, `cfg(test)`, `cfg(all(test, ..))`; never `any` or `not`.
fn only_for_tests(attr: &str) -> bool {
    if attr == "test" || attr == "cfg(test)" {
        return true;
    }
    let Some(all) = attr.strip_prefix("cfg(all(").and_then(|a| a.strip_suffix("))")) else { return false };
    let mut depth = 0;
    all.split(|c| {
        depth += i32::from(c == '(') - i32::from(c == ')');
        c == ',' && depth == 0
    })
    .any(|part| part == "test")
}

/// The spans of the items under a test attribute, wherever they are in the
/// file, and the modules of their own file among them.
fn test_items(b: &[u8], strings: &[(usize, String)]) -> (Vec<(usize, usize)>, Vec<TestMod>) {
    let space = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    let (mut gone, mut mods) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'#' {
            i += 1;
            continue;
        }
        // Every attribute of the item, in a row.
        let start = i;
        let mut tests = false;
        while b.get(i) == Some(&b'#') {
            let inner = b.get(i + 1) == Some(&b'!');
            let open = i + 1 + usize::from(inner);
            if b.get(open) != Some(&b'[') {
                break;
            }
            let end = past_close(b, open);
            let attr: String = b[open + 1..end - 1].iter().filter(|c| !c.is_ascii_whitespace()).map(|&c| c as char).collect();
            if only_for_tests(&attr) {
                if inner {
                    return (vec![(0, b.len())], mods);
                }
                tests = true;
            }
            i = space(end);
        }
        if i == start {
            i += 1;
        }
        if !tests {
            continue;
        }
        // The item: up to its body's end, to its `;`, or, for a field, an
        // arm or an argument, to its comma.
        let word_end = |i: usize| i + b[i..].iter().position(|&c| !is_ident(c)).unwrap_or(0);
        const ITEMS: [&[u8]; 18] = [
            b"pub", b"fn", b"mod", b"impl", b"struct", b"enum", b"union", b"const", b"static", b"use", b"type", b"trait", b"unsafe",
            b"async", b"extern", b"macro_rules", b"let", b"crate",
        ];
        let first = &b[i..word_end(i)];
        let item = ITEMS.contains(&first);
        let to_semicolon = [&b"let"[..], b"use", b"const", b"static", b"type"].contains(&first) && !b[word_end(i)..].starts_with(b" fn");
        let from = i;
        let mut j = i;
        while j < b.len() {
            match b[j] {
                b'{' if to_semicolon => j = past_close(b, j),
                b'{' => {
                    j = past_close(b, j);
                    break;
                }
                b'(' | b'[' => j = past_close(b, j),
                b';' => {
                    j += 1;
                    break;
                }
                b',' if !item => {
                    j += 1;
                    break;
                }
                b'}' | b')' | b']' => break,
                _ => j += 1,
            }
        }
        let decl = String::from_utf8_lossy(&b[from..j]).into_owned();
        if let Some(name) = decl.strip_suffix(';').and_then(|d| d.rsplit_once("mod ")).map(|(_, n)| n.trim()) {
            let attrs = String::from_utf8_lossy(&b[start..from]).into_owned();
            let path = attrs.find("path").and_then(|p| strings.iter().find(|(at, _)| (start + p..from).contains(at)));
            mods.push(match path {
                Some((_, p)) => TestMod::Path(p.clone()),
                None => TestMod::Name(name.to_string()),
            });
        }
        gone.push((start, j));
        i = j.max(i);
    }
    (gone, mods)
}
