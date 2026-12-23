// SPDX-License-Identifier: GPL-3.0-only
//! The app with long listings, without a window: each event and frame goes
//! through the app and its widgets as iced's loop sends them, and every frame
//! is looked at before it would be drawn.

use std::time::{Duration, Instant};

use cosmic::Application;
use cosmic::iced::advanced::widget::{Id, Operation, operation};
use cosmic::iced::core::renderer::Headless;
use cosmic::iced::core::{mouse, window as core_window};
use cosmic::iced::runtime::Action;
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Event, Point, Rectangle, Size, Vector};

use super::*;

/// The texts laid out in the listing, each with its bounds in the pane, and
/// the pane's own bounds and offset.
#[derive(Default)]
struct Look {
    pane: Option<(Id, Rectangle, Vector)>,
    texts: Vec<(String, Rectangle)>,
    /// The "Loading…" and "Empty" rows.
    notes: Vec<(String, Rectangle)>,
    /// The items lit by the pointer (or still fading), by name.
    lit: Vec<String>,
    is_lit: bool,
}

struct Reader<'l>(&'l mut Look, Id);

impl Operation for Reader<'_> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        _content: Rectangle,
        translation: Vector,
        _state: &mut dyn operation::Scrollable,
    ) {
        if id == Some(&self.1) {
            self.0.pane = Some((self.1.clone(), bounds, translation));
        }
    }

    fn custom(&mut self, _id: Option<&Id>, _bounds: Rectangle, state: &mut dyn std::any::Any) {
        // An item's highlight comes right before its name.
        if let Some(state) = state.downcast_ref::<motion::HighlightState>() {
            self.0.is_lit = state.hover_alpha_now() > 0.0;
        }
    }

    fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
        if matches!(text, "Loading…" | "Empty") {
            self.0.notes.push((text.to_string(), bounds));
        }
        if text.starts_with("Item ") {
            self.0.texts.push((text.to_string(), bounds));
            if std::mem::take(&mut self.0.is_lit) {
                self.0.lit.push(text.to_string());
            }
        }
    }
}

struct Sim {
    app: App,
    cache: Cache,
    renderer: cosmic::Renderer,
    size: Size,
    at: Point,
    now: Instant,
    /// Frames looked at, and the most rows any had.
    frames: usize,
    most: usize,
    board: identity_tests::Board,
    /// The widget operations asked for: iced's loop may draw a frame before
    /// them (`frame`).
    late: Vec<Box<dyn Operation>>,
    _tokio: tokio::runtime::Runtime,
    _turn: std::sync::MutexGuard<'static, ()>,
}

fn name(i: usize) -> String {
    format!("Item {i:05}.txt")
}

fn items(n: usize) -> Vec<cosmic_files::item::Item> {
    (0..n)
        .map(|i| tab::tests::fake_item(&format!("/tmp/{}", name(i)), &name(i), false, 1, "text/plain"))
        .collect()
}

/// The folder is read, with `items` in it.
fn scan(app: &mut App, items: Vec<cosmic_files::item::Item>) {
    let (tab, scan_gen, n) = (app.tab().id, app.tab().scan_gen, items.len());
    let scan = tab::Scan {
        tab,
        scan_gen,
        items,
        modified: vec!["Today at 03:00".into(); n],
        modified_full: vec![String::new(); n],
        free: None,
    };
    app.tab_mut().scanned(scan, viewprefs::Columns::default());
}

impl Sim {
    fn new(view: View, n: usize) -> Self {
        Self::with(view, items(n))
    }

    fn with(view: View, items: Vec<cosmic_files::item::Item>) -> Self {
        let mut sim = Self::unchecked(view, items);
        sim.frame();
        sim
    }

    fn unchecked(view: View, items: Vec<cosmic_files::item::Item>) -> Self {
        let turn = icons::PACE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        let mut app = args_tests::make_test_app();
        let size = Size::new(1000.0, 700.0);
        (app.window_w, app.window_h) = (size.width, size.height);
        app.core.set_main_window_id(Some(window::Id::unique()));
        app.tab_mut().view = view;
        scan(&mut app, items);
        app.tab_mut().motion = motion::TabMotion::default();
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer");
        Self {
            app,
            cache: Cache::default(),
            renderer,
            size,
            at: Point::new(500.0, 400.0),
            now: Instant::now(),
            frames: 0,
            most: 0,
            board: Default::default(),
            late: Vec::new(),
            _tokio: tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap(),
            _turn: turn,
        }
    }

    /// One pass of `event` over the widgets, then their messages over the
    /// app. Whether there were any.
    fn pass(&mut self, event: Event) -> bool {
        let mut messages = Vec::new();
        let cursor = mouse::Cursor::Available(self.at);
        let mut ui =
            UserInterface::build(Application::view(&self.app), self.size, std::mem::take(&mut self.cache), &mut self.renderer);
        let _ = ui.update(&[event], cursor, &mut self.renderer, &mut self.board, &mut messages);
        self.cache = ui.into_cache();
        let any = !messages.is_empty();
        for message in messages {
            self.send(message);
        }
        any
    }

    fn event(&mut self, event: Event) {
        self.pass(event);
    }

    fn send(&mut self, message: Message) {
        use cosmic::iced::futures::StreamExt as _;
        let _in = self._tokio.enter();
        let task = Application::update(&mut self.app, message);
        let Some(mut stream) = cosmic::iced::runtime::task::into_stream(task) else { return };
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        while let std::task::Poll::Ready(Some(action)) = stream.poll_next_unpin(&mut cx) {
            if let Action::Widget(operation) = action {
                self.late.push(operation);
            }
        }
    }

    /// A frame 16 ms after the last, as iced's loop makes it (three passes at
    /// most), then looked at.
    fn frame(&mut self) {
        self.now = Instant::now().max(self.now + Duration::from_millis(16));
        for _ in 0..3 {
            if !self.pass(Event::Window(core_window::Event::RedrawRequested(self.now))) {
                break;
            }
        }
        self.check();
        for mut operation in std::mem::take(&mut self.late) {
            let mut ui = UserInterface::build(
                Application::view(&self.app),
                self.size,
                std::mem::take(&mut self.cache),
                &mut self.renderer,
            );
            ui.operate(&self.renderer, operation.as_mut());
            self.cache = ui.into_cache();
        }
    }

    fn look(&mut self) -> Look {
        let mut look = Look::default();
        let id = self.app.tab().scroll_id.clone();
        let mut ui =
            UserInterface::build(Application::view(&self.app), self.size, std::mem::take(&mut self.cache), &mut self.renderer);
        ui.operate(&self.renderer, &mut Reader(&mut look, id));
        self.cache = ui.into_cache();
        look
    }

    fn offset(&mut self) -> f32 {
        self.look().pane.unwrap().2.y
    }

    /// Every item the pane shows is there, where it should be.
    fn check(&mut self) {
        let look = self.look();
        let Some((_, pane, offset)) = look.pane else {
            let tab = self.app.tab();
            let (items, visible) = (tab.items.len(), tab.visible.len());
            panic!("frame {}: no listing (tab {}, {items} items, {visible} shown, loading: {})", self.frames, tab.id, tab.loading);
        };
        let there: std::collections::HashMap<&str, f32> =
            look.texts.iter().map(|(t, b)| (t.as_str(), b.y - offset.y)).collect();
        self.frames += 1;
        self.most = self.most.max(look.texts.len());
        let tab = self.app.tab();
        let eff = self.app.effective_layout();
        let (w, inset) = (self.app.content_w(), self.app.header_h());
        if tab.tree_moving() {
            // Rows between two places: next to each other all the same, from
            // the top of the pane to its end or the listing's.
            let pitch = eff.row_h;
            let mut rows: Vec<(f32, &str)> =
                look.texts.iter().chain(&look.notes).map(|(t, b)| (b.y - offset.y - pane.y, t.as_str())).collect();
            rows.retain(|(y, _)| (-pitch..pane.height + pitch).contains(y));
            rows.sort_by(|a, b| a.0.total_cmp(&b.0));
            if let Some(w) = rows.windows(2).find(|w| w[1].0 - w[0].0 >= 1.5 * pitch) {
                panic!("frame {}: a gap between {:?} and {:?} while a folder moves (rows of {pitch})", self.frames, w[0], w[1]);
            }
            let ys: Vec<f32> = rows.iter().map(|r| r.0).collect();
            assert!(ys[0] < inset + 3.0 * pitch && ys[ys.len() - 1] > pane.height - 1.5 * pitch, "frame {}: {ys:?}", self.frames);
            return;
        }
        let mut shown = 0;
        for (pos, rect) in view::shown_rects(tab, &eff, w, inset, offset.y, pane.height) {
            shown += 1;
            let name = tab.item_at(pos).unwrap().display_name.as_str();
            let y = there.get(name).unwrap_or_else(|| panic!("frame {}: a hole at {name}, scrolled to {}", self.frames, offset.y));
            let (top, end) = (pane.y + rect.y - offset.y, pane.y + rect.y + rect.height - offset.y);
            assert!((top - 1.0..end + 1.0).contains(y), "frame {}: {name} at {y}, not in {top}..{end}", self.frames);
        }
        assert!(shown > 3, "frame {}: {shown} items on screen at {}", self.frames, offset.y);
    }

    fn wheel(&mut self, delta: mouse::ScrollDelta) {
        self.event(Event::Mouse(mouse::Event::WheelScrolled { delta }));
    }

    fn point(&mut self, x: f32, y: f32) {
        self.at = Point::new(x, y);
        self.event(Event::Mouse(mouse::Event::CursorMoved { position: self.at }));
    }

    fn key(&mut self, key: cosmic::iced::keyboard::key::Named) {
        self.send(Message::Key(self.app.modifiers, cosmic::iced::keyboard::Key::Named(key)));
    }
}

fn no_holes(view: View, n: usize) {
    use cosmic::iced::keyboard::key::Named;
    let mut sim = Sim::new(view, n);
    // A free wheel at full speed: 6 notches a frame, there and back.
    for way in [-1.0, 1.0] {
        for _ in 0..40 {
            for _ in 0..6 {
                sim.wheel(mouse::ScrollDelta::Lines { x: 0.0, y: way });
            }
            sim.frame();
        }
        for _ in 0..40 {
            sim.frame();
        }
        if way < 0.0 {
            assert!(sim.offset() > 5000.0, "the wheel scrolled to {}", sim.offset());
        }
    }
    // The touchpad, in small and big moves.
    for px in [-7.0, -90.0, -900.0, 2500.0] {
        for _ in 0..12 {
            sim.wheel(mouse::ScrollDelta::Pixels { x: 0.0, y: px });
            sim.frame();
        }
    }
    // The scrollbar's thumb, from end to end in 10 moves, then shaken. From the
    // end: at the top it is under the toolbar.
    sim.key(Named::End);
    for _ in 0..3 {
        sim.frame();
    }
    let pane = sim.look().pane.unwrap().1;
    let x = pane.x + pane.width - 5.0;
    let bottom = sim.offset();
    let y = |k: f32| pane.y + 12.0 + k * (pane.height - 24.0);
    sim.point(x, y(1.0));
    sim.event(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
    let mut seen = Vec::new();
    for k in (0..=10).rev().chain([2, 9, 0, 10, 5]) {
        sim.point(x, y(k as f32 / 10.0));
        sim.frame();
        seen.push(sim.offset());
    }
    assert!(seen[0] > 0.95 * bottom && seen[10] < 0.05 * bottom, "the thumb went through {seen:?} of {bottom}");
    assert!((0.3..0.7).contains(&(seen[15] / bottom)), "the thumb went through {seen:?} of {bottom}");
    sim.event(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
    sim.point(500.0, 400.0);
    // The keyboard, from one end to the other.
    for key in [Named::End, Named::Home, Named::End, Named::ArrowUp, Named::Home, Named::ArrowDown] {
        sim.key(key);
        for _ in 0..3 {
            sim.frame();
        }
    }
    // Zooming with the pointer over the middle of the listing.
    for _ in 0..30 {
        sim.wheel(mouse::ScrollDelta::Lines { x: 0.0, y: -3.0 });
        sim.frame();
    }
    for step in [0, 8, 3, 7, 0, 4] {
        // Not by `apply_zoom`: a test writes no settings.
        let from = sim.app.effective_layout();
        sim.app.prefs.set_zoom(view, step);
        let _ = sim.app.start_zoom(from, Some(Point::new(300.0, 300.0)));
        for _ in 0..6 {
            sim.send(Message::Frame);
            sim.frame();
            std::thread::sleep(Duration::from_millis(8));
        }
    }
    // The window grows under it.
    sim.size = Size::new(1400.0, 1600.0);
    sim.send(Message::WindowSize(sim.app.core.main_window_id().unwrap(), 1400.0, 1600.0));
    sim.frame();
    println!("{view:?} {n}: {} frames, {} names at most", sim.frames, sim.most);
}

#[test]
fn a_long_list_never_shows_a_hole() {
    no_holes(View::List, 20_000);
}

/// Scrolls through the whole listing in jumps a bit longer than the pane.
fn leaf_through(sim: &mut Sim) {
    let vh = sim.look().pane.unwrap().1.height;
    let mut last = -1.0;
    while sim.offset() != last {
        last = sim.offset();
        for _ in 0..4 {
            sim.wheel(mouse::ScrollDelta::Pixels { x: 0.0, y: -vh });
        }
        for _ in 0..30 {
            sim.frame();
        }
    }
}

#[test]
fn a_grouped_listing_has_every_row() {
    grouped(View::List);
    grouped(View::Grid);
}

fn grouped(view: View) {
    let mut sim = Sim::new(view, 900);
    let tab = sim.app.tab_mut();
    for (i, item) in tab.items.iter_mut().enumerate() {
        item.display_name = format!("Item {i:05}.txt");
        if i % 3 == 0 {
            item.mime = "image/png".parse().unwrap();
        }
    }
    sim.app.tab_mut().set_group(groups::GroupBy::Kind);
    assert!(sim.app.tab().groups.len() > 1, "{:?}", sim.app.tab().groups);
    sim.frame();
    leaf_through(&mut sim);
    assert!(sim.offset() > 900.0 * 15.0, "{view:?} {}", sim.offset());
}

#[test]
fn a_folder_opens_and_closes_in_a_long_list() {
    let mut listing = items(5000);
    listing[40] = tab::tests::fake_item("/tmp/Item 00040.txt", "Item 00040.txt", true, 3, "inode/directory");
    listing[41] = tab::tests::fake_item("/tmp/Item 00041.txt", "Item 00041.txt", true, 0, "inode/directory");
    let mut sim = Sim::with(View::List, listing);
    sim.app.tab_mut().tree_pref = true;
    sim.app.tab_mut().refilter();
    for (folder, inside) in [("/tmp/Item 00040.txt", 700), ("/tmp/Item 00041.txt", 0)] {
        let folder = std::path::Path::new(folder);
        let tab::ToggleExpandOutcome::Expanded(req) = sim.app.tab_mut().toggle_expand(folder) else {
            panic!("{folder:?} did not open");
        };
        // "Loading…" under it.
        sim.frame();
        let items = (0..inside)
            .map(|i| {
                let name = format!("Item {i:05} inside.txt");
                tab::tests::fake_item(&folder.join(&name).to_string_lossy(), &name, false, 1, "text/plain")
            })
            .collect::<Vec<_>>();
        let scan = tab::FolderScan {
            tab: req.tab,
            scan_gen: req.scan_gen,
            child_gen: req.child_gen,
            folder: req.folder,
            modified: vec![String::new(); inside],
            modified_full: vec![String::new(); inside],
            items,
            animate: true,
        };
        assert!(sim.app.tab_mut().folder_scanned(scan, viewprefs::Columns::default()).is_some());
        for k in 0..60 {
            sim.send(Message::Frame);
            if k == 5 {
                sim.wheel(mouse::ScrollDelta::Pixels { x: 0.0, y: -200.0 });
            }
            sim.frame();
            std::thread::sleep(Duration::from_millis(8));
        }
        assert!(!sim.app.tab().tree_moving());
    }
    assert_eq!(sim.app.tab().visible.len(), 5700);
    assert_eq!(sim.app.tab().placeholders()[..], [701]);
    for _ in 0..30 {
        sim.wheel(mouse::ScrollDelta::Lines { x: 0.0, y: -4.0 });
        sim.frame();
    }
    sim.key(cosmic::iced::keyboard::key::Named::Home);
    sim.app.tab_mut().collapse_folder(std::path::Path::new("/tmp/Item 00040.txt"));
    for _ in 0..60 {
        sim.send(Message::Frame);
        sim.frame();
        std::thread::sleep(Duration::from_millis(8));
    }
    assert_eq!((sim.app.tab().tree_moving(), sim.app.tab().visible.len()), (false, 5000));
}

#[test]
fn a_name_being_edited_stays_while_scrolled_away() {
    /// The text fields there are, focused or not, by id.
    #[derive(Default)]
    struct Fields(Vec<(Id, bool)>);
    impl Operation for Fields {
        fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
            operate(self);
        }
        fn focusable(&mut self, id: Option<&Id>, _: Rectangle, state: &mut dyn operation::Focusable) {
            if let Some(id) = id {
                self.0.push((id.clone(), state.is_focused()));
            }
        }
    }
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, 3000);
        let id = widget::Id::unique();
        sim.app.tab_mut().rename = Some(tab::Rename {
            from: "/tmp/Item 00004.txt".into(),
            text: "half a na".into(),
            id: id.clone(),
            opened: Instant::now(),
        });
        let mut focus = operation::focusable::focus::<()>(id.clone());
        let focused = |sim: &mut Sim, with: Option<&mut dyn Operation>| {
            let mut ui = UserInterface::build(
                Application::view(&sim.app),
                sim.size,
                std::mem::take(&mut sim.cache),
                &mut sim.renderer,
            );
            if let Some(operation) = with {
                ui.operate(&sim.renderer, operation);
            }
            let mut fields = Fields::default();
            ui.operate(&sim.renderer, &mut fields);
            sim.cache = ui.into_cache();
            fields.0.into_iter().find(|(i, _)| *i == id).map(|(_, f)| f)
        };
        assert_eq!(focused(&mut sim, Some(&mut focus)), Some(true), "{view:?}");
        for _ in 0..60 {
            sim.wheel(mouse::ScrollDelta::Pixels { x: 0.0, y: -900.0 });
            sim.now = Instant::now().max(sim.now + Duration::from_millis(16));
            sim.pass(Event::Window(core_window::Event::RedrawRequested(sim.now)));
        }
        assert!(sim.offset() > 5000.0);
        assert_eq!(focused(&mut sim, None), Some(true), "{view:?}: the field lost the keyboard");
        // What is typed there goes into the same name, and it is still there
        // when its row comes back.
        use cosmic::iced::keyboard;
        let key = keyboard::Key::Character("x".into());
        sim.event(Event::Keyboard(keyboard::Event::KeyPressed {
            key: key.clone(),
            modified_key: key,
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::KeyX),
            location: keyboard::Location::Standard,
            modifiers: Default::default(),
            text: Some("x".into()),
            repeat: false,
        }));
        let being = |sim: &Sim| {
            let rename = sim.app.tab().rename.as_ref().expect("the name being edited");
            assert_eq!(rename.from, PathBuf::from("/tmp/Item 00004.txt"));
            rename.text.clone()
        };
        let text = being(&sim);
        assert!(text.contains('x') && text != "half a na", "{view:?}: {text}");
        for _ in 0..70 {
            sim.wheel(mouse::ScrollDelta::Pixels { x: 0.0, y: 900.0 });
            sim.now = Instant::now().max(sim.now + Duration::from_millis(16));
            sim.pass(Event::Window(core_window::Event::RedrawRequested(sim.now)));
        }
        assert_eq!((sim.offset(), focused(&mut sim, None)), (0.0, Some(true)), "{view:?}");
        assert_eq!(being(&sim), text, "{view:?}");
    }
}

#[test]
fn a_long_grid_never_shows_a_hole() {
    no_holes(View::Grid, 20_000);
}

#[test]
fn a_listing_builds_as_many_rows_however_long_it_is() {
    let most = |view: View, n: usize| {
        let mut sim = Sim::new(view, n);
        for _ in 0..10 {
            sim.wheel(mouse::ScrollDelta::Lines { x: 0.0, y: -2.0 });
            sim.frame();
        }
        sim.most
    };
    for view in [View::List, View::Grid] {
        let few = most(view, 3000);
        assert_eq!(few, most(view, 20_000), "{view:?}");
        assert!(few < 80, "{view:?}: {few}");
    }
}

/// How long a frame takes with 50 to 20 000 items, whatever is done.
/// Times: by hand, on a release build and a machine with nothing else on.
#[test]
#[ignore = "measures times"]
fn a_frame_costs_the_same_however_long_the_listing_is() {
    for view in [View::List, View::Grid] {
        let mut base = std::collections::HashMap::new();
        for n in [50, 500, 1200, 5000, 20_000] {
            let mut sim = Sim::new(view, n);
            for what in ["still", "zoom", "scroll", "select", "pointer", "select all"] {
                let mut times = Vec::new();
                for k in 0..40usize {
                    match what {
                        "zoom" if k % 14 == 0 => {
                            let from = sim.app.effective_layout();
                            sim.app.prefs.set_zoom(view, [5, 3, 4][k / 14]);
                            let _ = sim.app.start_zoom(from, Some(Point::new(300.0, 300.0)));
                        }
                        "select all" if k == 0 => sim.app.tab_mut().select_all(),
                        _ => {}
                    }
                    let start = Instant::now();
                    match what {
                        "zoom" => sim.send(Message::Frame),
                        "scroll" => sim.wheel(mouse::ScrollDelta::Pixels { x: 0.0, y: if k < 20 { -40.0 } else { 40.0 } }),
                        "select" => sim.key(if k % 2 == 0 {
                            cosmic::iced::keyboard::key::Named::ArrowDown
                        } else {
                            cosmic::iced::keyboard::key::Named::ArrowUp
                        }),
                        "pointer" => sim.point(500.0, 300.0 + k as f32),
                        _ => {}
                    }
                    sim.now = Instant::now().max(sim.now + Duration::from_millis(16));
                    for _ in 0..3 {
                        if !sim.pass(Event::Window(core_window::Event::RedrawRequested(sim.now))) {
                            break;
                        }
                    }
                    times.push(start.elapsed().as_secs_f64() * 1000.0);
                    if what == "zoom" {
                        std::thread::sleep(Duration::from_millis(12));
                    }
                }
                sim.app.tab_mut().selected.clear();
                times.sort_by(f64::total_cmp);
                let (mid, worst) = (times[times.len() / 2], times[times.len() - 2]);
                let of = *base.entry(what).or_insert(mid);
                println!("TIMES {view:?} {n:5} {what:10} {mid:6.2} ms, worst {worst:6.2}, {:.2}x", mid / of);
            }
        }
    }
}

/// The pointer over an item while a zoom gives the grid other columns: only
/// the items it has been over are lit, wherever the cells move.
#[test]
fn the_highlight_follows_the_items_when_the_columns_change() {
    let mut sim = Sim::new(View::Grid, 3000);
    for _ in 0..12 {
        sim.wheel(mouse::ScrollDelta::Pixels { x: 0.0, y: -200.0 });
        sim.frame();
    }
    sim.point(700.0, 400.0);
    // What the scrolling passed over goes out first.
    for _ in 0..30 {
        sim.frame();
        std::thread::sleep(Duration::from_millis(12));
    }
    let columns = |sim: &Sim| view::grid_columns(&sim.app.effective_layout(), sim.app.content_w());
    let under = |sim: &mut Sim| {
        let (_, pane, offset) = sim.look().pane.unwrap();
        let at = Point::new(sim.at.x - pane.x, sim.at.y - pane.y + offset.y);
        let (eff, w, inset) = (sim.app.effective_layout(), sim.app.content_w(), sim.app.header_h());
        view::shown_rects(sim.app.tab(), &eff, w, inset, offset.y, pane.height)
            .into_iter()
            .find(|(_, r)| r.contains(at))
            .map(|(pos, _)| sim.app.tab().item_at(pos).unwrap().display_name.clone())
    };
    let mut been: Vec<String> = Vec::new();
    let before = columns(&sim);
    let mut seen = 0;
    for step in [4, 7, 5, 9, 2] {
        let from = sim.app.effective_layout();
        sim.app.prefs.set_zoom(View::Grid, step);
        let from_here = Some(Point::new(700.0 - 260.0, 400.0));
        let _ = sim.app.start_zoom(from, from_here);
        for _ in 0..20 {
            sim.send(Message::Frame);
            been.extend(under(&mut sim));
            sim.frame();
            been.extend(under(&mut sim));
            let lit = sim.look().lit;
            seen += lit.len();
            for name in &lit {
                assert!(been.contains(name), "step {step}: {name} is lit, the pointer was only over {been:?}");
            }
            std::thread::sleep(Duration::from_millis(12));
        }
    }
    assert!(seen > 0, "nothing was ever lit");
    assert_ne!(before, columns(&sim));
}

/// A search empties the listing: nothing worked out of the last one stays.
#[test]
fn a_search_starts_without_the_last_listing() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, 500);
        sim.app.tab_mut().set_group(groups::GroupBy::Name);
        sim.frame();
        let (eff, w) = (sim.app.effective_layout(), sim.app.content_w());
        assert!(view::rows(sim.app.tab(), &eff, w).height() > 1000.0);
        // Twice: a search again, over the results of the first.
        for _ in 0..2 {
            let (rev, sizes) = (sim.app.tab().rev, sim.app.sizes);
            assert!(sim.app.tab_mut().start_search("a".into(), sizes));
            let tab = sim.app.tab();
            assert!(tab.rev > rev && tab.groups.is_empty());
            assert_eq!((view::rows(tab, &eff, w).count(), tab.placeholders().len()), (0, 0), "{view:?}");
            view::sized_columns(tab, sim.app.prefs.columns, sim.app.prefs.sort);
            let found = items(500);
            let found = found.into_iter().map(|item| (item, String::new())).collect();
            let scan_gen = sim.app.tab().scan_gen;
            assert!(sim.app.tab_mut().append_search_items(scan_gen, found, viewprefs::Columns::default()));
            let tab = sim.app.tab();
            let rows = view::rows(tab, &eff, w);
            assert!(rows.count() > 0, "{view:?}");
            view::sized_columns(tab, sim.app.prefs.columns, sim.app.prefs.sort);
        }
    }
}

/// Each tab shows its own rows from its first frame, where it was left.
#[test]
fn a_tab_shows_its_rows_where_it_was_left() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, 5000);
        sim.key(cosmic::iced::keyboard::key::Named::End);
        sim.frame();
        let end = sim.offset();
        assert!(end > 5000.0);
        let _ = sim.app.new_tab(Location::Path("/tmp".into()), Vec::new());
        sim.app.tab_mut().view = view;
        scan(&mut sim.app, items(3000));
        sim.send(Message::Frame);
        sim.frame();
        assert_eq!(sim.offset(), 0.0, "{view:?}");
        for (tab, at) in [(0, end), (1, 0.0), (0, end)] {
            sim.send(Message::TabActivate(tab));
            sim.frame();
            assert_eq!(sim.offset(), at, "{view:?}: tab {tab}");
        }
    }
}

/// The thumbnails asked for are of what is around the viewport, whatever the
/// groups before it; one scrolled away before its turn gives it up.
#[test]
fn the_thumbnails_are_of_what_is_near() {
    let mut photos = Vec::new();
    // Many groups of one: rows far from full.
    for i in 0..26u8 {
        let letter = char::from(b'A' + i);
        let mut photo = tab::tests::fake_item(&format!("/tmp/{letter}.png"), &format!("{letter}.png"), false, 1, "image/png");
        // Only a real file has a thumbnail.
        let metadata = std::fs::metadata(std::env::current_exe().unwrap()).unwrap();
        photo.metadata = cosmic_files::item::ItemMetadata::Path { metadata, children_opt: None };
        photos.push(photo);
    }
    let mut sim = Sim::unchecked(View::Grid, photos);
    sim.app.tab_mut().set_group(groups::GroupBy::Name);
    let (eff, w) = (sim.app.effective_layout(), sim.app.content_w());
    let near = |sim: &Sim, c: char| thumbs::is_near(sim.app.tab().id, format!("/tmp/{c}.png").as_ref());
    let _ = thumbs::request_visible(sim.app.tab_mut(), &eff, w, 700.0, 1.0);
    assert!(near(&sim, 'A') && !near(&sim, 'Z'));
    let end = view::rows(sim.app.tab(), &eff, w).height() - 700.0;
    sim.app.tab_mut().scroll_y = end;
    let _ = thumbs::request_visible(sim.app.tab_mut(), &eff, w, 700.0, 1.0);
    assert!(near(&sim, 'Z') && near(&sim, 'Y') && !near(&sim, 'A'));
}

/// Home is the first item and End the last, also when nothing was chosen yet.
#[test]
fn home_and_end_go_to_the_ends() {
    use cosmic::iced::keyboard::key::Named::{ArrowDown, ArrowUp, End, Home};
    let shift = cosmic::iced::keyboard::Modifiers::SHIFT;
    for view in [View::List, View::Grid] {
        for (key, with_shift, want) in [
            (Home, false, 0..1),
            (End, false, 499..500),
            (Home, true, 0..1),
            (End, true, 0..500),
            (ArrowDown, false, 0..1),
            (ArrowDown, true, 0..1),
            (ArrowUp, false, 499..500),
            (ArrowUp, true, 499..500),
        ] {
            let mut sim = Sim::new(view, 500);
            if with_shift {
                sim.app.modifiers = shift;
            }
            sim.key(key);
            sim.frame();
            assert_eq!(sim.app.tab().selected, want.collect(), "{view:?} {key:?} shift {with_shift}");
        }
        // From an item in the middle.
        let mut sim = Sim::new(view, 500);
        sim.app.tab_mut().click(200, false, false);
        sim.app.modifiers = shift;
        sim.key(End);
        assert_eq!(sim.app.tab().selected, (200..500).collect());
        sim.key(Home);
        assert_eq!(sim.app.tab().selected, (0..201).collect());
        sim.app.modifiers = Default::default();
        sim.key(Home);
        assert_eq!(sim.app.tab().selected, (0..1).collect());
    }
}

/// A drag whose row is no longer built when it starts, and more of it while
/// it lasts: all of the selection goes, and its end is heard.
#[test]
fn a_drag_outlives_the_row_it_started_on() {
    use cosmic::iced::clipboard::dnd::{DndEvent, SourceEvent};
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, 3000);
        let (_, pane, _) = sim.look().pane.unwrap();
        let (name, at) = {
            let texts = sim.look().texts;
            let inside = |b: &Rectangle| (pane.y + 250.0..pane.y + 450.0).contains(&b.y);
            let (name, b) = texts.into_iter().find(|(_, b)| inside(b)).unwrap();
            (name, Point::new(b.x + 10.0, b.y + b.height / 2.0))
        };
        let pos = (0..3000).find(|&p| sim.app.tab().item_at(p).unwrap().display_name == name).unwrap();
        for (k, p) in [0, pos, 2999].into_iter().enumerate() {
            sim.app.tab_mut().click(p, k > 0, false);
        }
        sim.point(at.x, at.y);
        sim.event(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
        let away = |sim: &mut Sim| {
            for _ in 0..20 {
                sim.wheel(mouse::ScrollDelta::Pixels { x: 0.0, y: -900.0 });
                sim.frame();
            }
        };
        away(&mut sim);
        assert!(!sim.look().texts.iter().any(|(t, _)| *t == name), "{view:?}: {name} is still built");
        sim.point(at.x + 20.0, at.y);
        let ends = [0, 2999].map(|p| sim.app.tab().item_at(p).unwrap().display_name.clone());
        assert_eq!(sim.board.0, [vec![name, ends[0].clone(), ends[1].clone()]], "{view:?}");
        away(&mut sim);
        assert!(sim.app.own_drag);
        sim.event(Event::Dnd(DndEvent::Source(SourceEvent::Finished)));
        assert!(!sim.app.own_drag, "{view:?}: the end of the drag was lost");
    }
}

/// A long Shift+click and Ctrl+A take also what is not built, and what is
/// chosen stays the same files when others come before them.
#[test]
fn what_is_out_of_sight_is_chosen_too() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, 3000);
        sim.app.tab_mut().click(3, false, false);
        for _ in 0..30 {
            sim.wheel(mouse::ScrollDelta::Pixels { x: 0.0, y: -900.0 });
            sim.frame();
        }
        let (name, at) = in_the_middle(&mut sim);
        let built = sim.look().texts.len();
        sim.app.modifiers = cosmic::iced::keyboard::Modifiers::SHIFT;
        sim.point(at.x, at.y);
        for button in [mouse::Event::ButtonPressed, mouse::Event::ButtonReleased] {
            sim.event(Event::Mouse(button(mouse::Button::Left)));
        }
        let pos = place(&sim, &name);
        assert_eq!(sim.app.tab().selected, (3..pos + 1).collect(), "{view:?}: up to {name}");
        assert!(pos > 3 * built, "{view:?}: {pos} items chosen, {built} built");
        let chosen = sim.app.tab().selected_paths();
        // Three files come before them all, and the listing turns around.
        let mut more = items(3000);
        for k in 0..3 {
            let name = format!("Item 0000{k}a.txt");
            more.push(tab::tests::fake_item(&format!("/tmp/{name}"), &name, false, 1, "text/plain"));
        }
        scan(&mut sim.app, more);
        sim.frame();
        assert_eq!(sim.app.tab().selected_paths(), chosen, "{view:?}");
        let mut sort = sim.app.tab().sort;
        sort.ascending = !sort.ascending;
        sim.app.tab_mut().set_sort(sort);
        sim.frame();
        let mut turned = sim.app.tab().selected_paths();
        turned.sort();
        assert_eq!(turned, chosen, "{view:?}");
        let control = cosmic::iced::keyboard::Modifiers::CTRL;
        sim.app.modifiers = control;
        sim.send(Message::Key(control, cosmic::iced::keyboard::Key::Character("a".into())));
        assert_eq!(sim.app.tab().selected_paths().len(), 3003, "{view:?}");
    }
}

/// A rubber band held at the edge scrolls, and has every item it went over,
/// also those no longer built.
#[test]
fn a_rubber_band_takes_what_it_scrolled_past() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, 3000);
        let (_, pane, _) = sim.look().pane.unwrap();
        // Off every name: past them in the list, before them in the grid.
        let (from, to) = match view {
            View::List => (pane.x + pane.width - 40.0, pane.x + 40.0),
            View::Grid => (pane.x + 4.0, pane.x + pane.width - 40.0),
        };
        sim.point(from, pane.y + 200.0);
        sim.event(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
        sim.point(to, pane.y + pane.height - 3.0);
        for _ in 0..200 {
            sim.frame();
        }
        let offset = sim.offset();
        assert!(offset > 2000.0, "{view:?}: scrolled to {offset}");
        let selected = sim.app.tab().selected.clone();
        let (first, last) = (*selected.first().unwrap(), *selected.last().unwrap());
        assert_eq!(selected.len(), last - first + 1, "{view:?}: {first} to {last}");
        let texts = sim.look().texts;
        let built = |pos: usize| {
            let name = &sim.app.tab().item_at(pos).unwrap().display_name;
            texts.iter().any(|(t, _)| t == name)
        };
        assert!(!built(first) && built(last), "{view:?}: {first} to {last}");
        sim.event(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
        sim.frame();
        assert_eq!(sim.app.tab().selected, selected, "{view:?}: let go");
    }
}

/// An item in the middle of the pane, and a point on its name.
fn in_the_middle(sim: &mut Sim) -> (String, Point) {
    let look = sim.look();
    let (_, pane, offset) = look.pane.unwrap();
    let y = |b: &Rectangle| b.y - offset.y + b.height / 2.0;
    let inside = |b: &Rectangle| (pane.y + 250.0..pane.y + 450.0).contains(&y(b));
    let (name, b) = look.texts.into_iter().find(|(_, b)| inside(b)).unwrap();
    (name, Point::new(b.x + 10.0, y(&b)))
}

fn place(sim: &Sim, name: &str) -> usize {
    let tab = sim.app.tab();
    (0..tab.visible.len()).find(|&pos| tab.item_at(pos).unwrap().display_name == name).unwrap()
}
