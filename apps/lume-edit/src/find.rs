// SPDX-License-Identifier: GPL-3.0-only
//! Find, replace, and go-to-line bars for lume-edit.
//!
//! An opaque Tahoe capsule floating at the top right of the text pane, over the
//! text (it never pushes it down), every match painted yellow and the
//! current one stronger, as in TextEdit; incremental search with wrap-around, a cached
//! match counter ("N of M" / "No results", never computed in `view`), single-
//! undo Replace All, and a "Go to line" bar accepting `N` or `N:C`.

use cosmic::app::Task;
use cosmic::iced::keyboard::Modifiers;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Shadow, Vector};
use cosmic::widget;
use cosmic::{Element, font};
use cosmic_edit::Config;
use cosmic_edit::tab::EditorTab;
use cosmic_text::{Cursor, Edit, Selection};
use regex::Regex;

#[derive(Clone, Debug)]
pub enum Message {
    OpenFind,
    OpenReplace,
    OpenGoToLine,
    Close,
    SearchChanged(String),
    ReplaceChanged(String),
    Next,
    Previous,
    Replace,
    ReplaceAll,
    /// Tab in the replace bar: from one field to the other (GNOME Text Editor).
    OtherField,
    ToggleCaseSensitive,
    ToggleUseRegex,
    GoToChanged(String),
    GoToSubmit,
    Modifiers(Modifiers),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Mode {
    Closed,
    Find,
    Replace,
    GoToLine,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum MatchCount {
    #[default]
    Empty,
    Invalid,
    None,
    Matches {
        current: Option<usize>,
        total: usize,
    },
}

pub struct Find {
    mode: Mode,
    /// Which field of the replace bar has the keyboard (for Tab).
    in_replace: bool,
    search_id: widget::Id,
    replace_id: widget::Id,
    goto_id: widget::Id,
    query: String,
    replace: String,
    goto_value: String,
    count: MatchCount,
    /// Every match (up to MAX_PAINTED) and the current one, for painting.
    matches: Vec<(Cursor, Cursor)>,
    current: Option<(Cursor, Cursor)>,
    modifiers: Modifiers,
}

impl Find {
    pub fn new() -> Self {
        Self {
            mode: Mode::Closed,
            in_replace: false,
            search_id: widget::Id::unique(),
            replace_id: widget::Id::unique(),
            goto_id: widget::Id::unique(),
            query: String::new(),
            replace: String::new(),
            goto_value: String::new(),
            count: MatchCount::Empty,
            matches: Vec::new(),
            current: None,
            modifiers: Modifiers::empty(),
        }
    }

    /// Any bar (find, replace, go to line) is up.
    pub fn is_open(&self) -> bool {
        self.mode != Mode::Closed
    }

    fn is_find_open(&self) -> bool {
        matches!(self.mode, Mode::Find | Mode::Replace)
    }

    /// Closes any open bar. Returns `true` if one was open.
    pub fn close(&mut self) -> bool {
        if self.mode == Mode::Closed {
            return false;
        }
        self.mode = Mode::Closed;
        true
    }

    /// Recomputes the cached match count when the active buffer changes or
    /// tabs switch, without touching the buffer while the find bar is closed.
    pub fn on_buffer_changed(&mut self, tab: &EditorTab, config: &Config) {
        if self.is_find_open() {
            self.recount(tab, config);
        }
    }

    /// Handles a find/replace/go-to-line message.
    /// Returns `(task, buffer_edited)`.
    pub fn update<M: 'static>(
        &mut self,
        message: Message,
        tab: &EditorTab,
        config: &mut Config,
        text_box_id: &widget::Id,
    ) -> (Task<M>, bool) {
        match message {
            Message::OpenFind => {
                self.seed_from_selection(tab, config, self.mode != Mode::Find && self.mode != Mode::Replace);
                self.mode = Mode::Find;
                self.in_replace = false;
                self.recount(tab, config);
                return (focus_and_select(&self.search_id), false);
            }
            Message::OpenReplace => {
                let was_find = self.mode == Mode::Find;
                if !was_find {
                    self.seed_from_selection(tab, config, self.mode != Mode::Replace);
                }
                self.mode = Mode::Replace;
                self.recount(tab, config);
                self.in_replace = was_find && !self.query.is_empty();
                let target = if self.in_replace { &self.replace_id } else { &self.search_id };
                return (focus_and_select(target), false);
            }
            Message::OpenGoToLine => {
                self.goto_value.clear();
                self.mode = Mode::GoToLine;
                return (widget::text_input::focus(self.goto_id.clone()), false);
            }
            Message::Close => {
                if self.close() {
                    return (widget::text_input::focus(text_box_id.clone()), false);
                }
            }
            Message::SearchChanged(value) => {
                self.query = value;
                self.search_incremental(tab, config);
                self.recount(tab, config);
            }
            Message::ReplaceChanged(value) => {
                self.replace = value;
            }
            Message::Next => {
                self.step(tab, config, true);
            }
            Message::Previous => {
                self.step(tab, config, false);
            }
            Message::Replace => {
                // App::changed() recounts via on_buffer_changed when edited is true.
                let edited = self.replace_current(tab, config);
                return (Task::none(), edited);
            }
            Message::ReplaceAll => {
                let edited = self.replace_all_matches(tab, config);
                return (Task::none(), edited);
            }
            Message::OtherField => {
                if self.mode == Mode::Replace {
                    self.in_replace = !self.in_replace;
                    let target = if self.in_replace { &self.replace_id } else { &self.search_id };
                    return (focus_and_select(target), false);
                }
            }
            Message::ToggleCaseSensitive => {
                config.find_case_sensitive = !config.find_case_sensitive;
                self.search_incremental(tab, config);
                self.recount(tab, config);
            }
            Message::ToggleUseRegex => {
                config.find_use_regex = !config.find_use_regex;
                self.search_incremental(tab, config);
                self.recount(tab, config);
            }
            Message::GoToChanged(value) => {
                self.goto_value = value;
            }
            Message::GoToSubmit => {
                if let Some((line, col)) = parse_line_col(&self.goto_value) {
                    go_to_line(tab, line, col);
                    self.mode = Mode::Closed;
                    return (widget::text_input::focus(text_box_id.clone()), false);
                }
            }
            Message::Modifiers(modifiers) => {
                self.modifiers = modifiers;
            }
        }
        (Task::none(), false)
    }

    pub fn view(&self, config: &Config) -> Option<Element<'_, Message>> {
        match self.mode {
            Mode::Closed => None,
            Mode::Find => Some(self.view_find(config, false)),
            Mode::Replace => Some(self.view_find(config, true)),
            Mode::GoToLine => Some(self.view_goto()),
        }
    }

    fn view_find(&self, config: &Config, replace: bool) -> Element<'_, Message> {
        let shift = self.modifiers.shift();
        let has_matches = matches!(self.count, MatchCount::Matches { .. });

        let search_input = widget::text_input("Find…", &self.query)
            .id(self.search_id.clone())
            .on_input(Message::SearchChanged)
            .on_submit(move |_| if shift { Message::Previous } else { Message::Next })
            .on_tab(Message::OtherField)
            .width(Length::Fixed(240.0));

        let mut find_row = widget::row::with_capacity(7)
            .push(search_input)
            .spacing(4)
            .align_y(Alignment::Center);

        if let Some(label) = self.count_label() {
            find_row = find_row.push(
                widget::container(
                    widget::text::caption(label)
                        .wrapping(Wrapping::None)
                        .class(cosmic::style::Text::Custom(lume_ui::dim)),
                )
                .padding([0, 6]),
            );
        }

        find_row = find_row
            .push(lume_ui::round_button(
                "go-up-symbolic",
                has_matches.then_some(Message::Previous),
            ))
            .push(lume_ui::round_button(
                "go-down-symbolic",
                has_matches.then_some(Message::Next),
            ))
            .push(toggle_button(
                "Aa",
                "Match case",
                config.find_case_sensitive,
                Message::ToggleCaseSensitive,
            ))
            .push(toggle_button(
                ".*",
                "Regular expression",
                config.find_use_regex,
                Message::ToggleUseRegex,
            ))
            .push(lume_ui::header_button(
                widget::icon::from_name("window-close-symbolic").handle(),
                false,
                Message::Close,
            ));

        let mut col = widget::column::with_capacity(if replace { 2 } else { 1 })
            .push(find_row)
            .spacing(6);

        if replace {
            let replace_input = widget::text_input("Replace…", &self.replace)
                .id(self.replace_id.clone())
                .on_input(Message::ReplaceChanged)
                .on_submit(|_| Message::Replace)
                .on_tab(Message::OtherField)
                .width(Length::Fixed(240.0));

            let replace_row = widget::row::with_capacity(3)
                .push(replace_input)
                .push(action_button("Replace", has_matches.then_some(Message::Replace)))
                .push(action_button("Replace All", has_matches.then_some(Message::ReplaceAll)))
                .spacing(4)
                .align_y(Alignment::Center);

            col = col.push(replace_row);
        }

        top_right_card(col)
    }

    fn view_goto(&self) -> Element<'_, Message> {
        let valid = parse_line_col(&self.goto_value).is_some();
        let input = widget::text_input("Go to line (N or N:C)", &self.goto_value)
            .id(self.goto_id.clone())
            .on_input(Message::GoToChanged)
            .on_submit(|_| Message::GoToSubmit)
            .width(Length::Fixed(180.0));

        let row = widget::row::with_capacity(3)
            .push(input)
            .push(action_button("Go", valid.then_some(Message::GoToSubmit)))
            .push(lume_ui::header_button(
                widget::icon::from_name("window-close-symbolic").handle(),
                false,
                Message::Close,
            ))
            .spacing(4)
            .align_y(Alignment::Center);

        top_right_card(row)
    }

    fn count_label(&self) -> Option<String> {
        match self.count {
            MatchCount::Empty => None,
            MatchCount::Invalid => Some("Invalid regex".to_string()),
            MatchCount::None => Some("No results".to_string()),
            MatchCount::Matches { current: Some(n), total } => Some(format!("{n} of {total}")),
            MatchCount::Matches { current: None, total } => Some(format!("0 of {total}")),
        }
    }

    fn seed_from_selection(&mut self, tab: &EditorTab, config: &Config, always: bool) {
        if !always && config.find_use_regex {
            return;
        }
        let selection = tab.editor.lock().unwrap().copy_selection();
        if let Some(selection) = selection {
            let trimmed = selection.trim_matches(['\r', '\n']);
            if !trimmed.is_empty() && !trimmed.contains('\n') {
                self.query = trimmed.to_string();
            }
        }
    }

    /// Searches from the current cursor without skipping a match that starts
    /// right at the cursor (for live typing and option toggles).
    fn search_incremental(&self, tab: &EditorTab, config: &Config) {
        if self.query.is_empty() {
            let mut editor = tab.editor.lock().unwrap();
            editor.set_selection(Selection::None);
            editor.set_redraw(true);
            return;
        }
        let Ok(regex) = config.find_regex(&self.query) else {
            return;
        };
        {
            let mut editor = tab.editor.lock().unwrap();
            if let Some((start, _)) = editor.selection_bounds() {
                editor.set_cursor(start);
            }
            editor.set_selection(Selection::None);
        }
        tab.search(&regex, true, config.find_wrap_around);
        tab.editor.lock().unwrap().set_redraw(true);
    }

    fn step(&mut self, tab: &EditorTab, config: &Config, forwards: bool) {
        if self.query.is_empty() {
            return;
        }
        match config.find_regex(&self.query) {
            Ok(regex) => {
                tab.search(&regex, forwards, config.find_wrap_around);
                tab.editor.lock().unwrap().set_redraw(true);
            }
            Err(err) => {
                log::warn!("failed to compile regex {:?}: {err}", self.query);
            }
        }
        if self.is_find_open() {
            self.recount(tab, config);
        }
    }

    fn replace_current(&self, tab: &EditorTab, config: &Config) -> bool {
        if self.query.is_empty() {
            return false;
        }
        let Ok(regex) = config.find_regex(&self.query) else {
            return false;
        };
        replace_one(tab, &regex, &self.replace, config.find_use_regex, config.find_wrap_around)
    }

    fn replace_all_matches(&self, tab: &EditorTab, config: &Config) -> bool {
        if self.query.is_empty() {
            return false;
        }
        let Ok(regex) = config.find_regex(&self.query) else {
            return false;
        };
        replace_all(tab, &regex, &self.replace, config.find_use_regex)
    }

    /// What the text box paints: the matches and the current one, while the
    /// find or replace bar is up.
    pub fn painted(&self) -> Option<(&[(Cursor, Cursor)], Option<(Cursor, Cursor)>)> {
        (self.is_find_open() && !self.query.is_empty()).then_some((self.matches.as_slice(), self.current))
    }

    fn recount(&mut self, tab: &EditorTab, config: &Config) {
        self.matches.clear();
        self.current = None;
        if self.query.is_empty() {
            self.count = MatchCount::Empty;
            return;
        }
        let Ok(regex) = config.find_regex(&self.query) else {
            self.count = MatchCount::Invalid;
            return;
        };
        let editor = tab.editor.lock().unwrap();
        let cursor = editor.cursor();
        let sel_bounds = editor.selection_bounds();
        let mut total = 0usize;
        let mut current = None;
        editor.with_buffer(|buffer| {
            for (line_i, line) in buffer.lines.iter().enumerate() {
                for m in regex.find_iter(line.text()) {
                    total += 1;
                    let range = (Cursor::new(line_i, m.start()), Cursor::new(line_i, m.end()));
                    if self.matches.len() < MAX_PAINTED && m.start() != m.end() {
                        self.matches.push(range);
                    }
                    if current.is_none() {
                        let exact_sel = sel_bounds.is_some_and(|(s, e)| {
                            s.line == line_i && e.line == line_i && s.index == m.start() && e.index == m.end()
                        });
                        let at_cursor = sel_bounds.is_none() && cursor.line == line_i && cursor.index == m.start();
                        if exact_sel || at_cursor {
                            current = Some(total);
                            self.current = Some(range);
                        }
                    }
                }
            }
        });
        self.count = if total == 0 {
            MatchCount::None
        } else {
            MatchCount::Matches { current, total }
        };
    }
}

fn focus_and_select<M: 'static>(id: &widget::Id) -> Task<M> {
    Task::batch([
        widget::text_input::focus(id.clone()),
        widget::text_input::select_all(id.clone()),
    ])
}

/// Matches painted at most (the count goes on past it).
const MAX_PAINTED: usize = 10_000;

/// The match colors, under the text: every match, then the current one.
/// TextEdit's yellow; in dark mode a deep olive keeps the light text legible.
pub fn match_colors(dark: bool) -> (cosmic_text::Color, cosmic_text::Color) {
    if dark {
        (cosmic_text::Color::rgba(128, 110, 16, 120), cosmic_text::Color::rgba(150, 128, 10, 255))
    } else {
        (cosmic_text::Color::rgba(255, 222, 0, 110), cosmic_text::Color::rgba(255, 214, 0, 255))
    }
}

const CAPSULE_RADIUS: f32 = 24.0;

/// The bar as a macOS Tahoe capsule, in the OPAQUE material of
/// lume_ui::glass (F0, frente/f0-fundacao): its `Look::new(dark, Opaque)`
/// fill, outline and shadow, the rim as one hairline (the directional rim
/// comes with the real `glass::capsule`, which takes this one's place when
/// it reaches main). No translucency of the app's own.
fn capsule(theme: &cosmic::Theme) -> cosmic::iced::widget::container::Style {
    let dark = theme.cosmic().is_dark;
    let (fill, rim, shadow, fg) = if dark {
        (Color::from_rgb8(0x2C, 0x2C, 0x2F), Color::from_rgba(1.0, 1.0, 1.0, 0.14), 110.0 / 255.0, Color::from_rgb8(235, 235, 240))
    } else {
        // White on the white pane: the outline (9% black) and the shadow carry its shape.
        (Color::WHITE, Color::from_rgb8(232, 232, 232), 0.16, Color::from_rgb8(0x1D, 0x1D, 0x1F))
    };
    cosmic::iced::widget::container::Style {
        background: Some(Background::Color(fill)),
        text_color: Some(fg),
        icon_color: Some(fg),
        border: Border { radius: CAPSULE_RADIUS.into(), width: 1.0, color: rim },
        shadow: Shadow { color: Color::from_rgba(0.0, 0.0, 0.0, shadow), offset: Vector::new(0.0, 6.0), blur_radius: 22.0 },
        ..Default::default()
    }
}

/// The capsule at the top right, over the text. It takes the pointer where
/// it is drawn (a click on its empty glass does not reach the text below),
/// nowhere else.
fn top_right_card<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    let card = widget::container(content)
        .padding([8, 14])
        .class(cosmic::style::Container::Custom(Box::new(capsule)));
    let card = cosmic::iced::widget::mouse_area(card).interaction(cosmic::iced::mouse::Interaction::Idle);
    widget::container(card)
        .padding([10, 14])
        .width(Length::Fill)
        .align_x(Alignment::End)
        .into()
}

fn toggle_button<'a>(label: &'static str, tip: &'static str, active: bool, on_press: Message) -> Element<'a, Message> {
    let text = widget::text::caption(label).font(font::semibold());
    let btn = widget::button::custom(widget::container(text).center(Length::Fill))
        .width(30)
        .height(30)
        .padding(0)
        .class(lume_ui::flat_class(if active { 0.14 } else { 0.0 }, lume_ui::tokens::RADIUS_CTL))
        .on_press(on_press);
    widget::tooltip(btn, widget::text::body(tip), widget::tooltip::Position::Bottom).into()
}

fn action_button<'a>(label: &'static str, on_press: Option<Message>) -> Element<'a, Message> {
    let text = widget::text::body(label).wrapping(Wrapping::None);
    let text = if on_press.is_some() {
        text
    } else {
        text.class(cosmic::style::Text::Custom(lume_ui::dim))
    };
    widget::button::custom(widget::container(text).center_y(Length::Fill))
        .height(30)
        .padding([0, 10])
        .class(lume_ui::flat_class(0.08, lume_ui::tokens::RADIUS_CTL))
        .on_press_maybe(on_press)
        .into()
}

fn expand_replacement(caps: &regex::Captures<'_>, replacement: &str, use_regex: bool) -> String {
    if use_regex {
        let mut dst = String::new();
        caps.expand(replacement, &mut dst);
        dst
    } else {
        replacement.to_string()
    }
}

/// Replaces the current selected match (or the next match at/after the cursor)
/// in one change, then advances the selection to the following match.
fn replace_one(tab: &EditorTab, regex: &Regex, replacement: &str, use_regex: bool, wrap_around: bool) -> bool {
    let replaced = {
        let mut editor = tab.editor.lock().unwrap();
        let mut target: Option<(usize, usize, usize, String)> = None;

        if let Some((start, end)) = editor.selection_bounds()
            && start.line == end.line
        {
            target = editor.with_buffer(|buffer| {
                let text = buffer.lines.get(start.line)?.text();
                regex.captures_iter(text).find_map(|caps| {
                    let m = caps.get(0)?;
                    (m.start() == start.index && m.end() == end.index)
                        .then(|| (start.line, m.start(), m.end(), expand_replacement(&caps, replacement, use_regex)))
                })
            });
        }

        if target.is_none() {
            let start_cursor = editor.cursor();
            let mut line_i = start_cursor.line;
            let mut wrapped = false;
            let line_count = editor.with_buffer(|buffer| buffer.lines.len());
            while line_i < line_count {
                target = editor.with_buffer(|buffer| {
                    let text = buffer.lines[line_i].text();
                    regex.captures_iter(text).find_map(|caps| {
                        let m = caps.get(0)?;
                        let ok = line_i != start_cursor.line
                            || m.start() >= start_cursor.index
                            || (m.start() < start_cursor.index && wrapped);
                        ok.then(|| (line_i, m.start(), m.end(), expand_replacement(&caps, replacement, use_regex)))
                    })
                });
                if target.is_some() {
                    break;
                }
                line_i += 1;
                if wrap_around && !wrapped && line_i == line_count {
                    line_i = 0;
                    wrapped = true;
                }
            }
        }

        if let Some((line_i, start, end, repl)) = target {
            let start_cursor = Cursor::new(line_i, start);
            let end_cursor = Cursor::new(line_i, end);
            editor.start_change();
            if start != end {
                editor.delete_range(start_cursor, end_cursor);
            }
            let after = if repl.is_empty() {
                start_cursor
            } else {
                editor.insert_at(start_cursor, &repl, None)
            };
            editor.set_cursor(after);
            editor.set_selection(Selection::None);
            editor.finish_change();
            editor.set_redraw(true);
            true
        } else {
            false
        }
    };

    if replaced {
        tab.search(regex, true, wrap_around);
        tab.editor.lock().unwrap().set_redraw(true);
    }
    replaced
}

/// Replaces every match in the buffer inside a single undoable change.
fn replace_all(tab: &EditorTab, regex: &Regex, replacement: &str, use_regex: bool) -> bool {
    let mut editor = tab.editor.lock().unwrap();
    let mut matches: Vec<(usize, usize, usize, String)> = Vec::new();
    editor.with_buffer(|buffer| {
        for (line_i, line) in buffer.lines.iter().enumerate() {
            let text = line.text();
            for caps in regex.captures_iter(text) {
                if let Some(m) = caps.get(0) {
                    let repl = expand_replacement(&caps, replacement, use_regex);
                    if m.start() != m.end() || !repl.is_empty() {
                        matches.push((line_i, m.start(), m.end(), repl));
                    }
                }
            }
        }
    });
    if matches.is_empty() {
        return false;
    }

    editor.start_change();
    let mut final_cursor = editor.cursor();
    // Apply from bottom to top so earlier line/byte offsets remain valid even
    // when replacements change length or insert newlines.
    for (line_i, start, end, repl) in matches.into_iter().rev() {
        let start_cursor = Cursor::new(line_i, start);
        let end_cursor = Cursor::new(line_i, end);
        if start != end {
            editor.delete_range(start_cursor, end_cursor);
        }
        final_cursor = if repl.is_empty() {
            start_cursor
        } else {
            editor.insert_at(start_cursor, &repl, None)
        };
    }
    editor.set_cursor(final_cursor);
    editor.set_selection(Selection::None);
    editor.finish_change();
    editor.set_redraw(true);
    true
}

/// Parses 1-based `N` or `N:C` input for Go to line.
fn parse_line_col(input: &str) -> Option<(usize, Option<usize>)> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }
    match trimmed.split_once(':') {
        None => Some((trimmed.parse().ok()?, None)),
        Some((line, col)) => {
            let line = line.trim().parse().ok()?;
            let col = col.trim();
            let col = if col.is_empty() { None } else { Some(col.parse().ok()?) };
            Some((line, col))
        }
    }
}

/// Moves the cursor to a 1-based line and optional 1-based column and scrolls
/// the buffer so the target line is visible.
fn go_to_line(tab: &EditorTab, line_1: usize, col_1: Option<usize>) {
    let mut editor = tab.editor.lock().unwrap();
    let target = editor.with_buffer(|buffer| {
        let last_line = buffer.lines.len().saturating_sub(1);
        let line_idx = line_1.saturating_sub(1).min(last_line);
        let byte_idx = buffer
            .lines
            .get(line_idx)
            .map(|line| {
                let text = line.text();
                let col_chars = col_1.unwrap_or(1).saturating_sub(1);
                text.char_indices().nth(col_chars).map(|(i, _)| i).unwrap_or(text.len())
            })
            .unwrap_or(0);
        Cursor::new(line_idx, byte_idx)
    });
    let same = editor.cursor() == target;
    editor.set_selection(Selection::None);
    editor.set_cursor(target);
    if same {
        // `set_cursor` only flags a scroll when the cursor changes; if the
        // user scrolled away from the current line, scroll back explicitly.
        editor.with_buffer_mut(|buffer| {
            let mut scroll = buffer.scroll();
            scroll.line = target.line;
            buffer.set_scroll(scroll);
        });
    }
    editor.set_redraw(true);
}
