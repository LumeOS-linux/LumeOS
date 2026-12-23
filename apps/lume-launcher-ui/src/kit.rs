//! What the search is made of in the new look: lume-ui's own controls, and
//! the few pieces that only a list of results has.

use cosmic::Element;
use cosmic::iced::widget::{container, svg};
use cosmic::iced::{Border, Color, Padding, mouse};
use cosmic::widget::mouse_area;
use lume_ui::palette::{Palette, Place};
use lume_ui::relief::{Relief, relief};
use lume_ui::shell::{button, label, menu, sheet};
use lume_ui::tokens;

use crate::Message;

/// The plate of a raised control at rest: under the chosen row.
pub fn raised(p: &Palette) -> Relief {
    button::raised(tokens::now(), p, [p.control.top, p.control.base])
}

/// What the sheet is painted with.
pub fn ground(p: &Palette) -> Color {
    if p.place == Place::Solid { p.sheet.solid } else { p.card.bg }
}

pub fn tinted<'a, M: 'a>(icon: svg::Handle, size: f32, color: Color) -> Element<'a, M> {
    svg(icon)
        .width(size)
        .height(size)
        .class(cosmic::style::Svg::Custom(std::rc::Rc::new(move |_| svg::Style { color: Some(color) })))
        .into()
}

/// What stands for a file, or for a program without an icon.
pub fn disc<'a, M: 'a>(content: Element<'a, M>, size: f32, p: &Palette) -> Element<'a, M> {
    badge(content, size, p.control.fill_2)
}

/// The same, of another colour.
pub fn badge<'a, M: 'a>(content: Element<'a, M>, size: f32, fill: Color) -> Element<'a, M> {
    let radius = tokens::now().label.radius;
    container(content)
        .center(size)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: Some(fill.into()),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// The mode it is in.
pub fn mode<'a>(icon: svg::Handle, name: &'static str, p: &Palette) -> Element<'a, Message> {
    label::label(name, label::Kind::Accent, *p).icon(tinted(icon, 13.0, p.fg)).large().into()
}

/// What a row does besides opening. The list moves under the pointer: it is
/// not one of the controls the keyboard goes through.
pub fn row_button<'a>(icon: svg::Handle, size: f32, p: &Palette, on: Message) -> Element<'a, Message> {
    let t = &tokens::now().control;
    let plate = container(tinted(icon, size, p.fg)).center(t.height_tiny);
    mouse_area(relief(plate, raised(p), t.radius_tiny)).interaction(mouse::Interaction::Pointer).on_press(on).into()
}

/// The menu of `lines`, its `lit`th one lit: by the keyboard, and by the
/// pointer, which lights one as it comes onto it. What cannot be chosen does
/// not count.
pub fn menu<'a>(lines: Vec<menu::Line<'a, Message>>, lit: usize, width: f32, p: &Palette) -> Element<'a, Message> {
    let stops: Vec<usize> = lines.iter().enumerate().filter(|(_, l)| l.takes()).map(|(i, _)| i).collect();
    let on = stops.get(lit).copied();
    let place = move |line: usize| stops.iter().position(|&stop| stop == line).unwrap_or(lit);
    let menu = menu::menu(lines, *p).width(width).tall().lit(on);
    let menu = menu.on_pointer(move |line| Message::PopoverHover(place(line)));
    mouse_area(menu).on_press(Message::Nop).into()
}

/// The search itself, on its sheet.
pub fn card<'a>(content: Element<'a, Message>, p: &Palette) -> Element<'a, Message> {
    sheet::sheet(*p, |_| content).padding(Padding::ZERO).into()
}
