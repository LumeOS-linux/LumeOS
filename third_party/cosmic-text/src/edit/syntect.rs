#[cfg(not(feature = "std"))]
use alloc::{string::String, vec::Vec};
use alloc::sync::Arc;
#[cfg(feature = "std")]
use std::{
    fs, io,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};
use syntect::highlighting::{
    FontStyle, HighlightState, Highlighter, RangedHighlightIterator, ThemeSet,
};
use syntect::parsing::{ParseState, ScopeStack, SyntaxReference, SyntaxSet};

use crate::{
    Action, AttrsList, BorrowedWithFontSystem, Buffer, BufferLine, BufferRef, Change, Color, Cursor, Edit, Editor,
    FontSystem, LineEnding, Renderer, Scroll, Selection, Shaping, Style, UnderlineStyle, Weight,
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

type LineState = Arc<Between>;

/// Whether what follows `a` is coloured as what follows `b`.
fn same(a: &LineState, b: &LineState) -> bool {
    Arc::ptr_eq(a, b) || a == b
}

/// How a line was highlighted: from this state, up to that one. It stands
/// for as long as the line above it ends in the state it started from,
/// wherever lines put in or taken out above have moved it to.
#[derive(Debug)]
struct Highlighted {
    from: LineState,
    to: LineState,
}

/// A highlighted line: its text, the attributes that gave it, and from and
/// to where.
#[cfg(feature = "std")]
type Done = (String, AttrsList, Highlighted);

/// The lines above the ones in view being highlighted on a thread. It is the
/// editor's own, so that no other document sees it, and the thread stops when
/// this is let go: another state or line to start from, another syntax or
/// theme, the view back above it, the document closed.
#[cfg(feature = "std")]
#[derive(Debug)]
struct Job {
    first: usize,
    from: LineState,
    done: mpsc::Receiver<Vec<Done>>,
    stop: Arc<AtomicBool>,
}

#[cfg(feature = "std")]
impl Drop for Job {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(feature = "std")]
impl Job {
    /// Highlights `lines`, that are at `first`, from the state `from`.
    fn start(
        (first, from): (usize, LineState),
        lines: Vec<BufferLine>,
        syntax_system: &'static SyntaxSystem,
        theme: &'static SyntaxTheme,
    ) -> io::Result<Self> {
        let (send, done) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let (mut state, stopped) = (Arc::clone(&from), Arc::clone(&stop));
        std::thread::Builder::new().name("lume-highlight".into()).spawn(move || {
            let highlighter = Highlighter::new(theme);
            let mut all = Vec::with_capacity(lines.len());
            for mut line in lines {
                if stopped.load(Ordering::Relaxed) {
                    return;
                }
                let entry = Highlighted::of(&mut line, &state, syntax_system, &highlighter);
                state = Arc::clone(&entry.to);
                let (text, attrs_list) = line.into_parts();
                all.push((text, attrs_list, entry));
            }
            // The editor may be gone.
            let _ = send.send(all);
        })?;
        Ok(Self { first, from, done, stop })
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
    /// The lines before this one stand as they are highlighted, each from the
    /// state the one above it ends in: nothing looks at them again until one
    /// of them is edited ([`Self::touch`]).
    clean: usize,
    #[cfg(feature = "std")]
    job: Option<Job>,
}

#[cfg(feature = "std")]
impl SyntaxEditor<'static, '_> {
    /// While lines above the ones in view are still to be highlighted
    /// ([`Self::highlight_pending`], what this returns), has a thread do it,
    /// `most` lines at a time. What it did comes in with an
    /// [`Edit::shape_as_needed`], and only if those lines, and the state they
    /// start from, are still as they were; so call one, then this, until it
    /// returns false.
    pub fn highlight_on_thread(&mut self, most: usize) -> bool {
        let Some((first, from)) = self.pending.as_ref() else { return false };
        if self.job.is_none() {
            let (first, from) = (*first, Arc::clone(from));
            let lines: Vec<_> = self.with_buffer(|buffer| {
                let copy = |line: &BufferLine| {
                    let attrs = AttrsList::new(&line.attrs_list().defaults());
                    BufferLine::new(line.text(), line.ending(), attrs, Shaping::Advanced)
                };
                // Those in view are the editor's to do.
                let most = most.min(buffer.scroll().line.saturating_sub(first));
                buffer.lines.iter().skip(first).take(most).map(copy).collect()
            });
            // Without a thread the editor goes on by itself, a little a call.
            self.job = Job::start((first, from), lines, self.syntax_system, self.theme)
                .inspect_err(|err| log::warn!("no thread to highlight on: {err}"))
                .ok();
        }
        true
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
            clean: 0,
            #[cfg(feature = "std")]
            job: None,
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
        self.clean = 0;
        self.pending = None;
        #[cfg(feature = "std")]
        {
            self.job = None;
        }
    }

    /// The line at `line` is about to be edited, taken out, or have others put
    /// in at it. One past the end is put in after the last, that is then too.
    fn touch(&mut self, line: usize) {
        let last = self.editor.with_buffer(|buffer| buffer.lines.len()).saturating_sub(1);
        self.clean = self.clean.min(line).min(last);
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
        self.clean = 0;
    }

    /// Highlights the lines in view, and lays them out, after those above
    /// them. These are given [`ABOVE_BUDGET`]; past it, the lines in view are
    /// highlighted from the state they last were, or as if a file started
    /// there. While a thread is at those above, they are left to it. Returns
    /// whether a line in view changed.
    fn highlight(&mut self, font_system: &mut FontSystem) -> bool {
        self.compact();
        #[cfg(feature = "std")]
        let start = std::time::Instant::now();
        let first: LineState = Arc::new(Between(ParseState::new(self.syntax), ScopeStack::new()));
        let Self { editor, syntax_system, highlighter, highlighted, base, pending, .. } = self;
        *pending = None;
        #[cfg(feature = "std")]
        let (job, mut worked) = (&mut self.job, false);
        let clean = &mut self.clean;
        let mut in_view = false;
        editor.with_buffer_mut(|buffer| {
            let metrics = buffer.metrics();
            let scroll = buffer.scroll();
            let scroll_end = scroll.vertical + buffer.size().1.unwrap_or(f32::INFINITY);
            let mut total_height = 0.0;
            // The state is that after the entry `above`, or `first`.
            let mut above: Option<usize> = None;
            let mut start_state = Arc::clone(&first);
            let mut line_i = (*clean).min(scroll.line).min(buffer.lines.len());
            if line_i > 0 {
                above = buffer.lines[line_i - 1]
                    .metadata()
                    .and_then(|m| m.checked_sub(*base))
                    .filter(|&i| i < highlighted.len());
                if above.is_none() {
                    // Not as it was left.
                    (line_i, *clean) = (0, 0);
                }
            }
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
                    let equal = same(from, state);
                    (equal, equal && !Arc::ptr_eq(from, state))
                });
                if let Some(i) = place.filter(|_| stands) {
                    if moved {
                        highlighted[i].from = Arc::clone(state);
                    }
                    above = Some(i);
                } else {
                    let state = &Arc::clone(state);
                    #[cfg(feature = "std")]
                    if !visible {
                        // The colours of a line follow from its text, the
                        // attributes it has by default and the state it starts
                        // from alone, so what the thread did
                        // stands as far as these are what it was given.
                        drop(job.take_if(|j| j.first != line_i || !same(&j.from, state)));
                        let mut busy = false;
                        match job.as_ref().map(|job| job.done.try_recv()) {
                            None => (),
                            Some(Err(mpsc::TryRecvError::Empty)) => busy = true,
                            Some(Err(mpsc::TryRecvError::Disconnected)) => *job = None,
                            Some(Ok(done)) => {
                                *job = None;
                                let before = line_i;
                                let lines = buffer
                                    .lines
                                    .iter_mut()
                                    .take(scroll.line)
                                    .skip(line_i);
                                for (line, (text, attrs_list, entry)) in lines.zip(done) {
                                    if line.text() != text
                                        || line.attrs_list().defaults() != attrs_list.defaults()
                                    {
                                        break;
                                    }
                                    line.set_attrs_list(attrs_list);
                                    line.set_metadata(*base + highlighted.len());
                                    above = Some(highlighted.len());
                                    highlighted.push(entry);
                                    line_i += 1;
                                }
                                if line_i > before {
                                    worked = true;
                                    continue;
                                }
                            }
                        }
                        // One line at least, or a slow walk down to here
                        // would leave no time for any, ever.
                        if busy || (worked && start.elapsed() >= ABOVE_BUDGET) {
                            *pending = Some((line_i, Arc::clone(state)));
                            line_i = scroll.line;
                            above = None;
                            let entry = |i: usize| {
                                let place = buffer.lines.get(i)?.metadata()?.checked_sub(*base)?;
                                highlighted.get(place)
                            };
                            start_state = entry(line_i)
                                .map(|entry| &entry.from)
                                .or_else(|| Some(&entry(line_i.checked_sub(1)?)?.to))
                                .map_or_else(|| Arc::clone(&first), Arc::clone);
                            continue;
                        }
                        worked = true;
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
            // Past a gap, only what is before it.
            *clean = (*clean).max(pending.as_ref().map_or(line_i, |(line, _)| *line));
            if in_view {
                buffer.set_redraw(true);
            }
        });
        #[cfg(feature = "std")]
        if self.pending.is_none() {
            self.job = None;
        }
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
        .inspect_err(|err| log::warn!("a line could not be parsed: {err}"))
        .unwrap_or_default();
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
        // Whoever has it may do anything to any line.
        self.clean = 0;
        self.editor.buffer_ref_mut()
    }

    fn set_redraw(&mut self, redraw: bool) {
        self.editor.set_redraw(redraw);
    }

    fn set_scroll(&mut self, scroll: Scroll) {
        self.editor.set_scroll(scroll);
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

    fn new_line(&self) -> LineEnding {
        self.editor.new_line()
    }

    fn set_new_line(&mut self, new_line: LineEnding) {
        self.editor.set_new_line(new_line);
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
        self.touch(start.line);
        self.editor.delete_range(start, end);
    }

    fn insert_at(&mut self, cursor: Cursor, data: &str, attrs_list: Option<AttrsList>) -> Cursor {
        self.touch(cursor.line);
        self.editor.insert_at(cursor, data, attrs_list)
    }

    fn copy_selection(&self) -> Option<String> {
        self.editor.copy_selection()
    }

    fn delete_selection(&mut self) -> bool {
        if let Some((start, _)) = self.selection_bounds() {
            self.touch(start.line);
        }
        self.editor.delete_selection()
    }

    fn apply_change(&mut self, change: &Change) -> bool {
        for item in &change.items {
            self.touch(item.start.line);
        }
        self.editor.apply_change(change)
    }

    fn start_change(&mut self) {
        self.editor.start_change();
    }

    fn finish_change(&mut self) -> Option<Change> {
        self.editor.finish_change()
    }

    fn action(&mut self, font_system: &mut FontSystem, action: Action) {
        match action {
            Action::Insert(_)
            | Action::Enter
            | Action::Backspace
            | Action::Delete
            | Action::Indent
            | Action::Unindent => {
                let start = self.selection_bounds().map_or(self.cursor(), |(start, _)| start);
                // Backspace at its start joins it to the one above.
                self.touch(start.line.min(self.cursor().line).saturating_sub(1));
            }
            Action::Motion(_)
            | Action::Escape
            | Action::Click { .. }
            | Action::DoubleClick { .. }
            | Action::TripleClick { .. }
            | Action::Drag { .. }
            | Action::Scroll { .. } => (),
        }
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

    /// As [`settle`], with the lines above the view done on threads.
    fn settle_on_threads(editor: &mut SyntaxEditor<'static, '_>, fonts: &mut FontSystem) {
        for _ in 0..10_000 {
            editor.shape_as_needed(fonts, true);
            if !editor.highlight_on_thread(5_000) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("the highlighting never ends");
    }

    /// Waits for the thread at work, and leaves what it did in the channel.
    fn thread_done(editor: &mut SyntaxEditor) {
        let job = editor.job.as_mut().unwrap();
        let done = job.done.recv().unwrap();
        let (send, again) = mpsc::channel();
        send.send(done).unwrap();
        job.done = again;
    }

    fn scroll_to(editor: &mut SyntaxEditor, line: usize) {
        editor.with_buffer_mut(|b| b.set_scroll(Scroll::new(line, 0.0, 0.0)));
    }

    fn system() -> &'static SyntaxSystem {
        Box::leak(Box::new(SyntaxSystem::new()))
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
    fn threads_do_as_the_editor_does_whatever_is_edited_meanwhile() {
        let (system, mut fonts) = (system(), fonts());
        let comment = ["/* open", "b */", ""];
        // Where, relative to the first line of the job; and lines taken out.
        for (at, taken) in [(5_000, 0), (0, 0), (-1, 0), (-1, 1), (-300, 0), (-300, 7), (0, 6)] {
            for text in comment {
                let mut e = editor(system, &mut fonts, &CODE.repeat(4000));
                scroll_to(&mut e, 20_000);
                e.shape_as_needed(&mut fonts, true);
                assert!(e.highlight_on_thread(15_000));
                let first = e.job.as_ref().unwrap().first;
                thread_done(&mut e);
                let line = first.saturating_add_signed(at);
                e.delete_range(Cursor::new(line, 0), Cursor::new(line + taken, 0));
                e.insert_at(Cursor::new(line, 0), &format!("{text}\n"), None);
                settle_on_threads(&mut e, &mut fonts);
                as_new(system, &mut fonts, &e);
                assert!(!e.highlight(&mut fonts), "{at} {taken} {text:?}");
            }
        }
    }

    #[test]
    fn a_job_is_let_go_when_it_is_no_use() {
        let (system, mut fonts) = (system(), fonts());
        let start = |fonts: &mut FontSystem| {
            let mut e = editor(system, fonts, &CODE.repeat(4000));
            scroll_to(&mut e, 20_000);
            e.shape_as_needed(fonts, true);
            assert!(e.highlight_on_thread(15_000));
            let stop = Arc::clone(&e.job.as_ref().unwrap().stop);
            assert!(!stop.load(Ordering::Relaxed));
            (e, stop)
        };
        type With = fn(&mut SyntaxEditor<'static, '_>, &mut FontSystem);
        let ends: [With; 5] = [
            |e, _| e.syntax_by_extension("py"),
            |e, _| assert!(e.update_theme("base16-ocean.light")),
            |e, fonts| {
                let path = std::env::temp_dir().join(format!("f82-{}.rs", std::process::id()));
                fs::write(&path, "}\n").unwrap();
                e.load_text(fonts, &path, Attrs::new()).unwrap();
                fs::remove_file(path).unwrap();
            },
            // Back at the top, nothing above is to be done.
            |e, fonts| {
                scroll_to(e, 0);
                e.shape_as_needed(fonts, true);
            },
            // An edit above it: the lines below start from another state.
            |e, fonts| {
                e.insert_at(Cursor::new(0, 0), "\"", None);
                e.shape_as_needed(fonts, true);
            },
        ];
        for (i, end) in ends.into_iter().enumerate() {
            let (mut e, stop) = start(&mut fonts);
            end(&mut e, &mut fonts);
            assert!(stop.load(Ordering::Relaxed), "{i}");
            assert!(e.job.is_none(), "{i}");
            assert_eq!(e.highlight_pending(), i == 4, "{i}");
            settle_on_threads(&mut e, &mut fonts);
        }
        let (e, stop) = start(&mut fonts);
        drop(e);
        assert!(stop.load(Ordering::Relaxed));
    }

    #[test]
    fn a_job_is_of_its_editor_and_leaves_the_view_to_it() {
        let (system, mut fonts) = (system(), fonts());
        // The same text but for the first line, a comment never closed.
        let code = "let x = 1;\n}\n".repeat(12_000);
        let mut a = editor(system, &mut fonts, &format!("/*\n{code}"));
        let mut b = editor(system, &mut fonts, &format!("//\n{code}"));
        for e in [&mut a, &mut b] {
            scroll_to(e, 20_000);
            e.shape_as_needed(&mut fonts, true);
            assert!(e.highlight_on_thread(50_000));
            let first = e.job.as_ref().unwrap().first;
            let done = e.job.as_ref().unwrap().done.recv().unwrap();
            assert_eq!(first + done.len(), 20_000, "none in view");
            e.job = None;
        }
        // The guess, that no comment is open, is wrong for `a`: the right
        // colours come, and say so.
        let guessed = colours(&a, 20_000..20_010);
        assert_eq!(guessed, colours(&b, 20_000..20_010));
        a.with_buffer_mut(|b| b.set_redraw(false));
        settle_on_threads(&mut a, &mut fonts);
        assert!(a.with_buffer(Buffer::redraw));
        assert_ne!(guessed, colours(&a, 20_000..20_010));
        settle_on_threads(&mut b, &mut fonts);
        for e in [&a, &b] {
            as_new(system, &mut fonts, e);
        }
    }

    #[test]
    fn an_edit_in_a_raw_string_leaves_the_lines_after_it_be() {
        let (system, mut fonts) = (SyntaxSystem::new(), fonts());
        // Its end is found by what its start captured.
        let text = format!("let a = r#\"\n{}\"#;\n{CODE}", "text\n".repeat(20));
        let mut e = editor(&system, &mut fonts, &text);
        e.with_buffer_mut(|b| b.set_size(Some(800.0), Some(1000.0)));
        settle(&mut e, &mut fonts);
        let states = |e: &SyntaxEditor| -> Vec<_> {
            let place = |l: &BufferLine| Some(Arc::clone(&e.highlighted[l.metadata()? - e.base].to));
            e.with_buffer(|b| b.lines.iter().filter_map(place).collect())
        };
        let before = states(&e);
        assert!(Arc::ptr_eq(&before[2], &before[15]), "one state for them all");
        e.insert_at(Cursor::new(5, 2), "x", None);
        settle(&mut e, &mut fonts);
        let after = states(&e);
        assert!((6..before.len()).all(|i| Arc::ptr_eq(&before[i], &after[i])));
        as_new(&system, &mut fonts, &e);
    }

    #[test]
    fn a_text_made_shorter_than_the_scroll_while_a_thread_is_at_it() {
        let (system, mut fonts) = (system(), fonts());
        for left in [0, 1, 100, 19_000] {
            for undo in [false, true] {
                let mut e = editor(system, &mut fonts, &CODE.repeat(4000));
                scroll_to(&mut e, 20_000);
                e.shape_as_needed(&mut fonts, true);
                assert!(e.highlight_on_thread(5_000));
                thread_done(&mut e);
                // To the end, below the first line of the job or above it.
                let from = Cursor::new(e.job.as_ref().unwrap().first + left, 0);
                let from = if undo { Cursor::new(left, 0) } else { from };
                let end = e.with_buffer(|b| b.lines.len() - 1);
                e.delete_range(from, Cursor::new(end, 0));
                assert!(e.with_buffer(|b| undo == false || b.lines.len() <= b.scroll().line));
                settle_on_threads(&mut e, &mut fonts);
                as_new(system, &mut fonts, &e);
            }
        }
    }

    #[test]
    fn the_lines_passed_over_are_those_that_stand() {
        let (system, mut fonts) = (system(), fonts());
        let mut e = editor(system, &mut fonts, &CODE.repeat(300));
        // No crate for this here; the same numbers each time.
        let mut seed = 7_usize;
        let mut random = |below: usize| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % below.max(1)
        };
        let texts = ["x", "/*", "*/", "\"", "\n", "/* a\nb\n", "}\nfn c() {\n", CODE];
        let mut changes = Vec::new();
        for step in 0..1500 {
            let lines = e.with_buffer(|b| b.lines.len());
            let place = |random: &mut dyn FnMut(usize) -> usize| Cursor::new(random(lines), 0);
            let mut action = |e: &mut SyntaxEditor, action| e.action(&mut fonts, action);
            e.start_change();
            match random(13) {
                0 | 1 => {
                    let (at, text) = (place(&mut random), texts[random(texts.len())]);
                    e.insert_at(at, text, None);
                }
                2 => {
                    let start = place(&mut random);
                    let end = Cursor::new((start.line + random(9)).min(lines - 1), 0);
                    e.delete_range(start, end);
                }
                3 => e.insert_at(Cursor::new(lines + random(3), 0), "/* past", None).line = 0,
                4 => {
                    let at = place(&mut random);
                    e.set_selection(Selection::Normal(at));
                    e.set_cursor(Cursor::new((at.line + 3).min(lines - 1), 0));
                    let edits = [Action::Backspace, Action::Indent, Action::Unindent, Action::Enter];
                    action(&mut e, edits[random(4)]);
                    e.set_selection(Selection::None);
                }
                5..=8 => {
                    let at = place(&mut random);
                    e.set_selection(Selection::None);
                    e.set_cursor(at);
                    let edits = [Action::Backspace, Action::Delete, Action::Insert('"'), Action::Enter];
                    action(&mut e, edits[random(4)]);
                }
                9 => {
                    let line = random(lines);
                    e.with_buffer_mut(|b| b.lines.swap(line, 0));
                }
                10 => action(&mut e, Action::Scroll { pixels: random(9000) as f32 - 4500.0 }),
                _ => {
                    let change: Option<Change> = changes.pop();
                    if let Some(mut change) = change.filter(|_| step % 2 == 0) {
                        change.reverse();
                        e.finish_change();
                        e.apply_change(&change);
                        e.start_change();
                    }
                }
            }
            match e.finish_change() {
                Some(change) if !change.items.is_empty() => changes = vec![change],
                _ => (),
            }
            // Only the last can be undone: what comes between moves the lines.
            if random(3) == 0 {
                e.set_scroll(Scroll::new(random(lines), 0.0, 0.0));
            }
            e.shape_as_needed(&mut fonts, true);
            if random(4) == 0 {
                e.highlight_on_thread(50);
            }
            // What a walk from the top would find.
            let first: LineState = Arc::new(Between(ParseState::new(e.syntax), ScopeStack::new()));
            e.with_buffer(|b| {
                let mut state = &first;
                for (i, line) in b.lines[..e.clean].iter().enumerate() {
                    let entry = &e.highlighted[line.metadata().unwrap() - e.base];
                    assert!(same(&entry.from, state), "step {step}, line {i} of {}", e.clean);
                    state = &entry.to;
                }
            });
        }
        settle_on_threads(&mut e, &mut fonts);
        as_new(system, &mut fonts, &e);
    }
}
