//! The text selected in a field, libcosmic's `text_input`: its fill is as
//! wide as its letters, whatever they weigh.

use cosmic::iced::advanced::clipboard;
use cosmic::iced::advanced::renderer::{Headless, Style};
use cosmic::iced::font::{Family, Font, Weight};
use cosmic::iced::keyboard::key::{Code, Physical};
use cosmic::iced::keyboard::{self, Key, Location, Modifiers};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Background, Color, Event, Point, Size, mouse};
use cosmic::theme::TextInput as Class;
use cosmic::widget::text_input::Appearance;
use cosmic::{Element, Renderer, Theme};

const ROOM: Size = Size::new(600.0, 80.0);
const SCALE: f32 = 2.0;

/// The columns of `value`, all of it selected in `font` at `size`, that hold
/// the fill (blue), a letter over it (green) and one out of it (red): the
/// first and the last of each, in points.
fn shown(value: &str, font: Font, size: f32) -> [Option<(f32, f32)>; 3] {
    let new = <Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
    let look = || {
        Box::new(|_: &Theme| Appearance {
            background: Background::Color(Color::BLACK),
            border_radius: 0.0.into(),
            border_offset: None,
            border_width: 0.0,
            border_color: Color::BLACK,
            icon_color: None,
            text_color: Some(Color::from_rgb(1.0, 0.0, 0.0)),
            placeholder_color: Color::BLACK,
            selected_text_color: Color::from_rgb(0.0, 1.0, 0.0),
            selected_fill: Color::from_rgb(0.0, 0.0, 1.0),
            label_color: Color::BLACK,
        })
    };
    let at = mouse::Cursor::Available(Point::new(20.0, 20.0));
    let all = Event::Keyboard(keyboard::Event::KeyPressed {
        key: Key::Character("a".into()),
        modified_key: Key::Character("a".into()),
        physical_key: Physical::Code(Code::KeyA),
        location: Location::Standard,
        modifiers: Modifiers::CTRL,
        text: None,
        repeat: false,
    });
    let events = [
        Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
        Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
        Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::CTRL)),
        all,
    ];
    let input = cosmic::widget::TextInput::new("", value)
        .on_input(|v| v)
        .font(font)
        .size(size)
        .width(ROOM.width)
        .style(Class::Custom { active: look(), error: look(), hovered: look(), focused: look(), disabled: look() });
    let input: Element<'_, String> = input.into();
    let mut ui = UserInterface::build(input, ROOM, Cache::default(), &mut renderer);
    let _ = ui.update(&events, at, &mut renderer, &mut clipboard::Null, &mut Vec::new());
    let style = Style { icon_color: Color::BLACK, text_color: Color::BLACK, scale_factor: f64::from(SCALE) };
    ui.draw(&mut renderer, &Theme::dark(), &style, at);
    let pixels = Size::new((ROOM.width * SCALE) as u32, (ROOM.height * SCALE) as u32);
    let rgba = renderer.screenshot(pixels, SCALE, Color::BLACK);
    let columns = |of: &dyn Fn([u8; 3]) -> bool| {
        let mut found: Option<(usize, usize)> = None;
        for (i, p) in rgba.chunks_exact(4).enumerate() {
            let x = i % pixels.width as usize;
            if of([p[0], p[1], p[2]]) {
                found = Some(found.map_or((x, x), |(a, b)| (a.min(x), b.max(x))));
            }
        }
        found.map(|(a, b)| (a as f32 / SCALE, (b + 1) as f32 / SCALE))
    };
    [columns(&|[_, _, b]| b > 200), columns(&|[_, g, _]| g > 128), columns(&|[r, ..]| r > 64)]
}

#[test]
fn the_fill_is_as_wide_as_the_letters() {
    for weight in [Weight::Normal, Weight::Semibold, Weight::Bold] {
        for (size, value) in [(13.0, "the quick brown fox jumps over the lazy dogs"), (22.0, "Graphics"), (26.0, "Graphics"), (26.0, "Meus documentos")] {
            let font = Font { family: Family::SansSerif, weight, ..Font::default() };
            let [fill, over, out] = shown(value, font, size);
            let (fill, over) = (fill.expect("a fill"), over.expect("letters over it"));
            let what = format!("{value:?}, {weight:?} at {size}: fill {fill:?}, letters {over:?}, out of it {out:?}");
            // An edge between two pixels leaves a trace of the letter under it.
            assert!(out.is_none_or(|(a, b)| a >= fill.0 - 1.0 && b <= fill.1 + 1.0), "{what}");
            assert!((over.0 - fill.0).abs() <= 3.0 && (fill.1 - over.1).abs() <= 3.0, "{what}");
        }
    }
}
