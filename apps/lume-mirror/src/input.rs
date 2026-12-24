//! What the phone is told, and what this keyboard is to it: text is typed as
//! text, whatever layout made it (accents and all), the rest as Android's
//! keys.

use cosmic::iced::keyboard::key::{Code, Physical};
use cosmic::iced::keyboard::{Event as Keyboard, Modifiers};
use cosmic::iced::{Point, Size};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Touch {
    Down = 0,
    Up = 1,
    Move = 2,
    Cancel = 3,
}

/// What unlocks the phone. Nothing that prints it says what it is.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Secret(pub String);

impl Drop for Secret {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.0);
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret")
    }
}

/// See `MirrorServer` for how they are written.
#[derive(Debug, Clone, PartialEq)]
pub enum Message {
    Key { down: bool, code: i32, meta: i32 },
    Text(String),
    Touch { what: Touch, id: u8, at: Point },
    Scroll { at: Point, x: f32, y: f32 },
    Stream(bool),
    Rotate,
    Ping,
    /// The video from its beginning: who reads it is new.
    Again {
        /// In H.264, whatever was asked for first.
        plain: bool,
    },
    /// The longest side of the picture, in pixels, from here on.
    Fine(u32),
    /// The phone's own panel, lit or dark. Dark, it is awake as ever.
    Panel(bool),
    /// Typed on the phone's lock, and nowhere else, once.
    Unlock(Secret),
    /// The last one: what was said before it is sent, and nothing after.
    Bye,
}

pub const BACK: i32 = 4;
pub const HOME: i32 = 3;
pub const RECENTS: i32 = 187;

impl Message {
    /// `at`: how long the connection has been there, in ms. What unlocks the
    /// phone is of no use to it once it is old.
    pub fn bytes(&self, at: u32) -> Vec<u8> {
        fn point(at: Point) -> [u8; 4] {
            let word = |v: f32| ((v.clamp(0.0, 1.0) * 65535.0).round() as u16).to_be_bytes();
            let ([a, b], [c, d]) = (word(at.x), word(at.y));
            [a, b, c, d]
        }
        match self {
            Message::Key { down, code, meta } => {
                [&[0, u8::from(!down)][..], &code.to_be_bytes(), &meta.to_be_bytes()].concat()
            }
            Message::Text(text) => [&[1], text.as_bytes()].concat(),
            Message::Touch { what, id, at } => [&[2, *what as u8, *id][..], &point(*at)].concat(),
            Message::Scroll { at, x, y } => {
                [&[3][..], &point(*at), &x.to_be_bytes(), &y.to_be_bytes()].concat()
            }
            Message::Stream(on) => vec![11, u8::from(*on)],
            Message::Panel(on) => vec![16, u8::from(*on)],
            Message::Unlock(secret) => [&[17], &at.to_be_bytes()[..], secret.0.as_bytes()].concat(),
            Message::Rotate => vec![12],
            // It says nothing new to the phone.
            Message::Ping | Message::Bye => vec![13],
            Message::Again { plain } => vec![14, u8::from(*plain)],
            Message::Fine(longest) => [&[15][..], &(*longest).min(u32::from(u16::MAX)).to_be_bytes()[2..]].concat(),
        }
    }
}

/// A press and a release.
pub fn press(code: i32) -> [Message; 2] {
    [true, false].map(|down| Message::Key { down, code, meta: 0 })
}

/// Where `at` is on a screen of `size`, as fractions of it.
pub fn fraction(at: Point, size: Size) -> Point {
    Point::new(at.x / size.width.max(1.0), at.y / size.height.max(1.0))
}

/// What a key does on the phone, if anything.
pub fn key(event: &Keyboard) -> Option<Message> {
    match event {
        // With Super it is meant for this computer.
        Keyboard::KeyPressed { modifiers, .. } if modifiers.logo() => None,
        Keyboard::KeyPressed { physical_key: Physical::Code(code), modifiers, text, .. } => {
            let shortcut = modifiers.control() || modifiers.alt();
            // AltGr gives a letter of its own.
            let typed = text.as_deref().filter(|t| !t.is_empty() && !t.chars().any(char::is_control));
            if let Some(text) = typed.filter(|t| !shortcut || !t.is_ascii()) {
                return Some(Message::Text(text.to_string()));
            }
            android(*code).map(|code| Message::Key { down: true, code, meta: meta(*modifiers) })
        }
        Keyboard::KeyReleased { physical_key: Physical::Code(code), modifiers, .. } => {
            let code = android(*code)?;
            Some(Message::Key { down: false, code, meta: meta(*modifiers) })
        }
        _ => None,
    }
}

fn meta(modifiers: Modifiers) -> i32 {
    let mut meta = 0;
    if modifiers.shift() {
        meta |= 0x01 | 0x40;
    }
    if modifiers.alt() {
        meta |= 0x02 | 0x10;
    }
    if modifiers.control() {
        meta |= 0x1000 | 0x2000;
    }
    meta
}

/// Android's `KeyEvent.KEYCODE_*`.
fn android(code: Code) -> Option<i32> {
    Some(match code {
        Code::Escape => BACK,
        Code::Enter | Code::NumpadEnter => 66,
        Code::Backspace => 67,
        Code::Delete => 112,
        Code::Tab => 61,
        Code::ArrowUp => 19,
        Code::ArrowDown => 20,
        Code::ArrowLeft => 21,
        Code::ArrowRight => 22,
        Code::Home => 122,
        Code::End => 123,
        Code::PageUp => 92,
        Code::PageDown => 93,
        // For what is done with Ctrl.
        Code::KeyA => 29,
        Code::KeyB => 30,
        Code::KeyC => 31,
        Code::KeyD => 32,
        Code::KeyE => 33,
        Code::KeyF => 34,
        Code::KeyG => 35,
        Code::KeyH => 36,
        Code::KeyI => 37,
        Code::KeyJ => 38,
        Code::KeyK => 39,
        Code::KeyL => 40,
        Code::KeyM => 41,
        Code::KeyN => 42,
        Code::KeyO => 43,
        Code::KeyP => 44,
        Code::KeyQ => 45,
        Code::KeyR => 46,
        Code::KeyS => 47,
        Code::KeyT => 48,
        Code::KeyU => 49,
        Code::KeyV => 50,
        Code::KeyW => 51,
        Code::KeyX => 52,
        Code::KeyY => 53,
        Code::KeyZ => 54,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use cosmic::iced::keyboard::{Key, Location, key::Named};

    fn pressed(code: Code, text: Option<&str>, modifiers: Modifiers) -> Keyboard {
        Keyboard::KeyPressed {
            key: Key::Named(Named::Shift),
            modified_key: Key::Named(Named::Shift),
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers,
            text: text.map(Into::into),
            repeat: false,
        }
    }

    #[test]
    fn letters_are_text_and_the_rest_keys() {
        let none = Modifiers::empty();
        assert_eq!(key(&pressed(Code::KeyA, Some("ã"), none)), Some(Message::Text("ã".into())));
        assert_eq!(key(&pressed(Code::Semicolon, Some("Ç"), Modifiers::SHIFT)), Some(Message::Text("Ç".into())));
        let down = |code, meta| Some(Message::Key { down: true, code, meta });
        assert_eq!(key(&pressed(Code::Enter, Some("\r"), none)), down(66, 0));
        assert_eq!(key(&pressed(Code::KeyC, Some("c"), Modifiers::CTRL)), down(31, 0x3000));
        assert_eq!(key(&pressed(Code::ShiftLeft, None, Modifiers::SHIFT)), None);
    }

    #[test]
    fn what_unlocks_the_phone_is_not_in_what_is_printed() {
        let message = Message::Unlock(Secret("2468".into()));
        assert_eq!(format!("{message:?}"), "Unlock(Secret)");
    }

    #[test]
    fn messages_are_as_the_phone_reads_them() {
        let at = Point::new(1.0, 0.5);
        assert_eq!(Message::Touch { what: Touch::Move, id: 7, at }.bytes(0), [2, 2, 7, 0xff, 0xff, 0x80, 0]);
        assert_eq!(Message::Key { down: false, code: 187, meta: 0 }.bytes(0), [0, 1, 0, 0, 0, 187, 0, 0, 0, 0]);
        assert_eq!(Message::Scroll { at: Point::new(-3.0, 2.0), x: 0.0, y: 1.0 }.bytes(0).len(), 13);
        assert_eq!(Message::Text("é".into()).bytes(0), [1, 0xc3, 0xa9]);
        assert_eq!(Message::Fine(2080).bytes(0), [15, 0x08, 0x20]);
        assert_eq!(Message::Unlock(Secret("24".into())).bytes(300), [17, 0, 0, 1, 44, b'2', b'4']);
        assert_eq!(fraction(Point::new(182.0, 780.0), Size::new(364.0, 780.0)), Point::new(0.5, 1.0));
    }
}
