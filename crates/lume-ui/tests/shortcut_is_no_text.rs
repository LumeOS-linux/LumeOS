//! A letter of a shortcut is not written in a field, a password's least of
//! all: Super+Shift+E on the lock screen was one more letter of the password.
//! And what a field did with the keys before that, it does still. libcosmic's
//! `text_input`, here because its own tests are not run by the workspace's.

use cosmic::iced::advanced::input_method;
use cosmic::iced::advanced::clipboard::{self, Kind};
use cosmic::iced::advanced::renderer::Headless;
use cosmic::iced::keyboard::key::{Code, Named, Physical};
use cosmic::iced::keyboard::{self, Key, Location, Modifiers};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Event, Point, Size, mouse};
use cosmic::{Element, Renderer};

const CTRL: Modifiers = Modifiers::CTRL;
const NONE: Modifiers = Modifiers::empty();

#[derive(Default)]
struct Copied(Option<String>);

impl clipboard::Clipboard for Copied {
    fn read(&self, _: Kind) -> Option<String> {
        self.0.clone()
    }
    fn write(&mut self, _: Kind, contents: String) {
        self.0 = Some(contents);
    }
}

/// A field of a program that holds what it is told, pressed at its end.
struct Field {
    value: String,
    password: bool,
    copied: Copied,
    renderer: Renderer,
    cache: Option<Cache>,
}

impl Field {
    fn new(value: &str, password: bool) -> Self {
        let new = <Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let mut field = Field { value: value.into(), password, copied: Copied::default(), renderer, cache: Some(Cache::default()) };
        field.see(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
        field.see(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
        field
    }

    fn see(&mut self, event: Event) {
        let input = cosmic::widget::TextInput::new("", self.value.as_str()).on_input(|v| v).width(400);
        let input: Element<'_, String> = if self.password { input.password().into() } else { input.into() };
        let cache = self.cache.take().unwrap_or_default();
        let mut ui = UserInterface::build(input, Size::new(400.0, 60.0), cache, &mut self.renderer);
        let mut told = Vec::new();
        let at = mouse::Cursor::Available(Point::new(390.0, 12.0));
        let _ = ui.update(&[event], at, &mut self.renderer, &mut self.copied, &mut told);
        self.cache = Some(ui.into_cache());
        if let Some(value) = told.pop() {
            self.value = value;
        }
    }

    fn press(&mut self, key: Key, code: Code, held: Modifiers, text: Option<&str>) -> &mut Self {
        self.see(Event::Keyboard(keyboard::Event::ModifiersChanged(held)));
        self.see(Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers: held,
            text: text.map(Into::into),
            repeat: false,
        }));
        self
    }

    /// A letter with `held`, and what the keyboard says it writes.
    fn letter(&mut self, letter: &str, held: Modifiers, writes: &str) -> &mut Self {
        let code = match letter {
            "a" => Code::KeyA,
            "c" => Code::KeyC,
            "u" => Code::KeyU,
            "v" => Code::KeyV,
            "x" => Code::KeyX,
            "z" => Code::KeyZ,
            _ => Code::KeyE,
        };
        self.press(Key::Character(letter.into()), code, held, Some(writes))
    }

    fn named(&mut self, key: Named, code: Code, held: Modifiers) -> &mut Self {
        self.press(Key::Named(key), code, held, None)
    }
}

#[test]
fn a_letter_with_super_ctrl_or_alt_is_not_written() {
    for password in [true, false] {
        for held in [Modifiers::LOGO, Modifiers::ALT, CTRL, Modifiers::LOGO | Modifiers::ALT] {
            for held in [held, held | Modifiers::SHIFT] {
                let mut field = Field::new("abc", password);
                assert_eq!(field.letter("e", held, "e").value, "abc", "{held:?}, password: {password}");
                // And the next one, alone, is.
                assert_eq!(field.letter("e", NONE, "e").value, "abce", "after {held:?}, password: {password}");
            }
        }
    }
}

/// AltGr is a level of the layout, not one of the modifiers above, and a dead
/// key or Compose ends in one key that writes: all come with none held.
#[test]
fn what_the_layout_writes_is_written() {
    for password in [true, false] {
        for (letter, held, writes) in
            [("e", NONE, "e"), ("e", Modifiers::SHIFT, "E"), ("e", NONE, "€"), ("e", NONE, "\\"), ("a", NONE, "á"), ("a", Modifiers::SHIFT, "Ã"), ("c", NONE, "©")]
        {
            let mut field = Field::new("abc", password);
            assert_eq!(field.letter(letter, held, writes).value, format!("abc{writes}"), "password: {password}");
        }
        let mut space = Field::new("abc", password);
        assert_eq!(space.press(Key::Character(" ".into()), Code::Space, NONE, Some(" ")).value, "abc ");
    }
}

#[test]
fn an_input_method_writes_whatever_is_held() {
    for held in [NONE, CTRL, Modifiers::LOGO, Modifiers::ALT] {
        let mut field = Field::new("abc", false);
        field.see(Event::Keyboard(keyboard::Event::ModifiersChanged(held)));
        field.see(Event::InputMethod(input_method::Event::Opened));
        field.see(Event::InputMethod(input_method::Event::Preedit("にほ".into(), None)));
        assert_eq!(field.value, "abc", "not before it is done");
        field.see(Event::InputMethod(input_method::Event::Commit("日本".into())));
        assert_eq!(field.value, "abc日本", "{held:?}");
    }
}

#[test]
fn the_shortcuts_of_a_field_do_what_they_did() {
    let all = |password| {
        let mut field = Field::new("one two", password);
        field.letter("a", CTRL, "\u{1}");
        field
    };
    assert_eq!(all(false).letter("e", NONE, "e").value, "e", "Ctrl+A takes it all");
    let mut copied = all(false);
    copied.letter("c", CTRL, "\u{3}");
    assert_eq!((copied.value.as_str(), copied.copied.0.as_deref()), ("one two", Some("one two")));
    let mut cut = all(false);
    cut.letter("x", CTRL, "\u{18}");
    assert_eq!((cut.value.as_str(), cut.copied.0.as_deref()), ("", Some("one two")));
    cut.letter("v", CTRL, "\u{16}");
    assert_eq!(cut.value, "one two", "and Ctrl+V puts it back");
    // The older keys for two of the three (Shift+Delete is below).
    let mut older = all(false);
    older.named(Named::Insert, Code::Insert, CTRL);
    assert_eq!((older.value.as_str(), older.copied.0.as_deref()), ("one two", Some("one two")), "Ctrl+Insert");
    older.copied.0 = Some("three".into());
    assert_eq!(older.named(Named::Insert, Code::Insert, Modifiers::SHIFT).value, "three", "Shift+Insert");
    let mut secret = all(true);
    secret.letter("c", CTRL, "\u{3}").letter("x", CTRL, "\u{18}");
    assert_eq!((secret.value.as_str(), secret.copied.0.as_deref()), ("one two", None), "a password is not copied");

    // It has no undo and no Ctrl+Shift+U of its own: neither writes.
    let mut none = Field::new("one two", false);
    none.letter("z", CTRL, "\u{1a}").letter("u", CTRL | Modifiers::SHIFT, "U");
    assert_eq!(none.value, "one two");
}

#[test]
fn ctrl_still_goes_by_words() {
    let field = |password| Field::new("one two", password);
    assert_eq!(field(false).named(Named::Backspace, Code::Backspace, CTRL).value, "one ");
    assert_eq!(field(true).named(Named::Backspace, Code::Backspace, CTRL).value, "", "a password's words are not told");
    assert_eq!(field(false).named(Named::Backspace, Code::Backspace, NONE).value, "one tw");
    let left = |held| field(false).named(Named::ArrowLeft, Code::ArrowLeft, held).letter("e", NONE, "e").value.clone();
    assert_eq!((left(CTRL), left(NONE)), ("one etwo".to_string(), "one tweo".to_string()));
    let mut start = field(false);
    start.named(Named::Home, Code::Home, NONE).named(Named::ArrowRight, Code::ArrowRight, CTRL).letter("e", NONE, "e");
    assert!(["onee two", "one etwo"].contains(&start.value.as_str()), "{}", start.value);
}

/// Cut by either pair of keys, a selection leaves the field whole and is what
/// was copied, wherever it stood; Shift+Insert puts it back.
#[test]
fn shift_delete_cuts_the_selection_as_ctrl_x_does() {
    for old_keys in [true, false] {
        // From the end: this many to the left, then this many selected.
        for (left, selected, stays, taken) in [(0, 3, "one ", "two"), (2, 3, "onwo", "e t"), (4, 3, " two", "one"), (0, 7, "", "one two")] {
            let mut field = Field::new("one two", false);
            for (times, held) in [(left, NONE), (selected, Modifiers::SHIFT)] {
                for _ in 0..times {
                    field.named(Named::ArrowLeft, Code::ArrowLeft, held);
                }
            }
            if old_keys {
                field.named(Named::Delete, Code::Delete, Modifiers::SHIFT);
            } else {
                field.letter("x", CTRL, "\u{18}");
            }
            assert_eq!((field.value.as_str(), field.copied.0.as_deref()), (stays, Some(taken)), "Shift+Delete: {old_keys}");
            assert_eq!(field.named(Named::Insert, Code::Insert, Modifiers::SHIFT).value, "one two", "Shift+Delete: {old_keys}");
        }
    }
    // With nothing selected it does nothing, and a password's selection goes
    // but is not copied.
    let delete = |password, before: Named, code, held| {
        let mut field = Field::new("one two", password);
        field.named(before, code, held).named(Named::Delete, Code::Delete, Modifiers::SHIFT);
        (field.value.clone(), field.copied.0.clone())
    };
    for password in [false, true] {
        for (key, code) in [(Named::Home, Code::Home), (Named::ArrowLeft, Code::ArrowLeft), (Named::End, Code::End)] {
            assert_eq!(delete(password, key, code, NONE), ("one two".into(), None), "{key:?}, password: {password}");
        }
    }
    assert_eq!(delete(true, Named::Home, Code::Home, Modifiers::SHIFT), (String::new(), None));
    // Nor does Ctrl+X, which leaves what was copied before, and a hidden
    // text's selection where it is.
    for password in [false, true] {
        for (key, code) in [(Named::Home, Code::Home), (Named::ArrowLeft, Code::ArrowLeft), (Named::End, Code::End)] {
            let mut field = Field::new("one two", password);
            field.copied.0 = Some("before".into());
            field.named(key, code, NONE).letter("x", CTRL, "\u{18}");
            assert_eq!((field.value.as_str(), field.copied.0.as_deref()), ("one two", Some("before")), "{key:?}, password: {password}");
        }
    }
    // Delete alone still takes the next letter, and Ctrl the next word, with Shift or not.
    let after = |held| Field::new("one two", false).named(Named::Home, Code::Home, NONE).named(Named::Delete, Code::Delete, held).value.clone();
    assert_eq!(after(NONE), "ne two");
    assert!(after(CTRL).len() < "ne two".len() && after(CTRL) == after(CTRL | Modifiers::SHIFT), "{}", after(CTRL));
}
