//! Frame timing, off unless LUME_BAR_PROFILE names a file: marks (view,
//! layout, draw start and end, a surface opening) with their time, written
//! there at the end. With LUME_BAR_DEMO set too, `lume-bar --preview <name>`
//! opens the card again and again with its real entrance, so a headless run
//! measures the same thing every time (scripts/profile-popups).

use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::advanced::renderer;
use cosmic::iced::{Length, Rectangle, Size, mouse};

static PATH: LazyLock<Option<String>> = LazyLock::new(|| std::env::var("LUME_BAR_PROFILE").ok().filter(|p| !p.is_empty()));
static ORIGIN: LazyLock<Instant> = LazyLock::new(Instant::now);
static LOG: Mutex<Vec<(f64, &'static str)>> = Mutex::new(Vec::new());

pub fn on() -> bool {
    PATH.is_some()
}

pub fn demo() -> bool {
    on() && std::env::var_os("LUME_BAR_DEMO").is_some()
}

/// Notes `tag` now (milliseconds since the first mark).
pub fn mark(tag: &'static str) {
    if on() {
        let t = ORIGIN.elapsed().as_secs_f64() * 1000.0;
        if let Ok(mut log) = LOG.lock() {
            log.push((t, tag));
        }
    }
}

/// Writes the marks out, one "ms tag" per line.
pub fn flush() {
    let Some(path) = PATH.as_ref() else { return };
    let Ok(log) = LOG.lock() else { return };
    let text: String = log.iter().map(|(t, tag)| format!("{t:.3} {tag}\n")).collect();
    if let Err(e) = std::fs::write(path, text) {
        log::warn!("profile: {e}");
    }
}

/// A widget of no size that marks when the tree is laid out and drawn:
/// one first in the window (layout, draw start), one last (draw end).
pub struct Probe {
    layout: &'static str,
    draw: &'static str,
}

pub fn probe(layout: &'static str, draw: &'static str) -> Probe {
    Probe { layout, draw }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Probe {
    // 1 x 1: a Stack drops a void (0 x 0) layer.
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(1.0), Length::Fixed(1.0))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, _limits: &layout::Limits) -> layout::Node {
        mark(self.layout);
        layout::Node::new(Size::new(1.0, 1.0))
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        mark(self.draw);
        // Nothing to draw; touching the renderer keeps the call honest.
        let _ = renderer;
    }
}

impl<'a, M: 'a> From<Probe> for cosmic::Element<'a, M> {
    fn from(p: Probe) -> Self {
        cosmic::Element::new(p)
    }
}
