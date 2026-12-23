//! What a busy program finds waiting reaches the widgets where the pointer
//! was as each thing happened, not where it is once all of them are in.

use cosmic::iced::advanced::clipboard;
use cosmic::iced::advanced::renderer::Headless;
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::{Event, Length, Point, Size, mouse};
use cosmic::{Element, Renderer};

const HERE: Point = Point::new(50.0, 50.0);
const THERE: Point = Point::new(250.0, 50.0);

/// Two things side by side, each `100` tall and `200` wide.
fn view(acts_on_press: bool) -> Element<'static, &'static str> {
    let one = |name: &'static str| -> Element<'static, &'static str> {
        let face = cosmic::widget::Space::new().width(200.0).height(100.0);
        if acts_on_press {
            cosmic::widget::mouse_area(face).on_press(name).into()
        } else {
            cosmic::widget::button::custom(face).padding(0).on_press(name).into()
        }
    };
    cosmic::widget::row::with_children(vec![one("here"), one("there")]).width(Length::Shrink).into()
}

/// What is said of `events`, all found at once, with the pointer at `last`
/// by then.
fn said(acts_on_press: bool, events: &[Event], last: mouse::Cursor) -> Vec<&'static str> {
    let new = <Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
    let mut renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
    let mut ui = UserInterface::build(view(acts_on_press), Size::new(400.0, 100.0), Cache::default(), &mut renderer);
    let mut messages = Vec::new();
    let _ = ui.update(events, last, &mut renderer, &mut clipboard::Null, &mut messages);
    messages
}

fn moved(position: Point) -> Event {
    Event::Mouse(mouse::Event::CursorMoved { position })
}

const PRESS: Event = Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left));
const RELEASE: Event = Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left));

#[test]
fn a_click_is_of_what_was_under_the_pointer_then() {
    for acts_on_press in [true, false] {
        let events = [moved(HERE), PRESS, RELEASE, moved(THERE)];
        assert_eq!(said(acts_on_press, &events, mouse::Cursor::Available(THERE)), ["here"], "acts on press: {acts_on_press}");
    }
}

#[test]
fn a_click_is_not_lost_when_the_pointer_leaves_at_once() {
    let events = [moved(HERE), PRESS, RELEASE, Event::Mouse(mouse::Event::CursorLeft)];
    for acts_on_press in [true, false] {
        assert_eq!(said(acts_on_press, &events, mouse::Cursor::Unavailable), ["here"], "acts on press: {acts_on_press}");
    }
}

/// As on every other desktop: pressed on one and let go on another is of none.
#[test]
fn a_press_let_go_on_the_next_button_is_of_neither() {
    let events = [moved(HERE), PRESS, moved(THERE), RELEASE];
    assert_eq!(said(false, &events, mouse::Cursor::Available(THERE)), [""; 0]);
}
