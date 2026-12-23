//! What a busy program finds waiting reaches the widgets where the pointer
//! was as each thing happened, not where it is once all of them are in.

use cosmic::iced::advanced::clipboard;
use cosmic::iced::advanced::renderer::Headless;
use cosmic::iced::keyboard::{self, Key, Location, Modifiers, key};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, mouse, touch};
use cosmic::{Element, Renderer};

const HERE: Point = Point::new(50.0, 50.0);
const THERE: Point = Point::new(250.0, 50.0);
const WINDOW: Size = Size::new(400.0, 400.0);

const PRESS: Event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
const RELEASE: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));
const LEFT: Event = Event::Mouse(mouse::Event::CursorLeft);

#[derive(Debug, Clone, PartialEq)]
enum Said {
    Pressed(&'static str),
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

fn renderer() -> Renderer {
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
    let (mut renderer, mut messages) = (renderer(), Vec::new());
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
