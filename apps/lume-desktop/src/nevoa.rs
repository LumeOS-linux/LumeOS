// SPDX-License-Identifier: GPL-3.0-only
//! What the desktop draws in the visual `nevoa`: its menus, the names of its
//! files and what is over them, of the shell's components and tokens. What
//! each thing does, and where it is, is the same in both (`main.rs`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use cosmic::Element;
use cosmic::iced::advanced::text::{self as atext, Paragraph as _};
use cosmic::iced::advanced::graphics;
use cosmic::iced::widget::{pin, stack};
use cosmic::iced::{Alignment, Background, Border, Color, ContentFit, Font, Length, Padding, Point, Size, mouse};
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

/// A file's name in `ink`, as wide as its cell leaves it, on `lines` at most.
pub fn name<'a, M: 'a>(name: &'a str, lines: usize, ink: Color) -> Element<'a, M> {
    text::callout(name)
        .width(NAME_W)
        .align_x(atext::Alignment::Center)
        .wrapping(NAME_WRAP)
        .ellipsize(cut(lines))
        .class(cosmic::style::Text::Color(ink))
        .into()
}

const NAME_W: f32 = CELL.width - 10.0;
const NAME_WRAP: atext::Wrapping = atext::Wrapping::WordOrGlyph;

fn cut(lines: usize) -> atext::Ellipsize {
    atext::Ellipsize::Middle(atext::EllipsizeHeightLimit::Lines(lines))
}

/// [`name`] over the wallpaper: light, with a dark shade all around its
/// letters, so that it reads on a white one too. The shade is a picture, drawn
/// once a name: a text has none of its own, and one more text a step of it
/// would be laid out again whenever the files are.
pub fn over_wallpaper<'a, M: 'a>(words: &'a str, lines: usize, palette: &Palette) -> Element<'a, M> {
    let shade = shade_of(words, lines, palette.bar.get(true).veil);
    let under = widget::image(shade.picture).width(shade.size.width).height(shade.size.height).content_fit(ContentFit::Fill);
    // A layer is given no more room than the words have, and the shade is
    // larger, all around: a pin further out gives it as much more.
    let out = 2.0 * SHADE_PAD;
    let at = Point::new((NAME_W - shade.size.width) / 2.0 + out, out - SHADE_PAD);
    let under = pin(pin(under).position(at).overflow(true)).position(Point::new(-out, -out));
    stack![
        widget::Space::new().width(NAME_W).height(shade.size.height - 2.0 * SHADE_PAD),
        under,
        name(words, lines, palette.picture.ink),
    ]
    .into()
}

/// The shade of a name: its picture, and how large it is drawn, `SHADE_PAD`
/// more than the words on every side.
#[derive(Clone)]
struct Shade {
    picture: widget::image::Handle,
    size: Size,
}

/// Where it is drawn around each letter: close, and a little further.
const NEAR: f32 = 1.0;
const FAR: f32 = 2.0;
const AROUND: [(f32, f32); 8] = [(0.0, 1.0), (0.0, -1.0), (1.0, 0.0), (-1.0, 0.0), (0.7, 0.7), (0.7, -0.7), (-0.7, 0.7), (-0.7, -0.7)];
const SHADE_PAD: f32 = FAR + 1.0;
/// Its picture's pixels to one of the screen at a scale of 1: enough for 2.
const SHADE_SCALE: f32 = 2.0;

/// What every shade is drawn of, besides its name: the letters' font and
/// size, the fonts there are, its colour and how dark it is.
#[derive(Clone, Copy, PartialEq)]
struct Drawn {
    font: Font,
    size: f32,
    fonts: graphics::text::Version,
    veil: Color,
    far: f32,
}

/// The shades drawn, all of the same.
#[derive(Default)]
struct Shades {
    of: Option<Drawn>,
    drawn: HashMap<(String, usize), Shade>,
}

thread_local!(static SHADES: RefCell<Shades> = RefCell::default());

/// Lets go of the shades of names no longer shown.
pub fn keep_names<'a>(shown: impl Iterator<Item = &'a str>) {
    let shown: HashSet<&str> = shown.collect();
    SHADES.with_borrow_mut(|s| s.drawn.retain(|(name, _), _| shown.contains(name.as_str())));
}

fn shade_of(name: &str, lines: usize, veil: Color) -> Shade {
    let fonts = graphics::text::font_system().read().map(|f| f.version()).unwrap_or_default();
    shade_in(name, lines, Drawn { font: Style::Callout.font(), size: Style::Callout.size(), fonts, veil, far: tokens::now().wall.shade })
}

fn shade_in(name: &str, lines: usize, of: Drawn) -> Shade {
    SHADES.with_borrow_mut(|s| {
        if s.of != Some(of) {
            (s.of, s.drawn) = (Some(of), HashMap::new());
        }
        s.drawn.entry((name.to_string(), lines)).or_insert_with(|| draw_shade(name, lines, &of)).clone()
    })
}

fn draw_shade(name: &str, lines: usize, of: &Drawn) -> Shade {
    use graphics::text::cosmic_text;
    // Laid out as [`name`] is.
    let words = graphics::text::Paragraph::with_text(atext::Text {
        content: name,
        bounds: Size::new(NAME_W, f32::INFINITY),
        size: of.size.into(),
        line_height: atext::LineHeight::Absolute(Style::Callout.line_height().into()),
        font: of.font,
        align_x: atext::Alignment::Center,
        align_y: cosmic::iced::alignment::Vertical::Top,
        shaping: atext::Shaping::Advanced,
        wrapping: NAME_WRAP,
        ellipsize: cut(lines),
    });
    let least = words.min_bounds();
    let size = Size::new(least.width.ceil() + 2.0 * SHADE_PAD, least.height.ceil() + 2.0 * SHADE_PAD);
    let (w, h) = ((size.width * SHADE_SCALE) as usize, (size.height * SHADE_SCALE) as usize);
    // How much of each pixel the letters cover.
    let mut letters = vec![0.0f32; w * h];
    if let Ok(mut fonts) = graphics::text::font_system().write() {
        let mut cache = cosmic_text::SwashCache::new();
        for run in words.buffer().layout_runs() {
            for glyph in run.glyphs {
                // In the middle of its picture, as the words are of their line.
                let from = (SHADE_PAD + (least.width.ceil() - least.width) / 2.0, SHADE_PAD + run.line_y);
                let glyph = glyph.physical((from.0 * SHADE_SCALE, from.1 * SHADE_SCALE), SHADE_SCALE);
                let opaque = cosmic_text::Color::rgb(u8::MAX, u8::MAX, u8::MAX);
                cache.with_pixels(fonts.raw(), glyph.cache_key, opaque, |x, y, c| {
                    let (x, y) = (glyph.x + x, glyph.y + y);
                    if (0..w as i32).contains(&x) && (0..h as i32).contains(&y) {
                        let at = &mut letters[y as usize * w + x as usize];
                        *at = at.max(f32::from(c.a()) / 255.0);
                    }
                });
            }
        }
    }
    let [r, g, b] = [of.veil.r, of.veil.g, of.veil.b].map(|v| (v * 255.0).round() as u8);
    let alpha = shade_around(&letters, w, h, of.far);
    let pixels: Vec<u8> = alpha.into_iter().flat_map(|a| [r, g, b, (a * 255.0).round() as u8]).collect();
    Shade { picture: widget::image::Handle::from_rgba(w as u32, h as u32, pixels), size }
}

/// How dark the shade is at each pixel: what the `letters`, drawn at each step
/// around themselves, let through together. Each is as dark as `far` further
/// out, and as two of those close by.
fn shade_around(letters: &[f32], w: usize, h: usize, far: f32) -> Vec<f32> {
    let near = 1.0 - (1.0 - far).powi(2);
    let mut through = vec![1.0f32; w * h];
    for (r, a) in [(FAR, far), (NEAR, near)] {
        for (dx, dy) in AROUND.map(|(x, y)| ((x * r * SHADE_SCALE).round() as i32, (y * r * SHADE_SCALE).round() as i32)) {
            for (i, cover) in letters.iter().enumerate().filter(|(_, c)| **c > 0.0) {
                let (x, y) = ((i % w) as i32 + dx, (i / w) as i32 + dy);
                if (0..w as i32).contains(&x) && (0..h as i32).contains(&y) {
                    through[y as usize * w + x as usize] *= 1.0 - a * cover;
                }
            }
        }
    }
    through.into_iter().map(|t| 1.0 - t).collect()
}

/// A name chosen, or the plate of its picture: under it a fill, and its line
/// where it has one.
pub fn plate<'a, M: 'a>(content: impl Into<Element<'a, M>>, drawn: Option<[Color; 2]>, radius: f32, padding: [f32; 2]) -> Element<'a, M> {
    container(content)
        .padding(padding)
        .class(cosmic::style::Container::Custom(Box::new(move |_| container::Style {
            background: drawn.map(|[fill, _]| Background::Color(fill)),
            border: match drawn {
                Some([_, line]) if line.a > 0.0 => Border { radius: radius.into(), width: 1.0, color: line },
                _ => Border { radius: radius.into(), ..Default::default() },
            },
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
    use cosmic::iced::font::Family;

    #[test]
    fn a_name_has_as_many_lines_as_are_whole() {
        assert_eq!([15.0, 15.2, 16.2, 18.5, 23.0].map(name_lines), [2, 2, 1, 1, 1]);
    }

    /// Drawn once a name, until the names shown, their size or the fonts change.
    #[test]
    fn a_name_s_shade_is_drawn_once_and_let_go_with_it() {
        let ids = |names: [&str; 2]| names.map(|n| shade_of(n, 2, Color::BLACK).picture.id());
        let was = ids(["notes.md", "A plan for the new greenhouse.txt"]);
        assert_eq!(ids(["notes.md", "A plan for the new greenhouse.txt"]), was);
        assert_ne!(was[0], was[1]);
        keep_names(["notes.md"].into_iter());
        SHADES.with_borrow(|s| assert_eq!(s.drawn.keys().map(|k| k.0.as_str()).collect::<Vec<_>>(), ["notes.md"]));
        assert_eq!(shade_of("notes.md", 2, Color::BLACK).picture.id(), was[0]);
        // One line is another picture than two.
        assert_ne!(shade_of("A plan for the new greenhouse.txt", 1, Color::BLACK).picture.id(), was[1]);
    }

    /// In another font, colour or darkness it is another picture.
    #[test]
    fn a_shade_is_drawn_again_for_other_letters() {
        let id = |of| shade_in("notes.md", 2, of).picture.id();
        let of = Drawn { font: Font::DEFAULT, size: 12.0, fonts: Default::default(), veil: Color::BLACK, far: 0.2 };
        let was = id(of);
        assert_eq!(id(of), was);
        for other in [
            Drawn { font: Font { family: Family::Name("Open Sans"), ..of.font }, ..of },
            Drawn { size: 14.0, ..of },
            Drawn { veil: Color::WHITE, ..of },
            Drawn { far: 0.3, ..of },
        ] {
            let now = id(of);
            assert_ne!(id(other), now);
        }
    }

    /// The shade is laid out whole, `SHADE_PAD` more than the words on every
    /// side: under a short name, one of a line that is full, and one of two.
    #[test]
    fn a_shade_is_whole_and_around_its_words() {
        use cosmic::iced::advanced::{Widget as _, layout, renderer::Headless, widget::Tree};
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer without a screen");
        fn leaves(node: &layout::Node, at: cosmic::iced::Vector, out: &mut Vec<cosmic::iced::Rectangle>) {
            let own = node.bounds() + at;
            if node.children().is_empty() {
                out.push(own);
            }
            node.children().iter().for_each(|n| leaves(n, own.position() - Point::ORIGIN, out));
        }
        let palette = Palette::new(false, Color::BLACK, 1.0);
        let mut wide = 0.0f32;
        for (words, lines) in [("a.md", 2), ("notes.md", 1), ("A plan for the new greenhouse in March.txt", 1), ("A plan for the new greenhouse in March.txt", 2)] {
            let shade = shade_of(words, lines, palette.bar.get(true).veil).size;
            let mut name = over_wallpaper::<()>(words, lines, &palette);
            let mut tree = Tree::new(&name);
            let node = name.as_widget_mut().layout(&mut tree, &renderer, &layout::Limits::new(Size::ZERO, CELL));
            assert_eq!(node.size(), Size::new(NAME_W, shade.height - 2.0 * SHADE_PAD), "{words}: the words' own");
            let mut parts = Vec::new();
            leaves(&node, cosmic::iced::Vector::ZERO, &mut parts);
            let [_, under, over] = parts[..] else { panic!("{words}: {parts:?}") };
            assert_eq!(under.size(), shade, "{words}, on {lines}: not squeezed");
            assert_eq!((under.x, under.y), ((NAME_W - shade.width) / 2.0, -SHADE_PAD), "{words}, on {lines}");
            assert_eq!((over.x, over.y, over.width), (0.0, 0.0, NAME_W));
            assert!((over.height - node.size().height).abs() <= 1.0, "{words}: {} in {}", over.height, node.size().height);
            wide = wide.max(shade.width);
        }
        assert!(wide > NAME_W, "one of them is wider than its words' place: {wide}");
    }

    /// Around a letter it is dark enough for a light one to read on white,
    /// and it is gone at the picture's edge.
    #[test]
    fn a_shade_is_darkest_by_the_letter() {
        // A stem two pixels wide at a scale of 1.
        let (w, h) = (40, 40);
        let letters: Vec<f32> = (0..w * h).map(|i| if (18..22).contains(&(i % w)) && (8..32).contains(&(i / w)) { 1.0 } else { 0.0 }).collect();
        let shade = shade_around(&letters, w, h, tokens::now().wall.shade);
        let at = |x: usize| shade[20 * w + x];
        let white = |x: usize| lume_ui::palette::contrast(Color::WHITE, lume_ui::palette::over(Color::WHITE, Color::BLACK, at(x)));
        assert!(white(16) >= lume_ui::palette::READS && white(17) >= lume_ui::palette::READS, "{} {}", white(16), white(17));
        assert!(at(17) >= at(15) && at(15) >= at(14) && at(14) > at(12), "it goes out");
        assert_eq!(at(10), 0.0);
    }
}
