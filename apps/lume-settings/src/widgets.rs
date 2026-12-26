//! The Settings pieces every page uses, measured on the QML ones
//! (SettingsCard, SettingsPageColumn, the rows of the pages): group titles,
//! cards with hairlines between rows, one- and two-line rows, switches,
//! value rows, buttons. Sizes are the QML's pixel sizes (explicit sizes are
//! not touched by libcosmic's text scale).

use std::borrow::Cow;

use cosmic::Element;
use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer;
use cosmic::iced::advanced::widget::{Tree, Widget};
use cosmic::iced::alignment::{Horizontal, Vertical};
use cosmic::iced::font::Weight;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Rectangle, Size};
use cosmic::widget;

use lume_ui::relief::{Relief, relief};
use lume_ui::shell::button::{Kind, Size as ButtonSize, button};
use lume_ui::shell::dialog::{Dialog, dialog, scrim};
use lume_ui::shell::focus;
use lume_ui::text::Style;
use lume_ui::{told, tokens};

use crate::look::Look;

/// Whether this is the new look. The pages ask here and nowhere else, and only
/// for what changes place or form: a colour or a measure is a token's.
pub fn nevoa() -> bool {
    tokens::now().nevoa()
}

/// The measures of groups and rows that change with the look.
struct Form {
    title_top: f32,
    /// What a row keeps clear at its top and bottom; its words, more (`words`).
    row_pad: f32,
    /// Between a row's text and its control.
    row_gap: f32,
    /// Between a row's title and its subtitle.
    lines_gap: f32,
    slider_w: f32,
    /// What a slider's number has, so the sliders of a card end together.
    number_w: f32,
}

impl Form {
    fn now() -> Form {
        if nevoa() {
            let t = &tokens::now().group;
            Form { title_top: t.title_pad[0], row_pad: t.control_pad, row_gap: t.row_gap, lines_gap: t.detail_gap, slider_w: 210.0, number_w: 60.0 }
        } else {
            Form { title_top: TITLE_TOP, row_pad: ROW_PAD, row_gap: 14.0, lines_gap: 2.0, slider_w: SLIDER_COMPACT_W, number_w: 46.0 }
        }
    }
}

/// A row's own top and bottom padding, for the rows a page lays out itself.
#[allow(dead_code)] // for the pages still to be moved to the new look
pub fn row_pad() -> f32 {
    Form::now().row_pad
}

/// Beside what a row has, inside its padding: it holds the row at its least
/// height. Of no width said as such: a row drops a child that is 0 wide, and
/// so today's rows are as tall as what is in them.
pub fn row_strut<'a, M: 'a>() -> Element<'a, M> {
    let strut = widget::Space::new();
    if nevoa() {
        let t = &tokens::now().group;
        return strut.width(Length::Shrink).height((t.row_min_h - 2.0 * t.control_pad).max(0.0)).into();
    }
    strut.width(0).height(ROW_MIN_H - 2.0 * ROW_PAD).into()
}

/// Card radius.
pub const RADIUS_GROUP: f32 = tokens::RADIUS_GROUP;
/// Canonical toolbar height: sidebar search, page search fields, page-level
/// segmented tabs, and primary toolbar buttons are all as tall as a control.
pub const TOOLBAR_H: f32 = tokens::control::HEIGHT;
/// Canonical card-row control height: buttons, text inputs, selects, and
/// steppers share the exact same height as toolbar controls.
pub const ROW_CTL_H: f32 = tokens::control::HEIGHT;
/// Canonical toolbar corner radius (sidebar search, page search fields,
/// toolbar buttons, and segmented control tracks).
pub const RADIUS_TOOLBAR: f32 = tokens::control::RADIUS;
/// Clean alias kept for existing callers referencing toolbar squircle radius.
#[allow(dead_code)]
pub const RADIUS_SQUIRCLE: f32 = RADIUS_TOOLBAR;
/// Canonical active pill radius inside a segmented control (`RADIUS_TOOLBAR - 2.5`).
pub const RADIUS_SEGMENT_PILL: f32 = 6.5;
/// Canonical card-row control radius (buttons, steppers, text fields — matches `RADIUS_TOOLBAR`).
pub const RADIUS_ROW_CTL: f32 = tokens::control::RADIUS;
/// Clean alias kept for existing callers referencing row control radius.
pub const RADIUS_CTL: f32 = RADIUS_ROW_CTL;
/// Clean alias kept for existing callers referencing row button height.
pub const BUTTON_H: f32 = ROW_CTL_H;
const BUTTON_PAD_X: f32 = 12.0;

/// Canonical typography tokens re-exported from `lume_ui::text` (single source
/// of truth across every LumeOS desktop app, scaled live by `lume_ui::text::scale()`).
pub const FONT_GROUP: f32 = lume_ui::text::SIZE_GROUP;
pub const FONT_SUB: f32 = lume_ui::text::SIZE_SUB;
pub const FONT_CTL: f32 = lume_ui::text::SIZE_CTL;
pub const FONT_ROW: f32 = lume_ui::text::SIZE_ROW;
pub const FONT_COMPACT: f32 = lume_ui::text::SIZE_COMPACT;
pub const WEIGHT_TITLE: Weight = lume_ui::text::WEIGHT_TITLE;
pub const WEIGHT_ROW: Weight = lume_ui::text::WEIGHT_ROW;
pub const WEIGHT_BODY: Weight = lume_ui::text::WEIGHT_BODY;
/// List rows and their hover.
pub const RADIUS_ROW: f32 = tokens::RADIUS_SELECTION;
/// A row's own top/bottom padding inside a card, today; [`row_pad`] follows the look.
pub const ROW_PAD: f32 = 10.0;
/// Minimum height of a card row.
pub const ROW_MIN_H: f32 = 46.0;
/// Card padding left/right.
const CARD_PAD_H: f32 = 15.0;

/// What a card keeps clear at the sides of its rows.
pub fn card_pad_h() -> f32 {
    if nevoa() { tokens::now().group.row_pad[1] } else { CARD_PAD_H }
}

/// Extra vertical padding inside a card.
pub const CARD_PAD_V: f32 = 0.0;
/// Space between the blocks of a page (settings-lume.html `.s-page-col`).
pub const PAGE_SPACING: f32 = 18.0;
/// Section header (settings-lume.html `.s-group-label`): 11 px uppercase subtle.
const TITLE_TOP: f32 = 2.0;
const TITLE_X: f32 = 6.0;
const TITLE_GAP: f32 = 6.0;
/// The page column's widest (settings-lume.html `.s-page-col { max-width: 650px }`).
pub const PAGE_MAX_W: f32 = 650.0;

pub fn font(weight: Weight) -> cosmic::iced::Font {
    cosmic::iced::Font { weight, ..cosmic::font::default() }
}

/// The height Qt gives a line of Adwaita Sans at `px`: its ascent and
/// descent (1984 and 494 of 2048 units), each rounded. iced's default 1.3
/// made every line 1-2 px taller than the QML's, which added up down a
/// page.
pub fn line_px(px: f32) -> f32 {
    (px * 1984.0 / 2048.0).round() + (px * 494.0 / 2048.0).round()
}

/// Scale a logical font size (defined at the 13 px baseline) by the live
/// global UI text scale (`lume_ui::text::scale()`).
pub fn scaled_px(px: f32) -> f32 {
    px * lume_ui::text::scale()
}

/// The size of what is in a fixed-width letter, an address: in the new look it
/// follows the size the user picked, as the words beside it.
pub fn code_px(px: f32) -> f32 {
    if nevoa() { scaled_px(px) } else { px }
}

/// Text at `px` (logical pixels at the 13 px baseline, scaled by
/// `lume_ui::text::scale()`), in `color`, with `weight`.
pub fn text<'a, M: 'a>(s: impl Into<Cow<'a, str>> + 'a, px: f32, color: Color, weight: Weight) -> widget::Text<'a, cosmic::Theme> {
    let scaled = scaled_px(px);
    widget::text(s)
        .size(scaled)
        .line_height(cosmic::iced::widget::text::LineHeight::Absolute(line_px(scaled).into()))
        .font(font(weight))
        .class(cosmic::style::Text::Color(color))
}

/// Text in a style of the tokens, at its regular weight or its emphasized one.
pub fn styled<'a, M: 'a>(
    s: impl Into<Cow<'a, str>> + 'a,
    style: lume_ui::text::Style,
    emphasized: bool,
    color: Color,
) -> widget::Text<'a, cosmic::Theme> {
    let weight = if emphasized { style.emphasized_weight() } else { style.weight() };
    text::<M>(s, style.token(tokens::now()).size, color, weight)
}

/// A one-line label that never wraps.
pub fn label<'a, M: 'a>(s: impl Into<Cow<'a, str>> + 'a, px: f32, color: Color) -> Element<'a, M> {
    text::<M>(s, px, color, Weight::Normal).wrapping(Wrapping::None).into()
}

pub fn plain<'a, M: 'a>(content: impl Into<Element<'a, M>>, bg: Color, border: Border) -> widget::Container<'a, M, cosmic::Theme> {
    widget::container(content).class(cosmic::style::Container::Custom(Box::new(move |_| {
        cosmic::iced::widget::container::Style {
            background: Some(Background::Color(bg)),
            border,
            ..Default::default()
        }
    })))
}

/// A filled rectangle (dividers, plates).
pub fn fill<'a, M: 'a>(color: Color, w: impl Into<Length>, h: impl Into<Length>) -> Element<'a, M> {
    plain(widget::Space::new(), color, Border::default()).width(w).height(h).into()
}

/// A section title ("System", "Hardware"): 13/700, TITLE_X in from the
/// card, TITLE_TOP over the page's gap.
pub fn group_title<'a, M: 'a>(title: &'a str, look: &Look) -> Element<'a, M> {
    group_title_owned(title.to_string(), look)
}

/// Logical height of [`group_title`] / [`group_title_owned`] at the current text scale.
pub fn group_title_height() -> f32 {
    Form::now().title_top + line_px(scaled_px(FONT_GROUP))
}

/// `head`, and `tail` right after it: the tail is whole, and it is the head
/// that gives way when both do not fit. (In a row it is the last ones that do.)
/// For what is only seen: neither gets events.
pub fn head_and_tail<'a, M: 'a>(head: impl Into<Element<'a, M>>, tail: impl Into<Element<'a, M>>, gap: f32) -> Element<'a, M> {
    Element::new(HeadAndTail { parts: [head.into(), tail.into()], gap })
}

struct HeadAndTail<'a, M> {
    parts: [Element<'a, M>; 2],
    gap: f32,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for HeadAndTail<'a, M> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.parts);
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let [head, tail] = &mut self.parts;
        let max = limits.max();
        let tail = tail.as_widget_mut().layout(&mut tree.children[1], renderer, &layout::Limits::new(Size::ZERO, max));
        let left = Size::new((max.width - tail.size().width - self.gap).max(0.0), max.height);
        let head = head.as_widget_mut().layout(&mut tree.children[0], renderer, &layout::Limits::new(Size::ZERO, left));
        let (h, t) = (head.size(), tail.size());
        let height = h.height.max(t.height);
        layout::Node::with_children(
            Size::new(h.width + self.gap + t.width, height),
            vec![
                head.move_to((0.0, (height - h.height) / 2.0)),
                tail.move_to((h.width + self.gap, (height - t.height) / 2.0)),
            ],
        )
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let parts = self.parts.iter().zip(&tree.children).zip(layout.children());
        cosmic::iced_accessibility::A11yTree::join(parts.map(|((part, tree), layout)| part.as_widget().a11y_nodes(layout, tree, cursor)))
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let parts = self.parts.iter().zip(&tree.children).zip(layout.children());
        parts.for_each(|((part, tree), layout)| part.as_widget().a11y_covers(layout, tree, out));
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        for ((part, tree), layout) in self.parts.iter().zip(&tree.children).zip(layout.children()) {
            part.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        for ((part, tree), layout) in self.parts.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            part.as_widget_mut().operate(tree, layout, renderer, operation);
        }
    }
}

/// How far around what is chosen its ring is.
const CHOSEN_GAP: f32 = 2.0;
/// The room that ring needs around it.
pub const CHOSEN_ROOM: f32 = CHOSEN_GAP + 2.5;

/// The colour of the ring around what is chosen: the accent, or as near to it
/// as is seen (3:1) on the page and on a card, whatever the user picked.
pub fn chosen_ink(look: &Look) -> Color {
    look.palette.on_row(look.accent, lume_ui::palette::SEEN)
}

/// `content`, of corners `radius`, with the accent's ring around it when it is
/// the one chosen. The ring takes no room: [`CHOSEN_ROOM`] is the page's to leave.
pub fn chosen<'a, M: 'a>(content: impl Into<Element<'a, M>>, on: bool, radius: f32, look: &Look) -> Element<'a, M> {
    let ring = if on { chosen_ink(look) } else { Color::TRANSPARENT };
    let radius = radius + CHOSEN_ROOM;
    let mark = plain(
        widget::Space::new(),
        Color::TRANSPARENT,
        Border { radius: radius.into(), width: if on { CHOSEN_ROOM - CHOSEN_GAP } else { 0.0 }, color: ring },
    )
    .width(Length::Fill)
    .height(Length::Fill);
    Element::new(Around { content: content.into(), mark: mark.into() })
}

/// `mark` [`CHOSEN_ROOM`] around `content`, under it; the events are the content's.
struct Around<'a, M> {
    content: Element<'a, M>,
    mark: Element<'a, M>,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for Around<'a, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content), Tree::new(&self.mark)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut [&mut self.content, &mut self.mark]);
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let content = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        let size = content.size();
        let around = Size::new(size.width + 2.0 * CHOSEN_ROOM, size.height + 2.0 * CHOSEN_ROOM);
        let mark = self.mark.as_widget_mut().layout(&mut tree.children[1], renderer, &layout::Limits::new(around, around));
        layout::Node::with_children(size, vec![content, mark.move_to((-CHOSEN_ROOM, -CHOSEN_ROOM))])
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let parts = [&self.content, &self.mark].into_iter().zip(&tree.children).zip(layout.children());
        cosmic::iced_accessibility::A11yTree::join(parts.map(|((part, tree), layout)| part.as_widget().a11y_nodes(layout, tree, cursor)))
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let parts = [&self.content, &self.mark].into_iter().zip(&tree.children).zip(layout.children());
        parts.for_each(|((part, tree), layout)| part.as_widget().a11y_covers(layout, tree, out));
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let mut at = layout.children();
        let (Some(content), Some(mark)) = (at.next(), at.next()) else { return };
        self.mark.as_widget().draw(&tree.children[1], renderer, theme, style, mark, cursor, viewport);
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, content, cursor, viewport);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        if let Some(content) = layout.children().next() {
            self.content.as_widget_mut().operate(&mut tree.children[0], content, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        if let Some(content) = layout.children().next() {
            self.content.as_widget_mut().update(&mut tree.children[0], event, content, cursor, renderer, clipboard, shell, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        layout.children().next().map_or_else(Default::default, |content| {
            self.content.as_widget().mouse_interaction(&tree.children[0], content, cursor, viewport, renderer)
        })
    }
}

/// Words that are others in the new look.
pub fn said(today: &'static str, new: &'static str) -> &'static str {
    if nevoa() { new } else { today }
}

/// The title's text: as it is written in the new look, in capitals today.
fn title_text<'a, M: 'a>(title: String, look: &Look) -> widget::Text<'a, cosmic::Theme> {
    let title = if nevoa() { title } else { title.to_uppercase() };
    text::<M>(title, FONT_GROUP, look.fg_subtle, Weight::Semibold)
}

/// `group_title` for a title made at run time (LumeOS `.s-group-label`: 11 px semibold uppercase).
pub fn group_title_owned<'a, M: 'a>(title: String, look: &Look) -> Element<'a, M> {
    widget::container(title_text::<M>(title, look))
        .padding(Padding { top: Form::now().title_top, left: TITLE_X, right: 0.0, bottom: 0.0 })
        .into()
}

/// A title and the card under it, TITLE_GAP apart.
pub fn group<'a, M: 'a>(title: &'a str, card: Element<'a, M>, look: &Look) -> Element<'a, M> {
    group_gap(title, card, TITLE_GAP, look)
}

/// `group` with another title-to-card gap. The pages' QML gaps (8, 10)
/// give way to the Tahoe's one.
pub fn group_gap<'a, M: 'a>(title: &'a str, card: Element<'a, M>, _gap: f32, look: &Look) -> Element<'a, M> {
    widget::column::with_children(vec![group_title(title, look), card]).spacing(TITLE_GAP).width(Length::Fill).into()
}

/// `group`, or `group_flush` when it is the page's first block (`first`).
pub fn group_at<'a, M: 'a>(first: bool, title: &'a str, card: Element<'a, M>, look: &Look) -> Element<'a, M> {
    if first { group_flush(title, card, look) } else { group(title, card, look) }
}

/// `group` for the first block of a page (no room over the title).
pub fn group_flush<'a, M: 'a>(title: &'a str, card: Element<'a, M>, look: &Look) -> Element<'a, M> {
    let title = widget::container(title_text::<M>(title.to_string(), look))
        .padding(Padding { left: TITLE_X, ..Padding::ZERO });
    widget::column::with_children(vec![title.into(), card]).spacing(TITLE_GAP).width(Length::Fill).into()
}

/// A Tahoe card of rows: each at least ROW_MIN_H, content centered, a
/// 1 px divider between them.
pub fn card<'a, M: 'a>(rows: Vec<Element<'a, M>>, look: &Look) -> Element<'a, M> {
    let n = rows.len();
    let row_pad = Form::now().row_pad;
    let mut col = widget::column::with_capacity(n * 2);
    for (i, r) in rows.into_iter().enumerate() {
        let r = widget::row::with_children(vec![row_strut(), widget::container(r).width(Length::Fill).into()])
            .align_y(Alignment::Center);
        // In the new look the line over a row is of its height.
        let top = if nevoa() && i > 0 { row_pad - 1.0 } else { row_pad };
        col = col.push(widget::container(r).padding(Padding { top, bottom: row_pad, ..Padding::ZERO }).width(Length::Fill));
        if i + 1 < n {
            col = col.push(fill(look.row_divider, Length::Fill, 1));
        }
    }
    card_raw(col, look)
}

/// The card look around any content (padded like a SettingsCard).
pub fn card_raw<'a, M: 'a>(content: impl Into<Element<'a, M>>, look: &Look) -> Element<'a, M> {
    card_flush(widget::container(content).padding([CARD_PAD_V, card_pad_h()]).width(Length::Fill), look)
}

/// The plate of `shell::group`, for the cards whose rows a page lays out.
fn group_plate(look: &Look) -> Relief {
    let (set, p) = (tokens::now(), look.palette.on_card());
    let (t, c) = (&set.sheet, &p.sheet);
    let shadow = |y: f32, blur: f32, color: Color| cosmic::iced::Shadow { color, offset: cosmic::iced::Vector::new(0.0, y), blur_radius: blur };
    Relief {
        wire: p.sheet.line,
        shadows: [
            shadow(t.card_shadow_y, t.card_shadow_blur, c.card_shadow),
            shadow(t.card_contact_y, t.card_contact_blur, c.card_contact),
        ],
        ..lume_ui::shell::button::raised(set, &p, [c.card_solid; 2])
    }
}

/// The card's plate with no padding of its own (LumeOS card: subtle 1px border + soft depth).
pub fn card_flush<'a, M: 'a>(content: impl Into<Element<'a, M>>, look: &Look) -> Element<'a, M> {
    let (bg, edge, dark) = (look.card_bg, look.card_edge, look.dark);
    if nevoa() {
        return relief(widget::container(content).width(Length::Fill), group_plate(look), tokens::now().group.radius).into();
    }
    widget::container(content)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: RADIUS_GROUP.into(), width: 1.0, color: edge },
            shadow: cosmic::iced::Shadow {
                color: Color::from_rgba(0.0, 0.0, 0.0, if dark { 0.24 } else { 0.06 }),
                offset: cosmic::iced::Vector::new(0.0, 2.0),
                blur_radius: 8.0,
            },
            ..Default::default()
        })))
        .width(Length::Fill)
        .into()
}

/// The two inks of a row that is off.
fn off_inks(look: &Look) -> (Color, Color) {
    if nevoa() {
        let share = tokens::now().control.dimmed;
        return (look.palette.off(look.fg, share), look.palette.off(look.fg_subtle, share));
    }
    (Color { a: look.fg.a * 0.45, ..look.fg }, Color { a: look.fg_subtle.a * 0.65, ..look.fg_subtle })
}

/// A row's title and its optional subtitle, one under the other.
fn row_text<'a, M: 'a>(title: Cow<'a, str>, subtitle: Option<Cow<'a, str>>, fg: Color, sub_c: Color) -> Element<'a, M> {
    let mut left = widget::column::with_capacity(2)
        .spacing(Form::now().lines_gap)
        .push(text::<M>(title, FONT_ROW, fg, Weight::Medium));
    if let Some(sub) = subtitle {
        left = left.push(text::<M>(sub, FONT_SUB, sub_c, Weight::Normal));
    }
    words(widget::container(left).width(Length::Fill))
}

/// The words of a row, in the new look clear of its edges by `row_pad`; what
/// is beside them, a control in the middle, by `control_pad` alone.
pub fn words<'a, M: 'a>(content: impl Into<Element<'a, M>>) -> Element<'a, M> {
    let content = content.into();
    if !nevoa() {
        return content;
    }
    let t = &tokens::now().group;
    let more = (t.row_pad[0] - t.control_pad).max(0.0);
    let fill = content.as_widget().size().width;
    widget::container(content).padding([more, 0.0]).width(fill).into()
}

/// A row: title (`FONT_ROW` Medium) and optional subtitle (`FONT_SUB`, subtle) on the left,
/// `suffix` on the right (matches settings-lume.html `.s-row`).
pub fn row<'a, M: 'a>(
    title: impl Into<Cow<'a, str>> + 'a,
    subtitle: Option<Cow<'a, str>>,
    suffix: impl Into<Element<'a, M>>,
    look: &Look,
) -> Element<'a, M> {
    let title = title.into();
    let suffix = told::of(|| title.to_string(), suffix);
    let left = row_text(title, subtitle, look.fg, look.fg_subtle);
    widget::row::with_children(vec![left, suffix])
    .spacing(Form::now().row_gap)
    .align_y(Alignment::Center)
    .into()
}

/// A row with a switch; pressing the row flips it, as in GNOME.
pub fn switch_row<'a, M: Clone + 'static>(
    title: impl Into<Cow<'a, str>> + 'a,
    subtitle: Option<Cow<'a, str>>,
    value: bool,
    on_toggle: impl Fn(bool) -> M + 'static,
    look: &Look,
) -> Element<'a, M> {
    let flip = on_toggle(!value);
    widget::mouse_area(row(title, subtitle, switch(value, on_toggle, look), look)).on_press(flip).into()
}

/// A locked/disabled switch row: dimmed label and non-interactive switch.
pub fn switch_row_disabled<'a, M: Clone + 'static>(
    title: impl Into<Cow<'a, str>> + 'a,
    subtitle: Option<Cow<'a, str>>,
    value: bool,
    noop: M,
    look: &Look,
) -> Element<'a, M> {
    let (fg, sub_c) = off_inks(look);
    let title = title.into();
    let sw = lume_ui::shell::switch::switch(value, move |_| noop.clone(), look.palette).tahoe().disabled();
    let sw = told::of(|| title.to_string(), sw);
    let left = row_text(title, subtitle, fg, sub_c);
    widget::row::with_children(vec![left, sw])
        .spacing(Form::now().row_gap)
        .align_y(Alignment::Center)
        .into()
}

/// The Settings switch: macOS Tahoe 26 / LumeOS elongated pill switch.
pub fn switch<'a, M: Clone + 'static>(value: bool, on_toggle: impl Fn(bool) -> M + 'a, look: &Look) -> Element<'a, M> {
    lume_ui::shell::switch::switch(value, on_toggle, look.palette).tahoe().into()
}

/// A non-interactive, dimmed Settings slider at a fixed value.
pub fn slider_disabled<'a, M: Clone + 'static>(
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    look: &Look,
) -> Element<'a, M> {
    let (lo, hi) = (*range.start(), *range.end());
    let v = value.clamp(lo, hi);
    if nevoa() {
        // Off it never calls this.
        let never = |_: f32| -> M { unreachable!("a slider that is off sends nothing") };
        return lume_ui::shell::slider::tahoe::slider(range, v, never, look.palette).disabled().into();
    }
    let face = SliderFace {
        t: if hi > lo { (v - lo) / (hi - lo) } else { 0.0 },
        fill: Color { a: look.accent.a * 0.35, ..look.accent },
        track: Color { a: look.palette.card.track.a * 0.55, ..look.palette.card.track },
        dark: look.dark,
        disabled: true,
    };
    widget::container(Element::new(face)).width(Length::Fill).height(18).into()
}

/// The Settings slider (SettingsSlider.qml): a 4 px track across the whole
/// width, the 16 px knob centered on the value and kept inside it. iced's
/// own slider insets its rail by half the knob at both ends, so what shows
/// is drawn by `SliderFace`, and iced's, with nothing to draw and a knob of
/// no width, only takes the pointer: x / width is the value, as in the QML.
pub fn slider<'a, M: Clone + 'static>(
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    on_change: impl Fn(f32) -> M + 'a,
    on_release: Option<M>,
    look: &Look,
) -> Element<'a, M> {
    use cosmic::iced::widget::slider as s;
    let (lo, hi) = (*range.start(), *range.end());
    let v = value.clamp(lo, hi);
    if nevoa() {
        let mut new = lume_ui::shell::slider::tahoe::slider(range, v, on_change, look.palette);
        if step > 0.0 {
            new = new.step(step);
        }
        if let Some(release) = on_release {
            new = new.on_release(release);
        }
        return new.into();
    }
    let face = SliderFace {
        t: if hi > lo { (v - lo) / (hi - lo) } else { 0.0 },
        fill: look.accent,
        track: look.palette.card.track,
        dark: look.dark,
        disabled: false,
    };
    let clear = Background::Color(Color::TRANSPARENT);
    let style = move |_: &cosmic::Theme| s::Style {
        rail: s::Rail { backgrounds: (clear, clear), width: 4.0, border: Border::default() },
        handle: s::Handle {
            shape: s::HandleShape::Circle { radius: 8.0 },
            background: clear,
            border_width: 0.0,
            border_color: Color::TRANSPARENT,
        },
        breakpoint: s::Breakpoint { color: Color::TRANSPARENT },
    };
    let mut input = cosmic::iced::widget::slider(range, v, on_change)
        .height(18)
        .width(Length::Fill)
        .handle_width(0.0)
        .class(cosmic::theme::iced::Slider::Custom {
            active: std::rc::Rc::new(style),
            hovered: std::rc::Rc::new(style),
            dragging: std::rc::Rc::new(style),
        });
    if step > 0.0 {
        input = input.step(step);
    }
    if let Some(release) = on_release {
        input = input.on_release(release);
    }
    // Wrap `input` directly instead of a `Stack` so `SliderFace` paints in the
    // current layer without `iced::widget::slider` emitting 3 transparent quads
    // on a separate layer.
    Element::new(SliderWidget { input: input.into(), face })
}

struct SliderWidget<'a, M> {
    input: Element<'a, M>,
    face: SliderFace,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for SliderWidget<'a, M> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(18.0))
    }

    fn size_hint(&self) -> Size<Length> {
        self.input.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.input)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.input));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.input.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.input.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.input.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: cosmic::iced::mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        self.face.draw_in(renderer, layout.bounds());
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.input.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.input.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.input.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.input.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// The slider as it shows: the track and its shade, the fill, the knob's
/// shadow and the knob.
struct SliderFace {
    t: f32,
    fill: Color,
    track: Color,
    dark: bool,
    disabled: bool,
}

impl SliderFace {
    fn draw_in(&self, renderer: &mut cosmic::Renderer, b: Rectangle) {
        use cosmic::iced::Radians;
        use cosmic::iced::gradient::Linear;
        use renderer::Renderer as _;
        let black = |a: f32| Color::from_rgba(0.0, 0.0, 0.0, a);
        let down = |stops: [(f32, Color); 3]| {
            let l = stops.into_iter().fold(Linear::new(Radians(std::f32::consts::PI)), |l, (at, c)| l.add_stop(at, c));
            Background::Gradient(l.into())
        };
        let mut quad = |bounds: Rectangle, radius: f32, edge: (f32, Color), bg: Background| {
            let border = Border { radius: radius.into(), width: edge.0, color: edge.1 };
            renderer.fill_quad(renderer::Quad { bounds, border, ..Default::default() }, bg);
        };
        let none = (0.0, Color::TRANSPARENT);
        let rail = Rectangle { y: b.y + 6.5, height: 5.0, ..b };
        quad(rail, 2.5, none, self.track.into());
        let at = (b.width * self.t).clamp(0.0, b.width);
        if at > 0.0 {
            quad(Rectangle { width: at, ..rail }, 2.5, none, self.fill.into());
        }
        let (shade, rim, shadow) = if self.dark { (0.12, 0.16, 0.24) } else { (0.05, 0.04, 0.10) };
        quad(rail, 2.5, (0.5, black(rim)), down([(0.0, black(shade)), (0.6, black(0.0)), (1.0, black(0.0))]));
        // LumeOS / Tahoe 26 elongated pill thumb (22 × 15 px).
        let (tw, th) = (22.0_f32, 15.0_f32);
        let x = b.x + (at - tw / 2.0).clamp(0.0, (b.width - tw).max(0.0));
        let y = b.y + (b.height - th) / 2.0;
        quad(Rectangle { x: x - 0.5, y: y + 1.5, width: tw + 1.0, height: th + 1.0 }, (th + 1.0) / 2.0, none, black(shadow).into());
        let thumb_a = if self.disabled { 0.45 } else { 1.0 };
        let white = Color { a: thumb_a, ..Color::WHITE };
        let foot = Color { a: thumb_a, ..Color::from_rgb8(0xF3, 0xF5, 0xF8) };
        quad(
            Rectangle { x, y, width: tw, height: th },
            th / 2.0,
            (0.75, black(0.16 * thumb_a)),
            down([(0.0, white), (0.5, crate::look::mix(white, foot, 0.5)), (1.0, foot)]),
        );
    }
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for SliderFace {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fixed(18.0))
    }

    fn layout(&mut self, _tree: &mut Tree, _renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.resolve(Length::Fill, Length::Fixed(18.0), Size::ZERO))
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, _: Layout<'_>, _: &Tree, _: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        // A drawing: what it shows is said by the words beside it.
        cosmic::iced_accessibility::A11yTree::default()
    }

    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut cosmic::Renderer,
        _theme: &cosmic::Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: cosmic::iced::mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        self.draw_in(renderer, layout.bounds());
    }
}

/// The Settings stepper (SettingsStepper.qml): value with round − and +.
#[allow(dead_code)] // for the pages still being ported
pub fn stepper<'a, M: Clone + 'static>(
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    step: f32,
    on_change: impl Fn(f32) -> M + 'a,
    look: &Look,
) -> lume_ui::shell::stepper::Stepper<'a, M> {
    lume_ui::shell::stepper::stepper(value, *range.start(), *range.end(), step, on_change, look.palette)
}

/// A fact row: label subtle on the left, value on the right (12 px), as in
/// About.
pub fn value_row<'a, M: 'a>(label: impl Into<Cow<'a, str>> + 'a, value: impl Into<Cow<'a, str>> + 'a, look: &Look) -> Element<'a, M> {
    widget::row::with_children(vec![
        text::<M>(label, 12.0, look.fg_subtle, Weight::Normal).wrapping(Wrapping::None).into(),
        widget::container(text::<M>(value, 12.0, look.fg, Weight::Normal).align_x(cosmic::iced::alignment::Horizontal::Right))
            .align_right(Length::Fill)
            .into(),
    ])
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn button_style(bg: Color, fg: Color, radius: f32) -> widget::button::Style {
    let mut s = widget::button::Style::new();
    s.background = Some(Background::Color(bg));
    s.border_radius = radius.into();
    s.text_color = Some(fg);
    s.icon_color = Some(fg);
    s
}

fn plate([top, base]: [Color; 2]) -> Background {
    let down = cosmic::iced::gradient::Linear::new(cosmic::iced::Radians(std::f32::consts::PI));
    Background::Gradient(down.add_stop(0.0, top).add_stop(1.0, base).into())
}

/// The controls' plate in the new look, for a button whose content is a page's
/// own: what says a label is `shell::button`.
fn plate_class(look: &Look, radius: f32) -> cosmic::style::Button {
    let (p, t) = (look.palette, &tokens::now().control);
    let c = p.control;
    let style = move |colors: [Color; 2], ink: Color, focused: bool| {
        let mut s = button_style(Color::TRANSPARENT, ink, radius);
        s.background = Some(plate(colors));
        if focused {
            // The border, unseen, is the gap.
            (s.border_width, s.border_color) = (t.focus_gap, Color::TRANSPARENT);
            (s.outline_width, s.outline_color) = (t.focus_w, p.accent);
        }
        s
    };
    let off = [c.top, c.base].map(|c| Color { a: c.a * t.disabled, ..c });
    cosmic::style::Button::Custom {
        active: Box::new(move |focused, _| style([c.top, c.base], p.fg, focused)),
        disabled: Box::new(move |_| style(off, p.off(p.fg, t.disabled), false)),
        hovered: Box::new(move |focused, _| style([c.hover; 2], p.fg, focused)),
        pressed: Box::new(move |focused, _| style([c.pressed; 2], p.fg, focused)),
    }
}

/// A neutral borderless macOS Tahoe grey button on settings surfaces.
pub fn button_class(look: &Look, radius: f32) -> cosmic::style::Button {
    if nevoa() {
        return plate_class(look, radius);
    }
    let (rest, hover, pressed, fg) = (look.control_bg, look.control_hover, look.control_pressed, look.fg);
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| button_style(rest, fg, radius)),
        disabled: Box::new(move |_| {
            let mut s = button_style(rest, fg, radius);
            s.text_color = Some(Color { a: 0.4, ..fg });
            s
        }),
        hovered: Box::new(move |_, _| button_style(hover, fg, radius)),
        pressed: Box::new(move |_, _| button_style(pressed, fg, radius)),
    }
}

/// A compact borderless neutral grey button (Expand preview, Change…, Forget, Apply…).
pub fn small_button<'a, M: Clone + 'static>(label: &'a str, on_press: Option<M>, look: &Look) -> Element<'a, M> {
    if nevoa() {
        return button(label, look.palette).on_press_maybe(on_press).into();
    }
    widget::button::custom(
        widget::container(text::<M>(label, FONT_CTL, look.fg, Weight::Medium).wrapping(Wrapping::None))
            .height(ROW_CTL_H)
            .align_y(Vertical::Center),
    )
    .padding([0.0, BUTTON_PAD_X])
    .class(button_class(look, RADIUS_ROW_CTL))
    .on_press_maybe(on_press)
    .into()
}

/// The symbol of a sheet's question: its page's own.
const SHEET_TILE: f32 = 40.0;

/// A question over the window's page, in the new look: `title`, beside the
/// symbol of the page that asks, and what `body` says. Its buttons are
/// [`sheet_button`]s, and [`sheet`] puts it over the page.
pub fn question<'a, M: Clone + 'static>(
    asks: crate::sections::Section,
    title: impl Into<Cow<'a, str>>,
    body: impl Into<Element<'a, M>>,
    look: &Look,
) -> Dialog<'a, M> {
    dialog(title, look.palette).icon(tile(asks.info(), SHEET_TILE, 0.0, look.dark)).body(body)
}

/// `dialog` over the page, `shown` of the way in. A press outside it sends
/// `on_away`, or nothing. Always the same widgets: a field in it keeps its
/// state when the coming in ends.
pub fn sheet<'a, M: Clone + 'static>(dialog: Dialog<'a, M>, on_away: Option<M>, shown: f32, look: &Look) -> Element<'a, M> {
    widget::motion(scrim(dialog, on_away, look.palette)).opacity(shown.clamp(0.0, 1.0)).passing(shown < 0.999).into()
}

/// A button at a sheet's foot.
pub fn sheet_button<'a, M: Clone + 'static>(label: &'a str, kind: Kind, on_press: Option<M>, look: &Look) -> Element<'a, M> {
    button(label, look.palette).size(ButtonSize::Large).kind(kind).on_press_maybe(on_press).into()
}

/// One across all of the sheet, where there is no room for them beside each other.
pub fn wide_sheet_button<'a, M: Clone + 'static>(label: &'a str, kind: Kind, on_press: Option<M>, look: &Look) -> Element<'a, M> {
    button(label, look.palette).size(ButtonSize::Large).kind(kind).width(Length::Fill).on_press_maybe(on_press).into()
}

/// What a sheet says under its title, on as many lines as it takes.
pub fn sheet_says<'a, M: 'a>(words: impl Into<Cow<'a, str>> + 'a, look: &Look) -> Element<'a, M> {
    styled::<M>(words, Style::Callout, false, look.fg_subtle).width(Length::Fill).into()
}

/// A field of a sheet's form, its name over it.
pub fn sheet_field<'a, M: 'a>(name: &'a str, field: impl Into<Element<'a, M>>, look: &Look) -> Element<'a, M> {
    let name = styled::<M>(name, Style::Subheadline, false, look.fg_subtle);
    widget::column::with_children(vec![name.into(), field.into()]).spacing(6).width(Length::Fill).into()
}

/// The column every page returns: blocks 18 px apart.
pub fn page<'a, M: 'a>(blocks: Vec<Element<'a, M>>) -> Element<'a, M> {
    page_spaced(blocks, PAGE_SPACING)
}

/// SettingsPageColumn with its `spacing` (Displays: 16). It starts with an
/// empty item, so the first block sits one spacing under the toolbar.
pub fn page_spaced<'a, M: 'a>(blocks: Vec<Element<'a, M>>, spacing: f32) -> Element<'a, M> {
    widget::column::with_children(blocks)
        .spacing(spacing)
        .padding(Padding { top: spacing, ..Padding::ZERO })
        .width(Length::Fill)
        .into()
}

/// A filled TextButton across the page (Copy system info): 34 px, the
/// accent with its lighter outline, an 11 px label and a 12 px glyph after.
pub fn wide_accent_button<'a, M: Clone + 'static>(label: &'a str, glyph: &str, on_press: Option<M>, look: &Look) -> Element<'a, M> {
    if nevoa() {
        return button(label, look.palette)
            .kind(Kind::Primary)
            .size(ButtonSize::Large)
            .icon(crate::icons::glyph_handle(glyph))
            .width(Length::Fill)
            .on_press_maybe(on_press)
            .into();
    }
    let accent = look.accent;
    let hover = crate::look::mix(Color::WHITE, accent, 0.06);
    let pressed = crate::look::mix(Color::BLACK, accent, 0.11);
    let style = move |bg: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(bg));
        s.border_radius = RADIUS_CTL.into();
        s.border_width = 0.5;
        s.border_color = crate::look::mix(Color::WHITE, accent, 0.4);
        s.text_color = Some(Color::WHITE);
        s
    };
    let content = widget::row::with_children(vec![
        text::<M>(label, 11.0, Color::WHITE, Weight::Semibold).into(),
        crate::icons::glyph(glyph, 12.0, Color::WHITE),
    ])
    .spacing(4)
    .align_y(Alignment::Center);
    widget::button::custom(widget::container(content).center(Length::Fill))
        .width(Length::Fill)
        .height(34)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(accent)),
            disabled: Box::new(move |_| style(accent)),
            hovered: Box::new(move |_, _| style(hover)),
            pressed: Box::new(move |_, _| style(pressed)),
        })
        .on_press_maybe(on_press)
        .into()
}

/// The accent button (Apply, Keep): white label on the accent.
pub fn accent_button<'a, M: Clone + 'static>(label_text: &'a str, on_press: Option<M>, look: &Look) -> Element<'a, M> {
    if nevoa() {
        return button(label_text, look.palette).kind(Kind::Primary).on_press_maybe(on_press).into();
    }
    let accent = look.accent;
    let hover = crate::look::mix(Color::WHITE, accent, 0.08);
    let pressed = crate::look::mix(Color::BLACK, accent, 0.12);
    let style = move |bg: Color, a: f32| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(Color { a, ..bg }));
        s.border_radius = RADIUS_CTL.into();
        s.text_color = Some(Color { a, ..Color::WHITE });
        s
    };
    let fg = if on_press.is_some() { Color::WHITE } else { Color { a: 0.5, ..Color::WHITE } };
    widget::button::custom(
        widget::container(text::<M>(label_text, FONT_CTL, fg, Weight::Semibold).wrapping(Wrapping::None))
            .height(ROW_CTL_H)
            .align_x(Horizontal::Center)
            .align_y(Vertical::Center)
            .padding([0.0, BUTTON_PAD_X]),
    )
    .padding(0)
    .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(accent, 1.0)),
            disabled: Box::new(move |_| style(accent, 0.5)),
            hovered: Box::new(move |_, _| style(hover, 1.0)),
            pressed: Box::new(move |_, _| style(pressed, 1.0)),
        })
        .on_press_maybe(on_press)
        .into()
}

/// The Tahoe pop-up, closed: no frame, the current option and, 6 after it,
/// a 16 px round badge with ⌃⌄; the options open in libcosmic's dropdown
/// popup. A dash while the list is empty.
pub fn select<'a, S, M>(
    options: &'a [S],
    selected: Option<usize>,
    on: impl Fn(usize) -> M + Send + Sync + 'static,
    look: &Look,
) -> Element<'a, M>
where
    S: AsRef<str> + Send + Sync + Clone + 'static,
    [S]: std::borrow::ToOwned,
    M: Clone + 'static,
{
    select_with_icons(options, None, selected, on, look)
}

/// The LumeOS inline pop-up badge: a 22 px soft circular button with
/// crisp `chevron.up.chevron.down` (matches docs/dropdown-lume.html).
fn caret<'a, M: 'a>(look: &Look, alpha: f32) -> Element<'a, M> {
    crate::select::caret(look, alpha)
}

/// `select` with an icon per option (Default Apps).
/// Native LumeOS Pop-Up Menu: borderless inline trigger + 22 px circular
/// chevron, opening a floating 12 px panel with ZERO speech-bubble arrow and
/// a LEADING `✓` checkmark column on the left.
pub fn select_with_icons<'a, S, M>(
    options: &'a [S],
    icons: Option<&'a [widget::icon::Handle]>,
    selected: Option<usize>,
    on: impl Fn(usize) -> M + Send + Sync + 'static,
    look: &Look,
) -> Element<'a, M>
where
    S: AsRef<str> + Send + Sync + Clone + 'static,
    [S]: std::borrow::ToOwned,
    M: Clone + 'static,
{
    if options.is_empty() {
        return label::<M>("—", 13.0, look.fg_subtle);
    }
    crate::select::lume_select(options, icons, selected, on, look)
}

/// Compact right-aligned slider width (sliders never stretch full-row across a card).
pub const SLIDER_COMPACT_W: f32 = 216.0;

/// The number of a slider, at the end of `room`; in the new look on one line,
/// and wider than that when it is.
pub fn slider_number<'a, M: 'a>(value: String, ink: Color, room: f32) -> Element<'a, M> {
    let number = text::<M>(value, 12.0, ink, Weight::Normal);
    if !nevoa() {
        return widget::container(number).align_right(Length::Fixed(room)).into();
    }
    // With a height of nothing by name a column drops it.
    let least = widget::Space::new().width(room);
    widget::column::with_children(vec![number.wrapping(Wrapping::None).into(), least.into()]).align_x(Alignment::End).into()
}

/// A compact inline slider row: title + optional subtitle on the left, compact
/// 216 px slider + value readout on the right (never spans the full row width).
pub fn slider_row<'a, M: 'a>(
    title: impl Into<Cow<'a, str>> + 'a,
    subtitle: Option<Cow<'a, str>>,
    value: String,
    slider: impl Into<Element<'a, M>>,
    bottom: f32,
    look: &Look,
) -> Element<'a, M> {
    let title = title.into();
    let slider = told::of(|| title.to_string(), slider);
    let left = row_text(title, subtitle, look.fg, look.fg_subtle);
    let form = Form::now();
    let ctl = widget::row::with_children(vec![
        widget::container(slider).width(Length::Fixed(form.slider_w)).into(),
        slider_number(value, look.fg_subtle, form.number_w),
    ])
    .spacing(10)
    .align_y(Alignment::Center);
    widget::container(
        widget::row::with_children(vec![left, ctl.into()])
            .spacing(form.row_gap)
            .align_y(Alignment::Center),
    )
    .padding(Padding { bottom, ..Padding::ZERO })
    .width(Length::Fill)
    .into()
}

/// A locked/disabled inline slider row: dimmed title, subtitle and readout.
pub fn slider_row_disabled<'a, M: 'a>(
    title: impl Into<Cow<'a, str>> + 'a,
    subtitle: Option<Cow<'a, str>>,
    value: String,
    slider: impl Into<Element<'a, M>>,
    bottom: f32,
    look: &Look,
) -> Element<'a, M> {
    let (fg, sub_c) = off_inks(look);
    let title = title.into();
    let slider = told::of(|| title.to_string(), slider);
    let left = row_text(title, subtitle, fg, sub_c);
    let form = Form::now();
    let ctl = widget::row::with_children(vec![
        widget::container(slider).width(Length::Fixed(form.slider_w)).into(),
        slider_number(value, sub_c, form.number_w),
    ])
    .spacing(10)
    .align_y(Alignment::Center);
    widget::container(
        widget::row::with_children(vec![left, ctl.into()])
            .spacing(form.row_gap)
            .align_y(Alignment::Center),
    )
    .padding(Padding { bottom, ..Padding::ZERO })
    .width(Length::Fill)
    .into()
}

/// One half of a 2-column paired slider row: label + value on top, compact
/// slider in the middle, subtle tick dots + left/right endpoint captions below.
pub fn slider_column<'a, M: 'a>(
    title: impl Into<Cow<'a, str>> + 'a,
    value: String,
    slider: impl Into<Element<'a, M>>,
    min_label: &'a str,
    max_label: &'a str,
    look: &Look,
) -> Element<'a, M> {
    let title = title.into();
    let slider = told::of(|| title.to_string(), slider);
    let head = widget::row::with_children(vec![
        widget::container(text::<M>(title, FONT_ROW, look.fg, Weight::Medium)).width(Length::Fill).into(),
        text::<M>(value, 12.0, look.fg_subtle, Weight::Normal).into(),
    ])
    .spacing(8)
    .align_y(Alignment::Center);
    let tick_color = if nevoa() { look.palette.control.ink_3 } else { Color { a: 0.35, ..look.fg_subtle } };
    let tick = || plain(widget::Space::new(), tick_color, Border { radius: 1.0.into(), ..Default::default() }).width(2).height(2);
    let ticks = widget::row::with_children(vec![
        tick().into(),
        widget::Space::new().width(Length::Fill).into(),
        tick().into(),
        widget::Space::new().width(Length::Fill).into(),
        tick().into(),
    ])
    .padding([0, 6])
    .width(Length::Fill);
    let ends = widget::row::with_children(vec![
        text::<M>(min_label, 11.0, look.fg_subtle, Weight::Normal).into(),
        widget::Space::new().width(Length::Fill).into(),
        text::<M>(max_label, 11.0, look.fg_subtle, Weight::Normal).into(),
    ])
    .width(Length::Fill);
    widget::column::with_children(vec![head.into(), slider, ticks.into(), ends.into()])
        .spacing(4)
        .width(Length::FillPortion(1))
        .into()
}

/// Two compact sliders placed side-by-side in one card row (never full-width).
pub fn slider_pair_row<'a, M: 'a>(left: Element<'a, M>, right: Element<'a, M>) -> Element<'a, M> {
    widget::row::with_children(vec![left, right])
        .spacing(24)
        .align_y(Alignment::Start)
        .width(Length::Fill)
        .into()
}

/// What a text field shows at rest.
#[derive(Clone, Copy, PartialEq)]
pub enum FieldEdge {
    /// The control fill and its hairline edge.
    Filled,
    /// Plain text until it is edited (the Bluetooth name).
    Plain,
    /// The fill with the stronger Theme.controlBorder (Applications' search).
    Outlined,
    /// Theme.settingsSearchBg (the sidebar search's fill) with the
    /// filledControlBorder hairline (Wallpapers' folder).
    Search,
    /// Bare, inside the Tahoe sidebar's search capsule (which draws it).
    Capsule,
}

/// The field of the new look, from the same tokens as `shell::field`, that may
/// show no plate at rest (`Plain`) or none at all (`Capsule`).
fn bare_field(edge: FieldEdge, look: &Look) -> cosmic::theme::TextInput {
    let (p, t) = (look.palette, &tokens::now().field);
    let c = p.control;
    let bare = (Color::TRANSPARENT, 0.0, Color::TRANSPARENT);
    let (rest, focus) = match edge {
        FieldEdge::Capsule => (bare, bare),
        FieldEdge::Plain => (bare, (c.fill, t.focus_w, p.accent)),
        FieldEdge::Filled | FieldEdge::Outlined | FieldEdge::Search => ((c.fill, t.edge_w, c.line), (c.fill, t.focus_w, p.accent)),
    };
    let style = move |(plate, border_width, border_color): (Color, f32, Color)| widget::text_input::Appearance {
        background: Background::Color(plate),
        border_radius: t.radius.into(),
        border_offset: None,
        border_width,
        border_color,
        label_color: p.fg,
        placeholder_color: p.fg_subtle,
        selected_text_color: c.on_accent,
        icon_color: Some(p.fg),
        text_color: Some(p.fg),
        selected_fill: p.accent,
    };
    cosmic::theme::TextInput::Custom {
        active: Box::new(move |_| style(rest)),
        error: Box::new(move |_| style(rest)),
        hovered: Box::new(move |_| style(rest)),
        focused: Box::new(move |_| style(focus)),
        disabled: Box::new(move |_| style(rest)),
    }
}

/// The fields' look (Theme: radiusCtl, filledControlBorder): a hairline at
/// rest, a 1 px accent ring while typing. libcosmic's own has a 2 px border.
pub fn field_style(edge: FieldEdge, look: &Look) -> cosmic::theme::TextInput {
    if nevoa() {
        return bare_field(edge, look);
    }
    let (dark, fg, accent) = (look.dark, look.fg, look.accent);
    let placeholder = match edge {
        // Tahoe: #717171 on the light capsule.
        FieldEdge::Capsule if !dark => Color::from_rgb8(0x71, 0x71, 0x71),
        FieldEdge::Outlined | FieldEdge::Search | FieldEdge::Capsule => look.fg_subtle,
        _ => Color { a: 0.5, ..fg },
    };
    let search_bg = look.search_bg;
    let style = move |focus: bool| {
        let bg = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.10) } else { Color::from_rgb(0.95, 0.95, 0.955) };
        let hairline = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.06) } else { Color::from_rgba(0.0, 0.0, 0.024, 0.06) };
        let (background, border_width, border_color) = match (focus, edge) {
            // The capsule around it draws the fill.
            (_, FieldEdge::Capsule) => (Color::TRANSPARENT, 0.0, Color::TRANSPARENT),
            (true, FieldEdge::Search) => (search_bg, 1.0, accent),
            (false, FieldEdge::Search) => (search_bg, 0.5, hairline),
            (true, _) => (bg, 1.0, accent),
            (false, FieldEdge::Filled) => (bg, 0.5, hairline),
            (false, FieldEdge::Outlined) if dark => (bg, 0.75, Color::from_rgba(1.0, 1.0, 1.0, 0.10)),
            (false, FieldEdge::Outlined) => (bg, 0.75, Color::from_rgb(0.85, 0.85, 0.87)),
            (false, FieldEdge::Plain) => (Color::TRANSPARENT, 0.0, Color::TRANSPARENT),
        };
        widget::text_input::Appearance {
            background: Background::Color(background),
            border_radius: RADIUS_CTL.into(),
            border_offset: None,
            border_width,
            border_color,
            label_color: fg,
            placeholder_color: placeholder,
            selected_text_color: Color::WHITE,
            icon_color: Some(fg),
            text_color: Some(fg),
            selected_fill: accent,
        }
    };
    cosmic::theme::TextInput::Custom {
        active: Box::new(move |_| style(false)),
        error: Box::new(move |_| style(false)),
        hovered: Box::new(move |_| style(false)),
        focused: Box::new(move |_| style(true)),
        disabled: Box::new(move |_| style(false)),
    }
}

/// A `ROW_CTL_H` (28 px) text field, its text at `size` (scaled by `lume_ui::text::scale()`).
pub fn text_field<'a, M: Clone + 'static>(
    input: widget::TextInput<'a, M>,
    size: f32,
    edge: FieldEdge,
    look: &Look,
) -> widget::TextInput<'a, M> {
    if nevoa() {
        let field = lume_ui::shell::field::field(input, false, look.palette);
        return if edge == FieldEdge::Plain { field.style(field_style(edge, look)) } else { field };
    }
    let scaled = scaled_px(size);
    let line = line_px(scaled);
    input
        .size(scaled)
        .line_height(cosmic::iced::widget::text::LineHeight::Absolute(line.into()))
        .padding([((ROW_CTL_H - line) / 2.0).max(0.0), 8.0])
        .style(field_style(edge, look))
}

/// ColorField: a clickable 22 px swatch of `current` (radius 7, hairline edge)
/// that opens the HSV color picker, and the 90 x 24 hex field beside it, 8 px apart.
pub fn color_field<'a, M: Clone + 'static>(
    current: Color,
    text_value: &'a str,
    on_input: impl Fn(String) -> M + 'a,
    on_submit: M,
    on_pick: M,
    look: &Look,
) -> Element<'a, M> {
    let (swatch_radius, swatch_edge) = if nevoa() {
        (tokens::now().control.radius, look.palette.control.line)
    } else {
        (RADIUS_CTL, if look.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.20) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.14) })
    };
    let swatch = widget::mouse_area(
        plain(
            widget::Space::new(),
            current,
            Border {
                radius: swatch_radius.into(),
                width: 1.0,
                color: swatch_edge,
            },
        )
        .width(if nevoa() { 30 } else { 22 })
        .height(if nevoa() { 30 } else { 22 }),
    )
    .interaction(cosmic::iced::mouse::Interaction::Pointer)
    .on_press(on_pick);
    let field = text_field(
        widget::text_input("#RRGGBB", text_value)
            .on_input(on_input)
            .on_submit(move |_| on_submit.clone())
            .width(Length::Fixed(if nevoa() { 90.0 * lume_ui::text::scale().max(1.0) } else { 90.0 })),
        13.0,
        FieldEdge::Filled,
        look,
    );
    widget::row::with_children(vec![told::called("Choose Color", swatch), field.into()]).spacing(8).align_y(Alignment::Center).into()
}

/// A SettingsCard with its own `contentMargins` all round (the lists: 2;
/// a card of facts: 14) instead of the row-list padding.
pub fn card_pad<'a, M: 'a>(content: impl Into<Element<'a, M>>, pad: f32, look: &Look) -> Element<'a, M> {
    // Today a list asks for less than its card keeps, and is wider by that much.
    let side = pad - card_pad_h();
    let side = if nevoa() { side.max(0.0) } else { side };
    card_raw(widget::container(content).padding([pad - CARD_PAD_V, side]).width(Length::Fill), look)
}

/// A list row `height` tall (Wi-Fi, Bluetooth, saved networks) with, but
/// for the first, the row divider ON its top edge, 12 px in from both
/// sides: the rows touch, as in the QML Repeaters.
pub fn list_row<'a, M: 'a>(content: Element<'a, M>, height: f32, first: bool, look: &Look) -> Element<'a, M> {
    let body: Element<'a, M> = widget::container(content).height(height).center_y(height).width(Length::Fill).into();
    if first {
        return body;
    }
    top_divider(body, 12.0, 12.0, look.row_divider)
}

/// `list_row` as tall as what is in it.
pub fn list_row_whole<'a, M: 'a>(content: Element<'a, M>, first: bool, look: &Look) -> Element<'a, M> {
    if first { content } else { top_divider(content, 12.0, 12.0, look.row_divider) }
}

/// The size, of the new look's, of a button drawn `height` tall today.
fn button_size(height: f32) -> ButtonSize {
    if height <= tokens::now().control.height_small { ButtonSize::Small } else { ButtonSize::Normal }
}

/// A compact fixed-size neutral grey control button (Disconnect 96 × 24, Forget 70 × 24).
pub fn sized_button<'a, M: Clone + 'static>(label_text: &'a str, w: f32, h: f32, on_press: Option<M>, look: &Look) -> Element<'a, M> {
    if nevoa() {
        return button(label_text, look.palette).size(button_size(h)).width(w).on_press_maybe(on_press).into();
    }
    widget::button::custom(widget::container(text::<M>(label_text, 12.0, look.fg, Weight::Normal)).center(Length::Fill))
        .width(w)
        .height(h)
        .padding(0)
        .class(button_class(look, RADIUS_CTL))
        .on_press_maybe(on_press)
        .into()
}

/// A SettingsCard with `pad` margins whose rows are `gap` apart, the
/// divider SettingsCard draws itself in the middle of each gap
/// (round((a + b) / 2): the gap's upper half, then the line, then the rest).
pub fn card_spaced<'a, M: 'a>(rows: Vec<Element<'a, M>>, pad: f32, gap: f32, look: &Look) -> Element<'a, M> {
    let n = rows.len();
    let above = (gap / 2.0).round();
    let mut col = widget::column::with_capacity(n * 2);
    for (i, r) in rows.into_iter().enumerate() {
        col = col.push(r);
        if i + 1 < n {
            col = col.push(
                widget::container(fill(look.row_divider, Length::Fill, 1))
                    .padding(Padding { top: above, bottom: gap - above - 1.0, ..Padding::ZERO })
                    .width(Length::Fill),
            );
        }
    }
    card_pad(col.width(Length::Fill), pad, look)
}

/// A SettingsCard with `pad` margins whose rows are split by explicit 1 px
/// Rectangles, `spacing` above and below each (ColumnLayout spacing).
pub fn card_ruled<'a, M: 'a>(rows: Vec<Element<'a, M>>, pad: f32, spacing: f32, look: &Look) -> Element<'a, M> {
    let n = rows.len();
    let mut col = widget::column::with_capacity(n * 2).spacing(spacing);
    for (i, r) in rows.into_iter().enumerate() {
        col = col.push(r);
        if i + 1 < n {
            col = col.push(fill(look.row_divider, Length::Fill, 1));
        }
    }
    card_pad(col.width(Length::Fill), pad, look)
}

/// A list row like `list_row` whose divider runs the whole content width
/// (Network's lists, inside 14 px cards).
pub fn list_row_full<'a, M: 'a>(content: Element<'a, M>, height: f32, first: bool, look: &Look) -> Element<'a, M> {
    let body: Element<'a, M> = widget::container(content).height(height).center_y(height).width(Length::Fill).into();
    if first {
        return body;
    }
    top_divider(body, 0.0, 0.0, look.row_divider)
}

/// The card of rows that light from edge to edge: each comes with its own
/// height and padding ([`line`]) or button ([`line_button`]); the rules are
/// the card's.
pub fn card_lines<'a, M: 'a>(rows: Vec<Element<'a, M>>, look: &Look) -> Element<'a, M> {
    let inset = tokens::now().group.row_pad[1];
    let mut col = widget::column::with_capacity(rows.len()).width(Length::Fill);
    for (i, row) in rows.into_iter().enumerate() {
        // Over the row, as `card` counts it: it adds no height.
        col = col.push(if i == 0 { row } else { top_divider(row, inset, inset, look.row_divider) });
    }
    card_flush(col, look)
}

/// The corners of what lights in row `i` of `n`: the card's, where it meets them.
pub fn line_corners(i: usize, n: usize) -> cosmic::iced::border::Radius {
    let r = tokens::now().group.radius;
    let (top, foot) = (if i == 0 { r } else { 0.0 }, if i + 1 == n { r } else { 0.0 });
    [top, top, foot, foot].into()
}

/// A row of [`card_lines`], `height` tall.
pub fn line<'a, M: 'a>(content: impl Into<Element<'a, M>>, height: f32) -> widget::Container<'a, M, cosmic::Theme> {
    widget::container(content).padding([0.0, tokens::now().group.row_pad[1]]).center_y(height).width(Length::Fill)
}

/// A row of [`card_lines`] as tall as what is in it, and `height` at least.
pub fn line_least<'a, M: 'a>(content: impl Into<Element<'a, M>>, height: f32) -> Element<'a, M> {
    let t = &tokens::now().group;
    let pad = [t.control_pad, t.row_pad[1]];
    let strut = widget::Space::new().width(Length::Shrink).height((height - 2.0 * pad[0]).max(0.0));
    let row = widget::row::with_children(vec![strut.into(), widget::container(content).width(Length::Fill).into()]);
    widget::container(row.align_y(Alignment::Center)).padding(pad).width(Length::Fill).into()
}

/// A name on one line: where it does not fit it ends in `…`, and today it is
/// cut there.
pub fn on_a_line<'a>(name: widget::Text<'a, cosmic::Theme>) -> widget::Text<'a, cosmic::Theme> {
    if nevoa() { one_line(name) } else { name.wrapping(Wrapping::None) }
}

/// `t` on one line, with `…` where it does not fit.
pub fn one_line<'a>(t: widget::Text<'a, cosmic::Theme>) -> widget::Text<'a, cosmic::Theme> {
    use cosmic::iced::advanced::text::{Ellipsize, EllipsizeHeightLimit};
    t.wrapping(Wrapping::None).ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
}

/// A row as [`row`]'s, with what it is of (an icon, a tile) before its words.
/// Each of these is of one line: a list's rows are all as tall.
pub fn lead_row<'a, M: 'a>(
    lead: impl Into<Element<'a, M>>,
    title: impl Into<Cow<'a, str>> + 'a,
    subtitle: Option<Cow<'a, str>>,
    end: impl Into<Element<'a, M>>,
    look: &Look,
) -> Element<'a, M> {
    let form = Form::now();
    let title = title.into();
    let end = told::of(|| title.to_string(), end);
    let mut words = widget::column::with_capacity(2)
        .spacing(form.lines_gap)
        .push(one_line(text::<M>(title, FONT_ROW, look.fg, WEIGHT_ROW)));
    if let Some(sub) = subtitle.filter(|s| !s.is_empty()) {
        words = words.push(one_line(text::<M>(sub, FONT_SUB, look.fg_subtle, WEIGHT_BODY)));
    }
    widget::row::with_children(vec![lead.into(), self::words(widget::container(words).width(Length::Fill).clip(true)), end])
        .spacing(form.row_gap)
        .align_y(Alignment::Center)
        .into()
}

/// How tall a row of [`lead_row`] with two lines is: it grows with the letter.
/// For a list that counts its rows without laying them out.
pub fn two_lines_h() -> f32 {
    two_lines_at(lume_ui::text::scale())
}

/// The same with the letter `scale` times its size.
pub(crate) fn two_lines_at(scale: f32) -> f32 {
    let t = &tokens::now().group;
    let words = line_px(FONT_ROW * scale) + t.detail_gap + line_px(FONT_SUB * scale);
    (words + 2.0 * t.row_pad[0]).max(t.row_min_h)
}

/// What a card says instead of its rows.
pub fn empty_line<'a, M: 'a>(s: impl Into<Cow<'a, str>> + 'a, look: &Look) -> Element<'a, M> {
    let words = styled::<M>(s, lume_ui::text::Style::Callout, false, look.fg_subtle);
    line_least(self::words(widget::container(words).center_x(Length::Fill)), tokens::now().group.row_min_h)
}

/// The veil of a button with no plate of its own.
fn veil_class(radius: cosmic::iced::border::Radius, look: &Look) -> cosmic::style::Button {
    let (c, pressed) = (look.palette.control, look.palette.row_pressed());
    let style = move |veil: Option<Color>| {
        let mut s = widget::button::Style::new();
        s.background = veil.map(Background::Color);
        s.border_radius = radius;
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| style(None)),
        disabled: Box::new(move |_| style(None)),
        hovered: Box::new(move |_, _| style(Some(c.fill))),
        pressed: Box::new(move |_, _| style(Some(pressed))),
    }
}

/// A row of [`card_lines`] pressed as a whole.
pub fn line_button<'a, M: Clone + 'static>(
    row: impl Into<Element<'a, M>>,
    corners: cosmic::iced::border::Radius,
    on_press: Option<M>,
    look: &Look,
) -> Element<'a, M> {
    let button = widget::button::custom(crate::names::in_a_button(row)).padding(0).width(Length::Fill).class(veil_class(corners, look)).on_press_maybe(on_press);
    focus::ring(button, corners, &look.palette).inside().into()
}

/// Words pressed as they are, with no plate until the pointer is on them.
pub fn plain_button<'a, M: Clone + 'static>(content: impl Into<Element<'a, M>>, on_press: M, look: &Look) -> Element<'a, M> {
    let radius = tokens::now().control.radius_small;
    let button = widget::button::custom(content).padding(0).class(veil_class(radius.into(), look)).on_press(on_press);
    focus::ring(button, radius, &look.palette).into()
}

/// A button that is only its icon until the pointer is on it, `size` wide;
/// `name` is what it does, in the tip and for a screen reader.
pub fn ghost_button<'a, M: Clone + 'static>(
    icon: impl Into<Element<'a, M>>,
    size: f32,
    name: &'static str,
    on_press: Option<M>,
    look: &Look,
) -> Element<'a, M> {
    let radius = tokens::now().control.radius_small;
    let button =
        widget::button::custom(widget::container(icon).center(size)).padding(0).class(veil_class(radius.into(), look)).on_press_maybe(on_press);
    focus::named(button, name, radius, &look.palette).into()
}

/// The mark of the one in use, of several: a ring, thick in the accent when it
/// is this one. As big as a box to tick, and its line the same. `name` is of
/// what it chooses, which is written beside it.
pub fn radio<'a, M: Clone + 'static>(on: bool, name: impl Into<Cow<'a, str>>, on_press: M, look: &Look) -> Element<'a, M> {
    const ON_W: f32 = 5.5;
    let t = &tokens::now().checkbox;
    let radius = t.size / 2.0;
    let (width, color) = if on { (ON_W, chosen_ink(look)) } else { (t.line_w, look.palette.control.ink_3) };
    let mark = plain(widget::Space::new(), Color::TRANSPARENT, Border { radius: radius.into(), width, color }).width(t.size).height(t.size);
    let button = widget::button::custom(mark).padding(0).class(veil_class(radius.into(), look)).on_press(on_press);
    told::chosen(on, focus::named(button, name, radius, &look.palette).no_tip())
}

/// TextButton with `settingsStyle`: 24 px (19 `compact`), a demibold 11 px
/// (9) label and the glyph after it. In light mode a white plate with a
/// soft shadow; in dark, its `surface` lightened (Theme.buttonBg unless the
/// QML passes another).
pub struct TextButton<'a> {
    label: &'a str,
    glyph: Option<&'a str>,
    compact: bool,
    surface: Color,
    filled: bool,
    danger: bool,
    height: Option<f32>,
    radius: Option<f32>,
}

/// Theme.settingsCardBg in dark mode: the `surface` of Applications' buttons.
pub const DARK_CARD_SURFACE: Color = Color::from_rgb(34.0 / 255.0, 34.0 / 255.0, 36.0 / 255.0);

pub fn text_button(label: &str) -> TextButton<'_> {
    TextButton {
        label,
        glyph: None,
        compact: false,
        surface: Color::from_rgb(0.22, 0.22, 0.24),
        filled: false,
        danger: false,
        height: None,
        radius: None,
    }
}

impl<'a> TextButton<'a> {
    pub fn glyph(mut self, name: &'a str) -> Self {
        self.glyph = Some(name);
        self
    }

    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    pub fn surface(mut self, dark: Color) -> Self {
        self.surface = dark;
        self
    }

    /// `filled`: the accent, a white label, the accentOutline hairline and
    /// no plate shadow.
    pub fn filled(mut self) -> Self {
        self.filled = true;
        self
    }

    /// Conditional `.filled()` for toggleable toolbar buttons.
    pub fn filled_if(mut self, on: bool) -> Self {
        self.filled = on;
        self
    }

    /// `danger`: the label in Theme.danger (a failed action's retry).
    pub fn danger(mut self, on: bool) -> Self {
        self.danger = on;
        self
    }

    /// A height other than `ROW_CTL_H` (22 compact): Layout.preferredHeight.
    pub fn height(mut self, h: f32) -> Self {
        self.height = Some(h);
        self
    }

    /// Custom corner radius (e.g. `RADIUS_TOOLBAR` for toolbar buttons).
    pub fn radius(mut self, r: f32) -> Self {
        self.radius = Some(r);
        self
    }

    pub fn view<M: Clone + 'static>(self, on_press: Option<M>, look: &Look) -> Element<'a, M> {
        if nevoa() {
            let kind = if self.filled {
                Kind::Primary
            } else if self.danger {
                // It tries again what failed; it destroys nothing.
                Kind::Stop
            } else {
                Kind::Neutral
            };
            let size = if self.compact { ButtonSize::Small } else { self.height.map_or(ButtonSize::Normal, button_size) };
            let mut new = button(self.label, look.palette).kind(kind).size(size).on_press_maybe(on_press);
            if let Some(name) = self.glyph {
                new = new.icon(crate::icons::glyph_handle(name));
            }
            return new.into();
        }
        // Canonical card-row height (`ROW_CTL_H = 28 px`, or 22 px dense compact).
        let (height, pad, px, icon, weight) = if self.compact {
            (22.0, 9.0, FONT_COMPACT, 10.0, Weight::Medium)
        } else {
            let w = if self.filled { Weight::Semibold } else { Weight::Medium };
            (ROW_CTL_H, BUTTON_PAD_X, FONT_CTL, 12.0, w)
        };
        let height = self.height.unwrap_or(height);
        // Qt.lighter: the HSV value times `k`, hue and saturation kept.
        let lighter = |c: Color, k: f32| Color { r: (c.r * k).min(1.0), g: (c.g * k).min(1.0), b: (c.b * k).min(1.0), a: c.a };
        // Tahoe: the control gray (or the accent), no edge, no shadow.
        let (rest, hover, pressed) = if self.filled {
            let a = look.accent;
            (a, lighter(a, 1.06), lighter(a, 1.0 / 1.12))
        } else {
            (look.control_bg, look.control_hover, look.control_pressed)
        };
        let ink = if self.filled {
            Color::WHITE
        } else if self.danger {
            look.palette.danger
        } else {
            look.fg
        };
        let fg = if on_press.is_some() { ink } else { Color { a: 0.4, ..ink } };
        let mut content = widget::row::with_capacity(2)
            .spacing(4)
            .align_y(Alignment::Center)
            .push(text::<M>(self.label, px, fg, weight).wrapping(Wrapping::None));
        if let Some(name) = self.glyph {
            content = content.push(crate::icons::glyph(name, icon, fg));
        }
        let radius = self.radius.unwrap_or(RADIUS_ROW_CTL);
        let style = move |bg: Color| button_style(bg, fg, radius);
        let button = widget::button::custom(
            widget::container(content)
                .height(height)
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center)
                .padding([0.0, pad]),
        )
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |_, _| style(rest)),
            disabled: Box::new(move |_| style(rest)),
            hovered: Box::new(move |_, _| style(hover)),
            pressed: Box::new(move |_, _| style(pressed)),
        })
        .on_press_maybe(on_press);
        button.into()
    }
}

/// Canonical toolbar action button locked to `TOOLBAR_H` (`28.0 px`) and
/// `RADIUS_TOOLBAR` (`9.0 px`), matching [`segmented_control`] and
/// [`search_field_sized`] to the exact pixel. Chain `.filled()`, `.filled_if(...)`,
/// `.glyph(...)`, or `.danger(...)`, then `.view(on_press, look)`.
pub fn toolbar_button(label: &str) -> TextButton<'_> {
    text_button(label).height(TOOLBAR_H).radius(RADIUS_TOOLBAR)
}

/// Canonical macOS-style segmented control shared by every Settings page.
///
/// Exact geometry:
/// - Outer track height: `TOOLBAR_H` (`28.0 px` = `3 px` padding + `22 px` pill)
/// - Track radius: `RADIUS_TOOLBAR` (`9.0 px`), active pill radius: `RADIUS_SEGMENT_PILL` (`6.5 px`)
/// - Track fill: `look.search_bg`, 1 px `look.card_edge` border
/// - Active pill fill: `Color::WHITE` (light) / `rgba(255,255,255,0.13)` (dark) with Tahoe shadow & 1 px border
/// - Typography: `FONT_CTL` (`12.5 px`, `Weight::Semibold` active, `Weight::Medium` inactive, `Wrapping::None`)
/// - `full_width == true`: each segment takes `Length::FillPortion(1)`; `false`: hugs label with `[0, 12]` padding.
pub fn segmented_control<'a, T: Copy + PartialEq + 'static, M: Clone + 'static>(
    options: &[(T, &'static str)],
    active: T,
    on_select: impl Fn(T) -> M + Copy + 'static,
    full_width: bool,
    look: &Look,
) -> Element<'a, M> {
    segmented_control_enabled(options, active, on_select, full_width, true, look)
}

/// [`segmented_control`] that may be off (`enabled == false`): shown dimmed,
/// nothing reacts.
pub fn segmented_control_enabled<'a, T: Copy + PartialEq + 'static, M: Clone + 'static>(
    options: &[(T, &'static str)],
    active: T,
    on_select: impl Fn(T) -> M,
    full_width: bool,
    enabled: bool,
    look: &Look,
) -> Element<'a, M> {
    if nevoa() {
        let items = options.iter().map(|&(value, says)| (Cow::Borrowed(says), value == active, on_select(value))).collect();
        let new = lume_ui::shell::segmented::segmented(items, look.palette).enabled(enabled);
        return if full_width { new.fill() } else { new }.view();
    }
    const TRACK_PAD: f32 = 3.0;
    const PILL_H: f32 = TOOLBAR_H - 2.0 * TRACK_PAD;

    let dark = look.dark;
    // Off: the chosen pill fades with the labels, and casts no shadow.
    let fade = if enabled { 1.0 } else { 0.45 };
    let pill_fill = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.13 * fade) } else { Color::from_rgba(1.0, 1.0, 1.0, fade) };
    let pill_edge = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.12) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.08) };
    let hover_bg = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.06) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.045) };
    let pressed_bg = if dark { Color::from_rgba(1.0, 1.0, 1.0, 0.10) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.08) };
    let dim = |c: Color| if enabled { c } else { Color { a: c.a * 0.45, ..c } };
    let fg_active = dim(look.fg);
    let fg_inactive = dim(look.fg_subtle);

    let items: Vec<Element<'a, M>> = options
        .iter()
        .map(|&(val, caption)| {
            let is_active = val == active;
            let fg = if is_active { fg_active } else { fg_inactive };
            let weight = if is_active { Weight::Semibold } else { Weight::Medium };
            let lbl = text::<M>(caption, FONT_CTL, fg, weight).wrapping(Wrapping::None);

            let mut inner = widget::container(lbl)
                .height(PILL_H)
                .padding(if full_width { [0.0, 8.0] } else { [0.0, 12.0] })
                .align_x(Horizontal::Center)
                .align_y(Vertical::Center);
            if full_width {
                inner = inner.width(Length::Fill);
            }
            if is_active {
                inner = inner.class(cosmic::style::Container::Custom(Box::new(move |_| {
                    cosmic::iced::widget::container::Style {
                        background: Some(Background::Color(pill_fill)),
                        border: Border { radius: RADIUS_SEGMENT_PILL.into(), width: 1.0, color: pill_edge },
                        shadow: cosmic::iced::Shadow {
                            color: Color::from_rgba(0.0, 0.0, 0.0, if !enabled { 0.0 } else if dark { 0.28 } else { 0.10 }),
                            offset: cosmic::iced::Vector::new(0.0, 1.0),
                            blur_radius: 3.0,
                        },
                        ..Default::default()
                    }
                })));
            }

            let mk_btn = move |bg: Option<Color>, text_fg: Color| {
                let mut s = widget::button::Style::new();
                s.background = bg.map(Background::Color);
                s.border_radius = RADIUS_SEGMENT_PILL.into();
                s.text_color = Some(text_fg);
                s.icon_color = Some(text_fg);
                s
            };
            let mut btn = widget::button::custom(inner)
                .padding(0)
                .class(cosmic::style::Button::Custom {
                    active: Box::new(move |_, _| mk_btn(None, fg)),
                    disabled: Box::new(move |_| mk_btn(None, fg)),
                    hovered: Box::new(move |_, _| {
                        if is_active {
                            mk_btn(None, fg_active)
                        } else {
                            mk_btn(Some(hover_bg), fg_active)
                        }
                    }),
                    pressed: Box::new(move |_, _| {
                        if is_active {
                            mk_btn(None, fg_active)
                        } else {
                            mk_btn(Some(pressed_bg), fg_active)
                        }
                    }),
                })
                .on_press_maybe(enabled.then(|| on_select(val)));
            if full_width {
                btn = btn.width(Length::FillPortion(1));
            }
            told::chosen(is_active, btn)
        })
        .collect();

    let mut row = widget::row::with_children(items).spacing(2).align_y(Alignment::Center);
    if full_width {
        row = row.width(Length::Fill);
    }

    let track_bg = look.search_bg;
    let track_edge = look.card_edge;
    let mut track = widget::container(row)
        .padding(TRACK_PAD)
        .height(TOOLBAR_H)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(track_bg)),
            border: Border { radius: RADIUS_TOOLBAR.into(), width: 1.0, color: track_edge },
            ..Default::default()
        })));
    if full_width {
        track = track.width(Length::Fill);
    }
    track.into()
}

/// A capsule badge ("In use", "Default"): the accent on Theme.accentSoftBg,
/// `pad` px at both ends, `height` tall. `alpha` fades it with its row.
pub fn badge<'a, M: 'a>(label_text: &'a str, pad: f32, height: f32, alpha: f32, look: &Look) -> Element<'a, M> {
    if nevoa() {
        // Faded with its row, it has the label's own form and height.
        let mut p = look.palette;
        p.accent.a *= alpha;
        p.control.chosen.a *= alpha;
        return lume_ui::shell::label::label(label_text, lume_ui::shell::label::Kind::Accent, p).into();
    }
    let bg = if look.dark {
        Color { a: 0.22 * alpha, ..look.accent }
    } else {
        Color { a: 0.90 * alpha, ..crate::look::mix(look.accent, Color::WHITE, 0.10) }
    };
    let ink = Color { a: alpha, ..look.accent };
    plain(
        widget::container(text::<M>(label_text, 10.0, ink, Weight::Semibold).wrapping(Wrapping::None)).center_y(height),
        bg,
        Border { radius: (height / 2.0).into(), ..Default::default() },
    )
    .padding([0.0, pad])
    .height(height)
    .into()
}

/// The pop-up while its row is disabled: the option and the badge at 40 %,
/// nothing to open.
pub fn select_disabled<'a, M: Clone + 'static>(option: &'a str, look: &Look) -> Element<'a, M> {
    if nevoa() {
        return lume_ui::shell::select::select(option, false, None, Length::Shrink, look.palette);
    }
    let fg = Color { a: 0.4, ..look.fg };
    let content = widget::row::with_children(vec![label(option, FONT_ROW, fg), caret(look, 0.4)])
        .spacing(6)
        .align_y(Alignment::Center);
    widget::container(content).height(ROW_CTL_H).align_y(Vertical::Center).padding(Padding { left: 6.0, ..Padding::ZERO }).into()
}

/// The search field of a page: canonical `TOOLBAR_H` (`28 px`) height and
/// `RADIUS_TOOLBAR` (`9 px`) radius.
pub fn search_field<'a, M: Clone + 'static>(
    placeholder: &'a str,
    value: &'a str,
    on_input: impl Fn(String) -> M + 'a,
    look: &Look,
) -> Element<'a, M> {
    search_field_sized(placeholder, value, on_input, None, TOOLBAR_H, look)
}

/// `input` as a search is in the new look: the shared field, which shows the
/// focus, a lens before the words and, with `clear`, a × after them. `in_bar`:
/// as tall as what is in the window's bar.
pub fn search_box<'a, M: Clone + 'static>(input: widget::TextInput<'a, M>, clear: Option<M>, in_bar: bool, look: &Look) -> Element<'a, M> {
    let faint = look.fg_subtle;
    let mut input = input.leading_icon(crate::icons::glyph("search", 14.0, faint)).width(Length::Fill);
    if let Some(clear) = clear {
        // No taller than the line: the field would grow with it.
        let side = lume_ui::text::Style::Body.line_height().min(18.0);
        let cross = widget::container(crate::icons::glyph("xmark", 11.0, faint)).center(side);
        let cross = widget::mouse_area(cross).interaction(cosmic::iced::mouse::Interaction::Pointer).on_press(clear);
        input = input.trailing_icon(told::called("Clear", cross));
    }
    let field = if in_bar { lume_ui::shell::field::on_bar } else { lume_ui::shell::field::field };
    field(input, false, look.palette).into()
}

/// A search field `height` tall, styled with the same squircle capsule as the
/// sidebar search field (`RADIUS_TOOLBAR` at `TOOLBAR_H`).
pub fn search_field_sized<'a, M: Clone + 'static>(
    placeholder: &'a str,
    value: &'a str,
    on_input: impl Fn(String) -> M + 'a,
    on_clear: Option<M>,
    height: f32,
    look: &Look,
) -> Element<'a, M> {
    if nevoa() {
        let input = widget::text_input(placeholder, value).on_input(on_input);
        return search_box(input, on_clear.filter(|_| !value.is_empty()), false, look);
    }
    let radius = if height >= 28.0 { RADIUS_TOOLBAR } else { (height * 0.36).min(RADIUS_TOOLBAR) };
    let input_px = scaled_px(FONT_CTL);
    let line = line_px(input_px);
    let input = widget::text_input(placeholder, value)
        .on_input(on_input)
        .style(field_style(FieldEdge::Capsule, look))
        .size(input_px)
        .line_height(cosmic::iced::widget::text::LineHeight::Absolute(line.into()))
        .padding(0)
        .width(Length::Fill);
    let mut row = widget::row::with_capacity(3)
        .push(crate::icons::glyph("search", 13.0, look.fg_subtle))
        .push(input)
        .spacing(7)
        .align_y(Alignment::Center);
    if let (Some(clear), false) = (on_clear, value.is_empty()) {
        let hover = look.control_hover;
        let round = move |bg: Color| button_style(bg, Color::TRANSPARENT, 9.0);
        let button = widget::button::custom(crate::icons::glyph("xmark", 12.0, look.fg_subtle))
            .width(18)
            .height(18)
            .padding(3)
            .class(cosmic::style::Button::Custom {
                active: Box::new(move |_, _| round(Color::TRANSPARENT)),
                disabled: Box::new(move |_| round(Color::TRANSPARENT)),
                hovered: Box::new(move |_, _| round(hover)),
                pressed: Box::new(move |_, _| round(hover)),
            })
            .on_press(clear);
        row = row.push(told::called("Clear", button));
    }
    let (bg, edge) = (look.search_bg, look.card_edge);
    widget::container(row)
        .height(height)
        .width(Length::Fill)
        .padding([0, 10])
        .align_y(Alignment::Center)
        .class(cosmic::style::Container::Custom(Box::new(move |_| cosmic::iced::widget::container::Style {
            background: Some(Background::Color(bg)),
            border: Border { radius: radius.into(), width: 1.0, color: edge },
            ..Default::default()
        })))
        .into()
}

/// Bench only (`LUME_SETTINGS_DEMO_OPEN`, see `profile::demo_open`): the
/// first of these to draw gets one left click at its center, so a headless
/// compositor with no pointer shows its dropdown open; with `=hover` it is
/// drawn with the pointer at its center instead. Otherwise inert: it
/// shares its child's tree and forwards everything.
pub fn demo_open<'a, M: 'a>(content: Element<'a, M>) -> Element<'a, M> {
    Element::new(DemoOpen { content, pointer: None })
}

/// Bench only (`LUME_SETTINGS_DEMO_POINTER=x,y`, `profile::demo_pointer`):
/// the whole window acts as if the pointer rested at (x, y) logical px,
/// so a headless compositor can show hover states.
pub fn demo_pointer<'a, M: 'a>(content: Element<'a, M>, at: cosmic::iced::Point) -> Element<'a, M> {
    Element::new(DemoOpen { content, pointer: Some(at) })
}

static DEMO_PRESSED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
static DEMO_MOVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

struct DemoOpen<'a, M> {
    content: Element<'a, M>,
    /// The pointer to pretend (demo_pointer); None: demo_open's click.
    pointer: Option<cosmic::iced::Point>,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for DemoOpen<'a, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(tree, renderer, limits)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, tree, cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, tree, out);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let cursor = if let Some(at) = self.pointer {
            cosmic::iced::mouse::Cursor::Available(at)
        } else if crate::profile::demo_hover() {
            cosmic::iced::mouse::Cursor::Available(layout.bounds().center())
        } else {
            cursor
        };
        self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    }

    fn tag(&self) -> cosmic::iced::advanced::widget::tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> cosmic::iced::advanced::widget::tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&mut self, tree: &mut Tree) {
        self.content.as_widget_mut().diff(tree);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(tree, layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        use cosmic::iced::{Event, mouse, window};
        use std::sync::atomic::Ordering;
        if let Some(at) = self.pointer {
            // Every event sees the pointer there; the first redraw also
            // tells the widgets that track it by events (mouse areas).
            let at_cursor = mouse::Cursor::Available(at);
            if matches!(event, Event::Window(window::Event::RedrawRequested(_)))
                && !DEMO_MOVED.swap(true, Ordering::Relaxed)
            {
                let moved = Event::Mouse(mouse::Event::CursorMoved { position: at });
                self.content.as_widget_mut().update(tree, &moved, layout, at_cursor, renderer, clipboard, shell, viewport);
                shell.request_redraw();
            }
            self.content.as_widget_mut().update(tree, event, layout, at_cursor, renderer, clipboard, shell, viewport);
            return;
        }
        if matches!(event, Event::Window(window::Event::RedrawRequested(_)))
            && layout.bounds().width > 0.0
            && !crate::profile::demo_hover()
            && !DEMO_PRESSED.swap(true, Ordering::Relaxed)
        {
            let at = mouse::Cursor::Available(layout.bounds().center());
            for e in [mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left)] {
                self.content.as_widget_mut().update(tree, &Event::Mouse(e), layout, at, renderer, clipboard, shell, viewport);
            }
            shell.request_redraw();
        }
        self.content.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        let cursor = self.pointer.map_or(cursor, cosmic::iced::mouse::Cursor::Available);
        self.content.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(tree, layout, renderer, viewport, translation)
    }
}

/// A row that lays `color` (radius `radius`) under its content while the
/// pointer is over it: QML's `HoverHandler` + `color: hovered ? … :
/// "transparent"`, with no message round trip.
pub fn hover_bg<'a, M: 'a>(content: impl Into<Element<'a, M>>, color: Color, radius: f32) -> Element<'a, M> {
    Element::new(HoverBg { content: content.into(), color, radius })
}

/// Theme.rowHoverBg: black 5.5 % (light), white 6 % (dark).
pub fn row_hover_color(look: &Look) -> Color {
    if nevoa() {
        return look.palette.card.row_hover;
    }
    if look.dark { Color::from_rgba(1.0, 1.0, 1.0, 0.04) } else { Color::from_rgba(0.0, 0.0, 0.0, 0.028) }
}

struct HoverBg<'a, M> {
    content: Element<'a, M>,
    color: Color,
    radius: f32,
}

#[derive(Default)]
struct HoverState(bool);

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for HoverBg<'a, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn tag(&self) -> cosmic::iced::advanced::widget::tree::Tag {
        cosmic::iced::advanced::widget::tree::Tag::of::<HoverState>()
    }

    fn state(&self) -> cosmic::iced::advanced::widget::tree::State {
        cosmic::iced::advanced::widget::tree::State::new(HoverState::default())
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use cosmic::iced::advanced::Renderer as _;
        if cursor.is_over(layout.bounds()) {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: layout.bounds(),
                    border: Border { radius: self.radius.into(), ..Default::default() },
                    ..Default::default()
                },
                Background::Color(self.color),
            );
        }
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        // Redraw only when the pointer crosses the row's edge.
        let over = cursor.is_over(layout.bounds());
        let state = tree.state.downcast_mut::<HoverState>();
        if state.0 != over {
            state.0 = over;
            shell.request_redraw();
        }
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// Exact One UI / LumeOS superellipse squircle silhouette used on the Dock (`lume_icons.rs`).
const SQUIRCLE: &str = "M 50 0 C 87 0 100 13 100 50 C 100 87 87 100 50 100 C 13 100 0 87 0 50 C 0 13 13 0 50 0 Z";

/// Cached One UI continuous superellipse squircle SVG plates (exact path from
/// `docs/settings-lume.html` `#oneuiSquircleClip`), keyed by `(top_rgb, bot_rgb,
/// active, dark_rim)` so frames allocate nothing.
fn squircle_svg(top_rgb: u32, bot_rgb: u32, active: bool, dark_rim: bool) -> widget::svg::Handle {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<(u32, u32, bool, bool), widget::svg::Handle>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (top_rgb, bot_rgb, active, dark_rim);
    let mut guard = map.lock().unwrap();
    if let Some(h) = guard.get(&key) {
        return h.clone();
    }
    const PATH: &str = SQUIRCLE;
    const RIM: &str = "M 50 1 C 86.5 1 99 13.5 99 50 C 99 86.5 86.5 99 50 99 C 13.5 99 1 86.5 1 50 C 1 13.5 13.5 1 50 1 Z";
    let svg = if active {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="{PATH}" fill="#ffffff" fill-opacity="0.22"/></svg>"##
        )
    } else {
        let rim = if dark_rim {
            format!(r##"<path d="{RIM}" fill="none" stroke="#ffffff" stroke-opacity="0.16" stroke-width="1.8"/>"##)
        } else {
            format!(r##"<path d="{RIM}" fill="none" stroke="#ffffff" stroke-opacity="0.18" stroke-width="1.4"/>"##)
        };
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><defs><clipPath id="sq"><path d="{PATH}"/></clipPath><linearGradient id="g" x1="15%" y1="6%" x2="85%" y2="96%"><stop offset="0%" stop-color="#{top_rgb:06x}"/><stop offset="100%" stop-color="#{bot_rgb:06x}"/></linearGradient><linearGradient id="sh" x1="0%" y1="0%" x2="0%" y2="55%"><stop offset="0%" stop-color="#ffffff" stop-opacity="0.18"/><stop offset="100%" stop-color="#ffffff" stop-opacity="0"/></linearGradient></defs><g clip-path="url(#sq)"><rect width="100" height="100" fill="url(#g)"/><rect width="100" height="54" fill="url(#sh)"/></g>{rim}</svg>"##
        )
    };
    let handle = widget::svg::Handle::from_memory(svg.into_bytes());
    guard.insert(key, handle.clone());
    handle
}

/// The same silhouette in one colour.
fn squircle_flat(rgb: u32) -> widget::svg::Handle {
    let svg = format!(r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><path d="{SQUIRCLE}" fill="#{rgb:06x}"/></svg>"##);
    widget::svg::Handle::from_memory(svg.into_bytes())
}

/// Renders `content` centered on a true One UI superellipse squircle gradient plate
/// in the current layer (no `Stack`).
pub fn squircle_gradient<'a, M: 'a>(top_rgb: u32, bot_rgb: u32, size: f32, content: Element<'a, M>) -> Element<'a, M> {
    Element::new(SvgPlate {
        plate: squircle_svg(top_rgb, bot_rgb, false, false),
        size,
        content: widget::container(content).center(size).into(),
    })
}

/// A LumeOS One UI squircle sidebar/page icon tile (`22x22` in sidebar, `26x26`
/// in General, translucent white squircle when the parent sidebar row is active).
pub fn tile<'a, M: 'a>(info: &crate::sections::Info, size: f32, radius: f32, dark: bool) -> Element<'a, M> {
    tile_state(info, size, radius, dark, false)
}

pub fn tile_state<'a, M: 'a>(info: &crate::sections::Info, size: f32, _radius: f32, dark: bool, active: bool) -> Element<'a, M> {
    let tint = info.color();
    let top = crate::look::mix(Color::WHITE, tint, 0.14);
    let top_rgb = (((top.r * 255.0).round() as u32) << 16)
        | (((top.g * 255.0).round() as u32) << 8)
        | ((top.b * 255.0).round() as u32);
    let glyph: Element<'a, M> = match lume_ui::symbol::Symbol::named(info.sf) {
        Some(sym) => lume_ui::symbol::symbol(sym, (size * 0.54).round(), Weight::Medium)
            .class(cosmic::style::Text::Color(Color::WHITE))
            .into(),
        None => widget::icon(crate::icons::section_glyph(info))
            .size((size * 0.56).round() as u16)
            .class(cosmic::theme::Svg::custom(|_| cosmic::iced::widget::svg::Style { color: Some(Color::WHITE) }))
            .into(),
    };
    Element::new(SvgPlate {
        // Flat, and of its own colour also on the row in use, in the new look.
        plate: if nevoa() { squircle_flat(info.tint) } else { squircle_svg(top_rgb, info.tint, active, dark && !active) },
        size,
        content: widget::container(glyph).center(size).into(),
    })
}

/// Draws a square SVG plate beneath `content` in the same GPU layer (SVG sits
/// in the `images` sublayer ahead of text and in submission order ahead of any
/// inner SVG icon).
struct SvgPlate<'a, M> {
    plate: widget::svg::Handle,
    size: f32,
    content: Element<'a, M>,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for SvgPlate<'a, M> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(self.size), Length::Fixed(self.size))
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let fixed = layout::Limits::new(Size::ZERO, Size::new(self.size, self.size));
        let bounds = limits.resolve(Length::Fixed(self.size), Length::Fixed(self.size), Size::ZERO);
        let child = self.content.as_widget_mut().layout(&mut tree.children[0], renderer, &fixed);
        layout::Node::with_children(bounds, vec![child])
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let Some(at) = layout.children().next() else { return cosmic::iced_accessibility::A11yTree::default() };
        self.content.as_widget().a11y_nodes(at, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        if let Some(at) = layout.children().next() {
            self.content.as_widget().a11y_covers(at, &tree.children[0], out);
        }
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use cosmic::iced::advanced::svg::{Renderer as _, Svg};
        let bounds = layout.bounds();
        if bounds.intersects(viewport) {
            renderer.draw_svg(
                Svg {
                    handle: self.plate.clone(),
                    color: None,
                    rotation: cosmic::iced::Radians(0.0),
                    opacity: 1.0,
                    border_radius: [0.0; 4],
                    snap: true,
                },
                bounds,
                bounds,
            );
            let child_layout = layout.children().next().unwrap();
            self.content.as_widget().draw(&tree.children[0], renderer, theme, style, child_layout, cursor, viewport);
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        let child_layout = layout.children().next().unwrap();
        self.content.as_widget_mut().operate(&mut tree.children[0], child_layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let child_layout = layout.children().next().unwrap();
        self.content.as_widget_mut().update(&mut tree.children[0], event, child_layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        let child_layout = layout.children().next().unwrap();
        self.content.as_widget().mouse_interaction(&tree.children[0], child_layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let child_layout = layout.children().next().unwrap();
        self.content.as_widget_mut().overlay(&mut tree.children[0], child_layout, renderer, viewport, translation)
    }
}

/// LumeOS circular icon button style (full pill radius + subtle 1 px glass edge).
pub fn round_button_class(look: &Look, radius: f32) -> cosmic::style::Button {
    if nevoa() {
        return plate_class(look, radius);
    }
    let (bg, hover, pressed, edge, fg) = (
        look.control_bg,
        look.control_hover,
        look.control_pressed,
        look.card_edge,
        look.fg,
    );
    let make = move |fill: Color, border_color: Color| {
        let mut s = widget::button::Style::new();
        s.background = Some(Background::Color(fill));
        s.border_radius = radius.into();
        s.border_width = 1.0;
        s.border_color = border_color;
        s.text_color = Some(fg);
        s.icon_color = Some(fg);
        s
    };
    cosmic::style::Button::Custom {
        active: Box::new(move |_, _| make(bg, edge)),
        disabled: Box::new(move |_| make(bg, edge)),
        hovered: Box::new(move |_, _| make(hover, edge)),
        pressed: Box::new(move |_, _| make(pressed, edge)),
    }
}

/// Animated 8-spoke macOS/LumeOS activity spinner (advance `step` every ~85 ms).
pub fn spinner<'a, M: 'a>(size: f32, step: u8, color: Color) -> Element<'a, M> {
    told::drawing(cosmic::iced::widget::canvas::Canvas::new(SpinnerProgram { step, color }).width(size).height(size))
}

struct SpinnerProgram {
    step: u8,
    color: Color,
}

impl<M> cosmic::iced::widget::canvas::Program<M, cosmic::Theme, cosmic::Renderer> for SpinnerProgram {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &cosmic::Renderer,
        _theme: &cosmic::Theme,
        bounds: cosmic::iced::Rectangle,
        _cursor: cosmic::iced::mouse::Cursor,
    ) -> Vec<cosmic::iced::widget::canvas::Geometry<cosmic::Renderer>> {
        use cosmic::iced::widget::canvas::{Frame, LineCap, Path, Stroke};
        use std::f32::consts::TAU;

        let mut frame = Frame::new(renderer, bounds.size());
        let cx = bounds.width / 2.0;
        let cy = bounds.height / 2.0;
        let r_outer = bounds.width.min(bounds.height) * 0.44;
        let r_inner = r_outer * 0.46;
        let lw = (bounds.width.min(bounds.height) * 0.125).max(1.5);
        const SPOKES: u8 = 8;

        for i in 0..SPOKES {
            let angle = (f32::from(i) / f32::from(SPOKES)) * TAU - std::f32::consts::FRAC_PI_2;
            let dist = (SPOKES + (self.step % SPOKES) - i) % SPOKES;
            let alpha = 0.18 + 0.82 * (1.0 - f32::from(dist) / f32::from(SPOKES));
            let p0 = cosmic::iced::Point::new(cx + angle.cos() * r_inner, cy + angle.sin() * r_inner);
            let p1 = cosmic::iced::Point::new(cx + angle.cos() * r_outer, cy + angle.sin() * r_outer);
            frame.stroke(
                &Path::line(p0, p1),
                Stroke::default()
                    .with_color(Color { a: self.color.a * alpha, ..self.color })
                    .with_width(lw)
                    .with_line_cap(LineCap::Round),
            );
        }
        vec![frame.into_geometry()]
    }
}

/// Vertical `FastWheel` with top/bottom edge-fade gradient strips computed
/// during `draw()` from the scrolled viewport — zero scroll messages and zero
/// window rebuilds while scrolling.
pub fn edge_fade_scroll<'a, M: 'a>(
    content: impl Into<Element<'a, M>>,
    locked: bool,
    plate: Color,
    top_reach: f32,
    bottom_reach: f32,
    fade_height: f32,
) -> Element<'a, M> {
    let data = std::rc::Rc::new(ScrollSpyData::default());
    let spy = Element::new(ScrollSpy { content: content.into(), data: std::rc::Rc::clone(&data) });
    let list = lume_ui::shell::fast_wheel::fast_wheel(spy)
        .locked(locked)
        .height(Length::Fill);
    Element::new(EdgeFadeScroll {
        inner: list.into(),
        data,
        plate,
        top_reach,
        bottom_reach,
        fade_height,
    })
}

#[derive(Default)]
struct ScrollSpyData {
    base_y: std::cell::Cell<f32>,
    offset: std::cell::Cell<f32>,
    content_h: std::cell::Cell<f32>,
}

struct ScrollSpy<'a, M> {
    content: Element<'a, M>,
    data: std::rc::Rc<ScrollSpyData>,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for ScrollSpy<'a, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.data.offset.set((viewport.y - self.data.base_y.get()).max(0.0));
        self.data.content_h.set(layout.bounds().height);
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

struct EdgeFadeScroll<'a, M> {
    inner: Element<'a, M>,
    data: std::rc::Rc<ScrollSpyData>,
    plate: Color,
    top_reach: f32,
    bottom_reach: f32,
    fade_height: f32,
}

/// Top-to-bottom linear gradient matching `lume_ui::shell::edge_fade::fade_gradient`.
fn edge_fade_gradient(plate: Color, strength: f32, at_top: bool) -> cosmic::iced::Gradient {
    use cosmic::iced::gradient::Linear;
    use cosmic::iced::{Gradient, Radians};
    let solid = Color { a: plate.a * strength.clamp(0.0, 1.0), ..plate };
    let clear = Color { a: 0.0, ..plate };
    let (top_color, bottom_color) = if at_top { (solid, clear) } else { (clear, solid) };
    Gradient::Linear(Linear::new(Radians(std::f32::consts::PI)).add_stop(0.0, top_color).add_stop(1.0, bottom_color))
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for EdgeFadeScroll<'a, M> {
    fn size(&self) -> Size<Length> {
        self.inner.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.inner.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.inner)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.inner));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.inner.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.inner.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.inner.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use cosmic::iced::advanced::Renderer as _;

        let bounds = layout.bounds();
        let Some(visible_bounds) = bounds.intersection(viewport) else {
            return;
        };

        self.data.base_y.set(visible_bounds.y);
        self.data.offset.set(0.0);
        self.data.content_h.set(0.0);
        self.inner.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);

        let h = self.fade_height.min(bounds.height).max(0.0);
        if h <= 0.0 {
            return;
        }
        let max_offset = (self.data.content_h.get() - bounds.height).max(0.0);
        if max_offset <= 0.5 {
            return;
        }
        let offset = self.data.offset.get().clamp(0.0, max_offset);
        let top = if self.top_reach <= 0.0 {
            if offset > 0.5 { 1.0 } else { 0.0 }
        } else {
            (offset / self.top_reach).clamp(0.0, 1.0)
        };
        let rem = (max_offset - offset).max(0.0);
        let bottom = if rem <= 0.5 {
            0.0
        } else if self.bottom_reach <= 0.0 {
            1.0
        } else {
            (rem / self.bottom_reach).clamp(0.0, 1.0)
        };
        if top <= 0.0 && bottom <= 0.0 {
            return;
        }

        // On glass there is no plate to fade into: more of it would only show
        // as a band. What scrolled away ends at a hairline, and in the new look
        // at nothing: it is cut there.
        if self.plate.a < 1.0 {
            if top > 0.0 && !nevoa() {
                let ink = if theme.cosmic().is_dark { Color::WHITE } else { Color::BLACK };
                renderer.with_layer(visible_bounds, |renderer| {
                    renderer.fill_quad(
                        renderer::Quad { bounds: Rectangle { height: 1.0, ..bounds }, ..Default::default() },
                        Color { a: 0.09 * top, ..ink },
                    );
                });
            }
            return;
        }

        renderer.with_layer(visible_bounds, |renderer| {
            if top > 0.0 {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: Rectangle { height: h, ..bounds },
                        ..Default::default()
                    },
                    Background::Gradient(edge_fade_gradient(self.plate, top, true)),
                );
            }
            if bottom > 0.0 {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: Rectangle { y: bounds.y + bounds.height - h, height: h, ..bounds },
                        ..Default::default()
                    },
                    Background::Gradient(edge_fade_gradient(self.plate, bottom, false)),
                );
            }
        });
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.inner.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.inner.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.inner.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.inner.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// Draws a 1 px hairline along the top edge of `content` (inset by `left`/`right`)
/// in the same GPU layer, replacing a per-row `Stack`.
pub fn top_divider<'a, M: 'a>(content: Element<'a, M>, left: f32, right: f32, color: Color) -> Element<'a, M> {
    Element::new(TopDivider { content, left, right, color })
}

struct TopDivider<'a, M> {
    content: Element<'a, M>,
    left: f32,
    right: f32,
    color: Color,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for TopDivider<'a, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use cosmic::iced::advanced::Renderer as _;
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
        let b = layout.bounds();
        let w = (b.width - self.left - self.right).max(0.0);
        if w > 0.0 && b.intersects(viewport) {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle { x: b.x + self.left, y: b.y, width: w, height: 1.0 },
                    ..Default::default()
                },
                Background::Color(self.color),
            );
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// `parts` in a row, `spacing` apart, where the last has what it asks for: what
/// the room lacks is taken from the first of them.
pub fn last_whole<'a, M: 'a>(parts: Vec<Element<'a, M>>, spacing: f32) -> Element<'a, M> {
    Element::new(LastWhole { parts, spacing })
}

struct LastWhole<'a, M> {
    parts: Vec<Element<'a, M>>,
    spacing: f32,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for LastWhole<'_, M> {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Shrink, Length::Shrink)
    }

    fn children(&self) -> Vec<Tree> {
        self.parts.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.parts);
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let room = limits.max();
        let mut left = (room.width - self.spacing * self.parts.len().saturating_sub(1) as f32).max(0.0);
        // The last has what it asks for, and the first what is left.
        let mut nodes: Vec<_> = self.parts.iter_mut().zip(&mut tree.children).rev().map(|(part, tree)| {
            let node = part.as_widget_mut().layout(tree, renderer, &layout::Limits::new(Size::ZERO, Size::new(left, room.height)));
            left = (left - node.size().width).max(0.0);
            node
        }).collect();
        nodes.reverse();
        let height = nodes.iter().map(|n| n.size().height).fold(0.0, f32::max);
        let mut x = 0.0;
        let nodes = nodes.into_iter().map(|node| {
            let size = node.size();
            let at = cosmic::iced::Point::new(x, (height - size.height) / 2.0);
            x += size.width + self.spacing;
            node.move_to(at)
        });
        let nodes: Vec<_> = nodes.collect();
        layout::Node::with_children(Size::new((x - self.spacing).max(0.0), height), nodes)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let parts = self.parts.iter().zip(&tree.children).zip(layout.children());
        cosmic::iced_accessibility::A11yTree::join(parts.map(|((part, tree), layout)| part.as_widget().a11y_nodes(layout, tree, cursor)))
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let parts = self.parts.iter().zip(&tree.children).zip(layout.children());
        parts.for_each(|((part, tree), layout)| part.as_widget().a11y_covers(layout, tree, out));
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        for ((part, tree), layout) in self.parts.iter().zip(&tree.children).zip(layout.children()) {
            part.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
        }
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        for ((part, tree), layout) in self.parts.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            part.as_widget_mut().operate(tree, layout, renderer, operation);
        }
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        for ((part, tree), layout) in self.parts.iter_mut().zip(&mut tree.children).zip(layout.children()) {
            part.as_widget_mut().update(tree, event, layout, cursor, renderer, clipboard, shell, viewport);
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        let parts = self.parts.iter().zip(&tree.children).zip(layout.children());
        parts.map(|((part, tree), layout)| part.as_widget().mouse_interaction(tree, layout, cursor, viewport, renderer)).max().unwrap_or_default()
    }
}

/// Paints the 84 px smooth cubic top-fade backdrop directly beneath `header`
/// in the same layer while keeping `header`'s exact 54 px layout/hit bounds
/// so clicks in the lower fade tail pass through to the scrolled body.
pub fn top_fade_header<'a, M: 'a>(header: Element<'a, M>, bg: Color, fade_height: f32) -> Element<'a, M> {
    Element::new(TopFadeHeader { header, bg, fade_height })
}

struct TopFadeHeader<'a, M> {
    header: Element<'a, M>,
    bg: Color,
    fade_height: f32,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for TopFadeHeader<'a, M> {
    fn size(&self) -> Size<Length> {
        self.header.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.header.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.header)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.header));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.header.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.header.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.header.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use cosmic::iced::advanced::Renderer as _;
        use cosmic::iced::gradient::Linear;
        use cosmic::iced::{Gradient, Radians};

        let b = layout.bounds();
        let bg = self.bg;
        let at = |a: f32| Color { a: bg.a * a, ..bg };
        let grad = Gradient::Linear(
            Linear::new(Radians(std::f32::consts::PI))
                .add_stop(0.00, at(1.00))
                .add_stop(0.42, at(0.96))
                .add_stop(0.52, at(0.93))
                .add_stop(0.61, at(0.74))
                .add_stop(0.71, at(0.50))
                .add_stop(0.81, at(0.26))
                .add_stop(0.90, at(0.07))
                .add_stop(1.00, at(0.00)),
        );
        renderer.fill_quad(
            renderer::Quad {
                bounds: Rectangle { height: self.fade_height, ..b },
                ..Default::default()
            },
            Background::Gradient(grad),
        );
        self.header.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.header.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.header.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.header.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.header.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// Draws a purely decorative `overlay` over `base` in the same GPU layer
/// without a `Stack` (events, focus, and sizing follow `base`).
pub fn decorative_overlay<'a, M: 'a>(base: Element<'a, M>, overlay: Element<'a, M>) -> Element<'a, M> {
    Element::new(DecorativeOverlay { children: [base, overlay] })
}

struct DecorativeOverlay<'a, M> {
    children: [Element<'a, M>; 2],
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for DecorativeOverlay<'a, M> {
    fn size(&self) -> Size<Length> {
        self.children[0].as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.children[0].as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.children[0]), Tree::new(&self.children[1])]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.children);
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let base = self.children[0].as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        let size = base.size();
        let over_limits = layout::Limits::new(Size::ZERO, size);
        let over = self.children[1].as_widget_mut().layout(&mut tree.children[1], renderer, &over_limits);
        layout::Node::with_children(size, vec![base, over])
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let parts = self.children.iter().zip(&tree.children).zip(layout.children());
        cosmic::iced_accessibility::A11yTree::join(parts.map(|((part, tree), layout)| part.as_widget().a11y_nodes(layout, tree, cursor)))
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let parts = self.children.iter().zip(&tree.children).zip(layout.children());
        parts.for_each(|((part, tree), layout)| part.as_widget().a11y_covers(layout, tree, out));
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let mut kids = layout.children();
        let base_layout = kids.next().unwrap();
        let over_layout = kids.next().unwrap();
        self.children[0].as_widget().draw(&tree.children[0], renderer, theme, style, base_layout, cursor, viewport);
        self.children[1].as_widget().draw(&tree.children[1], renderer, theme, style, over_layout, cursor, viewport);
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        let base_layout = layout.children().next().unwrap();
        self.children[0].as_widget_mut().operate(&mut tree.children[0], base_layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let base_layout = layout.children().next().unwrap();
        self.children[0].as_widget_mut().update(&mut tree.children[0], event, base_layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        let base_layout = layout.children().next().unwrap();
        self.children[0].as_widget().mouse_interaction(&tree.children[0], base_layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let base_layout = layout.children().next().unwrap();
        self.children[0].as_widget_mut().overlay(&mut tree.children[0], base_layout, renderer, viewport, translation)
    }
}

/// Thumbnail wrapper (Wallpapers) that paints an active/hover ring and optional
/// corner badges in a single overlay layer ONLY when visible — unselected,
/// unhovered tiles without badges push 0 extra layers and emit 0 hover messages.
pub fn tile_overlay<'a, M: 'a>(
    base: Element<'a, M>,
    badges: Option<Element<'a, M>>,
    radius: f32,
    active_ring: Option<(f32, Color)>,
    hover_ring: (f32, Color),
) -> Element<'a, M> {
    let mut children = Vec::with_capacity(if badges.is_some() { 2 } else { 1 });
    children.push(base);
    if let Some(b) = badges {
        children.push(b);
    }
    Element::new(TileOverlay { children, radius, active_ring, hover_ring })
}

struct TileOverlay<'a, M> {
    children: Vec<Element<'a, M>>,
    radius: f32,
    active_ring: Option<(f32, Color)>,
    hover_ring: (f32, Color),
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for TileOverlay<'a, M> {
    fn size(&self) -> Size<Length> {
        self.children[0].as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.children[0].as_widget().size_hint()
    }

    fn tag(&self) -> cosmic::iced::advanced::widget::tree::Tag {
        cosmic::iced::advanced::widget::tree::Tag::of::<HoverState>()
    }

    fn state(&self) -> cosmic::iced::advanced::widget::tree::State {
        cosmic::iced::advanced::widget::tree::State::new(HoverState::default())
    }

    fn children(&self) -> Vec<Tree> {
        self.children.iter().map(Tree::new).collect()
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(&mut self.children);
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let base = self.children[0].as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        let size = base.size();
        let mut nodes = Vec::with_capacity(self.children.len());
        nodes.push(base);
        if self.children.len() > 1 {
            let over_limits = layout::Limits::new(Size::ZERO, size);
            nodes.push(self.children[1].as_widget_mut().layout(&mut tree.children[1], renderer, &over_limits));
        }
        layout::Node::with_children(size, nodes)
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        let parts = self.children.iter().zip(&tree.children).zip(layout.children());
        cosmic::iced_accessibility::A11yTree::join(parts.map(|((part, tree), layout)| part.as_widget().a11y_nodes(layout, tree, cursor)))
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        let parts = self.children.iter().zip(&tree.children).zip(layout.children());
        parts.for_each(|((part, tree), layout)| part.as_widget().a11y_covers(layout, tree, out));
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use cosmic::iced::advanced::Renderer as _;

        let bounds = layout.bounds();
        let mut kids = layout.children();
        let base_layout = kids.next().unwrap();
        self.children[0].as_widget().draw(&tree.children[0], renderer, theme, style, base_layout, cursor, viewport);

        let ring = self.active_ring.or_else(|| cursor.is_over(bounds).then_some(self.hover_ring));
        let has_badges = self.children.len() > 1;
        if ring.is_none() && !has_badges {
            return;
        }
        if bounds.intersection(viewport).is_none() {
            return;
        }
        let badge_layout = kids.next();
        renderer.with_layer(*viewport, |renderer| {
            if let Some((width, color)) = ring {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds,
                        border: Border { radius: self.radius.into(), width, color },
                        ..Default::default()
                    },
                    Background::Color(Color::TRANSPARENT),
                );
            }
            if let Some(bl) = badge_layout {
                self.children[1].as_widget().draw(&tree.children[1], renderer, theme, style, bl, cursor, viewport);
            }
        });
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        let base_layout = layout.children().next().unwrap();
        self.children[0].as_widget_mut().operate(&mut tree.children[0], base_layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        if self.active_ring.is_none() {
            let over = cursor.is_over(layout.bounds());
            let state = tree.state.downcast_mut::<HoverState>();
            if state.0 != over {
                state.0 = over;
                shell.request_redraw();
            }
        }
        let base_layout = layout.children().next().unwrap();
        self.children[0].as_widget_mut().update(&mut tree.children[0], event, base_layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        let base_layout = layout.children().next().unwrap();
        self.children[0].as_widget().mouse_interaction(&tree.children[0], base_layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        let base_layout = layout.children().next().unwrap();
        self.children[0].as_widget_mut().overlay(&mut tree.children[0], base_layout, renderer, viewport, translation)
    }
}

/// Zero-layer pass-through wrapper that mirrors the enclosing scrollable's
/// `(offset, viewport_height)` into `spy` on every `update`/`draw` without
/// emitting any messages.
pub fn viewport_spy<'a, M: 'a>(content: Element<'a, M>, spy: crate::pages::PageScroll) -> Element<'a, M> {
    Element::new(ViewportSpy { content, spy })
}

struct ViewportSpy<'a, M> {
    content: Element<'a, M>,
    spy: crate::pages::PageScroll,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for ViewportSpy<'a, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let offset = (viewport.y - layout.bounds().y).max(0.0);
        self.spy.set(offset, viewport.height.max(0.0), layout.bounds().y);
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let offset = (viewport.y - layout.bounds().y).max(0.0);
        self.spy.set(offset, viewport.height.max(0.0), layout.bounds().y);
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// Zero-layer pass-through wrapper that mirrors `layout.bounds().y` into `cell`
/// so a virtualized list knows its place in the window (`PageScroll::past`).
pub fn bounds_y_spy<'a, M: 'a>(content: Element<'a, M>, cell: std::rc::Rc<std::cell::Cell<f32>>) -> Element<'a, M> {
    Element::new(BoundsYSpy { content, cell })
}

struct BoundsYSpy<'a, M> {
    content: Element<'a, M>,
    cell: std::rc::Rc<std::cell::Cell<f32>>,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for BoundsYSpy<'a, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.cell.set(layout.bounds().y);
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.cell.set(layout.bounds().y);
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// Paints a 1 px hairline divider in the 1 px spacing gap immediately above
/// `content` (`y = bounds.y - 1.0`), in the same GPU layer, so a `VirtualList`
/// with `spacing(1.0)` matches a `Column` with interleaved 1 px `fill` dividers
/// pixel-for-pixel.
pub fn top_gap_divider<'a, M: 'a>(content: Element<'a, M>, color: Color) -> Element<'a, M> {
    Element::new(TopGapDivider { content, color })
}

struct TopGapDivider<'a, M> {
    content: Element<'a, M>,
    color: Color,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for TopGapDivider<'a, M> {
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        use cosmic::iced::advanced::Renderer as _;
        let b = layout.bounds();
        let line = Rectangle { x: b.x, y: b.y - 1.0, width: b.width, height: 1.0 };
        if b.width > 0.0 && line.intersects(viewport) {
            renderer.fill_quad(
                renderer::Quad { bounds: line, border: Border::default(), ..Default::default() },
                Background::Color(self.color),
            );
        }
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}

/// Zero-layer pass-through wrapper around a `Column` of group cards that tracks
/// which group indices intersect `[viewport.y - overscan, viewport.y + viewport.height + overscan]`
/// and publishes `on_change(first, end, rel_y, vh)` ONLY when that `(first, end)` range changes.
pub fn group_window_spy<'a, M: 'a>(
    content: Element<'a, M>,
    top_cell: std::rc::Rc<std::cell::Cell<f32>>,
    overscan: f32,
    active: (usize, usize),
    on_change: impl Fn(usize, usize, f32, f32) -> M + 'a,
) -> Element<'a, M> {
    Element::new(GroupWindowSpy {
        content,
        top_cell,
        overscan,
        active,
        on_change: Box::new(on_change),
    })
}

#[derive(Default)]
struct GroupWindowState {
    last_reported: Option<(usize, usize)>,
}

struct GroupWindowSpy<'a, M> {
    content: Element<'a, M>,
    top_cell: std::rc::Rc<std::cell::Cell<f32>>,
    overscan: f32,
    active: (usize, usize),
    on_change: Box<dyn Fn(usize, usize, f32, f32) -> M + 'a>,
}

impl<'a, M> Widget<M, cosmic::Theme, cosmic::Renderer> for GroupWindowSpy<'a, M> {
    fn tag(&self) -> cosmic::iced::advanced::widget::tree::Tag {
        cosmic::iced::advanced::widget::tree::Tag::of::<GroupWindowState>()
    }

    fn state(&self) -> cosmic::iced::advanced::widget::tree::State {
        cosmic::iced::advanced::widget::tree::State::new(GroupWindowState::default())
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn size_hint(&self) -> Size<Length> {
        self.content.as_widget().size_hint()
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        let st = tree.state.downcast_mut::<GroupWindowState>();
        if st.last_reported.is_some_and(|r| r != self.active) {
            st.last_reported = None;
        }
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &cosmic::Renderer,
        operation: &mut dyn cosmic::iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &cosmic::iced::Event,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        renderer: &cosmic::Renderer,
        clipboard: &mut dyn cosmic::iced::advanced::Clipboard,
        shell: &mut cosmic::iced::advanced::Shell<'_, M>,
        viewport: &Rectangle,
    ) {
        let base_y = layout.bounds().y;
        self.top_cell.set(base_y);
        if viewport.height > 0.0 {
            let vis_top = viewport.y - self.overscan;
            let vis_bot = viewport.y + viewport.height + self.overscan;
            let mut first = usize::MAX;
            let mut end = 0usize;
            for (i, child) in layout.children().enumerate() {
                let b = child.bounds();
                if b.y + b.height >= vis_top && b.y <= vis_bot {
                    first = first.min(i);
                    end = end.max(i + 1);
                }
            }
            let wanted = if first == usize::MAX { (0, 0) } else { (first, end) };
            let st = tree.state.downcast_mut::<GroupWindowState>();
            if wanted != self.active && st.last_reported != Some(wanted) {
                st.last_reported = Some(wanted);
                let rel_y = (viewport.y - base_y).max(0.0);
                shell.publish((self.on_change)(wanted.0, wanted.1, rel_y, viewport.height));
            }
        }
        self.content.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    #[cfg(feature = "a11y")]
    fn a11y_nodes(&self, layout: Layout<'_>, tree: &Tree, cursor: cosmic::iced::mouse::Cursor) -> cosmic::iced_accessibility::A11yTree {
        self.content.as_widget().a11y_nodes(layout, &tree.children[0], cursor)
    }

    #[cfg(feature = "a11y")]
    fn a11y_covers(&self, layout: Layout<'_>, tree: &Tree, out: &mut Vec<cosmic::iced_accessibility::Over>) {
        self.content.as_widget().a11y_covers(layout, &tree.children[0], out);
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut cosmic::Renderer,
        theme: &cosmic::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.top_cell.set(layout.bounds().y);
        self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, viewport);
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: cosmic::iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &cosmic::Renderer,
    ) -> cosmic::iced::mouse::Interaction {
        self.content.as_widget().mouse_interaction(&tree.children[0], layout, cursor, viewport, renderer)
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &cosmic::Renderer,
        viewport: &Rectangle,
        translation: cosmic::iced::Vector,
    ) -> Option<cosmic::iced::advanced::overlay::Element<'b, M, cosmic::Theme, cosmic::Renderer>> {
        self.content.as_widget_mut().overlay(&mut tree.children[0], layout, renderer, viewport, translation)
    }
}
