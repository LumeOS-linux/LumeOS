// SPDX-License-Identifier: GPL-3.0-or-later
//! The Control Center in the new look (`nevoa`): its tiles, its cards and its
//! buttons, as the approved screens `cc`, `cc-editar` and `cc-audio`. What
//! they say and do is `cc.rs`'s, in both looks; which of the two is drawn is
//! asked there, once for each piece.

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit, LineHeight};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{pin, stack};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, mouse};
use cosmic::widget::{self, container, mouse_area, text};
use lume_ui::palette::{Place, atop};
use lume_ui::shell::sheet;
use lume_ui::tokens;

use super::{
    BADGE_BLEED, BADGE_OFFSET, BADGE_SIZE, DISC_INSET, DISC_SIZE, MEDIA_BUTTON, Msg, TEXT_PAD_R, TILE_COL_W, TileId,
    TileSlot, control_icon, control_label, slot_width, tile_h, tile_icon, tile_subtitle, tile_toggled,
};
use crate::surfaces::{Shared, kit};
use crate::{F7_SCALE, Look};

/// `t` on lines of `height` in the new look, which sets each; today's leaves
/// them to the text.
pub(in crate::surfaces) fn lined<'a>(t: widget::Text<'a, cosmic::Theme, cosmic::Renderer>, height: f32) -> widget::Text<'a, cosmic::Theme, cosmic::Renderer> {
    if kit::nevoa() { t.line_height(LineHeight::Absolute(lume_ui::text::px(height).round().into())) } else { t }
}

/// A symbol's size as the screens have it: most are drawn at `F7_SCALE` of
/// the size they are asked at.
const TILE_SYMBOL: f32 = 18.0 / F7_SCALE;
const LONE_SYMBOL: f32 = 22.0 / F7_SCALE;
const CHIP_SYMBOL: f32 = 14.0 / F7_SCALE;

/// The corners of a tile: those of the cards under the tiles.
pub(super) fn tile_radius() -> f32 {
    tokens::now().sheet.card_radius
}

/// What the tiles, the music, Display and Sound are on: one card, for none of
/// them to have a fill or a line of its own.
pub(super) fn on_card<'a>(look: &Look, content: impl Into<Element<'a, Msg>>) -> sheet::Card<'a, Msg> {
    sheet::card(*look, |_| content)
}

pub(super) fn control_radius() -> f32 {
    tokens::now().control.radius
}

/// What a tile that is on is lit in, and the ink on it.
fn lit(id: TileId, look: &Look) -> (Color, Color) {
    match id {
        TileId::NightLight | TileId::Caffeine => (look.mark.warm, look.picture.ink),
        TileId::Dnd => (look.mark.dnd, look.picture.ink),
        _ => (look.accent, look.control.on_accent),
    }
}

/// Secondary words on a tile, in one ink at rest, under the pointer and
/// pressed: over the dark glass only the whole one reads.
pub(super) fn sub_on_plate(look: &Look) -> Color {
    if look.dark && look.place != Place::Solid { look.fg } else { look.subtle_on(Plate::tile(look).pressed) }
}

/// A plate's colours: at rest, under the pointer, pressed, and its ink.
#[derive(Clone, Copy)]
pub(in crate::surfaces) struct Plate {
    rest: Color,
    hover: Color,
    pressed: Color,
    pub(in crate::surfaces) ink: Color,
}

/// What a tile takes over its plate under the pointer, and pressed. On the dark
/// theme both are of one ink, and the two are no more than a button's.
pub(super) fn tile_veils(look: &Look) -> [Color; 2] {
    [look.control.hover, look.control.pressed].map(|veil| if look.dark { kit::more(veil, tile_ground(look)) } else { veil })
}

/// A tile's plate: that of the cards under it (`sheet::card`).
pub(super) fn tile_ground(look: &Look) -> Color {
    if look.place == Place::Solid { look.sheet.card_solid } else { look.sheet.card }
}

impl Plate {
    pub(in crate::surfaces) fn button(look: &Look) -> Plate {
        let c = &look.control;
        Plate { rest: c.top, hover: c.hover, pressed: c.pressed, ink: look.fg }
    }

    /// What a tile is with the card it is on ([`on_card`]), to tell what reads
    /// on it.
    fn tile(look: &Look) -> Plate {
        let rest = tile_ground(look);
        let [hover, pressed] = tile_veils(look).map(|veil| atop(veil, rest));
        Plate { rest, hover, pressed, ink: look.fg }
    }

    /// The row in use.
    fn chosen(look: &Look) -> Plate {
        let c = &look.control;
        Plate { rest: c.row_on, hover: c.row_on_hover, pressed: c.row_on_pressed, ink: look.fg }
    }

    /// A row not in use, a veil under the pointer alone.
    fn row(look: &Look) -> Plate {
        Plate { rest: Color::TRANSPARENT, hover: look.card.row_hover, pressed: look.card.row_pressed, ink: look.fg }
    }

    fn accent(look: &Look) -> Plate {
        let c = &look.control;
        Plate { rest: look.accent, hover: c.accent_hover, pressed: c.accent_pressed, ink: c.on_accent }
    }

    /// Over `ground`, for what hangs out of its card: nothing under it shows.
    pub(in crate::surfaces) fn over(self, ground: Color) -> Plate {
        Plate { rest: atop(self.rest, ground), hover: atop(self.hover, ground), pressed: atop(self.pressed, ground), ..self }
    }

    /// All in one colour: a small tile that is on.
    fn flat(look: &Look, color: Color, ink: Color) -> Plate {
        Plate { rest: color, hover: atop(look.control.fill, color), pressed: color, ink }
    }

    fn class(self, radius: f32, ring: Color) -> cosmic::style::Button {
        let style = move |bg: Color, focused: bool| {
            let mut s = widget::button::Style::new();
            s.background = Some(bg.into());
            s.border_radius = radius.into();
            s.text_color = Some(self.ink);
            s.icon_color = Some(self.ink);
            if focused { ringed(s, ring) } else { s }
        };
        cosmic::style::Button::Custom {
            active: Box::new(move |focused, _| style(self.rest, focused)),
            disabled: Box::new(move |_| style(self.rest, false)),
            hovered: Box::new(move |focused, _| style(self.hover, focused)),
            pressed: Box::new(move |focused, _| style(self.pressed, focused)),
        }
    }
}

/// `s` with the ring of what has the keyboard's focus, as `shell::button`'s:
/// the border, unseen, is the gap.
fn ringed(s: widget::button::Style, ring: Color) -> widget::button::Style {
    let c = &tokens::now().control;
    widget::button::Style { border_width: c.focus_gap, border_color: Color::TRANSPARENT, outline_width: c.focus_w, outline_color: ring, ..s }
}

/// How far out of a control its ring goes.
pub(super) fn ring_reach() -> f32 {
    let c = &tokens::now().control;
    c.focus_gap + c.focus_w
}

/// A button of `content` on `plate`.
pub(in crate::surfaces) fn pressable<'a, M: Clone + 'static>(look: &Look, content: impl Into<Element<'a, M>>, plate: Plate, radius: f32, msg: M) -> Element<'a, M> {
    widget::button::custom(content).padding(0).class(plate.class(radius, look.focus_ink())).on_press(msg).into()
}

/// A button with no plate until the pointer is on it.
pub(in crate::surfaces) fn veiled<'a, M: Clone + 'static>(
    look: &Look,
    content: impl Into<Element<'a, M>>,
    rest: Option<Color>,
    ink: Color,
    corners: [f32; 4],
    msg: M,
) -> widget::Button<'a, M> {
    let veils = match rest {
        Some(fill) => [atop(look.control.fill, fill), fill],
        None => [look.control.hover, look.control.pressed],
    };
    veiled_by(look, content, rest, veils, ink, corners, msg)
}

/// The same, with what is on it under the pointer and pressed.
pub(super) fn veiled_by<'a, M: Clone + 'static>(
    look: &Look,
    content: impl Into<Element<'a, M>>,
    rest: Option<Color>,
    [hover, pressed]: [Color; 2],
    ink: Color,
    corners: [f32; 4],
    msg: M,
) -> widget::Button<'a, M> {
    let ring = look.focus_ink();
    let style = move |bg: Option<Color>, focused: bool| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = corners.into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        if focused { ringed(s, ring) } else { s }
    };
    widget::button::custom(content)
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |focused, _| style(rest, focused)),
            disabled: Box::new(move |_| style(rest, false)),
            hovered: Box::new(move |focused, _| style(Some(hover), focused)),
            pressed: Box::new(move |focused, _| style(Some(pressed), focused)),
        })
        .on_press(msg)
}

pub(in crate::surfaces) fn square<'a, M: 'a>(content: impl Into<Element<'a, M>>, w: f32, h: f32) -> widget::Container<'a, M, cosmic::Theme> {
    container(content).width(w).height(h).align_x(Alignment::Center).align_y(Alignment::Center)
}

/// A wide tile's symbol on its disc, lit while the tile is on.
fn disc<'a>(shared: &Shared<'a>, id: TileId) -> (Element<'a, Msg>, Color, Color) {
    let look = &shared.look;
    let (fill, ink) = if tile_toggled(id, shared) { lit(id, look) } else { (look.control.fill_2, look.fg) };
    (square(tile_icon(id, shared, TILE_SYMBOL, ink), DISC_SIZE, DISC_SIZE).into(), fill, ink)
}

/// The lines of a tile's title and of what is under it.
const TITLE_LINE: f32 = 14.0;
const SUB_LINE: f32 = 13.0;

/// What a tile says at its tallest, with its title on two lines.
pub(super) fn labels_h() -> f32 {
    2.0 * lume_ui::text::px(TITLE_LINE).round() + lume_ui::text::px(SUB_LINE).round()
}

fn labels<'a>(shared: &Shared<'a>, id: TileId) -> Element<'a, Msg> {
    let look = &shared.look;
    let mut sub = tile_subtitle(id, shared);
    if sub.is_empty() {
        sub = if tile_toggled(id, shared) { "On" } else { "Off" }.into();
    }
    said(look, id.title().to_string(), sub, sub_on_plate(look))
}

/// A tile's title, and what is under it in `ink`.
pub(super) fn said<'a>(look: &Look, title: String, sub: String, ink: Color) -> Element<'a, Msg> {
    container(widget::column::with_children(vec![
        lined(text(title), TITLE_LINE)
            .size(lume_ui::text::px(11.0))
            .font(cosmic::font::bold())
            .width(Length::Fill)
            .wrapping(Wrapping::Word)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(2)))
            .class(cosmic::style::Text::Color(look.fg))
            .into(),
        kit::fitted_title(sub, 10.0, 9.0, cosmic::font::default(), ink),
    ]))
    .width(Length::Fill)
    .clip(true)
    .into()
}

/// What is on a tile, and the plate under a small one that is on; the others
/// are on a card.
fn face<'a>(shared: &Shared<'a>, slot: TileSlot) -> (Element<'a, Msg>, Option<Plate>) {
    let look = &shared.look;
    if slot.span == 1 {
        let plate = tile_toggled(slot.id, shared).then(|| {
            let (fill, ink) = lit(slot.id, look);
            Plate::flat(look, fill, ink)
        });
        let ink = plate.map_or(look.fg, |p| p.ink);
        return (square(tile_icon(slot.id, shared, LONE_SYMBOL, ink), TILE_COL_W, tile_h()).into(), plate);
    }
    let (symbol, fill, _) = disc(shared, slot.id);
    let radius = control_radius();
    let disc = container(symbol).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(fill.into()),
        border: Border { radius: radius.into(), ..Default::default() },
        ..Default::default()
    })));
    (wide(disc.into(), labels(shared, slot.id)), None)
}

/// What is on a wide tile, its disc and its words.
pub(super) fn wide<'a>(disc: Element<'a, Msg>, words: Element<'a, Msg>) -> Element<'a, Msg> {
    container(widget::row::with_children(vec![disc, words]).spacing(9).align_y(Alignment::Center))
        .width(slot_width(2))
        .height(tile_h())
        .align_y(Alignment::Center)
        .padding(Padding { top: 0.0, right: TEXT_PAD_R, bottom: 0.0, left: DISC_INSET })
        .into()
}

/// A tile that is pressed whole.
fn pressed_whole<'a>(shared: &Shared<'a>, slot: TileSlot, msg: Msg) -> Element<'a, Msg> {
    let (look, radius) = (&shared.look, tile_radius());
    match face(shared, slot) {
        (face, Some(plate)) => pressable(look, face, plate, radius, msg),
        (face, None) => on_card(look, veiled_by(look, face, None, tile_veils(look), look.fg, [radius; 4], msg)).into(),
    }
}

pub(super) fn tile<'a>(shared: &Shared<'a>, slot: TileSlot) -> Element<'a, Msg> {
    let look = &shared.look;
    let radius = tile_radius();
    if slot.id != TileId::Wifi {
        return pressed_whole(shared, slot, Msg::Activate(slot.id));
    }
    if slot.span == 1 {
        return pressed_whole(shared, slot, Msg::OpenWifi);
    }
    // The disc turns the Wi-Fi on and off; the rest opens its networks.
    let (symbol, fill, ink) = disc(shared, slot.id);
    let disc = veiled(look, symbol, Some(fill), ink, [control_radius(); 4], Msg::WifiToggle);
    let rest = container(labels(shared, slot.id))
        .width(Length::Fill)
        .height(tile_h())
        .align_y(Alignment::Center)
        .padding(Padding { top: 0.0, right: TEXT_PAD_R, bottom: 0.0, left: 9.0 });
    let rest = veiled_by(look, rest, None, tile_veils(look), look.fg, [0.0, radius, radius, 0.0], Msg::OpenWifi).width(Length::Fill);
    let row = widget::row::with_children(vec![widget::Space::new().width(DISC_INSET).into(), disc.into(), rest.into()])
        .align_y(Alignment::Center);
    on_card(look, container(row).width(slot_width(slot.span)).height(tile_h())).into()
}

/// A tile while the controls are edited: its grip at the right, its badge
/// over the corner.
pub(super) fn edited_tile<'a>(shared: &Shared<'a>, slot: TileSlot, badge_hot: bool, grip_hot: bool, hot: bool, held: bool) -> Element<'a, Msg> {
    edited(shared, slot, badge_hot, grip_hot, hot, held, false)
}

/// The one that is dragged: over the others, which do not show through it.
pub(super) fn dragged_tile<'a>(shared: &Shared<'a>, slot: TileSlot) -> Element<'a, Msg> {
    edited(shared, slot, false, false, false, true, true)
}

fn edited<'a>(shared: &Shared<'a>, slot: TileSlot, badge_hot: bool, grip_hot: bool, hot: bool, held: bool, over: bool) -> Element<'a, Msg> {
    let look = &shared.look;
    let radius = tile_radius();
    let w = slot_width(slot.span);
    let (face, plate) = face(shared, slot);
    let grip = match (plate, grip_hot) {
        (Some(plate), _) => plate.ink,
        (_, true) => look.fg,
        _ => look.control.ink_3,
    };
    let grip = container(widget::Space::new()).width(3.0).height(16.0).class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style { background: Some(grip.into()), border: Border { radius: 1.5.into(), ..Default::default() }, ..Default::default() }
    })));
    let grip = container(grip)
        .width(w)
        .height(tile_h())
        .align_x(Alignment::End)
        .align_y(Alignment::Center)
        .padding(Padding { right: 4.0, ..Padding::ZERO });
    let tile = container(stack![face, grip].width(w).height(tile_h())).width(w).height(tile_h());
    // Its own plate, or the veil over the card's.
    let fill = |[rest, hover, pressed]: [Color; 3]| match (held, hot) {
        (true, _) => pressed,
        (_, true) => hover,
        _ => rest,
    };
    let filled = |color: Color| {
        cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(color.into()),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        }))
    };
    let tile: Element<'a, Msg> = match plate {
        Some(plate) => tile.class(filled(fill([plate.rest, plate.hover, plate.pressed]))).into(),
        None => {
            let [hover, pressed] = tile_veils(look);
            on_card(look, tile.class(filled(fill([Color::TRANSPARENT, hover, pressed])))).into()
        }
    };
    let tile = container(tile);
    let tile = if over { tile.class(filled(look.sheet.solid)) } else { tile };
    let (outer_w, outer_h) = (w + 2.0 * BADGE_BLEED, tile_h() + 2.0 * BADGE_BLEED);
    let at = BADGE_BLEED - BADGE_OFFSET;
    stack![
        container(tile).width(outer_w).height(outer_h).padding(BADGE_BLEED),
        pin(remove_badge(look, badge_hot)).x(at).y(at).overflow(true),
    ]
    .width(outer_w)
    .height(outer_h)
    .into()
}

/// The "−" that takes a control away.
pub(super) fn remove_badge<'a>(look: &Look, hot: bool) -> Element<'a, Msg> {
    let plate = Plate::button(look);
    let plate = if hot { Plate { rest: plate.hover, ..plate } } else { plate };
    let radius = BADGE_SIZE / 2.0;
    let ink = plate.ink;
    let dash = container(widget::Space::new()).width(8.0).height(1.6).class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style { background: Some(ink.into()), border: Border { radius: 0.8.into(), ..Default::default() }, ..Default::default() }
    })));
    // It hangs out of the tile: on a sheet's own colour, not on what is under it.
    let ground = if look.place == Place::Solid { look.sheet.solid } else { look.card.bg };
    let plate = plate.over(ground);
    // And with a sheet's line, to stand out of the tile.
    let line = atop(look.sheet.line, plate.rest);
    let class = cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(plate.rest.into()),
        border: Border { radius: radius.into(), width: 1.0, color: line },
        ..Default::default()
    }));
    square(dash, BADGE_SIZE, BADGE_SIZE).class(class).into()
}

/// "Edit Controls", and "Done" while they are edited.
pub(super) fn edit_controls<'a>(look: &Look, editing: bool) -> Element<'a, Msg> {
    let (label, plate) = if editing { ("Done", Plate::accent(look)) } else { ("Edit Controls", Plate::button(look)) };
    let label = text(label).size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(plate.ink));
    let label = container(label).height(24).padding([0, 13]).align_y(Alignment::Center);
    pressable(look, label, plate, control_radius(), Msg::EditControls)
}

/// A control that was taken away, to put back.
pub(super) fn add_chip<'a>(shared: &Shared<'a>, key: &'static str) -> Element<'a, Msg> {
    chip(&shared.look, control_icon(key, shared, CHIP_SYMBOL, shared.look.fg), control_label(key).to_string(), Msg::ShowControl(key))
}

pub(super) fn chip<'a>(look: &Look, symbol: Element<'a, Msg>, name: String, msg: Msg) -> Element<'a, Msg> {
    let label = text(name)
        .size(lume_ui::text::px(11.0))
        .font(cosmic::font::semibold())
        .wrapping(Wrapping::None)
        .class(cosmic::style::Text::Color(look.fg));
    let row = widget::row::with_children(vec![
        symbol,
        label.into(),
        kit::icon("plus", 13.0, kit::check_ink(look, false)),
    ])
    .spacing(6)
    .align_y(Alignment::Center);
    pressable(look, container(row).height(32).padding([0, 13]).align_y(Alignment::Center), Plate::button(look), control_radius(), msg)
}

/// Display's and Sound's card.
pub(super) fn module<'a>(look: &Look, heading: Element<'a, Msg>, body: Element<'a, Msg>) -> Element<'a, Msg> {
    on_card(look, widget::column::with_children(vec![heading, body]).spacing(6)).padding([11, 14]).width(Length::Fill).into()
}

/// What plays, and the buttons for it.
pub(super) fn media<'a>(look: &Look, title: &'a str, artist: &'a str, playing: bool) -> Element<'a, Msg> {
    let (fill, radius) = (look.mark.music, tokens::now().control.radius_small);
    let cover = square(kit::icon("music_note", 16.0, look.picture.ink), 38.0, 38.0).class(cosmic::style::Container::Custom(Box::new(
        move |_| container::Style { background: Some(fill.into()), border: Border { radius: radius.into(), ..Default::default() }, ..Default::default() },
    )));
    let line = |s: &'a str, size: f32, height: f32, font, ink| {
        lined(text(s), height)
            .size(lume_ui::text::px(size))
            .font(font)
            .wrapping(Wrapping::None)
            .width(Length::Fill)
            .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
            .class(cosmic::style::Text::Color(ink))
    };
    let words = widget::column::with_children(vec![
        line(title, 12.5, 16.0, cosmic::font::semibold(), look.fg).into(),
        line(artist, 11.0, 14.0, cosmic::font::default(), look.fg_subtle).into(),
    ])
    .spacing(1);
    let what = mouse_area(
        widget::row::with_children(vec![cover.into(), container(words).width(Length::Fill).clip(true).into()])
            .spacing(10)
            .align_y(Alignment::Center),
    )
    .interaction(mouse::Interaction::Pointer)
    .on_press(Msg::OpenIsland);
    let button = |name: &'static str, size: f32, msg: Msg| -> Element<'a, Msg> {
        let symbol = square(kit::icon(name, size, look.fg), MEDIA_BUTTON, MEDIA_BUTTON);
        veiled(look, symbol, None, look.fg, [MEDIA_BUTTON / 2.0; 4], msg).into()
    };
    let buttons = widget::row::with_children(vec![
        button("backward_fill", 14.0, Msg::MediaPrev),
        button(if playing { "pause_fill" } else { "play_fill" }, 16.0, Msg::MediaPlayPause),
        button("forward_fill", 14.0, Msg::MediaNext),
    ])
    .spacing(6);
    let row = widget::row::with_children(vec![container(what).width(Length::Fill).into(), buttons.into()])
        .spacing(10)
        .align_y(Alignment::Center);
    let card = on_card(look, row).padding(Padding { top: 10.0, right: 4.0, bottom: 10.0, left: 12.0 }).width(Length::Fill);
    container(card).padding([0.0, BADGE_BLEED]).width(Length::Fill).into()
}

/// Back, in the outputs' view.
pub(super) fn back<'a>(look: &Look) -> Element<'a, Msg> {
    pressable(look, square(kit::icon("chevron_left", 14.0, look.fg), 35.0, 35.0), Plate::button(look), 17.5, Msg::Back)
}

/// An output; the one in use on its plate, and marked.
pub(super) fn output<'a>(look: &Look, symbol: &'static str, name: String, current: bool, msg: Msg) -> Element<'a, Msg> {
    let label = text(name)
        .size(lume_ui::text::px(15.0))
        .font(if current { cosmic::font::semibold() } else { cosmic::font::default() })
        .wrapping(Wrapping::None)
        .width(Length::Fill)
        .ellipsize(Ellipsize::End(EllipsizeHeightLimit::Lines(1)))
        .class(cosmic::style::Text::Color(look.fg));
    let mut row = widget::row::with_capacity(3).spacing(10).align_y(Alignment::Center).push(kit::icon(symbol, 21.0, look.fg)).push(label);
    if current {
        row = row.push(kit::icon("checkmark_alt", 18.0, kit::check_ink(look, true)));
    }
    let radius = tokens::now().sheet.card_radius;
    let row = container(row).width(Length::Fill).height(55).align_y(Alignment::Center).padding([0, 15]);
    let plate = if current { Plate::chosen(look) } else { Plate::row(look) };
    widget::button::custom(row).padding(0).width(Length::Fill).class(plate.class(radius, look.focus_ink())).on_press(msg).into()
}

#[cfg(test)]
mod tests {
    use super::super::TILE_DEFAULTS;
    use super::*;

    /// Each tile's title on two lines, whole, and what is under it: at the size as built and at 18.
    #[test]
    fn a_tiles_title_has_its_room_at_a_large_letter_too() {
        kit::again_at_18(module_path!(), "a_tiles_title_has_its_room_at_a_large_letter_too");
        let large = lume_ui::text::scale() > 1.0;
        if !kit::nevoa() {
            assert_eq!(tile_h(), super::super::TILE_H);
            return;
        }
        assert_eq!(tile_h() > super::super::TILE_H, large, "{}", tile_h());
        assert!(labels_h() <= tile_h());
        let room = slot_width(2) - DISC_INSET - DISC_SIZE - 9.0 - TEXT_PAD_R;
        for id in TILE_DEFAULTS {
            // Two lines hold it where its widest word fits on one, and it is under two of them.
            let width = |s: &str| kit::text_width(s, lume_ui::text::px(11.0), cosmic::font::bold());
            assert!(id.title().split(' ').all(|word| width(word) <= room), "{:?} in {room}", id.title());
            // At the size as built, on one.
            assert!(width(id.title()) <= if large { 1.9 * room } else { room }, "{:?} in {room}", id.title());
        }
    }

    /// Edge for edge what a card is: the Wi-Fi's, one pressed whole, and a
    /// small one that is off, on both themes.
    #[test]
    fn a_tile_is_edged_as_the_cards_under_it() {
        use cosmic::iced::core::renderer::{Headless, Style};
        use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
        use cosmic::iced::{Font, Pixels, Size};
        if !kit::nevoa() {
            return;
        }
        const OUT: usize = 12;
        for dark in [false, true] {
            let look = Look::new_with_blur(dark, lume_ui::theme::accent(None, dark), 1.0, true)
                .with_popup_material(Some(0.72))
                .popup_look(if dark { 1.0 } else { 0.0 })
                .on_sheet();
            let (sv, media) = (crate::services::Services::default(), Default::default());
            let shared = Shared { look, animations: false, config: Default::default(), sv: &sv, media: &media };
            let shown = |what: Element<'_, Msg>, (w, h): (usize, usize)| -> Vec<u8> {
                let size = Size::new((w + 2 * OUT) as f32, (h + 2 * OUT) as f32);
                let new = <cosmic::Renderer as Headless>::new(Font::DEFAULT, Pixels(14.0), Some("tiny-skia"));
                let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
                let what: Element<'_, Msg> = container(what).padding(OUT as u16).into();
                let mut ui = UserInterface::build(what, size, Cache::default(), &mut renderer);
                ui.draw(&mut renderer, &cosmic::Theme::dark(), &Style { icon_color: look.fg, text_color: look.fg, scale_factor: 1.0 }, mouse::Cursor::Unavailable);
                renderer.screenshot(Size::new(size.width as u32, size.height as u32), 1.0, look.sheet.solid)
            };
            for (id, span) in [(TileId::Wifi, 2), (TileId::PowerMode, 2), (TileId::PowerMode, 1)] {
                let (w, h) = (slot_width(span) as usize, tile_h() as usize);
                let slot = TileSlot { id, row: 0, col: 0, span };
                let tile = shown(tile(&shared, slot), (w, h));
                let card = shown(on_card(&look, widget::Space::new().width(w as f32).height(h as f32)).into(), (w, h));
                // To 3 px in, short of what is on it.
                let (all, inner) = ((w + 2 * OUT, h + 2 * OUT), (OUT + 3)..);
                let mut edges = 0;
                for (x, y) in (0..all.1).flat_map(|y| (0..all.0).map(move |x| (x, y))) {
                    if inner.contains(&x) && inner.contains(&y) && x < all.0 - OUT - 3 && y < all.1 - OUT - 3 {
                        continue;
                    }
                    let at = 4 * (y * all.0 + x);
                    assert_eq!(tile[at..at + 4], card[at..at + 4], "{id:?}, {span} wide, dark {dark}, at {x}, {y}");
                    edges += usize::from(card[at..at + 4] != card[..4]);
                }
                assert!(edges > 2 * w, "the card is seen: {edges}");
            }
        }
    }

    /// Both lines of a tile, at rest, under the pointer and pressed, over black
    /// and over white: at 4.5, or in the whole ink where not even that reads.
    /// How opaque the shell is has no part in it. On what is solid the second
    /// line is the page's.
    #[test]
    fn what_a_tile_says_reads_over_any_wallpaper() {
        use lume_ui::palette::{READS, contrast};
        if !kit::nevoa() {
            return;
        }
        for dark in [false, true] {
            let of = |shell: f32| Look::new_with_blur(dark, lume_ui::theme::accent(None, dark), shell, true);
            let solid = of(1.0);
            assert_eq!(sub_on_plate(&solid), solid.fg_subtle, "dark {dark}");
            for opacity in [0.30, 0.50, 0.55, 0.65, 0.72, 0.86, 0.92, 1.0] {
                let [look, clearer] = [1.0, 0.92].map(|shell| of(shell).with_popup_material(Some(opacity)).popup_look(if dark { 1.0 } else { 0.0 }).on_sheet());
                let plate = Plate::tile(&look);
                let other = Plate::tile(&clearer);
                assert_eq!(plate.rest, look.sheet.card, "of the cards under the tiles");
                assert_eq!(
                    (look.card.bg, look.fg, sub_on_plate(&look), plate.rest, plate.hover, plate.pressed),
                    (clearer.card.bg, clearer.fg, sub_on_plate(&clearer), other.rest, other.hover, other.pressed),
                    "dark {dark} at {opacity}: the shell's opacity"
                );
                // The Wi-Fi's, a veil on the plate at rest, are the others'.
                let [hover, pressed] = tile_veils(&look).map(|veil| atop(veil, plate.rest));
                for (wifi, others) in [(hover, plate.hover), (pressed, plate.pressed)] {
                    let far = [wifi.r - others.r, wifi.g - others.g, wifi.b - others.b, wifi.a - others.a];
                    assert!(far.iter().all(|d| d.abs() < 1e-3), "dark {dark} at {opacity}: {wifi:?}, {others:?}");
                }
                for behind in [Color::BLACK, Color::WHITE] {
                    let sheet = atop(look.card.bg, behind);
                    for (state, fill) in [("rest", plate.rest), ("hover", plate.hover), ("pressed", plate.pressed), ("Wi-Fi hover", hover), ("Wi-Fi pressed", pressed)] {
                        for (line, ink) in [("title", look.fg), ("sub", sub_on_plate(&look))] {
                            let c = contrast(ink, atop(fill, sheet));
                            let at = format!("dark {dark} at {opacity} over {}, {state}, {line}: {c:.2}", if behind == Color::BLACK { "black" } else { "white" });
                            println!("TILE {at}");
                            assert!(c >= READS - 0.02 || ink == look.fg, "{at}");
                            // From here up, every one of them reads.
                            assert!(c >= READS - 0.02 || opacity < 0.72, "{at}");
                        }
                    }
                }
            }
        }
    }

    /// Only of a build in the new look: today's palette lights them its own way.
    #[test]
    fn what_is_on_a_lit_tile_reads() {
        if !kit::nevoa() {
            return;
        }
        for dark in [false, true] {
            // The factory's accent, light in the dark theme, and a deep one.
            for chosen in [None, Some("#006ECE")] {
                let look = Look::new(dark, lume_ui::theme::accent(chosen, dark), 1.0);
                for id in TILE_DEFAULTS {
                    let (fill, ink) = lit(id, &look);
                    let c = lume_ui::palette::contrast(ink, fill);
                    assert!(c >= 4.5, "{id:?}, dark {dark}, {chosen:?}: {c:.2}");
                }
            }
        }
    }
}
