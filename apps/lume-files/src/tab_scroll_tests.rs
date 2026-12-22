// SPDX-License-Identifier: GPL-3.0-only
//! Every tab scrolls, and is where it was left: the real app without a
//! window, with what it asks of its widgets done as iced's loop does.

use cosmic::Application;
use cosmic::iced::advanced::widget::{Id, Operation, operation};
use cosmic::iced::core::renderer::Headless;
use cosmic::iced::core::{clipboard, mouse, window as core_window};
use cosmic::iced::keyboard::key::Named;
use cosmic::iced::runtime::Action;
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Event, Point, Rectangle, Size, Vector};

use super::*;

const SIZE: Size = Size::new(1000.0, 700.0);

/// Where the scrolled widget that holds the items is.
#[derive(Default)]
struct Reader {
    last: f32,
    items: Option<f32>,
}

impl Operation for Reader {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
        operate(self);
    }

    fn scrollable(&mut self, _: Option<&Id>, _: Rectangle, _: Rectangle, at: Vector, _: &mut dyn operation::Scrollable) {
        self.last = at.y;
    }

    fn text(&mut self, _: Option<&Id>, _: Rectangle, text: &str) {
        if text.starts_with("Item ") {
            self.items.get_or_insert(self.last);
        }
    }
}

struct Sim {
    app: App,
    cache: Cache,
    renderer: cosmic::Renderer,
    _tokio: tokio::runtime::Runtime,
    _turn: std::sync::MutexGuard<'static, ()>,
}

impl Sim {
    fn new() -> Self {
        let turn = icons::PACE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = args_tests::make_test_app();
        (app.window_w, app.window_h) = (SIZE.width, SIZE.height);
        app.core.set_main_window_id(Some(window::Id::unique()));
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        Self {
            app,
            cache: Cache::default(),
            renderer: cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer"),
            _tokio: tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap(),
            _turn: turn,
        }
    }

    /// The tab's folder is read: `n` items, the first one chosen.
    fn read(&mut self, view: View, n: usize) {
        let item = |i: usize| {
            let name = format!("Item {i:04}.txt");
            tab::tests::fake_item(&format!("/tmp/{name}"), &name, false, 1, "text/plain")
        };
        let tab = self.app.tab_mut();
        let scan = tab::Scan {
            tab: tab.id,
            scan_gen: tab.scan_gen,
            items: (0..n).map(item).collect(),
            modified: vec![String::new(); n],
            modified_full: vec![String::new(); n],
            free: None,
        };
        tab.view = view;
        tab.scanned(scan, viewprefs::Columns::default());
        tab.click(0, false, false);
        self.frames();
    }

    fn operate(&mut self, operation: &mut dyn Operation) {
        let mut ui =
            UserInterface::build(Application::view(&self.app), SIZE, std::mem::take(&mut self.cache), &mut self.renderer);
        ui.operate(&self.renderer, operation);
        self.cache = ui.into_cache();
    }

    fn done(&mut self, task: Task<Message>) {
        use cosmic::iced::futures::StreamExt as _;
        let Some(mut stream) = cosmic::iced::runtime::task::into_stream(task) else { return };
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            let next = {
                let _in = self._tokio.enter();
                stream.poll_next_unpin(&mut cx)
            };
            let std::task::Poll::Ready(Some(action)) = next else { break };
            if let Action::Widget(mut operation) = action {
                self.operate(operation.as_mut());
            }
        }
    }

    fn send(&mut self, message: Message) {
        let task = {
            let _in = self._tokio.enter();
            Application::update(&mut self.app, message)
        };
        self.done(task);
    }

    fn frames(&mut self) {
        for _ in 0..3 {
            let mut messages = Vec::new();
            let mut ui =
                UserInterface::build(Application::view(&self.app), SIZE, std::mem::take(&mut self.cache), &mut self.renderer);
            let event = Event::Window(core_window::Event::RedrawRequested(Instant::now()));
            let cursor = mouse::Cursor::Available(Point::new(500.0, 400.0));
            let _ = ui.update(&[event], cursor, &mut self.renderer, &mut clipboard::Null, &mut messages);
            self.cache = ui.into_cache();
            for message in messages {
                self.send(message);
            }
        }
    }

    fn key(&mut self, key: Named) -> f32 {
        self.send(Message::Key(Modifiers::empty(), Key::Named(key)));
        self.at()
    }

    /// Where the listing is, once it is drawn; the app knows it too.
    fn at(&mut self) -> f32 {
        self.frames();
        let mut reader = Reader::default();
        self.operate(&mut reader);
        let at = reader.items.expect("the listing");
        let app = self.app.tab().scroll_y;
        assert!((at - app).abs() < 1.0, "tab {} is at {at}, the app thinks at {app}", self.app.tab().id);
        at
    }

    fn open(&mut self, view: View, n: usize) {
        let task = {
            let _in = self._tokio.enter();
            self.app.new_tab(Location::Path("/tmp".into()), Vec::new())
        };
        self.done(task);
        self.read(view, n);
    }
}

fn sim(view: View) -> Sim {
    let mut sim = Sim::new();
    sim.read(view, 3000);
    sim
}

#[test]
fn the_keys_scroll_every_tab() {
    for view in [View::List, View::Grid] {
        let mut sim = sim(view);
        for tab in 0..3 {
            if tab > 0 {
                sim.open(view, 2000);
            }
            assert!(sim.key(Named::End) > 5000.0, "{view:?}, tab {tab}: End");
            assert!(sim.key(Named::Home) < 60.0, "{view:?}, tab {tab}: Home");
            for _ in 0..60 {
                sim.key(Named::ArrowDown);
            }
            assert!(sim.at() > 500.0, "{view:?}, tab {tab}: the arrows went to {}", sim.at());
        }
    }
}

#[test]
fn a_tab_is_where_it_was_left() {
    for view in [View::List, View::Grid] {
        let mut sim = sim(view);
        let first = sim.key(Named::End);
        sim.open(view, 2000);
        assert_eq!(sim.at(), 0.0, "{view:?}: a new tab");
        for _ in 0..60 {
            sim.key(Named::ArrowDown);
        }
        let second = sim.at();
        assert!(second > 500.0 && second < first);
        for (tab, at) in [(0, first), (1, second), (0, first), (1, second)] {
            sim.send(Message::TabActivate(tab));
            assert_eq!(sim.at(), at, "{view:?}: tab {tab}");
        }
        // The one it is on is closed: the other is where it was.
        sim.send(Message::TabClose(1));
        assert_eq!(sim.at(), first, "{view:?}: after the other closed");
    }
}

#[test]
fn another_folder_starts_at_the_top_in_every_tab() {
    for view in [View::List, View::Grid] {
        let mut sim = sim(view);
        for tab in 0..2 {
            if tab > 0 {
                sim.open(view, 2000);
            }
            assert!(sim.key(Named::End) > 5000.0, "{view:?}, tab {tab}: End");
            sim.send(Message::Go(Location::Path("/tmp/elsewhere".into())));
            sim.read(view, 2500);
            assert_eq!(sim.at(), 0.0, "{view:?}, tab {tab}");
        }
    }
}

/// A search in a tab that is not shown leaves the one that is where it was.
#[test]
fn a_search_in_another_tab_does_not_scroll_this_one() {
    let mut sim = sim(View::List);
    sim.send(Message::SearchInput("item".into()));
    let (tab, typed) = (sim.app.tab().id, sim.app.tab().search.as_ref().unwrap().debounce_gen);
    sim.open(View::List, 2000);
    let at = sim.key(Named::End);
    assert!(at > 5000.0);
    // What was typed there is looked for now, and again with the hidden files.
    sim.send(Message::SearchDebounced(tab, typed));
    assert!(sim.app.tabs[0].showing_search());
    assert_eq!(sim.at(), at);
    sim.send(Message::ToggleHidden);
    assert_eq!(sim.at(), at);
}
