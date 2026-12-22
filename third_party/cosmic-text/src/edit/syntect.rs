#[cfg(not(feature = "std"))]
use alloc::{string::String, vec::Vec};
use alloc::sync::Arc;
#[cfg(feature = "std")]
use std::{fs, io, path::Path};
use syntect::highlighting::{
    FontStyle, HighlightState, Highlighter, RangedHighlightIterator, ThemeSet,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

use crate::{
    Action, AttrsList, BorrowedWithFontSystem, Buffer, BufferLine, BufferRef, Change, Color, Cursor, Edit, Editor,
    FontSystem, Renderer, Selection, Shaping, Style, UnderlineStyle, Weight,
};

pub use syntect::highlighting::Theme as SyntaxTheme;

#[derive(Debug)]
pub struct SyntaxSystem {
    pub syntax_set: SyntaxSet,
    pub theme_set: ThemeSet,
}

impl SyntaxSystem {
    /// Create a new [`SyntaxSystem`]
    pub fn new() -> Self {
        Self {
            //TODO: store newlines in buffer
            syntax_set: SyntaxSet::load_defaults_nonewlines(),
            theme_set: ThemeSet::load_defaults(),
        }
    }
}

/// Where the parser is between two lines.
#[derive(Clone, Debug, PartialEq)]
struct Between(ParseState, ScopeStack);

// SAFETY: all that keeps these from being so is the captures of a match in
// `ParseState`: an `onig::Region`, whose raw pointers are to arrays of
// integers of its own on the heap. A clone copies them, a drop frees them,
// neither has anything to do with a thread, and nothing here changes one
// that is shared.
unsafe impl Send for Between {}
unsafe impl Sync for Between {}

type LineState = Arc<Between>;

/// How a line was highlighted: from this state, up to that one. It stands
/// for as long as the line above it ends in the state it started from,
/// wherever lines put in or taken out above have moved it to.
#[derive(Debug)]
struct Highlighted {
    from: LineState,
    to: LineState,
}

/// Lines to highlight away from the editor, on a thread of the host's: see
/// [`SyntaxEditor::highlight_job`].
#[derive(Debug)]
pub struct HighlightJob {
    first: usize,
    from: LineState,
    lines: Vec<BufferLine>,
    syntax_system: &'static SyntaxSystem,
    syntax: &'static SyntaxReference,
    theme: &'static SyntaxTheme,
}

/// A [`HighlightJob`] done, for [`SyntaxEditor::finish_highlight`].
#[derive(Debug)]
pub struct Highlights {
    first: usize,
    lines: Vec<(String, AttrsList, Highlighted)>,
    syntax: &'static SyntaxReference,
    theme: &'static SyntaxTheme,
}

impl HighlightJob {
    pub fn run(self) -> Highlights {
        let highlighter = Highlighter::new(self.theme);
        let mut state = self.from;
        let lines = self
            .lines
            .into_iter()
            .map(|mut line| {
                let entry = Highlighted::of(&mut line, &state, self.syntax_system, &highlighter);
                state = Arc::clone(&entry.to);
                let (text, attrs_list) = line.into_parts();
                (text, attrs_list, entry)
            })
            .collect();
        Highlights { first: self.first, lines, syntax: self.syntax, theme: self.theme }
    }
}

impl Highlighted {
    /// Highlights `line` from `state`.
    fn of(
        line: &mut BufferLine,
        state: &LineState,
        syntax_system: &SyntaxSystem,
        highlighter: &Highlighter<'_>,
    ) -> Self {
        let to = highlight_line(line, state, syntax_system, highlighter);
        let to = if to == **state { Arc::clone(state) } else { Arc::new(to) };
        Self { from: Arc::clone(state), to }
    }
}

/// The time [`Edit::shape_as_needed`] gives, each call, to the lines above
/// the ones in view; what is left is [`SyntaxEditor::highlight_pending`].
#[cfg(feature = "std")]
const ABOVE_BUDGET: std::time::Duration = std::time::Duration::from_millis(2);

/// A wrapper of [`Editor`] with syntax highlighting provided by [`SyntaxSystem`]
#[derive(Debug)]
pub struct SyntaxEditor<'syntax_system, 'buffer> {
    editor: Editor<'buffer>,
    syntax_system: &'syntax_system SyntaxSystem,
    syntax: &'syntax_system SyntaxReference,
    theme: &'syntax_system SyntaxTheme,
    highlighter: Highlighter<'syntax_system>,
    /// A line's metadata, less `base`, is its place here.
    highlighted: Vec<Highlighted>,
    /// The metadata below this is from before the last [`Self::forget`].
    base: usize,
    /// Where the lines above the ones in view are highlighted to, while
    /// they are not all: the next line, and the state it starts from.
    pending: Option<(usize, LineState)>,
}

impl SyntaxEditor<'static, '_> {
    /// The next lines to highlight above the ones in view, `most` of them,
    /// while there are any ([`Self::highlight_pending`]).
    pub fn highlight_job(&self, most: usize) -> Option<HighlightJob> {
        let (first, from) = self.pending.as_ref()?;
        let lines = self.with_buffer(|buffer| {
            let copy = |line: &BufferLine| {
                let attrs = AttrsList::new(&line.attrs_list().defaults());
                BufferLine::new(line.text(), line.ending(), attrs, Shaping::Advanced)
            };
            buffer.lines.iter().skip(*first).take(most).map(copy).collect()
        });
        Some(HighlightJob {
            first: *first,
            from: Arc::clone(from),
            lines,
            syntax_system: self.syntax_system,
            syntax: self.syntax,
            theme: self.theme,
        })
    }

    /// Takes in what a job of this editor did, up to the first line edited
    /// since; the next [`Edit::shape_as_needed`] goes on from there.
    pub fn finish_highlight(&mut self, done: Highlights) {
        if !core::ptr::eq(done.syntax, self.syntax) || !core::ptr::eq(done.theme, self.theme) {
            return;
        }
        let Self { editor, highlighted, base, .. } = self;
        editor.with_buffer_mut(|buffer| {
            let lines = buffer.lines.iter_mut().skip(done.first);
            for (line, (text, attrs_list, entry)) in lines.zip(done.lines) {
                if line.text() != text {
                    break;
                }
                line.set_attrs_list(attrs_list);
                line.set_metadata(*base + highlighted.len());
                highlighted.push(entry);
            }
        });
    }
}

impl<'syntax_system, 'buffer> SyntaxEditor<'syntax_system, 'buffer> {
    /// Create a new [`SyntaxEditor`] with the provided [`Buffer`], [`SyntaxSystem`], and theme name.
    ///
    /// A good default theme name is "base16-eighties.dark".
    ///
    /// Returns None if theme not found
    pub fn new(
        buffer: impl Into<BufferRef<'buffer>>,
        syntax_system: &'syntax_system SyntaxSystem,
        theme_name: &str,
    ) -> Option<Self> {
        let editor = Editor::new(buffer);
        let syntax = syntax_system.syntax_set.find_syntax_plain_text();
        let theme = syntax_system.theme_set.themes.get(theme_name)?;
        let highlighter = Highlighter::new(theme);

        Some(Self {
            editor,
            syntax_system,
            syntax,
            theme,
            highlighter,
            highlighted: Vec::new(),
            base: 0,
            pending: None,
        })
    }

    /// Modifies the theme of the [`SyntaxEditor`], returning false if the theme is missing
    pub fn update_theme(&mut self, theme_name: &str) -> bool {
        if let Some(theme) = self.syntax_system.theme_set.themes.get(theme_name) {
            if self.theme != theme {
                self.theme = theme;
                self.highlighter = Highlighter::new(theme);
                self.forget();

                // Reset attrs to match default foreground and no highlighting
                self.with_buffer_mut(|buffer| {
                    for line in buffer.lines.iter_mut() {
                        let mut attrs = line.attrs_list().defaults();
                        if let Some(foreground) = self.theme.settings.foreground {
                            attrs = attrs.color(Color::rgba(
                                foreground.r,
                                foreground.g,
                                foreground.b,
                                foreground.a,
                            ));
                        }
                        line.set_attrs_list(AttrsList::new(&attrs));
                    }
                });
            }

            true
        } else {
            false
        }
    }

    /// Load text from a file, and also set syntax to the best option
    ///
    /// ## Errors
    ///
    /// Returns an [`io::Error`] if reading the file fails
    #[cfg(feature = "std")]
    pub fn load_text<P: AsRef<Path>>(
        &mut self,
        _font_system: &mut FontSystem,
        path: P,
        mut attrs: crate::Attrs,
    ) -> io::Result<()> {
        let path = path.as_ref();

        // Set attrs to match default foreground
        if let Some(foreground) = self.theme.settings.foreground {
            attrs = attrs.color(Color::rgba(
                foreground.r,
                foreground.g,
                foreground.b,
                foreground.a,
            ));
        }

        // Clear buffer first (allows sane handling of non-existant files)
        self.editor.with_buffer_mut(|buffer| {
            buffer.set_text("", &attrs, Shaping::Advanced, None);
        });

        // Update syntax based on file name
        self.syntax = match self.syntax_system.syntax_set.find_syntax_for_file(path) {
            Ok(Some(some)) => some,
            Ok(None) => {
                log::warn!("no syntax found for {path:?}");
                self.syntax_system.syntax_set.find_syntax_plain_text()
            }
            Err(err) => {
                log::warn!("failed to determine syntax for {path:?}: {err:?}");
                self.syntax_system.syntax_set.find_syntax_plain_text()
            }
        };

        // Clear syntax cache
        self.forget();

        // Set text
        let text = fs::read_to_string(path)?;
        self.editor.with_buffer_mut(|buffer| {
            buffer.set_text(&text, &attrs, Shaping::Advanced, None);
        });

        Ok(())
    }

    /// Set syntax highlighting by file extension
    pub fn syntax_by_extension(&mut self, extension: &str) {
        self.syntax = match self
            .syntax_system
            .syntax_set
            .find_syntax_by_extension(extension)
        {
            Some(some) => some,
            None => {
                log::warn!("no syntax found for {extension:?}");
                self.syntax_system.syntax_set.find_syntax_plain_text()
            }
        };

        self.forget();
    }

    /// Get the default background color
    pub fn background_color(&self) -> Color {
        if let Some(background) = self.theme.settings.background {
            Color::rgba(background.r, background.g, background.b, background.a)
        } else {
            Color::rgb(0, 0, 0)
        }
    }

    /// Get the default foreground (text) color
    pub fn foreground_color(&self) -> Color {
        if let Some(foreground) = self.theme.settings.foreground {
            Color::rgba(foreground.r, foreground.g, foreground.b, foreground.a)
        } else {
            Color::rgb(0xFF, 0xFF, 0xFF)
        }
    }

    /// Get the default cursor color
    pub fn cursor_color(&self) -> Color {
        if let Some(some) = self.theme.settings.caret {
            Color::rgba(some.r, some.g, some.b, some.a)
        } else {
            self.foreground_color()
        }
    }

    /// Get the default selection color
    pub fn selection_color(&self) -> Color {
        if let Some(some) = self.theme.settings.selection {
            Color::rgba(some.r, some.g, some.b, some.a)
        } else {
            let foreground_color = self.foreground_color();
            Color::rgba(
                foreground_color.r(),
                foreground_color.g(),
                foreground_color.b(),
                0x33,
            )
        }
    }

    /// Get the current syntect theme
    pub fn theme(&self) -> &SyntaxTheme {
        self.theme
    }

    /// The name of the language the text is highlighted as.
    pub fn syntax_name(&self) -> &str {
        &self.syntax.name
    }

    /// Number of highlighted lines held, those since edited or removed and
    /// not yet let go of included.
    pub fn syntax_cache_len(&self) -> usize {
        self.highlighted.len()
    }

    /// Lines above the ones in view are still to be highlighted, so these
    /// are coloured by a guess: another [`Edit::shape_as_needed`] goes on.
    pub const fn highlight_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Every line is to be highlighted again.
    fn forget(&mut self) {
        self.base += self.highlighted.len();
        self.highlighted.clear();
    }

    /// Lets go of what lines since edited or removed left behind.
    fn compact(&mut self) {
        let lines = self.with_buffer(|buffer| buffer.lines.len());
        if self.highlighted.len() <= lines.saturating_mul(2).max(256) {
            return;
        }
        let (old, old_base) = (core::mem::take(&mut self.highlighted), self.base);
        let base = old_base + old.len();
        let mut old: Vec<_> = old.into_iter().map(Some).collect();
        let mut kept = Vec::with_capacity(lines);
        self.editor.with_buffer_mut(|buffer| {
            for line in &mut buffer.lines {
                let place = line.metadata().and_then(|m| m.checked_sub(old_base));
                if let Some(entry) = place.and_then(|i| old.get_mut(i)).and_then(Option::take) {
                    line.set_metadata(base + kept.len());
                    kept.push(entry);
                }
            }
        });
        self.highlighted = kept;
        self.base = base;
    }

    /// Highlights the lines in view, and lays them out, after those above
    /// them. These are given [`ABOVE_BUDGET`]; past it, the lines in view are
    /// highlighted from the state they last were, or as if a file started
    /// there. Returns whether a line in view changed.
    fn highlight(&mut self, font_system: &mut FontSystem) -> bool {
        self.compact();
        #[cfg(feature = "std")]
        let start = std::time::Instant::now();
        let first: LineState = Arc::new(Between(ParseState::new(self.syntax), ScopeStack::new()));
        let Self { editor, syntax_system, highlighter, highlighted, base, pending, .. } = self;
        *pending = None;
        let mut in_view = false;
        editor.with_buffer_mut(|buffer| {
            let metrics = buffer.metrics();
            let scroll = buffer.scroll();
            let scroll_end = scroll.vertical + buffer.size().1.unwrap_or(f32::INFINITY);
            let mut total_height = 0.0;
            // The state is that after the entry `above`, or `first`.
            let mut above: Option<usize> = None;
            let mut start_state = Arc::clone(&first);
            let mut line_i = 0;
            while line_i < buffer.lines.len() {
                let visible = line_i >= scroll.line;
                if visible && total_height >= scroll_end {
                    break;
                }
                let place = buffer.lines[line_i]
                    .metadata()
                    .and_then(|m| m.checked_sub(*base))
                    .filter(|&i| i < highlighted.len());
                let state = above.map_or(&start_state, |i| &highlighted[i].to);
                let (stands, moved) = place.map_or((false, false), |i| {
                    let from = &highlighted[i].from;
                    let same = Arc::ptr_eq(from, state);
                    let equal = same || from == state;
                    (equal, equal && !same)
                });
                if let Some(i) = place.filter(|_| stands) {
                    if moved {
                        highlighted[i].from = Arc::clone(state);
                    }
                    above = Some(i);
                } else {
                    #[cfg(feature = "std")]
                    if !visible && start.elapsed() >= ABOVE_BUDGET {
                        *pending = Some((line_i, Arc::clone(state)));
                        line_i = scroll.line;
                        above = None;
                        start_state = buffer
                            .lines
                            .get(line_i)
                            .and_then(BufferLine::metadata)
                            .and_then(|m| m.checked_sub(*base))
                            .and_then(|i| highlighted.get(i))
                            .map_or_else(|| Arc::clone(&first), |entry| Arc::clone(&entry.from));
                        continue;
                    }
                    let line = &mut buffer.lines[line_i];
                    let entry = Highlighted::of(line, state, syntax_system, highlighter);
                    let i = place.unwrap_or(highlighted.len());
                    if i < highlighted.len() {
                        highlighted[i] = entry;
                    } else {
                        line.set_metadata(*base + i);
                        highlighted.push(entry);
                    }
                    above = Some(i);
                    in_view |= visible;
                }
                if visible {
                    if let Some(layout) = buffer.line_layout(font_system, line_i) {
                        total_height += layout
                            .iter()
                            .map(|l| l.line_height_opt.unwrap_or(metrics.line_height))
                            .sum::<f32>();
                    }
                }
                line_i += 1;
            }
            if in_view {
                buffer.set_redraw(true);
            }
        });
        in_view
    }

    /// Draw the editor
    ///
    /// Automatically resolves any pending dirty state before drawing.
    #[cfg(feature = "swash")]
    pub fn draw<F>(
        &mut self,
        font_system: &mut FontSystem,
        cache: &mut crate::SwashCache,
        callback: F,
    ) where
        F: FnMut(i32, i32, u32, u32, Color),
    {
        self.editor.draw(
            font_system,
            cache,
            self.foreground_color(),
            self.cursor_color(),
            self.selection_color(),
            self.foreground_color(),
            callback,
        );
    }

    /// Render the editor using the provided renderer.
    ///
    /// The caller is responsible for calling [`Edit::shape_as_needed`] first
    /// to ensure layout is up to date.
    pub fn render<R: Renderer>(&self, renderer: &mut R) {
        let size = self.with_buffer(|buffer| buffer.size());
        if let Some(width) = size.0 {
            if let Some(height) = size.1 {
                renderer.rectangle(0, 0, width as u32, height as u32, self.background_color());
            }
        }
        self.editor.render(
            renderer,
            self.foreground_color(),
            self.cursor_color(),
            self.selection_color(),
            self.foreground_color(),
        );
    }
}

/// Colours `line`, parsed from `state`; the state after it.
fn highlight_line(
    line: &mut BufferLine,
    state: &Between,
    syntax_system: &SyntaxSystem,
    highlighter: &Highlighter<'_>,
) -> Between {
    let Between(mut parse_state, scope_stack) = state.clone();
    let mut highlight_state = HighlightState::new(highlighter, scope_stack);
    let ops = parse_state
        .parse_line(line.text(), &syntax_system.syntax_set)
        .expect("failed to parse syntax");
    let ranges =
        RangedHighlightIterator::new(&mut highlight_state, &ops, line.text(), highlighter);

    let attrs = line.attrs_list().defaults();
    let mut attrs_list = AttrsList::new(&attrs);
    let original_attrs = attrs.clone(); // Store a clone for comparison
    for (style, _, range) in ranges {
        let span_attrs = attrs
            .clone() // Clone attrs for modification
            .color(Color::rgba(
                style.foreground.r,
                style.foreground.g,
                style.foreground.b,
                style.foreground.a,
            ))
            //TODO: background
            .style(if style.font_style.contains(FontStyle::ITALIC) {
                Style::Italic
            } else {
                Style::Normal
            })
            .weight(if style.font_style.contains(FontStyle::BOLD) {
                Weight::BOLD
            } else {
                Weight::NORMAL
            })
            .underline(if style.font_style.contains(FontStyle::UNDERLINE) {
                UnderlineStyle::Single
            } else {
                UnderlineStyle::None
            });
        if span_attrs != original_attrs {
            attrs_list.add_span(range, &span_attrs);
        }
    }

    // This only resets the line if its attributes changed.
    line.set_attrs_list(attrs_list);
    Between(parse_state, highlight_state.path)
}

impl<'buffer> Edit<'buffer> for SyntaxEditor<'_, 'buffer> {
    fn buffer_ref(&self) -> &BufferRef<'buffer> {
        self.editor.buffer_ref()
    }

    fn buffer_ref_mut(&mut self) -> &mut BufferRef<'buffer> {
        self.editor.buffer_ref_mut()
    }

    fn cursor(&self) -> Cursor {
        self.editor.cursor()
    }

    fn set_cursor(&mut self, cursor: Cursor) {
        self.editor.set_cursor(cursor);
    }

    fn selection(&self) -> Selection {
        self.editor.selection()
    }

    fn set_selection(&mut self, selection: Selection) {
        self.editor.set_selection(selection);
    }

    fn auto_indent(&self) -> bool {
        self.editor.auto_indent()
    }

    fn set_auto_indent(&mut self, auto_indent: bool) {
        self.editor.set_auto_indent(auto_indent);
    }

    fn tab_width(&self) -> u16 {
        self.editor.tab_width()
    }

    fn set_tab_width(&mut self, tab_width: u16) {
        self.editor.set_tab_width(tab_width);
    }

    fn shape_as_needed(&mut self, font_system: &mut FontSystem, prune: bool) {
        self.highlight(font_system);
        let scroll = self.with_buffer(Buffer::scroll);
        self.editor.shape_as_needed(font_system, prune);
        // The cursor may have brought other lines into view.
        if self.with_buffer(Buffer::scroll) != scroll && self.highlight(font_system) {
            self.editor.shape_as_needed(font_system, prune);
        }
    }

    fn delete_range(&mut self, start: Cursor, end: Cursor) {
        self.editor.delete_range(start, end);
    }

    fn insert_at(&mut self, cursor: Cursor, data: &str, attrs_list: Option<AttrsList>) -> Cursor {
        self.editor.insert_at(cursor, data, attrs_list)
    }

    fn copy_selection(&self) -> Option<String> {
        self.editor.copy_selection()
    }

    fn delete_selection(&mut self) -> bool {
        self.editor.delete_selection()
    }

    fn apply_change(&mut self, change: &Change) -> bool {
        self.editor.apply_change(change)
    }

    fn start_change(&mut self) {
        self.editor.start_change();
    }

    fn finish_change(&mut self) -> Option<Change> {
        self.editor.finish_change()
    }

    fn action(&mut self, font_system: &mut FontSystem, action: Action) {
        self.editor.action(font_system, action);
    }

    fn cursor_position(&self) -> Option<(i32, i32)> {
        self.editor.cursor_position()
    }
}

impl BorrowedWithFontSystem<'_, SyntaxEditor<'_, '_>> {
    /// Load text from a file, and also set syntax to the best option
    ///
    /// ## Errors
    ///
    /// Returns an [`io::Error`] if reading the file fails
    #[cfg(feature = "std")]
    pub fn load_text<P: AsRef<Path>>(&mut self, path: P, attrs: crate::Attrs) -> io::Result<()> {
        self.inner.load_text(self.font_system, path, attrs)
    }

    #[cfg(feature = "swash")]
    pub fn draw<F>(&mut self, cache: &mut crate::SwashCache, f: F)
    where
        F: FnMut(i32, i32, u32, u32, Color),
    {
        self.inner.draw(self.font_system, cache, f);
    }
}

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;
    use crate::{Attrs, Metrics, Scroll};

    const CODE: &str = "fn a() {\n    let x = \"one\";\n}\n/* a\nb */\nstruct S;\n";

    /// One font, the repository's: a machine that builds may have none.
    fn fonts() -> FontSystem {
        let font = include_bytes!("../../../libcosmic/iced/graphics/fonts/FiraSans-Regular.ttf");
        let mut db = fontdb::Database::new();
        db.load_font_data(font.to_vec());
        db.set_sans_serif_family("Fira Sans");
        FontSystem::new_with_locale_and_db("en-US".into(), db)
    }

    fn editor<'a>(system: &'a SyntaxSystem, fonts: &mut FontSystem, text: &str) -> SyntaxEditor<'a, 'static> {
        let mut buffer = Buffer::new(fonts, Metrics::new(15.0, 24.0));
        buffer.set_size(Some(800.0), Some(240.0));
        buffer.set_text(text, &Attrs::new(), Shaping::Basic, None);
        let mut editor = SyntaxEditor::new(buffer, system, "base16-eighties.dark").unwrap();
        editor.syntax_by_extension("rs");
        editor
    }

    /// Calls until nothing is pending.
    fn settle(editor: &mut SyntaxEditor, fonts: &mut FontSystem) {
        for _ in 0..100_000 {
            editor.shape_as_needed(fonts, true);
            if !editor.highlight_pending() {
                return;
            }
        }
        panic!("the highlighting never ends");
    }

    fn colours(editor: &SyntaxEditor, lines: core::ops::Range<usize>) -> Vec<AttrsList> {
        editor.with_buffer(|b| b.lines[lines].iter().map(|l| l.attrs_list().clone()).collect())
    }

    /// As [`settle`], with the lines above the view done by jobs.
    fn settle_by_jobs(editor: &mut SyntaxEditor<'static, '_>, fonts: &mut FontSystem) -> usize {
        for jobs in 0..100 {
            editor.shape_as_needed(fonts, true);
            let Some(job) = editor.highlight_job(5_000) else { return jobs };
            let done = std::thread::spawn(|| job.run()).join().unwrap();
            editor.finish_highlight(done);
        }
        panic!("the highlighting never ends");
    }

    /// The lines in view are as those of the same text just opened.
    fn as_new(system: &SyntaxSystem, fonts: &mut FontSystem, edited: &SyntaxEditor) {
        let (text, scroll) = edited.with_buffer(|b| {
            let lines: Vec<_> = b.lines.iter().map(|l| l.text()).collect();
            (lines.join("\n"), b.scroll())
        });
        let mut new = editor(system, fonts, &text);
        new.with_buffer_mut(|b| b.set_scroll(scroll));
        settle(&mut new, fonts);
        let end = edited.with_buffer(|b| b.lines.len()).min(scroll.line + 10);
        assert_eq!(colours(edited, scroll.line..end), colours(&new, scroll.line..end));
    }

    #[test]
    fn only_the_lines_in_view_are_highlighted_at_the_top() {
        let (system, mut fonts) = (SyntaxSystem::new(), fonts());
        // 240 is a whole number of lines, and 0 is before the first size.
        for height in [250.0, 240.0, 0.0] {
            let mut e = editor(&system, &mut fonts, &CODE.repeat(200));
            e.with_buffer_mut(|b| b.set_size(Some(800.0), Some(height)));
            settle(&mut e, &mut fonts);
            assert!(e.highlighted.len() <= 11, "{height}: {}", e.highlighted.len());
        }
    }

    #[test]
    fn an_edit_is_highlighted_once_and_as_if_just_opened() {
        let (system, mut fonts) = (SyntaxSystem::new(), fonts());
        let mut e = editor(&system, &mut fonts, &CODE.repeat(200));
        let end = Cursor::new(1100, 0);
        e.set_cursor(end);
        settle(&mut e, &mut fonts);
        as_new(&system, &mut fonts, &e);
        let paste = CODE.repeat(20);
        let edits: [(Cursor, Cursor, &str); 6] = [
            (Cursor::new(300, 0), Cursor::new(300, 0), &paste),
            (Cursor::new(500, 0), Cursor::new(560, 0), ""),
            (Cursor::new(1090, 0), Cursor::new(1090, 0), "/* "),
            (Cursor::new(1090, 0), Cursor::new(1090, 3), ""),
            (Cursor::new(2, 0), Cursor::new(2, 0), "\"open\n"),
            (Cursor::new(1, 0), Cursor::new(3, 0), "/*\n"),
        ];
        for (from, to, text) in edits {
            e.delete_range(from, to);
            e.insert_at(from, text, None);
            settle(&mut e, &mut fonts);
            as_new(&system, &mut fonts, &e);
            // Nothing more to do the next time.
            assert!(!e.highlight(&mut fonts));
        }
    }

    #[test]
    fn what_edits_leave_behind_is_let_go() {
        let (system, mut fonts) = (SyntaxSystem::new(), fonts());
        let mut e = editor(&system, &mut fonts, CODE);
        for _ in 0..2000 {
            e.insert_at(Cursor::new(1, 0), "x", None);
            e.shape_as_needed(&mut fonts, true);
            e.delete_range(Cursor::new(1, 0), Cursor::new(1, 1));
            e.shape_as_needed(&mut fonts, true);
        }
        assert!(e.highlighted.len() <= 257);
        as_new(&system, &mut fonts, &e);
    }

    #[test]
    fn far_down_the_view_is_coloured_at_once() {
        let (system, mut fonts) = (SyntaxSystem::new(), fonts());
        let mut e = editor(&system, &mut fonts, &CODE.repeat(4000));
        e.with_buffer_mut(|b| b.set_scroll(Scroll::new(20_000, 0.0, 0.0)));
        e.shape_as_needed(&mut fonts, true);
        assert!(e.highlight_pending());
        let guessed = colours(&e, 20_000..20_010);
        assert!(guessed.iter().any(|l| l.spans_iter().next().is_some()));
        settle(&mut e, &mut fonts);
        as_new(&system, &mut fonts, &e);
    }

    #[test]
    fn jobs_do_as_the_editor_does_whatever_is_edited_meanwhile() {
        let system: &'static SyntaxSystem = Box::leak(Box::new(SyntaxSystem::new()));
        let mut fonts = fonts();
        let mut e = editor(system, &mut fonts, &CODE.repeat(4000));
        e.with_buffer_mut(|b| b.set_scroll(Scroll::new(20_000, 0.0, 0.0)));
        e.shape_as_needed(&mut fonts, true);
        // Edited while a job runs: what is before the edit still counts.
        let job = e.highlight_job(15_000).unwrap();
        let first = job.first;
        e.insert_at(Cursor::new(10_000, 0), "/* open\n", None);
        e.finish_highlight(job.run());
        let done = e.with_buffer(|b| b.lines.iter().position(|l| l.metadata().is_none()));
        assert_eq!(done, Some(10_000), "from {first}");
        assert!(settle_by_jobs(&mut e, &mut fonts) <= 5);
        as_new(system, &mut fonts, &e);
        // Another language: a job of the old one is nothing to it.
        e.insert_at(Cursor::new(1, 0), "x", None);
        e.shape_as_needed(&mut fonts, true);
        e.pending = Some((0, Arc::new(Between(ParseState::new(e.syntax), ScopeStack::new()))));
        let job = e.highlight_job(100).unwrap();
        e.syntax_by_extension("py");
        e.finish_highlight(job.run());
        assert!(e.highlighted.is_empty());
    }
}
