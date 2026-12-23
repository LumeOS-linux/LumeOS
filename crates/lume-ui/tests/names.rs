//! A button that is only an icon has a name, for who hears the screen and
//! under the pointer. lume-ui's ask for it to be built; this is for those a
//! program draws itself.

mod source;

use source::{Source, rust_files, workspace};

/// What is between the parenthesis at `open` and its own end.
fn inside(code: &str, open: usize) -> &str {
    let mut depth = 0;
    for (i, c) in code[open..].char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            return &code[open + 1..open + i];
        }
    }
    &code[open..]
}

/// How many buttons `code` draws with an icon and no word, and how many
/// buttons it names.
fn count(code: &str) -> (usize, usize) {
    let drawn = |call: &str, all: bool| {
        code.match_indices(call)
            .filter(|(at, _)| {
                let of = inside(code, at + call.len() - 1);
                let icon = ["icon(", "icon::", "symbol(", "svg("].iter().any(|i| of.contains(i));
                let word = ["text(", "text::", "label", "title", "name"].iter().any(|w| of.contains(w));
                all || (icon && !word)
            })
            .count()
    };
    let bare = drawn("button::custom(", false) + drawn("button::icon(", true);
    (bare, code.matches("focus::named(").count() + code.matches(".name(").count())
}

/// The programs that have taken the ring and the names. A program comes in
/// here in the commit it takes them.
const TAKEN: &[&str] = &[];

fn has_taken(path: &str) -> bool {
    TAKEN.iter().any(|app| path.starts_with(&format!("apps/{app}/")))
}

/// A program's page in the new look: it has lume's bar, or is its `nevoa`.
/// What it drew before goes with `hoje`.
fn is_new(path: &str, code: &str) -> bool {
    path.starts_with("apps/") && (code.contains("window::bar(") || path.contains("nevoa"))
}

#[test]
fn every_icon_alone_has_a_name_in_the_new_look() {
    let root = workspace();
    let mut wrong = Vec::new();
    for file in rust_files(&root) {
        let path = file.strip_prefix(&root).unwrap().to_string_lossy().into_owned();
        let code = Source::new(&std::fs::read_to_string(&file).unwrap()).code;
        let (bare, named) = count(&code);
        if has_taken(&path) && is_new(&path, &code) && bare > named {
            wrong.push(format!("{path}: {bare} buttons of an icon alone, {named} named (`lume_ui::shell::focus::named`)"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn an_icon_alone_is_told_from_a_word() {
    assert_eq!(count("let b = widget::button::custom(icon(x).size(3)).on_press(m);"), (1, 0));
    assert_eq!(count("let b = focus::named(button::custom(icon(x)).on_press(m), n, 9.0, p);"), (1, 1));
    assert_eq!(count("button::custom(row![icon(x), text::body(s)])"), (0, 0));
    assert_eq!(count("button::icon(handle).on_press(m)"), (1, 0));
    assert!(is_new("apps/lume-calc/src/nevoa.rs", "") && !is_new("apps/lume-calc/src/view.rs", "") && !is_new("crates/x/nevoa.rs", ""));
}
