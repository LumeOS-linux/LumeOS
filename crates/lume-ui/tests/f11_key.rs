//! What a press of F11 asks of the window, through libcosmic: to be maximized,
//! until the app says the key is its own.

use cosmic::app::{Core, Task, cosmic::Cosmic};
use cosmic::iced::advanced::subscription::{Event as Heard, into_recipes};
use cosmic::iced::futures::StreamExt;
use cosmic::iced::futures::task::noop_waker_ref;
use cosmic::iced::keyboard::key::{Code, Named, Physical};
use cosmic::iced::keyboard::{Event as KeyEvent, Key, Location, Modifiers};
use cosmic::iced::runtime::window::Action as Asked;
use cosmic::iced::runtime::{Action as Request, task::into_stream};
use cosmic::iced::{Event, event, window};
use cosmic::{Element, keyboard_nav};
use std::task::{Context, Poll};

/// An app with a window and nothing in it.
struct App(Core);

impl cosmic::Application for App {
    type Executor = cosmic::executor::Default;
    type Flags = ();
    type Message = ();
    const APP_ID: &'static str = "org.lumeos.F11Test";

    fn core(&self) -> &Core {
        &self.0
    }
    fn core_mut(&mut self) -> &mut Core {
        &mut self.0
    }
    fn init(core: Core, (): ()) -> (Self, Task<()>) {
        (App(core), Task::none())
    }
    fn view(&self) -> Element<'_, ()> {
        cosmic::widget::Space::new().into()
    }
}

/// What libcosmic makes of the press of `key`, as its subscription hears it.
fn heard(key: Named, code: Code) -> Vec<keyboard_nav::Action> {
    let press = || Heard::Interaction {
        window: window::Id::RESERVED,
        event: Event::Keyboard(KeyEvent::KeyPressed {
            key: Key::Named(key),
            modified_key: Key::Named(key),
            physical_key: Physical::Code(code),
            location: Location::Standard,
            modifiers: Modifiers::empty(),
            text: None,
            repeat: false,
        }),
        status: event::Status::Ignored,
    };
    into_recipes(keyboard_nav::subscription()).into_iter().filter_map(|r| r.listener().expect("it only listens")(press())).collect()
}

/// The windows asked to be maximized, or restored, at a press of F11.
fn maximized(own: bool) -> Vec<window::Id> {
    let mut core = Core::default();
    core.set_main_window_id(Some(window::Id::RESERVED));
    if own {
        core.set_f11_maximizes(false);
    }
    let mut app = Cosmic::new(App(core));
    let heard = heard(Named::F11, Code::F11);
    assert_eq!(heard, [keyboard_nav::Action::Fullscreen], "libcosmic hears the key");
    let mut asked = Vec::new();
    for action in heard {
        let Some(mut requests) = into_stream(app.update(cosmic::Action::Cosmic(cosmic::app::Action::KeyboardNav(action)))) else { continue };
        let mut cx = Context::from_waker(noop_waker_ref());
        while let Poll::Ready(Some(request)) = requests.poll_next_unpin(&mut cx) {
            if let Request::Window(Asked::ToggleMaximize(id)) = request {
                asked.push(id);
            }
        }
    }
    asked
}

#[test]
fn f11_maximizes_the_window() {
    assert_eq!(maximized(false), [window::Id::RESERVED]);
}

#[test]
fn f11_of_the_app_asks_nothing_more() {
    assert_eq!(maximized(true), []);
}
