//! The Window Switcher page's live preview: the real switcher card
//! (`apps/lume-bar/src/surfaces/switcher.rs`) built here from the same
//! widgets, sizes, colors and type, over a sample desktop, and shown as a
//! miniature of itself (`demo::miniature`). Its entrance and the ring's slide
//! play inside their widgets (`demo::moving`): the page view is not built
//! again per frame, and at rest nothing is drawn.
//!
//! Kept in step with the bar's by hand: the geometry structs, the header,
//! footer, thumbnail box, quick-action buttons, pills and the four style
//! views are the bar's, with what the preview has no use for left out (live
//! captures are sample window pictures, nothing is activated).

use std::sync::LazyLock;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::gradient::Linear;
use cosmic::iced::mouse::{self, Interaction};
use cosmic::iced::widget::{mouse_area, pin, stack};
use cosmic::iced::{
    Alignment, Background, Border, Color, Degrees, Event as UiEvent, Gradient, Length, Padding, Point, Rectangle, Shadow, Size,
    Vector,
};
use cosmic::widget::{self, container, image, svg, text};
use lume_shell_core::switcher::{SwitcherAnimCurve, SwitcherAnimStyle, SwitcherProfile, SwitcherScope, SwitcherSlot, SwitcherStyle};
use lume_ui::palette::{self, Palette};

use crate::demo::{self, Pose, Run};

// The bar's geometry (switcher.rs), unchanged.
const BAR_H: f32 = 38.0;
const HEADER_H: f32 = 44.0;
const HINT_H: f32 = 34.0;
const PAD: f32 = 16.0;
const CARD_RADIUS: f32 = 28.0;
const EMPTY_W: f32 = 400.0;
const EMPTY_H: f32 = 64.0;
const TAHOE_GAP: f32 = 14.0;
const TAHOE_CARD_PAD: f32 = 8.0;
const TAHOE_FOOTER_H: f32 = 42.0;
const TAHOE_CARD_RADIUS: f32 = 16.0;
const TAHOE_THUMB_RADIUS: f32 = 11.0;
const RING_W: f32 = 2.0;
const RING_OUT: f32 = 2.0;
const ICON_TILE: f32 = 88.0;
const ICON_SIZE: f32 = 58.0;
const ICON_GAP: f32 = 10.0;
const ICON_PAD_X: f32 = 22.0;
const ICON_PAD_TOP: f32 = 20.0;
const ICON_CAPTION_H: f32 = 58.0;
const SPOT_ROW_H: f32 = 52.0;
const SPOT_MAX_ROWS: usize = 8;

/// The screen the card is laid out for: a small one, so the card's real
/// sizes come out near their least and the miniature stays readable.
const SCREEN: (f32, f32) = (720.0, 480.0);
/// The sample desktop's top bar.
const DESK_BAR_H: f32 = 22.0;

/// A window shown in the preview.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Entry {
    pub app: &'static str,
    pub title: &'static str,
    pub class: &'static str,
    pub ws: u8,
    pub mon: &'static str,
    pub minimized: bool,
    pub group_count: usize,
    /// The sample picture's colors (a capture stands there in the bar).
    pub grad_a: [u8; 3],
    pub grad_b: [u8; 3],
    /// Which sample window, for its icon.
    pub sample: usize,
}

impl Entry {
    fn ws_label(&self) -> String {
        format!("WS {}", self.ws)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickAction {
    Close,
    Minimize,
}

/// An app's icon, as the bar loads it.
#[derive(Debug, Clone)]
pub enum AppIcon {
    Svg(svg::Handle),
    Raster(image::Handle),
}

pub fn load_icon(class: &str) -> Option<AppIcon> {
    let path = lume_shell_core::icons::for_class(class)?;
    Some(if path.extension().is_some_and(|e| e == "svg") {
        AppIcon::Svg(svg::Handle::from_path(path))
    } else {
        AppIcon::Raster(image::Handle::from_path(path))
    })
}

/// The bar's symbols (assets/icons), the few the switcher draws.
fn symbol(name: &str) -> svg::Handle {
    static SYMBOLS: LazyLock<[(&str, svg::Handle); 6]> = LazyLock::new(|| {
        [
            ("select_window", svg::Handle::from_memory(&include_bytes!("../../../lume-bar/assets/icons/select_window.svg")[..])),
            ("minimize", svg::Handle::from_memory(&include_bytes!("../../../lume-bar/assets/icons/minimize.svg")[..])),
            ("xmark", svg::Handle::from_memory(&include_bytes!("../../../lume-bar/assets/icons/xmark.svg")[..])),
            ("minus", svg::Handle::from_memory(&include_bytes!("../../../lume-bar/assets/icons/minus.svg")[..])),
            ("monitor", svg::Handle::from_memory(&include_bytes!("../../../lume-bar/assets/icons/monitor.svg")[..])),
            (
                "desktop_windows",
                svg::Handle::from_memory(&include_bytes!("../../../lume-bar/assets/icons/desktop_windows.svg")[..]),
            ),
        ]
    });
    SYMBOLS.iter().find(|(n, _)| *n == name).map_or_else(|| SYMBOLS[2].1.clone(), |(_, h)| h.clone())
}

fn icon<'a, M: 'a>(name: &str, size: f32, color: Color) -> Element<'a, M> {
    svg(symbol(name))
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

/// What the page tells the preview.
pub struct Preview<'a> {
    pub slot: SwitcherSlot,
    pub profile: &'a SwitcherProfile,
    pub entries: &'a [Entry],
    pub selected: usize,
    pub hovered: Option<usize>,
    pub hover_action: Option<(usize, QuickAction)>,
    pub icons: &'a [Option<AppIcon>],
    pub look: &'a Palette,
    /// The card coming in.
    pub entrance: Run,
    /// The ring sliding over, from the window it was on (TahoeCards).
    pub slide: Option<(usize, Run)>,
}

/// What the preview tells the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    Select(usize),
    HoverEntry(usize),
    HoverExit(usize),
    HoverAction(Option<(usize, QuickAction)>),
}

/// The entrance at `t` (0 to 1), the bar's `eval_entrance`.
pub fn entrance_pose(style: SwitcherAnimStyle, curve: SwitcherAnimCurve, t: f32) -> Pose {
    let p = curve.eval(t.clamp(0.0, 1.0));
    let opacity = (t * 1.4).clamp(0.0, 1.0);
    match style {
        SwitcherAnimStyle::PopIn => Pose { scale: 0.92 + 0.08 * p, opacity, ..Pose::REST },
        SwitcherAnimStyle::SlideUp => Pose { offset: Vector::new(0.0, 26.0 * (1.0 - p)), opacity, ..Pose::REST },
        SwitcherAnimStyle::SlideDown => Pose { offset: Vector::new(0.0, -26.0 * (1.0 - p)), opacity, ..Pose::REST },
        SwitcherAnimStyle::Fade => Pose { opacity: p.clamp(0.0, 1.0), ..Pose::REST },
        SwitcherAnimStyle::None => Pose::REST,
    }
}

// ── The bar's geometry ─────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy)]
struct TahoeGeo {
    columns: usize,
    cell_w: f32,
    thumb_w: f32,
    thumb_h: f32,
    cell_h: f32,
    grid_w: f32,
    card_w: f32,
    card_h: f32,
}

impl TahoeGeo {
    fn new(count: usize, screen_w: f32, screen_h: f32) -> Self {
        let columns = if count <= 1 {
            1
        } else if count <= 12 {
            count.min(4)
        } else {
            count.div_ceil(3).min(8)
        };
        let rows = count.max(1).div_ceil(columns).max(1);
        let max_card_w = (screen_w * 0.90).max(360.0);
        let max_grid_h = ((screen_h - BAR_H) * 0.84 - HEADER_H - HINT_H - PAD * 2.0 - 2.0).max(200.0);
        let avail_w = max_card_w - PAD * 2.0 - TAHOE_GAP * (columns as f32 - 1.0);
        let by_w = (avail_w / columns as f32).floor();
        let row_h = (max_grid_h - TAHOE_GAP * (rows as f32 - 1.0)) / rows as f32;
        let max_thumb_h = (row_h - TAHOE_FOOTER_H - TAHOE_CARD_PAD * 2.0 - 6.0).max(90.0);
        let by_h = (max_thumb_h * 16.0 / 9.0 + TAHOE_CARD_PAD * 2.0).floor();
        let cap_w = if columns <= 3 { 340.0 } else { 300.0 };
        let cell_w = by_w.min(by_h).min(cap_w).max(188.0);
        let thumb_w = (cell_w - TAHOE_CARD_PAD * 2.0).max(120.0);
        let thumb_h = (thumb_w * 9.0 / 16.0).round();
        let cell_h = thumb_h + TAHOE_FOOTER_H + TAHOE_CARD_PAD * 2.0 + 6.0;
        let grid_w = columns as f32 * cell_w + TAHOE_GAP * (columns as f32 - 1.0);
        let grid_h = rows as f32 * cell_h + TAHOE_GAP * (rows as f32 - 1.0);
        let card_w = if count == 0 { EMPTY_W } else { (grid_w + PAD * 2.0).max(400.0) };
        let card_h = HEADER_H + 1.0 + if count == 0 { EMPTY_H } else { grid_h + PAD * 2.0 } + 1.0 + HINT_H + 4.0;
        Self { columns, cell_w, thumb_w, thumb_h, cell_h, grid_w, card_w, card_h }
    }

    fn cell(&self, i: usize) -> Point {
        let x0 = (self.card_w - self.grid_w) / 2.0;
        let y0 = HEADER_H + 1.0 + PAD;
        Point::new(
            x0 + (i % self.columns) as f32 * (self.cell_w + TAHOE_GAP),
            y0 + (i / self.columns) as f32 * (self.cell_h + TAHOE_GAP),
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct IconsGeo {
    columns: usize,
    card_w: f32,
    card_h: f32,
}

impl IconsGeo {
    fn new(count: usize, screen_w: f32, _screen_h: f32) -> Self {
        if count == 0 {
            return Self { columns: 1, card_w: EMPTY_W, card_h: EMPTY_H + HINT_H + 24.0 };
        }
        let max_cols = (((screen_w * 0.86) - ICON_PAD_X * 2.0 + ICON_GAP) / (ICON_TILE + ICON_GAP))
            .floor()
            .clamp(1.0, 10.0) as usize;
        let columns = count.min(max_cols).max(1);
        let rows = count.div_ceil(columns).max(1);
        let grid_w = columns as f32 * ICON_TILE + (columns.saturating_sub(1) as f32) * ICON_GAP;
        let grid_h = rows as f32 * ICON_TILE + (rows.saturating_sub(1) as f32) * ICON_GAP;
        let card_w = (grid_w + ICON_PAD_X * 2.0).clamp(400.0, (screen_w * 0.88).max(400.0));
        let card_h = ICON_PAD_TOP + grid_h + 14.0 + ICON_CAPTION_H + 1.0 + HINT_H + 6.0;
        Self { columns, card_w, card_h }
    }
}

#[derive(Debug, Clone, Copy)]
struct SpotlightGeo {
    card_w: f32,
    card_h: f32,
    list_w: f32,
    preview_col_w: f32,
    body_h: f32,
    preview_w: f32,
    preview_h: f32,
}

impl SpotlightGeo {
    fn new(count: usize, screen_w: f32, screen_h: f32) -> Self {
        let card_w = (screen_w * 0.84).clamp(680.0, 860.0);
        let list_w = (card_w * 0.45).round().clamp(300.0, 380.0);
        let preview_col_w = card_w - list_w - 1.0;
        let visible_rows = count.clamp(1, SPOT_MAX_ROWS);
        let max_body = ((screen_h - BAR_H) * 0.74).max(348.0);
        let body_h = (visible_rows as f32 * SPOT_ROW_H + 24.0).clamp(348.0, max_body);
        let preview_w = (preview_col_w - 36.0).max(240.0);
        let preview_h = (preview_w * 9.0 / 16.0).round().min(body_h - 128.0).max(140.0);
        let card_h = HEADER_H + 1.0 + body_h + 1.0 + HINT_H + 4.0;
        Self { card_w, card_h, list_w, preview_col_w, body_h, preview_w, preview_h }
    }
}

#[derive(Debug, Clone, Copy)]
struct CoverGeo {
    hero_w: f32,
    hero_thumb_h: f32,
    hero_h: f32,
    side1_w: f32,
    side1_thumb_h: f32,
    side1_h: f32,
    side2_w: f32,
    side2_thumb_h: f32,
    side2_h: f32,
    show_outer: bool,
    card_w: f32,
    card_h: f32,
}

impl CoverGeo {
    fn new(count: usize, screen_w: f32, screen_h: f32) -> Self {
        let max_w = (screen_w * 0.90).max(460.0);
        let max_hero_h = ((screen_h - BAR_H) * 0.62).max(240.0);
        let hero_w = (screen_w * 0.25).clamp(320.0, 420.0).min(((max_hero_h - 64.0) * 16.0 / 9.0).floor().max(280.0));
        let hero_thumb_h = (hero_w * 9.0 / 16.0).round();
        let hero_h = hero_thumb_h + 62.0;
        let side1_w = (hero_w * 0.58).round();
        let side1_thumb_h = (side1_w * 9.0 / 16.0).round();
        let side1_h = side1_thumb_h + 44.0;
        let side2_w = (hero_w * 0.42).round();
        let side2_thumb_h = (side2_w * 9.0 / 16.0).round();
        let side2_h = side2_thumb_h + 38.0;
        let gap = 14.0;
        let pad_x = 24.0;
        let five_w = hero_w + 2.0 * side1_w + 2.0 * side2_w + 4.0 * gap + pad_x * 2.0;
        let three_w = hero_w + 2.0 * side1_w + 2.0 * gap + pad_x * 2.0;
        let show_outer = count >= 5 && five_w <= max_w;
        let card_w = if count == 0 {
            EMPTY_W
        } else if count == 1 {
            (hero_w + pad_x * 2.0).max(420.0)
        } else if show_outer {
            five_w.min(max_w)
        } else {
            three_w.min(max_w)
        };
        let body_h = if count == 0 { EMPTY_H } else { hero_h + 36.0 };
        let card_h = HEADER_H + 1.0 + body_h + 1.0 + HINT_H + 4.0;
        Self {
            hero_w,
            hero_thumb_h,
            hero_h,
            side1_w,
            side1_thumb_h,
            side1_h,
            side2_w,
            side2_thumb_h,
            side2_h,
            show_outer,
            card_w,
            card_h,
        }
    }
}

// ── The stage ──────────────────────────────────────────────────────────────

/// The whole preview stage: the sample desktop, the dim, and the card.
pub fn stage<'a>(p: Preview<'_>, height: f32) -> Element<'a, Event> {
    let look = p.look;
    let anim_style = p.profile.anim_style;
    let curve = p.profile.anim_curve;
    let entrance = p.entrance;

    // The bar's dim (its own surface there): black, from under the top bar
    // down, faded in with the card.
    let scrim_a = p.profile.scrim_alpha();
    let scrim: Element<'a, Event> = container(demo::moving(
        container(widget::Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: (scrim_a > 0.001).then(|| Background::Color(Color::from_rgba(0.0, 0.0, 0.0, scrim_a))),
                ..Default::default()
            }))),
        entrance,
        move |t| Pose { opacity: entrance_pose(anim_style, curve, t).opacity, ..Pose::REST },
    ))
    .width(Length::Fill)
    .height(Length::Fill)
    .padding(Padding { top: DESK_BAR_H, ..Padding::ZERO })
    .into();

    let (card_w, _) = card_size(&p);
    let inner = match p.profile.style {
        SwitcherStyle::TahoeCards => view_tahoe_cards(&p),
        SwitcherStyle::MacosIcons => view_macos_icons(&p),
        SwitcherStyle::SpotlightList => view_spotlight_list(&p),
        SwitcherStyle::CoverStrip => view_cover_strip(&p),
    };
    let card = card_frame(card_w, CARD_RADIUS, look, inner);
    let hud = container(demo::miniature(demo::moving(card, entrance, move |t| entrance_pose(anim_style, curve, t))))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding { top: DESK_BAR_H + 6.0, right: 8.0, bottom: 10.0, left: 8.0 });

    Element::new(Stage { parts: [desk_bar(), scrim, hud.into()], height })
}

fn card_size(p: &Preview<'_>) -> (f32, f32) {
    let n = p.entries.len();
    let (w, h) = SCREEN;
    match p.profile.style {
        SwitcherStyle::TahoeCards => {
            let g = TahoeGeo::new(n, w, h);
            (g.card_w, g.card_h)
        }
        SwitcherStyle::MacosIcons => {
            let g = IconsGeo::new(n, w, h);
            (g.card_w, g.card_h)
        }
        SwitcherStyle::SpotlightList => {
            let g = SpotlightGeo::new(n, w, h);
            (g.card_w, g.card_h)
        }
        SwitcherStyle::CoverStrip => {
            let g = CoverGeo::new(n, w, h);
            (g.card_w, g.card_h)
        }
    }
}

/// The bar's `kit::card_frame`.
fn card_frame<'a>(width: f32, radius: f32, look: &Palette, content: Element<'a, Event>) -> Element<'a, Event> {
    let card = look.card;
    container(content)
        .width(width)
        .clip(true)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(card.bg.into()),
            border: Border { radius: radius.into(), width: 1.0, color: card.edge },
            shadow: Shadow { color: card.shadow, offset: Vector::new(0.0, 10.0), blur_radius: 24.0 },
            ..Default::default()
        })))
        .into()
}

/// The sample desktop's wallpaper: the stage's gradient and its three soft
/// color blooms, as quads (no tessellation, smooth edges at any scale).
struct Wallpaper;

impl Wallpaper {
    fn paint(renderer: &mut cosmic::Renderer, b: Rectangle) {
        let wall = Linear::new(Degrees(90.0 + b.height.atan2(b.width).to_degrees()))
            .add_stop(0.0, Color::from_rgb8(0x0F, 0x29, 0x42))
            .add_stop(0.50, Color::from_rgb8(0x1D, 0x4E, 0x78))
            .add_stop(1.0, Color::from_rgb8(0x2F, 0x3B, 0x68));
        renderer.fill_quad(renderer::Quad { bounds: b, ..Default::default() }, Background::Gradient(Gradient::Linear(wall)));
        for (cx, cy, r, color) in [
            (0.20, 0.22, 0.28, Color::from_rgba(0.22, 0.74, 0.97, 0.24)),
            (0.82, 0.74, 0.30, Color::from_rgba(0.66, 0.33, 0.97, 0.20)),
            (0.52, 0.96, 0.24, Color::from_rgba(0.98, 0.57, 0.24, 0.18)),
        ] {
            let r = b.width * r;
            let bounds = Rectangle::new(Point::new(b.x + b.width * cx - r, b.y + b.height * cy - r), Size::new(r * 2.0, r * 2.0));
            renderer.fill_quad(
                renderer::Quad { bounds, border: Border { radius: r.into(), ..Default::default() }, ..Default::default() },
                color,
            );
        }
    }
}

/// The stage: the wallpaper, the desk bar, the dim under it and the card, in
/// one drawing layer kept to the stage (a `stack` would open a layer for each
/// of its pieces). Nothing in it puts a quad over text.
struct Stage<'a> {
    /// The desk bar, the dim, the card.
    parts: [Element<'a, Event>; 3],
    height: f32,
}

impl Widget<Event, cosmic::Theme, cosmic::Renderer> for Stage<'_> {
    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.parts);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(self.height))
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let size = limits.resolve(Length::Fill, Length::Fixed(self.height), Size::ZERO);
        let inner = layout::Limits::new(Size::ZERO, size);
        let nodes = self
            .parts
            .iter_mut()
            .zip(tree.children.iter_mut())
            .map(|(part, tree)| part.as_widget_mut().layout(tree, renderer, &inner))
            .collect();
        layout::Node::with_children(size, nodes)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        for ((part, tree), layout) in self.parts.iter_mut().zip(tree.children.iter_mut()).zip(layout.children()) {
            part.as_widget_mut().operate(tree, layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &UiEvent,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Event>,
        viewport: &Rectangle,
    ) {
        // The card first: it is on top.
        for ((part, tree), layout) in self.parts.iter_mut().zip(tree.children.iter_mut()).zip(layout.children()).rev() {
            part.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> Interaction {
        self.parts
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .rev()
            .map(|((part, tree), layout)| part.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer))
            .find(|i| *i != Interaction::default())
            .unwrap_or_default()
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
        let b = layout.bounds();
        let Some(clip) = b.intersection(viewport) else { return };
        renderer.with_layer(clip, |renderer| {
            // The blooms reach past the stage: the layer keeps them in.
            Wallpaper::paint(renderer, b);
            for ((part, tree), layout) in self.parts.iter().zip(&tree.children).zip(layout.children()) {
                part.as_widget().draw(tree, renderer, theme, style, layout, cursor, &clip);
            }
        });
    }
}

/// `top` drawn over `base`, in the same drawing layer: for pieces that only
/// put quads, pictures and text over quads (a `stack` gives each of its
/// pieces a layer of its own). `top` gives the size.
fn layered<'a>(base: impl Into<Element<'a, Event>>, top: impl Into<Element<'a, Event>>) -> Element<'a, Event> {
    Element::new(Layered { parts: [base.into(), top.into()] })
}

struct Layered<'a> {
    parts: [Element<'a, Event>; 2],
}

impl Widget<Event, cosmic::Theme, cosmic::Renderer> for Layered<'_> {
    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.parts);
    }

    fn size(&self) -> Size<Length> {
        self.parts[1].as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let [base, top] = &mut self.parts;
        let top = top.as_widget_mut().layout(&mut tree.children[1], renderer, limits);
        let size = top.size();
        let base = base.as_widget_mut().layout(&mut tree.children[0], renderer, &layout::Limits::new(size, size));
        layout::Node::with_children(size, vec![base, top])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        for ((part, tree), layout) in self.parts.iter_mut().zip(tree.children.iter_mut()).zip(layout.children()) {
            part.as_widget_mut().operate(tree, layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &UiEvent,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Event>,
        viewport: &Rectangle,
    ) {
        for ((part, tree), layout) in self.parts.iter_mut().zip(tree.children.iter_mut()).zip(layout.children()).rev() {
            part.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> Interaction {
        self.parts
            .iter()
            .zip(&tree.children)
            .zip(layout.children())
            .rev()
            .map(|((part, tree), layout)| part.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer))
            .find(|i| *i != Interaction::default())
            .unwrap_or_default()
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
        for ((part, tree), layout) in self.parts.iter().zip(&tree.children).zip(layout.children()) {
            part.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
        }
    }
}

/// The sample desktop's top bar, with its island.
fn desk_bar<'a>() -> Element<'a, Event> {
    let label = |s: &'static str, size: f32, font: cosmic::iced::Font, color: Color| -> Element<'a, Event> {
        text(s).size(size).font(font).class(cosmic::style::Text::Color(color)).into()
    };
    let dot = container(widget::Space::new().width(5).height(5)).class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
        background: Some(Color::from_rgb8(0x22, 0xC5, 0x5E).into()),
        border: Border { radius: 2.5.into(), ..Default::default() },
        ..Default::default()
    })));
    let island = container(
        widget::row::with_children(vec![dot.into(), label("LumeOS", 9.0, cosmic::font::semibold(), Color::from_rgb8(0xE2, 0xE8, 0xF0))])
            .spacing(5)
            .align_y(Alignment::Center),
    )
    .width(78)
    .height(15)
    .padding([0.0, 8.0])
    .align_y(Alignment::Center)
    .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
        background: Some(Color::from_rgb8(0x09, 0x0C, 0x12).into()),
        border: Border { radius: 7.5.into(), ..Default::default() },
        ..Default::default()
    })));
    // Two equal fills around the island keep it in the middle.
    let row = widget::row::with_children(vec![
        container(label("LumeOS · Workspace 1", 9.5, cosmic::font::semibold(), Color::from_rgba(1.0, 1.0, 1.0, 0.90)))
            .width(Length::Fill)
            .into(),
        island.into(),
        container(label("HDMI-A-1 · 13:11", 9.5, cosmic::font::default(), Color::from_rgba(1.0, 1.0, 1.0, 0.85)))
            .width(Length::Fill)
            .align_x(Alignment::End)
            .into(),
    ])
    .align_y(Alignment::Center)
    .padding([0.0, 10.0])
    .height(Length::Fill);
    container(row)
        .width(Length::Fill)
        .height(DESK_BAR_H)
        .class(cosmic::style::Container::Custom(Box::new(|_| container::Style {
            background: Some(Color::from_rgba(0.0, 0.0, 0.0, 0.20).into()),
            ..Default::default()
        })))
        .into()
}

/// A sample window's picture, where the bar shows its capture: the window's
/// colors, its title strip, and lines of content.
struct Shot {
    /// Under the picture (seen through a minimized window's).
    base: Color,
    a: [u8; 3],
    b: [u8; 3],
    alpha: f32,
    radius: f32,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Shot {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        let b = layout.bounds();
        let al = self.alpha;
        let rgb = |c: [u8; 3]| Color::from_rgba8(c[0], c[1], c[2], al);
        let fill = Linear::new(Degrees(90.0 + b.height.atan2(b.width).to_degrees())).add_stop(0.0, rgb(self.a)).add_stop(1.0, rgb(self.b));
        renderer.fill_quad(
            renderer::Quad { bounds: b, border: Border { radius: self.radius.into(), ..Default::default() }, ..Default::default() },
            self.base,
        );
        renderer.fill_quad(
            renderer::Quad { bounds: b, border: Border { radius: self.radius.into(), ..Default::default() }, ..Default::default() },
            Background::Gradient(Gradient::Linear(fill)),
        );
        let strip_h = (b.height * 0.13).clamp(9.0, 18.0).round();
        let top = cosmic::iced::border::Radius { top_left: self.radius, top_right: self.radius, bottom_right: 0.0, bottom_left: 0.0 };
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle::new(b.position(), Size::new(b.width, strip_h)),
                border: Border { radius: top, ..Default::default() },
                ..Default::default()
            },
            Color::from_rgba(0.0, 0.0, 0.0, 0.18 * al),
        );
        let line_h = (b.height * 0.045).clamp(3.0, 7.0).round();
        let step = (line_h * 2.1).round();
        let inset = (b.width * 0.06).round().max(6.0);
        for (i, frac) in [0.72_f32, 0.52, 0.82].into_iter().enumerate() {
            let y = b.y + strip_h + inset * 0.8 + i as f32 * step;
            if y + line_h > b.y + b.height - inset * 0.6 {
                break;
            }
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle::new(Point::new(b.x + inset, y.round()), Size::new(((b.width - inset * 2.0) * frac).round(), line_h)),
                    border: Border { radius: (line_h * 0.5).into(), ..Default::default() },
                    ..Default::default()
                },
                Color::from_rgba(1.0, 1.0, 1.0, 0.34 * al),
            );
        }
    }
}

// ── The bar's pieces ───────────────────────────────────────────────────────

fn app_icon_el<'a>(p: &Preview<'_>, e: &Entry, size: f32, opacity: f32) -> Element<'a, Event> {
    match p.icons.get(e.sample).cloned().flatten() {
        Some(AppIcon::Svg(h)) => svg(h).width(size).height(size).opacity(opacity).into(),
        Some(AppIcon::Raster(h)) => image(h).width(size).height(size).opacity(opacity).into(),
        None => icon("desktop_windows", (size * 0.72).max(14.0), Color::from_rgba(1.0, 1.0, 1.0, 0.45 * opacity)),
    }
}

fn header_el<'a>(p: &Preview<'_>, width: f32) -> Element<'a, Event> {
    let look = p.look;
    let count = p.entries.len();
    let scope_label = match p.profile.scope {
        SwitcherScope::CurrentWorkspace => "Workspace 1".to_string(),
        SwitcherScope::AllWorkspaces => "All Workspaces".into(),
        SwitcherScope::FocusedMonitor => "HDMI-A-1".into(),
    };
    let unit = if p.profile.group_by_app {
        if count == 1 { "app" } else { "apps" }
    } else if count == 1 {
        "window"
    } else {
        "windows"
    };
    let pill_bg = look.accent_soft;
    let pill_edge = look.accent_outline;
    let slot_pill = container(
        text(p.slot.label()).size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.accent)),
    )
    .padding([3.0, 8.0])
    .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(Background::Color(pill_bg)),
        border: Border { radius: 8.0.into(), width: 1.0, color: pill_edge },
        ..Default::default()
    })));

    let mut right_parts = Vec::new();
    if count > 0 {
        right_parts.push(format!("{count} {unit}"));
        if p.profile.style == SwitcherStyle::CoverStrip && count > 1 {
            right_parts.push(format!("{} / {count}", p.selected + 1));
        }
    }
    let header = widget::row::with_children(vec![
        icon("select_window", 16.0, look.fg_subtle),
        widget::Space::new().width(8).into(),
        slot_pill.into(),
        widget::Space::new().width(10).into(),
        text(scope_label).size(lume_ui::text::px(13.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)).into(),
        widget::Space::new().width(Length::Fill).into(),
        text(right_parts.join("  ·  ")).size(lume_ui::text::px(12.0)).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
    ])
    .align_y(Alignment::Center)
    .padding([0.0, PAD + 4.0]);

    container(header).width(width).height(HEADER_H).align_y(Alignment::Center).into()
}

fn divider_el<'a>(look: &Palette, width: f32) -> Element<'a, Event> {
    let rule = look.card.divider;
    container(widget::Space::new().width(width).height(1))
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(rule.into()),
            ..Default::default()
        })))
        .into()
}

fn footer_el<'a>(p: &Preview<'_>, width: f32) -> Element<'a, Event> {
    let look = p.look;
    let count = p.entries.len();
    let mod_name = match p.slot {
        SwitcherSlot::AltTab => "Alt",
        SwitcherSlot::SuperTab => "Super",
    };
    let content: Element<'a, Event> = if count == 0 {
        text("No windows available").size(lume_ui::text::px(11.5)).class(cosmic::style::Text::Color(look.fg_subtle)).into()
    } else if p.profile.quick_actions {
        widget::row::with_children(vec![
            keycap(look, "Tab"),
            hint_lbl(look, "Next"),
            hint_dot(look),
            keycap(look, "Shift+Tab"),
            hint_lbl(look, "Prev"),
            hint_dot(look),
            keycap(look, "Q"),
            hint_lbl(look, "Close"),
            hint_dot(look),
            keycap(look, "M"),
            hint_lbl(look, "Minimize"),
            widget::Space::new().width(Length::Fill).into(),
            text(format!("Release {mod_name} to switch"))
                .size(lume_ui::text::px(11.0))
                .font(cosmic::font::semibold())
                .class(cosmic::style::Text::Color(look.fg_subtle))
                .into(),
        ])
        .spacing(5)
        .align_y(Alignment::Center)
        .padding([0.0, PAD + 4.0])
        .into()
    } else {
        text(format!("Tab Next  ·  Shift+Tab Prev  ·  Release {mod_name} to switch  ·  Esc Cancel"))
            .size(lume_ui::text::px(11.0))
            .class(cosmic::style::Text::Color(look.fg_subtle))
            .into()
    };

    container(content)
        .width(width)
        .height(HINT_H)
        .align_x(if count > 0 && p.profile.quick_actions { Alignment::Start } else { Alignment::Center })
        .align_y(Alignment::Center)
        .into()
}

/// The bar's `thumb_box`, with the sample picture where the capture lands.
#[allow(clippy::too_many_arguments)]
fn thumb_box<'a>(
    p: &Preview<'_>,
    i: usize,
    e: &Entry,
    w: f32,
    h: f32,
    radius: f32,
    show_badges: bool,
    show_actions: bool,
    dim_factor: f32,
) -> Element<'a, Event> {
    let look = p.look;
    let thumb_bg = palette::over(look.card.bg, look.button, 0.85);
    let alpha = if e.minimized { 0.52 * dim_factor } else { dim_factor };
    let shot = container(Element::new(Shot { base: thumb_bg, a: e.grad_a, b: e.grad_b, alpha, radius })).width(w).height(h);
    // The pills and the buttons over the picture, in one overlay.
    let mut over: Vec<Element<'a, Event>> = Vec::new();

    if show_badges {
        let mut pills: Vec<Element<'a, Event>> =
            vec![overlay_pill(e.ws_label(), Color::from_rgba(0.07, 0.08, 0.11, 0.72), Color::from_rgba(1.0, 1.0, 1.0, 0.94))];
        if e.minimized {
            pills.push(overlay_pill("min".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.82), Color::WHITE));
        }
        if e.group_count > 1 {
            pills.push(overlay_pill(format!("×{}", e.group_count), look.accent, look.fg_on_accent));
        }
        over.push(widget::row::with_children(pills).spacing(4).align_y(Alignment::Center).into());
    }
    over.push(widget::Space::new().width(Length::Fill).into());

    if show_actions && p.profile.quick_actions {
        let mut btns: Vec<Element<'a, Event>> = Vec::new();
        if !e.minimized {
            btns.push(action_btn(p, i, QuickAction::Minimize, 24.0));
        }
        btns.push(action_btn(p, i, QuickAction::Close, 24.0));
        over.push(widget::row::with_children(btns).spacing(5).align_y(Alignment::Center).into());
    }

    let overlay = container(widget::row::with_children(over).align_y(Alignment::Start)).width(w).height(h).padding(7.0);
    layered(shot, overlay)
}

/// The bar's quick-action button. Here it lights up and does nothing else: a
/// press falls through to the window under it, which takes the selection.
fn action_btn<'a>(p: &Preview<'_>, i: usize, kind: QuickAction, size: f32) -> Element<'a, Event> {
    let look = p.look;
    let hot = p.hover_action == Some((i, kind));
    let rest = if look.dark { Color::from_rgba(0.11, 0.12, 0.16, 0.82) } else { Color::from_rgba(0.98, 0.98, 1.0, 0.88) };
    let rest_edge = Color::from_rgba(1.0, 1.0, 1.0, if look.dark { 0.14 } else { 0.35 });
    let (icon_name, lit) = match kind {
        QuickAction::Close => ("xmark", look.danger),
        QuickAction::Minimize => ("minus", look.accent),
    };
    let (bg, fg, edge) = if hot { (lit, look.fg_on_accent, lit) } else { (rest, look.fg, rest_edge) };
    let r = size / 2.0;
    let pill = container(icon(icon_name, (size * 0.44).max(10.0), fg))
        .width(size)
        .height(size)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: r.into(), width: 1.0, color: edge },
            ..Default::default()
        })));
    mouse_area(pill)
        .interaction(Interaction::Pointer)
        .on_enter(Event::HoverAction(Some((i, kind))))
        .on_exit(Event::HoverAction(None))
        .into()
}

fn hover_target<'a>(content: impl Into<Element<'a, Event>>, i: usize) -> Element<'a, Event> {
    mouse_area(content)
        .interaction(Interaction::Pointer)
        .on_press(Event::Select(i))
        .on_enter(Event::HoverEntry(i))
        .on_exit(Event::HoverExit(i))
        .into()
}

fn edge_soft(look: &Palette, a: f32) -> Color {
    if look.dark { Color::from_rgba(1.0, 1.0, 1.0, a) } else { Color::from_rgba(0.0, 0.0, 0.0, a) }
}

fn overlay_pill<'a>(label: String, bg: Color, fg: Color) -> Element<'a, Event> {
    container(text(label).size(lume_ui::text::px(10.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(fg)))
        .padding([2.0, 6.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 6.0.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

fn subtle_chip<'a>(look: &Palette, label: String) -> Element<'a, Event> {
    let bg = look.plate;
    let edge = edge_soft(look, 0.10);
    container(text(label).size(lume_ui::text::px(10.5)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg_subtle)))
        .padding([2.5, 7.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 7.0.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

fn icon_chip<'a>(look: &Palette, icon_name: &'static str, label: String) -> Element<'a, Event> {
    let bg = look.plate;
    let edge = edge_soft(look, 0.10);
    let row = widget::row::with_children(vec![
        icon(icon_name, 11.0, look.fg_subtle),
        text(label).size(lume_ui::text::px(10.5)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg_subtle)).into(),
    ])
    .spacing(5)
    .align_y(Alignment::Center);
    container(row)
        .padding([2.5, 7.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 7.0.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

fn keycap<'a>(look: &Palette, label: &'static str) -> Element<'a, Event> {
    let bg = look.plate;
    let edge = edge_soft(look, 0.14);
    container(text(label).size(lume_ui::text::px(10.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)))
        .padding([2.0, 6.0])
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: 5.0.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

fn hint_lbl<'a>(look: &Palette, label: &'static str) -> Element<'a, Event> {
    text(label).size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(look.fg_subtle)).into()
}

fn hint_dot<'a>(look: &Palette) -> Element<'a, Event> {
    text("·").size(lume_ui::text::px(11.0)).class(cosmic::style::Text::Color(look.fg_subtle)).into()
}

fn one_line<'a>(s: &'static str, size: f32, color: Color) -> widget::Text<'a, cosmic::Theme, cosmic::Renderer> {
    text(s)
        .size(lume_ui::text::px(size))
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .width(Length::Fill)
        .class(cosmic::style::Text::Color(color))
}

fn empty_el<'a>(look: &Palette, w: f32, h: f32) -> Element<'a, Event> {
    container(text("No windows here").size(lume_ui::text::px(13.0)).class(cosmic::style::Text::Color(look.fg_subtle)))
        .width(w)
        .height(h)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
}

// ── The four styles, the bar's views ───────────────────────────────────────

/// Style 1: `TahoeCards`.
fn view_tahoe_cards<'a>(p: &Preview<'_>) -> Element<'a, Event> {
    let look = p.look;
    let geo = TahoeGeo::new(p.entries.len(), SCREEN.0, SCREEN.1);
    let count = p.entries.len();

    // The bar pins every piece at its place on a stack; here the same places
    // come from a column and the grid's rows (one drawing layer, not one per
    // piece), with the ring under them as the stack's base.
    let body: Element<'a, Event> = if count == 0 {
        empty_el(look, geo.card_w, EMPTY_H)
    } else {
        let mut rows: Vec<Element<'a, Event>> = Vec::new();
        let mut row: Vec<Element<'a, Event>> = Vec::new();
        for (i, e) in p.entries.iter().enumerate() {
            let selected = i == p.selected;
            let hovered = p.hovered == Some(i);
            let card_bg = if selected {
                palette::over(look.plate, look.accent_soft, 0.72)
            } else if hovered {
                look.plate_hover
            } else {
                look.plate
            };
            let card_edge = if selected { look.accent_outline } else { edge_soft(look, 0.08) };

            let thumb = thumb_box(p, i, e, geo.thumb_w, geo.thumb_h, TAHOE_THUMB_RADIUS, true, selected || hovered, 1.0);

            let app_color = if e.minimized { look.fg_subtle } else { look.fg };
            let meta = widget::row::with_children(vec![
                app_icon_el(p, e, 24.0, if e.minimized { 0.55 } else { 1.0 }),
                widget::column::with_children(vec![
                    one_line(e.app, 12.5, app_color).font(cosmic::font::semibold()).into(),
                    one_line(e.title, 11.0, look.fg_subtle).into(),
                ])
                .spacing(1)
                .width(Length::Fill)
                .into(),
            ])
            .spacing(9)
            .align_y(Alignment::Center)
            .width(geo.thumb_w)
            .height(TAHOE_FOOTER_H);

            let inner = widget::column::with_children(vec![thumb, meta.into()]).spacing(6).padding(TAHOE_CARD_PAD);
            let card = container(inner).width(geo.cell_w).height(geo.cell_h).class(cosmic::style::Container::Custom(Box::new(
                move |_| container::Style {
                    background: Some(Background::Color(card_bg)),
                    border: Border { radius: TAHOE_CARD_RADIUS.into(), width: 1.0, color: card_edge },
                    ..Default::default()
                },
            )));
            row.push(hover_target(card, i));
            if row.len() == geo.columns {
                rows.push(widget::row::with_children(std::mem::take(&mut row)).spacing(TAHOE_GAP).into());
            }
        }
        if !row.is_empty() {
            rows.push(widget::row::with_children(row).spacing(TAHOE_GAP).into());
        }
        container(widget::column::with_children(rows).spacing(TAHOE_GAP).width(geo.grid_w))
            .width(geo.card_w)
            .padding([PAD, 0.0])
            .align_x(Alignment::Center)
            .into()
    };

    let column = widget::column::with_children(vec![
        header_el(p, geo.card_w),
        divider_el(look, geo.card_w),
        body,
        divider_el(look, geo.card_w),
        footer_el(p, geo.card_w),
    ])
    .width(geo.card_w)
    .height(geo.card_h);

    // The ring, at the selected window; while it slides it is drawn where
    // the slide has got to, by its own widget.
    let ring: Element<'a, Event> = if count > 0 && p.selected < count {
        let to = geo.cell(p.selected);
        let accent = look.accent;
        let glow = Color { a: 0.24, ..accent };
        let ring = container(widget::Space::new())
            .width(geo.cell_w + RING_OUT * 2.0)
            .height(geo.cell_h + RING_OUT * 2.0)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                border: Border { radius: (TAHOE_CARD_RADIUS + RING_OUT).into(), width: RING_W, color: accent },
                shadow: Shadow { color: glow, offset: Vector::new(0.0, 4.0), blur_radius: 14.0 },
                ..Default::default()
            })));
        let (run, from) = match p.slide {
            Some((from, run)) if from < count && from != p.selected => (run, geo.cell(from)),
            _ => (Run::REST, to),
        };
        let curve = p.profile.anim_curve;
        let gap = Vector::new(from.x - to.x, from.y - to.y);
        let sliding = demo::moving(ring, run, move |t| {
            let left = 1.0 - curve.eval(t);
            Pose { offset: Vector::new(gap.x * left, gap.y * left), ..Pose::REST }
        });
        pin(sliding).x(to.x - RING_OUT).y(to.y - RING_OUT).width(geo.card_w).height(geo.card_h).into()
    } else {
        widget::Space::new().width(geo.card_w).height(geo.card_h).into()
    };

    layered(ring, column)
}

/// Style 2: `MacosIcons`.
fn view_macos_icons<'a>(p: &Preview<'_>) -> Element<'a, Event> {
    let look = p.look;
    let geo = IconsGeo::new(p.entries.len(), SCREEN.0, SCREEN.1);
    let count = p.entries.len();

    if count == 0 {
        let col = widget::column::with_children(vec![
            empty_el(look, geo.card_w, EMPTY_H),
            divider_el(look, geo.card_w),
            footer_el(p, geo.card_w),
        ]);
        return container(col).width(geo.card_w).height(geo.card_h).into();
    }

    let mut grid_rows: Vec<Element<'a, Event>> = Vec::new();
    for chunk_start in (0..count).step_by(geo.columns) {
        let chunk_end = (chunk_start + geo.columns).min(count);
        let mut row_items: Vec<Element<'a, Event>> = Vec::new();
        for i in chunk_start..chunk_end {
            let e = &p.entries[i];
            let selected = i == p.selected;
            let hovered = p.hovered == Some(i);
            let tile_bg = if selected {
                look.accent_soft
            } else if hovered {
                look.plate_hover
            } else {
                Color::TRANSPARENT
            };
            let tile_border_color = if selected {
                look.accent
            } else if hovered {
                look.accent_outline
            } else {
                Color::TRANSPARENT
            };
            let tile_border_w = if selected {
                2.0
            } else if hovered {
                1.0
            } else {
                0.0
            };

            let icon_box = container(app_icon_el(p, e, ICON_SIZE, if e.minimized { 0.48 } else { 1.0 }))
                .width(ICON_TILE)
                .height(ICON_TILE)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: (tile_bg.a > 0.0).then_some(Background::Color(tile_bg)),
                    border: Border { radius: 20.0.into(), width: tile_border_w, color: tile_border_color },
                    ..Default::default()
                })));

            let mut tile_layers: Vec<Element<'a, Event>> = vec![icon_box.into()];
            if e.group_count > 1 {
                let badge_bg = look.accent;
                let badge_fg = look.fg_on_accent;
                let badge_ring = look.card.bg;
                let badge_w = if e.group_count >= 10 { 26.0 } else { 20.0 };
                let count_badge = container(
                    text(e.group_count.to_string())
                        .size(lume_ui::text::px(10.5))
                        .font(cosmic::font::bold())
                        .class(cosmic::style::Text::Color(badge_fg)),
                )
                .width(badge_w)
                .height(20.0)
                .align_x(Alignment::Center)
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(badge_bg)),
                    border: Border { radius: 10.0.into(), width: 1.5, color: badge_ring },
                    ..Default::default()
                })));
                tile_layers.push(pin(count_badge).x(ICON_TILE - badge_w - 5.0).y(ICON_TILE - 25.0).into());
            } else if e.minimized {
                let min_pill = overlay_pill("min".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.85), Color::WHITE);
                tile_layers.push(pin(min_pill).x(ICON_TILE - 34.0).y(ICON_TILE - 23.0).into());
            }
            if p.profile.quick_actions && (selected || hovered) {
                if !e.minimized {
                    tile_layers.push(pin(action_btn(p, i, QuickAction::Minimize, 20.0)).x(4.0).y(4.0).into());
                }
                tile_layers.push(pin(action_btn(p, i, QuickAction::Close, 20.0)).x(ICON_TILE - 24.0).y(4.0).into());
            }

            row_items.push(hover_target(container(stack(tile_layers)).width(ICON_TILE).height(ICON_TILE), i));
        }
        grid_rows.push(widget::row::with_children(row_items).spacing(ICON_GAP).align_y(Alignment::Center).into());
    }

    let tiles = container(widget::column::with_children(grid_rows).spacing(ICON_GAP).align_x(Alignment::Center))
        .width(geo.card_w)
        .padding(Padding { top: ICON_PAD_TOP, right: ICON_PAD_X, bottom: 14.0, left: ICON_PAD_X })
        .align_x(Alignment::Center);

    let caption: Element<'a, Event> = if let Some(sel) = p.entries.get(p.selected) {
        let mut title_row: Vec<Element<'a, Event>> = vec![
            text(sel.app).size(lume_ui::text::px(14.5)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(look.fg)).into(),
            subtle_chip(look, sel.ws_label()),
        ];
        if sel.minimized {
            title_row.push(overlay_pill("Minimized".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.80), Color::WHITE));
        }
        if sel.group_count > 1 {
            title_row.push(subtle_chip(look, format!("{} windows", sel.group_count)));
        }
        let sub = one_line(sel.title, 12.0, look.fg_subtle).width(Length::Fixed((geo.card_w - 64.0).max(200.0))).align_x(Alignment::Center);
        container(
            widget::column::with_children(vec![
                widget::row::with_children(title_row).spacing(7).align_y(Alignment::Center).into(),
                sub.into(),
            ])
            .spacing(4)
            .align_x(Alignment::Center),
        )
        .width(geo.card_w)
        .height(ICON_CAPTION_H)
        .align_x(Alignment::Center)
        .align_y(Alignment::Center)
        .into()
    } else {
        widget::Space::new().width(geo.card_w).height(ICON_CAPTION_H).into()
    };

    let col = widget::column::with_children(vec![tiles.into(), caption, divider_el(look, geo.card_w), footer_el(p, geo.card_w)]);
    container(col).width(geo.card_w).height(geo.card_h).into()
}

/// Style 3: `SpotlightList`.
fn view_spotlight_list<'a>(p: &Preview<'_>) -> Element<'a, Event> {
    let look = p.look;
    let geo = SpotlightGeo::new(p.entries.len(), SCREEN.0, SCREEN.1);
    let count = p.entries.len();

    let body: Element<'a, Event> = if count == 0 {
        empty_el(look, geo.card_w, geo.body_h)
    } else {
        let win_start = if count <= SPOT_MAX_ROWS { 0 } else { p.selected.saturating_sub(SPOT_MAX_ROWS / 2).min(count - SPOT_MAX_ROWS) };
        let win_end = (win_start + SPOT_MAX_ROWS).min(count);

        let mut rows: Vec<Element<'a, Event>> = Vec::with_capacity(win_end - win_start);
        for i in win_start..win_end {
            let e = &p.entries[i];
            let selected = i == p.selected;
            let hovered = p.hovered == Some(i);
            let row_bg = if selected {
                look.accent_soft
            } else if hovered {
                look.plate_hover
            } else {
                Color::TRANSPARENT
            };
            let row_edge = if selected { look.accent } else { Color::TRANSPARENT };
            let row_border_w = if selected { 1.5 } else { 0.0 };

            let mut trailing: Vec<Element<'a, Event>> = Vec::new();
            if e.minimized {
                trailing.push(overlay_pill("min".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.78), Color::WHITE));
            }
            if e.group_count > 1 {
                trailing.push(overlay_pill(format!("×{}", e.group_count), look.accent, look.fg_on_accent));
            }
            trailing.push(subtle_chip(look, e.ws_label()));
            if p.profile.quick_actions && (selected || hovered) {
                if !e.minimized {
                    trailing.push(action_btn(p, i, QuickAction::Minimize, 22.0));
                }
                trailing.push(action_btn(p, i, QuickAction::Close, 22.0));
            }

            let app_lbl = one_line(e.app, 12.5, if e.minimized { look.fg_subtle } else { look.fg })
                .font(if selected { cosmic::font::semibold() } else { cosmic::font::default() });
            let line_items: Vec<Element<'a, Event>> = vec![
                app_icon_el(p, e, 26.0, if e.minimized { 0.52 } else { 1.0 }),
                widget::column::with_children(vec![app_lbl.into(), one_line(e.title, 11.0, look.fg_subtle).into()])
                    .spacing(1)
                    .width(Length::Fill)
                    .into(),
                widget::row::with_children(trailing).spacing(5).align_y(Alignment::Center).into(),
            ];

            let row_box = container(widget::row::with_children(line_items).spacing(10).align_y(Alignment::Center))
                .width(Length::Fill)
                .height(SPOT_ROW_H - 4.0)
                .padding([0.0, 10.0])
                .align_y(Alignment::Center)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: (row_bg.a > 0.0).then_some(Background::Color(row_bg)),
                    border: Border { radius: 11.0.into(), width: row_border_w, color: row_edge },
                    ..Default::default()
                })));
            rows.push(hover_target(row_box, i));
        }

        let left_col = container(widget::column::with_children(rows).spacing(4)).width(geo.list_w).height(geo.body_h).padding([10.0, 10.0]);

        let v_rule = look.card.divider;
        let v_div = container(widget::Space::new().width(1).height(geo.body_h)).class(cosmic::style::Container::Custom(Box::new(
            move |_| container::Style { background: Some(v_rule.into()), ..Default::default() },
        )));

        let right_col: Element<'a, Event> = if let Some(sel) = p.entries.get(p.selected) {
            let preview = thumb_box(p, p.selected, sel, geo.preview_w, geo.preview_h, 14.0, false, false, 1.0);
            let frame_edge = edge_soft(look, 0.11);
            let preview_frame = container(preview).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                border: Border { radius: 14.0.into(), width: 1.0, color: frame_edge },
                ..Default::default()
            })));

            let head = widget::row::with_children(vec![
                app_icon_el(p, sel, 28.0, if sel.minimized { 0.55 } else { 1.0 }),
                widget::column::with_children(vec![
                    text(sel.app)
                        .size(lume_ui::text::px(14.0))
                        .font(cosmic::font::semibold())
                        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
                        .class(cosmic::style::Text::Color(look.fg))
                        .into(),
                    text(sel.title)
                        .size(lume_ui::text::px(11.5))
                        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(2)))
                        .class(cosmic::style::Text::Color(look.fg_subtle))
                        .into(),
                ])
                .spacing(2)
                .width(Length::Fill)
                .into(),
            ])
            .spacing(10)
            .align_y(Alignment::Center);

            let mut chips: Vec<Element<'a, Event>> = vec![subtle_chip(look, sel.ws_label())];
            if !sel.mon.is_empty() {
                chips.push(icon_chip(look, "monitor", sel.mon.to_string()));
            }
            if sel.minimized {
                chips.push(overlay_pill("Minimized".into(), Color::from_rgba(0.75, 0.52, 0.12, 0.80), Color::WHITE));
            }
            if sel.group_count > 1 {
                chips.push(subtle_chip(look, format!("{} windows", sel.group_count)));
            }
            if p.profile.quick_actions {
                chips.push(widget::Space::new().width(Length::Fill).into());
                if !sel.minimized {
                    chips.push(action_btn(p, p.selected, QuickAction::Minimize, 24.0));
                }
                chips.push(action_btn(p, p.selected, QuickAction::Close, 24.0));
            }
            let meta_row = widget::row::with_children(chips).spacing(6).align_y(Alignment::Center);

            container(widget::column::with_children(vec![preview_frame.into(), head.into(), meta_row.into()]).spacing(12).width(geo.preview_w))
                .width(geo.preview_col_w)
                .height(geo.body_h)
                .padding([16.0, 18.0])
                .align_x(Alignment::Center)
                .into()
        } else {
            widget::Space::new().width(geo.preview_col_w).height(geo.body_h).into()
        };

        widget::row::with_children(vec![left_col.into(), v_div.into(), right_col]).width(geo.card_w).height(geo.body_h).into()
    };

    let col = widget::column::with_children(vec![
        header_el(p, geo.card_w),
        divider_el(look, geo.card_w),
        body,
        divider_el(look, geo.card_w),
        footer_el(p, geo.card_w),
    ]);
    container(col).width(geo.card_w).height(geo.card_h).into()
}

/// Style 4: `CoverStrip`.
fn view_cover_strip<'a>(p: &Preview<'_>) -> Element<'a, Event> {
    let look = p.look;
    let geo = CoverGeo::new(p.entries.len(), SCREEN.0, SCREEN.1);
    let count = p.entries.len();

    let body: Element<'a, Event> = if count == 0 {
        empty_el(look, geo.card_w, EMPTY_H)
    } else {
        let wrap_idx = |offset: isize| -> usize { (p.selected as isize + offset).rem_euclid(count as isize) as usize };
        let slots: Vec<(Option<usize>, i8)> = if count == 1 {
            vec![(Some(0), 0)]
        } else if count == 2 {
            if p.selected == 0 { vec![(None, -1), (Some(0), 0), (Some(1), 1)] } else { vec![(Some(0), -1), (Some(1), 0), (None, 1)] }
        } else if geo.show_outer {
            vec![
                (Some(wrap_idx(-2)), -2),
                (Some(wrap_idx(-1)), -1),
                (Some(p.selected), 0),
                (Some(wrap_idx(1)), 1),
                (Some(wrap_idx(2)), 2),
            ]
        } else {
            vec![(Some(wrap_idx(-1)), -1), (Some(p.selected), 0), (Some(wrap_idx(1)), 1)]
        };

        let mut cards: Vec<Element<'a, Event>> = Vec::with_capacity(slots.len());
        for (maybe_idx, rel) in slots {
            let abs_rel = rel.abs();
            let (w, thumb_h, h, opacity, radius) = match abs_rel {
                0 => (geo.hero_w, geo.hero_thumb_h, geo.hero_h, 1.0_f32, 18.0_f32),
                1 => (geo.side1_w, geo.side1_thumb_h, geo.side1_h, 0.78_f32, 14.0_f32),
                _ => (geo.side2_w, geo.side2_thumb_h, geo.side2_h, 0.50_f32, 12.0_f32),
            };
            let Some(idx) = maybe_idx else {
                cards.push(widget::Space::new().width(w).height(h).into());
                continue;
            };
            let e = &p.entries[idx];
            let is_hero = abs_rel == 0;
            let hovered = p.hovered == Some(idx);
            let pad = if is_hero { 10.0 } else { 7.0 };

            let thumb = thumb_box(p, idx, e, w - pad * 2.0, thumb_h - pad, (radius - 5.0).max(8.0), is_hero || abs_rel == 1, is_hero, opacity);

            let label_block: Element<'a, Event> = if is_hero {
                widget::row::with_children(vec![
                    app_icon_el(p, e, 26.0, if e.minimized { 0.55 } else { 1.0 }),
                    widget::column::with_children(vec![
                        one_line(e.app, 13.5, look.fg).font(cosmic::font::semibold()).into(),
                        one_line(e.title, 11.5, look.fg_subtle).into(),
                    ])
                    .spacing(1)
                    .width(Length::Fill)
                    .into(),
                ])
                .spacing(9)
                .align_y(Alignment::Center)
                .into()
            } else {
                let fg = Color { a: look.fg.a * opacity, ..look.fg };
                widget::row::with_children(vec![
                    app_icon_el(p, e, 18.0, opacity * if e.minimized { 0.6 } else { 1.0 }),
                    one_line(e.app, if abs_rel == 1 { 11.5 } else { 10.5 }, fg).font(cosmic::font::semibold()).into(),
                ])
                .spacing(6)
                .align_y(Alignment::Center)
                .into()
            };

            let card_bg = if is_hero {
                palette::over(look.plate, look.accent_soft, 0.55)
            } else if hovered {
                look.plate_hover
            } else {
                Color { a: look.plate.a * opacity, ..look.plate }
            };
            let card_edge = if is_hero {
                look.accent
            } else if hovered {
                look.accent_outline
            } else {
                edge_soft(look, 0.08 * opacity)
            };
            let border_w = if is_hero { 2.0 } else { 1.0 };
            let shadow = if is_hero {
                Shadow { color: Color { a: 0.30, ..look.accent }, offset: Vector::new(0.0, 8.0), blur_radius: 22.0 }
            } else {
                Shadow::default()
            };

            let card = container(widget::column::with_children(vec![thumb, label_block]).spacing(if is_hero { 8 } else { 6 }).padding(pad))
                .width(w)
                .height(h)
                .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                    background: Some(Background::Color(card_bg)),
                    border: Border { radius: radius.into(), width: border_w, color: card_edge },
                    shadow,
                    ..Default::default()
                })));
            cards.push(hover_target(card, idx));
        }

        container(widget::row::with_children(cards).spacing(14).align_y(Alignment::Center))
            .width(geo.card_w)
            .height(geo.hero_h + 36.0)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .into()
    };

    let col = widget::column::with_children(vec![
        header_el(p, geo.card_w),
        divider_el(look, geo.card_w),
        body,
        divider_el(look, geo.card_w),
        footer_el(p, geo.card_w),
    ]);
    container(col).width(geo.card_w).height(geo.card_h).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_entrance_is_the_bars_for_every_style() {
        let linear = SwitcherAnimCurve::Linear;
        let pop = entrance_pose(SwitcherAnimStyle::PopIn, linear, 0.0);
        assert!((pop.scale - 0.92).abs() < 1e-4 && pop.opacity == 0.0);
        let half = entrance_pose(SwitcherAnimStyle::SlideUp, linear, 0.5);
        assert!((half.offset.y - 13.0).abs() < 1e-4 && (half.opacity - 0.7).abs() < 1e-4);
        assert!((entrance_pose(SwitcherAnimStyle::SlideDown, linear, 0.5).offset.y + 13.0).abs() < 1e-4);
        assert_eq!(entrance_pose(SwitcherAnimStyle::None, linear, 0.2), Pose::REST);
        for style in [SwitcherAnimStyle::PopIn, SwitcherAnimStyle::SlideUp, SwitcherAnimStyle::SlideDown, SwitcherAnimStyle::Fade] {
            let end = entrance_pose(style, linear, 1.0);
            assert!((end.scale - 1.0).abs() < 1e-4 && end.offset.y.abs() < 1e-4 && (end.opacity - 1.0).abs() < 1e-4, "{style:?}");
        }
        let spring = entrance_pose(SwitcherAnimStyle::PopIn, SwitcherAnimCurve::Spring, 0.72);
        assert!(spring.scale > 1.0, "the spring overshoots");
    }

    #[test]
    fn every_style_lays_out_for_one_to_six_windows() {
        for n in 0..=6 {
            let t = TahoeGeo::new(n, SCREEN.0, SCREEN.1);
            assert!(t.card_w >= 400.0 && t.card_h > HEADER_H + HINT_H);
            let i = IconsGeo::new(n, SCREEN.0, SCREEN.1);
            assert!(i.card_w >= 400.0);
            let s = SpotlightGeo::new(n, SCREEN.0, SCREEN.1);
            assert!(s.list_w + s.preview_col_w + 1.0 - s.card_w < 0.01 && s.preview_h >= 140.0);
            let c = CoverGeo::new(n, SCREEN.0, SCREEN.1);
            assert!(c.card_w >= 400.0 && c.hero_h > c.side1_h);
        }
    }
}
