//! The System Menu's Log Out, asked first: nothing asks the windows to close
//! before the session ends, so what is not saved is lost. The card of the
//! tray's quit (`trayquit`), in the middle of the screen; Cancel is the
//! default, Enter and Escape press it. Super+Shift+E logs out at once.
//!
//! Confirmed, it asks the compositor to end the session
//! ([`hypr::end_session`]); one that cannot (an older lume-comp) says why on
//! the card, which stays open.

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Event as IcedEvent, Length, Padding, Subscription, event};
use cosmic::widget::{self, container};
use lume_shell_core::hypr;
use lume_ui::text::{self, Style};

use super::kit;
use super::trayquit::{TITLE_H, TITLE_LINE, button_h, cancel_button, destructive_button};
use super::{Cx, Placement, Screen, Shared, Surface};

const PAD: f32 = 14.0;
const TOP_PAD: f32 = PAD + 2.0;
const ICON_SIZE: f32 = 44.0;
/// The body's line at 11 px and 1.3 (a larger text size takes more).
const BODY_LINE: f32 = 15.0;
/// Room for three lines: the error («Couldn't log out: this lume-comp is too
/// old for it. Super+Shift+E logs out.») takes three; the text, two, centred.
const BODY_H: f32 = 3.0 * BODY_LINE;
const BUTTON_H: f32 = 28.0;
const BUTTON_GAP: f32 = 10.0;
const CARD_W: f32 = 260.0;
const CARD_H: f32 = TOP_PAD + ICON_SIZE + 10.0 + TITLE_H + 3.0 + BODY_H + 12.0 + BUTTON_H + PAD;

const BODY: &str = "Open apps will close, and anything not saved will be lost.";

#[derive(Debug, Clone)]
pub enum Msg {
    Cancel,
    Confirm,
    /// What the compositor answered.
    Ended(Result<(), String>),
}

#[derive(Default)]
pub struct LogOut {
    /// Asked, no answer yet.
    asking: bool,
    /// Why it could not, shown instead of the body.
    error: Option<String>,
}

impl Surface for LogOut {
    type Msg = Msg;
    const NAMESPACE: &'static str = "lume_logout";
    const WIDTH: f32 = CARD_W;
    const MAX_HEIGHT: f32 = CARD_H;
    const SERVICES: &'static [&'static str] = &[];
    const PLACEMENT: Placement = Placement::Center;
    const KEYBOARD_EXCLUSIVE: bool = true;

    /// The new look's buttons are taller, and the card with them.
    fn max_height(&self, _screen: &Screen) -> f32 {
        CARD_H - BUTTON_H + button_h()
    }

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        *self = Self::default();
        Task::none()
    }

    fn on_close(&mut self) {
        *self = Self::default();
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Cancel => cx.close(),
            Msg::Confirm => {
                if self.asking {
                    return Task::none();
                }
                self.asking = true;
                self.error = None;
                return cosmic::task::future(async { Msg::Ended(hypr::end_session().await) });
            }
            Msg::Ended(result) => {
                self.asking = false;
                match result {
                    // The session is ending: the card goes with it.
                    Ok(()) => cx.close(),
                    Err(err) => {
                        log::warn!("log out: {err}");
                        self.error = Some(err);
                    }
                }
            }
        }
        Task::none()
    }

    fn view<'a>(&'a self, shared: &Shared<'a>) -> Element<'a, Msg> {
        let look = &shared.look;
        let title = container(
            text::emphasized("Log Out?", Style::Headline)
                .line_height(TITLE_LINE)
                .wrapping(Wrapping::None)
                .align_x(Horizontal::Center)
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .width(Length::Fill)
        .height(TITLE_H)
        .center_x(Length::Fill)
        .center_y(TITLE_H)
        .clip(true);

        let (said, color) = match &self.error {
            Some(err) => (format!("Couldn't log out: {err}"), look.danger),
            None => (BODY.to_string(), look.fg_subtle),
        };
        let body = container(
            text::text(said, Style::Subheadline)
                .line_height(cosmic::iced::widget::text::LineHeight::Relative(1.3))
                .wrapping(Wrapping::Word)
                .align_x(Horizontal::Center)
                .class(cosmic::style::Text::Color(color)),
        )
        .width(Length::Fill)
        .height(BODY_H)
        .center_x(Length::Fill)
        .center_y(BODY_H)
        .clip(true);

        let buttons = widget::row::with_children(vec![
            cancel_button(look, Msg::Cancel, true),
            destructive_button(look, "Log Out", (!self.asking).then_some(Msg::Confirm)),
        ])
        .spacing(BUTTON_GAP)
        .width(Length::Fill);

        widget::column::with_children(vec![
            container(kit::icon("login", 34.0, look.fg))
                .width(Length::Fill)
                .height(ICON_SIZE)
                .center_x(Length::Fill)
                .center_y(ICON_SIZE)
                .into(),
            kit::gap(10.0),
            title.into(),
            kit::gap(3.0),
            body.into(),
            kit::gap(12.0),
            buttons.into(),
        ])
        .padding(Padding { top: TOP_PAD, right: PAD, bottom: PAD, left: PAD })
        .width(Length::Fill)
        .into()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        event::listen_with(|ev, _, _| key_msg(&ev))
    }
}

/// Enter presses the default button, Cancel, as Escape does: logging out takes the pointer. Not
/// a repeat: the Enter that chose Log Out in the menu, held, does not cancel it at once.
fn key_msg(ev: &IcedEvent) -> Option<Msg> {
    match ev {
        IcedEvent::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(Named::Enter | Named::Escape),
            repeat: false,
            ..
        }) => Some(Msg::Cancel),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pressed(named: Named, repeat: bool) -> IcedEvent {
        IcedEvent::Keyboard(keyboard::Event::KeyPressed {
            key: Key::Named(named),
            modified_key: Key::Named(named),
            physical_key: keyboard::key::Physical::Code(keyboard::key::Code::Enter),
            location: keyboard::Location::Standard,
            modifiers: keyboard::Modifiers::default(),
            text: None,
            repeat,
        })
    }

    #[test]
    fn enter_and_escape_cancel_and_no_key_logs_out() {
        assert!(matches!(key_msg(&pressed(Named::Enter, false)), Some(Msg::Cancel)));
        assert!(matches!(key_msg(&pressed(Named::Escape, false)), Some(Msg::Cancel)));
        assert!(key_msg(&pressed(Named::Enter, true)).is_none());
        assert!(key_msg(&pressed(Named::ArrowDown, false)).is_none());
        assert!(key_msg(&pressed(Named::Tab, false)).is_none());
    }

    #[test]
    fn the_card_is_as_tall_as_what_it_holds() {
        assert_eq!(CARD_H, 194.0);
        let screen = Screen { name: "x".into(), width: 1920.0, height: 1080.0, bar: true, focused: true };
        let room = LogOut::default().max_height(&screen) - (CARD_H - BUTTON_H);
        assert_eq!(room, if kit::nevoa() { lume_ui::tokens::now().control.height } else { BUTTON_H }, "for the buttons");
    }

    /// Seen in the VM: the leg of «g» in «Log Out?» was cut at 18 px. The
    /// title's box keeps room under its line for the descenders.
    #[test]
    fn the_title_has_room_under_its_line() {
        let cosmic::iced::widget::text::LineHeight::Relative(line) = TITLE_LINE else {
            panic!("the title's line is relative to its size");
        };
        assert!(TITLE_H >= lume_ui::text::px(13.0) * line + 4.0);
    }

    /// Seen in the VM: the body's second line was cut at 30 px. The error takes three lines.
    #[test]
    fn the_body_holds_three_lines() {
        assert!(BODY_H >= 3.0 * BODY_LINE);
        assert!(BODY_LINE >= lume_ui::text::px(11.0) * 1.3);
    }
}
