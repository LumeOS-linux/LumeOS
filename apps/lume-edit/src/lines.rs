// SPDX-License-Identifier: GPL-3.0-only
//! Whole-line commands, as in the GNOME Text Editor and TextEdit:
//! Ctrl+D deletes the lines, Ctrl+Alt+D copies them down, Alt+Up/Down move
//! them, Ctrl+L selects the line. Each one is a single undo step; "the
//! lines" are the cursor's line, or every line the selection touches.

use cosmic_edit::tab::EditorTab;
use cosmic_text::{Cursor, Edit, Selection, ViEditor};

/// The first and last line the cursor or selection covers. A selection that
/// ends at a line's start leaves that line out.
fn span(editor: &ViEditor<'static, 'static>) -> (usize, usize) {
    match editor.selection_bounds() {
        Some((s, e)) if e.line > s.line && e.index == 0 => (s.line, e.line - 1),
        Some((s, e)) => (s.line, e.line),
        None => (editor.cursor().line, editor.cursor().line),
    }
}

fn line_len(editor: &ViEditor<'static, 'static>, line: usize) -> usize {
    editor.with_buffer(|buffer| buffer.lines[line].text().len())
}

fn last_line(editor: &ViEditor<'static, 'static>) -> usize {
    editor.with_buffer(|buffer| buffer.lines.len().saturating_sub(1))
}

fn lines_text(editor: &ViEditor<'static, 'static>, first: usize, last: usize) -> Vec<String> {
    editor.with_buffer(|buffer| buffer.lines[first..=last].iter().map(|l| l.text().to_string()).collect())
}

/// The lines in one, each but the last with the ending that is now in its
/// place.
fn joined(editor: &ViEditor<'static, 'static>, first: usize, lines: &[String]) -> String {
    editor.with_buffer(|buffer| {
        let mut text = String::new();
        for (i, line) in lines.iter().enumerate() {
            text.push_str(line);
            if i + 1 < lines.len() {
                text.push_str(buffer.lines[first + i].ending().as_str());
            }
        }
        text
    })
}

/// Replaces lines `first..=last` (their text, not the newlines) with `lines`,
/// as many.
fn replace_lines(editor: &mut ViEditor<'static, 'static>, first: usize, last: usize, lines: &[String]) {
    let end = Cursor::new(last, line_len(editor, last));
    let text = joined(editor, first, lines);
    editor.delete_range(Cursor::new(first, 0), end);
    editor.insert_at(Cursor::new(first, 0), &text, None);
}

/// Selects lines `first..=last` with their newline: from the first one's
/// start to the next line's start (or the end of the text).
fn select_lines(editor: &mut ViEditor<'static, 'static>, first: usize, last: usize) {
    let end = if last < last_line(editor) { Cursor::new(last + 1, 0) } else { Cursor::new(last, line_len(editor, last)) };
    editor.set_selection(Selection::Normal(Cursor::new(first, 0)));
    editor.set_cursor(end);
}

/// Ctrl+D. The cursor goes to the start of the line that takes their place.
pub fn delete(tab: &EditorTab) -> bool {
    let mut editor = tab.editor.lock().unwrap();
    let (first, last) = span(&editor);
    let end_line = last_line(&editor);
    editor.start_change();
    editor.set_selection(Selection::None);
    let at = if last < end_line {
        editor.delete_range(Cursor::new(first, 0), Cursor::new(last + 1, 0));
        Cursor::new(first, 0)
    } else if first > 0 {
        let (len, end) = (line_len(&editor, first - 1), line_len(&editor, last));
        editor.delete_range(Cursor::new(first - 1, len), Cursor::new(last, end));
        Cursor::new(first - 1, 0)
    } else {
        let end = line_len(&editor, last);
        editor.delete_range(Cursor::new(0, 0), Cursor::new(last, end));
        Cursor::new(0, 0)
    };
    editor.set_cursor(at);
    editor.finish_change();
    editor.set_redraw(true);
    true
}

/// Ctrl+Alt+D. The cursor (and selection) moves onto the copy.
pub fn duplicate(tab: &EditorTab) -> bool {
    let mut editor = tab.editor.lock().unwrap();
    let (first, last) = span(&editor);
    let count = last - first + 1;
    let text = joined(&editor, first, &lines_text(&editor, first, last));
    let cursor = editor.cursor();
    let selection = editor.selection();
    editor.start_change();
    let end = Cursor::new(last, line_len(&editor, last));
    let text = format!("{}{text}", editor.new_line().as_str());
    editor.insert_at(end, &text, None);
    let down = |c: Cursor| Cursor::new(c.line + count, c.index);
    editor.set_cursor(down(cursor));
    editor.set_selection(match selection {
        Selection::Normal(a) => Selection::Normal(down(a)),
        _ => Selection::None,
    });
    editor.finish_change();
    editor.set_redraw(true);
    true
}

/// Alt+Up / Alt+Down. The moved lines stay selected, as in the GNOME Text
/// Editor. Nothing happens at either end of the text.
pub fn move_lines(tab: &EditorTab, up: bool) -> bool {
    let mut editor = tab.editor.lock().unwrap();
    let (first, last) = span(&editor);
    let end_line = last_line(&editor);
    if (up && first == 0) || (!up && last >= end_line) {
        return false;
    }
    let (lo, hi) = if up { (first - 1, last) } else { (first, last + 1) };
    let mut lines = lines_text(&editor, lo, hi);
    if up {
        lines.rotate_left(1);
    } else {
        lines.rotate_right(1);
    }
    editor.start_change();
    editor.set_selection(Selection::None);
    replace_lines(&mut editor, lo, hi, &lines);
    let (first, last) = if up { (first - 1, last - 1) } else { (first + 1, last + 1) };
    select_lines(&mut editor, first, last);
    editor.finish_change();
    editor.set_redraw(true);
    true
}

/// Ctrl+L: the cursor's line, with its newline.
pub fn select_line(tab: &EditorTab) {
    let mut editor = tab.editor.lock().unwrap();
    let (first, last) = span(&editor);
    select_lines(&mut editor, first, last);
    editor.set_redraw(true);
}
