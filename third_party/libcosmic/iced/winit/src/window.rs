mod state;

use state::State;
use winit::dpi::PhysicalPosition;

pub use crate::core::window::{Event, Id, RedrawRequest, Settings};

use crate::conversion;
use crate::core::alignment;
use crate::core::input_method;
use crate::core::mouse;
use crate::core::renderer;
use crate::core::text;
use crate::core::theme::{self, Base};
use crate::core::time::{Duration, Instant};
use crate::core::{
    Color, Element, InputMethod, Padding, Point, Rectangle, Size, Text, Vector,
};
use crate::graphics::Compositor;
use crate::program::{self, Program};
use crate::runtime::window::raw_window_handle;

use winit::dpi::{LogicalPosition, LogicalSize};
use winit::monitor::MonitorHandle;
use winit::window::{
    ImeCapabilities, ImeEnableRequest, ImeHint, ImeRequest, ImeRequestData,
};

use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) type ViewFn<M, T, R> = Arc<
    Box<dyn Fn() -> Option<Element<'static, M, T, R>> + Send + Sync + 'static>,
>;

pub struct WindowManager<P, C>
where
    P: Program,
    C: Compositor<Renderer = P::Renderer>,
    P::Theme: theme::Base,
{
    pub(crate) aliases: BTreeMap<winit::window::WindowId, Id>,
    entries: BTreeMap<Id, Window<P, C>>,
}

impl<P, C> WindowManager<P, C>
where
    P: Program,
    C: Compositor<Renderer = P::Renderer>,
    P::Theme: theme::Base,
{
    pub fn new() -> Self {
        Self {
            aliases: BTreeMap::new(),
            entries: BTreeMap::new(),
        }
    }

    pub fn insert(
        &mut self,
        id: Id,
        window: Arc<dyn winit::window::Window>,
        program: &program::Instance<P>,
        compositor: &mut C,
        exit_on_close_request: bool,
        system_theme: theme::Mode,
        resize_border: u32,
        max_size: Option<Size>,
    ) -> &mut Window<P, C> {
        let state = State::new(program, id, system_theme, window.as_ref());
        let surface_size = state.physical_size();
        let surface_version = state.surface_version();
        let surface = compositor.create_surface(
            window.clone(),
            surface_size.width,
            surface_size.height,
        );
        let renderer = compositor.create_renderer();

        self.aliases.retain(|w, i| *w != window.id() && *i != id);
        let _ = self.aliases.insert(window.id(), id);

        self.entries.retain(|old, _| id != *old);
        let _ = self.entries.insert(
            id,
            Window {
                drag_resize_window_func: super::drag_resize::event_func(
                    window.as_ref(),
                    resize_border as f64 * window.scale_factor(),
                ),
                raw: window,
                state,
                exit_on_close_request,
                surface,
                surface_version,
                renderer,
                mouse_interaction: mouse::Interaction::None,
                redraw_at: None,
                retry: Retry::default(),
                preedit: None,
                ime_state: None,
                prev_dnd_destination_rectangles_count: 0,
                viewport_version: 0,
                redraw_requested: false,
                autosize: Autosize::default(),
                keeps_frames: false,
                max_size,
            },
        );

        self.entries
            .get_mut(&id)
            .expect("Get window that was just inserted")
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn is_idle(&self) -> bool {
        self.entries.values().all(|window| {
            window.redraw_at.is_none()
                && window.retry.at.is_none()
                && !window.autosize.is_due()
        })
    }

    pub fn redraw_at(&self) -> Option<Instant> {
        self.entries
            .values()
            .flat_map(|window| [window.redraw_at, window.retry.at])
            .flatten()
            .min()
    }

    pub fn first(&self) -> Option<&Window<P, C>> {
        self.entries.first_key_value().map(|(_id, window)| window)
    }

    pub fn iter_mut(
        &mut self,
    ) -> impl Iterator<Item = (Id, &mut Window<P, C>)> {
        self.entries.iter_mut().map(|(k, v)| (*k, v))
    }

    pub fn get(&self, id: Id) -> Option<&Window<P, C>> {
        self.entries.get(&id)
    }

    pub fn get_mut(&mut self, id: Id) -> Option<&mut Window<P, C>> {
        self.entries.get_mut(&id)
    }

    pub fn ids(&self) -> impl Iterator<Item = Id> + '_ {
        self.entries.keys().cloned()
    }

    pub fn get_mut_alias(
        &mut self,
        id: winit::window::WindowId,
    ) -> Option<(Id, &mut Window<P, C>)> {
        let id = self.aliases.get(&id).copied()?;

        Some((id, self.get_mut(id)?))
    }

    pub fn last_monitor(&self) -> Option<MonitorHandle> {
        self.entries.values().last()?.raw.current_monitor()
    }

    pub fn remove(&mut self, id: Id) -> Option<Window<P, C>> {
        let window = self.entries.remove(&id)?;
        let _ = self.aliases.remove(&window.raw.id());

        Some(window)
    }
}

impl<P, C> Default for WindowManager<P, C>
where
    P: Program,
    C: Compositor<Renderer = P::Renderer>,
    P::Theme: theme::Base,
{
    fn default() -> Self {
        Self::new()
    }
}

/// lume: whether the contents of a window ask for the size they need, which
/// they are to be asked for (`RequestResize`) once they are laid out.
#[derive(Debug, Clone, Copy, Default)]
pub struct Autosize {
    asks: Asks,
    /// The size they last said they need.
    needs: Option<LogicalSize<f32>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Asks {
    /// They do not.
    #[default]
    Never,
    /// They do, and have been laid out since they were last asked.
    Due,
    /// They do, and were asked after they were laid out.
    Asked,
}

impl Autosize {
    /// The contents were built and laid out, and ask for their size or not.
    ///
    /// Only a new interface tells: `UserInterface::relayout` and the layout an
    /// `update` does again are of the widgets that already said so.
    pub fn built(&mut self, autosizes: bool) {
        self.asks = if autosizes { Asks::Due } else { Asks::Never };
    }

    /// The very same contents were laid out again.
    pub fn laid_out(&mut self) {
        self.built(self.is_on());
    }

    /// Whether the contents are to be asked for their size: they are from here
    /// on.
    pub fn ask(&mut self) -> bool {
        let is_due = self.is_due();
        if is_due {
            self.asks = Asks::Asked;
        }
        is_due
    }

    /// The contents need this size. Whether that is news, and the window is to
    /// request it if it has another one.
    ///
    /// Who has the last word is the compositor: a popup that does not fit in the
    /// screen gets less than it requested, and requesting the same once more
    /// gets the same answer, forever.
    pub fn needs(&mut self, size: LogicalSize<f32>) -> bool {
        self.needs.replace(size) != Some(size)
    }

    pub fn is_on(self) -> bool {
        self.asks != Asks::Never
    }

    /// Whether the contents may need another size than the one they asked for,
    /// and no one knows yet.
    pub fn is_due(self) -> bool {
        self.asks == Asks::Due
    }
}

/// lume: when to draw again after a frame could not be presented.
///
/// Nothing but a clock can tell: there may be no commit that would bring a frame
/// callback, and one without a buffer brings none.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Retry {
    at: Option<Instant>,
    /// Since when it fails, and how many times it did.
    failing: Option<(Instant, u32)>,
    /// Whether it ever had a frame on screen.
    shown: bool,
}

impl Retry {
    /// The first time it is tried again at once: most of the time only the
    /// surface has to be configured. Twice as long each time after that.
    const SECOND: Duration = Duration::from_millis(16);
    /// For as long as it fails: a GPU that is gone must not keep the CPU busy.
    const SLOWEST: Duration = Duration::from_secs(1);
    /// How long a window may go without its first frame.
    const HOPELESS: Duration = Duration::from_secs(2);

    /// There is a frame on screen, the one that was drawn last.
    pub fn presented(&mut self) {
        *self = Self {
            shown: true,
            ..Self::default()
        };
    }

    /// The frame did not get through. Returns when the next one is due.
    ///
    /// Who `waited` for a free buffer held up the program all that time.
    pub fn failed(&mut self, now: Instant, waited: bool) -> Instant {
        let (since, times) = self.failing.unwrap_or((now, 0));
        let wait = match times {
            _ if waited => Self::SLOWEST,
            0 => Duration::ZERO,
            _ => (Self::SECOND * (1 << (times - 1).min(6))).min(Self::SLOWEST),
        };
        self.failing = Some((since, times.saturating_add(1)));

        *self.at.insert(now + wait)
    }

    /// Whether nothing is to be drawn yet, whoever asks.
    pub fn is_waiting(&self, now: Instant) -> bool {
        self.at.is_some_and(|at| at > now)
    }

    pub fn take_due(&mut self, now: Instant) -> bool {
        self.at.take_if(|at| *at <= now).is_some()
    }

    /// Whether this is the first failure in a row.
    pub fn is_first(&self) -> bool {
        self.failing.is_some_and(|(_, times)| times == 1)
    }

    /// Whether it was never seen, and should have been long ago.
    pub fn is_hopeless(&self, now: Instant) -> bool {
        !self.shown
            && self.failing.is_some_and(|(since, _)| {
                now.saturating_duration_since(since) >= Self::HOPELESS
            })
    }
}

pub struct Window<P, C>
where
    P: Program,
    C: Compositor<Renderer = P::Renderer>,
    P::Theme: theme::Base,
{
    pub raw: Arc<dyn winit::window::Window>,
    pub state: State<P>,
    pub viewport_version: u64,
    pub drag_resize_window_func: Option<
        Box<
            dyn FnMut(
                &dyn winit::window::Window,
                &winit::event::WindowEvent,
                mouse::Interaction,
            ) -> bool,
        >,
    >,
    pub prev_dnd_destination_rectangles_count: usize,
    pub exit_on_close_request: bool,
    pub mouse_interaction: mouse::Interaction,
    pub surface: C::Surface,
    pub surface_version: u64,
    pub renderer: P::Renderer,
    pub redraw_at: Option<Instant>,
    /// lume: what becomes of a frame that could not be presented.
    pub(crate) retry: Retry,
    preedit: Option<Preedit<P::Renderer>>,
    ime_state: Option<Ime>,
    pub(crate) redraw_requested: bool,
    /// lume: whether its contents ask for the size they need.
    pub autosize: Autosize,
    /// lume: a frame that looks like the one on screen is not presented; the
    /// surface is only committed, for its frame callback.
    pub keeps_frames: bool,
    /// Max size requested by the application, in logical pixels.
    pub max_size: Option<Size>,
}

/// lume: whether the shell's surfaces leave a frame that did not change on
/// screen. `LUME_KEEP_FRAMES=0` presents them all, to compare.
#[cfg(wayland_platform)]
pub(crate) fn keeps_frames() -> bool {
    static ON: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        std::env::var("LUME_KEEP_FRAMES").map_or(true, |v| v != "0")
    });

    *ON
}

impl<P, C> Window<P, C>
where
    P: Program,
    C: Compositor<Renderer = P::Renderer>,
    P::Theme: theme::Base,
{
    /// Applies the application's max size, capped so the surface stays
    /// within `max_dimension` physical pixels at the current scale factor.
    pub fn apply_max_size(&self, max_dimension: Option<u32>) {
        let cap = max_dimension
            .map(|max| (max as f64 / self.raw.scale_factor()).floor() as f32);

        let max_size = match (self.max_size, cap) {
            (Some(size), Some(cap)) => {
                Some(Size::new(size.width.min(cap), size.height.min(cap)))
            }
            (None, Some(cap)) => Some(Size::new(cap, cap)),
            (size, None) => size,
        };

        self.raw.set_max_surface_size(max_size.map(|size| {
            LogicalSize {
                width: size.width,
                height: size.height,
            }
            .into()
        }));
    }

    pub fn position(&self) -> Option<Point> {
        self.raw
            .outer_position()
            .ok()
            .map(|position: PhysicalPosition<i32>| {
                position.to_logical(self.raw.scale_factor())
            })
            .map(|position: LogicalPosition<f32>| Point {
                x: position.x as f32,
                y: position.y as f32,
            })
    }

    pub fn logical_size(&self) -> Size {
        self.state.logical_size()
    }

    pub fn request_redraw(&mut self, redraw_request: RedrawRequest) {
        match redraw_request {
            RedrawRequest::NextFrame => {
                if !self.redraw_requested {
                    self.redraw_requested = true;
                    self.raw.request_redraw();
                }
                self.redraw_at = None;
            }
            RedrawRequest::At(at) => {
                self.redraw_at = Some(at);
                self.redraw_requested = false;
            }
            RedrawRequest::Wait => {}
        }
    }

    pub fn request_input_method(&mut self, input_method: InputMethod) {
        match input_method {
            InputMethod::Disabled => {
                self.set_ime(None);
                self.preedit = None;
            }
            InputMethod::Enabled {
                cursor,
                purpose,
                preedit,
            } => {
                self.set_ime(Some(Ime::new(cursor, purpose)));

                if let Some(preedit) = preedit {
                    if preedit.content.is_empty() {
                        self.preedit = None;
                    } else {
                        let mut overlay =
                            self.preedit.take().unwrap_or_else(Preedit::new);

                        let mut background_color =
                            self.state.background_color();
                        if background_color.a < 1.0 {
                            let style = self.state.theme().base();
                            background_color = style.background_color;
                        }
                        overlay.update(
                            cursor,
                            &preedit,
                            background_color,
                            &self.renderer,
                        );

                        self.preedit = Some(overlay);
                    }
                } else {
                    self.preedit = None;
                }
            }
        }
    }

    pub fn update_mouse(&mut self, interaction: mouse::Interaction) {
        if interaction != self.mouse_interaction {
            if let Some(icon) = conversion::mouse_interaction(interaction) {
                if self.mouse_interaction == mouse::Interaction::Hidden {
                    self.raw.set_cursor_visible(true);
                }

                self.raw.set_cursor(icon.into());
            } else {
                self.raw.set_cursor_visible(false);
            }

            self.mouse_interaction = interaction;
        }
    }

    pub fn draw_preedit(&mut self) {
        if let Some(preedit) = &self.preedit {
            let mut text_color = self.state.text_color();
            let mut background_color = self.state.background_color();
            if background_color.a < 1.0 {
                let style = self.state.theme().base();
                text_color = style.text_color;
                background_color = style.background_color;
            }
            preedit.draw(
                &mut self.renderer,
                text_color,
                background_color,
                &Rectangle::new(
                    Point::ORIGIN,
                    self.state.viewport().logical_size(),
                ),
            );
        }
    }

    /// lume: all of it in one request, or the compositor would hear of a
    /// password as of any other text first.
    fn set_ime(&mut self, ime: Option<Ime>) {
        if let Some(request) = ime_request(self.ime_state, ime) {
            // What cannot be asked for now cannot be the next frame either.
            _ = self.raw.request_ime_update(request);
            self.ime_state = ime;
        }
    }
}

/// lume: what the input method was told of the focused text field. In whole
/// pixels, as it gets it: less than one is no change to tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ime {
    position: (i32, i32),
    size: (i32, i32),
    purpose: input_method::Purpose,
}

impl Ime {
    fn new(cursor: Rectangle, purpose: input_method::Purpose) -> Self {
        Self {
            position: (cursor.x as i32, cursor.y as i32),
            size: (cursor.width as i32, cursor.height as i32),
            purpose,
        }
    }
}

fn ime_request(old: Option<Ime>, new: Option<Ime>) -> Option<ImeRequest> {
    if old == new {
        return None;
    }
    let Some(ime) = new else {
        return Some(ImeRequest::Disable);
    };

    let (x, y) = ime.position;
    let (width, height) = ime.size;
    let data = ImeRequestData::default()
        .with_hint_and_purpose(
            ImeHint::NONE,
            conversion::ime_purpose(ime.purpose),
        )
        .with_cursor_area(
            LogicalPosition::new(x, y).into(),
            LogicalSize::new(width, height).into(),
        );
    if old.is_some() {
        return Some(ImeRequest::Update(data));
    }

    let capabilities = ImeCapabilities::new()
        .with_hint_and_purpose()
        .with_cursor_area();
    ImeEnableRequest::new(capabilities, data).map(ImeRequest::Enable)
}

impl<P, C> raw_window_handle::HasWindowHandle for Window<P, C>
where
    P: Program,
    C: Compositor<Renderer = P::Renderer>,
{
    fn window_handle(
        &self,
    ) -> Result<
        raw_window_handle::WindowHandle<'_>,
        raw_window_handle::HandleError,
    > {
        self.raw.window_handle()
    }
}

impl<P, C> raw_window_handle::HasDisplayHandle for Window<P, C>
where
    P: Program,
    C: Compositor<Renderer = P::Renderer>,
{
    fn display_handle(
        &self,
    ) -> Result<
        raw_window_handle::DisplayHandle<'_>,
        raw_window_handle::HandleError,
    > {
        self.raw.display_handle()
    }
}

struct Preedit<Renderer>
where
    Renderer: text::Renderer,
{
    position: Point,
    content: Renderer::Paragraph,
    spans: Vec<text::Span<'static, (), Renderer::Font>>,
}

impl<Renderer> Preedit<Renderer>
where
    Renderer: text::Renderer,
{
    fn new() -> Self {
        Self {
            position: Point::ORIGIN,
            spans: Vec::new(),
            content: Renderer::Paragraph::default(),
        }
    }

    fn update(
        &mut self,
        cursor: Rectangle,
        preedit: &input_method::Preedit,
        background: Color,
        renderer: &Renderer,
    ) {
        self.position = cursor.position() + Vector::new(0.0, cursor.height);

        let background = Color {
            a: 1.0,
            ..background
        };

        let parts = preedit
            .selection
            .as_ref()
            .and_then(|selection| split(&preedit.content, selection));
        let spans = match parts {
            Some([before, selected, after]) => {
                vec![
                    text::Span::new(before),
                    text::Span::new(if selected.is_empty() {
                        "\u{200A}"
                    } else {
                        selected
                    })
                    .color(background),
                    text::Span::new(after),
                ]
            }
            None => vec![text::Span::new(&preedit.content)],
        };

        if spans != self.spans.as_slice() {
            use text::Paragraph as _;

            self.content = Renderer::Paragraph::with_spans(Text {
                content: &spans,
                bounds: Size::INFINITE,
                size: preedit
                    .text_size
                    .unwrap_or_else(|| renderer.default_size()),
                line_height: text::LineHeight::default(),
                font: renderer.default_font(),
                align_x: text::Alignment::Default,
                align_y: alignment::Vertical::Top,
                shaping: text::Shaping::Advanced,
                wrapping: text::Wrapping::None,
                ellipsize: text::Ellipsize::default(),
            });

            self.spans.clear();
            self.spans
                .extend(spans.into_iter().map(text::Span::to_static));
        }
    }

    fn draw(
        &self,
        renderer: &mut Renderer,
        color: Color,
        background: Color,
        viewport: &Rectangle,
    ) {
        use text::Paragraph as _;

        if self.content.min_width() < 1.0 {
            return;
        }

        let mut bounds = Rectangle::new(
            self.position - Vector::new(0.0, self.content.min_height()),
            self.content.min_bounds(),
        );

        bounds.x = bounds
            .x
            .max(viewport.x)
            .min(viewport.x + viewport.width - bounds.width);

        bounds.y = bounds
            .y
            .max(viewport.y)
            .min(viewport.y + viewport.height - bounds.height);

        renderer.with_layer(bounds, |renderer| {
            let background = Color {
                a: 1.0,
                ..background
            };

            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    ..Default::default()
                },
                background,
            );

            renderer.fill_paragraph(
                &self.content,
                bounds.position(),
                color,
                bounds,
            );

            const UNDERLINE: f32 = 2.0;

            renderer.fill_quad(
                renderer::Quad {
                    bounds: bounds.shrink(Padding {
                        top: bounds.height - UNDERLINE,
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                color,
            );

            for span_bounds in self.content.span_bounds(1) {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: span_bounds
                            + (bounds.position() - Point::ORIGIN),
                        ..Default::default()
                    },
                    color,
                );
            }
        });
    }
}

/// lume: `content` before, in and after the selection, which comes from the
/// input method: it may be back to front, and `None` is one that does not fit.
fn split<'a>(
    content: &'a str,
    selection: &std::ops::Range<usize>,
) -> Option<[&'a str; 3]> {
    let start = selection.start.min(selection.end);
    let end = selection.start.max(selection.end);

    Some([
        content.get(..start)?,
        content.get(start..end)?,
        content.get(end..)?,
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor(x: f32) -> Rectangle {
        Rectangle::new(Point::new(x, 20.0), Size::new(1.0, 16.0))
    }

    #[test]
    fn a_selection_that_does_not_fit_the_preedit_is_none() {
        let back_to_front = std::ops::Range { start: 3, end: 1 };
        assert_eq!(split("aéb", &(1..3)), Some(["a", "é", "b"]));
        assert_eq!(split("aéb", &back_to_front), Some(["a", "é", "b"]));
        assert_eq!(split("aéb", &(4..4)), Some(["aéb", "", ""]));
        // In the middle of a character, and past the end.
        assert_eq!(split("aéb", &(1..2)), None);
        assert_eq!(split("aéb", &(0..5)), None);
    }

    #[test]
    fn a_password_field_is_one_from_the_first_request() {
        let ime = Ime::new(cursor(10.0), input_method::Purpose::Secure);
        let Some(ImeRequest::Enable(enable)) = ime_request(None, Some(ime))
        else {
            panic!("not enabled");
        };

        let data = enable.request_data();
        assert_eq!(
            data.hint_and_purpose.map(|(_, purpose)| purpose),
            Some(winit::window::ImePurpose::Password)
        );
        assert_eq!(
            data.cursor_area,
            Some((
                LogicalPosition::new(10, 20).into(),
                LogicalSize::new(1, 16).into()
            ))
        );
    }

    #[test]
    fn a_text_field_is_told_of_again_only_when_it_changes() {
        let purpose = input_method::Purpose::Terminal;
        let ime = Some(Ime::new(cursor(10.0), purpose));

        assert_eq!(ime_request(None, None), None);
        assert_eq!(ime_request(ime, ime), None);
        assert_eq!(
            ime_request(ime, Some(Ime::new(cursor(10.4), purpose))),
            None
        );
        // Not a number is a place like any other, or it would be told of in
        // every frame.
        let nowhere = Some(Ime::new(cursor(f32::NAN), purpose));
        assert_eq!(
            ime_request(nowhere, Some(Ime::new(cursor(f32::NAN), purpose))),
            None
        );

        assert!(matches!(
            ime_request(ime, Some(Ime::new(cursor(11.0), purpose))),
            Some(ImeRequest::Update(_))
        ));
        assert_eq!(ime_request(ime, None), Some(ImeRequest::Disable));
    }

    #[test]
    fn contents_are_asked_for_their_size_once_each_time_they_are_laid_out() {
        let mut autosize = Autosize::default();
        assert!(!autosize.is_due() && !autosize.ask());

        // Nothing else has to happen for a window that grew to be asked.
        autosize.built(true);
        assert!(autosize.is_due() && autosize.ask());
        // And it rests after that, whatever happens in it.
        assert!(!autosize.is_due() && !autosize.ask());
        assert!(autosize.is_on());

        autosize.laid_out();
        assert!(autosize.is_due() && autosize.ask() && !autosize.is_due());

        autosize.built(false);
        autosize.laid_out();
        assert!(!autosize.is_due() && !autosize.ask());
    }

    #[test]
    fn a_size_that_was_refused_is_not_requested_again() {
        let mut autosize = Autosize::default();
        let mut requests = Vec::new();

        // The compositor gives at most 400 to contents that need 500, then 450,
        // then 300; an app builds them again after each resize.
        for height in [500.0, 450.0, 300.0] {
            let needed = LogicalSize::new(300.0, height);
            let mut size = LogicalSize::new(300.0, 400.0);

            for _ in 0..1000 {
                autosize.built(true);
                assert!(autosize.ask());

                if autosize.needs(needed) && needed != size {
                    requests.push(height);
                    size.height = height.min(400.0);
                }
            }
        }

        assert_eq!(requests, [500.0, 450.0, 300.0]);
    }

    /// Every time it is tried until `until`, with an error each time.
    fn tries(retry: &mut Retry, start: Instant, until: Duration) -> Vec<u128> {
        let mut tries = Vec::new();
        let mut now = start;

        while now - start <= until {
            tries.push((now - start).as_millis());
            let at = retry.failed(now, false);
            assert!(!retry.take_due(at - Duration::from_nanos(1)) || at == now);
            now = at;
            assert!(!retry.is_waiting(now));
        }

        tries
    }

    #[test]
    fn a_frame_that_failed_is_tried_again_and_less_and_less_often() {
        let start = Instant::now();
        let mut retry = Retry::default();

        assert_eq!(
            tries(&mut retry, start, Duration::from_secs(5)),
            [0, 0, 16, 48, 112, 240, 496, 1008, 2008, 3008, 4008]
        );

        // It starts over with the next frame that gets through.
        retry.presented();
        assert!(!retry.is_waiting(start) && retry.at.is_none());
        assert_eq!(retry.failed(start, false), start);

        // A minute of a buffer that does not come free is not spent waiting.
        assert_eq!(retry.failed(start, true), start + Retry::SLOWEST);
    }

    #[test]
    fn nothing_is_drawn_until_the_next_try() {
        let now = Instant::now();
        let mut retry = Retry::default();
        assert!(!retry.is_waiting(now) && !retry.take_due(now));

        _ = retry.failed(now, false);
        let at = retry.failed(now, false);
        assert!(retry.is_waiting(now) && !retry.take_due(now));
        assert!(!retry.is_waiting(at) && retry.take_due(at));
        assert!(!retry.take_due(at), "once");
    }

    #[test]
    fn only_who_was_never_seen_is_given_up() {
        let start = Instant::now();
        let end = start + Duration::from_secs(60);

        let mut unseen = Retry::default();
        _ = tries(&mut unseen, start, Duration::from_millis(1500));
        assert!(!unseen.is_hopeless(start + Duration::from_millis(1999)));
        assert!(unseen.is_hopeless(start + Duration::from_secs(2)));

        let mut seen = Retry::default();
        seen.presented();
        _ = tries(&mut seen, start, Duration::from_secs(60));
        assert!(!seen.is_hopeless(end));
    }
}
