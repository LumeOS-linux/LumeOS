// SPDX-License-Identifier: GPL-3.0-or-later
//! The real view, run off screen: events in, frames out, as the runtime does
//! it. What the unit tests of a widget cannot tell (which message a hover
//! sends, whether the grid keeps its state under a folder, whether the app
//! goes quiet) is checked here, with a software renderer and no window.

use std::sync::Once;

use cosmic::iced::core::renderer::{Headless, Style};
use cosmic::iced::core::{clipboard, window::RedrawRequest};
use cosmic::iced::runtime::user_interface::{Cache, State, UserInterface};

use super::*;

const W: f32 = 1280.0;
const H: f32 = 800.0;

struct Bench {
    app: Launchpad,
    renderer: cosmic::Renderer,
    cache: Cache,
    now: Instant,
    cursor: mouse::Cursor,
    /// Every message the view has sent.
    sent: Vec<Message>,
}

/// Nothing here may read or write the config of whoever runs the tests.
fn sandbox() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let dir = std::env::temp_dir().join(format!("lume-launchpad-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        // SAFETY: every test goes through here before it reads the
        // environment or starts a thread of its own.
        unsafe {
            std::env::set_var("XDG_CONFIG_HOME", &dir);
            std::env::set_var("XDG_RUNTIME_DIR", &dir);
        }
    });
}

fn icon(n: usize) -> image::Handle {
    let side = 128u32;
    let hue = n as f32 * 0.61;
    let channel = |shift: f32| (((hue + shift) * std::f32::consts::TAU).sin() * 90.0 + 150.0) as u8;
    let (r, g, b) = (channel(0.0), channel(0.33), channel(0.67));
    let flat: Vec<u8> = (0..side * side)
        .flat_map(|i| {
            let (x, y) = (i % side, i / side);
            let bar = (40..88).contains(&x) && (40..88).contains(&y);
            if bar { [255, 255, 255, 255] } else { [r, g.saturating_sub((y / 3) as u8), b, 255] }
        })
        .collect();
    image::Handle::from_rgba(side, side, lume_ui::lume_icons::squircle_mask_rgba(&flat, side, side, side))
}

impl Bench {
    fn new(backend: Option<&str>) -> Self {
        sandbox();
        let (mut app, _) = Launchpad::init(Core::default(), false);
        app.animations_enabled = true;
        app.monitor = MonitorGeometry { width: W, height: H, scale: 1.0 };
        lume_ui::scroll::set_display_scale(1.0);
        app.metrics = GridMetrics::compute(W, H, 1.0, app.config.density);
        let name = |n: usize| format!("test.app{n}");
        let names = ["Mail", "Visual Studio Code", "Maps", "Music", "Photos", "A Rather Long Name Indeed"];
        app.all_apps = (0..40)
            .map(|n| AppRow {
                kind: "app".into(),
                id: Some(name(n)),
                name: names[n % names.len()].into(),
                sub: String::new(),
                icon_name: None,
                icon_file: Some(name(n)),
                categories: Vec::new(),
                wm_class: String::new(),
                desktop_file: String::new(),
            })
            .collect();
        app.by_id = app.all_apps.iter().map(|a| (a.app_id().to_string(), a.clone())).collect();
        app.icons.insert_batch((0..40).map(|n| (name(n), icon(n))).collect());
        let mut first: Vec<LaunchpadItem> = (0..8).map(|n| LaunchpadItem::app(name(n))).collect();
        first.push(LaunchpadItem::folder("f1", "Work", (8..15).map(name).collect()));
        first.push(LaunchpadItem::folder("f2", "Games", (15..26).map(name).collect()));
        first.extend((26..30).map(|n| LaunchpadItem::app(name(n))));
        app.store.pages = vec![first, (30..40).map(|n| LaunchpadItem::app(name(n))).collect()];
        app.sort_mode = LaunchpadSortMode::Custom;
        app.rebuild_pages();
        app.window = Some(window::Id::unique());
        app.entrance = Entrance::open(true);
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), backend);
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("a renderer");
        Self { app, renderer, cache: Cache::default(), now: Instant::now(), cursor: mouse::Cursor::Unavailable, sent: Vec::new() }
    }

    /// One event through the view; the messages it sent (already handled by
    /// the app) and the redraw it asked for.
    fn send(&mut self, event: Event) -> (Vec<Message>, RedrawRequest) {
        let mut messages = Vec::new();
        let id = self.app.window.expect("a window");
        let mut ui = UserInterface::build(
            self.app.view_window(id),
            Size::new(W, H),
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        let (state, _) =
            ui.update(&[event], self.cursor, &mut self.renderer, &mut clipboard::Null, &mut messages);
        self.cache = ui.into_cache();
        for message in &messages {
            let _ = self.app.update(message.clone());
        }
        self.sent.extend(messages.iter().cloned());
        let redraw = match state {
            State::Updated { redraw_request, .. } => redraw_request,
            State::Outdated => RedrawRequest::NextFrame,
        };
        (messages, redraw)
    }

    /// The next frame, `ms` later, drawn; whether one more is wanted.
    fn frame(&mut self, ms: u64) -> bool {
        self.now += Duration::from_millis(ms);
        let wanted = loop {
            let (messages, redraw) = self.send(Event::Window(window::Event::RedrawRequested(self.now)));
            if messages.is_empty() {
                break redraw != RedrawRequest::Wait;
            }
            if self.app.window.is_none() {
                return false;
            }
        };
        self.draw();
        wanted
    }

    fn draw(&mut self) {
        let id = self.app.window.expect("a window");
        let mut ui = UserInterface::build(
            self.app.view_window(id),
            Size::new(W, H),
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        let ink = self.app.look.fg;
        let style = Style { icon_color: ink, text_color: ink, scale_factor: 1.0 };
        ui.draw(&mut self.renderer, &cosmic::theme::active(), &style, self.cursor);
        self.cache = ui.into_cache();
    }

    /// Frames until none is wanted; how many it took.
    fn settle(&mut self) -> usize {
        for n in 1..200 {
            if !self.frame(8) {
                return n;
            }
        }
        panic!("the view never goes quiet");
    }

    /// Widgets date a pointer event with the real clock, and the frames here
    /// run ahead of it: wait for it, or a fade would be over as it starts.
    fn meet_the_clock(&mut self) {
        std::thread::sleep(self.now.saturating_duration_since(Instant::now()));
        self.now = Instant::now();
    }

    fn point(&mut self, x: f32, y: f32) -> (Vec<Message>, RedrawRequest) {
        let position = Point::new(x, y);
        self.cursor = mouse::Cursor::Available(position);
        store_cursor(position);
        self.meet_the_clock();
        self.send(Event::Mouse(mouse::Event::CursorMoved { position }))
    }

    /// Presses and lets go, as the app hears it.
    fn click(&mut self) -> Vec<Message> {
        self.meet_the_clock();
        let (mut sent, _) = self.send(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
        let (more, _) = self.send(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
        sent.extend(more);
        let _ = self.app.update(Message::PointerReleased(mouse::Button::Left));
        sent
    }

    /// The middle of the `index`-th tile of the first page.
    fn tile(&self, index: usize) -> (f32, f32) {
        let m = self.app.metrics;
        let (x, y) = m.cell_origin(index);
        (m.side_pad + x + m.cell_w / 2.0, m.top_pad + y + m.cell_h / 2.0)
    }
}

#[test]
fn the_launchpad_comes_in_and_goes_quiet() {
    let mut b = Bench::new(Some("tiny-skia"));
    let frames = b.settle();
    assert!((15..70).contains(&frames), "{frames} frames of 8 ms");
    assert!(!b.frame(16), "at rest no frame is asked for");
}

#[test]
fn a_hover_fades_without_a_word_to_the_app() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.settle();
    let (x, y) = b.tile(2);
    let (messages, redraw) = b.point(x, y);
    assert!(messages.is_empty(), "{messages:?}");
    assert_eq!(redraw, RedrawRequest::NextFrame);
    let frames = b.settle();
    assert!((5..20).contains(&frames), "{frames} frames of 8 ms");
    // Moving inside the tile is not news.
    let (messages, redraw) = b.point(x + 4.0, y + 4.0);
    assert!(messages.is_empty());
    assert_eq!(redraw, RedrawRequest::Wait);
    // Across to the next one, and off the grid.
    let (x, y) = b.tile(3);
    assert!(b.point(x, y).0.is_empty());
    b.settle();
    assert!(b.point(2.0, 2.0).0.is_empty());
    b.settle();
    assert!(!b.frame(16));
}

#[test]
fn a_folder_opens_closes_and_reopens_from_where_it_is() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.settle();
    let (x, y) = b.tile(8);
    b.point(x, y);
    b.settle();
    b.click();
    let opened = b.app.open_folder.as_ref().expect("the folder opens").motion.clone();
    for _ in 0..8 {
        assert!(b.frame(8));
    }
    let halfway = opened.progress();
    assert!(halfway > 0.1 && halfway < 0.95, "{halfway}");

    // Closed halfway: the app has no open folder from here on.
    let _ = b.app.update(Message::CloseFolder);
    assert!(b.app.open_folder.is_none());
    assert_eq!(opened.progress(), halfway);
    assert!(b.frame(8));
    assert!(b.frame(8));

    // The tile is there to be clicked again: the same card turns around.
    let before = opened.progress();
    b.point(x, y);
    b.click();
    let again = b.app.open_folder.as_ref().expect("it reopens").motion.clone();
    assert!(Rc::ptr_eq(&opened, &again) && b.app.leaving_folder.is_none());
    assert!((again.progress() - before).abs() < 0.15, "{before} -> {}", again.progress());
    b.settle();
    assert_eq!(again.progress(), 1.0);
    assert!(!b.frame(16), "an open folder at rest asks for nothing");

    // A click outside the card closes it and does not reach the grid.
    b.point(4.0, H - 4.0);
    let sent = b.click();
    assert!(matches!(sent.as_slice(), [Message::CloseFolder]), "{sent:?}");
    b.settle();
    assert!(b.app.leaving_folder.is_none(), "dropped once it is back in its tile");
    assert!(!b.entrance_closing());
}

#[test]
fn a_press_in_a_card_still_flying_launches_nothing() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.settle();
    let _ = b.app.update(Message::RunContextAction(ContextAction::OpenFolder("f1".into())));
    b.frame(8);
    b.frame(8);
    b.point(W / 2.0, H / 2.0);
    assert!(b.click().is_empty());
    assert!(b.app.open_folder.is_some() && b.app.drag.is_none());
}

#[test]
fn closing_is_told_once_and_turns_around() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.settle();
    let _ = b.app.begin_hide();
    for _ in 0..5 {
        assert!(b.frame(8));
    }
    let shown = b.app.entrance.content();
    assert!(shown < 1.0);
    // Deaf while it goes: what is under the pointer is the desktop's.
    let (x, y) = b.tile(0);
    b.point(x, y);
    assert!(b.click().is_empty());
    b.app.entrance.revive();
    assert_eq!(b.app.entrance.content(), shown);
    b.settle();
    assert_eq!(b.app.entrance.content(), 1.0);

    let _ = b.app.begin_hide();
    b.settle();
    assert!(b.app.window.is_none(), "gone once it faded out");
}

#[test]
fn the_compositor_moves_a_picture_at_rest() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.app.entrance = Entrance::moved_by_compositor();
    b.settle();
    assert!(!b.frame(8), "drawn at rest from the first frame");
    let _ = b.app.begin_hide();
    b.frame(8);
    assert!(!b.frame(8), "not one frame on its way out");
    assert_eq!((b.app.entrance.content(), b.app.entrance.veil(), b.app.entrance.zoom()), (1.0, 1.0, 1.0));
    assert!(b.entrance_closing() && b.app.window.is_some(), "there until the compositor says so");

    // Told after it was turned around: it stays.
    b.app.entrance.revive();
    let _ = b.app.update(Message::Hidden);
    assert!(b.app.window.is_some());

    let _ = b.app.begin_hide();
    let _ = b.app.update(Message::Hidden);
    assert!(b.app.window.is_none());
}

#[test]
fn a_page_turn_needs_no_message_and_goes_quiet() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.settle();
    let _ = b.app.update(Message::StepPage(1));
    b.sent.clear();
    let frames = b.settle();
    assert!((20..70).contains(&frames), "{frames} frames of 8 ms");
    assert_eq!(b.app.pager.page(), 1);
    assert_eq!(b.app.pager.page_x(1, W), 0.0);
    assert!(b.sent.is_empty(), "both pages were there from the start: {:?}", b.sent);
    assert!(!b.frame(16));
}

#[test]
fn a_swipe_follows_the_finger_and_lands_by_itself() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.settle();
    let (x, y) = b.tile(1);
    b.point(x, y);
    b.settle();
    b.meet_the_clock();
    b.sent.clear();
    for n in 1..=12 {
        let delta = mouse::ScrollDelta::Pixels { x: -40.0, y: 0.0 };
        b.send(Event::Mouse(mouse::Event::WheelScrolled { delta }));
        assert_eq!(b.app.pager.page_x(0, W), -40.0 * n as f32, "one to one with the finger");
        b.frame(8);
        b.meet_the_clock();
    }
    assert!(matches!(b.sent.as_slice(), [Message::PagesTurned]), "the next page came in sight: {:?}", b.sent);
    b.sent.clear();
    let frames = b.settle();
    assert!((20..90).contains(&frames), "{frames} frames of 8 ms");
    assert_eq!(b.app.pager.page(), 1);
    assert!(matches!(b.sent.as_slice(), [Message::PagesTurned]), "told once of its landing: {:?}", b.sent);
}

#[test]
fn a_folder_of_another_page_opens_out_of_its_tile() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.app.store.pages[1].push(LaunchpadItem::folder("f3", "Far", vec!["test.app3".into(), "test.app4".into()]));
    b.app.rebuild_pages();
    b.settle();
    let _ = b.app.update(Message::GoToPage(1));
    b.settle();
    let (x, y) = b.tile(10);
    b.point(x, y);
    b.click();
    b.frame(8);
    let origin = b.app.open_folder.as_ref().expect("it opens").motion.frame().origin;
    assert!(origin.contains(Point::new(x, y - 20.0)), "{origin:?} is where the tile is seen");
}

impl Bench {
    fn entrance_closing(&self) -> bool {
        self.app.entrance.is_closing()
    }

    fn shoot(&mut self, dir: &Path, name: &str) {
        let ground = Color::from_rgb(0.16, 0.22, 0.30);
        let mut rgba = Vec::new();
        for _ in 0..2 {
            self.draw();
            rgba = self.renderer.screenshot(Size::new(W as u32, H as u32), 1.0, ground);
        }
        ::image::save_buffer(dir.join(format!("{name}.png")), &rgba, W as u32, H as u32, ::image::ColorType::Rgba8)
            .expect("the picture is written");
    }
}

/// Pictures of the motions, for a look without a screen:
/// `cargo test -p lume-launchpad pictures -- --ignored`, then see
/// `$TMPDIR/lume-launchpad-shots`.
#[test]
#[ignore = "writes pictures to look at"]
fn pictures() {
    let dir = std::env::temp_dir().join("lume-launchpad-shots");
    std::fs::create_dir_all(&dir).expect("a directory");
    let mut b = Bench::new(None);
    eprintln!("renderer: {}", b.renderer.name());
    for n in 0..6 {
        b.frame(8);
        b.frame(8);
        b.shoot(&dir, &format!("1-open-{n}"));
    }
    b.settle();
    let (x, y) = b.tile(9);
    b.point(x, y);
    b.settle();
    b.shoot(&dir, "2-hover");
    let _ = b.send(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
    b.settle();
    b.shoot(&dir, "3-press");
    let _ = b.send(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
    let _ = b.app.update(Message::PointerReleased(mouse::Button::Left));
    b.frame(8);
    for n in 0..8 {
        b.shoot(&dir, &format!("4-folder-{n}"));
        b.frame(8);
        b.frame(8);
        b.frame(8);
    }
    b.settle();
    b.shoot(&dir, "5-folder-open");
    let _ = b.app.update(Message::CloseFolder);
    for n in 0..8 {
        b.frame(8);
        b.frame(8);
        b.frame(8);
        b.shoot(&dir, &format!("6-close-{n}"));
    }
    b.settle();
    b.shoot(&dir, "7-back");
    let _ = b.app.update(Message::StepPage(1));
    for n in 0..4 {
        for _ in 0..5 {
            b.frame(8);
        }
        b.shoot(&dir, &format!("8-slide-{n}"));
    }
}
