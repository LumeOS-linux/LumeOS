// SPDX-License-Identifier: GPL-3.0-or-later
//! The Control Center in the new look (`nevoa`): its tiles, its cards and its
//! buttons, as the approved screens `cc`, `cc-editar` and `cc-audio`. What
//! they say and do is `cc.rs`'s, in both looks; which of the two is drawn is
//! asked there, once for each piece.

use cosmic::Element;
use cosmic::iced::core::text::{Ellipsize, EllipsizeHeightLimit, LineHeight};
use cosmic::iced::gradient::Linear;
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::widget::{pin, stack};
use cosmic::iced::{Alignment, Background, Border, Color, Gradient, Length, Padding, Radians, mouse};
use cosmic::widget::{self, container, mouse_area, text};
use lume_ui::palette::{Place, atop};
use lume_ui::relief::relief;
use lume_ui::shell::{button as control, sheet};
use lume_ui::tokens;

use super::{
    BADGE_BLEED, BADGE_OFFSET, BADGE_SIZE, DISC_INSET, DISC_SIZE, MEDIA_BUTTON, Msg, TEXT_PAD_R, TILE_COL_W, TILE_H, TileId,
    TileSlot, control_icon, control_label, slot_width, tile_icon, tile_subtitle, tile_toggled,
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

/// The corners of a tile, of what is on it and of a row as tall.
fn tile_radius() -> f32 {
    tokens::now().menu.card_radius
}

fn control_radius() -> f32 {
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

/// Secondary words on a raised plate: over the dark glass only the ink reads.
fn sub_on_plate(look: &Look) -> Color {
    if look.dark && look.place != Place::Solid { look.fg } else { look.fg_subtle }
}

/// A plate's colours: from top to base at rest, under the pointer, pressed,
/// and its ink.
#[derive(Clone, Copy)]
pub(in crate::surfaces) struct Plate {
    rest: [Color; 2],
    hover: Color,
    pressed: Color,
    pub(in crate::surfaces) ink: Color,
}

impl Plate {
    pub(in crate::surfaces) fn raised(look: &Look) -> Plate {
        let c = &look.control;
        Plate { rest: [c.top, c.base], hover: c.hover, pressed: c.pressed, ink: look.fg }
    }

    fn accent(look: &Look) -> Plate {
        let c = &look.control;
        Plate { rest: [c.accent_top, look.accent], hover: c.accent_hover, pressed: c.accent_pressed, ink: c.on_accent }
    }

    /// Over `ground`, for what hangs out of its card: nothing under it shows.
    pub(in crate::surfaces) fn over(self, ground: Color) -> Plate {
        Plate { rest: self.rest.map(|c| atop(c, ground)), hover: atop(self.hover, ground), pressed: atop(self.pressed, ground), ..self }
    }

    /// All in one colour: a small tile that is on.
    fn flat(look: &Look, color: Color, ink: Color) -> Plate {
        Plate { rest: [color; 2], hover: atop(look.control.fill, color), pressed: color, ink }
    }

    fn background(&self) -> Background {
        let [top, base] = self.rest;
        if top == base {
            return top.into();
        }
        Gradient::Linear(Linear::new(Radians(std::f32::consts::PI)).add_stop(0.0, top).add_stop(1.0, base)).into()
    }

    fn class(self, radius: f32, accent: Color) -> cosmic::style::Button {
        let style = move |bg: Background, focused: bool| {
            let mut s = widget::button::Style::new();
            s.background = Some(bg);
            s.border_radius = radius.into();
            s.text_color = Some(self.ink);
            s.icon_color = Some(self.ink);
            if focused { ringed(s, accent) } else { s }
        };
        cosmic::style::Button::Custom {
            active: Box::new(move |focused, _| style(self.background(), focused)),
            disabled: Box::new(move |_| style(self.background(), false)),
            hovered: Box::new(move |focused, _| style(self.hover.into(), focused)),
            pressed: Box::new(move |focused, _| style(self.pressed.into(), focused)),
        }
    }

    /// The same where nothing is pressed.
    fn style(self, radius: f32) -> cosmic::style::Container<'static> {
        cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(self.background()),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        }))
    }
}

/// `s` with the ring of what has the keyboard's focus, as `shell::button`'s:
/// the border, unseen, is the gap.
fn ringed(s: widget::button::Style, accent: Color) -> widget::button::Style {
    let c = &tokens::now().control;
    widget::button::Style { border_width: c.focus_gap, border_color: Color::TRANSPARENT, outline_width: c.focus_w, outline_color: accent, ..s }
}

/// `content`, which draws its own plate, on a raised control's shadows.
pub(in crate::surfaces) fn lifted<'a, M: 'a>(look: &Look, content: impl Into<Element<'a, M>>, radius: f32) -> Element<'a, M> {
    relief(content, control::raised(tokens::now(), look, [Color::TRANSPARENT; 2]), radius).into()
}

/// A button of `content` on `plate`.
pub(in crate::surfaces) fn pressable<'a, M: Clone + 'static>(look: &Look, content: impl Into<Element<'a, M>>, plate: Plate, radius: f32, msg: M) -> Element<'a, M> {
    lifted(look, widget::button::custom(content).padding(0).class(plate.class(radius, look.accent)).on_press(msg), radius)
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
    let (hover, pressed) = match rest {
        Some(fill) => (atop(look.control.fill, fill), fill),
        None => (look.control.fill_2, look.control.fill),
    };
    let accent = look.accent;
    let style = move |bg: Option<Color>, focused: bool| {
        let mut s = widget::button::Style::new();
        s.background = bg.map(Background::Color);
        s.border_radius = corners.into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        if focused { ringed(s, accent) } else { s }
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

fn labels<'a>(shared: &Shared<'a>, id: TileId) -> Element<'a, Msg> {
    let look = &shared.look;
    let mut sub = tile_subtitle(id, shared);
    if sub.is_empty() {
        sub = if tile_toggled(id, shared) { "On" } else { "Off" }.into();
    }
    container(widget::column::with_children(vec![
        kit::fitted_title(id.title(), 11.0, 10.5, cosmic::font::bold(), look.fg),
        text(sub)
            .size(lume_ui::text::px(10.0))
            .wrapping(Wrapping::None)
            .class(cosmic::style::Text::Color(sub_on_plate(look)))
            .into(),
    ]))
    .width(Length::Fill)
    .clip(true)
    .into()
}

/// What is on a tile, and the plate under it.
fn face<'a>(shared: &Shared<'a>, slot: TileSlot) -> (Element<'a, Msg>, Plate) {
    let look = &shared.look;
    if slot.span == 1 {
        let plate = if tile_toggled(slot.id, shared) {
            let (fill, ink) = lit(slot.id, look);
            Plate::flat(look, fill, ink)
        } else {
            Plate::raised(look)
        };
        return (square(tile_icon(slot.id, shared, LONE_SYMBOL, plate.ink), TILE_COL_W, TILE_H).into(), plate);
    }
    let (symbol, fill, _) = disc(shared, slot.id);
    let radius = control_radius();
    let disc = container(symbol).class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(fill.into()),
        border: Border { radius: radius.into(), ..Default::default() },
        ..Default::default()
    })));
    let row = widget::row::with_children(vec![disc.into(), labels(shared, slot.id)]).spacing(9).align_y(Alignment::Center);
    let face = container(row)
        .width(slot_width(slot.span))
        .height(TILE_H)
        .align_y(Alignment::Center)
        .padding(Padding { top: 0.0, right: TEXT_PAD_R, bottom: 0.0, left: DISC_INSET });
    (face.into(), Plate::raised(look))
}

pub(super) fn tile<'a>(shared: &Shared<'a>, slot: TileSlot) -> Element<'a, Msg> {
    let look = &shared.look;
    let radius = tile_radius();
    if slot.id != TileId::Wifi {
        let (face, plate) = face(shared, slot);
        return pressable(look, face, plate, radius, Msg::Activate(slot.id));
    }
    if slot.span == 1 {
        let (face, plate) = face(shared, slot);
        return pressable(look, face, plate, radius, Msg::OpenWifi);
    }
    // The disc turns the Wi-Fi on and off; the rest opens its networks.
    let (symbol, fill, ink) = disc(shared, slot.id);
    let disc = veiled(look, symbol, Some(fill), ink, [control_radius(); 4], Msg::WifiToggle);
    let rest = container(labels(shared, slot.id))
        .width(Length::Fill)
        .height(TILE_H)
        .align_y(Alignment::Center)
        .padding(Padding { top: 0.0, right: TEXT_PAD_R, bottom: 0.0, left: 9.0 });
    let rest = veiled(look, rest, None, look.fg, [0.0, radius, radius, 0.0], Msg::OpenWifi).width(Length::Fill);
    let row = widget::row::with_children(vec![widget::Space::new().width(DISC_INSET).into(), disc.into(), rest.into()])
        .align_y(Alignment::Center);
    let tile = container(row).width(slot_width(slot.span)).height(TILE_H).class(Plate::raised(look).style(radius));
    lifted(look, tile, radius)
}

/// A tile while the controls are edited: its grip at the right, its badge
/// over the corner.
pub(super) fn edited_tile<'a>(shared: &Shared<'a>, slot: TileSlot, badge_hot: bool, grip_hot: bool, hot: bool, held: bool) -> Element<'a, Msg> {
    let look = &shared.look;
    let radius = tile_radius();
    let w = slot_width(slot.span);
    let (face, plate) = face(shared, slot);
    let plate = match (held, hot) {
        (true, _) => Plate { rest: [plate.pressed; 2], ..plate },
        (_, true) => Plate { rest: [plate.hover; 2], ..plate },
        _ => plate,
    };
    let lone_on = slot.span == 1 && tile_toggled(slot.id, shared);
    let grip = match (lone_on, grip_hot) {
        (true, _) => plate.ink,
        (_, true) => look.fg,
        _ => look.control.ink_3,
    };
    let grip = container(widget::Space::new()).width(3.0).height(16.0).class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style { background: Some(grip.into()), border: Border { radius: 1.5.into(), ..Default::default() }, ..Default::default() }
    })));
    let grip = container(grip)
        .width(w)
        .height(TILE_H)
        .align_x(Alignment::End)
        .align_y(Alignment::Center)
        .padding(Padding { right: 4.0, ..Padding::ZERO });
    let tile = container(stack![face, grip].width(w).height(TILE_H)).width(w).height(TILE_H).class(plate.style(radius));
    let (outer_w, outer_h) = (w + 2.0 * BADGE_BLEED, TILE_H + 2.0 * BADGE_BLEED);
    let at = BADGE_BLEED - BADGE_OFFSET;
    stack![
        container(lifted(look, tile, radius)).width(outer_w).height(outer_h).padding(BADGE_BLEED),
        pin(remove_badge(look, badge_hot)).x(at).y(at).overflow(true),
    ]
    .width(outer_w)
    .height(outer_h)
    .into()
}

/// The "−" that takes a control away.
pub(super) fn remove_badge<'a>(look: &Look, hot: bool) -> Element<'a, Msg> {
    let plate = Plate::raised(look);
    let plate = if hot { Plate { rest: [plate.hover; 2], ..plate } } else { plate };
    let radius = BADGE_SIZE / 2.0;
    let ink = plate.ink;
    let dash = container(widget::Space::new()).width(8.0).height(1.6).class(cosmic::style::Container::Custom(Box::new(move |_| {
        container::Style { background: Some(ink.into()), border: Border { radius: 0.8.into(), ..Default::default() }, ..Default::default() }
    })));
    // It hangs out of the tile: on a sheet's own colour, not on what is under it.
    let ground = if look.place == Place::Solid { look.sheet.solid } else { look.card.bg };
    let plate = plate.over(ground);
    // And with a sheet's line: white on a white tile, its shadow alone loses it.
    let line = atop(look.sheet.line, plate.rest[1]);
    let class = cosmic::style::Container::Custom(Box::new(move |_| container::Style {
        background: Some(plate.background()),
        border: Border { radius: radius.into(), width: 1.0, color: line },
        ..Default::default()
    }));
    lifted(look, square(dash, BADGE_SIZE, BADGE_SIZE).class(class), radius)
}

/// "Edit Controls", and "Done" while they are edited.
pub(super) fn edit_controls<'a>(look: &Look, editing: bool) -> Element<'a, Msg> {
    let (label, plate) = if editing { ("Done", Plate::accent(look)) } else { ("Edit Controls", Plate::raised(look)) };
    let label = text(label).size(lume_ui::text::px(11.0)).font(cosmic::font::semibold()).class(cosmic::style::Text::Color(plate.ink));
    let label = container(label).height(24).padding([0, 13]).align_y(Alignment::Center);
    pressable(look, label, plate, control_radius(), Msg::EditControls)
}

/// A control that was taken away, to put back.
pub(super) fn add_chip<'a>(shared: &Shared<'a>, key: &'static str) -> Element<'a, Msg> {
    let look = &shared.look;
    let label = text(control_label(key))
        .size(lume_ui::text::px(11.0))
        .font(cosmic::font::semibold())
        .wrapping(Wrapping::None)
        .class(cosmic::style::Text::Color(look.fg));
    let row = widget::row::with_children(vec![
        control_icon(key, shared, CHIP_SYMBOL, look.fg),
        label.into(),
        kit::icon("plus", 13.0, kit::check_ink(look, false)),
    ])
    .spacing(6)
    .align_y(Alignment::Center);
    pressable(look, container(row).height(32).padding([0, 13]).align_y(Alignment::Center), Plate::raised(look), control_radius(), Msg::ShowControl(key))
}

/// Display's and Sound's card.
pub(super) fn module<'a>(look: &Look, heading: Element<'a, Msg>, body: Element<'a, Msg>) -> Element<'a, Msg> {
    sheet::card(*look, |_| widget::column::with_children(vec![heading, body]).spacing(6)).padding([11, 14]).width(Length::Fill).into()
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
    let card = sheet::card(*look, |_| row).padding(Padding { top: 10.0, right: 4.0, bottom: 10.0, left: 12.0 }).width(Length::Fill);
    container(card).padding([0.0, BADGE_BLEED]).width(Length::Fill).into()
}

/// Back, in the outputs' view.
pub(super) fn back<'a>(look: &Look) -> Element<'a, Msg> {
    pressable(look, square(kit::icon("chevron_left", 14.0, look.fg), 35.0, 35.0), Plate::raised(look), 17.5, Msg::Back)
}

/// An output: raised, and marked, the one in use; the others under the pointer.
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
        row = row.push(kit::icon("checkmark_alt", 18.0, kit::check_ink(look, false)));
    }
    let radius = tokens::now().sheet.card_radius;
    let row = container(row).width(Length::Fill).height(55).align_y(Alignment::Center).padding([0, 15]);
    if current {
        let button = widget::button::custom(row).padding(0).width(Length::Fill).class(Plate::raised(look).class(radius, look.accent)).on_press(msg);
        return lifted(look, button, radius);
    }
    let bare = Plate { rest: [Color::TRANSPARENT; 2], hover: Color::TRANSPARENT, pressed: Color::TRANSPARENT, ink: look.fg };
    let button = widget::button::custom(row).padding(0).width(Length::Fill).class(bare.class(radius, look.accent)).on_press(msg);
    crate::hover::veil(button, look.control.top, radius)
        .pressed(look.control.pressed)
        .relief(control::raised(tokens::now(), look, [look.control.top, look.control.base]))
        .into()
}

#[cfg(test)]
mod tests {
    use super::super::TILE_DEFAULTS;
    use super::*;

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
