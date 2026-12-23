//! Asked before the session ends. The System Menu's Log Out always: nothing asks the windows to
//! close first. Restart and Shut Down, there and in the power menu, only when a program says that
//! it couldn't save something ([`unsaved`]); then all three say whose work would be lost. The card
//! of the tray's quit (`trayquit`), in the middle of the screen; Cancel is the default, Enter and
//! Escape press it. Super+Shift+E logs out at once, or opens this when something is unsaved.
//!
//! Confirmed, it asks the compositor to end the session ([`hypr::end_session`]), or logind for the
//! others; a compositor that cannot (an older lume-comp) says why on the card, which stays open.

use std::time::{Duration, Instant};

use cosmic::Element;
use cosmic::app::Task;
use cosmic::iced::alignment::Horizontal;
use cosmic::iced::keyboard::{self, Key, key::Named};
use cosmic::iced::widget::text::Wrapping;
use cosmic::iced::{Event as IcedEvent, Length, Padding, Subscription, event};
use cosmic::widget::{self, container};
use lume_shell_core::hypr;
use lume_shell_core::power::{self, PowerAction};
use lume_shell_core::unsaved::{self, Unsaved};
use lume_ui::text::{self, Style};

use super::kit;
use super::power_osd::after_exit;
use super::trayquit::{TITLE_H, TITLE_LINE, button_h, cancel_button, destructive_button, neutral_button};
use super::{Cx, Event, Placement, Screen, Shared, Surface};
use crate::Message;

const PAD: f32 = 14.0;
const TOP_PAD: f32 = PAD + 2.0;
const ICON_SIZE: f32 = 44.0;
/// The body's line at 11 px and 1.3 (a larger text size takes more).
const BODY_LINE: f32 = 15.0;
/// Room for three lines: the error («Couldn't log out: this lume-comp is too
/// old for it. Super+Shift+E logs out.») takes three; the text, two, centred.
const BODY_H: f32 = LINES as f32 * BODY_LINE;
const LINES: usize = 3;
/// Two programs of two lines, and how many more there are.
const LINES_MAX: usize = 5;
/// The characters a line of the body has room for, with some to spare for wide ones; and at most,
/// as a larger text size leaves room for fewer.
const LINE_CHARS: usize = 34;
const LINE_CHARS_MAX: f32 = 40.0;
/// How often it is read again while the card is open: a program may save meanwhile.
const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// So often in a row it asks again for something new, then it does as it is told: a program whose
/// reason changes by itself would keep the user here for ever.
const AGAIN_MAX: u8 = 2;
/// Something more would be lost: a press so soon after was meant for what was there before.
const READ_MIN: Duration = Duration::from_millis(500);
const BUTTON_H: f32 = 28.0;
const BUTTON_GAP: f32 = 10.0;
/// Room for the widest label, «Shut Down Anyway», in one of two equal buttons. The same whatever the
/// card asks, so that no button moves under the pointer.
const CARD_W: f32 = 300.0;
/// The new look's buttons keep more room around it.
const CARD_W_NEVOA: f32 = 316.0;
const CARD_H: f32 = TOP_PAD + ICON_SIZE + 10.0 + TITLE_H + 3.0 + BODY_H + 12.0 + BUTTON_H + PAD;

const BODY: &str = "Open apps will close, and anything not saved will be lost.";

/// «Shut Down Anyway» in SF Pro Text, the widest of the interface's fonts, and the least room beside
/// it: the new look's button always keeps its own.
fn widest_label() -> f32 {
    let (label, room) = if kit::nevoa() { (112.9, lume_ui::tokens::now().control.pad_x) } else { (115.6, 5.0) };
    label * text::scale() + 2.0 * room
}

/// A larger text: the two buttons are one over the other, whatever the card asks.
fn stacked() -> bool {
    widest_label() > (card_w() - 2.0 * PAD - BUTTON_GAP) / 2.0
}

/// A height made for a text, as the text grows.
fn grown(height: f32) -> f32 {
    height * text::scale().max(1.0)
}

/// Of the body's text. The card doesn't change its size while it is open.
fn body_h(lines: usize) -> f32 {
    grown(lines.max(LINES) as f32 * BODY_LINE)
}

fn card_h(lines: usize) -> f32 {
    let buttons = if stacked() { 2.0 * button_h() + BUTTON_GAP } else { button_h() };
    CARD_H - TITLE_H + grown(TITLE_H) - BODY_H + body_h(lines) - BUTTON_H + buttons
}

fn card_w() -> f32 {
    if kit::nevoa() { CARD_W_NEVOA } else { CARD_W }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Way {
    #[default]
    LogOut,
    Restart,
    ShutDown,
}

impl Way {
    fn verb(self) -> &'static str {
        match self {
            Way::LogOut => "Log Out",
            Way::Restart => "Restart",
            Way::ShutDown => "Shut Down",
        }
    }

    fn anyway(self) -> &'static str {
        match self {
            Way::LogOut => "Log Out Anyway",
            Way::Restart => "Restart Anyway",
            Way::ShutDown => "Shut Down Anyway",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Way::LogOut => "login",
            Way::Restart => "arrow_counterclockwise",
            Way::ShutDown => "power",
        }
    }
}

/// Leaves this way, from another surface, which closes: asks first when something is unsaved, and
/// to log out always.
pub(super) fn leave(way: Way, cx: &mut Cx<'_, '_>) {
    let way = match way {
        Way::LogOut => "log-out",
        Way::Restart => "restart",
        Way::ShutDown => "shut-down",
    };
    cx.send(Message::Surfaces(Event::Ipc("leave".into(), way.into())));
}

async fn look() -> Option<Vec<Unsaved>> {
    unsaved::list()
        .await
        .inspect_err(|err| log::warn!("lume-bar: logind didn't say whether something is unsaved: {err}"))
        .ok()
}

/// To leave: a logind that doesn't answer keeps nobody here.
async fn read() -> Vec<Unsaved> {
    look().await.unwrap_or_default()
}

/// Whether `now` has something that `before` didn't. Two of the same name are two.
fn worse(now: &[Unsaved], before: &[Unsaved]) -> bool {
    let of = |all: &[Unsaved], u: &Unsaved| all.iter().filter(|a| *a == u).count();
    now.iter().any(|u| of(now, u) > of(before, u))
}

#[derive(Debug, Clone)]
pub enum Msg {
    /// Asked for from another surface or the socket: the card opens if it has to.
    Leave(Way),
    /// What is unsaved, before the card opens.
    First(Way, Vec<Unsaved>),
    /// And while it is open; without an answer the card says what it said.
    Look,
    Now(Option<Vec<Unsaved>>),
    Cancel,
    /// The pointer or a finger went down.
    Pressed,
    Confirm,
    /// What is unsaved as it is about to leave.
    Act(Vec<Unsaved>),
    /// What the compositor answered.
    Ended(Result<(), String>),
}

#[derive(Default)]
pub struct LogOut {
    way: Way,
    unsaved: Vec<Unsaved>,
    /// Something was unsaved since the card opened.
    was_unsaved: bool,
    /// The body's lines, from what was unsaved as it opened: an open card doesn't change its size.
    lines: usize,
    open: bool,
    /// How often in a row it asked again, see [`AGAIN_MAX`].
    again: u8,
    /// Read already: it opens as it is.
    ready: bool,
    /// What the card said as the button went down, and when.
    pressed: Option<(Instant, Vec<Unsaved>)>,
    /// What the user agreed to lose.
    accepted: Vec<Unsaved>,
    /// Since when it says that something more would be lost.
    worse_at: Option<Instant>,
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

    fn width(&self, _shared: &Shared, _screen: &Screen) -> f32 {
        card_w()
    }

    /// The new look's buttons are taller, and the card with them.
    fn max_height(&self, _screen: &Screen) -> f32 {
        card_h(self.lines)
    }

    fn on_open(&mut self, _shared: &Shared, _screen: &Screen) -> Task<Msg> {
        if std::mem::take(&mut self.ready) {
            self.open = true;
            return Task::none();
        }
        *self = Self { open: true, ..Self::default() };
        cosmic::task::future(async { Msg::Now(look().await) })
    }

    /// What it says stays for the fade; opening starts over.
    fn on_close(&mut self) {
        self.open = false;
        self.ready = false;
        // Canceled as it was read once more: it stays.
        self.asking = false;
    }

    fn update(&mut self, msg: Msg, cx: &mut Cx<'_, '_>) -> Task<Msg> {
        match msg {
            Msg::Leave(way) => return cosmic::task::future(async move { Msg::First(way, read().await) }),
            Msg::First(Way::Restart, unsaved) if unsaved.is_empty() => {
                return after_exit(cx.shared.animations, power::act(PowerAction::Reboot));
            }
            Msg::First(Way::ShutDown, unsaved) if unsaved.is_empty() => {
                return after_exit(cx.shared.animations, power::act(PowerAction::PowerOff));
            }
            Msg::First(way, unsaved) => {
                // Super+Shift+E with the card open, for Restart maybe: it says the new thing, as
                // tall as it is.
                let open = self.open;
                let lines = if open { self.lines } else { lines_for(unsaved.len()) };
                *self = Self { way, lines, open, ready: !open, ..Self::default() };
                self.show(unsaved, Instant::now());
                if !open {
                    cx.open();
                }
            }
            Msg::Look => return cosmic::task::future(async { Msg::Now(look().await) }),
            Msg::Now(unsaved) => {
                if let Some(unsaved) = unsaved {
                    self.show(unsaved, Instant::now());
                }
            }
            Msg::Cancel => cx.close(),
            Msg::Pressed => self.pressed = Some((Instant::now(), self.unsaved.clone())),
            Msg::Confirm => {
                if self.confirmed(Instant::now()) {
                    return cosmic::task::future(async { Msg::Act(read().await) });
                }
            }
            Msg::Act(unsaved) => {
                if !self.may_act(unsaved, Instant::now()) {
                    return Task::none();
                }
                let action = match self.way {
                    Way::LogOut => {
                        return cosmic::task::future(async { Msg::Ended(hypr::end_session().await) });
                    }
                    Way::Restart => PowerAction::Reboot,
                    Way::ShutDown => PowerAction::PowerOff,
                };
                cx.close();
                return after_exit(cx.shared.animations, power::act(action));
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
            text::emphasized(self.title(), Style::Headline)
                .line_height(TITLE_LINE)
                .wrapping(Wrapping::None)
                .align_x(Horizontal::Center)
                .class(cosmic::style::Text::Color(look.fg)),
        )
        .width(Length::Fill)
        .height(grown(TITLE_H))
        .center_x(Length::Fill)
        .center_y(grown(TITLE_H))
        .clip(true);

        let (said, color) = match &self.error {
            Some(err) => (format!("Couldn't log out: {err}"), look.danger),
            None => (self.body(), look.fg_subtle),
        };
        let body_h = body_h(self.lines);
        let body = container(
            text::text(said, Style::Subheadline)
                .line_height(cosmic::iced::widget::text::LineHeight::Relative(1.3))
                // A name may be one long word.
                .wrapping(Wrapping::WordOrGlyph)
                .align_x(Horizontal::Center)
                .class(cosmic::style::Text::Color(color)),
        )
        .width(Length::Fill)
        .height(body_h)
        .center_x(Length::Fill)
        .center_y(body_h)
        .clip(true);

        let on_press = (!self.asking).then_some(Msg::Confirm);
        let confirm = if !self.unsaved.is_empty() {
            destructive_button(look, self.way.anyway(), on_press)
        } else if self.way == Way::LogOut {
            destructive_button(look, self.way.verb(), on_press)
        } else {
            neutral_button(look, self.way.verb(), on_press, false)
        };
        let cancel = cancel_button(look, Msg::Cancel, true);
        let buttons: Element<'_, Msg> = if stacked() {
            widget::column::with_children(vec![confirm, cancel]).spacing(BUTTON_GAP).width(Length::Fill).into()
        } else {
            widget::row::with_children(vec![cancel, confirm]).spacing(BUTTON_GAP).width(Length::Fill).into()
        };

        widget::column::with_children(vec![
            container(kit::icon(self.way.icon(), 34.0, look.fg))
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
            buttons,
        ])
        .padding(Padding { top: TOP_PAD, right: PAD, bottom: PAD, left: PAD })
        .width(Length::Fill)
        .into()
    }

    fn subscription(&self, open: bool) -> Subscription<Msg> {
        if !open {
            return Subscription::none();
        }
        Subscription::batch([
            event::listen_with(|ev, _, _| {
                key_msg(&ev).or_else(|| (super::press_of(&ev) == Some(true)).then_some(Msg::Pressed))
            }),
            cosmic::iced::time::every(LOOK_AGAIN).map(|_| Msg::Look),
        ])
    }

    /// `lume-bar msg leave log-out|restart|shut-down`.
    fn ipc(&self, verb: &str, arg: &str) -> Option<Msg> {
        match (verb, arg) {
            ("leave", "log-out") => Some(Msg::Leave(Way::LogOut)),
            ("leave", "restart") => Some(Msg::Leave(Way::Restart)),
            ("leave", "shut-down") => Some(Msg::Leave(Way::ShutDown)),
            _ => None,
        }
    }
}

impl LogOut {
    fn show(&mut self, unsaved: Vec<Unsaved>, now: Instant) {
        if worse(&unsaved, &self.unsaved) {
            self.worse_at = Some(now);
        }
        if unsaved.is_empty() {
            self.again = 0;
        } else {
            self.was_unsaved = true;
        }
        self.unsaved = unsaved;
    }

    /// The button was let go. Whether it counts: what is unsaved is then read once more.
    fn confirmed(&mut self, now: Instant) -> bool {
        // From the keyboard nothing went down.
        let (at, accepted) = self.pressed.take().unwrap_or_else(|| (now, self.unsaved.clone()));
        if self.asking || self.worse_at.is_some_and(|w| at >= w && at.duration_since(w) < READ_MIN) {
            return false;
        }
        self.accepted = accepted;
        self.asking = true;
        self.error = None;
        true
    }

    /// Not if something would be lost that the card didn't say as the button went down: it says so
    /// now, and waits for another press.
    fn may_act(&mut self, unsaved: Vec<Unsaved>, now: Instant) -> bool {
        if !self.asking {
            return false;
        }
        let more = worse(&unsaved, &self.accepted) && self.again < AGAIN_MAX;
        self.show(unsaved, now);
        if more {
            self.again += 1;
            // It asks anew, even if it said so a while ago: a quick second click is no answer.
            self.worse_at = Some(now);
        }
        self.asking = !more;
        !more
    }

    fn title(&self) -> String {
        let rest = if self.unsaved.is_empty() { "?" } else { " Without Saving?" };
        format!("{}{rest}", self.way.verb())
    }

    fn body(&self) -> String {
        if !self.unsaved.is_empty() {
            let chars = (LINE_CHARS_MAX / text::scale()).clamp(1.0, LINE_CHARS as f32) as usize;
            lost(&self.unsaved, self.lines.max(LINES), chars)
        } else if self.way != Way::LogOut && self.was_unsaved {
            "Everything is saved now.".into()
        } else {
            BODY.into()
        }
    }
}

/// The lines [`lost`] wants for so many programs.
fn lines_for(programs: usize) -> usize {
    match programs {
        0 | 1 => LINES,
        2 => LINES_MAX - 1,
        _ => LINES_MAX,
    }
}

/// Whose work would be lost, in so many lines of so many characters: two for a program, one for how
/// many more there are.
fn lost(unsaved: &[Unsaved], lines: usize, chars: usize) -> String {
    let more = |shown| unsaved.len() - shown;
    let fits = |&shown: &usize| 2 * shown + usize::from(more(shown) > 0) <= lines;
    let shown = (1..=unsaved.len().min(2)).rev().find(fits).unwrap_or(1);
    let mut said: Vec<String> = unsaved[..shown].iter().map(|u| one(u, chars)).collect();
    match more(shown) {
        0 => {}
        1 => said.push("and 1 more app".into()),
        n => said.push(format!("and {n} more apps")),
    }
    said.join("\n")
}

/// «Text Editor: “notes.txt” couldn’t be saved.», in one line, or with what happened in a second
/// one. A long name loses its middle, never what happened.
fn one(u: &Unsaved, chars: usize) -> String {
    let app = middle_out(&u.app, chars / 2);
    let whole = format!("{app}: {}", u.what);
    if whole.chars().count() <= chars {
        return whole;
    }
    let Some((name, rest)) = u.what.strip_prefix('“').and_then(|w| w.split_once('”')) else {
        return format!("{app}:\n{}", middle_out(&u.what, chars));
    };
    let name = middle_out(name, chars.saturating_sub(app.chars().count() + ": “”".chars().count()));
    format!("{app}: “{name}”\n{}", middle_out(rest.trim(), chars))
}

/// `s` in `max` characters: its start and, a little longer, its end, where a file has its kind.
fn middle_out(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return s.into();
    }
    let kept = max.saturating_sub(1);
    let start = kept / 2;
    let end = chars.len() - (kept - start);
    chars[..start].iter().chain(&['…']).chain(&chars[end..]).collect()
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

    #[test]
    fn the_longest_label_fits_in_a_button() {
        assert!(!stacked());
    }

    fn unsaved(app: &str, what: &str) -> Unsaved {
        Unsaved { app: app.into(), what: what.into() }
    }

    #[test]
    fn it_says_whose_work_would_be_lost() {
        let notes = unsaved("Text Editor", "“notes.txt” couldn’t be saved.");
        let short = unsaved("Notes", "“a.txt” couldn’t be saved.");
        assert_eq!(one(&short, LINE_CHARS), "Notes: “a.txt” couldn’t be saved.");
        assert_eq!(one(&notes, LINE_CHARS), "Text Editor: “notes.txt”\ncouldn’t be saved.");
        let more = unsaved("Text Editor", "“notes.txt” and 1 more couldn’t be saved.");
        assert_eq!(one(&more, LINE_CHARS), "Text Editor: “notes.txt”\nand 1 more couldn’t be saved.");
        let long = unsaved("Text Editor", "“report-on-the-whole-year-final.txt” couldn’t be saved.");
        assert_eq!(one(&long, LINE_CHARS), "Text Editor: “report-on…final.txt”\ncouldn’t be saved.");

        let many = vec![notes; 4];
        for (n, end) in [(1, "saved."), (2, "saved."), (3, "and 1 more app"), (4, "and 2 more apps")] {
            let said = lost(&many[..n], lines_for(n), LINE_CHARS);
            assert!(said.ends_with(end), "{said}");
            assert!(said.lines().count() <= lines_for(n), "{said}");
        }
        // Opened before it was read: there is room for one.
        assert_eq!(lost(&many, LINES, LINE_CHARS), "Text Editor: “notes.txt”\ncouldn’t be saved.\nand 3 more apps");
    }

    #[test]
    fn no_line_is_longer_than_the_card() {
        let name = "x".repeat(200);
        for (app, what) in [
            ("Text Editor", format!("“{name}” couldn’t be saved.")),
            (&name, "“notes.txt” couldn’t be saved.".to_string()),
            (&name, format!("“{name}” and 12 more couldn’t be saved.")),
            ("Text Editor", name.clone()),
            ("Text Editor", "“no end".to_string()),
            ("", String::new()),
        ] {
            for chars in [LINE_CHARS, 20] {
                let said = one(&unsaved(app, &what), chars);
                assert!(said.lines().count() <= 2, "{said}");
                assert!(said.lines().all(|l| l.chars().count() <= chars), "{said}");
            }
        }
    }

    #[test]
    fn nothing_is_lost_that_the_card_did_not_say() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let notes = || vec![unsaved("Text Editor", "“notes.txt” couldn’t be saved.")];
        let both = || [notes(), vec![unsaved("Notes", "“a.txt” couldn’t be saved.")]].concat();
        for way in [Way::LogOut, Way::Restart, Way::ShutDown] {
            // Saved while the button was down: as agreed.
            let mut card = LogOut { way, ..LogOut::default() };
            card.show(both(), at(0));
            card.pressed = Some((at(600), card.unsaved.clone()));
            card.show(notes(), at(650));
            assert!(card.confirmed(at(700)));
            assert!(card.may_act(vec![], at(701)));

            // Unsaved while it was down, or as it was read once more: not before another press.
            for shown in [true, false] {
                let mut card = LogOut { way, ..LogOut::default() };
                card.pressed = Some((at(600), vec![]));
                if shown {
                    card.show(notes(), at(650));
                }
                assert!(card.confirmed(at(700)));
                assert!(!card.may_act(notes(), at(701)));
                assert_eq!(card.title(), format!("{} Without Saving?", way.verb()));
                // The second half of a double click.
                card.pressed = Some((at(900), card.unsaved.clone()));
                assert!(!card.confirmed(at(950)));
                card.pressed = Some((at(1201), card.unsaved.clone()));
                assert!(card.confirmed(at(1250)));
                assert!(card.may_act(notes(), at(1251)));
            }
        }

        // A reason that changes by itself keeps nobody here.
        let mut card = LogOut::default();
        for (n, acts) in [(1, false), (2, false), (3, true)] {
            card.pressed = Some((at(n * 1000), card.unsaved.clone()));
            assert!(card.confirmed(at(n * 1000)));
            assert_eq!(card.may_act(vec![unsaved("Clock", &n.to_string())], at(n * 1000 + 1)), acts);
        }
        // Nor does it let clicks through that nobody read between.
        let mut card = LogOut::default();
        for (n, counts) in [(0, true), (150, false), (300, false), (450, false), (502, true)] {
            card.pressed = Some((at(n), card.unsaved.clone()));
            assert_eq!(card.confirmed(at(n)), counts, "{n}");
            if counts {
                assert!(!card.may_act(vec![unsaved("Clock", &n.to_string())], at(n + 1)));
            }
        }
        // Everything saved: counted from the start.
        assert_eq!(card.again, 2);
        card.show(vec![], at(600));
        assert_eq!(card.again, 0);
        // Two of the same name are two.
        assert!(worse(&[notes(), notes()].concat(), &notes()));

        // Canceled before logind answered.
        let mut card = LogOut::default();
        assert!(card.confirmed(at(0)));
        card.on_close();
        assert!(!card.may_act(vec![], at(1)));
    }

    #[test]
    fn it_says_so_once_everything_is_saved() {
        let mut card = LogOut { way: Way::Restart, was_unsaved: true, ..LogOut::default() };
        assert_eq!((card.title().as_str(), card.body().as_str()), ("Restart?", "Everything is saved now."));
        card.unsaved = vec![unsaved("Text Editor", "“notes.txt” couldn’t be saved.")];
        assert_eq!(card.title(), "Restart Without Saving?");
        let card = LogOut { was_unsaved: true, ..LogOut::default() };
        assert_eq!((card.title().as_str(), card.body().as_str()), ("Log Out?", BODY));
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
