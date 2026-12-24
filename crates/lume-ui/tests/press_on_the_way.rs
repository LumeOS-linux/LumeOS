//! A press on a `fast_wheel` still gliding from the wheel or the touchpad.
//! With `picks`, it is given to a row only if no other may have been seen
//! there, and otherwise it stops the list and is lost, with its release.
//! Without, which is every list but Files', it is as it was.

use std::time::{Duration, Instant};

use cosmic::iced::advanced::clipboard;
use cosmic::iced::advanced::renderer::Headless;
use cosmic::iced::advanced::widget::{Id, Operation, operation};
use cosmic::iced::runtime::user_interface::{Cache, UserInterface};
use cosmic::iced::widget::scroll_motion;
use cosmic::iced::{Event, Length, Point, Rectangle, Size, Vector, mouse, touch, window};
use cosmic::{Element, Renderer, widget};
use lume_ui::shell::fast_wheel::{fast_wheel, only_stopped};

const ROOM: Size = Size::new(300.0, 400.0);
const ROW: f32 = 30.0;
const N: usize = 400;

#[derive(Default)]
struct Offset(f32);

impl Operation for Offset {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<()>)) {
        operate(self);
    }

    fn scrollable(&mut self, _: Option<&Id>, _: Rectangle, _: Rectangle, at: Vector, _: &mut dyn operation::Scrollable) {
        self.0 = at.y;
    }
}

struct List {
    picks: bool,
    /// How long each frame is, one after the other and again.
    each: &'static [u64],
    /// How long each was.
    took: Vec<u64>,
    cache: Cache,
    renderer: Renderer,
    at: Point,
    start: Instant,
    ms: u64,
    /// Where it was, and until when.
    went: Vec<(u64, f32)>,
    said: Vec<usize>,
    captured: bool,
}

const NOTCH: mouse::ScrollDelta = mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 };
const PAD: mouse::ScrollDelta = mouse::ScrollDelta::Pixels { x: 0.0, y: -90.0 };

impl List {
    fn new(picks: bool, each: &'static [u64], y: f32, by: mouse::ScrollDelta) -> Self {
        let new = <Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let at = Point::new(100.0, y);
        let mut list = Self { picks, each, took: Vec::new(), cache: Cache::default(), renderer, at, start: Instant::now(), ms: 0, went: Vec::new(), said: Vec::new(), captured: false };
        list.tell(Event::Mouse(mouse::Event::CursorMoved { position: at }));
        for _ in 0..3 {
            list.tell(Event::Mouse(mouse::Event::WheelScrolled { delta: by }));
        }
        list
    }

    fn ui<T>(&mut self, with: impl FnOnce(&mut UserInterface<'_, usize, cosmic::Theme, Renderer>, &mut Renderer) -> T) -> T {
        let row = |i: usize| widget::button::custom(widget::Space::new()).padding(0).width(Length::Fill).height(ROW).on_press(i).into();
        let mut list = fast_wheel(widget::column::with_children((0..N).map(row))).height(Length::Fill);
        if self.picks {
            list = list.picks(|p| Some((p.y / ROW) as usize));
        }
        let mut ui = UserInterface::build(Element::from(list), ROOM, std::mem::take(&mut self.cache), &mut self.renderer);
        let out = with(&mut ui, &mut self.renderer);
        self.cache = ui.into_cache();
        out
    }

    fn tell(&mut self, event: Event) {
        scroll_motion::set_test_clock(Some(self.start + Duration::from_millis(self.ms)));
        let (cursor, mut said) = (mouse::Cursor::Available(self.at), Vec::new());
        let (_, status) = self.ui(|ui, renderer| ui.update(&[event], cursor, renderer, &mut clipboard::Null, &mut said));
        self.captured = status[0] == cosmic::iced::event::Status::Captured;
        self.said.append(&mut said);
    }

    fn frames(&mut self, ms: u64) {
        let until = self.ms + ms;
        while self.ms < until {
            self.took.push(self.each[self.took.len() % self.each.len()]);
            self.ms += self.took[self.took.len() - 1];
            let was = self.y();
            self.tell(Event::Window(window::Event::RedrawRequested(self.start + Duration::from_millis(self.ms))));
            if self.y() != was {
                self.went.push((self.ms, was));
            }
        }
    }

    fn y(&mut self) -> f32 {
        let mut offset = Offset::default();
        self.ui(|ui, renderer| ui.operate(renderer, &mut offset));
        offset.0
    }

    fn row(&self, y: f32) -> usize {
        ((self.at.y + y) / ROW) as usize
    }

    /// The rows that may have been seen at the pointer for 100 ms, with the
    /// screen two of the longest of the last frames behind (80 ms at the most,
    /// and if none is known: the first tells nothing).
    fn seen(&mut self) -> Vec<usize> {
        let longest = self.took.iter().skip(1).rev().take(4).max().copied().unwrap_or(40);
        let since = self.ms.saturating_sub(100 + (2 * longest).min(80));
        let ys: Vec<f32> = self.went.iter().filter(|(until, _)| *until >= since).map(|(_, y)| *y).collect();
        let now = self.y();
        ys.into_iter().chain([now]).map(|y| self.row(y)).collect()
    }
}

impl Drop for List {
    fn drop(&mut self) {
        scroll_motion::set_test_clock(None);
    }
}

fn button(button: mouse::Button, down: bool) -> Event {
    Event::Mouse(if down { mouse::Event::ButtonPressed(button) } else { mouse::Event::ButtonReleased(button) })
}

/// The left button, a finger.
fn pressed(at: Point, finger: bool, down: bool) -> Event {
    let id = touch::Finger(1);
    match (finger, down) {
        (false, _) => button(mouse::Button::Left, down),
        (true, true) => Event::Touch(touch::Event::FingerPressed { id, position: at }),
        (true, false) => Event::Touch(touch::Event::FingerLifted { id, position: at }),
    }
}

/// At 144 Hz, 75 and the 25 of a slow machine, and with short frames among long
/// ones; all over a row; until the list is still. Whatever frame of the last two is the one on the screen, no click
/// is of a row that is not on it.
#[test]
fn a_press_is_of_the_only_row_seen_or_only_stops_the_list() {
    for frames in [&[7][..], &[13], &[40], &[40, 13], &[27, 40, 13, 13]] {
        for by in [NOTCH, PAD] {
            for finger in [false, true] {
                let (mut chose, mut only) = (0, 0);
                for y in [200.5, 211.0, 226.0, 238.5] {
                    for k in 0..14 {
                        let mut list = List::new(true, frames, y, by);
                        list.frames(k * 40);
                        let (seen, was) = (list.seen(), list.y());
                        let what = format!("{by:?}, frames of {frames:?} ms, {} ms after, at {y}, finger {finger}: {seen:?}", k * 40);
                        let _ = only_stopped();
                        let at = list.at;
                        list.tell(pressed(at, finger, true));
                        let stopped = only_stopped();
                        assert!(!only_stopped(), "{what}: told once");
                        list.frames(80);
                        list.tell(pressed(at, finger, false));
                        // The next, 220 ms after the first, is as any.
                        list.frames(140);
                        assert_eq!(list.y(), was, "{what}: it went on");
                        let one = seen.iter().all(|row| *row == seen[0]);
                        assert_eq!((stopped, list.said.clone()), (!one, if one { vec![seen[0]] } else { vec![] }), "{what}");
                        *(if one { &mut chose } else { &mut only }) += 1;
                        list.said.clear();
                        list.tell(pressed(at, finger, true));
                        list.tell(pressed(at, finger, false));
                        assert_eq!((only_stopped(), list.said.clone()), (false, vec![list.row(was)]), "{what}: the next");
                    }
                }
                assert!(chose >= 8 && only >= 8, "{by:?}, frames of {frames:?} ms, finger {finger}: {chose} chose, {only} only stopped it");
            }
        }
    }
}

/// Of any button, and what is around the list is told that it was taken: the
/// press, and its release wherever it comes.
#[test]
fn a_press_that_only_stops_it_is_taken_with_its_release() {
    for which in [mouse::Button::Left, mouse::Button::Right, mouse::Button::Middle] {
        let mut list = List::new(true, &[13], 200.0, NOTCH);
        list.frames(52);
        list.tell(button(which, true));
        assert!(list.captured, "{which:?}");
        list.at = Point::new(100.0, 900.0);
        list.tell(button(which, false));
        assert!(list.captured, "{which:?}: its release");
        list.tell(button(which, false));
        assert!(!list.captured, "{which:?}: another release");
    }
}

/// Without `picks` nothing of it: the list goes on under the button as one that
/// nobody pressed, and what the rows say is what they said.
#[test]
fn a_list_that_does_not_ask_for_it_is_as_it_was() {
    for by in [NOTCH, PAD] {
        for after in [0, 52, 104, 208, 600] {
            let what = format!("{by:?}, {after} ms after");
            let (mut list, mut free) = (List::new(false, &[13], 200.0, by), List::new(false, &[13], 200.0, by));
            list.frames(after);
            free.frames(after);
            let was = list.y();
            let row = list.row(was);
            let _ = only_stopped();
            list.tell(button(mouse::Button::Left, true));
            for _ in 0..8 {
                list.frames(13);
                free.frames(13);
                assert_eq!(list.y(), free.y(), "{what}: it goes on");
            }
            list.tell(button(mouse::Button::Left, false));
            let still = list.y() == was;
            assert!(!only_stopped(), "{what}");
            if still {
                assert_eq!(list.said, [row], "{what}");
            } else if (list.y() - was).abs() > ROW {
                assert_eq!(list.said, [] as [usize; 0], "{what}: let go on another row");
            }
        }
    }
}
