// SPDX-License-Identifier: GPL-3.0-or-later
//! The real view, run off screen: events in, frames out, as the runtime does
//! it. What the unit tests of a widget cannot tell (which message a hover
//! sends, whether the grid keeps its state under a folder, whether the app
//! goes quiet) is checked here, with a software renderer and no window.

use std::sync::Once;

use cosmic::iced::core::renderer::{Headless, Style};
use cosmic::iced::core::{clipboard, window::RedrawRequest};
use cosmic::iced::runtime::user_interface::{Cache, State, UserInterface};

use cosmic::iced::Background;

use super::*;

const W: f32 = 1280.0;
const H: f32 = 800.0;

struct Bench {
    app: Launchpad,
    /// The surface the view is on, and its pixels per logical one.
    size: Size,
    scale: f32,
    renderer: cosmic::Renderer,
    cache: Cache,
    now: Instant,
    cursor: mouse::Cursor,
    /// Every message the view has sent.
    sent: Vec<Message>,
    /// Whether what the view sends stays out of the app.
    deaf: bool,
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
    icon_of(n, 128)
}

fn icon_of(n: usize, side: u32) -> image::Handle {
    let inner = side * 5 / 16..side * 11 / 16;
    let hue = n as f32 * 0.61;
    let channel = |shift: f32| (((hue + shift) * std::f32::consts::TAU).sin() * 90.0 + 150.0) as u8;
    let (r, g, b) = (channel(0.0), channel(0.33), channel(0.67));
    let flat: Vec<u8> = (0..side * side)
        .flat_map(|i| {
            let (x, y) = (i % side, i / side);
            let bar = inner.contains(&x) && inner.contains(&y);
            if bar { [255, 255, 255, 255] } else { [r, g.saturating_sub((y / 3) as u8), b, 255] }
        })
        .collect();
    image::Handle::from_rgba(side, side, lume_ui::lume_icons::squircle_mask_rgba(&flat, side, side, side))
}

impl Bench {
    fn new(backend: Option<&str>) -> Self {
        Self::on(backend, Size::new(W, H), 1.0)
    }

    fn on(backend: Option<&str>, size: Size, scale: f32) -> Self {
        sandbox();
        let (mut app, _) = Launchpad::init(Core::default(), false);
        app.animations_enabled = true;
        app.monitor = MonitorGeometry { width: size.width, height: size.height, scale, hz: 120.0 };
        app.surface = Some(size);
        lume_ui::scroll::set_display_scale(scale);
        app.metrics = GridMetrics::compute(size.width, size.height, scale, app.config.density);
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
        app.icons.insert_batch(crate::icons::Decoded { side: 128, icons: (0..40).map(|n| (name(n), icon(n))).collect() });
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
        Self { app, size, scale, renderer, cache: Cache::default(), now: Instant::now(), cursor: mouse::Cursor::Unavailable, sent: Vec::new(), deaf: false }
    }

    /// Full pages, as on a desk in use: `pages` of them, every icon its own
    /// and of the very size of a tile, the shell's own apps drawn as such.
    fn fill(&mut self, pages: usize) {
        const OWN: [&str; 6] = ["Files", "Settings", "Ghostty", "Calculator", "Calendar", "System Monitor"];
        const NAMES: [&str; 5] = ["Mail", "Visual Studio Code", "Maps", "Photos", "A Rather Long Name Indeed"];
        let each = self.app.metrics.capacity();
        let count = pages * each;
        let id = |n: usize| match OWN.get(n % each) {
            Some(own) if n < each => own.to_lowercase().replace(' ', "-"),
            _ => format!("test.app{n}"),
        };
        self.app.all_apps = (0..count)
            .map(|n| AppRow {
                kind: "app".into(),
                id: Some(id(n)),
                name: if n < OWN.len() { OWN[n].into() } else { format!("{} {n}", NAMES[n % NAMES.len()]) },
                sub: String::new(),
                icon_name: None,
                icon_file: Some(id(n)),
                categories: Vec::new(),
                wm_class: String::new(),
                desktop_file: String::new(),
            })
            .collect();
        self.app.by_id = self.app.all_apps.iter().map(|a| (a.app_id().to_string(), a.clone())).collect();
        let _ = self.app.icons.fit(self.app.metrics.icon_sz * self.scale);
        let side = self.app.icons.side();
        let icons = (0..count).map(|n| (id(n), icon_of(n, side))).collect();
        self.app.icons.insert_batch(crate::icons::Decoded { side, icons });
        self.app.store.pages =
            (0..pages).map(|p| (p * each..(p + 1) * each).map(|n| LaunchpadItem::app(id(n))).collect()).collect();
        self.app.rebuild_pages();
    }

    /// The way in is over, and all that is done at rest is done.
    fn rest(&mut self) {
        self.settle();
        let id = self.app.window.expect("a window");
        let _ = self.app.update(Message::Settled(id));
        self.settle();
    }

    /// One event through the view; the messages it sent (already handled by
    /// the app) and the redraw it asked for.
    fn send(&mut self, event: Event) -> (Vec<Message>, RedrawRequest) {
        let (messages, redraw, _) = self.tell(event);
        (messages, redraw)
    }

    /// [`Self::send`], and whether the view took the event for itself.
    fn tell(&mut self, event: Event) -> (Vec<Message>, RedrawRequest, event::Status) {
        self.tell_all(&[event])
    }

    /// Events that came together, as iced_winit hands them over: all with
    /// where the pointer is by the end, and the app hears of none before the
    /// last.
    fn tell_all(&mut self, events: &[Event]) -> (Vec<Message>, RedrawRequest, event::Status) {
        let mut messages = Vec::new();
        let id = self.app.window.expect("a window");
        let mut ui = UserInterface::build(
            self.app.view_window(id),
            self.size,
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        let (state, taken) =
            ui.update(events, self.cursor, &mut self.renderer, &mut clipboard::Null, &mut messages);
        self.cache = ui.into_cache();
        for message in messages.iter().filter(|_| !self.deaf) {
            let _ = self.app.update(message.clone());
        }
        self.sent.extend(messages.iter().cloned());
        let redraw = match state {
            State::Updated { redraw_request, .. } => redraw_request,
            State::Outdated => RedrawRequest::NextFrame,
        };
        (messages, redraw, taken.first().copied().unwrap_or(event::Status::Ignored))
    }

    /// Presses a key, as the view and then the app hear it.
    fn key(&mut self, key: keyboard::Key) -> Vec<Message> {
        let modifiers = keyboard::Modifiers::empty();
        let (sent, _, status) = self.tell(Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key.clone(),
            physical_key: keyboard::key::Physical::Unidentified(keyboard::key::NativeCode::Unidentified),
            location: keyboard::Location::Standard,
            modifiers,
            text: None,
            repeat: false,
        }));
        let _ = self.app.update(Message::Key(key, modifiers, status));
        sent
    }

    /// The focus goes on, as Tab moves it.
    fn tab(&mut self) {
        use cosmic::iced::core::widget::operation::{self, Operation, Outcome};
        let id = self.app.window.expect("a window");
        let cache = std::mem::take(&mut self.cache);
        let mut ui = UserInterface::build(self.app.view_window(id), self.size, cache, &mut self.renderer);
        let mut next: Box<dyn Operation> = Box::new(operation::focusable::focus_next());
        loop {
            ui.operate(&self.renderer, next.as_mut());
            match next.finish() {
                Outcome::Chain(then) => next = then,
                _ => break,
            }
        }
        self.cache = ui.into_cache();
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
            self.size,
            std::mem::take(&mut self.cache),
            &mut self.renderer,
        );
        let ink = self.app.look.fg;
        let style = Style { icon_color: ink, text_color: ink, scale_factor: self.scale as f64 };
        ui.draw(&mut self.renderer, &cosmic::theme::active(), &style, self.cursor);
        self.cache = ui.into_cache();
        // Mirrors iced_winit's listen_raw(RedrawRequested) broadcast right after draw.
        let _ = self.app.update(Message::WindowDrawn(id));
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
        self.meet_the_clock();
        self.send(Event::Mouse(mouse::Event::CursorMoved { position }))
    }

    /// Presses and lets go, and what that was to something in the view.
    fn click(&mut self) -> Vec<Message> {
        self.meet_the_clock();
        let (mut sent, _) = self.send(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
        let (more, _) = self.send(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
        sent.extend(more);
        sent.retain(|m| !matches!(m, Message::PointerPressed(_) | Message::PointerReleased(_)));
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
    // The hover's spring (crate::hover) rests about 230 ms after it starts.
    let frames = b.settle();
    assert!((10..40).contains(&frames), "{frames} frames of 8 ms");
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

fn space() -> keyboard::Key {
    keyboard::Key::Character(" ".into())
}

fn enter() -> keyboard::Key {
    keyboard::Key::Named(keyboard::key::Named::Enter)
}

/// The chosen slot is a folder's here: what Enter does to the grid is seen in
/// [`Launchpad::open_folder`], and no app is run.
#[test]
fn enter_opens_what_is_chosen_from_the_grid_and_from_the_field() {
    for tabs in [0, 1] {
        let mut b = Bench::new(Some("tiny-skia"));
        b.settle();
        b.app.selected = Some((0, 8));
        // The first to get the focus is the search field.
        (0..tabs).for_each(|_| b.tab());
        b.key(space());
        assert!(b.app.open_folder.is_none() && !b.entrance_closing(), "Space opens nothing");
        let _ = b.app.update(Message::ClearSearch);
        b.app.selected = Some((0, 8));
        b.key(enter());
        assert!(b.app.open_folder.is_some(), "after {tabs} Tabs");
        assert!(!b.entrance_closing());
    }
}

#[test]
fn enter_on_a_button_does_only_what_the_button_does() {
    let info: fn(&mut Launchpad) = |a| a.info_app_id = Some("test.app3".into());
    let hidden: fn(&mut Launchpad) = |a| a.show_hidden_sheet = true;
    let menu: fn(&mut Launchpad) = |a| {
        let _ = a.update(Message::OpenAppContextMenu { app_id: "test.app3".into(), in_folder: None });
    };
    let mut on_buttons = 0;
    let cards = [("the bar", None), ("App Info", Some(info)), ("the hidden", Some(hidden)), ("a menu", Some(menu))];
    for (what, open) in cards {
        // Each key on a bench of its own: Space is typed, and typing closes a card.
        for (tabs, key) in (0..10).flat_map(|tabs| [(tabs, space()), (tabs, enter())]) {
            let mut b = Bench::new(Some("tiny-skia"));
            b.app.store.hidden = vec!["test.app3".into()];
            b.app.rebuild_pages();
            b.app.entrance = Entrance::open(false);
            b.frame(8);
            if let Some(open) = open {
                open(&mut b.app);
            }
            let folder = b.app.cached_pages[0].iter().position(|item| matches!(item, LaunchpadItem::Folder { .. }));
            b.app.selected = Some((0, folder.expect("a folder")));
            (0..tabs).for_each(|_| b.tab());
            // What the buttons say is only listened to: nothing is run.
            b.deaf = true;
            let sent = b.key(key.clone());
            if key == space() {
                assert!(b.app.open_folder.is_none() && !b.entrance_closing(), "Space, {what}, {tabs}, {sent:?}");
                continue;
            }
            let of_a_button = sent.iter().any(|m| !matches!(m, Message::Nop | Message::ActivateChosen | Message::SearchInput(_)));
            on_buttons += usize::from(of_a_button);
            for m in sent.iter().filter(|m| matches!(m, Message::ActivateChosen)) {
                let _ = b.app.update(m.clone());
            }
            let opened = b.app.open_folder.is_some();
            assert_eq!(opened, !of_a_button && open.is_none(), "{what}, {tabs} Tabs, {sent:?}");
        }
    }
    assert_eq!(on_buttons > 0, nevoa::is_on(), "today's are not in the focus's way");
}

/// A double click on the Dock opens it and leaves it open, whichever of the two
/// ways its second half comes; what is no double click is obeyed at once.
#[test]
fn a_double_click_on_the_dock_leaves_it_open() {
    let ms = Duration::from_millis;
    let ask = |at: Instant, by_bar: bool| Message::Asked(closes::Ask { cmd: "toggle".into(), at, by_bar });
    let opened = |t0: Instant, by_bar: bool| {
        let mut b = Bench::new(Some("tiny-skia"));
        b.settle();
        let _ = b.app.finish_hide();
        let _ = b.app.update(ask(t0, by_bar));
        assert!(b.app.window.is_some());
        b.app.window_drawn = true;
        b
    };
    let long_ago = || Instant::now().checked_sub(ms(10_000)).expect("an old enough clock");

    // Another toggle.
    for (after, stays) in [(60, true), (120, true), (150, true), (151, false), (200, false), (400, false)] {
        for by_bar in [true, false] {
            let t0 = long_ago();
            let mut b = opened(t0, by_bar);
            let _ = b.app.update(ask(t0 + ms(after), by_bar));
            assert_eq!(b.app.closed.is_none(), stays, "{after} ms, by the bar: {by_bar}");
        }
    }

    // The same when the first half is what started it: the Dock is still under
    // the pointer. Only the Dock's, and only that once.
    for (after, by_bar, stays) in [(0, true, true), (300, true, true), (440, true, true), (460, true, false), (300, false, false)] {
        let mut b = Bench::new(Some("tiny-skia"));
        b.settle();
        let _ = b.app.finish_hide();
        b.app.open_at_boot = true;
        let _ = b.app.update(Message::BackendConnected);
        b.app.window_drawn = true;
        let t0 = b.app.shown_at.expect("open");
        let _ = b.app.update(ask(t0 + ms(after), by_bar));
        assert_eq!(b.app.closed.is_none(), stays, "started, {after} ms, by the bar: {by_bar}");
    }

    // A press on the empty space.
    let dock = Point::new(W * 0.41, H - 34.0);
    let near = Point::new(dock.x + 3.0, dock.y - 2.0);
    let far = Point::new(dock.x + 60.0, dock.y);
    for (after, at, by_bar, stays) in [
        (0, dock, true, true),
        (300, near, true, true),
        (440, near, true, true),
        (500, dock, true, false),
        (200, far, true, false),
        (200, dock, false, false),
    ] {
        let t0 = long_ago();
        let b = opened(t0, by_bar);
        assert_eq!(b.app.ends_a_double_click(at, Some(dock), t0 + ms(after)), stays, "{after} ms, {at:?}, by the bar: {by_bar}");
    }

    // The keyboard is obeyed at once, however soon.
    let mut b = opened(Instant::now(), true);
    let escape = keyboard::Key::Named(keyboard::key::Named::Escape);
    let _ = b.app.update(Message::Key(escape, keyboard::Modifiers::empty(), cosmic::iced::event::Status::Ignored));
    assert_eq!(b.app.closed, Some(Reason::Escape));
}

const PRESS: Event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
const RELEASE: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));

/// A press at `from` let go at `to`, cut into what comes together: all at
/// once, or with the press, the way or the release on its own.
fn press_to(b: &mut Bench, from: (f32, f32), to: (f32, f32), cut: &[usize]) {
    let moved = |(x, y): (f32, f32)| Event::Mouse(mouse::Event::CursorMoved { position: Point::new(x, y) });
    let events = [moved(from), PRESS, moved(to), RELEASE];
    b.meet_the_clock();
    let mut at = 0;
    for together in cut {
        let events = &events[at..at + together];
        at += together;
        // Where it is by the end of them.
        for event in events {
            if let Event::Mouse(mouse::Event::CursorMoved { position }) = event {
                b.cursor = mouse::Cursor::Available(*position);
            }
        }
        b.tell_all(events);
    }
    assert_eq!(at, events.len());
}

const CUTS: [&[usize]; 6] = [&[4], &[1, 3], &[2, 2], &[3, 1], &[1, 2, 1], &[1, 1, 1, 1]];

fn a_bench_with_a_folder() -> (Bench, usize) {
    let mut b = Bench::new(Some("tiny-skia"));
    b.settle();
    let folder = b.app.cached_pages[0].iter().position(|item| matches!(item, LaunchpadItem::Folder { .. })).expect("a folder");
    (b, folder)
}

/// However the events come together, what was pressed and let go of opens, and
/// nothing else: not what it is let go over, nor what it was pressed on if it
/// is taken away. That is a drag, and moves what a slow one does.
#[test]
fn a_click_is_what_was_pressed_however_it_comes() {
    for cut in CUTS {
        let (mut b, folder) = a_bench_with_a_folder();
        let app = usize::from(folder == 0);
        let (on, off) = (b.tile(folder), b.tile(app));
        press_to(&mut b, on, (on.0 + 3.0, on.1), cut);
        assert!(b.app.open_folder.is_some() && b.app.drag.is_none(), "a click, {cut:?}");

        // A folder takes the place of the app; an app is not in a folder yet,
        // having to rest over it; nor does either move within its own place.
        let kept = b.app.store.pages.clone();
        let mut moved = kept.clone();
        let item = moved[0].remove(folder);
        moved[0].insert(if folder < app { app - 1 } else { app }, item);
        assert_ne!(moved, kept);
        let nudged = (on.0 + pager::DRAG_THRESHOLD_PX + 1.0, on.1);
        for (from, to, order) in [(on, off, &moved), (off, on, &kept), (on, nudged, &kept)] {
            let (mut b, _) = a_bench_with_a_folder();
            press_to(&mut b, from, to, cut);
            assert_eq!(b.app.store.pages, *order, "{from:?} to {to:?}, {cut:?}");
            assert!(b.app.open_folder.is_none() && b.app.drag.is_none() && !b.entrance_closing(), "{from:?} to {to:?}, {cut:?}");
        }
    }
}

/// Out of its folder in one go, an app goes to the grid, once.
#[test]
fn an_app_leaves_its_folder_however_it_comes() {
    for cut in CUTS {
        let (mut b, folder) = a_bench_with_a_folder();
        let on = b.tile(folder);
        press_to(&mut b, on, on, &[4]);
        b.settle();
        let LaunchpadItem::Folder { apps, .. } = b.app.cached_pages[0][folder].clone() else { panic!("a folder") };
        let modal = folder::modal_bounds(W, H);
        let in_grid = |b: &Bench| {
            b.app.store.pages.iter().flatten().filter(|i| matches!(i, LaunchpadItem::App { id } if *id == apps[0])).count()
        };
        assert_eq!(in_grid(&b), 0);
        // Its first app, wherever the folder has it.
        let steps = |from: f32, n: usize| (0..n).map(move |i| from + 12.0 * i as f32);
        let first = steps(modal.y + 80.0, 12).flat_map(|y| steps(modal.x + 20.0, 12).map(move |x| (x, y))).find(|&(x, y)| {
            b.deaf = true;
            b.point(x, y);
            let pressed = b.send(PRESS).0;
            b.send(RELEASE);
            b.deaf = false;
            pressed.iter().any(|m| matches!(m, Message::FolderTilePress { app_id, .. } if *app_id == apps[0]))
        });
        press_to(&mut b, first.expect("its first app"), (modal.x - 60.0, modal.y + modal.height + 40.0), cut);
        assert_eq!(in_grid(&b), 1, "{cut:?}");
        assert!(b.app.drag.is_none() && !b.entrance_closing());
    }
}

/// The button that opened it, from the Dock, is let go of over a tile: that
/// was not pressed here and opens nothing.
#[test]
fn a_release_of_a_press_from_elsewhere_opens_nothing() {
    let (mut b, folder) = a_bench_with_a_folder();
    let (x, y) = b.tile(folder);
    b.cursor = mouse::Cursor::Available(Point::new(x, y));
    let (sent, ..) = b.tell_all(&[Event::Mouse(mouse::Event::CursorMoved { position: Point::new(x, y) }), RELEASE]);
    assert!(sent.is_empty(), "{sent:?}");
    assert!(b.app.open_folder.is_none() && b.app.drag.is_none() && !b.entrance_closing());
}

/// Pressed, let go of and gone from the surface, all at once: it was a click.
#[test]
fn a_click_before_the_pointer_is_gone_counts() {
    let (mut b, folder) = a_bench_with_a_folder();
    let (x, y) = b.tile(folder);
    b.point(x, y);
    b.cursor = mouse::Cursor::Unavailable;
    b.tell_all(&[PRESS, RELEASE, Event::Mouse(mouse::Event::CursorLeft)]);
    assert!(b.app.open_folder.is_some() && b.app.drag.is_none());
}

/// What is behind a card is out of Tab's way, and lets go of the focus it had
/// when the card came.
#[test]
fn tab_stays_out_of_what_a_card_covers() {
    let info: fn(&mut Launchpad) = |a| a.info_app_id = Some("test.app3".into());
    let hidden: fn(&mut Launchpad) = |a| a.show_hidden_sheet = true;
    let menu: fn(&mut Launchpad) = |a| {
        let _ = a.update(Message::OpenAppContextMenu { app_id: "test.app3".into(), in_folder: None });
    };
    let behind = |sent: &[Message]| sent.iter().any(|m| matches!(m, Message::SetSort(_) | Message::ActivateChosen));
    for (what, open) in [("nothing", None), ("App Info", Some(info)), ("the hidden", Some(hidden)), ("a menu", Some(menu))] {
        for before in [0, 1, 2] {
            let mut b = Bench::new(Some("tiny-skia"));
            b.app.store.hidden = vec!["test.app3".into()];
            b.app.rebuild_pages();
            b.app.entrance = Entrance::open(false);
            b.frame(8);
            (0..before).for_each(|_| b.tab());
            if let Some(open) = open {
                open(&mut b.app);
            }
            b.deaf = true;
            // At once, with the focus where it was. With none anywhere and no
            // card it is the grid's, which opens what is chosen.
            let mut reached = (before > 0 || open.is_some()) && behind(&b.key(enter()));
            for _ in 0..8 {
                b.tab();
                reached |= behind(&b.key(enter()));
            }
            assert_eq!(reached, open.is_none(), "{what}, {before} Tabs before it");
        }
    }
}

/// The arrows go along the menu once Tab is in it, and never along the grid
/// behind a card.
#[test]
fn the_keyboard_is_the_menus_while_it_is_open() {
    use keyboard::key::Named;
    let arrows = [Named::ArrowDown, Named::ArrowRight, Named::End, Named::PageDown];
    let mut b = Bench::new(Some("tiny-skia"));
    b.settle();
    let _ = b.app.update(Message::OpenAppContextMenu { app_id: "test.app3".into(), in_folder: None });
    let (chosen, page) = (b.app.selected, b.app.pager.page());
    b.deaf = true;
    for arrow in arrows {
        b.key(keyboard::Key::Named(arrow));
    }
    assert_eq!((b.app.selected, b.app.pager.page()), (chosen, page), "behind the menu");
    if !nevoa::is_on() {
        return;
    }
    let run = |sent: &[Message]| sent.iter().find_map(|m| if let Message::RunContextAction(of) = m { Some(format!("{of:?}")) } else { None });
    let of: Vec<String> = b.app.context_menu.as_ref().expect("a menu").entries.iter().map(|e| format!("{:?}", e.action)).collect();
    b.tab();
    assert_eq!(run(&b.key(enter())), Some(of[0].clone()));
    b.key(keyboard::Key::Named(Named::ArrowDown));
    assert_eq!(run(&b.key(enter())), Some(of[1].clone()));
    assert_eq!((b.app.selected, b.app.pager.page()), (chosen, page), "with the focus in the menu");
}

/// The log's reason is that of the way out taken, and only the first one's.
#[test]
fn each_way_out_says_which_it_was() {
    let escape = || Message::Key(
        keyboard::Key::Named(keyboard::key::Named::Escape),
        keyboard::Modifiers::empty(),
        cosmic::iced::event::Status::Ignored,
    );
    for (message, why) in [
        (Message::Ipc("toggle".into()), Reason::Toggle),
        (Message::Ipc("close".into()), Reason::Asked),
        (escape(), Reason::Escape),
        (Message::Dismiss, Reason::EmptySpace),
        (Message::Pinch(10.0), Reason::Pinch),
    ] {
        let mut b = Bench::new(Some("tiny-skia"));
        b.settle();
        b.app.window_drawn = true;
        assert_eq!(b.app.closed, None);
        let _ = b.app.update(message);
        assert_eq!(b.app.closed, Some(why));
        // On its way out: what comes meanwhile is no other reason.
        let _ = b.app.update(Message::Dismiss);
        assert_eq!(b.app.closed, Some(why));
    }
    let mut b = Bench::new(Some("tiny-skia"));
    b.settle();
    let id = b.app.window.expect("a window");
    let _ = b.app.update(Message::SurfaceClosed(id));
    assert_eq!(b.app.closed, Some(Reason::Compositor));
}

/// The display it opens on is the pointer's, the one it can ask about is the
/// keyboard's: the grid is the surface's, from the first frame it is seen in.
#[test]
fn the_grid_is_made_for_the_surface_it_is_on() {
    let grid = |size: Size, scale: f32| {
        GridMetrics::compute(size.width, size.height, scale, LaunchpadConfig::default().density)
    };
    let (uhd, laptop, hd) = (Size::new(2560.0, 1440.0), Size::new(1920.0, 1200.0), Size::new(1920.0, 1080.0));
    let mut b = Bench::on(Some("tiny-skia"), uhd, 1.0);
    b.app.entrance = Entrance::moved_by_compositor();
    // Made for the big one, shown on the other.
    b.size = laptop;
    b.frame(8);
    assert_eq!(b.app.metrics, grid(laptop, 1.0));
    // What is drawn is where the grid says, and where the pointer finds it.
    let (x, y) = b.tile(8);
    b.point(x, y);
    b.click();
    assert!(b.app.open_folder.is_some(), "the folder is under its own icon");
    let _ = b.app.update(Message::CloseFolder);
    b.settle();

    // The display changes under it, with the second page open.
    b.cursor = mouse::Cursor::Unavailable;
    let _ = b.app.update(Message::StepPage(1));
    b.settle();
    for size in [hd, uhd, laptop] {
        b.size = size;
        b.frame(8);
        assert_eq!(b.app.metrics, grid(size, 1.0));
        assert_eq!(b.app.pager.page_x(1, size.width), 0.0, "the page fills the surface");
        assert_eq!(b.app.pager.visible_pages(2, size.width), [1]);
        assert!(!b.frame(8), "and stands still");
    }
}

#[test]
fn a_small_display_splits_the_pages_only_while_it_is_there() {
    let mut b = Bench::on(Some("tiny-skia"), Size::new(2560.0, 1440.0), 1.0);
    let app = |n: usize| LaunchpadItem::app(format!("test.app{n}"));
    b.app.store.pages = vec![(0..35).map(app).collect(), (35..40).map(app).collect()];
    b.app.rebuild_pages();
    let pages = b.app.store.pages.clone();
    let lengths = |b: &Bench| b.app.cached_pages.iter().map(Vec::len).collect::<Vec<_>>();
    assert_eq!(lengths(&b), [35, 5]);
    b.size = Size::new(W, H);
    b.frame(8);
    assert_eq!(lengths(&b), [24, 11, 5]);
    b.app.save_settings();
    assert_eq!(LaunchpadStore::load().pages, pages, "saved as they were arranged");
    b.size = Size::new(2560.0, 1440.0);
    b.frame(8);
    assert_eq!(b.app.store.pages, pages);
    assert_eq!(lengths(&b), [35, 5]);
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
    let _ = b.app.begin_hide(Reason::Asked);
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

    let _ = b.app.begin_hide(Reason::Asked);
    b.settle();
    assert!(b.app.window.is_none(), "gone once it faded out");
}

#[test]
fn the_compositor_moves_a_picture_at_rest() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.app.entrance = Entrance::moved_by_compositor();
    b.settle();
    assert!(!b.frame(8), "drawn at rest from the first frame");
    let _ = b.app.begin_hide(Reason::Asked);
    b.frame(8);
    assert!(!b.frame(8), "not one frame on its way out");
    assert_eq!((b.app.entrance.content(), b.app.entrance.veil(), b.app.entrance.zoom()), (1.0, 1.0, 1.0));
    assert!(b.entrance_closing() && b.app.window.is_some(), "there until the compositor says so");

    // Told after it was turned around: it stays.
    b.app.entrance.revive();
    let _ = b.app.update(Message::Hidden);
    assert!(b.app.window.is_some());

    let _ = b.app.begin_hide(Reason::Asked);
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
    // 70 frames was the bound at ω 21: as many more as the spring is slower.
    let most = (70.0 * 21.0 / crate::feel::Feel::default().page_omega).ceil() as usize;
    assert!((20..most).contains(&frames), "{frames} frames of 8 ms, at most {most}");
    assert_eq!(b.app.pager.page(), 1);
    assert_eq!(b.app.pager.page_x(1, W), 0.0);
    assert!(b.sent.is_empty(), "both pages were there from the start: {:?}", b.sent);
    assert!(!b.frame(16));
}

/// A bench of `pages` pages, on the first, its way in over.
fn a_bench_of_pages(pages: usize) -> Bench {
    let mut b = Bench::new(Some("tiny-skia"));
    let page = b.app.store.pages[1].clone();
    b.app.store.pages.resize(pages, page);
    b.app.rebuild_pages();
    b.settle();
    let id = b.app.window.expect("a window");
    let _ = b.app.update(Message::Settled(id));
    b
}

#[test]
fn the_pages_a_turn_away_are_there_before_the_turn() {
    let mut b = a_bench_of_pages(4);
    assert!(b.app.ready_pages.is_empty(), "nothing before the frame that finds it at rest");
    b.sent.clear();
    b.settle();
    assert!(matches!(b.sent.as_slice(), [Message::PagesRested]), "asked for once: {:?}", b.sent);
    assert_eq!(b.app.ready_pages, [0, 1]);

    // The slide takes one it has; the next one comes when it is over.
    let _ = b.app.update(Message::StepPage(1));
    b.sent.clear();
    for _ in 0..4 {
        assert!(b.frame(16));
        assert!(b.sent.is_empty(), "nothing to be told on the way: {:?}", b.sent);
    }
    b.settle();
    assert!(matches!(b.sent.as_slice(), [Message::PagesRested]), "{:?}", b.sent);
    assert_eq!(b.app.ready_pages, [0, 1, 2]);
    assert!(!b.frame(16), "and it is quiet again");

    // Opened again, none of it is in the way in.
    let _ = b.app.begin_hide(Reason::Asked);
    let _ = b.app.update(Message::Hidden);
    assert!(b.app.ready_pages.is_empty() && !b.app.settled);
}

/// What goes through the view, as Tab and what reads it do, and finds things
/// `width` or more to the right: past the edge of the screen.
struct PastTheEdge {
    width: f32,
    found: usize,
}

impl cosmic::iced::core::widget::Operation for PastTheEdge {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn cosmic::iced::core::widget::Operation)) {
        operate(self);
    }

    fn container(&mut self, _id: Option<&cosmic::iced::core::widget::Id>, bounds: Rectangle) {
        self.found += usize::from(bounds.x >= self.width);
    }
}

#[test]
fn a_page_got_ready_is_not_there_for_the_keyboard() {
    let mut b = a_bench_of_pages(3);
    b.settle();
    assert_eq!(b.app.ready_pages, [0, 1], "it is in the view");
    let past = |b: &mut Bench| {
        let id = b.app.window.expect("a window");
        let cache = std::mem::take(&mut b.cache);
        let mut ui = UserInterface::build(b.app.view_window(id), b.size, cache, &mut b.renderer);
        let mut look = PastTheEdge { width: b.size.width, found: 0 };
        ui.operate(&b.renderer, &mut look);
        b.cache = ui.into_cache();
        look.found
    };
    assert_eq!(past(&mut b), 0, "and nothing that goes through it gets there");
    // On the way to it, it is.
    let _ = b.app.update(Message::StepPage(1));
    b.frame(16);
    assert!(past(&mut b) > 0);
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

    fn pixels(&self) -> Size<u32> {
        Size::new((self.size.width * self.scale).round() as u32, (self.size.height * self.scale).round() as u32)
    }

    /// What the runtime clears the surface with.
    fn ground(&self) -> Color {
        self.app.style().expect("a style").background_color
    }

    fn shoot(&mut self, dir: &Path, name: &str) {
        let pixels = self.pixels();
        let mut rgba = Vec::new();
        for _ in 0..2 {
            self.draw();
            rgba = self.renderer.screenshot(pixels, self.scale, self.ground());
        }
        // Over something, as on screen.
        for pixel in rgba.chunks_exact_mut(4) {
            let rest = 255 - u32::from(pixel[3]);
            for (channel, under) in pixel.iter_mut().zip([41, 56, 77, 255]) {
                *channel = (u32::from(*channel) + under * rest / 255).min(255) as u8;
            }
        }
        ::image::save_buffer(
            dir.join(format!("{name}.png")),
            &rgba,
            pixels.width,
            pixels.height,
            ::image::ColorType::Rgba8,
        )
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
    let (x, y) = b.tile(9);
    b.point(x, y);
    let _ = b.send(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
    let _ = b.point(x + 180.0, y + 60.0);
    b.settle();
    b.shoot(&dir, "7-drag-folder");
    b.app.drag = None;
    b.settle();
    let _ = b.app.update(Message::StepPage(1));
    for n in 0..4 {
        for _ in 0..5 {
            b.frame(8);
        }
        b.shoot(&dir, &format!("8-slide-{n}"));
    }
}

/// Nanoseconds this process has kept the GPU busy, as the kernel counts them.
fn gpu_ns() -> u64 {
    let Ok(dir) = std::fs::read_dir("/proc/self/fdinfo") else { return 0 };
    let mut clients = HashMap::new();
    for fd in dir.flatten() {
        let Ok(text) = std::fs::read_to_string(fd.path()) else { continue };
        let field = |name: &str| text.lines().find_map(|l| l.strip_prefix(name)).map(str::trim);
        // As amdgpu calls it, and as i915 does.
        let engine = field("drm-engine-gfx:").or_else(|| field("drm-engine-render:"));
        if let (Some(client), Some(gfx)) = (field("drm-client-id:"), engine) {
            let ns = gfx.trim_end_matches(" ns").trim().parse::<u64>().unwrap_or(0);
            clients.insert(client.to_string(), ns);
        }
    }
    clients.values().sum()
}

/// What a frame costs the CPU and the GPU, on both of the displays this is
/// for: `cargo test --release -p lume-launchpad frame_costs -- --ignored --nocapture`.
/// The pictures are read back, which costs the same for every scene: see
/// "nothing" for how much of the last two columns that is.
#[test]
#[ignore = "measures, needs a GPU"]
fn frame_costs() {
    // Read back once, as what comes with the first frame of all is not a scene's.
    let read = |b: &mut Bench| {
        let (pixels, ground) = (b.pixels(), b.app.look.veil().ground());
        let (at, busy) = (Instant::now(), gpu_ns());
        let _ = b.renderer.screenshot(pixels, b.scale, ground);
        (at.elapsed().as_secs_f64() * 1000.0, (gpu_ns() - busy) as f64 / 1e6)
    };
    for (size, scale) in [(Size::new(2560.0, 1440.0), 1.5), (Size::new(1920.0, 1200.0), 1.0)] {
        for turn in 0..5 {
            let mut b = Bench::on(None, size, scale);
            b.fill(4);
            let px = b.pixels();
            let what = format!("{}x{} turn {turn}", px.width, px.height);
            if turn == 0 {
                println!("{} {what}, {} tiles a page", b.renderer.name(), b.app.metrics.capacity());
            }
            let shown = b.app.window.take();
            b.app.window = Some(window::Id::unique());
            cosmic::iced::core::Renderer::reset(&mut b.renderer, Rectangle::with_size(size));
            read(&mut b);
            b.app.window = shown;
            b.app.entrance = Entrance::moved_by_compositor();

            // Every frame of a scene: the view with its layout and drawing, then
            // encoding, uploading and reading back, and the GPU's own time.
            let scene = |b: &mut Bench, name: &str, frames: usize, step: &mut dyn FnMut(&mut Bench, usize)| {
                let mut all: Vec<[f64; 3]> = (0..frames)
                    .map(|n| {
                        let at = Instant::now();
                        step(b, n);
                        let ui = at.elapsed().as_secs_f64() * 1000.0;
                        let (shot, gpu) = read(b);
                        [ui, shot, gpu]
                    })
                    .collect();
                let first = all.remove(0);
                let mid = |k: usize| {
                    let mut of: Vec<f64> = all.iter().map(|f| f[k]).collect();
                    of.sort_by(f64::total_cmp);
                    of.get(of.len() / 2).copied().unwrap_or(0.0)
                };
                println!(
                    "COST {what} {name} | first: view {:.2} encode {:.2} gpu {:.2} | then: view {:.2} encode {:.2} gpu {:.2}",
                    first[0], first[1], first[2], mid(0), mid(1), mid(2),
                );
            };
            scene(&mut b, "open", 6, &mut |b, _| {
                b.frame(16);
            });
            b.rest();
            read(&mut b);
            for page in 1..4 {
                let _ = b.app.update(Message::StepPage(1));
                scene(&mut b, &format!("slide-{page}"), 20, &mut |b, _| {
                    b.frame(16);
                });
                b.rest();
                read(&mut b);
            }
            let (x, y) = b.tile(12);
            b.point(x, y);
            scene(&mut b, "hover", 12, &mut |b, _| {
                b.frame(16);
            });
            b.rest();
            scene(&mut b, "type", 6, &mut |b, n| {
                let _ = b.app.update(Message::SearchInput("photos"[..n + 1].to_string()));
                b.frame(16);
            });
        }
    }
}

/// What the veil alone costs, each way of drawing it: many in one frame, so
/// that the read back does not count.
#[test]
#[ignore = "measures, needs a GPU"]
fn veil_costs() {
    use cosmic::iced::core::{Layout, Renderer as _, Widget, layout::Node, widget::Tree};
    for (size, scale) in [(Size::new(2560.0, 1440.0), 1.5), (Size::new(1920.0, 1200.0), 1.0)] {
        let mut b = Bench::on(None, size, scale);
        println!("{} {}x{} @ {scale}", b.renderer.name(), size.width, size.height);
        let bounds = Rectangle::with_size(size);
        let paint = b.app.look.veil();
        let pixels = b.pixels();
        let style = Style { icon_color: Color::WHITE, text_color: Color::WHITE, scale_factor: scale as f64 };
        for (name, kind) in [("clear", 0), ("ground", 1), ("mesh", 2), ("gradient", 3), ("solid", 4), ("pass", 5)] {
            for times in [1, 9] {
                let mut spent = 0;
                for n in 0..24 {
                    let busy = gpu_ns();
                    b.renderer.reset(bounds);
                    let node = Node::new(size);
                    for _ in 0..times {
                        b.renderer.start_layer(bounds);
                        match kind {
                            2 | 3 => Veil::new(paint, kind == 2).draw(
                                &Tree::empty(),
                                &mut b.renderer,
                                &cosmic::theme::active(),
                                &style,
                                Layout::new(&node),
                                mouse::Cursor::Unavailable,
                                &bounds,
                            ),
                            4 => b.renderer.fill_quad(
                                cosmic::iced::core::renderer::Quad { bounds, ..Default::default() },
                                Background::Color(paint.middle),
                            ),
                            5 => {
                                let dot = Rectangle::with_size(Size::new(2.0, 2.0 + n as f32));
                                let small = Node::new(dot.size());
                                Veil::new(paint, true).draw(
                                    &Tree::empty(),
                                    &mut b.renderer,
                                    &cosmic::theme::active(),
                                    &style,
                                    Layout::new(&small),
                                    mouse::Cursor::Unavailable,
                                    &bounds,
                                );
                            }
                            _ => {}
                        }
                        b.renderer.end_layer();
                    }
                    let ground = if kind == 0 { Color::TRANSPARENT } else { paint.ground() };
                    let _ = b.renderer.screenshot(pixels, scale, ground);
                    if n >= 4 {
                        spent += gpu_ns() - busy;
                    }
                }
                println!("{name:>9} x{times}: gpu {:6.2} ms", spent as f64 / 20e6);
            }
        }
    }
}

/// What the launcher is told was opened, as the app tells it.
fn told_opened(told: &mut tokio::sync::mpsc::UnboundedReceiver<String>) -> Vec<String> {
    std::iter::from_fn(|| told.try_recv().ok())
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(&line).ok())
        .filter(|said| said["op"] == "opened")
        .filter_map(|said| said["key"].as_str().map(str::to_string))
        .collect()
}

#[test]
fn enter_opens_what_the_arrows_chose_however_late_the_launcher_answers() {
    for case in 0..20usize {
        let mut b = Bench::new(Some("tiny-skia"));
        b.fill(4);
        let (say, mut told) = tokio::sync::mpsc::unbounded_channel();
        b.app.backend = Some(crate::backend::BackendTx(say));
        b.settle();
        b.tab();
        let _ = b.app.update(Message::SearchInput("photos".into()));
        // The caret blinks from here on: it never goes quiet.
        b.frame(16);
        let found = b.app.search_rows.clone();
        assert!(found.len() > 8, "enough to go through: {}", found.len());

        // One to seven steps on, by either arrow.
        let arrow = if case % 4 == 3 { keyboard::key::Named::ArrowDown } else { keyboard::key::Named::ArrowRight };
        for _ in 0..=case % 7 {
            b.key(keyboard::Key::Named(arrow));
        }
        let chosen = b.app.search_rows[b.app.search_selected].app_id().to_string();
        assert!(b.app.search_selected > 0, "case {case}: the arrows went on");

        // The answer: the same apps by how much they are used, not by name.
        let mut rows = found;
        rows.rotate_left(case % 5 + 1);
        if case % 2 == 1 {
            rows.reverse();
        }
        let answer = crate::backend::Response {
            id: b.app.search_req_id,
            event: None,
            q: "photos".into(),
            rows,
            ms: 0.0,
        };
        let _ = b.app.update(Message::AppsLoaded(std::sync::Arc::new(answer)));
        b.frame(16);
        b.key(enter());
        assert_eq!(told_opened(&mut told), [chosen], "case {case}");
    }
}

#[test]
fn without_the_arrows_enter_opens_the_launcher_s_first() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.fill(2);
    let (say, mut told) = tokio::sync::mpsc::unbounded_channel();
    b.app.backend = Some(crate::backend::BackendTx(say));
    b.settle();
    b.tab();
    let _ = b.app.update(Message::SearchInput("photos".into()));
    let mut rows = b.app.search_rows.clone();
    rows.reverse();
    let first = rows[0].app_id().to_string();
    let answer = crate::backend::Response { id: b.app.search_req_id, event: None, q: "photos".into(), rows, ms: 0.0 };
    let _ = b.app.update(Message::AppsLoaded(std::sync::Arc::new(answer)));
    b.key(enter());
    assert_eq!(told_opened(&mut told), [first]);
}

/// The picture as it is, to compare one with another.
fn picture(b: &mut Bench) -> Vec<u8> {
    let (pixels, ground) = (b.pixels(), b.ground());
    b.renderer.screenshot(pixels, b.scale, ground)
}

#[test]
fn a_page_changed_while_it_was_ready_comes_as_it_is_now() {
    type Change = fn(&mut Launchpad);
    let changes: [(&str, Change); 4] = [
        ("an app gone", |app| drop(app.store.pages[1].remove(3))),
        ("an app come", |app| {
            let one = app.store.pages[0].pop().expect("a full page");
            app.store.pages[1].pop();
            app.store.pages[1].insert(0, one);
        }),
        ("two in another order", |app| app.store.pages[1].swap(2, 9)),
        ("a folder made of two", |app| {
            let ids = vec!["test.app40".to_string(), "test.app41".to_string()];
            app.store.pages[1].drain(5..7);
            app.store.pages[1].insert(5, LaunchpadItem::folder("f9", "Made now", ids));
        }),
    ];
    for (name, change) in changes {
        let shown = |ready: bool| {
            let mut b = Bench::new(Some("tiny-skia"));
            b.fill(3);
            b.settle();
            if ready {
                b.rest();
                assert_eq!(b.app.ready_pages, [0, 1]);
            }
            change(&mut b.app);
            b.app.rebuild_pages();
            b.settle();
            let _ = b.app.update(Message::StepPage(1));
            b.settle();
            picture(&mut b)
        };
        assert!(shown(true) == shown(false), "{name}: not what a page never got ready shows");
    }
}

#[test]
fn pages_that_are_no_more_are_not_kept_ready() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.fill(4);
    b.rest();
    let _ = b.app.update(Message::GoToPage(3));
    b.settle();
    assert_eq!(b.app.ready_pages.last(), Some(&3));
    b.app.store.pages.truncate(1);
    b.app.all_apps.truncate(b.app.metrics.capacity());
    b.app.by_id = b.app.all_apps.iter().map(|a| (a.app_id().to_string(), a.clone())).collect();
    b.app.rebuild_pages();
    let (count, stride) = (b.app.cached_pages.len(), b.app.page_stride());
    b.app.pager.clamp_to(count, stride);
    b.settle();
    assert!(b.app.pager.page() < count);
    assert!(!b.frame(16), "and it is quiet");
}

#[test]
fn at_rest_nothing_is_drawn_and_a_late_word_of_a_closed_window_does_nothing() {
    let mut b = Bench::new(Some("tiny-skia"));
    b.fill(3);
    b.rest();
    for _ in 0..20 {
        assert!(!b.frame(16), "no frame is asked for at rest");
    }
    // Closed and opened again before the timer of the first way in is over.
    let old = b.app.window.expect("a window");
    let _ = b.app.begin_hide(Reason::Asked);
    let _ = b.app.update(Message::Hidden);
    let _ = b.app.update(Message::Settled(old));
    assert!(!b.app.settled);
    let _ = b.app.show();
    let _ = b.app.update(Message::Settled(old));
    assert!(!b.app.settled && b.app.ready_pages.is_empty(), "that was another way in");
}

/// What `task` tells the app within a second and a half.
fn told_by(task: Task<Message>) -> Vec<Message> {
    use cosmic::iced::futures::StreamExt;
    use cosmic::iced::runtime::{Action, task::into_stream};
    let Some(mut said) = into_stream(task) else { return Vec::new() };
    let clock = tokio::runtime::Builder::new_current_thread().enable_time().build().expect("a clock");
    clock.block_on(async {
        let mut all = Vec::new();
        let _ = tokio::time::timeout(Duration::from_millis(1500), async {
            while let Some(action) = said.next().await {
                if let Action::Output(cosmic::Action::App(message)) = action {
                    all.push(message);
                }
            }
        })
        .await;
        all
    })
}

#[test]
fn one_that_turns_around_before_it_had_settled_settles_as_well() {
    let settled = |task, id| told_by(task).iter().filter(|m| matches!(m, Message::Settled(of) if *of == id)).count();
    let mut b = Bench::new(Some("tiny-skia"));
    b.fill(3);
    b.frame(16);
    let id = b.app.window.expect("a window");
    assert!(b.app.window_drawn && !b.app.settled);

    // Closed on its way in: what the timer says meanwhile is not heard.
    let _ = b.app.begin_hide(Reason::Asked);
    let _ = b.app.update(Message::Settled(id));
    assert!(!b.app.settled);
    let back = b.app.show();
    assert_eq!(b.app.window, Some(id), "the same one, turned around");
    assert_eq!(settled(back, id), 1, "it will be told again");
    let _ = b.app.update(Message::Settled(id));
    b.settle();
    assert_eq!(b.app.ready_pages, [0, 1]);

    // Turned around once it had, it has all of it still.
    let _ = b.app.begin_hide(Reason::Asked);
    let back = b.app.show();
    assert_eq!(settled(back, id), 0);
    assert!(b.app.settled);
}
