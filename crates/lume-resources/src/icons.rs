//! Embedded symbolic SVGs (exported from Material Symbols Rounded and
//! Framework7 Icons) and per-instance desktop app icon resolution cache.

use std::collections::HashMap;
use std::rc::Rc;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::{Color, Length, Padding, Rectangle, Size, Vector, mouse};
use cosmic::widget::{container, image, svg};
use lume_shell_core::icons as core_icons;
use lume_shell_core::procmon::GroupKind;

fn bytes(name: &str) -> Option<&'static [u8]> {
    include!(concat!(env!("OUT_DIR"), "/symbols_table.rs"))
}

/// Returns an embedded symbolic SVG handle by name (file stem in `assets/icons/`).
pub fn handle(name: &str) -> svg::Handle {
    let b = bytes(name).unwrap_or_else(|| {
        log::warn!("lume-resources: missing embedded icon {name:?}");
        bytes("app").unwrap_or_default()
    });
    svg::Handle::from_memory(b)
}

/// The same for a shared control, which gives it its colour.
pub fn control(name: &str) -> cosmic::widget::icon::Handle {
    let b = bytes(name).or_else(|| bytes("app")).unwrap_or_default();
    cosmic::widget::icon::from_svg_bytes(b).symbolic(true)
}

/// The Framework7 glyphs among the assets (a 512 em; the Material ones have 960).
fn is_mac_glyph(name: &str) -> bool {
    bytes(name).is_some_and(|b| b.windows(11).take(96).any(|w| w == b"0 0 512 512"))
}

/// Renders an embedded symbolic icon in a `size × size` box tinted to `color`.
/// The Framework7 glyphs are drawn at 0.9 of it (`Theme.macIconScale`).
pub fn symbol<'a, M: 'a>(name: &str, size: f32, color: Color) -> Element<'a, M> {
    let drawn = if is_mac_glyph(name) { (size * 0.9).round().max(1.0) } else { size };
    let glyph = svg(handle(name))
        .width(drawn)
        .height(drawn)
        .class(cosmic::style::Svg::Custom(Rc::new(move |_| svg::Style { color: Some(color) })));
    let inset = ((size - drawn) / 2.0).floor();
    container(Element::new(WholePx(glyph.into())))
        .width(size)
        .height(size)
        .padding(Padding { top: inset, left: inset, ..Padding::ZERO })
        .into()
}

/// Draws its glyph on a whole pixel, as Qt's layouts place it: beside a text of
/// fractional width the bitmap would be resampled, and thin strokes drop out.
struct WholePx<'a, M>(Element<'a, M>);

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for WholePx<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.0)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.0));
    }

    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.0.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let at = layout.position();
        let off = Vector::new(at.x.round() - at.x, at.y.round() - at.y);
        renderer.with_translation(off, |renderer| {
            self.0.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        });
    }
}

/// Fallback Framework7 glyph name for each `GroupKind` (`AppRow.qml::fallbackGlyph`).
pub fn kind_fallback(kind: GroupKind) -> &'static str {
    match kind {
        GroupKind::Job | GroupKind::Terminal => "chevron_left_slash_chevron_right",
        GroupKind::Service => "gear_alt",
        GroupKind::Kernel => "cube",
        GroupKind::Session => "desktopcomputer",
        GroupKind::Shell => "square_stack_3d_up",
        GroupKind::App | GroupKind::Other => "app",
    }
}

/// Decoded/cached app icon handle for one `app_id`.
#[derive(Debug, Clone)]
pub enum AppIcon {
    Svg(svg::Handle),
    Raster(image::Handle),
}

/// Per-instance cache of desktop app icons (`app_id -> Option<AppIcon>`).
/// Owned by [`crate::Resources`] so the crate keeps zero global state.
#[derive(Debug, Default)]
pub struct AppIconCache {
    entries: HashMap<String, Option<AppIcon>>,
}

impl AppIconCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Populates the cache for any `app_id` not yet resolved.
    /// Misses are cached too so `view()` stays O(1) per row.
    pub fn warm(&mut self, app_id: &str) {
        if app_id.is_empty() || self.entries.contains_key(app_id) {
            return;
        }
        let found = resolve_app_icon(app_id);
        self.entries.insert(app_id.to_string(), found);
    }

    pub fn get(&self, app_id: &str) -> Option<&AppIcon> {
        if app_id.is_empty() {
            return None;
        }
        self.entries.get(app_id).and_then(|o| o.as_ref())
    }
}

fn resolve_app_icon(app_id: &str) -> Option<AppIcon> {
    let path = core_icons::for_class(app_id)?;
    // `core_icons::for_class` falls back to `application-x-executable`; treat that
    // generic executable icon as a miss so AppRow renders its crisp kind glyph instead.
    if path.file_stem().is_some_and(|s| s == "application-x-executable") {
        return None;
    }
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("svg")) {
        Some(AppIcon::Svg(svg::Handle::from_path(path)))
    } else {
        Some(AppIcon::Raster(image::Handle::from_path(path)))
    }
}
