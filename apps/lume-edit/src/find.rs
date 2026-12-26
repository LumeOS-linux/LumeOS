// SPDX-License-Identifier: GPL-3.0-only
//! Find, replace, and go-to-line bars for lume-edit.
//!
//! A bar that comes down between the tabs and the text, which it moves down
//! rather than cover, so it never hides a match: every match painted yellow
//! and the current one stronger, as in TextEdit; incremental search with
//! wrap-around, a cached match counter ("N of M" / "No results", never
//! computed in `view`), single-undo Replace All, and a "Go to line" bar
//! accepting `N` or `N:C`.

use std::time::Instant;

use cosmic::app::Task;
use cosmic::iced::font::Weight;
use cosmic::iced::keyboard::Modifiers;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Color, Length};
use cosmic::widget;
use cosmic::Element;
use cosmic_edit::Config;
use cosmic_edit::tab::EditorTab;
use cosmic_text::{Cursor, Edit, Selection, with_new_lines};
use lume_ui::glass;
use lume_ui::symbol::{Symbol, sym, symbol};
use lume_ui::text::{self, Style};
use lume_ui::told;
use regex::Regex;

use crate::chrome::{self, Slide};
use crate::nevoa;
use crate::view::{ACCENT_LINE, Look};

#[derive(Clone, Debug)]
pub enum Message {
    OpenFind,
    OpenReplace,
    OpenGoToLine,
    /// The bar's pencil: the replace row, or without it.
    ToggleReplace,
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
    /// A field has the keyboard, by a click in it.
    Focused(Field),
}

#[derive(Clone, Copy, Debug)]
pub enum Field {
    Search,
    Replace,
    Line,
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

/// A row of the bar, and the room under the last one.
const ROW_H: f32 = 36.0;
const UNDER: f32 = 4.0;
/// A field, as tall as the toolbar's capsules.
const FIELD_H: f32 = glass::CAPSULE_H;
/// The buttons' column, the same in both rows.
const BUTTONS_W: f32 = 172.0;

impl Mode {
    fn height(self) -> f32 {
        if lume_ui::tokens::now().nevoa() {
            return match self {
                Mode::Closed => 0.0,
                Mode::Find | Mode::GoToLine => nevoa::find_height(1),
                Mode::Replace => nevoa::find_height(2),
            };
        }
        match self {
            Mode::Closed => 0.0,
            Mode::Find | Mode::GoToLine => ROW_H + UNDER,
            Mode::Replace => 2.0 * ROW_H + UNDER,
        }
    }
}

pub struct Find {
    mode: Mode,
    /// What the bar shows: the mode, or the last one while it goes up.
    shown: Mode,
    slide: Slide,

    /// Which field of the replace bar has the keyboard (for Tab).
    in_replace: bool,
    /// The field that has the keyboard, or had it until a press outside.
    keyboard: Option<Field>,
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
            shown: Mode::Closed,
            slide: Slide::at(0.0),
            in_replace: false,
            keyboard: None,
            // Named, as each may stand where another was: a unique one would be
            // taken over by it, and the keyboard asked for in vain.
            search_id: widget::Id::new("find"),
            replace_id: widget::Id::new("replace"),
            goto_id: widget::Id::new("line"),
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

    #[cfg(test)]
    pub fn query(&self) -> &str {
        &self.query
    }

    /// Whether what is open is the search, and not where to go to a line.
    pub fn is_find_open(&self) -> bool {
        matches!(self.mode, Mode::Find | Mode::Replace)
    }

    /// The field that the keyboard is of, when it is not of the text.
    pub fn keyboard(&self) -> Option<&widget::Id> {
        self.keyboard.filter(|_| self.is_open()).map(|field| self.id_of(field))
    }

    /// `id` has the keyboard: it is of a field, if it is one of them.
    pub fn focused(&mut self, id: &widget::Id) {
        let fields = [Field::Search, Field::Replace, Field::Line];
        if let Some(field) = fields.into_iter().find(|field| self.id_of(*field) == id) {
            self.keyboard = Some(field);
            self.in_replace = matches!(field, Field::Replace);
        }
    }

    /// The text has the keyboard.
    pub fn text_focused(&mut self) {
        self.keyboard = None;
    }

    /// Closes any open bar. Returns `true` if one was open.
    pub fn close(&mut self) -> bool {
        if self.mode == Mode::Closed {
            return false;
        }
        self.set_mode(Mode::Closed);
        self.keyboard = None;
        true
    }

    fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        if mode != Mode::Closed {
            self.shown = mode;
        }
        self.slide.go(mode.height(), Instant::now());
    }

    /// The bar is on its way: frames are wanted.
    pub fn moving(&self, now: Instant) -> bool {
        self.slide.running(now)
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
                self.set_mode(Mode::Find);
                self.in_replace = false;
                self.keyboard = Some(Field::Search);
                self.recount(tab, config);
                return (focus_and_select(&self.search_id), false);
            }
            Message::OpenReplace => {
                let was_find = self.mode == Mode::Find;
                if !was_find {
                    self.seed_from_selection(tab, config, self.mode != Mode::Replace);
                }
                self.set_mode(Mode::Replace);
                self.recount(tab, config);
                self.in_replace = was_find && !self.query.is_empty();
                self.keyboard = Some(if self.in_replace { Field::Replace } else { Field::Search });
                let target = if self.in_replace { &self.replace_id } else { &self.search_id };
                return (focus_and_select(target), false);
            }
            Message::OpenGoToLine => {
                self.goto_value.clear();
                self.set_mode(Mode::GoToLine);
                self.keyboard = Some(Field::Line);
                return (widget::text_input::focus(self.goto_id.clone()), false);
            }
            Message::ToggleReplace => {
                if self.mode != Mode::Replace {
                    return self.update(Message::OpenReplace, tab, config, text_box_id);
                }
                // The search goes on as it is.
                self.set_mode(Mode::Find);
                self.in_replace = false;
                self.keyboard = Some(Field::Search);
                return (widget::text_input::focus(self.search_id.clone()), false);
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
                    self.keyboard = Some(if self.in_replace { Field::Replace } else { Field::Search });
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
                    self.set_mode(Mode::Closed);
                    return (widget::text_input::focus(text_box_id.clone()), false);
                }
            }
            Message::Focused(field) => self.keyboard = Some(field),
            Message::Modifiers(modifiers) => {
                self.modifiers = modifiers;
            }
        }
        (Task::none(), false)
    }

    /// The bar, as far down as it is. Always an element, so that what is
    /// beside it keeps its place (and the text box its state).
    pub fn view(&self, config: &Config, look: &Look) -> Element<'_, Message> {
        let height = self.slide.value(Instant::now());
        if height <= 0.0 {
            return widget::Space::new().into();
        }
        let rows = match self.shown {
            Mode::Closed => widget::column::with_capacity(0),
            Mode::Find => self.view_find(config, false, look),
            // The replace row waits for its room when the bar goes up.
            Mode::Replace => self.view_find(config, true, look),
            Mode::GoToLine => self.view_goto(look),
        };
        widget::container(rows).width(Length::Fill).height(height).clip(true).into()
    }

    fn view_find(&self, config: &Config, replace: bool, look: &Look) -> widget::Column<'_, Message, cosmic::Theme> {
        let shift = self.modifiers.shift();
        let found = matches!(self.count, MatchCount::Matches { .. });
        let cap = chrome::capsule_look(look);

        let input = self
            .input("Find", &self.query, Field::Search, look)
            .on_input(Message::SearchChanged)
            .on_submit(move |_| if shift { Message::Previous } else { Message::Next })
            .on_tab(Message::OtherField);
        let mut field = vec![mark(sym::MAGNIFYINGGLASS, look), input.into()];
        if let Some(label) = self.count_label() {
            field.push(
                text::text(label, Style::Compact)
                    .wrapping(Wrapping::None)
                    .class(cosmic::style::Text::Color(look.subtle))
                    .into(),
            );
        }
        field.push(option(letters("Aa"), "Match Case", config.find_case_sensitive, Message::ToggleCaseSensitive, look));
        field.push(option(letters(".*"), "Regular Expression", config.find_use_regex, Message::ToggleUseRegex, look));
        let replacing = self.mode == Mode::Replace;
        let pencil = symbol(sym::PENCIL, 12.0, Weight::Medium);
        let pencil = match &look.nevoa {
            Some(p) => nevoa::sign(pencil, replacing, p),
            None => pencil.into(),
        };
        field.push(option(pencil, "Replace", replacing, Message::ToggleReplace, look));
        let (back, on) = (found.then_some(Message::Previous), found.then_some(Message::Next));
        let steps: Element<'_, Message> = match &look.nevoa {
            Some(p) => nevoa::steps(back, on, p),
            None => glass::group(
                vec![
                    chrome::icon_button(sym::CHEVRON_LEFT, "Previous", false, back, &cap),
                    chrome::icon_button(sym::CHEVRON_RIGHT, "Next", false, on, &cap),
                ],
                cap,
            )
            .into(),
        };
        let mut column = widget::column::with_capacity(2).push(Self::row(
            field,
            vec![steps, wide_button("Done", Some(Message::Close), look)],
            true,
            look,
        ));

        if replace {
            let input = self
                .input("Replace", &self.replace, Field::Replace, look)
                .on_input(Message::ReplaceChanged)
                .on_submit(|_| Message::Replace)
                .on_tab(Message::OtherField);
            let (one, all) = (found.then_some(Message::Replace), found.then_some(Message::ReplaceAll));
            let both = match look.nevoa {
                Some(_) => vec![wide_button("Replace", one, look), wide_button("All", all, look)],
                None => {
                    let items = vec![chrome::text_item("Replace", one, &cap), chrome::text_item("All", all, &cap)];
                    vec![glass::group(items, cap).into()]
                }
            };
            column = column.push(Self::row(
                vec![mark(sym::PENCIL, look), input.into()],
                both,
                false,
                look,
            ));
        }
        column
    }

    fn view_goto(&self, look: &Look) -> widget::Column<'_, Message, cosmic::Theme> {
        let valid = parse_line_col(&self.goto_value).is_some();
        let input = self
            .input("Line, or line:column", &self.goto_value, Field::Line, look)
            .on_input(Message::GoToChanged)
            .on_submit(|_| Message::GoToSubmit);
        widget::column::with_capacity(1).push(Self::row(
            vec![mark(sym::DOC_TEXT, look), input.into()],
            vec![
                wide_button("Go", valid.then_some(Message::GoToSubmit), look),
                wide_button("Done", Some(Message::Close), look),
            ],
            true,
            look,
        ))
    }

    fn id_of(&self, field: Field) -> &widget::Id {
        match field {
            Field::Search => &self.search_id,
            Field::Replace => &self.replace_id,
            Field::Line => &self.goto_id,
        }
    }

    /// A bare input: the plate is the field's ([`Find::row`]).
    fn input<'a>(
        &self,
        placeholder: &'a str,
        value: &'a str,
        field: Field,
        look: &Look,
    ) -> widget::TextInput<'a, Message> {
        widget::text_input::text_input(placeholder, value)
            .id(self.id_of(field).clone())
            .on_focus(Message::Focused(field))
            .size(Style::Body.size())
            .padding([0, 0])
            .style(bare(*look))
            .width(Length::Fill)
    }

    /// A field sunken in the surface, ringed while it has the keyboard, and
    /// the buttons of its row.
    fn row<'a>(
        field: Vec<Element<'a, Message>>,
        buttons: Vec<Element<'a, Message>>,
        first: bool,
        look: &Look,
    ) -> Element<'a, Message> {
        if let Some(p) = &look.nevoa {
            return nevoa::find_row(field, buttons, first, p);
        }
        let field = widget::row::with_children(field).spacing(6).height(Length::Fill).align_y(Alignment::Center);
        let field = widget::container(field)
            .padding([0.0, 5.0, 0.0, 10.0])
            .width(Length::Fill)
            .height(FIELD_H);
        let field = chrome::sunken(field, look, FIELD_H / 2.0);
        let field = chrome::ringed(field, FIELD_H / 2.0, 2.0, Color { a: 0.65, ..ACCENT_LINE });
        let buttons = widget::row::with_children(buttons)
            .spacing(chrome::GAP)
            .width(BUTTONS_W)
            .align_y(Alignment::Center);
        widget::container(
            widget::row::with_children(vec![field.into(), buttons.into()])
                .spacing(chrome::GAP)
                .align_y(Alignment::Center),
        )
        .padding([0.0, chrome::SIDE])
        .width(Length::Fill)
        .height(ROW_H)
        .align_y(Alignment::Center)
        .into()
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
        (cosmic_text::Color::rgba(128, 110, 16, 128), cosmic_text::Color::rgba(140, 119, 16, 255))
    } else {
        (cosmic_text::Color::rgba(255, 222, 0, 110), cosmic_text::Color::rgba(255, 214, 0, 255))
    }
}

/// A text button that shares its row's room with the others.
fn wide_button<'a>(label: &'a str, press: Option<Message>, look: &Look) -> Element<'a, Message> {
    match &look.nevoa {
        Some(p) => nevoa::wide_button(label, press, p),
        None => chrome::text_button(label, press, &chrome::capsule_look(look)),
    }
}

fn mark<'a>(icon: Symbol, look: &Look) -> Element<'a, Message> {
    symbol(icon, 13.0, Weight::Medium).class(cosmic::style::Text::Color(look.subtle)).into()
}

fn letters<'a>(label: &'static str) -> Element<'a, Message> {
    text::emphasized(label, Style::Compact).wrapping(Wrapping::None).into()
}

/// An option at a field's right end: in the accent while it is on.
fn option<'a>(content: Element<'a, Message>, tip: &'static str, on: bool, press: Message, look: &Look) -> Element<'a, Message> {
    if let Some(p) = &look.nevoa {
        return told::ticked(on, nevoa::option(content, tip, on, press, p));
    }
    let (name, tip) = (tip, text::body(tip));
    let look = *look;
    let style = move |plate: f32| {
        let mut s = widget::button::Style::new();
        let bg = if on { Color { a: 0.18, ..ACCENT_LINE } } else { Color { a: plate, ..look.fg } };
        s.background = (bg.a > 0.0).then_some(Background::Color(bg));
        s.border_radius = 11.0.into();
        s.text_color = Some(if on { look.accent } else { look.subtle });
        s
    };
    let button = widget::button::custom(widget::container(content).center_x(Length::Fill).center_y(Length::Fill))
        .width(28)
        .height(22)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(0.0)),
            disabled: Box::new(move |_| style(0.0)),
            hovered: Box::new(move |_, _| style(0.07)),
            pressed: Box::new(move |_, _| style(0.12)),
        })
        .on_press(press);
    let button = told::ticked(on, told::called(name, button));
    widget::tooltip(button, tip, widget::tooltip::Position::Bottom).into()
}

/// A text input with nothing of its own but the text.
pub(crate) fn bare(look: Look) -> cosmic::theme::TextInput {
    // What is selected is written over the accent, or shows through a tint.
    let (selected, over) = match look.nevoa {
        Some(p) => (p.accent, p.control.on_accent),
        None => (Color { a: 0.30, ..ACCENT_LINE }, look.fg),
    };
    let style = move |_: &cosmic::Theme| widget::text_input::Appearance {
        background: Color::TRANSPARENT.into(),
        border_radius: 0.0.into(),
        border_offset: None,
        border_width: 0.0,
        border_color: Color::TRANSPARENT,
        label_color: look.subtle,
        placeholder_color: look.faint,
        selected_text_color: over,
        icon_color: None,
        text_color: Some(look.fg),
        selected_fill: selected,
    };
    cosmic::theme::TextInput::Custom {
        active: Box::new(style),
        error: Box::new(style),
        hovered: Box::new(style),
        focused: Box::new(style),
        disabled: Box::new(style),
    }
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
                let repl = with_new_lines(&repl, editor.new_line());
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
            let repl = with_new_lines(&repl, editor.new_line());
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
        let mut scroll = editor.with_buffer(|buffer| buffer.scroll());
        scroll.line = target.line;
        editor.set_scroll(scroll);
    }
    editor.set_redraw(true);
}
