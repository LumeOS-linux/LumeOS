//! What a busy program finds waiting reaches the widgets where the pointer
//! was as each thing happened, not where it is once all of them are in.

use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Headless};
use cosmic::iced::advanced::widget::{Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, clipboard, overlay};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, mouse, touch, window};
use cosmic::{Element, Renderer};
use std::time::Duration;

const HERE: Point = Point::new(50.0, 50.0);
const THERE: Point = Point::new(250.0, 50.0);
const WINDOW: Size = Size::new(400.0, 400.0);

const PRESS: Event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
const RELEASE: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
const WHEEL: Event = Event::Mouse(mouse::Event::WheelScrolled { delta: mouse::ScrollDelta::Lines { x: 0.0, y: 1.0 } });
/// Something that is not the pointer's.
const OTHER: Event = Event::Window(window::Event::Focused);
const LEFT: Event = Event::Mouse(mouse::Event::CursorLeft);

#[derive(Debug, Clone, PartialEq)]
enum Said {
    Pressed(&'static str),
    Twice(&'static str),
    Rolled(&'static str),
    In(&'static str),
    Out(&'static str),
    Slid(f32),
    Row(&'static str),
    Closed,
}

fn moved(x: f32, y: f32) -> Event {
    Event::Mouse(mouse::Event::CursorMoved { position: Point::new(x, y) })
}

fn to(at: Point) -> Event {
    moved(at.x, at.y)
}

fn software() -> Renderer {
    let new = <Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    cosmic::iced::futures::executor::block_on(new).expect("tiny-skia")
}

/// Where the pointer is after each of `events`, as the window has it.
fn instants(events: &[Event]) -> Vec<mouse::Cursor> {
    let mut at = mouse::Cursor::Unavailable;
    let instants = events.iter().map(|event| {
        match event {
            Event::Mouse(mouse::Event::CursorMoved { position })
            | Event::Touch(
                touch::Event::FingerPressed { position, .. }
                | touch::Event::FingerMoved { position, .. }
                | touch::Event::FingerLifted { position, .. },
            ) => at = mouse::Cursor::Available(*position),
            Event::Mouse(mouse::Event::CursorLeft) => at = mouse::Cursor::Unavailable,
            _ => {}
        }
        at
    });
    instants.collect()
}

/// What is said of `events`, all found at once, by a program that is never late.
fn said(view: impl Fn() -> Element<'static, Said>, events: &[Event]) -> Vec<Said> {
    said_after(Duration::MAX, view, events)
}

/// The same, by one that is late once the batch took `late`: with none, at once.
fn said_after(late: Duration, view: impl Fn() -> Element<'static, Said>, events: &[Event]) -> Vec<Said> {
    let (mut renderer, mut messages) = (software(), Vec::new());
    let cursors = instants(events);
    let last = cursors.last().copied().unwrap_or_default();
    let mut ui = UserInterface::build(view(), WINDOW, Cache::default(), &mut renderer);
    let (_, statuses) = ui.update_at(events, cursors, last, &mut renderer, &mut clipboard::Null, &mut messages, late);
    assert_eq!(statuses.len(), events.len(), "each has its answer: the program's listeners are told by it");
    messages
}

/// Two things side by side, each `100` tall and `200` wide.
fn pair(acts_on_press: bool) -> Element<'static, Said> {
    let one = |name: &'static str| -> Element<'static, Said> {
        let face = cosmic::widget::Space::new().width(200.0).height(100.0);
        if acts_on_press {
            cosmic::widget::mouse_area(face).on_press(Said::Pressed(name)).into()
        } else {
            cosmic::widget::button::custom(face).padding(0).on_press(Said::Pressed(name)).into()
        }
    };
    cosmic::widget::row::with_children(vec![one("here"), one("there")]).width(Length::Shrink).into()
}

#[test]
fn a_click_is_of_what_was_under_the_pointer_then() {
    for acts_on_press in [true, false] {
        let events = [to(HERE), PRESS, RELEASE, to(THERE)];
        assert_eq!(said(|| pair(acts_on_press), &events), [Said::Pressed("here")], "acts on press: {acts_on_press}");
    }
}

#[test]
fn a_click_is_not_lost_when_the_pointer_leaves_at_once() {
    for acts_on_press in [true, false] {
        let events = [to(HERE), PRESS, RELEASE, LEFT];
        assert_eq!(said(|| pair(acts_on_press), &events), [Said::Pressed("here")], "acts on press: {acts_on_press}");
    }
}

/// As on every other desktop: pressed on one and let go on another is of none.
#[test]
fn a_press_let_go_on_the_next_button_is_of_neither() {
    assert_eq!(said(|| pair(false), &[to(HERE), PRESS, to(THERE), RELEASE]), []);
}

/// `0`, with a menu over its top left corner until something is pressed: a row
/// of it, or, closing it, anything else.
/// What else it does is `1`.
struct Menu(Element<'static, Said>, Then);

/// What a menu does at a move, after as many.
#[derive(Debug, Clone, Copy)]
enum Then {
    Stays,
    Goes(u32),
    /// Over all of the window, as with another menu open beside it.
    Grows(u32),
}

const MENU: Rectangle = Rectangle { x: 0.0, y: 0.0, width: 100.0, height: 100.0 };

struct Open {
    open: bool,
    all: bool,
    then: Then,
}

impl Widget<Said, cosmic::Theme, Renderer> for Menu {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Open>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Open { open: true, all: false, then: self.1 })
    }

    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.0)]
    }

    fn diff(&mut self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_mut(&mut self.0));
    }

    fn size(&self) -> Size<Length> {
        self.0.as_widget().size()
    }

    fn layout(&mut self, tree: &mut Tree, renderer: &Renderer, limits: &layout::Limits) -> layout::Node {
        self.0.as_widget_mut().layout(&mut tree.children[0], renderer, limits)
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Said>,
        viewport: &Rectangle,
    ) {
        self.0.as_widget_mut().update(&mut tree.children[0], event, layout, cursor, renderer, clipboard, shell, viewport);
    }

    fn draw(&self, _: &Tree, _: &mut Renderer, _: &cosmic::Theme, _: &renderer::Style, _: Layout<'_>, _: mouse::Cursor, _: &Rectangle) {}

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        _: Layout<'b>,
        _: &Renderer,
        _: &Rectangle,
        _: Vector,
    ) -> Option<overlay::Element<'b, Said, cosmic::Theme, Renderer>> {
        let open = tree.state.downcast_mut::<Open>();
        open.open.then(|| overlay::Element::new(Box::new(Rows(open))))
    }
}

struct Rows<'a>(&'a mut Open);

impl overlay::Overlay<Said, cosmic::Theme, Renderer> for Rows<'_> {
    fn layout(&mut self, _: &Renderer, _: Size) -> layout::Node {
        layout::Node::new(if self.0.all { WINDOW } else { MENU.size() })
    }

    fn update(&mut self, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, _: &Renderer, _: &mut dyn Clipboard, shell: &mut Shell<'_, Said>) {
        if self.0.open && *event == PRESS {
            shell.publish(if cursor.is_over(layout.bounds()) { Said::Row("first") } else { Said::Closed });
            self.0.open = false;
            shell.invalidate_layout();
            shell.capture_event();
        }
        if self.0.open && matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. })) {
            match &mut self.0.then {
                Then::Goes(0) => {
                    shell.publish(Said::Closed);
                    self.0.open = false;
                    shell.invalidate_layout();
                }
                Then::Grows(0) if !self.0.all => {
                    self.0.all = true;
                    shell.invalidate_layout();
                }
                Then::Goes(n @ 1..) | Then::Grows(n @ 1..) => *n -= 1,
                _ => {}
            }
        }
    }

    fn mouse_interaction(&self, layout: Layout<'_>, cursor: mouse::Cursor, _: &Renderer) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) { mouse::Interaction::Pointer } else { mouse::Interaction::None }
    }

    fn draw(&self, _: &mut Renderer, _: &cosmic::Theme, _: &renderer::Style, _: Layout<'_>, _: mouse::Cursor) {}
}

fn menu(under: Element<'static, Said>) -> Element<'static, Said> {
    Element::new(Menu(under, Then::Stays))
}

#[test]
fn a_row_of_a_menu_is_pressed_though_the_pointer_went_on() {
    for then in [to(THERE), LEFT] {
        assert_eq!(said(|| menu(pair(true)), &[to(HERE), PRESS, RELEASE, then]), [Said::Row("first")]);
    }
}

/// The menu goes with the first click; the second is of what was beneath it.
#[test]
fn a_click_after_the_one_that_closes_a_menu_is_not_lost() {
    for acts_on_press in [true, false] {
        let events = [to(THERE), PRESS, RELEASE, to(HERE), PRESS, RELEASE, to(THERE)];
        assert_eq!(said(|| menu(pair(acts_on_press)), &events), [Said::Closed, Said::Pressed("here")], "acts on press: {acts_on_press}");
    }
}

/// It goes at the third of five moves that end in the same place: the click
/// after them is of what was beneath it, there.
#[test]
fn a_click_after_a_menu_gone_in_the_middle_of_a_move_is_of_what_is_there() {
    for acts_on_press in [true, false] {
        let way = [moved(5.0, 5.0), moved(20.0, 30.0), moved(250.0, 40.0), moved(80.0, 80.0), to(HERE)];
        let events = [&way[..], &[PRESS, RELEASE, to(THERE)]].concat();
        let view = || Element::new(Menu(pair(acts_on_press), Then::Goes(2)));
        assert_eq!(said(view, &events), [Said::Closed, Said::Pressed("here")], "acts on press: {acts_on_press}");
    }
}

/// Buttons, areas that tell of the pointer, and a slider, one under the other.
fn all() -> Element<'static, Said> {
    let area = |name: &'static str| -> Element<'static, Said> {
        let face = cosmic::widget::Space::new().width(100.0).height(50.0);
        cosmic::widget::mouse_area(face).on_press(Said::Pressed(name)).on_enter(Said::In(name)).on_exit(Said::Out(name)).on_double_press(Said::Twice(name)).on_scroll(move |_| Said::Rolled(name)).into()
    };
    let areas = cosmic::widget::row::with_children(["a", "b", "c", "d"].map(area));
    let slider = cosmic::widget::slider(0.0..=100.0, 50.0, Said::Slid).step(1.0).width(200.0);
    cosmic::widget::column::with_children(vec![pair(false), areas.into(), slider.into()]).into()
}

/// The slider's middle, `x` along it.
fn on_slider(x: f32) -> Point {
    Point::new(x, 160.0)
}

/// An area says some things twice in a row, late or not: once will do.
fn once(mut said: Vec<Said>) -> Vec<Said> {
    said.dedup_by(|b, a| a == b && matches!(a, Said::In(_) | Said::Out(_) | Said::Rolled(_)));
    said
}

/// Dragged far while the program was busy, it says once where it is.
#[test]
fn a_drag_found_late_is_told_once_and_what_it_passed_is_not() {
    let mut events = vec![to(on_slider(100.0)), PRESS];
    events.extend((0..16).map(|i| to(on_slider(20.0 + i as f32 * 10.0))));
    let all_said = said(all, &events);
    let slid = all_said.iter().filter(|s| matches!(s, Said::Slid(_))).count();
    assert!(slid <= 2, "the press, and where it is now: {all_said:?}");
    assert!(matches!(all_said.last(), Some(Said::Slid(v)) if *v > 80.0), "{all_said:?}");

    // Across all four areas: only the last one is ever entered.
    let across: Vec<Event> = (0..40).map(|i| moved(5.0 + i as f32 * 10.0, 125.0)).collect();
    assert_eq!(once(said(all, &across)), [Said::In("d")]);
}

/// The four areas, by where their middles are.
fn area(i: u8) -> Event {
    moved(50.0 + 100.0 * f32::from(i), 125.0)
}

#[test]
fn what_comes_between_two_moves_is_of_the_first() {
    use Said::{In, Out, Pressed, Rolled, Twice};

    assert_eq!(once(said(all, &[area(0), WHEEL, area(3)])), [In("a"), Rolled("a"), Out("a"), In("d")]);
    assert_eq!(once(said(all, &[area(0), OTHER, area(3)])), [In("a"), Out("a"), In("d")]);

    let twice = [area(1), PRESS, RELEASE, PRESS, RELEASE, area(2)];
    let heard = said(all, &twice);
    assert!(heard.contains(&Pressed("b")) && heard.contains(&Twice("b")), "{heard:?}");
    assert!(!heard.contains(&Pressed("c")) && !heard.contains(&Twice("c")), "{heard:?}");
}

/// Two fingers down on two buttons, and up again: neither is told of the other.
#[test]
fn each_finger_presses_what_is_under_it() {
    let (one, two) = (touch::Finger(1), touch::Finger(2));
    let down = |id, position| Event::Touch(touch::Event::FingerPressed { id, position });
    let up = |id, position| Event::Touch(touch::Event::FingerLifted { id, position });
    let events = [down(one, HERE), up(one, HERE), down(two, THERE), up(two, THERE)];
    assert_eq!(said(|| pair(false), &events), [Said::Pressed("here"), Said::Pressed("there")]);
}

/// What is beneath a menu that opens another in the middle of a move is told
/// of the pointer as the menus are then, not as they were.
#[test]
fn what_a_menu_grows_over_in_the_middle_of_a_move_is_not_entered() {
    let way = [moved(5.0, 5.0), moved(20.0, 30.0), moved(140.0, 90.0), moved(145.0, 100.0), area(1)];
    let over = |then| once(said(|| Element::new(Menu(all(), then)), &way));
    assert_eq!(over(Then::Stays), [Said::In("b")]);
    assert_eq!(over(Then::Grows(2)), []);
    assert_eq!(over(Then::Grows(4)), [], "at the last of them");
}

/// One that opens at a click hears of what comes after the batch it opened
/// in, as before: until then all of it is what is beneath's.
#[test]
fn a_menu_opened_by_a_click_takes_the_next_batch() {
    let (mut renderer, mut messages) = (software(), Vec::new());
    let names = ["One", "Two", "Three"];
    let list = cosmic::widget::dropdown(&names, None, |_| Said::Row("chosen"));
    let view = cosmic::widget::column::with_children(vec![list.width(Length::Fixed(200.0)).into(), pair(false)]);
    let mut ui = UserInterface::build(Element::from(view), WINDOW, Cache::default(), &mut renderer);
    let mut tell = |events: &[Event]| {
        messages.clear();
        let cursors = instants(events);
        let last = cursors.last().copied().unwrap_or_default();
        let _ = ui.update_at(events, cursors, last, &mut renderer, &mut clipboard::Null, &mut messages, Duration::MAX);
        messages.clone()
    };
    let (on, below) = (moved(20.0, 12.0), moved(60.0, 60.0));
    assert_eq!(tell(&[on, PRESS, RELEASE, below.clone()]), [], "opened, and nothing else heard");
    assert_eq!(tell(&[below, PRESS, RELEASE, to(Point::new(300.0, 300.0))]), [Said::Row("chosen")]);
}

/// Where the pointer is for each event, as a program is told: that of the last
/// of the moves with nothing else between them.
fn settled(events: &[Event]) -> Vec<mouse::Cursor> {
    let mut cursors = instants(events);
    let moving = |event: &Event| match event {
        Event::Mouse(mouse::Event::CursorMoved { .. }) => Some(None),
        Event::Touch(touch::Event::FingerMoved { id, .. }) => Some(Some(*id)),
        _ => None,
    };
    for i in (1..events.len()).rev() {
        if moving(&events[i]).is_some() && moving(&events[i]) == moving(&events[i - 1]) {
            cursors[i - 1] = cursors[i];
        }
    }
    cursors
}

/// `events` one at a time, to the same interface.
fn said_one_by_one(view: impl Fn() -> Element<'static, Said>, events: &[Event]) -> Vec<Said> {
    let (mut renderer, mut messages) = (software(), Vec::new());
    let mut ui = UserInterface::build(view(), WINDOW, Cache::default(), &mut renderer);
    for (event, at) in events.iter().zip(settled(events)) {
        let _ = ui.update(std::slice::from_ref(event), at, &mut renderer, &mut clipboard::Null, &mut messages);
    }
    messages
}

/// Four hundred batches of whatever may come, always the same ones.
fn batches() -> impl Iterator<Item = Vec<Event>> {
    let mut seed = 0x2545_F491_u32;
    let mut roll = move |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % n
    };
    (0..400).map(move |_| {
        (0..2 + roll(14))
            .map(|_| {
                let position = Point::new(roll(400) as f32, roll(190) as f32);
                let id = touch::Finger(u64::from(roll(2)));
                match roll(13) {
                    0..=4 => to(position),
                    5 | 6 => PRESS,
                    7 | 8 => RELEASE,
                    9 => LEFT,
                    10 => WHEEL,
                    11 => OTHER,
                    _ => Event::Touch(match roll(3) {
                        0 => touch::Event::FingerPressed { id, position },
                        1 => touch::Event::FingerMoved { id, position },
                        _ => touch::Event::FingerLifted { id, position },
                    }),
                }
            })
            .collect()
    })
}

fn sorted(said: Vec<Said>) -> Vec<String> {
    let mut said: Vec<String> = said.iter().map(|s| format!("{s:?}")).collect();
    said.sort();
    said
}

/// Found all at once or one by one, what is said is the same. (Not in which
/// order: a menu hears of all of them before what is beneath it does. Nor for
/// one that grows in the middle of a move, which one by one is entered first.)
#[test]
fn all_at_once_is_as_one_by_one() {
    let mut clicks = 0;
    for (round, events) in batches().enumerate() {
        for with_menu in [None, Some(Then::Stays), Some(Then::Goes(2))] {
            let view = || with_menu.map_or_else(all, |then| Element::new(Menu(all(), then)));
            let (at_once, by_one) = (said(view, &events), said_one_by_one(view, &events));
            clicks += at_once.iter().filter(|s| matches!(s, Said::Pressed(_) | Said::Row(_))).count();
            assert_eq!(sorted(at_once), sorted(by_one), "round {round}, menu: {with_menu:?}: {events:?}");
        }
    }
    assert!(clicks > 100, "it is of something: {clicks}");
}

/// To the left as to the right, in one move: the area left hears of it though
/// the one entered, before it in the row, took the move.
#[test]
fn the_area_left_is_told_whichever_way_the_pointer_goes() {
    for (from, to, [left, entered]) in [(3, 0, ["d", "a"]), (0, 3, ["a", "d"])] {
        let said = once(said(all, &[area(from), OTHER, area(to)]));
        assert!(said.contains(&Said::Out(left)) && said.contains(&Said::In(entered)), "from {left}: {said:?}");
    }
}

/// Late, it is told only where each run of moves ended: no press, release,
/// wheel, finger, or coming in or out is lost, and what it says again and
/// again of the same place it says once.
#[test]
fn late_as_it_may_be_nothing_but_moves_is_left_out() {
    let once = |said: Vec<Said>| {
        let (mut menu, mut base): (Vec<Said>, Vec<Said>) = said.into_iter().partition(|said| matches!(said, Said::Row(_) | Said::Closed));
        base.dedup_by(|b, a| a == b && matches!(a, Said::In(_) | Said::Out(_) | Said::Rolled(_) | Said::Slid(_)));
        menu.append(&mut base);
        sorted(menu)
    };
    for (round, events) in batches().enumerate() {
        for with_menu in [false, true] {
            let view = || if with_menu { menu(all()) } else { all() };
            let (late, in_time) = (said_after(Duration::ZERO, view, &events), said(view, &events));
            assert_eq!(once(late), once(in_time), "round {round}, menu: {with_menu}: {events:?}");
        }
    }
}

/// Dragged and let go while the program was late: it ends where it was let
/// go, by a mouse and by a finger.
#[test]
fn a_drag_ends_where_it_was_let_go_however_late() {
    let along = |i: u8| on_slider(20.0 + f32::from(i) * 10.0);
    let id = touch::Finger(1);
    let finger = |of: fn(touch::Finger, Point) -> touch::Event, at| Event::Touch(of(id, at));
    let mouse = [vec![to(along(8)), PRESS], (0..16).map(|i| to(along(i))).collect(), vec![RELEASE], (0..8).map(|i| to(along(i))).collect()].concat();
    let touch = [
        vec![finger(|id, position| touch::Event::FingerPressed { id, position }, along(8))],
        (0..16).map(|i| finger(|id, position| touch::Event::FingerMoved { id, position }, along(i))).collect(),
        vec![finger(|id, position| touch::Event::FingerLifted { id, position }, along(15))],
    ]
    .concat();
    for events in [mouse, touch] {
        let (late, in_time) = (said_after(Duration::ZERO, all, &events), said(all, &events));
        let last = |said: &[Said]| said.iter().rev().find(|said| matches!(said, Said::Slid(_))).cloned();
        assert!(matches!(last(&late), Some(Said::Slid(x)) if x > 80.0), "{late:?}");
        assert_eq!(last(&late), last(&in_time));
    }
}

/// Tells where each move it hears of was, and keeps it to itself if `.0`.
struct Heard(bool);

impl Heard {
    fn hears(&self, event: &Event, shell: &mut Shell<'_, Said>) {
        if let Event::Mouse(mouse::Event::CursorMoved { position }) = event {
            shell.publish(Said::Slid(position.x));
            if self.0 {
                shell.capture_event();
            }
        }
    }
}

/// What tells of each move that gets to it, with another over it or not.
struct Base(Option<Heard>);

impl Widget<Said, cosmic::Theme, Renderer> for Base {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Fill)
    }

    fn layout(&mut self, _: &mut Tree, _: &Renderer, limits: &layout::Limits) -> layout::Node {
        layout::Node::new(limits.max())
    }

    fn update(
        &mut self,
        _: &mut Tree,
        event: &Event,
        _: Layout<'_>,
        _: mouse::Cursor,
        _: &Renderer,
        _: &mut dyn Clipboard,
        shell: &mut Shell<'_, Said>,
        _: &Rectangle,
    ) {
        match &self.0 {
            None => Heard(false).hears(event, shell),
            Some(_) if matches!(event, Event::Mouse(mouse::Event::CursorMoved { .. })) => shell.publish(Said::In("beneath")),
            Some(_) => {}
        }
    }

    fn draw(&self, _: &Tree, _: &mut Renderer, _: &cosmic::Theme, _: &renderer::Style, _: Layout<'_>, _: mouse::Cursor, _: &Rectangle) {}

    fn overlay<'b>(
        &'b mut self,
        _: &'b mut Tree,
        _: Layout<'b>,
        _: &Renderer,
        _: &Rectangle,
        _: Vector,
    ) -> Option<overlay::Element<'b, Said, cosmic::Theme, Renderer>> {
        self.0.as_ref().map(|over| overlay::Element::new(Box::new(Veil(over))))
    }
}

struct Veil<'a>(&'a Heard);

impl overlay::Overlay<Said, cosmic::Theme, Renderer> for Veil<'_> {
    fn layout(&mut self, _: &Renderer, _: Size) -> layout::Node {
        layout::Node::new(WINDOW)
    }

    fn update(&mut self, event: &Event, _: Layout<'_>, _: mouse::Cursor, _: &Renderer, _: &mut dyn Clipboard, shell: &mut Shell<'_, Said>) {
        self.0.hears(event, shell);
    }

    fn draw(&self, _: &mut Renderer, _: &cosmic::Theme, _: &renderer::Style, _: Layout<'_>, _: mouse::Cursor) {}
}

/// Two sweeps, a click after each.
fn sweeps() -> Vec<Event> {
    let sweep = |from: f32| (0..300).map(move |i| moved(from + i as f32, 50.0));
    sweep(0.0).chain([PRESS, RELEASE]).chain(sweep(50.0)).chain([PRESS, RELEASE]).collect()
}

#[test]
fn late_it_hears_of_where_each_click_was_and_of_nothing_on_the_way() {
    let late = said_after(Duration::ZERO, || Element::new(Base(None)), &sweeps());
    assert_eq!(late, [Said::Slid(299.0), Said::Slid(349.0)]);
}

/// What draws where the hand goes needs each: in time, none is left out.
#[test]
fn in_time_it_hears_of_every_move() {
    assert_eq!(said(|| Element::new(Base(None)), &sweeps()).len(), 600);
}

/// A menu that keeps the moves to itself keeps those left out, too.
#[test]
fn what_is_beneath_a_menu_is_not_told_of_the_moves_it_left_out() {
    for late in [Duration::ZERO, Duration::MAX] {
        let said = said_after(late, || Element::new(Base(Some(Heard(true)))), &sweeps());
        assert!(!said.contains(&Said::In("beneath")), "late after {late:?}: {said:?}");
    }
}
