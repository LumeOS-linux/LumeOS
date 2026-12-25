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
    now: Instant,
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
            now: Instant::now(),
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

    fn event(&mut self, event: Event) {
        self.event_read(event, None);
    }

    /// `read` looks at the widgets once they have the event.
    fn event_read(&mut self, event: Event, read: Option<&mut Reader>) {
        self.event_at(event, Point::new(500.0, 400.0), read);
    }

    fn point(&mut self, at: Point) {
        self.event_at(Event::Mouse(mouse::Event::CursorMoved { position: at }), at, None);
    }

    fn event_at(&mut self, event: Event, at: Point, read: Option<&mut Reader>) {
        let mut messages = Vec::new();
        let mut ui =
            UserInterface::build(Application::view(&self.app), SIZE, std::mem::take(&mut self.cache), &mut self.renderer);
        let cursor = mouse::Cursor::Available(at);
        let _ = ui.update(&[event], cursor, &mut self.renderer, &mut clipboard::Null, &mut messages);
        if let Some(read) = read {
            ui.operate(&self.renderer, read);
        }
        self.cache = ui.into_cache();
        for message in messages {
            self.send(message);
        }
    }

    fn frame(&mut self, after: Duration) {
        self.now += after;
        self.event(Event::Window(core_window::Event::RedrawRequested(self.now)));
    }

    /// Long enough for what scrolled to rest, and the app to be told.
    fn frames(&mut self) {
        self.now = self.now.max(Instant::now());
        for _ in 0..3 {
            self.frame(Duration::from_millis(70));
        }
    }

    /// Two fingers on the touchpad: where the listing glides to. It is there,
    /// and the app was not told yet.
    fn swipe(&mut self, down: f32) -> f32 {
        let delta = mouse::ScrollDelta::Pixels { x: 0.0, y: -down };
        self.event(Event::Mouse(mouse::Event::WheelScrolled { delta }));
        self.now = self.now.max(Instant::now());
        let (mut was, mut still) = (f32::NAN, 0);
        // The end of the glide goes a pixel in some frames. No longer than it
        // takes: the app is told soon after.
        while still < 4 {
            self.now += Duration::from_millis(16);
            let mut reader = Reader::default();
            self.event_read(Event::Window(core_window::Event::RedrawRequested(self.now)), Some(&mut reader));
            let at = reader.items.expect("the listing");
            still = if at == was { still + 1 } else { 0 };
            was = at;
        }
        was
    }

    fn key(&mut self, key: Named) -> f32 {
        self.send(Message::Key(Modifiers::empty(), Key::Named(key)));
        self.at()
    }

    /// A key pressed `times` over, each one drawn: where the listing gets to.
    fn keys(&mut self, key: Named, times: usize) -> f32 {
        for _ in 0..times {
            self.send(Message::Key(Modifiers::empty(), Key::Named(key)));
            self.now = self.now.max(Instant::now());
            self.frame(Duration::from_millis(70));
        }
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
    sim.read(view, 600);
    sim
}

#[test]
fn the_keys_scroll_every_tab() {
    for view in [View::List, View::Grid] {
        let mut sim = sim(view);
        for tab in 0..3 {
            if tab > 0 {
                sim.open(view, 400);
            }
            assert!(sim.key(Named::End) > 5000.0, "{view:?}, tab {tab}: End");
            assert!(sim.key(Named::Home) < 60.0, "{view:?}, tab {tab}: Home");
            let at = sim.keys(Named::ArrowDown, 30);
            assert!(at > 300.0, "{view:?}, tab {tab}: the arrows went to {at}");
        }
    }
}

/// Also back in a tab that was open already, as often as one likes.
#[test]
fn the_keys_scroll_a_tab_come_back_to() {
    for view in [View::List, View::Grid] {
        let mut sim = sim(view);
        sim.open(view, 400);
        for tab in [0, 1, 0, 1] {
            sim.send(Message::TabActivate(tab));
            assert!(sim.key(Named::End) > 5000.0, "{view:?}, back in tab {tab}: End");
            assert!(sim.key(Named::Home) < 60.0, "{view:?}, back in tab {tab}: Home");
        }
    }
}

#[test]
fn a_tab_is_where_it_was_left() {
    for view in [View::List, View::Grid] {
        let mut sim = sim(view);
        let first = sim.key(Named::End);
        sim.open(view, 400);
        assert_eq!(sim.at(), 0.0, "{view:?}: a new tab");
        let second = sim.keys(Named::ArrowDown, 30);
        assert!(second > 300.0 && second < first);
        for (tab, at) in [(0, first), (1, second), (0, first), (1, second)] {
            sim.send(Message::TabActivate(tab));
            assert_eq!(sim.at(), at, "{view:?}: tab {tab}");
        }
        // The one it is on is closed: the other is where it was.
        sim.send(Message::TabClose(1));
        assert_eq!(sim.at(), first, "{view:?}: after the other closed");
    }
}

/// The app is told where a listing is once it rests. The tab is left before.
#[test]
fn a_tab_left_while_it_scrolls_is_where_it_was() {
    for view in [View::List, View::Grid] {
        for drawn in [true, false] {
            let mut sim = sim(view);
            sim.open(view, 400);
            sim.send(Message::TabActivate(0));
            sim.frames();
            let at = sim.swipe(900.0);
            assert!(at > 300.0, "{view:?}: at {at}");
            assert_eq!(sim.app.tab().scroll_y, 0.0, "it was told");
            sim.send(Message::TabActivate(1));
            if drawn {
                assert_eq!(sim.at(), 0.0, "{view:?}: the other tab");
            }
            sim.send(Message::TabActivate(0));
            assert_eq!(sim.at(), at, "{view:?}, the other one drawn: {drawn}");

            // Another tab closes, and then the one that scrolls.
            let further = sim.swipe(500.0);
            assert!(further > at);
            sim.send(Message::TabClose(1));
            assert_eq!(sim.at(), further, "{view:?}: another one closed");
            sim.open(view, 400);
            sim.swipe(700.0);
            sim.send(Message::TabClose(1));
            assert_eq!(sim.at(), further, "{view:?}: back from the one closed");
        }
    }
}

/// A folder opened while the last one scrolls starts at the top, though the
/// tab is left at once.
#[test]
fn a_folder_opened_while_it_scrolls_starts_at_the_top() {
    let mut sim = sim(View::List);
    sim.open(View::List, 400);
    assert!(sim.swipe(900.0) > 300.0);
    assert_eq!(sim.app.tab().scroll_y, 0.0, "it was told");
    sim.send(Message::Go(Location::Path("/tmp/elsewhere".into())));
    sim.send(Message::TabActivate(0));
    sim.send(Message::TabActivate(1));
    sim.read(View::List, 500);
    assert_eq!(sim.at(), 0.0);
}

#[test]
fn another_folder_starts_at_the_top_in_every_tab() {
    for view in [View::List, View::Grid] {
        let mut sim = sim(view);
        for tab in 0..2 {
            if tab > 0 {
                sim.open(view, 400);
            }
            assert!(sim.key(Named::End) > 5000.0, "{view:?}, tab {tab}: End");
            sim.send(Message::Go(Location::Path("/tmp/elsewhere".into())));
            sim.read(view, 500);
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
    sim.open(View::List, 400);
    let at = sim.key(Named::End);
    assert!(at > 5000.0);
    // What was typed there is looked for now, and again with the hidden files.
    sim.send(Message::SearchDebounced(tab, typed));
    assert!(sim.app.tabs[0].showing_search());
    assert_eq!(sim.at(), at);
    sim.send(Message::ToggleHidden);
    assert_eq!(sim.at(), at);
}

/// The item the keys go to is in sight: under the toolbar and over the end of
/// the pane, and over what says what is selected there.
#[test]
fn the_item_chosen_is_in_sight() {
    for view in [View::List, View::Grid] {
        let mut sim = sim(view);
        let mut keys = vec![Named::End, Named::Home];
        keys.extend([Named::ArrowDown; 30]);
        keys.extend([Named::ArrowUp; 25]);
        for (k, key) in keys.into_iter().enumerate() {
            let at = sim.key(key);
            let app = &sim.app;
            let (tab, eff, w) = (app.tab(), app.effective_layout(), app.content_w());
            let cursor = tab.cursor.unwrap();
            let row = match view {
                View::List => cursor,
                View::Grid => cursor / view::grid_columns(&eff, w),
            };
            let (inset, rows) = (view::rows_inset(view, app.header_h()), view::rows(tab, &eff, w));
            let (top, end) = (rows.top(row) - at, inset + rows.top(row + 1) - at);
            assert!(top >= -0.5 + if row == 0 { 0.0 } else { view::melts() }, "{view:?}, key {k}: the row melts at {top}");
            assert!(!look::nevoa() || row > 0 || at == 0.0, "{view:?}, key {k}: the first row, and the folder is not at its top but at {at}");
            assert!(top >= -0.5 && end + view::selection_clear() <= tab.viewport_h + 0.5, "{view:?}, key {k}: the row is at {top}..{end}");
        }
    }
}

/// A folder of photos, none of them asked for before.
fn photos(view: View, names: impl Iterator<Item = String>) -> Sim {
    let mut sim = Sim::new();
    sim.read(view, 1);
    static FOLDERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let folder = FOLDERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let metadata = std::fs::metadata(std::env::current_exe().unwrap()).unwrap();
    let items: Vec<_> = names
        .map(|name| {
            let name = format!("{name}.png");
            let mut item = tab::tests::fake_item(&format!("/tmp/{folder}/{name}"), &name, false, 1, "image/png");
            item.metadata = cosmic_files::item::ItemMetadata::Path { metadata: metadata.clone(), children_opt: None };
            item
        })
        .collect();
    let n = items.len();
    let tab = sim.app.tab_mut();
    let scan = tab::Scan {
        tab: tab.id,
        scan_gen: tab.scan_gen,
        items,
        modified: vec![String::new(); n],
        modified_full: vec![String::new(); n],
        free: None,
    };
    tab.scanned(scan, viewprefs::Columns::default());
    sim
}

fn asked(sim: &Sim, pos: usize) -> bool {
    let tab = sim.app.tab();
    tab.thumbs_requested.contains(&tab.path_at(pos).unwrap())
}

/// Wherever the keys or a rubber band at the edge go, the thumbnails there
/// are asked for.
#[test]
fn the_keys_and_the_rubber_band_ask_for_the_thumbnails_they_get_to() {
    let open = |view| {
        let mut sim = photos(view, (0..600).map(|i| format!("Item {i:04}")));
        sim.app.tab_mut().click(0, false, false);
        sim.frames();
        // As the app does once a folder is read.
        let task = sim.app.request_thumbs();
        drop(task);
        assert!(asked(&sim, 0) && !asked(&sim, 599), "{view:?}");
        sim
    };
    for view in [View::List, View::Grid] {
        {
            let mut sim = open(view);
            sim.key(Named::End);
            assert!(asked(&sim, 599) && !asked(&sim, 300), "{view:?}: End");
        }
        {
            let mut sim = open(view);
            let far = (0..600).find(|&pos| !asked(&sim, pos)).unwrap();
            while sim.app.tab().cursor.unwrap() < far {
                sim.keys(Named::ArrowDown, 5);
            }
            assert!(asked(&sim, far), "{view:?}: the arrows");
        }
        {
            let mut sim = open(view);
            let rect = Rectangle::new(Point::new(300.0, 100.0), Size::new(100.0, 100.0));
            sim.send(Message::MarqueeStart(rect));
            sim.send(Message::MarqueeAutoScroll(1.0e6, rect));
            assert!(asked(&sim, 599), "{view:?}: a rubber band");
            let at = sim.at();
            sim.done(view::scroll_task(1.0e6));
            let end = sim.at();
            assert!((end - at).abs() < 1.0, "{view:?}: a rubber band ends at {at} of {end}");
        }
    }
}

/// The thumbnails asked for are of the items around the viewport, whatever
/// groups are before them.
#[test]
fn a_grouped_grid_asks_for_the_thumbnails_in_sight() {
    let mut sim = photos(View::Grid, ('A'..='Z').map(String::from));
    sim.app.tab_mut().set_group(groups::GroupBy::Name);
    let (eff, w) = (sim.app.effective_layout(), sim.app.content_w());
    let _ = thumbs::request_visible(sim.app.tab_mut(), &eff, w, 700.0, 1.0);
    assert!(asked(&sim, 0) && asked(&sim, 3) && !asked(&sim, 25));
    sim.app.tab_mut().scroll_y = view::rows(sim.app.tab(), &eff, w).height() - 700.0;
    let _ = thumbs::request_visible(sim.app.tab_mut(), &eff, w, 700.0, 1.0);
    assert!(asked(&sim, 25) && asked(&sim, 22) && !asked(&sim, 11));
}

/// A suggestion of Go to Folder is lit while the pointer is on it, no longer:
/// Enter goes where the text says.
#[test]
fn a_suggestion_the_pointer_left_is_not_lit() {
    if !look::nevoa() {
        return;
    }
    let mut sim = sim(View::List);
    let cwd = std::path::Path::new("/srv");
    let mut edit = pathbar::PathEdit::new(String::new());
    let (request, dir) = edit.input("/srv/a".into(), cwd).expect("the folder is asked for");
    edit.listed(request, dir, vec!["alpha".into(), "area".into()], cwd);
    sim.app.path_edit = Some(edit);
    let pointed = |sim: &Sim| sim.app.path_edit.as_ref().expect("the field").pointed;
    let mut seen = Vec::new();
    for y in (0..400).step_by(4) {
        sim.point(Point::new(500.0, y as f32));
        if seen.last() != Some(&pointed(&sim)) {
            seen.push(pointed(&sim));
        }
    }
    assert_eq!(seen, [None, Some(0), Some(1), None]);
    // What the arrows picked stays picked, wherever the pointer goes.
    sim.app.path_edit.as_mut().expect("the field").step(true);
    for y in (0..400).step_by(4) {
        sim.point(Point::new(500.0, y as f32));
        assert_eq!(sim.app.path_edit.as_ref().expect("the field").selected, Some(0), "at {y}");
    }
}

/// The field a name is written in has the room its letters ask for, inside
/// the item, and the items under it are where the pointer finds them.
#[test]
fn a_name_is_written_without_a_cut() {
    struct Field(Option<f32>);
    impl Operation for Field {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
            operate(self);
        }

        fn text_input(&mut self, _: Option<&Id>, bounds: Rectangle, _: &mut dyn operation::TextInput) {
            self.0 = Some(bounds.height);
        }
    }
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new();
        sim.read(view, 40);
        for pos in [0, 7, 39] {
            let from = sim.app.tab().path_at(pos).unwrap();
            let field = tab::Rename { from, text: "gjpqyç".into(), id: widget::Id::unique(), opened: sim.now };
            sim.app.tab_mut().rename = Some(field);
            let mut seen = Field(None);
            sim.operate(&mut seen);
            let ring = if look::nevoa() { 0.0 } else { 2.0 };
            let (is, asks) = (seen.0.expect("the field"), view::rename_h() - ring);
            assert!(is >= asks - 1.0, "{view:?}, item {pos}: {is} px, it asks for {asks}");
            sim.app.tab_mut().rename = None;
        }
    }
}

/// Back and forward are in the corner, by the window's menu, however wide the
/// window is, whether there is where to go and whatever is open; the title is
/// over the names.
#[test]
fn back_and_forward_never_move() {
    #[derive(Default)]
    struct Bar(Vec<(String, Rectangle)>);
    impl Operation for Bar {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
            operate(self);
        }

        fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
            if bounds.y < look::bar_h() {
                self.0.push((text.to_string(), bounds));
            }
        }
    }
    if !look::nevoa() {
        return;
    }
    for (w, title) in [(640.0, "Home"), (1000.0, "Home"), (1000.0, "A folder of a name so long that it does not fit in the bar"), (1900.0, "Home")] {
        let mut sim = sim(View::List);
        for history in [false, true] {
            sim.app.window_w = w;
            sim.app.tab_mut().title = title.into();
            if history {
                sim.send(Message::Go(Location::Path("/tmp/elsewhere".into())));
                sim.app.tab_mut().title = title.into();
            }
            let size = Size::new(w, SIZE.height);
            let mut bar = Bar::default();
            let mut ui = UserInterface::build(Application::view(&sim.app), size, std::mem::take(&mut sim.cache), &mut sim.renderer);
            ui.operate(&sim.renderer, &mut bar);
            sim.cache = ui.into_cache();
            // From left to right: whatever letter the symbols have here.
            bar.0.sort_by(|a, b| a.1.x.total_cmp(&b.1.x));
            let [first, back, forward, name, ..] = &bar.0[..] else { panic!("{w}: {:?}", bar.0) };
            let page = sim.app.content_x();
            assert!(first.0 == "Favorites" && (first.1.x - 16.0).abs() < 1.0, "{w}: over the places is {first:?}");
            assert!((first.1.center_y() - name.1.center_y()).abs() < 1.0, "{w}: {first:?} is not on the line of {name:?}");
            assert!((back.1.center_x() - page - 26.0).abs() < 1.0, "{w}: back is at {back:?}");
            assert!((forward.1.center_x() - page - 58.0).abs() < 1.0, "{w}: forward is at {forward:?}");
            let starts = page + 79.0;
            assert!(name.0 == title && (name.1.x - starts).abs() < 1.0, "{w}: {name:?} is not at {starts}");

            // An arrow does what it did, all over it; with nowhere to go it
            // does nothing, nor is it the bar, which drags the window and,
            // pressed twice, maximizes it.
            let y = look::bar_h() / 2.0;
            let mut press = |x: f32, then: f32| {
                let (at, then) = (Point::new(x, y), Point::new(then, y));
                let mut said = Vec::new();
                let [down, up] = [mouse::Event::ButtonPressed, mouse::Event::ButtonReleased].map(|e| e(mouse::Button::Left));
                let to = |position| mouse::Event::CursorMoved { position };
                for (event, at) in [(to(at), at), (down, at), (to(then), then), (up, then), (down, then), (up, then)] {
                    let mut ui =
                        UserInterface::build(Application::view(&sim.app), size, std::mem::take(&mut sim.cache), &mut sim.renderer);
                    let cursor = mouse::Cursor::Available(at);
                    let _ = ui.update(&[Event::Mouse(event)], cursor, &mut sim.renderer, &mut clipboard::Null, &mut said);
                    sim.cache = ui.into_cache();
                }
                (
                    said.iter().any(|m| matches!(m, Message::Back)),
                    said.iter().any(|m| matches!(m, Message::Forward)),
                    said.iter().any(|m| matches!(m, Message::Drag | Message::ToggleMaximize)),
                )
            };
            for x in [12.0, 40.0].map(|x| page + x) {
                assert_eq!(press(x, x), (history, false, false), "{w}, {x}: back");
            }
            for x in [44.0, 72.0].map(|x| page + x) {
                assert_eq!(press(x, x), (false, false, false), "{w}, {x}: forward, with nowhere to go");
            }
            // Over the sidebar, where they were, is the bar.
            assert_eq!(press(60.0, 90.0), (false, false, true), "{w}: the bar over the sidebar");
        }
    }
}

/// The places go up to the top of the window with the title over them. There
/// a place is still a place, in what is seen of it, and the rest is the bar.
#[test]
fn the_places_scroll_over_the_bar() {
    use cosmic::iced::Color;
    use cosmic::iced::advanced::renderer::Style;
    /// What is written in the sidebar, each with where its middle is seen.
    #[derive(Default)]
    struct Side {
        at: Option<f32>,
        names: Vec<(String, f32)>,
    }
    impl Operation for Side {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
            operate(self);
        }

        fn scrollable(&mut self, _: Option<&Id>, of: Rectangle, _: Rectangle, at: Vector, _: &mut dyn operation::Scrollable) {
            self.at = (of.x < 1.0 && of.y < 1.0 && of.height == SIZE.height).then_some(at.y);
        }

        fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
            if let Some(at) = self.at {
                self.names.push((text.to_string(), bounds.center_y() - at));
            }
        }
    }
    fn seen(sim: &mut Sim, name: &str) -> f32 {
        let mut side = Side::default();
        sim.operate(&mut side);
        side.names.iter().find(|(text, _)| text == name).unwrap_or_else(|| panic!("no {name} in {:?}", side.names)).1
    }
    /// Scrolls it until the middle of `name` is `to`.
    fn bring(sim: &mut Sim, name: &str, to: f32) {
        let by = to - seen(sim, name);
        let delta = mouse::ScrollDelta::Pixels { x: 0.0, y: by };
        sim.event_at(Event::Mouse(mouse::Event::WheelScrolled { delta }), Point::new(100.0, 300.0), None);
        sim.now = sim.now.max(Instant::now());
        for _ in 0..60 {
            sim.frame(Duration::from_millis(16));
        }
        let is = seen(sim, name);
        assert!((is - to).abs() < 1.5, "{name} is at {is} and not at {to}");
    }
    /// The folder a press at `y` goes to, and whether one there moves the window.
    fn press(sim: &mut Sim, y: f32) -> (Option<PathBuf>, bool) {
        let [down, up] = [mouse::Event::ButtonPressed, mouse::Event::ButtonReleased].map(|e| e(mouse::Button::Left));
        let to = |position| mouse::Event::CursorMoved { position };
        let (at, aside) = (Point::new(60.0, y), Point::new(90.0, y));
        let mut said = Vec::new();
        for (event, at) in [(to(at), at), (down, at), (up, at), (to(aside), aside), (down, aside), (to(at), at), (up, at)] {
            let mut ui =
                UserInterface::build(Application::view(&sim.app), SIZE, std::mem::take(&mut sim.cache), &mut sim.renderer);
            let _ = ui.update(&[Event::Mouse(event)], mouse::Cursor::Available(at), &mut sim.renderer, &mut clipboard::Null, &mut said);
            sim.cache = ui.into_cache();
        }
        let gone = said.iter().find_map(|m| match m {
            Message::Go(Location::Path(path)) => Some(path.clone()),
            _ => None,
        });
        (gone, said.iter().any(|m| matches!(m, Message::Drag)))
    }
    /// The folder that files let go at `y` go to, as the compositor tells it:
    /// by the one of the rectangles it was given.
    fn drop_at(sim: &mut Sim, y: f32) -> Option<dnd::DropTo> {
        use cosmic::iced::clipboard::dnd::{DndAction, DndEvent, OfferEvent};
        let ui = UserInterface::build(Application::view(&sim.app), SIZE, std::mem::take(&mut sim.cache), &mut sim.renderer);
        let rects = ui.dnd_rectangles(0, &sim.renderer).into_rectangles();
        sim.cache = ui.into_cache();
        let (x, y) = (60.0, f64::from(y));
        let under = |r: &cosmic::iced::clipboard::dnd::Rectangle| r.x <= x && x < r.x + r.width && r.y <= y && y < r.y + r.height;
        let id = rects.iter().find(|r| under(&r.rectangle))?.id;
        let mut said = Vec::new();
        for event in [
            OfferEvent::Motion { x, y },
            OfferEvent::SelectedAction(DndAction::Move),
            OfferEvent::Drop,
            OfferEvent::Data { data: b"file:///x/a\r\n".to_vec(), mime_type: "text/uri-list".into() },
        ] {
            let mut ui =
                UserInterface::build(Application::view(&sim.app), SIZE, std::mem::take(&mut sim.cache), &mut sim.renderer);
            let event = Event::Dnd(DndEvent::Offer(Some(id), event));
            let _ = ui.update(&[event], mouse::Cursor::Unavailable, &mut sim.renderer, &mut clipboard::Null, &mut said);
            sim.cache = ui.into_cache();
        }
        said.into_iter().find_map(|m| match m {
            Message::FileDrop(to, ..) => Some(to),
            _ => None,
        })
    }
    if !look::nevoa() {
        return;
    }
    let line = look::bar_h() / 2.0;
    let folder = |n: usize| PathBuf::from(format!("/tmp/place {n:02}"));
    let mut sim = Sim::new();
    sim.app.bookmarks = (0..40).map(|n| (folder(n), format!("Place {n:02}"))).collect();
    sim.app.refresh_places();
    // Enough under the second title for it to get to the top.
    let [favorites, locations] = &mut sim.app.sections[..] else { panic!("they are two") };
    let after = favorites.places.len() - 32;
    locations.places.splice(0..0, favorites.places.split_off(after));
    sim.read(View::List, 40);
    assert!((seen(&mut sim, "Favorites") - line).abs() < 1.0, "it is on the line of the window's title");
    assert_eq!(press(&mut sim, line), (None, true), "on the title is the bar");

    bring(&mut sim, "Place 03", line);
    assert!(seen(&mut sim, "Favorites") < 0.0, "it went with the places");
    assert_eq!(press(&mut sim, line), (Some(folder(3)), false), "a place on the bar");
    assert_eq!(drop_at(&mut sim, line), Some(dnd::DropTo::Folder(folder(3))), "files let go on it");
    // It is the one shown: it has the plate, and its ink, over the bar's.
    sim.app.tab_mut().location = Location::Path(folder(3));
    sim.app.sync_plate();
    std::thread::sleep(Duration::from_millis(400));
    let ink = Style { icon_color: Color::BLACK, text_color: Color::BLACK, scale_factor: 1.0 };
    let mut ui = UserInterface::build(Application::view(&sim.app), SIZE, std::mem::take(&mut sim.cache), &mut sim.renderer);
    ui.draw(&mut sim.renderer, &cosmic::theme::active(), &ink, mouse::Cursor::Unavailable);
    sim.cache = ui.into_cache();
    let shot = Headless::screenshot(&mut sim.renderer, Size::new(SIZE.width as u32, SIZE.height as u32), 1.0, Color::BLACK);
    let side = look::palette().window.side.into_rgba8();
    let inked = (12..28)
        .flat_map(|y| (16..120).map(move |x| 4 * (y * SIZE.width as usize + x)))
        .filter(|&k| (0..3).any(|c| shot[k + c].abs_diff(side[c]) > 40))
        .count();
    assert!(inked > 20, "nothing is written on the bar: {inked} px");
    // Between two places.
    let next = seen(&mut sim, "Place 04");
    let plated = |y: f32| {
        let k = 4 * (y as usize * SIZE.width as usize + 12);
        (0..3).any(|c| shot[k + c] != side[c])
    };
    assert_eq!([plated(line), plated(next)], [true, false], "the plate is not under the place shown");
    let between = (seen(&mut sim, "Place 03") + next) / 2.0;
    assert!(between < look::bar_h(), "{between} is under the bar");
    assert_eq!(press(&mut sim, between), (None, true), "between two places is the bar");

    // Cut by the top of the window, what is left of it.
    bring(&mut sim, "Place 05", 4.0);
    assert_eq!(press(&mut sim, 3.0), (Some(folder(5)), false), "a place that is cut");
    assert_eq!(drop_at(&mut sim, 3.0), Some(dnd::DropTo::Folder(folder(5))), "files let go on one that is cut");

    bring(&mut sim, "Locations", line);
    assert!(seen(&mut sim, "Favorites") < 0.0 && seen(&mut sim, "Place 07") < 0.0);
    assert_eq!(press(&mut sim, line), (None, true), "on the second title is the bar too");
}

/// The corner of the screen closes a maximized window, and in one that is not
/// it is the bar's: by what the compositor says, and not by what this app
/// tells libcosmic.
#[test]
fn the_corner_closes_only_a_maximized_window() {
    use lume_ui::lights::{Event as Of, Light};
    if !look::nevoa() {
        return;
    }
    let mut sim = sim(View::List);
    for maximized in [false, true, false] {
        sim.app.maximized = maximized;
        // It says there that it is, whatever the window is.
        sim.send(Message::None);
        assert!(sim.app.core.window.is_maximized);
        let mut press = |at: Point| {
            let mut said = Vec::new();
            for event in [mouse::Event::CursorMoved { position: at }, mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left)] {
                let mut ui = UserInterface::build(Application::view(&sim.app), SIZE, std::mem::take(&mut sim.cache), &mut sim.renderer);
                let _ = ui.update(&[Event::Mouse(event)], mouse::Cursor::Available(at), &mut sim.renderer, &mut clipboard::Null, &mut said);
                sim.cache = ui.into_cache();
            }
            said.iter().any(|m| matches!(m, Message::Lights(Of::Press(Light::Close))))
        };
        assert_eq!(press(Point::new(SIZE.width - 0.5, 0.5)), maximized, "the corner");
        assert!(press(Point::new(SIZE.width - 20.0, 17.0)), "maximized {maximized}: the button");
    }
}

/// All that is pressed in the bar has as much over it as under it, 8 at least,
/// and the title and the first one of the places are on the same line, in any
/// width and with the search open; the window's three buttons are there too.
#[test]
fn nothing_in_the_bar_is_at_the_window_s_top() {
    use lume_ui::lights::{Event as Of, Light};
    #[derive(Default)]
    struct Bar(Vec<Rectangle>);
    impl Operation for Bar {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
            operate(self);
        }

        fn focusable(&mut self, _: Option<&Id>, bounds: Rectangle, _: &mut dyn operation::Focusable) {
            if bounds.y < look::bar_h() {
                self.0.push(bounds);
            }
        }
    }
    if !look::nevoa() {
        return;
    }
    let (high, mut sim) = (look::bar_h(), sim(View::List));
    assert_eq!(high, 44.0);
    for open in [false, true] {
        if open {
            sim.send(Message::SearchToggle);
        }
        for w in [520.0, 640.0, 1000.0, 1900.0] {
            sim.app.window_w = w;
            let size = Size::new(w, SIZE.height);
            let mut bar = Bar::default();
            let mut ui = UserInterface::build(Application::view(&sim.app), size, std::mem::take(&mut sim.cache), &mut sim.renderer);
            ui.operate(&sim.renderer, &mut bar);
            sim.cache = ui.into_cache();
            let on_page: Vec<_> = bar.0.iter().filter(|at| at.x >= sim.app.content_x()).collect();
            // Back, forward and the search, at least: the rest goes where there is no room.
            assert!(on_page.len() >= if w < 1000.0 { 3 } else { 5 }, "{open} {w}: {on_page:?}");
            for at in on_page {
                assert!(at.y >= 8.0 && at.y + at.height <= high - 8.0, "{open} {w}: {at:?}");
                assert!((at.center_y() - high / 2.0).abs() <= 1.0, "{open} {w}: {at:?} is off the line");
            }
            for maximized in [false, true] {
                sim.app.maximized = maximized;
                for (n, light) in [Light::Close, Light::Zoom, Light::Minimize].into_iter().enumerate() {
                    for y in [0.5, 17.0, 33.5] {
                        let at = Point::new(w - 20.0 - 22.0 * n as f32, y);
                        let mut said = Vec::new();
                        for event in [mouse::Event::CursorMoved { position: at }, mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left)] {
                            let mut ui = UserInterface::build(Application::view(&sim.app), size, std::mem::take(&mut sim.cache), &mut sim.renderer);
                            let _ = ui.update(&[Event::Mouse(event)], mouse::Cursor::Available(at), &mut sim.renderer, &mut clipboard::Null, &mut said);
                            sim.cache = ui.into_cache();
                        }
                        let pressed = said.iter().any(|m| matches!(m, Message::Lights(Of::Press(of)) if *of == light));
                        assert!(pressed, "{open} {w}, maximized {maximized}: {light:?} at {at:?}");
                    }
                }
            }
            sim.app.maximized = false;
        }
    }
}

/// The sidebar is of one tone from the top of the window to its foot, and the
/// rest of the bar is of the page, in the file chooser too.
#[test]
fn the_bar_is_of_the_sidebar_and_of_the_page() {
    use cosmic::iced::Color;
    use cosmic::iced::advanced::renderer::Style;
    if !look::nevoa() {
        return;
    }
    for choosing in [false, true] {
        let mut sim = Sim::new();
        if choosing {
            let request = serde_json::from_str(r#"{"kind":"open_file"}"#).expect("a request");
            sim.app.chooser = Some(chooser::ChooserState::new(request, None));
        }
        sim.read(View::List, 600);
        for (dark, scale) in [(false, 1.0_f32), (false, 1.3333), (true, 1.0), (true, 1.3333)] {
            look::set_dark(dark);
            let ink = Style { icon_color: Color::BLACK, text_color: Color::BLACK, scale_factor: scale.into() };
            let edge = sim.app.content_x();
            let mut ui =
                UserInterface::build(Application::view(&sim.app), SIZE, std::mem::take(&mut sim.cache), &mut sim.renderer);
            ui.draw(&mut sim.renderer, &cosmic::theme::active(), &ink, mouse::Cursor::Unavailable);
            sim.cache = ui.into_cache();
            let (w, h) = ((SIZE.width * scale) as u32, (SIZE.height * scale) as u32);
            let shot = Headless::screenshot(&mut sim.renderer, Size::new(w, h), scale, Color::BLACK);
            let at = |x: f32, y: f32| {
                let k = 4 * ((y * scale) as usize * w as usize + (x * scale) as usize);
                [shot[k], shot[k + 1], shot[k + 2]]
            };
            let p = look::palette();
            let [side, page] = [p.window.side, p.window.page].map(|c| c.into_rgba8()).map(|c| [c[0], c[1], c[2]]);
            assert_ne!(side, page);
            let what = format!("choosing {choosing}, dark {dark}, at {scale}");
            assert_eq!([at(edge - 4.0, 3.0), at(edge + 4.0, 3.0)], [side, page], "{what}: the bar");
            assert_eq!(at(edge - 4.0, SIZE.height - 4.0), side, "{what}: the sidebar's foot");
        }
    }
}

/// The page's line by the sidebar is whole and none is under the bar, whatever
/// is shown there and however far it is scrolled: nothing is painted over it.
#[test]
fn the_page_s_corner_is_whole_under_whatever_is_on_it() {
    use cosmic::iced::Color;
    use cosmic::iced::advanced::renderer::Style;
    if !look::nevoa() {
        return;
    }
    const SIDE: usize = 34;
    // The corner of what is drawn, `SIDE` of the screen's px each way.
    fn corner(sim: &mut Sim, scale: f32, bare: bool) -> Vec<[u8; 3]> {
        let (x, y) = (sim.app.content_x(), look::bar_h());
        let ink = Style { icon_color: Color::BLACK, text_color: Color::BLACK, scale_factor: scale.into() };
        let (view, cache) = if bare {
            // The page with nothing on it.
            let page = lume_ui::shell::window::page(cosmic::widget::Space::new(), true, &look::palette());
            let page = cosmic::widget::container(page).padding([y, 0.0, 0.0, x]).width(Length::Fill).height(Length::Fill);
            (cosmic::Element::from(page), Default::default())
        } else {
            (Application::view(&sim.app), std::mem::take(&mut sim.cache))
        };
        let mut ui = UserInterface::build(view, SIZE, cache, &mut sim.renderer);
        ui.draw(&mut sim.renderer, &cosmic::theme::active(), &ink, mouse::Cursor::Unavailable);
        let cache = ui.into_cache();
        if !bare {
            sim.cache = cache;
        }
        let (w, h) = ((SIZE.width * scale) as u32, (SIZE.height * scale) as u32);
        let shot = Headless::screenshot(&mut sim.renderer, Size::new(w, h), scale, Color::BLACK);
        let (x, y) = ((x * scale).round() as usize, (y * scale).round() as usize);
        let at = |k: usize| 4 * ((y + k / SIDE) * w as usize + x + k % SIDE);
        (0..SIDE * SIDE).map(|k| [0, 1, 2].map(|c| shot[at(k) + c])).collect()
    }
    let apart = |a: &[u8; 3], b: &[u8; 3]| (0..3).map(|c| a[c].abs_diff(b[c])).max().unwrap();
    // The page's line, up to where the folder's own things start.
    let check = |sim: &mut Sim, what: &str| {
        for (dark, scale) in [(false, 1.0_f32), (false, 1.3333), (true, 1.0), (true, 1.3333)] {
            let what = format!("{what}, dark {dark}, at {scale}");
            look::set_dark(dark);
            // As the window tells it.
            sim.app.scale = scale;
            let (drawn, bare) = (corner(sim, scale, false), corner(sim, scale, true));
            let page = look::palette().window.page.into_rgba8();
            let page = [page[0], page[1], page[2]];
            assert_eq!(bare[SIDE * SIDE - 1], page, "{what}: that is not the page");
            let near = |k: &usize| ((k / SIDE + k % SIDE) as f32) < 14.0 * scale;
            let line = (0..SIDE * SIDE).filter(near).map(|k| apart(&bare[k], &page)).max().unwrap();
            assert!(line >= 16, "{what}: there is no line to look for ({line})");
            let (off, k) = (0..SIDE * SIDE).filter(near).map(|k| (apart(&bare[k], &drawn[k]), k)).max().unwrap();
            assert!(off <= 3, "{what}: the corner is painted over at {}, {} ({off} of {line})", k % SIDE, k / SIDE);
        }
    };
    for (what, view, n, tabs) in [
        ("a list", View::List, 600, 1),
        ("a grid", View::Grid, 600, 1),
        ("an empty folder", View::List, 0, 1),
        ("a list with tabs", View::List, 600, 2),
        ("a grid with tabs", View::Grid, 600, 2),
    ] {
        let mut sim = Sim::new();
        sim.read(view, n);
        if tabs > 1 {
            sim.open(view, n);
        }
        // The tab has come in.
        std::thread::sleep(Duration::from_millis(400));
        sim.frames();
        for scrolled in [false, true] {
            if scrolled && n > 0 {
                sim.key(Named::End);
            }
            check(&mut sim, &format!("{what}, scrolled {scrolled}"));
        }
    }
    // The plates of what is chosen, their tops, middles and bottoms there.
    for (view, tabs) in [(View::List, 1), (View::List, 2), (View::Grid, 1), (View::Grid, 2)] {
        let mut sim = Sim::new();
        sim.read(view, 600);
        if tabs > 1 {
            sim.open(view, 600);
        }
        std::thread::sleep(Duration::from_millis(400));
        sim.app.tab_mut().select_all();
        for y in [0.0, 200.0, 206.0, 212.0, 218.0, 224.0] {
            sim.app.tab_mut().scroll_y = y;
            sim.done(view::scroll_task(y));
            assert!((sim.at() - y).abs() < 1.0, "{view:?}, {tabs} tabs: it is not at {y}");
            check(&mut sim, &format!("{view:?}, all chosen, {tabs} tabs, scrolled to {y}"));
        }
    }
    let mut sim = Sim::new();
    sim.read(View::List, 40);
    sim.send(Message::SearchInput("item".into()));
    sim.frames();
    check(&mut sim, "a search");
}

/// Under the bar there is no line, and what is scrolled goes into the page: in a
/// list, under a header of its colour and a little below the titles. At the top nothing is over the folder.
#[test]
fn what_is_scrolled_ends_clean_under_the_bar() {
    use cosmic::iced::Color;
    use cosmic::iced::advanced::renderer::Style;
    if !look::nevoa() {
        return;
    }
    /// Enough to scroll as far as it does here: all of them are drawn, each time.
    const ITEMS: usize = 90;
    /// The page's rows of px from the bar down, each with how far from the
    /// page's colour it gets, away from the sidebar's line and the scrollbar.
    fn below(sim: &mut Sim, scale: f32, x: [f32; 2]) -> Vec<u8> {
        let ink = Style { icon_color: Color::BLACK, text_color: Color::BLACK, scale_factor: scale.into() };
        let mut ui = UserInterface::build(Application::view(&sim.app), SIZE, std::mem::take(&mut sim.cache), &mut sim.renderer);
        ui.draw(&mut sim.renderer, &cosmic::theme::active(), &ink, mouse::Cursor::Unavailable);
        sim.cache = ui.into_cache();
        let (w, h) = ((SIZE.width * scale) as u32, (SIZE.height * scale) as u32);
        let shot = Headless::screenshot(&mut sim.renderer, Size::new(w, h), scale, Color::BLACK);
        let page = look::palette().window.page.into_rgba8();
        let [x0, x1] = x.map(|x| ((sim.app.content_x() + x) * scale) as usize);
        let top = (look::bar_h() * scale).round() as usize;
        (top..top + (80.0 * scale) as usize)
            .map(|y| (x0..x1).flat_map(|x| (0..3).map(move |c| (4 * (y * w as usize + x) + c, c))).map(|(k, c)| shot[k].abs_diff(page[c])).max().unwrap())
            .collect()
    }
    // All that shows, each with where it was seen.
    let mut shown = Vec::new();
    // As it goes, before the app is told how far.
    let mut sim = Sim::new();
    sim.read(View::Grid, ITEMS);
    std::thread::sleep(Duration::from_millis(400));
    sim.frames();
    sim.app.tab_mut().select_all();
    let at = sim.swipe(40.0);
    assert!(at > 16.0 && sim.app.tab().scroll_y == 0.0, "it is at {at}, and the app has it at {}", sim.app.tab().scroll_y);
    let drawn = below(&mut sim, 1.0, [120.0, 300.0]);
    assert!(drawn[14..].iter().any(|&d| d > 8), "going, at {at}, there are no icons to look at: {drawn:?}");
    if drawn[0] > 3 {
        shown.push(format!("going, at {at}: {:?}", &drawn[..3]));
    }
    // There is one at a time: the next waits for this one to be gone.
    drop(sim);
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new();
        sim.read(view, ITEMS);
        std::thread::sleep(Duration::from_millis(400));
        sim.frames();
        sim.app.tab_mut().select_all();
        // Where the bar ends is on a whole px in some, and in some on a part of
        // one, over and under its half.
        let scales = [1.0_f32, 16.0 / 15.0, 17.0 / 15.0, 1.25, 1.3333, 1.5, 5.0 / 3.0, 2.0];
        for (dark, scale) in scales.map(|scale| (false, scale)).into_iter().chain([(true, 1.0), (true, 1.3333)]) {
            look::set_dark(dark);
            sim.app.scale = scale;
            for y in [0.0_f32, 200.0, 206.5, 218.5] {
                let what = format!("{view:?}, dark {dark}, at {scale}, scrolled to {y}");
                sim.app.tab_mut().scroll_y = y;
                sim.done(view::scroll_task(y));
                // Over the names, where the header has nothing written.
                let drawn = below(&mut sim, scale, [120.0, 300.0]);
                // And the first px of what melts.
                let clear = view::rows_inset(view, 0.0) + 1.0;
                let clear = (clear * scale).floor() as usize;
                let over = drawn[..clear].iter().max().unwrap();
                if *over > 3 {
                    shown.push(format!("{what}: {:?}", &drawn[..clear + 2]));
                }
                if y > 0.0 {
                    assert!(drawn[clear..].iter().any(|&d| d > 8), "{what}: there are no rows to look at");
                }
            }
        }
    }
    assert!(shown.is_empty(), "something shows over where the rows end:\n{}", shown.join("\n"));
}

/// In the smallest window an open search is over the title and the folder's
/// menu, from where the title begins to the window's buttons, and has what is
/// typed; closed, they are back where they were.
#[test]
fn a_search_opens_over_the_bar_of_a_small_window() {
    /// What there is in the bar: the words, and the field.
    #[derive(Default)]
    struct Bar(Vec<(String, Rectangle)>, Option<Rectangle>);
    impl Operation for Bar {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
            operate(self);
        }

        fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
            if bounds.y < look::bar_h() {
                self.0.push((text.to_string(), bounds));
            }
        }

        fn text_input(&mut self, _: Option<&Id>, bounds: Rectangle, _: &mut dyn operation::TextInput) {
            self.1 = Some(bounds);
        }
    }
    fn bar(sim: &mut Sim, w: f32) -> Bar {
        let mut bar = Bar::default();
        let size = Size::new(w, SIZE.height);
        let mut ui = UserInterface::build(Application::view(&sim.app), size, std::mem::take(&mut sim.cache), &mut sim.renderer);
        ui.operate(&sim.renderer, &mut bar);
        sim.cache = ui.into_cache();
        bar
    }
    if !look::nevoa() {
        return;
    }
    let mut sim = sim(View::List);
    // As the folder is called: closing the search reads it again.
    sim.app.tab_mut().title = "tmp".into();
    sim.app.window_w = 520.0;
    let closed = bar(&mut sim, 520.0);
    assert!(closed.0.iter().any(|(text, _)| text == "tmp") && closed.1.is_none(), "{:?}", closed.0);
    sim.send(Message::SearchToggle);
    for typed in ["", "a name longer than what there is for it"] {
        sim.send(Message::SearchInput(typed.into()));
        let open = bar(&mut sim, 520.0);
        let field = open.1.expect("the field");
        let (from, to) = (lume_ui::shell::window::title_at(NAV_W) + lume_ui::tokens::now().window.gap, sim.app.window_buttons_x());
        assert!((field.x - from).abs() < 1.0 && (field.x + field.width - to).abs() < 1.0, "{typed:?}: {field:?} is not from {from} to {to}");
        let words = open.0.iter().filter(|(text, at)| text == "tmp" || at.x > from && at.x < to && !field.contains(at.center()));
        assert_eq!(words.count(), 0, "{typed:?}: under the field there is {:?}", open.0);
        assert!(sim.app.bar_title().is_empty());
    }
    // Made larger while one types, and smaller again, by what comes and goes in
    // the bar: it is drawn at once, and one goes on typing there.
    let field = sim.app.search_id.clone();
    sim.done(cosmic::widget::text_input::move_cursor_to_front(field));
    let mut typed = "a name longer than what there is for it".to_string();
    for (n, w) in [1000.0, 520.0, 640.0, 1000.0, 640.0, 716.0, 730.0, 520.0].into_iter().enumerate() {
        sim.app.window_w = w;
        let (is, asks) = (bar(&mut sim, w).1.unwrap_or_else(|| panic!("{w}: no field")), sim.app.search_w());
        assert!((is.width - asks).abs() < 1.0 && is.height > 1.0, "{w}: {is:?}, it asks for {asks}");
        let letter = char::from(b'a' + n as u8);
        let key = Key::Character(letter.to_string().into());
        sim.event(Event::Keyboard(KeyEvent::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: cosmic::iced::keyboard::key::Physical::Code(cosmic::iced::keyboard::key::Code::KeyA),
            location: cosmic::iced::keyboard::Location::Standard,
            modifiers: Modifiers::empty(),
            text: Some(letter.to_string().into()),
            repeat: false,
        }));
        typed.insert(n, letter);
        assert_eq!(sim.app.tab().search_query(), Some(typed.as_str()), "{w}: what is typed");
    }
    sim.app.window_w = 520.0;
    sim.send(Message::SearchToggle);
    assert_eq!(bar(&mut sim, 520.0).0, closed.0, "closed, it is as it was");
    // Where there is room, all of it stays.
    sim.app.window_w = 1000.0;
    sim.send(Message::SearchToggle);
    let wide = bar(&mut sim, 1000.0);
    assert!(wide.0.iter().any(|(text, _)| text == "tmp") && sim.app.bar_fit().more, "{:?}", wide.0);
}

/// Of a file as large as takes a wide column to say, changed now.
fn large_file() -> cosmic_files::item::ItemMetadata {
    let path = std::env::temp_dir().join(format!("lume-files-large-{}-{:?}", std::process::id(), std::thread::current().id()));
    let file = std::fs::File::create(&path).expect("a file");
    file.set_len(999_900_000).expect("with holes");
    let metadata = file.metadata().expect("what it is");
    let _ = std::fs::remove_file(path);
    cosmic_files::item::ItemMetadata::Path { metadata, children_opt: None }
}

/// The files of the tab shown are of a size and a date that are long to say.
fn say_long(sim: &mut Sim) {
    let (large, tab) = (large_file(), sim.app.tab_mut());
    for item in &mut tab.items {
        item.metadata = large.clone();
    }
    for date in &mut tab.modified {
        *date = "11 December 2026, 01:22".into();
    }
}

/// The words of the page, and where they are.
#[derive(Default)]
struct Words(Vec<(String, Rectangle)>);
impl Operation for Words {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
        operate(self);
    }

    fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
        self.0.push((text.to_string(), bounds));
    }
}
fn words(sim: &mut Sim, w: f32) -> Vec<(String, Rectangle)> {
    sim.app.window_w = w;
    let mut words = Words::default();
    let size = Size::new(w, SIZE.height);
    let mut ui = UserInterface::build(Application::view(&sim.app), size, std::mem::take(&mut sim.cache), &mut sim.renderer);
    ui.operate(&sim.renderer, &mut words);
    sim.cache = ui.into_cache();
    words.0
}

/// However narrow the window and large the letters, there is what a file is
/// called: the columns give way, their titles with them. And what the folder
/// is called ends before what is told of it.
#[test]
fn names_are_read_in_a_narrow_window() {
    if !crate::test_home::alone("tab_scroll_tests::names_are_read_in_a_narrow_window") {
        return;
    }
    let mut sim = sim(View::List);
    say_long(&mut sim);
    let was = lume_ui::text::scale();
    let long = "A folder of a name so long that it does not fit under the files in any of these";
    sim.app.tab_mut().location = Location::Path(PathBuf::from("/tmp/some/where").join(long));
    for searching in [false, true] {
        if searching {
            let tab = sim.app.tab_mut();
            assert!(tab.start_search("item".into(), cosmic_files::config::IconSizes::default()));
            let large = large_file();
            let items = (0..30).map(|i| {
                let name = format!("Item {i:04}.txt");
                let mut item = tab::tests::fake_item(&format!("/tmp/some/{name}"), &name, false, 1, "text/plain");
                item.metadata = large.clone();
                (item, String::new())
            });
            let (scan_gen, items) = (tab.scan_gen, items.collect());
            tab.append_search_items(scan_gen, items, viewprefs::Columns::default());
        }
        for size in [12.5_f32, 18.0] {
            lume_ui::text::set_scale(size / 13.0);
            let place = view::place_of(sim.app.tab());
            let all = viewprefs::Columns::default().shown(place);
            let mut before = all.len();
            for w in (520..=1000).rev().step_by(40).map(|w| w as f32) {
                let what = format!("search {searching}, letters of {size}, {w} wide");
                let words = words(&mut sim, w);
                let names: Vec<_> = words.iter().filter(|(text, _)| text.starts_with("Item ")).collect();
                assert!(names.len() >= 30, "{what}: {} names", names.len());
                for (name, at) in &names {
                    assert!(at.width >= 9.6 * size - 0.5, "{what}: {name} is {} wide", at.width);
                }
                // The titles are those of the columns there are.
                let shown = sim.app.columns_seen().shown(place);
                let titles = |label: &str| words.iter().filter(|(text, _)| text == label).count();
                for &col in &all {
                    assert_eq!(titles(col.label()), usize::from(shown.contains(&col)), "{what}: {}", col.label());
                }
                assert!(shown.len() <= before, "{what}: {shown:?} comes back");
                assert!(w < 1000.0 || size > 13.0 || shown == all, "{what}: just {shown:?}");
                assert!(w > 520.0 || shown.len() < all.len(), "{what}: there is room for all");
                before = shown.len();
                // The folder under them.
                let (_, folder) = words.iter().find(|(text, _)| text == long).expect("the folder");
                let told = words
                    .iter()
                    .find(|(text, _)| !text.starts_with('“') && (text.ends_with(" selected") || text.ends_with(" items")))
                    .map_or((String::new(), w), |(text, at)| (text.clone(), at.x));
                assert_eq!(told.0.is_empty(), look::nevoa(), "{what}: {told:?}");
                assert!(folder.width >= 60.0 && folder.x + folder.width <= told.1, "{what}: {folder:?}, {told:?}");
            }
        }
    }
    lume_ui::text::set_scale(was);
}

/// The open folder's name is read under the list with any letters: what is told
/// beside it gives way, the free space before how many there are.
#[test]
fn the_folder_is_read_under_the_list() {
    if !crate::test_home::alone("tab_scroll_tests::the_folder_is_read_under_the_list") {
        return;
    }
    let mut sim = sim(View::List);
    let was = lume_ui::text::scale();
    sim.app.tab_mut().free = Some(3_400_000_000);
    let mut gave = Vec::new();
    for name in ["Many", "A folder of a name so long that it does not fit under the files"] {
        sim.app.tab_mut().location = Location::Path(PathBuf::from("/tmp/some").join(name));
        for selected in [false, true] {
            sim.app.tab_mut().selected = if selected { [2].into() } else { Default::default() };
            for size in [12.5_f32, 18.0, 24.0] {
                lume_ui::text::set_scale(size / 13.0);
                let all = view::label_w(name, lume_ui::text::Style::Body, true);
                let mut told = 0;
                for w in (520..=1100).rev().step_by(20).map(|w| w as f32) {
                    let what = format!("{name}, selected {selected}, letters of {size}, {w} wide");
                    let words = words(&mut sim, w);
                    let (_, folder) = words.iter().rev().find(|(text, _)| text == name).expect("the folder");
                    assert!(folder.width >= all.min(4.8 * size) - 1.0, "{what}: {} of its {all}", folder.width);
                    let count = words.iter().find(|(text, _)| {
                        let text = text.strip_suffix(" available").and_then(|t| t.rsplit_once(", ")).map_or(text.as_str(), |(t, _)| t);
                        !text.starts_with('“') && (text.ends_with(" selected") || text.ends_with(" items"))
                    });
                    if let Some((_, at)) = count {
                        assert!(folder.x + folder.width <= at.x, "{what}: {folder:?}, {at:?}");
                    }
                    if look::nevoa() {
                        assert!(count.is_none(), "{what}: {count:?}");
                        continue;
                    }
                    // Nothing comes back in a smaller window.
                    let now = count.map_or(2, |(text, _)| usize::from(!text.ends_with(" available")));
                    assert!(now >= told, "{what}: {count:?} comes back");
                    told = now;
                }
                assert!(look::nevoa() || size > 13.0 || selected || told == 0, "{name}: at {size} there was room for all");
                gave.push(told);
            }
        }
    }
    assert!(look::nevoa() || gave.contains(&1), "the free space never went alone: {gave:?}");
    lume_ui::text::set_scale(was);
}

/// In the new look there is only the path under the folder: neither how many
/// there are nor what is free, whatever is shown and chosen. A folder of the
/// path is still pressed.
#[test]
fn only_the_path_is_under_the_folder() {
    if !look::nevoa() {
        return;
    }
    for view in [View::List, View::Grid] {
        let mut sim = sim(view);
        sim.app.tab_mut().free = Some(3_400_000_000);
        sim.app.tab_mut().location = Location::Path(PathBuf::from("/tmp/some/folder"));
        for selected in [false, true] {
            sim.app.tab_mut().selected = if selected { [2].into() } else { Default::default() };
            let words = words(&mut sim, SIZE.width);
            let foot: Vec<_> = words.iter().filter(|(text, at)| (SIZE.height - 24.0..SIZE.height).contains(&at.center_y()) && at.x >= sim.app.content_x() && !text.is_empty() && !text.starts_with('“')).collect();
            assert!(foot.iter().any(|(text, _)| text == "folder"), "{view:?}, {selected}: {words:?}");
            assert!(foot.iter().all(|(text, _)| ["Filesystem", "/", "tmp", "some", "folder"].contains(&text.as_str())), "{view:?}, {selected}: {foot:?}");
            let told = words.iter().find(|(text, _)| text.contains("available") || text.ends_with(" items") || text.contains(" of ") && text.ends_with(" selected"));
            assert!(told.is_none(), "{view:?}, {selected}: {told:?}");
            let at = foot.iter().find(|(text, _)| text == "some").expect("the folder it is in").1.center();
            let mut said = Vec::new();
            for event in [mouse::Event::CursorMoved { position: at }, mouse::Event::ButtonPressed(mouse::Button::Left), mouse::Event::ButtonReleased(mouse::Button::Left)] {
                let mut ui = UserInterface::build(Application::view(&sim.app), SIZE, std::mem::take(&mut sim.cache), &mut sim.renderer);
                let _ = ui.update(&[Event::Mouse(event)], mouse::Cursor::Available(at), &mut sim.renderer, &mut clipboard::Null, &mut said);
                sim.cache = ui.into_cache();
            }
            let gone = said.iter().any(|m| matches!(m, Message::Go(Location::Path(path)) if path.ends_with("some")));
            assert!(gone, "{view:?}, {selected}: {said:?}");
        }
    }
}

/// Where a search has no room for the folders' column, each row has its own
/// under the name, all of them as tall; where there is, there is just that.
#[test]
fn a_search_says_where_with_no_room_for_the_column() {
    use lume_ui::text::Style::Subheadline;
    if !crate::test_home::alone("tab_scroll_tests::a_search_says_where_with_no_room_for_the_column") {
        return;
    }
    let mut sim = sim(View::List);
    let tab = sim.app.tab_mut();
    tab.location = Location::Path(PathBuf::from("/tmp/some"));
    assert!(tab.start_search("item".into(), cosmic_files::config::IconSizes::default()));
    let large = large_file();
    let items = (0..30).map(|i| {
        let name = format!("Item {i:04}.txt");
        let mut item = tab::tests::fake_item(&format!("/tmp/some/Plans {i}/{name}"), &name, false, 1, "text/plain");
        item.metadata = large.clone();
        (item, String::new())
    });
    let (scan_gen, items) = (tab.scan_gen, items.collect());
    tab.append_search_items(scan_gen, items, viewprefs::Columns::default());
    let was = (lume_ui::text::scale(), cosmic::font::text_scale());
    let (mut under, mut column) = (0, 0);
    // How far the words are from the middle of their row, on one line and on two.
    let mut off: [Vec<f32>; 2] = Default::default();
    for size in [12.5_f32, 18.0, 24.0] {
        // Both, as `lume_ui::settings` does: a name is of libcosmic's body.
        lume_ui::text::set_scale(size / 13.0);
        cosmic::font::set_text_scale(size / 14.0);
        let line = cosmic::font::line_px(21.0);
        for w in (520..=1000).step_by(20).map(|w| w as f32) {
            let what = format!("letters of {size}, {w} wide");
            let words = words(&mut sim, w);
            let at = |text: &str| words.iter().filter(|(t, _)| t == text).map(|(_, at)| *at).collect::<Vec<_>>();
            let titled = !at("Location").is_empty();
            let layout = sim.app.effective_layout();
            let pitch = layout.row_h.max(line + Subheadline.line_height() + 12.0 + layout.row_gap);
            let mut last: Option<f32> = None;
            for i in 0..30 {
                let (names, folders) = (at(&format!("Item {i:04}.txt")), at(&format!("Plans {i}")));
                assert_eq!((names.len(), folders.len()), (1, 1), "{what}: the item {i}");
                let (name, folder) = (names[0], folders[0]);
                // The name is on one line, with the room that names have.
                assert!((name.height - line).abs() < 0.5 && name.width >= 9.6 * size - 0.5, "{what}: {name:?}");
                if titled {
                    assert!(folder.x >= name.x + name.width, "{what}: {folder:?} is not beside {name:?}");
                } else {
                    assert!((folder.x - name.x).abs() < 0.5 && folder.y >= name.y + name.height - 0.5, "{what}: {folder:?} is not under {name:?}");
                    let row = view::rows(sim.app.tab(), &layout, sim.app.content_w());
                    assert!((row.top(1) - row.top(0) - pitch).abs() < 0.01, "{what}: the rows are {}", row.top(1) - row.top(0));
                    assert!(folder.y + folder.height - name.y <= pitch - layout.row_gap - 12.0 + 0.5, "{what}: they do not fit in the row");
                    if let Some(last) = last {
                        assert!((name.y - last - pitch).abs() < 0.5, "{what}: the item {i} is {} after the other", name.y - last);
                    }
                }
                last = Some(name.y);
            }
            assert!(size > 13.0 || titled, "{what}: there is room for the column");
            let (tab, name, folder) = (sim.app.tab(), at("Item 0000.txt")[0], at("Plans 0")[0]);
            let rows = view::rows(tab, &layout, sim.app.content_w());
            let middle = view::rows_inset(tab.view, sim.app.header_h()) + (rows.top(0) + rows.top(1)) / 2.0;
            let end = if titled { name } else { folder };
            off[usize::from(!titled)].push((name.y + end.y + end.height) / 2.0 - middle);
            if titled { column += 1 } else { under += 1 }
        }
    }
    assert!(under > 0 && column > 0, "{under} under, {column} beside");
    let one = off[0][0];
    assert!(off.iter().flatten().all(|off| (off - one).abs() < 2.0), "they are not in the middle: {off:?}");
    lume_ui::text::set_scale(was.0);
    cosmic::font::set_text_scale(was.1);
}

/// The column it is sorted by stays where there is room for just one, with
/// large letters too.
#[test]
fn the_sorted_column_stays_with_large_letters() {
    use viewprefs::{Column, Place, SortBy};
    if !crate::test_home::alone("tab_scroll_tests::the_sorted_column_stays_with_large_letters") {
        return;
    }
    let mut sim = sim(View::List);
    say_long(&mut sim);
    let tab = sim.app.tab_mut();
    tab.tree_pref = true;
    for date in &mut tab.modified {
        *date = "Today, 03:40".into();
    }
    let was = lume_ui::text::scale();
    for (size, w, by, want) in [
        (12.5_f32, 680.0, SortBy::Modified, &[Column::Size, Column::Modified][..]),
        (12.5, 520.0, SortBy::Modified, &[Column::Modified]),
        (18.0, 680.0, SortBy::Name, &[Column::Size]),
        (18.0, 680.0, SortBy::Modified, &[Column::Modified]),
        (18.0, 520.0, SortBy::Modified, &[]),
    ] {
        lume_ui::text::set_scale(size / 13.0);
        sim.app.tab_mut().sort.by = by;
        let words = words(&mut sim, w);
        let (app, seen) = (&sim.app, sim.app.columns_seen());
        let room = view::columns_room(app.tab(), &app.effective_layout(), app.content_w());
        let all = view::sized_columns(app.tab(), viewprefs::Columns::default(), app.tab().sort);
        let what = format!("letters of {size}, {w} wide, by {by:?}: room for {room}, Size {}, Modified {}", all.width(Column::Size), all.width(Column::Modified));
        assert_eq!(seen.shown(Place::Folder), want, "{what}");
        for col in [Column::Size, Column::Modified] {
            assert_eq!(words.iter().any(|(text, _)| text == col.label()), want.contains(&col), "{what}: {}", col.label());
        }
    }
    lume_ui::text::set_scale(was);
}

/// A column that is dragged stops where the names would have less than theirs,
/// and none goes or comes back until it is let go.
#[test]
fn a_dragged_column_leaves_the_others_and_the_names() {
    use viewprefs::{Column, Columns, Place};
    let mut sim = sim(View::List);
    say_long(&mut sim);
    // Those shown, and what the names have over the least.
    let seen = |sim: &Sim| {
        let (app, cols) = (&sim.app, sim.app.columns_seen());
        let shown = cols.shown(Place::Folder);
        let wide: f32 = shown.iter().map(|&c| cols.width(c)).sum();
        (shown, view::columns_room(app.tab(), &app.effective_layout(), app.content_w()) - wide)
    };
    let (mut dragged, mut back) = (0, 0);
    for w in (520..=1000).step_by(20).map(|w| w as f32) {
        sim.app.window_w = w;
        sim.app.prefs.columns = Columns::default();
        let (before, _) = seen(&sim);
        if !before.contains(&Column::Size) {
            continue;
        }
        dragged += 1;
        sim.send(Message::ColumnResizeStart(Column::Size));
        // Its left edge: wider to the left.
        for x in [500.0, 300.0, -3000.0] {
            sim.send(Message::ColumnResizeMove(x));
            let (shown, spare) = seen(&sim);
            assert!(shown == before && spare >= -0.5, "{w}, at {x}: {shown:?}, the names have {spare}");
        }
        assert!(seen(&sim).1.abs() < 0.5, "{w}: it is not as wide as it can be");
        sim.send(Message::ColumnResizeMove(3000.0));
        assert_eq!(seen(&sim).0, before, "{w}: one came back under the pointer");
        sim.send(Message::PointerUp);
        let (after, spare) = seen(&sim);
        assert!(after.len() >= before.len() && spare >= -0.5, "{w}: {after:?}, the names have {spare}");
        back += usize::from(after.len() > before.len());
    }
    assert!(dragged > 0 && back > 0, "{dragged} dragged, and in {back} there was room for another");
}

/// The title in the bar is all of it, or no less than three of its letters.
#[test]
fn a_title_of_two_letters_is_none() {
    if !look::nevoa() || !crate::test_home::alone("tab_scroll_tests::a_title_of_two_letters_is_none") {
        return;
    }
    // Narrower than one can make it: with what the window's buttons take, there
    // is room for a short name in the narrowest there is.
    const NARROW: f32 = 469.0;
    let mut sim = sim(View::List);
    let was = lume_ui::text::scale();
    let width = |title: &str| view::label_w(title, lume_ui::text::Style::Title3, true);
    let mut gone = Vec::new();
    for size in [12.5_f32, 18.0, 24.0] {
        lume_ui::text::set_scale(size / 13.0);
        for title in ["Many", "A folder of a name so long that it does not fit in the bar with the rest"] {
            sim.app.tab_mut().title = title.into();
            for w in std::iter::once(NARROW).chain((520..=1400).step_by(20).map(|w| w as f32)) {
                sim.app.window_w = w;
                // As the view says it, before the bar: the title is after the sidebar.
                lume_ui::sidebar::declare(sim.app.core.main_window_id().unwrap(), sim.app.sidebar_w(), true);
                let (said, fit) = (sim.app.bar_title(), sim.app.bar_fit());
                let room = sim.app.bar_room() - fit.tools(sim.app.search_w());
                let three: String = title.chars().take(3).chain(['…']).collect();
                let reads = width(title) <= room || width(&three) <= room;
                assert_eq!(said, if reads { title } else { "" }, "{size}, {title}, {w}: room for {room}");
                if !reads {
                    gone.push((size, title.len(), w));
                }
            }
        }
    }
    // Without it the arrows and the tools are where they are with one, and a
    // name of one letter is all there.
    lume_ui::text::set_scale(18.0 / 13.0);
    let bar = |sim: &mut Sim, title: &str| {
        sim.app.tab_mut().title = title.into();
        let words = words(sim, NARROW);
        let bar = words.into_iter().filter(|(text, at)| at.y + at.height <= look::bar_h() && !text.is_empty() && text != title);
        (sim.app.bar_title(), sim.app.bar_fit(), bar.map(|(text, at)| (text, at.x, at.width)).collect::<Vec<_>>())
    };
    let (none, one) = (bar(&mut sim, "Many"), bar(&mut sim, "M"));
    assert_eq!((none.0.as_str(), one.0.as_str()), ("", "M"));
    assert!(none.2.len() >= 5, "{none:?}");
    assert_eq!((none.1, none.2), (one.1, one.2));
    assert!(gone.contains(&(18.0, 4, NARROW)) && !gone.iter().any(|&(size, len, _)| size < 13.0 && len == 4), "{gone:?}");
    lume_ui::text::set_scale(was);
}

/// The search that is not open says «Search» or is just its button, never a
/// word that is cut, with any letters.
#[test]
fn the_closed_search_is_not_cut() {
    if !look::nevoa() || !crate::test_home::alone("tab_scroll_tests::the_closed_search_is_not_cut") {
        return;
    }
    let mut sim = sim(View::List);
    let was = lume_ui::text::scale();
    for size in [11.0_f32, 12.5, 15.0, 18.0, 24.0] {
        lume_ui::text::set_scale(size / 13.0);
        let all = view::label_w("Search", lume_ui::text::Style::Body, false);
        for title in ["Many", "A folder of a name so long that it does not fit in the bar with the rest"] {
            sim.app.tab_mut().title = title.into();
            let mut said = 0;
            for w in (520..=1400).step_by(20).map(|w| w as f32) {
                let words = words(&mut sim, w);
                if let Some((_, at)) = words.iter().find(|(text, _)| text == "Search") {
                    said += 1;
                    let field = sim.app.bar_fit().search.expect("the field");
                    let room = field - 2.0 * lume_ui::tokens::now().field.pad_x - look::FIELD_GAP - lume_ui::text::Style::Body.size();
                    assert!(at.width >= all - 1.0 && room >= all - 1.0, "{size}, {title}, {w}: {} and {room} of its {all}", at.width);
                }
            }
            assert!(said > 0, "{size}, {title}: there was never a field");
        }
    }
    lume_ui::text::set_scale(was);
}

/// The bar has room for all there is in it down to the smallest window, and
/// gives way in order: the field, the title, the field for a button, the views.
#[test]
fn the_bar_gives_way_in_order() {
    let (mut views, mut field) = (true, true);
    let mut opened = [[true; 3]; 2];
    for w in (520..=1200).rev().map(|w| w as f32) {
        // The page's part of the bar, after back and forward and up to the
        // window's buttons.
        let room = w - (w * 0.22).clamp(180.0, 260.0) - lume_ui::shell::window::buttons_w() - lume_ui::tokens::now().window.gap - 79.0 - title_clear();
        let fit = BarFit::of(room, 300.0);
        let title = room - fit.tools(fit.search.unwrap_or(BAR_GLYPH));
        assert!(title >= if fit.views { TITLE_MIN_W } else { 44.0 }, "{w}: {title} for the title, {fit:?}");
        assert!((views || !fit.views) && (field || fit.search.is_none()), "{w}: {fit:?} comes back");
        assert!(fit.search.is_none() || fit.views, "{w}: the views went before the field, {fit:?}");
        (views, field) = (fit.views, fit.search.is_some());
        // A short one gives way to nothing.
        let short = BarFit::of(room, 20.0);
        assert!(room - short.tools(short.search.unwrap_or(BAR_GLYPH)) >= 20.0, "{w}: {short:?}");
        // Open there is room to type, or all there is.
        for ((fit, title), was) in [(fit, 300.0), (short, 20.0)].into_iter().zip(&mut opened) {
            let open = fit.open(room, title);
            let field = open.search.expect("a field");
            assert!(field >= SEARCH_OPEN_W || !open.more && field == room + title_clear() - lume_ui::tokens::now().window.gap, "{w}: {open:?}");
            // The folder's menu goes only where there is no room by it, and
            // what went does not come back in a smaller window.
            assert_eq!(open.more, room - BAR_GLYPH - TOOLBAR_GAP >= SEARCH_OPEN_W, "{w}: {open:?}");
            let is = [open.title, open.views, open.more];
            assert!(is.iter().zip(&*was).all(|(is, was)| *was || !is), "{w}: {open:?} comes back");
            *was = is;
            let left = room + title_clear() - open.tools(field);
            assert!(left >= if open.title { title_clear() + title.min(TITLE_MIN_W) } else { 0.0 }, "{w}: {left} left, {open:?}");
            assert!(fit.search.is_none_or(|w| w < SEARCH_OPEN_W) || open == fit, "{w}: {fit:?} becomes {open:?}");
        }
    }
    assert!(!views && !field, "the smallest one has room for all");
    assert_eq!(BarFit::of(1000.0, 60.0), BarFit::closed(true, Some(SEARCH_W)));
}
