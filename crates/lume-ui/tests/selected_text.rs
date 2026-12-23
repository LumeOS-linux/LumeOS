//! The text selected in a field, libcosmic's `text_input`: its fill is as
//! wide as its letters, whatever they weigh, and they read on it. And a
//! password is drawn as its mask, whatever was done to it.

use std::sync::Arc;

use cosmic::cosmic_theme::palette::Srgb;
use cosmic::cosmic_theme::ThemeBuilder;
use cosmic::iced::advanced::clipboard::{self, Kind};
use cosmic::iced::advanced::renderer::{Headless, Style};
use cosmic::iced::font::{Family, Font, Weight};
use cosmic::iced::keyboard::key::{Code, Named, Physical};
use cosmic::iced::keyboard::{self, Key, Location, Modifiers};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Background, Color, Event, Point, Size, mouse};
use cosmic::theme::TextInput as Class;
use cosmic::widget::text_input::{Appearance, StyleSheet};
use cosmic::{Element, Renderer, Theme};
use lume_ui::palette::contrast;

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

/// In each style of libcosmic's and each state of it, on any accent.
#[test]
fn the_selected_text_reads_on_any_accent() {
    let accents = [0x006ECE, 0x0A84FF, 0x4149BE, 0xABB1FF, 0xFF3B30, 0xFF9F0A, 0xFFD60A, 0x34C759, 0xAF52DE, 0xFF2D55, 0x8E8E93, 0x767676, 0x000000, 0xFFFFFF];
    for dark in [true, false] {
        for hex in accents {
            let [_, r, g, b] = u32::to_be_bytes(hex);
            let builder = if dark { ThemeBuilder::dark() } else { ThemeBuilder::light() };
            let built = builder.accent(Srgb::new(r, g, b).into_format()).build();
            let own: Color = built.accent.on.into();
            let theme = Theme::custom(Arc::new(built));
            for style in [Class::Default, Class::EditableText, Class::ExpandableSearch, Class::Search, Class::Inline] {
                for look in [theme.active(&style), theme.error(&style), theme.hovered(&style), theme.focused(&style), theme.disabled(&style)] {
                    let (text, fill) = (look.selected_text_color, look.selected_fill);
                    assert!(contrast(text, fill) >= 4.5, "#{hex:06X}, dark {dark}: {:.2}", contrast(text, fill));
                    assert!(contrast(own, fill) < 4.5 || text == own, "#{hex:06X}, dark {dark}: the theme's own reads and stays");
                }
            }
        }
    }
}

struct Copied(String);

impl clipboard::Clipboard for Copied {
    fn read(&self, _: Kind) -> Option<String> {
        Some(self.0.clone())
    }
    fn write(&mut self, _: Kind, _: String) {}
}

/// A field kept from one event to the next, and drawn.
struct Field {
    value: String,
    password: bool,
    size: f32,
    weight: Weight,
    copied: Copied,
    renderer: Renderer,
    cache: Option<Cache>,
}

impl Field {
    /// The field after `event`, as its program shows it next, in pixels.
    fn see(&mut self, event: Option<Event>) -> Vec<u8> {
        let at = mouse::Cursor::Available(Point::new(590.0, 20.0));
        let font = Font { family: Family::SansSerif, weight: self.weight, ..Font::default() };
        let mut told = Vec::new();
        for events in [event.into_iter().collect::<Vec<_>>(), Vec::new()] {
            let input = cosmic::widget::TextInput::new("", self.value.as_str()).on_input(|v| v).size(self.size).font(font).width(ROOM.width);
            let input: Element<'_, String> = if self.password { input.password().into() } else { input.into() };
            let cache = self.cache.take().unwrap_or_default();
            let mut ui = UserInterface::build(input, ROOM, cache, &mut self.renderer);
            let _ = ui.update(&events, at, &mut self.renderer, &mut self.copied, &mut told);
            let style = Style { icon_color: Color::BLACK, text_color: Color::WHITE, scale_factor: 1.0 };
            ui.draw(&mut self.renderer, &Theme::dark(), &style, at);
            self.cache = Some(ui.into_cache());
            if let Some(value) = told.pop() {
                self.value = value;
            }
        }
        self.renderer.screenshot(Size::new(ROOM.width as u32, ROOM.height as u32), 1.0, Color::BLACK)
    }

    fn press(&mut self, key: Key, code: Code, held: Modifiers, text: Option<&str>) -> Vec<u8> {
        self.see(Some(Event::Keyboard(keyboard::Event::ModifiersChanged(held))));
        self.see(Some(Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers: held,
            text: text.map(Into::into),
            repeat: false,
        })));
        self.see(Some(Event::Keyboard(keyboard::Event::ModifiersChanged(Modifiers::empty()))))
    }
}

/// What a field shows after each thing done to it: `letters` typed one by one,
/// `copied` pasted, one letter erased, the eye of a password's field opened
/// and closed, other sizes and weights, all of it selected.
fn told(password: bool, letters: [&'static str; 3], copied: &'static str) -> Vec<(String, Vec<u8>)> {
    // On a thread of its own: a field focused takes the focus of the thread's.
    let done = std::thread::spawn(move || {
        let new = <Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let copied = Copied(copied.into());
        let mut field = Field { value: String::new(), password, size: 22.0, weight: Weight::Normal, copied, renderer, cache: Some(Cache::default()) };
        let none = Modifiers::empty();
        field.see(Some(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))));
        let mut seen = vec![("empty".to_string(), field.see(Some(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)))))];
        for (i, letter) in letters.into_iter().enumerate() {
            seen.push((format!("letter {}", i + 1), field.press(Key::Character(letter.into()), Code::KeyA, none, Some(letter))));
        }
        seen.push(("pasted".into(), field.press(Key::Character("v".into()), Code::KeyV, Modifiers::CTRL, None)));
        assert_eq!(field.value.chars().count(), 6);
        seen.push(("erased".into(), field.press(Key::Named(Named::Backspace), Code::Backspace, none, None)));
        assert_eq!(field.value.chars().count(), 5);
        field.password = false;
        seen.push(("shown".into(), field.see(None)));
        field.password = password;
        seen.push(("hidden again".into(), field.see(None)));
        for (size, weight) in [(26.0, Weight::Normal), (26.0, Weight::Bold), (13.0, Weight::Bold), (22.0, Weight::Normal)] {
            (field.size, field.weight) = (size, weight);
            seen.push((format!("{weight:?} at {size}"), field.see(None)));
        }
        seen.push(("selected".into(), field.press(Key::Character("a".into()), Code::KeyA, Modifiers::CTRL, None)));
        seen
    });
    done.join().expect("a field")
}

/// Where two drawings differ: how many pixels, and the box they are in.
fn apart(a: &[u8], b: &[u8]) -> Option<(usize, [usize; 4])> {
    let row = ROOM.width as usize;
    let at = a.chunks_exact(4).zip(b.chunks_exact(4)).enumerate().filter(|(_, (a, b))| a != b).map(|(i, _)| (i % row, i / row));
    at.fold(None, |found, (x, y)| {
        let (n, [l, t, r, b]) = found.unwrap_or((0, [x, y, x, y]));
        Some((n + 1, [l.min(x), t.min(y), r.max(x), b.max(y)]))
    })
}

/// To the pixel, a field where the mask itself was typed and pasted.
#[test]
fn a_password_is_drawn_as_its_mask_whatever_was_done_to_it() {
    const DOT: &str = "\u{2022}";
    let secret = told(true, ["a", "b", "c"], "xyz");
    let mask = told(false, [DOT; 3], "\u{2022}\u{2022}\u{2022}");
    let letters = told(false, ["a", "b", "c"], "xyz");
    assert_eq!(secret.len(), mask.len());
    for (((what, secret), (_, mask)), (_, letters)) in secret.iter().zip(&mask).zip(&letters) {
        if what == "shown" {
            assert_eq!(apart(secret, letters), None, "{what}");
        } else {
            assert_eq!(apart(secret, mask), None, "{what}");
        }
        // It would be seen: the letters are drawn otherwise than their mask.
        assert!(what == "empty" || apart(letters, mask).is_some(), "{what}");
    }
}

#[test]
fn zz_why() {
    let clicked = std::thread::spawn(|| {
        let new = <Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let mut f = Field { value: "\u{2022}".into(), password: false, size: 22.0, weight: Weight::Normal, copied: Copied(String::new()), renderer, cache: Some(Cache::default()) };
        f.see(Some(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))));
        f.see(Some(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))))
    }).join().unwrap();
    let typed = told(false, ["\u{2022}"; 3], "x").swap_remove(1).1;
    let columns = |a: &[u8]| (0..600usize).filter(|x| (20..60).any(|y| a[(y * 600 + x) * 4] > 150)).collect::<Vec<_>>();
    println!("WHY {:?}\ntyped {:?}\nclicked {:?}", apart(&typed, &clicked), columns(&typed), columns(&clicked));
}
