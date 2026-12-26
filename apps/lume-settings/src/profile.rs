//! Frame timing, off unless LUME_SETTINGS_PROFILE names a file: marks
//! (view, layout, draw start and end) with their time, written there when
//! the window closes. With LUME_SETTINGS_DEMO set too, the app drives
//! itself (page changes, then a long scroll) so a headless run measures
//! the same thing every time.

use std::sync::{LazyLock, Mutex};
use std::time::Instant;

use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::advanced::renderer;
use cosmic::iced::{Length, Rectangle, Size, mouse};

static PATH: LazyLock<Option<String>> = LazyLock::new(|| std::env::var("LUME_SETTINGS_PROFILE").ok().filter(|p| !p.is_empty()));
/// The first mark's instant, and the wall clock then (Unix ms), so marks
/// can be set against a time taken outside (a command's start).
static ORIGIN: LazyLock<(Instant, f64)> = LazyLock::new(|| {
    let unix = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
    (Instant::now(), unix)
});
static LOG: Mutex<Vec<(f64, &'static str)>> = Mutex::new(Vec::new());

pub fn on() -> bool {
    PATH.is_some()
}

pub fn demo() -> bool {
    on() && std::env::var_os("LUME_SETTINGS_DEMO").is_some()
}

/// LUME_SETTINGS_DEMO_APP: the app id Applications starts on, so a run with
/// no pointer can show an app's own view.
pub fn demo_app() -> Option<String> {
    let id = std::env::var("LUME_SETTINGS_DEMO_APP").ok()?;
    let id = id.strip_suffix(".desktop").unwrap_or(&id);
    (!id.is_empty()).then(|| id.to_string())
}

/// Notes `tag` now (milliseconds since the first mark).
pub fn mark(tag: &'static str) {
    if on() {
        let t = ORIGIN.0.elapsed().as_secs_f64() * 1000.0;
        if let Ok(mut log) = LOG.lock() {
            log.push((t, tag));
        }
    }
}

/// Writes the marks out, one "ms tag" per line, after a first line with
/// the wall clock of 0 ("unix <ms>").
pub fn flush() {
    let Some(path) = PATH.as_ref() else { return };
    let Ok(log) = LOG.lock() else { return };
    let mut text = format!("unix {:.3}\n", ORIGIN.1);
    text.extend(log.iter().map(|(t, tag)| format!("{t:.3} {tag}\n")));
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

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, _: Layout<'_>, _: &Tree, _: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        // A drawing: what it shows is said by the words beside it.
        cosmic::iced_accessibility::A11yTree::default()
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

/// Bench only: `LUME_SETTINGS_DEMO_OPEN=1` opens the page's first dropdown
/// (`widgets::demo_open`) so a pointerless compositor can show it open;
/// `=hover` draws it with the pointer over it instead.
pub fn demo_open() -> bool {
    std::env::var("LUME_SETTINGS_DEMO_OPEN").is_ok_and(|v| v == "1" || v == "hover")
}

/// Bench only: `LUME_SETTINGS_DEMO_POINTER=x,y` (logical px) pretends the
/// pointer rests there (`widgets::demo_pointer`).
pub fn demo_pointer() -> Option<cosmic::iced::Point> {
    let v = std::env::var("LUME_SETTINGS_DEMO_POINTER").ok()?;
    let (x, y) = v.split_once(',')?;
    Some(cosmic::iced::Point::new(x.trim().parse().ok()?, y.trim().parse().ok()?))
}

/// `LUME_SETTINGS_DEMO_OPEN=hover`.
pub fn demo_hover() -> bool {
    std::env::var("LUME_SETTINGS_DEMO_OPEN").is_ok_and(|v| v == "hover")
}
