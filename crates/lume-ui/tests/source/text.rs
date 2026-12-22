//! The texts that set a size, a weight or a family of their own (what counts:
//! `tests/text_tokens.rs`).

use super::Source;

const PRESETS: [&str; 9] = [
    "body", "caption", "caption_heading", "heading", "monotext", "title1", "title2", "title3", "title4",
];

/// lume_ui::text's constructors.
const LUME_TEXT_FNS: [&str; 14] = [
    "large_title", "title1", "title2", "title3", "headline", "body", "callout", "subheadline", "footnote", "caption", "text",
    "emphasized", "styled", "mono",
];

const WEIGHTS: [&str; 6] = ["font::bold()", "font::semibold()", "font::light()", "font::mono()", "Weight::", "Font::MONOSPACE"];

#[derive(Debug)]
pub struct Finding {
    pub file: String,
    pub line: usize,
    pub what: &'static str,
    pub code: String,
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

pub fn line_of(s: &str, at: usize) -> usize {
    s[..at].bytes().filter(|&c| c == b'\n').count() + 1
}

pub fn scan(file: &str, src: &str, out: &mut Vec<Finding>) {
    let code = Source::new(src).code;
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
