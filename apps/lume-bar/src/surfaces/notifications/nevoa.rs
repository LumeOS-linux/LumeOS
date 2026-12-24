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
use lume_ui::palette::{CardColors, Place, READS, SheetColors, atop, contrast, on_any_ground};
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

/// `look` with its sheets as they are under the pointer: the veil is the one
/// that is only as strong as the whole ink still reads on.
fn pointed(look: &Look) -> Look {
    grounded(look, atop(look.control.fill, ground(look)))
}

/// What is small on a card (the app, the hour, how many more), in one ink with
/// the pointer on it or not.
pub fn faint(look: &Look) -> Color {
    pointed(look).subtle_on(Color::TRANSPARENT)
}

/// Whether an ink has a glass to be read on, and one that is not turning from a
/// tone to the other: that is read when it gets there, as the palette's are.
fn on_still_glass(look: &Look) -> bool {
    look.place != Place::Solid && look.glass.is_none_or(|g| g.tone <= 0.0 || g.tone >= 1.0)
}

/// The sheet of `look` over what it reads worst on: the end of light its ink is
/// on, as the palette has it.
fn worst(look: &Look) -> Color {
    let far = f32::from(u8::from(look.dark));
    atop(look.card.bg, Color { r: far, g: far, b: far, a: 1.0 })
}

/// What a card says: a little under the whole ink, and no more under it than
/// reads on the worst there may be behind the glass.
pub fn body(look: &Look) -> Color {
    let ink = |share: f32| Color::from_rgba(look.fg.r, look.fg.g, look.fg.b, share);
    let drawn = 0.84;
    if !on_still_glass(look) {
        return ink(drawn);
    }
    let worst = worst(&pointed(look));
    let reads = |ink: &Color| contrast(atop(*ink, worst), worst) >= READS;
    (0..16).map(|step| ink(drawn + 0.01 * step as f32)).find(reads).unwrap_or(look.fg)
}

/// A symbol on a card that is pressed by itself: seen with its own veil too.
fn small_symbol(look: &Look) -> Color {
    // A little over the least a mark is seen at.
    const SEEN: f64 = 3.2;
    if !on_still_glass(look) {
        return look.fg_subtle;
    }
    on_any_ground(look.fg_subtle, look.fg, atop(look.control.pressed, pointed(look).card.bg), SEEN)
}

/// `content` on a sheet with corners of `radius`; `hot`, under the pointer.
/// It casts a card's short shadows: the centre's stand one under another, and
/// a sheet's wide ones would add up between them.
pub fn card<'a, M: 'a>(look: &Look, content: impl Into<Element<'a, M>>, radius: f32, width: Length, hot: bool) -> Element<'a, M> {
    placed(look, content, radius, width, hot).low().into()
}

/// A [`card`] over the desktop by itself, with a sheet's shadows.
pub fn loose<'a, M: 'a>(look: &Look, content: impl Into<Element<'a, M>>, radius: f32, width: Length, hot: bool) -> Element<'a, M> {
    placed(look, content, radius, width, hot).into()
}

fn placed<'a, M: 'a>(look: &Look, content: impl Into<Element<'a, M>>, radius: f32, width: Length, hot: bool) -> sheet::Sheet<'a, M> {
    let look = if hot { pointed(look) } else { *look };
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
    let ink = small_symbol(look);
    let symbol = square(glyph(name, 10.0, ink), 16.0, 16.0);
    veiled(look, symbol, None, ink, [tokens::now().control.radius_tiny; 4], msg).into()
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

/// What the `depth`-th card behind another is shaded with, a third of the
/// `shadow` of a sheet for each step, two at most: as opaque as the front
/// one, it is told from it by its line, its own shadow and this.
pub fn depth_shade(shadow: Color, depth: usize) -> Color {
    Color { a: shadow.a * depth.min(2) as f32 / 3.0, ..shadow }
}

/// The cards behind a group's, each a step deeper than the one before. Each
/// shows `peek` of its foot, and no more is drawn: through the glass of the
/// card before it, all of it would be seen.
pub fn behind<'a, M: 'a>(look: &Look, height: f32, second: bool, peek: f32) -> Element<'a, M> {
    let space = widget::Space::new().width(Length::Fill).height(height);
    let deep = grounded(look, atop(depth_shade(look.sheet.shadow, if second { 2 } else { 1 }), ground(look)));
    let blade = card(&deep, space, tokens::now().menu.card_radius, Length::Fill, false);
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

    /// All that is written on a card, with the pointer on it and not, over black
    /// and over white: at 4.5, or in the whole ink where not even that reads;
    /// the chevron at 3.2, pressed too. On what is solid, as it was.
    #[test]
    fn what_a_card_says_reads_over_any_wallpaper() {
        if !crate::surfaces::kit::nevoa() {
            return;
        }
        for dark in [false, true] {
            // From here up the whole ink reads on the faintest veil there is.
            let reached = if dark { 0.72 } else { 0.65 };
            let base = Look::new_with_blur(dark, lume_ui::theme::accent(None, dark), 1.0, true);
            assert_eq!((faint(&base), small_symbol(&base), body(&base)), (base.fg_subtle, base.fg_subtle, Color { a: 0.84, ..base.fg }), "dark {dark}");
            for opacity in [0.30, 0.50, 0.55, 0.65, 0.72, 0.86, 0.92, 1.0] {
                let look = base.with_popup_material(Some(opacity)).popup_look(if dark { 1.0 } else { 0.0 }).on_sheet();
                let hot = pointed(&look);
                assert_eq!(hot.card.bg.a, look.card.bg.a, "lume-comp reads how opaque it is");
                assert_ne!(hot.card.bg, look.card.bg, "dark {dark} at {opacity}: it answers to the pointer");
                if opacity >= 0.86 {
                    let was = atop(look.row_veil, look.card.bg);
                    assert_eq!(hot.card.bg, Color { a: look.card.bg.a, ..was }, "dark {dark} at {opacity}: as it was");
                    assert_eq!(body(&look).a, 0.84, "dark {dark} at {opacity}: as it was");
                }
                for behind in [Color::BLACK, Color::WHITE] {
                    for (state, card) in [("rest", &look), ("hover", &hot)] {
                        let sheet = atop(card.card.bg, behind);
                        for (what, ink) in [("title", look.fg), ("small", faint(&look)), ("body", body(&look))] {
                            let c = contrast(atop(ink, sheet), sheet);
                            let at = format!("dark {dark} at {opacity} over {}, {state}, {what}: {c:.2}", if behind == Color::BLACK { "black" } else { "white" });
                            println!("CARD {at}");
                            assert!(c >= READS - 0.02 || ink == look.fg, "{at}");
                            assert!(c >= READS - 0.02 || opacity < reached, "{at}");
                        }
                        for (press, veil) in [("rest", Color::TRANSPARENT), ("hover", look.control.hover), ("pressed", look.control.pressed)] {
                            let (ink, under) = (small_symbol(&look), atop(veil, sheet));
                            let c = contrast(ink, under);
                            let at = format!("dark {dark} at {opacity} over {}, {state}, chevron {press}: {c:.2}", if behind == Color::BLACK { "black" } else { "white" });
                            println!("CARD {at}");
                            assert!(c >= 3.2 - 0.02 || ink == look.fg, "{at}");
                            assert!(c >= 3.2 - 0.02 || opacity < 0.65, "{at}");
                        }
                    }
                }
            }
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
