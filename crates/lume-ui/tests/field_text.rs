//! What is typed in a field is drawn as wide as it is measured, or the caret
//! would be in its last letter: libcosmic's `text_input`, through its public
//! API, for its own tests are not run by the workspace's.

use cosmic::iced::advanced::renderer::{Headless, Style};
use cosmic::iced::advanced::text::{self, Paragraph};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Color, Font, Length, Pixels, Size, alignment, mouse};
use cosmic::{Element, Renderer};

const SIZE: f32 = 18.0;
const ROOM: Size = Size::new(600.0, 48.0);

fn renderer() -> Renderer {
    let new = <Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    cosmic::iced::futures::executor::block_on(new).expect("tiny-skia")
}

/// How wide the field measures `typed`.
fn measured(typed: &str, font: Font) -> f32 {
    <Renderer as text::Renderer>::Paragraph::with_text(text::Text {
        content: typed,
        bounds: Size::INFINITE,
        size: Pixels(SIZE),
        line_height: text::LineHeight::default(),
        font,
        align_x: text::Alignment::Default,
        align_y: alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::None,
        ellipsize: text::Ellipsize::None,
    })
    .min_width()
}

/// From the first column with ink to the last, of `typed` in a field that was
/// in each of `fonts` in turn and is in the last.
fn drawn(typed: &str, fonts: &[Font]) -> f32 {
    let mut renderer = renderer();
    let field = |font| -> Element<'_, ()> {
        cosmic::widget::text_input("", typed).font(font).size(SIZE).width(Length::Fill).into()
    };
    let (now, before) = fonts.split_last().expect("a font");
    let mut cache = Cache::default();
    for font in before {
        cache = UserInterface::build(field(*font), ROOM, cache, &mut renderer).into_cache();
    }
    let mut ui = UserInterface::build(field(*now), ROOM, cache, &mut renderer);
    let style = Style { icon_color: Color::BLACK, text_color: Color::BLACK, scale_factor: 1.0 };
    ui.draw(&mut renderer, &cosmic::theme::Theme::light(), &style, mouse::Cursor::Unavailable);
    let (w, h) = (ROOM.width as usize, ROOM.height as usize);
    let rgba = renderer.screenshot(Size::new(w as u32, h as u32), 1.0, Color::WHITE);
    let at = |x: usize, y: usize| &rgba[(y * w + x) * 4..][..3];
    // The rows of the letters, away from the field's own edges, whose ground
    // is the one far right.
    let ink = |x: &usize| {
        (6..30).any(|y| at(*x, y).iter().zip(at(w - 30, y)).any(|(a, b)| a.abs_diff(*b) > 60))
    };
    let columns: Vec<usize> = (4..w - 30).filter(ink).collect();
    let (first, last) = (columns.first().expect("letters"), columns.last().expect("letters"));
    (last - first + 1) as f32
}

#[test]
fn a_field_s_text_is_as_wide_as_its_caret_goes() {
    // Upright letters, with little room at their sides, and enough of them
    // for the tracking to tell.
    let typed = "H".repeat(30);
    let font = cosmic::font::default();
    let (measured, drawn) = (measured(&typed, font), drawn(&typed, &[font]));
    assert!(measured < ROOM.width - 60.0, "it all fits: {measured}");
    assert!((measured - drawn).abs() < 5.0, "measured {measured}, drawn {drawn}");
}

#[test]
fn a_field_s_text_follows_its_font() {
    let typed = "H".repeat(30);
    let (first, then) = (cosmic::font::default(), cosmic::font::mono());
    let (old, new) = (drawn(&typed, &[first]), drawn(&typed, &[then]));
    assert!((old - new).abs() > 10.0, "the two fonts are told apart: {old}, {new}");
    let changed = drawn(&typed, &[first, then]);
    assert!((changed - new).abs() < 1.0, "in the new font {new}, after the change {changed}");
}
