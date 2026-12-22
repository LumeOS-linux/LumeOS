// SPDX-License-Identifier: GPL-3.0-only

//! The widget off screen, with the software renderer: the frames it asks for
//! and, with `LUME_KEYBOARD_SHOTS=<folder>`, what it looks like, to be put
//! next to the approved drawings.

use std::time::Duration;

use cosmic::iced::core::renderer::{Headless, Style};
use cosmic::iced::core::{clipboard, window::RedrawRequest};
use cosmic::iced::runtime::user_interface::{Cache, State, UserInterface};
use cosmic::iced::widget::container;
use lume_ui::palette::Palette;

use super::*;
use crate::board::{Field, Size as Sizes};
use crate::layout::Page;

/// Around the card.
const AIR: (f32, f32) = (40.0, 60.0);

struct Bench {
    board: RefCell<Board>,
    look: Look,
    renderer: cosmic::Renderer,
    cache: Cache,
    cursor: mouse::Cursor,
    scale: f32,
}

impl Bench {
    fn new(size: Sizes, dark: bool) -> Bench {
        let mut board = Board::new(size);
        board.set_field(Field { secret: false, numbers: false });
        let accent = Color::from_rgb8(0x3E, 0x86, 0xBE);
        let palette = Palette::new_with_blur(dark, accent, 1.0, true).with_popup_material(Some(0.335));
        let new = <cosmic::Renderer as Headless>::new(Font::with_name("SF Pro Text"), 14.0.into(), Some("tiny-skia"));
        Bench {
            board: RefCell::new(board),
            look: Look { font: Font::with_name("SF Pro Text"), ..Look::new(&palette.popup_look(palette.popup_tone())) },
            renderer: cosmic::iced::futures::executor::block_on(new).expect("a renderer"),
            cache: Cache::default(),
            cursor: mouse::Cursor::Unavailable,
            scale: 1.6,
        }
    }

    fn surface(&self) -> Size {
        let s = size(self.board.borrow().size());
        Size::new((s.width + 2.0 * AIR.0).ceil(), (s.height + 2.0 * AIR.1).ceil())
    }

    fn ui<T>(&mut self, f: impl FnOnce(&mut UserInterface<'_, Output, cosmic::Theme, cosmic::Renderer>, &mut cosmic::Renderer) -> T) -> T {
        let surface = self.surface();
        let view = container(keyboard(&self.board, self.look, |o| o)).padding([AIR.1, AIR.0]);
        let mut ui = UserInterface::build(view, surface, std::mem::take(&mut self.cache), &mut self.renderer);
        let out = f(&mut ui, &mut self.renderer);
        self.cache = ui.into_cache();
        out
    }

    fn send(&mut self, event: Event) -> (Vec<Output>, RedrawRequest) {
        let cursor = self.cursor;
        self.ui(|ui, renderer| {
            let mut out = Vec::new();
            let (state, _) = ui.update(&[event], cursor, renderer, &mut clipboard::Null, &mut out);
            let redraw = match state {
                State::Updated { redraw_request, .. } => redraw_request,
                State::Outdated => RedrawRequest::NextFrame,
            };
            (out, redraw)
        })
    }

    fn frame(&mut self, at: Instant) -> (Vec<Output>, RedrawRequest) {
        self.send(Event::Window(window::Event::RedrawRequested(at)))
    }

    /// Where the key is in the window.
    fn key(&self, label: &str) -> Point {
        let l = self.board.borrow().layout();
        let k = l.keys.iter().find(|k| k.label == label).expect("a key");
        Point::new(k.at.center_x() + AIR.0, k.at.center_y() + AIR.1)
    }

    fn shot(&mut self, name: &str) {
        let Some(dir) = std::env::var_os("LUME_KEYBOARD_SHOTS") else { return };
        let (surface, scale) = (self.surface(), self.scale);
        let ink = Color::BLACK;
        self.ui(|ui, renderer| {
            let style = Style { icon_color: ink, text_color: ink, scale_factor: scale.into() };
            ui.draw(renderer, &cosmic::theme::system_light(), &style, mouse::Cursor::Unavailable);
        });
        let (w, h) = ((surface.width * scale).ceil() as u32, (surface.height * scale).ceil() as u32);
        let pixels = self.renderer.screenshot(Size::new(w, h), scale, Color::TRANSPARENT);
        std::fs::create_dir_all(&dir).unwrap();
        image::RgbaImage::from_raw(w, h, pixels).unwrap().save(std::path::Path::new(&dir).join(format!("{name}.png"))).unwrap();
    }
}

fn finger(id: u64, at: Point) -> Event {
    Event::Touch(touch::Event::FingerPressed { id: touch::Finger(id), position: at })
}

fn lifted(id: u64, at: Point) -> Event {
    Event::Touch(touch::Event::FingerLifted { id: touch::Finger(id), position: at })
}

#[test]
fn at_rest_no_frame_is_asked_for() {
    let mut b = Bench::new(Sizes::Compact, false);
    let start = Instant::now();
    assert_eq!(b.frame(start), (vec![], RedrawRequest::Wait));
    // The mouse over it, and gone: nothing.
    let q = b.key("q");
    b.cursor = mouse::Cursor::Available(q);
    assert_eq!(b.send(Event::Mouse(mouse::Event::CursorMoved { position: q })).1, RedrawRequest::Wait);
    assert_eq!(b.send(Event::Mouse(mouse::Event::CursorLeft)).1, RedrawRequest::Wait);
    // A key pressed asks for one, then (no accents) for nothing.
    assert_eq!(b.send(finger(1, q)).1, RedrawRequest::NextFrame);
    assert_eq!(b.frame(Instant::now()).1, RedrawRequest::Wait);
    let (out, redraw) = b.send(lifted(1, q));
    assert_eq!((out, redraw), (vec![Output::Text(crate::Typed::new("q"))], RedrawRequest::NextFrame));
    // It rises, and that is all.
    let up = Instant::now();
    assert_eq!(b.frame(up).1, RedrawRequest::NextFrame);
    assert_eq!(b.frame(up + Duration::from_millis(200)).1, RedrawRequest::Wait);
}

#[test]
fn a_held_key_asks_for_the_frame_of_its_accents_only() {
    let mut b = Bench::new(Sizes::Compact, false);
    let a = b.key("a");
    let _ = b.send(finger(1, a));
    let (_, redraw) = b.frame(Instant::now());
    let RedrawRequest::At(at) = redraw else { panic!("{redraw:?}") };
    let (out, _) = b.frame(at);
    assert!(matches!(out[..], [Output::Popover(Some(_))]));
    assert_eq!(b.frame(at + Duration::from_millis(8)).1, RedrawRequest::Wait, "open, it waits for the finger");
    let _ = b.send(lifted(1, a));
}

#[test]
fn two_fingers_at_once() {
    let mut b = Bench::new(Sizes::Expanded, true);
    let (o, i) = (b.key("o"), b.key("i"));
    let mut typed = Vec::new();
    for e in [finger(4, o), finger(9, i), lifted(9, i), lifted(4, o)] {
        typed.extend(b.send(e).0);
    }
    assert_eq!(typed, ["o", "i"].map(|s| Output::Text(crate::Typed::new(s))));
}

#[test]
fn the_mouse_types_as_a_finger_does() {
    let mut b = Bench::new(Sizes::Compact, false);
    let p = b.key("p");
    b.cursor = mouse::Cursor::Available(p);
    assert!(b.send(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))).0.is_empty());
    let (out, _) = b.send(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
    assert_eq!(out, [Output::Text(crate::Typed::new("p"))]);
}

/// Every approved drawing, drawn (and saved, when asked to).
#[test]
fn the_approved_drawings() {
    lume_emoji::font::resolve_fast();
    let frequent = "😀 😂 🥹 😍 😎 🤔 😴 🥳 👍 🙏 👏 🔥 ✨ 🎉 ❤️ 💙 ☀️ 🌙 ⭐ 🍕 ☕ 🍰 🚗 ✈️ 🏠 ⚽ 🎮 📷 💡 📌 ✅ ❌ 🐶 🐱 🦊 🐼 🌸 🌻 🍀 🍎 🍓 🥑 🎵 🎧 📚 ✏️ 🧭 💼";
    for dark in [false, true] {
        let tone = if dark { "dark" } else { "light" };
        for (name, size) in [("compacto", Sizes::Compact), ("expandido", Sizes::Expanded)] {
            let mut b = Bench::new(size, dark);
            b.shot(&format!("{name}-{tone}"));
            // Held: the accents, on the fourth.
            let label = if size == Sizes::Compact { "a" } else { "o" };
            let at = b.key(label);
            let _ = b.send(finger(1, at));
            let _ = b.frame(Instant::now() + crate::board::HOLD);
            let p = b.board.borrow().popover().expect("open").at;
            let fourth = Point::new(p.x + keys::POPOVER_PAD + 3.5 * keys::ACCENT + AIR.0, at.y);
            let _ = b.send(Event::Touch(touch::Event::FingerMoved { id: touch::Finger(1), position: fourth }));
            b.shot(&format!("acento-{name}-{tone}"));
            let mut b = Bench::new(size, dark);
            b.board.borrow_mut().set_recents(frequent.split(' ').map(String::from).collect());
            let emoji = b.board.borrow().layout().keys.iter().position(|k| k.icon == Some(Icon::Emoji)).unwrap();
            let c = b.board.borrow().layout().keys[emoji].at.center();
            let at = Point::new(c.x + AIR.0, c.y + AIR.1);
            let _ = b.send(finger(1, at));
            let _ = b.send(lifted(1, at));
            b.shot(&format!("emoji-{name}-{tone}"));
        }
        let mut b = Bench::new(Sizes::Compact, dark);
        for (page, name) in [("123", "simbolos"), ("#+=", "simbolos2")] {
            let at = b.key(page);
            let _ = b.send(finger(1, at));
            let _ = b.send(lifted(1, at));
            b.shot(&format!("{name}-{tone}"));
        }
        assert_eq!(b.board.borrow().layout(), keys::layout(Sizes::Compact, Page::MoreSymbols));
        // Keys down and keys on: not in the drawings.
        let mut b = Bench::new(Sizes::Expanded, dark);
        b.board.borrow_mut().set_animated(false);
        for i in ["´", "ctrl"] {
            let at = b.key(i);
            let _ = b.send(finger(1, at));
            let _ = b.send(lifted(1, at));
        }
        b.shot(&format!("ligada-{tone}"));
        for (id, k) in ["d", "alt"].into_iter().enumerate() {
            let at = b.key(k);
            let _ = b.send(finger(id as u64 + 5, at));
        }
        b.shot(&format!("apertada-{tone}"));
    }
}
