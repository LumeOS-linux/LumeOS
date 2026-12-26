// SPDX-License-Identifier: GPL-3.0-only
//! What is dragged, dropped onto, selected or opened stays the file the user
//! pointed at when the listing changes in the middle. The real app without a
//! window: events and frames go through its widgets as iced's loop sends them.

use cosmic::Application;
use cosmic::iced::advanced::clipboard::DynIconSurface;
use cosmic::iced::advanced::widget::{Id, Operation, operation};
use cosmic::iced::clipboard::dnd::{DndAction, DndEvent, OfferEvent, SourceEvent};
use cosmic::iced::core::renderer::Headless;
use cosmic::iced::core::{clipboard, mouse, window as core_window};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Event, Point, Rectangle, Size, Vector};

use super::*;

/// The files of the drags started, by name.
#[derive(Default)]
struct Board(Vec<Vec<String>>);

impl clipboard::Clipboard for Board {
    fn read(&self, _: clipboard::Kind) -> Option<String> {
        None
    }
    fn write(&mut self, _: clipboard::Kind, _: String) {}
    fn start_dnd(
        &mut self,
        _internal: bool,
        _source: Option<clipboard::DndSource>,
        _icon: Option<DynIconSurface>,
        content: Box<dyn cosmic::iced::clipboard::mime::AsMimeTypes + Send + 'static>,
        _actions: DndAction,
    ) {
        let uris = content.as_bytes("text/uri-list").expect("the files").into_owned();
        let uris = String::from_utf8(uris).unwrap();
        self.0.push(uris.lines().map(|l| l.rsplit('/').next().unwrap().replace("%20", " ")).collect());
    }
}

/// The names laid out in the listing and where they are in the window.
#[derive(Default)]
struct Look {
    pane: Option<(Rectangle, Vector)>,
    names: Vec<(String, Rectangle)>,
    /// The groups' headers.
    heads: Vec<(String, Rectangle)>,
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
            self.0.pane = Some((bounds, translation));
        }
    }

    fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
        // The names the tests give: "Item 012", or "A 1" in the group "A".
        let letter = text.chars().next().is_some_and(|c| c.is_ascii_uppercase());
        if text.starts_with("Item ") || (letter && text.len() == 3 && text.as_bytes()[1] == b' ') {
            self.0.names.push((text.to_string(), bounds));
        } else if letter && text.len() == 1 {
            self.0.heads.push((text.to_string(), bounds));
        }
    }
}

struct Sim {
    app: App,
    cache: Cache,
    renderer: cosmic::Renderer,
    at: Point,
    board: Board,
    /// Where the last drop went (it is not carried out).
    dropped: Option<dnd::DropTo>,
    dir: PathBuf,
    folders: bool,
    _tokio: tokio::runtime::Runtime,
    _turn: std::sync::MutexGuard<'static, ()>,
}

const SIZE: Size = Size::new(1000.0, 1000.0);

impl Drop for Sim {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Sim {
    /// A scratch folder of 200 files (or folders), open.
    fn new(view: View, folders: bool) -> Self {
        aim::forget();
        let turn = icons::PACE_TURN.lock().unwrap_or_else(|e| e.into_inner());
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("lume-files-identity-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let flags = Flags {
            layout: Layout::default(),
            layout_from_settings: false,
            paths: vec![target::Target::Path(dir.clone())],
            settings: gsettings::Settings::default(),
            chooser: None,
        };
        let (mut app, _) = <App as cosmic::Application>::init(Core::default(), flags);
        (app.window_w, app.window_h) = (SIZE.width, SIZE.height);
        app.core.set_main_window_id(Some(window::Id::unique()));
        app.tab_mut().view = view;
        let new = <cosmic::Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let mut sim = Self {
            app,
            cache: Cache::default(),
            renderer: cosmic::iced::futures::executor::block_on(new).expect("tiny-skia renderer"),
            at: Point::ORIGIN,
            board: Board::default(),
            dropped: None,
            dir,
            folders,
            _tokio: tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap(),
            _turn: turn,
        };
        let names: Vec<String> = (0..200).map(name).collect();
        for name in &names {
            let path = sim.dir.join(name);
            if folders { std::fs::create_dir(path).unwrap() } else { std::fs::write(path, b"x").unwrap() }
        }
        sim.scan(&names);
        sim.frame();
        sim
    }

    /// The folder is read, with `names` in it.
    fn scan(&mut self, names: &[String]) {
        let (n, mime) = (names.len(), if self.folders { "inode/directory" } else { "text/plain" });
        let item = |name: &String| {
            tab::tests::fake_item(self.dir.join(name).to_str().unwrap(), name, self.folders, 1, mime)
        };
        let scan = tab::Scan {
            tab: self.app.tab().id,
            scan_gen: self.app.tab().scan_gen,
            items: names.iter().map(item).collect(),
            modified: vec![String::new(); n],
            modified_full: vec![String::new(); n],
            free: None,
        };
        self.app.tab_mut().scanned(scan, viewprefs::Columns::default());
        self.app.tab_mut().motion = motion::TabMotion::default();
    }

    /// The listing the other way around, as a sort or a rescan moves it.
    fn turn_around(&mut self) {
        let mut sort = self.app.tab().sort;
        sort.ascending = !sort.ascending;
        self.app.tab_mut().set_sort(sort);
    }

    fn ui<T>(&mut self, with: impl FnOnce(&mut UserInterface<'_, Message, cosmic::Theme, cosmic::Renderer>, &mut cosmic::Renderer, &mut Board) -> T) -> T {
        let mut ui =
            UserInterface::build(Application::view(&self.app), SIZE, std::mem::take(&mut self.cache), &mut self.renderer);
        let out = with(&mut ui, &mut self.renderer, &mut self.board);
        self.cache = ui.into_cache();
        out
    }

    fn send(&mut self, message: Message) {
        let _in = self._tokio.enter();
        let _ = Application::update(&mut self.app, message);
    }

    /// What the widgets ask for at `event`, not heard yet.
    fn asked(&mut self, event: Event) -> Vec<Message> {
        let cursor = mouse::Cursor::Available(self.at);
        self.ui(|ui, renderer, board| {
            let mut messages = Vec::new();
            let _ = ui.update(&[event], cursor, renderer, board, &mut messages);
            messages
        })
    }

    fn event(&mut self, event: Event) {
        let messages = self.asked(event);
        for message in messages {
            match message {
                Message::FileDrop(to, ..) => self.dropped = Some(to),
                message => self.send(message),
            }
        }
    }

    fn frame(&mut self) {
        self.event(Event::Window(core_window::Event::RedrawRequested(Instant::now())));
    }

    fn point(&mut self, at: Point) {
        self.at = at;
        self.event(Event::Mouse(mouse::Event::CursorMoved { position: at }));
    }

    fn press(&mut self, at: Point) {
        self.point(at);
        self.event(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
    }

    /// The scrolling the app asks of the listing.
    fn scroll(&mut self, task: Task<Message>) {
        use cosmic::iced::futures::StreamExt as _;
        let Some(mut stream) = cosmic::iced::runtime::task::into_stream(task) else { return };
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        while let std::task::Poll::Ready(Some(action)) = stream.poll_next_unpin(&mut cx) {
            if let cosmic::iced::runtime::Action::Widget(mut operation) = action {
                self.ui(|ui, renderer, _| ui.operate(renderer, operation.as_mut()));
            }
        }
    }

    fn look(&mut self) -> Look {
        let (mut look, id) = (Look::default(), view::listing_id());
        self.ui(|ui, renderer, _| ui.operate(renderer, &mut Reader(&mut look, id)));
        look
    }

    /// The items wholly in sight, each with a point on its name.
    fn shown(&mut self) -> Vec<(String, Point)> {
        let look = self.look();
        let (pane, offset) = look.pane.expect("the listing");
        let top = pane.y + self.app.header_h() + 40.0;
        look.names
            .into_iter()
            .map(|(name, b)| (name, Point::new(b.x + 10.0, b.y + b.height / 2.0 - offset.y)))
            .filter(|(_, p)| (top..pane.y + pane.height - 40.0).contains(&p.y))
            .collect()
    }

    fn middle(&mut self) -> (String, Point) {
        let shown = self.shown();
        shown[shown.len() / 2].clone()
    }

    /// The item at `at`, which one of `shown` is at.
    fn there(&mut self, at: Point) -> String {
        let shown = self.shown();
        shown.into_iter().find(|(_, p)| (p.x - at.x).abs() < 2.0 && (p.y - at.y).abs() < 2.0).expect("an item there").0
    }

    fn pos(&self, name: &str) -> usize {
        let tab = self.app.tab();
        (0..tab.visible.len()).find(|&pos| tab.item_at(pos).unwrap().display_name == name).unwrap()
    }

    fn selected(&self) -> Vec<String> {
        let mut names: Vec<String> = self.app.tab().selected_items().map(|item| item.display_name.clone()).collect();
        names.sort();
        names
    }

    fn folder(&self, name: &str) -> Option<dnd::DropTo> {
        Some(dnd::DropTo::Folder(self.dir.join(name)))
    }
}

fn name(i: usize) -> String {
    format!("Item {i:03}")
}

/// A drag over the pane, from another window or our own.
struct Over(u128);

impl Over {
    fn new(sim: &mut Sim) -> Self {
        let rects = sim.ui(|ui, renderer, _| ui.dnd_rectangles(0, renderer).into_rectangles());
        // The largest: the sidebar's rows are the others.
        let area = |r: &&cosmic::iced::clipboard::dnd::DndDestinationRectangle| r.rectangle.width * r.rectangle.height;
        Self(rects.iter().max_by(|a, b| area(a).total_cmp(&area(b))).expect("the pane's").id)
    }

    fn offer(&self, sim: &mut Sim, event: OfferEvent<cosmic::iced::clipboard::dnd::DndSurface>) {
        sim.event(Event::Dnd(DndEvent::Offer(Some(self.0), event)));
    }

    fn at(&self, sim: &mut Sim, at: Point) {
        self.offer(sim, OfferEvent::Motion { x: at.x.into(), y: at.y.into() });
    }

    /// Off the pane and on it again at `at`, as when its rectangles change.
    fn again(&self, sim: &mut Sim, at: Point) {
        self.offer(sim, OfferEvent::LeaveDestination);
        self.at(sim, at);
    }

    fn let_go(&self, sim: &mut Sim) {
        self.offer(sim, OfferEvent::SelectedAction(DndAction::Move));
        self.offer(sim, OfferEvent::Drop);
    }

    /// The files come: where they go.
    fn data(&self, sim: &mut Sim) -> Option<dnd::DropTo> {
        self.offer(sim, OfferEvent::Data { data: b"file:///x/a\r\n".to_vec(), mime_type: "text/uri-list".into() });
        sim.dropped.take()
    }
}

#[test]
fn a_drag_takes_the_file_pressed() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, false);
        let (name, at) = sim.middle();
        sim.press(at);
        sim.turn_around();
        sim.frame();
        assert_ne!(sim.there(at), name);
        sim.point(Point::new(at.x + 20.0, at.y));
        assert_eq!(sim.board.0, [vec![name.clone()]], "{view:?}");
        assert_eq!(sim.selected(), [name], "{view:?}");
        assert!(sim.app.own_drag);
        sim.event(Event::Dnd(DndEvent::Source(SourceEvent::Finished)));
        assert!(!sim.app.own_drag);
    }
}

#[test]
fn a_drag_takes_the_selection_wherever_it_went() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, false);
        let (pressed, at) = sim.middle();
        for (k, name) in [name(0), pressed.clone(), name(199)].iter().enumerate() {
            let pos = sim.pos(name);
            sim.app.tab_mut().click(pos, k > 0, false);
        }
        sim.press(at);
        sim.turn_around();
        sim.frame();
        sim.point(Point::new(at.x + 20.0, at.y));
        assert_eq!(sim.board.0.len(), 1, "{view:?}");
        let mut files = sim.board.0[0].clone();
        assert_eq!(files[0], pressed, "{view:?}: the one pressed is in front");
        files.sort();
        assert_eq!(files, [name(0), pressed, name(199)], "{view:?}");
    }
}

#[test]
fn a_file_that_went_away_is_not_dragged() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, false);
        let (gone, at) = sim.middle();
        sim.press(at);
        let rest: Vec<String> = (0..200).map(name).filter(|n| *n != gone).collect();
        sim.scan(&rest);
        sim.frame();
        sim.point(Point::new(at.x + 20.0, at.y));
        assert!(sim.board.0.is_empty(), "{view:?}: {:?} went for {gone}", sim.board.0);
        assert!(!sim.app.own_drag && sim.selected().is_empty());
    }
}

/// The files come some time after the button is let go.
#[test]
fn a_drop_goes_into_the_folder_it_was_let_go_on() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, true);
        let over = Over::new(&mut sim);
        let (folder, at) = sim.middle();
        over.at(&mut sim, at);
        over.let_go(&mut sim);
        sim.turn_around();
        sim.frame();
        assert_eq!(over.data(&mut sim), sim.folder(&folder), "{view:?}");
    }
}

/// Another folder comes under a drag that stands still: a drop does nothing
/// until the drag moves.
#[test]
fn a_drop_does_not_go_into_a_folder_that_came_under_it() {
    for view in [View::List, View::Grid] {
        for frame in [true, false] {
            let mut sim = Sim::new(view, true);
            let over = Over::new(&mut sim);
            let (_, at) = sim.middle();
            over.at(&mut sim, at);
            sim.turn_around();
            if frame {
                sim.frame();
            }
            over.let_go(&mut sim);
            assert_eq!(over.data(&mut sim), None, "{view:?}, a frame between: {frame}");
            // Nor when the compositor tells the same place again.
            for (again, moves) in [(true, 0), (false, 1), (true, 3)] {
                over.at(&mut sim, Point::new(at.x + 40.0, at.y));
                over.at(&mut sim, at);
                sim.turn_around();
                sim.frame();
                if again {
                    over.again(&mut sim, at);
                }
                for _ in 0..moves {
                    over.at(&mut sim, at);
                    sim.frame();
                }
                over.let_go(&mut sim);
                assert_eq!(over.data(&mut sim), None, "{view:?}, told again: off and on {again}, {moves} motions");
            }

            let there = sim.there(at);
            over.at(&mut sim, Point::new(at.x + 1.0, at.y));
            over.let_go(&mut sim);
            assert_eq!(over.data(&mut sim), sim.folder(&there), "{view:?}");
        }
    }
}

/// A drag that left the window, or that never told how it ended, says nothing
/// of the next one: it is dropped on what it came to, at the same place too.
#[test]
fn a_new_drag_at_the_same_place_is_a_movement() {
    for view in [View::List, View::Grid] {
        for pressed in [false, true] {
            let mut sim = Sim::new(view, true);
            let over = Over::new(&mut sim);
            let (_, at) = sim.middle();
            over.at(&mut sim, at);
            if pressed {
                over.offer(&mut sim, OfferEvent::LeaveDestination);
                sim.press(at);
                sim.event(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
            } else {
                sim.event(Event::Dnd(DndEvent::Offer(None, OfferEvent::Leave)));
            }
            sim.turn_around();
            sim.frame();
            let there = sim.there(at);
            over.at(&mut sim, at);
            over.let_go(&mut sim);
            assert_eq!(over.data(&mut sim), sim.folder(&there), "{view:?}, a press between: {pressed}");
        }
    }
}

/// A drag dropped here whose files never came does not hold the next one.
#[test]
fn a_drop_that_never_came_is_over_with_a_press() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, true);
        let over = Over::new(&mut sim);
        let (_, at) = sim.middle();
        over.at(&mut sim, at);
        over.let_go(&mut sim);
        sim.press(at);
        sim.event(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
        sim.turn_around();
        sim.frame();
        let there = sim.there(at);
        over.at(&mut sim, at);
        over.let_go(&mut sim);
        assert_eq!(over.data(&mut sim), sim.folder(&there), "{view:?}");
    }
}

/// Nor does another button pressed in the middle of a drag, or something that
/// opens over the window and closes in the middle of our own, make it move.
#[test]
fn a_drag_that_goes_on_at_the_same_place_is_no_movement() {
    for view in [View::List, View::Grid] {
        for (own, button) in [(false, true), (true, true), (true, false)] {
            let mut sim = Sim::new(view, true);
            let over = Over::new(&mut sim);
            let shown = sim.shown();
            let (dragged, from) = shown.last().unwrap().clone();
            let (_, at) = sim.middle();
            if own {
                sim.press(from);
                sim.point(Point::new(from.x + 20.0, from.y));
                assert_eq!(sim.board.0, [vec![dragged]]);
            }
            over.at(&mut sim, at);
            sim.turn_around();
            sim.frame();
            if button {
                sim.event(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right)));
                sim.event(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Right)));
            } else {
                sim.event(Event::Dnd(DndEvent::Offer(None, OfferEvent::Leave)));
            }
            over.at(&mut sim, at);
            sim.frame();
            over.let_go(&mut sim);
            assert_eq!(over.data(&mut sim), None, "{view:?}, our own: {own}, a button: {button}");
        }
    }
}

/// The sidebar grows over the pane, or gives way to it, under a drag that
/// stands still: what came there takes nothing until the drag moves.
#[test]
fn a_drop_does_not_go_across_the_sidebars_edge_by_itself() {
    type Rects = Vec<cosmic::iced::clipboard::dnd::DndDestinationRectangle>;
    let rects = |sim: &mut Sim| -> Rects { sim.ui(|ui, renderer, _| ui.dnd_rectangles(0, renderer).into_rectangles()) };
    // The compositor's side of it: off the rectangle it was on, on another.
    let tell = |sim: &mut Sim, on: &mut Option<u128>, at: Point| {
        let here = rects(sim)
            .iter()
            .map(|r| (r.id, r.rectangle.clone()))
            .filter(|(_, r)| (r.x..r.x + r.width).contains(&at.x.into()) && (r.y..r.y + r.height).contains(&at.y.into()))
            .min_by(|(_, a), (_, b)| (a.width * a.height).total_cmp(&(b.width * b.height)))
            .map(|(id, _)| id)
            .expect("something that takes a drop");
        if let Some(was) = on.filter(|&was| was != here) {
            Over(was).offer(sim, OfferEvent::LeaveDestination);
        }
        *on = Some(here);
        Over(here).at(sim, at);
    };
    const NARROW: f32 = 800.0;
    const WIDE: f32 = 1200.0;
    for view in [View::List, View::Grid] {
        for (before, after) in [(NARROW, WIDE), (WIDE, NARROW)] {
            let mut sim = Sim::new(view, true);
            // Beside a sidebar of 180, over a row of one of 260.
            sim.app.window_w = WIDE;
            let all = rects(&mut sim);
            let pane = &all.iter().max_by(|a, b| a.rectangle.height.total_cmp(&b.rectangle.height)).unwrap().rectangle;
            let row = all.iter().map(|r| &r.rectangle).find(|r| r.height < 60.0 && r.y > pane.y).expect("a sidebar row");
            let at = Point::new(220.0, (row.y + row.height / 2.0) as f32);
            sim.app.window_w = before;
            sim.frame();
            let mut on = None;
            tell(&mut sim, &mut on, at);
            let was = on;
            sim.app.window_w = after;
            sim.frame();
            tell(&mut sim, &mut on, at);
            assert_ne!(was, on, "the edge is not between them");
            sim.frame();
            assert_eq!(sim.app.drop_hover, None, "{view:?}, {before} to {after}");
            Over(on.unwrap()).let_go(&mut sim);
            assert_eq!(Over(on.unwrap()).data(&mut sim), None, "{view:?}, {before} to {after}");

            tell(&mut sim, &mut on, at);
            tell(&mut sim, &mut on, Point::new(at.x, at.y + 1.0));
            assert_eq!(sim.app.drop_hover.is_some(), after == WIDE, "{view:?}, {before} to {after}");
            Over(on.unwrap()).let_go(&mut sim);
            assert!(Over(on.unwrap()).data(&mut sim).is_some(), "{view:?}, {before} to {after}");
        }
    }
}

/// A slow drag goes less than a pixel at a time: it is on what it got to.
#[test]
fn a_slow_drag_gets_to_the_next_folder() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, true);
        let over = Over::new(&mut sim);
        let (from, at) = sim.middle();
        let (to, end) = sim.shown().into_iter().find(|(_, p)| p.y > at.y + 5.0).unwrap();
        over.at(&mut sim, at);
        let steps = ((end.y - at.y) / 0.3).ceil();
        for k in 1..=steps as i32 {
            let k = k as f32 / steps;
            over.at(&mut sim, Point::new(at.x + (end.x - at.x) * k, at.y + (end.y - at.y) * k));
        }
        over.let_go(&mut sim);
        assert_eq!(over.data(&mut sim), sim.folder(&to), "{view:?}: from {from}");
        // Not so slow that it stays behind: a pixel on, and it is there.
        over.at(&mut sim, at);
        sim.turn_around();
        sim.frame();
        for k in 1..=4 {
            over.at(&mut sim, Point::new(at.x + 0.3 * k as f32, at.y));
        }
        let there = sim.there(at);
        over.let_go(&mut sim);
        assert_eq!(over.data(&mut sim), sim.folder(&there), "{view:?}");
    }
}

/// A folder dragged is never where it is dropped, wherever the listing moves
/// it; the one that took its place is.
#[test]
fn our_own_drag_knows_its_folder_wherever_it_goes() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, true);
        let over = Over::new(&mut sim);
        let (dragged, at) = sim.middle();
        sim.press(at);
        sim.point(Point::new(at.x + 20.0, at.y));
        assert_eq!(sim.board.0, [vec![dragged]]);
        let pane = Some(dnd::DropTo::Folder(sim.dir.clone()));
        over.at(&mut sim, at);
        over.let_go(&mut sim);
        assert_eq!(over.data(&mut sim), pane, "{view:?}");

        sim.turn_around();
        sim.frame();
        let there = sim.there(at);
        over.at(&mut sim, at);
        over.let_go(&mut sim);
        assert_eq!(over.data(&mut sim), sim.folder(&there), "{view:?}");
    }
}

#[test]
fn nothing_goes_where_the_folder_is_gone_or_a_file() {
    let sim = Sim::new(View::List, false);
    let (d, from) = (sim.dir.clone(), sim.dir.join("from"));
    std::fs::create_dir(&from).unwrap();
    std::fs::write(from.join("a"), b"a").unwrap();
    let plan = |to: &str| {
        let dropped = dnd::Dropped { paths: vec![from.join("a")], mods: None };
        dnd::plan(&dnd::DropTo::Folder(d.join(to)), dropped, DndAction::Move)
    };
    std::fs::create_dir(d.join("to")).unwrap();
    assert!(plan("to").is_some());
    assert!(plan("gone").is_none());
    assert!(plan(&name(3)).is_none(), "into a file");
}

/// Ctrl and Shift add to what was selected; Esc brings it back.
#[test]
fn a_rubber_band_keeps_the_files_selected_before_it() {
    for view in [View::List, View::Grid] {
        // Over the empty space at the top: it catches nothing itself.
        let nothing = Rectangle::new(Point::ORIGIN, Size::new(2.0, 2.0));
        let mut sim = Sim::new(view, false);
        let was = [name(2), name(5), name(190)];
        for (k, name) in was.iter().enumerate() {
            let pos = sim.pos(name);
            sim.app.tab_mut().click(pos, k > 0, false);
        }
        for modifiers in [Modifiers::CTRL, Modifiers::SHIFT] {
            sim.app.modifiers = modifiers;
            sim.send(Message::MarqueeStart(nothing));
            sim.turn_around();
            sim.send(Message::MarqueeMove(nothing));
            assert_eq!(sim.selected(), was, "{view:?} {modifiers:?}");
            // The listing shrinks.
            let few: Vec<String> = (0..20).map(name).collect();
            sim.scan(&few);
            sim.send(Message::MarqueeMove(nothing));
            assert_eq!(sim.selected(), was[..2], "{view:?} {modifiers:?}");
            assert!(sim.app.tab().selected.iter().all(|&pos| pos < 20));
            let all: Vec<String> = (0..200).map(name).collect();
            sim.scan(&all);
            sim.send(Message::MarqueeMove(nothing));
            assert_eq!(sim.selected(), was, "{view:?} {modifiers:?}");
            sim.send(Message::MarqueeEnd);
        }
        sim.app.modifiers = Modifiers::empty();
        sim.send(Message::MarqueeStart(nothing));
        assert!(sim.selected().is_empty());
        sim.turn_around();
        sim.send(Message::MarqueeCancel);
        assert_eq!(sim.selected(), was, "{view:?}: Esc");
    }
}

/// The listing changes between a press and its being heard: it is still of the
/// file that was under the pointer.
#[test]
fn a_press_is_of_the_file_it_was_on() {
    for view in [View::List, View::Grid] {
        for button in [mouse::Button::Left, mouse::Button::Right] {
            let mut sim = Sim::new(view, false);
            let (name, at) = sim.middle();
            sim.point(at);
            let mut heard = sim.asked(Event::Mouse(mouse::Event::ButtonPressed(button)));
            heard.extend(sim.asked(Event::Mouse(mouse::Event::ButtonReleased(button))));
            sim.turn_around();
            heard.into_iter().for_each(|message| sim.send(message));
            assert_eq!(sim.selected(), [name.clone()], "{view:?} {button:?}");
            assert_eq!(sim.app.menu.is_some(), button == mouse::Button::Right, "{view:?} {button:?}");

            // It is gone meanwhile: nothing is chosen in its place.
            drop(sim);
            let mut sim = Sim::new(view, false);
            let (name, at) = sim.middle();
            sim.point(at);
            let mut heard = sim.asked(Event::Mouse(mouse::Event::ButtonPressed(button)));
            heard.extend(sim.asked(Event::Mouse(mouse::Event::ButtonReleased(button))));
            let left: Vec<String> = (0..200).map(self::name).filter(|n| *n != name).collect();
            sim.scan(&left);
            heard.into_iter().for_each(|message| sim.send(message));
            assert!(sim.selected().is_empty() && sim.app.menu.is_none(), "{view:?} {button:?}: {:?}", sim.selected());
        }
    }
}

/// Two clicks in one place open a file only if both were on it.
#[test]
fn a_double_click_is_on_one_file() {
    let clicked = |sim: &mut Sim, name: &str| {
        let pos = sim.pos(name);
        sim.send(Message::Click(sim.dir.join(name)));
        pos
    };
    let mut sim = Sim::new(View::List, true);
    let here = sim.app.tab().location.clone();
    let first = clicked(&mut sim, &name(10));
    sim.turn_around();
    // Another folder is where the first click was: selected, not opened, and
    // neither is the first.
    let second = sim.app.tab().item_at(first).unwrap().display_name.clone();
    assert_eq!(clicked(&mut sim, &second), first);
    assert_eq!(sim.app.tab().location, here, "it opened {:?}", sim.app.tab().location);
    assert_eq!(sim.selected(), [second]);

    // The same one, that moved in between, opens.
    clicked(&mut sim, &name(10));
    sim.turn_around();
    clicked(&mut sim, &name(10));
    assert_eq!(sim.app.tab().location.path_opt(), Some(&sim.dir.join(name(10))));
}

/// Four groups of two, as they are drawn: the pane, the headers and the names.
fn grouped(view: View, folders: bool) -> (Sim, Look) {
    let mut sim = Sim::new(view, folders);
    sim.app.tab_mut().set_group(groups::GroupBy::Name);
    let few: Vec<String> = ["A 1", "A 2", "B 1", "B 2", "C 1", "C 2", "D 1", "D 2"].map(String::from).to_vec();
    sim.scan(&few);
    sim.frame();
    let look = sim.look();
    let heads: Vec<&str> = look.heads.iter().map(|(head, _)| head.as_str()).collect();
    assert_eq!((heads, look.names.len()), (vec!["A", "B", "C", "D"], 8), "{view:?}");
    let (pane, offset) = look.pane.unwrap();
    assert_eq!(offset.y, 0.0);
    assert!(look.names.iter().all(|(_, b)| b.y + b.height < pane.y + pane.height), "{view:?}: not all in sight");
    (sim, look)
}

/// A rubber band over a group's header alone catches none of the rows around
/// it, and over a name that one: where they are drawn, not where they are
/// worked out to be.
#[test]
fn a_rubber_band_over_a_header_selects_nothing() {
    for view in [View::List, View::Grid] {
        let (sim, look) = grouped(view, false);
        let pane = look.pane.unwrap().0;
        let (eff, w, inset) = (sim.app.effective_layout(), sim.app.content_w(), sim.app.header_h());
        let over = |b: &Rectangle| {
            // All of the header's height but its edges.
            let y = b.y + b.height / 2.0 - pane.y;
            let strip = Rectangle::new(Point::new(0.0, y - 11.0), Size::new(w, 22.0));
            view::items_in_rect(sim.app.tab(), &eff, w, inset, strip)
        };
        let caught: Vec<_> = look.heads.iter().map(|(head, b)| (head.as_str(), over(b))).collect();
        assert_eq!(caught, ["A", "B", "C", "D"].map(|head| (head, vec![])), "{view:?}");
        for (name, b) in &look.names {
            let at = Point::new(b.x + 10.0 - pane.x, b.y + b.height / 2.0 - pane.y);
            let hit = view::items_in_rect(sim.app.tab(), &eff, w, inset, Rectangle::new(at, Size::new(1.0, 1.0)));
            assert_eq!(hit, [sim.pos(name)], "{view:?}: {name}");
        }
    }
}

/// In every group, what is dragged is the item under the pointer.
#[test]
fn a_drag_in_any_group_takes_what_is_under_it() {
    for view in [View::List, View::Grid] {
        let (mut sim, look) = grouped(view, false);
        let mut taken = Vec::new();
        for (name, b) in &look.names {
            let at = Point::new(b.x + 10.0, b.y + b.height / 2.0);
            sim.press(at);
            sim.point(Point::new(at.x + 20.0, at.y));
            taken.push((name.clone(), std::mem::take(&mut sim.board.0)));
            sim.event(Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)));
            sim.event(Event::Dnd(DndEvent::Source(SourceEvent::Finished)));
        }
        let want: Vec<_> = look.names.iter().map(|(name, _)| (name.clone(), vec![vec![name.clone()]])).collect();
        assert_eq!(taken, want, "{view:?}");
    }
}

/// And what is dropped goes into the folder under the pointer.
#[test]
fn a_drop_in_any_group_goes_into_what_is_under_it() {
    for view in [View::List, View::Grid] {
        let (mut sim, look) = grouped(view, true);
        let over = Over::new(&mut sim);
        let mut went = Vec::new();
        for (name, b) in &look.names {
            over.at(&mut sim, Point::new(b.x + 10.0, b.y + b.height / 2.0));
            over.let_go(&mut sim);
            went.push((name.clone(), over.data(&mut sim)));
        }
        let want: Vec<_> = look.names.iter().map(|(name, _)| (name.clone(), sim.folder(name))).collect();
        assert_eq!(went, want, "{view:?}");
    }
}

/// Another tab, of the same folder, comes between the press and the motion:
/// the press was not on it.
#[test]
fn a_press_in_one_tab_drags_nothing_in_another() {
    let mut sim = Sim::new(View::List, false);
    let (_, at) = sim.middle();
    sim.press(at);
    let _ = {
        let _in = sim._tokio.enter();
        sim.app.new_tab(Location::Path(sim.dir.clone()), Vec::new())
    };
    sim.app.tab_mut().view = View::List;
    let all: Vec<String> = (0..200).map(name).collect();
    sim.scan(&all);
    sim.frame();
    sim.point(Point::new(at.x + 20.0, at.y));
    assert!(sim.board.0.is_empty(), "{:?}", sim.board.0);
}

/// The tab goes to another folder under a drag that stands still.
#[test]
fn a_drop_does_nothing_when_the_place_changed_under_it() {
    for view in [View::List, View::Grid] {
        for on_folder in [true, false] {
            let mut sim = Sim::new(view, true);
            let over = Over::new(&mut sim);
            let (inside, at) = sim.middle();
            // Onto a folder, or beside the names: into the folder shown.
            let at = if on_folder { at } else { Point::new(996.0, at.y) };
            over.at(&mut sim, at);
            let there = sim.dir.join(&inside);
            let _ = sim.app.tab_mut().go(Location::Path(there));
            let others: Vec<String> = (200..400).map(name).collect();
            sim.scan(&others);
            sim.frame();
            over.let_go(&mut sim);
            assert_eq!(over.data(&mut sim), None, "{view:?}, on a folder: {on_folder}");
        }
    }
}

/// Two names that show alike, and differ in bytes that are no text.
#[test]
fn names_that_differ_in_bytes_alone_are_two_files() {
    use std::os::unix::ffi::OsStrExt as _;
    let mut sim = Sim::new(View::List, false);
    let odd = |byte: u8| std::ffi::OsStr::from_bytes(&[b'I', b't', b'e', b'm', b' ', byte]).to_owned();
    let mut listing = vec![name(0), name(1)];
    listing.extend(["Item \u{fffd}".to_string(), "Item \u{fffd}".to_string()]);
    sim.scan(&listing);
    let dir = sim.dir.clone();
    for (item, byte) in sim.app.tab_mut().items[2..].iter_mut().zip([0xfe, 0xff]) {
        item.location_opt = Some(Location::Path(dir.join(odd(byte))));
    }
    sim.frame();
    let at: Vec<Point> = sim.look().names.iter().filter(|(n, _)| n.contains('\u{fffd}')).map(|(_, b)| {
        Point::new(b.x + 10.0, b.y + b.height / 2.0)
    }).collect();
    assert_eq!(at.len(), 2);
    let path_at = |sim: &Sim, k: usize| {
        let tab = sim.app.tab();
        let odd: Vec<PathBuf> = (0..4).filter_map(|p| tab.path_at(p)).filter(|p| p.to_str().is_none()).collect();
        odd[k].clone()
    };
    for (k, at) in at.iter().enumerate() {
        let path = path_at(&sim, k);
        sim.press(*at);
        sim.point(Point::new(at.x + 20.0, at.y));
        let byte = *path.as_os_str().as_bytes().last().unwrap();
        assert_eq!(sim.board.0, [vec![format!("Item %{byte:02X}")]]);
        sim.board.0.clear();
        sim.event(Event::Dnd(DndEvent::Source(SourceEvent::Finished)));
        assert_eq!(sim.app.tab().selected_paths(), [path]);
        // The first click of a double click on the other one is not one.
        sim.app.last_click = None;
    }
}

/// Links are followed to where they lead, and what is gone stays behind.
#[test]
fn a_drop_on_a_link_goes_where_the_link_leads() {
    use std::os::unix::fs::symlink;
    let sim = Sim::new(View::List, false);
    let d = sim.dir.clone();
    for folder in ["from", "to"] {
        std::fs::create_dir(d.join(folder)).unwrap();
    }
    for file in ["a", "b"] {
        std::fs::write(d.join("from").join(file), b"x").unwrap();
    }
    symlink(d.join("to"), d.join("to-folder")).unwrap();
    symlink(d.join(name(0)), d.join("to-file")).unwrap();
    symlink(d.join("nowhere"), d.join("broken")).unwrap();
    symlink(d.join("from"), d.join("home")).unwrap();
    let plan = |to: &str, files: &[&str]| {
        let paths = files.iter().map(|f| d.join("from").join(f)).collect();
        match dnd::plan(&dnd::DropTo::Folder(d.join(to)), dnd::Dropped { paths, mods: None }, DndAction::Move) {
            None => Vec::new(),
            Some(dnd::Plan::Op(cosmic_files::operation::Operation::Move { paths, .. })) => paths,
            Some(other) => panic!("{other:?}"),
        }
    };
    let from = |f: &str| d.join("from").join(f);
    assert_eq!(plan("to-folder", &["a", "b"]), [from("a"), from("b")]);
    // One of them is gone by now: the other goes.
    assert_eq!(plan("to-folder", &["a", "gone"]), [from("a")]);
    assert!(plan("to-folder", &["gone"]).is_empty());
    for to in ["to-file", "broken", "home"] {
        assert!(plan(to, &["a", "b"]).is_empty(), "{to}");
    }
}

/// A batch of events heard late: the pointer is already at `end`.
fn late(sim: &mut Sim, events: Vec<Event>, end: Point) {
    let events: Vec<Event> = events.into_iter().chain([moved(end)]).collect();
    sim.at = end;
    let messages = sim.ui(|ui, renderer, board| {
        let mut messages = Vec::new();
        let _ = ui.update(&events, mouse::Cursor::Available(end), renderer, board, &mut messages);
        messages
    });
    for message in messages {
        sim.send(message);
    }
}

fn moved(position: Point) -> Event {
    Event::Mouse(mouse::Event::CursorMoved { position })
}

fn button(down: bool) -> Event {
    let left = mouse::Button::Left;
    Event::Mouse(if down { mouse::Event::ButtonPressed(left) } else { mouse::Event::ButtonReleased(left) })
}

/// Where the bar that says what is selected says it.
#[derive(Default)]
struct SaidSelected(Option<Rectangle>);

impl Operation for SaidSelected {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
        operate(self);
    }

    fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
        if text.contains("” selected") {
            self.0 = Some(bounds);
        }
    }
}

/// The bar that says what is selected lies over the last items: a press there
/// is of none of them, nor does it change what is selected; the wheel turned
/// there goes on scrolling them.
#[test]
fn a_press_on_what_says_the_selection_is_of_nothing_under_it() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, false);
        let (name, at) = sim.middle();
        sim.press(at);
        sim.event(button(false));
        assert_eq!(sim.selected(), [name.clone()]);
        let mut said = SaidSelected::default();
        sim.ui(|ui, renderer, _| ui.operate(renderer, &mut said));
        let bar = said.0.expect("the bar");
        // All along it: whatever of an item is there, its star too.
        for i in 0..=20 {
            let on_it = Point::new(bar.x + bar.width * i as f32 / 20.0, bar.center_y());
            for which in [mouse::Button::Left, mouse::Button::Right, mouse::Button::Middle] {
                sim.app.last_click = None;
                sim.point(on_it);
                let down = sim.asked(Event::Mouse(mouse::Event::ButtonPressed(which)));
                let up = sim.asked(Event::Mouse(mouse::Event::ButtonReleased(which)));
                let heard: Vec<_> = down.into_iter().chain(up).filter(|m| !matches!(m, Message::None)).collect();
                assert!(heard.is_empty(), "{view:?}, {which:?} at {on_it:?}: {heard:?}");
            }
        }
        assert_eq!((sim.selected(), sim.app.menu.is_some()), (vec![name], false), "{view:?}");
        let on_it = Point::new(bar.center_x(), bar.center_y());
        let was = sim.look().pane.expect("the listing").1.y;
        let mut turned = Gliding::new(sim, on_it);
        turned.frames(1000);
        assert!(turned.y() > was + 10.0, "{view:?}: {} after {was}", turned.y());
    }
}

/// The same of a card over the folder, on its edge as in its middle.
#[test]
fn a_press_on_a_card_is_of_nothing_under_it() {
    let _still = anim::still();
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, false);
        let (name, at) = sim.middle();
        sim.press(at);
        sim.event(button(false));
        sim.send(Message::QuickLook);
        assert!(sim.app.quick_look.is_some());
        // In the picture, and on the card's edge, clear of its buttons.
        for on_it in [Point::new(500.0, 500.0), Point::new(500.0, 800.0)] {
            for which in [mouse::Button::Left, mouse::Button::Right, mouse::Button::Middle] {
                sim.app.last_click = None;
                sim.point(on_it);
                let down = sim.asked(Event::Mouse(mouse::Event::ButtonPressed(which)));
                let up = sim.asked(Event::Mouse(mouse::Event::ButtonReleased(which)));
                let heard: Vec<_> = down.into_iter().chain(up).filter(|m| !matches!(m, Message::None)).collect();
                assert!(heard.is_empty(), "{view:?}, {which:?} at {on_it:?}: {heard:?}");
            }
        }
        assert_eq!(sim.selected(), [name]);
    }
}

/// What is heard of what is under `points` when each is pressed, with each of
/// the buttons, and dragged from; all but what `is_its_own`, of what is over it.
fn heard_under(sim: &mut Sim, points: &[Point], is_its_own: impl Fn(&Message) -> bool) -> Vec<String> {
    let mut heard = Vec::new();
    for &at in points {
        for which in [mouse::Button::Left, mouse::Button::Right, mouse::Button::Middle] {
            sim.point(at);
            let mut said = sim.asked(Event::Mouse(mouse::Event::ButtonPressed(which)));
            if which == mouse::Button::Left {
                for by in [8.0, 40.0] {
                    sim.at = Point::new(at.x - by, at.y - by);
                    said.extend(sim.asked(moved(sim.at)));
                }
                sim.at = at;
                said.extend(sim.asked(moved(at)));
            }
            said.extend(sim.asked(Event::Mouse(mouse::Event::ButtonReleased(which))));
            let of_others = said.iter().filter(|m| !matches!(m, Message::None) && !is_its_own(m));
            heard.extend(of_others.map(|m| format!("{which:?}: {}", format!("{m:?}").split(['(', ' ', '{']).next().unwrap())));
            heard.extend(std::mem::take(&mut sim.board.0).iter().map(|names| format!("{which:?}: {} dragged", names.len())));
        }
    }
    heard.sort();
    heard.dedup();
    heard
}

/// The pointer comes and goes: that is told of what is under it, and does nothing.
fn is_of_the_pointer(m: &Message) -> bool {
    let name = format!("{m:?}");
    ["Hover", "Enter", "Exit", "PathPoint", "PointerMoved"].iter().any(|of| name.starts_with(of))
}

/// Where the words of the window are.
#[derive(Default)]
struct Said(Vec<(String, Rectangle)>);

impl Operation for Said {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
        operate(self);
    }

    fn text(&mut self, _id: Option<&Id>, bounds: Rectangle, text: &str) {
        self.0.push((text.to_string(), bounds));
    }
}

fn said_at(sim: &mut Sim, is_it: impl Fn(&str) -> bool) -> Rectangle {
    let mut said = Said::default();
    sim.ui(|ui, renderer, _| ui.operate(renderer, &mut said));
    said.0.iter().find(|(text, _)| is_it(text)).unwrap_or_else(|| panic!("not in {:?}", said.0)).1
}

/// The paths offered lie over the folder: a press on them is of the path or of
/// nothing, and on their edge of nothing.
#[test]
fn a_press_on_the_paths_offered_is_of_nothing_under_them() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, false);
        let mut edit = pathbar::PathEdit::new(String::new());
        let (request, dir) = edit.input("/srv/a".into(), Path::new("/srv")).expect("the folder is asked for");
        let names: Vec<String> = ["alpha", "area", "atlas", "azure"].map(String::from).into();
        edit.listed(request, dir, names, Path::new("/srv"));
        sim.app.path_edit = Some(edit);
        sim.frame();
        let (first, last) = (said_at(&mut sim, |text| text == "alpha"), said_at(&mut sim, |text| text == "azure"));
        // From the first line to just past the last one's words, at a line's
        // middle, between two of them, and by the card's side.
        let (from, to) = (first.center_y(), last.y + last.height + 8.0);
        let rows: Vec<f32> = (0..=((to - from) / 3.0) as u16).map(|i| from + 3.0 * f32::from(i)).collect();
        let points: Vec<_> = [first.x + 10.0, first.x + 200.0].iter().flat_map(|&x| rows.iter().map(move |&y| Point::new(x, y))).collect();
        let heard = heard_under(&mut sim, &points, |m| is_of_the_pointer(m) || matches!(m, Message::PathPick(_)));
        assert!(heard.is_empty(), "{view:?}: {heard:#?}");
        assert!(sim.selected().is_empty(), "{view:?}");
    }
}

/// A click the app hears late is of the file it was made on, not of the one
/// the pointer is on by then: in the window, and in Open and Save.
#[test]
fn a_late_click_is_of_the_file_it_was_made_on() {
    for view in [View::List, View::Grid] {
        for kind in ["", "open_file", "save_file"] {
            let mut sim = Sim::new(view, false);
            if !kind.is_empty() {
                let request = serde_json::from_str(&format!(r#"{{"kind":"{kind}","current_name":"mine.txt"}}"#)).unwrap();
                sim.app.chooser = Some(chooser::ChooserState::new(request, None));
                sim.frame();
            }
            let what = format!("{view:?}, {kind:?}");
            let shown = sim.shown();
            let ((_, far), (name, at)) = (shown[0].clone(), shown[shown.len() / 2].clone());
            let events = vec![moved(far), moved(at), button(true), button(false)];
            late(&mut sim, events, far);
            assert_eq!(sim.selected(), [name.clone()], "{what}");
            if kind == "save_file" {
                assert_eq!(sim.app.chooser.as_ref().unwrap().save_name, name, "{what}");
            }
            // The hand trembles in it: still a click, and nothing is dragged.
            sim.app.last_click = None;
            let near = Point::new(at.x + 3.0, at.y + 1.0);
            late(&mut sim, vec![moved(at), button(true), moved(near), button(false)], far);
            assert_eq!((sim.selected(), sim.board.0.len(), sim.app.own_drag), (vec![name], 0, false), "{what}");
        }
    }
}

/// A drag heard late is of the file it began on.
#[test]
fn a_late_drag_is_of_the_file_it_began_on() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, false);
        let shown = sim.shown();
        let ((_, far), (name, at)) = (shown[0].clone(), shown[shown.len() / 2].clone());
        let steps = (1..10).map(|k| moved(Point::new(at.x + 3.0 * k as f32, at.y)));
        let events = [moved(at), button(true)].into_iter().chain(steps).collect();
        late(&mut sim, events, far);
        assert_eq!((sim.board.0.clone(), sim.selected()), (vec![vec![name.clone()]], vec![name]), "{view:?}");
    }
}

/// Two clicks in one batch open the folder they were on.
#[test]
fn a_late_double_click_opens_what_it_was_on() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, true);
        let shown = sim.shown();
        let ((_, far), (name, at)) = (shown[0].clone(), shown[shown.len() / 2].clone());
        late(&mut sim, vec![moved(at), button(true), button(false), button(true), button(false)], far);
        assert_eq!(sim.app.tab().location, Location::Path(sim.dir.join(name)), "{view:?}");
    }
}

/// The hand still, a click is of what is under it now: with the listing
/// scrolled, turned around or another one, after a menu, or the pointer come
/// into the window there.
#[test]
fn a_click_with_the_hand_still_is_of_what_is_there_now() {
    for view in [View::List, View::Grid] {
        for what in ["scrolled", "turned", "another folder", "after a menu", "come in"] {
            let mut sim = Sim::new(view, false);
            let (before, at) = sim.middle();
            sim.point(at);
            sim.frame();
            match what {
                "scrolled" => {
                    let look = sim.look();
                    let row = look.names.iter().map(|(_, b)| b.y).filter(|y| *y > look.names[0].1.y).fold(f32::MAX, f32::min) - look.names[0].1.y;
                    sim.app.tab_mut().scroll_y = 2.0 * row;
                    let task = view::scroll_task(2.0 * row);
                    sim.scroll(task);
                }
                "turned" => sim.turn_around(),
                "another folder" => sim.scan(&(0..200).map(|i| format!("Item {:03}", i + 300)).collect::<Vec<_>>()),
                "after a menu" => {
                    sim.send(Message::ContextEmpty(Some(at)));
                    sim.frame();
                    sim.send(Message::MenuClose);
                }
                _ => {
                    // Out by one side, and in by another: only that is told.
                    sim.at = sim.shown()[0].1;
                    sim.event(Event::Mouse(mouse::Event::CursorLeft));
                    sim.event(Event::Mouse(mouse::Event::CursorEntered));
                }
            }
            sim.frame();
            let at = sim.at;
            let now = sim.there(at);
            assert!(what == "after a menu" || now != before, "{view:?}, {what}: the same file");
            sim.event(button(true));
            sim.event(button(false));
            assert_eq!(sim.selected(), [now], "{view:?}, {what}");
        }
    }
}

/// What went under the list's header is not pressed through it.
#[test]
fn a_press_on_the_list_s_header_is_not_on_the_row_under_it() {
    if !look::nevoa() {
        return;
    }
    for y in [0.0_f32, 200.0, 212.0, 224.0] {
        let foot = look::bar_h() + view::rows_inset(View::List, 0.0);
        for (at, chosen) in [(foot - 3.0, false), (foot - 15.0, false), (foot + 24.0, true)] {
            let mut sim = Sim::new(View::List, false);
            sim.app.tab_mut().scroll_y = y;
            sim.scroll(view::scroll_task(y));
            sim.frame();
            sim.app.tab_mut().selected.clear();
            let at = Point::new(sim.app.content_x() + 200.0, at);
            sim.point(at);
            sim.frame();
            sim.event(button(true));
            sim.event(button(false));
            assert_eq!(!sim.selected().is_empty(), chosen, "scrolled to {y}, pressed at {at:?} (the rows are from {foot})");
        }
    }
}

/// A press on the header's empty part ends the name being written, as one on
/// the folder's does.
#[test]
fn a_press_on_the_list_s_header_ends_a_name_being_written() {
    let mut sim = Sim::new(View::List, false);
    let name = sim.shown()[0].0.clone();
    let from = sim.dir.join(name);
    let rename = tab::Rename {
        text: from.file_name().unwrap().to_string_lossy().into_owned(),
        from,
        id: cosmic::widget::Id::unique(),
        opened: Instant::now(),
    };
    sim.app.tab_mut().rename = Some(rename);
    sim.frame();
    let at = Point::new(sim.app.content_x() + 200.0, look::bar_h() + look::over_items() + 12.0);
    sim.point(at);
    sim.frame();
    sim.event(button(true));
    sim.event(button(false));
    assert!(sim.app.tab().rename.is_none(), "the field is still open");
}

/// A listing on its way from the wheel: its time, and where it was at each frame.
struct Gliding {
    sim: Sim,
    start: Instant,
    ms: u64,
    /// Until when it was there, and where.
    went: Vec<(u64, f32)>,
}

impl Drop for Gliding {
    fn drop(&mut self) {
        cosmic::iced::widget::scroll_motion::set_test_clock(None);
    }
}

impl Gliding {
    const FRAME: u64 = 13;

    /// Turned three notches with the pointer at `at`.
    fn new(sim: Sim, at: Point) -> Self {
        let mut this = Self { sim, start: Instant::now(), ms: 0, went: Vec::new() };
        this.event(moved(at));
        this.sim.at = at;
        this.event(Event::Window(core_window::Event::RedrawRequested(this.start)));
        for _ in 0..3 {
            this.event(Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 } }));
        }
        this
    }

    fn event(&mut self, event: Event) {
        cosmic::iced::widget::scroll_motion::set_test_clock(Some(self.start + Duration::from_millis(self.ms)));
        self.sim.event(event);
    }

    fn y(&mut self) -> f32 {
        self.sim.look().pane.unwrap().1.y
    }

    fn frames(&mut self, ms: u64) {
        for _ in 0..ms / Self::FRAME {
            self.ms += Self::FRAME;
            let y = self.y();
            self.event(Event::Window(core_window::Event::RedrawRequested(self.start + Duration::from_millis(self.ms))));
            if self.y() != y {
                self.went.push((self.ms, y));
            }
        }
    }

    /// The items that may have been seen at the pointer for 100 ms up to now,
    /// with the screen two frames behind.
    fn seen(&mut self) -> Vec<Option<String>> {
        let (y, since) = (self.y(), self.ms.saturating_sub(100 + 2 * Self::FRAME));
        let ys: Vec<f32> = self.went.iter().filter(|(until, _)| *until >= since).map(|(_, y)| *y).chain([y]).collect();
        ys.into_iter().map(|was| self.item(was)).collect()
    }

    /// The item at the pointer with the listing at `y`.
    fn item(&mut self, y: f32) -> Option<String> {
        let (at, pane) = (self.sim.at, self.sim.look().pane.unwrap().0);
        let app = &self.sim.app;
        let p = Point::new(at.x - pane.x, at.y - pane.y + y);
        let pos = view::item_under(app.tab(), &app.effective_layout(), app.content_w(), app.header_h(), &app.prefs, p)?;
        Some(app.tab().item_at(pos).unwrap().display_name.clone())
    }

    /// Whether the pointer is on the hair (0.4 px) under an icon's one line of
    /// name that its row counts (`GRID_LINE`) and its button does not fill
    /// (`GRID_TEXT_LINE`): a press there is on nothing, on a still listing too.
    fn on_the_hair(&mut self, y: f32) -> bool {
        self.sim.app.tab().view == View::Grid && self.item(y).is_some() && self.item(y + 0.4).is_none()
    }

    fn click(&mut self, which: mouse::Button) {
        self.event(Event::Mouse(mouse::Event::ButtonPressed(which)));
        self.frames(60);
        self.event(Event::Mouse(mouse::Event::ButtonReleased(which)));
    }
}

/// Where the pointer is put: on the middle item, and by its edges.
const OFF: [f32; 5] = [0.0, 6.0, -6.0, 12.0, -12.0];

/// A press on a listing on its way chooses what it is on only if nothing else
/// was seen there; or it stops the listing, and that is all. The next is as any.
#[test]
fn a_click_on_the_way_chooses_what_was_seen_or_only_stops_it() {
    for view in [View::List, View::Grid] {
        let (mut chose, mut only, mut hair) = (0, 0, 0);
        for off in OFF {
            for after in (0..=520).step_by(52) {
                let mut sim = Sim::new(view, false);
                let (kept, at) = (sim.shown()[0].0.clone(), sim.middle().1);
                let pos = sim.pos(&kept);
                sim.app.tab_mut().click(pos, false, false);
                assert_eq!(sim.selected(), [kept.clone()]);
                let mut list = Gliding::new(sim, Point::new(at.x, at.y + off));
                list.frames(after);
                let (seen, was, what) = (list.seen(), list.y(), format!("{view:?}, {off} px off, {after} ms after the wheel"));
                let what = format!("{what}, the pointer at {:?}, the listing at {was}", list.sim.at);
                if list.on_the_hair(was) {
                    hair += 1;
                    continue;
                }
                list.click(mouse::Button::Left);
                assert_eq!(list.y(), was, "{what}: it went on under the button");
                let chosen = list.sim.selected();
                if seen[0].is_some() && seen.iter().all(|item| *item == seen[0]) {
                    assert_eq!(chosen, [seen[0].clone().unwrap()], "{what}: the only one seen, {seen:?}");
                    chose += 1;
                } else if seen.len() > 1 {
                    assert_eq!(chosen, [kept.clone()], "{what}: it was over {seen:?}");
                    only += 1;
                }
                // The next one, 220 ms after the first.
                list.frames(170);
                assert_eq!(list.y(), was, "{what}: it went on");
                list.sim.app.last_click = None;
                let Some(now) = list.item(was) else { continue };
                list.click(mouse::Button::Left);
                assert_eq!(list.sim.selected(), [now], "{what}: the next click");
            }
        }
        assert!(chose >= 10 && only >= 10 && hair <= 3, "{view:?}: {chose} chose, {only} only stopped it, {hair} on the hair");
    }
}

/// And with it nothing is dragged, no box is drawn and no menu opens.
#[test]
fn a_press_that_only_stops_the_listing_begins_nothing() {
    for view in [View::List, View::Grid] {
        let mut tried = 0;
        for after in [52, 91, 130, 169] {
            let what = format!("{view:?}, {after} ms after the wheel");
            let on_its_way = || {
                let mut sim = Sim::new(view, false);
                let at = sim.middle().1;
                let mut list = Gliding::new(sim, at);
                list.frames(after);
                let seen = list.seen();
                seen.iter().any(|item| *item != seen[0]).then_some((list, at))
            };
            // On the one item all the way: a press is that one's.
            let Some((mut list, at)) = on_its_way() else { continue };
            tried += 1;
            list.event(button(true));
            for k in 1..12 {
                let to = Point::new(at.x + 9.0 * k as f32, at.y + 7.0 * k as f32);
                list.sim.at = to;
                list.event(moved(to));
            }
            assert!(list.sim.board.0.is_empty() && list.sim.selected().is_empty(), "{what}: {:?} {:?}", list.sim.board.0, list.sim.selected());
            list.event(button(false));
            assert!(list.sim.selected().is_empty(), "{what}");
            // One at a time: the next waits for the turn of this one.
            drop(list);

            let (mut list, _) = on_its_way().unwrap();
            list.click(mouse::Button::Right);
            assert!(list.sim.app.menu.is_none() && list.sim.selected().is_empty(), "{what}: a menu");
            list.frames(300);
            let y = list.y();
            let now: Vec<String> = list.item(y).into_iter().collect();
            list.click(mouse::Button::Right);
            assert_eq!((list.sim.app.menu.is_some(), list.sim.selected()), (true, now), "{what}: the next one");
        }
        assert!(tried >= 2, "{view:?}: {tried} tried");
    }
}

/// Two quick clicks on a listing on its way open nothing: the first only stops
/// it, and is not half of a double one.
#[test]
fn a_double_click_on_the_way_opens_nothing() {
    for view in [View::List, View::Grid] {
        for after in [39, 78, 117] {
            for apart in [91, 208] {
                let mut sim = Sim::new(view, true);
                let (at, here) = (sim.middle().1, sim.app.tab().location.clone());
                let mut list = Gliding::new(sim, at);
                list.frames(after);
                for _ in 0..2 {
                    list.event(button(true));
                    list.event(button(false));
                    list.frames(apart);
                }
                assert_eq!(list.sim.app.tab().location, here, "{view:?}, {after} ms after the wheel, {apart} ms apart");
            }
        }
    }
}

/// What the window says of itself to who asks: whoever acts on it does on
/// what it says, where it says.
#[cfg(feature = "a11y")]
mod told {
    use super::*;
    use cosmic::iced_accessibility::accesskit::{Action, ActionRequest, Node, NodeId, Role, Toggled, TreeId, TreeUpdate};
    use cosmic::iced_accessibility::{COMPLETE, described};

    const ROOT: NodeId = NodeId(9_000_000_000);

    fn read(ui: &mut UserInterface<'_, Message, cosmic::Theme, cosmic::Renderer>, renderer: &cosmic::Renderer, size: Size) -> TreeUpdate {
        read_under(ui, renderer, size, mouse::Cursor::Unavailable)
    }

    fn read_under(
        ui: &mut UserInterface<'_, Message, cosmic::Theme, cosmic::Renderer>,
        renderer: &cosmic::Renderer,
        size: Size,
        cursor: mouse::Cursor,
    ) -> TreeUpdate {
        let (tree, focus) = ui.a11y_described(renderer, cursor).expect("nothing over it");
        described(ROOT, "Files", (f64::from(size.width), f64::from(size.height)), tree, focus.as_ref()).expect("a tree")
    }

    /// Every word in `id`, its own first.
    fn words(update: &TreeUpdate, id: NodeId) -> Vec<String> {
        let node = &update.nodes.iter().find(|(i, _)| *i == id).expect("a node").1;
        let own = [node.label(), node.value()].into_iter().flatten().filter(|w| !w.trim().is_empty()).map(String::from);
        own.chain(node.children().iter().flat_map(|c| words(update, *c))).collect()
    }

    fn clicked(update: &TreeUpdate) -> Vec<(NodeId, &Node)> {
        update.nodes.iter().filter(|(_, n)| n.supports_action(Action::Click)).map(|(id, n)| (*id, n)).collect()
    }

    /// All of it is told, and what can be clicked by a name.
    fn holds_all(update: &TreeUpdate, what: &str) {
        let mute: Vec<_> =
            clicked(update).into_iter().filter(|(id, _)| words(update, *id).is_empty()).map(|(_, n)| (n.role(), n.bounds())).collect();
        assert!(mute.is_empty(), "{what}: {} with no name: {mute:#?}", mute.len());
        for (_, field) in &update.nodes {
            if matches!(field.role(), Role::TextInput | Role::PasswordInput) {
                assert!(field.label().or(field.placeholder()).is_some(), "{what}: a field with no name: {field:#?}");
            }
        }
        assert_eq!(update.nodes[0].1.author_id(), Some(COMPLETE), "{what}: something in it is silent");
    }

    #[test]
    fn all_there_is_in_the_window_is_told_and_by_name() {
        for view in [View::List, View::Grid] {
            let mut sim = Sim::new(view, false);
            let update = sim.ui(|ui, renderer, _| read(ui, renderer, SIZE));
            holds_all(&update, &format!("{view:?}"));
            // Where there is nowhere to go they are off, and called so still.
            for name in ["Back", "Forward"] {
                let off = update.nodes.iter().filter(|(_, n)| n.label() == Some(name) && n.is_disabled()).count();
                assert_eq!(off, 1, "{view:?}: {name}");
            }
        }
    }

    #[test]
    fn a_file_is_told_where_it_is_and_a_click_on_it_chooses_it() {
        for view in [View::List, View::Grid] {
            let mut sim = Sim::new(view, false);
            let (name, at) = sim.middle();
            let file = |sim: &mut Sim| {
                let update = sim.ui(|ui, renderer, _| read(ui, renderer, SIZE));
                let all = clicked(&update).into_iter().filter(|(id, _)| words(&update, *id).contains(&name));
                let all: Vec<_> = all.map(|(id, n)| (id, n.bounds().expect("a place"), n.is_selected())).collect();
                assert_eq!(all.len(), 1, "{view:?}: {name} is told {} times", all.len());
                all[0]
            };
            let (id, b, selected) = file(&mut sim);
            assert_eq!(selected, Some(false));
            let (x, y) = (f64::from(at.x), f64::from(at.y));
            assert!(b.x0 < x && x < b.x1 && b.y0 < y && y < b.y1, "{view:?}: {name} at {at:?} is told at {b:?}");
            let request = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None };
            sim.event(Event::A11y(Id::from(id.0), request));
            assert_eq!(sim.selected(), [name.clone()], "{view:?}");
            assert_eq!(file(&mut sim).2, Some(true));
        }
    }

    /// What was asked of a file goes to it, or to nobody: also after others came
    /// and went, with the list and all its widgets in other places.
    #[test]
    fn a_file_is_the_same_one_wherever_it_goes() {
        use cosmic::iced_accessibility::{Numbers, names};
        for view in [View::List, View::Grid] {
            let mut sim = Sim::new(view, false);
            let (mut numbers, mut next) = (Numbers::default(), 0);
            let mut file = |sim: &mut Sim, name: &str| {
                sim.ui(|ui, renderer, _| {
                    let (tree, _) = ui.a11y_described(renderer, mouse::Cursor::Unavailable).expect("nothing over it");
                    let names = names(&tree);
                    let size = (f64::from(SIZE.width), f64::from(SIZE.height));
                    let update = described(ROOT, "Files", size, tree, None).expect("a tree");
                    let (update, _) = numbers.put(update, &names, &mut next);
                    let is_it = |n: &Node| n.supports_action(Action::Click) && n.label() == Some(name);
                    update.nodes.iter().find(|(_, n)| is_it(n)).map(|(id, _)| *id)
                })
            };
            let was = file(&mut sim, "Item 005").expect("in sight");
            let other = file(&mut sim, "Item 002").expect("in sight");
            // The first of them are gone.
            let left: Vec<String> = (3..200).map(super::name).collect();
            sim.scan(&left);
            sim.frame();
            assert_eq!(file(&mut sim, "Item 005"), Some(was), "{view:?}");
            assert_eq!(file(&mut sim, "Item 002"), None);
            assert_ne!(file(&mut sim, "Item 003"), Some(other), "{view:?}: another in its place");
        }
    }

    #[test]
    fn a_menu_is_told_whole_and_by_name() {
        let mut sim = Sim::new(View::List, false);
        let (name, at) = sim.middle();
        for (what, message) in [
            ("of a file", Message::ContextItem(sim.dir.join(&name).into(), Some(at))),
            ("of the folder", Message::ContextEmpty(Some(at))),
        ] {
            sim.send(message);
            let id = sim.app.menu_popup.expect("a menu");
            let size = Size::new(400.0, 2000.0);
            let mut ui = UserInterface::build(sim.app.view_window(id), size, Cache::default(), &mut sim.renderer);
            let update = read(&mut ui, &sim.renderer, size);
            drop(ui);
            assert!(clicked(&update).len() > 5, "{what}: {}", clicked(&update).len());
            holds_all(&update, &format!("the menu {what}"));
        }
    }

    fn window(sim: &mut Sim, what: &str) -> TreeUpdate {
        let update = sim.ui(|ui, renderer, _| read(ui, renderer, SIZE));
        holds_all(&update, what);
        update
    }

    /// The card of the dialog that is open: come in, which takes a moment with
    /// the animations off too.
    fn card(sim: &mut Sim, what: &str) -> TreeUpdate {
        std::thread::sleep(Duration::from_millis(300));
        let dialog = Application::dialog(&sim.app).unwrap_or_else(|| panic!("{what}: no dialog"));
        let mut ui = UserInterface::build(dialog, SIZE, Cache::default(), &mut sim.renderer);
        let update = read(&mut ui, &sim.renderer, SIZE);
        drop(ui);
        holds_all(&update, what);
        update
    }

    /// What can be used and is called `name`, by itself or by the words in it
    /// (not what is around others that can be used).
    fn all_of<'u>(update: &'u TreeUpdate, name: &str) -> Vec<&'u Node> {
        fn is_around_others(update: &TreeUpdate, node: &Node) -> bool {
            node.children().iter().any(|c| {
                let child = &update.nodes.iter().find(|(i, _)| i == c).expect("a node").1;
                child.supports_action(Action::Click) || is_around_others(update, child)
            })
        }
        let is_it = |id: NodeId, n: &Node| match n.label() {
            Some(label) => label == name,
            None => !is_around_others(update, n) && words(update, id).iter().any(|w| w == name),
        };
        clicked(update).into_iter().filter(|(id, n)| is_it(*id, n)).map(|(_, n)| n).collect()
    }

    fn buttons(update: &TreeUpdate, names: &[&str], what: &str) {
        for name in names {
            assert_eq!(all_of(update, name).len(), 1, "{what}: {name}");
        }
    }

    #[test]
    fn what_a_dialog_asks_is_told_and_each_answer_by_its_name() {
        let _still = anim::still();
        let asked: [(&str, fn(&mut Sim), &[&str]); 7] = [
            ("a new folder", |sim| drop(sim.app.ops.open_new_folder(sim.dir.clone())), &["Cancel", "Create"]),
            (
                "deleted for good",
                |sim| drop(sim.app.ops.open_permanently_delete(vec![sim.dir.join("Item 001")].into())),
                &["Cancel", "Delete"],
            ),
            ("the trash emptied", |sim| drop(sim.app.ops.open_empty_trash()), &["Cancel", "Empty Trash"]),
            ("closed while busy", |sim| sim.app.ops.open_close_while_busy(), &["Cancel", "Close When Finished"]),
            ("properties", |sim| sim.app.ops.open_properties(properties::Properties::for_folder(sim.dir.clone()).0), &["Close"]),
            (
                "one over another",
                |sim| {
                    let item = |name: &str| {
                        Box::new(tab::tests::fake_item(sim.dir.join(name).to_str().unwrap(), name, false, 1, "text/plain"))
                    };
                    let prompt = ops::ReplacePrompt {
                        from: item("Item 001"),
                        to: item("Item 002"),
                        from_modified: String::new(),
                        to_modified: String::new(),
                        multiple: true,
                        apply_to_all: true,
                        conflict_count: 2,
                        tx: tokio::sync::mpsc::channel(1).0,
                    };
                    drop(sim.app.ops.update(ops::Event::ReplacePrompt(prompt)));
                },
                &["Cancel", "Skip", "Keep Both", "Replace"],
            ),
            (
                "who connects",
                |sim| {
                    let auth = cosmic_files::mounter::MounterAuth {
                        message: "Password required\nfor the disc".into(),
                        username_opt: Some("ana".into()),
                        domain_opt: Some("HOME".into()),
                        password_opt: Some("not to be told".into()),
                        remember_opt: Some(false),
                        anonymous_opt: Some(false),
                    };
                    drop(sim.app.ops.open_network_auth("smb://disc".into(), auth, tokio::sync::mpsc::channel(1).0));
                },
                &["Connect Anonymously", "Cancel", "Connect"],
            ),
        ];
        for (what, ask, answers) in asked {
            let mut sim = Sim::new(View::List, false);
            ask(&mut sim);
            sim.send(Message::None);
            let update = card(&mut sim, what);
            buttons(&update, answers, what);
            assert!(!format!("{update:?}").contains("not to be told"), "{what}: what is written in it is told");
            let ticked = |name: &str| all_of(&update, name).iter().map(|n| (n.role(), n.toggled())).collect::<Vec<_>>();
            match what {
                "one over another" => assert_eq!(ticked("Apply to all (2)"), [(Role::CheckBox, Some(Toggled::True))]),
                "who connects" => {
                    assert_eq!(ticked("Remember password"), [(Role::CheckBox, Some(Toggled::False))]);
                    assert_eq!(update.nodes.iter().filter(|(_, n)| n.role() == Role::PasswordInput).count(), 1);
                }
                _ => {}
            }
        }
    }

    /// A click on a box asked for by its name ticks it, in the dialog too.
    #[test]
    fn the_columns_are_told_shown_or_not_and_a_click_changes_it() {
        let _still = anim::still();
        let mut sim = Sim::new(View::List, false);
        sim.send(Message::ColumnsDialog(true));
        let _ = card(&mut sim, "the columns");
        let shown = |sim: &Sim| sim.app.columns_dialog.as_ref().unwrap().cols.get(viewprefs::Column::Size);
        for _ in 0..2 {
            let was = shown(&sim);
            let dialog = Application::dialog(&sim.app).expect("the dialog");
            let mut ui = UserInterface::build(dialog, SIZE, Cache::default(), &mut sim.renderer);
            let update = read(&mut ui, &sim.renderer, SIZE);
            holds_all(&update, "the columns");
            buttons(&update, &["Done", "Move Size up", "Move Size down"], "the columns");
            let boxes = clicked(&update).into_iter().filter(|(_, n)| n.role() == Role::CheckBox && n.label() == Some("Size"));
            let boxes: Vec<_> = boxes.map(|(id, n)| (id, n.toggled())).collect();
            assert_eq!(boxes.len(), 1, "a box for the size");
            assert_eq!(boxes[0].1, Some(was.into()));
            let request = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: boxes[0].0, data: None };
            let mut messages = Vec::new();
            let event = Event::A11y(Id::from(boxes[0].0.0), request);
            let _ = ui.update(&[event], mouse::Cursor::Unavailable, &mut sim.renderer, &mut sim.board, &mut messages);
            drop(ui);
            messages.into_iter().for_each(|m| sim.send(m));
            assert_eq!(shown(&sim), !was);
        }
    }

    #[test]
    fn what_opens_in_the_window_is_told_whole_and_by_name() {
        let _still = anim::still();
        for view in [View::List, View::Grid] {
            let mut sim = Sim::new(view, false);
            let (name, at) = sim.middle();
            sim.press(at);
            sim.event(button(false));
            assert_eq!(sim.selected(), [name.clone()]);

            sim.send(Message::RenameStart);
            sim.app.tab_mut().rename.as_mut().expect("the field").opened -= Duration::from_secs(1);
            let update = window(&mut sim, &format!("{view:?}, a new name"));
            assert!(update.nodes.iter().any(|(_, n)| n.label() == Some("New name")), "{view:?}");
            sim.app.tab_mut().rename = None;

            sim.send(Message::QuickLook);
            let look = window(&mut sim, &format!("{view:?}, Quick Look"));
            assert_eq!(all_of(&look, "Close").len(), 2, "the window's and its own");
            sim.app.quick_look.as_mut().expect("the look").preview = quicklook::Preview::Text("read in it".into());
            let look = window(&mut sim, &format!("{view:?}, Quick Look of a text"));
            assert!(look.nodes.iter().any(|(_, n)| n.value() == Some("read in it")), "{view:?}");
            sim.send(Message::QuickLook);

            sim.send(Message::SearchOpen);
            let update = window(&mut sim, &format!("{view:?}, a search"));
            assert!(update.nodes.iter().any(|(_, n)| n.placeholder() == Some("Search")), "{view:?}");
            sim.send(Message::SearchClose);

            let mut edit = pathbar::PathEdit::new(String::new());
            let (request, dir) = edit.input("/srv/a".into(), Path::new("/srv")).expect("the folder is asked for");
            edit.listed(request, dir, vec!["alpha".into(), "area".into()], Path::new("/srv"));
            sim.app.path_edit = Some(edit);
            let update = window(&mut sim, &format!("{view:?}, a path"));
            buttons(&update, &["alpha", "area"], "a path");
            sim.app.path_edit = None;

            sim.send(Message::TabNew);
            let title = sim.app.tab().title.clone();
            let update = window(&mut sim, &format!("{view:?}, two tabs"));
            let tabs: Vec<_> = all_of(&update, &title).into_iter().filter(|n| n.is_selected().is_some()).collect();
            let shown: Vec<_> = tabs.iter().map(|n| n.is_selected()).collect();
            assert_eq!(shown, [Some(false), Some(true)], "{view:?}: the second is the one shown");
            // Its cross is there for the pointer.
            let b = tabs[1].bounds().expect("a place");
            let on_it = mouse::Cursor::Available(Point::new(((b.x0 + b.x1) / 2.0) as f32, ((b.y0 + b.y1) / 2.0) as f32));
            let update = sim.ui(|ui, renderer, _| read_under(ui, renderer, SIZE, on_it));
            holds_all(&update, "two tabs under the pointer");
            buttons(&update, &[&format!("Close {title}")], "two tabs");
        }
    }

    #[test]
    fn the_other_places_are_told_and_by_name() {
        let _still = anim::still();
        let mut sim = Sim::new(View::List, false);
        sim.send(Message::GoOtherLocations);
        let disc = other::ComputerEntry {
            name: "The disc".into(),
            subtitle: "/dev/disc".into(),
            icon: widget::icon::from_name("drive-harddisk").handle(),
            target: other::EntryTarget::Go(Location::Path("/".into())),
            usage: None,
            eject: None,
        };
        sim.app.other.computer = vec![disc];
        let update = window(&mut sim, "the other places");
        buttons(&update, &["The disc", "Connect"], "the other places");
    }

    /// What a click asked of the one called `name` sends.
    fn asked_of(sim: &mut Sim, name: &str, what: &str) -> Vec<Message> {
        // Today's bar of an operation says nothing: its words have the number.
        let update = if look::nevoa() { window(sim, what) } else { sim.ui(|ui, renderer, _| read(ui, renderer, SIZE)) };
        let mut of = clicked(&update).into_iter().filter(|(_, n)| n.label() == Some(name));
        let id = of.next().unwrap_or_else(|| panic!("{what}: no {name}")).0;
        assert!(of.next().is_none(), "{what}: two {name}");
        let request = ActionRequest { action: Action::Click, target_tree: TreeId::ROOT, target_node: id, data: None };
        sim.asked(Event::A11y(Id::from(id.0), request))
    }

    /// It is in the place's row, which is itself one to be clicked: only the
    /// device is let go, and nobody goes to it.
    #[test]
    fn a_device_is_ejected_by_its_own_button_alone() {
        use cosmic_files::mounter::{MounterItem, MounterKey};
        let _still = anim::still();
        let mut sim = Sim::new(View::List, false);
        let device = |name: &str| places::Place {
            name: name.into(),
            symbol: places::sf("externaldrive"),
            target: places::Target::Go(Location::Path(format!("/run/{name}").into())),
            eject: Some((MounterKey("a test"), MounterItem::None)),
            usage: None,
            bookmark: None,
        };
        sim.app.sections = vec![places::Section { title: "Locations", places: vec![device("One"), device("Other")] }];
        for name in ["Eject One", "Eject Other"] {
            let said = asked_of(&mut sim, name, "the devices");
            assert!(matches!(said[..], [Message::Unmount(MounterKey("a test"), _)]), "{name}: {said:?}");
        }
    }

    /// Each operation has a button of its own, and each of them ends that one.
    #[test]
    fn what_goes_on_is_told_and_each_is_cancelled_by_its_own_button() {
        use cosmic_files::operation::{Controller, Operation};
        let _still = anim::still();
        let mut sim = Sim::new(View::List, false);
        for (id, name) in [(1, "one"), (2, "other")] {
            let copy = Operation::Copy { paths: vec![format!("/tmp/{name}").into()], to: "/tmp/there".into() };
            sim.app.ops.insert_test_op(id, copy, Controller::default(), 0.4);
        }
        sim.app.ops.show_persistent_error("It did not work".into());
        // Come in, which takes a moment with the animations off too.
        std::thread::sleep(Duration::from_millis(400));
        for id in [1, 2] {
            let said = asked_of(&mut sim, &format!("Cancel operation {id}"), "what goes on");
            assert!(matches!(said[..], [Message::Op(ops::Event::Cancel(of))] if of == id), "{id}: {said:?}");
        }
        let said = asked_of(&mut sim, "Dismiss: It did not work", "what went wrong");
        assert!(matches!(said[..], [Message::Op(ops::Event::DismissError(_))]), "{said:?}");
    }

    #[test]
    fn what_open_and_save_ask_is_told_and_by_name() {
        let _still = anim::still();
        for (kind, accept) in [("open_file", "Open"), ("save_file", "Save")] {
            let mut sim = Sim::new(View::List, false);
            let request = format!(
                r#"{{"kind":"{kind}","accept_label":"{accept}","current_name":"mine.txt",
                    "filters":[{{"name":"Pictures","rules":[]}},{{"name":"Texts","rules":[]}}],"current_filter":1,
                    "choices":[{{"id":"a","label":"Read only","options":[],"selected":"true"}}]}}"#
            );
            let mut state = chooser::ChooserState::new(serde_json::from_str(&request).expect("a request"), None);
            state.active_filter = Some(1);
            sim.app.chooser = Some(state);
            sim.frame();
            let update = window(&mut sim, kind);
            buttons(&update, &["Cancel", accept, "Read only"], kind);
            assert_eq!(all_of(&update, "Read only")[0].toggled(), Some(Toggled::True), "{kind}");

            sim.app.chooser.as_mut().unwrap().filter_menu_open = true;
            let update = window(&mut sim, &format!("{kind}, the types"));
            let ticked = |name: &str| {
                let of_menu = all_of(&update, name).into_iter().filter(|n| n.role() == Role::CheckBox);
                of_menu.map(|n| n.toggled()).collect::<Vec<_>>()
            };
            assert_eq!((ticked("Pictures"), ticked("Texts")), (vec![Some(Toggled::False)], vec![Some(Toggled::True)]), "{kind}");
            sim.app.chooser.as_mut().unwrap().filter_menu_open = false;

            sim.app.chooser.as_mut().unwrap().overwrite_confirm = Some(sim.dir.join("mine.txt"));
            buttons(&card(&mut sim, "written over"), &["Cancel", "Replace"], "written over");
        }
    }
}
