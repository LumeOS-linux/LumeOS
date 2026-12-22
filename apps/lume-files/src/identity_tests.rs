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
pub(super) struct Board(pub(super) Vec<Vec<String>>);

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
        if text.starts_with("Item ") {
            self.0.names.push((text.to_string(), bounds));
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

const SIZE: Size = Size::new(1000.0, 700.0);

impl Drop for Sim {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Sim {
    /// A scratch folder of 200 files (or folders), open.
    fn new(view: View, folders: bool) -> Self {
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

    fn event(&mut self, event: Event) {
        let cursor = mouse::Cursor::Available(self.at);
        let messages = self.ui(|ui, renderer, board| {
            let mut messages = Vec::new();
            let _ = ui.update(&[event], cursor, renderer, board, &mut messages);
            messages
        });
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

    /// The items wholly in sight, each with a point on its name.
    fn shown(&mut self) -> Vec<(String, Point)> {
        let (mut look, id) = (Look::default(), self.app.tab().scroll_id.clone());
        self.ui(|ui, renderer, _| ui.operate(renderer, &mut Reader(&mut look, id)));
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
        Self(rects.iter().map(|r| r.id).find(|id| id >> 100 == 1).expect("the pane's"))
    }

    fn offer(&self, sim: &mut Sim, event: OfferEvent<cosmic::iced::clipboard::dnd::DndSurface>) {
        sim.event(Event::Dnd(DndEvent::Offer(Some(self.0), event)));
    }

    fn at(&self, sim: &mut Sim, at: Point) {
        self.offer(sim, OfferEvent::Motion { x: at.x.into(), y: at.y.into() });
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

            let there = sim.there(at);
            over.at(&mut sim, Point::new(at.x + 1.0, at.y));
            over.let_go(&mut sim);
            assert_eq!(over.data(&mut sim), sim.folder(&there), "{view:?}");
        }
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

/// Two clicks in one place open a file only if both were on it.
#[test]
fn a_double_click_is_on_one_file() {
    let clicked = |sim: &mut Sim, name: &str| {
        let pos = sim.pos(name);
        sim.send(Message::Click(pos));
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

/// A rubber band over a group's header alone catches none of the row above.
#[test]
fn a_rubber_band_over_a_header_selects_nothing() {
    for view in [View::List, View::Grid] {
        let mut sim = Sim::new(view, false);
        sim.app.tab_mut().set_group(groups::GroupBy::Name);
        let few: Vec<String> = ["A 1", "A 2", "B 1", "B 2"].map(String::from).to_vec();
        sim.scan(&few);
        let (eff, w, inset) = (sim.app.effective_layout(), sim.app.content_w(), sim.app.header_h());
        let tab = sim.app.tab();
        assert_eq!(tab.groups.len(), 2, "{view:?}");
        let first = tab.groups[1].at;
        let row = match view {
            View::List => first,
            View::Grid => tab.grid_row_starts(view::grid_columns(&eff, w)).iter().position(|&s| s == first).unwrap(),
        };
        // The list starts under its column titles, 24 px tall.
        let top = inset + view::rows(tab, &eff, w).top(row) + if view == View::List { 24.0 } else { 0.0 };
        let head = Rectangle::new(Point::new(0.0, top - view::GROUP_HEADER_H + 4.0), Size::new(w, view::GROUP_HEADER_H - 8.0));
        assert_eq!(view::items_in_rect(tab, &eff, w, inset, head), Vec::<usize>::new(), "{view:?}");
        // Down to the first row under it: only that one.
        let more = Rectangle { height: view::GROUP_HEADER_H + 10.0, ..head };
        assert_eq!(view::items_in_rect(tab, &eff, w, inset, more), [2, 3][..if view == View::List { 1 } else { 2 }], "{view:?}");
    }
}
