// SPDX-License-Identifier: GPL-3.0-only
//! What the desktop draws in the visual `nevoa`: its menus, the names of its
//! files and what is over them, of the shell's components and tokens. What
//! each thing does, and where it is, is the same in both (`main.rs`).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use cosmic::Element;
use cosmic::iced::advanced::graphics::{self, text::cosmic_text};
use cosmic::iced::advanced::image::{Handle, Image, Renderer as _};
use cosmic::iced::advanced::text::{self as atext, Paragraph as _};
use cosmic::iced::advanced::widget::{Operation, Tree};
use cosmic::iced::advanced::{Layout, Widget, layout, renderer};
use cosmic::iced::widget::stack;
use cosmic::iced::{Alignment, Background, Border, Color, Font, Length, Padding, Point, Rectangle, Size, Vector, mouse};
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
/// letters, so that it reads on a white one too. A text has none of its own:
/// it is a picture, under it.
pub fn over_wallpaper<'a, M: 'a>(words: &'a str, lines: usize, palette: &Palette) -> Element<'a, M> {
    Element::new(Shaded { words, lines, veil: palette.bar.get(true).veil, content: name(words, lines, palette.picture.ink) })
}

/// A name with its shade under it, which takes no room.
struct Shaded<'a, M> {
    words: &'a str,
    lines: usize,
    veil: Color,
    content: Element<'a, M>,
}

/// The words, as they were laid out.
type Words = <cosmic::Renderer as atext::Renderer>::Paragraph;

impl<M> Widget<M, cosmic::Theme, cosmic::Renderer> for Shaded<'_, M> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.content));
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn layout(&mut self, tree: &mut Tree, renderer: &cosmic::Renderer, limits: &layout::Limits) -> layout::Node {
        self.content.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(&mut self, tree: &mut Tree, layout: Layout<'_>, renderer: &cosmic::Renderer, operation: &mut dyn Operation) {
        self.content.as_widget_mut().operate(&mut tree.children[0], layout, renderer, operation);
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
        let (tree, room, scale) = (&tree.children[0], layout.bounds(), style.scale_factor as f32);
        let words = tree.state.downcast_ref::<cosmic::iced::advanced::widget::text::State<Words>>().raw();
        let shade = shade_of(self.words, self.lines, words, room.width, scale, self.veil);
        // On whole pixels: its own.
        let at = |v: f32, by: f32| ((v * scale).round() + by) / scale;
        let bounds = Rectangle::new(Point::new(at(room.x, shade.from.x), at(room.y, shade.from.y)), shade.pixels * (1.0 / scale));
        renderer.draw_image(Image { snap: true, ..Image::new(shade.picture) }, bounds, bounds);
        self.content.as_widget().draw(tree, renderer, theme, style, layout, cursor, viewport);
    }
}

/// The shade of a name on a screen: its picture, a pixel of it to one of the
/// screen, how large it is and where from the words' place.
#[derive(Clone)]
struct Shade {
    picture: Handle,
    pixels: Size,
    from: Vector,
}

/// Where it is drawn around each letter: close, and a little further.
const NEAR: f32 = 1.0;
const FAR: f32 = 2.0;
const AROUND: [(f32, f32); 8] = [(0.0, 1.0), (0.0, -1.0), (1.0, 0.0), (-1.0, 0.0), (0.7, 0.7), (0.7, -0.7), (-0.7, 0.7), (-0.7, -0.7)];

/// What every shade is drawn of, besides its name and its screen's scale: the
/// letters' font and size, the fonts there are, its colour and how dark it is.
#[derive(Clone, Copy, PartialEq)]
struct Drawn {
    font: Font,
    size: f32,
    fonts: graphics::text::Version,
    veil: Color,
    far: f32,
}

impl Drawn {
    fn now(veil: Color) -> Drawn {
        let fonts = graphics::text::font_system().read().map(|f| f.version()).unwrap_or_default();
        let wall = &tokens::now().wall;
        Drawn { font: Style::Callout.font(), size: Style::Callout.size(), fonts, veil: Color { a: wall.name_shade, ..veil }, far: wall.shade }
    }
}

/// The shades drawn, all of the same, by name, lines and scale, each with
/// whether it was shown since the names were last read; and the letters they
/// are drawn of, as the names share most of theirs.
struct Shades {
    of: Option<Drawn>,
    drawn: HashMap<(String, usize, u32), (Shade, bool)>,
    letters: cosmic_text::SwashCache,
}

impl Default for Shades {
    fn default() -> Self {
        Shades { of: None, drawn: HashMap::new(), letters: cosmic_text::SwashCache::new() }
    }
}

thread_local!(static SHADES: RefCell<Shades> = RefCell::default());

/// Lets go of the shades of names no longer there, and of those not shown
/// since this was last called: of a screen that is gone, or had another scale.
pub fn keep_names<'a>(there: impl Iterator<Item = &'a str>) {
    let there: HashSet<&str> = there.collect();
    SHADES.with_borrow_mut(|s| s.drawn.retain(|(name, ..), (_, shown)| std::mem::take(shown) && there.contains(name.as_str())));
}

fn shade_of(name: &str, lines: usize, words: &Words, room: f32, scale: f32, veil: Color) -> Shade {
    shade_in(name, lines, words, room, scale, Drawn::now(veil))
}

fn shade_in(name: &str, lines: usize, words: &Words, room: f32, scale: f32, of: Drawn) -> Shade {
    SHADES.with_borrow_mut(|s| {
        if s.of != Some(of) {
            *s = Shades { of: Some(of), ..Shades::default() };
        }
        let Shades { drawn, letters, .. } = s;
        let (shade, shown) =
            drawn.entry((name.to_string(), lines, scale.to_bits())).or_insert_with(|| (draw_shade(words, room, scale, &of, letters), true));
        *shown = true;
        shade.clone()
    })
}

/// The shade of `words`, in the middle of `room`.
fn draw_shade(words: &Words, room: f32, scale: f32, of: &Drawn, cache: &mut cosmic_text::SwashCache) -> Shade {
    let least = words.min_bounds();
    let left = (room - least.width) / 2.0 * scale;
    let pad = (FAR * scale).ceil() + 1.0;
    let from = Vector::new(left.floor() - pad, -pad);
    let pixels = Size::new((least.width * scale).ceil() + 1.0 + 2.0 * pad, (least.height * scale).ceil() + 2.0 * pad);
    let (w, h) = (pixels.width as usize, pixels.height as usize);
    // How much of each pixel the letters cover.
    let mut letters = vec![0.0f32; w * h];
    if let Ok(mut fonts) = graphics::text::font_system().write() {
        for run in words.buffer().layout_runs() {
            for glyph in run.glyphs {
                let glyph = glyph.physical((left - from.x, pad + run.line_y * scale), scale);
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
    let alpha = shade_around(&letters, w, h, scale, of.far);
    let rgba: Vec<u8> = alpha.into_iter().flat_map(|a| [r, g, b, (a * of.veil.a * 255.0).round() as u8]).collect();
    Shade { picture: Handle::from_rgba(w as u32, h as u32, rgba), pixels, from }
}

/// How dark the shade is at each pixel: what the `letters`, drawn at each step
/// around themselves, let through together. Each is as dark as `far` further
/// out, and as two of those close by.
fn shade_around(letters: &[f32], w: usize, h: usize, scale: f32, far: f32) -> Vec<f32> {
    let near = 1.0 - (1.0 - far).powi(2);
    let mut through = vec![1.0f32; w * h];
    let covered: Vec<(i32, i32, f32)> =
        letters.iter().enumerate().filter(|(_, c)| **c > 0.0).map(|(i, c)| ((i % w) as i32, (i / w) as i32, *c)).collect();
    for (r, a) in [(FAR, far), (NEAR, near)] {
        for (dx, dy) in AROUND.map(|(x, y)| ((x * r * scale).round() as i32, (y * r * scale).round() as i32)) {
            for (x, y, cover) in &covered {
                let (x, y) = (x + dx, y + dy);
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

    const LONG: &str = "A plan for the new greenhouse in March.txt";

    fn words(name: &str, lines: usize) -> Words {
        Words::with_text(atext::Text {
            content: name,
            bounds: Size::new(NAME_W, f32::INFINITY),
            size: Style::Callout.size().into(),
            line_height: atext::LineHeight::Absolute(Style::Callout.line_height().into()),
            font: Style::Callout.font(),
            align_x: atext::Alignment::Center,
            align_y: cosmic::iced::alignment::Vertical::Top,
            shaping: atext::Shaping::Advanced,
            wrapping: NAME_WRAP,
            ellipsize: cut(lines),
        })
    }

    fn picture(name: &str, lines: usize, scale: f32, of: Drawn) -> cosmic::iced::advanced::image::Id {
        shade_in(name, lines, &words(name, lines), NAME_W, scale, of).picture.id()
    }

    fn kept() -> usize {
        SHADES.with_borrow(|s| s.drawn.len())
    }

    /// Drawn once a name and a scale: two screens each have theirs, a name
    /// that is another is drawn again, and what is no longer shown is let go.
    #[test]
    fn a_name_s_shade_is_drawn_once_a_scale_and_let_go() {
        let of = Drawn::now(Color::BLACK);
        let id = |name, scale| picture(name, 2, scale, of);
        let (one, other) = (id("notes.md", 1.0), id("notes.md", 1.5));
        assert_ne!(one, other, "each screen has its own");
        for _ in 0..3 {
            assert_eq!((id("notes.md", 1.0), id("notes.md", 1.5)), (one, other), "side by side, neither is drawn again");
        }
        assert_ne!(picture("notes.md", 1, 1.0, of), one, "nor is it that of another number of lines");
        // Renamed.
        let renamed = id("notes 2.md", 1.0);
        assert_ne!(renamed, one);
        keep_names(["notes 2.md"].into_iter());
        assert_eq!(kept(), 1);
        assert_eq!(id("notes 2.md", 1.0), renamed);
        // Its screen takes another scale, or goes: the old one is not shown again.
        keep_names(["notes 2.md"].into_iter());
        let _ = id("notes 2.md", 1.5);
        keep_names(["notes 2.md"].into_iter());
        assert_eq!(kept(), 1);
        assert_ne!(id("notes 2.md", 1.0), renamed, "and it is drawn anew when it is back");
    }

    /// In another font, size, colour or darkness it is another picture.
    #[test]
    fn a_shade_is_drawn_again_for_other_letters() {
        let of = Drawn { font: Font::DEFAULT, size: 12.0, fonts: Default::default(), veil: Color::BLACK, far: 0.2 };
        let was = picture("notes.md", 2, 1.0, of);
        assert_eq!(picture("notes.md", 2, 1.0, of), was);
        for other in [
            Drawn { font: Font { family: Family::Name("Open Sans"), ..of.font }, ..of },
            Drawn { size: 14.0, ..of },
            Drawn { veil: Color::WHITE, ..of },
            Drawn { far: 0.3, ..of },
        ] {
            let now = picture("notes.md", 2, 1.0, of);
            assert_ne!(picture("notes.md", 2, 1.0, other), now);
        }
    }

    /// What a screen of `scale` shows of `name` on `ground`, with or without
    /// its shade: how light each pixel is, a row after another.
    fn shot(name_: &str, lines: usize, scale: f32, shaded: bool, ground: Color) -> (usize, Vec<f64>) {
        use cosmic::iced::advanced::renderer::Headless;
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer without a screen");
        let palette = Palette::new(false, Color::BLACK, 1.0);
        let content: Element<'_, ()> = if shaded { over_wallpaper(name_, lines, &palette) } else { name(name_, lines, palette.picture.ink) };
        // Not on whole pixels of every scale.
        let view: Element<'_, ()> = container(content).padding(Padding { top: 11.0, left: 7.0, ..Padding::ZERO }).into();
        let size = Size::new(NAME_W + 14.0, 60.0);
        let mut ui = cosmic::iced::runtime::user_interface::UserInterface::build(view, size, Default::default(), &mut renderer);
        let style = renderer::Style { icon_color: Color::BLACK, text_color: Color::BLACK, scale_factor: f64::from(scale) };
        ui.draw(&mut renderer, &cosmic::theme::active(), &style, mouse::Cursor::Unavailable);
        let px = Size::new((size.width * scale).round() as u32, (size.height * scale).round() as u32);
        let rgba = renderer.screenshot(px, scale, ground);
        (px.width as usize, rgba.chunks(4).map(|p| lume_ui::palette::contrast(Color::from_rgb8(p[0], p[1], p[2]), Color::BLACK)).collect())
    }

    /// At each scale the shade is under its letters, whole, and dark enough
    /// all around them for the name to read on white: short, on a line that is
    /// full, and on two.
    #[test]
    fn at_any_scale_a_name_reads_on_white() {
        for scale in [1.0, 1.0667, 1.25, 1.3333, 1.5, 2.0] {
            for (name, lines) in [("a.md", 2), ("notes.md", 1), (LONG, 1), (LONG, 2)] {
                // The letters, on black; then the name with its shade, on white.
                let (w, letters) = shot(name, lines, scale, false, Color::BLACK);
                let (_, shown) = shot(name, lines, scale, true, Color::WHITE);
                let h = letters.len() / w;
                let near = |i: usize, by: &dyn Fn(f64) -> bool| {
                    let (x, y) = ((i % w) as i32, (i / w) as i32);
                    (-1..=1).any(|dy| (-1..=1).any(|dx| {
                        let (x, y) = (x + dx, y + dy);
                        (0..w as i32).contains(&x) && (0..h as i32).contains(&y) && by(letters[y as usize * w + x as usize])
                    }))
                };
                // Beside a letter that is whole, and not a part of one.
                let mut around: Vec<f64> =
                    (0..letters.len()).filter(|i| letters[*i] < 1.1 && near(*i, &|l| l > 17.0)).map(|i| 21.0 / shown[i]).collect();
                around.sort_by(f64::total_cmp);
                assert!(around.len() >= 12, "{name} at {scale}: {} pixels", around.len());
                let (median, tenth) = (around[around.len() / 2], around[around.len() / 10]);
                println!("reads on white: scale {scale}, {lines} lines, {name}: {median:.2}, the worst tenth {tenth:.2}");
                assert!(median >= lume_ui::palette::READS, "{name} at {scale}, on {lines}: {median}");
                // Nothing of it far from them: it is not that of another place.
                let reach = (3.0 * scale).ceil() as usize + 2;
                let inked: Vec<usize> = (0..letters.len()).filter(|i| letters[*i] > 1.5).collect();
                let span = |v: &dyn Fn(usize) -> usize| (inked.iter().map(|i| v(*i)).min().unwrap(), inked.iter().map(|i| v(*i)).max().unwrap());
                let ((x0, x1), (y0, y1)) = (span(&|i| i % w), span(&|i| i / w));
                for i in (0..shown.len()).filter(|i| shown[*i] < 20.0) {
                    let (x, y) = (i % w, i / w);
                    assert!(x + reach >= x0 && x <= x1 + reach && y + reach >= y0 && y <= y1 + reach, "{name} at {scale}: a shade at {x}, {y}");
                }
            }
        }
    }

    /// Each picture has a clear edge: no shade is cut.
    #[test]
    fn no_shade_is_cut() {
        for scale in [1.0, 1.0667, 1.25, 1.5, 2.0] {
            for (name, lines) in [("a.md", 2), (LONG, 1), (LONG, 2)] {
                let shade = shade_in(name, lines, &words(name, lines), NAME_W, scale, Drawn::now(Color::BLACK));
                let Handle::Rgba { width, height, pixels, .. } = shade.picture else { panic!() };
                assert_eq!(Size::new(width as f32, height as f32), shade.pixels);
                let (w, h) = (width as usize, height as usize);
                let edge = |i: usize| i % w == 0 || i % w == w - 1 || i / w == 0 || i / w == h - 1;
                assert!((0..w * h).filter(|i| edge(*i)).all(|i| pixels[4 * i + 3] == 0), "{name} at {scale}, on {lines}");
                assert!(pixels.chunks(4).any(|p| p[3] > 150), "{name} at {scale}: it is dark somewhere");
            }
        }
    }

    /// Around a letter it is dark enough for a light one to read on white,
    /// and it is gone at the picture's edge.
    #[test]
    fn a_shade_is_darkest_by_the_letter() {
        // A stem two pixels wide at a scale of 1, on a screen of 2.
        let (w, h) = (40, 40);
        let letters: Vec<f32> = (0..w * h).map(|i| if (18..22).contains(&(i % w)) && (8..32).contains(&(i / w)) { 1.0 } else { 0.0 }).collect();
        let shade = shade_around(&letters, w, h, 2.0, tokens::now().wall.shade);
        let at = |x: usize| shade[20 * w + x];
        let white = |x: usize| lume_ui::palette::contrast(Color::WHITE, lume_ui::palette::over(Color::WHITE, Color::BLACK, at(x) * tokens::now().wall.name_shade));
        assert!(white(16) >= lume_ui::palette::READS && white(17) >= lume_ui::palette::READS, "{} {}", white(16), white(17));
        assert!(at(17) >= at(15) && at(15) >= at(14) && at(14) > at(12), "it goes out");
        assert_eq!(at(10), 0.0);
    }
}
