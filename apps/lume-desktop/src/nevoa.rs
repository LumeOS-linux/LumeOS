// SPDX-License-Identifier: GPL-3.0-only
//! What the desktop draws in the visual `nevoa`: its menus, the names of its
//! files and what is over them, of the shell's components and tokens. What
//! each thing does, and where it is, is the same in both (`main.rs`).

use cosmic::Element;
use cosmic::iced::widget::{Stack, pin, stack};
use cosmic::iced::{Background, Border, Color, Length, Point, Vector, mouse};
use cosmic::widget::{self, container};
use lume_ui::palette::{FrameColors, Palette};
use lume_ui::shell::menu::{self, Line};
use lume_ui::shell::sheet;
use lume_ui::tokens;

use crate::{BADGE, BADGE_DASH, Row};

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
pub fn menu<'a, M: Clone + 'static>(rows: &'a [Row], width: f32, lit: impl Fn(usize) -> bool, nothing: M, palette: Palette) -> Element<'a, M> {
    let lines = rows.iter().enumerate().map(|(i, row)| -> Line<'a, M> {
        let item = |label: &'a str| menu::item(label, nothing.clone()).lit(lit(i));
        match row {
            Row::Item(label, _) => item(label).into(),
            Row::Check(label, _, on) => item(label).checked(*on).into(),
            Row::Sub(label, _) => item(label).sub().into(),
            Row::Sep => menu::separator(),
        }
    });
    let menu = menu::menu(lines.collect(), palette).marks_left().width(width).view();
    let over = widget::mouse_area(widget::Space::new().width(Length::Fill).height(Length::Fill)).interaction(mouse::Interaction::Idle);
    stack![menu, over].into()
}

/// Where the shade of a name is drawn around it: close, and a little further.
const NEAR: f32 = 1.0;
const FAR: f32 = 2.0;
const AROUND: [(f32, f32); 8] = [(0.0, 1.0), (0.0, -1.0), (1.0, 0.0), (-1.0, 0.0), (0.7, 0.7), (0.7, -0.7), (-0.7, 0.7), (-0.7, -0.7)];

/// Every step of the shade from the name it is under.
fn shade_steps() -> impl Iterator<Item = Vector> {
    [FAR, NEAR].into_iter().flat_map(|r| AROUND.into_iter().map(move |(x, y)| Vector::new(x * r, y * r)))
}

/// A name over the wallpaper, `written` in the ink it is given: light, with a
/// dark shade all around its letters, so that it reads on a white one too. (A
/// text has no shadow of its own: it is the same one, under it.)
pub fn over_wallpaper<'a, M: 'a>(written: impl Fn(Color) -> Element<'a, M>, palette: &Palette) -> Element<'a, M> {
    let c = palette.bar.get(true);
    let shade = Color { a: tokens::now().wall.shade, ..c.veil };
    // The first one, unseen, is what takes room.
    let mut layers = vec![written(Color::TRANSPARENT)];
    layers.extend(shade_steps().map(|by| pin(written(shade)).position(Point::ORIGIN + by).overflow(true).into()));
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
