// SPDX-License-Identifier: GPL-3.0-or-later
//! The notifications in the new look (`nevoa`), as the approved screens
//! `avisos` and `aviso-solto`: each card a sheet of its own on the wallpaper.
//! What they say and do is `pill.rs`'s and `notifications.rs`'s, in both
//! looks, which ask there which of the two to draw.

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit};
use cosmic::iced::core::widget::Tree;
use cosmic::iced::core::{Layout, Rectangle, Widget, layout, mouse, renderer};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding};
use cosmic::widget::{self, container, text};
use lume_ui::palette::{CardColors, Place, SheetColors, atop};
use lume_ui::shell::button::{self as control, Kind, Size};
use lume_ui::shell::sheet;
use lume_ui::tokens;

use super::pill::glyph;
use crate::Look;
use crate::surfaces::cc::nevoa::{Plate, pressable, square, veiled};

/// A notification's corners.
pub fn card_radius() -> f32 {
    tokens::now().toast.radius
}

/// The day's and the calendar's.
pub fn widget_radius() -> f32 {
    tokens::now().glance.radius
}

/// Those of what is on a card: an icon's plate, a picture.
pub fn icon_radius() -> f32 {
    tokens::now().control.radius_small
}

/// The day that is today.
pub fn today(look: &Look) -> (Color, Color) {
    (look.mark.today, look.picture.ink)
}

/// What Focus is lit in while it is on.
fn focus(look: &Look) -> (Color, Color) {
    (look.mark.dnd, look.picture.ink)
}

/// The plate of a screenshot's icon.
pub fn capture(look: &Look, failed: bool) -> (Color, Color) {
    if failed { (look.window.close_hover, look.window.on_close) } else { (look.mark.capture, look.picture.ink) }
}

/// The colour of a sheet here.
pub fn ground(look: &Look) -> Color {
    if look.place == Place::Solid { look.sheet.solid } else { look.card.bg }
}

/// `look` with its sheets in `bg`, as opaque as they were: lume-comp reads it.
fn grounded(look: &Look, bg: Color) -> Look {
    let bg = Color { a: ground(look).a, ..bg };
    Look { card: CardColors { bg, ..look.card }, sheet: SheetColors { solid: bg, ..look.sheet }, ..*look }
}

/// `content` on a sheet with corners of `radius`; `hot`, under the pointer.
/// It casts only what a card does: the centre's stand one under another, and
/// a sheet's shadows would add up between them.
pub fn card<'a, M: 'a>(look: &Look, content: impl Into<Element<'a, M>>, radius: f32, width: Length, hot: bool) -> Element<'a, M> {
    placed(look, content, radius, width, hot).low().into()
}

/// A [`card`] over the desktop by itself, with `alone` of a sheet's shadow:
/// less as others come under it.
pub fn loose<'a, M: 'a>(look: &Look, content: impl Into<Element<'a, M>>, radius: f32, width: Length, hot: bool, alone: f32) -> Element<'a, M> {
    placed(look, content, radius, width, hot).lowered(1.0 - alone.clamp(0.0, 1.0)).into()
}

fn placed<'a, M: 'a>(look: &Look, content: impl Into<Element<'a, M>>, radius: f32, width: Length, hot: bool) -> sheet::Sheet<'a, M> {
    let look = if hot { grounded(look, atop(look.row_veil, ground(look))) } else { *look };
    sheet::sheet(look, |_| content).corners(radius).width(width)
}

/// The height of the row of actions, and its line.
pub const FOOTER_H: f32 = 40.0;
const FOOTER_SIDE: f32 = 8.0;
const FOOTER_GAP: f32 = 6.0;

/// The actions, under a line.
pub fn footer<'a, M: 'static>(look: &Look, buttons: Vec<Element<'a, M>>) -> Element<'a, M> {
    let row = widget::row::with_children(buttons).spacing(FOOTER_GAP).align_y(Alignment::Center).width(Length::Fill);
    let row = container(row).padding(Padding { top: 5.0, right: FOOTER_SIDE, bottom: 8.0, left: FOOTER_SIDE }).width(Length::Fill);
    widget::column::with_children(vec![rule(look), row.into()]).width(Length::Fill).into()
}

/// A line across a card.
pub fn rule<'a, M: 'a>(look: &Look) -> Element<'a, M> {
    let line = look.sheet.line;
    container(widget::Space::new())
        .width(Length::Fill)
        .height(1)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(line.into()),
            ..Default::default()
        })))
        .into()
}

/// `label` as much as an action holds of it, `count` of them on a card
/// `card_w` wide: lume-ui's button does not shorten its own.
pub fn short(label: &str, card_w: f32, count: usize) -> String {
    let n = count.max(1) as f32;
    let m = Size::Small.measures(tokens::now());
    let room = (card_w - 2.0 * FOOTER_SIDE - (n - 1.0) * FOOTER_GAP) / n - 2.0 * m.pad_x;
    let fits = |s: &str| lume_ui::text::width(s, cosmic::font::semibold(), lume_ui::text::px(m.text)) <= room;
    if fits(label) {
        return label.to_string();
    }
    let ends: Vec<usize> = label.char_indices().map(|(at, _)| at).collect();
    let cut = |chars: usize| format!("{}\u{2026}", label[..ends[chars]].trim_end());
    let most = (1..ends.len()).collect::<Vec<_>>().partition_point(|&chars| fits(&cut(chars)));
    cut(most)
}

/// Whether an app's name has room beside a title, for all of it or for a few
/// letters: with less, only the dots of its ellipsis would be left.
pub fn app_fits(title: &str, app: &str, time: &str, card_w: f32, chevron: bool) -> bool {
    use lume_ui::text::Style;
    const LETTERS: f32 = 44.0;
    let wide = |s: &str, style: Style, font| lume_ui::text::width(s, font, style.size());
    let beside = wide(time, Style::Subheadline, Style::Subheadline.font()) + 6.0 + if chevron { 16.0 + 6.0 } else { 0.0 };
    let room = super::body_width(card_w) - beside - wide(title, Style::Headline, Style::Headline.font_emphasized()) - 4.0;
    room >= wide(&format!("· {app}"), Style::Subheadline, Style::Subheadline.font()).min(lume_ui::text::px(LETTERS))
}

/// One of a card's actions.
pub fn action<M: Clone + 'static>(look: &Look, label: String, kind: Kind, msg: Option<M>) -> Element<'static, M> {
    control::button(label, look.on_sheet()).kind(kind).size(Size::Small).strong().width(Length::Fill).on_press_maybe(msg).into()
}

/// The chevron of a long body.
pub fn chevron<M: Clone + 'static>(look: &Look, expanded: bool, msg: M) -> Element<'static, M> {
    let name = if expanded { "chevron_up" } else { "chevron_down" };
    let symbol = square(glyph(name, 10.0, look.fg_subtle), 16.0, 16.0);
    veiled(look, symbol, None, look.fg_subtle, [tokens::now().control.radius_tiny; 4], msg).into()
}

/// The "×" over a card's corner.
pub fn close<M: Clone + 'static>(look: &Look, side: f32, msg: M) -> Element<'static, M> {
    let plate = Plate::button(look).over(ground(look));
    pressable(look, square(glyph("xmark", 9.0, plate.ink), side, side), plate, side / 2.0, msg)
}

/// A small sheet that is pressed: a symbol, a word, or both.
pub fn capsule<M: Clone + 'static>(look: &Look, symbol: &'static str, size: f32, label: Option<&'static str>, on: bool, msg: M) -> Element<'static, M> {
    const H: f32 = 24.0;
    let (fill, ink) = if on { focus(look) } else { (ground(look), look.fg) };
    let mut row = widget::row::with_capacity(2).spacing(5).align_y(Alignment::Center).push(glyph(symbol, size, ink));
    if let Some(label) = label {
        row = row.push(
            text(label)
                .size(lume_ui::text::px(11.0))
                .font(cosmic::font::semibold())
                .wrapping(Wrapping::None)
                .class(cosmic::style::Text::Color(ink)),
        );
    }
    let content = if label.is_some() { container(row).height(H).padding([0, 10]).align_y(Alignment::Center) } else { square(row, H, H) };
    let button = veiled(look, content, None, ink, [H / 2.0; 4], msg);
    let look = if on { grounded(look, fill) } else { *look };
    card(&look, button, H / 2.0, Length::Shrink, false)
}

/// The title over the list, on a small sheet: it reads on any wallpaper.
pub fn title<'a, M: 'a>(look: &Look, label: &'a str) -> Element<'a, M> {
    const H: f32 = 30.0;
    let label = text(label)
        .size(lume_ui::text::px(15.0))
        .font(cosmic::font::bold())
        .wrapping(Wrapping::None)
        .class(cosmic::style::Text::Color(look.fg));
    let label = container(label).height(H).padding([0, 13]).align_y(Alignment::Center);
    card(look, label, H / 2.0, Length::Shrink, false)
}

/// A group's name over its cards, on a small sheet: the centre opens over
/// windows too, where the wallpaper says nothing of what is behind.
pub fn group_name<'a, M: 'a>(look: &Look, name: String) -> Element<'a, M> {
    const H: f32 = 24.0;
    let label = lume_ui::text::emphasized(name, lume_ui::text::Style::Callout)
        .wrapping(Wrapping::None)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(look.fg));
    let label = container(label).height(H).padding([0, 10]).align_y(Alignment::Center);
    card(look, label, H / 2.0, Length::Shrink, false)
}

/// The calendar's arrows and its Today.
pub fn step<M: Clone + 'static>(look: &Look, symbol: &'static str, msg: M) -> Element<'static, M> {
    let m = Size::Small.measures(tokens::now());
    let content = container(glyph(symbol, 10.0, look.fg)).height(m.height).padding([0.0, m.pad_x]).align_y(Alignment::Center);
    pressable(look, content, Plate::button(look), m.radius, msg)
}

pub fn word<M: Clone + 'static>(look: &Look, label: &'static str, msg: M) -> Element<'static, M> {
    control::button(label, look.on_sheet()).size(Size::Small).strong().on_press(msg).into()
}

/// A day of the calendar.
pub fn day<M: Clone + 'static>(look: &Look, day: u32, is_today: bool, chosen: bool, msg: M) -> Element<'static, M> {
    let (fill, ink) = if is_today {
        let (fill, ink) = today(look);
        (Some(fill), ink)
    } else if chosen {
        (Some(look.accent), look.control.on_accent)
    } else {
        (None, look.fg)
    };
    let font = if fill.is_some() {
        cosmic::font::bold()
    } else {
        cosmic::font::Font { weight: cosmic::iced::font::Weight::Medium, ..cosmic::font::default() }
    };
    let label = text(day.to_string()).size(lume_ui::text::px(12.0)).font(font).class(cosmic::style::Text::Color(ink));
    veiled(look, square(label, 26.0, 26.0), fill, ink, [tokens::now().control.radius_tiny; 4], msg).into()
}

/// `content` on a plate of a card's icon.
pub fn icon_plate<'a, M: 'a>(content: impl Into<Element<'a, M>>, side: f32, fill: Color, radius: f32) -> Element<'a, M> {
    square(content, side, side)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(Background::Color(fill)),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// The cards behind a group's, of its own colour and told by their line. Each
/// shows `peek` of its foot, and no more is drawn: through the glass of the
/// card before it, all of it would be seen.
pub fn behind<'a, M: 'a>(look: &Look, height: f32, peek: f32) -> Element<'a, M> {
    let space = widget::Space::new().width(Length::Fill).height(height);
    let blade = card(look, space, tokens::now().menu.card_radius, Length::Fill, false);
    Element::new(Foot { content: blade, shown: peek + FOOT_UNDER })
}

/// How far under the card before it a foot begins: as much as that one's
/// corners leave open where the foot's side comes down.
pub const FOOT_UNDER: f32 = 3.0;

/// [`FOOT_UNDER`] for a card `inset` px narrower on each side than the one
/// before it, as it slides out: it begins where its side meets that one's
/// round corner, so that its cut top is never seen beside it.
pub fn foot_under(inset: f32) -> f32 {
    let r = card_radius();
    let beside = (r - inset).clamp(0.0, r);
    (r - (r * r - beside * beside).sqrt()).max(FOOT_UNDER)
}

/// How much is seen of a pile's count and of the body's second line, which
/// come in the same place, the count at `hint` of its height: one is gone
/// before the other comes.
pub fn count_or_line(hint: f32) -> (f32, f32) {
    let turn = 2.0 * hint.clamp(0.0, 1.0) - 1.0;
    (turn.max(0.0), (-turn).max(0.0))
}

/// `body`, of lines `line` high, on its way from one to two of them as the
/// count under it gives up its height ([`count_or_line`]). The second is never
/// cut across its letters: it fades in where it stays.
pub fn second_line<'a, M: 'a>(body: Element<'a, M>, line: f32, hint: f32) -> Element<'a, M> {
    Element::new(SecondLine { body, line, hint: hint.clamp(0.0, 1.0) })
}

struct SecondLine<'a, M> {
    body: Element<'a, M>,
    line: f32,
    hint: f32,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for SecondLine<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.body)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.body));
    }

    fn size(&self) -> cosmic::iced::Size<Length> {
        cosmic::iced::Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        let body = self.body.as_widget_mut().layout(&mut tree.children[0], renderer, limits);
        let size = body.size();
        let taken = (self.line * (2.0 - self.hint)).min(size.height);
        layout::Node::with_children(cosmic::iced::Size::new(size.width, taken), vec![body])
    }

    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn cosmic::iced::core::widget::Operation) {
        if let Some(body) = layout.children().next() {
            self.body.as_widget_mut().operate(&mut tree.children[0], body, renderer, operation);
        }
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
        use cosmic::iced::core::Renderer as _;
        let Some(body) = layout.children().next() else { return };
        let b = body.bounds();
        let mut lines = |y: f32, height: f32, seen: f32| {
            let Some(clip) = (Rectangle { y, height, ..b }).intersection(viewport) else { return };
            renderer.with_layer(clip, |renderer| {
                renderer.with_opacity(seen, |renderer| {
                    self.body.as_widget().draw(&tree.children[0], renderer, theme, style, body, cursor, &clip);
                });
            });
        };
        lines(b.y, self.line.min(b.height), 1.0);
        let (_, second) = count_or_line(self.hint);
        if second > 0.0 && b.height > self.line {
            lines(b.y + self.line, b.height - self.line, second);
        }
    }
}

/// The last `shown` of `content`, which only looks: nothing in it is pressed.
struct Foot<'a, M> {
    content: Element<'a, M>,
    shown: f32,
}

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Foot<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }

    fn size(&self) -> cosmic::iced::Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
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
        use cosmic::iced::core::Renderer as _;
        let b = layout.bounds();
        let top = (b.y + b.height - self.shown).max(viewport.y);
        let clip = Rectangle { y: top, height: (viewport.y + viewport.height - top).max(0.0), ..*viewport };
        renderer.with_layer(clip, |renderer| {
            self.content.as_widget().draw(&tree.children[0], renderer, theme, style, layout, cursor, &clip);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_piles_count_and_the_second_line_are_never_seen_together() {
        assert_eq!(count_or_line(1.0), (1.0, 0.0), "closed");
        assert_eq!(count_or_line(0.0), (0.0, 1.0), "open");
        for step in 0..=100 {
            let (count, line) = count_or_line(step as f32 / 100.0);
            assert!(count * line == 0.0 && (0.0..=1.0).contains(&(count + line)), "{step}: {count}, {line}");
        }
    }

    #[test]
    fn a_cards_cut_top_stays_under_the_round_corner_before_it() {
        let r = card_radius();
        assert_eq!(foot_under(super::super::pill::PEEK_INSET), FOOT_UNDER, "at rest");
        assert_eq!(foot_under(0.0), r);
        for inset in 0..=r as i32 {
            let inset = inset as f32;
            let up = r - foot_under(inset);
            let corner = r - (r * r - up * up).sqrt();
            assert!(corner <= inset + 0.01, "{inset}: the corner leaves {corner} open");
        }
    }

    #[test]
    fn an_apps_name_beside_a_long_title_is_left_out() {
        let long = "Message 13: the list of boats that leave before noon";
        assert!(app_fits("Marina", "WhatsApp", "now", 400.0, false));
        assert!(app_fits("Ferry delayed", "Harbor Timetables and Tides Companion", "now", 400.0, true));
        assert!(!app_fits(long, "Harbor", "now", 400.0, false));
        assert!(app_fits(long, "Harbor", "now", 640.0, false));
    }

    #[test]
    fn a_long_action_is_cut_where_its_button_ends() {
        assert_eq!(short("Snooze", 400.0, 2), "Snooze");
        let long = "Remind me again tomorrow morning at nine o'clock";
        let two = short(long, 400.0, 2);
        let three = short(long, 400.0, 3);
        assert!(two.ends_with('\u{2026}') && three.ends_with('\u{2026}'));
        assert!(three.chars().count() < two.chars().count() && two.chars().count() < long.chars().count());
        // Not in the middle of a letter, and never nothing.
        assert!(short("Éé\u{1F600}ñ", 10.0, 3).ends_with('\u{2026}'));
    }
}
