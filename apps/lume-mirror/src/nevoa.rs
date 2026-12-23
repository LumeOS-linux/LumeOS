//! The same in the new look, on the sheets and buttons of lume_ui. Nothing
//! here decides what is said, nor what a button does: that is `view`'s, the
//! same in both looks.

use std::time::Duration;

use cosmic::iced::{Alignment, Background, Color, Length, Padding, Point, Rectangle, Size};
use cosmic::widget::{self, container, mouse_area};
use cosmic::{Apply, Element};
use lume_ui::palette::Palette;
use lume_ui::shell::button::{Kind, Size as Tall, button};
use lume_ui::shell::sheet::sheet;
use lume_ui::text::{self as ui_text, Style};
use lume_ui::{appear, sidebar, tokens};

use crate::view::{self, ICON, Notice, Press, RADIUS, Tool, Who};

/// Whether the new look is on. The one place that asks, and it goes with the
/// old one.
pub fn on() -> bool {
    tokens::now().nevoa()
}

/// The buttons under a notice, and what is between it and the window's sides.
const BLOCK_W: f32 = 300.0;
const SIDE: f32 = 16.0;
const TITLE_GAP: f32 = 24.0;
const TEXT_GAP: f32 = 6.0;
/// Two lines, so that the buttons are where they were with one.
const TEXT_H: f32 = 36.0;
const BUTTONS_GAP: f32 = 20.0;
const BUTTON_GAP: f32 = 8.0;
/// How much of the ring is seen under what is in it.
const RING: f32 = 0.3;

/// A capsule's edge to its buttons, and the line between two groups of them.
const PAD: f32 = 5.0;
const RULE: Size = Size::new(1.0, 12.0);
const RULE_GAP: f32 = 4.0;
const GLYPH: f32 = 17.0;

/// `notice`, `alpha` opaque, on the window's glass.
pub fn notice<'a, M: Clone + 'static>(
    notice: Notice,
    who: Who<'a>,
    look: &Palette,
    alpha: f32,
    time: Duration,
    on: impl Fn(Press) -> M,
) -> Element<'a, M> {
    let p = sidebar::on_glass(look);
    let ring = || widget::motion(view::svg(view::icon!("ring"), ICON, p.fg_subtle, 0.0)).opacity(RING).into();
    let drawn = |bytes| view::svg(bytes, ICON, p.fg_subtle, 0.0);
    let icon: Element<'a, M> = match notice {
        Notice::Off(_) => drawn(view::icon!("phone-off")),
        Notice::Locked => drawn(view::icon!("lock")),
        Notice::Choose => cosmic::iced::widget::stack(vec![ring(), drawn(view::icon!("phone"))]).into(),
        Notice::Connecting => {
            let arc = view::svg(view::icon!("arc"), ICON, p.mark(), view::turned(time));
            cosmic::iced::widget::stack(vec![ring(), drawn(view::icon!("phone")), arc]).into()
        }
    };
    let (title, text) = notice.words(who);
    let title = ui_text::text(title, Style::Title2)
        .font(cosmic::iced::Font { weight: Style::Title3.emphasized_weight(), ..Style::Title2.font() })
        .align_x(Alignment::Center)
        .width(Length::Fill)
        .class(cosmic::style::Text::Color(p.fg));
    // Body's, with the room between two lines that a row's has.
    let text = ui_text::text(text, Style::Row)
        .font(Style::Body.font())
        .align_x(Alignment::Center)
        .width(Length::Fill)
        .class(cosmic::style::Text::Color(p.fg_subtle));
    let buttons = notice.buttons(who).into_iter().map(|(label, main, press)| {
        let kind = if main { Kind::Primary } else { Kind::Neutral };
        button(label, p).size(Tall::Large).kind(kind).width(Length::Fill).on_press(on(press)).view()
    });
    let block = widget::column::with_children(vec![
        container(icon).center_x(Length::Fill).into(),
        widget::Space::new().height(TITLE_GAP).into(),
        title.into(),
        widget::Space::new().height(TEXT_GAP).into(),
        container(text).height(TEXT_H).into(),
        widget::Space::new().height(BUTTONS_GAP).into(),
        widget::column::with_children(buttons).spacing(BUTTON_GAP).into(),
    ])
    .max_width(BLOCK_W)
    .apply(container)
    .padding([0.0, SIDE])
    .center(Length::Fill);
    appear(block, alpha, 0.0, 1.0)
}

/// The sheet the notices are on, `share` of itself: as clear as the windows'
/// glass is.
pub fn plate<'a, M: 'a>(look: &Palette, share: f32) -> Element<'a, M> {
    let all = sheet(sidebar::on_glass(look), |_| widget::Space::new().width(Length::Fill).height(Length::Fill));
    appear(all.width(Length::Fill).corners(RADIUS), share, 0.0, 1.0)
}

/// How high the capsules are.
pub fn bar_h() -> f32 {
    tokens::now().control.height + 2.0 * PAD
}

/// Around the capsules, for their shadow: a card's, for they are a few pixels
/// from the phone, and theirs would fall on it.
pub fn room() -> Padding {
    let t = &tokens::now().sheet;
    Padding {
        top: (t.card_shadow_blur - t.card_shadow_y).max(0.0).ceil(),
        right: t.card_shadow_blur.ceil(),
        bottom: (t.card_shadow_blur + t.card_shadow_y).ceil(),
        left: t.card_shadow_blur.ceil(),
    }
}

/// The capsules over a phone `width` wide, on a surface with [`room`] around
/// them: its size, and where in it the pointer is theirs.
pub fn bar_surface(width: f32) -> (Size, Rectangle) {
    let (room, all) = (room(), Size::new(width, bar_h()));
    let size = Size::new(all.width + room.left + room.right, all.height + room.top + room.bottom);
    (size, Rectangle::new(Point::new(room.left, room.top), all))
}

/// The window's two on the left, the phone's keys on the right. The buttons
/// know by themselves when the pointer is on them.
pub fn bar<'a, M: Clone + 'static>(look: &Palette, live: bool, on: impl Fn(Tool) -> M + Copy + 'a) -> Element<'a, M> {
    // On the popups' material, where there is one.
    let p = if look.popup_opacity.is_some() { look.popup_look(look.popup_tone()) } else { *look };
    let capsule = |keys: Vec<Element<'a, M>>, p: Palette| -> Element<'a, M> {
        let keys = widget::row::with_children(keys).align_y(Alignment::Center);
        mouse_area(sheet(p, |_| keys).padding(PAD).menu().low()).on_press(on(Tool::Grab)).into()
    };
    let t = tokens::now();
    let inked = p.on_sheet();
    let (c, w) = (inked.control, inked.window);
    let own = Veils { hover: c.fill_2, pressed: w.pressed, ink: inked.fg };
    let closes = Veils { hover: w.close_hover, pressed: w.close_pressed, ink: w.on_close };
    let disc =
        Shape { reach: t.window.button, plate: t.window.disc, radius: t.window.disc / 2.0, glyph: t.window.glyph };
    let square =
        Shape { reach: t.control.height, plate: t.control.height, radius: t.control.radius_small, glyph: GLYPH };
    let mut row = vec![
        capsule(
            vec![
                key(view::icon!("minimize"), disc, own, &inked, on(Tool::Minimize)),
                key(view::icon!("close"), disc, closes, &inked, on(Tool::Close)),
            ],
            p,
        ),
        widget::Space::new().width(Length::Fill).into(),
    ];
    if live {
        let phone = |bytes, tool| key(bytes, square, own, &inked, on(tool));
        let rule = inked.card.divider;
        let rule = container(widget::Space::new().width(RULE.width).height(RULE.height)).class(
            cosmic::style::Container::Custom(Box::new(move |_| container::Style {
                background: Some(Background::Color(rule)),
                ..Default::default()
            })),
        );
        row.push(capsule(
            vec![
                phone(view::icon!("back"), Tool::Back),
                phone(view::icon!("home"), Tool::Home),
                phone(view::icon!("recents"), Tool::Recents),
                container(rule).padding([0.0, RULE_GAP]).into(),
                phone(view::icon!("rotate"), Tool::Rotate),
            ],
            p,
        ));
    }
    container(widget::row::with_children(row)).padding(room()).into()
}

/// A button of a capsule: as wide as it is pressed, the plate seen under the
/// pointer, and its glyph.
#[derive(Clone, Copy)]
struct Shape {
    reach: f32,
    plate: f32,
    radius: f32,
    glyph: f32,
}

/// Its plate under the pointer and pressed, and its ink then.
#[derive(Clone, Copy)]
struct Veils {
    hover: Color,
    pressed: Color,
    ink: Color,
}

fn key<'a, M: Clone + 'static>(
    bytes: &'static [u8],
    shape: Shape,
    veils: Veils,
    p: &Palette,
    press: M,
) -> Element<'a, M> {
    let (rest, accent) = (p.fg, p.mark());
    let focus_w = tokens::now().control.focus_w;
    let style = move |plate: Option<Color>, ink: Color, focused: bool| {
        let mut s = widget::button::Style::new();
        s.background = plate.map(Background::Color);
        s.border_radius = shape.radius.into();
        s.text_color = Some(ink);
        s.icon_color = Some(ink);
        if focused {
            s.outline_width = focus_w;
            s.outline_color = accent;
        }
        s
    };
    // Its colour is the button's, which changes under the pointer.
    let mut glyph = widget::icon::from_svg_bytes(bytes);
    glyph.symbolic = true;
    let glyph = widget::icon::icon(glyph).size(shape.glyph.round() as u16);
    let plate = widget::button::custom(container(glyph).center(shape.plate))
        .padding(0)
        .class(cosmic::style::Button::Custom {
            active: Box::new(move |focused, _| style(None, rest, focused)),
            disabled: Box::new(move |_| style(None, rest, false)),
            hovered: Box::new(move |focused, _| style(Some(veils.hover), veils.ink, focused)),
            pressed: Box::new(move |focused, _| style(Some(veils.pressed), veils.ink, focused)),
        })
        .on_press(press);
    container(plate).center_x(shape.reach).center_y(tokens::now().control.height).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pointer_is_the_capsules_where_they_are_and_not_on_their_shadow() {
        let (size, zone) = bar_surface(374.0);
        let room = room();
        assert_eq!((zone.width, zone.height), (374.0, bar_h()));
        assert_eq!((zone.x + zone.width + room.right, zone.y + zone.height + room.bottom), (size.width, size.height));
    }

    #[test]
    fn the_capsules_of_the_narrowest_phone_do_not_meet() {
        let t = tokens::now();
        let window = 2.0 * t.window.button + 2.0 * PAD;
        let phone = 4.0 * t.control.height + RULE.width + 2.0 * RULE_GAP + 2.0 * PAD;
        assert!(window + phone < view::BAR_MIN_W, "{window} + {phone}");
    }
}
