// SPDX-License-Identifier: GPL-3.0-only
//! What is around the text, as on macOS Tahoe: the unified toolbar (the
//! lights, the document's name and folder, controls in capsules), the tabs
//! in a sunken capsule with the current one raised on it, and the footer.
//! The capsules are `lume_ui::glass`'s, opaque, edged with the light of a
//! widget's lens.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::iced::advanced::widget::{Operation, Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Layout, Shell, layout, mouse, overlay, renderer};
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{self, Alignment, Background, Border, Color, Length, Padding, Rectangle, Size};
use cosmic::widget;
use lume_ui::glass;
use lume_ui::relief::{Lens, Relief, relief};
use lume_ui::symbol::{Symbol, sym, symbol};
use lume_ui::text::{self, Style};
use lume_ui::told;
use lume_ui::tokens::{TAB_H, TAB_INSET, unified};

use crate::view::Look;
use crate::{App, Message};

/// The toolbar's icons.
const ICON: f32 = 14.0;
/// A capsule's control is at least this wide, its icon in the middle.
const ITEM_W: f32 = 32.0;
/// The tabs' and the find bar's room to the window's sides: the capsules'
/// at the toolbar's right end.
pub const SIDE: f32 = 14.0;
/// Between the toolbar's capsules, and the find bar's.
pub const GAP: f32 = 8.0;
/// Where the more menu ends, from the window's right edge: before the `⌄`.
pub const MORE_X: f32 = SIDE + lume_ui::framed::WINDOW_MENU_W + unified::SPACING;
/// Where the list of recent documents ends: under the open button.
pub const OPEN_X: f32 = MORE_X + 2.0 * (ITEM_W + 2.0 * glass::CAPSULE_PAD + unified::SPACING);
pub const FOOTER_H: f32 = 28.0;

pub fn capsule_look(look: &Look) -> glass::Look {
    glass::Look::new(look.dark, glass::Material::default()).lensed()
}

/// A plate of `ink` sunken in the surface: the tabs' track, a field.
pub fn sunken<'a, M: 'a>(content: impl Into<Element<'a, M>>, look: &Look, radius: f32) -> Element<'a, M> {
    let none = iced::Shadow::default();
    let clear = Color::TRANSPARENT;
    let plate = Relief {
        fill: [look.ink(0.065); 3],
        mid: 0.5,
        ring: clear,
        top: clear,
        bottom: clear,
        wire: clear,
        shadows: [none, none],
        lens: Some(Lens::sunken(if look.dark { 1.0 } else { 0.0 })),
    };
    relief(content, plate, radius).into()
}

/// `content`, a field with a text input in it, ringed in `color` while the
/// input has the keyboard.
pub fn ringed<'a, M: 'a>(content: impl Into<Element<'a, M>>, radius: f32, width: f32, color: Color) -> Element<'a, M> {
    Element::new(Ringed { content: content.into(), ring: Border { radius: radius.into(), width, color } })
}

struct Ringed<'a, M> {
    content: Element<'a, M>,
    ring: Border,
}

/// Whether a text input anywhere in `tree` has the keyboard.
fn typing(tree: &Tree) -> bool {
    use cosmic::widget::text_input::State;
    (tree.tag == tree::Tag::of::<State>() && tree.state.downcast_ref::<State>().is_focused())
        || tree.children.iter().any(typing)
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Ringed<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &iced::Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.content
            .as_widget_mut()
            .update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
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
        use renderer::Renderer as _;
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        if typing(tree) {
            renderer.fill_quad(
                renderer::Quad { bounds: layout.bounds(), border: self.ring, ..Default::default() },
                Color::TRANSPARENT,
            );
        }
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: iced::Vector,
    ) -> Option<overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// What the window has to say of the document, over the text: a plate from
/// side to side, with its buttons at the right.
pub fn notice<'a, M: Clone + 'static>(
    what: impl Into<std::borrow::Cow<'a, str>> + 'a,
    buttons: Vec<(&'a str, M)>,
    look: &Look,
) -> Element<'a, M> {
    if let Some(p) = &look.nevoa {
        return crate::nevoa::notice(what.into(), buttons, p);
    }
    notice_with(what, buttons, Vec::new(), look)
}

/// The same, asking before something is lost: `stay`, which has the keyboard
/// from the start, `elsewhere` if there is something to save, and the button
/// that loses it, red and the last one.
pub fn asks_to_lose<'a, M: Clone + 'static>(
    what: impl Into<std::borrow::Cow<'a, str>> + 'a,
    stay: Option<(widget::Id, M)>,
    elsewhere: Option<M>,
    (label, loses): (&'a str, M),
    look: &Look,
) -> Element<'a, M> {
    if let Some(p) = &look.nevoa {
        return crate::nevoa::asks_to_lose(what.into(), stay, elsewhere, (label, loses), p);
    }
    let mut buttons: Vec<Element<'a, M>> = Vec::with_capacity(3);
    buttons.extend(stay.map(|(id, m)| widget::button::standard("Cancel").id(id).on_press(m).into()));
    buttons.extend(elsewhere.map(|m| widget::button::standard("Save As…").on_press(m).into()));
    buttons.push(widget::button::destructive(label).on_press(loses).into());
    notice_with(what, Vec::new(), buttons, look)
}

fn notice_with<'a, M: Clone + 'a>(
    what: impl Into<std::borrow::Cow<'a, str>> + 'a,
    buttons: Vec<(&'a str, M)>,
    others: Vec<Element<'a, M>>,
    look: &Look,
) -> Element<'a, M> {
    let cap = capsule_look(look);
    let glyph = symbol(sym::EXCLAMATIONMARK_TRIANGLE, ICON, Weight::Medium).class(cosmic::style::Text::Color(look.subtle));
    let what = text::body(what).class(cosmic::style::Text::Color(look.fg)).width(Length::Fill);
    let mut row = widget::row::with_children(vec![glyph.into(), what.into()]).spacing(GAP).align_y(Alignment::Center);
    for (label, press) in buttons {
        let label = widget::container(text::body(label).wrapping(Wrapping::None)).padding([0.0, 10.0]);
        row = row.push(glass::capsule(glass::button(label, Some(press), cap), cap));
    }
    let row = others.into_iter().fold(row, |row, button| row.push(button));
    let plate = sunken(widget::container(row).padding([6.0, 8.0, 6.0, 14.0]), look, 14.0);
    widget::container(plate).padding([0.0, SIDE, 6.0, SIDE]).into()
}

/// A capsule's icon control, called `name`.
pub fn icon_button<'a, M: Clone + 'a>(icon: Symbol, name: &'static str, on: bool, press: Option<M>, look: &glass::Look) -> Element<'a, M> {
    let mut glyph = symbol(icon, ICON, Weight::Medium);
    if press.is_none() {
        glyph = glyph.class(cosmic::style::Text::Color(Color { a: 0.35, ..look.fg }));
    }
    let glyph = widget::container(glyph).center_x(ITEM_W - 2.0 * lume_ui::tokens::glass::ITEM_PAD_X);
    told::called(name, glass::toggle_button(glyph, on, press, *look))
}

/// A text control of a group, sharing its width with the others.
pub fn text_item<'a, M: Clone + 'a>(label: &'a str, press: Option<M>, look: &glass::Look) -> Element<'a, M> {
    let mut label = text::body(label).wrapping(Wrapping::None);
    if press.is_none() {
        label = label.class(cosmic::style::Text::Color(Color { a: 0.35, ..look.fg }));
    }
    let item = glass::button(widget::container(label).padding([0.0, 6.0]), press, *look);
    widget::container(item).center_x(Length::Fill).into()
}

/// A text control in a capsule of its own, as wide as its row leaves it.
pub fn text_button<'a, M: Clone + 'a>(label: &'a str, press: Option<M>, look: &glass::Look) -> Element<'a, M> {
    widget::container(glass::capsule(text_item(label, press, look), *look)).width(Length::Fill).into()
}

fn one_line<'a>(content: &'a str, style: Style, bold: bool, color: Color) -> text::Text<'a> {
    let t = if bold { text::emphasized(content, style) } else { text::text(content, style) };
    t.wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(color))
}

impl App {
    /// `beside`: how much of the lights' room the sidebar takes.
    pub(crate) fn toolbar(&self, look: &Look, beside: f32) -> Element<'_, Message> {
        let doc = self.doc();
        let cap = capsule_look(look);
        let menu = self.menu || self.popup_is(|k| *k == crate::popup::Kind::Main);
        let mut name = widget::row::with_capacity(2)
            .push(one_line(&doc.title, Style::Headline, true, look.fg))
            .align_y(Alignment::Center);
        if doc.dirty {
            name = name.push(one_line(" — Edited", Style::Body, false, look.subtle));
        }
        let mut heading = widget::column::with_capacity(2).push(name).width(Length::Fill);
        if !doc.folder.is_empty() {
            heading = heading.push(one_line(&doc.folder, Style::Subheadline, false, look.subtle));
        }
        let row = widget::row::with_children(vec![
            glass::capsule(
                icon_button(
                    sym::SIDEBAR_LEFT,
                    "Sidebar",
                    false,
                    Some(Message::Sidebar(crate::sidebar::Message::Toggle)),
                    &cap,
                ),
                cap,
            )
            .into(),
            heading.into(),
            glass::group(
                vec![
                    icon_button(sym::PLUS, "New Tab", false, Some(Message::NewTab), &cap),
                    icon_button(
                        sym::FOLDER,
                        "Open",
                        self.recent.is_open(),
                        Some(Message::Recent(crate::recent::Message::Toggle)),
                        &cap,
                    ),
                    icon_button(sym::SQUARE_AND_ARROW_DOWN, "Save", false, Some(Message::Save), &cap),
                ],
                cap,
            )
            .into(),
            glass::capsule(
                icon_button(sym::MAGNIFYINGGLASS, "Find", self.find.is_open(), Some(Message::FindToggle), &cap),
                cap,
            )
            .into(),
            glass::capsule(icon_button(sym::ELLIPSIS, "More", menu, Some(Message::MenuToggle), &cap), cap).into(),
            lume_ui::lights::window_menu_button(look.dark, Message::WindowMenu),
        ])
        .spacing(unified::SPACING)
        .height(Length::Fill)
        .align_y(Alignment::Center);
        let strip = widget::container(row)
            .width(Length::Fill)
            .height(unified::STRIP_H)
            .padding(Padding { left: (unified::LIGHTS_W + 4.0 - beside).max(SIDE), right: SIDE, ..Padding::ZERO });
        lume_ui::unified::strip(strip, Message::Drag, Message::ToggleMaximize)
    }

    /// The window's lights, over its corner whatever is under them.
    pub(crate) fn lights(&self, look: &Look) -> Element<'_, Message> {
        let lights = lume_ui::lights::view(self.lights, look.dark, Message::Lights);
        widget::container(lights)
            .height(unified::STRIP_H)
            .align_y(Alignment::Center)
            .padding(Padding { left: lume_ui::lights::LEFT, ..Padding::ZERO })
            .into()
    }

    /// The tabs, when there is more than one.
    pub(crate) fn tabs(&self, look: &Look, now: Instant) -> Element<'_, Message> {
        if let Some(p) = &look.nevoa {
            return self.nevoa_tabs(p, now);
        }
        let n = self.docs.len();
        let (left, right) = self.tab_motion.edges(now);
        let part = |units: f32| (units.max(0.0) * 1000.0).round() as u16;
        // Portions of a thousand a tab, 60 of them at most.
        let units = n.min(60) as f32;
        let (left, right) = (left.clamp(0.0, units - 1.0), right.clamp(1.0, units));
        let mut chip = capsule_look(look);
        chip.shadow.a *= lume_ui::tokens::TAB_GLASS_SHADOW;
        if look.dark {
            chip.fill = lume_ui::palette::over(chip.fill, Color::WHITE, 0.08);
        }
        let chip_h = TAB_H - 2.0 * TAB_INSET;
        let gap = |units: f32| -> Option<Element<'_, Message>> {
            (part(units) > 0).then(|| widget::Space::new().width(Length::FillPortion(part(units))).into())
        };
        let mut plate: Vec<Element<'_, Message>> = Vec::with_capacity(3);
        plate.extend(gap(left));
        plate.push(
            widget::container(
                glass::capsule(widget::Space::new().width(Length::Fill).height(chip_h), chip).height(chip_h).padding(0.0),
            )
            .width(Length::FillPortion(part(right - left).max(1)))
            .into(),
        );
        plate.extend(gap(units - right));
        let tabs: Vec<Element<'_, Message>> = self
            .docs
            .iter()
            .enumerate()
            // A hairline between two tabs, none beside the current one.
            .map(|(i, doc)| {
                let line = i > 0 && i != self.active && i - 1 != self.active;
                tab(i, doc, i == self.active, self.tab_motion.name(i, now), line, look)
            })
            .collect();
        let track = iced::widget::Stack::with_children(vec![
            widget::row::with_children(plate).width(Length::Fill).into(),
            widget::row::with_children(tabs).width(Length::Fill).into(),
        ])
        .width(Length::Fill)
        .height(chip_h);
        let track = widget::container(track).padding(TAB_INSET).width(Length::Fill).height(TAB_H);
        widget::container(sunken(track, look, TAB_H / 2.0))
            .padding(Padding { top: 1.0, right: SIDE, bottom: 7.0, left: SIDE })
            .width(Length::Fill)
            .into()
    }

    pub(crate) fn footer(&self, look: &Look, now: Instant) -> Element<'_, Message> {
        let doc = self.doc();
        let subtle = look.subtle;
        if let Some(p) = &look.nevoa {
            return self.nevoa_footer(Element::new(Position { doc, color: subtle }), p, now);
        }
        let part = |label| Element::from(one_line(label, Style::Subheadline, false, subtle).width(Length::Shrink));
        let row = widget::row::with_children(vec![
            Element::new(Position { doc, color: look.subtle }),
            part(&doc.language),
            part("UTF-8"),
            part(doc.line_ending),
        ])
        .spacing(16)
        .height(Length::Fill)
        .align_y(Alignment::Center);
        widget::container(row)
            .width(Length::Fill)
            .height(FOOTER_H)
            .padding(Padding { top: 0.0, right: SIDE + 3.0, bottom: 3.0, left: SIDE + 2.0 })
            .into()
    }
}

/// A tab: its name in the middle; at the left end the dot of an unsaved
/// document, which gives way to the close button under the pointer.
fn tab<'a>(i: usize, doc: &'a crate::doc::Doc, active: bool, glow: f32, line: bool, look: &Look) -> Element<'a, Message> {
    const SLOT: f32 = 20.0;
    let h = TAB_H - 2.0 * TAB_INSET;
    let ink = *look;
    let color = lume_ui::palette::over(look.subtle, look.fg, glow.clamp(0.0, 1.0));
    let name = one_line(&doc.title, Style::Subheadline, active, color).width(Length::Fill).align_x(Alignment::Center);
    let mark = if doc.dirty { dot(look.subtle) } else { widget::Space::new().into() };
    let slot = |content: Element<'a, Message>| -> Element<'a, Message> {
        widget::container(content).width(SLOT).height(h).align_x(Alignment::Center).align_y(Alignment::Center).into()
    };
    let plate = move |bg: f32| {
        let mut s = widget::button::Style::new();
        s.background = (bg > 0.0).then(|| Background::Color(Color { a: bg, ..ink.fg }));
        s.border_radius = (h / 2.0).into();
        s.text_color = Some(color);
        s
    };
    let hover = if active { 0.0 } else { 0.05 };
    let face = widget::row::with_children(vec![slot(mark), name.into(), widget::Space::new().width(SLOT).into()])
        .padding([0, 2])
        .height(h)
        .align_y(Alignment::Center);
    let pill = widget::button::custom(face)
        .width(Length::Fill)
        .height(h)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| plate(0.0)),
            disabled: Box::new(move |_| plate(0.0)),
            hovered: Box::new(move |_, _| plate(hover)),
            pressed: Box::new(move |_, _| plate(hover * 2.0)),
        })
        .on_press(Message::TabActivate(i));
    let pill = told::chosen(active, pill);
    // Over the dot, on the plate the pointer is on: opaque, so it hides it.
    let under = if active {
        let cap = capsule_look(look);
        if look.dark { lume_ui::palette::over(cap.fill, Color::WHITE, 0.08) } else { cap.fill }
    } else {
        lume_ui::palette::over(look.ink(0.065), look.fg, hover)
    };
    let close_style = move |a: f32| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(lume_ui::palette::over(under, ink.fg, a)));
        s.border_radius = 8.0.into();
        s.text_color = Some(ink.subtle);
        s
    };
    let close = widget::button::custom(
        widget::container(symbol(sym::XMARK, 8.5, Weight::Bold)).center_x(Length::Fill).center_y(Length::Fill),
    )
    .width(16)
    .height(16)
    .padding(0)
    .class(cosmic::style::Button::Custom {
        active: Box::new(move |_, _| close_style(0.0)),
        disabled: Box::new(move |_| close_style(0.0)),
        hovered: Box::new(move |_, _| close_style(0.12)),
        pressed: Box::new(move |_, _| close_style(0.2)),
    })
    .on_press(Message::TabClose(i));
    let close: Element<'a, Message> = told::called_by(|| format!("Close {}", doc.title), close);
    let over = widget::row::with_children(vec![slot(close)]).padding([0, 2]).height(h);
    let body = iced::widget::hover(pill, over);
    let hairline = widget::container(widget::Space::new().width(1).height(h - 12.0)).class(cosmic::style::Container::Custom(
        Box::new(move |_| iced::widget::container::Style {
            background: line.then(|| Background::Color(Color { a: 0.14, ..ink.fg })),
            ..Default::default()
        }),
    ));
    iced::widget::Stack::with_children(vec![
        body,
        widget::container(hairline).height(h).align_y(Alignment::Center).into(),
    ])
    .width(Length::FillPortion(1000))
    .height(h)
    .into()
}

fn dot<'a>(color: Color) -> Element<'a, Message> {
    widget::container(widget::Space::new().width(6).height(6))
        .class(cosmic::style::Container::Custom(Box::new(move |_| iced::widget::container::Style {
            background: Some(Background::Color(color)),
            border: Border { radius: 3.0.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// "Ln 13, Col 47", read from the editor as it is drawn: moving the caret
/// redraws the window but tells the app nothing.
struct Position<'a> {
    doc: &'a crate::doc::Doc,
    color: Color,
}

impl Position<'_> {
    fn said(&self) -> String {
        let (line, column) = self.doc.position();
        format!("Ln {line}, Col {column}")
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Position<'_> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.resolve(Length::Fill, Length::Fill, Size::ZERO))
    }

    /// Words, as any other of the footer's.
    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, _: &Tree, _: mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        use cosmic::iced_accessibility::accesskit::{Node, Rect, Role};
        let b = layout.bounds();
        let mut node = Node::new(Role::Label);
        node.set_value(self.said());
        node.set_bounds(Rect::new(f64::from(b.x), f64::from(b.y), f64::from(b.x + b.width), f64::from(b.y + b.height)));
        cosmic::iced_accessibility::A11yTree::leaf(node, widget::Id::new("the caret's place"))
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, _: Layout<'_>, _: &Tree, _: &mut Vec<cosmic::iced_accessibility::Over>) {}

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use iced::advanced::text::{self as core, Renderer as _};
        let bounds = layout.bounds();
        let Some(seen) = bounds.intersection(viewport) else { return };
        renderer.fill_text(
            core::Text {
                content: self.said(),
                // On one line however narrow it is: what is past its room is cut.
                bounds: Size::new(bounds.width.max(1000.0), bounds.height),
                size: iced::Pixels(Style::Subheadline.size()),
                line_height: core::LineHeight::default(),
                font: cosmic::font::default(),
                align_x: core::Alignment::Left,
                align_y: iced::alignment::Vertical::Center,
                shaping: core::Shaping::Basic,
                wrapping: Wrapping::None,
                ellipsize: Ellipsize::None,
            },
            iced::Point::new(bounds.x, bounds.center_y()),
            self.color,
            seen,
        );
    }
}

/// How long the find bar takes to come down or go up.
const SLIDE: Duration = Duration::from_millis(200);

/// A height going to where it is asked to, from where it is: a turn midway
/// neither jumps nor starts over. It slows down to a stop, never past it.
#[derive(Clone, Copy, Debug)]
pub struct Slide {
    from: f32,
    to: f32,
    start: Option<Instant>,
}

impl Slide {
    pub const fn at(value: f32) -> Slide {
        Slide { from: value, to: value, start: None }
    }

    /// On its way since `now`, whatever the animations are set to.
    #[cfg(test)]
    pub fn going(from: f32, to: f32, now: Instant) -> Slide {
        Slide { from, to, start: Some(now) }
    }

    pub fn go(&mut self, to: f32, now: Instant) {
        if to == self.to {
            return;
        }
        *self = if lume_ui::anim::shell_animations() {
            Slide { from: self.value(now), to, start: Some(now) }
        } else {
            Slide::at(to)
        };
    }

    pub fn value(&self, now: Instant) -> f32 {
        let Some(start) = self.start else { return self.to };
        let t = (now.saturating_duration_since(start).as_secs_f32() / SLIDE.as_secs_f32()).min(1.0);
        self.from + (self.to - self.from) * lume_ui::anim::ease::out_cubic(t)
    }

    pub fn running(&self, now: Instant) -> bool {
        self.start.is_some_and(|start| now.saturating_duration_since(start) < SLIDE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slide_turned_midway_goes_on_from_there_and_never_past() {
        let t0 = Instant::now();
        let mut s = Slide { from: 0.0, to: 40.0, start: Some(t0) };
        let mid = t0 + SLIDE / 2;
        let half = s.value(mid);
        assert!(half > 20.0 && half < 40.0);
        s = Slide { from: s.value(mid), to: 0.0, start: Some(mid) };
        assert_eq!(s.value(mid), half);
        for i in 0..=20 {
            let v = s.value(mid + SLIDE * i / 20);
            assert!((0.0..=half).contains(&v));
        }
        assert_eq!(s.value(mid + SLIDE), 0.0);
        assert!(!s.running(mid + SLIDE));
    }
}
