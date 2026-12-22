// SPDX-License-Identifier: GPL-3.0-only

use cosmic::{
    Renderer,
    cosmic_theme::palette::{WithAlpha, blend::Compose},
    iced::core::{
        Border, Shell, Transformation,
        clipboard::Clipboard,
        input_method::{Event as InputMethodEvent, InputMethod, Preedit, Purpose},
        keyboard::{Key, key::Named},
        layout::{self, Layout},
        renderer::{self, Quad, Renderer as _},
        text::Renderer as _,
        widget::{
            self, Id, Widget,
            operation::{self, Operation},
            tree,
        },
        window::Event as WindowEvent,
    },
    iced::{
        Color, Element, Length, Padding, Point, Rectangle, Size, Vector,
        advanced::graphics::text::{Raw, font_system},
        event::Event,
        keyboard::{Event as KeyEvent, Modifiers},
        mouse::{self, Button, Event as MouseEvent, ScrollDelta},
    },
    theme::Theme,
};
use cosmic_text::{
    Action, Align, AttrsList, BorrowedWithFontSystem, Buffer, BufferLine, Cursor, Edit, Family,
    FontSystem, LineEnding, Metrics, Motion, Renderer as _, Scroll, Selection, Shaping, ViEditor,
    Wrap,
};
use std::{
    cell::Cell,
    cmp,
    fmt::Write as _,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use crate::{LINE_NUMBER_CACHE, line_number::LineNumberKey};

/// How many lines a highlighting thread is given at a time, and how often the
/// window looks whether it is done.
const HIGHLIGHT_LINES: usize = 2_500;
const HIGHLIGHT_LOOK: Duration = Duration::from_millis(50);

/// Convert a wheel/touchpad `ScrollDelta` into physical pixels for the
/// editor's scaled `cosmic_text::Buffer`.
///
/// `ScrollDelta::Lines` uses `line_height`, which is already scaled by
/// `scale_factor`. `ScrollDelta::Pixels` arrives in logical pixels (matching
/// pointer positions), so it must be multiplied by `scale_factor` to move the
/// same logical distance across HiDPI scales.
fn scroll_delta_physical(delta: ScrollDelta, line_height: f32, scale_factor: f32) -> (f32, f32) {
    let (mut x, mut y) = match delta {
        ScrollDelta::Lines { x, y } => {
            //TODO: this adjustment is just a guess!
            (-x * line_height, -y * line_height)
        }
        ScrollDelta::Pixels { x, y } => (-x * scale_factor, -y * scale_factor),
    };
    x *= 4.0;
    y *= 4.0;
    (x, y)
}

pub struct TextBox<'a, Message> {
    editor: &'a Mutex<ViEditor<'static, 'static>>,
    metrics: Metrics,
    id: Option<Id>,
    padding: Padding,
    on_auto_scroll: Option<Box<dyn Fn(Option<f32>) -> Message + 'a>>,
    on_changed: Option<Message>,
    on_focus: Option<Message>,
    click_timing: Duration,
    has_context_menu: bool,
    on_context_menu: Option<Box<dyn Fn(bool) -> Message + 'a>>,
    highlight_current_line: bool,
    line_numbers: bool,
    hard_tabs: bool,
    find_matches: Option<(
        &'a [(Cursor, Cursor)],
        Option<(Cursor, Cursor)>,
        cosmic_text::Color,
        cosmic_text::Color,
    )>,
}

impl<'a, Message> TextBox<'a, Message>
where
    Message: Clone,
{
    pub fn new(editor: &'a Mutex<ViEditor<'static, 'static>>, metrics: Metrics) -> Self {
        Self {
            editor,
            metrics,
            id: None,
            padding: Padding::new(0.0),
            on_auto_scroll: None,
            on_changed: None,
            on_focus: None,
            click_timing: Duration::from_millis(500),
            has_context_menu: false,
            on_context_menu: None,
            highlight_current_line: false,
            line_numbers: false,
            hard_tabs: false,
            find_matches: None,
        }
    }

    pub fn id(mut self, id: Id) -> Self {
        self.id = Some(id);
        self
    }

    pub fn padding<P: Into<Padding>>(mut self, padding: P) -> Self {
        self.padding = padding.into();
        self
    }

    pub fn on_auto_scroll(mut self, on_auto_scroll: impl Fn(Option<f32>) -> Message + 'a) -> Self {
        self.on_auto_scroll = Some(Box::new(on_auto_scroll));
        self
    }

    pub fn on_changed(mut self, on_changed: Message) -> Self {
        self.on_changed = Some(on_changed);
        self
    }

    pub fn click_timing(mut self, click_timing: Duration) -> Self {
        self.click_timing = click_timing;
        self
    }

    pub fn has_context_menu(mut self, has_context_menu: bool) -> Self {
        self.has_context_menu = has_context_menu;
        self
    }

    pub fn on_context_menu(mut self, on_context_menu: impl Fn(bool) -> Message + 'a) -> Self {
        self.on_context_menu = Some(Box::new(on_context_menu));
        self
    }

    pub fn highlight_current_line(mut self) -> Self {
        self.highlight_current_line = true;
        self
    }

    pub fn line_numbers(mut self) -> Self {
        self.line_numbers = true;
        self
    }

    pub fn hard_tabs(mut self) -> Self {
        self.hard_tabs = true;
        self
    }

    pub fn find_matches(
        mut self,
        matches: &'a [(Cursor, Cursor)],
        current: Option<(Cursor, Cursor)>,
        other_color: cosmic_text::Color,
        current_color: cosmic_text::Color,
    ) -> Self {
        self.find_matches = Some((matches, current, other_color, current_color));
        self
    }

    pub fn on_focus(mut self, on_focus: Message) -> Self {
        self.on_focus = Some(on_focus);
        self
    }

    fn input_method<'b>(
        &self,
        state: &'b State,
        scale_factor: f32,
        layout: Layout<'_>,
    ) -> InputMethod<&'b str> {
        if !state.is_focused {
            return InputMethod::Disabled;
        };

        let editor_pos = layout.position() + [self.padding.left, self.padding.top].into();
        let (caret_x, caret_y) = state.caret_position;
        InputMethod::Enabled {
            cursor: Rectangle::new(
                Point::new(
                    editor_pos.x
                        + (caret_x as f32 + state.editor_offset_x.get() as f32) / scale_factor,
                    editor_pos.y + (caret_y as f32) / scale_factor,
                ),
                Size::new(
                    1.0,
                    (self.metrics.scale(scale_factor).line_height) / scale_factor,
                ),
            ),
            purpose: Purpose::Normal,
            preedit: state.preedit.as_ref().map(Preedit::as_ref),
        }
    }
}

pub fn text_box<'a, Message>(
    editor: &'a Mutex<ViEditor<'static, 'static>>,
    metrics: Metrics,
) -> TextBox<'a, Message>
where
    Message: Clone,
{
    TextBox::new(editor, metrics)
}

/// Cached GPU-rendered text buffer for the line-number gutter.
///
/// Replaces per-frame CPU pixel rasterization and `image::Handle` uploads:
/// unchanged frames do no shaping, scroll steps rotate existing `BufferLine`s
/// so only newly entering line numbers are shaped, and disabling line numbers
/// frees the buffer entirely.
struct GutterState {
    initialized: bool,
    buffer: Option<Arc<Buffer>>,
    metrics: Metrics,
    width: i32,
    line_number_chars: usize,
    monospace_family: String,
    first_line_top: f32,
    rows: Vec<Option<usize>>,
    scratch_rows: Vec<Option<usize>>,
}

impl GutterState {
    fn new() -> Self {
        Self {
            initialized: false,
            buffer: None,
            metrics: Metrics::new(1.0, 1.0),
            width: 0,
            line_number_chars: 0,
            monospace_family: String::new(),
            first_line_top: 0.0,
            rows: Vec::new(),
            scratch_rows: Vec::new(),
        }
    }

    fn clear_line_numbers(&mut self) {
        self.buffer = None;
        self.rows.clear();
        self.scratch_rows.clear();
        self.width = 0;
        self.line_number_chars = 0;
        self.first_line_top = 0.0;
    }

    /// Detect how many visual rows the visible gutter shifted between `old` and
    /// `new` so unchanged `BufferLine`s can be rotated in place.
    /// Positive = scrolled down (rotate left), negative = scrolled up (rotate right).
    fn row_shift(old: &[Option<usize>], new: &[Option<usize>]) -> isize {
        if old.is_empty() || new.is_empty() {
            return 0;
        }
        // Match the first numbered row in `new` against `old` (scroll down),
        // or the first numbered row in `old` against `new` (scroll up).
        if let Some((i_new, Some(n))) = new.iter().enumerate().find(|(_, r)| r.is_some())
            && let Some(i_old) = old.iter().position(|r| *r == Some(*n))
        {
            return i_old as isize - i_new as isize;
        }
        if let Some((i_old, Some(n))) = old.iter().enumerate().find(|(_, r)| r.is_some())
            && let Some(i_new) = new.iter().position(|r| *r == Some(*n))
        {
            return i_old as isize - i_new as isize;
        }
        0
    }

    /// Sync `self.buffer` with the desired visible rows currently stored in
    /// `self.scratch_rows`. Returns how many gutter lines were updated.
    fn sync(
        &mut self,
        font_system: &mut FontSystem,
        metrics: Metrics,
        width: i32,
        line_number_chars: usize,
        first_line_top: f32,
    ) -> usize {
        self.first_line_top = first_line_top;

        let family = font_system.db().family_name(&Family::Monospace);
        let family_changed = self.monospace_family != family;
        let full_reset = self.buffer.is_none()
            || self.metrics != metrics
            || self.line_number_chars != line_number_chars
            || family_changed;

        if !full_reset && self.width == width && self.rows == self.scratch_rows {
            return 0;
        }

        if family_changed {
            self.monospace_family.clear();
            self.monospace_family.push_str(family);
        }

        let attrs = crate::monospace_attrs();
        let buffer_arc = self.buffer.get_or_insert_with(|| {
            let mut buf = Buffer::new_empty(metrics);
            buf.set_wrap(Wrap::None);
            buf.set_size(Some(width as f32), None);
            Arc::new(buf)
        });
        let buffer = Arc::make_mut(buffer_arc);

        if full_reset {
            buffer.set_metrics(metrics);
            buffer.set_wrap(Wrap::None);
            buffer.set_size(Some(width as f32), None);
            buffer.lines.clear();
            self.metrics = metrics;
            self.line_number_chars = line_number_chars;
            self.rows.clear();
        } else if self.width != width {
            buffer.set_size(Some(width as f32), None);
        }
        self.width = width;

        let new_len = self.scratch_rows.len();
        if !full_reset && !buffer.lines.is_empty() && new_len > 0 {
            let shift = Self::row_shift(&self.rows, &self.scratch_rows);
            let target_len = buffer.lines.len().max(new_len);
            if shift != 0 && shift.unsigned_abs() < target_len {
                while buffer.lines.len() < target_len {
                    let mut line = BufferLine::new(
                        "",
                        LineEnding::default(),
                        AttrsList::new(&attrs),
                        Shaping::Advanced,
                    );
                    line.set_align(Some(Align::Left));
                    buffer.lines.push(line);
                }
                if shift > 0 {
                    buffer.lines.rotate_left(shift as usize);
                } else {
                    buffer.lines.rotate_right((-shift) as usize);
                }
                buffer.set_redraw(true);
            }
        }

        while buffer.lines.len() < new_len {
            let mut line = BufferLine::new(
                "",
                LineEnding::default(),
                AttrsList::new(&attrs),
                Shaping::Advanced,
            );
            line.set_align(Some(Align::Left));
            buffer.lines.push(line);
            buffer.set_redraw(true);
        }
        if buffer.lines.len() != new_len {
            buffer.lines.truncate(new_len);
            buffer.set_redraw(true);
        }

        let mut label = String::with_capacity(line_number_chars);
        let mut replaced = 0usize;
        for (i, row_num) in self.scratch_rows.iter().enumerate() {
            label.clear();
            if let Some(n) = row_num {
                let _ = write!(&mut label, "{n:width$}", width = line_number_chars);
            }
            let line = &mut buffer.lines[i];
            if line.text() != label.as_str() {
                line.set_text(&label, LineEnding::default(), AttrsList::new(&attrs));
                line.set_align(Some(Align::Left));
                buffer.set_redraw(true);
                replaced += 1;
            }
        }

        std::mem::swap(&mut self.rows, &mut self.scratch_rows);
        buffer.shape_until_scroll(font_system, true);
        replaced
    }
}

struct CustomRenderer<'a> {
    renderer: &'a mut Renderer,
    pos: Point,
}

impl<'a> cosmic_text::Renderer for CustomRenderer<'a> {
    fn rectangle(&mut self, x: i32, y: i32, w: u32, h: u32, color: cosmic_text::Color) {
        self.renderer.fill_quad(
            Quad {
                bounds: Rectangle::new(
                    self.pos + Vector::new(x as f32, y as f32),
                    Size::new(w as f32, h as f32),
                ),
                ..Default::default()
            },
            Color::from_rgba8(color.r(), color.g(), color.b(), (color.a() as f32) / 255.0),
        );
    }

    fn glyph(&mut self, _physical_glyph: cosmic_text::PhysicalGlyph, _color: cosmic_text::Color) {
        // Glyphs will be drawn by iced fill_raw for performance
    }
}

impl<'a, Message> Widget<Message, cosmic::Theme, Renderer> for TextBox<'a, Message>
where
    Message: Clone,
{
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::new())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(
        &mut self,
        _tree: &mut widget::Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let limits = limits.width(Length::Fill).height(Length::Fill);

        let mut editor = self.editor.lock().unwrap();
        //TODO: set size?
        editor
            .borrow_with(font_system().write().unwrap().raw())
            .shape_as_needed(true);

        editor.with_buffer(|buffer| {
            let mut layout_lines = 0;
            for line in buffer.lines.iter() {
                if let Some(layout) = line.layout_opt() {
                    layout_lines += layout.len()
                }
            }

            let height = layout_lines as f32 * buffer.metrics().line_height;
            let size = Size::new(limits.max().width, height);

            layout::Node::new(limits.resolve(Length::Fill, Length::Fill, size))
        })
    }

    fn operate(
        &mut self,
        tree: &mut widget::Tree,
        layout: Layout<'_>,
        _renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        let state = tree.state.downcast_mut::<State>();

        operation.focusable(self.id.as_ref(), layout.bounds(), state);
    }

    fn mouse_interaction(
        &self,
        tree: &widget::Tree,
        layout: Layout<'_>,
        cursor_position: mouse::Cursor,
        _viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        let state = tree.state.downcast_ref::<State>();

        if let Some(Dragging::ScrollbarV { .. } | Dragging::ScrollbarH { .. }) = &state.dragging {
            return mouse::Interaction::Grabbing;
        }

        if let Some(scrollbar_v_rect) = state.scrollbar_v_rect.get()
            && let Some(p) = cursor_position.position_in(layout.bounds())
        {
            let x = p.x - self.padding.left;
            if x >= scrollbar_v_rect.x && x < (scrollbar_v_rect.x + scrollbar_v_rect.width) {
                return mouse::Interaction::Grab;
            }
        }
        if let Some(scrollbar_h_rect) = state.scrollbar_h_rect.get()
            && let Some(p) = cursor_position.position_in(layout.bounds())
        {
            let y = p.y - self.padding.bottom;
            if y >= scrollbar_h_rect.y && y < (scrollbar_h_rect.y + scrollbar_h_rect.height) {
                return mouse::Interaction::Grab;
            }
        }

        if let Some(p) = cursor_position.position_in(layout.bounds()) {
            let editor_offset_x = state.editor_offset_x.get();
            let scale_factor = state.scale_factor.get();
            let editor = self.editor.lock().unwrap();
            let buffer_size = editor.with_buffer(|buffer| buffer.size());

            let x_logical = p.x - self.padding.left;
            let y_logical = p.y - self.padding.top;
            let x = x_logical * scale_factor - editor_offset_x as f32;
            let y = y_logical * scale_factor;
            if x >= 0.0
                && x < buffer_size.0.unwrap_or(0.0)
                && y >= 0.0
                && y < buffer_size.1.unwrap_or(0.0)
            {
                return mouse::Interaction::Text;
            }
        }

        mouse::Interaction::Idle
    }

    fn draw(
        &self,
        tree: &widget::Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor_position: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let instant = Instant::now();

        let state = tree.state.downcast_ref::<State>();

        let mut editor = self.editor.lock().unwrap();

        let cosmic_theme = theme.cosmic();
        let scrollbar_size = cosmic_theme.spacing.space_xxs as i32;

        let view_position = layout.position() + [self.padding.left, self.padding.top].into();
        let view_w = cmp::min(viewport.width as i32, layout.bounds().width as i32)
            - self.padding.x() as i32
            - scrollbar_size;
        let view_h = cmp::min(viewport.height as i32, layout.bounds().height as i32)
            - self.padding.y() as i32
            - scrollbar_size;

        let scale_factor = style.scale_factor as f32;
        let metrics = self.metrics.scale(scale_factor);

        let calculate_image_scaled = |view: i32| -> (i32, f32) {
            // Get smallest set of physical pixels that fit inside the logical pixels
            let image = ((view as f32) * scale_factor).floor() as i32;
            // Convert that back into logical pixels
            let scaled = (image as f32) / scale_factor;
            (image, scaled)
        };
        let calculate_ideal = |view_start: i32| -> (i32, f32) {
            // Search for a perfect match within 16 pixels
            for i in 0..16 {
                let view = view_start - i;
                let (image, scaled) = calculate_image_scaled(view);
                if view == scaled as i32 {
                    return (image, scaled);
                }
            }
            let (image, scaled) = calculate_image_scaled(view_start);
            (image, scaled)
        };

        let (image_w, _scaled_w) = calculate_ideal(view_w);
        let (image_h, _scaled_h) = calculate_ideal(view_h);

        if image_w <= 0 || image_h <= 0 {
            // Zero sized image
            return;
        }

        // Lock font system (used throughout)
        let mut font_system = font_system().write().unwrap();

        // Calculate line number information
        let (line_number_chars, editor_offset_x) = if self.line_numbers {
            // Calculate number of characters needed in line number
            let mut line_number_chars = 1;
            let mut line_count = editor.with_buffer(|buffer| buffer.lines.len());
            while line_count >= 10 {
                line_count /= 10;
                line_number_chars += 1;
            }

            // Calculate line number width
            let mut line_number_width = 0.0;
            {
                let mut line_number_cache = LINE_NUMBER_CACHE.get().unwrap().lock().unwrap();
                line_number_cache.clear_if_oversized();
                if let Some(layout_line) = line_number_cache
                    .get(
                        font_system.raw(),
                        LineNumberKey {
                            number: 1,
                            width: line_number_chars,
                        },
                    )
                    .first()
                {
                    let line_width = layout_line.w * metrics.font_size;
                    if line_width > line_number_width {
                        line_number_width = line_width;
                    }
                }
            }

            (line_number_chars, (line_number_width + 8.0).ceil() as i32)
        } else {
            (0, 0)
        };

        // Save editor offset in state
        if state.editor_offset_x.replace(editor_offset_x) != editor_offset_x {
            // Mark buffer as needing redraw if editor offset has changed
            editor.set_redraw(true);
        }

        // Set metrics and size
        editor.with_buffer_mut(|buffer| {
            buffer.set_metrics_and_size(
                metrics,
                Some((image_w - editor_offset_x) as f32),
                Some(image_h as f32),
            )
        });

        // Shape and layout as needed
        editor.shape_as_needed(font_system.raw(), true);

        let mut gutter = state.gutter.lock().unwrap();
        let needs_gutter_sync = editor.redraw()
            || !gutter.initialized
            || (self.line_numbers && gutter.buffer.is_none())
            || (!self.line_numbers && gutter.buffer.is_some());

        if needs_gutter_sync {
            let mut first_line_top = 0.0f32;
            gutter.scratch_rows.clear();

            // Collect visible line numbers and compute scrollbars in one pass.
            editor.with_buffer(|buffer| {
                let mut start_line_opt = None;
                let mut end_line = 0;
                let mut max_line_width = 0.0;
                let mut layout_run_count = 0usize;
                let mut last_line_number = 0usize;
                for run in buffer.layout_runs() {
                    if layout_run_count == 0 {
                        first_line_top = run.line_top;
                    }
                    layout_run_count += 1;
                    end_line = run.line_i;
                    if start_line_opt.is_none() {
                        start_line_opt = Some(end_line);
                    }
                    if run.line_w > max_line_width {
                        max_line_width = run.line_w;
                    }
                    if self.line_numbers {
                        let line_number = run.line_i.saturating_add(1);
                        if line_number != last_line_number {
                            last_line_number = line_number;
                            gutter.scratch_rows.push(Some(line_number));
                        } else {
                            gutter.scratch_rows.push(None);
                        }
                    }
                }

                let start_line = start_line_opt.unwrap_or(end_line);
                let lines = buffer.lines.len();
                let start_y = (start_line * image_h as usize) / lines;
                let end_y = ((end_line + 1) * image_h as usize) / lines;

                let original_condition = start_line > 0 || (end_line + 1) < lines;
                let visible_runs = (((image_h as f32 / scale_factor) / metrics.line_height)
                    .floor() as usize)
                    .max(1);
                let wrap_overflow = layout_run_count > visible_runs;
                let scrollable = original_condition || wrap_overflow;
                if scrollable {
                    let rect = Rectangle::new(
                        [image_w as f32 / scale_factor, start_y as f32 / scale_factor].into(),
                        Size::new(
                            scrollbar_size as f32,
                            (end_y as f32 - start_y as f32) / scale_factor,
                        ),
                    );
                    state.scrollbar_v_rect.set(Some(rect));
                } else {
                    state.scrollbar_v_rect.set(None);
                }

                let (buffer_w_opt, buffer_h_opt) = buffer.size();
                let buffer_w = buffer_w_opt.unwrap_or(0.0);
                let buffer_h = buffer_h_opt.unwrap_or(0.0);
                let scrollbar_h_width = (image_w as f32) / scale_factor;
                if buffer_w < max_line_width {
                    let rect = Rectangle::new(
                        [
                            (buffer.scroll().horizontal / max_line_width) * scrollbar_h_width,
                            buffer_h / scale_factor - scrollbar_size as f32,
                        ]
                        .into(),
                        Size::new(
                            (buffer_w / max_line_width) * scrollbar_h_width,
                            scrollbar_size as f32,
                        ),
                    );
                    state.scrollbar_h_rect.set(Some(rect));
                } else {
                    state.scrollbar_h_rect.set(None);
                }
            });

            if self.line_numbers {
                gutter.sync(
                    font_system.raw(),
                    metrics,
                    editor_offset_x,
                    line_number_chars,
                    first_line_top,
                );
            } else {
                gutter.clear_line_numbers();
            }

            gutter.initialized = true;
            // Clear redraw flag
            editor.set_redraw(false);
            state.scale_factor.set(scale_factor);
        }

        let gutter_colors = if self.line_numbers && editor_offset_x > 0 {
            let convert_color = |color: syntect::highlighting::Color| {
                cosmic_text::Color::rgba(color.r, color.g, color.b, color.a)
            };
            let syntax_theme = editor.theme();
            let gutter_bg = syntax_theme
                .settings
                .gutter
                .map_or(editor.background_color(), convert_color);
            let gutter_fg = syntax_theme
                .settings
                .gutter_foreground
                .map_or(editor.foreground_color(), convert_color);
            Some((gutter_bg, gutter_fg))
        } else {
            None
        };

        let image_position = layout.position() + [self.padding.left, self.padding.top].into();

        // Draw editor UI
        renderer.with_translation(Vector::new(view_position.x, view_position.y), |renderer| {
            renderer.with_transformation(Transformation::scale(1.0 / scale_factor), |renderer| {
                // Draw line numbers directly via GPU quad + cryoglyph text
                if let (Some((gutter_bg, gutter_fg)), Some(gutter_buffer)) =
                    (gutter_colors, gutter.buffer.as_ref())
                {
                    let gutter_clip = Rectangle::new(
                        Point::new(0.0, 0.0),
                        Size::new(editor_offset_x as f32, image_h as f32),
                    );
                    if gutter_bg.a() > 0 {
                        renderer.fill_quad(
                            Quad {
                                bounds: gutter_clip,
                                ..Default::default()
                            },
                            Color::from_rgba8(
                                gutter_bg.r(),
                                gutter_bg.g(),
                                gutter_bg.b(),
                                f32::from(gutter_bg.a()) / 255.0,
                            ),
                        );
                    }
                    renderer.fill_raw(Raw {
                        buffer: Arc::downgrade(gutter_buffer),
                        position: Point::new(0.0, gutter.first_line_top),
                        color: Color::from_rgba8(
                            gutter_fg.r(),
                            gutter_fg.g(),
                            gutter_fg.b(),
                            f32::from(gutter_fg.a()) / 255.0,
                        ),
                        clip_bounds: gutter_clip,
                    });
                }

                // Calculate editor position
                let scroll_x = editor.with_buffer(|buffer| buffer.scroll().horizontal);
                let pos = Point::new(editor_offset_x as f32 - scroll_x, 0.0);
                let size = Size::new((image_w - editor_offset_x) as f32, image_h as f32);
                let clip_bounds = Rectangle::new(Point::new(editor_offset_x as f32, 0.0), size);
                renderer.with_layer(clip_bounds, |renderer| {
                    // Create custom renderer for rectangles
                    let mut custom_renderer = CustomRenderer { renderer, pos };

                    // Draw line highlight
                    if self.highlight_current_line {
                        let line_highlight = {
                            let convert_color = |color: syntect::highlighting::Color| {
                                cosmic_text::Color::rgba(color.r, color.g, color.b, color.a)
                            };
                            let syntax_theme = editor.theme();
                            //TODO: ideal fallback for line highlight color
                            syntax_theme
                                .settings
                                .line_highlight
                                .map_or(editor.background_color(), convert_color)
                        };

                        let cursor = editor.cursor();
                        editor.with_buffer(|buffer| {
                            for run in buffer.layout_runs() {
                                if run.line_i != cursor.line {
                                    continue;
                                }

                                custom_renderer.rectangle(
                                    scroll_x as i32,
                                    run.line_top as i32,
                                    (image_w - editor_offset_x) as u32,
                                    metrics.line_height as u32,
                                    line_highlight,
                                );
                            }
                        });
                    }

                    // Draw find matches behind selection and cursor
                    if let Some((matches, current, other_color, current_color)) = self.find_matches {
                        editor.with_buffer(|buffer| {
                            for run in buffer.layout_runs() {
                                for &(start, end) in matches {
                                    if run.line_i < start.line || run.line_i > end.line {
                                        continue;
                                    }
                                    let color = if current == Some((start, end)) {
                                        current_color
                                    } else {
                                        other_color
                                    };
                                    for (x, w) in run.highlight(start, end) {
                                        custom_renderer.rectangle(
                                            x as i32,
                                            run.line_top as i32,
                                            w.ceil().max(1.0) as u32,
                                            run.line_height as u32,
                                            color,
                                        );
                                    }
                                }
                            }
                        });
                    }

                    // Draw editor selection, cursor, etc.
                    editor.render(&mut custom_renderer);

                    // Draw editor text
                    match editor.buffer_ref() {
                        cosmic_text::BufferRef::Arc(buffer) => {
                            renderer.fill_raw(Raw {
                                buffer: Arc::downgrade(buffer),
                                position: pos,
                                color: Color::from_rgba(1.0, 1.0, 1.0, 1.0),
                                clip_bounds,
                            });
                        }
                        _ => {
                            log::error!("cosmic-text buffer not an Arc");
                        }
                    }
                })
            })
        });

        // Draw vertical scrollbar
        if let Some(scrollbar_v_rect) = state.scrollbar_v_rect.get() {
            // neutral_3, 0.7
            let track_color = cosmic_theme
                .palette
                .neutral_3
                .without_alpha()
                .with_alpha(0.7);

            // Draw track quad
            renderer.fill_quad(
                Quad {
                    bounds: Rectangle::new(
                        Point::new(image_position.x + scrollbar_v_rect.x, image_position.y),
                        Size::new(scrollbar_v_rect.width, layout.bounds().height),
                    ),
                    border: Border {
                        radius: (scrollbar_v_rect.width / 2.0).into(),
                        width: 0.0,
                        color: Color::TRANSPARENT,
                    },
                    ..Default::default()
                },
                Color::from(track_color),
            );

            let pressed = matches!(&state.dragging, Some(Dragging::ScrollbarV { .. }));

            let mut hover = false;
            if let Some(p) = cursor_position.position_in(layout.bounds()) {
                let x = p.x - self.padding.left;
                if x >= scrollbar_v_rect.x && x < (scrollbar_v_rect.x + scrollbar_v_rect.width) {
                    hover = true;
                }
            }

            let mut scrollbar_draw =
                scrollbar_v_rect + Vector::new(image_position.x, image_position.y);
            if !hover && !pressed {
                // Decrease draw width and keep centered when not hovered or pressed
                scrollbar_draw.width /= 2.0;
                scrollbar_draw.x += scrollbar_draw.width / 2.0;
            }

            // neutral_6, 0.7
            let base_color = cosmic_theme
                .palette
                .neutral_6
                .without_alpha()
                .with_alpha(0.7);
            let scrollbar_color = if pressed {
                // pressed_state_color, 0.5
                cosmic_theme
                    .background(theme.transparent)
                    .component
                    .pressed
                    .without_alpha()
                    .with_alpha(0.5)
                    .over(base_color)
            } else if hover {
                // hover_state_color, 0.2
                cosmic_theme
                    .background(theme.transparent)
                    .component
                    .hover
                    .without_alpha()
                    .with_alpha(0.2)
                    .over(base_color)
            } else {
                base_color
            };

            // Draw scrollbar quad
            renderer.fill_quad(
                Quad {
                    bounds: scrollbar_draw,
                    border: Border {
                        radius: (scrollbar_draw.width / 2.0).into(),
                        width: 0.0,
                        color: Color::TRANSPARENT,
                    },
                    ..Default::default()
                },
                Color::from(scrollbar_color),
            );
        }

        // Draw horizontal scrollbar
        //TODO: reduce repitition
        if let Some(scrollbar_h_rect) = state.scrollbar_h_rect.get() {
            /*
            // neutral_3, 0.7
            let track_color = cosmic_theme
                .palette
                .neutral_3
                .without_alpha()
                .with_alpha(0.7);

            // Draw track quad
            renderer.fill_quad(
                Quad {
                    bounds: Rectangle::new(
                        Point::new(
                            image_position.x + scrollbar_h_rect.x,
                            image_position.y + scrollbar_h_rect.y,
                        ),
                        Size::new(
                            layout.bounds().width - scrollbar_h_rect.x - scrollbar_size as f32,
                            scrollbar_h_rect.height,
                        ),
                    ),
                    border: Border {
                        radius: (scrollbar_h_rect.height / 2.0).into(),
                        width: 0.0,
                        color: Color::TRANSPARENT,
                    },
                    ..Default::default()
                },
                Color::from(track_color),
            );
            */

            let pressed = matches!(&state.dragging, Some(Dragging::ScrollbarH { .. }));

            let mut hover = false;
            if let Some(p) = cursor_position.position_in(layout.bounds()) {
                let y = p.y - self.padding.top;
                if y >= scrollbar_h_rect.y && y < (scrollbar_h_rect.y + scrollbar_h_rect.height) {
                    hover = true;
                }
            }

            let mut scrollbar_draw =
                scrollbar_h_rect + Vector::new(image_position.x, image_position.y);
            if !hover && !pressed {
                // Decrease draw width and keep centered when not hovered or pressed
                scrollbar_draw.height /= 2.0;
                scrollbar_draw.y += scrollbar_draw.height / 2.0;
            }

            // neutral_6, 0.7
            let base_color = cosmic_theme
                .palette
                .neutral_6
                .without_alpha()
                .with_alpha(0.7);
            let scrollbar_color = if pressed {
                // pressed_state_color, 0.5
                cosmic_theme
                    .background(theme.transparent)
                    .component
                    .pressed
                    .without_alpha()
                    .with_alpha(0.5)
                    .over(base_color)
            } else if hover {
                // hover_state_color, 0.2
                cosmic_theme
                    .background(theme.transparent)
                    .component
                    .hover
                    .without_alpha()
                    .with_alpha(0.2)
                    .over(base_color)
            } else {
                base_color
            };

            // Draw scrollbar quad
            renderer.fill_quad(
                Quad {
                    bounds: scrollbar_draw,
                    border: Border {
                        radius: (scrollbar_draw.height / 2.0).into(),
                        width: 0.0,
                        color: Color::TRANSPARENT,
                    },
                    ..Default::default()
                },
                Color::from(scrollbar_color),
            );
        }

        let duration = instant.elapsed();
        log::trace!("redraw {}, {}: {:?}", view_w, view_h, duration);
    }

    fn update(
        &mut self,
        tree: &mut widget::Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor_position: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle<f32>,
    ) {
        let state = tree.state.downcast_mut::<State>();
        let editor_offset_x = state.editor_offset_x.get();
        let scale_factor = state.scale_factor.get();
        let scrollbar_v_rect = state.scrollbar_v_rect.get();
        let mut editor = self.editor.lock().unwrap();
        let (buffer_size, buffer_scroll) =
            editor.with_buffer(|buffer| (buffer.size(), buffer.scroll()));
        let last_changed = editor.changed();
        //TODO: better handling of status line update
        let (last_parser_mode, last_parser_cmd) = {
            let parser = editor.parser();
            (parser.mode.clone(), parser.cmd)
        };
        let mut font_system = font_system().write().unwrap();
        let mut editor = editor.borrow_with(font_system.raw());

        // Adjust motions based on Ctrl and Shift
        fn motion_modifiers(
            editor: &mut BorrowedWithFontSystem<'_, ViEditor<'static, 'static>>,
            original_motion: Motion,
            modifiers: Modifiers,
        ) {
            let motion = if modifiers.control() {
                match original_motion {
                    Motion::Left => Motion::LeftWord,
                    Motion::Right => Motion::RightWord,
                    Motion::Home => Motion::BufferStart,
                    Motion::End => Motion::BufferEnd,
                    _ => original_motion,
                }
            } else {
                original_motion
            };
            let cursor = editor.cursor();
            match editor.selection() {
                Selection::None => {
                    if modifiers.shift() {
                        //TODO: Selection::Word if ctrl held?
                        editor.set_selection(Selection::Normal(cursor));
                    }
                }
                _ => {
                    if !modifiers.shift() {
                        editor.set_selection(Selection::None)
                    }
                }
            }
            editor.action(Action::Motion(motion));
        }

        // Pre-select word for CTRL+<backspace> and CTRL+<delete>
        fn delete_modifiers(
            editor: &mut BorrowedWithFontSystem<'_, ViEditor<'static, 'static>>,
            motion_to_apply: Motion,
            modifiers: Modifiers,
        ) {
            if modifiers.control() && editor.selection() == Selection::None {
                let cursor = editor.cursor();
                editor.set_selection(Selection::Normal(cursor));
                editor.action(Action::Motion(motion_to_apply));
            }
        }

        if let Some(on_focus) = self.on_focus.as_ref()
            && state.emit_focus
        {
            state.emit_focus = false;
            shell.publish(on_focus.clone());
        }

        match event {
            Event::Keyboard(KeyEvent::KeyPressed {
                modified_key: Key::Named(key),
                modifiers,
                ..
            }) if state.is_focused => match key {
                Named::ArrowLeft => {
                    motion_modifiers(&mut editor, Motion::Left, *modifiers);
                    shell.capture_event();
                }
                Named::ArrowRight => {
                    motion_modifiers(&mut editor, Motion::Right, *modifiers);
                    shell.capture_event();
                }
                Named::ArrowUp => {
                    motion_modifiers(&mut editor, Motion::Up, *modifiers);
                    shell.capture_event();
                }
                Named::ArrowDown => {
                    motion_modifiers(&mut editor, Motion::Down, *modifiers);
                    shell.capture_event();
                }
                Named::Home => {
                    motion_modifiers(&mut editor, Motion::Home, *modifiers);
                    shell.capture_event();
                }
                Named::End => {
                    motion_modifiers(&mut editor, Motion::End, *modifiers);
                    shell.capture_event();
                }
                // Ctrl+PageUp is left to the app (switching tabs).
                Named::PageUp if !modifiers.control() => {
                    motion_modifiers(&mut editor, Motion::PageUp, *modifiers);
                    shell.capture_event();
                }
                // Ctrl+PageDown is left to the app (switching tabs).
                Named::PageDown if !modifiers.control() => {
                    motion_modifiers(&mut editor, Motion::PageDown, *modifiers);
                    shell.capture_event();
                }
                Named::Escape => {
                    editor.action(Action::Escape);
                    shell.capture_event();
                }
                Named::Enter => {
                    editor.action(Action::Enter);
                    shell.capture_event();
                }
                Named::Backspace => {
                    delete_modifiers(&mut editor, Motion::LeftWord, *modifiers);
                    editor.action(Action::Backspace);
                    editor.set_redraw(true);
                    shell.capture_event();
                }
                Named::Delete => {
                    delete_modifiers(&mut editor, Motion::RightWord, *modifiers);
                    editor.action(Action::Delete);
                    editor.set_redraw(true);
                    shell.capture_event();
                }
                Named::Tab if !modifiers.control() && !modifiers.alt() => {
                    if modifiers.shift() {
                        editor.action(Action::Unindent);
                    } else if self.hard_tabs {
                        editor.action(Action::Insert('\t'));
                    } else {
                        editor.action(Action::Indent);
                    }
                    shell.capture_event();
                }
                _ => (),
            },
            Event::Keyboard(KeyEvent::KeyPressed { text, .. }) if state.is_focused => {
                let character = text
                    .clone()
                    .unwrap_or_default()
                    .chars()
                    .next()
                    .unwrap_or_default();
                // Only parse keys when Super, Ctrl, and Alt are not pressed
                if !state.modifiers.logo() && !state.modifiers.control() && !state.modifiers.alt() {
                    if !character.is_control() {
                        editor.action(Action::Insert(character));
                    }
                    shell.capture_event();
                }
            }
            Event::Keyboard(KeyEvent::ModifiersChanged(modifiers)) => {
                if modifiers.shift() && !state.modifiers.shift() {
                    let anchor = editor.cursor();
                    *state.shift_anchor.lock().unwrap() = Some(anchor);
                } else if !modifiers.shift() && state.modifiers.shift() {
                    *state.shift_anchor.lock().unwrap() = None;
                }
                state.modifiers = *modifiers;
            }
            Event::InputMethod(event) => match event {
                InputMethodEvent::Opened | InputMethodEvent::Closed => {
                    let metrics = self.metrics.scale(scale_factor);
                    state.preedit = matches!(event, InputMethodEvent::Opened).then(|| {
                        let mut preedit = Preedit::new();
                        preedit.text_size = Some(metrics.font_size.into());
                        preedit
                    });
                }
                InputMethodEvent::Preedit(content, selection) => {
                    if state.is_focused {
                        state.preedit = Some(Preedit {
                            content: content.to_owned(),
                            selection: selection.clone(),
                            text_size: Some(self.metrics.font_size.into()),
                        });
                    }
                }
                InputMethodEvent::Commit(text) => {
                    if state.is_focused {
                        editor.start_change();
                        editor.insert_string(text, None);
                        editor.finish_change();
                        shell.capture_event();
                    }
                }
            },
            Event::Mouse(MouseEvent::ButtonPressed(button)) => {
                if let Some(p) = cursor_position.position_in(layout.bounds()) {
                    state.is_focused = true;

                    if let Some(on_focus) = self.on_focus.as_ref() {
                        shell.publish(on_focus.clone());
                    }

                    // Handle left click drag
                    if let Button::Left = button {
                        let x_logical = p.x - self.padding.left;
                        let y_logical = p.y - self.padding.top;
                        let mut x = x_logical * scale_factor - editor_offset_x as f32;
                        let y = y_logical * scale_factor;

                        // Do this first as the horizontal scrollbar is on top of the buffer
                        if let Some(scrollbar_h_rect) = state.scrollbar_h_rect.get()
                            && scrollbar_h_rect.contains(Point::new(x_logical, y_logical))
                        {
                            state.dragging = Some(Dragging::ScrollbarH {
                                start_x: x,
                                start_scroll: editor.with_buffer(|buffer| buffer.scroll()),
                            });
                        }

                        if matches!(state.dragging, Some(Dragging::ScrollbarH { .. })) {
                            // The horizontal scrollbar is on top of the buffer,
                            // so we need to ignore clicks when it is being dragged
                        } else if x >= 0.0
                            && x < buffer_size.0.unwrap_or(0.0)
                            && y >= 0.0
                            && y < buffer_size.1.unwrap_or(0.0)
                        {
                            x += buffer_scroll.horizontal;
                            let click_kind =
                                if let Some((click_kind, click_time)) = state.click.take() {
                                    if click_time.elapsed() < self.click_timing {
                                        match click_kind {
                                            ClickKind::Single => ClickKind::Double,
                                            ClickKind::Double => ClickKind::Triple,
                                            ClickKind::Triple => ClickKind::Single,
                                        }
                                    } else {
                                        ClickKind::Single
                                    }
                                } else {
                                    ClickKind::Single
                                };
                            let maybe_anchor = if state.modifiers.shift() {
                                *state.shift_anchor.lock().unwrap()
                            } else {
                                None
                            };

                            if let Some(anchor) = maybe_anchor {
                                editor.set_selection(Selection::Normal(anchor));
                            }

                            match click_kind {
                                ClickKind::Single => editor.action(Action::Click {
                                    x: x as i32,
                                    y: y as i32,
                                }),
                                ClickKind::Double => editor.action(Action::DoubleClick {
                                    x: x as i32,
                                    y: y as i32,
                                }),
                                ClickKind::Triple => editor.action(Action::TripleClick {
                                    x: x as i32,
                                    y: y as i32,
                                }),
                            }

                            if let Some(anchor) = maybe_anchor {
                                editor.set_selection(Selection::Normal(anchor));
                            }
                            state.click = Some((click_kind, Instant::now()));
                            state.dragging = Some(Dragging::Buffer);
                        } else if let Some(scrollbar_v_rect) = scrollbar_v_rect {
                            if scrollbar_v_rect.contains(Point::new(x_logical, y_logical)) {
                                state.dragging = Some(Dragging::ScrollbarV {
                                    start_y: y,
                                    start_scroll: editor.with_buffer(|buffer| buffer.scroll()),
                                });
                            } else if x_logical >= scrollbar_v_rect.x
                                && x_logical < (scrollbar_v_rect.x + scrollbar_v_rect.width)
                            {
                                editor.with_buffer_mut(|buffer| {
                                    let mut scroll = buffer.scroll();
                                    //TODO: if buffer height is undefined, what should this do?
                                    let scroll_line = ((y / buffer.size().1.unwrap_or(1.0))
                                        * buffer.lines.len() as f32)
                                        as i32;
                                    scroll.line = scroll_line.try_into().unwrap_or_default();
                                    buffer.set_scroll(scroll);
                                    state.dragging = Some(Dragging::ScrollbarV {
                                        start_y: y,
                                        start_scroll: buffer.scroll(),
                                    });
                                });
                            }
                        }
                    }

                    // Update context menu state
                    if let Some(on_context_menu) = &self.on_context_menu {
                        shell.publish((on_context_menu)(
                            !self.has_context_menu && matches!(button, Button::Right),
                        ));
                    }

                    shell.capture_event();
                } else {
                    state.is_focused = false;
                }
            }
            Event::Mouse(MouseEvent::ButtonReleased(Button::Left)) => {
                state.dragging = None;
                if cursor_position.position_in(layout.bounds()).is_some() {
                    shell.capture_event();
                }
                if let Some(on_auto_scroll) = &self.on_auto_scroll {
                    shell.publish(on_auto_scroll(None));
                }
            }
            Event::Mouse(MouseEvent::CursorMoved { .. }) => {
                if let Some(dragging) = &state.dragging {
                    if let Some(p) = cursor_position.position() {
                        let x_logical = (p.x - layout.bounds().x) - self.padding.left;
                        let y_logical = (p.y - layout.bounds().y) - self.padding.top;
                        let mut x = x_logical * scale_factor - editor_offset_x as f32;
                        let y = y_logical * scale_factor;
                        match dragging {
                            Dragging::Buffer => {
                                x += buffer_scroll.horizontal;
                                editor.action(Action::Drag {
                                    x: x as i32,
                                    y: y as i32,
                                });
                                let auto_scroll = editor.with_buffer(|buffer| {
                                    //TODO: ideal auto scroll speed
                                    let speed = 10.0;
                                    if y < 0.0 {
                                        Some(y * speed)
                                    } else if y > buffer.size().1.unwrap_or(0.0) {
                                        Some((y - buffer.size().1.unwrap_or(0.0)) * speed)
                                    } else {
                                        None
                                    }
                                });
                                if let Some(on_auto_scroll) = &self.on_auto_scroll {
                                    shell.publish(on_auto_scroll(auto_scroll));
                                }
                            }
                            Dragging::ScrollbarV {
                                start_y,
                                start_scroll,
                            } => {
                                editor.with_buffer_mut(|buffer| {
                                    let mut scroll = buffer.scroll();
                                    //TODO: if buffer size is undefined, what should this do?
                                    let scroll_offset = (((y - start_y)
                                        / buffer.size().1.unwrap_or(1.0))
                                        * buffer.lines.len() as f32)
                                        as i32;
                                    scroll.line = (start_scroll.line as i32 + scroll_offset)
                                        .try_into()
                                        .unwrap_or_default();
                                    buffer.set_scroll(scroll);
                                });
                            }
                            Dragging::ScrollbarH {
                                start_x,
                                start_scroll,
                            } => {
                                editor.with_buffer_mut(|buffer| {
                                    //TODO: store this in state?
                                    let mut max_line_width = 0.0;
                                    for run in buffer.layout_runs() {
                                        if run.line_w > max_line_width {
                                            max_line_width = run.line_w;
                                        }
                                    }

                                    let buffer_w = buffer.size().0.unwrap_or(0.0);
                                    let mut scroll = buffer.scroll();
                                    let scroll_offset = ((x - start_x) / buffer_w) * max_line_width;
                                    scroll.horizontal = (start_scroll.horizontal + scroll_offset)
                                        .min(max_line_width - buffer_w)
                                        .max(0.0);
                                    buffer.set_scroll(scroll);
                                });
                            }
                        }
                    }
                    shell.capture_event();
                }
            }
            Event::Mouse(MouseEvent::WheelScrolled { delta }) => {
                if let Some(_p) = cursor_position.position_in(layout.bounds()) {
                    let line_height = editor.with_buffer(|buffer| buffer.metrics().line_height);
                    let (x, y) = scroll_delta_physical(*delta, line_height, scale_factor);
                    editor.action(Action::Scroll { pixels: y });
                    editor.with_buffer_mut(|buffer| {
                        //TODO: store this in state?
                        let mut max_line_width = 0.0;
                        for run in buffer.layout_runs() {
                            if run.line_w > max_line_width {
                                max_line_width = run.line_w;
                            }
                        }

                        let buffer_w = buffer.size().0.unwrap_or(0.0);
                        let mut scroll = buffer.scroll();
                        scroll.horizontal = (scroll.horizontal + x)
                            .min(max_line_width - buffer_w)
                            .max(0.0);
                        buffer.set_scroll(scroll);
                    });
                    shell.capture_event();
                }
            }
            Event::Window(WindowEvent::RedrawRequested(_now)) if state.is_focused => {
                state.caret_position = editor.cursor_position().unwrap_or(state.caret_position);
                shell.request_input_method(&self.input_method(state, scale_factor, layout));
            }
            _ => (),
        }

        let drawing = matches!(event, Event::Window(WindowEvent::RedrawRequested(_)));
        if drawing && (editor.redraw() || editor.highlight_pending()) {
            // What this frame will show.
            match state.highlighting.as_ref().map(mpsc::Receiver::try_recv) {
                None | Some(Err(mpsc::TryRecvError::Empty)) => (),
                Some(Ok(done)) => {
                    editor.finish_highlight(done);
                    state.highlighting = None;
                }
                Some(Err(mpsc::TryRecvError::Disconnected)) => state.highlighting = None,
            }
            editor.shape_as_needed(true);
            // A long way down a file just opened the lines above are
            // highlighted on a thread, a part at a time; the window looks in
            // now and then until they are done, and not a frame more.
            if editor.highlight_pending() {
                if state.highlighting.is_none()
                    && let Some(job) = editor.highlight_job(HIGHLIGHT_LINES)
                {
                    let (done, highlighting) = mpsc::channel();
                    let thread = std::thread::Builder::new().name("lume-highlight".into());
                    if thread.spawn(move || drop(done.send(job.run()))).is_ok() {
                        state.highlighting = Some(highlighting);
                    }
                }
                shell.request_redraw_at(Instant::now() + HIGHLIGHT_LOOK);
            } else {
                state.highlighting = None;
            }
        }

        if let Some(on_changed) = &self.on_changed {
            //TODO: better handling of status line update
            let parser = editor.parser();
            if editor.changed() != last_changed
                || (&parser.mode, &parser.cmd) != (&last_parser_mode, &last_parser_cmd)
            {
                shell.publish(on_changed.clone());
            }
        }

        // The frame about to be drawn shows it already.
        if editor.redraw() && !drawing {
            shell.request_redraw();
        }
    }
}

impl<'a, Message> From<TextBox<'a, Message>> for Element<'a, Message, cosmic::Theme, Renderer>
where
    Message: Clone + 'a,
{
    fn from(text_box: TextBox<'a, Message>) -> Self {
        Self::new(text_box)
    }
}

enum ClickKind {
    Single,
    Double,
    Triple,
}

#[derive(Debug)]
enum Dragging {
    Buffer,
    ScrollbarV { start_y: f32, start_scroll: Scroll },
    ScrollbarH { start_x: f32, start_scroll: Scroll },
}

pub struct State {
    modifiers: Modifiers,
    click: Option<(ClickKind, Instant)>,
    dragging: Option<Dragging>,
    editor_offset_x: Cell<i32>,
    is_focused: bool,
    emit_focus: bool,
    scale_factor: Cell<f32>,
    scrollbar_v_rect: Cell<Option<Rectangle<f32>>>,
    scrollbar_h_rect: Cell<Option<Rectangle<f32>>>,
    gutter: Mutex<GutterState>,
    shift_anchor: Mutex<Option<Cursor>>,
    caret_position: (i32, i32),
    preedit: Option<Preedit>,
    /// The lines above the view being highlighted on a thread.
    highlighting: Option<mpsc::Receiver<cosmic_text::Highlights>>,
}

impl State {
    /// Creates a new [`State`].
    pub fn new() -> State {
        State {
            modifiers: Modifiers::empty(),
            click: None,
            dragging: None,
            editor_offset_x: Cell::new(0),
            is_focused: false,
            emit_focus: false,
            scale_factor: Cell::new(1.0),
            scrollbar_v_rect: Cell::new(None),
            scrollbar_h_rect: Cell::new(None),
            gutter: Mutex::new(GutterState::new()),
            shift_anchor: Mutex::new(None),
            caret_position: (0, 0),
            preedit: None,
            highlighting: None,
        }
    }
}

impl operation::Focusable for State {
    fn is_focused(&self) -> bool {
        self.is_focused
    }

    fn focus(&mut self) {
        if !self.is_focused {
            self.emit_focus = true;
        }
        self.is_focused = true;
    }

    fn unfocus(&mut self) {
        self.is_focused = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_rows(gutter: &mut GutterState, rows: &[Option<usize>]) {
        gutter.scratch_rows.clear();
        gutter.scratch_rows.extend_from_slice(rows);
    }

    fn buffer_texts(gutter: &GutterState) -> Vec<String> {
        gutter
            .buffer
            .as_ref()
            .expect("gutter buffer")
            .lines
            .iter()
            .map(|l| l.text().to_string())
            .collect()
    }

    #[test]
    fn gutter_reuses_buffer_when_unchanged_and_rotates_on_scroll() {
        let mut font_system = FontSystem::new();
        let mut gutter = GutterState::new();
        let metrics = Metrics::new(21.0, 30.0);

        let initial: Vec<Option<usize>> = (1..=30).map(Some).collect();
        set_rows(&mut gutter, &initial);
        assert_eq!(gutter.sync(&mut font_system, metrics, 48, 2, 0.0), 30);
        assert_eq!(buffer_texts(&gutter)[0], " 1");
        assert_eq!(buffer_texts(&gutter)[29], "30");

        // Same visible rows (e.g., cursor edit without scrolling): zero updates.
        set_rows(&mut gutter, &initial);
        assert_eq!(gutter.sync(&mut font_system, metrics, 48, 2, 0.0), 0);

        // Scroll down 4 lines: only the 4 newly entering bottom lines update.
        let down: Vec<Option<usize>> = (5..=34).map(Some).collect();
        set_rows(&mut gutter, &down);
        assert_eq!(gutter.sync(&mut font_system, metrics, 48, 2, 0.0), 4);
        assert_eq!(buffer_texts(&gutter)[0], " 5");
        assert_eq!(buffer_texts(&gutter)[29], "34");

        // Scroll up 3 lines: only the 3 newly entering top lines update.
        let up: Vec<Option<usize>> = (2..=31).map(Some).collect();
        set_rows(&mut gutter, &up);
        assert_eq!(gutter.sync(&mut font_system, metrics, 48, 2, -6.0), 3);
        assert_eq!(buffer_texts(&gutter)[0], " 2");
        assert_eq!(buffer_texts(&gutter)[29], "31");
        assert_eq!(gutter.first_line_top, -6.0);
    }

    #[test]
    fn gutter_handles_wrapped_continuations_digit_width_and_disable() {
        let mut font_system = FontSystem::new();
        let mut gutter = GutterState::new();
        let metrics = Metrics::new(21.0, 30.0);

        set_rows(&mut gutter, &[Some(9), None, None, Some(10), None]);
        assert_eq!(gutter.sync(&mut font_system, metrics, 48, 2, 0.0), 2);
        assert_eq!(buffer_texts(&gutter), vec![" 9", "", "", "10", ""]);
        assert!(
            gutter
                .buffer
                .as_ref()
                .unwrap()
                .lines
                .iter()
                .all(|l| l.layout_opt().is_some())
        );

        // Growing from 2 digits to 3 digits rebuilds all visible labels with
        // the new right-alignment width.
        set_rows(&mut gutter, &[Some(99), Some(100)]);
        assert_eq!(gutter.sync(&mut font_system, metrics, 64, 3, 0.0), 2);
        assert_eq!(buffer_texts(&gutter), vec![" 99", "100"]);

        // Disabling line numbers releases the gutter buffer completely.
        gutter.clear_line_numbers();
        assert!(gutter.buffer.is_none());
        assert!(gutter.rows.is_empty());
    }

    #[test]
    fn touchpad_pixel_scroll_moves_same_logical_distance_across_scales() {
        let delta = ScrollDelta::Pixels { x: -3.5, y: -12.0 };
        let logical_line_height = 24.0;

        let (x1, y1) = scroll_delta_physical(delta, logical_line_height * 1.0, 1.0);
        let (x15, y15) = scroll_delta_physical(delta, logical_line_height * 1.5, 1.5);
        let (x2, y2) = scroll_delta_physical(delta, logical_line_height * 2.0, 2.0);

        // Same logical distance (physical / scale_factor) and same line count
        // (y / scaled_line_height) at 1.0x, 1.5x, and 2.0x.
        assert!((x1 / 1.0 - x15 / 1.5).abs() < 1e-5);
        assert!((y1 / 1.0 - y15 / 1.5).abs() < 1e-5);
        assert!((x1 / 1.0 - x2 / 2.0).abs() < 1e-5);
        assert!((y1 / 1.0 - y2 / 2.0).abs() < 1e-5);
        assert!(
            (y1 / (logical_line_height * 1.0) - y15 / (logical_line_height * 1.5)).abs() < 1e-5
        );
        assert!(
            (y1 / (logical_line_height * 1.0) - y2 / (logical_line_height * 2.0)).abs() < 1e-5
        );
    }
}
