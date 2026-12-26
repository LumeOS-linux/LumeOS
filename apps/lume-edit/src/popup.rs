// SPDX-License-Identifier: GPL-3.0-only
//! The menus on the popups' material (F70). With it on (Settings >
//! Appearance > Popup transparency, where lume-comp has it), the header's ⋯
//! menu and the text's right-click menu are popup surfaces of their own:
//! lume-comp puts its glass under the popups of `org.lumeos.*` windows and
//! tints them (`POPUP_GLASS`, `menu_tint`), and the card drawn here is the one
//! that glass is worked out for, the material's gray at Popup transparency in
//! the shell's polarity, as the Term's menu. Off it nothing changes: the ⋯
//! menu is drawn in the window (`menu.rs`) and the right-click menu is
//! libcosmic's (`context.rs`).
//!
//! libcosmic's right-click menu is a popup as well, but it paints its card in
//! the COSMIC theme's colours and has no hook for another one (short of
//! changing `third_party/libcosmic`): hence a menu of the app's own here.
//!
//! Every row has a fixed height, so the popup's size is known before it is
//! drawn (the positioner wants it up front).

use cosmic::Element;
use cosmic::cctk::sctk::reexports::protocols::xdg::shell::client::xdg_positioner::{Anchor, Gravity};
use cosmic::iced::advanced::clipboard::DndDestinationRectangles;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::widget::operation::Operation;
use cosmic::iced::advanced::widget::tree::{self, Tree};
use cosmic::iced::advanced::widget::{Id, Widget};
use cosmic::iced::advanced::{Clipboard, Shell, overlay, renderer};
use cosmic::iced::platform_specific::runtime::wayland::popup::{SctkPopupSettings, SctkPositioner};
use cosmic::iced::platform_specific::shell::commands::popup::{destroy_popup, get_popup};
use cosmic::iced::{Alignment, Background, Color, Event, Length, Limits, Point, Rectangle, Size, Vector, mouse, window};
use cosmic::widget;
use lume_ui::palette::{FrameColors, Palette, PopupGlass};
use lume_ui::told;

use crate::context::Edit;
use crate::menu::Toggle;
use crate::{App, Message};

/// Which menu a popup is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// The header's ⋯ menu.
    Main,
    /// The text's right-click menu; Cut and Copy only with a selection.
    Context { has_selection: bool },
}

/// A menu open on a popup surface. Its card is of the material as it is
/// now (`App::material`), not as it was when it opened: lume-comp turns the
/// glass under it live with the theme and Popup transparency.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Popup {
    pub id: window::Id,
    pub kind: Kind,
}

/// Room around the card for its contact shadows (`PopupGlass::contact`,
/// 7 px at most below it).
const MARGIN: f32 = 10.0;
/// [`MARGIN`], or in the set `nevoa` the room its sheets' shadow takes.
fn margin() -> f32 {
    let set = lume_ui::tokens::now();
    if set.nevoa() { set.sheet.shadow_y + set.sheet.shadow_blur } else { MARGIN }
}

/// A menu's corners on the material, and its rows' (a card of 18, a margin
/// of 6: the bar's menus).
const RADIUS: f32 = 18.0;
const PAD: f32 = 6.0;
const ROW_RADIUS: f32 = 12.0;
const ROW_H: f32 = 30.0;
const SEP_H: f32 = 9.0;
const ZOOM_H: f32 = 40.0;
const DISC: f32 = 28.0;
const MAIN_W: f32 = 280.0;
const CONTEXT_W: f32 = 232.0;

/// A row of a menu.
#[derive(Clone, Debug)]
enum Row {
    Zoom(i32),
    Sep,
    Item { label: &'static str, accel: &'static str, on_press: Option<Message> },
    Check { label: &'static str, on: bool, toggle: Toggle },
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Row::Zoom(_) => ZOOM_H,
            Row::Sep => SEP_H,
            Row::Item { .. } | Row::Check { .. } => ROW_H,
        }
    }
}

fn main_rows(app: &App) -> Vec<Row> {
    let item = |label, accel, message: Message| Row::Item { label, accel, on_press: Some(Message::FromMenu(Box::new(message))) };
    let (numbers, line) = app.shows();
    vec![
        Row::Zoom(app.zoom_percent()),
        Row::Sep,
        item("New Tab", "Ctrl+T", Message::NewTab),
        item("Open…", "Ctrl+O", Message::OpenDialog),
        item("Save As…", "Ctrl+Shift+S", Message::SaveAsDialog),
        Row::Sep,
        Row::Check { label: "Wrap Text", on: app.config.word_wrap, toggle: Toggle::WordWrap },
        Row::Check { label: "Show Line Numbers", on: numbers, toggle: Toggle::LineNumbers },
        Row::Check { label: "Highlight Current Line", on: line, toggle: Toggle::HighlightLine },
    ]
}

/// The GNOME Text Editor's, as `context::tree`.
fn context_rows(has_selection: bool) -> Vec<Row> {
    let item = |label, accel, edit: Edit, enabled: bool| Row::Item {
        label,
        accel,
        on_press: enabled.then_some(Message::ContextAction(edit)),
    };
    vec![
        item("Undo", "Ctrl+Z", Edit::Undo, true),
        item("Redo", "Ctrl+Shift+Z", Edit::Redo, true),
        Row::Sep,
        item("Cut", "Ctrl+X", Edit::Cut, has_selection),
        item("Copy", "Ctrl+C", Edit::Copy, has_selection),
        item("Paste", "Ctrl+V", Edit::Paste, true),
        Row::Sep,
        item("Select All", "Ctrl+A", Edit::SelectAll, true),
    ]
}

fn rows(app: &App, kind: Kind) -> Vec<Row> {
    match kind {
        Kind::Main => main_rows(app),
        Kind::Context { has_selection } => context_rows(has_selection),
    }
}

/// The card's size for `rows`, `width` wide.
fn card_size(rows: &[Row], width: f32) -> Size {
    Size::new(width, 2.0 * PAD + rows.iter().map(Row::height).sum::<f32>())
}

fn width(kind: Kind) -> f32 {
    match kind {
        Kind::Main => MAIN_W,
        Kind::Context { .. } => CONTEXT_W,
    }
}

/// The popup's surface: the card and the room for its shadows.
fn surface_size(card: Size) -> Size {
    let margin = margin();
    Size::new(card.width + 2.0 * margin, card.height + 2.0 * margin)
}

/// The popups' material as the theme tells it: the card at Popup
/// transparency (`opacity`), at the shell's polarity (`tone`), as lume-comp
/// tints an app's popups (their tone is the theme's).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    pub opacity: f32,
    pub tone: f32,
}

impl Material {
    /// Its card and the rest, worked out once per new palette (the theme's
    /// subscription), never on a frame.
    pub fn glass(self) -> PopupGlass {
        PopupGlass::new(self.opacity, self.tone)
    }
}

/// The material of `palette`; None while it is off.
pub fn material_of(palette: Palette) -> Option<Material> {
    palette.popup_opacity.map(|opacity| Material { opacity, tone: palette.popup_tone() })
}

/// What a right-click menu that opens (`Message::ContextMenu(true)`) is:
/// the app's popup where the right button was pressed, on the material;
/// libcosmic's, off it. On the material with no press known there is
/// nothing to open, and nothing is marked open (the text box would take its
/// next right-click for a close).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ContextOpens {
    Popup(Point),
    Cosmic,
    Nothing,
}

pub fn context_opens(material: bool, at: Option<Point>) -> ContextOpens {
    match (material, at) {
        (true, Some(at)) => ContextOpens::Popup(at),
        (true, None) => ContextOpens::Nothing,
        (false, _) => ContextOpens::Cosmic,
    }
}

/// Where a popup goes, in its parent's coordinates: the point its card's
/// corner is put at, the corner (`gravity`: the side the popup grows to).
fn positioner(card: Size, at: Point, gravity: Gravity) -> SctkPositioner {
    let surface = surface_size(card);
    let margin = margin();
    // The card's corner at `at`: the surface's, a margin out.
    let dx = match gravity {
        Gravity::BottomLeft | Gravity::TopLeft | Gravity::Left => margin,
        _ => -margin,
    };
    // Within the parent, as an anchor has to be. In the set `nevoa` the
    // margin is wider than what is over the menu: the rest goes in `offset`.
    let (x, y) = ((at.x + dx).round() as i32, (at.y - margin).round() as i32);
    let nevoa = lume_ui::tokens::now().nevoa();
    let out = if nevoa { (x.min(0), y.min(0)) } else { (0, 0) };
    let (x, y) = (x.max(0), y.max(0));
    let (w, h) = (surface.width.ceil(), surface.height.ceil());
    SctkPositioner {
        size: Some((w as u32, h as u32)),
        size_limits: Limits::NONE.min_width(w).max_width(w).min_height(h).max_height(h),
        anchor_rect: Rectangle { x, y, width: 1, height: 1 },
        anchor: Anchor::TopLeft,
        gravity,
        offset: out,
        // At the screen's edges only: 15 slides and flips, 3 slides. Flipped,
        // the margin comes twice between the pointer and the card, too much
        // where it is the wide one of `nevoa`.
        constraint_adjustment: if nevoa { 3 } else { 15 },
        reactive: true,
    }
}

impl App {
    /// Opens the menu `kind` on a popup of the material: the ⋯ menu under
    /// its button, the right-click menu at `at`. Any other one closes first.
    pub(crate) fn popup_open(&mut self, kind: Kind, at: Point) -> cosmic::app::Task<Message> {
        let close = self.popup_close();
        let Some(parent) = self.core.main_window_id() else { return close };
        let nevoa = self.look().nevoa.is_some();
        let card = if nevoa { self.nevoa_card(kind) } else { card_size(&rows(self, kind), width(kind)) };
        let (at, gravity) = match kind {
            Kind::Main if nevoa => {
                let right = (self.window_width - crate::nevoa::popover_x()).max(card.width);
                (Point::new(right, crate::nevoa::menu_y()), Gravity::BottomLeft)
            }
            // Under the ⋯ (the last control before the `⌄`), its right edge
            // where the menu drawn in the window has it.
            Kind::Main => {
                let right = (self.window_width - crate::chrome::MORE_X).max(card.width);
                (Point::new(right, lume_ui::framed::STRIP_H - 2.0), Gravity::BottomLeft)
            }
            Kind::Context { .. } => (at, Gravity::BottomRight),
        };
        let id = window::Id::unique();
        self.popup = Some(Popup { id, kind });
        let open = get_popup(SctkPopupSettings {
            parent,
            id,
            positioner: positioner(card, at, gravity),
            parent_size: None,
            grab: true,
            close_with_children: true,
            // Beside the card is not the menu: a press there closes it.
            input_zone: nevoa.then(|| vec![Rectangle::new(Point::new(margin(), margin()), card)]),
        });
        cosmic::app::Task::batch([close, open])
    }

    /// Closes the popup menu, if one is open.
    pub(crate) fn popup_close(&mut self) -> cosmic::app::Task<Message> {
        match self.popup.take() {
            Some(popup) => {
                if matches!(popup.kind, Kind::Context { .. }) {
                    self.context_open = false;
                }
                destroy_popup(popup.id)
            }
            None => cosmic::app::Task::none(),
        }
    }

    /// The compositor closed it (a press elsewhere): its surface is gone
    /// already (the xdg_popup's `done` forgets it before `PopupEvent::Done`
    /// is told), so nothing is destroyed here, only forgotten.
    pub(crate) fn popup_done(&mut self, id: window::Id) {
        if let Some(popup) = self.popup.take_if(|p| p.id == id)
            && matches!(popup.kind, Kind::Context { .. })
        {
            self.context_open = false;
        }
    }

    pub(crate) fn popup_is(&self, kind: fn(&Kind) -> bool) -> bool {
        self.popup.as_ref().is_some_and(|p| kind(&p.kind))
    }

    /// The menu `kind` as the set `nevoa` has it, on the material as it is.
    fn nevoa_popup(&self, kind: Kind) -> lume_ui::shell::menu::Menu<'_, Message> {
        let palette = self.palette.popup_look(self.palette.popup_tone());
        match kind {
            Kind::Main => self.nevoa_menu(palette),
            Kind::Context { has_selection } => crate::nevoa::context_menu(has_selection, palette),
        }
    }

    fn nevoa_card(&self, kind: Kind) -> Size {
        Size::new(crate::nevoa::menu_width(kind), self.nevoa_popup(kind).height())
    }

    /// The popup's content: its card of the material as it is now, the rows
    /// on it. Nothing while the material is off (the popup closes with it).
    pub(crate) fn popup_view(&self, popup: &Popup) -> Element<'_, Message> {
        if self.look().nevoa.is_some() {
            return widget::container(self.nevoa_popup(popup.kind).keys().view()).padding(margin()).into();
        }
        let Some(g) = self.material else {
            return widget::Space::new().into();
        };
        let rows = rows(self, popup.kind);
        let card = card_size(&rows, width(popup.kind));
        let column = widget::column::with_children(rows.into_iter().map(|row| row_view(row, &g)).collect::<Vec<_>>())
            .padding(PAD)
            .width(Length::Fixed(card.width));
        let ink = g.fg;
        let content = widget::container(column)
            .width(Length::Fixed(card.width))
            .height(Length::Fixed(card.height))
            .clip(true)
            .class(cosmic::style::Container::Custom(Box::new(move |_| widget::container::Style {
                text_color: Some(ink),
                icon_color: Some(ink),
                ..Default::default()
            })));
        let framed = lume_ui::frame::framed(content, g.card, RADIUS, FrameColors { outer: g.wire, inner: g.rim }, g.contact[0])
            .and_shadow(g.contact[1]);
        widget::container(framed).padding(MARGIN).into()
    }
}

/// A row's button: bare, the material's veils under the pointer and pressed.
fn veiled(g: &PopupGlass, radius: f32) -> cosmic::style::Button {
    let (hover, pressed, fg) = (g.hover, g.pressed, g.fg);
    let style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = radius.into();
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style(Color::TRANSPARENT)),
        disabled: Box::new(move |_| style(Color::TRANSPARENT)),
        hovered: Box::new(move |_, _| style(hover)),
        pressed: Box::new(move |_, _| style(pressed)),
    }
}

fn label<'a>(s: impl Into<std::borrow::Cow<'a, str>> + 'a, color: Color) -> widget::Text<'a, cosmic::Theme> {
    widget::text::body(s).class(cosmic::style::Text::Color(color))
}

fn row_view<'a>(row: Row, g: &PopupGlass) -> Element<'a, Message> {
    match row {
        Row::Sep => widget::container(
            widget::container(widget::Space::new().height(1).width(Length::Fill)).class(cosmic::style::Container::Custom(
                Box::new({
                    let line = g.separator;
                    move |_| widget::container::Style { background: Some(Background::Color(line)), ..Default::default() }
                }),
            )),
        )
        .height(SEP_H)
        .padding([0.0, 12.0])
        .align_y(Alignment::Center)
        .into(),
        Row::Zoom(percent) => {
            let disc = |icon: widget::icon::Handle, name: &'static str, message: Message| -> Element<'a, Message> {
                let button = widget::button::custom(
                    widget::container(widget::icon::icon(icon).size(16)).center(Length::Fill),
                )
                .width(DISC)
                .height(DISC)
                .padding(0)
                .class(veiled(g, DISC / 2.0))
                .on_press(message);
                lume_ui::relief::relief(told::called(name, button), g.disc, DISC / 2.0).into()
            };
            let reset = widget::button::custom(label(format!("{percent}%"), g.fg).font(cosmic::font::semibold()))
                .padding([6, 10])
                .class(veiled(g, ROW_RADIUS))
                .on_press(Message::ZoomReset);
            widget::row::with_children(vec![
                disc(lume_ui::icons::remove(), "Zoom Out", Message::ZoomOut),
                widget::container(reset).center_x(Length::Fill).into(),
                disc(lume_ui::icons::add(), "Zoom In", Message::ZoomIn),
            ])
            .height(ZOOM_H)
            .padding([0, 4])
            .align_y(Alignment::Center)
            .into()
        }
        Row::Item { label: text, accel, on_press } => {
            let enabled = on_press.is_some();
            let fade = |c: Color| if enabled { c } else { Color { a: c.a * 0.45, ..c } };
            let content = widget::row::with_children(vec![
                label(text, fade(g.fg)).width(Length::Fill).into(),
                label(accel, fade(g.fg_subtle)).into(),
            ])
            .spacing(24)
            .align_y(Alignment::Center);
            let item = widget::button::custom(content)
                .width(Length::Fill)
                .height(ROW_H)
                .padding([0, 12])
                .class(veiled(g, ROW_RADIUS))
                .on_press_maybe(on_press)
                .into()
        }
        Row::Check { label: text, on, toggle } => {
            let mark: Element<'a, Message> = if on {
                widget::icon::from_name("object-select-symbolic").size(16).into()
            } else {
                widget::Space::new().width(16).into()
            };
            let content = widget::row::with_children(vec![label(text, g.fg).width(Length::Fill).into(), mark])
                .spacing(24)
                .align_y(Alignment::Center);
            widget::button::custom(content)
                .width(Length::Fill)
                .height(ROW_H)
                .padding([0, 12])
                .class(veiled(g, ROW_RADIUS))
                .on_press(Message::Toggle(toggle));
            told::ticked(on, item)
        }
    }
}

/// `content` that tells where a right button was pressed on it
/// (`on_right_press(point)`, in the window's coordinates), before the content
/// itself hears the press: the right-click menu opens there. Nothing else is
/// told (no message as the pointer moves).
pub struct RightPress<'a, Message> {
    content: Element<'a, Message>,
    on_right_press: Box<dyn Fn(Point) -> Message + 'a>,
}

pub fn right_press<'a, Message>(
    content: impl Into<Element<'a, Message>>,
    on_right_press: impl Fn(Point) -> Message + 'a,
) -> RightPress<'a, Message> {
    RightPress { content: content.into(), on_right_press: Box::new(on_right_press) }
}

impl<Message> Widget<Message, cosmic::Theme, cosmic::Renderer> for RightPress<'_, Message> {
    fn tag(&self) -> tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.content.as_widget_mut().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, tree, cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, tree, out);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        if let Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)) = event
            && let Some(at) = cursor.position_over(layout.bounds())
        {
            shell.publish((self.on_right_press)(at));
        }
        self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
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
        self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }

    fn drag_destinations(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        dnd_rectangles: &mut DndDestinationRectangles,
    ) {
        self.content.as_widget().drag_destinations(tree, layout, renderer, dnd_rectangles);
    }

    fn id(&self) -> Option<Id> {
        self.content.as_widget().id()
    }

    fn set_id(&mut self, id: Id) {
        self.content.as_widget_mut().set_id(id);
    }
}

impl<'a, Message: 'a> From<RightPress<'a, Message>> for Element<'a, Message> {
    fn from(r: RightPress<'a, Message>) -> Self {
        Element::new(r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The popup is as big as its rows (each of a fixed height), plus the
    /// room for the shadows: the size the positioner is given is the size
    /// drawn.
    #[test]
    fn the_popup_is_as_big_as_its_rows() {
        let rows = context_rows(true);
        let card = card_size(&rows, CONTEXT_W);
        assert_eq!(card.height, 2.0 * PAD + 6.0 * ROW_H + 2.0 * SEP_H);
        let p = positioner(card, Point::new(100.0, 200.0), Gravity::BottomRight);
        assert_eq!(p.size, Some(((CONTEXT_W + 2.0 * margin()) as u32, (card.height + 2.0 * margin()) as u32)));
        // The card's top-left corner at the pointer: the surface a margin up and left.
        let m = margin() as i32;
        assert_eq!((p.anchor_rect.x, p.anchor_rect.y, p.offset), (100 - m, 200 - m, (0, 0)));
        assert_eq!(p.constraint_adjustment, if lume_ui::tokens::now().nevoa() { 3 } else { 15 });
        // Under the ⋯: the card's top-right corner at the point.
        let p = positioner(card, Point::new(500.0, 50.0), Gravity::BottomLeft);
        assert_eq!((p.anchor_rect.x, p.anchor_rect.y + p.offset.1), (500 + m, 50 - m));
    }

    #[test]
    fn cut_and_copy_only_with_a_selection() {
        let enabled = |has| {
            context_rows(has)
                .into_iter()
                .filter_map(|r| match r {
                    Row::Item { label, on_press, .. } => Some((label, on_press.is_some())),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(enabled(false).iter().all(|(l, on)| *on != matches!(*l, "Cut" | "Copy")));
        assert!(enabled(true).iter().all(|(_, on)| *on));
    }

    /// The card is the material's at the shell's polarity: the gray lume-comp
    /// works its glass out for, its contact shadows within the margin. A new
    /// palette (the theme turned, Popup transparency moved) gives the card
    /// an open menu draws next; none with the material off.
    #[test]
    fn the_card_is_the_materials() {
        let g = PopupGlass::new(0.335, 0.0);
        assert_eq!(g.card, Color::from_rgba8(246, 246, 246, 0.335));
        for s in g.contact {
            assert!(s.offset.y + s.blur_radius <= MARGIN);
        }
        let accent = Color::from_rgb8(0x3E, 0x86, 0xBE);
        let light = Palette::new_with_blur(false, accent, 1.0, true);
        assert_eq!(material_of(light), None, "off");
        assert_eq!(material_of(light.with_popup_material(Some(0.335))).map(Material::glass), Some(g));
        let dark = Palette::new_with_blur(true, accent, 1.0, true).with_popup_material(Some(0.5));
        assert_eq!(material_of(dark), Some(Material { opacity: 0.5, tone: 1.0 }), "the theme's polarity, the new opacity");
    }

    /// A right-click menu opens where the right button was pressed on the
    /// material, libcosmic's off it; on the material with no press known
    /// (not a right-click), none, and none is marked open.
    #[test]
    fn a_context_menu_opens_only_where_it_can() {
        let at = Point::new(40.0, 60.0);
        assert_eq!(context_opens(true, Some(at)), ContextOpens::Popup(at));
        assert_eq!(context_opens(true, None), ContextOpens::Nothing);
        assert_eq!(context_opens(false, None), ContextOpens::Cosmic);
        assert_eq!(context_opens(false, Some(at)), ContextOpens::Cosmic);
    }
}
