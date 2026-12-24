//! The Window Switcher page's live preview: the bar's switcher card, drawn
//! by the same code the bar draws it with (`lume_switcher`), over a sample
//! desktop, and shown as a miniature of itself (`demo::miniature`). Its
//! entrance and the ring's slide play inside their widgets (`demo::moving`):
//! the page view is not built again per frame, and at rest nothing is drawn.
//!
//! What is the preview's own: the sample desktop, the sample windows'
//! pictures where the bar shows live captures, nothing activated, and the
//! card's pieces put on top of each other in one drawing layer.

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Renderer as _};
use cosmic::iced::advanced::widget::{Operation, Tree, Widget};
use cosmic::iced::advanced::{Clipboard, Shell};
use cosmic::iced::gradient::Linear;
use cosmic::iced::mouse::{self, Interaction};
use cosmic::iced::widget::pin;
use cosmic::iced::{
    Alignment, Background, Border, Color, Degrees, Event as UiEvent, Gradient, Length, Padding, Point, Rectangle, Size, Vector,
};
use cosmic::widget::{self, container, image, svg, text};
use lume_shell_core::switcher::{SwitcherAnimCurve, SwitcherAnimStyle, SwitcherProfile, SwitcherScope, SwitcherSlot, SwitcherStyle};
use lume_switcher::geo::{COVER_PAD_X, CoverGeo, IconsGeo, RING_OUT, TahoeGeo};
use lume_switcher::{Card, Host, Item, Picture};
use lume_ui::palette::Palette;

pub use lume_switcher::QuickAction;

use crate::demo::{self, Pose, Run};

/// The least screen the card is laid out for: a small one, so the card's
/// real sizes come out near their least and the miniature stays readable.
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
    /// The ring sliding over (TahoeCards), from where it was on the card.
    pub slide: Option<(Point, Run)>,
    /// The new look's desktop under it all: the user's own, with its bar.
    pub desktop: Option<Element<'static, Event>>,
}

/// What the preview tells the page.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Event {
    Select(usize),
    HoverEntry(usize),
    HoverExit(usize),
    HoverAction(Option<(usize, QuickAction)>),
}

/// The entrance at `t` (0 to 1), the card's (`lume_switcher::entrance_at`).
pub fn entrance_pose(style: SwitcherAnimStyle, curve: SwitcherAnimCurve, t: f32) -> Pose {
    let e = lume_switcher::entrance_at(style, curve, t);
    if !e.active {
        return Pose::REST;
    }
    Pose { scale: e.scale, offset: Vector::new(0.0, e.dy), opacity: e.opacity }
}

/// Every window shows whole on a screen of `screen`: the icons in one row,
/// the strip inside the card. (The bar cuts the strip on a screen under
/// ~860 px, as the bar's own card is held to 90% of the screen.)
pub fn fits(style: SwitcherStyle, count: usize, screen: (f32, f32)) -> bool {
    let (w, h) = screen;
    match style {
        SwitcherStyle::MacosIcons => IconsGeo::new(count, w, h).columns >= count.max(1),
        SwitcherStyle::CoverStrip => {
            let g = CoverGeo::new(count, w, h);
            g.strip_w(count) + 2.0 * COVER_PAD_X <= g.card_w + 0.01
        }
        SwitcherStyle::TahoeCards | SwitcherStyle::SpotlightList => true,
    }
}

/// The screen the preview lays the card out for: the least one, made wider
/// until the style fits (`fits`).
pub fn screen_for(style: SwitcherStyle, count: usize) -> (f32, f32) {
    let (mut w, h) = SCREEN;
    while w < 2560.0 && !fits(style, count, (w, h)) {
        w += 20.0;
    }
    (w, h)
}

/// Where window `i`'s card is (TahoeCards), with `count` windows.
pub fn tahoe_cell(count: usize, i: usize) -> Point {
    let (w, h) = screen_for(SwitcherStyle::TahoeCards, count);
    TahoeGeo::new(count, w, h).cell(i)
}

/// What the preview gives the card: the sample pictures and icons, one
/// drawing layer, the ring's slide, and the page's events.
struct PreviewHost<'p> {
    look: &'p Palette,
    entries: &'p [Entry],
    icons: &'p [Option<AppIcon>],
    slide: Option<(Point, Run)>,
    curve: SwitcherAnimCurve,
}

impl<'a> Host<'a, Event> for PreviewHost<'_> {
    fn icon(&self, i: usize, size: f32, opacity: f32) -> Element<'a, Event> {
        match self.icons.get(self.entries[i].sample).cloned().flatten() {
            Some(AppIcon::Svg(h)) => widget::svg(h).width(size).height(size).opacity(opacity).into(),
            Some(AppIcon::Raster(h)) => image(h).width(size).height(size).opacity(opacity).into(),
            None => lume_switcher::fallback_icon(self.look, size, opacity),
        }
    }

    fn picture(&self, i: usize, pic: Picture) -> Element<'a, Event> {
        let e = &self.entries[i];
        let plain = crate::widgets::nevoa().then_some((self.look.window.page, self.look.sheet.solid, self.look.fg_subtle));
        let shot = Shot { base: pic.bg, a: e.grad_a, b: e.grad_b, alpha: pic.alpha, radius: pic.radius, plain, line: pic.line };
        container(Element::new(shot)).width(pic.w).height(pic.h).into()
    }

    fn stack(&self, layers: Vec<Element<'a, Event>>) -> Element<'a, Event> {
        Element::new(Layers { parts: layers })
    }

    /// At the window's card, drawn where the slide has got to by its own
    /// widget while it slides.
    fn ring(&self, ring: Element<'a, Event>, at: Point) -> Element<'a, Event> {
        let (from, run) = self.slide.unwrap_or((at, Run::REST));
        let curve = self.curve;
        let gap = Vector::new(from.x - at.x, from.y - at.y);
        let sliding = demo::moving(ring, run, move |t| {
            let left = 1.0 - curve.eval(t);
            Pose { offset: Vector::new(gap.x * left, gap.y * left), ..Pose::REST }
        });
        pin(sliding).x(at.x - RING_OUT).y(at.y - RING_OUT).into()
    }

    fn activate(&self, i: usize) -> Event {
        Event::Select(i)
    }

    fn hover(&self, i: usize, entered: bool) -> Event {
        if entered { Event::HoverEntry(i) } else { Event::HoverExit(i) }
    }

    fn hover_action(&self, action: Option<(usize, QuickAction)>) -> Event {
        Event::HoverAction(action)
    }

    /// The buttons light up and do nothing else: a press falls through to
    /// the window under them, which takes the selection.
    fn act(&self, _i: usize, _kind: QuickAction) -> Option<Event> {
        None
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
    // Over the user's own desktop it ends at that picture's foot, round there
    // as the picture is.
    let foot = if p.desktop.is_some() { lume_ui::tokens::now().control.radius } else { 0.0 };
    let foot = cosmic::iced::border::Radius { bottom_right: foot, bottom_left: foot, ..Default::default() };
    let scrim: Element<'a, Event> = container(demo::moving(
        container(widget::Space::new().width(Length::Fill).height(Length::Fill))
            .width(Length::Fill)
            .height(Length::Fill)
            .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: (scrim_a > 0.001).then(|| Background::Color(Color::from_rgba(0.0, 0.0, 0.0, scrim_a))),
                border: Border { radius: foot, ..Default::default() },
                ..Default::default()
            }))),
        entrance,
        move |t| Pose { opacity: entrance_pose(anim_style, curve, t).opacity, ..Pose::REST },
    ))
    .width(Length::Fill)
    .height(Length::Fill)
    .padding(Padding { top: DESK_BAR_H, ..Padding::ZERO })
    .into();

    let items: Vec<Item> = p
        .entries
        .iter()
        .map(|e| Item {
            app: e.app.into(),
            title: e.title.into(),
            ws_label: format!("WS {}", e.ws),
            monitor: e.mon.into(),
            minimized: e.minimized,
            group_count: e.group_count,
        })
        .collect();
    let card = Card {
        look,
        style: p.profile.style,
        screen: screen_for(p.profile.style, items.len()),
        items: &items,
        selected: p.selected,
        active: true,
        hovered: p.hovered,
        hover_action: p.hover_action,
        quick_actions: p.profile.quick_actions,
        minimized: false,
        tag: p.slot.label(),
        scope: match p.profile.scope {
            SwitcherScope::CurrentWorkspace => "Workspace 1".into(),
            SwitcherScope::AllWorkspaces => "All Workspaces".into(),
            SwitcherScope::FocusedMonitor => "HDMI-A-1".into(),
        },
        grouped: p.profile.group_by_app,
        // The card as it is while the modifier is held.
        holding: true,
        modifier: match p.slot {
            SwitcherSlot::AltTab => "Alt",
            SwitcherSlot::SuperTab => "Super",
        },
    };
    let host = PreviewHost { look, entries: p.entries, icons: p.icons, slide: p.slide, curve };
    let framed = lume_switcher::frame(card.size().0, look, lume_switcher::view(&card, &host));
    let hud = container(demo::miniature(demo::moving(framed, entrance, move |t| entrance_pose(anim_style, curve, t))))
        .width(Length::Fill)
        .height(Length::Fill)
        .padding(Padding { top: DESK_BAR_H + 6.0, right: 8.0, bottom: 10.0, left: 8.0 });

    let own = p.desktop.is_some();
    Element::new(Stage { parts: [p.desktop.unwrap_or_else(desk_bar), scrim, hud.into()], height, own })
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
    /// The first part is the whole desktop, a picture: the rest goes in a
    /// layer over it.
    own: bool,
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
        if self.own {
            let mut parts = self.parts.iter().zip(&tree.children).zip(layout.children());
            if let Some(((desktop, tree), layout)) = parts.next() {
                desktop.as_widget().draw(tree, renderer, theme, style, layout, cursor, &clip);
            }
            renderer.with_layer(clip, |renderer| {
                for ((part, tree), layout) in parts {
                    part.as_widget().draw(tree, renderer, theme, style, layout, cursor, &clip);
                }
            });
            return;
        }
        renderer.with_layer(clip, |renderer| {
            // The blooms reach past the stage: the layer keeps them in.
            Wallpaper::paint(renderer, b);
            for ((part, tree), layout) in self.parts.iter().zip(&tree.children).zip(layout.children()) {
                part.as_widget().draw(tree, renderer, theme, style, layout, cursor, &clip);
            }
        });
    }
}


/// Pieces on top of each other, laid out as an iced `stack` (the first
/// gives the size, a piece under the pointer with something to say keeps it
/// from the pieces under it), drawn in the same drawing layer: for pieces
/// that only put quads, pictures and text over quads (a `stack` gives each
/// of its pieces a layer of its own).
struct Layers<'a> {
    parts: Vec<Element<'a, Event>>,
}

impl Widget<Event, cosmic::Theme, cosmic::Renderer> for Layers<'_> {
    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.parts);
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let Some((base, above)) = self.parts.split_first_mut() else {
            return layout::Node::new(limits.resolve(Length::Shrink, Length::Shrink, Size::ZERO));
        };
        let (base_tree, above_trees) = tree.children.split_first_mut().expect("a tree per part");
        let base = base.as_widget_mut().layout(base_tree, renderer, limits);
        let size = limits.resolve(Length::Shrink, Length::Shrink, base.size());
        let inner = layout::Limits::new(Size::ZERO, size);
        let mut nodes = vec![base];
        nodes.extend(above.iter_mut().zip(above_trees).map(|(part, tree)| part.as_widget_mut().layout(tree, renderer, &inner)));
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
        mut cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Event>,
        viewport: &Rectangle,
    ) {
        let is_over = cursor.is_over(layout.bounds());
        let end = self.parts.len().saturating_sub(1);
        for (i, ((part, tree), layout)) in self.parts.iter_mut().rev().zip(tree.children.iter_mut().rev()).zip(layout.children().rev()).enumerate()
        {
            part.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
            if shell.is_event_captured() {
                return;
            }
            if i < end
                && is_over
                && !cursor.is_levitating()
                && part.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer) != Interaction::None
            {
                cursor = cursor.levitate();
            }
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
            .find(|i| *i != Interaction::None)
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
    /// The new look's: a plain window's page, bar and ink.
    plain: Option<(Color, Color, Color)>,
    /// Around the picture, as strong on a far or a minimized window.
    line: Color,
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
        let faded = |c: Color, a: f32| Color { a: c.a * a * al, ..c };
        renderer.fill_quad(
            renderer::Quad { bounds: b, border: Border { radius: self.radius.into(), ..Default::default() }, ..Default::default() },
            self.plain.map_or(Background::Gradient(Gradient::Linear(fill)), |(page, ..)| faded(page, 1.0).into()),
        );
        let strip_h = (b.height * 0.13).clamp(9.0, 18.0).round();
        let top = cosmic::iced::border::Radius { top_left: self.radius, top_right: self.radius, bottom_right: 0.0, bottom_left: 0.0 };
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle::new(b.position(), Size::new(b.width, strip_h)),
                border: Border { radius: top, ..Default::default() },
                ..Default::default()
            },
            self.plain.map_or(Color::from_rgba(0.0, 0.0, 0.0, 0.18 * al), |(_, bar, _)| faded(bar, 1.0)),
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
                self.plain.map_or(Color::from_rgba(1.0, 1.0, 1.0, 0.34 * al), |(.., ink)| faded(ink, 0.45)),
            );
        }
        if self.line.a > 0.0 {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: b,
                    border: Border { radius: self.radius.into(), width: 1.0, color: self.line },
                    ..Default::default()
                },
                Color::TRANSPARENT,
            );
        }
    }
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

    /// The review's case: on the old fixed 720x480 screen, Cover Strip cut
    /// its side cards (the strip, 720 px, in a 648 px card) and macOS Icons
    /// broke six windows into two rows. Every style fits its screen now.
    #[test]
    fn every_style_fits_for_none_to_six_windows() {
        // Cover Strip shrinks into a narrow screen now (the bar's too).
        assert!(fits(SwitcherStyle::CoverStrip, 4, SCREEN));
        assert!(!fits(SwitcherStyle::MacosIcons, 6, SCREEN));
        for style in [SwitcherStyle::TahoeCards, SwitcherStyle::MacosIcons, SwitcherStyle::SpotlightList, SwitcherStyle::CoverStrip] {
            for n in 0..=6 {
                let screen = screen_for(style, n);
                assert!(fits(style, n, screen), "{style:?} with {n}");
                assert!(screen.0 <= 900.0, "{style:?} with {n} wants a {}-px screen", screen.0);
                let (w, h) = lume_switcher::card_size(style, n, screen);
                assert!(w >= 400.0 && h > 0.0);
            }
        }
        assert_eq!(screen_for(SwitcherStyle::TahoeCards, 4), SCREEN);
    }
}
