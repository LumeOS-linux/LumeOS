// SPDX-License-Identifier: GPL-3.0-only

//! With the log at `trace`, nothing of what is typed is in it: neither from
//! the keyboard drawn, its accents too, nor from the way to lume-comp. A
//! process of its own: there is one logger.

use std::cell::RefCell;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use cosmic::iced::core::clipboard;
use cosmic::iced::core::renderer::{Headless, Style};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Color, Event, Font, Point, Size, mouse, touch, window};
use lume_keyboard_core::look::Look;
use lume_keyboard_core::{Board, Field, Output};
use lume_ui::palette::Palette;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

struct Heard;
static HEARD: Mutex<Vec<(log::Level, String)>> = Mutex::new(Vec::new());

impl log::Log for Heard {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }
    fn log(&self, r: &log::Record) {
        HEARD.lock().unwrap().push((r.level(), format!("{} {}", r.target(), r.args())));
    }
    fn flush(&self) {}
}

fn heard() -> Vec<(log::Level, String)> {
    std::mem::take(&mut HEARD.lock().unwrap())
}

struct Screen {
    renderer: cosmic::Renderer,
    cache: Cache,
    board: RefCell<Board>,
}

impl Screen {
    fn new() -> Screen {
        let new = <cosmic::Renderer as Headless>::new(Font::DEFAULT, 14.0.into(), Some("tiny-skia"));
        let mut board = Board::default();
        board.set_field(Field { secret: true, numbers: false });
        Screen {
            renderer: cosmic::iced::futures::executor::block_on(new).expect("a renderer"),
            cache: Cache::default(),
            board: RefCell::new(board),
        }
    }

    /// As the window does: told of the event, and drawn.
    fn send(&mut self, event: Event) -> Vec<Output> {
        let look = Look::new(&Palette::new(true, Color::WHITE, 1.0));
        let size = lume_keyboard_core::size(self.board.borrow().size());
        let view = lume_keyboard_core::keyboard(&self.board, look, |o| o);
        let mut ui = UserInterface::build(view, size, std::mem::take(&mut self.cache), &mut self.renderer);
        let mut out = Vec::new();
        let away = mouse::Cursor::Unavailable;
        let _ = ui.update(&[event], away, &mut self.renderer, &mut clipboard::Null, &mut out);
        let style = Style { icon_color: Color::WHITE, text_color: Color::WHITE, scale_factor: 1.6 };
        ui.draw(&mut self.renderer, &cosmic::theme::system_dark(), &style, away);
        self.cache = ui.into_cache();
        let pixels = Size::new((size.width * 1.6) as u32, (size.height * 1.6) as u32);
        let _ = self.renderer.screenshot(pixels, 1.6, Color::TRANSPARENT);
        out
    }

    /// Holds `label` until its accents are there, and lets go on the first.
    fn hold(&mut self, label: &str) -> Vec<Output> {
        let keys = &self.board.borrow().layout().keys;
        let at: Point = keys.iter().find(|k| k.label == label).expect("a key").at.center();
        let id = touch::Finger(3);
        let mut out = self.send(Event::Touch(touch::Event::FingerPressed { id, position: at }));
        let later = Instant::now() + Duration::from_millis(400);
        out.extend(self.send(Event::Window(window::Event::RedrawRequested(later))));
        out.extend(self.send(Event::Touch(touch::Event::FingerLifted { id, position: at })));
        out
    }
}

fn typed(out: &[Output]) -> String {
    out.iter().filter_map(|o| if let Output::Text(t) = o { Some(t.as_str()) } else { None }).collect()
}

/// Types `text` to a compositor that is not one, and what this got.
async fn send_to_comp(text: &str) -> String {
    let path = std::env::temp_dir().join(format!("lume-keyboard-log-{}.sock", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let (link, _news) = lume_wm::osk::connect_at(path.clone());
    let (reader, mut writer) = listener.accept().await.unwrap().0.into_split();
    let mut lines = BufReader::new(reader).lines();
    lines.next_line().await.unwrap();
    link.text(text);
    let got = lines.next_line().await.unwrap().unwrap();
    // Refused, it is told: by the name of what was asked.
    writer.write_all(b"{\"ok\":true}\n{\"ok\":false,\"error\":\"refused\"}\n").await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let _ = std::fs::remove_file(path);
    got
}

const MARK: &str = "zebra-marca-ção";

#[test]
fn nothing_typed_is_in_the_log_at_trace() {
    log::set_boxed_logger(Box::new(Heard)).unwrap();
    log::set_max_level(log::LevelFilter::Trace);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let mut screen = Screen::new();

    // What there is to hide, and that this test sees it: the accents of `e`.
    assert_eq!(typed(&screen.hold("e")), "é");
    assert!(heard().iter().any(|(_, said)| said.contains('é')), "the trace of a drawn text is not seen");
    // The way to lume-comp says nothing even so.
    assert!(runtime.block_on(send_to_comp(MARK)).contains(MARK));
    let said = heard();
    assert!(said.iter().any(|(_, said)| said.contains("osk_text: refused")), "{said:?}");
    assert!(!said.iter().any(|(_, said)| said.contains(MARK)), "{said:?}");

    lume_keyboard_core::limit_log();
    for (key, want) in [("a", "á"), ("o", "ó"), ("c", "ç"), ("u", "ú")] {
        assert_eq!(typed(&screen.hold(key)), want);
    }
    assert!(runtime.block_on(send_to_comp(MARK)).contains(MARK));
    let said = heard();
    assert!(said.iter().all(|(level, _)| *level <= log::Level::Info), "{said:?}");
    assert!(!said.iter().any(|(_, said)| said.contains(MARK) || said.contains(['á', 'ó', 'ç', 'ú'])), "{said:?}");
}
