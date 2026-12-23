// SPDX-License-Identifier: GPL-3.0-only
//! What the desktop draws in the visual `nevoa`: its menus, the names of its
//! files and what is over them, of the shell's components and tokens. What
//! each thing does, and where it is, is the same in both (`main.rs`).

use cosmic::Element;
use cosmic::iced::widget::{Stack, pin, stack};
use cosmic::iced::{Alignment, Background, Border, Color, Length, Padding, Point, Size, Vector, mouse};
use cosmic::widget::{self, container};
use lume_ui::palette::{FrameColors, Palette};
use lume_ui::shell::menu::{self, Line};
use lume_ui::shell::{button, field, sheet};
use lume_ui::symbol::{self, sym};
use lume_ui::text::{self, Style};
use lume_ui::tokens;

use crate::layout::CELL;
use crate::{BADGE, BADGE_DASH, ICON_PLATE, ICON_TOP, Row, files};

/// How wide a menu is, and the one that opens out of it.
pub const MENU_W: f32 = 262.0;
pub const SUBMENU_W: f32 = 200.0;

/// Whether this is the visual in use.
pub fn on() -> bool {
    tokens::now().nevoa()
}

/// A menu of `rows`, `width` wide, those of `lit` lit. The desktop follows the
/// pointer itself (`Desktop::menu_drag`): on the way to a submenu the rows
/// crossed do not light, and a press on one does not choose it, so nothing in
/// it hears the pointer.
pub fn menu<'a, M: Clone + 'static>(list: &'a [Row], width: f32, lit: impl Fn(usize) -> bool, nothing: M, palette: Palette) -> Element<'a, M> {
    let menu = rows(list, lit, nothing, palette).width(width).view();
    let over = widget::mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill)).interaction(mouse::Interaction::Idle);
    stack![menu, over].into()
}

/// The shell's menu of `rows`.
pub fn rows<'a, M: Clone + 'static>(rows: &'a [Row], lit: impl Fn(usize) -> bool, nothing: M, palette: Palette) -> menu::Menu<'a, M> {
    let lines = rows.iter().enumerate().map(|(i, row)| -> Line<'a, M> {
        let item = |label: &'a str| menu::item(label, nothing.clone()).lit(lit(i));
        match row {
            Row::Item(label, _) => item(label).into(),
            Row::Check(label, _, on) => item(label).checked(*on).into(),
            Row::Sub(label, _) => item(label).sub().into(),
            Row::Sep => menu::separator(),
        }
    });
    menu::menu(lines.collect(), palette).marks_left()
}

/// Between a file's picture and its name.
pub const NAME_GAP: f32 = 2.0;

/// How many lines of a file's name, each `line` tall, are whole in what its
/// cell has under the picture: two, or one with the letters larger.
pub fn name_lines(line: f32) -> usize {
    let room = CELL.height - ICON_TOP - f32::from(files::ICON) - 2.0 * ICON_PLATE - NAME_GAP;
    if 2.0 * line <= room + 0.5 { 2 } else { 1 }
}

/// Where the shade of a name is drawn around it: close, and a little further.
const NEAR: f32 = 1.0;
const FAR: f32 = 2.0;
const AROUND: [(f32, f32); 8] = [(0.0, 1.0), (0.0, -1.0), (1.0, 0.0), (-1.0, 0.0), (0.7, 0.7), (0.7, -0.7), (-0.7, 0.7), (-0.7, -0.7)];

/// Every step of the shade from the name it is under, and how dark it is
/// there: as `far` further out, as two of those close by.
fn shade_steps(far: f32) -> impl Iterator<Item = (Vector, f32)> {
    let near = 1.0 - (1.0 - far).powi(2);
    [(FAR, far), (NEAR, near)].into_iter().flat_map(|(r, a)| AROUND.into_iter().map(move |(x, y)| (Vector::new(x * r, y * r), a)))
}

/// A name over the wallpaper, `written` in the ink it is given: light, with a
/// dark shade all around its letters, so that it reads on a white one too. (A
/// text has no shadow of its own: it is the same one, under it.)
pub fn over_wallpaper<'a, M: 'a>(written: impl Fn(Color) -> Element<'a, M>, palette: &Palette) -> Element<'a, M> {
    let c = palette.bar.get(true);
    // The first one, unseen, is what takes room.
    let mut layers = vec![written(Color::TRANSPARENT)];
    layers.extend(shade_steps(tokens::now().wall.shade).map(|(by, a)| {
        let shade = written(Color { a, ..c.veil });
        pin(shade).position(Point::ORIGIN + by).overflow(true).into()
    }));
    layers.push(written(palette.picture.ink));
    Stack::with_children(layers).into()
}

/// A name chosen, or the plate of its picture: `fill` under it.
pub fn plate<'a, M: 'a>(content: impl Into<Element<'a, M>>, fill: Option<Color>, radius: f32, padding: [f32; 2]) -> Element<'a, M> {
    container(content)
        .padding(padding)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: fill.map(Background::Color),
            border: Border { radius: radius.into(), ..Default::default() },
            ..Default::default()
        })))
        .into()
}

/// Edit mode's «−»: a small round sheet, as it is where nothing shows through.
pub fn minus<'a, M: 'a>(palette: Palette) -> Element<'a, M> {
    let ink = palette.fg;
    let dash = container(widget::Space::new()).width(BADGE_DASH.width).height(BADGE_DASH.height).class(cosmic::style::Container::Custom(Box::new(
        move |_| container::Style { background: Some(Background::Color(ink)), ..Default::default() },
    )));
    sheet::sheet(palette, |_| container(dash).center(BADGE)).corners(BADGE / 2.0).low().view()
}

/// The target shortcuts are taken to, to be taken off the desktop: a sheet
/// nothing shows through, in red with the pointer on it.
pub fn target<'a, M: 'a>(content: impl FnOnce(Color) -> Element<'a, M>, lit: bool, [width, height]: [f32; 2], palette: Palette) -> Element<'a, M> {
    let ink = if lit { palette.sheet.solid } else { palette.fg };
    let radius = tokens::now().menu.card_radius;
    let content = container(content(ink)).center_x(width).center_y(height);
    if !lit {
        return sheet::sheet(palette, |_| content).menu().view();
    }
    let none = cosmic::iced::Shadow::default();
    lume_ui::frame::framed(content, palette.danger, radius, FrameColors::line(palette.sheet.line), none).into()
}

/// The gallery's «+» on the preview under the pointer.
pub fn plus<'a, M: 'a>(palette: Palette) -> Element<'a, M> {
    let c = palette.control;
    let plus = symbol::symbol(sym::PLUS, Style::Subheadline.size(), Style::Row.weight()).class(cosmic::style::Text::Color(c.on_accent));
    let raised = button::raised(tokens::now(), &palette, [c.accent_top, palette.accent]);
    lume_ui::relief::relief(container(plus).center(BADGE), raised, BADGE / 2.0).into()
}

/// What the gallery's widgets are looked for with.
pub fn search<'a, M: Clone + 'static>(hint: &'a str, query: &'a str, on_input: fn(String) -> M, palette: Palette) -> Element<'a, M> {
    let glyph = |s| symbol::symbol(s, Style::Subheadline.size(), Style::Row.weight()).class(cosmic::style::Text::Color(palette.fg_subtle));
    let lens = container(glyph(sym::MAGNIFYINGGLASS)).padding(Padding { right: 7.0, ..Padding::ZERO });
    let mut input = widget::text_input::text_input(hint, query).on_input(on_input).width(Length::Fill).leading_icon(lens.into());
    if !query.is_empty() {
        let clear = widget::mouse_area(container(glyph(sym::XMARK)).center(18));
        input = input.trailing_icon(clear.interaction(mouse::Interaction::Pointer).on_press(on_input(String::new())).into());
    }
    field::field(input, false, palette).into()
}

/// How tall a notice over the desktop is.
pub const NOTICE_H: f32 = 56.0;

/// Something said over the desktop, and what puts it back: a sheet nothing
/// shows through.
pub fn notice<'a, M: Clone + 'static>(said: &'a str, undo: Option<(&'a str, M)>, size: Size, palette: Palette) -> Element<'a, M> {
    let set = tokens::now();
    let said = text::body(said).width(Length::Fill);
    let undo = undo.map(|(label, message)| button::button(label, palette).size(button::Size::Small).on_press(message).view());
    let row = widget::row::with_capacity(2).spacing(set.dialog.button_gap).align_y(Alignment::Center).push(said).push_maybe(undo);
    let pad = Padding { left: 18.0, right: 14.0, ..Padding::ZERO };
    sheet::sheet(palette, |_| container(row).padding(pad).width(size.width).center_y(size.height)).menu().view()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_has_as_many_lines_as_are_whole() {
        assert_eq!([15.0, 15.2, 16.2, 18.5, 23.0].map(name_lines), [2, 2, 1, 1, 1]);
    }
}
