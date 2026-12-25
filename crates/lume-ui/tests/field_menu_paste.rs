//! Paste, chosen in the right-click menu of a field, libcosmic's `text_input`.
//! The menu is a window of its own, and until the keyboard is back from it the
//! compositor gives the program no clipboard.

use std::cell::Cell;
use std::time::Duration;

use cosmic::iced::advanced::clipboard::{Clipboard, Kind};
use cosmic::iced::advanced::layout::{Layout, Limits, Node};
use cosmic::iced::advanced::renderer::Headless;
use cosmic::iced::advanced::widget::{Tree, operation};
use cosmic::iced::advanced::{Shell, Widget};
use cosmic::iced::keyboard::key::{Named, NativeCode, Physical};
use cosmic::iced::keyboard::{self, Key, Location, Modifiers};
use cosmic::iced::{Event, Rectangle, Size, mouse, window};
use cosmic::widget::text_context_menu::TextCtxAction as Choice;
use cosmic::widget::text_input::{State, TextInput};
use cosmic::{Renderer, Theme};

const ROOM: Size = Size::new(400.0, 40.0);
const NOTHING: [&str; 0] = [];

/// A clipboard that says nothing the first `closed` times it is asked.
struct Late(Cell<usize>);

impl Clipboard for Late {
    fn read(&self, _: Kind) -> Option<String> {
        let closed = self.0.get();
        self.0.set(closed.saturating_sub(1));
        (closed == 0).then(|| "7".to_owned())
    }

    fn write(&mut self, _: Kind, _: String) {}
}

/// A field with "vw" in it and the keyboard at its end. The app does not draw it
/// again by itself: what a test says next comes before that.
struct Field {
    input: TextInput<'static, String>,
    tree: Tree,
    node: Node,
    renderer: Renderer,
    clipboard: Late,
    /// It asked for another frame.
    again: bool,
}

impl Field {
    fn new(closed: usize) -> Self {
        Self::of(TextInput::new("", "vw").on_input(|text| text), closed)
    }

    fn of(mut input: TextInput<'static, String>, closed: usize) -> Self {
        let new = <Renderer as Headless>::new(cosmic::font::default(), 14.0.into(), Some("tiny-skia"));
        let renderer = cosmic::iced::futures::executor::block_on(new).expect("tiny-skia");
        let mut tree = Tree::new(&input as &dyn Widget<String, Theme, Renderer>);
        input.diff(&mut tree);
        let node = input.layout(&mut tree, &renderer, &Limits::new(Size::ZERO, ROOM));
        let state = tree.state.downcast_mut::<State>();
        state.focus();
        state.move_cursor_to_end();
        Self { input, tree, node, renderer, clipboard: Late(Cell::new(closed)), again: false }
    }

    fn state(&mut self) -> &mut State {
        self.tree.state.downcast_mut::<State>()
    }

    fn chooses(&mut self, choice: Choice) {
        self.state().choose_in_menu(choice);
    }

    /// What the field says at `event`.
    fn event(&mut self, event: Event) -> Vec<String> {
        let mut said = Vec::new();
        let mut shell = Shell::new(&mut said);
        let (layout, room) = (Layout::new(&self.node), Rectangle::with_size(ROOM));
        self.input.update(&mut self.tree, &event, layout, mouse::Cursor::Unavailable, &self.renderer, &mut self.clipboard, &mut shell, &room);
        self.again = shell.redraw_request() == window::RedrawRequest::NextFrame;
        said
    }

    fn frame(&mut self) -> Vec<String> {
        self.event(Event::Window(window::Event::RedrawRequested(std::time::Instant::now())))
    }

    fn key(&mut self, key: Key, text: Option<&str>) -> Vec<String> {
        self.event(Event::Keyboard(keyboard::Event::KeyPressed {
            modified_key: key.clone(),
            key,
            physical_key: Physical::Unidentified(NativeCode::Unidentified),
            location: Location::Standard,
            modifiers: Modifiers::empty(),
            text: text.map(Into::into),
            repeat: false,
        }))
    }

    fn types(&mut self, letter: &str) -> Vec<String> {
        self.key(Key::Character(letter.into()), Some(letter))
    }

    /// Nothing is pasted from here on, though it could be.
    fn stays(&mut self, why: &str) {
        self.clipboard.0.set(0);
        for _ in 0..3 {
            assert_eq!(self.frame(), NOTHING, "{why}");
        }
    }
}

#[test]
fn a_paste_from_the_menu_waits_for_the_clipboard() {
    let mut field = Field::new(2);
    field.chooses(Choice::Paste);
    for _ in 0..2 {
        assert_eq!(field.frame(), NOTHING);
        assert!(field.again, "it is asked for at the next frame");
    }
    assert_eq!(field.frame(), ["vw7"]);
    field.stays("it is pasted once");
}

#[test]
fn what_is_typed_right_after_a_paste_from_the_menu_goes_after_it() {
    let mut field = Field::new(0);
    field.chooses(Choice::Paste);
    assert_eq!(field.frame(), ["vw7"]);
    assert_eq!(field.types("a"), ["vw7a"]);
    // And with nothing between the two.
    let mut field = Field::new(1);
    field.chooses(Choice::Paste);
    assert_eq!(field.frame(), NOTHING);
    assert_eq!(field.types("a"), ["vw7", "vw7a"]);
}

#[test]
fn two_pastes_from_the_menu_are_two() {
    let mut field = Field::new(1);
    field.chooses(Choice::Paste);
    assert_eq!((field.frame(), field.frame()), (vec![], vec!["vw7".to_owned()]));
    field.clipboard.0.set(1);
    field.chooses(Choice::Paste);
    assert_eq!((field.frame(), field.frame()), (vec![], vec!["vw77".to_owned()]));
    field.stays("no third");
}

/// What did not come by then does not come out of nowhere, and nothing typed
/// waited for it.
#[test]
fn a_paste_that_did_not_come_is_given_up_by_whoever_goes_on() {
    let waits = || {
        let mut field = Field::new(usize::MAX);
        field.chooses(Choice::Paste);
        assert_eq!(field.frame(), NOTHING);
        field
    };
    let mut field = waits();
    assert_eq!(field.types("a"), ["vwa"]);
    field.stays("a letter was typed");
    let mut field = waits();
    field.key(Key::Named(Named::Escape), None);
    field.stays("Escape");
    let mut field = waits();
    field.event(Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)));
    field.stays("a press elsewhere");
    let mut field = waits();
    operation::Focusable::unfocus(field.state());
    field.stays("the keyboard went to another");
    let mut field = waits();
    std::thread::sleep(Duration::from_millis(1100));
    assert_eq!(field.frame(), NOTHING);
    assert!(!field.again, "it is not asked for forever");
    // The window was away meanwhile, with no frames, and something else was copied.
    let mut field = waits();
    std::thread::sleep(Duration::from_millis(1100));
    field.stays("too long");
}

#[test]
fn a_paste_after_one_that_did_not_come_waits_as_long() {
    let mut field = Field::new(1);
    field.chooses(Choice::Paste);
    assert_eq!(field.frame(), NOTHING);
    field.chooses(Choice::Copy);
    assert_eq!(field.frame(), NOTHING);
    std::thread::sleep(Duration::from_millis(1100));
    field.clipboard.0.set(2);
    field.chooses(Choice::Paste);
    assert_eq!((field.frame(), field.frame()), (vec![], vec![]));
    assert_eq!(field.frame(), ["vw7"]);
}

#[test]
fn a_field_that_is_only_read_is_not_written_in_from_the_menu() {
    let mut field = Field::of(TextInput::new("", "vw"), 0);
    field.state().select_all();
    for choice in [Choice::Cut, Choice::Paste] {
        field.chooses(choice);
        assert_eq!(field.frame(), NOTHING);
        assert_eq!(field.state().tracked_value.to_string(), "vw", "{choice:?}");
    }
}
