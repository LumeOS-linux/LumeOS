// SPDX-License-Identifier: GPL-3.0-only

use cosmic::{iced::advanced::graphics::text::font_system, widget::icon};
use cosmic_files::mime_icon::{FALLBACK_MIME_ICON, mime_for_path, mime_icon};
use cosmic_text::{
    Attrs, Buffer, Cursor, Edit, LineEnding, LineIter, Selection, Shaping, SyntaxEditor, ViEditor,
    Wrap,
};
use regex::Regex;
use std::{
    fs,
    io::{self, Write},
    path::{self, PathBuf},
    process::{Command, Stdio},
    sync::{Arc, Mutex},
};

use crate::{Config, SYNTAX_SYSTEM, fl, git::GitDiff};

/// Strips one trailing line ending for display (the final newline is implicit).
pub fn shown_text(text: &str) -> &str {
    text.strip_suffix("\r\n").or_else(|| text.strip_suffix('\n')).unwrap_or(text)
}

/// The one it strips.
fn last_ending(text: &str) -> Option<LineEnding> {
    match &text[shown_text(text).len()..] {
        "\n" => Some(LineEnding::Lf),
        "\r\n" => Some(LineEnding::CrLf),
        _ => None,
    }
}

/// The text with its final newline: `last`, or as new lines end.
pub fn editor_text(editor: &ViEditor<'static, 'static>, last: Option<LineEnding>) -> String {
    editor.with_buffer(|buffer| {
        let mut text = String::new();
        for line in buffer.lines.iter() {
            text.push_str(line.text());
            text.push_str(line.ending().as_str());
        }
        let last = last.unwrap_or(editor.new_line()).as_str();
        if !text.is_empty() && !text.ends_with('\n') && !text.ends_with(last) {
            text.push_str(last);
        }
        text
    })
}

/// How the lines of `text` end, for the ones written into it: as the first.
fn new_line(text: &str) -> LineEnding {
    match LineIter::new(text).next() {
        Some((_, LineEnding::None)) | None => LineEnding::Lf,
        Some((_, ending)) => ending,
    }
}

#[allow(clippy::large_enum_variant)]
pub enum Tab {
    Editor(EditorTab),
    GitDiff(GitDiffTab),
}

impl Tab {
    pub fn title(&self) -> String {
        match self {
            Self::Editor(tab) => tab.title(),
            Self::GitDiff(tab) => tab.title.clone(),
        }
    }
}

pub struct GitDiffTab {
    pub title: String,
    pub diff: GitDiff,
}

pub struct EditorTab {
    pub path_opt: Option<PathBuf>,
    /// How the file's last line ended: it is not in the buffer.
    pub last_ending: Option<LineEnding>,
    attrs: Attrs<'static>,
    pub editor: Mutex<ViEditor<'static, 'static>>,
    pub context_menu_open: bool,
    pub zoom_adj: i8,
}

impl EditorTab {
    pub fn new(config: &Config) -> Self {
        let attrs = crate::monospace_attrs();
        let zoom_adj = Default::default();
        let mut buffer = Buffer::new_empty(config.metrics(zoom_adj));
        // Set a minimal size before it is updated by draw
        buffer.set_size(Some(0.0), Some(0.0));
        buffer.set_text("", &attrs, Shaping::Advanced, None);

        let syntax_system = SYNTAX_SYSTEM.get().unwrap();
        let buffer = Arc::new(buffer);
        let editor = SyntaxEditor::new(buffer.clone(), syntax_system, config.syntax_theme())
            .or_else(|| {
                let dark = config.app_theme.theme().theme_type.is_dark();
                let theme = if dark { "COSMIC Dark" } else { "COSMIC Light" };
                SyntaxEditor::new(buffer, syntax_system, theme)
            })
            .unwrap();

        let mut tab = Self {
            path_opt: None,
            last_ending: None,
            attrs,
            editor: Mutex::new(ViEditor::new(editor)),
            context_menu_open: false,
            zoom_adj,
        };

        // Update any other config settings
        tab.set_config(config);

        tab
    }

    pub fn set_config(&mut self, config: &Config) {
        let mut editor = self.editor.lock().unwrap();
        let mut font_system = font_system().write().unwrap();
        let mut editor = editor.borrow_with(font_system.raw());
        editor.set_auto_indent(config.auto_indent);
        editor.set_passthrough(!config.vim_bindings);
        editor.set_tab_width(config.tab_width);
        editor.with_buffer_mut(|buffer| {
            buffer.set_wrap(if config.word_wrap {
                Wrap::WordOrGlyph
            } else {
                Wrap::None
            })
        });
        //TODO: dynamically discover light/dark changes
        editor.update_theme(config.syntax_theme());
    }

    /// A file that is not there is a new one; any other error is returned, and
    /// the tab is left empty and with no path.
    pub fn open(&mut self, path: PathBuf) -> io::Result<()> {
        let mut editor = self.editor.lock().unwrap();
        let mut font_system = font_system().write().unwrap();
        let mut editor = editor.borrow_with(font_system.raw());
        let absolute = match fs::canonicalize(&path) {
            Ok(ok) => ok,
            Err(err) => match path::absolute(&path) {
                Ok(ok) => ok,
                Err(_) => {
                    log::error!("failed to canonicalize {:?}: {}", path, err);
                    path
                }
            },
        };
        match editor.load_text(&absolute, self.attrs.clone()) {
            Ok(()) => {
                // Keep the final newline implicit (matching `shown_text` / `editor_text`).
                if let Ok(raw) = fs::read_to_string(&absolute) {
                    editor.set_new_line(new_line(&raw));
                    self.last_ending = last_ending(&raw);
                    let shown = shown_text(&raw);
                    if shown.len() != raw.len() {
                        editor.with_buffer_mut(|buffer| {
                            buffer.set_text(shown, &self.attrs, Shaping::Advanced, None);
                        });
                        editor.set_changed(false);
                    }
                }
                log::info!("opened {:?}", absolute);
                self.path_opt = Some(absolute);
            }
            Err(err) => {
                if err.kind() == io::ErrorKind::NotFound {
                    log::warn!("opened non-existant file {:?}", absolute);
                    self.path_opt = Some(absolute);
                    editor.set_changed(true);
                } else {
                    log::error!("failed to open {:?}: {}", absolute, err);
                    self.path_opt = None;
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    /// On an error the text stays as it was.
    pub fn reload(&mut self) -> io::Result<()> {
        let mut editor = self.editor.lock().unwrap();
        let mut font_system = font_system().write().unwrap();
        let mut editor = editor.borrow_with(font_system.raw());
        if let Some(path) = &self.path_opt {
            // Save scroll
            let scroll = editor.with_buffer(|buffer| buffer.scroll());
            //TODO: save/restore more?

            match std::fs::read_to_string(path) {
                Ok(file_content) => {
                    log::info!("reloaded {:?}", path);

                    editor.set_new_line(new_line(&file_content));
                    self.last_ending = last_ending(&file_content);
                    let shown = shown_text(&file_content);
                    let Some((del_start, del_end, insert_text)) =
                        editor.with_buffer(|buffer| diff_reload(buffer, shown))
                    else {
                        log::info!("text not changed");
                        editor.save_point();
                        return Ok(());
                    };

                    // Store only the changed middle as a single change for undo
                    editor.start_change();

                    if del_start != del_end {
                        editor.delete_range(del_start, del_end);
                    }
                    if !insert_text.is_empty() {
                        editor.insert_at(del_start, &insert_text, None);
                    }

                    // Adjust cursor to closest position
                    let mut cursor = editor.cursor();
                    editor.with_buffer(|buffer| {
                        cursor.line = cursor.line.min(buffer.lines.len().saturating_sub(1));
                        cursor.index = if let Some(line) = buffer.lines.get(cursor.line) {
                            let mut closest = line.text().len();
                            for (i, _) in line.text().char_indices().rev() {
                                if i >= cursor.index {
                                    closest = i;
                                } else {
                                    // i < cursor.index
                                    if cursor.index - i < closest - cursor.index {
                                        closest = i;
                                    }
                                    break;
                                }
                            }
                            closest
                        } else {
                            0
                        }
                    });
                    editor.set_cursor(cursor);

                    editor.finish_change();
                    editor.save_point();
                }
                Err(err) => {
                    log::error!("failed to reload {:?}: {}", path, err);
                    return Err(err);
                }
            }

            // Restore scroll
            editor.with_buffer_mut(|buffer| buffer.set_scroll(scroll));
        } else {
            log::warn!("tried to reload with no path");
        }
        Ok(())
    }

    pub fn save(&mut self) {
        if let Some(path) = &self.path_opt {
            let mut editor = self.editor.lock().unwrap();
            let text = editor_text(&editor, self.last_ending);
            match fs::write(path, &text) {
                Ok(()) => {
                    editor.save_point();
                    log::info!("saved {:?}", path);
                }
                Err(err) => {
                    if err.kind() == std::io::ErrorKind::PermissionDenied {
                        log::warn!("Permission denied. Attempting to save with pkexec.");

                        if let Ok(mut output) = Command::new("pkexec")
                            .arg("tee")
                            .arg(path)
                            .stdin(Stdio::piped())
                            .stdout(Stdio::null()) // Redirect stdout to /dev/null
                            .stderr(Stdio::inherit()) // Retain stderr for error visibility
                            .spawn()
                        {
                            if let Some(mut stdin) = output.stdin.take() {
                                if let Err(e) = stdin.write_all(text.as_bytes()) {
                                    log::error!("Failed to write to stdin: {}", e);
                                }
                            } else {
                                log::error!("Failed to access stdin of pkexec process.");
                            }

                            // Ensure the child process is reaped
                            match output.wait() {
                                Ok(status) => {
                                    if status.success() {
                                        // Mark the editor's state as saved if the process succeeds
                                        editor.save_point();
                                        log::info!("File saved successfully with pkexec.");
                                    } else {
                                        log::error!(
                                            "pkexec process exited with a non-zero status: {:?}",
                                            status
                                        );
                                    }
                                }
                                Err(e) => {
                                    log::error!("Failed to wait on pkexec process: {}", e);
                                }
                            }
                        } else {
                            log::error!(
                                "Failed to spawn pkexec process. Check permissions or path."
                            );
                        }
                    }
                }
            }
        } else {
            log::warn!("tab has no path yet");
        }
    }

    pub fn changed(&self) -> bool {
        let editor = self.editor.lock().unwrap();
        editor.changed()
    }

    pub fn icon(&self, size: u16) -> icon::Icon {
        match &self.path_opt {
            Some(path) => icon::icon(mime_icon(mime_for_path(path, None, false), size)).size(size),
            None => icon::from_name(FALLBACK_MIME_ICON).size(size).icon(),
        }
    }

    pub fn title(&self) -> String {
        //TODO: show full title when there is a conflict
        if let Some(path) = &self.path_opt {
            match path.file_name() {
                Some(file_name_os) => match file_name_os.to_str() {
                    Some(file_name) => match file_name {
                        "mod.rs" => title_with_parent(path, file_name),
                        _ => file_name.to_string(),
                    },
                    None => format!("{}", path.display()),
                },
                None => format!("{}", path.display()),
            }
        } else {
            fl!("new-document")
        }
    }

    pub fn replace(&self, regex: &Regex, replace: &str, wrap_around: bool) -> bool {
        let mut editor = self.editor.lock().unwrap();
        let mut cursor = editor.cursor();
        let mut wrapped = false; // Keeps track of whether the search has wrapped around yet.
        let start_line = cursor.line;
        while cursor.line < editor.with_buffer(|buffer| buffer.lines.len()) {
            if let Some((index, len)) = editor.with_buffer(|buffer| {
                regex
                    .find_iter(buffer.lines[cursor.line].text())
                    .filter_map(|m| {
                        if cursor.line != start_line
                            || m.start() >= cursor.index
                            || m.start() < cursor.index && wrapped
                        {
                            Some((m.start(), m.len()))
                        } else {
                            None
                        }
                    })
                    .next()
            }) {
                cursor.index = index;
                let mut end = cursor;
                end.index = index + len;

                editor.start_change();
                // if index = 0 and len = 0, we are targeting and deleting an empty line
                // we'll move either cursor or end to delete the newline
                if index == 0 && len == 0 {
                    if cursor.line > 0 {
                        // move the cursor up one line
                        cursor.line -= 1;
                        cursor.index =
                            editor.with_buffer(|buffer| buffer.lines[cursor.line].text().len());
                    } else if cursor.line + 1 < editor.with_buffer(|buffer| buffer.lines.len()) {
                        // move the end down one line
                        end.line += 1;
                        end.index = 0;
                    }
                }
                editor.delete_range(cursor, end);
                cursor = editor.insert_at(cursor, replace, None);
                editor.set_cursor(cursor);
                // Need to disable selection to prevent the new cursor showing selection to old location
                editor.set_selection(Selection::None);
                editor.finish_change();
                return true;
            }

            cursor.line += 1;

            // If we haven't wrapped yet and we've reached the last line, reset cursor line to 0 and
            // set wrapped to true so we don't wrap again
            if wrap_around
                && !wrapped
                && cursor.line == editor.with_buffer(|buffer| buffer.lines.len())
            {
                cursor.line = 0;
                wrapped = true;
            }
        }
        false
    }

    pub fn zoom_adj(&self) -> i8 {
        self.zoom_adj
    }

    pub fn set_zoom_adj(&mut self, value: i8) {
        self.zoom_adj = value;
    }

    // Code adapted from cosmic-text ViEditor search
    pub fn search(&self, regex: &Regex, forwards: bool, wrap_around: bool) -> bool {
        let mut editor = self.editor.lock().unwrap();
        let mut cursor = editor.cursor();
        let mut wrapped = false; // Keeps track of whether the search has wrapped around yet.
        let start_line = cursor.line;
        let current_selection = editor.selection();

        if forwards {
            while cursor.line < editor.with_buffer(|buffer| buffer.lines.len()) {
                if let Some((start, end)) = editor.with_buffer(|buffer| {
                    regex
                        .find_iter(buffer.lines[cursor.line].text())
                        .filter_map(|m| {
                            if cursor.line != start_line
                                || m.start() > cursor.index
                                || m.start() == cursor.index && current_selection == Selection::None
                                || m.start() < cursor.index && wrapped
                            {
                                Some((m.start(), m.end()))
                            } else {
                                None
                            }
                        })
                        .next()
                }) {
                    cursor.index = start;
                    editor.set_cursor(cursor);

                    // Highlight searched text
                    let selection = Selection::Normal(Cursor::new(cursor.line, end));
                    editor.set_selection(selection);

                    return true;
                }

                cursor.line += 1;

                // If we haven't wrapped yet and we've reached the last line, reset cursor line to 0 and
                // set wrapped to true so we don't wrap again
                if wrap_around
                    && !wrapped
                    && cursor.line == editor.with_buffer(|buffer| buffer.lines.len())
                {
                    cursor.line = 0;
                    wrapped = true;
                }
            }
        } else {
            cursor.line += 1;
            while cursor.line > 0 {
                cursor.line -= 1;

                if let Some((start, end)) = editor.with_buffer(|buffer| {
                    regex
                        .find_iter(buffer.lines[cursor.line].text())
                        .filter_map(|m| {
                            if cursor.line != start_line
                                || m.start() < cursor.index
                                || m.start() == cursor.index && current_selection == Selection::None
                                || m.start() > cursor.index && wrapped
                            {
                                Some((m.start(), m.end()))
                            } else {
                                None
                            }
                        })
                        .last()
                }) {
                    cursor.index = start;
                    editor.set_cursor(cursor);

                    // Highlight searched text
                    let selection = Selection::Normal(Cursor::new(cursor.line, end));
                    editor.set_selection(selection);

                    return true;
                }

                // If we haven't wrapped yet and we've reached the first line, reset cursor line to the
                // last line and set wrapped to true so we don't wrap again
                if wrap_around && !wrapped && cursor.line == 0 {
                    cursor.line = editor.with_buffer(|buffer| buffer.lines.len());
                    wrapped = true;
                }
            }
        }
        false
    }
}

/// Includes parent name in tab title
///
/// Useful for distinguishing between Rust modules named `mod.rs`
fn title_with_parent(path: &std::path::Path, file_name: &str) -> String {
    let parent_name = path
        .parent()
        .and_then(|path| path.file_name())
        .and_then(|os_str| os_str.to_str());

    match parent_name {
        Some(parent) => [parent, "/", file_name].concat(),
        None => file_name.to_string(),
    }
}

fn parse_lines(text: &str) -> Vec<(&str, LineEnding)> {
    let mut lines: Vec<(&str, LineEnding)> = LineIter::new(text)
        .map(|(range, ending)| (&text[range], ending))
        .collect();
    if lines
        .last()
        .map_or(LineEnding::default(), |&(_, ending)| ending)
        != LineEnding::None
    {
        lines.push(("", LineEnding::None));
    }
    lines
}

fn concat_lines(lines: &[(&str, LineEnding)]) -> String {
    let cap: usize = lines
        .iter()
        .map(|(text, ending)| text.len() + ending.as_str().len())
        .sum();
    let mut out = String::with_capacity(cap);
    for &(text, ending) in lines {
        out.push_str(text);
        out.push_str(ending.as_str());
    }
    out
}

/// Computes the minimal `(delete_start, delete_end, insert_text)` edit that
/// turns `buffer` into `new_text` by skipping identical leading and trailing
/// lines. Returns `None` when the buffer already matches `new_text`.
fn diff_reload(buffer: &Buffer, new_text: &str) -> Option<(Cursor, Cursor, String)> {
    let old = &buffer.lines;
    let new = parse_lines(new_text);
    let old_len = old.len();
    let new_len = new.len();

    if old_len == 0 {
        return Some((Cursor::new(0, 0), Cursor::new(0, 0), new_text.to_string()));
    }

    let mut prefix = 0;
    while prefix < old_len
        && prefix < new_len
        && old[prefix].text() == new[prefix].0
        && old[prefix].ending() == new[prefix].1
    {
        prefix += 1;
    }
    if prefix == old_len && prefix == new_len {
        return None;
    }

    let max_suffix = (old_len - prefix).min(new_len - prefix);
    let mut suffix = 0;
    while suffix < max_suffix {
        let oi = old_len - 1 - suffix;
        let ni = new_len - 1 - suffix;
        if old[oi].text() == new[ni].0 && old[oi].ending() == new[ni].1 {
            suffix += 1;
        } else {
            break;
        }
    }

    let old_end = old_len - suffix;
    let new_end = new_len - suffix;

    if suffix > 0 {
        // Every changed line lies strictly before `old[old_end] == new[new_end]`,
        // so both deleted and inserted slices end with a line terminator.
        let start = Cursor::new(prefix, 0);
        let end = Cursor::new(old_end, 0);
        let insert = concat_lines(&new[prefix..new_end]);
        return Some((start, end, insert));
    }

    if prefix == old_len || prefix == new_len {
        prefix = prefix.saturating_sub(1);
    }

    // Pure append at the end (e.g. a growing log): `old[prefix]` is the final
    // line and its text still matches `new[prefix]`.
    if prefix + 1 == old_len && old[prefix].text() == new[prefix].0 {
        let start = Cursor::new(prefix, old[prefix].text().len());
        let mut insert = String::from(new[prefix].1.as_str());
        insert.push_str(&concat_lines(&new[prefix + 1..new_len]));
        return Some((start, start, insert));
    }

    // Pure truncation at the end: `new[prefix]` is the new final line and its
    // text matches `old[prefix]`.
    if prefix + 1 == new_len && old[prefix].text() == new[prefix].0 {
        let start = Cursor::new(prefix, old[prefix].text().len());
        let end = Cursor::new(old_len - 1, old[old_len - 1].text().len());
        return Some((start, end, String::new()));
    }

    let start = Cursor::new(prefix, 0);
    let end = Cursor::new(old_len - 1, old[old_len - 1].text().len());
    let insert = concat_lines(&new[prefix..new_len]);
    Some((start, end, insert))
}
