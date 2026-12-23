//! What a busy program finds waiting reaches the widgets where the pointer
//! was as each thing happened, not where it is once all of them are in.

use cosmic::iced::advanced::layout::{self, Layout};
use cosmic::iced::advanced::renderer::{self, Headless};
use cosmic::iced::advanced::widget::{Tree, Widget, tree};
use cosmic::iced::advanced::{Clipboard, Shell, clipboard, overlay};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, mouse, touch, window};
use cosmic::{Element, Renderer};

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

/// What is said of `events`, all found at once.
fn said(view: impl Fn() -> Element<'static, Said>, events: &[Event]) -> Vec<Said> {
    let (mut renderer, mut messages) = (software(), Vec::new());
    let cursors = instants(events);
    let last = cursors.last().copied().unwrap_or_default();
    let mut ui = UserInterface::build(view(), WINDOW, Cache::default(), &mut renderer);
    let (_, statuses) = ui.update_at(events, cursors, last, &mut renderer, &mut clipboard::Null, &mut messages);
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
struct Menu(Element<'static, Said>);

const MENU: Rectangle = Rectangle { x: 0.0, y: 0.0, width: 100.0, height: 100.0 };

struct Open(bool);

impl Widget<Said, cosmic::Theme, Renderer> for Menu {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Open>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(Open(true))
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
        open.0.then(|| overlay::Element::new(Box::new(Rows(open))))
    }
}

struct Rows<'a>(&'a mut Open);

impl overlay::Overlay<Said, cosmic::Theme, Renderer> for Rows<'_> {
    fn layout(&mut self, _: &Renderer, _: Size) -> layout::Node {
        layout::Node::new(MENU.size())
    }

    fn update(&mut self, event: &Event, layout: Layout<'_>, cursor: mouse::Cursor, _: &Renderer, _: &mut dyn Clipboard, shell: &mut Shell<'_, Said>) {
        if self.0.0 && *event == PRESS {
            shell.publish(if cursor.is_over(layout.bounds()) { Said::Row("first") } else { Said::Closed });
            self.0.0 = false;
            shell.invalidate_layout();
            shell.capture_event();
        }
    }

    fn mouse_interaction(&self, layout: Layout<'_>, cursor: mouse::Cursor, _: &Renderer) -> mouse::Interaction {
        if cursor.is_over(layout.bounds()) { mouse::Interaction::Pointer } else { mouse::Interaction::None }
    }

    fn draw(&self, _: &mut Renderer, _: &cosmic::Theme, _: &renderer::Style, _: Layout<'_>, _: mouse::Cursor) {}
}

fn menu(under: Element<'static, Said>) -> Element<'static, Said> {
    Element::new(Menu(under))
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

/// Found all at once or one by one, what is said is the same. (Not in which
/// order: a menu hears of all of them before what is beneath it does.)
#[test]
fn all_at_once_is_as_one_by_one() {
    let mut seed = 0x2545_F491_u32;
    let mut roll = move |n: u32| {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed % n
    };
    let sorted = |said: Vec<Said>| {
        let mut said: Vec<String> = said.iter().map(|s| format!("{s:?}")).collect();
        said.sort();
        said
    };
    let mut clicks = 0;
    for round in 0..400 {
        let events: Vec<Event> = (0..2 + roll(14))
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
            .collect();
        for with_menu in [false, true] {
            let view = || if with_menu { menu(all()) } else { all() };
            let (at_once, by_one) = (said(view, &events), said_one_by_one(view, &events));
            clicks += at_once.iter().filter(|s| matches!(s, Said::Pressed(_) | Said::Row(_))).count();
            assert_eq!(sorted(at_once), sorted(by_one), "round {round}, menu: {with_menu}: {events:?}");
        }
    }
    assert!(clicks > 100, "it is of something: {clicks}");
}

/// Measured with, never merged: what a frame's worth of a 1000 Hz mouse costs,
/// as before (`update`) and with each event's own pointer.
#[test]
#[ignore]
fn cost() {
    use cosmic::iced::window::RedrawRequest;
    use cosmic::iced::runtime::user_interface::State;
    use std::time::Instant;

    let many = || -> Element<'static, Said> {
        let rows = (0..30).map(|_| {
            let cells = (0..10).map(|_| {
                let face = cosmic::widget::Space::new().width(40.0).height(13.0);
                Element::from(cosmic::widget::button::custom(face).padding(0).on_press(Said::Pressed("cell")))
            });
            Element::from(cosmic::widget::row::with_children(cells))
        });
        cosmic::widget::column::with_children(rows).into()
    };
    let palette = lume_ui::palette::Palette::new_with_blur(true, cosmic::iced::Color::from_rgb(0.0, 0.43, 0.8), 0.9, true);
    // Within one target, and across the whole grid.
    for (what, step) in [("within", 0.5_f32), ("across", 23.0)] {
        for with_menu in ["none", "small, beside", "real, under the pointer", "142 fonts", "142 fonts, little beneath"] {
            let view = || match with_menu {
                "none" => many(),
                "small, beside" => menu(many()),
                "142 fonts" | "142 fonts, little beneath" => {
                    // The Terminal's list of fonts, as it opens it.
                    let lines = (0..142).map(|i| lume_ui::shell::menu::item(format!("Font Mono {i}"), Said::Row("font")).checked(i == 3).into()).collect();
                    let list = lume_ui::shell::menu::menu(lines, palette).width(200.0).scroll(270.0).view();
                    let over = cosmic::widget::popover::Position::Point(Point::new(10.0, 5.0));
                    let beneath = if with_menu == "142 fonts" { many() } else { pair(false) };
                    cosmic::widget::popover(beneath).popup(list).position(over).into()
                }
                _ => {
                    let rows = (0..20).map(|_| {
                        let name = cosmic::widget::text::body("A row of a menu");
                        Element::from(cosmic::widget::button::custom(name).padding(0).width(280.0).height(19.0).on_press(Said::Row("real")))
                    });
                    let rows = cosmic::widget::column::with_children(rows);
                    let over = cosmic::widget::popover::Position::Point(Point::new(10.0, 5.0));
                    cosmic::widget::popover(many()).popup(rows).position(over).into()
                }
            };
            let mut told: [(Vec<f64>, usize, usize); 2] = Default::default();
            let (mut renderer, mut messages) = (software(), Vec::new());
            let mut uis = [(); 2].map(|()| UserInterface::build(view(), WINDOW, Cache::default(), &mut renderer));
            for frame in 0..4000_u32 {
                let x = if step > 1.0 { 20.0 + (frame * 37 % 150) as f32 } else { 125.0 };
                let events: Vec<Event> = (0..16).map(|i| moved(x + (i as f32 * step) % 30.0, 120.0 + if step > 1.0 { (i % 9) as f32 * 15.0 } else { 0.0 })).collect();
                let cursors = instants(&events);
                let last = cursors[15];
                for way in if frame % 2 == 0 { [0, 1] } else { [1, 0] } {
                    messages.clear();
                    let of = cursors.clone();
                    let start = Instant::now();
                    let (state, _) = if way == 0 {
                        uis[way].update_before(&events, last, &mut renderer, &mut clipboard::Null, &mut messages)
                    } else {
                        uis[way].update_at(&events, of, last, &mut renderer, &mut clipboard::Null, &mut messages)
                    };
                    told[way].0.push(start.elapsed().as_secs_f64() * 1e6);
                    told[way].1 += usize::from(!matches!(state, State::Updated { redraw_request: RedrawRequest::Wait, .. }));
                    told[way].2 += messages.len();
                }
            }
            // It is what it says: a click where all this was is the menu's.
            if with_menu.starts_with("real") || with_menu.starts_with("142") {
                for ui in &mut uis {
                    messages.clear();
                    let click = [to(Point::new(125.0, 200.0)), PRESS, RELEASE];
                    let _ = ui.update_at(&click, instants(&click), mouse::Cursor::Available(Point::new(125.0, 200.0)), &mut renderer, &mut clipboard::Null, &mut messages);
                    assert!(matches!(messages[..], [Said::Row(_)]), "{messages:?}");
                }
            }
            for (way, (mut us, redraws, messages)) in ["before", "now"].into_iter().zip(told) {
                us.sort_by(f64::total_cmp);
                println!("{what} [menu: {with_menu}] {way}: median {:.2} us, p95 {:.2} us, redraws {redraws}, messages {messages}", us[2000], us[3800]);
            }
        }
    }
}
